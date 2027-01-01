//! What the language server compiled before.
//!
//! The features of an editor compile the buffer for every request, with
//! all the modules it imports: a keystroke brings diagnostics, semantic
//! tokens, inlay hints and completion, each a compile. A dependency may be
//! megabytes of source, which takes far longer to parse than the buffer.
//! So the parse of a module is kept while its source is the same, and the
//! compile of a buffer while the buffer and every file it read are.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use lask_check::deps::cache;
use lask_check::deps::file::{PROJECT_FILE, ProjectFile};
use lask_check::deps::hash::{Stamp, tree_stamp};
use lask_check::deps::lock::{LOCK_FILE, LockFile};
use lask_check::elaborate::{Elaborated, elaborate_modules};
use lask_check::loader::{
    ModulePath, Parsed, Program, Sources, load_in, parse, project_dir_of, read_source,
};
use lask_check::paths::{collapse, is_in, join};
use lask_check::resolve::{ResolvedModule, resolve_modules, resolve_program_from};
use lask_syntax::diagnostic::{Diagnostic, settle};
use lask_syntax::token::Name;

use crate::program::{Checked, Compiled, Partial, dependency_modules};

type Source = Result<Arc<str>, String>;
type Outcome = Result<Arc<Checked>, Vec<Diagnostic>>;

/// What was compiled before, for one owner, which drops it: the language
/// server keeps one for its session, and forgets a document when the
/// editor closes it.
#[derive(Default)]
pub struct EditorCache {
    files: RefCell<KeptFiles>,
    /// The compiles of each buffer, by its path, the last used first. A
    /// few are kept: completion compiles the buffer with what it puts in
    /// at the cursor, which would otherwise take the place of the buffer
    /// as it is.
    compiles: BTreeMap<String, Vec<Memo>>,
    dependencies: Option<Dependencies>,
}

#[derive(Default)]
struct KeptFiles {
    /// The source of each module, with its parse.
    parses: BTreeMap<String, (Arc<str>, Parsed)>,
    /// What a file of the dependency cache held, by its size and time.
    reads: BTreeMap<String, ((u64, SystemTime), Source)>,
    /// Whether an entry of the dependency cache holds what its hash names,
    /// by what the hash is computed from: hashing a dependency is most of
    /// what loading a program takes once its modules are parsed.
    holds: BTreeMap<(String, String, bool), (TreeStamp, bool)>,
}

type TreeStamp = Vec<(String, Stamp)>;

/// The resolution and elaboration of the dependencies of the last program.
/// They do not change while the project is edited, yet are most of what a
/// project checks.
struct Dependencies {
    /// What they were made from: the sources of the modules, and the
    /// directories that the path of a recipe is written against.
    key: DependencyKey,
    resolved: BTreeMap<ModulePath, ResolvedModule>,
    elaborated: Option<Elaborated>,
}

type DependencyKey = (Arc<str>, Arc<str>, Vec<(ModulePath, Arc<str>)>);

/// How many compiles of a buffer are kept: the buffer as it is, and the
/// three ways one request for completion changes it.
const COMPILES_KEPT: usize = 4;

/// A file that a compile read, and what it held.
#[derive(Clone, PartialEq)]
enum Input {
    Module(String, Source),
    /// A project or lock file, or none when it was absent.
    File(String, Option<Vec<u8>>),
}

/// A compile of a buffer, with every file it read.
struct Memo {
    buffer: Arc<str>,
    inputs: Vec<Input>,
    outcome: Outcome,
}

impl KeptFiles {
    /// Reads a module. One in the dependency cache, whose entries are
    /// named by the hash of what they hold, is read again only when its
    /// size or time is another. The project's own are read afresh, since a
    /// time may not tell two writes apart.
    fn read(&mut self, cache_dir: &str, path: &str) -> Source {
        if !is_in(path, &collapse(cache_dir)) {
            return read_source(path);
        }
        let Some(now) = stamp_of(path) else {
            return read_source(path);
        };
        if let Some((before, source)) = self.reads.get(path)
            && *before == now
        {
            return source.clone();
        }
        let source = read_source(path);
        self.reads.insert(path.into(), (now, source.clone()));
        source
    }

