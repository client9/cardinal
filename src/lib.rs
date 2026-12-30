//! `cardinal-core`: Stages 1, 2, 2.5 & 3 Symbolic, Tensor & Surface Compiler Engine for Cardinal (v0.4).
//!
//! Implements:
//! - Exact numeric tower (`Int` + reduced `Rational`) strictly separated from inexact `Float(f64)`
//! - Strict `0` vs `0.0` canonicalization policy (`0 * x -> 0`, while `0.0 * x -> Mul(0.0, x)`)
//! - Hash-consed Directed Acyclic Graph (`DagArena`) with `O(1)` structural equality and canonical `kwargs`
//! - 64-bit symbol bloom filters and node size/depth tracking
//! - Deterministic Total Term Ordering (`DagArena::total_cmp`) across expressions, slices, and packed tensors
//! - Associative/Commutative canonicalization for `Add`, `Mul`, `Pow`, and symbolic relations (`Eq`, `Lt`, `Le`, etc.)
//! - Windowed CoW 1D lists (`SliceBuf<T>`) & packed strided N-D tensors (`StridedBuf<T>`) with `O(1)` slicing,
//!   `O(1)` `transpose`/`reshape`, automatic rectangular packing, and ragged CoW demotion (`set_part`)
//! - Strictly eager list/matrix generators (`range`, `linspace`, `logspace`, `tabulate`, `zeros`, `ones`,
//!   `eye`, `diag`, `sym_vec`, `sym_mat`, `nest`, `nest_list`, `nest_while`) and DAG combinators (`collect`)
//! - First-class `Value::Rule`, `ListBuffer::RuleSet` (`=>`), and `Value::Builtin(BuiltinId)` callables,
//!   strict unary `|` pipe (`DagArena::pipe`), zero-copy/symbolic `IndexArg` slicing with contextual `end`,
//!   auto-hoisted `where` predicates, `subst` safety, and bounded DAG rewriting
//! - Stage 3 Lexer (with safe `2x` juxtaposition), EBNF v0.4 Pratt Parser, strict lexical scope/`^pin` resolver,
//!   `PatternShadowsSymbol` diagnostics, contextual `end` validation, and hygienic `_` call-argument desugaring
//! - Stage 4 AST/HIR Evaluator (`eval_module`, `eval_expr`, `Evaluator`) connecting `{ ... }` lexical blocks,
//!   closures/upvalues, hoisted `where` guards, `|` pipes, zero-copy `index_with_end` slicing, and `piecewise`

pub mod ast;
pub mod builtin;
pub mod eval;
pub mod lexer;
pub mod matcher;
pub mod parser;
pub mod pattern;
pub mod resolve;
pub mod rewrite;
pub mod tensor;

pub use ast::{CompileError, CompileWarning};
pub use builtin::BuiltinId;
pub use eval::{eval_expr, eval_module, Evaluator, ModuleEvalOutput, RuntimeError};
pub use lexer::{LexError, Span, Token, TokenKind};
pub use matcher::{CompiledRule, CompiledRuleSet, MatchHit, MatchStats, RuleSet};
pub use parser::{parse_expr, parse_module};
pub use pattern::{
    BoundVars, CmpOp, Guard, Param, Pat, PatternCompileError, Rhs, Rule, RuleLhs, Slot, MAX_SLOTS,
};
pub use resolve::{
    compile_expr, compile_module, resolve_expr, resolve_module, LocalId, LocalKind, PreludeId,
    ResolveOutput, ResolvedBlock, ResolvedCallArg, ResolvedExpr, ResolvedExprKind, ResolvedModule,
    ResolvedParam, ResolvedPat, ResolvedPatHead, ResolvedPatKind, ResolvedRule, ResolvedRuleId,
    ResolvedRuleLhs, ResolvedStmt, ResolvedSymDecl, VarRef,
};
pub use rewrite::{
    rewrite_bottom_up, rewrite_fixpoint, rewrite_fixpoint_with, rewrite_once, rewrite_top_down,
    subst, CycleStep, RewriteBudget, RewriteConfig, RewriteError, RewriteReport, RewriteStrategy,
    RuleProfileStats, TraceEvent, TraceFilter,
};
pub use tensor::{IndexArg, IndexSpec, ListBuffer, SliceBuf, StridedBuf};

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

// ============================================================================
// 1. Strongly-Typed Arena Identifiers & Built-in Heads
// ============================================================================

/// Non-zero 32-bit index into `DagArena::nodes` (`1`-indexed internally).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ExprId(pub NonZeroU32);

/// Identifier for a lexically declared symbolic atom (`sym x`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct SymId(pub u32);

/// Identifier for a copy-on-write list stored in `DagArena::lists`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ListId(pub u32);

/// Identifier for an interned string stored in `DagArena::strings`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct StrId(pub u32);

/// Identifier for an interned keyword argument name (`tol:`, `principal_value:`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct KeyId(pub u32);

/// Identifier for a compiled first-class `Rule` stored in `DagArena::rules`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RuleId(pub u32);

/// Identifier for a lexical recursive function binding slot (`fn name = ...`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct FnSlotId(pub u32);

/// Expression head identifier (built-in algebraic/relational ops + user-interned heads).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct HeadId(pub u16);

impl HeadId {
    pub const ADD: Self = Self(1);
    pub const MUL: Self = Self(2);
    pub const POW: Self = Self(3);
    pub const EQ: Self = Self(4);
    pub const NE: Self = Self(5);
    pub const LT: Self = Self(6);
    pub const LE: Self = Self(7);
    pub const GT: Self = Self(8);
    pub const GE: Self = Self(9);
    pub const SIN: Self = Self(10);
    pub const COS: Self = Self(11);
    pub const EXP: Self = Self(12);
    pub const LN: Self = Self(13);
    pub const INDEX: Self = Self(14);
    pub const LIST: Self = Self(15);
    pub const RANGE: Self = Self(16);
    pub const END: Self = Self(17);
    pub const PI: Self = Self(18);
    pub const ABS: Self = Self(19);
    pub const PIECEWISE: Self = Self(20);

    pub const FIRST_USER_HEAD: u16 = 64;

    #[inline]
    pub fn is_ac(self) -> bool {
        matches!(self, Self::ADD | Self::MUL)
    }
}

/// Mathematical domain attached to a declared `sym`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Domain {
    Complex,
    Real,
    Positive,
    Integer,
}

#[derive(Clone, Debug)]
pub struct SymMeta {
    pub name: String,
    pub domain: Domain,
}

// ============================================================================
// 2. Errors
// ============================================================================

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EvalError {
    DivisionByZero,
    DomainError(&'static str),
    IntegerOverflow,
    OneBasedIndexOutOfBounds {
        index: i64,
        len: usize,
    },
    SymbolicConditionInConcreteBranch,
    TypeError(&'static str),
    ArityError {
        head: &'static str,
        expected: usize,
        found: usize,
    },
    ArityMismatch {
        callable: String,
        expected_min: usize,
        expected_max: Option<usize>,
        found: usize,
    },
    UnknownKeywordArg {
        key: String,
    },
    DuplicateKeywordArg {
        key: String,
    },
    MatchError {
        callable: String,
        args: String,
    },
    UnpinnedSubstTarget {
        rule_name: String,
    },
    UnboundFnSlot {
        name: String,
    },
    UnknownField {
        field: String,
    },
    NotCallable,
    ArityLimitExceeded {
        found: usize,
        max: usize,
    },
    StepLimitExceeded {
        max_steps: usize,
    },
    RewriteFailed(Box<RewriteError>),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DivisionByZero => write!(f, "division by zero"),
            Self::DomainError(msg) => write!(f, "domain error: {msg}"),
            Self::IntegerOverflow => write!(f, "integer overflow in exact arithmetic"),
            Self::OneBasedIndexOutOfBounds { index, len } => write!(
                f,
                "1-based index {index} out of bounds for length {len} (valid range: 1..={len})"
            ),
            Self::SymbolicConditionInConcreteBranch => write!(
                f,
                "symbolic expression cannot be used as a concrete Bool condition; use `piecewise` instead"
            ),
            Self::TypeError(msg) => write!(f, "type error: {msg}"),
            Self::ArityError {
                head,
                expected,
                found,
            } => {
                write!(f, "`{head}` expects {expected} arguments, found {found}")
            }
            Self::ArityMismatch {
                callable,
                expected_min,
                expected_max,
                found,
            } => match expected_max {
                Some(max) if *expected_min == *max => {
                    write!(f, "`{callable}` expects {expected_min} positional arguments, found {found}")
                }
                Some(max) => write!(
                    f,
                    "`{callable}` expects {expected_min}..={max} positional arguments, found {found}"
                ),
                None => write!(
                    f,
                    "`{callable}` expects at least {expected_min} positional arguments, found {found}"
                ),
            },
            Self::UnknownKeywordArg { key } => {
                write!(f, "unknown keyword argument `{key}`")
            }
            Self::DuplicateKeywordArg { key } => {
                write!(f, "duplicate keyword argument `{key}`")
            }
            Self::MatchError { callable, args } => {
                write!(f, "no rule clause matched direct call `{callable}({args})`")
            }
            Self::UnpinnedSubstTarget { rule_name } => write!(
                f,
                "`subst` rule `{rule_name}` has an unpinned wildcard on LHS; prefix outer symbols with `^` (e.g. `^x => val`)"
            ),
            Self::UnboundFnSlot { name } => {
                write!(f, "recursive function slot `{name}` has not been bound yet")
            }
            Self::UnknownField { field } => {
                write!(
                    f,
                    "unknown field `.{field}` (expected `.head`, `.args`, or `.kwargs`)"
                )
            }
            Self::NotCallable => {
                write!(
                    f,
                    "target value is not callable (expected `Rule`, `List` of `Rule`s, or builtin function)"
                )
            }
            Self::ArityLimitExceeded { found, max } => {
                write!(f, "node arity {found} exceeds maximum {max}")
            }
            Self::StepLimitExceeded { max_steps } => {
                write!(f, "iteration step limit exceeded ({max_steps} steps)")
            }
            Self::RewriteFailed(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for EvalError {}

// ============================================================================
// 3. Exact Rational & Numeric Helpers
// ============================================================================

/// Canonical reduced rational `num / den` with `den > 0` and `gcd(|num|, den) == 1`.
/// Note: when `den == 1`, `Value::rational` automatically demotes to `Value::Int(num)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Rational {
    num: i128,
    den: i128,
}

pub const fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

impl Rational {
    pub fn new(num: i128, den: i128) -> Result<Self, EvalError> {
        if den == 0 {
            return Err(EvalError::DivisionByZero);
        }
        if num == 0 {
            return Ok(Self { num: 0, den: 1 });
        }
        let sign = if den < 0 { -1 } else { 1 };
        let n = num.checked_mul(sign).ok_or(EvalError::IntegerOverflow)?;
        let d = den.checked_mul(sign).ok_or(EvalError::IntegerOverflow)?;
        let g = gcd_u128(n.unsigned_abs(), d.unsigned_abs()) as i128;
        Ok(Self {
            num: n / g,
            den: d / g,
        })
    }

    #[inline]
    pub fn num(self) -> i128 {
        self.num
    }

    #[inline]
    pub fn den(self) -> i128 {
        self.den
    }

    #[inline]
    pub fn to_f64(self) -> f64 {
        (self.num as f64) / (self.den as f64)
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, EvalError> {
        let g = gcd_u128(self.den.unsigned_abs(), rhs.den.unsigned_abs()) as i128;
        let bd_g = (self.den / g)
            .checked_mul(rhs.den)
            .ok_or(EvalError::IntegerOverflow)?;
        let left = self
            .num
            .checked_mul(rhs.den / g)
            .ok_or(EvalError::IntegerOverflow)?;
        let right = rhs
            .num
            .checked_mul(self.den / g)
            .ok_or(EvalError::IntegerOverflow)?;
        let sum = left.checked_add(right).ok_or(EvalError::IntegerOverflow)?;
        Self::new(sum, bd_g)
    }

    pub fn checked_mul(self, rhs: Self) -> Result<Self, EvalError> {
        let g1 = gcd_u128(self.num.unsigned_abs(), rhs.den.unsigned_abs()) as i128;
        let g2 = gcd_u128(rhs.num.unsigned_abs(), self.den.unsigned_abs()) as i128;
        let n = (self.num / g1)
            .checked_mul(rhs.num / g2)
            .ok_or(EvalError::IntegerOverflow)?;
        let d = (self.den / g2)
            .checked_mul(rhs.den / g1)
            .ok_or(EvalError::IntegerOverflow)?;
        Self::new(n, d)
    }

    pub fn checked_pow_i128(self, exp: i128) -> Result<Self, EvalError> {
        if exp == 0 {
            if self.num == 0 {
                return Err(EvalError::DomainError("0^0 is undefined"));
            }
            return Ok(Self { num: 1, den: 1 });
        }
        if self.num == 0 {
            return if exp < 0 {
                Err(EvalError::DivisionByZero)
            } else {
                Ok(Self { num: 0, den: 1 })
            };
        }
        if self.den == 1 {
            if self.num == 1 {
                return Ok(Self { num: 1, den: 1 });
            }
            if self.num == -1 {
                let n = if (exp & 1) == 0 { 1 } else { -1 };
                return Ok(Self { num: n, den: 1 });
            }
        }
        let (base_n, base_d) = if exp < 0 {
            (self.den, self.num)
        } else {
            (self.num, self.den)
        };
        let e = u32::try_from(exp.unsigned_abs()).map_err(|_| EvalError::IntegerOverflow)?;
        let n = base_n.checked_pow(e).ok_or(EvalError::IntegerOverflow)?;
        let d = base_d.checked_pow(e).ok_or(EvalError::IntegerOverflow)?;
        Self::new(n, d)
    }

    pub fn checked_pow_i32(self, exp: i32) -> Result<Self, EvalError> {
        self.checked_pow_i128(exp as i128)
    }
}

/// Exact comparison of positive fractions `n1 / d1` and `n2 / d2` (`d1, d2 > 0`) without overflow.
fn cmp_pos_u128_frac(n1: u128, d1: u128, n2: u128, d2: u128) -> Ordering {
    if let (Some(lhs), Some(rhs)) = (n1.checked_mul(d2), n2.checked_mul(d1)) {
        return lhs.cmp(&rhs);
    }
    let mut flip = false;
    let (mut a, mut b) = (n1, d1);
    let (mut c, mut d) = (n2, d2);
    loop {
        let q1 = a / b;
        let q2 = c / d;
        if q1 != q2 {
            let ord = q1.cmp(&q2);
            return if flip { ord.reverse() } else { ord };
        }
        let r1 = a % b;
        let r2 = c % d;
        match (r1 == 0, r2 == 0) {
            (true, true) => return Ordering::Equal,
            (true, false) => return if flip { Ordering::Greater } else { Ordering::Less },
            (false, true) => return if flip { Ordering::Less } else { Ordering::Greater },
            (false, false) => {
                a = b;
                b = r1;
                c = d;
                d = r2;
                flip = !flip;
            }
        }
    }
}

fn mul_u128_to_u256(a: u128, b: u128) -> (u128, u128) {
    let mask = u64::MAX as u128;
    let (a0, a1) = (a & mask, a >> 64);
    let (b0, b1) = (b & mask, b >> 64);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 & mask) + (p10 & mask);
    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);
    let lo = (p00 & mask) | (mid << 64);
    (hi, lo)
}

/// Exact mathematical comparison between a `Rational` and a non-NaN `f64` (`None` iff `f.is_nan()`).
pub fn cmp_rational_f64(r: Rational, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f == f64::INFINITY {
        return Some(Ordering::Less);
    }
    if f == f64::NEG_INFINITY {
        return Some(Ordering::Greater);
    }
    if f == 0.0 {
        return Some(r.num.cmp(&0));
    }

    let bits = f.to_bits();
    let f_neg = (bits >> 63) != 0;
    if r.num <= 0 && !f_neg {
        return Some(Ordering::Less);
    }
    if r.num >= 0 && f_neg {
        return Some(Ordering::Greater);
    }

    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let (m, e) = if exp_bits == 0 {
        (frac as u128, -1074)
    } else {
        (((1u64 << 52) | frac) as u128, exp_bits - 1075)
    };

    let n = r.num.unsigned_abs();
    let d = r.den as u128;

    let mag_ord = if e >= 0 {
        let shift = e as u32;
        if shift >= 128 {
            Ordering::Less
        } else if let Some(rhs) = d.checked_mul(m).and_then(|dm| dm.checked_mul(1u128 << shift)) {
            n.cmp(&rhs)
        } else {
            Ordering::Less
        }
    } else {
        let k = (-e) as u32;
        if k >= 180 || (k >= 128 && (n >> (256 - k)) != 0) {
            Ordering::Greater
        } else {
            let lhs_256 = if k < 128 {
                (n >> (128 - k), n << k)
            } else if k == 128 {
                (n, 0)
            } else {
                (n << (k - 128), 0)
            };
            let rhs_256 = mul_u128_to_u256(d, m);
            lhs_256.cmp(&rhs_256)
        }
    };

    Some(if f_neg { mag_ord.reverse() } else { mag_ord })
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        if self == other {
            return Ordering::Equal;
        }
        match (self.num.signum(), other.num.signum()) {
            (s1, s2) if s1 != s2 => s1.cmp(&s2),
            (0, 0) => Ordering::Equal,
            (1, 1) => cmp_pos_u128_frac(
                self.num as u128,
                self.den as u128,
                other.num as u128,
                other.den as u128,
            ),
            (-1, -1) => cmp_pos_u128_frac(
                other.num.unsigned_abs(),
                other.den as u128,
                self.num.unsigned_abs(),
                self.den as u128,
            ),
            _ => unreachable!(),
        }
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bit-exact `f64` wrapper so `Value` implements clean structural `Eq` and `Hash` for hash-consing.
/// Canonicalizes `-0.0` to `+0.0` and all NaNs to a single canonical quiet NaN bit pattern on construction.
#[derive(Copy, Clone, Debug)]
pub struct Float64(f64);

impl Float64 {
    const CANONICAL_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

    #[inline]
    pub fn new(v: f64) -> Self {
        if v == 0.0 {
            Self(0.0)
        } else if v.is_nan() {
            Self(f64::from_bits(Self::CANONICAL_NAN_BITS))
        } else {
            Self(v)
        }
    }

    #[inline]
    pub fn get(self) -> f64 {
        self.0
    }

    #[inline]
    pub fn bits(self) -> u64 {
        self.0.to_bits()
    }
}

impl PartialEq for Float64 {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.bits() == other.bits()
    }
}
impl Eq for Float64 {}

impl Hash for Float64 {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bits().hash(state);
    }
}

// ============================================================================
// 4. Unified Runtime Value (v0.2)
// ============================================================================

/// Core runtime value in Cardinal v0.4 (`SPEC.md` §4.1).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Value {
    Int(i64),
    Rational(Rational),
    Float(Float64),
    Bool(bool),
    Str(StrId),
    Sym(SymId),
    Expr(ExprId),
    List(ListId),
    Rule(RuleId),
    Builtin(BuiltinId),
}

