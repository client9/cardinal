# Cardinal Language — Core Semantic Specification (v0.4)

**Status:** Draft v0.4 (Unified Rules, Windowed CoW Lists, Packed Tensors, Strict Unary Pipes, `_` Placeholders & Inclusive `..` Ranges)  
**Target Implementation:** Rust (`cardinal-core`)

---

## 1. Design Goals & Core Invariants

Cardinal is a clean-room symbolic computational language combining homoiconic expression manipulation, associative/commutative (AC) pattern matching, and deterministic term rewriting with strict software engineering guarantees.

1. **Strict Lexical Scoping & Zero `HoldAll` Magic:** Undeclared identifiers are compile-time errors (typos never silently invent new symbols). All library functions—including `tabulate`, `nest_list`, `sum`, and `plot`—use standard eager evaluation with lexical `=>` closures rather than Mathematica-style non-standard evaluation (`HoldAll`/`HoldFirst`).
2. **Zero Host-Language Seam:** Concrete numerical computation and symbolic algebraic manipulation share a single unified value representation, syntax, and function namespace.
3. **Unified Functions & Rules (`=>`):** Functions, lambdas, pattern-matching blocks, and rewrite rulesets are unified into a single first-class `Rule` construct (`pattern => body where guard`) and standard lists of rules (`[r1, r2, ...]`).
4. **Deterministic, Bounded Evaluation:** Automatic simplification (canonicalization) is strictly $O(k \log k)$ and guaranteed to terminate. Multi-step rewriting occurs only via explicit, budget-bounded passes.
5. **Hard Errors Over Silent Corruption:** Unmatched direct function calls, invalid domains, division by zero, and exceeded rewrite budgets produce typed errors or explicit `Result<T, E>` values.

---

## 2. Lexical Scoping, Bindings & Unified `=>` Rules

All program identifiers are resolved lexically at compile time.

### 2.1 Non-Recursive Value Bindings (`let`)
```text
let x = expr
```
Evaluates `expr` eagerly (without `x` in scope on the RHS) and binds the resulting immutable `Value` to `x` in the current lexical block.

### 2.2 Symbolic Bindings (`sym`)
```text
sym x, y: Real, z: Positive, k: Integer
```
Allocates a fresh symbolic atom (`SymId`) with display name `"x"` and `Domain` metadata (`Complex` by default, or `Real`, `Positive`, `Integer`), binding `Value::Sym(SymId)` to `x` in the current lexical scope. Separate `sym x` declarations in distinct scopes produce distinct `SymId`s, and applying them (`f(x)`) produces distinct heads (`contains` / `free_of` treat `f` as occurring in `f(x)`, while `symbols(e)` returns only leaf `Sym` atoms). Where a head is given by name (`with_head(e, "f")`), the first symbol declared with that name is used.

### 2.3 First-Class Rules (`=>`) & Lists of Rules (`[...]`)
There is no separate `rules` keyword, `match` keyword, or `|x|` closure syntax. Instead, `=>` is a fundamental right-associative binding operator producing a first-class `Value::Rule(RuleId)`:

```text
pattern => body (where guard)?
```

* **1-Argument Lambda / Single Rule (`RuleLhs::Unary`):** `x => x^2 + 1` or `sin(2x) => 2 * sin(x) * cos(x) where is_sym(x)`.
* **Multi-Argument / Named-Option Rule (`RuleLhs::Tuple`):** Uses an argument tuple on the LHS:
  ```text
  (a, b, tol: 1e-9) => abs(a - b) < tol
  ```
* **Multi-Clause Functions & Rulesets (`List` of `Rule`s):** A standard `[ ... ]` list whose elements are `Value::Rule` acts simultaneously as an indexable/composable 1-based `List` and a lazily compiled, discrimination-tree-indexed multi-clause partial function (`ListBuffer::RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>)`):
  ```text
  let pythagorean = [
    sin(a)^2 + cos(a)^2 => 1,
  ]
  ```

### 2.4 Recursive Function Bindings (`fn`)
`fn` is strict lexical sugar for a **recursive** binding (`FnSlotId`) of a single `Rule` or a `List` of `Rule`s, bringing `name` into scope inside the RHS:

```text
// Single-clause shorthand:
pub fn wave(t, omega: 1.0, phase: 0.0) => cos(omega * t + phase)

// Multi-clause recursive definition (RHS is a standard list of Rules):
pub fn diff = [
  (c, v)      => 0                               where is_sym(v) && free_of(c, v),
  (v, v)      => 1                               where is_sym(v),
  (u + w, v)  => diff(u, v) + diff(w, v)         where is_sym(v),
  (u * w, v)  => diff(u, v) * w + u * diff(w, v) where is_sym(v),
  (u^n, v)    => n * u^(n - 1) * diff(u, v)      where is_sym(v) && is_int_lit(n),
]
```

### 2.5 Application Semantics: Direct Call vs. Tree Rewrite
A `Rule` or `List<Rule>` (`f`) supports two distinct invocation modes:
1. **Direct Call (`f(arg1, ..., key: val)` / `DagArena::call_callable`):** Attempts clauses sequentially (pre-filtered via discrimination-tree index) at the root argument tuple.
   * If a clause matches and its `where` guard evaluates to concrete `true`, evaluates and returns `body`.
   * If **no** clause matches, immediately raises `EvalError::MatchError` (or `ArityMismatch`, `UnknownKeywordArg`, `DuplicateKeywordArg`, `NotCallable`). Direct calls never silently return unevaluated inputs.
   * *(Note: Traditional `match expr { ... }` is simply `[ pat1 => rhs1, ... ](expr)`.)*
