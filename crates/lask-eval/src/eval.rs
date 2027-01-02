//! Evaluation of the core language (spec chapter 8).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use lask_check::builtins::STDIN;
use lask_check::core::{
    BinaryOp, Contract, Core, CoreKind, CorePart, CoreStmt, IndexKind, Lambda, VarRef,
};
use lask_check::elaborate::CoreProgram;
use lask_check::resolve::Key;
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use lask_syntax::number::Number;
use lask_syntax::span::Span;
use lask_syntax::token::Name;

use crate::builtins;
use crate::cast::{cast, matches};
use crate::events::{Event, EventKind, SpanId, TraceId, new_span_id, new_trace_id, summary};
use crate::guard::{Bound, Guard};
use crate::host::{Host, Use};
use crate::json::function_ref;
use crate::secrets::Secrets;
use crate::started::Started;
use crate::task::{Evaluated, Stop, Task};
use crate::value::{Closure, EnvValue, Failure, Map, MapKey, Scope, Value, shown_briefly};

/// A run of a program: what every computation of it shares.
pub struct Run {
    pub program: Arc<CoreProgram>,
    pub host: Arc<dyn Host>,
    /// The values masked in what the run writes out (spec 12.8).
    pub secrets: Arc<Secrets>,
    pub trace: TraceId,
    /// The span of the run itself, in which its first call is made.
    pub root: Option<SpanId>,
    pub started: Started,
    /// The standard input (spec 11.8).
    stdin: Arc<str>,
    /// The top-level values evaluated so far.
    values: Mutex<BTreeMap<Key, Value>>,
    /// The terms of the constraints that cover the code of each
    /// declaration (spec 10.11): its module's and its own.
    bounds: BTreeMap<Key, Vec<Bound>>,
    /// The steps left to an evaluation that is bounded (10.11): one for
    /// each expression, and for each element or character of what an
    /// interpolation or a built-in makes.
    steps: Option<AtomicI64>,
}

impl Run {
    pub fn new(program: Arc<CoreProgram>, host: Arc<dyn Host>) -> Run {
        Run {
            program,
            host,
            secrets: Arc::default(),
            trace: new_trace_id(),
            root: None,
            started: Started::default(),
            stdin: "".into(),
            values: Mutex::default(),
            bounds: BTreeMap::new(),
            steps: None,
        }
    }

    /// The trace it is in, and the span of the run.
    pub fn in_trace(self, trace: TraceId, root: SpanId) -> Run {
        Run {
            trace,
            root: Some(root),
            ..self
        }
    }

    pub fn with_stdin(self, stdin: impl Into<Arc<str>>) -> Run {
        Run {
            stdin: stdin.into(),
            ..self
        }
    }

    pub fn with_bounds(self, bounds: BTreeMap<Key, Vec<Bound>>) -> Run {
        Run { bounds, ..self }
    }

    pub fn with_steps(self, steps: i64) -> Run {
        Run {
            steps: Some(AtomicI64::new(steps)),
            ..self
        }
    }
}

/// Evaluates code of a run, in the computation that `task` is.
#[derive(Clone)]
pub struct Evaluator<'t> {
    pub task: &'t Task,
    pub run: Arc<Run>,
    /// What covers the code.
    guard: Guard,
    /// The call it is in (spec 12.10), or none in no call, and where
    /// nothing observes the run.
    span: Option<SpanId>,
    /// The top-level declaration whose code it is, which owns the lambdas
    /// it writes.
    owner: Option<Key>,
}

/// An evaluator without the computation it is in.
pub struct Detached {
    run: Arc<Run>,
    guard: Guard,
    span: Option<SpanId>,
    owner: Option<Key>,
}

impl Detached {
    pub fn attached(self, task: &Task) -> Evaluator<'_> {
        Evaluator {
            task,
            run: self.run,
            guard: self.guard,
            span: self.span,
            owner: self.owner,
        }
    }
}

/// An argument given to a keyword parameter.
pub type Keyword = (Name, Value);

/// The part of a value that breaks a contract.
struct Violation {
    path: Vec<String>,
    /// The refined type, if it has a name, and its predicate. None when
    /// the value satisfies no member of a union.
    predicate: Option<(Option<Name>, Arc<str>)>,
    value: Value,
}

fn internal(message: impl std::fmt::Display) -> Stop {
    Failure::runtime(
        ErrorCode::RuntimeAccess,
        format!("internal error: {message}"),
    )
    .into()
}

