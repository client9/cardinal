//! Structured language, operator, prelude & builtin documentation registry (`GUIDE.md`, `REFERENCE.md`, `cardinal --doc`, and Stage 6 REPL/LSP).
//!
//! Single source of truth for:
//! - Every builtin in `BuiltinId::ALL` and prelude symbol in `PreludeId` (verified exhaustively in unit tests).
//! - Core language syntax & operator reference topics (`let`, `sym`, `fn`, `=>`, `^`, `..`, `end`, `|`, `_`, `if`, `operators`).
//! - Runnable `(source, expected_output)` doctest pairs verified automatically by `cargo test`.
//! - Terminal help rendering (`cardinal --doc [topic]`) and deterministic `REFERENCE.md` generation.

use std::fmt::Write as _;

use crate::{BuiltinId, PreludeId};

/// High-level documentation category organizing Cardinal's reference manual and CLI index.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum DocCategory {
    Syntax,
    Numeric,
    Math,
    Sequences,
    Tensors,
    Combinators,
    Rewriting,
}

impl DocCategory {
    pub const ALL: &'static [Self] = &[
        Self::Syntax,
        Self::Numeric,
        Self::Math,
        Self::Sequences,
        Self::Tensors,
        Self::Combinators,
        Self::Rewriting,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Syntax => "syntax",
            Self::Numeric => "numeric",
            Self::Math => "math",
            Self::Sequences => "sequences",
            Self::Tensors => "tensors",
            Self::Combinators => "combinators",
            Self::Rewriting => "rewriting",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Syntax => "Syntax, Bindings & Operators",
            Self::Numeric => "Numeric Tower, Precision & Base Digits",
            Self::Math => "Elementary, Rounding & Modular Math",
            Self::Sequences => "Unified Sequences (`List` & `Str`), Text & Forms",
            Self::Tensors => "Vectors, Matrices & Tensors",
            Self::Combinators => "Higher-Order & Iterative Combinators",
            Self::Rewriting => "AST Inspection, Pattern Guards & Rewriting",
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::Syntax => {
                "Lexical bindings (`let`, `sym`, `fn`), Go-style uppercase exports, unified `=>` rules, `^` pins, `|` pipes, `_` placeholders, and `..` / `end`."
            }
            Self::Numeric => {
                "Exact integers & `Rational`, symbolic `Pi`, `BigFloat` precision (`BigFloat`, `EvaluateBigFloat`), `Chop`, and `RealDigits` / `FromDigits`."
            }
            Self::Math => {
                "Symbolic-lifting elementary functions (`Sin`..`ArcTanh`, `Exp`, `Ln`, `Sqrt`, `CubeRoot`, `Agm`), integer rounding, and `Mod` / `Remainder`."
            }
            Self::Sequences => {
                "1-based indexing and zero-copy operations across `List` and `Str`, same-head `Join`, UTF-8 bridges, and `InputForm` / `FullForm`."
            }
            Self::Tensors => {
                "Eager numeric and symbolic array/matrix builders (`Range`, `Tabulate`, `IdentityMatrix`, `SymbolMatrix`) and zero-copy strided restructuring."
            }
            Self::Combinators => {
                "Functional sequence/tensor transforms (`Map`, `Filter`, `Fold`, `Scan`, `Zip*`, `Outer`), fixed-count/conditional `Nest*`, and DAG `Collect`."
            }
            Self::Rewriting => {
                "Expression heads/arguments, structural `Part` / `SetPart`, symbolic relations (`Equal`..`GreaterEqual`), hoisted `where` predicates, `Substitute`, and bounded `Rewrite*`."
            }
        }
    }

    pub fn from_query(q: &str) -> Option<Self> {
        match q.trim().to_ascii_lowercase().as_str() {
            "syntax" | "operators" | "lang" => Some(Self::Syntax),
            "numeric" | "numbers" | "precision" | "digits" | "bigfloat" => Some(Self::Numeric),
            "math" | "trig" | "elementary" | "rounding" => Some(Self::Math),
            "sequences" | "sequence" | "strings" | "string" | "str" | "text" | "forms" => {
                Some(Self::Sequences)
            }
            "tensors" | "tensor" | "matrices" | "matrix" | "vectors" => Some(Self::Tensors),
            "combinators" | "functional" | "iteration" => Some(Self::Combinators),
            "rewriting" | "rewrite" | "ast" | "patterns" | "guards" => Some(Self::Rewriting),
            _ => None,
        }
    }
}

/// Uniform reference card for a Cardinal syntax form, prelude constant/head, or builtin function.
#[derive(Copy, Clone, Debug)]
pub struct DocEntry {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub category: DocCategory,
    pub signatures: &'static [&'static str],
    pub summary: &'static str,
    pub details: &'static str,
    /// Runnable `(cardinal_module_source, expected_formatted_last_value)` pairs tested by `cargo test`.
    pub examples: &'static [(&'static str, &'static str)],
    pub see_also: &'static [&'static str],
}

/// Result of querying Cardinal's documentation registry.
#[derive(Clone, Debug)]
pub enum DocLookup {
    Entry(DocEntry),
    Category(DocCategory, Vec<DocEntry>),
}

/// Core language syntax and operator reference entries (`DocCategory::Syntax`).
pub const SYNTAX_DOCS: &[DocEntry] = &[
    DocEntry {
        name: "let",
        aliases: &["block"],
        category: DocCategory::Syntax,
        signatures: &[
            "let name = expr",
            "let ExportedName = expr",
            "{ stmt1; stmt2; resultExpr }",
        ],
        summary: "Binds an eagerly evaluated immutable value in the current lexical scope.",
        details: "`let` is strictly non-recursive (`name` is not in scope while evaluating `expr`). Top-level bindings whose identifier begins with an uppercase letter are exported by the module (Go-style visibility). `{ ... }` introduces a nested lexical statement/expression block whose value is its trailing expression; `{ ... }` never denotes a set or dictionary.",
        examples: &[
            ("let x = 2 + 3\nlet y = 10x\ny + 1", "51"),
            ("let a = 10\nlet b = { let a = 3; a^2 + 1 }\na + b", "20"),
        ],
        see_also: &["sym", "fn", "=>"],
    },
    DocEntry {
        name: "sym",
        aliases: &["domain", "Complex", "Real", "Positive", "Integer"],
        category: DocCategory::Syntax,
        signatures: &[
            "sym x, y: Real, z: Positive, k: Integer",
        ],
        summary: "Declares fresh lexically scoped symbolic atoms with optional domain assumptions.",
        details: "Undeclared identifiers are compile-time errors so typos never silently invent new symbols. Supported domains are `Complex` (default), `Real`, `Positive` (enables `(z^a)^b -> z^(a*b)`), and `Integer` (folds `Floor(k) -> k` and `Mod(k, 1) -> 0`).",
        examples: &[
            ("sym x, p: Positive, k: Integer\n[(x^2)^(1/2), (p^2)^(1/2), Floor(k)]", "[(x^2)^(1/2), p, k]"),
        ],
        see_also: &["let", "IsSymbol", "IsPositive", "IsReal", "Symbols"],
    },
    DocEntry {
        name: "fn",
        aliases: &["export"],
        category: DocCategory::Syntax,
        signatures: &[
            "fn name(p1, p2, opt: default) => body (where guard)?",
            "fn ExportedName(...) => body",
            "fn name = [clause1, clause2, ...]",
        ],
        summary: "Declares a recursive lexical function or multi-clause pattern-matching ruleset.",
        details: "`fn` brings `name` into scope inside its own body so single-clause functions and multi-clause `[ ... ]` rulesets can call themselves recursively. Following Go-style visibility, top-level `fn` (as well as `let` and `sym`) bindings starting with an uppercase letter are exported in `ModuleEvalOutput::exports`.",
        examples: &[
            (
                "fn factorial = [\n  0 => 1,\n  n => n * factorial(n - 1) where IsInteger(n) && n > 0,\n]\nfactorial(6)",
                "720",
            ),
        ],
        see_also: &["=>", "let", "Rewrite"],
    },
    DocEntry {
        name: "=>",
        aliases: &["rule", "lambda", "where"],
        category: DocCategory::Syntax,
        signatures: &[
            "pattern => body",
            "pattern => body where guard",
            "(p1, p2, key: default) => body (where guard)?",
            "[pat1 => rhs1, pat2 => rhs2]",
        ],
        summary: "Unified right-associative constructor for functions, lambdas, pattern matchers, and rewrite rules.",
        details: "A single `=>` produces a `Rule`; a `List` of `Rule`s (`[...]`) is simultaneously a 1-based indexable `List` and a discrimination-tree-indexed multi-clause callable. Direct calls `f(x)` raise `MatchError` if no clause matches; tree passes `Rewrite*(expr, f)` leave unmatched nodes untouched. Top-level `&&` conjuncts in `where` are automatically hoisted onto pattern slot bindings.",
        examples: &[
            ("let square = x => x^2\nsquare(7)", "49"),
            (
                "let scale = (x, factor: 2) => factor * x\n[scale(5), scale(5, factor: 10)]",
                "[10, 50]",
            ),
            (
                "sym x\nlet r = Sin(2a) => 2 * Sin(a) * Cos(a) where IsSymbol(a)\nRewrite(1 + Sin(2x), r)",
                "1 + 2*Sin(x)*Cos(x)",
            ),
        ],
        see_also: &["fn", "^", "_", "Substitute", "Rewrite"],
    },
    DocEntry {
        name: "^",
        aliases: &["pin"],
        category: DocCategory::Syntax,
        signatures: &[
            "^ident => replacement   (* pattern pin on LHS of `=>` *)",
            "base ^ exp              (* right-associative power in expressions/patterns *)",
        ],
        summary: "Pins an outer lexical binding inside a pattern (`^x`), or raises `base` to `exp` (`a^b`).",
        details: "On the LHS of `=>`, bare identifiers allocate fresh wildcard slots (`Pat::Var`), while `^ident` resolves `ident` from the enclosing scope and matches only values equal to it (`Pat::Pin`). `Substitute(expr, ^x => val)` requires pinned/concrete LHS targets so unpinned wildcards cannot accidentally wipe out an entire expression. In expression position, `^` is right-associative exponentiation (`2^3^2 == 2^(3^2) == 512`, `-2^2 == -(2^2) == -4`).",
        examples: &[
            ("sym x, y\nSubstitute(x^2 + y, ^x => 3)", "9 + y"),
            ("[2^3^2, -2^2]", "[512, -4]"),
        ],
        see_also: &["=>", "Substitute", "Power"],
    },
    DocEntry {
        name: "..",
        aliases: &["rangeOp", "restPat"],
        category: DocCategory::Syntax,
        signatures: &[
            "start .. stop           (* 1-based inclusive unit-step range *)",
            "seq[start .. stop]      (* O(1) zero-copy List / Str / Tensor slice *)",
            "..name  |  ..           (* multiset / list rest pattern on LHS of `=>` *)",
        ],
        summary: "1-based inclusive range/slice operator in expressions, and rest binder in `Add`/`Multiply`/`List` patterns.",
        details: "Binds looser than `+` and `-` (`i + 1 .. n - 1` parses as `(i + 1)..(n - 1)`). When `start > stop`, both `start..stop` and `seq[start..stop]` return empty (`[]` or `\"\"`); when `start <= stop`, slice bounds outside `1..=Length(seq)` raise `OneBasedIndexOutOfBounds`. Non-unit steps use `Range(start, stop, step: s)`. In pattern position, at most one `..rest` binder may appear inside an `Add`, `Multiply`, or `List` pattern.",
        examples: &[
            ("1..5", "[1, 2, 3, 4, 5]"),
            ("\"cardinal\"[2..5]", "\"ardi\""),
            ("let headTail = [h, ..t] => [h, t]\nheadTail([10, 20, 30, 40])", "[10, [20, 30, 40]]"),
        ],
        see_also: &["end", "Range", "Take", "Drop", "Rest"],
    },
    DocEntry {
        name: "end",
        aliases: &[],
        category: DocCategory::Syntax,
        signatures: &[
            "seq[end]",
            "seq[2..end-1]",
            "mat[1..end, end]",
        ],
        summary: "Contextual axis-length keyword valid inside `target[...]` (and `Index(target, ...)`) indexing and slicing.",
        details: "Resolves to `Length(target)` for 1D `List` and `Str` targets, `Shape(M)[axis]` per axis on packed tensors, per-element lengths when slicing ragged nested lists/strings, and symbolic `end` when `target` is symbolic. Using `end` outside `[...]` or `Index(...)` is a compile-time error.",
        examples: &[
            ("let s = \"abcdef\"\n[s[end], s[2..end-1]]", "[\"f\", \"bcde\"]"),
            ("let words = [\"alpha\", \"beta\"]\nwords[1..2, 2..end-1]", "[\"lph\", \"et\"]"),
        ],
        see_also: &["..", "Length", "Shape", "Last", "Index"],
    },
    DocEntry {
        name: "|",
        aliases: &["pipe"],
        category: DocCategory::Syntax,
        signatures: &[
            "lhs | unaryCallable",
            "val | f(_, arg2) | g",
        ],
        summary: "Strict left-associative unary pipeline operator (`lhs | rhs` lowers to `rhs(lhs)`).",
        details: "Unlike Elixir `|>` or R pipes, `|` never implicitly stuffs `lhs` into an arbitrary call argument list; `rhs` must evaluate to a unary callable (`Rule`, `List<Rule>`, unary `Builtin`, or 1-hole `_`-desugared closure). Binds looser than `||` and tighter than `=>`.",
        examples: &[
            ("0 | Cos | Sin", "Sin(1)"),
            ("[1, 2, 3, 4] | Drop(_, 1) | Reverse", "[4, 3, 2]"),
        ],
        see_also: &["_", "=>"],
    },
    DocEntry {
        name: "_",
        aliases: &["placeholder", "wildcard"],
        category: DocCategory::Syntax,
        signatures: &[
            "f(_, b)         (* desugars to `__p1 => f(__p1, b)` *)",
            "f(_, _)         (* desugars to `(__p1, __p2) => f(__p1, __p2)` *)",
            "f(a, key: _)    (* desugars to `__p1 => f(a, key: __p1)` *)",
            "_ => body       (* anonymous wildcard in pattern position *)",
        ],
        summary: "Flat call-argument partial-application placeholder in expressions, and anonymous wildcard in patterns.",
        details: "Each direct `_` in a call's argument list desugars left-to-right into a synthetic parameter of an immediately enclosing `Rule`. Nested `_` inside a call that already contains `_` (e.g. `f(_, g(_))`) or bare expression `_` (`_ + 1`, `_[1]`) is a compile-time error—write an explicit `x => ...` lambda instead.",
        examples: &[
            ("let subFrom10 = Subtract(10, _)\nsubFrom10(3)", "7"),
            ("\"00123\" | Drop(_, 2)", "\"123\""),
        ],
        see_also: &["|", "=>"],
    },
    DocEntry {
        name: "if",
        aliases: &["else"],
        category: DocCategory::Syntax,
        signatures: &[
            "if cond { thenBlock } else { elseBlock }",
        ],
        summary: "Concrete boolean conditional expression.",
        details: "`cond` must evaluate to a concrete `Bool` (`true` or `false`), and `else` is required so both branches produce a value. Passing a symbolic relation such as `Less(x, 0)` raises `SymbolicConditionInConcreteBranch`; use `Piecewise([...])` for symbolic guarded expressions.",
        examples: &[
            ("let x = -5\nif x < 0 { -x } else { x }", "5"),
        ],
        see_also: &["Piecewise", "Equal", "Less"],
    },
    DocEntry {
        name: "operators",
        aliases: &["precedence", "juxtaposition"],
        category: DocCategory::Syntax,
        signatures: &[
            "Postfix (`f(x)`, `x[i]`, `e.head`) > `^` > Juxtaposition (`2x`) > Unary (`-`, `!`) > `*`, `/` > `+`, `-` > `..` > `== != < <= > >=` > `&&` > `||` > `|` > `=>`",
        ],
        summary: "Operator precedence hierarchy, safe numeric juxtaposition (`2x`), and concrete vs. symbolic comparisons.",
        details: "An integer or float literal immediately adjacent (no whitespace) to an identifier or `(` inserts multiplication (`2x^2 == 2 * (x^2)`, `2(x + 1)`), while space-separated identifiers (`x y`) are never implicit multiplication. Concrete `==` / `!=` test canonical logical equality (`0 != 0.0`, while packed tensors equal logically identical nested lists); `<`, `<=`, `>`, `>=` require concrete real numbers (use `Equal`..`GreaterEqual` for symbolic relations).",
        examples: &[
            ("sym x\n[2x^2 + 3x, 0 == 0.0, [1, 2] == 1..2]", "[3*x + 2*x^2, false, true]"),
        ],
        see_also: &["Equal", "Piecewise", "Chop", "FullForm"],
    },
];

