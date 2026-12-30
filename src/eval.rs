//! Stage 4 AST/HIR Evaluator for Cardinal v0.4 (`SPEC.md` §2–§7, `ARCHITECTURE_HANDOFF.md` §7 & §9).
//!
//! Connects resolved Cardinal surface syntax (`ResolvedModule` / `ResolvedExpr`) directly to `DagArena`:
//! - Strict eager evaluation of `let`, `sym` (with domain metadata), recursive `fn` (`FnSlotId`),
//!   and `{ ... }` sequential lexical blocks
//! - First-class `=>` rules and `[r1, r2, ...]` discrimination-indexed rulesets capturing enclosing
//!   lexical bindings and curried outer rule slots, with automatic hoisting of `where` predicates
//! - Strict unary `|` pipelines (`DagArena::pipe`), `_`-desugared partial applications, and first-class
//!   `Value::Builtin(BuiltinId)` / user `Value::Sym` constructors
//! - Zero-copy 1D `SliceBuf` & N-D `StridedBuf` indexing/slicing (`xs[2..end-1]`, `M[i, 1..end]`,
//!   `M[range(1, end, step: 2), 1..end]`) lowered directly via `IndexArg` + `DagArena::index_with_end`
//! - Concrete short-circuiting booleans (`if/else`, `&&`, `||`, `!`, `==` preserving `0 != 0.0`)
//!   alongside symbolic relations (`Eq`..`Ge`) and lazy/symbolic `piecewise([...])`

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::ast::{BinaryOp, CompileError, CompileWarning, UnaryOp};
use crate::builtin::call_builtin_impl;
use crate::matcher::SlotValues;
use crate::pattern::{CmpOp, Guard, Param, Pat, PatternCompileError, Rhs, Rule, RuleLhs};
use crate::resolve::{
    compile_expr, compile_module, LocalId, PreludeId, ResolvedBlock, ResolvedCallArg,
    ResolvedExpr, ResolvedExprKind, ResolvedModule, ResolvedPat, ResolvedPatHead, ResolvedPatKind,
    ResolvedRule, ResolvedRuleId, ResolvedRuleLhs, ResolvedStmt, VarRef,
};
use crate::tensor::IndexArg;
use crate::{BuiltinId, DagArena, EvalError, FnSlotId, HeadId, KeyId, Value};

// ============================================================================
// 1. Unified Compile + Runtime Error & Module Evaluation Output
// ============================================================================

