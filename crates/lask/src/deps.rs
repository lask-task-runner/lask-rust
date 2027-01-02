//! `lask deps` (spec 11.5).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use lask_check::deps::cache::{cached_path, holds};
use lask_check::deps::file::{PROJECT_FILE, ProjectFile, Source};
use lask_check::deps::lock::{LOCK_FILE, LockEntry, LockFile};
use lask_check::paths::join;
use lask_runtime::container::engine;
use lask_syntax::json::Json;

use crate::args::Matches;
use crate::common::{Common, Done, IO, io_error, or_null, print, say};
use crate::fetch::{latest_tag, sync_all};
use crate::images::required;
use crate::project::{
    NONE, Project, is_under, locked_modules, locked_source_text, print_table, requested, short_rev,
    source_text, tally,
};
use crate::table::{Cell, Tone, short_digest};

/// Declares a dependency, and resolves the whole project file as `sync`
/// does. The new one is pinned on its first use. Nothing is written unless
/// everything resolves.
pub fn add(given: &Matches) -> Done {
    let common = &Common::new(given);
    let name: Arc<str> = given.words[0].as_str().into();
    let is_identifier = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_identifier {
        return Err(common.usage_error(&format!(
            "dependency name must be a lower-case identifier: '{name}'"
        )));
    }
    let project = Project::open(common)?;
    // The source goes to git or curl without the parser of the project
    // file, and is held to the same rules here.
    let valid = |source: Source| match source.validate(&name) {
        Ok(()) => Ok(source),
        Err(d) => Err(common.refuse(&[d])),
    };
    let source = match (given.value("git"), given.value("rev")) {
        (Some(url), rev) => {
            let git = |rev: &str| {
                valid(Source::Git {
                    url: url.into(),
                    rev: rev.into(),
                })
            };
            match rev {
                Some(rev) => git(rev)?,
                None => {
                    // Before git sees the URL.
                    git("latest")?;
                    let tag = latest_tag(url).map_err(|why| {
                        common.refuse(&[io_error(why)]);
                        IO
                    })?;
                    if !common.log_json {
                        say(&format!("{name}: resolved the latest release tag {tag}"));
                    }
                    git(&tag)?
                }
            }
        }
        (None, _) => valid(Source::Url(given.value("url").unwrap_or_default().into()))?,
    };
    let prior = project.prior_lock();
    let mut declared = project.declared();
    declared.insert(name.clone(), source);
    // What is added is resolved afresh, with what it brought in before. The
    // rest keeps its pins.
    let locked = |path: &str| {
        let lock = prior.as_ref().filter(|_| !is_under(&name, path))?;
        lock.modules.get(path)
    };
    let resolved = sync_all(&project.cache, locked, &|_, _, fetch| fetch(), &declared);
    let mut failed = false;
    for r in &resolved {
        if let Err(d) = &r.result {
            failed = true;
            let shown = common.diagnostics(std::slice::from_ref(d));
            say(&format!("{}: {shown}", r.path));
        }
    }
    if failed {
        return Err(IO);
    }
    let modules = locked_modules(&resolved);
    if let Some(entry) = modules.get(&name) {
        let hash = entry.hash.clone();
        project.save_file(declared)?;
        project.save_lock(&LockFile {
            modules,
            images: prior.map_or(BTreeMap::new(), |lock| lock.images),
        })?;
        print(&format!("{name} {hash}"));
    }
    Ok(())
}

/// Every dependency, with what `lask.json` asks for, what the lock pins,
/// and whether the two agree, the cache has it and a module imports it.
pub fn list(given: &Matches) -> Done {
    let common = &Common::new(given);
    let project = Project::open(common)?;
    let lock = LockFile::load(&join(&project.base, LOCK_FILE));
    let locked = lock
        .map_err(|d| common.refuse(&[d]))?
        .unwrap_or_default()
        .modules;
    let declared = project.declared();
    let imports = project.imports();

    let mut paths: Vec<&Arc<str>> = declared.keys().chain(locked.keys()).collect();
    paths.sort();
    paths.dedup();
    let rows: Vec<Row> = paths
        .into_iter()
        .map(|path| {
            let lock = locked.get(path);
            // A direct one is declared by the project, and one under
            // another by the project file of the tree of that.
            let declared = match path.rsplit_once('>') {
                None => Ok(declared.get(path).cloned()),
                Some((parent, name)) => locked
                    .get(parent)
                    .ok_or(())
                    .and_then(|parent| declared_by(&project, parent, name)),
            };
            let imported = path.contains('>') || imports.iter().any(|i| i.dependency == **path);
            let status = match (&declared, lock) {
                (Ok(Some(_)), None) => warning("not locked (lask sync)"),
                (Ok(None), Some(_)) if path.contains('>') => {
                    warning("not declared by its parent (lask sync drops it)")
                }
                (Ok(None), Some(_)) => warning("not in lask.json (lask sync drops it)"),
                (Err(()), Some(_)) => warning("unknown: its parent is not cached (lask sync)"),
                (Ok(Some(source)), Some(entry)) => match entry.disagreement(source) {
                    Some(why) => warning(&format!("stale: {why} (lask sync)")),
                    None if !imported => warning("unused (lask sync --prune)"),
                    None if !is_cached(&project, entry) => warning("not cached (lask sync)"),
                    None => Cell("ok".into(), Tone::Ok),
                },
                (_, None) => warning("unknown"),
            };
            Row {
                path,
                declared: declared.unwrap_or(None),
                lock,
                status,
            }
        })
        .collect();
    if common.json() {
        common.print_json(&Json::Array(rows.iter().map(Row::json).collect()));
        return Ok(());
    }
    if rows.is_empty() {
        print("no dependencies declared");
        return Ok(());
    }
    let header = [
        "NAME",
        "SOURCE",
        "REQUESTED",
        "LOCKED",
        "REV",
        "HASH",
        "STATUS",
    ];
    print_table(
        common,
        &header,
        &rows.iter().map(Row::cells).collect::<Vec<_>>(),
    );
    let direct = rows.iter().filter(|r| !r.path.contains('>')).count();
    let statuses = rows.iter().map(|r| r.status.0.split([':', '(']).next());
    let statuses: Vec<&str> = statuses.map(|s| s.unwrap_or_default().trim()).collect();
    print(&format!(
        "\n{} {} ({direct} direct, {} transitive): {}",
        rows.len(),
        if rows.len() == 1 {
            "dependency"
        } else {
            "dependencies"
        },
        rows.len() - direct,
        tally(&statuses)
    ));
    Ok(())
}

