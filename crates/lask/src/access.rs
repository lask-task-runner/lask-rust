//! `lask envs files`, `network`, `access` and `secrets` (spec 11.4): what
//! the uses of environments may reach past their containers, read without
//! running anything, and what the access constraints covering them find
//! (10.11).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use lask_check::access::{
    AccessTable, Channel, DEFAULT_BASE_MOUNT, Finding, Mode, NetClass, Volume, VolumeSource,
};
use lask_check::resolve::Key;
use lask_compile::facts::{OptionValue, Secret, SecretKind, Static, Target, Via};
use lask_compile::image::HeadImage;
use lask_compile::uses::{Analysis, UseKind, UseSite};
use lask_compile::within::{Covering, render_bound};
use lask_syntax::json::Json;
use lask_syntax::span::Span;
use lask_syntax::token::Name;

use crate::args::Matches;
use crate::common::{Done, or_null, plural, print, strings};
use crate::listing::{Listing, labelled, order_of};
use crate::project::{Labels, NONE, print_table, required_cell, tally};
use crate::table::{Cell, Tone, short_path, table};

#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    Files,
    Network,
    Access,
}

const NETWORK_OPTIONS: &[&str] = &[
    "network",
    "egress",
    "publish",
    "dns",
    "dns_search",
    "add_hosts",
];

impl What {
    /// The run options that it shows, which are also what tells its rows
    /// apart.
    fn options(self) -> &'static [&'static str] {
        match self {
            What::Files => &["base_mount", "base_access", "volumes", "read_only", "tmpfs"],
            What::Network => NETWORK_OPTIONS,
            What::Access => &["base_access", "volumes", "network", "egress", "publish"],
        }
    }
}

/// What constraints find.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Check {
    /// None covers it, or what it reaches waits on a parameter, which each
    /// call checks.
    None,
    Ok,
    Unproven,
    Exceeded,
}

impl Check {
    fn of(findings: impl IntoIterator<Item = Finding>) -> Check {
        let one = |finding| match finding {
            Finding::Exceeds(..) => Check::Exceeded,
            Finding::Unproven(_) => Check::Unproven,
        };
        findings.into_iter().map(one).max().unwrap_or(Check::Ok)
    }

    /// What the constraints covering a use find of one environment it may
    /// run in.
    fn target(site: &UseSite, target: &Target) -> Check {
        if site.under.is_empty() || target.is_parametric() {
            return Check::None;
        }
        let access = target.access();
        Check::of(site.under.iter().flat_map(|c| c.constraint.check(&access)))
    }

    /// The same of an environment that the program does not show.
    fn dynamic(site: &UseSite) -> Check {
        let admits_none = |c: &Arc<Covering>| c.constraint.runs.as_ref().is_some_and(Vec::is_empty);
        // One that admits no use is exceeded whatever the environment is.
        if site.under.iter().any(admits_none) {
            Check::Exceeded
        } else if site.under.is_empty() || !site.dynamic {
            Check::None
        } else {
            Check::Unproven
        }
    }

    fn text(self) -> &'static str {
        match self {
            Check::None => NONE,
            Check::Ok => "ok",
            Check::Unproven => "unproven",
            Check::Exceeded => "exceeded",
        }
    }

    fn counted(self) -> &'static str {
        match self {
            Check::None => "unconstrained",
            check => check.text(),
        }
    }

    fn cell(self) -> Cell {
        let tone = match self {
            Check::None => Tone::None,
            Check::Ok => Tone::Ok,
            Check::Unproven => Tone::Warn,
            Check::Exceeded => Tone::Bad,
        };
        Cell(self.text().into(), tone)
    }

    fn json(self) -> Json {
        or_null((self != Check::None).then(|| self.text()))
    }
}

/// The run options of an environment that a listing shows.
type Options = BTreeMap<Name, OptionValue>;

fn shown_options(target: &Target, options: &[&str]) -> Options {
    let all = target.options.iter();
    let shown = all.filter(|(name, _)| options.contains(&&***name));
    shown
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// An environment of a row.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Environment {
    /// None for one that the program does not show.
    head: Option<HeadImage>,
    options: Options,
}

/// What a row is about: uses of an environment, with what was found.
struct Found<'s> {
    by: BTreeSet<String>,
    sites: Vec<&'s UseSite>,
    check: Check,
}