2. **Tree Traversal (`rewrite(expr, f, ...)`):** Walks `expr` using the specified `RewriteStrategy` (`Once`, `BottomUp`, `TopDown`, `Fixpoint`). At each visited DAG node, attempts unary matching: matching nodes are replaced; non-matching nodes remain untouched.

### 2.6 Pattern Scope, Wildcards (`_`), Pinning (`^`), Rest (`..`), and Shadowing Safety
Inside the LHS of `=>` (`Pat`):
* **Anonymous Wildcard (`_` / `Pat::Any`):** Matches any single `Value` without allocating or binding a pattern slot.
* **Named Wildcard Slots (`Pat::Var`):** Any bare identifier `p` introduces a local pattern slot (`Slot`, up to `MAX_SLOTS = 32` per rule) scoped to that `=>` arm. Repeating `p` in the same LHS enforces structural/logical equality (`CheckEq`). Repeated terms and factors are merged as in expressions, so `u + u` matches as `2*u` and `u*u` as `u^2`. The arguments of `Eq`, `Ne` and `agm` patterns match in either order (stored order first).
* **Pinned Outer Variables (`^ident` / `Pat::Pin`):** Prefixing an identifier with `^` resolves `ident` from the enclosing lexical scope and matches only values equal (`==`) to that outer binding.
* **Shadowing Diagnostic & `subst` Guard:**
  * If an unpinned pattern variable `x` on the LHS of `=>` shadows an in-scope `sym x`, the compiler emits a static warning (`PatternShadowsSymbol`) recommending `^x` (to match the outer symbol) or renaming the slot.
  * `subst(expr, ^x => 2, ^y => 5)` (or `subst(expr, [^x => 2])`) validates that every rule LHS is a concrete/pinned target (`Pat::is_concrete_subst_target`: `Pin`, `Lit`, or compound patterns thereof with zero unpinned wildcards), rejecting unpinned bare wildcards (`x => 2`) with `EvalError::UnpinnedSubstTarget`. `subst` is a single terminating pass and is not subject to `RewriteBudget`. It is simultaneous: rules match only nodes of the original `expr`, never a node rebuilt from substituted children.
