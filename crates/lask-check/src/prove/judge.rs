//! The verdict of a crossing, as Z3 answers of it.
//!
//! How a script states the range of a Number makes the difference.
//! Exactly, Z3 works with numbers of hundreds of digits, and one step of
//! its work, which the resource limit counts, can take a thousand times
//! as long as another: a query of a floor of a product took minutes
//! within the limit. Loosely, it is known only that the largest magnitude
//! is above 1e15 and the least below 1e-15, which the true ones are: what
//! holds of every range of those holds of the true one, so that a proof
//! or a refutation made loosely stands, values that break a goal loosely
//! are shown only when they break it exactly, and a goal neither proven
//! nor refuted loosely is asked exactly, within a smaller limit.

use std::cell::OnceCell;
use std::collections::BTreeSet;

use lask_syntax::number::Number;
use lask_syntax::types::Refinement;

use super::obligation::Obligation;
use super::state::{Divided, Division, Prover};
use super::value::{LARGEST, TINY, Term, magnitude, real};
use crate::prover::smt::{brief_number, conjuncts, decimal, rational, render_value, simpler};
use crate::prover::{Answer, RESOURCE_LIMIT, integral::integral, solve, solve_within};

/// What became of a crossing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Proven,
    /// Values of the locals under which the predicate fails, as they are
    /// shown, when Z3 gives some that break it whatever is not known.
    Unproven(Option<Values>),
    /// Z3 ran out of its bound of work before it could tell.
    OutOfLimit,
    Refuted,
}

/// Locals with the values they have, as they are shown.
pub type Values = Vec<(String, String)>;

/// What a refutation says beyond its verdict: the predicates it breaks,
/// and values of the locals it breaks them at, if any.
#[derive(Default)]
pub struct Refutation {
    pub broken: Vec<String>,
    pub values: Option<Values>,
}

/// The values Z3 gives of the terms asked for.
type Model = Vec<(String, String)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bounds {
    Loose,
    Exact,
}

type Ask = fn(&str, &[&str]) -> Answer;

/// The limit of a query with the exact range of a Number: a tenth of the
/// limit of the others, since its steps can be far slower.
fn solve_exactly(script: &str, terms: &[&str]) -> Answer {
    solve_within(RESOURCE_LIMIT / 10, script, terms)
}

/// How many times values that break a goal are looked for again, when
/// those found break it only by what Z3 leaves unknown of a quotient.
const SEARCH_ROUNDS: usize = 8;

fn bounds_of(bounds: Bounds) -> String {
    let number = |n: &str| real(&n.parse().expect("a number written here"));
    let known = match bounds {
        Bounds::Exact => format!(
            "(assert (= {LARGEST} {}))\n(assert (= {TINY} {}))\n",
            number("1.7976931348623157e308"),
            number("5e-324")
        ),
        Bounds::Loose => format!(
            "(assert (> {LARGEST} {}))\n(assert (and (> {TINY} 0.0) (< {TINY} {})))\n",
            number("1e15"),
            number("1e-15")
        ),
    };
    format!("(declare-fun {LARGEST} () Real)\n(declare-fun {TINY} () Real)\n{known}")
}

/// The quoted symbols of a term.
fn symbols(t: &str) -> BTreeSet<&str> {
    t.split('|').skip(1).step_by(2).collect()
}

/// Everything in the sets that share a member with those known, or with
/// one that does, and so on.
fn closure<'t>(known: BTreeSet<&'t str>, sets: &[BTreeSet<&'t str>]) -> BTreeSet<&'t str> {
    let mut known = known;
    loop {
        let size = known.len();
        for set in sets {
            if !set.is_disjoint(&known) {
                known.extend(set);
            }
        }
        if known.len() == size {
            return known;
        }
    }
}

struct Judge<'p> {
    prover: &'p Prover<'p>,
    goal: &'p Term,
    failing: String,
    ob: &'p Obligation,
    /// What is known: the axioms and the facts of the crossing.
    pool: Vec<&'p Term>,
    /// Only the locals the question is about: those its facts and its
    /// goal name, and those the axioms tie to them.
    shown: Vec<(&'p str, &'p str)>,
    divisions: Vec<&'p Division>,
    /// Those known that share a value with the goal, and their symbols.
    related: OnceCell<(Vec<&'p Term>, BTreeSet<&'p str>)>,
}

