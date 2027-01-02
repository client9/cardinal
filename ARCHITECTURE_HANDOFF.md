# Cardinal Language — Architectural Overview & Agent Handoff (v0.4)

**Project:** `cardinal` (Clean-Room Symbolic Computational Language)  
**Target Implementation:** Rust (`cardinal-core` library crate + CLI/LSP binaries)  
**Companion Artifact:** `SPEC.md` (Core Semantic Specification v0.4)  
**Current Project State:**
* **Stage 1** (`DagArena`, Exact Numeric Tower & AC Canonicalizer — `src/lib.rs`): **Complete.**
* **Stage 2** (Unified `Value::Rule`, `ListBuffer::RuleSet`, Named Args, Auto-Hoisted AC Matcher & Bounded Rewriter — `src/pattern.rs`, `src/matcher.rs`, `src/rewrite.rs`): **Complete.**
* **Stage 2.5** (Windowed `SliceBuf`, Packed Strided `StridedBuf` Tensors, Eager Generators & v0.4 Runtime Foundations — `src/tensor.rs`, `src/builtin.rs`): **Complete.**
* **Stage 3** (Lexer with `2x` Juxtaposition, EBNF v0.4 Pratt Parser, Go-Style `PascalCase` Visibility, Lexical Scope/`^pin` Resolver, `PatternShadowsSymbol` Diagnostics & Hygienic `_` Desugaring — `src/lexer.rs`, `src/ast.rs`, `src/parser.rs`, `src/resolve.rs`): **Complete.**
* **Stage 4** (AST/HIR Evaluator, Lexical Closures, First-Class `PascalCase` Builtins, Dual `InputForm`/`FullForm`, `Piecewise` & Zero-Copy `index_with_end` Slicing — `src/eval.rs`): **Complete.**
* **Stage 5** (One-Shot CLI `cardinal` with `--full-form` & `--doc`, and `malachite` Arbitrary-Precision Numeric Tower: `BigInt`, `Rational`, Model A `BigFloat` & Full Elementary Suite — `src/bignum.rs`, `src/bin/cardinal.rs`): **Complete.**
* **Stage 6+ (Next / Backlog):** Model C Certified Ball Arithmetic (`[mid ± rad]` inside `EvaluateBigFloat` + optional `Ball` values), Persistent REPL, Module `import` / `Result` / I/O, Multi-Error LSP, and `egg` / Linear Algebra (`faer` + exact Bareiss).

---

## 1. Motivation: Why Build Cardinal?

The Wolfram Language (Mathematica) possesses three genuine superpowers for symbolic mathematics and exploratory modeling:
1. **Homoiconicity of Expressions:** Algebraic equations, lists, and structured symbolic data are represented uniformly as canonical expressions (`Head(arg1, arg2, ...)`).
2. **First-Class Structural & Algebraic Pattern Matching:** Native associative/commutative (AC) matching over arbitrary symbolic structures.
3. **Term Rewriting:** Expressive transformation of mathematical expressions via rule systems.

However, Wolfram carries 1988 design baggage that makes it brittle as a real software engineering language:
* **The "Typo = New Symbol" Trap:** `Sin[x]` vs. `Sni[x]` silently invents a new symbol `Sni` instead of failing at compile time.
* **Maddening Non-Standard Evaluation (`HoldAll` / `HoldFirst`):** Constructs like `Table`, `Do`, `For`, and `Plot` hold arguments unevaluated and inject magic localized scope via an invisible global attribute table, breaking basic functional abstraction (`expr = i^2; Table[expr, {i, 1, 5}]` fails without `Evaluate`/`With` hacks).
* **Silent Error Propagation:** Failed evaluations print a warning message and return the unevaluated input expression, quietly poisoning downstream calculations.
* **Write-Only Operator Soup:** Cryptic punctuation shortcuts (`/@`, `//@`, `@@@`, `/.`, `//.`, `#`, `&`) harm readability and maintainability.
* **Global Mutable State & Broken Modules:** Rules mutate global symbol definitions; `BeginPackage[]` and `$ContextPath` cause fragile namespace collisions.
* **Notebook-Bound Monolith:** Poor CLI startup/ergonomics, awkward POSIX/pipeline integration, and closed-source licensing.

