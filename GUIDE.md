# Cardinal — Newcomer & User Guide

Cardinal is a symbolic and numerical computational language that combines homoiconic expression manipulation, associative/commutative (AC) pattern matching, arbitrary-precision arithmetic, and packed tensors in one strict, predictable language.

* **Looking up a function or operator:** See [`REFERENCE.md`](REFERENCE.md) or run `cardinal --doc [topic]` (e.g. `cardinal --doc`, `cardinal --doc RealDigits`, `cardinal --doc sequences`, `cardinal --doc =>`).
* **Runnable sample scripts:** See [`examples/`](examples/).
* **Language internals & EBNF grammar:** See [`SPEC.md`](SPEC.md).

---

## 1. Quickstart

Run an inline expression or multi-statement snippet with `-e`, a `.cdl` source file, or piped `stdin` (pass `--full-form` to view zero-sugar canonical `Head(...)` M-expressions):

```sh
cardinal -e 'sym x; 2(x + 1) + 3x - 2'
# -> 5*x

cardinal --full-form -e 'sym x; 1/3 - 2x^2'
# -> Add(Rational(1, 3), Multiply(-2, Power(x, 2)))

cardinal examples/symbolic_calculus.cdl
cardinal --doc RealDigits
```

A Cardinal file or `-e` snippet is a sequence of statements (`let`, `sym`, `fn`, or expressions) separated by newlines or `;`. The CLI prints the final expression's value in `InputForm` (or `FullForm` with `--full-form`, or nothing if the file ends with a declaration).

---

## 2. Six Core Ideas (Read This First)

If you are coming from Mathematica/Wolfram Language, Python + SymPy, Maple, or Julia, these six design rules explain almost everything about how Cardinal works:

### 2.1 Explicit `sym` Declarations & Go-Style Capitalization

* **Undeclared identifiers are compile-time errors**—typos like `Sni(x)` never silently invent a new symbol. Declare symbolic variables with `sym`, optionally attaching a mathematical domain (`Complex` by default, or `Real`, `Positive`, `Integer`).
* **Capitalization & Naming:** Built-in `system` functions/heads/constants (`Sin`, `Cos`, `Substitute`, `Length`, `Pi`, `Add`, `Equal`) and module-exported bindings use **`PascalCase`** with full English words (and standard math shorthand like `Sin`, `Ln`, `Sqrt`, `Mod`). Local variables, pattern slots, and keyword arguments (`digits: 50`, `separator: ", "`) use **`camelCase`**, while compiler special forms (`let`, `sym`, `fn`, `if`, `else`, `where`, `end`) are lowercase reserved words:

```cardinal
sym x, p: Positive, k: Integer
[(x^2)^(1/2), (p^2)^(1/2), Floor(k)]
// => [(x^2)^(1/2), p, k]
```

Numeric coefficients can be written directly adjacent to identifiers or parentheses (`2x`, `3Sin(x)`, `2(x + 1)`), while space-separated identifiers (`x y`) are never implicit multiplication.

### 2.2 Functions, Lambdas & Rewrite Rules Are One Construct (`=>`)

There is no separate `lambda`, `match`, or `Rule` type. Every function, closure, pattern matcher, and rewrite rule is built with `=>` (and multi-clause functions/rulesets are just standard `[ ... ]` lists of rules):

```cardinal
// Single-argument rule / lambda:
let square = x => x^2

// Multi-argument rule with an optional named parameter:
let linear = (x, m: 2, b: 0) => m * x + b

// Exported recursive multi-clause function (`fn` brings `Diff` into scope in its own RHS):
sym x
fn Diff = [
  (c, v)      => 0                               where IsSymbol(v) && FreeOf(c, v),
  (v, v)      => 1                               where IsSymbol(v),
  (u + w, v)  => Diff(u, v) + Diff(w, v)         where IsSymbol(v),
  (u * w, v)  => Diff(u, v) * w + u * Diff(w, v) where IsSymbol(v),
  (u^n, v)    => n * u^(n - 1) * Diff(u, v)      where IsSymbol(v) && IsInteger(n),
]

[square(5), linear(10, b: 3), Diff(x^3 + 4x, x)]
// => [25, 23, 4 + 3*x^2]
```

