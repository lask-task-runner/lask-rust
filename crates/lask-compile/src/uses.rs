//! The uses of environments that a program reaches (spec 10.11, 11.4).
//!
//! A use is a command, a filesystem function or a `with_container`. Its
//! environment is read from its expression, and so are the run options
//! that decide what it reaches, where they are static. A call of a
//! top-level function is walked again with what the call gives its
//! parameters, so that an environment a caller passes is resolved at that
//! caller. What a declaration walked on its own leaves to its parameters
//! is *parametric*, and is checked at each call that resolves it.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use lask_check::access::*;
use lask_check::core::{Core, CoreKind, CoreStmt, Lambda, VarRef};
use lask_check::elaborate::{CoreDecl, CoreProgram, is_template};
use lask_check::resolve::Key;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

use crate::facts::*;
use crate::image::HeadImage;
use crate::reach::{ACCESS_OPTIONS, At, Reader, holds_env, widened};
use crate::within::{Constraints, Covering};

/// The built-in functions that use the files of an environment, their
/// last argument.
const FILE_FUNCTIONS: [&str; 7] = [
    "read_file",
    "write_file",
    "file_exists",
    "remove_file",
    "make_dir",
    "list_dir",
    "glob",
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UseKind {
    Command,
    /// A filesystem function, and the path when it is a literal.
    File(Name, Option<Name>),
    Session,
    /// A top-level function named other than by a call, through which the
    /// uses it leaves to its parameters are not followed.
    Escape(Key),
    /// A built-in function that uses an environment, named other than by a
    /// call: what it is called with is not followed.
    Named(Name),
}

/// One use of an environment.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UseSite {
    /// The declaration it is written in, and where.
    pub decl: Key,
    pub span: Span,
    pub kind: UseKind,
    /// What it may run in.
    pub targets: Arc<BTreeSet<Target>>,
    /// An environment that the program does not show may be it.
    pub dynamic: bool,
    /// One that a parameter of the declaration walked on its own gives
    /// may be.
    pub param: bool,
    /// The constraints covering the declarations it is reached through.
    pub under: Vec<Arc<Covering>>,
    /// Those declarations, outermost first.
    pub path: Vec<Name>,
    /// The declaration that the walk which found it started from.
    pub root: Key,
    /// The calls it is reached through, outermost first, each in the
    /// declaration it is written in.
    pub calls: Vec<(Key, Span)>,
    /// The secrets that its command string or its arguments carry. Those
    /// of its run options are its targets'.
    pub flows: BTreeMap<Channel, Flow>,
}

impl UseSite {
    /// The secrets it is given, by channel: those of the run options of
    /// each environment it may run in, with the call that resolved that
    /// environment, and those of its command string or arguments.
    pub fn channel_flows(&self) -> impl Iterator<Item = (&Channel, &Flow, Option<&Via>)> {
        let options = self.targets.iter().flat_map(|t| {
            let flows = t.secrets.iter();
            flows.map(|(channel, flow)| (channel, flow, t.via.as_ref()))
        });
        options.chain(
            self.flows
                .iter()
                .map(|(channel, flow)| (channel, flow, None)),
        )
    }

    /// Whether what it reaches, or the secrets it is given, wait on the
    /// parameters of the declaration walked on its own.
    pub fn is_parametric(&self) -> bool {
        self.param
            || self.targets.iter().any(Target::is_parametric)
            || self.channel_flows().any(|(_, flow, _)| flow.param)
    }
}

impl Target {
    /// Whether what it reaches waits on a parameter of the declaration
    /// walked on its own.
    pub fn is_parametric(&self) -> bool {
        let given = |k: &&str| self.options.get(*k) == Some(&OptionValue::FromParam);
        ACCESS_OPTIONS.iter().any(given)
    }

