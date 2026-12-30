# Cardinal (`cardinal-core` v0.2)

Rust implementation of **Stages 1 & 2 (v0.2)** of the Cardinal symbolic computation language specification:

- **Zero external dependencies** for fast cold compiles (`cargo test` runs in < 1s).
- **Exact Numeric Tower:** `Int(i64)` + reduced `Rational(i128, i128)` strictly separated from inexact `Float(f64)`, with exact dyadic Rational/Float comparison.
- **Strict `0` vs `0.0` Policy & `chop`:** Exact `0` annihilates (`0 * x -> 0`), while inexact `0.0` preserves symbolic structure (`0.0 * x -> Mul(0.0, x)`), with `chop(expr, tol)` for explicit float pruning.
- **Hash-Consed DAG Arena (`DagArena`) & Canonical `kwargs`:** `O(1)` structural equality across expressions, lists, and strings; contiguous argument and `KeyId`-sorted keyword pools; node size/depth metadata; and 64-bit symbol bloom filters (`contains_sym`).
- **AC Canonicalization & Branch-Cut Safety:** Deterministic strict total term ordering, `Add`/`Mul` flattening and like-term/exponent merging, domain-aware `Pow` collapse (`(x^2)^(1/2)` stays guarded unless `x: Positive`), and explicit symbolic relations (`Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge`).
- **Unified `Value::Rule` & `ListBuffer::RuleSet` (`=>`):** First-class rules supporting unary AST patterns, $N$-ary parameter tuples with named defaults `(t, omega: 1.0) => ...`, recursive `fn` slots, and homogeneous rule lists that act simultaneously as 1-based indexable/sliceable `List`s and discrimination-tree-indexed callables/rulesets.
- **Auto-Hoisted `where` Guards & Bounded Rewriter:** Splits top-level `&&` guards into 0-slot upfront checks, 1-slot predicates (`is_sym`, `is_int_lit`, `is_positive`, `free_of`) hoisted directly onto `Bind` and AC multiset candidates, and bitmask-triggered multi-slot guards; binary-searched ground AC matching; direct `call_callable` (`MatchError` on miss) vs. `rewrite_*` DAG passes; `subst` unpinned-wildcard rejection; cycle diagnosis, blowup blame, diff/JSONL tracing, and rule profiling.