**Pinning outer variables (`^`) & AC rest patterns (`..rest`):**
* On the left-hand side of `=>`, a bare name (`a`, `u`) is a **fresh pattern wildcard**.
* Prefixing a name with `^` (`^x`) **pins** it to the outer lexical variable `x` (`Substitute(expr, ^x => 3)` requires pinned targets so forgetting `^` never wipes out `expr`!).
* Inside `+`, `*`, or `[...]` patterns, `..rest` matches zero or more remaining terms/elements:

```cardinal
sym x
let pythagorean = Sin(a)^2 + Cos(a)^2 + ..rest => 1 + rest
let simplified = Rewrite(10 + Sin(3x)^2 + Cos(3x)^2, pythagorean)
Substitute(simplified + x^2, ^x => 4)
// => 27
```

### 2.3 Strict Unary Pipes (`|`) & Flat `_` Partial Application

`lhs | rhs` **strictly calls `rhs(lhs)`**—it never secretly stuffs `lhs` into the first or last argument of a multi-argument call. To partially apply a multi-argument function in a pipeline, put `_` directly in the argument slot you want filled:

```cardinal
sym t
let poly = t^3 + 2t
poly | Substitute(_, ^t => 3) | Subtract(_, 1)
// => 32
```

> **Note:** `_` is intentionally flat (only valid as a direct argument of a call like `Drop(_, -10)`, or as an anonymous wildcard on the LHS of `=>`). Instead of nested placeholders like `Map(pairs, _[1]^2)`, write an explicit rule: `Map(pairs, p => p[1]^2)`.

### 2.4 Unified 1-Based Sequences (`List` & `Str`), `..`, `end`, and `Join`

Lists, tensors, and strings (`Str`, indexed by Unicode scalar values `char`) are **1-based** and share the **exact same sequence operations**—no `Take` vs. `StringTake` split:

```cardinal
let items = [10, 20, 30, 40, 50]
let word  = "αβγδε"

[
  [items[1], items[2..end-1], Take(items, -2), Reverse(items)],
  [word[1],  word[2..end-1],  Take(word, -2),  Reverse(word)],
]
// => [[10, [20, 30, 40], [40, 50], [50, 40, 30, 20, 10]], ["α", "βγδ", "δε", "εδγβα"]]
```

* **Inclusive ranges (`a..b`):** `1..5` evaluates to `[1, 2, 3, 4, 5]`; when `a > b`, both `a..b` and `s[a..b]` evaluate to empty (`[]` or `""`). Non-unit steps use `Range(a, b, step: s)`.
* **Same-head `Join` (zero auto-coercion):** `Join` concatenates `Str`s, `List`s, or `Expr`s that share the **same head**—never silently coercing numbers to strings. Use `Map(_, ToString)` when turning numbers into text:

```cardinal
sym f, a, b, c
[
  [0, 8, 9, 1] | Map(_, ToString) | Join,
  Join(["x", "y", "z"], separator: ", "),
  Join([1, 2], [3, 4]),
  Join(f(a, b), f(c)),
]
// => ["0891", "x, y, z", [1, 2, 3, 4], f(a, b, c)]
```

### 2.5 Exact `0` vs. Inexact `0.0` & the Numeric Tower

Cardinal keeps exact mathematics and floating-point approximation cleanly separated:
1. **Exact integers & rationals:** Arbitrary-size integers (`10^100`) and exact reduced rationals (`1 / 3 + 1 / 6 -> 1/2`).
2. **Exact symbolic constants & expressions:** `Pi`, `Exp(1)`, `Sqrt(2)`, `Sin(1)` stay exact until combined with a float or passed to `EvaluateFloat64` / `EvaluateBigFloat`.
3. **Strict `0` vs. `0.0`:** Exact `0` annihilates (`0 * x -> 0`), whereas inexact `0.0` preserves symbolic structure (`0.0 * x -> 0.0*x`) so underflow never silently deletes algebraic terms. Use `Chop(expr, tolerance: 1e-12)` when you want small residuals replaced by exact `0`:

```cardinal
sym x
[0 * x, 0.0 * x, Chop(1e-15 * x + 1.0)]
// => [0, 0.0*x, 1.0]
```

### 2.6 Dual Input & Output Forms (`InputForm` & `FullForm`)

Every symbolic expression and data value in Cardinal is an M-expression (`Head(arg1, ...)`): you can write operator sugar (`1/3 - 2x^2`) or canonical heads (`Add(Rational(1, 3), Multiply(-2, Power(x, 2)))`), and inspect either representation as a plain `Str` (with zero display-wrapper side effects):