impl Value {
    #[inline]
    pub const fn int(v: i64) -> Self {
        Self::Int(v)
    }

    #[inline]
    pub const fn builtin(b: BuiltinId) -> Self {
        Self::Builtin(b)
    }

    #[inline]
    pub fn float(v: f64) -> Self {
        Self::Float(Float64::new(v))
    }

    pub fn rational(num: i128, den: i128) -> Result<Self, EvalError> {
        let r = Rational::new(num, den)?;
        Ok(Self::from_rational(r))
    }

    pub fn from_rational(r: Rational) -> Self {
        if r.den == 1 {
            if let Ok(i) = i64::try_from(r.num) {
                return Self::Int(i);
            }
        }
        Self::Rational(r)
    }

    #[inline]
    pub fn is_exact_zero(self) -> bool {
        matches!(self, Self::Int(0))
    }

    #[inline]
    pub fn is_exact_one(self) -> bool {
        matches!(self, Self::Int(1))
    }

    #[inline]
    pub fn is_number(self) -> bool {
        matches!(self, Self::Int(_) | Self::Rational(_) | Self::Float(_))
    }

    #[inline]
    pub fn is_exact_number(self) -> bool {
        matches!(self, Self::Int(_) | Self::Rational(_))
    }

    #[inline]
    pub fn is_exact_integer(self) -> bool {
        matches!(self, Self::Int(_)) || matches!(self, Self::Rational(r) if r.den == 1)
    }

    #[inline]
    pub fn as_exact_integer(self) -> Option<i128> {
        match self {
            Self::Int(n) => Some(n as i128),
            Self::Rational(r) if r.den == 1 => Some(r.num),
            _ => None,
        }
    }

    #[inline]
    pub fn as_exact_rational(self) -> Option<Rational> {
        match self {
            Self::Int(n) => Some(Rational {
                num: n as i128,
                den: 1,
            }),
            Self::Rational(r) => Some(r),
            _ => None,
        }
    }

    #[inline]
    pub fn as_f64_lossy(self) -> Option<f64> {
        match self {
            Self::Int(n) => Some(n as f64),
            Self::Rational(r) => Some(r.to_f64()),
            Self::Float(fl) => Some(fl.get()),
            _ => None,
        }
    }
}

// ============================================================================
// 5. Copy-on-Write Lists (`ListEntry`), Logical Views, NodeView & DAG Nodes
// ============================================================================

#[derive(Clone, Debug)]
pub(crate) struct ListEntry {
    pub(crate) buffer: ListBuffer,
    pub(crate) sym_bloom: u64,
    pub(crate) meta_cache: OnceLock<(u16, u32)>,
}

impl ListEntry {
    #[inline]
    pub(crate) fn eager(buffer: ListBuffer, depth: u16, size: u32, sym_bloom: u64) -> Self {
        let meta_cache = OnceLock::new();
        let _ = meta_cache.set((depth, size));
        Self {
            buffer,
            sym_bloom,
            meta_cache,
        }
    }

    #[inline]
    pub(crate) fn lazy(buffer: ListBuffer, sym_bloom: u64) -> Self {
        Self {
            buffer,
            sym_bloom,
            meta_cache: OnceLock::new(),
        }
    }

    #[inline]
    pub(crate) fn eager_depth(&self) -> Option<u16> {
        self.meta_cache.get().map(|&(d, _)| d)
    }
}

/// Zero-allocation read-only cursor across `Value`s and virtual `Tensor*` sub-views (`&DagArena`).
#[derive(Copy, Clone)]
pub(crate) enum LogicalVal<'a> {
    Val(Value),
    TensorSubView {
        buf: &'a ListBuffer,
        base_offset: usize,
        axis: usize,
    },
}

/// Compact span into `DagArena::args_pool`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ArgSpan {
    pub start: u32,
    pub len: u16,
}

/// Compact span into `DagArena::kwargs_pool` (zero heap allocation when `len == 0`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct KwargSpan {
    pub start: u32,
    pub len: u16,
}

/// Immutable canonical node stored in `DagArena`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ExprNode {
    pub head: HeadId,
    pub args: ArgSpan,
    pub kwargs: KwargSpan,
    pub depth: u16,
    pub size: u32,
    pub has_list: bool,
    pub sym_bloom: u64,
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct NodeKey {
    head: HeadId,
    args: Vec<Value>,
    kwargs: Vec<(KeyId, Value)>,
}

/// Uniform structural inspection interface shared by `Expr` and `List`.
pub trait NodeView {
    fn head(&self, arena: &DagArena) -> HeadId;
    fn len(&self, arena: &DagArena) -> usize;
    fn is_empty(&self, arena: &DagArena) -> bool {
        self.len(arena) == 0
    }
    fn arg_1based(&self, arena: &DagArena, index: i64) -> Result<Value, EvalError>;
    fn sym_bloom(&self, arena: &DagArena) -> u64;
    fn args_vec(&self, arena: &DagArena) -> Vec<Value>;
}

impl NodeView for ExprId {
    #[inline]
    fn head(&self, arena: &DagArena) -> HeadId {
        arena.node(*self).head
    }

    #[inline]
    fn len(&self, arena: &DagArena) -> usize {
        arena.node(*self).args.len as usize
    }

    #[inline]
    fn arg_1based(&self, arena: &DagArena, index: i64) -> Result<Value, EvalError> {
        arena.expr_arg_1based(*self, index)
    }

    #[inline]
    fn sym_bloom(&self, arena: &DagArena) -> u64 {
        arena.node(*self).sym_bloom
    }

    #[inline]
    fn args_vec(&self, arena: &DagArena) -> Vec<Value> {
        arena.args_of(*self).to_vec()
    }
}

impl NodeView for ListId {
    #[inline]
    fn head(&self, _arena: &DagArena) -> HeadId {
        HeadId::LIST
    }

    #[inline]
    fn len(&self, arena: &DagArena) -> usize {
        arena.list_buffer(*self).len()
    }

    #[inline]
    fn arg_1based(&self, arena: &DagArena, index: i64) -> Result<Value, EvalError> {
        arena.list_buffer(*self).get_1based(index)
    }

    #[inline]
    fn sym_bloom(&self, arena: &DagArena) -> u64 {
        arena.lists[self.0 as usize].sym_bloom
    }

    #[inline]
    fn args_vec(&self, arena: &DagArena) -> Vec<Value> {
        arena.list_buffer(*self).to_values()
    }
}

/// Sum type returned by `DagArena::node_view` for uniform traversal over `Expr` and `List`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum CompoundView {
    Expr(ExprId),
    List(ListId),
}

impl NodeView for CompoundView {
    #[inline]
    fn head(&self, arena: &DagArena) -> HeadId {
        match self {
            Self::Expr(id) => id.head(arena),
            Self::List(id) => id.head(arena),
        }
    }

    #[inline]
    fn len(&self, arena: &DagArena) -> usize {
        match self {
            Self::Expr(id) => id.len(arena),
            Self::List(id) => id.len(arena),
        }
    }

    #[inline]
    fn arg_1based(&self, arena: &DagArena, index: i64) -> Result<Value, EvalError> {
        match self {
            Self::Expr(id) => id.arg_1based(arena, index),
            Self::List(id) => id.arg_1based(arena, index),
        }
    }

    #[inline]
    fn sym_bloom(&self, arena: &DagArena) -> u64 {
        match self {
            Self::Expr(id) => id.sym_bloom(arena),
            Self::List(id) => id.sym_bloom(arena),
        }
    }

    #[inline]
    fn args_vec(&self, arena: &DagArena) -> Vec<Value> {
        match self {
            Self::Expr(id) => id.args_vec(arena),
            Self::List(id) => id.args_vec(arena),
        }
    }
}

// ============================================================================
// 6. DagArena: Interning, Total Term Ordering, Canonical kwargs & Rules
// ============================================================================

pub struct DagArena {
    nodes: Vec<ExprNode>,
    args_pool: Vec<Value>,
    kwargs_pool: Vec<(KeyId, Value)>,
    intern: HashMap<NodeKey, ExprId>,
    syms: Vec<SymMeta>,
    pub(crate) lists: Vec<ListEntry>,
    list_intern: HashMap<Vec<Value>, ListId>,
    strings: Vec<String>,
    str_intern: HashMap<String, StrId>,
    keys: Vec<String>,
    key_intern: HashMap<String, KeyId>,
    user_heads: HashMap<String, HeadId>,
    head_names: HashMap<HeadId, String>,
    pub(crate) rules: Vec<Arc<CompiledRule>>,
    fn_slots: Vec<(String, Option<Value>)>,
}

impl Default for DagArena {
    fn default() -> Self {
        Self::new()
    }
}

impl DagArena {
    pub fn new() -> Self {
        let mut head_names = HashMap::new();
        head_names.insert(HeadId::ADD, "Add".into());
        head_names.insert(HeadId::MUL, "Mul".into());
        head_names.insert(HeadId::POW, "Pow".into());
        head_names.insert(HeadId::EQ, "Eq".into());
        head_names.insert(HeadId::NE, "Ne".into());
        head_names.insert(HeadId::LT, "Lt".into());
        head_names.insert(HeadId::LE, "Le".into());
        head_names.insert(HeadId::GT, "Gt".into());
        head_names.insert(HeadId::GE, "Ge".into());
        head_names.insert(HeadId::SIN, "sin".into());
        head_names.insert(HeadId::COS, "cos".into());
        head_names.insert(HeadId::EXP, "exp".into());
        head_names.insert(HeadId::LN, "ln".into());
        head_names.insert(HeadId::INDEX, "Index".into());
        head_names.insert(HeadId::LIST, "List".into());
        head_names.insert(HeadId::RANGE, "Range".into());
        head_names.insert(HeadId::END, "end".into());
        head_names.insert(HeadId::PI, "pi".into());
        head_names.insert(HeadId::ABS, "abs".into());
        head_names.insert(HeadId::PIECEWISE, "piecewise".into());

        Self {
            nodes: Vec::new(),
            args_pool: Vec::new(),
            kwargs_pool: Vec::new(),
            intern: HashMap::new(),
            syms: Vec::new(),
            lists: Vec::new(),
            list_intern: HashMap::new(),
            strings: Vec::new(),
            str_intern: HashMap::new(),
            keys: Vec::new(),
            key_intern: HashMap::new(),
            user_heads: HashMap::new(),
            head_names,
            rules: Vec::new(),
            fn_slots: Vec::new(),
        }
    }

    // --- Symbol, String, Keyword Key & Head Declaration ---

    /// Declares a fresh lexical symbolic atom (`sym x` or `sym x: Domain`).
    pub fn decl_sym(&mut self, name: impl Into<String>, domain: Domain) -> Value {
        let id = SymId(self.syms.len() as u32);
        self.syms.push(SymMeta {
            name: name.into(),
            domain,
        });
        Value::Sym(id)
    }

    /// Convenience helper for declaring a symbol with default `Domain::Complex`.
    pub fn sym(&mut self, name: impl Into<String>) -> Value {
        self.decl_sym(name, Domain::Complex)
    }

    pub fn sym_meta(&self, id: SymId) -> &SymMeta {
        &self.syms[id.0 as usize]
    }

    /// Interns an immutable string value (`Value::Str`), enabling `O(1)` equality and `Copy` values.
    pub fn intern_str(&mut self, s: &str) -> Value {
        if let Some(&id) = self.str_intern.get(s) {
            return Value::Str(id);
        }
        let id = StrId(self.strings.len() as u32);
        let owned = s.to_string();
        self.strings.push(owned.clone());
        self.str_intern.insert(owned, id);
        Value::Str(id)
    }

    pub fn resolve_str(&self, id: StrId) -> &str {
        &self.strings[id.0 as usize]
    }

    /// Interns or looks up a keyword argument identifier (`KeyId`).
    pub fn intern_key(&mut self, name: &str) -> KeyId {
        if let Some(&id) = self.key_intern.get(name) {
            return id;
        }
        let id = KeyId(self.keys.len() as u32);
        let owned = name.to_string();
        self.keys.push(owned.clone());
        self.key_intern.insert(owned, id);
        id
    }

    pub fn lookup_key(&self, name: &str) -> Option<KeyId> {
        self.key_intern.get(name).copied()
    }

    pub fn resolve_key(&self, id: KeyId) -> &str {
        &self.keys[id.0 as usize]
    }

    /// Interns or looks up a custom expression head (e.g., user symbolic function `f`).
    pub fn intern_head(&mut self, name: &str) -> HeadId {
        if let Some(&id) = self.user_heads.get(name) {
            return id;
        }
        let next = HeadId::FIRST_USER_HEAD + (self.user_heads.len() as u16);
        let id = HeadId(next);
        self.user_heads.insert(name.to_string(), id);
        self.head_names.insert(id, name.to_string());
        id
    }

    pub fn head_name(&self, head: HeadId) -> &str {
        self.head_names
            .get(&head)
            .map(String::as_str)
            .unwrap_or("<unknown>")
    }

    // --- First-Class Rules & Lexical Recursive Function Slots ---

    /// Compiles a `Rule` into bytecode and stores it in the arena as a first-class `Value::Rule(RuleId)`.
    pub fn compile_rule(&mut self, spec: Rule) -> Result<Value, PatternCompileError> {
        let id = RuleId(self.rules.len() as u32);
        let compiled = CompiledRule::compile(self, id, spec)?;
        self.rules.push(Arc::new(compiled));
        Ok(Value::Rule(id))
    }

