//! Pattern AST, tuple/named parameters, `where` guards, and RHS templates for Cardinal v0.2.

use std::collections::HashMap;
use std::fmt;
use std::ops::{Add, Div, Mul, Neg, Not, Sub};
use std::sync::Arc;

use crate::{BuiltinId, DagArena, EvalError, FnSlotId, HeadId, KeyId, Value};

/// Register slot index for pattern wildcard bindings (`0..MAX_SLOTS`).
pub type Slot = u8;

/// Maximum number of distinct pattern variables in a single rule LHS.
pub const MAX_SLOTS: usize = 32;

/// Errors detected statically when compiling a `Rule` into matching bytecode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PatternCompileError {
    TooManySlots {
        rule_name: String,
        count: usize,
        max: usize,
    },
    RestOutsideAcOrList {
        rule_name: String,
    },
    MultipleRestInNode {
        rule_name: String,
    },
    UnboundRhsVar {
        rule_name: String,
        var: String,
    },
    UnboundGuardVar {
        rule_name: String,
        var: String,
    },
    DuplicateKeywordPat {
        rule_name: String,
        key: String,
    },
    PositionalParamAfterDefault {
        rule_name: String,
    },
}

impl fmt::Display for PatternCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManySlots {
                rule_name,
                count,
                max,
            } => write!(
                f,
                "rule `{rule_name}` binds {count} pattern variables, exceeding limit of {max}"
            ),
            Self::RestOutsideAcOrList { rule_name } => write!(
                f,
                "rule `{rule_name}` uses `..rest` outside of an AC (`Add`/`Mul`) or `List` pattern"
            ),
            Self::MultipleRestInNode { rule_name } => write!(
                f,
                "rule `{rule_name}` has multiple `..rest` wildcards in the same `Add`/`Mul`/`List` node"
            ),
            Self::UnboundRhsVar { rule_name, var } => write!(
                f,
                "rule `{rule_name}` references unbound pattern variable `{var}` in RHS"
            ),
            Self::UnboundGuardVar { rule_name, var } => write!(
                f,
                "rule `{rule_name}` references unbound pattern variable `{var}` in `where` guard"
            ),
            Self::DuplicateKeywordPat { rule_name, key } => write!(
                f,
                "rule `{rule_name}` specifies duplicate keyword parameter/argument `{key}`"
            ),
            Self::PositionalParamAfterDefault { rule_name } => write!(
                f,
                "rule `{rule_name}` places a required positional parameter after an optional named parameter"
            ),
        }
    }
}

impl std::error::Error for PatternCompileError {}

// ============================================================================
// 1. Left-Hand-Side Pattern AST (`Pat`, `Param`, `RuleLhs`)
// ============================================================================

/// Declarative pattern AST corresponding to `SPEC.md` §2.6 & §8.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Pat {
    /// Anonymous wildcard `_`: matches any single `Value` without binding a slot.
    Any,
    /// Named wildcard `ident`: binds a slot on first occurrence; enforces `O(1)` equality on repeats.
    Var(String),
    /// Pinned outer value `^ident`: matches values structurally equal (`==`) to an outer binding.
    Pin(Value),
    /// Exact literal value (numbers, booleans, strings, or specific symbols).
    Lit(Value),
    /// Multiset / list remainder wildcard `..` or `..name` (at most one per `Add`, `Mul`, or `List`).
    Rest(Option<String>),
    /// Compound expression pattern `head(p1, p2, ..., k1: pk1, ...)`.
    App {
        head: HeadId,
        args: Vec<Pat>,
        kwargs: Vec<(KeyId, Pat)>,
    },
    /// 1-based list pattern `[p1, p2, ...]`.
    List(Vec<Pat>),
}

impl Pat {
    #[inline]
    pub fn any() -> Self {
        Self::Any
    }

    #[inline]
    pub fn var(name: impl Into<String>) -> Self {
        Self::Var(name.into())
    }

    #[inline]
    pub fn pin(val: Value) -> Self {
        Self::Pin(val)
    }

    #[inline]
    pub fn lit(val: Value) -> Self {
        Self::Lit(val)
    }

    #[inline]
    pub fn int(n: i64) -> Self {
        Self::Lit(Value::int(n))
    }

    #[inline]
    pub fn float(v: f64) -> Self {
        Self::Lit(Value::float(v))
    }

