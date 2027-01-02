//! Bytecode pattern compiler, auto-hoisted `where` guards, binary-searched greedy-first AC
//! multiset matcher, `CompiledRuleSet` discrimination tree, and direct callable dispatch (v0.2).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::builtin::call_builtin_impl;
use crate::pattern::{
    BoundVars, CmpOp, CustomGuardFn, EvalGuardFn, EvalRhs, Guard, Param, Pat, PatternCompileError,
    Rhs, Rule, RuleLhs, Slot, MAX_SLOTS,
};
use crate::{DagArena, EvalError, FnSlotId, HeadId, KeyId, RuleId, Value};

/// Stack-allocated register bank for bound pattern slots (zero heap allocation during matching).
pub type SlotValues = [Option<Value>; MAX_SLOTS];

// ============================================================================
// 1. Compiled Bytecode (`MatchOp`), AC Plans, Hoisted Guards & RHS Templates
// ============================================================================

#[derive(Clone, Debug)]
pub(crate) enum MatchOp {
    /// Loads the `idx0`-th tuple argument into the root cursor slot.
    LoadTupleArg { idx0: u16 },
    /// Rejects in 1 CPU cycle if `(arena.value_bloom(cur) & mask) != mask`.
    CheckSymBloom(u64),
    /// Exact canonical `Value` match (`cur == lit`).
    CheckLit(Value),
    /// Pinned outer value match (`arena.logical_eq(cur, pinned)`).
    CheckPin(Value),
    /// First occurrence of a pattern slot: binds `cur` and immediately runs hoisted 1-slot & ready multi-slot guards.
    Bind(Slot),
    /// Subsequent occurrence of a pattern slot: `arena.logical_eq(cur, slots[slot])`.
    CheckEq(Slot),
    /// Requires `cur` to be `Expr` (with 0 kwargs) or `List` (if `head == LIST`) with exact `arity`.
    CheckHeadArity { head: HeadId, arity: u16 },
    /// Requires `cur` to be `Expr` with exact `head`, positional `arity`, and keyword `kw_arity`.
    CheckHeadArityKwargs {
        head: HeadId,
        arity: u16,
        kw_arity: u16,
    },
    /// Verifies `kwargs_of(cur)[kw_idx0].0 == key` in `O(1)`.
    CheckKwargKey { kw_idx0: u16, key: KeyId },
    /// Requires `cur` to be `List` with `len >= min_arity`.
    CheckListMinArity { min_arity: u16 },
    /// Pushes `cur`'s `idx0`-th positional child onto the cursor stack.
    PushChild { idx0: u16 },
    /// Pushes `cur`'s `kw_idx0`-th sorted keyword value onto the cursor stack.
    PushKwargChild { kw_idx0: u16 },
    /// Pushes `cur` (`List`)'s child at `len - from_end` onto the cursor stack.
    PushListTailChild { from_end: u16 },
    /// Pops the current child cursor, restoring its parent.
    PopParent,
    /// Binds `cur[prefix + 1 ..= len - suffix]` into `slot` (if named) and runs hoisted guards.
    BindListRest {
        slot: Option<Slot>,
        prefix: u16,
        suffix: u16,
        is_fresh: bool,
    },
    /// Invokes greedy-first AC multiset matching on `cur` (`Add` or `Mul`).
    AcMatch { head: HeadId, plan_idx: u16 },
    /// Matches the two arguments of a symmetric head (`Eq`, `Ne`, `agm`) in stored order, then swapped.
    SymmetricMatch { head: HeadId, pair_idx: u16 },
    /// Pattern and all hoisted guards succeeded; runs any remaining custom guards and accepts.
    Accept,
}

#[derive(Clone, Debug)]
pub(crate) enum AcItemKind {
    /// Ground literal (`Value`), located via binary search on canonically sorted AC args.
    GroundLit(Value),
    /// Pinned outer value (`^v`), located via binary search on canonically sorted AC args.
    GroundPin(Value),
    /// Structured subpattern (`sin(u)`, `u ^ n`), ordered most-specific first and gated by `HeadId` + `sym_bloom`.
    Compound {
        expected_head: Option<HeadId>,
        required_bloom: u64,
        subprog: MatchProgram,
    },
    /// Already-bound slot (`CheckEq`), located via binary search on canonically sorted AC args.
    BoundVar(Slot),
    /// Fresh named wildcard (`Bind`), executing hoisted 1-slot & ready multi-slot predicates immediately per candidate!
    FreshVar(Slot),
    /// Anonymous wildcard `_`.
    AnonWildcard,
}

#[derive(Clone, Debug)]
pub(crate) struct AcPlan {
    pub head: HeadId,
    /// Subpatterns ordered greedy-first:
    /// Ground -> Compound (most-specific first) -> BoundVar -> Constrained FreshVar -> Unconstrained FreshVar / `_`.
    pub items: Vec<AcItemKind>,
    /// Indices into `items` that are `FreshVar` or `AnonWildcard` (unconstrained placed last so `.rev()` tries them as absorber first).
    pub fresh_wildcard_positions: Vec<usize>,
    /// `None` = no `..rest`; `Some(None)` = anonymous `..`; `Some((Some(slot), is_fresh))` = `..name`.
    pub rest: Option<Option<(Slot, bool)>>,
}

#[derive(Clone, Debug)]
pub(crate) struct MatchProgram {
    pub ops: Vec<MatchOp>,
    pub ac_plans: Vec<AcPlan>,
    /// Argument subprograms of each `SymmetricMatch`.
    pub symmetric_pairs: Vec<[MatchProgram; 2]>,
}

/// A top-level `&&` conjunct together with its position in the source `where` clause.
#[derive(Clone)]
pub(crate) struct OrderedGuard {
    pub order: u32,
    pub guard: CompiledGuard,
}

/// Partitioned & hoisted `where` guards for a `CompiledRule` (Architecture §5.3).
///
/// Hoisting runs conjuncts out of source order, so an error is not raised on the spot: it is parked in
/// `MatchState::pending_err` and only surfaces if every earlier conjunct passes (`MatchState::run_guard`).
#[derive(Clone, Default)]
pub(crate) struct HoistedGuards {
    /// Conjuncts depending on 0 slots: checked once before matching begins.
    pub zero_slot: Vec<OrderedGuard>,
    /// Single-slot predicates indexed by `Slot`: checked immediately when `slot` is bound!
    pub per_slot: Vec<Vec<OrderedGuard>>,
    /// Multi-slot deterministic conjuncts `(required_slot_mask, guard)`: checked as soon as `bound_mask` satisfies `required_slot_mask`.
    pub multi_slot: Vec<(u32, OrderedGuard)>,
    /// Opaque `Guard::Custom` closures: checked at `Accept` once all slots are bound.
    pub root_custom: Vec<OrderedGuard>,
}

impl fmt::Debug for HoistedGuards {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HoistedGuards")
            .field("zero_slot_len", &self.zero_slot.len())
            .field("per_slot_len", &self.per_slot.len())
            .field("multi_slot_len", &self.multi_slot.len())
            .field("root_custom_len", &self.root_custom.len())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) enum CompiledRhs {
    Lit(Value),
    Slot(Slot),
    FnRef(FnSlotId),
    App {
        head: HeadId,
        args: Vec<CompiledRhs>,
        kwargs: Vec<(KeyId, CompiledRhs)>,
    },
    Call {
        target: Box<CompiledRhs>,
        args: Vec<CompiledRhs>,
        kwargs: Vec<(KeyId, CompiledRhs)>,
    },
    List(Vec<CompiledRhs>),
    Eval(EvalRhs),
}

