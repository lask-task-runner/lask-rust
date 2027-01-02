//! `lask sync` (spec 11.7): fetches and verifies the dependencies, pulls
//! and builds the images the program requires, and records both in the
//! lock. Only this and `lask deps add` use the network, and only this
//! builds.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use lask_check::deps::file::Source;
use lask_check::deps::lock::LockFile;
use lask_runtime::container::engine;
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;

use crate::args::Matches;
use crate::common::{Common, Done, INVALID, IO, or_null, plural, print, say, strings};
use crate::fetch::{Resolved, sync_all};
use crate::functions::Functions;
use crate::images::{
    Materialized, Outcome, Probed, materialize, outdated_elsewhere, probe_commands,
};
use crate::progress::{Progress, number};
use crate::project::{
    Labels, NONE, Project, locked_modules, print_table, requested, required_cell, short_rev,
    source_text, tally,
};
use crate::table::{Cell, Tone, seconds, short_digest, short_path};

/// A module or an image in the tables that sync ends with.
struct ModuleRow {
    path: Arc<str>,
    source: String,
    requested: String,
    rev: Option<Arc<str>>,
    hash: Option<Arc<str>>,
    status: Cell,
    seconds: Option<f64>,
}

struct ImageRow {
    environment: String,
    kind: &'static str,
    pinned: Option<String>,
    required_by: Vec<String>,
    status: Cell,
    seconds: f64,
}

/// The report at the end, whatever it is.
struct Report<'c> {
    common: &'c Common,
    began: Instant,
    modules: Vec<ModuleRow>,
}

const UNCHANGED: &str = "lask.lock.json unchanged";
const MODULES_ONLY: &str = "lask.lock.json updated (modules only)";

