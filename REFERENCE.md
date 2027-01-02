# Cardinal Language & Function Reference

> Generated from [`src/docs.rs`](src/docs.rs) and verified against `cardinal-core` doctests in `cargo test`.
> For a newcomer tour and mental-model guide, see [`GUIDE.md`](GUIDE.md). For runtime internals and EBNF grammar, see [`SPEC.md`](SPEC.md). In the terminal, run `cardinal --doc [topic]`.

## Contents

1. [Syntax, Bindings & Operators](#1-syntax-bindings--operators) — `let`, `sym`, `fn`, `=>`, `^`, `..`, `end`, `|`, `_`, `if`, `operators`
2. [Numeric Tower, Precision & Base Digits](#2-numeric-tower-precision--base-digits) — `pi`, `chop`, `eval_f64`, `bf`, `eval_bf`, `prec_bits`, `real_digits`, `from_digits`
3. [Elementary, Rounding & Modular Math](#3-elementary-rounding--modular-math) — `sin`, `cos`, `exp`, `ln`, `abs`, `sqrt`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`, `cbrt`, `agm`, `floor`, `ceil`, `trunc`, `round`, `mod`, `rem`
4. [Unified Sequences (`List` & `Str`) & Text](#4-unified-sequences-list--str--text) — `len`, `chunk`, `first`, `last`, `rest`, `take`, `drop`, `reverse`, `join`, `pad_left`, `pad_right`, `split`, `to_str`, `chars`, `bytes`, `from_bytes`, `trim`
5. [Vectors, Matrices & Tensors](#5-vectors-matrices--tensors) — `range`, `linspace`, `logspace`, `tabulate`, `fill`, `zeros`, `ones`, `eye`, `diag`, `sym_vec`, `sym_mat`, `shape`, `flatten`, `reshape`, `transpose`, `permute_axes`
6. [Higher-Order & Iterative Combinators](#6-higher-order--iterative-combinators) — `zip`, `zip_with`, `outer`, `map`, `map_elements`, `filter`, `fold`, `scan`, `nest`, `nest_list`, `nest_while`, `collect`
7. [AST Inspection, Pattern Guards & Rewriting](#7-ast-inspection-pattern-guards--rewriting) — `Index`, `List`, `Range`, `Add`, `Sub`, `Mul`, `Div`, `Pow`, `Neg`, `Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge`, `head`, `args`, `kwargs`, `with_head`, `symbols`, `part`, `set_part`, `update_part`, `flatten_head`, `subst`, `rewrite`, `rewrite_once`, `rewrite_bottom_up`, `rewrite_top_down`, `rewrite_fixpoint`, `piecewise`, `is_number`, `is_int_lit`, `is_exact_int`, `is_rational`, `is_float`, `is_sym`, `is_positive`, `is_real`, `contains`, `free_of`, `is_str`, `is_list`

---

## 1. Syntax, Bindings & Operators

Lexical bindings (`let`, `sym`, `fn`), unified `=>` rules, `^` pins, `|` pipes, `_` placeholders, and `..` / `end`.

### `let`

```text
let name = expr
{ stmt1; stmt2; result_expr }
```

**Binds an eagerly evaluated immutable value in the current lexical scope.**

`let` is strictly non-recursive (`name` is not in scope while evaluating `expr`). `{ ... }` introduces a nested lexical statement/expression block whose value is its trailing expression; `{ ... }` never denotes a set or dictionary.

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

Undeclared identifiers are compile-time errors so typos never silently invent new symbols. Supported domains are `Complex` (default), `Real`, `Positive` (enables `(z^a)^b -> z^(a*b)`), and `Integer` (folds `floor(k) -> k` and `mod(k, 1) -> 0`).

**Examples:**

```cardinal
sym x, p: Positive, k: Integer
[(x^2)^(1/2), (p^2)^(1/2), floor(k)]
// => [(x^2)^(1/2), p, k]
```

*See also:* `let`, `is_sym`, `is_positive`, `is_real`, `symbols`

### `fn`

```text
fn name(p1, p2, opt: default) => body (where guard)?
fn name = [clause1, clause2, ...]
pub fn name(...) => ...
```

**Declares a recursive lexical function or multi-clause pattern-matching ruleset.**

`fn` brings `name` into scope inside its own body so single-clause functions and multi-clause `[ ... ]` rulesets can call themselves recursively. Prefixing with `pub fn` exports the binding in `ModuleEvalOutput::pub_exports`.

**Examples:**

```cardinal
fn fact = [
  0 => 1,
  n => n * fact(n - 1) where is_exact_int(n) && n > 0,
]
fact(6)
// => 720
```

*See also:* `=>`, `let`, `rewrite`

### `=>`

```text
pattern => body
pattern => body where guard
(p1, p2, key: default) => body (where guard)?
[pat1 => rhs1, pat2 => rhs2]
```

**Unified right-associative constructor for functions, lambdas, pattern matchers, and rewrite rules.**

A single `=>` produces a `Rule`; a `List` of `Rule`s (`[...]`) is simultaneously a 1-based indexable `List` and a discrimination-tree-indexed multi-clause callable. Direct calls `f(x)` raise `MatchError` if no clause matches; tree passes `rewrite*(expr, f)` leave unmatched nodes untouched. Top-level `&&` conjuncts in `where` are automatically hoisted onto pattern slot bindings.

**Examples:**

```cardinal
let sq = x => x^2
sq(7)
// => 49

let scale = (x, factor: 2) => factor * x
[scale(5), scale(5, factor: 10)]
// => [10, 50]

sym x
let r = sin(2a) => 2 * sin(a) * cos(a) where is_sym(a)
rewrite(1 + sin(2x), r)
// => 1 + 2*sin(x)*cos(x)
```

*See also:* `fn`, `^`, `_`, `subst`, `rewrite`

### `^`

```text
^ident => replacement   (* pattern pin on LHS of `=>` *)
base ^ exp              (* right-associative power in expressions/patterns *)
```

**Pins an outer lexical binding inside a pattern (`^x`), or raises `base` to `exp` (`a^b`).**

On the LHS of `=>`, bare identifiers allocate fresh wildcard slots (`Pat::Var`), while `^ident` resolves `ident` from the enclosing scope and matches only values equal to it (`Pat::Pin`). `subst(expr, ^x => val)` requires pinned/concrete LHS targets so unpinned wildcards cannot accidentally wipe out an entire expression. In expression position, `^` is right-associative exponentiation (`2^3^2 == 2^(3^2) == 512`, `-2^2 == -(2^2) == -4`).

**Examples:**

```cardinal
sym x, y
subst(x^2 + y, ^x => 3)
// => 9 + y

[2^3^2, -2^2]
// => [512, -4]
```

*See also:* `=>`, `subst`, `Pow`

### `..`

```text
start .. stop           (* 1-based inclusive unit-step range *)
seq[start .. stop]      (* O(1) zero-copy List / Str / Tensor slice *)
..name  |  ..           (* multiset / list rest pattern on LHS of `=>` *)
```

**1-based inclusive range/slice operator in expressions, and rest binder in `Add`/`Mul`/`List` patterns.**

Binds looser than `+` and `-` (`i + 1 .. n - 1` parses as `(i + 1)..(n - 1)`). When `start > stop`, both `start..stop` and `seq[start..stop]` return empty (`[]` or `""`); when `start <= stop`, slice bounds outside `1..=len` raise `OneBasedIndexOutOfBounds`. Non-unit steps use `range(start, stop, step: s)`. In pattern position, at most one `..rest` binder may appear inside an `Add`, `Mul`, or `List` pattern.

**Examples:**

```cardinal
1..5
// => [1, 2, 3, 4, 5]

"cardinal"[2..5]
// => "ardi"

let head_tail = [h, ..t] => [h, t]
head_tail([10, 20, 30, 40])
// => [10, [20, 30, 40]]
```

*See also:* `end`, `range`, `take`, `drop`, `rest`

### `end`

```text
seq[end]
seq[2..end-1]
mat[1..end, end]
```

**Contextual axis-length keyword valid inside `target[...]` indexing and slicing.**

Resolves to `len(target)` for 1D `List` and `Str` targets, `shape(M)[axis]` per axis on packed tensors, per-element lengths when slicing ragged nested lists/strings, and symbolic `end` when `target` is symbolic. Using `end` outside `[...]` is a compile-time error.

**Examples:**

```cardinal
let s = "abcdef"
[s[end], s[2..end-1]]
// => ["f", "bcde"]

let words = ["alpha", "beta"]
words[1..2, 2..end-1]
// => ["lph", "et"]
```

*See also:* `..`, `len`, `shape`, `last`

### `|`

```text
lhs | unary_callable
val | f(_, arg2) | g
```

**Strict left-associative unary pipeline operator (`lhs | rhs` lowers to `rhs(lhs)`).**

Unlike Elixir `|>` or R pipes, `|` never implicitly stuffs `lhs` into an arbitrary call argument list; `rhs` must evaluate to a unary callable (`Rule`, `List<Rule>`, unary `Builtin`, or 1-hole `_`-desugared closure). Binds looser than `||` and tighter than `=>`.

**Examples:**

```cardinal
0 | cos | sin
// => sin(1)

[1, 2, 3, 4] | drop(_, 1) | reverse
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
let sub_from_10 = Sub(10, _)
sub_from_10(3)
// => 7

"00123" | drop(_, 2)
// => "123"
```

*See also:* `|`, `=>`

### `if`

```text
if cond { then_block } else { else_block }
if cond { then_block }
```

**Concrete boolean conditional expression.**

`cond` must evaluate to a concrete `Bool` (`true` or `false`). Passing a symbolic relation such as `Lt(x, 0)` raises `SymbolicConditionInConcreteBranch`; use `piecewise([...])` for symbolic guarded expressions. An `if` without `else` evaluates to `false` when `cond` is `false`.

**Examples:**

```cardinal
let x = -5
if x < 0 { -x } else { x }
// => 5
```

*See also:* `piecewise`, `Eq`, `Lt`

### `operators`

```text
Postfix (`f(x)`, `x[i]`, `e.head`) > `^` > Juxtaposition (`2x`) > Unary (`-`, `!`) > `*`, `/` > `+`, `-` > `..` > `== != < <= > >=` > `&&` > `||` > `|` > `=>`
```

**Operator precedence hierarchy, safe numeric juxtaposition (`2x`), and concrete vs. symbolic comparisons.**

An integer or float literal immediately adjacent (no whitespace) to an identifier or `(` inserts multiplication (`2x^2 == 2 * (x^2)`, `2(x + 1)`), while space-separated identifiers (`x y`) are never implicit multiplication. Concrete `==` / `!=` test canonical logical equality (`0 != 0.0`, while packed tensors equal logically identical nested lists); `<`, `<=`, `>`, `>=` require concrete real numbers (use `Eq`..`Ge` for symbolic relations).

**Examples:**

```cardinal
sym x
[2x^2 + 3x, 0 == 0.0, [1, 2] == 1..2]
// => [3*x + 2*x^2, false, true]
```

*See also:* `Eq`, `piecewise`, `chop`

---

## 2. Numeric Tower, Precision & Base Digits

Exact integers/rationals, symbolic `pi`, `BigFloat` precision (`bf`, `eval_bf`), `chop`, and `real_digits` / `from_digits`.

### `pi`

```text
pi
```

**Exact symbolic mathematical constant pi (3.141592653589793...).**

Remains exact Tier 3 symbolic (`Positive` and `Real`) in algebraic expressions (`2 * pi`, `pi^2 / 6`) until combined with an inexact float or evaluated via `eval_f64(pi)` / `eval_bf(pi, digits: d)`.

**Examples:**

```cardinal
2 * pi + pi
// => 3*pi

eval_bf(pi, digits: 20)
// => 3.1415926535897932385
```

*See also:* `exp`, `eval_bf`, `eval_f64`, `sin`, `cos`

### `chop`

```text
chop(expr)
chop(expr, tol)
chop(expr, tol: 1e-12)
```

**Replaces inexact `Float` and `BigFloat` values satisfying `|v| < tol` with exact `0`.**

Because inexact `0.0` never annihilates symbols (`0.0 * x -> 0.0*x`), `chop` cleanly restores exact symbolic cancellation across expressions, lists, and packed tensors (`0.0 * x | chop -> 0`). Accepts `Float`, `BigFloat`, `Rational`, or `Int` tolerances `>= 0`.

**Examples:**

```cardinal
sym x
(1e-15 * x + 2.0) | chop
// => 2.0

eval_bf(sin(pi), digits: 30) | chop(_, tol: bf("1e-25", digits: 30))
// => 0
```

*See also:* `eval_f64`, `eval_bf`, `Mul`

### `eval_f64`

```text
eval_f64(expr)
```

**Coerces exact numbers, `pi`, and elementary expressions across DAGs, lists, and tensors to hardware `Float` (`f64`, 53 bits).**

Unresolved symbolic subexpressions remain symbolic with numeric constants converted to `f64`.

**Examples:**

```cardinal
eval_f64([1/2, pi])
// => [0.5, 3.141592653589793]
```

*See also:* `eval_bf`, `bf`, `chop`

### `bf`

```text
bf(val)
bf(val, bits)
bf(val, bits: 256)
bf(val, digits: d)
```

**Constructs an arbitrary-precision `BigFloat` from a concrete number or decimal string.**

`bits` and `digits` (`p = ceil(d * log2(10))`) are mutually exclusive, defaulting to `bits: 256`. Passing a decimal `Str` such as `bf("0.1", digits: 50)` parses directly to `p` bits without `f64` truncation. For symbolic expressions (`pi`, `sqrt(2)`), use `eval_bf`.

**Examples:**

```cardinal
let x = bf("0.1", digits: 30)
[x, prec_bits(x)]
// => [0.1, 100]
```

*See also:* `eval_bf`, `eval_f64`, `prec_bits`, `real_digits`

### `eval_bf`

```text
eval_bf(expr)
eval_bf(expr, bits)
eval_bf(expr, bits: 256)
eval_bf(expr, digits: d)
```

**Evaluates symbolic constants (`pi`) and exact subtrees in `BigFloat` arithmetic.**

Walks `expr` (including lists and tensors) at `p + 32` internal guard bits before rounding the final result to `p` bits (`bits: 256` default, or `digits: d`), while respecting Model A `min(p0, p)` on already-inexact float leaves.

**Examples:**

```cardinal
eval_bf(sqrt(2) + sin(pi / 4), digits: 25)
// => 2.121320343559642573202533
```

*See also:* `bf`, `eval_f64`, `prec_bits`, `chop`, `real_digits`

### `prec_bits`

```text
prec_bits(x)
```

**Returns the mantissa bit precision of a floating-point value (`53` for `Float`, `p` for `BigFloat(p)`).**

Raises `TypeError` on exact numbers or non-float values.

**Examples:**

```cardinal
[prec_bits(1.0), prec_bits(bf(1, bits: 128)), prec_bits(1.0 + bf(1, bits: 200))]
// => [53, 128, 53]
```

*See also:* `bf`, `eval_bf`, `is_float`

### `real_digits`

```text
real_digits(x)
real_digits(x, len, base: 10, at: exp - 1)
```

**Extracts base-`base` digits of `|x|` into `[digits_list, exp]` where `digits_list` is always a flat integer list.**

Represents `|x| ~ sum(d_i * base^(exp - i))`. Omitting `at:` starts at the leading nonzero digit (`exp - 1`); passing `at: -1` starts immediately after the radix point (`base^-1`), preserving leading fractional zeros. Non-terminating `Rational`s require an explicit `len` (never returning nested repeating cycles). On `Float` / `BigFloat(p)`, rounds `|x|` once to its `D = floor(p * log_b(2))` significant base-`b` digits and raises `DomainError` if `len` asks for places beyond available precision.

**Examples:**

```cardinal
real_digits(12345)
// => [[1, 2, 3, 4, 5], 5]

real_digits(3 / 1000, 5, at: -1)
// => [[0, 0, 3, 0, 0], 0]

eval_bf(pi, digits: 20) | real_digits(_, 10, at: -1) | first
// => [1, 4, 1, 5, 9, 2, 6, 5, 3, 5]
```

*See also:* `from_digits`, `eval_bf`, `mod`, `to_str`, `join`

### `from_digits`

```text
from_digits(digits, base: 10)
from_digits([digits, exp], base: 10)
```

**Reconstructs an exact `Int`, `BigInt`, or `Rational` from a flat digit list or `[digits, exp]` pair.**

`from_digits([d_1, ..., d_k], base: b)` computes the exact integer `sum(d_i * b^(k - i))`; `from_digits([digits, exp], base: b)` scales by `b^(exp - k)` to produce an exact integer or reduced `Rational`. Digits outside `0..base-1` raise `DomainError`.

**Examples:**

```cardinal
[from_digits([2, 0, 2, 6]), from_digits([[1, 2, 5], 1]), from_digits([1, 1, 1, 1], base: 2)]
// => [2026, 5/4, 15]
```

*See also:* `real_digits`, `join`

---

## 3. Elementary, Rounding & Modular Math

Symbolic-lifting elementary functions (`sin`..`atanh`, `exp`, `ln`, `sqrt`, `cbrt`, `agm`), integer rounding, and `mod` / `rem`.

### `sin`

```text
sin(x)
```

**Sine function (radians).**

Folds `sin(0) -> 0`, evaluates concretely on `Float` (`f64`) and `BigFloat(p)` at precision `p`, and stays exact (`sin(1)`, `sin(pi/7)`) on non-zero exact/symbolic inputs until `eval_f64` or `eval_bf`.

**Examples:**

```cardinal
sym x
[sin(0), sin(x), eval_bf(sin(pi / 6), digits: 20)]
// => [0, sin(x), 0.5]
```

*See also:* `cos`, `tan`, `asin`, `sinh`, `pi`

### `cos`

```text
cos(x)
```

**Cosine function (radians).**

Folds `cos(0) -> 1`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `cos(x)`.

**Examples:**

```cardinal
[cos(0), eval_bf(cos(pi / 3), digits: 20)]
// => [1, 0.5]
```

*See also:* `sin`, `tan`, `acos`, `cosh`

### `exp`

```text
exp(x)
```

**Natural exponential `e^x` (Euler's constant `e` is `exp(1)`).**

Folds `exp(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and keeps `exp(1)` exact Tier 3 symbolic until numeric evaluation.

**Examples:**

```cardinal
[exp(0), is_positive(exp(1)), eval_bf(exp(1), digits: 20)]
// => [1, true, 2.7182818284590452353]
```

*See also:* `ln`, `Pow`, `pi`

### `ln`

```text
ln(x)
```

**Natural logarithm `ln(x)`.**

Folds `ln(1) -> 0`, raises `DomainError` on `0` or negative floats (`x <= 0`), evaluates on positive `Float` / `BigFloat`, and lifts positive exact/symbolic inputs.

**Examples:**

```cardinal
[ln(1), eval_bf(ln(exp(3)), digits: 20)]
// => [0, 3.0]
```

*See also:* `exp`, `logspace`

### `abs`

```text
abs(x)
```

**Absolute value `|x|`.**

Evaluates concretely across all numeric tiers (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`), folds `abs(p) -> p` when `p` is known `Positive`, and lifts general symbolic expressions to `abs(x)`.

**Examples:**

```cardinal
sym x, p: Positive
[abs(-7/3), abs(p), abs(x)]
// => [7/3, p, abs(x)]
```

*See also:* `is_positive`, `chop`

### `sqrt`

```text
sqrt(x)
```

**Principal square root (`x^(1/2)`).**

Lowers to canonical `Pow(x, 1/2)`: simplifies exact rational/integer perfect squares (`sqrt(9/16) -> 3/4`, also as `(9/16)^(1/2)`), evaluates positive floats, raises `DomainError` on negative concrete floats, and matches in patterns (`sqrt(u) => ...`).

**Examples:**

```cardinal
[sqrt(9/16), sqrt(2)^2, eval_bf(sqrt(2), digits: 20)]
// => [3/4, 2, 1.4142135623730950488]
```

*See also:* `cbrt`, `Pow`

### `tan`

```text
tan(x)
```

**Tangent function (radians).**

Folds `tan(0) -> 0`, evaluates concretely on `Float` and `BigFloat(p)`, and lifts exact/symbolic inputs into `tan(x)`.

**Examples:**

```cardinal
[tan(0), eval_bf(tan(pi / 4), digits: 20)]
// => [0, 1.0]
```

*See also:* `sin`, `cos`, `atan`, `tanh`

### `asin`

```text
asin(x)
```

**Inverse sine (`arcsin(x)` in `[-pi/2, pi/2]`).**

Folds `asin(0) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[asin(0), eval_bf(6 * asin(1/2) / pi, digits: 20)]
// => [0, 1.0]
```

*See also:* `sin`, `acos`, `atan`, `asinh`

### `acos`

```text
acos(x)
```

**Inverse cosine (`arccos(x)` in `[0, pi]`).**

Folds `acos(1) -> 0`, evaluates on `Float` / `BigFloat` for `|x| <= 1` (raising `DomainError` when `|x| > 1`), and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[acos(1), eval_bf(3 * acos(1/2) / pi, digits: 20)]
// => [0, 1.0]
```

*See also:* `cos`, `asin`, `atan`, `acosh`

### `atan`

```text
atan(x)
```

**Inverse tangent (`arctan(x)` in `(-pi/2, pi/2)`).**

Folds `atan(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[atan(0), eval_bf(4 * atan(1) - pi, digits: 30) | chop]
// => [0, 0]
```

*See also:* `tan`, `atan2`, `atanh`

### `atan2`

```text
atan2(y, x)
```

**Two-argument quadrant-aware angle `atan2(y, x)` in `(-pi, pi]`.**

Folds `atan2(0, x) -> 0` when `x` is known `Positive`, raises `DomainError` at `(0, 0)`, evaluates on floats at `min(p_y, p_x)`, and lifts exact/symbolic arguments.

**Examples:**

```cardinal
[atan2(0, 5), eval_bf(4 * atan2(1, 1) / pi, digits: 20)]
// => [0, 1.0]
```

*See also:* `atan`, `sin`, `cos`

### `sinh`

```text
sinh(x)
```

**Hyperbolic sine `(e^x - e^-x) / 2`.**

Folds `sinh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[sinh(0), eval_bf(sinh(ln(2)), digits: 20)]
// => [0, 0.75]
```

*See also:* `cosh`, `tanh`, `asinh`, `exp`

### `cosh`

```text
cosh(x)
```

**Hyperbolic cosine `(e^x + e^-x) / 2`.**

Folds `cosh(0) -> 1`, recognized as `Positive` for real `x`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[cosh(0), eval_bf(cosh(ln(2)), digits: 20)]
// => [1, 1.25]
```

*See also:* `sinh`, `tanh`, `acosh`, `exp`

### `tanh`

```text
tanh(x)
```

**Hyperbolic tangent `sinh(x) / cosh(x)`.**

Folds `tanh(0) -> 0`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[tanh(0), eval_bf(tanh(ln(2)), digits: 20)]
// => [0, 0.6]
```

*See also:* `sinh`, `cosh`, `atanh`

### `asinh`

```text
asinh(x)
```

**Inverse hyperbolic sine `ln(x + sqrt(x^2 + 1))`.**

Folds `asinh(0) -> 0`, defined on all real numbers, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[asinh(0), eval_bf(sinh(asinh(3)), digits: 20)]
// => [0, 3.0]
```

*See also:* `sinh`, `acosh`, `atanh`

### `acosh`

```text
acosh(x)
```

**Inverse hyperbolic cosine `ln(x + sqrt(x^2 - 1))` for `x >= 1`.**

Folds `acosh(1) -> 0`, raises `DomainError` on concrete reals `< 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[acosh(1), eval_bf(cosh(acosh(5)), digits: 20)]
// => [0, 5.0]
```

*See also:* `cosh`, `asinh`, `atanh`

### `atanh`

```text
atanh(x)
```

**Inverse hyperbolic tangent `ln((1 + x) / (1 - x)) / 2` for `|x| < 1`.**

Folds `atanh(0) -> 0`, raises `DomainError` when `|x| >= 1`, evaluates on `Float` / `BigFloat`, and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[atanh(0), eval_bf(tanh(atanh(1/2)), digits: 20)]
// => [0, 0.5]
```

*See also:* `tanh`, `asinh`, `acosh`

### `cbrt`

```text
cbrt(x)
```

**Real cube root (preserving negative real roots: `cbrt(-8) -> -2`).**

Extracts exact cube roots of integers and rationals (`cbrt(-27/8) -> -3/2`), evaluates all real `Float` and `BigFloat` values, and lifts non-perfect-cube exact/symbolic inputs into `cbrt(x)`.

**Examples:**

```cardinal
[cbrt(-27/8), cbrt(5), eval_bf(cbrt(-8.0), digits: 20)]
// => [-3/2, cbrt(5), -2.0]
```

*See also:* `sqrt`, `Pow`

### `agm`

```text
agm(x, y)
```

**Arithmetic-geometric mean of `x` and `y`.**

Folds `agm(x, x) -> x` and zero endpoints to `0`, evaluates quadratically fast on same-sign `Float` and `BigFloat` operands (raising `DomainError` on opposite signs), and lifts exact/symbolic inputs.

**Examples:**

```cardinal
[agm(3, 3), eval_bf(agm(1, sqrt(2)), digits: 20)]
// => [3, 1.1981402347355922074]
```

*See also:* `sqrt`, `eval_bf`

### `floor`

```text
floor(x)
```

**Greatest exact integer `<= x`.**

Evaluates any finite concrete number (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`) to an exact `Int` or `BigInt`, folds idempotently on `Integer`-domain symbols and rounding heads (`floor(ceil(x)) -> ceil(x)`), and lifts symbolically otherwise.

**Examples:**

```cardinal
sym k: Integer, x
[floor(7/2), floor(-7/2), floor(k), floor(x)]
// => [3, -4, k, floor(x)]
```

*See also:* `ceil`, `trunc`, `round`, `mod`

### `ceil`

```text
ceil(x)
```

**Least exact integer `>= x`.**

Evaluates any finite concrete number to an exact `Int` or `BigInt`, folds on known-integer expressions, and lifts symbolically otherwise.

**Examples:**

```cardinal
[ceil(7/2), ceil(-7/2), ceil(4.0)]
// => [4, -3, 4]
```

*See also:* `floor`, `trunc`, `round`

### `trunc`

```text
trunc(x)
```

**Exact integer part of `x` rounded toward `0`.**

Satisfies `x == trunc(x) + rem(x, 1)` for all finite real numbers. Returns an exact `Int` or `BigInt` on concrete numbers and lifts symbolically otherwise.

**Examples:**

```cardinal
[trunc(7/2), trunc(-7/2), trunc(-3.9)]
// => [3, -3, -3]
```

*See also:* `floor`, `ceil`, `round`, `rem`

### `round`

```text
round(x)
```

**Nearest exact integer to `x`, rounding half-way cases to even (`Nearest` / bankers' rounding).**

Evaluates any finite concrete number (`5/2 -> 2`, `7/2 -> 4`, `-5/2 -> -2`) to an exact `Int` or `BigInt`, and lifts symbolically otherwise.

**Examples:**

```cardinal
[round(5/2), round(7/2), round(-5/2), round(2.6)]
// => [2, 4, -2, 3]
```

*See also:* `floor`, `ceil`, `trunc`

### `mod`

```text
mod(x, y)
```

**Floored modulo `x - y * floor(x / y)` (takes the sign of divisor `y`).**

`mod(x, 1)` extracts the `[0, 1)` fractional part. Exact inputs stay exact (`Int`/`BigInt`/`Rational`); float inputs compute exact dyadic remainders rounded to `min(p_x, p_y)`. Raises `DivisionByZero` when `y == 0` or `0.0`.

**Examples:**

```cardinal
[mod(-7, 3), mod(7, -3), mod(17/5, 1), mod(-17/5, 1)]
// => [2, -2, 2/5, 3/5]
```

*See also:* `rem`, `floor`, `real_digits`

### `rem`

```text
rem(x, y)
```

**Truncated remainder `x - y * trunc(x / y)` (takes the sign of dividend `x`).**

Satisfies `x == y * trunc(x / y) + rem(x, y)`. Preserves exactness on exact inputs and `min(p_x, p_y)` on floats; raises `DivisionByZero` when `y == 0` or `0.0`.

**Examples:**

```cardinal
[rem(-7, 3), rem(7, -3), rem(-17/5, 1)]
// => [-1, 1, -2/5]
```

*See also:* `mod`, `trunc`

---

## 4. Unified Sequences (`List` & `Str`) & Text

1-based indexing and zero-copy operations shared identically across `List` and `Str`, plus strict same-head `join` and UTF-8 bridges.

### `len`

```text
len(seq)
```

**Returns the top-level element count of a `List` or Unicode scalar (`char`) count of a `Str` in `O(1)`.**

On matrices/tensors of shape `[m, n, ...]`, returns the leading axis length `m` (use `shape(M)` for full dimensions). On `Str`, counts Unicode code points (`len("π") == 1`), not raw UTF-8 bytes (`bytes("π")` has length `2`).

**Examples:**

```cardinal
[len([10, 20, 30]), len("α + β"), len(zeros([3, 5]))]
// => [3, 5, 3]
```

*See also:* `shape`, `bytes`, `chars`, `end`

### `chunk`

```text
chunk(seq, size)
chunk(seq, size, step: s)
```

**Partitions or windows a `List` or `Str` into zero-copy chunks of length `size`.**

Without `step:`, partitions `seq` into contiguous chunks of `size` (including a shorter trailing remainder chunk if `len % size != 0`, or packing uniform 1D slices as a zero-copy 2D `StridedBuf`). With `step: s`, emits full sliding windows of length `size` advancing by `s`.

**Examples:**

```cardinal
[chunk(1..5, 2), chunk("0891129268", 5), chunk("abcd", 2, step: 1)]
// => [[[1, 2], [3, 4], [5]], ["08911", "29268"], ["ab", "bc", "cd"]]
```

*See also:* `reshape`, `split`, `take`

### `first`

```text
first(seq)
```

**Returns the first element of a `List` or first character (length-1 `Str`) of a `Str` (`seq[1]`).**

Raises `OneBasedIndexOutOfBounds` on an empty `List` (`[]`) or empty `Str` (`""`).

**Examples:**

```cardinal
[first([10, 20, 30]), first("πr^2")]
// => [10, "π"]
```

*See also:* `last`, `rest`, `take`, `..`

### `last`

```text
last(seq)
```

**Returns the last element of a `List` or last character (length-1 `Str`) of a `Str` (`seq[end]`).**

Raises `OneBasedIndexOutOfBounds` on `[]` or `""`.

**Examples:**

```cardinal
[last([10, 20, 30]), last("cardinal")]
// => [30, "l"]
```

*See also:* `first`, `rest`, `end`

### `rest`

```text
rest(seq)
```

**Returns `seq[2..end]` as an `O(1)` zero-copy view on a non-empty `List` or `Str`.**

Returns `[]` / `""` on length-1 inputs, and raises `OneBasedIndexOutOfBounds` on empty `[]` / `""`.

**Examples:**

```cardinal
[rest([10, 20, 30]), rest("abc"), rest("a")]
// => [[20, 30], "bc", ""]
```

*See also:* `first`, `drop`, `take`

### `take`

```text
take(seq, n)
```

**Takes the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.**

Satisfies `join(take(s, k), drop(s, k)) == s` for `0 <= k <= len(s)`. Raises `OneBasedIndexOutOfBounds` if `|n| > len(seq)`.

**Examples:**

```cardinal
[take([1, 2, 3, 4], 2), take("abcdef", -3)]
// => [[1, 2], "def"]
```

*See also:* `drop`, `first`, `last`, `..`

### `drop`

```text
drop(seq, n)
```

**Drops the first `n` (`n >= 0`) or last `|n|` (`n < 0`) elements/characters of a `List` or `Str` as a zero-copy view.**

`drop(digits, -10)` cleanly strips trailing guard digits without copying. Raises `OneBasedIndexOutOfBounds` if `|n| > len(seq)`.

**Examples:**

```cardinal
[drop([1, 2, 3, 4], 2), drop("0891199", -2)]
// => [[3, 4], "08911"]
```

*See also:* `take`, `rest`, `..`

### `reverse`

```text
reverse(seq)
```

**Reverses top-level elements/rows of a `List` or Unicode scalar values of a `Str`.**

On packed 2D/N-D tensors, reverses axis 1 in `O(1)` via a negative-stride view.

**Examples:**

```cardinal
[reverse([1, 2, 3]), reverse("αβγ")]
// => [[3, 2, 1], "γβα"]
```

*See also:* `transpose`, `range`

### `join`

```text
join(items_list, sep: ...)
join(x1, x2, ..., sep: ...)
```

**Concatenates `Str`s, `List`s, or positional `Expr`s sharing the exact same head (with zero automatic coercion).**

Unary `join(xs, sep: ...)` joins the elements of `xs`; variadic `join(a, b, ...)` joins two or more arguments directly. Every item (and optional `sep:`) must have the same head/type (`Str -> Str`, `List -> List`, `Expr(h) -> Expr(h)`). Passing numbers (`join([1, 2])`) or mixed heads raises `TypeError`—convert scalars explicitly with `map(_, to_str)` first. Joining an empty list requires `sep:` (e.g. `join([], sep: "")` or `join([], sep: [])`) to disambiguate the target monoid.

**Examples:**

```cardinal
[0, 8, 9, 1] | map(_, to_str) | join
// => "0891"

join(["a", "b", "c"], sep: ", ")
// => "a, b, c"

sym f, a, b, c
[join([1, 2], [3, 4]), join(f(a, b), f(c))]
// => [[1, 2, 3, 4], f(a, b, c)]
```

*See also:* `split`, `to_str`, `chars`, `flatten`

### `pad_left`

```text
pad_left(str, width, pad: " ")
pad_left(list, width, pad: elem)
```

**Left-pads a `Str` or `List` to at least `width` elements/characters (returning `seq` unchanged if `len(seq) >= width`).**

On `Str`, `pad` defaults to `" "` and must be a single-character `Str`. On `List`, `pad` is required.

**Examples:**

```cardinal
[pad_left("891", 5, pad: "0"), pad_left([8, 9, 1], 5, pad: 0)]
// => ["00891", [0, 0, 8, 9, 1]]
```

*See also:* `pad_right`, `to_str`, `join`

### `pad_right`

```text
pad_right(str, width, pad: " ")
pad_right(list, width, pad: elem)
```

**Right-pads a `Str` or `List` to at least `width` elements/characters.**

On `Str`, `pad` defaults to `" "` and must be a single-character `Str`. On `List`, `pad` is required.

**Examples:**

```cardinal
[pad_right("hi", 5, pad: "."), pad_right([1, 2], 4, pad: 0)]
// => ["hi...", [1, 2, 0, 0]]
```

*See also:* `pad_left`

### `split`

```text
split(str)
split(str, sep)
split(list, delim)
```

**Splits a `Str` or `List` into a `List` of zero-copy slices.**

On `Str`, `split(s)` splits on Unicode whitespace runs (dropping leading/trailing whitespace), while `split(s, sep)` splits on non-empty substring `sep` (inverse of `join(_, sep: sep)`). On `List`, `split(xs, delim)` splits at top-level elements logically equal (`==`) to `delim`.

**Examples:**

```cardinal
[split("  a  b\tc "), split("x,y,,z", ",")]
// => [["a", "b", "c"], ["x", "y", "", "z"]]

split([1, 0, 2, 3, 0, 4], 0)
// => [[1], [2, 3], [4]]
```

*See also:* `join`, `chars`, `trim`, `chunk`

### `to_str`

```text
to_str(x)
```

**Formats any value into its canonical `Str` representation (acting as the identity on `Str`).**

`to_str("abc")` returns `"abc"` without adding extra quotes, so `to_str` is idempotent (`to_str(to_str(x)) == to_str(x)`).

**Examples:**

```cardinal
sym x
[to_str(42), to_str(3/4), to_str(x + 1), to_str("hi")]
// => ["42", "3/4", "1 + x", "hi"]
```

*See also:* `join`, `chars`, `is_str`

### `chars`

```text
chars(str)
```

**Splits a `Str` into a `List` of length-1 Unicode scalar `Str`s.**

Satisfies `chars(s) | join(_, sep: "") == s` for every string `s`.

**Examples:**

```cardinal
chars("αβγ")
// => ["α", "β", "γ"]
```

*See also:* `join`, `bytes`, `len`

### `bytes`

```text
bytes(str)
```

**Returns the UTF-8 byte sequence (`0..=255`) of `str` as a packed `DenseInt` list.**

Inverse of `from_bytes`.

**Examples:**

```cardinal
[bytes("AZ"), bytes("π")]
// => [[65, 90], [207, 128]]
```

*See also:* `from_bytes`, `chars`, `len`

### `from_bytes`

```text
from_bytes(byte_list)
```

**Constructs a validated UTF-8 `Str` from a 1D integer list of bytes (`0..=255`).**

Raises `DomainError` if any element is outside `0..=255` or if the byte sequence is not valid UTF-8.

**Examples:**

```cardinal
from_bytes([207, 128, 32, 61, 32, 51])
// => "π = 3"
```

*See also:* `bytes`, `chars`

### `trim`

```text
trim(str)
```

**Removes leading and trailing Unicode whitespace as a zero-copy `Str` slice.**

Shares the parent string's backing `Arc<str>` buffer.

**Examples:**

```cardinal
trim("  \t hello cardinal \n ")
// => "hello cardinal"
```

*See also:* `split`, `pad_left`, `pad_right`

---

## 5. Vectors, Matrices & Tensors

Eager numeric and symbolic array/matrix builders (`range`, `tabulate`, `eye`, `sym_mat`) and zero-copy strided restructuring.

### `range`

```text
range(start, stop)
range(start, stop, step: 1)
```

**Generates an eager 1-based inclusive sequence from `start` through `stop` by `step`.**

Supports `Int`, `BigInt`, `Rational`, `Float`, and `BigFloat` bounds/steps (producing unboxed `DenseInt` / `DenseFloat` when applicable). Inside `seq[...]`, a direct `range(a, b, step: k)` lowers to a strided slice without materializing an index vector. With inexact operands, `stop` is included (as exactly `stop`) when it is reached up to rounding error. Raises `DomainError` when `step == 0`.

**Examples:**

```cardinal
range(0.0, 0.3, step: 0.1)
// => [0.0, 0.1, 0.2, 0.3]

[range(1, 10, step: 3), range(5, 1, step: -2), range(0, 1, step: 1/4)]
// => [[1, 4, 7, 10], [5, 3, 1], [0, 1/4, 1/2, 3/4, 1]]
```

*See also:* `..`, `linspace`, `logspace`, `tabulate`

### `linspace`

```text
linspace(start, stop, n)
```

**Generates `n` evenly spaced points from `start` to `stop` inclusive.**

Produces exact `Rational`/symbolic grids when `start` and `stop` are exact/symbolic, and unboxed `DenseFloat` / `BigFloat` grids when floating-point.

**Examples:**

```cardinal
[linspace(0, 1, 5), linspace(0.0, 1.0, 3)]
// => [[0, 1/4, 1/2, 3/4, 1], [0.0, 0.5, 1.0]]
```

*See also:* `logspace`, `range`, `tabulate`

### `logspace`

```text
logspace(a, b, n)
```

**Generates `n` logarithmically spaced points `[10^x_1, ..., 10^x_n]` for `x` in `linspace(a, b, n)`.**

Stays exact (`1`, `10`, `1/10`) when `linspace(a, b, n)` produces exact integer exponents.

**Examples:**

```cardinal
logspace(-1, 2, 4)
// => [1/10, 1, 10, 100]
```

*See also:* `linspace`, `Pow`

### `tabulate`

```text
tabulate(n, i => expr)
tabulate([d1, d2, ...], (i1, i2, ...) => expr)
```

**Eagerly builds a 1D `List` or packed N-D tensor by invoking a callable at 1-based coordinates.**

Pre-allocates a flat buffer in a single pass, optimistically packing unboxed `i64` (`DenseInt`/`TensorInt`) or `f64` (`DenseFloat`/`TensorFloat`) and promoting on the fly to `Generic`/`TensorGeneric` when elements are exact rationals, `BigFloat`s, or symbolic.

**Examples:**

```cardinal
tabulate(4, i => i^2)
// => [1, 4, 9, 16]

tabulate([2, 3], (i, j) => 1 / (i + j - 1))
// => [[1, 1/2, 1/3], [1/2, 1/3, 1/4]]
```

*See also:* `fill`, `zeros`, `ones`, `eye`, `outer`

### `fill`

```text
fill(n, val)
fill([d1, d2, ...], val)
```

**Creates a 1D `List` or packed N-D tensor filled with `val`.**

Automatically selects `DenseInt`/`TensorInt`, `DenseFloat`/`TensorFloat`, or `Generic`/`TensorGeneric` based on `val`.

**Examples:**

```cardinal
[fill(3, "x"), fill([2, 2], 7)]
// => [["x", "x", "x"], [[7, 7], [7, 7]]]
```

*See also:* `zeros`, `ones`, `tabulate`

### `zeros`

```text
zeros(n)
zeros([d1, d2, ...])
```

**Creates a 1D vector or packed N-D tensor of exact `0` (`Int(0)`).**

Uses exact `0` (so `0 * x -> 0`), backed by unboxed `DenseInt` / `TensorInt`.

**Examples:**

```cardinal
zeros([2, 3])
// => [[0, 0, 0], [0, 0, 0]]
```

*See also:* `ones`, `eye`, `fill`

### `ones`

```text
ones(n)
ones([d1, d2, ...])
```

**Creates a 1D vector or packed N-D tensor of exact `1` (`Int(1)`).**

Backed by unboxed `DenseInt` / `TensorInt`.

**Examples:**

```cardinal
ones([2, 2])
// => [[1, 1], [1, 1]]
```

*See also:* `zeros`, `eye`, `fill`

### `eye`

```text
eye(n)
```

**Constructs the `n x n` exact identity matrix (`1` on diagonal, `0` off-diagonal).**

Backed by `TensorInt`.

**Examples:**

```cardinal
eye(3)
// => [[1, 0, 0], [0, 1, 0], [0, 0, 1]]
```

*See also:* `diag`, `zeros`, `ones`

### `diag`

```text
diag(vec_or_mat)
diag(vec_or_mat, k: 0)
```

**Constructs a diagonal matrix from a 1D vector, or extracts the `k`-th diagonal of a 2D matrix.**

`k > 0` selects super-diagonals; `k < 0` selects sub-diagonals. When building a matrix from an inexact `Float` vector, off-diagonal entries remain exact `Int(0)` (using `TensorGeneric` so `0` vs `0.0` is strictly preserved).

**Examples:**

```cardinal
let m = diag([10, 20], k: 1)
[m, diag(m, k: 1)]
// => [[[0, 10, 0], [0, 0, 20], [0, 0, 0]], [10, 20]]
```

*See also:* `eye`, `transpose`

### `sym_vec`

```text
sym_vec(prefix, n)
sym_vec(prefix, n, domain: Complex)
```

**Allocates a 1-based vector `[prefix_1, ..., prefix_n]` of fresh symbolic atoms.**

`domain` may be `Complex`, `Real`, `Positive`, or `Integer` (as a `Str` or `Sym`).

**Examples:**

```cardinal
sym_vec("q", 3, domain: "Real")
// => [q_1, q_2, q_3]
```

*See also:* `sym_mat`, `sym`, `tabulate`

### `sym_mat`

```text
sym_mat(prefix, [m, n])
sym_mat(prefix, [m, n], domain: Complex)
```

**Allocates an `m x n` packed `TensorGeneric` matrix of fresh symbolic atoms `prefix_{i,j}`.**

Supports `O(1)` strided `transpose` and submatrix slicing.

**Examples:**

```cardinal
sym_mat("a", [2, 2])
// => [[a_{1,1}, a_{1,2}], [a_{2,1}, a_{2,2}]]
```

*See also:* `sym_vec`, `sym`, `transpose`

### `shape`

```text
shape(list_or_tensor)
```

**Returns the rectangular dimension list `[d1, d2, ...]` of a `List` or packed `Tensor`.**

For ragged nested lists where row shapes differ, returns the outer length `[len(xs)]`.

**Examples:**

```cardinal
[shape(1..5), shape(zeros([2, 3, 4])), shape([[1, 2], [3]])]
// => [[5], [2, 3, 4], [2]]
```

*See also:* `len`, `reshape`, `transpose`

### `flatten`

```text
flatten(list)
flatten(list, depth: d)
```

**Flattens nested `List`s/tensors completely (`depth` omitted) or up to `d` nesting levels.**

Never flattens `Str` characters (`Str` is atomic with respect to nested list flattening; use `chars(s)` to split strings). Preserves unboxed `DenseInt` / `DenseFloat` when homogeneous.

**Examples:**

```cardinal
let t = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]]
[flatten(t, depth: 1), flatten(t)]
// => [[[1, 2], [3, 4], [5, 6], [7, 8]], [1, 2, 3, 4, 5, 6, 7, 8]]
```

*See also:* `flatten_head`, `reshape`, `join`

### `reshape`

```text
reshape(list_or_tensor, new_shape)
```

**Reshapes a `List` or `Tensor` into `new_shape` (in `O(1)` zero-copy when already contiguous).**

Total element count `product(new_shape)` must equal the input element count (`DomainError` otherwise).

**Examples:**

```cardinal
reshape(1..6, [2, 3])
// => [[1, 2, 3], [4, 5, 6]]
```

*See also:* `shape`, `flatten`, `transpose`, `chunk`

### `transpose`

```text
transpose(mat_or_tensor)
```

**Reverses all axes of a rank `>= 2` matrix or tensor in `O(1)` by permuting strides without copying data.**

For custom axis permutations on rank `>= 3` tensors, use `permute_axes`.

**Examples:**

```cardinal
reshape(1..6, [2, 3]) | transpose
// => [[1, 4], [2, 5], [3, 6]]
```

*See also:* `permute_axes`, `reshape`, `shape`

### `permute_axes`

```text
permute_axes(tensor, axes_1based)
```

**Permutes the axes of a packed N-D tensor in `O(1)` according to a 1-based permutation vector.**

`axes_1based` must be a valid permutation of `1..=rank`.

**Examples:**

```cardinal
zeros([2, 3, 4]) | permute_axes(_, [3, 1, 2]) | shape
// => [4, 2, 3]
```

*See also:* `transpose`, `shape`

---

## 6. Higher-Order & Iterative Combinators

Functional sequence/tensor transforms (`map`, `filter`, `fold`, `scan`, `zip*`, `outer`), fixed-count/conditional `nest*`, and DAG `collect`.

### `zip`

```text
zip(seq1, seq2, ...)
```

**Zips one or more `List` and/or `Str` sequences up to the shortest length.**

Automatically packs uniform numeric tuples into a 2D `TensorInt` / `TensorFloat`.

**Examples:**

```cardinal
[zip([1, 2, 3], [10, 20]), zip("ab", [1, 2])]
// => [[[1, 10], [2, 20]], [["a", 1], ["b", 2]]]
```

*See also:* `zip_with`, `transpose`

### `zip_with`

```text
zip_with(seq_a, seq_b, (a, b) => expr)
```

**Combines two `List` or `Str` sequences elementwise up to the shorter length in a single pass.**

Avoids allocating intermediate `[a, b]` tuple lists.

**Examples:**

```cardinal
zip_with([1, 2, 3], [10, 20, 30], Add)
// => [11, 22, 33]
```

*See also:* `zip`, `outer`, `map`

### `outer`

```text
outer(list_a, list_b, (a, b) => expr)
```

**Generalized outer product producing an `m x n` matrix `[f(a_i, b_j)]`.**

Automatically packs homogeneous numeric/symbolic outputs into `TensorInt`, `TensorFloat`, or `TensorGeneric`.

**Examples:**

```cardinal
outer([1, 2], [10, 20, 30], Mul)
// => [[10, 20, 30], [20, 40, 60]]
```

*See also:* `tabulate`, `zip_with`

### `map`

```text
map(seq, f)
```

**Maps unary callable `f` across top-level elements/rows of a `List` or characters of a `Str`, returning a `List`.**

Always returns a `List` (auto-packing unboxed scalars or rectangular rows). To map over leaf scalars of an N-D matrix/tensor while preserving shape, use `map_elements`.

**Examples:**

```cardinal
[map(1..4, x => x^2), map("abc", c => join(c, "!"))]
// => [[1, 4, 9, 16], ["a!", "b!", "c!"]]
```

*See also:* `map_elements`, `filter`, `fold`, `join`

### `map_elements`

```text
map_elements(list_or_tensor, f)
```

**Maps `f` across all leaf scalar elements of a nested `List` or N-D `Tensor`, preserving container shape.**

Executes flat contiguous buffer loops on packed tensors.

**Examples:**

```cardinal
eye(2) | map_elements(_, x => x + 10)
// => [[11, 10], [10, 11]]
```

*See also:* `map`, `tabulate`

### `filter`

```text
filter(seq, pred)
```

**Keeps elements of a `List` (`-> List`) or characters of a `Str` (`-> Str`) where `pred(item)` returns `true`.**

`pred` must return a concrete `Bool`.

**Examples:**

```cardinal
[filter(1..6, x => mod(x, 2) == 0), filter("a-b-c", c => c != "-")]
// => [[2, 4, 6], "abc"]
```

*See also:* `map`, `fold`

### `fold`

```text
fold(seq, init, (acc, item) => next_acc)
```

**Left-folds a binary callable across a `List` or `Str` starting from `init`.**

`fold(1..100, 0, Add)` sums `1..100` eagerly without deep recursion.

**Examples:**

```cardinal
[fold(1..5, 0, Add), fold("abc", ">", (a, c) => join(a, c))]
// => [15, ">abc"]
```

*See also:* `scan`, `nest`, `map`

### `scan`

```text
scan(seq, init, (state, item) => next_state)
```

**Prefix scan over a `List` or `Str`, returning `[acc_1, acc_2, ..., acc_n]`.**

Returns `[]` when `seq` is empty.

**Examples:**

```cardinal
scan(1..5, 0, Add)
// => [1, 3, 6, 10, 15]
```

*See also:* `fold`, `nest_list`

### `nest`

```text
nest(f, x, n)
```

**Applies unary callable `f` `n` times starting from `x` (`f(f(...f(x)...))`).**

`nest(f, x, 0)` returns `x`.

**Examples:**

```cardinal
nest(x => 2x + 1, 1, 4)
// => 31
```

*See also:* `nest_list`, `nest_while`, `fold`

### `nest_list`

```text
nest_list(f, x, n)
```

**Returns the trajectory `[x, f(x), f(f(x)), ..., f^n(x)]` of length `n + 1`.**

Pre-allocates `n + 1` elements.

**Examples:**

```cardinal
nest_list(x => 2x, 1, 4)
// => [1, 2, 4, 8, 16]
```

*See also:* `nest`, `nest_while`, `scan`

### `nest_while`

```text
nest_while(f, x, cond)
nest_while(f, x, cond, max_steps: 1000)
```

**Repeatedly updates `x = f(x)` while `cond(x)` evaluates to `true`, bounded by `max_steps`.**

Raises `StepLimitExceeded` if `cond(x)` is still `true` after `max_steps` iterations (preventing runaway infinite loops).

**Examples:**

```cardinal
let s = bf(2, digits: 30)
let r = nest_while(x => (x + s / x) / 2, bf(1, digits: 30), x => abs(x^2 - s) > bf("1e-25", digits: 30))
chop(r^2 - 2, tol: bf("1e-24", digits: 30))
// => 0
```

*See also:* `nest`, `nest_list`

### `collect`

```text
collect(expr_or_list, rule_or_ruleset)
```

**Extracts all transformed matches of `rule` across an expression/list DAG in postorder.**

Memoizes visited `ExprId`s so shared subgraphs are traversed once without exponential blowup, returning unique matches in postorder.

**Examples:**

```cardinal
sym x, y
collect(sin(x)^2 + sin(2y), sin(u) => u)
// => [x, 2*y]
```

*See also:* `symbols`, `rewrite`

---

## 7. AST Inspection, Pattern Guards & Rewriting

Expression heads/arguments, structural `part` / `set_part`, symbolic relations (`Eq`..`Ge`), hoisted `where` predicates, `subst`, and bounded `rewrite*`.

### `Index`

```text
Index(target, idx1, ...)
```

**Canonical expression head representing symbolic indexing and slicing (`target[idx1, ...]`).**

Evaluates concretely when `target` (`List` or `Str`) and all indices/slice bounds are concrete; lifts to `Index(...)` when symbolic, enabling pattern matching on subscripted expressions (`a[i] => ...`).

**Examples:**

```cardinal
sym v, i
let e = v[i + 1]
[e.head, e.args]
// => ["Index", [v, 1 + i]]
```

*See also:* `part`, `set_part`, `end`, `..`

### `List`

```text
List(x1, x2, ...)
```

**Canonical head of all 1D lists, rulesets, and N-D packed tensors (`[x1, x2, ...]`).**

`head([1, 2, 3])` resolves to `"List"`, and `with_head(f(a, b), "List")` converts an expression's arguments into `[a, b]`.

**Examples:**

```cardinal
sym f, a, b
with_head(f(a, b), "List")
// => [a, b]
```

*See also:* `head`, `with_head`, `is_list`

### `Range`

```text
Range(start, stop)
Range(start, stop, step)
```

**Canonical symbolic head representing lifted `start..stop` ranges and symbolic slice bounds.**

Evaluates eagerly to a `List` when bounds are concrete numbers; remains symbolic (`0..pi`, `1..n`) when any bound is symbolic.

**Examples:**

```cardinal
sym n
let r = 1..n
subst(r, ^n => 4)
// => [1, 2, 3, 4]
```

*See also:* `..`, `range`, `Index`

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
with_head([1, x, x^2], Add)
// => 1 + x + x^2
```

*See also:* `Sub`, `Mul`, `chop`

### `Sub`

```text
Sub(a, b)
a - b
```

**Binary subtraction callable (`a - b`, lowered canonically to `Add(a, Mul(-1, b))`).**

Handy with `_` partial application in pipelines (`xs | map(_, Sub(_, 1))`). Exact cancellation (`x - x`) simplifies to exact `0`.

**Examples:**

```cardinal
sym x
[Sub(10, 3), Sub(x + 2, x)]
// => [7, 2]
```

*See also:* `Add`, `Neg`

### `Mul`

```text
Mul(x1, x2, ...)
a * b
```

**Associative/commutative canonical product head (`*`).**

Flattens nested products, folds numeric factors, annihilates immediately on exact `0` (`0 * x -> 0`) while preserving symbolic structure on inexact `0.0` (`0.0 * x -> 0.0*x`), drops exact `1`, and merges equal-base exponents (`x * x^2 -> x^3`). `Mul()` is `1`.

**Examples:**

```cardinal
sym x
[0 * x, 0.0 * x, Mul(2, x, x^2)]
// => [0, 0.0*x, 2*x^3]
```

*See also:* `Div`, `Pow`, `Add`, `chop`

### `Div`

```text
Div(a, b)
a / b
```

**Exact/numeric division (`a / b`), producing reduced `Rational`s on integers and `Mul(a, b^-1)` symbolically.**

Exact integer division constructs reduced `Rational`s (`6 / 8 -> 3/4`, `6 / 3 -> 2`). Dividing by exact `0` or inexact `0.0` raises `DivisionByZero`.

**Examples:**

```cardinal
sym x
[6 / 8, Div(x^3, x)]
// => [3/4, x^2]
```

*See also:* `Mul`, `Pow`, `mod`, `rem`

### `Pow`

```text
Pow(base, exp)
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

*See also:* `^`, `sqrt`, `cbrt`, `exp`

### `Neg`

```text
Neg(x)
-x
```

**Unary negation callable (`-x`, lowered canonically to `Mul(-1, x)`).**

Negates concrete numbers across all numeric tiers (keeping `-0.0` canonicalized to `0.0`) and multiplies symbolic expressions by `-1`.

**Examples:**

```cardinal
[1, -2, 3] | map(_, Neg)
// => [-1, 2, -3]
```

*See also:* `Sub`, `Mul`

### `Eq`

```text
Eq(lhs, rhs)
```

**Symbolic equality relation constructor.**

Folds to concrete `Bool` when both arguments are concrete numbers (by mathematical value, so `Eq(0, 0.0) -> true` whereas concrete `0 == 0.0` is `false`) or identical canonical values, and compares lists element by element; otherwise interns a canonically ordered `Eq(a, b)` node for `piecewise` or equation solving.

**Examples:**

```cardinal
sym x
[Eq(2, 4/2), Eq(x, x), Eq(x^2, 1)]
// => [true, true, Eq(1, x^2)]
```

*See also:* `Ne`, `Lt`, `Le`, `Gt`, `Ge`, `piecewise`

### `Ne`

```text
Ne(lhs, rhs)
```

**Symbolic inequality (`!=`) relation constructor.**

Folds to `Bool` on concrete numbers, `Bool`s, `Str`s, or identical canonical expressions; otherwise constructs `Ne(a, b)`.

**Examples:**

```cardinal
sym x
[Ne(1, 2), Ne(x, x), Ne(x, 0)]
// => [true, false, Ne(0, x)]
```

*See also:* `Eq`, `piecewise`

### `Lt`

```text
Lt(lhs, rhs)
```

**Symbolic strict less-than (`<`) relation constructor.**

Evaluates to concrete `Bool` when both arguments are finite concrete numbers; otherwise constructs `Lt(lhs, rhs)` for `piecewise` guards and symbolic rewriting.

**Examples:**

```cardinal
sym x
[Lt(1/3, 0.5), Lt(x, 0)]
// => [true, Lt(x, 0)]
```

*See also:* `Le`, `Gt`, `Ge`, `Eq`, `piecewise`

### `Le`

```text
Le(lhs, rhs)
```

**Symbolic less-than-or-equal (`<=`) relation constructor.**

Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Le(lhs, rhs)`.

**Examples:**

```cardinal
sym x
[Le(3, 3), Le(x, 1)]
// => [true, Le(x, 1)]
```

*See also:* `Lt`, `Gt`, `Ge`, `piecewise`

### `Gt`

```text
Gt(lhs, rhs)
```

**Symbolic strict greater-than (`>`) relation constructor.**

Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Gt(lhs, rhs)`.

**Examples:**

```cardinal
sym x
[Gt(5, 2), Gt(x, 0)]
// => [true, Gt(x, 0)]
```

*See also:* `Ge`, `Lt`, `Le`, `piecewise`

### `Ge`

```text
Ge(lhs, rhs)
```

**Symbolic greater-than-or-equal (`>=`) relation constructor.**

Evaluates to concrete `Bool` on concrete numbers; otherwise constructs `Ge(lhs, rhs)`.

**Examples:**

```cardinal
sym x
[Ge(2, 5), Ge(x, 0)]
// => [false, Ge(x, 0)]
```

*See also:* `Gt`, `Lt`, `Le`, `piecewise`

### `head`

```text
head(expr_or_list)
expr.head
```

**Returns the head of an `Expr` or `List` (as a `Builtin` when built-in, or head name `Str` for `List` and user heads).**

Raises `TypeError` on atomic values (`Int`, `Float`, `Str`, `Sym`, `Bool`).

**Examples:**

```cardinal
sym f, x
[head(x + 1), head(sin(x)), head(f(x)), head([1, 2])]
// => [<builtin:Add>, <builtin:sin>, "f", "List"]
```

*See also:* `args`, `kwargs`, `with_head`

### `args`

```text
args(expr_or_list)
expr.args
```

**Returns the 1-based positional arguments `List` of an `Expr` (or `list` itself for a `List`).**

Raises `TypeError` on atomic values.

**Examples:**

```cardinal
sym x, y
(2x + y).args
// => [2*x, y]
```

*See also:* `head`, `kwargs`, `part`

### `kwargs`

```text
kwargs(expr_or_list)
expr.kwargs
```

**Returns the canonically key-sorted `[[key_str, val], ...]` keyword-argument pairs of an `Expr`.**

Returns `[]` on `List`s or `Expr`s with no keyword arguments.

**Examples:**

```cardinal
sym h, x
[h(x, a: 1, b: 2) == h(x, b: 2, a: 1), h(x, a: 1, b: 2).kwargs]
// => [true, [["a", 1], ["b", 2]]]
```

*See also:* `head`, `args`

### `with_head`

```text
with_head(expr_or_list, new_head)
```

**Replaces the head of `expr_or_list` with `new_head` (`Builtin`, `Sym`, or `Str`) and re-canonicalizes.**

`with_head([a, b, c], Add)` sums a list symbolically or numerically (`a + b + c`).

**Examples:**

```cardinal
sym x
[with_head([1, 2, 3], Mul), with_head(x + 2, Mul)]
// => [6, 2*x]
```

*See also:* `head`, `args`, `join`

### `symbols`

```text
symbols(val)
```

**Returns the sorted list of distinct leaf `Sym` atoms appearing in `val`.**

Collects variable/indeterminate `Sym` leaves (excluding applied function heads `f(...)`, whereas `contains` / `free_of` check both leaves and applied heads). Uses 64-bit `sym_bloom` filters and DAG memoization.

**Examples:**

```cardinal
sym x, y, z
symbols([y + x^2, sin(x)])
// => [x, y]
```

*See also:* `contains`, `free_of`, `is_sym`

### `part`

```text
part(val, index)
part(val, [i1, i2, ...])
```

**Extracts a 1-based element or nested sub-part across `List`, `Tensor`, `Str`, and `Expr`.**

Handy in pipelines (`xs | part(_, 1)`) where postfix `_[1]` is disallowed.

**Examples:**

```cardinal
sym x, y
[part([10, 20], 2), part("abc", 3), part(sin(x + y), [1, 2])]
// => [20, "c", y]
```

*See also:* `set_part`, `update_part`, `first`

### `set_part`

```text
set_part(target, index_or_path, new_val)
```

**Functionally returns `target` with the 1-based `index_or_path` replaced by `new_val`.**

Uses compacting copy-on-write on `List`/`Tensor` buffers (transparently demoting tensors to ragged lists on shape-changing updates), requires a length-1 `Str` when updating a character inside `Str`, and re-canonicalizes updated `Expr` nodes.

**Examples:**

```cardinal
sym x
[set_part([1, 2, 3], 2, 99), set_part("cat", 1, "b"), set_part(x + 1, 1, 10)]
// => [[1, 99, 3], "bat", 10 + x]
```

*See also:* `update_part`, `part`

### `update_part`

```text
update_part(target, index_or_path, f)
```

**Functionally replaces `part(target, path)` with `f(part(target, path))`.**

Equivalent to `set_part(target, path, f(part(target, path)))`.

**Examples:**

```cardinal
update_part([[1, 2], [3, 4]], [2, 1], x => 10x)
// => [[1, 2], [30, 4]]
```

*See also:* `set_part`, `part`

### `flatten_head`

```text
flatten_head(expr, head)
```

**Flattens nested applications of `head` across an expression DAG with `ExprId` memoization.**

Useful for custom associative user heads `f(f(a, b), c) -> f(a, b, c)`.

**Examples:**

```cardinal
sym f, a, b, c
flatten_head(f(a, f(b, c)), f)
// => f(a, b, c)
```

*See also:* `flatten`, `join`, `with_head`

### `subst`

```text
subst(expr, ^x => v1, ^y => v2, ...)
subst(expr, [^x => v1, ^y => v2])
```

**Simultaneous outermost-first substitution of pinned symbols or concrete subexpressions.**

Validates that every rule LHS is a concrete/pinned target (`^x`, literals, or compound patterns with zero unpinned wildcards), raising `UnpinnedSubstTarget` on bare `x => v` so forgotten `^` pins never wipe out `expr`. Matches original subtrees outermost-first without descending into replacements or re-matching rebuilt parents, runs as a single pass with no size or depth budget, and skips `piecewise` branches whose guard becomes `false`.

**Examples:**

```cardinal
sym x, y
subst(x^2 + 2y, ^x => y, ^y => x)
// => 2*x + y^2
```

*See also:* `^`, `rewrite`, `rewrite_bottom_up`

### `rewrite`

```text
rewrite(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)
```

**Bounded fixpoint term rewriting (`alias` for `rewrite_fixpoint`).**

Applies `rules` (`Rule` or `List<Rule>`) bottom-up until fixpoint, halting immediately with a minimal loop diagnostic (`CycleDetected`) on cycles or budget error (`StepBudgetExceeded`, `NodeBudgetExceeded`, `DepthBudgetExceeded`) on blowup. Include `+ ..rest` / `* ..rest` when matching a subset of summands/factors inside larger `Add`/`Mul` expressions.

**Examples:**

```cardinal
sym x
let pyth = sin(a)^2 + cos(a)^2 + ..rest => 1 + rest
rewrite(5 + sin(2x)^2 + cos(2x)^2, pyth)
// => 6
```

*See also:* `rewrite_fixpoint`, `rewrite_once`, `rewrite_bottom_up`, `rewrite_top_down`, `subst`

### `rewrite_once`

```text
rewrite_once(expr, rules)
```

**Attempts at most one root-level rule replacement on `expr`, returning `expr` unchanged on miss.**

Unlike a direct call `rules(expr)` (which raises `MatchError` if no clause matches), `rewrite_once` returns `expr` untouched when unmatched. For full tree passes, use `rewrite_bottom_up`, `rewrite_top_down`, or `rewrite`.

**Examples:**

```cardinal
sym f, x
[rewrite_once(f(f(x)), f(u) => u), rewrite_once(x + 1, f(u) => u)]
// => [f(x), 1 + x]
```

*See also:* `rewrite`, `rewrite_top_down`, `rewrite_bottom_up`

### `rewrite_bottom_up`

```text
rewrite_bottom_up(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)
```

**Single-pass postorder (children-before-parent) DAG rewrite with shared-subgraph memoization.**

Visits each unique DAG node once, rewriting children first and then attempting `rules` once at the rebuilt parent.

**Examples:**

```cardinal
sym h, x
rewrite_bottom_up(h(h(x)), h(u) => [u])
// => [[x]]
```

*See also:* `rewrite_top_down`, `rewrite_fixpoint`, `subst`

### `rewrite_top_down`

```text
rewrite_top_down(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)
```

**Single-pass preorder (outermost-first) DAG rewrite with shared-subgraph memoization.**

Attempts `rules` at each node before descending into its children; once a node matches, its replacement is left untouched within the pass (use `rewrite` / `rewrite_fixpoint` for repeated application).

**Examples:**

```cardinal
sym g, x
[rewrite_top_down(g(g(x)) + 1, g(u) => [u]), rewrite_top_down(x + 1, ^x => sin(x))]
// => [1 + [g(x)], 1 + sin(x)]
```

*See also:* `rewrite_bottom_up`, `rewrite_fixpoint`, `rewrite_once`

### `rewrite_fixpoint`

```text
rewrite_fixpoint(expr, rules, max_steps: 10000, max_nodes: 100000, max_depth: 512)
```

**Iterates bottom-up DAG rewriting until `expr` reaches a normal form or hits an explicit safety bound.**

Identical to `rewrite(expr, rules, ...)`.

**Examples:**

```cardinal
sym f, x
rewrite_fixpoint(f(f(f(x))), f(u) => u)
// => x
```

*See also:* `rewrite`, `rewrite_bottom_up`, `rewrite_top_down`, `rewrite_once`

### `piecewise`

```text
piecewise([guard1 => val1, guard2 => val2, ...])
```

**Symbolic/concrete guarded conditional expression.**

Drops `false` branches, returns `val` immediately when the first remaining branch guard is `true`, truncates unreachable branches after `true`, and lifts unresolved symbolic guards (`Ge(x, 0)`) into a canonical `piecewise` node that re-evaluates automatically under `subst`.

**Examples:**

```cardinal
sym x
let p = piecewise([Ge(x, 0) => x, true => -x])
[p, subst(p, ^x => -7)]
// => [piecewise([Ge(x, 0) => x, true => -1*x]), 7]
```

*See also:* `if`, `Eq`, `Lt`, `Ge`, `subst`

### `is_number`

```text
is_number(x)
```

**Returns `true` iff `x` is a concrete number (`Int`, `BigInt`, `Rational`, `Float`, or `BigFloat`).**

Note that symbolic constants like `pi` and `sqrt(2)` are `Expr` nodes (`is_number(pi) == false`). Auto-hoisted when used in `where` guards.

**Examples:**

```cardinal
[is_number(42), is_number(1/3), is_number(1.5), is_number(pi)]
// => [true, true, true, false]
```

*See also:* `is_exact_int`, `is_rational`, `is_float`, `is_real`

### `is_int_lit`

```text
is_int_lit(x)
```

**Alias for `is_exact_int(x)` (`true` iff `x` is a concrete `Int` or `BigInt`).**

Auto-hoisted onto pattern slot bindings in `where` guards.

**Examples:**

```cardinal
[is_int_lit(5), is_int_lit(10^30), is_int_lit(5.0), is_int_lit(1/2)]
// => [true, true, false, false]
```

*See also:* `is_exact_int`, `is_rational`, `is_number`

### `is_exact_int`

```text
is_exact_int(x)
```

**Returns `true` iff `x` is a concrete exact integer (`Int` or `BigInt`).**

Because reduced rationals with denominator `1` demote canonically (`6 / 3 -> 2`), `is_exact_int(6 / 3)` is `true` while `is_exact_int(2.0)` is `false`.

**Examples:**

```cardinal
[is_exact_int(6 / 3), is_exact_int(2.0)]
// => [true, false]
```

*See also:* `is_int_lit`, `is_rational`, `floor`

### `is_rational`

```text
is_rational(x)
```

**Returns `true` iff `x` is an exact rational number (`Int`, `BigInt`, or `Rational`).**

Auto-hoisted in `where` guards.

**Examples:**

```cardinal
[is_rational(7), is_rational(3/4), is_rational(0.75)]
// => [true, true, false]
```

*See also:* `is_exact_int`, `is_float`, `is_number`

### `is_float`

```text
is_float(x)
```

**Returns `true` iff `x` is an inexact floating-point number (`Float` or `BigFloat`).**

Auto-hoisted in `where` guards.

**Examples:**

```cardinal
[is_float(0.0), is_float(bf(1)), is_float(0)]
// => [true, true, false]
```

*See also:* `prec_bits`, `bf`, `is_number`

### `is_sym`

```text
is_sym(x)
```

**Returns `true` iff `x` is a symbolic atom (`Sym`).**

Auto-hoisted in `where` guards (e.g. `diff` rules verifying the differentiation variable is a symbol).

**Examples:**

```cardinal
sym x
[is_sym(x), is_sym(x + 1), is_sym(pi)]
// => [true, false, false]
```

*See also:* `sym`, `symbols`, `free_of`

### `is_positive`

```text
is_positive(x)
```

**Returns `true` if `x` is statically known to be strictly positive (`> 0`).**

Recognizes positive numbers, `sym p: Positive`, `pi`, `exp(r)` / `cosh(r)` for known-real `r`, positive sums/products, and positive-base real powers. Auto-hoisted in `where` guards.

**Examples:**

```cardinal
sym p: Positive, x: Real
[is_positive(p + 1), is_positive(exp(x)), is_positive(x)]
// => [true, true, false]
```

*See also:* `is_real`, `sym`, `abs`

### `is_real`

```text
is_real(x)
```

**Returns `true` if `x` is statically known to be real-valued.**

Recognizes finite numbers, `Real` / `Positive` / `Integer` symbols, `pi`, real-preserving elementary/rounding heads, and closed sums/products/integer powers. Auto-hoisted in `where` guards.

**Examples:**

```cardinal
sym r: Real, z
[is_real(sin(r) + pi), is_real(z)]
// => [true, false]
```

*See also:* `is_positive`, `sym`

### `contains`

```text
contains(val, sym_atom)
```

**Returns `true` iff `sym_atom` occurs inside `val` as a leaf or applied head (`O(1)` bloom-filtered fast path).**

Second argument must evaluate to a `Sym`. Dual of `free_of`.

**Examples:**

```cardinal
sym x, y
[contains(sin(x^2 + 1), x), contains(sin(x^2 + 1), y)]
// => [true, false]
```

*See also:* `free_of`, `symbols`

### `free_of`

```text
free_of(val, sym_atom)
```

**Returns `true` iff `sym_atom` does not occur anywhere inside `val` (`!contains(val, sym_atom)`).**

Uses 64-bit `sym_bloom` filters for 1-cycle absence checks; essential in symbolic differentiation/integration guards (`(c, v) => 0 where free_of(c, v)`).

**Examples:**

```cardinal
sym x, t
[free_of(2x + 1, t), free_of(2x + t, t)]
// => [true, false]
```

*See also:* `contains`, `symbols`

### `is_str`

```text
is_str(x)
```

**Returns `true` iff `x` is a `Str`.**

Auto-hoisted onto pattern slot bindings in `where` guards.

**Examples:**

```cardinal
[is_str("hi"), is_str(["hi"]), is_str(42)]
// => [true, false, false]
```

*See also:* `to_str`, `is_list`

### `is_list`

```text
is_list(x)
```

**Returns `true` iff `x` is a `List` (1D vector, ruleset, nested list, or packed N-D tensor).**

Auto-hoisted onto pattern slot bindings in `where` guards.

**Examples:**

```cardinal
[is_list([1, 2]), is_list(eye(2)), is_list("ab")]
// => [true, true, false]
```

*See also:* `List`, `is_str`, `len`, `shape`

