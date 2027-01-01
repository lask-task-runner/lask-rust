//! SMT-LIB 2 as the prover writes and reads it (spec 4.7): numbers and
//! strings of the program as terms, and the values of a model as the
//! program would write them.

use std::fmt;

use lask_syntax::number::Number;
use lask_syntax::text::quote_string;
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, Zero};

/// A decimal as a real.
///
/// ```
/// use lask_check::prover::smt::real;
/// assert_eq!(real(&"1.5".parse().unwrap()), "(/ 15.0 10.0)");
/// assert_eq!(real(&"-2".parse().unwrap()), "(- 2.0)");
/// ```
pub fn real(n: &Number) -> String {
    if n.is_negative() {
        return format!("(- {})", real(&n.abs()));
    }
    match n.to_bigint() {
        Some(whole) => format!("{whole}.0"),
        None => {
            let denominator = Number::new(1, -n.exponent());
            format!("(/ {}.0 {denominator}.0)", n.coefficient())
        }
    }
}

/// A string as SMT-LIB writes one: quotes doubled, and everything
/// outside printable ASCII, the backslash included, as `\u{...}`.
///
/// ```
/// use lask_check::prover::smt::string;
/// assert_eq!(string("a\"é\\"), r#""a""\u{e9}\u{5c}""#);
/// ```
pub fn string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\"\""),
            '\\' => out.push_str("\\u{5c}"),
            ' '..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
        }
    }
    out.push('"');
    out
}

