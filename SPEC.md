# Cardinal Language — Core Semantic Specification (v0.3)

**Status:** Draft v0.3 (Unified Rules, Windowed CoW Lists, Packed Tensors & Eager Generators)  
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
sym x, y: Real, z: Positive
```
Allocates a fresh symbolic atom (`SymId`) with display name `"x"` and optional domain metadata (defaulting to `Complex`), binding `Value::Sym` to `x` in the current lexical scope. Separate `sym x` declarations in distinct scopes produce distinct `SymId`s.

### 2.3 First-Class Rules (`=>`) & Lists of Rules (`[...]`)
There is no separate `rules` keyword, `match` keyword, or `|x|` closure syntax. Instead, `=>` is a fundamental binding operator producing a `Value::Rule`:

```text
pattern => body (where guard)?
```

* **1-Argument Lambda / Single Rule:** `x => x^2 + 1` or `sin(2x) => 2 * sin(x) * cos(x) where is_sym(x)`.
* **Multi-Argument / Named-Option Rule:** Uses an argument tuple on the LHS:
  ```text
  (a, b, tol: 1e-9) => abs(a - b) < tol
  ```
* **Multi-Clause Functions & Rulesets (`List` of `Rule`s):** A standard `[ ... ]` list whose elements are `Value::Rule` acts simultaneously as an indexable/composable 1-based `List` and a compiled multi-clause partial function (`ListBuffer::RuleSet`):
  ```text
  let pythagorean = [
    sin(a)^2 + cos(a)^2 => 1,
  ]
  ```

### 2.4 Recursive Function Bindings (`fn`)
`fn` is strict lexical sugar for a **recursive** binding of a single `Rule` or a `List` of `Rule`s (bringing `name` into scope inside the RHS):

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
1. **Direct Call (`f(arg1, ..., key: val)`):** Attempts clauses sequentially (via discrimination-tree index) at the root argument tuple.
   * If a clause matches and its `where` guard evaluates to concrete `true`, evaluates and returns `body`.
   * If **no** clause matches, immediately raises `EvalError::MatchError` (or `ArityMismatch` / `UnknownKeywordArg`). Direct calls never silently return unevaluated inputs.
   * *(Note: Traditional `match expr { ... }` is simply `[ pat1 => rhs1, ... ](expr)`.)*
2. **Tree Traversal (`rewrite(expr, f, ...)`):** Walks `expr` using the specified strategy (`bottom_up`, `top_down`, `fixpoint`). At each visited DAG node, invokes `f.try_apply_unary(node)`: matching nodes are replaced; non-matching nodes remain untouched.

### 2.6 Pattern Scope, Pinning (`^`), Rest (`..`), and Shadowing Safety
Inside the LHS of `=>`:
* **Wildcard Slots:** Any bare identifier `p` introduces a local pattern slot scoped to that `=>` arm. Repeating `p` in the same LHS enforces $O(1)$ canonical structural equality.
* **Pinned Outer Variables (`^ident`):** Prefixing an identifier with `^` resolves `ident` from the enclosing lexical scope and matches only values structurally equal (`==`) to that outer binding.
* **Shadowing Diagnostic & `subst` Guard:**
  * If an unpinned pattern variable `x` on the LHS of `=>` shadows an in-scope `sym x`, the compiler emits a static warning (`PatternShadowsSymbol`) recommending `^x` (to match the outer symbol) or renaming the slot.
  * `subst(expr, ^x => 2, ^y => 5)` (or `subst(expr, [^x => 2])`) validates that every rule LHS is a concrete/pinned target (`Sym` or non-wildcard `Expr`), rejecting unpinned bare wildcards (`x => 2`) with `EvalError::UnpinnedSubstTarget`.
* **Rest / Multiset Wildcards (`..name` or `..`):** Inside `Add`, `Mul`, or `List` patterns, binds 0 or more remaining unmatched elements back into `Add` (identity `0`), `Mul` (identity `1`), or `List` (a zero-copy `SliceBuf` view when matching 1D `List` suffixes/prefixes!). At most **one** `..rest` pattern is permitted per AC or `List` node.
* **Auto-Hoisted `where` Guards:** Pattern trees remain free of inline `: Type` annotations. All type, domain, and relational constraints live in the `where` clause (`is_int_lit(n)`, `is_sym(v)`, `is_positive(x)`, `free_of(c, v)`). Single-slot predicates in a `where` conjunction (`&&`) are **automatically hoisted** by the rule compiler onto that slot's `Bind` instruction to prune AC backtracking immediately.

---

## 3. Named Arguments & Lexical Juxtaposition

### 3.1 Named Arguments (Calls & Symbolic `ExprNode`s)
* **Function Parameters:** Any parameter in a multi-arg rule tuple `(a, b, tol: 1e-9)` with `: default_expr` is an optional named parameter (bindable positionally or by name `tol: 1e-6`). Passing an undeclared keyword name raises `EvalError::UnknownKeywordArg`.
* **Symbolic `ExprNode` Storage:** If a symbolic constructor or unevaluated intrinsic is called with keyword arguments (e.g., `integrate(f(x), x, principal_value: true)`), keyword arguments are interned in **canonical sorted order by key ID** alongside positional `args` in `DagArena`. Thus `h(x, a: 1, b: 2)` and `h(x, b: 2, a: 1)` hash-cons to the exact same `ExprId`.

### 3.2 Safe Numeric Coefficient Juxtaposition
* In the lexer/parser, an integer or float literal immediately adjacent (with **no intervening whitespace**) to an identifier or `(` inserts multiplication: `2x` $\rightarrow$ `2 * x`, `3sin(x)` $\rightarrow$ `3 * sin(x)`, `2(x + 1)` $\rightarrow$ `2 * (x + 1)`.
* Whitespace-separated identifiers (`x y`) are **never** implicit multiplication.

---

## 4. Runtime Data Model, Lists/Tensors & Numeric Tower

### 4.1 Unified `Value` Representation
* **Primitives:** `Bool`, `Int`, `Rational`, `Float`, `String`, `Sym(SymId)`, `Rule(RuleId)`
* **Expressions (`Expr(ExprId)`):** 32-bit index into an immutable, hash-consed `DagArena`.
* **Lists & Packed Tensors (`List(ListId)`):** Copy-on-write (`Arc`) containers with **one unified `List` user type** covering 1D vectors, ragged nested lists, rulesets, and rectangular N-D matrices/tensors:
  * **1D Windowed Buffers (`SliceBuf<T> = { data: Arc<Vec<T>>, offset, len }`):**
    * `DenseInt(SliceBuf<i64>)` & `DenseFloat(SliceBuf<f64>)` for SIMD-friendly numeric vectors.
    * `RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>)` for indexable, composable rule lists.
    * `Generic(SliceBuf<Value>)` for heterogeneous, symbolic, or ragged nested lists.
  * **Packed N-D Strided Buffers (`StridedBuf<T> = { data: Arc<Vec<T>>, offset, shape, strides }`, rank $\ge 2$):**
    * `TensorInt(StridedBuf<i64>)`, `TensorFloat(StridedBuf<f64>)`, and `TensorGeneric(StridedBuf<Value>)` (e.g., symbolic Jacobians or exact rational matrices).
    * **Semantic Transparency:** A `Tensor*` of shape `[M, N]` behaves identically to a length-`M` `List` of length-`N` `List`s. Row access `M[i]` returns a zero-copy `SliceBuf` view when contiguous; `transpose(M)` swaps `shape` and `strides` in $O(1)$ without copying data. Mutating a row to a non-matching length via `set_part` automatically demotes the outer container to a ragged `Generic` list via CoW.

### 4.2 Indexing, Slicing & Structural Access (1-Based)
* **1D Indexing & Slicing:** `xs[1]` is the first element; `xs[end]` is the last element.
  * Range slice `xs[a..b]` returns an $O(1)$ zero-copy `SliceBuf` view.
  * Gather slice `xs[[3, 1, 3]]` picks elements at the specified 1-based index list.
* **Multi-Dimensional / Deep Indexing (`M[i, j, ...]`):**
  * On packed `Tensor*`, computes the strided flat offset directly in $O(1)$ (or slices sub-views when ranges like `M[2, 1..end]` are supplied).
  * On ragged `Generic` nested lists, chains 1-based indexing sequentially (`M[i][j]`).
* **Out-of-Bounds & Symbolic Lifting:** Concrete indices `< 1` or `> len` raise `EvalError::OneBasedIndexOutOfBounds`. Symbolic targets or indices (`v[i]`, `A[i, j]`) lift to canonical `Index(v, i, ...)` DAG nodes.
* **Functional Structural Updates (`part`, `set_part`, `update_part`):**
  * `set_part(target, [i, j], val)` updates `List`/`Tensor` elements via compacting CoW (`Arc::make_mut` when uniquely owned; clones only the active `[offset..offset+len]` window when shared) and updates `Expr` nodes by re-interning modified argument slices through `DagArena` (preserving full canonicalization).
* **AST Inspection:** `e.head` (or `head(e)`), `e.args` (1-based `List`), `e.kwargs`, `with_head(e, h)`, `symbols(e)`.

### 4.3 List & Matrix Generators (Strictly Eager, Closure-Based)
No generator uses non-standard evaluation; all iteration variables are bound via standard `=>` rules/closures or HOAS (fresh `Sym` injection):
* **Ranges & Grids:** `a..b` and `a..b..step` (or `range(a, b, step: 1)`), `linspace(a, b, n)`, `logspace(a, b, n)`.
* **Functional Tabulation (`tabulate`):**
  * 1D: `tabulate(n, i => expr)` $\rightarrow$ pre-allocates length `n`, auto-selecting `DenseInt`, `DenseFloat`, or `Generic`.
  * N-D: `tabulate([m, n], (i, j) => expr)` $\rightarrow$ pre-allocates a flat `m * n` packed `TensorInt`, `TensorFloat`, or `TensorGeneric` in a single pass.
* **Constant & Structural Builders:** `fill(shape, val)`, `zeros(shape)` (exact `0` by default), `ones(shape)` (exact `1`), `eye(n)`, `diag(v_or_mat, k: 0)`.
* **Symbolic Array Builders:** `sym_vec(prefix, n, domain?)` (`[x_1, ..., x_n]`) and `sym_mat(prefix, [m, n], domain?)` (packed `TensorGeneric` of fresh `SymId`s).
* **Iterative & Shape Combinators:** `nest(f, x, n)`, `nest_list(f, x, n)`, `nest_while(f, x, cond, max_steps: 1000)`, `flatten(xs, depth?)`, `flatten_head(expr, head)`, `reshape(xs, shape)`, `transpose(xs)`, `chunk(xs, size, step?)`, `zip`, `zip_with`, `outer`, `map`, `map_elements`, `filter`, `fold`, `scan`, `collect`.

### 4.4 Numeric Tower & Exactness Invariants

| Tier | Type | Produced By | Promotion & Exactness Rules |
| :--- | :--- | :--- | :--- |
| **1. Integer** | `Int` (`i64`, auto-promoting to `BigInt` on overflow) | Integer literals (`42`) | Exact; closed under `+`, `-`, `*`. |
| **2. Rational** | `Rational(BigInt, BigInt)` ($\gcd(\|p\|, q) = 1, q > 0$) | Exact integer division (`1 / 3`) | Exact; `Rational(n, 1)` auto-demotes to `Int(n)`. |
| **3. Symbolic Exact** | `Expr` (`sqrt(2)`, `pi`, `sin(1)`) | Constants & exact intrinsics | Exact; never coerced to float unless mixed with `Float` or passed to `eval_f64()`. |
| **4. Inexact Float** | `Float` (`f64`) | Float literals (`1.0`, `1e-5`) | Contagious: `Float` combined with `Int` or `Rational` evaluates to `Float` (`0.5 + 1/2 -> 1.0`). |

* **Strict `0` vs. `0.0` Separation:** Exact `0` annihilates (`0 * x -> 0`, `x + 0 -> x`). Inexact `0.0` **does not** annihilate symbols (`0.0 * x -> Mul(0.0, x)`, `0.0 + x -> Add(0.0, x)`). Use `chop(expr, tol: 1e-12)` to replace small floats with exact `0`.
* **Division by Zero:** Division by literal `0` or `0.0` (and `0 ^ 0`) raises `EvalError::DivisionByZero` / `EvalError::DomainError`.

---

## 5. Canonicalization Invariants (Auto-Simplification)

Runs automatically inside `DagArena::intern_node` in $O(k \log k)$ time:

1. **Operator Lowering:** `-a` $\rightarrow$ `Mul(-1, a)`; `a - b` $\rightarrow$ `Add(a, Mul(-1, b))`; symbolic `a / b` $\rightarrow$ `Mul(a, Pow(b, -1))`.
2. **Total Term Ordering (`<`):** `Numbers` (by value; exact `<` inexact on ties) `<` `Bool` `<` `Symbols` (by `SymId`) `<` `Expressions` (by `HeadId`, positional arity, lexicographic `args`, then sorted `kwargs`) `<` `Lists` (lexicographically by logical elements, independent of backing `SliceBuf`/`StridedBuf` layout) `<` `Rules`.
3. **`Add([...])`:** Flatten nested `Add`; sum numeric constants (drop exact `0`, retain `0.0`); group `(coeff, base)` terms, sort by `base`, sum coefficients of equal bases (omit if exact `0`); unwrap `Add([]) -> 0` and `Add([x]) -> x`.
4. **`Mul([...])`:** Flatten nested `Mul`; multiply numeric constants (return exact `0` immediately if factor is exact `0`; drop exact `1`); group `(base, exp)` factors, sort by `base`, sum exponents via `Add(e1, e2)` (omit if exact `0`, unwrap `Pow(b, 1) -> b`); unwrap `Mul([]) -> 1` and `Mul([x]) -> x`.
5. **`Pow(base, exp)`:** Fold concrete numbers; `Pow(x, 0) -> 1`; `Pow(x, 1) -> x`; `Pow(1, x) -> 1`; fold `Pow(Pow(x, a), b) -> Pow(x, Mul(a, b))` **iff** `b` is exact `Int` OR `x` has domain `Positive`.

---

## 6. Relations, Sequential Blocks & Branching

* **Sequential Code Blocks (`{ ... }`):** `{ stmt1; stmt2; final_expr }` is **strictly** a lexically scoped statement/expression block. It never denotes a set, dictionary, or ruleset.
* **Concrete Operators (`==`, `!=`, `<`, `<=`, `>`, `>=`) & `if`:**
  * `a == b` tests canonical structural/logical equality (`Bool`). Note: a packed `TensorInt` `[[1, 2], [3, 4]]` compares `==` (`true`) to an equivalent nested `Generic` list of `DenseInt` rows.
  * `<`, `<=`, `>`, `>=` require concrete real numbers; symbolic inputs raise `TypeError::SymbolicComparison`.
  * `if cond { a } else { b }`, `&&`, `||`, `!` require concrete `Bool`.
* **Symbolic Relations (`Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge`) & `piecewise`:**
  * Explicit 2-arity constructors (e.g., `Eq(x^2 + 1, 0)`), folding to `Bool` when concrete.
  * `piecewise` takes a standard list of `guard => value` rules:
    ```text
    let abs_x = piecewise([
      Ge(x, 0) => x,
      true     => -x,
    ])
    ```

---

## 7. Bounded Rewriting & Observability

All multi-step rewrites take a `Rule` or `List<Rule>` and execute under named budget options (`max_steps: 1000`, `max_nodes: 50_000`, `max_depth: 256`, `trace: false`):
* `rewrite_once(expr, rules)`
* `rewrite_bottom_up(expr, rules)` (iterative worklist + `ExprId` memoization so shared DAG subgraphs are visited once)
* `rewrite_top_down(expr, rules)`
* `rewrite_fixpoint(expr, rules, max_steps: 1000) -> Result<Value, RewriteError>` (or `rewrite(...)` alias)
  * Tracks visited root `ExprId`s in `HashSet<ExprId>`, halting immediately on cycles with `RewriteError::CycleDetected(minimal_cycle)`.
  * Halts on DAG size blowups with `RewriteError::NodeBudgetExceeded`.

---

## 8. Surface Grammar (EBNF v0.3)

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
RuleExpr    := RuleLhs "=>" Expr ("where" OrExpr)?   (* right-associative *)
RuleLhs     := ParamTuple | Pattern

PipeExpr    := OrExpr ("|>" OrExpr)*
OrExpr      := AndExpr ("||" AndExpr)*
AndExpr     := CmpExpr ("&&" AndExpr)*
CmpExpr     := RangeExpr (("==" | "!=" | "<" | "<=" | ">" | ">=") RangeExpr)?
RangeExpr   := AddExpr (".." AddExpr (".." AddExpr)?)? (* `1..10` or `1..10..2` *)
AddExpr     := MulExpr (("+" | "-") MulExpr)*
MulExpr     := UnaryExpr (("*" | "/") UnaryExpr)*
UnaryExpr   := ("-" | "!") UnaryExpr | PowExpr
PowExpr     := JuxtExpr ("^" UnaryExpr)?             (* right-associative *)
JuxtExpr    := NUM_LIT_ADJACENT PostfixExpr          (* e.g. `2x`, `3(x+1)` without space *)
             | PostfixExpr
PostfixExpr := Primary (CallSuffix | IndexSuffix | FieldSuffix)*

CallSuffix  := "(" ArgList? ")"
ArgList     := CallArg ("," CallArg)* ","?
CallArg     := (IDENT ":" Expr) | Expr               (* positional before named *)
IndexSuffix := "[" IndexArg ("," IndexArg)* ","? "]" (* 1D & multi-dim `M[i, 1..end]` *)
IndexArg    := Expr                                  (* `end` & `a..b` valid in IndexArg *)
FieldSuffix := "." IDENT

Primary     := NUMBER | STRING | "true" | "false"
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
PrimaryPat  := "^" IDENT                             (* pinned outer lexical binding *)
             | ".." IDENT?                           (* AC / List rest slice *)
             | NUM_LIT_ADJACENT PrimaryPat           (* `2x` in pattern -> `2 * x` *)
             | IDENT ("(" PatList? ")")?
             | NUMBER | "true" | "false" | STRING
             | "[" PatList? "]"
             | "(" Pattern ")"
PatList     := PatArg ("," PatArg)* ","?
PatArg      := (IDENT ":" Pattern) | Pattern
```