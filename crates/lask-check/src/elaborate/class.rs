//! Classes and instances (spec 4.6): reading them into the class
//! environment, and checking their declarations.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::ast::{
    Decl, DeclKind, Expr, ExprKind, FunctionDecl, InstanceDecl, Param, ParamKind, SBound, SType,
    STypeKind, TypeParam, ValueDecl, function_of_value,
};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;
use lask_syntax::types::{BUILTIN_CLASS_MODULE, Bound, NamedBound, Type, orderable_key};

use super::CoreDecl;
use super::class_env::{ClassEnv, ClassInfo, Instance, MethodInfo, Super, import_closures};
use super::specialize::needs_instance;
use super::state::{Elab, Failure, Res, Scope, bound_map, diag, distinct, fail};
use super::types::type_as_written;
use crate::core::{Core, CoreKind};
use crate::deps::cache::in_cache;
use crate::loader::ModulePath;
use crate::resolve::Key;

/// The mark of the declaration that the default body of a method is.
pub(crate) const DEFAULT: &str = "#default";

/// The key of a method an instance writes, in the module of the
/// instance.
pub(crate) fn instance_method_key(instance: &Instance, method: &str) -> Key {
    let class = &instance.class.1;
    let name = format!("{class}<{}>.{method}", instance.head);
    (instance.module.clone(), name.into())
}

