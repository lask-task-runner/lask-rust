//! Command schemas (spec ch. 5 and appendix A): what a command
//! declaration says about the options and subcommands of a program, and
//! the check of a command string against it.
//!
//! A schema is a value of the built-in type `CommandSchema`, written so
//! that it is known without evaluation. Elaboration reads it as a
//! [`Static`] tree, and [`Schema::from_static`] validates that.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::diagnostic::did_you_mean;
use lask_syntax::number::Number;
use lask_syntax::shell::{ShellWord, SimpleCommand};
use lask_syntax::span::Span;
use lask_syntax::suggest::suggest;

/// A value known without evaluation, with where each part is written.
#[derive(Clone, Debug, PartialEq)]
pub struct Static {
    pub span: Span,
    pub value: StaticValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StaticValue {
    Null,
    Bool(bool),
    Number(Number),
    Text(Arc<str>),
    Array(Vec<Static>),
    Object(Vec<(Arc<str>, Static)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    root: Spec,
    /// By path: words separated by single spaces.
    subcommands: BTreeMap<String, Spec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Spec {
    closed: bool,
    /// None: the style of the parent, and `gnu` at the root.
    style: Option<Style>,
    options: Vec<CommandOption>,
    /// None: true in the `gnu` style, false in `single-dash`.
    intermixed: Option<bool>,
    stop_at_first_positional: bool,
    /// A positional argument that names no subcommand is an argument of
    /// this spec: `grype alpine:3.20` beside `grype db update`.
    subcommand_optional: bool,
    /// Whether a long option may be shortened to a unique prefix. None:
    /// as the parent, and false at the root.
    abbreviations: Option<bool>,
    description: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Gnu,
    SingleDash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOption {
    names: Vec<Arc<str>>,
    value: ValueKind,
    values: Option<Vec<Arc<str>>>,
    global: bool,
    /// What follows the option and its value belongs to another program,
    /// as with `python -m`.
    stops: bool,
    /// The value follows the name in the same word, as with `-Xmx2g`: a
    /// word that begins with the name is this option.
    prefix: bool,
    description: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValueKind {
    None,
    Required,
    Optional,
}

/// What is wrong with a schema, and where.
type Invalid = (Span, String);

// Validation

struct Fields<'a>(&'a [(Arc<str>, Static)]);

impl<'a> Fields<'a> {
    fn of(s: &'a Static) -> Result<Fields<'a>, Invalid> {
        match &s.value {
            StaticValue::Object(fields) => Ok(Fields(fields)),
            _ => Err((s.span.clone(), "expected a record".into())),
        }
    }

    /// A field that is given, and not as null.
    fn get(&self, name: &str) -> Option<&'a Static> {
        self.0
            .iter()
            .find(|(n, _)| &**n == name)
            .map(|(_, v)| v)
            .filter(|v| v.value != StaticValue::Null)
    }

    fn flag(&self, name: &str) -> Result<bool, Invalid> {
        Ok(self.optional_bool(name)?.unwrap_or(false))
    }

    fn optional_bool(&self, name: &str) -> Result<Option<bool>, Invalid> {
        self.get(name)
            .map(|s| match s.value {
                StaticValue::Bool(b) => Ok(b),
                _ => Err((s.span.clone(), "expected a Bool".into())),
            })
            .transpose()
    }

    fn text(&self, name: &str) -> Result<Option<Arc<str>>, Invalid> {
        self.get(name).map(text).transpose()
    }
}

fn text(s: &Static) -> Result<Arc<str>, Invalid> {
    match &s.value {
        StaticValue::Text(t) => Ok(t.clone()),
        _ => Err((s.span.clone(), "expected a string".into())),
    }
}

fn array(s: &Static) -> Result<&[Static], Invalid> {
    match &s.value {
        StaticValue::Array(items) => Ok(items),
        _ => Err((s.span.clone(), "expected an array".into())),
    }
}

fn require(ok: bool, span: &Span, message: impl FnOnce() -> String) -> Result<(), Invalid> {
    if ok {
        Ok(())
    } else {
        Err((span.clone(), message()))
    }
}

fn spec(s: &Static) -> Result<Spec, Invalid> {
    let fields = Fields::of(s)?;
    Ok(Spec {
        closed: fields.flag("closed")?,
        style: fields
            .get("style")
            .map(|v| match &*text(v)? {
                "gnu" => Ok(Style::Gnu),
                "single-dash" => Ok(Style::SingleDash),
                other => Err((
                    v.span.clone(),
                    format!("'style' must be \"gnu\" or \"single-dash\", not \"{other}\""),
                )),
            })
            .transpose()?,
        options: match fields.get("options") {
            Some(v) => array(v)?.iter().map(option).collect::<Result<_, _>>()?,
            None => vec![],
        },
        intermixed: fields.optional_bool("intermixed")?,
        stop_at_first_positional: fields.flag("stop_at_first_positional")?,
        subcommand_optional: fields.flag("subcommand_optional")?,
        abbreviations: fields.optional_bool("abbreviations")?,
        description: fields.text("description")?,
    })
}

fn option(s: &Static) -> Result<CommandOption, Invalid> {
    let fields = Fields::of(s)?;
    let names = s_names(s, &fields)?;
    let value = match fields.get("value") {
        None => ValueKind::None,
        Some(v) => match &*text(v)? {
            "none" => ValueKind::None,
            "required" => ValueKind::Required,
            "optional" => ValueKind::Optional,
            other => {
                return Err((
                    v.span.clone(),
                    format!(
                        "'value' must be \"none\", \"required\" or \"optional\", not \"{other}\""
                    ),
                ));
            }
        },
    };
    let values = match fields.get("values") {
        None => None,
        Some(v) => {
            require(value != ValueKind::None, &v.span, || {
                "'values' is given for an option that takes no value".into()
            })?;
            let values = array(v)?.iter().map(text).collect::<Result<Vec<_>, _>>()?;
            require(!values.is_empty(), &v.span, || {
                "'values' must list at least one value".into()
            })?;
            Some(values)
        }
    };
    let global = fields.flag("global")?;
    let stops = fields.flag("stops")?;
    let prefix = fields.flag("prefix")?;
    require(!prefix || value != ValueKind::None, &s.span, || {
        "an option with 'prefix' takes a value, written right after its name".into()
    })?;
    require(
        prefix || names.iter().all(|n| n.starts_with('-')),
        &s.span,
        || "only an option with 'prefix' may have a name beginning with '+'".into(),
    )?;
    Ok(CommandOption {
        names,
        value,
        values,
        global,
        stops,
        prefix,
        description: fields.text("description")?,
    })
}

fn s_names(s: &Static, fields: &Fields) -> Result<Vec<Arc<str>>, Invalid> {
    let Some((_, given)) = fields.0.iter().find(|(n, _)| &**n == "names") else {
        return Err((s.span.clone(), "an option must give 'names'".into()));
    };
    let names = array(given)?
        .iter()
        .map(|v| {
            let name = text(v)?;
            let valid = (name.starts_with('-') || name.starts_with('+'))
                && &*name != "-"
                && &*name != "--"
                && !name.contains([' ', '\t', '\n', '=', '\'', '"', '\\']);
            require(valid, &v.span, || {
                format!(
                    "'{name}' is not an option name: it must begin with '-' or '+', not be '-' or '--', and contain no whitespace, '=' or quotation character"
                )
            })?;
            Ok(name)
        })
        .collect::<Result<Vec<_>, Invalid>>()?;
    require(!names.is_empty(), &s.span, || {
        "an option must have at least one name".into()
    })?;
    Ok(names)
}

fn valid_path(path: &str) -> bool {
    path.split(' ')
        .all(|w| !w.is_empty() && !w.starts_with('-') && !w.contains(['\t', '\n', '\'', '"', '\\']))
}

/// The path above another; none above the root, which is `""`.
fn parent(path: &str) -> Option<&str> {
    if path.is_empty() {
        return None;
    }
    Some(path.rsplit_once(' ').map_or("", |(p, _)| p))
}

fn last_word(path: &str) -> &str {
    path.rsplit_once(' ').map_or(path, |(_, w)| w)
}

fn shown(word: &str, path: &str) -> String {
    if path.is_empty() {
        word.to_string()
    } else {
        format!("{word} {path}")
    }
}

impl Schema {
    /// Read and validate one `CommandSchema` value. Its type has been
    /// checked; what is left is what the type cannot say (appendix A).
    pub fn from_static(s: &Static) -> Result<Schema, (Span, String)> {
        let fields = Fields::of(s)?;
        let Some((_, root)) = fields.0.iter().find(|(n, _)| &**n == "root") else {
            return Err((s.span.clone(), "a command schema must give 'root'".into()));
        };
        let root = spec(root)?;
        let mut given = Vec::new();
        if let Some(subcommands) = fields.get("subcommands") {
            for (path, v) in Fields::of(subcommands)?.0 {
                require(valid_path(path), &v.span, || {
                    format!(
                        "the subcommand path '{path}' must be words separated by single spaces, none of them beginning with '-'"
                    )
                })?;
                given.push((path, &v.span, spec(v)?));
            }
        }
        let subcommands: BTreeMap<String, Spec> = given
            .iter()
            .map(|(path, _, spec)| (path.to_string(), spec.clone()))
            .collect();
        for (path, span, _) in &given {
            let parent = parent(path).unwrap_or("");
            require(
                parent.is_empty() || subcommands.contains_key(parent),
                span,
                || format!("the subcommand '{path}' needs its parent '{parent}' in 'subcommands'"),
            )?;
        }
        let schema = Schema { root, subcommands };
        for path in std::iter::once("").chain(schema.subcommands.keys().map(String::as_str)) {
            schema.check_duplicates(path, &s.span)?;
        }
        Ok(schema)
    }

    /// Each spec, with the global options of those above it, names each
    /// option once.
    fn check_duplicates(&self, path: &str, span: &Span) -> Result<(), Invalid> {
        let mut seen: Vec<&str> = Vec::new();
        for name in self.options_at(path).into_iter().flat_map(|o| &o.names) {
            require(!seen.contains(&&**name), span, || {
                let at = if path.is_empty() {
                    String::new()
                } else {
                    format!(" for the subcommand '{path}'")
                };
                format!("the option '{name}' is given twice{at}")
            })?;
            seen.push(name);
        }
        Ok(())
    }

    fn spec_at(&self, path: &str) -> &Spec {
        self.subcommands.get(path).unwrap_or(&self.root)
    }

    /// The options that apply at a path: its own, and the global ones
    /// above it.
    fn options_at(&self, path: &str) -> Vec<&CommandOption> {
        let above = std::iter::successors(parent(path), |p| parent(p))
            .flat_map(|p| self.spec_at(p).options.iter().filter(|o| o.global));
        self.spec_at(path).options.iter().chain(above).collect()
    }

    /// A setting at a path, or the nearest one above it that gives it.
    fn inherited<T>(&self, path: &str, of: impl Fn(&Spec) -> Option<T>) -> Option<T> {
        std::iter::successors(Some(path), |p| parent(p)).find_map(|p| of(self.spec_at(p)))
    }

    fn style_at(&self, path: &str) -> Style {
        self.inherited(path, |s| s.style).unwrap_or(Style::Gnu)
    }

    fn children<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, &'a Spec)> {
        self.subcommands
            .iter()
            .filter(move |(k, _)| parent(k) == Some(path))
            .map(|(k, s)| (k.as_str(), s))
    }

    fn option_named(&self, path: &str, name: &str) -> Option<&CommandOption> {
        self.options_at(path)
            .into_iter()
            .find(|o| o.names.iter().any(|n| &**n == name))
    }

    /// The option with its value in the same word that a word is, by the
    /// longest name the word begins with, and the length of that name.
    fn option_prefixing(&self, path: &str, word: &str) -> Option<(Arc<str>, &CommandOption)> {
        let mut best: Option<(Arc<str>, &CommandOption)> = None;
        for o in self.options_at(path).into_iter().filter(|o| o.prefix) {
            for n in &o.names {
                if word.len() > n.len()
                    && word.starts_with(&**n)
                    && best.as_ref().is_none_or(|(b, _)| n.len() > b.len())
                {
                    best = Some((n.clone(), o));
                }
            }
        }
        best
    }
}

// Checking

/// Something wrong with one invocation. One that is not sure is an
/// unknown option or subcommand of a spec that is not closed, which the
/// program may still accept.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub span: Span,
    pub sure: bool,
    pub message: String,
}

/// What a word of an invocation is to its schema.
#[derive(Clone, Debug, PartialEq)]
pub enum Role {
    /// An option of the spec at the path, under the name written.
    Option(String, Arc<str>, CommandOption),
    /// The value of an option.
    Value(String, Arc<str>, CommandOption),
    /// The word selecting the subcommand at the path.
    Subcommand(String),
    /// A positional argument of the spec at the path.
    Argument(String),
}

/// An option whose value is the next word, as it is named.
#[derive(Clone, Debug, PartialEq)]
pub struct Awaiting {
    option: CommandOption,
    name: Arc<str>,
    span: Span,
}

/// Where reading an invocation ended.
#[derive(Clone, Debug, PartialEq)]
pub enum WalkEnd {
    Wrong(Finding),
    /// At a word that cannot be read, or where options are no longer
    /// read.
    Stopped,
    /// At the end of the words.
    Done {
        path: String,
        awaiting: Option<Awaiting>,
        /// Whether a subcommand may still follow.
        open: bool,
    },
}

/// The words read, with the role of each, and where reading ended. A
/// cluster of single-letter options gives its word several roles.
#[derive(Clone, Debug, PartialEq)]
pub struct Walk {
    pub roles: Vec<(ShellWord, Role)>,
    pub end: WalkEnd,
}

impl Schema {
    /// Check a simple command, whose command word is `word`. Checking
    /// stops at the first word it cannot read (spec ch. 5), and at the
    /// first finding.
    pub fn check(&self, word: &str, command: &SimpleCommand) -> Option<Finding> {
        match self.walk(word, &command.args).end {
            WalkEnd::Wrong(finding) => Some(finding),
            WalkEnd::Done {
                path,
                awaiting: Some(a),
                ..
            } if !command.cut && a.option.value == ValueKind::Required => Some(Finding {
                span: a.span,
                sure: true,
                message: format!(
                    "the option '{}' of '{}' requires a value",
                    a.name,
                    shown(word, &path)
                ),
            }),
            _ => None,
        }
    }

    /// Read the words of an invocation of `word`.
    pub fn walk(&self, word: &str, args: &[ShellWord]) -> Walk {
        let mut walker = Walker {
            schema: self,
            word,
            path: String::new(),
            positional: false,
            awaiting: None,
            roles: Vec::new(),
        };
        let end = match args.iter().try_for_each(|w| walker.word(w)) {
            Err(end) => end,
            Ok(()) => WalkEnd::Done {
                open: walker.open(),
                path: walker.path,
                awaiting: walker.awaiting,
            },
        };
        Walk {
            roles: walker.roles,
            end,
        }
    }
}

struct Walker<'a> {
    schema: &'a Schema,
    word: &'a str,
    path: String,
    /// A positional argument has been read at this level.
    positional: bool,
    awaiting: Option<Awaiting>,
    roles: Vec<(ShellWord, Role)>,
}

/// Go on to the next word, or end.
type Step = Result<(), WalkEnd>;

impl<'a> Walker<'a> {
    fn open(&self) -> bool {
        !self.positional && self.schema.children(&self.path).next().is_some()
    }