    #[inline]
    pub fn bool_lit(b: bool) -> Self {
        Self::Lit(Value::Bool(b))
    }

    #[inline]
    pub fn rest(name: impl Into<String>) -> Self {
        Self::Rest(Some(name.into()))
    }

    #[inline]
    pub fn rest_anon() -> Self {
        Self::Rest(None)
    }

    pub fn app(head: HeadId, args: Vec<Pat>) -> Self {
        if head == HeadId::ADD {
            Self::add(args)
        } else if head == HeadId::MUL {
            Self::mul(args)
        } else if head == HeadId::LIST {
            Self::List(args)
        } else {
            Self::App {
                head,
                args,
                kwargs: Vec::new(),
            }
        }
    }

    pub fn app_with_kwargs(head: HeadId, args: Vec<Pat>, kwargs: Vec<(KeyId, Pat)>) -> Self {
        if kwargs.is_empty() {
            Self::app(head, args)
        } else {
            Self::App { head, args, kwargs }
        }
    }

    /// Builds a flattened `Add` pattern.
    pub fn add(raw_args: Vec<Pat>) -> Self {
        let mut flat = Vec::with_capacity(raw_args.len());
        for p in raw_args {
            match p {
                Self::App {
                    head: HeadId::ADD,
                    args,
                    kwargs,
                } if kwargs.is_empty() => flat.extend(args),
                other => flat.push(other),
            }
        }
        Self::App {
            head: HeadId::ADD,
            args: flat,
            kwargs: Vec::new(),
        }
    }

    /// Builds a flattened `Mul` pattern.
    pub fn mul(raw_args: Vec<Pat>) -> Self {
        let mut flat = Vec::with_capacity(raw_args.len());
        for p in raw_args {
            match p {
                Self::App {
                    head: HeadId::MUL,
                    args,
                    kwargs,
                } if kwargs.is_empty() => flat.extend(args),
                other => flat.push(other),
            }
        }
        Self::App {
            head: HeadId::MUL,
            args: flat,
            kwargs: Vec::new(),
        }
    }

    pub fn pow(base: Pat, exp: Pat) -> Self {
        Self::app(HeadId::POW, vec![base, exp])
    }

    pub fn sin(x: Pat) -> Self {
        Self::app(HeadId::SIN, vec![x])
    }

    pub fn cos(x: Pat) -> Self {
        Self::app(HeadId::COS, vec![x])
    }

    pub fn exp(x: Pat) -> Self {
        Self::app(HeadId::EXP, vec![x])
    }

    pub fn ln(x: Pat) -> Self {
        Self::app(HeadId::LN, vec![x])
    }

    pub fn eq_rel(lhs: Pat, rhs: Pat) -> Self {
        Self::app(HeadId::EQ, vec![lhs, rhs])
    }

    pub fn lt_rel(lhs: Pat, rhs: Pat) -> Self {
        Self::app(HeadId::LT, vec![lhs, rhs])
    }

    pub fn index(target: Pat, idx: Pat) -> Self {
        Self::app(HeadId::INDEX, vec![target, idx])
    }

    pub fn list(items: Vec<Pat>) -> Self {
        Self::List(items)
    }

    /// True iff this pattern contains only concrete/pinned targets and zero unpinned wildcards (`SPEC.md` §2.6).
    pub fn is_concrete_subst_target(&self) -> bool {
        match self {
            Self::Pin(_) | Self::Lit(_) => true,
            Self::Any | Self::Var(_) | Self::Rest(_) => false,
            Self::App { args, kwargs, .. } => {
                args.iter().all(Self::is_concrete_subst_target)
                    && kwargs.iter().all(|(_, p)| p.is_concrete_subst_target())
            }
            Self::List(items) => items.iter().all(Self::is_concrete_subst_target),
        }
    }
}

impl Add for Pat {
    type Output = Pat;

    fn add(self, rhs: Pat) -> Self::Output {
        Pat::add(vec![self, rhs])
    }
}

impl Sub for Pat {
    type Output = Pat;

    fn sub(self, rhs: Pat) -> Self::Output {
        Pat::add(vec![self, -rhs])
    }
}

impl Mul for Pat {
    type Output = Pat;

    fn mul(self, rhs: Pat) -> Self::Output {
        Pat::mul(vec![self, rhs])
    }
}

impl Div for Pat {
    type Output = Pat;