impl Elab<'_> {
    /// A class is written where a bound is, and is no value.
    pub fn not_a_class(&self, span: &Span, name: &Name, key: &Key) -> Res<()> {
        if !self.class_decls.classes.contains_key(key) {
            return Ok(());
        }
        fail(
            ErrorCode::TypeMismatch,
            span,
            format!(
                "'{name}' is a class, which is written as a bound (<T: {name}>), not as a value"
            ),
        )
    }

    /// The declaration that the key of a method names: the method, of
    /// which only the signature counts (true), or, under its name with
    /// [`DEFAULT`], its default body (false).
    pub fn method_decl(&self, key: &Key) -> Option<(bool, Decl)> {
        let (name, is_method) = match key.1.strip_suffix(DEFAULT) {
            Some(name) => (Name::from(name), false),
            None => (key.1.clone(), true),
        };
        let (class, method) = self
            .class_decls
            .methods
            .get(&(key.0.clone(), name.clone()))?;
        let (_, decl) = self.class_decls.classes.get(class)?;
        let body = match &method.default {
            Some(body) => body.clone(),
            None if is_method => Expr::new(method.span.clone(), ExprKind::Null),
            None => return None,
        };
        let kind = DeclKind::Function(FunctionDecl {
            name,
            type_params: vec![TypeParam {
                name: decl.param.name.clone(),
                bound: Some(SBound::Class(class.0.clone(), class.1.clone())),
            }],
            params: method.params.clone(),
            result: Some(method.result.clone()),
            within: None,
            body,
        });
        let span = method.span.clone();
        Some((is_method, Decl { span, kind }))
    }

    /// A method: its signature. Its core never runs, as a reference to
    /// it is to the method of an instance.
    pub fn elab_method(&mut self, module: &ModulePath, decl: &Decl) -> Res<CoreDecl> {
        let DeclKind::Function(FunctionDecl {
            name,
            type_params,
            params,
            result: Some(result),
            ..
        }) = &decl.kind
        else {
            let message = "internal: not a method";
            return fail(ErrorCode::NameUndefined, &decl.span, message);
        };
        let scope = Scope::of(module);
        let vars = self.type_vars_of(&scope, type_params)?;
        let scope = scope.with_type_vars(&vars);
        let params = self.header_params(&scope, params)?;
        let result = self.type_of(&scope, result)?;
        Ok(CoreDecl {
            module: module.clone(),
            name: name.clone(),
            type_vars: vars.iter().map(|(v, _)| v.clone()).collect(),
            ty: Type::fun(
                params
                    .positional
                    .iter()
                    .map(|(_, t)| t.clone())
                    .collect::<Vec<_>>(),
                result,
            ),
            core: Core::new(decl.span.clone(), CoreKind::Null),
            params: Some(params),
            bounds: bound_map(&vars),
        })
    }

    /// Read the classes and instances of the program. Nothing is
    /// reported here: what does not read is left out, and reported by
    /// the check of the class or instance it is in.
    pub fn read_classes(&mut self) {
        let quiet = std::mem::replace(&mut self.st.quiet, true);
        let mut classes: BTreeMap<Key, ClassInfo> = BTreeMap::new();
        let declared: Vec<_> = self
            .class_decls
            .classes
            .iter()
            .map(|(k, (_, c))| (k.clone(), *c))
            .collect();
        for (key, class) in declared {
            let var = class.param.name.value.clone();
            let bound = Bound::Class(self.class_ref(&key));
            let scope = Scope::of(&key.0).with_type_vars(&vec![(var, Some(bound))]);
            let mut methods = Vec::new();
            for m in &class.methods {
                let ty = self.recover(|e| {
                    let params = e.header_types(&scope, &m.params)?;
                    Ok(Type::fun(params, e.type_of(&scope, &m.result)?))
                });
                let info = MethodInfo {
                    params: m.params.clone(),
                    default: m.default.clone(),
                    ty: ty.ok(),
                };
                methods.push((m.name.value.clone(), info));
            }
            let param = class.param.clone();
            classes.insert(key, ClassInfo { param, methods });
        }
        classes.insert(orderable_key(), orderable());
        let mut instances = Vec::new();
        // Dependencies come first, so that of two instances for one type
        // the later is the one reported.
        let program = self.program;
        for path in &program.order {
            for decl in self.decls_of(path) {
                if let DeclKind::Instance(i) = &decl.kind {
                    instances.extend(self.read_instance(&classes, path, &decl.span, i));
                }
            }
        }
        self.st.quiet = quiet;
        let mut methods = BTreeMap::new();
        for i in &instances {
            let Some(class) = classes.get(&i.class) else {
                continue;
            };
            for d in &i.decls {
                if let DeclKind::Function(f) = &d.kind
                    && f.type_params.is_empty()
                    && f.within.is_none()
                {
                    let kind = DeclKind::Function(typed_method(class, i, d, f));
                    let span = d.span.clone();
                    let key = instance_method_key(i, &f.name);
                    methods.insert(key, Arc::new(Decl { span, kind }));
                }
            }
        }
        self.classes = ClassEnv {
            classes,
            instances,
            methods,
            imports: import_closures(program),
        };
    }

    fn read_instance(
        &mut self,
        classes: &BTreeMap<Key, ClassInfo>,
        module: &ModulePath,
        span: &Span,
        i: &InstanceDecl,
    ) -> Option<Arc<Instance>> {
        let class = self.instance_class(module, i).ok()?;
        let read = self.recover(|e| {
            let scope = Scope::of(module);
            let vars = e.type_vars_of(&scope, &i.type_params)?;
            let head = e.type_of(&scope.with_type_vars(&vars), &i.ty)?;
            Ok((vars, head))
        });
        let (params, head) = read.ok()?;
        let methods = classes.get(&class).map_or(&[][..], |c| &c.methods);
        Some(Arc::new(Instance {
            module: module.clone(),
            span: span.clone(),
            head,
            decls: method_functions(methods, &i.methods),
            written_params: i.type_params.clone(),
            params,
            class,
        }))
    }

    /// The class an instance is of: one in scope, or the built-in
    /// `orderable`. The other named bounds are closed classes, whose
    /// instances are the types the language gives them.
    fn instance_class(&self, module: &ModulePath, i: &InstanceDecl) -> Result<Key, String> {
        let class = &i.class.value;
        let qualifier = i.qualifier.as_ref().map(|q| &q.value);
        if qualifier.is_none() {
            match NamedBound::from_text(class) {
                Some(NamedBound::Orderable) => return Ok(orderable_key()),
                Some(named) => {
                    let named = named.text();
                    return Err(format!(
                        "'{named}' is a closed class: its instances are the types the language makes {named}, and no others are declared"
                    ));
                }
                None => {}
            }
        }
        self.class_named(module, qualifier, class)
            .ok_or_else(|| format!("'{}' is not a class", written_class(i)))
    }

    /// Check a class declaration, and the signatures and the default
    /// bodies of its methods.
    pub fn check_class(&mut self, module: &ModulePath, decl: &Decl) -> Res<()> {
        let DeclKind::Class(c) = &decl.kind else {
            return Ok(());
        };
        let key = (module.clone(), c.name.clone());
        if NamedBound::from_text(&c.name).is_some() {
            let message = format!(
                "'{}' is a named bound, which no class can be called",
                c.name
            );
            return fail(ErrorCode::NameDuplicate, &decl.span, message);
        }
        if let Some(SBound::Type(t)) = &c.param.bound {
            return fail(
                ErrorCode::TypeIllformed,
                &t.span,
                "a class's type parameter is bounded by a named bound or by another class, not by a type",
            );
        }
        self.type_vars_of(&Scope::of(module), std::slice::from_ref(&c.param))?;
        if self.is_its_own_super(&key) {
            let message = format!("class '{}' is its own superclass", c.name);
            return fail(ErrorCode::TypeIllformed, &decl.span, message);
        }
        for m in &c.methods {
            if let Some((t, _)) = &m.value_form
                && !matches!(t.kind, STypeKind::Function(..))
            {
                return fail(
                    ErrorCode::TypeIllformed,
                    &t.span,
                    format!(
                        "'{}', written as a value, has the type of a function, written Function<...>",
                        m.name.value
                    ),
                );
            }
        }
        for p in c.methods.iter().flat_map(|m| &m.params) {
            if p.kind != ParamKind::Positional || p.secret || p.ty.is_none() {
                let message = "a method takes positional parameters, each with its type written";
                return fail(ErrorCode::TypeIllformed, &p.span, message);
            }
        }
        // A signature states types, which the method of an instance
        // refines as a function declaration does.
        for t in c.methods.iter().flat_map(|m| &m.params).flat_map(|p| &p.ty) {
            if matches!(t.kind, STypeKind::Refined(..)) {
                return fail(
                    ErrorCode::TypeRefinement,
                    &t.span,
                    "the signature of a method is not refined: refine the parameters of an instance's method",
                );
            }
        }
        let var = &c.param.name.value;
        for m in &c.methods {
            let name = &m.name.value;
            // Without the type parameter in its signature, nothing at a
            // call says which instance a method means.
            if let Some(d) = self.try_demand(&(module.clone(), name.clone()))?
                && !d.ty.vars().contains(var)
            {
                return fail(
                    ErrorCode::TypeIllformed,
                    &m.name.span,
                    format!(
                        "'{name}' does not mention {var} in its parameters or its result, so no call of it can say which instance of {} it means",
                        c.name
                    ),
                );
            }
            if m.default.is_some() {
                self.try_demand(&(module.clone(), format!("{name}{DEFAULT}").into()))?;
            }
        }
        Ok(())
    }

    fn is_its_own_super(&self, class: &Key) -> bool {
        let mut at = class.clone();
        for _ in 0..16 {
            match self.class_super(&at) {
                Some(Super::Class(next)) if next == *class => return true,
                Some(Super::Class(next)) => at = next,
                _ => return false,
            }
        }
        false
    }

    /// A type parameter with a bound that an instance is to be found for
    /// appears in the type of the declaration. Otherwise nothing at a
    /// call determines it.
    pub fn check_class_vars_used(&mut self, module: &ModulePath, decl: &Decl) -> Res<()> {
        let (name, type_params) = match &decl.kind {
            DeclKind::Function(f) => (&f.name, &f.type_params),
            DeclKind::Value(ValueDecl { name, body, .. }) => match &*body.kind {
                ExprKind::Lambda(l) => (name, &l.type_params),
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        if type_params.is_empty() {
            return Ok(());
        }
        let Some(d) = self.try_demand(&(module.clone(), name.clone()))? else {
            return Ok(());
        };
        let mut used = d.ty.vars();
        let keywords = d.params.iter().flat_map(|p| &p.keywords);
        used.extend(keywords.flat_map(|(_, t)| t.vars()));
        for p in type_params.iter().filter(|p| p.bound.is_some()) {
            let Spanned { span, value: v } = &p.name;
            if let Some(b) = d.bounds.get(v)
                && needs_instance(b)
                && !used.contains(v)
            {
                return fail(
                    ErrorCode::TypeIllformed,
                    span,
                    format!(
                        "type parameter '{v}' is bounded by {b}, and appears in no parameter or result type of '{name}', so no call can say which instance it means"
                    ),
                );
            }
        }
        Ok(())
    }

    /// Check an instance declaration: its class and its type, where it
    /// may be declared, that it is the only one, its superclass, and its
    /// methods against the signatures of the class.
    pub fn check_instance(&mut self, module: &ModulePath, decl: &Decl) -> Res<()> {
        let DeclKind::Instance(i) = &decl.kind else {
            return Ok(());
        };
        let class = self.instance_class(module, i).map_err(|message| {
            let closed = i.qualifier.is_none() && NamedBound::from_text(&i.class.value).is_some();
            let code = if closed {
                ErrorCode::TypeInstance
            } else {
                ErrorCode::NameUndefined
            };
            Failure::from(diag(code, &i.class.span, message))
        })?;
        let Some(info) = self.classes.classes.get(&class).cloned() else {
            return Err(Failure::Dependency);
        };
        let scope = Scope::of(module);
        let vars = self.type_vars_of(&scope, &i.type_params)?;
        let scope = scope.with_type_vars(&vars);
        let head = self.type_of(&scope, &i.ty)?;
        check_head(&i.ty.span, &head, vars.iter().map(|(v, _)| v))?;
        self.check_instance_place(&scope, decl, i, &class, &head)?;
        let display = display_instance(i);
        let methods = &info.methods;
        let decls = method_functions(methods, &i.methods);
        for d in &decls {
            check_method_shape(&info, d)?;
        }
        let names: Vec<&Name> = decls.iter().filter_map(value_name).collect();
        if let Some(n) = distinct(&names)
            .into_iter()
            .find(|n| names.iter().filter(|m| m == n).count() > 1)
        {
            let message = format!("the instance {display} defines '{n}' more than once");
            return fail(ErrorCode::NameDuplicate, &decl.span, message);
        }
        let missing: Vec<String> = methods
            .iter()
            .filter(|(m, info)| info.default.is_none() && !names.contains(&m))
            .map(|(m, _)| format!("'{m}'"))
            .collect();
        if !missing.is_empty() {
            return fail(
                ErrorCode::TypeInstance,
                &decl.span,
                format!(
                    "the instance {display} does not define {}, which {} has no default for",
                    missing.join(", "),
                    written_class(i)
                ),
            );
        }
        let instance = Instance {
            module: module.clone(),
            span: decl.span.clone(),
            class,
            head: head.clone(),
            decls,
            written_params: i.type_params.clone(),
            params: vars,
        };
        let at = BTreeMap::from([(info.param.name.value.clone(), head)]);
        for d in &instance.decls {
            let DeclKind::Function(f) = &d.kind else {
                continue;
            };
            let Some(method) = info.method(&f.name) else {
                continue;
            };
            let found = self.try_demand(&instance_method_key(&instance, &f.name))?;
            if let (Some(found), Some(expected)) = (found, &method.ty) {
                let expected = expected.substitute(&at);
                if found.ty != expected {
                    let message = format!(
                        "'{}' of {display} has to have the type the class gives it",
                        f.name
                    );
                    return Err(diag(ErrorCode::TypeMismatch, &d.span, message)
                        .expected_actual(expected.to_string(), found.ty.to_string())
                        .into());
                }
            }
        }
        Ok(())
    }

    /// Whether an instance may be where it is, and what it needs there.
    fn check_instance_place(
        &mut self,
        scope: &Scope,
        decl: &Decl,
        i: &InstanceDecl,
        class: &Key,
        head: &Type,
    ) -> Res<()> {
        let module = &scope.module;
        let written = written_class(i);
        let display = display_instance(i);
        // A dependency cannot declare one for the class of another.
        if *module != class.0 && in_cache(&self.program.cache_dir, module).is_some() {
            return fail(
                ErrorCode::TypeInstance,
                &decl.span,
                format!(
                    "an instance of '{written}' is declared in the module of the class or in the project, not in a dependency"
                ),
            );
        }
        if *class == orderable_key() && head.is_orderable() {
            return fail(
                ErrorCode::NameDuplicate,
                &decl.span,
                format!(
                    "{head} is orderable by the language, which is its one instance of orderable"
                ),
            );
        }
        // Of two instances with a type in common, the one later in the
        // order of the modules is reported.
        let vars: Vec<Name> = i.type_params.iter().map(|p| p.name.value.clone()).collect();
        let first = self
            .classes
            .instances
            .iter()
            .find(|o| o.class == *class && o.overlaps(&vars, head));
        if let Some(other) = first
            && (&other.module, &other.span) != (module, &decl.span)
        {
            let at = match &other.span.0 {
                Some(r) => format!("{}:{}", r.file, r.start.line),
                None => "another module".into(),
            };
            let message = format!(
                "duplicate instance {display}: a type has one instance of a class, and this one is for a type that another is for"
            );
            return Err(diag(ErrorCode::NameDuplicate, &decl.span, message)
                .note(format!("the other is at {at}"))
                .into());
        }
        let message = match self.class_super(class) {
            Some(Super::Named(named)) if !self.holds_at(scope, module, named, head) => {
                let named = named.text();
                format!("'{written}' is a class of {named} types, and {head} is not {named}")
            }
            Some(Super::Class(above))
                if self
                    .instance_match(scope, Some(module), &above, head)
                    .is_none() =>
            {
                format!(
                    "an instance {display} needs an instance {}<{}> in effect here",
                    above.1, i.ty
                )
            }
            _ => return Ok(()),
        };
        fail(ErrorCode::TypeInstance, &decl.span, message)
    }
}

/// An instance is for a type with a shape, in which each of its type
/// parameters stands for a part.
fn check_head<'n>(span: &Span, head: &Type, mut vars: impl Iterator<Item = &'n Name>) -> Res<()> {
    fn var_in_union(t: &Type) -> bool {
        match t {
            Type::Union(ms) => ms.iter().any(|m| !m.is_ground()),
            Type::Map(_, v) => var_in_union(v),
            t => t.parts().into_iter().any(var_in_union),
        }
    }
    let present = head.vars();
    let message = if matches!(head, Type::Any | Type::Void) || !head.is_well_formed() {
        format!(
            "there is no instance for {head}: an instance is for a type other than Any and Void"
        )
    } else if matches!(head, Type::Var(_)) {
        "an instance is for a type that is more than a type parameter".into()
    } else if let Some(v) = vars.find(|v| !present.contains(v)) {
        format!(
            "the type parameter '{v}' of the instance is not in its type, so nothing says what it is"
        )
    } else if var_in_union(head) {
        "a type parameter of an instance is not a member of a union: its type matches a type part by part".into()
    } else {
        return Ok(());
    };
    fail(ErrorCode::TypeIllformed, span, message)
}

