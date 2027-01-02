# Cardinal Language — Core Semantic Specification (v0.4)

**Status:** Canonical v0.4 (Go-Style `PascalCase` Visibility, Dual `InputForm`/`FullForm`, Unified Rules, Windowed CoW Lists, Packed Tensors, Strict Unary Pipes, `_` Placeholders & Inclusive `..` Ranges)  
**Target Implementation:** Rust (`cardinal-core`)

---

## 1. Design Goals & Core Invariants

Cardinal is a clean-room symbolic computational language combining homoiconic expression manipulation, associative/commutative (AC) pattern matching, and deterministic term rewriting with strict software engineering guarantees.

1. **Strict Lexical Scoping & Zero `HoldAll` Magic:** Undeclared identifiers are compile-time errors (typos never silently invent new symbols). All library functions—including `Tabulate`, `NestList`, `Sum`, and `Plot`—use standard eager evaluation with lexical `=>` closures rather than Mathematica-style non-standard evaluation (`HoldAll`/`HoldFirst`).
2. **Case-Driven Visibility & Special Forms (`PascalCase` + `camelCase`):** Lowercase reserved keywords (`let`, `sym`, `fn`, `import`, `if`, `else`, `where`, `end`, `true`, `false`) denote compiler special forms. Every `PascalCase(...)` call is guaranteed to use standard eager evaluation. Following Go's convention, top-level bindings (`let`, `sym`, `fn`) whose identifier starts with an uppercase letter are module-exported (`ModuleEvalOutput::exports`); lowercase identifiers are module-private, and local variables, pattern slots, AST fields (`.head`, `.arguments`, `.keywordArguments`), and keyword arguments (`tolerance:`, `maxSteps:`, etc.) use `camelCase`.
3. **Zero Host-Language Seam:** Concrete numerical computation and symbolic algebraic manipulation share a single unified value representation, syntax, and `system` prelude namespace.
4. **Dual Input Equivalence & Lossless Output Forms:** Every sugar operator and literal has an equivalent canonical `PascalCase` head (`1 + 2` $\equiv$ `Add(1, 2)`, `1/3` $\equiv$ `Rational(1, 3)`, `[1, 2]` $\equiv$ `List(1, 2)`, `A[i, 1..end]` $\equiv$ `Index(A, i, Range(1, end))`). `InputForm(x)` emits readable, lossless parseable Cardinal syntax, while `FullForm(x)` emits zero-sugar canonical `Head(arg1, ...)` M-expressions.
5. **Unified Functions & Rules (`=>`):** Functions, lambdas, pattern-matching blocks, and rewrite rulesets are unified into a single first-class `Rule` construct (`pattern => body where guard`) and standard lists of rules (`[r1, r2, ...]`).
6. **Deterministic, Bounded Evaluation:** Automatic simplification (canonicalization) is strictly $O(k \log k)$ and guaranteed to terminate. Multi-step rewriting occurs only via explicit, budget-bounded passes.
7. **Hard Errors Over Silent Corruption:** Unmatched direct function calls, invalid domains, division by zero, and exceeded rewrite budgets produce typed errors or explicit `Result<T, E>` values.

---

## 2. Lexical Scoping, Visibility, Bindings & Unified `=>` Rules

All program identifiers are resolved lexically at compile time. There is no `pub` keyword: at module top level, any `let`, `sym`, or `fn` binding starting with an uppercase letter (`char::is_uppercase`) is exported (`exports`), while lowercase bindings remain private to the module. `import` is a reserved keyword (`CompileError::ImportNotSupportedYet` until multi-file modules land in Stage 6).

### 2.1 Non-Recursive Value Bindings (`let`)
```text
let x = expr
let GoldenRatio = (1 + Sqrt(5)) / 2
```
Evaluates `expr` eagerly (without `x` in scope on the RHS) and binds the resulting immutable `Value` to `x` in the current lexical block.

### 2.2 Symbolic Bindings (`sym`)
```text
sym x, y: Real, z: Positive, k: Integer
```
Allocates a fresh symbolic atom (`SymId`) with display name `"x"` and `Domain` metadata (`Complex` by default, or `Real`, `Positive`, `Integer`), binding `Value::Sym(SymId)` to `x` in the current lexical scope. Separate `sym x` declarations in distinct scopes produce distinct `SymId`s, and applying them (`f(x)`) produces distinct heads (`Contains` / `FreeOf` treat `f` as occurring in `f(x)`, while `Symbols(e)` returns only leaf `Sym` atoms). Where a head is given by name (`WithHead(e, "f")`), the first symbol declared with that name is used.

### 2.3 First-Class Rules (`=>`) & Lists of Rules (`[...]`)
There is no separate `rules` keyword, `match` keyword, or `|x|` closure syntax. Instead, `=>` is a fundamental right-associative binding operator producing a first-class `Value::Rule(RuleId)`:

```text
pattern => body (where guard)?
```

* **1-Argument Lambda / Single Rule (`RuleLhs::Unary`):** `x => x^2 + 1` or `Sin(2x) => 2 * Sin(x) * Cos(x) where IsSymbol(x)`.
* **Multi-Argument / Named-Option Rule (`RuleLhs::Tuple`):** Uses an argument tuple on the LHS:
  ```text
  (a, b, tolerance: 1e-9) => Abs(a - b) < tolerance
  ```
* **Multi-Clause Functions & Rulesets (`List` of `Rule`s):** A standard `[ ... ]` list whose elements are `Value::Rule` acts simultaneously as an indexable/composable 1-based `List` and a lazily compiled, discrimination-tree-indexed multi-clause partial function (`ListBuffer::RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>)`):
  ```text
  let pythagorean = [
    Sin(a)^2 + Cos(a)^2 => 1,
  ]
  ```

### 2.4 Recursive Function Bindings (`fn`)
`fn` is strict lexical sugar for a **recursive** binding (`FnSlotId`) of a single `Rule` or a `List` of `Rule`s, bringing `name` into scope inside the RHS (exported at top level when `PascalCase`):

```text
// Exported single-clause shorthand:
fn Wave(t, omega: 1.0, phase: 0.0) => Cos(omega * t + phase)

// Exported multi-clause recursive definition (RHS is a standard list of Rules):
fn Differentiate = [
  (c, v)      => 0                                               where IsSymbol(v) && FreeOf(c, v),
  (v, v)      => 1                                               where IsSymbol(v),
  (u + w, v)  => Differentiate(u, v) + Differentiate(w, v)       where IsSymbol(v),
  (u * w, v)  => Differentiate(u, v) * w + u * Differentiate(w, v) where IsSymbol(v),
  (u^n, v)    => n * u^(n - 1) * Differentiate(u, v)             where IsSymbol(v) && IsInteger(n),
]
```

