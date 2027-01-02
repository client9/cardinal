//! Stage 3 Pratt Parser for Cardinal v0.4 (`SPEC.md` §2, §3, §4.2, §6 & §8).
//!
//! Operator precedence (tightest to loosest):
//! 1. Postfix (`f(...)`, `xs[...]`, `e.field`)
//! 2. Power (`^`, right-associative, exponent is `UnaryExpr`)
//! 3. Numeric coefficient juxtaposition (`2x`, `3sin(x)^2`, `2(x + 1)` — zero whitespace before `IDENT` or `(`)
//! 4. Prefix unary (`-`, `!`)
//! 5. Multiplicative (`*`, `/`, left-associative)
//! 6. Additive (`+`, `-`, left-associative)
//! 7. Inclusive range (`a..b`, non-associative, looser than `+`/`-`)
//! 8. Comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`, non-associative)
//! 9. Logical AND (`&&`, left-associative)
//! 10. Logical OR (`||`, left-associative)
//! 11. Strict unary pipe (`|`, left-associative)
//! 12. First-class rule (`lhs => body (where OrExpr)?`, right-associative)

use std::collections::HashSet;

use crate::ast::{
    BinaryOp, Block, CallArg, CompileError, ElseBranch, Expr, ExprKind, FnDecl, FnDef, Ident,
    Module, ParamAst, PatAst, PatAstKind, RuleLhsAst, Stmt, SymBind, UnaryOp,
};
use crate::bignum::{self, ExactOwned, InexactOwned, NumRef};
use crate::lexer::{tokenize, Span, Token, TokenKind};
use crate::stack::{stack_exhausted, with_large_stack, MAX_NESTING_DEPTH};
use crate::BigIntVal;

// Binding power levels
const BP_NONE: u8 = 0;
const BP_PIPE: u8 = 2;
const BP_OR: u8 = 4;
const BP_AND: u8 = 6;
const BP_CMP: u8 = 8;
const BP_RANGE: u8 = 10;
const BP_ADD: u8 = 12;
const BP_MUL: u8 = 14;
const BP_UNARY: u8 = 16;
const BP_JUXT: u8 = 18;
const BP_POW: u8 = 20;
const BP_POSTFIX: u8 = 22;

/// Parses a complete Cardinal source module (`Module := Stmt*`).
pub fn parse_module(source: &str) -> Result<Module, CompileError> {
    with_large_stack(|| {
        let tokens = tokenize(source)?;
        let mut parser = Parser::new(tokens);
        parser.parse_module_inner()
    })
}

