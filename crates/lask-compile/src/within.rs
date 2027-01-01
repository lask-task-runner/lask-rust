//! The access constraints of a program as they are written (spec 5,
//! 10.11), and what each covers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_check::access::*;
use lask_check::elaborate::CoreProgram;
use lask_check::loader::{ModulePath, Program};
use lask_check::resolve::{Key, Scopes, TypeTarget, scopes};
use lask_eval::guard::Bound;
use lask_syntax::ast::{Access, DeclKind, Expr, ExprKind, TextPart};
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;

use crate::facts::Static;

/// A constraint as it covers what it is written on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Covering {
    pub module: ModulePath,
    /// The function it is written on. Without one, it covers the module.
    pub function: Option<Name>,
    pub span: Span,
    pub constraint: Constraint,
    /// The `access` declaration it is written by, as it is named.
    pub name: Option<Name>,
}

impl Covering {
    /// As what it covers writes it, after `within`: by its name, or by
    /// its fields.
    pub(crate) fn term(&self) -> String {
        match &self.name {
            Some(name) => name.to_string(),
            None => {
                let written = self.constraint.to_string();
                written.trim_start_matches("within ").to_string()
            }
        }
    }

    /// What it covers, for a message.
    pub(crate) fn covered(&self) -> String {
        match &self.function {
            Some(function) => format!("'{function}'"),
            None => "the module".into(),
        }
    }
}

/// The constraints of a module: its own, and those of its functions, each
/// the conjuncts it is written with, which are checked one by one.
#[derive(Clone, Debug, Default)]
pub struct ModuleConstraints {
    pub module: Vec<Arc<Covering>>,
    pub functions: BTreeMap<Name, Vec<Arc<Covering>>>,
}

#[derive(Clone, Debug, Default)]
pub struct Constraints(pub BTreeMap<ModulePath, ModuleConstraints>);

impl Constraints {
    /// Those a declaration is checked against: its module's and its own.
    /// A specialization of a generic one is covered as it is (spec 4.6).
    pub fn covering(&self, key: &Key) -> Vec<Arc<Covering>> {
        let Some(module) = self.0.get(&key.0) else {
            return vec![];
        };
        let name = key.1.split('<').next().unwrap_or_default();
        let own = module.functions.get(name).into_iter().flatten();
        let all = module.module.iter().chain(own);
        all.filter(|c| c.constraint.bounds()).cloned().collect()
    }

    /// The same, as the check at run time holds a use to them.
    pub fn bounds(&self, key: &Key) -> Vec<Bound> {
        let covering = self.covering(key);
        let bound = |c: &Arc<Covering>| Bound {
            term: format!("within {}", c.term()),
            covered: match &c.function {
                Some(function) => format!("{}: {function}", c.module),
                None => format!("the module {}", c.module),
            },
            constraint: c.constraint.clone(),
        };
        covering.iter().map(bound).collect()
    }

