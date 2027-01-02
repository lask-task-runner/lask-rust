//! What a program, or one function of it, can reach: the environments it
//! may run in, the commands it runs there, and the variables it reads (spec
//! 10.3, 11.4). Everything that something refers to counts, whether or not
//! it is called.

use std::collections::{BTreeMap, BTreeSet};

use lask_check::core::{Core, CoreKind, CoreStmt, EnvKind, Lambda, VarRef};
use lask_check::elaborate::{CommandEntry, CoreDecl, CoreProgram, StaticParams, recipe_source};
use lask_check::resolve::Key;
use lask_compile::image::HeadImage;
use lask_compile::reach::holds_env;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

/// An environment as `envs list` names it (spec 11.4): its head, in the
/// notation of 6.7, and its kind. The host comes first.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct EnvRef {
    is_container: bool,
    pub head: String,
    /// `local`, `registry` or `recipe`.
    pub kind: &'static str,
}

/// How a listing heads an image, without its platform, and its kind.
pub fn head_and_kind(image: &HeadImage) -> (String, &'static str) {
    match image {
        HeadImage::Local => ("#local".into(), "local"),
        HeadImage::Registry(reference, _) => (format!("#{reference}"), "registry"),
        HeadImage::Recipe(r) => (format!("#{}", recipe_source(&r.dockerfile)), "recipe"),
    }
}

/// The image that an environment expression names.
fn head_of(c: &Core) -> Option<HeadImage> {
    match &*c.kind {
        CoreKind::Env(EnvKind::Local, _) => Some(HeadImage::Local),
        CoreKind::Env(EnvKind::Docker, args) => HeadImage::of(args),
        _ => None,
    }
}

fn is_builtin(c: &Core, name: &str) -> bool {
    matches!(&*c.kind, CoreKind::Var(VarRef::Builtin(n)) if **n == *name)
}

fn references(c: &Core) -> Vec<Key> {
    let of = |c: &&Core| match &*c.kind {
        CoreKind::Var(VarRef::Top(key)) => Some(key.clone()),
        _ => None,
    };
    c.universe().iter().filter_map(of).collect()
}

/// The command words of the entry module, its own and the imported ones.
/// `lask cmd` can run each, whether or not a task does (spec 11.8).
pub fn entry_commands(core: &CoreProgram) -> impl Iterator<Item = (&Name, &CommandEntry)> {
    core.commands
        .get(&core.entry)
        .into_iter()
        .flat_map(|t| t.iter())
}

/// The declarations, and every one that these refer to.
pub fn declarations(core: &CoreProgram, from: impl IntoIterator<Item = Key>) -> Vec<&CoreDecl> {
    let mut seen = BTreeSet::new();
    let mut ahead: Vec<Key> = from.into_iter().collect();
    ahead.reverse();
    let mut out = Vec::new();
    while let Some(key) = ahead.pop() {
        if let Some(decl) = core.decls.get(&key)
            && !seen.contains(&key)
        {
            ahead.extend(references(&decl.core).into_iter().rev());
            out.push(&**decl);
        }
        seen.insert(key);
    }
    out
}

/// Everything that the program can evaluate starts from these.
fn roots(core: &CoreProgram) -> Vec<Key> {
    let commands = entry_commands(core).flat_map(|(_, entry)| references(&entry.env));
    core.roots.iter().cloned().chain(commands).collect()
}

/// The environments that a declaration can run in.
pub fn environments(core: &CoreProgram, key: &Key) -> BTreeSet<EnvRef> {
    let decls = declarations(core, [key.clone()]);
    let nodes = decls.iter().flat_map(|d| d.core.universe());
    nodes
        .filter_map(head_of)
        .map(|image| {
            let (head, kind) = head_and_kind(&image);
            EnvRef {
                is_container: image != HeadImage::Local,
                head,
                kind,
            }
        })
        .collect()
}

/// Whether a declaration can reach `stdin` (spec 9.3), itself or in the
/// environments of the commands it may run.
pub fn reads_stdin(core: &CoreProgram, key: &Key) -> bool {
    let envs: Vec<&Core> = entry_commands(core).map(|(_, entry)| &entry.env).collect();
    let from = envs.iter().flat_map(|e| references(e));
    let decls = declarations(core, [key.clone()].into_iter().chain(from));
    let all = decls.iter().map(|d| &d.core).chain(envs);
    all.flat_map(Core::universe).any(|c| is_builtin(c, "stdin"))
}

