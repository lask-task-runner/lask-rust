//! The container images that a program requires (spec 10.3, 11.5, 11.7):
//! pinned in the lock, pulled and built by `sync`, and what the images have
//! of the commands that are declared on them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use lask_check::core::Core;
use lask_check::deps::lock::{LOCK_FILE, LockFile, LockImage};
use lask_check::elaborate::CoreProgram;
use lask_check::paths::join;
use lask_check::resolve::Key;
use lask_compile::image::{HeadImage, Recipe};
use lask_eval::eval::{Evaluator, Run};
use lask_eval::events::SpanId;
use lask_eval::host::{Completed, FileOp, Host, Use};
use lask_eval::secrets::Secrets;
use lask_eval::task::{Evaluated, Stop, Task};
use lask_eval::value::{EnvValue, Failure, Record, Scope, Value};
use lask_runtime::container::egress::proxy_image;
use lask_runtime::container::engine::Backend;
use lask_runtime::container::image::{
    Pins, build_recipe, lock_pins, pinned, recipe_hash, recipe_tag, registry_digest, written_digest,
};
use lask_runtime::container::mounts::{MountError, base_mounts, runtime_host_paths, with_volumes};
use lask_runtime::container::run::RunSpec;
use lask_runtime::environment::{Image, Place};
use lask_runtime::process;
use lask_runtime::secret::{Resolver, Variables};
use lask_syntax::code::ErrorCode;
use lask_syntax::token::Name;

use crate::progress::{Item, Progress};
use crate::reached::{Requirer, egress_givers, head_and_kind, heads};
use crate::table::short_path;

type Images = BTreeMap<Arc<str>, LockImage>;

/// The images that the lock of a project records, if it can be read.
pub fn locked_images(core: &CoreProgram) -> Images {
    let lock = LockFile::load(&join(&core.base, LOCK_FILE));
    lock.ok().flatten().unwrap_or_default().images
}

/// How the commands of a program find their images (spec 10.4).
pub fn pins(core: &CoreProgram) -> Pins {
    Pins::locked(lock_pins(locked_images(core).values()))
}

/// The variables of the environment of lask, but for those that are not
/// text.
pub fn variables() -> Variables {
    let text = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
        Some((
            name.into_string().ok()?,
            value.to_string_lossy().into_owned(),
        ))
    };
    std::env::vars_os().filter_map(text).collect()
}

/// An image that the program requires (spec 11.4, 11.7).
#[derive(Clone, Debug)]
pub struct Required {
    pub source: Source,
    pub by: Vec<Requirer>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A reference, with each platform that a head names it for. None is
    /// that of the engine.
    Registry(Name, Vec<Option<Name>>),
    Recipe(Recipe),
}