* **Rest / Multiset Wildcards (`..name` or `..` / `Pat::Rest`):** Inside `Add`, `Mul`, or `List` patterns, binds 0 or more remaining unmatched elements back into `Add` (identity `0`), `Mul` (identity `1`), or `List` (an $O(1)$ zero-copy `SliceBuf` view when matching 1D `List` prefixes/suffixes, or a sub-`StridedBuf` row slice on packed tensors). At most **one** `..rest` pattern is permitted per AC or `List` node (`PatternCompileError::MultipleRestInNode`); using `..rest` under non-AC/non-List heads is rejected statically (`PatternCompileError::RestOutsideAcOrList`).
* **Auto-Hoisted `where` Guards:** Pattern trees remain free of inline `: Type` annotations. All type, domain, and relational constraints live in `where` (`is_number(x)`, `is_int_lit(n)` / `is_exact_int(n)`, `is_rational(x)`, `is_float(x)`, `is_sym(v)`, `is_positive(x)`, `is_real(x)`, `contains(e, v)`, `free_of(c, v)`). Top-level `&&` conjuncts are partitioned by the rule compiler into:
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
  x | sin | exp
  expr | diff(_, t) | subst(_, ^t => 0.5)
  ```
* **Precedence & Associativity:** Left-associative, binding tighter than `=>` and looser than `||`:
  `Postfix / Juxtaposition > ^ > Unary (-, !) > *, / > +, - > .. > Comparisons (==, !=, <, <=, >, >=) > && > || > | > =>`.

### 3.2 Placeholder Partial Application (`_`)
* **Call-Argument Desugaring:** Within a single call argument list (positional or keyword value slot), each direct `_` placeholder desugars **left-to-right** into a fresh synthetic parameter of an immediately enclosing `Rule`:
  * `f(_, b)` $\longrightarrow$ `__p1 => f(__p1, b)`
  * `f(_, _)` $\longrightarrow$ `(__p1, __p2) => f(__p1, __p2)`
  * `f(a, tol: _)` $\longrightarrow$ `__p1 => f(a, tol: __p1)`
* **Hard Compile Error on Nested or Bare `_`:**
  * A `_` appearing anywhere inside an argument expression of a call that already contains `_` is a **compile-time error** (e.g., `f(_, g(_))` and `pairs | map(_, _[1]^2)` are rejected at compile time).
  * A bare `_` in expression position outside a direct call argument slot (e.g., `_ + 1`, `_[1]`) is likewise a **compile-time error**.
  * Diagnostics recommend introducing an explicit `p => ...` rule (e.g., `pairs | map(_, p => p[1]^2)`), a `let` binding, or a separate helper function.
* **Pattern vs. Expression Disambiguation:** On the LHS of `=>` (pattern context), `_` denotes `Pat::Any` (wildcard match). In expression call arguments, `_` denotes placeholder partial application.

### 3.3 Named Arguments (Calls & Symbolic `ExprNode`s)
* **Function Parameters:** Any parameter in a multi-arg rule tuple `(a, b, tol: 1e-9)` with `: default_expr` is an optional named parameter (bindable positionally or by keyword `tol: 1e-6`). Required positional parameters cannot follow optional parameters (`PatternCompileError::PositionalParamAfterDefault`). Passing an undeclared or duplicate keyword raises `EvalError::UnknownKeywordArg` / `EvalError::DuplicateKeywordArg`.
* **Symbolic `ExprNode` Storage:** If a symbolic constructor or unevaluated head is called with keyword arguments (e.g., `integrate(f(x), x, principal_value: true)`), keyword arguments (`KwargSpan`) are interned in **canonical sorted order by `KeyId`** alongside positional `ArgSpan` in `DagArena`. Thus `h(x, a: 1, b: 2)` and `h(x, b: 2, a: 1)` hash-cons to the exact same `ExprId`.

### 3.4 Safe Numeric Coefficient Juxtaposition
* In the lexer/parser, an integer or float literal immediately adjacent (with **no intervening whitespace**) to an identifier or `(` inserts multiplication: `2x` $\rightarrow$ `2 * x`, `3sin(x)` $\rightarrow$ `3 * sin(x)`, `2(x + 1)` $\rightarrow$ `2 * (x + 1)`.
* Whitespace-separated identifiers (`x y`) are **never** implicit multiplication.

---

## 4. Runtime Data Model, Lists/Tensors, Ranges & Numeric Tower

### 4.1 Unified `Value` Representation & `DagArena`
* **Compact `Copy` Handles (`Value`, 16 bytes in Stage 5):** `Int(i64)` and `Float(Float64)` inline fast paths alongside arena-interned `BigInt(BigIntId)`, `Rational(RatId)`, and `BigFloat(BigFloatId)` (`malachite`-backed), plus `Bool(bool)`, `Str(StrId)`, `Sym(SymId)`, `Expr(ExprId)`, `List(ListId)`, `Rule(RuleId)`, `Builtin(BuiltinId)`.
  * **Canonical Demotion Invariant:** To preserve $O(1)$ bit-exact `Eq`/`Hash` across `DagArena`, any integer within `i64::MIN..=i64::MAX` is canonically represented as `Value::Int(i64)` (`BigInt` holds only integers outside `i64`), and any reduced `Rational(p, q)` with `q == 1` demotes immediately to `Int(i64)` or `BigInt(BigIntId)`.
* **Hash-Consed Expressions (`Expr(ExprId)`):** Non-zero 32-bit index into `DagArena`, storing `head: HeadId`, contiguous `args: ArgSpan`, `KeyId`-sorted `kwargs: KwargSpan`, `depth: u16`, `size: u32`, `has_list: bool`, and a 64-bit symbol bloom filter (`sym_bloom: u64`) for $O(1)$ symbol-absence fast paths (`contains_sym` / `free_of`).
* **Strings (`Str(StrId)` — Unified 1D Unicode Scalar Sequences):** Arena-interned immutable UTF-8 text backed by zero-copy `Arc<str>` windows (`StrEntry = { data: Arc<str>, byte_offset, byte_len, char_len, char_offsets: OnceLock<Box<[usize]>> }`):
  * **Unicode Scalar Values (`char`) & $O(1)$ ASCII Fast Path:** String length and 1-based positions count Unicode scalar values (`U+0000..U+10FFFF` excluding surrogates; `"π"` has length `1`). Pure ASCII strings (`byte_len == char_len`) execute `len`, `s[i]`, and `s[a..b]` in $O(1)$ byte arithmetic with zero extra metadata; non-ASCII strings lazily populate `char_offsets` once on first non-trivial index/slice for $O(1)$ amortized random access while preserving $O(1)$ `StrId` equality (`a == b`). String literals support `\u{HEX}` Unicode scalar escapes in addition to `\"`, `\\`, `\n`, `\r`, `\t`, `\0`.
  * **Length-1 `Str` Elements:** Indexing a single character `s[i]` returns a length-1 `Str` (no separate `Char` type, keeping `'` free for mathematical notation).
* **Lists & Packed Tensors (`List(ListId)`):** Copy-on-write (`Arc`) containers with **one unified `List` user type** covering 1D vectors, ragged nested lists, rulesets, and rectangular N-D matrices/tensors (`ListBuffer`):
  * **1D Windowed Buffers (`SliceBuf<T> = { data: Arc<Vec<T>>, offset, len }`):**
    * `DenseInt(SliceBuf<i64>)` & `DenseFloat(SliceBuf<f64>)` for unboxed hardware numeric vectors (`BigInt`, `Rational`, and `BigFloat` elements use `Generic`).
    * `RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>)` for indexable, zero-copy-sliceable rule lists.
    * `Generic(SliceBuf<Value>)` for heterogeneous, arbitrary-precision, symbolic, or ragged nested lists.
  * **Packed N-D Strided Buffers (`StridedBuf<T> = { data: Arc<Vec<T>>, offset, shape, strides }`, rank $\ge 2$):**
    * `TensorInt(StridedBuf<i64>)`, `TensorFloat(StridedBuf<f64>)`, and `TensorGeneric(StridedBuf<Value>)` (e.g., symbolic Jacobians, exact `BigInt`/`Rational` matrices, `BigFloat` matrices, or mixed `Int`/`Float` rows so exact `0` vs. inexact `0.0` is strictly preserved).
    * **Semantic Transparency:** A `Tensor*` of shape `[M, N]` behaves identically to a length-`M` `List` of length-`N` `List`s (`NodeView` / `LogicalVal`). Row access `M[i]` returns an $O(1)$ zero-copy `SliceBuf` view when row-contiguous (and a rank $K-1$ `StridedBuf` view for rank $> 2$); `transpose(M)` and `permute_axes(M, axes)` permute `shape` and `strides` in $O(1)$ without copying data. Mutating a row to a non-matching shape via `set_part` automatically demotes the outer container to a ragged `Generic` list via CoW, wrapping untouched rows as zero-copy `SliceBuf` views.

### 4.2 Inclusive Ranges (`..`), `end`, Indexing & Slicing (1-Based)
* **Inclusive Range Operator (`a..b`):**
  * **1-Based Inclusive Bounds:** `1..5` evaluates to `[1, 2, 3, 4, 5]`; if `a > b`, `a..b` evaluates to `[]`.
  * **Precedence:** Non-associative binary operator binding **looser than `+` and `-`** and tighter than comparisons (`==`, `<`, etc.), so `(i+1)..(n-1)` / `i + 1 .. n - 1` and `xs[2..end-1]` parse cleanly without extra parentheses.
  * **Non-Unit / Rational / Float Steps:** Chained `a..b..c` is not valid syntax; non-unit, negative, rational, or floating-point steps use `range(start, stop, step: s)`. With inexact operands, `stop` is included (as exactly `stop`) when it is reached up to rounding error, so `range(0.0, 0.3, step: 0.1)` has 4 elements.
  * **Pattern Disambiguation:** Prefix `..` / `..ident` in pattern position (`[first, ..rest] => rest`, `a + ..rest => rest`) is lexically/syntactically distinct from binary `a..b` in expression and index positions.
* **Contextual `end` Keyword in `target[...]`:**
  * Inside `target[idx_1, idx_2, ...]`, `end` resolves to the 1-based length of `target` along the corresponding axis (`len(xs)` for 1D `List` or `Str`; `shape(M)[k]` for axis `k` of `M[...]`, e.g., `xs[end]`, `s[2..end-1]`, `M[2, 1..end]`).
* **1D & Multi-Dimensional Indexing / Slicing (`List` & `Str`):**
  * **Scalar Indexing:** `xs[1]` / `s[1]` is the first element / character; `M[i, j, ...]` computes the strided flat offset directly in $O(1)$ on packed `Tensor*`, and chains 1-based indexing sequentially (`M[i][j]`) on ragged `Generic` nested lists (including lists of strings such as `words[2, 1]`).
  * **Zero-Copy Range Slicing & Empty-Slice Rule:** In index position, `xs[a..b]`, `s[a..b]`, and `M[r1..r2, c1..c2]` lower directly via `IndexArg` / `index_with_end` to `SliceBuf` / `StrEntry` / `StridedBuf` sub-view slicing (`list_slice_1based_zero_copy`, `str_slice_1based_zero_copy`, `slice_nd`) in $O(1)$ without materializing an intermediate index vector (and direct `range(a, b, step: s)` in `[...]` lowers to `IndexArg::SteppedRange`). Whenever `a > b` (e.g., `xs[2..end-1]` on length $\le 2$), `xs[a..b]` returns `[]` (or `""` on `Str`); whenever `a <= b`, `a < 1` or `b > len` raises `EvalError::OneBasedIndexOutOfBounds`. Symbolic bounds or targets (`xs[1..n]`, `s[i]`, `A[1..n, j]`, `v[2..end-1]`) lift cleanly to `HeadId::INDEX` / `HeadId::RANGE` / `HeadId::END` DAG nodes.
  * **Gather Slicing:** `xs[[3, 1, 3]]` and `s[[3, 1, 3]]` (`IndexSpec::Gather`) pick elements/characters at the specified 1-based integer index list.
* **Out-of-Bounds & Symbolic Lifting:** Concrete scalar indices `< 1` or `> len` raise `EvalError::OneBasedIndexOutOfBounds`. Symbolic targets or symbolic indices (`v[i]`, `A[i, j]`) lift to canonical `Index(v, i, ...)` DAG nodes (`HeadId::INDEX`).
* **Functional Structural Updates (`part`, `set_part`, `update_part`):**
  * `set_part(target, [i, j], val)` updates `List`/`Tensor` elements via compacting CoW (`Arc::make_mut` when uniquely owned at `offset == 0`; clones only the active window when shared or sub-sliced), updates single characters in `Str` (requiring a length-1 `Str` replacement), and updates `Expr` nodes by re-interning modified argument slices through `DagArena::app_with_kwargs` (preserving full canonicalization).
* **AST Inspection:** `e.head` (or `head(e)`), `e.args` (1-based `List`), `e.kwargs` (1-based `List` of `[key_str, val]` pairs), `with_head(e, h)`, `symbols(e)`.

### 4.3 List & Matrix Generators (Strictly Eager, Closure-Based)
No generator uses non-standard evaluation; all iteration variables are bound via standard `=>` rules/closures or HOAS (fresh `Sym` injection):
* **Ranges & Grids:** `a..b`, `range(start, stop, step: 1)` (supporting `Int`, `Rational`, and `Float` steps), `linspace(a, b, n)`, `logspace(a, b, n)`. Generated, padded or joined results are limited to 100,000,000 elements, and printed values and `to_str` results to 100,000,000 bytes (`EvalError::SizeLimitExceeded`).
* **Functional Tabulation (`tabulate`):**
  * 1D: `tabulate(n, i => expr)` $\rightarrow$ pre-allocates length `n`, optimistically filling unboxed `DenseInt` or `DenseFloat` and promoting on the fly to `Generic` if needed.
  * N-D: `tabulate([m, n], (i, j) => expr)` $\rightarrow$ pre-allocates a flat `m * n` buffer in a single pass, packing into `TensorInt`, `TensorFloat`, or `TensorGeneric`.
* **Constant & Structural Builders:** `fill(shape, val)`, `zeros(shape)` (exact `0`), `ones(shape)` (exact `1`), `eye(n)`, `diag(v_or_mat, k: 0)`.
* **Symbolic Array Builders:** `sym_vec(prefix, n, domain?)` (`[x_1, ..., x_n]`) and `sym_mat(prefix, [m, n], domain?)` (packed `TensorGeneric` of fresh `SymId`s `x_{i,j}`).
* **Iterative, Sequence & Shape Combinators (Unified Across `List` & `Str`):**
  * 1D sequence operations work uniformly on both `List` and `Str` (with zero-copy slicing on both): `len(x)`, `first(x)` (`x[1]`), `last(x)` (`x[end]`), `rest(x)` (`x[2..end]`), `take(x, n)` (`n >= 0` first `n`; `n < 0` last `|n|`), `drop(x, n)` (`n >= 0` drops first `n`; `n < 0` drops last `|n|`), `reverse(x)`, `pad_left(x, width, pad: ...)`, `pad_right(x, width, pad: ...)`, `split(x, sep?)`, `chunk(x, size, step?)`, `zip`, `zip_with`, `map` (always returning a `List`), `filter` (`List -> List`, `Str -> Str`), `fold`, and `scan`.
  * **Same-Head `join` (No Auto-Coercion):** `join(items_list, sep: ...)` (unary on a `List` of items) and `join(x1, x2, ..., sep: ...)` (variadic, $\ge 2$ items) concatenate items strictly sharing the same head/type (`Str` $\rightarrow$ `Str`, `List` $\rightarrow$ `List`, `Expr(h)` $\rightarrow$ canonical `Expr(h)`), raising `TypeError` on atomic numbers or mismatched heads; optional `sep:` must share the same head.
  * **String Conversion & UTF-8 Bridge:** `to_str(x)` (identity on `Str`, `format_value` on other values), `chars(s)` (`List` of length-1 `Str`s), `bytes(s)` (`DenseInt` UTF-8 bytes `0..255`), `from_bytes(xs)` (validated UTF-8 `Str`), `trim(s)` (zero-copy whitespace trim), plus predicates `is_str(x)` and `is_list(x)`.
  * **N-D & DAG Combinators:** `nest(f, x, n)`, `nest_list(f, x, n)`, `nest_while(f, x, cond, max_steps: 1000)`, `flatten(xs, depth?)`, `flatten_head(expr, head)`, `reshape(xs, shape)`, `transpose(xs)`, `permute_axes(xs, axes)`, `outer`, `map_elements`, and `ExprId`-memoized DAG postorder `collect(expr_or_list, rule)`.

### 4.4 Numeric Tower, Precision Tracking & Elementary Intrinsics

| Tier | Representation | Produced By | Promotion, Precision & Exactness Rules |
| :--- | :--- | :--- | :--- |
| **1. Integer** | `Int(i64)` fast path $\leftrightarrow$ `BigInt(BigIntId)` (`malachite::Integer`) | Arbitrary-length integer literals (`42`, `10^100`) | Exact; closed under `+`, `-`, `*`, and non-negative integer `^`. Seamless overflow promotion to `BigInt` and canonical demotion back to `Int(i64)`. |
| **2. Rational** | `Rational(RatId)` (`malachite::Rational`, $\gcd(\|p\|, q) = 1, q > 0$) | Exact integer division (`1 / 3`) | Exact; `q == 1` auto-demotes to `Int` / `BigInt`. Exact dyadic comparison against `Float` and `BigFloat`. |
| **3. Symbolic Exact** | `Expr` (`pi`, `sqrt(2)`, `cbrt(5)`, `sin(1)`, `agm(1, 2)`) | Constants & exact intrinsics | Exact; folds trivial exact identities (`sin(0) -> 0`, `cos(0) -> 1`, `exp(0) -> 1`, `ln(1) -> 0`, `cbrt(8) -> 2`, etc.); never coerced to float unless combined with an inexact float or passed to `eval_f64` / `eval_bf`. |
| **4. Inexact Float** | Unified floating-point concept with bit-precision $p \ge 2$: `Float(Float64)` ($p = 53$ unboxed fast path) & `BigFloat(BigFloatId)` (`malachite::Float` at precision $p$) | Float literals, `bf(...)`, `eval_f64(...)`, `eval_bf(...)` | Contagious over exact tiers (`Exact` $\circ$ `Float(p)` $\rightarrow$ precision $p$); mixed precisions combine without error at $p_{\text{out}} = \min(p_1, p_2)$ under MPFR Nearest-Even rounding. |

* **Source Literal Precision:**
  * Decimal float literals with $\le 17$ significant digits construct hardware `Value::Float(Float64)` ($p = 53$). Nonzero literals outside the normal `Float64` range (`1e400`, `1e-400`) become `BigFloat(53)` rather than `inf` or `0.0`.
  * Decimal float literals with $> 17$ significant digits parse directly from source text into `Value::BigFloat` with $p = \lceil d \cdot \log_2(10) \rceil$ bits (never truncated through `f64`).
* **Model A Per-Value Precision Tracking (`MPFR` Nearest-Even + $\min(p_1, p_2)$):**
  * `Float(f64)` ($p = 53$) and `BigFloat(p)` represent one unified floating-point domain; combining any two floats of precisions $p_1, p_2$ succeeds without error at target precision $p_{\text{out}} = \min(p_1, p_2)$:
    * `BigFloat(100) + BigFloat(200)` $\rightarrow$ `BigFloat(100)` (rounded once to $100$ bits).
    * `Float(f64) + BigFloat(200)` $\rightarrow$ $p_{\text{out}} = \min(53, 200) = 53$ (`Float(f64)` when within normal IEEE-754 exponent range, or `BigFloat(53)` on extended exponents).
    * `Float(f64) + BigFloat(24)` $\rightarrow$ `BigFloat(24)`.
  * Exact operands (`Int`, `BigInt`, `Rational`) have infinite precision ($\min(\infty, p) = p$) and convert at precision $p$ without degrading `BigFloat(p)`. An exact operand outside the normal `Float64` range keeps its value (`1.0 / 10^(-400)` $\rightarrow$ `BigFloat(53)`, not `inf`).
  * Formatting a `BigFloat(p)` emits $\lfloor p \cdot \log_{10}(2) \rfloor$ significant decimal digits.
* **Arbitrary-Precision Constructors, Evaluators & Predicates:**
  * `bf(val, bits: 256)` or `bf(val, digits: 50)`: constructs a `BigFloat` at precision $p$ (where `digits: d` maps to $\lceil d \cdot \log_2(10) \rceil$ bits; `bits:` and `digits:` are mutually exclusive kwargs, defaulting to `bits: 256`) from any real number or decimal `Str` (`bf("0.1", digits: 50)`).
  * `eval_bf(expr, bits: 256)` or `eval_bf(expr, digits: 50)`: walks `expr` evaluating exact constants (`pi`) and exact subexpressions in `malachite::Float` using internal guard bits (`p + 32`) before rounding the final result to `p` (while respecting $\min(p_0, p)$ on already-inexact float leaves).
  * `prec_bits(x)`: returns `53` for `Float(f64)` and `p` (`Int`) for `BigFloat(p)`.
  * Type predicates: `is_int_lit` / `is_exact_int` (`Int` or `BigInt`), `is_rational` (`Int`, `BigInt`, or `Rational`), `is_float` (`Float` or `BigFloat`), `is_number` (any concrete numeric tier).
* **Elementary Function Suite:**
  * Unary heads: `abs`, `sqrt`, `cbrt`, `exp`, `ln`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`.
  * Binary heads: `atan2(y, x)`, `agm(x, y)`, plus `+`, `-`, `*`, `/`, `^`, and constant `pi`.
  * All elementary heads evaluate concretely on `Float(f64)` and `BigFloat(p)` (raising `EvalError::DomainError` on invalid real domains such as `ln(-1)` or `asin(2)`), fold exact trivial identities, and lift symbolic/irrational exact inputs into canonical `Expr` nodes.
* **Integer-Part Rounding & Modular Arithmetic Heads:**
  * Unary rounding heads: `floor(x)` ($\lfloor x \rfloor$), `ceil(x)` ($\lceil x \rceil$), `trunc(x)` (toward $0$), `round(x)` (round-half-to-even). Evaluate to exact integers (`Int` or `BigInt`) on all finite concrete numbers (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`), fold to `x` when `x` is a `Sym` declared `: Integer`, raise `DomainError` on `NaN`/`±inf`, and lift symbolically to canonical `Expr` nodes otherwise.
  * Binary modular heads:
    * `mod(x, y)` $= x - y \cdot \lfloor x / y \rfloor$ (floored remainder, sign of $y$; e.g. `mod(-7, 3) -> 2`, `mod(-3.7, 1) -> 0.3`, `mod(x, 1)` = unsigned fractional part for $x \ge 0$).
    * `rem(x, y)` $= x - y \cdot \text{trunc}(x / y)$ (truncated remainder, sign of $x$; e.g. `rem(-7, 3) -> -1`, `rem(-3.7, 1) -> -0.7`, so `x == trunc(x) + rem(x, 1)`).
    * Both raise `DivisionByZero` when $y = 0$ or $0.0$, preserve exactness on exact inputs, preserve $\min(p_x, p_y)$ precision on floats (computed via exact dyadic remainders to prevent catastrophic quotient loss), and lift symbolically on symbolic inputs.
