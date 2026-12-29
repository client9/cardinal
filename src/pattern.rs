//! Pattern AST, rule guards, and right-hand-side expression templates for Cardinal Stage 2.

use std::collections::HashMap;
use std::fmt;
use std::ops::{Add, Div, Mul, Neg, Not, Sub};
use std::sync::Arc;

use crate::{DagArena, HeadId, Value};

/// Register slot index for pattern wildcard bindings (`0..MAX_SLOTS`).
pub type Slot = u8;

/// Maximum number of distinct pattern variables in a single rule LHS.
pub const MAX_SLOTS: usize = 32;

/// Strongly-typed identifier for a compiled rule inside a `RuleSet`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RuleId(pub u32);

/// Errors detected statically when compiling a `Rule` into matching bytecode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PatternCompileError {
    TooManySlots { rule_name: String, count: usize, max: usize },
    RestOutsideAcOrList { rule_name: String },
    MultipleRestInNode { rule_name: String },
    UnboundRhsVar { rule_name: String, var: String },
    UnboundGuardVar { rule_name: String, var: String },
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
        }
    }
}

impl std::error::Error for PatternCompileError {}

// ============================================================================
// 1. Left-Hand-Side Pattern AST (`Pat`)
// ============================================================================

/// Declarative pattern AST corresponding to `SPEC.md` §2.4 & §7.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Pat {
    /// Anonymous wildcard `_`: matches any single `Value` without binding a slot.
    Any,
    /// Named wildcard `ident`: binds a slot on first occurrence; enforces `O(1)` equality on repeats.
    Var(String),
    /// Pinned outer value `^ident`: matches values equal to a lexically bound outer `Value`.
    Pin(Value),
    /// Exact literal value (numbers, booleans, strings, or specific symbols).
    Lit(Value),
    /// Multiset / list remainder wildcard `..` or `..name` (at most one per `Add`, `Mul`, or `List`).
    Rest(Option<String>),
    /// Compound expression pattern `head(p1, p2, ...)`.
    App { head: HeadId, args: Vec<Pat> },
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
            Self::App { head, args }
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
                } => flat.extend(args),
                other => flat.push(other),
            }
        }
        Self::App {
            head: HeadId::ADD,
            args: flat,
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
                } => flat.extend(args),
                other => flat.push(other),
            }
        }
        Self::App {
            head: HeadId::MUL,
            args: flat,
        }
    }

    pub fn pow(base: Pat, exp: Pat) -> Self {
        Self::App {
            head: HeadId::POW,
            args: vec![base, exp],
        }
    }

    pub fn sin(x: Pat) -> Self {
        Self::App {
            head: HeadId::SIN,
            args: vec![x],
        }
    }

    pub fn cos(x: Pat) -> Self {
        Self::App {
            head: HeadId::COS,
            args: vec![x],
        }
    }

    pub fn exp(x: Pat) -> Self {
        Self::App {
            head: HeadId::EXP,
            args: vec![x],
        }
    }

    pub fn ln(x: Pat) -> Self {
        Self::App {
            head: HeadId::LN,
            args: vec![x],
        }
    }

    pub fn eq_rel(lhs: Pat, rhs: Pat) -> Self {
        Self::App {
            head: HeadId::EQ,
            args: vec![lhs, rhs],
        }
    }

    pub fn lt_rel(lhs: Pat, rhs: Pat) -> Self {
        Self::App {
            head: HeadId::LT,
            args: vec![lhs, rhs],
        }
    }

    pub fn index(target: Pat, idx: Pat) -> Self {
        Self::App {
            head: HeadId::INDEX,
            args: vec![target, idx],
        }
    }

    pub fn list(items: Vec<Pat>) -> Self {
        Self::List(items)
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

// ============================================================================
// 2. Right-Hand-Side Expression Template (`Rhs`)
// ============================================================================

/// Declarative RHS expression template instantiated via `DagArena` canonicalizers on match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Rhs {
    Lit(Value),
    Var(String),
    App { head: HeadId, args: Vec<Rhs> },
    List(Vec<Rhs>),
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
    pub fn var(name: impl Into<String>) -> Self {
        Self::Var(name.into())
    }

    pub fn app(head: HeadId, args: Vec<Rhs>) -> Self {
        Self::App { head, args }
    }

    pub fn add(args: Vec<Rhs>) -> Self {
        Self::App {
            head: HeadId::ADD,
            args,
        }
    }

    pub fn mul(args: Vec<Rhs>) -> Self {
        Self::App {
            head: HeadId::MUL,
            args,
        }
    }

    pub fn pow(base: Rhs, exp: Rhs) -> Self {
        Self::App {
            head: HeadId::POW,
            args: vec![base, exp],
        }
    }

    pub fn sin(x: Rhs) -> Self {
        Self::App {
            head: HeadId::SIN,
            args: vec![x],
        }
    }

    pub fn cos(x: Rhs) -> Self {
        Self::App {
            head: HeadId::COS,
            args: vec![x],
        }
    }

    pub fn exp(x: Rhs) -> Self {
        Self::App {
            head: HeadId::EXP,
            args: vec![x],
        }
    }

    pub fn ln(x: Rhs) -> Self {
        Self::App {
            head: HeadId::LN,
            args: vec![x],
        }
    }

    pub fn eq_rel(lhs: Rhs, rhs: Rhs) -> Self {
        Self::App {
            head: HeadId::EQ,
            args: vec![lhs, rhs],
        }
    }

    pub fn lt_rel(lhs: Rhs, rhs: Rhs) -> Self {
        Self::App {
            head: HeadId::LT,
            args: vec![lhs, rhs],
        }
    }

    pub fn index(target: Rhs, idx: Rhs) -> Self {
        Self::App {
            head: HeadId::INDEX,
            args: vec![target, idx],
        }
    }

    pub fn list(items: Vec<Rhs>) -> Self {
        Self::List(items)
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
        Rhs::mul(vec![self, Rhs::pow(rhs, Rhs::int(-1))])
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
// 3. Rule Guards (`where` Clauses) & Rule Specification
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

/// Side-condition predicate (`where ...`) attached to a rewrite rule.
#[derive(Clone)]
pub enum Guard {
    Always,
    /// `contains(expr, sym)`: fast 1-cycle bloom-filtered symbol occurrence check!
    Contains { expr: Rhs, sym: Rhs },
    Not(Box<Guard>),
    And(Box<Guard>, Box<Guard>),
    Or(Box<Guard>, Box<Guard>),
    IsNumber(String),
    IsExactInt(String),
    IsSym(String),
    Cmp { op: CmpOp, lhs: Rhs, rhs: Rhs },
    Custom(CustomGuardFn),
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
            Self::Not(g) => f.debug_tuple("Not").field(g).finish(),
            Self::And(a, b) => f.debug_tuple("And").field(a).field(b).finish(),
            Self::Or(a, b) => f.debug_tuple("Or").field(a).field(b).finish(),
            Self::IsNumber(v) => f.debug_tuple("IsNumber").field(v).finish(),
            Self::IsExactInt(v) => f.debug_tuple("IsExactInt").field(v).finish(),
            Self::IsSym(v) => f.debug_tuple("IsSym").field(v).finish(),
            Self::Cmp { op, lhs, rhs } => f
                .debug_struct("Cmp")
                .field("op", op)
                .field("lhs", lhs)
                .field("rhs", rhs)
                .finish(),
            Self::Custom(_) => write!(f, "Custom(<fn>)"),
        }
    }
}

