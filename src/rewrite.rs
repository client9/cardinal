//! Bounded DAG term rewriter, `subst` unpinned-wildcard safety guard, cycle/blowup diagnostics,
//! subtree-diff tracing, and rule profiler for Cardinal v0.2.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use crate::matcher::CompiledRuleSet;
use crate::{DagArena, EvalError, HeadId, PiecewiseStep, PiecewiseWalk, RuleId, Value};

// ============================================================================
// 1. Strategies, Budgets, Trace Configuration & Diagnostics Types
// ============================================================================

/// Traversal strategy for `DagArena::rewrite` (`SPEC.md` §2.5 & §7).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum RewriteStrategy {
    Once,
    BottomUp,
    TopDown,
    #[default]
    Fixpoint,
}

/// Explicit resource bounds enforced on multi-step rewrites (`SPEC.md` §7, Architecture §7).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RewriteBudget {
    pub max_steps: usize,
    pub max_nodes: u32,
    pub max_depth: u16,
}

impl Default for RewriteBudget {
    fn default() -> Self {
        Self {
            max_steps: 10_000,
            max_nodes: 100_000,
            max_depth: 512,
        }
    }
}

/// Optional rule-name filter for scoped rewrite tracing.
#[derive(Clone, Debug, Default)]
pub enum TraceFilter {
    #[default]
    All,
    OnlyRules(HashSet<String>),
}

impl TraceFilter {
    pub fn only<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::OnlyRules(names.into_iter().map(Into::into).collect())
    }

    #[inline]
    fn matches(&self, rule_name: &str) -> bool {
        match self {
            Self::All => true,
            Self::OnlyRules(set) => set.contains(rule_name),
        }
    }
}

/// Compact trace event capturing a single local subtree rewrite (Architecture §7.2).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TraceEvent {
    pub step: u32,
    pub depth: u16,
    pub rule_id: RuleId,
    pub before: Value,
    pub after: Value,
}

impl TraceEvent {
    /// Renders a human-readable diff line highlighting the rewritten subexpression.
    pub fn format_diff(&self, arena: &DagArena) -> String {
        let indent = "  ".repeat(self.depth as usize);
        let rule_name = arena.rule_name(self.rule_id);
        format!(
            "[step {}] {indent}[{rule_name}] {}  ==>  {}",
            self.step,
            arena.format_value(self.before),
            arena.format_value(self.after)
        )
    }

    /// Renders a structured JSONL trace record for CLI/IDE tooling.
    pub fn format_jsonl(&self, arena: &DagArena) -> String {
        let rule_name = escape_json_str(arena.rule_name(self.rule_id));
        let before_s = escape_json_str(&arena.format_value(self.before));
        let after_s = escape_json_str(&arena.format_value(self.after));
        format!(
            "{{\"step\":{},\"depth\":{},\"rule_id\":{},\"rule\":\"{}\",\"before\":\"{}\",\"after\":\"{}\"}}",
            self.step, self.depth, self.rule_id.0, rule_name, before_s, after_s
        )
    }
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Per-call configuration for `rewrite_fixpoint_with`.
#[derive(Clone, Debug, Default)]
pub struct RewriteConfig {
    pub budget: RewriteBudget,
    pub trace: Option<TraceFilter>,
    pub profile: bool,
}

impl RewriteConfig {
    pub fn with_budget(mut self, budget: RewriteBudget) -> Self {
        self.budget = budget;
        self
    }

    pub fn with_trace(mut self, filter: TraceFilter) -> Self {
        self.trace = Some(filter);
        self
    }

    pub fn with_profile(mut self, enabled: bool) -> Self {
        self.profile = enabled;
        self
    }
}

/// Aggregated per-rule execution metrics for rule profiling (Architecture §7.3).
#[derive(Clone, Debug, Default)]
pub struct RuleProfileStats {
    pub rule_id: RuleId,
    pub rule_name: String,
    pub attempts: u64,
    pub matches: u64,
    pub ac_backtracks: u64,
    pub elapsed_ns: u64,
    pub total_net_size_delta: i64,
}

impl RuleProfileStats {
    pub fn hit_rate(&self) -> f64 {
        if self.attempts == 0 {
            0.0
        } else {
            (self.matches as f64) / (self.attempts as f64)
        }
    }

    pub fn avg_backtracks_per_match(&self) -> f64 {
        if self.matches == 0 {
            self.ac_backtracks as f64
        } else {
            (self.ac_backtracks as f64) / (self.matches as f64)
        }
    }

    pub fn avg_net_size_delta(&self) -> f64 {
        if self.matches == 0 {
            0.0
        } else {
            (self.total_net_size_delta as f64) / (self.matches as f64)
        }
    }
}

/// Complete output returned by `rewrite_fixpoint_with` and `DagArena::rewrite`.
#[derive(Clone, Debug)]
pub struct RewriteReport {
    pub value: Value,
    pub steps: usize,
    pub passes: usize,
    pub trace: Vec<TraceEvent>,
    pub profile: Vec<RuleProfileStats>,
}

impl RewriteReport {
    pub fn format_trace_diffs(&self, arena: &DagArena) -> String {
        self.trace
            .iter()
            .map(|ev| ev.format_diff(arena))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn format_profile_table(&self) -> String {
        let total_ns: u64 = self.profile.iter().map(|s| s.elapsed_ns).sum();
        let mut lines = Vec::with_capacity(self.profile.len() + 2);
        lines.push(format!(
            "{:<20} {:>10} {:>10} {:>12} {:>10} {:>12}",
            "Rule", "Attempts", "Matches", "AC Backtrk", "Time %", "Avg dSize"
        ));
        lines.push("-".repeat(78));
        for s in &self.profile {
            let pct = if total_ns == 0 {
                0.0
            } else {
                100.0 * (s.elapsed_ns as f64) / (total_ns as f64)
            };
            lines.push(format!(
                "{:<20} {:>10} {:>10} {:>12} {:>9.1}% {:>+12.2}",
                s.rule_name,
                s.attempts,
                s.matches,
                s.ac_backtracks,
                pct,
                s.avg_net_size_delta()
            ));
        }
        lines.join("\n")
    }
}

// ============================================================================
// 2. Cycle Steps & Structured `RewriteError`
// ============================================================================

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CycleStep {
    pub from: Value,
    pub rule_id: RuleId,
    pub rule_name: String,
    pub to: Value,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RewriteError {
    Eval(EvalError),
    StepBudgetExceeded {
        max_steps: usize,
        last_value: Value,
    },
    NodeBudgetExceeded {
        max_nodes: u32,
        actual_nodes: u32,
        blamed_rule: Option<String>,
    },
    DepthBudgetExceeded {
        max_depth: u16,
        actual_depth: u16,
        blamed_rule: Option<String>,
    },
    CycleDetected {
        cycle: Vec<CycleStep>,
        formatted: String,
    },
}

impl From<EvalError> for RewriteError {
    fn from(e: EvalError) -> Self {
        Self::Eval(e)
    }
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eval(e) => write!(f, "evaluation error during rewrite: {e}"),
            Self::StepBudgetExceeded { max_steps, .. } => {
                write!(f, "rewrite step budget exceeded ({max_steps} steps)")
            }
            Self::NodeBudgetExceeded {
                max_nodes,
                actual_nodes,
                blamed_rule,
            } => {
                if let Some(rule) = blamed_rule {
                    write!(
                        f,
                        "AST node budget exceeded ({actual_nodes} > {max_nodes}); highest growth rule: `{rule}`"
                    )
                } else {
                    write!(f, "AST node budget exceeded ({actual_nodes} > {max_nodes})")
                }
            }
            Self::DepthBudgetExceeded {
                max_depth,
                actual_depth,
                blamed_rule,
            } => {
                if let Some(rule) = blamed_rule {
                    write!(
                        f,
                        "AST depth budget exceeded ({actual_depth} > {max_depth}); highest growth rule: `{rule}`"
                    )
                } else {
                    write!(f, "AST depth budget exceeded ({actual_depth} > {max_depth})")
                }
            }
            Self::CycleDetected { formatted, .. } => {
                write!(f, "rewrite cycle detected: {formatted}")
            }
        }
    }
}

impl std::error::Error for RewriteError {}

// ============================================================================
// 3. Resolving `Value` (`Value::Rule` or `List<Rule>`) & Traversal Engines
// ============================================================================

fn resolve_ruleset_value(
    arena: &DagArena,
    rules_val: Value,
) -> Result<Option<Arc<CompiledRuleSet>>, RewriteError> {
    match rules_val {
        Value::Rule(rid) => Ok(Some(Arc::new(CompiledRuleSet::from_rule_ids(
            &arena.rules,
            vec![rid],
        )))),
        Value::List(lid) => {
            if let Some(rs) = arena.list_ruleset(lid) {
                Ok(Some(rs))
            } else if arena.list_buffer(lid).is_empty() {
                Ok(None)
            } else {
                Err(RewriteError::Eval(EvalError::NotCallable))
            }
        }
        _ => Err(RewriteError::Eval(EvalError::NotCallable)),
    }
}

struct RewriteSession<'a> {
    rules: &'a CompiledRuleSet,
    budget: RewriteBudget,
    trace_filter: Option<&'a TraceFilter>,
    collect_timing: bool,
    steps: usize,
    trace: Vec<TraceEvent>,
    stats: Vec<RuleProfileStats>,
    cand_scratch: Vec<usize>,
    /// Simultaneous substitution: rules apply only to nodes of the input, never to a rebuilt node,
    /// which may contain (or have collapsed to) an already substituted value.
    input_nodes_only: bool,
}