/// The verdict of a crossing, and, when it is refuted, what is broken and
/// where.
pub fn judge(prover: &Prover, ob: &Obligation) -> (Verdict, Refutation) {
    let Some(goal) = &ob.goal else {
        return (Verdict::Unproven(None), Refutation::default());
    };
    let of_axioms: Vec<BTreeSet<&str>> = prover.axioms.iter().map(|a| symbols(a)).collect();
    let named = ob.facts.iter().chain([goal]).map(|t| &**t);
    let named: String = named.collect();
    let asked = closure(symbols(&named), &of_axioms);
    let mut shown: Vec<(&str, &str)> = Vec::new();
    for (t, n) in &ob.shown {
        let pair = (&**t, &**n);
        if asked.contains(t.trim_matches('|')) && !shown.contains(&pair) {
            shown.push(pair);
        }
    }
    let about = |d: &&Division| {
        let terms = format!("{}{}{}", d.dividend, d.divisor, d.result);
        !symbols(&terms).is_disjoint(&asked)
    };
    let judge = Judge {
        prover,
        goal,
        failing: format!("(not {goal})"),
        ob,
        pool: prover.axioms.iter().chain(&ob.facts).collect(),
        shown,
        divisions: prover.divisions.iter().filter(about).collect(),
        related: OnceCell::new(),
    };
    judge.verdict()
}

impl<'p> Judge<'p> {
    fn verdict(&self) -> (Verdict, Refutation) {
        let plain = |v| (v, Refutation::default());
        let failing = [self.failing.clone()];
        let model = match solve(&self.script(Bounds::Loose, &failing), &self.terms()) {
            Answer::Unsat => return plain(Verdict::Proven),
            Answer::Unknown(why) => {
                let proven = self.weaker_cannot(&self.failing)
                    || self.proven_exactly()
                    || self.conjuncts_proven()
                    || self.inductive();
                if proven {
                    return plain(Verdict::Proven);
                }
                let why = why.to_lowercase();
                let limits = ["resource", "canceled", "timeout"];
                let out_of_limit = limits.iter().any(|l| why.contains(l));
                return plain(if out_of_limit {
                    Verdict::OutOfLimit
                } else {
                    Verdict::Unproven(None)
                });
            }
            Answer::Sat(model) => model,
        };
        // The facts hold together, so the crossing is reached: one that
        // breaks the goal wherever it is reached is refuted.
        if self.cannot(self.goal) {
            // A refutation names the predicates that cannot hold where
            // the crossing is reached, of a contract of more than one,
            // and gives values at which it is reached, as any would do.
            let broken = self.ob.parts.iter().filter(|(_, g)| self.cannot(g));
            let refutation = Refutation {
                broken: broken.map(|(p, _)| p.to_string()).collect(),
                values: self.values_found(model),
            };
            return (Verdict::Refuted, refutation);
        }
        if self.proven_exactly() || self.inductive() {
            return plain(Verdict::Proven);
        }
        // Nothing is said of an assumed predicate that is not proven.
        let proved = self.ob.held == Refinement::Proved;
        let values = proved.then(|| self.values_found(model)).flatten();
        plain(Verdict::Unproven(values))
    }

    fn terms(&self) -> Vec<&str> {
        self.shown.iter().map(|(t, _)| *t).collect()
    }

    fn script(&self, bounds: Bounds, extra: &[String]) -> String {
        self.script_of(bounds, self.pool.iter().map(|t| &***t), extra)
    }

