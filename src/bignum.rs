//! Arbitrary-precision numeric backend (`malachite` isolation seam — `SPEC.md` §4.1 & §4.4).
//!
//! All direct `malachite` (`Natural`, `Integer`, `Rational`, `Float`, `ComparableFloat`) types and
//! trait calls live strictly inside this module so the rest of `cardinal-core` operates over
//! compact 16-byte `Copy` `Value` handles and opaque wrappers (`BigIntVal`, `BigRatVal`, `BigFloatVal`).
//! This preserves a zero-churn upgrade path to Stage 6+ Model C certified ball arithmetic (`[mid ± rad]`).

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use malachite::base::num::arithmetic::traits::{
    Abs, CheckedRoot, Gcd, Parity, Pow, UnsignedAbs,
};
use malachite::base::num::basic::traits::{Infinity, NaN, NegativeInfinity, One, Zero};
use malachite::base::num::conversion::string::options::ToSciOptions;
use malachite::base::num::conversion::traits::{Digits, RoundingFrom, ToSci};
use malachite::base::num::logic::traits::SignificantBits;
use malachite::base::rounding_modes::RoundingMode;
use malachite::float::ComparableFloat;
use malachite::{Float, Integer, Natural, Rational};

use crate::EvalError;

/// Default working precision in bits for `bf(x)` and `eval_bf(expr)` when neither `bits:` nor `digits:` is given.
pub const DEFAULT_BF_BITS: u64 = 256;

/// Minimum allowed `BigFloat` precision in bits (`SPEC.md` §4.4).
pub const MIN_BF_BITS: u64 = 2;

/// Safety cap on `BigFloat` precision in bits (~301,029 decimal digits) to prevent accidental OOM.
pub const MAX_BF_BITS: u64 = 1_000_000;

/// Internal guard bits added when converting exact operands or evaluating exact `eval_bf` subtrees.
pub const EVAL_BF_GUARD_BITS: u64 = 32;

/// Maximum output bit size (~1.25 MB) allowed for exact integer/rational exponentiation `a^n`
/// before returning `EvalError::IntegerOverflow`.
const MAX_EXACT_POW_BITS: u64 = 10_000_000;

/// Threshold on `|decimal_exponent|` below which decimal float strings convert via exact `Rational`
/// for guaranteed 0.5-ulp MPFR rounding.
const EXACT_SCI_EXP_LIMIT: u64 = 100_000;

// ============================================================================
// 1. Opaque Arbitrary-Precision Wrapper Types
// ============================================================================

/// Arbitrary-precision signed integer (`malachite::Integer`).
/// Note: when interned in `DagArena`, values fitting `i64` always demote to `Value::Int(i64)`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BigIntVal(pub(crate) Integer);

/// Canonical reduced arbitrary-precision rational `num / den` (`den > 0`, `gcd(|num|, den) == 1`).
/// Note: when interned in `DagArena`, values with `den == 1` always demote to `Int` or `BigInt`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BigRatVal(pub(crate) Rational);

/// Canonical arbitrary-precision floating-point value with explicit bit precision `prec >= 2` (Model A).
/// - `-0.0` is canonicalized to `+0.0` while preserving `prec`.
/// - `NaN` is canonicalized to `Float::NAN` while preserving `prec`.
/// - Uses `ComparableFloat` so `Eq` and `Hash` are structural (distinguishing precision and NaN).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct BigFloatVal {
    pub(crate) val: ComparableFloat,
    pub(crate) prec: u64,
}

impl BigIntVal {
    #[inline]
    pub fn from_i64(n: i64) -> Self {
        Self(Integer::from(n))
    }

    #[inline]
    pub fn from_i128(n: i128) -> Self {
        Self(Integer::from(n))
    }

    #[inline]
    pub fn from_u128(n: u128) -> Self {
        Self(Integer::from(n))
    }

    pub fn parse_decimal(clean: &str) -> Option<Self> {
        Integer::from_str(clean).ok().map(Self)
    }

    #[inline]
    pub fn try_to_i64(&self) -> Option<i64> {
        i64::try_from(&self.0).ok()
    }

    #[inline]
    pub fn try_to_usize(&self) -> Option<usize> {
        usize::try_from(&self.0).ok()
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.0 == 0u32
    }

    #[inline]
    pub fn is_positive(&self) -> bool {
        self.0 > 0u32
    }

    #[inline]
    pub fn is_negative(&self) -> bool {
        self.0 < 0u32
    }

    #[inline]
    pub fn is_odd(&self) -> bool {
        self.0.odd()
    }

    #[inline]
    pub fn neg(&self) -> Self {
        Self(-&self.0)
    }

    #[inline]
    pub fn abs(&self) -> Self {
        Self((&self.0).abs())
    }

    #[inline]
    pub fn to_f64(&self) -> f64 {
        f64::rounding_from(&self.0, RoundingMode::Nearest).0
    }
}

impl fmt::Display for BigIntVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl BigRatVal {
    pub fn from_i64_pair(num: i64, den: i64) -> Result<Self, EvalError> {
        if den == 0 {
            return Err(EvalError::DivisionByZero);
        }
        Ok(Self(Rational::from_signeds(num, den)))
    }

    pub fn from_i128_pair(num: i128, den: i128) -> Result<Self, EvalError> {
        if den == 0 {
            return Err(EvalError::DivisionByZero);
        }
        Ok(Self(Rational::from_signeds(num, den)))
    }

    pub fn from_bigint_pair(num: &BigIntVal, den: &BigIntVal) -> Result<Self, EvalError> {
        if den.is_zero() {
            return Err(EvalError::DivisionByZero);
        }
        Ok(Self(Rational::from_integers_ref(&num.0, &den.0)))
    }

    #[inline]
    pub fn is_integer(&self) -> bool {
        self.0.denominator_ref() == &Natural::ONE
    }

    #[inline]
    pub fn numerator_bigint(&self) -> BigIntVal {
        let mag = Integer::from(self.0.numerator_ref());
        if self.0 < 0u32 {
            BigIntVal(-mag)
        } else {
            BigIntVal(mag)
        }
    }

    #[inline]
    pub fn denominator_bigint(&self) -> BigIntVal {
        BigIntVal(Integer::from(self.0.denominator_ref()))
    }

    /// Formats this rational in canonical `FullForm` (`Rational(num, den)`).
    pub fn format_full_form(&self) -> String {
        format!(
            "Rational({}, {})",
            self.numerator_bigint(),
            self.denominator_bigint()
        )
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.0 == 0u32
    }

    #[inline]
    pub fn is_positive(&self) -> bool {
        self.0 > 0u32
    }

    #[inline]
    pub fn is_negative(&self) -> bool {
        self.0 < 0u32
    }

    #[inline]
    pub fn neg(&self) -> Self {
        Self(-&self.0)
    }

    #[inline]
    pub fn abs(&self) -> Self {
        Self((&self.0).abs())
    }

    #[inline]
    pub fn to_f64(&self) -> f64 {
        f64::rounding_from(&self.0, RoundingMode::Nearest).0
    }
}

impl fmt::Display for BigRatVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl BigFloatVal {
    /// Canonical constructor normalizing `-0.0 -> +0.0` and `NaN` while preserving `prec`.
    pub fn new(mut raw: Float, prec: u64) -> Self {
        let prec = prec.max(MIN_BF_BITS);
        if raw.is_nan() {
            raw = Float::NAN;
        } else if raw == 0u32 {
            raw = Float::ZERO;
        } else if raw.is_finite() && raw.get_prec() != Some(prec) {
            raw.set_prec(prec);
        }
        Self {
            val: ComparableFloat(raw),
            prec,
        }
    }

    #[inline]
    pub fn prec(&self) -> u64 {
        self.prec
    }

    #[inline]
    pub fn inner(&self) -> &Float {
        &self.val.0
    }

    #[inline]
    pub fn is_nan(&self) -> bool {
        self.val.0.is_nan()
    }

    #[inline]
    pub fn is_infinite(&self) -> bool {
        self.val.0.is_infinite()
    }

    #[inline]
    pub fn is_finite(&self) -> bool {
        self.val.0.is_finite()
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.val.0 == 0u32
    }

    #[inline]
    pub fn is_positive(&self) -> bool {
        !self.is_nan() && self.val.0 > 0u32
    }

    #[inline]
    pub fn is_negative(&self) -> bool {
        !self.is_nan() && self.val.0 < 0u32
    }

    #[inline]
    pub fn abs_lt_f64(&self, tol: f64) -> bool {
        if !self.is_finite() || tol <= 0.0 {
            return false;
        }
        if self.is_zero() {
            return true;
        }
        let abs_val = (&self.val.0).abs();
        abs_val.partial_cmp(&tol) == Some(Ordering::Less)
    }

    #[inline]
    pub fn to_f64(&self) -> f64 {
        if self.is_nan() {
            return f64::NAN;
        }
        f64::rounding_from(&self.val.0, RoundingMode::Nearest).0
    }

    /// Converts a 53-bit `BigFloatVal` back to `f64` iff doing so preserves all 53 significand bits
    /// (zero, infinity, or normal IEEE-754 binary64 without overflow or subnormal underflow).
    pub fn try_demote_f64_normal(&self) -> Option<f64> {
        if self.prec != 53 || self.is_nan() {
            return None;
        }
        if self.is_zero() {
            return Some(0.0);
        }
        if self.is_infinite() {
            return Some(if self.val.0 > 0u32 {
                f64::INFINITY
            } else {
                f64::NEG_INFINITY
            });
        }
        let f = self.to_f64();
        if f.is_normal() {
            Some(f)
        } else {
            None
        }
    }

