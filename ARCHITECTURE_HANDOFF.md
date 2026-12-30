# Cardinal Language — Architectural Overview & Agent Handoff (v0.3)

**Project:** `cardinal` (Clean-Room Symbolic Computational Language)  
**Target Implementation:** Rust (`cardinal-core` library crate + CLI/LSP binaries)  
**Companion Artifact:** `SPEC.md` (Core Semantic Specification v0.3)  
**Current Project State:**
* **Stage 1** (`DagArena` & Canonicalizer): Complete.
* **Stage 2** (Unified `Rule`, `ListBuffer::RuleSet`, Named Args & Hoisted AC Rewriter): Implemented / finalizing against unified `=>` design.
* **Stage 2.5** (Windowed `SliceBuf`, Packed Strided Tensors & Eager List/Matrix Generators): **New additive milestone** before Stage 3 (Parser) & Stage 4 (Evaluator). Zero breaking migration required from v0.2!

---

## 1. Motivation: Why Build Cardinal?

The Wolfram Language (Mathematica) possesses three genuine superpowers for symbolic mathematics and exploratory modeling:
1. **Homoiconicity:** Everything—code, algebraic equations, lists, and structured data—is represented uniformly as an expression (`Head(arg1, arg2, ...)`).
2. **First-Class Structural & Algebraic Pattern Matching:** Native associative/commutative (AC) matching over arbitrary symbolic structures.
3. **Term Rewriting:** Expressive transformation of mathematical expressions via rule systems.

However, Wolfram carries 1988 design baggage that makes it brittle as a real software engineering language:
* **The "Typo = New Symbol" Trap:** `Sin[x]` vs. `Sni[x]` silently invents a new symbol `Sni` instead of failing at compile time.
* **Maddening Non-Standard Evaluation (`HoldAll` / `HoldFirst`):** Constructs like `Table`, `Do`, `For`, and `Plot` hold arguments unevaluated and inject magic localized scope, breaking basic functional abstraction (`expr = i^2; Table[expr, {i, 1, 5}]` fails without `Evaluate`/`With` hacks).
* **Silent Error Propagation:** Failed evaluations print a warning message and return the unevaluated input expression, quietly poisoning downstream calculations.
* **Write-Only Operator Soup:** Cryptic punctuation shortcuts (`/@`, `//@`, `@@@`, `/.`, `//.`, `#`, `&`) harm readability and maintainability.
* **Global Mutable State & Broken Modules:** Rules mutate global symbol definitions; `BeginPackage[]` and `$ContextPath` cause fragile namespace collisions.
* **Notebook-Bound Monolith:** Poor CLI startup/ergonomics, awkward POSIX/pipeline integration, and closed-source licensing.

**Goal of Cardinal:** Preserve Wolfram's three superpowers (homoiconicity, AC pattern matching, term rewriting) in a fast, open-source, CLI-first compiled/VM language with strict lexical scoping, **100% standard eager evaluation (using fast `=>` closures instead of `HoldAll`)**, typed error handling, modern modules, and zero global rule mutation.

---

## 2. Why Existing Open-Source Alternatives Fall Short

| System | Strengths | Why It Doesn't Replace Wolfram Cleanly |
| :--- | :--- | :--- |
| **SymPy (Python)** | Broadest open-source CAS math catalog; fast CLI startup; standard Python tooling. | **The Host-Language Seam:** Bolted onto Python. Constant friction between Python's `if`/`==`/`and` and SymPy's `Piecewise`/`Eq`/`And`. Pure Python ASTs are slow; lacks native ergonomic AC rewriting syntax. |
| **Symbolics.jl (Julia)** | Fast codegen; clean `SymbolicUtils.jl` rule engine; multiple dispatch allows symbolic values inside numerical Julia functions; strong SciML ecosystem. | **Host-Language Seam + JIT Latency:** Still hits host control-flow boundaries (`if x > 0` fails on symbolic `x`). Heavy Julia JIT startup latency makes short Unix CLI scripts sluggish. |
| **Lean 4** | Gold-standard native CLI speed, `lake` package manager, LSP support, macro system, and strict scoping. | **Theorem Prover, Not a CAS:** Designed to formally *verify proofs* via tactics, not perform exploratory algebraic computation. Better suited as an optional verification *target* emitted by Cardinal. |

**Core Takeaway:** Bolting symbolics onto an existing host language always leaks at control flow, equality, and pattern matching. Cardinal must be a **standalone language** with **zero impedance mismatch** between concrete programming and symbolic expression manipulation.

---

## 3. Clean-Room Language Design Principles (v0.3)