    fn div(self, rhs: Pat) -> Self::Output {
        Pat::mul(vec![self, Pat::pow(rhs, Pat::int(-1))])
    }
}

impl Neg for Pat {
    type Output = Pat;

    fn neg(self) -> Self::Output {
        if let Pat::Lit(Value::Int(n)) = self {
            if let Some(neg_n) = n.checked_neg() {
                return Pat::Lit(Value::Int(neg_n));
            }
        }
        Pat::mul(vec![Pat::int(-1), self])
    }
}

/// Parameter entry inside a tuple LHS `(p1, p2, tol: 1e-9)` (`SPEC.md` §3.1 & §8).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Param {
    pub pat: Pat,
    pub kw_name: Option<KeyId>,
    pub default: Option<Rhs>,
}

impl Param {
    /// Required positional parameter pattern (`(a, u + w)`).
    pub fn pos(pat: Pat) -> Self {
        Self {
            pat,
            kw_name: None,
            default: None,
        }
    }

    /// Optional named parameter with default (`tol: 1e-9`), bindable positionally or by keyword `tol:`.
    pub fn opt(key: KeyId, var_name: impl Into<String>, default: Rhs) -> Self {
        Self {
            pat: Pat::Var(var_name.into()),
            kw_name: Some(key),
            default: Some(default),
        }
    }

    /// Optional named parameter with an arbitrary subpattern and default value.
    pub fn opt_pat(key: KeyId, pat: Pat, default: Rhs) -> Self {
        Self {
            pat,
            kw_name: Some(key),
            default: Some(default),
        }
    }
}

/// Unified rule left-hand side (`RuleLhs := ParamTuple | Pattern` — `SPEC.md` §2.3 & §8).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuleLhs {
    /// Single unary/AST pattern (`x => x^2`, `sin(a)^2 + cos(a)^2 => 1`).
    Unary(Pat),
    /// Multi-argument or optional-default parameter tuple (`(a, b, tol: 1e-9) => ...`).
    Tuple(Vec<Param>),
}

impl RuleLhs {
    pub fn is_concrete_subst_target(&self) -> bool {
        match self {
            Self::Unary(p) => p.is_concrete_subst_target(),
            Self::Tuple(_) => false,
        }
    }
}

// ============================================================================
// 2. Right-Hand-Side Expression Template (`Rhs`)
// ============================================================================

/// Fallible closure evaluator for general Stage 4 rule bodies and parameter defaults.
pub type EvalRhsFn = Arc<
    dyn Fn(&mut DagArena, &[Option<Value>; MAX_SLOTS]) -> Result<Value, EvalError> + Send + Sync,
>;

#[derive(Clone)]
pub struct EvalRhs(pub EvalRhsFn);

impl PartialEq for EvalRhs {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for EvalRhs {}

impl fmt::Debug for EvalRhs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Eval(<closure>)")
    }
}

/// Declarative RHS expression template evaluated on rule match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Rhs {
    Lit(Value),
    Var(String),
    /// Lexical reference to a recursive `fn` slot (`fn diff = [...]`).
    FnRef(FnSlotId),
    /// Symbolic/intrinsic constructor `head(arg1, ..., k1: v1, ...)`.
    App {
        head: HeadId,
        args: Vec<Rhs>,
        kwargs: Vec<(KeyId, Rhs)>,
    },
    /// Direct invocation of a `Rule` or `List<Rule>` callable `target(arg1, ..., k1: v1, ...)`.
    Call {
        target: Box<Rhs>,
        args: Vec<Rhs>,
        kwargs: Vec<(KeyId, Rhs)>,
    },
    List(Vec<Rhs>),
    /// General Stage 4 evaluated expression closure (`{ ... }` blocks, `if/else`, `end` slices, curried rules).
    Eval(EvalRhs),
}

impl Rhs {
    #[inline]
    pub fn lit(val: Value) -> Self {
        Self::Lit(val)
    }

    #[inline]
    pub fn pin(val: Value) -> Self {
        Self::Lit(val)
    }

    #[inline]
    pub fn int(n: i64) -> Self {
        Self::Lit(Value::int(n))
    }

    #[inline]
    pub fn float(v: f64) -> Self {
        Self::Lit(Value::float(v))
    }

    #[inline]
    pub fn bool_lit(b: bool) -> Self {
        Self::Lit(Value::Bool(b))
    }

    #[inline]
    pub fn var(name: impl Into<String>) -> Self {
        Self::Var(name.into())
    }