/// End-to-end error returned when compiling and evaluating Cardinal source code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeError {
    Compile(CompileError),
    PatternCompile(PatternCompileError),
    Eval(EvalError),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(e) => write!(f, "{e}"),
            Self::PatternCompile(e) => write!(f, "{e}"),
            Self::Eval(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

impl From<CompileError> for RuntimeError {
    fn from(e: CompileError) -> Self {
        Self::Compile(e)
    }
}

impl From<PatternCompileError> for RuntimeError {
    fn from(e: PatternCompileError) -> Self {
        Self::PatternCompile(e)
    }
}

impl From<EvalError> for RuntimeError {
    fn from(e: EvalError) -> Self {
        Self::Eval(e)
    }
}

/// Output of evaluating a Cardinal `Module` (`SPEC.md` §2 & §8).
#[derive(Clone, Debug)]
pub struct ModuleEvalOutput {
    /// Value produced by the final expression statement in the module (if any).
    pub last_value: Option<Value>,
    /// Top-level lexical bindings (`let`, `sym`, `fn`) mapped by identifier name.
    pub bindings: HashMap<String, Value>,
    /// Subset of top-level `pub fn` exports mapped by identifier name.
    pub pub_exports: HashMap<String, Value>,
    /// Static compiler warnings (e.g., `CompileWarning::PatternShadowsSymbol`).
    pub warnings: Vec<CompileWarning>,
}

/// Compiles and evaluates a Cardinal source module in `arena`.
pub fn eval_module(arena: &mut DagArena, source: &str) -> Result<ModuleEvalOutput, RuntimeError> {
    let out = compile_module(source)?;
    let mut evaluator = Evaluator::new();
    let mut eval_out = evaluator.eval_resolved_module(arena, &out.resolved)?;
    eval_out.warnings = out.warnings;
    Ok(eval_out)
}

/// Compiles and evaluates a single standalone Cardinal expression in `arena`.
pub fn eval_expr(arena: &mut DagArena, source: &str) -> Result<Value, RuntimeError> {
    let out = compile_expr(source)?;
    let mut evaluator = Evaluator::new();
    evaluator.eval_resolved_expr(arena, &out.resolved)
}

// ============================================================================
// 2. Lexical Runtime Environment & Evaluator
// ============================================================================

type EvaluatedCallArgs = (Vec<Value>, Vec<(KeyId, Value)>);

#[derive(Copy, Clone, Debug)]
enum LocalBinding {
    Val(Value),
    FnSlot(FnSlotId),
}

#[derive(Clone, Default)]
struct EvalEnv {
    locals: HashMap<LocalId, LocalBinding>,
    rule_frames: Vec<(ResolvedRuleId, SlotValues)>,
    active_end: Option<Value>,
}

/// Stateful Cardinal HIR evaluator supporting multi-statement modules and incremental sessions.
#[derive(Clone, Default)]
pub struct Evaluator {
    env: EvalEnv,
}

impl Evaluator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates a pre-resolved `ResolvedModule` in `arena`.
    pub fn eval_resolved_module(
        &mut self,
        arena: &mut DagArena,
        module: &ResolvedModule,
    ) -> Result<ModuleEvalOutput, RuntimeError> {
        let mut last_value = None;
        let mut bindings = HashMap::new();
        let mut pub_exports = HashMap::new();

        for stmt in &module.stmts {
            match stmt {
                ResolvedStmt::Let {
                    id, name, value, ..
                } => {
                    let val = self.eval_resolved_expr(arena, value)?;
                    self.env.locals.insert(*id, LocalBinding::Val(val));
                    bindings.insert(name.clone(), val);
                    last_value = None;
                }
                ResolvedStmt::Sym { decls, .. } => {
                    for d in decls {
                        let sym_val = arena.decl_sym(d.name.clone(), d.domain);
                        self.env.locals.insert(d.id, LocalBinding::Val(sym_val));
                        bindings.insert(d.name.clone(), sym_val);
                    }
                    last_value = None;
                }
                ResolvedStmt::Fn {
                    id,
                    is_pub,
                    name,
                    value,
                    ..
                } => {
                    let callable = self.eval_fn_binding(arena, *id, name, value)?;
                    bindings.insert(name.clone(), callable);
                    if *is_pub {
                        pub_exports.insert(name.clone(), callable);
                    }
                    last_value = None;
                }
                ResolvedStmt::Expr { expr, .. } => {
                    let val = self.eval_resolved_expr(arena, expr)?;
                    last_value = Some(val);
                }
            }
        }

        Ok(ModuleEvalOutput {
            last_value,
            bindings,
            pub_exports,
            warnings: Vec::new(),
        })
    }

    /// Evaluates a pre-resolved `ResolvedExpr` in `arena`.
    pub fn eval_resolved_expr(
        &mut self,
        arena: &mut DagArena,
        expr: &ResolvedExpr,
    ) -> Result<Value, RuntimeError> {
        self.eval_expr_named(arena, expr, None)
    }

    fn eval_fn_binding(
        &mut self,
        arena: &mut DagArena,
        id: LocalId,
        name: &str,
        value: &ResolvedExpr,
    ) -> Result<Value, RuntimeError> {
        let fn_slot = arena.alloc_fn_slot(name.to_string());
        self.env.locals.insert(id, LocalBinding::FnSlot(fn_slot));
        let callable = self.eval_expr_named(arena, value, Some(name))?;
        arena.bind_fn_slot(fn_slot, callable)?;
        self.env.locals.insert(id, LocalBinding::Val(callable));
        Ok(callable)
    }

    fn eval_block(
        &mut self,
        arena: &mut DagArena,
        block: &ResolvedBlock,
    ) -> Result<Value, RuntimeError> {
        let mut block_ids = Vec::with_capacity(block.stmts.len());
        let res = (|| {
            for stmt in &block.stmts {
                match stmt {
                    ResolvedStmt::Let { id, value, .. } => {
                        let val = self.eval_resolved_expr(arena, value)?;
                        self.env.locals.insert(*id, LocalBinding::Val(val));
                        block_ids.push(*id);
                    }
                    ResolvedStmt::Sym { decls, .. } => {
                        for d in decls {
                            let sv = arena.decl_sym(d.name.clone(), d.domain);
                            self.env.locals.insert(d.id, LocalBinding::Val(sv));
                            block_ids.push(d.id);
                        }
                    }
                    ResolvedStmt::Fn {
                        id, name, value, ..
                    } => {
                        block_ids.push(*id);
                        let _ = self.eval_fn_binding(arena, *id, name, value)?;
                    }
                    ResolvedStmt::Expr { expr, .. } => {
                        let _ = self.eval_resolved_expr(arena, expr)?;
                    }
                }
            }
            self.eval_resolved_expr(arena, &block.tail)
        })();

        for id in block_ids {
            self.env.locals.remove(&id);
        }
        res
    }

    fn resolve_prelude_value(&self, arena: &mut DagArena, pid: PreludeId) -> Value {
        match pid {
            PreludeId::Builtin(bid) => Value::Builtin(bid),
            PreludeId::Pi => arena.pi(),
            PreludeId::RangeHead => Value::Builtin(BuiltinId::RANGE),
            PreludeId::IndexHead => arena.intern_str("Index"),
            PreludeId::ListHead => arena.intern_str("List"),
        }
    }

    fn resolve_var(&self, arena: &mut DagArena, vref: &VarRef) -> Result<Value, EvalError> {
        match vref {
            VarRef::Prelude(pid) => Ok(self.resolve_prelude_value(arena, *pid)),
            VarRef::Local { id, name, .. } => match self.env.locals.get(id) {
                Some(LocalBinding::Val(v)) => Ok(*v),
                Some(LocalBinding::FnSlot(fslot)) => arena.resolve_fn_slot(*fslot),
                None => Err(EvalError::UnboundFnSlot { name: name.clone() }),
            },
            VarRef::PatSlot {
                rule_id,
                slot,
                name,
            } => {
                for (rid, slots) in self.env.rule_frames.iter().rev() {
                    if rid == rule_id {
                        if let Some(v) = slots[*slot as usize] {
                            return Ok(v);
                        }
                    }
                }
                Err(EvalError::UnboundFnSlot { name: name.clone() })
            }
        }
    }

    fn eval_expr_named(
        &mut self,
        arena: &mut DagArena,
        expr: &ResolvedExpr,
        fn_name_hint: Option<&str>,
    ) -> Result<Value, RuntimeError> {
        match &expr.kind {
            ResolvedExprKind::Int(n) => Ok(Value::Int(*n)),
            ResolvedExprKind::Float(v) => Ok(Value::float(*v)),
            ResolvedExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ResolvedExprKind::Str(s) => Ok(arena.intern_str(s)),
            ResolvedExprKind::Var(vref) => Ok(self.resolve_var(arena, vref)?),
            ResolvedExprKind::End => Ok(self
                .env
                .active_end
                .expect("`end` validated inside `Index` by Stage 3 resolver")),
            ResolvedExprKind::Unary { op, expr: inner } => {
                let v = self.eval_resolved_expr(arena, inner)?;
                match op {
                    UnaryOp::Neg => Ok(arena.neg(v)?),
                    UnaryOp::Not => Ok(Value::Bool(!expect_concrete_bool(v, "`!`")?)),
                }
            }
            ResolvedExprKind::Binary { op, lhs, rhs } => self.eval_binary(arena, *op, lhs, rhs),
            ResolvedExprKind::Call { callee, args } => self.eval_call(arena, callee, args),
            ResolvedExprKind::Index { target, args } => self.eval_index(arena, target, args),
            ResolvedExprKind::Field { target, field } => {
                let tv = self.eval_resolved_expr(arena, target)?;
                match field.as_str() {
                    "head" => Ok(call_builtin_impl(arena, BuiltinId::HEAD, &[tv], &[])?),
                    "args" => Ok(call_builtin_impl(arena, BuiltinId::ARGS, &[tv], &[])?),
                    "kwargs" => Ok(call_builtin_impl(arena, BuiltinId::KWARGS, &[tv], &[])?),
                    other => Err(RuntimeError::Eval(EvalError::UnknownField {
                        field: other.to_string(),
                    })),
                }
            }
            ResolvedExprKind::List(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    let clause_hint = fn_name_hint.map(|fn_name| format!("{fn_name}#{}", i + 1));
                    vals.push(self.eval_expr_named(arena, item, clause_hint.as_deref())?);
                }
                Ok(arena.make_list(vals))
            }
            ResolvedExprKind::If {
                cond,
                then_block,
                else_expr,
            } => {
                let cv = self.eval_resolved_expr(arena, cond)?;
                if expect_concrete_bool(cv, "`if`")? {
                    self.eval_block(arena, then_block)
                } else {
                    self.eval_resolved_expr(arena, else_expr)
                }
            }
            ResolvedExprKind::Block(block) => self.eval_block(arena, block),
            ResolvedExprKind::Piecewise(arms) => self.eval_piecewise(arena, arms),
            ResolvedExprKind::Rule(rule) => self.compile_rule_expr(arena, rule, fn_name_hint),
        }
    }

    fn eval_binary(
        &mut self,
        arena: &mut DagArena,
        op: BinaryOp,
        lhs: &ResolvedExpr,
        rhs: &ResolvedExpr,
    ) -> Result<Value, RuntimeError> {
        // Short-circuiting boolean operators (`&&`, `||`) evaluate `lhs` first!
        match op {
            BinaryOp::And => {
                let lv = self.eval_resolved_expr(arena, lhs)?;
                if !expect_concrete_bool(lv, "`&&`")? {
                    return Ok(Value::Bool(false));
                }
                let rv = self.eval_resolved_expr(arena, rhs)?;
                return Ok(Value::Bool(expect_concrete_bool(rv, "`&&`")?));
            }
            BinaryOp::Or => {
                let lv = self.eval_resolved_expr(arena, lhs)?;
                if expect_concrete_bool(lv, "`||`")? {
                    return Ok(Value::Bool(true));
                }
                let rv = self.eval_resolved_expr(arena, rhs)?;
                return Ok(Value::Bool(expect_concrete_bool(rv, "`||`")?));
            }
            _ => {}
        }

        let lv = self.eval_resolved_expr(arena, lhs)?;
        let rv = self.eval_resolved_expr(arena, rhs)?;
        let out = match op {
            BinaryOp::Add => arena.add(lv, rv)?,
            BinaryOp::Sub => arena.sub(lv, rv)?,
            BinaryOp::Mul => arena.mul(lv, rv)?,
            BinaryOp::Div => arena.div(lv, rv)?,
            BinaryOp::Pow => arena.pow(lv, rv)?,
            BinaryOp::Range => arena.range_inclusive(lv, rv)?,
            // `SPEC.md` §6: `a == b` tests canonical logical equality (preserving strict `0 != 0.0`
            // while comparing packed `Tensor*` equal to logically identical nested `Generic` lists).
            BinaryOp::Eq => Value::Bool(arena.logical_eq(lv, rv)),
            BinaryOp::Ne => Value::Bool(!arena.logical_eq(lv, rv)),
            BinaryOp::Lt => Value::Bool(concrete_cmp_err_mapped(arena, lv, rv, DagArena::concrete_lt)?),
            BinaryOp::Le => Value::Bool(concrete_cmp_err_mapped(arena, lv, rv, DagArena::concrete_le)?),
            BinaryOp::Gt => Value::Bool(concrete_cmp_err_mapped(arena, lv, rv, DagArena::concrete_gt)?),
            BinaryOp::Ge => Value::Bool(concrete_cmp_err_mapped(arena, lv, rv, DagArena::concrete_ge)?),
            BinaryOp::Pipe => arena.pipe(lv, rv)?,
            BinaryOp::And | BinaryOp::Or => unreachable!(),
        };
        Ok(out)
    }

    fn eval_call(
        &mut self,
        arena: &mut DagArena,
        callee: &ResolvedExpr,
        args: &[ResolvedCallArg],
    ) -> Result<Value, RuntimeError> {
        // Structural constructor fast-paths for `Index(...)` and `List(...)` prelude heads:
        if let ResolvedExprKind::Var(VarRef::Prelude(pid)) = &callee.kind {
            match pid {
                PreludeId::IndexHead => {
                    let (pos_vals, kw_vals) = self.eval_call_args(arena, args)?;
                    if let Some((k, _)) = kw_vals.first() {
                        return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                            key: arena.resolve_key(*k).to_string(),
                        }));
                    }
                    return Ok(arena.app(HeadId::INDEX, pos_vals)?);
                }
                PreludeId::ListHead => {
                    let (pos_vals, kw_vals) = self.eval_call_args(arena, args)?;
                    if let Some((k, _)) = kw_vals.first() {
                        return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                            key: arena.resolve_key(*k).to_string(),
                        }));
                    }
                    return Ok(arena.make_list(pos_vals));
                }
                _ => {}
            }
        }

        let callee_val = self.eval_resolved_expr(arena, callee)?;
        let (pos_vals, kw_vals) = self.eval_call_args(arena, args)?;
        Ok(arena.call_callable(callee_val, &pos_vals, &kw_vals)?)
    }

    fn eval_call_args(
        &mut self,
        arena: &mut DagArena,
        args: &[ResolvedCallArg],
    ) -> Result<EvaluatedCallArgs, RuntimeError> {
        let mut pos_vals = Vec::new();
        let mut kw_vals = Vec::new();
        for arg in args {
            let v = self.eval_resolved_expr(arena, &arg.value)?;
            if let Some(kname) = &arg.name {
                let kid = arena.intern_key(kname);
                kw_vals.push((kid, v));
            } else {
                pos_vals.push(v);
            }
        }
        Ok((pos_vals, kw_vals))
    }

    /// Evaluates `target[arg_1, ..., arg_k]` lowering `a..b` and `range(a, b, step: s)` directly
    /// to `IndexArg` + `DagArena::index_with_end` for `O(1)` zero-copy `SliceBuf`/`StridedBuf` views!
    fn eval_index(
        &mut self,
        arena: &mut DagArena,
        target: &ResolvedExpr,
        args: &[ResolvedExpr],
    ) -> Result<Value, RuntimeError> {
        let target_val = self.eval_resolved_expr(arena, target)?;
        let saved_end = self.env.active_end;
        let mut sticky_err: Option<RuntimeError> = None;

        let res = arena.index_with_end(target_val, args.len(), |arena_inner, axis, end_val| {
            self.env.active_end = Some(end_val);
            match self.eval_index_axis_arg(arena_inner, &args[axis]) {
                Ok(idx_arg) => Ok(idx_arg),
                Err(RuntimeError::Eval(e)) => Err(e),
                Err(other) => {
                    sticky_err = Some(other);
                    Err(EvalError::TypeError("compile failure inside index expression"))
                }
            }
        });

        self.env.active_end = saved_end;
        if let Some(err) = sticky_err {
            return Err(err);
        }
        Ok(res?)
    }

    fn eval_index_axis_arg(
        &mut self,
        arena: &mut DagArena,
        arg_expr: &ResolvedExpr,
    ) -> Result<IndexArg, RuntimeError> {
        match &arg_expr.kind {
            // Direct `a..b` in `[...]` -> `IndexArg::Range` (`1..end` -> `IndexArg::All` / `Range`)
            ResolvedExprKind::Binary {
                op: BinaryOp::Range,
                lhs,
                rhs,
            } => {
                let start = self.eval_resolved_expr(arena, lhs)?;
                let stop = self.eval_resolved_expr(arena, rhs)?;
                Ok(IndexArg::Range { start, stop })
            }
            // Direct `range(start, stop, step: s)` in `[...]` -> `IndexArg::SteppedRange` (`SPEC.md` §4.2)
            ResolvedExprKind::Call { callee, args }
                if matches!(
                    callee.kind,
                    ResolvedExprKind::Var(VarRef::Prelude(
                        PreludeId::Builtin(BuiltinId::RANGE) | PreludeId::RangeHead
                    ))
                ) =>
            {
                let (pos_vals, kw_vals) = self.eval_call_args(arena, args)?;
                let mut kw_step = None;
                for (kid, kv) in kw_vals {
                    if arena.resolve_key(kid) == "step" {
                        kw_step = Some(kv);
                    } else {
                        return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                            key: arena.resolve_key(kid).to_string(),
                        }));
                    }
                }
                if pos_vals.len() < 2
                    || pos_vals.len() > 3
                    || (pos_vals.len() == 3 && kw_step.is_some())
                {
                    return Err(RuntimeError::Eval(EvalError::ArityMismatch {
                        callable: "range".to_string(),
                        expected_min: 2,
                        expected_max: Some(3),
                        found: pos_vals.len(),
                    }));
                }
                let step = if pos_vals.len() == 3 {
                    pos_vals[2]
                } else {
                    kw_step.unwrap_or(Value::Int(1))
                };
                Ok(IndexArg::SteppedRange {
                    start: pos_vals[0],
                    stop: pos_vals[1],
                    step,
                })
            }
            _ => {
                let scalar = self.eval_resolved_expr(arena, arg_expr)?;
                Ok(IndexArg::Scalar(scalar))
            }
        }
    }

    /// Evaluates `piecewise([ cond_1 => val_1, ... ])` (`SPEC.md` §6):
    /// - Lazily skips dead branches whose `cond_i` evaluates to concrete `Bool(false)`!
    /// - Immediately returns `val_i` if `cond_i` evaluates to concrete `Bool(true)` with no preceding symbolic branches!
    /// - Lifts symbolic branch guards cleanly to `HeadId::PIECEWISE` (auto-folding later under `subst`/`rewrite`).
    fn eval_piecewise(
        &mut self,
        arena: &mut DagArena,
        arms: &[(ResolvedExpr, ResolvedExpr)],
    ) -> Result<Value, RuntimeError> {
        if arms.is_empty() {
            return Err(RuntimeError::Eval(EvalError::DomainError(
                "`piecewise` requires at least one `guard => value` branch",
            )));
        }

        let mut kept_pairs: Vec<(Value, Value)> = Vec::new();
        for (cond_expr, val_expr) in arms {
            let cond_val = self.eval_resolved_expr(arena, cond_expr)?;
            match cond_val {
                Value::Bool(false) => {
                    // Dead branch: do NOT evaluate `val_expr` (so `piecewise([Ne(x, 0) => 1/x, true => 0])` at `x = 0` is safe!).
                    continue;
                }
                Value::Bool(true) => {
                    let branch_val = self.eval_resolved_expr(arena, val_expr)?;
                    if kept_pairs.is_empty() {
                        return Ok(branch_val);
                    }
                    kept_pairs.push((Value::Bool(true), branch_val));
                    break;
                }
                Value::Sym(_) | Value::Expr(_) => {
                    let branch_val = self.eval_resolved_expr(arena, val_expr)?;
                    kept_pairs.push((cond_val, branch_val));
                }
                _ => {
                    return Err(RuntimeError::Eval(EvalError::TypeError(
                        "`piecewise` branch condition must evaluate to `Bool` or a symbolic relation",
                    )));
                }
            }
        }

        Ok(arena.piecewise(kept_pairs)?)
    }

    // ========================================================================
    // 3. First-Class Rule & Closure Compilation (Fast Declarative + General Closure)
    // ========================================================================

    fn compile_rule_expr(
        &mut self,
        arena: &mut DagArena,
        rule: &ResolvedRule,
        fn_name_hint: Option<&str>,
    ) -> Result<Value, RuntimeError> {
        let rule_name = match fn_name_hint {
            Some(hint) => hint.to_string(),
            None => rule.name.clone(),
        };

        let lhs = match &rule.lhs {
            ResolvedRuleLhs::Unary(pat) => RuleLhs::Unary(self.lower_pat(arena, pat)?),
            ResolvedRuleLhs::Tuple(params) => {
                let mut out_params = Vec::with_capacity(params.len());
                for p in params {
                    let r_pat = self.lower_pat(arena, &p.pat)?;
                    let kw_id = p.kw_name.as_deref().map(|k| arena.intern_key(k));
                    let def_rhs = p
                        .default
                        .as_ref()
                        .map(|def_expr| self.lower_rhs_expr(arena, rule.id, def_expr));
                    out_params.push(Param {
                        pat: r_pat,
                        kw_name: kw_id,
                        default: def_rhs,
                    });
                }
                RuleLhs::Tuple(out_params)
            }
        };

        let guard = match &rule.guard {
            Some(g_expr) => self.lower_guard_expr(arena, rule.id, g_expr),
            None => Guard::Always,
        };

        let rhs = self.lower_rhs_expr(arena, rule.id, &rule.body);
        let spec = Rule {
            name: rule_name,
            lhs,
            rhs,
            guard,
        };
        Ok(arena.compile_rule(spec)?)
    }

    fn lower_pat(&self, arena: &mut DagArena, pat: &ResolvedPat) -> Result<Pat, RuntimeError> {
        match &pat.kind {
            ResolvedPatKind::Any => Ok(Pat::Any),
            ResolvedPatKind::Var { name, .. } => Ok(Pat::Var(name.clone())),
            ResolvedPatKind::Pin { target, .. } => {
                let val = self.resolve_var(arena, target)?;
                Ok(Pat::Pin(val))
            }
            ResolvedPatKind::Int(n) => Ok(Pat::Lit(Value::Int(*n))),
            ResolvedPatKind::Rational(r) => Ok(Pat::Lit(Value::from_rational(*r))),
            ResolvedPatKind::Float(v) => Ok(Pat::Lit(Value::float(*v))),
            ResolvedPatKind::Bool(b) => Ok(Pat::Lit(Value::Bool(*b))),
            ResolvedPatKind::Str(s) => Ok(Pat::Lit(arena.intern_str(s))),
            ResolvedPatKind::Rest(opt) => Ok(Pat::Rest(opt.as_ref().map(|(_, n)| n.clone()))),
            ResolvedPatKind::Add(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.lower_pat(arena, it)?);
                }
                Ok(Pat::add(out))
            }
            ResolvedPatKind::Mul(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.lower_pat(arena, it)?);
                }
                Ok(Pat::mul(out))
            }
            ResolvedPatKind::Pow(base, exp) => {
                let b = self.lower_pat(arena, base)?;
                let e = self.lower_pat(arena, exp)?;
                Ok(Pat::pow(b, e))
            }
            ResolvedPatKind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.lower_pat(arena, it)?);
                }
                Ok(Pat::List(out))
            }
            ResolvedPatKind::App { head, args, kwargs } => {
                let mut r_args = Vec::with_capacity(args.len());
                for a in args {
                    r_args.push(self.lower_pat(arena, a)?);
                }
                let mut r_kwargs = Vec::with_capacity(kwargs.len());
                for (k, kp) in kwargs {
                    let kid = arena.intern_key(k);
                    r_kwargs.push((kid, self.lower_pat(arena, kp)?));
                }

                match head {
                    ResolvedPatHead::Builtin(hid) => {
                        Ok(Pat::app_with_kwargs(*hid, r_args, r_kwargs))
                    }
                    ResolvedPatHead::NamedIntrinsic("sqrt") => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() != 1 {
                            return Err(RuntimeError::Eval(EvalError::ArityError {
                                head: "sqrt",
                                expected: 1,
                                found: r_args.len(),
                            }));
                        }
                        let base = r_args.pop().unwrap();
                        let half = Value::rational(1, 2)?;
                        Ok(Pat::pow(base, Pat::Lit(half)))
                    }
                    ResolvedPatHead::NamedIntrinsic(other) => {
                        let hid = arena.intern_head(other);
                        Ok(Pat::app_with_kwargs(hid, r_args, r_kwargs))
                    }
                    ResolvedPatHead::UserSym { name, .. } => {
                        let hid = arena.intern_head(name);
                        Ok(Pat::app_with_kwargs(hid, r_args, r_kwargs))
                    }
                }
            }
        }
    }

    /// Lowers `expr` into a zero-overhead bytecode `Rhs` when pure, or a captured Stage 4 closure `Rhs::Eval`.
    fn lower_rhs_expr(
        &self,
        arena: &mut DagArena,
        current_rule_id: ResolvedRuleId,
        expr: &ResolvedExpr,
    ) -> Rhs {
        if let Some(pure_rhs) = self.try_lower_pure_rhs(arena, current_rule_id, expr) {
            return pure_rhs;
        }

        let captured_env = self.env.clone();
        let expr_arc = Arc::new(expr.clone());
        Rhs::eval_fn(move |arena_rt, slots| {
            let mut sub_eval = Evaluator {
                env: captured_env.clone(),
            };
            sub_eval.env.rule_frames.push((current_rule_id, *slots));
            match sub_eval.eval_resolved_expr(arena_rt, &expr_arc) {
                Ok(v) => Ok(v),
                Err(RuntimeError::Eval(e)) => Err(e),
                Err(RuntimeError::PatternCompile(_)) => {
                    Err(EvalError::DomainError("dynamic rule compilation failed"))
                }
                Err(RuntimeError::Compile(_)) => {
                    Err(EvalError::DomainError("unexpected compile error"))
                }
            }
        })
    }

    fn try_lower_pure_rhs(
        &self,
        arena: &mut DagArena,
        current_rule_id: ResolvedRuleId,
        expr: &ResolvedExpr,
    ) -> Option<Rhs> {
        match &expr.kind {
            ResolvedExprKind::Int(n) => Some(Rhs::int(*n)),
            ResolvedExprKind::Float(v) => Some(Rhs::float(*v)),
            ResolvedExprKind::Bool(b) => Some(Rhs::bool_lit(*b)),
            ResolvedExprKind::Str(s) => Some(Rhs::lit(arena.intern_str(s))),
            ResolvedExprKind::Var(vref) => match vref {
                VarRef::PatSlot { rule_id, name, .. } if *rule_id == current_rule_id => {
                    Some(Rhs::Var(name.clone()))
                }
                VarRef::Prelude(PreludeId::IndexHead | PreludeId::ListHead) => None,
                VarRef::Prelude(pid) => Some(Rhs::Lit(self.resolve_prelude_value(arena, *pid))),
                VarRef::Local { id, .. } => match self.env.locals.get(id)? {
                    LocalBinding::Val(v) => Some(Rhs::Lit(*v)),
                    LocalBinding::FnSlot(fslot) => Some(Rhs::FnRef(*fslot)),
                },
                VarRef::PatSlot { rule_id, slot, .. } => {
                    let val = self
                        .env
                        .rule_frames
                        .iter()
                        .rev()
                        .find(|(rid, _)| rid == rule_id)
                        .and_then(|(_, slots)| slots[*slot as usize])?;
                    Some(Rhs::Lit(val))
                }
            },
            ResolvedExprKind::Unary {
                op: UnaryOp::Neg,
                expr: inner,
            } => Some(-self.try_lower_pure_rhs(arena, current_rule_id, inner)?),
            ResolvedExprKind::Binary { op, lhs, rhs } => {
                let l = self.try_lower_pure_rhs(arena, current_rule_id, lhs)?;
                let r = self.try_lower_pure_rhs(arena, current_rule_id, rhs)?;
                match op {
                    BinaryOp::Add => Some(l + r),
                    BinaryOp::Sub => Some(l - r),
                    BinaryOp::Mul => Some(l * r),
                    BinaryOp::Div => Some(l / r),
                    BinaryOp::Pow => Some(Rhs::pow(l, r)),
                    BinaryOp::Pipe => Some(Rhs::call(r, vec![l])),
                    _ => None,
                }
            }
            ResolvedExprKind::Call { callee, args } => {
                if matches!(
                    callee.kind,
                    ResolvedExprKind::Var(VarRef::Prelude(
                        PreludeId::IndexHead | PreludeId::ListHead
                    ))
                ) {
                    return None;
                }
                let r_callee = self.try_lower_pure_rhs(arena, current_rule_id, callee)?;
                let mut pos = Vec::new();
                let mut kw = Vec::new();
                for arg in args {
                    let rv = self.try_lower_pure_rhs(arena, current_rule_id, &arg.value)?;
                    if let Some(kname) = &arg.name {
                        kw.push((arena.intern_key(kname), rv));
                    } else {
                        pos.push(rv);
                    }
                }
                Some(Rhs::call_with_kwargs(r_callee, pos, kw))
            }
            ResolvedExprKind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.try_lower_pure_rhs(arena, current_rule_id, it)?);
                }
                Some(Rhs::List(out))
            }
            _ => None,
        }
    }

    /// Lowers `where` guard expressions into hoisted `Guard`s (`IsSym`, `IsExactInt`, `FreeOf`, `Cmp`,
    /// or slot-bitmask-tagged `Guard::Eval`) so single-slot AC candidate pruning remains active!
    fn lower_guard_expr(
        &self,
        arena: &mut DagArena,
        current_rule_id: ResolvedRuleId,
        expr: &ResolvedExpr,
    ) -> Guard {
        match &expr.kind {
            ResolvedExprKind::Bool(true) => return Guard::Always,
            ResolvedExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => {
                return Guard::Not(Box::new(self.lower_guard_expr(
                    arena,
                    current_rule_id,
                    inner,
                )));
            }
            ResolvedExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => {
                let lg = self.lower_guard_expr(arena, current_rule_id, lhs);
                let rg = self.lower_guard_expr(arena, current_rule_id, rhs);
                return Guard::And(Box::new(lg), Box::new(rg));
            }
            ResolvedExprKind::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
            } => {
                let lg = self.lower_guard_expr(arena, current_rule_id, lhs);
                let rg = self.lower_guard_expr(arena, current_rule_id, rhs);
                return Guard::Or(Box::new(lg), Box::new(rg));
            }
            ResolvedExprKind::Binary {
                op: op @ (BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge),
                lhs,
                rhs,
            } => {
                if let (Some(lr), Some(rr)) = (
                    self.try_lower_pure_rhs(arena, current_rule_id, lhs),
                    self.try_lower_pure_rhs(arena, current_rule_id, rhs),
                ) {
                    let cmp_op = match op {
                        BinaryOp::Lt => CmpOp::Lt,
                        BinaryOp::Le => CmpOp::Le,
                        BinaryOp::Gt => CmpOp::Gt,
                        BinaryOp::Ge => CmpOp::Ge,
                        _ => unreachable!(),
                    };
                    return Guard::Cmp {
                        op: cmp_op,
                        lhs: lr,
                        rhs: rr,
                    };
                }
            }
            ResolvedExprKind::Call { callee, args }
                if args.iter().all(|a| a.name.is_none()) =>
            {
                if let ResolvedExprKind::Var(VarRef::Prelude(PreludeId::Builtin(bid))) =
                    callee.kind
                {
                    if args.len() == 1 {
                        if let ResolvedExprKind::Var(VarRef::PatSlot {
                            rule_id, ref name, ..
                        }) = args[0].value.kind
                        {
                            if rule_id == current_rule_id {
                                match bid {
                                    BuiltinId::IS_NUMBER => return Guard::IsNumber(name.clone()),
                                    BuiltinId::IS_INT_LIT | BuiltinId::IS_EXACT_INT => {
                                        return Guard::IsExactInt(name.clone())
                                    }
                                    BuiltinId::IS_RATIONAL => {
                                        return Guard::IsRational(name.clone())
                                    }
                                    BuiltinId::IS_FLOAT => return Guard::IsFloat(name.clone()),
                                    BuiltinId::IS_SYM => return Guard::IsSym(name.clone()),
                                    BuiltinId::IS_POSITIVE => {
                                        return Guard::IsPositive(name.clone())
                                    }
                                    BuiltinId::IS_REAL => return Guard::IsReal(name.clone()),
                                    _ => {}
                                }
                            }
                        }
                    } else if args.len() == 2
                        && matches!(bid, BuiltinId::CONTAINS | BuiltinId::FREE_OF)
                    {
                        if let (Some(er), Some(sr)) = (
                            self.try_lower_pure_rhs(arena, current_rule_id, &args[0].value),
                            self.try_lower_pure_rhs(arena, current_rule_id, &args[1].value),
                        ) {
                            return if bid == BuiltinId::CONTAINS {
                                Guard::Contains { expr: er, sym: sr }
                            } else {
                                Guard::FreeOf { expr: er, sym: sr }
                            };
                        }
                    }
                }
            }
            _ => {}
        }

        // General boolean guard expression (still hoisted onto its exact slot bitmask!):
        let mask = collect_rule_slots_mask(expr, current_rule_id);
        let captured_env = self.env.clone();
        let expr_arc = Arc::new(expr.clone());
        Guard::eval_fn(Some(mask), move |arena_rt, slots| {
            let mut sub_eval = Evaluator {
                env: captured_env.clone(),
            };
            sub_eval.env.rule_frames.push((current_rule_id, *slots));
            match sub_eval.eval_resolved_expr(arena_rt, &expr_arc) {
                Ok(v) => expect_concrete_bool(v, "`where` guard"),
                Err(RuntimeError::Eval(e)) => Err(e),
                Err(_) => Err(EvalError::DomainError("dynamic `where` guard failure")),
            }
        })
    }
}

