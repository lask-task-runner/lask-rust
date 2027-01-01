//! Properties that tie the parts of the language together, over generated
//! programs and values: an expression that the checker gives a type
//! evaluates to a value of it (spec 4.3, 15.8), and JSON reads back as the
//! value it was written from (13.1).

use std::sync::Arc;

use lask_compile::facts::Static;
use lask_eval::cast::cast;
use lask_eval::eval::{Evaluator, Run};
use lask_eval::json::{read_json, to_json};
use lask_eval::task::Task;
use lask_eval::value::Value;
use lask_syntax::number::Number;
use lask_syntax::token::Name;
use lask_testing::random::{Gen, check, check_cases};

use crate::common::{Mock, compiled};

/// The types that the expressions are generated at.
#[derive(Clone, Debug)]
enum Ty {
    Number,
    String,
    Bool,
    Array(Box<Ty>),
    Record(Vec<(&'static str, Ty)>),
    /// `T | Null`, by a join with a null branch (spec 4.3).
    OrNull(Box<Ty>),
    /// An array literal of several types, `Array<Any>`.
    Mixed,
}

impl Ty {
    /// The type that the checker should find, as it is shown.
    fn shown(&self) -> String {
        match self {
            Ty::Number => "Number".into(),
            Ty::String => "String".into(),
            Ty::Bool => "Bool".into(),
            Ty::Array(e) => format!("Array<{}>", e.shown()),
            Ty::Record(fields) => {
                let fields = fields.iter().map(|(k, t)| format!("{k}: {}", t.shown()));
                format!("Record<{}>", fields.collect::<Vec<_>>().join(", "))
            }
            Ty::OrNull(t) => format!("{} | Null", t.shown()),
            Ty::Mixed => "Array<Any>".into(),
        }
    }

    fn random(g: &mut Gen, depth: usize) -> Ty {
        let scalar = |g: &mut Gen| g.pick(&[Ty::Number, Ty::String, Ty::Bool]).clone();
        if depth == 0 {
            return scalar(g);
        }
        match g.weighted(&[4, 2, 2, 1, 1]) {
            0 => scalar(g),
            1 => Ty::Array(Box::new(Ty::random(g, depth - 1))),
            2 => {
                // In the order a record type is shown in, and not none.
                let mut names = vec!["a", "count", "name", "x1"];
                let kept = names[g.index(4)];
                names.retain(|n| *n == kept || g.bool());
                let fields = names.into_iter().map(|n| (n, Ty::random(g, depth - 1)));
                Ty::Record(fields.collect())
            }
            3 => Ty::OrNull(Box::new(scalar(g))),
            _ => Ty::Mixed,
        }
    }
}

/// An expression of a type, by the forms that build or keep it.
fn expr(g: &mut Gen, n: usize, ty: &Ty) -> String {
    let n2 = n / 2;
    let mut sub = |t: &Ty| expr(g, n2, t);
    let boxed = |t: &Ty| Ty::Array(Box::new(t.clone()));
    match ty {
        Ty::Record(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(k, t)| format!("{k}: {}", sub(t)))
                .collect();
            return format!("{{{}}}", fields.join(", "));
        }
        Ty::OrNull(t) => {
            let (c, x) = (sub(&Ty::Bool), sub(t));
            return match g.index(3) {
                0 => format!("({c} ? {x} : null)"),
                1 => format!("({c} ? null : {x})"),
                _ => format!("if ({c}) {{ {x} }}"),
            };
        }
        Ty::Mixed => return format!("[{}, {}]", sub(&Ty::Number), sub(&Ty::String)),
        _ => {}
    }
    // A literal, or one of the deeper forms.
    let deeper = match ty {
        Ty::Number => 9,
        Ty::String => 7,
        Ty::Bool => 6,
        _ => 5,
    };
    let form = if n == 0 { 0 } else { g.index(deeper + 1) };
    let mut sub = |t: &Ty| expr(g, n2, t);
    let (number, string, bool) = (Ty::Number, Ty::String, Ty::Bool);
    match (ty, form) {
        (Ty::Number, 0) => number_literal(g),
        (Ty::Number, 1) => format!("({} + {})", sub(&number), sub(&number)),
        (Ty::Number, 2) => format!("({} * {})", sub(&number), sub(&number)),
        (Ty::Number, 3) => format!("-({})", sub(&number)),
        (Ty::Number, 4) => format!("abs({})", sub(&number)),
        (Ty::Number, 5) => format!("max({}, {})", sub(&number), sub(&number)),
        (Ty::Number, 6) => format!("length({})", sub(&string)),
        (Ty::Number, 7) => format!("size({})", sub(&boxed(&string))),
        (Ty::Number, 8) => {
            let items = g.many(1, 4, |g| expr(g, n2, &Ty::Number));
            format!("sum([{}])", items.join(", "))
        }
        (Ty::String, 0) => string_literal(g),
        (Ty::String, 1) => format!("concat({}, {})", sub(&string), sub(&string)),
        (Ty::String, 2) => format!("to_upper({})", sub(&string)),
        (Ty::String, 3) => format!("trim({})", sub(&string)),
        (Ty::String, 4) => format!("to_string({})", sub(&number)),
        (Ty::String, 5) => format!("\"n=#{{{}}}\"", sub(&number)),
        (Ty::String, 6) => format!("join({}, \",\")", sub(&boxed(&string))),
        (Ty::Bool, 0) => g.pick(&["true", "false"]).to_string(),
        (Ty::Bool, 1) => format!("({} < {})", sub(&number), sub(&number)),
        (Ty::Bool, 2) => format!("({} == {})", sub(&string), sub(&string)),
        (Ty::Bool, 3) => format!("({} && {})", sub(&bool), sub(&bool)),
        (Ty::Bool, 4) => format!("!({})", sub(&bool)),
        (Ty::Bool, 5) => format!("contains({}, {})", sub(&string), sub(&string)),
        (Ty::Bool, _) => format!("is_empty({})", sub(&boxed(&number))),
        (Ty::Array(e), 0) => {
            let items = g.many(1, 3, |g| expr(g, n2, e));
            format!("[{}]", items.join(", "))
        }
        (Ty::Array(_), 1) => format!("reverse({})", sub(ty)),
        (Ty::Array(e), 2) => format!("append({}, {})", sub(ty), sub(e)),
        (Ty::Array(_), 3) => format!("concat_array({}, {})", sub(ty), sub(ty)),
        (Ty::Array(_), 4) => format!("filter({}, \\(v) -> true)", sub(ty)),
        (Ty::Array(_), _) => format!("map({}, \\(v) -> v)", sub(ty)),
        _ => format!("({} ? {} : {})", sub(&bool), sub(ty), sub(ty)),
    }
}

fn number_literal(g: &mut Gen) -> String {
    if g.bool() {
        g.int(0, 1000).to_string()
    } else {
        format!("{}.{}", g.int(0, 99), g.int(0, 99))
    }
}

/// An interpreted string literal: wide characters, quotes, escapes.
fn string_literal(g: &mut Gen) -> String {
    const PLAIN: &str = "abc XYZ09-_.,:;!?'éß字👍";
    const ESCAPES: [&str; 7] = ["\\\"", "\\\\", "\\n", "\\t", "\\r", "\\u{1F600}", "\\u{7}"];
    let plain: Vec<char> = PLAIN.chars().collect();
    let parts = g.list(|g| match g.weighted(&[6, 1]) {
        0 => g.pick(&plain).to_string(),
        _ => g.pick(&ESCAPES).to_string(),
    });
    format!("\"{}\"", parts.concat())
}

#[test]
fn an_expression_evaluates_to_a_value_of_the_type_the_checker_gives_it() {
    check_cases(200, |g| {
        let depth = (g.size / 20).min(3);
        let ty = Ty::random(g, depth);
        let source = format!("x = {}\n", expr(g, (g.size / 10).min(6), &ty));
        let core = compiled(&source);
        let key = ("main.lask".into(), "x".into());
        let found = core.decls[&key].ty.clone();
        assert_eq!(found.to_string(), ty.shown(), "{source}");
        let task = Task::new();
        let run = Arc::new(Run::new(Arc::new(core), Mock::simple()));
        let value = Evaluator::new(&task, run).top(&key).unwrap();
        if let Err(why) = cast(&found, &value) {
            panic!("{source} is {}{why}", to_json(&value));
        }
    });
}

/// A value that is data, as JSON can hold it: objects are records.
fn data(g: &mut Gen, n: usize) -> Static {
    let text = |g: &mut Gen, of: &str| -> Name {
        let of: Vec<char> = of.chars().collect();
        g.list(|g| *g.pick(&of))
            .into_iter()
            .collect::<String>()
            .into()
    };
    let weights: &[usize] = if n == 0 {
        &[2, 2, 1, 1]
    } else {
        &[2, 2, 1, 1, 1, 1]
    };
    match g.weighted(weights) {
        0 => Static::Number(Number::new(g.int(-100_000, 100_000), g.int(-6, 6))),
        1 => Static::Text(text(g, "ab \"\\\n\t\u{1}éß字👍")),
        2 => Static::Bool(g.bool()),
        3 => Static::Null,
        4 => Static::Array(g.many(0, 4, |g| data(g, n / 2))),
        _ => {
            let fields = g.many(0, 4, |g| (text(g, "aZ_-.é字 "), data(g, n / 2)));
            let fields: std::collections::BTreeMap<_, _> = fields.into_iter().collect();
            Static::Record(fields.into_iter().collect())
        }
    }
}

fn written(value: &Value) -> String {
    to_json(value).to_string()
}

fn read(text: &str) -> Value {
    read_json(text).unwrap_or_else(|_| panic!("{text} does not read"))
}

#[test]
fn json_reads_back_as_the_value_it_was_written_from() {
    check(|g| {
        let value = data(g, g.size.min(6));
        let read = read(&written(&value.value()));
        assert_eq!(Static::of(&read), Some(value));
    });
}

#[test]
fn a_value_read_back_is_written_as_the_same_text() {
    check(|g| {
        let text = written(&data(g, g.size.min(6)).value());
        assert_eq!(written(&read(&text)), text);
    });
}

/// 1.5 - 0.5 is 1 as 1 is, and the two compare equal.
#[test]
fn one_value_is_written_as_one_text() {
    let one = |coefficient: i64, exponent| Value::from(Number::new(coefficient, exponent));
    assert_eq!(written(&one(10, -1)), written(&one(1, 0)));
}