impl CompiledRhs {
    pub(crate) fn eval(
        &self,
        arena: &mut DagArena,
        slots: &SlotValues,
    ) -> Result<Value, EvalError> {
        arena.check_stack()?;
        match self {
            Self::Lit(v) => Ok(*v),
            Self::Slot(s) => Ok(slots[*s as usize].expect("verified bound slot")),
            Self::FnRef(fn_slot) => arena.resolve_fn_slot(*fn_slot),
            Self::App { head, args, kwargs } => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(a.eval(arena, slots)?);
                }
                if kwargs.is_empty() {
                    arena.app(*head, vals)
                } else {
                    let mut kw_vals = Vec::with_capacity(kwargs.len());
                    for (k, krhs) in kwargs {
                        kw_vals.push((*k, krhs.eval(arena, slots)?));
                    }
                    arena.app_with_kwargs(*head, vals, kw_vals)
                }
            }
            Self::Call {
                target,
                args,
                kwargs,
            } => {
                let target_val = target.eval(arena, slots)?;
                let mut pos_vals = Vec::with_capacity(args.len());
                for a in args {
                    pos_vals.push(a.eval(arena, slots)?);
                }
                let mut kw_vals = Vec::with_capacity(kwargs.len());
                for (k, krhs) in kwargs {
                    kw_vals.push((*k, krhs.eval(arena, slots)?));
                }
                arena.call_callable(target_val, &pos_vals, &kw_vals)
            }
            Self::List(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for it in items {
                    vals.push(it.eval(arena, slots)?);
                }
                Ok(arena.make_list(vals))
            }
            Self::Eval(f) => (f.0)(arena, slots),
        }
    }

    fn eval_readonly(&self, arena: &DagArena, slots: &SlotValues) -> Option<Value> {
        match self {
            Self::Lit(v) => Some(*v),
            Self::Slot(s) => slots[*s as usize],
            Self::FnRef(fn_slot) => arena.resolve_fn_slot(*fn_slot).ok(),
            Self::App { .. } | Self::Call { .. } | Self::List(_) | Self::Eval(_) => None,
        }
    }

    fn required_slots_mask(&self) -> Option<u32> {
        match self {
            Self::Lit(_) | Self::FnRef(_) => Some(0),
            Self::Slot(s) => Some(1u32 << (*s as u32)),
            Self::App { args, kwargs, .. } => {
                let mut m = 0u32;
                for a in args {
                    m |= a.required_slots_mask()?;
                }
                for (_, kr) in kwargs {
                    m |= kr.required_slots_mask()?;
                }
                Some(m)
            }
            Self::Call {
                target,
                args,
                kwargs,
            } => {
                let mut m = target.required_slots_mask()?;
                for a in args {
                    m |= a.required_slots_mask()?;
                }
                for (_, kr) in kwargs {
                    m |= kr.required_slots_mask()?;
                }
                Some(m)
            }
            Self::List(items) => {
                let mut m = 0u32;
                for x in items {
                    m |= x.required_slots_mask()?;
                }
                Some(m)
            }
            Self::Eval(_) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) enum CompiledGuard {
    Always,
    Contains {
        expr: CompiledRhs,
        sym: CompiledRhs,
        negated: bool,
    },
    Not(Box<CompiledGuard>),
    And(Box<CompiledGuard>, Box<CompiledGuard>),
    Or(Box<CompiledGuard>, Box<CompiledGuard>),
    IsNumber(Slot),
    IsExactInt(Slot),
    IsFloat(Slot),
    IsRational(Slot),
    IsSym(Slot),
    IsStr(Slot),
    IsList(Slot),
    IsPositive(Slot),
    IsReal(Slot),
    Cmp {
        op: CmpOp,
        lhs: CompiledRhs,
        rhs: CompiledRhs,
    },
    Custom(CustomGuardFn),
    Eval {
        mask: Option<u32>,
        pred: EvalGuardFn,
    },
}

impl CompiledGuard {
    /// True if this guard requires the slot to be an atomic Number or Sym (cannot match a >=2 element AC remainder).
    fn requires_atomic_value(&self) -> bool {
        matches!(
            self,
            Self::IsNumber(_)
                | Self::IsExactInt(_)
                | Self::IsFloat(_)
                | Self::IsRational(_)
                | Self::IsSym(_)
                | Self::IsStr(_)
                | Self::IsList(_)
        )
    }

    /// Returns `Some(bitmask)` of required slots if purely slot-determined, or `None` if opaque (`Custom`).
    fn required_slots_mask(&self) -> Option<u32> {
        match self {
            Self::Always => Some(0),
            Self::Contains { expr, sym, .. } => {
                Some(expr.required_slots_mask()? | sym.required_slots_mask()?)
            }
            Self::Not(g) => g.required_slots_mask(),
            Self::And(a, b) | Self::Or(a, b) => {
                Some(a.required_slots_mask()? | b.required_slots_mask()?)
            }
            Self::IsNumber(s)
            | Self::IsExactInt(s)
            | Self::IsFloat(s)
            | Self::IsRational(s)
            | Self::IsSym(s)
            | Self::IsStr(s)
            | Self::IsList(s)
            | Self::IsPositive(s)
            | Self::IsReal(s) => Some(1u32 << (*s as u32)),
            Self::Cmp { lhs, rhs, .. } => {
                Some(lhs.required_slots_mask()? | rhs.required_slots_mask()?)
            }
            Self::Custom(_) => None,
            Self::Eval { mask, .. } => *mask,
        }
    }

    pub(crate) fn check(
        &self,
        arena: &mut DagArena,
        slots: &SlotValues,
        slot_names: &HashMap<String, Slot>,
    ) -> Result<bool, EvalError> {
        match self {
            Self::Always => Ok(true),
            Self::Contains { expr, sym, negated } => {
                let target_val = match expr.eval_readonly(arena, slots) {
                    Some(v) => v,
                    None => expr.eval(arena, slots)?,
                };
                let sym_val = match sym.eval_readonly(arena, slots) {
                    Some(v) => v,
                    None => sym.eval(arena, slots)?,
                };
                match sym_val {
                    Value::Sym(sid) => {
                        let has = arena.contains_sym(target_val, sid);
                        Ok(if *negated { !has } else { has })
                    }
                    _ => Err(EvalError::TypeError(
                        "`Contains` / `FreeOf` second argument must evaluate to a symbol",
                    )),
                }
            }
            Self::Not(g) => Ok(!g.check(arena, slots, slot_names)?),
            Self::And(a, b) => {
                if !a.check(arena, slots, slot_names)? {
                    Ok(false)
                } else {
                    b.check(arena, slots, slot_names)
                }
            }
            Self::Or(a, b) => {
                if a.check(arena, slots, slot_names)? {
                    Ok(true)
                } else {
                    b.check(arena, slots, slot_names)
                }
            }
            Self::IsNumber(s) => Ok(slots[*s as usize].unwrap().is_number()),
            Self::IsExactInt(s) => Ok(slots[*s as usize].unwrap().is_exact_integer()),
            Self::IsFloat(s) => Ok(slots[*s as usize].unwrap().is_inexact_float()),
            Self::IsRational(s) => Ok(slots[*s as usize].unwrap().is_exact_number()),
            Self::IsSym(s) => Ok(matches!(slots[*s as usize].unwrap(), Value::Sym(_))),
            Self::IsStr(s) => Ok(matches!(slots[*s as usize].unwrap(), Value::Str(_))),
            Self::IsList(s) => Ok(matches!(slots[*s as usize].unwrap(), Value::List(_))),
            Self::IsPositive(s) => Ok(arena.is_known_positive(slots[*s as usize].unwrap())),
            Self::IsReal(s) => Ok(arena.is_known_real(slots[*s as usize].unwrap())),
            Self::Cmp { op, lhs, rhs } => {
                let lv = match lhs.eval_readonly(arena, slots) {
                    Some(v) => v,
                    None => lhs.eval(arena, slots)?,
                };
                let rv = match rhs.eval_readonly(arena, slots) {
                    Some(v) => v,
                    None => rhs.eval(arena, slots)?,
                };
                match op {
                    CmpOp::Eq => Ok(arena.logical_eq(lv, rv)),
                    CmpOp::Ne => Ok(!arena.logical_eq(lv, rv)),
                    CmpOp::Lt => arena.concrete_lt(lv, rv),
                    CmpOp::Le => arena.concrete_le(lv, rv),
                    CmpOp::Gt => arena.concrete_gt(lv, rv),
                    CmpOp::Ge => arena.concrete_ge(lv, rv),
                }
            }
            Self::Custom(pred) => {
                let view = BoundVars::new(slots, slot_names);
                Ok(pred(arena, &view))
            }
            Self::Eval { pred, .. } => pred(arena, slots),
        }
    }
}

// ============================================================================
// 2. Pattern Compiler & `where` Predicate Hoisting Pass
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum RootKey {
    ExactHeadArity(HeadId, u16),
    VariadicHead { head: HeadId, min_arity: u16 },
    Any,
}

#[derive(Clone, Debug)]
pub(crate) struct CompiledParam {
    pub kw_name: Option<KeyId>,
    pub default: Option<CompiledRhs>,
}

/// Arguments of one tuple-rule call. Omitted parameters fall back to their defaults.
#[derive(Copy, Clone)]
struct TupleArgs<'a> {
    params: &'a [CompiledParam],
    positional: &'a [Value],
    keyword: &'a [(KeyId, Value)],
}

impl TupleArgs<'_> {
    /// The value the caller passed for parameter `idx`, if any.
    fn given(&self, idx: usize) -> Option<Value> {
        if let Some(&v) = self.positional.get(idx) {
            return Some(v);
        }
        let key = self.params[idx].kw_name?;
        self.keyword.iter().find(|(k, _)| *k == key).map(|&(_, v)| v)
    }

    /// Value of parameter `idx`. Patterns run left to right, so `slots` already holds everything the
    /// earlier parameters bound (including names inside `[a, b]`) when a default is evaluated.
    fn load(&self, arena: &mut DagArena, idx: usize, slots: &SlotValues) -> Result<Value, EvalError> {
        if let Some(v) = self.given(idx) {
            return Ok(v);
        }
        let default = self.params[idx].default.as_ref().expect("missing required argument");
        default.eval(arena, slots)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum RuleSignature {
    Unary {
        root_key: RootKey,
    },
    Tuple {
        params: Vec<CompiledParam>,
        min_pos: usize,
        max_pos: usize,
        first_arg_key: Option<RootKey>,
    },
}

struct RuleCompiler<'a> {
    rule_name: &'a str,
    /// Pre-assigned register index for each distinct pattern variable in `lhs`.
    slot_names: HashMap<String, Slot>,
    /// Tracks which slots have already had their first binding emitted during bytecode generation.
    emitted_slots: HashSet<Slot>,
    /// Tracks whether each slot has at least one hoisted 1-slot predicate (used to prioritize constrained AC vars!).
    slot_has_hoisted_pred: Vec<bool>,
    /// Tracks whether a slot requires an atomic Number/Sym and thus can never absorb a >=2 element AC remainder.
    slot_forbids_multi_ac: Vec<bool>,
}

impl<'a> RuleCompiler<'a> {
    fn new(rule_name: &'a str) -> Self {
        Self {
            rule_name,
            slot_names: HashMap::new(),
            emitted_slots: HashSet::new(),
            slot_has_hoisted_pred: Vec::new(),
            slot_forbids_multi_ac: Vec::new(),
        }
    }

    fn prealloc_slot(&mut self, name: &str) -> Result<Slot, PatternCompileError> {
        if let Some(&existing) = self.slot_names.get(name) {
            return Ok(existing);
        }
        let next = self.slot_names.len();
        if next >= MAX_SLOTS {
            return Err(PatternCompileError::TooManySlots {
                rule_name: self.rule_name.to_string(),
                count: next + 1,
                max: MAX_SLOTS,
            });
        }
        let slot = next as Slot;
        self.slot_names.insert(name.to_string(), slot);
        Ok(slot)
    }

    /// Phase 1: Walks `pat` to pre-register all pattern variable slots before compiling `where` guards.
    fn collect_pat_slots(&mut self, pat: &Pat) -> Result<(), PatternCompileError> {
        match pat {
            Pat::Any | Pat::Lit(_) | Pat::Pin(_) | Pat::Rest(None) => Ok(()),
            Pat::Var(name) | Pat::Rest(Some(name)) => {
                self.prealloc_slot(name)?;
                Ok(())
            }
            Pat::App { args, kwargs, .. } => {
                for a in args {
                    self.collect_pat_slots(a)?;
                }
                for (_, kp) in kwargs {
                    self.collect_pat_slots(kp)?;
                }
                Ok(())
            }
            Pat::List(items) => {
                for it in items {
                    self.collect_pat_slots(it)?;
                }
                Ok(())
            }
        }
    }

    fn mark_or_check_emitted(&mut self, name: &str) -> (Slot, bool) {
        let slot = self.slot_names[name];
        let is_fresh = self.emitted_slots.insert(slot);
        (slot, is_fresh)
    }

    fn required_bloom(pat: &Pat, arena: &DagArena) -> u64 {
        match pat {
            Pat::Lit(v) | Pat::Pin(v) => arena.value_bloom(*v),
            Pat::App { args, kwargs, .. } => {
                let mut mask = 0u64;
                for p in args {
                    if !matches!(p, Pat::Rest(_)) {
                        mask |= Self::required_bloom(p, arena);
                    }
                }
                for (_, kp) in kwargs {
                    mask |= Self::required_bloom(kp, arena);
                }
                mask
            }
            Pat::List(args) => args
                .iter()
                .filter(|p| !matches!(p, Pat::Rest(_)))
                .fold(0u64, |acc, child| acc | Self::required_bloom(child, arena)),
            Pat::Any | Pat::Var(_) | Pat::Rest(_) => 0,
        }
    }

    /// Specificity score `(ground_and_heads, total_nodes)` so compound AC items match most-specific first.
    fn pat_specificity(pat: &Pat) -> (u32, u32) {
        match pat {
            Pat::Lit(_) | Pat::Pin(_) => (2, 1),
            Pat::Any | Pat::Var(_) | Pat::Rest(_) => (0, 1),
            Pat::App { args, kwargs, .. } => {
                let mut gh = 2u32;
                let mut nodes = 1u32;
                for a in args {
                    let (c_gh, c_n) = Self::pat_specificity(a);
                    gh += c_gh;
                    nodes += c_n;
                }
                for (_, kp) in kwargs {
                    let (c_gh, c_n) = Self::pat_specificity(kp);
                    gh += c_gh;
                    nodes += c_n;
                }
                (gh, nodes)
            }
            Pat::List(items) => {
                let mut gh = 1u32;
                let mut nodes = 1u32;
                for it in items {
                    let (c_gh, c_n) = Self::pat_specificity(it);
                    gh += c_gh;
                    nodes += c_n;
                }
                (gh, nodes)
            }
        }
    }

