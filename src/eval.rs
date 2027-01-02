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
    compile_expr, compile_module, is_exported_ident, LocalId, PreludeId, ResolvedBlock,
    ResolvedCallArg, ResolvedExpr, ResolvedExprKind, ResolvedModule, ResolvedPat, ResolvedPatHead,
    ResolvedPatKind, ResolvedRule, ResolvedRuleId, ResolvedRuleLhs, ResolvedStmt, VarRef,
};
use crate::stack::with_large_stack;
use crate::tensor::IndexArg;
use crate::{BuiltinId, DagArena, EvalError, FnSlotId, HeadId, KeyId, Span, Value};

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
    /// Subset of top-level Go-style uppercase-initial declarations (`let`, `sym`, `fn`).
    pub exports: HashMap<String, Value>,
    /// Static compiler warnings (e.g., `CompileWarning::PatternShadowsSymbol`).
    pub warnings: Vec<CompileWarning>,
}

/// Compiles and evaluates a Cardinal source module in `arena`.
pub fn eval_module(arena: &mut DagArena, source: &str) -> Result<ModuleEvalOutput, RuntimeError> {
    with_large_stack(|| {
        let out = compile_module(source)?;
        let mut evaluator = Evaluator::new();
        let mut eval_out = evaluator.eval_resolved_module(arena, &out.resolved)?;
        eval_out.warnings = out.warnings;
        Ok(eval_out)
    })
}

/// Compiles and evaluates a single standalone Cardinal expression in `arena`.
pub fn eval_expr(arena: &mut DagArena, source: &str) -> Result<Value, RuntimeError> {
    with_large_stack(|| {
        let out = compile_expr(source)?;
        let mut evaluator = Evaluator::new();
        evaluator.eval_resolved_expr(arena, &out.resolved)
    })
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
    error_span: Option<Span>,
}