/// Parses a single standalone Cardinal expression (requiring full consumption up to `Eof`).
pub fn parse_expr(source: &str) -> Result<Expr, CompileError> {
    with_large_stack(|| {
        let tokens = tokenize(source)?;
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr_bp(BP_NONE)?;
        parser.expect_kind(&TokenKind::Eof, "end of expression")?;
        Ok(expr)
    })
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Nesting depth inside `(...)` or `[...]` (reset to `0` inside `{ ... }` blocks).
    bracket_depth: usize,
    /// Current recursion depth of nested expressions (bounded by `MAX_NESTING_DEPTH`).
    nesting_depth: usize,
    /// Positions of `piecewise(` calls already found not to use the `[guard => value]` syntax, so that
    /// rewinding does not probe nested calls again (which would double the work at every level).
    plain_piecewise_calls: HashSet<usize>,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            bracket_depth: 0,
            nesting_depth: 0,
            plain_piecewise_calls: HashSet::new(),
        }
    }

    #[inline]
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> &Token {
        &self.tokens[(self.pos + offset).min(self.tokens.len() - 1)]
    }

    #[inline]
    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    #[inline]
    fn at(&self, kind: &TokenKind) -> bool {
        &self.peek().kind == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> Option<Token> {
        if self.at(kind) {
            Some(self.advance())
        } else {
            None
        }
    }

    fn expect_kind(&mut self, kind: &TokenKind, expected: &'static str) -> Result<Token, CompileError> {
        if self.at(kind) {
            Ok(self.advance())
        } else {
            let tok = self.peek();
            Err(CompileError::UnexpectedToken {
                expected,
                found: tok.kind.description().to_string(),
                span: tok.span,
            })
        }
    }

    fn expect_ident(&mut self, expected: &'static str) -> Result<Ident, CompileError> {
        let tok = self.peek().clone();
        if let TokenKind::Ident(name) = tok.kind {
            self.advance();
            Ok(Ident::new(name, tok.span))
        } else {
            Err(CompileError::UnexpectedToken {
                expected,
                found: tok.kind.description().to_string(),
                span: tok.span,
            })
        }
    }

    /// Runs one level of recursive descent, rejecting source nested beyond `MAX_NESTING_DEPTH`.
    fn with_nesting<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, CompileError>,
    ) -> Result<T, CompileError> {
        if self.nesting_depth >= MAX_NESTING_DEPTH || stack_exhausted() {
            return Err(CompileError::NestingTooDeep {
                span: self.peek().span,
            });
        }
        self.nesting_depth += 1;
        let res = f(self);
        self.nesting_depth -= 1;
        res
    }

    fn with_bracket<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, CompileError>,
    ) -> Result<T, CompileError> {
        self.bracket_depth += 1;
        let res = f(self);
        self.bracket_depth -= 1;
        res
    }

    // ========================================================================
    // Module, Statements & Blocks
    // ========================================================================

    fn parse_module_inner(&mut self) -> Result<Module, CompileError> {
        let start = self.peek().span.start;
        let mut stmts = Vec::new();
        while !self.at(&TokenKind::Eof) {
            // Skip any extra semicolons
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let stmt = self.parse_stmt()?;
            stmts.push(stmt);
            // Enforce statement separator (`;`, newline before next token, or `Eof`).
            if !self.at(&TokenKind::Eof) {
                let ate_semi = self.eat(&TokenKind::Semi).is_some();
                if !ate_semi && !self.peek().had_newline_before {
                    let tok = self.peek();
                    return Err(CompileError::UnexpectedToken {
                        expected: "`;` or newline between statements",
                        found: tok.kind.description().to_string(),
                        span: tok.span,
                    });
                }
            }
        }
        let end = stmts.last().map_or(start, |s| s.span().end);
        Ok(Module {
            stmts,
            span: Span::new(start, end),
        })
    }

    fn parse_block(&mut self) -> Result<Block, CompileError> {
        let open = self.expect_kind(&TokenKind::LBrace, "`{`")?;
        let saved_depth = self.bracket_depth;
        self.bracket_depth = 0;

        let res = (|| {
            let mut stmts = Vec::new();
            let mut tail: Option<Box<Expr>> = None;

            while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                if self.eat(&TokenKind::Semi).is_some() {
                    continue;
                }
                let mut stmt = self.parse_stmt()?;
                let ate_semi = self.eat(&TokenKind::Semi).is_some();
                if let Stmt::Expr {
                    has_semi, span, ..
                } = &mut stmt
                {
                    if ate_semi {
                        *has_semi = true;
                        *span = Span::new(span.start, self.tokens[self.pos.saturating_sub(1)].span.end);
                    }
                }

                if self.at(&TokenKind::RBrace) {
                    if let Stmt::Expr {
                        expr,
                        has_semi: false,
                        ..
                    } = stmt
                    {
                        tail = Some(Box::new(expr));
                    } else {
                        stmts.push(stmt);
                    }
                    break;
                }

                if !ate_semi && !self.peek().had_newline_before {
                    let tok = self.peek();
                    return Err(CompileError::UnexpectedToken {
                        expected: "`;`, newline, or `}`",
                        found: tok.kind.description().to_string(),
                        span: tok.span,
                    });
                }
                stmts.push(stmt);
            }

            let close = self.expect_kind(&TokenKind::RBrace, "`}`")?;
            Ok(Block {
                stmts,
                tail,
                span: open.span.merge(close.span),
            })
        })();

        self.bracket_depth = saved_depth;
        res
    }

    fn parse_stmt(&mut self) -> Result<Stmt, CompileError> {
        match &self.peek().kind {
            TokenKind::Let => self.parse_let_decl(),
            TokenKind::Sym => self.parse_sym_decl(),
            TokenKind::Fn => self.parse_fn_decl(false, self.peek().span),
            TokenKind::Pub => {
                let pub_tok = self.advance();
                self.parse_fn_decl(true, pub_tok.span)
            }
            _ => {
                let expr = self.parse_expr_bp(BP_NONE)?;
                let span = expr.span;
                Ok(Stmt::Expr {
                    expr,
                    has_semi: false,
                    span,
                })
            }
        }
    }

    fn parse_let_decl(&mut self) -> Result<Stmt, CompileError> {
        let let_tok = self.expect_kind(&TokenKind::Let, "`let`")?;
        let name = self.expect_ident("variable name after `let`")?;
        self.expect_kind(&TokenKind::Eq, "`=` after variable name")?;
        let value = self.parse_expr_bp(BP_NONE)?;
        let span = let_tok.span.merge(value.span);
        Ok(Stmt::Let { name, value, span })
    }

    fn parse_sym_decl(&mut self) -> Result<Stmt, CompileError> {
        let sym_tok = self.expect_kind(&TokenKind::Sym, "`sym`")?;
        let mut bindings = Vec::new();
        loop {
            let name = self.expect_ident("symbol name in `sym` declaration")?;
            let (domain, end_span) = if self.eat(&TokenKind::Colon).is_some() {
                let dom = self.expect_ident("domain name after `:`")?;
                let sp = dom.span;
                (Some(dom), sp)
            } else {
                let sp = name.span;
                (None, sp)
            };
            bindings.push(SymBind {
                span: name.span.merge(end_span),
                name,
                domain,
            });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let span = sym_tok.span.merge(bindings.last().unwrap().span);
        Ok(Stmt::Sym { bindings, span })
    }

    fn parse_fn_decl(&mut self, is_pub: bool, start_span: Span) -> Result<Stmt, CompileError> {
        let fn_tok = self.expect_kind(&TokenKind::Fn, "`fn`")?;
        let begin = if is_pub { start_span } else { fn_tok.span };
        let name = self.expect_ident("function name after `fn`")?;

        if self.at(&TokenKind::LParen) {
            let (params, _) = self.parse_explicit_param_tuple()?;
            self.expect_kind(&TokenKind::FatArrow, "`=>` after function parameter list")?;
            let (body, guard, end_span) = self.parse_rule_body()?;
            Ok(Stmt::Fn(FnDecl {
                is_pub,
                name,
                def: FnDef::SingleClause {
                    params,
                    body: Box::new(body),
                    guard: guard.map(Box::new),
                },
                span: begin.merge(end_span),
            }))
        } else if self.eat(&TokenKind::Eq).is_some() {
            let expr = self.parse_expr_bp(BP_NONE)?;
            let span = begin.merge(expr.span);
            Ok(Stmt::Fn(FnDecl {
                is_pub,
                name,
                def: FnDef::Expr(Box::new(expr)),
                span,
            }))
        } else {
            let tok = self.peek();
            Err(CompileError::UnexpectedToken {
                expected: "`(` or `=` after function name",
                found: tok.kind.description().to_string(),
                span: tok.span,
            })
        }
    }

    fn parse_explicit_param_tuple(&mut self) -> Result<(Vec<ParamAst>, Span), CompileError> {
        let open = self.expect_kind(&TokenKind::LParen, "`(`")?;
        let (params, close_span) = self.with_bracket(|p| {
            let mut params = Vec::new();
            while !p.at(&TokenKind::RParen) && !p.at(&TokenKind::Eof) {
                let pat_expr = p.parse_expr_bp(BP_NONE)?;
                let pat = expr_to_pat(pat_expr)?;
                let (kw_name, default, param_span) = if p.eat(&TokenKind::Colon).is_some() {
                    let def = p.parse_expr_bp(BP_NONE)?;
                    let kw = match &pat.kind {
                        PatAstKind::Var(v) => Some(Ident::new(v.clone(), pat.span)),
                        _ => None,
                    };
                    let sp = pat.span.merge(def.span);
                    (kw, Some(def), sp)
                } else {
                    (None, None, pat.span)
                };
                params.push(ParamAst {
                    pat,
                    kw_name,
                    default,
                    span: param_span,
                });
                if p.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            let close = p.expect_kind(&TokenKind::RParen, "`)`")?;
            Ok((params, close.span))
        })?;
        validate_param_tuple(&params)?;
        Ok((params, open.span.merge(close_span)))
    }

    fn parse_rule_body(&mut self) -> Result<(Expr, Option<Expr>, Span), CompileError> {
        let body = self.parse_expr_bp(BP_NONE)?;
        if self.eat(&TokenKind::Where).is_some() {
            let guard = self.parse_expr_bp(BP_OR)?;
            let end_span = guard.span;
            Ok((body, Some(guard), end_span))
        } else {
            let end_span = body.span;
            Ok((body, None, end_span))
        }
    }

    // ========================================================================
    // Pratt Expression Parser (EBNF v0.4)
    // ========================================================================

    fn parse_expr_bp(&mut self, min_bp: u8) -> Result<Expr, CompileError> {
        self.with_nesting(|p| p.parse_expr_bp_inner(min_bp))
    }

    fn parse_expr_bp_inner(&mut self, min_bp: u8) -> Result<Expr, CompileError> {
        let mut lhs = self.parse_prefix()?;

        loop {
            let tok = self.peek();

            // At statement level (outside `(...)` and `[...]`), a newline before tokens that
            // can begin a new statement ends the current expression rather than continuing as
            // postfix/infix.
            if self.bracket_depth == 0
                && tok.had_newline_before
                && matches!(
                    tok.kind,
                    TokenKind::LParen
                        | TokenKind::LBracket
                        | TokenKind::Minus
                        | TokenKind::Caret
                        | TokenKind::DotDot
                )
            {
                break;
            }

            // 1. Postfix operators: `(...)`, `[...]`, `.field`
            match &tok.kind {
                TokenKind::LParen if BP_POSTFIX >= min_bp => {
                    lhs = self.parse_call_suffix(lhs)?;
                    continue;
                }
                TokenKind::LBracket if BP_POSTFIX >= min_bp => {
                    lhs = self.parse_index_suffix(lhs)?;
                    continue;
                }
                TokenKind::Dot if BP_POSTFIX >= min_bp => {
                    self.advance(); // '.'
                    let field = self.expect_ident("field name after `.`")?;
                    let span = lhs.span.merge(field.span);
                    lhs = Expr::new(
                        ExprKind::Field {
                            target: Box::new(lhs),
                            field,
                        },
                        span,
                    );
                    continue;
                }
                _ => {}
            }

            // 2. Right-associative `=>` rule operator (lowest precedence)
            if tok.kind == TokenKind::FatArrow {
                if min_bp > BP_NONE {
                    break;
                }
                let lhs_span = lhs.span;
                let rule_lhs = expr_to_rule_lhs(lhs)?;
                self.advance(); // '=>'
                let (body, guard, end_span) = self.parse_rule_body()?;
                lhs = Expr::new(
                    ExprKind::Rule {
                        lhs: rule_lhs,
                        body: Box::new(body),
                        guard: guard.map(Box::new),
                    },
                    lhs_span.merge(end_span),
                );
                continue;
            }

            // 3. Binary infix operators
            let Some((op, l_bp, r_bp)) = infix_binding_power(&tok.kind) else {
                break;
            };
            if l_bp < min_bp {
                break;
            }

            let op_tok = self.advance();
            let rhs = self.parse_expr_bp(r_bp)?;
            let span = lhs.span.merge(rhs.span);

            // Reject non-associative chaining on `..` and comparisons (`SPEC.md` §4.2 & §8)
            if op == BinaryOp::Range && self.at(&TokenKind::DotDot) {
                let second_dots = self.peek().span;
                return Err(CompileError::ChainedRangeNotAllowed {
                    span: op_tok.span.merge(second_dots),
                });
            }
            if is_comparison_op(op)
                && infix_binding_power(&self.peek().kind)
                    .is_some_and(|(next_op, _, _)| is_comparison_op(next_op))
            {
                let next_span = self.peek().span;
                return Err(CompileError::ChainedComparisonNotAllowed {
                    span: op_tok.span.merge(next_span),
                });
            }

            lhs = Expr::new(
                ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            );
        }

        Ok(lhs)
    }

    fn parse_prefix(&mut self) -> Result<Expr, CompileError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Int(raw) => {
                self.advance();
                let kind = match i64::try_from(raw) {
                    Ok(n) => ExprKind::Int(n),
                    Err(_) => ExprKind::BigInt(BigIntVal::from_u128(raw)),
                };
                let num_expr = Expr::new(kind, tok.span);
                self.maybe_parse_juxtaposition(num_expr)
            }
            TokenKind::BigInt(digits) => {
                self.advance();
                let bi = BigIntVal::parse_decimal(&digits)
                    .ok_or(CompileError::IntegerLiteralOverflow { span: tok.span })?;
                let num_expr = Expr::new(ExprKind::BigInt(bi), tok.span);
                self.maybe_parse_juxtaposition(num_expr)
            }
            TokenKind::Float(v) => {
                self.advance();
                let num_expr = Expr::new(ExprKind::Float(v), tok.span);
                self.maybe_parse_juxtaposition(num_expr)
            }
            TokenKind::BigFloat { raw, bits } => {
                self.advance();
                let bf = crate::bignum::parse_decimal_bigfloat(&raw, bits)
                    .map_err(|_| CompileError::IntegerLiteralOverflow { span: tok.span })?;
                let num_expr = Expr::new(ExprKind::BigFloat(bf), tok.span);
                self.maybe_parse_juxtaposition(num_expr)
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr::new(ExprKind::Bool(true), tok.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr::new(ExprKind::Bool(false), tok.span))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expr::new(ExprKind::Str(s), tok.span))
            }
            TokenKind::End => {
                self.advance();
                Ok(Expr::new(ExprKind::End, tok.span))
            }
            TokenKind::Underscore => {
                self.advance();
                Ok(Expr::new(ExprKind::Placeholder, tok.span))
            }
            TokenKind::Ident(name) => {
                self.advance();
                Ok(Expr::new(ExprKind::Ident(name), tok.span))
            }
            TokenKind::Minus => {
                self.advance();
                // Special-case exact `i64::MIN` (`-9223372036854775808`) when not followed by
                // tighter `^` or juxtaposition (`-2^2` MUST remain `-(2^2) = -4`).
                if let TokenKind::Int(9_223_372_036_854_775_808) = self.peek().kind {
                    let next_after = self.peek_at(1);
                    let tighter_follows = next_after.kind == TokenKind::Caret
                        || (next_after.adjacent_to_prev
                            && matches!(
                                next_after.kind,
                                TokenKind::Ident(_) | TokenKind::LParen
                            ));
                    if !tighter_follows {
                        let int_tok = self.advance();
                        return Ok(Expr::new(
                            ExprKind::Int(i64::MIN),
                            tok.span.merge(int_tok.span),
                        ));
                    }
                }
                let operand = self.parse_expr_bp(BP_UNARY)?;
                let span = tok.span.merge(operand.span);
                Ok(Expr::new(
                    ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(operand),
                    },
                    span,
                ))
            }
            TokenKind::Bang => {
                self.advance();
                let operand = self.parse_expr_bp(BP_UNARY)?;
                let span = tok.span.merge(operand.span);
                Ok(Expr::new(
                    ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(operand),
                    },
                    span,
                ))
            }
            TokenKind::Caret => {
                // Pattern pin `^ident` (valid on LHS of `=>`; rejected in expression position by resolver)
                self.advance();
                let ident = self.expect_ident("identifier after `^` pin")?;
                let span = tok.span.merge(ident.span);
                Ok(Expr::new(ExprKind::Pin(ident), span))
            }
            TokenKind::DotDot => {
                // Pattern rest `..` or `..ident` (valid on LHS of `=>`; rejected in expression position by resolver)
                self.advance();
                if !self.peek().had_newline_before {
                    if let TokenKind::Ident(name) = self.peek().kind.clone() {
                        let id_tok = self.advance();
                        let span = tok.span.merge(id_tok.span);
                        return Ok(Expr::new(
                            ExprKind::Rest(Some(Ident::new(name, id_tok.span))),
                            span,
                        ));
                    }
                }
                Ok(Expr::new(ExprKind::Rest(None), tok.span))
            }
            TokenKind::LParen => self.parse_paren_or_param_tuple(),
            TokenKind::LBracket => self.parse_list_literal(),
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                let span = block.span;
                Ok(Expr::new(ExprKind::Block(block), span))
            }
            TokenKind::If => self.parse_if_expr(),
            _ => Err(CompileError::UnexpectedToken {
                expected: "expression",
                found: tok.kind.description().to_string(),
                span: tok.span,
            }),
        }
    }

    /// Safe numeric coefficient juxtaposition (`SPEC.md` §3.4):
    /// Triggers ONLY when a numeric literal has zero intervening whitespace/comments before `IDENT` or `(`.
    fn maybe_parse_juxtaposition(&mut self, num_expr: Expr) -> Result<Expr, CompileError> {
        let next = self.peek();
        if next.adjacent_to_prev && matches!(next.kind, TokenKind::Ident(_) | TokenKind::LParen) {
            let rhs = self.parse_expr_bp(BP_JUXT)?;
            let span = num_expr.span.merge(rhs.span);
            Ok(Expr::new(
                ExprKind::Binary {
                    op: BinaryOp::Mul,
                    lhs: Box::new(num_expr),
                    rhs: Box::new(rhs),
                },
                span,
            ))
        } else {
            Ok(num_expr)
        }
    }

    fn parse_paren_or_param_tuple(&mut self) -> Result<Expr, CompileError> {
        let open = self.expect_kind(&TokenKind::LParen, "`(`")?;
        self.with_bracket(|p| {
            // Empty `()` parameter tuple
            if let Some(close) = p.eat(&TokenKind::RParen) {
                return Ok(Expr::new(
                    ExprKind::TupleParams(Vec::new()),
                    open.span.merge(close.span),
                ));
            }

            let first = p.parse_expr_bp(BP_NONE)?;

            // Single parenthesized expression `(expr)` (or unary `(pat) => ...`)
            if let Some(close) = p.eat(&TokenKind::RParen) {
                return Ok(Expr::new(
                    ExprKind::Group(Box::new(first)),
                    open.span.merge(close.span),
                ));
            }

            // Otherwise, must be a `ParamTuple`: `(p1: def1, ...)` or `(p1, p2, ...)`
            let first_pat = expr_to_pat(first)?;
            let mut params = Vec::new();
            let (kw0, def0, sp0) = if p.eat(&TokenKind::Colon).is_some() {
                let def = p.parse_expr_bp(BP_NONE)?;
                let kw = match &first_pat.kind {
                    PatAstKind::Var(v) => Some(Ident::new(v.clone(), first_pat.span)),
                    _ => None,
                };
                let sp = first_pat.span.merge(def.span);
                (kw, Some(def), sp)
            } else {
                (None, None, first_pat.span)
            };
            params.push(ParamAst {
                pat: first_pat,
                kw_name: kw0,
                default: def0,
                span: sp0,
            });

            while p.eat(&TokenKind::Comma).is_some() {
                if p.at(&TokenKind::RParen) {
                    break;
                }
                let item_expr = p.parse_expr_bp(BP_NONE)?;
                let item_pat = expr_to_pat(item_expr)?;
                let (kw, def, sp) = if p.eat(&TokenKind::Colon).is_some() {
                    let d = p.parse_expr_bp(BP_NONE)?;
                    let k = match &item_pat.kind {
                        PatAstKind::Var(v) => Some(Ident::new(v.clone(), item_pat.span)),
                        _ => None,
                    };
                    let s = item_pat.span.merge(d.span);
                    (k, Some(d), s)
                } else {
                    (None, None, item_pat.span)
                };
                params.push(ParamAst {
                    pat: item_pat,
                    kw_name: kw,
                    default: def,
                    span: sp,
                });
            }

            let close = p.expect_kind(&TokenKind::RParen, "`)` or `,`")?;
            validate_param_tuple(&params)?;
            Ok(Expr::new(
                ExprKind::TupleParams(params),
                open.span.merge(close.span),
            ))
        })
    }

    fn parse_list_literal(&mut self) -> Result<Expr, CompileError> {
        let open = self.expect_kind(&TokenKind::LBracket, "`[`")?;
        self.with_bracket(|p| {
            let mut items = Vec::new();
            while !p.at(&TokenKind::RBracket) && !p.at(&TokenKind::Eof) {
                items.push(p.parse_expr_bp(BP_NONE)?);
                if p.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            let close = p.expect_kind(&TokenKind::RBracket, "`]`")?;
            Ok(Expr::new(
                ExprKind::List(items),
                open.span.merge(close.span),
            ))
        })
    }

    fn parse_if_expr(&mut self) -> Result<Expr, CompileError> {
        self.with_nesting(Self::parse_if_expr_inner)
    }

    fn parse_if_expr_inner(&mut self) -> Result<Expr, CompileError> {
        let if_tok = self.expect_kind(&TokenKind::If, "`if`")?;
        let cond = self.parse_expr_bp(BP_NONE)?;
        let then_block = self.parse_block()?;
        let mut end_span = then_block.span;
        let else_branch = if self.eat(&TokenKind::Else).is_some() {
            if self.at(&TokenKind::If) {
                let elif = self.parse_if_expr()?;
                end_span = elif.span;
                Some(ElseBranch::If(Box::new(elif)))
            } else {
                let eb = self.parse_block()?;
                end_span = eb.span;
                Some(ElseBranch::Block(eb))
            }
        } else {
            None
        };
        Ok(Expr::new(
            ExprKind::If {
                cond: Box::new(cond),
                then_block,
                else_branch,
            },
            if_tok.span.merge(end_span),
        ))
    }

    fn parse_call_suffix(&mut self, callee: Expr) -> Result<Expr, CompileError> {
        // Check for inline `piecewise([ guard_1 => val_1, ... ])` (`SPEC.md` §6) so branch guards
        // parse as full expressions (including `<`, `==`, `&&`, `Ge(x, 0)`) in enclosing scope!
        if matches!(&callee.kind, ExprKind::Ident(name) if name == "piecewise")
            && self.peek().kind == TokenKind::LParen
            && self.peek_at(1).kind == TokenKind::LBracket
        {
            if let Some(pw_expr) = self.try_parse_piecewise_call(&callee)? {
                return Ok(pw_expr);
            }
        }

        let _open = self.expect_kind(&TokenKind::LParen, "`(`")?;
        self.with_bracket(|p| {
            let mut args = Vec::new();
            let mut seen_kw = false;
            let mut kw_names = HashSet::new();

            while !p.at(&TokenKind::RParen) && !p.at(&TokenKind::Eof) {
                let is_named = matches!(p.peek().kind, TokenKind::Ident(_))
                    && p.peek_at(1).kind == TokenKind::Colon;

                if is_named {
                    seen_kw = true;
                    let key_ident = p.expect_ident("keyword argument name")?;
                    p.expect_kind(&TokenKind::Colon, "`:`")?;
                    if !kw_names.insert(key_ident.name.clone()) {
                        return Err(CompileError::DuplicateKeywordArg {
                            key: key_ident.name,
                            span: key_ident.span,
                        });
                    }
                    let val = p.parse_expr_bp(BP_NONE)?;
                    let sp = key_ident.span.merge(val.span);
                    args.push(CallArg {
                        name: Some(key_ident),
                        value: val,
                        span: sp,
                    });
                } else {
                    let val = p.parse_expr_bp(BP_NONE)?;
                    if seen_kw {
                        return Err(CompileError::PositionalArgAfterKeyword { span: val.span });
                    }
                    let sp = val.span;
                    args.push(CallArg {
                        name: None,
                        value: val,
                        span: sp,
                    });
                }

                if p.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }

            let close = p.expect_kind(&TokenKind::RParen, "`)`")?;
            let span = callee.span.merge(close.span);
            Ok(Expr::new(
                ExprKind::Call {
                    callee: Box::new(callee),
                    args,
                },
                span,
            ))
        })
    }

    fn try_parse_piecewise_call(&mut self, callee: &Expr) -> Result<Option<Expr>, CompileError> {
        let saved_pos = self.pos;
        let saved_depth = self.bracket_depth;
        if self.plain_piecewise_calls.contains(&saved_pos) {
            return Ok(None);
        }

        self.advance(); // '('
        self.advance(); // '['
        self.bracket_depth += 2;

        // Empty `piecewise([])` -> let runtime report empty piecewise domain error via Piecewise([])
        if self.at(&TokenKind::RBracket) && self.peek_at(1).kind == TokenKind::RParen {
            self.advance(); // ']'
            let close = self.advance(); // ')'
            self.bracket_depth = saved_depth;
            return Ok(Some(Expr::new(
                ExprKind::Piecewise(Vec::new()),
                callee.span.merge(close.span),
            )));
        }

        // Probe first element: if it isn't `cond => val`, rewind and parse as normal `Call` (e.g. `piecewise([[c, v]])`).
        let first_cond = match self.parse_expr_bp(BP_PIPE) {
            Ok(e) => e,
            Err(_) => {
                self.pos = saved_pos;
                self.bracket_depth = saved_depth;
                self.plain_piecewise_calls.insert(saved_pos);
                return Ok(None);
            }
        };
        if self.eat(&TokenKind::FatArrow).is_none() {
            self.pos = saved_pos;
            self.bracket_depth = saved_depth;
            self.plain_piecewise_calls.insert(saved_pos);
            return Ok(None);
        }

        // Committed to `piecewise([ guard => val, ... ])` syntax!
        let res = (|| {
            let first_val = self.parse_expr_bp(BP_NONE)?;
            let mut arms = vec![(first_cond, first_val)];

            while self.eat(&TokenKind::Comma).is_some() {
                if self.at(&TokenKind::RBracket) {
                    break;
                }
                let cond = self.parse_expr_bp(BP_PIPE)?;
                self.expect_kind(&TokenKind::FatArrow, "`=>` in `piecewise` branch")?;
                let val = self.parse_expr_bp(BP_NONE)?;
                arms.push((cond, val));
            }

            self.expect_kind(&TokenKind::RBracket, "`]` closing `piecewise` branch list")?;
            let close = self.expect_kind(&TokenKind::RParen, "`)` closing `piecewise(...)`")?;
            Ok(Some(Expr::new(
                ExprKind::Piecewise(arms),
                callee.span.merge(close.span),
            )))
        })();

        self.bracket_depth = saved_depth;
        res
    }

    fn parse_index_suffix(&mut self, target: Expr) -> Result<Expr, CompileError> {
        let open = self.expect_kind(&TokenKind::LBracket, "`[`")?;
        self.with_bracket(|p| {
            if p.at(&TokenKind::RBracket) {
                return Err(CompileError::UnexpectedToken {
                    expected: "at least one index expression inside `[...]`",
                    found: "`]`".to_string(),
                    span: open.span.merge(p.peek().span),
                });
            }
            let mut args = Vec::new();
            while !p.at(&TokenKind::RBracket) && !p.at(&TokenKind::Eof) {
                args.push(p.parse_expr_bp(BP_NONE)?);
                if p.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            let close = p.expect_kind(&TokenKind::RBracket, "`]`")?;
            let span = target.span.merge(close.span);
            Ok(Expr::new(
                ExprKind::Index {
                    target: Box::new(target),
                    args,
                },
                span,
            ))
        })
    }
}

// ============================================================================
// Precedence Helpers & AST-to-Pattern Conversion (`SPEC.md` §2.6 & §8)
// ============================================================================

#[inline]
fn is_comparison_op(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

fn infix_binding_power(kind: &TokenKind) -> Option<(BinaryOp, u8, u8)> {
    match kind {
        TokenKind::Pipe => Some((BinaryOp::Pipe, BP_PIPE, BP_PIPE + 1)),
        TokenKind::OrOr => Some((BinaryOp::Or, BP_OR, BP_OR + 1)),
        TokenKind::AndAnd => Some((BinaryOp::And, BP_AND, BP_AND + 1)),
        TokenKind::EqEq => Some((BinaryOp::Eq, BP_CMP, BP_CMP + 1)),
        TokenKind::BangEq => Some((BinaryOp::Ne, BP_CMP, BP_CMP + 1)),
        TokenKind::Lt => Some((BinaryOp::Lt, BP_CMP, BP_CMP + 1)),
        TokenKind::Le => Some((BinaryOp::Le, BP_CMP, BP_CMP + 1)),
        TokenKind::Gt => Some((BinaryOp::Gt, BP_CMP, BP_CMP + 1)),
        TokenKind::Ge => Some((BinaryOp::Ge, BP_CMP, BP_CMP + 1)),
        TokenKind::DotDot => Some((BinaryOp::Range, BP_RANGE, BP_RANGE + 1)),
        TokenKind::Plus => Some((BinaryOp::Add, BP_ADD, BP_ADD + 1)),
        TokenKind::Minus => Some((BinaryOp::Sub, BP_ADD, BP_ADD + 1)),
        TokenKind::Star => Some((BinaryOp::Mul, BP_MUL, BP_MUL + 1)),
        TokenKind::Slash => Some((BinaryOp::Div, BP_MUL, BP_MUL + 1)),
        // `^` is right-associative, and its RHS accepts prefix unary operators (`x ^ -1`, `e ^ -2x`).
        TokenKind::Caret => Some((BinaryOp::Pow, BP_POW, BP_UNARY)),
        _ => None,
    }
}

fn validate_param_tuple(params: &[ParamAst]) -> Result<(), CompileError> {
    let mut seen_default = false;
    let mut seen_keys = HashSet::new();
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
    }
    Ok(())
}

fn expr_to_rule_lhs(expr: Expr) -> Result<RuleLhsAst, CompileError> {
    match expr.kind {
        ExprKind::TupleParams(params) => {
            validate_param_tuple(&params)?;
            Ok(RuleLhsAst::Tuple(params))
        }
        _ => Ok(RuleLhsAst::Unary(expr_to_pat(expr)?)),
    }
}

fn flatten_add_pat(pat: PatAst, out: &mut Vec<PatAst>) {
    match pat.kind {
        PatAstKind::Add(items) => out.extend(items),
        _ => out.push(pat),
    }
}

fn flatten_mul_pat(pat: PatAst, out: &mut Vec<PatAst>) {
    match pat.kind {
        PatAstKind::Mul(items) => out.extend(items),
        _ => out.push(pat),
    }
}

fn negate_pat(pat: PatAst, full_span: Span) -> Result<PatAst, CompileError> {
    match pat.kind {
        PatAstKind::Int(n) => match n.checked_neg() {
            Some(neg) => Ok(PatAst::new(PatAstKind::Int(neg), full_span)),
            None => Ok(PatAst::new(
                PatAstKind::BigInt(BigIntVal::from_i128(-(n as i128))),
                full_span,
            )),
        },
        PatAstKind::BigInt(bi) => {
            let neg = bi.neg();
            if let Some(i) = neg.try_to_i64() {
                Ok(PatAst::new(PatAstKind::Int(i), full_span))
            } else {
                Ok(PatAst::new(PatAstKind::BigInt(neg), full_span))
            }
        }
        PatAstKind::Float(v) => Ok(PatAst::new(
            PatAstKind::Float(if v == 0.0 { 0.0 } else { -v }),
            full_span,
        )),
        PatAstKind::BigFloat(bf) => Ok(PatAst::new(PatAstKind::BigFloat(bf.negate()), full_span)),
        PatAstKind::Rational(r) => Ok(PatAst::new(PatAstKind::Rational(r.neg()), full_span)),
        PatAstKind::Mul(mut items) => {
            // Fold `-` into an existing numeric coefficient (`-2x` -> `Mul(-2, x)`, `u - 2v` -> `Add(u, Mul(-2, v))`)
            // so AC pattern matching sees a single canonical ground coefficient.
            if let Some(idx) = items.iter().position(|it| {
                matches!(
                    it.kind,
                    PatAstKind::Int(_)
                        | PatAstKind::BigInt(_)
                        | PatAstKind::Float(_)
                        | PatAstKind::BigFloat(_)
                        | PatAstKind::Rational(_)
                )
            }) {
                let negated_coeff = negate_pat(items[idx].clone(), items[idx].span)?;
                if matches!(negated_coeff.kind, PatAstKind::Int(1)) && items.len() > 1 {
                    items.remove(idx);
                    if items.len() == 1 {
                        let mut only = items.pop().unwrap();
                        only.span = full_span;
                        return Ok(only);
                    }
                } else {
                    items[idx] = negated_coeff;
                }
                Ok(PatAst::new(PatAstKind::Mul(items), full_span))
            } else {
                let mut out = Vec::with_capacity(1 + items.len());
                out.push(PatAst::new(PatAstKind::Int(-1), full_span));
                out.extend(items);
                Ok(PatAst::new(PatAstKind::Mul(out), full_span))
            }
        }
        _ => {
            let mut items = vec![PatAst::new(PatAstKind::Int(-1), full_span)];
            flatten_mul_pat(pat, &mut items);
            Ok(PatAst::new(PatAstKind::Mul(items), full_span))
        }
    }
}

fn expr_to_pat(expr: Expr) -> Result<PatAst, CompileError> {
    let span = expr.span;
    match expr.kind {
        ExprKind::Placeholder => Ok(PatAst::new(PatAstKind::Any, span)),
        ExprKind::Ident(name) => Ok(PatAst::new(PatAstKind::Var(name), span)),
        ExprKind::Pin(ident) => Ok(PatAst::new(PatAstKind::Pin(ident), span)),
        ExprKind::Rest(opt_id) => Ok(PatAst::new(PatAstKind::Rest(opt_id), span)),
        ExprKind::Int(n) => Ok(PatAst::new(PatAstKind::Int(n), span)),
        ExprKind::BigInt(bi) => Ok(PatAst::new(PatAstKind::BigInt(bi), span)),
        ExprKind::Float(v) => Ok(PatAst::new(PatAstKind::Float(v), span)),
        ExprKind::BigFloat(bf) => Ok(PatAst::new(PatAstKind::BigFloat(bf), span)),
        ExprKind::Bool(b) => Ok(PatAst::new(PatAstKind::Bool(b), span)),
        ExprKind::Str(s) => Ok(PatAst::new(PatAstKind::Str(s), span)),
        ExprKind::Group(inner) => expr_to_pat(*inner),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } => {
            let inner_pat = expr_to_pat(*inner)?;
            negate_pat(inner_pat, span)
        }
        ExprKind::Unary {
            op: UnaryOp::Not, ..
        } => Err(CompileError::InvalidPattern {
            reason: "`!` boolean negation cannot appear in a pattern; move constraints to `where`",
            span,
        }),
        ExprKind::Binary { op, lhs, rhs } => match op {
            BinaryOp::Add => {
                let lp = expr_to_pat(*lhs)?;
                let rp = expr_to_pat(*rhs)?;
                let mut items = Vec::new();
                flatten_add_pat(lp, &mut items);
                flatten_add_pat(rp, &mut items);
                Ok(PatAst::new(PatAstKind::Add(items), span))
            }
            BinaryOp::Sub => {
                let lp = expr_to_pat(*lhs)?;
                let rp_span = rhs.span;
                let rp = negate_pat(expr_to_pat(*rhs)?, rp_span)?;
                let mut items = Vec::new();
                flatten_add_pat(lp, &mut items);
                flatten_add_pat(rp, &mut items);
                Ok(PatAst::new(PatAstKind::Add(items), span))
            }
            BinaryOp::Mul => {
                let lp = expr_to_pat(*lhs)?;
                let rp = expr_to_pat(*rhs)?;
                let mut items = Vec::new();
                flatten_mul_pat(lp, &mut items);
                flatten_mul_pat(rp, &mut items);
                Ok(PatAst::new(PatAstKind::Mul(items), span))
            }
            BinaryOp::Div => {
                let lp = expr_to_pat(*lhs)?;
                let rp = expr_to_pat(*rhs)?;
                if let Some(folded) = try_fold_pat_div(&lp.kind, &rp.kind, span)? {
                    return Ok(PatAst::new(folded, span));
                }
                let inv_rhs = PatAst::new(
                    PatAstKind::Pow(
                        Box::new(rp.clone()),
                        Box::new(PatAst::new(PatAstKind::Int(-1), rp.span)),
                    ),
                    rp.span,
                );
                let mut items = Vec::new();
                flatten_mul_pat(lp, &mut items);
                items.push(inv_rhs);
                Ok(PatAst::new(PatAstKind::Mul(items), span))
            }
            BinaryOp::Pow => {
                let lp = expr_to_pat(*lhs)?;
                let rp = expr_to_pat(*rhs)?;
                Ok(PatAst::new(
                    PatAstKind::Pow(Box::new(lp), Box::new(rp)),
                    span,
                ))
            }
            BinaryOp::Range => Err(CompileError::InvalidPattern {
                reason: "binary `a..b` range cannot appear in a pattern; use prefix `..rest` for rest patterns or `Range(a, b)` for symbolic ranges",
                span,
            }),
            BinaryOp::Pipe => Err(CompileError::InvalidPattern {
                reason: "`|` pipe cannot appear on the left-hand side of `=>`; wrap the right-hand rule in parentheses `lhs | (x => ...)`",
                span,
            }),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => Err(CompileError::InvalidPattern {
                reason: "concrete comparison operators cannot appear in a pattern; use `Eq(a, b)`..`Ge(a, b)` for symbolic relations or move comparisons to `where`",
                span,
            }),
            BinaryOp::And | BinaryOp::Or => Err(CompileError::InvalidPattern {
                reason: "`&&` and `||` cannot appear in a pattern; move boolean conditions to `where`",
                span,
            }),
        },
        ExprKind::Call { callee, args } => {
            let head = match callee.kind {
                ExprKind::Ident(name) => Ident::new(name, callee.span),
                _ => {
                    return Err(CompileError::InvalidPattern {
                        reason: "pattern application head must be an identifier",
                        span: callee.span,
                    });
                }
            };
            let mut pos_pats = Vec::new();
            let mut kw_pats = Vec::new();
            let mut seen_keys = HashSet::new();
            for arg in args {
                let p = expr_to_pat(arg.value)?;
                if let Some(k) = arg.name {
                    if !seen_keys.insert(k.name.clone()) {
                        return Err(CompileError::DuplicateKeywordPat {
                            key: k.name,
                            span: k.span,
                        });
                    }
                    kw_pats.push((k, p));
                } else {
                    pos_pats.push(p);
                }
            }
            Ok(PatAst::new(
                PatAstKind::App {
                    head,
                    args: pos_pats,
                    kwargs: kw_pats,
                },
                span,
            ))
        }
        ExprKind::Index { target, args } => {
            let target_pat = expr_to_pat(*target)?;
            let mut idx_pats = Vec::with_capacity(args.len());
            for a in args {
                idx_pats.push(expr_to_pat(a)?);
            }
            Ok(PatAst::new(
                PatAstKind::Index {
                    target: Box::new(target_pat),
                    args: idx_pats,
                },
                span,
            ))
        }
        ExprKind::List(items) => {
            let mut pats = Vec::with_capacity(items.len());
            for item in items {
                pats.push(expr_to_pat(item)?);
            }
            Ok(PatAst::new(PatAstKind::List(pats), span))
        }
        ExprKind::End => Err(CompileError::InvalidPattern {
            reason: "`end` cannot be used in a pattern",
            span,
        }),
        ExprKind::Field { .. } => Err(CompileError::InvalidPattern {
            reason: "field access `.field` cannot appear in a pattern",
            span,
        }),
        ExprKind::If { .. }
        | ExprKind::Block(_)
        | ExprKind::Piecewise(_)
        | ExprKind::Rule { .. } => {
            Err(CompileError::InvalidPattern {
                reason: "control-flow, block, or nested `=>` expressions cannot appear in a pattern",
                span,
            })
        }
        ExprKind::TupleParams(_) => Err(CompileError::InvalidPattern {
            reason: "nested parameter tuples are not valid inside a pattern; use `[...]` to match a `List`",
            span,
        }),
    }
}