/// Returns the structured reference entry for a root `PreludeId` item.
pub fn prelude_doc(pid: PreludeId) -> DocEntry {
    match pid {
        PreludeId::Builtin(bid) => builtin_doc(bid),
        PreludeId::Pi => DocEntry {
            name: "Pi",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["Pi"],
            summary: "Exact symbolic mathematical constant pi (3.141592653589793...).",
            details: "Remains exact Tier 3 symbolic (`Positive` and `Real`) in algebraic expressions (`2 * Pi`, `Pi^2 / 6`) until combined with an inexact float or evaluated via `EvaluateFloat64(Pi)` / `EvaluateBigFloat(Pi, digits: d)`.",
            examples: &[
                ("2 * Pi + Pi", "3*Pi"),
                ("EvaluateBigFloat(Pi, digits: 20)", "3.1415926535897932385"),
            ],
            see_also: &["Exp", "EvaluateBigFloat", "EvaluateFloat64", "Sin", "Cos"],
        },
    }
}

/// Exhaustive documentation lookup for every `BuiltinId` in Cardinal's standard prelude.
pub fn builtin_doc(bid: BuiltinId) -> DocEntry {
    match bid {
        // --- Algebraic, Relational & Structural Heads ---
        BuiltinId::ADD => DocEntry {
            name: "Add",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Add(x1, x2, ...)", "a + b"],
            summary: "Associative/commutative canonical sum head (`+`).",
            details: "Flattens nested sums, folds numeric constants (dropping exact `0` while preserving inexact `0.0`), sorts terms canonically, and combines like terms (`2x + 3x -> 5*x`). `Add()` is `0`.",
            examples: &[
                ("sym x\nAdd(3x, 1, -x, 4)", "5 + 2*x"),
                ("sym x\nWithHead([1, x, x^2], Add)", "1 + x + x^2"),
            ],
            see_also: &["Subtract", "Multiply", "Chop", "FullForm"],
        },
        BuiltinId::SUB => DocEntry {
            name: "Subtract",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Subtract(a, b)", "Subtract(x)", "a - b"],
            summary: "Subtraction / unary negation callable (`a - b`, lowered canonically to `Add(a, Multiply(-1, b))`).",
            details: "Handy with `_` partial application in pipelines (`xs | Map(_, Subtract(_, 1))`). Exact cancellation (`x - x`) simplifies to exact `0`.",
            examples: &[
                ("sym x\n[Subtract(10, 3), Subtract(x + 2, x)]", "[7, 2]"),
            ],
            see_also: &["Add", "Negate"],
        },
        BuiltinId::MUL => DocEntry {
            name: "Multiply",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Multiply(x1, x2, ...)", "a * b"],
            summary: "Associative/commutative canonical product head (`*`).",
            details: "Flattens nested products, folds numeric factors, annihilates immediately on exact `0` (`0 * x -> 0`) while preserving symbolic structure on inexact `0.0` (`0.0 * x -> 0.0*x`), drops exact `1`, and merges equal-base exponents (`x * x^2 -> x^3`). `Multiply()` is `1`.",
            examples: &[
                ("sym x\n[0 * x, 0.0 * x, Multiply(2, x, x^2)]", "[0, 0.0*x, 2*x^3]"),
            ],
            see_also: &["Divide", "Power", "Add", "Chop"],
        },
        BuiltinId::DIV => DocEntry {
            name: "Divide",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Divide(a, b)", "a / b"],
            summary: "Exact/numeric division (`a / b`), producing reduced `Rational`s on integers and `Multiply(a, Power(b, -1))` symbolically.",
            details: "Exact integer division constructs reduced `Rational`s (`6 / 8 -> 3/4`, `6 / 3 -> 2`). Dividing by exact `0` or inexact `0.0` raises `DivisionByZero`.",
            examples: &[
                ("sym x\n[6 / 8, Divide(x^3, x)]", "[3/4, x^2]"),
            ],
            see_also: &["Rational", "Multiply", "Power", "Mod", "Remainder"],
        },
        BuiltinId::POW => DocEntry {
            name: "Power",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Power(base, exp)", "base ^ exp"],
            summary: "Canonical exponentiation head (`base ^ exp`).",
            details: "Folds `x^0 -> 1`, `x^1 -> x`, `1^x -> 1`, exact integer/rational powers, and inexact float powers (Model A `min(p1, p2)`). Branch-cut safe: `(x^a)^b` collapses to `x^(a*b)` iff `b` is an exact integer or `x` is known `Positive`. `0^0` raises `DomainError`.",
            examples: &[
                ("sym x, p: Positive\n[(x^2)^3, (x^2)^(1/2), (p^2)^(1/2)]", "[x^6, (x^2)^(1/2), p]"),
            ],
            see_also: &["^", "Sqrt", "CubeRoot", "Exp"],
        },
        BuiltinId::NEG => DocEntry {
            name: "Negate",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Negate(x)", "-x"],
            summary: "Unary negation callable (`-x`, lowered canonically to `Multiply(-1, x)`).",
            details: "Negates concrete numbers across all numeric tiers (keeping `-0.0` canonicalized to `0.0`) and multiplies symbolic expressions by `-1`.",
            examples: &[
                ("[1, -2, 3] | Map(_, Negate)", "[-1, 2, -3]"),
            ],
            see_also: &["Subtract", "Multiply"],
        },
        BuiltinId::RATIONAL => DocEntry {
            name: "Rational",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["Rational(numerator, denominator)"],
            summary: "Constructs an exact reduced rational number `numerator / denominator` from two exact integers.",
            details: "Canonical `FullForm` constructor for exact fractions (`FullForm(1/3) == \"Rational(1, 3)\"`). Automatically reduces by `gcd` with positive denominator and demotes `denominator == 1` to `Int` / `BigInt`. Raises `DivisionByZero` when `denominator == 0`, and `TypeError` on non-integer arguments.",
            examples: &[
                ("[Rational(6, 8), Rational(-4, -2), FullForm(1/3)]", "[3/4, 2, \"Rational(1, 3)\"]"),
            ],
            see_also: &["Divide", "IsRational", "IsInteger", "FullForm"],
        },
        BuiltinId::EQ => DocEntry {
            name: "Equal",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Equal(lhs, rhs)"],
            summary: "Symbolic equality relation constructor.",
            details: "Folds to concrete `Bool` when both arguments are concrete numbers (by mathematical value, so `Equal(0, 0.0) -> true` whereas concrete `0 == 0.0` is `false`) or identical canonical values, and compares lists element by element; otherwise interns a canonically ordered `Equal(a, b)` node for `Piecewise` or equation solving.",
            examples: &[
                ("sym x\n[Equal(2, 4/2), Equal(x, x), Equal(x^2, 1)]", "[true, true, Equal(1, x^2)]"),
            ],
            see_also: &["Unequal", "Less", "LessEqual", "Greater", "GreaterEqual", "Piecewise"],
        },
        BuiltinId::NE => DocEntry {
            name: "Unequal",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Unequal(lhs, rhs)"],
            summary: "Symbolic inequality (`!=`) relation constructor.",
            details: "Folds to `Bool` on concrete numbers, `Bool`s, `Str`s, or identical canonical expressions; otherwise constructs `Unequal(a, b)`.",
            examples: &[
                ("sym x\n[Unequal(1, 2), Unequal(x, x), Unequal(x, 0)]", "[true, false, Unequal(0, x)]"),
            ],
            see_also: &["Equal", "Piecewise"],
        },
        BuiltinId::LT => DocEntry {
            name: "Less",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Less(lhs, rhs)"],
            summary: "Symbolic strict less-than (`<`) relation constructor.",
            details: "Evaluates to concrete `Bool` when both arguments are finite concrete numbers; otherwise constructs `Less(lhs, rhs)` for `Piecewise` guards and symbolic rewriting.",
            examples: &[
                ("sym x\n[Less(1/3, 0.5), Less(x, 0)]", "[true, Less(x, 0)]"),
            ],
            see_also: &["LessEqual", "Greater", "GreaterEqual", "Equal", "Piecewise"],
        },
        BuiltinId::LE => DocEntry {
            name: "LessEqual",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["LessEqual(lhs, rhs)"],
            summary: "Symbolic less-than-or-equal (`<=`) relation constructor.",
            details: "Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `LessEqual(lhs, rhs)`.",
            examples: &[
                ("sym x\n[LessEqual(3, 3), LessEqual(x, 1)]", "[true, LessEqual(x, 1)]"),
            ],
            see_also: &["Less", "Greater", "GreaterEqual", "Piecewise"],
        },
        BuiltinId::GT => DocEntry {
            name: "Greater",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Greater(lhs, rhs)"],
            summary: "Symbolic strict greater-than (`>`) relation constructor.",
            details: "Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Greater(lhs, rhs)`.",
            examples: &[
                ("sym x\n[Greater(5, 2), Greater(x, 0)]", "[true, Greater(x, 0)]"),
            ],
            see_also: &["GreaterEqual", "Less", "LessEqual", "Piecewise"],
        },
        BuiltinId::GE => DocEntry {
            name: "GreaterEqual",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["GreaterEqual(lhs, rhs)"],
            summary: "Symbolic greater-than-or-equal (`>=`) relation constructor.",
            details: "Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `GreaterEqual(lhs, rhs)`.",
            examples: &[
                ("sym x\n[GreaterEqual(2, 5), GreaterEqual(x, 0)]", "[false, GreaterEqual(x, 0)]"),
            ],
            see_also: &["Greater", "Less", "LessEqual", "Piecewise"],
        },
        BuiltinId::LIST => DocEntry {
            name: "List",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["List(x1, x2, ...)", "[x1, x2, ...]"],
            summary: "Variadic constructor and canonical head of all 1D lists, rulesets, and N-D packed tensors.",
            details: "`List(a, b, c)` evaluates to `[a, b, c]`, `Head([1, 2, 3])` returns `List`, and `WithHead(f(a, b), List)` converts an expression's arguments into `[a, b]`.",
            examples: &[
                ("sym f, a, b\n[List(1, 2, 3), Head([1, 2]), WithHead(f(a, b), List)]", "[[1, 2, 3], List, [a, b]]"),
            ],
            see_also: &["Head", "WithHead", "IsList", "FullForm"],
        },
        BuiltinId::INDEX => DocEntry {
            name: "Index",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Index(target, idx1, ...)", "target[idx1, ...]"],
            summary: "Canonical constructor and expression head for 1-based indexing and slicing (`target[idx1, ...]`).",
            details: "Evaluates concretely (supporting `end` and `Range` zero-copy views) when `target` (`List` or `Str`) and all indices/slice bounds are concrete; lifts to `Index(...)` when symbolic, enabling pattern matching on subscripted expressions (`a[i] => ...` or `Index(a, i) => ...`).",
            examples: &[
                ("sym v, i\nlet e = v[i + 1]\n[e.head, e.arguments, Index([10, 20, 30], 2..end)]", "[Index, [v, 1 + i], [20, 30]]"),
            ],
            see_also: &["Part", "SetPart", "end", "..", "FullForm"],
        },

        // --- Elementary Math ---
        BuiltinId::SIN => DocEntry {
            name: "Sin",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Sin(x)"],
            summary: "Sine function (radians).",
            details: "Folds `Sin(0) -> 0`, evaluates concretely on `Float` (`f64`) and `BigFloat(p)` at precision `p`, and stays exact (`Sin(1)`, `Sin(Pi/7)`) on non-zero exact/symbolic inputs until `EvaluateFloat64` or `EvaluateBigFloat`.",
            examples: &[
                ("sym x\n[Sin(0), Sin(x), EvaluateBigFloat(Sin(Pi / 6), digits: 20)]", "[0, Sin(x), 0.5]"),
            ],
            see_also: &["Cos", "Tan", "ArcSin", "Sinh", "Pi"],
        },
        BuiltinId::COS => DocEntry {
            name: "Cos",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Cos(x)"],
            summary: "Cosine function (radians).",
            details: "Folds `Cos(0) -> 1`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `Cos(x)`.",
            examples: &[
                ("[Cos(0), EvaluateBigFloat(Cos(Pi / 3), digits: 20)]", "[1, 0.5]"),
            ],
            see_also: &["Sin", "Tan", "ArcCos", "Cosh"],
        },
        BuiltinId::TAN => DocEntry {
            name: "Tan",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Tan(x)"],
            summary: "Tangent function (radians).",
            details: "Folds `Tan(0) -> 0`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `Tan(x)`.",
            examples: &[
                ("[Tan(0), EvaluateBigFloat(Tan(Pi / 4), digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["Sin", "Cos", "ArcTan", "Tanh"],
        },
        BuiltinId::ASIN => DocEntry {
            name: "ArcSin",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcSin(x)"],
            summary: "Inverse sine (`arcsin(x)` in `[-Pi/2, Pi/2]`).",
            details: "Folds `ArcSin(0) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.",
            examples: &[
                ("[ArcSin(0), EvaluateBigFloat(6 * ArcSin(1/2) / Pi, digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["Sin", "ArcCos", "ArcTan", "ArcSinh"],
        },
        BuiltinId::ACOS => DocEntry {
            name: "ArcCos",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcCos(x)"],
            summary: "Inverse cosine (`arccos(x)` in `[0, Pi]`).",
            details: "Folds `ArcCos(1) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.",
            examples: &[
                ("[ArcCos(1), EvaluateBigFloat(3 * ArcCos(1/2) / Pi, digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["Cos", "ArcSin", "ArcTan", "ArcCosh"],
        },
        BuiltinId::ATAN => DocEntry {
            name: "ArcTan",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcTan(x)"],
            summary: "Inverse tangent (`arctan(x)` in `(-Pi/2, Pi/2)`).",
            details: "Folds `ArcTan(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[ArcTan(0), EvaluateBigFloat(4 * ArcTan(1) - Pi, digits: 30) | Chop]", "[0, 0]"),
            ],
            see_also: &["Tan", "ArcTan2", "ArcTanh"],
        },
        BuiltinId::ATAN2 => DocEntry {
            name: "ArcTan2",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcTan2(y, x)"],
            summary: "Two-argument quadrant-aware angle `arctan2(y, x)` in `(-Pi, Pi]`.",
            details: "Folds `ArcTan2(0, x) -> 0` when `x` is known `Positive`, raises `DomainError` at `(0, 0)`, evaluates on floats at `min(p_y, p_x)`, and lifts exact/symbolic arguments.",
            examples: &[
                ("[ArcTan2(0, 5), EvaluateBigFloat(4 * ArcTan2(1, 1) / Pi, digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["ArcTan", "Sin", "Cos"],
        },
        BuiltinId::SINH => DocEntry {
            name: "Sinh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Sinh(x)"],
            summary: "Hyperbolic sine `(e^x - e^-x) / 2`.",
            details: "Folds `Sinh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[Sinh(0), EvaluateBigFloat(Sinh(Ln(2)), digits: 20)]", "[0, 0.75]"),
            ],
            see_also: &["Cosh", "Tanh", "ArcSinh", "Exp"],
        },
        BuiltinId::COSH => DocEntry {
            name: "Cosh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Cosh(x)"],
            summary: "Hyperbolic cosine `(e^x + e^-x) / 2`.",
            details: "Folds `Cosh(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[Cosh(0), EvaluateBigFloat(Cosh(Ln(2)), digits: 20)]", "[1, 1.25]"),
            ],
            see_also: &["Sinh", "Tanh", "ArcCosh", "Exp"],
        },
        BuiltinId::TANH => DocEntry {
            name: "Tanh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Tanh(x)"],
            summary: "Hyperbolic tangent `Sinh(x) / Cosh(x)`.",
            details: "Folds `Tanh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[Tanh(0), EvaluateBigFloat(Tanh(Ln(2)), digits: 20)]", "[0, 0.6]"),
            ],
            see_also: &["Sinh", "Cosh", "ArcTanh"],
        },
        BuiltinId::ASINH => DocEntry {
            name: "ArcSinh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcSinh(x)"],
            summary: "Inverse hyperbolic sine `Ln(x + Sqrt(x^2 + 1))`.",
            details: "Folds `ArcSinh(0) -> 0`, defined on all real numbers, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[ArcSinh(0), EvaluateBigFloat(Sinh(ArcSinh(3)), digits: 20)]", "[0, 3.0]"),
            ],
            see_also: &["Sinh", "ArcCosh", "ArcTanh"],
        },
        BuiltinId::ACOSH => DocEntry {
            name: "ArcCosh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcCosh(x)"],
            summary: "Inverse hyperbolic cosine `Ln(x + Sqrt(x^2 - 1))` for `x >= 1`.",
            details: "Folds `ArcCosh(1) -> 0`, raises `DomainError` on concrete reals `< 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[ArcCosh(1), EvaluateBigFloat(Cosh(ArcCosh(5)), digits: 20)]", "[0, 5.0]"),
            ],
            see_also: &["Cosh", "ArcSinh", "ArcTanh"],
        },
        BuiltinId::ATANH => DocEntry {
            name: "ArcTanh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ArcTanh(x)"],
            summary: "Inverse hyperbolic tangent `Ln((1 + x) / (1 - x)) / 2` for `|x| < 1`.",
            details: "Folds `ArcTanh(0) -> 0`, raises `DomainError` when `|x| >= 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[ArcTanh(0), EvaluateBigFloat(Tanh(ArcTanh(1/2)), digits: 20)]", "[0, 0.5]"),
            ],
            see_also: &["Tanh", "ArcSinh", "ArcCosh"],
        },
        BuiltinId::EXP => DocEntry {
            name: "Exp",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Exp(x)"],
            summary: "Natural exponential `e^x` (Euler's constant `e` is `Exp(1)`).",
            details: "Folds `Exp(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and keeps `Exp(1)` exact Tier 3 symbolic until numeric evaluation.",
            examples: &[
                ("[Exp(0), IsPositive(Exp(1)), EvaluateBigFloat(Exp(1), digits: 20)]", "[1, true, 2.7182818284590452353]"),
            ],
            see_also: &["Ln", "Power", "Pi"],
        },
        BuiltinId::LN => DocEntry {
            name: "Ln",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Ln(x)"],
            summary: "Natural logarithm `ln(x)`.",
            details: "Folds `Ln(1) -> 0`, raises `DomainError` on `0` or negative floats (`x <= 0`), evaluates on positive `Float` / `BigFloat`, and lifts positive exact/symbolic inputs.",
            examples: &[
                ("[Ln(1), EvaluateBigFloat(Ln(Exp(3)), digits: 20)]", "[0, 3.0]"),
            ],
            see_also: &["Exp", "LogSpace"],
        },
        BuiltinId::ABS => DocEntry {
            name: "Abs",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Abs(x)"],
            summary: "Absolute value `|x|`.",
            details: "Evaluates concretely across all numeric tiers (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`), folds `Abs(p) -> p` when `p` is known `Positive`, and lifts general symbolic expressions to `Abs(x)`.",
            examples: &[
                ("sym x, p: Positive\n[Abs(-7/3), Abs(p), Abs(x)]", "[7/3, p, Abs(x)]"),
            ],
            see_also: &["IsPositive", "Chop"],
        },
        BuiltinId::SQRT => DocEntry {
            name: "Sqrt",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Sqrt(x)"],
            summary: "Principal square root (`x^(1/2)`).",
            details: "Lowers to canonical `Power(x, Rational(1, 2))`: simplifies exact rational/integer perfect squares (`Sqrt(9/16) -> 3/4`), evaluates positive floats, raises `DomainError` on negative concrete floats, and matches in patterns (`Sqrt(u) => ...`).",
            examples: &[
                ("[Sqrt(9/16), Sqrt(2)^2, EvaluateBigFloat(Sqrt(2), digits: 20)]", "[3/4, 2, 1.4142135623730950488]"),
            ],
            see_also: &["CubeRoot", "Power"],
        },
        BuiltinId::CBRT => DocEntry {
            name: "CubeRoot",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["CubeRoot(x)"],
            summary: "Real cube root (preserving negative real roots: `CubeRoot(-8) -> -2`).",
            details: "Extracts exact cube roots of integers and rationals (`CubeRoot(-27/8) -> -3/2`), evaluates all real `Float` and `BigFloat` values, and lifts non-perfect-cube exact/symbolic inputs into `CubeRoot(x)`.",
            examples: &[
                ("[CubeRoot(-27/8), CubeRoot(5), EvaluateBigFloat(CubeRoot(-8.0), digits: 20)]", "[-3/2, CubeRoot(5), -2.0]"),
            ],
            see_also: &["Sqrt", "Power"],
        },
        BuiltinId::AGM => DocEntry {
            name: "Agm",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Agm(x, y)"],
            summary: "Arithmetic-geometric mean of `x` and `y`.",
            details: "Folds `Agm(x, x) -> x` and zero endpoints to `0`, evaluates quadratically fast on same-sign `Float` and `BigFloat` operands (raising `DomainError` on opposite signs), and lifts exact/symbolic inputs.",
            examples: &[
                ("[Agm(3, 3), EvaluateBigFloat(Agm(1, Sqrt(2)), digits: 20)]", "[3, 1.1981402347355922074]"),
            ],
            see_also: &["Sqrt", "EvaluateBigFloat"],
        },
        BuiltinId::FLOOR => DocEntry {
            name: "Floor",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Floor(x)"],
            summary: "Greatest exact integer `<= x`.",
            details: "Evaluates any finite concrete number (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`) to an exact `Int` or `BigInt`, folds idempotently on `Integer`-domain symbols and rounding heads (`Floor(Ceiling(x)) -> Ceiling(x)`), and lifts symbolically otherwise.",
            examples: &[
                ("sym k: Integer, x\n[Floor(7/2), Floor(-7/2), Floor(k), Floor(x)]", "[3, -4, k, Floor(x)]"),
            ],
            see_also: &["Ceiling", "Truncate", "Round", "Mod"],
        },
        BuiltinId::CEIL => DocEntry {
            name: "Ceiling",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Ceiling(x)"],
            summary: "Least exact integer `>= x`.",
            details: "Evaluates any finite concrete number to an exact `Int` or `BigInt`, folds on known-integer expressions, and lifts symbolically otherwise.",
            examples: &[
                ("[Ceiling(7/2), Ceiling(-7/2), Ceiling(4.0)]", "[4, -3, 4]"),
            ],
            see_also: &["Floor", "Truncate", "Round"],
        },
        BuiltinId::TRUNC => DocEntry {
            name: "Truncate",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Truncate(x)"],
            summary: "Exact integer part of `x` rounded toward `0`.",
            details: "Satisfies `x == Truncate(x) + Remainder(x, 1)` for all finite real numbers. Returns an exact `Int` or `BigInt` on concrete numbers and lifts symbolically otherwise.",
            examples: &[
                ("[Truncate(7/2), Truncate(-7/2), Truncate(-3.9)]", "[3, -3, -3]"),
            ],
            see_also: &["Floor", "Ceiling", "Round", "Remainder"],
        },
        BuiltinId::ROUND => DocEntry {
            name: "Round",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Round(x)"],
            summary: "Nearest exact integer to `x`, rounding half-way cases to even (`Nearest` / bankers' rounding).",
            details: "Evaluates any finite concrete number (`5/2 -> 2`, `7/2 -> 4`, `-5/2 -> -2`) to an exact `Int` or `BigInt`, and lifts symbolically otherwise.",
            examples: &[
                ("[Round(5/2), Round(7/2), Round(-5/2), Round(2.6)]", "[2, 4, -2, 3]"),
            ],
            see_also: &["Floor", "Ceiling", "Truncate"],
        },
        BuiltinId::MOD => DocEntry {
            name: "Mod",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Mod(x, y)"],
            summary: "Floored modulo `x - y * Floor(x / y)` (takes the sign of divisor `y`).",
            details: "`Mod(x, 1)` extracts the `[0, 1)` fractional part. Exact inputs stay exact (`Int`/`BigInt`/`Rational`); float inputs compute exact dyadic remainders rounded to `min(p_x, p_y)`. Raises `DivisionByZero` when `y == 0` or `0.0`.",
            examples: &[
                ("[Mod(-7, 3), Mod(7, -3), Mod(17/5, 1), Mod(-17/5, 1)]", "[2, -2, 2/5, 3/5]"),
            ],
            see_also: &["Remainder", "Floor", "RealDigits"],
        },
        BuiltinId::REM => DocEntry {
            name: "Remainder",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["Remainder(x, y)"],
            summary: "Truncated remainder `x - y * Truncate(x / y)` (takes the sign of dividend `x`).",
            details: "Satisfies `x == y * Truncate(x / y) + Remainder(x, y)`. Preserves exactness on exact inputs and `min(p_x, p_y)` on floats; raises `DivisionByZero` when `y == 0` or `0.0`.",
            examples: &[
                ("[Remainder(-7, 3), Remainder(7, -3), Remainder(-17/5, 1)]", "[-1, 1, -2/5]"),
            ],
            see_also: &["Mod", "Truncate"],
        },

        // --- Numeric Tower, Precision & Base Digits ---
        BuiltinId::BF => DocEntry {
            name: "BigFloat",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "BigFloat(val)",
                "BigFloat(val, bits)",
                "BigFloat(val, bits: 256)",
                "BigFloat(val, digits: d)",
            ],
            summary: "Constructs an arbitrary-precision `BigFloat` from a concrete number or decimal string.",
            details: "`bits` and `digits` (`p = ceil(d * log2(10))`) are mutually exclusive, defaulting to `bits: 256`. Passing a decimal `Str` such as `BigFloat(\"0.1\", digits: 50)` parses directly to `p` bits without `f64` truncation, and serves as the lossless `FullForm` representation for `BigFloat` values. For symbolic expressions (`Pi`, `Sqrt(2)`), use `EvaluateBigFloat`.",
            examples: &[
                ("let x = BigFloat(\"0.1\", digits: 30)\n[x, PrecisionBits(x)]", "[0.1, 100]"),
            ],
            see_also: &["EvaluateBigFloat", "EvaluateFloat64", "PrecisionBits", "RealDigits", "FullForm"],
        },
        BuiltinId::EVAL_BF => DocEntry {
            name: "EvaluateBigFloat",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "EvaluateBigFloat(expr)",
                "EvaluateBigFloat(expr, bits)",
                "EvaluateBigFloat(expr, bits: 256)",
                "EvaluateBigFloat(expr, digits: d)",
            ],
            summary: "Evaluates symbolic constants (`Pi`) and exact subtrees in `BigFloat` arithmetic.",
            details: "Walks `expr` (including lists and tensors) at `p + 32` internal guard bits before rounding the final result to `p` bits (`bits: 256` default, or `digits: d`), while respecting Model A `min(p0, p)` on already-inexact float leaves.",
            examples: &[
                ("EvaluateBigFloat(Sqrt(2) + Sin(Pi / 4), digits: 25)", "2.121320343559642573202533"),
            ],
            see_also: &["BigFloat", "EvaluateFloat64", "PrecisionBits", "Chop", "RealDigits"],
        },
        BuiltinId::EVAL_F64 => DocEntry {
            name: "EvaluateFloat64",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["EvaluateFloat64(expr)"],
            summary: "Coerces exact numbers, `Pi`, and elementary expressions across DAGs, lists, and tensors to hardware `Float` (`f64`, 53 bits).",
            details: "Unresolved symbolic subexpressions remain symbolic with numeric constants converted to `f64`.",
            examples: &[
                ("EvaluateFloat64([1/2, Pi])", "[0.5, 3.141592653589793]"),
            ],
            see_also: &["EvaluateBigFloat", "BigFloat", "Chop"],
        },
        BuiltinId::PREC_BITS => DocEntry {
            name: "PrecisionBits",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["PrecisionBits(x)"],
            summary: "Returns the mantissa bit precision of a floating-point value (`53` for `Float`, `p` for `BigFloat(p)`).",
            details: "Raises `TypeError` on exact numbers or non-float values.",
            examples: &[
                ("[PrecisionBits(1.0), PrecisionBits(BigFloat(1, bits: 128)), PrecisionBits(1.0 + BigFloat(1, bits: 200))]", "[53, 128, 53]"),
            ],
            see_also: &["BigFloat", "EvaluateBigFloat", "IsFloat"],
        },
        BuiltinId::CHOP => DocEntry {
            name: "Chop",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "Chop(expr)",
                "Chop(expr, tolerance)",
                "Chop(expr, tolerance: 1e-12)",
            ],
            summary: "Replaces inexact `Float` and `BigFloat` values satisfying `|v| < tolerance` with exact `0`.",
            details: "Because inexact `0.0` never annihilates symbols (`0.0 * x -> 0.0*x`), `Chop` cleanly restores exact symbolic cancellation across expressions, lists, and packed tensors (`0.0 * x | Chop -> 0`). Accepts `Float`, `BigFloat`, `Rational`, or `Int` tolerances `>= 0`.",
            examples: &[
                ("sym x\n(1e-15 * x + 2.0) | Chop", "2.0"),
                ("EvaluateBigFloat(Sin(Pi), digits: 30) | Chop(_, tolerance: BigFloat(\"1e-25\", digits: 30))", "0"),
            ],
            see_also: &["EvaluateFloat64", "EvaluateBigFloat", "Multiply"],
        },
        BuiltinId::REAL_DIGITS => DocEntry {
            name: "RealDigits",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "RealDigits(x)",
                "RealDigits(x, length, base: 10, at: exp - 1)",
            ],
            summary: "Extracts base-`base` digits of `|x|` into `[digitsList, exp]` where `digitsList` is always a flat integer list.",
            details: "Represents `|x| ~ sum(d_i * base^(exp - i))`. Omitting `at:` starts at the leading nonzero digit (`exp - 1`); passing `at: -1` starts immediately after the radix point (`base^-1`), preserving leading fractional zeros. Non-terminating `Rational`s require an explicit `length` (never returning nested repeating cycles). On `Float` / `BigFloat(p)`, rounds `|x|` once to its `D = floor(p * log_b(2))` significant base-`b` digits and raises `DomainError` if `length` asks for places beyond available precision.",
            examples: &[
                ("RealDigits(12345)", "[[1, 2, 3, 4, 5], 5]"),
                ("RealDigits(3 / 1000, 5, at: -1)", "[[0, 0, 3, 0, 0], 0]"),
                ("EvaluateBigFloat(Pi, digits: 20) | RealDigits(_, 10, at: -1) | First", "[1, 4, 1, 5, 9, 2, 6, 5, 3, 5]"),
            ],
            see_also: &["FromDigits", "EvaluateBigFloat", "Mod", "ToString", "Join"],
        },
        BuiltinId::FROM_DIGITS => DocEntry {
            name: "FromDigits",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "FromDigits(digits, base: 10)",
                "FromDigits([digits, exp], base: 10)",
            ],
            summary: "Reconstructs an exact `Int`, `BigInt`, or `Rational` from a flat digit list or `[digits, exp]` pair.",
            details: "`FromDigits([d_1, ..., d_k], base: b)` computes the exact integer `sum(d_i * b^(k - i))`; `FromDigits([digits, exp], base: b)` scales by `b^(exp - k)` to produce an exact integer or reduced `Rational`. Digits outside `0..base-1` raise `DomainError`.",
            examples: &[
                ("[FromDigits([2, 0, 2, 6]), FromDigits([[1, 2, 5], 1]), FromDigits([1, 1, 1, 1], base: 2)]", "[2026, 5/4, 15]"),
            ],
            see_also: &["RealDigits", "Join"],
        },

        // --- Unified Sequences (`List` & `Str`), Text & Forms ---
        BuiltinId::LEN => DocEntry {
            name: "Length",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Length(seq)"],
            summary: "Returns the top-level element count of a `List` or Unicode scalar (`char`) count of a `Str` in `O(1)`.",
            details: "On matrices/tensors of shape `[m, n, ...]`, returns the leading axis length `m` (use `Shape(M)` for full dimensions). On `Str`, counts Unicode code points (`Length(\"π\") == 1`), not raw UTF-8 bytes (`Bytes(\"π\")` has length `2`).",
            examples: &[
                ("[Length([10, 20, 30]), Length(\"α + β\"), Length(Zeros([3, 5]))]", "[3, 5, 3]"),
            ],
            see_also: &["Shape", "Bytes", "Characters", "end"],
        },
        BuiltinId::FIRST => DocEntry {
            name: "First",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["First(seq)"],
            summary: "Returns the first element of a `List` or first character (length-1 `Str`) of a `Str` (`seq[1]`).",
            details: "Raises `OneBasedIndexOutOfBounds` on an empty `List` (`[]`) or empty `Str` (`\"\"`).",
            examples: &[
                ("[First([10, 20, 30]), First(\"πr^2\")]", "[10, \"π\"]"),
            ],
            see_also: &["Last", "Rest", "Take", ".."],
        },
        BuiltinId::LAST => DocEntry {
            name: "Last",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Last(seq)"],
            summary: "Returns the last element of a `List` or last character (length-1 `Str`) of a `Str` (`seq[end]`).",
            details: "Raises `OneBasedIndexOutOfBounds` on `[]` or `\"\"`.",
            examples: &[
                ("[Last([10, 20, 30]), Last(\"cardinal\")]", "[30, \"l\"]"),
            ],
            see_also: &["First", "Rest", "end"],
        },
        BuiltinId::REST => DocEntry {
            name: "Rest",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Rest(seq)"],
            summary: "Returns `seq[2..end]` as an `O(1)` zero-copy view on a non-empty `List` or `Str`.",
            details: "Returns `[]` / `\"\"` on length-1 inputs, and raises `OneBasedIndexOutOfBounds` on empty `[]` / `\"\"`.",
            examples: &[
                ("[Rest([10, 20, 30]), Rest(\"abc\"), Rest(\"a\")]", "[[20, 30], \"bc\", \"\"]"),
            ],
            see_also: &["First", "Drop", "Take"],
        },
        BuiltinId::TAKE => DocEntry {
            name: "Take",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Take(seq, n)"],
            summary: "Takes the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.",
            details: "Satisfies `Join(Take(s, k), Drop(s, k)) == s` for `0 <= k <= Length(s)`. Raises `OneBasedIndexOutOfBounds` if `|n| > Length(seq)`.",
            examples: &[
                ("[Take([1, 2, 3, 4], 2), Take(\"abcdef\", -3)]", "[[1, 2], \"def\"]"),
            ],
            see_also: &["Drop", "First", "Last", ".."],
        },
        BuiltinId::DROP => DocEntry {
            name: "Drop",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Drop(seq, n)"],
            summary: "Drops the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.",
            details: "`Drop(digits, -10)` cleanly strips trailing guard digits without copying. Raises `OneBasedIndexOutOfBounds` if `|n| > Length(seq)`.",
            examples: &[
                ("[Drop([1, 2, 3, 4], 2), Drop(\"0891199\", -2)]", "[[3, 4], \"08911\"]"),
            ],
            see_also: &["Take", "Rest", ".."],
        },
        BuiltinId::REVERSE => DocEntry {
            name: "Reverse",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Reverse(seq)"],
            summary: "Reverses top-level elements/rows of a `List` or Unicode scalar values of a `Str`.",
            details: "On packed 2D/N-D tensors, reverses axis 1 in `O(1)` via a negative-stride view.",
            examples: &[
                ("[Reverse([1, 2, 3]), Reverse(\"αβγ\")]", "[[3, 2, 1], \"γβα\"]"),
            ],
            see_also: &["Transpose", "Range"],
        },
        BuiltinId::JOIN => DocEntry {
            name: "Join",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "Join(itemsList, separator: ...)",
                "Join(x1, x2, ..., separator: ...)",
            ],
            summary: "Concatenates `Str`s, `List`s, or positional `Expr`s sharing the exact same head (with zero automatic coercion).",
            details: "Unary `Join(xs, separator: ...)` joins the elements of `xs`; variadic `Join(a, b, ...)` joins two or more arguments directly. Every item (and optional `separator:`) must have the same head/type (`Str -> Str`, `List -> List`, `Expr(h) -> Expr(h)`). Passing numbers (`Join([1, 2])`) or mixed heads raises `TypeError`—convert scalars explicitly with `Map(_, ToString)` first. Joining an empty list requires `separator:` (e.g. `Join([], separator: \"\")` or `Join([], separator: [])`) to disambiguate the target monoid.",
            examples: &[
                ("[0, 8, 9, 1] | Map(_, ToString) | Join", "\"0891\""),
                ("Join([\"a\", \"b\", \"c\"], separator: \", \")", "\"a, b, c\""),
                ("sym f, a, b, c\n[Join([1, 2], [3, 4]), Join(f(a, b), f(c))]", "[[1, 2, 3, 4], f(a, b, c)]"),
            ],
            see_also: &["Split", "ToString", "Characters", "Flatten"],
        },
        BuiltinId::PAD_LEFT => DocEntry {
            name: "PadLeft",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "PadLeft(str, width, padding: \" \")",
                "PadLeft(list, width, padding: elem)",
            ],
            summary: "Left-pads a `Str` or `List` to at least `width` elements/characters (returning `seq` unchanged if `Length(seq) >= width`).",
            details: "On `Str`, `padding` defaults to `\" \"` and must be a single-character `Str`. On `List`, `padding` is required.",
            examples: &[
                ("[PadLeft(\"891\", 5, padding: \"0\"), PadLeft([8, 9, 1], 5, padding: 0)]", "[\"00891\", [0, 0, 8, 9, 1]]"),
            ],
            see_also: &["PadRight", "ToString", "Join"],
        },
        BuiltinId::PAD_RIGHT => DocEntry {
            name: "PadRight",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "PadRight(str, width, padding: \" \")",
                "PadRight(list, width, padding: elem)",
            ],
            summary: "Right-pads a `Str` or `List` to at least `width` elements/characters.",
            details: "On `Str`, `padding` defaults to `\" \"` and must be a single-character `Str`. On `List`, `padding` is required.",
            examples: &[
                ("[PadRight(\"hi\", 5, padding: \".\"), PadRight([1, 2], 4, padding: 0)]", "[\"hi...\", [1, 2, 0, 0]]"),
            ],
            see_also: &["PadLeft"],
        },
        BuiltinId::SPLIT => DocEntry {
            name: "Split",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "Split(str)",
                "Split(str, separator)",
                "Split(str, separator: sep)",
                "Split(list, delimiter)",
            ],
            summary: "Splits a `Str` or `List` into a `List` of zero-copy slices.",
            details: "On `Str`, `Split(s)` splits on Unicode whitespace runs (dropping leading/trailing whitespace), while `Split(s, sep)` splits on non-empty substring `sep` (inverse of `Join(_, separator: sep)`). On `List`, `Split(xs, delim)` splits at top-level elements logically equal (`==`) to `delim`.",
            examples: &[
                ("[Split(\"  a  b\\tc \"), Split(\"x,y,,z\", \",\")]", "[[\"a\", \"b\", \"c\"], [\"x\", \"y\", \"\", \"z\"]]"),
                ("Split([1, 0, 2, 3, 0, 4], 0)", "[[1], [2, 3], [4]]"),
            ],
            see_also: &["Join", "Characters", "Trim", "Chunk"],
        },
        BuiltinId::CHUNK => DocEntry {
            name: "Chunk",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "Chunk(seq, size)",
                "Chunk(seq, size, step: s)",
            ],
            summary: "Partitions or windows a `List` or `Str` into zero-copy chunks of length `size`.",
            details: "Without `step:`, partitions `seq` into contiguous chunks of `size` (including a shorter trailing remainder chunk if `Length(seq) % size != 0`, or packing uniform 1D slices as a zero-copy 2D `StridedBuf`). With `step: s`, emits full sliding windows of length `size` advancing by `s`.",
            examples: &[
                ("[Chunk(1..5, 2), Chunk(\"0891129268\", 5), Chunk(\"abcd\", 2, step: 1)]", "[[[1, 2], [3, 4], [5]], [\"08911\", \"29268\"], [\"ab\", \"bc\", \"cd\"]]"),
            ],
            see_also: &["Reshape", "Split", "Take"],
        },
        BuiltinId::TO_STR => DocEntry {
            name: "ToString",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["ToString(x)"],
            summary: "Formats any value into a human-readable `Str` (acting as the identity on `Str`, and `InputForm` on other values).",
            details: "`ToString(\"abc\")` returns `\"abc\"` without adding extra quotes, so `ToString` is idempotent (`ToString(ToString(x)) == ToString(x)`). Use `InputForm(x)` when you want strings quoted as valid Cardinal literals.",
            examples: &[
                ("sym x\n[ToString(42), ToString(3/4), ToString(x - 1), ToString(\"hi\")]", "[\"42\", \"3/4\", \"-1 + x\", \"hi\"]"),
            ],
            see_also: &["InputForm", "FullForm", "Join", "Characters", "IsString"],
        },
        BuiltinId::INPUT_FORM => DocEntry {
            name: "InputForm",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["InputForm(x)"],
            summary: "Formats `x` as a `Str` containing readable, valid Cardinal surface syntax.",
            details: "Renders infix operators (`+`, `-`, `*`, `/`, `^`, `..`, `[...]`), quotes and escapes strings (`InputForm(\"hi\") == \"\\\"hi\\\"\"`), prints built-in callables by name (`Sin`), and formats declarative `=>` rules cleanly.",
            examples: &[
                ("sym x, y\n[InputForm(x - 2*y / x^2), InputForm(\"hi\")]", "[\"x - 2*y/x^2\", \"\\\"hi\\\"\"]"),
            ],
            see_also: &["FullForm", "ToString"],
        },
        BuiltinId::FULL_FORM => DocEntry {
            name: "FullForm",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["FullForm(x)"],
            summary: "Formats `x` as a `Str` showing its zero-sugar canonical `Head(arg1, ...)` M-expression structure.",
            details: "Every symbolic node, list (`List(...)`), exact fraction (`Rational(p, q)`), and arbitrary-precision float (`BigFloat(\"...\", bits: p)`) is rendered explicitly without infix sugar—both revealing the exact canonical DAG seen by pattern matching and round-tripping as valid Cardinal input.",
            examples: &[
                ("sym x\n[FullForm(1/3 - 2x^2), FullForm([1, 2])]", "[\"Add(Rational(1, 3), Multiply(-2, Power(x, 2)))\", \"List(1, 2)\"]"),
            ],
            see_also: &["InputForm", "ToString", "Head", "Arguments"],
        },
        BuiltinId::CHARS => DocEntry {
            name: "Characters",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Characters(str)"],
            summary: "Splits a `Str` into a `List` of length-1 Unicode scalar `Str`s.",
            details: "Satisfies `Characters(s) | Join(_, separator: \"\") == s` for every string `s`.",
            examples: &[
                ("Characters(\"αβγ\")", "[\"α\", \"β\", \"γ\"]"),
            ],
            see_also: &["Join", "Bytes", "Length"],
        },
        BuiltinId::BYTES => DocEntry {
            name: "Bytes",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Bytes(str)"],
            summary: "Returns the UTF-8 byte sequence (`0..=255`) of `str` as a packed `DenseInt` list.",
            details: "Inverse of `FromBytes`.",
            examples: &[
                ("[Bytes(\"AZ\"), Bytes(\"π\")]", "[[65, 90], [207, 128]]"),
            ],
            see_also: &["FromBytes", "Characters", "Length"],
        },
        BuiltinId::FROM_BYTES => DocEntry {
            name: "FromBytes",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["FromBytes(byteList)"],
            summary: "Constructs a validated UTF-8 `Str` from a 1D integer list of bytes (`0..=255`).",
            details: "Raises `DomainError` if any element is outside `0..=255` or if the byte sequence is not valid UTF-8.",
            examples: &[
                ("FromBytes([207, 128, 32, 61, 32, 51])", "\"π = 3\""),
            ],
            see_also: &["Bytes", "Characters"],
        },
        BuiltinId::TRIM => DocEntry {
            name: "Trim",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["Trim(str)"],
            summary: "Removes leading and trailing Unicode whitespace as a zero-copy `Str` slice.",
            details: "Shares the parent string's backing `Arc<str>` buffer.",
            examples: &[
                ("Trim(\"  \\t hello cardinal \\n \")", "\"hello cardinal\""),
            ],
            see_also: &["Split", "PadLeft", "PadRight"],
        },

        // --- Vectors, Matrices & Tensors ---
        BuiltinId::RANGE => DocEntry {
            name: "Range",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "Range(start, stop)",
                "Range(start, stop, step: 1)",
            ],
            summary: "Generates an eager 1-based inclusive sequence from `start` through `stop` by `step` (or lifts symbolically).",
            details: "Supports `Int`, `BigInt`, `Rational`, `Float`, `BigFloat`, and symbolic bounds/steps (producing unboxed `DenseInt` / `DenseFloat` when concrete). Inside `seq[...]`, a direct `Range(a, b, step: k)` lowers to a strided slice without materializing an index vector. With inexact operands, `stop` is included (as exactly `stop`) when reached up to rounding error. Raises `DomainError` when `step == 0`.",
            examples: &[
                ("Range(0.0, 0.3, step: 0.1)", "[0.0, 0.1, 0.2, 0.3]"),
                ("[Range(1, 10, step: 3), Range(5, 1, step: -2), Range(0, 1, step: 1/4)]", "[[1, 4, 7, 10], [5, 3, 1], [0, 1/4, 1/2, 3/4, 1]]"),
            ],
            see_also: &["..", "LinearSpace", "LogSpace", "Tabulate"],
        },
        BuiltinId::LINSPACE => DocEntry {
            name: "LinearSpace",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["LinearSpace(start, stop, n)"],
            summary: "Generates `n` evenly spaced points from `start` to `stop` inclusive.",
            details: "Produces exact `Rational`/symbolic grids when `start` and `stop` are exact/symbolic, and unboxed `DenseFloat` / `BigFloat` grids when floating-point.",
            examples: &[
                ("[LinearSpace(0, 1, 5), LinearSpace(0.0, 1.0, 3)]", "[[0, 1/4, 1/2, 3/4, 1], [0.0, 0.5, 1.0]]"),
            ],
            see_also: &["LogSpace", "Range", "Tabulate"],
        },
        BuiltinId::LOGSPACE => DocEntry {
            name: "LogSpace",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["LogSpace(a, b, n)"],
            summary: "Generates `n` logarithmically spaced points `[10^x_1, ..., 10^x_n]` for `x` in `LinearSpace(a, b, n)`.",
            details: "Stays exact (`1`, `10`, `1/10`) when `LinearSpace(a, b, n)` produces exact integer exponents.",
            examples: &[
                ("LogSpace(-1, 2, 4)", "[1/10, 1, 10, 100]"),
            ],
            see_also: &["LinearSpace", "Power"],
        },
        BuiltinId::TABULATE => DocEntry {
            name: "Tabulate",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "Tabulate(n, i => expr)",
                "Tabulate([d1, d2, ...], (i1, i2, ...) => expr)",
            ],
            summary: "Eagerly builds a 1D `List` or packed N-D tensor by invoking a callable at 1-based coordinates.",
            details: "Pre-allocates a flat buffer in a single pass, optimistically packing unboxed `i64` (`DenseInt`/`TensorInt`) or `f64` (`DenseFloat`/`TensorFloat`) and promoting on the fly to `Generic`/`TensorGeneric` when elements are exact rationals, `BigFloat`s, or symbolic.",
            examples: &[
                ("Tabulate(4, i => i^2)", "[1, 4, 9, 16]"),
                ("Tabulate([2, 3], (i, j) => 1 / (i + j - 1))", "[[1, 1/2, 1/3], [1/2, 1/3, 1/4]]"),
            ],
            see_also: &["Fill", "Zeros", "Ones", "IdentityMatrix", "Outer"],
        },
        BuiltinId::FILL => DocEntry {
            name: "Fill",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "Fill(n, val)",
                "Fill([d1, d2, ...], val)",
            ],
            summary: "Creates a 1D `List` or packed N-D tensor filled with `val`.",
            details: "Automatically selects `DenseInt`/`TensorInt`, `DenseFloat`/`TensorFloat`, or `Generic`/`TensorGeneric` based on `val`.",
            examples: &[
                ("[Fill(3, \"x\"), Fill([2, 2], 7)]", "[[\"x\", \"x\", \"x\"], [[7, 7], [7, 7]]]"),
            ],
            see_also: &["Zeros", "Ones", "Tabulate"],
        },
        BuiltinId::ZEROS => DocEntry {
            name: "Zeros",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["Zeros(n)", "Zeros([d1, d2, ...])"],
            summary: "Creates a 1D vector or packed N-D tensor of exact `0` (`Int(0)`).",
            details: "Uses exact `0` (so `0 * x -> 0`), backed by unboxed `DenseInt` / `TensorInt`.",
            examples: &[
                ("Zeros([2, 3])", "[[0, 0, 0], [0, 0, 0]]"),
            ],
            see_also: &["Ones", "IdentityMatrix", "Fill"],
        },
        BuiltinId::ONES => DocEntry {
            name: "Ones",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["Ones(n)", "Ones([d1, d2, ...])"],
            summary: "Creates a 1D vector or packed N-D tensor of exact `1` (`Int(1)`).",
            details: "Backed by unboxed `DenseInt` / `TensorInt`.",
            examples: &[
                ("Ones([2, 2])", "[[1, 1], [1, 1]]"),
            ],
            see_also: &["Zeros", "IdentityMatrix", "Fill"],
        },
        BuiltinId::EYE => DocEntry {
            name: "IdentityMatrix",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["IdentityMatrix(n)"],
            summary: "Constructs the `n x n` exact identity matrix (`1` on diagonal, `0` off-diagonal).",
            details: "Backed by `TensorInt`.",
            examples: &[
                ("IdentityMatrix(3)", "[[1, 0, 0], [0, 1, 0], [0, 0, 1]]"),
            ],
            see_also: &["Diagonal", "Zeros", "Ones"],
        },
        BuiltinId::DIAG => DocEntry {
            name: "Diagonal",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "Diagonal(vecOrMat)",
                "Diagonal(vecOrMat, offset: 0)",
            ],
            summary: "Constructs a diagonal matrix from a 1D vector, or extracts the `offset`-th diagonal of a 2D matrix.",
            details: "`offset > 0` selects super-diagonals; `offset < 0` selects sub-diagonals. When building a matrix from an inexact `Float` vector, off-diagonal entries remain exact `Int(0)` (using `TensorGeneric` so `0` vs `0.0` is strictly preserved).",
            examples: &[
                ("let m = Diagonal([10, 20], offset: 1)\n[m, Diagonal(m, offset: 1)]", "[[[0, 10, 0], [0, 0, 20], [0, 0, 0]], [10, 20]]"),
            ],
            see_also: &["IdentityMatrix", "Transpose"],
        },
        BuiltinId::SYM_VEC => DocEntry {
            name: "SymbolVector",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "SymbolVector(prefix, n)",
                "SymbolVector(prefix, n, domain: Complex)",
            ],
            summary: "Allocates a 1-based vector `[prefix_1, ..., prefix_n]` of fresh symbolic atoms.",
            details: "`domain` may be `Complex`, `Real`, `Positive`, or `Integer` (as a `Str` or `Sym`).",
            examples: &[
                ("SymbolVector(\"q\", 3, domain: \"Real\")", "[q_1, q_2, q_3]"),
            ],
            see_also: &["SymbolMatrix", "sym", "Tabulate"],
        },
        BuiltinId::SYM_MAT => DocEntry {
            name: "SymbolMatrix",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "SymbolMatrix(prefix, [m, n])",
                "SymbolMatrix(prefix, [m, n], domain: Complex)",
            ],
            summary: "Allocates an `m x n` packed `TensorGeneric` matrix of fresh symbolic atoms `prefix_i_j`.",
            details: "Generates valid, parseable Cardinal identifiers (`a_1_1`..`a_m_n`) and supports `O(1)` strided `Transpose` and submatrix slicing.",
            examples: &[
                ("SymbolMatrix(\"a\", [2, 2])", "[[a_1_1, a_1_2], [a_2_1, a_2_2]]"),
            ],
            see_also: &["SymbolVector", "sym", "Transpose"],
        },
        BuiltinId::SHAPE => DocEntry {
            name: "Shape",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["Shape(listOrTensor)"],
            summary: "Returns the rectangular dimension list `[d1, d2, ...]` of a `List` or packed `Tensor`.",
            details: "For ragged nested lists where row shapes differ, returns the outer length `[Length(xs)]`.",
            examples: &[
                ("[Shape(1..5), Shape(Zeros([2, 3, 4])), Shape([[1, 2], [3]])]", "[[5], [2, 3, 4], [2]]"),
            ],
            see_also: &["Length", "Reshape", "Transpose"],
        },
        BuiltinId::FLATTEN => DocEntry {
            name: "Flatten",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "Flatten(list)",
                "Flatten(list, depth: d)",
            ],
            summary: "Flattens nested `List`s/tensors completely (`depth` omitted) or up to `d` nesting levels.",
            details: "Never flattens `Str` characters (`Str` is atomic with respect to nested list flattening; use `Characters(s)` to split strings). Preserves unboxed `DenseInt` / `DenseFloat` when homogeneous.",
            examples: &[
                ("let t = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]]\n[Flatten(t, depth: 1), Flatten(t)]", "[[[1, 2], [3, 4], [5, 6], [7, 8]], [1, 2, 3, 4, 5, 6, 7, 8]]"),
            ],
            see_also: &["FlattenHead", "Reshape", "Join"],
        },
        BuiltinId::FLATTEN_HEAD => DocEntry {
            name: "FlattenHead",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["FlattenHead(expr, head)"],
            summary: "Flattens nested applications of `head` across an expression DAG with `ExprId` memoization.",
            details: "Useful for custom associative user heads `f(f(a, b), c) -> f(a, b, c)`.",
            examples: &[
                ("sym f, a, b, c\nFlattenHead(f(a, f(b, c)), f)", "f(a, b, c)"),
            ],
            see_also: &["Flatten", "Join", "WithHead"],
        },
        BuiltinId::RESHAPE => DocEntry {
            name: "Reshape",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["Reshape(listOrTensor, newShape)"],
            summary: "Reshapes a `List` or `Tensor` into `newShape` (in `O(1)` zero-copy when already contiguous).",
            details: "Total element count `product(newShape)` must equal the input element count (`DomainError` otherwise).",
            examples: &[
                ("Reshape(1..6, [2, 3])", "[[1, 2, 3], [4, 5, 6]]"),
            ],
            see_also: &["Shape", "Flatten", "Transpose", "Chunk"],
        },
        BuiltinId::TRANSPOSE => DocEntry {
            name: "Transpose",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["Transpose(matOrTensor)"],
            summary: "Reverses all axes of a rank `>= 2` matrix or tensor in `O(1)` by permuting strides without copying data.",
            details: "For custom axis permutations on rank `>= 3` tensors, use `PermuteAxes`.",
            examples: &[
                ("Reshape(1..6, [2, 3]) | Transpose", "[[1, 4], [2, 5], [3, 6]]"),
            ],
            see_also: &["PermuteAxes", "Reshape", "Shape"],
        },
        BuiltinId::PERMUTE_AXES => DocEntry {
            name: "PermuteAxes",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["PermuteAxes(tensor, axes1Based)"],
            summary: "Permutes the axes of a packed N-D tensor in `O(1)` according to a 1-based permutation vector.",
            details: "`axes1Based` must be a valid permutation of `1..=rank`.",
            examples: &[
                ("Zeros([2, 3, 4]) | PermuteAxes(_, [3, 1, 2]) | Shape", "[4, 2, 3]"),
            ],
            see_also: &["Transpose", "Shape"],
        },

        // --- Higher-Order & Iterative Combinators ---
        BuiltinId::MAP => DocEntry {
            name: "Map",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Map(seq, f)"],
            summary: "Maps unary callable `f` across top-level elements/rows of a `List` or characters of a `Str`, returning a `List`.",
            details: "Always returns a `List` (auto-packing unboxed scalars or rectangular rows). To map over leaf scalars of an N-D matrix/tensor while preserving shape, use `MapElements`.",
            examples: &[
                ("[Map(1..4, x => x^2), Map(\"abc\", c => Join(c, \"!\"))]", "[[1, 4, 9, 16], [\"a!\", \"b!\", \"c!\"]]"),
            ],
            see_also: &["MapElements", "Filter", "Fold", "Join"],
        },
        BuiltinId::MAP_ELEMENTS => DocEntry {
            name: "MapElements",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["MapElements(listOrTensor, f)"],
            summary: "Maps `f` across all leaf scalar elements of a nested `List` or N-D `Tensor`, preserving container shape.",
            details: "Executes flat contiguous buffer loops on packed tensors.",
            examples: &[
                ("IdentityMatrix(2) | MapElements(_, x => x + 10)", "[[11, 10], [10, 11]]"),
            ],
            see_also: &["Map", "Tabulate"],
        },
        BuiltinId::FILTER => DocEntry {
            name: "Filter",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Filter(seq, pred)"],
            summary: "Keeps elements of a `List` (`-> List`) or characters of a `Str` (`-> Str`) where `pred(item)` returns `true`.",
            details: "`pred` must return a concrete `Bool`.",
            examples: &[
                ("[Filter(1..6, x => Mod(x, 2) == 0), Filter(\"a-b-c\", c => c != \"-\")]", "[[2, 4, 6], \"abc\"]"),
            ],
            see_also: &["Map", "Fold"],
        },
        BuiltinId::FOLD => DocEntry {
            name: "Fold",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Fold(seq, init, (acc, item) => nextAcc)"],
            summary: "Left-folds a binary callable across a `List` or `Str` starting from `init`.",
            details: "`Fold(1..100, 0, Add)` sums `1..100` eagerly without deep recursion.",
            examples: &[
                ("[Fold(1..5, 0, Add), Fold(\"abc\", \">\", (a, c) => Join(a, c))]", "[15, \">abc\"]"),
            ],
            see_also: &["Scan", "Nest", "Map"],
        },
        BuiltinId::SCAN => DocEntry {
            name: "Scan",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Scan(seq, init, (state, item) => nextState)"],
            summary: "Prefix scan over a `List` or `Str`, returning `[acc_1, acc_2, ..., acc_n]`.",
            details: "Returns `[]` when `seq` is empty.",
            examples: &[
                ("Scan(1..5, 0, Add)", "[1, 3, 6, 10, 15]"),
            ],
            see_also: &["Fold", "NestList"],
        },
        BuiltinId::ZIP => DocEntry {
            name: "Zip",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Zip(seq1, seq2, ...)"],
            summary: "Zips one or more `List` and/or `Str` sequences up to the shortest length.",
            details: "Automatically packs uniform numeric tuples into a 2D `TensorInt` / `TensorFloat`.",
            examples: &[
                ("[Zip([1, 2, 3], [10, 20]), Zip(\"ab\", [1, 2])]", "[[[1, 10], [2, 20]], [[\"a\", 1], [\"b\", 2]]]"),
            ],
            see_also: &["ZipWith", "Transpose"],
        },
        BuiltinId::ZIP_WITH => DocEntry {
            name: "ZipWith",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["ZipWith(seqA, seqB, (a, b) => expr)"],
            summary: "Combines two `List` or `Str` sequences elementwise up to the shorter length in a single pass.",
            details: "Avoids allocating intermediate `[a, b]` tuple lists.",
            examples: &[
                ("ZipWith([1, 2, 3], [10, 20, 30], Add)", "[11, 22, 33]"),
            ],
            see_also: &["Zip", "Outer", "Map"],
        },
        BuiltinId::OUTER => DocEntry {
            name: "Outer",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Outer(listA, listB, (a, b) => expr)"],
            summary: "Generalized outer product producing an `m x n` matrix `[f(a_i, b_j)]`.",
            details: "Automatically packs homogeneous numeric/symbolic outputs into `TensorInt`, `TensorFloat`, or `TensorGeneric`.",
            examples: &[
                ("Outer([1, 2], [10, 20, 30], Multiply)", "[[10, 20, 30], [20, 40, 60]]"),
            ],
            see_also: &["Tabulate", "ZipWith"],
        },
        BuiltinId::NEST => DocEntry {
            name: "Nest",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Nest(f, x, n)"],
            summary: "Applies unary callable `f` `n` times starting from `x` (`f(f(...f(x)...))`).",
            details: "`Nest(f, x, 0)` returns `x`.",
            examples: &[
                ("Nest(x => 2x + 1, 1, 4)", "31"),
            ],
            see_also: &["NestList", "NestWhile", "Fold"],
        },
        BuiltinId::NEST_LIST => DocEntry {
            name: "NestList",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["NestList(f, x, n)"],
            summary: "Returns the trajectory `[x, f(x), f(f(x)), ..., f^n(x)]` of length `n + 1`.",
            details: "Pre-allocates `n + 1` elements.",
            examples: &[
                ("NestList(x => 2x, 1, 4)", "[1, 2, 4, 8, 16]"),
            ],
            see_also: &["Nest", "NestWhile", "Scan"],
        },
        BuiltinId::NEST_WHILE => DocEntry {
            name: "NestWhile",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &[
                "NestWhile(f, x, cond)",
                "NestWhile(f, x, cond, maxSteps: 1000)",
            ],
            summary: "Repeatedly updates `x = f(x)` while `cond(x)` evaluates to `true`, bounded by `maxSteps`.",
            details: "Raises `StepLimitExceeded` if `cond(x)` is still `true` after `maxSteps` iterations (preventing runaway infinite loops).",
            examples: &[
                ("let s = BigFloat(2, digits: 30)\nlet r = NestWhile(x => (x + s / x) / 2, BigFloat(1, digits: 30), x => Abs(x^2 - s) > BigFloat(\"1e-25\", digits: 30))\nChop(r^2 - 2, tolerance: BigFloat(\"1e-24\", digits: 30))", "0"),
            ],
            see_also: &["Nest", "NestList"],
        },
        BuiltinId::COLLECT => DocEntry {
            name: "Collect",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["Collect(exprOrList, ruleOrRuleset)"],
            summary: "Extracts all transformed matches of `rule` across an expression/list DAG in postorder.",
            details: "Memoizes visited `ExprId`s so shared subgraphs are traversed once without exponential blowup, returning unique matches in postorder.",
            examples: &[
                ("sym x, y\nCollect(Sin(x)^2 + Sin(2y), Sin(u) => u)", "[x, 2*y]"),
            ],
            see_also: &["Symbols", "Rewrite"],
        },

        // --- AST Inspection, Pattern Guards & Rewriting ---
        BuiltinId::HEAD => DocEntry {
            name: "Head",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Head(exprOrList)", "expr.head"],
            summary: "Returns the head of an `Expr` or `List` (as a `Builtin` when built-in, including `List` and `Index`, or head name `Str` for user heads).",
            details: "Raises `TypeError` on atomic values (`Int`, `Float`, `Str`, `Sym`, `Bool`).",
            examples: &[
                ("sym f, x\n[Head(x + 1), Head(Sin(x)), Head(f(x)), Head([1, 2])]", "[Add, Sin, \"f\", List]"),
            ],
            see_also: &["Arguments", "KeywordArguments", "WithHead", "FullForm"],
        },
        BuiltinId::ARGS => DocEntry {
            name: "Arguments",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Arguments(exprOrList)", "expr.arguments"],
            summary: "Returns the 1-based positional arguments `List` of an `Expr` (or `list` itself for a `List`).",
            details: "Raises `TypeError` on atomic values.",
            examples: &[
                ("sym x, y\n(2x + y).arguments", "[2*x, y]"),
            ],
            see_also: &["Head", "KeywordArguments", "Part"],
        },
        BuiltinId::KWARGS => DocEntry {
            name: "KeywordArguments",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["KeywordArguments(exprOrList)", "expr.keywordArguments"],
            summary: "Returns the canonically key-sorted `[[keyStr, val], ...]` keyword-argument pairs of an `Expr`.",
            details: "Returns `[]` on `List`s or `Expr`s with no keyword arguments.",
            examples: &[
                ("sym h, x\n[h(x, a: 1, b: 2) == h(x, b: 2, a: 1), h(x, a: 1, b: 2).keywordArguments]", "[true, [[\"a\", 1], [\"b\", 2]]]"),
            ],
            see_also: &["Head", "Arguments"],
        },
        BuiltinId::WITH_HEAD => DocEntry {
            name: "WithHead",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["WithHead(exprOrList, newHead)"],
            summary: "Replaces the head of `exprOrList` with `newHead` (`Builtin`, `Sym`, or `Str`) and re-canonicalizes.",
            details: "`WithHead([a, b, c], Add)` sums a list symbolically or numerically (`a + b + c`).",
            examples: &[
                ("sym x\n[WithHead([1, 2, 3], Multiply), WithHead(x + 2, Multiply)]", "[6, 2*x]"),
            ],
            see_also: &["Head", "Arguments", "Join", "List"],
        },
        BuiltinId::SYMBOLS => DocEntry {
            name: "Symbols",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Symbols(val)"],
            summary: "Returns the sorted list of distinct leaf `Sym` atoms appearing in `val`.",
            details: "Collects variable/indeterminate `Sym` leaves (excluding applied function heads `f(...)`, whereas `Contains` / `FreeOf` check both leaves and applied heads). Uses 64-bit `sym_bloom` filters and DAG memoization.",
            examples: &[
                ("sym x, y, z\nSymbols([y + x^2, Sin(x)])", "[x, y]"),
            ],
            see_also: &["Contains", "FreeOf", "IsSymbol"],
        },
        BuiltinId::PART => DocEntry {
            name: "Part",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "Part(val, index)",
                "Part(val, [i1, i2, ...])",
            ],
            summary: "Extracts a 1-based element or nested sub-part across `List`, `Tensor`, `Str`, and `Expr`.",
            details: "Handy in pipelines (`xs | Part(_, 1)`) where postfix `_[1]` is disallowed.",
            examples: &[
                ("sym x, y\n[Part([10, 20], 2), Part(\"abc\", 3), Part(Sin(x + y), [1, 2])]", "[20, \"c\", y]"),
            ],
            see_also: &["SetPart", "UpdatePart", "First"],
        },
        BuiltinId::SET_PART => DocEntry {
            name: "SetPart",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "SetPart(target, indexOrPath, newVal)",
            ],
            summary: "Functionally returns `target` with the 1-based `indexOrPath` replaced by `newVal`.",
            details: "Uses compacting copy-on-write on `List`/`Tensor` buffers (transparently demoting tensors to ragged lists on shape-changing updates), requires a length-1 `Str` when updating a character inside `Str`, and re-canonicalizes updated `Expr` nodes.",
            examples: &[
                ("sym x\n[SetPart([1, 2, 3], 2, 99), SetPart(\"cat\", 1, \"b\"), SetPart(x + 1, 1, 10)]", "[[1, 99, 3], \"bat\", 10 + x]"),
            ],
            see_also: &["UpdatePart", "Part"],
        },
        BuiltinId::UPDATE_PART => DocEntry {
            name: "UpdatePart",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "UpdatePart(target, indexOrPath, f)",
            ],
            summary: "Functionally replaces `Part(target, path)` with `f(Part(target, path))`.",
            details: "Equivalent to `SetPart(target, path, f(Part(target, path)))`.",
            examples: &[
                ("UpdatePart([[1, 2], [3, 4]], [2, 1], x => 10x)", "[[1, 2], [30, 4]]"),
            ],
            see_also: &["SetPart", "Part"],
        },
        BuiltinId::PIECEWISE => DocEntry {
            name: "Piecewise",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "Piecewise([guard1 => val1, guard2 => val2, ...])",
                "Piecewise([[guard1, val1], [guard2, val2], ...])",
            ],
            summary: "Symbolic/concrete guarded conditional expression.",
            details: "Drops `false` branches, returns `val` immediately when the first remaining branch guard is `true`, truncates unreachable branches after `true`, and lifts unresolved symbolic guards (`GreaterEqual(x, 0)`) into a canonical `Piecewise` node that re-evaluates automatically under `Substitute`.",
            examples: &[
                ("sym x\nlet p = Piecewise([GreaterEqual(x, 0) => x, true => -x])\n[p, Substitute(p, ^x => -7)]", "[Piecewise([GreaterEqual(x, 0) => x, true => -x]), 7]"),
            ],
            see_also: &["if", "Equal", "Less", "GreaterEqual", "Substitute"],
        },
        BuiltinId::IS_NUMBER => DocEntry {
            name: "IsNumber",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsNumber(x)"],
            summary: "Returns `true` iff `x` is a concrete number (`Int`, `BigInt`, `Rational`, `Float`, or `BigFloat`).",
            details: "Note that symbolic constants like `Pi` and `Sqrt(2)` are `Expr` nodes (`IsNumber(Pi) == false`). Auto-hoisted when used in `where` guards.",
            examples: &[
                ("[IsNumber(42), IsNumber(1/3), IsNumber(1.5), IsNumber(Pi)]", "[true, true, true, false]"),
            ],
            see_also: &["IsInteger", "IsRational", "IsFloat", "IsReal"],
        },
        BuiltinId::IS_INTEGER => DocEntry {
            name: "IsInteger",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsInteger(x)"],
            summary: "Returns `true` iff `x` is a concrete exact integer (`Int` or `BigInt`).",
            details: "Because reduced rationals with denominator `1` demote canonically (`6 / 3 -> 2`), `IsInteger(6 / 3)` is `true` while `IsInteger(2.0)` and `IsInteger(1/2)` are `false`. Auto-hoisted onto pattern slot bindings in `where` guards.",
            examples: &[
                ("[IsInteger(5), IsInteger(10^30), IsInteger(6 / 3), IsInteger(5.0), IsInteger(1/2)]", "[true, true, true, false, false]"),
            ],
            see_also: &["IsRational", "IsNumber", "Floor"],
        },
        BuiltinId::IS_RATIONAL => DocEntry {
            name: "IsRational",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsRational(x)"],
            summary: "Returns `true` iff `x` is an exact rational number (`Int`, `BigInt`, or `Rational`).",
            details: "Auto-hoisted in `where` guards.",
            examples: &[
                ("[IsRational(7), IsRational(3/4), IsRational(0.75)]", "[true, true, false]"),
            ],
            see_also: &["Rational", "IsInteger", "IsFloat", "IsNumber"],
        },
        BuiltinId::IS_FLOAT => DocEntry {
            name: "IsFloat",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsFloat(x)"],
            summary: "Returns `true` iff `x` is an inexact floating-point number (`Float` or `BigFloat`).",
            details: "Auto-hoisted in `where` guards.",
            examples: &[
                ("[IsFloat(0.0), IsFloat(BigFloat(1)), IsFloat(0)]", "[true, true, false]"),
            ],
            see_also: &["PrecisionBits", "BigFloat", "IsNumber"],
        },
        BuiltinId::IS_SYM => DocEntry {
            name: "IsSymbol",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsSymbol(x)"],
            summary: "Returns `true` iff `x` is a symbolic atom (`Sym`).",
            details: "Auto-hoisted in `where` guards (e.g. `Diff` rules verifying the differentiation variable is a symbol).",
            examples: &[
                ("sym x\n[IsSymbol(x), IsSymbol(x + 1), IsSymbol(Pi)]", "[true, false, false]"),
            ],
            see_also: &["sym", "Symbols", "FreeOf"],
        },
        BuiltinId::IS_STR => DocEntry {
            name: "IsString",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsString(x)"],
            summary: "Returns `true` iff `x` is a `Str`.",
            details: "Auto-hoisted onto pattern slot bindings in `where` guards.",
            examples: &[
                ("[IsString(\"hi\"), IsString([\"hi\"]), IsString(42)]", "[true, false, false]"),
            ],
            see_also: &["ToString", "IsList"],
        },
        BuiltinId::IS_LIST => DocEntry {
            name: "IsList",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsList(x)"],
            summary: "Returns `true` iff `x` is a `List` (1D vector, ruleset, nested list, or packed N-D tensor).",
            details: "Auto-hoisted onto pattern slot bindings in `where` guards.",
            examples: &[
                ("[IsList([1, 2]), IsList(IdentityMatrix(2)), IsList(\"ab\")]", "[true, true, false]"),
            ],
            see_also: &["List", "IsString", "Length", "Shape"],
        },
        BuiltinId::IS_POSITIVE => DocEntry {
            name: "IsPositive",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsPositive(x)"],
            summary: "Returns `true` if `x` is statically known to be strictly positive (`> 0`).",
            details: "Recognizes positive numbers, `sym p: Positive`, `Pi`, `Exp(r)` / `Cosh(r)` for known-real `r`, positive sums/products, and positive-base real powers. Auto-hoisted in `where` guards.",
            examples: &[
                ("sym p: Positive, x: Real\n[IsPositive(p + 1), IsPositive(Exp(x)), IsPositive(x)]", "[true, true, false]"),
            ],
            see_also: &["IsReal", "sym", "Abs"],
        },
        BuiltinId::IS_REAL => DocEntry {
            name: "IsReal",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["IsReal(x)"],
            summary: "Returns `true` if `x` is statically known to be real-valued.",
            details: "Recognizes finite numbers, `Real` / `Positive` / `Integer` symbols, `Pi`, real-preserving elementary/rounding heads, and closed sums/products/integer powers. Auto-hoisted in `where` guards.",
            examples: &[
                ("sym r: Real, z\n[IsReal(Sin(r) + Pi), IsReal(z)]", "[true, false]"),
            ],
            see_also: &["IsPositive", "sym"],
        },
        BuiltinId::CONTAINS => DocEntry {
            name: "Contains",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Contains(val, symAtom)"],
            summary: "Returns `true` iff `symAtom` occurs inside `val` as a leaf or applied head (`O(1)` bloom-filtered fast path).",
            details: "Second argument must evaluate to a `Sym`. Dual of `FreeOf`.",
            examples: &[
                ("sym x, y\n[Contains(Sin(x^2 + 1), x), Contains(Sin(x^2 + 1), y)]", "[true, false]"),
            ],
            see_also: &["FreeOf", "Symbols"],
        },
        BuiltinId::FREE_OF => DocEntry {
            name: "FreeOf",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["FreeOf(val, symAtom)"],
            summary: "Returns `true` iff `symAtom` does not occur anywhere inside `val` (`!Contains(val, symAtom)`).",
            details: "Uses 64-bit `sym_bloom` filters for 1-cycle absence checks; essential in symbolic differentiation/integration guards (`(c, v) => 0 where FreeOf(c, v)`).",
            examples: &[
                ("sym x, t\n[FreeOf(2x + 1, t), FreeOf(2x + t, t)]", "[true, false]"),
            ],
            see_also: &["Contains", "Symbols"],
        },
        BuiltinId::SUBST => DocEntry {
            name: "Substitute",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "Substitute(expr, ^x => v1, ^y => v2, ...)",
                "Substitute(expr, [^x => v1, ^y => v2])",
            ],
            summary: "Simultaneous outermost-first substitution of pinned symbols or concrete subexpressions.",
            details: "Validates that every rule LHS is a concrete/pinned target (`^x`, literals, or compound patterns with zero unpinned wildcards), raising `UnpinnedSubstTarget` on bare `x => v` so forgotten `^` pins never wipe out `expr`. Matches original subtrees outermost-first without descending into replacements or re-matching rebuilt parents, runs as a single pass with no size or depth budget, and skips `Piecewise` branches whose guard becomes `false`.",
            examples: &[
                ("sym x, y\nSubstitute(x^2 + 2y, ^x => y, ^y => x)", "2*x + y^2"),
            ],
            see_also: &["^", "Rewrite", "RewriteBottomUp"],
        },
        BuiltinId::REWRITE => DocEntry {
            name: "Rewrite",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "Rewrite(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)",
            ],
            summary: "Bounded fixpoint term rewriting (alias for `RewriteFixpoint`).",
            details: "Applies `rules` (`Rule` or `List<Rule>`) bottom-up until fixpoint, halting immediately with a minimal loop diagnostic (`CycleDetected`) on cycles or budget error (`StepBudgetExceeded`, `NodeBudgetExceeded`, `DepthBudgetExceeded`) on blowup. Include `+ ..rest` / `* ..rest` when matching a subset of summands/factors inside larger `Add`/`Multiply` expressions.",
            examples: &[
                ("sym x\nlet pyth = Sin(a)^2 + Cos(a)^2 + ..rest => 1 + rest\nRewrite(5 + Sin(2x)^2 + Cos(2x)^2, pyth)", "6"),
            ],
            see_also: &["RewriteFixpoint", "RewriteOnce", "RewriteBottomUp", "RewriteTopDown", "Substitute"],
        },
        BuiltinId::REWRITE_FIXPOINT => DocEntry {
            name: "RewriteFixpoint",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "RewriteFixpoint(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)",
            ],
            summary: "Iterates bottom-up DAG rewriting until `expr` reaches a normal form or hits an explicit safety bound.",
            details: "Identical to `Rewrite(expr, rules, ...)`.",
            examples: &[
                ("sym f, x\nRewriteFixpoint(f(f(f(x))), f(u) => u)", "x"),
            ],
            see_also: &["Rewrite", "RewriteBottomUp", "RewriteTopDown", "RewriteOnce"],
        },
        BuiltinId::REWRITE_ONCE => DocEntry {
            name: "RewriteOnce",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["RewriteOnce(expr, rules)"],
            summary: "Attempts at most one root-level rule replacement on `expr`, returning `expr` unchanged on miss.",
            details: "Unlike a direct call `rules(expr)` (which raises `MatchError` if no clause matches), `RewriteOnce` returns `expr` untouched when unmatched. For full tree passes, use `RewriteBottomUp`, `RewriteTopDown`, or `Rewrite`.",
            examples: &[
                ("sym f, x\n[RewriteOnce(f(f(x)), f(u) => u), RewriteOnce(x + 1, f(u) => u)]", "[f(x), 1 + x]"),
            ],
            see_also: &["Rewrite", "RewriteTopDown", "RewriteBottomUp"],
        },
        BuiltinId::REWRITE_BOTTOM_UP => DocEntry {
            name: "RewriteBottomUp",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "RewriteBottomUp(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)",
            ],
            summary: "Single-pass postorder (children-before-parent) DAG rewrite with shared-subgraph memoization.",
            details: "Visits each unique DAG node once, rewriting children first and then attempting `rules` once at the rebuilt parent.",
            examples: &[
                ("sym h, x\nRewriteBottomUp(h(h(x)), h(u) => [u])", "[[x]]"),
            ],
            see_also: &["RewriteTopDown", "RewriteFixpoint", "Substitute"],
        },
        BuiltinId::REWRITE_TOP_DOWN => DocEntry {
            name: "RewriteTopDown",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "RewriteTopDown(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)",
            ],
            summary: "Single-pass preorder (outermost-first) DAG rewrite with shared-subgraph memoization.",
            details: "Attempts `rules` at each node before descending into its children; once a node matches, its replacement is left untouched within the pass (use `Rewrite` / `RewriteFixpoint` for repeated application).",
            examples: &[
                ("sym g, x\n[RewriteTopDown(g(g(x)) + 1, g(u) => [u]), RewriteTopDown(x + 1, ^x => Sin(x))]", "[1 + [g(x)], 1 + Sin(x)]"),
            ],
            see_also: &["RewriteBottomUp", "RewriteFixpoint", "RewriteOnce"],
        },

        other => panic!(
            "missing `builtin_doc` entry for BuiltinId({}, {:?})",
            other.0,
            other.name()
        ),
    }
}

