//! Calls of built-ins: those of the predicate fragment computed (spec
//! 4.7), and every other one a value about which nothing is known.

use std::sync::Arc;

use lask_syntax::types::Type;

use super::state::{Divided, Division, Env, Outcome, Prover, Reduction};
use super::translate::Given;
use super::value::{
    COUNT_BOUND, Range, Sym, Term, conj, disj, holds_char, is_writable, joined, string, term, yes,
};
use crate::core::{BinaryOp, Core, CoreKind, Lambda};
use crate::prover::affix::{self, Part};
use crate::prover::pattern::{search_language, whole_language};

/// The built-ins that call a function with the elements of an array.
const ITERATING: [&str; 7] = [
    "map", "filter", "for_each", "sort_by", "find", "any", "flat_map",
];

/// A literal needle longer than this is not split across the parts of a
/// joined string.
const LONGEST_SPLIT: usize = 32;

const LINE_BREAKS: [&str; 2] = ["\n", "\r"];

fn literal_lambda(c: &Core) -> Option<&Arc<Lambda>> {
    match &*c.kind {
        CoreKind::Lambda(l) => Some(l),
        _ => None,
    }
}

impl<'a> Prover<'a> {
    pub fn builtin(&mut self, env: &Env, name: &str, args: &[Core]) -> Outcome {
        let (ok, vs) = match args {
            [xs, f] if ITERATING.contains(&name) && literal_lambda(f).is_some() => {
                let f = literal_lambda(f).expect("checked above");
                let (ok, sx, v) = self.iteration(env, name, xs, f);
                if let Sym::Array(..) = v {
                    return (ok, v);
                }
                (ok, vec![sx, v])
            }
            [xs, initial, f] if name == "reduce" && literal_lambda(f).is_some() => {
                let f = literal_lambda(f).expect("checked above");
                return self.reduce(env, xs, initial, f);
            }
            _ => {
                let given = args.iter().map(|a| self.expr(env, a));
                let (holds, vs): (Vec<Term>, Vec<Sym>) = given.unzip();
                (conj(holds), vs)
            }
        };
        // It never returns: what comes after it is reached only when it
        // is not evaluated.
        if name == "fail" {
            return ("false".into(), Sym::Null);
        }
        let (more, v) = self.computed(env, name, args, &vs);
        (conj([ok, more]), v)
    }

    /// The function given an iteration over an array is called with its
    /// elements: one whose elements satisfy a contract gives them it.
    fn iteration(&mut self, env: &Env, name: &str, xs: &Core, f: &Lambda) -> (Term, Sym, Sym) {
        let (ok, sx) = self.expr(env, xs);
        let element = self.element_contract(&sx);
        let given = self.range_of(&sx).map_or(Given::Nothing, Given::In);
        let applied = self.apply(env, None, f, &[element], &[given]);
        let (db, result) = applied.body;
        let v = match (name, &sx, applied.positional.first()) {
            // An array as long as the one iterated, of the results of the
            // function, or one no longer, of the elements for which it is
            // true.
            ("map", Sym::Array(n, _), _) => self.built("=", n, conj([applied.given, db]), result),
            ("filter", Sym::Array(n, _), Some(p)) => {
                let holds = self.as_bool(&result);
                let holds = holds.unwrap_or_else(|| "false".into());
                let given = conj([applied.given, db, holds]);
                self.built("<=", n, given, p.clone())
            }
            ("sort_by", Sym::Array(n, _), Some(p)) => self.built("=", n, applied.given, p.clone()),
            _ => self.fresh(),
        };
        (ok, sx, v)
    }

