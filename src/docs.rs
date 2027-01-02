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
            Self::Sequences => "Unified Sequences (`List` & `Str`) & Text",
            Self::Tensors => "Vectors, Matrices & Tensors",
            Self::Combinators => "Higher-Order & Iterative Combinators",
            Self::Rewriting => "AST Inspection, Pattern Guards & Rewriting",
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::Syntax => {
                "Lexical bindings (`let`, `sym`, `fn`), unified `=>` rules, `^` pins, `|` pipes, `_` placeholders, and `..` / `end`."
            }
            Self::Numeric => {
                "Exact integers/rationals, symbolic `pi`, `BigFloat` precision (`bf`, `eval_bf`), `chop`, and `real_digits` / `from_digits`."
            }
            Self::Math => {
                "Symbolic-lifting elementary functions (`sin`..`atanh`, `exp`, `ln`, `sqrt`, `cbrt`, `agm`), integer rounding, and `mod` / `rem`."
            }
            Self::Sequences => {
                "1-based indexing and zero-copy operations shared identically across `List` and `Str`, plus strict same-head `join` and UTF-8 bridges."
            }
            Self::Tensors => {
                "Eager numeric and symbolic array/matrix builders (`range`, `tabulate`, `eye`, `sym_mat`) and zero-copy strided restructuring."
            }
            Self::Combinators => {
                "Functional sequence/tensor transforms (`map`, `filter`, `fold`, `scan`, `zip*`, `outer`), fixed-count/conditional `nest*`, and DAG `collect`."
            }
            Self::Rewriting => {
                "Expression heads/arguments, structural `part` / `set_part`, symbolic relations (`Eq`..`Ge`), hoisted `where` predicates, `subst`, and bounded `rewrite*`."
            }
        }
    }

    pub fn from_query(q: &str) -> Option<Self> {
        match q.trim().to_ascii_lowercase().as_str() {
            "syntax" | "operators" | "lang" => Some(Self::Syntax),
            "numeric" | "numbers" | "precision" | "digits" | "bigfloat" => Some(Self::Numeric),
            "math" | "trig" | "elementary" | "rounding" => Some(Self::Math),
            "sequences" | "sequence" | "strings" | "string" | "str" | "text" => {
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
            "{ stmt1; stmt2; result_expr }",
        ],
        summary: "Binds an eagerly evaluated immutable value in the current lexical scope.",
        details: "`let` is strictly non-recursive (`name` is not in scope while evaluating `expr`). `{ ... }` introduces a nested lexical statement/expression block whose value is its trailing expression; `{ ... }` never denotes a set or dictionary.",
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
        details: "Undeclared identifiers are compile-time errors so typos never silently invent new symbols. Supported domains are `Complex` (default), `Real`, `Positive` (enables `(z^a)^b -> z^(a*b)`), and `Integer` (folds `floor(k) -> k` and `mod(k, 1) -> 0`).",
        examples: &[
            ("sym x, p: Positive, k: Integer\n[(x^2)^(1/2), (p^2)^(1/2), floor(k)]", "[(x^2)^(1/2), p, k]"),
        ],
        see_also: &["let", "is_sym", "is_positive", "is_real", "symbols"],
    },
    DocEntry {
        name: "fn",
        aliases: &["pub"],
        category: DocCategory::Syntax,
        signatures: &[
            "fn name(p1, p2, opt: default) => body (where guard)?",
            "fn name = [clause1, clause2, ...]",
            "pub fn name(...) => ...",
        ],
        summary: "Declares a recursive lexical function or multi-clause pattern-matching ruleset.",
        details: "`fn` brings `name` into scope inside its own body so single-clause functions and multi-clause `[ ... ]` rulesets can call themselves recursively. Prefixing with `pub fn` exports the binding in `ModuleEvalOutput::pub_exports`.",
        examples: &[
            (
                "fn fact = [\n  0 => 1,\n  n => n * fact(n - 1) where is_exact_int(n) && n > 0,\n]\nfact(6)",
                "720",
            ),
        ],
        see_also: &["=>", "let", "rewrite"],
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
        details: "A single `=>` produces a `Rule`; a `List` of `Rule`s (`[...]`) is simultaneously a 1-based indexable `List` and a discrimination-tree-indexed multi-clause callable. Direct calls `f(x)` raise `MatchError` if no clause matches; tree passes `rewrite*(expr, f)` leave unmatched nodes untouched. Top-level `&&` conjuncts in `where` are automatically hoisted onto pattern slot bindings.",
        examples: &[
            ("let sq = x => x^2\nsq(7)", "49"),
            (
                "let scale = (x, factor: 2) => factor * x\n[scale(5), scale(5, factor: 10)]",
                "[10, 50]",
            ),
            (
                "sym x\nlet r = sin(2a) => 2 * sin(a) * cos(a) where is_sym(a)\nrewrite(1 + sin(2x), r)",
                "1 + 2*sin(x)*cos(x)",
            ),
        ],
        see_also: &["fn", "^", "_", "subst", "rewrite"],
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
        details: "On the LHS of `=>`, bare identifiers allocate fresh wildcard slots (`Pat::Var`), while `^ident` resolves `ident` from the enclosing scope and matches only values equal to it (`Pat::Pin`). `subst(expr, ^x => val)` requires pinned/concrete LHS targets so unpinned wildcards cannot accidentally wipe out an entire expression. In expression position, `^` is right-associative exponentiation (`2^3^2 == 2^(3^2) == 512`, `-2^2 == -(2^2) == -4`).",
        examples: &[
            ("sym x, y\nsubst(x^2 + y, ^x => 3)", "9 + y"),
            ("[2^3^2, -2^2]", "[512, -4]"),
        ],
        see_also: &["=>", "subst", "Pow"],
    },
    DocEntry {
        name: "..",
        aliases: &["range_op", "rest_pat"],
        category: DocCategory::Syntax,
        signatures: &[
            "start .. stop           (* 1-based inclusive unit-step range *)",
            "seq[start .. stop]      (* O(1) zero-copy List / Str / Tensor slice *)",
            "..name  |  ..           (* multiset / list rest pattern on LHS of `=>` *)",
        ],
        summary: "1-based inclusive range/slice operator in expressions, and rest binder in `Add`/`Mul`/`List` patterns.",
        details: "Binds looser than `+` and `-` (`i + 1 .. n - 1` parses as `(i + 1)..(n - 1)`). When `start > stop`, both `start..stop` and `seq[start..stop]` return empty (`[]` or `\"\"`); when `start <= stop`, slice bounds outside `1..=len` raise `OneBasedIndexOutOfBounds`. Non-unit steps use `range(start, stop, step: s)`. In pattern position, at most one `..rest` binder may appear inside an `Add`, `Mul`, or `List` pattern.",
        examples: &[
            ("1..5", "[1, 2, 3, 4, 5]"),
            ("\"cardinal\"[2..5]", "\"ardi\""),
            ("let head_tail = [h, ..t] => [h, t]\nhead_tail([10, 20, 30, 40])", "[10, [20, 30, 40]]"),
        ],
        see_also: &["end", "range", "take", "drop", "rest"],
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
        summary: "Contextual axis-length keyword valid inside `target[...]` indexing and slicing.",
        details: "Resolves to `len(target)` for 1D `List` and `Str` targets, `shape(M)[axis]` per axis on packed tensors, per-element lengths when slicing ragged nested lists/strings, and symbolic `end` when `target` is symbolic. Using `end` outside `[...]` is a compile-time error.",
        examples: &[
            ("let s = \"abcdef\"\n[s[end], s[2..end-1]]", "[\"f\", \"bcde\"]"),
            ("let words = [\"alpha\", \"beta\"]\nwords[1..2, 2..end-1]", "[\"lph\", \"et\"]"),
        ],
        see_also: &["..", "len", "shape", "last"],
    },
    DocEntry {
        name: "|",
        aliases: &["pipe"],
        category: DocCategory::Syntax,
        signatures: &[
            "lhs | unary_callable",
            "val | f(_, arg2) | g",
        ],
        summary: "Strict left-associative unary pipeline operator (`lhs | rhs` lowers to `rhs(lhs)`).",
        details: "Unlike Elixir `|>` or R pipes, `|` never implicitly stuffs `lhs` into an arbitrary call argument list; `rhs` must evaluate to a unary callable (`Rule`, `List<Rule>`, unary `Builtin`, or 1-hole `_`-desugared closure). Binds looser than `||` and tighter than `=>`.",
        examples: &[
            ("0 | cos | sin", "sin(1)"),
            ("[1, 2, 3, 4] | drop(_, 1) | reverse", "[4, 3, 2]"),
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
            ("let sub_from_10 = Sub(10, _)\nsub_from_10(3)", "7"),
            ("\"00123\" | drop(_, 2)", "\"123\""),
        ],
        see_also: &["|", "=>"],
    },
    DocEntry {
        name: "if",
        aliases: &["else"],
        category: DocCategory::Syntax,
        signatures: &[
            "if cond { then_block } else { else_block }",
            "if cond { then_block }",
        ],
        summary: "Concrete boolean conditional expression.",
        details: "`cond` must evaluate to a concrete `Bool` (`true` or `false`). Passing a symbolic relation such as `Lt(x, 0)` raises `SymbolicConditionInConcreteBranch`; use `piecewise([...])` for symbolic guarded expressions. An `if` without `else` evaluates to `false` when `cond` is `false`.",
        examples: &[
            ("let x = -5\nif x < 0 { -x } else { x }", "5"),
        ],
        see_also: &["piecewise", "Eq", "Lt"],
    },
    DocEntry {
        name: "operators",
        aliases: &["precedence", "juxtaposition"],
        category: DocCategory::Syntax,
        signatures: &[
            "Postfix (`f(x)`, `x[i]`, `e.head`) > `^` > Juxtaposition (`2x`) > Unary (`-`, `!`) > `*`, `/` > `+`, `-` > `..` > `== != < <= > >=` > `&&` > `||` > `|` > `=>`",
        ],
        summary: "Operator precedence hierarchy, safe numeric juxtaposition (`2x`), and concrete vs. symbolic comparisons.",
        details: "An integer or float literal immediately adjacent (no whitespace) to an identifier or `(` inserts multiplication (`2x^2 == 2 * (x^2)`, `2(x + 1)`), while space-separated identifiers (`x y`) are never implicit multiplication. Concrete `==` / `!=` test canonical logical equality (`0 != 0.0`, while packed tensors equal logically identical nested lists); `<`, `<=`, `>`, `>=` require concrete real numbers (use `Eq`..`Ge` for symbolic relations).",
        examples: &[
            ("sym x\n[2x^2 + 3x, 0 == 0.0, [1, 2] == 1..2]", "[3*x + 2*x^2, false, true]"),
        ],
        see_also: &["Eq", "piecewise", "chop"],
    },
];

