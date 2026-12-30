# Cardinal Language — Architectural Overview & Agent Handoff (v0.4)

**Project:** `cardinal` (Clean-Room Symbolic Computational Language)  
**Target Implementation:** Rust (`cardinal-core` library crate + CLI/LSP binaries)  
**Companion Artifact:** `SPEC.md` (Core Semantic Specification v0.4)  
**Current Project State:**
* **Stage 1** (`DagArena`, Exact Numeric Tower & AC Canonicalizer — `src/lib.rs`): **Complete.**
* **Stage 2** (Unified `Value::Rule`, `ListBuffer::RuleSet`, Named Args, Auto-Hoisted AC Matcher & Bounded Rewriter — `src/pattern.rs`, `src/matcher.rs`, `src/rewrite.rs`): **Complete.**
* **Stage 2.5** (Windowed `SliceBuf`, Packed Strided `StridedBuf` Tensors, Eager Generators & v0.4 Runtime Foundations — `src/tensor.rs`, `src/builtin.rs`): **Complete.**
* **Stage 3** (Lexer with `2x` Juxtaposition, EBNF v0.4 Pratt Parser, Lexical Scope/`^pin` Resolver, `PatternShadowsSymbol` Diagnostics & Hygienic `_` Desugaring — `src/lexer.rs`, `src/ast.rs`, `src/parser.rs`, `src/resolve.rs`): **Complete.**
* **Stage 4** (AST/HIR Evaluator, Lexical Closures, First-Class Builtins, `piecewise` & Zero-Copy `index_with_end` Slicing — `src/eval.rs`): **Complete** (zero external dependencies; 33/33 unit & acceptance tests and `clippy -D warnings` passing in `< 1s`).
* **Stage 5 (Next):** CLI, REPL, LSP Diagnostics & External Math Backends (`BigInt` / `malachite`, `egg`, `faer`).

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

**Goal of Cardinal:** Preserve Wolfram's three superpowers (homoiconicity, AC pattern matching, term rewriting) in a fast, open-source, CLI-first compiled/VM language with strict lexical scoping, **100% standard eager evaluation (using fast `=>` closures instead of `HoldAll`)**, composable unary `|` pipelines, typed error handling, modern modules, and zero global rule mutation.

---

## 2. Why Existing Open-Source Alternatives Fall Short

| System | Strengths | Why It Doesn't Replace Wolfram Cleanly |
| :--- | :--- | :--- |
| **SymPy (Python)** | Broadest open-source CAS math catalog; fast CLI startup; standard Python tooling. | **The Host-Language Seam:** Bolted onto Python. Constant friction between Python's `if`/`==`/`and` and SymPy's `Piecewise`/`Eq`/`And`. Pure Python ASTs are slow; lacks native ergonomic AC rewriting syntax. |
| **Symbolics.jl (Julia)** | Fast codegen; clean `SymbolicUtils.jl` rule engine; multiple dispatch allows symbolic values inside numerical Julia functions; strong SciML ecosystem. | **Host-Language Seam + JIT Latency:** Still hits host control-flow boundaries (`if x > 0` fails on symbolic `x`). Heavy Julia JIT startup latency makes short Unix CLI scripts sluggish. |
| **Lean 4** | Gold-standard native CLI speed, `lake` package manager, LSP support, macro system, and strict scoping. | **Theorem Prover, Not a CAS:** Designed to formally *verify proofs* via tactics, not perform exploratory algebraic computation. Better suited as an optional verification *target* emitted by Cardinal. |

**Core Takeaway:** Bolting symbolics onto an existing host language always leaks at control flow, equality, and pattern matching. Cardinal must be a **standalone language** with **zero impedance mismatch** between concrete programming and symbolic expression manipulation.

---

## 3. Clean-Room Language Design Principles (v0.4)