    #[inline]
    pub fn fn_ref(slot: FnSlotId) -> Self {
        Self::FnRef(slot)
    }

    pub fn app(head: HeadId, args: Vec<Rhs>) -> Self {
        Self::App {
            head,
            args,
            kwargs: Vec::new(),
        }
    }

    pub fn app_with_kwargs(head: HeadId, args: Vec<Rhs>, kwargs: Vec<(KeyId, Rhs)>) -> Self {
        Self::App { head, args, kwargs }
    }

    pub fn call(target: Rhs, args: Vec<Rhs>) -> Self {
        Self::Call {
            target: Box::new(target),
            args,
            kwargs: Vec::new(),
        }
    }

    pub fn call_with_kwargs(target: Rhs, args: Vec<Rhs>, kwargs: Vec<(KeyId, Rhs)>) -> Self {
        Self::Call {
            target: Box::new(target),
            args,
            kwargs,
        }
    }

    pub fn call_fn(slot: FnSlotId, args: Vec<Rhs>) -> Self {
        Self::call(Self::FnRef(slot), args)
    }

    pub fn call_fn_with_kwargs(
        slot: FnSlotId,
        args: Vec<Rhs>,
        kwargs: Vec<(KeyId, Rhs)>,
    ) -> Self {
        Self::call_with_kwargs(Self::FnRef(slot), args, kwargs)
    }

    pub fn add(args: Vec<Rhs>) -> Self {
        Self::app(HeadId::ADD, args)
    }

    pub fn mul(args: Vec<Rhs>) -> Self {
        Self::app(HeadId::MUL, args)
    }

    pub fn pow(base: Rhs, exp: Rhs) -> Self {
        Self::app(HeadId::POW, vec![base, exp])
    }

    pub fn sin(x: Rhs) -> Self {
        Self::app(HeadId::SIN, vec![x])
    }

    pub fn cos(x: Rhs) -> Self {
        Self::app(HeadId::COS, vec![x])
    }

    pub fn exp(x: Rhs) -> Self {
        Self::app(HeadId::EXP, vec![x])
    }

    pub fn ln(x: Rhs) -> Self {
        Self::app(HeadId::LN, vec![x])
    }

    pub fn eq_rel(lhs: Rhs, rhs: Rhs) -> Self {
        Self::app(HeadId::EQ, vec![lhs, rhs])
    }

    pub fn lt_rel(lhs: Rhs, rhs: Rhs) -> Self {
        Self::app(HeadId::LT, vec![lhs, rhs])
    }

    pub fn index(target: Rhs, idx: Rhs) -> Self {
        Self::app(HeadId::INDEX, vec![target, idx])
    }

    pub fn list(items: Vec<Rhs>) -> Self {
        Self::List(items)
    }

    pub fn eval_fn<F>(f: F) -> Self
    where
        F: Fn(&mut DagArena, &[Option<Value>; MAX_SLOTS]) -> Result<Value, EvalError>
            + Send
            + Sync
            + 'static,
    {
        Self::Eval(EvalRhs(Arc::new(f)))
    }
}

impl Add for Rhs {
    type Output = Rhs;

    fn add(self, rhs: Rhs) -> Self::Output {
        Rhs::add(vec![self, rhs])
    }
}

impl Sub for Rhs {
    type Output = Rhs;

    fn sub(self, rhs: Rhs) -> Self::Output {
        Rhs::add(vec![self, -rhs])
    }
}

impl Mul for Rhs {
    type Output = Rhs;

    fn mul(self, rhs: Rhs) -> Self::Output {
        Rhs::mul(vec![self, rhs])
    }
}

impl Div for Rhs {
    type Output = Rhs;

    fn div(self, rhs: Rhs) -> Self::Output {
        // Real division, not `self * rhs^(-1)`: the latter rounds twice on inexact operands.
        Rhs::call(Rhs::Lit(Value::Builtin(BuiltinId::DIV)), vec![self, rhs])
    }
}

impl Neg for Rhs {
    type Output = Rhs;

    fn neg(self) -> Self::Output {
        if let Rhs::Lit(Value::Int(n)) = self {
            if let Some(neg_n) = n.checked_neg() {
                return Rhs::Lit(Value::Int(neg_n));
            }
        }
        Rhs::mul(vec![Rhs::int(-1), self])
    }
}