    fn role(&mut self, w: &ShellWord, role: Role) {
        self.roles.push((w.clone(), role));
    }

    fn option_role(&mut self, w: &ShellWord, name: &Arc<str>, o: &CommandOption) {
        self.role(w, Role::Option(self.path.clone(), name.clone(), o.clone()));
    }

    fn here(&self) -> String {
        shown(self.word, &self.path)
    }

    fn word(&mut self, w: &ShellWord) -> Step {
        if let Some(a) = self.awaiting.take() {
            if !w.single {
                return Err(WalkEnd::Stopped);
            }
            self.value(&a.option, &a.name, w, &w.prefix)?;
            self.role(
                w,
                Role::Value(self.path.clone(), a.name.clone(), a.option.clone()),
            );
            return self.after(&a.option);
        }
        if !w.single {
            return Err(WalkEnd::Stopped);
        }
        let text = w.prefix.as_str();
        if !w.literal {
            return Err(if text.starts_with('-') {
                self.partial(w)
            } else {
                WalkEnd::Stopped
            });
        }
        if text == "--" {
            return Err(WalkEnd::Stopped);
        }
        // rustup's +toolchain: a word an option named with '+' begins
        if text.starts_with('+') && self.schema.option_prefixing(&self.path, text).is_some() {
            return self.long(text, w);
        }
        if text == "-" || !text.starts_with('-') {
            return self.positional(text, w);
        }
        match self.schema.style_at(&self.path) {
            Style::SingleDash => self.long(self.normalised(text), w),
            Style::Gnu if text.starts_with("--") => self.long(text, w),
            Style::Gnu => match self.schema.option_prefixing(&self.path, text) {
                // A word that begins with a name of several letters of an
                // option with prefix is that option before it is single
                // letters: -isystem/usr/include is not -i -s -y ...
                Some((n, _)) if n.chars().count() > 2 => self.long(text, w),
                _ => self.cluster(&text[1..], w),
            },
        }
    }