impl<'s> Found<'s> {
    fn add<K: Ord>(
        rows: &mut BTreeMap<K, Found<'s>>,
        key: K,
        by: String,
        site: &'s UseSite,
        check: Check,
    ) {
        let found = rows.entry(key).or_insert(Found {
            by: BTreeSet::new(),
            sites: vec![],
            check: Check::None,
        });
        found.by.insert(by);
        found.sites.push(site);
        found.check = found.check.max(check);
    }

    fn by(&self) -> Vec<String> {
        self.by.iter().cloned().collect()
    }
}

/// Where a use is. One that a call resolved is shown under the declaration
/// of that, unless it is the one the use is in.
fn place(labels: &Labels, site: &UseSite, via: Option<&Via>) -> String {
    let (module, decl) = &site.decl;
    match via {
        Some(via) if via.decl != site.decl => {
            let (module, caller) = &via.decl;
            format!("{}: {caller} → {decl}", labels.module(module))
        }
        _ => format!("{}: {decl}", labels.module(module)),
    }
}

/// The uses that a listing looks at: those that the function it is for
/// reaches, or the entry module.
fn uses(listing: &Listing) -> (Analysis, Vec<UseSite>) {
    let compiled = &listing.compiled;
    let analysis = Analysis::new(&compiled.core, compiled.constraints.clone());
    let sites = match &listing.scope {
        Some(key) => analysis.uses_of([key]),
        None => analysis.uses_of(&compiled.core.roots),
    };
    (analysis, sites)
}

pub fn files(given: &Matches) -> Done {
    list(What::Files, given)
}

pub fn network(given: &Matches) -> Done {
    list(What::Network, given)
}

pub fn access(given: &Matches) -> Done {
    list(What::Access, given)
}

fn list(what: What, given: &Matches) -> Done {
    let listing = Listing::unconstrained(given)?;
    let (_, sites) = uses(&listing);
    let mut rows = BTreeMap::new();
    for site in &sites {
        for target in site.targets.iter() {
            let environment = Environment {
                head: Some(target.head.clone()),
                options: shown_options(target, what.options()),
            };
            let by = place(&listing.labels, site, target.via.as_ref());
            Found::add(
                &mut rows,
                environment,
                by,
                site,
                Check::target(site, target),
            );
        }
        if site.dynamic || site.param {
            let by = place(&listing.labels, site, None);
            Found::add(
                &mut rows,
                Environment::UNKNOWN,
                by,
                site,
                Check::dynamic(site),
            );
        }
    }
    let mut rows: Vec<(Environment, Found)> = rows.into_iter().collect();
    rows.sort_by_cached_key(|(e, _)| (order_of(e.kind()), e.label()));

    let verbose = given.has("verbose");
    if listing.common.json() {
        let row = |(environment, found): &(Environment, Found)| {
            row_json(what, verbose, environment, found)
        };
        listing
            .common
            .print_json(&Json::Array(rows.iter().map(row).collect()));
        return Ok(());
    }
    if rows.is_empty() {
        print("no environments");
        return Ok(());
    }
    if let (What::Access, Some(key)) = (what, &listing.scope) {
        print_bound(&listing, key);
    }
    let header: &[&str] = match what {
        What::Files => &[
            "ENVIRONMENT",
            "TARGET",
            "SOURCE",
            "ACCESS",
            "CHECK",
            "REQUIRED BY",
        ],
        What::Network => &[
            "ENVIRONMENT",
            "NETWORK",
            "EGRESS",
            "INBOUND",
            "NAME RESOLUTION",
            "CHECK",
            "REQUIRED BY",
        ],
        What::Access => &["ENVIRONMENT", "FILES", "NETWORK", "CHECK", "REQUIRED BY"],
    };
    let groups: Vec<Vec<Vec<Cell>>> = rows
        .iter()
        .map(|(e, found)| cells(what, e, found))
        .collect();
    let color = listing.common.colors(&std::io::stdout());
    let mut lines = table(color, header, &groups.concat()).into_iter();
    lines.by_ref().take(1).for_each(|line| print(&line));
    for (group, (_, found)) in groups.iter().zip(&rows) {
        lines
            .by_ref()
            .take(group.len())
            .for_each(|line| print(&line));
        if verbose {
            reads(&listing.labels, found)
                .iter()
                .for_each(|line| print(line));
        }
    }
    let kinds: Vec<&str> = rows.iter().map(|(e, _)| e.kind()).collect();
    let checks: Vec<&str> = rows.iter().map(|(_, f)| f.check.counted()).collect();
    print(&format!(
        "\n{} ({}): {}",
        plural(rows.len(), "row"),
        tally(&kinds),
        tally(&checks)
    ));
    Ok(())
}