impl<'a> RewriteSession<'a> {
    fn new(
        rules: &'a CompiledRuleSet,
        budget: RewriteBudget,
        trace_filter: Option<&'a TraceFilter>,
        collect_timing: bool,
    ) -> Self {
        let stats = rules
            .rules
            .iter()
            .map(|r| RuleProfileStats {
                rule_id: r.id,
                rule_name: r.name.clone(),
                ..Default::default()
            })
            .collect();
        Self {
            rules,
            budget,
            trace_filter,
            collect_timing,
            steps: 0,
            trace: Vec::new(),
            stats,
            cand_scratch: Vec::new(),
            input_nodes_only: false,
        }
    }

    fn highest_growth_rule(&self) -> Option<String> {
        self.stats
            .iter()
            .filter(|s| s.total_net_size_delta > 0)
            .max_by_key(|s| s.total_net_size_delta)
            .map(|s| s.rule_name.clone())
    }

    fn check_value_bounds(&self, arena: &DagArena, val: Value) -> Result<(), RewriteError> {
        let nodes = arena.value_size(val);
        if nodes > self.budget.max_nodes {
            return Err(RewriteError::NodeBudgetExceeded {
                max_nodes: self.budget.max_nodes,
                actual_nodes: nodes,
                blamed_rule: self.highest_growth_rule(),
            });
        }
        let depth = arena.value_depth(val);
        if depth > self.budget.max_depth {
            return Err(RewriteError::DepthBudgetExceeded {
                max_depth: self.budget.max_depth,
                actual_depth: depth,
                blamed_rule: self.highest_growth_rule(),
            });
        }
        Ok(())
    }

    /// Attempts a single unary rule application on `val` at `depth`.
    fn apply_once_at(
        &mut self,
        arena: &mut DagArena,
        val: Value,
        depth: u16,
    ) -> Result<Option<(Value, RuleId)>, RewriteError> {
        let mut cands = std::mem::take(&mut self.cand_scratch);
        self.rules.unary_candidate_indices(arena, val, &mut cands);

        let mut fired: Option<(Value, RuleId)> = None;

        for &ridx in &cands {
            let rule = &self.rules.rules[ridx];
            let t0 = self.collect_timing.then(Instant::now);
            let (matched_slots, ac_bt) = rule.try_match_unary(arena, val)?;
            let elapsed = t0.map_or(0, |start| start.elapsed().as_nanos() as u64);

            let stat = &mut self.stats[ridx];
            stat.attempts += 1;
            stat.ac_backtracks += ac_bt;
            stat.elapsed_ns += elapsed;

            if let Some(slots) = matched_slots {
                if self.steps >= self.budget.max_steps {
                    self.cand_scratch = cands;
                    return Err(RewriteError::StepBudgetExceeded {
                        max_steps: self.budget.max_steps,
                        last_value: val,
                    });
                }

                let t_rhs = self.collect_timing.then(Instant::now);
                let after = rule.rhs.eval(arena, &slots)?;
                if let Some(start_rhs) = t_rhs {
                    self.stats[ridx].elapsed_ns += start_rhs.elapsed().as_nanos() as u64;
                }

                self.steps += 1;
                let before_sz = arena.value_size(val) as i64;
                let after_sz = arena.value_size(after) as i64;
                self.stats[ridx].matches += 1;
                self.stats[ridx].total_net_size_delta += after_sz - before_sz;

                if let Some(filter) = self.trace_filter {
                    if filter.matches(&rule.name) {
                        self.trace.push(TraceEvent {
                            step: self.steps as u32,
                            depth,
                            rule_id: rule.id,
                            before: val,
                            after,
                        });
                    }
                }

                self.check_value_bounds(arena, after)?;
                fired = Some((after, rule.id));
                break;
            }
        }

        self.cand_scratch = cands;
        Ok(fired)
    }

    /// Applies a rule to `rebuilt`, the result of processing the children of `curr`.
    fn apply_to_rebuilt(
        &mut self,
        arena: &mut DagArena,
        curr: Value,
        rebuilt: Value,
        depth: u16,
    ) -> Result<Option<(Value, RuleId)>, RewriteError> {
        if self.input_nodes_only && rebuilt != curr {
            return Ok(None);
        }
        self.apply_once_at(arena, rebuilt, depth)
    }

