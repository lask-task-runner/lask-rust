//! Environment expressions (spec 6.7, 10.2), and the options an image is
//! run with (15.5).

use lask_syntax::ast::Arg;
use lask_syntax::code::ErrorCode;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

use super::state::{Elab, Failure, Res, Scope, diag, fail};
use crate::access::{AccessTable, EgressEntry, Mode, check_base_mount};
use crate::core::{Core, CoreKind, EnvKind};
use crate::deps::cache::in_cache;
use crate::loader::Program;
use crate::paths::{collapse, directory, join, parts};

/// The options that decide which image is used. They are given only on a
/// head, as literals, so that the images a program uses are known by
/// reading it.
pub const IMAGE_OPTIONS: &[&str] = &[
    "platform",
    "context",
    "inputs",
    "build_args",
    "build_network",
];

/// The run options of a container with their types (spec 10.2, 15.5): how
/// an image runs, never which image it is. They are the keyword
/// parameters of `runnable`, and each takes any expression of its type.
///
/// One given null is left out: the one way an argument can say "not
/// given" without giving up a value a caller might mean, such as "". A
/// list or a table says it by being empty, and leaves out its null
/// elements the same way.
pub fn run_options() -> Vec<(&'static str, Type)> {
    let nullable = |t| Type::union([t, Type::Null]);
    let text = || nullable(Type::String);
    let number = || nullable(Type::Number);
    let switch = || nullable(Type::Bool);
    let list = || Type::array(nullable(Type::String));
    let table = || Type::map(Type::String, nullable(Type::String));
    let access = [
        Type::String,
        Type::map(Type::String, Type::String),
        Type::Null,
    ];
    vec![
        // Resource limits.
        ("memory", text()),
        ("memory_swap", text()),
        ("memory_reservation", text()),
        ("cpus", number()),
        ("cpu_shares", number()),
        ("cpuset_cpus", text()),
        ("cpuset_mems", text()),
        ("pids_limit", number()),
        ("shm_size", text()),
        ("blkio_weight", number()),
        ("ulimits", list()),
        // Execution context.
        ("workdir", text()),
        ("user", text()),
        ("env", table()),
        ("hostname", text()),
        ("init", switch()),
        // Confinement: these narrow the boundary of 10.7.
        ("read_only", switch()),
        ("tmpfs", list()),
        ("cap_drop", list()),
        // Network.
        ("network", text()),
        // The destinations a container may reach (10.12). It is null as
        // a whole, unlike the other lists: an empty one admits nothing.
        ("egress", nullable(list())),
        ("dns", list()),
        ("dns_search", list()),
        ("add_hosts", table()),
        ("publish", list()),
        // Files of the host: where the base directory is mounted and
        // what that permits (10.5), and what is mounted beyond it.
        ("base_mount", text()),
        ("base_access", Type::union(access)),
        ("volumes", list()),
    ]
}

