//! The check of access constraints (spec 10.11), and what is advised on
//! them and on where secrets are given (14.2).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_check::access::{Channel, Constraint, Finding, SecretBound, admits_nothing};
use lask_check::core::{Core, CoreKind, CoreStmt, VarRef};
use lask_check::loader::ModulePath;
use lask_check::resolve::Key;
use lask_syntax::code::{AdvisoryCode, ErrorCode, Stage};
use lask_syntax::diagnostic::{Advisory, Diagnostic};
use lask_syntax::span::Span;
use lask_syntax::token::Name;

use crate::facts::*;
use crate::reach::{At, Reader, marked};
use crate::uses::{Analysis, UseKind, UseSite, Walker};
use crate::within::{Constraints, Covering, render_bound};

/// What a constraint is not shown to admit of a use.
enum Found {
    Access(Finding),
    /// Its environment is not known.
    Environment,
    /// It is a function named as a value.
    Function(Name),
}

/// A secret that a constraint does not admit where it is given.
pub struct SecretFinding<'u> {
    /// The call that gave the secret.
    pub via: Option<&'u Via>,
    /// The one that resolved the environment.
    pub target_via: Option<&'u Via>,
    pub channel: &'u Channel,
    pub secret: &'u Secret,
    pub finding: Finding,
}

/// What tells one diagnostic from another: the constraint, the place and
/// the component. The first one found is reported.
type Settled = BTreeMap<(Option<Span>, Span, String), Diagnostic>;

fn admits_no_use(constraint: &Constraint) -> bool {
    constraint.runs.as_ref().is_some_and(Vec::is_empty)
}

fn location(span: &Span) -> String {
    match (span.file(), span.start()) {
        (Some(file), Some(at)) => format!("{file}:{}", at.line),
        _ => "?".into(),
    }
}

impl Analysis {
    /// What the constraints of the program find: every use that a covered
    /// declaration reaches, checked against each constraint that covers
    /// it, and a parametric one at each call that resolves it.
    pub fn check(&self) -> Vec<Diagnostic> {
        if self.constraints.all().next().is_none() {
            return vec![];
        }
        let mut settled = Settled::new();
        let uses = self.uses();
        for site in uses {
            self.check_site(site, &mut settled);
        }
        self.check_escapes(uses, &mut settled);
        let mut out: Vec<Diagnostic> = settled.into_values().collect();
        for covering in self.constraints.all() {
            out.extend(self.reader.secrets_named(covering).0);
        }
        out
    }

    /// A function whose uses wait on its parameters, named other than by a
    /// call, when a constraint covers them: what it is called with cannot
    /// be checked there. When none does, it still cannot where the
    /// function is stored in a top-level value that a covered declaration
    /// reaches, since a call through the value is not followed. A local
    /// binding of it is followed to its calls.
    fn check_escapes(&self, uses: &[UseSite], settled: &mut Settled) {
        let owing: BTreeSet<&Key> = (uses.iter())
            .filter(|u| !u.under.is_empty() && u.is_parametric())
            .map(|u| &u.root)
            .collect();
        let waits = |key: &Key| {
            let uses = self.uses_of([key]);
            uses.iter().any(|u| u.root == *key && u.is_parametric())
        };
        for site in uses {
            let UseKind::Escape(key) = &site.kind else {
                continue;
            };
            let in_value = || {
                self.reader.decls().contains_key(&site.decl)
                    && self.reader.function(&site.decl).is_none()
            };
            if owing.contains(key) || (!site.under.is_empty() && in_value() && waits(key)) {
                let message = format!(
                    "'{}' is named as a value, so what its access constraint requires of its arguments cannot be checked at the calls it reaches; call it by name",
                    key.1
                );
                let code = ErrorCode::TypeWithinUnproven;
                settled
                    .entry((None, site.span.clone(), "escape".into()))
                    .or_insert_with(|| {
                        Diagnostic::new(code, Stage::Static, site.span.clone(), message)
                    });
            }
        }
    }

    /// What an invocation of a function by `run` or `eval` resolves: the
    /// uses it leaves to its parameters, with the values the command line
    /// gives them and the defaults of the keyword parameters it does not.
    pub fn check_invocation(&self, key: &Key, given: &[(Name, Static)]) -> Vec<Diagnostic> {
        let Some((key, _)) = self.reader.decls().get_key_value(key) else {
            return vec![];
        };
        let mut settled = Settled::new();
        for site in Walker::new(&self.reader, &self.constraints).invocation(key, given) {
            self.check_site(&site, &mut settled);
        }
        let note =
            "with the arguments the command line gives, and the defaults of those it does not";
        settled.into_values().map(|d| d.note(note)).collect()
    }