    pub(crate) fn classify_root(pat: &Pat) -> RootKey {
        match pat {
            Pat::App { head, args, kwargs } if head.is_ac() && kwargs.is_empty() => {
                let non_rest = args.iter().filter(|p| !matches!(p, Pat::Rest(_))).count() as u16;
                let has_rest = args.iter().any(|p| matches!(p, Pat::Rest(_)));
                let has_wildcard = args
                    .iter()
                    .any(|p| matches!(p, Pat::Var(_) | Pat::Any));
                if has_rest || has_wildcard {
                    RootKey::VariadicHead {
                        head: *head,
                        min_arity: non_rest.max(if has_rest { 0 } else { 2 }),
                    }
                } else {
                    RootKey::ExactHeadArity(*head, non_rest)
                }
            }
            Pat::App { head, args, .. } => RootKey::ExactHeadArity(*head, args.len() as u16),
            Pat::List(items) => {
                let has_rest = items.iter().any(|p| matches!(p, Pat::Rest(_)));
                let non_rest = items.iter().filter(|p| !matches!(p, Pat::Rest(_))).count() as u16;
                if has_rest {
                    RootKey::VariadicHead {
                        head: HeadId::LIST,
                        min_arity: non_rest,
                    }
                } else {
                    RootKey::ExactHeadArity(HeadId::LIST, non_rest)
                }
            }
            _ => RootKey::Any,
        }
    }

    fn compile_unary_program(
        &mut self,
        pat: &Pat,
        arena: &DagArena,
    ) -> Result<MatchProgram, PatternCompileError> {
        let mut prog = MatchProgram {
            ops: Vec::new(),
            ac_plans: Vec::new(),
            symmetric_pairs: Vec::new(),
        };
        let bloom = Self::required_bloom(pat, arena);
        if bloom != 0 && matches!(pat, Pat::App { .. } | Pat::List(_)) {
            prog.ops.push(MatchOp::CheckSymBloom(bloom));
        }
        self.emit_pat(pat, arena, &mut prog)?;
        prog.ops.push(MatchOp::Accept);
        Ok(prog)
    }

    fn compile_tuple_program(
        &mut self,
        params: &[Param],
        arena: &DagArena,
    ) -> Result<MatchProgram, PatternCompileError> {
        let mut prog = MatchProgram {
            ops: Vec::new(),
            ac_plans: Vec::new(),
            symmetric_pairs: Vec::new(),
        };
        for (i, param) in params.iter().enumerate() {
            prog.ops.push(MatchOp::LoadTupleArg { idx0: i as u16 });
            let bloom = Self::required_bloom(&param.pat, arena);
            if bloom != 0 && matches!(&param.pat, Pat::App { .. } | Pat::List(_)) {
                prog.ops.push(MatchOp::CheckSymBloom(bloom));
            }
            self.emit_pat(&param.pat, arena, &mut prog)?;
        }
        prog.ops.push(MatchOp::Accept);
        Ok(prog)
    }

    fn compile_subprogram(
        &mut self,
        pat: &Pat,
        arena: &DagArena,
    ) -> Result<MatchProgram, PatternCompileError> {
        let mut prog = MatchProgram {
            ops: Vec::new(),
            ac_plans: Vec::new(),
            symmetric_pairs: Vec::new(),
        };
        self.emit_pat(pat, arena, &mut prog)?;
        prog.ops.push(MatchOp::Accept);
        Ok(prog)
    }

    fn emit_pat(
        &mut self,
        pat: &Pat,
        arena: &DagArena,
        prog: &mut MatchProgram,
    ) -> Result<(), PatternCompileError> {
        match pat {
            Pat::Any => Ok(()),
            Pat::Lit(v) => {
                prog.ops.push(MatchOp::CheckLit(*v));
                Ok(())
            }
            Pat::Pin(v) => {
                prog.ops.push(MatchOp::CheckPin(*v));
                Ok(())
            }
            Pat::Var(name) => {
                let (slot, is_fresh) = self.mark_or_check_emitted(name);
                if is_fresh {
                    prog.ops.push(MatchOp::Bind(slot));
                } else {
                    prog.ops.push(MatchOp::CheckEq(slot));
                }
                Ok(())
            }
            Pat::Rest(_) => Err(PatternCompileError::RestOutsideAcOrList {
                rule_name: self.rule_name.to_string(),
            }),
            Pat::List(items) => self.emit_list_pat(items, arena, prog),
            Pat::App { head, args, kwargs } if head.is_ac() && kwargs.is_empty() => {
                self.emit_ac_pat(*head, args, arena, prog)
            }
            Pat::App { head, args, kwargs } => {
                for a in args {
                    if matches!(a, Pat::Rest(_)) {
                        return Err(PatternCompileError::RestOutsideAcOrList {
                            rule_name: self.rule_name.to_string(),
                        });
                    }
                }
                for (_, kp) in kwargs {
                    if matches!(kp, Pat::Rest(_)) {
                        return Err(PatternCompileError::RestOutsideAcOrList {
                            rule_name: self.rule_name.to_string(),
                        });
                    }
                }

                if let ([first, second], true, true) =
                    (args.as_slice(), head.is_symmetric(), kwargs.is_empty())
                {
                    let pair = [
                        self.compile_subprogram(first, arena)?,
                        self.compile_subprogram(second, arena)?,
                    ];
                    let pair_idx = prog.symmetric_pairs.len() as u16;
                    prog.symmetric_pairs.push(pair);
                    prog.ops.push(MatchOp::SymmetricMatch {
                        head: *head,
                        pair_idx,
                    });
                    return Ok(());
                }

                let arity = args.len() as u16;
                if kwargs.is_empty() {
                    prog.ops.push(MatchOp::CheckHeadArity {
                        head: *head,
                        arity,
                    });
                } else {
                    let mut sorted_kw: Vec<(KeyId, &Pat)> =
                        kwargs.iter().map(|(k, p)| (*k, p)).collect();
                    sorted_kw.sort_by_key(|&(k, _)| k);
                    for w in sorted_kw.windows(2) {
                        if w[0].0 == w[1].0 {
                            return Err(PatternCompileError::DuplicateKeywordPat {
                                rule_name: self.rule_name.to_string(),
                                key: arena.resolve_key(w[0].0).to_string(),
                            });
                        }
                    }

                    prog.ops.push(MatchOp::CheckHeadArityKwargs {
                        head: *head,
                        arity,
                        kw_arity: sorted_kw.len() as u16,
                    });
                    for (kw_idx, &(key, _)) in sorted_kw.iter().enumerate() {
                        prog.ops.push(MatchOp::CheckKwargKey {
                            kw_idx0: kw_idx as u16,
                            key,
                        });
                    }
                    for (i, child) in args.iter().enumerate() {
                        if matches!(child, Pat::Any) {
                            continue;
                        }
                        prog.ops.push(MatchOp::PushChild { idx0: i as u16 });
                        let child_bloom = Self::required_bloom(child, arena);
                        if child_bloom != 0 && matches!(child, Pat::App { .. } | Pat::List(_)) {
                            prog.ops.push(MatchOp::CheckSymBloom(child_bloom));
                        }
                        self.emit_pat(child, arena, prog)?;
                        prog.ops.push(MatchOp::PopParent);
                    }
                    for (kw_idx, &(_, kw_pat)) in sorted_kw.iter().enumerate() {
                        if matches!(kw_pat, Pat::Any) {
                            continue;
                        }
                        prog.ops.push(MatchOp::PushKwargChild {
                            kw_idx0: kw_idx as u16,
                        });
                        let child_bloom = Self::required_bloom(kw_pat, arena);
                        if child_bloom != 0 && matches!(kw_pat, Pat::App { .. } | Pat::List(_)) {
                            prog.ops.push(MatchOp::CheckSymBloom(child_bloom));
                        }
                        self.emit_pat(kw_pat, arena, prog)?;
                        prog.ops.push(MatchOp::PopParent);
                    }
                    return Ok(());
                }

                for (i, child) in args.iter().enumerate() {
                    if matches!(child, Pat::Any) {
                        continue;
                    }
                    prog.ops.push(MatchOp::PushChild { idx0: i as u16 });
                    let child_bloom = Self::required_bloom(child, arena);
                    if child_bloom != 0 && matches!(child, Pat::App { .. } | Pat::List(_)) {
                        prog.ops.push(MatchOp::CheckSymBloom(child_bloom));
                    }
                    self.emit_pat(child, arena, prog)?;
                    prog.ops.push(MatchOp::PopParent);
                }
                Ok(())
            }
        }
    }

    fn emit_list_pat(
        &mut self,
        items: &[Pat],
        arena: &DagArena,
        prog: &mut MatchProgram,
    ) -> Result<(), PatternCompileError> {
        let rest_positions: Vec<usize> = items
            .iter()
            .enumerate()
            .filter_map(|(i, p)| matches!(p, Pat::Rest(_)).then_some(i))
            .collect();

        if rest_positions.len() > 1 {
            return Err(PatternCompileError::MultipleRestInNode {
                rule_name: self.rule_name.to_string(),
            });
        }

        if let Some(&rest_idx) = rest_positions.first() {
            let prefix_len = rest_idx as u16;
            let suffix_len = (items.len() - 1 - rest_idx) as u16;
            let min_arity = prefix_len + suffix_len;
            prog.ops.push(MatchOp::CheckListMinArity { min_arity });

            for (i, child) in items[..rest_idx].iter().enumerate() {
                if !matches!(child, Pat::Any) {
                    prog.ops.push(MatchOp::PushChild { idx0: i as u16 });
                    self.emit_pat(child, arena, prog)?;
                    prog.ops.push(MatchOp::PopParent);
                }
            }

            for (offset, child) in items[rest_idx + 1..].iter().enumerate() {
                let from_end = suffix_len - (offset as u16);
                if !matches!(child, Pat::Any) {
                    prog.ops.push(MatchOp::PushListTailChild { from_end });
                    self.emit_pat(child, arena, prog)?;
                    prog.ops.push(MatchOp::PopParent);
                }
            }

            let (rest_slot, is_fresh) = match &items[rest_idx] {
                Pat::Rest(Some(name)) => {
                    let (slot, fresh) = self.mark_or_check_emitted(name);
                    (Some(slot), fresh)
                }
                Pat::Rest(None) => (None, false),
                _ => unreachable!(),
            };

            prog.ops.push(MatchOp::BindListRest {
                slot: rest_slot,
                prefix: prefix_len,
                suffix: suffix_len,
                is_fresh,
            });
            Ok(())
        } else {
            let arity = items.len() as u16;
            prog.ops.push(MatchOp::CheckHeadArity {
                head: HeadId::LIST,
                arity,
            });
            for (i, child) in items.iter().enumerate() {
                if !matches!(child, Pat::Any) {
                    prog.ops.push(MatchOp::PushChild { idx0: i as u16 });
                    self.emit_pat(child, arena, prog)?;
                    prog.ops.push(MatchOp::PopParent);
                }
            }
            Ok(())
        }
    }