1. **Strict Lexical Scoping & Standard Eager Evaluation:** Undeclared identifiers are compile-time errors. Symbols are explicit values (`sym x, y: Real`). All library functions (`tabulate`, `nest_list`, `sum`, `plot`) evaluate arguments eagerly and use standard `=>` closures—no `HoldAll` non-standard evaluation anywhere.
2. **Complete Unification of Functions, Closures & Rewrite Rules (`=>`):**
   * `pattern => body (where guard)?` constructs a first-class **`Value::Rule`**. Simple lambdas (`x => x^2`) are 1-variable rules.
   * A standard **list of rules** (`[ pat1 => body1, pat2 => body2 ]`) *is* a multi-clause function / ruleset (`ListBuffer::RuleSet`).
   * `{ ... }` is strictly a sequential lexical code block.
   * **Direct call `f(x)` vs. Tree walk `rewrite(expr, f)`:** Direct calls evaluate at the root and raise `MatchError` on miss. `rewrite(expr, f)` walks the DAG transforming matches and leaving non-matches untouched.
3. **One User `List` Type Backing Vectors, Ragged Lists & Packed N-D Tensors:**
   * Users never fight separate `List` vs. `ndarray`/`Matrix` APIs. Internally, 1D lists use windowed copy-on-write `SliceBuf<T>` views, and rectangular nested lists transparently pack into cache-contiguous strided `StridedBuf<T>` tensors (`TensorInt`, `TensorFloat`, `TensorGeneric`).
4. **First-Class Named Arguments:** Functions and symbolic `ExprNode`s support named arguments (`tol: 1e-9`, `max_steps: 500`), canonically sorted on AST nodes so hash-consing stays $O(1)$.
5. **Clean Pattern Trees + Auto-Hoisted `where` Clauses:** Constraints live in `where` (`where is_sym(v) && is_int_lit(n)`), with single-slot predicates automatically hoisted onto `Bind` instructions for early AC pruning.
6. **Hard Errors & `Result<T, E>`:** Wrong arity, unknown keyword args, unmatched direct calls, or division by zero raise typed errors. Fallible math passes (`solve`, `integrate`, `rewrite_fixpoint`) return `Result<Value, Error>`.

---

## 4. Unifying Eager Programming & Symbolic Manipulation

### 4.1 Lexical Bindings (`let`, `sym`, `fn`)
* `let x = 5` binds an immutable value (non-recursive).
* `sym x: Real` allocates a fresh `SymId` and binds `Value::Sym(id)` to `x`.
* `fn name(a, b, opt: 1) => body` or `fn name = [ (p1, p2) => b1, ... ]` is lexical sugar for a **recursive** binding of a `Rule` or `List<Rule>`.

### 4.2 Eager Evaluation + Symbolic Lifting + HOAS
* Unified operators and math intrinsics (`+`, `*`, `^`, `sin`, `cos`, `exp`, `ln`) evaluate concrete inputs at native speed and lift symbolic inputs (`Sym` or `Expr`) into canonicalized DAG nodes.
* **Higher-Order Abstract Syntax (HOAS) for Dummy Variables:** Functions like `tabulate([3, 3], (i, j) => 1 / (i + j - 1))` pass concrete integers into closures, while symbolic operators like `Integrate(t => sin(t)^2, 0..pi)` or `Plot(t => cos(t), 0..2*pi)` can pass a fresh temporary `Value::Sym` into the closure—achieving clean dummy-variable ergonomics with 100% standard lexical scoping and zero `HoldAll` hacks.

### 4.3 Numeric Tower & Strict `0` vs. `0.0` Policy
* **Exact Tiers:** `Int` (`i64`, auto-promoting to `BigInt`) $\rightarrow$ reduced `Rational` (`1 / 3` stays exact `1/3`; `Rational(n, 1)` demotes to `Int(n)`) $\rightarrow$ Symbolic Exact (`sqrt(2)`, `pi`).
* **Inexact Tier:** `Float` (`f64`), contagious only when a float enters an expression (`1/2 + 0.5 -> 1.0`).
* **Strict `0` vs. `0.0`:** Exact `0` annihilates (`0 * x -> 0`). Inexact `0.0` preserves symbolic structure (`0.0 * x -> Mul(0.0, x)`). `chop(expr, tol: 1e-12)` explicitly prunes small floats to exact `0`.

---

## 5. Stage 2 Summary: Unified `Rule`, `ListBuffer::RuleSet` & AC Matcher

*(Reference summary of the unified Stage 2 engine architecture)*
* **`Value::Rule(RuleId)` & `ListBuffer::RuleSet`:** Single rules and lists of rules share a bytecode pattern VM (`MatchOp`) indexed by a `HeadId` discrimination tree.
* **Canonical `kwargs` on `ExprNode`:** Sorted `Box<[(KeyId, Value)]>` interned alongside positional `args`.
* **Pinning (`^ident`), Shadowing Lint & `subst` Guard:** Bare LHS identifiers bind slots; `^ident` matches outer scope values; `subst` rejects unpinned wildcard targets (`[x => 2]`) to prevent whole-expression collapse.
* **Auto-Hoisted `where` Predicates & Greedy AC Multiset Matching:** Single-slot `where` predicates (`is_sym`, `is_int_lit`, `free_of` via 64-bit `sym_bloom`) execute immediately on `Bind` before AC backtracking continues.