1. **Strict Lexical Scoping & Standard Eager Evaluation:** Undeclared identifiers are compile-time errors. Symbols are explicit values (`sym x, y: Real`). All library functions (`tabulate`, `nest_list`, `sum`, `plot`) evaluate arguments eagerly and use standard `=>` closures—no `HoldAll` non-standard evaluation anywhere.
2. **Complete Unification of Functions, Closures & Rewrite Rules (`=>`):**
   * `pattern => body (where guard)?` constructs a first-class **`Value::Rule`**. Simple lambdas (`x => x^2`) are 1-variable rules.
   * A standard **list of rules** (`[ pat1 => body1, pat2 => body2 ]`) *is* a multi-clause function / ruleset (`ListBuffer::RuleSet`).
   * `{ ... }` is strictly a sequential lexical code block.
   * **Direct call `f(x)` vs. Tree walk `rewrite(expr, f)`:** Direct calls evaluate at the root and raise `MatchError` on miss. `rewrite(expr, f)` walks the DAG transforming matches and leaving non-matches untouched.
3. **Composable Strict Unary Pipes (`|`) & Flat Call Placeholders (`_`):**
   * `lhs | rhs` is strictly `rhs(lhs)`—no magic first- or last-argument insertion.
   * Multi-argument pipeline stages use explicit `_` partial application in call argument lists (`expr | diff(_, t) | subst(_, ^t => 0.5)`), while nested `_` (`map(_, _[1]^2)`) is a hard compile error so closures never degenerate into Wolfram `#`/`&` nesting soup.
4. **One User `List` Type Backing Vectors, Ragged Lists & Packed N-D Tensors:**
   * Users never fight separate `List` vs. `ndarray`/`Matrix` APIs. Internally, 1D lists use windowed copy-on-write `SliceBuf<T>` views, rectangular nested lists transparently pack into cache-contiguous strided `StridedBuf<T>` tensors (`TensorInt`, `TensorFloat`, `TensorGeneric`), and 1-based inclusive `a..b` ranges + `end` support zero-copy `xs[2..end-1]` slicing.
5. **First-Class Named Arguments:** Functions and symbolic `ExprNode`s support named arguments (`tol: 1e-9`, `max_steps: 500`), canonically sorted by `KeyId` on AST nodes so hash-consing stays $O(1)$.
6. **Clean Pattern Trees + Auto-Hoisted `where` Clauses:** Constraints live in `where` (`where is_sym(v) && is_int_lit(n)`), with single-slot predicates automatically hoisted onto `Bind` instructions and AC candidate loops for early pruning.
7. **Hard Errors & `Result<T, E>`:** Wrong arity, unknown keyword args, unmatched direct calls, or division by zero raise typed `EvalError`s. Fallible math passes (`solve`, `integrate`, `rewrite_fixpoint`) return `Result<Value, Error>`.

---

## 4. Unifying Eager Programming & Symbolic Manipulation

### 4.1 Lexical Bindings (`let`, `sym`, `fn`)
* `let x = 5` binds an immutable value (non-recursive).
* `sym x: Real` allocates a fresh `SymId` (`Domain::{Complex, Real, Positive, Integer}`) and binds `Value::Sym(id)` to `x`.
* `fn name(a, b, opt: 1) => body` or `fn name = [ (p1, p2) => b1, ... ]` is lexical sugar for a **recursive** binding (`FnSlotId`) of a `Rule` or `List<Rule>`.

### 4.2 Eager Evaluation + Symbolic Lifting + HOAS
* Unified operators and math intrinsics (`+`, `*`, `^`, `sin`, `cos`, `exp`, `ln`) evaluate concrete inputs at native speed and lift symbolic inputs (`Sym` or `Expr`) into canonicalized DAG nodes.
* **Higher-Order Abstract Syntax (HOAS) for Dummy Variables:** Functions like `tabulate([3, 3], (i, j) => 1 / (i + j - 1))` pass concrete integers into closures, while symbolic operators like `Integrate(t => sin(t)^2, 0..pi)` or `Plot(t => cos(t), 0..2*pi)` can pass a fresh temporary `Value::Sym` into the closure—achieving clean dummy-variable ergonomics with 100% standard lexical scoping and zero `HoldAll` hacks.