    pub fn from_i64(n: i64, prec: u64) -> Self {
        let (f, _) = Float::from_signed_prec(n, prec.max(MIN_BF_BITS));
        Self::new(f, prec)
    }

    pub fn from_bigint(n: &BigIntVal, prec: u64) -> Self {
        let (f, _) = Float::from_integer_prec(n.0.clone(), prec.max(MIN_BF_BITS));
        Self::new(f, prec)
    }

    pub fn from_rat(r: &BigRatVal, prec: u64) -> Self {
        let (f, _) = Float::from_rational_prec(r.0.clone(), prec.max(MIN_BF_BITS));
        Self::new(f, prec)
    }

    pub fn from_f64(v: f64, prec: u64) -> Self {
        let prec = prec.max(MIN_BF_BITS);
        if v.is_nan() {
            return Self::new(Float::NAN, prec);
        }
        if v == 0.0 {
            return Self::new(Float::ZERO, prec);
        }
        if v == f64::INFINITY {
            return Self::new(Float::INFINITY, prec);
        }
        if v == f64::NEG_INFINITY {
            return Self::new(Float::NEGATIVE_INFINITY, prec);
        }
        let (f, _) = Float::from_primitive_float_prec(v, prec);
        Self::new(f, prec)
    }

    pub fn pi(prec: u64) -> Self {
        let prec = prec.max(MIN_BF_BITS);
        let (f, _) = Float::pi_prec(prec);
        Self::new(f, prec)
    }

    #[inline]
    pub fn negate(&self) -> Self {
        if self.is_zero() || self.is_nan() {
            return self.clone();
        }
        Self::new(-&self.val.0, self.prec)
    }

    /// Rounds `self` down to `target_prec` bits using MPFR Nearest-Even rounding if `self.prec > target_prec`.
    pub fn round_to_prec(&self, target_prec: u64) -> Self {
        let p = target_prec.max(MIN_BF_BITS);
        if self.prec <= p {
            return self.clone();
        }
        if self.is_nan() || self.is_infinite() || self.is_zero() {
            return Self::new(self.val.0.clone(), p);
        }
        let (rounded, _) = self.val.0.clone().add_prec(Float::ZERO, p);
        Self::new(rounded, p)
    }

    /// Formats this `BigFloat` in lossless parseable `InputForm`:
    /// emits a bare high-precision decimal literal iff parsing that literal reproduces the exact
    /// same bit-precision and mantissa; otherwise emits `BigFloat("<decimal>", bits: p)`.
    pub fn format_input_form(&self) -> String {
        if !self.is_finite() {
            return self.format_full_form();
        }
        let disp = self.to_string();
        if let Some(sig) = count_significant_decimal_digits(&disp) {
            if sig > 17 {
                if let Ok(bits) = digits_to_bits(sig as u64) {
                    if bits == self.prec {
                        if let Ok(reparsed) = parse_decimal_bigfloat(&disp, bits) {
                            if reparsed == *self {
                                return disp;
                            }
                        }
                    }
                }
            }
        }
        self.format_full_form()
    }

    /// Formats this `BigFloat` in bit-exact `FullForm` (`BigFloat("<decimal>", bits: p)`).
    pub fn format_full_form(&self) -> String {
        let p = self.prec;
        if self.is_nan() {
            return format!("BigFloat(\"NaN\", bits: {p})");
        }
        if self.is_infinite() {
            let s = if self.val.0 > 0u32 { "inf" } else { "-inf" };
            return format!("BigFloat(\"{s}\", bits: {p})");
        }
        if self.is_zero() {
            return format!("BigFloat(\"0.0\", bits: {p})");
        }
        // `floor(p * log10(2)) + 3` decimal digits guarantees bit-exact MPFR Nearest-Even round-trip.
        let digits = bits_to_display_digits(p) + 3;
        let mut opts = ToSciOptions::default();
        opts.set_precision(digits);
        let s = self.val.0.to_sci_with_options(opts).to_string();
        let dec = if s.contains('.') || s.contains('e') || s.contains('E') {
            s
        } else {
            format!("{s}.0")
        };
        format!("BigFloat(\"{dec}\", bits: {p})")
    }
}

impl fmt::Display for BigFloatVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_nan() {
            return write!(f, "NaN");
        }
        if self.is_infinite() {
            return if self.val.0 > 0u32 {
                write!(f, "inf")
            } else {
                write!(f, "-inf")
            };
        }
        if self.is_zero() {
            return write!(f, "0.0");
        }
        let digits = bits_to_display_digits(self.prec);
        let mut opts = ToSciOptions::default();
        opts.set_precision(digits);
        let s = self.val.0.to_sci_with_options(opts).to_string();
        if s.contains('.') || s.contains('e') || s.contains('E') {
            write!(f, "{s}")
        } else {
            write!(f, "{s}.0")
        }
    }
}

// ============================================================================
// 2. Precision Conversion & Decimal Literal Parsing Helpers
// ============================================================================

/// Converts decimal significant `digits` (`>= 1`) to bit precision `ceil(digits * log2(10))`,
/// ensuring `floor(bits * log10(2)) >= digits` (`SPEC.md` §4.4).
pub fn digits_to_bits(digits: u64) -> Result<u64, EvalError> {
    if digits == 0 {
        return Err(EvalError::DomainError(
            "decimal `digits` precision must be >= 1",
        ));
    }
    if digits > 300_000 {
        return Err(EvalError::DomainError(
            "requested precision exceeds maximum supported limit",
        ));
    }
    // Use exact integer arithmetic + verification against 10^digits <= 2^bits:
    let approx = ((digits as f64) * std::f64::consts::LOG2_10).ceil() as u64;
    let mut bits = approx.max(MIN_BF_BITS);
    // Guarantee `floor(bits * log10(2)) >= digits` without floating-point boundary drift:
    while bits_to_display_digits(bits) < digits {
        bits += 1;
    }
    validate_prec_bits(bits)
}

/// Computes `max(1, floor(bits * log10(2)))` significant decimal digits for displaying a `bits`-bit float.
#[inline]
pub fn bits_to_display_digits(bits: u64) -> u64 {
    // Exact integer fixed-point approximation of log10(2) = 0.30102999566398119521373889472449302676818988146210854131...
    // For bits <= 1_000_000, u128 fixed-point with 10^18 scale is 100% exact!
    const SCALE: u128 = 1_000_000_000_000_000_000;
    const LOG10_2_SCALED: u128 = 301_029_995_663_981_195;
    let d = ((bits as u128) * LOG10_2_SCALED / SCALE) as u64;
    d.max(1)
}

pub fn validate_prec_bits(bits: u64) -> Result<u64, EvalError> {
    if bits < MIN_BF_BITS {
        return Err(EvalError::DomainError("`bits` precision must be >= 2"));
    }
    if bits > MAX_BF_BITS {
        return Err(EvalError::DomainError(
            "requested `bits` precision exceeds maximum limit (1,000,000)",
        ));
    }
    Ok(bits)
}

/// Counts significant decimal digits in a clean ASCII decimal float literal (without underscores).
/// Examples:
/// - `"0.5"` -> 1
/// - `"0.0012300"` -> 5 (`"12300"`)
/// - `"3.14159265358979323846"` -> 21
/// - `"0.00000000000000000000"` -> 20 (explicit trailing zeros on zero literal)
pub fn count_significant_decimal_digits(clean: &str) -> Option<usize> {
    let s = clean.trim();
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    let mantissa = match s.find(['e', 'E']) {
        Some(idx) => {
            let exp_part = &s[idx + 1..];
            let exp_digits = exp_part.strip_prefix(['+', '-']).unwrap_or(exp_part);
            if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            &s[..idx]
        }
        None => s,
    };

    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if (i.is_empty() && f.is_empty())
                || !i.bytes().all(|b| b.is_ascii_digit())
                || !f.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            (i, f)
        }
        None => {
            if mantissa.is_empty() || !mantissa.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (mantissa, "")
        }
    };

    let mut combined = String::with_capacity(int_part.len() + frac_part.len());
    combined.push_str(int_part);
    combined.push_str(frac_part);
    let trimmed = combined.trim_start_matches('0');
    if trimmed.is_empty() {
        Some(frac_part.len().max(1))
    } else {
        Some(trimmed.len())
    }
}