    fn emit_ac_pat(
        &mut self,
        head: HeadId,
        args: &[Pat],
        arena: &DagArena,
        prog: &mut MatchProgram,
    ) -> Result<(), PatternCompileError> {
        let mut rest_pat: Option<&Option<String>> = None;
        let mut grounds: Vec<&Pat> = Vec::new();
        let mut compounds: Vec<&Pat> = Vec::new();
        let mut vars_and_wilds: Vec<&Pat> = Vec::new();

        for p in args {
            match p {
                Pat::Rest(name_opt) => {
                    if rest_pat.is_some() {
                        return Err(PatternCompileError::MultipleRestInNode {
                            rule_name: self.rule_name.to_string(),
                        });
                    }
                    rest_pat = Some(name_opt);
                }
                Pat::Lit(_) | Pat::Pin(_) => grounds.push(p),
                Pat::App { .. } | Pat::List(_) => compounds.push(p),
                Pat::Var(_) | Pat::Any => vars_and_wilds.push(p),
            }
        }

        // Architecture §5.3:
        // 1. Ground constants / pinned values (`^v`, literals)
        // 2. Compound subpatterns with known `HeadId`, ordered most-specific first
        compounds.sort_by(|a, b| Self::pat_specificity(b).cmp(&Self::pat_specificity(a)));

        let mut compiled_items = Vec::with_capacity(grounds.len() + compounds.len() + vars_and_wilds.len());

        for p in grounds {
            match p {
                Pat::Lit(v) => compiled_items.push(AcItemKind::GroundLit(*v)),
                Pat::Pin(v) => compiled_items.push(AcItemKind::GroundPin(*v)),
                _ => unreachable!(),
            }
        }

        for p in compounds {
            match p {
                Pat::App {
                    head: sub_head, ..
                } => {
                    let req_bloom = Self::required_bloom(p, arena);
                    let subprog = self.compile_subprogram(p, arena)?;
                    compiled_items.push(AcItemKind::Compound {
                        expected_head: Some(*sub_head),
                        required_bloom: req_bloom,
                        subprog,
                    });
                }
                Pat::List(_) => {
                    let req_bloom = Self::required_bloom(p, arena);
                    let subprog = self.compile_subprogram(p, arena)?;
                    compiled_items.push(AcItemKind::Compound {
                        expected_head: Some(HeadId::LIST),
                        required_bloom: req_bloom,
                        subprog,
                    });
                }
                _ => unreachable!(),
            }
        }

        // 3. Now partition `vars_and_wilds` (taking into account variables bound inside `compounds`!):
        //    0 -> Already-bound variable (`BoundVar`)
        //    1 -> Constrained fresh variable (has hoisted 1-slot predicate -> prunes candidates immediately!)
        //    2 -> Unconstrained fresh variable / `_` (placed last so `.rev()` tries it as associative absorber first!)
        vars_and_wilds.sort_by_key(|p| match p {
            Pat::Var(name) => {
                let slot = self.slot_names[name];
                if self.emitted_slots.contains(&slot) {
                    0u8
                } else if self.slot_has_hoisted_pred[slot as usize] {
                    1u8
                } else {
                    2u8
                }
            }
            Pat::Any => 2u8,
            _ => unreachable!(),
        });

        // A repeated variable must equal a single operand, so it can never absorb several of them.
        let is_repeated =
            |name: &String| args.iter().filter(|p| matches!(p, Pat::Var(n) if n == name)).count() > 1;

        let mut fresh_wildcard_positions = Vec::new();
        for p in vars_and_wilds {
            match p {
                Pat::Any => {
                    fresh_wildcard_positions.push(compiled_items.len());
                    compiled_items.push(AcItemKind::AnonWildcard);
                }
                Pat::Var(name) => {
                    let (slot, is_fresh) = self.mark_or_check_emitted(name);
                    if is_fresh {
                        if !self.slot_forbids_multi_ac[slot as usize] && !is_repeated(name) {
                            fresh_wildcard_positions.push(compiled_items.len());
                        }
                        compiled_items.push(AcItemKind::FreshVar(slot));
                    } else {
                        compiled_items.push(AcItemKind::BoundVar(slot));
                    }
                }
                _ => unreachable!(),
            }
        }

        let compiled_rest = match rest_pat {
            None => None,
            Some(None) => Some(None),
            Some(Some(name)) => {
                let (slot, is_fresh) = self.mark_or_check_emitted(name);
                Some(Some((slot, is_fresh)))
            }
        };

        let plan_idx = prog.ac_plans.len() as u16;
        prog.ac_plans.push(AcPlan {
            head,
            items: compiled_items,
            fresh_wildcard_positions,
            rest: compiled_rest,
        });
        prog.ops.push(MatchOp::AcMatch { head, plan_idx });
        Ok(())
    }

    fn compile_rhs_checked(
        &self,
        rhs: &Rhs,
        allowed_slots: Option<&HashSet<Slot>>,
    ) -> Result<CompiledRhs, PatternCompileError> {
        match rhs {
            Rhs::Lit(v) => Ok(CompiledRhs::Lit(*v)),
            Rhs::FnRef(slot) => Ok(CompiledRhs::FnRef(*slot)),
            Rhs::Var(name) => {
                let &slot = self.slot_names.get(name).ok_or_else(|| {
                    PatternCompileError::UnboundRhsVar {
                        rule_name: self.rule_name.to_string(),
                        var: name.clone(),
                    }
                })?;
                if let Some(allowed) = allowed_slots {
                    if !allowed.contains(&slot) {
                        return Err(PatternCompileError::UnboundRhsVar {
                            rule_name: self.rule_name.to_string(),
                            var: name.clone(),
                        });
                    }
                }
                Ok(CompiledRhs::Slot(slot))
            }
            Rhs::App { head, args, kwargs } => {
                let mut compiled_args = Vec::with_capacity(args.len());
                for a in args {
                    compiled_args.push(self.compile_rhs_checked(a, allowed_slots)?);
                }
                let mut compiled_kw = Vec::with_capacity(kwargs.len());
                for (k, kr) in kwargs {
                    compiled_kw.push((*k, self.compile_rhs_checked(kr, allowed_slots)?));
                }
                Ok(CompiledRhs::App {
                    head: *head,
                    args: compiled_args,
                    kwargs: compiled_kw,
                })
            }
            Rhs::Call {
                target,
                args,
                kwargs,
            } => {
                let comp_target = Box::new(self.compile_rhs_checked(target, allowed_slots)?);
                let mut compiled_args = Vec::with_capacity(args.len());
                for a in args {
                    compiled_args.push(self.compile_rhs_checked(a, allowed_slots)?);
                }
                let mut compiled_kw = Vec::with_capacity(kwargs.len());
                for (k, kr) in kwargs {
                    compiled_kw.push((*k, self.compile_rhs_checked(kr, allowed_slots)?));
                }
                Ok(CompiledRhs::Call {
                    target: comp_target,
                    args: compiled_args,
                    kwargs: compiled_kw,
                })
            }
            Rhs::List(items) => {
                let mut compiled = Vec::with_capacity(items.len());
                for it in items {
                    compiled.push(self.compile_rhs_checked(it, allowed_slots)?);
                }
                Ok(CompiledRhs::List(compiled))
            }
            Rhs::Eval(f) => Ok(CompiledRhs::Eval(f.clone())),
        }
    }

    fn compile_guard_rhs(&self, rhs: &Rhs) -> Result<CompiledRhs, PatternCompileError> {
        self.compile_rhs_checked(rhs, None).map_err(|e| match e {
            PatternCompileError::UnboundRhsVar { rule_name, var } => {
                PatternCompileError::UnboundGuardVar { rule_name, var }
            }
            other => other,
        })
    }

    fn lookup_guard_slot(&self, var: &str) -> Result<Slot, PatternCompileError> {
        self.slot_names
            .get(var)
            .copied()
            .ok_or_else(|| PatternCompileError::UnboundGuardVar {
                rule_name: self.rule_name.to_string(),
                var: var.to_string(),
            })
    }

    fn compile_guard(&self, guard: &Guard) -> Result<CompiledGuard, PatternCompileError> {
        match guard {
            Guard::Always => Ok(CompiledGuard::Always),
            Guard::Contains { expr, sym } => Ok(CompiledGuard::Contains {
                expr: self.compile_guard_rhs(expr)?,
                sym: self.compile_guard_rhs(sym)?,
                negated: false,
            }),
            Guard::FreeOf { expr, sym } => Ok(CompiledGuard::Contains {
                expr: self.compile_guard_rhs(expr)?,
                sym: self.compile_guard_rhs(sym)?,
                negated: true,
            }),
            Guard::Not(g) => Ok(CompiledGuard::Not(Box::new(self.compile_guard(g)?))),
            Guard::And(a, b) => Ok(CompiledGuard::And(
                Box::new(self.compile_guard(a)?),
                Box::new(self.compile_guard(b)?),
            )),
            Guard::Or(a, b) => Ok(CompiledGuard::Or(
                Box::new(self.compile_guard(a)?),
                Box::new(self.compile_guard(b)?),
            )),
            Guard::IsNumber(v) => Ok(CompiledGuard::IsNumber(self.lookup_guard_slot(v)?)),
            Guard::IsExactInt(v) => Ok(CompiledGuard::IsExactInt(self.lookup_guard_slot(v)?)),
            Guard::IsFloat(v) => Ok(CompiledGuard::IsFloat(self.lookup_guard_slot(v)?)),
            Guard::IsRational(v) => Ok(CompiledGuard::IsRational(self.lookup_guard_slot(v)?)),
            Guard::IsSym(v) => Ok(CompiledGuard::IsSym(self.lookup_guard_slot(v)?)),
            Guard::IsStr(v) => Ok(CompiledGuard::IsStr(self.lookup_guard_slot(v)?)),
            Guard::IsList(v) => Ok(CompiledGuard::IsList(self.lookup_guard_slot(v)?)),
            Guard::IsPositive(v) => Ok(CompiledGuard::IsPositive(self.lookup_guard_slot(v)?)),
            Guard::IsReal(v) => Ok(CompiledGuard::IsReal(self.lookup_guard_slot(v)?)),
            Guard::Cmp { op, lhs, rhs } => Ok(CompiledGuard::Cmp {
                op: *op,
                lhs: self.compile_guard_rhs(lhs)?,
                rhs: self.compile_guard_rhs(rhs)?,
            }),
            Guard::Custom(f) => Ok(CompiledGuard::Custom(f.clone())),
            Guard::Eval {
                required_slots_mask,
                pred,
            } => Ok(CompiledGuard::Eval {
                mask: *required_slots_mask,
                pred: pred.clone(),
            }),
        }
    }

