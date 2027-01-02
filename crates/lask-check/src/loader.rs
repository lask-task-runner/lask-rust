//! Loading the modules of a program (spec chapter 5). Their graph is
//! acyclic, across dependencies too. A path that starts with `./` or
//! `../` is a file beside the module that imports it; any other names a
//! dependency of the project, which has to be in the cache. Nothing here
//! reaches the network: `lask sync` does.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::sync::Arc;

use lask_syntax::ast::Module;
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::parser::parse_module_with_comments;
use lask_syntax::span::Span;
use lask_syntax::token::Name;

use crate::deps::cache;
use crate::deps::file::{PROJECT_FILE, ProjectFile};
use crate::deps::lock::{LOCK_FILE, LockFile, child_path};
use crate::paths::{collapse, directory, is_in, join};

/// A module by its path, in the form of [`collapse`].
pub type ModulePath = Arc<str>;

/// A program: the modules reached from its entry.
#[derive(Clone, Debug)]
pub struct Program {
    pub entry: ModulePath,
    /// The directory of the project.
    pub base: Arc<str>,
    /// Where its dependencies are cached.
    pub cache_dir: Arc<str>,
    pub modules: BTreeMap<ModulePath, LoadedModule>,
    /// The modules with each after those it imports; the entry is last.
    pub order: Vec<ModulePath>,
    /// The project file, if there is one. That of a dependency counts
    /// only for what the dependency itself imports (spec 5).
    pub project: Option<ProjectFile>,
}

#[derive(Clone, Debug)]
pub struct LoadedModule {
    pub path: ModulePath,
    pub module: Arc<Module>,
    pub source: Arc<str>,
    /// Where its comments are, for what reads documentation (spec 3.1).
    pub comments: Arc<[Span]>,
    /// The module each import path of this one names.
    pub imports: BTreeMap<Name, ModulePath>,
}

impl LoadedModule {
    /// The module an import path names.
    pub fn imported(&self, path: &Name) -> ModulePath {
        self.imports.get(path).unwrap_or(path).clone()
    }
}

/// A parsed source, with where its comments are.
pub type Parsed = Result<(Arc<Module>, Arc<[Span]>), Vec<Diagnostic>>;

/// Where a program is loaded from. The defaults are the file system; the
/// language server reads the buffers of an editor, and tests read what
/// they hold in memory.
pub trait Sources {
    fn read(&self, path: &str) -> Result<Arc<str>, String> {
        read_source(path)
    }

    fn parse(&self, path: &str, source: &str) -> Parsed {
        parse(path, source)
    }

    /// The project file of the project, or of a dependency.
    fn project_file(&self, dir: &str) -> Result<Option<ProjectFile>, Diagnostic> {
        ProjectFile::load(&join(dir, PROJECT_FILE))
    }

    fn lock_file(&self, dir: &str) -> Result<Option<LockFile>, Diagnostic> {
        LockFile::load(&join(dir, LOCK_FILE))
    }

    fn cache_dir(&self, base: &str) -> String {
        cache::cache_dir(base)
    }

    /// Whether there is a file or a directory.
    fn exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    /// Whether a place in the cache holds the content of a hash.
    fn holds(&self, path: &str, hash: &str, single_file: bool) -> bool {
        cache::holds(path, hash, single_file)
    }
}

/// The file system.
pub struct Files;

impl Sources for Files {}

/// Modules held in memory, for what is no file. They have no
/// dependencies.
#[derive(Clone, Debug, Default)]
pub struct InMemory(BTreeMap<Arc<str>, Arc<str>>);

impl InMemory {
    pub fn new<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> InMemory {
        let files = files.into_iter();
        InMemory(files.map(|(p, s)| (p.into(), s.into())).collect())
    }

    /// Whether a path is a file, or a directory with one in it.
    pub fn contains(&self, path: &str) -> bool {
        self.0.keys().any(|f| is_in(f, path))
    }
}

impl Sources for InMemory {
    fn read(&self, path: &str) -> Result<Arc<str>, String> {
        let source = self.0.get(path).cloned();
        source.ok_or_else(|| format!("{path}: not found"))
    }

    fn project_file(&self, _: &str) -> Result<Option<ProjectFile>, Diagnostic> {
        Ok(None)
    }

    fn lock_file(&self, _: &str) -> Result<Option<LockFile>, Diagnostic> {
        Ok(None)
    }

    fn exists(&self, path: &str) -> bool {
        self.contains(path)
    }
}

pub fn parse(path: &str, source: &str) -> Parsed {
    let (module, comments) = parse_module_with_comments(path, source)?;
    Ok((Arc::new(module), comments.into()))
}

/// The most characters a source file may have. No module comes near it;
/// a file without an end, such as `/dev/zero`, passes it at once.
const MAX_SOURCE_LENGTH: u64 = 16 * 1024 * 1024;

