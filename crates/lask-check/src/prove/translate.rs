//! Expressions of the core form as terms.

use std::sync::Arc;

use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

use super::obligation::{Crossing, Step, crossing_parts, parts_of, path_text};
use super::state::{Divided, Division, Env, Outcome, Prover};
use super::value::{
    Range, Sym, Term, conj, implies, is_writable, joined, magnitude, not, real, string, term, yes,
};
use crate::core::{
    BinaryOp, Contract, Core, CoreKind, CorePart, CoreStmt, IndexKind, Lambda, VarRef,
};
use crate::elaborate::StaticParams;
use crate::prover::smt;
use crate::resolve::Key;

/// What is known of a positional parameter of a lambda by the call it is
/// given to, besides its contract.
#[derive(Clone, Default)]
pub enum Given {
    #[default]
    Nothing,
    /// It is a number of a range.
    In(Range),
    Value(Sym),
}

/// A lambda whose parameters are bound and whose body is translated.
pub struct Applied {
    /// What is known of the parameters.
    pub given: Term,
    pub positional: Vec<Sym>,
    pub body: Outcome,
}

impl<'a> Prover<'a> {
    /// What evaluating an expression gives where an environment holds.
    pub fn expr(&mut self, env: &Env, c: &Core) -> Outcome {
        match &*c.kind {
            CoreKind::Null => (yes(), Sym::Null),
            CoreKind::Bool(b) => (yes(), Sym::Bool(term!("{b}"))),
            CoreKind::Number(n) => (yes(), Sym::Number(real(n))),
            CoreKind::Text(s) if is_writable(s) => (yes(), Sym::Text(string(s))),
            CoreKind::Text(_) => (yes(), Sym::Text(self.fresh_text())),
            CoreKind::Concat(parts) => {
                let parts = parts.iter().map(|p| self.interpolated(env, p));
                let (holds, texts): (Vec<Term>, Vec<Term>) = parts.unzip();
                (conj(holds), Sym::Text(joined(&texts)))
            }
            CoreKind::Var(VarRef::Local(x)) => match env.locals.get(x) {
                Some(s) => (yes(), s.clone()),
                None => (yes(), self.fresh()),
            },
            CoreKind::Var(VarRef::Top(key)) => self.top_value(key),
            CoreKind::Array(es) => {
                let (holds, values): (Vec<Term>, Vec<Sym>) =
                    es.iter().map(|e| self.expr(env, e)).unzip();
                let size = term!("{}", es.len());
                (conj(holds), Sym::Array(size, Some(values.into())))
            }
            CoreKind::Record(fields) => {
                let mut holds = Vec::new();
                let mut values = Vec::new();
                for (f, e) in fields {
                    let (ok, v) = self.expr(env, e);
                    holds.push(ok);
                    values.push((f.clone(), v));
                }
                (conj(holds), Sym::Record(values.into()))
            }
            CoreKind::Dot(record, f) => {
                let (ok, s) = self.expr(env, record);
                let v = match (&s, s.field(f)) {
                    (_, Some(v)) => v.clone(),
                    (Sym::Unknown(name), _) => Sym::Unknown(term!("{name}.{f}")),
                    _ => self.fresh(),
                };
                (ok, v)
            }
            CoreKind::If(cond, then, otherwise) => {
                let (dc, sc) = self.expr(env, cond);
                let b = self.truth_of(&sc);
                let no = not(&b);
                let (dt, st) = self.expr(&env.assuming([dc.clone(), b.clone()]), then);
                let (de, se) = self.expr(&env.assuming([dc.clone(), no.clone()]), otherwise);
                let value = Sym::cases([(b.clone(), st), (no, se)]);
                (conj([dc, term!("(ite {b} {dt} {de})")]), value)
            }
            CoreKind::And(a, b) => {
                let (da, ba, db, bb) = self.both(env, a, b, |t| t.clone());
                let value = Sym::Bool(term!("(and {ba} {bb})"));
                (conj([da, implies(&ba, &db)]), value)
            }
            CoreKind::Or(a, b) => {
                let (da, ba, db, bb) = self.both(env, a, b, |t| not(t));
                let value = Sym::Bool(term!("(or {ba} {bb})"));
                (conj([da, implies(&not(&ba), &db)]), value)
            }
            CoreKind::Not(a) => {
                let (ok, s) = self.expr(env, a);
                let b = self.truth_of(&s);
                (ok, Sym::Bool(not(&b)))
            }
            CoreKind::Binary(op, a, b) => {
                let (da, sa) = self.expr(env, a);
                let (db, sb) = self.expr(env, b);
                let (ok, v) = self.binary(*op, &sa, &sb);
                (conj([da, db, ok]), v)
            }
            CoreKind::Do(stmts) => self.block(env.clone(), stmts),
            CoreKind::Check(v, contract, what) => self.check(env, v, contract, what),
            CoreKind::Holds(v, contract) => {
                let (ok, s) = self.expr(env, v);
                match self.goal(env, &s, contract) {
                    Some(goal) => (ok, Sym::Bool(goal)),
                    None => (ok, self.fresh()),
                }
            }
            CoreKind::Lambda(l) => {
                self.lambda(env, None, l);
                (yes(), self.fresh())
            }
            // A cast to a number, a string or a boolean gives the value
            // as it is when it does not fail (15.8): so does the
            // narrowing of a case arm.
            CoreKind::Cast(v, Type::Number | Type::String | Type::Bool) => self.expr(env, v),
            // A cast to any other type gives a value of that type, of
            // which nothing else is known: one made from the type, so
            // that a record's fields are values of their own, and the
            // contract the cast is checked against is then known of them.
            CoreKind::Cast(v, t) => {
                let (ok, _) = self.expr(env, v);
                (ok, self.fresh_of("cast", t))
            }
            CoreKind::Index(kind, of, at) => {
                let (da, sa) = self.expr(env, of);
                let (di, _) = self.expr(env, at);
                let v = self.fresh();
                // Known where the element is taken, as of an array that
                // has it.
                let contract = match kind {
                    IndexKind::Array => self.element_contract(&sa),
                    IndexKind::Map => self.map_value_contract(&sa),
                };
                let fact = contract.and_then(|k| self.fact(env, &v, &k));
                (conj([da, di, fact.unwrap_or_else(yes)]), v)
            }
            CoreKind::Call(f, args, keywords) => match &*f.kind {
                CoreKind::Var(VarRef::Builtin(name)) if keywords.is_empty() => {
                    self.builtin(env, name, args)
                }
                CoreKind::Var(VarRef::Top(key)) => self.call(env, &c.span, key, args, keywords),
                _ => self.unknown(env, c),
            },
            _ => self.unknown(env, c),
        }
    }