// ============================================================================
// 3. Rule Guards (`where` Clauses) & Rule Specification (v0.2)
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// View of bound pattern variables passed to custom guard predicates.
pub struct BoundVars<'a> {
    slots: &'a [Option<Value>; MAX_SLOTS],
    names: &'a HashMap<String, Slot>,
}

impl<'a> BoundVars<'a> {
    pub(crate) fn new(
        slots: &'a [Option<Value>; MAX_SLOTS],
        names: &'a HashMap<String, Slot>,
    ) -> Self {
        Self { slots, names }
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        let &slot = self.names.get(name)?;
        self.slots[slot as usize]
    }
}

pub type CustomGuardFn = Arc<dyn Fn(&DagArena, &BoundVars<'_>) -> bool + Send + Sync>;

/// Fallible closure predicate for general Stage 4 `where` expressions, carrying an optional slot bitmask for early hoisting.
pub type EvalGuardFn = Arc<
    dyn Fn(&mut DagArena, &[Option<Value>; MAX_SLOTS]) -> Result<bool, EvalError> + Send + Sync,
>;

/// Side-condition predicate (`where ...`) attached to a `=>` rule (`SPEC.md` §2.6, Architecture §5.3).
#[derive(Clone)]
pub enum Guard {
    Always,
    /// `contains(expr, sym)`: 1-cycle bloom-filtered symbol occurrence check.
    Contains {
        expr: Rhs,
        sym: Rhs,
    },
    /// `free_of(expr, sym)`: true iff `expr` does not contain `sym` (`!contains(expr, sym)`).
    FreeOf {
        expr: Rhs,
        sym: Rhs,
    },
    Not(Box<Guard>),
    And(Box<Guard>, Box<Guard>),
    Or(Box<Guard>, Box<Guard>),
    IsNumber(String),
    IsExactInt(String),
    IsFloat(String),
    IsRational(String),
    IsSym(String),
    IsStr(String),
    IsList(String),
    IsPositive(String),
    IsReal(String),
    Cmp {
        op: CmpOp,
        lhs: Rhs,
        rhs: Rhs,
    },
    Custom(CustomGuardFn),
    Eval {
        required_slots_mask: Option<u32>,
        pred: EvalGuardFn,
    },
}

impl fmt::Debug for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Always => write!(f, "Always"),
            Self::Contains { expr, sym } => f
                .debug_struct("Contains")
                .field("expr", expr)
                .field("sym", sym)
                .finish(),
            Self::FreeOf { expr, sym } => f
                .debug_struct("FreeOf")
                .field("expr", expr)
                .field("sym", sym)
                .finish(),
            Self::Not(g) => f.debug_tuple("Not").field(g).finish(),
            Self::And(a, b) => f.debug_tuple("And").field(a).field(b).finish(),
            Self::Or(a, b) => f.debug_tuple("Or").field(a).field(b).finish(),
            Self::IsNumber(v) => f.debug_tuple("IsNumber").field(v).finish(),
            Self::IsExactInt(v) => f.debug_tuple("IsExactInt").field(v).finish(),
            Self::IsFloat(v) => f.debug_tuple("IsFloat").field(v).finish(),
            Self::IsRational(v) => f.debug_tuple("IsRational").field(v).finish(),
            Self::IsSym(v) => f.debug_tuple("IsSym").field(v).finish(),
            Self::IsStr(v) => f.debug_tuple("IsStr").field(v).finish(),
            Self::IsList(v) => f.debug_tuple("IsList").field(v).finish(),
            Self::IsPositive(v) => f.debug_tuple("IsPositive").field(v).finish(),
            Self::IsReal(v) => f.debug_tuple("IsReal").field(v).finish(),
            Self::Cmp { op, lhs, rhs } => f
                .debug_struct("Cmp")
                .field("op", op)
                .field("lhs", lhs)
                .field("rhs", rhs)
                .finish(),
            Self::Custom(_) => write!(f, "Custom(<fn>)"),
            Self::Eval { .. } => write!(f, "Eval(<closure>)"),
        }
    }
}

impl Guard {
    pub fn contains(expr: Rhs, sym: Rhs) -> Self {
        Self::Contains { expr, sym }
    }

    pub fn not_contains(expr: Rhs, sym: Rhs) -> Self {
        Self::FreeOf { expr, sym }
    }

