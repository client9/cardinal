//! Surface AST & Compile-Time Diagnostics for Cardinal v0.4 (`SPEC.md` §2, §3, §6 & §8).

use std::fmt;

use crate::lexer::{LexError, Span};
use crate::{BigFloatVal, BigIntVal, BigRatVal};

/// Source identifier paired with its byte `Span`.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

impl Ident {
    #[inline]
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            name: name.into(),
            span,
        }
    }
}

/// Top-level parsed Cardinal source module (`Module := Stmt*`).
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

/// Statement inside a `Module` or `{ ... }` `Block`.
#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    /// `let x = expr`
    Let {
        name: Ident,
        value: Expr,
        span: Span,
    },
    /// `sym x, y: Real, z: Positive, k: Integer`
    Sym {
        bindings: Vec<SymBind>,
        span: Span,
    },
    /// `fn name(...) => body (where guard)?` or `fn name = expr`
    Fn(FnDecl),
    /// Expression statement
    Expr {
        expr: Expr,
        has_semi: bool,
        span: Span,
    },
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Self::Let { span, .. } | Self::Sym { span, .. } | Self::Expr { span, .. } => *span,
            Self::Fn(decl) => decl.span,
        }
    }
}

/// Single symbolic variable binding inside `sym ...` (`IDENT (":" IDENT)?`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SymBind {
    pub name: Ident,
    pub domain: Option<Ident>,
    pub span: Span,
}

/// Recursive function declaration (`FnDecl`).
#[derive(Clone, Debug, PartialEq)]
pub struct FnDecl {
    pub name: Ident,
    pub def: FnDef,
    pub span: Span,
}

/// Right-hand definition form of a `fn` binding.
#[derive(Clone, Debug, PartialEq)]
pub enum FnDef {
    /// `fn wave(t, omega: 1.0, phase: 0.0) => cos(omega * t + phase) (where guard)?`
    SingleClause {
        params: Vec<ParamAst>,
        body: Box<Expr>,
        guard: Option<Box<Expr>>,
    },
    /// `fn diff = [ ... ]`
    Expr(Box<Expr>),
}

/// Lexically scoped sequential block (`{ (Stmt (";" | NEWLINE))* Expr? }`).
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

/// Unary prefix operators (`-`, `!`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum UnaryOp {
    Neg,
    Not,
}

/// Binary infix operators (`SPEC.md` §3.1, §4.2, §6 & §8).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Range, // a..b (inclusive 1-based, below +/- and above comparisons)
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Pipe, // lhs | rhs (strict unary pipe, below || and above =>)
}

/// Single positional or named call argument (`(IDENT ":" CallVal) | CallVal`).
#[derive(Clone, Debug, PartialEq)]
pub struct CallArg {
    pub name: Option<Ident>,
    pub value: Expr,
    pub span: Span,
}

/// `else` branch of an `if` expression (`else { ... }` or `else if ...`).
#[derive(Clone, Debug, PartialEq)]
pub enum ElseBranch {
    Block(Block),
    If(Box<Expr>),
}

/// Parsed surface expression with exact byte `Span`.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    #[inline]
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Int(i64),
    BigInt(BigIntVal),
    Float(f64),
    BigFloat(BigFloatVal),
    Bool(bool),
    Str(String),
    Ident(String),
    /// Contextual `end` inside `target[...]` (`SPEC.md` §4.2).
    End,
    /// `_` placeholder in expression position (`SPEC.md` §3.2).
    Placeholder,
    /// Parenthesized `(expr)` preserved in raw AST to disambiguate `(_)` vs direct `_` call arg.
    Group(Box<Expr>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    Index {
        target: Box<Expr>,
        args: Vec<Expr>,
    },
    Field {
        target: Box<Expr>,
        field: Ident,
    },
    List(Vec<Expr>),
    If {
        cond: Box<Expr>,
        then_block: Block,
        else_branch: Option<ElseBranch>,
    },
    Block(Block),
    /// Inline `Piecewise([ guard_1 => val_1, ... ])` expression (`SPEC.md` §6).
    Piecewise(Vec<(Expr, Expr)>),
    Rule {
        lhs: RuleLhsAst,
        body: Box<Expr>,
        guard: Option<Box<Expr>>,
    },

    // --- Pattern-only intermediate syntax nodes (valid only when lowered into `RuleLhsAst` by `=>`) ---
    Pin(Ident),
    Rest(Option<Ident>),
    TupleParams(Vec<ParamAst>),
}