    /// Single iterative post-order (bottom-up) pass over the DAG with per-pass `Value` memoization.
    fn run_bottom_up_pass(
        &mut self,
        arena: &mut DagArena,
        root: Value,
    ) -> Result<(Value, Option<RuleId>), RewriteError> {
        self.check_value_bounds(arena, root)?;

        enum BuFrame {
            Visit(Value, u16),
            Piecewise(Value, PiecewiseWalk, u16),
            PostExpr(Value, crate::ExprId, u16),
            PostList(Value, Vec<Value>, u16),
        }

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut worklist: Vec<BuFrame> = vec![BuFrame::Visit(root, 0)];
        let mut last_rule: Option<RuleId> = None;

        while let Some(frame) = worklist.pop() {
            match frame {
                BuFrame::Visit(curr, depth) => {
                    if memo.contains_key(&curr) {
                        continue;
                    }
                    match curr {
                        Value::Expr(id) if arena.node(id).head == HeadId::PIECEWISE => {
                            let walk = PiecewiseWalk::new(arena.args_of(id));
                            worklist.push(BuFrame::Piecewise(curr, walk, depth));
                        }
                        Value::Expr(id) => {
                            worklist.push(BuFrame::PostExpr(curr, id, depth));
                            let kwargs = arena.kwargs_of(id).to_vec();
                            for (_, kv) in kwargs.into_iter().rev() {
                                if !memo.contains_key(&kv) {
                                    worklist.push(BuFrame::Visit(kv, depth.saturating_add(1)));
                                }
                            }
                            let args = arena.args_of(id).to_vec();
                            for child in args.into_iter().rev() {
                                if !memo.contains_key(&child) {
                                    worklist.push(BuFrame::Visit(child, depth.saturating_add(1)));
                                }
                            }
                        }
                        Value::List(lid) => {
                            let children = arena.list_children_values(lid);
                            worklist.push(BuFrame::PostList(curr, children.clone(), depth));
                            for child in children.into_iter().rev() {
                                if !memo.contains_key(&child) {
                                    worklist.push(BuFrame::Visit(child, depth.saturating_add(1)));
                                }
                            }
                        }
                        atom => {
                            let final_val = if let Some((rewritten, rid)) =
                                self.apply_once_at(arena, atom, depth)?
                            {
                                last_rule = Some(rid);
                                rewritten
                            } else {
                                atom
                            };
                            memo.insert(atom, final_val);
                        }
                    }
                }
                BuFrame::Piecewise(curr, mut walk, depth) => match walk.advance(&memo) {
                    PiecewiseStep::Need(child) => {
                        worklist.push(BuFrame::Piecewise(curr, walk, depth));
                        worklist.push(BuFrame::Visit(child, depth.saturating_add(1)));
                    }
                    PiecewiseStep::Done(kept) => {
                        let rebuilt = if walk.is_unchanged(arena, &kept) {
                            curr
                        } else {
                            let v = arena.piecewise(kept)?;
                            self.check_value_bounds(arena, v)?;
                            v
                        };
                        let final_val = if let Some((rewritten, rid)) =
                            self.apply_to_rebuilt(arena, curr, rebuilt, depth)?
                        {
                            last_rule = Some(rid);
                            rewritten
                        } else {
                            rebuilt
                        };
                        memo.insert(curr, final_val);
                    }
                },
                BuFrame::PostExpr(curr, id, depth) => {
                    if memo.contains_key(&curr) {
                        continue;
                    }
                    let head = arena.node(id).head;
                    let orig_args = arena.args_of(id).to_vec();
                    let orig_kwargs = arena.kwargs_of(id).to_vec();
                    let mut changed = false;

                    let mut new_args = Vec::with_capacity(orig_args.len());
                    for orig_c in orig_args {
                        let mapped_c = *memo.get(&orig_c).unwrap_or(&orig_c);
                        if !arena.logical_eq(mapped_c, orig_c) {
                            changed = true;
                        }
                        new_args.push(mapped_c);
                    }

                    let mut new_kwargs = Vec::with_capacity(orig_kwargs.len());
                    for (k, orig_kv) in orig_kwargs {
                        let mapped_kv = *memo.get(&orig_kv).unwrap_or(&orig_kv);
                        if !arena.logical_eq(mapped_kv, orig_kv) {
                            changed = true;
                        }
                        new_kwargs.push((k, mapped_kv));
                    }

                    let rebuilt = if changed {
                        let v = arena.app_with_kwargs(head, new_args, new_kwargs)?;
                        self.check_value_bounds(arena, v)?;
                        v
                    } else {
                        curr
                    };

                    let final_val = if let Some((rewritten, rid)) =
                        self.apply_to_rebuilt(arena, curr, rebuilt, depth)?
                    {
                        last_rule = Some(rid);
                        rewritten
                    } else {
                        rebuilt
                    };

                    memo.insert(curr, final_val);
                }
                BuFrame::PostList(curr, orig_items, depth) => {
                    if memo.contains_key(&curr) {
                        continue;
                    }
                    let mut changed = false;
                    let mut new_items = Vec::with_capacity(orig_items.len());
                    for orig_c in orig_items {
                        let mapped_c = *memo.get(&orig_c).unwrap_or(&orig_c);
                        if !arena.logical_eq(mapped_c, orig_c) {
                            changed = true;
                        }
                        new_items.push(mapped_c);
                    }

                    let rebuilt = if changed {
                        let v = arena.make_list(new_items);
                        self.check_value_bounds(arena, v)?;
                        v
                    } else {
                        curr
                    };

                    let final_val = if let Some((rewritten, rid)) =
                        self.apply_to_rebuilt(arena, curr, rebuilt, depth)?
                    {
                        last_rule = Some(rid);
                        rewritten
                    } else {
                        rebuilt
                    };

                    memo.insert(curr, final_val);
                }
            }
        }

        let out = memo[&root];
        self.check_value_bounds(arena, out)?;
        Ok((out, last_rule))
    }

    /// Single iterative pre-order (top-down) pass over the DAG with per-pass `Value` memoization.
    fn run_top_down_pass(
        &mut self,
        arena: &mut DagArena,
        root: Value,
    ) -> Result<(Value, Option<RuleId>), RewriteError> {
        self.check_value_bounds(arena, root)?;

        enum Frame {
            Pre(Value, u16),
            /// `(original, value after the top-level rewrite, walk, depth)`
            Piecewise(Value, Value, PiecewiseWalk, u16),
            PostExpr(Value, Value, crate::ExprId),
            PostList(Value, Value, Vec<Value>),
        }

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut stack = vec![Frame::Pre(root, 0)];
        let mut last_rule: Option<RuleId> = None;

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Pre(orig, depth) => {
                    if memo.contains_key(&orig) {
                        continue;
                    }
                    let after_top =
                        if let Some((rewritten, rid)) = self.apply_once_at(arena, orig, depth)? {
                            last_rule = Some(rid);
                            rewritten
                        } else {
                            orig
                        };

                    match after_top {
                        Value::Expr(id) if arena.node(id).head == HeadId::PIECEWISE => {
                            let walk = PiecewiseWalk::new(arena.args_of(id));
                            stack.push(Frame::Piecewise(orig, after_top, walk, depth));
                        }
                        Value::Expr(id) => {
                            stack.push(Frame::PostExpr(orig, after_top, id));
                            let kwargs = arena.kwargs_of(id).to_vec();
                            for (_, kv) in kwargs.into_iter().rev() {
                                if !memo.contains_key(&kv) {
                                    stack.push(Frame::Pre(kv, depth.saturating_add(1)));
                                }
                            }
                            let args = arena.args_of(id).to_vec();
                            for child in args.into_iter().rev() {
                                if !memo.contains_key(&child) {
                                    stack.push(Frame::Pre(child, depth.saturating_add(1)));
                                }
                            }
                        }
                        Value::List(lid) => {
                            let items = arena.list_children_values(lid);
                            stack.push(Frame::PostList(orig, after_top, items.clone()));
                            for child in items.into_iter().rev() {
                                if !memo.contains_key(&child) {
                                    stack.push(Frame::Pre(child, depth.saturating_add(1)));
                                }
                            }
                        }
                        atom => {
                            memo.insert(orig, atom);
                        }
                    }
                }
                Frame::Piecewise(orig, top_val, mut walk, depth) => match walk.advance(&memo) {
                    PiecewiseStep::Need(child) => {
                        stack.push(Frame::Piecewise(orig, top_val, walk, depth));
                        stack.push(Frame::Pre(child, depth.saturating_add(1)));
                    }
                    PiecewiseStep::Done(kept) => {
                        let rebuilt = if walk.is_unchanged(arena, &kept) {
                            top_val
                        } else {
                            let v = arena.piecewise(kept)?;
                            self.check_value_bounds(arena, v)?;
                            v
                        };
                        memo.insert(orig, rebuilt);
                    }
                },
                Frame::PostExpr(orig, top_val, id) => {
                    if memo.contains_key(&orig) {
                        continue;
                    }
                    let head = arena.node(id).head;
                    let args = arena.args_of(id).to_vec();
                    let kwargs = arena.kwargs_of(id).to_vec();
                    let mut changed = false;

                    let mut new_args = Vec::with_capacity(args.len());
                    for c in args {
                        let mc = *memo.get(&c).unwrap_or(&c);
                        if !arena.logical_eq(mc, c) {
                            changed = true;
                        }
                        new_args.push(mc);
                    }

                    let mut new_kwargs = Vec::with_capacity(kwargs.len());
                    for (k, kv) in kwargs {
                        let mkv = *memo.get(&kv).unwrap_or(&kv);
                        if !arena.logical_eq(mkv, kv) {
                            changed = true;
                        }
                        new_kwargs.push((k, mkv));
                    }

                    let rebuilt = if changed {
                        let v = arena.app_with_kwargs(head, new_args, new_kwargs)?;
                        self.check_value_bounds(arena, v)?;
                        v
                    } else {
                        top_val
                    };
                    memo.insert(orig, rebuilt);
                }
                Frame::PostList(orig, top_val, items) => {
                    if memo.contains_key(&orig) {
                        continue;
                    }
                    let mut changed = false;
                    let mut new_items = Vec::with_capacity(items.len());
                    for c in items {
                        let mc = *memo.get(&c).unwrap_or(&c);
                        if !arena.logical_eq(mc, c) {
                            changed = true;
                        }
                        new_items.push(mc);
                    }
                    let rebuilt = if changed {
                        let v = arena.make_list(new_items);
                        self.check_value_bounds(arena, v)?;
                        v
                    } else {
                        top_val
                    };
                    memo.insert(orig, rebuilt);
                }
            }
        }

        let out = memo[&root];
        self.check_value_bounds(arena, out)?;
        Ok((out, last_rule))
    }
}