**Goal of Cardinal:** Preserve Wolfram's three expression superpowers (canonical expression homoiconicity with dual `InputForm`/`FullForm`, AC pattern matching, and term rewriting) in a fast, open-source, CLI-first compiled/VM language with strict lexical scoping, Go-style `PascalCase` visibility, **100% standard eager evaluation (using lowercase compiler special forms and fast `=>` closures instead of `HoldAll`)**, composable unary `|` pipelines, typed error handling, modern modules, and zero global rule mutation.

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

1. **Strict Lexical Scoping, Case-Driven Visibility & Standard Eager Evaluation:**
   * Undeclared identifiers are compile-time errors. Symbols are explicit values (`sym x, y: Real`).
   * Lowercase reserved keywords (`let`, `sym`, `fn`, `import`, `if`, `else`, `where`, `end`, `true`, `false`) handle all non-standard compiler evaluation; every `PascalCase(...)` call (`Tabulate`, `NestList`, `Sum`, `Plot`) is guaranteed to evaluate its arguments eagerly.
   * Following Go, top-level `PascalCase` declarations (`let`, `sym`, `fn`) are module-exported (`ModuleEvalOutput::exports`); `camelCase` declarations are module-private, and local variables, AST fields (`.head`, `.arguments`, `.keywordArguments`), and keyword arguments (`tolerance:`, `maxSteps:`) use `camelCase`.
2. **Dual Input Equivalence & Lossless Output Forms (`InputForm` & `FullForm`):**
   * Every sugar expression has an equivalent `PascalCase` head (`Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Rational`, `List`, `Index`, `Range`, `Piecewise`, `Equal`..`GreaterEqual`, `BigFloat`).
   * `InputForm(x)` produces readable, strictly lossless parseable Cardinal syntax; `FullForm(x)` (and `cardinal --full-form`) produces zero-sugar canonical `Head(arg1, ...)` M-expressions.
3. **Complete Unification of Functions, Closures & Rewrite Rules (`=>`):**
   * `pattern => body (where guard)?` constructs a first-class **`Value::Rule`**. Simple lambdas (`x => x^2`) are 1-variable rules.
   * A standard **list of rules** (`[ pat1 => body1, pat2 => body2 ]`) *is* a multi-clause function / ruleset (`ListBuffer::RuleSet`).
   * `{ ... }` is strictly a sequential lexical code block.
   * **Direct call `f(x)` vs. Tree walk `Rewrite(expr, f)`:** Direct calls evaluate at the root and raise `MatchError` on miss. `Rewrite(expr, f)` walks the DAG transforming matches and leaving non-matches untouched.
4. **Composable Strict Unary Pipes (`|`) & Flat Call Placeholders (`_`):**
   * `lhs | rhs` is strictly `rhs(lhs)`—no magic first- or last-argument insertion.
   * Multi-argument pipeline stages use explicit `_` partial application in call argument lists (`expr | Differentiate(_, t) | Substitute(_, ^t => 0.5)`), while nested `_` (`Map(_, _[1]^2)`) is a hard compile error so closures never degenerate into Wolfram `#`/`&` nesting soup.
5. **One User `List` Type Backing Vectors, Ragged Lists & Packed N-D Tensors:**
   * Users never fight separate `List` vs. `ndarray`/`Matrix` APIs. Internally, 1D lists use windowed copy-on-write `SliceBuf<T>` views, rectangular nested lists transparently pack into cache-contiguous strided `StridedBuf<T>` tensors (`TensorInt`, `TensorFloat`, `TensorGeneric`), and 1-based inclusive `a..b` ranges + `end` support zero-copy `xs[2..end-1]` slicing.
6. **First-Class Named Arguments:** Functions and symbolic `ExprNode`s support named arguments (`tolerance: 1e-9`, `maxSteps: 500`), canonically sorted by `KeyId` on AST nodes so hash-consing stays $O(1)$.
7. **Clean Pattern Trees + Auto-Hoisted `where` Clauses:** Constraints live in `where` (`where IsSymbol(v) && IsInteger(n)`), with single-slot predicates automatically hoisted onto `Bind` instructions and AC candidate loops for early pruning.
8. **Hard Errors & `Result<T, E>`:** Wrong arity, unknown keyword args, unmatched direct calls, or division by zero raise typed `EvalError`s. Fallible math passes (`Solve`, `Integrate`, `RewriteFixpoint`) return `Result<Value, Error>`.

---

## 4. Unifying Eager Programming & Symbolic Manipulation