    fn reduce(&mut self, env: &Env, xs: &Core, initial: &Core, f: &Arc<Lambda>) -> Outcome {
        let (dx, sx) = self.expr(env, xs);
        let (dz, sz) = self.expr(env, initial);
        let element = self.element_contract(&sx);
        let range = self.range_of(&sx);
        let given = range.clone().map_or(Given::Nothing, Given::In);
        let contracts = [None, element.clone()];
        self.apply(env, None, f, &contracts, &[Given::Nothing, given]);
        // A value of the sort of the initial one, of which what is known
        // is proven by induction.
        let v = self.like(&sz);
        if let Sym::Number(t) | Sym::Text(t) = &v {
            let reduction = Reduction {
                env: env.clone(),
                initial: sz,
                element,
                range,
                function: f.clone(),
            };
            self.reductions.insert(t.clone(), reduction);
        }
        (conj([dx, dz]), v)
    }

    /// The value of a built-in of values, with the condition under which
    /// it does not fail of them.
    fn computed(&mut self, env: &Env, name: &str, args: &[Core], vs: &[Sym]) -> Outcome {
        let certain = |v: Sym| (yes(), v);
        match (name, vs) {
            ("add", [x, y]) => self.binary(BinaryOp::Add, x, y),
            ("sub", [x, y]) => self.binary(BinaryOp::Sub, x, y),
            ("mul", [x, y]) => self.binary(BinaryOp::Mul, x, y),
            ("div", [x, y]) => self.binary(BinaryOp::Div, x, y),
            ("range", [x, y]) => self.range(x, y),
            ("join", [xs, separator]) => certain(self.join(env, xs, separator)),
            ("reverse", [xs]) => certain(
                self.array_of_parts(std::slice::from_ref(xs), |ns, m| term!("(= {m} {})", ns[0])),
            ),
            ("take", [xs, k]) => self.number1(k, &mut |p, t| (yes(), p.slice(xs, "0.0", Some(t)))),
            ("drop", [xs, k]) => self.number1(k, &mut |p, t| (yes(), p.slice(xs, t, None))),
            ("slice", [xs, from, to]) => {
                self.number2(from, to, &mut |p, t, u| (yes(), p.slice(xs, t, Some(u))))
            }
            ("concat_array", [_, _]) => {
                certain(self.array_of_parts(vs, |ns, m| term!("(= {m} (+ {}))", ns.join(" "))))
            }
            ("abs", [x]) => self.each(x, &mut |p, x| {
                p.number1(x, &mut |_, t| {
                    let negated = Sym::Number(term!("(- {t})"));
                    let itself = Sym::Number(t.clone());
                    let cases = [
                        (term!("(< {t} 0.0)"), negated),
                        (term!("(>= {t} 0.0)"), itself),
                    ];
                    (yes(), Sym::cases(cases))
                })
            }),
            ("ceil", [x]) => self.each(x, &mut |p, x| {
                p.number1(x, &mut |p, t| {
                    let ceiling = format!("(- (to_real (to_int (- {t}))))");
                    (yes(), Sym::Number(p.named(&ceiling)))
                })
            }),
            ("min", [x, y]) => self.one_of(x, y, "<=", ">"),
            ("max", [x, y]) => self.one_of(x, y, ">=", "<"),
            ("mod", [x, y]) => self.each2(x, y, &mut |p, x, y| {
                p.number2(x, y, &mut |p, t, u| p.remainder(t, u))
            }),
            ("clamp", [x, low, high]) => self.clamp(x, low, high),
            ("length", [s]) => self.of_each(s, &mut |p, x| {
                let t = p.as_text(x)?;
                // Bounded as a number: of the string itself, Z3 decides a
                // pattern of a joined string far worse.
                let n = p.named(&format!("(to_real (str.len {t}))"));
                p.axiom(term!("(< {n} {COUNT_BOUND}.0)"));
                Some(Sym::Number(n))
            }),
            ("size", [xs]) => self.of_each(xs, &mut |p, x| {
                let n = p.as_size(x)?;
                Some(Sym::Number(p.named(&format!("(to_real {n})"))))
            }),
            ("is_empty", [xs]) => self.of_each(xs, &mut |p, x| {
                let n = p.as_size(x)?;
                Some(Sym::Bool(term!("(= {n} 0)")))
            }),
            ("floor", [x]) => self.of_each(x, &mut |p, x| {
                let t = p.as_number(x)?;
                Some(Sym::Number(p.floor(&t)))
            }),
            ("is_integer", [x]) => self.of_each(x, &mut |p, x| {
                let t = p.as_number(x)?;
                Some(Sym::Bool(term!("(is_int {t})")))
            }),
            _ => {
                let v = self.of_text(name, args, vs);
                certain(v.unwrap_or_else(|| self.fresh()))
            }
        }
    }