    /// The bounds of every declaration of a program that has any.
    pub fn bounds_table(&self, core: &CoreProgram) -> BTreeMap<Key, Vec<Bound>> {
        let keys = core.decls.keys().map(|k| (k.clone(), self.bounds(k)));
        keys.filter(|(_, bounds)| !bounds.is_empty()).collect()
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = &Arc<Covering>> {
        (self.0.values()).flat_map(|m| m.module.iter().chain(m.functions.values().flatten()))
    }
}

/// The constraints that cover a declaration as they are written (spec
/// 11): the module's, then its own, each the conjuncts it is written with.
pub fn render_bound(covering: &[Arc<Covering>]) -> String {
    let groups = covering.chunk_by(|a, b| a.function == b.function);
    let groups: Vec<String> = groups
        .map(|group| {
            let mut terms: Vec<String> = Vec::new();
            for covering in group {
                let term = covering.term();
                if !terms.contains(&term) {
                    terms.push(term);
                }
            }
            format!("within {}", terms.join(" & "))
        })
        .collect();
    match &groups[..] {
        [] => "within: none".into(),
        groups => groups.join(" and "),
    }
}

/// What the name in an access bound gives.
enum Naming {
    Access(Key),
    Type,
    Nothing,
}

fn error(span: &Span, message: impl Into<String>) -> Diagnostic {
    let code = ErrorCode::TypeWithinSpec;
    Diagnostic::new(code, Stage::Static, span.clone(), message)
}

fn qualified(namespace: &Option<Name>, name: &Name) -> Name {
    match namespace {
        Some(namespace) => format!("{namespace}.{name}").into(),
        None => name.clone(),
    }
}

fn not_access(span: &Span, namespace: &Option<Name>, name: &Name) -> Diagnostic {
    let name = qualified(namespace, name);
    error(
        span,
        format!("'{name}' is a type, not an access constraint"),
    )
}

/// The terms of a bound, its conjunctions flattened.
fn terms(access: &Access) -> Vec<&Access> {
    match access {
        Access::All(all) => all.iter().flat_map(terms).collect(),
        one => vec![one],
    }
}

/// The constraints of a program, and `E-TYPE-WITHIN-SPEC` for what is not
/// one. A constraint written by name is that of the `access` declaration
/// it names, which is reported once, where it is declared.
pub fn read_constraints(program: &Program) -> (Vec<Diagnostic>, Constraints) {
    let mut decls = BTreeMap::new();
    for module in program.modules.values() {
        for decl in &module.module.decls {
            if let DeclKind::Access(name, access) = &decl.kind {
                decls.insert((module.path.clone(), name.clone()), access);
            }
        }
    }
    let mut reading = Reading {
        scopes: scopes(program),
        decls,
        declared: BTreeMap::new(),
        errors: Vec::new(),
    };
    for (key, access) in reading.decls.clone() {
        reading.check_declaration(&key, access);
    }
    let mut constraints = Constraints::default();
    for module in program.modules.values() {
        let read = reading.module(&module.path, &module.module.decls);
        constraints.0.insert(module.path.clone(), read);
    }
    (reading.errors, constraints)
}

struct Reading<'p> {
    scopes: Scopes,
    decls: BTreeMap<Key, &'p Access>,
    /// What each `access` declaration looked at gives: none, when it does
    /// not read.
    declared: BTreeMap<Key, Option<Vec<Constraint>>>,
    errors: Vec<Diagnostic>,
}

impl<'p> Reading<'p> {
    /// What a name gives where it is written. One that resolves to nothing
    /// is reported by name resolution.
    fn naming(&self, module: &ModulePath, namespace: &Option<Name>, name: &Name) -> Naming {
        let scope = self.scopes.get(module);
        let scope = match namespace {
            None => scope,
            Some(n) => scope
                .and_then(|s| s.namespaces.get(n))
                .and_then(|m| self.scopes.get(m)),
        };
        match scope.and_then(|s| s.types.get(name)) {
            Some(TypeTarget::Alias(key)) if self.decls.contains_key(key) => {
                Naming::Access(key.clone())
            }
            Some(_) => Naming::Type,
            None => Naming::Nothing,
        }
    }

    /// The `access` declarations that one names itself.
    fn named_by(&self, key: &Key) -> Vec<Key> {
        let terms = self.decls.get(key).map_or(vec![], |access| terms(access));
        let named = terms.into_iter().filter_map(|term| match term {
            Access::Named(_, namespace, name) => match self.naming(&key.0, namespace, name) {
                Naming::Access(key) => Some(key),
                _ => None,
            },
            _ => None,
        });
        named.collect()
    }

    fn reaches(&self, from: Vec<Key>, target: &Key) -> bool {
        let mut seen = BTreeSet::new();
        let mut ahead = from;
        while let Some(key) = ahead.pop() {
            if key == *target {
                return true;
            }
            if !seen.contains(&key) {
                ahead.extend(self.named_by(&key));
                seen.insert(key);
            }
        }
        false
    }