### 2.5 Application Semantics: Direct Call vs. Tree Rewrite
A `Rule` or `List<Rule>` (`f`) supports two distinct invocation modes:
1. **Direct Call (`f(arg1, ..., key: val)` / `DagArena::call_callable`):** Attempts clauses sequentially (pre-filtered via discrimination-tree index) at the root argument tuple.
   * If a clause matches and its `where` guard evaluates to concrete `true`, evaluates and returns `body`.
   * If **no** clause matches, immediately raises `EvalError::MatchError` (or `ArityMismatch`, `UnknownKeywordArg`, `DuplicateKeywordArg`, `NotCallable`). Direct calls never silently return unevaluated inputs.
   * *(Note: Traditional `match expr { ... }` is simply `[ pat1 => rhs1, ... ](expr)`.)*
2. **Tree Traversal (`Rewrite(expr, f, ...)`):** Walks `expr` using the specified `RewriteStrategy` (`Once`, `BottomUp`, `TopDown`, `Fixpoint`). At each visited DAG node, attempts unary matching: matching nodes are replaced; non-matching nodes remain untouched.

### 2.6 Pattern Scope, Wildcards (`_`), Pinning (`^`), Rest (`..`), and Shadowing Safety
Inside the LHS of `=>` (`Pat`):
* **Anonymous Wildcard (`_` / `Pat::Any`):** Matches any single `Value` without allocating or binding a pattern slot.
* **Named Wildcard Slots (`Pat::Var`):** Any bare identifier `p` introduces a local pattern slot (`Slot`, up to `MAX_SLOTS = 32` per rule) scoped to that `=>` arm. Repeating `p` in the same LHS enforces structural/logical equality (`CheckEq`). Repeated terms and factors are merged as in expressions, so `u + u` matches as `2*u` and `u*u` as `u^2`. Canonical constructor heads (`Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Sqrt`, `Rational`, `BigFloat`, `List`, `Index`) lower in patterns identically to their operator forms. The arguments of `Equal`, `Unequal`, and `Agm` patterns match in either order (stored order first).
* **Pinned Outer Variables (`^ident` / `Pat::Pin`):** Prefixing an identifier with `^` resolves `ident` from the enclosing lexical scope and matches only values equal (`==`) to that outer binding.
* **Shadowing Diagnostic & `Substitute` Guard:**
  * If an unpinned pattern variable `x` on the LHS of `=>` shadows an in-scope `sym x`, the compiler emits a static warning (`PatternShadowsSymbol`) recommending `^x` (to match the outer symbol) or renaming the slot.
  * `Substitute(expr, ^x => 2, ^y => 5)` (or `Substitute(expr, [^x => 2])`) validates that every rule LHS is a concrete/pinned target (`Pat::is_concrete_subst_target`: `Pin`, `Lit`, or compound patterns thereof with zero unpinned wildcards), rejecting unpinned bare wildcards (`x => 2`) with `EvalError::UnpinnedSubstTarget`. `Substitute` is a single terminating pass and is not subject to `RewriteBudget`. It is simultaneous: rules match only nodes of the original `expr`, never a node rebuilt from substituted children.
* **Rest / Multiset Wildcards (`..name` or `..` / `Pat::Rest`):** Inside `Add`, `Multiply`, or `List` patterns, binds 0 or more remaining unmatched elements back into `Add` (identity `0`), `Multiply` (identity `1`), or `List` (an $O(1)$ zero-copy `SliceBuf` view when matching 1D `List` prefixes/suffixes, or a sub-`StridedBuf` row slice on packed tensors). At most **one** `..rest` pattern is permitted per AC or `List` node (`PatternCompileError::MultipleRestInNode`); using `..rest` under non-AC/non-List heads is rejected statically (`PatternCompileError::RestOutsideAcOrList`).
* **Auto-Hoisted `where` Guards:** Pattern trees remain free of inline `: Type` annotations. All type, domain, and relational constraints live in `where` (`IsNumber(x)`, `IsInteger(n)`, `IsRational(x)`, `IsFloat(x)`, `IsSymbol(v)`, `IsPositive(x)`, `IsReal(x)`, `Contains(e, v)`, `FreeOf(c, v)`). Top-level `&&` conjuncts are partitioned by the rule compiler into:
  1. **0-slot guards:** checked once before matching starts.
  2. **1-slot guards:** hoisted directly onto that slot's `Bind` instruction and AC multiset candidate checks to prune AC backtracking immediately.
  3. **Multi-slot guards:** bitmask-triggered as soon as their required slot mask is bound.

  Hoisting never changes the meaning of `a && b`: if `a` is false, an error raised while evaluating `b` is discarded and the clause simply does not match. A guard error is reported only when the pattern matches and every earlier conjunct passes.

---

## 3. Pipes (`|`), Placeholder Partial Application (`_`), Named Arguments & Juxtaposition

### 3.1 Strict Unary Pipe (`|`)
```text
lhs | rhs
```
* **Semantics:** Evaluates `lhs` and `rhs`, requires `rhs` to be a **unary callable** (a 1-argument `Rule`, a `List<Rule>`, a unary intrinsic/constructor, or a 1-hole `_`-desugared closure), and invokes `rhs(lhs)` directly.
* **No Implicit Argument Insertion:** Unlike Elixir `|>` or R pipes, `|` **never** implicitly inserts `lhs` as the first or last argument of a syntactic call expression. Multi-argument pipeline stages use explicit `_` partial application:
  ```text
  x | Sin | Exp
  expr | Differentiate(_, t) | Substitute(_, ^t => 0.5)
  ```
* **Precedence & Associativity:** Left-associative, binding tighter than `=>` and looser than `||`:
  `Postfix > ^ > Juxtaposition > Unary (-, !) > *, / > +, - > .. > Comparisons (==, !=, <, <=, >, >=) > && > || > | > =>`.

### 3.2 Placeholder Partial Application (`_`)
* **Call-Argument Desugaring:** Within a single call argument list (positional or keyword value slot), each direct `_` placeholder desugars **left-to-right** into a fresh synthetic parameter of an immediately enclosing `Rule`:
  * `f(_, b)` $\longrightarrow$ `__p1 => f(__p1, b)`
  * `f(_, _)` $\longrightarrow$ `(__p1, __p2) => f(__p1, __p2)`
  * `f(a, tolerance: _)` $\longrightarrow$ `__p1 => f(a, tolerance: __p1)`