    /// Compute of each alternative of a value what does not fail, a value
    /// of which nothing is known where it cannot be.
    fn of_each(&mut self, x: &Sym, f: &mut dyn FnMut(&mut Self, &Sym) -> Option<Sym>) -> Outcome {
        let (_, v) = self.each(x, &mut |p, x| {
            let v = f(p, x);
            (yes(), v.unwrap_or_else(|| p.fresh()))
        });
        (yes(), v)
    }

    fn number1(&mut self, x: &Sym, f: &mut dyn FnMut(&mut Self, &Term) -> Outcome) -> Outcome {
        match self.as_number(x) {
            Some(t) => f(self, &t),
            None => (yes(), self.fresh()),
        }
    }

    fn number2(
        &mut self,
        x: &Sym,
        y: &Sym,
        f: &mut dyn FnMut(&mut Self, &Term, &Term) -> Outcome,
    ) -> Outcome {
        let (t, u) = (self.as_number(x), self.as_number(y));
        match (t, u) {
            (Some(t), Some(u)) => f(self, &t, &u),
            _ => (yes(), self.fresh()),
        }
    }

    /// The integers from one bound up to the other: it fails of any other
    /// number.
    fn range(&mut self, x: &Sym, y: &Sym) -> Outcome {
        self.number2(x, y, &mut |p, from, to| {
            let m = p.fresh_size();
            let whole = term!("(and (is_int {from}) (is_int {to}))");
            p.axiom(term!(
                "(=> {whole} (= (to_real {m}) (ite (<= {to} {from}) 0.0 (- {to} {from}))))"
            ));
            let e = p.fresh_number();
            let range = Range {
                from: from.clone(),
                to: to.clone(),
            };
            let element = (range.holds(&e), Sym::Number(e));
            p.elements.insert(m.clone(), element);
            p.ranges.insert(m.clone(), range);
            (whole, Sym::Array(m, None))
        })
    }

    fn join(&mut self, env: &Env, xs: &Sym, separator: &Sym) -> Sym {
        let y = self.as_text(separator);
        let (Sym::Array(n, written), Some(y)) = (xs, y) else {
            return self.fresh();
        };
        // The elements written out, and the separator between them.
        if let Some(es) = written {
            let texts: Vec<Option<Term>> = es.iter().map(|e| self.as_text(e)).collect();
            let Some(texts) = texts.into_iter().collect::<Option<Vec<Term>>>() else {
                return self.fresh();
            };
            let mut all = Vec::new();
            for (i, t) in texts.into_iter().enumerate() {
                if i > 0 {
                    all.push(y.clone());
                }
                all.push(t);
            }
            return Sym::Text(joined(&all));
        }
        let of = (n.clone(), y.clone());
        if let Some(v) = self.joins.get(&of) {
            return Sym::Text(v.clone());
        }
        let v = self.fresh_text();
        self.joins.insert(of, v.clone());
        self.axiom(term!("(=> (= {n} 0) (= {v} \"\"))"));
        // A line break of the join is one of an element or of the
        // separator: of an element, one that satisfies what every element
        // is known to, a witness of its own.
        let element = self.element_contract(xs);
        for c in LINE_BREAKS {
            let some = self.fresh_bool();
            if let Some(contract) = &element {
                let witness = self.fresh_of("element", &Type::String);
                let fact = self.fact(env, &witness, contract).unwrap_or_else(yes);
                if let Sym::Text(w) = &witness {
                    self.axiom(term!("(=> {some} (and {fact} {}))", holds_char(w, c)));
                }
            }
            let (in_join, in_separator) = (holds_char(&v, c), holds_char(&y, c));
            self.axiom(term!("(=> {in_join} (or {some} {in_separator}))"));
        }
        Sym::Text(v)
    }