/// The characters of an SMT-LIB string, its quotes taken off.
pub fn unescaped(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("\"\"") {
            out.push('"');
            rest = after;
        } else if let Some((hex, after)) = rest.strip_prefix("\\u{").and_then(|r| r.split_once('}'))
            && let Ok(code) = u32::from_str_radix(hex, 16)
        {
            out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            rest = after;
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The values in the output of `(get-value ...)`, each as Z3 writes it.
///
/// ```
/// use lask_check::prover::smt::values;
/// let output = "((x 1.0)\n (y (- 2.0)) (s \"a b\"))";
/// assert_eq!(values(output), ["1.0", "(- 2.0)", "\"a b\""]);
/// ```
pub fn values(output: &str) -> Vec<String> {
    match &parse(output)[..] {
        [SExp::List(pairs)] => pairs
            .iter()
            .filter_map(|p| match p {
                SExp::List(pair) => match &pair[..] {
                    [_, value] => Some(value.to_string()),
                    _ => None,
                },
                SExp::Atom(_) => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// An s-expression. A string and a `|quoted|` symbol are atoms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SExp {
    Atom(String),
    List(Vec<SExp>),
}

impl SExp {
    pub fn atom(text: impl Into<String>) -> SExp {
        SExp::Atom(text.into())
    }

    /// A list that begins with an atom.
    pub fn of(head: &str, rest: impl IntoIterator<Item = SExp>) -> SExp {
        let head = SExp::atom(head);
        SExp::List(std::iter::once(head).chain(rest).collect())
    }

    pub fn as_atom(&self) -> Option<&str> {
        match self {
            SExp::Atom(a) => Some(a),
            SExp::List(_) => None,
        }
    }

    /// The atom a list begins with, and the rest of it.
    pub fn as_call(&self) -> Option<(&str, &[SExp])> {
        match self {
            SExp::List(xs) => {
                let (head, rest) = xs.split_first()?;
                Some((head.as_atom()?, rest))
            }
            SExp::Atom(_) => None,
        }
    }
}

impl fmt::Display for SExp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SExp::Atom(a) => f.write_str(a),
            SExp::List(xs) => {
                f.write_str("(")?;
                for (i, x) in xs.iter().enumerate() {
                    let space = if i > 0 { " " } else { "" };
                    write!(f, "{space}{x}")?;
                }
                f.write_str(")")
            }
        }
    }
}

/// The s-expressions of a text, as far as its parentheses match.
pub fn parse(text: &str) -> Vec<SExp> {
    Reader(text).list()
}

struct Reader<'a>(&'a str);

impl<'a> Reader<'a> {
    fn list(&mut self) -> Vec<SExp> {
        let mut out = Vec::new();
        loop {
            self.0 = self.0.trim_start();
            if self.0.is_empty() || self.0.starts_with(')') {
                return out;
            }
            out.push(self.one());
        }
    }

    fn one(&mut self) -> SExp {
        if let Some(rest) = self.0.strip_prefix('(') {
            self.0 = rest;
            let inner = self.list();
            self.0 = self.0.strip_prefix(')').unwrap_or(self.0);
            return SExp::List(inner);
        }
        let text = self.0;
        let end = match text.as_bytes()[0] {
            b'"' => string_end(text),
            b'|' => text[1..].find('|').map_or(text.len(), |i| i + 2),
            _ => text.find(['(', ')', ' ', '\n', '\t']).unwrap_or(text.len()),
        };
        self.0 = &text[end..];
        SExp::atom(&text[..end])
    }
}

/// Where the string a text begins with ends: at a quote that is not
/// doubled.
fn string_end(text: &str) -> usize {
    let mut at = 1;
    while let Some(i) = text[at..].find('"') {
        at += i + 1;
        if !text[at..].starts_with('"') {
            return at;
        }
        at += 1;
    }
    text.len()
}

/// The terms a conjunction is made of, nested ones flattened: a term
/// that is not one is its only conjunct.
///
/// ```
/// use lask_check::prover::smt::conjuncts;
/// assert_eq!(
///     conjuncts("(and (> x 0.0) (and (str.prefixof \"a b\" s) p))"),
///     ["(> x 0.0)", "(str.prefixof \"a b\" s)", "p"]
/// );
/// assert_eq!(
///     conjuncts("(and (=> g (and p q)) (=> (not g) r))"),
///     ["(=> g p)", "(=> g q)", "(=> (not g) r)"]
/// );
/// assert_eq!(conjuncts("(or p q)"), ["(or p q)"]);
/// ```
pub fn conjuncts(term: &str) -> Vec<String> {
    fn split(e: &SExp, out: &mut Vec<String>) {
        match e.as_call() {
            Some(("and", xs)) => xs.iter().for_each(|x| split(x, out)),
            // What holds of a way of reaching it holds part by part.
            Some(("=>", [given, x])) => {
                let mut parts = Vec::new();
                split(x, &mut parts);
                out.extend(parts.iter().map(|p| format!("(=> {given} {p})")));
            }
            _ => out.push(e.to_string()),
        }
    }
    match &parse(term)[..] {
        [e] if matches!(e.as_call(), Some(("and", _) | ("=>", [_, _]))) => {
            let mut out = Vec::new();
            split(e, &mut out);
            out
        }
        _ => vec![term.into()],
    }
}

/// A value of a model as the program would write it: a number, a string
/// or a boolean. Nothing for one that is not written as any, as an
/// algebraic number is.
///
/// ```
/// use lask_check::prover::smt::render_value;
/// assert_eq!(render_value("(- (/ 1.0 2.0))").unwrap(), "-0.5");
/// assert_eq!(render_value(r#""a""\u{e9}\u{0}""#).unwrap(), r#""a\"é\u{0}""#);
/// assert_eq!(render_value("(/ 1.0 3.0)").unwrap(), "0.3333333333333333");
/// ```
pub fn render_value(value: &str) -> Option<String> {
    if matches!(value, "true" | "false") {
        return Some(value.into());
    }
    if let Some(body) = literal(value) {
        return Some(quote_string(&body));
    }
    let r = rational(value)?;
    // A number that does not end is cut to 16 significant digits.
    let n = Number::exactly(&r).unwrap_or_else(|| Number::rounded(&r, 16));
    Some(shown_number(&n))
}

/// The characters of a term that is a string literal.
pub fn literal(term: &str) -> Option<String> {
    let body = term.strip_prefix('"')?.strip_suffix('"')?;
    Some(unescaped(body))
}

/// A number of a model as the decimal it is, when that ends. The
/// repetend of one that does not, whose denominator may have hundreds of
/// digits as those Z3 gives of the exact range of a Number do, is never
/// looked for.
///
/// ```
/// use lask_check::prover::smt::decimal;
/// assert_eq!(decimal("(- (/ 1.0 4.0))"), "-0.25".parse().ok());
/// assert_eq!(decimal("(/ 1.0 3.0)"), None);
/// assert_eq!(decimal("(/ 1.0 170141183460469231731687303715884105727.0)"), None);
/// ```
pub fn decimal(value: &str) -> Option<Number> {
    Number::exactly(&rational(value)?)
}

/// A number of a model: Z3 writes reals as decimals, and negations and
/// quotients of them. Nothing for anything else.
///
/// ```
/// use lask_check::prover::smt::rational;
/// use num_rational::BigRational;
/// let quarter = BigRational::new((-1).into(), 4.into());
/// assert_eq!(rational("(- (/ 1.0 4.0))"), Some(quarter));
/// assert_eq!(rational("true"), None);
/// ```
pub fn rational(value: &str) -> Option<BigRational> {
    let bare: String = value.chars().filter(|c| !"()".contains(*c)).collect();
    let words: Vec<&str> = bare.split_whitespace().collect();
    let (negative, words) = match &words[..] {
        ["-", rest @ ..] => (true, rest),
        all => (false, all),
    };
    let r = match words {
        ["/", a, b] => {
            let (a, b) = (decimal_literal(a)?, decimal_literal(b)?);
            (!b.is_zero()).then(|| a / b)?
        }
        [a] => decimal_literal(a)?,
        _ => return None,
    };
    Some(if negative { -r } else { r })
}

/// A number written as digits, with a fraction or without.
pub fn decimal_literal(text: &str) -> Option<BigRational> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) {
        return None;
    }
    let numerator: BigInt = format!("{whole}{fraction}").parse().ok()?;
    let places = u32::try_from(fraction.len()).ok()?;
    Some(BigRational::new(numerator, BigInt::from(10).pow(places)))
}