    fn is_unchanged(&mut self, cache_dir: &str, input: &Input) -> bool {
        match input {
            Input::Module(path, before) => self.read(cache_dir, path) == *before,
            Input::File(path, before) => fs::read(path).ok() == *before,
        }
    }
}

fn stamp_of(path: &str) -> Option<(u64, SystemTime)> {
    let found = fs::metadata(path).ok()?;
    Some((found.len(), found.modified().ok()?))
}

/// The file system under a buffer, which notes what is read.
struct Buffer<'c> {
    /// As the loader knows it.
    path: String,
    text: Arc<str>,
    cache_dir: String,
    files: &'c RefCell<KeptFiles>,
    inputs: RefCell<Vec<Input>>,
}

impl Buffer<'_> {
    fn note_file(&self, path: String) {
        let held = fs::read(&path).ok();
        self.inputs.borrow_mut().push(Input::File(path, held));
    }
}

impl Sources for Buffer<'_> {
    fn read(&self, path: &str) -> Source {
        let path = collapse(path);
        // The buffer is what its compile is kept by, and no input of it.
        if path == self.path {
            return Ok(self.text.clone());
        }
        let source = self.files.borrow_mut().read(&self.cache_dir, &path);
        let input = Input::Module(path, source.clone());
        self.inputs.borrow_mut().push(input);
        source
    }

    fn parse(&self, path: &str, source: &str) -> Parsed {
        let parses = &mut self.files.borrow_mut().parses;
        if let Some((before, parsed)) = parses.get(path)
            && **before == *source
        {
            return parsed.clone();
        }
        let parsed = parse(path, source);
        parses.insert(path.into(), (source.into(), parsed.clone()));
        parsed
    }

    fn project_file(&self, dir: &str) -> Result<Option<ProjectFile>, Diagnostic> {
        let path = join(dir, PROJECT_FILE);
        self.note_file(path.clone());
        ProjectFile::load(&path)
    }

    fn lock_file(&self, dir: &str) -> Result<Option<LockFile>, Diagnostic> {
        let path = join(dir, LOCK_FILE);
        self.note_file(path.clone());
        LockFile::load(&path)
    }

    fn holds(&self, path: &str, hash: &str, single_file: bool) -> bool {
        let at = Path::new(path);
        let is_link = at.symlink_metadata().is_ok_and(|m| m.is_symlink());
        let stamp = if is_link {
            None
        } else if single_file {
            stamp_of(path).map(|(size, time)| vec![(String::new(), Stamp::File(size, time))])
        } else {
            tree_stamp(at).ok()
        };
        let Some(now) = stamp else {
            return cache::holds(path, hash, single_file);
        };
        let key = (path.to_string(), hash.to_string(), single_file);
        let mut files = self.files.borrow_mut();
        if let Some((before, held)) = files.holds.get(&key)
            && *before == now
        {
            return *held;
        }
        let held = cache::holds(path, hash, single_file);
        files.holds.insert(key, (now, held));
        held
    }
}

impl EditorCache {
    /// Compiles the document at a path as the editor holds it. The modules
    /// it imports are read from the disk.
    ///
    /// # Errors
    /// Every independent error (spec 14.3).
    pub fn compile(&mut self, path: &str, text: &str) -> Result<Compiled, Vec<Diagnostic>> {
        let checked = self.checked(path, text).map_err(settle)?;
        (*checked).clone().compiled()
    }

    /// What can be had of a document that is being typed: every
    /// declaration that elaborated, so that the rest of a module keeps
    /// working while one declaration is broken.
    pub fn compile_partial(&mut self, path: &str, text: &str) -> Partial {
        match self.checked(path, text) {
            Ok(checked) => (*checked).clone().partial(),
            Err(_) => Partial {
                module: parse(path, text).ok().map(|(module, _)| module),
                ..Partial::default()
            },
        }
    }

    pub fn check(&mut self, path: &str, text: &str) -> Vec<Diagnostic> {
        self.compile(path, text).err().unwrap_or_default()
    }