/// Parses an ASCII scientific decimal string (`"0.1"`, `"-3.14e-500"`) directly into a `BigFloatVal`
/// at `prec` bits without `f64` truncation (`SPEC.md` §4.4).
pub fn parse_decimal_bigfloat(raw: &str, prec: u64) -> Result<BigFloatVal, EvalError> {
    let prec = validate_prec_bits(prec)?;
    let clean: String = raw.trim().chars().filter(|&c| c != '_').collect();
    let s = clean.as_str();
    match s {
        "NaN" | "nan" => return Ok(BigFloatVal::new(Float::NAN, prec)),
        "inf" | "+inf" | "Infinity" | "+Infinity" => {
            return Ok(BigFloatVal::new(Float::INFINITY, prec))
        }
        "-inf" | "-Infinity" => return Ok(BigFloatVal::new(Float::NEGATIVE_INFINITY, prec)),
        _ => {}
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };

    let (mant_str, exp10): (&str, i64) = match rest.find(['e', 'E']) {
        Some(idx) => {
            let exp_part = &rest[idx + 1..];
            let exp_val = exp_part
                .parse::<i64>()
                .map_err(|_| EvalError::DomainError("invalid exponent in decimal float string"))?;
            (&rest[..idx], exp_val)
        }
        None => (rest, 0),
    };

    let (int_part, frac_part) = match mant_str.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mant_str, ""),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(EvalError::DomainError("invalid decimal float string"));
    }

    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Ok(BigFloatVal::new(Float::ZERO, prec));
    }

    let mant_nat = Natural::from_str(trimmed)
        .map_err(|_| EvalError::DomainError("invalid decimal mantissa"))?;
    let adj_exp = exp10
        .checked_sub(frac_part.len() as i64)
        .ok_or(EvalError::IntegerOverflow)?;

    if adj_exp.unsigned_abs() <= EXACT_SCI_EXP_LIMIT {
        // Exact Rational -> 0.5-ulp MPFR-rounded Float:
        let ten_pow = Natural::from(10u32).pow(adj_exp.unsigned_abs());
        let pos_rat = if adj_exp >= 0 {
            Rational::from_naturals(mant_nat * ten_pow, Natural::ONE)
        } else {
            Rational::from_naturals(mant_nat, ten_pow)
        };
        let signed_rat = if neg { -pos_rat } else { pos_rat };
        let (fl, _) = Float::from_rational_prec(signed_rat, prec);
        Ok(BigFloatVal::new(fl, prec))
    } else {
        // Huge exponent (`|adj_exp| > 100_000`): compute with 64 guard bits in O(log |exp|) time:
        let work_prec = prec + 64;
        let (mant_fl, _) = Float::from_natural_prec(mant_nat, work_prec);
        let (ten_fl, _) = Float::from_unsigned_prec(10u32, work_prec);
        let (exp_fl, _) = Float::from_signed_prec(adj_exp, 64);
        let (scale_fl, _) = ten_fl.pow_prec(exp_fl, work_prec);
        let (mut prod, _) = mant_fl.mul_prec(scale_fl, prec);
        // The mantissa is nonzero and finite, so `0` or `inf` here means the exponent does not fit.
        if prod == 0u32 || !prod.is_finite() {
            return Err(EvalError::DomainError(
                "decimal float exponent is out of range",
            ));
        }
        if neg {
            prod = -prod;
        }
        Ok(BigFloatVal::new(prod, prec))
    }
}

// ============================================================================
// 3. Unified Borrowed Numeric View & Exact / Cross-Tier Comparisons
// ============================================================================

#[derive(Copy, Clone, Debug)]
pub enum NumRef<'a> {
    Int(i64),
    BigInt(&'a BigIntVal),
    Rat(&'a BigRatVal),
    Float(f64),
    BigFloat(&'a BigFloatVal),
}

#[derive(Clone, Debug)]
pub enum ExactOwned {
    Int(i64),
    BigInt(BigIntVal),
    Rat(BigRatVal),
}

impl ExactOwned {
    pub fn from_integer(int: Integer) -> Self {
        if let Ok(i) = i64::try_from(&int) {
            Self::Int(i)
        } else {
            Self::BigInt(BigIntVal(int))
        }
    }

    pub fn from_rational(rat: Rational) -> Self {
        if rat.denominator_ref() == &Natural::ONE {
            let mag = Integer::from(rat.numerator_ref());
            let signed = if rat < 0u32 { -mag } else { mag };
            Self::from_integer(signed)
        } else {
            Self::Rat(BigRatVal(rat))
        }
    }
}

#[derive(Clone, Debug)]
pub enum InexactOwned {
    Float(f64),
    BigFloat(BigFloatVal),
}

fn exact_to_rational(n: NumRef<'_>) -> Rational {
    match n {
        NumRef::Int(i) => Rational::from(i),
        NumRef::BigInt(bi) => Rational::from(&bi.0),
        NumRef::Rat(r) => r.0.clone(),
        _ => unreachable!("expected exact NumRef"),
    }
}

fn exact_to_integer_opt(n: NumRef<'_>) -> Option<Integer> {
    match n {
        NumRef::Int(i) => Some(Integer::from(i)),
        NumRef::BigInt(bi) => Some(bi.0.clone()),
        NumRef::Rat(r) if r.is_integer() => Some(r.numerator_bigint().0),
        _ => None,
    }
}

/// Exact mathematical comparison across all five numeric representations (`None` iff either is `NaN`).
pub fn numeric_cmp(a: NumRef<'_>, b: NumRef<'_>) -> Option<Ordering> {
    match (a, b) {
        (NumRef::Float(fa), _) if fa.is_nan() => None,
        (_, NumRef::Float(fb)) if fb.is_nan() => None,
        (NumRef::BigFloat(bfa), _) if bfa.is_nan() => None,
        (_, NumRef::BigFloat(bfb)) if bfb.is_nan() => None,

        (NumRef::Int(x), NumRef::Int(y)) => Some(x.cmp(&y)),
        (NumRef::Int(x), NumRef::BigInt(y)) => Some(Integer::from(x).cmp(&y.0)),
        (NumRef::BigInt(x), NumRef::Int(y)) => Some(x.0.cmp(&Integer::from(y))),
        (NumRef::BigInt(x), NumRef::BigInt(y)) => Some(x.0.cmp(&y.0)),

        (NumRef::Int(x), NumRef::Rat(y)) => Some(Rational::from(x).cmp(&y.0)),
        (NumRef::Rat(x), NumRef::Int(y)) => Some(x.0.cmp(&Rational::from(y))),
        (NumRef::BigInt(x), NumRef::Rat(y)) => Some(Rational::from(&x.0).cmp(&y.0)),
        (NumRef::Rat(x), NumRef::BigInt(y)) => Some(x.0.cmp(&Rational::from(&y.0))),
        (NumRef::Rat(x), NumRef::Rat(y)) => Some(x.0.cmp(&y.0)),

        (NumRef::Float(x), NumRef::Float(y)) => x.partial_cmp(&y),
        (NumRef::Int(x), NumRef::Float(f)) => Integer::from(x).partial_cmp(&f),
        (NumRef::Float(f), NumRef::Int(y)) => f.partial_cmp(&Integer::from(y)),
        (NumRef::BigInt(x), NumRef::Float(f)) => x.0.partial_cmp(&f),
        (NumRef::Float(f), NumRef::BigInt(y)) => f.partial_cmp(&y.0),
        (NumRef::Rat(x), NumRef::Float(f)) => x.0.partial_cmp(&f),
        (NumRef::Float(f), NumRef::Rat(y)) => f.partial_cmp(&y.0),

        (NumRef::BigFloat(x), NumRef::BigFloat(y)) => x.inner().partial_cmp(y.inner()),
        (NumRef::BigFloat(bf), NumRef::Float(f)) => bf.inner().partial_cmp(&f),
        (NumRef::Float(f), NumRef::BigFloat(bf)) => f.partial_cmp(bf.inner()),
        (NumRef::BigFloat(bf), NumRef::Int(i)) => bf.inner().partial_cmp(&Integer::from(i)),
        (NumRef::Int(i), NumRef::BigFloat(bf)) => Integer::from(i).partial_cmp(bf.inner()),
        (NumRef::BigFloat(bf), NumRef::BigInt(bi)) => bf.inner().partial_cmp(&bi.0),
        (NumRef::BigInt(bi), NumRef::BigFloat(bf)) => bi.0.partial_cmp(bf.inner()),
        (NumRef::BigFloat(bf), NumRef::Rat(r)) => bf.inner().partial_cmp(&r.0),
        (NumRef::Rat(r), NumRef::BigFloat(bf)) => r.0.partial_cmp(bf.inner()),
    }
}

/// Strict total order across all numbers (`SPEC.md` §5.2):
/// 1. Finite/infinite numbers ordered by exact mathematical dyadic value; `NaN`s last.
/// 2. On mathematical value ties: `Exact < Float(f64) < BigFloat(ascending prec)`.
/// 3. On `NaN`s: `Float(NaN) < BigFloat(NaN, ascending prec)`.
pub fn total_cmp_num(a: NumRef<'_>, b: NumRef<'_>) -> Ordering {
    let nan_rank = |n: NumRef<'_>| -> Option<(u8, u64)> {
        match n {
            NumRef::Float(f) if f.is_nan() => Some((1, 53)),
            NumRef::BigFloat(bf) if bf.is_nan() => Some((2, bf.prec)),
            _ => None,
        }
    };
    match (nan_rank(a), nan_rank(b)) {
        (Some(ra), Some(rb)) => return ra.cmp(&rb),
        (Some(_), None) => return Ordering::Greater,
        (None, Some(_)) => return Ordering::Less,
        (None, None) => {}
    }

    let tier_rank = |n: NumRef<'_>| -> (u8, u64) {
        match n {
            NumRef::Int(_) | NumRef::BigInt(_) | NumRef::Rat(_) => (0, 0),
            NumRef::Float(_) => (1, 53),
            NumRef::BigFloat(bf) => (2, bf.prec),
        }
    };

    numeric_cmp(a, b)
        .expect("non-NaN numbers must be mathematically comparable")
        .then_with(|| tier_rank(a).cmp(&tier_rank(b)))
}

// ============================================================================
// 4. Exact Ring/Field Arithmetic & Exact Roots
// ============================================================================

