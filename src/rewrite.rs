//! Bounded DAG term rewriter, cycle/blowup diagnostics, diff tracing, and rule profiler.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Instant;

use crate::matcher::RuleSet;
use crate::pattern::RuleId;
use crate::{DagArena, EvalError, Value};

// ============================================================================
// 1. Budgets, Trace Configuration & Diagnostics Types
// ============================================================================

/// Explicit resource bounds enforced on multi-step rewrites (`SPEC.md` §6.2, Architecture §7.1).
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

/// Compact 24-byte-class trace event capturing a single local subtree rewrite (Architecture §7.2).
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
    pub fn format_diff(&self, arena: &DagArena, rules: &RuleSet) -> String {
        let indent = "  ".repeat(self.depth as usize);
        let rule_name = rules.rule_name(self.rule_id);
        format!(
            "[step {}] {indent}[{rule_name}] {}  ==>  {}",
            self.step,
            arena.format_value(self.before),
            arena.format_value(self.after)
        )
    }

    /// Renders a structured JSONL trace record for CLI/IDE tooling.
    pub fn format_jsonl(&self, arena: &DagArena, rules: &RuleSet) -> String {
        let rule_name = escape_json_str(rules.rule_name(self.rule_id));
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

/// Aggregated per-rule execution metrics for `sym profile` (Architecture §7.3).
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

/// Complete output returned by `rewrite_fixpoint_with`.
#[derive(Clone, Debug)]
pub struct RewriteReport {
    pub value: Value,
    pub steps: usize,
    pub passes: usize,
    pub trace: Vec<TraceEvent>,
    pub profile: Vec<RuleProfileStats>,
}

impl RewriteReport {
    pub fn format_trace_diffs(&self, arena: &DagArena, rules: &RuleSet) -> String {
        self.trace
            .iter()
            .map(|ev| ev.format_diff(arena, rules))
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
                    write!(
                        f,
                        "AST depth budget exceeded ({actual_depth} > {max_depth})"
                    )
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
// 3. Internal Execution State & Core Traversal Engines
// ============================================================================

struct RewriteSession<'a> {
    rules: &'a RuleSet,
    budget: RewriteBudget,
    trace_filter: Option<&'a TraceFilter>,
    collect_timing: bool,
    steps: usize,
    trace: Vec<TraceEvent>,
    stats: Vec<RuleProfileStats>,
    cand_scratch: Vec<usize>,
}

impl<'a> RewriteSession<'a> {
    fn new(
        rules: &'a RuleSet,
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

    /// Attempts a single top-level rule application on `val` at `depth`.
    fn apply_once_at(
        &mut self,
        arena: &mut DagArena,
        val: Value,
        depth: u16,
    ) -> Result<Option<(Value, RuleId)>, RewriteError> {
        let mut cands = std::mem::take(&mut self.cand_scratch);
        self.rules.candidate_indices(arena, val, &mut cands);

        let mut fired: Option<(Value, RuleId)> = None;

        for &ridx in &cands {
            let rule = &self.rules.rules[ridx];
            let t0 = self.collect_timing.then(Instant::now);
            let (matched_slots, ac_bt) = rule.try_match(arena, val)?;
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

    /// Single iterative post-order (bottom-up) pass over the DAG with per-pass `Value` memoization.
    fn run_bottom_up_pass(
        &mut self,
        arena: &mut DagArena,
        root: Value,
    ) -> Result<(Value, Option<RuleId>), RewriteError> {
        self.check_value_bounds(arena, root)?;

        let mut memo: HashMap<Value, Value> = HashMap::new();
        let mut worklist: Vec<(Value, u16, bool)> = vec![(root, 0, false)];
        let mut last_rule: Option<RuleId> = None;

        while let Some((curr, depth, expanded)) = worklist.pop() {
            if memo.contains_key(&curr) {
                continue;
            }

            match curr {
                Value::Expr(id) if !expanded => {
                    worklist.push((curr, depth, true));
                    let args = arena.args_of(id).to_vec();
                    for child in args.into_iter().rev() {
                        if !memo.contains_key(&child) {
                            worklist.push((child, depth.saturating_add(1), false));
                        }
                    }
                }
                Value::List(lid) if !expanded => {
                    worklist.push((curr, depth, true));
                    let children = arena.list_buffer(lid).to_values();
                    for child in children.into_iter().rev() {
                        if !memo.contains_key(&child) {
                            worklist.push((child, depth.saturating_add(1), false));
                        }
                    }
                }
                Value::Expr(id) => {
                    let head = arena.node(id).head;
                    let orig_args = arena.args_of(id).to_vec();
                    let mut changed = false;
                    let mut new_args = Vec::with_capacity(orig_args.len());
                    for orig_c in orig_args {
                        let mapped_c = *memo.get(&orig_c).unwrap_or(&orig_c);
                        if mapped_c != orig_c {
                            changed = true;
                        }
                        new_args.push(mapped_c);
                    }

                    let rebuilt = if changed {
                        let v = arena.app(head, new_args)?;
                        self.check_value_bounds(arena, v)?;
                        v
                    } else {
                        curr
                    };

                    let final_val = if let Some((rewritten, rid)) =
                        self.apply_once_at(arena, rebuilt, depth)?
                    {
                        last_rule = Some(rid);
                        rewritten
                    } else {
                        rebuilt
                    };

                    memo.insert(curr, final_val);
                }
                Value::List(lid) => {
                    let orig_items = arena.list_buffer(lid).to_values();
                    let mut changed = false;
                    let mut new_items = Vec::with_capacity(orig_items.len());
                    for orig_c in orig_items {
                        let mapped_c = *memo.get(&orig_c).unwrap_or(&orig_c);
                        if mapped_c != orig_c {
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
                        self.apply_once_at(arena, rebuilt, depth)?
                    {
                        last_rule = Some(rid);
                        rewritten
                    } else {
                        rebuilt
                    };

                    memo.insert(curr, final_val);
                }
                atom => {
                    let final_val =
                        if let Some((rewritten, rid)) = self.apply_once_at(arena, atom, depth)? {
                            last_rule = Some(rid);
                            rewritten
                        } else {
                            atom
                        };
                    memo.insert(atom, final_val);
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

        // Each frame is either PreVisit `(orig, depth)` or PostRebuild `(orig, rewritten_self, depth)`.
        enum Frame {
            Pre(Value, u16),
            Post(Value, Value),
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
                        Value::Expr(id) => {
                            stack.push(Frame::Post(orig, after_top));
                            let args = arena.args_of(id).to_vec();
                            for child in args.into_iter().rev() {
                                if !memo.contains_key(&child) {
                                    stack.push(Frame::Pre(child, depth.saturating_add(1)));
                                }
                            }
                        }
                        Value::List(lid) => {
                            stack.push(Frame::Post(orig, after_top));
                            let items = arena.list_buffer(lid).to_values();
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
                Frame::Post(orig, top_val) => {
                    if memo.contains_key(&orig) {
                        continue;
                    }
                    let rebuilt = match top_val {
                        Value::Expr(id) => {
                            let head = arena.node(id).head;
                            let args = arena.args_of(id).to_vec();
                            let mut changed = false;
                            let mut new_args = Vec::with_capacity(args.len());
                            for c in args {
                                let mc = *memo.get(&c).unwrap_or(&c);
                                if mc != c {
                                    changed = true;
                                }
                                new_args.push(mc);
                            }
                            if changed {
                                let v = arena.app(head, new_args)?;
                                self.check_value_bounds(arena, v)?;
                                v
                            } else {
                                top_val
                            }
                        }
                        Value::List(lid) => {
                            let items = arena.list_buffer(lid).to_values();
                            let mut changed = false;
                            let mut new_items = Vec::with_capacity(items.len());
                            for c in items {
                                let mc = *memo.get(&c).unwrap_or(&c);
                                if mc != c {
                                    changed = true;
                                }
                                new_items.push(mc);
                            }
                            if changed {
                                let v = arena.make_list(new_items);
                                self.check_value_bounds(arena, v)?;
                                v
                            } else {
                                top_val
                            }
                        }
                        other => other,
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
// 4. Public Rewrite Traversal Entry Points (`SPEC.md` §6.2)
// ============================================================================

/// Attempts at most one top-level rewrite rule on `val`. Returns `Ok(Some((after, rule_id)))` if a rule fired.
pub fn rewrite_once(
    arena: &mut DagArena,
    val: Value,
    rules: &RuleSet,
) -> Result<Option<(Value, RuleId)>, RewriteError> {
    let mut session = RewriteSession::new(rules, RewriteBudget::default(), None, false);
    session.apply_once_at(arena, val, 0)
}

/// Performs a single bottom-up (post-order) DAG rewrite pass under `budget`.
pub fn rewrite_bottom_up(
    arena: &mut DagArena,
    val: Value,
    rules: &RuleSet,
    budget: RewriteBudget,
) -> Result<Value, RewriteError> {
    let mut session = RewriteSession::new(rules, budget, None, false);
    let (out, _) = session.run_bottom_up_pass(arena, val)?;
    Ok(out)
}

/// Performs a single top-down (pre-order) DAG rewrite pass under `budget`.
pub fn rewrite_top_down(
    arena: &mut DagArena,
    val: Value,
    rules: &RuleSet,
    budget: RewriteBudget,
) -> Result<Value, RewriteError> {
    let mut session = RewriteSession::new(rules, budget, None, false);
    let (out, _) = session.run_top_down_pass(arena, val)?;
    Ok(out)
}

/// Repeats bottom-up DAG passes until fixpoint under `budget`, detecting cycles and node blowups.
pub fn rewrite_fixpoint(
    arena: &mut DagArena,
    val: Value,
    rules: &RuleSet,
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
    rules: &RuleSet,
    config: &RewriteConfig,
) -> Result<RewriteReport, RewriteError> {
    let mut session = RewriteSession::new(
        rules,
        config.budget,
        config.trace.as_ref(),
        config.profile,
    );
    session.check_value_bounds(arena, initial)?;

    let mut visited: HashMap<Value, usize> = HashMap::new();
    visited.insert(initial, 0);
    // `history[k]` stores state `s_k`; `edge_rules[k]` stores the rule leading `s_k -> s_{k+1}`.
    let mut states: Vec<Value> = vec![initial];
    let mut edge_rules: Vec<RuleId> = Vec::new();

    let mut current = initial;
    let mut passes = 0usize;

    loop {
        let steps_before = session.steps;
        let (next, pass_rule_opt) = session.run_bottom_up_pass(arena, current)?;
        passes += 1;

        if session.steps == steps_before {
            // Zero rules matched anywhere in `current` -> genuine normal form reached!
            return Ok(RewriteReport {
                value: current,
                steps: session.steps,
                passes,
                trace: session.trace,
                profile: session.stats,
            });
        }

        let last_rid = pass_rule_opt.expect("steps increased so at least one rule fired");

        if let Some(&cycle_start) = visited.get(&next) {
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
                let rname = rules.rule_name(rid).to_string();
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


// ============================================================================
// 5. Stage 2 Acceptance & Edge-Case Test Suite
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::{CmpOp, Guard, Pat, PatternCompileError, Rhs, Rule};
    use crate::HeadId;

    fn build_diff_ruleset(arena: &DagArena, diff: HeadId, var: Value) -> RuleSet {
        let d_pat = |expr: Pat| Pat::app(diff, vec![expr, Pat::pin(var)]);
        let d_rhs = |expr: Rhs| Rhs::app(diff, vec![expr, Rhs::pin(var)]);

        let rules = vec![
            // diff(a, ^v) => 0 where !contains(a, ^v)
            Rule::new("diff_const", d_pat(Pat::var("a")), Rhs::int(0))
                .where_guard(Guard::not_contains(Rhs::var("a"), Rhs::pin(var))),
            // diff(^v, ^v) => 1
            Rule::new("diff_var", d_pat(Pat::pin(var)), Rhs::int(1)),
            // diff(u + w, ^v) => diff(u, ^v) + diff(w, ^v)
            Rule::new(
                "diff_add",
                d_pat(Pat::var("u") + Pat::var("w")),
                d_rhs(Rhs::var("u")) + d_rhs(Rhs::var("w")),
            ),
            // diff(u * w, ^v) => u * diff(w, ^v) + w * diff(u, ^v)
            Rule::new(
                "diff_mul",
                d_pat(Pat::var("u") * Pat::var("w")),
                Rhs::var("u") * d_rhs(Rhs::var("w")) + Rhs::var("w") * d_rhs(Rhs::var("u")),
            ),
            // diff(u ^ n, ^v) => n * u^(n - 1) * diff(u, ^v) where !contains(n, ^v)
            Rule::new(
                "diff_pow",
                d_pat(Pat::pow(Pat::var("u"), Pat::var("n"))),
                Rhs::var("n")
                    * Rhs::pow(Rhs::var("u"), Rhs::var("n") - Rhs::int(1))
                    * d_rhs(Rhs::var("u")),
            )
            .where_guard(Guard::not_contains(Rhs::var("n"), Rhs::pin(var))),
            // diff(sin(u), ^v) => cos(u) * diff(u, ^v)
            Rule::new(
                "diff_sin",
                d_pat(Pat::sin(Pat::var("u"))),
                Rhs::cos(Rhs::var("u")) * d_rhs(Rhs::var("u")),
            ),
            // diff(cos(u), ^v) => -sin(u) * diff(u, ^v)
            Rule::new(
                "diff_cos",
                d_pat(Pat::cos(Pat::var("u"))),
                -Rhs::sin(Rhs::var("u")) * d_rhs(Rhs::var("u")),
            ),
        ];

        RuleSet::compile(arena, rules).unwrap()
    }

    #[test]
    fn stage2_acceptance_differentiate_and_simplify_with_trace_and_profile() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let diff = arena.intern_head("diff");

        let diff_rules = build_diff_ruleset(&arena, diff, x);

        // Build `diff(sin(x^2) * x^3, x)`
        let x2 = arena.pow(x, Value::int(2)).unwrap();
        let x3 = arena.pow(x, Value::int(3)).unwrap();
        let sin_x2 = arena.sin(x2).unwrap();
        let prod = arena.mul(sin_x2, x3).unwrap();
        let target = arena.app(diff, vec![prod, x]).unwrap();

        let cfg = RewriteConfig::default()
            .with_trace(TraceFilter::All)
            .with_profile(true);
        let report = rewrite_fixpoint_with(&mut arena, target, &diff_rules, &cfg).unwrap();

        // Expected first derivative: `2 * x^4 * cos(x^2) + 3 * x^2 * sin(x^2)`
        let x4 = arena.pow(x, Value::int(4)).unwrap();
        let cos_x2 = arena.cos(x2).unwrap();
        let term1 = arena.mul_many(vec![Value::int(2), x4, cos_x2]).unwrap();
        let term2 = arena.mul_many(vec![Value::int(3), x2, sin_x2]).unwrap();
        let expected_d1 = arena.add(term1, term2).unwrap();

        assert_eq!(report.value, expected_d1);
        assert!(!report.trace.is_empty());
        let diff_log = report.format_trace_diffs(&arena, &diff_rules);
        assert!(diff_log.contains("[diff_mul]"));
        assert!(diff_log.contains("[diff_sin]"));
        let jsonl = report.trace[0].format_jsonl(&arena, &diff_rules);
        assert!(jsonl.starts_with("{\"step\":1,"));
        let profile_table = report.format_profile_table();
        assert!(profile_table.contains("diff_pow"));

        // Second derivative `diff(d1, x)` exercises associative 3-factor AC matching (`2 * x^4 * cos(x^2)`):
        // d/dx (2*x^4*cos(x^2) + 3*x^2*sin(x^2))
        //   = 8*x^3*cos(x^2) - 4*x^5*sin(x^2) + 6*x*sin(x^2) + 6*x^3*cos(x^2)
        //   = 14*x^3*cos(x^2) - 4*x^5*sin(x^2) + 6*x*sin(x^2)
        let d2_target = arena.app(diff, vec![report.value, x]).unwrap();
        let d2 = rewrite_fixpoint(&mut arena, d2_target, &diff_rules, RewriteBudget::default())
            .unwrap();

        let x5 = arena.pow(x, Value::int(5)).unwrap();
        let t_14 = arena.mul_many(vec![Value::int(14), x3, cos_x2]).unwrap();
        let t_neg4 = arena.mul_many(vec![Value::int(-4), x5, sin_x2]).unwrap();
        let t_6 = arena.mul_many(vec![Value::int(6), x, sin_x2]).unwrap();
        let expected_d2 = arena.add_many(vec![t_14, t_neg4, t_6]).unwrap();
        assert_eq!(d2, expected_d2);
    }

    #[test]
    fn stage2_acceptance_cycle_detection_on_commute_and_multistep_loops() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");

        // 1. Deliberate `a + b => b + a` cycle (canonicalizes back to `x + y` in 1 step!)
        let commute_rules = RuleSet::compile(
            &arena,
            vec![Rule::new(
                "commute_add",
                Pat::var("a") + Pat::var("b"),
                Rhs::var("b") + Rhs::var("a"),
            )],
        )
        .unwrap();

        let x_plus_y = arena.add(x, y).unwrap();
        let err = rewrite_fixpoint(
            &mut arena,
            x_plus_y,
            &commute_rules,
            RewriteBudget::default(),
        )
        .unwrap_err();

        match err {
            RewriteError::CycleDetected { cycle, formatted } => {
                assert_eq!(cycle.len(), 1);
                assert_eq!(cycle[0].rule_name, "commute_add");
                assert_eq!(cycle[0].from, x_plus_y);
                assert_eq!(cycle[0].to, x_plus_y);
                assert!(formatted.contains("--[commute_add]-->"));
            }
            other => panic!("expected CycleDetected, got {other:?}"),
        }

        // 2. Multi-step cycle after a non-cyclic prefix (`start(x) -> sin(x) -> cos(x) -> sin(x)`):
        // Minimal cycle report MUST exclude `start(x)` and contain only the 2-step sin <-> cos loop!
        let start_h = arena.intern_head("start");
        let multi_rules = RuleSet::compile(
            &arena,
            vec![
                Rule::new(
                    "enter",
                    Pat::app(start_h, vec![Pat::var("u")]),
                    Rhs::sin(Rhs::var("u")),
                ),
                Rule::new("sin_to_cos", Pat::sin(Pat::var("u")), Rhs::cos(Rhs::var("u"))),
                Rule::new("cos_to_sin", Pat::cos(Pat::var("u")), Rhs::sin(Rhs::var("u"))),
            ],
        )
        .unwrap();

        let start_x = arena.app(start_h, vec![x]).unwrap();
        let err2 = rewrite_fixpoint(&mut arena, start_x, &multi_rules, RewriteBudget::default())
            .unwrap_err();

        match err2 {
            RewriteError::CycleDetected { cycle, formatted } => {
                assert_eq!(cycle.len(), 2);
                assert_eq!(cycle[0].rule_name, "sin_to_cos");
                assert_eq!(cycle[1].rule_name, "cos_to_sin");
                assert!(!formatted.contains("start"));
            }
            other => panic!("expected 2-step CycleDetected, got {other:?}"),
        }
    }

    #[test]
    fn ac_rest_pythagorean_identity_and_nonlinear_backtracking() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");
        let z = arena.sym("z");

        // sin(u)^2 + cos(u)^2 + ..rest => 1 + rest
        let pythag = RuleSet::compile(
            &arena,
            vec![Rule::new(
                "pythag",
                Pat::pow(Pat::sin(Pat::var("u")), Pat::int(2))
                    + Pat::pow(Pat::cos(Pat::var("u")), Pat::int(2))
                    + Pat::rest("rest"),
                Rhs::int(1) + Rhs::var("rest"),
            )],
        )
        .unwrap();

        let sin_x = arena.sin(x).unwrap();
        let sin_x2 = arena.pow(sin_x, Value::int(2)).unwrap();
        let cos_x = arena.cos(x).unwrap();
        let cos_x2 = arena.pow(cos_x, Value::int(2)).unwrap();
        let sin_y = arena.sin(y).unwrap();
        let sin_y2 = arena.pow(sin_y, Value::int(2)).unwrap();
        let cos_y = arena.cos(y).unwrap();
        let cos_y2 = arena.pow(cos_y, Value::int(2)).unwrap();

        // Exact 2-arg match (`..rest` binds additive identity `0`!): `sin(x)^2 + cos(x)^2 -> 1`
        let exact_pair = arena.add(sin_x2, cos_x2).unwrap();
        assert_eq!(
            rewrite_fixpoint(&mut arena, exact_pair, &pythag, RewriteBudget::default()).unwrap(),
            Value::int(1)
        );

        // Non-linear AC backtracking: `sin(x)^2 + sin(y)^2 + cos(y)^2 + z`
        // `sin(u)^2` tries `sin(x)^2` first, fails to find `cos(x)^2`, backtracks to `sin(y)^2`,
        // matches `cos(y)^2`, and binds `..rest = sin(x)^2 + z` -> `1 + sin(x)^2 + z`!
        let four_sum = arena.add_many(vec![sin_x2, sin_y2, cos_y2, z]).unwrap();
        let cfg = RewriteConfig::default().with_profile(true);
        let rep = rewrite_fixpoint_with(&mut arena, four_sum, &pythag, &cfg).unwrap();
        let expected = arena.add_many(vec![Value::int(1), sin_x2, z]).unwrap();
        assert_eq!(rep.value, expected);
        assert!(rep.profile[0].ac_backtracks >= 1);
    }

    #[test]
    fn cross_branch_ac_backtracking_and_list_slice_matching() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");
        let f = arena.intern_head("f");

        // Cross-argument AC backtracking: `f(a + b, sin(b)) => a` on `f(x + y, sin(x))` -> `y`!
        let cross_rules = RuleSet::compile(
            &arena,
            vec![Rule::new(
                "cross",
                Pat::app(f, vec![Pat::var("a") + Pat::var("b"), Pat::sin(Pat::var("b"))]),
                Rhs::var("a"),
            )],
        )
        .unwrap();

        let x_plus_y = arena.add(x, y).unwrap();
        let sin_x = arena.sin(x).unwrap();
        let call = arena.app(f, vec![x_plus_y, sin_x]).unwrap();
        assert_eq!(
            rewrite_fixpoint(&mut arena, call, &cross_rules, RewriteBudget::default()).unwrap(),
            y
        );

        // Symmetric associative wildcard absorber with guard: `u * k => [k, u] where is_exact_int(k)`
        let sym_abs = RuleSet::compile(
            &arena,
            vec![
                Rule::new(
                    "extract_int_right",
                    Pat::var("u") * Pat::var("k"),
                    Rhs::list(vec![Rhs::var("k"), Rhs::var("u")]),
                )
                .where_guard(Guard::is_exact_int("k")),
            ],
        )
        .unwrap();

        let two_xy = arena.mul_many(vec![Value::int(2), x, y]).unwrap();
        let xy = arena.mul(x, y).unwrap();
        let expected_pair = arena.make_list(vec![Value::int(2), xy]);
        assert_eq!(
            rewrite_once(&mut arena, two_xy, &sym_abs).unwrap().unwrap().0,
            expected_pair
        );

        // 1-based List pattern with prefix + `..mid` + suffix: `[first, ..mid, last] => [last, mid, first]`
        let list_rules = RuleSet::compile(
            &arena,
            vec![Rule::new(
                "swap_ends",
                Pat::list(vec![Pat::var("first"), Pat::rest("mid"), Pat::var("last")]),
                Rhs::list(vec![Rhs::var("last"), Rhs::var("mid"), Rhs::var("first")]),
            )],
        )
        .unwrap();

        let xs = arena.make_list(vec![
            Value::int(1),
            Value::int(2),
            Value::int(3),
            Value::int(4),
        ]);
        let mid_expected = arena.make_list(vec![Value::int(2), Value::int(3)]);
        let swapped_expected = arena.make_list(vec![Value::int(4), mid_expected, Value::int(1)]);
        assert_eq!(
            rewrite_once(&mut arena, xs, &list_rules).unwrap().unwrap().0,
            swapped_expected
        );
    }

    #[test]
    fn node_budget_blowup_protection_blames_growth_rule() {
        let mut arena = DagArena::new();
        let a = arena.sym("a");
        let b = arena.sym("b");
        let dup = arena.intern_head("dup");

        // Deliberate tree-doubling rule `dup(u, n) => dup(u + u*a, n - 1)` when `n > 0`
        let blowup_rules = RuleSet::compile(
            &arena,
            vec![
                Rule::new(
                    "exponential_expand",
                    Pat::app(dup, vec![Pat::var("u"), Pat::var("n")]),
                    Rhs::app(
                        dup,
                        vec![
                            Rhs::var("u") * (Rhs::var("u") + Rhs::lit(b)),
                            Rhs::var("n") - Rhs::int(1),
                        ],
                    ),
                )
                .where_guard(Guard::cmp(CmpOp::Gt, Rhs::var("n"), Rhs::int(0))),
            ],
        )
        .unwrap();

        let seed = arena.app(dup, vec![a, Value::int(25)]).unwrap();
        let tight_budget = RewriteBudget {
            max_steps: 1_000,
            max_nodes: 60,
            max_depth: 512,
        };

        let err = rewrite_fixpoint(&mut arena, seed, &blowup_rules, tight_budget).unwrap_err();
        match err {
            RewriteError::NodeBudgetExceeded {
                max_nodes,
                actual_nodes,
                blamed_rule,
            } => {
                assert_eq!(max_nodes, 60);
                assert!(actual_nodes > 60);
                assert_eq!(blamed_rule.as_deref(), Some("exponential_expand"));
            }
            other => panic!("expected NodeBudgetExceeded, got {other:?}"),
        }
    }

    #[test]
    fn static_pattern_compiler_rejects_invalid_rules() {
        let mut arena = DagArena::new();
        let f = arena.intern_head("f");

        // 1. `..rest` outside AC or List
        assert_eq!(
            RuleSet::compile(
                &arena,
                vec![Rule::new(
                    "bad_rest",
                    Pat::app(f, vec![Pat::rest("r")]),
                    Rhs::int(0),
                )],
            )
            .err(),
            Some(PatternCompileError::RestOutsideAcOrList {
                rule_name: "bad_rest".into()
            })
        );

        // 2. Multiple `..rest` inside a single AC node
        assert_eq!(
            RuleSet::compile(
                &arena,
                vec![Rule::new(
                    "two_rests",
                    Pat::add(vec![Pat::rest("a"), Pat::rest("b")]),
                    Rhs::int(0),
                )],
            )
            .err(),
            Some(PatternCompileError::MultipleRestInNode {
                rule_name: "two_rests".into()
            })
        );

        // 3. Unbound variable in RHS (strict lexical scoping inside rules!)
        assert_eq!(
            RuleSet::compile(
                &arena,
                vec![Rule::new("typo_rhs", Pat::var("x"), Rhs::var("y"))],
            )
            .err(),
            Some(PatternCompileError::UnboundRhsVar {
                rule_name: "typo_rhs".into(),
                var: "y".into(),
            })
        );
    }
}