impl Required {
    /// The head, in the notation of 6.7: `#node:24`, `#./infra/Dockerfile`.
    pub fn head(&self) -> String {
        match &self.source {
            Source::Registry(reference, _) => format!("#{reference}"),
            Source::Recipe(r) => head_and_kind(&HeadImage::Recipe(r.clone())).0,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self.source {
            Source::Registry(..) => "registry",
            Source::Recipe(_) => "recipe",
        }
    }

    /// The key of its entry in the lock. A reference names one image
    /// wherever it is written, and has one entry (spec 5, 10.4).
    pub fn key(&self) -> Arc<str> {
        match &self.source {
            Source::Registry(reference, _) => registry_key(reference),
            Source::Recipe(recipe) => recipe_key(recipe),
        }
    }

    /// As a listing shows it: with the platforms it is for, and apart from
    /// the image of the same recipe that is built with a network (10.3).
    pub fn label(&self) -> String {
        let head = self.head();
        match &self.source {
            Source::Registry(_, platforms) if platforms.iter().any(Option::is_some) => {
                let names = platforms.iter().map(|p| p.as_deref().unwrap_or("native"));
                format!("{head} ({})", names.collect::<Vec<_>>().join(", "))
            }
            Source::Recipe(r) if offline(r) => format!("{head} (no network)"),
            _ => head,
        }
    }

    /// The image that the lock resolves it to, without asking an engine.
    pub fn pinned(&self, base: &str, images: &Images) -> Option<String> {
        match &self.source {
            Source::Registry(reference, _) => match written_digest(reference) {
                Some(_) => Some(reference.to_string()),
                None => lock_pins(images.values()).remove(&**reference),
            },
            Source::Recipe(recipe) => recipe_tag(base, recipe).ok(),
        }
    }
}

fn offline(recipe: &Recipe) -> bool {
    recipe.network.as_deref() == Some("none")
}

fn registry_key(reference: &str) -> Arc<str> {
    format!("#{reference}").into()
}

fn recipe_key(recipe: &Recipe) -> Arc<str> {
    let network = if offline(recipe) {
        "(build_network = \"none\")"
    } else {
        ""
    };
    format!("#{}{network}", recipe.dockerfile).into()
}

/// The image of the egress proxy.
pub fn egress_image() -> String {
    proxy_image(std::env::var("LASK_EGRESS_PROXY_IMAGE").ok().as_deref())
}

/// The images that a program requires, or one declaration of it reaches.
pub fn required(core: &CoreProgram, scope: Option<&Key>) -> Vec<Required> {
    let mut registries: BTreeMap<Name, (BTreeSet<Option<Name>>, BTreeSet<Requirer>)> =
        BTreeMap::new();
    let mut recipes: BTreeMap<Recipe, BTreeSet<Requirer>> = BTreeMap::new();
    for (image, requirer) in heads(core, scope) {
        match image {
            HeadImage::Local => {}
            HeadImage::Registry(reference, platform) => {
                let (platforms, by) = registries.entry(reference).or_default();
                platforms.insert(platform);
                by.insert(requirer);
            }
            HeadImage::Recipe(recipe) => {
                recipes.entry(recipe).or_default().insert(requirer);
            }
        }
    }
    let registries = registries
        .into_iter()
        .map(|(reference, (platforms, by))| Required {
            source: Source::Registry(reference, platforms.into_iter().collect()),
            by: by.into_iter().collect(),
        });
    let recipes = recipes.into_iter().map(|(recipe, by)| Required {
        source: Source::Recipe(recipe),
        by: by.into_iter().collect(),
    });
    // The proxy is required where an `egress` is given (spec 10.12).
    let givers = egress_givers(core, scope);
    let proxy = (!givers.is_empty()).then(|| Required {
        source: Source::Registry(egress_image().into(), vec![None]),
        by: givers.into_iter().collect(),
    });
    registries.chain(recipes).chain(proxy).collect()
}

/// The images that give the lock its entries. Two recipes that differ only
/// in what the key leaves out, as in their build arguments, share an entry,
/// which is that of the last.
fn recorded(core: &CoreProgram) -> BTreeMap<Arc<str>, Required> {
    let all = required(core, None).into_iter();
    all.map(|image| (image.key(), image)).collect()
}

fn is_recorded(recorded: &BTreeMap<Arc<str>, Required>, image: &Required) -> bool {
    match (&image.source, recorded.get(&image.key()).map(|r| &r.source)) {
        (Source::Recipe(a), Some(Source::Recipe(b))) => a == b,
        _ => true,
    }
}

/// The entries at which the images of a lock are behind the program, and
/// that a sync of what one declaration reaches would leave so, as far as is
/// known without an engine (spec 11.7).
pub fn outdated_elsewhere(core: &CoreProgram, key: &Key, images: &Images) -> Vec<Arc<str>> {
    let all = recorded(core);
    let updated = required(core, Some(key)).into_iter();
    let updated: BTreeSet<Arc<str>> = updated
        .filter(|image| is_recorded(&all, image))
        .map(|image| image.key())
        .collect();
    let is_outdated =
        |(key, image): &(&Arc<str>, &Required)| match (&image.source, images.get(*key)) {
            (_, None) => true,
            (Source::Registry(..), Some(_)) => false,
            (Source::Recipe(recipe), Some(entry)) => {
                recipe_hash(&core.base, recipe).ok().as_deref() != entry.tag.as_deref()
            }
        };
    let outdated = all.iter().filter(is_outdated).map(|(key, _)| key);
    let dropped = images.keys().filter(|key| !all.contains_key(*key));
    let mut out: BTreeSet<Arc<str>> = outdated.chain(dropped).cloned().collect();
    out.retain(|key| !updated.contains(key));
    out.into_iter().collect()
}

// Sync ----------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pulled,
    Present,
    Built,
    /// The code of the error and what it says.
    Failed(ErrorCode, String),
}