/// The variables that a declaration can read (spec 11.10): the names it
/// gives the built-ins that read one, in everything it reaches and in the
/// environments of its commands. None when a name is computed, or one of
/// the built-ins is passed on as a value, since it may then read any.
pub fn variables_read(core: &CoreProgram, key: &Key) -> Option<BTreeSet<String>> {
    fn reader(c: &Core) -> bool {
        ["get_env", "find_env", "get_env_or"]
            .iter()
            .any(|n| is_builtin(c, n))
    }
    fn go(c: &Core, names: &mut BTreeSet<String>) -> bool {
        if reader(c) {
            return false;
        }
        match &*c.kind {
            CoreKind::Call(f, args, keywords) if reader(f) => {
                let Some(name) = args.first().and_then(Core::as_text) else {
                    return false;
                };
                names.insert(name.to_string());
                args.iter()
                    .chain(keywords.iter().map(|(_, e)| e))
                    .all(|e| go(e, names))
            }
            _ => c.children().into_iter().all(|e| go(e, names)),
        }
    }
    let mut names = BTreeSet::new();
    let decls = declarations(core, [key.clone()]);
    let envs = entry_commands(core).map(|(_, entry)| &entry.env);
    let mut all = decls.iter().map(|d| &d.core).chain(envs);
    all.all(|c| go(c, &mut names)).then_some(names)
}

/// Where a head is written.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Requirer {
    pub module: Name,
    /// The declaration, or `command <word>`.
    pub what: String,
    /// The keyword parameter whose default it is in, which requires it
    /// whether or not a caller gives another (spec 10.3).
    pub default: Option<Name>,
}

/// The heads that the program can evaluate, or one declaration reaches,
/// each with where it is written.
pub fn heads(core: &CoreProgram, scope: Option<&Key>) -> BTreeSet<(HeadImage, Requirer)> {
    written(core, scope, &head_of)
}

/// Where an `egress` is given (spec 10.12), which takes a proxy.
pub fn egress_givers(core: &CoreProgram, scope: Option<&Key>) -> BTreeSet<Requirer> {
    let gives = |c: &Core| match &*c.kind {
        CoreKind::Runnable(_, options) => {
            let egress = options.iter().find(|(name, _)| **name == *"egress")?;
            (*egress.1.kind != CoreKind::Null).then_some(())
        }
        _ => None,
    };
    let found = written(core, scope, &gives);
    found.into_iter().map(|((), by)| by).collect()
}

/// What is found in the expressions of a program, with where it is written.
///
/// Dispatch (10.9) copies the environment of a command word into every
/// command that runs it. The copies have the place of the original, and
/// count as the one there, in the command declaration if that is in reach.
fn written<A: Ord + Clone>(
    core: &CoreProgram,
    scope: Option<&Key>,
    find: &dyn Fn(&Core) -> Option<A>,
) -> BTreeSet<(A, Requirer)> {
    let mut found: BTreeMap<(Span, A), Vec<Requirer>> = BTreeMap::new();
    let mut out = BTreeSet::new();
    let mut add = |span: &Span, a: A, by: &Requirer| {
        if span.is_none() {
            out.insert((a, by.clone()));
        } else {
            found.entry((span.clone(), a)).or_default().push(by.clone());
        }
    };
    let decls = match scope {
        Some(key) => declarations(core, [key.clone()]),
        None => declarations(core, roots(core)),
    };
    for decl in decls {
        let by = Requirer {
            module: decl.module.clone(),
            what: decl.name.to_string(),
            default: None,
        };
        written_in(&decl.core, &by, find, &mut add);
    }
    if scope.is_none() {
        for (word, entry) in entry_commands(core) {
            let by = Requirer {
                module: core.entry.clone(),
                what: format!("command {word}"),
                default: None,
            };
            written_in(&entry.env, &by, find, &mut add);
        }
    }
    for ((_, a), by) in found {
        let declared = by.iter().rfind(|r| r.what.starts_with("command "));
        out.extend(declared.or(by.iter().min()).map(|r| (a, r.clone())));
    }
    out
}

fn written_in<A>(
    c: &Core,
    by: &Requirer,
    find: &dyn Fn(&Core) -> Option<A>,
    add: &mut dyn FnMut(&Span, A, &Requirer),
) {
    if let Some(a) = find(c) {
        add(&c.span, a, by);
    }
    if let CoreKind::Lambda(lambda) = &*c.kind {
        for (name, default) in &lambda.keywords {
            let by = Requirer {
                default: Some(name.clone()),
                ..by.clone()
            };
            if let Some(default) = default {
                written_in(default, &by, find, add);
            }
        }
        return written_in(&lambda.body, by, find, add);
    }
    for child in c.children() {
        written_in(child, by, find, add);
    }
}

