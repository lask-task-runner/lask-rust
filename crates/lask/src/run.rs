//! `lask run`, `lask eval` and `lask check` (spec 11.2, 11.7).

use std::io::{self, BufRead, IsTerminal, Read};
use std::sync::Arc;

use lask_check::elaborate::{CoreDecl, CoreProgram, StaticParams, is_template, specialized_name};
use lask_check::loader::Files;
use lask_check::resolve::Key;
use lask_compile::confirm::{confirmation, rule_for};
use lask_compile::facts::Static;
use lask_compile::refine::check_arguments;
use lask_compile::uses::Analysis;
use lask_compile::{Compiled, compile_unconstrained};
use lask_eval::eval::{Evaluator, Run};
use lask_eval::json::{plain_text, to_json};
use lask_eval::secrets::Secrets;
use lask_eval::started::Site;
use lask_eval::task::{Abandoned, Evaluated, Stop, Task};
use lask_eval::text::strip;
use lask_eval::value::{Failure, Record, Value};
use lask_runtime::container::engine;
use lask_runtime::environment::{Environments, Setup};
use lask_runtime::secret::Resolver;
use lask_runtime::shutdown;
use lask_runtime::telemetry::summary::Subject;
use lask_syntax::code::{AdvisoryCode, ErrorCode};
use lask_syntax::diagnostic::Advisory;
use lask_syntax::json::Json;
use lask_syntax::text::terminal_text;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

use crate::args::Matches;
use crate::codec::{Bindings, Decode, bind, instantiation, split, widened};
use crate::common::{
    Common, Done, Exit, Format, INVALID, IO, USAGE, integer, location_json, print, write,
};
use crate::functions::{Functions, Named};
use crate::images::{absolute, egress_image, locked_images, missing_commands, pins, variables};
use crate::observe::{Observation, Trace, code_and_stage, exit_code, report_failure};
use crate::reached::{declarations, reads_stdin};

pub fn check(given: &Matches) -> Done {
    let common = Common::with_entry(given)?;
    let compiled = match lask_compile::compile(&Files, &common.module) {
        Ok(compiled) => compiled,
        Err(errors) => {
            // What is asked for is the errors, so they are the output.
            if common.json() {
                let all = errors.iter().map(crate::common::diagnostic_json);
                common.print_json(&Json::Array(all.collect()));
            } else {
                print(&crate::common::diagnostics_text(&errors));
            }
            return Err(INVALID);
        }
    };
    // An advisory leaves the exit code at 0 (spec 14.2).
    let advisories = &compiled.core.advisories;
    if common.json() {
        common.print_json(&Json::Array(advisories.iter().map(advisory_json).collect()));
    } else {
        advisories.iter().for_each(|a| print(&a.to_string()));
        print("the module is valid");
    }
    Ok(())
}

fn advisory_json(advisory: &Advisory) -> Json {
    let fields = [
        ("code", Json::string(advisory.code.text())),
        ("severity", Json::string("warning")),
        ("stage", Json::string("static")),
        ("message", Json::string(advisory.message.as_str())),
    ];
    let location = location_json(&advisory.span).map(|l| ("location", l));
    Json::object(fields.into_iter().chain(location))
}

/// Whether the access constraints are left to the check at run time alone
/// (spec 10.11): only for the tests of that check, which have no program
/// that static verification lets through to break it.
pub fn skips_static_within() -> bool {
    std::env::var("LASK_TEST_SKIP_STATIC_WITHIN").as_deref() == Ok("1")
}

/// Compiles the module for a run.
pub fn compile(common: &Common) -> Done<Compiled> {
    if skips_static_within() {
        compile_unconstrained(&Files, &common.module).map_err(|errors| common.refuse(&errors))
    } else {
        common.compile()
    }
}

/// A call that the command line makes.
struct Call {
    /// The function as the command line names it, with its namespaces.
    name: Name,
    /// The declaration that runs, which for a generic one is that at the
    /// types of the arguments.
    key: Key,
    decl: Arc<CoreDecl>,
    given: Bindings,
}