    /// `slice(xs, from, to)` (15.4), to the end of the array without a
    /// second bound: both clamped to the array, when both are whole; and
    /// no more than the array otherwise.
    fn slice(&mut self, xs: &Sym, from: &str, to: Option<&Term>) -> Sym {
        self.array_of_parts(std::slice::from_ref(xs), |ns, m| {
            let n = &ns[0];
            let all = format!("(to_real {n})");
            let to = to.map_or(&*all, |t| &**t);
            let clamped = |t: &str| format!("(ite (< {t} 0.0) 0.0 (ite (> {t} {all}) {all} {t}))");
            let size = format!("(- {} {})", clamped(to), clamped(from));
            let exact = format!("(= (to_real {m}) (ite (< {size} 0.0) 0.0 {size}))");
            term!("(and (<= {m} {n}) (=> (and (is_int {from}) (is_int {to})) {exact}))")
        })
    }

    /// The first of two numbers where it compares so to the second, and
    /// the second where it compares the other way.
    fn one_of(&mut self, x: &Sym, y: &Sym, first: &str, second: &str) -> Outcome {
        self.each2(x, y, &mut |p, x, y| {
            p.number2(x, y, &mut |_, t, u| {
                let cases = [
                    (term!("({first} {t} {u})"), Sym::Number(t.clone())),
                    (term!("({second} {t} {u})"), Sym::Number(u.clone())),
                ];
                (yes(), Sym::cases(cases))
            })
        })
    }

    /// The remainder of a division rounded down (15.2): 0 or of the sign
    /// of the divisor, below it in magnitude, and whole of whole numbers.
    /// Of a constant divisor it is also the exact remainder; of an
    /// unknown one that would be a non-linear question, which these
    /// bounds spare Z3.
    fn remainder(&mut self, t: &Term, u: &Term) -> Outcome {
        let is_constant = u.chars().all(|c| "0123456789.()-/ ".contains(c));
        let v = if is_constant {
            let exact = format!("(- {t} (* {u} (to_real (to_int (/ {t} {u})))))");
            self.arithmetic(&exact).1
        } else {
            let result = self.fresh_number();
            self.divisions.push(Division {
                dividend: t.clone(),
                divisor: u.clone(),
                result: result.clone(),
                how: Divided::Remainder,
            });
            result
        };
        self.axiom(term!("(=> (> {u} 0.0) (and (>= {v} 0.0) (< {v} {u})))"));
        self.axiom(term!("(=> (< {u} 0.0) (and (<= {v} 0.0) (> {v} {u})))"));
        self.axiom(term!("(=> (and (is_int {t}) (is_int {u})) (is_int {v}))"));
        (term!("(not (= {u} 0.0))"), Sym::Number(v))
    }

    fn clamp(&mut self, x: &Sym, low: &Sym, high: &Sym) -> Outcome {
        let [t, l, h] = [x, low, high].map(|s| self.as_number(s));
        let (Some(t), Some(l), Some(h)) = (t, l, h) else {
            return (yes(), self.fresh());
        };
        let holds = term!("(<= {l} {h})");
        let cases = [
            (term!("(< {t} {l})"), Sym::Number(l.clone())),
            (
                term!("(and (>= {t} {l}) (> {t} {h}))"),
                Sym::Number(h.clone()),
            ),
            (term!("(and (>= {t} {l}) (<= {t} {h}))"), Sym::Number(t)),
        ];
        (holds, Sym::cases(cases))
    }