pub fn sync(given: &Matches) -> Done {
    let common = &Common::with_entry(given)?;
    let (frozen, prune) = (given.has("frozen"), given.has("prune"));
    let began = Instant::now();
    let project = Project::open(common)?;
    let prior = project.prior_lock();
    let stale = |why: String| {
        say(&format!("{}: {why}", ErrorCode::ModuleLockStale.text()));
        INVALID
    };

    let imports = project.imports();
    let imported: BTreeSet<&str> = imports.iter().map(|i| &*i.dependency).collect();
    let declared = project.declared();
    let (kept, unused): (BTreeMap<_, _>, BTreeMap<_, _>) =
        (declared.clone().into_iter()).partition(|(name, _)| imported.contains(&**name));
    let unused_names: Vec<&str> = unused.keys().map(|n| &**n).collect();
    let prunes = prune && !unused.is_empty();
    // Nothing is written when frozen, so that one to prune makes the files
    // out of date.
    if frozen && prunes {
        let names = unused_names.join(", ");
        return Err(stale(format!(
            "unused dependencies would be removed: {names} (--frozen)"
        )));
    }

    let progress = Progress::new(common);
    if !declared.is_empty() {
        progress.section("Modules");
    }
    let locked = |path: &str| prior.as_ref().and_then(|lock| lock.modules.get(path));
    let mut modules = Vec::new();
    for (name, source) in unused.iter().filter(|_| prunes) {
        progress.note(&format!("  - {name}  pruned: no module imports it"));
        modules.push(ModuleRow {
            path: name.clone(),
            source: source_text(source),
            requested: requested(source).into(),
            rev: locked(name).and_then(|l| l.rev.clone()),
            hash: locked(name).map(|l| l.hash.clone()),
            status: Cell("pruned".into(), Tone::Warn),
            seconds: None,
        });
    }
    let kept = if prunes { kept } else { declared };
    let (resolved, times) = fetch_modules(&project, progress, &locked, &kept);
    for (r, time) in resolved.iter().zip(times) {
        let (rev, hash, status) = match &r.result {
            Ok(pinned) => {
                let known = || locked(&r.path).and_then(|l| l.rev.clone());
                let status = if pinned.fetched { "fetched" } else { "present" };
                let rev = pinned.rev.clone().or_else(known);
                let status = Cell(status.into(), Tone::Ok);
                (rev, Some(pinned.hash.clone()), status)
            }
            Err(d) => (None, None, Cell(format!("failed: {}", d.code), Tone::Bad)),
        };
        modules.push(ModuleRow {
            path: r.path.clone(),
            source: source_text(&r.source),
            requested: requested(&r.source).into(),
            rev,
            hash,
            status,
            seconds: Some(time),
        });
    }
    let report = Report {
        common,
        began,
        modules,
    };
    let failed: Vec<_> = resolved
        .iter()
        .filter_map(|r| Some((&r.path, r.result.as_ref().err()?)))
        .collect();
    if !failed.is_empty() {
        report.print(&[], UNCHANGED);
        for (path, d) in failed {
            say(&format!(
                "{path}: {}",
                common.diagnostics(std::slice::from_ref(d))
            ));
        }
        return Err(IO);
    }
    let base = LockFile {
        modules: locked_modules(&resolved),
        images: prior.as_ref().map_or(BTreeMap::new(), |l| l.images.clone()),
    };
    if frozen && prior.as_ref().map(|l| &l.modules) != Some(&base.modules) {
        report.print(&[], UNCHANGED);
        return Err(stale("the lock file is out of date (--frozen)".into()));
    }
    // The modules are written before the images are looked for: the program
    // is read with them locked.
    if !frozen {
        if prunes {
            project.save_file(kept)?;
        }
        project.save_lock(&base)?;
    }

    // A program that does not compile keeps its modules, and what images it
    // requires is not known.
    let compiled = match lask_compile::compile(&lask_check::loader::Files, &common.module) {
        Ok(compiled) => compiled,
        Err(errors) => {
            report.print(&[], MODULES_ONLY);
            return Err(common.refuse(&errors));
        }
    };
    let core = &compiled.core;
    let scope = Functions::of(&compiled).scope(common, &given.words)?;
    // Images that a function does not reach are left alone. That the lock
    // is behind the program on them can be told all the same.
    let behind = scope
        .as_ref()
        .map(|key| outdated_elsewhere(core, key, &base.images));
    let behind = behind.filter(|images| !images.is_empty()).map(|images| {
        format!(
            "the lock file is out of date on images '{}' does not use: {}",
            given.words.join(" "),
            without_sign(&images)
        )
    });
    if let Some(behind) = behind.as_ref().filter(|_| frozen) {
        report.print(&[], UNCHANGED);
        return Err(stale(format!("{behind} (--frozen); run 'lask sync'")));
    }
    let backend = engine::from_env();
    let (mut images, done) = materialize(&*backend, progress, core, scope.as_ref(), &base.images);
    let probed = probe_commands(&*backend, core, &done, &base.images, &mut images);
    let updated = LockFile {
        modules: base.modules.clone(),
        images,
    };
    if frozen && updated != base {
        report.print(&rows(&project, &updated, &done), UNCHANGED);
        return Err(stale(
            "the images in the lock file are out of date (--frozen)".into(),
        ));
    }
    let failures: Vec<(String, String)> = done
        .iter()
        .filter_map(|m| Some((m.image.head(), m.outcome.failure()?)))
        .collect();
    // An image that failed has nothing to record, and what the lock has are
    // the last ones that worked: the images stay as they were.
    let recorded = if failures.is_empty() {
        updated
    } else {
        base.clone()
    };
    if !frozen && recorded != base {
        project.save_lock(&recorded)?;
    }
    if prune && !frozen {
        let before = prior.iter().flat_map(|lock| lock.modules.values());
        project.clean_cache(&recorded.modules, before);
    }
    let is_changed = prior.as_ref() != Some(&recorded);
    let written = if frozen {
        UNCHANGED
    } else if prunes {
        "lask.json and lask.lock.json updated"
    } else if is_changed && !failures.is_empty() {
        MODULES_ONLY
    } else if is_changed {
        "lask.lock.json updated"
    } else {
        UNCHANGED
    };
    report.print(&rows(&project, &recorded, &done), written);

    let before = prior.iter().flat_map(|lock| lock.images.keys());
    let dropped: Vec<Arc<str>> = before
        .filter(|key| !recorded.images.contains_key(*key))
        .cloned()
        .collect();
    if !dropped.is_empty() {
        let (daemon, dropped) = (backend.daemon(), without_sign(&dropped));
        progress.note(&format!(
            "images no longer required (kept on {daemon}): {dropped}"
        ));
    }
    if let Some(behind) = behind {
        progress.note(&format!("warning: {behind} (lask sync updates it)"));
    }
    for name in unused_names.iter().filter(|_| !prune) {
        progress.note(&format!(
            "warning: '{name}' is declared in lask.json but no module imports it (lask sync \
             --prune removes it)"
        ));
    }
    for (head, why) in &failures {
        say(&format!("{}: {why}", short_path(head)));
    }
    let lacking: Vec<String> = probed.iter().flat_map(|(key, p)| lacking(key, p)).collect();
    lacking.iter().for_each(|line| say(line));
    if failures.is_empty() && lacking.is_empty() {
        Ok(())
    } else {
        Err(IO)
    }
}

