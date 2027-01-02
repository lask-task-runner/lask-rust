//! `lask secrets` (spec 11.10): the references to secret stores in the
//! environment of lask, and whether each can be read.

use std::collections::{BTreeMap, BTreeSet};

use lask_runtime::secret::resolver::{enabled, open};
use lask_runtime::secret::{Reference, SecretError, Session, Store, Variables};
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;

use crate::args::Matches;
use crate::common::{Common, Done, IO, or_null, print};
use crate::functions::Functions;
use crate::images::variables;
use crate::reached::variables_read;
use crate::table::columns;

/// The variables that are looked at: all, or those a function reads by
/// name.
struct Scope {
    env: Variables,
    /// The function, and the variables it reads.
    only: Option<(String, BTreeSet<String>)>,
}

impl Scope {
    /// Only a function needs the program, so that the command works outside
    /// of a project. One that reads a variable whose name it computes may
    /// read any.
    fn of(common: &Common, given: &Matches) -> Done<Scope> {
        let mut only = None;
        if !given.words.is_empty() {
            let compiled = common.compile()?;
            let key = Functions::of(&compiled).scope(common, &given.words)?;
            let read = key.and_then(|key| variables_read(&compiled.core, &key));
            only = read.map(|names| (given.words.join(" "), names));
        }
        Ok(Scope {
            env: variables(),
            only,
        })
    }

    /// The variables whose value is a reference, or begins like one.
    fn found(&self) -> Vec<Found> {
        let is_in =
            |name: &String| (self.only.as_ref()).is_none_or(|(_, names)| names.contains(name));
        let found = |(name, value): (&String, &String)| {
            let reference = Reference::detect(value).filter(|_| is_in(name))?;
            Some(Found {
                variable: name.clone(),
                value: value.clone(),
                reference,
            })
        };
        self.env.iter().filter_map(found).collect()
    }

    fn nothing(&self) -> String {
        match &self.only {
            None => "no secret references in the environment".into(),
            Some((function, _)) => {
                format!("no secret references among the variables '{function}' reads")
            }
        }
    }
}

struct Found {
    variable: String,
    value: String,
    reference: Result<Reference, SecretError>,
}

impl Found {
    fn shown(&self) -> String {
        match &self.reference {
            Ok(reference) => reference.to_string(),
            Err(_) => self.value.clone(),
        }
    }

    fn json(&self, status: &Status) -> Json {
        let fields = vec![
            ("variable", Json::string(self.variable.as_str())),
            ("reference", Json::string(self.shown())),
        ];
        Json::object(fields.into_iter().chain(status.json()))
    }
}

enum Status {
    Ok(String),
    Failed(SecretError),
    Skipped(&'static str),
}

impl From<Result<String, SecretError>> for Status {
    fn from(result: Result<String, SecretError>) -> Status {
        result.map_or_else(Status::Failed, Status::Ok)
    }
}

impl Status {
    fn word(&self) -> &'static str {
        match self {
            Status::Ok(_) => "ok",
            Status::Failed(_) => "NG",
            Status::Skipped(_) => "skipped",
        }
    }

    fn detail(&self) -> String {
        match self {
            Status::Ok(detail) => detail.clone(),
            Status::Failed(e) => format!("{}: {}", e.code, e.message),
            Status::Skipped(why) => why.to_string(),
        }
    }

    fn json(&self) -> Vec<(&'static str, Json)> {
        let mut fields = vec![("status", Json::string(self.word()))];
        match self {
            Status::Failed(e) => {
                fields.push(("code", Json::string(e.code.text())));
                fields.push(("message", Json::string(e.message.as_str())));
            }
            _ => match self.detail() {
                detail if detail.is_empty() => {}
                detail => fields.push(("message", Json::string(detail))),
            },
        }
        fields
    }

    fn is_failed(&self) -> bool {
        matches!(self, Status::Failed(_))
    }
}