/// Surface rule left-hand side (`RuleLhs := ParamTuple | Pattern`).
#[derive(Clone, Debug, PartialEq)]
pub enum RuleLhsAst {
    Unary(PatAst),
    Tuple(Vec<ParamAst>),
}

/// Parameter entry inside `ParamTuple` (`Pattern (":" Expr)?`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamAst {
    pub pat: PatAst,
    pub kw_name: Option<Ident>,
    pub default: Option<Expr>,
    pub span: Span,
}

/// Surface pattern AST (`Pattern` in `SPEC.md` §8).
#[derive(Clone, Debug, PartialEq)]
pub struct PatAst {
    pub kind: PatAstKind,
    pub span: Span,
}

impl PatAst {
    #[inline]
    pub fn new(kind: PatAstKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatAstKind {
    /// `_` anonymous single-value wildcard (`Pat::Any`).
    Any,
    /// Bare `ident` pattern slot (`Pat::Var`).
    Var(String),
    /// `^ident` pinned outer lexical binding (`Pat::Pin`).
    Pin(Ident),
    Int(i64),
    BigInt(BigIntVal),
    Rational(BigRatVal),
    Float(f64),
    BigFloat(BigFloatVal),
    Bool(bool),
    Str(String),
    /// `..` or `..ident` multiset/list rest binder (`Pat::Rest`).
    Rest(Option<Ident>),
    /// Contextual `end` inside `Index` / `[...]` patterns (`HeadId::END`).
    End,
    /// Flattened `Add` pattern (`a + b`, `a - b`).
    Add(Vec<PatAst>),
    /// Flattened `Mul` pattern (`a * b`, `2x`, `a / b`).
    Mul(Vec<PatAst>),
    /// `base ^ exp` pattern.
    Pow(Box<PatAst>, Box<PatAst>),
    /// `head(p1, ..., k1: pk1, ...)` pattern.
    App {
        head: Ident,
        args: Vec<PatAst>,
        kwargs: Vec<(Ident, PatAst)>,
    },
    /// `target[idx1, ...]` pattern (`HeadId::INDEX`).
    Index {
        target: Box<PatAst>,
        args: Vec<PatAst>,
    },
    /// `[p1, p2, ...]` 1-based list pattern.
    List(Vec<PatAst>),
}

// ============================================================================
// Static Compile Errors & Warnings (Lexer + Parser + Scope/`^pin`/`_` Resolver)
// ============================================================================

/// Static compile-time warning (`SPEC.md` §2.6).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompileWarning {
    /// Unpinned pattern variable `name` on LHS of `=>` shadows an in-scope `sym name`.
    PatternShadowsSymbol {
        name: String,
        pat_span: Span,
        sym_span: Span,
    },
}

impl CompileWarning {
    pub fn span(&self) -> Span {
        match self {
            Self::PatternShadowsSymbol { pat_span, .. } => *pat_span,
        }
    }
}

impl fmt::Display for CompileWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PatternShadowsSymbol { name, .. } => write!(
                f,
                "unpinned pattern variable `{name}` shadows outer `sym {name}`; \
                 use `^{name}` to match the outer symbol, or rename the pattern slot"
            ),
        }
    }
}

/// Static compile-time error across Lexer, Pratt Parser, and Scope/Pin/`_` Resolver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompileError {
    Lex(LexError),
    UnexpectedToken {
        expected: &'static str,
        found: String,
        span: Span,
    },
    ImportNotSupportedYet {
        span: Span,
    },
    IntegerLiteralOverflow {
        span: Span,
    },
    DivisionByZeroInPattern {
        span: Span,
    },
    NestingTooDeep {
        span: Span,
    },
    ChainedRangeNotAllowed {
        span: Span,
    },
    ChainedComparisonNotAllowed {
        span: Span,
    },
    PositionalArgAfterKeyword {
        span: Span,
    },
    DuplicateKeywordArg {
        key: String,
        span: Span,
    },
    PositionalParamAfterDefault {
        span: Span,
    },
    DuplicateKeywordParam {
        key: String,
        span: Span,
    },
    DuplicateKeywordPat {
        key: String,
        span: Span,
    },
    InvalidPattern {
        reason: &'static str,
        span: Span,
    },
    PinOutsidePattern {
        name: String,
        span: Span,
    },
    RestOutsidePattern {
        span: Span,
    },
    RestOutsideAcOrList {
        span: Span,
    },
    MultipleRestInNode {
        span: Span,
    },
    TooManyPatternSlots {
        count: usize,
        max: usize,
        span: Span,
    },
    TupleOutsideRuleLhs {
        span: Span,
    },
    NestedPlaceholder {
        outer_call_span: Span,
        nested_span: Span,
    },
    BarePlaceholder {
        span: Span,
    },
    EndOutsideIndex {
        span: Span,
    },
    UndeclaredIdent {
        name: String,
        span: Span,
    },
    InvalidPatternHead {
        name: String,
        span: Span,
    },
    UnknownDomain {
        name: String,
        span: Span,
    },
    BlockMissingTailExpr {
        span: Span,
    },
    IfMissingElse {
        span: Span,
    },
}