pub fn add_exact(a: NumRef<'_>, b: NumRef<'_>) -> ExactOwned {
    match (a, b) {
        (NumRef::Int(x), NumRef::Int(y)) => match x.checked_add(y) {
            Some(s) => ExactOwned::Int(s),
            None => ExactOwned::from_integer(Integer::from(x) + Integer::from(y)),
        },
        (NumRef::Int(x), NumRef::BigInt(y)) => ExactOwned::from_integer(Integer::from(x) + &y.0),
        (NumRef::BigInt(x), NumRef::Int(y)) => ExactOwned::from_integer(&x.0 + Integer::from(y)),
        (NumRef::BigInt(x), NumRef::BigInt(y)) => ExactOwned::from_integer(&x.0 + &y.0),
        _ => ExactOwned::from_rational(exact_to_rational(a) + exact_to_rational(b)),
    }
}

pub fn mul_exact(a: NumRef<'_>, b: NumRef<'_>) -> ExactOwned {
    match (a, b) {
        (NumRef::Int(x), NumRef::Int(y)) => match x.checked_mul(y) {
            Some(p) => ExactOwned::Int(p),
            None => ExactOwned::from_integer(Integer::from(x) * Integer::from(y)),
        },
        (NumRef::Int(x), NumRef::BigInt(y)) => ExactOwned::from_integer(Integer::from(x) * &y.0),
        (NumRef::BigInt(x), NumRef::Int(y)) => ExactOwned::from_integer(&x.0 * Integer::from(y)),
        (NumRef::BigInt(x), NumRef::BigInt(y)) => ExactOwned::from_integer(&x.0 * &y.0),
        _ => ExactOwned::from_rational(exact_to_rational(a) * exact_to_rational(b)),
    }
}

pub fn div_exact(a: NumRef<'_>, b: NumRef<'_>) -> Result<ExactOwned, EvalError> {
    let rb = exact_to_rational(b);
    if rb == 0u32 {
        return Err(EvalError::DivisionByZero);
    }
    let ra = exact_to_rational(a);
    Ok(ExactOwned::from_rational(ra / rb))
}

pub fn pow_exact_int_exp(base: NumRef<'_>, exp: NumRef<'_>) -> Result<ExactOwned, EvalError> {
    let exp_int = exact_to_integer_opt(exp).expect("expected exact integer exponent");
    if exp_int == 0u32 {
        let rb = exact_to_rational(base);
        if rb == 0u32 {
            return Err(EvalError::DomainError("0^0 is undefined"));
        }
        return Ok(ExactOwned::Int(1));
    }

    let rb = exact_to_rational(base);
    if rb == 0u32 {
        return if exp_int < 0u32 {
            Err(EvalError::DivisionByZero)
        } else {
            Ok(ExactOwned::Int(0))
        };
    }
    if rb == 1u32 {
        return Ok(ExactOwned::Int(1));
    }
    if rb == -1i32 {
        return Ok(if exp_int.odd() {
            ExactOwned::Int(-1)
        } else {
            ExactOwned::Int(1)
        });
    }

    let exp_abs = u64::try_from(exp_int.unsigned_abs_ref()).map_err(|_| EvalError::IntegerOverflow)?;
    let num_bits = rb.numerator_ref().significant_bits().max(1);
    let den_bits = rb.denominator_ref().significant_bits().max(1);
    let max_limb_bits = num_bits.max(den_bits);
    if exp_abs.saturating_mul(max_limb_bits) > MAX_EXACT_POW_BITS {
        return Err(EvalError::IntegerOverflow);
    }

    let pow_num = rb.numerator_ref().pow(exp_abs);
    let pow_den = rb.denominator_ref().pow(exp_abs);
    let neg_result = rb < 0u32 && exp_int.odd();
    let mag_rat = if exp_int > 0u32 {
        Rational::from_naturals(pow_num, pow_den)
    } else {
        Rational::from_naturals(pow_den, pow_num)
    };
    let signed_rat = if neg_result { -mag_rat } else { mag_rat };
    Ok(ExactOwned::from_rational(signed_rat))
}

/// Evaluates `base^(p/q)` iff `base > 0` has an exact `q`-th root in `Q` (`4^(1/2) -> 2`, `8^(-2/3) -> 1/4`).
///
/// Negative bases are left alone, because their principal roots are not real.
pub fn try_exact_rational_pow(base: NumRef<'_>, exp: &BigRatVal) -> Option<ExactOwned> {
    let base = exact_to_rational(base);
    if base <= 0u32 {
        return None;
    }
    let (num, den) = (base.numerator_ref(), base.denominator_ref());
    let degree = u64::try_from(exp.0.denominator_ref()).ok()?;
    if degree >= num.significant_bits().max(den.significant_bits()) {
        return None; // The root would lie strictly between 1 and 2 (or 1/2 and 1).
    }
    let root = BigRatVal(Rational::from_naturals(
        num.checked_root(degree)?,
        den.checked_root(degree)?,
    ));
    let power = BigIntVal(Integer::from_sign_and_abs(
        !exp.is_negative(),
        exp.0.numerator_ref().clone(),
    ));
    pow_exact_int_exp(NumRef::Rat(&root), NumRef::BigInt(&power)).ok()
}

/// Returns `Some(ExactOwned)` iff `x` is a perfect real cube in `Q` (supporting negative cubes like `-8 -> -2`).
pub fn try_exact_cbrt(x: NumRef<'_>) -> Option<ExactOwned> {
    match x {
        NumRef::Int(n) => {
            let mag = Natural::from(n.unsigned_abs());
            let root = mag.checked_root(3)?;
            let int = Integer::from(root);
            Some(ExactOwned::from_integer(if n < 0 { -int } else { int }))
        }
        NumRef::BigInt(bi) => {
            let root = bi.0.unsigned_abs_ref().checked_root(3)?;
            let int = Integer::from(root);
            Some(ExactOwned::from_integer(if bi.is_negative() {
                -int
            } else {
                int
            }))
        }
        NumRef::Rat(r) => {
            let rn = r.0.numerator_ref().checked_root(3)?;
            let rd = r.0.denominator_ref().checked_root(3)?;
            let pos = Rational::from_naturals(rn, rd);
            Some(ExactOwned::from_rational(if r.is_negative() {
                -pos
            } else {
                pos
            }))
        }
        _ => None,
    }
}

pub fn exact_to_f64(x: NumRef<'_>) -> f64 {
    match x {
        NumRef::Int(i) => i as f64,
        NumRef::BigInt(bi) => bi.to_f64(),
        NumRef::Rat(r) => r.to_f64(),
        NumRef::Float(f) => f,
        NumRef::BigFloat(bf) => bf.to_f64(),
    }
}

// ============================================================================
// 5. Model A Precision Propagation & 18 Elementary Math Intrinsics
// ============================================================================

/// Converts any `NumRef` into a `malachite::Float` for an operation targeting `target_prec`:
/// - `BigFloat`: returns its full-precision `Float` untouched (avoiding double rounding).
/// - `Float(f64)`: lossless 53-bit dyadic conversion.
/// - `Exact`: converts at `target_prec + EVAL_BF_GUARD_BITS` guard bits.
fn operand_to_malachite_float(n: NumRef<'_>, target_prec: u64) -> Float {
    let work_prec = target_prec.saturating_add(EVAL_BF_GUARD_BITS);
    match n {
        NumRef::BigFloat(bf) => bf.inner().clone(),
        NumRef::Float(f) => BigFloatVal::from_f64(f, 53).val.0,
        NumRef::Int(i) => Float::from_signed_prec(i, work_prec).0,
        NumRef::BigInt(bi) => Float::from_integer_prec(bi.0.clone(), work_prec).0,
        NumRef::Rat(r) => Float::from_rational_prec(r.0.clone(), work_prec).0,
    }
}

/// Resolves `(target_prec, has_f64)` for a binary floating-point operation where at least one
/// operand is inexact (`p_out = min(p1, p2)`, `Exact` = infinity).
fn binary_bf_target_prec(a: NumRef<'_>, b: NumRef<'_>) -> (u64, bool) {
    let mut prec: Option<u64> = None;
    let mut has_f64 = false;
    for op in [a, b] {
        match op {
            NumRef::Float(_) => {
                has_f64 = true;
                prec = Some(prec.map_or(53, |p| p.min(53)));
            }
            NumRef::BigFloat(bf) => {
                prec = Some(prec.map_or(bf.prec, |p| p.min(bf.prec)));
            }
            NumRef::Int(_) | NumRef::BigInt(_) | NumRef::Rat(_) => {}
        }
    }
    (prec.expect("at least one inexact operand"), has_f64)
}

fn finish_binary_bf(raw: Float, target_prec: u64, has_f64: bool) -> InexactOwned {
    let bf = BigFloatVal::new(raw, target_prec);
    if has_f64 && target_prec == 53 {
        if let Some(f) = bf.try_demote_f64_normal() {
            return InexactOwned::Float(f);
        }
    }
    InexactOwned::BigFloat(bf)
}

pub fn add_inexact_bf(a: NumRef<'_>, b: NumRef<'_>) -> InexactOwned {
    let (p, has_f64) = binary_bf_target_prec(a, b);
    let fa = operand_to_malachite_float(a, p);
    let fb = operand_to_malachite_float(b, p);
    let (res, _) = fa.add_prec(fb, p);
    finish_binary_bf(res, p, has_f64)
}

