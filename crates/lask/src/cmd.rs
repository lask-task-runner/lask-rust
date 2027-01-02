//! `lask cmd` (spec 11.8): a declared command, run in its declared
//! environment with its words as they are.

use std::sync::Arc;

use lask_check::core::Core;
use lask_check::elaborate::CoreProgram;
use lask_compile::uses::Analysis;
use lask_eval::guard::Guard;
use lask_eval::secrets::Secrets;
use lask_eval::value::Failure;
use lask_runtime::container::engine::{self, Backend};
use lask_runtime::container::image::{Pins, recipe_tag};
use lask_runtime::declared::Declared;
use lask_runtime::environment::{Image, Place, recipe_source};
use lask_runtime::secret::Resolver;
use lask_runtime::telemetry::summary::Subject;
use lask_syntax::json::Json;
use lask_syntax::suggest::suggest;
use lask_syntax::token::Name;

use crate::args::Matches;
use crate::common::{Common, Done, Exit, print};
use crate::images::{command_environment, locked_images, missing_command, pins, variables};
use crate::observe::{Observation, Trace, report_failure};
use crate::run::{compile, environments, lacking, skips_static_within};
use crate::table::columns;

pub fn cmd(given: &Matches) -> Done {
    let common = Common::with_entry(given)?;
    if given.has("help") {
        help(&common);
        return Ok(());
    }
    let compiled = common.compile()?;
    let core = &compiled.core;
    let table = core.commands.get(&core.entry);
    let Some((word, args)) = given.words.split_first() else {
        return Err(common.usage_error("no command given; try 'lask cmd --help'"));
    };
    let Some((word, entry)) = table.and_then(|t| t.get_key_value(word.as_str())) else {
        let words: Vec<&Name> = table.into_iter().flat_map(|t| t.keys()).collect();
        let why = format!("'{word}' is not a command of this module; try 'lask cmd --help'");
        return Err(common.usage_error_near(&why, &suggest(word, words)));
    };
    // It runs where its declaration says, which the constraint of the
    // module that declares it covers (spec 5).
    let module = entry.env.span.file().unwrap_or(&core.entry).clone();
    if !skips_static_within() {
        let analysis = Analysis::new(core, compiled.constraints.clone());
        let errors = analysis.check_command(&module, word, &entry.env);
        if !errors.is_empty() {
            return Err(common.refuse(&errors));
        }
    }
    let trace = Trace::of(&common);
    let fail = |failure: &Failure| report_failure(&common, &trace.id, failure);
    if let Some(missing) = missing_command(core, &locked_images(core), word, &entry.env) {
        return Err(fail(&lacking([missing])));
    }
    let secrets: Arc<Secrets> = Arc::default();
    let failed = |stop: lask_eval::task::Stop| match stop.failure() {
        Some(failure) => secrets.mask_failure(failure),
        None => unreachable!("nothing abandons a command"),
    };
    let env = command_environment(core, &entry.env, Resolver::new(variables()), &secrets)
        .map_err(|stop| fail(&failed(stop)))?;
    let observation = Observation::start(
        &common,
        given,
        &trace,
        "cmd",
        Subject::Command(word.to_string()),
        &core.entry,
        None,
    );
    let environments = environments(core, &observation);
    // What it runs is held to the constraint at run time as well (10.11).
    let bounds = compiled.constraints.bounds(&(module, "".into()));
    let guard = Guard::default().entering(&bounds, Some(&format!("command \"{word}\"").into()));
    let code = environments.run_declared(&Declared {
        env: &env,
        program: word,
        args,
        relay: common.log_json,
        guard: &guard,
        secrets: &secrets,
    });
    let done = match code {
        Ok(0) => Ok(()),
        // The exit code is that of the program, as it is.
        Ok(code) => Err(Exit(code)),
        Err(stop) => Err(observation.fail(&failed(stop))),
    };
    observation.finish(done.map_or_else(|Exit(code)| code, |()| 0));
    environments.end();
    done
}

/// The options, and every command word of the entry module with the image
/// it needs. A module that does not compile costs only the list.
fn help(common: &Common) {
    print(&crate::commands::options_help("cmd"));
    let compiled = match compile(common) {
        Ok(compiled) => compiled,
        Err(_) => return,
    };
    let core = &compiled.core;
    let backend = engine::from_env();
    let pins = pins(core);
    let table = core.commands.get(&core.entry);
    let rows: Vec<Row> = table
        .into_iter()
        .flat_map(|table| table.iter())
        .map(|(word, entry)| Row::of(core, &*backend, &pins, word, &entry.env))
        .collect();
    if common.json() {
        common.print_json(&Json::Array(rows.iter().map(Row::json).collect()));
    } else if !rows.is_empty() {
        print(&format!("\nCommands in {}:", common.module));
        let cells: Vec<Vec<String>> = rows.iter().map(Row::cells).collect();
        columns(&cells)
            .iter()
            .for_each(|row| print(&format!("  {row}")));
    }
}

/// A command word, what its environment names, and whether the image of
/// that is there.
struct Row<'c> {
    word: &'c Name,
    head: String,
    kind: &'static str,
    /// The kind and the target that the JSON form has.
    resolved: (&'static str, String),
    present: bool,
}

impl<'c> Row<'c> {
    /// An environment that does not evaluate is a row with the failure, and
    /// not the end of the list. Nothing is pulled or built for it.
    fn of(
        core: &CoreProgram,
        backend: &dyn Backend,
        pins: &Pins,
        word: &'c Name,
        env: &Core,
    ) -> Row<'c> {
        let variables = Resolver::offline(variables());
        let env = command_environment(core, env, variables, &Arc::default());
        let place = env.and_then(|env| Ok(Place::of(&env)?));
        let (head, kind, resolved, present) = match place {
            Err(stop) => {
                let why = stop.failure().map_or(String::new(), Failure::message);
                let why = format!("<{why}>");
                (why.clone(), "?", ("?", why), false)
            }
            Ok(Place::Container { image, .. }) => match image {
                Image::Registry(image) => {
                    let present = pins.resolve(backend, &image).is_ok();
                    let target = image.to_string();
                    (format!("#{image}"), "registry", ("docker", target), present)
                }
                Image::Recipe(recipe) => {
                    let source = recipe_source(&recipe.dockerfile);
                    let tag = recipe_tag(&core.base, &recipe);
                    let present = tag.is_ok_and(|tag| backend.has_image(&tag));
                    let target = format!("recipe {source}");
                    (format!("#{source}"), "recipe", ("docker", target), present)
                }
            },
            // A declaration cannot start a container (spec 5).
            Ok(_) => ("#local".into(), "local", ("local", "local".into()), true),
        };
        Row {
            word,
            head,
            kind,
            resolved,
            present,
        }
    }

    fn cells(&self) -> Vec<String> {
        let missing = if self.present {
            ""
        } else {
            "MISSING (lask sync)"
        };
        [&**self.word, &self.head, self.kind, missing]
            .map(str::to_string)
            .to_vec()
    }

    fn json(&self) -> Json {
        Json::object([
            ("name", Json::String(self.word.clone())),
            ("kind", Json::string(self.resolved.0)),
            ("target", Json::string(self.resolved.1.as_str())),
            ("present", Json::Bool(self.present)),
        ])
    }
}