### 4.3 Numeric Tower & Strict `0` vs. `0.0` Policy
* **Exact Tiers (`src/lib.rs`):** `Int(i64)` $\rightarrow$ reduced `Rational { num: i128, den: i128 }` (`1 / 3` stays exact `1/3`; `den == 1` demotes to `Int(n)` when in `i64` range; exact dyadic `cmp_rational_f64` compares rationals and `f64` without precision loss) $\rightarrow$ Symbolic Exact (`sqrt(2)`, `pi`). Arbitrary-precision `BigInt` overflow promotion is slated for Stage 5.
* **Inexact Tier:** `Float(Float64)` (canonicalizing `-0.0` to `+0.0` and NaNs to a single quiet NaN bit pattern for bit-exact `Eq`/`Hash`), contagious only when a float enters an expression (`1/2 + 0.5 -> 1.0`).
* **Strict `0` vs. `0.0`:** Exact `0` annihilates (`0 * x -> 0`). Inexact `0.0` preserves symbolic structure (`0.0 * x -> Mul(0.0, x)`). `chop(expr, tol)` explicitly prunes floats with `|v| < tol` to exact `0` across DAGs, lists, and packed tensors.

---

## 5. Stage 1 & Stage 2 Summary: Verified `DagArena`, Unified `Rule` & AC Matcher

* **`DagArena` & Canonical `ExprNode` (`src/lib.rs`):**
  * Compact handles: `ExprId(NonZeroU32)`, `SymId(u32)`, `ListId(u32)`, `StrId(u32)`, `KeyId(u32)`, `RuleId(u32)`, `FnSlotId(u32)`, `HeadId(u16)` (`ADD`, `MUL`, `POW`, `EQ`..`GE`, `SIN`, `COS`, `EXP`, `LN`, `INDEX`, `LIST`, `FIRST_USER_HEAD = 64`).
  * `ExprNode { head, args: ArgSpan, kwargs: KwargSpan, depth: u16, size: u32, has_list: bool, sym_bloom: u64 }` backed by contiguous `args_pool` and `KeyId`-sorted `kwargs_pool` (zero heap allocation when `kwargs.len == 0`).
  * Stack-safe `DagArena::total_cmp` (`Numbers < Bool < Str < Symbols < Expressions < Lists < Rules`) and `DagArena::logical_eq` using zero-allocation `LogicalVal` cursors.
* **`Pat`, `RuleLhs`, `CompiledRule` & `ListBuffer::RuleSet` (`src/pattern.rs`, `src/matcher.rs`):**
  * `Pat::{Any, Var, Pin, Lit, Rest, App, List}`, `RuleLhs::{Unary(Pat), Tuple(Vec<Param>)}`, and `Rhs::{Lit, Var, FnRef, App, Call, List}` compiled into stack-register (`SlotValues = [Option<Value>; 32]`) `MatchOp` bytecode.
  * `CompiledRuleSet` indexes clauses by `RootKey` (`ExactHeadArity`, `VariadicHead`, `Any`), cached lazily via `OnceLock<Arc<CompiledRuleSet>>` inside `ListBuffer::RuleSet`.
* **Pinning (`^ident`), Shadowing Safety & `subst` Guard (`src/rewrite.rs`):**
  * Bare LHS identifiers bind fresh slots; `^ident` (`Pat::Pin`) matches outer bindings; `subst(expr, rules)` validates `RuleLhs::is_concrete_subst_target()` and rejects unpinned wildcards (`[x => 2]`) with `EvalError::UnpinnedSubstTarget`.
