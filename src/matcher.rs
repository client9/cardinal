//! Bytecode pattern compiler, greedy-first AC multiset matcher, and discrimination-tree `RuleSet`.

use std::collections::HashMap;

use crate::pattern::{
    BoundVars, CmpOp, CustomGuardFn, Guard, Pat, PatternCompileError, Rhs, Rule, RuleId, Slot,
    MAX_SLOTS,
};
use crate::{DagArena, EvalError, HeadId, Value};

/// Stack-allocated register bank for bound pattern slots (zero heap allocation during matching).
pub type SlotValues = [Option<Value>; MAX_SLOTS];

// ============================================================================
// 1. Compiled Bytecode (`MatchOp`), AC Plans, Guards & RHS Templates
// ============================================================================

#[derive(Clone, Debug)]
pub(crate) enum MatchOp {
    /// Rejects in 1 CPU cycle if `(arena.value_bloom(cur) & mask) != mask`.
    CheckSymBloom(u64),
    /// Exact canonical `Value` match (`cur == lit`).
    CheckLit(Value),
    /// Pinned outer value match (`arena.structural_eq(cur, pinned)`).
    CheckPin(Value),
    /// First occurrence of a pattern slot: `slots[slot] = Some(cur)`.
    Bind(Slot),
    /// Subsequent occurrence of a pattern slot: `arena.structural_eq(cur, slots[slot])`.
    CheckEq(Slot),
    /// Requires `cur` to be `Expr` (or `List` if `head == LIST`) with exact `arity`.
    CheckHeadArity { head: HeadId, arity: u16 },
    /// Requires `cur` to be `List` with `len >= min_arity`.
    CheckListMinArity { min_arity: u16 },
    /// Pushes `cur`'s `idx0`-th child onto the cursor stack.
    PushChild { idx0: u16 },
    /// Pushes `cur` (`List`)'s child at `len - from_end` onto the cursor stack.
    PushListTailChild { from_end: u16 },
    /// Pops the current child cursor, restoring its parent.
    PopParent,
    /// Binds `cur[prefix + 1 ..= len - suffix]` into `slot` (if named).
    BindListRest {
        slot: Option<Slot>,
        prefix: u16,
        suffix: u16,
    },
    /// Invokes greedy-first AC multiset matching on `cur` (`Add` or `Mul`).
    AcMatch { head: HeadId, plan_idx: u16 },
    /// Evaluates the compiled `where` guard against `slots`.
    CheckGuard,
    /// Pattern (and guard, at root) succeeded!
    Accept,
}

#[derive(Clone, Debug)]
pub(crate) enum AcItemKind {
    /// Ground literal (`Value`), checked before any wildcard.
    GroundLit(Value),
    /// Pinned outer value (`^v`), checked before any wildcard.
    GroundPin(Value),
    /// Structured subpattern (`sin(u)`, `a * x`, `u ^ n`), optionally gated by `HeadId` and `sym_bloom`.
    Compound {
        expected_head: Option<HeadId>,
        required_bloom: u64,
        subprog: MatchProgram,
    },
    /// Already-bound slot (`CheckEq`).
    BoundVar(Slot),
    /// Fresh named wildcard (`Bind`).
    FreshVar(Slot),
    /// Anonymous wildcard `_`.
    AnonWildcard,
}

#[derive(Clone, Debug)]
pub(crate) struct AcPlan {
    pub head: HeadId,
    /// Subpatterns ordered greedy-first: Ground -> Compound -> BoundVar -> FreshVar/AnonWildcard.
    pub items: Vec<AcItemKind>,
    /// Indices into `items` that are `FreshVar` or `AnonWildcard` (eligible to absorb associative remainder when `rest.is_none()`).
    pub fresh_wildcard_positions: Vec<usize>,
    /// `None` = no `..rest`; `Some(None)` = anonymous `..`; `Some(Some(slot))` = `..name`.
    pub rest: Option<Option<Slot>>,
}

#[derive(Clone, Debug)]
pub(crate) struct MatchProgram {
    pub ops: Vec<MatchOp>,
    pub ac_plans: Vec<AcPlan>,
}