// ============================================================================
// 4. Concrete Condition Validation & Slot-Mask Analysis Helpers
// ============================================================================

fn expect_concrete_bool(val: Value, construct: &'static str) -> Result<bool, EvalError> {
    match val {
        Value::Bool(b) => Ok(b),
        Value::Sym(_) | Value::Expr(_) => Err(EvalError::SymbolicConditionInConcreteBranch),
        _ => Err(EvalError::TypeError(match construct {
            "`if`" => "`if` condition must evaluate to concrete `Bool`",
            "`&&`" => "`&&` operands must evaluate to concrete `Bool`",
            "`||`" => "`||` operands must evaluate to concrete `Bool`",
            "`!`" => "`!` operand must evaluate to concrete `Bool`",
            _ => "`where` guard must evaluate to concrete `Bool`",
        })),
    }
}

fn concrete_cmp_err_mapped(
    arena: &DagArena,
    lhs: Value,
    rhs: Value,
    cmp_fn: fn(&DagArena, Value, Value) -> Result<bool, EvalError>,
) -> Result<bool, EvalError> {
    match cmp_fn(arena, lhs, rhs) {
        Ok(b) => Ok(b),
        Err(EvalError::TypeError(_))
            if matches!(lhs, Value::Sym(_) | Value::Expr(_))
                || matches!(rhs, Value::Sym(_) | Value::Expr(_)) =>
        {
            Err(EvalError::SymbolicConditionInConcreteBranch)
        }
        Err(e) => Err(e),
    }
}