    /// A word with a dynamic part. Its option is known only when the
    /// literal start runs past the name, to an '='.
    fn partial(&mut self, w: &ShellWord) -> WalkEnd {
        let schema = self.schema;
        let text = self.normalised(&w.prefix).to_string();
        let plain = w.prefix.split('=').next().unwrap_or("");
        if let Some((name, o)) = schema.option_prefixing(&self.path, &text)
            && schema.option_named(&self.path, plain).is_none()
        {
            self.option_role(w, &name, o);
            return WalkEnd::Stopped;
        }
        let Some((name, _)) = text.split_once('=') else {
            return WalkEnd::Stopped;
        };
        if !name.starts_with("--") && schema.style_at(&self.path) != Style::SingleDash {
            return WalkEnd::Stopped;
        }
        match schema.option_named(&self.path, name) {
            None => self.unknown(name, w),
            Some(o) if o.value == ValueKind::None => self.no_value(name, w),
            Some(o) => {
                self.option_role(w, &name.into(), o);
                WalkEnd::Stopped
            }
        }
    }

    fn positional(&mut self, text: &str, w: &ShellWord) -> Step {
        let spec = self.schema.spec_at(&self.path);
        if self.open() {
            let path = if self.path.is_empty() {
                text.to_string()
            } else {
                format!("{} {text}", self.path)
            };
            if self.schema.subcommands.contains_key(&path) {
                self.role(w, Role::Subcommand(path.clone()));
                self.path = path;
                self.positional = false;
                return Ok(());
            }
            if !spec.subcommand_optional {
                let names = self.schema.children(&self.path).map(|(k, _)| last_word(k));
                return Err(WalkEnd::Wrong(Finding {
                    span: w.span.clone(),
                    sure: spec.closed,
                    message: format!(
                        "'{}' has no subcommand '{text}'{}",
                        self.here(),
                        meant(text, names)
                    ),
                }));
            }
        }
        self.role(w, Role::Argument(self.path.clone()));
        let intermixed = spec
            .intermixed
            .unwrap_or(self.schema.style_at(&self.path) == Style::Gnu);
        if spec.stop_at_first_positional || !intermixed {
            return Err(WalkEnd::Stopped);
        }
        self.positional = true;
        Ok(())
    }

