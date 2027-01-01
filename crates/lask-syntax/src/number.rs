//! `Number` (spec 4.1): an exact decimal, whose magnitude is within the
//! range of a finite IEEE 754 double.

use std::cmp::Ordering;
use std::fmt;
use std::ops::{Add, Mul, Neg, Sub};
use std::str::FromStr;

use num_bigint::{BigInt, Sign};
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{One, Signed, ToPrimitive, Zero};

/// `coefficient * 10^exponent`. The coefficient has no trailing zero,
/// so that equal numbers have equal parts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Number {
    coefficient: BigInt,
    exponent: i64,
}

/// The significant digits of a result whose decimal does not end.
pub const SIGNIFICANT_DIGITS: i64 = 34;

impl Number {
    pub fn new(coefficient: impl Into<BigInt>, exponent: i64) -> Number {
        let mut coefficient = coefficient.into();
        let mut exponent = exponent;
        if coefficient.is_zero() {
            return Number {
                coefficient,
                exponent: 0,
            };
        }
        // Zeros are stripped in large steps first: a power such as
        // 10^300 would otherwise be divided 300 times.
        for step in [64u32, 8, 1] {
            let d = BigInt::from(10).pow(step);
            loop {
                let (q, r) = coefficient.div_rem(&d);
                if !r.is_zero() {
                    break;
                }
                coefficient = q;
                exponent += i64::from(step);
            }
        }
        Number {
            coefficient,
            exponent,
        }
    }

    pub fn zero() -> Number {
        Number::new(0, 0)
    }

    pub fn is_zero(&self) -> bool {
        self.coefficient.is_zero()
    }

    pub fn is_integer(&self) -> bool {
        self.exponent >= 0
    }

    pub fn is_negative(&self) -> bool {
        self.coefficient.is_negative()
    }

    pub fn is_positive(&self) -> bool {
        self.coefficient.is_positive()
    }

    pub fn coefficient(&self) -> &BigInt {
        &self.coefficient
    }

    pub fn exponent(&self) -> i64 {
        self.exponent
    }

    pub fn abs(&self) -> Number {
        Number {
            coefficient: self.coefficient.abs(),
            exponent: self.exponent,
        }
    }

    /// The whole number this is, when it is one.
    pub fn to_bigint(&self) -> Option<BigInt> {
        self.is_integer()
            .then(|| &self.coefficient * pow10(self.exponent))
    }

    pub fn to_i64(&self) -> Option<i64> {
        // Past the range of i64 before the power of ten is computed.
        (self.exponent < 20)
            .then(|| self.to_bigint())
            .flatten()?
            .to_i64()
    }

    pub fn to_usize(&self) -> Option<usize> {
        self.to_i64().and_then(|n| usize::try_from(n).ok())
    }

    pub fn to_rational(&self) -> BigRational {
        if self.exponent >= 0 {
            BigRational::from_integer(&self.coefficient * pow10(self.exponent))
        } else {
            BigRational::new(self.coefficient.clone(), pow10(-self.exponent))
        }
    }

    pub fn to_f64(&self) -> f64 {
        format!("{}e{}", self.coefficient, self.exponent)
            .parse()
            .unwrap_or(f64::NAN)
    }

    /// The number as its shortest decimal; `None` for an infinity or NaN.
    pub fn from_f64(x: f64) -> Option<Number> {
        x.is_finite()
            .then(|| format!("{x:e}").parse().ok())
            .flatten()
    }

    fn digits(&self) -> String {
        self.coefficient.magnitude().to_string()
    }

    /// The number when it is in the range of `Number`: `None` above it,
    /// and zero when it is too small to tell from zero.
    ///
    /// ```
    /// use lask_syntax::number::Number;
    /// let n = |s: &str| s.parse::<Number>().unwrap();
    /// assert_eq!(n("1e1000000000").fit(), None);
    /// assert_eq!(n("1e308").fit(), Some(n("1e308")));
    /// assert_eq!(n("1e309").fit(), None);
    /// assert_eq!(n("-1e309").fit(), None);
    /// assert_eq!(n("1e-400").fit(), Some(n("0")));
    /// assert_eq!(n("0.5").fit(), Some(n("0.5")));
    /// ```
    pub fn fit(self) -> Option<Number> {
        let magnitude = self.abs();
        if magnitude > Number::new(17976931348623157i64, 292) {
            None
        } else if !self.is_zero() && magnitude < Number::new(5, -324) {
            Some(Number::zero())
        } else {
            Some(self)
        }
    }