/// Reads a source file. Its size is not asked for first, since a pipe or
/// a device has none.
pub fn read_source(path: &str) -> Result<Arc<str>, String> {
    let mut source = String::new();
    let read = File::open(path)
        .and_then(|f| f.take(MAX_SOURCE_LENGTH + 1).read_to_string(&mut source))
        .map_err(|e| match e.kind() {
            ErrorKind::InvalidData => format!("{path}: not UTF-8 text"),
            _ => format!("{path}: {e}"),
        })?;
    if read as u64 > MAX_SOURCE_LENGTH {
        return Err(format!(
            "{path}: longer than the 16 Mi characters a source file may have"
        ));
    }
    Ok(source.into())
}

/// The directory of the project a module is in, for one that is checked
/// by itself (spec 11.13): the nearest at or above it with a `main.lask`
/// or a project file, or its own when there is none.
pub fn project_dir_of(path: &str) -> String {
    let path = collapse(path);
    let own = directory(&path);
    let mut dir = own;
    loop {
        let holds = |name: &str| Path::new(&join(dir, name)).is_file();
        if holds("main.lask") || holds(PROJECT_FILE) {
            return dir.into();
        }
        let up = directory(dir);
        if up == dir {
            return own.into();
        }
        dir = up;
    }
}

/// Loads the program of an entry module, whose directory is that of the
/// project.
pub fn load(sources: &dyn Sources, entry: &str) -> Result<Program, Vec<Diagnostic>> {
    load_in(sources, directory(&collapse(entry)), entry)
}

/// [`load`] for a project in a directory. The imports of the entry are
/// still relative to its own.
pub fn load_in(sources: &dyn Sources, base: &str, entry: &str) -> Result<Program, Vec<Diagnostic>> {
    let entry: ModulePath = collapse(entry).into();
    let base: Arc<str> = collapse(base).into();
    let project = sources.project_file(&base).map_err(|d| vec![d])?;
    let lock = sources.lock_file(&base).map_err(|d| vec![d])?;
    if let Some(d) = lock_gap(project.as_ref(), lock.as_ref()) {
        return Err(vec![d]);
    }
    let mut loader = Loader {
        cache_dir: sources.cache_dir(&base),
        sources,
        lock: lock.unwrap_or_default(),
        verified: HashMap::new(),
        modules: BTreeMap::new(),
        order: Vec::new(),
        visiting: Vec::new(),
    };
    let tree = Tree {
        project: project.clone().map(Arc::new),
        path: "".into(),
        root: None,
    };
    loader.visit(&entry, &tree, &Span::NONE)?;
    Ok(Program {
        entry,
        base,
        cache_dir: loader.cache_dir.into(),
        modules: loader.modules,
        order: loader.order,
        project,
    })
}

/// What the lock file lacks. It has to agree with the project file, and
/// not only to cover it: a source that was edited in place would leave
/// the content of the old one pinned.
fn lock_gap(project: Option<&ProjectFile>, lock: Option<&LockFile>) -> Option<Diagnostic> {
    let declared = &project?.dependencies;
    let Some(lock) = lock else {
        let message = "no lock file; run 'lask sync'";
        return (!declared.is_empty()).then(|| error(ErrorCode::ModuleLockStale, message));
    };
    let uncovered = declared.keys().find(|n| !lock.modules.contains_key(*n));
    if let Some(name) = uncovered {
        return Some(error(
            ErrorCode::ModuleLockStale,
            format!("the lock file does not cover dependency '{name}'; run 'lask sync'"),
        ));
    }
    declared.iter().find_map(|(name, source)| {
        let why = lock.modules.get(name)?.disagreement(source)?;
        Some(error(
            ErrorCode::ModuleLockStale,
            format!(
                "the lock file disagrees with {PROJECT_FILE} for dependency '{name}' ({why}); run 'lask sync'"
            ),
        ))
    })
}

fn error(code: ErrorCode, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, Stage::Static, Span::NONE, message)
}

/// The tree of files a module belongs to: the project, or a dependency,
/// whose own dependencies are resolved by its own project file.
#[derive(Clone)]
struct Tree {
    project: Option<Arc<ProjectFile>>,
    /// The path the lock file knows the dependency by; empty for the
    /// project.
    path: Arc<str>,
    /// The directory of the dependency, which its imports may not leave.
    /// For a dependency that is a single file, that file.
    root: Option<Arc<str>>,
}

struct Loader<'a> {
    sources: &'a dyn Sources,
    cache_dir: String,
    lock: LockFile,
    /// Whether places of the cache hold what they should, each of which
    /// is hashed once however many modules import it.
    verified: HashMap<String, bool>,
    modules: BTreeMap<ModulePath, LoadedModule>,
    order: Vec<ModulePath>,
    /// The modules being loaded, each imported by the one before it.
    visiting: Vec<ModulePath>,
}