    /// `--name`, `--name=value`, or in the single-dash style `-name`.
    fn long(&mut self, text: &str, w: &ShellWord) -> Step {
        let schema = self.schema;
        let (written, value) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };
        match self.long_option(written) {
            Long::One(name, o) => {
                self.option_role(w, &name, o);
                match value {
                    Some(_) if o.value == ValueKind::None => Err(self.no_value(&name, w)),
                    Some(value) => {
                        self.value(o, &name, w, value)?;
                        self.after(o)
                    }
                    None => self.expect_value(o, name, w),
                }
            }
            Long::Several(names) => Err(WalkEnd::Wrong(Finding {
                span: w.span.clone(),
                sure: schema.spec_at(&self.path).closed,
                message: format!(
                    "'{written}' of '{}' is ambiguous: it begins {}",
                    self.here(),
                    quoted(&names)
                ),
            })),
            Long::None => match schema.option_prefixing(&self.path, text) {
                Some((name, o)) => {
                    self.option_role(w, &name, o);
                    self.value(o, &name, w, &text[name.len()..])?;
                    self.after(o)
                }
                None => Err(self.unknown(written, w)),
            },
        }
    }

    /// A long option by its name or, where the spec allows it, by a
    /// prefix of one long name.
    fn long_option(&self, written: &str) -> Long<'a> {
        let schema = self.schema;
        if let Some(o) = schema.option_named(&self.path, written) {
            return Long::One(written.into(), o);
        }
        let shortened = schema.inherited(&self.path, |s| s.abbreviations) == Some(true);
        if !shortened || !written.starts_with("--") || written.len() == 2 {
            return Long::None;
        }
        let mut hits: Vec<(Arc<str>, &CommandOption)> = Vec::new();
        for o in schema.options_at(&self.path) {
            for n in &o.names {
                if n.starts_with("--") && n.starts_with(written) {
                    hits.push((n.clone(), o));
                }
            }
        }
        match hits.first() {
            None => Long::None,
            Some((n, o)) if hits.iter().all(|(_, h)| h.names == o.names) => Long::One(n.clone(), o),
            Some(_) => Long::Several(hits.into_iter().map(|(n, _)| n).collect()),
        }
    }

    /// `-abc`: single-letter options, the first that takes a value
    /// taking the rest of the word.
    fn cluster(&mut self, letters: &str, w: &ShellWord) -> Step {
        for (i, c) in letters.char_indices() {
            let name: Arc<str> = format!("-{c}").into();
            let Some(o) = self.schema.option_named(&self.path, &name) else {
                return Err(self.unknown(&name, w));
            };
            self.option_role(w, &name, o);
            let more = &letters[i + c.len_utf8()..];
            if o.value == ValueKind::None {
                if o.stops {
                    return Err(WalkEnd::Stopped);
                }
            } else if more.is_empty() {
                return self.expect_value(o, name, w);
            } else {
                self.value(o, &name, w, more)?;
                return self.after(o);
            }
        }
        Ok(())
    }

    /// After an option with no value in its word.
    fn expect_value(&mut self, o: &CommandOption, name: Arc<str>, w: &ShellWord) -> Step {
        if o.value != ValueKind::Required {
            return self.after(o);
        }
        self.awaiting = Some(Awaiting {
            option: o.clone(),
            name,
            span: w.span.clone(),
        });
        Ok(())
    }

    /// The words after an option that stops reading belong to another
    /// program.
    fn after(&self, o: &CommandOption) -> Step {
        if o.stops {
            Err(WalkEnd::Stopped)
        } else {
            Ok(())
        }
    }

    /// In the single-dash style a name may be written with two dashes, as
    /// Go's flag package reads it, unless an option is named with two
    /// dashes itself (java's --class-path beside -cp).
    fn normalised<'t>(&self, text: &'t str) -> &'t str {
        let name = text.split('=').next().unwrap_or("");
        if self.schema.style_at(&self.path) == Style::SingleDash
            && text.starts_with("--")
            && self.schema.option_named(&self.path, name).is_none()
        {
            &text[1..]
        } else {
            text
        }
    }

    fn unknown(&self, name: &str, w: &ShellWord) -> WalkEnd {
        let names = self
            .schema
            .options_at(&self.path)
            .into_iter()
            .flat_map(|o| &o.names);
        WalkEnd::Wrong(Finding {
            span: w.span.clone(),
            sure: self.schema.spec_at(&self.path).closed,
            message: format!(
                "'{}' has no option '{name}'{}",
                self.here(),
                meant(name, names)
            ),
        })
    }

    fn no_value(&self, name: &str, w: &ShellWord) -> WalkEnd {
        WalkEnd::Wrong(Finding {
            span: w.span.clone(),
            sure: true,
            message: format!("the option '{name}' of '{}' takes no value", self.here()),
        })
    }

    /// Whether a value is one of those the option takes, when it lists
    /// them and the word is known.
    fn value(&self, o: &CommandOption, name: &str, w: &ShellWord, value: &str) -> Step {
        match &o.values {
            Some(values) if w.literal && !values.iter().any(|v| &**v == value) => {
                Err(WalkEnd::Wrong(Finding {
                    span: w.span.clone(),
                    sure: true,
                    message: format!(
                        "the option '{name}' of '{}' takes one of {}, not '{value}'",
                        self.here(),
                        quoted(values)
                    ),
                }))
            }
            _ => Ok(()),
        }
    }
}