* **Hard Compile Error on Nested or Bare `_`:**
  * A `_` appearing anywhere inside an argument expression of a call that already contains `_` is a **compile-time error** (e.g., `f(_, g(_))` and `pairs | Map(_, _[1]^2)` are rejected at compile time).
  * A bare `_` in expression position outside a direct call argument slot (e.g., `_ + 1`, `_[1]`) is likewise a **compile-time error**.
  * Diagnostics recommend introducing an explicit `p => ...` rule (e.g., `pairs | Map(_, p => p[1]^2)`), a `let` binding, or a separate helper function.
* **Pattern vs. Expression Disambiguation:** On the LHS of `=>` (pattern context), `_` denotes `Pat::Any` (wildcard match). In expression call arguments, `_` denotes placeholder partial application.

### 3.3 Named Arguments (Calls & Symbolic `ExprNode`s)
* **Function Parameters:** Any parameter in a multi-arg rule tuple `(a, b, tolerance: 1e-9)` with `: default_expr` is an optional named parameter (bindable positionally or by keyword `tolerance: 1e-6`). Required positional parameters cannot follow optional parameters (`PatternCompileError::PositionalParamAfterDefault`). Passing an undeclared or duplicate keyword raises `EvalError::UnknownKeywordArg` / `EvalError::DuplicateKeywordArg`.
* **Symbolic `ExprNode` Storage:** If a symbolic constructor or unevaluated head is called with keyword arguments (e.g., `Integrate(f(x), x, principalValue: true)`), keyword arguments (`KwargSpan`) are interned in **canonical sorted order by `KeyId`** alongside positional `ArgSpan` in `DagArena`. Thus `h(x, a: 1, b: 2)` and `h(x, b: 2, a: 1)` hash-cons to the exact same `ExprId`.

### 3.4 Safe Numeric Coefficient Juxtaposition
* In the lexer/parser, an integer or float literal immediately adjacent (with **no intervening whitespace**) to an identifier or `(` inserts multiplication: `2x` $\rightarrow$ `2 * x`, `3Sin(x)` $\rightarrow$ `3 * Sin(x)`, `2(x + 1)` $\rightarrow$ `2 * (x + 1)`, `2x^2` $\rightarrow$ `2 * (x^2)`.
* Whitespace-separated identifiers (`x y`) are **never** implicit multiplication.

---

## 4. Runtime Data Model, Dual Input/Output Forms, Lists/Tensors, Ranges & Numeric Tower

### 4.1 Unified `Value` Representation & `DagArena`
* **Compact `Copy` Handles (`Value`, 16 bytes in Stage 5):** `Int(i64)` and `Float(Float64)` inline fast paths alongside arena-interned `BigInt(BigIntId)`, `Rational(RatId)`, and `BigFloat(BigFloatId)` (`malachite`-backed), plus `Bool(bool)`, `Str(StrId)`, `Sym(SymId)`, `Expr(ExprId)`, `List(ListId)`, `Rule(RuleId)`, `Builtin(BuiltinId)`.
  * **Canonical Demotion Invariant:** To preserve $O(1)$ bit-exact `Eq`/`Hash` across `DagArena`, any integer within `i64::MIN..=i64::MAX` is canonically represented as `Value::Int(i64)` (`BigInt` holds only integers outside `i64`), and any reduced `Rational(p, q)` with `q == 1` demotes immediately to `Int(i64)` or `BigInt(BigIntId)`.
* **Hash-Consed Expressions (`Expr(ExprId)`):** Non-zero 32-bit index into `DagArena`, storing `head: HeadId`, contiguous `args: ArgSpan`, `KeyId`-sorted `kwargs: KwargSpan`, `depth: u16`, `size: u32`, `has_list: bool`, and a 64-bit symbol bloom filter (`sym_bloom: u64`) for $O(1)$ symbol-absence fast paths (`contains_sym` / `FreeOf`).
* **Dual Input Equivalence & Output Forms (`ToString`, `InputForm`, `FullForm`):**
  * **Canonical Head Constructors:** Every operator/sugar form has an identical `PascalCase` constructor: `Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Rational(p, q)`, `List(...)`, `Index(target, ...)`, `Range(start, stop, step: 1)`, `Piecewise(...)`, `Equal`, `Unequal`, `Less`, `LessEqual`, `Greater`, `GreaterEqual`, `BigFloat(...)`.
  * **Default Display (`ToString(x)` / CLI default `stdout`):** Human-friendly mathematical formatting—prints `Str` unquoted in `ToString` (quoted inside compound containers), formats `BigFloat(p)` to its natural $\lfloor p \log_{10} 2 \rfloor$ decimal digits, pretty-prints negative additive coefficients as `-` (`x - y` rather than `x + -1*y`, while preserving `0.0 + ...`) and exact negative integer exponents as `/` (`x/y`, `x/(y*z)`, `x/y/z`), and prints `Builtin` values by their `PascalCase` name.
  * **`InputForm(x) -> Str`:** Strictly lossless parseable Cardinal syntax—quotes `Str` with escapes, preserves exact `BigFloat` precision (`BigFloat("<decimal>", bits: p)` whenever bare decimal text would round-trip at a different bit precision or `Float(f64)`), pretty-prints `-` and `/` without altering branch-cut or `ExprId` structure, and formats pure declarative `Rule`s (`lhs => rhs where guard`).
  * **`FullForm(x) -> Str` (and `cardinal --full-form`):** Zero-sugar canonical M-expression syntax (`Add(x, Multiply(-1, y))`, `Multiply(x, Power(y, -1))`, `Rational(1, 3)`, `List(1, 2)`, `BigFloat("...", bits: p)`), exposing the exact internal `DagArena` representation. Compiler statements (`let`, `sym`, `fn`) are compile-time AST constructs and do not have a runtime `FullForm`.
* **Strings (`Str(StrId)` — Unified 1D Unicode Scalar Sequences):** Arena-interned immutable UTF-8 text backed by zero-copy `Arc<str>` windows (`StrEntry = { data: Arc<str>, byte_offset, byte_len, char_len, char_offsets: OnceLock<Box<[usize]>> }`):
  * **Unicode Scalar Values (`char`) & $O(1)$ ASCII Fast Path:** String length and 1-based positions count Unicode scalar values (`U+0000..U+10FFFF` excluding surrogates; `"π"` has length `1`). Pure ASCII strings (`byte_len == char_len`) execute `Length`, `s[i]`, and `s[a..b]` in $O(1)$ byte arithmetic with zero extra metadata; non-ASCII strings lazily populate `char_offsets` once on first non-trivial index/slice for $O(1)$ amortized random access while preserving $O(1)$ `StrId` equality (`a == b`). String literals support `\u{HEX}` Unicode scalar escapes in addition to `\"`, `\\`, `\n`, `\r`, `\t`, `\0`.
  * **Length-1 `Str` Elements:** Indexing a single character `s[i]` returns a length-1 `Str` (no separate `Char` type, keeping `'` free for mathematical notation).