// ============================================================================
// 4. Public Rewrite & `subst` Entry Points (`SPEC.md` §2.6 & §7)
// ============================================================================

/// Attempts at most one top-level rewrite rule on `val`, where `rules` is a `Value::Rule` or `List<Rule>`.
pub fn rewrite_once(
    arena: &mut DagArena,
    val: Value,
    rules: Value,
) -> Result<Option<(Value, RuleId)>, RewriteError> {
    let Some(rs) = resolve_ruleset_value(arena, rules)? else {
        return Ok(None);
    };
    let mut session = RewriteSession::new(&rs, RewriteBudget::default(), None, false);
    session.apply_once_at(arena, val, 0)
}

/// Performs a single bottom-up (post-order) DAG rewrite pass under `budget`.
pub fn rewrite_bottom_up(
    arena: &mut DagArena,
    val: Value,
    rules: Value,
    budget: RewriteBudget,
) -> Result<Value, RewriteError> {
    let Some(rs) = resolve_ruleset_value(arena, rules)? else {
        return Ok(val);
    };
    let mut session = RewriteSession::new(&rs, budget, None, false);
    let (out, _) = session.run_bottom_up_pass(arena, val)?;
    Ok(out)
}

/// Performs a single top-down (pre-order) DAG rewrite pass under `budget`.
pub fn rewrite_top_down(
    arena: &mut DagArena,
    val: Value,
    rules: Value,
    budget: RewriteBudget,
) -> Result<Value, RewriteError> {
    let Some(rs) = resolve_ruleset_value(arena, rules)? else {
        return Ok(val);
    };
    let mut session = RewriteSession::new(&rs, budget, None, false);
    let (out, _) = session.run_top_down_pass(arena, val)?;
    Ok(out)
}

/// Repeats bottom-up DAG passes until fixpoint under `budget`, detecting cycles and node blowups.
pub fn rewrite_fixpoint(
    arena: &mut DagArena,
    val: Value,
    rules: Value,
    budget: RewriteBudget,
) -> Result<Value, RewriteError> {
    let report = rewrite_fixpoint_with(
        arena,
        val,
        rules,
        &RewriteConfig::default().with_budget(budget),
    )?;
    Ok(report.value)
}

/// Full-featured fixpoint rewriter returning `RewriteReport` with optional `TraceEvent`s and `RuleProfileStats`.
pub fn rewrite_fixpoint_with(
    arena: &mut DagArena,
    initial: Value,
    rules: Value,
    config: &RewriteConfig,
) -> Result<RewriteReport, RewriteError> {
    let Some(rs) = resolve_ruleset_value(arena, rules)? else {
        return Ok(RewriteReport {
            value: initial,
            steps: 0,
            passes: 0,
            trace: Vec::new(),
            profile: Vec::new(),
        });
    };

    let mut session = RewriteSession::new(
        &rs,
        config.budget,
        config.trace.as_ref(),
        config.profile,
    );
    session.check_value_bounds(arena, initial)?;

    let mut visited: HashMap<Value, usize> = HashMap::new();
    visited.insert(initial, 0);
    let mut states: Vec<Value> = vec![initial];
    let mut edge_rules: Vec<RuleId> = Vec::new();

    let mut current = initial;
    let mut passes = 0usize;

    loop {
        let steps_before = session.steps;
        let (next, pass_rule_opt) = session.run_bottom_up_pass(arena, current)?;
        passes += 1;

        if session.steps == steps_before {
            return Ok(RewriteReport {
                value: current,
                steps: session.steps,
                passes,
                trace: session.trace,
                profile: session.stats,
            });
        }

        let last_rid = pass_rule_opt.expect("steps increased so at least one rule fired");

        let found_cycle = visited.get(&next).copied().or_else(|| {
            let next_has_list = matches!(next, Value::List(_))
                || matches!(next, Value::Expr(eid) if arena.node(eid).has_list);
            if next_has_list {
                states
                    .iter()
                    .position(|&prev| arena.logical_eq(prev, next))
            } else {
                None
            }
        });

        if let Some(cycle_start) = found_cycle {
            edge_rules.push(last_rid);
            let mut cycle = Vec::with_capacity(states.len() - cycle_start);
            let mut rendered_parts = Vec::with_capacity(states.len() - cycle_start + 1);

            for idx in cycle_start..states.len() {
                let from_v = states[idx];
                let to_v = if idx + 1 < states.len() {
                    states[idx + 1]
                } else {
                    next
                };
                let rid = edge_rules[idx];
                let rname = arena.rule_name(rid).to_string();
                if idx == cycle_start {
                    rendered_parts.push(arena.format_value(from_v));
                }
                rendered_parts.push(format!("--[{rname}]--> {}", arena.format_value(to_v)));
                cycle.push(CycleStep {
                    from: from_v,
                    rule_id: rid,
                    rule_name: rname,
                    to: to_v,
                });
            }

            return Err(RewriteError::CycleDetected {
                cycle,
                formatted: rendered_parts.join(" "),
            });
        }

        let next_idx = states.len();
        visited.insert(next, next_idx);
        states.push(next);
        edge_rules.push(last_rid);
        current = next;
    }
}

pub(crate) fn rewrite_with_strategy(
    arena: &mut DagArena,
    expr: Value,
    rules: Value,
    strategy: RewriteStrategy,
    budget: RewriteBudget,
) -> Result<(Value, RewriteReport), RewriteError> {
    match strategy {
        RewriteStrategy::Fixpoint => {
            let rep = rewrite_fixpoint_with(
                arena,
                expr,
                rules,
                &RewriteConfig::default().with_budget(budget),
            )?;
            Ok((rep.value, rep))
        }
        RewriteStrategy::Once => {
            let Some(rs) = resolve_ruleset_value(arena, rules)? else {
                return Ok((
                    expr,
                    RewriteReport {
                        value: expr,
                        steps: 0,
                        passes: 0,
                        trace: Vec::new(),
                        profile: Vec::new(),
                    },
                ));
            };
            let mut session = RewriteSession::new(&rs, budget, None, false);
            let out = session
                .apply_once_at(arena, expr, 0)?
                .map_or(expr, |(v, _)| v);
            Ok((
                out,
                RewriteReport {
                    value: out,
                    steps: session.steps,
                    passes: 1,
                    trace: session.trace,
                    profile: session.stats,
                },
            ))
        }
        RewriteStrategy::BottomUp => {
            let Some(rs) = resolve_ruleset_value(arena, rules)? else {
                return Ok((
                    expr,
                    RewriteReport {
                        value: expr,
                        steps: 0,
                        passes: 0,
                        trace: Vec::new(),
                        profile: Vec::new(),
                    },
                ));
            };
            let mut session = RewriteSession::new(&rs, budget, None, false);
            let (out, _) = session.run_bottom_up_pass(arena, expr)?;
            Ok((
                out,
                RewriteReport {
                    value: out,
                    steps: session.steps,
                    passes: 1,
                    trace: session.trace,
                    profile: session.stats,
                },
            ))
        }
        RewriteStrategy::TopDown => {
            let Some(rs) = resolve_ruleset_value(arena, rules)? else {
                return Ok((
                    expr,
                    RewriteReport {
                        value: expr,
                        steps: 0,
                        passes: 0,
                        trace: Vec::new(),
                        profile: Vec::new(),
                    },
                ));
            };
            let mut session = RewriteSession::new(&rs, budget, None, false);
            let (out, _) = session.run_top_down_pass(arena, expr)?;
            Ok((
                out,
                RewriteReport {
                    value: out,
                    steps: session.steps,
                    passes: 1,
                    trace: session.trace,
                    profile: session.stats,
                },
            ))
        }
    }
}

