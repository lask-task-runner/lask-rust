//! `lask repl` (spec 11.9): each line that is typed is a command of the
//! session, a declaration that it keeps, or an expression whose value it
//! prints. The module with what was typed below it is compiled anew for
//! each, as any other module is.

use std::io::{self, BufRead, IsTerminal};
use std::path::Path;
use std::sync::Arc;

use lask_check::builtins::STDIN;
use lask_check::core::{Core, CoreKind, VarRef};
use lask_check::elaborate::CoreProgram;
use lask_check::loader::{Sources, read_source};
use lask_check::paths::collapse;
use lask_compile::{Compiled, compile};
use lask_eval::eval::{Evaluator, Run};
use lask_eval::json::to_json;
use lask_eval::secrets::Secrets;
use lask_eval::task::{Abandoned, Stop, Task};
use lask_eval::value::{Failure, Value};
use lask_runtime::container::engine;
use lask_runtime::container::image::{Pins, lock_pins};
use lask_runtime::environment::{Environments, Setup};
use lask_runtime::secret::Resolver;
use lask_runtime::shutdown;
use lask_runtime::telemetry::{Lines, TextLog};
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::parser::parse_expr;
use lask_syntax::span::{Pos, Span};
use rustyline::error::ReadlineError;

use crate::args::Matches;
use crate::common::{Common, Done, Exit, IO, is_source, print, write};
use crate::images::{absolute, egress_image, locked_images, variables};

/// What an expression is bound to, to be evaluated.
const RESULT: &str = "repl_result__";

const PROMPT: &str = "lask> ";

/// What errors name as the file of what was typed.
const TYPED: &str = "<repl>";

const HELP: &str = "\
Type an expression to evaluate it, or a declaration to add it to the session:
  1 + 2
  double(x: Number) = x * 2
Names from the module are in scope, and the declarations typed here stay for the session.

Commands:
  :help, :h, :?   show this help
  :reload, :r     read the module again and re-apply the declarations typed here
  :quit, :q       leave (or Ctrl-D)";

/// The text of the module as it was last read, and the declarations typed
/// since, which a reload puts below the new one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub base: String,
    pub declarations: Vec<String>,
}

/// A line of input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Blank,
    Quit,
    Reload,
    Help,
    /// A command with arguments, of which none takes any.
    BadArguments(String),
    UnknownCommand(String),
    /// A declaration or an expression.
    Code(String),
}

impl Input {
    /// What begins with `:` is a command of the session: no declaration
    /// and no expression does.
    pub fn of(line: &str) -> Input {
        let line = line.trim();
        if line.is_empty() {
            return Input::Blank;
        }
        let Some(command) = line.strip_prefix(':') else {
            return Input::Code(line.into());
        };
        let (name, arguments) = command.split_once(' ').unwrap_or((command, ""));
        let input = match name {
            "q" | "quit" | "exit" => Input::Quit,
            "r" | "reload" => Input::Reload,
            "h" | "help" | "?" => Input::Help,
            _ => return Input::UnknownCommand(format!(":{name}")),
        };
        if arguments.trim().is_empty() {
            input
        } else {
            Input::BadArguments(format!(":{name}"))
        }
    }
}

/// Why a reload left the session as it was.
#[derive(Clone, Debug)]
pub enum ReloadFailure {
    Missing,
    /// The module cannot be read, or does not compile by itself.
    Invalid(Vec<Diagnostic>),
    /// A declaration that was typed does not compile below the module as
    /// it is now.
    Conflict(String, Vec<Diagnostic>),
}

/// The module with what was typed below it.
struct Typed<'a> {
    module: &'a str,
    source: Arc<str>,
}

impl Sources for Typed<'_> {
    fn read(&self, path: &str) -> Result<Arc<str>, String> {
        if collapse(path) == collapse(self.module) {
            return Ok(self.source.clone());
        }
        read_source(path)
    }
}

fn line_breaks(text: &str) -> usize {
    text.matches('\n').count()
}

impl Session {
    pub fn source(&self) -> String {
        let declarations = self.declarations.iter().map(|d| format!("\n{d}\n"));
        [self.base.clone()]
            .into_iter()
            .chain(declarations)
            .collect()
    }

    /// The module read again, with the declarations that were typed below
    /// it. They are compiled and not evaluated, so that a reload runs
    /// nothing.
    pub fn reloaded(&self, module: &str) -> Result<Session, ReloadFailure> {
        if !is_source(Path::new(module)) {
            return Err(ReloadFailure::Missing);
        }
        let base = read_source(module).map_err(|why| {
            let error = Diagnostic::new(ErrorCode::IoFs, Stage::Io, Span::NONE, why);
            ReloadFailure::Invalid(vec![error])
        })?;
        let mut session = Session {
            base: base.to_string(),
            declarations: vec![],
        };
        session
            .compile(module, None)
            .map_err(ReloadFailure::Invalid)?;
        // One at a time, for a failure to name the declaration.
        for declaration in &self.declarations {
            session.declarations.push(declaration.clone());
            session
                .compile(module, None)
                .map_err(|errors| ReloadFailure::Conflict(declaration.clone(), errors))?;
        }
        Ok(session)
    }

