//! Stage 3 Lexer for Cardinal v0.4 (`SPEC.md` §3.4, §4.2 & §8).
//!
//! Features:
//! - Exact byte-offset `Span` tracking with 1-based `(line, col)` lookup
//! - Zero-whitespace `adjacent_to_prev` tracking for safe numeric juxtaposition (`2x`, `3sin(x)`, `2(x + 1)`)
//! - `had_newline_before` tracking for clean newline-separated statements in modules and `{ ... }` blocks
//! - Disambiguation of `1..5` (`Int(1)` + `DotDot` + `Int(5)`), `2exp(x)` (`Int(2)` + adjacent `Ident("exp")`),
//!   `2e-x` (`Int(2)` + adjacent `Ident("e")` + `-` + `Ident("x")`), and scientific floats (`1e-9`, `2.5e+3`)

use std::fmt;

/// Half-open UTF-8 byte offset span `[start, end)` into source text.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    #[inline]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    #[inline]
    pub fn merge(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    /// Computes 1-based `(line, column)` (in Unicode scalar values) for `self.start` within `source`.
    pub fn line_col(self, source: &str) -> (usize, usize) {
        let clamped = self.start.min(source.len());
        let prefix = &source[..clamped];
        let mut line = 1usize;
        let mut line_start_byte = 0usize;
        for (idx, b) in prefix.bytes().enumerate() {
            if b == b'\n' {
                line += 1;
                line_start_byte = idx + 1;
            }
        }
        let col = prefix[line_start_byte..].chars().count() + 1;
        (line, col)
    }
}

/// Token classification for Cardinal v0.4 (`SPEC.md` §8).
#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    // --- Literals ---
    /// Unsigned integer literal magnitude fitting `u128`.
    Int(u128),
    /// Arbitrary-length unsigned decimal integer literal (`> u128::MAX`, underscores stripped).
    BigInt(String),
    /// Hardware `f64` literal (`<= 17` significant digits within normal `f64` range).
    Float(f64),
    /// High-precision (`> 17` sig digits) or extended-exponent float literal (`SPEC.md` §4.4).
    BigFloat { raw: String, bits: u64 },
    Str(String),

    // --- Identifiers & Keywords ---
    Ident(String),
    Let,
    Sym,
    Fn,
    Import,
    Where,
    If,
    Else,
    True,
    False,
    End,
    Underscore,

    // --- Operators & Punctuation ---
    FatArrow, // =>
    Pipe,     // |
    OrOr,     // ||
    AndAnd,   // &&
    Eq,       // =
    EqEq,     // ==
    BangEq,   // !=
    Bang,     // !
    Lt,       // <
    Le,       // <=
    Gt,       // >
    Ge,       // >=
    DotDot,   // ..
    Dot,      // .
    Plus,     // +
    Minus,    // -
    Star,     // *
    Slash,    // /
    Caret,    // ^
    Colon,    // :
    Semi,     // ;
    Comma,    // ,
    LParen,   // (
    RParen,   // )
    LBracket, // [
    RBracket, // ]
    LBrace,   // {
    RBrace,   // }
    Eof,
}

impl TokenKind {
    pub fn description(&self) -> &'static str {
        match self {
            Self::Int(_) | Self::BigInt(_) => "integer literal",
            Self::Float(_) | Self::BigFloat { .. } => "float literal",
            Self::Str(_) => "string literal",
            Self::Ident(_) => "identifier",
            Self::Let => "`let`",
            Self::Sym => "`sym`",
            Self::Fn => "`fn`",
            Self::Import => "`import`",
            Self::Where => "`where`",
            Self::If => "`if`",
            Self::Else => "`else`",
            Self::True => "`true`",
            Self::False => "`false`",
            Self::End => "`end`",
            Self::Underscore => "`_`",
            Self::FatArrow => "`=>`",
            Self::Pipe => "`|`",
            Self::OrOr => "`||`",
            Self::AndAnd => "`&&`",
            Self::Eq => "`=`",
            Self::EqEq => "`==`",
            Self::BangEq => "`!=`",
            Self::Bang => "`!`",
            Self::Lt => "`<`",
            Self::Le => "`<=`",
            Self::Gt => "`>`",
            Self::Ge => "`>=`",
            Self::DotDot => "`..`",
            Self::Dot => "`.`",
            Self::Plus => "`+`",
            Self::Minus => "`-`",
            Self::Star => "`*`",
            Self::Slash => "`/`",
            Self::Caret => "`^`",
            Self::Colon => "`:`",
            Self::Semi => "`;`",
            Self::Comma => "`,`",
            Self::LParen => "`(`",
            Self::RParen => "`)`",
            Self::LBracket => "`[`",
            Self::RBracket => "`]`",
            Self::LBrace => "`{`",
            Self::RBrace => "`}`",
            Self::Eof => "end of input",
        }
    }
}