    /// Compiles multiple `Rule` clauses and returns a `Value::List` backed by `ListBuffer::RuleSet`.
    pub fn compile_ruleset(&mut self, specs: Vec<Rule>) -> Result<Value, PatternCompileError> {
        let mut rule_vals = Vec::with_capacity(specs.len());
        for spec in specs {
            rule_vals.push(self.compile_rule(spec)?);
        }
        Ok(self.make_list(rule_vals))
    }

    #[inline]
    pub fn compiled_rule(&self, id: RuleId) -> &Arc<CompiledRule> {
        &self.rules[id.0 as usize]
    }

    pub fn rule_name(&self, id: RuleId) -> &str {
        self.rules
            .get(id.0 as usize)
            .map(|r| r.name.as_str())
            .unwrap_or("<unknown>")
    }

    /// Allocates a lexical recursive function slot (`fn name = ...`), bindable once its `Rule` or `List<Rule>` is constructed.
    pub fn alloc_fn_slot(&mut self, name: impl Into<String>) -> FnSlotId {
        let id = FnSlotId(self.fn_slots.len() as u32);
        self.fn_slots.push((name.into(), None));
        id
    }

    /// Binds a previously allocated recursive function slot to a callable (`Value::Rule`, `List<Rule>`, or `Value::Builtin`).
    pub fn bind_fn_slot(&mut self, slot: FnSlotId, callable: Value) -> Result<(), EvalError> {
        let valid = match callable {
            Value::Rule(_) | Value::Builtin(_) => true,
            Value::List(lid) => matches!(self.list_buffer(lid), ListBuffer::RuleSet(..)),
            _ => false,
        };
        if !valid {
            return Err(EvalError::NotCallable);
        }
        self.fn_slots[slot.0 as usize].1 = Some(callable);
        Ok(())
    }

    pub fn resolve_fn_slot(&self, slot: FnSlotId) -> Result<Value, EvalError> {
        let (name, val_opt) = &self.fn_slots[slot.0 as usize];
        val_opt.ok_or_else(|| EvalError::UnboundFnSlot { name: name.clone() })
    }

    /// Resolves a standard prelude identifier (`"sin"`, `"exp"`, `"map"`, `"subst"`, ...) to `Value::Builtin`.
    #[inline]
    pub fn builtin(&self, name: &str) -> Option<Value> {
        BuiltinId::from_name(name).map(Value::Builtin)
    }

    /// Strict unary pipe `lhs | rhs` (`SPEC.md` §3.1): invokes `rhs(lhs)` with zero implicit argument insertion.
    #[inline]
    pub fn pipe(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        self.call_callable(rhs, &[lhs], &[])
    }

    /// Left-associative unary pipeline `val | f_1 | f_2 | ... | f_n`.
    pub fn pipe_chain(&mut self, mut val: Value, stages: &[Value]) -> Result<Value, EvalError> {
        for &stage in stages {
            val = self.pipe(val, stage)?;
        }
        Ok(val)
    }

    /// Inclusive binary range `start..stop` (`SPEC.md` §4.2):
    /// - Evaluates eagerly to `[start, ..., stop]` (`DenseInt`, `DenseFloat`, or `Rational` list) when both bounds are concrete numbers.
    /// - Lifts to a canonical `Expr(Range(start, stop))` DAG node when either bound is symbolic (`0..pi`, `1..n`).
    pub fn range_inclusive(&mut self, start: Value, stop: Value) -> Result<Value, EvalError> {
        if start.is_number() && stop.is_number() {
            return self.range(start, stop, Value::Int(1));
        }
        let valid_bound = |v: Value| v.is_number() || matches!(v, Value::Sym(_) | Value::Expr(_));
        if valid_bound(start) && valid_bound(stop) {
            self.intern_raw(HeadId::RANGE, vec![start, stop])
                .map(Value::Expr)
        } else {
            Err(EvalError::TypeError(
                "`..` range bounds must be numeric or symbolic expressions",
            ))
        }
    }

    /// Returns the canonical symbolic `end` sentinel (`HeadId::END`) for lifting symbolic slices (`v[2..end-1]`).
    pub fn end_sentinel(&mut self) -> Value {
        Value::Expr(
            self.intern_raw(HeadId::END, Vec::new())
                .expect("0-arg HeadId::END interning cannot fail"),
        )
    }

    /// Returns the exact symbolic constant `pi` (`HeadId::PI`, `SPEC.md` §4.4 Tier 3).
    pub fn pi(&mut self) -> Value {
        Value::Expr(
            self.intern_raw(HeadId::PI, Vec::new())
                .expect("0-arg HeadId::PI interning cannot fail"),
        )
    }

    /// Direct function/rule invocation (`f(arg1, ..., key: val)` — `SPEC.md` §2.5, Architecture §5.4).
    /// Raises `EvalError::MatchError` (or `ArityMismatch` / `UnknownKeywordArg`) if no clause matches.
    pub fn call_callable(
        &mut self,
        callable: Value,
        pos_args: &[Value],
        kw_args: &[(KeyId, Value)],
    ) -> Result<Value, EvalError> {
        matcher::call_callable_impl(self, callable, pos_args, kw_args)
    }

    /// Unified bounded rewrite entry point (`SPEC.md` §7, Architecture §5.4).
    pub fn rewrite(
        &mut self,
        expr: Value,
        rules: Value,
        strategy: RewriteStrategy,
        budget: RewriteBudget,
    ) -> Result<(Value, RewriteReport), RewriteError> {
        rewrite::rewrite_with_strategy(self, expr, rules, strategy, budget)
    }

    /// Safe substitution `subst(expr, rules)` (`SPEC.md` §2.6, Architecture §5.2):
    /// Rejects unpinned bare wildcards (`[x => 2]`) with `EvalError::UnpinnedSubstTarget`.
    pub fn subst(&mut self, expr: Value, rules: Value) -> Result<Value, RewriteError> {
        rewrite::subst(self, expr, rules)
    }

    // --- Node Inspection, Canonical kwargs & Bloom Queries ---

    #[inline]
    pub fn node(&self, id: ExprId) -> &ExprNode {
        &self.nodes[(id.0.get() - 1) as usize]
    }

    #[inline]
    pub fn args_of(&self, id: ExprId) -> &[Value] {
        let span = self.node(id).args;
        let start = span.start as usize;
        &self.args_pool[start..start + (span.len as usize)]
    }

    /// Returns the canonically `KeyId`-sorted keyword arguments of `id` (`empty` slice if none).
    #[inline]
    pub fn kwargs_of(&self, id: ExprId) -> &[(KeyId, Value)] {
        let span = self.node(id).kwargs;
        let start = span.start as usize;
        &self.kwargs_pool[start..start + (span.len as usize)]
    }

    /// Looks up a keyword argument on `id` by `KeyId` in `O(log k)` via binary search.
    pub fn expr_kwarg(&self, id: ExprId, key: KeyId) -> Option<Value> {
        let kwargs = self.kwargs_of(id);
        kwargs
            .binary_search_by_key(&key, |&(k, _)| k)
            .ok()
            .map(|idx| kwargs[idx].1)
    }

    #[inline]
    pub fn node_view(&self, val: Value) -> Option<CompoundView> {
        match val {
            Value::Expr(id) => Some(CompoundView::Expr(id)),
            Value::List(id) => Some(CompoundView::List(id)),
            _ => None,
        }
    }

    /// 1-based argument access on an `Expr` (`e.args[i]`).
    pub fn expr_arg_1based(&self, id: ExprId, index: i64) -> Result<Value, EvalError> {
        let args = self.args_of(id);
        let len = args.len();
        if index < 1 || (index as usize) > len {
            return Err(EvalError::OneBasedIndexOutOfBounds { index, len });
        }
        Ok(args[(index as usize) - 1])
    }

    /// Returns `e.args` as a canonical 1-based `Value::List`.
    pub fn expr_args_list(&mut self, id: ExprId) -> Value {
        let args = self.args_of(id).to_vec();
        self.make_list(args)
    }

    /// Returns `e.kwargs` as a canonical 1-based `Value::List` of `[key_str, val]` pairs (`SPEC.md` §4.2).
    pub fn expr_kwargs_list(&mut self, id: ExprId) -> Value {
        let raw: Vec<(KeyId, Value)> = self.kwargs_of(id).to_vec();
        let mut pairs = Vec::with_capacity(raw.len());
        for (kid, val) in raw {
            let key_name = self.resolve_key(kid).to_string();
            let k_str = self.intern_str(&key_name);
            pairs.push(self.make_list(vec![k_str, val]));
        }
        self.make_list(pairs)
    }

    #[inline]
    pub(crate) fn value_metadata(&self, v: Value) -> (u64, u16, u32) {
        match v {
            Value::Sym(sid) => (1u64 << (sid.0 & 63), 0, 1),
            Value::Expr(cid) => {
                let cnode = self.node(cid);
                (cnode.sym_bloom, cnode.depth, cnode.size)
            }
            Value::List(lid) => {
                let lentry = &self.lists[lid.0 as usize];
                let (depth, size) = self.ensure_list_depth_size(lid);
                (lentry.sym_bloom, depth, size)
            }
            _ => (0, 0, 1),
        }
    }

    fn ensure_list_depth_size(&self, lid: ListId) -> (u16, u32) {
        if let Some(&ds) = self.lists[lid.0 as usize].meta_cache.get() {
            return ds;
        }
        let ds = match &self.lists[lid.0 as usize].buffer {
            ListBuffer::DenseInt(sb) => (
                1,
                1u32.saturating_add(u32::try_from(sb.len).unwrap_or(u32::MAX)),
            ),
            ListBuffer::DenseFloat(sb) => (
                1,
                1u32.saturating_add(u32::try_from(sb.len).unwrap_or(u32::MAX)),
            ),
            ListBuffer::RuleSet(sb, _) => (
                1,
                1u32.saturating_add(u32::try_from(sb.len).unwrap_or(u32::MAX)),
            ),
            ListBuffer::TensorInt(tb) => (
                u16::try_from(tb.rank()).unwrap_or(u16::MAX),
                tensor::scalar_tensor_tree_size(&tb.shape),
            ),
            ListBuffer::TensorFloat(tb) => (
                u16::try_from(tb.rank()).unwrap_or(u16::MAX),
                tensor::scalar_tensor_tree_size(&tb.shape),
            ),
            ListBuffer::Generic(sb) => {
                let mut max_d = 0u16;
                let mut sz = 1u32;
                for &item in sb.as_slice() {
                    let (_, d, s) = self.value_metadata(item);
                    max_d = max_d.max(d);
                    sz = sz.saturating_add(s);
                }
                (max_d.saturating_add(1), sz)
            }
            ListBuffer::TensorGeneric(tb) => {
                let mut max_d = 0u16;
                let mut leaf_sz = 0u32;
                tb.for_each_logical(|&v| {
                    let (_, d, s) = self.value_metadata(v);
                    max_d = max_d.max(d);
                    leaf_sz = leaf_sz.saturating_add(s);
                });
                let headers = tensor::scalar_tensor_tree_size(&tb.shape[..tb.shape.len() - 1]);
                let rank_u16 = u16::try_from(tb.rank()).unwrap_or(u16::MAX);
                (max_d.saturating_add(rank_u16), headers.saturating_add(leaf_sz))
            }
        };
        let _ = self.lists[lid.0 as usize].meta_cache.set(ds);
        ds
    }

    #[inline]
    pub fn value_bloom(&self, v: Value) -> u64 {
        self.value_metadata(v).0
    }

    #[inline]
    pub fn value_depth(&self, v: Value) -> u16 {
        self.value_metadata(v).1
    }

    #[inline]
    pub fn value_size(&self, v: Value) -> u32 {
        self.value_metadata(v).2
    }

