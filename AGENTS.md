# Cardinal (`cardinal-core`) — Agent Guide

## Canonical Docs (v0.4)
- **`GUIDE.md`**: Newcomer & end-user tour, mental model, and Wolfram/SymPy/Julia Rosetta Stone (fenced `cardinal` blocks verified by `cargo test`).
- **`REFERENCE.md`**: User-facing syntax, operator, and stdlib function reference generated deterministically from `src/docs.rs` (`CARDINAL_UPDATE_DOCS=1 cargo test --target-dir /tmp/cardinal-target` to regenerate).
- **`examples/*.cdl`**: Runnable showcase scripts verified by `cargo test`.
- **`SPEC.md`**: Canonical language specification (v0.4 semantics & EBNF §8).
- **`ARCHITECTURE_HANDOFF.md`**: Canonical architecture, verified Stage 1–2.5 summary, and Stage 3–5 roadmap.
- Ignore historical root drafts (`cardinal_*_v0_*.md`, `SPEC_v0.4.md`, `ARCHITECTURE_HANDOFF_v0.4.md`) unless explicitly asked, and **do not delete prior files without asking**.

## Build, Test & Lint Commands
Use `/tmp/cardinal-target` so Cargo lockfiles work cleanly inside the default sandbox (`< 1s` cold test runs):
```sh
cargo test --target-dir /tmp/cardinal-target
cargo clippy --target-dir /tmp/cardinal-target --all-targets -- -D warnings
```
Prefer not using external libraries unless they truly add unique value. `malachite` (arbitrary-precision arithmetic, isolated inside `src/bignum.rs`) is currently the only dependency.

## Project Status
- **Stage 1, Stage 2 & Stage 2.5 (v0.4 Runtime Foundations): COMPLETE**
- **Stage 3 (v0.4 Surface Compiler — Lexer, Pratt Parser, Go-Style `PascalCase` Visibility & Scope/Pin/`_` Resolver): COMPLETE**
- **Stage 4 (v0.4 AST/HIR Evaluator, Closures, `PascalCase` Builtins, Dual `InputForm`/`FullForm` & Zero-Copy Slicing): COMPLETE**
- **Stage 5 (One-Shot CLI & `malachite` Arbitrary-Precision Numeric Tower): COMPLETE** (`95/95` unit, acceptance, regression, doctest & CLI tests passing, zero clippy warnings):
  - **Stage 5A:** One-shot CLI (`src/bin/cardinal.rs`: `<file.cdl>`, `-e`, piped `stdin`, `--full-form`, `--doc [topic]`, pure `last_value` `stdout`, `file:line:col` caret `stderr` diagnostics).
  - **Stage 5B:** `malachite` arbitrary-precision `BigInt`, `Rational`, and Model A `BigFloat` ($\min(p_1, p_2)$ precision propagation across `f64` at $p=53$ and `BigFloat(p)`, $>17$-digit float literals, `BigFloat`, `EvaluateBigFloat`, `PrecisionBits`, `16 B` `Copy` `Value`) + full elementary, rounding/modular (`Floor`, `Ceiling`, `Truncate`, `Round`, `Mod`, `Remainder`), and base-digit (`RealDigits`, `FromDigits`) suite.
- **Stage 6+ (NEXT — `ARCHITECTURE_HANDOFF.md` §10):** Model C Certified Ball Arithmetic (`[mid ± rad]` adaptive `EvaluateBigFloat` + optional `Ball` type), Persistent REPL, I/O + `Result` + `import`, Multi-Error LSP, and `egg` / Linear Algebra (`faer` + exact Bareiss).

