//! Types as written (spec chapter 4) read as types: aliases expanded,
//! type parameters with their bounds (4.2), and the contracts of
//! refinements (4.7).

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::ast::{
    BUILTIN_TYPE_NAMES, DeclKind, Expr, Param, ParamKind, SBound, SField, SType, STypeKind,
    TypeParam, render_predicate,
};
use lask_syntax::code::{AdvisoryCode, ErrorCode};
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, Field, NamedBound, Type, var_display};

use super::StaticParams;
use super::infer::Subst;
use super::state::{
    Alias, Elab, Failure, Res, Scope, TypeVars, diag, distinct, fail, has_infer, is_infer_var,
};
use crate::builtins;
use crate::core::{Contract, Core, CoreKind, Predicate};
use crate::loader::ModulePath;
use crate::resolve::{Key, TypeTarget};

/// What a parameter of an alias stands for where the alias is used: a
/// type, and the contract of that type.
type AliasArgs = BTreeMap<Name, (Type, Option<Arc<Contract>>)>;

impl Elab<'_> {
    /// The type parameters a declaration binds (spec 4.2). A type name
    /// means one thing throughout a declaration, so one that is a type
    /// alias in scope is a duplicate.
    pub fn type_vars_of(&mut self, scope: &Scope, params: &[TypeParam]) -> Res<TypeVars> {
        let names: Vec<&Name> = params.iter().map(|p| &p.name.value).collect();
        for p in params {
            let Spanned { span, value: v } = &p.name;
            let why = if self.global(&scope.module).types.contains_key(v) {
                format!("type parameter '{v}' has the name of a type alias in scope")
            } else if BUILTIN_TYPE_NAMES.contains(&&**v) {
                format!("type parameter '{v}' has the name of a built-in type")
            } else if names.iter().filter(|n| **n == v).count() > 1 {
                format!("duplicate type parameter: '{v}'")
            } else {
                continue;
            };
            return fail(ErrorCode::NameDuplicate, span, why);
        }
        params
            .iter()
            .map(|p| {
                let bound = match &p.bound {
                    Some(b) => Some(self.bound(scope, &names, b)?),
                    None => None,
                };
                Ok((p.name.value.clone(), bound))
            })
            .collect()
    }

    fn bound(&mut self, scope: &Scope, params: &[&Name], written: &SBound) -> Res<Bound> {
        match written {
            SBound::Named(Spanned { span, value: n }) => {
                if let Some(named) = NamedBound::from_text(n) {
                    return Ok(Bound::Named(named));
                }
                match self.class_named(&scope.module, None, n) {
                    Some(key) => Ok(Bound::Class(self.class_ref(&key))),
                    None => fail(
                        ErrorCode::NameUndefined,
                        span,
                        format!(
                            "unknown bound '{n}': a named bound is comparable, orderable or stringifiable, or a class in scope"
                        ),
                    ),
                }
            }
            SBound::Qualified(q, n) => {
                match self.class_named(&scope.module, Some(&q.value), &n.value) {
                    Some(key) => Ok(Bound::Class(self.class_ref(&key))),
                    None => fail(
                        ErrorCode::NameUndefined,
                        &n.span,
                        format!("'{}.{}' is not a class", q.value, n.value),
                    ),
                }
            }
            SBound::Class(module, name) => Ok(Bound::Class(
                self.class_ref(&(module.clone(), name.clone())),
            )),
            SBound::All(parts) => {
                let mut bounds = Vec::new();
                for part in parts {
                    if let SBound::Type(t) = part {
                        return fail(
                            ErrorCode::TypeIllformed,
                            &t.span,
                            "a type bound stands alone: only named bounds and classes are joined with +",
                        );
                    }
                    bounds.push((bound_span(part), self.bound(scope, params, part)?));
                }
                self.advise_redundant(&bounds);
                let mut flat = distinct(bounds.iter().flat_map(|(_, b)| b.parts().to_vec()));
                Ok(if flat.len() == 1 {
                    flat.remove(0)
                } else {
                    Bound::All(flat.into())
                })
            }
            SBound::Type(st) => {
                let mentioned = mentioned_names(st);
                if let Some(v) = mentioned.iter().find(|n| params.contains(n)) {
                    return fail(
                        ErrorCode::TypeIllformed,
                        &st.span,
                        format!("a bound cannot mention the type parameter '{v}'"),
                    );
                }
                let t = self.type_of(&scope.with_type_vars(&vec![]), st)?;
                if t == Type::Void || !t.is_well_formed() {
                    let message = format!("'{t}' cannot be a bound");
                    return fail(ErrorCode::TypeIllformed, &st.span, message);
                }
                Ok(Bound::Type(t))
            }
        }
    }

    /// A part of `a + b` that says nothing the others do not. It is no
    /// error, as the bound means the same without it (spec 14.2).
    fn advise_redundant(&mut self, parts: &[(Span, Bound)]) {
        for (i, (span, b)) in parts.iter().enumerate() {
            let twice = parts[..i].iter().any(|(_, c)| c == b);
            let entailed_by = parts.iter().find(|(_, c)| c != b && c.entails(b));
            let message = match entailed_by {
                _ if twice => format!("'{b}' is written twice in this bound"),
                Some((_, c)) => format!("'{b}' adds nothing to this bound: '{c}' entails it"),
                None => continue,
            };
            self.advise(AdvisoryCode::BoundRedundant, span, message);
        }
    }

    /// The type a written one is. A refined type is the type it refines;
    /// its predicate is read by [`Elab::contract_of`].
    pub fn type_of(&mut self, scope: &Scope, st: &SType) -> Res<Type> {
        let t = self.read_type(scope, st)?;
        if t.is_well_formed() {
            Ok(t)
        } else {
            fail(
                ErrorCode::TypeIllformed,
                &st.span,
                format!("ill-formed type: {t}"),
            )
        }
    }

    fn read_type(&mut self, scope: &Scope, st: &SType) -> Res<Type> {
        Ok(match &st.kind {
            STypeKind::Any => Type::Any,
            STypeKind::Number => Type::Number,
            STypeKind::String => Type::String,
            STypeKind::Bool => Type::Bool,
            STypeKind::Null => Type::Null,
            STypeKind::Void => Type::Void,
            STypeKind::Environment => Type::Environment,
            STypeKind::Runnable => Type::Runnable,
            STypeKind::Array(e) => Type::array(self.read_type(scope, e)?),
            STypeKind::Map(k, v) => {
                let key = self.read_type(scope, k)?;
                if !scope.holds(NamedBound::Keyable, &key) && !has_infer(&key) {
                    let hint = match &key {
                        Type::Var(v) => format!(
                            " (a type parameter used as a key is declared as <{}: keyable>)",
                            var_display(v)
                        ),
                        _ => " (keys are String or Number; for other keys, use Array<Record<key: K, value: V>>)".into(),
                    };
                    return fail(
                        ErrorCode::TypeBound,
                        &k.span,
                        format!("a map's key type must be keyable, but here it is {key}{hint}"),
                    );
                }
                Type::map(key, self.read_type(scope, v)?)
            }
            STypeKind::AsyncHandle(e) => Type::handle(self.read_type(scope, e)?),
            STypeKind::Function(ps, r) => {
                let ps = self.read_types(scope, ps)?;
                Type::fun(ps, self.read_type(scope, r)?)
            }
            STypeKind::Record(fields) => {
                let mut read: BTreeMap<Name, Field> = BTreeMap::new();
                for f in fields {
                    let name = &f.name.value;
                    if read.contains_key(name) {
                        return fail(
                            ErrorCode::TypeFieldDuplicate,
                            &f.name.span,
                            format!("duplicate field: '{name}'"),
                        );
                    }
                    let ty = self.read_type(scope, &f.ty)?;
                    let optional = f.optional;
                    read.insert(name.clone(), Field { optional, ty });
                }
                Type::Record(Arc::new(read))
            }
            STypeKind::Named(None, n, args) if scope.type_vars.contains(n) => {
                if !args.is_empty() {
                    return fail(
                        ErrorCode::TypeArity,
                        &st.span,
                        format!(
                            "type parameter '{n}' takes no type arguments, but {} were given",
                            args.len()
                        ),
                    );
                }
                Type::Var(n.clone())
            }
            // The type of a parameter of an enclosing function that is
            // still being inferred.
            STypeKind::Named(None, n, args) if args.is_empty() && is_infer_var(n) => {
                Type::Var(n.clone())
            }
            STypeKind::Named(q, n, args) => {
                let args = self.read_types(scope, args)?;
                self.alias_type(scope, &st.span, q.as_ref(), n, args)?
            }
            STypeKind::Union(members) => Type::union(self.read_types(scope, members)?),
            STypeKind::Refined(_, t, _) => self.read_type(scope, t)?,
        })
    }

    fn read_types(&mut self, scope: &Scope, sts: &[SType]) -> Res<Vec<Type>> {
        sts.iter().map(|t| self.read_type(scope, t)).collect()
    }

    /// The type a reference to an alias is, given its arguments. Name
    /// resolution has rejected a reference to one that is not public.
    fn alias_type(
        &mut self,
        scope: &Scope,
        span: &Span,
        qualifier: Option<&Name>,
        n: &Name,
        args: Vec<Type>,
    ) -> Res<Type> {
        let global = self.global(&scope.module);
        let module = match qualifier {
            None => &scope.module,
            Some(ns) => match global.namespaces.get(ns) {
                Some(module) => module,
                None => {
                    let message = format!("undefined namespace: '{ns}'");
                    return Err(diag(ErrorCode::NameUndefined, span, message)
                        .suggesting(ns, global.namespaces.keys())
                        .into());
                }
            },
        };
        let types = &self.global(module).types;
        let key = match types.get(n) {
            Some(TypeTarget::Builtin(name)) => {
                if !args.is_empty() {
                    let message = format!("'{n}' takes no type arguments");
                    return fail(ErrorCode::TypeArity, span, message);
                }
                return builtins::type_alias(name)
                    .ok_or_else(|| self.missing(format!("built-in alias {name}")));
            }
            Some(TypeTarget::Alias(key)) => key,
            None => {
                let builtin = BUILTIN_TYPE_NAMES.iter().filter(|_| qualifier.is_none());
                let pool = builtin.copied().chain(types.keys().map(|k| &**k));
                let message = format!("undefined type: '{n}'");
                return Err(diag(ErrorCode::NameUndefined, span, message)
                    .suggesting(n, pool)
                    .into());
            }
        };
        // An access declaration shares the namespace of type aliases.
        let is_access = self
            .decls_of(&key.0)
            .iter()
            .any(|d| matches!(&d.kind, DeclKind::Access(a, _) if *a == key.1));
        if is_access {
            return fail(
                ErrorCode::NameUndefined,
                span,
                format!("'{n}' is an access constraint, not a type; it is written after within"),
            );
        }
        let alias = self.alias(key)?;
        if args.len() != alias.params.len() {
            return fail(
                ErrorCode::TypeArity,
                span,
                format!(
                    "'{n}' takes {} type arguments, but {} were given",
                    alias.params.len(),
                    args.len()
                ),
            );
        }
        for ((v, bound), t) in alias.params.iter().zip(&args) {
            if let Some(b) = bound
                && !self.bound_holds(scope, &scope.module, b, t)
            {
                return Err(scope.bound_violation(span, n, v, b, t).into());
            }
        }
        let names = alias.params.iter().map(|(v, _)| v.clone());
        Ok(alias.ty.substitute(&names.zip(args).collect()))
    }

    /// A type alias, elaborated once. One that failed fails the types
    /// that refer to it, and nothing more is reported.
    fn alias(&mut self, key: &Key) -> Res<Arc<Alias>> {
        self.try_alias(key)?.ok_or(Failure::Dependency)
    }

    /// A type alias, recording its error if it fails. None when it
    /// failed, now or before.
    pub fn try_alias(&mut self, key: &Key) -> Res<Option<Arc<Alias>>> {
        if let Some(alias) = self.st.aliases.get(key) {
            return Ok(Some(alias.clone()));
        }
        if self.st.failures.aliases.contains(key) {
            return Ok(None);
        }
        let Some((params, body)) = self.alias_decl(key) else {
            return Err(self.missing(format!("type alias {}", key.1)));
        };
        let result = self.recover(|e| {
            let scope = Scope::of(&key.0);
            let params = e.type_vars_of(&scope, params)?;
            let scope = scope.with_type_vars(&params);
            let ty = e.type_of(&scope, body)?;
            let args = params
                .iter()
                .map(|(v, _)| (v.clone(), (Type::Var(v.clone()), None)))
                .collect();
            // Its predicates are checked once, where it is declared,
            // whether or not a type refers to it.
            let contract = e.with_quiet(false, |e| e.contract_in(&scope, &args, body))?;
            let contract = contract.map(|k| named_contract(&key.1, k));
            Ok(Arc::new(Alias {
                params,
                ty,
                contract,
            }))
        });
        match result {
            Ok(alias) => {
                Arc::make_mut(&mut self.st.aliases).insert(key.clone(), alias.clone());
                Ok(Some(alias))
            }
            Err(failure) => {
                self.record_failure(failure);
                self.st.failures.aliases.insert(key.clone());
                Ok(None)
            }
        }
    }

    /// The parameter information that annotations give. A parameter
    /// without one is `Any`.
    pub fn header_params(&mut self, scope: &Scope, params: &[Param]) -> Res<StaticParams> {
        let mut found = StaticParams::default();
        for p in params {
            let mut ty = match &p.ty {
                Some(t) => self.type_of(scope, t)?,
                None => Type::Any,
            };
            let name = p.name.clone();
            match &p.kind {
                ParamKind::Positional => found.positional.push((name, ty)),
                ParamKind::Variadic => {
                    if let Type::Array(e) = &ty {
                        ty = Type::clone(e);
                    } else if p.ty.is_some() {
                        return Err(Failure::Dependency);
                    }
                    found.variadic = Some((name, ty));
                }
                ParamKind::Keyword(default) => {
                    if default.is_none() {
                        found.required.push(name.clone());
                    }
                    found.keywords.push((name, ty));
                }
            }
        }
        Ok(found)
    }

    /// What the refinements of an annotation ask of a value (spec 4.7):
    /// the predicate written on it, and those its parts take from the
    /// refined aliases they name. The locals of the scope are what a
    /// predicate written here reads beside `it`.
    pub fn contract_of(&mut self, scope: &Scope, st: &SType) -> Res<Option<Arc<Contract>>> {
        self.contract_in(scope, &AliasArgs::new(), st)
    }

    /// [`Elab::contract_of`] in the body of an alias, whose parameters
    /// stand for what its reference gives them.
    fn contract_in(
        &mut self,
        scope: &Scope,
        args: &AliasArgs,
        st: &SType,
    ) -> Res<Option<Arc<Contract>>> {
        Ok(match &st.kind {
            STypeKind::Refined(held, t, condition) => {
                let inner = self.contract_in(scope, args, t)?;
                let base = self.type_in(scope, args, t)?;
                Some(Arc::new(Contract::Where(Predicate {
                    held: *held,
                    text: self.predicate_text(&scope.module, condition),
                    condition: self.predicate(scope, &base, condition)?,
                    inner,
                    alias: None,
                })))
            }
            STypeKind::Array(t) => self
                .contract_in(scope, args, t)?
                .map(|k| Arc::new(Contract::Array(k))),
            STypeKind::Map(k, t) => {
                // A predicate on a key would be checked nowhere.
                if self.contract_in(scope, args, k)?.is_some() {
                    return fail(
                        ErrorCode::TypeIllformed,
                        &k.span,
                        "a map's key type cannot be refined: check the keys where the map is built",
                    );
                }
                self.contract_in(scope, args, t)?
                    .map(|k| Arc::new(Contract::Map(k)))
            }
            STypeKind::Record(fields) => {
                let mut refined = Vec::new();
                for f in fields {
                    if let Some(k) = self.contract_in(scope, args, &f.ty)? {
                        refined.push((f.name.value.clone(), k));
                    }
                }
                (!refined.is_empty()).then(|| Arc::new(Contract::Record(refined)))
            }
            STypeKind::Union(written) => {
                let mut members = Vec::new();
                for t in written {
                    let k = self.contract_in(scope, args, t)?;
                    // A union is never a member of a union.
                    if let Some(Contract::Union(inner)) = k.as_deref() {
                        members.extend(inner.iter().cloned());
                    } else {
                        let ty = self.type_in(scope, args, t)?;
                        members.extend(ty.members().iter().map(|m| (m.clone(), k.clone())));
                    }
                }
                let refined = members.iter().any(|(_, k)| k.is_some());
                refined.then(|| Arc::new(Contract::Union(members)))
            }
            STypeKind::Named(None, n, given) if given.is_empty() && args.contains_key(n) => {
                args[n].1.clone()
            }
            STypeKind::Named(None, n, given)
                if given.is_empty() && (scope.type_vars.contains(n) || is_infer_var(n)) =>
            {
                None
            }
            STypeKind::Named(q, n, given) => {
                let mut read = Vec::new();
                for t in given {
                    let ty = self.type_in(scope, args, t)?;
                    read.push((ty, self.contract_in(scope, args, t)?));
                }
                self.alias_contract(scope, q.as_ref(), n, read)?
            }
            // What a function or a handle gives is not checked by the
            // type that names it: a function checks its own.
            _ => None,
        })
    }

    fn type_in(&mut self, scope: &Scope, args: &AliasArgs, st: &SType) -> Res<Type> {
        let types: Subst = args
            .iter()
            .map(|(n, (t, _))| (n.clone(), t.clone()))
            .collect();
        Ok(self.type_of(scope, st)?.substitute(&types))
    }

    /// The contract of a reference to an alias, which [`Elab::type_of`]
    /// has checked already.
    fn alias_contract(
        &mut self,
        scope: &Scope,
        qualifier: Option<&Name>,
        n: &Name,
        args: Vec<(Type, Option<Arc<Contract>>)>,
    ) -> Res<Option<Arc<Contract>>> {
        let global = self.global(&scope.module);
        let module = match qualifier {
            None => Some(&scope.module),
            Some(ns) => global.namespaces.get(ns),
        };
        let Some(TypeTarget::Alias(key)) = module.and_then(|m| self.global(m).types.get(n)) else {
            return Ok(None);
        };
        let Some((params, body)) = self.alias_decl(key) else {
            return Ok(None);
        };
        let alias = self.alias(key)?;
        let names = params.iter().map(|p| p.name.value.clone());
        if args.iter().all(|(_, k)| k.is_none()) {
            let types: Subst = names.zip(args.into_iter().map(|(t, _)| t)).collect();
            return Ok(alias
                .contract
                .as_ref()
                .map(|k| Arc::new(k.substitute(&types))));
        }
        // An argument with a contract puts it where the parameter
        // stands. The predicates were checked, and recorded, where the
        // alias is declared.
        let vars: TypeVars = names.clone().map(|v| (v, None)).collect();
        let scope = Scope::of(&key.0).with_type_vars(&vars);
        let args = names.zip(args).collect();
        let contract = self.with_quiet(true, |e| e.contract_in(&scope, &args, body))?;
        Ok(contract.map(|k| named_contract(&key.1, k)))
    }

    /// A predicate as written, on one line, for messages and help.
    fn predicate_text(&self, module: &ModulePath, condition: &Expr) -> Arc<str> {
        let written = match self.program.modules.get(module) {
            Some(m) => condition.span.text(&m.source),
            None => String::new(),
        };
        let words: Vec<&str> = written.split_whitespace().collect();
        if words.is_empty() {
            render_predicate(condition).into()
        } else {
            words.join(" ").into()
        }
    }
}