    /// An expression of which nothing is known but what is in it.
    fn unknown(&mut self, env: &Env, c: &Core) -> Outcome {
        for child in c.children() {
            self.expr(env, child);
        }
        (yes(), self.fresh())
    }

    /// The operands of `&&` or `||`, each as the condition under which it
    /// does not fail and its truth, the second evaluated only where the
    /// first leads to it.
    fn both(
        &mut self,
        env: &Env,
        a: &Core,
        b: &Core,
        leads_on: fn(&Term) -> Term,
    ) -> (Term, Term, Term, Term) {
        let (da, sa) = self.expr(env, a);
        let ba = self.truth_of(&sa);
        let (db, sb) = self.expr(&env.assuming([da.clone(), leads_on(&ba)]), b);
        let bb = self.truth_of(&sb);
        (da, ba, db, bb)
    }

    fn check(&mut self, env: &Env, v: &Core, contract: &Arc<Contract>, what: &str) -> Outcome {
        let (ok, s) = self.expr(env, v);
        let goal = self.goal(env, &s, contract);
        // Each part of an array or a record literal is its own crossing,
        // named as the check at run time names it.
        for (path, value, contract) in crossing_parts(v, &s, contract) {
            self.obligation(Crossing {
                env,
                within: env,
                span: v.span.clone(),
                what: format!("{what}{}", path_text(&path)),
                reached: ok.clone(),
                value,
                contract,
            });
        }
        self.know(&s, contract);
        (conj([ok, goal.unwrap_or_else(yes)]), s)
    }