* **Base Conversion & Digit Extraction (`real_digits` & `from_digits`):**
  * `real_digits(x, len?, base: 10, at: ...)`: extracts base-$b$ ($b \ge 2$) digits of $|x|$ into `[digits, exp]`, where `digits` is always a flat `DenseInt` list (`0..base-1`) and $|x| \approx \sum_{i=1}^{k} d_i \, b^{\text{exp}-i}$.
    * `at: p` anchors the first returned digit at place $b^p$ (`exp = p + 1`); e.g. `real_digits(v, N, at: -1)[1]` extracts the first $N$ fractional digits after the radix point (preserving leading zeros).
    * Non-terminating `Rational`s require explicit `len` (never returning nested cyclic sublists).
    * For a non-zero float of bit-precision $p$ ($D = \lfloor p \cdot \log_b(2) \rfloor$ significant base-$b$ digits, leading place $b^{\text{exp}-1}$), `real_digits` rounds $|x|$ once to its $D$-digit base-$b$ significand and requires `last_place = start_place - len + 1 >= exp - D` (raising `DomainError` rather than fabricating `Indeterminate` or binary noise when precision is insufficient).
  * `from_digits(spec, base: 10)`: reconstructs an exact `Int`/`BigInt` from a flat digit list `[d_1, ..., d_k]` ($\sum_{i=1}^k d_i b^{k-i}$) or an exact `Int`/`BigInt`/`Rational` from a `[digits, exp]` pair ($\sum_{i=1}^k d_i b^{\text{exp}-i}$).