impl Guard {
    /// `contains(expr, sym)` guard helper.
    pub fn contains(expr: Rhs, sym: Rhs) -> Self {
        Self::Contains { expr, sym }
    }

    /// `!contains(expr, sym)` guard helper (common in differentiation/integration rules).
    pub fn not_contains(expr: Rhs, sym: Rhs) -> Self {
        !Self::contains(expr, sym)
    }

    pub fn is_number(var: impl Into<String>) -> Self {
        Self::IsNumber(var.into())
    }

    pub fn is_exact_int(var: impl Into<String>) -> Self {
        Self::IsExactInt(var.into())
    }

    pub fn is_sym(var: impl Into<String>) -> Self {
        Self::IsSym(var.into())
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
}

impl Not for Guard {
    type Output = Guard;

    fn not(self) -> Self::Output {
        Guard::Not(Box::new(self))
    }
}

/// Source-level rewrite rule definition `name: lhs => rhs (where guard)?`.
#[derive(Clone, Debug)]
pub struct Rule {
    pub name: String,
    pub lhs: Pat,
    pub rhs: Rhs,
    pub guard: Guard,
}

impl Rule {
    pub fn new(name: impl Into<String>, lhs: Pat, rhs: Rhs) -> Self {
        Self {
            name: name.into(),
            lhs,
            rhs,
            guard: Guard::Always,
        }
    }

    pub fn unnamed(lhs: Pat, rhs: Rhs) -> Self {
        Self::new("<anon>", lhs, rhs)
    }

    pub fn where_guard(mut self, guard: Guard) -> Self {
        self.guard = guard;
        self
    }
}