---

## 6. Stage 2.5 Blueprint: Windowed CoW Lists, Packed Tensors & Generators

Stage 2.5 upgrades `ListBuffer` in `cardinal-core` and adds the structural manipulation and generation primitives **without changing any Stage 1 or Stage 2 public semantics**.

### 6.1 `SliceBuf<T>` (Zero-Copy 1D Slicing & Compacting CoW)
Replace bare `Arc<Vec<T>>` in 1D `ListBuffer` variants with:

```rust
#[derive(Clone, Debug)]
pub struct SliceBuf<T> {
    pub data: Arc<Vec<T>>,
    pub offset: usize,
    pub len: usize,
}
```
* **$O(1)$ Slicing & Pattern Tails:** `xs[2..end]` and list pattern matching `[head, ..tail]` clone the `Arc` and adjust `(offset, len)` with zero heap allocation (eliminating $O(N^2)$ recursion overhead).
* **In-Place Tail Append:** When `offset + len == data.len()` and `Arc::strong_count(&data) == 1`, `Arc::make_mut(&mut data).push(v)` appends in amortized $O(1)$.
* **Compacting CoW on Mutation:** Mutating a shared buffer (`strong_count > 1`) or an interior sub-slice clones *only* `data[offset .. offset + len]` into a fresh `Vec` (`offset = 0`), ensuring small slices never pin giant parent allocations across mutations.

### 6.2 `StridedBuf<T>` (Transparent Packed N-D Tensors)
Add packed rectangular N-D variants (rank $\ge 2$) inside `ListBuffer`:

```rust
#[derive(Clone, Debug)]
pub struct StridedBuf<T> {
    pub data: Arc<Vec<T>>,
    pub offset: usize,
    pub shape: Vec<usize>,    // e.g. [rows, cols]
    pub strides: Vec<isize>,  // e.g. [cols as isize, 1] row-major, or [1, rows as isize] transposed
}

pub enum ListBuffer {
    DenseInt(SliceBuf<i64>),
    DenseFloat(SliceBuf<f64>),
    Generic(SliceBuf<Value>),
    RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>),
    TensorInt(StridedBuf<i64>),
    TensorFloat(StridedBuf<f64>),
    TensorGeneric(StridedBuf<Value>), // Rectangular symbolic/rational matrices!
}
```

#### Core Invariants for Ragged vs. Packed Interop:
1. **Packed Array Illusion:** A `[M, N]` `Tensor*` is semantically indistinguishable from a length-`M` `List` of length-`N` `List`s:
   * `len(M)` returns `M` (`shape[0]`).
   * `M[i]` (1-arg index on rank-2 contiguous row-major tensor) returns an $O(1)$ zero-copy 1D `SliceBuf` view of row `i`! (If non-contiguous/transposed, materializes the length-`N` row slice; for rank $> 2$, returns a rank $K-1$ `StridedBuf` sub-view in $O(1)$.)
   * `M[i, j]` (multi-indexing) computes `offset + (i-1)*strides[0] + (j-1)*strides[1]` directly in $O(1)$ on `Tensor*`, and chains `M[i][j]` sequentially on ragged `Generic` lists.
   * `M == N` and `total_cmp` compare logical structure so a packed `TensorInt` equals an identical nested `Generic` list.
2. **$O(1)$ Metadata Transforms:** `transpose(M)` reverses/permutes `shape` and `strides` in $O(1)$ with zero data copying. `reshape(M, new_shape)` updates `shape`/`strides` in $O(1)$ whenever the underlying buffer is contiguous.
3. **Automatic Packing & Ragged CoW Demotion:**
   * `make_list` (or an explicit/automatic packing check when elements are all `List`s of identical shape) packs rectangular rows into `TensorInt`, `TensorFloat`, or `TensorGeneric`.
   * If `set_part(M, [2], [1, 2, 3, 4, 5])` replaces a row of a `3x3` `TensorInt` with a length-5 list, `set_part` transparently demotes the outer container to a ragged `Generic` list (wrapping untouched contiguous rows as zero-copy `SliceBuf` views!).