    /// What a use in it reaches. A component whose option is computed is
    /// not known.
    pub fn access(&self) -> AccessSet {
        if self.head == HeadImage::Local {
            return AccessSet::Host("#local reaches the whole host".into());
        }
        let volumes = self.option("volumes", vec![], |v| {
            Some(
                v.texts()?
                    .into_iter()
                    .filter_map(|t| Volume::parse(t))
                    .collect(),
            )
        });
        let volume_of_host = volumes
            .iter()
            .flatten()
            .find(|v| v.source.is_host_equivalent());
        if let Some(Volume { source, .. }) = volume_of_host {
            return AccessSet::Host(format!("the volume \"{source}\" gives what the host has"));
        }
        // An egress leaves the network to what it lists (spec 10.12).
        let egress = self.option("egress", None, |v| match v {
            Static::Array(items) => {
                let entry = |item: &Static| match item {
                    Static::Text(t) => EgressEntry::parse(t).ok(),
                    _ => None,
                };
                let listed = items.iter().filter(|item| **item != Static::Null);
                Some(Some(listed.map(entry).collect::<Option<Vec<_>>>()?))
            }
            _ => None,
        });
        let network = match egress {
            None => None,
            Some(Some(entries)) => Some(NetReach::Egress(entries)),
            Some(None) => {
                let default = NetReach::Class(NetClass::Default, None);
                self.option("network", default, |v| match v {
                    Static::Text(t) => {
                        Some(NetReach::Class(NetClass::of(Some(t)), Some(t.to_string())))
                    }
                    _ => None,
                })
            }
        };
        AccessSet::Container {
            files: self.option("base_access", AccessTable::scalar(Mode::Rw), |v| match v {
                Static::Text(mode) => Mode::parse(mode).ok().map(AccessTable::scalar),
                Static::Map(entries) => {
                    let entry = |(k, v): &(Name, Static)| match v {
                        Static::Text(t) => Some((k.clone(), t.clone())),
                        _ => None,
                    };
                    let table: Vec<(Name, Name)> = entries.iter().filter_map(entry).collect();
                    AccessTable::parse(&table).ok()
                }
                _ => None,
            }),
            volumes,
            network,
            published: self.option("publish", vec![], |v| {
                Some(
                    v.texts()?
                        .into_iter()
                        .map(|t| Published::parse(t))
                        .collect(),
                )
            }),
        }
    }

    /// A component as its option gives it. An option that is `null` is not
    /// given.
    fn option<T>(
        &self,
        name: &str,
        default: T,
        read: impl FnOnce(&Static) -> Option<T>,
    ) -> Option<T> {
        match self.options.get(name) {
            None | Some(OptionValue::Known(Static::Null)) => Some(default),
            Some(OptionValue::Known(v)) => read(v),
            Some(OptionValue::Computed | OptionValue::FromParam) => None,
        }
    }
}

/// What a walk found, with what it was given: the declaration, what its
/// parameters are bound to, or nothing when it is walked on its own, and
/// the keyword parameters left at their defaults, which it evaluates.
type WalkKey<'a> = (Key, Option<Binds<'a>>, BTreeSet<Name>);

/// A declaration being walked, and what its parameters are bound to.
struct Walking<'a> {
    key: WalkKey<'a>,
    binds: Binds<'a>,
}

/// Finds the uses of environments.
pub struct Walker<'a> {
    reader: &'a Reader,
    constraints: &'a Constraints,
    /// The uses of the declarations walked.
    memo: BTreeMap<WalkKey<'a>, Rc<Vec<UseSite>>>,
    /// The order they were remembered in.
    remembered: Vec<WalkKey<'a>>,
    /// Those found so far of the declarations that a call may come back
    /// to.
    found: BTreeMap<WalkKey<'a>, Rc<Vec<UseSite>>>,
    /// The declarations that a call has come back to.
    read: BTreeSet<WalkKey<'a>>,
    /// Those being walked, the innermost last.
    guard: Vec<Walking<'a>>,
}

/// Where a walk is: the declarations it has entered since the one that is
/// remembered, outermost first, and what the locals are bound to.
#[derive(Clone)]
struct Place<'a> {
    scope: Rc<Vec<Key>>,
    at: At<'a>,
}

impl<'a> Place<'a> {
    fn bound(&self, name: &Name, value: Facts<'a>) -> Place<'a> {
        Place {
            scope: self.scope.clone(),
            at: self.at.bound(name, value),
        }
    }
}

fn keywords_of(decl: &CoreDecl) -> BTreeSet<Name> {
    match &*decl.core.kind {
        CoreKind::Lambda(l) => l.keywords.iter().map(|(k, _)| k.clone()).collect(),
        _ => BTreeSet::new(),
    }
}

impl<'a> Walker<'a> {
    pub fn new(reader: &'a Reader, constraints: &'a Constraints) -> Walker<'a> {
        Walker {
            reader,
            constraints,
            memo: BTreeMap::new(),
            remembered: Vec::new(),
            found: BTreeMap::new(),
            read: BTreeSet::new(),
            guard: Vec::new(),
        }
    }