impl Call {
    fn of(common: &Common, given: &Matches, compiled: &Compiled) -> Done<Call> {
        if given.words.is_empty() {
            return Err(common
                .usage_error("no function specified (use --help to list the module's functions)"));
        }
        let functions = Functions::of(compiled);
        let named = Named::read(&functions.namespaces, &given.words);
        let (key, decl) = functions.find(common, &named)?;
        let name = &*named.name;
        let params = match (&decl.params, &decl.ty) {
            (Some(params), _) => widened(&decl.type_vars, &decl.bounds, params),
            // A value that is a function is called through its type.
            (None, Type::Fun(params, _)) => StaticParams {
                positional: params.iter().map(|t| ("arg".into(), t.clone())).collect(),
                ..StaticParams::default()
            },
            _ => {
                let why = format!("'{name}' is not a callable function");
                return Err(common.usage_error(&why));
            }
        };
        let wrong = |why: String| common.usage_error(&why);
        // What is after `--` is no keyword argument, whatever it is like.
        let mut parts = named.rest.splitn(2, |word| word == "--");
        let mut arguments = split(&params, parts.next().unwrap_or_default()).map_err(wrong)?;
        let plain = parts.next().unwrap_or_default().iter().cloned();
        arguments.extend(plain.map(crate::codec::Argument::Positional));
        let decode = given.value("arg-decode").and_then(Decode::parse);
        let bound = bind(&params, decode.unwrap_or(Decode::Auto), &arguments)
            .map_err(|e| common.usage_error_near(&e.message, &e.near))?;
        let types = match &decl.params {
            Some(params) => instantiation(&compiled.core.instances, &decl.bounds, params, &bound)
                .map_err(wrong)?,
            None => vec![],
        };
        let (key, decl) = if !is_template(decl) {
            (key, decl.clone())
        } else if types.is_empty() {
            return Err(wrong(format!(
                "'{name}' orders by an instance, and the arguments do not say at which type"
            )));
        } else {
            let key = (key.0, specialized_name(&key.1, &types).into());
            let Some(decl) = compiled.core.decls.get(&key) else {
                let types: Vec<String> = types.iter().map(|(_, t)| t.to_string()).collect();
                return Err(wrong(format!(
                    "'{name}' has no specialization at {}",
                    types.join(", ")
                )));
            };
            (key, decl.clone())
        };
        Ok(Call {
            name: name.into(),
            key,
            decl,
            given: bound,
        })
    }

    /// The arguments by the names of their parameters.
    fn arguments(&self) -> Vec<(Name, Value)> {
        let params = self.decl.params.iter().flat_map(|p| &p.positional);
        let names = params.map(|(name, _)| name.clone());
        let positional = names.zip(self.given.positional.iter().cloned());
        positional
            .chain(self.given.keywords.iter().cloned())
            .collect()
    }
}

/// `lask run`, and `lask eval`, which prints the result.
pub fn run(given: &Matches, prints: bool) -> Done {
    let common = Common::with_entry(given)?;
    let verb = if prints { "eval" } else { "run" };
    let before = given.words.iter().take_while(|w| *w != "--");
    let asks_help = before.clone().skip(1).any(|w| w == "--help");
    if given.has("help") || asks_help {
        return crate::help::help(
            &common,
            verb,
            &crate::commands::options_help(verb),
            &given.words,
        );
    }
    let compiled = compile(&common)?;
    let call = Call::of(&common, given, &compiled)?;
    let core = Arc::new(compiled.core.clone());
    let analysis = Analysis::new(&core, compiled.constraints.clone());

    // An argument that breaks the refinement of its parameter is found
    // before anything runs (spec 4.7).
    let arguments = call.arguments();
    if let Some(why) = check_arguments(&analysis.reader, &call.decl, &arguments).first() {
        return Err(common.usage_error(why));
    }
    // A declared program that its image lacks fails every command that
    // runs it, so nothing is run (spec 5).
    let reached = declarations(&core, [call.key.clone()]);
    let reached: Vec<Key> = reached
        .iter()
        .map(|d| (d.module.clone(), d.name.clone()))
        .collect();
    let missing = missing_commands(&core, &locked_images(&core), &reached);
    if !missing.is_empty() {
        let trace = Trace::of(&common);
        return Err(report_failure(&common, &trace.id, &lacking(missing)));
    }
    // What the function leaves to its parameters is held to the access
    // constraints that cover it, with what the command line gives them
    // (spec 10.11).
    if !skips_static_within() {
        let known = |(name, value): &(Name, Value)| Some((name.clone(), Static::of(value)?));
        let known: Vec<(Name, Static)> = arguments.iter().filter_map(known).collect();
        let errors = analysis.check_invocation(&call.key, &known);
        if !errors.is_empty() {
            return Err(common.refuse(&errors));
        }
    }
    // Before anything is evaluated and before the standard input is read: a
    // refused confirmation leaves nothing half done (spec 11.2).
    confirm(&common, given.has("confirm"), &compiled, &call)?;
    // It is read only for a function that can refer to it. A program that
    // never names it cannot tell, and one that is started with its input
    // open, as by a CI step, would wait on it for nothing.
    let stdin = if reads_stdin(&core, &call.key) {
        read_stdin(&common)?
    } else {
        String::new()
    };
    let trace = Trace::of(&common);
    let observation = Observation::start(
        &common,
        given,
        &trace,
        verb,
        Subject::Function(call.name.to_string()),
        &call.key.0,
        Some(call.key.1.clone()),
    );
    let environments = environments(&core, &observation);
    let run = Run::new(core.clone(), Arc::new(environments.clone()))
        .in_trace(trace.id.clone(), observation.root.clone())
        .with_stdin(stdin)
        .with_bounds(compiled.constraints.bounds_table(&core));
    let result = evaluate(&observation, &environments, &Arc::new(run), &call);
    let done = match result {
        Ok(Value::Void) => Ok(()),
        Ok(value) => {
            if prints {
                print(&match common.format_or(Format::Json) {
                    Format::Json => to_json(&value).to_string(),
                    Format::PrettyJson => to_json(&value).pretty(),
                    Format::Text => plain_text(&value),
                });
            }
            Ok(())
        }
        Err(failure) => Err(observation.fail(&failure)),
    };
    observation.finish(done.map_or_else(|Exit(code)| code, |()| 0));
    environments.end();
    done
}