fn access(message: impl Into<Arc<str>>) -> Stop {
    Failure::runtime(ErrorCode::RuntimeAccess, message).into()
}

/// The result of an operation, when it is in the range of `Number`.
pub fn in_range(operation: &str, n: Number) -> Result<Number, Failure> {
    n.fit().ok_or_else(|| {
        Failure::domain(format!(
            "the result of {operation} is outside the range of Number (about 1.8e308)"
        ))
    })
}

impl<'t> Evaluator<'t> {
    pub fn new(task: &'t Task, run: Arc<Run>) -> Evaluator<'t> {
        Evaluator {
            task,
            span: run.root.clone(),
            run,
            guard: Guard::default(),
            owner: None,
        }
    }

    /// What another computation needs to go on with this code.
    pub fn detached(&self) -> Detached {
        Detached {
            run: self.run.clone(),
            guard: self.guard.clone(),
            span: self.span.clone(),
            owner: self.owner.clone(),
        }
    }

    /// The use of the host that the code makes.
    pub fn using(&self) -> Use<'_> {
        Use {
            task: self.task,
            guard: &self.guard,
            span: self.span.as_ref(),
            secrets: &self.run.secrets,
        }
    }

    /// Write a line to the execution log.
    pub fn log(&self, line: &str) {
        self.run.host.log(self.span.as_ref(), line);
    }

    fn spend(&self, steps: i64) -> Evaluated<()> {
        match &self.run.steps {
            Some(left) if left.fetch_sub(steps, Ordering::Relaxed) < steps => Err(Stop::OutOfSteps),
            _ => Ok(()),
        }
    }

    /// The value of a top-level declaration, evaluated once, when it is
    /// first needed.
    pub fn top(&self, key: &Key) -> Evaluated {
        let values = || {
            self.run
                .values
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if let Some(value) = values().get(key) {
            return Ok(value.clone());
        }
        let Some(decl) = self.run.program.decls.get(key) else {
            return Err(internal(format!(
                "missing declaration {}: {}",
                key.0, key.1
            )));
        };
        let core = decl.core.clone();
        let value = self.entering(key, None).eval(&Scope::default(), &core)?;
        values().insert(key.clone(), value.clone());
        Ok(value)
    }

    /// The evaluator of the code of a top-level declaration, called from
    /// this code (spec 10.11): the constraints that cover either cover it.
    fn entering(&self, key: &Key, function: Option<&Name>) -> Evaluator<'t> {
        let bounds = self.run.bounds.get(key).map_or(&[][..], Vec::as_slice);
        Evaluator {
            owner: Some(key.clone()),
            guard: self.guard.entering(bounds, function),
            ..self.clone()
        }
    }

    pub fn eval(&self, scope: &Scope, core: &Core) -> Evaluated {
        self.task.check()?;
        self.spend(1)?;
        // A failure of these comes out of this expression, unless it is
        // at one inside (spec 12.4).
        let is_placed = match &*core.kind {
            CoreKind::Call(..)
            | CoreKind::Index(..)
            | CoreKind::Await(_)
            | CoreKind::Runnable(..)
            | CoreKind::Cast(..)
            | CoreKind::Check(..)
            | CoreKind::Binary(BinaryOp::Div, ..) => true,
            CoreKind::Null => return Ok(Value::Null),
            CoreKind::Bool(b) => return Ok((*b).into()),
            CoreKind::Number(n) => return Ok(n.clone().into()),
            CoreKind::Text(s) => return Ok(s.clone().into()),
            CoreKind::Var(name) => return self.variable(scope, name),
            _ => false,
        };
        let result = crate::deep(|| self.node(scope, core));
        if is_placed {
            result.map_err(|stop| placed(stop, &core.span))
        } else {
            result
        }
    }

    fn variable(&self, scope: &Scope, name: &VarRef) -> Evaluated {
        match name {
            VarRef::Local(name) => match scope.get(name) {
                Some(value) => Ok(value.clone()),
                None => Err(internal(format!("unbound local: {name}"))),
            },
            VarRef::Top(key) => self.top(key),
            VarRef::Builtin(name) if **name == *STDIN => Ok(self.run.stdin.clone().into()),
            VarRef::Builtin(name) => Ok(Value::Builtin(name.clone())),
            VarRef::Instance(key, _) => {
                Err(internal(format!("unspecialized reference to {}", key.1)))
            }
        }
    }