    /// What `lask cmd` runs a command word in (spec 11.8), checked against
    /// the constraint of the module that declares the word.
    pub fn check_command(&self, module: &ModulePath, word: &str, env: &Core) -> Vec<Diagnostic> {
        let Some(constraints) = self.constraints.0.get(module) else {
            return vec![];
        };
        let under = constraints.module.iter().filter(|c| c.constraint.bounds());
        let under: Vec<_> = under.cloned().collect();
        if under.is_empty() {
            return vec![];
        }
        let root: Key = (module.clone(), "".into());
        let value = self
            .reader
            .reach(&At::new(root.clone(), Binds::default()), env);
        let envs = value.envs();
        let site = UseSite {
            decl: (module.clone(), format!("command \"{word}\"").into()),
            span: env.span.clone(),
            kind: UseKind::Command,
            targets: Arc::new(envs.targets.clone()),
            dynamic: envs.dynamic,
            param: envs.param,
            under,
            path: vec![],
            root,
            calls: vec![],
            flows: BTreeMap::new(),
        };
        let mut settled = Settled::new();
        self.check_site(&site, &mut settled);
        settled.into_values().collect()
    }

    /// One use against each constraint that covers it.
    fn check_site(&self, site: &UseSite, settled: &mut Settled) {
        if let UseKind::Escape(_) = site.kind {
            return;
        }
        for covering in &site.under {
            let constraint = &covering.constraint;
            let mut add = |span: Span, found: Found| {
                let field = match &found {
                    Found::Access(finding) => finding.field().into(),
                    Found::Environment => "environment".into(),
                    Found::Function(name) => format!("function {name}"),
                };
                settled
                    .entry((Some(covering.span.clone()), span.clone(), field))
                    .or_insert_with(|| describe(site, covering, span, found));
            };
            for target in site.targets.iter().filter(|t| !t.is_parametric()) {
                let span = match &target.via {
                    Some(via) => via.span.clone(),
                    None => site.place_under(covering),
                };
                for finding in constraint.check(&target.access()) {
                    add(span.clone(), Found::Access(finding));
                }
            }
            for found in self.reader.secret_findings(covering, site) {
                let span = match found.via.or(found.target_via) {
                    Some(via) => via.span.clone(),
                    None => site.place_under(covering),
                };
                add(span, Found::Access(found.finding));
            }
            // A constraint that admits no use is broken by any, whatever
            // its environment, including one that a parameter gives.
            if admits_no_use(constraint) && (site.dynamic || site.param) {
                let why = match site.kind {
                    UseKind::File(..) => "a filesystem function uses an environment here",
                    UseKind::Session => "with_container starts a container here",
                    _ => "a command runs here",
                };
                let finding = Finding::Exceeds("runs", why.into());
                add(site.place_under(covering), Found::Access(finding));
            } else if site.dynamic {
                let found = match &site.kind {
                    UseKind::Named(name) => Found::Function(name.clone()),
                    _ => Found::Environment,
                };
                add(site.place_under(covering), found);
            }
        }
    }

    /// `W-SECRET-COMMAND-LINE`: a secret that reaches a use in its command
    /// string, or in a run option other than a value of `env`, where it is
    /// on a command line of the host. It is placed where it enters, or at
    /// the call that gives it to a parameter. No constraint is part of it.
    pub fn secret_advisories(&self) -> Vec<Advisory> {
        if !self.reader.marks_secrets() {
            return vec![];
        }
        let mut found: BTreeMap<(Span, &Secret), Advisory> = BTreeMap::new();
        for site in self.uses() {
            for (channel, flow, target_via) in site.channel_flows() {
                let how = match channel {
                    Channel::Command => {
                        "in the command string, from which the programs the command runs are given it as arguments, which the host's process list shows; give it in 'env' to a program that reads the variable itself".to_string()
                    }
                    Channel::Option(name) => format!(
                        "in the run option '{name}', which is given to the engine client on a command line of the host; give it in 'env'"
                    ),
                    _ => continue,
                };
                for (secret, carried) in &flow.secrets {
                    let via = carried.via.as_ref().or(target_via);
                    let span = via.map_or(&site.span, |via| &via.span).clone();
                    let message = format!("the secret '{}' is {how}", secret.label());
                    let code = AdvisoryCode::SecretCommandLine;
                    let advisory = Advisory::new(code, span.clone(), message);
                    found.entry((span, secret)).or_insert(advisory);
                }
            }
        }
        found.into_values().collect()
    }
}