### 4.1 Lexical Bindings (`let`, `sym`, `fn`)
* `let x = 5` binds an immutable value (non-recursive; exported at top level when `PascalCase`).
* `sym x: Real` allocates a fresh `SymId` (`Domain::{Complex, Real, Positive, Integer}`) and binds `Value::Sym(id)` to `x`.
* `fn Name(a, b, opt: 1) => body` or `fn Name = [ (p1, p2) => b1, ... ]` is lexical sugar for a **recursive** binding (`FnSlotId`) of a `Rule` or `List<Rule>`.

### 4.2 Eager Evaluation + Symbolic Lifting + HOAS
* Unified operators and math intrinsics (`+`, `*`, `^`, `Sin`, `Cos`, `Exp`, `Ln`) evaluate concrete inputs at native speed and lift symbolic inputs (`Sym` or `Expr`) into canonicalized DAG nodes.
* **Higher-Order Abstract Syntax (HOAS) for Dummy Variables:** Functions like `Tabulate([3, 3], (i, j) => 1 / (i + j - 1))` pass concrete integers into closures, while symbolic operators like `Integrate(t => Sin(t)^2, 0..Pi)` or `Plot(t => Cos(t), 0..2*Pi)` can pass a fresh temporary `Value::Sym` into the closure—achieving clean dummy-variable ergonomics with 100% standard lexical scoping and zero `HoldAll` hacks.

### 4.3 Numeric Tower, Precision Tracking & Strict `0` vs. `0.0` Policy
* **Exact Tiers (`src/lib.rs` + `src/bignum.rs` in Stage 5):** `Int(i64)` inline fast path $\leftrightarrow$ arena-interned `BigInt(BigIntId)` (`malachite::Integer`) $\rightarrow$ reduced `Rational(RatId)` (`malachite::Rational`; `den == 1` demotes to `Int` or `BigInt`; exact dyadic comparison against `Float` and `BigFloat`) $\rightarrow$ Symbolic Exact (`Sqrt(2)`, `CubeRoot(5)`, `Pi`, `Sin(1)`).
* **Inexact Floating-Point Tier (Model A in Stage 5; Model C Certified Balls in Stage 6+):**
  * Single logical floating-point concept with bit-precision $p \ge 2$: unboxed `Float(Float64)` ($p = 53$, $\le 17$ sig-digit literals, backing `DenseFloat`/`TensorFloat`) and arena-interned `BigFloat(BigFloatId)` (`malachite::Float` at precision $p$, $> 17$ sig-digit literals, `BigFloat(...)`, and `EvaluateBigFloat(...)`).
  * Any two floats combine without error at $p_{\text{out}} = \min(p_1, p_2)$ under MPFR Nearest-Even rounding (`Exact` operands preserve $p$).
  * Total ordering (`total_cmp`) breaks equal-value ties strictly by `Exact < Float(f64) < BigFloat(ascending prec)` so `total_cmp(a, b) == Equal <==> a == b` holds everywhere in AC canonicalization and `AcPlan` binary search.
* **Strict `0` vs. `0.0`:** Exact `0` annihilates (`0 * x -> 0`). Inexact `0.0` (`Float(0.0)` and `BigFloat(0.0, prec=p)`) preserves symbolic structure (`0.0 * x -> Multiply(0.0, x)`). `Chop(expr, tolerance: ...)` explicitly prunes floats (`Float` and `BigFloat`) with `|v| < tolerance` to exact `0` across DAGs, lists, and packed tensors.

---

## 5. Stage 1 & Stage 2 Summary: Verified `DagArena`, Unified `Rule` & AC Matcher

* **`DagArena` & Canonical `ExprNode` (`src/lib.rs`):**
  * Compact handles: `ExprId(NonZeroU32)`, `SymId(u32)`, `ListId(u32)`, `StrId(u32)`, `KeyId(u32)`, `RuleId(u32)`, `FnSlotId(u32)`, `HeadId(u16)` (`ADD`, `MUL` (`"Multiply"`), `POW` (`"Power"`), `EQ`..`GE` (`"Equal"`..`"GreaterEqual"`), `SIN`..`REM`, `INDEX`, `LIST`, `RANGE`, `END`, `PIECEWISE`, `FIRST_USER_HEAD = 64`).
  * `ExprNode { head, args: ArgSpan, kwargs: KwargSpan, depth: u16, size: u32, has_list: bool, sym_bloom: u64 }` backed by contiguous `args_pool` and `KeyId`-sorted `kwargs_pool` (zero heap allocation when `kwargs.len == 0`).
  * Stack-safe `DagArena::total_cmp` (`Numbers < Bool < Str < Symbols < Expressions < Lists < Rules < Builtins`) and `DagArena::logical_eq` using zero-allocation `LogicalVal` cursors, plus `OutputStyle::{Display, InputForm, FullForm}` in `format_value` / `format_input_form` / `format_full_form`.