    /// Every digit, with no exponent: `42`, `0.5`.
    pub fn fixed(&self) -> String {
        let sign = if self.is_negative() { "-" } else { "" };
        let digits = self.digits();
        if self.exponent >= 0 {
            return format!("{sign}{digits}{}", "0".repeat(self.exponent as usize));
        }
        let places = -self.exponent as usize;
        if digits.len() > places {
            let (whole, fraction) = digits.split_at(digits.len() - places);
            format!("{sign}{whole}.{fraction}")
        } else {
            format!("{sign}0.{}{digits}", "0".repeat(places - digits.len()))
        }
    }

    /// With an exponent when it is large or small, and always a point:
    /// `2.5`, `4.0`, `1.0e150`.
    ///
    /// ```
    /// use lask_syntax::number::Number;
    /// assert_eq!(Number::new(1, 1000000000).generic(), "1.0e1000000000");
    /// assert_eq!(Number::new(4, 0).generic(), "4.0");
    /// assert_eq!(Number::new(1, -2).generic(), "1.0e-2");
    /// assert_eq!(Number::new(1, -1).generic(), "0.1");
    /// ```
    pub fn generic(&self) -> String {
        if self.is_zero() {
            return "0.0".into();
        }
        let digits = self.digits();
        let point = digits.len() as i64 + self.exponent;
        if (0..=7).contains(&point) {
            let fixed = self.fixed();
            return if self.is_integer() {
                fixed + ".0"
            } else {
                fixed
            };
        }
        let sign = if self.is_negative() { "-" } else { "" };
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        format!("{sign}{first}.{rest}e{}", point - 1)
    }

    /// The quotient: exact when its decimal ends, and otherwise rounded
    /// to 34 significant digits, half to even. The divisor is not zero.
    ///
    /// ```
    /// use lask_syntax::number::Number;
    /// let q = |a: &str, b: &str| {
    ///     a.parse::<Number>().unwrap().quotient(&b.parse().unwrap()).fixed()
    /// };
    /// assert_eq!(q("10", "4"), "2.5");
    /// assert_eq!(q("100000000000000000001", "1"), "100000000000000000001");
    /// assert_eq!(q("10", "3"), "3.333333333333333333333333333333333");
    /// assert_eq!(q("2", "3"), "0.6666666666666666666666666666666667");
    /// ```
    pub fn quotient(&self, divisor: &Number) -> Number {
        decimal(self.to_rational() / divisor.to_rational())
    }

    /// The square root of a number not below 0: exact when it is a
    /// decimal that ends, and otherwise rounded.
    ///
    /// ```
    /// use lask_syntax::number::Number;
    /// let root = |a: &str| a.parse::<Number>().unwrap().square_root().generic();
    /// assert_eq!(root("16"), "4.0");
    /// assert_eq!(root("0.0625"), "0.25");
    /// assert_eq!(root("2"), "1.414213562373095048801688724209698");
    /// assert_eq!(root("1e300"), "1.0e150");
    /// ```
    pub fn square_root(&self) -> Number {
        if self.is_zero() {
            return Number::zero();
        }
        let r = self.to_rational();
        let exact = |n: &BigInt| {
            let s = n.sqrt();
            (&s * &s == *n).then_some(s)
        };
        if let (Some(n), Some(d)) = (exact(r.numer()), exact(r.denom()))
            && let Some(s) = ending(&BigRational::new(n, d))
        {
            return s;
        }
        // The root lies in [10^e, 10^(e + 1)), and is wanted to the
        // digit of 10^shift. It is not a decimal that ends, so it is
        // never halfway, and the floor of twice it decides.
        let e = Integer::div_floor(&leading(&r), &2);
        let shift = e - SIGNIFICANT_DIGITS + 1;
        let scaled = r * ten_to(-2 * shift) * BigInt::from(4);
        let root = (scaled.floor().to_integer().sqrt() + 1) / 2;
        Number::new(root, shift)
    }

