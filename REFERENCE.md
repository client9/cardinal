# Cardinal Language & Function Reference

> Generated from [`src/docs.rs`](src/docs.rs) and verified against `cardinal-core` doctests in `cargo test`.
> For a newcomer tour and mental-model guide, see [`GUIDE.md`](GUIDE.md). For runtime internals and EBNF grammar, see [`SPEC.md`](SPEC.md). In the terminal, run `cardinal --doc [topic]`.

## Contents

1. [Syntax, Bindings & Operators](#1-syntax-bindings--operators) — `let`, `sym`, `fn`, `=>`, `^`, `..`, `end`, `|`, `_`, `if`, `operators`
2. [Numeric Tower, Precision & Base Digits](#2-numeric-tower-precision--base-digits) — `Pi`, `Rational`, `Chop`, `EvaluateFloat64`, `BigFloat`, `EvaluateBigFloat`, `PrecisionBits`, `RealDigits`, `FromDigits`
3. [Elementary, Rounding & Modular Math](#3-elementary-rounding--modular-math) — `Sin`, `Cos`, `Exp`, `Ln`, `Abs`, `Sqrt`, `Tan`, `ArcSin`, `ArcCos`, `ArcTan`, `ArcTan2`, `Sinh`, `Cosh`, `Tanh`, `ArcSinh`, `ArcCosh`, `ArcTanh`, `CubeRoot`, `Agm`, `Floor`, `Ceiling`, `Truncate`, `Round`, `Mod`, `Remainder`
4. [Unified Sequences (`List` & `Str`), Text & Forms](#4-unified-sequences-list--str-text--forms) — `Length`, `Chunk`, `First`, `Last`, `Rest`, `Take`, `Drop`, `Reverse`, `Join`, `PadLeft`, `PadRight`, `Split`, `ToString`, `Characters`, `Bytes`, `FromBytes`, `Trim`, `InputForm`, `FullForm`
5. [Vectors, Matrices & Tensors](#5-vectors-matrices--tensors) — `Range`, `LinearSpace`, `LogSpace`, `Tabulate`, `Fill`, `Zeros`, `Ones`, `IdentityMatrix`, `Diagonal`, `SymbolVector`, `SymbolMatrix`, `Shape`, `Flatten`, `Reshape`, `Transpose`, `PermuteAxes`
6. [Higher-Order & Iterative Combinators](#6-higher-order--iterative-combinators) — `Zip`, `ZipWith`, `Outer`, `Map`, `MapElements`, `Filter`, `Fold`, `Scan`, `Nest`, `NestList`, `NestWhile`, `Collect`
7. [AST Inspection, Pattern Guards & Rewriting](#7-ast-inspection-pattern-guards--rewriting) — `Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Equal`, `Unequal`, `Less`, `LessEqual`, `Greater`, `GreaterEqual`, `Head`, `Arguments`, `KeywordArguments`, `WithHead`, `Symbols`, `Part`, `SetPart`, `UpdatePart`, `FlattenHead`, `Substitute`, `Rewrite`, `RewriteOnce`, `RewriteBottomUp`, `RewriteTopDown`, `RewriteFixpoint`, `Piecewise`, `IsNumber`, `IsInteger`, `IsRational`, `IsFloat`, `IsSymbol`, `IsPositive`, `IsReal`, `Contains`, `FreeOf`, `IsString`, `IsList`, `List`, `Index`

---

## 1. Syntax, Bindings & Operators

Lexical bindings (`let`, `sym`, `fn`), Go-style uppercase exports, unified `=>` rules, `^` pins, `|` pipes, `_` placeholders, and `..` / `end`.

### `let`

```text
let name = expr
let ExportedName = expr
{ stmt1; stmt2; resultExpr }
```

**Binds an eagerly evaluated immutable value in the current lexical scope.**

`let` is strictly non-recursive (`name` is not in scope while evaluating `expr`). Top-level bindings whose identifier begins with an uppercase letter are exported by the module (Go-style visibility). `{ ... }` introduces a nested lexical statement/expression block whose value is its trailing expression; `{ ... }` never denotes a set or dictionary.

**Examples:**

```cardinal
let x = 2 + 3
let y = 10x
y + 1
// => 51

let a = 10
let b = { let a = 3; a^2 + 1 }
a + b
// => 20
```

*See also:* `sym`, `fn`, `=>`

### `sym`

```text
sym x, y: Real, z: Positive, k: Integer
```

**Declares fresh lexically scoped symbolic atoms with optional domain assumptions.**

Undeclared identifiers are compile-time errors so typos never silently invent new symbols. Supported domains are `Complex` (default), `Real`, `Positive` (enables `(z^a)^b -> z^(a*b)`), and `Integer` (folds `Floor(k) -> k` and `Mod(k, 1) -> 0`).

**Examples:**

```cardinal
sym x, p: Positive, k: Integer
[(x^2)^(1/2), (p^2)^(1/2), Floor(k)]
// => [(x^2)^(1/2), p, k]
```

*See also:* `let`, `IsSymbol`, `IsPositive`, `IsReal`, `Symbols`

### `fn`

```text
fn name(p1, p2, opt: default) => body (where guard)?
fn ExportedName(...) => body
fn name = [clause1, clause2, ...]
```

**Declares a recursive lexical function or multi-clause pattern-matching ruleset.**

`fn` brings `name` into scope inside its own body so single-clause functions and multi-clause `[ ... ]` rulesets can call themselves recursively. Following Go-style visibility, top-level `fn` (as well as `let` and `sym`) bindings starting with an uppercase letter are exported in `ModuleEvalOutput::exports`.

**Examples:**

```cardinal
fn factorial = [
  0 => 1,
  n => n * factorial(n - 1) where IsInteger(n) && n > 0,
]
factorial(6)
// => 720
```

*See also:* `=>`, `let`, `Rewrite`

### `=>`

```text
pattern => body
pattern => body where guard
(p1, p2, key: default) => body (where guard)?
[pat1 => rhs1, pat2 => rhs2]
```

**Unified right-associative constructor for functions, lambdas, pattern matchers, and rewrite rules.**

A single `=>` produces a `Rule`; a `List` of `Rule`s (`[...]`) is simultaneously a 1-based indexable `List` and a discrimination-tree-indexed multi-clause callable. Direct calls `f(x)` raise `MatchError` if no clause matches; tree passes `Rewrite*(expr, f)` leave unmatched nodes untouched. Top-level `&&` conjuncts in `where` are automatically hoisted onto pattern slot bindings.

**Examples:**

```cardinal
let square = x => x^2
square(7)
// => 49

let scale = (x, factor: 2) => factor * x
[scale(5), scale(5, factor: 10)]
// => [10, 50]

sym x
let r = Sin(2a) => 2 * Sin(a) * Cos(a) where IsSymbol(a)
Rewrite(1 + Sin(2x), r)
// => 1 + 2*Sin(x)*Cos(x)
```

*See also:* `fn`, `^`, `_`, `Substitute`, `Rewrite`

### `^`

```text
^ident => replacement   (* pattern pin on LHS of `=>` *)
base ^ exp              (* right-associative power in expressions/patterns *)
```

**Pins an outer lexical binding inside a pattern (`^x`), or raises `base` to `exp` (`a^b`).**

On the LHS of `=>`, bare identifiers allocate fresh wildcard slots (`Pat::Var`), while `^ident` resolves `ident` from the enclosing scope and matches only values equal to it (`Pat::Pin`). `Substitute(expr, ^x => val)` requires pinned/concrete LHS targets so unpinned wildcards cannot accidentally wipe out an entire expression. In expression position, `^` is right-associative exponentiation (`2^3^2 == 2^(3^2) == 512`, `-2^2 == -(2^2) == -4`).

**Examples:**

```cardinal
sym x, y
Substitute(x^2 + y, ^x => 3)
// => 9 + y

[2^3^2, -2^2]
// => [512, -4]
```

*See also:* `=>`, `Substitute`, `Power`

### `..`

```text
start .. stop           (* 1-based inclusive unit-step range *)
seq[start .. stop]      (* O(1) zero-copy List / Str / Tensor slice *)
..name  |  ..           (* multiset / list rest pattern on LHS of `=>` *)
```

**1-based inclusive range/slice operator in expressions, and rest binder in `Add`/`Multiply`/`List` patterns.**

Binds looser than `+` and `-` (`i + 1 .. n - 1` parses as `(i + 1)..(n - 1)`). When `start > stop`, both `start..stop` and `seq[start..stop]` return empty (`[]` or `""`); when `start <= stop`, slice bounds outside `1..=Length(seq)` raise `OneBasedIndexOutOfBounds`. Non-unit steps use `Range(start, stop, step: s)`. In pattern position, at most one `..rest` binder may appear inside an `Add`, `Multiply`, or `List` pattern.

**Examples:**

```cardinal
1..5
// => [1, 2, 3, 4, 5]

"cardinal"[2..5]
// => "ardi"

let headTail = [h, ..t] => [h, t]
headTail([10, 20, 30, 40])
// => [10, [20, 30, 40]]
```

*See also:* `end`, `Range`, `Take`, `Drop`, `Rest`

### `end`

```text
seq[end]
seq[2..end-1]
mat[1..end, end]
```

**Contextual axis-length keyword valid inside `target[...]` (and `Index(target, ...)`) indexing and slicing.**

Resolves to `Length(target)` for 1D `List` and `Str` targets, `Shape(M)[axis]` per axis on packed tensors, per-element lengths when slicing ragged nested lists/strings, and symbolic `end` when `target` is symbolic. Using `end` outside `[...]` or `Index(...)` is a compile-time error.

**Examples:**

```cardinal
let s = "abcdef"
[s[end], s[2..end-1]]
// => ["f", "bcde"]

let words = ["alpha", "beta"]
words[1..2, 2..end-1]
// => ["lph", "et"]
```

*See also:* `..`, `Length`, `Shape`, `Last`, `Index`

### `|`

```text
lhs | unaryCallable
val | f(_, arg2) | g
```

**Strict left-associative unary pipeline operator (`lhs | rhs` lowers to `rhs(lhs)`).**

Unlike Elixir `|>` or R pipes, `|` never implicitly stuffs `lhs` into an arbitrary call argument list; `rhs` must evaluate to a unary callable (`Rule`, `List<Rule>`, unary `Builtin`, or 1-hole `_`-desugared closure). Binds looser than `||` and tighter than `=>`.

**Examples:**

```cardinal
0 | Cos | Sin
// => Sin(1)

[1, 2, 3, 4] | Drop(_, 1) | Reverse
// => [4, 3, 2]
```

*See also:* `_`, `=>`

### `_`

```text
f(_, b)         (* desugars to `__p1 => f(__p1, b)` *)
f(_, _)         (* desugars to `(__p1, __p2) => f(__p1, __p2)` *)
f(a, key: _)    (* desugars to `__p1 => f(a, key: __p1)` *)
_ => body       (* anonymous wildcard in pattern position *)
```

**Flat call-argument partial-application placeholder in expressions, and anonymous wildcard in patterns.**

Each direct `_` in a call's argument list desugars left-to-right into a synthetic parameter of an immediately enclosing `Rule`. Nested `_` inside a call that already contains `_` (e.g. `f(_, g(_))`) or bare expression `_` (`_ + 1`, `_[1]`) is a compile-time error—write an explicit `x => ...` lambda instead.

**Examples:**

```cardinal
let subFrom10 = Subtract(10, _)
subFrom10(3)
// => 7

"00123" | Drop(_, 2)
// => "123"
```

*See also:* `|`, `=>`

### `if`

```text
if cond { thenBlock } else { elseBlock }
```

**Concrete boolean conditional expression.**

`cond` must evaluate to a concrete `Bool` (`true` or `false`), and `else` is required so both branches produce a value. Passing a symbolic relation such as `Less(x, 0)` raises `SymbolicConditionInConcreteBranch`; use `Piecewise([...])` for symbolic guarded expressions.

**Examples:**

```cardinal
let x = -5
if x < 0 { -x } else { x }
// => 5
```

*See also:* `Piecewise`, `Equal`, `Less`

### `operators`

```text
Postfix (`f(x)`, `x[i]`, `e.head`) > `^` > Juxtaposition (`2x`) > Unary (`-`, `!`) > `*`, `/` > `+`, `-` > `..` > `== != < <= > >=` > `&&` > `||` > `|` > `=>`
```

**Operator precedence hierarchy, safe numeric juxtaposition (`2x`), and concrete vs. symbolic comparisons.**

An integer or float literal immediately adjacent (no whitespace) to an identifier or `(` inserts multiplication (`2x^2 == 2 * (x^2)`, `2(x + 1)`), while space-separated identifiers (`x y`) are never implicit multiplication. Concrete `==` / `!=` test canonical logical equality (`0 != 0.0`, while packed tensors equal logically identical nested lists); `<`, `<=`, `>`, `>=` require concrete real numbers (use `Equal`..`GreaterEqual` for symbolic relations).

**Examples:**

```cardinal
sym x
[2x^2 + 3x, 0 == 0.0, [1, 2] == 1..2]
// => [3*x + 2*x^2, false, true]
```

*See also:* `Equal`, `Piecewise`, `Chop`, `FullForm`

---

## 2. Numeric Tower, Precision & Base Digits

Exact integers & `Rational`, symbolic `Pi`, `BigFloat` precision (`BigFloat`, `EvaluateBigFloat`), `Chop`, and `RealDigits` / `FromDigits`.

### `Pi`

```text
Pi
```

**Exact symbolic mathematical constant pi (3.141592653589793...).**

Remains exact Tier 3 symbolic (`Positive` and `Real`) in algebraic expressions (`2 * Pi`, `Pi^2 / 6`) until combined with an inexact float or evaluated via `EvaluateFloat64(Pi)` / `EvaluateBigFloat(Pi, digits: d)`.

**Examples:**

```cardinal
2 * Pi + Pi
// => 3*Pi

EvaluateBigFloat(Pi, digits: 20)
// => 3.1415926535897932385
```

*See also:* `Exp`, `EvaluateBigFloat`, `EvaluateFloat64`, `Sin`, `Cos`

### `Rational`

```text
Rational(numerator, denominator)
```

**Constructs an exact reduced rational number `numerator / denominator` from two exact integers.**

Canonical `FullForm` constructor for exact fractions (`FullForm(1/3) == "Rational(1, 3)"`). Automatically reduces by `gcd` with positive denominator and demotes `denominator == 1` to `Int` / `BigInt`. Raises `DivisionByZero` when `denominator == 0`, and `TypeError` on non-integer arguments.

**Examples:**

```cardinal
[Rational(6, 8), Rational(-4, -2), FullForm(1/3)]
// => [3/4, 2, "Rational(1, 3)"]
```

*See also:* `Divide`, `IsRational`, `IsInteger`, `FullForm`

### `Chop`

```text
Chop(expr)
Chop(expr, tolerance)
Chop(expr, tolerance: 1e-12)
```

**Replaces inexact `Float` and `BigFloat` values satisfying `|v| < tolerance` with exact `0`.**

Because inexact `0.0` never annihilates symbols (`0.0 * x -> 0.0*x`), `Chop` cleanly restores exact symbolic cancellation across expressions, lists, and packed tensors (`0.0 * x | Chop -> 0`). Accepts `Float`, `BigFloat`, `Rational`, or `Int` tolerances `>= 0`.

**Examples:**

```cardinal
sym x
(1e-15 * x + 2.0) | Chop
// => 2.0

EvaluateBigFloat(Sin(Pi), digits: 30) | Chop(_, tolerance: BigFloat("1e-25", digits: 30))
// => 0
```

*See also:* `EvaluateFloat64`, `EvaluateBigFloat`, `Multiply`

### `EvaluateFloat64`

```text
EvaluateFloat64(expr)
```

**Coerces exact numbers, `Pi`, and elementary expressions across DAGs, lists, and tensors to hardware `Float` (`f64`, 53 bits).**

Unresolved symbolic subexpressions remain symbolic with numeric constants converted to `f64`.

**Examples:**

```cardinal
EvaluateFloat64([1/2, Pi])
// => [0.5, 3.141592653589793]
```

*See also:* `EvaluateBigFloat`, `BigFloat`, `Chop`

### `BigFloat`

```text
BigFloat(val)
BigFloat(val, bits)
BigFloat(val, bits: 256)
BigFloat(val, digits: d)
```

**Constructs an arbitrary-precision `BigFloat` from a concrete number or decimal string.**

`bits` and `digits` (`p = ceil(d * log2(10))`) are mutually exclusive, defaulting to `bits: 256`. Passing a decimal `Str` such as `BigFloat("0.1", digits: 50)` parses directly to `p` bits without `f64` truncation, and serves as the lossless `FullForm` representation for `BigFloat` values. For symbolic expressions (`Pi`, `Sqrt(2)`), use `EvaluateBigFloat`.

**Examples:**

```cardinal
let x = BigFloat("0.1", digits: 30)
[x, PrecisionBits(x)]
// => [0.1, 100]
```

*See also:* `EvaluateBigFloat`, `EvaluateFloat64`, `PrecisionBits`, `RealDigits`, `FullForm`

### `EvaluateBigFloat`

```text
EvaluateBigFloat(expr)
EvaluateBigFloat(expr, bits)
EvaluateBigFloat(expr, bits: 256)
EvaluateBigFloat(expr, digits: d)
```

**Evaluates symbolic constants (`Pi`) and exact subtrees in `BigFloat` arithmetic.**

Walks `expr` (including lists and tensors) at `p + 32` internal guard bits before rounding the final result to `p` bits (`bits: 256` default, or `digits: d`), while respecting Model A `min(p0, p)` on already-inexact float leaves.

**Examples:**

```cardinal
EvaluateBigFloat(Sqrt(2) + Sin(Pi / 4), digits: 25)
// => 2.121320343559642573202533
```

*See also:* `BigFloat`, `EvaluateFloat64`, `PrecisionBits`, `Chop`, `RealDigits`

### `PrecisionBits`

```text
PrecisionBits(x)
```

**Returns the mantissa bit precision of a floating-point value (`53` for `Float`, `p` for `BigFloat(p)`).**

Raises `TypeError` on exact numbers or non-float values.

**Examples:**

```cardinal
[PrecisionBits(1.0), PrecisionBits(BigFloat(1, bits: 128)), PrecisionBits(1.0 + BigFloat(1, bits: 200))]
// => [53, 128, 53]
```

*See also:* `BigFloat`, `EvaluateBigFloat`, `IsFloat`

### `RealDigits`

```text
RealDigits(x)
RealDigits(x, length, base: 10, at: exp - 1)
```

**Extracts base-`base` digits of `|x|` into `[digitsList, exp]` where `digitsList` is always a flat integer list.**

Represents `|x| ~ sum(d_i * base^(exp - i))`. Omitting `at:` starts at the leading nonzero digit (`exp - 1`); passing `at: -1` starts immediately after the radix point (`base^-1`), preserving leading fractional zeros. Non-terminating `Rational`s require an explicit `length` (never returning nested repeating cycles). On `Float` / `BigFloat(p)`, rounds `|x|` once to its `D = floor(p * log_b(2))` significant base-`b` digits and raises `DomainError` if `length` asks for places beyond available precision.

**Examples:**

```cardinal
RealDigits(12345)
// => [[1, 2, 3, 4, 5], 5]

RealDigits(3 / 1000, 5, at: -1)
// => [[0, 0, 3, 0, 0], 0]

EvaluateBigFloat(Pi, digits: 20) | RealDigits(_, 10, at: -1) | First
// => [1, 4, 1, 5, 9, 2, 6, 5, 3, 5]
```

*See also:* `FromDigits`, `EvaluateBigFloat`, `Mod`, `ToString`, `Join`

### `FromDigits`

```text
FromDigits(digits, base: 10)
FromDigits([digits, exp], base: 10)
```

**Reconstructs an exact `Int`, `BigInt`, or `Rational` from a flat digit list or `[digits, exp]` pair.**

`FromDigits([d_1, ..., d_k], base: b)` computes the exact integer `sum(d_i * b^(k - i))`; `FromDigits([digits, exp], base: b)` scales by `b^(exp - k)` to produce an exact integer or reduced `Rational`. Digits outside `0..base-1` raise `DomainError`.

**Examples:**

```cardinal
[FromDigits([2, 0, 2, 6]), FromDigits([[1, 2, 5], 1]), FromDigits([1, 1, 1, 1], base: 2)]
// => [2026, 5/4, 15]
```

*See also:* `RealDigits`, `Join`

---

## 3. Elementary, Rounding & Modular Math

Symbolic-lifting elementary functions (`Sin`..`ArcTanh`, `Exp`, `Ln`, `Sqrt`, `CubeRoot`, `Agm`), integer rounding, and `Mod` / `Remainder`.

### `Sin`

```text
Sin(x)
```

**Sine function (radians).**

Folds `Sin(0) -> 0`, evaluates concretely on `Float` (`f64`) and `BigFloat(p)` at precision `p`, and stays exact (`Sin(1)`, `Sin(Pi/7)`) on non-zero exact/symbolic inputs until `EvaluateFloat64` or `EvaluateBigFloat`.

**Examples:**

```cardinal
sym x
[Sin(0), Sin(x), EvaluateBigFloat(Sin(Pi / 6), digits: 20)]
// => [0, Sin(x), 0.5]
```

*See also:* `Cos`, `Tan`, `ArcSin`, `Sinh`, `Pi`

### `Cos`

```text
Cos(x)
```

**Cosine function (radians).**

Folds `Cos(0) -> 1`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `Cos(x)`.

**Examples:**

```cardinal
[Cos(0), EvaluateBigFloat(Cos(Pi / 3), digits: 20)]
// => [1, 0.5]
```

*See also:* `Sin`, `Tan`, `ArcCos`, `Cosh`

### `Exp`

```text
Exp(x)
```

**Natural exponential `e^x` (Euler's constant `e` is `Exp(1)`).**

Folds `Exp(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and keeps `Exp(1)` exact Tier 3 symbolic until numeric evaluation.

**Examples:**

```cardinal
[Exp(0), IsPositive(Exp(1)), EvaluateBigFloat(Exp(1), digits: 20)]
// => [1, true, 2.7182818284590452353]
```

*See also:* `Ln`, `Power`, `Pi`

### `Ln`

```text
Ln(x)
```

**Natural logarithm `ln(x)`.**

Folds `Ln(1) -> 0`, raises `DomainError` on `0` or negative floats (`x <= 0`), evaluates on positive `Float` / `BigFloat`, and lifts positive exact/symbolic inputs.

**Examples:**

```cardinal
[Ln(1), EvaluateBigFloat(Ln(Exp(3)), digits: 20)]
// => [0, 3.0]
```

*See also:* `Exp`, `LogSpace`

### `Abs`

```text
Abs(x)
```

**Absolute value `|x|`.**

Evaluates concretely across all numeric tiers (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`), folds `Abs(p) -> p` when `p` is known `Positive`, and lifts general symbolic expressions to `Abs(x)`.

**Examples:**

```cardinal
sym x, p: Positive
[Abs(-7/3), Abs(p), Abs(x)]
// => [7/3, p, Abs(x)]
```

*See also:* `IsPositive`, `Chop`

### `Sqrt`

```text
Sqrt(x)
```

**Principal square root (`x^(1/2)`).**

Lowers to canonical `Power(x, Rational(1, 2))`: simplifies exact rational/integer perfect squares (`Sqrt(9/16) -> 3/4`), evaluates positive floats, raises `DomainError` on negative concrete floats, and matches in patterns (`Sqrt(u) => ...`).

**Examples:**

```cardinal
[Sqrt(9/16), Sqrt(2)^2, EvaluateBigFloat(Sqrt(2), digits: 20)]
// => [3/4, 2, 1.4142135623730950488]
```

*See also:* `CubeRoot`, `Power`

### `Tan`

```text
Tan(x)
```

**Tangent function (radians).**

Folds `Tan(0) -> 0`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `Tan(x)`.

**Examples:**

```cardinal
[Tan(0), EvaluateBigFloat(Tan(Pi / 4), digits: 20)]
// => [0, 1.0]
```

*See also:* `Sin`, `Cos`, `ArcTan`, `Tanh`

### `ArcSin`

```text
ArcSin(x)
```

**Inverse sine (`arcsin(x)` in `[-Pi/2, Pi/2]`).**

Folds `ArcSin(0) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[ArcSin(0), EvaluateBigFloat(6 * ArcSin(1/2) / Pi, digits: 20)]
// => [0, 1.0]
```

*See also:* `Sin`, `ArcCos`, `ArcTan`, `ArcSinh`

### `ArcCos`

```text
ArcCos(x)
```

**Inverse cosine (`arccos(x)` in `[0, Pi]`).**

Folds `ArcCos(1) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[ArcCos(1), EvaluateBigFloat(3 * ArcCos(1/2) / Pi, digits: 20)]
// => [0, 1.0]
```

*See also:* `Cos`, `ArcSin`, `ArcTan`, `ArcCosh`

### `ArcTan`

```text
ArcTan(x)
```

**Inverse tangent (`arctan(x)` in `(-Pi/2, Pi/2)`).**

Folds `ArcTan(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[ArcTan(0), EvaluateBigFloat(4 * ArcTan(1) - Pi, digits: 30) | Chop]
// => [0, 0]
```

*See also:* `Tan`, `ArcTan2`, `ArcTanh`

### `ArcTan2`

```text
ArcTan2(y, x)
```

**Two-argument quadrant-aware angle `arctan2(y, x)` in `(-Pi, Pi]`.**

Folds `ArcTan2(0, x) -> 0` when `x` is known `Positive`, raises `DomainError` at `(0, 0)`, evaluates on floats at `min(p_y, p_x)`, and lifts exact/symbolic arguments.

**Examples:**

```cardinal
[ArcTan2(0, 5), EvaluateBigFloat(4 * ArcTan2(1, 1) / Pi, digits: 20)]
// => [0, 1.0]
```

*See also:* `ArcTan`, `Sin`, `Cos`

### `Sinh`

```text
Sinh(x)
```

**Hyperbolic sine `(e^x - e^-x) / 2`.**

Folds `Sinh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[Sinh(0), EvaluateBigFloat(Sinh(Ln(2)), digits: 20)]
// => [0, 0.75]
```

*See also:* `Cosh`, `Tanh`, `ArcSinh`, `Exp`

### `Cosh`

```text
Cosh(x)
```

**Hyperbolic cosine `(e^x + e^-x) / 2`.**

Folds `Cosh(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[Cosh(0), EvaluateBigFloat(Cosh(Ln(2)), digits: 20)]
// => [1, 1.25]
```

*See also:* `Sinh`, `Tanh`, `ArcCosh`, `Exp`

### `Tanh`

```text
Tanh(x)
```

**Hyperbolic tangent `Sinh(x) / Cosh(x)`.**

Folds `Tanh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[Tanh(0), EvaluateBigFloat(Tanh(Ln(2)), digits: 20)]
// => [0, 0.6]
```

*See also:* `Sinh`, `Cosh`, `ArcTanh`

### `ArcSinh`

```text
ArcSinh(x)
```

**Inverse hyperbolic sine `Ln(x + Sqrt(x^2 + 1))`.**

Folds `ArcSinh(0) -> 0`, defined on all real numbers, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[ArcSinh(0), EvaluateBigFloat(Sinh(ArcSinh(3)), digits: 20)]
// => [0, 3.0]
```

*See also:* `Sinh`, `ArcCosh`, `ArcTanh`

### `ArcCosh`

```text
ArcCosh(x)
```

**Inverse hyperbolic cosine `Ln(x + Sqrt(x^2 - 1))` for `x >= 1`.**

Folds `ArcCosh(1) -> 0`, raises `DomainError` on concrete reals `< 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[ArcCosh(1), EvaluateBigFloat(Cosh(ArcCosh(5)), digits: 20)]
// => [0, 5.0]
```

*See also:* `Cosh`, `ArcSinh`, `ArcTanh`

### `ArcTanh`

```text
ArcTanh(x)
```

**Inverse hyperbolic tangent `Ln((1 + x) / (1 - x)) / 2` for `|x| < 1`.**

Folds `ArcTanh(0) -> 0`, raises `DomainError` when `|x| >= 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[ArcTanh(0), EvaluateBigFloat(Tanh(ArcTanh(1/2)), digits: 20)]
// => [0, 0.5]
```

*See also:* `Tanh`, `ArcSinh`, `ArcCosh`

### `CubeRoot`

```text
CubeRoot(x)
```

**Real cube root (preserving negative real roots: `CubeRoot(-8) -> -2`).**

Extracts exact cube roots of integers and rationals (`CubeRoot(-27/8) -> -3/2`), evaluates all real `Float` and `BigFloat` values, and lifts non-perfect-cube exact/symbolic inputs into `CubeRoot(x)`.

**Examples:**

```cardinal
[CubeRoot(-27/8), CubeRoot(5), EvaluateBigFloat(CubeRoot(-8.0), digits: 20)]
// => [-3/2, CubeRoot(5), -2.0]
```

*See also:* `Sqrt`, `Power`

### `Agm`

```text
Agm(x, y)
```

**Arithmetic-geometric mean of `x` and `y`.**

Folds `Agm(x, x) -> x` and zero endpoints to `0`, evaluates quadratically fast on same-sign `Float` and `BigFloat` operands (raising `DomainError` on opposite signs), and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[Agm(3, 3), EvaluateBigFloat(Agm(1, Sqrt(2)), digits: 20)]
// => [3, 1.1981402347355922074]
```

*See also:* `Sqrt`, `EvaluateBigFloat`

### `Floor`

```text
Floor(x)
```

**Greatest exact integer `<= x`.**

Evaluates any finite concrete number (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`) to an exact `Int` or `BigInt`, folds idempotently on `Integer`-domain symbols and rounding heads (`Floor(Ceiling(x)) -> Ceiling(x)`), and lifts symbolically otherwise.

**Examples:**

```cardinal
sym k: Integer, x
[Floor(7/2), Floor(-7/2), Floor(k), Floor(x)]
// => [3, -4, k, Floor(x)]
```

*See also:* `Ceiling`, `Truncate`, `Round`, `Mod`

### `Ceiling`

```text
Ceiling(x)
```

**Least exact integer `>= x`.**

Evaluates any finite concrete number to an exact `Int` or `BigInt`, folds on known-integer expressions, and lifts symbolically otherwise.

**Examples:**

```cardinal
[Ceiling(7/2), Ceiling(-7/2), Ceiling(4.0)]
// => [4, -3, 4]
```

*See also:* `Floor`, `Truncate`, `Round`

### `Truncate`

```text
Truncate(x)
```

**Exact integer part of `x` rounded toward `0`.**

Satisfies `x == Truncate(x) + Remainder(x, 1)` for all finite real numbers. Returns an exact `Int` or `BigInt` on concrete numbers and lifts symbolically otherwise.

**Examples:**

```cardinal
[Truncate(7/2), Truncate(-7/2), Truncate(-3.9)]
// => [3, -3, -3]
```

*See also:* `Floor`, `Ceiling`, `Round`, `Remainder`

### `Round`

```text
Round(x)
```

**Nearest exact integer to `x`, rounding half-way cases to even (`Nearest` / bankers' rounding).**

Evaluates any finite concrete number (`5/2 -> 2`, `7/2 -> 4`, `-5/2 -> -2`) to an exact `Int` or `BigInt`, and lifts symbolically otherwise.

**Examples:**

```cardinal
[Round(5/2), Round(7/2), Round(-5/2), Round(2.6)]
// => [2, 4, -2, 3]
```

*See also:* `Floor`, `Ceiling`, `Truncate`

### `Mod`

```text
Mod(x, y)
```

**Floored modulo `x - y * Floor(x / y)` (takes the sign of divisor `y`).**

`Mod(x, 1)` extracts the `[0, 1)` fractional part. Exact inputs stay exact (`Int`/`BigInt`/`Rational`); float inputs compute exact dyadic remainders rounded to `min(p_x, p_y)`. Raises `DivisionByZero` when `y == 0` or `0.0`.

**Examples:**

```cardinal
[Mod(-7, 3), Mod(7, -3), Mod(17/5, 1), Mod(-17/5, 1)]
// => [2, -2, 2/5, 3/5]
```

*See also:* `Remainder`, `Floor`, `RealDigits`

### `Remainder`

```text
Remainder(x, y)
```

**Truncated remainder `x - y * Truncate(x / y)` (takes the sign of dividend `x`).**

Satisfies `x == y * Truncate(x / y) + Remainder(x, y)`. Preserves exactness on exact inputs and `min(p_x, p_y)` on floats; raises `DivisionByZero` when `y == 0` or `0.0`.

**Examples:**

```cardinal
[Remainder(-7, 3), Remainder(7, -3), Remainder(-17/5, 1)]
// => [-1, 1, -2/5]
```

*See also:* `Mod`, `Truncate`

---

## 4. Unified Sequences (`List` & `Str`), Text & Forms

1-based indexing and zero-copy operations across `List` and `Str`, same-head `Join`, UTF-8 bridges, and `InputForm` / `FullForm`.

### `Length`

```text
Length(seq)
```

**Returns the top-level element count of a `List` or Unicode scalar (`char`) count of a `Str` in `O(1)`.**

On matrices/tensors of shape `[m, n, ...]`, returns the leading axis length `m` (use `Shape(M)` for full dimensions). On `Str`, counts Unicode code points (`Length("π") == 1`), not raw UTF-8 bytes (`Bytes("π")` has length `2`).

**Examples:**

```cardinal
[Length([10, 20, 30]), Length("α + β"), Length(Zeros([3, 5]))]
// => [3, 5, 3]
```

*See also:* `Shape`, `Bytes`, `Characters`, `end`

### `Chunk`

```text
Chunk(seq, size)
Chunk(seq, size, step: s)
```

**Partitions or windows a `List` or `Str` into zero-copy chunks of length `size`.**

Without `step:`, partitions `seq` into contiguous chunks of `size` (including a shorter trailing remainder chunk if `Length(seq) % size != 0`, or packing uniform 1D slices as a zero-copy 2D `StridedBuf`). With `step: s`, emits full sliding windows of length `size` advancing by `s`.

**Examples:**

```cardinal
[Chunk(1..5, 2), Chunk("0891129268", 5), Chunk("abcd", 2, step: 1)]
// => [[[1, 2], [3, 4], [5]], ["08911", "29268"], ["ab", "bc", "cd"]]
```

*See also:* `Reshape`, `Split`, `Take`

### `First`

```text
First(seq)
```

**Returns the first element of a `List` or first character (length-1 `Str`) of a `Str` (`seq[1]`).**

Raises `OneBasedIndexOutOfBounds` on an empty `List` (`[]`) or empty `Str` (`""`).

**Examples:**

```cardinal
[First([10, 20, 30]), First("πr^2")]
// => [10, "π"]
```

*See also:* `Last`, `Rest`, `Take`, `..`

### `Last`

```text
Last(seq)
```

**Returns the last element of a `List` or last character (length-1 `Str`) of a `Str` (`seq[end]`).**

Raises `OneBasedIndexOutOfBounds` on `[]` or `""`.

**Examples:**

```cardinal
[Last([10, 20, 30]), Last("cardinal")]
// => [30, "l"]
```

*See also:* `First`, `Rest`, `end`

### `Rest`

```text
Rest(seq)
```

**Returns `seq[2..end]` as an `O(1)` zero-copy view on a non-empty `List` or `Str`.**

Returns `[]` / `""` on length-1 inputs, and raises `OneBasedIndexOutOfBounds` on empty `[]` / `""`.

**Examples:**

```cardinal
[Rest([10, 20, 30]), Rest("abc"), Rest("a")]
// => [[20, 30], "bc", ""]
```

*See also:* `First`, `Drop`, `Take`

### `Take`

```text
Take(seq, n)
```

**Takes the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.**

Satisfies `Join(Take(s, k), Drop(s, k)) == s` for `0 <= k <= Length(s)`. Raises `OneBasedIndexOutOfBounds` if `|n| > Length(seq)`.

**Examples:**

```cardinal
[Take([1, 2, 3, 4], 2), Take("abcdef", -3)]
// => [[1, 2], "def"]
```

*See also:* `Drop`, `First`, `Last`, `..`

### `Drop`

```text
Drop(seq, n)
```

**Drops the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.**

`Drop(digits, -10)` cleanly strips trailing guard digits without copying. Raises `OneBasedIndexOutOfBounds` if `|n| > Length(seq)`.

**Examples:**

```cardinal
[Drop([1, 2, 3, 4], 2), Drop("0891199", -2)]
// => [[3, 4], "08911"]
```

*See also:* `Take`, `Rest`, `..`

### `Reverse`

```text
Reverse(seq)
```

**Reverses top-level elements/rows of a `List` or Unicode scalar values of a `Str`.**

On packed 2D/N-D tensors, reverses axis 1 in `O(1)` via a negative-stride view.

**Examples:**

```cardinal
[Reverse([1, 2, 3]), Reverse("αβγ")]
// => [[3, 2, 1], "γβα"]
```

*See also:* `Transpose`, `Range`

### `Join`

```text
Join(itemsList, separator: ...)
Join(x1, x2, ..., separator: ...)
```

**Concatenates `Str`s, `List`s, or positional `Expr`s sharing the exact same head (with zero automatic coercion).**

Unary `Join(xs, separator: ...)` joins the elements of `xs`; variadic `Join(a, b, ...)` joins two or more arguments directly. Every item (and optional `separator:`) must have the same head/type (`Str -> Str`, `List -> List`, `Expr(h) -> Expr(h)`). Passing numbers (`Join([1, 2])`) or mixed heads raises `TypeError`—convert scalars explicitly with `Map(_, ToString)` first. Joining an empty list requires `separator:` (e.g. `Join([], separator: "")` or `Join([], separator: [])`) to disambiguate the target monoid.

**Examples:**

```cardinal
[0, 8, 9, 1] | Map(_, ToString) | Join
// => "0891"

Join(["a", "b", "c"], separator: ", ")
// => "a, b, c"

sym f, a, b, c
[Join([1, 2], [3, 4]), Join(f(a, b), f(c))]
// => [[1, 2, 3, 4], f(a, b, c)]
```

*See also:* `Split`, `ToString`, `Characters`, `Flatten`

### `PadLeft`

```text
PadLeft(str, width, padding: " ")
PadLeft(list, width, padding: elem)
```

**Left-pads a `Str` or `List` to at least `width` elements/characters (returning `seq` unchanged if `Length(seq) >= width`).**

On `Str`, `padding` defaults to `" "` and must be a single-character `Str`. On `List`, `padding` is required.

**Examples:**

```cardinal
[PadLeft("891", 5, padding: "0"), PadLeft([8, 9, 1], 5, padding: 0)]
// => ["00891", [0, 0, 8, 9, 1]]
```

*See also:* `PadRight`, `ToString`, `Join`

### `PadRight`

```text
PadRight(str, width, padding: " ")
PadRight(list, width, padding: elem)
```

**Right-pads a `Str` or `List` to at least `width` elements/characters.**

On `Str`, `padding` defaults to `" "` and must be a single-character `Str`. On `List`, `padding` is required.

**Examples:**

```cardinal
[PadRight("hi", 5, padding: "."), PadRight([1, 2], 4, padding: 0)]
// => ["hi...", [1, 2, 0, 0]]
```

*See also:* `PadLeft`

### `Split`

```text
Split(str)
Split(str, separator)
Split(str, separator: sep)
Split(list, delimiter)
```

**Splits a `Str` or `List` into a `List` of zero-copy slices.**

On `Str`, `Split(s)` splits on Unicode whitespace runs (dropping leading/trailing whitespace), while `Split(s, sep)` splits on non-empty substring `sep` (inverse of `Join(_, separator: sep)`). On `List`, `Split(xs, delim)` splits at top-level elements logically equal (`==`) to `delim`.

**Examples:**

```cardinal
[Split("  a  b\tc "), Split("x,y,,z", ",")]
// => [["a", "b", "c"], ["x", "y", "", "z"]]

Split([1, 0, 2, 3, 0, 4], 0)
// => [[1], [2, 3], [4]]
```

*See also:* `Join`, `Characters`, `Trim`, `Chunk`

### `ToString`

```text
ToString(x)
```

**Formats any value into a human-readable `Str` (acting as the identity on `Str`, and `InputForm` on other values).**

`ToString("abc")` returns `"abc"` without adding extra quotes, so `ToString` is idempotent (`ToString(ToString(x)) == ToString(x)`). Use `InputForm(x)` when you want strings quoted as valid Cardinal literals.

**Examples:**

```cardinal
sym x
[ToString(42), ToString(3/4), ToString(x - 1), ToString("hi")]
// => ["42", "3/4", "-1 + x", "hi"]
```

*See also:* `InputForm`, `FullForm`, `Join`, `Characters`, `IsString`

### `Characters`

```text
Characters(str)
```

**Splits a `Str` into a `List` of length-1 Unicode scalar `Str`s.**

Satisfies `Characters(s) | Join(_, separator: "") == s` for every string `s`.

**Examples:**

```cardinal
Characters("αβγ")
// => ["α", "β", "γ"]
```

*See also:* `Join`, `Bytes`, `Length`

### `Bytes`

```text
Bytes(str)
```

**Returns the UTF-8 byte sequence (`0..=255`) of `str` as a packed `DenseInt` list.**

Inverse of `FromBytes`.

**Examples:**

```cardinal
[Bytes("AZ"), Bytes("π")]
// => [[65, 90], [207, 128]]
```

*See also:* `FromBytes`, `Characters`, `Length`

### `FromBytes`

```text
FromBytes(byteList)
```

**Constructs a validated UTF-8 `Str` from a 1D integer list of bytes (`0..=255`).**

Raises `DomainError` if any element is outside `0..=255` or if the byte sequence is not valid UTF-8.

**Examples:**

```cardinal
FromBytes([207, 128, 32, 61, 32, 51])
// => "π = 3"
```

*See also:* `Bytes`, `Characters`

### `Trim`

```text
Trim(str)
```

**Removes leading and trailing Unicode whitespace as a zero-copy `Str` slice.**

Shares the parent string's backing `Arc<str>` buffer.

**Examples:**

```cardinal
Trim("  \t hello cardinal \n ")
// => "hello cardinal"
```

*See also:* `Split`, `PadLeft`, `PadRight`

### `InputForm`

```text
InputForm(x)
```

**Formats `x` as a `Str` containing readable, valid Cardinal surface syntax.**

Renders infix operators (`+`, `-`, `*`, `/`, `^`, `..`, `[...]`), quotes and escapes strings (`InputForm("hi") == "\"hi\""`), prints built-in callables by name (`Sin`), and formats declarative `=>` rules cleanly.

**Examples:**

```cardinal
sym x, y
[InputForm(x - 2*y / x^2), InputForm("hi")]
// => ["x - 2*y/x^2", "\"hi\""]
```

*See also:* `FullForm`, `ToString`

### `FullForm`

```text
FullForm(x)
```

**Formats `x` as a `Str` showing its zero-sugar canonical `Head(arg1, ...)` M-expression structure.**

Every symbolic node, list (`List(...)`), exact fraction (`Rational(p, q)`), and arbitrary-precision float (`BigFloat("...", bits: p)`) is rendered explicitly without infix sugar—both revealing the exact canonical DAG seen by pattern matching and round-tripping as valid Cardinal input.

**Examples:**

```cardinal
sym x
[FullForm(1/3 - 2x^2), FullForm([1, 2])]
// => ["Add(Rational(1, 3), Multiply(-2, Power(x, 2)))", "List(1, 2)"]
```

*See also:* `InputForm`, `ToString`, `Head`, `Arguments`

---

## 5. Vectors, Matrices & Tensors

Eager numeric and symbolic array/matrix builders (`Range`, `Tabulate`, `IdentityMatrix`, `SymbolMatrix`) and zero-copy strided restructuring.

### `Range`

```text
Range(start, stop)
Range(start, stop, step: 1)
```

**Generates an eager 1-based inclusive sequence from `start` through `stop` by `step` (or lifts symbolically).**

Supports `Int`, `BigInt`, `Rational`, `Float`, `BigFloat`, and symbolic bounds/steps (producing unboxed `DenseInt` / `DenseFloat` when concrete). Inside `seq[...]`, a direct `Range(a, b, step: k)` lowers to a strided slice without materializing an index vector. With inexact operands, `stop` is included (as exactly `stop`) when reached up to rounding error. Raises `DomainError` when `step == 0`.

**Examples:**

```cardinal
Range(0.0, 0.3, step: 0.1)
// => [0.0, 0.1, 0.2, 0.3]

[Range(1, 10, step: 3), Range(5, 1, step: -2), Range(0, 1, step: 1/4)]
// => [[1, 4, 7, 10], [5, 3, 1], [0, 1/4, 1/2, 3/4, 1]]
```

*See also:* `..`, `LinearSpace`, `LogSpace`, `Tabulate`

### `LinearSpace`

```text
LinearSpace(start, stop, n)
```

**Generates `n` evenly spaced points from `start` to `stop` inclusive.**

Produces exact `Rational`/symbolic grids when `start` and `stop` are exact/symbolic, and unboxed `DenseFloat` / `BigFloat` grids when floating-point.

**Examples:**

```cardinal
[LinearSpace(0, 1, 5), LinearSpace(0.0, 1.0, 3)]
// => [[0, 1/4, 1/2, 3/4, 1], [0.0, 0.5, 1.0]]
```

*See also:* `LogSpace`, `Range`, `Tabulate`

### `LogSpace`

```text
LogSpace(a, b, n)
```

**Generates `n` logarithmically spaced points `[10^x_1, ..., 10^x_n]` for `x` in `LinearSpace(a, b, n)`.**

Stays exact (`1`, `10`, `1/10`) when `LinearSpace(a, b, n)` produces exact integer exponents.

**Examples:**

```cardinal
LogSpace(-1, 2, 4)
// => [1/10, 1, 10, 100]
```

*See also:* `LinearSpace`, `Power`

### `Tabulate`

```text
Tabulate(n, i => expr)
Tabulate([d1, d2, ...], (i1, i2, ...) => expr)
```

**Eagerly builds a 1D `List` or packed N-D tensor by invoking a callable at 1-based coordinates.**

Pre-allocates a flat buffer in a single pass, optimistically packing unboxed `i64` (`DenseInt`/`TensorInt`) or `f64` (`DenseFloat`/`TensorFloat`) and promoting on the fly to `Generic`/`TensorGeneric` when elements are exact rationals, `BigFloat`s, or symbolic.

**Examples:**

```cardinal
Tabulate(4, i => i^2)
// => [1, 4, 9, 16]

Tabulate([2, 3], (i, j) => 1 / (i + j - 1))
// => [[1, 1/2, 1/3], [1/2, 1/3, 1/4]]
```

*See also:* `Fill`, `Zeros`, `Ones`, `IdentityMatrix`, `Outer`

### `Fill`

```text
Fill(n, val)
Fill([d1, d2, ...], val)
```

**Creates a 1D `List` or packed N-D tensor filled with `val`.**

Automatically selects `DenseInt`/`TensorInt`, `DenseFloat`/`TensorFloat`, or `Generic`/`TensorGeneric` based on `val`.

**Examples:**

```cardinal
[Fill(3, "x"), Fill([2, 2], 7)]
// => [["x", "x", "x"], [[7, 7], [7, 7]]]
```

*See also:* `Zeros`, `Ones`, `Tabulate`

### `Zeros`

```text
Zeros(n)
Zeros([d1, d2, ...])
```

**Creates a 1D vector or packed N-D tensor of exact `0` (`Int(0)`).**

Uses exact `0` (so `0 * x -> 0`), backed by unboxed `DenseInt` / `TensorInt`.

**Examples:**

```cardinal
Zeros([2, 3])
// => [[0, 0, 0], [0, 0, 0]]
```

*See also:* `Ones`, `IdentityMatrix`, `Fill`

### `Ones`

```text
Ones(n)
Ones([d1, d2, ...])
```

**Creates a 1D vector or packed N-D tensor of exact `1` (`Int(1)`).**

Backed by unboxed `DenseInt` / `TensorInt`.

**Examples:**

```cardinal
Ones([2, 2])
// => [[1, 1], [1, 1]]
```

*See also:* `Zeros`, `IdentityMatrix`, `Fill`

### `IdentityMatrix`

```text
IdentityMatrix(n)
```

**Constructs the `n x n` exact identity matrix (`1` on diagonal, `0` off-diagonal).**

Backed by `TensorInt`.

**Examples:**

```cardinal
IdentityMatrix(3)
// => [[1, 0, 0], [0, 1, 0], [0, 0, 1]]
```

*See also:* `Diagonal`, `Zeros`, `Ones`

### `Diagonal`

```text
Diagonal(vecOrMat)
Diagonal(vecOrMat, offset: 0)
```

**Constructs a diagonal matrix from a 1D vector, or extracts the `offset`-th diagonal of a 2D matrix.**

`offset > 0` selects super-diagonals; `offset < 0` selects sub-diagonals. When building a matrix from an inexact `Float` vector, off-diagonal entries remain exact `Int(0)` (using `TensorGeneric` so `0` vs `0.0` is strictly preserved).

**Examples:**

```cardinal
let m = Diagonal([10, 20], offset: 1)
[m, Diagonal(m, offset: 1)]
// => [[[0, 10, 0], [0, 0, 20], [0, 0, 0]], [10, 20]]
```

*See also:* `IdentityMatrix`, `Transpose`

### `SymbolVector`

```text
SymbolVector(prefix, n)
SymbolVector(prefix, n, domain: Complex)
```

**Allocates a 1-based vector `[prefix_1, ..., prefix_n]` of fresh symbolic atoms.**

`domain` may be `Complex`, `Real`, `Positive`, or `Integer` (as a `Str` or `Sym`).

**Examples:**

```cardinal
SymbolVector("q", 3, domain: "Real")
// => [q_1, q_2, q_3]
```

*See also:* `SymbolMatrix`, `sym`, `Tabulate`

### `SymbolMatrix`

```text
SymbolMatrix(prefix, [m, n])
SymbolMatrix(prefix, [m, n], domain: Complex)
```

**Allocates an `m x n` packed `TensorGeneric` matrix of fresh symbolic atoms `prefix_i_j`.**

Generates valid, parseable Cardinal identifiers (`a_1_1`..`a_m_n`) and supports `O(1)` strided `Transpose` and submatrix slicing.

**Examples:**

```cardinal
SymbolMatrix("a", [2, 2])
// => [[a_1_1, a_1_2], [a_2_1, a_2_2]]
```

*See also:* `SymbolVector`, `sym`, `Transpose`

### `Shape`

```text
Shape(listOrTensor)
```

**Returns the rectangular dimension list `[d1, d2, ...]` of a `List` or packed `Tensor`.**

For ragged nested lists where row shapes differ, returns the outer length `[Length(xs)]`.

**Examples:**

```cardinal
[Shape(1..5), Shape(Zeros([2, 3, 4])), Shape([[1, 2], [3]])]
// => [[5], [2, 3, 4], [2]]
```

*See also:* `Length`, `Reshape`, `Transpose`

### `Flatten`

```text
Flatten(list)
Flatten(list, depth: d)
```

**Flattens nested `List`s/tensors completely (`depth` omitted) or up to `d` nesting levels.**

Never flattens `Str` characters (`Str` is atomic with respect to nested list flattening; use `Characters(s)` to split strings). Preserves unboxed `DenseInt` / `DenseFloat` when homogeneous.

**Examples:**

```cardinal
let t = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]]
[Flatten(t, depth: 1), Flatten(t)]
// => [[[1, 2], [3, 4], [5, 6], [7, 8]], [1, 2, 3, 4, 5, 6, 7, 8]]
```

*See also:* `FlattenHead`, `Reshape`, `Join`

### `Reshape`

```text
Reshape(listOrTensor, newShape)
```

**Reshapes a `List` or `Tensor` into `newShape` (in `O(1)` zero-copy when already contiguous).**

Total element count `product(newShape)` must equal the input element count (`DomainError` otherwise).

**Examples:**

```cardinal
Reshape(1..6, [2, 3])
// => [[1, 2, 3], [4, 5, 6]]
```

*See also:* `Shape`, `Flatten`, `Transpose`, `Chunk`

### `Transpose`

```text
Transpose(matOrTensor)
```

**Reverses all axes of a rank `>= 2` matrix or tensor in `O(1)` by permuting strides without copying data.**

For custom axis permutations on rank `>= 3` tensors, use `PermuteAxes`.

**Examples:**

```cardinal
Reshape(1..6, [2, 3]) | Transpose
// => [[1, 4], [2, 5], [3, 6]]
```

*See also:* `PermuteAxes`, `Reshape`, `Shape`

### `PermuteAxes`

```text
PermuteAxes(tensor, axes1Based)
```

**Permutes the axes of a packed N-D tensor in `O(1)` according to a 1-based permutation vector.**

`axes1Based` must be a valid permutation of `1..=rank`.

**Examples:**

```cardinal
Zeros([2, 3, 4]) | PermuteAxes(_, [3, 1, 2]) | Shape
// => [4, 2, 3]
```

*See also:* `Transpose`, `Shape`

---

## 6. Higher-Order & Iterative Combinators

Functional sequence/tensor transforms (`Map`, `Filter`, `Fold`, `Scan`, `Zip*`, `Outer`), fixed-count/conditional `Nest*`, and DAG `Collect`.

### `Zip`

```text
Zip(seq1, seq2, ...)
```

**Zips one or more `List` and/or `Str` sequences up to the shortest length.**

Automatically packs uniform numeric tuples into a 2D `TensorInt` / `TensorFloat`.

**Examples:**

```cardinal
[Zip([1, 2, 3], [10, 20]), Zip("ab", [1, 2])]
// => [[[1, 10], [2, 20]], [["a", 1], ["b", 2]]]
```

*See also:* `ZipWith`, `Transpose`

### `ZipWith`

```text
ZipWith(seqA, seqB, (a, b) => expr)
```

**Combines two `List` or `Str` sequences elementwise up to the shorter length in a single pass.**

Avoids allocating intermediate `[a, b]` tuple lists.

**Examples:**

```cardinal
ZipWith([1, 2, 3], [10, 20, 30], Add)
// => [11, 22, 33]
```

*See also:* `Zip`, `Outer`, `Map`

### `Outer`

```text
Outer(listA, listB, (a, b) => expr)
```

**Generalized outer product producing an `m x n` matrix `[f(a_i, b_j)]`.**

Automatically packs homogeneous numeric/symbolic outputs into `TensorInt`, `TensorFloat`, or `TensorGeneric`.

**Examples:**

```cardinal
Outer([1, 2], [10, 20, 30], Multiply)
// => [[10, 20, 30], [20, 40, 60]]
```

*See also:* `Tabulate`, `ZipWith`

### `Map`

```text
Map(seq, f)
```

**Maps unary callable `f` across top-level elements/rows of a `List` or characters of a `Str`, returning a `List`.**

Always returns a `List` (auto-packing unboxed scalars or rectangular rows). To map over leaf scalars of an N-D matrix/tensor while preserving shape, use `MapElements`.

**Examples:**

```cardinal
[Map(1..4, x => x^2), Map("abc", c => Join(c, "!"))]
// => [[1, 4, 9, 16], ["a!", "b!", "c!"]]
```

*See also:* `MapElements`, `Filter`, `Fold`, `Join`

### `MapElements`

```text
MapElements(listOrTensor, f)
```

**Maps `f` across all leaf scalar elements of a nested `List` or N-D `Tensor`, preserving container shape.**

Executes flat contiguous buffer loops on packed tensors.

**Examples:**

```cardinal
IdentityMatrix(2) | MapElements(_, x => x + 10)
// => [[11, 10], [10, 11]]
```

*See also:* `Map`, `Tabulate`

### `Filter`

```text
Filter(seq, pred)
```

**Keeps elements of a `List` (`-> List`) or characters of a `Str` (`-> Str`) where `pred(item)` returns `true`.**

`pred` must return a concrete `Bool`.

**Examples:**

```cardinal
[Filter(1..6, x => Mod(x, 2) == 0), Filter("a-b-c", c => c != "-")]
// => [[2, 4, 6], "abc"]
```

*See also:* `Map`, `Fold`

### `Fold`

```text
Fold(seq, init, (acc, item) => nextAcc)
```

**Left-folds a binary callable across a `List` or `Str` starting from `init`.**

`Fold(1..100, 0, Add)` sums `1..100` eagerly without deep recursion.

**Examples:**

```cardinal
[Fold(1..5, 0, Add), Fold("abc", ">", (a, c) => Join(a, c))]
// => [15, ">abc"]
```

*See also:* `Scan`, `Nest`, `Map`

### `Scan`

```text
Scan(seq, init, (state, item) => nextState)
```

**Prefix scan over a `List` or `Str`, returning `[acc_1, acc_2, ..., acc_n]`.**

Returns `[]` when `seq` is empty.

**Examples:**

```cardinal
Scan(1..5, 0, Add)
// => [1, 3, 6, 10, 15]
```

*See also:* `Fold`, `NestList`

### `Nest`

```text
Nest(f, x, n)
```

**Applies unary callable `f` `n` times starting from `x` (`f(f(...f(x)...))`).**

`Nest(f, x, 0)` returns `x`.

**Examples:**

```cardinal
Nest(x => 2x + 1, 1, 4)
// => 31
```

*See also:* `NestList`, `NestWhile`, `Fold`

### `NestList`

```text
NestList(f, x, n)
```

**Returns the trajectory `[x, f(x), f(f(x)), ..., f^n(x)]` of length `n + 1`.**

Pre-allocates `n + 1` elements.

**Examples:**

```cardinal
NestList(x => 2x, 1, 4)
// => [1, 2, 4, 8, 16]
```

*See also:* `Nest`, `NestWhile`, `Scan`

### `NestWhile`

```text
NestWhile(f, x, cond)
NestWhile(f, x, cond, maxSteps: 1000)
```

**Repeatedly updates `x = f(x)` while `cond(x)` evaluates to `true`, bounded by `maxSteps`.**

Raises `StepLimitExceeded` if `cond(x)` is still `true` after `maxSteps` iterations (preventing runaway infinite loops).

**Examples:**

```cardinal
let s = BigFloat(2, digits: 30)
let r = NestWhile(x => (x + s / x) / 2, BigFloat(1, digits: 30), x => Abs(x^2 - s) > BigFloat("1e-25", digits: 30))
Chop(r^2 - 2, tolerance: BigFloat("1e-24", digits: 30))
// => 0
```

*See also:* `Nest`, `NestList`

### `Collect`

```text
Collect(exprOrList, ruleOrRuleset)
```

**Extracts all transformed matches of `rule` across an expression/list DAG in postorder.**

Memoizes visited `ExprId`s so shared subgraphs are traversed once without exponential blowup, returning unique matches in postorder.

**Examples:**

```cardinal
sym x, y
Collect(Sin(x)^2 + Sin(2y), Sin(u) => u)
// => [x, 2*y]
```

*See also:* `Symbols`, `Rewrite`

---

## 7. AST Inspection, Pattern Guards & Rewriting

Expression heads/arguments, structural `Part` / `SetPart`, symbolic relations (`Equal`..`GreaterEqual`), hoisted `where` predicates, `Substitute`, and bounded `Rewrite*`.

### `Add`

```text
Add(x1, x2, ...)
a + b
```

**Associative/commutative canonical sum head (`+`).**

Flattens nested sums, folds numeric constants (dropping exact `0` while preserving inexact `0.0`), sorts terms canonically, and combines like terms (`2x + 3x -> 5*x`). `Add()` is `0`.

**Examples:**

```cardinal
sym x
Add(3x, 1, -x, 4)
// => 5 + 2*x

sym x
WithHead([1, x, x^2], Add)
// => 1 + x + x^2
```

*See also:* `Subtract`, `Multiply`, `Chop`, `FullForm`

### `Subtract`

```text
Subtract(a, b)
Subtract(x)
a - b
```

**Subtraction / unary negation callable (`a - b`, lowered canonically to `Add(a, Multiply(-1, b))`).**

Handy with `_` partial application in pipelines (`xs | Map(_, Subtract(_, 1))`). Exact cancellation (`x - x`) simplifies to exact `0`.

**Examples:**

```cardinal
sym x
[Subtract(10, 3), Subtract(x + 2, x)]
// => [7, 2]
```

*See also:* `Add`, `Negate`

### `Multiply`

```text
Multiply(x1, x2, ...)
a * b
```

**Associative/commutative canonical product head (`*`).**

Flattens nested products, folds numeric factors, annihilates immediately on exact `0` (`0 * x -> 0`) while preserving symbolic structure on inexact `0.0` (`0.0 * x -> 0.0*x`), drops exact `1`, and merges equal-base exponents (`x * x^2 -> x^3`). `Multiply()` is `1`.

**Examples:**

```cardinal
sym x
[0 * x, 0.0 * x, Multiply(2, x, x^2)]
// => [0, 0.0*x, 2*x^3]
```

*See also:* `Divide`, `Power`, `Add`, `Chop`

### `Divide`

```text
Divide(a, b)
a / b
```

**Exact/numeric division (`a / b`), producing reduced `Rational`s on integers and `Multiply(a, Power(b, -1))` symbolically.**

Exact integer division constructs reduced `Rational`s (`6 / 8 -> 3/4`, `6 / 3 -> 2`). Dividing by exact `0` or inexact `0.0` raises `DivisionByZero`.

**Examples:**

```cardinal
sym x
[6 / 8, Divide(x^3, x)]
// => [3/4, x^2]
```

*See also:* `Rational`, `Multiply`, `Power`, `Mod`, `Remainder`

### `Power`

```text
Power(base, exp)
base ^ exp
```

**Canonical exponentiation head (`base ^ exp`).**

Folds `x^0 -> 1`, `x^1 -> x`, `1^x -> 1`, exact integer/rational powers, and inexact float powers (Model A `min(p1, p2)`). Branch-cut safe: `(x^a)^b` collapses to `x^(a*b)` iff `b` is an exact integer or `x` is known `Positive`. `0^0` raises `DomainError`.

**Examples:**

```cardinal
sym x, p: Positive
[(x^2)^3, (x^2)^(1/2), (p^2)^(1/2)]
// => [x^6, (x^2)^(1/2), p]
```

*See also:* `^`, `Sqrt`, `CubeRoot`, `Exp`

### `Negate`

```text
Negate(x)
-x
```

**Unary negation callable (`-x`, lowered canonically to `Multiply(-1, x)`).**

Negates concrete numbers across all numeric tiers (keeping `-0.0` canonicalized to `0.0`) and multiplies symbolic expressions by `-1`.

**Examples:**

```cardinal
[1, -2, 3] | Map(_, Negate)
// => [-1, 2, -3]
```

*See also:* `Subtract`, `Multiply`

### `Equal`

```text
Equal(lhs, rhs)
```

**Symbolic equality relation constructor.**

Folds to concrete `Bool` when both arguments are concrete numbers (by mathematical value, so `Equal(0, 0.0) -> true` whereas concrete `0 == 0.0` is `false`) or identical canonical values, and compares lists element by element; otherwise interns a canonically ordered `Equal(a, b)` node for `Piecewise` or equation solving.

**Examples:**

```cardinal
sym x
[Equal(2, 4/2), Equal(x, x), Equal(x^2, 1)]
// => [true, true, Equal(1, x^2)]
```

*See also:* `Unequal`, `Less`, `LessEqual`, `Greater`, `GreaterEqual`, `Piecewise`

### `Unequal`

```text
Unequal(lhs, rhs)
```

**Symbolic inequality (`!=`) relation constructor.**

Folds to `Bool` on concrete numbers, `Bool`s, `Str`s, or identical canonical expressions; otherwise constructs `Unequal(a, b)`.

**Examples:**

```cardinal
sym x
[Unequal(1, 2), Unequal(x, x), Unequal(x, 0)]
// => [true, false, Unequal(0, x)]
```

*See also:* `Equal`, `Piecewise`

### `Less`

```text
Less(lhs, rhs)
```

**Symbolic strict less-than (`<`) relation constructor.**

Evaluates to concrete `Bool` when both arguments are finite concrete numbers; otherwise constructs `Less(lhs, rhs)` for `Piecewise` guards and symbolic rewriting.

**Examples:**

```cardinal
sym x
[Less(1/3, 0.5), Less(x, 0)]
// => [true, Less(x, 0)]
```

*See also:* `LessEqual`, `Greater`, `GreaterEqual`, `Equal`, `Piecewise`

### `LessEqual`

```text
LessEqual(lhs, rhs)
```

**Symbolic less-than-or-equal (`<=`) relation constructor.**

Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `LessEqual(lhs, rhs)`.

**Examples:**

```cardinal
sym x
[LessEqual(3, 3), LessEqual(x, 1)]
// => [true, LessEqual(x, 1)]
```

*See also:* `Less`, `Greater`, `GreaterEqual`, `Piecewise`

### `Greater`

```text
Greater(lhs, rhs)
```

**Symbolic strict greater-than (`>`) relation constructor.**

Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Greater(lhs, rhs)`.

**Examples:**

```cardinal
sym x
[Greater(5, 2), Greater(x, 0)]
// => [true, Greater(x, 0)]
```

*See also:* `GreaterEqual`, `Less`, `LessEqual`, `Piecewise`

### `GreaterEqual`

```text
GreaterEqual(lhs, rhs)
```

**Symbolic greater-than-or-equal (`>=`) relation constructor.**

Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `GreaterEqual(lhs, rhs)`.

**Examples:**

```cardinal
sym x
[GreaterEqual(2, 5), GreaterEqual(x, 0)]
// => [false, GreaterEqual(x, 0)]
```

*See also:* `Greater`, `Less`, `LessEqual`, `Piecewise`

### `Head`

```text
Head(exprOrList)
expr.head
```

**Returns the head of an `Expr` or `List` (as a `Builtin` when built-in, including `List` and `Index`, or head name `Str` for user heads).**

Raises `TypeError` on atomic values (`Int`, `Float`, `Str`, `Sym`, `Bool`).

**Examples:**

```cardinal
sym f, x
[Head(x + 1), Head(Sin(x)), Head(f(x)), Head([1, 2])]
// => [Add, Sin, "f", List]
```

*See also:* `Arguments`, `KeywordArguments`, `WithHead`, `FullForm`

### `Arguments`

```text
Arguments(exprOrList)
expr.arguments
```

**Returns the 1-based positional arguments `List` of an `Expr` (or `list` itself for a `List`).**

Raises `TypeError` on atomic values.

**Examples:**

```cardinal
sym x, y
(2x + y).arguments
// => [2*x, y]
```

*See also:* `Head`, `KeywordArguments`, `Part`

### `KeywordArguments`

```text
KeywordArguments(exprOrList)
expr.keywordArguments
```

**Returns the canonically key-sorted `[[keyStr, val], ...]` keyword-argument pairs of an `Expr`.**

Returns `[]` on `List`s or `Expr`s with no keyword arguments.

**Examples:**

```cardinal
sym h, x
[h(x, a: 1, b: 2) == h(x, b: 2, a: 1), h(x, a: 1, b: 2).keywordArguments]
// => [true, [["a", 1], ["b", 2]]]
```

*See also:* `Head`, `Arguments`

### `WithHead`

```text
WithHead(exprOrList, newHead)
```

**Replaces the head of `exprOrList` with `newHead` (`Builtin`, `Sym`, or `Str`) and re-canonicalizes.**

`WithHead([a, b, c], Add)` sums a list symbolically or numerically (`a + b + c`).

**Examples:**

```cardinal
sym x
[WithHead([1, 2, 3], Multiply), WithHead(x + 2, Multiply)]
// => [6, 2*x]
```

*See also:* `Head`, `Arguments`, `Join`, `List`

### `Symbols`

```text
Symbols(val)
```

**Returns the sorted list of distinct leaf `Sym` atoms appearing in `val`.**

Collects variable/indeterminate `Sym` leaves (excluding applied function heads `f(...)`, whereas `Contains` / `FreeOf` check both leaves and applied heads). Uses 64-bit `sym_bloom` filters and DAG memoization.

**Examples:**

```cardinal
sym x, y, z
Symbols([y + x^2, Sin(x)])
// => [x, y]
```

*See also:* `Contains`, `FreeOf`, `IsSymbol`

### `Part`

```text
Part(val, index)
Part(val, [i1, i2, ...])
```

**Extracts a 1-based element or nested sub-part across `List`, `Tensor`, `Str`, and `Expr`.**

Handy in pipelines (`xs | Part(_, 1)`) where postfix `_[1]` is disallowed.

**Examples:**

```cardinal
sym x, y
[Part([10, 20], 2), Part("abc", 3), Part(Sin(x + y), [1, 2])]
// => [20, "c", y]
```

*See also:* `SetPart`, `UpdatePart`, `First`

### `SetPart`

```text
SetPart(target, indexOrPath, newVal)
```

**Functionally returns `target` with the 1-based `indexOrPath` replaced by `newVal`.**

Uses compacting copy-on-write on `List`/`Tensor` buffers (transparently demoting tensors to ragged lists on shape-changing updates), requires a length-1 `Str` when updating a character inside `Str`, and re-canonicalizes updated `Expr` nodes.

**Examples:**

```cardinal
sym x
[SetPart([1, 2, 3], 2, 99), SetPart("cat", 1, "b"), SetPart(x + 1, 1, 10)]
// => [[1, 99, 3], "bat", 10 + x]
```

*See also:* `UpdatePart`, `Part`

### `UpdatePart`

```text
UpdatePart(target, indexOrPath, f)
```

**Functionally replaces `Part(target, path)` with `f(Part(target, path))`.**

Equivalent to `SetPart(target, path, f(Part(target, path)))`.

**Examples:**

```cardinal
UpdatePart([[1, 2], [3, 4]], [2, 1], x => 10x)
// => [[1, 2], [30, 4]]
```

*See also:* `SetPart`, `Part`

### `FlattenHead`

```text
FlattenHead(expr, head)
```

**Flattens nested applications of `head` across an expression DAG with `ExprId` memoization.**

Useful for custom associative user heads `f(f(a, b), c) -> f(a, b, c)`.

**Examples:**

```cardinal
sym f, a, b, c
FlattenHead(f(a, f(b, c)), f)
// => f(a, b, c)
```

*See also:* `Flatten`, `Join`, `WithHead`

### `Substitute`

```text
Substitute(expr, ^x => v1, ^y => v2, ...)
Substitute(expr, [^x => v1, ^y => v2])
```

**Simultaneous outermost-first substitution of pinned symbols or concrete subexpressions.**

Validates that every rule LHS is a concrete/pinned target (`^x`, literals, or compound patterns with zero unpinned wildcards), raising `UnpinnedSubstTarget` on bare `x => v` so forgotten `^` pins never wipe out `expr`. Matches original subtrees outermost-first without descending into replacements or re-matching rebuilt parents, runs as a single pass with no size or depth budget, and skips `Piecewise` branches whose guard becomes `false`.

**Examples:**

```cardinal
sym x, y
Substitute(x^2 + 2y, ^x => y, ^y => x)
// => 2*x + y^2
```

*See also:* `^`, `Rewrite`, `RewriteBottomUp`

### `Rewrite`

```text
Rewrite(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)
```

**Bounded fixpoint term rewriting (alias for `RewriteFixpoint`).**

Applies `rules` (`Rule` or `List<Rule>`) bottom-up until fixpoint, halting immediately with a minimal loop diagnostic (`CycleDetected`) on cycles or budget error (`StepBudgetExceeded`, `NodeBudgetExceeded`, `DepthBudgetExceeded`) on blowup. Include `+ ..rest` / `* ..rest` when matching a subset of summands/factors inside larger `Add`/`Multiply` expressions.

**Examples:**

```cardinal
sym x
let pyth = Sin(a)^2 + Cos(a)^2 + ..rest => 1 + rest
Rewrite(5 + Sin(2x)^2 + Cos(2x)^2, pyth)
// => 6
```

*See also:* `RewriteFixpoint`, `RewriteOnce`, `RewriteBottomUp`, `RewriteTopDown`, `Substitute`

### `RewriteOnce`

```text
RewriteOnce(expr, rules)
```

**Attempts at most one root-level rule replacement on `expr`, returning `expr` unchanged on miss.**

Unlike a direct call `rules(expr)` (which raises `MatchError` if no clause matches), `RewriteOnce` returns `expr` untouched when unmatched. For full tree passes, use `RewriteBottomUp`, `RewriteTopDown`, or `Rewrite`.

**Examples:**

```cardinal
sym f, x
[RewriteOnce(f(f(x)), f(u) => u), RewriteOnce(x + 1, f(u) => u)]
// => [f(x), 1 + x]
```

*See also:* `Rewrite`, `RewriteTopDown`, `RewriteBottomUp`

### `RewriteBottomUp`

```text
RewriteBottomUp(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)
```

**Single-pass postorder (children-before-parent) DAG rewrite with shared-subgraph memoization.**

Visits each unique DAG node once, rewriting children first and then attempting `rules` once at the rebuilt parent.

**Examples:**

```cardinal
sym h, x
RewriteBottomUp(h(h(x)), h(u) => [u])
// => [[x]]
```

*See also:* `RewriteTopDown`, `RewriteFixpoint`, `Substitute`

### `RewriteTopDown`

```text
RewriteTopDown(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)
```

**Single-pass preorder (outermost-first) DAG rewrite with shared-subgraph memoization.**

Attempts `rules` at each node before descending into its children; once a node matches, its replacement is left untouched within the pass (use `Rewrite` / `RewriteFixpoint` for repeated application).

**Examples:**

```cardinal
sym g, x
[RewriteTopDown(g(g(x)) + 1, g(u) => [u]), RewriteTopDown(x + 1, ^x => Sin(x))]
// => [1 + [g(x)], 1 + Sin(x)]
```

*See also:* `RewriteBottomUp`, `RewriteFixpoint`, `RewriteOnce`

### `RewriteFixpoint`

```text
RewriteFixpoint(expr, rules, maxSteps: 10000, maxNodes: 100000, maxDepth: 512)
```

**Iterates bottom-up DAG rewriting until `expr` reaches a normal form or hits an explicit safety bound.**

Identical to `Rewrite(expr, rules, ...)`.

**Examples:**

```cardinal
sym f, x
RewriteFixpoint(f(f(f(x))), f(u) => u)
// => x
```

*See also:* `Rewrite`, `RewriteBottomUp`, `RewriteTopDown`, `RewriteOnce`

### `Piecewise`

```text
Piecewise([guard1 => val1, guard2 => val2, ...])
Piecewise([[guard1, val1], [guard2, val2], ...])
```

**Symbolic/concrete guarded conditional expression.**

Drops `false` branches, returns `val` immediately when the first remaining branch guard is `true`, truncates unreachable branches after `true`, and lifts unresolved symbolic guards (`GreaterEqual(x, 0)`) into a canonical `Piecewise` node that re-evaluates automatically under `Substitute`.

**Examples:**

```cardinal
sym x
let p = Piecewise([GreaterEqual(x, 0) => x, true => -x])
[p, Substitute(p, ^x => -7)]
// => [Piecewise([GreaterEqual(x, 0) => x, true => -x]), 7]
```

*See also:* `if`, `Equal`, `Less`, `GreaterEqual`, `Substitute`

### `IsNumber`

```text
IsNumber(x)
```

**Returns `true` iff `x` is a concrete number (`Int`, `BigInt`, `Rational`, `Float`, or `BigFloat`).**

Note that symbolic constants like `Pi` and `Sqrt(2)` are `Expr` nodes (`IsNumber(Pi) == false`). Auto-hoisted when used in `where` guards.

**Examples:**

```cardinal
[IsNumber(42), IsNumber(1/3), IsNumber(1.5), IsNumber(Pi)]
// => [true, true, true, false]
```

*See also:* `IsInteger`, `IsRational`, `IsFloat`, `IsReal`

### `IsInteger`

```text
IsInteger(x)
```

**Returns `true` iff `x` is a concrete exact integer (`Int` or `BigInt`).**

Because reduced rationals with denominator `1` demote canonically (`6 / 3 -> 2`), `IsInteger(6 / 3)` is `true` while `IsInteger(2.0)` and `IsInteger(1/2)` are `false`. Auto-hoisted onto pattern slot bindings in `where` guards.

**Examples:**

```cardinal
[IsInteger(5), IsInteger(10^30), IsInteger(6 / 3), IsInteger(5.0), IsInteger(1/2)]
// => [true, true, true, false, false]
```

*See also:* `IsRational`, `IsNumber`, `Floor`

### `IsRational`

```text
IsRational(x)
```

**Returns `true` iff `x` is an exact rational number (`Int`, `BigInt`, or `Rational`).**

Auto-hoisted in `where` guards.

**Examples:**

```cardinal
[IsRational(7), IsRational(3/4), IsRational(0.75)]
// => [true, true, false]
```

*See also:* `Rational`, `IsInteger`, `IsFloat`, `IsNumber`

### `IsFloat`

```text
IsFloat(x)
```

**Returns `true` iff `x` is an inexact floating-point number (`Float` or `BigFloat`).**

Auto-hoisted in `where` guards.

**Examples:**

```cardinal
[IsFloat(0.0), IsFloat(BigFloat(1)), IsFloat(0)]
// => [true, true, false]
```

*See also:* `PrecisionBits`, `BigFloat`, `IsNumber`

### `IsSymbol`

```text
IsSymbol(x)
```

**Returns `true` iff `x` is a symbolic atom (`Sym`).**

Auto-hoisted in `where` guards (e.g. `Diff` rules verifying the differentiation variable is a symbol).

**Examples:**

```cardinal
sym x
[IsSymbol(x), IsSymbol(x + 1), IsSymbol(Pi)]
// => [true, false, false]
```

*See also:* `sym`, `Symbols`, `FreeOf`

### `IsPositive`

```text
IsPositive(x)
```

**Returns `true` if `x` is statically known to be strictly positive (`> 0`).**

Recognizes positive numbers, `sym p: Positive`, `Pi`, `Exp(r)` / `Cosh(r)` for known-real `r`, positive sums/products, and positive-base real powers. Auto-hoisted in `where` guards.

**Examples:**

```cardinal
sym p: Positive, x: Real
[IsPositive(p + 1), IsPositive(Exp(x)), IsPositive(x)]
// => [true, true, false]
```

*See also:* `IsReal`, `sym`, `Abs`

### `IsReal`

```text
IsReal(x)
```

**Returns `true` if `x` is statically known to be real-valued.**

Recognizes finite numbers, `Real` / `Positive` / `Integer` symbols, `Pi`, real-preserving elementary/rounding heads, and closed sums/products/integer powers. Auto-hoisted in `where` guards.

**Examples:**

```cardinal
sym r: Real, z
[IsReal(Sin(r) + Pi), IsReal(z)]
// => [true, false]
```

*See also:* `IsPositive`, `sym`

### `Contains`

```text
Contains(val, symAtom)
```

**Returns `true` iff `symAtom` occurs inside `val` as a leaf or applied head (`O(1)` bloom-filtered fast path).**

Second argument must evaluate to a `Sym`. Dual of `FreeOf`.

**Examples:**

```cardinal
sym x, y
[Contains(Sin(x^2 + 1), x), Contains(Sin(x^2 + 1), y)]
// => [true, false]
```

*See also:* `FreeOf`, `Symbols`

### `FreeOf`

```text
FreeOf(val, symAtom)
```

**Returns `true` iff `symAtom` does not occur anywhere inside `val` (`!Contains(val, symAtom)`).**

Uses 64-bit `sym_bloom` filters for 1-cycle absence checks; essential in symbolic differentiation/integration guards (`(c, v) => 0 where FreeOf(c, v)`).

**Examples:**

```cardinal
sym x, t
[FreeOf(2x + 1, t), FreeOf(2x + t, t)]
// => [true, false]
```

*See also:* `Contains`, `Symbols`

### `IsString`

```text
IsString(x)
```

**Returns `true` iff `x` is a `Str`.**

Auto-hoisted onto pattern slot bindings in `where` guards.

**Examples:**

```cardinal
[IsString("hi"), IsString(["hi"]), IsString(42)]
// => [true, false, false]
```

*See also:* `ToString`, `IsList`

### `IsList`

```text
IsList(x)
```

**Returns `true` iff `x` is a `List` (1D vector, ruleset, nested list, or packed N-D tensor).**

Auto-hoisted onto pattern slot bindings in `where` guards.

**Examples:**

```cardinal
[IsList([1, 2]), IsList(IdentityMatrix(2)), IsList("ab")]
// => [true, true, false]
```

*See also:* `List`, `IsString`, `Length`, `Shape`

### `List`

```text
List(x1, x2, ...)
[x1, x2, ...]
```

**Variadic constructor and canonical head of all 1D lists, rulesets, and N-D packed tensors.**

`List(a, b, c)` evaluates to `[a, b, c]`, `Head([1, 2, 3])` returns `List`, and `WithHead(f(a, b), List)` converts an expression's arguments into `[a, b]`.

**Examples:**

```cardinal
sym f, a, b
[List(1, 2, 3), Head([1, 2]), WithHead(f(a, b), List)]
// => [[1, 2, 3], List, [a, b]]
```

*See also:* `Head`, `WithHead`, `IsList`, `FullForm`

### `Index`

```text
Index(target, idx1, ...)
target[idx1, ...]
```

**Canonical constructor and expression head for 1-based indexing and slicing (`target[idx1, ...]`).**

Evaluates concretely (supporting `end` and `Range` zero-copy views) when `target` (`List` or `Str`) and all indices/slice bounds are concrete; lifts to `Index(...)` when symbolic, enabling pattern matching on subscripted expressions (`a[i] => ...` or `Index(a, i) => ...`).

**Examples:**

```cardinal
sym v, i
let e = v[i + 1]
[e.head, e.arguments, Index([10, 20, 30], 2..end)]
// => [Index, [v, 1 + i], [20, 30]]
```

*See also:* `Part`, `SetPart`, `end`, `..`, `FullForm`