    /// Compiles the session, with an expression below it if there is one.
    /// An error in what was typed names where it is in the line typed.
    fn compile(&self, module: &str, expr: Option<&str>) -> Result<Compiled, Vec<Diagnostic>> {
        let mut source = self.source();
        if let Some(expr) = expr {
            source += &format!("\n{RESULT} = {expr}\n");
        }
        let source = source.into();
        let compiled = compile(&Typed { module, source }, module).and_then(|compiled| {
            let errors = self.typed_stdin(module, &compiled.core);
            if errors.is_empty() {
                Ok(compiled)
            } else {
                Err(errors)
            }
        });
        compiled.map_err(|errors| {
            let lines = self.lines_typed(expr.is_some());
            let placed = |d| placed(module, &lines, d);
            errors.into_iter().map(placed).collect()
        })
    }

    /// The uses of `stdin` in what was typed, which are errors: the
    /// session reads its input from there, and binds none (spec 9.3). In
    /// the module it is the empty string.
    fn typed_stdin(&self, module: &str, core: &CoreProgram) -> Vec<Diagnostic> {
        let base = self.base.lines().count();
        let is_typed = |span: &Span| {
            let is_below = span.start().is_some_and(|at| at.line as usize > base);
            is_below && is_of(span, module)
        };
        let commands = core.commands.get(&core.entry);
        let commands = commands.iter().flat_map(|c| c.values()).map(|c| &c.env);
        let roots = core.decls.values().map(|d| &d.core).chain(commands);
        let is_stdin = |c: &&Core| {
            let is_named = matches!(&*c.kind, CoreKind::Var(VarRef::Builtin(n)) if **n == *STDIN);
            is_named && is_typed(&c.span)
        };
        let uses = roots.flat_map(Core::universe).filter(is_stdin);
        uses.map(|c| {
            let message = "undefined name: 'stdin'";
            let code = ErrorCode::NameUndefined;
            Diagnostic::new(code, Stage::Static, c.span.clone(), message)
                .note("the REPL reads its input from stdin, and binds no stdin (spec 9.3)")
        })
        .collect()
    }

    /// Of each thing that was typed, the line of the source it begins at,
    /// and how many columns the session put before it there.
    fn lines_typed(&self, has_expr: bool) -> Vec<(usize, usize)> {
        let mut line = line_breaks(&self.base) + 1;
        let mut lines = vec![];
        for declaration in &self.declarations {
            lines.push((line + 1, 0));
            line += 2 + line_breaks(declaration);
        }
        if has_expr {
            lines.push((line + 1, RESULT.len() + 3));
        }
        lines
    }
}

fn is_of(span: &Span, module: &str) -> bool {
    span.file().is_some_and(|f| collapse(f) == collapse(module))
}

/// An error in what was typed, placed in the line that was typed.
fn placed(module: &str, lines: &[(usize, usize)], mut error: Diagnostic) -> Diagnostic {
    let Some((start, end)) = error.span.start().zip(error.span.end()) else {
        return error;
    };
    let mut above = lines
        .iter()
        .rev()
        .filter(|(l, _)| *l <= start.line as usize);
    if let Some(&(first, shift)) = above.next().filter(|_| is_of(&error.span, module)) {
        let at = |pos: Pos| {
            let line = pos.line - first as u32 + 1;
            let shift = if line == 1 { shift as u32 } else { 0 };
            Pos::new(line, pos.column.saturating_sub(shift).max(1))
        };
        error.span = Span::between(&TYPED.into(), at(start), at(end));
    }
    error
}

/// What lines are read from.
enum Reader {
    Terminal(Box<rustyline::DefaultEditor>),
    Stream,
}

impl Reader {
    fn new() -> Reader {
        if io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && let Ok(editor) = rustyline::DefaultEditor::new()
        {
            return Reader::Terminal(Box::new(editor));
        }
        Reader::Stream
    }

    /// The next line, or none at the end.
    fn line(&mut self) -> Done<Option<String>> {
        match self {
            Reader::Terminal(editor) => match editor.readline(PROMPT) {
                Ok(line) => {
                    let _kept = editor.add_history_entry(&line);
                    Ok(Some(line))
                }
                Err(ReadlineError::Interrupted) => Err(Exit(130)),
                Err(_) => Ok(None),
            },
            Reader::Stream => {
                write(&mut io::stdout().lock(), PROMPT);
                let mut line = Vec::new();
                match io::stdin().lock().read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => Ok(None),
                    Ok(_) => Ok(Some(String::from_utf8_lossy(&line).into_owned())),
                }
            }
        }
    }
}