* **`Pat`, `RuleLhs`, `CompiledRule` & `ListBuffer::RuleSet` (`src/pattern.rs`, `src/matcher.rs`):**
  * `Pat::{Any, Var, Pin, Lit, Rest, App, List}`, `RuleLhs::{Unary(Pat), Tuple(Vec<Param>)}`, and `Rhs::{Lit, Var, FnRef, App, Call, List}` compiled into stack-register (`SlotValues = [Option<Value>; 32]`) `MatchOp` bytecode (retaining `Rule` metadata on `CompiledRule` for declarative `InputForm`/`FullForm` serialization).
  * `CompiledRuleSet` indexes clauses by `RootKey` (`ExactHeadArity`, `VariadicHead`, `Any`), cached lazily via `OnceLock<Arc<CompiledRuleSet>>` inside `ListBuffer::RuleSet`.
* **Pinning (`^ident`), Shadowing Safety & `Substitute` Guard (`src/rewrite.rs`):**
  * Bare LHS identifiers bind fresh slots; `^ident` (`Pat::Pin`) matches outer bindings; `Substitute(expr, rules)` validates `RuleLhs::is_concrete_subst_target()` and rejects unpinned wildcards (`[x => 2]`) with `EvalError::UnpinnedSubstTarget`.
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
  * **Packed Array Illusion:** `M[i]` returns a zero-copy 1D `SliceBuf` view on rank-2 row-contiguous tensors (or rank $K-1$ `StridedBuf` view for rank $> 2$); `index_multi` (`M[i, j]`) resolves strided coordinates in $O(1)$; `slice_nd` (`IndexSpec::{Index, Range, SteppedRange, All, Gather}`) slices strided sub-views in $O(1)$; `Transpose` and `PermuteAxes` permute metadata in $O(1)$; `Reshape` is $O(1)$ zero-copy whenever `is_contiguous()`.
  * **Automatic Packing & Ragged CoW Demotion:** `make_list` packs rectangular nested lists via `PackTier` (using `TensorGeneric` on mixed `Int`/`Float` tiers to preserve `0` vs. `0.0`), while shape-changing `SetPart` transparently demotes axis 0 to `Generic` while wrapping untouched rows as zero-copy `SliceBuf` views.
* **Eager Generators & DAG Combinators:**
  * Single-pass optimistic unboxed accumulator (`ElementsAcc`) backing `Tabulate`, `Range`, `LinearSpace`, `LogSpace`, `Fill`, `Zeros`, `Ones`, `IdentityMatrix`, `Diagonal`, `SymbolVector`, `SymbolMatrix` (`prefix_i_j`), `Nest`, `NestList`, `NestWhile`, `Part`, `SetPart`, `UpdatePart`, two-pass exact-capacity `Flatten` (`memcpy` fast path), `FlattenHead`, zero-copy strided `Chunk`, `Zip`, `ZipWith`, `Outer`, `Map`, `MapElements`, `Filter`, `Fold`, `Scan`, and `Value`-memoized postorder `Collect`.

---

## 7. v0.4 Surface & Lowering Blueprint (Stages 3 & 4)

### 7.1 Strict Unary Pipe (`|`) & Placeholder (`_`) Desugaring
* **Operator Precedence:**
  `Postfix > ^ > Juxtaposition > Unary (-, !) > *, / > +, - > .. > Comparisons (==, !=, <, <=, >, >=) > && > || > | > =>`.
* **Strict Unary Pipe (`lhs | rhs`):**
  * Lowers to `DagArena::pipe(lhs, rhs)` $\equiv$ `call_callable(rhs, &[lhs], &[])` (no implicit first- or last-argument insertion).
  * Raises `EvalError::NotCallable` / `EvalError::ArityMismatch` if `rhs` does not accept 1 positional argument.
  * First-class `Value::Builtin(BuiltinId)` (`src/builtin.rs`) unifies built-in `PascalCase` heads (`Sin`, `Cos`, `Exp`, `Ln`, `Add`, `Multiply`, `Rational`, `List`, `Index`, ...) and stdlib intrinsics (`Range`, `Tabulate`, `Map`, `Substitute`, `Rewrite`, `InputForm`, `FullForm`, ...) inside `call_callable`, so `x | Sin | Exp`, `Map(xs, Sin)`, and `expr | Substitute(_, ^t => 0.5)` work with zero special cases.