    /// Every use that the declarations reach, each walked on its own, in
    /// order.
    pub fn uses(&mut self, roots: impl IntoIterator<Item = &'a Key>) -> Vec<UseSite> {
        let mut uses = BTreeSet::new();
        for key in roots {
            // A declaration with a class bound runs only as specialized
            // (spec 4.6), and each specialization is walked as any other.
            if let Some(decl) = self.reader.decls().get(key)
                && !is_template(decl)
            {
                let walked = self.decl(&[], None, key, decl, None, keywords_of(decl));
                uses.extend(walked);
            }
        }
        uses.into_iter().collect()
    }

    /// The uses that an invocation of a function by the command line
    /// resolves: with the values it gives, and the defaults of the keyword
    /// parameters it does not.
    pub fn invocation(&mut self, key: &'a Key, given: &[(Name, Static)]) -> Vec<UseSite> {
        let Some((decl, lambda)) = self.reader.function(key) else {
            return vec![];
        };
        let binds = self.reader.invocation_binds(key, lambda, given);
        let mut omitted = keywords_of(decl);
        omitted.retain(|k| !given.iter().any(|(n, _)| n == k));
        self.decl(&[], None, key, decl, Some(binds), omitted)
    }

    /// A declaration, walked with what a call binds its parameters to, or
    /// on its own. Walks are remembered by what they were given, except a
    /// function value, which is not compared by what it closes over. What
    /// is remembered is what the declaration reaches from itself, and the
    /// declarations it is reached through, `outer`, are added to each use
    /// as it is returned.
    ///
    /// A call that comes back to a declaration being walked may bind its
    /// parameters to something else, so it is walked again with what
    /// either call binds them to, until a call adds nothing. That call
    /// reaches what the declaration has been found to reach, and the walk
    /// is repeated while that grows.
    ///
    /// `key` is what the declaration is found by, which tells the
    /// specializations of one with a class bound apart (spec 4.6): they
    /// share the name the source gives it, which a use is reported by.
    fn decl(
        &mut self,
        outer: &[Key],
        at: Option<(Key, Span)>,
        key: &Key,
        decl: &'a CoreDecl,
        given: Option<Binds<'a>>,
        omitted: BTreeSet<Name>,
    ) -> Vec<UseSite> {
        // Values widen in a few steps, so this is not reached. Were it,
        // the uses would be left unresolved and not unseen.
        const MAX_RETURNS: usize = 32;
        let binds = match &*decl.core.kind {
            CoreKind::Lambda(lambda) => match &given {
                Some(given) => given.clone(),
                None => self.root_binds(decl, lambda),
            },
            _ => Binds::default(),
        };
        let earlier = self.guard.iter().filter(|w| w.key.0 == *key).count();
        let last = self.guard.iter().rev().find(|w| w.key.0 == *key);
        let found = match last {
            None => self.enter((key.clone(), given, omitted), binds, decl),
            Some(last) => {
                let binds = widened(&last.binds, &binds);
                let omitted: BTreeSet<Name> = last.key.2.union(&omitted).cloned().collect();
                if binds == last.binds && omitted == last.key.2 {
                    let back_to = last.key.clone();
                    let found = self.found.get(&back_to).cloned().unwrap_or_default();
                    self.read.insert(back_to);
                    found
                } else if earlier >= MAX_RETURNS {
                    Rc::new(vec![self.unfollowed(decl)])
                } else {
                    self.enter((key.clone(), Some(binds.clone()), omitted), binds, decl)
                }
            }
        };
        let lifted = found.iter().cloned().map(|mut site| {
            site.calls.splice(0..0, at.clone());
            if let Some(root) = outer.first() {
                for key in outer.iter().rev() {
                    cover(&mut site.under, self.constraints, key);
                }
                site.path.splice(0..0, outer.iter().map(|(_, n)| n.clone()));
                site.root = root.clone();
            }
            site
        });
        lifted.collect()
    }

    fn unfollowed(&self, decl: &CoreDecl) -> UseSite {
        let key = (decl.module.clone(), decl.name.clone());
        UseSite {
            span: decl.core.span.clone(),
            kind: UseKind::Command,
            targets: Arc::default(),
            dynamic: true,
            param: false,
            under: self.constraints.covering(&key),
            path: vec![],
            root: key.clone(),
            calls: vec![],
            flows: BTreeMap::new(),
            decl: key,
        }
    }

