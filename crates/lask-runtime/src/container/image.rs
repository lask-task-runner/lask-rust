//! The images containers run from (spec 10.3, 10.4). `lask sync` pulls and
//! builds them, and nothing else does.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use lask_check::deps::cache::resolve_in_base;
use lask_check::deps::hash::hash_bytes;
use lask_check::deps::lock::LockImage;
use lask_compile::image::Recipe;
use lask_eval::value::Failure;
use lask_syntax::code::ErrorCode;

use super::context;
use super::engine::{Backend, BuildSpec, Report};
use super::run::PrivateDir;
use crate::process::lock;

/// The hash of a recipe as it is declared, which the lock records: what is
/// in the Dockerfile, the context, the paths of the inputs, the build
/// arguments, the platform, and a build with no network (spec 10.3). What
/// is in the inputs is left to the tag of the image: they are under version
/// control beside the lock, which would be stale at every change of one.
///
/// An option that is not given adds nothing, so that the hash of a recipe
/// stays when lask learns a new one.
pub fn recipe_hash(base: &str, recipe: &Recipe) -> Result<String, String> {
    Ok(declared_hash(&read_dockerfile(base, recipe)?, recipe))
}

fn declared_hash(dockerfile: &[u8], recipe: &Recipe) -> String {
    let mut parts = vec![recipe.context.to_string()];
    let mut args = recipe.build_args.clone();
    args.sort_by(|a, b| a.0.cmp(&b.0));
    parts.extend(args.iter().map(|(k, v)| format!("{k}={v}")));
    parts.extend(recipe.platform.iter().map(|p| format!("platform={p}")));
    if recipe.network.as_deref() == Some("none") {
        parts.push("network=none".into());
    }
    parts.extend(recipe.inputs.iter().map(|i| format!("input={i}")));
    let mut bytes = dockerfile.to_vec();
    for part in parts {
        bytes.push(0);
        bytes.extend(part.bytes());
    }
    image_name(&bytes)
}

fn image_name(bytes: &[u8]) -> String {
    format!("lask/{}", hash_bytes(bytes).trim_start_matches("sha256-"))
}

/// The tag of the image a recipe builds: of the recipe as declared, and of
/// what is in its inputs (spec 10.3). A changed input is another image, so
/// a project never runs one that was built from something else.
pub fn recipe_tag(base: &str, recipe: &Recipe) -> Result<String, String> {
    let dockerfile = read_dockerfile(base, recipe)?;
    let context = resolve_in_base(base, &recipe.context);
    let contents = context::hash(Path::new(&context), &recipe.inputs);
    let contents = contents.map_err(|e| unread_inputs(recipe, &e))?;
    Ok(image_tag(&dockerfile, recipe, &contents))
}

fn image_tag(dockerfile: &[u8], recipe: &Recipe, contents: &str) -> String {
    let declared = declared_hash(dockerfile, recipe);
    image_name(format!("{declared}\0contents={contents}").as_bytes())
}

fn read_dockerfile(base: &str, recipe: &Recipe) -> Result<Vec<u8>, String> {
    let path = resolve_in_base(base, &recipe.dockerfile);
    fs::read(path).map_err(|e| format!("cannot read Dockerfile '{}': {e}", recipe.dockerfile))
}

fn unread_inputs(recipe: &Recipe, e: &std::io::Error) -> String {
    format!(
        "cannot read the inputs of recipe '{}': {e}",
        recipe.dockerfile
    )
}

/// The failure for an image that the engine was not found to hold: the
/// image is missing, unless the engine cannot be reached, which `lask sync`
/// would not mend (spec 10.4, 14.6).
pub fn absent_image(backend: &dyn Backend, missing: String) -> Failure {
    match backend.reachable() {
        Err(e) => Failure::io(
            ErrorCode::IoEnvResolve,
            format!("cannot reach {}: {e}", backend.daemon()),
        ),
        Ok(()) => Failure::io(ErrorCode::IoImageMissing, missing),
    }
}

/// Builds a recipe to its tag, and reports the steps: `[3/6] RUN apk add
/// ...`. It is given no mount of the host and no privilege (spec 10.3).
///
/// The engine is given a directory with the inputs of the recipe and
/// nothing else, so that a `COPY` of a file the recipe does not declare
/// fails, where it would otherwise make an image whose tag does not cover
/// it. No `.dockerignore` is in effect either, unless it is an input.
pub fn build_recipe(
    backend: &dyn Backend,
    report: Report,
    base: &str,
    recipe: &Recipe,
    tag: &str,
) -> Result<(), String> {
    let name = &recipe.dockerfile;
    let bytes = read_dockerfile(base, recipe)?;
    let cannot = |e: std::io::Error| format!("cannot prepare the build of recipe '{name}': {e}");
    let dir = PrivateDir::new("lask-build").map_err(cannot)?;
    let dockerfile = dir.path().join("Dockerfile");
    let context = dir.path().join("context");
    fs::write(&dockerfile, &bytes).map_err(cannot)?;
    fs::create_dir(&context).map_err(cannot)?;
    let from = resolve_in_base(base, &recipe.context);
    let contents = context::stage(Path::new(&from), &recipe.inputs, &context)
        .map_err(|e| unread_inputs(recipe, &e))?;
    if image_tag(&bytes, recipe, &contents) != tag {
        return Err(format!(
            "recipe '{name}' or its inputs changed while it was being built; run 'lask sync' again"
        ));
    }
    let text = |t: &std::sync::Arc<str>| t.to_string();
    let spec = BuildSpec {
        dockerfile: dockerfile.to_string_lossy().into_owned(),
        context: context.to_string_lossy().into_owned(),
        tag: tag.into(),
        args: recipe
            .build_args
            .iter()
            .map(|(k, v)| (text(k), text(v)))
            .collect(),
        platform: recipe.platform.as_ref().map(text),
        offline: recipe.network.as_deref() == Some("none"),
    };
    backend.build(report, &spec).map_err(|e| {
        // Engines word a missing file differently, and none can say that it
        // is there but not declared.
        if copies_from_context(&String::from_utf8_lossy(&bytes)) {
            format!(
                "{e}\nnote: a build is given only the files the recipe's 'inputs' name, as \
                 #./Dockerfile(inputs = [\"package.json\"]) (spec 10.2)"
            )
        } else {
            e
        }
    })
}