    fn all(&self, scope: &Scope, cores: &[Core]) -> Evaluated<Vec<Value>> {
        cores.iter().map(|core| self.eval(scope, core)).collect()
    }

    fn named(&self, scope: &Scope, cores: &[(Name, Core)]) -> Evaluated<Vec<Keyword>> {
        cores
            .iter()
            .map(|(name, core)| Ok((name.clone(), self.eval(scope, core)?)))
            .collect()
    }

    fn truth(&self, scope: &Scope, core: &Core) -> Evaluated<bool> {
        match self.eval(scope, core)? {
            Value::Bool(b) => Ok(b),
            _ => Err(internal("a condition is not a Bool")),
        }
    }

    fn node(&self, scope: &Scope, core: &Core) -> Evaluated {
        match &*core.kind {
            CoreKind::Null
            | CoreKind::Bool(_)
            | CoreKind::Number(_)
            | CoreKind::Text(_)
            | CoreKind::Var(_) => self.eval(scope, core),
            CoreKind::Concat(parts) => {
                let mut text = String::new();
                for part in parts {
                    match part {
                        CorePart::Text(s) => text.push_str(s),
                        CorePart::Expr(e) => text.push_str(&self.eval(scope, e)?.interpolated()),
                    }
                }
                if self.run.steps.is_some() {
                    self.spend(text.chars().count() as i64)?;
                }
                Ok(text.into())
            }
            CoreKind::Array(items) => Ok(self.all(scope, items)?.into()),
            CoreKind::Map(entries) => Ok(Value::string_map(self.named(scope, entries)?)),
            CoreKind::Record(fields) => Ok(Value::record(self.named(scope, fields)?)),
            CoreKind::Lambda(lambda) => Ok(Value::Closure(Arc::new(Closure {
                lambda: lambda.clone(),
                scope: scope.clone(),
                owner: self.owner.clone(),
            }))),
            CoreKind::Call(function, positional, keywords) => {
                let called = self.eval(scope, function)?;
                let positional = self.all(scope, positional)?;
                let keywords = self.named(scope, keywords)?;
                self.apply_with(self.is_by_name(function), &called, positional, keywords)
            }
            CoreKind::Dot(record, field) => match self.eval(scope, record)? {
                // Only an optional field may be missing (spec 4.2), which
                // reads as null (6.8).
                Value::Record(fields) => Ok(fields.get(field).cloned().unwrap_or(Value::Null)),
                _ => Err(internal("field access on a non-record")),
            },
            CoreKind::Index(kind, container, index) => {
                let container = self.eval(scope, container)?;
                let index = self.eval(scope, index)?;
                index_into(*kind, &container, &index)
            }
            CoreKind::If(condition, yes, no) => {
                let branch = if self.truth(scope, condition)? {
                    yes
                } else {
                    no
                };
                self.eval(scope, branch)
            }
            CoreKind::And(a, b) => {
                let both = self.truth(scope, a)? && self.truth(scope, b)?;
                Ok(both.into())
            }
            CoreKind::Or(a, b) => {
                let either = self.truth(scope, a)? || self.truth(scope, b)?;
                Ok(either.into())
            }
            CoreKind::Not(a) => Ok((!self.truth(scope, a)?).into()),
            CoreKind::Binary(op, a, b) => {
                let a = self.eval(scope, a)?;
                let b = self.eval(scope, b)?;
                binary(*op, &a, &b)
            }
            CoreKind::Do(statements) => {
                let mut scope = scope.clone();
                let mut last = Value::Void;
                for statement in statements {
                    last = self.eval(&scope, statement.expr())?;
                    if let CoreStmt::Bind(name, _) = statement {
                        scope = scope.with(name.clone(), last.clone());
                    }
                }
                Ok(last)
            }
            CoreKind::Await(handle) => match self.eval(scope, handle)? {
                Value::Async(handle) => {
                    self.run.started.consumed(&handle);
                    // Its failure is as it was, as if it had run in place
                    // (spec 6.3, 8.6).
                    self.task.result(&handle)
                }
                _ => Err(internal("await on a non-handle")),
            },
            CoreKind::Env(kind, params) => {
                let params = self.named(scope, params)?;
                // An option given null is not set (spec 8.8), so that the
                // environment equals one written without it.
                let is_set = |(_, value): &Keyword| !matches!(value, Value::Null);
                Ok(Value::from(EnvValue {
                    kind: (*kind).into(),
                    params: params.into_iter().filter(is_set).collect(),
                }))
            }
            CoreKind::Runnable(env, options) => {
                let env = self.eval(scope, env)?;
                let options = self.named(scope, options)?;
                match env {
                    Value::Env(env) => Ok(Value::from(env.with_options(options)?)),
                    _ => Err(internal("runnable of a non-environment")),
                }
            }
            CoreKind::Cast(value, ty) => {
                let value = self.eval(scope, value)?;
                cast(ty, &value).map_err(|mismatch| {
                    let message = format!("cast failed{mismatch}");
                    Failure::runtime(ErrorCode::RuntimeCast, message).into()
                })
            }
            CoreKind::IsType(value, ty) => Ok(matches(ty, &self.eval(scope, value)?).into()),
            CoreKind::Check(value, contract, what) => {
                let value = self.eval(scope, value)?;
                self.check_contract(scope, || what.to_string(), contract, &value, false)?;
                Ok(value)
            }
            CoreKind::Holds(value, contract) => {
                let value = self.eval(scope, value)?;
                Ok(self.violation(scope, contract, &value)?.is_none().into())
            }
        }
    }