    /// Fast bloom-accelerated, stack-safe, memoized symbol occurrence check (`free_of` / `contains`).
    pub fn contains_sym(&self, val: Value, target: SymId) -> bool {
        let bit = 1u64 << (target.0 & 63);
        match val {
            Value::Sym(s) => return s == target,
            Value::Expr(id) if (self.node(id).sym_bloom & bit) == 0 => return false,
            Value::List(lid) if (self.lists[lid.0 as usize].sym_bloom & bit) == 0 => return false,
            Value::Expr(_) | Value::List(_) => {}
            _ => return false,
        }

        let mut worklist = vec![val];
        let mut seen_exprs = HashSet::new();
        let mut seen_lists = HashSet::new();

        while let Some(curr) = worklist.pop() {
            match curr {
                Value::Sym(s) if s == target => return true,
                Value::Expr(id) => {
                    if (self.node(id).sym_bloom & bit) != 0 && seen_exprs.insert(id) {
                        worklist.extend_from_slice(self.args_of(id));
                        for &(_, kv) in self.kwargs_of(id) {
                            worklist.push(kv);
                        }
                    }
                }
                Value::List(lid) => {
                    let entry = &self.lists[lid.0 as usize];
                    if (entry.sym_bloom & bit) != 0 && seen_lists.insert(lid) {
                        match &entry.buffer {
                            ListBuffer::Generic(sb) => worklist.extend_from_slice(sb.as_slice()),
                            ListBuffer::TensorGeneric(tb) => {
                                tb.for_each_logical(|&v| worklist.push(v));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    // --- Copy-on-Write Lists, Packed Tensors & 1-Based Indexing ---

    /// Constructs a `Value::List`, automatically choosing `DenseInt`, `DenseFloat`, `RuleSet`,
    /// packed `TensorInt`/`TensorFloat`/`TensorGeneric` (for rectangular nested lists), or `Generic`.
    pub fn make_list(&mut self, items: Vec<Value>) -> Value {
        if let Some(&existing_id) = self.list_intern.get(&items) {
            return Value::List(existing_id);
        }

        let mut sym_bloom = 0u64;
        let mut max_child_depth = 0u16;
        let mut size = 1u32;
        for &item in &items {
            let (b, d, s) = self.value_metadata(item);
            sym_bloom |= b;
            max_child_depth = max_child_depth.max(d);
            size = size.saturating_add(s);
        }

        let buf = if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Int(_))) {
            let ints = items
                .iter()
                .map(|v| match *v {
                    Value::Int(n) => n,
                    _ => unreachable!(),
                })
                .collect();
            ListBuffer::DenseInt(SliceBuf::new(ints))
        } else if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Float(_))) {
            let floats = items
                .iter()
                .map(|v| match *v {
                    Value::Float(fl) => fl.get(),
                    _ => unreachable!(),
                })
                .collect();
            ListBuffer::DenseFloat(SliceBuf::new(floats))
        } else if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Rule(_))) {
            let rule_ids: Vec<RuleId> = items
                .iter()
                .map(|v| match *v {
                    Value::Rule(rid) => rid,
                    _ => unreachable!(),
                })
                .collect();
            ListBuffer::RuleSet(SliceBuf::new(rule_ids), OnceLock::new())
        } else if let Some(packed) = self.try_pack_rectangular_lists(&items) {
            packed
        } else {
            ListBuffer::Generic(SliceBuf::new(items.clone()))
        };

        let id = ListId(self.lists.len() as u32);
        self.lists.push(ListEntry::eager(
            buf,
            max_child_depth.saturating_add(1),
            size,
            sym_bloom,
        ));
        self.list_intern.insert(items, id);
        Value::List(id)
    }

    pub fn list_buffer(&self, id: ListId) -> &ListBuffer {
        &self.lists[id.0 as usize].buffer
    }

    /// Inclusive 1-based zero-copy slice `xs[start..end]` (`SPEC.md` §4.2, Architecture §6.1).
    /// Allows empty slice when `start == end + 1`.
    pub fn list_slice_1based(
        &mut self,
        id: ListId,
        start: i64,
        end: i64,
    ) -> Result<Value, EvalError> {
        self.list_slice_1based_zero_copy(id, start, end)
    }

    /// Returns a new list with `elem` appended, auto-selecting the appropriate `ListBuffer` (including `RuleSet` & `Tensor*`).
    pub fn list_push(&mut self, id: ListId, elem: Value) -> Value {
        let mut items = self.list_children_values(id);
        items.push(elem);
        self.make_list(items)
    }

    /// Concatenates two lists, preserving homogeneous `DenseInt`, `DenseFloat`, `RuleSet`, or packed `Tensor*`.
    pub fn list_concat(&mut self, a: ListId, b: ListId) -> Value {
        match (
            self.lists[a.0 as usize].buffer.clone(),
            self.lists[b.0 as usize].buffer.clone(),
        ) {
            (ListBuffer::DenseInt(sa), ListBuffer::DenseInt(sb)) => {
                let mut out = Vec::with_capacity(sa.len + sb.len);
                out.extend_from_slice(sa.as_slice());
                out.extend_from_slice(sb.as_slice());
                self.alloc_dense_int(SliceBuf::new(out))
            }
            (ListBuffer::DenseFloat(sa), ListBuffer::DenseFloat(sb)) => {
                let mut out = Vec::with_capacity(sa.len + sb.len);
                out.extend_from_slice(sa.as_slice());
                out.extend_from_slice(sb.as_slice());
                self.alloc_dense_float(SliceBuf::new(out))
            }
            (ListBuffer::RuleSet(sa, _), ListBuffer::RuleSet(sb, _)) => {
                let mut out = Vec::with_capacity(sa.len + sb.len);
                out.extend_from_slice(sa.as_slice());
                out.extend_from_slice(sb.as_slice());
                self.alloc_ruleset_slice(SliceBuf::new(out))
            }
            _ => {
                let mut items = self.list_children_values(a);
                items.extend(self.list_children_values(b));
                self.make_list(items)
            }
        }
    }

    /// Unified 1-based indexing `target[index]` (`SPEC.md` §4.2):
    /// - Concrete `List`/`Tensor*` + concrete `Int` -> returns 1-based element or zero-copy row view.
    /// - Concrete `List`/`Tensor*` + 1D integer `List` -> gather slice `xs[[3, 1, 3]]`.
    /// - Symbolic `target` or symbolic `index` -> lifts cleanly to `Expr(Index(target, index))`.
    pub fn index(&mut self, target: Value, idx: Value) -> Result<Value, EvalError> {
        match (target, idx) {
            (Value::List(lid), Value::Int(i)) => self.list_get_1based(lid, i),
            (Value::List(lid), Value::List(idx_lid)) => self.list_gather_1based(lid, idx_lid),
            (Value::List(lid), Value::Rational(r)) if r.den == 1 => {
                let len = self.lists[lid.0 as usize].buffer.len();
                let clamped = if r.num < 0 { i64::MIN } else { i64::MAX };
                Err(EvalError::OneBasedIndexOutOfBounds {
                    index: clamped,
                    len,
                })
            }
            (
                _,
                Value::Float(_)
                | Value::Rational(_)
                | Value::Bool(_)
                | Value::Str(_)
                | Value::List(_)
                | Value::Rule(_)
                | Value::Builtin(_),
            ) => Err(EvalError::TypeError(
                "index must be an integer, integer gather list, or symbolic expression",
            )),
            (
                Value::Sym(_) | Value::Expr(_) | Value::List(_),
                Value::Sym(_) | Value::Expr(_) | Value::Int(_),
            ) => self.intern_raw(HeadId::INDEX, vec![target, idx]).map(Value::Expr),
            _ => Err(EvalError::TypeError("value is not indexable")),
        }
    }

    // --- Exact Numeric Comparison & Total Term Ordering (Spec §5.2) ---

    pub fn numeric_cmp(&self, a: Value, b: Value) -> Option<Ordering> {
        match (a, b) {
            (x, y) if x.is_exact_number() && y.is_exact_number() => {
                Some(x.as_exact_rational()?.cmp(&y.as_exact_rational()?))
            }
            (x, Value::Float(fb)) if x.is_exact_number() => {
                cmp_rational_f64(x.as_exact_rational()?, fb.get())
            }
            (Value::Float(fa), y) if y.is_exact_number() => {
                cmp_rational_f64(y.as_exact_rational()?, fa.get()).map(Ordering::reverse)
            }
            (Value::Float(fa), Value::Float(fb)) => fa.get().partial_cmp(&fb.get()),
            _ => None,
        }
    }

    fn total_cmp_numbers(&self, a: Value, b: Value) -> Ordering {
        let a_nan = matches!(a, Value::Float(fl) if fl.get().is_nan());
        let b_nan = matches!(b, Value::Float(fl) if fl.get().is_nan());
        if a_nan || b_nan {
            return a_nan.cmp(&b_nan);
        }
        self.numeric_cmp(a, b)
            .expect("finite/infinite numbers must be comparable")
            .then_with(|| b.is_exact_number().cmp(&a.is_exact_number()))
    }

    /// Exact logical equality across all `Value`s (`SPEC.md` §5.2 & §6, Architecture §6.2):
    /// - Preserves strict `Int(0)` vs `Float(0.0)` separation.
    /// - Compares `List`s and `Tensor*`s by logical structure, independent of `SliceBuf`/`StridedBuf` layout.
    pub fn logical_eq(&self, a: Value, b: Value) -> bool {
        if a == b {
            return true;
        }
        match (a, b) {
            (Value::Expr(ea), Value::Expr(eb)) => {
                if !self.node(ea).has_list || !self.node(eb).has_list {
                    return false;
                }
            }
            (Value::List(la), Value::List(lb)) => {
                match (
                    &self.lists[la.0 as usize].buffer,
                    &self.lists[lb.0 as usize].buffer,
                ) {
                    (ListBuffer::DenseInt(sa), ListBuffer::DenseInt(sb)) => {
                        return sa.as_slice() == sb.as_slice();
                    }
                    (ListBuffer::RuleSet(sa, _), ListBuffer::RuleSet(sb, _)) => {
                        return sa.as_slice() == sb.as_slice();
                    }
                    _ => {}
                }
            }
            _ => return false,
        }

        let mut stack = vec![(LogicalVal::Val(a), LogicalVal::Val(b))];
        while let Some((la, lb)) = stack.pop() {
            match (la, lb) {
                (LogicalVal::Val(va), LogicalVal::Val(vb)) if va == vb => continue,
                (LogicalVal::Val(Value::Expr(ea)), LogicalVal::Val(Value::Expr(eb))) => {
                    let na = self.node(ea);
                    let nb = self.node(eb);
                    if !na.has_list
                        || !nb.has_list
                        || na.head != nb.head
                        || na.args.len != nb.args.len
                        || na.kwargs.len != nb.kwargs.len
                    {
                        return false;
                    }
                    let kwa = self.kwargs_of(ea);
                    let kwb = self.kwargs_of(eb);
                    for (&(ka, va), &(kb, vb)) in kwa.iter().zip(kwb.iter()) {
                        if ka != kb {
                            return false;
                        }
                        if va != vb {
                            stack.push((LogicalVal::Val(va), LogicalVal::Val(vb)));
                        }
                    }
                    for (&ca, &cb) in self.args_of(ea).iter().zip(self.args_of(eb).iter()) {
                        if ca != cb {
                            stack.push((LogicalVal::Val(ca), LogicalVal::Val(cb)));
                        }
                    }
                }
                (
                    ca @ (LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. }),
                    cb @ (LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. }),
                ) => {
                    let len_a = self.logical_list_len(ca);
                    let len_b = self.logical_list_len(cb);
                    if len_a != len_b {
                        return false;
                    }
                    for i in (0..len_a).rev() {
                        stack.push((
                            self.logical_list_child(ca, i),
                            self.logical_list_child(cb, i),
                        ));
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// Deterministic, stack-safe strict total order across all `Value` variants (`SPEC.md` §5.2):
    /// `Numbers < Bool < Str < Symbols < Expressions < Lists (by logical elements) < Rules`
    pub fn total_cmp(&self, a: Value, b: Value) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }

        let rank_lv = |lv: LogicalVal<'_>| -> u8 {
            match lv {
                LogicalVal::Val(Value::Int(_) | Value::Rational(_) | Value::Float(_)) => 0,
                LogicalVal::Val(Value::Bool(_)) => 1,
                LogicalVal::Val(Value::Str(_)) => 2,
                LogicalVal::Val(Value::Sym(_)) => 3,
                LogicalVal::Val(Value::Expr(_)) => 4,
                LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. } => 5,
                LogicalVal::Val(Value::Rule(_)) => 6,
                LogicalVal::Val(Value::Builtin(_)) => 7,
            }
        };

        let cmp_shallow = |la: LogicalVal<'_>, lb: LogicalVal<'_>| -> Result<Ordering, ()> {
            if let (LogicalVal::Val(va), LogicalVal::Val(vb)) = (la, lb) {
                if va == vb {
                    return Ok(Ordering::Equal);
                }
            }
            let ra = rank_lv(la);
            let rb = rank_lv(lb);
            if ra != rb {
                return Ok(ra.cmp(&rb));
            }
            match (la, lb) {
                (
                    LogicalVal::Val(va @ (Value::Int(_) | Value::Rational(_) | Value::Float(_))),
                    LogicalVal::Val(vb @ (Value::Int(_) | Value::Rational(_) | Value::Float(_))),
                ) => Ok(self.total_cmp_numbers(va, vb)),
                (LogicalVal::Val(Value::Bool(x)), LogicalVal::Val(Value::Bool(y))) => Ok(x.cmp(&y)),
                (LogicalVal::Val(Value::Str(x)), LogicalVal::Val(Value::Str(y))) => {
                    Ok(self.resolve_str(x).cmp(self.resolve_str(y)))
                }
                (LogicalVal::Val(Value::Sym(x)), LogicalVal::Val(Value::Sym(y))) => Ok(x.cmp(&y)),
                (LogicalVal::Val(Value::Rule(x)), LogicalVal::Val(Value::Rule(y))) => Ok(x.cmp(&y)),
                (LogicalVal::Val(Value::Builtin(x)), LogicalVal::Val(Value::Builtin(y))) => {
                    Ok(x.cmp(&y))
                }
                (LogicalVal::Val(Value::Expr(x)), LogicalVal::Val(Value::Expr(y))) => {
                    let nx = self.node(x);
                    let ny = self.node(y);
                    let ord = nx
                        .head
                        .cmp(&ny.head)
                        .then_with(|| nx.args.len.cmp(&ny.args.len))
                        .then_with(|| nx.kwargs.len.cmp(&ny.kwargs.len));
                    if ord != Ordering::Equal {
                        return Ok(ord);
                    }
                    for (&(kx, _), &(ky, _)) in self.kwargs_of(x).iter().zip(self.kwargs_of(y)) {
                        let kord = kx.cmp(&ky);
                        if kord != Ordering::Equal {
                            return Ok(kord);
                        }
                    }
                    Err(())
                }
                (
                    ca @ (LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. }),
                    cb @ (LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. }),
                ) => {
                    let ord = self.logical_list_len(ca).cmp(&self.logical_list_len(cb));
                    if ord != Ordering::Equal {
                        Ok(ord)
                    } else {
                        Err(())
                    }
                }
                _ => unreachable!(),
            }
        };

        let root_a = LogicalVal::Val(a);
        let root_b = LogicalVal::Val(b);
        if let Ok(ord) = cmp_shallow(root_a, root_b) {
            return ord;
        }

        let mut stack = vec![(root_a, root_b)];
        while let Some((la, lb)) = stack.pop() {
            match cmp_shallow(la, lb) {
                Ok(Ordering::Equal) => continue,
                Ok(ord) => return ord,
                Err(()) => match (la, lb) {
                    (LogicalVal::Val(Value::Expr(x)), LogicalVal::Val(Value::Expr(y))) => {
                        let kwx = self.kwargs_of(x);
                        let kwy = self.kwargs_of(y);
                        for (&(_, vx), &(_, vy)) in kwx.iter().zip(kwy.iter()).rev() {
                            if vx != vy {
                                stack.push((LogicalVal::Val(vx), LogicalVal::Val(vy)));
                            }
                        }
                        let ax = self.args_of(x);
                        let ay = self.args_of(y);
                        for (&ca, &cb) in ax.iter().zip(ay.iter()).rev() {
                            if ca != cb {
                                stack.push((LogicalVal::Val(ca), LogicalVal::Val(cb)));
                            }
                        }
                    }
                    (
                        ca @ (LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. }),
                        cb @ (LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. }),
                    ) => {
                        let len = self.logical_list_len(ca);
                        for idx0 in (0..len).rev() {
                            let child_a = self.logical_list_child(ca, idx0);
                            let child_b = self.logical_list_child(cb, idx0);
                            stack.push((child_a, child_b));
                        }
                    }
                    _ => unreachable!(),
                },
            }
        }
        Ordering::Equal
    }

    // --- Core Numeric Arithmetic Helpers ---

    pub fn add_numbers(&self, a: Value, b: Value) -> Result<Value, EvalError> {
        match (a, b) {
            (Value::Int(x), Value::Int(y)) => {
                if let Some(s) = x.checked_add(y) {
                    Ok(Value::Int(s))
                } else {
                    Value::rational((x as i128) + (y as i128), 1)
                }
            }
            (x, y) if x.is_exact_number() && y.is_exact_number() => {
                let rx = x.as_exact_rational().unwrap();
                let ry = y.as_exact_rational().unwrap();
                Ok(Value::from_rational(rx.checked_add(ry)?))
            }
            (x, y) if x.is_number() && y.is_number() => {
                Ok(Value::float(x.as_f64_lossy().unwrap() + y.as_f64_lossy().unwrap()))
            }
            _ => Err(EvalError::TypeError("expected numeric values")),
        }
    }

    pub fn mul_numbers(&self, a: Value, b: Value) -> Result<Value, EvalError> {
        if a.is_exact_zero() || b.is_exact_zero() {
            let other = if a.is_exact_zero() { b } else { a };
            if !other.is_number() {
                return Err(EvalError::TypeError("expected numeric values"));
            }
            if let Value::Float(fl) = other {
                if !fl.get().is_finite() {
                    return Err(EvalError::DomainError(
                        "exact 0 multiplied by non-finite float is indeterminate",
                    ));
                }
            }
            return Ok(Value::Int(0));
        }

        match (a, b) {
            (Value::Int(x), Value::Int(y)) => {
                if let Some(p) = x.checked_mul(y) {
                    Ok(Value::Int(p))
                } else {
                    let prod = (x as i128)
                        .checked_mul(y as i128)
                        .ok_or(EvalError::IntegerOverflow)?;
                    Value::rational(prod, 1)
                }
            }
            (x, y) if x.is_exact_number() && y.is_exact_number() => {
                let rx = x.as_exact_rational().unwrap();
                let ry = y.as_exact_rational().unwrap();
                Ok(Value::from_rational(rx.checked_mul(ry)?))
            }
            (x, y) if x.is_number() && y.is_number() => {
                Ok(Value::float(x.as_f64_lossy().unwrap() * y.as_f64_lossy().unwrap()))
            }
            _ => Err(EvalError::TypeError("expected numeric values")),
        }
    }

    // --- High-Level Algebraic Constructors ---

    pub fn add(&mut self, a: Value, b: Value) -> Result<Value, EvalError> {
        self.add_many(vec![a, b])
    }

    pub fn sub(&mut self, a: Value, b: Value) -> Result<Value, EvalError> {
        let neg_b = self.neg(b)?;
        self.add(a, neg_b)
    }

    pub fn neg(&mut self, a: Value) -> Result<Value, EvalError> {
        self.mul(Value::Int(-1), a)
    }

    pub fn mul(&mut self, a: Value, b: Value) -> Result<Value, EvalError> {
        self.mul_many(vec![a, b])
    }

    pub fn div(&mut self, a: Value, b: Value) -> Result<Value, EvalError> {
        if b.is_exact_zero() {
            return Err(EvalError::DivisionByZero);
        }
        if let Value::Float(fl) = b {
            if fl.get() == 0.0 {
                return Err(EvalError::DivisionByZero);
            }
        }
        if a.is_number() && b.is_number() {
            if a.is_exact_zero() {
                if let Value::Float(fl) = b {
                    if fl.get().is_nan() {
                        return Err(EvalError::DomainError("0 / NaN is undefined"));
                    }
                }
                return Ok(Value::Int(0));
            }
            if a.is_exact_number() && b.is_exact_number() {
                let ra = a.as_exact_rational().unwrap();
                let rb = b.as_exact_rational().unwrap();
                let inv_b = Rational::new(rb.den, rb.num)?;
                return Ok(Value::from_rational(ra.checked_mul(inv_b)?));
            }
            return Ok(Value::float(
                a.as_f64_lossy().unwrap() / b.as_f64_lossy().unwrap(),
            ));
        }
        let inv_b = self.pow(b, Value::Int(-1))?;
        self.mul(a, inv_b)
    }

    pub fn add_many(&mut self, mut current_args: Vec<Value>) -> Result<Value, EvalError> {
        loop {
            let mut flat = Vec::with_capacity(current_args.len());
            for arg in current_args {
                if let Value::Expr(id) = arg {
                    if self.node(id).head == HeadId::ADD {
                        flat.extend_from_slice(self.args_of(id));
                        continue;
                    }
                }
                flat.push(arg);
            }

            let mut const_sum = Value::Int(0);
            let mut terms: Vec<(Value, Value)> = Vec::new();

            for item in flat {
                if item.is_number() {
                    const_sum = self.add_numbers(const_sum, item)?;
                } else {
                    let (coeff, base) = self.split_additive_term(item)?;
                    terms.push((coeff, base));
                }
            }

            terms.sort_by(|(_, b1), (_, b2)| self.total_cmp(*b1, *b2));

            let mut merged_args: Vec<Value> = Vec::new();
            if !const_sum.is_exact_zero() {
                merged_args.push(const_sum);
            }

            let mut exposed_nested_add = false;
            let mut i = 0;
            while i < terms.len() {
                let (mut coeff_acc, base) = terms[i];
                let mut j = i + 1;
                while j < terms.len() && self.logical_eq(terms[j].1, base) {
                    coeff_acc = self.add_numbers(coeff_acc, terms[j].0)?;
                    j += 1;
                }
                if !coeff_acc.is_exact_zero() {
                    let rebuilt = if coeff_acc.is_exact_one() {
                        if let Value::Expr(id) = base {
                            if self.node(id).head == HeadId::ADD {
                                exposed_nested_add = true;
                            }
                        }
                        base
                    } else {
                        self.build_coeff_times_base(coeff_acc, base)?
                    };
                    merged_args.push(rebuilt);
                }
                i = j;
            }

            if exposed_nested_add {
                current_args = merged_args;
                continue;
            }

            return match merged_args.len() {
                0 => Ok(Value::Int(0)),
                1 => Ok(merged_args[0]),
                _ => self.intern_raw(HeadId::ADD, merged_args).map(Value::Expr),
            };
        }
    }

    fn split_additive_term(&mut self, term: Value) -> Result<(Value, Value), EvalError> {
        if let Value::Expr(id) = term {
            if self.node(id).head == HeadId::MUL {
                let args = self.args_of(id);
                if !args.is_empty() && args[0].is_number() {
                    let coeff = args[0];
                    let rest = args[1..].to_vec();
                    let base = if rest.len() == 1 {
                        rest[0]
                    } else {
                        Value::Expr(self.intern_raw(HeadId::MUL, rest)?)
                    };
                    return Ok((coeff, base));
                }
            }
        }
        Ok((Value::Int(1), term))
    }

    fn build_coeff_times_base(&mut self, coeff: Value, base: Value) -> Result<Value, EvalError> {
        if coeff.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        if coeff.is_exact_one() {
            return Ok(base);
        }
        let mut args = Vec::new();
        args.push(coeff);
        if let Value::Expr(id) = base {
            if self.node(id).head == HeadId::MUL {
                args.extend_from_slice(self.args_of(id));
                return self.intern_raw(HeadId::MUL, args).map(Value::Expr);
            }
        }
        args.push(base);
        self.intern_raw(HeadId::MUL, args).map(Value::Expr)
    }

    pub fn mul_many(&mut self, mut current_args: Vec<Value>) -> Result<Value, EvalError> {
        loop {
            let mut flat = Vec::with_capacity(current_args.len());
            for arg in current_args {
                if let Value::Expr(id) = arg {
                    if self.node(id).head == HeadId::MUL {
                        flat.extend_from_slice(self.args_of(id));
                        continue;
                    }
                }
                flat.push(arg);
            }

            if flat.iter().any(|v| v.is_exact_zero()) {
                for &v in &flat {
                    if let Value::Float(fl) = v {
                        if !fl.get().is_finite() {
                            return Err(EvalError::DomainError(
                                "exact 0 multiplied by non-finite float is indeterminate",
                            ));
                        }
                    }
                }
                return Ok(Value::Int(0));
            }

            let mut coeff = Value::Int(1);
            let mut factors: Vec<(Value, Value)> = Vec::new();

            for item in flat {
                if item.is_number() {
                    coeff = self.mul_numbers(coeff, item)?;
                } else {
                    let (base, exp) = self.split_multiplicative_factor(item);
                    factors.push((base, exp));
                }
            }

            if factors.is_empty() {
                return Ok(coeff);
            }

            factors.sort_by(|(b1, _), (b2, _)| self.total_cmp(*b1, *b2));

            let mut merged_factors: Vec<(Value, Value)> = Vec::new();
            let mut needs_repass = false;
            let mut i = 0;
            while i < factors.len() {
                let (base, mut exp_acc) = factors[i];
                let mut j = i + 1;
                while j < factors.len() && self.logical_eq(factors[j].0, base) {
                    exp_acc = self.add(exp_acc, factors[j].1)?;
                    j += 1;
                }
                if !exp_acc.is_exact_zero() {
                    let pow_val = self.pow(base, exp_acc)?;
                    if pow_val.is_number() {
                        coeff = self.mul_numbers(coeff, pow_val)?;
                    } else {
                        if let Value::Expr(id) = pow_val {
                            if self.node(id).head == HeadId::MUL {
                                needs_repass = true;
                            }
                        }
                        let (new_base, _) = self.split_multiplicative_factor(pow_val);
                        if !self.logical_eq(new_base, base) {
                            needs_repass = true;
                        }
                        merged_factors.push((base, pow_val));
                    }
                }
                i = j;
            }

            if coeff.is_exact_zero() {
                return Ok(Value::Int(0));
            }

            if needs_repass {
                let mut next_args = Vec::with_capacity(merged_factors.len() + 1);
                if !coeff.is_exact_one() {
                    next_args.push(coeff);
                }
                for (_, factor_val) in merged_factors {
                    next_args.push(factor_val);
                }
                current_args = next_args;
                continue;
            }

            merged_factors.sort_by(|(b1, _), (b2, _)| self.total_cmp(*b1, *b2));

            if !coeff.is_exact_one() && merged_factors.len() == 1 {
                if let Value::Expr(id) = merged_factors[0].1 {
                    if self.node(id).head == HeadId::ADD {
                        let add_args = self.args_of(id).to_vec();
                        let mut distributed = Vec::with_capacity(add_args.len());
                        for term in add_args {
                            distributed.push(self.mul(coeff, term)?);
                        }
                        return self.add_many(distributed);
                    }
                }
            }

            let mut final_args = Vec::with_capacity(merged_factors.len() + 1);
            if !coeff.is_exact_one() {
                final_args.push(coeff);
            }
            for (_, factor_val) in merged_factors {
                final_args.push(factor_val);
            }

            return match final_args.len() {
                0 => Ok(Value::Int(1)),
                1 => Ok(final_args[0]),
                _ => self.intern_raw(HeadId::MUL, final_args).map(Value::Expr),
            };
        }
    }

    pub(crate) fn split_multiplicative_factor(&self, factor: Value) -> (Value, Value) {
        if let Value::Expr(id) = factor {
            if self.node(id).head == HeadId::POW {
                let args = self.args_of(id);
                return (args[0], args[1]);
            }
        }
        (factor, Value::Int(1))
    }

    pub fn pow(&mut self, base: Value, exp: Value) -> Result<Value, EvalError> {
        if base.is_exact_zero() {
            if exp.is_exact_zero() {
                return Err(EvalError::DomainError("0^0 is undefined"));
            }
            if let Some(r) = exp.as_exact_rational() {
                if r.num < 0 {
                    return Err(EvalError::DivisionByZero);
                }
                if r.num > 0 {
                    return Ok(Value::Int(0));
                }
            }
            if let Value::Float(fl) = exp {
                if fl.get() == 0.0 {
                    return Err(EvalError::DomainError("0^0.0 is undefined"));
                }
                if fl.get() < 0.0 {
                    return Err(EvalError::DivisionByZero);
                }
                if fl.get() > 0.0 {
                    return Ok(Value::float(0.0));
                }
            }
        }

        if let Value::Float(b_fl) = base {
            if b_fl.get() == 0.0 {
                if exp.is_exact_zero() || matches!(exp, Value::Float(e_fl) if e_fl.get() == 0.0) {
                    return Err(EvalError::DomainError("0.0^0 is undefined"));
                }
                if let Some(f_exp) = exp.as_f64_lossy() {
                    if f_exp < 0.0 {
                        return Err(EvalError::DivisionByZero);
                    }
                }
            }
        }

        if exp.is_exact_zero() {
            return Ok(Value::Int(1));
        }
        if exp.is_exact_one() {
            return Ok(base);
        }
        if base.is_exact_one() {
            return Ok(Value::Int(1));
        }

        if base.is_number() && exp.is_number() {
            if let (Some(r_base), Some(i_exp)) = (base.as_exact_rational(), exp.as_exact_integer()) {
                return Ok(Value::from_rational(r_base.checked_pow_i128(i_exp)?));
            }
            if matches!(base, Value::Float(_)) || matches!(exp, Value::Float(_)) {
                let bf = base.as_f64_lossy().unwrap();
                let ef = exp.as_f64_lossy().unwrap();
                let res = bf.powf(ef);
                if res.is_nan() {
                    return Err(EvalError::DomainError(
                        "real floating-point power produced NaN (negative base to fractional power)",
                    ));
                }
                return Ok(Value::float(res));
            }
        }

        if let Value::Expr(base_id) = base {
            if self.node(base_id).head == HeadId::POW {
                let inner_args = self.args_of(base_id);
                let inner_x = inner_args[0];
                let inner_a = inner_args[1];
                let b_is_exact_int = exp.is_exact_integer();
                let x_is_positive = self.is_known_positive(inner_x);

                if b_is_exact_int || x_is_positive {
                    let new_exp = self.mul(inner_a, exp)?;
                    return self.pow(inner_x, new_exp);
                }
            }
        }

        self.intern_raw(HeadId::POW, vec![base, exp]).map(Value::Expr)
    }

    /// True if `v` is statically known to be strictly positive (`> 0`).
    pub fn is_known_positive(&self, v: Value) -> bool {
        match v {
            Value::Int(n) => n > 0,
            Value::Rational(r) => r.num > 0,
            Value::Float(fl) => fl.get() > 0.0,
            Value::Sym(sid) => self.sym_meta(sid).domain == Domain::Positive,
            Value::Expr(id) => match self.node(id).head {
                HeadId::PI => true,
                HeadId::EXP => {
                    let arg = self.args_of(id)[0];
                    self.is_known_real(arg)
                }
                HeadId::POW => {
                    let args = self.args_of(id);
                    self.is_known_positive(args[0]) && self.is_known_real(args[1])
                }
                HeadId::MUL | HeadId::ADD => {
                    self.args_of(id).iter().all(|&a| self.is_known_positive(a))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// True if `v` is statically known to be real-valued.
    pub fn is_known_real(&self, v: Value) -> bool {
        match v {
            Value::Int(_) | Value::Rational(_) => true,
            Value::Float(fl) => !fl.get().is_nan(),
            Value::Sym(sid) => matches!(
                self.sym_meta(sid).domain,
                Domain::Real | Domain::Positive | Domain::Integer
            ),
            Value::Expr(id) => match self.node(id).head {
                HeadId::PI => true,
                HeadId::SIN | HeadId::COS | HeadId::EXP | HeadId::ABS => {
                    self.is_known_real(self.args_of(id)[0])
                }
                HeadId::ADD | HeadId::MUL => {
                    self.args_of(id).iter().all(|&a| self.is_known_real(a))
                }
                HeadId::POW => {
                    let args = self.args_of(id);
                    self.is_known_real(args[0]) && args[1].is_exact_integer()
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// `chop(expr, tol)` (`SPEC.md` §4.3): replaces floats with `|f| < tol` by exact `0` across the DAG.
    pub fn chop(&mut self, root: Value, tol: f64) -> Result<Value, EvalError> {
        if tol < 0.0 || tol.is_nan() {
            return Err(EvalError::DomainError("`chop` tolerance must be >= 0"));
        }
        enum ChopFrame {
            Visit(Value),
            PostExpr(Value, ExprId),
            PostList(Value, Vec<Value>),
        }

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut stack: Vec<ChopFrame> = vec![ChopFrame::Visit(root)];
        while let Some(frame) = stack.pop() {
            match frame {
                ChopFrame::Visit(cur) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    match cur {
                        Value::Float(fl) => {
                            let out = if fl.get().abs() < tol {
                                Value::Int(0)
                            } else {
                                cur
                            };
                            memo.insert(cur, out);
                        }
                        Value::Expr(id) => {
                            stack.push(ChopFrame::PostExpr(cur, id));
                            for &(_, kv) in self.kwargs_of(id).iter().rev() {
                                stack.push(ChopFrame::Visit(kv));
                            }
                            for &a in self.args_of(id).iter().rev() {
                                stack.push(ChopFrame::Visit(a));
                            }
                        }
                        Value::List(lid) => match &self.lists[lid.0 as usize].buffer {
                            ListBuffer::DenseInt(_)
                            | ListBuffer::TensorInt(_)
                            | ListBuffer::RuleSet(..) => {
                                memo.insert(cur, cur);
                            }
                            ListBuffer::DenseFloat(sb) => {
                                if !sb.as_slice().iter().any(|&x| x.abs() < tol) {
                                    memo.insert(cur, cur);
                                } else {
                                    let vals: Vec<Value> = sb
                                        .as_slice()
                                        .iter()
                                        .map(|&x| {
                                            if x.abs() < tol {
                                                Value::Int(0)
                                            } else {
                                                Value::float(x)
                                            }
                                        })
                                        .collect();
                                    let out = self.make_list(vals);
                                    memo.insert(cur, out);
                                }
                            }
                            ListBuffer::TensorFloat(tb) => {
                                let mut any_chopped = false;
                                tb.for_each_logical(|&x| {
                                    if x.abs() < tol {
                                        any_chopped = true;
                                    }
                                });
                                if !any_chopped {
                                    memo.insert(cur, cur);
                                } else {
                                    let out = self.map_elements(cur, |_, v| match v {
                                        Value::Float(fl) if fl.get().abs() < tol => {
                                            Ok(Value::Int(0))
                                        }
                                        other => Ok(other),
                                    })?;
                                    memo.insert(cur, out);
                                }
                            }
                            _ => {
                                let children = self.list_children_values(lid);
                                for &child in children.iter().rev() {
                                    stack.push(ChopFrame::Visit(child));
                                }
                                stack.push(ChopFrame::PostList(cur, children));
                            }
                        },
                        atom => {
                            memo.insert(atom, atom);
                        }
                    }
                }
                ChopFrame::PostExpr(cur, id) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let head = self.node(id).head;
                    let orig_args = self.args_of(id).to_vec();
                    let orig_kwargs = self.kwargs_of(id).to_vec();
                    let mut changed = false;
                    let mut new_args = Vec::with_capacity(orig_args.len());
                    for a in orig_args {
                        let ma = memo[&a];
                        if !self.logical_eq(ma, a) {
                            changed = true;
                        }
                        new_args.push(ma);
                    }
                    let mut new_kwargs = Vec::with_capacity(orig_kwargs.len());
                    for (k, v) in orig_kwargs {
                        let mv = memo[&v];
                        if !self.logical_eq(mv, v) {
                            changed = true;
                        }
                        new_kwargs.push((k, mv));
                    }
                    let out = if changed {
                        self.app_with_kwargs(head, new_args, new_kwargs)?
                    } else {
                        cur
                    };
                    memo.insert(cur, out);
                }
                ChopFrame::PostList(cur, orig) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let mut changed = false;
                    let mut new_items = Vec::with_capacity(orig.len());
                    for it in orig {
                        let mit = memo[&it];
                        if !self.logical_eq(mit, it) {
                            changed = true;
                        }
                        new_items.push(mit);
                    }
                    let out = if changed {
                        self.make_list(new_items)
                    } else {
                        cur
                    };
                    memo.insert(cur, out);
                }
            }
        }
        Ok(memo[&root])
    }

    // --- Symbolic Relations, Concrete Comparisons & Math Intrinsics ---

    pub fn eq_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        if lhs.is_number() && rhs.is_number() {
            return match self.numeric_cmp(lhs, rhs) {
                Some(ord) => Ok(Value::Bool(ord == Ordering::Equal)),
                None => Err(EvalError::DomainError("comparison with NaN is undefined")),
            };
        }
        if self.logical_eq(lhs, rhs) {
            return Ok(Value::Bool(true));
        }
        if let (Value::Bool(a), Value::Bool(b)) = (lhs, rhs) {
            return Ok(Value::Bool(a == b));
        }
        if let (Value::Str(a), Value::Str(b)) = (lhs, rhs) {
            return Ok(Value::Bool(a == b));
        }
        if let (Value::List(la), Value::List(lb)) = (lhs, rhs) {
            if self.list_buffer(la).len() != self.list_buffer(lb).len()
                || (self.value_bloom(lhs) == 0 && self.value_bloom(rhs) == 0)
            {
                return Ok(Value::Bool(false));
            }
        }
        let (a, b) = if self.total_cmp(lhs, rhs) == Ordering::Greater {
            (rhs, lhs)
        } else {
            (lhs, rhs)
        };
        self.intern_raw(HeadId::EQ, vec![a, b]).map(Value::Expr)
    }

    pub fn ne_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        if lhs.is_number() && rhs.is_number() {
            return match self.numeric_cmp(lhs, rhs) {
                Some(ord) => Ok(Value::Bool(ord != Ordering::Equal)),
                None => Err(EvalError::DomainError("comparison with NaN is undefined")),
            };
        }
        if self.logical_eq(lhs, rhs) {
            return Ok(Value::Bool(false));
        }
        if let (Value::Bool(a), Value::Bool(b)) = (lhs, rhs) {
            return Ok(Value::Bool(a != b));
        }
        if let (Value::Str(a), Value::Str(b)) = (lhs, rhs) {
            return Ok(Value::Bool(a != b));
        }
        if let (Value::List(la), Value::List(lb)) = (lhs, rhs) {
            if self.list_buffer(la).len() != self.list_buffer(lb).len()
                || (self.value_bloom(lhs) == 0 && self.value_bloom(rhs) == 0)
            {
                return Ok(Value::Bool(true));
            }
        }
        let (a, b) = if self.total_cmp(lhs, rhs) == Ordering::Greater {
            (rhs, lhs)
        } else {
            (lhs, rhs)
        };
        self.intern_raw(HeadId::NE, vec![a, b]).map(Value::Expr)
    }

    fn ordered_rel(
        &mut self,
        head: HeadId,
        lhs: Value,
        rhs: Value,
        pred: fn(Ordering) -> bool,
    ) -> Result<Value, EvalError> {
        if lhs.is_number() && rhs.is_number() {
            return match self.numeric_cmp(lhs, rhs) {
                Some(ord) => Ok(Value::Bool(pred(ord))),
                None => Err(EvalError::DomainError("comparison with NaN is undefined")),
            };
        }
        self.intern_raw(head, vec![lhs, rhs]).map(Value::Expr)
    }

    pub fn lt_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        self.ordered_rel(HeadId::LT, lhs, rhs, |o| o == Ordering::Less)
    }

    pub fn le_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        self.ordered_rel(HeadId::LE, lhs, rhs, |o| o != Ordering::Greater)
    }

    pub fn gt_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        self.ordered_rel(HeadId::GT, lhs, rhs, |o| o == Ordering::Greater)
    }

    pub fn ge_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        self.ordered_rel(HeadId::GE, lhs, rhs, |o| o != Ordering::Less)
    }

    pub fn structural_eq(&self, lhs: Value, rhs: Value) -> bool {
        if lhs.is_number() && rhs.is_number() {
            return self.numeric_cmp(lhs, rhs) == Some(Ordering::Equal);
        }
        self.logical_eq(lhs, rhs)
    }

    fn concrete_ord_cmp(
        &self,
        lhs: Value,
        rhs: Value,
        pred: fn(Ordering) -> bool,
    ) -> Result<bool, EvalError> {
        if lhs.is_number() && rhs.is_number() {
            match self.numeric_cmp(lhs, rhs) {
                Some(ord) => Ok(pred(ord)),
                None => Err(EvalError::DomainError("comparison with NaN is undefined")),
            }
        } else {
            Err(EvalError::TypeError(
                "concrete ordering requires numeric operands; use `Lt`/`Le`/`Gt`/`Ge` or `piecewise` for symbolic comparisons",
            ))
        }
    }

    pub fn concrete_lt(&self, lhs: Value, rhs: Value) -> Result<bool, EvalError> {
        self.concrete_ord_cmp(lhs, rhs, |o| o == Ordering::Less)
    }

    pub fn concrete_le(&self, lhs: Value, rhs: Value) -> Result<bool, EvalError> {
        self.concrete_ord_cmp(lhs, rhs, |o| o != Ordering::Greater)
    }

    pub fn concrete_gt(&self, lhs: Value, rhs: Value) -> Result<bool, EvalError> {
        self.concrete_ord_cmp(lhs, rhs, |o| o == Ordering::Greater)
    }

    pub fn concrete_ge(&self, lhs: Value, rhs: Value) -> Result<bool, EvalError> {
        self.concrete_ord_cmp(lhs, rhs, |o| o != Ordering::Less)
    }

    pub fn sin(&mut self, x: Value) -> Result<Value, EvalError> {
        match x {
            Value::Float(fl) => {
                let res = fl.get().sin();
                if res.is_nan() {
                    Err(EvalError::DomainError("sin(x) is undefined for non-finite float"))
                } else {
                    Ok(Value::float(res))
                }
            }
            v if v.is_exact_zero() => Ok(Value::Int(0)),
            _ => self.intern_raw(HeadId::SIN, vec![x]).map(Value::Expr),
        }
    }

    pub fn cos(&mut self, x: Value) -> Result<Value, EvalError> {
        match x {
            Value::Float(fl) => {
                let res = fl.get().cos();
                if res.is_nan() {
                    Err(EvalError::DomainError("cos(x) is undefined for non-finite float"))
                } else {
                    Ok(Value::float(res))
                }
            }
            v if v.is_exact_zero() => Ok(Value::Int(1)),
            _ => self.intern_raw(HeadId::COS, vec![x]).map(Value::Expr),
        }
    }

    pub fn exp(&mut self, x: Value) -> Result<Value, EvalError> {
        match x {
            Value::Float(fl) => {
                let res = fl.get().exp();
                if res.is_nan() {
                    Err(EvalError::DomainError("exp(NaN) is undefined"))
                } else {
                    Ok(Value::float(res))
                }
            }
            v if v.is_exact_zero() => Ok(Value::Int(1)),
            _ => self.intern_raw(HeadId::EXP, vec![x]).map(Value::Expr),
        }
    }

    pub fn ln(&mut self, x: Value) -> Result<Value, EvalError> {
        match x {
            v if v.is_exact_zero() => Err(EvalError::DomainError("ln(0) is undefined")),
            v if v.is_exact_one() => Ok(Value::Int(0)),
            Value::Float(fl) => {
                if fl.get().is_nan() || fl.get() <= 0.0 {
                    Err(EvalError::DomainError("ln(x) for real float x <= 0 is undefined"))
                } else {
                    Ok(Value::float(fl.get().ln()))
                }
            }
            _ => self.intern_raw(HeadId::LN, vec![x]).map(Value::Expr),
        }
    }

    /// Exact/numeric absolute value `abs(x)` (`SPEC.md` §2.3 & §4.4).
    pub fn abs(&mut self, x: Value) -> Result<Value, EvalError> {
        match x {
            Value::Int(n) => {
                if let Some(a) = n.checked_abs() {
                    Ok(Value::Int(a))
                } else {
                    Value::rational(-(n as i128), 1)
                }
            }
            Value::Rational(r) => Ok(Value::from_rational(Rational::new(r.num.abs(), r.den)?)),
            Value::Float(fl) => {
                if fl.get().is_nan() {
                    Err(EvalError::DomainError("abs(NaN) is undefined"))
                } else {
                    Ok(Value::float(fl.get().abs()))
                }
            }
            Value::Sym(_) | Value::Expr(_) => {
                if self.is_known_positive(x) {
                    Ok(x)
                } else {
                    self.intern_raw(HeadId::ABS, vec![x]).map(Value::Expr)
                }
            }
            _ => Err(EvalError::TypeError(
                "`abs` expects a numeric or symbolic expression",
            )),
        }
    }

    /// Exact/symbolic/floating-point principal square root `sqrt(x)` (`SPEC.md` §4.4).
    pub fn sqrt(&mut self, x: Value) -> Result<Value, EvalError> {
        fn exact_u128_sqrt(n: u128) -> Option<u128> {
            if n <= 1 {
                return Some(n);
            }
            let mut r = (n as f64).sqrt() as u128;
            if r == 0 {
                r = 1;
            }
            while r > n / r {
                r = (r + n / r) / 2;
            }
            while (r + 1) <= n / (r + 1) {
                r += 1;
            }
            (r * r == n).then_some(r)
        }

        match x {
            Value::Int(n) if n >= 0 => {
                if let Some(root) = exact_u128_sqrt(n as u128) {
                    return Ok(Value::Int(root as i64));
                }
            }
            Value::Rational(r) if r.num >= 0 => {
                if let (Some(rn), Some(rd)) = (
                    exact_u128_sqrt(r.num as u128),
                    exact_u128_sqrt(r.den as u128),
                ) {
                    return Value::rational(rn as i128, rd as i128);
                }
            }
            _ => {}
        }
        let half = Value::rational(1, 2)?;
        self.pow(x, half)
    }

    /// Canonical `piecewise` constructor (`SPEC.md` §6):
    /// Drops `false` branches, short-circuits immediately if the leading remaining guard is `true`,
    /// truncates unreachable branches after `true`, and lifts remaining symbolic guards to `HeadId::PIECEWISE`.
    pub fn piecewise(&mut self, pairs: Vec<(Value, Value)>) -> Result<Value, EvalError> {
        if pairs.is_empty() {
            return Err(EvalError::DomainError(
                "`piecewise` requires at least one `guard => value` branch",
            ));
        }
        let mut flat = Vec::with_capacity(pairs.len() * 2);
        for (cond, val) in pairs {
            match cond {
                Value::Bool(false) => continue,
                Value::Bool(true) => {
                    if flat.is_empty() {
                        return Ok(val);
                    }
                    flat.push(Value::Bool(true));
                    flat.push(val);
                    break;
                }
                Value::Sym(_) | Value::Expr(_) => {
                    flat.push(cond);
                    flat.push(val);
                }
                _ => {
                    return Err(EvalError::TypeError(
                        "`piecewise` branch condition must evaluate to `Bool` or a symbolic relation",
                    ));
                }
            }
        }
        if flat.is_empty() {
            return Err(EvalError::MatchError {
                callable: "piecewise".to_string(),
                args: "all branch guards evaluated to false".to_string(),
            });
        }
        self.intern_raw(HeadId::PIECEWISE, flat).map(Value::Expr)
    }

    /// Coerces exact numbers, constants (`pi`), and exact math expressions (`sqrt(2)`, `sin(1)`)
    /// across DAGs, lists, and packed tensors to `Float(f64)` (`SPEC.md` §4.4).
    pub fn eval_f64(&mut self, root: Value) -> Result<Value, EvalError> {
        enum F64Frame {
            Visit(Value),
            PostExpr(Value, ExprId),
            PostList(Value, Vec<Value>),
        }

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut stack = vec![F64Frame::Visit(root)];

        while let Some(frame) = stack.pop() {
            match frame {
                F64Frame::Visit(cur) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    match cur {
                        Value::Int(n) => {
                            memo.insert(cur, Value::float(n as f64));
                        }
                        Value::Rational(r) => {
                            memo.insert(cur, Value::float(r.to_f64()));
                        }
                        Value::Expr(id) => {
                            if self.node(id).head == HeadId::PI
                                && self.node(id).args.len == 0
                                && self.node(id).kwargs.len == 0
                            {
                                memo.insert(cur, Value::float(std::f64::consts::PI));
                            } else {
                                stack.push(F64Frame::PostExpr(cur, id));
                                for &(_, kv) in self.kwargs_of(id).iter().rev() {
                                    stack.push(F64Frame::Visit(kv));
                                }
                                for &a in self.args_of(id).iter().rev() {
                                    stack.push(F64Frame::Visit(a));
                                }
                            }
                        }
                        Value::List(lid) => match &self.lists[lid.0 as usize].buffer {
                            ListBuffer::DenseFloat(_)
                            | ListBuffer::TensorFloat(_)
                            | ListBuffer::RuleSet(..) => {
                                memo.insert(cur, cur);
                            }
                            ListBuffer::DenseInt(sb) => {
                                let floats: Vec<f64> =
                                    sb.as_slice().iter().map(|&n| n as f64).collect();
                                let out = self.alloc_dense_float(SliceBuf::new(floats));
                                memo.insert(cur, out);
                            }
                            ListBuffer::TensorInt(_) => {
                                let out = self.map_elements(cur, |_, v| match v {
                                    Value::Int(n) => Ok(Value::float(n as f64)),
                                    other => Ok(other),
                                })?;
                                memo.insert(cur, out);
                            }
                            _ => {
                                let children = self.list_children_values(lid);
                                for &c in children.iter().rev() {
                                    stack.push(F64Frame::Visit(c));
                                }
                                stack.push(F64Frame::PostList(cur, children));
                            }
                        },
                        atom => {
                            memo.insert(atom, atom);
                        }
                    }
                }
                F64Frame::PostExpr(cur, id) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let head = self.node(id).head;
                    let orig_args = self.args_of(id).to_vec();
                    let orig_kwargs = self.kwargs_of(id).to_vec();
                    let mut new_args = Vec::with_capacity(orig_args.len());
                    for a in orig_args {
                        new_args.push(memo[&a]);
                    }
                    let mut new_kwargs = Vec::with_capacity(orig_kwargs.len());
                    for (k, v) in orig_kwargs {
                        new_kwargs.push((k, memo[&v]));
                    }
                    let out = self.app_with_kwargs(head, new_args, new_kwargs)?;
                    memo.insert(cur, out);
                }
                F64Frame::PostList(cur, orig) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let mut new_items = Vec::with_capacity(orig.len());
                    for it in orig {
                        new_items.push(memo[&it]);
                    }
                    let out = self.make_list(new_items);
                    memo.insert(cur, out);
                }
            }
        }
        Ok(memo[&root])
    }

    fn pop_1(head_name: &'static str, mut args: Vec<Value>) -> Result<Value, EvalError> {
        if args.len() != 1 {
            return Err(EvalError::ArityError {
                head: head_name,
                expected: 1,
                found: args.len(),
            });
        }
        Ok(args.pop().unwrap())
    }

    fn pop_2(head_name: &'static str, mut args: Vec<Value>) -> Result<(Value, Value), EvalError> {
        if args.len() != 2 {
            return Err(EvalError::ArityError {
                head: head_name,
                expected: 2,
                found: args.len(),
            });
        }
        let b = args.pop().unwrap();
        let a = args.pop().unwrap();
        Ok((a, b))
    }

    /// Constructs an arbitrary expression or list node, routing all built-in heads through their canonicalizers.
    pub fn app(&mut self, head: HeadId, args: Vec<Value>) -> Result<Value, EvalError> {
        match head {
            HeadId::ADD => self.add_many(args),
            HeadId::MUL => self.mul_many(args),
            HeadId::POW => {
                let (base, exp) = Self::pop_2("Pow", args)?;
                self.pow(base, exp)
            }
            HeadId::EQ => {
                let (lhs, rhs) = Self::pop_2("Eq", args)?;
                self.eq_rel(lhs, rhs)
            }
            HeadId::NE => {
                let (lhs, rhs) = Self::pop_2("Ne", args)?;
                self.ne_rel(lhs, rhs)
            }
            HeadId::LT => {
                let (lhs, rhs) = Self::pop_2("Lt", args)?;
                self.lt_rel(lhs, rhs)
            }
            HeadId::LE => {
                let (lhs, rhs) = Self::pop_2("Le", args)?;
                self.le_rel(lhs, rhs)
            }
            HeadId::GT => {
                let (lhs, rhs) = Self::pop_2("Gt", args)?;
                self.gt_rel(lhs, rhs)
            }
            HeadId::GE => {
                let (lhs, rhs) = Self::pop_2("Ge", args)?;
                self.ge_rel(lhs, rhs)
            }
            HeadId::SIN => {
                let x = Self::pop_1("sin", args)?;
                self.sin(x)
            }
            HeadId::COS => {
                let x = Self::pop_1("cos", args)?;
                self.cos(x)
            }
            HeadId::EXP => {
                let x = Self::pop_1("exp", args)?;
                self.exp(x)
            }
            HeadId::LN => {
                let x = Self::pop_1("ln", args)?;
                self.ln(x)
            }
            HeadId::INDEX => {
                if args.len() < 2 {
                    return Err(EvalError::ArityError {
                        head: "Index",
                        expected: 2,
                        found: args.len(),
                    });
                }
                if args.len() == 2 {
                    self.index(args[0], args[1])
                } else {
                    self.index_multi(args[0], &args[1..])
                }
            }
            HeadId::LIST => Ok(self.make_list(args)),
            HeadId::RANGE => match args.len() {
                2 => self.range_inclusive(args[0], args[1]),
                3 => {
                    if args[0].is_number() && args[1].is_number() && args[2].is_number() {
                        self.range(args[0], args[1], args[2])
                    } else if args
                        .iter()
                        .all(|v| v.is_number() || matches!(v, Value::Sym(_) | Value::Expr(_)))
                    {
                        self.intern_raw(HeadId::RANGE, args).map(Value::Expr)
                    } else {
                        Err(EvalError::TypeError(
                            "`Range` arguments must be numeric or symbolic expressions",
                        ))
                    }
                }
                found => Err(EvalError::ArityError {
                    head: "Range",
                    expected: 2,
                    found,
                }),
            },
            HeadId::END => {
                if !args.is_empty() {
                    return Err(EvalError::ArityError {
                        head: "end",
                        expected: 0,
                        found: args.len(),
                    });
                }
                self.intern_raw(HeadId::END, Vec::new()).map(Value::Expr)
            }
            HeadId::PI => {
                if !args.is_empty() {
                    return Err(EvalError::ArityError {
                        head: "pi",
                        expected: 0,
                        found: args.len(),
                    });
                }
                Ok(self.pi())
            }
            HeadId::ABS => {
                let x = Self::pop_1("abs", args)?;
                self.abs(x)
            }
            HeadId::PIECEWISE => {
                if args.is_empty() || !args.len().is_multiple_of(2) {
                    return Err(EvalError::ArityError {
                        head: "piecewise",
                        expected: 2,
                        found: args.len(),
                    });
                }
                let mut pairs = Vec::with_capacity(args.len() / 2);
                let mut it = args.into_iter();
                while let (Some(c), Some(v)) = (it.next(), it.next()) {
                    pairs.push((c, v));
                }
                self.piecewise(pairs)
            }
            _ => self.intern_raw(head, args).map(Value::Expr),
        }
    }

    /// Constructs a symbolic expression node with canonical `KeyId`-sorted keyword arguments (`SPEC.md` §3.1).
    pub fn app_with_kwargs(
        &mut self,
        head: HeadId,
        args: Vec<Value>,
        kwargs: Vec<(KeyId, Value)>,
    ) -> Result<Value, EvalError> {
        if kwargs.is_empty() {
            return self.app(head, args);
        }
        if head.0 < HeadId::FIRST_USER_HEAD {
            let first_key = self.resolve_key(kwargs[0].0).to_string();
            return Err(EvalError::UnknownKeywordArg { key: first_key });
        }
        self.intern_raw_with_kwargs(head, args, kwargs)
            .map(Value::Expr)
    }

    // --- Low-Level Hash-Consing Interner ---

    pub(crate) fn intern_raw(&mut self, head: HeadId, args: Vec<Value>) -> Result<ExprId, EvalError> {
        self.intern_raw_with_kwargs(head, args, Vec::new())
    }

    pub(crate) fn intern_raw_with_kwargs(
        &mut self,
        head: HeadId,
        args: Vec<Value>,
        mut kwargs: Vec<(KeyId, Value)>,
    ) -> Result<ExprId, EvalError> {
        let len = u16::try_from(args.len()).map_err(|_| EvalError::ArityLimitExceeded {
            found: args.len(),
            max: u16::MAX as usize,
        })?;
        let kw_len = u16::try_from(kwargs.len()).map_err(|_| EvalError::ArityLimitExceeded {
            found: kwargs.len(),
            max: u16::MAX as usize,
        })?;

        if kwargs.len() > 1 {
            kwargs.sort_by_key(|&(k, _)| k);
            for w in kwargs.windows(2) {
                if w[0].0 == w[1].0 {
                    let key_name = self.resolve_key(w[0].0).to_string();
                    return Err(EvalError::DuplicateKeywordArg { key: key_name });
                }
            }
        }

        let key = NodeKey { head, args, kwargs };
        if let Some(&existing_id) = self.intern.get(&key) {
            return Ok(existing_id);
        }

        let start = self.args_pool.len() as u32;
        let kw_start = if kw_len == 0 {
            0
        } else {
            self.kwargs_pool.len() as u32
        };
        let mut sym_bloom = 0u64;
        let mut max_child_depth = 0u16;
        let mut size = 1u32;
        let mut has_list = false;

        for &arg in &key.args {
            let (b, d, s) = self.value_metadata(arg);
            sym_bloom |= b;
            max_child_depth = max_child_depth.max(d);
            size = size.saturating_add(s);
            if matches!(arg, Value::List(_))
                || matches!(arg, Value::Expr(cid) if self.node(cid).has_list)
            {
                has_list = true;
            }
            self.args_pool.push(arg);
        }

        for &(kid, kv) in &key.kwargs {
            let (b, d, s) = self.value_metadata(kv);
            sym_bloom |= b;
            max_child_depth = max_child_depth.max(d);
            size = size.saturating_add(s);
            if matches!(kv, Value::List(_))
                || matches!(kv, Value::Expr(cid) if self.node(cid).has_list)
            {
                has_list = true;
            }
            self.kwargs_pool.push((kid, kv));
        }

        let raw_idx = (self.nodes.len() as u32)
            .checked_add(1)
            .and_then(NonZeroU32::new)
            .expect("DagArena capacity exceeded u32::MAX");
        let id = ExprId(raw_idx);

        self.nodes.push(ExprNode {
            head,
            args: ArgSpan { start, len },
            kwargs: KwargSpan {
                start: kw_start,
                len: kw_len,
            },
            depth: max_child_depth.saturating_add(1),
            size,
            has_list,
            sym_bloom,
        });
        self.intern.insert(key, id);
        Ok(id)
    }

    // --- Stack-Safe, DAG-Memoized Algebraic Pretty-Printer ---

    pub fn format_value(&self, root: Value) -> String {
        if !matches!(root, Value::Expr(_) | Value::List(_)) {
            return self.format_atom(root);
        }

        let mut expr_memo: HashMap<ExprId, String> = HashMap::new();
        let mut list_memo: HashMap<ListId, String> = HashMap::new();
        let mut stack: Vec<(Value, bool)> = vec![(root, false)];

        while let Some((val, expanded)) = stack.pop() {
            match val {
                Value::Expr(id) => {
                    if expr_memo.contains_key(&id) {
                        continue;
                    }
                    if !expanded {
                        stack.push((val, true));
                        for &(_, kv) in self.kwargs_of(id).iter().rev() {
                            if matches!(kv, Value::Expr(_) | Value::List(_)) {
                                stack.push((kv, false));
                            }
                        }
                        for &arg in self.args_of(id).iter().rev() {
                            if matches!(arg, Value::Expr(_) | Value::List(_)) {
                                stack.push((arg, false));
                            }
                        }
                    } else {
                        let rendered = self.format_expr_from_memo(id, &expr_memo, &list_memo);
                        expr_memo.insert(id, rendered);
                    }
                }
                Value::List(lid) => {
                    if list_memo.contains_key(&lid) {
                        continue;
                    }
                    let buf = &self.lists[lid.0 as usize].buffer;
                    if !expanded {
                        stack.push((val, true));
                        match buf {
                            ListBuffer::Generic(sb) => {
                                for &elem in sb.as_slice().iter().rev() {
                                    if matches!(elem, Value::Expr(_) | Value::List(_)) {
                                        stack.push((elem, false));
                                    }
                                }
                            }
                            ListBuffer::TensorGeneric(tb) => {
                                let mut leaves = Vec::new();
                                tb.for_each_logical(|&elem| {
                                    if matches!(elem, Value::Expr(_) | Value::List(_)) {
                                        leaves.push(elem);
                                    }
                                });
                                for elem in leaves.into_iter().rev() {
                                    stack.push((elem, false));
                                }
                            }
                            _ => {}
                        }
                    } else {
                        let formatted = self.format_logical_list(
                            LogicalVal::Val(val),
                            &expr_memo,
                            &list_memo,
                        );
                        list_memo.insert(lid, formatted);
                    }
                }
                _ => {}
            }
        }

        self.lookup_formatted(root, &expr_memo, &list_memo)
    }

    fn format_atom(&self, v: Value) -> String {
        match v {
            Value::Int(n) => n.to_string(),
            Value::Rational(r) => {
                if r.den == 1 {
                    r.num.to_string()
                } else {
                    format!("{}/{}", r.num, r.den)
                }
            }
            Value::Float(fl) => {
                let s = format!("{}", fl.get());
                if s.contains('.') || s.contains('e') || s.contains('E') || !fl.get().is_finite() {
                    s
                } else {
                    format!("{s}.0")
                }
            }
            Value::Bool(b) => b.to_string(),
            Value::Str(sid) => format!("{:?}", self.resolve_str(sid)),
            Value::Sym(sid) => self.sym_meta(sid).name.clone(),
            Value::Rule(rid) => format!("<rule:{}>", self.rule_name(rid)),
            Value::Builtin(bid) => format!("<builtin:{}>", bid.name()),
            Value::Expr(_) | Value::List(_) => unreachable!(),
        }
    }

    fn format_logical_list(
        &self,
        lv: LogicalVal<'_>,
        expr_memo: &HashMap<ExprId, String>,
        list_memo: &HashMap<ListId, String>,
    ) -> String {
        let len = self.logical_list_len(lv);
        let mut items = Vec::with_capacity(len);
        for idx0 in 0..len {
            let child = self.logical_list_child(lv, idx0);
            match child {
                LogicalVal::Val(v) => {
                    items.push(self.lookup_formatted(v, expr_memo, list_memo));
                }
                sub @ LogicalVal::TensorSubView { .. } => {
                    items.push(self.format_logical_list(sub, expr_memo, list_memo));
                }
            }
        }
        format!("[{}]", items.join(", "))
    }

    #[inline]
    fn lookup_formatted(
        &self,
        v: Value,
        expr_memo: &HashMap<ExprId, String>,
        list_memo: &HashMap<ListId, String>,
    ) -> String {
        match v {
            Value::Expr(id) => expr_memo[&id].clone(),
            Value::List(lid) => list_memo[&lid].clone(),
            _ => self.format_atom(v),
        }
    }

    fn needs_pow_parens(v: Value) -> bool {
        match v {
            Value::Expr(_) => true,
            Value::Rational(r) => r.den != 1 || r.num < 0,
            Value::Int(n) => n < 0,
            Value::Float(fl) => fl.get() < 0.0,
            _ => false,
        }
    }

    fn format_expr_from_memo(
        &self,
        id: ExprId,
        expr_memo: &HashMap<ExprId, String>,
        list_memo: &HashMap<ListId, String>,
    ) -> String {
        let node = self.node(id);
        let args = self.args_of(id);
        let kwargs = self.kwargs_of(id);
        match node.head {
            HeadId::ADD if kwargs.is_empty() => {
                let parts: Vec<String> = args
                    .iter()
                    .map(|&a| self.lookup_formatted(a, expr_memo, list_memo))
                    .collect();
                parts.join(" + ")
            }
            HeadId::MUL if kwargs.is_empty() => {
                let parts: Vec<String> = args
                    .iter()
                    .map(|&a| {
                        let s = self.lookup_formatted(a, expr_memo, list_memo);
                        if let Value::Expr(cid) = a {
                            if self.node(cid).head == HeadId::ADD {
                                return format!("({s})");
                            }
                        }
                        s
                    })
                    .collect();
                parts.join("*")
            }
            HeadId::POW if kwargs.is_empty() => {
                let b = args[0];
                let e = args[1];
                let b_raw = self.lookup_formatted(b, expr_memo, list_memo);
                let e_raw = self.lookup_formatted(e, expr_memo, list_memo);
                let b_str = if Self::needs_pow_parens(b) {
                    format!("({b_raw})")
                } else {
                    b_raw
                };
                let e_str = if Self::needs_pow_parens(e) {
                    format!("({e_raw})")
                } else {
                    e_raw
                };
                format!("{b_str}^{e_str}")
            }
            HeadId::INDEX if kwargs.is_empty() => {
                let idx_strs: Vec<String> = args[1..]
                    .iter()
                    .map(|&a| self.lookup_formatted(a, expr_memo, list_memo))
                    .collect();
                format!(
                    "{}[{}]",
                    self.lookup_formatted(args[0], expr_memo, list_memo),
                    idx_strs.join(", ")
                )
            }
            HeadId::RANGE if kwargs.is_empty() && args.len() == 2 => {
                let needs_range_parens = |v: Value| -> bool {
                    matches!(
                        v,
                        Value::Expr(cid)
                            if matches!(
                                self.node(cid).head,
                                HeadId::RANGE
                                    | HeadId::EQ
                                    | HeadId::NE
                                    | HeadId::LT
                                    | HeadId::LE
                                    | HeadId::GT
                                    | HeadId::GE
                            )
                    )
                };
                let l_raw = self.lookup_formatted(args[0], expr_memo, list_memo);
                let r_raw = self.lookup_formatted(args[1], expr_memo, list_memo);
                let l_s = if needs_range_parens(args[0]) {
                    format!("({l_raw})")
                } else {
                    l_raw
                };
                let r_s = if needs_range_parens(args[1]) {
                    format!("({r_raw})")
                } else {
                    r_raw
                };
                format!("{l_s}..{r_s}")
            }
            HeadId::END if kwargs.is_empty() && args.is_empty() => "end".to_string(),
            HeadId::PI if kwargs.is_empty() && args.is_empty() => "pi".to_string(),
            HeadId::PIECEWISE if kwargs.is_empty() && args.len().is_multiple_of(2) => {
                let mut arms = Vec::with_capacity(args.len() / 2);
                for &[c, v] in args.as_chunks::<2>().0 {
                    arms.push(format!(
                        "{} => {}",
                        self.lookup_formatted(c, expr_memo, list_memo),
                        self.lookup_formatted(v, expr_memo, list_memo)
                    ));
                }
                format!("piecewise([{}])", arms.join(", "))
            }
            head => {
                let name = self.head_name(head);
                let mut rendered: Vec<String> = Vec::with_capacity(args.len() + kwargs.len());
                for &a in args {
                    rendered.push(self.lookup_formatted(a, expr_memo, list_memo));
                }
                for &(kid, kv) in kwargs {
                    let kname = self.resolve_key(kid);
                    let vstr = self.lookup_formatted(kv, expr_memo, list_memo);
                    rendered.push(format!("{kname}: {vstr}"));
                }
                format!("{name}({})", rendered.join(", "))
            }
        }
    }
}