enum Long<'a> {
    One(Arc<str>, &'a CommandOption),
    /// A prefix of several names.
    Several(Vec<Arc<str>>),
    None,
}

fn quoted(names: &[Arc<str>]) -> String {
    let names: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    names.join(", ")
}

fn meant<S: AsRef<str>>(name: &str, pool: impl Iterator<Item = S>) -> String {
    did_you_mean(&suggest(name, pool)).map_or(String::new(), |m| format!("; {m}"))
}

// Editor support

/// Something an editor may offer where a word of an invocation is being
/// written (appendix A).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub text: Arc<str>,
    pub kind: OfferKind,
    pub description: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferKind {
    Option,
    Subcommand,
    Value,
}

fn offered_values(o: &CommandOption) -> impl Iterator<Item = Offer> {
    o.values.iter().flatten().map(|v| Offer {
        text: v.clone(),
        kind: OfferKind::Value,
        description: None,
    })
}

impl Schema {
    /// What may be written after the given words of an invocation: the
    /// values of an option awaiting one, or else the options of the spec
    /// reached and, while one may follow, its subcommands. Nothing where
    /// reading stopped.
    pub fn offers_after(&self, word: &str, args: &[ShellWord]) -> Vec<Offer> {
        match self.walk(word, args).end {
            WalkEnd::Done {
                awaiting: Some(a), ..
            } => offered_values(&a.option).collect(),
            WalkEnd::Done { path, open, .. } => {
                let options = self.options_at(&path).into_iter().flat_map(|o| {
                    o.names.iter().map(|n| Offer {
                        text: n.clone(),
                        kind: OfferKind::Option,
                        description: o.description.clone(),
                    })
                });
                let subcommands = self.children(&path).filter(|_| open).map(|(k, s)| Offer {
                    text: last_word(k).into(),
                    kind: OfferKind::Subcommand,
                    description: s.description.clone(),
                });
                options.chain(subcommands).collect()
            }
            _ => vec![],
        }
    }

