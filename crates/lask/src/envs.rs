//! `lask envs list` and `lask envs commands` (spec 11.4).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_check::elaborate::CommandUse;
use lask_compile::image::HeadImage;
use lask_runtime::container::engine;
use lask_syntax::ast::{Expr, TextPart};
use lask_syntax::command_words::program_words;
use lask_syntax::json::Json;
use lask_syntax::span::Span;

use crate::args::Matches;
use crate::common::{Done, integer, or_null, plural, print, say, strings};
use crate::images::{locked_images, required};
use crate::listing::{Listing, labelled, order_of};
use crate::project::{NONE, print_table, required_cell, tally};
use crate::reached::{CommandSite, heads};
use crate::table::{Cell, Tone, short_digest, short_path, table};

/// An environment as `list` shows it.
struct Row {
    environment: String,
    kind: &'static str,
    pinned: Option<String>,
    required_by: Vec<String>,
    status: Cell,
}

/// Every environment the program can run in, what the lock resolves it to,
/// what requires it, and whether its image is on the engine. The engine is
/// only asked what it has.
pub fn list(given: &Matches) -> Done {
    let listing = Listing::of(given)?;
    let core = &listing.compiled.core;
    let scope = listing.scope.as_ref();
    let backend = engine::from_env();
    let reachable = backend.reachable();
    if let Err(why) = &reachable {
        let daemon = backend.daemon();
        say(&format!(
            "warning: cannot reach {daemon} ({why}); image status is not checked"
        ));
    }
    let heads = heads(core, scope);
    let locals = heads.iter().filter(|(image, _)| *image == HeadImage::Local);
    let locals: Vec<String> = locals.map(|(_, by)| listing.labels.requirer(by)).collect();
    let mut rows = Vec::new();
    if !locals.is_empty() {
        rows.push(Row {
            environment: "#local".into(),
            kind: "local",
            pinned: None,
            required_by: locals,
            status: Cell("ok".into(), Tone::Ok),
        });
    }
    let images = locked_images(core);
    for image in required(core, scope) {
        let pinned = image.pinned(&core.base, &images);
        let (status, tone) = match &pinned {
            None if image.kind() == "registry" => ("not pinned (lask sync)", Tone::Warn),
            None => ("not built (lask sync)", Tone::Warn),
            Some(_) if reachable.is_err() => ("?", Tone::Warn),
            Some(name) if backend.has_image(name) => ("present", Tone::Ok),
            Some(_) => ("missing (lask sync)", Tone::Bad),
        };
        rows.push(Row {
            environment: image.label(),
            kind: image.kind(),
            pinned,
            required_by: image
                .by
                .iter()
                .map(|by| listing.labels.requirer(by))
                .collect(),
            status: Cell(status.into(), tone),
        });
    }
    if listing.common.json() {
        let rows = rows.iter().map(Row::json).collect();
        listing.common.print_json(&Json::Array(rows));
        return Ok(());
    }
    if rows.is_empty() {
        print("no environments");
        return Ok(());
    }
    let header = ["ENVIRONMENT", "KIND", "PINNED", "REQUIRED BY", "STATUS"];
    print_table(
        &listing.common,
        &header,
        &rows.iter().map(Row::cells).collect::<Vec<_>>(),
    );
    let kinds: Vec<&str> = rows.iter().map(|r| r.kind).collect();
    let statuses = rows.iter().map(|r| match &*r.status.0 {
        "?" => "unknown",
        status => status.split('(').next().unwrap_or_default().trim(),
    });
    print(&format!(
        "\n{} ({}): {}; {} pinned in lask.lock.json",
        plural(rows.len(), "environment"),
        tally(&kinds),
        tally(&statuses.collect::<Vec<_>>()),
        rows.iter().filter(|r| r.pinned.is_some()).count()
    ));
    Ok(())
}

impl Row {
    fn cells(&self) -> Vec<Cell> {
        vec![
            short_path(&self.environment).into(),
            self.kind.into(),
            self.pinned
                .as_deref()
                .map_or(NONE.into(), short_digest)
                .into(),
            required_cell(&self.required_by).into(),
            self.status.clone(),
        ]
    }

    fn json(&self) -> Json {
        Json::object([
            ("environment", Json::string(self.environment.as_str())),
            ("kind", Json::string(self.kind)),
            ("pinned", or_null(self.pinned.as_deref())),
            ("required_by", strings(&self.required_by)),
            ("status", Json::string(self.status.0.as_str())),
        ])
    }
}