    /// Whether the parameters of a function are known where it is called
    /// (spec 7.5): those of a declaration, or of a lambda called where it
    /// is written. A declaration that holds a function made elsewhere has
    /// none.
    fn is_by_name(&self, function: &Core) -> bool {
        match &*function.kind {
            CoreKind::Lambda(_) => true,
            CoreKind::Var(VarRef::Top(key)) => {
                let decl = self.run.program.decls.get(key);
                decl.is_some_and(|d| d.params.is_some())
            }
            _ => false,
        }
    }

    /// Call a function value. A variadic parameter is one parameter of
    /// its type, an array, and is given as one argument (spec 6.1, 7.5).
    pub fn apply(&self, function: &Value, arguments: Vec<Value>) -> Evaluated {
        self.apply_with(false, function, arguments, Vec::new())
    }

    /// Call a declaration by its name: the arguments past the positional
    /// parameters are collected into the variadic one (spec 7.5).
    pub fn apply_declared(
        &self,
        function: &Value,
        arguments: Vec<Value>,
        keywords: Vec<Keyword>,
    ) -> Evaluated {
        self.apply_with(true, function, arguments, keywords)
    }

    fn apply_with(
        &self,
        collects: bool,
        function: &Value,
        arguments: Vec<Value>,
        keywords: Vec<Keyword>,
    ) -> Evaluated {
        match function {
            Value::Closure(closure) => self.call(closure, collects, arguments, keywords),
            Value::Builtin(name) => self.call_builtin(name, &arguments),
            other => Err(access(format!(
                "cannot call a value of type {}",
                other.type_name()
            ))),
        }
    }

    fn call_builtin(&self, name: &str, arguments: &[Value]) -> Evaluated {
        if self.run.steps.is_none() {
            return builtins::call(self, name, arguments);
        }
        // What is made from a count is charged for before it is made, so
        // that a bounded evaluation never makes more than its bound.
        let before = builtins::size_from_arguments(name, arguments);
        self.spend(before)?;
        let value = builtins::call(self, name, arguments)?;
        if before == 0 {
            self.spend(match &value {
                Value::String(s) => s.chars().count() as i64,
                Value::Array(items) => items.len() as i64,
                Value::Map(map) => map.len() as i64,
                _ => 0,
            })?;
        }
        Ok(value)
    }

    /// Call a function (spec 8.3). Around a declared one, its events are
    /// emitted and its span is open (12.5, 12.10); and a failure out of
    /// either kind gets a stack frame (12.4).
    fn call(
        &self,
        closure: &Closure,
        collects: bool,
        arguments: Vec<Value>,
        keywords: Vec<Keyword>,
    ) -> Evaluated {
        let lambda = &closure.lambda;
        let is_declared = !lambda.name.starts_with('<');
        let function = is_declared.then_some(&lambda.name);
        let mut inner = match &closure.owner {
            Some(owner) => self.entering(owner, function),
            None => self.clone(),
        };
        let is_observed = is_declared && self.run.host.is_observed();
        if is_observed {
            inner.span = Some(new_span_id());
            let arguments = Value::Array(arguments.as_slice().into());
            inner.emit(self, lambda, EventKind::Call, &arguments);
        }
        let result = inner
            .bind(closure, collects, arguments, keywords)
            .and_then(|scope| inner.eval(&scope, &lambda.body));
        match result {
            Ok(value) => {
                if is_observed {
                    inner.emit(self, lambda, EventKind::Return, &value);
                }
                Ok(value)
            }
            Err(Stop::Failed(mut failure)) => {
                // Also when it is caught further out (spec 12.5).
                if is_observed {
                    inner.emit(self, lambda, EventKind::Fail, &failure.error);
                }
                let frame = stack_frame(lambda, failure.at.as_ref());
                failure.push_frame(frame);
                Err(Stop::Failed(failure))
            }
            Err(stop) => Err(stop),
        }
    }