* **Lists & Packed Tensors (`List(ListId)`):** Copy-on-write (`Arc`) containers with **one unified `List` user type** covering 1D vectors, ragged nested lists, rulesets, and rectangular N-D matrices/tensors (`ListBuffer`):
  * **1D Windowed Buffers (`SliceBuf<T> = { data: Arc<Vec<T>>, offset, len }`):**
    * `DenseInt(SliceBuf<i64>)` & `DenseFloat(SliceBuf<f64>)` for unboxed hardware numeric vectors (`BigInt`, `Rational`, and `BigFloat` elements use `Generic`).
    * `RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>)` for indexable, zero-copy-sliceable rule lists.
    * `Generic(SliceBuf<Value>)` for heterogeneous, arbitrary-precision, symbolic, or ragged nested lists.
  * **Packed N-D Strided Buffers (`StridedBuf<T> = { data: Arc<Vec<T>>, offset, shape, strides }`, rank $\ge 2$):**
    * `TensorInt(StridedBuf<i64>)`, `TensorFloat(StridedBuf<f64>)`, and `TensorGeneric(StridedBuf<Value>)` (e.g., symbolic Jacobians, exact `BigInt`/`Rational` matrices, `BigFloat` matrices, or mixed `Int`/`Float` rows so exact `0` vs. inexact `0.0` is strictly preserved).
    * **Semantic Transparency:** A `Tensor*` of shape `[M, N]` behaves identically to a length-`M` `List` of length-`N` `List`s (`NodeView` / `LogicalVal`). Row access `M[i]` returns an $O(1)$ zero-copy `SliceBuf` view when row-contiguous (and a rank $K-1$ `StridedBuf` view for rank $> 2$); `Transpose(M)` and `PermuteAxes(M, axes)` permute `shape` and `strides` in $O(1)$ without copying data. Mutating a row to a non-matching shape via `SetPart` automatically demotes the outer container to a ragged `Generic` list via CoW, wrapping untouched rows as zero-copy `SliceBuf` views.

### 4.2 Inclusive Ranges (`..`), `end`, Indexing & Slicing (1-Based)
* **Inclusive Range Operator (`a..b`):**
  * **1-Based Inclusive Bounds:** `1..5` evaluates to `[1, 2, 3, 4, 5]`; if `a > b`, `a..b` evaluates to `[]`.
  * **Precedence:** Non-associative binary operator binding **looser than `+` and `-`** and tighter than comparisons (`==`, `<`, etc.), so `(i+1)..(n-1)` / `i + 1 .. n - 1` and `xs[2..end-1]` parse cleanly without extra parentheses.
  * **Non-Unit / Rational / Float Steps:** Chained `a..b..c` is not valid syntax; non-unit, negative, rational, or floating-point steps use `Range(start, stop, step: s)`. With inexact operands, `stop` is included (as exactly `stop`) when it is reached up to rounding error, so `Range(0.0, 0.3, step: 0.1)` has 4 elements.
  * **Pattern Disambiguation:** Prefix `..` / `..ident` in pattern position (`[first, ..rest] => rest`, `a + ..rest => rest`) is lexically/syntactically distinct from binary `a..b` in expression and index positions.
* **Contextual `end` Keyword in `target[...]` and `Index(target, ...)`:**
  * Inside `target[idx_1, idx_2, ...]` or `Index(target, idx_1, idx_2, ...)`, `end` resolves to the 1-based length of `target` along the corresponding axis (`Length(xs)` for 1D `List` or `Str`; `Shape(M)[k]` for axis `k` of `M[...]`, e.g., `xs[end]`, `s[2..end-1]`, `M[2, 1..end]`).
* **1D & Multi-Dimensional Indexing / Slicing (`List` & `Str`):**
  * **Scalar Indexing:** `xs[1]` / `s[1]` is the first element / character; `M[i, j, ...]` computes the strided flat offset directly in $O(1)$ on packed `Tensor*`, and chains 1-based indexing sequentially (`M[i][j]`) on ragged `Generic` nested lists (including lists of strings such as `words[2, 1]`).
  * **Zero-Copy Range Slicing & Empty-Slice Rule:** In index position, `xs[a..b]`, `s[a..b]`, and `M[r1..r2, c1..c2]` lower directly via `IndexArg` / `index_with_end` to `SliceBuf` / `StrEntry` / `StridedBuf` sub-view slicing (`list_slice_1based_zero_copy`, `str_slice_1based_zero_copy`, `slice_nd`) in $O(1)$ without materializing an intermediate index vector (and direct `Range(a, b, step: s)` in `[...]` lowers to `IndexArg::SteppedRange`). Whenever `a > b` (e.g., `xs[2..end-1]` on length $\le 2$), `xs[a..b]` returns `[]` (or `""` on `Str`); whenever `a <= b`, `a < 1` or `b > len` raises `EvalError::OneBasedIndexOutOfBounds`. Symbolic bounds or targets (`xs[1..n]`, `s[i]`, `A[1..n, j]`, `v[2..end-1]`) lift cleanly to `HeadId::INDEX` / `HeadId::RANGE` / `HeadId::END` DAG nodes.
  * **Gather Slicing:** `xs[[3, 1, 3]]` and `s[[3, 1, 3]]` (`IndexSpec::Gather`) pick elements/characters at the specified 1-based integer index list.
* **Out-of-Bounds & Symbolic Lifting:** Concrete scalar indices `< 1` or `> len` raises `EvalError::OneBasedIndexOutOfBounds`. Symbolic targets or symbolic indices (`v[i]`, `A[i, j]`) lift to canonical `Index(v, i, ...)` DAG nodes (`HeadId::INDEX`).
* **Functional Structural Updates (`Part`, `SetPart`, `UpdatePart`):**
  * `SetPart(target, [i, j], val)` updates `List`/`Tensor` elements via compacting CoW (`Arc::make_mut` when uniquely owned at `offset == 0`; clones only the active window when shared or sub-sliced), updates single characters in `Str` (requiring a length-1 `Str` replacement), and updates `Expr` nodes by re-interning modified argument slices through `DagArena::app_with_kwargs` (preserving full canonicalization).