    fn enter(
        &mut self,
        walk: WalkKey<'a>,
        binds: Binds<'a>,
        decl: &'a CoreDecl,
    ) -> Rc<Vec<UseSite>> {
        let given = walk.1.iter().flat_map(|binds| binds.values());
        let is_remembered = given.into_iter().all(|v| v.functions().is_empty());
        if is_remembered && let Some(found) = self.memo.get(&walk) {
            return found.clone();
        }
        let mut found = Rc::new(Vec::new());
        loop {
            // What is remembered while the uses found so far are short of
            // all of them is dropped with them.
            let before = self.remembered.len();
            self.found.insert(walk.clone(), found.clone());
            self.read.remove(&walk);
            let new = self.body(&walk, binds.clone(), decl);
            let came_back = self.read.remove(&walk);
            let merged = if came_back {
                let key = (decl.module.clone(), decl.name.clone());
                settled(&key, found.iter().cloned().chain(new).collect())
            } else {
                new
            };
            if came_back && merged.len() > found.len() {
                for walk in self.remembered.drain(before..) {
                    self.memo.remove(&walk);
                }
                found = Rc::new(merged);
                continue;
            }
            self.found.remove(&walk);
            let merged = Rc::new(merged);
            if is_remembered {
                self.remembered.push(walk.clone());
                self.memo.insert(walk, merged.clone());
            }
            return merged;
        }
    }

    fn body(&mut self, walk: &WalkKey<'a>, binds: Binds<'a>, decl: &'a CoreDecl) -> Vec<UseSite> {
        let here = (decl.module.clone(), decl.name.clone());
        let mut place = Place {
            scope: Rc::new(vec![here.clone()]),
            at: At::new(here, binds.clone()),
        };
        self.guard.push(Walking {
            key: walk.clone(),
            binds,
        });
        let mut uses = Vec::new();
        match &*decl.core.kind {
            CoreKind::Lambda(lambda) => {
                for (k, default) in &lambda.keywords {
                    if let Some(default) = default
                        && walk.2.contains(k)
                    {
                        self.expr(&place, default, &mut uses);
                    }
                }
                self.expr(&place, &lambda.body, &mut uses);
            }
            _ => {
                place.at.binds = Binds::default();
                self.expr(&place, &decl.core, &mut uses);
            }
        }
        self.guard.pop();
        uses
    }