    /// Emit an event of the call this is the inside of, made from
    /// `caller`. A secret given to a function would be in its event, so
    /// the payload is masked (spec 12.8).
    fn emit(&self, caller: &Evaluator, lambda: &Lambda, kind: EventKind, payload: &Value) {
        if let Some(span) = &self.span {
            self.run.host.event(Event {
                kind,
                trace: self.run.trace.clone(),
                time: SystemTime::now(),
                function: function_ref(lambda),
                payload: self.masked_summary(payload),
                span: span.clone(),
                parent: caller.span.clone(),
            });
        }
    }

    pub fn masked_summary(&self, value: &Value) -> Json {
        self.run.secrets.mask_json(&summary(value))
    }

    /// The scope of a function's body (spec 8.3): its positional
    /// parameters, the variadic one, and the keyword parameters in order,
    /// a default being evaluated where those before it are bound.
    fn bind(
        &self,
        closure: &Closure,
        collects: bool,
        arguments: Vec<Value>,
        mut keywords: Vec<Keyword>,
    ) -> Evaluated<Scope> {
        let lambda = &closure.lambda;
        if arguments.len() < lambda.positional.len() {
            return Err(access(format!("not enough arguments for {}", lambda.name)));
        }
        let mut scope = closure.scope.clone();
        let mut arguments = arguments.into_iter();
        for (name, value) in lambda.positional.iter().zip(arguments.by_ref()) {
            scope = scope.with(name.clone(), value);
        }
        let mut extra: Vec<Value> = arguments.collect();
        if let Some(name) = &lambda.variadic {
            let value = if collects {
                Value::from(extra)
            } else if extra.len() == 1 {
                extra.remove(0)
            } else {
                return Err(access(format!(
                    "expected one array for '{name}' of {}",
                    lambda.name
                )));
            };
            scope = scope.with(name.clone(), value);
        } else if !extra.is_empty() {
            return Err(access(format!("too many arguments for {}", lambda.name)));
        }
        for (name, default) in &lambda.keywords {
            let given = keywords.iter().position(|(given, _)| given == name);
            let value = match (given, default) {
                (Some(i), _) => keywords.swap_remove(i).1,
                (None, Some(default)) => self.eval(&scope, default)?,
                // The checker sees to it at every call it knows of (7.5).
                (None, None) => {
                    return Err(access(format!(
                        "missing keyword argument '{name}' for {}",
                        lambda.name
                    )));
                }
            };
            scope = scope.with(name.clone(), value);
        }
        // Checked once all are bound, since a predicate may read the
        // parameters declared before its own (spec 4.7).
        for check in &lambda.checks {
            if let Some(value) = scope.get(&check.name) {
                let what = || format!("parameter '{}' of {}", check.name, shown_name(lambda));
                self.check_contract(&scope, what, &check.contract, value, check.secret)?;
            }
        }
        Ok(scope)
    }

    /// Hold a value to a contract (spec 4.7). The failure names what was
    /// checked, the predicate and the value, which is masked (12.8), and
    /// not shown at all for a parameter that is a secret: its text is
    /// registered only by the body.
    fn check_contract(
        &self,
        scope: &Scope,
        what: impl Fn() -> String,
        contract: &Contract,
        value: &Value,
        is_secret: bool,
    ) -> Evaluated<()> {
        let Some(violation) = self.violation(scope, contract, value)? else {
            return Ok(());
        };
        let mut place = String::new();
        for part in &violation.path {
            if !place.is_empty() && !part.starts_with('[') {
                place.push('.');
            }
            place.push_str(part);
        }
        if !place.is_empty() {
            place.insert_str(0, " at ");
        }
        let shown = if is_secret {
            "<secret>".to_string()
        } else {
            self.run.secrets.mask(&shown_briefly(&violation.value))
        };
        let why = match violation.predicate {
            None => "does not satisfy any member of its type".to_string(),
            Some((None, predicate)) => format!("does not satisfy '{predicate}'"),
            Some((Some(name), predicate)) => format!(
                "is not {} {name} (it does not satisfy '{predicate}')",
                indefinite_article(&name)
            ),
        };
        let what = what();
        Err(Failure::runtime(
            ErrorCode::RuntimeRefinement,
            format!("{what}{place} is {shown}, which {why}"),
        )
        .into())
    }