## Source Module Map (`src/`)
- `src/lib.rs`: `DagArena`, 16-byte `Value` (`Int`, `BigInt`, `Rational`, `Float`, `BigFloat`, `Bool`, `Str`, `Sym`, `Expr`, `List`, `Rule`, `Builtin`), `HeadId` (`ADD`..`REM`, `PascalCase` display names `Add`, `Multiply`, `Power`, `Equal`..`GreaterEqual`, `Sin`..`Remainder`, `Pi`, `Piecewise`, `List`, `Index`, `Range`, `end`), `Domain`, `EvalError`, `total_cmp`, `logical_eq`, AC canonicalizer, `chop` / `chop_value`, `pipe` / `pipe_chain`, `range_inclusive`, and `OutputStyle::{Display, InputForm, FullForm}` (`format_value`, `format_input_form`, `format_full_form`).
- `src/bignum.rs`: Private `malachite` (`Integer`, `Rational`, `Float`, `ComparableFloat`) seam (`BigIntVal`, `BigRatVal`, `BigFloatVal`), exact arithmetic & roots, Model A $\min(p_1, p_2)$ precision propagation, 18 elementary math intrinsics, integer rounding & `Mod`/`Remainder`, `RealDigits` / `FromDigits`, decimal string parsing, `format_input_form` / `format_full_form`, and `digits_to_bits` / `bits_to_display_digits`.
- `src/bin/cardinal.rs`: Zero-CLI-dep one-shot `cardinal` runner (`<file.cdl>`, `-e`, piped `stdin`, `--full-form`, `--doc [topic]`, pure `last_value` `stdout`, `file:line:col` caret `stderr` diagnostics).
- `src/lexer.rs`: `Span` (`line_col`), `TokenKind` (lowercase special-form keywords `let`, `sym`, `fn`, `import`, `if`, `else`, `where`, `end`, `true`, `false`), `Token` (`adjacent_to_prev`, `had_newline_before`), `LexError`, `tokenize` (handling `2x`/`2Exp(x)`/`2e-x` adjacency, `1..5` vs scientific floats, and nested `/* ... */` comments).
- `src/ast.rs`: Surface AST (`Module`, `Stmt`, `Block`, `Expr`, `PatAst`, `ParamAst`, `RuleLhsAst`) and static diagnostics (`CompileError`, `CompileWarning::PatternShadowsSymbol`).
- `src/parser.rs`: EBNF v0.4 Pratt parser (`parse_module`, `parse_expr`) implementing full v0.4 precedence (`Postfix > ^ > Juxtaposition > Unary > * / > + - > .. > Cmp > && > || > | > =>`), inline `Piecewise([...])` branch parsing, pattern lowering (including `-2x`, exact `1/2`, and constructor heads), and multi-line statement/pipeline disambiguation.
- `src/resolve.rs`: Lexical scope, Go-style `is_exported_ident` (`PascalCase` top-level exports), `^pin`, `PatternShadowsSymbol` warning, contextual `end` (in `[...]` and `Index(...)`), and hygienic left-to-right `_` call-argument desugaring resolver (`compile_module`, `compile_expr`, `resolve_module`, `resolve_expr`, `ResolvedModule`, `ResolvedExpr`, `ResolvedRule`, `ResolvedPat`, `PreludeId`).
- `src/eval.rs`: Stage 4 HIR/AST evaluator (`eval_module`, `eval_expr`, `Evaluator`, `ModuleEvalOutput::exports`, `RuntimeError`) wiring `{ ... }` lexical blocks, recursive `fn` (`FnSlotId`), curried closures/upvalues, hoisted `where` guards, strict unary `|` pipes, `.head`/`.arguments`/`.keywordArguments`, zero-copy `index_with_end` slicing, and `Piecewise([...])` to `DagArena`.
- `src/stack.rs`: `with_large_stack` (dedicated 512 MiB evaluation stack used by the parse/compile/eval entry points and CLI), `stack_exhausted`, `MAX_CALL_DEPTH`, `MAX_NESTING_DEPTH`.
- `src/docs.rs`: Exhaustive `DocEntry` / `DocCategory` registry over syntax/operators, `PreludeId`, and `BuiltinId::ALL` powering `cardinal --doc [topic]`, `REFERENCE.md` generation, and automated doctests.
- `src/builtin.rs`: `PascalCase` `BuiltinId` registry (`BuiltinId::from_name`, `BuiltinId::ALL`) and `call_builtin_impl` unifying canonical constructors (`Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Rational`, `List`, `Index`, `Range`, `Piecewise`), math heads, predicates (`IsInteger`, `IsSymbol`, `FreeOf`, ...), `InputForm`/`FullForm`/`ToString`, `EvaluateFloat64`/`EvaluateBigFloat`, generators, combinators, `Substitute`, and `Rewrite*` under `DagArena::call_callable`.
- `src/pattern.rs`: `Pat` (`Any`, `Var`, `Pin`, `Lit`, `Rest`, `App`, `List`), `Param`, `RuleLhs` (`Unary`, `Tuple`), `Rhs`, `Guard`, `Rule`, `PatternCompileError` (`MAX_SLOTS = 32`).
- `src/matcher.rs`: `MatchOp` bytecode compiler/VM, `HoistedGuards` (0-slot, 1-slot on `Bind`, bitmask multi-slot), binary-searched `AcPlan`, `CompiledRuleSet` discrimination tree, `call_callable_impl`.
- `src/rewrite.rs`: `rewrite_once`, `rewrite_bottom_up`, `rewrite_top_down`, `rewrite_fixpoint[_with]`, `subst` (enforcing `is_concrete_subst_target`), `RewriteBudget`, `RewriteError` (minimal `CycleStep` loop + `blamed_rule`), `TraceEvent`, `RuleProfileStats`.
- `src/tensor.rs`: `SliceBuf<T>`, `StridedBuf<T>`, `ListBuffer` (`DenseInt`, `DenseFloat`, `Generic`, `RuleSet`, `TensorInt`, `TensorFloat`, `TensorGeneric`), `IndexSpec`, `IndexArg`, unified `List`/`Str` `index_with_end` / `index_args` / `slice_nd` / `index_multi`, `part` / `set_part` / `update_part`, and eager generators/combinators (`Range`, `LinearSpace`, `LogSpace`, `Tabulate`, `Zeros`, `Ones`, `IdentityMatrix`, `Diagonal`, `SymbolVector`, `SymbolMatrix` (`prefix_i_j`), `Flatten`, `FlattenHead`, `Reshape`, `Transpose`, `PermuteAxes`, `First`, `Last`, `Rest`, `Take`, `Drop`, `Reverse`, `Join`, `PadLeft`, `PadRight`, `Split`, `ToString`, `Characters`, `Bytes`, `FromBytes`, `Trim`, `Chunk`, `Zip*`, `Outer`, `Map*`, `Filter`, `Fold`, `Scan`, `Collect`).