    /// A block: each statement evaluated where the ones before it did not
    /// fail.
    fn block(&mut self, mut env: Env, stmts: &[CoreStmt]) -> Outcome {
        let mut conditions = Vec::new();
        let mut value = Sym::Null;
        for (i, stmt) in stmts.iter().enumerate() {
            let (ok, s) = self.expr(&env, stmt.expr());
            let last = i + 1 == stmts.len();
            match stmt {
                CoreStmt::Expr(_) if last => value = s,
                CoreStmt::Expr(_) => env = env.assuming([ok.clone()]),
                CoreStmt::Bind(x, _) => {
                    env = env.assuming([ok.clone()]);
                    env.bind(x, s.clone());
                    env.shown.push((x.clone(), s));
                }
            }
            conditions.push((ok, last && matches!(stmt, CoreStmt::Expr(_))));
        }
        let mut holds = yes();
        for (ok, is_result) in conditions.into_iter().rev() {
            holds = if is_result {
                ok
            } else {
                conj([ok.clone(), implies(&ok, &holds)])
            };
        }
        (holds, value)
    }

    pub fn binary(&mut self, op: BinaryOp, a: &Sym, b: &Sym) -> Outcome {
        self.each2(a, b, &mut |p, a, b| p.binary_of(op, a, b))
    }

    fn binary_of(&mut self, op: BinaryOp, a: &Sym, b: &Sym) -> Outcome {
        let order = match op {
            BinaryOp::Add => return self.sum_or_product("+", a, b),
            BinaryOp::Sub => return self.sum_or_product("-", a, b),
            BinaryOp::Mul => return self.sum_or_product("*", a, b),
            BinaryOp::Div => return self.quotient(a, b),
            BinaryOp::Eq => return (yes(), Sym::Bool(self.equal(a, b))),
            BinaryOp::Ne => return (yes(), Sym::Bool(not(&self.equal(a, b)))),
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
        };
        // Only numbers are ordered here: the order of strings is left
        // unknown.
        if !matches!((a, b), (Sym::Text(_), _) | (_, Sym::Text(_))) {
            let (x, y) = (self.as_number(a), self.as_number(b));
            if let (Some(x), Some(y)) = (x, y) {
                return (yes(), Sym::Bool(term!("({order} {x} {y})")));
            }
        }
        (yes(), Sym::Bool(self.fresh_bool()))
    }

    fn sum_or_product(&mut self, operator: &str, a: &Sym, b: &Sym) -> Outcome {
        let (x, y) = (self.as_number(a), self.as_number(b));
        let (Some(x), Some(y)) = (x, y) else {
            return (yes(), Sym::Number(self.fresh_number()));
        };
        let (ok, v) = self.arithmetic(&format!("({operator} {x} {y})"));
        // Whole numbers give a whole number, which Z3 does not find
        // through to_int by itself.
        self.axiom(term!("(=> (and (is_int {x}) (is_int {y})) (is_int {v}))"));
        (ok, Sym::Number(v))
    }