    /// What a declaration walked on its own binds its parameters to: a
    /// parameter, which each call resolves, except a keyword parameter of
    /// a type the command line cannot give, which an invocation leaves at
    /// its default (spec 11.2).
    fn root_binds(&self, decl: &'a CoreDecl, lambda: &'a Lambda) -> Binds<'a> {
        let key = (decl.module.clone(), decl.name.clone());
        let at = At::new(key, Binds::default());
        let given = lambda.positional.iter().chain(&lambda.variadic);
        let mut binds: BTreeMap<Name, Facts> = given.map(|n| (n.clone(), Facts::param())).collect();
        let types = decl.params.as_ref().map_or(&[][..], |p| &p.keywords);
        for (k, default) in &lambda.keywords {
            let holds_env = types.iter().any(|(n, t)| n == k && holds_env(t));
            let value = match default {
                Some(default) if holds_env => self.reader.reach(&at, default),
                _ => Facts::param(),
            };
            binds.insert(k.clone(), value);
        }
        Rc::new(binds)
    }

    /// Add the uses that an expression reaches.
    fn expr(&mut self, place: &Place<'a>, c: &'a Core, uses: &mut Vec<UseSite>) {
        lask_eval::deep(|| match &*c.kind {
            CoreKind::Call(f, pos, kws) => self.call(place, c, f, pos, kws, uses),
            // A value binding is walked on its own. So is a function named
            // other than by a call, which is marked, since what it leaves
            // to its parameters is not followed from here.
            CoreKind::Var(VarRef::Top(key)) => {
                let Some(callee) = self.reader.decls().get(key) else {
                    return;
                };
                if matches!(&*callee.core.kind, CoreKind::Lambda(_)) {
                    let escape = UseKind::Escape(key.clone());
                    uses.push(self.site(place, c, escape, None, BTreeMap::new()));
                }
                let at = Some((place.at.here.clone(), c.span.clone()));
                let omitted = keywords_of(callee);
                uses.extend(self.decl(&place.scope, at, key, callee, None, omitted));
            }
            // A built-in function that uses an environment, named other
            // than by a call: bound, stored, or given to a function.
            CoreKind::Var(VarRef::Builtin(n))
                if matches!(&**n, "run" | "with_container") || FILE_FUNCTIONS.contains(&&**n) =>
            {
                let kind = UseKind::Named(n.clone());
                let unknown = Facts::dynamic();
                uses.push(self.site(place, c, kind, Some(&unknown), BTreeMap::new()));
            }
            CoreKind::Lambda(lambda) => self.lambda(place, lambda, None, uses),
            CoreKind::Do(stmts) => {
                let mut place = place.clone();
                for stmt in stmts {
                    self.expr(&place, stmt.expr(), uses);
                    if let CoreStmt::Bind(x, e) = stmt {
                        let value = self.reader.bound_value(&place.at, x, e);
                        place = place.bound(x, value);
                    }
                }
            }
            _ => self.all(place, c.children(), uses),
        })
    }

    fn all(
        &mut self,
        place: &Place<'a>,
        exprs: impl IntoIterator<Item = &'a Core>,
        uses: &mut Vec<UseSite>,
    ) {
        for e in exprs {
            self.expr(place, e, uses);
        }
    }

    fn call(
        &mut self,
        place: &Place<'a>,
        c: &'a Core,
        f: &'a Core,
        pos: &'a [Core],
        kws: &'a [(Name, Core)],
        uses: &mut Vec<UseSite>,
    ) {
        let reader = self.reader;
        let arguments = || pos.iter().chain(kws.iter().map(|(_, e)| e));
        let is_lambda = |e: &&Core| matches!(&*e.kind, CoreKind::Lambda(_));
        match &*f.kind {
            CoreKind::Var(VarRef::Builtin(name)) => match (&**name, pos) {
                ("run", [env, rest @ ..]) => {
                    let given = rest.iter().chain(kws.iter().map(|(_, e)| e));
                    let flows = self.carried(place, Channel::Command, given);
                    let env = reader.reach(&place.at, env);
                    uses.push(self.site(place, c, UseKind::Command, Some(&env), flows));
                    self.all(place, arguments(), uses);
                    return;
                }
                (function, [given @ .., env])
                    if kws.is_empty() && FILE_FUNCTIONS.contains(&function) =>
                {
                    let flows = self.carried(place, Channel::File, given);
                    let kind = UseKind::File(name.clone(), pos[0].as_text().cloned());
                    let env = reader.reach(&place.at, env);
                    uses.push(self.site(place, c, kind, Some(&env), flows));
                    self.all(place, pos, uses);
                    return;
                }
                ("with_container", [env, body]) if kws.is_empty() => {
                    if self.session(place, c, env, body, uses) {
                        return;
                    }
                }
                _ => {}
            },
            // A call of a top-level function: its body, with what this
            // call gives its parameters. A function given as an argument
            // is bound, and not named as a value.
            CoreKind::Var(VarRef::Top(key)) => {
                if let Some((_, lambda)) = reader.function(key) {
                    let names_function = |e: &&Core| match &*e.kind {
                        CoreKind::Var(VarRef::Top(key)) => reader.function(key).is_some(),
                        _ => false,
                    };
                    self.all(place, arguments().filter(|e| !names_function(e)), uses);
                    let given = reader.call_binds(&place.at, &c.span, lambda, pos, kws);
                    self.callee(place, c, key, given, kws, uses);
                    return;
                }
            }
            // A call of a function that a parameter or a binding holds:
            // the body of each that it may be, with what this call gives
            // it.
            CoreKind::Var(VarRef::Local(f)) => {
                if let Some(held) = place.at.binds.get(f).cloned()
                    && !held.functions().is_empty()
                {
                    self.all(place, arguments(), uses);
                    for function in held.functions() {
                        self.held(place, c, function, pos, kws, uses);
                    }
                    return;
                }
            }
            _ => {}
        }
        // A lambda given to a built-in function is called with what the
        // other arguments carry.
        if let CoreKind::Var(VarRef::Builtin(_)) = &*f.kind
            && arguments().any(|e| is_lambda(&e))
        {
            let others = arguments().filter(|e| !is_lambda(e));
            let others: Vec<Facts<'a>> = others.map(|e| reader.reach(&place.at, e)).collect();
            let others = Facts::from(Parts::union(others));
            for e in arguments() {
                match &*e.kind {
                    CoreKind::Lambda(lambda) => self.lambda(place, lambda, Some(&others), uses),
                    _ => self.expr(place, e, uses),
                }
            }
            return;
        }
        self.all(place, c.children(), uses);
    }

    /// The session that the body of a `with_container` is given runs in
    /// the environment the call opens it on (spec 15.5), and so does the
    /// first parameter of a top-level function given by name.
    fn session(
        &mut self,
        place: &Place<'a>,
        c: &'a Core,
        env: &'a Core,
        body: &'a Core,
        uses: &mut Vec<UseSite>,
    ) -> bool {
        let value = self.reader.reach(&place.at, env);
        match &*body.kind {
            CoreKind::Lambda(lambda) if !lambda.positional.is_empty() => {
                uses.push(self.site(place, c, UseKind::Session, Some(&value), BTreeMap::new()));
                self.expr(place, env, uses);
                let inside = place.bound(&lambda.positional[0], value);
                self.expr(&inside, &lambda.body, uses);
                true
            }
            CoreKind::Var(VarRef::Top(key)) => {
                let Some((_, lambda)) = self.reader.function(key) else {
                    return false;
                };
                let Some(session) = lambda.positional.first() else {
                    return false;
                };
                uses.push(self.site(place, c, UseKind::Session, Some(&value), BTreeMap::new()));
                self.expr(place, env, uses);
                let given = lambda.positional.iter().map(|x| {
                    let value = if x == session {
                        value.clone()
                    } else {
                        Facts::unknown()
                    };
                    (x.clone(), value)
                });
                self.callee(place, c, key, Rc::new(given.collect()), &[], uses);
                true
            }
            _ => false,
        }
    }

    fn callee(
        &mut self,
        place: &Place<'a>,
        c: &Core,
        key: &'a Key,
        given: Binds<'a>,
        kws: &[(Name, Core)],
        uses: &mut Vec<UseSite>,
    ) {
        let Some((callee, _)) = self.reader.function(key) else {
            return;
        };
        let mut omitted = keywords_of(callee);
        omitted.retain(|k| !kws.iter().any(|(n, _)| n == k));
        let at = Some((place.at.here.clone(), c.span.clone()));
        uses.extend(self.decl(&place.scope, at, key, callee, Some(given), omitted));
    }

    fn held(
        &mut self,
        place: &Place<'a>,
        c: &'a Core,
        function: &Function<'a>,
        pos: &'a [Core],
        kws: &'a [(Name, Core)],
        uses: &mut Vec<UseSite>,
    ) {
        let binds = |lambda| self.reader.call_binds(&place.at, &c.span, lambda, pos, kws);
        match function {
            Function::Top(key) => {
                // The key of the program, which outlives the walk.
                let known = self.reader.decls().get_key_value(key);
                if let (Some((key, _)), Some((_, lambda))) = (known, self.reader.function(key)) {
                    let given = binds(lambda);
                    self.callee(place, c, key, given, kws, uses);
                }
            }
            Function::Lambda(lambda, closure, origin) => {
                let given = binds(lambda);
                let mut inside = (**closure).clone();
                inside.extend(given.iter().map(|(k, v)| (k.clone(), v.clone())));
                let mut scope = place.scope.clone();
                if !scope.contains(origin) {
                    Rc::make_mut(&mut scope).push(origin.clone());
                }
                let inside = Place {
                    scope,
                    at: At::new(origin.clone(), Rc::new(inside)),
                };
                self.expr(&inside, &lambda.body, uses);
            }
        }
    }

    /// The body of a lambda, its parameters carrying what `given` does.
    fn lambda(
        &mut self,
        place: &Place<'a>,
        lambda: &'a Lambda,
        given: Option<&Facts<'a>>,
        uses: &mut Vec<UseSite>,
    ) {
        for (_, default) in &lambda.keywords {
            self.all(place, default, uses);
        }
        let types = match &lambda.ty {
            Type::Fun(params, _) => Some(params),
            _ => None,
        };
        let mut inside = place.at.clone();
        for (i, x) in lambda.positional.iter().enumerate() {
            let value = match types {
                Some(types) => match types.get(i) {
                    Some(t) if holds_env(t) => Facts::dynamic(),
                    Some(_) => Facts::unknown(),
                    None => continue,
                },
                None => Facts::unknown(),
            };
            let value = match given.cloned() {
                Some(given) => value.with_flow(move || given.flow().clone()),
                None => value,
            };
            inside = inside.bound(x, value);
        }
        let inside = Place {
            scope: place.scope.clone(),
            at: inside,
        };
        self.expr(&inside, &lambda.body, uses);
    }

    /// What the expressions that a use is given carry, by the channel they
    /// give it by.
    fn carried(
        &self,
        place: &Place<'a>,
        channel: Channel,
        given: impl IntoIterator<Item = &'a Core>,
    ) -> BTreeMap<Channel, Flow> {
        let given = given.into_iter().map(|e| self.reader.reach(&place.at, e));
        let flow = given.fold(Flow::default(), |flow, v| flow.join(v.flow()));
        let carries = flow.carries();
        carries.then_some((channel, flow)).into_iter().collect()
    }

    fn site(
        &self,
        place: &Place<'a>,
        c: &Core,
        kind: UseKind,
        env: Option<&Facts<'a>>,
        flows: BTreeMap<Channel, Flow>,
    ) -> UseSite {
        let nothing = Envs::default();
        let envs = env.map_or(&nothing, |v| v.envs());
        let mut under = Vec::new();
        cover(&mut under, self.constraints, &place.at.here);
        for key in place.scope.iter().rev() {
            cover(&mut under, self.constraints, key);
        }
        UseSite {
            decl: place.at.here.clone(),
            span: c.span.clone(),
            kind,
            targets: Arc::new(envs.targets.clone()),
            dynamic: envs.dynamic,
            param: envs.param,
            under,
            path: place.scope.iter().map(|(_, n)| n.clone()).collect(),
            root: place.scope[0].clone(),
            calls: vec![],
            flows,
        }
    }
}