/// Whether a Dockerfile copies a file of its context. This only words a
/// failure.
fn copies_from_context(dockerfile: &str) -> bool {
    dockerfile.lines().any(|line| {
        let mut words = line.split_whitespace();
        let word = words.next().unwrap_or_default().to_uppercase();
        ["COPY", "ADD"].contains(&&*word) && !words.any(|w| w.starts_with("--from="))
    })
}

/// The repository a registry reference names: without its tag or its
/// digest. The port of a registry stays.
///
/// ```
/// use lask_runtime::container::image::repository_of;
/// assert_eq!(repository_of("localhost:5000/app:1"), "localhost:5000/app");
/// assert_eq!(repository_of("alpine@sha256:abc"), "alpine");
/// assert_eq!(repository_of("localhost:5000/app"), "localhost:5000/app");
/// ```
pub fn repository_of(reference: &str) -> &str {
    let last = reference.rfind('/').map_or(0, |i| i + 1);
    let end = match reference[last..].find('@') {
        Some(at) => last + at,
        None => reference.len(),
    };
    match reference[last..end].rfind(':') {
        Some(colon) => &reference[..last + colon],
        None => &reference[..end],
    }
}

/// The digest a reference is written with.
pub fn written_digest(reference: &str) -> Option<&str> {
    reference.split_once('@').map(|(_, digest)| digest)
}

/// The reference that names one image whatever its tag names today: its
/// repository at a digest.
pub fn pinned(reference: &str, digest: &str) -> String {
    format!("{}@{digest}", repository_of(reference))
}

/// The digest of a local image in the registry it was pulled from, as the
/// engine has it on record for the repository of the reference. The two
/// spellings of a name on Docker Hub, `alpine` and
/// `docker.io/library/alpine`, count as one.
pub fn registry_digest(backend: &dyn Backend, reference: &str) -> Result<String, String> {
    fn familiar(repository: &str) -> &str {
        let name = repository.strip_prefix("docker.io/").unwrap_or(repository);
        name.strip_prefix("library/").unwrap_or(name)
    }
    let wanted = familiar(repository_of(reference));
    let digests = backend.repo_digests(reference)?;
    let mut digests = digests.iter().filter_map(|d| d.split_once('@'));
    match digests.find(|(repository, _)| familiar(repository) == wanted) {
        Some((_, digest)) => Ok(digest.into()),
        None => Err(format!(
            "'{reference}' has no registry digest; it was not pulled from a registry"
        )),
    }
}

/// How the registry references of a running program resolve (spec 10.4):
/// each to the image that the lock pins it to.
pub struct Pins {
    pinned: BTreeMap<String, String>,
    /// Whether one that is not pinned is an error, as it means that the
    /// lock is behind the program, and whether the image must be there. The
    /// REPL leaves both to the engine.
    locked: bool,
    /// The images found to be there, which are not asked for again.
    seen: Mutex<BTreeSet<String>>,
}

impl Pins {
    pub fn locked(pinned: BTreeMap<String, String>) -> Pins {
        Pins {
            pinned,
            locked: true,
            seen: Mutex::default(),
        }
    }

    pub fn unlocked(pinned: BTreeMap<String, String>) -> Pins {
        Pins {
            locked: false,
            ..Pins::locked(pinned)
        }
    }

    /// The image a registry reference runs as. One with a digest pins
    /// itself.
    pub fn resolve(&self, backend: &dyn Backend, reference: &str) -> Result<String, Failure> {
        let pinned = self.pinned.get(reference).cloned();
        if !self.locked {
            return Ok(pinned.unwrap_or_else(|| reference.into()));
        }
        let itself = || written_digest(reference).map(|_| reference.to_string());
        let image = pinned.or_else(itself).ok_or_else(|| {
            Failure::io(
                ErrorCode::IoImageMissing,
                format!("image '{reference}' is not pinned in lask.lock.json; run 'lask sync'"),
            )
        })?;
        if lock(&self.seen).contains(&image) {
            return Ok(image);
        }
        if !backend.has_image(&image) {
            let daemon = backend.daemon();
            let missing = format!(
                "image '{reference}' (pinned as {image}) is not on {daemon}; run 'lask sync'"
            );
            return Err(absent_image(backend, missing));
        }
        lock(&self.seen).insert(image.clone());
        Ok(image)
    }
}

/// Each registry reference that a lock pins, with the image it names.
pub fn lock_pins<'a>(images: impl IntoIterator<Item = &'a LockImage>) -> BTreeMap<String, String> {
    let pin = |image: &LockImage| {
        let (reference, digest) = image.reference.as_deref().zip(image.digest.as_deref())?;
        (&*image.kind == "registry").then(|| (reference.into(), pinned(reference, digest)))
    };
    images.into_iter().filter_map(pin).collect()
}