/// Returns every documented language construct, prelude constant/head, and builtin sorted by `DocCategory`.
pub fn all_doc_entries() -> Vec<DocEntry> {
    let mut raw: Vec<DocEntry> = Vec::with_capacity(SYNTAX_DOCS.len() + 1 + BuiltinId::ALL.len());
    raw.extend_from_slice(SYNTAX_DOCS);
    raw.push(prelude_doc(PreludeId::Pi));
    for &bid in BuiltinId::ALL {
        raw.push(builtin_doc(bid));
    }

    let mut out = Vec::with_capacity(raw.len());
    for &cat in DocCategory::ALL {
        for entry in &raw {
            if entry.category == cat {
                out.push(*entry);
            }
        }
    }
    out
}

/// Resolves a CLI / REPL help query (`Sin`, `=>`, `pipe`, `sequences`, `RealDigits`, ...) to a `DocLookup`.
pub fn lookup_doc(query: &str) -> Option<DocLookup> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let entries = all_doc_entries();

    // 1. Exact name match:
    if let Some(&e) = entries.iter().find(|e| e.name == q) {
        return Some(DocLookup::Entry(e));
    }

    // 2. Category match (`syntax`, `numeric`, `math`, `sequences`, `tensors`, `combinators`, `rewriting`):
    if let Some(cat) = DocCategory::from_query(q) {
        if let Some(&exact_op) = entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(q))
        {
            return Some(DocLookup::Entry(exact_op));
        }
        let cat_entries: Vec<DocEntry> = entries
            .into_iter()
            .filter(|e| e.category == cat)
            .collect();
        return Some(DocLookup::Category(cat, cat_entries));
    }

    // 3. Exact alias or case-insensitive name/alias match:
    if let Some(&e) = entries
        .iter()
        .find(|e| e.aliases.contains(&q))
    {
        return Some(DocLookup::Entry(e));
    }
    let q_low = q.to_ascii_lowercase();
    if let Some(&e) = entries.iter().find(|e| {
        e.name.to_ascii_lowercase() == q_low
            || e.aliases.iter().any(|a| a.to_ascii_lowercase() == q_low)
    }) {
        return Some(DocLookup::Entry(e));
    }

    None
}