fn print_bound(listing: &Listing, key: &Key) {
    print(&render_bound(&listing.compiled.constraints.covering(key)));
}

/// The files that the uses of a row name.
fn reads(labels: &Labels, found: &Found) -> Vec<String> {
    let sites: BTreeMap<&Span, &&UseSite> = found.sites.iter().map(|s| (&s.span, s)).collect();
    let line = |site: &UseSite| site.span.start().map_or(0, |at| at.line);
    let mut sites: Vec<&&UseSite> = sites.into_values().collect();
    sites.sort_by_key(|site| (&site.decl.0, line(site)));
    let read = |site: &&&UseSite| match &site.kind {
        UseKind::File(function, Some(path)) => {
            let (module, decl) = &site.decl;
            let (module, line) = (labels.module(module), line(site));
            Some(format!("  {module}:{line}  {decl}  {function}  {path}"))
        }
        _ => None,
    };
    sites.iter().filter_map(read).collect()
}

fn cells(what: What, environment: &Environment, found: &Found) -> Vec<Vec<Cell>> {
    let label = || Cell::from(environment.label());
    let by = required_cell(&found.by());
    match what {
        What::Files => {
            let lines = environment.files().into_iter().enumerate();
            let row = |(i, [target, source, mode]): (usize, [String; 3])| {
                let (label, check, by) = match i {
                    0 => (label(), found.check.cell(), by.as_str().into()),
                    _ => ("".into(), "".into(), "".into()),
                };
                vec![label, target.into(), source.into(), mode.into(), check, by]
            };
            lines.map(row).collect()
        }
        What::Network => vec![vec![
            label(),
            environment.network().into(),
            environment.egress_cell().into(),
            environment.inbound_cell().into(),
            environment.names_cell().into(),
            found.check.cell(),
            by.into(),
        ]],
        What::Access => {
            let inbound = if environment.has_inbound() {
                " + inbound !"
            } else {
                ""
            };
            vec![vec![
                label(),
                environment.files_summary().into(),
                format!("{}{inbound}", environment.network_and_egress()).into(),
                found.check.cell(),
                by.into(),
            ]]
        }
    }
}

const COMPUTED: &str = "(computed)";
const UNKNOWN: &str = "(unknown)";

/// A run option that has a value, if it is known.
type Given<T> = Option<T>;

impl Environment {
    const UNKNOWN: Environment = Environment {
        head: None,
        options: Options::new(),
    };

