# Cardinal (`cardinal-core` v0.1)

Initial Rust implementation of **Step 1** of the Cardinal symbolic computation language specification:

- **Zero external dependencies** for fast cold compiles (`cargo test` runs in < 1s).
- **Exact Numeric Tower:** `Int(i64)` + reduced `Rational(i128, i128)` strictly separated from inexact `Float(f64)`.
- **Strict `0` vs `0.0` Policy:** Exact `0` annihilates (`0 * x -> 0`), while inexact `0.0` preserves symbolic structure (`0.0 * x -> Mul(0.0, x)`).
- **Hash-Consed DAG Arena (`DagArena`):** `O(1)` structural equality, contiguous argument pool (`args_pool`), node size/depth metadata, and 64-bit symbol bloom filters (`contains_sym`).
- **AC Canonicalization & Branch-Cut Safety:** Deterministic total term ordering, `Add`/`Mul` flattening and like-term/exponent merging, domain-aware `Pow` collapse (`(x^2)^(1/2)` stays guarded unless `x: Positive`), and explicit symbolic `Eq(...)`.
- **Dual-Representation 1-Based Lists:** Automatic `DenseInt`, `DenseFloat`, and `Generic` copy-on-write buffers with 1-based indexing and symbolic index lifting (`v[i]`).

## Unpacking into `/Users/nickg/projects/cardinal`

```bash
unzip cardinal-core-v0.1.zip -d /Users/nickg/projects/cardinal
cd /Users/nickg/projects/cardinal
cargo test
```