impl Outcome {
    pub fn failure(&self) -> Option<String> {
        match self {
            Outcome::Failed(code, why) => Some(format!("{code}: {why}")),
            _ => None,
        }
    }
}

/// An image after `lask sync`.
pub struct Materialized {
    pub image: Required,
    /// What the lock resolves it to.
    pub pinned: Option<String>,
    pub outcome: Outcome,
    pub seconds: f64,
}

/// An image that is there, as the engine names it, and its entry.
struct Found {
    name: String,
    outcome: Outcome,
    entry: LockImage,
}

type Refused = (ErrorCode, String);

/// Pulls or builds every image that the program references, or one
/// declaration reaches (spec 10.3): with the fetch of modules, the only
/// place where lask uses the network. It gives the images of the new lock,
/// in which one that failed keeps the entry it had, and what became of each.
///
/// A reference that the lock pins is pulled by its digest, so that a new
/// machine gets the same image whatever the tag names today. What is there
/// already is neither pulled nor built again, since each is named after its
/// content (11.7).
pub fn materialize(
    backend: &dyn Backend,
    progress: Progress,
    core: &CoreProgram,
    scope: Option<&Key>,
    prior: &Images,
) -> (Images, Vec<Materialized>) {
    let images = required(core, scope);
    let all = recorded(core);
    let total = images.len();
    if total > 0 {
        progress.section(&format!("Images ({total})"));
    }
    let mut entries = match scope {
        Some(_) => prior.clone(),
        None => Images::new(),
    };
    let mut done = Vec::new();
    for (i, image) in images.into_iter().enumerate() {
        let key = image.key();
        let before = prior.get(&key);
        let begin = |verb: &str| {
            let label = short_path(&image.head());
            progress.start("image", Some((i + 1, total)), &label, verb)
        };
        let (item, found) = match &image.source {
            Source::Registry(reference, platforms) => {
                let known = written_digest(reference).map(str::to_string);
                let known = known.or_else(|| Some(before?.digest.as_ref()?.to_string()));
                let item = begin(if known.is_some() {
                    "checking"
                } else {
                    "pulling"
                });
                let found = pull(backend, &item, reference, platforms, known);
                (item, found)
            }
            Source::Recipe(recipe) => build(backend, &core.base, recipe, &begin),
        };
        let (pinned, outcome, entry) = match found {
            Ok(found) => (Some(found.name), found.outcome, Some(found.entry)),
            Err((code, why)) => (None, Outcome::Failed(code, why), before.cloned()),
        };
        let (ok, shown) = match &outcome {
            Outcome::Pulled => (true, "pulled".into()),
            Outcome::Present => (true, "present".into()),
            Outcome::Built => (true, "built".into()),
            Outcome::Failed(code, why) => (false, format!("failed: {code}: {why}")),
        };
        let seconds = item.finish(ok, &shown);
        if let Some(entry) = entry.filter(|_| is_recorded(&all, &image)) {
            entries.insert(key, entry);
        }
        done.push(Materialized {
            image,
            pinned,
            outcome,
            seconds,
        });
    }
    (entries, done)
}