/// Every reference, and whether it is well formed and its store enabled and
/// configured. No store is asked.
pub fn list(given: &Matches) -> Done {
    let common = &Common::new(given);
    let scope = Scope::of(common, given)?;
    let found = scope.found();
    let mut stores = BTreeMap::new();
    for reference in found.iter().filter_map(|f| f.reference.as_ref().ok()) {
        let scheme = &reference.scheme;
        let opened = || open(&scope.env, scheme);
        stores.entry(scheme.clone()).or_insert_with(opened);
    }
    let status = |found: &Found| {
        let located = found.reference.clone().and_then(|reference| {
            let store = stores[&reference.scheme].clone()?;
            store.locate(&reference.body)
        });
        Status::from(located.map(|_| String::new()))
    };
    let rows: Vec<(&Found, Status)> = found.iter().map(|f| (f, status(f))).collect();
    if common.json() {
        let row = |(found, status): &(&Found, Status)| {
            let scheme = found.reference.as_ref().ok();
            let scheme = scheme.map(|r| ("scheme", Json::string(r.scheme.as_str())));
            let Json::Object(fields) = found.json(status) else {
                unreachable!("a row is an object");
            };
            Json::Object(
                fields
                    .into_iter()
                    .chain(scheme.map(|(k, v)| (k.into(), v)))
                    .collect(),
            )
        };
        common.print_json(&Json::Array(rows.iter().map(row).collect()));
        return Ok(());
    }
    if rows.is_empty() {
        print(&scope.nothing());
        return Ok(());
    }
    let header = ["VARIABLE", "SCHEME", "REFERENCE", "STATUS"].map(str::to_string);
    let row = |(found, status): &(&Found, Status)| {
        let (scheme, body) = match &found.reference {
            Ok(reference) => (reference.scheme.clone(), reference.body.clone()),
            Err(_) => ("?".into(), found.value.clone()),
        };
        let status = format!("{} {}", status.word(), status.detail());
        vec![
            found.variable.clone(),
            scheme,
            body,
            status.trim_end().into(),
        ]
    };
    let rows: Vec<Vec<String>> = [header.to_vec()]
        .into_iter()
        .chain(rows.iter().map(row))
        .collect();
    columns(&rows).iter().for_each(|line| print(line));
    Ok(())
}

/// What was found of a store.
struct Report<'f> {
    scheme: String,
    target: Option<String>,
    stages: Vec<(&'static str, Status)>,
    references: Vec<(&'f Found, Status)>,
}

/// Each store in turn: its configuration, whether it can be reached and
/// logged in to, and every reference to it. One that fails a stage is asked
/// no more.
pub fn check(given: &Matches) -> Done {
    let common = &Common::new(given);
    let scope = Scope::of(common, given)?;
    let reads = given.has("read");
    let found = scope.found();
    let mut malformed = Vec::new();
    let mut schemes: Vec<&str> = enabled(&scope.env);
    for found in &found {
        match &found.reference {
            Ok(reference) => schemes.push(&reference.scheme),
            Err(e) => malformed.push((found, Status::Failed(e.clone()))),
        }
    }
    let mut seen = BTreeSet::new();
    schemes.retain(|scheme| seen.insert(*scheme));
    let reports: Vec<Report> = schemes
        .into_iter()
        .map(|scheme| {
            let is_of = |f: &&Found| f.reference.as_ref().is_ok_and(|r| r.scheme == scheme);
            let references: Vec<&Found> = found.iter().filter(is_of).collect();
            Report::of(&scope.env, scheme, &references, reads)
        })
        .collect();
    if common.json() {
        let refused = malformed.iter().map(|(found, status)| found.json(status));
        common.print_json(&Json::object([
            (
                "stores",
                Json::Array(reports.iter().map(Report::json).collect()),
            ),
            ("malformed", Json::Array(refused.collect())),
        ]));
    } else if reports.is_empty() && malformed.is_empty() {
        let nothing = scope.nothing();
        print(&format!(
            "{nothing}, and no store is enabled in LASK_SECRETS"
        ));
    } else {
        reports.iter().for_each(Report::print);
        if !malformed.is_empty() {
            print("malformed references");
            print_statuses(malformed.iter().map(|(found, status)| {
                (vec![found.variable.clone(), found.value.clone()], status)
            }));
        }
    }
    if malformed.is_empty() && !reports.iter().any(Report::is_failed) {
        Ok(())
    } else {
        Err(IO)
    }
}

fn print_statuses<'s>(rows: impl Iterator<Item = (Vec<String>, &'s Status)>) {
    let rows = rows.map(|(mut cells, status)| {
        cells.extend([status.word().into(), status.detail()]);
        cells
    });
    for line in columns(&rows.collect::<Vec<_>>()) {
        print(&format!("  {line}"));
    }
}