// Commands ------------------------------------------------------------------

/// A command that the program can run (spec 11.4).
pub struct CommandSite<'c> {
    pub decl: &'c CoreDecl,
    /// Of the whole expression.
    pub span: &'c Span,
    /// The environment, written there or copied by dispatch.
    pub env: &'c Core,
    /// What the environment may be.
    pub reach: Reach,
}

/// What an expression may be, as far as environments go.
#[derive(Clone, Debug, Default)]
pub struct Reach {
    pub heads: BTreeSet<HeadImage>,
    /// A caller may supply it.
    pub dynamic: bool,
}

impl Reach {
    fn given(ty: &Type) -> Reach {
        Reach {
            heads: BTreeSet::new(),
            dynamic: holds_env(ty),
        }
    }

    fn join(&mut self, other: Reach) {
        self.heads.extend(other.heads);
        self.dynamic |= other.dynamic;
    }
}

type Locals = BTreeMap<Name, Reach>;

/// The commands of what [`heads`] looks through.
pub fn commands<'c>(core: &'c CoreProgram, scope: Option<&Key>) -> Vec<CommandSite<'c>> {
    let decls = match scope {
        Some(key) => declarations(core, [key.clone()]),
        None => declarations(core, core.roots.iter().cloned()),
    };
    let mut walk = Walk {
        core,
        sites: vec![],
    };
    for decl in decls {
        match &*decl.core.kind {
            CoreKind::Lambda(lambda) => {
                walk.lambda(decl, decl.params.as_ref(), &Locals::new(), lambda);
            }
            _ => walk.expr(decl, &Locals::new(), &decl.core),
        }
    }
    walk.sites
}

struct Walk<'c> {
    core: &'c CoreProgram,
    sites: Vec<CommandSite<'c>>,
}

impl<'c> Walk<'c> {
    fn expr(&mut self, decl: &'c CoreDecl, locals: &Locals, c: &'c Core) {
        match &*c.kind {
            CoreKind::Call(f, args, _) if is_builtin(f, "run") && !args.is_empty() => {
                self.sites.push(CommandSite {
                    decl,
                    span: &c.span,
                    env: &args[0],
                    reach: self.reach(&BTreeSet::new(), locals, &args[0]),
                });
            }
            // The session that a body is given runs in the environment it
            // was opened on (spec 15.5).
            CoreKind::Call(f, args, _) if is_builtin(f, "with_container") => {
                if let [env, body] = &args[..]
                    && let CoreKind::Lambda(lambda) = &*body.kind
                    && let Some(session) = lambda.positional.first()
                {
                    self.expr(decl, locals, env);
                    let mut inner = locals.clone();
                    let reach = self.reach(&BTreeSet::new(), locals, env);
                    inner.insert(session.clone(), reach);
                    return self.expr(decl, &inner, &lambda.body);
                }
            }
            CoreKind::Lambda(lambda) => return self.lambda(decl, None, locals, lambda),
            CoreKind::Do(stmts) => {
                let mut locals = locals.clone();
                for stmt in stmts {
                    self.expr(decl, &locals, stmt.expr());
                    if let CoreStmt::Bind(name, e) = stmt {
                        let reach = self.reach(&BTreeSet::new(), &locals, e);
                        locals.insert(name.clone(), reach);
                    }
                }
                return;
            }
            _ => {}
        }
        for child in c.children() {
            self.expr(decl, locals, child);
        }
    }

    fn lambda(
        &mut self,
        decl: &'c CoreDecl,
        params: Option<&StaticParams>,
        locals: &Locals,
        lambda: &'c Lambda,
    ) {
        for (_, default) in &lambda.keywords {
            if let Some(default) = default {
                self.expr(decl, locals, default);
            }
        }
        let inner = self.with_params(params, locals, lambda);
        self.expr(decl, &inner, &lambda.body);
    }