/// The head of an environment expression: the only place an image is
/// named.
enum Head<'h> {
    Local,
    Recipe(&'h str),
    Registry(&'h str),
}

const REMOVED_DOCKER: &str = "#docker(...) was removed: name the image by the head, as #alpine:3.20(memory = \"4g\"), or a recipe by its path, as #./images/build/Dockerfile(context = \".\")";

/// Options bound by name, in the order they are written.
struct Options(Vec<(Name, Core)>);

fn wrong<T>(span: &Span, message: impl Into<String>) -> Res<T> {
    fail(ErrorCode::TypeEnvConstruct, span, message)
}

fn image_options(names: &[&'static str]) -> Vec<(&'static str, Type)> {
    let of = |n: &'static str| match n {
        "inputs" => Type::array(Type::String),
        "build_args" => Type::map(Type::String, Type::String),
        _ => Type::String,
    };
    names.iter().map(|n| (*n, of(n))).collect()
}

/// A path of a module, in its own tree, as the content hash of the module
/// covers no other.
fn tree_path(span: &Span, what: &str, path: &str) -> Res<String> {
    if path.starts_with('/') {
        let message = format!("{what} must be a relative path inside the module tree");
        return wrong(span, message);
    }
    if path.split('/').any(|c| c == "..") {
        return wrong(span, format!("{what} must not escape the module tree"));
    }
    Ok(collapse(path))
}

/// A recipe path written in a module, as the path from the base directory
/// that names the same file: the value it ends up in no longer knows its
/// module. Where one of the two is absolute and the other is not, the
/// path is kept whole.
///
/// One in a dependency is written as it would be under the default cache
/// wherever the cache is, since the path is part of the recipe's lock key.
fn recipe_path(program: &Program, module: &str, written: &str) -> String {
    let target = collapse(&join(directory(module), written));
    if let Some(canonical) = in_cache(&program.cache_dir, &target) {
        return canonical;
    }
    let base = collapse(&program.base);
    if base.starts_with('/') != target.starts_with('/') {
        return target;
    }
    let (b, t): (Vec<&str>, Vec<&str>) = (parts(&base).collect(), parts(&target).collect());
    let common = b.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..", b.len() - common);
    let path: Vec<&str> = up.chain(t[common..].iter().copied()).collect();
    if path.is_empty() {
        ".".into()
    } else {
        path.join("/")
    }
}

impl Options {
    fn get(&self, name: &str) -> Option<&Core> {
        self.0.iter().find(|(n, _)| &**n == name).map(|(_, c)| c)
    }

    /// The text of an image option. It is read before anything runs, by
    /// `lask env build`, which has no evaluator to compute it with.
    fn literal(&self, span: &Span, name: &str) -> Res<Option<Name>> {
        let Some(c) = self.get(name) else {
            return Ok(None);
        };
        match c.as_text() {
            Some(t) if t.is_empty() => wrong(span, format!("'{name}' must not be empty")),
            Some(t) => Ok(Some(t.clone())),
            None => {
                let message = format!("'{name}' must be a string literal without interpolation");
                wrong(span, message)
            }
        }
    }
}

impl Elab<'_> {
    /// An environment expression, given its head without the `#`.
    pub fn environment(
        &mut self,
        scope: &Scope,
        span: &Span,
        head: &Name,
        args: Option<&[Arg]>,
    ) -> Res<Core> {
        let core = |kind| Core::new(span.clone(), kind);
        let head_kind = match &**head {
            "local" => Head::Local,
            h if h.starts_with('.') => Head::Recipe(h),
            h => Head::Registry(h),
        };
        let unknown = |n: &str| {
            if &**head == "docker" || matches!(n, "image" | "dockerfile") {
                REMOVED_DOCKER.into()
            } else if IMAGE_OPTIONS.contains(&n) {
                format!("'{n}' is only valid on a recipe head, #./path/Dockerfile({n} = ...)")
            } else if run_options().iter().any(|(o, _)| *o == n) {
                format!(
                    "'{n}' is a run option: give it in braces, as #{head}{{{n}: ...}}, or to runnable(...)"
                )
            } else {
                format!("unknown image option: '{n}'")
            }
        };
        let given = args.unwrap_or_default();
        let (name, value, options) = match head_kind {
            Head::Local if args.is_some() => return wrong(span, "#local takes no argument list"),
            Head::Local => return Ok(core(CoreKind::Env(EnvKind::Local, vec![]))),
            Head::Registry(image) => {
                if image == "docker" && given.iter().any(|a| a.keyword.is_none()) {
                    return wrong(span, REMOVED_DOCKER);
                }
                let options = image_options(&["platform"]);
                let options = self.bind_options(scope, &options, &unknown, given)?;
                options.literal(span, "platform")?;
                ("image", image.to_string(), options)
            }
            Head::Recipe(written) => {
                let recipe = tree_path(span, "the recipe path", written)?;
                let options = image_options(IMAGE_OPTIONS);
                let options = self.bind_options(scope, &options, &unknown, given)?;
                let options = self.recipe_options(scope, span, options)?;
                let recipe = recipe_path(self.program, &scope.module, &recipe);
                ("dockerfile", recipe, options)
            }
        };
        let mut args = vec![(name.into(), core(CoreKind::Text(value.into())))];
        args.extend(options.0);
        Ok(core(CoreKind::Env(EnvKind::Docker, args)))
    }

    /// What a recipe is built with (spec 10.2, 10.3).
    fn recipe_options(&self, scope: &Scope, span: &Span, mut options: Options) -> Res<Options> {
        options.literal(span, "platform")?;
        if let Some(context) = options.literal(span, "context")? {
            tree_path(span, "'context'", &context)?;
        }
        if let Some(inputs) = options.get("inputs") {
            let texts: Option<Vec<&Name>> = match &*inputs.kind {
                CoreKind::Array(items) => items.iter().map(Core::as_text).collect(),
                _ => None,
            };
            let Some(texts) = texts else {
                let message = "'inputs' must be a list of string literals without interpolation";
                return wrong(span, message);
            };
            if texts.iter().any(|t| t.is_empty()) {
                return wrong(span, "'inputs' must not hold an empty string");
            }
            for t in texts {
                tree_path(span, "'inputs'", t)?;
            }
        }
        if let Some(args) = options.get("build_args") {
            let literal = match &*args.kind {
                CoreKind::Map(fields) => fields.iter().all(|(_, c)| c.as_text().is_some()),
                _ => false,
            };
            if !literal {
                let message =
                    "'build_args' must be a table of string literals without interpolation";
                return wrong(span, message);
            }
        }
        if let Some(n) = options.literal(span, "build_network")?
            && !matches!(&*n, "none" | "default")
        {
            let message = format!("'build_network' takes \"none\" or \"default\", not '{n}'");
            return wrong(span, message);
        }
        for (name, c) in &mut options.0 {
            if &**name == "context"
                && let Some(t) = c.as_text()
            {
                let path = recipe_path(self.program, &scope.module, t);
                *c = c.with(CoreKind::Text(path.into()));
            }
        }
        Ok(options)
    }

    /// An environment with run options, from `runnable(env, k = v, ...)`
    /// or `#head{k: v, ...}`. It takes an `Environment` only, so options
    /// are given once and never over those of a runnable.
    pub fn runnable(&mut self, scope: &Scope, span: &Span, env: Core, args: &[Arg]) -> Res<Core> {
        let unknown = |n: &str| {
            if matches!(n, "image" | "dockerfile") {
                "a runnable cannot change the image; name it by the head, as #alpine:3.20".into()
            } else if IMAGE_OPTIONS.contains(&n) {
                format!(
                    "'{n}' decides the image, and is given on the head, as #alpine:3.20({n} = ...)"
                )
            } else {
                format!("unknown run option: '{n}'")
            }
        };
        let options = self.bind_options(scope, &run_options(), &unknown, args)?;
        if matches!(&*env.kind, CoreKind::Env(EnvKind::Local, _)) && !options.0.is_empty() {
            return wrong(span, "#local takes no run options");
        }
        check_mount(&options)?;
        check_egress(&options)?;
        let kind = CoreKind::Runnable(env, options.0);
        Ok(Core::new(span.clone(), kind))
    }

    /// Bind named arguments to the options they are for (spec 6.7, 7.5).
    fn bind_options(
        &mut self,
        scope: &Scope,
        options: &[(&'static str, Type)],
        unknown: &dyn Fn(&str) -> String,
        args: &[Arg],
    ) -> Res<Options> {
        let mut bound: Vec<(Name, Core)> = Vec::new();
        for a in args {
            let Some(n) = &a.keyword else {
                return wrong(
                    &a.span,
                    "environment options are named, as memory = \"4g\"; the image is named by the head, as #alpine:3.20",
                );
            };
            if bound.iter().any(|(m, _)| m == n) {
                return wrong(&a.span, format!("duplicate environment option: '{n}'"));
            }
            let Some((_, t)) = options.iter().find(|(o, _)| *o == &**n) else {
                return Err(unknown_option(&a.span, n, unknown(n)));
            };
            bound.push((n.clone(), self.check(scope, &a.value, t)?));
        }
        Ok(Options(bound))
    }
}

/// An option that is none, with those close to it. One that is an option
/// given in the wrong place is explained by the message instead.
fn unknown_option(span: &Span, n: &str, message: String) -> Failure {
    let run = run_options();
    let known: Vec<&str> = IMAGE_OPTIONS
        .iter()
        .copied()
        .chain(run.iter().map(|(n, _)| *n))
        .collect();
    let d = diag(ErrorCode::TypeEnvConstruct, span, message);
    if known.contains(&n) || matches!(n, "image" | "dockerfile") {
        d.into()
    } else {
        d.suggesting(n, known).into()
    }
}

/// What the mount of the base directory is given as a literal is checked
/// here (spec 10.2); anything else, when the command runs.
fn check_mount(options: &Options) -> Res<()> {
    let wrong_at = |c: &Core| {
        let span = c.span.clone();
        move |why: String| -> Failure { diag(ErrorCode::TypeEnvConstruct, &span, why).into() }
    };
    let mount = options.get("base_mount").filter(|c| !c.is_null());
    if let Some(c) = mount
        && let Some(t) = c.as_text()
    {
        check_base_mount(t).map_err(wrong_at(c))?;
    }
    let Some(c) = options.get("base_access") else {
        return Ok(());
    };
    match &*c.kind {
        CoreKind::Text(t) => {
            let mode = Mode::parse(t).map_err(wrong_at(c))?;
            if let Some(mount) = mount
                && mode == Mode::None
            {
                return wrong(
                    &mount.span,
                    "'base_mount' is given with base_access \"none\", which mounts nothing",
                );
            }
        }
        CoreKind::Map(fields) => {
            let literal = |(k, c): &(Name, Core)| Some((k.clone(), c.as_text()?.clone()));
            let fields: Option<Vec<_>> = fields.iter().map(literal).collect();
            if let Some(fields) = fields {
                AccessTable::parse(&fields).map_err(wrong_at(c))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// An entry of egress written as a literal, and egress with network or
/// publish, both written as literals (spec 10.12). A library passes its
/// own parameters on, null when not given, and is held to it when the
/// command runs.
fn check_egress(options: &Options) -> Res<()> {
    let Some(egress) = options.get("egress") else {
        return Ok(());
    };
    let CoreKind::Array(entries) = &*egress.kind else {
        return Ok(());
    };
    for e in entries {
        if let Some(t) = e.as_text()
            && let Err(why) = EgressEntry::parse(t)
        {
            return wrong(&e.span, why);
        }
    }
    let gives = |c: &&Core| match &*c.kind {
        CoreKind::Text(_) => true,
        CoreKind::Array(items) => items.iter().any(|c| !c.is_null()),
        _ => false,
    };
    for name in ["network", "publish"] {
        if let Some(c) = options.get(name).filter(gives) {
            return wrong(
                &c.span,
                format!(
                    "'{name}' is given with egress, which provides the network: a container given egress reaches only what it lists, and publishes no port"
                ),
            );
        }
    }
    Ok(())
}