* **Auto-Hoisted `where` Predicates & Greedy AC Multiset Matching:**
  * `HoistedGuards` splits `&&` conjuncts into `zero_slot`, `per_slot` (run immediately on `Bind` and inside AC candidate loops), `multi_slot` (bitmask-triggered), and `root_custom`.
  * `AcPlan` binary-searches `GroundLit`, `GroundPin`, and already-bound `BoundVar` items on canonically sorted AC arguments, orders `Compound` subpatterns most-specific-first (gated by `HeadId` + `sym_bloom`), and prioritizes constrained `FreshVar` slots ahead of unconstrained wildcards.

---

## 6. Stage 2.5 Summary: Verified Windowed CoW Lists, Packed Tensors & Generators

Implemented in `src/tensor.rs` without breaking any Stage 1 or Stage 2 public semantics:

* **`SliceBuf<T>` (Zero-Copy 1D Views & Compacting CoW):**
  * `SliceBuf<T> { data: Arc<Vec<T>>, offset: usize, len: usize }` backs `DenseInt`, `DenseFloat`, `Generic`, and `RuleSet`.
  * $O(1)$ zero-copy slicing (`list_slice_1based_zero_copy` and list pattern rest `[head, ..tail]` in `MatchOp::BindListRest`), amortized $O(1)$ in-place tail `push` when uniquely owned at buffer end, and compacting CoW on shared/sub-slice mutation so small views never pin giant parent allocations.
* **`StridedBuf<T>` (Transparent Packed N-D Tensors):**
  * `StridedBuf<T> { data: Arc<Vec<T>>, offset: usize, shape: Vec<usize>, strides: Vec<isize> }` backs `TensorInt`, `TensorFloat`, and `TensorGeneric` (`rank >= 2`), stored in `ListEntry { buffer, sym_bloom, meta_cache: OnceLock<(u16, u32)> }` so zero-copy sub-views compute `(depth, size)` lazily on demand.
  * **Packed Array Illusion:** `M[i]` returns a zero-copy 1D `SliceBuf` view on rank-2 row-contiguous tensors (or rank $K-1$ `StridedBuf` view for rank $> 2$); `index_multi` (`M[i, j]`) resolves strided coordinates in $O(1)$; `slice_nd` (`IndexSpec::{Index, Range, SteppedRange, All, Gather}`) slices strided sub-views in $O(1)$; `transpose` and `permute_axes_1based` permute metadata in $O(1)$; `reshape` is $O(1)$ zero-copy whenever `is_contiguous()`.
  * **Automatic Packing & Ragged CoW Demotion:** `make_list` packs rectangular nested lists via `PackTier` (using `TensorGeneric` on mixed `Int`/`Float` tiers to preserve `0` vs. `0.0`), while shape-changing `set_part` transparently demotes axis 0 to `Generic` while wrapping untouched rows as zero-copy `SliceBuf` views.
* **Eager Generators & DAG Combinators:**
  * Single-pass optimistic unboxed accumulator (`ElementsAcc`) backing `tabulate` / `tabulate_1d` / `tabulate_callable`, `range` / `range_int`, `linspace`, `logspace`, `fill`, `zeros`, `ones`, `eye`, `diag`, `sym_vec`, `sym_mat`, `nest`, `nest_list`, `nest_while`, `part`, `set_part`, `update_part`, two-pass exact-capacity `flatten` (`memcpy` fast path), `flatten_head`, zero-copy strided `chunk`, `zip`, `zip_with`, `outer`, `map`, `map_elements`, `filter`, `fold`, `scan`, and `Value`-memoized postorder `collect`.

---

## 7. v0.4 Surface & Lowering Blueprint (Stages 3 & 4)