/// The image of a reference, on each platform it is for. The first pins it,
/// and that of the engine comes first.
fn pull(
    backend: &dyn Backend,
    item: &Item,
    reference: &str,
    platforms: &[Option<Name>],
    known: Option<String>,
) -> Result<Found, Refused> {
    let report = |detail: &str| item.update(detail);
    let fetch = |platform: Option<&str>, name: &str| {
        let pulled = backend.pull(&report, platform, name);
        pulled.map_err(|e| (ErrorCode::IoImageMissing, e))
    };
    let (first, others) = platforms
        .split_first()
        .map_or((None, &[][..]), |(f, o)| (f.as_deref(), o));
    let digest_of =
        |name: &str| registry_digest(backend, name).map_err(|e| (ErrorCode::IoImageDigest, e));
    let (name, digest, mut outcome) = match known {
        Some(digest) => {
            let name = pinned(reference, &digest);
            // The image of a platform cannot be told from its name to be
            // there, so it is pulled. The engine fetches only what it does
            // not have.
            let is_present = first.is_none() && backend.has_image(&name);
            if !is_present {
                fetch(first, &name)?;
            }
            let got = digest_of(&name)?;
            if got != digest {
                let why = format!("pinned to {digest}, but the image carries {got}");
                return Err((ErrorCode::IoImageDigest, why));
            }
            let outcome = if is_present {
                Outcome::Present
            } else {
                Outcome::Pulled
            };
            (name, digest, outcome)
        }
        None => {
            fetch(first, reference)?;
            let digest = digest_of(reference)?;
            // Pulled by its digest as well, which fetches nothing, but gives
            // the image that name on the engine. An image store that knows
            // images only by their names, as that of containerd, would lose
            // it once the tag moves.
            let name = pinned(reference, &digest);
            fetch(first, &name)?;
            (name, digest, Outcome::Pulled)
        }
    };
    for platform in others.iter().flatten() {
        fetch(Some(platform), &name).map_err(|(code, e)| (code, format!("{platform}: {e}")))?;
        outcome = Outcome::Pulled;
    }
    Ok(Found {
        name,
        outcome,
        entry: LockImage {
            kind: "registry".into(),
            reference: Some(reference.into()),
            tag: None,
            digest: Some(digest.into()),
            commands: BTreeMap::new(),
        },
    })
}

fn build(
    backend: &dyn Backend,
    base: &str,
    recipe: &Recipe,
    begin: &dyn Fn(&str) -> Item,
) -> (Item, Result<Found, Refused>) {
    let refused = |why: String| (ErrorCode::IoImageMissing, why);
    let named = recipe_hash(base, recipe).and_then(|hash| Ok((hash, recipe_tag(base, recipe)?)));
    let (hash, tag) = match named {
        Ok(named) => named,
        Err(why) => return (begin("building"), Err(refused(why))),
    };
    let is_present = backend.has_image(&tag);
    let item = begin(if is_present { "checking" } else { "building" });
    if !is_present {
        let report = |detail: &str| item.update(detail);
        if let Err(why) = build_recipe(backend, &report, base, recipe, &tag) {
            return (item, Err(refused(why)));
        }
    }
    let found = Found {
        name: tag,
        outcome: if is_present {
            Outcome::Present
        } else {
            Outcome::Built
        },
        entry: LockImage {
            kind: "recipe".into(),
            reference: None,
            tag: Some(hash.into()),
            digest: None,
            commands: BTreeMap::new(),
        },
    };
    (item, Ok(found))
}

// The commands that an image has --------------------------------------------

/// Evaluates the environment of a command declaration, as `lask cmd` runs
/// in it (spec 11.8). Nothing is run for it, and no file is touched.
pub fn command_environment(
    core: &CoreProgram,
    env: &Core,
    variables: Resolver,
    secrets: &Arc<Secrets>,
) -> Evaluated<EnvValue> {
    let host = Arc::new(Declaring(variables));
    let mut run = Run::new(Arc::new(core.clone()), host);
    run.secrets = secrets.clone();
    let task = Task::new();
    match Evaluator::new(&task, Arc::new(run)).eval(&Scope::default(), env)? {
        Value::Env(env) => Ok((*env).clone()),
        _ => Err(refusal("did not evaluate to an Environment")),
    }
}

fn refusal(why: &str) -> Stop {
    Failure::io(
        ErrorCode::IoEnvResolve,
        format!("the environment of a command declaration {why}"),
    )
    .into()
}

/// What the environment of a declaration is evaluated on: it may read
/// variables, and nothing else.
struct Declaring(Resolver);

impl Host for Declaring {
    fn run(&self, _: Use, _: &EnvValue, _: &str) -> Evaluated<Completed> {
        Err(refusal("tried to run a command"))
    }

    fn file(&self, _: Use, _: &EnvValue, _: FileOp) -> Evaluated {
        Err(refusal("tried to access a file"))
    }