    /// The first part of a value that breaks a contract. A part of a kind
    /// the contract is not about, which only a value of another type can
    /// be, is not checked: what checks the type says so.
    fn violation(
        &self,
        scope: &Scope,
        contract: &Contract,
        value: &Value,
    ) -> Evaluated<Option<Violation>> {
        // The parts of a value, each with the contract it is under.
        let first_of = |parts: &mut dyn Iterator<Item = (String, &Contract, &Value)>| {
            for (name, contract, value) in parts {
                if let Some(mut violation) = self.violation(scope, contract, value)? {
                    violation.path.insert(0, name);
                    return Ok(Some(violation));
                }
            }
            Ok(None)
        };
        match (contract, value) {
            (Contract::Where(predicate), _) => {
                if let Some(inner) = &predicate.inner
                    && let Some(violation) = self.violation(scope, inner, value)?
                {
                    return Ok(Some(violation));
                }
                let scope = scope.with("it".into(), value.clone());
                let holds = self.truth(&scope, &predicate.condition)?;
                Ok((!holds).then(|| Violation {
                    path: Vec::new(),
                    predicate: Some((predicate.alias.clone(), predicate.text.clone())),
                    value: value.clone(),
                }))
            }
            (Contract::Array(contract), Value::Array(items)) => first_of(
                &mut items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| (format!("[{i}]"), &**contract, item)),
            ),
            (Contract::Map(contract), Value::Map(_) | Value::Record(_)) => {
                let entries = value.entries().unwrap_or_default();
                first_of(
                    &mut entries
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), &**contract, value)),
                )
            }
            (Contract::Record(fields), Value::Record(_) | Value::Map(_)) => {
                first_of(&mut fields.iter().filter_map(|(name, contract)| {
                    let value = match value {
                        Value::Record(record) => record.get(name),
                        Value::Map(map) => map.get(&MapKey::String(name.clone())),
                        _ => None,
                    }?;
                    Some((name.to_string(), &**contract, value))
                }))
            }
            (Contract::Union(members), _) => {
                let mut first = None;
                for (_, contract) in members.iter().filter(|(ty, _)| matches(ty, value)) {
                    let violation = match contract {
                        Some(contract) => self.violation(scope, contract, value)?,
                        None => None,
                    };
                    match violation {
                        None => return Ok(None),
                        Some(violation) => first = first.or(Some(violation)),
                    }
                }
                Ok(first.or_else(|| {
                    Some(Violation {
                        path: Vec::new(),
                        predicate: None,
                        value: value.clone(),
                    })
                }))
            }
            _ => Ok(None),
        }
    }
}

fn placed(mut stop: Stop, span: &Span) -> Stop {
    if let Stop::Failed(failure) = &mut stop {
        failure.placed_at(span);
    }
    stop
}

fn index_into(kind: IndexKind, container: &Value, index: &Value) -> Evaluated {
    match (kind, container, index) {
        (IndexKind::Array, Value::Array(items), Value::Number(n)) => {
            match n.to_usize().and_then(|i| items.get(i)) {
                Some(item) => Ok(item.clone()),
                None => Err(access(format!(
                    "array index out of range: {} (length {})",
                    n.fixed(),
                    items.len()
                ))),
            }
        }
        (IndexKind::Map, Value::Map(map), _) => entry_of(map, index),
        _ => Err(internal("malformed index access")),
    }
}

/// The entry of a map that has to be there.
pub fn entry_of(map: &Map, key: &Value) -> Evaluated {
    let key = key
        .key()
        .ok_or_else(|| internal("a key of no keyable type"))?;
    match map.get(&key) {
        Some(value) => Ok(value.clone()),
        None => Err(access(format!("key not found: '{}'", key.text()))),
    }
}