/// Computes the exact 32-bit `Slot` dependency mask of `expr` with respect to `target_rule_id`.
fn collect_rule_slots_mask(expr: &ResolvedExpr, target_rule_id: ResolvedRuleId) -> u32 {
    match &expr.kind {
        ResolvedExprKind::Int(_)
        | ResolvedExprKind::Float(_)
        | ResolvedExprKind::Bool(_)
        | ResolvedExprKind::Str(_)
        | ResolvedExprKind::End => 0,
        ResolvedExprKind::Var(VarRef::PatSlot { rule_id, slot, .. })
            if *rule_id == target_rule_id =>
        {
            1u32 << (*slot as u32)
        }
        ResolvedExprKind::Var(_) => 0,
        ResolvedExprKind::Unary { expr: inner, .. }
        | ResolvedExprKind::Field { target: inner, .. } => {
            collect_rule_slots_mask(inner, target_rule_id)
        }
        ResolvedExprKind::Binary { lhs, rhs, .. } => {
            collect_rule_slots_mask(lhs, target_rule_id)
                | collect_rule_slots_mask(rhs, target_rule_id)
        }
        ResolvedExprKind::Call { callee, args } => {
            let mut m = collect_rule_slots_mask(callee, target_rule_id);
            for a in args {
                m |= collect_rule_slots_mask(&a.value, target_rule_id);
            }
            m
        }
        ResolvedExprKind::Index { target, args } => {
            let mut m = collect_rule_slots_mask(target, target_rule_id);
            for a in args {
                m |= collect_rule_slots_mask(a, target_rule_id);
            }
            m
        }
        ResolvedExprKind::List(items) => items
            .iter()
            .fold(0u32, |acc, it| acc | collect_rule_slots_mask(it, target_rule_id)),
        ResolvedExprKind::If {
            cond,
            then_block,
            else_expr,
        } => {
            collect_rule_slots_mask(cond, target_rule_id)
                | collect_block_slots_mask(then_block, target_rule_id)
                | collect_rule_slots_mask(else_expr, target_rule_id)
        }
        ResolvedExprKind::Block(b) => collect_block_slots_mask(b, target_rule_id),
        ResolvedExprKind::Piecewise(arms) => arms.iter().fold(0u32, |acc, (c, v)| {
            acc | collect_rule_slots_mask(c, target_rule_id)
                | collect_rule_slots_mask(v, target_rule_id)
        }),
        ResolvedExprKind::Rule(r) => {
            let mut m = 0u32;
            if let ResolvedRuleLhs::Tuple(params) = &r.lhs {
                for p in params {
                    if let Some(def) = &p.default {
                        m |= collect_rule_slots_mask(def, target_rule_id);
                    }
                }
            }
            if let Some(g) = &r.guard {
                m |= collect_rule_slots_mask(g, target_rule_id);
            }
            m | collect_rule_slots_mask(&r.body, target_rule_id)
        }
    }
}