    /// What is wrong with an `access` declaration itself: its braces, a
    /// name that is a type, and a name that leads back to it.
    fn check_declaration(&mut self, key: &Key, access: &Access) {
        for term in terms(access) {
            match term {
                Access::Named(span, namespace, name) => {
                    match self.naming(&key.0, namespace, name) {
                        Naming::Access(named) if self.reaches(vec![named.clone()], key) => {
                            let (own, name) = (&key.1, qualified(namespace, name));
                            let why = format!(
                                "'{own}' is written with '{name}', which leads back to it: an access declaration cannot name itself"
                            );
                            self.errors.push(error(span, why));
                        }
                        Naming::Type => self.errors.push(not_access(span, namespace, name)),
                        _ => {}
                    }
                }
                _ => {
                    if let Err(errors) = read_declared(term) {
                        self.errors.extend(errors);
                    }
                }
            }
        }
    }

    /// The conjuncts that an `access` declaration gives, if it reads.
    fn declared(&mut self, key: &Key) -> Option<Vec<Constraint>> {
        if let Some(read) = self.declared.get(key) {
            return read.clone();
        }
        let read = self.read_declaration(key);
        self.declared.insert(key.clone(), read.clone());
        read
    }

    fn read_declaration(&mut self, key: &Key) -> Option<Vec<Constraint>> {
        if self.reaches(self.named_by(key), key) {
            return None;
        }
        let access = *self.decls.get(key)?;
        let mut read = Vec::new();
        for term in terms(access) {
            match term {
                Access::Named(_, namespace, name) => match self.naming(&key.0, namespace, name) {
                    Naming::Access(named) => read.extend(self.declared(&named)?),
                    _ => return None,
                },
                _ => read.push(read_declared(term).ok()?),
            }
        }
        Some(read)
    }

    fn module(&mut self, path: &ModulePath, decls: &[lask_syntax::ast::Decl]) -> ModuleConstraints {
        let mut modules = Vec::new();
        let mut functions = Vec::new();
        for decl in decls {
            match &decl.kind {
                DeclKind::Within(access) => modules.push((&decl.span, access)),
                DeclKind::Function(f) => functions.extend(f.within.as_ref().map(|w| (&f.name, w))),
                DeclKind::Value(v) => functions.extend(v.within.as_ref().map(|w| (&v.name, w))),
                _ => {}
            }
        }
        for (span, _) in modules.iter().skip(1) {
            let why = "a module has at most one module constraint";
            self.errors.push(error(span, why));
        }
        let module = match modules.first() {
            Some((_, access)) => self.covering(path, None, access),
            None => vec![],
        };
        let mut read = ModuleConstraints {
            module,
            functions: BTreeMap::new(),
        };
        for (name, access) in functions {
            let covering = self.covering(path, Some(name), access);
            if !covering.is_empty() {
                read.functions.insert(name.clone(), covering);
            }
        }
        read
    }

    fn covering(
        &mut self,
        path: &ModulePath,
        function: Option<&Name>,
        access: &Access,
    ) -> Vec<Arc<Covering>> {
        let covering = |span: &Span, constraint, name| {
            Arc::new(Covering {
                module: path.clone(),
                function: function.cloned(),
                span: span.clone(),
                constraint,
                name,
            })
        };
        let mut read = Vec::new();
        for term in terms(access) {
            match term {
                Access::Named(span, namespace, name) => {
                    match self.naming(path, namespace, name) {
                        // One that does not read is reported where it is
                        // declared.
                        Naming::Access(key) => {
                            let name = qualified(namespace, name);
                            for constraint in self.declared(&key).unwrap_or_default() {
                                read.push(covering(span, constraint, Some(name.clone())));
                            }
                        }
                        Naming::Type => self.errors.push(not_access(span, namespace, name)),
                        Naming::Nothing => {}
                    }
                }
                Access::Fields(span, fields) => match read_fields(fields) {
                    Ok(constraint) => read.push(covering(span, constraint, None)),
                    Err(errors) => self.errors.extend(errors),
                },
                Access::All(_) => {}
            }
        }
        read
    }
}

