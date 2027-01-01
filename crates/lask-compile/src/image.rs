//! The image the head of an environment names (spec 6.7, 10.2).

use lask_check::core::{Core, CoreKind};
use lask_syntax::token::Name;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HeadImage {
    /// The host.
    Local,
    /// A registry reference, for a platform: without one, that of the
    /// daemon.
    Registry(Name, Option<Name>),
    Recipe(Recipe),
}

/// A recipe environment: the Dockerfile, and the image options that
/// decide what it builds, each a literal of the head it was written with.
/// Paths are relative to the base directory of the program.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Recipe {
    pub dockerfile: Name,
    pub context: Name,
    /// The files of the context the build is given, relative to it, as
    /// [`recipe_inputs`] leaves them.
    pub inputs: Vec<String>,
    /// In the order of their names.
    pub build_args: Vec<(Name, Name)>,
    pub platform: Option<Name>,
    /// `build_network`: `none` builds with no network, and otherwise the
    /// default one of the engine is used (spec 10.3).
    pub network: Option<Name>,
}

impl HeadImage {
    /// The image that the arguments of a container head give.
    pub fn of(args: &[(Name, Core)]) -> Option<HeadImage> {
        if let Some(image) = literal(args, "image") {
            return Some(HeadImage::Registry(image, literal(args, "platform")));
        }
        let dockerfile = literal(args, "dockerfile")?;
        let inputs = match argument(args, "inputs").map(|e| &*e.kind) {
            Some(CoreKind::Array(es)) => recipe_inputs(es.iter().filter_map(Core::as_text)),
            _ => vec![],
        };
        let mut build_args: Vec<(Name, Name)> = match argument(args, "build_args") {
            Some(Core { kind, .. }) => match &**kind {
                CoreKind::Map(kvs) => kvs
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_text()?.clone())))
                    .collect(),
                _ => vec![],
            },
            None => vec![],
        };
        build_args.sort_by(|a, b| a.0.cmp(&b.0));
        Some(HeadImage::Recipe(Recipe {
            context: literal(args, "context").unwrap_or_else(|| default_context(&dockerfile)),
            dockerfile,
            inputs,
            build_args,
            platform: literal(args, "platform"),
            network: literal(args, "build_network"),
        }))
    }
}

fn argument<'c>(args: &'c [(Name, Core)], name: &str) -> Option<&'c Core> {
    args.iter().find(|(k, _)| **k == *name).map(|(_, v)| v)
}

/// An image option, which is always a literal.
pub fn literal(args: &[(Name, Core)], name: &str) -> Option<Name> {
    argument(args, name)?.as_text().cloned()
}

/// The context of a recipe that names none: the directory of its
/// Dockerfile.
pub fn default_context(dockerfile: &str) -> Name {
    match dockerfile.rsplit_once('/') {
        Some((directory, _)) => directory.into(),
        None => ".".into(),
    }
}

/// The inputs of a recipe as every reading of them has them: normalized,
/// in order, each once.
///
/// ```
/// use lask_compile::image::recipe_inputs;
/// assert_eq!(recipe_inputs(["src/", "./go.mod", "a//b/./c", "go.mod"]), ["a/b/c", "go.mod", "src"]);
/// ```
pub fn recipe_inputs<S: AsRef<str>>(written: impl IntoIterator<Item = S>) -> Vec<String> {
    let mut inputs: Vec<String> = written.into_iter().map(|p| tidy(p.as_ref())).collect();
    inputs.sort();
    inputs.dedup();
    inputs
}

/// A path without the parts that say nothing: `.`, and a slash after
/// another or at the end. A `..` stays.
fn tidy(path: &str) -> String {
    let parts = path.split('/').filter(|p| !p.is_empty() && *p != ".");
    let parts = parts.collect::<Vec<_>>().join("/");
    match (path.starts_with('/'), parts.is_empty()) {
        (true, _) => format!("/{parts}"),
        (false, true) => ".".into(),
        (false, false) => parts,
    }
}