    fn flatten_and_conjuncts<'g>(guard: &'g Guard, out: &mut Vec<&'g Guard>) {
        match guard {
            Guard::Always => {}
            Guard::And(a, b) => {
                Self::flatten_and_conjuncts(a, out);
                Self::flatten_and_conjuncts(b, out);
            }
            other => out.push(other),
        }
    }

    /// Splits `guard` across top-level `&&` conjunctions and hoists 0-slot, 1-slot, and multi-slot guards!
    fn compile_and_hoist_guards(
        &mut self,
        guard: &Guard,
    ) -> Result<HoistedGuards, PatternCompileError> {
        let num_slots = self.slot_names.len();
        let mut hoisted = HoistedGuards {
            zero_slot: Vec::new(),
            per_slot: vec![Vec::new(); num_slots],
            multi_slot: Vec::new(),
            root_custom: Vec::new(),
        };

        let mut conjuncts = Vec::new();
        Self::flatten_and_conjuncts(guard, &mut conjuncts);

        for (order, conj) in conjuncts.into_iter().enumerate() {
            let cg = OrderedGuard {
                order: order as u32,
                guard: self.compile_guard(conj)?,
            };
            match cg.guard.required_slots_mask() {
                Some(0) => hoisted.zero_slot.push(cg),
                Some(mask) if mask.count_ones() == 1 => {
                    let s = mask.trailing_zeros() as usize;
                    hoisted.per_slot[s].push(cg);
                }
                Some(mask) => {
                    hoisted.multi_slot.push((mask, cg));
                }
                None => {
                    hoisted.root_custom.push(cg);
                }
            }
        }

        self.slot_has_hoisted_pred = hoisted.per_slot.iter().map(|v| !v.is_empty()).collect();
        self.slot_forbids_multi_ac = hoisted
            .per_slot
            .iter()
            .map(|preds| preds.iter().any(|p| p.guard.requires_atomic_value()))
            .collect();
        Ok(hoisted)
    }
}

// ============================================================================
// 3. First-Class `CompiledRule`, Binary-Searched AC Solver & Guard Execution
// ============================================================================

/// Compiled first-class rule (`Value::Rule(RuleId)` — `SPEC.md` §2.3, Architecture §5.1).
#[derive(Debug)]
pub struct CompiledRule {
    pub id: RuleId,
    pub name: String,
    pub is_concrete_subst: bool,
    pub(crate) spec: Rule,
    pub(crate) sig: RuleSignature,
    pub(crate) slot_names: HashMap<String, Slot>,
    pub(crate) prog: MatchProgram,
    pub(crate) guards: HoistedGuards,
    pub(crate) rhs: CompiledRhs,
}

#[derive(Clone, Debug)]
pub struct MatchHit {
    pub rule_id: RuleId,
    pub bindings: HashMap<String, Value>,
    pub stats: MatchStats,
}

#[derive(Copy, Clone, Debug)]
pub struct MatchStats {
    pub matched: bool,
    pub ac_backtracks: u64,
}

/// Mutable register + hoisted-guard bitmask state saved/restored across AC backtracking.
#[derive(Clone)]
struct MatchState {
    slots: SlotValues,
    bound_mask: u32,
    checked_multi: u64,
    /// Error from the earliest (in source order) failing conjunct, raised only if the match is accepted.
    pending_err: Option<Box<(u32, EvalError)>>,
}

impl MatchState {
    #[inline]
    fn new() -> Self {
        Self {
            slots: [None; MAX_SLOTS],
            bound_mask: 0,
            checked_multi: 0,
            pending_err: None,
        }
    }

    /// Evaluates one conjunct with source-order `&&` semantics, whatever order hoisting runs it in:
    /// conjuncts after a parked error are skipped, and an earlier `false` still rejects the match.
    fn run_guard(
        &mut self,
        arena: &mut DagArena,
        slot_names: &HashMap<String, Slot>,
        og: &OrderedGuard,
    ) -> bool {
        if self.pending_err.as_ref().is_some_and(|p| p.0 < og.order) {
            return true;
        }
        match og.guard.check(arena, &self.slots, slot_names) {
            Err(err) => {
                self.pending_err = Some(Box::new((og.order, err)));
                true
            }
            Ok(passed) => passed,
        }
    }
}

impl CompiledRule {
    pub(crate) fn compile(
        arena: &DagArena,
        id: RuleId,
        spec: Rule,
    ) -> Result<Self, PatternCompileError> {
        let is_concrete_subst = spec.lhs.is_concrete_subst_target();
        let mut compiler = RuleCompiler::new(&spec.name);

        // Phase 1: Collect pattern slots and validate parameter tuple structure.
        match &spec.lhs {
            RuleLhs::Unary(pat) => {
                compiler.collect_pat_slots(pat)?;
            }
            RuleLhs::Tuple(params) => {
                let mut seen_default = false;
                let mut seen_keys = HashSet::new();
                for p in params {
                    if p.default.is_some() {
                        seen_default = true;
                    } else if seen_default {
                        return Err(PatternCompileError::PositionalParamAfterDefault {
                            rule_name: spec.name.clone(),
                        });
                    }
                    if let Some(kid) = p.kw_name {
                        if !seen_keys.insert(kid) {
                            return Err(PatternCompileError::DuplicateKeywordPat {
                                rule_name: spec.name.clone(),
                                key: arena.resolve_key(kid).to_string(),
                            });
                        }
                    }
                    compiler.collect_pat_slots(&p.pat)?;
                }
            }
        }

        // Phase 2: Compile and hoist `where` guards onto slots!
        let guards = compiler.compile_and_hoist_guards(&spec.guard)?;

        // Phase 3: Emit bytecode program and compile defaults + RHS.
        let (sig, prog) = match &spec.lhs {
            RuleLhs::Unary(pat) => {
                let root_key = RuleCompiler::classify_root(pat);
                let prog = compiler.compile_unary_program(pat, arena)?;
                (RuleSignature::Unary { root_key }, prog)
            }
            RuleLhs::Tuple(params) => {
                let mut compiled_params = Vec::with_capacity(params.len());
                let mut min_pos = 0usize;
                let mut prefix_slots: HashSet<Slot> = HashSet::new();

                for p in params {
                    let def = match &p.default {
                        Some(def_rhs) => {
                            Some(compiler.compile_rhs_checked(def_rhs, Some(&prefix_slots))?)
                        }
                        None => {
                            min_pos += 1;
                            None
                        }
                    };
                    // Record slots bound by this parameter so subsequent defaults may reference earlier params.
                    let mut sub_collector = RuleCompiler::new(&spec.name);
                    sub_collector.collect_pat_slots(&p.pat)?;
                    for name in sub_collector.slot_names.keys() {
                        prefix_slots.insert(compiler.slot_names[name]);
                    }
                    compiled_params.push(CompiledParam {
                        kw_name: p.kw_name,
                        default: def,
                    });
                }

                let first_arg_key = params.first().map(|p0| RuleCompiler::classify_root(&p0.pat));
                let prog = compiler.compile_tuple_program(params, arena)?;
                (
                    RuleSignature::Tuple {
                        params: compiled_params,
                        min_pos,
                        max_pos: params.len(),
                        first_arg_key,
                    },
                    prog,
                )
            }
        };

        let rhs = compiler.compile_rhs_checked(&spec.rhs, None)?;
        let slot_names = compiler.slot_names;
        let name = spec.name.clone();

        Ok(Self {
            id,
            name,
            is_concrete_subst,
            spec,
            sig,
            slot_names,
            prog,
            guards,
            rhs,
        })
    }

    /// Unary/AST match entry point used by `rewrite` at each visited DAG node.
    pub(crate) fn try_match_unary(
        &self,
        arena: &mut DagArena,
        target: Value,
    ) -> Result<(Option<SlotValues>, u64), EvalError> {
        match &self.sig {
            RuleSignature::Unary { .. } => self.run_vm(arena, &[target], None),
            RuleSignature::Tuple {
                params,
                min_pos,
                max_pos,
                ..
            } if *min_pos <= 1 && *max_pos >= 1 => {
                // Single-arg tuple with optional defaults (e.g. `(x, tol: 1e-12) => ...`)
                let args = TupleArgs {
                    params,
                    positional: &[target],
                    keyword: &[],
                };
                self.run_vm(arena, &[target], Some(args))
            }
            RuleSignature::Tuple { .. } => Ok((None, 0)),
        }
    }

    /// Direct-call match entry point used by `call_callable(pos_args, kw_args)`.
    /// Returns `Ok(None)` if this clause's arity/keywords/pattern/guards do not match.
    pub(crate) fn try_match_call(
        &self,
        arena: &mut DagArena,
        pos_args: &[Value],
        kw_args: &[(KeyId, Value)],
    ) -> Result<(Option<SlotValues>, u64), EvalError> {
        match &self.sig {
            RuleSignature::Unary { .. } => {
                if pos_args.len() != 1 || !kw_args.is_empty() {
                    return Ok((None, 0));
                }
                self.run_vm(arena, &[pos_args[0]], None)
            }
            RuleSignature::Tuple {
                params,
                min_pos,
                max_pos,
                ..
            } => {
                let k = pos_args.len();
                if k > *max_pos {
                    return Ok((None, 0));
                }
                if k + kw_args.len() < *min_pos {
                    return Ok((None, 0));
                }

                // Verify all passed `kw_args` map to declared parameters in `params[k..]`.
                for &(key, _) in kw_args {
                    let Some(param_idx) = params.iter().position(|p| p.kw_name == Some(key)) else {
                        return Ok((None, 0));
                    };
                    if param_idx < k {
                        // Keyword argument was already supplied positionally!
                        return Ok((None, 0));
                    }
                }

                // Defaults are evaluated lazily by `LoadTupleArg`, so only check here that none is missing.
                let args = TupleArgs {
                    params,
                    positional: pos_args,
                    keyword: kw_args,
                };
                if (k..params.len()).any(|i| args.given(i).is_none() && params[i].default.is_none()) {
                    return Ok((None, 0));
                }
                let dummy = pos_args.first().copied().unwrap_or(Value::Int(0));
                self.run_vm(arena, &[dummy], Some(args))
            }
        }
    }

    pub(crate) fn accepts_kwarg(&self, key: KeyId) -> bool {
        match &self.sig {
            RuleSignature::Unary { .. } => false,
            RuleSignature::Tuple { params, .. } => params.iter().any(|p| p.kw_name == Some(key)),
        }
    }

    pub(crate) fn pos_arity_bounds(&self) -> (usize, usize) {
        match &self.sig {
            RuleSignature::Unary { .. } => (1, 1),
            RuleSignature::Tuple {
                min_pos, max_pos, ..
            } => (*min_pos, *max_pos),
        }
    }

    fn run_vm(
        &self,
        arena: &mut DagArena,
        initial_cursors: &[Value],
        tuple_args: Option<TupleArgs<'_>>,
    ) -> Result<(Option<SlotValues>, u64), EvalError> {
        let mut state = MatchState::new();
        // Hoisted 0-slot guards execute once upfront before touching any AST node!
        for g0 in &self.guards.zero_slot {
            if !state.run_guard(arena, &self.slot_names, g0) {
                return Ok((None, 0));
            }
        }

        let mut backtracks = 0u64;
        let matched = exec_program(
            arena,
            &self.prog,
            0,
            initial_cursors,
            tuple_args,
            &mut state,
            &mut backtracks,
            &self.guards,
            &self.slot_names,
            &mut |arena_end, st_end, _bt_end| {
                // Any multi-slot guards beyond index 63 (if ever >64) + custom guards run here.
                if self.guards.multi_slot.len() > 64 {
                    for (_, mg) in &self.guards.multi_slot[64..] {
                        if !st_end.run_guard(arena_end, &self.slot_names, mg) {
                            return Ok(false);
                        }
                    }
                }
                for cg in &self.guards.root_custom {
                    if !st_end.run_guard(arena_end, &self.slot_names, cg) {
                        return Ok(false);
                    }
                }
                match st_end.pending_err.take() {
                    Some(pending) => Err(pending.1),
                    None => Ok(true),
                }
            },
        )?;

        if matched {
            Ok((Some(state.slots), backtracks))
        } else {
            Ok((None, backtracks))
        }
    }
}