/// Formats plain-text terminal documentation for `cardinal --doc [query]`.
pub fn format_cli_doc(query: Option<&str>) -> Result<String, String> {
    let entries = all_doc_entries();
    let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) else {
        let mut out = String::new();
        let _ = writeln!(out, "Cardinal Language & Standard Library Reference");
        let _ = writeln!(
            out,
            "Usage: cardinal --doc <symbol | operator | category>\n"
        );
        for &cat in DocCategory::ALL {
            let names: Vec<&str> = entries
                .iter()
                .filter(|e| e.category == cat)
                .map(|e| e.name)
                .collect();
            let _ = writeln!(out, "{}  (--doc {})", cat.title(), cat.slug());
            let _ = writeln!(out, "  {}\n", names.join(", "));
        }
        let _ = write!(
            out,
            "Guides & full reference: GUIDE.md, REFERENCE.md, SPEC.md"
        );
        return Ok(out);
    };

    match lookup_doc(q) {
        Some(DocLookup::Entry(e)) => {
            let mut out = String::new();
            let _ = writeln!(out, "{}  [{}]", e.name, e.category.title());
            let _ = writeln!(out, "{}", "=".repeat(e.name.len() + e.category.title().len() + 4));
            let _ = writeln!(out, "\nSignatures:");
            for sig in e.signatures {
                let _ = writeln!(out, "  {sig}");
            }
            let _ = writeln!(out, "\nSummary:\n  {}", e.summary);
            let _ = writeln!(out, "\nBehavior & Rules:\n  {}", e.details);
            if !e.examples.is_empty() {
                let _ = writeln!(out, "\nExamples:");
                for (src, expected) in e.examples {
                    for line in src.lines() {
                        let _ = writeln!(out, "  {line}");
                    }
                    let _ = writeln!(out, "  // -> {expected}\n");
                }
            }
            if !e.see_also.is_empty() {
                let _ = write!(out, "See also: {}", e.see_also.join(", "));
            }
            Ok(out.trim_end().to_string())
        }
        Some(DocLookup::Category(cat, cat_entries)) => {
            let mut out = String::new();
            let _ = writeln!(out, "{}  ({})", cat.title(), cat.slug());
            let _ = writeln!(out, "{}", "=".repeat(cat.title().len() + cat.slug().len() + 4));
            let _ = writeln!(out, "{}\n", cat.summary());
            let max_w = cat_entries
                .iter()
                .map(|e| e.name.len())
                .max()
                .unwrap_or(10);
            for e in cat_entries {
                let _ = writeln!(out, "  {:width$}  {}", e.name, e.summary, width = max_w);
            }
            let _ = write!(
                out,
                "\nRun `cardinal --doc <name>` for signatures, rules, and examples."
            );
            Ok(out)
        }
        None => {
            let q_low = q.to_ascii_lowercase();
            let suggestions: Vec<&str> = entries
                .iter()
                .filter(|e| {
                    let n_low = e.name.to_ascii_lowercase();
                    n_low.contains(&q_low) || (n_low.len() >= 3 && q_low.contains(&n_low))
                })
                .map(|e| e.name)
                .take(6)
                .collect();
            if suggestions.is_empty() {
                Err(format!(
                    "unknown documentation topic `{q}` (run `cardinal --doc` to list all categories and symbols)"
                ))
            } else {
                Err(format!(
                    "unknown documentation topic `{q}`; did you mean: {}? (run `cardinal --doc` to list all)",
                    suggestions.join(", ")
                ))
            }
        }
    }
}