```cardinal
sym x
let expr = 1/3 - 2x^2
[
  expr == Add(Rational(1, 3), Multiply(-2, Power(x, 2))),
  InputForm(expr),
  FullForm(expr),
]
// => [true, "1/3 - 2*x^2", "Add(Rational(1, 3), Multiply(-2, Power(x, 2)))"]
```

---

## 3. Arbitrary-Precision Computing & Base Digits

* **Float literals** with `<= 17` significant digits use hardware `f64` (`53` bits); literals with `> 17` digits parse losslessly into `BigFloat`.
* **`BigFloat(val, digits: d | bits: p)`** converts numbers or decimal strings (`BigFloat("0.1", digits: 50)`).
* **`EvaluateBigFloat(expr, digits: d | bits: p)`** evaluates `Pi` and exact subexpressions at `p + 32` guard bits before rounding to `p` bits. Combining floats of different precisions (`f64` at `53` bits and `BigFloat(p)`) succeeds cleanly at `min(p1, p2)`.
* **`RealDigits(x, length, base: 10, at: -1)`** extracts a flat list of digits (`[digits, exp]`): `at: -1` starts right after the decimal point (preserving leading fractional zeros), raising a `DomainError` if `length` exceeds the float's precision instead of fabricating noise.

```cardinal
// First 10 decimal digits after the decimal point of Exp(Pi * Sqrt(2011)):
EvaluateBigFloat(Exp(Pi * Sqrt(2011)), digits: 90)
  | RealDigits(_, 20, at: -1)
  | First
  | Drop(_, -10)
  | Map(_, ToString)
  | Join
// => "0891129268"
```

---

## 4. Vectors, Matrices & Functional Updates

All containers are immutable with copy-on-write backing (`SliceBuf` / `StridedBuf`). Rectangular nested lists pack automatically into strided tensors with $O(1)$ `Transpose`, `Reshape`, and submatrix slicing:

```cardinal
let h = Tabulate([3, 3], (i, j) => 1 / (i + j - 1))
let m = SymbolMatrix("a", [2, 3])
[h[2, 1..3], Transpose(m)[3, 1], SetPart(IdentityMatrix(2), [1, 2], 9)]
// => [[1/2, 1/3, 1/4], a_1_3, [[1, 9], [0, 1]]]
```

---

## 5. Coming from Wolfram, Python/SymPy, or Julia

| Task | Wolfram / Mathematica | Python (SymPy / mpmath) | Cardinal |
| :--- | :--- | :--- | :--- |
| Declare symbol | Implicit (any undefined name) | `x = sp.Symbol('x', positive=True)` | `sym x: Positive` |
| Lambda / rule | `x \|-> x^2` / `f[x_] := x^2` | `lambda x: x**2` | `x => x^2` / `fn F(x) => x^2` |
| Substitute `x = 3` | `expr /. x -> 3` | `expr.subs(x, 3)` | `Substitute(expr, ^x => 3)` |
| Fixpoint rewrite | `expr //. Sin[a_]^2 + Cos[a_]^2 :> 1` | Custom traversal | `Rewrite(expr, Sin(a)^2 + Cos(a)^2 + ..r => 1 + r)` |
| Table / comprehension | `Table[i^2, {i, 1, 5}]` (`HoldAll`) | `[i**2 for i in range(1, 6)]` | `Tabulate(5, i => i^2)` or `1..5 \| Map(_, i => i^2)` |
| 50-digit numeric eval | `N[Pi, 50]` | `mp.mp.dps = 50; +mp.pi` | `EvaluateBigFloat(Pi, digits: 50)` |
| Canonical tree form | `ToString[FullForm[expr]]` | `sp.srepr(expr)` | `FullForm(expr)` |
| Slice & drop last `k` | `Drop[xs, -k]` / `StringDrop[s, -k]` | `xs[:-k]` / `s[:-k]` (0-based) | `Drop(xs, -k)` or `xs[1..end-k]` (works on `List` & `Str`) |
| Symbolic conditional | `Piecewise[{{x, x >= 0}}, -x]` | `sp.Piecewise((x, x >= 0), (-x, True))` | `Piecewise([GreaterEqual(x, 0) => x, true => -x])` |