* **AST Inspection:** `e.head` (or `Head(e)`), `e.arguments` (or `Arguments(e)`, 1-based `List`), `e.keywordArguments` (or `KeywordArguments(e)`, 1-based `List` of `[key_str, val]` pairs), `WithHead(e, h)`, `Symbols(e)`.

### 4.3 List & Matrix Generators (Strictly Eager, Closure-Based)
No generator uses non-standard evaluation; all iteration variables are bound via standard `=>` rules/closures or HOAS (fresh `Sym` injection):
* **Ranges & Grids:** `a..b`, `Range(start, stop, step: 1)` (supporting `Int`, `Rational`, and `Float` steps, plus symbolic lifting when endpoints/step are symbolic), `LinearSpace(a, b, n)`, `LogSpace(a, b, n)`. Generated, padded or joined results are limited to 100,000,000 elements, and printed values and `ToString` results to 100,000,000 bytes (`EvalError::SizeLimitExceeded`).
* **Functional Tabulation (`Tabulate`):**
  * 1D: `Tabulate(n, i => expr)` $\rightarrow$ pre-allocates length `n`, optimistically filling unboxed `DenseInt` or `DenseFloat` and promoting on the fly to `Generic` if needed.
  * N-D: `Tabulate([m, n], (i, j) => expr)` $\rightarrow$ pre-allocates a flat `m * n` buffer in a single pass, packing into `TensorInt`, `TensorFloat`, or `TensorGeneric`.
* **Constant & Structural Builders:** `Fill(shape, val)`, `Zeros(shape)` (exact `0`), `Ones(shape)` (exact `1`), `IdentityMatrix(n)`, `Diagonal(v_or_mat, offset: 0)`.
* **Symbolic Array Builders:** `SymbolVector(prefix, n, domain?)` (`[x_1, ..., x_n]`) and `SymbolMatrix(prefix, [m, n], domain?)` (packed `TensorGeneric` of fresh parseable `SymId`s `x_i_j`).
* **Iterative, Sequence & Shape Combinators (Unified Across `List` & `Str`):**
  * 1D sequence operations work uniformly on both `List` and `Str` (with zero-copy slicing on both): `Length(x)`, `First(x)` (`x[1]`), `Last(x)` (`x[end]`), `Rest(x)` (`x[2..end]`), `Take(x, n)` (`n >= 0` first `n`; `n < 0` last `|n|`), `Drop(x, n)` (`n >= 0` drops first `n`; `n < 0` drops last `|n|`), `Reverse(x)`, `PadLeft(x, width, padding: ...)`, `PadRight(x, width, padding: ...)`, `Split(x, separator?)`, `Chunk(x, size, step?)`, `Zip`, `ZipWith`, `Map` (always returning a `List`), `Filter` (`List -> List`, `Str -> Str`), `Fold`, and `Scan`.
  * **Same-Head `Join` (No Auto-Coercion):** `Join(items_list, separator: ...)` (unary on a `List` of items) and `Join(x1, x2, ..., separator: ...)` (variadic, $\ge 2$ items) concatenate items strictly sharing the same head/type (`Str` $\rightarrow$ `Str`, `List` $\rightarrow$ `List`, `Expr(h)` $\rightarrow$ canonical `Expr(h)`), raising `TypeError` on atomic numbers or mismatched heads; optional `separator:` must share the same head.
  * **String Conversion & UTF-8 Bridge:** `ToString(x)` (identity on `Str`, `format_value` on other values), `InputForm(x)`, `FullForm(x)`, `Characters(s)` (`List` of length-1 `Str`s), `Bytes(s)` (`DenseInt` UTF-8 bytes `0..255`), `FromBytes(xs)` (validated UTF-8 `Str`), `Trim(s)` (zero-copy whitespace trim), plus predicates `IsString(x)` and `IsList(x)`.
  * **N-D & DAG Combinators:** `Nest(f, x, n)`, `NestList(f, x, n)`, `NestWhile(f, x, cond, maxSteps: 1000)`, `Flatten(xs, depth?)`, `FlattenHead(expr, head)`, `Reshape(xs, shape)`, `Transpose(xs)`, `PermuteAxes(xs, axes)`, `Outer`, `MapElements`, and `ExprId`-memoized DAG postorder `Collect(expr_or_list, rule)`.

### 4.4 Numeric Tower, Precision Tracking & Elementary Intrinsics

| Tier | Representation | Produced By | Promotion, Precision & Exactness Rules |
| :--- | :--- | :--- | :--- |
| **1. Integer** | `Int(i64)` fast path $\leftrightarrow$ `BigInt(BigIntId)` (`malachite::Integer`) | Arbitrary-length integer literals (`42`, `10^100`) | Exact; closed under `+`, `-`, `*`, and non-negative integer `^`. Seamless overflow promotion to `BigInt` and canonical demotion back to `Int(i64)`. |
| **2. Rational** | `Rational(RatId)` (`malachite::Rational`, $\gcd(\|p\|, q) = 1, q > 0$) | Exact integer division (`1 / 3` or `Rational(1, 3)`) | Exact; `q == 1` auto-demotes to `Int` / `BigInt`. Exact dyadic comparison against `Float` and `BigFloat`. |
| **3. Symbolic Exact** | `Expr` (`Pi`, `Sqrt(2)`, `CubeRoot(5)`, `Sin(1)`, `Agm(1, 2)`) | Constants & exact intrinsics | Exact; folds trivial exact identities (`Sin(0) -> 0`, `Cos(0) -> 1`, `Exp(0) -> 1`, `Ln(1) -> 0`, `CubeRoot(8) -> 2`, etc.); never coerced to float unless combined with an inexact float or passed to `EvaluateFloat64` / `EvaluateBigFloat`. |
| **4. Inexact Float** | Unified floating-point concept with bit-precision $p \ge 2$: `Float(Float64)` ($p = 53$ unboxed fast path) & `BigFloat(BigFloatId)` (`malachite::Float` at precision $p$) | Float literals, `BigFloat(...)`, `EvaluateFloat64(...)`, `EvaluateBigFloat(...)` | Contagious over exact tiers (`Exact` $\circ$ `Float(p)` $\rightarrow$ precision $p$); mixed precisions combine without error at $p_{\text{out}} = \min(p_1, p_2)$ under MPFR Nearest-Even rounding. |

