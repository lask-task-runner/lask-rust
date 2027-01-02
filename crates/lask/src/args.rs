//! Command lines as data (spec 11.1): what each command takes is a table,
//! from which a command line is read, the help is written, and the shell
//! completion (11.7) proposes.

use std::collections::BTreeMap;

use lask_syntax::suggest::suggest;

/// An option of a command.
#[derive(Clone, Copy, Debug)]
pub struct Opt {
    /// Without its dashes.
    pub long: &'static str,
    pub short: Option<char>,
    pub value: Value,
    pub help: &'static str,
}

/// What an option takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    /// Nothing: it is given or not.
    Flag,
    /// Any text, called this in the help.
    Text(&'static str),
    Number(&'static str),
    /// The path of a module.
    Module(&'static str),
    OneOf(Words),
}

/// The words there are to choose from, each with what it means.
pub type Words = &'static [(&'static str, &'static str)];

fn names(words: Words) -> impl Iterator<Item = &'static str> {
    words.iter().map(|(word, _)| *word)
}

impl Value {
    fn name(self) -> String {
        match self {
            Value::Flag => String::new(),
            Value::Text(name) | Value::Number(name) | Value::Module(name) => name.into(),
            Value::OneOf(words) => names(words).collect::<Vec<_>>().join("|"),
        }
    }

    fn admits(self, text: &str) -> bool {
        match self {
            Value::Flag => false,
            Value::Text(_) | Value::Module(_) => true,
            Value::Number(_) => text.parse::<i64>().is_ok(),
            Value::OneOf(words) => names(words).any(|word| word == text),
        }
    }
}

/// What a command takes, in the order its usage shows it.
#[derive(Clone, Copy, Debug)]
pub enum Takes {
    Opt(Opt),
    /// One of these, each an option that is needed and one that may come
    /// with it.
    OneOf(&'static [(Opt, Option<Opt>)]),
    One(Positional),
    AtMostOne(Positional),
    Any(Positional),
}

#[derive(Clone, Copy, Debug)]
pub struct Positional {
    pub name: &'static str,
    pub what: What,
    pub help: &'static str,
}

/// What a word names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Any,
    Function,
    /// A command word that the module has.
    Command,
    Dependency,
    /// A Lask source file, or a directory with some.
    Source,
    OneOf(Words),
}

pub struct Command<A: 'static> {
    pub name: &'static str,
    pub about: &'static str,
    pub kind: Kind<A>,
}

pub enum Kind<A: 'static> {
    /// Its commands, under headings.
    Group(&'static [(&'static str, &'static [Command<A>])]),
    Action {
        takes: &'static [&'static [Takes]],
        /// The first word that is no option ends the options: what follows
        /// belongs to what it names (spec 11.2, 11.8).
        hands_over: bool,
        action: A,
    },
}

/// `-h`, which every command has but those that answer it themselves.
pub const HELP: Opt = Opt {
    long: "help",
    short: Some('h'),
    value: Value::Flag,
    help: "Show this help text",
};

/// What a command line gave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matches {
    options: BTreeMap<&'static str, String>,
    pub words: Vec<String>,
}

impl Matches {
    pub fn has(&self, option: &str) -> bool {
        self.options.contains_key(option)
    }

    pub fn value(&self, option: &str) -> Option<&str> {
        self.options.get(option).map(String::as_str)
    }

    pub fn number(&self, option: &str) -> Option<i64> {
        self.value(option)?.parse().ok()
    }
}

pub enum Parsed<A: 'static> {
    Run(&'static A, Matches),
    Help(String),
}