pub fn mul_inexact_bf(a: NumRef<'_>, b: NumRef<'_>) -> InexactOwned {
    let (p, has_f64) = binary_bf_target_prec(a, b);
    let fa = operand_to_malachite_float(a, p);
    let fb = operand_to_malachite_float(b, p);
    let (res, _) = fa.mul_prec(fb, p);
    finish_binary_bf(res, p, has_f64)
}

pub fn div_inexact_bf(a: NumRef<'_>, b: NumRef<'_>) -> Result<InexactOwned, EvalError> {
    let (p, has_f64) = binary_bf_target_prec(a, b);
    let fa = operand_to_malachite_float(a, p);
    let fb = operand_to_malachite_float(b, p);
    if fb == 0u32 {
        return Err(EvalError::DivisionByZero);
    }
    let (res, _) = fa.div_prec(fb, p);
    Ok(finish_binary_bf(res, p, has_f64))
}

pub fn pow_inexact_bf(base: NumRef<'_>, exp: NumRef<'_>) -> Result<InexactOwned, EvalError> {
    let (p, has_f64) = binary_bf_target_prec(base, exp);
    let fb = operand_to_malachite_float(base, p);
    let fe = operand_to_malachite_float(exp, p);
    if fb.is_nan() || fe.is_nan() {
        return Err(EvalError::DomainError("pow with NaN is undefined"));
    }
    if fb == 0u32 {
        if fe == 0u32 {
            return Err(EvalError::DomainError("0.0^0 is undefined"));
        }
        if fe < 0u32 {
            return Err(EvalError::DivisionByZero);
        }
        return Ok(finish_binary_bf(Float::ZERO, p, has_f64));
    }
    // Note: if `exp` is a huge exact integer that wouldn't fit a 53-bit float cleanly without guard bits,
    // `operand_to_malachite_float` already uses `p + 32` guard bits, and if `fb < 0` with an exact integer
    // `exp` whose magnitude exceeds `p + 32` bits, preserve exact parity sign!
    if fb < 0u32 {
        if let Some(int_exp) = exact_to_integer_opt(exp) {
            let odd = int_exp.odd();
            let abs_b = fb.abs();
            let (fe_exact, _) = Float::from_integer_prec(int_exp, p + 64);
            let (mut mag, _) = abs_b.pow_prec(fe_exact, p);
            if odd && mag != 0u32 {
                mag = -mag;
            }
            return Ok(finish_binary_bf(mag, p, has_f64));
        }
    }
    let (res, _) = fb.pow_prec(fe, p);
    if res.is_nan() {
        return Err(EvalError::DomainError(
            "real floating-point power produced NaN (negative base to fractional power)",
        ));
    }
    Ok(finish_binary_bf(res, p, has_f64))
}

/// Unary elementary math intrinsics shared across `f64`, `BigFloat`, and `eval_bf`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum UnaryElemOp {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Exp,
    Ln,
    Sqrt,
    Cbrt,
}

impl UnaryElemOp {
    pub fn eval_f64(self, x: f64) -> Result<f64, EvalError> {
        if x.is_nan() {
            return Err(EvalError::DomainError("elementary function on NaN is undefined"));
        }
        let res = match self {
            Self::Sin => {
                if !x.is_finite() {
                    return Err(EvalError::DomainError("sin(x) is undefined for non-finite float"));
                }
                x.sin()
            }
            Self::Cos => {
                if !x.is_finite() {
                    return Err(EvalError::DomainError("cos(x) is undefined for non-finite float"));
                }
                x.cos()
            }
            Self::Tan => {
                if !x.is_finite() {
                    return Err(EvalError::DomainError("tan(x) is undefined for non-finite float"));
                }
                x.tan()
            }
            Self::Asin => {
                if !(-1.0..=1.0).contains(&x) {
                    return Err(EvalError::DomainError(
                        "asin(x) for real float requires -1 <= x <= 1",
                    ));
                }
                x.asin()
            }
            Self::Acos => {
                if !(-1.0..=1.0).contains(&x) {
                    return Err(EvalError::DomainError(
                        "acos(x) for real float requires -1 <= x <= 1",
                    ));
                }
                x.acos()
            }
            Self::Atan => x.atan(),
            Self::Sinh => x.sinh(),
            Self::Cosh => x.cosh(),
            Self::Tanh => x.tanh(),
            Self::Asinh => x.asinh(),
            Self::Acosh => {
                if x < 1.0 {
                    return Err(EvalError::DomainError(
                        "acosh(x) for real float requires x >= 1",
                    ));
                }
                x.acosh()
            }
            Self::Atanh => {
                if x <= -1.0 || x >= 1.0 {
                    return Err(EvalError::DomainError(
                        "atanh(x) for real float requires -1 < x < 1",
                    ));
                }
                x.atanh()
            }
            Self::Exp => x.exp(),
            Self::Ln => {
                if x <= 0.0 {
                    return Err(EvalError::DomainError("ln(x) for real float x <= 0 is undefined"));
                }
                x.ln()
            }
            Self::Sqrt => {
                if x < 0.0 {
                    return Err(EvalError::DomainError(
                        "sqrt(x) for real float x < 0 is undefined",
                    ));
                }
                x.sqrt()
            }
            Self::Cbrt => x.cbrt(),
        };
        if res.is_nan() {
            Err(EvalError::DomainError("elementary function produced NaN"))
        } else {
            Ok(res)
        }
    }

    pub fn eval_bf(self, bf: &BigFloatVal, out_prec: u64) -> Result<BigFloatVal, EvalError> {
        let p = out_prec.max(MIN_BF_BITS);
        let x = bf.inner();
        if x.is_nan() {
            return Err(EvalError::DomainError("elementary function on NaN is undefined"));
        }
        let res = match self {
            Self::Sin => {
                if !x.is_finite() {
                    return Err(EvalError::DomainError("sin(x) is undefined for non-finite float"));
                }
                x.clone().sin_prec(p).0
            }
            Self::Cos => {
                if !x.is_finite() {
                    return Err(EvalError::DomainError("cos(x) is undefined for non-finite float"));
                }
                x.clone().cos_prec(p).0
            }
            Self::Tan => {
                if !x.is_finite() {
                    return Err(EvalError::DomainError("tan(x) is undefined for non-finite float"));
                }
                x.clone().tan_prec(p).0
            }
            Self::Asin => {
                if *x < -1i32 || *x > 1u32 {
                    return Err(EvalError::DomainError(
                        "asin(x) for real float requires -1 <= x <= 1",
                    ));
                }
                x.clone().asin_prec(p).0
            }
            Self::Acos => {
                if *x < -1i32 || *x > 1u32 {
                    return Err(EvalError::DomainError(
                        "acos(x) for real float requires -1 <= x <= 1",
                    ));
                }
                x.clone().acos_prec(p).0
            }
            Self::Atan => x.clone().atan_prec(p).0,
            Self::Sinh => x.clone().sinh_prec(p).0,
            Self::Cosh => x.clone().cosh_prec(p).0,
            Self::Tanh => x.clone().tanh_prec(p).0,
            Self::Asinh => x.clone().asinh_prec(p).0,
            Self::Acosh => {
                if *x < 1u32 {
                    return Err(EvalError::DomainError(
                        "acosh(x) for real float requires x >= 1",
                    ));
                }
                x.clone().acosh_prec(p).0
            }
            Self::Atanh => {
                if *x <= -1i32 || *x >= 1u32 {
                    return Err(EvalError::DomainError(
                        "atanh(x) for real float requires -1 < x < 1",
                    ));
                }
                x.clone().atanh_prec(p).0
            }
            Self::Exp => x.clone().exp_prec(p).0,
            Self::Ln => {
                if *x <= 0u32 {
                    return Err(EvalError::DomainError("ln(x) for real float x <= 0 is undefined"));
                }
                x.clone().ln_prec(p).0
            }
            Self::Sqrt => {
                if *x < 0u32 {
                    return Err(EvalError::DomainError(
                        "sqrt(x) for real float x < 0 is undefined",
                    ));
                }
                x.clone().sqrt_prec(p).0
            }
            Self::Cbrt => x.clone().cbrt_prec(p).0,
        };
        if res.is_nan() {
            Err(EvalError::DomainError("elementary function produced NaN"))
        } else {
            Ok(BigFloatVal::new(res, p))
        }
    }
}

/// Binary `atan2(y, x)` across `f64` and `BigFloat`.
pub fn atan2_f64(y: f64, x: f64) -> Result<f64, EvalError> {
    if y.is_nan() || x.is_nan() {
        return Err(EvalError::DomainError("atan2 on NaN is undefined"));
    }
    if y == 0.0 && x == 0.0 {
        return Err(EvalError::DomainError("atan2(0, 0) is undefined"));
    }
    Ok(y.atan2(x))
}

pub fn atan2_inexact_bf(y: NumRef<'_>, x: NumRef<'_>) -> Result<InexactOwned, EvalError> {
    let (p, has_f64) = binary_bf_target_prec(y, x);
    let fy = operand_to_malachite_float(y, p);
    let fx = operand_to_malachite_float(x, p);
    if fy.is_nan() || fx.is_nan() {
        return Err(EvalError::DomainError("atan2 on NaN is undefined"));
    }
    if fy == 0u32 && fx == 0u32 {
        return Err(EvalError::DomainError("atan2(0, 0) is undefined"));
    }
    let (res, _) = fy.atan2_prec(fx, p);
    Ok(finish_binary_bf(res, p, has_f64))
}