impl Evaluator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the innermost source `Span` recorded for the most recent evaluation error, if any.
    pub fn last_error_span(&self) -> Option<Span> {
        self.error_span
    }

    #[inline]
    fn record_err_span(&mut self, span: Span) {
        if self.error_span.is_none() {
            self.error_span = Some(span);
        }
    }

    /// Evaluates a pre-resolved `ResolvedModule` in `arena`.
    pub fn eval_resolved_module(
        &mut self,
        arena: &mut DagArena,
        module: &ResolvedModule,
    ) -> Result<ModuleEvalOutput, RuntimeError> {
        with_large_stack(|| self.eval_resolved_module_inner(arena, module))
    }

    fn eval_resolved_module_inner(
        &mut self,
        arena: &mut DagArena,
        module: &ResolvedModule,
    ) -> Result<ModuleEvalOutput, RuntimeError> {
        self.error_span = None;
        let mut last_value = None;
        let mut bindings = HashMap::new();
        let mut exports = HashMap::new();

        for stmt in &module.stmts {
            let stmt_span = match stmt {
                ResolvedStmt::Let { span, .. }
                | ResolvedStmt::Sym { span, .. }
                | ResolvedStmt::Fn { span, .. }
                | ResolvedStmt::Expr { span, .. } => *span,
            };
            let step: Result<(), RuntimeError> = match stmt {
                ResolvedStmt::Let {
                    id, name, value, ..
                } => {
                    let val = self.eval_resolved_expr(arena, value)?;
                    self.env.locals.insert(*id, LocalBinding::Val(val));
                    bindings.insert(name.clone(), val);
                    if is_exported_ident(name) {
                        exports.insert(name.clone(), val);
                    }
                    last_value = None;
                    Ok(())
                }
                ResolvedStmt::Sym { decls, .. } => {
                    for d in decls {
                        let sym_val = arena.decl_sym(d.name.clone(), d.domain);
                        self.env.locals.insert(d.id, LocalBinding::Val(sym_val));
                        bindings.insert(d.name.clone(), sym_val);
                        if is_exported_ident(&d.name) {
                            exports.insert(d.name.clone(), sym_val);
                        }
                    }
                    last_value = None;
                    Ok(())
                }
                ResolvedStmt::Fn {
                    id,
                    name,
                    value,
                    ..
                } => {
                    let callable = self.eval_fn_binding(arena, *id, name, value)?;
                    bindings.insert(name.clone(), callable);
                    if is_exported_ident(name) {
                        exports.insert(name.clone(), callable);
                    }
                    last_value = None;
                    Ok(())
                }
                ResolvedStmt::Expr { expr, .. } => {
                    let val = self.eval_resolved_expr(arena, expr)?;
                    last_value = Some(val);
                    Ok(())
                }
            };
            if let Err(err) = step {
                self.record_err_span(stmt_span);
                return Err(err);
            }
        }

        Ok(ModuleEvalOutput {
            last_value,
            bindings,
            exports,
            warnings: Vec::new(),
        })
    }

    /// Evaluates a pre-resolved `ResolvedExpr` in `arena` on the current stack.
    ///
    /// Wrap the call in [`with_large_stack`] if `expr` may recurse deeply.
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
        arena.check_stack()?;
        let res = self.eval_expr_named_inner(arena, expr, fn_name_hint);
        if res.is_err() {
            self.record_err_span(expr.span);
        }
        res
    }

    fn eval_expr_named_inner(
        &mut self,
        arena: &mut DagArena,
        expr: &ResolvedExpr,
        fn_name_hint: Option<&str>,
    ) -> Result<Value, RuntimeError> {
        match &expr.kind {
            ResolvedExprKind::Int(n) => Ok(Value::Int(*n)),
            ResolvedExprKind::BigInt(bi) => Ok(arena.intern_bigint(bi.clone())),
            ResolvedExprKind::Float(v) => Ok(Value::float(*v)),
            ResolvedExprKind::BigFloat(bf) => Ok(arena.intern_bigfloat(bf.clone())),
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
                    "arguments" => Ok(call_builtin_impl(arena, BuiltinId::ARGS, &[tv], &[])?),
                    "keywordArguments" => {
                        Ok(call_builtin_impl(arena, BuiltinId::KWARGS, &[tv], &[])?)
                    }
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
        // Structural constructor fast-path for `Index(target, i1, ...)` so `end` and `Range`
        // zero-copy slices behave identically to `target[i1, ...]`:
        if matches!(
            callee.kind,
            ResolvedExprKind::Var(VarRef::Prelude(PreludeId::Builtin(BuiltinId::INDEX)))
        ) {
            for a in args {
                if let Some(kname) = &a.name {
                    return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                        key: kname.clone(),
                    }));
                }
            }
            if args.len() < 2 {
                return Err(RuntimeError::Eval(EvalError::ArityMismatch {
                    callable: "Index".to_string(),
                    expected_min: 2,
                    expected_max: None,
                    found: args.len(),
                }));
            }
            let axis_exprs: Vec<ResolvedExpr> =
                args[1..].iter().map(|a| a.value.clone()).collect();
            return self.eval_index(arena, &args[0].value, &axis_exprs);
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
            // Direct `Range(start, stop, step: s)` in `[...]` -> `IndexArg::SteppedRange` (`SPEC.md` §4.2)
            ResolvedExprKind::Call { callee, args }
                if matches!(
                    callee.kind,
                    ResolvedExprKind::Var(VarRef::Prelude(PreludeId::Builtin(
                        BuiltinId::RANGE
                    )))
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
                        callable: "Range".to_string(),
                        expected_min: 2,
                        expected_max: Some(3),
                        found: pos_vals.len(),
                    }));
                }
                let step = if pos_vals.len() == 3 && kw_step.is_none() {
                    Some(pos_vals[2])
                } else {
                    kw_step
                };
                if let Some(s) = step {
                    Ok(IndexArg::SteppedRange {
                        start: pos_vals[0],
                        stop: pos_vals[1],
                        step: s,
                    })
                } else {
                    Ok(IndexArg::Range {
                        start: pos_vals[0],
                        stop: pos_vals[1],
                    })
                }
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
                "`Piecewise` requires at least one `guard => value` branch",
            )));
        }

        let mut kept_pairs: Vec<(Value, Value)> = Vec::new();
        for (cond_expr, val_expr) in arms {
            let cond_val = self.eval_resolved_expr(arena, cond_expr)?;
            match cond_val {
                Value::Bool(false) => {
                    // Dead branch: do NOT evaluate `val_expr` (so `Piecewise([Unequal(x, 0) => 1/x, true => 0])` at `x = 0` is safe!).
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
                        "`Piecewise` branch condition must evaluate to `Bool` or a symbolic relation",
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
            ResolvedPatKind::BigInt(bi) => Ok(Pat::Lit(arena.intern_bigint(bi.clone()))),
            ResolvedPatKind::Rational(r) => Ok(Pat::Lit(arena.intern_rat(r.clone()))),
            ResolvedPatKind::Float(v) => Ok(Pat::Lit(Value::float(*v))),
            ResolvedPatKind::BigFloat(bf) => Ok(Pat::Lit(arena.intern_bigfloat(bf.clone()))),
            ResolvedPatKind::Bool(b) => Ok(Pat::Lit(Value::Bool(*b))),
            ResolvedPatKind::Str(s) => Ok(Pat::Lit(arena.intern_str(s))),
            ResolvedPatKind::Rest(opt) => Ok(Pat::Rest(opt.as_ref().map(|(_, n)| n.clone()))),
            ResolvedPatKind::End => Ok(Pat::app(HeadId::END, Vec::new())),
            ResolvedPatKind::Add(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.lower_pat(arena, it)?);
                }
                canonical_add_pat(arena, out)
            }
            ResolvedPatKind::Mul(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.lower_pat(arena, it)?);
                }
                canonical_mul_pat(arena, out)
            }
            ResolvedPatKind::Pow(base, exp) => {
                let b = self.lower_pat(arena, base)?;
                let e = self.lower_pat(arena, exp)?;
                canonical_pow_pat(arena, b, e)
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
                    ResolvedPatHead::Builtin(HeadId::POW) => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() != 2 {
                            return Err(RuntimeError::Eval(EvalError::ArityError {
                                head: "Power",
                                expected: 2,
                                found: r_args.len(),
                            }));
                        }
                        let mut it = r_args.into_iter();
                        let b = it.next().unwrap();
                        let e = it.next().unwrap();
                        canonical_pow_pat(arena, b, e)
                    }
                    ResolvedPatHead::Builtin(hid) => {
                        Ok(Pat::app_with_kwargs(*hid, r_args, r_kwargs))
                    }
                    ResolvedPatHead::NamedIntrinsic("Sqrt") => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() != 1 {
                            return Err(RuntimeError::Eval(EvalError::ArityError {
                                head: "Sqrt",
                                expected: 1,
                                found: r_args.len(),
                            }));
                        }
                        let base = r_args.pop().unwrap();
                        let half = arena.rational(1, 2)?;
                        canonical_pow_pat(arena, base, Pat::Lit(half))
                    }
                    ResolvedPatHead::NamedIntrinsic("Negate") => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() != 1 {
                            return Err(RuntimeError::Eval(EvalError::ArityError {
                                head: "Negate",
                                expected: 1,
                                found: r_args.len(),
                            }));
                        }
                        let inner = r_args.pop().unwrap();
                        canonical_mul_pat(arena, vec![Pat::Lit(Value::Int(-1)), inner])
                    }
                    ResolvedPatHead::NamedIntrinsic("Subtract") => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() == 1 {
                            let inner = r_args.pop().unwrap();
                            canonical_mul_pat(arena, vec![Pat::Lit(Value::Int(-1)), inner])
                        } else if r_args.len() == 2 {
                            let mut it = r_args.into_iter();
                            let a = it.next().unwrap();
                            let b = it.next().unwrap();
                            let neg_b = canonical_mul_pat(arena, vec![Pat::Lit(Value::Int(-1)), b])?;
                            canonical_add_pat(arena, vec![a, neg_b])
                        } else {
                            Err(RuntimeError::Eval(EvalError::ArityMismatch {
                                callable: "Subtract".to_string(),
                                expected_min: 1,
                                expected_max: Some(2),
                                found: r_args.len(),
                            }))
                        }
                    }
                    ResolvedPatHead::NamedIntrinsic("Divide") => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() != 2 {
                            return Err(RuntimeError::Eval(EvalError::ArityError {
                                head: "Divide",
                                expected: 2,
                                found: r_args.len(),
                            }));
                        }
                        let mut it = r_args.into_iter();
                        let a = it.next().unwrap();
                        let b = it.next().unwrap();
                        let inv_b = canonical_pow_pat(arena, b, Pat::Lit(Value::Int(-1)))?;
                        canonical_mul_pat(arena, vec![a, inv_b])
                    }
                    ResolvedPatHead::NamedIntrinsic("Rational") => {
                        if let Some((kid, _)) = r_kwargs.first() {
                            return Err(RuntimeError::Eval(EvalError::UnknownKeywordArg {
                                key: arena.resolve_key(*kid).to_string(),
                            }));
                        }
                        if r_args.len() != 2 {
                            return Err(RuntimeError::Eval(EvalError::ArityError {
                                head: "Rational",
                                expected: 2,
                                found: r_args.len(),
                            }));
                        }
                        match (&r_args[0], &r_args[1]) {
                            (Pat::Lit(na), Pat::Lit(nb))
                                if na.is_exact_integer() && nb.is_exact_integer() =>
                            {
                                Ok(Pat::Lit(arena.div(*na, *nb)?))
                            }
                            _ => Err(RuntimeError::Eval(EvalError::TypeError(
                                "`Rational` in a pattern expects two concrete integer literals",
                            ))),
                        }
                    }
                    ResolvedPatHead::NamedIntrinsic("BigFloat") => {
                        let mut pos_vals = Vec::with_capacity(r_args.len());
                        for p in &r_args {
                            match p {
                                Pat::Lit(v) => pos_vals.push(*v),
                                _ => {
                                    return Err(RuntimeError::Eval(EvalError::TypeError(
                                        "`BigFloat` in a pattern expects concrete literal arguments",
                                    )))
                                }
                            }
                        }
                        let mut kw_vals = Vec::with_capacity(r_kwargs.len());
                        for (kid, kp) in &r_kwargs {
                            match kp {
                                Pat::Lit(v) => kw_vals.push((*kid, *v)),
                                _ => {
                                    return Err(RuntimeError::Eval(EvalError::TypeError(
                                        "`BigFloat` in a pattern expects concrete literal arguments",
                                    )))
                                }
                            }
                        }
                        let bf_val = call_builtin_impl(arena, BuiltinId::BF, &pos_vals, &kw_vals)?;
                        Ok(Pat::Lit(bf_val))
                    }
                    ResolvedPatHead::NamedIntrinsic(other) => {
                        let hid = arena.intern_head(other);
                        Ok(Pat::app_with_kwargs(hid, r_args, r_kwargs))
                    }
                    ResolvedPatHead::UserSym { id, .. } => {
                        let Some(LocalBinding::Val(Value::Sym(sym))) = self.env.locals.get(id) else {
                            unreachable!("pattern head resolved to a `sym` declaration");
                        };
                        let hid = arena.sym_head(*sym);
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
                error_span: None,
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
            ResolvedExprKind::BigInt(bi) => Some(Rhs::lit(arena.intern_bigint(bi.clone()))),
            ResolvedExprKind::Float(v) => Some(Rhs::float(*v)),
            ResolvedExprKind::BigFloat(bf) => Some(Rhs::lit(arena.intern_bigfloat(bf.clone()))),
            ResolvedExprKind::Bool(b) => Some(Rhs::bool_lit(*b)),
            ResolvedExprKind::Str(s) => Some(Rhs::lit(arena.intern_str(s))),
            ResolvedExprKind::Var(vref) => match vref {
                VarRef::PatSlot { rule_id, name, .. } if *rule_id == current_rule_id => {
                    Some(Rhs::Var(name.clone()))
                }
                VarRef::Prelude(PreludeId::Builtin(BuiltinId::INDEX)) => None,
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
                    ResolvedExprKind::Var(VarRef::Prelude(PreludeId::Builtin(BuiltinId::INDEX)))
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
                                    BuiltinId::IS_INTEGER => {
                                        return Guard::IsExactInt(name.clone())
                                    }
                                    BuiltinId::IS_RATIONAL => {
                                        return Guard::IsRational(name.clone())
                                    }
                                    BuiltinId::IS_FLOAT => return Guard::IsFloat(name.clone()),
                                    BuiltinId::IS_SYM => return Guard::IsSym(name.clone()),
                                    BuiltinId::IS_STR => return Guard::IsStr(name.clone()),
                                    BuiltinId::IS_LIST => return Guard::IsList(name.clone()),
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
                error_span: None,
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

/// Builds an `Add` pattern in the form `DagArena::add_many` stores sums: numeric terms folded into
/// one constant, exact `0` dropped, and like terms merged so that `u + u` is `2*u`.
fn canonical_add_pat(arena: &mut DagArena, items: Vec<Pat>) -> Result<Pat, RuntimeError> {
    let original = Pat::add(items);
    let Pat::App { args, .. } = &original else {
        return Ok(original);
    };

    let mut const_sum: Option<Value> = None;
    let mut terms = Vec::with_capacity(args.len());
    for arg in args {
        match arg {
            Pat::Lit(v) if v.is_number() => {
                const_sum = Some(match const_sum {
                    Some(acc) => arena.add(acc, *v)?,
                    None => *v,
                });
            }
            other => terms.push(other.clone()),
        }
    }

    let split = |term: &Pat| match term {
        Pat::App {
            head: HeadId::MUL,
            args,
            kwargs,
        } if kwargs.is_empty() => match args.as_slice() {
            [Pat::Lit(c), base] if c.is_number() => (*c, base.clone()),
            [Pat::Lit(c), rest @ ..] if c.is_number() => (*c, Pat::mul(rest.to_vec())),
            _ => (Value::Int(1), term.clone()),
        },
        _ => (Value::Int(1), term.clone()),
    };
    let unmerged_len = terms.len();
    let mut terms = merge_like_pats(arena, &terms, split, |arena, coeff, base| {
        canonical_mul_pat(arena, vec![Pat::Lit(coeff), base])
    })?;

    let Some(c) = const_sum else {
        return Ok(if terms.len() == unmerged_len {
            original
        } else if terms.len() == 1 {
            terms.remove(0)
        } else {
            Pat::add(terms)
        });
    };
    if terms.is_empty() {
        return Ok(Pat::Lit(c));
    }
    // `0 + ..rest` needs its enclosing `Add`: keep exact `0` there, and drop it everywhere else.
    if c.is_exact_zero() && !matches!(terms.as_slice(), [Pat::Rest(_)]) {
        return Ok(if terms.len() == 1 {
            terms.remove(0)
        } else {
            Pat::add(terms)
        });
    }
    terms.insert(0, Pat::Lit(c));
    Ok(Pat::add(terms))
}

/// Merges equal patterns within a sum or product. `split` gives an item's `(weight, base)` (coefficient
/// or exponent) and `rebuild` turns the total weight of several equal bases back into a pattern.
///
/// Items stay as written where merging would change what the rule means: wildcards `_` match
/// independently, a total of `0` would no longer bind its variables, and a total of `1` on a bare
/// variable (`sqrt(u)*sqrt(u)`) would match everything.
fn merge_like_pats(
    arena: &mut DagArena,
    items: &[Pat],
    split: impl Fn(&Pat) -> (Value, Pat),
    mut rebuild: impl FnMut(&mut DagArena, Value, Pat) -> Result<Pat, RuntimeError>,
) -> Result<Vec<Pat>, RuntimeError> {
    struct Group {
        weight: Value,
        base: Pat,
        members: Vec<Pat>,
    }

    let mut groups: Vec<Group> = Vec::with_capacity(items.len());
    for item in items {
        let (weight, base) = split(item);
        let mergeable = !has_independent_wildcard(&base) && !matches!(base, Pat::Lit(_));
        let same = groups.iter_mut().find(|g| mergeable && g.base == base);
        if let Some(group) = same {
            group.weight = arena.add(group.weight, weight)?;
            group.members.push(item.clone());
        } else {
            groups.push(Group {
                weight,
                base,
                members: vec![item.clone()],
            });
        }
    }

    let mut out = Vec::with_capacity(groups.len());
    for mut group in groups {
        let keep = group.members.len() == 1
            || group.weight.is_exact_zero()
            || (group.weight.is_exact_one() && matches!(group.base, Pat::Var(_)));
        if keep {
            out.append(&mut group.members);
        } else {
            out.push(rebuild(arena, group.weight, group.base)?);
        }
    }
    Ok(out)
}

/// True if two copies of `pat` may match different values: it contains `_`, `..` or `..rest`.
fn has_independent_wildcard(pat: &Pat) -> bool {
    match pat {
        Pat::Any | Pat::Rest(_) => true,
        Pat::Var(_) | Pat::Pin(_) | Pat::Lit(_) => false,
        Pat::App { args, kwargs, .. } => {
            args.iter().any(has_independent_wildcard)
                || kwargs.iter().any(|(_, p)| has_independent_wildcard(p))
        }
        Pat::List(items) => items.iter().any(has_independent_wildcard),
    }
}

/// Builds a `Mul` pattern in the form `DagArena::mul_many` stores products: repeated factors merged into
/// powers (`u*u` is `u^2`), numeric factors folded into one coefficient, a unit coefficient dropped, and a coefficient distributed over a lone sum.
fn canonical_mul_pat(arena: &mut DagArena, items: Vec<Pat>) -> Result<Pat, RuntimeError> {
    let original = Pat::mul(items);
    let Pat::App { args, .. } = &original else {
        return Ok(original);
    };

    let mut coeff: Option<Value> = None;
    let mut factors = Vec::with_capacity(args.len());
    for arg in args {
        match arg {
            Pat::Lit(v) if v.is_number() => {
                coeff = Some(match coeff {
                    Some(c) => arena.mul(c, *v)?,
                    None => *v,
                });
            }
            other => factors.push(other.clone()),
        }
    }

    let split = |factor: &Pat| match factor {
        Pat::App {
            head: HeadId::POW,
            args,
            ..
        } => match args.as_slice() {
            [base, Pat::Lit(e)] if e.is_number() => (*e, base.clone()),
            _ => (Value::Int(1), factor.clone()),
        },
        _ => (Value::Int(1), factor.clone()),
    };
    let unmerged_len = factors.len();
    let mut factors = merge_like_pats(arena, &factors, split, |arena, exp, base| {
        canonical_pow_pat(arena, base, Pat::Lit(exp))
    })?;

    let Some(c) = coeff else {
        return Ok(if factors.len() == unmerged_len {
            original
        } else if factors.len() == 1 {
            factors.remove(0)
        } else {
            Pat::mul(factors)
        });
    };
    if factors.is_empty() {
        return Ok(Pat::Lit(c));
    }
    // `0 * u` cannot bind `u`, and `1 * ..rest` needs its enclosing `Mul`: keep both as written.
    if c.is_exact_zero() || matches!(factors.as_slice(), [Pat::Rest(_)]) {
        return Ok(original);
    }
    if c.is_exact_one() {
        return Ok(if factors.len() == 1 {
            factors.remove(0)
        } else {
            Pat::mul(factors)
        });
    }
    if let [Pat::App {
        head: HeadId::ADD,
        args: terms,
        kwargs,
    }] = factors.as_slice()
    {
        if kwargs.is_empty() && !terms.iter().any(|t| matches!(t, Pat::Rest(_))) {
            let mut distributed = Vec::with_capacity(terms.len());
            for term in terms {
                distributed.push(canonical_mul_pat(arena, vec![Pat::Lit(c), term.clone()])?);
            }
            return canonical_add_pat(arena, distributed);
        }
    }
    factors.insert(0, Pat::Lit(c));
    Ok(Pat::mul(factors))
}

/// Builds a `Pow` pattern in the form `DagArena::pow` stores powers: numeric powers folded, `u^1`
/// unwrapped, and `(u^a)^n` merged to `u^(a*n)` for exact integer `n`.
fn canonical_pow_pat(arena: &mut DagArena, base: Pat, exp: Pat) -> Result<Pat, RuntimeError> {
    let Pat::Lit(e) = exp else {
        return Ok(Pat::pow(base, exp));
    };
    if e.is_exact_one() {
        return Ok(base);
    }
    match base {
        Pat::Lit(b) if b.is_number() && e.is_number() => {
            let folded = arena.pow(b, e)?;
            Ok(if folded.is_number() {
                Pat::Lit(folded)
            } else {
                Pat::pow(Pat::Lit(b), exp)
            })
        }
        Pat::App {
            head: HeadId::POW,
            mut args,
            kwargs,
        } if args.len() == 2 && kwargs.is_empty() && e.is_exact_integer() && !e.is_exact_zero() => {
            let inner_exp = args.remove(1);
            let inner_base = args.remove(0);
            let merged = canonical_mul_pat(arena, vec![inner_exp, Pat::Lit(e)])?;
            canonical_pow_pat(arena, inner_base, merged)
        }
        base => Ok(Pat::pow(base, exp)),
    }
}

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
        | ResolvedExprKind::BigInt(_)
        | ResolvedExprKind::Float(_)
        | ResolvedExprKind::BigFloat(_)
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
            if let ResolvedRuleLhs::Unary(pat) = &r.lhs {
                m |= collect_pinned_slots_mask(pat, target_rule_id);
            }
            if let ResolvedRuleLhs::Tuple(params) = &r.lhs {
                for p in params {
                    m |= collect_pinned_slots_mask(&p.pat, target_rule_id);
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

/// Slots of `target_rule_id` that `pat` reads through `^pin`s.
fn collect_pinned_slots_mask(pat: &ResolvedPat, target_rule_id: ResolvedRuleId) -> u32 {
    let union = |pats: &[ResolvedPat]| {
        pats.iter()
            .fold(0u32, |acc, p| acc | collect_pinned_slots_mask(p, target_rule_id))
    };
    match &pat.kind {
        ResolvedPatKind::Pin {
            target: VarRef::PatSlot { rule_id, slot, .. },
            ..
        } if *rule_id == target_rule_id => 1u32 << (*slot as u32),
        ResolvedPatKind::Add(items) | ResolvedPatKind::Mul(items) | ResolvedPatKind::List(items) => {
            union(items)
        }
        ResolvedPatKind::Pow(base, exp) => {
            collect_pinned_slots_mask(base, target_rule_id)
                | collect_pinned_slots_mask(exp, target_rule_id)
        }
        ResolvedPatKind::App { args, kwargs, .. } => kwargs.iter().fold(union(args), |acc, (_, p)| {
            acc | collect_pinned_slots_mask(p, target_rule_id)
        }),
        ResolvedPatKind::Pin { .. }
        | ResolvedPatKind::Any
        | ResolvedPatKind::Var { .. }
        | ResolvedPatKind::Int(_)
        | ResolvedPatKind::BigInt(_)
        | ResolvedPatKind::Rational(_)
        | ResolvedPatKind::Float(_)
        | ResolvedPatKind::BigFloat(_)
        | ResolvedPatKind::Bool(_)
        | ResolvedPatKind::Str(_)
        | ResolvedPatKind::Rest(_)
        | ResolvedPatKind::End => 0,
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

        // 1. `x | Sin | Exp` and `expr | Diff(_, t) | Substitute(_, ^t => 0.5)` (`ARCHITECTURE_HANDOFF.md` §7.3)
        let out = eval_module(
            &mut arena,
            "\
            sym x, t
            fn Diff = [
              (c, v)      => 0                               where IsSymbol(v) && FreeOf(c, v),
              (v, v)      => 1                               where IsSymbol(v),
              (u + w, v)  => Diff(u, v) + Diff(w, v)         where IsSymbol(v),
              (u * w, v)  => Diff(u, v) * w + u * Diff(w, v) where IsSymbol(v),
              (u^n, v)    => n * u^(n - 1) * Diff(u, v)      where IsSymbol(v) && IsInteger(n),
              (Sin(u), v) => Cos(u) * Diff(u, v)             where IsSymbol(v),
            ]
            let p1 = x | Sin | Exp
            let expr = x * t^2 + 3 * t
            let p2 = expr | Diff(_, t) | Substitute(_, ^t => 1/2)
            let pairs = [[3, 4], [5, 9]]
            let p3 = pairs | Map(_, p => p[1]^2)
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
            "Exp(Sin(x))"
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

        // Compile-time rejection of nested `_` (`pairs | Map(_, _[1]^2)`):
        assert!(matches!(
            eval_module(&mut arena, "let pairs = [[1, 2]]; pairs | Map(_, _[1]^2)"),
            Err(RuntimeError::Compile(CompileError::NestedPlaceholder { .. }))
        ));

        // N-D strided zero-copy slicing with `Range(1, end, step: 2)` & symbolic slice lifting:
        let nd_out = eval_module(
            &mut arena,
            "\
            let M = Reshape(1..12, [3, 4])
            let view = M[1..end, Range(2, end, step: 2)]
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
            sym x, y, ExportedSym
            let ExportedConst = 99
            let pythagorean = [
              Sin(a)^2 + Cos(a)^2 => 1,
              c * Sin(a)^2 + c * Cos(a)^2 + ..rest => c + rest,
            ]
            fn Diff = [
              (c, v)      => 0                               where IsSymbol(v) && FreeOf(c, v),
              (v, v)      => 1                               where IsSymbol(v),
              (u + w, v)  => Diff(u, v) + Diff(w, v)         where IsSymbol(v),
              (u * w, v)  => Diff(u, v) * w + u * Diff(w, v) where IsSymbol(v),
              (u^n, v)    => n * u^(n - 1) * Diff(u, v)      where IsSymbol(v) && IsInteger(n),
              (Sin(u), v) => Cos(u) * Diff(u, v)             where IsSymbol(v),
              (Cos(u), v) => -Sin(u) * Diff(u, v)            where IsSymbol(v),
            ]
            let trig_id = Diff(Sin(2x)^2 + Cos(2x)^2, x)
            let poly_d = Diff(x^3 + 3x^2 - 5x + 7, x)
            let simp = (5 * Sin(3x)^2 + 5 * Cos(3x)^2 + y) | Rewrite(_, pythagorean)
            let sub_ok = Substitute(2x + 3y, ^x => 10, ^y => -4)
            ",
        )
        .expect("symbolic diff & rewrite module");

        assert!(out.exports.contains_key("Diff"));
        assert!(out.exports.contains_key("ExportedConst"));
        assert!(out.exports.contains_key("ExportedSym"));
        assert!(!out.exports.contains_key("pythagorean"));
        assert!(!out.exports.contains_key("x"));
        assert_eq!(out.bindings["trig_id"], Value::Int(0));
        assert_eq!(
            arena.format_value(out.bindings["poly_d"]),
            "-5 + 6*x + 3*x^2"
        );
        assert_eq!(arena.format_value(out.bindings["simp"]), "5 + y");
        assert_eq!(out.bindings["sub_ok"], Value::Int(8));

        // `Substitute` rejects unpinned bare wildcards (`a => 2`) at runtime with `UnpinnedSubstTarget`:
        assert!(matches!(
            eval_module(&mut arena, "sym x; Substitute(x + 1, a => 2)"),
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
            fn Wave(t, omega: 2, phase: 0) => Cos(omega * t + phase)
            let w0 = Wave(0)
            let w_kw = Wave(x, phase: Pi, omega: 3)
            fn step_pair(a, b: a + 1, c: a * b) => [a, b, c]
            let sp_default = step_pair(4)
            let sp_override = step_pair(4, b: 10)

            // 4. Strict `0` vs `0.0` invariant across arithmetic, `==`, tensors, and `Chop`:
            let exact_annihilate = 0 * x
            let float_preserve = 0.0 * x
            let zero_neq_float_zero = (0 == 0.0)
            let sym_eq_zero = Equal(0, 0.0)
            let mixed_mat = [[1, 0], [0.0, 2]]
            let chopped = (0.0 * x + 1e-15 * x + 2.5) | Chop(_, tolerance: 1e-12)
            ",
        )
        .expect("blocks, closures, defaults & strict 0 vs 0.0");

        assert_eq!(out.bindings["syms_distinct"], Value::Bool(true));
        assert_eq!(out.bindings["line_at_4"], Value::Int(19));
        assert_eq!(out.bindings["rec_sum"], Value::Int(115));
        assert_eq!(out.bindings["w0"], Value::Int(1));
        assert_eq!(arena.format_value(out.bindings["w_kw"]), "Cos(3*x + Pi)");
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
            // 1. Symbolic `Piecewise` (`SPEC.md` §6) + auto-folding under `Substitute`:
            sym x: Real
            let abs_x = Piecewise([
              GreaterEqual(x, 0) => x,
              true               => -x,
            ])
            let at_neg = abs_x | Substitute(_, ^x => -7)
            let at_pos = abs_x | Substitute(_, ^x => 9)

            // 2. Concrete lazy short-circuiting `Piecewise`, `&&`, `||`:
            let safe_recip = v => Piecewise([
              v != 0 => 1 / v,
              true   => 0,
            ])
            let recips = [safe_recip(0), safe_recip(4)]
            let sc_and = false && (1 / 0 == 0)
            let sc_or  = true || (1 / 0 == 0)

            // 3. User symbolic constructors with canonical sorted `kwargs` & AST `.head`/`.arguments`/`.keywordArguments`:
            sym h, f
            let e1 = h(x | f, b: 2, a: 1)
            let e2 = h(f(x), a: 1, b: 2)
            let same_dag = e1 == e2
            let h_info = [e1.head, e1.arguments, e1.keywordArguments, WithHead(f(x), Sin), Symbols(e1)]
            let matched_kw = [h(u, a: 1, b: k) => [u, k]](e1)

            // 4. Exact `Sqrt`/`Pi`/`EvaluateFloat64`, Hilbert matrix tabulation, & zero-copy `[first, ..rest]` recursion:
            sym p: Positive
            let exact_roots = [Sqrt(9/16), Sqrt(2)^2, Sqrt(p^2), [Sqrt(u) => u](Sqrt(5))]
            let num_trig = (Sin(1)^2 + Cos(1)^2) | EvaluateFloat64
            let hilbert = Tabulate([3, 3], (i, j) => 1 / (i + j - 1))

            fn sum_list = [
              []            => 0,
              [head, ..rem] => head + sum_list(rem),
            ]
            let total_1_to_10 = 1..10 | sum_list
            ",
        )
        .expect("Piecewise, kwargs, fields, EvaluateFloat64 & Tabulate");

        assert!(out.warnings.is_empty());
        assert_eq!(
            arena.format_value(out.bindings["abs_x"]),
            "Piecewise([GreaterEqual(x, 0) => x, true => -x])"
        );
        assert_eq!(out.bindings["at_neg"], Value::Int(7));
        assert_eq!(out.bindings["at_pos"], Value::Int(9));
        assert_eq!(arena.format_value(out.bindings["recips"]), "[0, 1/4]");
        assert_eq!(out.bindings["sc_and"], Value::Bool(false));
        assert_eq!(out.bindings["sc_or"], Value::Bool(true));

        assert_eq!(out.bindings["same_dag"], Value::Bool(true));
        assert_eq!(
            arena.format_value(out.bindings["h_info"]),
            "[\"h\", [f(x)], [[\"b\", 2], [\"a\", 1]], Sin(x), [x]]"
        );
        assert_eq!(arena.format_value(out.bindings["matched_kw"]), "[f(x), 2]");
        assert_eq!(
            arena.format_value(out.bindings["exact_roots"]),
            "[3/4, 2, p, 5]"
        );

        let Value::Float(trig_fl) = out.bindings["num_trig"] else {
            panic!("expected Float from EvaluateFloat64");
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
            eval_module(&mut arena, "sym x; if Equal(x, 0) { 1 } else { 0 }").unwrap_err(),
            RuntimeError::Eval(EvalError::SymbolicConditionInConcreteBranch)
        );
    }

    #[test]
    fn stage5_bigint_demotion_arbitrary_literals_and_roots() {
        let mut arena = DagArena::new();
        let out = eval_module(
            &mut arena,
            "
            // 1. Seamless i64 <-> BigInt promotion & canonical demotion back to Value::Int:
            let max64 = 9223372036854775807
            let min64 = -9223372036854775808
            let promoted = max64 + 1
            let demoted = promoted - 1
            let abs_min = Abs(min64)
            let back_min = -abs_min
            let pow_ratio = (2 ^ 200) / (2 ^ 196)

            // 2. Arbitrary-length (> u128::MAX) integer literals, juxtaposition & pattern matching:
            sym x
            let huge = 100000000000000000000000000000000000000000000000000
            let juxt_huge = 100000000000000000000000000000000000000000000000000x
            let matched_huge = [
              -100000000000000000000000000000000000000000000000000x => 42,
              _ => 0,
            ](-juxt_huge)

            // 3. Exact 100! factorial, BigRational cancellation, exact Sqrt & real CubeRoot:
            let fact_50 = Fold(1..50, 1, (acc, k) => acc * k)
            let preds = [IsInteger(promoted), IsInteger(fact_50), IsRational(fact_50 / 7)]
            let big_sqrt = Sqrt((10 ^ 100) / 9)
            let big_cbrt = [CubeRoot(-27 / 64), CubeRoot(-(10 ^ 90)), CubeRoot(5)]
            ",
        )
        .expect("Stage 5B BigInt, Rational & exact roots");

        // Verify strict canonical demotion to `Value::Int`:
        assert_eq!(out.bindings["demoted"], Value::Int(i64::MAX));
        assert_eq!(out.bindings["back_min"], Value::Int(i64::MIN));
        assert_eq!(out.bindings["pow_ratio"], Value::Int(16));
        assert!(matches!(out.bindings["promoted"], Value::BigInt(_)));
        assert_eq!(
            arena.format_value(out.bindings["abs_min"]),
            "9223372036854775808"
        );
        assert_eq!(out.bindings["matched_huge"], Value::Int(42));
        assert_eq!(
            arena.format_value(out.bindings["fact_50"]),
            "30414093201713378043612608166064768844377641568960512000000000000"
        );
        assert_eq!(
            arena.format_value(out.bindings["preds"]),
            "[true, true, true]"
        );
        assert_eq!(
            arena.format_value(out.bindings["big_sqrt"]),
            "100000000000000000000000000000000000000000000000000/3"
        );
        assert_eq!(
            arena.format_value(out.bindings["big_cbrt"]),
            "[-3/4, -1000000000000000000000000000000, CubeRoot(5)]"
        );
        assert_eq!(
            arena.format_value(out.bindings["huge"]),
            "100000000000000000000000000000000000000000000000000"
        );
    }

    #[test]
    fn stage5_model_a_bigfloat_precision_propagation_and_total_order() {
        let mut arena = DagArena::new();
        let out = eval_module(
            &mut arena,
            "
            // 1. Source literal precision: <= 17 digits -> Float(53); > 17 digits -> BigFloat:
            let lit_f64 = 0.5
            let lit_pi40 = 3.1415926535897932384626433832795028841971
            let p_lits = [PrecisionBits(lit_f64), PrecisionBits(lit_pi40), IsFloat(lit_pi40)]

            // 2. Model A min(p1, p2) propagation across Float(53), BigFloat(p) & Exact:
            let bf200 = BigFloat(\"0.25\", bits: 200)
            let bf100 = BigFloat(\"0.125\", bits: 100)
            let bf24  = BigFloat(\"0.125\", bits: 24)
            let mix_bf_bf   = bf200 + bf100
            let mix_f64_200 = 0.5 + bf200
            let mix_f64_24  = 0.5 + bf24
            let mix_exact   = 1/3 + bf200
            let mix_huge    = 0.5 * BigFloat(\"1e1000\", bits: 200)
            let p_mixed = [
              PrecisionBits(mix_bf_bf),
              PrecisionBits(mix_f64_200),
              PrecisionBits(mix_f64_24),
              PrecisionBits(mix_exact),
              PrecisionBits(mix_huge),
            ]

            // 3. Exact decimal string parsing (`0.1 + 0.2 == 0.3` to 50 digits), Ramanujan constant & Newton Sqrt(2):
            let d01 = BigFloat(\"0.1\", digits: 50)
            let d02 = BigFloat(\"0.2\", digits: 50)
            let err_03 = Abs((d01 + d02) - 3/10) < BigFloat(\"1e-49\", digits: 50)
            let ramanujan = EvaluateBigFloat(Exp(Pi * Sqrt(163)), digits: 40)
            let newton_sqrt2 = Nest(z => (z + 2 / z) / 2, BigFloat(1, bits: 256), 10)
            let newton_ok = PrecisionBits(newton_sqrt2) == 256
              && Abs(newton_sqrt2 - EvaluateBigFloat(Sqrt(2), bits: 256)) < BigFloat(\"1e-75\", bits: 256)

            // 4. Strict 0 vs 0.0 on BigFloat & arbitrary-precision Chop:
            sym x
            let bf_zero_mul = BigFloat(0, bits: 200) * x
            let bf_cancel   = BigFloat(\"1.5\", bits: 200) * x - BigFloat(\"1.5\", bits: 200) * x
            let chopped     = Chop(BigFloat(\"1e-60\", bits: 256) * x + 7, BigFloat(\"1e-50\", bits: 256))
            ",
        )
        .expect("Stage 5B Model A BigFloat precision tracking");

        assert!(matches!(out.bindings["lit_f64"], Value::Float(_)));
        assert!(matches!(out.bindings["lit_pi40"], Value::BigFloat(_)));
        // 41 sig digits -> ceil(41 * log2(10)) = 137 bits:
        assert_eq!(
            arena.format_value(out.bindings["p_lits"]),
            "[53, 137, true]"
        );
        assert_eq!(
            arena.format_value(out.bindings["lit_pi40"]),
            "3.1415926535897932384626433832795028841971"
        );

        // `0.5 + bf200` demotes to normal `Float(f64)` at 53 bits, while `0.5 * 1e1000` stays finite `BigFloat(53)`!
        assert_eq!(out.bindings["mix_f64_200"], Value::float(0.75));
        assert!(matches!(out.bindings["mix_f64_24"], Value::BigFloat(_)));
        assert!(matches!(out.bindings["mix_huge"], Value::BigFloat(_)));
        assert_eq!(
            arena.format_value(out.bindings["p_mixed"]),
            "[100, 53, 24, 200, 53]"
        );

        assert_eq!(out.bindings["err_03"], Value::Bool(true));
        let ramanujan_str = arena.format_value(out.bindings["ramanujan"]);
        assert!(
            ramanujan_str.starts_with("2.62537412640768743999999999999250072597")
                || ramanujan_str.starts_with("262537412640768743.999999999999250072597"),
            "unexpected ramanujan format: {ramanujan_str}"
        );
        assert_eq!(out.bindings["newton_ok"], Value::Bool(true));

        // Inexact BigFloat zero preserves symbolic structure and precision, while chop prunes to exact 0:
        assert_eq!(
            arena.format_value(out.bindings["bf_zero_mul"]),
            "0.0*x"
        );
        assert_eq!(out.bindings["bf_zero_mul"], out.bindings["bf_cancel"]);
        assert_eq!(out.bindings["chopped"], Value::Int(7));

        // Verify strict `total_cmp` antisymmetry across equal mathematical values:
        // Exact(1/2) < Float(0.5) < BigFloat(0.5, 24) < BigFloat(0.5, 53) < BigFloat(0.5, 200)
        let exact_half = arena.rational(1, 2).unwrap();
        let f64_half = Value::float(0.5);
        let bf24_half = arena.bf_convert(exact_half, 24).unwrap();
        let bf53_half = arena.bf_convert(exact_half, 53).unwrap();
        let bf200_half = arena.bf_convert(exact_half, 200).unwrap();
        let chain = [exact_half, f64_half, bf24_half, bf53_half, bf200_half];
        for i in 0..chain.len() {
            for j in 0..chain.len() {
                assert_eq!(
                    arena.numeric_cmp(chain[i], chain[j]),
                    Some(std::cmp::Ordering::Equal)
                );
                assert_eq!(arena.total_cmp(chain[i], chain[j]), i.cmp(&j));
                assert_eq!(arena.logical_eq(chain[i], chain[j]), i == j);
            }
        }
    }

    #[test]
    fn stage5_full_elementary_suite_symbolic_f64_and_bigfloat() {
        let mut arena = DagArena::new();
        let out = eval_module(
            &mut arena,
            "
            // 1. Exact trivial identities:
            let exact_ids = [
              Sin(0), Cos(0), Tan(0),
              ArcSin(0), ArcCos(1), ArcTan(0), ArcTan2(0, 5),
              Sinh(0), Cosh(0), Tanh(0),
              ArcSinh(0), ArcCosh(1), ArcTanh(0),
              Agm(0, 5), Agm(7, 7),
            ]

            // 2. Symbolic lifting, rewriting & symmetry (`Agm(b, a) == Agm(a, b)`):
            sym x, y
            let sym_agm_eq = Agm(y, x) == Agm(x, y)
            let tan_rule = [Tan(u) => Sin(u) / Cos(u)]
            let rewritten_tan = Rewrite(Tan(2x) + 1, tan_rule)

            // 3. f64 pipeline & roundtrips:
            let f64_pipe = 0.5 | Tan | ArcTan
            let f64_hyp  = Cosh(0.7)^2 - Sinh(0.7)^2
            let f64_agm  = Agm(1.0, Sqrt(2.0))

            // 4. 200-bit BigFloat inverse & hyperbolic/trig/ArcTan2/Agm identities:
            let t = BigFloat(\"0.37\", bits: 200)
            let u = BigFloat(\"1.42\", bits: 200)
            let tol = BigFloat(\"1e-58\", bits: 200)
            let bf_checks = [
              Abs(Sin(t)^2 + Cos(t)^2 - 1) < tol,
              Abs(Tan(t) - Sin(t) / Cos(t)) < tol,
              Abs(ArcSin(Sin(t)) - t) < tol,
              Abs(ArcCos(Cos(t)) - t) < tol,
              Abs(ArcTan(Tan(t)) - t) < tol,
              Abs(ArcTan2(BigFloat(1, bits: 200), 1) * 4 - EvaluateBigFloat(Pi, bits: 200)) < tol,
              Abs(EvaluateBigFloat(ArcTan2(1, 1) * 4 - Pi, bits: 200)) < tol,
              Abs(Cosh(t)^2 - Sinh(t)^2 - 1) < tol,
              Abs(Tanh(t) - Sinh(t) / Cosh(t)) < tol,
              Abs(ArcSinh(Sinh(-t)) + t) < tol,
              Abs(ArcCosh(Cosh(u)) - u) < tol,
              Abs(ArcTanh(Tanh(t)) - t) < tol,
              Abs(EvaluateBigFloat(Agm(1, Sqrt(2)) - Agm((1 + Sqrt(2)) / 2, Sqrt(Sqrt(2))), bits: 200)) < tol,
            ]
            ",
        )
        .expect("Stage 5B full elementary function suite");

        assert_eq!(
            arena.format_value(out.bindings["exact_ids"]),
            "[0, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 7]"
        );
        assert_eq!(out.bindings["sym_agm_eq"], Value::Bool(true));
        assert_eq!(
            arena.format_value(out.bindings["rewritten_tan"]),
            "1 + Sin(2*x)/Cos(2*x)"
        );

        let Value::Float(fp) = out.bindings["f64_pipe"] else {
            panic!("expected Float");
        };
        assert!((fp.get() - 0.5).abs() < 1e-15);
        let Value::Float(fh) = out.bindings["f64_hyp"] else {
            panic!("expected Float");
        };
        assert!((fh.get() - 1.0).abs() < 1e-14);
        let Value::Float(fa) = out.bindings["f64_agm"] else {
            panic!("expected Float");
        };
        assert!((fa.get() - 1.1981402347355923).abs() < 1e-15);

        assert_eq!(
            arena.format_value(out.bindings["bf_checks"]),
            "[true, true, true, true, true, true, true, true, true, true, true, true, true]"
        );

        // Domain error checks on invalid real arguments:
        for bad in [
            "ArcSin(2.0)",
            "ArcCos(-1.5)",
            "ArcCosh(0.5)",
            "ArcTanh(1.0)",
            "ArcTanh(1)",
            "ArcTan2(0, 0)",
            "ArcTan2(0.0, 0.0)",
            "Agm(-1.0, 2.0)",
            "ArcSin(BigFloat(2, bits: 128))",
            "ArcCosh(BigFloat(\"0.5\", bits: 128))",
            "ArcTanh(BigFloat(1, bits: 128))",
        ] {
            assert!(
                matches!(
                    eval_module(&mut arena, bad).unwrap_err(),
                    RuntimeError::Eval(EvalError::DomainError(_))
                ),
                "expected DomainError for `{bad}`"
            );
        }
    }

    #[test]
    fn stage5_rounding_mod_rem_real_digits_and_from_digits() {
        let mut arena = DagArena::new();
        let out = eval_module(
            &mut arena,
            "
            // 1. Rounding (`Floor`, `Ceiling`, `Truncate`, Nearest-Even `Round`) & Integer domain folding:
            sym k: Integer, r: Real
            let r_exact = [
              Floor(-7/3), Ceiling(-7/3), Truncate(-7/3),
              Round(5/2), Round(7/2), Round(-5/2), Round(-7/2),
            ]
            let r_flt = [
              Floor(-3.7), Ceiling(-3.7), Truncate(-3.7),
              Round(2.5), Round(3.5), Round(-2.5),
            ]
            let big_floor = Floor(BigFloat(\"1e40\", bits: 200) + BigFloat(\"0.9\", bits: 200)) == 10 ^ 40
            let sym_fold = [Floor(2k + 1) == 2k + 1, Ceiling(Floor(r)) == Floor(r), Mod(2k + 1, 1)]

            // 2. `Mod` (floored, sign of y) vs `Remainder` (truncated, sign of x):
            let mod_rem_ints = [Mod(-7, 3), Remainder(-7, 3), Mod(7, -3), Remainder(7, -3)]
            let mod_rem_rats = [Mod(-37/10, 1), Remainder(-37/10, 1), Mod(37/10, 1)]
            let mod_rem_f64  = [Abs(Mod(-3.7, 1.0) - 0.3) < 1e-15, Abs(Remainder(-3.7, 1.0) + 0.7) < 1e-15]

            // 3. `RealDigits` & `FromDigits` roundtrips across exact Int, Rational, Hex, & BigFloat:
            let d_int  = RealDigits(-12345)
            let d_term = RealDigits(2469 / 20)
            let rt_rat = FromDigits(d_term) == 2469 / 20
            let d_hex  = RealDigits(255 / 16, base: 16)
            let rt_hex = FromDigits(d_hex, base: 16) == 255 / 16
            let d_rep  = RealDigits(2 / 3, 4)
            let lead_z = FromDigits([0, 0, 4, 2])

            // 4. First N digits after decimal point (`at: -1`), leading zeros, `.099999` immunity & Ramanujan:
            let bf_tenth_digits = BigFloat(\"0.1\", digits: 20) | RealDigits(_, 10, at: -1)
            let small_pad       = BigFloat(\"0.00012345\", digits: 10) | RealDigits(_, 12, at: -1)
            let pi_10_frac      = (EvaluateBigFloat(Pi, digits: 30) | RealDigits(_, 10, at: -1))[1]
            let ram_15_frac     = (EvaluateBigFloat(Exp(Pi * Sqrt(163)), digits: 70) | RealDigits(_, 15, at: -1))[1]
            ",
        )
        .expect("Stage 5 rounding, Mod/Remainder, RealDigits & FromDigits");

        assert_eq!(
            arena.format_value(out.bindings["r_exact"]),
            "[-3, -2, -2, 2, 4, -2, -4]"
        );
        assert_eq!(
            arena.format_value(out.bindings["r_flt"]),
            "[-4, -3, -3, 2, 4, -2]"
        );
        assert_eq!(out.bindings["big_floor"], Value::Bool(true));
        assert_eq!(
            arena.format_value(out.bindings["sym_fold"]),
            "[true, true, 0]"
        );
        assert_eq!(
            arena.format_value(out.bindings["mod_rem_ints"]),
            "[2, -1, -2, 1]"
        );
        assert_eq!(
            arena.format_value(out.bindings["mod_rem_rats"]),
            "[3/10, -7/10, 7/10]"
        );
        assert_eq!(
            arena.format_value(out.bindings["mod_rem_f64"]),
            "[true, true]"
        );

        assert_eq!(
            arena.format_value(out.bindings["d_int"]),
            "[[1, 2, 3, 4, 5], 5]"
        );
        assert_eq!(
            arena.format_value(out.bindings["d_term"]),
            "[[1, 2, 3, 4, 5], 3]"
        );
        assert_eq!(out.bindings["rt_rat"], Value::Bool(true));
        assert_eq!(arena.format_value(out.bindings["d_hex"]), "[[15, 15], 1]");
        assert_eq!(out.bindings["rt_hex"], Value::Bool(true));
        assert_eq!(
            arena.format_value(out.bindings["d_rep"]),
            "[[6, 6, 6, 6], 0]"
        );
        assert_eq!(out.bindings["lead_z"], Value::Int(42));

        // Verify `.099999` binary representation artifact is cleanly eliminated:
        assert_eq!(
            arena.format_value(out.bindings["bf_tenth_digits"]),
            "[[1, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0]"
        );
        assert_eq!(
            arena.format_value(out.bindings["small_pad"]),
            "[[0, 0, 0, 1, 2, 3, 4, 5, 0, 0, 0, 0], 0]"
        );
        assert_eq!(
            arena.format_value(out.bindings["pi_10_frac"]),
            "[1, 4, 1, 5, 9, 2, 6, 5, 3, 5]"
        );
        // Verify `digits` is backed by unboxed `DenseInt`!
        let Value::List(pi_lid) = out.bindings["pi_10_frac"] else {
            panic!("expected List");
        };
        assert!(matches!(
            arena.list_buffer(pi_lid),
            crate::ListBuffer::DenseInt(_)
        ));
        assert_eq!(
            arena.format_value(out.bindings["ram_15_frac"]),
            "[9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 2, 5, 0]"
        );

        // Verify hard errors on non-terminating rational without `length` and insufficient float precision:
        for bad in [
            "RealDigits(1 / 7)",
            "RealDigits(0.5, 20)",
            "EvaluateBigFloat(Exp(Pi * Sqrt(163)), digits: 50) | RealDigits(_, 40, at: -1)",
            "BigFloat(\"0.00012345\", digits: 10) | RealDigits(_, 14, at: -1)",
            "RealDigits(123, base: 1)",
            "FromDigits([1, 12], base: 10)",
        ] {
            assert!(
                matches!(
                    eval_module(&mut arena, bad).unwrap_err(),
                    RuntimeError::Eval(EvalError::DomainError(_))
                ),
                "expected DomainError for `{bad}`"
            );
        }
        assert!(matches!(
            eval_module(&mut arena, "Mod(5, 0)").unwrap_err(),
            RuntimeError::Eval(EvalError::DivisionByZero)
        ));
        assert!(matches!(
            eval_module(&mut arena, "Remainder(5.0, 0.0)").unwrap_err(),
            RuntimeError::Eval(EvalError::DivisionByZero)
        ));
    }

    #[test]
    fn stage5_unified_string_and_list_sequences_and_same_head_join() {
        let mut arena = DagArena::new();
        let src = r#"
            // 1. Unicode scalar (`char`) indexing, `\u{...}` escapes, and UTF-8 byte roundtrips:
            let greek = "α + β = \u{03C0}"
            let len_greek = Length(greek)
            let g1 = greek[1]
            let g_last = greek[end]
            let g_mid = greek[5..end]
            let g_empty = greek[4..2]
            let g_rev = greek[Range(end, 1, step: -1)]
            let g_gather = greek[[9, 1, 5]]
            let pi_bytes = Bytes("\u{03C0}")
            let pi_from_bytes = FromBytes(pi_bytes)

            // 2. Zero-copy `Arc<str>` substring sharing across `s[a..b]`, `Take`, `Drop`, `Rest`, `Split`, `Trim`:
            let big_ascii = "  0123456789abcdefghijklmnopqrstuvwxyz  "
            let trimmed_ascii = Trim(big_ascii)
            let middle_ascii = trimmed_ascii[11..20]
            let dropped_ascii = Drop(trimmed_ascii, 10) | Take(_, 10)
            let csv = "alpha,beta,gamma"
            let csv_parts = Split(csv, ",")

            // 3. Unified 1D sequence operations across `List` and `Str`:
            let seq_ops = s => [
                First(s),
                Last(s),
                Rest(s),
                Take(s, 3),
                Take(s, -2),
                Drop(s, 2),
                Drop(s, -2),
                Reverse(s),
                Chunk(s, 2),
            ]
            let str_ops = seq_ops("abcde")
            let list_ops = seq_ops([10, 20, 30, 40, 50])
            let mat_rev = Reverse([[1, 2], [3, 4], [5, 6]])

            // Ragged multi-axis indexing & per-row `end` slicing over lists of strings:
            let words = ["alpha", "beta"]
            let w_char = words[2, 3]
            let w_slices = words[1..2, 2..end-1]

            // Symbolic lifting & `Part` / `SetPart` / `UpdatePart` on `Str`:
            sym i
            let sym_idx = "hello"[i]
            let resolved_idx = Substitute(sym_idx, ^i => 2)
            let updated_word = SetPart("hello", 1, "H") | UpdatePart(_, 5, c => "!")
            let updated_words = SetPart(words, [2, 1], "B")

            // Combinators (`Map`, `Filter`, `Fold`, `Scan`, `Zip`, `ZipWith`, `PadLeft`, `PadRight`, `Split`):
            let filtered_str = Filter("a1b2c3", c => c != "2" && c != "b")
            let folded_str = Fold("abc", "[", (acc, c) => Join(acc, c)) | Join(_, "]")
            let scanned_str = Scan("abc", "", (acc, c) => Join(acc, c))
            let zipped = Zip("ab", [1, 2, 3])
            let zipped_w = ZipWith("ab", "12", (a, b) => Join(a, b))
            let padded_s = [PadLeft("891", 5, padding: "0"), PadRight("hi", 4, padding: ".")]
            let padded_l = [PadLeft([8, 9, 1], 5, padding: 0), PadRight([1, 2], 4, padding: 9)]
            let ws_split = Split("  one\ttwo\nthree  ")
            let list_split = Split([1, 0, 2, 3, 0, 4], 0)
            let ch_roundtrip = Characters("αβγ") | Join

            // Hoisted `IsString` & `IsList` guards:
            let classify = [
                x => "string" where IsString(x),
                x => "list"   where IsList(x),
                _ => "other",
            ]
            let classes = [classify("hi"), classify([1, 2]), classify(42)]

            // 4. Same-head `Join` (`Str`, `List`, `Expr`) with strict no-coercion:
            sym f, x, y, a, b, c, d
            let j_str_list = Join(["0", "8", "9"], separator: "-")
            let j_str_var = Join("ab", "cd", "ef")
            let j_list_list = Join([[1, 2], [3, 4]], separator: [0])
            let j_list_var = Join([1, 2], [3, 4], [5])
            let j_expr_var = Join(f(a, b), f(c, d))
            let j_expr_list = Join([x + 1, y + 2])
            let j_empty_s = Join([], separator: "")
            let j_empty_l = Join([], separator: [])

            // 5. Many-Digits C04 & C10 competition pipelines preserving leading zeros:
            let many_digits = (val, k) =>
                RealDigits(val, k + 10, at: -1)
                | First
                | Drop(_, -10)
                | Map(_, ToString)
                | Join
            let c04_10 = EvaluateBigFloat(Exp(Pi * Sqrt(2011)), digits: 90) | many_digits(_, 10)
            let c10_10 = EvaluateBigFloat(CubeRoot(7 + 2^(1/5) - 5 * 8^(1/5)) + 4^(1/5) - 2^(1/5), digits: 50)
                | many_digits(_, 10)
        "#;

        let out = eval_module(&mut arena, src).expect("unified string/sequence module evaluates");

        // 1. Unicode scalar values (`char`):
        assert_eq!(out.bindings["len_greek"], Value::Int(9));
        assert_eq!(out.bindings["g1"], arena.intern_str("α"));
        assert_eq!(out.bindings["g_last"], arena.intern_str("π"));
        assert_eq!(out.bindings["g_mid"], arena.intern_str("β = π"));
        assert_eq!(out.bindings["g_empty"], arena.intern_str(""));
        assert_eq!(out.bindings["g_rev"], arena.intern_str("π = β + α"));
        assert_eq!(out.bindings["g_gather"], arena.intern_str("παβ"));
        assert_eq!(arena.format_value(out.bindings["pi_bytes"]), "[207, 128]");
        assert_eq!(out.bindings["pi_from_bytes"], arena.intern_str("π"));

        // 2. Zero-copy `Arc<str>` backing buffer sharing:
        let Value::Str(big_sid) = out.bindings["big_ascii"] else {
            panic!("expected Str");
        };
        let Value::Str(trim_sid) = out.bindings["trimmed_ascii"] else {
            panic!("expected Str");
        };
        let Value::Str(mid_sid) = out.bindings["middle_ascii"] else {
            panic!("expected Str");
        };
        let Value::Str(drop_sid) = out.bindings["dropped_ascii"] else {
            panic!("expected Str");
        };
        assert_eq!(mid_sid, drop_sid); // Canonical StrId interning!
        assert_eq!(arena.resolve_str(mid_sid), "abcdefghij");
        assert_eq!(
            arena.str_backing_ptr(big_sid),
            arena.str_backing_ptr(trim_sid),
            "trim must share parent Arc<str> buffer"
        );
        assert_eq!(
            arena.str_backing_ptr(big_sid),
            arena.str_backing_ptr(mid_sid),
            "substring slice must share parent Arc<str> buffer"
        );
        let Value::Str(csv_sid) = out.bindings["csv"] else {
            panic!("expected Str");
        };
        let Value::List(csv_parts_lid) = out.bindings["csv_parts"] else {
            panic!("expected List");
        };
        let parts = arena.list_children_values(csv_parts_lid);
        assert_eq!(parts.len(), 3);
        for p in parts {
            let Value::Str(psid) = p else {
                panic!("expected Str part");
            };
            assert_eq!(
                arena.str_backing_ptr(csv_sid),
                arena.str_backing_ptr(psid),
                "split parts must share parent Arc<str> buffer"
            );
        }

        // 3. Unified `List` & `Str` sequence ops:
        assert_eq!(
            arena.format_value(out.bindings["str_ops"]),
            "[\"a\", \"e\", \"bcde\", \"abc\", \"de\", \"cde\", \"abc\", \"edcba\", [\"ab\", \"cd\", \"e\"]]"
        );
        assert_eq!(
            arena.format_value(out.bindings["list_ops"]),
            "[10, 50, [20, 30, 40, 50], [10, 20, 30], [40, 50], [30, 40, 50], [10, 20, 30], [50, 40, 30, 20, 10], [[10, 20], [30, 40], [50]]]"
        );
        assert_eq!(
            arena.format_value(out.bindings["mat_rev"]),
            "[[5, 6], [3, 4], [1, 2]]"
        );
        assert_eq!(out.bindings["w_char"], arena.intern_str("t"));
        assert_eq!(
            arena.format_value(out.bindings["w_slices"]),
            "[\"lph\", \"et\"]"
        );
        assert_eq!(out.bindings["resolved_idx"], arena.intern_str("e"));
        assert_eq!(out.bindings["updated_word"], arena.intern_str("Hell!"));
        assert_eq!(
            arena.format_value(out.bindings["updated_words"]),
            "[\"alpha\", \"Beta\"]"
        );
        assert_eq!(out.bindings["filtered_str"], arena.intern_str("a1c3"));
        assert_eq!(out.bindings["folded_str"], arena.intern_str("[abc]"));
        assert_eq!(
            arena.format_value(out.bindings["scanned_str"]),
            "[\"a\", \"ab\", \"abc\"]"
        );
        assert_eq!(
            arena.format_value(out.bindings["zipped"]),
            "[[\"a\", 1], [\"b\", 2]]"
        );
        assert_eq!(
            arena.format_value(out.bindings["zipped_w"]),
            "[\"a1\", \"b2\"]"
        );
        assert_eq!(
            arena.format_value(out.bindings["padded_s"]),
            "[\"00891\", \"hi..\"]"
        );
        assert_eq!(
            arena.format_value(out.bindings["padded_l"]),
            "[[0, 0, 8, 9, 1], [1, 2, 9, 9]]"
        );
        assert_eq!(
            arena.format_value(out.bindings["ws_split"]),
            "[\"one\", \"two\", \"three\"]"
        );
        assert_eq!(
            arena.format_value(out.bindings["list_split"]),
            "[[1], [2, 3], [4]]"
        );
        assert_eq!(out.bindings["ch_roundtrip"], arena.intern_str("αβγ"));
        assert_eq!(
            arena.format_value(out.bindings["classes"]),
            "[\"string\", \"list\", \"other\"]"
        );

        // 4. Same-head `join` & C04/C10 digit strings:
        assert_eq!(out.bindings["j_str_list"], arena.intern_str("0-8-9"));
        assert_eq!(out.bindings["j_str_var"], arena.intern_str("abcdef"));
        assert_eq!(
            arena.format_value(out.bindings["j_list_list"]),
            "[1, 2, 0, 3, 4]"
        );
        assert_eq!(
            arena.format_value(out.bindings["j_list_var"]),
            "[1, 2, 3, 4, 5]"
        );
        assert_eq!(
            arena.format_value(out.bindings["j_expr_var"]),
            "f(a, b, c, d)"
        );
        assert_eq!(
            arena.format_value(out.bindings["j_expr_list"]),
            "3 + x + y"
        );
        assert_eq!(out.bindings["j_empty_s"], arena.intern_str(""));
        assert_eq!(arena.format_value(out.bindings["j_empty_l"]), "[]");
        assert_eq!(out.bindings["c04_10"], arena.intern_str("0891129268"));
        assert_eq!(out.bindings["c10_10"], arena.intern_str("0000000000"));

        // 5. Strict error checks (no auto-coercion on `Join`, strict bounds on `Take`/`Drop`/`First`/`Rest`, invalid UTF-8/escapes):
        for bad_type in [
            "Join([1, 2, 3])",
            "Join(\"a\", 1)",
            "Join([1], \"a\")",
            "Join(\"a\", \"b\", separator: [1])",
            "{ sym f, g, x; Join(f(x), g(x)) }",
            "\"abc\"[1, 2]",
        ] {
            assert!(
                matches!(
                    eval_module(&mut arena, bad_type).unwrap_err(),
                    RuntimeError::Eval(EvalError::TypeError(_))
                ),
                "expected TypeError for `{bad_type}`"
            );
        }
        for bad_oob in [
            "First(\"\")",
            "Last(\"\")",
            "Rest(\"\")",
            "Rest([])",
            "Take(\"abc\", 4)",
            "Take(\"abc\", -4)",
            "Drop([1, 2], 3)",
            "Drop([1, 2], -3)",
        ] {
            assert!(
                matches!(
                    eval_module(&mut arena, bad_oob).unwrap_err(),
                    RuntimeError::Eval(EvalError::OneBasedIndexOutOfBounds { .. })
                ),
                "expected OneBasedIndexOutOfBounds for `{bad_oob}`"
            );
        }
        for bad_domain in [
            "Join([])",
            "FromBytes([256])",
            "FromBytes([-1])",
            "FromBytes([255, 255])",
            "SetPart(\"abc\", 2, \"xy\")",
            "PadLeft(\"a\", 3, padding: \"00\")",
        ] {
            assert!(
                matches!(
                    eval_module(&mut arena, bad_domain).unwrap_err(),
                    RuntimeError::Eval(EvalError::DomainError(_))
                ),
                "expected DomainError for `{bad_domain}`"
            );
        }
        for bad_lex in ["\"\\u{D800}\"", "\"\\u{}\"", "\"\\u{110000}\"", "\"\\u1234\""] {
            assert!(
                matches!(
                    eval_module(&mut arena, bad_lex).unwrap_err(),
                    RuntimeError::Compile(crate::CompileError::Lex(
                        crate::LexError::InvalidUnicodeEscape { .. }
                    ))
                ),
                "expected InvalidUnicodeEscape for `{bad_lex}`"
            );
        }
    }

    #[test]
    fn input_form_and_full_form_round_trip_and_pretty_printing() {
        let mut arena = DagArena::new();
        let preamble = "sym x, y, z, v, f\n";
        let cases = [
            "1/3 - 2x^2",
            "-x / (y + 1) + 3 * x / y / z",
            "x / (y * z) - 1 / x^3",
            "0.0 * x - 1.0 * y + 2.5",
            "v[2..end - 1]",
            "Piecewise([GreaterEqual(x, 0) => x, true => -x])",
            "BigFloat(\"0.1\", bits: 100)",
            "[[1, 2/3], [Sin(Pi / 7), f(x, alpha: 1, beta: 2)]]",
            "[Sin, Cos, Substitute]",
        ];

        for expr_src in cases {
            let mod_orig = format!("{preamble}let val = {expr_src}\n[val, InputForm(val), FullForm(val)]");
            let out = eval_module(&mut arena, &mod_orig).unwrap_or_else(|e| {
                panic!("failed evaluating `{expr_src}`: {e}");
            });
            let list = out.last_value.unwrap();
            let Value::List(lid) = list else { unreachable!() };
            let items = arena.list_children_values(lid);
            let orig_val = items[0];
            let Value::Str(in_sid) = items[1] else { unreachable!() };
            let Value::Str(full_sid) = items[2] else { unreachable!() };
            let in_str = arena.resolve_str(in_sid).to_string();
            let full_str = arena.resolve_str(full_sid).to_string();

            // Round-trip both `InputForm` and `FullForm` in the exact same symbol scope and check `==` + `PrecisionBits`:
            let check_mod = format!(
                "{preamble}let orig = {expr_src}\nlet fromIn = {in_str}\nlet fromFull = {full_str}\n[orig == fromIn, orig == fromFull]"
            );
            let check_out = eval_module(&mut arena, &check_mod).unwrap_or_else(|e| {
                panic!("round-trip parse/eval failed for `{expr_src}`:\nInputForm: {in_str}\nFullForm: {full_str}\nError: {e}");
            });
            assert_eq!(
                arena.format_value(check_out.last_value.unwrap()),
                "[true, true]",
                "round-trip equality failed for `{expr_src}`:\nInputForm: {in_str}\nFullForm: {full_str}"
            );
            let _ = orig_val;
        }

        // Verify declarative `Rule` `FullForm` & `InputForm` round-trip behavior:
        let rule_out = eval_module(
            &mut arena,
            "\
            sym x
            let r = Sin(2a) + ^x => 2 * Sin(a) * Cos(a) where IsSymbol(a)
            let ff = FullForm(r)
            let inf = InputForm(r)
            [ff, inf]
            ",
        )
        .expect("rule forms");
        let Value::List(rlid) = rule_out.last_value.unwrap() else { unreachable!() };
        let ritems = arena.list_children_values(rlid);
        let Value::Str(ff_sid) = ritems[0] else { unreachable!() };
        let Value::Str(in_sid) = ritems[1] else { unreachable!() };
        let ff_rule_str = arena.resolve_str(ff_sid).to_string();
        let in_rule_str = arena.resolve_str(in_sid).to_string();
        assert_eq!(
            ff_rule_str,
            "Add(Sin(Multiply(2, a)), ^x) => Multiply(2, Sin(a), Cos(a)) where IsSymbol(a)"
        );
        let rule_rt = eval_module(
            &mut arena,
            &format!(
                "sym x, t\nlet r1 = {ff_rule_str}\nlet r2 = {in_rule_str}\n[Rewrite(x + Sin(2t), r1), Rewrite(x + Sin(2t), r2)]"
            ),
        )
        .expect("re-parsed rules execute identically");
        assert_eq!(
            arena.format_value(rule_rt.last_value.unwrap()),
            "[2*Sin(t)*Cos(t), 2*Sin(t)*Cos(t)]"
        );
    }
}