impl<'f> Report<'f> {
    fn of(env: &Variables, scheme: &str, found: &[&'f Found], reads: bool) -> Report<'f> {
        let mut report = Report {
            scheme: scheme.into(),
            target: None,
            stages: vec![],
            references: vec![],
        };
        let Some((store, session)) = report.stages(env) else {
            let skipped = Status::Skipped;
            let why = "not checked: the store is not available";
            report.references = found.iter().map(|f| (*f, skipped(why))).collect();
            return report;
        };
        let check = |found: &&'f Found| {
            let reference = found.reference.clone();
            let checked = reference.and_then(|r| check_reference(&*store, &session, &r, reads));
            (*found, checked.into())
        };
        report.references = found.iter().map(check).collect();
        report
    }

    /// Goes through the stages, up to one that fails.
    fn stages(&mut self, env: &Variables) -> Option<(std::sync::Arc<dyn Store>, Session)> {
        let store = match open(env, &self.scheme) {
            Ok(store) => store,
            Err(e) => {
                self.stages.push(("config", Status::Failed(e)));
                return None;
            }
        };
        let target = store.target();
        let configured = format!("enabled in LASK_SECRETS, {target}");
        self.target = Some(target);
        self.stages.push(("config", Status::Ok(configured)));
        let health = match store.health() {
            None => Status::Skipped("the store has no health endpoint"),
            Some(health) => health.into(),
        };
        let is_reachable = !health.is_failed();
        self.stages.push(("reachable", health));
        if !is_reachable {
            return None;
        }
        match store.login() {
            Ok(session) => {
                let summary = Status::Ok(session.summary.clone());
                self.stages.push(("auth", summary));
                Some((store, session))
            }
            Err(e) => {
                self.stages.push(("auth", Status::Failed(e)));
                None
            }
        }
    }

    fn is_failed(&self) -> bool {
        let stages = self.stages.iter().map(|(_, status)| status);
        let references = self.references.iter().map(|(_, status)| status);
        stages.chain(references).any(Status::is_failed)
    }

    fn print(&self) {
        let target = self.target.as_ref();
        let target = target.map_or(String::new(), |target| format!("  {target}"));
        print(&format!("{}{target}", self.scheme));
        let stages = self.stages.iter();
        print_statuses(stages.map(|(stage, status)| (vec![stage.to_string()], status)));
        let references = self.references.iter();
        print_statuses(references.map(|(f, status)| (vec![f.variable.clone(), f.shown()], status)));
    }

    fn json(&self) -> Json {
        let stage = |(stage, status): &(&'static str, Status)| {
            let stage = ("stage", Json::string(*stage));
            Json::object([stage].into_iter().chain(status.json()))
        };
        let references = self.references.iter();
        let references = references.map(|(found, status)| found.json(status));
        Json::object([
            ("scheme", Json::string(self.scheme.as_str())),
            ("target", or_null(self.target.as_deref())),
            (
                "stages",
                Json::Array(self.stages.iter().map(stage).collect()),
            ),
            ("references", Json::Array(references.collect())),
        ])
    }
}

/// Whether a reference can be read. One that is a dynamic secret is a new
/// credential each time it is read, which is then revoked.
fn check_reference(
    store: &dyn Store,
    session: &Session,
    reference: &Reference,
    reads: bool,
) -> Result<String, SecretError> {
    let locator = store.locate(&reference.body)?;
    let detail = store.probe(session, &locator)?;
    if !reads {
        return Ok(format!("{detail} (value not read)"));
    }
    let secret = store.read(session, &locator)?;
    let mut revoked = "";
    if let Some(lease) = &secret.lease {
        store.release(session, lease);
        revoked = ", lease revoked";
    }
    match secret.field(&locator.field) {
        Ok(_) => Ok(format!("{detail}, value read{revoked}")),
        Err(why) => Err(SecretError::new(ErrorCode::IoSecretNotFound, why)),
    }
}