    /// The names in the body of a function. A caller, which is not followed,
    /// supplies a parameter that can hold an environment; its default is
    /// followed. A keyword parameter of a function that is not a declaration
    /// has no type here, and counts as one of these when its default names
    /// an environment.
    fn with_params(
        &self,
        params: Option<&StaticParams>,
        locals: &Locals,
        lambda: &Lambda,
    ) -> Locals {
        let mut inner = locals.clone();
        match (params, &lambda.ty) {
            (Some(params), _) => {
                let fixed = params.positional.iter().chain(&params.variadic);
                inner.extend(fixed.map(|(n, t)| (n.clone(), Reach::given(t))));
            }
            (None, Type::Fun(types, _)) => {
                let fixed = lambda.positional.iter().zip(types.iter());
                inner.extend(fixed.map(|(n, t)| (n.clone(), Reach::given(t))));
            }
            _ => {}
        }
        for (name, default) in &lambda.keywords {
            let heads = default
                .as_ref()
                .map(|d| self.reach(&BTreeSet::new(), locals, d).heads);
            let heads = heads.unwrap_or_default();
            let ty = params.and_then(|p| p.keywords.iter().find(|(n, _)| n == name));
            let dynamic = ty.map_or(!heads.is_empty(), |(_, t)| holds_env(t));
            inner.insert(name.clone(), Reach { heads, dynamic });
        }
        inner
    }

    /// What an expression may be. `seen` are the declarations it is being
    /// followed through.
    fn reach(&self, seen: &BTreeSet<&Key>, locals: &Locals, c: &Core) -> Reach {
        let all = |parts: Vec<&Core>| {
            let mut out = Reach::default();
            for part in parts {
                out.join(self.reach(seen, locals, part));
            }
            out
        };
        match &*c.kind {
            CoreKind::Env(..) => Reach {
                heads: head_of(c).into_iter().collect(),
                dynamic: false,
            },
            CoreKind::Var(VarRef::Local(name)) => locals.get(name).cloned().unwrap_or_default(),
            // A value is what its expression is; a function named as a value
            // may give anything that it reaches.
            CoreKind::Var(VarRef::Top(key)) => match self.core.decls.get_key_value(key) {
                Some((key, decl)) if !seen.contains(key) && !is_lambda(&decl.core) => {
                    self.reach(&with(seen, key), &Locals::new(), &decl.core)
                }
                _ => Reach {
                    heads: heads(self.core, Some(key))
                        .into_iter()
                        .map(|(h, _)| h)
                        .collect(),
                    dynamic: false,
                },
            },
            CoreKind::Call(f, args, keywords) => {
                let given = args.iter().chain(keywords.iter().map(|(_, e)| e)).collect();
                if let CoreKind::Var(VarRef::Top(key)) = &*f.kind
                    && let Some((key, decl)) = self.core.decls.get_key_value(key)
                    && let CoreKind::Lambda(lambda) = &*decl.core.kind
                    && !seen.contains(key)
                {
                    let mut out = all(given);
                    let inner = with(seen, key);
                    for (name, default) in &lambda.keywords {
                        if let Some(default) = default
                            && !keywords.iter().any(|(n, _)| n == name)
                        {
                            out.join(self.reach(&inner, &Locals::new(), default));
                        }
                    }
                    out.join(self.reach(&inner, &Locals::new(), &lambda.body));
                    return out;
                }
                all(c.children())
            }
            CoreKind::Index(_, of, key) => match (self.entries(of), key.as_text()) {
                (Some(entries), Some(key)) => match entries.iter().find(|(k, _)| *k == *key) {
                    Some((_, entry)) => self.reach(seen, locals, entry),
                    None => all(c.children()),
                },
                _ => all(c.children()),
            },
            CoreKind::Dot(of, name) => {
                match self
                    .entries(of)
                    .and_then(|es| es.iter().find(|(k, _)| k == name))
                {
                    Some((_, entry)) => self.reach(seen, locals, entry),
                    None => all(c.children()),
                }
            }
            CoreKind::Do(stmts) => {
                let mut locals = locals.clone();
                let mut out = Reach::default();
                for stmt in stmts {
                    let reach = self.reach(seen, &locals, stmt.expr());
                    if let CoreStmt::Bind(name, _) = stmt {
                        locals.insert(name.clone(), reach.clone());
                    }
                    out.join(reach);
                }
                out
            }
            _ => all(c.children()),
        }
    }

    /// The entries of a top-level map or record, of which one that is named
    /// by a literal is only itself.
    fn entries(&self, c: &Core) -> Option<&'c [(Name, Core)]> {
        let CoreKind::Var(VarRef::Top(key)) = &*c.kind else {
            return None;
        };
        match &*self.core.decls.get(key)?.core.kind {
            CoreKind::Map(entries) | CoreKind::Record(entries) => Some(entries),
            _ => None,
        }
    }
}

fn is_lambda(c: &Core) -> bool {
    matches!(&*c.kind, CoreKind::Lambda(_))
}

fn with<'k>(seen: &BTreeSet<&'k Key>, key: &'k Key) -> BTreeSet<&'k Key> {
    let mut seen = seen.clone();
    seen.insert(key);
    seen
}
