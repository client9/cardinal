# Cardinal (`cardinal-core` v0.1)

Rust implementation of **Stages 1 & 2** of the Cardinal symbolic computation language specification:

- **Zero external dependencies** for fast cold compiles (`cargo test` runs in < 1s).
- **Exact Numeric Tower:** `Int(i64)` + reduced `Rational(i128, i128)` strictly separated from inexact `Float(f64)`, with exact dyadic Rational/Float comparison.
- **Strict `0` vs `0.0` Policy:** Exact `0` annihilates (`0 * x -> 0`), while inexact `0.0` preserves symbolic structure (`0.0 * x -> Mul(0.0, x)`).
- **Hash-Consed DAG Arena (`DagArena`):** `O(1)` structural equality across expressions, lists, and strings; contiguous argument pool (`args_pool`); node size/depth metadata; and 64-bit symbol bloom filters (`contains_sym`).
- **AC Canonicalization & Branch-Cut Safety:** Deterministic strict total term ordering, `Add`/`Mul` flattening and like-term/exponent merging, domain-aware `Pow` collapse (`(x^2)^(1/2)` stays guarded unless `x: Positive`), and explicit symbolic relations (`Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge`).
- **Dual-Representation 1-Based Lists & `NodeView`:** Automatic `DenseInt`, `DenseFloat`, and `Generic` copy-on-write buffers with 1-based indexing/slicing and symbolic index lifting (`v[i]`).
- **Bytecode AC Pattern Matcher & Bounded Rewriter:** Discrimination-tree `RuleSet`, `^pin` outer-variable pinning, `..rest` AC multiset & list slicing, greedy-first backtracking, iterative DAG-memoized `rewrite_bottom_up` / `rewrite_top_down` / `rewrite_fixpoint`, exact minimal cycle diagnosis, AST blowup blame, diff/JSONL tracing, and per-rule profiling.

## Unpacking into `/Users/nickg/projects/cardinal`

```bash
unzip cardinal-core-v0.1.zip -d /Users/nickg/projects/cardinal
cd /Users/nickg/projects/cardinal
cargo test
```