    /// The built-ins of strings. None when what is given is not what the
    /// prover can compute of.
    fn of_text(&mut self, name: &str, args: &[Core], vs: &[Sym]) -> Option<Sym> {
        let literal = |i: usize| args.get(i).and_then(Core::as_text).map(|t| &**t);
        match (name, vs) {
            // A literal needle is a language, as a pattern is: Z3 reasons
            // with it alongside the patterns a string is known to match,
            // where of a `str.contains` beside them it often cannot
            // decide.
            ("contains" | "starts_with" | "ends_with", [s, t]) => {
                if let Some(needle) = literal(1) {
                    let x = self.as_text(s)?;
                    // One too long to split is asked of the whole string.
                    let parts = if needle.chars().count() <= LONGEST_SPLIT {
                        affix::parts(&x)
                    } else {
                        vec![Part::Term(x.to_string())]
                    };
                    let ask = match name {
                        "contains" => affix::contains,
                        "starts_with" => affix::starts_with,
                        _ => affix::ends_with,
                    };
                    return Some(Sym::Bool(ask(needle, &parts).into()));
                }
                let (x, y) = self.text2(s, t)?;
                // Z3 names the part first when it is at an end.
                Some(Sym::Bool(match name {
                    "contains" => term!("(str.contains {x} {y})"),
                    "starts_with" => term!("(str.prefixof {y} {x})"),
                    _ => term!("(str.suffixof {y} {x})"),
                }))
            }
            ("index_of", [s, t]) => {
                let (x, y) = self.text2(s, t)?;
                let n = self.named(&format!("(to_real (str.indexof {x} {y} 0))"));
                Some(Sym::Number(n))
            }
            ("substring", [s, from, to]) => self.substring(s, from, to),
            // A part of the string.
            ("trim", [s]) => {
                let x = self.as_text(s)?;
                let v = self.fresh_text();
                self.axiom(term!("(str.contains {x} {v})"));
                Some(Sym::Text(v))
            }
            // Letters changed, and no line break made or taken away;
            // empty when the string is.
            ("to_lower" | "to_upper", [s]) => {
                let x = self.as_text(s)?;
                let v = self.fresh_text();
                self.axiom(term!("(= (= {x} \"\") (= {v} \"\"))"));
                for c in LINE_BREAKS {
                    self.axiom(term!("(= {} {})", holds_char(&v, c), holds_char(&x, c)));
                }
                Some(Sym::Text(v))
            }
            ("repeat", [s, _]) => {
                let x = self.as_text(s)?;
                let v = self.fresh_text();
                self.breaks_only_as(&v, &x);
                if let Some(text) = literal(0).filter(|t| is_writable(t)) {
                    let copies = format!("(re.* (str.to_re {}))", string(text));
                    self.axiom(term!("(str.in_re {v} {copies})"));
                }
                Some(Sym::Text(v))
            }
            // The string, after or before a fill of the characters of the
            // pad.
            ("pad_start" | "pad_end", [s, _, pad]) => {
                let (x, y) = self.text2(s, pad)?;
                let fill = self.fresh_text();
                self.breaks_only_as(&fill, &y);
                if let Some(text) = literal(2).filter(|t| is_writable(t)) {
                    self.axiom(term!("(str.in_re {fill} (re.* {}))", any_char_of(text)));
                }
                Some(Sym::Text(if name == "pad_start" {
                    term!("(str.++ {fill} {x})")
                } else {
                    term!("(str.++ {x} {fill})")
                }))
            }
            // Each element a part of the string.
            ("split", [s, _]) => {
                let x = self.as_text(s)?;
                let (m, e) = (self.fresh_size(), self.fresh_text());
                let element = (term!("(str.contains {x} {e})"), Sym::Text(e));
                self.elements.insert(m.clone(), element);
                Some(Sym::Array(m, None))
            }
            // Every occurrence replaced, left to right, as SMT-LIB's
            // str.replace_all does: of an empty one, none.
            ("replace", [s, from, to]) => {
                let [x, y, z] = [s, from, to].map(|s| self.as_text(s));
                Some(Sym::Text(term!("(str.replace_all {} {} {})", x?, y?, z?)))
            }
            ("contains_array", [Sym::Array(_, Some(es)), x]) => {
                let same: Vec<Term> = es.iter().map(|e| self.equal(x, e)).collect();
                Some(Sym::Bool(disj(&same)))
            }
            ("regex_test" | "regex_full_test", [s, _]) => {
                let pattern = args.get(1)?.as_text()?;
                self.matches(name, s, pattern)
            }
            _ => None,
        }
    }

