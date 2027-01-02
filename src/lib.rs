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
pub(crate) mod bignum;
pub mod builtin;
pub mod docs;
pub mod eval;
pub mod lexer;
pub mod matcher;
pub mod parser;
pub mod pattern;
pub mod resolve;
pub mod rewrite;
pub mod stack;
pub mod tensor;

pub use ast::{format_diagnostic, CompileError, CompileWarning};
pub use bignum::{BigFloatVal, BigIntVal, BigRatVal, DEFAULT_BF_BITS, MAX_BF_BITS, MIN_BF_BITS};
pub use builtin::BuiltinId;
pub use docs::{
    all_doc_entries, builtin_doc, format_cli_doc, lookup_doc, prelude_doc,
    render_reference_markdown, DocCategory, DocEntry, DocLookup, SYNTAX_DOCS,
};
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
pub use stack::{with_large_stack, MAX_CALL_DEPTH, MAX_NESTING_DEPTH};
pub use tensor::{IndexArg, IndexSpec, ListBuffer, SliceBuf, StridedBuf, MAX_LIST_LEN};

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

/// Identifier for an interned arbitrary-precision integer (`BigIntVal`) outside `i64` range.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct BigIntId(pub u32);

/// Identifier for an interned reduced rational (`BigRatVal`) with `den > 1`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RatId(pub u32);

/// Identifier for an interned arbitrary-precision floating-point value (`BigFloatVal`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct BigFloatId(pub u32);

/// Identifier for a lexical recursive function binding slot (`fn name = ...`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct FnSlotId(pub u32);