/// The diagnostic of a use that a constraint does not admit.
fn describe(site: &UseSite, covering: &Covering, span: Span, found: Found) -> Diagnostic {
    let (written, covered) = (format!("within {}", covering.term()), covering.covered());
    let unproven = |why: String| (ErrorCode::TypeWithinUnproven, why);
    let (code, message) = match found {
        Found::Access(Finding::Exceeds(field, why)) => (
            ErrorCode::TypeWithinExceeded,
            format!("{why}, which {written} of {covered} does not allow ({field})"),
        ),
        Found::Access(Finding::Unproven(field)) => {
            // The run option that the component is read from.
            let option = match field {
                "files" => "base_access",
                "outbound" => "network' or 'egress",
                "inbound" => "publish",
                other => other,
            };
            unproven(format!(
                "'{option}' is not known here without running the program, so {written} of {covered} cannot be shown to hold"
            ))
        }
        Found::Environment => unproven(format!(
            "the environment here is not known without running the program, so {written} of {covered} cannot be shown to hold"
        )),
        Found::Function(name) => unproven(format!(
            "'{name}' is named as a value, so what it is called with is not followed and {written} of {covered} cannot be shown to hold; call it by name"
        )),
    };
    let mut path: Vec<&str> = site.path.iter().map(|n| &**n).collect();
    if path.last() != Some(&&*site.decl.1) {
        path.push(&site.decl.1);
    }
    let (path, at) = (path.join(" → "), location(&site.span));
    Diagnostic::new(code, Stage::Static, span, message)
        .note(format!("the constraint is at {}", location(&covering.span)))
        .note(format!("reached through {path}, at {at}"))
}

impl UseSite {
    /// Where a constraint is broken, in what it covers: a use written
    /// there where it is written, and one reached through a call at the
    /// call that leads out of what the constraint covers, since what the
    /// callee does is within its own constraints.
    fn place_under(&self, covering: &Covering) -> Span {
        let call = match &covering.function {
            Some(function) => {
                let covers = |k: &Key| k.0 == covering.module && k.1 == *function;
                if covers(&self.decl) {
                    return self.span.clone();
                }
                self.calls.iter().find(|(k, _)| covers(k))
            }
            None if self.decl.0 == covering.module => None,
            None => (self.calls.iter().rev()).find(|(k, _)| k.0 == covering.module),
        };
        call.map_or(&self.span, |(_, span)| span).clone()
    }
}

impl Secret {
    /// Where it originates, as 10.11 names it.
    pub fn label(&self) -> String {
        let file = self.span.file().unwrap_or(&self.decl.0);
        let (decl, name) = (&self.decl.1, &self.name);
        match self.kind {
            SecretKind::Value => format!("{file}: {name}"),
            SecretKind::Keyword => format!("{file}: {decl} --{name}"),
            SecretKind::Positional | SecretKind::Binding => format!("{file}: {decl} {name}"),
            SecretKind::Call => format!("{} mark_secret", location(&self.span)),
        }
    }
}

impl Reader {
    /// What a constraint finds of the secrets that a use is given.
    pub fn secret_findings<'u>(
        &self,
        covering: &Covering,
        site: &'u UseSite,
    ) -> Vec<SecretFinding<'u>> {
        let (_, named) = self.secrets_named(covering);
        let mut findings = Vec::new();
        for (channel, flow, target_via) in site.channel_flows() {
            for (secret, carried) in &flow.secrets {
                let mut label = format!("'{}'", secret.label());
                if carried.names.is_empty() {
                    label.push_str(", bound to no name a constraint can give (bind it with !!),");
                }
                let is_named = !carried.names.is_disjoint(&named);
                let finding = covering.constraint.check_secret(channel, &label, is_named);
                findings.extend(finding.map(|finding| SecretFinding {
                    via: carried.via.as_ref(),
                    target_via,
                    channel,
                    secret,
                    finding,
                }));
            }
        }
        findings
    }

    /// The secret bindings that the names of a `secrets` field are: for the
    /// constraint of a function, a `!!` parameter or a binding of its body
    /// through `mark_secret`, which `!!` is, and otherwise a top-level
    /// value of the module bound so. A name that is neither is an error.
    fn secrets_named(&self, covering: &Covering) -> (Vec<Diagnostic>, BTreeSet<(Key, Name)>) {
        let (mut errors, mut named) = (Vec::new(), BTreeSet::new());
        let Some(SecretBound::Named(names)) = &covering.constraint.secrets else {
            return (errors, named);
        };
        let function = (covering.function.as_ref()).map(|f| (covering.module.clone(), f.clone()));
        for (name, span) in names {
            let is_bound = |e: &&Core| match &*e.kind {
                CoreKind::Do(stmts) => stmts
                    .iter()
                    .any(|s| matches!(s, CoreStmt::Bind(x, e) if x == name && marked(e).is_some())),
                _ => false,
            };
            let own = function.as_ref().filter(|key| {
                let decl = self.decls().get(*key);
                decl.is_some_and(|d| d.core.universe().iter().any(is_bound))
            });
            let top = (covering.module.clone(), name.clone());
            let of_module = self.decls().get(&top);
            if let Some(key) = own {
                named.insert((key.clone(), name.clone()));
            } else if of_module.is_some_and(|d| marked(&d.core).is_some()) {
                named.insert((top, name.clone()));
            } else {
                let covered = covering.covered();
                let message = format!(
                    "'{name}' is not a secret binding of {covered}: a constraint names its !! parameters and bindings, and the !! values of its module"
                );
                let code = ErrorCode::TypeWithinSpec;
                errors.push(Diagnostic::new(code, Stage::Static, span.clone(), message));
            }
        }
        (errors, named)
    }

    /// Whether the program has any secret to follow.
    pub fn marks_secrets(&self) -> bool {
        let marks = |e: &&Core| matches!(&*e.kind, CoreKind::Var(VarRef::Builtin(n)) if **n == *"mark_secret");
        (self.decls().values()).any(|d| d.core.universe().iter().any(marks))
    }
}