/// Add the constraints that cover a declaration, each once.
fn cover(under: &mut Vec<Arc<Covering>>, constraints: &Constraints, key: &Key) {
    for covering in constraints.covering(key) {
        if !under.contains(&covering) {
            under.push(covering);
        }
    }
}

/// The uses of a declaration that calls itself, directly or not. One
/// reached only by going round again is the same use, and is kept only
/// when nothing shorter reaches it.
fn settled(key: &Key, uses: Vec<UseSite>) -> Vec<UseSite> {
    type Bare = (UseSite, BTreeSet<Arc<Covering>>);
    let bare = |u: &UseSite| -> Bare {
        let under = u.under.iter().cloned().collect();
        let site = UseSite {
            under: vec![],
            path: vec![],
            calls: vec![],
            ..u.clone()
        };
        (site, under)
    };
    let goes_round = |u: &UseSite| match &u.calls[..] {
        [] => false,
        [_, more @ ..] => u.decl == *key || more.iter().any(|(k, _)| k == key),
    };
    let mut first: BTreeMap<(Bare, Option<(Key, Span)>), UseSite> = BTreeMap::new();
    let mut round: BTreeMap<Bare, UseSite> = BTreeMap::new();
    for site in uses {
        let bare = bare(&site);
        if goes_round(&site) {
            round.entry(bare).or_insert(site);
        } else {
            let call = site.calls.first().cloned();
            first.entry((bare, call)).or_insert(site);
        }
    }
    for (bare, _) in first.keys() {
        round.remove(bare);
    }
    first.into_values().chain(round.into_values()).collect()
}

/// A program read for what it reaches.
pub struct Analysis {
    pub reader: Reader,
    pub constraints: Constraints,
    sites: OnceCell<Vec<UseSite>>,
}

impl Analysis {
    pub fn new(core: &CoreProgram, constraints: Constraints) -> Analysis {
        Analysis {
            reader: Reader::new(core),
            constraints,
            sites: OnceCell::new(),
        }
    }

    /// Every use that each declaration of the program reaches, walked on
    /// its own, under the constraints that cover it.
    pub fn uses(&self) -> &[UseSite] {
        self.sites
            .get_or_init(|| self.uses_of(self.reader.decls().keys()))
    }

    pub fn uses_of<'k>(&self, roots: impl IntoIterator<Item = &'k Key>) -> Vec<UseSite> {
        let decls = self.reader.decls();
        let roots = roots.into_iter().filter_map(|k| decls.get_key_value(k));
        let roots: Vec<&Key> = roots.map(|(k, _)| k).collect();
        Walker::new(&self.reader, &self.constraints).uses(roots)
    }
}