* **Source Literal Precision:**
  * Decimal float literals with $\le 17$ significant digits construct hardware `Value::Float(Float64)` ($p = 53$). Nonzero literals outside the normal `Float64` range (`1e400`, `1e-400`) become `BigFloat(53)` rather than `inf` or `0.0`.
  * Decimal float literals with $> 17$ significant digits parse directly from source text into `Value::BigFloat` with $p = \lceil d \cdot \log_2(10) \rceil$ bits (never truncated through `f64`).
* **Model A Per-Value Precision Tracking (`MPFR` Nearest-Even + $\min(p_1, p_2)$):**
  * `Float(f64)` ($p = 53$) and `BigFloat(p)` represent one unified floating-point domain; combining any two floats of precisions $p_1, p_2$ succeeds without error at target precision $p_{\text{out}} = \min(p_1, p_2)$:
    * `BigFloat(100) + BigFloat(200)` $\rightarrow$ `BigFloat(100)` (rounded once to $100$ bits).
    * `Float(f64) + BigFloat(200)` $\rightarrow$ $p_{\text{out}} = \min(53, 200) = 53$ (`Float(f64)` when within normal IEEE-754 exponent range, or `BigFloat(53)` on extended exponents).
    * `Float(f64) + BigFloat(24)` $\rightarrow$ `BigFloat(24)`.
  * Exact operands (`Int`, `BigInt`, `Rational`) have infinite precision ($\min(\infty, p) = p$) and convert at precision $p$ without degrading `BigFloat(p)`. An exact operand outside the normal `Float64` range keeps its value (`1.0 / 10^(-400)` $\rightarrow$ `BigFloat(53)`, not `inf`).
  * Display-formatting a `BigFloat(p)` emits $\lfloor p \cdot \log_{10}(2) \rfloor$ significant decimal digits.
* **Arbitrary-Precision Constructors, Evaluators & Predicates:**
  * `BigFloat(val, bits: 256)` or `BigFloat(val, digits: 50)`: constructs a `BigFloat` at precision $p$ (where `digits: d` maps to $\lceil d \cdot \log_2(10) \rceil$ bits; `bits:` and `digits:` are mutually exclusive kwargs, defaulting to `bits: 256`) from any real number or decimal `Str` (`BigFloat("0.1", digits: 50)`).
  * `EvaluateBigFloat(expr, bits: 256)` or `EvaluateBigFloat(expr, digits: 50)`: walks `expr` evaluating exact constants (`Pi`) and exact subexpressions in `malachite::Float` using internal guard bits (`p + 32`) before rounding the final result to `p` (while respecting $\min(p_0, p)$ on already-inexact float leaves).
  * `EvaluateFloat64(expr)`: evaluates symbolic expressions to hardware `Float(f64)`.
  * `PrecisionBits(x)`: returns `53` for `Float(f64)` and `p` (`Int`) for `BigFloat(p)`.
  * Type predicates: `IsInteger` (`Int` or `BigInt`), `IsRational` (`Int`, `BigInt`, or `Rational`), `IsFloat` (`Float` or `BigFloat`), `IsNumber` (any concrete numeric tier).
* **Elementary Function Suite:**
  * Unary heads: `Abs`, `Sqrt`, `CubeRoot`, `Exp`, `Ln`, `Sin`, `Cos`, `Tan`, `ArcSin`, `ArcCos`, `ArcTan`, `Sinh`, `Cosh`, `Tanh`, `ArcSinh`, `ArcCosh`, `ArcTanh`.
  * Binary/variadic heads: `ArcTan2(y, x)`, `Agm(x, y)`, `Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Rational(p, q)`, plus `+`, `-`, `*`, `/`, `^`, and constant `Pi`.
  * All elementary heads evaluate concretely on `Float(f64)` and `BigFloat(p)` (raising `EvalError::DomainError` on invalid real domains such as `Ln(-1)` or `ArcSin(2)`), fold exact trivial identities, and lift symbolic/irrational exact inputs into canonical `Expr` nodes.