/// Expression head identifier (built-in algebraic/relational ops + user-interned heads).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct HeadId(pub u32);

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
    pub const TAN: Self = Self(21);
    pub const ASIN: Self = Self(22);
    pub const ACOS: Self = Self(23);
    pub const ATAN: Self = Self(24);
    pub const ATAN2: Self = Self(25);
    pub const SINH: Self = Self(26);
    pub const COSH: Self = Self(27);
    pub const TANH: Self = Self(28);
    pub const ASINH: Self = Self(29);
    pub const ACOSH: Self = Self(30);
    pub const ATANH: Self = Self(31);
    pub const CBRT: Self = Self(32);
    pub const AGM: Self = Self(33);
    pub const FLOOR: Self = Self(34);
    pub const CEIL: Self = Self(35);
    pub const TRUNC: Self = Self(36);
    pub const ROUND: Self = Self(37);
    pub const MOD: Self = Self(38);
    pub const REM: Self = Self(39);

    pub const FIRST_USER_HEAD: u32 = 64;

    #[inline]
    pub fn is_ac(self) -> bool {
        matches!(self, Self::ADD | Self::MUL)
    }

    /// Binary heads whose two arguments are stored in canonical order, whichever way they were written.
    #[inline]
    pub fn is_symmetric(self) -> bool {
        matches!(self, Self::EQ | Self::NE | Self::AGM)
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
    /// User calls nested too deeply (`MAX_CALL_DEPTH`), or the evaluation stack is nearly used up.
    RecursionLimitExceeded {
        depth: usize,
    },
    /// A list, tensor or string would exceed `MAX_LIST_LEN` elements.
    SizeLimitExceeded {
        max: usize,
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
                "symbolic expression cannot be used as a concrete Bool condition; use `Piecewise` instead"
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
                "`Substitute` rule `{rule_name}` has an unpinned wildcard on LHS; prefix outer symbols with `^` (e.g. `^x => val`)"
            ),
            Self::UnboundFnSlot { name } => {
                write!(f, "recursive function slot `{name}` has not been bound yet")
            }
            Self::UnknownField { field } => {
                write!(
                    f,
                    "unknown field `.{field}` (expected `.head`, `.arguments`, or `.keywordArguments`)"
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
            Self::RecursionLimitExceeded { depth } => {
                write!(f, "recursion limit exceeded (call depth {depth})")
            }
            Self::SizeLimitExceeded { max } => {
                write!(f, "requested size exceeds the maximum of {max} elements")
            }
            Self::RewriteFailed(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for EvalError {}

// ============================================================================
// 3. Bit-Exact Hardware `f64` Wrapper (`Float64`)
// ============================================================================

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
// 4. Unified 16-Byte Runtime Value (`SPEC.md` §4.1)
// ============================================================================

/// Core runtime value in Cardinal (`SPEC.md` §4.1): strictly 16 bytes (`Copy + Eq + Hash`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Value {
    Int(i64),
    BigInt(BigIntId),
    Rational(RatId),
    Float(Float64),
    BigFloat(BigFloatId),
    Bool(bool),
    Str(StrId),
    Sym(SymId),
    Expr(ExprId),
    List(ListId),
    Rule(RuleId),
    Builtin(BuiltinId),
}

const _: () = assert!(std::mem::size_of::<Value>() == 16);
const _: () = assert!(std::mem::size_of::<Option<Value>>() == 16);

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
        matches!(
            self,
            Self::Int(_)
                | Self::BigInt(_)
                | Self::Rational(_)
                | Self::Float(_)
                | Self::BigFloat(_)
        )
    }

    #[inline]
    pub fn is_exact_number(self) -> bool {
        matches!(self, Self::Int(_) | Self::BigInt(_) | Self::Rational(_))
    }

    #[inline]
    pub fn is_exact_integer(self) -> bool {
        matches!(self, Self::Int(_) | Self::BigInt(_))
    }

    #[inline]
    pub fn is_inexact_float(self) -> bool {
        matches!(self, Self::Float(_) | Self::BigFloat(_))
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

/// Bit representing `sym` in the 64-bit `sym_bloom` filters.
#[inline]
fn sym_bloom_bit(sym: SymId) -> u64 {
    1u64 << (sym.0 & 63)
}

/// Textual output style used by `DagArena` value formatting.
#[derive(Copy, Clone, Eq, PartialEq)]
enum OutputStyle {
    /// Default human-readable value display (`format_value`, `ToString`).
    Display,
    /// Lossless parseable Cardinal surface syntax (`InputForm`).
    InputForm,
    /// Zero-sugar canonical `Head(arg1, ...)` M-expression (`FullForm`).
    FullForm,
}

impl OutputStyle {
    #[inline]
    fn is_full(self) -> bool {
        self == Self::FullForm
    }
}
/// Length to which `DagArena::format_value` abbreviates values that are too large to print.
const ABBREVIATED_LEN: usize = 1_000;

/// Pending output of the pretty-printer.
#[derive(Clone)]
enum FormatPiece<'a> {
    Text(&'a str),
    Owned(String),
    Val(Value),
    /// The elements of a list from this 0-based position on, and its closing delimiter.
    ListFrom(LogicalVal<'a>, usize),
    /// Multiplicative slice in `InputForm` (`first_pos_coeff * factors[..]`, partitioned into `num / den`).
    MulFactors {
        first_pos_coeff: Option<String>,
        factors: &'a [Value],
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

/// Zero-copy UTF-8 substring key sharing an `Arc<str>` buffer (`SPEC.md` §4.1).
#[derive(Clone, Debug)]
pub(crate) struct StrKey {
    pub(crate) data: Arc<str>,
    pub(crate) byte_offset: usize,
    pub(crate) byte_len: usize,
}

impl StrKey {
    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        &self.data[self.byte_offset..self.byte_offset + self.byte_len]
    }
}

impl PartialEq for StrKey {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for StrKey {}

impl Hash for StrKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl std::borrow::Borrow<str> for StrKey {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

/// Arena-interned UTF-8 string entry with `O(1)` ASCII indexing and lazy `O(1)` Unicode scalar (`char`) offsets.
pub(crate) struct StrEntry {
    pub(crate) key: StrKey,
    pub(crate) char_len: usize,
    /// Relative byte offsets `0..=char_len` for non-ASCII strings (`OnceLock` is untouched for pure ASCII).
    char_offsets: OnceLock<Box<[usize]>>,
}

impl StrEntry {
    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        self.key.as_str()
    }

    #[inline]
    pub(crate) fn is_ascii(&self) -> bool {
        self.key.byte_len == self.char_len
    }

    /// Maps 0-based inclusive-exclusive `char` bounds `[start_char0..end_char0_excl]` (`<= char_len`)
    /// to relative byte offsets `(rel_b0, rel_b1)` within `self.as_str()` in `O(1)` (amortized for UTF-8).
    pub(crate) fn char_byte_range_0based(
        &self,
        start_char0: usize,
        end_char0_excl: usize,
    ) -> (usize, usize) {
        debug_assert!(start_char0 <= end_char0_excl && end_char0_excl <= self.char_len);
        if self.is_ascii() {
            return (start_char0, end_char0_excl);
        }
        if start_char0 == end_char0_excl {
            return (0, 0);
        }
        if start_char0 == 0 && end_char0_excl == self.char_len {
            return (0, self.key.byte_len);
        }
        let offsets = self.char_offsets.get_or_init(|| {
            let s = self.as_str();
            let mut v = Vec::with_capacity(self.char_len + 1);
            for (b_idx, _) in s.char_indices() {
                v.push(b_idx);
            }
            v.push(s.len());
            v.into_boxed_slice()
        });
        (offsets[start_char0], offsets[end_char0_excl])
    }
}

pub struct DagArena {
    nodes: Vec<ExprNode>,
    args_pool: Vec<Value>,
    kwargs_pool: Vec<(KeyId, Value)>,
    intern: HashMap<NodeKey, ExprId>,
    syms: Vec<SymMeta>,
    pub(crate) lists: Vec<ListEntry>,
    list_intern: HashMap<Vec<Value>, ListId>,
    pub(crate) strings: Vec<StrEntry>,
    str_intern: HashMap<StrKey, StrId>,
    keys: Vec<String>,
    key_intern: HashMap<String, KeyId>,
    /// Heads interned by name alone, with no declared symbol behind them.
    user_heads: HashMap<String, HeadId>,
    /// Heads of applied symbols (`f(x)`), one per `SymId`, and the reverse mapping.
    sym_heads: HashMap<SymId, HeadId>,
    head_syms: HashMap<HeadId, SymId>,
    /// First symbol declared under each name.
    first_sym_named: HashMap<String, SymId>,
    head_names: HashMap<HeadId, String>,
    pub(crate) rules: Vec<Arc<CompiledRule>>,
    fn_slots: Vec<(String, Option<Value>)>,
    big_ints: Vec<BigIntVal>,
    bigint_intern: HashMap<BigIntVal, BigIntId>,
    rationals: Vec<BigRatVal>,
    rat_intern: HashMap<BigRatVal, RatId>,
    big_floats: Vec<BigFloatVal>,
    bigfloat_intern: HashMap<BigFloatVal, BigFloatId>,
    /// Current nesting of user `Rule` / ruleset calls (see `MAX_CALL_DEPTH`).
    call_depth: usize,
}

/// Lazy bottom-up traversal of a `piecewise` node: each guard is processed before its branch value, and
/// values behind a `false` guard (or after a `true` one) are never visited, so they cannot raise errors.
pub(crate) struct PiecewiseWalk {
    /// Flattened `[guard_1, value_1, guard_2, value_2, ...]` of the original node.
    args: Vec<Value>,
    next: usize,
    kept: Vec<(Value, Value)>,
}

pub(crate) enum PiecewiseStep {
    /// This child must be processed (and added to the memo) before advancing again.
    Need(Value),
    /// The processed live branches, ready for `DagArena::piecewise`.
    Done(Vec<(Value, Value)>),
}

impl PiecewiseWalk {
    pub(crate) fn new(args: &[Value]) -> Self {
        Self {
            args: args.to_vec(),
            next: 0,
            kept: Vec::with_capacity(args.len() / 2),
        }
    }

    pub(crate) fn advance(&mut self, memo: &HashMap<Value, Value>) -> PiecewiseStep {
        while let Some(&[guard, value]) = self.args.get(self.next..self.next + 2) {
            let Some(&new_guard) = memo.get(&guard) else {
                return PiecewiseStep::Need(guard);
            };
            if new_guard != Value::Bool(false) {
                let Some(&new_value) = memo.get(&value) else {
                    return PiecewiseStep::Need(value);
                };
                self.kept.push((new_guard, new_value));
                if new_guard == Value::Bool(true) {
                    break;
                }
            }
            self.next += 2;
        }
        let mut kept = std::mem::take(&mut self.kept);
        if kept.is_empty() {
            // Let `DagArena::piecewise` report that every guard was false.
            kept.push((Value::Bool(false), Value::Int(0)));
        }
        PiecewiseStep::Done(kept)
    }

    /// True if `kept` is exactly the original node's branches.
    pub(crate) fn is_unchanged(&self, arena: &DagArena, kept: &[(Value, Value)]) -> bool {
        kept.len() * 2 == self.args.len()
            && kept.iter().zip(self.args.chunks(2)).all(|(&(g, v), orig)| {
                arena.logical_eq(g, orig[0]) && arena.logical_eq(v, orig[1])
            })
    }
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
        head_names.insert(HeadId::MUL, "Multiply".into());
        head_names.insert(HeadId::POW, "Power".into());
        head_names.insert(HeadId::EQ, "Equal".into());
        head_names.insert(HeadId::NE, "Unequal".into());
        head_names.insert(HeadId::LT, "Less".into());
        head_names.insert(HeadId::LE, "LessEqual".into());
        head_names.insert(HeadId::GT, "Greater".into());
        head_names.insert(HeadId::GE, "GreaterEqual".into());
        head_names.insert(HeadId::SIN, "Sin".into());
        head_names.insert(HeadId::COS, "Cos".into());
        head_names.insert(HeadId::EXP, "Exp".into());
        head_names.insert(HeadId::LN, "Ln".into());
        head_names.insert(HeadId::INDEX, "Index".into());
        head_names.insert(HeadId::LIST, "List".into());
        head_names.insert(HeadId::RANGE, "Range".into());
        head_names.insert(HeadId::END, "end".into());
        head_names.insert(HeadId::PI, "Pi".into());
        head_names.insert(HeadId::ABS, "Abs".into());
        head_names.insert(HeadId::PIECEWISE, "Piecewise".into());
        head_names.insert(HeadId::TAN, "Tan".into());
        head_names.insert(HeadId::ASIN, "ArcSin".into());
        head_names.insert(HeadId::ACOS, "ArcCos".into());
        head_names.insert(HeadId::ATAN, "ArcTan".into());
        head_names.insert(HeadId::ATAN2, "ArcTan2".into());
        head_names.insert(HeadId::SINH, "Sinh".into());
        head_names.insert(HeadId::COSH, "Cosh".into());
        head_names.insert(HeadId::TANH, "Tanh".into());
        head_names.insert(HeadId::ASINH, "ArcSinh".into());
        head_names.insert(HeadId::ACOSH, "ArcCosh".into());
        head_names.insert(HeadId::ATANH, "ArcTanh".into());
        head_names.insert(HeadId::CBRT, "CubeRoot".into());
        head_names.insert(HeadId::AGM, "Agm".into());
        head_names.insert(HeadId::FLOOR, "Floor".into());
        head_names.insert(HeadId::CEIL, "Ceiling".into());
        head_names.insert(HeadId::TRUNC, "Truncate".into());
        head_names.insert(HeadId::ROUND, "Round".into());
        head_names.insert(HeadId::MOD, "Mod".into());
        head_names.insert(HeadId::REM, "Remainder".into());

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
            sym_heads: HashMap::new(),
            head_syms: HashMap::new(),
            first_sym_named: HashMap::new(),
            head_names,
            rules: Vec::new(),
            fn_slots: Vec::new(),
            big_ints: Vec::new(),
            bigint_intern: HashMap::new(),
            rationals: Vec::new(),
            rat_intern: HashMap::new(),
            big_floats: Vec::new(),
            bigfloat_intern: HashMap::new(),
            call_depth: 0,
        }
    }

    // --- Arbitrary-Precision Number Interning & Canonical Demotion (`SPEC.md` §4.1 & §4.4) ---

    /// Interns a `BigIntVal`, canonically demoting to `Value::Int(i64)` whenever in `i64` range.
    pub fn intern_bigint(&mut self, bi: BigIntVal) -> Value {
        if let Some(i) = bi.try_to_i64() {
            return Value::Int(i);
        }
        if let Some(&id) = self.bigint_intern.get(&bi) {
            return Value::BigInt(id);
        }
        let id = BigIntId(self.big_ints.len() as u32);
        self.big_ints.push(bi.clone());
        self.bigint_intern.insert(bi, id);
        Value::BigInt(id)
    }

    /// Interns a reduced `BigRatVal`, canonically demoting `den == 1` to `Int(i64)` or `BigInt(BigIntId)`.
    pub fn intern_rat(&mut self, r: BigRatVal) -> Value {
        if r.is_integer() {
            return self.intern_bigint(r.numerator_bigint());
        }
        if let Some(&id) = self.rat_intern.get(&r) {
            return Value::Rational(id);
        }
        let id = RatId(self.rationals.len() as u32);
        self.rationals.push(r.clone());
        self.rat_intern.insert(r, id);
        Value::Rational(id)
    }

    /// Interns a canonical `BigFloatVal` (`-0.0 -> +0.0`, `NaN` normalized, explicit `prec >= 2`).
    pub fn intern_bigfloat(&mut self, bf: BigFloatVal) -> Value {
        if let Some(&id) = self.bigfloat_intern.get(&bf) {
            return Value::BigFloat(id);
        }
        let id = BigFloatId(self.big_floats.len() as u32);
        self.big_floats.push(bf.clone());
        self.bigfloat_intern.insert(bf, id);
        Value::BigFloat(id)
    }

    #[inline]
    pub(crate) fn intern_exact(&mut self, ex: bignum::ExactOwned) -> Value {
        match ex {
            bignum::ExactOwned::Int(i) => Value::Int(i),
            bignum::ExactOwned::BigInt(bi) => self.intern_bigint(bi),
            bignum::ExactOwned::Rat(r) => self.intern_rat(r),
        }
    }

    #[inline]
    pub(crate) fn intern_inexact(&mut self, ix: bignum::InexactOwned) -> Value {
        match ix {
            bignum::InexactOwned::Float(f) => Value::float(f),
            bignum::InexactOwned::BigFloat(bf) => self.intern_bigfloat(bf),
        }
    }

    /// Constructs a canonical exact rational `num / den` (`den == 1` demotes to `Int`/`BigInt`).
    pub fn rational(&mut self, num: i128, den: i128) -> Result<Value, EvalError> {
        let r = BigRatVal::from_i128_pair(num, den)?;
        Ok(self.intern_rat(r))
    }

    /// Constructs a canonical integer from `i128` (`Int(i64)` when in range, else `BigInt`).
    pub fn int_from_i128(&mut self, n: i128) -> Value {
        if let Ok(i) = i64::try_from(n) {
            Value::Int(i)
        } else {
            self.intern_bigint(BigIntVal::from_i128(n))
        }
    }

    /// Parses an arbitrary-length ASCII decimal integer into `Int` or `BigInt`.
    pub fn parse_int_str(&mut self, clean: &str) -> Result<Value, EvalError> {
        if let Ok(i) = clean.parse::<i64>() {
            return Ok(Value::Int(i));
        }
        let bi = BigIntVal::parse_decimal(clean)
            .ok_or(EvalError::DomainError("invalid integer literal"))?;
        Ok(self.intern_bigint(bi))
    }

    /// Parses a decimal scientific string (`"0.1"`, `"1.25e-500"`) directly into a `BigFloat` at `prec` bits.
    pub fn bigfloat_from_str(&mut self, raw: &str, prec: u64) -> Result<Value, EvalError> {
        let bf = bignum::parse_decimal_bigfloat(raw, prec)?;
        Ok(self.intern_bigfloat(bf))
    }

    /// Converts a concrete number or decimal `Str` into a `BigFloat` at `prec` bits (`bf(val, bits: ... | digits: ...)`).
    pub fn bf_convert(&mut self, val: Value, prec: u64) -> Result<Value, EvalError> {
        let p = bignum::validate_prec_bits(prec)?;
        let bf = match val {
            Value::Int(n) => BigFloatVal::from_i64(n, p),
            Value::BigInt(id) => BigFloatVal::from_bigint(self.bigint_val(id), p),
            Value::Rational(id) => BigFloatVal::from_rat(self.rat_val(id), p),
            Value::Float(fl) => BigFloatVal::from_f64(fl.get(), p),
            Value::BigFloat(id) => {
                let existing = self.bigfloat_val(id);
                if existing.prec() == p {
                    return Ok(val);
                }
                if existing.prec() > p {
                    existing.round_to_prec(p)
                } else {
                    let mut raw = existing.inner().clone();
                    BigFloatVal::new(
                        {
                            if raw.is_finite() && raw != 0u32 {
                                raw.set_prec(p);
                            }
                            raw
                        },
                        p,
                    )
                }
            }
            Value::Str(sid) => {
                let s = self.resolve_str(sid).to_string();
                return self.bigfloat_from_str(&s, p);
            }
            Value::Sym(_) | Value::Expr(_) => {
                return Err(EvalError::TypeError(
                    "`BigFloat` expects a concrete number or decimal string; use `EvaluateBigFloat(expr, ...)` for symbolic expressions",
                ));
            }
            _ => {
                return Err(EvalError::TypeError(
                    "`BigFloat` expects a concrete number or decimal string",
                ));
            }
        };
        Ok(self.intern_bigfloat(bf))
    }

    /// Returns the bit precision of a floating-point value (`53` for `Float`, `p` for `BigFloat`).
    pub fn prec_bits(&self, val: Value) -> Result<u64, EvalError> {
        match val {
            Value::Float(_) => Ok(53),
            Value::BigFloat(id) => Ok(self.bigfloat_val(id).prec()),
            _ => Err(EvalError::TypeError(
                "`PrecisionBits` expects a floating-point value (`Float` or `BigFloat`)",
            )),
        }
    }

    #[inline]
    pub fn bigint_val(&self, id: BigIntId) -> &BigIntVal {
        &self.big_ints[id.0 as usize]
    }

    #[inline]
    pub fn rat_val(&self, id: RatId) -> &BigRatVal {
        &self.rationals[id.0 as usize]
    }

    #[inline]
    pub fn bigfloat_val(&self, id: BigFloatId) -> &BigFloatVal {
        &self.big_floats[id.0 as usize]
    }

    #[inline]
    pub(crate) fn num_ref(&self, v: Value) -> Option<bignum::NumRef<'_>> {
        match v {
            Value::Int(i) => Some(bignum::NumRef::Int(i)),
            Value::BigInt(id) => Some(bignum::NumRef::BigInt(self.bigint_val(id))),
            Value::Rational(id) => Some(bignum::NumRef::Rat(self.rat_val(id))),
            Value::Float(fl) => Some(bignum::NumRef::Float(fl.get())),
            Value::BigFloat(id) => Some(bignum::NumRef::BigFloat(self.bigfloat_val(id))),
            _ => None,
        }
    }

    #[inline]
    pub fn as_f64_lossy(&self, v: Value) -> Option<f64> {
        self.num_ref(v).map(bignum::exact_to_f64)
    }

    #[inline]
    pub fn is_inexact_zero(&self, v: Value) -> bool {
        match v {
            Value::Float(fl) => fl.get() == 0.0,
            Value::BigFloat(id) => self.bigfloat_val(id).is_zero(),
            _ => false,
        }
    }

    #[inline]
    pub fn is_nonfinite_inexact(&self, v: Value) -> bool {
        match v {
            Value::Float(fl) => !fl.get().is_finite(),
            Value::BigFloat(id) => !self.bigfloat_val(id).is_finite(),
            _ => false,
        }
    }

    #[inline]
    pub fn is_nan_val(&self, v: Value) -> bool {
        match v {
            Value::Float(fl) => fl.get().is_nan(),
            Value::BigFloat(id) => self.bigfloat_val(id).is_nan(),
            _ => false,
        }
    }

    // --- Symbol, String, Keyword Key & Head Declaration ---

    /// Declares a fresh lexical symbolic atom (`sym x` or `sym x: Domain`).
    pub fn decl_sym(&mut self, name: impl Into<String>, domain: Domain) -> Value {
        let id = SymId(self.syms.len() as u32);
        let name = name.into();
        if !self.first_sym_named.contains_key(&name) {
            self.first_sym_named.insert(name.clone(), id);
        }
        self.syms.push(SymMeta { name, domain });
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
        let char_len = if s.is_ascii() {
            s.len()
        } else {
            s.chars().count()
        };
        let data: Arc<str> = Arc::from(s);
        let key = StrKey {
            data,
            byte_offset: 0,
            byte_len: s.len(),
        };
        let id = StrId(self.strings.len() as u32);
        self.strings.push(StrEntry {
            key: key.clone(),
            char_len,
            char_offsets: OnceLock::new(),
        });
        self.str_intern.insert(key, id);
        Value::Str(id)
    }

    #[inline]
    pub fn resolve_str(&self, id: StrId) -> &str {
        self.strings[id.0 as usize].as_str()
    }

    /// Returns the number of Unicode scalar values (`char`) in `id` in `O(1)`.
    #[inline]
    pub fn str_char_len(&self, id: StrId) -> usize {
        self.strings[id.0 as usize].char_len
    }

    /// Returns the raw backing `Arc<str>` allocation pointer for `id` (used to verify zero-copy substring sharing).
    #[inline]
    pub fn str_backing_ptr(&self, id: StrId) -> *const u8 {
        self.strings[id.0 as usize].key.data.as_ptr()
    }

    /// Interns a zero-copy character-range substring `[start_char0 .. start_char0 + count_chars]`
    /// sharing `id`'s backing `Arc<str>` without copying bytes.
    pub(crate) fn intern_str_char_slice(
        &mut self,
        id: StrId,
        start_char0: usize,
        count_chars: usize,
    ) -> Value {
        if count_chars == 0 {
            return self.intern_str("");
        }
        if start_char0 == 0 && count_chars == self.strings[id.0 as usize].char_len {
            return Value::Str(id);
        }
        let (rel_b0, rel_b1) = self.strings[id.0 as usize]
            .char_byte_range_0based(start_char0, start_char0 + count_chars);
        let abs_b0 = self.strings[id.0 as usize].key.byte_offset + rel_b0;
        let sub_b_len = rel_b1 - rel_b0;
        if let Some(&existing) =
            self.str_intern
                .get(&self.strings[id.0 as usize].key.data[abs_b0..abs_b0 + sub_b_len])
        {
            return Value::Str(existing);
        }
        let data = Arc::clone(&self.strings[id.0 as usize].key.data);
        let key = StrKey {
            data,
            byte_offset: abs_b0,
            byte_len: sub_b_len,
        };
        let new_id = StrId(self.strings.len() as u32);
        self.strings.push(StrEntry {
            key: key.clone(),
            char_len: count_chars,
            char_offsets: OnceLock::new(),
        });
        self.str_intern.insert(key, new_id);
        Value::Str(new_id)
    }

    /// Interns a zero-copy relative UTF-8 byte-range substring `[rel_b0..rel_b1]` sharing `id`'s `Arc<str>`.
    pub(crate) fn intern_str_byte_slice(
        &mut self,
        id: StrId,
        rel_b0: usize,
        rel_b1: usize,
    ) -> Value {
        if rel_b0 == rel_b1 {
            return self.intern_str("");
        }
        let full_b_len = self.strings[id.0 as usize].key.byte_len;
        if rel_b0 == 0 && rel_b1 == full_b_len {
            return Value::Str(id);
        }
        let abs_b0 = self.strings[id.0 as usize].key.byte_offset + rel_b0;
        let sub_b_len = rel_b1 - rel_b0;
        if let Some(&existing) =
            self.str_intern
                .get(&self.strings[id.0 as usize].key.data[abs_b0..abs_b0 + sub_b_len])
        {
            return Value::Str(existing);
        }
        let is_ascii = self.strings[id.0 as usize].is_ascii();
        let sub_char_len = if is_ascii {
            sub_b_len
        } else {
            self.strings[id.0 as usize].key.data[abs_b0..abs_b0 + sub_b_len]
                .chars()
                .count()
        };
        let data = Arc::clone(&self.strings[id.0 as usize].key.data);
        let key = StrKey {
            data,
            byte_offset: abs_b0,
            byte_len: sub_b_len,
        };
        let new_id = StrId(self.strings.len() as u32);
        self.strings.push(StrEntry {
            key: key.clone(),
            char_len: sub_char_len,
            char_offsets: OnceLock::new(),
        });
        self.str_intern.insert(key, new_id);
        Value::Str(new_id)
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

    /// Interns or looks up a custom expression head by name.
    ///
    /// Resolves to the first symbol declared as `name`, or to a name-only head if there is none.
    /// Use `sym_head` when the symbol is known, since distinct symbols may share a name.
    pub fn intern_head(&mut self, name: &str) -> HeadId {
        if let Some(&sym) = self.first_sym_named.get(name) {
            return self.sym_head(sym);
        }
        if let Some(&id) = self.user_heads.get(name) {
            return id;
        }
        let id = self.alloc_user_head(name.to_string());
        self.user_heads.insert(name.to_string(), id);
        id
    }

    /// Head of `sym` applied as a symbolic function (`f(x)`), distinct for every `SymId`.
    pub fn sym_head(&mut self, sym: SymId) -> HeadId {
        if let Some(&id) = self.sym_heads.get(&sym) {
            return id;
        }
        let id = self.alloc_user_head(self.sym_meta(sym).name.clone());
        self.sym_heads.insert(sym, id);
        self.head_syms.insert(id, sym);
        id
    }

    fn alloc_user_head(&mut self, name: String) -> HeadId {
        let count = self.user_heads.len() + self.sym_heads.len();
        let id = HeadId(HeadId::FIRST_USER_HEAD + count as u32);
        self.head_names.insert(id, name);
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
        if matches!(callable, Value::Builtin(_)) {
            return matcher::call_callable_impl(self, callable, pos_args, kw_args);
        }
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(EvalError::RecursionLimitExceeded {
                depth: self.call_depth,
            });
        }
        self.check_stack()?;
        self.call_depth += 1;
        let res = matcher::call_callable_impl(self, callable, pos_args, kw_args);
        self.call_depth -= 1;
        res
    }

    /// Errors once recursive evaluation has nearly used up the stack set up by `with_large_stack`.
    #[inline]
    pub(crate) fn check_stack(&self) -> Result<(), EvalError> {
        if stack::stack_exhausted() {
            return Err(EvalError::RecursionLimitExceeded {
                depth: self.call_depth,
            });
        }
        Ok(())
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
            Value::Sym(sid) => (sym_bloom_bit(sid), 0, 1),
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
    ///
    /// A symbol occurs both as an atom (`f`) and as the head of an application (`f(x)`).
    pub fn contains_sym(&self, val: Value, target: SymId) -> bool {
        let bit = sym_bloom_bit(target);
        let target_head = self.sym_heads.get(&target).copied();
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
                        if Some(self.node(id).head) == target_head {
                            return true;
                        }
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
    /// - Concrete `List`/`Tensor*`/`Str` + concrete `Int` -> returns 1-based element, length-1 `Str`, or zero-copy row view.
    /// - Concrete `List`/`Tensor*`/`Str` + 1D integer `List` -> gather slice `xs[[3, 1, 3]]` / `s[[3, 1, 3]]`.
    /// - Symbolic `target` or symbolic `index` -> lifts cleanly to `Expr(Index(target, index))`.
    pub fn index(&mut self, target: Value, idx: Value) -> Result<Value, EvalError> {
        match (target, idx) {
            (Value::List(lid), Value::Int(i)) => self.list_get_1based(lid, i),
            (Value::List(lid), Value::List(idx_lid)) => self.list_gather_1based(lid, idx_lid),
            (Value::List(lid), Value::BigInt(bid)) => {
                let len = self.lists[lid.0 as usize].buffer.len();
                let clamped = if self.bigint_val(bid).is_negative() {
                    i64::MIN
                } else {
                    i64::MAX
                };
                Err(EvalError::OneBasedIndexOutOfBounds {
                    index: clamped,
                    len,
                })
            }
            (Value::Str(sid), Value::Int(i)) => self.str_get_1based(sid, i),
            (Value::Str(sid), Value::List(idx_lid)) => self.str_gather_1based(sid, idx_lid),
            (Value::Str(sid), Value::BigInt(bid)) => {
                let len = self.str_char_len(sid);
                let clamped = if self.bigint_val(bid).is_negative() {
                    i64::MIN
                } else {
                    i64::MAX
                };
                Err(EvalError::OneBasedIndexOutOfBounds {
                    index: clamped,
                    len,
                })
            }
            (
                _,
                Value::Float(_)
                | Value::BigFloat(_)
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
                Value::Sym(_) | Value::Expr(_) | Value::List(_) | Value::Str(_),
                Value::Sym(_) | Value::Expr(_) | Value::Int(_) | Value::BigInt(_),
            ) => self.intern_raw(HeadId::INDEX, vec![target, idx]).map(Value::Expr),
            _ => Err(EvalError::TypeError("value is not indexable")),
        }
    }

    // --- Exact Numeric Comparison & Total Term Ordering (Spec §5.2) ---

    pub fn numeric_cmp(&self, a: Value, b: Value) -> Option<Ordering> {
        let na = self.num_ref(a)?;
        let nb = self.num_ref(b)?;
        bignum::numeric_cmp(na, nb)
    }

    fn total_cmp_numbers(&self, a: Value, b: Value) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let na = self.num_ref(a).expect("expected numeric Value");
        let nb = self.num_ref(b).expect("expected numeric Value");
        bignum::total_cmp_num(na, nb)
    }

    /// Records a pair about to be compared, returning `false` if it was already compared (and found equal).
    /// Without this, subexpressions shared within a DAG are compared once per path leading to them.
    ///
    /// Only pairs containing lists are recorded: all others are equal only if identical.
    fn is_new_pair(
        &self,
        seen: &mut HashSet<(Value, Value)>,
        a: LogicalVal<'_>,
        b: LogicalVal<'_>,
    ) -> bool {
        let has_list = |v: Value| match v {
            Value::Expr(id) => self.node(id).has_list,
            Value::List(_) => true,
            _ => false,
        };
        match (a, b) {
            (LogicalVal::Val(va), LogicalVal::Val(vb)) if va != vb && has_list(va) && has_list(vb) => {
                seen.insert((va, vb))
            }
            _ => true,
        }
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
        let mut seen = HashSet::new();
        while let Some((la, lb)) = stack.pop() {
            if !self.is_new_pair(&mut seen, la, lb) {
                continue;
            }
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
                LogicalVal::Val(v) if v.is_number() => 0,
                LogicalVal::Val(Value::Bool(_)) => 1,
                LogicalVal::Val(Value::Str(_)) => 2,
                LogicalVal::Val(Value::Sym(_)) => 3,
                LogicalVal::Val(Value::Expr(_)) => 4,
                LogicalVal::Val(Value::List(_)) | LogicalVal::TensorSubView { .. } => 5,
                LogicalVal::Val(Value::Rule(_)) => 6,
                LogicalVal::Val(Value::Builtin(_)) => 7,
                LogicalVal::Val(_) => unreachable!(),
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
                (LogicalVal::Val(va), LogicalVal::Val(vb)) if va.is_number() && vb.is_number() => {
                    Ok(self.total_cmp_numbers(va, vb))
                }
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
        let mut seen = HashSet::new();
        while let Some((la, lb)) = stack.pop() {
            if !self.is_new_pair(&mut seen, la, lb) {
                continue;
            }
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

    // --- Core Numeric Arithmetic Helpers (`SPEC.md` §4.4) ---

    /// True if `v` is an exact `BigInt` or `Rational` outside the normal IEEE-754 `f64` range.
    pub(crate) fn is_exact_outside_f64(&self, v: Value) -> bool {
        match v {
            Value::BigInt(_) | Value::Rational(_) => {
                !self.as_f64_lossy(v).is_some_and(f64::is_normal)
            }
            _ => false,
        }
    }

    /// True if numeric grid generation (`range`, `linspace`) over `vals` can run in hardware `f64`.
    pub(crate) fn can_use_f64_grid(&self, vals: &[Value]) -> bool {
        vals.iter().all(|v| v.is_number())
            && vals.iter().any(|v| matches!(v, Value::Float(_)))
            && !vals
                .iter()
                .any(|&v| matches!(v, Value::BigFloat(_)) || self.is_exact_outside_f64(v))
    }

    /// True if an operation on numbers `a` and `b` must run in `BigFloat` arithmetic rather than `f64`.
    ///
    /// Besides `BigFloat` operands, this covers a `Float` combined with an exact number outside the normal
    /// `f64` range: converting `10^400` or `10^(-400)` to `f64` would turn it into `inf` or `0.0`.
    fn needs_bigfloat_op(&self, a: Value, b: Value) -> bool {
        match (a.is_exact_number(), b.is_exact_number()) {
            (true, true) => false,
            (true, false) => matches!(b, Value::BigFloat(_)) || self.is_exact_outside_f64(a),
            (false, true) => matches!(a, Value::BigFloat(_)) || self.is_exact_outside_f64(b),
            (false, false) => matches!(a, Value::BigFloat(_)) || matches!(b, Value::BigFloat(_)),
        }
    }

    pub fn add_numbers(&mut self, a: Value, b: Value) -> Result<Value, EvalError> {
        if let (Value::Int(x), Value::Int(y)) = (a, b) {
            if let Some(s) = x.checked_add(y) {
                return Ok(Value::Int(s));
            }
            return Ok(self.int_from_i128((x as i128) + (y as i128)));
        }
        if !a.is_number() || !b.is_number() {
            return Err(EvalError::TypeError("expected numeric values"));
        }
        if a.is_exact_number() && b.is_exact_number() {
            let ex = bignum::add_exact(self.num_ref(a).unwrap(), self.num_ref(b).unwrap());
            return Ok(self.intern_exact(ex));
        }
        if self.needs_bigfloat_op(a, b) {
            let ix = bignum::add_inexact_bf(self.num_ref(a).unwrap(), self.num_ref(b).unwrap());
            return Ok(self.intern_inexact(ix));
        }
        Ok(Value::float(
            self.as_f64_lossy(a).unwrap() + self.as_f64_lossy(b).unwrap(),
        ))
    }

    pub fn mul_numbers(&mut self, a: Value, b: Value) -> Result<Value, EvalError> {
        if a.is_exact_zero() || b.is_exact_zero() {
            let other = if a.is_exact_zero() { b } else { a };
            if !other.is_number() {
                return Err(EvalError::TypeError("expected numeric values"));
            }
            if self.is_nonfinite_inexact(other) {
                return Err(EvalError::DomainError(
                    "exact 0 multiplied by non-finite float is indeterminate",
                ));
            }
            return Ok(Value::Int(0));
        }

        if let (Value::Int(x), Value::Int(y)) = (a, b) {
            if let Some(p) = x.checked_mul(y) {
                return Ok(Value::Int(p));
            }
            return Ok(self.int_from_i128((x as i128) * (y as i128)));
        }
        if !a.is_number() || !b.is_number() {
            return Err(EvalError::TypeError("expected numeric values"));
        }
        if a.is_exact_number() && b.is_exact_number() {
            let ex = bignum::mul_exact(self.num_ref(a).unwrap(), self.num_ref(b).unwrap());
            return Ok(self.intern_exact(ex));
        }
        if self.needs_bigfloat_op(a, b) {
            let ix = bignum::mul_inexact_bf(self.num_ref(a).unwrap(), self.num_ref(b).unwrap());
            return Ok(self.intern_inexact(ix));
        }
        Ok(Value::float(
            self.as_f64_lossy(a).unwrap() * self.as_f64_lossy(b).unwrap(),
        ))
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
        if b.is_exact_zero() || self.is_inexact_zero(b) {
            return Err(EvalError::DivisionByZero);
        }
        if a.is_number() && b.is_number() {
            if a.is_exact_zero() {
                if self.is_nan_val(b) {
                    return Err(EvalError::DomainError("0 / NaN is undefined"));
                }
                return Ok(Value::Int(0));
            }
            if a.is_exact_number() && b.is_exact_number() {
                let ex = bignum::div_exact(self.num_ref(a).unwrap(), self.num_ref(b).unwrap())?;
                return Ok(self.intern_exact(ex));
            }
            if self.needs_bigfloat_op(a, b) {
                let ix =
                    bignum::div_inexact_bf(self.num_ref(a).unwrap(), self.num_ref(b).unwrap())?;
                return Ok(self.intern_inexact(ix));
            }
            return Ok(Value::float(
                self.as_f64_lossy(a).unwrap() / self.as_f64_lossy(b).unwrap(),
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
                    if self.is_nonfinite_inexact(v) {
                        return Err(EvalError::DomainError(
                            "exact 0 multiplied by non-finite float is indeterminate",
                        ));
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
            if self.is_inexact_zero(exp) {
                return Err(EvalError::DomainError("0^0.0 is undefined"));
            }
            if exp.is_number() {
                return match self.numeric_cmp(exp, Value::Int(0)) {
                    Some(Ordering::Less) => Err(EvalError::DivisionByZero),
                    Some(Ordering::Greater) => {
                        if exp.is_exact_number() {
                            Ok(Value::Int(0))
                        } else if let Value::BigFloat(id) = exp {
                            let p = self.bigfloat_val(id).prec();
                            Ok(self.intern_bigfloat(BigFloatVal::from_f64(0.0, p)))
                        } else {
                            Ok(Value::float(0.0))
                        }
                    }
                    Some(Ordering::Equal) => Err(EvalError::DomainError("0^0 is undefined")),
                    None => Err(EvalError::DomainError("0^NaN is undefined")),
                };
            }
        }

        if self.is_inexact_zero(base) {
            if exp.is_exact_zero() || self.is_inexact_zero(exp) {
                return Err(EvalError::DomainError("0.0^0 is undefined"));
            }
            if exp.is_number() {
                match self.numeric_cmp(exp, Value::Int(0)) {
                    Some(Ordering::Less) => return Err(EvalError::DivisionByZero),
                    None => return Err(EvalError::DomainError("0.0^NaN is undefined")),
                    _ => {}
                }
            }
        }

        if exp.is_exact_zero() {
            if self.is_nan_val(base) {
                return Err(EvalError::DomainError("NaN^0 is undefined"));
            }
            return Ok(Value::Int(1));
        }
        if exp.is_exact_one() {
            return Ok(base);
        }
        if base.is_exact_one() {
            if self.is_nan_val(exp) {
                return Err(EvalError::DomainError("1^NaN is undefined"));
            }
            return Ok(Value::Int(1));
        }

        if base.is_number() && exp.is_number() {
            if base.is_exact_number() && exp.is_exact_integer() {
                let ex = bignum::pow_exact_int_exp(
                    self.num_ref(base).unwrap(),
                    self.num_ref(exp).unwrap(),
                )?;
                return Ok(self.intern_exact(ex));
            }
            if let (true, Value::Rational(rid)) = (base.is_exact_number(), exp) {
                let root = bignum::try_exact_rational_pow(self.num_ref(base).unwrap(), self.rat_val(rid));
                if let Some(ex) = root {
                    return Ok(self.intern_exact(ex));
                }
            }
            if self.needs_bigfloat_op(base, exp) {
                let ix = bignum::pow_inexact_bf(
                    self.num_ref(base).unwrap(),
                    self.num_ref(exp).unwrap(),
                )?;
                return Ok(self.intern_inexact(ix));
            }
            if matches!(base, Value::Float(_)) || matches!(exp, Value::Float(_)) {
                let bf = self.as_f64_lossy(base).unwrap();
                let ef = self.as_f64_lossy(exp).unwrap();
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
                // `inner_x^inner_a` is then a positive real, whose principal power has no branch cut.
                let inner_is_positive = self.is_known_positive(inner_x) && self.is_known_real(inner_a);

                if b_is_exact_int || inner_is_positive {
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
            Value::BigInt(id) => self.bigint_val(id).is_positive(),
            Value::Rational(id) => self.rat_val(id).is_positive(),
            Value::Float(fl) => fl.get() > 0.0,
            Value::BigFloat(id) => self.bigfloat_val(id).is_positive(),
            Value::Sym(sid) => self.sym_meta(sid).domain == Domain::Positive,
            Value::Expr(id) => match self.node(id).head {
                HeadId::PI => true,
                HeadId::EXP | HeadId::COSH => self.is_known_real(self.args_of(id)[0]),
                HeadId::CBRT => self.is_known_positive(self.args_of(id)[0]),
                HeadId::AGM => {
                    let args = self.args_of(id);
                    self.is_known_positive(args[0]) && self.is_known_positive(args[1])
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
            Value::Int(_) | Value::BigInt(_) | Value::Rational(_) => true,
            Value::Float(fl) => !fl.get().is_nan(),
            Value::BigFloat(id) => !self.bigfloat_val(id).is_nan(),
            Value::Sym(sid) => matches!(
                self.sym_meta(sid).domain,
                Domain::Real | Domain::Positive | Domain::Integer
            ),
            Value::Expr(id) => match self.node(id).head {
                HeadId::PI => true,
                HeadId::SIN
                | HeadId::COS
                | HeadId::TAN
                | HeadId::ATAN
                | HeadId::SINH
                | HeadId::COSH
                | HeadId::TANH
                | HeadId::ASINH
                | HeadId::CBRT
                | HeadId::EXP
                | HeadId::ABS
                | HeadId::FLOOR
                | HeadId::CEIL
                | HeadId::TRUNC
                | HeadId::ROUND => self.is_known_real(self.args_of(id)[0]),
                HeadId::LN => self.is_known_positive(self.args_of(id)[0]),
                HeadId::ATAN2 | HeadId::MOD | HeadId::REM => {
                    let args = self.args_of(id);
                    self.is_known_real(args[0]) && self.is_known_real(args[1])
                }
                HeadId::AGM => {
                    let args = self.args_of(id);
                    self.is_known_positive(args[0]) && self.is_known_positive(args[1])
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

    /// `chop(expr, tol)` (`SPEC.md` §4.4): replaces floats (`Float` and `BigFloat`) with `|f| < tol` by exact `0`.
    pub fn chop(&mut self, root: Value, tol: f64) -> Result<Value, EvalError> {
        if tol < 0.0 || tol.is_nan() {
            return Err(EvalError::DomainError("`chop` tolerance must be >= 0"));
        }
        self.chop_value(root, Value::float(tol))
    }

    /// Generalized `chop` accepting any non-negative real numeric tolerance (`Float`, `BigFloat`, `Rational`, `Int`).
    pub fn chop_value(&mut self, root: Value, tol: Value) -> Result<Value, EvalError> {
        if !tol.is_number() {
            return Err(EvalError::TypeError("`chop` tolerance must be numeric"));
        }
        match self.numeric_cmp(tol, Value::Int(0)) {
            Some(Ordering::Less) | None => {
                return Err(EvalError::DomainError("`chop` tolerance must be >= 0"));
            }
            _ => {}
        }
        let tol_f64_opt = match tol {
            Value::Float(fl) => Some(fl.get()),
            _ => None,
        };

        enum ChopFrame {
            Visit(Value),
            Piecewise(Value, PiecewiseWalk),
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
                            let below = if let Some(tf) = tol_f64_opt {
                                fl.get().abs() < tf
                            } else {
                                self.numeric_cmp(Value::float(fl.get().abs()), tol)
                                    == Some(Ordering::Less)
                            };
                            memo.insert(cur, if below { Value::Int(0) } else { cur });
                        }
                        Value::BigFloat(bid) => {
                            let below = if !self.bigfloat_val(bid).is_finite() {
                                false
                            } else if let Some(tf) = tol_f64_opt {
                                self.bigfloat_val(bid).abs_lt_f64(tf)
                            } else {
                                let abs_v = self.abs(cur)?;
                                self.numeric_cmp(abs_v, tol) == Some(Ordering::Less)
                            };
                            memo.insert(cur, if below { Value::Int(0) } else { cur });
                        }
                        Value::Expr(id) if self.node(id).head == HeadId::PIECEWISE => {
                            let walk = PiecewiseWalk::new(self.args_of(id));
                            stack.push(ChopFrame::Piecewise(cur, walk));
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
                                let check_f = |arena: &DagArena, x: f64| -> bool {
                                    if let Some(tf) = tol_f64_opt {
                                        x.abs() < tf
                                    } else {
                                        arena.numeric_cmp(Value::float(x.abs()), tol)
                                            == Some(Ordering::Less)
                                    }
                                };
                                if !sb.as_slice().iter().any(|&x| check_f(self, x)) {
                                    memo.insert(cur, cur);
                                } else {
                                    let vals: Vec<Value> = sb
                                        .as_slice()
                                        .iter()
                                        .map(|&x| {
                                            if check_f(self, x) {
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
                                    let hit = if let Some(tf) = tol_f64_opt {
                                        x.abs() < tf
                                    } else {
                                        self.numeric_cmp(Value::float(x.abs()), tol)
                                            == Some(Ordering::Less)
                                    };
                                    if hit {
                                        any_chopped = true;
                                    }
                                });
                                if !any_chopped {
                                    memo.insert(cur, cur);
                                } else {
                                    let out = self.map_elements(cur, |arena, v| match v {
                                        Value::Float(fl) => {
                                            let hit = if let Some(tf) = tol_f64_opt {
                                                fl.get().abs() < tf
                                            } else {
                                                arena.numeric_cmp(
                                                    Value::float(fl.get().abs()),
                                                    tol,
                                                ) == Some(Ordering::Less)
                                            };
                                            Ok(if hit { Value::Int(0) } else { v })
                                        }
                                        other => Ok(other),
                                    })?;
                                    memo.insert(cur, out);
                                }
                            }
                            _ => {
                                let children = self.list_children_values(lid);
                                stack.push(ChopFrame::PostList(cur, children.clone()));
                                for c in children.into_iter().rev() {
                                    stack.push(ChopFrame::Visit(c));
                                }
                            }
                        },
                        atom => {
                            memo.insert(atom, atom);
                        }
                    }
                }
                ChopFrame::Piecewise(cur, mut walk) => match walk.advance(&memo) {
                    PiecewiseStep::Need(child) => {
                        stack.push(ChopFrame::Piecewise(cur, walk));
                        stack.push(ChopFrame::Visit(child));
                    }
                    PiecewiseStep::Done(kept) => {
                        let out = self.piecewise(kept)?;
                        memo.insert(cur, out);
                    }
                },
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

    /// Decides whether `a` and `b` are mathematically equal, or returns `None` if that is unknown.
    ///
    /// Numbers compare by value and lists element by element. Distinct symbols and expressions are
    /// undecided even without free symbols: `sqrt(2)*sqrt(3)` and `sqrt(6)` differ only in form.
    fn decide_eq(&self, a: Value, b: Value) -> Result<Option<bool>, EvalError> {
        let mut undecided = false;
        let mut seen = HashSet::new();
        let mut stack = vec![(LogicalVal::Val(a), LogicalVal::Val(b))];
        while let Some((la, lb)) = stack.pop() {
            if !self.is_new_pair(&mut seen, la, lb) {
                continue;
            }
            if let (LogicalVal::Val(va), LogicalVal::Val(vb)) = (la, lb) {
                if va.is_number() && vb.is_number() {
                    match self.numeric_cmp(va, vb) {
                        Some(Ordering::Equal) => continue,
                        Some(_) => return Ok(Some(false)),
                        None => return Err(EvalError::DomainError("comparison with NaN is undefined")),
                    }
                }
                if va == vb {
                    continue;
                }
                let is_symbolic = |v: Value| matches!(v, Value::Sym(_) | Value::Expr(_));
                if is_symbolic(va) || is_symbolic(vb) {
                    undecided |= !self.logical_eq(va, vb);
                    continue;
                }
                let (Value::List(ida), Value::List(idb)) = (va, vb) else {
                    return Ok(Some(false));
                };
                if let (ListBuffer::DenseInt(sa), ListBuffer::DenseInt(sb)) =
                    (self.list_buffer(ida), self.list_buffer(idb))
                {
                    if sa.as_slice() != sb.as_slice() {
                        return Ok(Some(false));
                    }
                    continue;
                }
            } else if [la, lb].iter().any(|lv| matches!(lv, LogicalVal::Val(v) if !matches!(v, Value::List(_)))) {
                // A matrix row against an atom: only a symbol or expression could stand for a list.
                if [la, lb].iter().any(|lv| matches!(lv, LogicalVal::Val(Value::Sym(_) | Value::Expr(_)))) {
                    undecided = true;
                    continue;
                }
                return Ok(Some(false));
            }
            let len = self.logical_list_len(la);
            if len != self.logical_list_len(lb) {
                return Ok(Some(false));
            }
            for i in (0..len).rev() {
                stack.push((self.logical_list_child(la, i), self.logical_list_child(lb, i)));
            }
        }
        Ok(if undecided { None } else { Some(true) })
    }

    pub fn eq_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        match self.decide_eq(lhs, rhs)? {
            Some(equal) => Ok(Value::Bool(equal)),
            None => self.intern_symmetric_rel(HeadId::EQ, lhs, rhs),
        }
    }

    pub fn ne_rel(&mut self, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        match self.decide_eq(lhs, rhs)? {
            Some(equal) => Ok(Value::Bool(!equal)),
            None => self.intern_symmetric_rel(HeadId::NE, lhs, rhs),
        }
    }

    fn intern_symmetric_rel(&mut self, head: HeadId, lhs: Value, rhs: Value) -> Result<Value, EvalError> {
        let (a, b) = if self.total_cmp(lhs, rhs) == Ordering::Greater {
            (rhs, lhs)
        } else {
            (lhs, rhs)
        };
        self.intern_raw(head, vec![a, b]).map(Value::Expr)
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

    fn eval_unary_elem(
        &mut self,
        head: HeadId,
        op: bignum::UnaryElemOp,
        x: Value,
    ) -> Result<Value, EvalError> {
        match x {
            Value::Float(fl) => op.eval_f64(fl.get()).map(Value::float),
            Value::BigFloat(id) => {
                let p = self.bigfloat_val(id).prec();
                let bf = op.eval_bf(self.bigfloat_val(id), p)?;
                Ok(self.intern_bigfloat(bf))
            }
            Value::Int(_) | Value::BigInt(_) | Value::Rational(_) | Value::Sym(_) | Value::Expr(_) => {
                self.intern_raw(head, vec![x]).map(Value::Expr)
            }
            _ => Err(EvalError::TypeError(
                "elementary math function expects a numeric or symbolic expression",
            )),
        }
    }

    pub fn sin(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::SIN, bignum::UnaryElemOp::Sin, x)
    }

    pub fn cos(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(1));
        }
        self.eval_unary_elem(HeadId::COS, bignum::UnaryElemOp::Cos, x)
    }

    pub fn tan(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::TAN, bignum::UnaryElemOp::Tan, x)
    }

    pub fn asin(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::ASIN, bignum::UnaryElemOp::Asin, x)
    }

    pub fn acos(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_one() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::ACOS, bignum::UnaryElemOp::Acos, x)
    }

    pub fn atan(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::ATAN, bignum::UnaryElemOp::Atan, x)
    }

    pub fn atan2(&mut self, y: Value, x: Value) -> Result<Value, EvalError> {
        if y.is_exact_zero() && x.is_exact_zero() {
            return Err(EvalError::DomainError("atan2(0, 0) is undefined"));
        }
        if y.is_exact_zero() && self.is_known_positive(x) {
            return Ok(Value::Int(0));
        }
        if y.is_number() && x.is_number() {
            if self.needs_bigfloat_op(y, x) {
                let ix =
                    bignum::atan2_inexact_bf(self.num_ref(y).unwrap(), self.num_ref(x).unwrap())?;
                return Ok(self.intern_inexact(ix));
            }
            if matches!(y, Value::Float(_)) || matches!(x, Value::Float(_)) {
                let fy = self.as_f64_lossy(y).unwrap();
                let fx = self.as_f64_lossy(x).unwrap();
                return bignum::atan2_f64(fy, fx).map(Value::float);
            }
        }
        let valid = |v: Value| v.is_number() || matches!(v, Value::Sym(_) | Value::Expr(_));
        if !valid(y) || !valid(x) {
            return Err(EvalError::TypeError(
                "`atan2` expects numeric or symbolic expressions",
            ));
        }
        self.intern_raw(HeadId::ATAN2, vec![y, x]).map(Value::Expr)
    }

    pub fn sinh(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::SINH, bignum::UnaryElemOp::Sinh, x)
    }

    pub fn cosh(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(1));
        }
        self.eval_unary_elem(HeadId::COSH, bignum::UnaryElemOp::Cosh, x)
    }

    pub fn tanh(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::TANH, bignum::UnaryElemOp::Tanh, x)
    }

    pub fn asinh(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::ASINH, bignum::UnaryElemOp::Asinh, x)
    }

    pub fn acosh(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_one() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::ACOSH, bignum::UnaryElemOp::Acosh, x)
    }

    pub fn atanh(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(0));
        }
        if x.is_exact_one() || x == Value::Int(-1) {
            return Err(EvalError::DomainError("atanh(±1) is undefined"));
        }
        self.eval_unary_elem(HeadId::ATANH, bignum::UnaryElemOp::Atanh, x)
    }

    pub fn exp(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Ok(Value::Int(1));
        }
        self.eval_unary_elem(HeadId::EXP, bignum::UnaryElemOp::Exp, x)
    }

    pub fn ln(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_zero() {
            return Err(EvalError::DomainError("ln(0) is undefined"));
        }
        if x.is_exact_one() {
            return Ok(Value::Int(0));
        }
        self.eval_unary_elem(HeadId::LN, bignum::UnaryElemOp::Ln, x)
    }

    /// Exact/numeric absolute value `abs(x)` (`SPEC.md` §2.3 & §4.4).
    pub fn abs(&mut self, x: Value) -> Result<Value, EvalError> {
        match x {
            Value::Int(n) => match n.checked_abs() {
                Some(a) => Ok(Value::Int(a)),
                None => Ok(self.int_from_i128(-(n as i128))),
            },
            Value::BigInt(id) => {
                if !self.bigint_val(id).is_negative() {
                    Ok(x)
                } else {
                    let pos = self.bigint_val(id).abs();
                    Ok(self.intern_bigint(pos))
                }
            }
            Value::Rational(id) => {
                if !self.rat_val(id).is_negative() {
                    Ok(x)
                } else {
                    let pos = self.rat_val(id).abs();
                    Ok(self.intern_rat(pos))
                }
            }
            Value::Float(fl) => {
                if fl.get().is_nan() {
                    Err(EvalError::DomainError("abs(NaN) is undefined"))
                } else {
                    Ok(Value::float(fl.get().abs()))
                }
            }
            Value::BigFloat(id) => {
                if self.bigfloat_val(id).is_nan() {
                    return Err(EvalError::DomainError("abs(NaN) is undefined"));
                }
                if !self.bigfloat_val(id).is_negative() {
                    return Ok(x);
                }
                let neg = self.bigfloat_val(id).negate();
                Ok(self.intern_bigfloat(neg))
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
        match x {
            Value::Float(fl) => return bignum::UnaryElemOp::Sqrt.eval_f64(fl.get()).map(Value::float),
            Value::BigFloat(id) => {
                let p = self.bigfloat_val(id).prec();
                let bf = bignum::UnaryElemOp::Sqrt.eval_bf(self.bigfloat_val(id), p)?;
                return Ok(self.intern_bigfloat(bf));
            }
            _ => {}
        }
        let half = self.rational(1, 2)?;
        self.pow(x, half)
    }

    /// Exact/symbolic/floating-point real cube root `cbrt(x)` (`SPEC.md` §4.4).
    pub fn cbrt(&mut self, x: Value) -> Result<Value, EvalError> {
        if x.is_exact_number() {
            if let Some(ex) = bignum::try_exact_cbrt(self.num_ref(x).unwrap()) {
                return Ok(self.intern_exact(ex));
            }
        }
        self.eval_unary_elem(HeadId::CBRT, bignum::UnaryElemOp::Cbrt, x)
    }

    /// Arithmetic-geometric mean `agm(x, y)` (`SPEC.md` §4.4).
    pub fn agm(&mut self, x: Value, y: Value) -> Result<Value, EvalError> {
        let valid = |v: Value| v.is_number() || matches!(v, Value::Sym(_) | Value::Expr(_));
        if !valid(x) || !valid(y) {
            return Err(EvalError::TypeError(
                "`agm` expects numeric or symbolic expressions",
            ));
        }
        if x.is_number() && y.is_number() {
            if self.needs_bigfloat_op(x, y) {
                let ix =
                    bignum::agm_inexact_bf(self.num_ref(x).unwrap(), self.num_ref(y).unwrap())?;
                return Ok(self.intern_inexact(ix));
            }
            if matches!(x, Value::Float(_)) || matches!(y, Value::Float(_)) {
                let fx = self.as_f64_lossy(x).unwrap();
                let fy = self.as_f64_lossy(y).unwrap();
                return bignum::agm_f64(fx, fy).map(Value::float);
            }
            if self.numeric_cmp(x, Value::Int(0)) == Some(Ordering::Less)
                || self.numeric_cmp(y, Value::Int(0)) == Some(Ordering::Less)
            {
                return Err(EvalError::DomainError(
                    "agm(x, y) for real inputs requires x >= 0 and y >= 0",
                ));
            }
            if x.is_exact_zero() || y.is_exact_zero() {
                return Ok(Value::Int(0));
            }
            if self.logical_eq(x, y) {
                return Ok(x);
            }
        } else {
            if (x.is_exact_zero() && self.is_known_positive(y))
                || (y.is_exact_zero() && self.is_known_positive(x))
            {
                return Ok(Value::Int(0));
            }
            if self.logical_eq(x, y) && self.is_known_positive(x) {
                return Ok(x);
            }
        }
        let (a, b) = if self.total_cmp(x, y) == Ordering::Greater {
            (y, x)
        } else {
            (x, y)
        };
        self.intern_raw(HeadId::AGM, vec![a, b]).map(Value::Expr)
    }

    /// True if `v` is statically known to be an integer (`Int`, `BigInt`, `sym k: Integer`, `floor(r)`, etc.).
    pub fn is_known_integer(&self, v: Value) -> bool {
        match v {
            Value::Int(_) | Value::BigInt(_) => true,
            Value::Sym(sid) => self.sym_meta(sid).domain == Domain::Integer,
            Value::Expr(id) => match self.node(id).head {
                HeadId::FLOOR | HeadId::CEIL | HeadId::TRUNC | HeadId::ROUND => {
                    self.is_known_real(self.args_of(id)[0])
                }
                HeadId::ADD | HeadId::MUL => {
                    self.args_of(id).iter().all(|&a| self.is_known_integer(a))
                }
                HeadId::POW => {
                    let args = self.args_of(id);
                    self.is_known_integer(args[0])
                        && args[1].is_exact_integer()
                        && self.numeric_cmp(args[1], Value::Int(0)) != Some(Ordering::Less)
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn eval_int_round(
        &mut self,
        head: HeadId,
        op: bignum::IntRoundOp,
        x: Value,
    ) -> Result<Value, EvalError> {
        if let Some(nr) = self.num_ref(x) {
            let ex = bignum::round_to_exact_int(op, nr)?;
            return Ok(self.intern_exact(ex));
        }
        if matches!(x, Value::Sym(_) | Value::Expr(_)) {
            if self.is_known_integer(x) {
                return Ok(x);
            }
            return self.intern_raw(head, vec![x]).map(Value::Expr);
        }
        Err(EvalError::TypeError(
            "rounding function expects a numeric or symbolic expression",
        ))
    }

    pub fn floor(&mut self, x: Value) -> Result<Value, EvalError> {
        self.eval_int_round(HeadId::FLOOR, bignum::IntRoundOp::Floor, x)
    }

    pub fn ceil(&mut self, x: Value) -> Result<Value, EvalError> {
        self.eval_int_round(HeadId::CEIL, bignum::IntRoundOp::Ceil, x)
    }

    pub fn trunc(&mut self, x: Value) -> Result<Value, EvalError> {
        self.eval_int_round(HeadId::TRUNC, bignum::IntRoundOp::Trunc, x)
    }

    pub fn round(&mut self, x: Value) -> Result<Value, EvalError> {
        self.eval_int_round(HeadId::ROUND, bignum::IntRoundOp::RoundNearestEven, x)
    }

    fn eval_mod_rem(
        &mut self,
        head: HeadId,
        kind: bignum::ModRemKind,
        x: Value,
        y: Value,
    ) -> Result<Value, EvalError> {
        if y.is_exact_zero() || self.is_inexact_zero(y) {
            return Err(EvalError::DivisionByZero);
        }
        if self.is_nonfinite_inexact(x) || self.is_nonfinite_inexact(y) {
            return Err(EvalError::DomainError(
                "`mod` / `rem` requires finite numeric or symbolic arguments",
            ));
        }
        if x.is_number() && y.is_number() {
            if x.is_exact_number() && y.is_exact_number() {
                let ex = bignum::mod_rem_exact(
                    kind,
                    self.num_ref(x).unwrap(),
                    self.num_ref(y).unwrap(),
                )?;
                return Ok(self.intern_exact(ex));
            }
            if self.needs_bigfloat_op(x, y) {
                let ix = bignum::mod_rem_inexact_bf(
                    kind,
                    self.num_ref(x).unwrap(),
                    self.num_ref(y).unwrap(),
                )?;
                return Ok(self.intern_inexact(ix));
            }
            let fx = self.as_f64_lossy(x).unwrap();
            let fy = self.as_f64_lossy(y).unwrap();
            return bignum::mod_rem_f64(kind, fx, fy).map(Value::float);
        }
        let valid = |v: Value| v.is_number() || matches!(v, Value::Sym(_) | Value::Expr(_));
        if !valid(x) || !valid(y) {
            return Err(EvalError::TypeError(
                "`mod` / `rem` expects numeric or symbolic expressions",
            ));
        }
        if x.is_exact_zero() && (y.is_exact_number() || self.is_known_positive(y)) {
            return Ok(Value::Int(0));
        }
        if y.is_exact_one() && self.is_known_integer(x) {
            return Ok(Value::Int(0));
        }
        self.intern_raw(head, vec![x, y]).map(Value::Expr)
    }

    /// Floored modulo `mod(x, y) = x - y * floor(x / y)` (`SPEC.md` §4.4).
    pub fn mod_op(&mut self, x: Value, y: Value) -> Result<Value, EvalError> {
        self.eval_mod_rem(HeadId::MOD, bignum::ModRemKind::Mod, x, y)
    }

    /// Truncated remainder `rem(x, y) = x - y * trunc(x / y)` (`SPEC.md` §4.4).
    pub fn rem_op(&mut self, x: Value, y: Value) -> Result<Value, EvalError> {
        self.eval_mod_rem(HeadId::REM, bignum::ModRemKind::Rem, x, y)
    }

    /// Extracts base-`base` digits of `|x|` into `[digits_list, exp]` (`SPEC.md` §4.4).
    pub fn real_digits(
        &mut self,
        x: Value,
        len_opt: Option<usize>,
        base: u64,
        at_opt: Option<i64>,
    ) -> Result<Value, EvalError> {
        let Some(nr) = self.num_ref(x) else {
            return Err(EvalError::TypeError(
                "`real_digits` expects a concrete number; evaluate symbolic expressions with `eval_bf` or `eval_f64` first",
            ));
        };
        let (digits_vec, exp_exact) = bignum::real_digits(nr, len_opt, base, at_opt)?;
        let digits_list = if digits_vec.is_empty() {
            self.make_list(Vec::new())
        } else {
            self.alloc_dense_int(SliceBuf::new(digits_vec))
        };
        let exp_val = self.intern_exact(exp_exact);
        Ok(self.make_list(vec![digits_list, exp_val]))
    }

    /// Reconstructs an exact `Int` / `BigInt` / `Rational` from `[d_1, ..., d_k]` or `[[d_1, ..., d_k], exp]`.
    pub fn from_digits(&mut self, spec: Value, base: u64) -> Result<Value, EvalError> {
        let Value::List(lid) = spec else {
            return Err(EvalError::TypeError(
                "`from_digits` expects a digit `List` or `[digits, exp]` pair",
            ));
        };
        let top_len = self.list_buffer(lid).len();
        let (digits_lid, exp_val_opt) = if top_len == 2 {
            let first = self.list_elem_0based(lid, 0);
            if let Value::List(dlid) = first {
                let second = self.list_elem_0based(lid, 1);
                (dlid, Some(second))
            } else {
                (lid, None)
            }
        } else {
            (lid, None)
        };

        let raw_items = self.list_children_values(digits_lid);
        let mut digits_u64 = Vec::with_capacity(raw_items.len());
        for dv in raw_items {
            match dv {
                Value::Int(i) => {
                    if i < 0 {
                        return Err(EvalError::DomainError(
                            "`from_digits` digits must be non-negative integers in `0..base`",
                        ));
                    }
                    digits_u64.push(i as u64);
                }
                Value::BigInt(bid) => {
                    if self.bigint_val(bid).is_negative() {
                        return Err(EvalError::DomainError(
                            "`from_digits` digits must be non-negative integers in `0..base`",
                        ));
                    }
                    // Exceeds i64::MAX >= base limit unless base > i64::MAX:
                    let u = self
                        .bigint_val(bid)
                        .try_to_usize()
                        .and_then(|v| u64::try_from(v).ok())
                        .ok_or(EvalError::DomainError(
                            "`from_digits` digit must be in `0..base`",
                        ))?;
                    digits_u64.push(u);
                }
                _ => {
                    return Err(EvalError::TypeError(
                        "`from_digits` digit list must contain only exact integers",
                    ));
                }
            }
        }

        let ex = match exp_val_opt {
            Some(ev) => {
                if !ev.is_exact_integer() {
                    return Err(EvalError::TypeError(
                        "`from_digits` exponent in `[digits, exp]` must be an exact integer",
                    ));
                }
                bignum::from_digits(&digits_u64, base, self.num_ref(ev))?
            }
            None => bignum::from_digits(&digits_u64, base, None)?,
        };
        Ok(self.intern_exact(ex))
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

    /// True if an index argument is a symbol-free expression such as `floor(pi)` or `1 + floor(pi)`,
    /// which numeric evaluation may reduce to an exact integer. Other indices are left untouched.
    fn is_constant_index_expr(&self, v: Value) -> bool {
        matches!(v, Value::Expr(id) if self.node(id).head != HeadId::RANGE)
            && self.value_bloom(v) == 0
    }

    /// Evaluates a symbol-free index expression, keeping integer arithmetic (`1 + floor(pi)`) exact
    /// while evaluating transcendental/rounding subexpressions via `eval_f64` (`None`) or `eval_bf` (`Some(bits)`).
    fn eval_index_arg(&mut self, a: Value, bf_bits: Option<u64>) -> Result<Value, EvalError> {
        if !self.is_constant_index_expr(a) {
            return Ok(a);
        }
        let candidate = self.eval_exact_int_or_inexact(a, bf_bits)?;
        Ok(if candidate.is_exact_integer() {
            candidate
        } else {
            a
        })
    }

    fn eval_exact_int_or_inexact(
        &mut self,
        v: Value,
        bf_bits: Option<u64>,
    ) -> Result<Value, EvalError> {
        self.check_stack()?;
        match v {
            Value::Int(_) | Value::BigInt(_) => Ok(v),
            Value::Expr(id) if self.kwargs_of(id).is_empty() => {
                let head = self.node(id).head;
                match head {
                    HeadId::ADD | HeadId::MUL | HeadId::MOD | HeadId::REM => {
                        let raw = self.args_of(id).to_vec();
                        let mut evaled = Vec::with_capacity(raw.len());
                        for child in raw {
                            evaled.push(self.eval_exact_int_or_inexact(child, bf_bits)?);
                        }
                        if evaled.iter().all(|x| x.is_exact_integer()) {
                            return self.app(head, evaled);
                        }
                    }
                    HeadId::POW => {
                        let raw = self.args_of(id).to_vec();
                        let b = self.eval_exact_int_or_inexact(raw[0], bf_bits)?;
                        let e = self.eval_exact_int_or_inexact(raw[1], bf_bits)?;
                        if b.is_exact_integer()
                            && e.is_exact_integer()
                            && self.numeric_cmp(e, Value::Int(0)) != Some(Ordering::Less)
                        {
                            return self.pow(b, e);
                        }
                    }
                    HeadId::PIECEWISE => {
                        let raw = self.args_of(id).to_vec();
                        let mut kept = Vec::new();
                        for &[cond, val] in raw.as_chunks::<2>().0 {
                            let c = match bf_bits {
                                None => self.eval_f64(cond)?,
                                Some(bits) => self.eval_bf(cond, bits)?,
                            };
                            if c == Value::Bool(false) {
                                continue;
                            }
                            let b = self.eval_exact_int_or_inexact(val, bf_bits)?;
                            if c == Value::Bool(true) && kept.is_empty() {
                                return Ok(b);
                            }
                            kept.push((c, b));
                            if c == Value::Bool(true) {
                                break;
                            }
                        }
                        if kept.is_empty() {
                            kept.push((Value::Bool(false), Value::Int(0)));
                        }
                        return self.piecewise(kept);
                    }
                    _ => {}
                }
                match bf_bits {
                    None => self.eval_f64(v),
                    Some(bits) => self.eval_bf(v, bits),
                }
            }
            _ => match bf_bits {
                None => self.eval_f64(v),
                Some(bits) => self.eval_bf(v, bits),
            },
        }
    }

    /// Coerces exact numbers, constants (`pi`), and exact math expressions (`sqrt(2)`, `sin(1)`)
    /// across DAGs, lists, and packed tensors to `Float(f64)` (`SPEC.md` §4.4).
    pub fn eval_f64(&mut self, root: Value) -> Result<Value, EvalError> {
        enum F64Frame {
            Visit(Value),
            Piecewise(Value, PiecewiseWalk),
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
                        Value::BigInt(id) => {
                            memo.insert(cur, Value::float(self.bigint_val(id).to_f64()));
                        }
                        Value::Rational(id) => {
                            memo.insert(cur, Value::float(self.rat_val(id).to_f64()));
                        }
                        Value::BigFloat(id) => {
                            memo.insert(cur, Value::float(self.bigfloat_val(id).to_f64()));
                        }
                        Value::Expr(id) => {
                            if self.node(id).head == HeadId::PI
                                && self.node(id).args.len == 0
                                && self.node(id).kwargs.len == 0
                            {
                                memo.insert(cur, Value::float(std::f64::consts::PI));
                            } else if self.node(id).head == HeadId::PIECEWISE {
                                let walk = PiecewiseWalk::new(self.args_of(id));
                                stack.push(F64Frame::Piecewise(cur, walk));
                            } else {
                                stack.push(F64Frame::PostExpr(cur, id));
                                for &(_, kv) in self.kwargs_of(id).iter().rev() {
                                    stack.push(F64Frame::Visit(kv));
                                }
                                let is_index = self.node(id).head == HeadId::INDEX;
                                for (i, &a) in self.args_of(id).iter().enumerate().rev() {
                                    if !is_index || i == 0 {
                                        stack.push(F64Frame::Visit(a));
                                    }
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
                                stack.push(F64Frame::PostList(cur, children.clone()));
                                for c in children.into_iter().rev() {
                                    stack.push(F64Frame::Visit(c));
                                }
                            }
                        },
                        atom => {
                            memo.insert(atom, atom);
                        }
                    }
                }
                F64Frame::Piecewise(cur, mut walk) => match walk.advance(&memo) {
                    PiecewiseStep::Need(child) => {
                        stack.push(F64Frame::Piecewise(cur, walk));
                        stack.push(F64Frame::Visit(child));
                    }
                    PiecewiseStep::Done(kept) => {
                        let out = self.piecewise(kept)?;
                        memo.insert(cur, out);
                    }
                },
                F64Frame::PostExpr(cur, id) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let head = self.node(id).head;
                    let orig_args = self.args_of(id).to_vec();
                    let orig_kwargs = self.kwargs_of(id).to_vec();
                    let mut new_args = Vec::with_capacity(orig_args.len());
                    for (i, a) in orig_args.into_iter().enumerate() {
                        new_args.push(if head == HeadId::INDEX && i > 0 {
                            // Indices stay exact: `x[1]` must not become `x[1.0]`.
                            self.eval_index_arg(a, None)?
                        } else {
                            memo[&a]
                        });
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

    /// Evaluates symbolic constants (`pi`) and exact subtrees in `malachite::Float` at `target_bits`
    /// precision using `target_bits + EVAL_BF_GUARD_BITS` internal guard bits before rounding the
    /// output to `target_bits` (`SPEC.md` §4.4; Stage 6+ Model C adaptive ball seam).
    pub fn eval_bf(&mut self, root: Value, target_bits: u64) -> Result<Value, EvalError> {
        let target_bits = bignum::validate_prec_bits(target_bits)?;
        let work_bits = target_bits.saturating_add(bignum::EVAL_BF_GUARD_BITS);

        enum BfFrame {
            Visit(Value),
            Piecewise(Value, PiecewiseWalk),
            PostExpr(Value, ExprId),
            PostList(Value, Vec<Value>),
        }

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut stack = vec![BfFrame::Visit(root)];

        while let Some(frame) = stack.pop() {
            match frame {
                BfFrame::Visit(cur) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    match cur {
                        Value::Int(n) => {
                            let bf = BigFloatVal::from_i64(n, work_bits);
                            memo.insert(cur, self.intern_bigfloat(bf));
                        }
                        Value::BigInt(id) => {
                            let bf = BigFloatVal::from_bigint(self.bigint_val(id), work_bits);
                            memo.insert(cur, self.intern_bigfloat(bf));
                        }
                        Value::Rational(id) => {
                            let bf = BigFloatVal::from_rat(self.rat_val(id), work_bits);
                            memo.insert(cur, self.intern_bigfloat(bf));
                        }
                        Value::Float(fl) => {
                            if target_bits < 53 {
                                let bf = BigFloatVal::from_f64(fl.get(), target_bits);
                                memo.insert(cur, self.intern_bigfloat(bf));
                            } else {
                                memo.insert(cur, cur);
                            }
                        }
                        Value::BigFloat(id) => {
                            if self.bigfloat_val(id).prec() > work_bits {
                                let rounded = self.bigfloat_val(id).round_to_prec(work_bits);
                                memo.insert(cur, self.intern_bigfloat(rounded));
                            } else {
                                memo.insert(cur, cur);
                            }
                        }
                        Value::Expr(id) => {
                            if self.node(id).head == HeadId::PI
                                && self.node(id).args.len == 0
                                && self.node(id).kwargs.len == 0
                            {
                                let bf = BigFloatVal::pi(work_bits);
                                memo.insert(cur, self.intern_bigfloat(bf));
                            } else if self.node(id).head == HeadId::PIECEWISE {
                                let walk = PiecewiseWalk::new(self.args_of(id));
                                stack.push(BfFrame::Piecewise(cur, walk));
                            } else {
                                stack.push(BfFrame::PostExpr(cur, id));
                                for &(_, kv) in self.kwargs_of(id).iter().rev() {
                                    stack.push(BfFrame::Visit(kv));
                                }
                                let is_index = self.node(id).head == HeadId::INDEX;
                                for (i, &a) in self.args_of(id).iter().enumerate().rev() {
                                    if !is_index || i == 0 {
                                        stack.push(BfFrame::Visit(a));
                                    }
                                }
                            }
                        }
                        Value::List(lid) => match &self.lists[lid.0 as usize].buffer {
                            ListBuffer::RuleSet(..) => {
                                memo.insert(cur, cur);
                            }
                            _ => {
                                let children = self.list_children_values(lid);
                                stack.push(BfFrame::PostList(cur, children.clone()));
                                for c in children.into_iter().rev() {
                                    stack.push(BfFrame::Visit(c));
                                }
                            }
                        },
                        atom => {
                            memo.insert(atom, atom);
                        }
                    }
                }
                BfFrame::Piecewise(cur, mut walk) => match walk.advance(&memo) {
                    PiecewiseStep::Need(child) => {
                        stack.push(BfFrame::Piecewise(cur, walk));
                        stack.push(BfFrame::Visit(child));
                    }
                    PiecewiseStep::Done(kept) => {
                        let out = self.piecewise(kept)?;
                        memo.insert(cur, out);
                    }
                },
                BfFrame::PostExpr(cur, id) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let head = self.node(id).head;
                    let orig_args = self.args_of(id).to_vec();
                    let orig_kwargs = self.kwargs_of(id).to_vec();
                    let mut new_args = Vec::with_capacity(orig_args.len());
                    for (i, a) in orig_args.into_iter().enumerate() {
                        new_args.push(if head == HeadId::INDEX && i > 0 {
                            // Indices stay exact: `x[1]` must not become `x[1.0]`.
                            self.eval_index_arg(a, Some(target_bits))?
                        } else {
                            memo[&a]
                        });
                    }
                    let mut new_kwargs = Vec::with_capacity(orig_kwargs.len());
                    for (k, v) in orig_kwargs {
                        new_kwargs.push((k, memo[&v]));
                    }
                    let out = self.app_with_kwargs(head, new_args, new_kwargs)?;
                    memo.insert(cur, out);
                }
                BfFrame::PostList(cur, orig) => {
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

        let work_val = memo[&root];
        self.round_guard_bigfloats(work_val, target_bits)
    }

    /// Rounds any `BigFloat` leaf with `prec > target_bits` (from guard-bit evaluation) down to `target_bits`.
    fn round_guard_bigfloats(&mut self, root: Value, target_bits: u64) -> Result<Value, EvalError> {
        enum RoundFrame {
            Visit(Value),
            Piecewise(Value, PiecewiseWalk),
            PostExpr(Value, ExprId),
            PostList(Value, Vec<Value>),
        }

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut stack = vec![RoundFrame::Visit(root)];
        while let Some(frame) = stack.pop() {
            match frame {
                RoundFrame::Visit(cur) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    match cur {
                        Value::BigFloat(id) => {
                            if self.bigfloat_val(id).prec() > target_bits {
                                let r = self.bigfloat_val(id).round_to_prec(target_bits);
                                memo.insert(cur, self.intern_bigfloat(r));
                            } else {
                                memo.insert(cur, cur);
                            }
                        }
                        Value::Expr(id) if self.node(id).head == HeadId::PIECEWISE => {
                            let walk = PiecewiseWalk::new(self.args_of(id));
                            stack.push(RoundFrame::Piecewise(cur, walk));
                        }
                        Value::Expr(id) => {
                            stack.push(RoundFrame::PostExpr(cur, id));
                            for &(_, kv) in self.kwargs_of(id).iter().rev() {
                                stack.push(RoundFrame::Visit(kv));
                            }
                            for &a in self.args_of(id).iter().rev() {
                                stack.push(RoundFrame::Visit(a));
                            }
                        }
                        Value::List(lid) => match &self.lists[lid.0 as usize].buffer {
                            ListBuffer::DenseInt(_)
                            | ListBuffer::DenseFloat(_)
                            | ListBuffer::TensorInt(_)
                            | ListBuffer::TensorFloat(_)
                            | ListBuffer::RuleSet(..) => {
                                memo.insert(cur, cur);
                            }
                            _ => {
                                let children = self.list_children_values(lid);
                                stack.push(RoundFrame::PostList(cur, children.clone()));
                                for c in children.into_iter().rev() {
                                    stack.push(RoundFrame::Visit(c));
                                }
                            }
                        },
                        atom => {
                            memo.insert(atom, atom);
                        }
                    }
                }
                RoundFrame::Piecewise(cur, mut walk) => match walk.advance(&memo) {
                    PiecewiseStep::Need(child) => {
                        stack.push(RoundFrame::Piecewise(cur, walk));
                        stack.push(RoundFrame::Visit(child));
                    }
                    PiecewiseStep::Done(kept) => {
                        let out = self.piecewise(kept)?;
                        memo.insert(cur, out);
                    }
                },
                RoundFrame::PostExpr(cur, id) => {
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
                        if ma != a {
                            changed = true;
                        }
                        new_args.push(ma);
                    }
                    let mut new_kwargs = Vec::with_capacity(orig_kwargs.len());
                    for (k, v) in orig_kwargs {
                        let mv = memo[&v];
                        if mv != v {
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
                RoundFrame::PostList(cur, orig) => {
                    if memo.contains_key(&cur) {
                        continue;
                    }
                    let mut changed = false;
                    let mut new_items = Vec::with_capacity(orig.len());
                    for it in orig {
                        let mit = memo[&it];
                        if mit != it {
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
                let (base, exp) = Self::pop_2("Power", args)?;
                self.pow(base, exp)
            }
            HeadId::EQ => {
                let (lhs, rhs) = Self::pop_2("Equal", args)?;
                self.eq_rel(lhs, rhs)
            }
            HeadId::NE => {
                let (lhs, rhs) = Self::pop_2("Unequal", args)?;
                self.ne_rel(lhs, rhs)
            }
            HeadId::LT => {
                let (lhs, rhs) = Self::pop_2("Less", args)?;
                self.lt_rel(lhs, rhs)
            }
            HeadId::LE => {
                let (lhs, rhs) = Self::pop_2("LessEqual", args)?;
                self.le_rel(lhs, rhs)
            }
            HeadId::GT => {
                let (lhs, rhs) = Self::pop_2("Greater", args)?;
                self.gt_rel(lhs, rhs)
            }
            HeadId::GE => {
                let (lhs, rhs) = Self::pop_2("GreaterEqual", args)?;
                self.ge_rel(lhs, rhs)
            }
            HeadId::SIN => {
                let x = Self::pop_1("Sin", args)?;
                self.sin(x)
            }
            HeadId::COS => {
                let x = Self::pop_1("Cos", args)?;
                self.cos(x)
            }
            HeadId::TAN => {
                let x = Self::pop_1("Tan", args)?;
                self.tan(x)
            }
            HeadId::ASIN => {
                let x = Self::pop_1("ArcSin", args)?;
                self.asin(x)
            }
            HeadId::ACOS => {
                let x = Self::pop_1("ArcCos", args)?;
                self.acos(x)
            }
            HeadId::ATAN => {
                let x = Self::pop_1("ArcTan", args)?;
                self.atan(x)
            }
            HeadId::ATAN2 => {
                let (y, x) = Self::pop_2("ArcTan2", args)?;
                self.atan2(y, x)
            }
            HeadId::SINH => {
                let x = Self::pop_1("Sinh", args)?;
                self.sinh(x)
            }
            HeadId::COSH => {
                let x = Self::pop_1("Cosh", args)?;
                self.cosh(x)
            }
            HeadId::TANH => {
                let x = Self::pop_1("Tanh", args)?;
                self.tanh(x)
            }
            HeadId::ASINH => {
                let x = Self::pop_1("ArcSinh", args)?;
                self.asinh(x)
            }
            HeadId::ACOSH => {
                let x = Self::pop_1("ArcCosh", args)?;
                self.acosh(x)
            }
            HeadId::ATANH => {
                let x = Self::pop_1("ArcTanh", args)?;
                self.atanh(x)
            }
            HeadId::EXP => {
                let x = Self::pop_1("Exp", args)?;
                self.exp(x)
            }
            HeadId::LN => {
                let x = Self::pop_1("Ln", args)?;
                self.ln(x)
            }
            HeadId::CBRT => {
                let x = Self::pop_1("CubeRoot", args)?;
                self.cbrt(x)
            }
            HeadId::AGM => {
                let (x, y) = Self::pop_2("Agm", args)?;
                self.agm(x, y)
            }
            HeadId::FLOOR => {
                let x = Self::pop_1("Floor", args)?;
                self.floor(x)
            }
            HeadId::CEIL => {
                let x = Self::pop_1("Ceiling", args)?;
                self.ceil(x)
            }
            HeadId::TRUNC => {
                let x = Self::pop_1("Truncate", args)?;
                self.trunc(x)
            }
            HeadId::ROUND => {
                let x = Self::pop_1("Round", args)?;
                self.round(x)
            }
            HeadId::MOD => {
                let (x, y) = Self::pop_2("Mod", args)?;
                self.mod_op(x, y)
            }
            HeadId::REM => {
                let (x, y) = Self::pop_2("Remainder", args)?;
                self.rem_op(x, y)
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
                        head: "Pi",
                        expected: 0,
                        found: args.len(),
                    });
                }
                Ok(self.pi())
            }
            HeadId::ABS => {
                let x = Self::pop_1("Abs", args)?;
                self.abs(x)
            }
            HeadId::PIECEWISE => {
                if args.is_empty() || !args.len().is_multiple_of(2) {
                    return Err(EvalError::ArityError {
                        head: "Piecewise",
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
        let mut sym_bloom = self.head_syms.get(&head).map_or(0, |&s| sym_bloom_bit(s));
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

    // --- Stack-Safe, Size-Limited `Display`, `InputForm` & `FullForm` Formatters ---

    /// Formats `root` for default display, abbreviating output over `MAX_LIST_LEN` bytes to `...`.
    pub fn format_value(&self, root: Value) -> String {
        self.try_format_value(root)
            .unwrap_or_else(|_| self.abbreviate_value_mode(root, OutputStyle::Display))
    }

    /// Formats `root` in readable, lossless parseable `InputForm`, abbreviating oversized output to `...`.
    pub fn format_input_form(&self, root: Value) -> String {
        self.try_format_input_form(root)
            .unwrap_or_else(|_| self.abbreviate_value_mode(root, OutputStyle::InputForm))
    }

    /// Formats `root` in zero-sugar canonical `FullForm`, abbreviating oversized output to `...`.
    pub fn format_full_form(&self, root: Value) -> String {
        self.try_format_full_form(root)
            .unwrap_or_else(|_| self.abbreviate_value_mode(root, OutputStyle::FullForm))
    }

    fn abbreviate_value_mode(&self, root: Value, style: OutputStyle) -> String {
        let mut out = String::new();
        self.write_value_mode(&mut out, root, ABBREVIATED_LEN, style, false);
        let mut cut = ABBREVIATED_LEN.min(out.len());
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("...");
        out
    }

    /// Formats `root` for default display, or fails with `SizeLimitExceeded` if over `MAX_LIST_LEN` bytes.
    pub fn try_format_value(&self, root: Value) -> Result<String, EvalError> {
        self.try_format_mode(root, OutputStyle::Display, false, MAX_LIST_LEN)
    }

    /// Formats `root` in lossless `InputForm`, or fails with `SizeLimitExceeded` if over `MAX_LIST_LEN` bytes.
    pub fn try_format_input_form(&self, root: Value) -> Result<String, EvalError> {
        self.try_format_mode(root, OutputStyle::InputForm, false, MAX_LIST_LEN)
    }

    /// Formats `root` in canonical `FullForm`, or fails with `SizeLimitExceeded` if over `MAX_LIST_LEN` bytes.
    pub fn try_format_full_form(&self, root: Value) -> Result<String, EvalError> {
        self.try_format_mode(root, OutputStyle::FullForm, false, MAX_LIST_LEN)
    }

    fn try_format_mode(
        &self,
        root: Value,
        style: OutputStyle,
        pin_syms: bool,
        max_len: usize,
    ) -> Result<String, EvalError> {
        let too_long = EvalError::SizeLimitExceeded { max: MAX_LIST_LEN };
        if self.value_size(root) as usize > max_len {
            return Err(too_long);
        }
        let mut out = String::new();
        if self.write_value_mode(&mut out, root, max_len, style, pin_syms) {
            Ok(out)
        } else {
            Err(too_long)
        }
    }

    /// Appends the text of `root` to `out`. Stops early and returns `false` once `out` exceeds `max_len`.
    fn write_value_mode(
        &self,
        out: &mut String,
        root: Value,
        max_len: usize,
        style: OutputStyle,
        pin_syms: bool,
    ) -> bool {
        let full_form = style.is_full();
        let mut stack = vec![FormatPiece::Val(root)];
        while let Some(piece) = stack.pop() {
            match piece {
                FormatPiece::Text(text) => out.push_str(text),
                FormatPiece::Owned(text) => out.push_str(&text),
                FormatPiece::Val(Value::Expr(id)) => {
                    let start = stack.len();
                    if full_form {
                        self.push_full_form_expr_pieces(id, pin_syms, &mut stack);
                    } else {
                        self.push_input_form_expr_pieces(id, pin_syms, &mut stack);
                    }
                    stack[start..].reverse();
                }
                FormatPiece::Val(list @ Value::List(_)) => {
                    stack.push(FormatPiece::ListFrom(LogicalVal::Val(list), 0));
                }
                FormatPiece::Val(Value::Rule(rid)) => {
                    let rem = max_len.saturating_sub(out.len());
                    if !self.write_rule_mode(out, rid, rem, style) {
                        return false;
                    }
                }
                FormatPiece::Val(atom) => {
                    out.push_str(&self.format_atom_mode(atom, style, pin_syms));
                }
                FormatPiece::MulFactors {
                    first_pos_coeff,
                    factors,
                } => {
                    let start = stack.len();
                    self.push_mul_factors_pieces(first_pos_coeff, factors, &mut stack);
                    stack[start..].reverse();
                }
                FormatPiece::ListFrom(list, start) => {
                    if start == 0 {
                        out.push_str(if full_form { "List(" } else { "[" });
                    }
                    let len = self.logical_list_len(list);
                    let mut next = start;
                    let mut nested = None;
                    while next < len && nested.is_none() && out.len() <= max_len {
                        if next > 0 {
                            out.push_str(", ");
                        }
                        let child = self.logical_list_child(list, next);
                        next += 1;
                        match child {
                            LogicalVal::Val(v @ (Value::Expr(_) | Value::List(_) | Value::Rule(_))) => {
                                nested = Some(FormatPiece::Val(v));
                            }
                            LogicalVal::Val(atom) => {
                                out.push_str(&self.format_atom_mode(atom, style, pin_syms));
                            }
                            row @ LogicalVal::TensorSubView { .. } => {
                                nested = Some(FormatPiece::ListFrom(row, 0));
                            }
                        }
                    }
                    if let Some(nested) = nested {
                        stack.push(FormatPiece::ListFrom(list, next));
                        stack.push(nested);
                    } else {
                        out.push(if full_form { ')' } else { ']' });
                    }
                }
            }
            if out.len() > max_len {
                return false;
            }
        }
        true
    }

    fn format_f64_literal(v: f64) -> String {
        let s = format!("{v}");
        if s.contains('.') || s.contains('e') || s.contains('E') || !v.is_finite() {
            s
        } else {
            format!("{s}.0")
        }
    }

    fn format_atom_mode(&self, v: Value, style: OutputStyle, pin_syms: bool) -> String {
        match v {
            Value::Int(n) => n.to_string(),
            Value::BigInt(id) => self.bigint_val(id).to_string(),
            Value::Rational(id) => {
                if style.is_full() {
                    self.rat_val(id).format_full_form()
                } else {
                    self.rat_val(id).to_string()
                }
            }
            Value::Float(fl) => Self::format_f64_literal(fl.get()),
            Value::BigFloat(id) => {
                let bf = self.bigfloat_val(id);
                match style {
                    OutputStyle::FullForm => bf.format_full_form(),
                    OutputStyle::InputForm => bf.format_input_form(),
                    OutputStyle::Display => {
                        if bf.is_finite() {
                            bf.to_string()
                        } else {
                            bf.format_full_form()
                        }
                    }
                }
            }
            Value::Bool(b) => b.to_string(),
            Value::Str(sid) => format!("{:?}", self.resolve_str(sid)),
            Value::Sym(sid) => {
                let name = &self.sym_meta(sid).name;
                if pin_syms {
                    format!("^{name}")
                } else {
                    name.clone()
                }
            }
            Value::Builtin(bid) => bid.name().to_string(),
            Value::Rule(_) | Value::Expr(_) | Value::List(_) => unreachable!(),
        }
    }

    /// True if `v` prints with one of the infix `operators` in `InputForm`.
    fn prints_infix(&self, v: Value, operators: &[HeadId]) -> bool {
        match v {
            Value::Expr(id) => {
                self.kwargs_of(id).is_empty() && operators.contains(&self.node(id).head)
            }
            _ => false,
        }
    }

    fn is_neg_exact_int(&self, v: Value) -> bool {
        match v {
            Value::Int(n) => n < 0,
            Value::BigInt(id) => self.bigint_val(id).is_negative(),
            _ => false,
        }
    }

    fn abs_exact_int_str(&self, v: Value) -> String {
        match v {
            Value::Int(n) => (-(n as i128)).to_string(),
            Value::BigInt(id) => self.bigint_val(id).abs().to_string(),
            _ => unreachable!(),
        }
    }

    fn neg_number_abs_str(&self, v: Value) -> Option<String> {
        match v {
            Value::Int(n) if n < 0 => Some((-(n as i128)).to_string()),
            Value::BigInt(id) if self.bigint_val(id).is_negative() => {
                Some(self.bigint_val(id).abs().to_string())
            }
            Value::Rational(id) if self.rat_val(id).is_negative() => {
                Some(self.rat_val(id).abs().to_string())
            }
            Value::Float(fl) if fl.get() < 0.0 => Some(Self::format_f64_literal(-fl.get())),
            Value::BigFloat(id) if self.bigfloat_val(id).is_negative() => {
                let bf = self.bigfloat_val(id);
                if bf.is_finite() {
                    Some(bf.negate().to_string())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn needs_pow_parens(&self, v: Value) -> bool {
        match v {
            Value::Expr(_) | Value::Rational(_) => true,
            Value::Int(n) => n < 0,
            Value::BigInt(id) => self.bigint_val(id).is_negative(),
            Value::Float(fl) => fl.get() < 0.0,
            Value::BigFloat(id) => self.bigfloat_val(id).is_negative(),
            _ => false,
        }
    }

    fn needs_den_parens(&self, v: Value) -> bool {
        match v {
            Value::Rational(_) => true,
            Value::Int(n) => n < 0,
            Value::BigInt(id) => self.bigint_val(id).is_negative(),
            Value::Float(fl) => fl.get() < 0.0,
            Value::BigFloat(id) => self.bigfloat_val(id).is_negative(),
            Value::Expr(id) if self.kwargs_of(id).is_empty() => match self.node(id).head {
                HeadId::ADD | HeadId::MUL | HeadId::RANGE => true,
                HeadId::POW => self.is_neg_exact_int(self.args_of(id)[1]),
                _ => false,
            },
            _ => false,
        }
    }

    fn push_den_factor_pieces<'a>(
        &'a self,
        base: Value,
        pos_exp: Option<String>,
        out: &mut Vec<FormatPiece<'a>>,
    ) {
        use FormatPiece::{Owned, Text, Val};
        if let Some(exp_str) = pos_exp {
            if self.needs_pow_parens(base) {
                out.extend([Text("("), Val(base), Text(")^"), Owned(exp_str)]);
            } else {
                out.extend([Val(base), Text("^"), Owned(exp_str)]);
            }
        } else if self.needs_den_parens(base) {
            out.extend([Text("("), Val(base), Text(")")]);
        } else {
            out.push(Val(base));
        }
    }

    fn push_mul_factors_pieces<'a>(
        &'a self,
        first_pos_coeff: Option<String>,
        factors: &'a [Value],
        out: &mut Vec<FormatPiece<'a>>,
    ) {
        use FormatPiece::{Owned, Text, Val};

        let mut num: Vec<Value> = Vec::new();
        let mut den: Vec<(Value, Option<String>)> = Vec::new();

        for &f in factors {
            if let Value::Expr(pid) = f {
                if self.node(pid).head == HeadId::POW && self.kwargs_of(pid).is_empty() {
                    let p_args = self.args_of(pid);
                    if self.is_neg_exact_int(p_args[1]) {
                        let exp_opt = if p_args[1] == Value::Int(-1) {
                            None
                        } else {
                            Some(self.abs_exact_int_str(p_args[1]))
                        };
                        den.push((p_args[0], exp_opt));
                        continue;
                    }
                }
            }
            num.push(f);
        }

        let has_coeff = first_pos_coeff.is_some();
        if let Some(c_str) = first_pos_coeff {
            out.push(Owned(c_str));
        } else if num.is_empty() {
            out.push(Text("1"));
        }

        for (i, &v) in num.iter().enumerate() {
            if i > 0 || has_coeff {
                out.push(Text("*"));
            }
            if self.prints_infix(v, &[HeadId::ADD, HeadId::RANGE]) {
                out.extend([Text("("), Val(v), Text(")")]);
            } else {
                out.push(Val(v));
            }
        }

        for (base, exp_opt) in den {
            out.push(Text("/"));
            self.push_den_factor_pieces(base, exp_opt, out);
        }
    }

    /// Pushes canonical zero-sugar `FullForm` pieces of `id` in reading order.
    fn push_full_form_expr_pieces<'a>(
        &'a self,
        id: ExprId,
        pin_syms: bool,
        out: &mut Vec<FormatPiece<'a>>,
    ) {
        use FormatPiece::{Text, Val};

        let args = self.args_of(id);
        let kwargs = self.kwargs_of(id);
        let head = self.node(id).head;

        if head == HeadId::END && kwargs.is_empty() && args.is_empty() {
            out.push(Text("end"));
            return;
        }
        if head == HeadId::PI && kwargs.is_empty() && args.is_empty() {
            out.push(Text(if pin_syms { "^Pi" } else { "Pi" }));
            return;
        }

        out.extend([Text(self.head_name(head)), Text("(")]);
        for (i, &v) in args.iter().enumerate() {
            if i > 0 {
                out.push(Text(", "));
            }
            out.push(Val(v));
        }
        for (i, &(key, val)) in kwargs.iter().enumerate() {
            if i > 0 || !args.is_empty() {
                out.push(Text(", "));
            }
            out.extend([Text(self.resolve_key(key)), Text(": "), Val(val)]);
        }
        out.push(Text(")"));
    }

    /// Pushes readable `InputForm` pieces of `id` in reading order.
    fn push_input_form_expr_pieces<'a>(
        &'a self,
        id: ExprId,
        pin_syms: bool,
        out: &mut Vec<FormatPiece<'a>>,
    ) {
        use FormatPiece::{MulFactors, Owned, Text, Val};

        let args = self.args_of(id);
        let kwargs = self.kwargs_of(id);
        let push_parens_if = |out: &mut Vec<FormatPiece<'a>>, parens: bool, v: Value| {
            if parens {
                out.extend([Text("("), Val(v), Text(")")]);
            } else {
                out.push(Val(v));
            }
        };
        let push_joined =
            |out: &mut Vec<FormatPiece<'a>>, vals: &[Value], sep: &'static str, parens: &[HeadId]| {
                for (i, &v) in vals.iter().enumerate() {
                    if i > 0 {
                        out.push(Text(sep));
                    }
                    push_parens_if(out, self.prints_infix(v, parens), v);
                }
            };

        match self.node(id).head {
            HeadId::ADD if kwargs.is_empty() && !args.is_empty() => {
                push_parens_if(out, self.prints_infix(args[0], &[HeadId::RANGE]), args[0]);
                for &term in &args[1..] {
                    if let Some(pos_str) = self.neg_number_abs_str(term) {
                        out.extend([Text(" - "), Owned(pos_str)]);
                        continue;
                    }
                    if let Value::Expr(mid) = term {
                        if self.node(mid).head == HeadId::MUL && self.kwargs_of(mid).is_empty() {
                            let m_args = self.args_of(mid);
                            if m_args.first() == Some(&Value::Int(-1)) && m_args.len() >= 2 {
                                out.extend([
                                    Text(" - "),
                                    MulFactors {
                                        first_pos_coeff: None,
                                        factors: &m_args[1..],
                                    },
                                ]);
                                continue;
                            }
                            if let Some(&first) = m_args.first() {
                                if let Some(pos_c) = self.neg_number_abs_str(first) {
                                    out.extend([
                                        Text(" - "),
                                        MulFactors {
                                            first_pos_coeff: Some(pos_c),
                                            factors: &m_args[1..],
                                        },
                                    ]);
                                    continue;
                                }
                            }
                        }
                    }
                    out.push(Text(" + "));
                    push_parens_if(out, self.prints_infix(term, &[HeadId::RANGE]), term);
                }
            }
            HeadId::MUL if kwargs.is_empty() && !args.is_empty() => {
                if args[0] == Value::Int(-1) && args.len() >= 2 {
                    out.extend([
                        Text("-"),
                        MulFactors {
                            first_pos_coeff: None,
                            factors: &args[1..],
                        },
                    ]);
                } else {
                    out.push(MulFactors {
                        first_pos_coeff: None,
                        factors: args,
                    });
                }
            }
            HeadId::POW if kwargs.is_empty() => {
                if self.is_neg_exact_int(args[1]) {
                    let exp_opt = if args[1] == Value::Int(-1) {
                        None
                    } else {
                        Some(self.abs_exact_int_str(args[1]))
                    };
                    out.push(Text("1/"));
                    self.push_den_factor_pieces(args[0], exp_opt, out);
                } else {
                    push_parens_if(out, self.needs_pow_parens(args[0]), args[0]);
                    out.push(Text("^"));
                    push_parens_if(out, self.needs_pow_parens(args[1]), args[1]);
                }
            }
            HeadId::INDEX if kwargs.is_empty() => {
                // `[...]` binds tighter than every infix operator: `(x + y)[1]`, not `x + y[1]`.
                let infix = [HeadId::ADD, HeadId::MUL, HeadId::POW, HeadId::RANGE];
                push_parens_if(out, self.prints_infix(args[0], &infix), args[0]);
                out.push(Text("["));
                push_joined(out, &args[1..], ", ", &[]);
                out.push(Text("]"));
            }
            HeadId::RANGE if kwargs.is_empty() && args.len() == 2 => {
                let needs_range_parens = |v: Value| -> bool {
                    matches!(
                        v,
                        Value::Expr(cid) if self.node(cid).head == HeadId::RANGE
                    )
                };
                push_parens_if(out, needs_range_parens(args[0]), args[0]);
                out.push(Text(".."));
                push_parens_if(out, needs_range_parens(args[1]), args[1]);
            }
            HeadId::END if kwargs.is_empty() && args.is_empty() => out.push(Text("end")),
            HeadId::PI if kwargs.is_empty() && args.is_empty() => {
                out.push(Text(if pin_syms { "^Pi" } else { "Pi" }));
            }
            HeadId::PIECEWISE if kwargs.is_empty() && args.len().is_multiple_of(2) => {
                out.push(Text("Piecewise(["));
                for (i, &[cond, val]) in args.as_chunks::<2>().0.iter().enumerate() {
                    if i > 0 {
                        out.push(Text(", "));
                    }
                    out.extend([Val(cond), Text(" => "), Val(val)]);
                }
                out.push(Text("])"));
            }
            head => {
                out.extend([Text(self.head_name(head)), Text("(")]);
                push_joined(out, args, ", ", &[]);
                for (i, &(key, val)) in kwargs.iter().enumerate() {
                    if i > 0 || !args.is_empty() {
                        out.push(Text(", "));
                    }
                    out.extend([Text(self.resolve_key(key)), Text(": "), Val(val)]);
                }
                out.push(Text(")"));
            }
        }
    }

    // --- Declarative `Rule` Formatting (`InputForm` & `FullForm`) ---

    fn rule_is_pure(&self, rid: RuleId) -> bool {
        let spec = &self.compiled_rule(rid).spec;
        let lhs_pure = match &spec.lhs {
            RuleLhs::Unary(_) => true,
            RuleLhs::Tuple(params) => params
                .iter()
                .all(|p| p.default.as_ref().is_none_or(|d| self.rhs_is_pure(d))),
        };
        lhs_pure && self.rhs_is_pure(&spec.rhs) && self.guard_is_pure(&spec.guard)
    }

    fn rhs_is_pure(&self, rhs: &Rhs) -> bool {
        match rhs {
            Rhs::Eval(_) => false,
            Rhs::Lit(Value::Rule(rid)) => self.rule_is_pure(*rid),
            Rhs::Lit(_) | Rhs::Var(_) | Rhs::FnRef(_) => true,
            Rhs::App { args, kwargs, .. } => {
                args.iter().all(|a| self.rhs_is_pure(a))
                    && kwargs.iter().all(|(_, kr)| self.rhs_is_pure(kr))
            }
            Rhs::Call {
                target,
                args,
                kwargs,
            } => {
                self.rhs_is_pure(target)
                    && args.iter().all(|a| self.rhs_is_pure(a))
                    && kwargs.iter().all(|(_, kr)| self.rhs_is_pure(kr))
            }
            Rhs::List(items) => items.iter().all(|it| self.rhs_is_pure(it)),
        }
    }

    fn guard_is_pure(&self, guard: &Guard) -> bool {
        match guard {
            Guard::Custom(_) | Guard::Eval { .. } => false,
            Guard::Always
            | Guard::IsNumber(_)
            | Guard::IsExactInt(_)
            | Guard::IsFloat(_)
            | Guard::IsRational(_)
            | Guard::IsSym(_)
            | Guard::IsStr(_)
            | Guard::IsList(_)
            | Guard::IsPositive(_)
            | Guard::IsReal(_) => true,
            Guard::Contains { expr, sym } | Guard::FreeOf { expr, sym } => {
                self.rhs_is_pure(expr) && self.rhs_is_pure(sym)
            }
            Guard::Not(g) => self.guard_is_pure(g),
            Guard::And(a, b) | Guard::Or(a, b) => self.guard_is_pure(a) && self.guard_is_pure(b),
            Guard::Cmp { lhs, rhs, .. } => self.rhs_is_pure(lhs) && self.rhs_is_pure(rhs),
        }
    }

    fn write_rule_mode(
        &self,
        out: &mut String,
        rid: RuleId,
        rem_budget: usize,
        style: OutputStyle,
    ) -> bool {
        if !self.rule_is_pure(rid) {
            out.push_str(&format!("<Rule:{}>", self.rule_name(rid)));
            return out.len() <= MAX_LIST_LEN;
        }
        let spec = &self.compiled_rule(rid).spec;
        let limit = out.len().saturating_add(rem_budget);
        match &spec.lhs {
            RuleLhs::Unary(pat) => {
                if !self.write_pat_mode(out, pat, limit, style, 0) {
                    return false;
                }
            }
            RuleLhs::Tuple(params) => {
                out.push('(');
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if !self.write_pat_mode(out, &p.pat, limit, style, 0) {
                        return false;
                    }
                    if let Some(def) = &p.default {
                        out.push_str(": ");
                        if !self.write_rhs_mode(out, def, limit, style, 0) {
                            return false;
                        }
                    }
                    if out.len() > limit {
                        return false;
                    }
                }
                out.push(')');
            }
        }
        out.push_str(" => ");
        let rhs_needs_parens = !matches!(spec.guard, Guard::Always)
            && matches!(spec.rhs, Rhs::Lit(Value::Rule(_)));
        if rhs_needs_parens {
            out.push('(');
        }
        if !self.write_rhs_mode(out, &spec.rhs, limit, style, 0) {
            return false;
        }
        if rhs_needs_parens {
            out.push(')');
        }
        if !matches!(spec.guard, Guard::Always) {
            out.push_str(" where ");
            if !self.write_guard_mode(out, &spec.guard, limit, style, 0) {
                return false;
            }
        }
        out.len() <= limit
    }

    fn write_pat_mode(
        &self,
        out: &mut String,
        pat: &Pat,
        limit: usize,
        style: OutputStyle,
        min_prec: u8,
    ) -> bool {
        let full_form = style.is_full();
        if out.len() > limit {
            return false;
        }
        match pat {
            Pat::Any => out.push('_'),
            Pat::Var(name) => out.push_str(name),
            Pat::Rest(Some(name)) => {
                out.push_str("..");
                out.push_str(name);
            }
            Pat::Rest(None) => out.push_str(".."),
            Pat::Pin(val) | Pat::Lit(val) => {
                let needs_parens = min_prec > 0
                    && !full_form
                    && (self.prints_infix(*val, &[HeadId::ADD, HeadId::MUL, HeadId::POW, HeadId::RANGE])
                        || matches!(*val, Value::Rational(_))
                        || self.neg_number_abs_str(*val).is_some());
                if needs_parens {
                    out.push('(');
                }
                if !self.write_value_mode(out, *val, limit, style, true) {
                    return false;
                }
                if needs_parens {
                    out.push(')');
                }
            }
            Pat::List(items) => {
                out.push_str(if full_form { "List(" } else { "[" });
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if !self.write_pat_mode(out, it, limit, style, 0) {
                        return false;
                    }
                }
                out.push(if full_form { ')' } else { ']' });
            }
            Pat::App { head, args, kwargs } => {
                if *head == HeadId::END && args.is_empty() && kwargs.is_empty() {
                    out.push_str("end");
                    return out.len() <= limit;
                }
                if *head == HeadId::PI && args.is_empty() && kwargs.is_empty() {
                    out.push_str("^Pi");
                    return out.len() <= limit;
                }
                if !full_form && kwargs.is_empty() {
                    match *head {
                        HeadId::ADD if !args.is_empty() => {
                            let parens = min_prec > 1;
                            if parens {
                                out.push('(');
                            }
                            for (i, a) in args.iter().enumerate() {
                                if i > 0 {
                                    out.push_str(" + ");
                                }
                                if !self.write_pat_mode(out, a, limit, style, 1) {
                                    return false;
                                }
                            }
                            if parens {
                                out.push(')');
                            }
                            return out.len() <= limit;
                        }
                        HeadId::MUL if !args.is_empty() => {
                            let parens = min_prec > 2;
                            if parens {
                                out.push('(');
                            }
                            for (i, a) in args.iter().enumerate() {
                                if i > 0 {
                                    out.push('*');
                                }
                                if !self.write_pat_mode(out, a, limit, style, 2) {
                                    return false;
                                }
                            }
                            if parens {
                                out.push(')');
                            }
                            return out.len() <= limit;
                        }
                        HeadId::POW if args.len() == 2 => {
                            let parens = min_prec >= 3;
                            if parens {
                                out.push('(');
                            }
                            if !self.write_pat_mode(out, &args[0], limit, style, 3) {
                                return false;
                            }
                            out.push('^');
                            if !self.write_pat_mode(out, &args[1], limit, style, 3) {
                                return false;
                            }
                            if parens {
                                out.push(')');
                            }
                            return out.len() <= limit;
                        }
                        HeadId::INDEX if args.len() >= 2 => {
                            if !self.write_pat_mode(out, &args[0], limit, style, 4) {
                                return false;
                            }
                            out.push('[');
                            for (i, a) in args[1..].iter().enumerate() {
                                if i > 0 {
                                    out.push_str(", ");
                                }
                                if !self.write_pat_mode(out, a, limit, style, 0) {
                                    return false;
                                }
                            }
                            out.push(']');
                            return out.len() <= limit;
                        }
                        _ => {}
                    }
                }
                out.push_str(self.head_name(*head));
                out.push('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if !self.write_pat_mode(out, a, limit, style, 0) {
                        return false;
                    }
                }
                for (i, (kid, kp)) in kwargs.iter().enumerate() {
                    if i > 0 || !args.is_empty() {
                        out.push_str(", ");
                    }
                    out.push_str(self.resolve_key(*kid));
                    out.push_str(": ");
                    if !self.write_pat_mode(out, kp, limit, style, 0) {
                        return false;
                    }
                }
                out.push(')');
            }
        }
        out.len() <= limit
    }

    fn write_rhs_mode(
        &self,
        out: &mut String,
        rhs: &Rhs,
        limit: usize,
        style: OutputStyle,
        min_prec: u8,
    ) -> bool {
        let full_form = style.is_full();
        if out.len() > limit {
            return false;
        }
        match rhs {
            Rhs::Lit(val) => {
                let parens = min_prec > 0
                    && !full_form
                    && (matches!(*val, Value::Rule(_))
                        || self.prints_infix(
                            *val,
                            &[HeadId::ADD, HeadId::MUL, HeadId::POW, HeadId::RANGE],
                        )
                        || matches!(*val, Value::Rational(_))
                        || self.neg_number_abs_str(*val).is_some());
                if parens {
                    out.push('(');
                }
                if !self.write_value_mode(out, *val, limit, style, false) {
                    return false;
                }
                if parens {
                    out.push(')');
                }
            }
            Rhs::Var(name) => out.push_str(name),
            Rhs::FnRef(slot) => out.push_str(&self.fn_slots[slot.0 as usize].0),
            Rhs::List(items) => {
                out.push_str(if full_form { "List(" } else { "[" });
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if !self.write_rhs_mode(out, it, limit, style, 0) {
                        return false;
                    }
                }
                out.push(if full_form { ')' } else { ']' });
            }
            Rhs::App { head, args, kwargs } => {
                if *head == HeadId::END && args.is_empty() && kwargs.is_empty() {
                    out.push_str("end");
                    return out.len() <= limit;
                }
                if *head == HeadId::PI && args.is_empty() && kwargs.is_empty() {
                    out.push_str("Pi");
                    return out.len() <= limit;
                }
                if !full_form && kwargs.is_empty() {
                    match *head {
                        HeadId::ADD if !args.is_empty() => {
                            let parens = min_prec > 1;
                            if parens {
                                out.push('(');
                            }
                            for (i, a) in args.iter().enumerate() {
                                if i > 0 {
                                    out.push_str(" + ");
                                }
                                if !self.write_rhs_mode(out, a, limit, style, 1) {
                                    return false;
                                }
                            }
                            if parens {
                                out.push(')');
                            }
                            return out.len() <= limit;
                        }
                        HeadId::MUL if !args.is_empty() => {
                            let parens = min_prec > 2;
                            if parens {
                                out.push('(');
                            }
                            for (i, a) in args.iter().enumerate() {
                                if i > 0 {
                                    out.push('*');
                                }
                                if !self.write_rhs_mode(out, a, limit, style, 2) {
                                    return false;
                                }
                            }
                            if parens {
                                out.push(')');
                            }
                            return out.len() <= limit;
                        }
                        HeadId::POW if args.len() == 2 => {
                            let parens = min_prec >= 3;
                            if parens {
                                out.push('(');
                            }
                            if !self.write_rhs_mode(out, &args[0], limit, style, 3) {
                                return false;
                            }
                            out.push('^');
                            if !self.write_rhs_mode(out, &args[1], limit, style, 3) {
                                return false;
                            }
                            if parens {
                                out.push(')');
                            }
                            return out.len() <= limit;
                        }
                        HeadId::INDEX if args.len() >= 2 => {
                            if !self.write_rhs_mode(out, &args[0], limit, style, 4) {
                                return false;
                            }
                            out.push('[');
                            for (i, a) in args[1..].iter().enumerate() {
                                if i > 0 {
                                    out.push_str(", ");
                                }
                                if !self.write_rhs_mode(out, a, limit, style, 0) {
                                    return false;
                                }
                            }
                            out.push(']');
                            return out.len() <= limit;
                        }
                        _ => {}
                    }
                }
                out.push_str(self.head_name(*head));
                out.push('(');
                if matches!(*head, HeadId::ADD | HeadId::MUL) && kwargs.is_empty() {
                    fn collect_flat<'a>(head: HeadId, items: &'a [Rhs], acc: &mut Vec<&'a Rhs>) {
                        for it in items {
                            if let Rhs::App {
                                head: ch,
                                args: ca,
                                kwargs: ck,
                            } = it
                            {
                                if *ch == head && ck.is_empty() {
                                    collect_flat(head, ca, acc);
                                    continue;
                                }
                            }
                            acc.push(it);
                        }
                    }
                    let mut flat = Vec::with_capacity(args.len());
                    collect_flat(*head, args, &mut flat);
                    for (i, a) in flat.into_iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        if !self.write_rhs_mode(out, a, limit, style, 0) {
                            return false;
                        }
                    }
                } else {
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        if !self.write_rhs_mode(out, a, limit, style, 0) {
                            return false;
                        }
                    }
                    for (i, (kid, kr)) in kwargs.iter().enumerate() {
                        if i > 0 || !args.is_empty() {
                            out.push_str(", ");
                        }
                        out.push_str(self.resolve_key(*kid));
                        out.push_str(": ");
                        if !self.write_rhs_mode(out, kr, limit, style, 0) {
                            return false;
                        }
                    }
                }
                out.push(')');
            }
            Rhs::Call {
                target,
                args,
                kwargs,
            } => {
                if !full_form
                    && kwargs.is_empty()
                    && args.len() == 2
                    && matches!(**target, Rhs::Lit(Value::Builtin(BuiltinId::DIV)))
                {
                    let parens = min_prec > 2;
                    if parens {
                        out.push('(');
                    }
                    if !self.write_rhs_mode(out, &args[0], limit, style, 2) {
                        return false;
                    }
                    out.push('/');
                    if !self.write_rhs_mode(out, &args[1], limit, style, 3) {
                        return false;
                    }
                    if parens {
                        out.push(')');
                    }
                    return out.len() <= limit;
                }
                let wrap_target = matches!(**target, Rhs::Lit(Value::Rule(_)));
                if wrap_target {
                    out.push('(');
                }
                if !self.write_rhs_mode(out, target, limit, style, 4) {
                    return false;
                }
                if wrap_target {
                    out.push(')');
                }
                out.push('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if !self.write_rhs_mode(out, a, limit, style, 0) {
                        return false;
                    }
                }
                for (i, (kid, kr)) in kwargs.iter().enumerate() {
                    if i > 0 || !args.is_empty() {
                        out.push_str(", ");
                    }
                    out.push_str(self.resolve_key(*kid));
                    out.push_str(": ");
                    if !self.write_rhs_mode(out, kr, limit, style, 0) {
                        return false;
                    }
                }
                out.push(')');
            }
            Rhs::Eval(_) => unreachable!("checked by rule_is_pure"),
        }
        out.len() <= limit
    }

    fn write_guard_mode(
        &self,
        out: &mut String,
        guard: &Guard,
        limit: usize,
        style: OutputStyle,
        min_prec: u8,
    ) -> bool {
        use crate::pattern::CmpOp;
        if out.len() > limit {
            return false;
        }
        match guard {
            Guard::Always => out.push_str("true"),
            Guard::IsNumber(v) => out.push_str(&format!("IsNumber({v})")),
            Guard::IsExactInt(v) => out.push_str(&format!("IsInteger({v})")),
            Guard::IsFloat(v) => out.push_str(&format!("IsFloat({v})")),
            Guard::IsRational(v) => out.push_str(&format!("IsRational({v})")),
            Guard::IsSym(v) => out.push_str(&format!("IsSymbol({v})")),
            Guard::IsStr(v) => out.push_str(&format!("IsString({v})")),
            Guard::IsList(v) => out.push_str(&format!("IsList({v})")),
            Guard::IsPositive(v) => out.push_str(&format!("IsPositive({v})")),
            Guard::IsReal(v) => out.push_str(&format!("IsReal({v})")),
            Guard::Contains { expr, sym } | Guard::FreeOf { expr, sym } => {
                out.push_str(if matches!(guard, Guard::Contains { .. }) {
                    "Contains("
                } else {
                    "FreeOf("
                });
                if !self.write_rhs_mode(out, expr, limit, style, 0) {
                    return false;
                }
                out.push_str(", ");
                if !self.write_rhs_mode(out, sym, limit, style, 0) {
                    return false;
                }
                out.push(')');
            }
            Guard::Not(inner) => {
                out.push('!');
                let parens = matches!(
                    **inner,
                    Guard::And(..) | Guard::Or(..) | Guard::Cmp { .. }
                );
                if parens {
                    out.push('(');
                }
                if !self.write_guard_mode(out, inner, limit, style, 3) {
                    return false;
                }
                if parens {
                    out.push(')');
                }
            }
            Guard::And(a, b) => {
                let parens = min_prec > 2;
                if parens {
                    out.push('(');
                }
                if !self.write_guard_mode(out, a, limit, style, 2) {
                    return false;
                }
                out.push_str(" && ");
                if !self.write_guard_mode(out, b, limit, style, 2) {
                    return false;
                }
                if parens {
                    out.push(')');
                }
            }
            Guard::Or(a, b) => {
                let parens = min_prec > 1;
                if parens {
                    out.push('(');
                }
                if !self.write_guard_mode(out, a, limit, style, 1) {
                    return false;
                }
                out.push_str(" || ");
                if !self.write_guard_mode(out, b, limit, style, 1) {
                    return false;
                }
                if parens {
                    out.push(')');
                }
            }
            Guard::Cmp { op, lhs, rhs } => {
                let op_str = match op {
                    CmpOp::Eq => " == ",
                    CmpOp::Ne => " != ",
                    CmpOp::Lt => " < ",
                    CmpOp::Le => " <= ",
                    CmpOp::Gt => " > ",
                    CmpOp::Ge => " >= ",
                };
                if !self.write_rhs_mode(out, lhs, limit, style, 1) {
                    return false;
                }
                out.push_str(op_str);
                if !self.write_rhs_mode(out, rhs, limit, style, 1) {
                    return false;
                }
            }
            Guard::Custom(_) | Guard::Eval { .. } => unreachable!("checked by rule_is_pure"),
        }
        out.len() <= limit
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
        let expected_half = arena.rational(1, 2).unwrap();
        assert_eq!(half, expected_half);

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
        let half = arena.rational(1, 2).unwrap();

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
        assert_eq!(arena.format_value(eq1), "Equal(0, 1 + x^2)");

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

        let third = arena.rational(1, 3).unwrap();
        let y = arena.pow(a2, third).unwrap();
        let y_times_a = arena.mul(y, a).unwrap();
        let y_sq = arena.mul(y, y).unwrap();
        let assoc_lhs = arena.mul(y_times_a, y_sq).unwrap();
        let a3 = arena.pow(a, Value::int(3)).unwrap();
        assert_eq!(assoc_lhs, a3);
    }

    #[test]
    fn regression_exact_rational_and_mixed_float_total_order() {
        let mut arena = DagArena::new();

        let big = 1_i128 << 100;
        let r_small = arena.rational(big + 1, big + 2).unwrap();
        let r_large = arena.rational(big + 2, big + 3).unwrap();
        assert!(arena.concrete_lt(r_small, r_large).unwrap());
        assert!(arena.concrete_gt(r_large, r_small).unwrap());

        let p53 = 1_i128 << 53;
        let p52 = 1_i128 << 52;
        let r1 = arena.rational(p53 + 3, p53 + 1).unwrap();
        let r2 = arena.rational(p52 + 1, p52).unwrap();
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
        assert_eq!(arena.format_value(inv_x), "1/x");
        assert_eq!(arena.format_full_form(inv_x), "Power(x, -1)");
    }
}