impl<A> Command<A> {
    pub fn takes(&self) -> impl Iterator<Item = &'static Takes> + use<A> {
        let takes = match &self.kind {
            Kind::Group(_) => &[][..],
            Kind::Action { takes, .. } => takes,
        };
        takes.iter().flat_map(|t| t.iter())
    }

    /// Its options, with that of the help.
    pub fn options(&self) -> Vec<Opt> {
        let mut options = Vec::new();
        for takes in self.takes() {
            match takes {
                Takes::Opt(opt) => options.push(*opt),
                Takes::OneOf(choices) => {
                    for (needed, with) in *choices {
                        options.push(*needed);
                        options.extend(*with);
                    }
                }
                _ => {}
            }
        }
        if !options.iter().any(|o| o.long == HELP.long) {
            options.push(HELP);
        }
        options
    }

    /// The word it takes at a position.
    pub fn positional(&self, at: usize) -> Option<Positional> {
        let mut left = at;
        for takes in self.takes() {
            match takes {
                Takes::Any(p) => return Some(*p),
                Takes::One(p) | Takes::AtMostOne(p) if left == 0 => return Some(*p),
                Takes::One(_) | Takes::AtMostOne(_) => left -= 1,
                _ => {}
            }
        }
        None
    }

    pub fn commands(&self) -> impl Iterator<Item = &'static Command<A>> {
        let sections = match &self.kind {
            Kind::Group(sections) => sections,
            Kind::Action { .. } => &[][..],
        };
        sections.iter().flat_map(|(_, commands)| commands.iter())
    }

    pub fn command(&self, name: &str) -> Option<&'static Command<A>> {
        self.commands().find(|c| c.name == name)
    }
}

impl<A> Command<A> {
    /// Reads a command line.
    ///
    /// # Errors
    /// What is wrong with it, followed by the usage of the command.
    pub fn parse(&'static self, args: &[String]) -> Result<Parsed<A>, String> {
        self.parse_as(&mut vec![self.name], args)
    }

    fn parse_as(
        &'static self,
        path: &mut Vec<&'static str>,
        args: &[String],
    ) -> Result<Parsed<A>, String> {
        let Kind::Action { action, .. } = &self.kind else {
            return self.subcommand(path, args);
        };
        let path = path.join(" ");
        let mut matches = Matches::default();
        match self.read(&mut matches, args) {
            Ok(true) => Ok(Parsed::Help(self.help(&path))),
            Ok(false) => Ok(Parsed::Run(action, matches)),
            Err(why) => Err(format!("{why}\n\n{}", self.usage(&path))),
        }
    }

    fn subcommand(
        &'static self,
        path: &mut Vec<&'static str>,
        args: &[String],
    ) -> Result<Parsed<A>, String> {
        let Some((first, rest)) = args.split_first() else {
            let help = self.help(&path.join(" "));
            return Err(format!("a subcommand is needed\n\n{help}"));
        };
        if ["--help", "-h"].contains(&&**first) {
            return Ok(Parsed::Help(self.help(&path.join(" "))));
        }
        if let Some(command) = self.command(first) {
            path.push(command.name);
            return command.parse_as(path, rest);
        }
        let usage = self.usage(&path.join(" "));
        let kind = if first.starts_with('-') {
            "option"
        } else {
            "command"
        };
        let near = suggest(
            first.trim_start_matches('-'),
            self.commands().map(|c| c.name),
        );
        Err(format!(
            "no such {kind}: '{first}'{}\n\n{usage}",
            meant(&near)
        ))
    }