/// Safe substitution `subst(expr, rules)` (`SPEC.md` §2.6, Architecture §5.2):
/// Validates that every rule LHS is a concrete/pinned target (`^x => 2`), rejecting any
/// unpinned wildcard (`x => 2`) with `EvalError::UnpinnedSubstTarget`!
pub fn subst(arena: &mut DagArena, expr: Value, rules: Value) -> Result<Value, RewriteError> {
    let Some(rs) = resolve_ruleset_value(arena, rules)? else {
        return Ok(expr);
    };

    for rule in &rs.rules {
        if !rule.is_concrete_subst {
            return Err(RewriteError::Eval(EvalError::UnpinnedSubstTarget {
                rule_name: rule.name.clone(),
            }));
        }
    }

    // Substitution is a single pass that always terminates, so unlike `rewrite*` it needs no budget.
    let unlimited = RewriteBudget {
        max_steps: usize::MAX,
        max_nodes: u32::MAX,
        max_depth: u16::MAX,
    };
    let mut session = RewriteSession::new(&rs, unlimited, None, false);
    session.input_nodes_only = true;
    let (out, _) = session.run_bottom_up_pass(arena, expr)?;
    Ok(out)
}

// ============================================================================
// 5. Stage 2 v0.2 Acceptance & Regression Test Suite
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::{CmpOp, Guard, Param, Pat, PatternCompileError, Rhs, Rule};
    use crate::Domain;

    /// Builds the exact v0.2 Spec §2.4 recursive multi-clause `diff` function as a `List<Rule>`:
    /// ```text
    /// pub fn diff = [
    ///   (c, v)      => 0                               where is_sym(v) && free_of(c, v),
    ///   (v, v)      => 1                               where is_sym(v),
    ///   (u + w, v)  => diff(u, v) + diff(w, v)         where is_sym(v),
    ///   (u * w, v)  => diff(u, v) * w + u * diff(w, v) where is_sym(v),
    ///   (u^n, v)    => n * u^(n - 1) * diff(u, v)      where is_sym(v) && is_int_lit(n),
    ///   (sin(u), v) => cos(u) * diff(u, v)             where is_sym(v),
    ///   (cos(u), v) => -sin(u) * diff(u, v)            where is_sym(v),
    /// ]
    /// ```
    fn build_recursive_diff_fn(arena: &mut DagArena) -> Value {
        let diff_slot = arena.alloc_fn_slot("diff");
        let call_diff = |e: Rhs, v: Rhs| Rhs::call_fn(diff_slot, vec![e, v]);

        let clauses = vec![
            Rule::pos_tuple("diff_const", vec![Pat::var("c"), Pat::var("v")], Rhs::int(0))
                .where_guard(
                    Guard::is_sym("v").and(Guard::free_of(Rhs::var("c"), Rhs::var("v"))),
                ),
            Rule::pos_tuple("diff_var", vec![Pat::var("v"), Pat::var("v")], Rhs::int(1))
                .where_guard(Guard::is_sym("v")),
            Rule::pos_tuple(
                "diff_add",
                vec![Pat::var("u") + Pat::var("w"), Pat::var("v")],
                call_diff(Rhs::var("u"), Rhs::var("v"))
                    + call_diff(Rhs::var("w"), Rhs::var("v")),
            )
            .where_guard(Guard::is_sym("v")),
            Rule::pos_tuple(
                "diff_mul",
                vec![Pat::var("u") * Pat::var("w"), Pat::var("v")],
                call_diff(Rhs::var("u"), Rhs::var("v")) * Rhs::var("w")
                    + Rhs::var("u") * call_diff(Rhs::var("w"), Rhs::var("v")),
            )
            .where_guard(Guard::is_sym("v")),
            Rule::pos_tuple(
                "diff_pow",
                vec![Pat::pow(Pat::var("u"), Pat::var("n")), Pat::var("v")],
                Rhs::var("n")
                    * Rhs::pow(Rhs::var("u"), Rhs::var("n") - Rhs::int(1))
                    * call_diff(Rhs::var("u"), Rhs::var("v")),
            )
            .where_guard(Guard::is_sym("v").and(Guard::is_int_lit("n"))),
            Rule::pos_tuple(
                "diff_sin",
                vec![Pat::sin(Pat::var("u")), Pat::var("v")],
                Rhs::cos(Rhs::var("u")) * call_diff(Rhs::var("u"), Rhs::var("v")),
            )
            .where_guard(Guard::is_sym("v")),
            Rule::pos_tuple(
                "diff_cos",
                vec![Pat::cos(Pat::var("u")), Pat::var("v")],
                -Rhs::sin(Rhs::var("u")) * call_diff(Rhs::var("u"), Rhs::var("v")),
            )
            .where_guard(Guard::is_sym("v")),
        ];

        let diff_list = arena.compile_ruleset(clauses).unwrap();
        arena.bind_fn_slot(diff_slot, diff_list).unwrap();
        diff_list
    }

    #[test]
    fn stage2_v02_acceptance_recursive_diff_pythagorean_subst_and_cycle() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");

        // 1. `diff` is BOTH a first-class 1-based `List` AND a `ListBuffer::RuleSet`!
        let diff_fn = build_recursive_diff_fn(&mut arena);
        let Value::List(diff_lid) = diff_fn else {
            panic!("expected List<Rule>");
        };
        assert!(matches!(
            arena.list_buffer(diff_lid),
            crate::ListBuffer::RuleSet(..)
        ));
        assert_eq!(arena.list_buffer(diff_lid).len(), 7);
        assert!(matches!(
            arena.index(diff_fn, Value::int(1)).unwrap(),
            Value::Rule(_)
        ));
        let sliced = arena.list_slice_1based(diff_lid, 1, 2).unwrap();
        let Value::List(sliced_lid) = sliced else {
            panic!("expected List<Rule>");
        };
        assert!(matches!(
            arena.list_buffer(sliced_lid),
            crate::ListBuffer::RuleSet(..)
        ));

        // 2. Direct call `diff(sin(3*x)^2, x)` -> `6 * cos(3*x) * sin(3*x)`!
        let three_x = arena.mul(Value::int(3), x).unwrap();
        let sin_3x = arena.sin(three_x).unwrap();
        let cos_3x = arena.cos(three_x).unwrap();
        let sin_3x_sq = arena.pow(sin_3x, Value::int(2)).unwrap();

        let d_res = arena.call_callable(diff_fn, &[sin_3x_sq, x], &[]).unwrap();
        let expected_d = arena
            .mul_many(vec![Value::int(6), cos_3x, sin_3x])
            .unwrap();
        assert_eq!(d_res, expected_d);

        // Direct call hard-error invariants (`MatchError`, `ArityMismatch`, `UnknownKeywordArg`):
        assert!(matches!(
            arena.call_callable(diff_fn, &[sin_3x_sq, Value::int(5)], &[]),
            Err(EvalError::MatchError { .. })
        ));
        assert!(matches!(
            arena.call_callable(diff_fn, &[sin_3x_sq], &[]),
            Err(EvalError::ArityMismatch { .. })
        ));
        let bogus_key = arena.intern_key("bogus");
        assert_eq!(
            arena.call_callable(diff_fn, &[sin_3x_sq, x], &[(bogus_key, Value::int(1))]),
            Err(EvalError::UnknownKeywordArg {
                key: "bogus".into()
            })
        );

        // 3. Simplify with unary `pythagorean` `List<Rule>`:
        // `((diff(sin(3*x)^2, x) / 6) / cos(3*x))^2 + cos(3*x)^2` -> `sin(3*x)^2 + cos(3*x)^2` -> `1`!
        let pythagorean = arena
            .compile_ruleset(vec![Rule::new(
                "pythag",
                Pat::pow(Pat::sin(Pat::var("a")), Pat::int(2))
                    + Pat::pow(Pat::cos(Pat::var("a")), Pat::int(2)),
                Rhs::int(1),
            )])
            .unwrap();

        let div_6 = arena.div(d_res, Value::int(6)).unwrap();
        let ratio = arena.div(div_6, cos_3x).unwrap();
        let ratio_sq = arena.pow(ratio, Value::int(2)).unwrap();
        let cos_3x_sq = arena.pow(cos_3x, Value::int(2)).unwrap();
        let trig_sum = arena.add(ratio_sq, cos_3x_sq).unwrap();
        assert_eq!(
            rewrite_fixpoint(&mut arena, trig_sum, pythagorean, RewriteBudget::default()).unwrap(),
            Value::int(1)
        );

        // 4. `subst` rejects unpinned bare wildcard `[x => 2]` with `UnpinnedSubstTarget`,
        //    while pinned `[^x => 2]` succeeds!
        let bad_subst_rules = arena
            .compile_ruleset(vec![Rule::new("unpinned_x", Pat::var("x"), Rhs::int(2))])
            .unwrap();
        assert_eq!(
            arena.subst(d_res, bad_subst_rules),
            Err(RewriteError::Eval(EvalError::UnpinnedSubstTarget {
                rule_name: "unpinned_x".into()
            }))
        );

        let good_subst_rules = arena
            .compile_ruleset(vec![Rule::new("pinned_x", Pat::pin(x), Rhs::int(2))])
            .unwrap();
        let substituted = arena.subst(d_res, good_subst_rules).unwrap();
        let sin_6 = arena.sin(Value::int(6)).unwrap();
        let cos_6 = arena.cos(Value::int(6)).unwrap();
        let expected_subst = arena.mul_many(vec![Value::int(6), cos_6, sin_6]).unwrap();
        assert_eq!(substituted, expected_subst);

        // 5. Cycle detection on `[a + b => b + a]`:
        let y = arena.sym("y");
        let commute_rules = arena
            .compile_ruleset(vec![Rule::new(
                "commute_add",
                Pat::var("a") + Pat::var("b"),
                Rhs::var("b") + Rhs::var("a"),
            )])
            .unwrap();
        let x_plus_y = arena.add(x, y).unwrap();
        let err = rewrite_fixpoint(
            &mut arena,
            x_plus_y,
            commute_rules,
            RewriteBudget::default(),
        )
        .unwrap_err();
        match err {
            RewriteError::CycleDetected { cycle, formatted } => {
                assert_eq!(cycle.len(), 1);
                assert_eq!(cycle[0].rule_name, "commute_add");
                assert!(formatted.contains("--[commute_add]-->"));
            }
            other => panic!("expected CycleDetected, got {other:?}"),
        }
    }

    #[test]
    fn v02_named_arguments_defaults_and_symbolic_kwargs_matching() {
        let mut arena = DagArena::new();
        let t = arena.sym("t");
        let k_omega = arena.intern_key("omega");
        let k_phase = arena.intern_key("phase");
        let k_amp = arena.intern_key("amp");

        // `fn wave(t, omega: 1.0, phase: 0.0) => cos(omega * t + phase)`
        let wave_rule = arena
            .compile_rule(Rule::tuple(
                "wave",
                vec![
                    Param::pos(Pat::var("t")),
                    Param::opt(k_omega, "omega", Rhs::float(1.0)),
                    Param::opt(k_phase, "phase", Rhs::float(0.0)),
                ],
                Rhs::cos(Rhs::var("omega") * Rhs::var("t") + Rhs::var("phase")),
            ))
            .unwrap();

        // 1. Defaulted call `wave(t)` -> `cos(0.0 + 1.0*t)`
        let w_default = arena.call_callable(wave_rule, &[t], &[]).unwrap();
        let one_t = arena.mul(Value::float(1.0), t).unwrap();
        let zero_plus_one_t = arena.add(Value::float(0.0), one_t).unwrap();
        assert_eq!(w_default, arena.cos(zero_plus_one_t).unwrap());

        // 2. Out-of-order named arguments `wave(t, phase: 2, omega: 3)` -> `cos(2 + 3*t)`
        let w_kw = arena
            .call_callable(
                wave_rule,
                &[t],
                &[(k_phase, Value::int(2)), (k_omega, Value::int(3))],
            )
            .unwrap();
        let three_t = arena.mul(Value::int(3), t).unwrap();
        let two_plus_three_t = arena.add(Value::int(2), three_t).unwrap();
        assert_eq!(w_kw, arena.cos(two_plus_three_t).unwrap());

        // 3. Unknown keyword argument raises `EvalError::UnknownKeywordArg`
        assert_eq!(
            arena.call_callable(wave_rule, &[t], &[(k_amp, Value::float(5.0))]),
            Err(EvalError::UnknownKeywordArg { key: "amp".into() })
        );

        // 4. Symbolic `ExprNode` kwargs matching & rewriting:
        // `integrate(f, v, principal_value: true) => pv_int(f, v)`
        let integrate = arena.intern_head("integrate");
        let pv_int = arena.intern_head("pv_int");
        let k_pv = arena.intern_key("principal_value");
        let k_method = arena.intern_key("method");
        let sym_method = arena.intern_str("cauchy");

        let kw_rule = arena
            .compile_rule(Rule::new(
                "extract_pv",
                Pat::app_with_kwargs(
                    integrate,
                    vec![Pat::var("f"), Pat::var("v")],
                    vec![
                        (k_method, Pat::var("m")),
                        (k_pv, Pat::bool_lit(true)),
                    ],
                ),
                Rhs::app(pv_int, vec![Rhs::var("f"), Rhs::var("v"), Rhs::var("m")]),
            ))
            .unwrap();

        // Construct with reversed kwarg order `(principal_value: true, method: "cauchy")`
        let sin_t = arena.sin(t).unwrap();
        let expr_kw = arena
            .app_with_kwargs(
                integrate,
                vec![sin_t, t],
                vec![(k_pv, Value::Bool(true)), (k_method, sym_method)],
            )
            .unwrap();

        let (rewritten, _) = arena
            .rewrite(
                expr_kw,
                kw_rule,
                RewriteStrategy::TopDown,
                RewriteBudget::default(),
            )
            .unwrap();
        let expected_pv = arena.app(pv_int, vec![sin_t, t, sym_method]).unwrap();
        assert_eq!(rewritten, expected_pv);

        // 5. Zero-argument tuple rule `() => 42`
        let zero_fn = arena
            .compile_rule(Rule::unnamed_tuple(vec![], Rhs::int(42)))
            .unwrap();
        assert_eq!(arena.call_callable(zero_fn, &[], &[]).unwrap(), Value::int(42));
        assert!(matches!(
            arena.call_callable(zero_fn, &[Value::int(1)], &[]),
            Err(EvalError::ArityMismatch { .. })
        ));
    }

    #[test]
    fn v02_where_predicate_hoisting_and_binary_searched_ac_matching() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let p = arena.decl_sym("p", Domain::Positive);

        // 1. Hoisted `is_int_lit(k)` on `u * k => [k, u] where is_int_lit(k)` over a 7-factor product:
        // Without hoisting/prioritization, wildcards backtrack across factors; with hoisting, `k` finds `7` in 0 backtracks!
        let mut factors = vec![Value::int(7)];
        for i in 0..6 {
            factors.push(arena.sym(format!("s{i}")));
        }
        let big_prod = arena.mul_many(factors.clone()).unwrap();
        let rest_prod = arena.mul_many(factors[1..].to_vec()).unwrap();

        let extract_int = arena
            .compile_ruleset(vec![
                Rule::new(
                    "extract_int",
                    Pat::var("u") * Pat::var("k"),
                    Rhs::list(vec![Rhs::var("k"), Rhs::var("u")]),
                )
                .where_guard(Guard::is_int_lit("k")),
            ])
            .unwrap();

        let rep = rewrite_fixpoint_with(
            &mut arena,
            big_prod,
            extract_int,
            &RewriteConfig::default().with_profile(true),
        )
        .unwrap();
        assert_eq!(
            rep.value,
            arena.make_list(vec![Value::int(7), rest_prod])
        );
        assert_eq!(rep.profile[0].ac_backtracks, 0);

        // 2. Hoisted `is_positive(a)` rule: `(a^2)^(1/2) => a` (note canonicalizer already folds Positive symbols,
        // so test `ln(a * b) => ln(a) + ln(b) where is_positive(a) && is_positive(b)`!)
        let q = arena.decl_sym("q", Domain::Positive);
        let ln_split = arena
            .compile_rule(
                Rule::new(
                    "ln_pos_prod",
                    Pat::ln(Pat::var("a") * Pat::var("b")),
                    Rhs::ln(Rhs::var("a")) + Rhs::ln(Rhs::var("b")),
                )
                .where_guard(Guard::is_positive("a").and(Guard::is_positive("b"))),
            )
            .unwrap();

        // `ln(p * q)` splits because both `p` and `q` have `Domain::Positive`
        let pq = arena.mul(p, q).unwrap();
        let ln_pq = arena.ln(pq).unwrap();
        let ln_p = arena.ln(p).unwrap();
        let ln_q = arena.ln(q).unwrap();
        assert_eq!(
            rewrite_once(&mut arena, ln_pq, ln_split).unwrap().unwrap().0,
            arena.add(ln_p, ln_q).unwrap()
        );
        // `ln(p * x)` does NOT split because `x` is `Domain::Complex`
        let px = arena.mul(p, x).unwrap();
        let ln_px = arena.ln(px).unwrap();
        assert!(rewrite_once(&mut arena, ln_px, ln_split).unwrap().is_none());

        // 3. Binary search on large 40-term `Add` with mixed number, symbols, `2*s`, and `3*s1*s2` bases!
        let mut terms = vec![Value::int(42)];
        let mut syms = Vec::new();
        for i in 0..35 {
            let s = arena.sym(format!("v{i}"));
            syms.push(s);
            terms.push(s);
        }
        let target_sym = syms[23];
        let two_v5 = arena.mul(Value::int(2), syms[5]).unwrap();
        let multi_prod = arena
            .mul_many(vec![Value::int(3), syms[10], syms[11]])
            .unwrap();
        terms.push(two_v5);
        terms.push(multi_prod);
        let huge_sum = arena.add_many(terms).unwrap();

        let drop_pinned = arena
            .compile_rule(Rule::new(
                "drop_v23",
                Pat::pin(target_sym) + Pat::pin(multi_prod) + Pat::rest("rem"),
                Rhs::var("rem"),
            ))
            .unwrap();
        let after_drop = rewrite_once(&mut arena, huge_sum, drop_pinned)
            .unwrap()
            .unwrap()
            .0;
        let Value::Sym(v23_id) = target_sym else {
            unreachable!()
        };
        assert!(!arena.contains_sym(after_drop, v23_id));
    }

    #[test]
    fn stage2_dag_rewrite_differentiate_with_trace_profile_and_list_concat() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let diff = arena.intern_head("diff");

        let d_pat = |expr: Pat| Pat::app(diff, vec![expr, Pat::pin(x)]);
        let d_rhs = |expr: Rhs| Rhs::app(diff, vec![expr, Rhs::pin(x)]);

        // Build in two rule lists and concatenate via `list_concat` to verify programmatic ruleset composition!
        let part1 = arena
            .compile_ruleset(vec![
                Rule::new("diff_const", d_pat(Pat::var("a")), Rhs::int(0))
                    .where_guard(Guard::free_of(Rhs::var("a"), Rhs::pin(x))),
                Rule::new("diff_var", d_pat(Pat::pin(x)), Rhs::int(1)),
                Rule::new(
                    "diff_add",
                    d_pat(Pat::var("u") + Pat::var("w")),
                    d_rhs(Rhs::var("u")) + d_rhs(Rhs::var("w")),
                ),
                Rule::new(
                    "diff_mul",
                    d_pat(Pat::var("u") * Pat::var("w")),
                    Rhs::var("u") * d_rhs(Rhs::var("w")) + Rhs::var("w") * d_rhs(Rhs::var("u")),
                ),
            ])
            .unwrap();

        let part2 = arena
            .compile_ruleset(vec![
                Rule::new(
                    "diff_pow",
                    d_pat(Pat::pow(Pat::var("u"), Pat::var("n"))),
                    Rhs::var("n")
                        * Rhs::pow(Rhs::var("u"), Rhs::var("n") - Rhs::int(1))
                        * d_rhs(Rhs::var("u")),
                )
                .where_guard(Guard::free_of(Rhs::var("n"), Rhs::pin(x))),
                Rule::new(
                    "diff_sin",
                    d_pat(Pat::sin(Pat::var("u"))),
                    Rhs::cos(Rhs::var("u")) * d_rhs(Rhs::var("u")),
                ),
                Rule::new(
                    "diff_cos",
                    d_pat(Pat::cos(Pat::var("u"))),
                    -Rhs::sin(Rhs::var("u")) * d_rhs(Rhs::var("u")),
                ),
            ])
            .unwrap();

        let (Value::List(l1), Value::List(l2)) = (part1, part2) else {
            unreachable!()
        };
        let diff_rules = arena.list_concat(l1, l2);
        let Value::List(dlid) = diff_rules else {
            unreachable!()
        };
        assert!(matches!(
            arena.list_buffer(dlid),
            crate::ListBuffer::RuleSet(..)
        ));

        // Differentiate `sin(x^2) * x^3` -> `2 * x^4 * cos(x^2) + 3 * x^2 * sin(x^2)`
        let x2 = arena.pow(x, Value::int(2)).unwrap();
        let x3 = arena.pow(x, Value::int(3)).unwrap();
        let sin_x2 = arena.sin(x2).unwrap();
        let prod = arena.mul(sin_x2, x3).unwrap();
        let target = arena.app(diff, vec![prod, x]).unwrap();

        let cfg = RewriteConfig::default()
            .with_trace(TraceFilter::All)
            .with_profile(true);
        let report = rewrite_fixpoint_with(&mut arena, target, diff_rules, &cfg).unwrap();

        let x4 = arena.pow(x, Value::int(4)).unwrap();
        let cos_x2 = arena.cos(x2).unwrap();
        let term1 = arena.mul_many(vec![Value::int(2), x4, cos_x2]).unwrap();
        let term2 = arena.mul_many(vec![Value::int(3), x2, sin_x2]).unwrap();
        let expected_d1 = arena.add(term1, term2).unwrap();

        assert_eq!(report.value, expected_d1);
        let diff_log = report.format_trace_diffs(&arena);
        assert!(diff_log.contains("[diff_mul]"));
        assert!(diff_log.contains("[diff_sin]"));
        let jsonl = report.trace[0].format_jsonl(&arena);
        assert!(jsonl.starts_with("{\"step\":1,"));
        assert!(report.format_profile_table().contains("diff_pow"));

        // Second derivative `diff(d1, x)` = `14*x^3*cos(x^2) - 4*x^5*sin(x^2) + 6*x*sin(x^2)`
        let d2_target = arena.app(diff, vec![report.value, x]).unwrap();
        let d2 = rewrite_fixpoint(&mut arena, d2_target, diff_rules, RewriteBudget::default())
            .unwrap();
        let x5 = arena.pow(x, Value::int(5)).unwrap();
        let t_14 = arena.mul_many(vec![Value::int(14), x3, cos_x2]).unwrap();
        let t_neg4 = arena.mul_many(vec![Value::int(-4), x5, sin_x2]).unwrap();
        let t_6 = arena.mul_many(vec![Value::int(6), x, sin_x2]).unwrap();
        let expected_d2 = arena.add_many(vec![t_14, t_neg4, t_6]).unwrap();
        assert_eq!(d2, expected_d2);
    }

    #[test]
    fn multistep_minimal_cycle_ac_rest_backtracking_and_budget_blame() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");
        let z = arena.sym("z");

        // 1. Minimal cycle excludes non-cyclic prefix `start(x) -> sin(x) -> cos(x) -> sin(x)`
        let start_h = arena.intern_head("start");
        let multi_rules = arena
            .compile_ruleset(vec![
                Rule::new(
                    "enter",
                    Pat::app(start_h, vec![Pat::var("u")]),
                    Rhs::sin(Rhs::var("u")),
                ),
                Rule::new("sin_to_cos", Pat::sin(Pat::var("u")), Rhs::cos(Rhs::var("u"))),
                Rule::new("cos_to_sin", Pat::cos(Pat::var("u")), Rhs::sin(Rhs::var("u"))),
            ])
            .unwrap();
        let start_x = arena.app(start_h, vec![x]).unwrap();
        let err = rewrite_fixpoint(&mut arena, start_x, multi_rules, RewriteBudget::default())
            .unwrap_err();
        match err {
            RewriteError::CycleDetected { cycle, formatted } => {
                assert_eq!(cycle.len(), 2);
                assert_eq!(cycle[0].rule_name, "sin_to_cos");
                assert_eq!(cycle[1].rule_name, "cos_to_sin");
                assert!(!formatted.contains("start"));
            }
            other => panic!("expected 2-step CycleDetected, got {other:?}"),
        }

        // 2. Single `Value::Rule` with `..rest` & non-linear AC backtracking:
        // `sin(u)^2 + cos(u)^2 + ..rest => 1 + rest`
        let pythag_rest = arena
            .compile_rule(Rule::new(
                "pythag_rest",
                Pat::pow(Pat::sin(Pat::var("u")), Pat::int(2))
                    + Pat::pow(Pat::cos(Pat::var("u")), Pat::int(2))
                    + Pat::rest("rest"),
                Rhs::int(1) + Rhs::var("rest"),
            ))
            .unwrap();

        let sin_x = arena.sin(x).unwrap();
        let sin_x2 = arena.pow(sin_x, Value::int(2)).unwrap();
        let sin_y = arena.sin(y).unwrap();
        let sin_y2 = arena.pow(sin_y, Value::int(2)).unwrap();
        let cos_y = arena.cos(y).unwrap();
        let cos_y2 = arena.pow(cos_y, Value::int(2)).unwrap();
        let four_sum = arena.add_many(vec![sin_x2, sin_y2, cos_y2, z]).unwrap();
        let rep = rewrite_fixpoint_with(
            &mut arena,
            four_sum,
            pythag_rest,
            &RewriteConfig::default().with_profile(true),
        )
        .unwrap();
        let expected = arena.add_many(vec![Value::int(1), sin_x2, z]).unwrap();
        assert_eq!(rep.value, expected);
        assert!(rep.profile[0].ac_backtracks >= 1);

        // 3. Cross-branch AC backtracking + 1-based list slice `[first, ..mid, last]`
        let f = arena.intern_head("f");
        let cross_rule = arena
            .compile_rule(Rule::new(
                "cross",
                Pat::app(f, vec![Pat::var("a") + Pat::var("b"), Pat::sin(Pat::var("b"))]),
                Rhs::var("a"),
            ))
            .unwrap();
        let x_plus_y = arena.add(x, y).unwrap();
        let call = arena.app(f, vec![x_plus_y, sin_x]).unwrap();
        assert_eq!(
            rewrite_fixpoint(&mut arena, call, cross_rule, RewriteBudget::default()).unwrap(),
            y
        );

        let swap_ends = arena
            .compile_rule(Rule::new(
                "swap_ends",
                Pat::list(vec![Pat::var("first"), Pat::rest("mid"), Pat::var("last")]),
                Rhs::list(vec![Rhs::var("last"), Rhs::var("mid"), Rhs::var("first")]),
            ))
            .unwrap();
        let xs = arena.make_list(vec![
            Value::int(1),
            Value::int(2),
            Value::int(3),
            Value::int(4),
        ]);
        let mid_expected = arena.make_list(vec![Value::int(2), Value::int(3)]);
        let swapped = arena.call_callable(swap_ends, &[xs], &[]).unwrap();
        let expected_swapped = arena.make_list(vec![Value::int(4), mid_expected, Value::int(1)]);
        assert!(arena.structural_eq(swapped, expected_swapped));

        // 4. Node budget blowup protection blames highest-growth rule
        let dup = arena.intern_head("dup");
        let blowup_rule = arena
            .compile_rule(
                Rule::new(
                    "exponential_expand",
                    Pat::app(dup, vec![Pat::var("u"), Pat::var("n")]),
                    Rhs::app(
                        dup,
                        vec![
                            Rhs::var("u") * (Rhs::var("u") + Rhs::lit(y)),
                            Rhs::var("n") - Rhs::int(1),
                        ],
                    ),
                )
                .where_guard(Guard::cmp(CmpOp::Gt, Rhs::var("n"), Rhs::int(0))),
            )
            .unwrap();
        let seed = arena.app(dup, vec![x, Value::int(25)]).unwrap();
        let err_blowup = rewrite_fixpoint(
            &mut arena,
            seed,
            blowup_rule,
            RewriteBudget {
                max_steps: 1_000,
                max_nodes: 60,
                max_depth: 512,
            },
        )
        .unwrap_err();
        match err_blowup {
            RewriteError::NodeBudgetExceeded { blamed_rule, .. } => {
                assert_eq!(blamed_rule.as_deref(), Some("exponential_expand"));
            }
            other => panic!("expected NodeBudgetExceeded, got {other:?}"),
        }
    }

    #[test]
    fn static_pattern_compiler_rejects_invalid_v02_rules() {
        let mut arena = DagArena::new();
        let f = arena.intern_head("f");
        let ka = arena.intern_key("a");

        assert_eq!(
            arena.compile_rule(Rule::new(
                "bad_rest",
                Pat::app(f, vec![Pat::rest("r")]),
                Rhs::int(0),
            )),
            Err(PatternCompileError::RestOutsideAcOrList {
                rule_name: "bad_rest".into()
            })
        );

        assert_eq!(
            arena.compile_rule(Rule::new(
                "two_rests",
                Pat::add(vec![Pat::rest("a"), Pat::rest("b")]),
                Rhs::int(0),
            )),
            Err(PatternCompileError::MultipleRestInNode {
                rule_name: "two_rests".into()
            })
        );

        assert_eq!(
            arena.compile_rule(Rule::new("typo_rhs", Pat::var("x"), Rhs::var("y"))),
            Err(PatternCompileError::UnboundRhsVar {
                rule_name: "typo_rhs".into(),
                var: "y".into(),
            })
        );

        assert_eq!(
            arena.compile_rule(Rule::tuple(
                "pos_after_opt",
                vec![
                    Param::opt(ka, "a", Rhs::int(1)),
                    Param::pos(Pat::var("b")),
                ],
                Rhs::var("b"),
            )),
            Err(PatternCompileError::PositionalParamAfterDefault {
                rule_name: "pos_after_opt".into()
            })
        );

        assert_eq!(
            arena.compile_rule(Rule::tuple(
                "dup_kw",
                vec![
                    Param::opt(ka, "a", Rhs::int(1)),
                    Param::opt(ka, "b", Rhs::int(2)),
                ],
                Rhs::var("a"),
            )),
            Err(PatternCompileError::DuplicateKeywordPat {
                rule_name: "dup_kw".into(),
                key: "a".into(),
            })
        );
    }
}