    fn with_session(
        &self,
        _: Use,
        _: &EnvValue,
        _: &mut dyn FnMut(EnvValue) -> Evaluated,
    ) -> Evaluated {
        Err(refusal("tried to start a container"))
    }

    fn read_env(&self, cx: Use, name: &str) -> Evaluated<Option<String>> {
        Ok(self.0.read(cx.secrets, name)?)
    }

    fn has_env(&self, name: &str) -> bool {
        self.0.is_set(name)
    }

    fn log(&self, _: Option<&SpanId>, _: &str) {}
}

/// The entry of the image that a command word runs in, with its run
/// options. None on the host, for a platform of its own, and where the
/// environment does not evaluate: such a word is not looked for.
pub fn command_image(core: &CoreProgram, env: &Core) -> Option<(Arc<str>, Record)> {
    let variables = Resolver::offline(variables());
    let env = command_environment(core, env, variables, &Arc::default()).ok()?;
    match Place::of(&env).ok()? {
        Place::Container { image, options } => match image {
            Image::Registry(reference) if !options.contains_key("platform") => {
                Some((registry_key(&reference), options))
            }
            Image::Recipe(recipe) if recipe.platform.is_none() => {
                Some((recipe_key(&recipe), options))
            }
            _ => None,
        },
        _ => None,
    }
}

/// What looking for the commands in an image gave (spec 11.7).
pub enum Probed {
    /// Each word, and whether the image has it.
    Found(BTreeMap<Name, bool>),
    /// Its `/bin/sh` does not start, so that it has none of the words.
    NoShell(Vec<Name>, String),
    Failed(String),
}