impl Loader<'_> {
    /// Loads a module and what it imports. `at` is where it is imported,
    /// which is where a module that cannot be read is reported.
    fn visit(&mut self, path: &ModulePath, tree: &Tree, at: &Span) -> Result<(), Vec<Diagnostic>> {
        if self.modules.contains_key(path) {
            return Ok(());
        }
        if let Some(first) = self.visiting.iter().position(|v| v == path) {
            let cycle = [&self.visiting[first..], std::slice::from_ref(path)].concat();
            let mut d = error(ErrorCode::ModuleCycle, "circular module import");
            d.span = at.clone();
            return Err(vec![d.note(format!("cycle: {}", cycle.join(" -> ")))]);
        }
        let source = self.sources.read(path).map_err(|why| {
            let mut d = error(
                ErrorCode::NameUndefined,
                format!("cannot load module: {path}"),
            );
            d.span = at.clone();
            vec![d.note(why)]
        })?;
        let (module, comments) = self.sources.parse(path, &source)?;
        let mut imports = BTreeMap::new();
        let mut found = Vec::new();
        for decl in &module.decls {
            if let Some(written) = decl.kind.imported_path() {
                let (target, tree) = self.resolve(path, tree, written).map_err(|mut d| {
                    if d.span.is_none() {
                        d.span = decl.span.clone();
                    }
                    vec![d]
                })?;
                imports.insert(written.clone(), target.clone());
                found.push((target, tree, &decl.span));
            }
        }
        self.visiting.push(path.clone());
        for (target, tree, span) in &found {
            self.visit(target, tree, span)?;
        }
        self.visiting.pop();
        let loaded = LoadedModule {
            path: path.clone(),
            module: module.clone(),
            source,
            comments,
            imports,
        };
        self.modules.insert(path.clone(), loaded);
        self.order.push(path.clone());
        Ok(())
    }

    /// The module an import path of a module names, and the tree it is
    /// in.
    fn resolve(
        &mut self,
        from: &str,
        tree: &Tree,
        written: &str,
    ) -> Result<(ModulePath, Tree), Diagnostic> {
        if written.starts_with("./") || written.starts_with("../") {
            let file = collapse(&join(directory(from), written));
            // The hash of a dependency covers nothing but its files.
            if tree
                .root
                .as_ref()
                .is_some_and(|r| !is_in(directory(&file), r))
            {
                return Err(error(
                    ErrorCode::ModuleUnresolved,
                    format!(
                        "'{written}' leaves dependency '{}'; a dependency may import only its own files",
                        tree.path
                    ),
                ));
            }
            return Ok((file.into(), tree.clone()));
        }
        let (name, inner) = match written.split_once('/') {
            Some((name, _)) => (name, true),
            None => (written, false),
        };
        let unresolved = |message: String| Err(error(ErrorCode::ModuleUnresolved, message));
        let project = tree.project.as_ref();
        let Some(source) = project.and_then(|p| p.dependencies.get(name)) else {
            return unresolved(format!(
                "undeclared dependency: '{name}' (declare it in {PROJECT_FILE})"
            ));
        };
        let path = child_path(&tree.path, name);
        let Some(hash) = self.lock.modules.get(&path).map(|e| e.hash.clone()) else {
            return Err(error(
                ErrorCode::ModuleLockStale,
                format!("the lock file does not pin dependency '{path}'; run 'lask sync'"),
            ));
        };
        let single = source.is_single_file();
        let place = collapse(&cache::cached_path(&self.cache_dir, &hash, single));
        if !self.sources.exists(&place) {
            return unresolved(format!(
                "dependency '{name}' is not in the cache; run 'lask sync'"
            ));
        }
        if !self.holds(&place, &hash, single) {
            return unresolved(format!(
                "dependency '{name}': the cache does not hold the content the lock pins ({}); run 'lask sync'",
                hash
            ));
        }
        let root = Some(place.as_str().into());
        if single {
            if inner {
                return unresolved(format!(
                    "dependency '{name}' is a single file and has no submodules"
                ));
            }
            let project = None;
            return Ok((
                place.into(),
                Tree {
                    project,
                    path,
                    root,
                },
            ));
        }
        // What a dependency offers from several files it re-exports from
        // its entry (spec 5).
        if inner {
            return Err(error(
                ErrorCode::ModuleDeepImport,
                format!(
                    "'{written}' names a path inside dependency '{name}'; only its entry module is importable"
                ),
            ));
        }
        let entry = join(&place, "main.lask");
        if !self.sources.exists(&entry) {
            return unresolved(format!("dependency '{name}' has no main.lask"));
        }
        let project = self.sources.project_file(&place)?.map(Arc::new);
        Ok((
            entry.into(),
            Tree {
                project,
                path,
                root,
            },
        ))
    }

    fn holds(&mut self, place: &str, hash: &str, single: bool) -> bool {
        let sources = self.sources;
        let known = self.verified.entry(place.into());
        *known.or_insert_with(|| sources.holds(place, hash, single))
    }
}