/// A contract of the body of an alias, its predicate named by the alias,
/// so that a failure says which type the value is not. One that came
/// from another alias keeps the name of that.
fn named_contract(alias: &Name, contract: Arc<Contract>) -> Arc<Contract> {
    match &*contract {
        Contract::Where(p) if p.alias.is_none() => Arc::new(Contract::Where(Predicate {
            alias: Some(alias.clone()),
            ..p.clone()
        })),
        _ => contract,
    }
}

/// A value checked against a contract, if there is one.
pub(crate) fn checked(contract: Option<Arc<Contract>>, what: String, value: Core) -> Core {
    match contract {
        Some(k) => Core::new(value.span.clone(), CoreKind::Check(value, k, what.into())),
        None => value,
    }
}

fn bound_span(bound: &SBound) -> Span {
    match bound {
        SBound::Named(n) => n.span.clone(),
        SBound::Qualified(q, n) => q.span.to(&n.span),
        SBound::Type(t) => t.span.clone(),
        _ => Span::NONE,
    }
}

/// The unqualified type names a written type mentions.
fn mentioned_names(st: &SType) -> Vec<Name> {
    let all = |ts: &[SType]| ts.iter().flat_map(mentioned_names).collect::<Vec<_>>();
    match &st.kind {
        STypeKind::Array(t) | STypeKind::AsyncHandle(t) | STypeKind::Refined(_, t, _) => {
            mentioned_names(t)
        }
        STypeKind::Map(k, t) => [mentioned_names(k), mentioned_names(t)].concat(),
        STypeKind::Record(fields) => fields.iter().flat_map(|f| mentioned_names(&f.ty)).collect(),
        STypeKind::Function(ps, r) => [all(ps), mentioned_names(r)].concat(),
        STypeKind::Named(q, n, args) => {
            let own = q.is_none().then(|| n.clone());
            own.into_iter().chain(all(args)).collect()
        }
        STypeKind::Union(ts) => all(ts),
        _ => vec![],
    }
}