    fn quotient(&mut self, a: &Sym, b: &Sym) -> Outcome {
        let (x, y) = (self.as_number(a), self.as_number(b));
        let (Some(x), Some(y)) = (x, y) else {
            return (yes(), Sym::Number(self.fresh_number()));
        };
        let nonzero = term!("(not (= {y} 0.0))");
        let literal = smt::rational(&y).filter(|c| !num_traits::Zero::is_zero(c));
        // A literal divisor whose digits are a product of twos and fives
        // divides every number to a decimal that ends, which is the
        // quotient itself (6.2).
        if let Some(c) = &literal
            && lask_syntax::number::Number::exactly(&c.recip()).is_some()
        {
            let (ok, v) = self.arithmetic(&format!("(/ {x} {y})"));
            return (conj([nonzero, ok]), Sym::Number(v));
        }
        self.declare_function("ldiv", "(Real Real) Real");
        let v = self.named(&format!("(ldiv {x} {y})"));
        self.divisions.push(Division {
            dividend: x.clone(),
            divisor: y.clone(),
            result: v.clone(),
            how: Divided::Quotient,
        });
        // Rounding keeps the sign of the quotient, or makes it 0.
        self.axiom(term!(
            "(=> (or (and (>= {x} 0.0) (> {y} 0.0)) (and (<= {x} 0.0) (< {y} 0.0))) (>= {v} 0.0))"
        ));
        self.axiom(term!(
            "(=> (or (and (<= {x} 0.0) (> {y} 0.0)) (and (>= {x} 0.0) (< {y} 0.0))) (<= {v} 0.0))"
        ));
        // Rounding is monotone, and 1 is a number it keeps: a quotient of
        // a dividend no larger than the divisor is no larger than 1, and
        // of one no smaller, no smaller than 1, in magnitude.
        let (mx, my, mv) = (magnitude(&x), magnitude(&y), magnitude(&v));
        self.axiom(term!("(=> (<= {mx} {my}) (<= {mv} 1.0))"));
        self.axiom(term!(
            "(=> (and (>= {mx} {my}) (not (= {y} 0.0))) (>= {mv} 1.0))"
        ));
        self.axiom(term!("(=> (= {x} 0.0) (= {v} 0.0))"));
        // Of a literal divisor the quotient is the exact one rounded to
        // 34 significant digits, unless it is too small and so 0.
        if literal.is_some() {
            let exact = format!("(/ {x} {y})");
            let off = format!("(- {v} {exact})");
            let margin = real(&lask_syntax::number::Number::new(5, -34));
            let bound = format!("(* {margin} {})", magnitude(&exact));
            self.axiom(term!(
                "(or (= {v} 0.0) (and (<= {off} {bound}) (>= {off} (- {bound}))))"
            ));
        }
        (nonzero, Sym::Number(v))
    }

    /// Whether two values are equal, as `==` compares them.
    pub fn equal(&mut self, a: &Sym, b: &Sym) -> Term {
        if let (Sym::Cases(_), _) | (_, Sym::Cases(_)) = (a, b) {
            let (_, v) = self.each2(a, b, &mut |p, x, y| (yes(), Sym::Bool(p.equal_of(x, y))));
            return self.truth_of(&v);
        }
        self.equal_of(a, b)
    }

    fn equal_of(&mut self, a: &Sym, b: &Sym) -> Term {
        type Read<'a> = fn(&mut Prover<'a>, &Sym) -> Option<Term>;
        let sorts: [Read<'a>; 3] = [Self::as_number, Self::as_text, Self::as_bool];
        let (x, read, other) = match (a, b) {
            (Sym::Number(x), o) | (o, Sym::Number(x)) => (x, sorts[0], o),
            (Sym::Text(x), o) | (o, Sym::Text(x)) => (x, sorts[1], o),
            (Sym::Bool(x), o) | (o, Sym::Bool(x)) => (x, sorts[2], o),
            (Sym::Null, Sym::Null) => return yes(),
            // Values of too many cases to compare case by case: each is
            // one term when its cases are all of one sort.
            _ => {
                for read in sorts {
                    let (x, y) = (read(self, a), read(self, b));
                    if let (Some(x), Some(y)) = (x, y) {
                        return term!("(= {x} {y})");
                    }
                }
                return self.fresh_bool();
            }
        };
        match read(self, other) {
            Some(y) => term!("(= {x} {y})"),
            None if matches!(other, Sym::Null) => "false".into(),
            None => self.fresh_bool(),
        }
    }