fn binary(op: BinaryOp, a: &Value, b: &Value) -> Evaluated {
    let arithmetic = |name, result| Ok(in_range(name, result)?.into());
    match (op, a, b) {
        (BinaryOp::Eq, _, _) => Ok((a == b).into()),
        (BinaryOp::Ne, _, _) => Ok((a != b).into()),
        (BinaryOp::Add, Value::Number(a), Value::Number(b)) => arithmetic("+", a + b),
        (BinaryOp::Sub, Value::Number(a), Value::Number(b)) => arithmetic("-", a - b),
        (BinaryOp::Mul, Value::Number(a), Value::Number(b)) => arithmetic("*", a * b),
        (BinaryOp::Div, Value::Number(_), Value::Number(b)) if b.is_zero() => {
            Err(Failure::runtime(ErrorCode::RuntimeDivByZero, "division by zero").into())
        }
        (BinaryOp::Div, Value::Number(a), Value::Number(b)) => arithmetic("/", a.quotient(b)),
        _ => {
            // Strings are ordered by code point (spec 6.2, 15.4), as their
            // bytes are.
            let order = match (a, b) {
                (Value::Number(a), Value::Number(b)) => a.cmp(b),
                (Value::String(a), Value::String(b)) => a.cmp(b),
                _ => return Err(internal("non-numeric operands")),
            };
            Ok(match op {
                BinaryOp::Lt => order.is_lt(),
                BinaryOp::Le => order.is_le(),
                BinaryOp::Gt => order.is_gt(),
                BinaryOp::Ge => order.is_ge(),
                _ => return Err(internal("non-numeric operands")),
            }
            .into())
        }
    }
}

/// A function as a message names it: one a block binds by that name, and
/// another anonymous one by what made it, `lambda`, `async` or `try`.
fn shown_name(lambda: &Lambda) -> &str {
    if let Some(name) = &lambda.called {
        return name;
    }
    match lambda.name.strip_prefix('<') {
        Some(rest) => rest.split(['@', '>']).next().unwrap_or(rest),
        None => &lambda.name,
    }
}

/// The function a failure leaves, and where in it the failure was (spec
/// 12.4): `deploy (main.lask:12:3)`.
fn stack_frame(lambda: &Lambda, at: Option<&Span>) -> String {
    let at = match at.and_then(Span::start) {
        Some(at) => format!(":{}:{}", at.line, at.column),
        None => String::new(),
    };
    format!("{} ({}{at})", shown_name(lambda), lambda.module)
}

/// The article the name of a type takes, by how its first letter is read
/// aloud, close enough for the names that types are given.
///
/// A single letter, or an acronym, is read letter by letter: `an SSHKey`
/// but `a URL`. Any other name takes `an` before a vowel, except a `u`
/// that is read as "you" (`a User`), `one` and `eu`.
///
/// ```
/// use lask_eval::eval::indefinite_article;
/// for name in ["Email", "R", "SSHKey", "Unknown", "Index"] {
///     assert_eq!(indefinite_article(name), "an", "{name}");
/// }
/// for name in ["Port", "URL", "User", "Url", "Uuid", "Unit", "OneShot", "EuroPrice"] {
///     assert_eq!(indefinite_article(name), "a", "{name}");
/// }
/// ```
pub fn indefinite_article(name: &str) -> &'static str {
    let mut chars = name.chars();
    let (Some(first), second) = (chars.next(), chars.next()) else {
        return "a";
    };
    if first.is_uppercase() && !second.is_some_and(char::is_lowercase) {
        return if "AEFHILMNORSX".contains(first) {
            "an"
        } else {
            "a"
        };
    }
    let word = name.to_lowercase();
    let is_vowel = |c: char| "aeiou".contains(c);
    let read_as_you = || {
        if word.starts_with("one") || word.starts_with("eu") {
            return true;
        }
        let mut rest = match word.strip_prefix('u') {
            Some(rest) => rest.chars(),
            None => return false,
        };
        if word.starts_with("un") {
            return word.starts_with("uni");
        }
        match (rest.next(), rest.next()) {
            (Some('r'), Some('l')) => true,
            (Some(c), _) if is_vowel(c) => true,
            (Some(_), Some(c)) => is_vowel(c),
            _ => false,
        }
    };
    if word.starts_with(is_vowel) && !read_as_you() {
        "an"
    } else {
        "a"
    }
}