/// The environments that a run of a program reaches.
pub fn environments(core: &CoreProgram, observation: &Observation) -> Environments {
    Environments::new(Setup {
        base: absolute(&core.base),
        backend: Arc::from(engine::from_env()),
        // Images are found through the lock, and are neither pulled nor
        // built here (spec 10.3, 10.4).
        pins: pins(core),
        observers: observation.observers(),
        proxy_image: egress_image(),
        variables: Resolver::new(variables()),
    })
}

/// Evaluates the call and waits for what it started. The failure is the one
/// that ends the run, masked.
fn evaluate(
    observation: &Observation,
    environments: &Environments,
    run: &Arc<Run>,
    call: &Call,
) -> Result<Value, Failure> {
    let task = Task::new();
    // A signal abandons the evaluation as a timeout abandons its body: its
    // commands are stopped and its `finally` blocks run, and what it
    // started is cancelled with it (spec 11.12).
    let ended = {
        let _answering = shutdown::abandoning(task.signals(), environments.processes());
        task.in_scope(|scope| {
            let evaluator = Evaluator::new(&task, run.clone());
            let ended = settle(observation, &task, &evaluator, call);
            if let Err(Stop::Abandoned(_)) = &ended {
                // Cancelled, and so not reported as never awaited.
                for handle in task.cancel_scope(scope).unwrap_or_default() {
                    run.started.consumed(&handle);
                }
            }
            ended
        })
    };
    let failure = match ended {
        Ok(value) => return Ok(value),
        Err(Stop::Failed(failure) | Stop::Missed(failure)) => *failure,
        Err(Stop::Abandoned(Abandoned::Interrupted(signal))) => {
            observation.interrupted();
            let why = format!("the run was stopped by {}", shutdown::name(signal));
            Failure::new(
                Some(ErrorCode::RuntimeInterrupted),
                error(128 + signal, &why),
            )
        }
        Err(_) => Failure::runtime(ErrorCode::RuntimeAccess, "internal error: abandoned"),
    };
    Err(run.secrets.mask_failure(&failure))
}

fn error(code: i32, message: &str) -> Value {
    let fields = [
        ("code".into(), Value::Number(i64::from(code).into())),
        ("message".into(), message.into()),
    ];
    Value::Record(Arc::new(Record::from(fields)))
}

/// Calls the function. A computation that nothing awaited is waited for
/// rather than cut short, and reported (spec 6.3). One that failed fails
/// the run, unless it failed already: a failure nobody awaited is not lost.
fn settle(observation: &Observation, task: &Task, evaluator: &Evaluator, call: &Call) -> Evaluated {
    let result = invoke(evaluator, call);
    if let Err(Stop::Abandoned(_)) = result {
        return result;
    }
    let mut unawaited = None;
    for (site, ended) in evaluator.run.started.drain(task)? {
        report_unawaited(observation, &evaluator.run.secrets, &site, &ended);
        if let (Err(stop), None) = (ended, &unawaited) {
            unawaited = Some(stop);
        }
    }
    match unawaited {
        Some(stop) if result.is_ok() => Err(stop),
        _ => result,
    }
}

fn invoke(evaluator: &Evaluator, call: &Call) -> Evaluated {
    let function = evaluator.top(&call.key)?;
    let Bindings {
        positional,
        keywords,
    } = call.given.clone();
    match function {
        Value::Closure(_) | Value::Builtin(_) if call.decl.params.is_none() => {
            evaluator.apply(&function, positional)
        }
        Value::Closure(_) | Value::Builtin(_) => {
            evaluator.apply_declared(&function, positional, keywords)
        }
        value if positional.is_empty() && keywords.is_empty() => Ok(value),
        value => evaluator.apply(&value, positional),
    }
}