fn report(errors: &[Diagnostic]) {
    errors.iter().for_each(|error| print(&error.to_string()));
}

pub fn repl(given: &Matches) -> Done {
    let common = Common::new(given);
    if common.module_given {
        common.require_entry()?;
    }
    let module = &common.module;
    let name = module.rsplit('/').next().unwrap_or(module);
    let exists = is_source(Path::new(module));
    let mut session = Session::default();
    if exists {
        let base = read_source(module).map_err(|e| common.error(ErrorCode::IoFs, &e, IO))?;
        session.base = base.to_string();
    }
    print("lask repl — :help for help, :reload to reload, :quit to exit");
    if !exists {
        print(&format!(
            "No {name} here: starting from an empty module; :reload reads it once it exists."
        ));
    }
    // One for the session, so that a secret that a line read is masked in
    // those after it (spec 12.8).
    let secrets = Arc::new(Secrets::default());
    let mut reader = Reader::new();
    while let Some(line) = reader.line()? {
        match Input::of(&line) {
            Input::Blank => {}
            Input::Quit => break,
            Input::Help => print(HELP),
            Input::BadArguments(name) => print(&format!("error: {name} takes no arguments")),
            Input::UnknownCommand(name) => print(&format!(
                "error: unknown command '{name}'; :help lists the commands"
            )),
            Input::Reload => reload(&mut session, module, name),
            Input::Code(code) if parse_expr(TYPED, &code).is_ok() => {
                // It is not kept, so that a reload never runs it again.
                match session.compile(module, Some(&code)) {
                    Err(errors) => report(&errors),
                    Ok(compiled) => evaluate(&compiled, &secrets)?,
                }
            }
            Input::Code(code) => {
                session.declarations.push(code);
                if let Err(errors) = session.compile(module, None) {
                    report(&errors);
                    session.declarations.pop();
                }
            }
        }
    }
    Ok(())
}

fn reload(session: &mut Session, module: &str, name: &str) {
    let kept = "the previous session is kept.";
    match session.reloaded(module) {
        Ok(reloaded) => {
            *session = reloaded;
            let applied = match session.declarations.len() {
                0 => String::new(),
                1 => " (1 REPL declaration re-applied)".into(),
                n => format!(" ({n} REPL declarations re-applied)"),
            };
            print(&format!("Ok, reloaded {name}.{applied}"));
        }
        Err(ReloadFailure::Missing) => print(&format!("error: {module} not found; {kept}")),
        Err(ReloadFailure::Invalid(errors)) => {
            report(&errors);
            print(&format!("reload failed; {kept}"));
        }
        Err(ReloadFailure::Conflict(declaration, errors)) => {
            report(&errors);
            print(&format!(
                "reload failed: the REPL declaration '{declaration}' no longer compiles; {kept}"
            ));
        }
    }
}

/// Evaluates the expression, and prints its value or how it failed. A
/// signal ends the session, once what runs is stopped.
fn evaluate(compiled: &Compiled, secrets: &Arc<Secrets>) -> Done {
    let core = Arc::new(compiled.core.clone());
    let environments = Environments::new(Setup {
        base: absolute(&core.base),
        backend: Arc::from(engine::from_env()),
        // An image that the lock does not pin runs as it is written, the
        // engine pulling it if it has to: this is none of the commands
        // that may not (spec 10.3).
        pins: Pins::unlocked(lock_pins(locked_images(&core).values())),
        observers: vec![Arc::new(TextLog(Lines::stderr()))],
        proxy_image: egress_image(),
        variables: Resolver::new(variables()),
    });
    let mut run = Run::new(core.clone(), Arc::new(environments.clone()))
        .with_bounds(compiled.constraints.bounds_table(&core));
    run.secrets = secrets.clone();
    let run = Arc::new(run);
    let task = Task::new();
    let ended = {
        let _answering = shutdown::abandoning(task.signals(), environments.processes());
        task.in_scope(|_| {
            let evaluator = Evaluator::new(&task, run.clone());
            let value = evaluator.top(&(core.entry.clone(), RESULT.into()));
            if !matches!(value, Err(Stop::Abandoned(_))) {
                // What nothing awaited is waited for (spec 6.3).
                let _ended = run.started.drain(&task)?;
            }
            value
        })
    };
    environments.end();
    let failure = match ended {
        Ok(Value::Void) => return Ok(()),
        Ok(value) => {
            print(&to_json(&value).to_string());
            return Ok(());
        }
        Err(Stop::Failed(failure) | Stop::Missed(failure)) => *failure,
        Err(Stop::Abandoned(Abandoned::Interrupted(signal))) => return Err(Exit(128 + signal)),
        Err(_) => Failure::runtime(ErrorCode::RuntimeAccess, "internal error: abandoned"),
    };
    print(&format!(
        "error: {}",
        secrets.mask_failure(&failure).message()
    ));
    Ok(())
}
