//! Shell completion (spec 11.14): the scripts, and what they ask lask for
//! with `__complete`, which is the words that are typed, the last being
//! the one at the cursor.
//!
//! It is asked at each press of the key, whatever the module is like. So
//! the modules of the project are parsed and no more: nothing is resolved,
//! no dependency is read and nothing is evaluated.

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use lask_check::deps::file::{PROJECT_FILE, ProjectFile};
use lask_check::loader::read_source;
use lask_check::paths::{collapse, directory, join};
use lask_syntax::text::{kebab_to_snake, namespaces_of, snake_to_kebab};

use crate::args::{Command, Kind, Matches, Opt, Takes, Value, What, Words};
use crate::commands::{Action, LASK};
use crate::common::{Done, locate_entry, write};
use crate::outline::{Function, Outline, Param, ParamKind, Paths, Values};

pub const SHELLS: Words = &[
    ("bash", "Script for bash"),
    ("zsh", "Script for zsh (a #compdef file)"),
    ("fish", "Script for fish"),
];

/// `lask completion`. What a script proposes is all decided here, so one
/// that is installed goes on working with a newer lask.
pub fn script(given: &Matches) -> Done {
    let script = match given.words.first().map(String::as_str) {
        Some("zsh") => include_str!("completion/lask.zsh"),
        Some("fish") => include_str!("completion/lask.fish"),
        _ => include_str!("completion/lask.bash"),
    };
    write(&mut io::stdout().lock(), script);
    Ok(())
}

/// How long a shell is kept waiting.
const PATIENCE: Duration = Duration::from_millis(200);

/// Answers a script. Whatever happens, that is an answer.
pub fn answer(words: &[String]) {
    let (sender, receiver) = mpsc::channel();
    let words = words.to_vec();
    thread::spawn(move || {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        sender.send(complete(&OnDisk, &words).to_string())
    });
    let gave_up = Answer {
        candidates: vec![],
        directive: GIVE_UP,
    };
    let answer = receiver.recv_timeout(PATIENCE);
    let answer = answer.unwrap_or_else(|_| gave_up.to_string());
    write(&mut io::stdout().lock(), &answer);
}

// The answer ----------------------------------------------------------------

/// The shell is to do what it does without a script.
pub const GIVE_UP: u8 = 1;
/// No space goes after the word: it is a directory.
pub const NO_SPACE: u8 = 2;
/// The names of files are not proposed where nothing else is.
pub const NO_FILES: u8 = 4;

/// The value of a line that says what to type, which is no candidate.
pub const HINT: &str = "_lask_help";

/// A word to propose, and what it means, which zsh and fish show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub value: String,
    pub about: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub candidates: Vec<Candidate>,
    /// The sum of what applies of [`GIVE_UP`], [`NO_SPACE`] and
    /// [`NO_FILES`].
    pub directive: u8,
}

/// The candidates by line, each with what it means after a tab, and then
/// the directive.
impl std::fmt::Display for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // They are texts of a project that go into the completion of a
        // shell: nothing in one ends its line.
        let clean = |text: &str| -> String {
            let is_plain = |c: &char| *c >= ' ' && *c != '\x7f';
            text.chars().filter(is_plain).collect()
        };
        for candidate in &self.candidates {
            f.write_str(&clean(&candidate.value))?;
            if let Some(about) = &candidate.about {
                write!(f, "\t{}", shortened(&clean(about)))?;
            }
            f.write_str("\n")?;
        }
        writeln!(f, ":{}", self.directive)
    }
}

/// Cut at a word, if it is long.
fn shortened(text: &str) -> String {
    const LENGTH: usize = 60;
    if text.chars().count() <= LENGTH {
        return text.into();
    }
    let cut: String = text.chars().take(LENGTH + 1).collect();
    let words = cut.rfind(' ').map_or("", |at| &cut[..at]);
    format!("{}...", words.trim_end())
}

fn candidate(value: impl Into<String>, about: Option<&str>) -> Candidate {
    Candidate {
        value: value.into(),
        about: about.map(str::to_string),
    }
}

/// These words, and no names of files.
fn only(candidates: Vec<Candidate>) -> Answer {
    Answer {
        candidates,
        directive: NO_FILES,
    }
}

/// Nothing, which leaves it to the shell to propose files.
fn nothing() -> Answer {
    Answer {
        candidates: vec![],
        directive: 0,
    }
}

// The project ---------------------------------------------------------------