/// Asks a shell in each image which of the command words declared on it it
/// has, and notes it in the lock. An image that the prior lock pins to the
/// same content, for the same words, is not asked again. The lock does not
/// know what is in the inputs of a recipe (10.3), so that one with inputs
/// always is.
pub fn probe_commands(
    backend: &dyn Backend,
    core: &CoreProgram,
    done: &[Materialized],
    prior: &Images,
    images: &mut Images,
) -> Vec<(Arc<str>, Probed)> {
    // The engine mounts the directory by its path, which has to be absolute.
    let base = absolute(&core.base);
    let mut declared: BTreeMap<Arc<str>, Vec<(Record, Name)>> = BTreeMap::new();
    for (word, entry) in core.commands.values().flat_map(|table| table.iter()) {
        if let Some((key, options)) = command_image(core, &entry.env) {
            declared
                .entry(key)
                .or_default()
                .push((options, word.clone()));
        }
    }
    let all = recorded(core);
    let mut out = Vec::new();
    for image in done.iter().filter(|d| is_recorded(&all, &d.image)) {
        let key = image.image.key();
        let (Some(name), Some(uses)) = (&image.pinned, declared.get(&key)) else {
            continue;
        };
        let words: BTreeSet<&Name> = uses.iter().map(|(_, word)| word).collect();
        let has_inputs = matches!(&image.image.source, Source::Recipe(r) if !r.inputs.is_empty());
        let known = prior.get(&key).filter(|before| {
            let same = LockImage {
                commands: BTreeMap::new(),
                ..(*before).clone()
            };
            !has_inputs && images.get(&key) == Some(&same) && before.commands.keys().eq(words)
        });
        let probed = match known {
            Some(before) => Probed::Found(before.commands.clone()),
            None => probe(backend, &base, name, uses),
        };
        if let Some(entry) = images.get_mut(&key) {
            match &probed {
                Probed::Found(words) => entry.commands = words.clone(),
                Probed::NoShell(words, _) => {
                    entry.commands = words.iter().map(|w| (w.clone(), false)).collect();
                }
                Probed::Failed(_) => {}
            }
        }
        out.push((key, probed));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Looks for words in an image, once for each set of run options they are
/// declared with. A word found with any is there.
fn probe(backend: &dyn Backend, base: &str, image: &str, uses: &[(Record, Name)]) -> Probed {
    let mut groups: Vec<(&Record, BTreeSet<&Name>)> = Vec::new();
    for (options, word) in uses {
        match groups.iter_mut().find(|(o, _)| *o == options) {
            Some((_, words)) => {
                words.insert(word);
            }
            None => groups.push((options, BTreeSet::from([word]))),
        }
    }
    let mut found: BTreeMap<Name, bool> = BTreeMap::new();
    let mut no_shell = None;
    for (options, words) in groups {
        let words: Vec<Name> = words.into_iter().cloned().collect();
        match probe_with(backend, base, image, options, &words) {
            Err(why) => return Probed::Failed(why),
            Ok(Err(why)) => no_shell = no_shell.or(Some((words, why))),
            Ok(Ok(there)) => {
                for word in words {
                    let is_there = there.contains(&*word);
                    *found.entry(word).or_default() |= is_there;
                }
            }
        }
    }
    match no_shell {
        Some((words, why)) => Probed::NoShell(words, why),
        None => Probed::Found(found),
    }
}

/// The words that the shell of an image finds, or why there is no shell.
/// The outer error is that the container could not be run.
fn probe_with(
    backend: &dyn Backend,
    base: &str,
    image: &str,
    options: &Record,
    words: &[Name],
) -> Result<Result<BTreeSet<String>, String>, String> {
    const SCRIPT: &str = "for w in \"$@\"; do if command -v \"$w\" >/dev/null 2>&1; then echo \
                          \"+$w\"; else echo \"-$w\"; fi; done";
    let refused = |e| match e {
        MountError::Invalid(why) | MountError::Unresolved(why) => why,
    };
    let options = with_volumes(base, options, &runtime_host_paths()).map_err(refused)?;
    let mounts = base_mounts(base, &options).map_err(refused)?;
    let script = ["-c", SCRIPT, "sh"].map(str::to_string).into_iter();
    let spec = RunSpec {
        base: base.into(),
        image: image.into(),
        options,
        entrypoint: "/bin/sh".into(),
        command: script.chain(words.iter().map(|w| w.to_string())).collect(),
        mounts,
        ..RunSpec::default()
    };
    let mut launch = backend.run(&spec).map_err(|e| e.to_string())?;
    let output = process::output(&mut launch.command).map_err(|e| e.to_string())?;
    let code = process::exit_code(output.status);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if let Some(why) = backend.run_failure(code, &stderr) {
        return Err(why);
    }
    if code != 0 {
        return Ok(Err(match stderr.is_empty() {
            true => format!("/bin/sh exited with {}", code),
            false => stderr,
        }));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let there = stdout.lines().filter_map(|l| l.strip_prefix('+'));
    Ok(Ok(there.map(str::to_string).collect()))
}

/// The engine is given paths that do not depend on where it runs.
pub fn absolute(path: &str) -> String {
    let path = Path::new(path);
    let found = path.canonicalize().or_else(|_| std::path::absolute(path));
    let found = found.unwrap_or_else(|_| path.to_path_buf());
    found.to_string_lossy().into_owned()
}

/// The command words that the declarations dispatch through and the lock
/// has as missing from their images, each with its image (spec 5).
pub fn missing_commands<'k>(
    core: &CoreProgram,
    images: &Images,
    keys: impl IntoIterator<Item = &'k Key>,
) -> BTreeSet<(Name, Arc<str>)> {
    let words: BTreeSet<&(Name, Name)> = keys
        .into_iter()
        .flat_map(|key| core.dispatched.get(key).into_iter().flatten())
        .collect();
    let missing = |(module, word): &(Name, Name)| {
        let entry = core.commands.get(module)?.get(word)?;
        missing_command(core, images, word, &entry.env)
    };
    words.into_iter().filter_map(missing).collect()
}

/// The same of one word, given its environment.
pub fn missing_command(
    core: &CoreProgram,
    images: &Images,
    word: &Name,
    env: &Core,
) -> Option<(Name, Arc<str>)> {
    if images
        .values()
        .all(|image| image.commands.get(word) != Some(&false))
    {
        return None;
    }
    let (key, _) = command_image(core, env)?;
    let is_missing = images.get(&key)?.commands.get(word) == Some(&false);
    is_missing.then(|| (word.clone(), key))
}