    fn kind(&self) -> &'static str {
        self.head.as_ref().map_or("dynamic", |h| labelled(h).1)
    }

    /// The head, with the names of the options it is given.
    fn label(&self) -> String {
        let Some(head) = &self.head else {
            return "(dynamic)".into();
        };
        let head = short_path(&labelled(head).0);
        if self.options.is_empty() {
            return head;
        }
        let names: Vec<&str> = self.options.keys().map(|n| &**n).collect();
        format!("{head}{{{}}}", names.join(","))
    }

    fn is_local(&self) -> bool {
        self.head == Some(HeadImage::Local)
    }

    /// An option that is given: one that is `null` is not.
    fn option(&self, name: &str) -> Option<&OptionValue> {
        let value = self.options.get(name);
        value.filter(|v| **v != OptionValue::Known(Static::Null))
    }

    /// The texts of an option that is a list. None when it is computed.
    fn texts(&self, name: &str) -> Given<Vec<&str>> {
        match self.option(name) {
            None => Some(vec![]),
            Some(OptionValue::Known(value)) => {
                Some(value.texts()?.into_iter().map(|t| &**t).collect())
            }
            Some(_) => None,
        }
    }

    /// Where the base directory is mounted, and what of it, unless that is
    /// computed.
    fn base_mount(&self) -> (&str, Given<AccessTable>) {
        let target = match self.option("base_mount") {
            None => DEFAULT_BASE_MOUNT,
            Some(OptionValue::Known(Static::Text(target))) => target,
            Some(_) => COMPUTED,
        };
        let access = match self.option("base_access") {
            None => Some(AccessTable::scalar(Mode::Rw)),
            Some(OptionValue::Known(Static::Text(mode))) => {
                Mode::parse(mode).ok().map(AccessTable::scalar)
            }
            Some(OptionValue::Known(Static::Map(entries))) => {
                let entry = |(path, mode): &(Name, Static)| match mode {
                    Static::Text(mode) => Some((path.clone(), mode.clone())),
                    _ => None,
                };
                let entries: Vec<(Name, Name)> = entries.iter().filter_map(entry).collect();
                AccessTable::parse(&entries).ok()
            }
            Some(_) => None,
        };
        (target, access)
    }

    /// The lines of `files`: target, source and access.
    fn files(&self) -> Vec<[String; 3]> {
        let line = |target: &str, source: &str, mode: &str| {
            [target.to_string(), source.to_string(), mode.to_string()]
        };
        if self.is_local() {
            return vec![line("/", "(host)", "rw !")];
        }
        if self.head.is_none() {
            return vec![line(UNKNOWN, NONE, NONE)];
        }
        let mut lines = Vec::new();
        let (target, table) = self.base_mount();
        match &table {
            None => lines.push(line(target, ".", COMPUTED)),
            Some(table) => lines.extend(table.entries().iter().map(|(path, mode)| {
                let inside = match &**path {
                    "." => target.to_string(),
                    path => format!("{target}/{path}"),
                };
                line(&inside, path, mode.text())
            })),
        }
        match self.texts("volumes") {
            None => lines.push(line(COMPUTED, "(volumes)", "(computed) !")),
            Some(volumes) => {
                for volume in volumes.into_iter().filter_map(Volume::parse) {
                    let source = match &volume.source {
                        VolumeSource::Named(name) => format!("volume:{name}"),
                        source => source.to_string(),
                    };
                    let host = if volume.source.is_host_equivalent() {
                        " (host)"
                    } else {
                        ""
                    };
                    let mode = format!("{} !{host}", volume.mode.text());
                    lines.push(line(&volume.target, &source, &mode));
                }
            }
        }
        let root = match self.option("read_only") {
            Some(OptionValue::Known(Static::Bool(true))) => "ro",
            None | Some(OptionValue::Known(_)) => "rw",
            Some(_) => COMPUTED,
        };
        lines.push(line("/", "(image)", root));
        match self.texts("tmpfs") {
            None => lines.push(line(COMPUTED, "(tmpfs)", "rw")),
            Some(all) => lines.extend(all.into_iter().map(|t| {
                let target = t.split(':').next().unwrap_or_default();
                line(target, "(tmpfs)", "rw")
            })),
        }
        lines
    }

    fn files_summary(&self) -> String {
        if self.is_local() {
            return "host (unbounded) !".into();
        }
        if self.head.is_none() {
            return UNKNOWN.into();
        }
        let base = match self.base_mount().1 {
            None => COMPUTED.into(),
            Some(table) => {
                let entries = table.entries().iter();
                let entries = entries.map(|(path, mode)| format!("{path} {}", mode.text()));
                entries.collect::<Vec<_>>().join(", ")
            }
        };
        let volumes = self.texts("volumes").map(|all| {
            let all = all.into_iter().filter_map(Volume::parse);
            all.count()
        });
        match volumes {
            None => format!("{base}; volumes (computed) !"),
            Some(0) => base,
            Some(n) => format!("{base}; {} !", plural(n, "volume")),
        }
    }

    /// The entries of `egress` (spec 10.12), when it is given.
    fn egress(&self) -> Option<Given<Vec<&str>>> {
        match self.option("egress")? {
            OptionValue::Known(value @ Static::Array(_)) => Some(
                value
                    .texts()
                    .map(|all| all.into_iter().map(|t| &**t).collect()),
            ),
            _ => Some(None),
        }
    }

    fn egress_cell(&self) -> String {
        if self.head.is_none() {
            return UNKNOWN.into();
        }
        match self.egress() {
            None => NONE.into(),
            Some(None) => COMPUTED.into(),
            Some(Some(all)) if all.is_empty() => "(none)".into(),
            Some(Some(all)) => all.join(", "),
        }
    }

    /// The class of the network, and how it is written.
    fn network(&self) -> String {
        if self.is_local() {
            return "host (unbounded) !".into();
        }
        if self.head.is_none() {
            return UNKNOWN.into();
        }
        if self.egress().is_some() {
            return "egress".into();
        }
        match self.option("network") {
            None => "default !".into(),
            Some(OptionValue::Known(Static::Text(name))) => match NetClass::of(Some(name)) {
                NetClass::None => "none".into(),
                NetClass::Default if matches!(&**name, "bridge" | "default") => "default !".into(),
                NetClass::Default => format!("{name} (default) !"),
                NetClass::Host if **name == *"host" => "host !".into(),
                NetClass::Host => format!("{name} (host) !"),
            },
            Some(_) => COMPUTED.into(),
        }
    }

    /// The same, with what an egress lists.
    fn network_and_egress(&self) -> String {
        match self.network() {
            network if network == "egress" => format!("egress: {}", self.egress_cell()),
            network => network,
        }
    }

    fn has_inbound(&self) -> bool {
        self.head.is_some() && self.texts("publish").is_none_or(|all| !all.is_empty())
    }

    fn inbound_cell(&self) -> String {
        if self.head.is_none() {
            return UNKNOWN.into();
        }
        match self.texts("publish") {
            None => "(computed) !".into(),
            Some(all) if all.is_empty() => NONE.into(),
            Some(all) => format!("{} !", all.join(", ")),
        }
    }

    /// The entries of `dns`, `dns_search` and `add_hosts`, unless one of
    /// them is computed.
    fn names(&self) -> Given<Vec<String>> {
        let dns = self.texts("dns")?.into_iter().map(|t| format!("dns {t}"));
        let search = self.texts("dns_search")?.into_iter();
        let mut all: Vec<String> = dns.chain(search.map(|t| format!("search {t}"))).collect();
        match self.option("add_hosts") {
            None => {}
            Some(OptionValue::Known(Static::Map(hosts))) => {
                all.extend(hosts.iter().filter_map(|(host, address)| match address {
                    Static::Text(address) => Some(format!("{host}={address}")),
                    _ => None,
                }));
            }
            Some(_) => return None,
        }
        Some(all)
    }

    fn names_cell(&self) -> String {
        if self.head.is_none() {
            return UNKNOWN.into();
        }
        match self.names() {
            None => COMPUTED.into(),
            Some(all) if all.is_empty() => "default".into(),
            Some(all) => all.join(", "),
        }
    }

    fn network_json(&self) -> Json {
        let name = match self.option("network") {
            Some(OptionValue::Known(Static::Text(name))) => Some(&**name),
            _ => None,
        };
        let class = match (&self.head, self.egress()) {
            (Some(HeadImage::Local), _) => "host",
            (None, _) => "dynamic",
            (_, Some(Some(_))) => "egress",
            (_, Some(None)) => "computed",
            (_, None) => match (self.option("network"), name) {
                (None, _) => NetClass::Default.text(),
                (_, Some(name)) => NetClass::of(Some(name)).text(),
                _ => "computed",
            },
        };
        // What is given, as it is written. It is null when it is computed,
        // and when the environment is not known.
        let entries = |all: Option<Json>| match &self.head {
            None => Json::Null,
            Some(HeadImage::Local) => Json::Array(vec![]),
            Some(_) => all.unwrap_or(Json::Null),
        };
        Json::object([
            ("class", Json::string(class)),
            ("name", or_null(name)),
            (
                "egress",
                self.egress().flatten().map_or(Json::Null, strings),
            ),
            ("inbound", entries(self.texts("publish").map(strings))),
            ("name_resolution", entries(self.names().map(strings))),
        ])
    }
}

