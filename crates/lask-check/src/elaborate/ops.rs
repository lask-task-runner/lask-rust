//! Binary operators (spec 6.2).

use std::cmp::Ordering;

use lask_syntax::ast::{Arg, Expr, ExprKind, ParamKind};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::Span;
use lask_syntax::token::Op;
use lask_syntax::types::{BUILTIN_CLASS_MODULE, Bound, NamedBound, Type};

use super::decl::written_params;
use super::expr::{generated_name, plain_lambda};
use super::infer::is_empty_literal;
use super::specialize::{order_op_name, orders_natively};
use super::state::{Elab, Failure, Res, Scope, fail, mismatch};
use crate::core::{BinaryOp, Core, CoreKind, CoreStmt, VarRef};
use crate::resolve::Key;

/// An operand typed on its own, or why it has no type on its own.
type Operand = Result<(Core, Type), Failure>;

impl Elab<'_> {
    pub fn binary(
        &mut self,
        scope: &Scope,
        span: &Span,
        op: Op,
        a: &Expr,
        b: &Expr,
        expected: Option<&Type>,
    ) -> Res<(Core, Type)> {
        let core = |kind| Core::new(span.clone(), kind);
        match op {
            Op::Mul => self.arithmetic(scope, span, BinaryOp::Mul, a, b),
            Op::Div => self.arithmetic(scope, span, BinaryOp::Div, a, b),
            Op::Add => self.arithmetic(scope, span, BinaryOp::Add, a, b),
            Op::Sub => self.arithmetic(scope, span, BinaryOp::Sub, a, b),
            Op::Lt => self.order(scope, span, BinaryOp::Lt, a, b),
            Op::Le => self.order(scope, span, BinaryOp::Le, a, b),
            Op::Gt => self.order(scope, span, BinaryOp::Gt, a, b),
            Op::Ge => self.order(scope, span, BinaryOp::Ge, a, b),
            Op::Eq => self.equality(scope, span, BinaryOp::Eq, a, b),
            Op::Ne => self.equality(scope, span, BinaryOp::Ne, a, b),
            Op::And | Op::Or => {
                let a = self.check(scope, a, &Type::Bool)?;
                let b = self.check(scope, b, &Type::Bool)?;
                let kind = match op {
                    Op::And => CoreKind::And(a, b),
                    _ => CoreKind::Or(a, b),
                };
                Ok((core(kind), Type::Bool))
            }
            Op::PipeR => self.pipe(scope, span, a, b, expected),
            Op::PipeL => self.pipe(scope, span, b, a, expected),
            Op::CompR => self.compose(scope, span, a, b),
            Op::CompL => self.compose(scope, span, b, a),
            Op::Not => fail(
                ErrorCode::TypeMismatch,
                span,
                "internal: '!' is not a binary operator",
            ),
        }
    }

    fn arithmetic(
        &mut self,
        scope: &Scope,
        span: &Span,
        op: BinaryOp,
        a: &Expr,
        b: &Expr,
    ) -> Res<(Core, Type)> {
        let a = self.check(scope, a, &Type::Number)?;
        let b = self.check(scope, b, &Type::Number)?;
        let core = Core::new(span.clone(), CoreKind::Binary(op, a, b));
        Ok((core, Type::Number))
    }

    /// `x |> f` is `f(x)`, and `f <| x` is too.
    fn pipe(
        &mut self,
        scope: &Scope,
        span: &Span,
        operand: &Expr,
        function: &Expr,
        expected: Option<&Type>,
    ) -> Res<(Core, Type)> {
        let arg = Arg {
            span: operand.span.clone(),
            keyword: None,
            value: operand.clone(),
        };
        let result = self.recover(|e| e.call(scope, span, function, &[arg], expected));
        result.map_err(|failure| match failure {
            // `xs |> map(f)` reads as passing xs to map, but the call is
            // made first: say so where it comes up short.
            Failure::Error(d)
                if d.code == ErrorCode::TypeArity
                    && matches!(&*function.kind, ExprKind::Call(..)) =>
            {
                d.note("the operand of |> is not added to this call's arguments: the call is made first, and the operand is given to what it returns; write `x |> \\(v) -> f(v, a)`, or `f(x, a)`").into()
            }
            failure => failure,
        })
    }

    /// The two operands, typed as the two arguments of a call of the
    /// operator are (spec 4.4): an empty literal takes the type of the
    /// other operand, on either side.
    fn operands(&mut self, scope: &Scope, a: &Expr, b: &Expr) -> Res<(Operand, Operand)> {
        let (first, second, swapped) = match is_empty_literal(a).cmp(&is_empty_literal(b)) {
            Ordering::Greater => (b, a, true),
            _ => (a, b, false),
        };
        let x = self.operand(|e| e.infer(scope, first))?;
        let y = match &x {
            Ok((_, t)) if is_empty_literal(second) && !is_empty_literal(first) => {
                self.operand(|e| Ok((e.check(scope, second, t)?, t.clone())))?
            }
            _ => self.operand(|e| e.infer(scope, second))?,
        };
        Ok(if swapped { (y, x) } else { (x, y) })
    }

    fn operand(&mut self, act: impl FnOnce(&mut Self) -> Res<(Core, Type)>) -> Res<Operand> {
        Ok(self.attempt(act)?.map_err(Failure::Error))
    }

    /// The type that the other conforms to, so that the order of the
    /// operands decides nothing.
    fn wider(&mut self, scope: &Scope, span: &Span, a: &Type, b: &Type) -> Res<Type> {
        if self.conforms(scope, span, a, b) {
            Ok(b.clone())
        } else if self.conforms(scope, span, b, a) {
            Ok(a.clone())
        } else {
            mismatch(span, a, b)
        }
    }

    /// Both operands have one orderable type, the wider of the two. One
    /// that needs an expected type to be typed, as a cast, takes the
    /// other's.
    fn order(
        &mut self,
        scope: &Scope,
        span: &Span,
        op: BinaryOp,
        a: &Expr,
        b: &Expr,
    ) -> Res<(Core, Type)> {
        let (a, b, t) = match self.operands(scope, a, b)? {
            (Ok((a, ta)), Ok((b, tb))) => {
                let t = if self.ordered_with(scope, span, &ta, &tb) {
                    ta
                } else {
                    self.wider(scope, span, &ta, &tb)?
                };
                (a, b, t)
            }
            (Ok((a, t)), Err(_)) => (a, self.check(scope, b, &t)?, t),
            (Err(_), Ok((b, t))) => (self.check(scope, a, &t)?, b, t),
            (Err(failure), Err(_)) => return Err(failure),
        };
        if !self.holds(scope, NamedBound::Orderable, &t) {
            return fail(
                ErrorCode::TypeBound,
                span,
                format!(
                    "values of type {t} cannot be ordered with <, <=, > or >=: Number and String are orderable, and a type with an instance orderable<...>"
                ),
            );
        }
        let t = self.zonk(&t);
        let core = |kind| Core::new(span.clone(), kind);
        if orders_natively(scope, &t) {
            return Ok((core(CoreKind::Binary(op, a, b)), Type::Bool));
        }
        let key = (BUILTIN_CLASS_MODULE.into(), order_op_name(op).into());
        let order = core(CoreKind::Var(VarRef::Instance(key, vec![("T".into(), t)])));
        Ok((core(CoreKind::Call(order, vec![a, b], vec![])), Type::Bool))
    }

    /// A parameter whose type is still to be found, ordered (spec 4.3):
    /// against a value of a type it is used at that type, and against
    /// another such parameter the two have one type. Whether either is
    /// one.
    fn ordered_with(&mut self, scope: &Scope, span: &Span, a: &Type, b: &Type) -> bool {
        match (self.open_var(a), self.open_var(b)) {
            (Some(v), Some(w)) => {
                if v != w {
                    self.refine_var(scope, &v, &Type::Var(w.clone()));
                }
                self.add_bound(&w, Bound::Named(NamedBound::Orderable));
            }
            (Some(_), None) => {
                self.constrain(scope, span, a, b);
            }
            (None, Some(_)) => {
                self.constrain(scope, span, b, a);
            }
            (None, None) => return false,
        }
        true
    }

    /// One side has to fit where the other is, and the wider of the two
    /// has to be comparable.
    fn equality(
        &mut self,
        scope: &Scope,
        span: &Span,
        op: BinaryOp,
        a: &Expr,
        b: &Expr,
    ) -> Res<(Core, Type)> {
        let (a, b) = self.operands(scope, a, b)?;
        let ((a, ta), (b, tb)) = (a?, b?);
        if !self.compared_with(scope, span, &ta, &tb) {
            let t = self.wider(scope, span, &ta, &tb)?;
            if !self.holds(scope, NamedBound::Comparable, &t) {
                let message = format!(
                    "values of type {t} cannot be compared with ==/!=: it is not comparable"
                );
                return fail(ErrorCode::TypeBound, span, message);
            }
        }
        let core = Core::new(span.clone(), CoreKind::Binary(op, a, b));
        Ok((core, Type::Bool))
    }

    /// As [`Elab::ordered_with`], for `==`: it makes the parameter
    /// comparable, and a comparison with null says nothing more.
    fn compared_with(&mut self, scope: &Scope, span: &Span, a: &Type, b: &Type) -> bool {
        let comparable = || Bound::Named(NamedBound::Comparable);
        let (v, other) = match (self.open_var(a), self.open_var(b)) {
            (Some(v), Some(w)) => {
                if v != w {
                    self.refine_var(scope, &v, &Type::Var(w.clone()));
                }
                self.add_bound(&w, comparable());
                return true;
            }
            (Some(v), None) => (v, self.zonk(b)),
            (None, Some(w)) => (w, self.zonk(a)),
            (None, None) => return false,
        };
        if other != Type::Null {
            self.constrain(scope, span, &Type::Var(v.clone()), &other);
        }
        if let Some(v) = self.open_var(&Type::Var(v)) {
            self.add_bound(&v, comparable());
        }
        true
    }

    /// `f >> g` is `\(x) -> g(f(x))`, and `g << f` is too.
    fn compose(&mut self, scope: &Scope, span: &Span, f: &Expr, g: &Expr) -> Res<(Core, Type)> {
        let (f, tf) = self.infer(scope, f)?;
        let (g, tg) = self.infer(scope, g)?;
        // The result of the first is passed to the second.
        if let (Type::Fun(ps, between), Type::Fun(qs, result)) = (&tf, &tg)
            && let ([param], [taken]) = (&ps[..], &qs[..])
            && self.conforms(scope, span, between, taken)
        {
            let x = "%x";
            let inner = self.apply_value(span, f, Core::local(span, x));
            let body = self.apply_value(span, g, inner);
            let ty = Type::fun(vec![param.clone()], (**result).clone());
            let lambda = plain_lambda(
                generated_name("lambda", span),
                &scope.module,
                vec![x.into()],
                body,
                ty.clone(),
            );
            return Ok((Core::lambda(span, lambda), ty));
        }
        fail(
            ErrorCode::TypeMismatch,
            span,
            format!(
                "function composition requires unary functions with matching types, got {tf} and {tg}"
            ),
        )
    }

    /// A function that is composed is a value, called through its type
    /// (spec 7.5): one with a variadic parameter is bound to a name
    /// first, since a call of it by its own name collects its arguments.
    fn apply_value(&self, span: &Span, f: Core, x: Core) -> Core {
        let core = |kind| Core::new(span.clone(), kind);
        if !self.takes_variadic(&f) {
            return core(CoreKind::Call(f, vec![x], vec![]));
        }
        let name = "%f";
        let call = CoreKind::Call(Core::local(span, name), vec![x], vec![]);
        core(CoreKind::Do(vec![
            CoreStmt::Bind(name.into(), f),
            CoreStmt::Expr(core(call)),
        ]))
    }

    fn takes_variadic(&self, f: &Core) -> bool {
        let declared = |key: &Key| {
            let decl = self.decl_of(key);
            let params = decl.as_deref().and_then(written_params);
            params.is_some_and(|ps| ps.iter().any(|p| p.kind == ParamKind::Variadic))
        };
        match &*f.kind {
            CoreKind::Lambda(l) => l.variadic.is_some(),
            CoreKind::Var(VarRef::Top(key) | VarRef::Instance(key, _)) => declared(key),
            _ => false,
        }
    }
}