fn collect_block_slots_mask(block: &ResolvedBlock, target_rule_id: ResolvedRuleId) -> u32 {
    let mut m = 0u32;
    for stmt in &block.stmts {
        match stmt {
            ResolvedStmt::Let { value, .. } | ResolvedStmt::Fn { value, .. } => {
                m |= collect_rule_slots_mask(value, target_rule_id);
            }
            ResolvedStmt::Expr { expr, .. } => {
                m |= collect_rule_slots_mask(expr, target_rule_id);
            }
            ResolvedStmt::Sym { .. } => {}
        }
    }
    m | collect_rule_slots_mask(&block.tail, target_rule_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tensor::ListBuffer;

    #[test]
    fn stage4_required_v04_pipes_placeholders_and_zero_copy_slicing() {
        let mut arena = DagArena::new();

        // 1. `x | sin | exp` and `expr | diff(_, t) | subst(_, ^t => 0.5)` (`ARCHITECTURE_HANDOFF.md` §7.3)
        let out = eval_module(
            &mut arena,
            "\
            sym x, t
            pub fn diff = [
              (c, v)      => 0                               where is_sym(v) && free_of(c, v),
              (v, v)      => 1                               where is_sym(v),
              (u + w, v)  => diff(u, v) + diff(w, v)         where is_sym(v),
              (u * w, v)  => diff(u, v) * w + u * diff(w, v) where is_sym(v),
              (u^n, v)    => n * u^(n - 1) * diff(u, v)      where is_sym(v) && is_int_lit(n),
              (sin(u), v) => cos(u) * diff(u, v)             where is_sym(v),
            ]
            let p1 = x | sin | exp
            let expr = x * t^2 + 3 * t
            let p2 = expr | diff(_, t) | subst(_, ^t => 1/2)
            let pairs = [[3, 4], [5, 9]]
            let p3 = pairs | map(_, p => p[1]^2)
            let xs = 1..5
            let sub = xs[2..end-1]
            let empty_sub = [10, 20][2..end-1]
            [p1, p2, p3, xs, sub]
            ",
        )
        .expect("v0.4 pipeline & slicing module evaluates cleanly");

        assert!(out.warnings.is_empty());
        assert_eq!(
            arena.format_value(out.bindings["p1"]),
            "exp(sin(x))"
        );
        // d/dt (x * t^2 + 3 * t) = 2 * x * t + 3; at t = 1/2 -> x + 3 (`3 + x`)
        assert_eq!(arena.format_value(out.bindings["p2"]), "3 + x");
        assert_eq!(arena.format_value(out.bindings["p3"]), "[9, 25]");
        assert_eq!(arena.format_value(out.bindings["xs"]), "[1, 2, 3, 4, 5]");
        assert_eq!(arena.format_value(out.bindings["sub"]), "[2, 3, 4]");
        assert_eq!(arena.format_value(out.bindings["empty_sub"]), "[]");

        // Verify `xs[2..end-1]` preserves `SliceBuf` `Arc::ptr_eq` WITHOUT copying!
        let Value::List(xs_lid) = out.bindings["xs"] else {
            panic!("expected List for xs");
        };
        let Value::List(sub_lid) = out.bindings["sub"] else {
            panic!("expected List for sub");
        };
        let (ListBuffer::DenseInt(parent_sb), ListBuffer::DenseInt(child_sb)) =
            (arena.list_buffer(xs_lid), arena.list_buffer(sub_lid))
        else {
            panic!("expected DenseInt SliceBufs");
        };
        assert!(Arc::ptr_eq(&parent_sb.data, &child_sb.data));
        assert_eq!(child_sb.offset, 1);
        assert_eq!(child_sb.len, 3);

        // Compile-time rejection of nested `_` (`pairs | map(_, _[1]^2)`):
        assert!(matches!(
            eval_module(&mut arena, "let pairs = [[1, 2]]; pairs | map(_, _[1]^2)"),
            Err(RuntimeError::Compile(CompileError::NestedPlaceholder { .. }))
        ));

        // N-D strided zero-copy slicing with `range(1, end, step: 2)` & symbolic slice lifting:
        let nd_out = eval_module(
            &mut arena,
            "\
            let M = reshape(1..12, [3, 4])
            let view = M[1..end, range(2, end, step: 2)]
            let ragged = [[10, 20, 30], [40, 50]][1..end, 2..end]
            sym v, A, n, j
            let sym_1d = v[2..end-1]
            let sym_2d = A[1..n, j]
            ",
        )
        .expect("N-D & symbolic slicing");
        assert_eq!(
            arena.format_value(nd_out.bindings["view"]),
            "[[2, 4], [6, 8], [10, 12]]"
        );
        let (Value::List(m_lid), Value::List(v_lid)) =
            (nd_out.bindings["M"], nd_out.bindings["view"])
        else {
            panic!("expected tensor lists");
        };
        let (ListBuffer::TensorInt(m_tb), ListBuffer::TensorInt(v_tb)) =
            (arena.list_buffer(m_lid), arena.list_buffer(v_lid))
        else {
            panic!("expected TensorInt");
        };
        assert!(Arc::ptr_eq(&m_tb.data, &v_tb.data));
        assert_eq!(
            arena.format_value(nd_out.bindings["ragged"]),
            "[[20, 30], [50]]"
        );
        assert_eq!(
            arena.format_value(nd_out.bindings["sym_1d"]),
            "v[2..-1 + end]"
        );
        assert_eq!(arena.format_value(nd_out.bindings["sym_2d"]), "A[1..n, j]");

        // Out-of-bounds concrete slice (`a <= b` with `b > len`) raises `OneBasedIndexOutOfBounds`:
        assert_eq!(
            eval_expr(&mut arena, "(1..5)[2..6]"),
            Err(RuntimeError::Eval(EvalError::OneBasedIndexOutOfBounds {
                index: 6,
                len: 5,
            }))
        );
    }

    #[test]
    fn stage4_symbolic_diff_pythagorean_rewrite_and_subst_safety() {
        let mut arena = DagArena::new();

        let out = eval_module(
            &mut arena,
            "\
            sym x, y
            let pythagorean = [
              sin(a)^2 + cos(a)^2 => 1,
              c * sin(a)^2 + c * cos(a)^2 + ..rest => c + rest,
            ]
            pub fn diff = [
              (c, v)      => 0                               where is_sym(v) && free_of(c, v),
              (v, v)      => 1                               where is_sym(v),
              (u + w, v)  => diff(u, v) + diff(w, v)         where is_sym(v),
              (u * w, v)  => diff(u, v) * w + u * diff(w, v) where is_sym(v),
              (u^n, v)    => n * u^(n - 1) * diff(u, v)      where is_sym(v) && is_int_lit(n),
              (sin(u), v) => cos(u) * diff(u, v)             where is_sym(v),
              (cos(u), v) => -sin(u) * diff(u, v)            where is_sym(v),
            ]
            let trig_id = diff(sin(2x)^2 + cos(2x)^2, x)
            let poly_d = diff(x^3 + 3x^2 - 5x + 7, x)
            let simp = (5 * sin(3x)^2 + 5 * cos(3x)^2 + y) | rewrite(_, pythagorean)
            let sub_ok = subst(2x + 3y, ^x => 10, ^y => -4)
            ",
        )
        .expect("symbolic diff & rewrite module");

        assert!(out.pub_exports.contains_key("diff"));
        assert_eq!(out.bindings["trig_id"], Value::Int(0));
        assert_eq!(
            arena.format_value(out.bindings["poly_d"]),
            "-5 + 6*x + 3*x^2"
        );
        assert_eq!(arena.format_value(out.bindings["simp"]), "5 + y");
        assert_eq!(out.bindings["sub_ok"], Value::Int(8));

        // `subst` rejects unpinned bare wildcards (`a => 2`) at runtime with `UnpinnedSubstTarget`:
        assert!(matches!(
            eval_module(&mut arena, "sym x; subst(x + 1, a => 2)"),
            Err(RuntimeError::Eval(EvalError::UnpinnedSubstTarget { .. }))
        ));

        // Direct call on unmatched pattern raises `MatchError` (never returns unevaluated input!):
        assert!(matches!(
            eval_module(&mut arena, "let only_zero = [0 => 1]; only_zero(5)"),
            Err(RuntimeError::Eval(EvalError::MatchError { .. }))
        ));
    }

    #[test]
    fn stage4_lexical_blocks_closures_currying_defaults_and_strict_zero() {
        let mut arena = DagArena::new();

        let out = eval_module(
            &mut arena,
            "\
            // 1. Distinct `SymId`s across nested blocks even with identical name `x`:
            sym x
            let inner_sym = {
              sym x
              x
            }
            let syms_distinct = x != inner_sym

            // 2. Curried closures + block-local recursive `fn` capturing outer bindings:
            let make_linear = m => b => t => m * t + b
            let line = make_linear(3)(7)
            let line_at_4 = line(4)

            let base = 100
            let rec_sum = {
              fn go(n) => if n == 0 { base } else { n + go(n - 1) }
              go(5)
            }

            // 3. Optional named parameters & dependent defaults:
            pub fn wave(t, omega: 2, phase: 0) => cos(omega * t + phase)
            let w0 = wave(0)
            let w_kw = wave(x, phase: pi, omega: 3)
            fn step_pair(a, b: a + 1, c: a * b) => [a, b, c]
            let sp_default = step_pair(4)
            let sp_override = step_pair(4, b: 10)

            // 4. Strict `0` vs `0.0` invariant across arithmetic, `==`, tensors, and `chop`:
            let exact_annihilate = 0 * x
            let float_preserve = 0.0 * x
            let zero_neq_float_zero = (0 == 0.0)
            let sym_eq_zero = Eq(0, 0.0)
            let mixed_mat = [[1, 0], [0.0, 2]]
            let chopped = (0.0 * x + 1e-15 * x + 2.5) | chop(_, tol: 1e-12)
            ",
        )
        .expect("blocks, closures, defaults & strict 0 vs 0.0");

        assert_eq!(out.bindings["syms_distinct"], Value::Bool(true));
        assert_eq!(out.bindings["line_at_4"], Value::Int(19));
        assert_eq!(out.bindings["rec_sum"], Value::Int(115));
        assert_eq!(out.bindings["w0"], Value::Int(1));
        assert_eq!(arena.format_value(out.bindings["w_kw"]), "cos(3*x + pi)");
        assert_eq!(
            arena.format_value(out.bindings["sp_default"]),
            "[4, 5, 20]"
        );
        assert_eq!(
            arena.format_value(out.bindings["sp_override"]),
            "[4, 10, 40]"
        );

        // Strict `0` vs `0.0` verification:
        assert_eq!(out.bindings["exact_annihilate"], Value::Int(0));
        assert_eq!(arena.format_value(out.bindings["float_preserve"]), "0.0*x");
        assert_eq!(out.bindings["zero_neq_float_zero"], Value::Bool(false));
        assert_eq!(out.bindings["sym_eq_zero"], Value::Bool(true));
        let Value::List(mm_lid) = out.bindings["mixed_mat"] else {
            panic!("expected List");
        };
        // Mixed `0` and `0.0` MUST pack as `TensorGeneric` (never coercing exact `0` to `0.0`!):
        assert!(matches!(
            arena.list_buffer(mm_lid),
            ListBuffer::TensorGeneric(_)
        ));
        assert_eq!(out.bindings["chopped"], Value::float(2.5));
    }

    #[test]
    fn stage4_piecewise_symbolic_constructors_ast_fields_and_eval_f64() {
        let mut arena = DagArena::new();

        let out = eval_module(
            &mut arena,
            "\
            // 1. Symbolic `piecewise` (`SPEC.md` §6) + auto-folding under `subst`:
            sym x: Real
            let abs_x = piecewise([
              Ge(x, 0) => x,
              true     => -x,
            ])
            let at_neg = abs_x | subst(_, ^x => -7)
            let at_pos = abs_x | subst(_, ^x => 9)

            // 2. Concrete lazy short-circuiting `piecewise`, `&&`, `||`:
            let safe_recip = v => piecewise([
              v != 0 => 1 / v,
              true   => 0,
            ])
            let recips = [safe_recip(0), safe_recip(4)]
            let sc_and = false && (1 / 0 == 0)
            let sc_or  = true || (1 / 0 == 0)

            // 3. User symbolic constructors with canonical sorted `kwargs` & AST `.head`/`.args`/`.kwargs`:
            sym h, f
            let e1 = h(x | f, b: 2, a: 1)
            let e2 = h(f(x), a: 1, b: 2)
            let same_dag = e1 == e2
            let h_info = [e1.head, e1.args, e1.kwargs, with_head(f(x), sin), symbols(e1)]
            let matched_kw = [h(u, a: 1, b: k) => [u, k]](e1)

            // 4. Exact `sqrt`/`pi`/`eval_f64`, Hilbert matrix tabulation, & zero-copy `[first, ..rest]` recursion:
            sym p: Positive
            let exact_roots = [sqrt(9/16), sqrt(2)^2, sqrt(p^2), [sqrt(u) => u](sqrt(5))]
            let num_trig = (sin(1)^2 + cos(1)^2) | eval_f64
            let hilbert = tabulate([3, 3], (i, j) => 1 / (i + j - 1))

            fn sum_list = [
              []            => 0,
              [head, ..rem] => head + sum_list(rem),
            ]
            let total_1_to_10 = 1..10 | sum_list
            ",
        )
        .expect("piecewise, kwargs, fields, eval_f64 & tabulate");

        assert!(out.warnings.is_empty());
        assert_eq!(
            arena.format_value(out.bindings["abs_x"]),
            "piecewise([Ge(x, 0) => x, true => -1*x])"
        );
        assert_eq!(out.bindings["at_neg"], Value::Int(7));
        assert_eq!(out.bindings["at_pos"], Value::Int(9));
        assert_eq!(arena.format_value(out.bindings["recips"]), "[0, 1/4]");
        assert_eq!(out.bindings["sc_and"], Value::Bool(false));
        assert_eq!(out.bindings["sc_or"], Value::Bool(true));

        assert_eq!(out.bindings["same_dag"], Value::Bool(true));
        assert_eq!(
            arena.format_value(out.bindings["h_info"]),
            "[\"h\", [f(x)], [[\"b\", 2], [\"a\", 1]], sin(x), [x]]"
        );
        assert_eq!(arena.format_value(out.bindings["matched_kw"]), "[f(x), 2]");
        assert_eq!(
            arena.format_value(out.bindings["exact_roots"]),
            "[3/4, 2, p, 5]"
        );

        let Value::Float(trig_fl) = out.bindings["num_trig"] else {
            panic!("expected Float from eval_f64");
        };
        assert!((trig_fl.get() - 1.0).abs() < 1e-15);

        assert_eq!(
            arena.format_value(out.bindings["hilbert"]),
            "[[1, 1/2, 1/3], [1/2, 1/3, 1/4], [1/3, 1/4, 1/5]]"
        );
        assert_eq!(out.bindings["total_1_to_10"], Value::Int(55));

        // Concrete `if` and `<` on symbolic expressions raise `SymbolicConditionInConcreteBranch`:
        assert_eq!(
            eval_module(&mut arena, "sym x; if x > 0 { 1 } else { -1 }").unwrap_err(),
            RuntimeError::Eval(EvalError::SymbolicConditionInConcreteBranch)
        );
        assert_eq!(
            eval_module(&mut arena, "sym x; if Eq(x, 0) { 1 } else { 0 }").unwrap_err(),
            RuntimeError::Eval(EvalError::SymbolicConditionInConcreteBranch)
        );
    }
}