/// A cell in JSON: what is computed is null, and a mark is left out.
fn plain(cell: &str) -> Json {
    let cell = cell.strip_suffix(" !").unwrap_or(cell);
    or_null((cell != COMPUTED).then(|| cell.trim()))
}

fn row_json(what: What, verbose: bool, environment: &Environment, found: &Found) -> Json {
    let mut fields = vec![
        ("environment", Json::string(environment.label())),
        ("kind", Json::string(environment.kind())),
        ("check", found.check.json()),
        ("required_by", strings(&found.by)),
    ];
    if what != What::Network {
        let file = |[target, source, mode]: [String; 3]| {
            Json::object([
                ("target", plain(&target)),
                ("source", Json::string(source)),
                ("access", plain(&mode)),
            ])
        };
        let files = environment.files().into_iter().map(file).collect();
        fields.push(("files", Json::Array(files)));
    }
    if verbose {
        let read = |site: &&UseSite| match &site.kind {
            UseKind::File(function, Some(path)) => Some(Json::object([
                ("function", Json::String(function.clone())),
                ("path", Json::String(path.clone())),
                ("declaration", Json::String(site.decl.1.clone())),
            ])),
            _ => None,
        };
        let reads = found.sites.iter().filter_map(read).collect();
        fields.push(("reads", Json::Array(reads)));
    }
    if what != What::Files {
        fields.push(("network", environment.network_json()));
    }
    Json::object(fields)
}

