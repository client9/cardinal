//! Stage 3 Lexical Scope, `^pin`, `PatternShadowsSymbol`, `end` & `_` Placeholder Resolver (`SPEC.md` §2 & §3).
//!
//! Enforces Cardinal's core static invariants and produces a fully resolved HIR ready for Stage 4 evaluation:
//! 1. **Strict Lexical Scoping:** Every identifier in expressions, `where` guards, `^pin` patterns,
//!    and pattern heads (`sin(...)`, `Eq(...)`, or declared `sym f`) must resolve to an in-scope declaration
//!    or prelude item (`CompileError::UndeclaredIdent` on typos like `Sni(x)`).
//! 2. **Non-Recursive `let` vs. Recursive `fn`:** `let x = e` resolves `e` before binding `x`;
//!    `fn f(...) => ...` / `fn f = ...` binds `f` before resolving its body.
//! 3. **Pinning & Shadowing Diagnostics:** Unpinned pattern variables (`Pat::Var`, `Pat::Rest`) allocate
//!    per-rule register `Slot`s (`0..MAX_SLOTS`) and emit `CompileWarning::PatternShadowsSymbol` when
//!    shadowing a visible `sym` binding; `^ident` resolves strictly against enclosing lexical scopes.
//! 4. **Hygienic Call-Argument `_` Desugaring:** Direct `_` arguments in `f(_, b)`, `f(_, _)`, `f(a, tol: _)`
//!    desugar left-to-right into fresh synthetic `ResolvedRule` closures, while nested `_` (`f(_, g(_))`,
//!    `pairs | map(_, _[1]^2)`) and bare `_` (`_ + 1`, `_[1]`) are rejected at compile time.
//! 5. **Contextual `end` Validation:** `end` resolves inside `target[...]` index expressions and fails with
//!    `CompileError::EndOutsideIndex` anywhere outside `[...]`.

use std::collections::{HashMap, HashSet};

use crate::ast::{
    BinaryOp, Block, CallArg, CompileError, CompileWarning, ElseBranch, Expr, ExprKind, FnDecl,
    FnDef, Ident, Module, PatAst, PatAstKind, RuleLhsAst, Stmt, UnaryOp,
};
use crate::lexer::Span;
use crate::parser::{parse_expr, parse_module};
use crate::pattern::{Slot, MAX_SLOTS};
use crate::stack::{stack_exhausted, with_large_stack};
use crate::{BigFloatVal, BigIntVal, BigRatVal, BuiltinId, Domain, HeadId};

// ============================================================================
// 1. Strongly-Typed Resolved Identifiers & Prelude Registry
// ============================================================================

/// Unique lexical binding identifier allocated per `let`, `sym`, or `fn` declaration.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct LocalId(pub u32);

/// Unique identifier for a resolved `=>` or `fn` rule arm (disambiguating nested curried rules).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ResolvedRuleId(pub u32);

/// Classification of a lexically bound local declaration.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum LocalKind {
    Let,
    Sym(Domain),
    Fn,
}

/// Returns true iff `name` starts with an uppercase letter (Go-style module export rule).
#[inline]
pub fn is_exported_ident(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// Built-in prelude item available in the root lexical scope (`SPEC.md` §2.6, §3.1, §4.3, §4.4 & §6).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum PreludeId {
    Builtin(BuiltinId),
    Pi,
}

impl PreludeId {
    pub fn from_name(name: &str) -> Option<Self> {
        if let Some(bid) = BuiltinId::from_name(name) {
            return Some(Self::Builtin(bid));
        }
        match name {
            "Pi" => Some(Self::Pi),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Builtin(b) => b.name(),
            Self::Pi => "Pi",
        }
    }

    /// Returns the symbolic pattern head representation if this prelude item is a valid pattern head.
    pub fn pattern_head(self) -> Option<ResolvedPatHead> {
        match self {
            Self::Builtin(BuiltinId::SQRT) => Some(ResolvedPatHead::NamedIntrinsic("Sqrt")),
            Self::Builtin(BuiltinId::SUB) => Some(ResolvedPatHead::NamedIntrinsic("Subtract")),
            Self::Builtin(BuiltinId::DIV) => Some(ResolvedPatHead::NamedIntrinsic("Divide")),
            Self::Builtin(BuiltinId::NEG) => Some(ResolvedPatHead::NamedIntrinsic("Negate")),
            Self::Builtin(BuiltinId::RATIONAL) => Some(ResolvedPatHead::NamedIntrinsic("Rational")),
            Self::Builtin(BuiltinId::BF) => Some(ResolvedPatHead::NamedIntrinsic("BigFloat")),
            Self::Builtin(bid) => bid.head_id().map(ResolvedPatHead::Builtin),
            Self::Pi => None,
        }
    }
}

/// Resolved lexical variable reference (`Prelude`, `Local` binding, or `PatSlot` register).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum VarRef {
    Prelude(PreludeId),
    Local {
        id: LocalId,
        name: String,
        kind: LocalKind,
    },
    PatSlot {
        rule_id: ResolvedRuleId,
        slot: Slot,
        name: String,
    },
}

// ============================================================================
// 2. Resolved HIR (Modules, Statements, Blocks, Expressions, Rules & Patterns)
// ============================================================================