// ============================================================================
// 7. Unit Test Suite (Stage 1 + v0.2 Canonical kwargs, RuleSet Lists & chop)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milestone_hash_consing_and_ac_canonicalization() {
        let mut arena = DagArena::new();
        let a = arena.sym("a");
        let b = arena.sym("b");

        let b_plus_a = arena.add(b, a).unwrap();
        let a_plus_0 = arena.add(a, Value::int(0)).unwrap();
        let lhs = arena.add(b_plus_a, a_plus_0).unwrap();

        let two_a = arena.mul(Value::int(2), a).unwrap();
        let rhs = arena.add(two_a, b).unwrap();

        assert_eq!(lhs, rhs);
        assert_eq!(arena.format_value(lhs), "2*a + b");
    }

    #[test]
    fn canonical_kwargs_hash_consing_ordering_and_bloom() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");
        let h = arena.intern_head("h");
        let ka = arena.intern_key("a");
        let kb = arena.intern_key("b");

        // Spec §3.1: `h(x, a: 1, b: y)` and `h(x, b: y, a: 1)` hash-cons to the exact same `ExprId`!
        let e1 = arena
            .app_with_kwargs(h, vec![x], vec![(ka, Value::int(1)), (kb, y)])
            .unwrap();
        let e2 = arena
            .app_with_kwargs(h, vec![x], vec![(kb, y), (ka, Value::int(1))])
            .unwrap();
        assert_eq!(e1, e2);
        assert_eq!(arena.format_value(e1), "h(x, a: 1, b: y)");

        // Bloom filter & `contains_sym` include keyword argument values!
        let Value::Sym(yid) = y else { unreachable!() };
        assert!(arena.contains_sym(e1, yid));

        let Value::Expr(eid) = e1 else { unreachable!() };
        assert_eq!(arena.expr_kwarg(eid, ka), Some(Value::int(1)));
        assert_eq!(arena.expr_kwarg(eid, kb), Some(y));

        // Verify `total_cmp` strict ordering across `kwargs` and `Value::Rule`
        let e3 = arena
            .app_with_kwargs(h, vec![x], vec![(ka, Value::int(2)), (kb, y)])
            .unwrap();
        assert_eq!(arena.total_cmp(e1, e3), Ordering::Less);
        assert_eq!(arena.total_cmp(e3, e1), Ordering::Greater);
        let r = arena
            .compile_rule(Rule::new("id", Pat::var("z"), Rhs::var("z")))
            .unwrap();
        let lx = arena.make_list(vec![x]);
        assert_eq!(arena.total_cmp(e1, r), Ordering::Less);
        assert_eq!(arena.total_cmp(lx, r), Ordering::Less);

        // Duplicate keyword keys are rejected with `DuplicateKeywordArg`
        assert_eq!(
            arena.app_with_kwargs(h, vec![x], vec![(ka, Value::int(1)), (ka, Value::int(2))]),
            Err(EvalError::DuplicateKeywordArg { key: "a".into() })
        );
    }

    #[test]
    fn subtraction_cancellation_and_like_terms() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");

        let three_x = arena.mul(Value::int(3), x).unwrap();
        let e1 = arena.add(three_x, y).unwrap();
        let e2 = arena.add(x, y).unwrap();
        let diff = arena.sub(e1, e2).unwrap();

        let expected = arena.mul(Value::int(2), x).unwrap();
        assert_eq!(diff, expected);
        assert_eq!(arena.sub(x, x).unwrap(), Value::int(0));
    }

    #[test]
    fn strict_exact_zero_vs_inexact_float_zero_and_chop() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");

        assert_eq!(arena.mul(Value::int(0), x).unwrap(), Value::int(0));
        assert_eq!(arena.add(Value::int(0), x).unwrap(), x);
        assert_eq!(arena.mul(Value::int(0), Value::float(5.0)).unwrap(), Value::int(0));
        assert_eq!(arena.div(Value::int(0), Value::float(5.0)).unwrap(), Value::int(0));

        let float_zero_mul = arena.mul(Value::float(0.0), x).unwrap();
        assert_ne!(float_zero_mul, Value::int(0));
        assert_eq!(arena.format_value(float_zero_mul), "0.0*x");

        // `chop(1e-15 * x + 2.0, 1e-12)` -> `2.0` (exact 0 annihilates `x`!)
        let tiny_x = arena.mul(Value::float(1e-15), x).unwrap();
        let expr = arena.add(tiny_x, Value::float(2.0)).unwrap();
        assert_eq!(arena.chop(expr, 1e-12).unwrap(), Value::float(2.0));

        let float_zero_add = arena.add(Value::float(0.0), x).unwrap();
        assert_ne!(float_zero_add, x);
        assert_eq!(arena.format_value(float_zero_add), "0.0 + x");

        let f1 = arena.mul(Value::float(1.5), x).unwrap();
        let f_cancel = arena.sub(f1, f1).unwrap();
        assert_eq!(f_cancel, float_zero_mul);

        assert_eq!(Value::float(-0.0), Value::float(0.0));
    }

    #[test]
    fn numeric_tower_exact_rationals_and_float_contagion() {
        let mut arena = DagArena::new();

        let one_third = arena.div(Value::int(1), Value::int(3)).unwrap();
        let one_sixth = arena.div(Value::int(1), Value::int(6)).unwrap();
        let half = arena.add(one_third, one_sixth).unwrap();
        assert_eq!(half, Value::rational(1, 2).unwrap());

        let one = arena.add(half, half).unwrap();
        assert_eq!(one, Value::int(1));

        let inexact_one = arena.add(half, Value::float(0.5)).unwrap();
        assert_eq!(inexact_one, Value::float(1.0));

        assert_eq!(
            arena.div(Value::int(1), Value::int(0)),
            Err(EvalError::DivisionByZero)
        );
        let x = arena.sym("x");
        assert_eq!(
            arena.div(x, Value::int(0)),
            Err(EvalError::DivisionByZero)
        );
    }

    #[test]
    fn mul_exponent_merging_and_branch_cut_safety() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let p = arena.decl_sym("p", Domain::Positive);
        let half = Value::rational(1, 2).unwrap();

        let x2 = arena.pow(x, Value::int(2)).unwrap();
        let x3 = arena.pow(x, Value::int(3)).unwrap();
        let x5 = arena.mul(x2, x3).unwrap();
        assert_eq!(x5, arena.pow(x, Value::int(5)).unwrap());
        assert_eq!(arena.div(x, x).unwrap(), Value::int(1));

        let sqrt_x2 = arena.pow(x2, half).unwrap();
        assert_ne!(sqrt_x2, x);
        assert_eq!(arena.format_value(sqrt_x2), "(x^2)^(1/2)");

        let sqrt_x = arena.pow(x, half).unwrap();
        assert_eq!(arena.pow(sqrt_x, Value::int(2)).unwrap(), x);

        let p2 = arena.pow(p, Value::int(2)).unwrap();
        let sqrt_p2 = arena.pow(p2, half).unwrap();
        assert_eq!(sqrt_p2, p);

        assert!(matches!(
            arena.pow(Value::int(0), Value::int(0)),
            Err(EvalError::DomainError(_))
        ));
    }

    #[test]
    fn explicit_symbolic_eq_and_concrete_comparisons() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");

        let x2 = arena.pow(x, Value::int(2)).unwrap();
        let x2_plus_1 = arena.add(x2, Value::int(1)).unwrap();
        let eq1 = arena.eq_rel(x2_plus_1, Value::int(0)).unwrap();
        let eq2 = arena.eq_rel(Value::int(0), x2_plus_1).unwrap();
        assert_eq!(eq1, eq2);
        assert_eq!(arena.format_value(eq1), "Eq(0, 1 + x^2)");

        assert_eq!(
            arena.eq_rel(Value::int(4), Value::int(4)).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            arena.eq_rel(Value::int(4), Value::float(4.0)).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            arena.ne_rel(Value::int(4), Value::float(4.0)).unwrap(),
            Value::Bool(false)
        );
        assert!(arena.structural_eq(Value::int(4), Value::float(4.0)));

        assert!(!arena.concrete_lt(Value::int(1), Value::float(1.0)).unwrap());
        assert!(arena.concrete_le(Value::int(1), Value::float(1.0)).unwrap());
        assert_eq!(
            arena.lt_rel(Value::int(1), Value::float(1.0)).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            arena.ge_rel(Value::int(1), Value::float(1.0)).unwrap(),
            Value::Bool(true)
        );

        assert!(matches!(
            arena.concrete_lt(x, Value::int(0)),
            Err(EvalError::TypeError(_))
        ));
    }

    #[test]
    fn one_based_indexing_list_interning_and_node_view() {
        let mut arena = DagArena::new();
        let i = arena.sym("i");

        let list = arena.make_list(vec![Value::int(10), Value::int(20), Value::int(30)]);
        let list_dup = arena.make_list(vec![Value::int(10), Value::int(20), Value::int(30)]);
        assert_eq!(list, list_dup);

        let Value::List(lid) = list else {
            panic!("expected List");
        };
        assert!(matches!(arena.list_buffer(lid), ListBuffer::DenseInt(_)));

        assert_eq!(arena.index(list, Value::int(1)).unwrap(), Value::int(10));
        assert_eq!(arena.index(list, Value::int(3)).unwrap(), Value::int(30));
        let sliced = arena.list_slice_1based(lid, 2, 3).unwrap();
        let expected_slice = arena.make_list(vec![Value::int(20), Value::int(30)]);
        assert!(arena.structural_eq(sliced, expected_slice));
        // Verify zero-copy `SliceBuf` shares parent `Arc` with `offset == 1`!
        let Value::List(slid) = sliced else {
            panic!("expected List");
        };
        let (ListBuffer::DenseInt(parent_sb), ListBuffer::DenseInt(child_sb)) =
            (arena.list_buffer(lid), arena.list_buffer(slid))
        else {
            panic!("expected DenseInt");
        };
        assert!(Arc::ptr_eq(&parent_sb.data, &child_sb.data));
        assert_eq!(child_sb.offset, 1);
        assert_eq!(child_sb.len, 2);

        let promoted = arena.list_push(lid, i);
        let Value::List(plid) = promoted else {
            panic!("expected List");
        };
        assert!(matches!(arena.list_buffer(plid), ListBuffer::Generic(_)));
        assert_eq!(arena.index(promoted, Value::int(4)).unwrap(), i);

        let view = arena.node_view(promoted).unwrap();
        assert_eq!(view.head(&arena), HeadId::LIST);
        assert_eq!(view.len(&arena), 4);
        assert_eq!(view.arg_1based(&arena, 4).unwrap(), i);

        assert_eq!(
            arena.index(list, Value::int(0)),
            Err(EvalError::OneBasedIndexOutOfBounds { index: 0, len: 3 })
        );
        assert_eq!(
            arena.index(list, Value::int(4)),
            Err(EvalError::OneBasedIndexOutOfBounds { index: 4, len: 3 })
        );

        let v = arena.sym("v");
        let vi = arena.index(v, i).unwrap();
        assert_eq!(arena.format_value(vi), "v[i]");
    }

    #[test]
    fn bloom_filter_propagates_through_lists_and_collisions() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");
        let z = arena.sym("z");
        let i = arena.sym("i");

        let SymId(x_id) = match x {
            Value::Sym(s) => s,
            _ => unreachable!(),
        };
        let SymId(z_id) = match z {
            Value::Sym(s) => s,
            _ => unreachable!(),
        };

        let xy = arena.mul(x, y).unwrap();
        let sin_xy = arena.sin(xy).unwrap();
        let expr = arena.add(sin_xy, Value::int(3)).unwrap();
        assert!(arena.contains_sym(expr, SymId(x_id)));
        assert!(!arena.contains_sym(expr, SymId(z_id)));

        let list_xy = arena.make_list(vec![x, y]);
        let indexed = arena.index(list_xy, i).unwrap();
        assert!(arena.contains_sym(indexed, SymId(x_id)));
        assert!(!arena.contains_sym(indexed, SymId(z_id)));

        let mut collide = x;
        while match collide {
            Value::Sym(SymId(id)) => id < 64,
            _ => unreachable!(),
        } {
            collide = arena.sym("pad");
        }
        let Value::Sym(collide_id) = collide else {
            unreachable!();
        };
        assert_eq!(collide_id.0 & 63, x_id & 63);

        let mut dag = x;
        for _ in 0..30 {
            let f = arena.intern_head("f");
            dag = arena.app(f, vec![dag, dag]).unwrap();
        }
        assert!(arena.contains_sym(dag, SymId(x_id)));
        assert!(!arena.contains_sym(dag, collide_id));
    }

    #[test]
    fn regression_add_and_mul_reflatten_on_unit_cancellation() {
        let mut arena = DagArena::new();
        let a = arena.sym("a");
        let b = arena.sym("b");
        let u = arena.sym("u");
        let c = arena.sym("c");

        let a_plus_b = arena.add(a, b).unwrap();
        let two_ab = arena.mul(Value::int(2), a_plus_b).unwrap();
        let neg_ab = arena.neg(a_plus_b).unwrap();
        let sum = arena.add_many(vec![two_ab, neg_ab, a]).unwrap();
        let two_a = arena.mul(Value::int(2), a).unwrap();
        let expected_sum = arena.add(two_a, b).unwrap();
        assert_eq!(sum, expected_sum);

        let c_ab = arena.mul(c, a_plus_b).unwrap();
        assert_eq!(arena.format_value(c_ab), "c*(a + b)");
        let two_c_ab = arena.mul(Value::int(2), c_ab).unwrap();
        let neg_c_ab = arena.neg(c_ab).unwrap();
        assert_eq!(arena.add(two_c_ab, neg_c_ab).unwrap(), c_ab);

        let ab = arena.mul(a, b).unwrap();
        let one_minus_u = arena.sub(Value::int(1), u).unwrap();
        let p1 = arena.pow(ab, u).unwrap();
        let p2 = arena.pow(ab, one_minus_u).unwrap();
        let prod = arena.mul_many(vec![p1, p2, a]).unwrap();
        let a2 = arena.pow(a, Value::int(2)).unwrap();
        let expected_prod = arena.mul(a2, b).unwrap();
        assert_eq!(prod, expected_prod);

        let third = Value::rational(1, 3).unwrap();
        let y = arena.pow(a2, third).unwrap();
        let y_times_a = arena.mul(y, a).unwrap();
        let y_sq = arena.mul(y, y).unwrap();
        let assoc_lhs = arena.mul(y_times_a, y_sq).unwrap();
        let a3 = arena.pow(a, Value::int(3)).unwrap();
        assert_eq!(assoc_lhs, a3);
    }

    #[test]
    fn regression_exact_rational_and_mixed_float_total_order() {
        let arena = DagArena::new();

        let big = 1_i128 << 100;
        let r_small = Rational::new(big + 1, big + 2).unwrap();
        let r_large = Rational::new(big + 2, big + 3).unwrap();
        assert!(r_small < r_large);
        assert!(r_large > r_small);

        let p53 = 1_i128 << 53;
        let p52 = 1_i128 << 52;
        let r1 = Value::from_rational(Rational::new(p53 + 3, p53 + 1).unwrap());
        let r2 = Value::from_rational(Rational::new(p52 + 1, p52).unwrap());
        let f = Value::float(1.0 + f64::EPSILON);

        assert_eq!(arena.numeric_cmp(r1, r2), Some(Ordering::Less));
        assert_eq!(arena.numeric_cmp(r2, f), Some(Ordering::Equal));
        assert_eq!(arena.numeric_cmp(r1, f), Some(Ordering::Less));

        assert_eq!(arena.total_cmp(r1, r2), Ordering::Less);
        assert_eq!(arena.total_cmp(r2, f), Ordering::Less);
        assert_eq!(arena.total_cmp(r1, f), Ordering::Less);

        let i_above = Value::int((1_i64 << 53) + 1);
        let f_pow53 = Value::float((1_i64 << 53) as f64);
        assert!(arena.concrete_gt(i_above, f_pow53).unwrap());
    }

    #[test]
    fn regression_overflow_powers_app_routing_and_formatting() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");

        let promoted = arena.add(Value::int(i64::MAX), Value::int(1)).unwrap();
        assert!(promoted.is_exact_integer());
        assert_eq!(arena.format_value(promoted), "9223372036854775808");

        assert_eq!(
            arena.pow(Value::int(-1), Value::int(3_000_000_000)).unwrap(),
            Value::int(1)
        );
        assert_eq!(
            arena.pow(Value::int(-1), Value::int(3_000_000_001)).unwrap(),
            Value::int(-1)
        );
        assert_eq!(
            arena.pow(Value::int(2), Value::int(3_000_000_000)),
            Err(EvalError::IntegerOverflow)
        );

        assert_eq!(arena.app(HeadId::SIN, vec![Value::int(0)]).unwrap(), Value::int(0));
        assert_eq!(arena.app(HeadId::COS, vec![Value::int(0)]).unwrap(), Value::int(1));
        assert_eq!(arena.app(HeadId::EXP, vec![Value::int(0)]).unwrap(), Value::int(1));
        assert_eq!(arena.app(HeadId::LN, vec![Value::int(1)]).unwrap(), Value::int(0));
        assert_eq!(
            arena.app(HeadId::LT, vec![Value::int(2), Value::int(3)]).unwrap(),
            Value::Bool(true)
        );

        let neg2_pow_x = arena.pow(Value::int(-2), x).unwrap();
        assert_eq!(arena.format_value(neg2_pow_x), "(-2)^x");
        let inv_x = arena.div(Value::int(1), x).unwrap();
        assert_eq!(arena.format_value(inv_x), "x^(-1)");
    }
}