* **Call-Argument Placeholder (`_`) Desugaring:**
  * Within a single call's argument list, each direct `_` argument desugars left-to-right into a fresh parameter on an enclosing `Rule`:
    * `f(_, b)` $\rightarrow$ `__p1 => f(__p1, b)`
    * `f(_, _)` $\rightarrow$ `(__p1, __p2) => f(__p1, __p2)`
    * `f(a, tolerance: _)` $\rightarrow$ `__p1 => f(a, tolerance: __p1)`
  * **Compile Error on Nested or Non-Argument `_`:** Reject any `_` inside an argument expression of an already-`_`-containing call (e.g., `f(_, g(_))`, `pairs | Map(_, _[1]^2)`) and any bare `_` in expression position outside a direct call argument slot (e.g., `_ + 1`, `_[1]`), emitting a compile-time diagnostic recommending an explicit `p => ...` closure, a `let` binding, or a nested helper call.
  * In pattern position (LHS of `=>`), `_` continues to lower to `Pat::Any`.

### 7.2 Inclusive Range Operator (`..`), `end` Slicing & `..rest` Disambiguation
* **Lexer / Pratt Parser Disambiguation:**
  * Lex `..` as a single `DotDot` token (replacing v0.3's chained `a..b..c` grammar).
  * In **pattern position** (`PrimaryPat`), prefix `..` (`..` or `..ident`) parses as `Pat::Rest(Option<String>)` (rest-slice / AC multiset binder, e.g., `[first, ..rest] => rest`).
  * In **expression and index position** (`RangeExpr`), infix `a..b` parses as a non-associative binary range with precedence **below `+`/`-`** and above comparisons (`(i+1)..(n-1)` and `2..end-1` require no extra parentheses).
  * Support contextual `end` inside `target[...]` and `Index(target, ...)` index expressions/patterns, bound to the 1-based length of `target` along the active axis (`Length(xs)` for 1D `xs[...]`; `Shape(M)[k]` for axis `k` of `M[...]`).
* **Runtime & Zero-Copy CoW Lowering (Verified in `src/tensor.rs`):**
  * Standalone `a..b` evaluates via `DagArena::range_inclusive` (`1..5` $\rightarrow$ `[1, 2, 3, 4, 5]`; `a > b` $\rightarrow$ `[]`; symbolic `0..Pi` $\rightarrow$ `Expr(Range(0, Pi))`).
  * Inside `target[...]`, `IndexArg` + `DagArena::index_with_end` lower `a..b` directly to `list_slice_1based_zero_copy` / `slice_nd` (`a > b` $\rightarrow$ `[]`, `a <= b` strictly bounds-checked) and `Range(a, b, step: s)` to `IndexArg::SteppedRange` ($O(1)$ strided tensor views), while lifting symbolic targets/bounds (`A[1..n, j]`, `v[2..end-1]`) to `HeadId::INDEX` / `HeadId::RANGE` / `HeadId::END`.
  * Non-unit, negative, rational, or floating-point step sequences route through `Range(start, stop, step: ...)`.

---

## 8. Debugging, Tracing, and Profiling Rewrite Rules

Implemented in `src/rewrite.rs`:
1. **Explicit Budgets & Cycle Diagnosis:** `RewriteBudget { max_steps, max_nodes, max_depth }` (surface kwargs `maxSteps:`, `maxNodes:`, `maxDepth:`). Visited root tracking halts immediately on cycles with `RewriteError::CycleDetected { cycle: Vec<CycleStep>, formatted }` showing the minimal loop. Node/depth blowups report `blamed_rule` with the largest cumulative `+size` delta.
2. **Scoped Subtree-Diff Tracing:** `TraceEvent { step, depth, rule_id, before, after }` filtered by `TraceFilter`, formatted as indented subtree diffs (`format_diff`) or structured JSONL (`format_jsonl`).
3. **Rule Profiler:** `RuleProfileStats` tracks per-rule **Attempts**, **Matches**, **AC Backtracks**, **Time Share (`elapsed_ns`)**, and **Average Net AST Size Delta**, formatted via `RewriteReport::format_profile_table`.

---

## 9. Implementation Roadmap

1. **Stage 1 — Core `Value`, Exact Numeric Tower & Hash-Consed `DagArena` (DONE)**
2. **Stage 2 — Unified `Value::Rule`, `ListBuffer::RuleSet`, Named Args & Hoisted AC Rewriter (DONE)**
3. **Stage 2.5 — Windowed `SliceBuf`, Packed Strided Tensors & Eager Generators (DONE)**
4. **Stage 3 — Lexer (with `2x` Juxtaposition), Pratt Parser (EBNF v0.4), Go-Style `PascalCase` Exports & Lexical Scope/Pin/`_` Resolver (DONE)**
5. **Stage 4 — AST Evaluator, First-Class `PascalCase` Builtin Callables, Dual `InputForm`/`FullForm` & Zero-Copy Slice Dispatch (DONE)**
6. **Stage 5 — One-Shot CLI (`--full-form`, `--doc`) & `malachite` Arbitrary-Precision Numeric Tower (DONE)**

---

## 10. Stage 6+ Roadmap & Backlog

Stage 5 deliberately preserves clean upgrade seams (`src/bignum.rs` isolation, `BigFloatId` arena opacity, dedicated `EvaluateBigFloat` DAG pass, and `PrecisionBits` naming) for the following backlog items:

1. **Model C — Certified Midpoint-Radius Ball Arithmetic (`[mid ± rad]`, FLINT/Arb & Calcium Pattern):**
   * **Motivation:** Model A ($\min(p_1, p_2)$) tracks nominal input mantissa width and keeps self-correcting loops (e.g., Newton's method via `Nest`) well-behaved, but does not detect catastrophic cancellation (`(1 + 10^-50) - 1`) or ill-conditioning (`Sin(10^40)`).
   * **Phase 1 — Certified Adaptive `EvaluateBigFloat` (Zero Breaking Changes to Model A Values):** Upgrade `EvaluateBigFloat(expr, bits: p | digits: d)` internally to evaluate symbolic `Expr` DAGs over `(mid: malachite::Float, rad: DyadicMag)` balls using `malachite`'s ternary exactness `Ordering` + rigorous `Ceiling` derivative enclosures across all 18 elementary heads. When cancellation drops effective accuracy below `p` bits, automatically retry the symbolic DAG at $2p, 4p, \dots$ working bits until all `p` output bits are provably certified, returning a standard `BigFloat(p)`.
   * **Phase 2 — Optional Explicit `Ball` Values:** Evaluate exposing user-level interval/ball values (`Ball(mid, rad)`, `AccuracyBits(x)`) without compromising total ordering or concrete `<` branching on standard `Float`/`BigFloat`.
2. **Persistent Interactive REPL (`ReplSession`):**
   * Design history/previous-output references (`ans` / `Out[k]`, respecting `_`'s placeholder role), top-level lexical rebinding semantics, multi-line continuation, transactional error recovery, and interactive `:load`, `:trace`, and `:profile` commands exposing `src/rewrite.rs`'s `RewriteReport`.
3. **Language I/O, `Result<T, E>` & Multi-File Modules (`import`):**
   * Design explicit, composable I/O primitives beyond CLI `last_value`.
   * Introduce user-level `Result` (`Ok` / `Err`) for fallible mathematical passes (`RewriteFixpoint`, `Solve`, `Integrate`).
   * Specify lexical Go-style multi-file `import` resolution consuming `PascalCase` module exports (`ModuleEvalOutput::exports`).
4. **Multi-Error Recovery & LSP Server (`cardinal-lsp`):**
   * Add statement-boundary error recovery (`Vec<CompileError>`) and UTF-16 `Span` indexing in `cardinal-core`, backing a lightweight LSP binary (`publishDiagnostics`, hover signatures/domains, go-to-definition).
5. **External CAS & Linear Algebra Backends (`egg`, Exact Bareiss & `faer`):**
   * Domain-aware (`Real`/`Positive`) and `0 != 0.0`-preserving equality saturation (`Simplify`) via `egg`.
   * Hybrid linear algebra: exact fraction-free Bareiss / Gauss-Jordan over `BigInt`/`Rational` matrices alongside numerical `f64`/`BigFloat` decompositions (evaluating `faer` vs. alternatives once exact matrix semantics are settled).