    /// A part of an interpolated string as the string it puts there (spec
    /// 6.6): a string itself, a boolean or null as it is written, a
    /// number as a text that is not empty, and anything else as a string
    /// of which nothing is known.
    fn interpolated(&mut self, env: &Env, part: &CorePart) -> (Term, Term) {
        let e = match part {
            CorePart::Text(t) if is_writable(t) => return (yes(), string(t)),
            CorePart::Text(_) => return (yes(), self.fresh_text()),
            CorePart::Expr(e) => e,
        };
        if let CoreKind::Number(n) = &*e.kind {
            return (yes(), string(&n.to_string()));
        }
        let (ok, s) = self.expr(env, e);
        let text = match &s {
            Sym::Text(t) => t.clone(),
            Sym::Bool(b) => term!("(ite {b} \"true\" \"false\")"),
            Sym::Null => "\"null\"".into(),
            Sym::Number(n) => self.text_of_number(n),
            Sym::Cases(_) => match self.as_text(&s) {
                Some(t) => t,
                None => self.fresh_text(),
            },
            _ => self.fresh_text(),
        };
        (ok, text)
    }

    /// A whole number is written with its digits alone, and a minus sign
    /// when it is negative (spec 6.6).
    fn text_of_number(&mut self, n: &Term) -> Term {
        let v = self.fresh_text();
        self.axiom(term!("(>= (str.len {v}) 1)"));
        let digits = format!("(str.from_int (to_int {}))", magnitude(n));
        // The shape is stated as well: Z3 does not derive it from
        // str.from_int against a regular expression. It is apart, so that
        // a weaker question can know the shape without the digits.
        let some_digits = "(re.+ (re.range \"0\" \"9\"))";
        let shape = format!(
            "(ite (< {n} 0.0) (str.in_re {v} (re.++ (str.to_re \"-\") {some_digits})) (str.in_re {v} {some_digits}))"
        );
        self.axiom(term!(
            "(=> (is_int {n}) (= {v} (ite (< {n} 0.0) (str.++ \"-\" {digits}) {digits})))"
        ));
        self.axiom(term!("(=> (is_int {n}) {shape})"));
        v
    }

    /// A top-level value, and what is known of it where it is declared,
    /// once: known where it is read, which it is only when it was
    /// evaluated and so held to its contract, not as an axiom.
    fn top_value(&mut self, key: &Key) -> Outcome {
        if let Some(met) = self.tops.get(key) {
            return met.clone();
        }
        let Some(decl) = self.program.decls.get(key) else {
            return (yes(), self.fresh());
        };
        match &*decl.core.kind {
            CoreKind::Number(x) => return (yes(), Sym::Number(real(x))),
            CoreKind::Text(x) if is_writable(x) => return (yes(), Sym::Text(string(x))),
            CoreKind::Bool(b) => return (yes(), Sym::Bool(term!("{b}"))),
            _ => {}
        }
        let s = self.fresh_of(&key.1, &decl.ty);
        self.tops.insert(key.clone(), (yes(), s.clone()));
        let Some(contract) = decl.contract() else {
            return (yes(), s);
        };
        let fact = self.fact(&Env::default(), &s, contract);
        let met = (fact.unwrap_or_else(yes), s);
        self.tops.insert(key.clone(), met.clone());
        met
    }