/// Whether a method of an instance is written as one of its class.
fn check_method_shape(class: &ClassInfo, decl: &Decl) -> Res<()> {
    let Some(name) = value_name(decl) else {
        return Ok(());
    };
    let Some(method) = class.method(name) else {
        let message = format!("the class has no method '{name}'");
        return Err(diag(ErrorCode::NameUndefined, &decl.span, message)
            .suggesting(name, class.methods.iter().map(|(m, _)| m))
            .into());
    };
    let illformed = |span: &Span, message: String| fail(ErrorCode::TypeIllformed, span, message);
    match &decl.kind {
        DeclKind::Value(v) if v.secret => illformed(
            &decl.span,
            format!("'{name}' is a method, which is no secret binding"),
        ),
        DeclKind::Value(ValueDecl { ty: Some(t), .. }) => illformed(
            &t.span,
            format!("'{name}', written as a value, has the type of a function, written Function<...>"),
        ),
        DeclKind::Function(f) if !f.type_params.is_empty() => illformed(
            &decl.span,
            "a method of an instance declares no type parameters: the class gives its types".into(),
        ),
        DeclKind::Function(f) if f.within.is_some() => illformed(
            &decl.span,
            "a method of an instance takes the access constraint of its module; it writes no within of its own".into(),
        ),
        DeclKind::Function(f)
            if f.params.iter().any(|p| p.kind != ParamKind::Positional)
                || f.params.len() != method.params.len() =>
        {
            fail(
                ErrorCode::TypeArity,
                &decl.span,
                format!(
                    "'{name}' takes the {} positional parameters the class gives it",
                    method.params.len()
                ),
            )
        }
        _ => Ok(()),
    }
}