* **Strict `0` vs. `0.0` Separation:** Exact `0` annihilates (`0 * x -> 0`, `x + 0 -> x`). Both `Float(0.0)` and `BigFloat(0.0, prec=p)` canonicalize `-0.0` to `+0.0` (and NaNs to a canonical quiet NaN per tier) and **never** annihilate symbols (`0.0 * x -> Mul(0.0, x)`). `chop(expr, tol: 1e-12)` replaces both `Float` and `BigFloat` values satisfying `|v| < tol` with exact `Int(0)` across expressions, lists, and packed tensors.
* **Division by Zero:** Division by literal `0` or inexact `0.0` (and `0 ^ 0`) raises `EvalError::DivisionByZero` / `EvalError::DomainError`.

---

## 5. Canonicalization Invariants (Auto-Simplification)

Runs automatically inside `DagArena` node construction in $O(k \log k)$ time:

1. **Operator Lowering:** `-a` $\rightarrow$ `Mul(-1, a)`; `a - b` $\rightarrow$ `Add(a, Mul(-1, b))`; symbolic `a / b` $\rightarrow$ `Mul(a, Pow(b, -1))`.
2. **Total Term Ordering (`DagArena::total_cmp`):** `Numbers` (by exact mathematical dyadic value; on equal mathematical values, strict tie-break `Exact < Float(f64) < BigFloat(ascending prec)`; `Float(NaN) < BigFloat(NaN)` last) `<` `Bool` `<` `Str` (lexicographically) `<` `Symbols` (by `SymId`) `<` `Expressions` (by `HeadId`, positional arity, keyword arity, sorted `KeyId`s, lexicographic `args`, then `kwargs` values) `<` `Lists` (lexicographically by logical elements, independent of backing `SliceBuf`/`StridedBuf` layout) `<` `Rules` (by `RuleId`) `<` `Builtins` (by `BuiltinId`).
3. **`Add([...])`:** Flatten nested `Add`; sum numeric constants (drop exact `0`, retain `0.0`); group `(coeff, base)` terms, sort by `base`, sum coefficients of equal bases (omit if exact `0`, reflattening if unit-coefficient unwrapping exposes `Add`); unwrap `Add([]) -> 0` and `Add([x]) -> x`.
4. **`Mul([...])`:** Flatten nested `Mul`; multiply numeric constants (return exact `0` immediately if any factor is exact `0`; drop exact `1`); group `(base, exp)` factors, sort by `base`, sum exponents via `Add(e1, e2)` (omit if exact `0`, unwrap `Pow(b, 1) -> b`, reflattening if unwrapping exposes `Mul`); unwrap `Mul([]) -> 1` and `Mul([x]) -> x`.
5. **`Pow(base, exp)`:** Fold concrete numbers; `Pow(x, 0) -> 1`; `Pow(x, 1) -> x`; `Pow(1, x) -> 1`; fold `Pow(Pow(x, a), b) -> Pow(x, Mul(a, b))` **iff** `b` is an exact integer OR (`x` is known `Positive` AND `a` is known real); fold a positive exact base with an exact rational root (`4^(1/2) -> 2`, `8^(2/3) -> 4`) (branch-cut safety: `(x^2)^(1/2)` does not collapse to `x` for general real/complex `x`).