    fn script_of<'t>(
        &self,
        bounds: Bounds,
        known: impl Iterator<Item = &'t str>,
        extra: &'t [String],
    ) -> String {
        let mut out = bounds_of(bounds);
        for line in self.prover.decls.values() {
            out.push_str(line);
            out.push('\n');
        }
        for a in known.chain(extra.iter().map(|t| &**t)) {
            out.push_str(&format!("(assert {a})\n"));
        }
        out
    }

    /// Whether an assertion cannot hold with what is known.
    fn cannot(&self, assertion: &str) -> bool {
        let script = self.script(Bounds::Loose, &[assertion.into()]);
        solve(&script, &[]) == Answer::Unsat || self.weaker_cannot(assertion)
    }

    /// The same asked of less than all that is known, when all of it is
    /// not decided: of the whole numbers alone, and of only the facts
    /// that share a value with the goal, those of a parameter it does not
    /// read left out. Each knows less than the script, so what it cannot
    /// hold with, the script cannot either.
    fn weaker_cannot(&self, assertion: &str) -> bool {
        let extra = [assertion.to_string()];
        let cannot = |script: &str| solve(script, &[]) == Answer::Unsat;
        if cannot(&integral(&self.script(Bounds::Loose, &extra))) {
            return true;
        }
        // Of the text of a whole number, its shape alone, a sign and
        // digits, and not which digits: Z3 decides a pattern of a string
        // joined from such texts at once without the digits, and often
        // not at all with them.
        let of_digits = |t: &str| t.contains("str.from_int");
        if self.pool.iter().any(|t| of_digits(t)) {
            let rest = self.pool.iter().map(|t| &***t).filter(|t| !of_digits(t));
            if cannot(&self.script_of(Bounds::Loose, rest, &extra)) {
                return true;
            }
        }
        let (related, _) = self.related();
        if related.len() == self.pool.len() {
            return false;
        }
        let related = related.iter().map(|t| &***t);
        let script = self.script_of(Bounds::Loose, related, &extra);
        cannot(&script) || cannot(&integral(&script))
    }

    fn related(&self) -> &(Vec<&'p Term>, BTreeSet<&'p str>) {
        self.related.get_or_init(|| {
            let sets: Vec<BTreeSet<&str>> = self.pool.iter().map(|t| symbols(t)).collect();
            let close = closure(symbols(self.goal), &sets);
            let pairs = self.pool.iter().zip(&sets);
            let related = pairs.filter(|(_, s)| !s.is_disjoint(&close));
            (related.map(|(t, _)| *t).collect(), close.clone())
        })
    }

    /// What holds loosely holds exactly, but not the other way: a sum of
    /// numbers up to 1e20 may be beyond a range that is only above 1e15.
    /// What is neither proven nor refuted loosely is asked again of the
    /// range itself, within the smaller limit, and of the whole numbers
    /// alone: that a square is within the range bounds what is squared,
    /// which Z3 finds of whole numbers only so.
    fn proven_exactly(&self) -> bool {
        let script = self.script(Bounds::Exact, std::slice::from_ref(&self.failing));
        let cannot = |script: &str| solve_exactly(script, &[]) == Answer::Unsat;
        cannot(&script) || cannot(&integral(&script))
    }

    fn inductive(&self) -> bool {
        let goal = self.ob.inductive.as_ref();
        goal.is_some_and(|g| self.cannot(&format!("(not {g})")))
    }

    /// A goal that is a conjunction holds when each of its conjuncts
    /// does: Z3 often decides each of a few string predicates alone where
    /// it gives up on all of them at once.
    fn conjuncts_proven(&self) -> bool {
        let goals = conjuncts(self.goal);
        goals.len() > 1 && goals.iter().all(|g| self.cannot(&format!("(not {g})")))
    }

    // Values that break a goal

    /// Values that break the goal, of the locals the goal reads and those
    /// a fact ties to them. What no fact ties to the goal can be anything
    /// at all, and naming it only misleads.
    fn values_found(&self, model: Model) -> Option<Values> {
        let found = self.any_values(model)?;
        let (_, tied) = self.related();
        let is_tied = |n: &str| {
            let mut of = self.shown.iter().filter(|(_, name)| *name == n);
            of.any(|(t, _)| !symbols(t).is_disjoint(tied))
        };
        Some(found.into_iter().filter(|(n, _)| is_tied(n)).collect())
    }

    /// Values found loosely may break the goal only in a range of numbers
    /// other than the true one, as a product that is zero there: then
    /// they are looked for exactly.
    fn any_values(&self, model: Model) -> Option<Values> {
        if let Some(values) = self.search(model) {
            return Some(values);
        }
        for margin in [Number::new(5, -35), Number::new(5, -34)] {
            let told = self.rounding(&margin);
            if told.is_empty() {
                continue;
            }
            // Of numbers short enough to read first: Z3 may otherwise
            // give ones of hundreds of digits.
            for readable in [self.legible(), vec![]] {
                let failing = [self.failing.clone()];
                let extra = [&failing, &told[..], &readable].concat();
                let script = self.script(Bounds::Exact, &extra);
                if let Answer::Sat(model) = solve_exactly(&script, &self.terms())
                    && let Some(values) =
                        self.shown_values(&told, Bounds::Exact, solve_exactly, model)
                {
                    return Some(values);
                }
            }
        }
        let script = self.script(Bounds::Exact, std::slice::from_ref(&self.failing));
        match solve_exactly(&script, &self.terms()) {
            Answer::Sat(model) => self.shown_values(&[], Bounds::Exact, solve_exactly, model),
            _ => None,
        }
    }

    /// That a quotient of a divisor not a literal is the exact one rounded
    /// to 34 significant digits, or 0, as it is of a literal one, times
    /// the divisor: `|v * y - x| <= 5e-34 * |x|`; and first that it is
    /// within a tenth of that, as it is of a quotient whose leading digit
    /// is 9, which is where one rounds to the next power of ten. Either
    /// only guides where values are looked for, and those found are
    /// checked as any are. Products of unknowns slow Z3 in every proof, so
    /// it is told only where values are looked for, and of the range
    /// itself, whose largest magnitude Z3 then need not choose: of `a / b
    /// < 1`, it leads to a dividend and a divisor so large that the
    /// quotient rounds to 1.
    fn rounding(&self, margin: &Number) -> Vec<String> {
        let unknown = |d: &&&Division| d.how == Divided::Quotient && rational(&d.divisor).is_none();
        let told = self.divisions.iter().filter(unknown).map(|d| {
            let (x, y, v) = (&d.dividend, &d.divisor, &d.result);
            let off = magnitude(&format!("(- (* {v} {y}) {x})"));
            let (margin, size) = (real(margin), magnitude(x));
            format!("(or (= {v} 0.0) (<= {off} (* {margin} {size})))")
        });
        told.collect()
    }

    fn legible(&self) -> Vec<String> {
        let is_real = |t: &str| {
            let line = self.prover.decls.get(t);
            line.is_some_and(|l| l.ends_with("() Real)"))
        };
        let most = real(&Number::new(1, 36));
        let reals = self.shown.iter().filter(|(t, _)| is_real(t));
        reals
            .map(|(t, _)| format!("(< {} {most})", magnitude(t)))
            .collect()
    }

    /// Values that break the goal, looked for again where those found do
    /// not: Z3 knows only some of what a quotient is, so the operands it
    /// finds may be ones division is exact at, as 1 and 2 of `a / b * b >=
    /// 1`. What division gives at them is then told, which rules them
    /// out, and values asked for once more, a few times at most. What is
    /// told is so, so values found with it are checked as any are.
    fn search(&self, mut model: Model) -> Option<Values> {
        let mut learned: Vec<String> = Vec::new();
        for round in 0.. {
            if let Some(values) = self.shown_values(&learned, Bounds::Loose, solve, model.clone()) {
                return Some(values);
            }
            if round == SEARCH_ROUNDS || self.divisions.is_empty() {
                return None;
            }
            let pinned = self.shown.iter().filter_map(|(t, _)| {
                let v = value_of(&model, t)?;
                Some(format!("(= {t} {v})"))
            });
            let pinned: Vec<String> = pinned.collect();
            let failing = [self.failing.clone()];
            let script = self.script(Bounds::Loose, &[&failing, &learned[..], &pinned].concat());
            let Answer::Sat(at) = solve_exactly(&script, &self.operands()) else {
                return None;
            };
            let told = self.divided_at(&at)?.into_iter().flat_map(|d| d.told);
            let new: Vec<String> = told.filter(|t| !learned.contains(t)).collect();
            if new.is_empty() {
                return None;
            }
            learned.extend(new);
            let script = self.script(Bounds::Loose, &[&failing, &learned[..]].concat());
            let Answer::Sat(next) = solve_exactly(&script, &self.terms()) else {
                return None;
            };
            model = next;
        }
        None
    }

    fn operands(&self) -> Vec<&str> {
        let of = |d: &&'p Division| [&*d.dividend, &*d.divisor];
        self.divisions.iter().flat_map(of).collect()
    }

    /// Each quotient and remainder at the operands a model gives. None
    /// when one cannot be told.
    fn divided_at(&self, model: &Model) -> Option<Vec<DividedAt>> {
        let at = |t: &str| decimal(value_of(model, t)?);
        let of = |d: &&Division| {
            let (x, y, v) = (&d.dividend, &d.divisor, &d.result);
            let (a, b) = (at(x)?, at(y)?);
            // Nothing of one whose divisor is zero there, which that way
            // of reaching the crossing does not compute.
            if b.is_zero() {
                return Some(DividedAt::default());
            }
            let q = match d.how {
                Divided::Quotient => a.quotient(&b).fit()?,
                Divided::Remainder => a.remainder(&b),
            };
            let operands = [
                format!("(= {x} {})", real(&a)),
                format!("(= {y} {})", real(&b)),
            ];
            let is = format!("(= {v} {})", real(&q));
            let told = format!("(=> (and {}) {is})", operands.join(" "));
            Some(DividedAt {
                there: [&operands[..], &[is]].concat(),
                told: Some(told),
            })
        };
        self.divisions.iter().map(of).collect()
    }

    /// The values of a model, made brief, when they break the goal
    /// exactly, with what is learned of the quotients at values found
    /// before.
    fn shown_values(
        &self,
        learned: &[String],
        bounds: Bounds,
        ask: Ask,
        model: Model,
    ) -> Option<Values> {
        let is_number = |t: &&str| value_of(&model, t).is_some_and(|v| rational(v).is_some());
        let numeric: Vec<&str> = self.terms().into_iter().filter(is_number).collect();
        let first = self.settle(learned, bounds, ask, &model, &numeric);
        let mut candidates = vec![first];
        // Pinning one local can leave another only long values: when it
        // does, the other order, and none, are tried too. Each is
        // checked, the briefest first, and the first that breaks the goal
        // is shown: a long number is shown cut, and the cut one may not
        // break it.
        if candidates[0].iter().any(|(_, v)| shown_length(v) > 40) {
            let reversed: Vec<&str> = numeric.iter().rev().copied().collect();
            candidates.push(self.settle(learned, bounds, ask, &model, &reversed));
            candidates.push(model.clone());
            // Values that break the goal only as a sum or a product below
            // the least magnitude is 0 are long near any other number, as
            // `-1` and `-1 - 4e-324`, and short near the least magnitude,
            // as `5e-324` and `7.5e-324`; they are looked for there too,
            // of the range itself only.
            if bounds == Bounds::Exact {
                let small = numeric
                    .iter()
                    .map(|t| format!("(<= {} (* 1000.0 {TINY}))", magnitude(t)));
                let small: Vec<String> = learned.iter().cloned().chain(small).collect();
                let extra = [std::slice::from_ref(&self.failing), &small[..]].concat();
                if let Answer::Sat(near) = ask(&self.script(bounds, &extra), &self.terms()) {
                    candidates.push(self.settle(&small, bounds, ask, &near, &numeric));
                }
            }
        }
        candidates.sort_by_key(|m| m.iter().map(|(_, v)| shown_length(v)).sum::<usize>());
        candidates.iter().find_map(|m| self.breaking(learned, m))
    }

    /// The values of a model, shown, when they break the goal exactly.
    fn breaking(&self, learned: &[String], model: &Model) -> Option<Values> {
        let told = |bounds, first: Option<&str>, extra: &[String]| {
            let first = first.map(String::from);
            let first: Vec<String> = first.into_iter().collect();
            self.script(bounds, &[learned, &first, extra].concat())
        };
        // Each value as it is shown, and as it is checked: a number that
        // does not end is shown cut, and then the cut one is what is
        // checked.
        let (mut pinned, mut given) = (Vec::new(), Vec::new());
        for (t, n) in &self.shown {
            let Some(v) = value_of(model, t) else {
                continue;
            };
            let Some(text) = render_value(v) else {
                continue;
            };
            let cut = rational(v).and_then(|_| text.parse().ok());
            let checked = cut.map_or_else(|| v.into(), |n| real(&n));
            pinned.push(format!("(= {t} {checked})"));
            given.push((n.to_string(), brief(&text)));
        }
        // The values are shown only when the crossing can be reached at
        // them, and they break the goal whatever the prover leaves
        // unknown (a quotient, the text of a number): otherwise the check
        // may hold at them after all.
        //
        // Each quotient is taken to be the one division gives of the
        // operands a way of reaching the crossing has, and so is each
        // remainder of a divisor not a literal: left unknown, a quotient
        // lets the contract of a parameter hold at values it never holds
        // at, as `b` is 0 for `floor(b / 2) * 2 != b`, and the goal hold
        // at values it never holds at. What is asked first pins the
        // operands too, which only narrows it, so a way found is one; the
        // goal is asked of what a quotient is at those operands, which is
        // so whatever else holds.
        let script = told(Bounds::Exact, None, &pinned);
        let Answer::Sat(at) = solve_exactly(&script, &self.operands()) else {
            return None;
        };
        let divided = self.divided_at(&at)?;
        let there = divided.iter().flat_map(|d| d.there.iter().cloned());
        let there: Vec<String> = pinned.iter().cloned().chain(there).collect();
        if !is_sat(solve_exactly, &told(Bounds::Exact, None, &there)) {
            return None;
        }
        let so = divided.into_iter().flat_map(|d| d.told);
        let so: Vec<String> = pinned.into_iter().chain(so).collect();
        let script = told(Bounds::Exact, Some(self.goal), &so);
        (solve_exactly(&script, &[]) == Answer::Unsat).then_some(given)
    }

    /// Each number that is long to read is pinned, one local after the
    /// other, to the first shorter one under which the goal still fails,
    /// if any; then the values the pins leave.
    fn settle(
        &self,
        learned: &[String],
        bounds: Bounds,
        ask: Ask,
        fallback: &Model,
        order: &[&str],
    ) -> Model {
        let with = |pins: &[String], more: Option<String>| {
            let more: Vec<String> = more.into_iter().collect();
            let failing = [self.failing.clone()];
            self.script(bounds, &[&failing, learned, pins, &more].concat())
        };
        let mut pins: Vec<String> = Vec::new();
        for t in order {
            let Answer::Sat(found) = ask(&with(&pins, None), &[t]) else {
                continue;
            };
            let Some(r) = found.first().and_then(|(_, v)| rational(v)) else {
                continue;
            };
            let shorter = simpler(&r).into_iter();
            let mut shorter = shorter.map(|n| format!("(= {t} {})", real(&n)));
            pins.extend(shorter.find(|pin| is_sat(ask, &with(&pins, Some(pin.clone())))));
        }
        match ask(&with(&pins, None), &self.terms()) {
            Answer::Sat(model) => model,
            _ => fallback.clone(),
        }
    }
}

/// A quotient at operands a model gives: that the operands are those and
/// it is so, and that it is so whenever they are those.
#[derive(Default)]
struct DividedAt {
    there: Vec<String>,
    told: Option<String>,
}

fn is_sat(ask: Ask, script: &str) -> bool {
    matches!(ask(script, &[]), Answer::Sat(_))
}

fn value_of<'m>(model: &'m Model, term: &str) -> Option<&'m str> {
    model.iter().find(|(t, _)| t == term).map(|(_, v)| &**v)
}

fn shown_length(value: &str) -> usize {
    render_value(value).map_or(0, |v| v.chars().count())
}

fn brief(shown: &str) -> String {
    if shown.starts_with('"') {
        shown.into()
    } else {
        brief_number(shown)
    }
}