// Secrets -------------------------------------------------------------------

/// What a row of `secrets` is about. A row without a secret is of an
/// environment that the program does not show, which may be given any.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Gift {
    given: Option<(Secret, Channel)>,
    environment: Environment,
}

/// Which secret reaches which environment, and by which channel.
pub fn secrets(given: &Matches) -> Done {
    let listing = Listing::unconstrained(given)?;
    let (analysis, sites) = uses(&listing);
    let labels = &listing.labels;
    let marks = analysis.reader.marks_secrets();
    let mut rows = BTreeMap::new();
    for site in &sites {
        let bounded: Vec<_> = site
            .under
            .iter()
            .filter(|c| c.constraint.secrets.is_some())
            .collect();
        let findings: Vec<_> = bounded
            .iter()
            .flat_map(|c| analysis.reader.secret_findings(c, site))
            .collect();
        for (channel, flow, _) in site.channel_flows() {
            // A secret in a run option goes to the environments that are
            // given it, and one in a command to each it may run in.
            let is_option = matches!(
                channel,
                Channel::Env(_) | Channel::EnvComputed | Channel::Option(_)
            );
            let targets = site.targets.iter();
            let targets = targets.filter(|t| !is_option || t.secrets.contains_key(channel));
            let environment = |target: &Target| Environment {
                head: Some(target.head.clone()),
                options: shown_options(target, NETWORK_OPTIONS),
            };
            let mut to: Vec<_> = targets.map(|t| (environment(t), t.via.as_ref())).collect();
            if !is_option && site.dynamic {
                to.push((Environment::UNKNOWN, None));
            }
            for (secret, carried) in &flow.secrets {
                let found = findings
                    .iter()
                    .filter(|f| f.channel == channel && f.secret == secret);
                let check = match bounded.is_empty() {
                    true => Check::None,
                    false => Check::of(found.map(|f| f.finding.clone())),
                };
                for (environment, via) in &to {
                    let by = place(labels, site, carried.via.as_ref().or(*via));
                    let gift = Gift {
                        given: Some((secret.clone(), channel.clone())),
                        environment: environment.clone(),
                    };
                    Found::add(&mut rows, gift, by, site, check);
                }
            }
        }
        if marks && site.dynamic {
            let gift = Gift {
                given: None,
                environment: Environment::UNKNOWN,
            };
            let check = match bounded.is_empty() {
                true => Check::None,
                false => Check::Unproven,
            };
            Found::add(&mut rows, gift, place(labels, site, None), site, check);
        }
    }
    let mut rows: Vec<(Gift, Found)> = rows.into_iter().collect();
    rows.sort_by_cached_key(|(gift, _)| {
        let secret = gift.given.as_ref();
        let secret = secret.map(|(secret, _)| (secret.decl.0.clone(), secret.span.clone()));
        let environment = gift.environment_cell();
        let order = order_of(gift.environment.kind());
        let channel = gift.given.as_ref().map(|(_, channel)| channel.clone());
        (secret.is_none(), secret, order, environment, channel)
    });

    if listing.common.json() {
        let row = |(gift, found): &(Gift, Found)| gift.json(labels, found);
        listing
            .common
            .print_json(&Json::Array(rows.iter().map(row).collect()));
        return Ok(());
    }
    if rows.is_empty() {
        print("no secrets are given to an environment");
        return Ok(());
    }
    if let Some(key) = &listing.scope {
        print_bound(&listing, key);
    }
    let header = [
        "SECRET",
        "CHANNEL",
        "ENVIRONMENT",
        "NETWORK",
        "CHECK",
        "REQUIRED BY",
    ];
    let cells = |(gift, found): &(Gift, Found)| {
        let network = match gift.environment.network_and_egress() {
            network if network == COMPUTED => "(computed) !".into(),
            network => network,
        };
        vec![
            gift.secret_cell(labels).into(),
            gift.channel_cell().into(),
            gift.environment_cell().into(),
            network.into(),
            found.check.cell(),
            required_cell(&found.by()).into(),
        ]
    };
    print_table(
        &listing.common,
        &header,
        &rows.iter().map(cells).collect::<Vec<_>>(),
    );
    let checks: Vec<&str> = rows
        .iter()
        .map(|(_, found)| found.check.counted())
        .collect();
    print(&format!(
        "\n{}: {}",
        plural(rows.len(), "row"),
        tally(&checks)
    ));
    Ok(())
}