impl CompileError {
    pub fn span(&self) -> Span {
        match self {
            Self::Lex(e) => e.span(),
            Self::UnexpectedToken { span, .. }
            | Self::ImportNotSupportedYet { span }
            | Self::IntegerLiteralOverflow { span }
            | Self::DivisionByZeroInPattern { span }
            | Self::NestingTooDeep { span }
            | Self::ChainedRangeNotAllowed { span }
            | Self::ChainedComparisonNotAllowed { span }
            | Self::PositionalArgAfterKeyword { span }
            | Self::DuplicateKeywordArg { span, .. }
            | Self::PositionalParamAfterDefault { span }
            | Self::DuplicateKeywordParam { span, .. }
            | Self::DuplicateKeywordPat { span, .. }
            | Self::InvalidPattern { span, .. }
            | Self::PinOutsidePattern { span, .. }
            | Self::RestOutsidePattern { span }
            | Self::RestOutsideAcOrList { span }
            | Self::MultipleRestInNode { span }
            | Self::TooManyPatternSlots { span, .. }
            | Self::TupleOutsideRuleLhs { span }
            | Self::BarePlaceholder { span }
            | Self::EndOutsideIndex { span }
            | Self::UndeclaredIdent { span, .. }
            | Self::InvalidPatternHead { span, .. }
            | Self::UnknownDomain { span, .. }
            | Self::BlockMissingTailExpr { span }
            | Self::IfMissingElse { span } => *span,
            Self::NestedPlaceholder { nested_span, .. } => *nested_span,
        }
    }

    /// Formats this error with `line:col` context against `source`.
    pub fn format_with_source(&self, source: &str) -> String {
        let (line, col) = self.span().line_col(source);
        format!("{line}:{col}: error: {self}")
    }
}