    /// A call of a declared function: each refined parameter is a
    /// crossing, and the result satisfies the function's refined result.
    fn call(
        &mut self,
        env: &Env,
        span: &Span,
        key: &Key,
        args: &[Core],
        keywords: &[(Name, Core)],
    ) -> Outcome {
        let positional: Vec<Outcome> = args.iter().map(|a| self.expr(env, a)).collect();
        let named: Vec<Outcome> = keywords.iter().map(|(_, a)| self.expr(env, a)).collect();
        let outcomes = positional.iter().chain(&named);
        let ok = conj(outcomes.map(|(ok, _)| ok.clone()));
        let program = self.program;
        let callee = program.decls.get(key);
        let Some((decl, l)) = callee.and_then(|d| match &*d.core.kind {
            CoreKind::Lambda(l) => Some((d, l)),
            _ => None,
        }) else {
            return (ok, self.fresh());
        };
        // The arguments past the positional parameters are the elements
        // of the variadic one, each a crossing of its own.
        let taken = l.positional.len().min(args.len());
        let extra: Vec<Sym> = positional[taken..].iter().map(|(_, s)| s.clone()).collect();
        let values = positional.iter().map(|(_, s)| s.clone());
        let mut params: Vec<(Name, Sym)> = l.positional.iter().cloned().zip(values).collect();
        if let Some(x) = &l.variadic {
            let size = term!("{}", extra.len());
            params.push((x.clone(), Sym::Array(size, Some(extra.clone().into()))));
        }
        let values = named.iter().map(|(_, s)| s.clone());
        params.extend(keywords.iter().map(|(k, _)| k.clone()).zip(values));
        // What a parameter left to its default is given. The crossings
        // inside a default are the function's own, proven where it is
        // declared: not again at each call.
        let given_env = env.of_locals(params.iter().cloned());
        let is_given = |x: &Name, params: &[(Name, Sym)]| params.iter().any(|(p, _)| p == x);
        let mut defaults: Vec<(Name, &Core)> = Vec::new();
        let left = l.keywords.iter().filter(|(x, _)| !is_given(x, &params));
        let left: Vec<_> = left.collect();
        for (x, default) in left {
            if let Some(default) = default {
                let (_, s) = self.unrecorded(|p| p.expr(&given_env, default));
                params.push((x.clone(), s));
                defaults.push((x.clone(), default));
            }
        }
        let types = param_types(decl.params.as_ref(), l);
        let all = l.positional.iter().chain(l.keywords.iter().map(|(x, _)| x));
        for x in all {
            if !is_given(x, &params) {
                let t = types.iter().find(|(p, _)| p == x);
                let s = self.fresh_of(x, t.map_or(&Type::Any, |(_, t)| t));
                params.push((x.clone(), s));
            }
        }
        let within = env.of_locals(params.iter().cloned());

        for check in &l.checks {
            let Some((_, s)) = params.iter().find(|(p, _)| *p == check.name) else {
                continue;
            };
            let what = format!("parameter '{}' of {}", check.name, l.name);
            let cross = |p: &mut Self, span: &Span, path: &[Step], value, contract| {
                p.obligation(Crossing {
                    env,
                    within: &within,
                    span: span.clone(),
                    what: format!("{what}{}", path_text(path)),
                    reached: ok.clone(),
                    value,
                    contract,
                });
            };
            if l.variadic.as_ref() == Some(&check.name)
                && let Contract::Array(element) = &*check.contract
            {
                for (i, (a, x)) in args[taken..].iter().zip(&extra).enumerate() {
                    for (path, value, contract) in crossing_parts(a, x, element) {
                        let path = [&[Step::Element(i)], &path[..]].concat();
                        cross(self, &a.span, &path, value, contract);
                    }
                }
                continue;
            }
            let at = l.positional.iter().position(|x| *x == check.name);
            let keyword = || keywords.iter().find(|(k, _)| *k == check.name);
            let arg = at
                .and_then(|i| args.get(i))
                .or_else(|| keyword().map(|(_, a)| a));
            let default = || defaults.iter().find(|(x, _)| *x == check.name);
            let written = arg.or_else(|| default().map(|(_, d)| *d));
            let parts = match written {
                Some(a) => crossing_parts(a, s, &check.contract),
                None => parts_of(s, &check.contract),
            };
            for (path, value, contract) in parts {
                cross(self, arg.map_or(span, |a| &a.span), &path, value, contract);
            }
        }

        let result = match &decl.ty {
            Type::Fun(_, t) => self.fresh_of(&format!("result of {}", key.1), t),
            _ => self.fresh(),
        };
        let held = match &*l.body.kind {
            CoreKind::Check(_, contract, _) => self.fact(&within, &result, contract),
            _ => None,
        };
        (conj([ok, held.unwrap_or_else(yes)]), result)
    }