#[derive(Clone, Debug)]
pub(crate) enum CompiledRhs {
    Lit(Value),
    Slot(Slot),
    App {
        head: HeadId,
        args: Vec<CompiledRhs>,
    },
    List(Vec<CompiledRhs>),
}

impl CompiledRhs {
    pub(crate) fn eval(
        &self,
        arena: &mut DagArena,
        slots: &SlotValues,
    ) -> Result<Value, EvalError> {
        match self {
            Self::Lit(v) => Ok(*v),
            Self::Slot(s) => Ok(slots[*s as usize].expect("verified bound slot")),
            Self::App { head, args } => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(a.eval(arena, slots)?);
                }
                arena.app(*head, vals)
            }
            Self::List(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for it in items {
                    vals.push(it.eval(arena, slots)?);
                }
                Ok(arena.make_list(vals))
            }
        }
    }

    /// Evaluates pure read-only templates inside guards without mutating `DagArena` when possible;
    /// falls back to arena evaluation only if a guard constructs compound expressions.
    fn eval_readonly(&self, slots: &SlotValues) -> Option<Value> {
        match self {
            Self::Lit(v) => Some(*v),
            Self::Slot(s) => slots[*s as usize],
            Self::App { .. } | Self::List(_) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) enum CompiledGuard {
    Always,
    Contains {
        expr: CompiledRhs,
        sym: CompiledRhs,
    },
    Not(Box<CompiledGuard>),
    And(Box<CompiledGuard>, Box<CompiledGuard>),
    Or(Box<CompiledGuard>, Box<CompiledGuard>),
    IsNumber(Slot),
    IsExactInt(Slot),
    IsSym(Slot),
    Cmp {
        op: CmpOp,
        lhs: CompiledRhs,
        rhs: CompiledRhs,
    },
    Custom(CustomGuardFn),
}

impl CompiledGuard {
    pub(crate) fn check(
        &self,
        arena: &mut DagArena,
        slots: &SlotValues,
        slot_names: &HashMap<String, Slot>,
    ) -> Result<bool, EvalError> {
        match self {
            Self::Always => Ok(true),
            Self::Contains { expr, sym } => {
                let target_val = match expr.eval_readonly(slots) {
                    Some(v) => v,
                    None => expr.eval(arena, slots)?,
                };
                let sym_val = match sym.eval_readonly(slots) {
                    Some(v) => v,
                    None => sym.eval(arena, slots)?,
                };
                match sym_val {
                    Value::Sym(sid) => Ok(arena.contains_sym(target_val, sid)),
                    _ => Err(EvalError::TypeError(
                        "`contains(expr, sym)` second argument must evaluate to a symbol",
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
            Self::IsSym(s) => Ok(matches!(slots[*s as usize].unwrap(), Value::Sym(_))),
            Self::Cmp { op, lhs, rhs } => {
                let lv = match lhs.eval_readonly(slots) {
                    Some(v) => v,
                    None => lhs.eval(arena, slots)?,
                };
                let rv = match rhs.eval_readonly(slots) {
                    Some(v) => v,
                    None => rhs.eval(arena, slots)?,
                };
                match op {
                    CmpOp::Eq => Ok(arena.structural_eq(lv, rv)),
                    CmpOp::Ne => Ok(!arena.structural_eq(lv, rv)),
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
        }
    }
}

// ============================================================================
// 2. Pattern Compiler
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum RootKey {
    ExactHeadArity(HeadId, u16),
    VariadicHead { head: HeadId, min_arity: u16 },
    Any,
}

struct RuleCompiler<'a> {
    rule_name: &'a str,
    slot_names: HashMap<String, Slot>,
}

impl<'a> RuleCompiler<'a> {
    fn new(rule_name: &'a str) -> Self {
        Self {
            rule_name,
            slot_names: HashMap::new(),
        }
    }

    fn alloc_or_lookup_slot(&mut self, name: &str) -> Result<(Slot, bool), PatternCompileError> {
        if let Some(&existing) = self.slot_names.get(name) {
            return Ok((existing, false));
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
        Ok((slot, true))
    }

    /// Computes required `sym_bloom` mask of literal/pinned `SymId`s that MUST appear in any matching value.
    fn required_bloom(pat: &Pat, arena: &DagArena) -> u64 {
        match pat {
            Pat::Lit(v) | Pat::Pin(v) => arena.value_bloom(*v),
            Pat::App { args, .. } | Pat::List(args) => args
                .iter()
                .filter(|p| !matches!(p, Pat::Rest(_)))
                .fold(0u64, |acc, child| acc | Self::required_bloom(child, arena)),
            Pat::Any | Pat::Var(_) | Pat::Rest(_) => 0,
        }
    }

    fn classify_root(pat: &Pat) -> RootKey {
        match pat {
            Pat::App { head, args } if head.is_ac() => {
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
            Pat::App { head, args } => RootKey::ExactHeadArity(*head, args.len() as u16),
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

    fn compile_root_program(
        &mut self,
        pat: &Pat,
        arena: &DagArena,
        has_guard: bool,
    ) -> Result<MatchProgram, PatternCompileError> {
        let mut prog = MatchProgram {
            ops: Vec::new(),
            ac_plans: Vec::new(),
        };
        let bloom = Self::required_bloom(pat, arena);
        if bloom != 0 && matches!(pat, Pat::App { .. } | Pat::List(_)) {
            prog.ops.push(MatchOp::CheckSymBloom(bloom));
        }
        self.emit_pat(pat, arena, &mut prog)?;
        if has_guard {
            prog.ops.push(MatchOp::CheckGuard);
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
                let (slot, is_fresh) = self.alloc_or_lookup_slot(name)?;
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
            Pat::App { head, args } if head.is_ac() => {
                self.emit_ac_pat(*head, args, arena, prog)
            }
            Pat::App { head, args } => {
                for a in args {
                    if matches!(a, Pat::Rest(_)) {
                        return Err(PatternCompileError::RestOutsideAcOrList {
                            rule_name: self.rule_name.to_string(),
                        });
                    }
                }
                let arity = args.len() as u16;
                prog.ops.push(MatchOp::CheckHeadArity {
                    head: *head,
                    arity,
                });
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

            let rest_slot = match &items[rest_idx] {
                Pat::Rest(Some(name)) => {
                    let (slot, _) = self.alloc_or_lookup_slot(name)?;
                    Some(slot)
                }
                Pat::Rest(None) => None,
                _ => unreachable!(),
            };

            prog.ops.push(MatchOp::BindListRest {
                slot: rest_slot,
                prefix: prefix_len,
                suffix: suffix_len,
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
        let mut non_rest: Vec<&Pat> = Vec::with_capacity(args.len());

        for p in args {
            if let Pat::Rest(name_opt) = p {
                if rest_pat.is_some() {
                    return Err(PatternCompileError::MultipleRestInNode {
                        rule_name: self.rule_name.to_string(),
                    });
                }
                rest_pat = Some(name_opt);
            } else {
                non_rest.push(p);
            }
        }

        // Order non-rest subpatterns greedy-first (Architecture §5.3):
        //   0: Ground literals & pins (`Pat::Lit`, `Pat::Pin`)
        //   1: Known-head compound patterns (`Pat::App`, `Pat::List`)
        //   2: Already-bound variables (`Pat::Var` already in `self.slot_names`)
        //   3: Fresh variables & `_` (`Pat::Var` new, `Pat::Any`)
        let priority = |p: &Pat, known_slots: &HashMap<String, Slot>| -> u8 {
            match p {
                Pat::Lit(_) | Pat::Pin(_) => 0,
                Pat::App { .. } | Pat::List(_) => 1,
                Pat::Var(name) if known_slots.contains_key(name) => 2,
                Pat::Var(_) | Pat::Any => 3,
                Pat::Rest(_) => unreachable!(),
            }
        };

        // Stable sort by initial priority; note compiling compound subpatterns in priority order
        // may bind new variables that turn later `Pat::Var` items from FreshVar into BoundVar!
        let mut ordered = non_rest;
        ordered.sort_by_key(|p| priority(p, &self.slot_names));

        let mut compiled_items = Vec::with_capacity(ordered.len());
        // Process priority 0 & 1 first, then re-check priority 2 vs 3 for remaining `Var`s!
        let mut remaining_vars = Vec::new();
        for p in ordered {
            match p {
                Pat::Lit(v) => compiled_items.push(AcItemKind::GroundLit(*v)),
                Pat::Pin(v) => compiled_items.push(AcItemKind::GroundPin(*v)),
                Pat::App {
                    head: sub_head, ..
                } => {
                    let req_bloom = Self::required_bloom(p, arena);
                    let subprog = self.compile_subprogram(p, arena)?;
                    // Note: if `sub_head` is AC with `..rest` matching 0/1 items, wait:
                    // nested `Add` inside `Add` is already flattened by `Pat::add`, so `sub_head != head`!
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
                Pat::Var(_) | Pat::Any => remaining_vars.push(p),
                Pat::Rest(_) => unreachable!(),
            }
        }

        // Now split `remaining_vars` into already-bound (`CheckEq`) BEFORE fresh (`Bind`)!
        remaining_vars.sort_by_key(|p| match p {
            Pat::Var(name) if self.slot_names.contains_key(name) => 0u8,
            _ => 1u8,
        });

        let mut fresh_wildcard_positions = Vec::new();
        for p in remaining_vars {
            match p {
                Pat::Any => {
                    fresh_wildcard_positions.push(compiled_items.len());
                    compiled_items.push(AcItemKind::AnonWildcard);
                }
                Pat::Var(name) => {
                    let (slot, is_fresh) = self.alloc_or_lookup_slot(name)?;
                    if is_fresh {
                        fresh_wildcard_positions.push(compiled_items.len());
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
                let (slot, _is_fresh) = self.alloc_or_lookup_slot(name)?;
                Some(Some(slot))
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

    fn compile_rhs(&self, rhs: &Rhs) -> Result<CompiledRhs, PatternCompileError> {
        match rhs {
            Rhs::Lit(v) => Ok(CompiledRhs::Lit(*v)),
            Rhs::Var(name) => {
                let &slot = self.slot_names.get(name).ok_or_else(|| {
                    PatternCompileError::UnboundRhsVar {
                        rule_name: self.rule_name.to_string(),
                        var: name.clone(),
                    }
                })?;
                Ok(CompiledRhs::Slot(slot))
            }
            Rhs::App { head, args } => {
                let mut compiled = Vec::with_capacity(args.len());
                for a in args {
                    compiled.push(self.compile_rhs(a)?);
                }
                Ok(CompiledRhs::App {
                    head: *head,
                    args: compiled,
                })
            }
            Rhs::List(items) => {
                let mut compiled = Vec::with_capacity(items.len());
                for it in items {
                    compiled.push(self.compile_rhs(it)?);
                }
                Ok(CompiledRhs::List(compiled))
            }
        }
    }

    fn compile_guard_rhs(&self, rhs: &Rhs) -> Result<CompiledRhs, PatternCompileError> {
        self.compile_rhs(rhs).map_err(|e| match e {
            PatternCompileError::UnboundRhsVar { rule_name, var } => {
                PatternCompileError::UnboundGuardVar { rule_name, var }
            }
            other => other,
        })
    }

    fn compile_guard(&self, guard: &Guard) -> Result<CompiledGuard, PatternCompileError> {
        match guard {
            Guard::Always => Ok(CompiledGuard::Always),
            Guard::Contains { expr, sym } => Ok(CompiledGuard::Contains {
                expr: self.compile_guard_rhs(expr)?,
                sym: self.compile_guard_rhs(sym)?,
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
            Guard::IsNumber(v) => {
                let &s = self.slot_names.get(v).ok_or_else(|| {
                    PatternCompileError::UnboundGuardVar {
                        rule_name: self.rule_name.to_string(),
                        var: v.clone(),
                    }
                })?;
                Ok(CompiledGuard::IsNumber(s))
            }
            Guard::IsExactInt(v) => {
                let &s = self.slot_names.get(v).ok_or_else(|| {
                    PatternCompileError::UnboundGuardVar {
                        rule_name: self.rule_name.to_string(),
                        var: v.clone(),
                    }
                })?;
                Ok(CompiledGuard::IsExactInt(s))
            }
            Guard::IsSym(v) => {
                let &s = self.slot_names.get(v).ok_or_else(|| {
                    PatternCompileError::UnboundGuardVar {
                        rule_name: self.rule_name.to_string(),
                        var: v.clone(),
                    }
                })?;
                Ok(CompiledGuard::IsSym(s))
            }
            Guard::Cmp { op, lhs, rhs } => Ok(CompiledGuard::Cmp {
                op: *op,
                lhs: self.compile_guard_rhs(lhs)?,
                rhs: self.compile_guard_rhs(rhs)?,
            }),
            Guard::Custom(f) => Ok(CompiledGuard::Custom(f.clone())),
        }
    }
}

// ============================================================================
// 3. Bytecode Execution & Greedy-First AC Multiset Solver
// ============================================================================

pub(crate) struct CompiledRule {
    pub id: RuleId,
    pub name: String,
    root_key: RootKey,
    pub slot_names: HashMap<String, Slot>,
    pub prog: MatchProgram,
    pub guard: CompiledGuard,
    pub rhs: CompiledRhs,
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

impl CompiledRule {
    /// Matches `target` against this compiled rule, returning bound `SlotValues` on match + stats.
    pub(crate) fn try_match(
        &self,
        arena: &mut DagArena,
        target: Value,
    ) -> Result<(Option<SlotValues>, u64), EvalError> {
        let mut slots: SlotValues = [None; MAX_SLOTS];
        let mut backtracks = 0u64;
        let cursors = [target];
        let matched = exec_program(
            arena,
            &self.prog,
            0,
            &cursors,
            &mut slots,
            &mut backtracks,
            Some((&self.guard, &self.slot_names)),
            &mut |_arena, _slots, _bt| Ok(true),
        )?;
        if matched {
            Ok((Some(slots), backtracks))
        } else {
            Ok((None, backtracks))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_program(
    arena: &mut DagArena,
    prog: &MatchProgram,
    start_pc: usize,
    initial_cursors: &[Value],
    slots: &mut SlotValues,
    backtracks: &mut u64,
    root_guard: Option<(&CompiledGuard, &HashMap<String, Slot>)>,
    on_accept: &mut dyn FnMut(&mut DagArena, &mut SlotValues, &mut u64) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    let mut cursors: Vec<Value> = initial_cursors.to_vec();
    let mut pc = start_pc;

    while pc < prog.ops.len() {
        let cur = *cursors.last().expect("non-empty cursor stack");
        match prog.ops[pc] {
            MatchOp::CheckSymBloom(mask) => {
                if (arena.value_bloom(cur) & mask) != mask {
                    return Ok(false);
                }
            }
            MatchOp::CheckLit(v) => {
                if cur != v {
                    return Ok(false);
                }
            }
            MatchOp::CheckPin(pinned) => {
                if !arena.structural_eq(cur, pinned) {
                    return Ok(false);
                }
            }
            MatchOp::Bind(slot) => {
                slots[slot as usize] = Some(cur);
            }
            MatchOp::CheckEq(slot) => {
                let expected = slots[slot as usize].expect("slot bound prior to CheckEq");
                if !arena.structural_eq(cur, expected) {
                    return Ok(false);
                }
            }
            MatchOp::CheckHeadArity { head, arity } => {
                if head == HeadId::LIST {
                    match cur {
                        Value::List(lid)
                            if arena.list_buffer(lid).len() == (arity as usize) => {}
                        _ => return Ok(false),
                    }
                } else {
                    match cur {
                        Value::Expr(id) => {
                            let n = arena.node(id);
                            if n.head != head || n.args.len != arity {
                                return Ok(false);
                            }
                        }
                        _ => return Ok(false),
                    }
                }
            }
            MatchOp::CheckListMinArity { min_arity } => match cur {
                Value::List(lid) if arena.list_buffer(lid).len() >= (min_arity as usize) => {}
                _ => return Ok(false),
            },
            MatchOp::PushChild { idx0 } => {
                let child = match cur {
                    Value::Expr(id) => arena.args_of(id)[idx0 as usize],
                    Value::List(lid) => arena.list_buffer(lid).get_0based_unchecked(idx0 as usize),
                    _ => return Ok(false),
                };
                cursors.push(child);
            }
            MatchOp::PushListTailChild { from_end } => {
                let Value::List(lid) = cur else {
                    return Ok(false);
                };
                let buf = arena.list_buffer(lid);
                let idx0 = buf.len() - (from_end as usize);
                cursors.push(buf.get_0based_unchecked(idx0));
            }
            MatchOp::PopParent => {
                cursors.pop();
            }
            MatchOp::BindListRest {
                slot,
                prefix,
                suffix,
            } => {
                if let Some(s) = slot {
                    let Value::List(lid) = cur else {
                        return Ok(false);
                    };
                    let len = arena.list_buffer(lid).len() as i64;
                    let start = (prefix as i64) + 1;
                    let end = len - (suffix as i64);
                    let slice_val = arena.list_slice_1based(lid, start, end)?;
                    if let Some(prev) = slots[s as usize] {
                        if !arena.structural_eq(prev, slice_val) {
                            return Ok(false);
                        }
                    } else {
                        slots[s as usize] = Some(slice_val);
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
                    slots,
                    backtracks,
                    &mut |arena_inner, slots_inner, bt_inner| {
                        exec_program(
                            arena_inner,
                            prog,
                            next_pc,
                            &saved_cursors,
                            slots_inner,
                            bt_inner,
                            root_guard,
                            on_accept,
                        )
                    },
                );
            }
            MatchOp::CheckGuard => {
                if let Some((guard, slot_names)) = root_guard {
                    if !guard.check(arena, slots, slot_names)? {
                        return Ok(false);
                    }
                }
            }
            MatchOp::Accept => {
                return on_accept(arena, slots, backtracks);
            }
        }
        pc += 1;
    }
    Ok(false)
}

fn exec_ac_match(
    arena: &mut DagArena,
    cur: Value,
    head: HeadId,
    plan: &AcPlan,
    slots: &mut SlotValues,
    backtracks: &mut u64,
    continuation: &mut dyn FnMut(&mut DagArena, &mut SlotValues, &mut u64) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    // Wait: what if `plan.rest.is_some()` and `plan.items.len() == 1`, e.g., `sin(u) + ..rest` matched
    // against a single `sin(x)` (where `Add` unwrapped to `sin(x)` with 0 remaining summands)?
    // Let's check: on `Expr(id)` with `node.head == head`, `args` is `args_of(id)`.
    let args: Vec<Value> = match cur {
        Value::Expr(id) if arena.node(id).head == head => arena.args_of(id).to_vec(),
        _ => return Ok(false),
    };

    let n = args.len();
    let m = plan.items.len();

    if n < m {
        return Ok(false);
    }

    // If `n > m` and there is NO `..rest`, associative partitioning requires at least one
    // fresh wildcard to absorb the `n - m + 1` element remainder!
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
            slots,
            backtracks,
            continuation,
        );
    }

    // Associative remainder mode (`n > m && plan.rest.is_none()`):
    // Try assigning the multi-element associative remainder to the last fresh wildcard first
    // (most natural left-to-right split, e.g. `u * w` -> `u` gets 1 factor, `w` gets remaining `n - 1`),
    // and on backtrack try earlier fresh wildcards so symmetric rules like `u * k where is_int(k)` work too!
    for (attempt_idx, &absorber_pos) in plan.fresh_wildcard_positions.iter().rev().enumerate() {
        if attempt_idx > 0 {
            *backtracks += 1;
        }
        let saved_slots = *slots;
        let mut used = vec![false; n];
        if ac_step(
            arena,
            plan,
            &args,
            &mut used,
            0,
            Some(absorber_pos),
            slots,
            backtracks,
            continuation,
        )? {
            return Ok(true);
        }
        *slots = saved_slots;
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
    slots: &mut SlotValues,
    backtracks: &mut u64,
    continuation: &mut dyn FnMut(&mut DagArena, &mut SlotValues, &mut u64) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    if item_idx == plan.items.len() {
        // Bind `..rest` or associative `absorber_pos` from all remaining unused elements!
        if let Some(abs_idx) = absorber_pos {
            let rem = collect_unused_ac(arena, plan.head, args, used)?;
            if let AcItemKind::FreshVar(slot) = plan.items[abs_idx] {
                slots[slot as usize] = Some(rem);
            }
        } else if let Some(Some(rest_slot)) = plan.rest {
            let rem = collect_unused_ac(arena, plan.head, args, used)?;
            if let Some(prev) = slots[rest_slot as usize] {
                if !arena.structural_eq(prev, rem) {
                    return Ok(false);
                }
            } else {
                slots[rest_slot as usize] = Some(rem);
            }
        }
        return continuation(arena, slots, backtracks);
    }

    // Defer the designated associative remainder absorber until all 1-element items are matched!
    if absorber_pos == Some(item_idx) {
        return ac_step(
            arena,
            plan,
            args,
            used,
            item_idx + 1,
            absorber_pos,
            slots,
            backtracks,
            continuation,
        );
    }

    match &plan.items[item_idx] {
        AcItemKind::GroundLit(lit) => {
            // Exact canonical literal: because identical terms in canonical Add/Mul are already merged,
            // at most one unused arg equals `*lit` (or if multiple in hypothetical non-merged, equal values are indistinguishable!).
            if let Some(k) = (0..args.len()).find(|&k| !used[k] && args[k] == *lit) {
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    slots,
                    backtracks,
                    continuation,
                )?;
                used[k] = false;
                return Ok(ok);
            }
            Ok(false)
        }
        AcItemKind::GroundPin(pinned) => {
            if let Some(k) = (0..args.len()).find(|&k| !used[k] && arena.structural_eq(args[k], *pinned)) {
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    slots,
                    backtracks,
                    continuation,
                )?;
                used[k] = false;
                return Ok(ok);
            }
            Ok(false)
        }
        AcItemKind::BoundVar(slot) => {
            let expected = slots[*slot as usize].expect("bound prior to BoundVar");
            if let Some(k) = (0..args.len()).find(|&k| !used[k] && arena.structural_eq(args[k], expected)) {
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    slots,
                    backtracks,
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
                // Fast head + 1-cycle bloom pre-filter before running subprogram!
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
                if *required_bloom != 0 && (arena.value_bloom(cand) & *required_bloom) != *required_bloom {
                    continue;
                }

                if had_candidate {
                    *backtracks += 1;
                }
                had_candidate = true;

                let saved_slots = *slots;
                used[k] = true;
                let sub_cursors = [cand];
                let ok = exec_program(
                    arena,
                    subprog,
                    0,
                    &sub_cursors,
                    slots,
                    backtracks,
                    None,
                    &mut |arena_inner, slots_inner, bt_inner| {
                        ac_step(
                            arena_inner,
                            plan,
                            args,
                            used,
                            item_idx + 1,
                            absorber_pos,
                            slots_inner,
                            bt_inner,
                            continuation,
                        )
                    },
                )?;
                used[k] = false;
                if ok {
                    return Ok(true);
                }
                *slots = saved_slots;
            }
            Ok(false)
        }
        AcItemKind::FreshVar(slot) => {
            let slot_idx = *slot as usize;
            let mut had_candidate = false;
            for k in 0..args.len() {
                if used[k] {
                    continue;
                }
                if had_candidate {
                    *backtracks += 1;
                }
                had_candidate = true;

                let saved_slots = *slots;
                used[k] = true;
                slots[slot_idx] = Some(args[k]);
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    slots,
                    backtracks,
                    continuation,
                )?;
                used[k] = false;
                if ok {
                    return Ok(true);
                }
                *slots = saved_slots;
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

                let saved_slots = *slots;
                used[k] = true;
                let ok = ac_step(
                    arena,
                    plan,
                    args,
                    used,
                    item_idx + 1,
                    absorber_pos,
                    slots,
                    backtracks,
                    continuation,
                )?;
                used[k] = false;
                if ok {
                    return Ok(true);
                }
                *slots = saved_slots;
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
// 4. Discrimination-Tree `RuleSet`
// ============================================================================

/// Immutable, scoped, discrimination-indexed rewrite ruleset (`SPEC.md` §6.1, Architecture §5.3).
pub struct RuleSet {
    pub(crate) rules: Vec<CompiledRule>,
    exact_buckets: HashMap<(HeadId, u16), Vec<usize>>,
    variadic_buckets: HashMap<HeadId, Vec<(u16, usize)>>,
    any_bucket: Vec<usize>,
}

impl RuleSet {
    /// Compiles a list of `Rule`s into a discrimination-indexed bytecode `RuleSet`.
    pub fn compile(arena: &DagArena, specs: Vec<Rule>) -> Result<Self, PatternCompileError> {
        let mut rules = Vec::with_capacity(specs.len());
        let mut exact_buckets: HashMap<(HeadId, u16), Vec<usize>> = HashMap::new();
        let mut variadic_buckets: HashMap<HeadId, Vec<(u16, usize)>> = HashMap::new();
        let mut any_bucket: Vec<usize> = Vec::new();

        for (idx, spec) in specs.into_iter().enumerate() {
            let mut compiler = RuleCompiler::new(&spec.name);
            let root_key = RuleCompiler::classify_root(&spec.lhs);
            let has_guard = !matches!(spec.guard, Guard::Always);
            let prog = compiler.compile_root_program(&spec.lhs, arena, has_guard)?;
            let guard = compiler.compile_guard(&spec.guard)?;
            let rhs = compiler.compile_rhs(&spec.rhs)?;

            match root_key {
                RootKey::ExactHeadArity(head, arity) => {
                    exact_buckets.entry((head, arity)).or_default().push(idx);
                }
                RootKey::VariadicHead { head, min_arity } => {
                    variadic_buckets
                        .entry(head)
                        .or_default()
                        .push((min_arity, idx));
                }
                RootKey::Any => {
                    any_bucket.push(idx);
                }
            }

            let slot_names = compiler.slot_names;
            rules.push(CompiledRule {
                id: RuleId(idx as u32),
                name: spec.name,
                root_key,
                slot_names,
                prog,
                guard,
                rhs,
            });
        }

        Ok(Self {
            rules,
            exact_buckets,
            variadic_buckets,
            any_bucket,
        })
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn rule_name(&self, id: RuleId) -> &str {
        self.rules
            .get(id.0 as usize)
            .map(|r| r.name.as_str())
            .unwrap_or("<unknown>")
    }

    /// Collects candidate rule indices for `target` from the discrimination tree in declaration order.
    pub(crate) fn candidate_indices(&self, arena: &DagArena, target: Value, out: &mut Vec<usize>) {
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
            if let Some(exact) = self.exact_buckets.get(&(head, arity)) {
                out.extend_from_slice(exact);
            }
            if let Some(vars) = self.variadic_buckets.get(&head) {
                for &(min_arity, ridx) in vars {
                    if arity >= min_arity {
                        out.push(ridx);
                    }
                }
            }
        }

        out.extend_from_slice(&self.any_bucket);
        if out.len() > 1 {
            out.sort_unstable();
            out.dedup();
        }
    }

    /// Standalone pattern-match helper (useful for `match expr { ... }` arms and unit tests):
    /// returns the first matching `MatchHit` along with named variable bindings and AC backtrack count.
    pub fn match_first(
        &self,
        arena: &mut DagArena,
        target: Value,
    ) -> Result<Option<MatchHit>, EvalError> {
        let mut cands = Vec::new();
        self.candidate_indices(arena, target, &mut cands);
        for ridx in cands {
            let rule = &self.rules[ridx];
            let _ = rule.root_key;
            let (slots_opt, ac_backtracks) = rule.try_match(arena, target)?;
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