/// Fetches the modules, with how long each took.
fn fetch_modules<'l>(
    project: &Project,
    progress: Progress,
    locked: &dyn Fn(&str) -> Option<&'l lask_check::deps::lock::LockEntry>,
    declared: &BTreeMap<Arc<str>, Source>,
) -> (Vec<Resolved>, Vec<f64>) {
    let times = RefCell::new(Vec::new());
    let resolved = sync_all(
        &project.cache,
        locked,
        &|path, source, fetch| {
            let verb = format!("resolving {}@{}", source_text(source), requested(source));
            let item = progress.start("deps", None, path, &verb);
            let result = fetch();
            let time = match &result {
                Ok(pinned) if pinned.fetched => {
                    let rev = short_rev(pinned.rev.as_deref());
                    item.finish(true, &format!("fetched {rev}"))
                }
                Ok(_) => item.finish(true, "present"),
                Err(d) => item.finish(false, &format!("failed: {}", d.code)),
            };
            times.borrow_mut().push(time);
            result
        },
        declared,
    );
    (resolved, times.into_inner())
}

/// Keys of images as a message has them.
fn without_sign(keys: &[Arc<str>]) -> String {
    let keys = keys.iter().map(|key| key.strip_prefix('#').unwrap_or(key));
    keys.collect::<Vec<_>>().join(", ")
}

/// What is wrong with the commands declared on an image.
fn lacking(key: &str, probed: &Probed) -> Vec<String> {
    let image = key.strip_prefix('#').unwrap_or(key);
    let code = ErrorCode::IoCommandMissing.text();
    match probed {
        Probed::Found(words) => {
            let missing = words.iter().filter(|(_, is_there)| !**is_there);
            missing
                .map(|(word, _)| {
                    format!("{code}: '{word}' is declared on {image}, which does not provide it")
                })
                .collect()
        }
        Probed::NoShell(words, why) => {
            let words: Vec<String> = words.iter().map(|w| format!("'{w}'")).collect();
            vec![format!(
                "{code}: {image} cannot start /bin/sh ({why}), so it provides none of {}",
                words.join(", ")
            )]
        }
        Probed::Failed(why) => vec![format!(
            "{}: the commands of {image} could not be probed: {why}",
            ErrorCode::IoEnvResolve.text()
        )],
    }
}