---

## 6. Relations, Sequential Blocks & Branching

* **Sequential Code Blocks (`{ ... }`):** `{ stmt1; stmt2; final_expr }` is **strictly** a lexically scoped statement/expression block. It never denotes a set, dictionary, or ruleset.
* **Concrete Operators (`==`, `!=`, `<`, `<=`, `>`, `>=`) & `if`:**
  * `a == b` (`DagArena::logical_eq`) tests canonical structural/logical equality (`Bool`), preserving strict `0 != 0.0` separation while comparing packed `Tensor*` equal (`true`) to logically identical nested `Generic` lists.
  * `<`, `<=`, `>`, `>=` require concrete real numbers; symbolic inputs raise `EvalError::SymbolicConditionInConcreteBranch` / `TypeError`.
  * `if cond { a } else { b }`, `&&`, `||`, `!` require concrete `Bool`.
* **Symbolic Relations (`Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge`) & `piecewise`:**
  * Explicit 2-arity constructors (e.g., `Eq(x^2 + 1, 0)`), folding to concrete `Bool` when both arguments are concrete numbers. `Eq` and `Ne` also fold identical canonical values and distinct concrete values (`Bool`, `Str`, lists), comparing lists element by element; they stay symbolic while any deciding element is a symbol or an unevaluated expression (`Eq([sqrt(2)*sqrt(3)], [sqrt(6)])`).
  * `piecewise` takes a standard list of `guard => value` rules:
    ```text
    let abs_x = piecewise([
      Ge(x, 0) => x,
      true     => -x,
    ])
    ```