/// The files that an answer depends on.
pub trait Project {
    /// The entry module of a command line that names none.
    fn entry(&self) -> String;
    /// A source file, if it can be read.
    fn read(&self, path: &str) -> Option<String>;
    /// What is in a directory, and whether each is a directory.
    fn list(&self, dir: &str) -> Vec<(String, bool)>;
}

pub struct OnDisk;

/// A module larger than this is not read.
const MAX_LENGTH: u64 = 4 * 1024 * 1024;

impl Project for OnDisk {
    fn entry(&self) -> String {
        locate_entry()
    }

    fn read(&self, path: &str) -> Option<String> {
        let length = fs::metadata(path).ok()?.len();
        let source = (length <= MAX_LENGTH).then(|| read_source(path).ok());
        source.flatten().map(|source| source.to_string())
    }

    fn list(&self, dir: &str) -> Vec<(String, bool)> {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        let named = entries.filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())));
        named.map(|(name, path)| (name, path.is_dir())).collect()
    }
}

/// The modules are acyclic. This bounds how long a chain of re-exports is
/// followed in one that is not written well.
const DEPTH: usize = 8;

/// The outline of a module with the functions it re-exports, under the
/// names that it publishes. What is in a dependency is not read.
fn published(project: &dyn Project, path: &str, above: &[String]) -> Outline {
    let source = project.read(path);
    let mut outline = source.map_or_else(Outline::default, |s| Outline::of(path, &s));
    if above.len() >= DEPTH {
        return outline;
    }
    let mut seen = above.to_vec();
    seen.push(path.into());
    let functions = |from: &str| {
        let is_local = from.starts_with("./") || from.starts_with("../");
        let target = collapse(&join(directory(path), from));
        if !is_local || seen.contains(&target) {
            return vec![];
        }
        let mut functions = published(project, &target, &seen).functions;
        functions.retain(|f| !f.internal);
        functions
    };
    let mut added = vec![];
    for (name, original, from) in &outline.reexports {
        let found = functions(from).into_iter().filter(|f| f.name == *original);
        added.extend(found.map(|f| Function {
            name: name.clone(),
            ..f
        }));
    }
    for (namespace, from) in &outline.namespaces {
        added.extend(functions(from).into_iter().map(|f| Function {
            name: format!("{namespace}.{}", f.name),
            ..f
        }));
    }
    outline.functions.extend(added);
    outline
}

// The command line ----------------------------------------------------------

/// What the words before the cursor say.
struct Line<'p> {
    project: &'p dyn Project,
    command: &'static Command<Action>,
    /// The options that were given, by their long names.
    used: Vec<&'static str>,
    module: String,
    outline: OnceCell<Outline>,
    /// How many words that are no options the command was given.
    words: usize,
    /// The option whose value is next.
    valued: Option<Value>,
    /// The namespace that the words before this one named, with its dot.
    namespace: String,
    /// The function that is called, whose arguments all that follows is
    /// (spec 11.2).
    call: Option<Call>,
    /// Whether all that follows is given to a program, as `cmd` does
    /// (11.8): lask knows nothing of it.
    of_program: bool,
}

struct Call {
    function: String,
    /// The keyword parameters that were given.
    used: Vec<String>,
    /// How many positional arguments were.
    words: usize,
    /// The keyword parameter whose value is next, and whether it is a
    /// flag, which has one only when that is `true` or `false`.
    valued: Option<(String, bool)>,
    /// Whether there was a `--`.
    is_plain: bool,
}

/// An option in a word: its name with the dashes, and its value, for
/// `--name=value`.
fn option(word: &str) -> Option<(&str, Option<&str>)> {
    if word == "-" || word == "--" || !word.starts_with('-') {
        return None;
    }
    match word.split_once('=') {
        Some((name, value)) if word.starts_with("--") => Some((name, Some(value))),
        _ => Some((word, None)),
    }
}

/// The name of a parameter in an option.
fn parameter(option: &str) -> String {
    let name = option.strip_prefix("--").or(option.strip_prefix('-'));
    kebab_to_snake(name.unwrap_or(option))
}

/// Whether a name begins with what is typed, `-` and `_` being the same
/// (spec 11.2).
fn begins(name: &str, typed: &str) -> bool {
    kebab_to_snake(name).starts_with(&kebab_to_snake(typed))
}

/// A name as the command line has it (spec 11.6). One of which an `_` is
/// typed stays as it is declared: a shell drops a candidate that does not
/// begin with what is typed.
fn shown(name: &str, typed: &str) -> String {
    if typed.contains('_') {
        name.into()
    } else {
        snake_to_kebab(name)
    }
}