fn rows(project: &Project, lock: &LockFile, done: &[Materialized]) -> Vec<ImageRow> {
    let labels = Labels::new(&project.base, Some(lock));
    let row = |m: &Materialized| ImageRow {
        environment: m.image.label(),
        kind: m.image.kind(),
        pinned: m.pinned.clone(),
        required_by: m.image.by.iter().map(|r| labels.requirer(r)).collect(),
        status: match &m.outcome {
            Outcome::Pulled => Cell("pulled".into(), Tone::Ok),
            Outcome::Present => Cell("present".into(), Tone::Ok),
            Outcome::Built => Cell("built".into(), Tone::Ok),
            Outcome::Failed(code, _) => Cell(format!("failed: {code}"), Tone::Bad),
        },
        seconds: m.seconds,
    };
    done.iter().map(row).collect()
}

/// A status without its detail.
fn kind_of(status: &Cell) -> &str {
    status.0.split(':').next().unwrap_or_default()
}

impl Report<'_> {
    fn print(&self, images: &[ImageRow], written: &str) {
        let total = self.began.elapsed().as_secs_f64();
        if self.common.json() {
            let report = Json::object([
                (
                    "modules",
                    Json::Array(self.modules.iter().map(ModuleRow::json).collect()),
                ),
                (
                    "images",
                    Json::Array(images.iter().map(ImageRow::json).collect()),
                ),
                ("lock", Json::string(written)),
                ("seconds", number(total)),
            ]);
            return self.common.print_json(&report);
        }
        print("Modules");
        if self.modules.is_empty() {
            print("  (no dependencies declared)");
        } else {
            let header = [
                "NAME",
                "SOURCE",
                "REQUESTED",
                "REV",
                "HASH",
                "STATUS",
                "TIME",
            ];
            let rows: Vec<_> = self.modules.iter().map(ModuleRow::cells).collect();
            print_table(self.common, &header, &rows);
        }
        print("\nImages");
        if images.is_empty() {
            print("  (no images required)");
        } else {
            let header = [
                "ENVIRONMENT",
                "KIND",
                "PINNED",
                "REQUIRED BY",
                "STATUS",
                "TIME",
            ];
            let rows: Vec<_> = images.iter().map(ImageRow::cells).collect();
            print_table(self.common, &header, &rows);
        }
        let counted = |n: usize, what: &str, statuses: Vec<&str>| {
            let counts = match &statuses[..] {
                [] => String::new(),
                all => format!(" ({})", tally(all)),
            };
            format!("{}{counts}", plural(n, what))
        };
        let statuses = self.modules.iter().map(|m| kind_of(&m.status)).collect();
        let modules = counted(self.modules.len(), "module", statuses);
        let statuses = images.iter().map(|i| kind_of(&i.status)).collect();
        let images = counted(images.len(), "image", statuses);
        let total = seconds(total);
        print(&format!("\n{modules}, {images} in {total} — {written}"));
    }
}

impl ModuleRow {
    fn cells(&self) -> Vec<Cell> {
        vec![
            (&*self.path).into(),
            self.source.as_str().into(),
            self.requested.as_str().into(),
            short_rev(self.rev.as_deref()).into(),
            self.hash
                .as_deref()
                .map_or(NONE.into(), short_digest)
                .into(),
            self.status.clone(),
            self.seconds.map_or(String::new(), seconds).into(),
        ]
    }

    fn json(&self) -> Json {
        Json::object([
            ("name", Json::String(self.path.clone())),
            ("source", Json::string(self.source.as_str())),
            ("requested", Json::string(self.requested.as_str())),
            ("rev", or_null(self.rev.as_deref())),
            ("hash", or_null(self.hash.as_deref())),
            ("status", Json::string(self.status.0.as_str())),
            ("seconds", self.seconds.map_or(Json::Null, number)),
        ])
    }
}

impl ImageRow {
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
            seconds(self.seconds).into(),
        ]
    }

    fn json(&self) -> Json {
        Json::object([
            ("environment", Json::string(self.environment.as_str())),
            ("kind", Json::string(self.kind)),
            ("pinned", or_null(self.pinned.as_deref())),
            ("required_by", strings(&self.required_by)),
            ("status", Json::string(self.status.0.as_str())),
            ("seconds", number(self.seconds)),
        ])
    }
}