---

## 7. Bounded Rewriting & Observability

All multi-step rewrites accept a `Value::Rule` or `List<Rule>` and execute under explicit `RewriteBudget` bounds (`max_steps`, `max_nodes`, `max_depth`, defaulting in `cardinal-core` to `10_000` steps, `100_000` nodes, depth `512` and configurable via named options) plus optional `TraceFilter` and profiler flags (`RewriteConfig` / `RewriteReport`):
* `rewrite_once(expr, rules)`
* `rewrite_bottom_up(expr, rules, ...)` (iterative post-order worklist + per-pass `Value` memoization so shared DAG subgraphs are visited once; replacements are not re-walked within the same pass)
* `rewrite_top_down(expr, rules, ...)` (iterative pre-order worklist + per-pass `Value` memoization; once a node matches, its replacement is finalized without descending into it during the same pass)
* `rewrite_fixpoint(expr, rules, ...)` / `rewrite(expr, rules, ...)` -> `Result<Value, RewriteError>`
  * Tracks visited root values to halt immediately on cycles with `RewriteError::CycleDetected { cycle, formatted }` reporting the minimal loop.
  * Halts on DAG size/depth blowups with `RewriteError::NodeBudgetExceeded` / `DepthBudgetExceeded`, blaming the rule with the highest cumulative positive node-size growth (`blamed_rule`), or `StepBudgetExceeded`.
  * Supports scoped subtree-diff and JSONL `TraceEvent` emission plus per-rule `RuleProfileStats` (attempts, matches, AC backtracks, elapsed time share, average net AST size delta).