### 7.1 Strict Unary Pipe (`|`) & Placeholder (`_`) Desugaring
* **Operator Precedence:**
  `Postfix / Juxtaposition > ^ > Unary (-, !) > *, / > +, - > .. > Comparisons (==, !=, <, <=, >, >=) > && > || > | > =>`.
  * **Strict Unary Pipe (`lhs | rhs`):**
  * Lowers to `DagArena::pipe(lhs, rhs)` $\equiv$ `call_callable(rhs, &[lhs], &[])` (no implicit first- or last-argument insertion).
  * Raises `EvalError::NotCallable` / `EvalError::ArityMismatch` if `rhs` does not accept 1 positional argument.
  * First-class `Value::Builtin(BuiltinId)` (`src/builtin.rs`) unifies built-in heads (`sin`, `cos`, `exp`, `ln`, ...) and stdlib intrinsics (`range`, `tabulate`, `map`, `subst`, `rewrite`, ...) inside `call_callable`, so `x | sin | exp`, `map(xs, sin)`, and `expr | subst(_, ^t => 0.5)` work with zero special cases.
* **Call-Argument Placeholder (`_`) Desugaring:**
  * Within a single call's argument list, each direct `_` argument desugars left-to-right into a fresh parameter on an enclosing `Rule`:
    * `f(_, b)` $\rightarrow$ `__p1 => f(__p1, b)`
    * `f(_, _)` $\rightarrow$ `(__p1, __p2) => f(__p1, __p2)`
    * `f(a, tol: _)` $\rightarrow$ `__p1 => f(a, tol: __p1)`
  * **Compile Error on Nested or Non-Argument `_`:** Reject any `_` inside an argument expression of an already-`_`-containing call (e.g., `f(_, g(_))`, `pairs | map(_, _[1]^2)`) and any bare `_` in expression position outside a direct call argument slot (e.g., `_ + 1`, `_[1]`), emitting a compile-time diagnostic recommending an explicit `p => ...` closure, a `let` binding, or a nested helper call.
  * In pattern position (LHS of `=>`), `_` continues to lower to `Pat::Any`.