    /// `free_of(expr, sym)` (`SPEC.md` §2.4 & §2.6): 1-cycle `sym_bloom` accelerated check.
    pub fn free_of(expr: Rhs, sym: Rhs) -> Self {
        Self::FreeOf { expr, sym }
    }

    pub fn is_number(var: impl Into<String>) -> Self {
        Self::IsNumber(var.into())
    }

    pub fn is_exact_int(var: impl Into<String>) -> Self {
        Self::IsExactInt(var.into())
    }

    /// `is_int_lit(n)` (`SPEC.md` §2.4 & §2.6): checks that `n` is an exact integer.
    pub fn is_int_lit(var: impl Into<String>) -> Self {
        Self::IsExactInt(var.into())
    }

    pub fn is_float(var: impl Into<String>) -> Self {
        Self::IsFloat(var.into())
    }

    pub fn is_rational(var: impl Into<String>) -> Self {
        Self::IsRational(var.into())
    }

    pub fn is_sym(var: impl Into<String>) -> Self {
        Self::IsSym(var.into())
    }

    pub fn is_str(var: impl Into<String>) -> Self {
        Self::IsStr(var.into())
    }

    pub fn is_list(var: impl Into<String>) -> Self {
        Self::IsList(var.into())
    }

    /// `is_positive(x)` (`SPEC.md` §2.6): checks positive number or `Domain::Positive` symbol/power.
    pub fn is_positive(var: impl Into<String>) -> Self {
        Self::IsPositive(var.into())
    }

    pub fn is_real(var: impl Into<String>) -> Self {
        Self::IsReal(var.into())
    }

    pub fn cmp(op: CmpOp, lhs: Rhs, rhs: Rhs) -> Self {
        Self::Cmp { op, lhs, rhs }
    }

    pub fn and(self, rhs: Guard) -> Self {
        Self::And(Box::new(self), Box::new(rhs))
    }

    pub fn or(self, rhs: Guard) -> Self {
        Self::Or(Box::new(self), Box::new(rhs))
    }

    pub fn custom<F>(pred: F) -> Self
    where
        F: Fn(&DagArena, &BoundVars<'_>) -> bool + Send + Sync + 'static,
    {
        Self::Custom(Arc::new(pred))
    }

    pub fn eval_fn<F>(required_slots_mask: Option<u32>, pred: F) -> Self
    where
        F: Fn(&mut DagArena, &[Option<Value>; MAX_SLOTS]) -> Result<bool, EvalError>
            + Send
            + Sync
            + 'static,
    {
        Self::Eval {
            required_slots_mask,
            pred: Arc::new(pred),
        }
    }
}

impl Not for Guard {
    type Output = Guard;

    fn not(self) -> Self::Output {
        Guard::Not(Box::new(self))
    }
}

/// Source-level rule definition `lhs => rhs (where guard)?` (`SPEC.md` §2.3).
#[derive(Clone, Debug)]
pub struct Rule {
    pub name: String,
    pub lhs: RuleLhs,
    pub rhs: Rhs,
    pub guard: Guard,
}

impl Rule {
    /// Creates a unary/AST rule `pat => rhs`.
    pub fn new(name: impl Into<String>, pat: Pat, rhs: Rhs) -> Self {
        Self {
            name: name.into(),
            lhs: RuleLhs::Unary(pat),
            rhs,
            guard: Guard::Always,
        }
    }

    pub fn unnamed(pat: Pat, rhs: Rhs) -> Self {
        Self::new("<anon>", pat, rhs)
    }

    /// Creates a tuple rule `(p1, p2, opt: default) => rhs`.
    pub fn tuple(name: impl Into<String>, params: Vec<Param>, rhs: Rhs) -> Self {
        Self {
            name: name.into(),
            lhs: RuleLhs::Tuple(params),
            rhs,
            guard: Guard::Always,
        }
    }

    pub fn unnamed_tuple(params: Vec<Param>, rhs: Rhs) -> Self {
        Self::tuple("<anon>", params, rhs)
    }

    /// Convenience constructor for an N-ary positional tuple rule `(p1, p2, ...) => rhs`.
    pub fn pos_tuple(name: impl Into<String>, pats: Vec<Pat>, rhs: Rhs) -> Self {
        Self::tuple(name, pats.into_iter().map(Param::pos).collect(), rhs)
    }

    pub fn where_guard(mut self, guard: Guard) -> Self {
        self.guard = guard;
        self
    }
}