/// The braces of an `access` declaration.
fn read_declared(term: &Access) -> Result<Constraint, Vec<Diagnostic>> {
    let Access::Fields(_, fields) = term else {
        return Err(vec![]);
    };
    let constraint = read_fields(fields)?;
    match &constraint.secrets {
        Some(SecretBound::Named(names)) if !names.is_empty() => Err(vec![error(
            &names[0].1,
            "an access declaration gives 'secrets' only as false: the secrets a constraint names are bindings of what it covers",
        )]),
        _ => Ok(constraint),
    }
}

/// The fields of an access constraint, in the order that messages list
/// them.
pub const FIELD_NAMES: [&str; 6] = ["files", "volumes", "outbound", "inbound", "secrets", "runs"];

fn read_fields(fields: &[(Spanned<Name>, Expr)]) -> Result<Constraint, Vec<Diagnostic>> {
    let mut constraint = Constraint::default();
    let mut errors = Vec::new();
    for (name, value) in fields {
        if let Err((span, why)) = read_field(&mut constraint, name, value) {
            errors.push(error(span, why));
        }
    }
    for (i, (name, _)) in fields.iter().enumerate() {
        if fields[..i].iter().any(|(n, _)| n.value == name.value) {
            errors.push(error(
                &name.span,
                format!("duplicate field '{}'", name.value),
            ));
        }
    }
    if errors.is_empty() {
        Ok(constraint)
    } else {
        Err(errors)
    }
}