* **Integer-Part Rounding & Modular Arithmetic Heads:**
  * Unary rounding heads: `Floor(x)` ($\lfloor x \rfloor$), `Ceiling(x)` ($\lceil x \rceil$), `Truncate(x)` (toward $0$), `Round(x)` (round-half-to-even). Evaluate to exact integers (`Int` or `BigInt`) on all finite concrete numbers (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`), fold to `x` when `x` is a `Sym` declared `: Integer`, raise `DomainError` on `NaN`/`±inf`, and lift symbolically to canonical `Expr` nodes otherwise.
  * Binary modular heads:
    * `Mod(x, y)` $= x - y \cdot \lfloor x / y \rfloor$ (floored remainder, sign of $y$; e.g. `Mod(-7, 3) -> 2`, `Mod(-3.7, 1) -> 0.3`, `Mod(x, 1)` = unsigned fractional part for $x \ge 0$).
    * `Remainder(x, y)` $= x - y \cdot \text{Truncate}(x / y)$ (truncated remainder, sign of $x$; e.g. `Remainder(-7, 3) -> -1`, `Remainder(-3.7, 1) -> -0.7`, so `x == Truncate(x) + Remainder(x, 1)`).
    * Both raise `DivisionByZero` when $y = 0$ or $0.0$, preserve exactness on exact inputs, preserve $\min(p_x, p_y)$ precision on floats (computed via exact dyadic remainders to prevent catastrophic quotient loss), and lift symbolically on symbolic inputs.
* **Base Conversion & Digit Extraction (`RealDigits` & `FromDigits`):**
  * `RealDigits(x, length?, base: 10, at: ...)`: extracts base-$b$ ($b \ge 2$) digits of $|x|$ into `[digits, exp]`, where `digits` is always a flat `DenseInt` list (`0..base-1`) and $|x| \approx \sum_{i=1}^{k} d_i \, b^{\text{exp}-i}$.
    * `at: p` anchors the first returned digit at place $b^p$ (`exp = p + 1`); e.g. `RealDigits(v, N, at: -1)[1]` extracts the first $N$ fractional digits after the radix point (preserving leading zeros).
    * Non-terminating `Rational`s require explicit `length` (never returning nested cyclic sublists).
    * For a non-zero float of bit-precision $p$ ($D = \lfloor p \cdot \log_b(2) \rfloor$ significant base-$b$ digits, leading place $b^{\text{exp}-1}$), `RealDigits` rounds $|x|$ once to its $D$-digit base-$b$ significand and requires `last_place = start_place - length + 1 >= exp - D` (raising `DomainError` rather than fabricating `Indeterminate` or binary noise when precision is insufficient).
  * `FromDigits(spec, base: 10)`: reconstructs an exact `Int`/`BigInt` from a flat digit list `[d_1, ..., d_k]` ($\sum_{i=1}^k d_i b^{k-i}$) or an exact `Int`/`BigInt`/`Rational` from a `[digits, exp]` pair ($\sum_{i=1}^k d_i b^{\text{exp}-i}$).
* **Strict `0` vs. `0.0` Separation:** Exact `0` annihilates (`0 * x -> 0`, `x + 0 -> x`). Both `Float(0.0)` and `BigFloat(0.0, prec=p)` canonicalize `-0.0` to `+0.0` (and NaNs to a canonical quiet NaN per tier) and **never** annihilate symbols (`0.0 * x -> Multiply(0.0, x)`). `Chop(expr, tolerance: 1e-12)` replaces both `Float` and `BigFloat` values satisfying `|v| < tolerance` with exact `Int(0)` across expressions, lists, and packed tensors.
* **Division by Zero:** Division by literal `0` or inexact `0.0` (and `0 ^ 0`) raises `EvalError::DivisionByZero` / `EvalError::DomainError`.

---

## 5. Canonicalization Invariants (Auto-Simplification)

Runs automatically inside `DagArena` node construction in $O(k \log k)$ time:

1. **Operator Lowering:** `-a` / `Negate(a)` $\rightarrow$ `Multiply(-1, a)`; `a - b` / `Subtract(a, b)` $\rightarrow$ `Add(a, Multiply(-1, b))`; symbolic `a / b` / `Divide(a, b)` $\rightarrow$ `Multiply(a, Power(b, -1))`.
2. **Total Term Ordering (`DagArena::total_cmp`):** `Numbers` (by exact mathematical dyadic value; on equal mathematical values, strict tie-break `Exact < Float(f64) < BigFloat(ascending prec)`; `Float(NaN) < BigFloat(NaN)` last) `<` `Bool` `<` `Str` (lexicographically) `<` `Symbols` (by `SymId`) `<` `Expressions` (by `HeadId`, positional arity, keyword arity, sorted `KeyId`s, lexicographic `args`, then `kwargs` values) `<` `Lists` (lexicographically by logical elements, independent of backing `SliceBuf`/`StridedBuf` layout) `<` `Rules` (by `RuleId`) `<` `Builtins` (by `BuiltinId`).
3. **`Add([...])`:** Flatten nested `Add`; sum numeric constants (drop exact `0`, retain `0.0`); group `(coeff, base)` terms, sort by `base`, sum coefficients of equal bases (omit if exact `0`, reflattening if unit-coefficient unwrapping exposes `Add`); unwrap `Add([]) -> 0` and `Add([x]) -> x`.
4. **`Multiply([...])`:** Flatten nested `Multiply`; multiply numeric constants (return exact `0` immediately if any factor is exact `0`; drop exact `1`); group `(base, exp)` factors, sort by `base`, sum exponents via `Add(e1, e2)` (omit if exact `0`, unwrap `Power(b, 1) -> b`, reflattening if unwrapping exposes `Multiply`); unwrap `Multiply([]) -> 1` and `Multiply([x]) -> x`.
5. **`Power(base, exp)`:** Fold concrete numbers; `Power(x, 0) -> 1`; `Power(x, 1) -> x`; `Power(1, x) -> 1`; fold `Power(Power(x, a), b) -> Power(x, Multiply(a, b))` **iff** `b` is an exact integer OR (`x` is known `Positive` AND `a` is known real); fold a positive exact base with an exact rational root (`4^(1/2) -> 2`, `8^(2/3) -> 4`) (branch-cut safety: `(x^2)^(1/2)` does not collapse to `x` for general real/complex `x`).

---

## 6. Relations, Sequential Blocks & Branching

* **Sequential Code Blocks (`{ ... }`):** `{ stmt1; stmt2; final_expr }` is **strictly** a lexically scoped statement/expression block. It never denotes a set, dictionary, or ruleset.
* **Concrete Operators (`==`, `!=`, `<`, `<=`, `>`, `>=`) & `if`:**
  * `a == b` (`DagArena::logical_eq`) tests canonical structural/logical equality (`Bool`), preserving strict `0 != 0.0` separation while comparing packed `Tensor*` equal (`true`) to logically identical nested `Generic` lists.
  * `<`, `<=`, `>`, `>=` require concrete real numbers; symbolic inputs raise `EvalError::SymbolicConditionInConcreteBranch` / `TypeError`.
  * `if cond { a } else { b }`, `&&`, `||`, `!` require concrete `Bool`.
* **Symbolic Relations (`Equal`, `Unequal`, `Less`, `LessEqual`, `Greater`, `GreaterEqual`) & `Piecewise`:**
  * Explicit 2-arity constructors (e.g., `Equal(x^2 + 1, 0)`), folding to concrete `Bool` when both arguments are concrete numbers. `Equal` and `Unequal` also fold identical canonical values and distinct concrete values (`Bool`, `Str`, lists), comparing lists element by element; they stay symbolic while any deciding element is a symbol or an unevaluated expression (`Equal([Sqrt(2)*Sqrt(3)], [Sqrt(6)])`).
  * `Piecewise` takes a standard list of `guard => value` rules (evaluating inline branch RHS lazily in surface calls, and accepting flat `Piecewise(cond1, val1, ...)` arguments for canonical `FullForm` round-tripping):
    ```text
    let absX = Piecewise([
      GreaterEqual(x, 0) => x,
      true               => -x,
    ])
    ```

---

## 7. Bounded Rewriting & Observability

All multi-step rewrites accept a `Value::Rule` or `List<Rule>` and execute under explicit `RewriteBudget` bounds (`maxSteps`, `maxNodes`, `maxDepth`, defaulting in `cardinal-core` to `10_000` steps, `100_000` nodes, depth `512` and configurable via named options) plus optional `TraceFilter` and profiler flags (`RewriteConfig` / `RewriteReport`):
* `RewriteOnce(expr, rules)`
* `RewriteBottomUp(expr, rules, ...)` (iterative post-order worklist + per-pass `Value` memoization so shared DAG subgraphs are visited once; replacements are not re-walked within the same pass)
* `RewriteTopDown(expr, rules, ...)` (iterative pre-order worklist + per-pass `Value` memoization; once a node matches, its replacement is finalized without descending into it during the same pass)
* `RewriteFixpoint(expr, rules, ...)` / `Rewrite(expr, rules, ...)` -> `Result<Value, RewriteError>`
  * Tracks visited root values to halt immediately on cycles with `RewriteError::CycleDetected { cycle, formatted }` reporting the minimal loop.
  * Halts on DAG size/depth blowups with `RewriteError::NodeBudgetExceeded` / `DepthBudgetExceeded`, blaming the rule with the highest cumulative positive node-size growth (`blamed_rule`), or `StepBudgetExceeded`.
  * Supports scoped subtree-diff and JSONL `TraceEvent` emission plus per-rule `RuleProfileStats` (attempts, matches, AC backtracks, elapsed time share, average net AST size delta).

---

## 8. Surface Grammar (EBNF v0.4)

```ebnf
Module      := Stmt*
Stmt        := LetDecl | SymDecl | FnDecl | ImportDecl | ExprStmt
LetDecl     := "let" IDENT "=" Expr
SymDecl     := "sym" SymBind ("," SymBind)*
SymBind     := IDENT (":" IDENT)?
FnDecl      := "fn" IDENT (ParamTuple "=>" RuleBody | "=" Expr)
ImportDecl  := "import" ...                          (* reserved keyword for Stage 6 modules *)
RuleBody    := Expr ("where" OrExpr)?
ExprStmt    := Expr

Expr        := RuleExpr | PipeExpr
RuleExpr    := RuleLhs "=>" Expr ("where" OrExpr)?   (* right-associative; lowest precedence *)
RuleLhs     := ParamTuple | Pattern

PipeExpr    := OrExpr ("|" OrExpr)*                  (* left-associative strict unary pipe *)
OrExpr      := AndExpr ("||" AndExpr)*
AndExpr     := CmpExpr ("&&" AndExpr)*
CmpExpr     := RangeExpr (("==" | "!=" | "<" | "<=" | ">" | ">=") RangeExpr)?
RangeExpr   := AddExpr (".." AddExpr)?               (* inclusive 1-based `a..b`; looser than `+`/`-` *)
AddExpr     := MulExpr (("+" | "-") MulExpr)*
MulExpr     := UnaryExpr (("*" | "/") UnaryExpr)*
UnaryExpr   := ("-" | "!") UnaryExpr | JuxtExpr
JuxtExpr    := NUM_LIT_ADJACENT PowExpr              (* e.g. `2x^2 -> 2 * (x^2)`, `3(x+1)` without space *)
             | PowExpr
PowExpr     := PostfixExpr ("^" UnaryExpr)?          (* right-associative *)
PostfixExpr := Primary (CallSuffix | IndexSuffix | FieldSuffix)*

CallSuffix  := "(" ArgList? ")"
ArgList     := CallArg ("," CallArg)* ","?
CallVal     := "_"                                   (* partial-application slot; compile error if nested *)
             | Expr
CallArg     := (IDENT ":" CallVal) | CallVal         (* positional before named *)

IndexSuffix := "[" IndexArg ("," IndexArg)* ","? "]" (* 1D & multi-dim `xs[2..end-1]`, `M[i, 1..end]` *)
IndexArg    := Expr                                  (* `end` resolves to axis length inside `[...]` or `Index(...)` *)
FieldSuffix := "." IDENT

Primary     := NUMBER | STRING | "true" | "false"
             | "end"                                 (* valid only inside enclosing `[...]` or `Index(...)` *)
             | IDENT
             | "[" (Expr ("," Expr)* ","?)? "]"      (* list of values, matrices, or Rules *)
             | "if" Expr Block ("else" (IfExpr | Block))?
             | "(" Expr ")"
             | Block

Block       := "{" (Stmt (";" | NEWLINE))* Expr? "}"

ParamTuple  := "(" (Param ("," Param)* ","?)? ")"
Param       := Pattern (":" Expr)?                   (* pattern slot with optional default *)

Pattern     := AddPat
AddPat      := MulPat (("+" | "-") MulPat)*
MulPat      := UnaryPat (("*" | "/") UnaryPat)*
UnaryPat    := "-" UnaryPat | JuxtPat
JuxtPat     := NUM_LIT_ADJACENT PowPat               (* `2x^2` in pattern -> `2 * (x^2)` *)
             | PowPat
PowPat      := PrimaryPat ("^" UnaryPat)?
PrimaryPat  := "_"                                   (* `Pat::Any` anonymous single-value wildcard *)
             | "^" IDENT                             (* `Pat::Pin` pinned outer lexical binding *)
             | ".." IDENT?                           (* `Pat::Rest` AC / List rest slice binder *)
             | "end"                                 (* valid inside `Index(...)` patterns *)
             | IDENT ("(" PatList? ")")?
             | NUMBER | "true" | "false" | STRING
             | "[" PatList? "]"
             | "(" Pattern ")"
PatList     := PatArg ("," PatArg)* ","?
PatArg      := (IDENT ":" Pattern) | Pattern
```

---

## 9. One-Shot Command-Line Interface (`cardinal`)

Stage 5 provides a non-interactive, POSIX-friendly one-shot CLI binary (`cardinal`, recommended source extension `.cdl`):

* **Invocation Modes:**
  * `cardinal <path.cdl>`: Reads, compiles, and evaluates `<path.cdl>` as a `Module`.
  * `cardinal -e '<source>'` (or `--eval '<source>'`): Compiles and evaluates `<source>` as an inline `Module`.
  * `cardinal -` (or `cardinal` when `stdin` is non-TTY / piped): Reads source until EOF from `stdin` and evaluates as a `Module` (printing usage help when invoked with no arguments on an interactive TTY).
  * `cardinal --full-form ...`: Formats `last_value` on `stdout` using canonical zero-sugar `FullForm` instead of default human-readable formatting.
  * `cardinal --doc [topic]`: Prints the built-in documentation index, a category, or a specific operator/function reference.
* **Pure Output & Diagnostic Streams:**
  * **`stdout`:** Emits only `arena.format_value(val)` (or `arena.format_full_form(val)` under `--full-form`) followed by `\n` if the module's final statement produces `last_value = Some(val)`; emits nothing if empty or ending in a declaration (`let`/`sym`/`fn`) statement.
  * **`stderr`:** Emits `CompileWarning`s (e.g., `PatternShadowsSymbol`) and compile/runtime diagnostics formatted as `<source_name>:<line>:<col>: warning|error: <message>` with source line and caret underline.
* **Exit Codes:**
  * `0`: Successful compilation and evaluation.
  * `1`: Runtime evaluation or bounded rewrite error (`EvalError`, `RewriteError`, `PatternCompileError`).
  * `2`: Static compile error (`CompileError`) or invalid CLI invocation / unreadable file.