/// Geometric mean of positive finite `x`, `y` that cannot overflow or underflow in `x * y`.
fn geometric_mean_f64(x: f64, y: f64) -> f64 {
    let product = x * y;
    if product.is_normal() {
        product.sqrt()
    } else {
        x.sqrt() * y.sqrt()
    }
}

/// Arithmetic mean of positive finite `x`, `y` that cannot overflow in `x + y`.
fn arithmetic_mean_f64(x: f64, y: f64) -> f64 {
    let sum = x + y;
    if sum.is_finite() {
        0.5 * sum
    } else {
        0.5 * x + 0.5 * y
    }
}

/// Arithmetic-geometric mean `agm(x, y)` for real inputs (`x >= 0, y >= 0`).
pub fn agm_f64(x: f64, y: f64) -> Result<f64, EvalError> {
    if x.is_nan() || y.is_nan() || x < 0.0 || y < 0.0 {
        return Err(EvalError::DomainError(
            "agm(x, y) for real floats requires x >= 0 and y >= 0",
        ));
    }
    if x == 0.0 || y == 0.0 {
        return Ok(0.0);
    }
    if !x.is_finite() || !y.is_finite() {
        return Ok(f64::INFINITY);
    }
    if x == y {
        return Ok(x);
    }
    let mut a = arithmetic_mean_f64(x, y);
    let mut g = geometric_mean_f64(x, y);
    for _ in 0..64 {
        let next_a = arithmetic_mean_f64(a, g);
        if (next_a - a).abs() <= f64::EPSILON * next_a.abs() {
            return Ok(next_a);
        }
        g = geometric_mean_f64(a, g);
        a = next_a;
    }
    Ok(a)
}

pub fn agm_inexact_bf(x: NumRef<'_>, y: NumRef<'_>) -> Result<InexactOwned, EvalError> {
    let (p, has_f64) = binary_bf_target_prec(x, y);
    let fx = operand_to_malachite_float(x, p);
    let fy = operand_to_malachite_float(y, p);
    if fx.is_nan() || fy.is_nan() || fx < 0u32 || fy < 0u32 {
        return Err(EvalError::DomainError(
            "agm(x, y) for real floats requires x >= 0 and y >= 0",
        ));
    }
    if fx == 0u32 || fy == 0u32 {
        return Ok(finish_binary_bf(Float::ZERO, p, has_f64));
    }
    let (res, _) = fx.agm_prec(fy, p);
    if res.is_nan() {
        return Err(EvalError::DomainError("agm produced NaN"));
    }
    Ok(finish_binary_bf(res, p, has_f64))
}

// ============================================================================
// 6. Integer-Part Rounding (`floor`, `ceil`, `trunc`, `round`) & Modular (`mod`, `rem`)
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum IntRoundOp {
    Floor,
    Ceil,
    Trunc,
    RoundNearestEven,
}

impl IntRoundOp {
    #[inline]
    fn rounding_mode(self) -> RoundingMode {
        match self {
            Self::Floor => RoundingMode::Floor,
            Self::Ceil => RoundingMode::Ceiling,
            Self::Trunc => RoundingMode::Down,
            Self::RoundNearestEven => RoundingMode::Nearest,
        }
    }
}