// Commands ------------------------------------------------------------------

/// A command as `commands` lists it.
struct Command {
    module: String,
    line: u32,
    decl: String,
    command: String,
    programs: Vec<String>,
    /// Its environment as written, or `command "<word>"` for one that
    /// dispatch selected.
    via: String,
    /// Where it may run: how each is headed, and its kind.
    environments: Vec<(String, &'static str)>,
}

impl Command {
    fn used_by(&self) -> String {
        let by = format!("{}: {}", self.module, self.decl);
        match self.environments.len() {
            0 | 1 => by,
            _ => format!("{by} ({})", self.via),
        }
    }

    /// Its environment, where that is not what it is listed under.
    fn via(&self, environment: &str) -> Option<&str> {
        (self.via != environment).then_some(&*self.via)
    }

    fn json(&self, environment: &str) -> Json {
        Json::object([
            ("command", Json::string(self.command.as_str())),
            ("programs", strings(&self.programs)),
            ("module", Json::string(self.module.as_str())),
            ("line", integer(self.line)),
            ("declaration", Json::string(self.decl.as_str())),
            ("via", or_null(self.via(environment))),
        ])
    }
}

/// The source texts of the modules, which a span is cut out of.
#[derive(Default)]
struct Texts(BTreeMap<Arc<str>, String>);

impl Texts {
    fn of(sites: &[&CommandSite]) -> Texts {
        let mut texts = Texts::default();
        for file in sites.iter().filter_map(|site| site.span.file()) {
            let read = || std::fs::read_to_string(&**file).unwrap_or_default();
            texts.0.entry(file.clone()).or_insert_with(read);
        }
        texts
    }

    fn slice(&self, span: &Span) -> String {
        let (Some(file), Some(start), Some(end)) = (span.file(), span.start(), span.end()) else {
            return "?".into();
        };
        let Some(text) = self.0.get(file) else {
            return "?".into();
        };
        let (first, last) = (start.line as usize, end.line as usize);
        let lines: Vec<&str> = text.lines().take(last).skip(first - 1).collect();
        let cut = |line: &str, from: u32, to: Option<u32>| -> String {
            let chars = line.chars().skip(from as usize - 1);
            match to {
                Some(to) => chars.take(to.saturating_sub(from) as usize).collect(),
                None => chars.collect(),
            }
        };
        match &lines[..] {
            [] => "?".into(),
            [one] => cut(one, start.column, Some(end.column)),
            [first, middle @ .., last] => {
                let first = cut(first, start.column, None);
                let last = cut(last, 1, Some(end.column));
                let middle = middle.iter().map(|l| l.to_string());
                let all: Vec<String> = [first].into_iter().chain(middle).chain([last]).collect();
                all.join("\n")
            }
        }
    }

    fn hole(&self, raw: bool, e: &Expr) -> String {
        let open = if raw { "#!{" } else { "#{" };
        format!("{open}{}}}", self.slice(&e.span))
    }