/// Lexed token with trivia/adjacency metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// True iff at least one `\n` appeared in trivia between the previous token and this token.
    pub had_newline_before: bool,
    /// True iff zero bytes of whitespace or comments separated the previous token from this token.
    pub adjacent_to_prev: bool,
}

/// Lexical error with exact source `Span`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LexError {
    UnexpectedChar { ch: char, span: Span },
    UnterminatedString { span: Span },
    InvalidEscape { ch: char, span: Span },
    InvalidUnicodeEscape { span: Span },
    UnterminatedBlockComment { span: Span },
    InvalidNumber { raw: String, span: Span },
}

impl LexError {
    pub fn span(&self) -> Span {
        match self {
            Self::UnexpectedChar { span, .. }
            | Self::UnterminatedString { span }
            | Self::InvalidEscape { span, .. }
            | Self::InvalidUnicodeEscape { span }
            | Self::UnterminatedBlockComment { span }
            | Self::InvalidNumber { span, .. } => *span,
        }
    }
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedChar { ch, .. } => write!(f, "unexpected character `{ch}`"),
            Self::UnterminatedString { .. } => write!(f, "unterminated string literal"),
            Self::InvalidEscape { ch, .. } => {
                write!(f, "invalid string escape `\\{ch}` (expected `\\\"`, `\\\\`, `\\n`, `\\r`, `\\t`, `\\0`, or `\\u{{HEX}}`)")
            }
            Self::InvalidUnicodeEscape { .. } => {
                write!(f, "invalid Unicode string escape (expected `\\u{{HEX}}` with 1..=6 hex digits denoting a valid Unicode scalar value)")
            }
            Self::UnterminatedBlockComment { .. } => write!(f, "unterminated `/* ... */` block comment"),
            Self::InvalidNumber { raw, .. } => write!(f, "invalid numeric literal `{raw}`"),
        }
    }
}

impl std::error::Error for LexError {}