fn anchor_slug(text: &str) -> String {
    let mut s = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            s.push(ch.to_ascii_lowercase());
        } else if ch == ' ' || ch == '-' || ch == '_' {
            s.push('-');
        }
    }
    s
}

/// Deterministically renders `REFERENCE.md` from `SYNTAX_DOCS`, `PreludeId`, and `BuiltinId::ALL`.
pub fn render_reference_markdown() -> String {
    let entries = all_doc_entries();
    let mut md = String::with_capacity(64 * 1024);

    let _ = writeln!(md, "# Cardinal Language & Function Reference\n");
    let _ = writeln!(
        md,
        "> Generated from [`src/docs.rs`](src/docs.rs) and verified against `cardinal-core` doctests in `cargo test`."
    );
    let _ = writeln!(
        md,
        "> For a newcomer tour and mental-model guide, see [`GUIDE.md`](GUIDE.md). For runtime internals and EBNF grammar, see [`SPEC.md`](SPEC.md). In the terminal, run `cardinal --doc [topic]`.\n"
    );

    let _ = writeln!(md, "## Contents\n");
    for (idx, &cat) in DocCategory::ALL.iter().enumerate() {
        let cat_anchor = anchor_slug(&format!("{} {}", idx + 1, cat.title()));
        let names: Vec<String> = entries
            .iter()
            .filter(|e| e.category == cat)
            .map(|e| format!("`{}`", e.name))
            .collect();
        let _ = writeln!(
            md,
            "{}. [{}](#{cat_anchor}) — {}",
            idx + 1,
            cat.title(),
            names.join(", ")
        );
    }
    let _ = writeln!(md);

    for (idx, &cat) in DocCategory::ALL.iter().enumerate() {
        let _ = writeln!(md, "---\n");
        let _ = writeln!(md, "## {}. {}\n", idx + 1, cat.title());
        let _ = writeln!(md, "{}\n", cat.summary());

        for e in entries.iter().filter(|e| e.category == cat) {
            let _ = writeln!(md, "### `{}`\n", e.name);
            let _ = writeln!(md, "```text");
            for sig in e.signatures {
                let _ = writeln!(md, "{sig}");
            }
            let _ = writeln!(md, "```\n");
            let _ = writeln!(md, "**{}**\n", e.summary);
            let _ = writeln!(md, "{}\n", e.details);

            if !e.examples.is_empty() {
                let _ = writeln!(md, "**Examples:**\n");
                let _ = writeln!(md, "```cardinal");
                for (i, (src, expected)) in e.examples.iter().enumerate() {
                    if i > 0 {
                        let _ = writeln!(md);
                    }
                    let _ = writeln!(md, "{src}");
                    let _ = writeln!(md, "// => {expected}");
                }
                let _ = writeln!(md, "```\n");
            }

            if !e.see_also.is_empty() {
                let links: Vec<String> = e.see_also.iter().map(|s| format!("`{s}`")).collect();
                let _ = writeln!(md, "*See also:* {}\n", links.join(", "));
            }
        }
    }

    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{eval_module, DagArena};
    use std::collections::HashSet;

    #[test]
    fn docs_registry_covers_all_builtins_and_executes_every_doctest() {
        let entries = all_doc_entries();
        let mut seen_names = HashSet::new();
        for e in &entries {
            assert!(
                seen_names.insert(e.name),
                "duplicate DocEntry name `{}`",
                e.name
            );
            assert!(
                !e.signatures.is_empty(),
                "DocEntry `{}` must have at least 1 signature",
                e.name
            );
            assert!(
                !e.examples.is_empty(),
                "DocEntry `{}` must have at least 1 runnable example",
                e.name
            );
            for &sa in e.see_also {
                assert!(
                    lookup_doc(sa).is_some(),
                    "DocEntry `{}` references unknown see_also `{sa}`",
                    e.name
                );
            }
        }

        // Verify every `BuiltinId::ALL` and `PreludeId` is documented and lookupable:
        for &bid in BuiltinId::ALL {
            let doc = builtin_doc(bid);
            assert_eq!(doc.name, bid.name());
            assert!(matches!(lookup_doc(bid.name()), Some(DocLookup::Entry(_))));
        }
        let pid = PreludeId::Pi;
        let doc = prelude_doc(pid);
        assert_eq!(doc.name, pid.name());
        assert!(matches!(lookup_doc(pid.name()), Some(DocLookup::Entry(_))));

        // Execute every single example in `all_doc_entries()` against `eval_module`!
        for entry in &entries {
            for &(src, expected) in entry.examples {
                let mut arena = DagArena::new();
                let out = eval_module(&mut arena, src).unwrap_or_else(|err| {
                    panic!(
                        "doctest failed to evaluate for `{}`:\nSource:\n{}\nError: {err}",
                        entry.name, src
                    )
                });
                let got_val = out.last_value.unwrap_or_else(|| {
                    panic!(
                        "doctest for `{}` produced no last_value:\n{}",
                        entry.name, src
                    )
                });
                let got_str = arena.format_value(got_val);
                assert_eq!(
                    got_str, expected,
                    "doctest output mismatch for `{}`:\nSource:\n{}",
                    entry.name, src
                );
            }
        }
    }

    #[test]
    fn reference_md_guide_blocks_and_examples_stay_in_sync() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));

        // 1. Verify (or regenerate when `CARDINAL_UPDATE_DOCS=1`) `REFERENCE.md`:
        let expected_ref = render_reference_markdown();
        let ref_path = root.join("REFERENCE.md");
        if std::env::var_os("CARDINAL_UPDATE_DOCS").is_some() {
            std::fs::write(&ref_path, &expected_ref).expect("write REFERENCE.md");
        } else {
            let actual_ref = std::fs::read_to_string(&ref_path).unwrap_or_else(|_| {
                panic!(
                    "missing {:?}; run with `CARDINAL_UPDATE_DOCS=1` to generate",
                    ref_path
                )
            });
            assert_eq!(
                actual_ref, expected_ref,
                "`REFERENCE.md` is out of date with `src/docs.rs`; regenerate with `CARDINAL_UPDATE_DOCS=1 cargo test`"
            );
        }

        // 2. Execute every ```cardinal fenced code block in `GUIDE.md` and check `// => ...`:
        let guide_path = root.join("GUIDE.md");
        let guide_md = std::fs::read_to_string(&guide_path).expect("read GUIDE.md");
        let mut in_block = false;
        let mut block_lines: Vec<&str> = Vec::new();
        let mut block_count = 0usize;

        for line in guide_md.lines() {
            if !in_block {
                if line.trim() == "```cardinal" {
                    in_block = true;
                    block_lines.clear();
                }
            } else if line.trim() == "```" {
                in_block = false;
                block_count += 1;
                let expected_opt = block_lines
                    .last()
                    .and_then(|l| l.trim().strip_prefix("// => "));
                let code = block_lines.join("\n");
                let mut arena = DagArena::new();
                let out = eval_module(&mut arena, &code).unwrap_or_else(|err| {
                    panic!("GUIDE.md block #{block_count} failed:\n{code}\nError: {err}")
                });
                if let Some(expected) = expected_opt {
                    let val = out.last_value.unwrap_or_else(|| {
                        panic!("GUIDE.md block #{block_count} produced no last_value:\n{code}")
                    });
                    assert_eq!(
                        arena.format_value(val),
                        expected,
                        "GUIDE.md block #{block_count} output mismatch:\n{code}"
                    );
                }
            } else {
                block_lines.push(line);
            }
        }
        assert!(block_count >= 6, "expected runnable cardinal blocks in GUIDE.md");

        // 3. Execute every `.cdl` file in `examples/`:
        let examples_dir = root.join("examples");
        let mut example_files: Vec<_> = std::fs::read_dir(&examples_dir)
            .expect("read examples/ dir")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("cdl"))
            .collect();
        example_files.sort();
        assert!(
            example_files.len() >= 3,
            "expected at least 3 example .cdl scripts"
        );
        for path in example_files {
            let src = std::fs::read_to_string(&path).expect("read example .cdl");
            let mut arena = DagArena::new();
            let out = eval_module(&mut arena, &src)
                .unwrap_or_else(|err| panic!("example {:?} failed: {err}", path));
            assert!(
                out.last_value.is_some(),
                "example {:?} should produce a final value",
                path
            );
        }
    }
}