    fn text2(&mut self, s: &Sym, t: &Sym) -> Option<(Term, Term)> {
        let (x, y) = (self.as_text(s), self.as_text(t));
        Some((x?, y?))
    }

    /// Both ends clamped to the string, and of whole numbers exactly
    /// SMT-LIB's str.substr; of any other, a part of the string.
    fn substring(&mut self, s: &Sym, from: &Sym, to: &Sym) -> Option<Sym> {
        let x = self.as_text(s)?;
        let (low, high) = (self.as_number(from), self.as_number(to));
        let v = self.fresh_text();
        self.axiom(term!("(str.contains {x} {v})"));
        if let (Some(low), Some(high)) = (low, high) {
            let length = format!("(to_real (str.len {x}))");
            let clamped =
                |t: &str| format!("(ite (< {t} 0.0) 0.0 (ite (> {t} {length}) {length} {t}))");
            let start = clamped(&low);
            let count = format!("(- {} {start})", clamped(&high));
            let count = format!("(to_int (ite (< {count} 0.0) 0.0 {count}))");
            self.axiom(term!(
                "(=> (and (is_int {low}) (is_int {high})) (= {v} (str.substr {x} (to_int {start}) {count})))"
            ));
        }
        Some(Sym::Text(v))
    }

    /// That a string holds a line break only when another does.
    fn breaks_only_as(&mut self, v: &str, x: &str) {
        for c in LINE_BREAKS {
            let (here, there) = (holds_char(v, c), holds_char(x, c));
            self.axiom(term!("(=> {here} (or false {there}))"));
        }
    }

    /// A pattern is the language of the strings it matches in, or that it
    /// matches the whole of, when it is read exactly; otherwise a
    /// predicate about which nothing is known but that the same built-in
    /// of the same pattern gives the same answer of the same string.
    fn matches(&mut self, name: &str, s: &Sym, pattern: &Arc<str>) -> Option<Sym> {
        let language = match name {
            "regex_test" => search_language(pattern),
            _ => whole_language(pattern),
        };
        if let Some(language) = language {
            let t = self.as_text(s)?;
            return Some(Sym::Bool(term!("(str.in_re {t} {language})")));
        }
        let key = (name.into(), pattern.clone());
        let f = match self.patterns.get(&key) {
            Some(f) => f.clone(),
            None => {
                let f = term!("|regex {}|", self.patterns.len());
                self.patterns.insert(key, f.clone());
                self.declare_function(&f, "(String) Bool");
                f
            }
        };
        let t = self.as_text(s)?;
        Some(Sym::Bool(term!("({f} {t})")))
    }
}

/// The language of the characters of a text, each once.
fn any_char_of(text: &str) -> String {
    let mut chars: Vec<char> = Vec::new();
    for c in text.chars() {
        if !chars.contains(&c) {
            chars.push(c);
        }
    }
    let each = |c: &char| format!("(str.to_re {})", string(c.encode_utf8(&mut [0; 4])));
    let languages: Vec<String> = chars.iter().map(each).collect();
    match &languages[..] {
        [] => "re.none".into(),
        [one] => one.clone(),
        _ => format!("(re.union {})", languages.join(" ")),
    }
}