fn warning(status: &str) -> Cell {
    Cell(status.into(), Tone::Warn)
}

/// What the tree of a dependency declares under a name. An error when the
/// tree is not there to tell.
fn declared_by(project: &Project, parent: &LockEntry, name: &str) -> Result<Option<Source>, ()> {
    let root = cached_path(&project.cache, &parent.hash, false);
    if !Path::new(&root).is_dir() {
        return Err(());
    }
    let file = ProjectFile::load(&join(&root, PROJECT_FILE)).map_err(drop)?;
    Ok(file.and_then(|f| f.dependencies.get(name).cloned()))
}

fn is_cached(project: &Project, entry: &LockEntry) -> bool {
    let single = entry.url.as_ref().is_some_and(|url| url.ends_with(".lask"));
    let path = cached_path(&project.cache, &entry.hash, single);
    holds(&path, &entry.hash, single)
}

struct Row<'l> {
    path: &'l Arc<str>,
    declared: Option<Source>,
    lock: Option<&'l LockEntry>,
    status: Cell,
}

impl Row<'_> {
    fn source(&self) -> String {
        match (&self.declared, self.lock) {
            (Some(source), _) => source_text(source),
            (None, Some(entry)) => locked_source_text(entry),
            (None, None) => NONE.into(),
        }
    }

    fn cells(&self) -> Vec<Cell> {
        let locked = self.lock.and_then(|l| l.requested.as_deref());
        let rev = self.lock.and_then(|l| l.rev.as_deref());
        vec![
            (&**self.path).into(),
            self.source().into(),
            self.declared.as_ref().map_or(NONE, requested).into(),
            locked.unwrap_or(NONE).into(),
            short_rev(rev).into(),
            self.lock
                .map_or(NONE.into(), |l| short_digest(&l.hash))
                .into(),
            self.status.clone(),
        ]
    }

    fn json(&self) -> Json {
        Json::object([
            ("name", Json::String(self.path.clone())),
            ("source", Json::string(self.source())),
            ("requested", or_null(self.declared.as_ref().map(requested))),
            (
                "locked",
                or_null(self.lock.and_then(|l| l.requested.as_deref())),
            ),
            ("rev", or_null(self.lock.and_then(|l| l.rev.as_deref()))),
            ("hash", or_null(self.lock.map(|l| &l.hash))),
            ("status", Json::string(self.status.0.as_str())),
        ])
    }
}

/// The graph that the lock records, from the entry module: all of it, or
/// only the paths to one dependency, or so many levels.
pub fn graph(given: &Matches) -> Done {
    let common = &Common::new(given);
    let locked = common.lock()?.modules;
    let target = given.words.first().map(String::as_str);
    if let Some(name) = target
        && !locked.keys().any(|path| last_name(path) == name)
    {
        return Err(common.usage_error(&format!("no such dependency in the lock file: '{name}'")));
    }
    let graph = Graph {
        locked: &locked,
        target,
        depth: given.number("depth"),
    };
    let root = common.module.rsplit('/').next().unwrap_or_default();
    if common.json() {
        common.print_json(&Json::object([
            ("module", Json::string(root)),
            ("dependencies", graph.json("", 0)),
        ]));
    } else {
        print(root);
        graph.print("", 0, "");
    }
    Ok(())
}

fn last_name(path: &str) -> &str {
    path.rsplit('>').next().unwrap_or(path)
}

struct Graph<'l> {
    locked: &'l BTreeMap<Arc<str>, LockEntry>,
    target: Option<&'l str>,
    depth: Option<i64>,
}