### 6.3 Structural Processing & Eager Generators API
Implement as core methods on `DagArena` (exposed directly as stdlib intrinsics in Stage 4):
* **Generators (Single-Pass Pre-Allocated):**
  * `range(start, stop, step)` (`1..10`, `1..10..2` — inclusive endpoints matching 1-based math indexing) & `linspace(start, stop, n)`.
  * `tabulate(shape: &[usize], f)` — pre-allocates `shape.iter().product()` capacity; optimistically fills unboxed `i64`/`f64` based on element 1, promoting on the fly to `TensorGeneric`/`Generic` if a later element returns `Rational`/`Sym`/`Expr`.
  * `fill(shape, val)`, `zeros(shape)` (exact `0`), `ones(shape)` (exact `1`), `eye(n)`, `diag(v_or_mat, k)`.
  * `sym_vec(prefix, n, domain)` & `sym_mat(prefix, [m, n], domain)` — generates indexed symbolic vectors/matrices (`x_1`, `x_{1,1}`) directly into `Generic` / `TensorGeneric`.
  * `nest(f, x, n)`, `nest_list(f, x, n)`, `nest_while(f, x, cond, max_steps)`.
* **Restructuring & Traversal:**
  * `part(val, path)` & `set_part(val, path, new_val)` / `update_part(val, path, f)` — works uniformly across `List`, `Tensor*`, and `Expr` (re-interning `Expr` parents via `arena.app` to preserve canonicalization).
  * `flatten(list, max_depth: Option<usize>)` — two-pass exact-capacity allocation (`memcpy` fast-path when flattening homogeneous `DenseFloat`/`DenseInt`/`Tensor*`).
  * `flatten_head(expr, head)` — flattens nested occurrences of an arbitrary symbolic `HeadId`.
  * `map(list, f)` (top-level elements/rows) vs. `map_elements(list_or_tensor, f)` (leaf elements across arbitrary nesting/rank, running flat SIMD/slice loops on `Tensor*`).
  * `collect(expr_or_list, rule)` — `ExprId`-memoized DAG postorder extraction so deeply shared DAGs never cause exponential traversal blowup.

---

## 7. Debugging, Tracing, and Profiling Rewrite Rules

1. **Explicit Budgets & Cycle Diagnosis:** `RewriteBudget { max_steps, max_nodes, max_depth }`. Root `ExprId` cycle detection prints the exact minimal loop. Node blowup blames the rule with largest net `+size` delta.
2. **Scoped Subtree-Diff Tracing:** `TraceEvent { rule_id, before: ExprId, after: ExprId, depth }` ring buffer, formatted as colorized subtree diffs or JSONL.
3. **Rule Profiler:** Tracks per-rule **Attempts vs. Matches**, **AC Backtracks/Match**, **Time Share**, and **Net AST Size Delta**.

---

## 8. Implementation Roadmap

1. **Stage 1 — Core Value, Numeric Tower & Hash-Consed `DagArena` (DONE)**
2. **Stage 2 — Unified `Value::Rule`, `ListBuffer::RuleSet`, Named Args & Hoisted AC Rewriter (DONE / FINALIZING)**
3. **Stage 2.5 — Windowed `SliceBuf`, Packed Strided Tensors & Eager Generators (NEXT):**
   * Upgrade 1D `ListBuffer` variants to `SliceBuf<T>` (`O(1)` slicing & `[head, ..tail]` pattern matching + compacting CoW).
   * Add `StridedBuf<T>` (`TensorInt`, `TensorFloat`, `TensorGeneric`) with transparent `List`-of-`List` semantics, $O(1)$ `M[i, j]`, $O(1)$ `transpose`, and automatic ragged demotion on shape-changing `set_part`.
   * Implement `range`, `tabulate`, `zeros`/`ones`/`eye`/`diag`, `sym_vec`/`sym_mat`, `flatten`, `part`/`set_part`, `nest`/`nest_list`, and DAG-memoized `collect`.
   * *Acceptance test:* Generate a $3 \times 3$ exact rational Hilbert matrix and a $3 \times 3$ symbolic Vandermonde matrix via `tabulate`; verify $O(1)$ `transpose` and `M[2, 3]` lookup; slice row 1 as a zero-copy `SliceBuf`; verify `set_part(M, [2], [1, 2])` cleanly demotes to a ragged `Generic` list without copying row 1; verify `set_part` on an `Add`/`Mul` `Expr` re-canonicalizes properly.
4. **Stage 3 — Lexer (with `2x` Juxtaposition), Pratt Parser (with `a..b` & `M[i, j]`) & Lexical Scope/Pin Resolver:**
   * Parse EBNF v0.3 (`SPEC.md` §8). Enforce strict lexical scoping, resolve `^pin` slots, and emit `PatternShadowsSymbol` warnings.
5. **Stage 4 — Evaluator, Closures/Upvalues & Standard Combinators:**
   * Connect AST evaluation to `DagArena`, `call_callable`, and Stage 2.5 list/tensor intrinsics; wire up `{ ... }` sequential blocks, `|>` pipes, and `piecewise([...])`.
6. **Stage 5 — CLI, REPL, Rule Profiler & External Math Backends (`malachite`, `egg`, `faer`).**