fn value_name(decl: &Decl) -> Option<&Name> {
    match &decl.kind {
        DeclKind::Value(v) => Some(&v.name),
        DeclKind::Function(f) => Some(&f.name),
        _ => None,
    }
}

fn written_class(i: &InstanceDecl) -> String {
    match &i.qualifier {
        Some(q) => format!("{}.{}", q.value, i.class.value),
        None => i.class.value.to_string(),
    }
}

fn display_instance(i: &InstanceDecl) -> String {
    format!("{}<{}>", written_class(i), i.ty)
}

/// A method written in an instance, with the types the class gives it
/// written in where it leaves them out.
fn typed_method(class: &ClassInfo, i: &Instance, decl: &Decl, f: &FunctionDecl) -> FunctionDecl {
    let Some(Type::Fun(params, result)) = class.method(&f.name).and_then(|m| m.ty.as_ref()) else {
        return f.clone();
    };
    if params.len() != f.params.len() {
        return f.clone();
    }
    let at = BTreeMap::from([(class.param.name.value.clone(), i.head.clone())]);
    let mut typed = f.clone();
    typed.type_params = i.written_params.clone();
    for (p, t) in typed.params.iter_mut().zip(params.iter()) {
        if p.kind == ParamKind::Positional && p.ty.is_none() {
            p.ty = Some(type_as_written(&p.span, &t.substitute(&at)));
        }
    }
    typed
        .result
        .get_or_insert_with(|| type_as_written(&decl.span, &result.substitute(&at)));
    typed
}