/// Shorter numbers to show in place of one a model gives, simplest
/// first: 0, then the number cut to no decimal place, then to one, and so
/// on to six, each rounded and then towards either side, then the number
/// cut to one, two and three significant digits, which is what shortens
/// one very large or very small; those of fewer significant digits first,
/// so that a number of hundreds of digits is not cut to a whole one of
/// hundreds still. None when the number is short already: no more than
/// two decimal places, and less than a million.
///
/// ```
/// use lask_check::prover::smt::{rational, shown_number, simpler};
/// let shown = |value: &str| -> Vec<String> {
///     simpler(&rational(value).unwrap()).iter().map(shown_number).collect()
/// };
/// assert_eq!(
///     shown("0.499899999999999999999999999999"),
///     ["0", "1", "0.5", "0.4", "0.49", "0.499", "0.4999", "0.4998", "0.49989", "0.499899"]
/// );
/// let small = |n: &str| format!("(/ {n}.0 1{}.0)", "0".repeat(169));
/// assert_eq!(
///     shown(&small("22227587")),
///     [
///         "0", "1", "0.1", "0.01", "0.001", "0.0001", "0.00001", "0.000001", "2e-162",
///         "2.2e-162", "2.22e-162"
///     ]
/// );
/// assert_eq!(shown("1.5"), [""; 0]);
/// assert_eq!(
///     shown(&small("20000000")),
///     ["0", "1", "0.1", "0.01", "0.001", "0.0001", "0.00001", "0.000001"]
/// );
/// let large = format!("89884656743115785{}.01", "0".repeat(291));
/// assert_eq!(shown(&large)[..3], ["0", "9e307", "8.99e307"]);
/// ```
pub fn simpler(r: &BigRational) -> Vec<Number> {
    let hundredths = r * BigInt::from(100);
    if hundredths.is_integer() && r.abs() < BigRational::from_integer(1_000_000.into()) {
        return vec![];
    }
    let mut out: Vec<Number> = vec![Number::zero()];
    for places in 0..=6 {
        let scaled = r * BigInt::from(10).pow(places);
        let (below, above) = (scaled.floor().to_integer(), scaled.ceil().to_integer());
        for cut in [Number::round_ratio(&scaled), below, above] {
            out.push(Number::new(cut, -i64::from(places)));
        }
    }
    if !r.is_zero() {
        out.extend((1..=3).map(|digits| Number::rounded(r, digits)));
    }
    let mut kept: Vec<Number> = Vec::new();
    for n in out {
        if n.to_rational() != *r && !kept.contains(&n) {
            kept.push(n);
        }
    }
    kept.sort_by_key(|n| n.coefficient().magnitude().to_string().len());
    kept
}

/// A number shown in a message: whole when it has few digits, and
/// otherwise cut in the middle, with the count of its digits, since no
/// one reads hundreds of them.
///
/// ```
/// use lask_check::prover::smt::brief_number;
/// assert_eq!(brief_number("1.5"), "1.5");
/// let long = format!("1.{}25", "0".repeat(300));
/// assert_eq!(brief_number(&long), "1.0000000000…000025 (303 digits)");
/// ```
pub fn brief_number(shown: &str) -> String {
    let digits = shown.bytes().filter(u8::is_ascii_digit).count();
    if digits <= 40 {
        return shown.into();
    }
    let (start, end) = (&shown[..12], &shown[shown.len() - 6..]);
    format!("{start}…{end} ({digits} digits)")
}

/// A number as a message shows it: as the program writes it, and with an
/// exponent when it is very large or very small.
///
/// ```
/// use lask_check::prover::smt::shown_number;
/// let shown = |n: &str| shown_number(&n.parse().unwrap());
/// assert_eq!(shown("1.5"), "1.5");
/// assert_eq!(shown("5e-324"), "5e-324");
/// assert_eq!(shown("-125e30"), "-1.25e32");
/// ```
pub fn shown_number(n: &Number) -> String {
    let size = n.abs();
    if n.is_zero() || (size >= Number::new(1, -6) && size < Number::new(1, 21)) {
        return n.to_string();
    }
    let digits = size.coefficient().to_string();
    let exponent = n.exponent() + digits.len() as i64 - 1;
    let sign = if n.is_negative() { "-" } else { "" };
    let (first, rest) = digits.split_at(1);
    let point = if rest.is_empty() { "" } else { "." };
    format!("{sign}{first}{point}{rest}e{exponent}")
}