/// Binds `slot` to `val` and immediately evaluates all hoisted 1-slot predicates on `slot`
/// plus any multi-slot guards whose `required_slots_mask` just became satisfied!
#[inline]
fn bind_slot_and_check(
    arena: &mut DagArena,
    state: &mut MatchState,
    guards: &HoistedGuards,
    slot_names: &HashMap<String, Slot>,
    slot: Slot,
    val: Value,
) -> Result<bool, EvalError> {
    let s_idx = slot as usize;
    state.slots[s_idx] = Some(val);
    state.bound_mask |= 1u32 << (slot as u32);

    if let Some(preds) = guards.per_slot.get(s_idx) {
        for pred in preds {
            if !state.run_guard(arena, slot_names, pred) {
                return Ok(false);
            }
        }
    }

    for (g_idx, (req_mask, mg)) in guards.multi_slot.iter().take(64).enumerate() {
        let bit = 1u64 << (g_idx as u64);
        if (state.checked_multi & bit) == 0 && (state.bound_mask & *req_mask) == *req_mask {
            state.checked_multi |= bit;
            if !state.run_guard(arena, slot_names, mg) {
                return Ok(false);
            }
        }
    }

    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn exec_program(
    arena: &mut DagArena,
    prog: &MatchProgram,
    start_pc: usize,
    initial_cursors: &[Value],
    tuple_args: Option<TupleArgs<'_>>,
    state: &mut MatchState,
    backtracks: &mut u64,
    guards: &HoistedGuards,
    slot_names: &HashMap<String, Slot>,
    on_accept: &mut dyn FnMut(&mut DagArena, &mut MatchState, &mut u64) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    let mut cursors: Vec<Value> = initial_cursors.to_vec();
    let mut pc = start_pc;

    while pc < prog.ops.len() {
        let cur = *cursors.last().expect("non-empty cursor stack");
        match prog.ops[pc] {
            MatchOp::LoadTupleArg { idx0 } => {
                let targ = tuple_args
                    .expect("tuple_args present for LoadTupleArg")
                    .load(arena, idx0 as usize, &state.slots)?;
                *cursors.last_mut().unwrap() = targ;
            }
            MatchOp::CheckSymBloom(mask) => {
                if (arena.value_bloom(cur) & mask) != mask {
                    return Ok(false);
                }
            }
            MatchOp::CheckLit(v) => {
                if !arena.logical_eq(cur, v) {
                    return Ok(false);
                }
            }
            MatchOp::CheckPin(pinned) => {
                if !arena.logical_eq(cur, pinned) {
                    return Ok(false);
                }
            }
            MatchOp::Bind(slot) => {
                if !bind_slot_and_check(arena, state, guards, slot_names, slot, cur)? {
                    return Ok(false);
                }
            }
            MatchOp::CheckEq(slot) => {
                let expected = state.slots[slot as usize].expect("slot bound prior to CheckEq");
                if !arena.logical_eq(cur, expected) {
                    return Ok(false);
                }
            }
            MatchOp::CheckHeadArity { head, arity } => {
                if head == HeadId::LIST {
                    match cur {
                        Value::List(lid) if arena.list_buffer(lid).len() == (arity as usize) => {}
                        _ => return Ok(false),
                    }
                } else {
                    match cur {
                        Value::Expr(id) => {
                            let n = arena.node(id);
                            if n.head != head || n.args.len != arity || n.kwargs.len != 0 {
                                return Ok(false);
                            }
                        }
                        _ => return Ok(false),
                    }
                }
            }
            MatchOp::CheckHeadArityKwargs {
                head,
                arity,
                kw_arity,
            } => match cur {
                Value::Expr(id) => {
                    let n = arena.node(id);
                    if n.head != head || n.args.len != arity || n.kwargs.len != kw_arity {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            },
            MatchOp::CheckKwargKey { kw_idx0, key } => {
                let Value::Expr(id) = cur else {
                    return Ok(false);
                };
                if arena.kwargs_of(id)[kw_idx0 as usize].0 != key {
                    return Ok(false);
                }
            }
            MatchOp::CheckListMinArity { min_arity } => match cur {
                Value::List(lid) if arena.list_buffer(lid).len() >= (min_arity as usize) => {}
                _ => return Ok(false),
            },
            MatchOp::PushChild { idx0 } => {
                let child = match cur {
                    Value::Expr(id) => arena.args_of(id)[idx0 as usize],
                    Value::List(lid) => arena.list_elem_0based(lid, idx0 as usize),
                    _ => return Ok(false),
                };
                cursors.push(child);
            }
            MatchOp::PushKwargChild { kw_idx0 } => {
                let Value::Expr(id) = cur else {
                    return Ok(false);
                };
                let child = arena.kwargs_of(id)[kw_idx0 as usize].1;
                cursors.push(child);
            }
            MatchOp::PushListTailChild { from_end } => {
                let Value::List(lid) = cur else {
                    return Ok(false);
                };
                let len = arena.list_buffer(lid).len();
                let idx0 = len - (from_end as usize);
                let elem = arena.list_elem_0based(lid, idx0);
                cursors.push(elem);
            }
            MatchOp::PopParent => {
                cursors.pop();
            }
            MatchOp::BindListRest {
                slot,
                prefix,
                suffix,
                is_fresh,
            } => {
                if let Some(s) = slot {
                    let Value::List(lid) = cur else {
                        return Ok(false);
                    };
                    let len = arena.list_buffer(lid).len() as i64;
                    let start = (prefix as i64) + 1;
                    let end = len - (suffix as i64);
                    let slice_val = arena.list_slice_1based(lid, start, end)?;
                    if is_fresh {
                        if !bind_slot_and_check(arena, state, guards, slot_names, s, slice_val)? {
                            return Ok(false);
                        }
                    } else {
                        let prev = state.slots[s as usize].expect("rest slot previously bound");
                        if !arena.logical_eq(prev, slice_val) {
                            return Ok(false);
                        }
                    }
                }
            }
            MatchOp::AcMatch { head, plan_idx } => {
                let plan = &prog.ac_plans[plan_idx as usize];
                let next_pc = pc + 1;
                let saved_cursors = cursors;
                return exec_ac_match(
                    arena,
                    cur,
                    head,
                    plan,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    &mut |arena_inner, st_inner, bt_inner| {
                        exec_program(
                            arena_inner,
                            prog,
                            next_pc,
                            &saved_cursors,
                            tuple_args,
                            st_inner,
                            bt_inner,
                            guards,
                            slot_names,
                            on_accept,
                        )
                    },
                );
            }
            MatchOp::SymmetricMatch { head, pair_idx } => {
                let args = match cur {
                    Value::Expr(id) if arena.node(id).head == head && arena.node(id).kwargs.len == 0 => {
                        arena.args_of(id)
                    }
                    _ => return Ok(false),
                };
                let &[x, y] = args else {
                    return Ok(false);
                };
                let [first, second] = &prog.symmetric_pairs[pair_idx as usize];
                for (attempt, (for_first, for_second)) in [(x, y), (y, x)].into_iter().enumerate() {
                    if attempt > 0 {
                        *backtracks += 1;
                    }
                    let saved_state = state.clone();
                    // Each argument's program continues into the next, then into the rest of `prog`, so
                    // a later mismatch backtracks to the swapped order.
                    let matched = exec_program(
                        arena,
                        first,
                        0,
                        &[for_first],
                        None,
                        state,
                        backtracks,
                        guards,
                        slot_names,
                        &mut |arena, state, backtracks| {
                            exec_program(
                                arena,
                                second,
                                0,
                                &[for_second],
                                None,
                                state,
                                backtracks,
                                guards,
                                slot_names,
                                &mut |arena, state, backtracks| {
                                    exec_program(
                                        arena, prog, pc + 1, &cursors, tuple_args, state, backtracks,
                                        guards, slot_names, on_accept,
                                    )
                                },
                            )
                        },
                    )?;
                    if matched {
                        return Ok(true);
                    }
                    *state = saved_state;
                }
                return Ok(false);
            }
            MatchOp::Accept => {
                return on_accept(arena, state, backtracks);
            }
        }
        pc += 1;
    }
    Ok(false)
}

// --- Zero-Allocation `O(log k)` Binary Search on Canonically Sorted `Add` / `Mul` Args ---

#[derive(Copy, Clone)]
enum AdditiveBaseView<'a> {
    Single(Value),
    MulSlice(&'a [Value]),
}

#[inline]
fn additive_base_view(arena: &DagArena, term: Value) -> AdditiveBaseView<'_> {
    if let Value::Expr(id) = term {
        if arena.node(id).head == HeadId::MUL {
            let margs = arena.args_of(id);
            if !margs.is_empty() && margs[0].is_number() {
                if margs.len() == 2 {
                    return AdditiveBaseView::Single(margs[1]);
                } else {
                    return AdditiveBaseView::MulSlice(&margs[1..]);
                }
            }
        }
    }
    AdditiveBaseView::Single(term)
}

fn cmp_mul_slice_vs_value(arena: &DagArena, slice: &[Value], other: Value) -> Ordering {
    // `MulSlice` represents `Expr(Mul(slice[0..]))` with `slice.len() >= 2` and `0` kwargs (rank 4).
    match other {
        Value::Int(_)
        | Value::BigInt(_)
        | Value::Rational(_)
        | Value::Float(_)
        | Value::BigFloat(_)
        | Value::Bool(_)
        | Value::Str(_)
        | Value::Sym(_) => Ordering::Greater,
        Value::List(_) | Value::Rule(_) | Value::Builtin(_) => Ordering::Less,
        Value::Expr(oid) => {
            let onode = arena.node(oid);
            let ord = HeadId::MUL
                .cmp(&onode.head)
                .then_with(|| (slice.len() as u16).cmp(&onode.args.len))
                .then_with(|| 0u16.cmp(&onode.kwargs.len));
            if ord != Ordering::Equal {
                return ord;
            }
            for (&a, &b) in slice.iter().zip(arena.args_of(oid)) {
                let c = arena.total_cmp(a, b);
                if c != Ordering::Equal {
                    return c;
                }
            }
            Ordering::Equal
        }
    }
}

fn cmp_additive_bases(arena: &DagArena, a: AdditiveBaseView<'_>, b: AdditiveBaseView<'_>) -> Ordering {
    match (a, b) {
        (AdditiveBaseView::Single(va), AdditiveBaseView::Single(vb)) => arena.total_cmp(va, vb),
        (AdditiveBaseView::MulSlice(sa), AdditiveBaseView::Single(vb)) => {
            cmp_mul_slice_vs_value(arena, sa, vb)
        }
        (AdditiveBaseView::Single(va), AdditiveBaseView::MulSlice(sb)) => {
            cmp_mul_slice_vs_value(arena, sb, va).reverse()
        }
        (AdditiveBaseView::MulSlice(sa), AdditiveBaseView::MulSlice(sb)) => {
            let ord = sa.len().cmp(&sb.len());
            if ord != Ordering::Equal {
                return ord;
            }
            for (&xa, &xb) in sa.iter().zip(sb) {
                let c = arena.total_cmp(xa, xb);
                if c != Ordering::Equal {
                    return c;
                }
            }
            Ordering::Equal
        }
    }
}

/// Binary searches canonically sorted `Add` or `Mul` `args` in `O(log k)` for a ground constant / pinned / bound value!
fn find_ground_in_ac(
    arena: &DagArena,
    head: HeadId,
    args: &[Value],
    used: &[bool],
    target: Value,
) -> Option<usize> {
    if args.is_empty() {
        return None;
    }
    let matches_target = |cand: Value| arena.logical_eq(cand, target);

    // In canonical `Add` and `Mul`, at most one numeric constant exists and is always at `args[0]`.
    if target.is_number() {
        if !used[0] && matches_target(args[0]) {
            return Some(0);
        }
        return None;
    }

    let start = usize::from(args[0].is_number());
    let non_num = &args[start..];

    let rel_idx = if head == HeadId::MUL {
        let target_base = arena.split_multiplicative_factor(target).0;
        non_num
            .binary_search_by(|&elem| {
                let elem_base = arena.split_multiplicative_factor(elem).0;
                arena.total_cmp(elem_base, target_base)
            })
            .ok()?
    } else {
        let target_base = additive_base_view(arena, target);
        non_num
            .binary_search_by(|&elem| {
                let elem_base = additive_base_view(arena, elem);
                cmp_additive_bases(arena, elem_base, target_base)
            })
            .ok()?
    };

    let idx = start + rel_idx;
    if !used[idx] && matches_target(args[idx]) {
        Some(idx)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_ac_match(
    arena: &mut DagArena,
    cur: Value,
    head: HeadId,
    plan: &AcPlan,
    state: &mut MatchState,
    backtracks: &mut u64,
    guards: &HoistedGuards,
    slot_names: &HashMap<String, Slot>,
    continuation: &mut dyn FnMut(&mut DagArena, &mut MatchState, &mut u64) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    let args: Vec<Value> = match cur {
        Value::Expr(id) if arena.node(id).head == head && arena.node(id).kwargs.len == 0 => {
            arena.args_of(id).to_vec()
        }
        _ => return Ok(false),
    };

    let n = args.len();
    let m = plan.items.len();

    if n < m {
        return Ok(false);
    }

    if n > m && plan.rest.is_none() && plan.fresh_wildcard_positions.is_empty() {
        return Ok(false);
    }

    if n == m || plan.rest.is_some() {
        let mut used = vec![false; n];
        return ac_step(
            arena,
            plan,
            &args,
            &mut used,
            0,
            None,
            state,
            backtracks,
            guards,
            slot_names,
            continuation,
        );
    }

    // Associative remainder mode (`n > m && plan.rest.is_none()`):
    // Iterating `.rev()` tries unconstrained fresh wildcards first as the multi-element absorber,
    // and backtracks to constrained wildcards if needed!
    for (attempt_idx, &absorber_pos) in plan.fresh_wildcard_positions.iter().rev().enumerate() {
        if attempt_idx > 0 {
            *backtracks += 1;
        }
        let saved_state = state.clone();
        let mut used = vec![false; n];
        if ac_step(
            arena,
            plan,
            &args,
            &mut used,
            0,
            Some(absorber_pos),
            state,
            backtracks,
            guards,
            slot_names,
            continuation,
        )? {
            return Ok(true);
        }
        *state = saved_state;
    }

    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn ac_step(
    arena: &mut DagArena,
    plan: &AcPlan,
    args: &[Value],
    used: &mut [bool],
    item_idx: usize,
    absorber_pos: Option<usize>,
    state: &mut MatchState,
    backtracks: &mut u64,
    guards: &HoistedGuards,
    slot_names: &HashMap<String, Slot>,
    continuation: &mut dyn FnMut(&mut DagArena, &mut MatchState, &mut u64) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    if item_idx == plan.items.len() {
        if let Some(abs_idx) = absorber_pos {
            let rem = collect_unused_ac(arena, plan.head, args, used)?;
            if let AcItemKind::FreshVar(slot) = plan.items[abs_idx] {
                if !bind_slot_and_check(arena, state, guards, slot_names, slot, rem)? {
                    return Ok(false);
                }
            }
        } else if let Some(Some((rest_slot, is_fresh))) = plan.rest {
            let rem = collect_unused_ac(arena, plan.head, args, used)?;
            if is_fresh {
                if !bind_slot_and_check(arena, state, guards, slot_names, rest_slot, rem)? {
                    return Ok(false);
                }
            } else {
                let prev = state.slots[rest_slot as usize].expect("rest slot previously bound");
                if !arena.logical_eq(prev, rem) {
                    return Ok(false);
                }
            }
        }
        return continuation(arena, state, backtracks);
    }

    if absorber_pos == Some(item_idx) {
        return ac_step(
            arena,
            plan,
            args,
            used,
            item_idx + 1,
            absorber_pos,
            state,
            backtracks,
            guards,
            slot_names,
            continuation,
        );
    }

    match &plan.items[item_idx] {
        AcItemKind::GroundLit(lit) => {
            if let Some(k) = find_ground_in_ac(arena, plan.head, args, used, *lit) {
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    continuation,
                )?;
                used[k] = false;
                return Ok(ok);
            }
            Ok(false)
        }
        AcItemKind::GroundPin(pinned) => {
            if let Some(k) = find_ground_in_ac(arena, plan.head, args, used, *pinned) {
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    continuation,
                )?;
                used[k] = false;
                return Ok(ok);
            }
            Ok(false)
        }
        AcItemKind::BoundVar(slot) => {
            let expected = state.slots[*slot as usize].expect("bound prior to BoundVar");
            if let Some(k) = find_ground_in_ac(arena, plan.head, args, used, expected) {
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    continuation,
                )?;
                used[k] = false;
                return Ok(ok);
            }
            Ok(false)
        }
        AcItemKind::Compound {
            expected_head,
            required_bloom,
            subprog,
        } => {
            let mut had_candidate = false;
            for k in 0..args.len() {
                if used[k] {
                    continue;
                }
                let cand = args[k];
                if let Some(h) = expected_head {
                    if *h == HeadId::LIST {
                        if !matches!(cand, Value::List(_)) {
                            continue;
                        }
                    } else {
                        match cand {
                            Value::Expr(id) if arena.node(id).head == *h => {}
                            _ => continue,
                        }
                    }
                }
                if *required_bloom != 0
                    && (arena.value_bloom(cand) & *required_bloom) != *required_bloom
                {
                    continue;
                }

                if had_candidate {
                    *backtracks += 1;
                }
                had_candidate = true;

                let saved_state = state.clone();
                used[k] = true;
                let sub_cursors = [cand];
                let ok = exec_program(
                    arena,
                    subprog,
                    0,
                    &sub_cursors,
                    None,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    &mut |arena_inner, st_inner, bt_inner| {
                        ac_step(
                            arena_inner,
                            plan,
                            args,
                            used,
                            item_idx + 1,
                            absorber_pos,
                            st_inner,
                            bt_inner,
                            guards,
                            slot_names,
                            continuation,
                        )
                    },
                )?;
                used[k] = false;
                if ok {
                    return Ok(true);
                }
                *state = saved_state;
            }
            Ok(false)
        }
        AcItemKind::FreshVar(slot) => {
            let mut had_candidate = false;
            for k in 0..args.len() {
                if used[k] {
                    continue;
                }
                let saved_state = state.clone();
                // Hoisted 1-slot & ready multi-slot predicates execute IMMEDIATELY here:
                // invalid candidates are rejected before recursing into remaining AC items!
                if !bind_slot_and_check(arena, state, guards, slot_names, *slot, args[k])? {
                    *state = saved_state;
                    continue;
                }

                if had_candidate {
                    *backtracks += 1;
                }
                had_candidate = true;

                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    continuation,
                )?;
                used[k] = false;
                if ok {
                    return Ok(true);
                }
                *state = saved_state;
            }
            Ok(false)
        }
        AcItemKind::AnonWildcard => {
            let mut had_candidate = false;
            for k in 0..args.len() {
                if used[k] {
                    continue;
                }
                if had_candidate {
                    *backtracks += 1;
                }
                had_candidate = true;

                let saved_state = state.clone();
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    state,
                    backtracks,
                    guards,
                    slot_names,
                    continuation,
                )?;
                used[k] = false;
                if ok {
                    return Ok(true);
                }
                *state = saved_state;
            }
            Ok(false)
        }
    }
}