/// What to propose for the last of the words after `lask`.
pub fn complete(project: &dyn Project, words: &[&str]) -> Answer {
    let (typed, before) = words.split_last().unwrap_or((&"", &[]));
    let mut line = Line {
        project,
        command: &LASK,
        used: vec![],
        module: project.entry(),
        outline: OnceCell::new(),
        words: 0,
        valued: None,
        namespace: String::new(),
        call: None,
        of_program: false,
    };
    before.iter().for_each(|word| line.read(word));
    line.propose(typed)
}

impl Line<'_> {
    fn outline(&self) -> &Outline {
        let read = || published(self.project, &self.module, &[]);
        self.outline.get_or_init(read)
    }

    fn function(&self, name: &str) -> Option<&Function> {
        self.outline().functions.iter().find(|f| f.name == name)
    }

    fn param(&self, function: &str, name: &str) -> Option<&Param> {
        let params = &self.function(function)?.params;
        params.iter().find(|p| p.name == name)
    }

    fn option(&self, name: &str) -> Option<Opt> {
        self.command.options().into_iter().find(|o| o.is(name))
    }

    fn what(&self) -> Option<What> {
        // A listing is for one function, which may be several words.
        let positional = self.command.positional(self.words)?;
        let is_over = positional.what == What::Function && self.words > 0;
        (!is_over).then_some(positional.what)
    }

    fn hands_over(&self) -> bool {
        matches!(&self.command.kind, Kind::Action { hands_over, .. } if *hands_over)
    }

    fn set_module(&mut self, path: &str) {
        self.module = path.into();
        self.outline = OnceCell::new();
    }

    /// Reads a word before the cursor.
    fn read(&mut self, word: &str) {
        if self.of_program {
            return;
        }
        if let Some(call) = self.call.take() {
            self.call = Some(self.argument(call, word));
            return;
        }
        if let Some(value) = self.valued.take() {
            if let Value::Module(_) = value {
                self.set_module(word);
            }
            return;
        }
        if let Some((name, given)) = option(word) {
            let Some(option) = self.option(name) else {
                return;
            };
            self.used.push(option.long);
            match (option.value, given) {
                (Value::Flag, _) => {}
                (Value::Module(_), Some(path)) => self.set_module(path),
                (_, Some(_)) => {}
                (value, None) => self.valued = Some(value),
            }
            return;
        }
        if let Some(command) = self.command.command(word) {
            self.command = command;
            self.used.clear();
            return;
        }
        match self.what() {
            Some(What::Function) => {
                let name = format!("{}{}", self.namespace, kebab_to_snake(word));
                let names = self.outline().functions.iter().map(|f| &f.name);
                if namespaces_of(names).contains(&name) {
                    self.namespace = name + ".";
                    return;
                }
                self.namespace.clear();
                if self.hands_over() {
                    self.call = Some(Call {
                        function: name,
                        used: vec![],
                        words: 0,
                        valued: None,
                        is_plain: false,
                    });
                }
            }
            Some(What::Command) => self.of_program = true,
            _ => {}
        }
        self.words += 1;
    }

    /// Reads an argument of the function.
    fn argument(&self, mut call: Call, word: &str) -> Call {
        let valued = call.valued.take();
        match option(word) {
            _ if call.is_plain => call.words += 1,
            _ if word == "--" => call.is_plain = true,
            Some((name, given)) => {
                let name = parameter(name);
                if given.is_none() {
                    let param = self.param(&call.function, &name);
                    call.valued = Some((name.clone(), param.is_some_and(|p| p.flag)));
                }
                call.used.push(name);
            }
            None => match valued {
                Some((_, is_flag)) if !is_flag || ["true", "false"].contains(&word) => {}
                _ => call.words += 1,
            },
        }
        call
    }

    /// What to propose for a word of which this is typed.
    fn propose(&self, typed: &str) -> Answer {
        if self.of_program {
            return nothing();
        }
        // A dash or two begin an option here.
        let option = option(typed).or(typed.starts_with('-').then_some((typed, None)));
        if let Some(call) = &self.call {
            return match option {
                _ if call.is_plain => nothing(),
                Some((name, Some(value))) => {
                    let param = self.param(&call.function, &parameter(name));
                    self.values_of(param, value).after(&format!("{name}="))
                }
                Some(_) => only(self.keywords(call, typed)),
                None => match &call.valued {
                    Some((name, _)) => self.values_of(self.param(&call.function, name), typed),
                    None => self.hint(call),
                },
            };
        }
        match option {
            Some((name, Some(value))) => match self.option(name).map(|o| o.value) {
                None | Some(Value::Flag) => nothing(),
                Some(takes) => self.option_values(takes, value).after(&format!("{name}=")),
            },
            Some(_) => only(self.options(typed)),
            None => match self.valued {
                Some(takes) => self.option_values(takes, typed),
                None => self.words(typed),
            },
        }
    }

    /// The options of the command that were not given yet.
    fn options(&self, typed: &str) -> Vec<Candidate> {
        let options = self.command.options();
        let is_given = |option: &Opt| self.used.contains(&option.long);
        // Of those that exclude each other, the others of one that was
        // given, and what can only come with one that was not.
        let mut refused: BTreeSet<&str> = self.used.iter().copied().collect();
        for takes in self.command.takes() {
            let Takes::OneOf(choices) = takes else {
                continue;
            };
            for (needed, with) in *choices {
                if !is_given(needed) {
                    refused.extend(with.map(|with| with.long));
                }
                let mut others = choices
                    .iter()
                    .filter(|(other, _)| other.long != needed.long);
                if others
                    .any(|(other, with)| is_given(other) || with.as_ref().is_some_and(is_given))
                {
                    refused.insert(needed.long);
                }
            }
        }
        let options = options.iter().filter(|o| !refused.contains(o.long));
        let long = options.clone().map(|o| (format!("--{}", o.long), o));
        let short = options.filter_map(|o| Some((format!("-{}", o.short?), o)));
        long.chain(short)
            .filter(|(name, _)| begins(name, typed))
            .map(|(name, option)| {
                // The default is no part of what it is in a few words.
                let about = option.help.split(" (default: ").next();
                candidate(name, about)
            })
            .collect()
    }

    fn option_values(&self, takes: Value, typed: &str) -> Answer {
        match takes {
            Value::Flag | Value::Text(_) | Value::Number(_) => only(vec![]),
            Value::Module(_) => self.paths(&Paths::Suffix(".lask".into()), typed),
            Value::OneOf(words) => only(chosen(words, typed)),
        }
    }

    /// What is no option: a command, or what the command takes here.
    fn words(&self, typed: &str) -> Answer {
        if let Kind::Group(_) = self.command.kind {
            let commands = self.command.commands();
            let named = commands.filter(|c| begins(c.name, typed));
            return only(named.map(|c| candidate(c.name, Some(c.about))).collect());
        }
        match self.what() {
            None => nothing(),
            Some(What::Any) => only(vec![]),
            Some(What::OneOf(words)) => only(chosen(words, typed)),
            Some(What::Source) => self.paths(&Paths::Suffix(".lask".into()), typed),
            Some(What::Function) => only(self.functions(typed)),
            // The name of a program, in which `-` and `_` are not the same
            // (spec 11.8).
            Some(What::Command) => {
                let commands = self.outline().commands.iter();
                let named = commands.filter(|(word, _)| word.starts_with(typed));
                only(
                    named
                        .map(|(w, env)| candidate(&**w, env.as_deref()))
                        .collect(),
                )
            }
            Some(What::Dependency) => {
                let path = match directory(&self.module) {
                    "." => PROJECT_FILE.into(),
                    dir => join(dir, PROJECT_FILE),
                };
                let file = self.project.read(&path);
                let file = file.and_then(|text| ProjectFile::parse(text.as_bytes()).ok());
                let names = file.into_iter().flat_map(|f| f.dependencies.into_keys());
                let named = names.filter(|name| begins(name, typed));
                only(named.map(|name| candidate(&*name, None)).collect())
            }
        }
    }

    /// The functions that can be called, by their next word: one in a
    /// namespace has several (spec 11.2). A dot in what is typed asks for
    /// the whole name as one.
    fn functions(&self, typed: &str) -> Vec<Candidate> {
        let is_whole = typed.contains('.');
        let mut seen = BTreeSet::new();
        let mut candidates = vec![];
        for function in self.outline().functions.iter().filter(|f| f.is_offered()) {
            let Some(name) = function.name.strip_prefix(&self.namespace) else {
                continue;
            };
            let word = match name.split_once('.') {
                Some((namespace, _)) if !is_whole => namespace,
                _ => name,
            };
            let about = function.summary.as_deref().filter(|_| word == name);
            let value = shown(word, typed);
            if begins(word, typed) && seen.insert(value.clone()) {
                candidates.push(candidate(value, about));
            }
        }
        candidates
    }

    /// The keyword parameters of the function that were not given yet, and
    /// `--help`, which a parameter of that name is not reached by (11.2).
    fn keywords(&self, call: &Call, typed: &str) -> Vec<Candidate> {
        let params = self.function(&call.function).map_or(&[][..], |f| &f.params);
        // One that is an environment keeps its default: no argument is one.
        let given: Vec<&Param> = params
            .iter()
            .filter(|p| p.kind == ParamKind::Keyword && !p.is_environment)
            .filter(|p| !call.used.contains(&p.name))
            .collect();
        let long = given.iter().filter(|p| p.name != "help");
        let long = long.map(|p| (format!("--{}", shown(&p.name, typed)), p.doc.as_deref()));
        let short = given.iter().filter(|p| p.name.chars().count() == 1);
        let short = short.map(|p| (format!("-{}", p.name), p.doc.as_deref()));
        let help = (!call.used.iter().any(|name| name == "help"))
            .then(|| ("--help".to_string(), Some("Show this function's help")));
        long.chain(short)
            .chain(help)
            .filter(|(name, _)| begins(name, typed))
            .map(|(name, about)| candidate(name, about))
            .collect()
    }

    fn values_of(&self, param: Option<&Param>, typed: &str) -> Answer {
        let Some(param) = param else {
            return only(vec![]);
        };
        let chosen = |values: &[String]| {
            let values = values.iter().filter(|v| begins(v, typed));
            only(values.map(|v| candidate(&**v, None)).collect())
        };
        match &param.values {
            Values::Unknown => nothing(),
            Values::OneOf(values) => chosen(values),
            // The keys that are written in the map, which is not evaluated.
            Values::KeysOf(map) => chosen(self.outline().maps.get(map).map_or(&[], Vec::as_slice)),
            Values::Path(paths) => self.paths(paths, typed),
        }
    }

    /// What the next positional argument is. Nothing knows its values.
    fn hint(&self, call: &Call) -> Answer {
        let params = self.function(&call.function).map_or(&[][..], |f| &f.params);
        let positional = params.iter().filter(|p| p.kind == ParamKind::Positional);
        let mut left = positional.skip(call.words);
        let variadic = || params.iter().find(|p| p.kind == ParamKind::Variadic);
        let hint = left.next().or_else(variadic).map(|param| {
            let ty = param.ty.iter().map(|ty| format!(" : {ty}"));
            let doc = param.doc.iter().map(|doc| format!(" - {doc}"));
            let about: String = [param.name.clone()]
                .into_iter()
                .chain(ty)
                .chain(doc)
                .collect();
            candidate(HINT, Some(&about))
        });
        Answer {
            candidates: hint.into_iter().collect(),
            directive: 0,
        }
    }

    /// The paths that begin with what is typed. They are found here and not
    /// by the shell, so that each has the same.
    fn paths(&self, wanted: &Paths, typed: &str) -> Answer {
        let (dir, base) = typed.split_at(typed.rfind('/').map_or(0, |at| at + 1));
        let listed = match dir {
            "" => ".",
            "/" => "/",
            _ => &dir[..dir.len() - 1],
        };
        let mut entries = self.project.list(listed);
        entries.sort();
        entries.retain(|(name, is_dir)| {
            let is_wanted = match wanted {
                Paths::Any => true,
                Paths::Directories => *is_dir,
                // That of a name which is no more than it is no suffix.
                Paths::Suffix(suffix) => {
                    *is_dir || (name.ends_with(suffix.as_str()) && name != suffix)
                }
            };
            let is_hidden = name.starts_with('.') && !base.starts_with('.');
            is_wanted && !is_hidden && name.starts_with(base)
        });
        let all_dirs = !entries.is_empty() && entries.iter().all(|(_, is_dir)| *is_dir);
        let path = |(name, is_dir): &(String, bool)| {
            let slash = if *is_dir { "/" } else { "" };
            candidate(format!("{dir}{name}{slash}"), None)
        };
        Answer {
            candidates: entries.iter().map(path).collect(),
            directive: NO_FILES + if all_dirs { NO_SPACE } else { 0 },
        }
    }
}

fn chosen(words: Words, typed: &str) -> Vec<Candidate> {
    let words = words.iter().filter(|(word, _)| begins(word, typed));
    words
        .map(|(word, about)| candidate(*word, Some(about)))
        .collect()
}

impl Answer {
    /// With `--name=` before each, as the word at the cursor has it.
    fn after(mut self, name: &str) -> Answer {
        for candidate in &mut self.candidates {
            candidate.value.insert_str(0, name);
        }
        self
    }
}