impl<'l> Graph<'l> {
    /// What is right under a path, and is shown.
    fn under(&self, parent: &str, level: i64) -> Vec<(&'l str, &'l LockEntry)> {
        if self.depth.is_some_and(|depth| level >= depth) {
            return vec![];
        }
        let is_child = |path: &str| {
            let (above, _) = path.rsplit_once('>').unwrap_or_default();
            above == parent
        };
        let leads = |path: &str| {
            self.target.is_none_or(|name| {
                let mut all = self.locked.keys();
                all.any(|q| is_under(path, q) && last_name(q) == name)
            })
        };
        let all = self.locked.iter().map(|(path, entry)| (&**path, entry));
        all.filter(|(path, _)| is_child(path) && leads(path))
            .collect()
    }

    fn json(&self, parent: &str, level: i64) -> Json {
        let node = |(path, entry): (&str, &LockEntry)| {
            Json::object([
                ("name", Json::string(last_name(path))),
                ("path", Json::string(path)),
                ("source", Json::string(locked_source_text(entry))),
                ("requested", or_null(entry.requested.as_deref())),
                ("rev", or_null(entry.rev.as_deref())),
                ("dependencies", self.json(path, level + 1)),
            ])
        };
        Json::Array(self.under(parent, level).into_iter().map(node).collect())
    }

    fn print(&self, parent: &str, level: i64, indent: &str) {
        let children = self.under(parent, level);
        let count = children.len();
        for (i, (path, entry)) in children.into_iter().enumerate() {
            let (branch, below) = match i + 1 == count {
                true => ("└── ", "    "),
                false => ("├── ", "│   "),
            };
            let name = last_name(path);
            let source = locked_source_text(entry);
            let asked = entry.requested.as_ref();
            let asked = asked.map_or(String::new(), |r| format!("@{r}"));
            let rev = entry.rev.as_deref();
            let rev = rev.map_or(String::new(), |r| format!(" ({})", short_rev(Some(r))));
            let mark = if self.target == Some(name) {
                "  ◀"
            } else {
                ""
            };
            print(&format!(
                "{indent}{branch}{name}  {source}{asked}{rev}{mark}"
            ));
            self.print(path, level + 1, &format!("{indent}{below}"));
        }
    }
}

/// Removes a dependency from `lask.json` and the lock, with what is under
/// it, its entries of the cache, and the images that no module requires any
/// more. It is refused while a module imports it.
pub fn remove(given: &Matches) -> Done {
    let common = &Common::new(given);
    let name = given.words[0].as_str();
    let project = Project::open(common)?;
    let prior = project.prior_lock();
    let mut declared = project.declared();
    if declared.remove(name).is_none() {
        let locked = prior.iter().flat_map(|lock| lock.modules.keys());
        let mut owners = locked.filter_map(|path| path.rsplit_once('>'));
        return Err(common.usage_error(&match owners.find(|(_, last)| *last == name) {
            Some((owner, _)) => format!(
                "'{name}' is a dependency of '{owner}', not of this project; remove '{}' instead",
                owner.split('>').next().unwrap_or_default()
            ),
            None => format!("no such dependency in lask.json: '{name}'"),
        }));
    }
    let imports = project.imports();
    let sites = imports.iter().filter(|i| i.dependency == name);
    let sites: Vec<String> = sites.map(|i| format!("  {}:{}", i.file, i.line)).collect();
    if !sites.is_empty() {
        return Err(common.usage_error(&format!(
            "'{name}' is still imported; remove the imports first:\n{}",
            sites.join("\n")
        )));
    }
    project.save_file(declared)?;
    let mut dropped = Vec::new();
    let mut gone = BTreeMap::new();
    if let Some(mut lock) = prior {
        let modules = std::mem::take(&mut lock.modules);
        (gone, lock.modules) = modules
            .into_iter()
            .partition(|(path, _)| is_under(name, path));
        // What images are still required is known from the program without
        // it. One that does not compile keeps them all.
        if let Ok(c) = lask_compile::compile(&lask_check::loader::Files, &common.module) {
            let needed = required(&c.core, None);
            let needed: Vec<Arc<str>> = needed.iter().map(|image| image.key()).collect();
            lock.images.retain(|key, _| {
                let keeps = needed.contains(key);
                if !keeps {
                    dropped.push(key.strip_prefix('#').unwrap_or(key).to_string());
                }
                keeps
            });
        }
        project.save_lock(&lock)?;
        project.clean_cache(&lock.modules, gone.values());
    }
    print(&format!("removed {name} from lask.json"));
    if !gone.is_empty() {
        let gone: Vec<&str> = gone.keys().map(|path| &**path).collect();
        print(&format!("removed from lask.lock.json: {}", gone.join(", ")));
    }
    if !dropped.is_empty() {
        let (backend, dropped) = (engine::from_env(), dropped.join(", "));
        let daemon = backend.daemon();
        print(&format!(
            "images no longer required (kept on {daemon}): {dropped}"
        ));
    }
    Ok(())
}