    /// This raised to an exponent, or why it is not a real number. Exact
    /// of a whole exponent, unless its digits would run to many
    /// thousands, and otherwise rounded. A result far beyond the range
    /// of `Number` is given as some number beyond it.
    ///
    /// ```
    /// use lask_syntax::number::Number;
    /// let p = |a: &str, b: &str| {
    ///     a.parse::<Number>().unwrap().power(&b.parse().unwrap()).map(|n| n.generic())
    /// };
    /// assert_eq!(p("2", "10").unwrap(), "1024.0");
    /// assert_eq!(p("2", "-1").unwrap(), "0.5");
    /// assert_eq!(p("1.1", "30").unwrap(), "17.449402268886407318558803753801");
    /// assert_eq!(p("4", "0.5").unwrap(), "2.0");
    /// assert_eq!(p("2", "0.5").unwrap(), "1.414213562373095048801688724209698");
    /// assert_eq!(p("10", "0.3").unwrap(), "1.995262314968879601352455396739536");
    /// assert_eq!(p("-8", "0.5").unwrap_err(), "pow is not a real number for these arguments");
    /// ```
    pub fn power(&self, exponent: &Number) -> Result<Number, &'static str> {
        let (a, b) = (self, exponent);
        let one = Number::new(1, 0);
        if b.is_zero() {
            return Ok(one);
        }
        if a.is_zero() {
            return if b.is_positive() {
                Ok(Number::zero())
            } else {
                Err("pow of 0 to a negative exponent is not a real number")
            };
        }
        if *a == one {
            return Ok(one);
        }
        if let Some(n) = b.to_bigint() {
            return Ok(a.whole_power(&n));
        }
        if a.is_negative() {
            return Err("pow is not a real number for these arguments");
        }
        if *b == Number::new(5, -1) {
            return Ok(a.square_root());
        }
        Ok(transcendental(&a.to_rational(), &b.to_rational()))
    }

    fn whole_power(&self, n: &BigInt) -> Number {
        // |a^n| lies in [10^(l n), 10^((l + 1) n)) for n > 0, and the
        // other way round for n < 0.
        let l = BigInt::from(self.digits().len() as i64 + self.exponent - 1);
        let (mut low, mut high) = (&l * n, (&l + 1) * n);
        if n.is_negative() {
            std::mem::swap(&mut low, &mut high);
        }
        if low > BigInt::from(400) {
            let beyond = Number::new(1, 1000);
            return if self.is_negative() && n.is_odd() {
                -beyond
            } else {
                beyond
            };
        }
        if high < BigInt::from(-400) {
            return Number::zero();
        }
        if BigInt::from(self.digits().len()) * n.abs() > BigInt::from(20000) {
            let sized = transcendental(
                &self.abs().to_rational(),
                &BigRational::from_integer(n.clone()),
            );
            return if self.is_negative() && n.is_odd() {
                -sized
            } else {
                sized
            };
        }
        let times = n.abs().to_u32().expect("bounded by the digits above");
        let power = Number::new(
            self.coefficient.pow(times),
            self.exponent * i64::from(times),
        );
        if n.is_negative() {
            Number::new(1, 0).quotient(&power)
        } else {
            power
        }
    }

    /// `mod(a, b)` of a divisor that is not zero (spec 15.2): this less
    /// `b * floor(a / b)`, exactly.
    pub fn remainder(&self, divisor: &Number) -> Number {
        let quotient = self.to_rational() / divisor.to_rational();
        self - &(divisor * &Number::from(quotient.floor().to_integer()))
    }

    /// A rational as the decimal it is, when that ends.
    pub fn exactly(r: &BigRational) -> Option<Number> {
        ending(r)
    }

    /// The whole number nearest to a rational, a half to the even one.
    pub fn round_ratio(r: &BigRational) -> BigInt {
        half_even(r)
    }

    /// A rational rounded to so many significant digits, half to even.
    pub fn rounded(r: &BigRational, digits: i64) -> Number {
        if r.is_zero() {
            return Number::zero();
        }
        let shift = leading(&r.abs()) - digits + 1;
        Number::new(half_even(&(r * ten_to(-shift))), shift)
    }

    /// The nearest whole number, a half to the even one.
    ///
    /// ```
    /// use lask_syntax::number::Number;
    /// let r = |a: &str| a.parse::<Number>().unwrap().round_half_even().to_string();
    /// assert_eq!(r("2.5"), "2");
    /// assert_eq!(r("3.5"), "4");
    /// assert_eq!(r("2.5000000000000001"), "3");
    /// assert_eq!(r("-2.5"), "-2");
    /// ```
    pub fn round_half_even(&self) -> BigInt {
        half_even(&self.to_rational())
    }

    pub fn floor(&self) -> BigInt {
        self.to_rational().floor().to_integer()
    }

    pub fn ceiling(&self) -> BigInt {
        self.to_rational().ceil().to_integer()
    }

    pub fn truncate(&self) -> BigInt {
        self.to_rational().trunc().to_integer()
    }
}