/// Evaluates `floor`, `ceil`, `trunc`, or `round` (ties-to-even) on any concrete `NumRef`,
/// returning an exact integer (`ExactOwned::Int` or `ExactOwned::BigInt`).
pub fn round_to_exact_int(op: IntRoundOp, x: NumRef<'_>) -> Result<ExactOwned, EvalError> {
    let mode = op.rounding_mode();
    match x {
        NumRef::Int(n) => Ok(ExactOwned::Int(n)),
        NumRef::BigInt(bi) => Ok(ExactOwned::from_integer(bi.0.clone())),
        NumRef::Rat(r) => {
            let (int, _) = Integer::rounding_from(&r.0, mode);
            Ok(ExactOwned::from_integer(int))
        }
        NumRef::Float(f) => {
            if !f.is_finite() {
                return Err(EvalError::DomainError(
                    "rounding function requires a finite real number",
                ));
            }
            let (int, _) = Integer::rounding_from(f, mode);
            Ok(ExactOwned::from_integer(int))
        }
        NumRef::BigFloat(bf) => {
            if !bf.is_finite() {
                return Err(EvalError::DomainError(
                    "rounding function requires a finite real number",
                ));
            }
            if bf.is_zero() {
                return Ok(ExactOwned::Int(0));
            }
            if let Some(exp2) = bf.inner().get_exponent() {
                if i64::from(exp2) > (MAX_EXACT_POW_BITS as i64) {
                    return Err(EvalError::IntegerOverflow);
                }
            }
            let (int, _) = Integer::rounding_from(bf.inner(), mode);
            Ok(ExactOwned::from_integer(int))
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ModRemKind {
    /// `mod(x, y) = x - y * floor(x / y)` (sign of `y`).
    Mod,
    /// `rem(x, y) = x - y * trunc(x / y)` (sign of `x`).
    Rem,
}

pub fn mod_rem_exact(
    kind: ModRemKind,
    x: NumRef<'_>,
    y: NumRef<'_>,
) -> Result<ExactOwned, EvalError> {
    if let (NumRef::Int(a), NumRef::Int(b)) = (x, y) {
        if b == 0 {
            return Err(EvalError::DivisionByZero);
        }
        if a == i64::MIN && b == -1 {
            return Ok(ExactOwned::Int(0));
        }
        let r_trunc = a % b;
        return match kind {
            ModRemKind::Rem => Ok(ExactOwned::Int(r_trunc)),
            ModRemKind::Mod => {
                let r_mod = if (r_trunc > 0 && b < 0) || (r_trunc < 0 && b > 0) {
                    r_trunc + b
                } else {
                    r_trunc
                };
                Ok(ExactOwned::Int(r_mod))
            }
        };
    }

    let ry = exact_to_rational(y);
    if ry == 0u32 {
        return Err(EvalError::DivisionByZero);
    }
    let rx = exact_to_rational(x);
    let q = &rx / &ry;
    let q_mode = match kind {
        ModRemKind::Mod => RoundingMode::Floor,
        ModRemKind::Rem => RoundingMode::Down,
    };
    let (k, _) = Integer::rounding_from(&q, q_mode);
    let rem = rx - ry * Rational::from(k);
    Ok(ExactOwned::from_rational(rem))
}

fn dyadic_float_mod_rem(kind: ModRemKind, fx: &Float, fy: &Float, out_prec: u64) -> Result<Float, EvalError> {
    if !fx.is_finite() || !fy.is_finite() {
        return Err(EvalError::DomainError(
            "`mod` / `rem` requires finite floating-point arguments",
        ));
    }
    if *fy == 0u32 {
        return Err(EvalError::DivisionByZero);
    }
    if *fx == 0u32 {
        return Ok(Float::ZERO);
    }

    let ex = i64::from(fx.get_exponent().unwrap_or(0));
    let ey = i64::from(fy.get_exponent().unwrap_or(0));
    if ex.saturating_sub(ey) > (MAX_EXACT_POW_BITS as i64) {
        return Err(EvalError::IntegerOverflow);
    }

    if ex.unsigned_abs() <= EXACT_SCI_EXP_LIMIT && ey.unsigned_abs() <= EXACT_SCI_EXP_LIMIT {
        let rx = Rational::try_from(fx).map_err(|_| EvalError::DomainError("invalid float"))?;
        let ry = Rational::try_from(fy).map_err(|_| EvalError::DomainError("invalid float"))?;
        let q = &rx / &ry;
        let q_mode = match kind {
            ModRemKind::Mod => RoundingMode::Floor,
            ModRemKind::Rem => RoundingMode::Down,
        };
        let (k, _) = Integer::rounding_from(&q, q_mode);
        let rem_rat = rx - ry * Rational::from(k);
        let (res, _) = Float::from_rational_prec(rem_rat, out_prec);
        Ok(res)
    } else {
        // High-exponent fallback with full quotient guard bits:
        let exp_gap = ex.saturating_sub(ey).max(0) as u64;
        let work_prec = out_prec.saturating_add(exp_gap).saturating_add(64);
        let mut wx = fx.clone();
        let mut wy = fy.clone();
        wx.set_prec(work_prec);
        wy.set_prec(work_prec);
        let (q, _) = wx.clone().div_prec(wy.clone(), work_prec);
        let q_mode = match kind {
            ModRemKind::Mod => RoundingMode::Floor,
            ModRemKind::Rem => RoundingMode::Down,
        };
        let (k, _) = Integer::rounding_from(&q, q_mode);
        let (kf, _) = Float::from_integer_prec(k, work_prec);
        let (ky, _) = wy.mul_prec(kf, work_prec);
        let (rem, _) = wx.sub_prec(ky, out_prec);
        Ok(rem)
    }
}

pub fn mod_rem_f64(kind: ModRemKind, x: f64, y: f64) -> Result<f64, EvalError> {
    if !x.is_finite() {
        return Err(EvalError::DomainError(
            "`mod` / `rem` requires finite floating-point arguments",
        ));
    }
    if y == 0.0 {
        return Err(EvalError::DivisionByZero);
    }
    if !y.is_finite() {
        return Err(EvalError::DomainError(
            "`mod` / `rem` requires finite floating-point arguments",
        ));
    }
    let fx = BigFloatVal::from_f64(x, 53).val.0;
    let fy = BigFloatVal::from_f64(y, 53).val.0;
    let res = dyadic_float_mod_rem(kind, &fx, &fy, 53)?;
    Ok(f64::rounding_from(&res, RoundingMode::Nearest).0)
}

pub fn mod_rem_inexact_bf(
    kind: ModRemKind,
    x: NumRef<'_>,
    y: NumRef<'_>,
) -> Result<InexactOwned, EvalError> {
    let (p, has_f64) = binary_bf_target_prec(x, y);
    let fx = operand_to_malachite_float(x, p);
    let fy = operand_to_malachite_float(y, p);
    let res = dyadic_float_mod_rem(kind, &fx, &fy, p)?;
    Ok(finish_binary_bf(res, p, has_f64))
}

// ============================================================================
// 7. Base Conversion & Digit Extraction (`real_digits` & `from_digits`)
// ============================================================================

/// Safety cap on extracted digit list length (`10_000_000` digits).
const MAX_DIGIT_LEN: usize = 10_000_000;

/// Exact `D = floor(prec_bits * log_base(2))` (the unique `D >= 0` with `base^D <= 2^prec_bits < base^(D+1)`).
pub fn significant_digits_in_base(prec_bits: u64, base: u64) -> u64 {
    debug_assert!(base >= 2);
    if base == 10 {
        // Note: `bits_to_display_digits` clamps to `max(1)`, whereas for `prec_bits < 4` (`2^3 = 8 < 10`),
        // true `floor(p * log10(2))` is `0`!
        if prec_bits < 4 {
            return 0;
        }
        return bits_to_display_digits(prec_bits);
    }
    if base.is_power_of_two() {
        let k = base.trailing_zeros() as u64;
        return prec_bits / k;
    }
    let est = ((prec_bits as f64) * std::f64::consts::LN_2 / (base as f64).ln()).floor() as u64;
    if prec_bits <= 200_000 {
        let two_pow_p = Natural::ONE << prec_bits;
        let b_nat = Natural::from(base);
        let mut d = est;
        while (&b_nat).pow(d) > two_pow_p {
            d -= 1;
        }
        while (&b_nat).pow(d + 1) <= two_pow_p {
            d += 1;
        }
        d
    } else {
        est
    }
}

/// Computes `exp` such that `base^(exp - 1) <= r < base^exp` for positive `Rational` `r > 0` and `base >= 2`.
fn rational_base_exponent(r: &Rational, base: u64) -> Result<i64, EvalError> {
    let num_bits = r.numerator_ref().significant_bits() as i128;
    let den_bits = r.denominator_ref().significant_bits() as i128;
    let approx_log2 = (num_bits - den_bits) as f64;
    let mut exp = (approx_log2 * std::f64::consts::LN_2 / (base as f64).ln()).floor() as i64 + 1;

    let b_nat = Natural::from(base);
    let pow_base_rat = |e: i64| -> Result<Rational, EvalError> {
        let abs_e = e.unsigned_abs();
        if abs_e.saturating_mul(b_nat.significant_bits()) > MAX_EXACT_POW_BITS {
            return Err(EvalError::IntegerOverflow);
        }
        let p = (&b_nat).pow(abs_e);
        Ok(if e >= 0 {
            Rational::from_naturals(p, Natural::ONE)
        } else {
            Rational::from_naturals(Natural::ONE, p)
        })
    };

    while *r < pow_base_rat(exp - 1)? {
        exp -= 1;
    }
    while *r >= pow_base_rat(exp)? {
        exp += 1;
    }
    Ok(exp)
}

/// If `den` only has prime factors dividing `base`, returns `Some(m)` where `den | base^m`;
/// otherwise returns `None` (non-terminating base-`base` expansion).
fn terminating_places_in_base(den: &Natural, base: u64) -> Option<usize> {
    if *den == Natural::ONE {
        return Some(0);
    }
    let b_nat = Natural::from(base);
    // Strip all shared factors via gcd:
    let mut rem = den.clone();
    loop {
        let g = (&rem).gcd(&b_nat);
        if g == Natural::ONE {
            break;
        }
        rem /= g;
        if rem == Natural::ONE {
            break;
        }
    }
    if rem != Natural::ONE {
        return None;
    }
    // Find minimal `m >= 1` such that `den | base^m`:
    let mut m = 1usize;
    let mut b_pow_mod = (&b_nat) % den;
    while b_pow_mod != 0u32 {
        b_pow_mod = (b_pow_mod * &b_nat) % den;
        m += 1;
    }
    Some(m)
}

/// Extracts the lowest `k` base-`base` digits of `n`, left-padded with `0`s to length `k`.
fn lowest_k_digits_in_base(n: Natural, base: u64, k: usize) -> Result<Vec<i64>, EvalError> {
    if k == 0 {
        return Ok(Vec::new());
    }
    if k > MAX_DIGIT_LEN {
        return Err(EvalError::DomainError(
            "`real_digits` requested `len` exceeds maximum limit",
        ));
    }
    let b_nat = Natural::from(base);
    let b_bits = b_nat.significant_bits();
    let reduced = if (k as u64).saturating_mul(b_bits) < n.significant_bits() {
        let modulus = (&b_nat).pow(k as u64);
        n % modulus
    } else {
        n
    };
    let raw_desc: Vec<Natural> = reduced.to_digits_desc(&b_nat);
    let take_n = raw_desc.len().min(k);
    let pad_zeros = k - take_n;
    let mut out = Vec::with_capacity(k);
    out.resize(pad_zeros, 0i64);
    for d_nat in &raw_desc[raw_desc.len() - take_n..] {
        let di = i64::try_from(d_nat).map_err(|_| EvalError::IntegerOverflow)?;
        out.push(di);
    }
    Ok(out)
}

/// Validates a digit count derived from `at` (when `len` is omitted); negative counts mean no digits.
fn derived_digit_len(count: i128) -> Result<usize, EvalError> {
    if count > MAX_DIGIT_LEN as i128 {
        return Err(EvalError::DomainError(
            "`real_digits` digit count implied by `at` exceeds maximum limit (10,000,000)",
        ));
    }
    Ok(count.max(0) as usize)
}

/// Computes `real_digits(x, len_opt, base, at_opt)` -> `(digits: Vec<i64>, exp: ExactOwned)` (`SPEC.md` §4.4).
pub fn real_digits(
    x: NumRef<'_>,
    len_opt: Option<usize>,
    base: u64,
    at_opt: Option<i64>,
) -> Result<(Vec<i64>, ExactOwned), EvalError> {
    if base < 2 || i64::try_from(base).is_err() {
        return Err(EvalError::DomainError(
            "`real_digits` `base` must be an integer >= 2",
        ));
    }
    if let Some(l) = len_opt {
        if l > MAX_DIGIT_LEN {
            return Err(EvalError::DomainError(
                "`real_digits` `len` exceeds maximum limit (10,000,000)",
            ));
        }
    }

    match x {
        // --- Exact Numbers (`Int`, `BigInt`, `Rational`) ---
        NumRef::Int(_) | NumRef::BigInt(_) | NumRef::Rat(_) => {
            let r_signed = exact_to_rational(x);
            if r_signed == 0u32 {
                let out_exp = at_opt
                    .map(|p| ExactOwned::from_integer(Integer::from(p) + Integer::ONE))
                    .unwrap_or(ExactOwned::Int(0));
                let digits = match len_opt {
                    Some(k) => vec![0i64; k],
                    None => Vec::new(),
                };
                return Ok((digits, out_exp));
            }

            let r = r_signed.abs();
            let exp = rational_base_exponent(&r, base)?;
            let start_place = at_opt.unwrap_or(exp - 1);

            let k = match len_opt {
                Some(l) => l,
                None => {
                    let Some(m) = terminating_places_in_base(r.denominator_ref(), base) else {
                        return Err(EvalError::DomainError(
                            "non-terminating rational in `real_digits` requires an explicit `len` argument",
                        ));
                    };
                    derived_digit_len((start_place as i128) + (m as i128) + 1)?
                }
            };

            let out_exp = ExactOwned::from_integer(Integer::from(start_place) + Integer::ONE);
            if k == 0 {
                return Ok((Vec::new(), out_exp));
            }

            let last_place = (start_place as i128) - (k as i128) + 1;
            let b_nat = Natural::from(base);
            let scale_exp = last_place.unsigned_abs();
            if scale_exp > (MAX_EXACT_POW_BITS as u128)
                || (scale_exp as u64).saturating_mul(b_nat.significant_bits()) > MAX_EXACT_POW_BITS
            {
                return Err(EvalError::IntegerOverflow);
            }
            let b_pow = (&b_nat).pow(scale_exp as u64);
            let scaled_floor: Natural = if last_place <= 0 {
                (r.numerator_ref() * b_pow) / r.denominator_ref()
            } else {
                r.numerator_ref() / (r.denominator_ref() * b_pow)
            };

            let digits = lowest_k_digits_in_base(scaled_floor, base, k)?;
            Ok((digits, out_exp))
        }

        // --- Inexact Floats (`Float(f64)` at p=53 & `BigFloat(p)`) ---
        NumRef::Float(_) | NumRef::BigFloat(_) => {
            let (fl_abs, prec_bits) = match x {
                NumRef::Float(f) => {
                    if !f.is_finite() {
                        return Err(EvalError::DomainError(
                            "`real_digits` requires a finite number",
                        ));
                    }
                    (BigFloatVal::from_f64(f.abs(), 53).val.0, 53u64)
                }
                NumRef::BigFloat(bf) => {
                    if !bf.is_finite() {
                        return Err(EvalError::DomainError(
                            "`real_digits` requires a finite number",
                        ));
                    }
                    (bf.inner().abs(), bf.prec())
                }
                _ => unreachable!(),
            };

            let d_sig = significant_digits_in_base(prec_bits, base);

            if fl_abs == 0u32 {
                let out_exp = at_opt
                    .map(|p| ExactOwned::from_integer(Integer::from(p) + Integer::ONE))
                    .unwrap_or(ExactOwned::Int(0));
                match len_opt {
                    None => return Ok((Vec::new(), out_exp)),
                    Some(k) => {
                        if (k as u64) > d_sig {
                            return Err(EvalError::DomainError(
                                "requested digits in `real_digits` exceed floating-point precision; increase `bits` or `digits`",
                            ));
                        }
                        return Ok((vec![0i64; k], out_exp));
                    }
                }
            }

            if d_sig == 0 {
                if len_opt == Some(0) {
                    let out_exp = at_opt
                        .map(|p| ExactOwned::from_integer(Integer::from(p) + Integer::ONE))
                        .unwrap_or(ExactOwned::Int(0));
                    return Ok((Vec::new(), out_exp));
                }
                return Err(EvalError::DomainError(
                    "floating-point precision is too small to represent 1 digit in the requested base",
                ));
            }

            // Convert `fl_abs > 0` to its rounded `d_sig`-digit base-`base` significand `(sig_int, exp)`:
            let exp2 = i64::from(fl_abs.get_exponent().unwrap_or(0));
            let b_nat = Natural::from(base);
            let b_pow_d = (&b_nat).pow(d_sig);

            let (sig_int, exp): (Natural, i64) = if exp2.unsigned_abs() <= EXACT_SCI_EXP_LIMIT {
                let r = Rational::try_from(&fl_abs)
                    .map_err(|_| EvalError::DomainError("invalid float"))?;
                let exp0 = rational_base_exponent(&r, base)?;
                let shift = (d_sig as i64) - exp0;
                let shift_abs = shift.unsigned_abs();
                if shift_abs.saturating_mul(b_nat.significant_bits()) > MAX_EXACT_POW_BITS {
                    return Err(EvalError::IntegerOverflow);
                }
                let scale = (&b_nat).pow(shift_abs);
                let scaled_rat = if shift >= 0 {
                    r * Rational::from_naturals(scale, Natural::ONE)
                } else {
                    r / Rational::from_naturals(scale, Natural::ONE)
                };
                let (rounded_int, _) = Integer::rounding_from(&scaled_rat, RoundingMode::Nearest);
                let mut sig_nat = rounded_int.unsigned_abs();
                let mut adj_exp = exp0;
                if sig_nat >= b_pow_d {
                    sig_nat /= &b_nat;
                    adj_exp += 1;
                }
                (sig_nat, adj_exp)
            } else {
                let work_prec = prec_bits + 128;
                let mut wf = fl_abs.clone();
                wf.set_prec(work_prec);
                let (ln_x, _) = wf.clone().ln_prec(128);
                let (b_fl, _) = Float::from_unsigned_prec(base, work_prec);
                let (ln_b, _) = b_fl.clone().ln_prec(128);
                let (est_fl, _) = ln_x.div_prec(ln_b, 128);
                let (est_int, _) = Integer::rounding_from(&est_fl, RoundingMode::Floor);
                let mut exp0 = i64::try_from(&est_int).map_err(|_| EvalError::IntegerOverflow)? + 1;

                let shift = (d_sig as i64) - exp0;
                let (shift_fl, _) = Float::from_signed_prec(shift, 64);
                let (scale_fl, _) = b_fl.pow_prec(shift_fl, work_prec);
                let (mut scaled_fl, _) = wf.mul_prec(scale_fl, work_prec);
                let b_pow_d_minus_1 = (&b_nat).pow(d_sig - 1);
                while scaled_fl < b_pow_d_minus_1 {
                    scaled_fl = scaled_fl.mul_prec(Float::from(base), work_prec).0;
                    exp0 -= 1;
                }
                while scaled_fl >= b_pow_d {
                    scaled_fl = scaled_fl.div_prec(Float::from(base), work_prec).0;
                    exp0 += 1;
                }
                let (rounded_int, _) = Integer::rounding_from(&scaled_fl, RoundingMode::Nearest);
                let mut sig_nat = rounded_int.unsigned_abs();
                if sig_nat >= b_pow_d {
                    sig_nat /= &b_nat;
                    exp0 += 1;
                }
                (sig_nat, exp0)
            };

            let min_place = (exp as i128) - (d_sig as i128);
            let start_place = at_opt.unwrap_or(exp - 1);
            let k = match len_opt {
                Some(l) => l,
                None => match at_opt {
                    None => d_sig as usize,
                    Some(a) => {
                        if (a as i128) < min_place {
                            return Err(EvalError::DomainError(
                                "requested `at` place in `real_digits` is below floating-point precision",
                            ));
                        }
                        derived_digit_len((a as i128) - min_place + 1)?
                    }
                },
            };

            let out_exp = ExactOwned::from_integer(Integer::from(start_place) + Integer::ONE);
            if k == 0 {
                return Ok((Vec::new(), out_exp));
            }

            let last_place = (start_place as i128) - (k as i128) + 1;
            if last_place < min_place {
                return Err(EvalError::DomainError(
                    "requested digits in `real_digits` exceed floating-point precision; increase `bits` or `digits`",
                ));
            }

            let sig_digits = lowest_k_digits_in_base(sig_int, base, d_sig as usize)?;
            let mut out = Vec::with_capacity(k);
            for i in 0..k {
                let pl = (start_place as i128) - (i as i128);
                if pl >= (exp as i128) {
                    out.push(0);
                } else {
                    let idx = ((exp as i128) - 1 - pl) as usize;
                    out.push(sig_digits[idx]);
                }
            }
            Ok((out, out_exp))
        }
    }
}

/// Reconstructs an exact integer or rational from `digits` (`0..base-1`) and optional `exp` (`from_digits`).
pub fn from_digits(
    digits: &[u64],
    base: u64,
    exp_opt: Option<NumRef<'_>>,
) -> Result<ExactOwned, EvalError> {
    if base < 2 {
        return Err(EvalError::DomainError(
            "`from_digits` `base` must be an integer >= 2",
        ));
    }
    for &d in digits {
        if d >= base {
            return Err(EvalError::DomainError(
                "`from_digits` digit must be in `0..base`",
            ));
        }
    }
    let b_nat = Natural::from(base);
    let nat_digits: Vec<Natural> = digits.iter().map(|&d| Natural::from(d)).collect();
    let mantissa = Natural::from_digits_desc(&b_nat, nat_digits.into_iter())
        .ok_or(EvalError::DomainError("invalid digit in `from_digits`"))?;

    let Some(exp_ref) = exp_opt else {
        return Ok(ExactOwned::from_integer(Integer::from(mantissa)));
    };

    let exp_int = exact_to_integer_opt(exp_ref).ok_or(EvalError::TypeError(
        "`from_digits` exponent must be an exact integer",
    ))?;
    if mantissa == 0u32 {
        return Ok(ExactOwned::Int(0));
    }

    let shift_int = exp_int - Integer::from(digits.len());
    let shift_abs = u64::try_from(shift_int.unsigned_abs_ref()).map_err(|_| EvalError::IntegerOverflow)?;
    if shift_abs.saturating_mul(b_nat.significant_bits()) > MAX_EXACT_POW_BITS {
        return Err(EvalError::IntegerOverflow);
    }
    let scale = (&b_nat).pow(shift_abs);
    if shift_int >= 0u32 {
        Ok(ExactOwned::from_integer(Integer::from(mantissa * scale)))
    } else {
        Ok(ExactOwned::from_rational(Rational::from_naturals(
            mantissa, scale,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bignum_digits_bits_roundtrip_and_parsing() {
        for d in [1u64, 15, 17, 18, 30, 50, 100, 500] {
            let bits = digits_to_bits(d).unwrap();
            assert_eq!(bits_to_display_digits(bits), d);
        }

        assert_eq!(count_significant_decimal_digits("0.5").unwrap(), 1);
        assert_eq!(count_significant_decimal_digits("0.0012300").unwrap(), 5);
        assert_eq!(
            count_significant_decimal_digits("3.1415926535897932384626433").unwrap(),
            26
        );

        let bf = parse_decimal_bigfloat("0.1", digits_to_bits(50).unwrap()).unwrap();
        assert_eq!(bf.to_string(), "0.1");

        // Gauss-Legendre / Brent-Salamin identity via AGM: pi = 2 * agm(1, 1/sqrt(2))^2 / ...
        // Or Gauss's lemniscate / elliptic identity: agm(1, sqrt(2)) at 200 bits!
        let one = BigFloatVal::from_i64(1, 200);
        let two = BigFloatVal::from_i64(2, 200);
        let sqrt2 = UnaryElemOp::Sqrt.eval_bf(&two, 200).unwrap();
        let agm = match agm_inexact_bf(NumRef::BigFloat(&one), NumRef::BigFloat(&sqrt2)).unwrap() {
            InexactOwned::BigFloat(v) => v,
            _ => panic!("expected BigFloat"),
        };
        assert!(agm.to_string().starts_with("1.19814023473559220743992249228"));
    }
}