impl From<LexError> for CompileError {
    fn from(e: LexError) -> Self {
        Self::Lex(e)
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lex(e) => write!(f, "{e}"),
            Self::UnexpectedToken {
                expected, found, ..
            } => write!(f, "expected {expected}, found {found}"),
            Self::ImportNotSupportedYet { .. } => {
                write!(f, "`import` is reserved for multi-file modules (not yet implemented)")
            }
            Self::IntegerLiteralOverflow { .. } => {
                write!(f, "integer literal exceeds 64-bit signed integer range")
            }
            Self::NestingTooDeep { .. } => {
                write!(f, "expression is nested too deeply")
            }
            Self::DivisionByZeroInPattern { .. } => {
                write!(f, "division by zero in pattern literal")
            }
            Self::ChainedRangeNotAllowed { .. } => write!(
                f,
                "chained `a..b..c` range syntax is not supported; use `Range(start, stop, step: step)` instead"
            ),
            Self::ChainedComparisonNotAllowed { .. } => write!(
                f,
                "chained comparison operators are not supported; combine comparisons explicitly with `&&`"
            ),
            Self::PositionalArgAfterKeyword { .. } => write!(
                f,
                "positional argument cannot follow a named keyword argument"
            ),
            Self::DuplicateKeywordArg { key, .. } => {
                write!(f, "duplicate keyword argument `{key}`")
            }
            Self::PositionalParamAfterDefault { .. } => write!(
                f,
                "required positional parameter cannot follow an optional parameter with a default"
            ),
            Self::DuplicateKeywordParam { key, .. } => {
                write!(f, "duplicate parameter name `{key}` in parameter tuple")
            }
            Self::DuplicateKeywordPat { key, .. } => {
                write!(f, "duplicate keyword pattern `{key}`")
            }
            Self::InvalidPattern { reason, .. } => {
                write!(f, "invalid pattern on left-hand side of `=>`: {reason}")
            }
            Self::PinOutsidePattern { name, .. } => write!(
                f,
                "pinned binding `^{name}` is only valid inside a pattern on the left-hand side of `=>`"
            ),
            Self::RestOutsidePattern { .. } => write!(
                f,
                "`..` rest wildcard is only valid inside a pattern on the left-hand side of `=>`"
            ),
            Self::RestOutsideAcOrList { .. } => write!(
                f,
                "`..rest` wildcard is only valid directly inside `Add` (`+`), `Multiply` (`*`), or `List` (`[...]`) patterns"
            ),
            Self::MultipleRestInNode { .. } => write!(
                f,
                "at most one `..rest` wildcard is permitted in a single `Add`, `Multiply`, or `List` pattern"
            ),
            Self::TooManyPatternSlots { count, max, .. } => write!(
                f,
                "pattern binds {count} distinct variables, exceeding limit of {max}"
            ),
            Self::TupleOutsideRuleLhs { .. } => write!(
                f,
                "`(...)` parameter tuple is only valid before `=>`; use `[...]` to construct a `List`"
            ),
            Self::NestedPlaceholder { .. } => write!(
                f,
                "nested `_` placeholder inside a call that already contains `_` is not allowed; \
                 use an explicit `p => ...` rule, a `let` binding, or a helper function"
            ),
            Self::BarePlaceholder { .. } => write!(
                f,
                "bare `_` placeholder is only valid as a direct call argument (`f(_, b)`) or pattern wildcard (`_ => ...`); \
                 use an explicit `p => ...` rule instead"
            ),
            Self::EndOutsideIndex { .. } => write!(
                f,
                "`end` is only valid inside an indexing expression `target[...]`"
            ),
            Self::UndeclaredIdent { name, .. } => {
                write!(f, "undeclared identifier `{name}`")
            }
            Self::InvalidPatternHead { name, .. } => write!(
                f,
                "`{name}` cannot be used as a symbolic pattern head (expected a built-in head or declared `sym {name}`)"
            ),
            Self::UnknownDomain { name, .. } => write!(
                f,
                "unknown symbol domain `{name}` (expected `Complex`, `Real`, `Positive`, or `Integer`)"
            ),
            Self::BlockMissingTailExpr { .. } => write!(
                f,
                "`{{ ... }}` block expression must end with a value expression"
            ),
            Self::IfMissingElse { .. } => write!(
                f,
                "`if` expression requires an `else` branch so both branches produce a value"
            ),
        }
    }
}

impl std::error::Error for CompileError {}

/// Formats a compiler or runtime diagnostic in standard `<source_name>:<line>:<col>: <level>: <msg>`
/// form along with the offending source line and caret underline (`SPEC.md` §9).
pub fn format_diagnostic(
    source_name: &str,
    source: &str,
    span: Option<Span>,
    level: &str,
    message: &dyn fmt::Display,
) -> String {
    let Some(sp) = span else {
        return format!("{source_name}: {level}: {message}");
    };

    let (line_no, col_no) = sp.line_col(source);
    let header = format!("{source_name}:{line_no}:{col_no}: {level}: {message}");

    let line_str = source.lines().nth(line_no.saturating_sub(1)).unwrap_or("");
    // Expand tabs to 4 spaces in both snippet and caret column so carets always align visually:
    let mut display_line = String::with_capacity(line_str.len());
    let mut visual_col0 = 0usize;
    for (char_idx, ch) in line_str.chars().enumerate() {
        if char_idx + 1 < col_no {
            visual_col0 += if ch == '\t' { 4 } else { 1 };
        }
        if ch == '\t' {
            display_line.push_str("    ");
        } else {
            display_line.push(ch);
        }
    }
    let line_char_len = line_str.chars().count();
    if col_no > line_char_len + 1 {
        visual_col0 = display_line.chars().count();
    }

    let clamped_start = sp.start.min(source.len());
    let clamped_end = sp.end.min(source.len()).max(clamped_start);
    let span_slice = &source[clamped_start..clamped_end];
    let first_line_slice = span_slice.split('\n').next().unwrap_or("");
    let mut caret_width = 0usize;
    for ch in first_line_slice.chars() {
        caret_width += if ch == '\t' { 4 } else { 1 };
    }
    let caret_width = caret_width.max(1);

    let gutter_num = line_no.to_string();
    let pad = " ".repeat(gutter_num.len());
    let caret_pad = " ".repeat(visual_col0);
    let carets = "^".repeat(caret_width);

    format!("{header}\n {gutter_num} | {display_line}\n {pad} | {caret_pad}{carets}")
}