    /// A command string. Its text is taken from the source, where the end
    /// of a line that goes on is still marked.
    fn command(&self, parts: &[TextPart]) -> String {
        let part = |part: &TextPart| match part {
            TextPart::Chunk(span, text) if span.file().is_none() => text.to_string(),
            TextPart::Chunk(span, _) => self.slice(span),
            TextPart::Interp(e) => self.hole(false, e),
            TextPart::Raw(e) => self.hole(true, e),
        };
        one_line(&parts.iter().map(part).collect::<String>())
    }
}

/// The lines of a command as one. One that is continued is joined to the
/// next by a space (spec 6.6).
fn one_line(text: &str) -> String {
    let mut lines = text.lines();
    let mut out = lines.next().unwrap_or_default().to_string();
    for line in lines {
        let line = line.trim_start();
        out = match out.trim_end().strip_suffix('\\') {
            Some(before) => format!("{} {line}", before.trim_end()),
            None => format!("{out}; {line}"),
        };
    }
    out
}

pub fn commands(given: &Matches) -> Done {
    let listing = Listing::of(given)?;
    let core = &listing.compiled.core;
    let sites = crate::reached::commands(core, listing.scope.as_ref());
    let sites: BTreeMap<&Span, &CommandSite> = sites.iter().map(|s| (s.span, s)).collect();
    let sites: Vec<&CommandSite> = sites.into_values().collect();
    let uses: BTreeMap<&Span, &CommandUse> =
        core.command_uses.iter().map(|u| (&u.span, u)).collect();
    let texts = Texts::of(&sites);
    let command = |site: &&CommandSite| {
        let used = uses.get(site.span);
        let (command, programs) = match used {
            None => (one_line(&texts.slice(site.span)), vec!["(computed)".into()]),
            Some(u) => {
                let words = program_words(&|raw, e| texts.hole(raw, e), &u.parts);
                let programs = words.map_or_else(
                    |_| vec!["(unanalysable)".into()],
                    |words| words.into_iter().map(|w| w.text).collect(),
                );
                (texts.command(&u.parts), programs)
            }
        };
        let via = match used {
            Some(CommandUse {
                env: Some(_),
                words,
                ..
            }) if !words.is_empty() => format!("command \"{}\"", words[0].value),
            _ => one_line(&texts.slice(&site.env.span)),
        };
        let dynamic = site.reach.dynamic.then(|| ("(dynamic)".into(), "dynamic"));
        Command {
            module: listing.labels.module(&site.decl.module),
            line: site.span.start().map_or(0, |at| at.line),
            decl: site.decl.name.to_string(),
            command,
            programs,
            via,
            environments: site
                .reach
                .heads
                .iter()
                .map(labelled)
                .chain(dynamic)
                .collect(),
        }
    };
    let mut all: Vec<Command> = sites.iter().map(command).collect();
    all.sort_by(|a, b| (&a.module, a.line).cmp(&(&b.module, b.line)));
    let environments: BTreeSet<&(String, &str)> =
        all.iter().flat_map(|c| &c.environments).collect();
    let mut environments: Vec<&(String, &str)> = environments.into_iter().collect();
    environments.sort_by_key(|(label, kind)| (order_of(kind), label));
    let inside = |environment: &(String, &str)| {
        let all = all.iter().filter(|c| c.environments.contains(environment));
        all.collect::<Vec<&Command>>()
    };
    let programs = |environment: &(String, &str)| {
        let mut programs: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for command in inside(environment) {
            for program in &command.programs {
                programs.entry(program).or_default().push(command.used_by());
            }
        }
        programs
    };

    if listing.common.json() {
        let environment = |environment: &&(String, &str)| {
            let (label, kind) = environment;
            let program = |(program, by): (&str, Vec<String>)| {
                let by: BTreeSet<String> = by.into_iter().collect();
                Json::object([("program", Json::string(program)), ("used_by", strings(by))])
            };
            let commands = inside(environment);
            Json::object([
                ("environment", Json::string(label.as_str())),
                ("kind", Json::string(*kind)),
                (
                    "programs",
                    Json::Array(programs(environment).into_iter().map(program).collect()),
                ),
                (
                    "commands",
                    Json::Array(commands.iter().map(|c| c.json(label)).collect()),
                ),
            ])
        };
        let all = environments.iter().map(environment).collect();
        listing.common.print_json(&Json::Array(all));
        return Ok(());
    }
    if all.is_empty() {
        print("no commands");
        return Ok(());
    }
    if given.has("verbose") {
        let color = listing.common.colors(&std::io::stdout());
        for environment in &environments {
            let (label, _) = environment;
            print(&short_path(label));
            let row = |c: &&Command| {
                let via = c
                    .via(label)
                    .map_or(String::new(), |via| format!("  ← {via}"));
                vec![
                    format!("{}:{}", c.module, c.line).into(),
                    c.decl.as_str().into(),
                    format!("{}{via}", c.command).into(),
                ]
            };
            let rows: Vec<Vec<Cell>> = inside(environment).iter().map(row).collect();
            for line in table(color, &["", "", ""], &rows).iter().skip(1) {
                print(&format!("  {line}"));
            }
        }
    } else {
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for environment in &environments {
            for (program, by) in programs(environment) {
                let environment = short_path(&environment.0);
                rows.push(vec![
                    environment.into(),
                    program.into(),
                    required_cell(&by).into(),
                ]);
            }
        }
        print_table(
            &listing.common,
            &["ENVIRONMENT", "PROGRAM", "USED BY"],
            &rows,
        );
    }
    let known = environments
        .iter()
        .filter(|(_, kind)| *kind != "dynamic")
        .count();
    let dynamic = if known < environments.len() {
        " and (dynamic)"
    } else {
        ""
    };
    let programs: BTreeSet<&String> = all.iter().flat_map(|c| &c.programs).collect();
    print(&format!(
        "\n{}{dynamic}: {} in {}",
        plural(known, "environment"),
        plural(programs.len(), "program"),
        plural(all.len(), "command")
    ));
    Ok(())
}