    /// Reads the options and words of a command. True when it was asked for
    /// its help.
    fn read(&self, matches: &mut Matches, args: &[String]) -> Result<bool, String> {
        let hands_over = matches!(
            self.kind,
            Kind::Action {
                hands_over: true,
                ..
            }
        );
        let options = self.options();
        let helps_itself = self
            .takes()
            .any(|t| matches!(t, Takes::Opt(o) if o.long == HELP.long));
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                matches.words.extend(args.by_ref().cloned());
                break;
            }
            if !arg.starts_with('-') || arg == "-" {
                matches.words.push(arg.clone());
                if hands_over {
                    matches.words.extend(args.by_ref().cloned());
                }
                continue;
            }
            let (name, given) = match arg.split_once('=') {
                Some((name, value)) if arg.starts_with("--") => (name, Some(value.to_string())),
                _ => (arg.as_str(), None),
            };
            let Some(option) = options.iter().find(|o| o.is(name)) else {
                let names: Vec<String> = options.iter().map(|o| format!("--{}", o.long)).collect();
                let near = suggest(name, &names);
                return Err(format!("no such option: '{name}'{}", meant(&near)));
            };
            if option.long == HELP.long && !helps_itself {
                return Ok(true);
            }
            let value = match (option.value, given) {
                (Value::Flag, None) => String::new(),
                (Value::Flag, Some(_)) => return Err(format!("option {name} takes no value")),
                (_, Some(value)) => value,
                (_, None) => args
                    .next()
                    .ok_or_else(|| format!("option {name} needs a value"))?
                    .clone(),
            };
            if option.value != Value::Flag && !option.value.admits(&value) {
                let wanted = option.value.name();
                return Err(format!("option {name}: '{value}' is not {wanted}"));
            }
            if matches.options.insert(option.long, value).is_some() {
                return Err(format!("option {name} is given more than once"));
            }
        }
        self.complete(matches).map(|()| false)
    }

    /// Whether what a command needs was given, and nothing too much.
    fn complete(&self, matches: &Matches) -> Result<(), String> {
        let mut words = matches.words.iter();
        for takes in self.takes() {
            match takes {
                Takes::Opt(_) => {}
                Takes::One(p) | Takes::AtMostOne(p) => match words.next() {
                    Some(word) if !p.admits(word) => {
                        return Err(format!("'{word}' is not {}", p.name));
                    }
                    None if matches!(takes, Takes::One(_)) => {
                        return Err(format!("{} is missing", p.name));
                    }
                    _ => {}
                },
                Takes::Any(_) => words = [].iter(),
                Takes::OneOf(choices) => {
                    let given: Vec<_> = choices
                        .iter()
                        .filter(|(needed, _)| matches.has(needed.long))
                        .collect();
                    let [(needed, with)] = given[..] else {
                        let names: Vec<String> = choices
                            .iter()
                            .map(|(o, _)| format!("--{}", o.long))
                            .collect();
                        let names = names.join(" or ");
                        return Err(match given.len() {
                            0 => format!("{names} is missing"),
                            _ => format!("only one of {names} can be given"),
                        });
                    };
                    let others = choices.iter().filter_map(|(_, with)| *with);
                    for other in others.filter(|o| matches.has(o.long)) {
                        if with.is_none_or(|w| w.long != other.long) {
                            return Err(format!(
                                "--{} cannot be given with --{}",
                                other.long, needed.long
                            ));
                        }
                    }
                }
            }
        }
        match words.next() {
            Some(word) => Err(format!("unexpected argument: '{word}'")),
            None => Ok(()),
        }
    }
}

/// What a misspelt word may have been, after the message that it is not
/// known.
fn meant(near: &[String]) -> String {
    lask_syntax::diagnostic::did_you_mean(near).map_or(String::new(), |d| format!("; {d}"))
}

impl Positional {
    fn admits(&self, word: &str) -> bool {
        match self.what {
            What::OneOf(words) => names(words).any(|w| w == word),
            _ => true,
        }
    }
}

impl Opt {
    /// Whether a name, with its dashes, is its.
    pub fn is(&self, name: &str) -> bool {
        match name.strip_prefix("--") {
            Some(long) => long == self.long,
            None => self
                .short
                .is_some_and(|s| name.strip_prefix('-') == Some(&s.to_string())),
        }
    }

    fn names(&self, separator: &str) -> String {
        match self.short {
            Some(short) => format!("-{short}{separator}--{}", self.long),
            None => format!("--{}", self.long),
        }
    }

    /// As a usage line has it, without brackets.
    fn usage(&self) -> String {
        match self.value {
            Value::Flag => self.names("|"),
            value => format!("{} {}", self.names("|"), value.name()),
        }
    }

    fn label(&self) -> String {
        match self.value {
            Value::Flag => self.names(","),
            value => format!("{} {}", self.names(","), value.name()),
        }
    }
}

// Help ----------------------------------------------------------------------

const WIDTH: usize = 80;
/// Where the descriptions of a list begin.
const COLUMN: usize = 27;