/// The advisory of a computation that was never awaited, with how it ended.
fn report_unawaited(
    observation: &Observation,
    secrets: &Arc<Secrets>,
    site: &Site,
    ended: &Evaluated,
) {
    let failure = match ended {
        Ok(_) => None,
        Err(stop) => Some(match stop.failure() {
            Some(failure) => secrets.mask_failure(failure),
            None => Failure::runtime(ErrorCode::RuntimeAccess, "internal error: abandoned"),
        }),
    };
    let ended = match &failure {
        None => "completed".into(),
        Some(failure) => {
            let (code, _) = code_and_stage(failure);
            let message = failure.message();
            let message = if strip(&message).is_empty() {
                String::new()
            } else {
                format!(": {message}")
            };
            let exit = exit_code(&failure.error);
            format!("failed with {code} (exit code {exit}){message}")
        }
    };
    let message = format!(
        "the async at {site} was never awaited; it was waited for at the end of the run and {ended}"
    );
    let location = site.position.map(|(line, column)| {
        let location = Json::object([
            ("file", Json::String(site.module.clone())),
            ("line", integer(line)),
            ("column", integer(column)),
        ]);
        ("location", location)
    });
    let failure = failure.map(|failure| {
        let (code, _) = code_and_stage(&failure);
        let fields = [
            ("code", Json::string(code)),
            ("message", Json::string(failure.message())),
        ];
        ("failure", Json::object(fields))
    });
    let more = location.into_iter().chain(failure).collect();
    observation.advise(AdvisoryCode::AsyncUnawaited, &message, more);
}

/// The failure of a run that needs programs their images lack.
pub fn lacking(missing: impl IntoIterator<Item = (Name, Arc<str>)>) -> Failure {
    let each = missing.into_iter().map(|(word, image)| {
        let image = image.strip_prefix('#').unwrap_or(&image);
        format!("'{word}' is declared on {image}, which does not provide it")
    });
    let message = format!(
        "{} (as lask sync found); correct the command declaration or its image, then run lask sync",
        each.collect::<Vec<_>>().join("; ")
    );
    Failure::io(ErrorCode::IoCommandMissing, message)
}

/// Asks for the confirmation that the project file wants of this call (spec
/// 5, 11.2), at the terminal. `--confirm` approves it instead, unless
/// `LASK_CONFIRM=tty` says that only a typed one counts.
fn confirm(common: &Common, approved: bool, compiled: &Compiled, call: &Call) -> Done {
    let mode = std::env::var_os("LASK_CONFIRM").unwrap_or_default();
    let only_typed = match &*mode.to_string_lossy() {
        "" => false,
        "tty" => true,
        other => {
            let why = format!("LASK_CONFIRM must be 'tty', not '{other}'");
            return Err(common.usage_error(&why));
        }
    };
    if approved && only_typed {
        return Err(common.usage_error(
            "--confirm is not accepted while LASK_CONFIRM=tty; confirm at the terminal",
        ));
    }
    let rule = rule_for(&compiled.program, &compiled.scopes, &call.key);
    let prompt = rule.and_then(|(_, rule)| {
        let Bindings {
            positional,
            keywords,
        } = &call.given;
        confirmation(&call.name, rule, &call.decl, positional, keywords)
    });
    let Some(prompt) = prompt.filter(|_| !approved) else {
        return Ok(());
    };
    let refused = |why: &str| {
        let message = format!(
            "'{}' was not confirmed (expected '{}'): {why}",
            prompt.function, prompt.phrase
        );
        Err(common.error(ErrorCode::CliNotConfirmed, &message, USAGE))
    };
    if !(io::stdin().is_terminal() && io::stderr().is_terminal()) {
        let strict = if only_typed {
            " (not accepted while LASK_CONFIRM=tty)"
        } else {
            ""
        };
        return refused(&format!(
            "there is no terminal to confirm at; pass --confirm to approve{strict}"
        ));
    }
    let with = match &prompt.matched[..] {
        [] => String::new(),
        matched => format!(" with {}", matched.join(", ")),
    };
    let question = format!(
        "{} will run{with}.\nType '{}' to continue: ",
        prompt.function, prompt.phrase
    );
    write(&mut io::stderr().lock(), &terminal_text(&question));
    let mut typed = String::new();
    match io::stdin().lock().read_line(&mut typed) {
        Ok(n) if n > 0 => match strip(&typed) == prompt.phrase {
            true => Ok(()),
            false => refused("what was typed does not match"),
        },
        _ => refused("the input ended"),
    }
}

/// The standard input, whole (spec 9.2). That of a terminal is empty.
fn read_stdin(common: &Common) -> Done<String> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Ok(String::new());
    }
    let mut bytes = Vec::new();
    if let Err(e) = stdin.lock().read_to_end(&mut bytes) {
        let why = format!("cannot read stdin: {e}");
        return Err(common.error(ErrorCode::IoStdinRead, &why, IO));
    }
    String::from_utf8(bytes)
        .map_err(|_| common.error(ErrorCode::IoDataDecode, "stdin is not valid UTF-8", IO))
}