fn read_field<'e>(
    constraint: &mut Constraint,
    name: &'e Spanned<Name>,
    value: &'e Expr,
) -> Result<(), (&'e Span, String)> {
    let at = |why: String| (&value.span, why);
    let takes = |what: &str| (&value.span, format!("'{}' takes {what}", name.value));
    let written = literal(value);
    let list = match &written {
        Some(Static::Array(items)) => texts(items),
        _ => None,
    };
    let table = match &written {
        Some(Static::Map(entries)) => {
            let entry = |(k, v): &(Name, Static)| match v {
                Static::Text(t) => Some((k.clone(), t.clone())),
                _ => None,
            };
            entries.iter().map(entry).collect::<Option<Vec<_>>>()
        }
        _ => None,
    };
    match &*name.value {
        "files" => {
            let files = match (&written, &table) {
                (Some(Static::Text(mode)), _) => Mode::parse(mode).map(AccessTable::scalar),
                (_, Some(table)) => AccessTable::parse(table),
                _ => {
                    return Err(takes(r#""rw", "ro", "none", or a table of them with ".""#));
                }
            };
            constraint.files = Some(files.map_err(at)?);
        }
        "volumes" => {
            constraint.volumes = Some(match (&written, &table) {
                (Some(Static::Bool(false)), _) => VolumeBound::Listed(vec![]),
                (Some(Static::Bool(true)), _) => VolumeBound::Any,
                (_, Some(table)) => {
                    let volumes = table.iter().map(|(k, mode)| volume(k, mode));
                    VolumeBound::Listed(volumes.collect::<Result<_, _>>().map_err(at)?)
                }
                _ => {
                    return Err(takes(
                        r#"false, true, or a table of host paths and volume names to "rw" or "ro""#,
                    ));
                }
            });
        }
        "outbound" => {
            constraint.outbound = Some(match (&written, &list) {
                (Some(Static::Bool(false)), _) => NetBound::Class(NetClass::None),
                (Some(Static::Bool(true)), _) => NetBound::Class(NetClass::Default),
                (_, Some(list)) => {
                    let entries = list.iter().map(|t| EgressEntry::parse(t));
                    NetBound::Egress(entries.collect::<Result<_, _>>().map_err(at)?)
                }
                _ => {
                    return Err(takes(
                        r#"false, true, or an array of egress entries such as ["registry.npmjs.org:443"]"#,
                    ));
                }
            });
        }
        "inbound" => {
            constraint.inbound = Some(match (&written, &list) {
                (Some(Static::Bool(false)), _) => InboundBound::Listed(vec![]),
                (Some(Static::Bool(true)), _) => InboundBound::Any,
                (_, Some(list)) => {
                    let entries = list.iter().map(|t| InboundEntry::parse(t));
                    InboundBound::Listed(entries.collect::<Result<_, _>>().map_err(at)?)
                }
                _ => {
                    return Err(takes(
                        r#"false, true, or an array of host addresses, each with a port where it is limited to one, such as ["127.0.0.1:8080"]"#,
                    ));
                }
            });
        }
        "runs" => {
            let profiles = match (&written, &list) {
                (Some(Static::Bool(false)), _) => Some(vec![]),
                (_, Some(list)) if !list.is_empty() => {
                    list.iter().map(|t| Profile::parse(t)).collect()
                }
                _ => None,
            };
            let why = r#"false, or an array of "local" and "container""#;
            let mut runs: Vec<Profile> = Vec::new();
            for profile in profiles.ok_or_else(|| takes(why))? {
                if !runs.contains(&profile) {
                    runs.push(profile);
                }
            }
            constraint.runs = Some(runs);
        }
        "secrets" => {
            let secrets = match &*value.kind {
                ExprKind::Bool(false) => Some(SecretBound::None),
                ExprKind::Array(items) => {
                    let name = |e: &Expr| match &*e.kind {
                        ExprKind::Var(n) => Some((n.clone(), e.span.clone())),
                        _ => None,
                    };
                    let names = items.iter().map(name).collect::<Option<_>>();
                    names.map(SecretBound::Named)
                }
                _ => None,
            };
            let why = "false, or an array of the names of secret bindings, such as [token]";
            constraint.secrets = Some(secrets.ok_or_else(|| takes(why))?);
        }
        unknown => {
            let (last, others) = FIELD_NAMES.split_last().unwrap_or((&"", &[]));
            let others = others.join(", ");
            let why = format!("unknown field '{unknown}': a constraint takes {others} and {last}");
            return Err((&name.span, why));
        }
    }
    Ok(())
}

fn volume(source: &Name, mode: &str) -> Result<(VolumeSource, Mode), String> {
    let mode = match mode {
        "rw" => Mode::Rw,
        "ro" => Mode::Ro,
        _ => return Err(format!("the mode of '{source}' must be \"rw\" or \"ro\"")),
    };
    let source = match source.strip_prefix('/') {
        Some(path) => {
            let plain = |part| !matches!(part, "" | "." | "..");
            if !path.is_empty() && !path.split('/').all(plain) {
                return Err(format!("'{source}' must be a normalized absolute path"));
            }
            VolumeSource::Host(source.to_string())
        }
        None if source.is_empty() || source.contains('/') => {
            return Err(format!(
                "'{source}' must be an absolute host path or a volume name"
            ));
        }
        None => VolumeSource::Named(source.to_string()),
    };
    Ok((source, mode))
}

fn texts(items: &[Static]) -> Option<Vec<Name>> {
    let text = |item: &Static| match item {
        Static::Text(t) => Some(t.clone()),
        _ => None,
    };
    items.iter().map(text).collect()
}

/// A value as it is written, when it is a literal without interpolation.
fn literal(e: &Expr) -> Option<Static> {
    Some(match &*e.kind {
        ExprKind::Null => Static::Null,
        ExprKind::Bool(b) => Static::Bool(*b),
        ExprKind::Text(parts) => {
            let chunk = |part: &TextPart| match part {
                TextPart::Chunk(_, t) => Some(t.to_string()),
                _ => None,
            };
            let text: String = parts.iter().map(chunk).collect::<Option<_>>()?;
            Static::Text(text.into())
        }
        ExprKind::Object(entries) => {
            let entry = |(k, v): &(Spanned<Name>, Expr)| Some((k.value.clone(), literal(v)?));
            Static::Map(entries.iter().map(entry).collect::<Option<_>>()?)
        }
        ExprKind::Array(items) => Static::Array(items.iter().map(literal).collect::<Option<_>>()?),
        _ => return None,
    })
}