fn pat_num_ref(k: &PatAstKind) -> Option<(NumRef<'_>, bool)> {
    match k {
        PatAstKind::Int(i) => Some((NumRef::Int(*i), true)),
        PatAstKind::BigInt(bi) => Some((NumRef::BigInt(bi), true)),
        PatAstKind::Rational(r) => Some((NumRef::Rat(r), true)),
        PatAstKind::Float(f) => Some((NumRef::Float(*f), false)),
        PatAstKind::BigFloat(bf) => Some((NumRef::BigFloat(bf), false)),
        _ => None,
    }
}

/// Folds `lhs / rhs` directly when both pattern operands are numeric literals (`Int`, `BigInt`,
/// `Rational`, `Float`, `BigFloat`), matching `DagArena::div` without double rounding `lhs * rhs^(-1)`.
fn try_fold_pat_div(
    lhs: &PatAstKind,
    rhs: &PatAstKind,
    span: Span,
) -> Result<Option<PatAstKind>, CompileError> {
    let (Some((na, a_exact)), Some((nb, b_exact))) = (pat_num_ref(lhs), pat_num_ref(rhs)) else {
        return Ok(None);
    };
    if bignum::numeric_cmp(nb, NumRef::Int(0)) == Some(std::cmp::Ordering::Equal) {
        return Err(CompileError::DivisionByZeroInPattern { span });
    }
    if matches!(lhs, PatAstKind::Int(0)) {
        return Ok(Some(PatAstKind::Int(0)));
    }
    if a_exact && b_exact {
        let ex = bignum::div_exact(na, nb)
            .map_err(|_| CompileError::DivisionByZeroInPattern { span })?;
        return Ok(Some(match ex {
            ExactOwned::Int(i) => PatAstKind::Int(i),
            ExactOwned::BigInt(bi) => PatAstKind::BigInt(bi),
            ExactOwned::Rat(r) => PatAstKind::Rational(r),
        }));
    }
    let outside_f64 = |n: NumRef<'_>| match n {
        NumRef::BigInt(_) | NumRef::Rat(_) => !bignum::exact_to_f64(n).is_normal(),
        _ => false,
    };
    let use_bf = matches!(na, NumRef::BigFloat(_))
        || matches!(nb, NumRef::BigFloat(_))
        || outside_f64(na)
        || outside_f64(nb);
    if use_bf {
        let ix = bignum::div_inexact_bf(na, nb)
            .map_err(|_| CompileError::DivisionByZeroInPattern { span })?;
        return Ok(Some(match ix {
            InexactOwned::Float(f) => PatAstKind::Float(f),
            InexactOwned::BigFloat(bf) => PatAstKind::BigFloat(bf),
        }));
    }
    Ok(Some(PatAstKind::Float(
        bignum::exact_to_f64(na) / bignum::exact_to_f64(nb),
    )))
}