/// Where a secret originates, as 10.11 names it.
struct Origin<'a>(&'a Labels, &'a Secret);

impl fmt::Display for Origin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Origin(labels, secret) = self;
        let (module, decl) = &secret.decl;
        let (module, name) = (labels.module(module), &secret.name);
        match secret.kind {
            SecretKind::Value => write!(f, "{module}: {name}"),
            SecretKind::Keyword => write!(f, "{module}: {decl} --{name}"),
            SecretKind::Positional | SecretKind::Binding => write!(f, "{module}: {decl} {name}"),
            SecretKind::Call => write!(f, "{module}:{} mark_secret", line_of(secret)),
        }
    }
}

fn line_of(secret: &Secret) -> u32 {
    secret.span.start().map_or(0, |at| at.line)
}

impl Gift {
    fn secret_cell(&self, labels: &Labels) -> String {
        match &self.given {
            None => UNKNOWN.into(),
            Some((secret, _)) => Origin(labels, secret).to_string(),
        }
    }

    fn channel_cell(&self) -> String {
        match &self.given {
            None => UNKNOWN.into(),
            Some((_, channel)) if channel.is_exposed() => format!("{channel} !"),
            Some((_, channel)) => channel.to_string(),
        }
    }

    fn environment_cell(&self) -> String {
        let Some(head) = &self.environment.head else {
            return "(dynamic)".into();
        };
        let head = short_path(&labelled(head).0);
        match &self.given {
            Some((_, Channel::Env(_) | Channel::EnvComputed)) => format!("{head}{{env}}"),
            Some((_, Channel::Option(name))) => format!("{head}{{{name}}}"),
            _ => head,
        }
    }

    fn json(&self, labels: &Labels, found: &Found) -> Json {
        let secret = |secret: &Secret| {
            let (module, decl) = &secret.decl;
            let module = labels.module(module);
            let name = (secret.kind != SecretKind::Call).then_some(&secret.name);
            let kind = match secret.kind {
                SecretKind::Value => "value",
                SecretKind::Keyword | SecretKind::Positional => "parameter",
                SecretKind::Binding => "binding",
                SecretKind::Call => "mark_secret",
            };
            Json::object([
                (
                    "location",
                    Json::string(format!("{module}:{}", line_of(secret))),
                ),
                ("module", Json::string(module)),
                ("declaration", Json::String(decl.clone())),
                ("name", or_null(name)),
                ("kind", Json::string(kind)),
            ])
        };
        let channel = |channel: &Channel| {
            let (kind, name) = match channel {
                Channel::Env(name) => ("env", Some(name)),
                Channel::EnvComputed => ("env", None),
                Channel::Option(name) => ("option", Some(name)),
                Channel::Command => ("command", None),
                Channel::File => ("file", None),
            };
            Json::object([("kind", Json::string(kind)), ("name", or_null(name))])
        };
        let given = self.given.as_ref();
        Json::object([
            ("secret", given.map_or(Json::Null, |(s, _)| secret(s))),
            ("channel", given.map_or(Json::Null, |(_, c)| channel(c))),
            ("environment", Json::string(self.environment_cell())),
            ("kind", Json::string(self.environment.kind())),
            ("network", self.environment.network_json()),
            ("check", found.check.json()),
            ("required_by", strings(&found.by)),
        ])
    }
}