/// `a^b` of a positive `a`, as `exp(b ln a)`, worked in fixed point to
/// enough digits that the rounding is of the true value.
fn transcendental(a: &BigRational, b: &BigRational) -> Number {
    let b_approx = ratio_to_f64(b);
    // An estimate of b ln a, for the range and for the digits needed.
    let y = b_approx * approx_ln(a);
    if y > 800.0 {
        return Number::new(1, 1000);
    }
    if y < -800.0 {
        return Number::zero();
    }
    let digits = |n: f64| format!("{:.0}", n.abs().trunc()).len() as i64;
    let p = SIGNIFICANT_DIGITS + 30 + digits(b_approx) + digits(leading(a) as f64);
    let scale = pow10(p);
    let y_fixed = half_even(&(b * ln_fixed(p, a)));
    significant(&(exp_fixed(p, &y_fixed) / scale))
}

fn ratio_to_f64(r: &BigRational) -> f64 {
    r.to_f64().unwrap_or(if r.is_negative() {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    })
}

fn approx_ln(x: &BigRational) -> f64 {
    let k = log2_floor(x);
    k as f64 * std::f64::consts::LN_2 + ratio_to_f64(&(x / two_to(k))).ln()
}

/// `ln x` scaled by 10^p: `x = m 2^k` with `m` in [1, 2), and
/// `ln m = 2 atanh((m - 1)/(m + 1))`.
fn ln_fixed(p: i64, x: &BigRational) -> BigInt {
    let scale = pow10(p);
    let atanh2 = |z: &BigRational| -> BigInt {
        // z + z^3/3 + z^5/5 ...
        let z2 = half_even(&(z * z * &scale));
        let mut term = half_even(&(z * &scale));
        let (mut j, mut sum) = (BigInt::one(), BigInt::zero());
        while !term.is_zero() {
            sum += term.div_floor(&j);
            term = (&term * &z2).div_floor(&scale);
            j += 2;
        }
        sum * 2
    };
    let k = log2_floor(x);
    let m = x / two_to(k);
    let one = BigRational::one();
    let ln2 = atanh2(&BigRational::new(1.into(), 3.into()));
    BigInt::from(k) * ln2 + atanh2(&((&m - &one) / (&m + &one)))
}

/// `exp y` for `y` scaled by 10^p, scaled by 10^p: `y = n ln 2 + t`, the
/// exponential of `t` by its series and the power of two exactly.
fn exp_fixed(p: i64, y: &BigInt) -> BigRational {
    let scale = pow10(p);
    let ln2 = ln_fixed(p, &BigRational::from_integer(2.into()));
    let n: BigInt = y * 2 + &ln2;
    let n = n.div_floor(&(&ln2 * 2));
    let t = y - &n * &ln2;
    let (mut k, mut term, mut sum) = (BigInt::one(), scale.clone(), scale.clone());
    loop {
        term = &term * &t / (&scale * &k);
        if term.is_zero() {
            break;
        }
        sum += &term;
        k += 1;
    }
    BigRational::from_integer(sum) * two_to(n.to_i64().expect("an exponent in range"))
}

fn half_even(r: &BigRational) -> BigInt {
    let (n, d) = (r.numer(), r.denom());
    let (q, rest) = n.div_mod_floor(d);
    let twice: BigInt = rest * 2;
    match twice.cmp(d) {
        Ordering::Less => q,
        Ordering::Greater => q + 1,
        Ordering::Equal => {
            if q.is_even() {
                q
            } else {
                q + 1
            }
        }
    }
}

/// A rational as a decimal: itself when its decimal ends, and otherwise
/// rounded.
fn decimal(r: BigRational) -> Number {
    ending(&r).unwrap_or_else(|| significant(&r))
}

/// A rational as the decimal it is, when its reduced denominator has no
/// prime factor but 2 and 5.
fn ending(r: &BigRational) -> Option<Number> {
    let mut rest = r.denom().clone();
    let mut factor = |q: u32| {
        let mut count = 0;
        while rest.is_multiple_of(&BigInt::from(q)) {
            rest /= q;
            count += 1;
        }
        count
    };
    let k: i64 = factor(2).max(factor(5));
    rest.is_one()
        .then(|| Number::new(r.numer() * (pow10(k) / r.denom()), -k))
}

fn significant(r: &BigRational) -> Number {
    Number::rounded(r, SIGNIFICANT_DIGITS)
}