/// The methods of an instance, each as a function declaration. One
/// written as a value, `m = e` or `m: Function<A, R> = e`, has the
/// parameters of the signature of the class, or of its own type, and its
/// body applies `e` to them. One that names no method of the class, is
/// marked secret or has a type that is no function's is left as it is,
/// for the check of the instance to report.
fn method_functions(methods: &[(Name, MethodInfo)], decls: &[Decl]) -> Vec<Decl> {
    let as_function = |decl: &Decl| -> Option<Decl> {
        let DeclKind::Value(v) = &decl.kind else {
            return None;
        };
        let (_, method) = methods.iter().find(|(n, _)| *n == v.name)?;
        if v.secret {
            return None;
        }
        let (types, result): (Vec<Option<SType>>, _) = match &v.ty {
            None => (vec![None; method.params.len()], None),
            Some(SType {
                kind: STypeKind::Function(ps, r),
                ..
            }) => (ps.iter().cloned().map(Some).collect(), Some((**r).clone())),
            Some(_) => return None,
        };
        let (mut params, body) = function_of_value(types.len(), &v.body);
        for (p, t) in params.iter_mut().zip(types) {
            p.ty = t;
        }
        let kind = DeclKind::Function(FunctionDecl {
            name: v.name.clone(),
            type_params: vec![],
            params,
            result,
            within: v.within.clone(),
            body,
        });
        let span = decl.span.clone();
        Some(Decl { span, kind })
    };
    decls
        .iter()
        .map(|d| as_function(d).unwrap_or_else(|| d.clone()))
        .collect()
}

/// The built-in class `orderable`: its method is `compare`, and its
/// instances that the language has are Number and String.
fn orderable() -> ClassInfo {
    let named = |n: &str| Spanned::new(Span::NONE, Name::from(n));
    let var = SType {
        span: Span::NONE,
        kind: STypeKind::Named(None, "T".into(), vec![]),
    };
    let param = |name: &str| Param {
        span: Span::NONE,
        kind: ParamKind::Positional,
        name: name.into(),
        secret: false,
        ty: Some(var.clone()),
    };
    debug_assert_eq!(&*orderable_key().0, BUILTIN_CLASS_MODULE);
    ClassInfo {
        param: TypeParam {
            name: named("T"),
            bound: Some(SBound::Named(named("comparable"))),
        },
        methods: vec![(
            "compare".into(),
            MethodInfo {
                params: vec![param("a"), param("b")],
                default: None,
                ty: Some(Type::fun(
                    vec![Type::var("T"), Type::var("T")],
                    Type::Number,
                )),
            },
        )],
    }
}