/// Result of resolving a module or expression, pairing the resolved HIR with static warnings.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolveOutput<T> {
    pub resolved: T,
    pub warnings: Vec<CompileWarning>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedModule {
    pub stmts: Vec<ResolvedStmt>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedSymDecl {
    pub id: LocalId,
    pub name: String,
    pub domain: Domain,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedStmt {
    Let {
        id: LocalId,
        name: String,
        value: ResolvedExpr,
        span: Span,
    },
    Sym {
        decls: Vec<ResolvedSymDecl>,
        span: Span,
    },
    Fn {
        id: LocalId,
        name: String,
        value: ResolvedExpr,
        span: Span,
    },
    Expr {
        expr: ResolvedExpr,
        has_semi: bool,
        span: Span,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedBlock {
    pub stmts: Vec<ResolvedStmt>,
    pub tail: Box<ResolvedExpr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCallArg {
    pub name: Option<String>,
    pub value: ResolvedExpr,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedExpr {
    pub kind: ResolvedExprKind,
    pub span: Span,
}

impl ResolvedExpr {
    #[inline]
    pub fn new(kind: ResolvedExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedExprKind {
    Int(i64),
    BigInt(BigIntVal),
    Float(f64),
    BigFloat(BigFloatVal),
    Bool(bool),
    Str(String),
    Var(VarRef),
    /// Contextual `end` bound to the active axis length of the innermost enclosing `Index` (`SPEC.md` §4.2).
    End,
    Unary {
        op: UnaryOp,
        expr: Box<ResolvedExpr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<ResolvedExpr>,
        rhs: Box<ResolvedExpr>,
    },
    Call {
        callee: Box<ResolvedExpr>,
        args: Vec<ResolvedCallArg>,
    },
    Index {
        target: Box<ResolvedExpr>,
        args: Vec<ResolvedExpr>,
    },
    Field {
        target: Box<ResolvedExpr>,
        field: String,
    },
    List(Vec<ResolvedExpr>),
    If {
        cond: Box<ResolvedExpr>,
        then_block: ResolvedBlock,
        else_expr: Box<ResolvedExpr>,
    },
    Block(ResolvedBlock),
    Piecewise(Vec<(ResolvedExpr, ResolvedExpr)>),
    Rule(Box<ResolvedRule>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedRule {
    pub id: ResolvedRuleId,
    pub name: String,
    /// True iff generated by `_` call-argument partial-application desugaring (`SPEC.md` §3.2).
    pub is_placeholder_desugared: bool,
    pub lhs: ResolvedRuleLhs,
    pub body: ResolvedExpr,
    pub guard: Option<ResolvedExpr>,
    pub num_slots: usize,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedRuleLhs {
    Unary(ResolvedPat),
    Tuple(Vec<ResolvedParam>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedParam {
    pub pat: ResolvedPat,
    pub kw_name: Option<String>,
    pub default: Option<ResolvedExpr>,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ResolvedPatHead {
    Builtin(HeadId),
    NamedIntrinsic(&'static str),
    UserSym { id: LocalId, name: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPat {
    pub kind: ResolvedPatKind,
    pub span: Span,
}

impl ResolvedPat {
    #[inline]
    pub fn new(kind: ResolvedPatKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedPatKind {
    Any,
    Var {
        slot: Slot,
        name: String,
    },
    Pin {
        target: VarRef,
        name: String,
    },
    Int(i64),
    BigInt(BigIntVal),
    Rational(BigRatVal),
    Float(f64),
    BigFloat(BigFloatVal),
    Bool(bool),
    Str(String),
    Rest(Option<(Slot, String)>),
    End,
    Add(Vec<ResolvedPat>),
    Mul(Vec<ResolvedPat>),
    Pow(Box<ResolvedPat>, Box<ResolvedPat>),
    App {
        head: ResolvedPatHead,
        args: Vec<ResolvedPat>,
        kwargs: Vec<(String, ResolvedPat)>,
    },
    List(Vec<ResolvedPat>),
}

// ============================================================================
// 3. Public Entry Points
// ============================================================================

/// Parses and resolves a Cardinal source module (`Lexer -> Pratt Parser -> Scope/Pin/`_` Resolver`).
pub fn compile_module(source: &str) -> Result<ResolveOutput<ResolvedModule>, CompileError> {
    with_large_stack(|| {
        let ast = parse_module(source)?;
        resolve_module(&ast)
    })
}

/// Parses and resolves a single standalone Cardinal expression.
pub fn compile_expr(source: &str) -> Result<ResolveOutput<ResolvedExpr>, CompileError> {
    with_large_stack(|| {
        let ast = parse_expr(source)?;
        resolve_expr(&ast)
    })
}

/// Resolves a parsed `Module` AST under the standard Cardinal v0.4 prelude.
pub fn resolve_module(module: &Module) -> Result<ResolveOutput<ResolvedModule>, CompileError> {
    let mut resolver = Resolver::new();
    let mut stmts = Vec::with_capacity(module.stmts.len());
    for stmt in &module.stmts {
        stmts.push(resolver.resolve_stmt(stmt)?);
    }
    Ok(ResolveOutput {
        resolved: ResolvedModule {
            stmts,
            span: module.span,
        },
        warnings: resolver.warnings,
    })
}

/// Resolves a standalone parsed `Expr` AST under the standard Cardinal v0.4 prelude.
pub fn resolve_expr(expr: &Expr) -> Result<ResolveOutput<ResolvedExpr>, CompileError> {
    let mut resolver = Resolver::new();
    let resolved = resolver.resolve_expr_inner(expr)?;
    Ok(ResolveOutput {
        resolved,
        warnings: resolver.warnings,
    })
}

// ============================================================================
// 4. Lexical Scope & Pattern/Placeholder Resolver Implementation
// ============================================================================

#[derive(Clone)]
struct ScopeEntry {
    target: VarRef,
    decl_span: Span,
}

#[derive(Default)]
struct ScopeFrame {
    entries: HashMap<String, ScopeEntry>,
}

struct RulePatternCtx {
    rule_id: ResolvedRuleId,
    /// Index of the rule's own scope frame in `Resolver::frames`; enclosing scopes are `frames[..rule_frame_idx]`.
    rule_frame_idx: usize,
    slots: HashMap<String, Slot>,
    warned_shadows: HashSet<String>,
}

impl RulePatternCtx {
    fn alloc_or_reuse_slot(&mut self, name: &str, span: Span) -> Result<Slot, CompileError> {
        if let Some(&s) = self.slots.get(name) {
            return Ok(s);
        }
        let next = self.slots.len();
        if next >= MAX_SLOTS {
            return Err(CompileError::TooManyPatternSlots {
                count: next + 1,
                max: MAX_SLOTS,
                span,
            });
        }
        let slot = next as Slot;
        self.slots.insert(name.to_string(), slot);
        Ok(slot)
    }
}

struct Resolver {
    frames: Vec<ScopeFrame>,
    next_local_id: u32,
    next_rule_id: u32,
    /// Nesting depth of active `target[...]` index argument lists (`> 0` permits `end`).
    in_index_depth: usize,
    warnings: Vec<CompileWarning>,
}

impl Resolver {
    fn new() -> Self {
        Self {
            frames: vec![ScopeFrame::default()],
            next_local_id: 0,
            next_rule_id: 0,
            in_index_depth: 0,
            warnings: Vec::new(),
        }
    }

    #[inline]
    fn alloc_local(&mut self) -> LocalId {
        let id = LocalId(self.next_local_id);
        self.next_local_id += 1;
        id
    }

    #[inline]
    fn alloc_rule_id(&mut self) -> ResolvedRuleId {
        let id = ResolvedRuleId(self.next_rule_id);
        self.next_rule_id += 1;
        id
    }

    fn define_in_current_frame(&mut self, name: String, target: VarRef, decl_span: Span) {
        self.frames
            .last_mut()
            .expect("at least one frame")
            .entries
            .insert(name, ScopeEntry { target, decl_span });
    }

    fn define_in_frame(&mut self, frame_idx: usize, name: String, target: VarRef, decl_span: Span) {
        self.frames[frame_idx]
            .entries
            .insert(name, ScopeEntry { target, decl_span });
    }

    /// Resolves `name` across active lexical frames `frames[..up_to_frame]` (innermost first),
    /// falling back to the standard Cardinal prelude.
    fn lookup_up_to(&self, name: &str, up_to_frame: usize) -> Option<ScopeEntry> {
        for frame in self.frames[..up_to_frame].iter().rev() {
            if let Some(entry) = frame.entries.get(name) {
                return Some(entry.clone());
            }
        }
        PreludeId::from_name(name).map(|pid| ScopeEntry {
            target: VarRef::Prelude(pid),
            decl_span: Span::default(),
        })
    }

    #[inline]
    fn lookup(&self, name: &str) -> Option<ScopeEntry> {
        self.lookup_up_to(name, self.frames.len())
    }

    // ========================================================================
    // Statements & Blocks
    // ========================================================================

    fn resolve_stmt(&mut self, stmt: &Stmt) -> Result<ResolvedStmt, CompileError> {
        match stmt {
            Stmt::Let { name, value, span } => {
                // Non-recursive: resolve RHS BEFORE binding `name` in the current lexical frame!
                let resolved_val = self.resolve_expr_inner(value)?;
                let id = self.alloc_local();
                self.define_in_current_frame(
                    name.name.clone(),
                    VarRef::Local {
                        id,
                        name: name.name.clone(),
                        kind: LocalKind::Let,
                    },
                    name.span,
                );
                Ok(ResolvedStmt::Let {
                    id,
                    name: name.name.clone(),
                    value: resolved_val,
                    span: *span,
                })
            }
            Stmt::Sym { bindings, span } => {
                let mut decls = Vec::with_capacity(bindings.len());
                for b in bindings {
                    let domain = match &b.domain {
                        None => Domain::Complex,
                        Some(dom) => parse_domain(&dom.name, dom.span)?,
                    };
                    let id = self.alloc_local();
                    self.define_in_current_frame(
                        b.name.name.clone(),
                        VarRef::Local {
                            id,
                            name: b.name.name.clone(),
                            kind: LocalKind::Sym(domain),
                        },
                        b.name.span,
                    );
                    decls.push(ResolvedSymDecl {
                        id,
                        name: b.name.name.clone(),
                        domain,
                        span: b.span,
                    });
                }
                Ok(ResolvedStmt::Sym { decls, span: *span })
            }
            Stmt::Fn(FnDecl {
                name,
                def,
                span,
            }) => {
                // Recursive: bind `name` (`LocalKind::Fn`) BEFORE resolving the rule/RHS!
                let id = self.alloc_local();
                self.define_in_current_frame(
                    name.name.clone(),
                    VarRef::Local {
                        id,
                        name: name.name.clone(),
                        kind: LocalKind::Fn,
                    },
                    name.span,
                );

                let resolved_val = match def {
                    FnDef::SingleClause {
                        params,
                        body,
                        guard,
                    } => {
                        let rule = self.resolve_rule(
                            name.name.clone(),
                            &RuleLhsAst::Tuple(params.clone()),
                            body,
                            guard.as_deref(),
                            *span,
                        )?;
                        ResolvedExpr::new(ResolvedExprKind::Rule(Box::new(rule)), *span)
                    }
                    FnDef::Expr(expr) => self.resolve_expr_inner(expr)?,
                };

                Ok(ResolvedStmt::Fn {
                    id,
                    name: name.name.clone(),
                    value: resolved_val,
                    span: *span,
                })
            }
            Stmt::Expr {
                expr,
                has_semi,
                span,
            } => Ok(ResolvedStmt::Expr {
                expr: self.resolve_expr_inner(expr)?,
                has_semi: *has_semi,
                span: *span,
            }),
        }
    }

    fn resolve_block(&mut self, block: &Block) -> Result<ResolvedBlock, CompileError> {
        let Some(tail_ast) = &block.tail else {
            return Err(CompileError::BlockMissingTailExpr { span: block.span });
        };
        self.frames.push(ScopeFrame::default());
        let res = (|| {
            let mut stmts = Vec::with_capacity(block.stmts.len());
            for s in &block.stmts {
                stmts.push(self.resolve_stmt(s)?);
            }
            let tail = self.resolve_expr_inner(tail_ast)?;
            Ok(ResolvedBlock {
                stmts,
                tail: Box::new(tail),
                span: block.span,
            })
        })();
        self.frames.pop();
        res
    }

    // ========================================================================
    // Expressions, `end`, & `_` Placeholder Desugaring
    // ========================================================================

    fn resolve_expr_inner(&mut self, expr: &Expr) -> Result<ResolvedExpr, CompileError> {
        let span = expr.span;
        if stack_exhausted() {
            return Err(CompileError::NestingTooDeep { span });
        }
        match &expr.kind {
            ExprKind::Int(n) => Ok(ResolvedExpr::new(ResolvedExprKind::Int(*n), span)),
            ExprKind::BigInt(bi) => {
                Ok(ResolvedExpr::new(ResolvedExprKind::BigInt(bi.clone()), span))
            }
            ExprKind::Float(v) => Ok(ResolvedExpr::new(ResolvedExprKind::Float(*v), span)),
            ExprKind::BigFloat(bf) => Ok(ResolvedExpr::new(
                ResolvedExprKind::BigFloat(bf.clone()),
                span,
            )),
            ExprKind::Bool(b) => Ok(ResolvedExpr::new(ResolvedExprKind::Bool(*b), span)),
            ExprKind::Str(s) => Ok(ResolvedExpr::new(ResolvedExprKind::Str(s.clone()), span)),
            ExprKind::Ident(name) => {
                let Some(entry) = self.lookup(name) else {
                    return Err(CompileError::UndeclaredIdent {
                        name: name.clone(),
                        span,
                    });
                };
                Ok(ResolvedExpr::new(ResolvedExprKind::Var(entry.target), span))
            }
            ExprKind::End => {
                if self.in_index_depth == 0 {
                    Err(CompileError::EndOutsideIndex { span })
                } else {
                    Ok(ResolvedExpr::new(ResolvedExprKind::End, span))
                }
            }
            ExprKind::Placeholder => Err(CompileError::BarePlaceholder { span }),
            ExprKind::Group(inner) => self.resolve_expr_inner(inner),
            ExprKind::Unary { op, expr: inner } => {
                let r = self.resolve_expr_inner(inner)?;
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::Unary {
                        op: *op,
                        expr: Box::new(r),
                    },
                    span,
                ))
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let rl = self.resolve_expr_inner(lhs)?;
                let rr = self.resolve_expr_inner(rhs)?;
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::Binary {
                        op: *op,
                        lhs: Box::new(rl),
                        rhs: Box::new(rr),
                    },
                    span,
                ))
            }
            ExprKind::Call { callee, args } => self.resolve_call(callee, args, span),
            ExprKind::Index { target, args } => {
                // Resolve `target` outside this `[...]`'s `end` binding so `end[1]` fails cleanly.
                let r_target = self.resolve_expr_inner(target)?;
                self.in_index_depth += 1;
                let args_res: Result<Vec<ResolvedExpr>, CompileError> = (|| {
                    let mut r_args = Vec::with_capacity(args.len());
                    for a in args {
                        r_args.push(self.resolve_expr_inner(a)?);
                    }
                    Ok(r_args)
                })();
                self.in_index_depth -= 1;
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::Index {
                        target: Box::new(r_target),
                        args: args_res?,
                    },
                    span,
                ))
            }
            ExprKind::Field { target, field } => {
                let r_target = self.resolve_expr_inner(target)?;
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::Field {
                        target: Box::new(r_target),
                        field: field.name.clone(),
                    },
                    span,
                ))
            }
            ExprKind::List(items) => {
                let mut r_items = Vec::with_capacity(items.len());
                for item in items {
                    r_items.push(self.resolve_expr_inner(item)?);
                }
                Ok(ResolvedExpr::new(ResolvedExprKind::List(r_items), span))
            }
            ExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let Some(eb) = else_branch else {
                    return Err(CompileError::IfMissingElse { span });
                };
                let r_cond = self.resolve_expr_inner(cond)?;
                let r_then = self.resolve_block(then_block)?;
                let r_else = match eb {
                    ElseBranch::Block(b) => {
                        let rb = self.resolve_block(b)?;
                        let bspan = rb.span;
                        ResolvedExpr::new(ResolvedExprKind::Block(rb), bspan)
                    }
                    ElseBranch::If(elif) => self.resolve_expr_inner(elif)?,
                };
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::If {
                        cond: Box::new(r_cond),
                        then_block: r_then,
                        else_expr: Box::new(r_else),
                    },
                    span,
                ))
            }
            ExprKind::Block(block) => {
                let rb = self.resolve_block(block)?;
                Ok(ResolvedExpr::new(ResolvedExprKind::Block(rb), span))
            }
            ExprKind::Piecewise(arms) => {
                let mut r_arms = Vec::with_capacity(arms.len());
                for (cond, val) in arms {
                    let clean_cond = strip_pins_in_piecewise_guard(cond);
                    let r_cond = self.resolve_expr_inner(&clean_cond)?;
                    let r_val = self.resolve_expr_inner(val)?;
                    r_arms.push((r_cond, r_val));
                }
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::Piecewise(r_arms),
                    span,
                ))
            }
            ExprKind::Rule { lhs, body, guard } => {
                let rule = self.resolve_rule(
                    "<anon>".to_string(),
                    lhs,
                    body,
                    guard.as_deref(),
                    span,
                )?;
                Ok(ResolvedExpr::new(
                    ResolvedExprKind::Rule(Box::new(rule)),
                    span,
                ))
            }
            ExprKind::Pin(ident) => Err(CompileError::PinOutsidePattern {
                name: ident.name.clone(),
                span,
            }),
            ExprKind::Rest(_) => Err(CompileError::RestOutsidePattern { span }),
            ExprKind::TupleParams(_) => Err(CompileError::TupleOutsideRuleLhs { span }),
        }
    }

    fn resolve_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        call_span: Span,
    ) -> Result<ResolvedExpr, CompileError> {
        let mut placeholder_arg_positions = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if matches!(arg.value.kind, ExprKind::Placeholder) {
                placeholder_arg_positions.push((i, arg.value.span));
            }
        }

        if placeholder_arg_positions.is_empty() {
            let r_callee = self.resolve_expr_inner(callee)?;
            let is_index_call = matches!(
                r_callee.kind,
                ResolvedExprKind::Var(VarRef::Prelude(PreludeId::Builtin(BuiltinId::INDEX)))
            );
            let mut r_args = Vec::with_capacity(args.len());
            for (idx, arg) in args.iter().enumerate() {
                if is_index_call && idx >= 1 && arg.name.is_none() {
                    self.in_index_depth += 1;
                    let val_res = self.resolve_expr_inner(&arg.value);
                    self.in_index_depth -= 1;
                    r_args.push(ResolvedCallArg {
                        name: None,
                        value: val_res?,
                        span: arg.span,
                    });
                } else {
                    r_args.push(ResolvedCallArg {
                        name: arg.name.as_ref().map(|id| id.name.clone()),
                        value: self.resolve_expr_inner(&arg.value)?,
                        span: arg.span,
                    });
                }
            }
            return Ok(ResolvedExpr::new(
                ResolvedExprKind::Call {
                    callee: Box::new(r_callee),
                    args: r_args,
                },
                call_span,
            ));
        }

        // Reject any nested `_` placeholder inside `callee` or any other argument of this call
        // (`SPEC.md` §3.2: e.g. `f(_, g(_))`, `pairs | map(_, _[1]^2)`).
        if let Some(nested_span) = find_first_expr_placeholder(callee) {
            return Err(CompileError::NestedPlaceholder {
                outer_call_span: call_span,
                nested_span,
            });
        }
        for (i, arg) in args.iter().enumerate() {
            if !matches!(arg.value.kind, ExprKind::Placeholder) {
                if let Some(nested_span) = find_first_expr_placeholder(&arg.value) {
                    return Err(CompileError::NestedPlaceholder {
                        outer_call_span: call_span,
                        nested_span,
                    });
                }
            } else {
                let _ = i;
            }
        }

        let num_placeholders = placeholder_arg_positions.len();
        if num_placeholders > MAX_SLOTS {
            return Err(CompileError::TooManyPatternSlots {
                count: num_placeholders,
                max: MAX_SLOTS,
                span: call_span,
            });
        }

        let rule_id = self.alloc_rule_id();
        let r_callee = self.resolve_expr_inner(callee)?;
        let mut r_args = Vec::with_capacity(args.len());
        let mut synth_pats = Vec::with_capacity(num_placeholders);
        let mut next_slot: Slot = 0;

        for arg in args {
            if matches!(arg.value.kind, ExprKind::Placeholder) {
                let slot = next_slot;
                next_slot += 1;
                let pname = format!("__p{}", (slot as usize) + 1);
                let pspan = arg.value.span;
                synth_pats.push(ResolvedPat::new(
                    ResolvedPatKind::Var {
                        slot,
                        name: pname.clone(),
                    },
                    pspan,
                ));
                r_args.push(ResolvedCallArg {
                    name: arg.name.as_ref().map(|id| id.name.clone()),
                    value: ResolvedExpr::new(
                        ResolvedExprKind::Var(VarRef::PatSlot {
                            rule_id,
                            slot,
                            name: pname,
                        }),
                        pspan,
                    ),
                    span: arg.span,
                });
            } else {
                r_args.push(ResolvedCallArg {
                    name: arg.name.as_ref().map(|id| id.name.clone()),
                    value: self.resolve_expr_inner(&arg.value)?,
                    span: arg.span,
                });
            }
        }

        let lhs = if synth_pats.len() == 1 {
            ResolvedRuleLhs::Unary(synth_pats.pop().unwrap())
        } else {
            let params = synth_pats
                .into_iter()
                .map(|pat| {
                    let sp = pat.span;
                    ResolvedParam {
                        pat,
                        kw_name: None,
                        default: None,
                        span: sp,
                    }
                })
                .collect();
            ResolvedRuleLhs::Tuple(params)
        };

        let call_body = ResolvedExpr::new(
            ResolvedExprKind::Call {
                callee: Box::new(r_callee),
                args: r_args,
            },
            call_span,
        );

        Ok(ResolvedExpr::new(
            ResolvedExprKind::Rule(Box::new(ResolvedRule {
                id: rule_id,
                name: "<placeholder>".to_string(),
                is_placeholder_desugared: true,
                lhs,
                body: call_body,
                guard: None,
                num_slots: num_placeholders,
                span: call_span,
            })),
            call_span,
        ))
    }

    // ========================================================================
    // Rules & Patterns (`^pin`, `PatternShadowsSymbol`, `..rest`, Defaults)
    // ========================================================================

    fn resolve_rule(
        &mut self,
        name: String,
        lhs: &RuleLhsAst,
        body: &Expr,
        guard: Option<&Expr>,
        span: Span,
    ) -> Result<ResolvedRule, CompileError> {
        let rule_id = self.alloc_rule_id();
        let rule_frame_idx = self.frames.len();
        self.frames.push(ScopeFrame::default());

        let res = (|| {
            let mut ctx = RulePatternCtx {
                rule_id,
                rule_frame_idx,
                slots: HashMap::new(),
                warned_shadows: HashSet::new(),
            };

            let r_lhs = match lhs {
                RuleLhsAst::Unary(pat) => {
                    let r_pat = self.resolve_pat(pat, false, &mut ctx)?;
                    ResolvedRuleLhs::Unary(r_pat)
                }
                RuleLhsAst::Tuple(params) => {
                    let mut seen_default = false;
                    let mut seen_keys = HashSet::new();
                    let mut r_params = Vec::with_capacity(params.len());

                    for p in params {
                        if p.default.is_some() {
                            seen_default = true;
                        } else if seen_default {
                            return Err(CompileError::PositionalParamAfterDefault { span: p.span });
                        }
                        if let Some(kw) = &p.kw_name {
                            if !seen_keys.insert(kw.name.clone()) {
                                return Err(CompileError::DuplicateKeywordParam {
                                    key: kw.name.clone(),
                                    span: kw.span,
                                });
                            }
                        }

                        // Resolve default expression BEFORE binding `p.pat`'s own slots
                        // (so earlier parameters' slots ARE in scope, matching `CompiledRule`!).
                        let r_def = match &p.default {
                            Some(def_expr) => Some(self.resolve_expr_inner(def_expr)?),
                            None => None,
                        };
                        let r_pat = self.resolve_pat(&p.pat, false, &mut ctx)?;
                        r_params.push(ResolvedParam {
                            pat: r_pat,
                            kw_name: p.kw_name.as_ref().map(|k| k.name.clone()),
                            default: r_def,
                            span: p.span,
                        });
                    }
                    ResolvedRuleLhs::Tuple(r_params)
                }
            };

            let r_guard = match guard {
                Some(g) => Some(self.resolve_expr_inner(g)?),
                None => None,
            };
            let r_body = self.resolve_expr_inner(body)?;

            Ok(ResolvedRule {
                id: rule_id,
                name,
                is_placeholder_desugared: false,
                lhs: r_lhs,
                body: r_body,
                guard: r_guard,
                num_slots: ctx.slots.len(),
                span,
            })
        })();

        self.frames.pop();
        res
    }

    fn bind_pattern_var(
        &mut self,
        var_name: &str,
        pat_span: Span,
        ctx: &mut RulePatternCtx,
    ) -> Result<Slot, CompileError> {
        // Check if this unpinned pattern variable shadows an outer `sym` declaration (`SPEC.md` §2.6).
        if let Some(outer) = self.lookup_up_to(var_name, ctx.rule_frame_idx) {
            if matches!(
                outer.target,
                VarRef::Local {
                    kind: LocalKind::Sym(_),
                    ..
                }
            ) && ctx.warned_shadows.insert(var_name.to_string())
            {
                self.warnings.push(CompileWarning::PatternShadowsSymbol {
                    name: var_name.to_string(),
                    pat_span,
                    sym_span: outer.decl_span,
                });
            }
        }

        let slot = ctx.alloc_or_reuse_slot(var_name, pat_span)?;
        self.define_in_frame(
            ctx.rule_frame_idx,
            var_name.to_string(),
            VarRef::PatSlot {
                rule_id: ctx.rule_id,
                slot,
                name: var_name.to_string(),
            },
            pat_span,
        );
        Ok(slot)
    }

    fn resolve_pattern_head(
        &self,
        head: &Ident,
        rule_frame_idx: usize,
    ) -> Result<ResolvedPatHead, CompileError> {
        let Some(entry) = self.lookup_up_to(&head.name, rule_frame_idx) else {
            return Err(CompileError::UndeclaredIdent {
                name: head.name.clone(),
                span: head.span,
            });
        };
        match entry.target {
            VarRef::Prelude(pid) => pid
                .pattern_head()
                .ok_or_else(|| CompileError::InvalidPatternHead {
                    name: head.name.clone(),
                    span: head.span,
                }),
            VarRef::Local {
                id,
                name,
                kind: LocalKind::Sym(_),
            } => Ok(ResolvedPatHead::UserSym { id, name }),
            VarRef::Local { .. } | VarRef::PatSlot { .. } => Err(CompileError::InvalidPatternHead {
                name: head.name.clone(),
                span: head.span,
            }),
        }
    }

    fn resolve_ac_or_list_children(
        &mut self,
        children: &[PatAst],
        ctx: &mut RulePatternCtx,
    ) -> Result<Vec<ResolvedPat>, CompileError> {
        let mut seen_rest = false;
        let mut out = Vec::with_capacity(children.len());
        for child in children {
            if matches!(child.kind, PatAstKind::Rest(_)) {
                if seen_rest {
                    return Err(CompileError::MultipleRestInNode { span: child.span });
                }
                seen_rest = true;
            }
            out.push(self.resolve_pat(child, true, ctx)?);
        }
        Ok(out)
    }

    fn resolve_pat(
        &mut self,
        pat: &PatAst,
        allow_rest: bool,
        ctx: &mut RulePatternCtx,
    ) -> Result<ResolvedPat, CompileError> {
        let span = pat.span;
        match &pat.kind {
            PatAstKind::Any => Ok(ResolvedPat::new(ResolvedPatKind::Any, span)),
            PatAstKind::Var(name) => {
                let slot = self.bind_pattern_var(name, span, ctx)?;
                Ok(ResolvedPat::new(
                    ResolvedPatKind::Var {
                        slot,
                        name: name.clone(),
                    },
                    span,
                ))
            }
            PatAstKind::Pin(ident) => {
                // `^ident` strictly resolves against enclosing lexical scopes outside this rule LHS!
                let Some(outer) = self.lookup_up_to(&ident.name, ctx.rule_frame_idx) else {
                    return Err(CompileError::UndeclaredIdent {
                        name: ident.name.clone(),
                        span: ident.span,
                    });
                };
                Ok(ResolvedPat::new(
                    ResolvedPatKind::Pin {
                        target: outer.target,
                        name: ident.name.clone(),
                    },
                    span,
                ))
            }
            PatAstKind::Int(n) => Ok(ResolvedPat::new(ResolvedPatKind::Int(*n), span)),
            PatAstKind::BigInt(bi) => {
                Ok(ResolvedPat::new(ResolvedPatKind::BigInt(bi.clone()), span))
            }
            PatAstKind::Rational(r) => {
                Ok(ResolvedPat::new(ResolvedPatKind::Rational(r.clone()), span))
            }
            PatAstKind::Float(v) => Ok(ResolvedPat::new(ResolvedPatKind::Float(*v), span)),
            PatAstKind::BigFloat(bf) => Ok(ResolvedPat::new(
                ResolvedPatKind::BigFloat(bf.clone()),
                span,
            )),
            PatAstKind::Bool(b) => Ok(ResolvedPat::new(ResolvedPatKind::Bool(*b), span)),
            PatAstKind::Str(s) => Ok(ResolvedPat::new(ResolvedPatKind::Str(s.clone()), span)),
            PatAstKind::Rest(opt_ident) => {
                if !allow_rest {
                    return Err(CompileError::RestOutsideAcOrList { span });
                }
                let bound = match opt_ident {
                    Some(id) => {
                        let slot = self.bind_pattern_var(&id.name, id.span, ctx)?;
                        Some((slot, id.name.clone()))
                    }
                    None => None,
                };
                Ok(ResolvedPat::new(ResolvedPatKind::Rest(bound), span))
            }
            PatAstKind::End => {
                if self.in_index_depth == 0 {
                    Err(CompileError::EndOutsideIndex { span })
                } else {
                    Ok(ResolvedPat::new(ResolvedPatKind::End, span))
                }
            }
            PatAstKind::Add(items) => {
                let r_items = self.resolve_ac_or_list_children(items, ctx)?;
                Ok(ResolvedPat::new(ResolvedPatKind::Add(r_items), span))
            }
            PatAstKind::Mul(items) => {
                let r_items = self.resolve_ac_or_list_children(items, ctx)?;
                Ok(ResolvedPat::new(ResolvedPatKind::Mul(r_items), span))
            }
            PatAstKind::Pow(base, exp) => {
                let rb = self.resolve_pat(base, false, ctx)?;
                let re = self.resolve_pat(exp, false, ctx)?;
                Ok(ResolvedPat::new(
                    ResolvedPatKind::Pow(Box::new(rb), Box::new(re)),
                    span,
                ))
            }
            PatAstKind::App { head, args, kwargs } => {
                let r_head = self.resolve_pattern_head(head, ctx.rule_frame_idx)?;
                // `Add(...)`, `Mul(...)`, and `List(...)` written in explicit prefix form also support `..rest`!
                if kwargs.is_empty() {
                    match r_head {
                        ResolvedPatHead::Builtin(HeadId::ADD) => {
                            let r_items = self.resolve_ac_or_list_children(args, ctx)?;
                            return Ok(ResolvedPat::new(ResolvedPatKind::Add(r_items), span));
                        }
                        ResolvedPatHead::Builtin(HeadId::MUL) => {
                            let r_items = self.resolve_ac_or_list_children(args, ctx)?;
                            return Ok(ResolvedPat::new(ResolvedPatKind::Mul(r_items), span));
                        }
                        ResolvedPatHead::Builtin(HeadId::LIST) => {
                            let r_items = self.resolve_ac_or_list_children(args, ctx)?;
                            return Ok(ResolvedPat::new(ResolvedPatKind::List(r_items), span));
                        }
                        _ => {}
                    }
                }

                let is_index_pat = matches!(r_head, ResolvedPatHead::Builtin(HeadId::INDEX));
                let mut r_args = Vec::with_capacity(args.len());
                for (idx, a) in args.iter().enumerate() {
                    if is_index_pat && idx >= 1 {
                        self.in_index_depth += 1;
                        let r = self.resolve_pat(a, false, ctx);
                        self.in_index_depth -= 1;
                        r_args.push(r?);
                    } else {
                        r_args.push(self.resolve_pat(a, false, ctx)?);
                    }
                }
                let mut r_kwargs = Vec::with_capacity(kwargs.len());
                let mut seen_keys = HashSet::new();
                for (k, kp) in kwargs {
                    if !seen_keys.insert(k.name.clone()) {
                        return Err(CompileError::DuplicateKeywordPat {
                            key: k.name.clone(),
                            span: k.span,
                        });
                    }
                    r_kwargs.push((k.name.clone(), self.resolve_pat(kp, false, ctx)?));
                }
                Ok(ResolvedPat::new(
                    ResolvedPatKind::App {
                        head: r_head,
                        args: r_args,
                        kwargs: r_kwargs,
                    },
                    span,
                ))
            }
            PatAstKind::Index { target, args } => {
                let mut all_args = Vec::with_capacity(1 + args.len());
                all_args.push(self.resolve_pat(target, false, ctx)?);
                self.in_index_depth += 1;
                let idx_res: Result<(), CompileError> = (|| {
                    for a in args {
                        all_args.push(self.resolve_pat(a, false, ctx)?);
                    }
                    Ok(())
                })();
                self.in_index_depth -= 1;
                idx_res?;
                Ok(ResolvedPat::new(
                    ResolvedPatKind::App {
                        head: ResolvedPatHead::Builtin(HeadId::INDEX),
                        args: all_args,
                        kwargs: Vec::new(),
                    },
                    span,
                ))
            }
            PatAstKind::List(items) => {
                let r_items = self.resolve_ac_or_list_children(items, ctx)?;
                Ok(ResolvedPat::new(ResolvedPatKind::List(r_items), span))
            }
        }
    }
}

// ============================================================================
// 5. Helpers
// ============================================================================

fn parse_domain(name: &str, span: Span) -> Result<Domain, CompileError> {
    match name {
        "Complex" => Ok(Domain::Complex),
        "Real" => Ok(Domain::Real),
        "Positive" => Ok(Domain::Positive),
        "Integer" => Ok(Domain::Integer),
        _ => Err(CompileError::UnknownDomain {
            name: name.to_string(),
            span,
        }),
    }
}

/// Allows optional `^x` pins inside `piecewise([ Ge(^x, 0) => x, ... ])` to resolve identically to `Ge(x, 0)`.
fn strip_pins_in_piecewise_guard(expr: &Expr) -> Expr {
    let kind = match &expr.kind {
        ExprKind::Pin(ident) => ExprKind::Ident(ident.name.clone()),
        ExprKind::Group(inner) => ExprKind::Group(Box::new(strip_pins_in_piecewise_guard(inner))),
        ExprKind::Unary { op, expr: inner } => ExprKind::Unary {
            op: *op,
            expr: Box::new(strip_pins_in_piecewise_guard(inner)),
        },
        ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
            op: *op,
            lhs: Box::new(strip_pins_in_piecewise_guard(lhs)),
            rhs: Box::new(strip_pins_in_piecewise_guard(rhs)),
        },
        ExprKind::Call { callee, args } => ExprKind::Call {
            callee: Box::new(strip_pins_in_piecewise_guard(callee)),
            args: args
                .iter()
                .map(|a| CallArg {
                    name: a.name.clone(),
                    value: strip_pins_in_piecewise_guard(&a.value),
                    span: a.span,
                })
                .collect(),
        },
        ExprKind::Index { target, args } => ExprKind::Index {
            target: Box::new(strip_pins_in_piecewise_guard(target)),
            args: args.iter().map(strip_pins_in_piecewise_guard).collect(),
        },
        ExprKind::List(items) => {
            ExprKind::List(items.iter().map(strip_pins_in_piecewise_guard).collect())
        }
        other => other.clone(),
    };
    Expr::new(kind, expr.span)
}

/// Scans `expr` for any expression-position `_` placeholder (ignoring `PatAstKind::Any` on `=>` LHS).
fn find_first_expr_placeholder(expr: &Expr) -> Option<Span> {
    match &expr.kind {
        ExprKind::Placeholder => Some(expr.span),
        ExprKind::Int(_)
        | ExprKind::BigInt(_)
        | ExprKind::Float(_)
        | ExprKind::BigFloat(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_)
        | ExprKind::End
        | ExprKind::Pin(_)
        | ExprKind::Rest(_) => None,
        ExprKind::Group(inner) | ExprKind::Unary { expr: inner, .. } => {
            find_first_expr_placeholder(inner)
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            find_first_expr_placeholder(lhs).or_else(|| find_first_expr_placeholder(rhs))
        }
        ExprKind::Call { callee, args } => find_first_expr_placeholder(callee)
            .or_else(|| args.iter().find_map(|a| find_first_expr_placeholder(&a.value))),
        ExprKind::Index { target, args } => find_first_expr_placeholder(target)
            .or_else(|| args.iter().find_map(find_first_expr_placeholder)),
        ExprKind::Field { target, .. } => find_first_expr_placeholder(target),
        ExprKind::List(items) => items.iter().find_map(find_first_expr_placeholder),
        ExprKind::If {
            cond,
            then_block,
            else_branch,
        } => find_first_expr_placeholder(cond)
            .or_else(|| find_first_block_placeholder(then_block))
            .or_else(|| match else_branch {
                Some(ElseBranch::Block(b)) => find_first_block_placeholder(b),
                Some(ElseBranch::If(e)) => find_first_expr_placeholder(e),
                None => None,
            }),
        ExprKind::Block(b) => find_first_block_placeholder(b),
        ExprKind::Piecewise(arms) => arms.iter().find_map(|(c, v)| {
            find_first_expr_placeholder(c).or_else(|| find_first_expr_placeholder(v))
        }),
        ExprKind::Rule { lhs, body, guard } => {
            let lhs_ph = match lhs {
                RuleLhsAst::Unary(_) => None,
                RuleLhsAst::Tuple(params) => params
                    .iter()
                    .find_map(|p| p.default.as_ref().and_then(find_first_expr_placeholder)),
            };
            lhs_ph
                .or_else(|| guard.as_deref().and_then(find_first_expr_placeholder))
                .or_else(|| find_first_expr_placeholder(body))
        }
        ExprKind::TupleParams(params) => params
            .iter()
            .find_map(|p| p.default.as_ref().and_then(find_first_expr_placeholder)),
    }
}

fn find_first_block_placeholder(block: &Block) -> Option<Span> {
    for stmt in &block.stmts {
        let found = match stmt {
            Stmt::Let { value, .. } => find_first_expr_placeholder(value),
            Stmt::Sym { .. } => None,
            Stmt::Fn(FnDecl { def, .. }) => match def {
                FnDef::SingleClause {
                    params,
                    body,
                    guard,
                } => params
                    .iter()
                    .find_map(|p| p.default.as_ref().and_then(find_first_expr_placeholder))
                    .or_else(|| guard.as_deref().and_then(find_first_expr_placeholder))
                    .or_else(|| find_first_expr_placeholder(body)),
                FnDef::Expr(e) => find_first_expr_placeholder(e),
            },
            Stmt::Expr { expr, .. } => find_first_expr_placeholder(expr),
        };
        if found.is_some() {
            return found;
        }
    }
    block
        .tail
        .as_deref()
        .and_then(find_first_expr_placeholder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::{tokenize, LexError, TokenKind};
    use crate::parser::{parse_expr, parse_module};

    #[test]
    fn stage3_lexer_juxtaposition_ranges_and_comments() {
        // 1. Safe numeric adjacency (`2x`, `3sin(x)`, `2(x+1)`, `2exp(x)`, `2e-x`, `1..5`, `1e-9`)
        let toks = tokenize("2x + 2 x + 2/*c*/x + 3sin(x) + 2(x + 1) + 2exp(x) + 2e-x + 1..5 + 1e-9 + 10_000")
            .expect("valid tokens");

        // `2x`: `Ident("x")` is immediately adjacent to `Int(2)`
        assert_eq!(toks[0].kind, TokenKind::Int(2));
        assert_eq!(toks[1].kind, TokenKind::Ident("x".into()));
        assert!(toks[1].adjacent_to_prev);

        // `2 x`: whitespace breaks adjacency
        assert_eq!(toks[3].kind, TokenKind::Int(2));
        assert_eq!(toks[4].kind, TokenKind::Ident("x".into()));
        assert!(!toks[4].adjacent_to_prev);

        // `2/*c*/x`: block comment breaks adjacency
        assert_eq!(toks[6].kind, TokenKind::Int(2));
        assert_eq!(toks[7].kind, TokenKind::Ident("x".into()));
        assert!(!toks[7].adjacent_to_prev);

        // `2exp(x)` lexes as `Int(2)` + adjacent `Ident("exp")`, NOT a malformed scientific float!
        let exp_idx = toks
            .iter()
            .position(|t| t.kind == TokenKind::Ident("exp".into()))
            .expect("exp token");
        assert_eq!(toks[exp_idx - 1].kind, TokenKind::Int(2));
        assert!(toks[exp_idx].adjacent_to_prev);

        // `2e-x` lexes as `Int(2)`, adjacent `Ident("e")`, `Minus`, `Ident("x")`
        let e_idx = toks
            .iter()
            .position(|t| t.kind == TokenKind::Ident("e".into()))
            .expect("e token");
        assert_eq!(toks[e_idx - 1].kind, TokenKind::Int(2));
        assert!(toks[e_idx].adjacent_to_prev);
        assert_eq!(toks[e_idx + 1].kind, TokenKind::Minus);

        // `1..5` lexes as `Int(1)`, `DotDot`, `Int(5)`
        let dd_idx = toks
            .iter()
            .position(|t| t.kind == TokenKind::DotDot)
            .expect("DotDot token");
        assert_eq!(toks[dd_idx - 1].kind, TokenKind::Int(1));
        assert_eq!(toks[dd_idx + 1].kind, TokenKind::Int(5));

        // Nested block comments & strings
        let toks2 = tokenize("/* outer /* inner \n */ still outer */ \"hi\\n\\\"cardinal\\\"\"")
            .expect("nested comment & string");
        assert!(toks2[0].had_newline_before);
        assert_eq!(toks2[0].kind, TokenKind::Str("hi\n\"cardinal\"".into()));

        // Lexical error diagnostics & `line_col`
        let err = tokenize("let a = 1\nlet b = @").unwrap_err();
        assert_eq!(
            err,
            LexError::UnexpectedChar {
                ch: '@',
                span: Span::new(18, 19),
            }
        );
        assert_eq!(err.span().line_col("let a = 1\nlet b = @"), (2, 9));
        assert!(matches!(
            tokenize("\"unterminated"),
            Err(LexError::UnterminatedString { .. })
        ));
        assert!(matches!(
            tokenize("\"bad\\q\""),
            Err(LexError::InvalidEscape { ch: 'q', .. })
        ));
        assert!(matches!(
            tokenize("/* unclosed"),
            Err(LexError::UnterminatedBlockComment { .. })
        ));
    }

    #[test]
    fn stage3_pratt_precedence_pipes_ranges_and_multiline() {
        // 1. `2x^2` MUST parse as `2 * (x^2)` (NOT `(2*x)^2`) and `-2^2` MUST parse as `-(2^2)`!
        let m = compile_module("sym x\n2x^2\n-2^2\n2^3^2\ne_val: { sym e; e^-2x }");
        // Verify exact AST structure on `2x^2`, `3sin(x)^2`, `-2^2`, `2^3^2`:
        let _ = m;
        let e1 = parse_expr("2x^2").unwrap();
        match e1.kind {
            ExprKind::Binary {
                op: BinaryOp::Mul,
                lhs,
                rhs,
            } => {
                assert_eq!(lhs.kind, ExprKind::Int(2));
                assert!(matches!(
                    rhs.kind,
                    ExprKind::Binary {
                        op: BinaryOp::Pow,
                        ..
                    }
                ));
            }
            other => panic!("expected Mul(2, Pow(x, 2)), got {other:?}"),
        }

        let e_neg_pow = parse_expr("-2^2").unwrap();
        match e_neg_pow.kind {
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr,
            } => assert!(matches!(
                expr.kind,
                ExprKind::Binary {
                    op: BinaryOp::Pow,
                    ..
                }
            )),
            other => panic!("expected Neg(Pow(2, 2)), got {other:?}"),
        }

        let e_right_pow = parse_expr("2^3^2").unwrap();
        match e_right_pow.kind {
            ExprKind::Binary {
                op: BinaryOp::Pow,
                lhs,
                rhs,
            } => {
                assert_eq!(lhs.kind, ExprKind::Int(2));
                assert!(matches!(
                    rhs.kind,
                    ExprKind::Binary {
                        op: BinaryOp::Pow,
                        ..
                    }
                ));
            }
            other => panic!("expected right-assoc Pow(2, Pow(3, 2)), got {other:?}"),
        }

        // Exact `i64::MIN` literal parses cleanly, while `+9223372036854775808` promotes to `BigInt`:
        assert_eq!(
            parse_expr("-9223372036854775808").unwrap().kind,
            ExprKind::Int(i64::MIN)
        );
        assert_eq!(
            parse_expr("9223372036854775808").unwrap().kind,
            ExprKind::BigInt(BigIntVal::from_i128(9223372036854775808))
        );

        // 2. Inclusive `..` binds looser than `+`/`-` and tighter than comparisons (`SPEC.md` §4.2 & §7.3):
        let r_expr = parse_expr("i + 1 .. n - 1 == 2..5").unwrap();
        match r_expr.kind {
            ExprKind::Binary {
                op: BinaryOp::Eq,
                lhs,
                rhs,
            } => {
                match lhs.kind {
                    ExprKind::Binary {
                        op: BinaryOp::Range,
                        lhs: start,
                        rhs: stop,
                    } => {
                        assert!(matches!(
                            start.kind,
                            ExprKind::Binary {
                                op: BinaryOp::Add,
                                ..
                            }
                        ));
                        assert!(matches!(
                            stop.kind,
                            ExprKind::Binary {
                                op: BinaryOp::Sub,
                                ..
                            }
                        ));
                    }
                    other => panic!("expected Range(Add, Sub), got {other:?}"),
                }
                assert!(matches!(
                    rhs.kind,
                    ExprKind::Binary {
                        op: BinaryOp::Range,
                        ..
                    }
                ));
            }
            other => panic!("expected Eq(Range, Range), got {other:?}"),
        }

        // Chained `a..b..c` and `a < b < c` are rejected statically:
        assert!(matches!(
            parse_expr("1..10..2"),
            Err(CompileError::ChainedRangeNotAllowed { .. })
        ));
        assert!(matches!(
            parse_expr("1 < x < 5"),
            Err(CompileError::ChainedComparisonNotAllowed { .. })
        ));

        // 3. Multi-line statements vs multi-line pipelines:
        let prog = "\
            sym x, t\n\
            let f = Sin\n\
            (a, b) => a + b\n\
            let xs = [1, 2, 3]\n\
            [10, 20]\n\
            x\n  | Sin\n  | Exp\n\
        ";
        let out = compile_module(prog).expect("multi-line module compiles");
        assert_eq!(out.resolved.stmts.len(), 6);
        assert!(out.warnings.is_empty());

        // Whitespace-separated identifiers (`x y`) are NEVER implicit multiplication (`SPEC.md` §3.4):
        assert!(matches!(
            parse_module("sym x, y; x y"),
            Err(CompileError::UnexpectedToken { .. })
        ));
    }

    #[test]
    fn stage3_placeholder_desugaring_hygiene_and_compile_errors() {
        // 1. Required v0.4 pipeline & placeholder acceptance tests (`ARCHITECTURE_HANDOFF.md` §7.3):
        let out = compile_module(
            "\
            sym x, t
            fn diff(e, v) => e
            let expr = Sin(2x * t)
            let p1 = x | Sin | Exp
            let p2 = expr | diff(_, t) | Substitute(_, ^t => 0.5)
            let pairs = [[1, 2], [3, 4]]
            let p3 = pairs | Map(_, p => p[1]^2)
            let multi = ZipWith(_, _, (a, b) => a + b)
            let kw_part = Chop(expr, tolerance: _)
            let wild_rule = expr | Substitute(_, [_ => 0])
            ",
        )
        .expect("valid v0.4 pipelines and `_` partial applications must compile");
        assert!(out.warnings.is_empty());

        // Inspect `diff(_, t)` desugaring -> 1-slot `Unary` synthetic rule,
        // `ZipWith(_, _, ...)` -> 2-slot `Tuple` synthetic rule,
        // `Chop(expr, tolerance: _)` -> 1-slot `Unary` synthetic rule with keyword `tolerance`:
        let stmts = &out.resolved.stmts;
        let ResolvedStmt::Let {
            name: m_name,
            value: m_val,
            ..
        } = &stmts[7]
        else {
            panic!("expected let multi");
        };
        assert_eq!(m_name, "multi");
        match &m_val.kind {
            ResolvedExprKind::Rule(r) => {
                assert!(r.is_placeholder_desugared);
                assert_eq!(r.num_slots, 2);
                assert!(matches!(&r.lhs, ResolvedRuleLhs::Tuple(ps) if ps.len() == 2));
            }
            other => panic!("expected desugared 2-param Rule, got {other:?}"),
        }

        let ResolvedStmt::Let {
            name: kw_name,
            value: kw_val,
            ..
        } = &stmts[8]
        else {
            panic!("expected let kw_part");
        };
        assert_eq!(kw_name, "kw_part");
        match &kw_val.kind {
            ResolvedExprKind::Rule(r) => {
                assert!(r.is_placeholder_desugared);
                assert_eq!(r.num_slots, 1);
                assert!(matches!(&r.lhs, ResolvedRuleLhs::Unary(_)));
                let ResolvedExprKind::Call { args, .. } = &r.body.kind else {
                    panic!("expected Call body");
                };
                assert_eq!(args[1].name.as_deref(), Some("tolerance"));
                assert!(matches!(
                    args[1].value.kind,
                    ResolvedExprKind::Var(VarRef::PatSlot { slot: 0, .. })
                ));
            }
            other => panic!("expected desugared 1-param Rule, got {other:?}"),
        }

        // 2. Hygiene check: user variable named `__p1` NEVER collides with synthetic `_` slot!
        let hyg = compile_module("let __p1 = 42; Add(_, __p1)").expect("hygienic `_`");
        let ResolvedStmt::Expr { expr: hyg_expr, .. } = &hyg.resolved.stmts[1] else {
            panic!("expected expr stmt");
        };
        let ResolvedExprKind::Rule(hyg_rule) = &hyg_expr.kind else {
            panic!("expected rule");
        };
        let ResolvedExprKind::Call { args: hyg_args, .. } = &hyg_rule.body.kind else {
            panic!("expected call");
        };
        assert!(matches!(
            hyg_args[0].value.kind,
            ResolvedExprKind::Var(VarRef::PatSlot { slot: 0, .. })
        ));
        assert!(matches!(
            hyg_args[1].value.kind,
            ResolvedExprKind::Var(VarRef::Local {
                id: LocalId(0),
                kind: LocalKind::Let,
                ..
            })
        ));

        // 3. Hard compile errors on nested `_` and bare `_` (`SPEC.md` §3.2 & `ARCHITECTURE_HANDOFF.md` §7.3):
        assert!(matches!(
            compile_module("let pairs = [[1, 2]]; pairs | Map(_, _[1]^2)"),
            Err(CompileError::NestedPlaceholder { .. })
        ));
        assert!(matches!(
            compile_module("Add(_, Sin(_))"),
            Err(CompileError::NestedPlaceholder { .. })
        ));
        assert!(matches!(
            compile_module("Add(Sin(_), _)"),
            Err(CompileError::NestedPlaceholder { .. })
        ));
        assert!(matches!(
            compile_module("Sin(_)(_)"),
            Err(CompileError::NestedPlaceholder { .. })
        ));
        assert!(matches!(
            compile_expr("_ + 1"),
            Err(CompileError::BarePlaceholder { .. })
        ));
        assert!(matches!(
            compile_expr("_[1]"),
            Err(CompileError::BarePlaceholder { .. })
        ));
        assert!(matches!(
            compile_expr("[_]"),
            Err(CompileError::BarePlaceholder { .. })
        ));
        assert!(matches!(
            compile_expr("Sin((_))"),
            Err(CompileError::BarePlaceholder { .. })
        ));
        assert!(matches!(
            compile_expr("_(1)"),
            Err(CompileError::BarePlaceholder { .. })
        ));
    }

    #[test]
    fn stage3_lexical_scoping_pin_shadow_warnings_and_typo_safety() {
        // 1. Typo safety: undeclared identifiers fail in expressions, `^pin`, AND pattern heads!
        assert!(matches!(
            compile_module("sym x; Sni(x)"),
            Err(CompileError::UndeclaredIdent { ref name, .. }) if name == "Sni"
        ));
        assert!(matches!(
            compile_module("[ Sni(x) => Cos(x) ]"),
            Err(CompileError::UndeclaredIdent { ref name, .. }) if name == "Sni"
        ));
        assert!(matches!(
            compile_module("[ ^missing => 0 ]"),
            Err(CompileError::UndeclaredIdent { ref name, .. }) if name == "missing"
        ));

        // Non-recursive `let`: `x` is NOT in scope on its own RHS!
        assert!(matches!(
            compile_module("let x = x + 1"),
            Err(CompileError::UndeclaredIdent { ref name, .. }) if name == "x"
        ));
        // Shadowing `let` binds RHS to outer `LocalId(0)` and defines new `LocalId(1)`:
        let shadow_let = compile_module("let x = 10; let x = x + 1; x").expect("shadow let");
        let ResolvedStmt::Expr { expr: final_x, .. } = &shadow_let.resolved.stmts[2] else {
            panic!("expected expr");
        };
        assert!(matches!(
            final_x.kind,
            ResolvedExprKind::Var(VarRef::Local { id: LocalId(1), .. })
        ));

        // Lexical `{ ... }` block scope isolation:
        assert!(matches!(
            compile_module("let y = { let inner = 5; inner * 2 }; inner"),
            Err(CompileError::UndeclaredIdent { ref name, .. }) if name == "inner"
        ));

        // 2. `PatternShadowsSymbol` warning on unpinned `sym` shadow vs zero warning on `^x` pin:
        let warn_out = compile_module(
            "\
            sym x, y: Real, z: Positive, k: Integer
            let bad_rule = [(x, x) => x + 1]
            let good_pin = [^x => 2, ^y => 5]
            let after_let = {
              let x = 99
              [x => x + 1]
            }
            ",
        )
        .expect("compiles with static shadow warning");

        // Exactly ONE warning emitted (for `(x, x)` in `bad_rule`; `^x`/`^y` are pinned and `after_let` shadows `let x`, not `sym x`!):
        assert_eq!(warn_out.warnings.len(), 1);
        assert!(matches!(
            &warn_out.warnings[0],
            CompileWarning::PatternShadowsSymbol { name, .. } if name == "x"
        ));
        assert!(warn_out.warnings[0]
            .to_string()
            .contains("use `^x` to match the outer symbol"));

        // Invalid symbol domain is rejected at compile time:
        assert!(matches!(
            compile_module("sym x: Quaternion"),
            Err(CompileError::UnknownDomain { ref name, .. }) if name == "Quaternion"
        ));
    }

    #[test]
    fn stage3_end_slicing_rest_patterns_and_full_spec_modules() {
        // 1. Contextual `end` inside `xs[...]` and `M[...]` vs `EndOutsideIndex` outside `[...]`:
        let slice_mod = compile_module(
            "\
            let xs = 1..5
            let sub = xs[2..end-1]
            let last = xs[end]
            sym M, i
            let row = M[i, 1..end]
            ",
        )
        .expect("contextual `end` in indexing compiles");
        assert!(slice_mod.warnings.is_empty());

        assert!(matches!(
            compile_expr("end + 1"),
            Err(CompileError::EndOutsideIndex { .. })
        ));
        assert!(matches!(
            compile_expr("end[1]"),
            Err(CompileError::EndOutsideIndex { .. })
        ));

        // 2. Pattern `..rest` disambiguation, negative coefficient folding, & exact rational folding:
        let pat_mod = compile_module(
            "\
            sym x, f
            let tail_fn = [first, ..rest] => rest
            let ac_rest = a + ..rest => rest
            let neg_coeff = -2x => x
            let half_pow = x ^ (1 / 2) => Sqrt(x)
            let user_app = f(u, opt: 1) => u
            ",
        )
        .expect("valid v0.4 patterns");
        // `x ^ (1 / 2) => Sqrt(x)` warns that unpinned `x` shadows `sym x`:
        assert_eq!(pat_mod.warnings.len(), 2);

        // Verify `-2x => x` folded `-2` into a single `ResolvedPatKind::Int(-2)` inside `Mul`:
        let ResolvedStmt::Let { value: neg_val, .. } = &pat_mod.resolved.stmts[3] else {
            panic!("expected neg_coeff");
        };
        let ResolvedExprKind::Rule(neg_rule) = &neg_val.kind else {
            panic!("expected rule");
        };
        let ResolvedRuleLhs::Unary(ResolvedPat {
            kind: ResolvedPatKind::Mul(factors),
            ..
        }) = &neg_rule.lhs
        else {
            panic!("expected Mul pattern");
        };
        assert_eq!(factors.len(), 2);
        assert_eq!(factors[0].kind, ResolvedPatKind::Int(-2));

        // Verify `x ^ (1 / 2)` folded `1 / 2` to `ResolvedPatKind::Rational(1/2)`:
        let ResolvedStmt::Let {
            value: half_val, ..
        } = &pat_mod.resolved.stmts[4]
        else {
            panic!("expected half_pow");
        };
        let ResolvedExprKind::Rule(half_rule) = &half_val.kind else {
            panic!("expected rule");
        };
        let ResolvedRuleLhs::Unary(ResolvedPat {
            kind: ResolvedPatKind::Pow(_, exp_pat),
            ..
        }) = &half_rule.lhs
        else {
            panic!("expected Pow pattern");
        };
        assert_eq!(
            exp_pat.kind,
            ResolvedPatKind::Rational(BigRatVal::from_i64_pair(1, 2).unwrap())
        );

        // Pattern error checks (`RestOutsideAcOrList`, `MultipleRestInNode`, `DivisionByZeroInPattern`, `TooManyPatternSlots`):
        assert!(matches!(
            compile_expr("..rest => rest"),
            Err(CompileError::RestOutsideAcOrList { .. })
        ));
        assert!(matches!(
            compile_expr("Sin(..rest) => rest"),
            Err(CompileError::RestOutsideAcOrList { .. })
        ));
        assert!(matches!(
            compile_expr("[..a, ..b] => a"),
            Err(CompileError::MultipleRestInNode { .. })
        ));
        assert!(matches!(
            compile_expr("a + ..r1 + ..r2 => a"),
            Err(CompileError::MultipleRestInNode { .. })
        ));
        assert!(matches!(
            compile_expr("x ^ (1 / 0) => x"),
            Err(CompileError::DivisionByZeroInPattern { .. })
        ));
        assert!(matches!(
            compile_expr("(a: 1, b) => a + b"),
            Err(CompileError::PositionalParamAfterDefault { .. })
        ));

        let vars_33: String = (0..33)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(matches!(
            compile_expr(&format!("[{vars_33}] => v0")),
            Err(CompileError::TooManyPatternSlots {
                count: 33,
                max: 32,
                ..
            })
        ));

        // 3. Full canonical `SPEC.md` §2.3, §2.4 & §6 showcase module:
        let spec_showcase = "\
            sym x: Real
            let pythagorean = [
              Sin(a)^2 + Cos(a)^2 => 1,
            ]
            fn Wave(t, omega: 1.0, phase: 0.0) => Cos(omega * t + phase)
            fn Diff = [
              (c, v)      => 0                               where IsSymbol(v) && FreeOf(c, v),
              (v, v)      => 1                               where IsSymbol(v),
              (u + w, v)  => Diff(u, v) + Diff(w, v)         where IsSymbol(v),
              (u * w, v)  => Diff(u, v) * w + u * Diff(w, v) where IsSymbol(v),
              (u^n, v)    => n * u^(n - 1) * Diff(u, v)      where IsSymbol(v) && IsInteger(n),
            ]
            let absX = Piecewise([
              GreaterEqual(x, 0) => x,
              true               => -x,
            ])
        ";
        let showcase_out = compile_module(spec_showcase).expect("SPEC.md showcase compiles cleanly");
        assert!(showcase_out.warnings.is_empty());
        assert_eq!(showcase_out.resolved.stmts.len(), 5);

        // Reserved `import` keyword produces a clear error until Stage 6 modules land:
        assert!(matches!(
            compile_module("import \"linalg\""),
            Err(CompileError::ImportNotSupportedYet { .. })
        ));
    }
}