---

## 8. Surface Grammar (EBNF v0.4)

```ebnf
Module      := Stmt*
Stmt        := LetDecl | SymDecl | FnDecl | ExprStmt
LetDecl     := "let" IDENT "=" Expr
SymDecl     := "sym" SymBind ("," SymBind)*
SymBind     := IDENT (":" IDENT)?
FnDecl      := "pub"? "fn" IDENT (ParamTuple "=>" RuleBody | "=" Expr)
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
UnaryExpr   := ("-" | "!") UnaryExpr | PowExpr
PowExpr     := JuxtExpr ("^" UnaryExpr)?             (* right-associative *)
JuxtExpr    := NUM_LIT_ADJACENT PostfixExpr          (* e.g. `2x`, `3(x+1)` without space *)
             | PostfixExpr
PostfixExpr := Primary (CallSuffix | IndexSuffix | FieldSuffix)*

CallSuffix  := "(" ArgList? ")"
ArgList     := CallArg ("," CallArg)* ","?
CallArg     := (IDENT ":" CallVal) | CallVal         (* positional before named *)
CallVal     := "_"                                   (* partial-application slot; compile error if nested *)
             | Expr

IndexSuffix := "[" IndexArg ("," IndexArg)* ","? "]" (* 1D & multi-dim `xs[2..end-1]`, `M[i, 1..end]` *)
IndexArg    := Expr                                  (* `end` resolves to axis length inside `[...]` *)
FieldSuffix := "." IDENT

Primary     := NUMBER | STRING | "true" | "false"
             | "end"                                 (* valid only inside enclosing IndexSuffix `[...]` *)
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
UnaryPat    := "-" UnaryPat | PowPat
PowPat      := PrimaryPat ("^" UnaryPat)?
PrimaryPat  := "_"                                   (* `Pat::Any` anonymous single-value wildcard *)
             | "^" IDENT                             (* `Pat::Pin` pinned outer lexical binding *)
             | ".." IDENT?                           (* `Pat::Rest` AC / List rest slice binder *)
             | NUM_LIT_ADJACENT PrimaryPat           (* `2x` in pattern -> `2 * x` *)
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
* **Pure Output & Diagnostic Streams:**
  * **`stdout`:** Emits only `arena.format_value(val)` followed by `\n` if the module's final statement produces `last_value = Some(val)`; emits nothing if empty or ending in a declaration/`Let`/`Sym`/`Fn` statement.
  * **`stderr`:** Emits `CompileWarning`s (e.g., `PatternShadowsSymbol`) and compile/runtime diagnostics formatted as `<source_name>:<line>:<col>: warning|error: <message>` with source line and caret underline.
* **Exit Codes:**
  * `0`: Successful compilation and evaluation.
  * `1`: Runtime evaluation or bounded rewrite error (`EvalError`, `RewriteError`, `PatternCompileError`).
  * `2`: Static compile error (`CompileError`) or invalid CLI invocation / unreadable file.