/// Returns the structured reference entry for a root `PreludeId` item.
pub fn prelude_doc(pid: PreludeId) -> DocEntry {
    match pid {
        PreludeId::Builtin(bid) => builtin_doc(bid),
        PreludeId::Pi => DocEntry {
            name: "pi",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["pi"],
            summary: "Exact symbolic mathematical constant pi (3.141592653589793...).",
            details: "Remains exact Tier 3 symbolic (`Positive` and `Real`) in algebraic expressions (`2 * pi`, `pi^2 / 6`) until combined with an inexact float or evaluated via `eval_f64(pi)` / `eval_bf(pi, digits: d)`.",
            examples: &[
                ("2 * pi + pi", "3*pi"),
                ("eval_bf(pi, digits: 20)", "3.1415926535897932385"),
            ],
            see_also: &["exp", "eval_bf", "eval_f64", "sin", "cos"],
        },
        PreludeId::IndexHead => DocEntry {
            name: "Index",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Index(target, idx1, ...)"],
            summary: "Canonical expression head representing symbolic indexing and slicing (`target[idx1, ...]`).",
            details: "Evaluates concretely when `target` (`List` or `Str`) and all indices/slice bounds are concrete; lifts to `Index(...)` when symbolic, enabling pattern matching on subscripted expressions (`a[i] => ...`).",
            examples: &[
                ("sym v, i\nlet e = v[i + 1]\n[e.head, e.args]", "[\"Index\", [v, 1 + i]]"),
            ],
            see_also: &["part", "set_part", "end", ".."],
        },
        PreludeId::ListHead => DocEntry {
            name: "List",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["List(x1, x2, ...)"],
            summary: "Canonical head of all 1D lists, rulesets, and N-D packed tensors (`[x1, x2, ...]`).",
            details: "`head([1, 2, 3])` resolves to `\"List\"`, and `with_head(f(a, b), \"List\")` converts an expression's arguments into `[a, b]`.",
            examples: &[
                ("sym f, a, b\nwith_head(f(a, b), \"List\")", "[a, b]"),
            ],
            see_also: &["head", "with_head", "is_list"],
        },
        PreludeId::RangeHead => DocEntry {
            name: "Range",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Range(start, stop)", "Range(start, stop, step)"],
            summary: "Canonical symbolic head representing lifted `start..stop` ranges and symbolic slice bounds.",
            details: "Evaluates eagerly to a `List` when bounds are concrete numbers; remains symbolic (`0..pi`, `1..n`) when any bound is symbolic.",
            examples: &[
                ("sym n\nlet r = 1..n\nsubst(r, ^n => 4)", "[1, 2, 3, 4]"),
            ],
            see_also: &["..", "range", "Index"],
        },
    }
}