fn collect_unused_ac(
    arena: &mut DagArena,
    head: HeadId,
    args: &[Value],
    used: &[bool],
) -> Result<Value, EvalError> {
    let mut rem: Vec<Value> = Vec::new();
    for (k, &is_used) in used.iter().enumerate() {
        if !is_used {
            rem.push(args[k]);
        }
    }
    match rem.len() {
        0 => Ok(if head == HeadId::ADD {
            Value::Int(0)
        } else {
            Value::Int(1)
        }),
        1 => Ok(rem[0]),
        _ => arena.app(head, rem),
    }
}

// ============================================================================
// 4. Discrimination-Tree `CompiledRuleSet` (`ListBuffer::RuleSet`)
// ============================================================================

/// Discrimination-indexed ruleset backing `ListBuffer::RuleSet(Arc<CompiledRuleSet>)` (`SPEC.md` §4.1, Architecture §5.1).
#[derive(Debug)]
pub struct CompiledRuleSet {
    rule_ids: Vec<RuleId>,
    pub(crate) rules: Vec<Arc<CompiledRule>>,
    // Unary index (used by `rewrite` DAG passes and 1-arg 0-kwarg direct calls):
    unary_exact_buckets: HashMap<(HeadId, u16), Vec<usize>>,
    unary_variadic_buckets: HashMap<HeadId, Vec<(u16, usize)>>,
    unary_any_bucket: Vec<usize>,
    // Direct-call index on first argument `pos_args[0]` (plus 0-arg bucket):
    call_exact_buckets: HashMap<(HeadId, u16), Vec<usize>>,
    call_variadic_buckets: HashMap<HeadId, Vec<(u16, usize)>>,
    call_any_bucket: Vec<usize>,
    zero_arg_bucket: Vec<usize>,
}

/// Type alias preserving convenient naming alongside `CompiledRuleSet`.
pub type RuleSet = CompiledRuleSet;