/// A type as it would be written, for a parameter that takes it.
pub(crate) fn type_as_written(span: &Span, t: &Type) -> SType {
    let write = |t: &Type| type_as_written(span, t);
    let boxed = |t: &Type| Box::new(type_as_written(span, t));
    let kind = match t {
        Type::Any => STypeKind::Any,
        Type::Number => STypeKind::Number,
        Type::String => STypeKind::String,
        Type::Bool => STypeKind::Bool,
        Type::Null => STypeKind::Null,
        Type::Void => STypeKind::Void,
        Type::Environment => STypeKind::Environment,
        Type::Runnable => STypeKind::Runnable,
        Type::Array(e) => STypeKind::Array(boxed(e)),
        Type::Map(k, v) => STypeKind::Map(boxed(k), boxed(v)),
        Type::Record(fields) => STypeKind::Record(
            fields
                .iter()
                .map(|(n, f)| SField {
                    name: Spanned::new(span.clone(), n.clone()),
                    optional: f.optional,
                    ty: write(&f.ty),
                })
                .collect(),
        ),
        Type::Async(e) => STypeKind::AsyncHandle(boxed(e)),
        Type::Fun(ps, r) => STypeKind::Function(ps.iter().map(write).collect(), boxed(r)),
        Type::Union(ts) => STypeKind::Union(ts.iter().map(write).collect()),
        Type::Var(v) => STypeKind::Named(None, v.clone(), vec![]),
    };
    SType {
        span: span.clone(),
        kind,
    }
}