impl<A> Command<A> {
    /// How it is called, and what it does.
    pub fn usage(&self, path: &str) -> String {
        let usage = self.usage_line(path);
        match self.about {
            "" => usage,
            about => format!("{usage}\n\n{}", wrapped(about, 2)),
        }
    }

    fn usage_line(&self, path: &str) -> String {
        let mut words: Vec<String> = self
            .takes()
            .map(|takes| match takes {
                Takes::Opt(option) => format!("[{}]", option.usage()),
                Takes::OneOf(choices) => {
                    let choice = |(needed, with): &(Opt, Option<Opt>)| match with {
                        Some(with) => format!("{} [{}]", needed.usage(), with.usage()),
                        None => needed.usage(),
                    };
                    let choices: Vec<String> = choices.iter().map(choice).collect();
                    format!("({})", choices.join(" | "))
                }
                Takes::One(p) => p.name.into(),
                Takes::AtMostOne(p) => format!("[{}]", p.name),
                Takes::Any(p) => format!("[{}...]", p.name),
            })
            .collect();
        if matches!(self.kind, Kind::Group(_)) {
            words.push("COMMAND".into());
        }
        let mut out = format!("Usage: {path} ");
        let indent = out.chars().count();
        let mut column = indent;
        let last = words.len().saturating_sub(1);
        for (i, word) in words.iter().enumerate() {
            let length = word.chars().count();
            if column > indent && column + length > WIDTH {
                out.push_str(&format!("\n{:indent$}", ""));
                column = indent;
            }
            out.push_str(word);
            column += length + 1;
            if i < last {
                out.push(' ');
            }
        }
        out
    }

    pub fn help(&self, path: &str) -> String {
        self.help_about(path, self.about)
    }

    /// The help, with another description than the list of commands has.
    pub fn help_about(&self, path: &str, about: &str) -> String {
        let mut out = self.usage_line(path);
        if !about.is_empty() {
            out.push_str(&format!("\n\n{}", wrapped(about, 2)));
        }
        out.push_str("\n\nAvailable options:");
        let mut row = |label: &str, text: &str| {
            let mut line = format!("\n  {label}");
            let length = line.chars().count() - 1;
            // The description of a long label begins on the next line.
            let text = wrapped(text, COLUMN);
            if length < COLUMN {
                line.push_str(&text[length..]);
            } else {
                line.push_str(&format!("\n{text}"));
            }
            out.push_str(&line);
        };
        let options = self.options();
        // In the order of the usage, each word that has a description in its
        // place.
        let mut listed: Vec<(String, &str)> = Vec::new();
        for takes in self.takes() {
            match takes {
                Takes::Opt(o) => listed.push((o.label(), o.help)),
                Takes::OneOf(choices) => {
                    for (needed, with) in *choices {
                        listed.push((needed.label(), needed.help));
                        listed.extend(with.map(|w| (w.label(), w.help)));
                    }
                }
                Takes::One(p) | Takes::AtMostOne(p) if !p.help.is_empty() => {
                    listed.push((p.name.into(), p.help));
                }
                Takes::Any(p) if !p.help.is_empty() => {
                    listed.push((format!("{}...", p.name), p.help));
                }
                _ => {}
            }
        }
        if !listed.iter().any(|(label, _)| *label == HELP.label()) {
            listed.push((options[options.len() - 1].label(), HELP.help));
        }
        for (label, text) in &listed {
            row(label, text);
        }
        if let Kind::Group(sections) = &self.kind {
            for (title, commands) in *sections {
                out.push_str(&format!("\n\n{title}"));
                for command in *commands {
                    let text = wrapped(command.about, COLUMN);
                    out.push_str(&format!("\n  {}", command.name));
                    out.push_str(&text[2 + command.name.len()..]);
                }
            }
        }
        out
    }
}

/// Text in lines of the width of a terminal, each indented.
fn wrapped(text: &str, indent: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= WIDTH => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(format!("{:indent$}{word}", "")),
        }
    }
    lines.join("\n")
}