    /// The values the option a word names takes, for a word written
    /// `name=`.
    pub fn values_of(&self, word: &str, args: &[ShellWord], name: &str) -> Vec<Offer> {
        match self.walk(word, args).end {
            WalkEnd::Done { path, .. } => self
                .options_at(&path)
                .into_iter()
                .filter(|o| o.names.iter().any(|n| &**n == name))
                .flat_map(offered_values)
                .collect(),
            _ => vec![],
        }
    }

    /// What the schema says of the command itself.
    pub fn description(&self) -> Option<&str> {
        self.root.description.as_deref()
    }

    /// What a word of an invocation is, for hover, with the description
    /// of the schema.
    pub fn describe(&self, word: &str, role: &Role) -> String {
        let code = |names: &[Arc<str>]| {
            let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
            names.join(", ")
        };
        let described = |line: String, description: &Option<Arc<str>>| match description {
            Some(d) => format!("{line}\n\n{d}"),
            None => line,
        };
        match role {
            Role::Option(path, name, o) => {
                let others: Vec<Arc<str>> =
                    o.names.iter().filter(|n| *n != name).cloned().collect();
                let also = if others.is_empty() {
                    String::new()
                } else {
                    format!(" (also {})", code(&others))
                };
                let takes = match o.value {
                    ValueKind::None => "",
                    ValueKind::Required => ", takes a value",
                    ValueKind::Optional => ", takes an optional value after `=`",
                };
                let of = shown(word, path);
                described(
                    format!("`{name}` — option of `{of}`{also}{takes}"),
                    &o.description,
                )
            }
            Role::Value(path, name, o) => {
                let one_of = o
                    .values
                    .as_ref()
                    .map_or(String::new(), |vs| format!(": one of {}", code(vs)));
                format!("value of `{name}` (`{}`){one_of}", shown(word, path))
            }
            Role::Subcommand(path) => described(
                format!("`{}` — subcommand", shown(word, path)),
                &self.spec_at(path).description,
            ),
            Role::Argument(path) => format!("argument of `{}`", shown(word, path)),
        }
    }
}