/// Exhaustive documentation lookup for every `BuiltinId` in Cardinal's standard prelude.
pub fn builtin_doc(bid: BuiltinId) -> DocEntry {
    match bid {
        // --- Algebraic & Relational Heads ---
        BuiltinId::ADD => DocEntry {
            name: "Add",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Add(x1, x2, ...)", "a + b"],
            summary: "Associative/commutative canonical sum head (`+`).",
            details: "Flattens nested sums, folds numeric constants (dropping exact `0` while preserving inexact `0.0`), sorts terms canonically, and combines like terms (`2x + 3x -> 5*x`). `Add()` is `0`.",
            examples: &[
                ("sym x\nAdd(3x, 1, -x, 4)", "5 + 2*x"),
                ("sym x\nwith_head([1, x, x^2], Add)", "1 + x + x^2"),
            ],
            see_also: &["Sub", "Mul", "chop"],
        },
        BuiltinId::SUB => DocEntry {
            name: "Sub",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Sub(a, b)", "a - b"],
            summary: "Binary subtraction callable (`a - b`, lowered canonically to `Add(a, Mul(-1, b))`).",
            details: "Handy with `_` partial application in pipelines (`xs | map(_, Sub(_, 1))`). Exact cancellation (`x - x`) simplifies to exact `0`.",
            examples: &[
                ("sym x\n[Sub(10, 3), Sub(x + 2, x)]", "[7, 2]"),
            ],
            see_also: &["Add", "Neg"],
        },
        BuiltinId::MUL => DocEntry {
            name: "Mul",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Mul(x1, x2, ...)", "a * b"],
            summary: "Associative/commutative canonical product head (`*`).",
            details: "Flattens nested products, folds numeric factors, annihilates immediately on exact `0` (`0 * x -> 0`) while preserving symbolic structure on inexact `0.0` (`0.0 * x -> 0.0*x`), drops exact `1`, and merges equal-base exponents (`x * x^2 -> x^3`). `Mul()` is `1`.",
            examples: &[
                ("sym x\n[0 * x, 0.0 * x, Mul(2, x, x^2)]", "[0, 0.0*x, 2*x^3]"),
            ],
            see_also: &["Div", "Pow", "Add", "chop"],
        },
        BuiltinId::DIV => DocEntry {
            name: "Div",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Div(a, b)", "a / b"],
            summary: "Exact/numeric division (`a / b`), producing reduced `Rational`s on integers and `Mul(a, b^-1)` symbolically.",
            details: "Exact integer division constructs reduced `Rational`s (`6 / 8 -> 3/4`, `6 / 3 -> 2`). Dividing by exact `0` or inexact `0.0` raises `DivisionByZero`.",
            examples: &[
                ("sym x\n[6 / 8, Div(x^3, x)]", "[3/4, x^2]"),
            ],
            see_also: &["Mul", "Pow", "mod", "rem"],
        },
        BuiltinId::POW => DocEntry {
            name: "Pow",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Pow(base, exp)", "base ^ exp"],
            summary: "Canonical exponentiation head (`base ^ exp`).",
            details: "Folds `x^0 -> 1`, `x^1 -> x`, `1^x -> 1`, exact integer/rational powers, and inexact float powers (Model A `min(p1, p2)`). Branch-cut safe: `(x^a)^b` collapses to `x^(a*b)` iff `b` is an exact integer or `x` is known `Positive`. `0^0` raises `DomainError`.",
            examples: &[
                ("sym x, p: Positive\n[(x^2)^3, (x^2)^(1/2), (p^2)^(1/2)]", "[x^6, (x^2)^(1/2), p]"),
            ],
            see_also: &["^", "sqrt", "cbrt", "exp"],
        },
        BuiltinId::NEG => DocEntry {
            name: "Neg",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Neg(x)", "-x"],
            summary: "Unary negation callable (`-x`, lowered canonically to `Mul(-1, x)`).",
            details: "Negates concrete numbers across all numeric tiers (keeping `-0.0` canonicalized to `0.0`) and multiplies symbolic expressions by `-1`.",
            examples: &[
                ("[1, -2, 3] | map(_, Neg)", "[-1, 2, -3]"),
            ],
            see_also: &["Sub", "Mul"],
        },
        BuiltinId::EQ => DocEntry {
            name: "Eq",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Eq(lhs, rhs)"],
            summary: "Symbolic equality relation constructor.",
            details: "Folds to concrete `Bool` when both arguments are concrete numbers (by mathematical value, so `Eq(0, 0.0) -> true` whereas concrete `0 == 0.0` is `false`) or identical canonical values, and compares lists element by element; otherwise interns a canonically ordered `Eq(a, b)` node for `piecewise` or equation solving.",
            examples: &[
                ("sym x\n[Eq(2, 4/2), Eq(x, x), Eq(x^2, 1)]", "[true, true, Eq(1, x^2)]"),
            ],
            see_also: &["Ne", "Lt", "Le", "Gt", "Ge", "piecewise"],
        },
        BuiltinId::NE => DocEntry {
            name: "Ne",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Ne(lhs, rhs)"],
            summary: "Symbolic inequality (`!=`) relation constructor.",
            details: "Folds to `Bool` on concrete numbers, `Bool`s, `Str`s, or identical canonical expressions; otherwise constructs `Ne(a, b)`.",
            examples: &[
                ("sym x\n[Ne(1, 2), Ne(x, x), Ne(x, 0)]", "[true, false, Ne(0, x)]"),
            ],
            see_also: &["Eq", "piecewise"],
        },
        BuiltinId::LT => DocEntry {
            name: "Lt",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Lt(lhs, rhs)"],
            summary: "Symbolic strict less-than (`<`) relation constructor.",
            details: "Evaluates to concrete `Bool` when both arguments are finite concrete numbers; otherwise constructs `Lt(lhs, rhs)` for `piecewise` guards and symbolic rewriting.",
            examples: &[
                ("sym x\n[Lt(1/3, 0.5), Lt(x, 0)]", "[true, Lt(x, 0)]"),
            ],
            see_also: &["Le", "Gt", "Ge", "Eq", "piecewise"],
        },
        BuiltinId::LE => DocEntry {
            name: "Le",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Le(lhs, rhs)"],
            summary: "Symbolic less-than-or-equal (`<=`) relation constructor.",
            details: "Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Le(lhs, rhs)`.",
            examples: &[
                ("sym x\n[Le(3, 3), Le(x, 1)]", "[true, Le(x, 1)]"),
            ],
            see_also: &["Lt", "Gt", "Ge", "piecewise"],
        },
        BuiltinId::GT => DocEntry {
            name: "Gt",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Gt(lhs, rhs)"],
            summary: "Symbolic strict greater-than (`>`) relation constructor.",
            details: "Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Gt(lhs, rhs)`.",
            examples: &[
                ("sym x\n[Gt(5, 2), Gt(x, 0)]", "[true, Gt(x, 0)]"),
            ],
            see_also: &["Ge", "Lt", "Le", "piecewise"],
        },
        BuiltinId::GE => DocEntry {
            name: "Ge",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["Ge(lhs, rhs)"],
            summary: "Symbolic greater-than-or-equal (`>=`) relation constructor.",
            details: "Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Ge(lhs, rhs)`.",
            examples: &[
                ("sym x\n[Ge(2, 5), Ge(x, 0)]", "[false, Ge(x, 0)]"),
            ],
            see_also: &["Gt", "Lt", "Le", "piecewise"],
        },

        // --- Elementary Math ---
        BuiltinId::SIN => DocEntry {
            name: "sin",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["sin(x)"],
            summary: "Sine function (radians).",
            details: "Folds `sin(0) -> 0`, evaluates concretely on `Float` (`f64`) and `BigFloat(p)` at precision `p`, and stays exact (`sin(1)`, `sin(pi/7)`) on non-zero exact/symbolic inputs until `eval_f64` or `eval_bf`.",
            examples: &[
                ("sym x\n[sin(0), sin(x), eval_bf(sin(pi / 6), digits: 20)]", "[0, sin(x), 0.5]"),
            ],
            see_also: &["cos", "tan", "asin", "sinh", "pi"],
        },
        BuiltinId::COS => DocEntry {
            name: "cos",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["cos(x)"],
            summary: "Cosine function (radians).",
            details: "Folds `cos(0) -> 1`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `cos(x)`.",
            examples: &[
                ("[cos(0), eval_bf(cos(pi / 3), digits: 20)]", "[1, 0.5]"),
            ],
            see_also: &["sin", "tan", "acos", "cosh"],
        },
        BuiltinId::TAN => DocEntry {
            name: "tan",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["tan(x)"],
            summary: "Tangent function (radians).",
            details: "Folds `tan(0) -> 0`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `tan(x)`.",
            examples: &[
                ("[tan(0), eval_bf(tan(pi / 4), digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["sin", "cos", "atan", "tanh"],
        },
        BuiltinId::ASIN => DocEntry {
            name: "asin",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["asin(x)"],
            summary: "Inverse sine (`arcsin(x)` in `[-pi/2, pi/2]`).",
            details: "Folds `asin(0) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.",
            examples: &[
                ("[asin(0), eval_bf(6 * asin(1/2) / pi, digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["sin", "acos", "atan", "asinh"],
        },
        BuiltinId::ACOS => DocEntry {
            name: "acos",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["acos(x)"],
            summary: "Inverse cosine (`arccos(x)` in `[0, pi]`).",
            details: "Folds `acos(1) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.",
            examples: &[
                ("[acos(1), eval_bf(3 * acos(1/2) / pi, digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["cos", "asin", "atan", "acosh"],
        },
        BuiltinId::ATAN => DocEntry {
            name: "atan",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["atan(x)"],
            summary: "Inverse tangent (`arctan(x)` in `(-pi/2, pi/2)`).",
            details: "Folds `atan(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[atan(0), eval_bf(4 * atan(1) - pi, digits: 30) | chop]", "[0, 0]"),
            ],
            see_also: &["tan", "atan2", "atanh"],
        },
        BuiltinId::ATAN2 => DocEntry {
            name: "atan2",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["atan2(y, x)"],
            summary: "Two-argument quadrant-aware angle `atan2(y, x)` in `(-pi, pi]`.",
            details: "Folds `atan2(0, x) -> 0` when `x` is known `Positive`, raises `DomainError` at `(0, 0)`, evaluates on floats at `min(p_y, p_x)`, and lifts exact/symbolic arguments.",
            examples: &[
                ("[atan2(0, 5), eval_bf(4 * atan2(1, 1) / pi, digits: 20)]", "[0, 1.0]"),
            ],
            see_also: &["atan", "sin", "cos"],
        },
        BuiltinId::SINH => DocEntry {
            name: "sinh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["sinh(x)"],
            summary: "Hyperbolic sine `(e^x - e^-x) / 2`.",
            details: "Folds `sinh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[sinh(0), eval_bf(sinh(ln(2)), digits: 20)]", "[0, 0.75]"),
            ],
            see_also: &["cosh", "tanh", "asinh", "exp"],
        },
        BuiltinId::COSH => DocEntry {
            name: "cosh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["cosh(x)"],
            summary: "Hyperbolic cosine `(e^x + e^-x) / 2`.",
            details: "Folds `cosh(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[cosh(0), eval_bf(cosh(ln(2)), digits: 20)]", "[1, 1.25]"),
            ],
            see_also: &["sinh", "tanh", "acosh", "exp"],
        },
        BuiltinId::TANH => DocEntry {
            name: "tanh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["tanh(x)"],
            summary: "Hyperbolic tangent `sinh(x) / cosh(x)`.",
            details: "Folds `tanh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[tanh(0), eval_bf(tanh(ln(2)), digits: 20)]", "[0, 0.6]"),
            ],
            see_also: &["sinh", "cosh", "atanh"],
        },
        BuiltinId::ASINH => DocEntry {
            name: "asinh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["asinh(x)"],
            summary: "Inverse hyperbolic sine `ln(x + sqrt(x^2 + 1))`.",
            details: "Folds `asinh(0) -> 0`, defined on all real numbers, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[asinh(0), eval_bf(sinh(asinh(3)), digits: 20)]", "[0, 3.0]"),
            ],
            see_also: &["sinh", "acosh", "atanh"],
        },
        BuiltinId::ACOSH => DocEntry {
            name: "acosh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["acosh(x)"],
            summary: "Inverse hyperbolic cosine `ln(x + sqrt(x^2 - 1))` for `x >= 1`.",
            details: "Folds `acosh(1) -> 0`, raises `DomainError` on concrete reals `< 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[acosh(1), eval_bf(cosh(acosh(5)), digits: 20)]", "[0, 5.0]"),
            ],
            see_also: &["cosh", "asinh", "atanh"],
        },
        BuiltinId::ATANH => DocEntry {
            name: "atanh",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["atanh(x)"],
            summary: "Inverse hyperbolic tangent `ln((1 + x) / (1 - x)) / 2` for `|x| < 1`.",
            details: "Folds `atanh(0) -> 0`, raises `DomainError` when `|x| >= 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.",
            examples: &[
                ("[atanh(0), eval_bf(tanh(atanh(1/2)), digits: 20)]", "[0, 0.5]"),
            ],
            see_also: &["tanh", "asinh", "acosh"],
        },
        BuiltinId::EXP => DocEntry {
            name: "exp",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["exp(x)"],
            summary: "Natural exponential `e^x` (Euler's constant `e` is `exp(1)`).",
            details: "Folds `exp(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and keeps `exp(1)` exact Tier 3 symbolic until numeric evaluation.",
            examples: &[
                ("[exp(0), is_positive(exp(1)), eval_bf(exp(1), digits: 20)]", "[1, true, 2.7182818284590452353]"),
            ],
            see_also: &["ln", "Pow", "pi"],
        },
        BuiltinId::LN => DocEntry {
            name: "ln",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ln(x)"],
            summary: "Natural logarithm `ln(x)`.",
            details: "Folds `ln(1) -> 0`, raises `DomainError` on `0` or negative floats (`x <= 0`), evaluates on positive `Float` / `BigFloat`, and lifts positive exact/symbolic inputs.",
            examples: &[
                ("[ln(1), eval_bf(ln(exp(3)), digits: 20)]", "[0, 3.0]"),
            ],
            see_also: &["exp", "logspace"],
        },
        BuiltinId::ABS => DocEntry {
            name: "abs",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["abs(x)"],
            summary: "Absolute value `|x|`.",
            details: "Evaluates concretely across all numeric tiers (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`), folds `abs(p) -> p` when `p` is known `Positive`, and lifts general symbolic expressions to `abs(x)`.",
            examples: &[
                ("sym x, p: Positive\n[abs(-7/3), abs(p), abs(x)]", "[7/3, p, abs(x)]"),
            ],
            see_also: &["is_positive", "chop"],
        },
        BuiltinId::SQRT => DocEntry {
            name: "sqrt",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["sqrt(x)"],
            summary: "Principal square root (`x^(1/2)`).",
            details: "Lowers to canonical `Pow(x, 1/2)`: simplifies exact rational/integer perfect squares (`sqrt(9/16) -> 3/4`, also as `(9/16)^(1/2)`), evaluates positive floats, raises `DomainError` on negative concrete floats, and matches in patterns (`sqrt(u) => ...`).",
            examples: &[
                ("[sqrt(9/16), sqrt(2)^2, eval_bf(sqrt(2), digits: 20)]", "[3/4, 2, 1.4142135623730950488]"),
            ],
            see_also: &["cbrt", "Pow"],
        },
        BuiltinId::CBRT => DocEntry {
            name: "cbrt",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["cbrt(x)"],
            summary: "Real cube root (preserving negative real roots: `cbrt(-8) -> -2`).",
            details: "Extracts exact cube roots of integers and rationals (`cbrt(-27/8) -> -3/2`), evaluates all real `Float` and `BigFloat` values, and lifts non-perfect-cube exact/symbolic inputs into `cbrt(x)`.",
            examples: &[
                ("[cbrt(-27/8), cbrt(5), eval_bf(cbrt(-8.0), digits: 20)]", "[-3/2, cbrt(5), -2.0]"),
            ],
            see_also: &["sqrt", "Pow"],
        },
        BuiltinId::AGM => DocEntry {
            name: "agm",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["agm(x, y)"],
            summary: "Arithmetic-geometric mean of `x` and `y`.",
            details: "Folds `agm(x, x) -> x` and zero endpoints to `0`, evaluates quadratically fast on same-sign `Float` and `BigFloat` operands (raising `DomainError` on opposite signs), and lifts exact/symbolic inputs.",
            examples: &[
                ("[agm(3, 3), eval_bf(agm(1, sqrt(2)), digits: 20)]", "[3, 1.1981402347355922074]"),
            ],
            see_also: &["sqrt", "eval_bf"],
        },
        BuiltinId::FLOOR => DocEntry {
            name: "floor",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["floor(x)"],
            summary: "Greatest exact integer `<= x`.",
            details: "Evaluates any finite concrete number (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`) to an exact `Int` or `BigInt`, folds idempotently on `Integer`-domain symbols and rounding heads (`floor(ceil(x)) -> ceil(x)`), and lifts symbolically otherwise.",
            examples: &[
                ("sym k: Integer, x\n[floor(7/2), floor(-7/2), floor(k), floor(x)]", "[3, -4, k, floor(x)]"),
            ],
            see_also: &["ceil", "trunc", "round", "mod"],
        },
        BuiltinId::CEIL => DocEntry {
            name: "ceil",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["ceil(x)"],
            summary: "Least exact integer `>= x`.",
            details: "Evaluates any finite concrete number to an exact `Int` or `BigInt`, folds on known-integer expressions, and lifts symbolically otherwise.",
            examples: &[
                ("[ceil(7/2), ceil(-7/2), ceil(4.0)]", "[4, -3, 4]"),
            ],
            see_also: &["floor", "trunc", "round"],
        },
        BuiltinId::TRUNC => DocEntry {
            name: "trunc",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["trunc(x)"],
            summary: "Exact integer part of `x` rounded toward `0`.",
            details: "Satisfies `x == trunc(x) + rem(x, 1)` for all finite real numbers. Returns an exact `Int` or `BigInt` on concrete numbers and lifts symbolically otherwise.",
            examples: &[
                ("[trunc(7/2), trunc(-7/2), trunc(-3.9)]", "[3, -3, -3]"),
            ],
            see_also: &["floor", "ceil", "round", "rem"],
        },
        BuiltinId::ROUND => DocEntry {
            name: "round",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["round(x)"],
            summary: "Nearest exact integer to `x`, rounding half-way cases to even (`Nearest` / bankers' rounding).",
            details: "Evaluates any finite concrete number (`5/2 -> 2`, `7/2 -> 4`, `-5/2 -> -2`) to an exact `Int` or `BigInt`, and lifts symbolically otherwise.",
            examples: &[
                ("[round(5/2), round(7/2), round(-5/2), round(2.6)]", "[2, 4, -2, 3]"),
            ],
            see_also: &["floor", "ceil", "trunc"],
        },
        BuiltinId::MOD => DocEntry {
            name: "mod",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["mod(x, y)"],
            summary: "Floored modulo `x - y * floor(x / y)` (takes the sign of divisor `y`).",
            details: "`mod(x, 1)` extracts the `[0, 1)` fractional part. Exact inputs stay exact (`Int`/`BigInt`/`Rational`); float inputs compute exact dyadic remainders rounded to `min(p_x, p_y)`. Raises `DivisionByZero` when `y == 0` or `0.0`.",
            examples: &[
                ("[mod(-7, 3), mod(7, -3), mod(17/5, 1), mod(-17/5, 1)]", "[2, -2, 2/5, 3/5]"),
            ],
            see_also: &["rem", "floor", "real_digits"],
        },
        BuiltinId::REM => DocEntry {
            name: "rem",
            aliases: &[],
            category: DocCategory::Math,
            signatures: &["rem(x, y)"],
            summary: "Truncated remainder `x - y * trunc(x / y)` (takes the sign of dividend `x`).",
            details: "Satisfies `x == y * trunc(x / y) + rem(x, y)`. Preserves exactness on exact inputs and `min(p_x, p_y)` on floats; raises `DivisionByZero` when `y == 0` or `0.0`.",
            examples: &[
                ("[rem(-7, 3), rem(7, -3), rem(-17/5, 1)]", "[-1, 1, -2/5]"),
            ],
            see_also: &["mod", "trunc"],
        },

        // --- Numeric Tower, Precision & Base Digits ---
        BuiltinId::BF => DocEntry {
            name: "bf",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "bf(val)",
                "bf(val, bits)",
                "bf(val, bits: 256)",
                "bf(val, digits: d)",
            ],
            summary: "Constructs an arbitrary-precision `BigFloat` from a concrete number or decimal string.",
            details: "`bits` and `digits` (`p = ceil(d * log2(10))`) are mutually exclusive, defaulting to `bits: 256`. Passing a decimal `Str` such as `bf(\"0.1\", digits: 50)` parses directly to `p` bits without `f64` truncation. For symbolic expressions (`pi`, `sqrt(2)`), use `eval_bf`.",
            examples: &[
                ("let x = bf(\"0.1\", digits: 30)\n[x, prec_bits(x)]", "[0.1, 100]"),
            ],
            see_also: &["eval_bf", "eval_f64", "prec_bits", "real_digits"],
        },
        BuiltinId::EVAL_BF => DocEntry {
            name: "eval_bf",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "eval_bf(expr)",
                "eval_bf(expr, bits)",
                "eval_bf(expr, bits: 256)",
                "eval_bf(expr, digits: d)",
            ],
            summary: "Evaluates symbolic constants (`pi`) and exact subtrees in `BigFloat` arithmetic.",
            details: "Walks `expr` (including lists and tensors) at `p + 32` internal guard bits before rounding the final result to `p` bits (`bits: 256` default, or `digits: d`), while respecting Model A `min(p0, p)` on already-inexact float leaves.",
            examples: &[
                ("eval_bf(sqrt(2) + sin(pi / 4), digits: 25)", "2.121320343559642573202533"),
            ],
            see_also: &["bf", "eval_f64", "prec_bits", "chop", "real_digits"],
        },
        BuiltinId::EVAL_F64 => DocEntry {
            name: "eval_f64",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["eval_f64(expr)"],
            summary: "Coerces exact numbers, `pi`, and elementary expressions across DAGs, lists, and tensors to hardware `Float` (`f64`, 53 bits).",
            details: "Unresolved symbolic subexpressions remain symbolic with numeric constants converted to `f64`.",
            examples: &[
                ("eval_f64([1/2, pi])", "[0.5, 3.141592653589793]"),
            ],
            see_also: &["eval_bf", "bf", "chop"],
        },
        BuiltinId::PREC_BITS => DocEntry {
            name: "prec_bits",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &["prec_bits(x)"],
            summary: "Returns the mantissa bit precision of a floating-point value (`53` for `Float`, `p` for `BigFloat(p)`).",
            details: "Raises `TypeError` on exact numbers or non-float values.",
            examples: &[
                ("[prec_bits(1.0), prec_bits(bf(1, bits: 128)), prec_bits(1.0 + bf(1, bits: 200))]", "[53, 128, 53]"),
            ],
            see_also: &["bf", "eval_bf", "is_float"],
        },
        BuiltinId::CHOP => DocEntry {
            name: "chop",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "chop(expr)",
                "chop(expr, tol)",
                "chop(expr, tol: 1e-12)",
            ],
            summary: "Replaces inexact `Float` and `BigFloat` values satisfying `|v| < tol` with exact `0`.",
            details: "Because inexact `0.0` never annihilates symbols (`0.0 * x -> 0.0*x`), `chop` cleanly restores exact symbolic cancellation across expressions, lists, and packed tensors (`0.0 * x | chop -> 0`). Accepts `Float`, `BigFloat`, `Rational`, or `Int` tolerances `>= 0`.",
            examples: &[
                ("sym x\n(1e-15 * x + 2.0) | chop", "2.0"),
                ("eval_bf(sin(pi), digits: 30) | chop(_, tol: bf(\"1e-25\", digits: 30))", "0"),
            ],
            see_also: &["eval_f64", "eval_bf", "Mul"],
        },
        BuiltinId::REAL_DIGITS => DocEntry {
            name: "real_digits",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "real_digits(x)",
                "real_digits(x, len, base: 10, at: exp - 1)",
            ],
            summary: "Extracts base-`base` digits of `|x|` into `[digits_list, exp]` where `digits_list` is always a flat integer list.",
            details: "Represents `|x| ~ sum(d_i * base^(exp - i))`. Omitting `at:` starts at the leading nonzero digit (`exp - 1`); passing `at: -1` starts immediately after the radix point (`base^-1`), preserving leading fractional zeros. Non-terminating `Rational`s require an explicit `len` (never returning nested repeating cycles). On `Float` / `BigFloat(p)`, rounds `|x|` once to its `D = floor(p * log_b(2))` significant base-`b` digits and raises `DomainError` if `len` asks for places beyond available precision.",
            examples: &[
                ("real_digits(12345)", "[[1, 2, 3, 4, 5], 5]"),
                ("real_digits(3 / 1000, 5, at: -1)", "[[0, 0, 3, 0, 0], 0]"),
                ("eval_bf(pi, digits: 20) | real_digits(_, 10, at: -1) | first", "[1, 4, 1, 5, 9, 2, 6, 5, 3, 5]"),
            ],
            see_also: &["from_digits", "eval_bf", "mod", "to_str", "join"],
        },
        BuiltinId::FROM_DIGITS => DocEntry {
            name: "from_digits",
            aliases: &[],
            category: DocCategory::Numeric,
            signatures: &[
                "from_digits(digits, base: 10)",
                "from_digits([digits, exp], base: 10)",
            ],
            summary: "Reconstructs an exact `Int`, `BigInt`, or `Rational` from a flat digit list or `[digits, exp]` pair.",
            details: "`from_digits([d_1, ..., d_k], base: b)` computes the exact integer `sum(d_i * b^(k - i))`; `from_digits([digits, exp], base: b)` scales by `b^(exp - k)` to produce an exact integer or reduced `Rational`. Digits outside `0..base-1` raise `DomainError`.",
            examples: &[
                ("[from_digits([2, 0, 2, 6]), from_digits([[1, 2, 5], 1]), from_digits([1, 1, 1, 1], base: 2)]", "[2026, 5/4, 15]"),
            ],
            see_also: &["real_digits", "join"],
        },

        // --- Unified Sequences (`List` & `Str`) & Text ---
        BuiltinId::LEN => DocEntry {
            name: "len",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["len(seq)"],
            summary: "Returns the top-level element count of a `List` or Unicode scalar (`char`) count of a `Str` in `O(1)`.",
            details: "On matrices/tensors of shape `[m, n, ...]`, returns the leading axis length `m` (use `shape(M)` for full dimensions). On `Str`, counts Unicode code points (`len(\"π\") == 1`), not raw UTF-8 bytes (`bytes(\"π\")` has length `2`).",
            examples: &[
                ("[len([10, 20, 30]), len(\"α + β\"), len(zeros([3, 5]))]", "[3, 5, 3]"),
            ],
            see_also: &["shape", "bytes", "chars", "end"],
        },
        BuiltinId::FIRST => DocEntry {
            name: "first",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["first(seq)"],
            summary: "Returns the first element of a `List` or first character (length-1 `Str`) of a `Str` (`seq[1]`).",
            details: "Raises `OneBasedIndexOutOfBounds` on an empty `List` (`[]`) or empty `Str` (`\"\"`).",
            examples: &[
                ("[first([10, 20, 30]), first(\"πr^2\")]", "[10, \"π\"]"),
            ],
            see_also: &["last", "rest", "take", ".."],
        },
        BuiltinId::LAST => DocEntry {
            name: "last",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["last(seq)"],
            summary: "Returns the last element of a `List` or last character (length-1 `Str`) of a `Str` (`seq[end]`).",
            details: "Raises `OneBasedIndexOutOfBounds` on `[]` or `\"\"`.",
            examples: &[
                ("[last([10, 20, 30]), last(\"cardinal\")]", "[30, \"l\"]"),
            ],
            see_also: &["first", "rest", "end"],
        },
        BuiltinId::REST => DocEntry {
            name: "rest",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["rest(seq)"],
            summary: "Returns `seq[2..end]` as an `O(1)` zero-copy view on a non-empty `List` or `Str`.",
            details: "Returns `[]` / `\"\"` on length-1 inputs, and raises `OneBasedIndexOutOfBounds` on empty `[]` / `\"\"`.",
            examples: &[
                ("[rest([10, 20, 30]), rest(\"abc\"), rest(\"a\")]", "[[20, 30], \"bc\", \"\"]"),
            ],
            see_also: &["first", "drop", "take"],
        },
        BuiltinId::TAKE => DocEntry {
            name: "take",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["take(seq, n)"],
            summary: "Takes the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.",
            details: "Satisfies `join(take(s, k), drop(s, k)) == s` for `0 <= k <= len(s)`. Raises `OneBasedIndexOutOfBounds` if `|n| > len(seq)`.",
            examples: &[
                ("[take([1, 2, 3, 4], 2), take(\"abcdef\", -3)]", "[[1, 2], \"def\"]"),
            ],
            see_also: &["drop", "first", "last", ".."],
        },
        BuiltinId::DROP => DocEntry {
            name: "drop",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["drop(seq, n)"],
            summary: "Drops the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.",
            details: "`drop(digits, -10)` cleanly strips trailing guard digits without copying. Raises `OneBasedIndexOutOfBounds` if `|n| > len(seq)`.",
            examples: &[
                ("[drop([1, 2, 3, 4], 2), drop(\"0891199\", -2)]", "[[3, 4], \"08911\"]"),
            ],
            see_also: &["take", "rest", ".."],
        },
        BuiltinId::REVERSE => DocEntry {
            name: "reverse",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["reverse(seq)"],
            summary: "Reverses top-level elements/rows of a `List` or Unicode scalar values of a `Str`.",
            details: "On packed 2D/N-D tensors, reverses axis 1 in `O(1)` via a negative-stride view.",
            examples: &[
                ("[reverse([1, 2, 3]), reverse(\"αβγ\")]", "[[3, 2, 1], \"γβα\"]"),
            ],
            see_also: &["transpose", "range"],
        },
        BuiltinId::JOIN => DocEntry {
            name: "join",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "join(items_list, sep: ...)",
                "join(x1, x2, ..., sep: ...)",
            ],
            summary: "Concatenates `Str`s, `List`s, or positional `Expr`s sharing the exact same head (with zero automatic coercion).",
            details: "Unary `join(xs, sep: ...)` joins the elements of `xs`; variadic `join(a, b, ...)` joins two or more arguments directly. Every item (and optional `sep:`) must have the same head/type (`Str -> Str`, `List -> List`, `Expr(h) -> Expr(h)`). Passing numbers (`join([1, 2])`) or mixed heads raises `TypeError`—convert scalars explicitly with `map(_, to_str)` first. Joining an empty list requires `sep:` (e.g. `join([], sep: \"\")` or `join([], sep: [])`) to disambiguate the target monoid.",
            examples: &[
                ("[0, 8, 9, 1] | map(_, to_str) | join", "\"0891\""),
                ("join([\"a\", \"b\", \"c\"], sep: \", \")", "\"a, b, c\""),
                ("sym f, a, b, c\n[join([1, 2], [3, 4]), join(f(a, b), f(c))]", "[[1, 2, 3, 4], f(a, b, c)]"),
            ],
            see_also: &["split", "to_str", "chars", "flatten"],
        },
        BuiltinId::PAD_LEFT => DocEntry {
            name: "pad_left",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "pad_left(str, width, pad: \" \")",
                "pad_left(list, width, pad: elem)",
            ],
            summary: "Left-pads a `Str` or `List` to at least `width` elements/characters (returning `seq` unchanged if `len(seq) >= width`).",
            details: "On `Str`, `pad` defaults to `\" \"` and must be a single-character `Str`. On `List`, `pad` is required.",
            examples: &[
                ("[pad_left(\"891\", 5, pad: \"0\"), pad_left([8, 9, 1], 5, pad: 0)]", "[\"00891\", [0, 0, 8, 9, 1]]"),
            ],
            see_also: &["pad_right", "to_str", "join"],
        },
        BuiltinId::PAD_RIGHT => DocEntry {
            name: "pad_right",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "pad_right(str, width, pad: \" \")",
                "pad_right(list, width, pad: elem)",
            ],
            summary: "Right-pads a `Str` or `List` to at least `width` elements/characters.",
            details: "On `Str`, `pad` defaults to `\" \"` and must be a single-character `Str`. On `List`, `pad` is required.",
            examples: &[
                ("[pad_right(\"hi\", 5, pad: \".\"), pad_right([1, 2], 4, pad: 0)]", "[\"hi...\", [1, 2, 0, 0]]"),
            ],
            see_also: &["pad_left"],
        },
        BuiltinId::SPLIT => DocEntry {
            name: "split",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "split(str)",
                "split(str, sep)",
                "split(list, delim)",
            ],
            summary: "Splits a `Str` or `List` into a `List` of zero-copy slices.",
            details: "On `Str`, `split(s)` splits on Unicode whitespace runs (dropping leading/trailing whitespace), while `split(s, sep)` splits on non-empty substring `sep` (inverse of `join(_, sep: sep)`). On `List`, `split(xs, delim)` splits at top-level elements logically equal (`==`) to `delim`.",
            examples: &[
                ("[split(\"  a  b\\tc \"), split(\"x,y,,z\", \",\")]", "[[\"a\", \"b\", \"c\"], [\"x\", \"y\", \"\", \"z\"]]"),
                ("split([1, 0, 2, 3, 0, 4], 0)", "[[1], [2, 3], [4]]"),
            ],
            see_also: &["join", "chars", "trim", "chunk"],
        },
        BuiltinId::CHUNK => DocEntry {
            name: "chunk",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &[
                "chunk(seq, size)",
                "chunk(seq, size, step: s)",
            ],
            summary: "Partitions or windows a `List` or `Str` into zero-copy chunks of length `size`.",
            details: "Without `step:`, partitions `seq` into contiguous chunks of `size` (including a shorter trailing remainder chunk if `len % size != 0`, or packing uniform 1D slices as a zero-copy 2D `StridedBuf`). With `step: s`, emits full sliding windows of length `size` advancing by `s`.",
            examples: &[
                ("[chunk(1..5, 2), chunk(\"0891129268\", 5), chunk(\"abcd\", 2, step: 1)]", "[[[1, 2], [3, 4], [5]], [\"08911\", \"29268\"], [\"ab\", \"bc\", \"cd\"]]"),
            ],
            see_also: &["reshape", "split", "take"],
        },
        BuiltinId::TO_STR => DocEntry {
            name: "to_str",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["to_str(x)"],
            summary: "Formats any value into its canonical `Str` representation (acting as the identity on `Str`).",
            details: "`to_str(\"abc\")` returns `\"abc\"` without adding extra quotes, so `to_str` is idempotent (`to_str(to_str(x)) == to_str(x)`).",
            examples: &[
                ("sym x\n[to_str(42), to_str(3/4), to_str(x + 1), to_str(\"hi\")]", "[\"42\", \"3/4\", \"1 + x\", \"hi\"]"),
            ],
            see_also: &["join", "chars", "is_str"],
        },
        BuiltinId::CHARS => DocEntry {
            name: "chars",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["chars(str)"],
            summary: "Splits a `Str` into a `List` of length-1 Unicode scalar `Str`s.",
            details: "Satisfies `chars(s) | join(_, sep: \"\") == s` for every string `s`.",
            examples: &[
                ("chars(\"αβγ\")", "[\"α\", \"β\", \"γ\"]"),
            ],
            see_also: &["join", "bytes", "len"],
        },
        BuiltinId::BYTES => DocEntry {
            name: "bytes",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["bytes(str)"],
            summary: "Returns the UTF-8 byte sequence (`0..=255`) of `str` as a packed `DenseInt` list.",
            details: "Inverse of `from_bytes`.",
            examples: &[
                ("[bytes(\"AZ\"), bytes(\"π\")]", "[[65, 90], [207, 128]]"),
            ],
            see_also: &["from_bytes", "chars", "len"],
        },
        BuiltinId::FROM_BYTES => DocEntry {
            name: "from_bytes",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["from_bytes(byte_list)"],
            summary: "Constructs a validated UTF-8 `Str` from a 1D integer list of bytes (`0..=255`).",
            details: "Raises `DomainError` if any element is outside `0..=255` or if the byte sequence is not valid UTF-8.",
            examples: &[
                ("from_bytes([207, 128, 32, 61, 32, 51])", "\"π = 3\""),
            ],
            see_also: &["bytes", "chars"],
        },
        BuiltinId::TRIM => DocEntry {
            name: "trim",
            aliases: &[],
            category: DocCategory::Sequences,
            signatures: &["trim(str)"],
            summary: "Removes leading and trailing Unicode whitespace as a zero-copy `Str` slice.",
            details: "Shares the parent string's backing `Arc<str>` buffer.",
            examples: &[
                ("trim(\"  \\t hello cardinal \\n \")", "\"hello cardinal\""),
            ],
            see_also: &["split", "pad_left", "pad_right"],
        },

        // --- Vectors, Matrices & Tensors ---
        BuiltinId::RANGE => DocEntry {
            name: "range",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "range(start, stop)",
                "range(start, stop, step: 1)",
            ],
            summary: "Generates an eager 1-based inclusive sequence from `start` through `stop` by `step`.",
            details: "Supports `Int`, `BigInt`, `Rational`, `Float`, and `BigFloat` bounds/steps (producing unboxed `DenseInt` / `DenseFloat` when applicable). Inside `seq[...]`, a direct `range(a, b, step: k)` lowers to a strided slice without materializing an index vector. With inexact operands, `stop` is included (as exactly `stop`) when it is reached up to rounding error. Raises `DomainError` when `step == 0`.",
            examples: &[
                ("range(0.0, 0.3, step: 0.1)", "[0.0, 0.1, 0.2, 0.3]"),
                ("[range(1, 10, step: 3), range(5, 1, step: -2), range(0, 1, step: 1/4)]", "[[1, 4, 7, 10], [5, 3, 1], [0, 1/4, 1/2, 3/4, 1]]"),
            ],
            see_also: &["..", "linspace", "logspace", "tabulate"],
        },
        BuiltinId::LINSPACE => DocEntry {
            name: "linspace",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["linspace(start, stop, n)"],
            summary: "Generates `n` evenly spaced points from `start` to `stop` inclusive.",
            details: "Produces exact `Rational`/symbolic grids when `start` and `stop` are exact/symbolic, and unboxed `DenseFloat` / `BigFloat` grids when floating-point.",
            examples: &[
                ("[linspace(0, 1, 5), linspace(0.0, 1.0, 3)]", "[[0, 1/4, 1/2, 3/4, 1], [0.0, 0.5, 1.0]]"),
            ],
            see_also: &["logspace", "range", "tabulate"],
        },
        BuiltinId::LOGSPACE => DocEntry {
            name: "logspace",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["logspace(a, b, n)"],
            summary: "Generates `n` logarithmically spaced points `[10^x_1, ..., 10^x_n]` for `x` in `linspace(a, b, n)`.",
            details: "Stays exact (`1`, `10`, `1/10`) when `linspace(a, b, n)` produces exact integer exponents.",
            examples: &[
                ("logspace(-1, 2, 4)", "[1/10, 1, 10, 100]"),
            ],
            see_also: &["linspace", "Pow"],
        },
        BuiltinId::TABULATE => DocEntry {
            name: "tabulate",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "tabulate(n, i => expr)",
                "tabulate([d1, d2, ...], (i1, i2, ...) => expr)",
            ],
            summary: "Eagerly builds a 1D `List` or packed N-D tensor by invoking a callable at 1-based coordinates.",
            details: "Pre-allocates a flat buffer in a single pass, optimistically packing unboxed `i64` (`DenseInt`/`TensorInt`) or `f64` (`DenseFloat`/`TensorFloat`) and promoting on the fly to `Generic`/`TensorGeneric` when elements are exact rationals, `BigFloat`s, or symbolic.",
            examples: &[
                ("tabulate(4, i => i^2)", "[1, 4, 9, 16]"),
                ("tabulate([2, 3], (i, j) => 1 / (i + j - 1))", "[[1, 1/2, 1/3], [1/2, 1/3, 1/4]]"),
            ],
            see_also: &["fill", "zeros", "ones", "eye", "outer"],
        },
        BuiltinId::FILL => DocEntry {
            name: "fill",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "fill(n, val)",
                "fill([d1, d2, ...], val)",
            ],
            summary: "Creates a 1D `List` or packed N-D tensor filled with `val`.",
            details: "Automatically selects `DenseInt`/`TensorInt`, `DenseFloat`/`TensorFloat`, or `Generic`/`TensorGeneric` based on `val`.",
            examples: &[
                ("[fill(3, \"x\"), fill([2, 2], 7)]", "[[\"x\", \"x\", \"x\"], [[7, 7], [7, 7]]]"),
            ],
            see_also: &["zeros", "ones", "tabulate"],
        },
        BuiltinId::ZEROS => DocEntry {
            name: "zeros",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["zeros(n)", "zeros([d1, d2, ...])"],
            summary: "Creates a 1D vector or packed N-D tensor of exact `0` (`Int(0)`).",
            details: "Uses exact `0` (so `0 * x -> 0`), backed by unboxed `DenseInt` / `TensorInt`.",
            examples: &[
                ("zeros([2, 3])", "[[0, 0, 0], [0, 0, 0]]"),
            ],
            see_also: &["ones", "eye", "fill"],
        },
        BuiltinId::ONES => DocEntry {
            name: "ones",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["ones(n)", "ones([d1, d2, ...])"],
            summary: "Creates a 1D vector or packed N-D tensor of exact `1` (`Int(1)`).",
            details: "Backed by unboxed `DenseInt` / `TensorInt`.",
            examples: &[
                ("ones([2, 2])", "[[1, 1], [1, 1]]"),
            ],
            see_also: &["zeros", "eye", "fill"],
        },
        BuiltinId::EYE => DocEntry {
            name: "eye",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["eye(n)"],
            summary: "Constructs the `n x n` exact identity matrix (`1` on diagonal, `0` off-diagonal).",
            details: "Backed by `TensorInt`.",
            examples: &[
                ("eye(3)", "[[1, 0, 0], [0, 1, 0], [0, 0, 1]]"),
            ],
            see_also: &["diag", "zeros", "ones"],
        },
        BuiltinId::DIAG => DocEntry {
            name: "diag",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "diag(vec_or_mat)",
                "diag(vec_or_mat, k: 0)",
            ],
            summary: "Constructs a diagonal matrix from a 1D vector, or extracts the `k`-th diagonal of a 2D matrix.",
            details: "`k > 0` selects super-diagonals; `k < 0` selects sub-diagonals. When building a matrix from an inexact `Float` vector, off-diagonal entries remain exact `Int(0)` (using `TensorGeneric` so `0` vs `0.0` is strictly preserved).",
            examples: &[
                ("let m = diag([10, 20], k: 1)\n[m, diag(m, k: 1)]", "[[[0, 10, 0], [0, 0, 20], [0, 0, 0]], [10, 20]]"),
            ],
            see_also: &["eye", "transpose"],
        },
        BuiltinId::SYM_VEC => DocEntry {
            name: "sym_vec",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "sym_vec(prefix, n)",
                "sym_vec(prefix, n, domain: Complex)",
            ],
            summary: "Allocates a 1-based vector `[prefix_1, ..., prefix_n]` of fresh symbolic atoms.",
            details: "`domain` may be `Complex`, `Real`, `Positive`, or `Integer` (as a `Str` or `Sym`).",
            examples: &[
                ("sym_vec(\"q\", 3, domain: \"Real\")", "[q_1, q_2, q_3]"),
            ],
            see_also: &["sym_mat", "sym", "tabulate"],
        },
        BuiltinId::SYM_MAT => DocEntry {
            name: "sym_mat",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "sym_mat(prefix, [m, n])",
                "sym_mat(prefix, [m, n], domain: Complex)",
            ],
            summary: "Allocates an `m x n` packed `TensorGeneric` matrix of fresh symbolic atoms `prefix_{i,j}`.",
            details: "Supports `O(1)` strided `transpose` and submatrix slicing.",
            examples: &[
                ("sym_mat(\"a\", [2, 2])", "[[a_{1,1}, a_{1,2}], [a_{2,1}, a_{2,2}]]"),
            ],
            see_also: &["sym_vec", "sym", "transpose"],
        },
        BuiltinId::SHAPE => DocEntry {
            name: "shape",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["shape(list_or_tensor)"],
            summary: "Returns the rectangular dimension list `[d1, d2, ...]` of a `List` or packed `Tensor`.",
            details: "For ragged nested lists where row shapes differ, returns the outer length `[len(xs)]`.",
            examples: &[
                ("[shape(1..5), shape(zeros([2, 3, 4])), shape([[1, 2], [3]])]", "[[5], [2, 3, 4], [2]]"),
            ],
            see_also: &["len", "reshape", "transpose"],
        },
        BuiltinId::FLATTEN => DocEntry {
            name: "flatten",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &[
                "flatten(list)",
                "flatten(list, depth: d)",
            ],
            summary: "Flattens nested `List`s/tensors completely (`depth` omitted) or up to `d` nesting levels.",
            details: "Never flattens `Str` characters (`Str` is atomic with respect to nested list flattening; use `chars(s)` to split strings). Preserves unboxed `DenseInt` / `DenseFloat` when homogeneous.",
            examples: &[
                ("let t = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]]\n[flatten(t, depth: 1), flatten(t)]", "[[[1, 2], [3, 4], [5, 6], [7, 8]], [1, 2, 3, 4, 5, 6, 7, 8]]"),
            ],
            see_also: &["flatten_head", "reshape", "join"],
        },
        BuiltinId::FLATTEN_HEAD => DocEntry {
            name: "flatten_head",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["flatten_head(expr, head)"],
            summary: "Flattens nested applications of `head` across an expression DAG with `ExprId` memoization.",
            details: "Useful for custom associative user heads `f(f(a, b), c) -> f(a, b, c)`.",
            examples: &[
                ("sym f, a, b, c\nflatten_head(f(a, f(b, c)), f)", "f(a, b, c)"),
            ],
            see_also: &["flatten", "join", "with_head"],
        },
        BuiltinId::RESHAPE => DocEntry {
            name: "reshape",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["reshape(list_or_tensor, new_shape)"],
            summary: "Reshapes a `List` or `Tensor` into `new_shape` (in `O(1)` zero-copy when already contiguous).",
            details: "Total element count `product(new_shape)` must equal the input element count (`DomainError` otherwise).",
            examples: &[
                ("reshape(1..6, [2, 3])", "[[1, 2, 3], [4, 5, 6]]"),
            ],
            see_also: &["shape", "flatten", "transpose", "chunk"],
        },
        BuiltinId::TRANSPOSE => DocEntry {
            name: "transpose",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["transpose(mat_or_tensor)"],
            summary: "Reverses all axes of a rank `>= 2` matrix or tensor in `O(1)` by permuting strides without copying data.",
            details: "For custom axis permutations on rank `>= 3` tensors, use `permute_axes`.",
            examples: &[
                ("reshape(1..6, [2, 3]) | transpose", "[[1, 4], [2, 5], [3, 6]]"),
            ],
            see_also: &["permute_axes", "reshape", "shape"],
        },
        BuiltinId::PERMUTE_AXES => DocEntry {
            name: "permute_axes",
            aliases: &[],
            category: DocCategory::Tensors,
            signatures: &["permute_axes(tensor, axes_1based)"],
            summary: "Permutes the axes of a packed N-D tensor in `O(1)` according to a 1-based permutation vector.",
            details: "`axes_1based` must be a valid permutation of `1..=rank`.",
            examples: &[
                ("zeros([2, 3, 4]) | permute_axes(_, [3, 1, 2]) | shape", "[4, 2, 3]"),
            ],
            see_also: &["transpose", "shape"],
        },

        // --- Higher-Order & Iterative Combinators ---
        BuiltinId::MAP => DocEntry {
            name: "map",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["map(seq, f)"],
            summary: "Maps unary callable `f` across top-level elements/rows of a `List` or characters of a `Str`, returning a `List`.",
            details: "Always returns a `List` (auto-packing unboxed scalars or rectangular rows). To map over leaf scalars of an N-D matrix/tensor while preserving shape, use `map_elements`.",
            examples: &[
                ("[map(1..4, x => x^2), map(\"abc\", c => join(c, \"!\"))]", "[[1, 4, 9, 16], [\"a!\", \"b!\", \"c!\"]]"),
            ],
            see_also: &["map_elements", "filter", "fold", "join"],
        },
        BuiltinId::MAP_ELEMENTS => DocEntry {
            name: "map_elements",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["map_elements(list_or_tensor, f)"],
            summary: "Maps `f` across all leaf scalar elements of a nested `List` or N-D `Tensor`, preserving container shape.",
            details: "Executes flat contiguous buffer loops on packed tensors.",
            examples: &[
                ("eye(2) | map_elements(_, x => x + 10)", "[[11, 10], [10, 11]]"),
            ],
            see_also: &["map", "tabulate"],
        },
        BuiltinId::FILTER => DocEntry {
            name: "filter",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["filter(seq, pred)"],
            summary: "Keeps elements of a `List` (`-> List`) or characters of a `Str` (`-> Str`) where `pred(item)` returns `true`.",
            details: "`pred` must return a concrete `Bool`.",
            examples: &[
                ("[filter(1..6, x => mod(x, 2) == 0), filter(\"a-b-c\", c => c != \"-\")]", "[[2, 4, 6], \"abc\"]"),
            ],
            see_also: &["map", "fold"],
        },
        BuiltinId::FOLD => DocEntry {
            name: "fold",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["fold(seq, init, (acc, item) => next_acc)"],
            summary: "Left-folds a binary callable across a `List` or `Str` starting from `init`.",
            details: "`fold(1..100, 0, Add)` sums `1..100` eagerly without deep recursion.",
            examples: &[
                ("[fold(1..5, 0, Add), fold(\"abc\", \">\", (a, c) => join(a, c))]", "[15, \">abc\"]"),
            ],
            see_also: &["scan", "nest", "map"],
        },
        BuiltinId::SCAN => DocEntry {
            name: "scan",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["scan(seq, init, (state, item) => next_state)"],
            summary: "Prefix scan over a `List` or `Str`, returning `[acc_1, acc_2, ..., acc_n]`.",
            details: "Returns `[]` when `seq` is empty.",
            examples: &[
                ("scan(1..5, 0, Add)", "[1, 3, 6, 10, 15]"),
            ],
            see_also: &["fold", "nest_list"],
        },
        BuiltinId::ZIP => DocEntry {
            name: "zip",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["zip(seq1, seq2, ...)"],
            summary: "Zips one or more `List` and/or `Str` sequences up to the shortest length.",
            details: "Automatically packs uniform numeric tuples into a 2D `TensorInt` / `TensorFloat`.",
            examples: &[
                ("[zip([1, 2, 3], [10, 20]), zip(\"ab\", [1, 2])]", "[[[1, 10], [2, 20]], [[\"a\", 1], [\"b\", 2]]]"),
            ],
            see_also: &["zip_with", "transpose"],
        },
        BuiltinId::ZIP_WITH => DocEntry {
            name: "zip_with",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["zip_with(seq_a, seq_b, (a, b) => expr)"],
            summary: "Combines two `List` or `Str` sequences elementwise up to the shorter length in a single pass.",
            details: "Avoids allocating intermediate `[a, b]` tuple lists.",
            examples: &[
                ("zip_with([1, 2, 3], [10, 20, 30], Add)", "[11, 22, 33]"),
            ],
            see_also: &["zip", "outer", "map"],
        },
        BuiltinId::OUTER => DocEntry {
            name: "outer",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["outer(list_a, list_b, (a, b) => expr)"],
            summary: "Generalized outer product producing an `m x n` matrix `[f(a_i, b_j)]`.",
            details: "Automatically packs homogeneous numeric/symbolic outputs into `TensorInt`, `TensorFloat`, or `TensorGeneric`.",
            examples: &[
                ("outer([1, 2], [10, 20, 30], Mul)", "[[10, 20, 30], [20, 40, 60]]"),
            ],
            see_also: &["tabulate", "zip_with"],
        },
        BuiltinId::NEST => DocEntry {
            name: "nest",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["nest(f, x, n)"],
            summary: "Applies unary callable `f` `n` times starting from `x` (`f(f(...f(x)...))`).",
            details: "`nest(f, x, 0)` returns `x`.",
            examples: &[
                ("nest(x => 2x + 1, 1, 4)", "31"),
            ],
            see_also: &["nest_list", "nest_while", "fold"],
        },
        BuiltinId::NEST_LIST => DocEntry {
            name: "nest_list",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["nest_list(f, x, n)"],
            summary: "Returns the trajectory `[x, f(x), f(f(x)), ..., f^n(x)]` of length `n + 1`.",
            details: "Pre-allocates `n + 1` elements.",
            examples: &[
                ("nest_list(x => 2x, 1, 4)", "[1, 2, 4, 8, 16]"),
            ],
            see_also: &["nest", "nest_while", "scan"],
        },
        BuiltinId::NEST_WHILE => DocEntry {
            name: "nest_while",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &[
                "nest_while(f, x, cond)",
                "nest_while(f, x, cond, max_steps: 1000)",
            ],
            summary: "Repeatedly updates `x = f(x)` while `cond(x)` evaluates to `true`, bounded by `max_steps`.",
            details: "Raises `StepLimitExceeded` if `cond(x)` is still `true` after `max_steps` iterations (preventing runaway infinite loops).",
            examples: &[
                ("let s = bf(2, digits: 30)\nlet r = nest_while(x => (x + s / x) / 2, bf(1, digits: 30), x => abs(x^2 - s) > bf(\"1e-25\", digits: 30))\nchop(r^2 - 2, tol: bf(\"1e-24\", digits: 30))", "0"),
            ],
            see_also: &["nest", "nest_list"],
        },
        BuiltinId::COLLECT => DocEntry {
            name: "collect",
            aliases: &[],
            category: DocCategory::Combinators,
            signatures: &["collect(expr_or_list, rule_or_ruleset)"],
            summary: "Extracts all transformed matches of `rule` across an expression/list DAG in postorder.",
            details: "Memoizes visited `ExprId`s so shared subgraphs are traversed once without exponential blowup, returning unique matches in postorder.",
            examples: &[
                ("sym x, y\ncollect(sin(x)^2 + sin(2y), sin(u) => u)", "[x, 2*y]"),
            ],
            see_also: &["symbols", "rewrite"],
        },

        // --- AST Inspection, Pattern Guards & Rewriting ---
        BuiltinId::HEAD => DocEntry {
            name: "head",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["head(expr_or_list)", "expr.head"],
            summary: "Returns the head of an `Expr` or `List` (as a `Builtin` when built-in, or head name `Str` for `List` and user heads).",
            details: "Raises `TypeError` on atomic values (`Int`, `Float`, `Str`, `Sym`, `Bool`).",
            examples: &[
                ("sym f, x\n[head(x + 1), head(sin(x)), head(f(x)), head([1, 2])]", "[<builtin:Add>, <builtin:sin>, \"f\", \"List\"]"),
            ],
            see_also: &["args", "kwargs", "with_head"],
        },
        BuiltinId::ARGS => DocEntry {
            name: "args",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["args(expr_or_list)", "expr.args"],
            summary: "Returns the 1-based positional arguments `List` of an `Expr` (or `list` itself for a `List`).",
            details: "Raises `TypeError` on atomic values.",
            examples: &[
                ("sym x, y\n(2x + y).args", "[2*x, y]"),
            ],
            see_also: &["head", "kwargs", "part"],
        },
        BuiltinId::KWARGS => DocEntry {
            name: "kwargs",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["kwargs(expr_or_list)", "expr.kwargs"],
            summary: "Returns the canonically key-sorted `[[key_str, val], ...]` keyword-argument pairs of an `Expr`.",
            details: "Returns `[]` on `List`s or `Expr`s with no keyword arguments.",
            examples: &[
                ("sym h, x\n[h(x, a: 1, b: 2) == h(x, b: 2, a: 1), h(x, a: 1, b: 2).kwargs]", "[true, [[\"a\", 1], [\"b\", 2]]]"),
            ],
            see_also: &["head", "args"],
        },
        BuiltinId::WITH_HEAD => DocEntry {
            name: "with_head",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["with_head(expr_or_list, new_head)"],
            summary: "Replaces the head of `expr_or_list` with `new_head` (`Builtin`, `Sym`, or `Str`) and re-canonicalizes.",
            details: "`with_head([a, b, c], Add)` sums a list symbolically or numerically (`a + b + c`).",
            examples: &[
                ("sym x\n[with_head([1, 2, 3], Mul), with_head(x + 2, Mul)]", "[6, 2*x]"),
            ],
            see_also: &["head", "args", "join"],
        },
        BuiltinId::SYMBOLS => DocEntry {
            name: "symbols",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["symbols(val)"],
            summary: "Returns the sorted list of distinct leaf `Sym` atoms appearing in `val`.",
            details: "Collects variable/indeterminate `Sym` leaves (excluding applied function heads `f(...)`, whereas `contains` / `free_of` check both leaves and applied heads). Uses 64-bit `sym_bloom` filters and DAG memoization.",
            examples: &[
                ("sym x, y, z\nsymbols([y + x^2, sin(x)])", "[x, y]"),
            ],
            see_also: &["contains", "free_of", "is_sym"],
        },
        BuiltinId::PART => DocEntry {
            name: "part",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "part(val, index)",
                "part(val, [i1, i2, ...])",
            ],
            summary: "Extracts a 1-based element or nested sub-part across `List`, `Tensor`, `Str`, and `Expr`.",
            details: "Handy in pipelines (`xs | part(_, 1)`) where postfix `_[1]` is disallowed.",
            examples: &[
                ("sym x, y\n[part([10, 20], 2), part(\"abc\", 3), part(sin(x + y), [1, 2])]", "[20, \"c\", y]"),
            ],
            see_also: &["set_part", "update_part", "first"],
        },
        BuiltinId::SET_PART => DocEntry {
            name: "set_part",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "set_part(target, index_or_path, new_val)",
            ],
            summary: "Functionally returns `target` with the 1-based `index_or_path` replaced by `new_val`.",
            details: "Uses compacting copy-on-write on `List`/`Tensor` buffers (transparently demoting tensors to ragged lists on shape-changing updates), requires a length-1 `Str` when updating a character inside `Str`, and re-canonicalizes updated `Expr` nodes.",
            examples: &[
                ("sym x\n[set_part([1, 2, 3], 2, 99), set_part(\"cat\", 1, \"b\"), set_part(x + 1, 1, 10)]", "[[1, 99, 3], \"bat\", 10 + x]"),
            ],
            see_also: &["update_part", "part"],
        },
        BuiltinId::UPDATE_PART => DocEntry {
            name: "update_part",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "update_part(target, index_or_path, f)",
            ],
            summary: "Functionally replaces `part(target, path)` with `f(part(target, path))`.",
            details: "Equivalent to `set_part(target, path, f(part(target, path)))`.",
            examples: &[
                ("update_part([[1, 2], [3, 4]], [2, 1], x => 10x)", "[[1, 2], [30, 4]]"),
            ],
            see_also: &["set_part", "part"],
        },
        BuiltinId::PIECEWISE => DocEntry {
            name: "piecewise",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "piecewise([guard1 => val1, guard2 => val2, ...])",
            ],
            summary: "Symbolic/concrete guarded conditional expression.",
            details: "Drops `false` branches, returns `val` immediately when the first remaining branch guard is `true`, truncates unreachable branches after `true`, and lifts unresolved symbolic guards (`Ge(x, 0)`) into a canonical `piecewise` node that re-evaluates automatically under `subst`.",
            examples: &[
                ("sym x\nlet p = piecewise([Ge(x, 0) => x, true => -x])\n[p, subst(p, ^x => -7)]", "[piecewise([Ge(x, 0) => x, true => -1*x]), 7]"),
            ],
            see_also: &["if", "Eq", "Lt", "Ge", "subst"],
        },
        BuiltinId::IS_NUMBER => DocEntry {
            name: "is_number",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_number(x)"],
            summary: "Returns `true` iff `x` is a concrete number (`Int`, `BigInt`, `Rational`, `Float`, or `BigFloat`).",
            details: "Note that symbolic constants like `pi` and `sqrt(2)` are `Expr` nodes (`is_number(pi) == false`). Auto-hoisted when used in `where` guards.",
            examples: &[
                ("[is_number(42), is_number(1/3), is_number(1.5), is_number(pi)]", "[true, true, true, false]"),
            ],
            see_also: &["is_exact_int", "is_rational", "is_float", "is_real"],
        },
        BuiltinId::IS_INT_LIT => DocEntry {
            name: "is_int_lit",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_int_lit(x)"],
            summary: "Alias for `is_exact_int(x)` (`true` iff `x` is a concrete `Int` or `BigInt`).",
            details: "Auto-hoisted onto pattern slot bindings in `where` guards.",
            examples: &[
                ("[is_int_lit(5), is_int_lit(10^30), is_int_lit(5.0), is_int_lit(1/2)]", "[true, true, false, false]"),
            ],
            see_also: &["is_exact_int", "is_rational", "is_number"],
        },
        BuiltinId::IS_EXACT_INT => DocEntry {
            name: "is_exact_int",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_exact_int(x)"],
            summary: "Returns `true` iff `x` is a concrete exact integer (`Int` or `BigInt`).",
            details: "Because reduced rationals with denominator `1` demote canonically (`6 / 3 -> 2`), `is_exact_int(6 / 3)` is `true` while `is_exact_int(2.0)` is `false`.",
            examples: &[
                ("[is_exact_int(6 / 3), is_exact_int(2.0)]", "[true, false]"),
            ],
            see_also: &["is_int_lit", "is_rational", "floor"],
        },
        BuiltinId::IS_RATIONAL => DocEntry {
            name: "is_rational",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_rational(x)"],
            summary: "Returns `true` iff `x` is an exact rational number (`Int`, `BigInt`, or `Rational`).",
            details: "Auto-hoisted in `where` guards.",
            examples: &[
                ("[is_rational(7), is_rational(3/4), is_rational(0.75)]", "[true, true, false]"),
            ],
            see_also: &["is_exact_int", "is_float", "is_number"],
        },
        BuiltinId::IS_FLOAT => DocEntry {
            name: "is_float",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_float(x)"],
            summary: "Returns `true` iff `x` is an inexact floating-point number (`Float` or `BigFloat`).",
            details: "Auto-hoisted in `where` guards.",
            examples: &[
                ("[is_float(0.0), is_float(bf(1)), is_float(0)]", "[true, true, false]"),
            ],
            see_also: &["prec_bits", "bf", "is_number"],
        },
        BuiltinId::IS_SYM => DocEntry {
            name: "is_sym",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_sym(x)"],
            summary: "Returns `true` iff `x` is a symbolic atom (`Sym`).",
            details: "Auto-hoisted in `where` guards (e.g. `diff` rules verifying the differentiation variable is a symbol).",
            examples: &[
                ("sym x\n[is_sym(x), is_sym(x + 1), is_sym(pi)]", "[true, false, false]"),
            ],
            see_also: &["sym", "symbols", "free_of"],
        },
        BuiltinId::IS_STR => DocEntry {
            name: "is_str",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_str(x)"],
            summary: "Returns `true` iff `x` is a `Str`.",
            details: "Auto-hoisted onto pattern slot bindings in `where` guards.",
            examples: &[
                ("[is_str(\"hi\"), is_str([\"hi\"]), is_str(42)]", "[true, false, false]"),
            ],
            see_also: &["to_str", "is_list"],
        },
        BuiltinId::IS_LIST => DocEntry {
            name: "is_list",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_list(x)"],
            summary: "Returns `true` iff `x` is a `List` (1D vector, ruleset, nested list, or packed N-D tensor).",
            details: "Auto-hoisted onto pattern slot bindings in `where` guards.",
            examples: &[
                ("[is_list([1, 2]), is_list(eye(2)), is_list(\"ab\")]", "[true, true, false]"),
            ],
            see_also: &["List", "is_str", "len", "shape"],
        },
        BuiltinId::IS_POSITIVE => DocEntry {
            name: "is_positive",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_positive(x)"],
            summary: "Returns `true` if `x` is statically known to be strictly positive (`> 0`).",
            details: "Recognizes positive numbers, `sym p: Positive`, `pi`, `exp(r)` / `cosh(r)` for known-real `r`, positive sums/products, and positive-base real powers. Auto-hoisted in `where` guards.",
            examples: &[
                ("sym p: Positive, x: Real\n[is_positive(p + 1), is_positive(exp(x)), is_positive(x)]", "[true, true, false]"),
            ],
            see_also: &["is_real", "sym", "abs"],
        },
        BuiltinId::IS_REAL => DocEntry {
            name: "is_real",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["is_real(x)"],
            summary: "Returns `true` if `x` is statically known to be real-valued.",
            details: "Recognizes finite numbers, `Real` / `Positive` / `Integer` symbols, `pi`, real-preserving elementary/rounding heads, and closed sums/products/integer powers. Auto-hoisted in `where` guards.",
            examples: &[
                ("sym r: Real, z\n[is_real(sin(r) + pi), is_real(z)]", "[true, false]"),
            ],
            see_also: &["is_positive", "sym"],
        },
        BuiltinId::CONTAINS => DocEntry {
            name: "contains",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["contains(val, sym_atom)"],
            summary: "Returns `true` iff `sym_atom` occurs inside `val` as a leaf or applied head (`O(1)` bloom-filtered fast path).",
            details: "Second argument must evaluate to a `Sym`. Dual of `free_of`.",
            examples: &[
                ("sym x, y\n[contains(sin(x^2 + 1), x), contains(sin(x^2 + 1), y)]", "[true, false]"),
            ],
            see_also: &["free_of", "symbols"],
        },
        BuiltinId::FREE_OF => DocEntry {
            name: "free_of",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["free_of(val, sym_atom)"],
            summary: "Returns `true` iff `sym_atom` does not occur anywhere inside `val` (`!contains(val, sym_atom)`).",
            details: "Uses 64-bit `sym_bloom` filters for 1-cycle absence checks; essential in symbolic differentiation/integration guards (`(c, v) => 0 where free_of(c, v)`).",
            examples: &[
                ("sym x, t\n[free_of(2x + 1, t), free_of(2x + t, t)]", "[true, false]"),
            ],
            see_also: &["contains", "symbols"],
        },
        BuiltinId::SUBST => DocEntry {
            name: "subst",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "subst(expr, ^x => v1, ^y => v2, ...)",
                "subst(expr, [^x => v1, ^y => v2])",
            ],
            summary: "Simultaneous outermost-first substitution of pinned symbols or concrete subexpressions.",
            details: "Validates that every rule LHS is a concrete/pinned target (`^x`, literals, or compound patterns with zero unpinned wildcards), raising `UnpinnedSubstTarget` on bare `x => v` so forgotten `^` pins never wipe out `expr`. Matches original subtrees outermost-first without descending into replacements or re-matching rebuilt parents, runs as a single pass with no size or depth budget, and skips `piecewise` branches whose guard becomes `false`.",
            examples: &[
                ("sym x, y\nsubst(x^2 + 2y, ^x => y, ^y => x)", "2*x + y^2"),
            ],
            see_also: &["^", "rewrite", "rewrite_bottom_up"],
        },
        BuiltinId::REWRITE => DocEntry {
            name: "rewrite",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "rewrite(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)",
            ],
            summary: "Bounded fixpoint term rewriting (`alias` for `rewrite_fixpoint`).",
            details: "Applies `rules` (`Rule` or `List<Rule>`) bottom-up until fixpoint, halting immediately with a minimal loop diagnostic (`CycleDetected`) on cycles or budget error (`StepBudgetExceeded`, `NodeBudgetExceeded`, `DepthBudgetExceeded`) on blowup. Include `+ ..rest` / `* ..rest` when matching a subset of summands/factors inside larger `Add`/`Mul` expressions.",
            examples: &[
                ("sym x\nlet pyth = sin(a)^2 + cos(a)^2 + ..rest => 1 + rest\nrewrite(5 + sin(2x)^2 + cos(2x)^2, pyth)", "6"),
            ],
            see_also: &["rewrite_fixpoint", "rewrite_once", "rewrite_bottom_up", "rewrite_top_down", "subst"],
        },
        BuiltinId::REWRITE_FIXPOINT => DocEntry {
            name: "rewrite_fixpoint",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "rewrite_fixpoint(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)",
            ],
            summary: "Iterates bottom-up DAG rewriting until `expr` reaches a normal form or hits an explicit safety bound.",
            details: "Identical to `rewrite(expr, rules, ...)`.",
            examples: &[
                ("sym f, x\nrewrite_fixpoint(f(f(f(x))), f(u) => u)", "x"),
            ],
            see_also: &["rewrite", "rewrite_bottom_up", "rewrite_top_down", "rewrite_once"],
        },
        BuiltinId::REWRITE_ONCE => DocEntry {
            name: "rewrite_once",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &["rewrite_once(expr, rules)"],
            summary: "Attempts at most one root-level rule replacement on `expr`, returning `expr` unchanged on miss.",
            details: "Unlike a direct call `rules(expr)` (which raises `MatchError` if no clause matches), `rewrite_once` returns `expr` untouched when unmatched. For full tree passes, use `rewrite_bottom_up`, `rewrite_top_down`, or `rewrite`.",
            examples: &[
                ("sym f, x\n[rewrite_once(f(f(x)), f(u) => u), rewrite_once(x + 1, f(u) => u)]", "[f(x), 1 + x]"),
            ],
            see_also: &["rewrite", "rewrite_top_down", "rewrite_bottom_up"],
        },
        BuiltinId::REWRITE_BOTTOM_UP => DocEntry {
            name: "rewrite_bottom_up",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "rewrite_bottom_up(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)",
            ],
            summary: "Single-pass postorder (children-before-parent) DAG rewrite with shared-subgraph memoization.",
            details: "Visits each unique DAG node once, rewriting children first and then attempting `rules` once at the rebuilt parent.",
            examples: &[
                ("sym h, x\nrewrite_bottom_up(h(h(x)), h(u) => [u])", "[[x]]"),
            ],
            see_also: &["rewrite_top_down", "rewrite_fixpoint", "subst"],
        },
        BuiltinId::REWRITE_TOP_DOWN => DocEntry {
            name: "rewrite_top_down",
            aliases: &[],
            category: DocCategory::Rewriting,
            signatures: &[
                "rewrite_top_down(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)",
            ],
            summary: "Single-pass preorder (outermost-first) DAG rewrite with shared-subgraph memoization.",
            details: "Attempts `rules` at each node before descending into its children; once a node matches, its replacement is left untouched within the pass (use `rewrite` / `rewrite_fixpoint` for repeated application).",
            examples: &[
                ("sym g, x\n[rewrite_top_down(g(g(x)) + 1, g(u) => [u]), rewrite_top_down(x + 1, ^x => sin(x))]", "[1 + [g(x)], 1 + sin(x)]"),
            ],
            see_also: &["rewrite_bottom_up", "rewrite_fixpoint", "rewrite_once"],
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
    let mut raw: Vec<DocEntry> = Vec::with_capacity(SYNTAX_DOCS.len() + 4 + BuiltinId::ALL.len());
    raw.extend_from_slice(SYNTAX_DOCS);
    raw.push(prelude_doc(PreludeId::Pi));
    raw.push(prelude_doc(PreludeId::IndexHead));
    raw.push(prelude_doc(PreludeId::ListHead));
    raw.push(prelude_doc(PreludeId::RangeHead));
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

/// Resolves a CLI / REPL help query (`sin`, `=>`, `pipe`, `sequences`, `real_digits`, ...) to a `DocLookup`.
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
        // Check if an alias matches an operator specifically (e.g. `operators` is an entry in `Syntax`)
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
        }

        // Verify every `BuiltinId::ALL` and `PreludeId` is documented and lookupable:
        for &bid in BuiltinId::ALL {
            let doc = builtin_doc(bid);
            assert_eq!(doc.name, bid.name());
            assert!(matches!(lookup_doc(bid.name()), Some(DocLookup::Entry(_))));
        }
        for pid in [
            PreludeId::Pi,
            PreludeId::IndexHead,
            PreludeId::ListHead,
            PreludeId::RangeHead,
        ] {
            let doc = prelude_doc(pid);
            assert_eq!(doc.name, pid.name());
            assert!(matches!(lookup_doc(pid.name()), Some(DocLookup::Entry(_))));
        }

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