    pub fn lambda(&mut self, env: &Env, params: Option<&StaticParams>, l: &Lambda) {
        self.apply(env, params, l, &[], &[]);
    }

    /// The body of a lambda, with what is known of its positional
    /// parameters by the call it is given to, by position: the contracts
    /// they satisfy, as an element of an array whose elements satisfy one
    /// does, and what else.
    pub fn apply(
        &mut self,
        env: &Env,
        params: Option<&StaticParams>,
        l: &Lambda,
        contracts: &[Option<Arc<Contract>>],
        given: &[Given],
    ) -> Applied {
        let types = param_types(params, l);
        let names = l.positional.iter().chain(l.keywords.iter().map(|(x, _)| x));
        let mut bound: Vec<(Name, Sym)> = Vec::new();
        for (i, x) in names.enumerate() {
            let name = self.fresh_name(x);
            let s = match given.get(i) {
                // An element of a range is a number, whatever the
                // parameter is written to be.
                Some(Given::In(_)) => Sym::Number(self.number_var(&name)),
                Some(Given::Value(s)) => s.clone(),
                Some(Given::Nothing) | None => {
                    let t = types.iter().find(|(p, _)| p == x);
                    self.value_of_type(&name, t.map_or(&Type::Any, |(_, t)| t))
                }
            };
            bound.push((x.clone(), s));
        }
        // Facts of the call, not axioms: they hold only where the
        // function is called, as of an element of an array that has one.
        let in_range = bound.iter().zip(given).filter_map(|(p, g)| match (p, g) {
            ((_, Sym::Number(v)), Given::In(range)) => Some(range.holds(v)),
            _ => None,
        });
        let mut known: Vec<Term> = in_range.collect();
        let variadic = l.variadic.as_ref().map(|x| {
            let name = self.fresh_name(x);
            let of = Type::Array(Arc::new(Type::Any));
            (x.clone(), self.value_of_type(&name, &of))
        });
        for ((_, s), contract) in bound.iter().zip(contracts) {
            known.extend(contract.as_ref().and_then(|k| self.fact(env, s, k)));
        }
        let mut inner = env.clone();
        for (x, s) in &bound {
            inner.bind(x, s.clone());
            inner.shown.push((x.clone(), s.clone()));
        }
        if let Some((x, s)) = variadic {
            inner.bind(&x, s);
        }
        for check in &l.checks {
            if let Some((_, s)) = bound.iter().find(|(x, _)| *x == check.name) {
                known.extend(self.fact(&inner, s, &check.contract));
            }
        }
        let inner = inner.assuming(known.iter().cloned());
        for (_, default) in &l.keywords {
            if let Some(default) = default {
                self.expr(&inner, default);
            }
        }
        let body = self.expr(&inner, &l.body);
        bound.truncate(l.positional.len());
        Applied {
            given: conj(known),
            positional: bound.into_iter().map(|(_, s)| s).collect(),
            body,
        }
    }
}

/// The types of a function's parameters.
fn param_types(params: Option<&StaticParams>, l: &Lambda) -> Vec<(Name, Type)> {
    match (params, &l.ty) {
        (Some(p), _) => p.positional.iter().chain(&p.keywords).cloned().collect(),
        (None, Type::Fun(types, _)) => {
            let names = l.positional.iter().cloned();
            names.zip(types.iter().cloned()).collect()
        }
        _ => vec![],
    }
}