### 7.2 Inclusive Range Operator (`..`), `end` Slicing & `..rest` Disambiguation
* **Lexer / Pratt Parser Disambiguation:**
  * Lex `..` as a single `DotDot` token (replacing v0.3's chained `a..b..c` grammar).
  * In **pattern position** (`PrimaryPat`), prefix `..` (`..` or `..ident`) parses as `Pat::Rest(Option<String>)` (rest-slice / AC multiset binder, e.g., `[first, ..rest] => rest`).
  * In **expression and index position** (`RangeExpr`), infix `a..b` parses as a non-associative binary range with precedence **below `+`/`-`** and above comparisons (`(i+1)..(n-1)` and `2..end-1` require no extra parentheses).
  * Support contextual `end` inside `target[...]` index expressions, bound to the 1-based length of `target` along the active axis (`len(xs)` for 1D `xs[...]`; `shape(M)[k]` for axis `k` of `M[...]`).
* **Runtime & Zero-Copy CoW Lowering (Verified in `src/tensor.rs`):**
  * Standalone `a..b` evaluates via `DagArena::range_inclusive` (`1..5` $\rightarrow$ `[1, 2, 3, 4, 5]`; `a > b` $\rightarrow$ `[]`; symbolic `0..pi` $\rightarrow$ `Expr(Range(0, pi))`).
  * Inside `target[...]`, `IndexArg` + `DagArena::index_with_end` lower `a..b` directly to `list_slice_1based_zero_copy` / `slice_nd` (`a > b` $\rightarrow$ `[]`, `a <= b` strictly bounds-checked) and `range(a, b, step: s)` to `IndexArg::SteppedRange` ($O(1)$ strided tensor views), while lifting symbolic targets/bounds (`A[1..n, j]`, `v[2..end-1]`) to `HeadId::INDEX` / `HeadId::RANGE` / `HeadId::END`.
  * Non-unit, negative, rational, or floating-point step sequences route through `range(start, stop, step: ...)`.

### 7.3 Required v0.4 Verification Tests
* `x | sin | exp` and `expr | diff(_, t) | subst(_, ^t => 0.5)`.
* `pairs | map(_, p => p[1]^2)` passes; `pairs | map(_, _[1]^2)` fails at compile time with a clear nested/invalid-`_` diagnostic.
* `1..5` materializes `[1, 2, 3, 4, 5]`; `xs[2..end-1]` preserves `SliceBuf` `Arc` sharing (`Arc::ptr_eq`) without copying.
* `(i+1)..(n-1)` / `i + 1 .. n - 1` parses without extra parentheses; `[first, ..rest] => rest` remains unambiguous.

---

## 8. Debugging, Tracing, and Profiling Rewrite Rules

Implemented in `src/rewrite.rs`:
1. **Explicit Budgets & Cycle Diagnosis:** `RewriteBudget { max_steps, max_nodes, max_depth }`. Visited root tracking halts immediately on cycles with `RewriteError::CycleDetected { cycle: Vec<CycleStep>, formatted }` showing the minimal loop. Node/depth blowups report `blamed_rule` with the largest cumulative `+size` delta.
2. **Scoped Subtree-Diff Tracing:** `TraceEvent { step, depth, rule_id, before, after }` filtered by `TraceFilter`, formatted as indented subtree diffs (`format_diff`) or structured JSONL (`format_jsonl`).
3. **Rule Profiler:** `RuleProfileStats` tracks per-rule **Attempts**, **Matches**, **AC Backtracks**, **Time Share (`elapsed_ns`)**, and **Average Net AST Size Delta**, formatted via `RewriteReport::format_profile_table`.

---

## 9. Implementation Roadmap

1. **Stage 1 — Core `Value`, Exact Numeric Tower & Hash-Consed `DagArena` (DONE)**
2. **Stage 2 — Unified `Value::Rule`, `ListBuffer::RuleSet`, Named Args & Hoisted AC Rewriter (DONE)**
3. **Stage 2.5 — Windowed `SliceBuf`, Packed Strided Tensors & Eager Generators (DONE)**
4. **Stage 3 — Lexer (with `2x` Juxtaposition), Pratt Parser (EBNF v0.4) & Lexical Scope/Pin/`_` Resolver (DONE):**
   * Parses EBNF v0.4 (`SPEC.md` §8): strict unary `|`, binary `a..b` below `+`/`-`, contextual `end` in `[...]`, `..rest` in patterns, and `_` in call args vs. patterns (`src/lexer.rs`, `src/ast.rs`, `src/parser.rs`).
   * Desugars valid call-arg `_` left-to-right into hygienic synthetic `=>` parameters; rejects nested or misplaced `_` at compile time (`pairs | map(_, _[1]^2)`) (`src/resolve.rs`).
   * Enforces strict lexical scoping, resolves `^pin` slots and pattern heads, and emits `PatternShadowsSymbol` warnings.
5. **Stage 4 — AST Evaluator, First-Class Builtin Callables & Zero-Copy Slice Dispatch (DONE):**
   * Connects HIR/AST evaluation (`src/eval.rs`) to `DagArena`, `call_callable`, lexical closures/upvalues, dependent parameter defaults, `{ ... }` blocks, `|` pipes, and lazy/symbolic `piecewise([...])`.
   * Exposes unary intrinsics (`sin`, `exp`, `cos`, `ln`, `abs`, `sqrt`, `eval_f64`), predicates (`is_sym`, `free_of`, ...), user `sym` constructors, and stdlib generators/combinators (`range(start, stop, step: ...)`, `tabulate`, `map`, `subst`, ...) as first-class callables; lowers `xs[a..b]` + `end` directly to `list_slice_1based_zero_copy` / `slice_nd`.
6. **Stage 5 — CLI, REPL, LSP Diagnostics & External Math Backends (`BigInt` / `malachite`, `egg`, `faer`) (NEXT).**