## Non-Negotiable Invariants
1. **Strict Lexical Scoping, Case-Driven Visibility & Zero `HoldAll`:** Undeclared identifiers are compile errors; lowercase keywords (`let`, `sym`, `fn`, `import`, `if`, `else`, `where`, `end`, `true`, `false`) are compiler special forms, top-level `PascalCase` bindings are exported (`exports`), and every `PascalCase(...)` call uses standard eager evaluation + `=>` rules/HOAS.
2. **Strict `0` vs. `0.0`:** Exact `Int(0)` annihilates (`0 * x -> 0`); inexact `0.0` (`Float(0.0)` and `BigFloat(0.0, prec=p)`) preserves symbolic structure (`0.0 * x -> Multiply(0.0, x)`). Never coerce mixed `0` / `0.0` rows to `TensorFloat` (use `TensorGeneric`).
3. **Unified `=>` Callables:** Direct calls (`f(...)` / `call_callable`) raise `MatchError` / `ArityMismatch` / `UnknownKeywordArg` on miss; tree rewrites (`Rewrite*`) leave unmatched nodes untouched; `Substitute` rejects unpinned wildcards (`UnpinnedSubstTarget`).
4. **Strict Unary `|` & Flat `_`:** `lhs | rhs` lowers strictly to unary `rhs(lhs)`. Direct call-arg `_` desugars left-to-right (`f(_, b)` -> `__p1 => f(__p1, b)`); nested `_` (`Map(_, _[1]^2)`) or bare expression `_` is a compile-time error. On `=>` LHS, `_` is `Pat::Any`.
5. **1-Based Inclusive `..`, `end` & Zero-Copy Slicing:** `a..b` binds looser than `+`/`-` (`1..5 -> [1, 2, 3, 4, 5]`; non-unit steps use `Range(a, b, step: s)`). Inside `target[...]` or `Index(target, ...)`, `end` binds per axis and `a..b` lowers via `IndexArg` / `index_with_end` to $O(1)$ zero-copy `SliceBuf`/`StridedBuf` views (`a > b -> []`; `a <= b` strictly bounds-checked), while `..rest` in pattern position is `Pat::Rest`.
6. **Dual Input Equivalence & Lossless `InputForm`/`FullForm`:** Every sugar operator/literal has a canonical `PascalCase` constructor (`Add`, `Subtract`, `Multiply`, `Divide`, `Power`, `Negate`, `Rational`, `List`, `Index`, `Range`, `Piecewise`), `InputForm(x)` round-trips losslessly (preserving `BigFloat` precision and branch-cut/DAG structure), and `FullForm(x)` emits zero-sugar canonical `Head(arg1, ...)` expressions.