/// The exponent of the leading digit of a positive rational.
fn leading(x: &BigRational) -> i64 {
    let digits = |n: &BigInt| n.to_string().len() as i64;
    settle(x, digits(x.numer()) - digits(x.denom()), ten_to)
}

/// The exponent of the leading binary digit of a positive rational.
fn log2_floor(x: &BigRational) -> i64 {
    settle(x, x.numer().bits() as i64 - x.denom().bits() as i64, two_to)
}

fn settle(x: &BigRational, estimate: i64, power: impl Fn(i64) -> BigRational) -> i64 {
    let mut e = estimate;
    while power(e) > *x {
        e -= 1;
    }
    while power(e + 1) <= *x {
        e += 1;
    }
    e
}

fn pow10(n: i64) -> BigInt {
    BigInt::from(10).pow(u32::try_from(n).expect("a power of ten in range"))
}

fn ten_to(n: i64) -> BigRational {
    power_of(10, n)
}

fn two_to(n: i64) -> BigRational {
    power_of(2, n)
}

fn power_of(base: u32, n: i64) -> BigRational {
    let p = BigInt::from(base).pow(u32::try_from(n.unsigned_abs()).expect("a power in range"));
    if n >= 0 {
        BigRational::from_integer(p)
    } else {
        BigRational::new(BigInt::one(), p)
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Number) -> Ordering {
        let sign = |n: &Number| match n.coefficient.sign() {
            Sign::Minus => -1,
            Sign::NoSign => 0,
            Sign::Plus => 1,
        };
        let by_sign = sign(self).cmp(&sign(other));
        if by_sign != Ordering::Equal || self.is_zero() {
            return by_sign;
        }
        // The size first, so that 1e1000000000 is never written out.
        let size = |n: &Number| n.digits().len() as i64 + n.exponent;
        let by_size = size(self).cmp(&size(other));
        if by_size != Ordering::Equal {
            return if self.is_negative() {
                by_size.reverse()
            } else {
                by_size
            };
        }
        let (a, b, _) = levelled(self, other);
        a.cmp(&b)
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Number) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The coefficients of both numbers at the lower of their exponents.
fn levelled(a: &Number, b: &Number) -> (BigInt, BigInt, i64) {
    let low = a.exponent.min(b.exponent);
    let level = |n: &Number| &n.coefficient * pow10(n.exponent - low);
    (level(a), level(b), low)
}

impl Add for &Number {
    type Output = Number;
    fn add(self, other: &Number) -> Number {
        let (a, b, exponent) = levelled(self, other);
        Number::new(a + b, exponent)
    }
}

impl Sub for &Number {
    type Output = Number;
    fn sub(self, other: &Number) -> Number {
        self + &-other.clone()
    }
}

impl Mul for &Number {
    type Output = Number;
    fn mul(self, other: &Number) -> Number {
        Number::new(
            &self.coefficient * &other.coefficient,
            self.exponent + other.exponent,
        )
    }
}

impl Neg for Number {
    type Output = Number;
    fn neg(self) -> Number {
        Number {
            coefficient: -self.coefficient,
            exponent: self.exponent,
        }
    }
}

impl From<BigInt> for Number {
    fn from(n: BigInt) -> Number {
        Number::new(n, 0)
    }
}

impl From<i64> for Number {
    fn from(n: i64) -> Number {
        Number::new(n, 0)
    }
}

impl From<usize> for Number {
    fn from(n: usize) -> Number {
        Number::new(n, 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotANumber;

/// A decimal with an optional sign, fraction and exponent, as in JSON.
impl FromStr for Number {
    type Err = NotANumber;

    fn from_str(s: &str) -> Result<Number, NotANumber> {
        let (sign, body) = match s.as_bytes().first() {
            Some(b'-') => (-1, &s[1..]),
            Some(b'+') => (1, &s[1..]),
            _ => (1, s),
        };
        let (mantissa, exponent) = match body.find(['e', 'E']) {
            Some(i) => (
                &body[..i],
                body[i + 1..].parse::<i64>().map_err(|_| NotANumber)?,
            ),
            None => (body, 0),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, "0"));
        let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || !digits(fraction) {
            return Err(NotANumber);
        }
        let coefficient: BigInt = format!("{whole}{fraction}")
            .parse()
            .map_err(|_| NotANumber)?;
        Ok(Number::new(
            coefficient * sign,
            exponent.saturating_sub(fraction.len() as i64),
        ))
    }
}

/// Without an exponent, as a literal is written.
impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.fixed())
    }
}