/// A term as it is written: the conjuncts read from one name, or one pair
/// of braces.
struct Term<'c> {
    written: &'c Covering,
    constraints: Vec<&'c Constraint>,
}

impl<'c> Term<'c> {
    fn of(covering: &[&'c Arc<Covering>]) -> Vec<Term<'c>> {
        let mut terms: Vec<Term> = Vec::new();
        for c in covering {
            match terms.iter_mut().find(|t| t.written.span == c.span) {
                Some(term) => term.constraints.push(&c.constraint),
                None => terms.push(Term {
                    written: c,
                    constraints: vec![&c.constraint],
                }),
            }
        }
        terms
    }

    fn implies(&self, other: &Term) -> bool {
        let implied = |c: &&Constraint| self.constraints.iter().any(|o| o.implies(c));
        other.constraints.iter().all(implied)
    }
}

/// What is advised on the constraints themselves, without reading the
/// program:
///
/// * `W-WITHIN-EMPTY`: the terms that a declaration is checked against
///   admit no use together, and none of them says so with `runs: false`;
/// * `W-WITHIN-REDUNDANT`: another term of the same check implies one,
///   which adds nothing. Of two that imply each other, it is the later.
pub fn constraint_advisories(constraints: &Constraints) -> Vec<Advisory> {
    let mut out = Vec::new();
    for module in constraints.0.values() {
        fn live(of: &[Arc<Covering>]) -> Vec<&Arc<Covering>> {
            of.iter().filter(|c| c.constraint.bounds()).collect()
        }
        let of_module = live(&module.module);
        advise(&of_module, &[], &mut out);
        for own in module.functions.values() {
            let own = live(own);
            if !own.is_empty() {
                advise(&of_module, &own, &mut out);
            }
        }
    }
    out.sort_by(|a, b| a.span.cmp(&b.span));
    out
}

/// The terms of a module with those of a function, or the module's alone.
/// What is reported is placed in those that are the function's.
fn advise(of_module: &[&Arc<Covering>], own: &[&Arc<Covering>], out: &mut Vec<Advisory>) {
    let all = [of_module, own].concat();
    let admit_nothing = |of: &[&Arc<Covering>]| {
        let constraints: Vec<&Constraint> = of.iter().map(|c| &c.constraint).collect();
        admits_nothing(&constraints)
    };
    if admit_nothing(&all) {
        let is_meant = all.iter().any(|c| admits_no_use(&c.constraint));
        let is_new = own.is_empty() || !admit_nothing(of_module);
        if let Some(first) = own.first().or(of_module.first())
            && !is_meant
            && is_new
        {
            let written: Vec<Arc<Covering>> = all.iter().map(|c| (*c).clone()).collect();
            let message = format!(
                "no use fits {} at once, so what they cover can run no command; write runs: false if that is what is meant",
                render_bound(&written)
            );
            out.push(Advisory::new(
                AdvisoryCode::WithinEmpty,
                first.span.clone(),
                message,
            ));
        }
        return;
    }
    let terms = Term::of(&all);
    let placed = if own.is_empty() { &all[..] } else { own };
    for (i, term) in terms.iter().enumerate() {
        if !placed.iter().any(|c| c.span == term.written.span) {
            continue;
        }
        let implying = terms
            .iter()
            .enumerate()
            .find(|(j, other)| *j != i && other.implies(term) && (*j < i || !term.implies(other)));
        if let Some((_, other)) = implying {
            let (adds, implies) = (term.written.term(), other.written.term());
            let place = other.written.covered();
            let message =
                format!("within {adds} adds nothing: within {implies} of {place} implies it");
            let span = term.written.span.clone();
            out.push(Advisory::new(AdvisoryCode::WithinRedundant, span, message));
        }
    }
}