/// Tokenizes `source` into a `Vec<Token>` terminated by `TokenKind::Eof`.
pub fn tokenize(source: &str) -> Result<Vec<Token>, LexError> {
    Lexer::new(source).lex_all()
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    prev_end: Option<usize>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            prev_end: None,
        }
    }

    #[inline]
    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn peek_byte_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    #[inline]
    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn skip_trivia(&mut self) -> Result<bool, LexError> {
        let mut had_newline = false;
        loop {
            match self.peek_byte() {
                Some(b' ' | b'\t' | b'\r') => {
                    self.pos += 1;
                }
                Some(b'\n') => {
                    had_newline = true;
                    self.pos += 1;
                }
                Some(b'/') if self.peek_byte_at(1) == Some(b'/') => {
                    self.pos += 2;
                    while let Some(b) = self.peek_byte() {
                        if b == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                Some(b'/') if self.peek_byte_at(1) == Some(b'*') => {
                    let start = self.pos;
                    self.pos += 2;
                    let mut depth = 1usize;
                    while depth > 0 {
                        match self.peek_byte() {
                            None => {
                                return Err(LexError::UnterminatedBlockComment {
                                    span: Span::new(start, self.pos),
                                });
                            }
                            Some(b'/') if self.peek_byte_at(1) == Some(b'*') => {
                                depth += 1;
                                self.pos += 2;
                            }
                            Some(b'*') if self.peek_byte_at(1) == Some(b'/') => {
                                depth -= 1;
                                self.pos += 2;
                            }
                            Some(b'\n') => {
                                had_newline = true;
                                self.pos += 1;
                            }
                            Some(_) => {
                                let ch = self.peek_char().unwrap();
                                self.pos += ch.len_utf8();
                            }
                        }
                    }
                }
                _ => break,
            }
        }
        Ok(had_newline)
    }

    fn consume_digits_with_underscores(&mut self) -> bool {
        let mut has_underscore = false;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'_' && self.peek_byte_at(1).is_some_and(|n| n.is_ascii_digit()) {
                has_underscore = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        has_underscore
    }

    fn lex_number(&mut self, start: usize) -> Result<TokenKind, LexError> {
        let mut has_underscore = self.consume_digits_with_underscores();
        let mut is_float = false;

        // Consume fractional `.digits` ONLY if `.` is immediately followed by an ASCII digit
        // (preserving `1..5` as `1`, `..`, `5` and `e.head` field access).
        if self.peek_byte() == Some(b'.')
            && self.peek_byte_at(1).is_some_and(|n| n.is_ascii_digit())
        {
            is_float = true;
            self.pos += 1; // '.'
            has_underscore |= self.consume_digits_with_underscores();
        }

        // Consume scientific exponent `[eE][+-]?\d+` ONLY if `e`/`E` is followed by a digit
        // or `[+-]` + digit (preserving `2exp(x)` -> `2 * exp(x)` and `2e-x` -> `2 * e - x`).
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            let exp_valid = match self.peek_byte_at(1) {
                Some(b) if b.is_ascii_digit() => true,
                Some(b'+' | b'-') => self.peek_byte_at(2).is_some_and(|d| d.is_ascii_digit()),
                _ => false,
            };
            if exp_valid {
                is_float = true;
                self.pos += 1; // 'e' | 'E'
                if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                has_underscore |= self.consume_digits_with_underscores();
            }
        }

        let raw = &self.src[start..self.pos];
        let span = Span::new(start, self.pos);
        let clean_owned: String;
        let clean = if has_underscore {
            clean_owned = raw.chars().filter(|&c| c != '_').collect();
            clean_owned.as_str()
        } else {
            raw
        };

        if is_float {
            let sig_digits =
                crate::bignum::count_significant_decimal_digits(clean).ok_or_else(|| {
                    LexError::InvalidNumber {
                        raw: raw.to_string(),
                        span,
                    }
                })?;
            if sig_digits <= 17 {
                if let Ok(val) = clean.parse::<f64>() {
                    // `1e-400` parses to `0.0` too: only an all-zero mantissa is really zero.
                    let mantissa_is_zero = !clean
                        .bytes()
                        .take_while(|b| !matches!(b, b'e' | b'E'))
                        .any(|b| matches!(b, b'1'..=b'9'));
                    if val.is_normal() || mantissa_is_zero {
                        return Ok(TokenKind::Float(if val == 0.0 { 0.0 } else { val }));
                    }
                }
            }
            let bits = if sig_digits <= 17 {
                53
            } else {
                crate::bignum::digits_to_bits(sig_digits as u64).map_err(|_| {
                    LexError::InvalidNumber {
                        raw: raw.to_string(),
                        span,
                    }
                })?
            };
            // Validate exponent/mantissa parseability upfront so malformed/overflowing exponents error in the lexer:
            crate::bignum::parse_decimal_bigfloat(clean, bits).map_err(|_| {
                LexError::InvalidNumber {
                    raw: raw.to_string(),
                    span,
                }
            })?;
            Ok(TokenKind::BigFloat {
                raw: clean.to_string(),
                bits,
            })
        } else if let Ok(val) = clean.parse::<u128>() {
            Ok(TokenKind::Int(val))
        } else {
            Ok(TokenKind::BigInt(clean.to_string()))
        }
    }

    fn lex_string(&mut self, start: usize) -> Result<TokenKind, LexError> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        loop {
            let Some(ch) = self.peek_char() else {
                return Err(LexError::UnterminatedString {
                    span: Span::new(start, self.pos),
                });
            };
            self.pos += ch.len_utf8();
            match ch {
                '"' => return Ok(TokenKind::Str(out)),
                '\\' => {
                    let esc_start = self.pos - 1;
                    let Some(esc) = self.peek_char() else {
                        return Err(LexError::UnterminatedString {
                            span: Span::new(start, self.pos),
                        });
                    };
                    self.pos += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '0' => out.push('\0'),
                        'u' => {
                            if self.peek_byte() != Some(b'{') {
                                return Err(LexError::InvalidUnicodeEscape {
                                    span: Span::new(esc_start, self.pos),
                                });
                            }
                            self.pos += 1; // '{'
                            let hex_start = self.pos;
                            while let Some(b) = self.peek_byte() {
                                if b == b'}' {
                                    break;
                                }
                                if b.is_ascii_hexdigit() {
                                    self.pos += 1;
                                } else {
                                    // Advance over the bad char for accurate error span
                                    if let Some(bad_c) = self.peek_char() {
                                        self.pos += bad_c.len_utf8();
                                    }
                                    return Err(LexError::InvalidUnicodeEscape {
                                        span: Span::new(esc_start, self.pos),
                                    });
                                }
                            }
                            if self.peek_byte() != Some(b'}') {
                                return Err(LexError::InvalidUnicodeEscape {
                                    span: Span::new(esc_start, self.pos),
                                });
                            }
                            let hex_slice = &self.src[hex_start..self.pos];
                            self.pos += 1; // '}'
                            if hex_slice.is_empty() || hex_slice.len() > 6 {
                                return Err(LexError::InvalidUnicodeEscape {
                                    span: Span::new(esc_start, self.pos),
                                });
                            }
                            let Some(scalar) = u32::from_str_radix(hex_slice, 16)
                                .ok()
                                .and_then(char::from_u32)
                            else {
                                return Err(LexError::InvalidUnicodeEscape {
                                    span: Span::new(esc_start, self.pos),
                                });
                            };
                            out.push(scalar);
                        }
                        other => {
                            return Err(LexError::InvalidEscape {
                                ch: other,
                                span: Span::new(esc_start, self.pos),
                            });
                        }
                    }
                }
                other => out.push(other),
            }
        }
    }

    fn lex_ident_or_keyword(&mut self, start: usize) -> TokenKind {
        while let Some(ch) = self.peek_char() {
            if ch.is_ascii_alphanumeric() || ch == '_' || (!ch.is_ascii() && ch.is_alphanumeric()) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        match &self.src[start..self.pos] {
            "_" => TokenKind::Underscore,
            "let" => TokenKind::Let,
            "sym" => TokenKind::Sym,
            "fn" => TokenKind::Fn,
            "import" => TokenKind::Import,
            "where" => TokenKind::Where,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "end" => TokenKind::End,
            ident => TokenKind::Ident(ident.to_string()),
        }
    }

    fn lex_all(&mut self) -> Result<Vec<Token>, LexError> {
        let mut tokens = Vec::new();
        loop {
            let had_newline_before = self.skip_trivia()?;
            let start = self.pos;
            let adjacent_to_prev = self.prev_end == Some(start);

            let Some(b) = self.peek_byte() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: Span::new(start, start),
                    had_newline_before,
                    adjacent_to_prev: false,
                });
                break;
            };

            let kind = match b {
                b'0'..=b'9' => self.lex_number(start)?,
                b'"' => self.lex_string(start)?,
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.lex_ident_or_keyword(start),
                b'=' => {
                    if self.peek_byte_at(1) == Some(b'>') {
                        self.pos += 2;
                        TokenKind::FatArrow
                    } else if self.peek_byte_at(1) == Some(b'=') {
                        self.pos += 2;
                        TokenKind::EqEq
                    } else {
                        self.pos += 1;
                        TokenKind::Eq
                    }
                }
                b'|' => {
                    if self.peek_byte_at(1) == Some(b'|') {
                        self.pos += 2;
                        TokenKind::OrOr
                    } else {
                        self.pos += 1;
                        TokenKind::Pipe
                    }
                }
                b'&' if self.peek_byte_at(1) == Some(b'&') => {
                    self.pos += 2;
                    TokenKind::AndAnd
                }
                b'!' => {
                    if self.peek_byte_at(1) == Some(b'=') {
                        self.pos += 2;
                        TokenKind::BangEq
                    } else {
                        self.pos += 1;
                        TokenKind::Bang
                    }
                }
                b'<' => {
                    if self.peek_byte_at(1) == Some(b'=') {
                        self.pos += 2;
                        TokenKind::Le
                    } else {
                        self.pos += 1;
                        TokenKind::Lt
                    }
                }
                b'>' => {
                    if self.peek_byte_at(1) == Some(b'=') {
                        self.pos += 2;
                        TokenKind::Ge
                    } else {
                        self.pos += 1;
                        TokenKind::Gt
                    }
                }
                b'.' => {
                    if self.peek_byte_at(1) == Some(b'.') {
                        self.pos += 2;
                        TokenKind::DotDot
                    } else {
                        self.pos += 1;
                        TokenKind::Dot
                    }
                }
                b'+' => {
                    self.pos += 1;
                    TokenKind::Plus
                }
                b'-' => {
                    self.pos += 1;
                    TokenKind::Minus
                }
                b'*' => {
                    self.pos += 1;
                    TokenKind::Star
                }
                b'/' => {
                    self.pos += 1;
                    TokenKind::Slash
                }
                b'^' => {
                    self.pos += 1;
                    TokenKind::Caret
                }
                b':' => {
                    self.pos += 1;
                    TokenKind::Colon
                }
                b';' => {
                    self.pos += 1;
                    TokenKind::Semi
                }
                b',' => {
                    self.pos += 1;
                    TokenKind::Comma
                }
                b'(' => {
                    self.pos += 1;
                    TokenKind::LParen
                }
                b')' => {
                    self.pos += 1;
                    TokenKind::RParen
                }
                b'[' => {
                    self.pos += 1;
                    TokenKind::LBracket
                }
                b']' => {
                    self.pos += 1;
                    TokenKind::RBracket
                }
                b'{' => {
                    self.pos += 1;
                    TokenKind::LBrace
                }
                b'}' => {
                    self.pos += 1;
                    TokenKind::RBrace
                }
                _ => {
                    let ch = self.peek_char().unwrap();
                    if !ch.is_ascii() && ch.is_alphabetic() {
                        self.lex_ident_or_keyword(start)
                    } else {
                        let end = start + ch.len_utf8();
                        return Err(LexError::UnexpectedChar {
                            ch,
                            span: Span::new(start, end),
                        });
                    }
                }
            };

            let end = self.pos;
            self.prev_end = Some(end);
            tokens.push(Token {
                kind,
                span: Span::new(start, end),
                had_newline_before,
                adjacent_to_prev,
            });
        }
        Ok(tokens)
    }
}