    /// Drops what was kept for a document that the editor has closed: its
    /// compiles, and the parses and reads that no other depends on. With
    /// the last of them, everything.
    pub fn forget(&mut self, path: &str) {
        self.compiles.remove(path);
        if self.compiles.is_empty() {
            *self = EditorCache::default();
            return;
        }
        let mut live: BTreeSet<String> = self.compiles.keys().map(|p| collapse(p)).collect();
        for memo in self.compiles.values().flatten() {
            live.extend(memo.inputs.iter().filter_map(|input| match input {
                Input::Module(path, _) => Some(path.clone()),
                Input::File(..) => None,
            }));
        }
        let mut files = self.files.borrow_mut();
        files
            .parses
            .retain(|path, _| live.contains(&collapse(path)));
        files.reads.retain(|path, _| live.contains(path));
    }

    /// The compile of a buffer, kept from before when the buffer and every
    /// file it read are unchanged.
    ///
    /// A module of a project is checked as the project reads it: with the
    /// project file, the lock file and the cache of the project it is in,
    /// and not of its own directory (spec 11.13).
    fn checked(&mut self, path: &str, text: &str) -> Outcome {
        let base = project_dir_of(path);
        let cache_dir = cache::cache_dir(&base);
        if let Some(memos) = self.compiles.get_mut(path)
            && let Some(i) = memos.iter().position(|m| *m.buffer == *text)
        {
            let files = &mut *self.files.borrow_mut();
            let inputs = &memos[i].inputs;
            if inputs
                .iter()
                .all(|input| files.is_unchanged(&cache_dir, input))
            {
                memos[..=i].rotate_right(1);
                return memos[0].outcome.clone();
            }
        }
        let buffer = Buffer {
            path: collapse(path),
            text: text.into(),
            cache_dir,
            files: &self.files,
            inputs: RefCell::default(),
        };
        // The confirmations of a project file name functions of the
        // project's main.lask. Another module has none of them.
        let main = join(&base, "main.lask");
        let is_main = collapse(&main) == buffer.path;
        buffer.note_file(main.clone());
        let has_main = Path::new(&main).exists();
        let outcome = load_in(&buffer, &base, path).map(|mut program| {
            if !is_main && has_main {
                program.project.iter_mut().for_each(|p| p.confirm.clear());
            }
            Arc::new(check_resuming(&mut self.dependencies, program))
        });
        let memo = Memo {
            buffer: buffer.text,
            inputs: buffer.inputs.into_inner(),
            outcome: outcome.clone(),
        };
        let memos = self.compiles.entry(path.into()).or_default();
        memos.retain(|m| m.buffer != memo.buffer);
        memos.insert(0, memo);
        memos.truncate(COMPILES_KEPT);
        outcome
    }
}

/// The check of a program, resuming from the resolution and elaboration of
/// its dependencies when those of the same ones are kept.
fn check_resuming(kept: &mut Option<Dependencies>, program: Program) -> Checked {
    let modules = dependency_modules(&program);
    let sources = modules.iter().filter_map(|path| {
        let module = program.modules.get(path)?;
        Some((path.clone(), module.source.clone()))
    });
    let key = (
        program.base.clone(),
        program.cache_dir.clone(),
        sources.collect(),
    );
    let kept = match kept {
        Some(kept) if kept.key == key => kept,
        _ => kept.insert(read_dependencies(&program, key, modules)),
    };
    let (errors, scopes) = resolve_program_from(&kept.resolved, &program);
    Checked::resolved(program, errors, scopes, kept.elaborated.as_ref(), true)
}

fn read_dependencies(
    program: &Program,
    key: DependencyKey,
    modules: BTreeSet<Name>,
) -> Dependencies {
    let resolved = resolve_modules(program, &modules);
    let elaborated = (!modules.is_empty()).then(|| {
        let (mut errors, mut scopes) = resolve_program_from(&resolved, program);
        // What resolution reports in the dependencies is all of it that
        // their elaboration sees.
        errors.retain(|d| d.span.file().is_some_and(|f| modules.contains(f)));
        scopes.retain(|path, _| modules.contains(path));
        elaborate_modules(program, &scopes, &errors, modules)
    });
    Dependencies {
        key,
        resolved,
        elaborated,
    }
}