impl CompiledRuleSet {
    /// Builds a discrimination-indexed `CompiledRuleSet` from arena `RuleId`s while preserving exact 1-based list order.
    pub(crate) fn from_rule_ids(
        arena_rules: &[Arc<CompiledRule>],
        rule_ids: Vec<RuleId>,
    ) -> Self {
        let mut rules = Vec::with_capacity(rule_ids.len());
        let mut unary_exact_buckets: HashMap<(HeadId, u16), Vec<usize>> = HashMap::new();
        let mut unary_variadic_buckets: HashMap<HeadId, Vec<(u16, usize)>> = HashMap::new();
        let mut unary_any_bucket: Vec<usize> = Vec::new();

        let mut call_exact_buckets: HashMap<(HeadId, u16), Vec<usize>> = HashMap::new();
        let mut call_variadic_buckets: HashMap<HeadId, Vec<(u16, usize)>> = HashMap::new();
        let mut call_any_bucket: Vec<usize> = Vec::new();
        let mut zero_arg_bucket: Vec<usize> = Vec::new();

        let insert_key = |rk: RootKey,
                          idx: usize,
                          exact: &mut HashMap<(HeadId, u16), Vec<usize>>,
                          variadic: &mut HashMap<HeadId, Vec<(u16, usize)>>,
                          any: &mut Vec<usize>| {
            match rk {
                RootKey::ExactHeadArity(h, a) => exact.entry((h, a)).or_default().push(idx),
                RootKey::VariadicHead { head, min_arity } => {
                    variadic.entry(head).or_default().push((min_arity, idx));
                }
                RootKey::Any => any.push(idx),
            }
        };

        for (idx, &rid) in rule_ids.iter().enumerate() {
            let compiled = arena_rules[rid.0 as usize].clone();
            match &compiled.sig {
                RuleSignature::Unary { root_key } => {
                    insert_key(
                        *root_key,
                        idx,
                        &mut unary_exact_buckets,
                        &mut unary_variadic_buckets,
                        &mut unary_any_bucket,
                    );
                    insert_key(
                        *root_key,
                        idx,
                        &mut call_exact_buckets,
                        &mut call_variadic_buckets,
                        &mut call_any_bucket,
                    );
                }
                RuleSignature::Tuple {
                    min_pos,
                    max_pos,
                    first_arg_key,
                    ..
                } => {
                    if *min_pos == 0 {
                        zero_arg_bucket.push(idx);
                    }
                    if let Some(rk0) = first_arg_key {
                        if *min_pos <= 1 && *max_pos >= 1 {
                            insert_key(
                                *rk0,
                                idx,
                                &mut unary_exact_buckets,
                                &mut unary_variadic_buckets,
                                &mut unary_any_bucket,
                            );
                        }
                        insert_key(
                            *rk0,
                            idx,
                            &mut call_exact_buckets,
                            &mut call_variadic_buckets,
                            &mut call_any_bucket,
                        );
                    }
                }
            }
            rules.push(compiled);
        }

        Self {
            rule_ids,
            rules,
            unary_exact_buckets,
            unary_variadic_buckets,
            unary_any_bucket,
            call_exact_buckets,
            call_variadic_buckets,
            call_any_bucket,
            zero_arg_bucket,
        }
    }

    /// Convenience helper that compiles `specs` into `arena` and returns the `Arc<CompiledRuleSet>`.
    pub fn compile(
        arena: &mut DagArena,
        specs: Vec<Rule>,
    ) -> Result<Arc<Self>, PatternCompileError> {
        let mut ids = Vec::with_capacity(specs.len());
        for spec in specs {
            let Value::Rule(rid) = arena.compile_rule(spec)? else {
                unreachable!()
            };
            ids.push(rid);
        }
        Ok(Arc::new(Self::from_rule_ids(&arena.rules, ids)))
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.rule_ids.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rule_ids.is_empty()
    }

    #[inline]
    pub fn rule_ids(&self) -> &[RuleId] {
        &self.rule_ids
    }

    pub fn rule_name(&self, id: RuleId) -> &str {
        self.rules
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.name.as_str())
            .unwrap_or("<unknown>")
    }

    fn lookup_buckets(
        arena: &DagArena,
        target: Value,
        exact_buckets: &HashMap<(HeadId, u16), Vec<usize>>,
        variadic_buckets: &HashMap<HeadId, Vec<(u16, usize)>>,
        any_bucket: &[usize],
        out: &mut Vec<usize>,
    ) {
        out.clear();
        let head_arity = match target {
            Value::Expr(id) => {
                let n = arena.node(id);
                Some((n.head, n.args.len))
            }
            Value::List(lid) => {
                let len = u16::try_from(arena.list_buffer(lid).len()).unwrap_or(u16::MAX);
                Some((HeadId::LIST, len))
            }
            _ => None,
        };

        if let Some((head, arity)) = head_arity {
            if let Some(exact) = exact_buckets.get(&(head, arity)) {
                out.extend_from_slice(exact);
            }
            if let Some(vars) = variadic_buckets.get(&head) {
                for &(min_arity, ridx) in vars {
                    if arity >= min_arity {
                        out.push(ridx);
                    }
                }
            }
        }

        out.extend_from_slice(any_bucket);
        if out.len() > 1 {
            out.sort_unstable();
            out.dedup();
        }
    }

    /// Collects candidate rule indices for unary/AST matching (`rewrite`) in declaration order.
    pub(crate) fn unary_candidate_indices(
        &self,
        arena: &DagArena,
        target: Value,
        out: &mut Vec<usize>,
    ) {
        Self::lookup_buckets(
            arena,
            target,
            &self.unary_exact_buckets,
            &self.unary_variadic_buckets,
            &self.unary_any_bucket,
            out,
        );
    }

    /// Collects candidate rule indices for direct call `(pos_args, kw_args)` in declaration order.
    pub(crate) fn call_candidate_indices(
        &self,
        arena: &DagArena,
        pos_args: &[Value],
        kw_args: &[(KeyId, Value)],
        out: &mut Vec<usize>,
    ) {
        if let Some(&first_pos) = pos_args.first() {
            Self::lookup_buckets(
                arena,
                first_pos,
                &self.call_exact_buckets,
                &self.call_variadic_buckets,
                &self.call_any_bucket,
                out,
            );
        } else if !kw_args.is_empty() {
            // Arg 0 might be supplied via keyword or default: check all rules that accept <= 0 required positional args.
            out.clear();
            out.extend_from_slice(&self.zero_arg_bucket);
            for (idx, r) in self.rules.iter().enumerate() {
                if matches!(&r.sig, RuleSignature::Tuple { params, .. } if params.first().and_then(|p| p.kw_name).is_some())
                {
                    out.push(idx);
                }
            }
            out.sort_unstable();
            out.dedup();
        } else {
            out.clear();
            out.extend_from_slice(&self.zero_arg_bucket);
        }
    }

    /// Standalone unary pattern-match helper returning the first matching `MatchHit`, bindings, and AC backtracks.
    pub fn match_first(
        &self,
        arena: &mut DagArena,
        target: Value,
    ) -> Result<Option<MatchHit>, EvalError> {
        let mut cands = Vec::new();
        self.unary_candidate_indices(arena, target, &mut cands);
        for ridx in cands {
            let rule = &self.rules[ridx];
            let (slots_opt, ac_backtracks) = rule.try_match_unary(arena, target)?;
            if let Some(slots) = slots_opt {
                let mut bindings = HashMap::with_capacity(rule.slot_names.len());
                for (k, &s) in &rule.slot_names {
                    if let Some(v) = slots[s as usize] {
                        bindings.insert(k.clone(), v);
                    }
                }
                return Ok(Some(MatchHit {
                    rule_id: rule.id,
                    bindings,
                    stats: MatchStats {
                        matched: true,
                        ac_backtracks,
                    },
                }));
            }
        }
        Ok(None)
    }
}

// ============================================================================
// 5. Direct Callable Dispatch (`DagArena::call_callable`)
// ============================================================================

fn format_call_args(arena: &DagArena, pos_args: &[Value], kw_args: &[(KeyId, Value)]) -> String {
    let mut parts = Vec::with_capacity(pos_args.len() + kw_args.len());
    for &a in pos_args {
        parts.push(arena.format_value(a));
    }
    for &(kid, kv) in kw_args {
        parts.push(format!(
            "{}: {}",
            arena.resolve_key(kid),
            arena.format_value(kv)
        ));
    }
    parts.join(", ")
}

pub(crate) fn call_callable_impl(
    arena: &mut DagArena,
    callable: Value,
    pos_args: &[Value],
    kw_args: &[(KeyId, Value)],
) -> Result<Value, EvalError> {
    // Reject duplicate keyword arguments at the call site.
    if kw_args.len() > 1 {
        let mut seen = HashSet::with_capacity(kw_args.len());
        for &(k, _) in kw_args {
            if !seen.insert(k) {
                return Err(EvalError::DuplicateKeywordArg {
                    key: arena.resolve_key(k).to_string(),
                });
            }
        }
    }

    match callable {
        Value::Rule(rid) => {
            let rule = arena.compiled_rule(rid).clone();
            for &(k, _) in kw_args {
                if !rule.accepts_kwarg(k) {
                    return Err(EvalError::UnknownKeywordArg {
                        key: arena.resolve_key(k).to_string(),
                    });
                }
            }
            let (min_pos, max_pos) = rule.pos_arity_bounds();
            let found = pos_args.len();
            if found > max_pos || found + kw_args.len() < min_pos {
                return Err(EvalError::ArityMismatch {
                    callable: rule.name.clone(),
                    expected_min: min_pos,
                    expected_max: Some(max_pos),
                    found,
                });
            }
            let (slots_opt, _) = rule.try_match_call(arena, pos_args, kw_args)?;
            if let Some(slots) = slots_opt {
                rule.rhs.eval(arena, &slots)
            } else {
                Err(EvalError::MatchError {
                    callable: rule.name.clone(),
                    args: format_call_args(arena, pos_args, kw_args),
                })
            }
        }
        Value::List(lid) => {
            let Some(rs) = arena.list_ruleset(lid) else {
                return Err(EvalError::NotCallable);
            };

            // Validate keyword names across all clauses in the ruleset.
            for &(k, _) in kw_args {
                if !rs.rules.iter().any(|r| r.accepts_kwarg(k)) {
                    return Err(EvalError::UnknownKeywordArg {
                        key: arena.resolve_key(k).to_string(),
                    });
                }
            }

            // Validate positional arity across all clauses in the ruleset.
            let found = pos_args.len();
            let mut global_min = usize::MAX;
            let mut global_max = 0usize;
            let mut any_arity_ok = false;
            for r in &rs.rules {
                let (rmin, rmax) = r.pos_arity_bounds();
                global_min = global_min.min(rmin);
                global_max = global_max.max(rmax);
                if found <= rmax && found + kw_args.len() >= rmin {
                    any_arity_ok = true;
                }
            }
            if !any_arity_ok {
                return Err(EvalError::ArityMismatch {
                    callable: format!("<ruleset[{}]>", rs.len()),
                    expected_min: global_min,
                    expected_max: Some(global_max),
                    found,
                });
            }

            let mut cands = Vec::new();
            rs.call_candidate_indices(arena, pos_args, kw_args, &mut cands);
            for ridx in cands {
                let rule = &rs.rules[ridx];
                let (slots_opt, _) = rule.try_match_call(arena, pos_args, kw_args)?;
                if let Some(slots) = slots_opt {
                    return rule.rhs.eval(arena, &slots);
                }
            }

            Err(EvalError::MatchError {
                callable: format!("<ruleset[{}]>", rs.len()),
                args: format_call_args(arena, pos_args, kw_args),
            })
        }
        Value::Builtin(bid) => call_builtin_impl(arena, bid, pos_args, kw_args),
        Value::Sym(sym_id) => {
            let hid = arena.sym_head(sym_id);
            arena.app_with_kwargs(hid, pos_args.to_vec(), kw_args.to_vec())
        }
        _ => Err(EvalError::NotCallable),
    }
}
