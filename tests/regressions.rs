//! Regression tests for bugs found in the January 2027 full code review.

use cardinal_core::{
    eval_expr, eval_module, CompileError, DagArena, EvalError, RuntimeError, MAX_CALL_DEPTH,
    MAX_LIST_LEN,
};

/// Evaluates `src` and formats its final value.
fn run(src: &str) -> String {
    let mut arena = DagArena::new();
    let out = eval_module(&mut arena, src).unwrap_or_else(|e| panic!("{src}\nfailed: {e}"));
    arena.format_value(out.last_value.expect("module ends in an expression"))
}

fn run_err(src: &str) -> RuntimeError {
    let mut arena = DagArena::new();
    eval_module(&mut arena, src).expect_err("evaluation should fail")
}

// --- Division inside functions and rules ---

#[test]
fn division_in_a_function_matches_top_level_division() {
    for (a, b) in [("49.0", "49.0"), ("5.0", "3.0"), ("2", "3.0"), ("1", "3")] {
        assert_eq!(
            run(&format!("fn d(a, b) => a/b; d({a}, {b})")),
            run(&format!("{a}/{b}")),
            "{a}/{b}"
        );
    }
    assert_eq!(run("fn d(a, b) => a/b; d(49.0, 49.0)"), "1.0");
    assert_eq!(run("sym x, y; fn d(a, b) => a/b; d(x, y) == x/y"), "true");
    assert_eq!(
        run_err("fn d(a, b) => a/b; d(1, 0)"),
        RuntimeError::Eval(EvalError::DivisionByZero)
    );
}

// --- Patterns containing division and literal products ---

#[test]
fn division_and_literal_product_patterns_match_canonical_expressions() {
    let cases = [
        ("(1/u => u)(1/x)", "x"),
        ("(u/2 => u)(x/2)", "x"),
        ("rewrite_bottom_up(x/2, u/2 => u)", "x"),
        ("(2*3*u => u)(6x)", "x"),
        ("(-u/2 => u)(-x/2)", "x"),
        ("(u/v => [u, v])(x/y)", "[x, y]"),
        ("(1/(2u) => u)(1/(2x))", "x"),
        ("(1/u^2 => u)(1/x^2)", "x"),
        ("(u/2.0 => u)(x/2.0)", "x"),
        ("((2.0/3.0)*u => u)((2.0/3.0)*x)", "x"),
        ("(1*u => u)(x)", "x"),
        ("((u + 3)/2 => u)((x + 3)/2)", "x"),
        ("(x/2 + y) | rewrite_bottom_up(_, u/2 => u)", "x + y"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x, y; {src}")), expected, "{src}");
    }
}

#[test]
fn division_patterns_still_reject_other_shapes() {
    for src in ["(u/2 => u)(x/3)", "(1/u => u)(x)", "(1/u => u)(x^2)"] {
        assert!(
            matches!(
                run_err(&format!("sym x; {src}")),
                RuntimeError::Eval(EvalError::MatchError { .. })
            ),
            "{src}"
        );
    }
}

// --- `where a && b` ordering ---

#[test]
fn false_guard_suppresses_errors_from_later_conjuncts() {
    let g = "fn g = [(xs, n) => \"a\" where n > 0 && xs[1] > 0, (xs, n) => \"b\"]; ";
    assert_eq!(run(&format!("{g}g([], 0)")), "\"b\"");
    assert_eq!(run(&format!("{g}g([5], 1)")), "\"a\"");
    assert_eq!(run(&format!("{g}g([-5], 1)")), "\"b\"");
    assert!(matches!(
        run_err("((x, n) => 1 where n > 0 && 1/x > 0)(0, 0)"),
        RuntimeError::Eval(EvalError::MatchError { .. })
    ));
}

#[test]
fn guard_errors_surface_when_earlier_conjuncts_pass() {
    for src in [
        "((x, n) => 1 where n > 0 && 1/x > 0)(0, 1)",
        // Source order decides: the error comes first, so the later `false` cannot hide it.
        "((x, n) => 1 where 1/x > 0 && n > 0)(0, 0)",
    ] {
        assert_eq!(
            run_err(src),
            RuntimeError::Eval(EvalError::DivisionByZero),
            "{src}"
        );
    }
}

#[test]
fn guard_errors_do_not_surface_when_the_pattern_does_not_match() {
    assert_eq!(
        run("[(u, 0) => \"a\" where 1/u > 0, (u, v) => \"b\"](0, 5)"),
        "\"b\""
    );
}

// --- Recursion and nesting limits ---

#[test]
fn deep_recursion_succeeds_and_runaway_recursion_reports_an_error() {
    assert_eq!(
        run("fn f(n) => if n == 0 { 0 } else { 1 + f(n-1) }; f(5000)"),
        "5000"
    );
    assert_eq!(
        run_err("fn f(n) => f(n + 1); f(1)"),
        RuntimeError::Eval(EvalError::RecursionLimitExceeded {
            depth: MAX_CALL_DEPTH
        })
    );
    // Indirect recursion through builtins and guards is bounded too.
    for src in [
        "fn f(n) => map([n], f); f(1)",
        "fn f = [n => 1 where f(n + 1) == 1]; f(1)",
    ] {
        assert!(
            matches!(
                run_err(src),
                RuntimeError::Eval(EvalError::RecursionLimitExceeded { .. })
            ),
            "{src}"
        );
    }
}

#[test]
fn arena_stays_usable_after_hitting_the_recursion_limit() {
    let mut arena = DagArena::new();
    assert!(eval_module(&mut arena, "fn f(n) => f(n + 1); f(1)").is_err());
    let out = eval_module(
        &mut arena,
        "fn f(n) => if n == 0 { 0 } else { f(n-1) }; f(5000)",
    )
    .expect("call depth is reset after an error");
    assert_eq!(arena.format_value(out.last_value.unwrap()), "0");
}

#[test]
fn excessive_source_nesting_is_a_compile_error() {
    let nested = |open: &str, close: &str, n: usize| {
        format!("{}1{}", open.repeat(n), close.repeat(n))
    };
    let mut arena = DagArena::new();
    assert!(eval_expr(&mut arena, &nested("(", ")", 1000)).is_ok());
    for src in [
        nested("(", ")", 20_000),
        nested("[", "]", 20_000),
        nested("-", "", 50_000),
        nested("if true { 1 } else ", "", 20_000),
    ] {
        assert!(matches!(
            eval_expr(&mut arena, &src),
            Err(RuntimeError::Compile(CompileError::NestingTooDeep { .. }))
        ));
    }
}

// --- Float ranges ---

#[test]
fn inexact_ranges_include_their_endpoint_exactly_once() {
    assert_eq!(run("range(0.0, 0.3, step: 0.1)"), "[0.0, 0.1, 0.2, 0.3]");
    assert_eq!(run("range(0, 3/10, step: 0.1)"), "[0.0, 0.1, 0.2, 0.3]");
    // Every `n`-step decimal range has `n + 1` elements and ends at exactly `stop`.
    for n in 1..=200i32 {
        let tenths = format!("{}.{}", n / 10, n % 10);
        for (start, stop, step) in [
            ("0.0".to_string(), tenths.clone(), "0.1"),
            (tenths.clone(), "0.0".to_string(), "-0.1"),
            ("1000000.0".to_string(), format!("100000{tenths}"), "0.1"),
        ] {
            if start == "1000000.0" && n >= 100 {
                continue; // `100000{tenths}` only spells `1000000 + n/10` for one integer digit
            }
            for wrap in ["", "bf"] {
                let lit = |s: &str| match wrap {
                    "" => s.to_string(),
                    _ => format!("bf(\"{s}\", digits: 30)"),
                };
                let (a, b, s) = (lit(&start), lit(&stop), lit(step));
                let src = format!("let r = range({a}, {b}, step: {s}); [len(r), r[end] == {b}]");
                assert_eq!(run(&src), format!("[{}, true]", n + 1), "{src}");
            }
        }
    }
}

#[test]
fn inexact_ranges_do_not_overshoot_a_stop_between_steps() {
    assert_eq!(run("range(0.0, 1.0, step: 0.4)"), "[0.0, 0.4, 0.8]");
    assert_eq!(run("range(0.0, 0.29, step: 0.1)"), "[0.0, 0.1, 0.2]");
    assert_eq!(run("range(0.0, 0.29999999, step: 0.1)"), "[0.0, 0.1, 0.2]");
    assert_eq!(run("range(1.0, 1.0, step: 0.1)"), "[1.0]");
    assert_eq!(run("range(1.0, 0.0, step: 0.1)"), "[]");
    assert_eq!(
        run_err("range(0.0, 1e20, step: 1e-5)"),
        RuntimeError::Eval(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN })
    );
}

// --- Tiny float literals ---

#[test]
fn nonzero_literals_never_become_zero_or_infinity() {
    assert_eq!(run("1e-400"), "1.0e-400");
    assert_eq!(run("1e-400 == 0.0"), "false");
    assert_eq!(run("1e-400 * 1e400"), "1.0");
    for zero in ["0.0", "0e-400", "0.000e5", "0e99"] {
        assert_eq!(run(zero), "0.0", "{zero}");
    }
    for src in ["1e-99999999999", "1e99999999999"] {
        assert!(
            matches!(run_err(src), RuntimeError::Compile(CompileError::Lex(_))),
            "{src}"
        );
    }
    assert!(matches!(
        run_err("bf(\"1e-99999999999\", 53)"),
        RuntimeError::Eval(EvalError::DomainError(_))
    ));
}

// --- `agm` ---

#[test]
fn agm_handles_the_full_f64_range() {
    for x in ["1e200", "1e-200", "1e308", "3.0"] {
        assert_eq!(run(&format!("agm({x}, {x}) == {x}")), "true", "{x}");
    }
    // `f64` results agree with a 200-bit computation.
    for (x, y) in [
        ("1.0", "2.0"),
        ("1e200", "3e200"),
        ("1e-200", "3e-200"),
        ("1e-300", "1e300"),
        ("1e308", "1.7e308"),
        ("24.0", "6.0"),
    ] {
        let src = format!(
            "let want = agm(bf({x}, 200), bf({y}, 200)); abs(agm({x}, {y}) / want - 1) < 1e-15"
        );
        assert_eq!(run(&src), "true", "{src}");
    }
}

// --- Printing of indexed and range expressions ---

#[test]
fn printed_index_and_range_expressions_parse_back_to_the_same_value() {
    let cases = [
        ("(x + y)[1]", "(x + y)[1]"),
        ("(x^2)[1]", "(x^2)[1]"),
        ("(2*x)[1]", "(2*x)[1]"),
        ("(-x)[1]", "(-1*x)[1]"),
        ("(1/x)[1]", "(x^(-1))[1]"),
        ("(x + y)[1][2]", "(x + y)[1][2]"),
        ("(x + y)[1..n, 2]", "(x + y)[1..n, 2]"),
        ("x + y[1]", "x + y[1]"),
        ("2*(1..n)", "2*(1..n)"),
        ("(1..n) + x", "x + (1..n)"),
        // No redundant parentheses around targets that already bind tightly:
        ("x[1][2]", "x[1][2]"),
        ("sin(x + y)[1]", "sin(x + y)[1]"),
        ("x[n + 1]", "x[1 + n]"),
    ];
    for (src, expected) in cases {
        let printed = run(&format!("sym x, y, n; {src}"));
        assert_eq!(printed, expected, "{src}");
        assert_eq!(
            run(&format!("sym x, y, n; ({printed}) == ({src})")),
            "true",
            "{src} printed as {printed}"
        );
    }
}

// --- `piecewise` branches behind false guards ---

#[test]
fn dead_piecewise_branches_are_not_evaluated_by_traversals() {
    let inv = "sym x, y; let f = piecewise([Ne(x, 0) => 1/x, true => 0]); ";
    let cases = [
        ("subst(f, ^x => 0)", "0"),
        ("subst(f, ^x => 4)", "1/4"),
        ("subst([f, f + 1], ^x => 0)", "[0, 1]"),
        ("rewrite_bottom_up(f, ^x => 0)", "0"),
        ("rewrite_top_down(f, ^x => 0)", "0"),
        ("rewrite(f, ^x => 0)", "0"),
        // A live symbolic guard keeps its branch:
        ("subst(f, ^x => y)", "piecewise([Ne(0, y) => y^(-1), true => 0])"),
        ("subst(f, ^y => 0) == f", "true"),
        // Branches after one that becomes `true` are dead as well:
        (
            "subst(piecewise([Eq(x, 0) => 1, Gt(y, 0) => 1/x, true => 2]), ^x => 0)",
            "1",
        ),
        ("chop(piecewise([Ne(1e-15*x, 0) => 1/(1e-15*x), true => 7]))", "7"),
        ("eval_f64(piecewise([Lt(pi, 3) => ln(-1), true => 2]))", "2.0"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("{inv}{src}")), expected, "{src}");
    }
    assert!(matches!(
        run_err("sym x; subst(piecewise([Ne(x, 0) => 1/x]), ^x => 0)"),
        RuntimeError::Eval(EvalError::MatchError { .. })
    ));
    // A live branch still reports its error.
    assert_eq!(
        run_err("sym x, y; subst(piecewise([Ne(y, 0) => 1/x, true => 0]), ^x => 0)"),
        RuntimeError::Eval(EvalError::DivisionByZero)
    );
}

// --- Numeric evaluation of indexed symbols ---

#[test]
fn numeric_evaluation_keeps_indices_exact() {
    let cases = [
        ("eval_f64(x[1])", "x[1]"),
        ("eval_f64(2*x[1] + 1/2)", "0.5 + 2.0*x[1]"),
        ("eval_f64(x[n + 1, 2])", "x[1 + n, 2]"),
        ("eval_f64(x[1..n])", "x[1..n]"),
        ("eval_f64(x[y[1]])", "x[y[1]]"),
        ("eval_f64(x[floor(pi)])", "x[3]"),
        ("eval_bf(x[1], 64)", "x[1]"),
        ("eval_bf(x[1] + pi, 64) - x[1] == eval_bf(pi, 64)", "true"),
        // The same integer is still converted outside the index:
        ("eval_f64(1 + x[1])", "1.0 + x[1]"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x, y, n; {src}")), expected, "{src}");
    }
}

// --- Guards with nested rules that pin an outer parameter ---

#[test]
fn guards_wait_for_parameters_pinned_by_nested_rules() {
    let cases = [
        ("((xs, a) => 1 where subst(xs, ^a => 0) == 0)(2, 2)", "1"),
        ("((xs, a) => 1 where subst(xs, [^a => 0]) == [0, 3])([2, 3], 2)", "1"),
        (
            "((xs, a) => 1 where map(xs, [[^a, k] => k, _ => 0]) == [5])([[2, 5]], 2)",
            "1",
        ),
        ("((e, a) => 1 where subst(e, sin(^a) => 0) == 0)(sin(x), x)", "1"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x; {src}")), expected, "{src}");
    }
}

// --- `subst` on large inputs ---

#[test]
fn subst_has_no_size_or_depth_limit() {
    assert_eq!(run("sym x; len(subst(1..200000, ^x => 1))"), "200000");
    assert_eq!(
        run("sym x; let e = nest(t => sin(t), x, 2000); subst(e, ^x => 0)"),
        "0"
    );
    assert_eq!(
        run("sym x; let xs = map(1..20000, k => x + k); subst(xs, ^x => 0) == (1..20000)"),
        "true"
    );
}

// --- Oversized results ---

#[test]
fn oversized_results_are_errors_not_panics() {
    let max = i64::MAX;
    for src in [
        format!("1..{max}"),
        "1..100000001".to_string(),
        format!("range({max}, 1, step: -1)"),
        format!("range(-{max}, {max})"),
        "range(0, 1, step: 1/10^12)".to_string(),
        "range(0, 10^30)".to_string(),
        "range(bf(0, 64), bf(1, 64), step: bf(\"1e-15\", 64))".to_string(),
        "range(0.0, 1.0, step: 1e-300)".to_string(),
        format!("zeros({max})"),
        "ones(1000000000000)".to_string(),
        "zeros([1000000, 1000000])".to_string(),
        format!("zeros([{max}, {max}])"),
        format!("zeros([{max}, 0])"),
        format!("eye({max})"),
        "eye(1000000)".to_string(),
        format!("diag([1, 2], {max})"),
        format!("tabulate({max}, i => i)"),
        format!("linspace(0, 1, {max})"),
        format!("linspace(0.0, 1.0, {max})"),
        format!("logspace(0, 1, {max})"),
        format!("sym_vec(\"x\", {max})"),
        format!("sym_mat(\"x\", [{max}, 2])"),
        format!("nest_list(x => x, 0, {max})"),
        format!("pad_left(\"a\", {max})"),
        format!("pad_right([1], {max}, pad: 0)"),
        "outer(1..100000, 1..100000, (a, b) => 1)".to_string(),
    ] {
        assert_eq!(
            run_err(&src),
            RuntimeError::Eval(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN }),
            "{src}"
        );
    }
    for src in [
        format!("real_digits(1.5, at: {max})"),
        format!("real_digits(1/4, at: {max})"),
    ] {
        assert!(
            matches!(
                run_err(&src),
                RuntimeError::Eval(EvalError::DomainError(_))
            ),
            "{src}"
        );
    }
}

#[test]
fn huge_arguments_with_small_results_still_work() {
    let max = i64::MAX;
    let cases = [
        (format!("range(1, {max}, step: {})", max - 1), format!("[1, {max}]")),
        (format!("zeros([0, {max}])"), "[]".to_string()),
        (format!("chunk([1, 2, 3], {max})"), "[[1, 2, 3]]".to_string()),
        (format!("chunk(\"abc\", {max})"), "[\"abc\"]".to_string()),
        (format!("chunk([1, 2, 3], 2, step: {max})"), "[[1, 2]]".to_string()),
        (format!("chunk([[1], 2, 3], 2, step: {max})"), "[[[1], 2]]".to_string()),
        (format!("chunk(\"abc\", 2, step: {max})"), "[\"ab\"]".to_string()),
        ("len(1..2000000)".to_string(), "2000000".to_string()),
        ("real_digits(1/4, at: 1)".to_string(), "[[0, 0, 2, 5], 2]".to_string()),
        (format!("real_digits(1/4, at: -{max})"), format!("[[], -{}]", max - 1)),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&src), expected, "{src}");
    }
}

// --- Defaults that use names bound inside earlier patterns ---

#[test]
fn defaults_may_use_names_bound_by_earlier_patterns() {
    let cases = [
        ("fn f([a, b], k: a) => k; f([1, 2])", "1"),
        ("fn f([a, b], k: a) => k; f([1, 2], k: 3)", "3"),
        ("fn f([a, ..r], k: r, j: k) => j; f([1, 2, 3])", "[2, 3]"),
        ("fn f(x, [a, b], k: a + x) => k; f(10, [1, 2])", "11"),
        ("fn f([a, b], k: (x => x + a)) => k(5); f([1, 2])", "6"),
        ("sym x; rewrite_once([x, 2], ([a, b], k: b) => k)", "2"),
        ("fn f(a, k: a) => k; f(7)", "7"),
        // A clause whose pattern misses never evaluates its defaults.
        ("[([a, b], k: 1/0) => k, (x) => \"other\"](5)", "\"other\""),
    ];
    for (src, expected) in cases {
        assert_eq!(run(src), expected, "{src}");
    }
}

// --- Repeated variables in sums and products ---

#[test]
fn repeated_variables_never_absorb_several_operands() {
    let cases = [
        ("rewrite(x + y + z, u + u => 1)", "x + y + z"),
        ("rewrite(x*y*z, u*u => 1)", "x*y*z"),
        ("rewrite(x + y + z, u + u + v => 1)", "x + y + z"),
        ("[(u + u => 1), (_ => \"miss\")](x + y + z)", "\"miss\""),
        ("(f(u) + u + v => [u, v])(f(x) + x + y + z)", "[x, y + z]"),
        ("(u + v => \"hit\")(x + y + z)", "\"hit\""),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, x, y, z; {src}")), expected, "{src}");
    }
}

// --- Simultaneous substitution ---

#[test]
fn subst_never_rewrites_its_own_results() {
    let cases = [
        ("subst(a*x, [^a => 1, ^x => y, ^y => x])", "y"),
        ("subst(x + y, [^x => y, ^y => 0])", "y"),
        ("subst(x + y, [^x => 0, ^y => x])", "x"),
        ("subst(f(f(x)), f(^x) => x)", "f(x)"),
        ("subst([x, y], [^x => y, ^y => x])", "[y, x]"),
        ("subst(piecewise([a => x, true => 0]), [^a => true, ^x => y, ^y => x])", "y"),
        // Unchanged compound nodes and single rules still match.
        ("subst(f(x) + y, [f(^x) => 3, ^y => 4])", "7"),
        ("subst(x^2 + 2y, ^x => y, ^y => x)", "2*x + y^2"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym a, f, x, y; {src}")), expected, "{src}");
    }
}

// --- Exact vs. inexact numbers in pins and repeated variables ---

#[test]
fn pins_and_repeated_variables_keep_exact_and_inexact_apart() {
    let cases = [
        ("[(a, a) => \"same\", (a, b) => \"diff\"](0, 0.0)", "\"diff\""),
        ("[(a, a) => \"same\", (a, b) => \"diff\"](0.0, 0.0)", "\"same\""),
        ("let z = 0; [^z => \"hit\", _ => \"miss\"](0.0)", "\"miss\""),
        ("let z = 0; [^z => \"hit\", _ => \"miss\"](0)", "\"hit\""),
        ("let o = 1; [^o => \"hit\", _ => \"miss\"](1.0)", "\"miss\""),
        ("sym x; let o = 1; [^o + u => \"hit\", _ => \"miss\"](1.0 + x)", "\"miss\""),
        ("sym x; let o = 1; [^o + u => \"hit\", _ => \"miss\"](1 + x)", "\"hit\""),
        ("[([..r], r) => \"same\", _ => \"diff\", (a, b) => \"diff\"]([0], [0.0])", "\"diff\""),
    ];
    for (src, expected) in cases {
        assert_eq!(run(src), expected, "{src}");
    }
}

// --- Function symbols sharing a name ---

#[test]
fn applied_symbols_with_the_same_name_stay_distinct() {
    let cases = [
        ("let g = { sym f; f(t) }; g == f(t)", "false"),
        ("f(t) == f(t)", "true"),
        ("let g = { sym f; f(t) }; [f(u) => \"outer\", _ => \"other\"](g)", "\"other\""),
        ("(f(u) => u)(f(t))", "t"),
        ("free_of(f(t), f)", "false"),
        ("free_of([1, t + f(1)], f)", "false"),
        ("{ sym g; free_of(f(t), g) }", "true"),
        // Heads are still reported and accepted by name.
        ("head(f(t))", "\"f\""),
        ("with_head(f(t), head(f(t))) == f(t)", "true"),
        ("with_head([t], f) == f(t)", "true"),
        ("with_head([t], \"f\") == f(t)", "true"),
        ("{ sym sin; with_head([t], sin) == sin(t) }", "true"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, t; {src}")), expected, "{src}");
    }
}

#[test]
fn many_applied_symbols_do_not_collide() {
    // More heads than fit in 16 bits.
    let src = "fn fresh(i) => { sym f; f(i) }\n\
               let a = fresh(0)\n\
               map(1..70000, fresh)\n\
               [a == fresh(0), head(fresh(1)), args(fresh(2))]";
    assert_eq!(run(src), "[false, \"f\", [2]]");
}

// --- Work that used to double with every level of nesting or sharing ---

/// Fails instead of hanging if `f` is exponential again.
fn within_seconds(secs: u64, f: impl FnOnce() + Send + 'static) {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        f();
        let _ = done.send(());
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(secs))
        .expect("finished without panicking, in time");
}

#[test]
fn nested_plain_piecewise_calls_parse_quickly() {
    within_seconds(20, || {
        let nest = |open: &str, core: &str, close: &str| {
            format!("{}{core}{}", open.repeat(60), close.repeat(60))
        };
        assert_eq!(run(&nest("piecewise([[true, ", "7", "]])")), "7");
        assert_eq!(run(&nest("piecewise([[true, piecewise([true => ", "7", "])]])")), "7");
        // A syntax error at the innermost level makes every level rewind.
        assert!(matches!(
            run_err(&nest("piecewise([[true, ", "7 +", "]])")),
            RuntimeError::Compile(_)
        ));
    });
}

#[test]
fn comparing_shared_expressions_with_lists_is_fast() {
    within_seconds(20, || {
        let pair = |x: &str, y: &str| {
            format!(
                "sym f; let a = nest(e => f(e, e), take({x}, 2), 200); \
                 let b = nest(e => f(e, e), take({y}, 2), 200); "
            )
        };
        let same = pair("[1, 2, 3]", "[1, 2, 9]");
        let different = pair("[1, 2, 3]", "[1, 5, 9]");
        assert_eq!(run(&format!("{same} a == b")), "true");
        assert_eq!(run(&format!("{different} a == b")), "false");
        // Sorting the terms of a sum uses the total order.
        assert_eq!(run(&format!("{same} a - b")), "0");
        // The same through nested lists.
        assert_eq!(
            run("let g = (s) => nest(e => [e, e, 0.5], take(s, 2), 200)\n\
                 [g([1, 2, 3]) == g([1, 2, 9]), g([1, 2, 3]) == g([1, 5, 9])]"),
            "[true, false]"
        );
    });
}

#[test]
fn printing_a_huge_shared_expression_fails_cleanly() {
    within_seconds(20, || {
        let huge = "sym f, x; let big = nest(e => f(e, e), x, 200);";
        assert_eq!(
            run_err(&format!("{huge} to_str(big)")),
            RuntimeError::Eval(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN })
        );
        let mut arena = DagArena::new();
        let big = eval_module(&mut arena, &format!("{huge} big")).unwrap().last_value.unwrap();
        assert!(arena.try_format_value(big).is_err());
        let short = arena.format_value(big);
        assert!(short.starts_with("f(f(f(") && short.ends_with("..."), "{short}");
        assert!(short.len() < 2_000);
        // Error messages that quote the value stay short, too.
        assert!(run_err(&format!("{huge} (0 => 1)(big)")).to_string().len() < 2_000);
    });
}

#[test]
fn printing_a_deep_expression_uses_linear_memory() {
    within_seconds(20, || {
        let text = run("sym f, x; nest(e => f(e), x, 50000)");
        assert_eq!(text, format!("{}x{}", "f(".repeat(50_000), ")".repeat(50_000)));
    });
}

#[test]
fn printing_places_separators_and_parentheses() {
    let cases = [
        ("[]", "[]"),
        ("[[], [1, [2, x]], [[1, 2], [3, 4]], x]", "[[], [1, [2, x]], [[1, 2], [3, 4]], x]"),
        ("[[x, 1], [2, y]]", "[[x, 1], [2, y]]"),
        ("f(k: 1)", "f(k: 1)"),
        ("f(x, [1, y], k: x + 1)", "f(x, [1, y], k: 1 + x)"),
        ("f()", "f()"),
        ("x*(x + y)^2", "x*(x + y)^2"),
        ("(x + y)[1, 2]", "(x + y)[1, 2]"),
        ("x^(-1)", "x^(-1)"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, x, y; {src}")), expected, "{src}");
    }
}

// --- Symbolic equality of lists ---

#[test]
fn eq_and_ne_on_lists_only_decide_what_is_certain() {
    let cases = [
        ("Eq([sqrt(2)*sqrt(3)], [sqrt(6)])", "Eq([2^(1/2)*3^(1/2)], [6^(1/2)])"),
        ("Ne([sqrt(2)*sqrt(3)], [sqrt(6)])", "Ne([2^(1/2)*3^(1/2)], [6^(1/2)])"),
        ("Eq([1, sqrt(2)], [2, sqrt(3)])", "false"),
        ("Ne([sqrt(2), 1], [sqrt(3), 2])", "true"),
        ("Eq([x, 1], [x, 1])", "true"),
        ("Eq([x, 1], [y, 1])", "Eq([x, 1], [y, 1])"),
        ("Eq([1, 2], [1.0, 2.0])", "true"),
        ("Eq([[1, 2], [3, 4]], [[1, 2], [3, 5]])", "false"),
        ("Eq([[1, 2], [3, 4]], [x, [3, 4]])", "Eq([x, [3, 4]], [[1, 2], [3, 4]])"),
        ("Eq([[1, 2], [3, 4]], [1, 2])", "false"),
        ("Eq([1, 2], [1, 2, 3])", "false"),
        ("Eq([1, \"a\"], [1, \"b\"])", "false"),
        ("Eq([1], [\"a\"])", "false"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x, y; {src}")), expected, "{src}");
    }
}

// --- Exact rational powers ---

#[test]
fn exact_roots_fold_however_the_power_is_built() {
    let cases = [
        ("subst(sqrt(x), ^x => 4)", "2"),
        ("subst(sqrt(x), ^x => 4) == 2", "true"),
        ("4^(1/2) == sqrt(4)", "true"),
        ("4^(-1/2)", "1/2"),
        ("8^(2/3)", "4"),
        ("(4/9)^(3/2)", "8/27"),
        ("(10^40)^(1/2) == 10^20", "true"),
        ("sqrt(0)", "0"),
        ("2^(1/2)", "2^(1/2)"),
        ("(4/3)^(1/2)", "(4/3)^(1/2)"),
        ("3^(1/10^30)", "3^(1/1000000000000000000000000000000)"),
        // Principal roots of negative numbers are not real.
        ("(-4)^(1/2)", "(-4)^(1/2)"),
        ("(-8)^(1/3)", "(-8)^(1/3)"),
        // A root whose power would be too large to compute stays symbolic.
        ("4^(10^12 + 1/2) == 4^(10^12 + 1/2)", "true"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x; {src}")), expected, "{src}");
    }
}

#[test]
fn nested_powers_fold_only_without_a_branch_cut() {
    let cases = [
        ("(p^a)^(1/2)", "(p^a)^(1/2)"),
        ("(p^a)^2", "p^(2*a)"),
        ("(p^r)^(1/2)", "p^(1/2*r)"),
        ("(p^2)^(1/2)", "p"),
        ("(r^2)^(1/2)", "(r^2)^(1/2)"),
        ("(p^(10*(-1)^(1/2)))^(1/2)", "(p^(10*(-1)^(1/2)))^(1/2)"),
    ];
    for (src, expected) in cases {
        let src = format!("sym p: Positive, r: Real, a; {src}");
        assert_eq!(run(&src), expected, "{src}");
    }
}

// --- Exact numbers outside the f64 range combined with floats ---

#[test]
fn exact_numbers_outside_the_float_range_keep_their_value() {
    let exact = [
        ("0.0 * 10^400", "0.0"),
        ("1.0 / 10^(-400)", "1.0e400"),
        ("10^400 * 1.0", "1.0e400"),
        ("10^400 + 0.5", "1.0e400"),
        ("10^(-400) * 1.0 == 0.0", "false"),
        ("mod(5.0, 10^400)", "5.0"),
        ("atan2(10^400, -1.0) == atan2(1.0, 0.0)", "true"),
        ("agm(10^400, 1.0) > 10^300", "true"),
        // In range, results are still plain `f64`s.
        ("10^300 * 0.5 == 5e299", "true"),
        ("1/3 * 3.0", "1.0"),
    ];
    for (src, expected) in exact {
        assert_eq!(run(src), expected, "{src}");
    }
    // `1e200` is not exactly `10^200`, so allow for rounding.
    for src in ["10^400 / 1e200", "(10^400)^0.5"] {
        assert_eq!(run(&format!("abs({src} / 10^200 - 1) < 1e-15")), "true", "{src}");
    }
}

// --- Flattening to a limited depth ---

#[test]
fn flatten_depth_does_not_depend_on_matrix_packing() {
    let cases = [
        ("flatten([[[1, 2], [3, 4]], [5]], depth: 1)", "[[1, 2], [3, 4], 5]"),
        ("flatten([[[1, 2], [3]], [5]], depth: 1)", "[[1, 2], [3], 5]"),
        ("flatten([[[1], [2, 3]], [[4], [5]]], depth: 1)", "[[1], [2, 3], [4], [5]]"),
        ("flatten([[[1, 2], [3, 4]], [5]], depth: 2)", "[1, 2, 3, 4, 5]"),
        ("flatten([[[[1, 2], [3, 4]]], [5]], depth: 1)", "[[[1, 2], [3, 4]], 5]"),
        ("flatten([[[[1, 2], [3, 4]]], [5]], depth: 2)", "[[1, 2], [3, 4], 5]"),
        ("flatten([[[\"a\", x], [1, 2]], [0.5]], depth: 1)", "[[\"a\", x], [1, 2], 0.5]"),
        ("flatten([take([1, [2]], 1), [3]], depth: 1)", "[1, 3]"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x; {src}")), expected, "{src}");
    }
}

// --- Patterns on heads that sort their two arguments ---

#[test]
fn symmetric_heads_match_in_either_order() {
    let cases = [
        ("rewrite(Eq(x, 0), Eq(u, 0) => 1)", "1"),
        ("rewrite(Eq(x, 0), Eq(0, u) => 1)", "1"),
        ("(Eq(u, 0) => u)(Eq(x, 0))", "x"),
        ("(Ne(u, 0) => u)(Ne(0, x))", "x"),
        ("(agm(u, 2) => u)(agm(2, x))", "x"),
        ("(agm(u, 1) => u)(agm(1, 2))", "2"),
        // Stored order is preferred when both fit.
        ("(Eq(a, b) => [a, b])(Eq(y, x))", "[x, y]"),
        ("(Eq(a, f(u)) => [a, u])(Eq(f(x), f(y)))", "[f(x), y]"),
        // Guards and the rest of the pattern can force the swapped order.
        ("(Eq(a, b) => [a, b] where is_sym(a))(Eq(x, 0))", "[x, 0]"),
        ("([Eq(a, b), a] => b)([Eq(x, y), y])", "x"),
        ("((Eq(a, b), a) => b)(Eq(x, y), y)", "x"),
        ("([Eq(a, b), Eq(b, c), c] => a)([Eq(x, y), Eq(x, z), z])", "y"),
        ("(f(Eq(u, 0)) + v => [u, v])(f(Eq(x, 0)) + y)", "[x, y]"),
        ("subst(f(Eq(x, 0)), Eq(^x, 0) => y)", "f(y)"),
        ("[(Eq(u, u) => 1), (_ => 2)](Eq(x, y))", "2"),
        ("[(Eq(u, 1) => 1), (_ => 2)](Eq(x, 0))", "2"),
        // Ordered relations still match in written order only.
        ("[(Lt(u, 0) => 1), (_ => 2)](Lt(0, x))", "2"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, x, y, z; {src}")), expected, "{src}");
    }
}

// --- Patterns that repeat a term or factor ---

#[test]
fn repeated_terms_and_factors_match_their_merged_form() {
    let cases = [
        ("rewrite(x*x, u*u => \"sq\")", "\"sq\""),
        ("rewrite(x + x, u + u => \"dbl\")", "\"dbl\""),
        ("(u*u*v => [u, v])(x^2*y)", "[x, y]"),
        ("(u + u + v => [u, v])(2*x + y)", "[x, y]"),
        ("(u^2*u => u)(x^3)", "x"),
        ("(2*u + 3*u => u)(5*x)", "x"),
        ("(u - 3*u => u)(-2*x)", "x"),
        ("(sin(u)*sin(u) + cos(u)*cos(u) => u)(sin(x)^2 + cos(x)^2)", "x"),
        ("(3*u*u => u)(3*x^2)", "x"),
        ("(f(u)/f(u)^3 => u)(f(x)^(-2))", "x"),
        // Independent wildcards must not be merged.
        ("(f(_)*f(_) => \"hit\")(f(x)*f(y))", "\"hit\""),
        ("(_ + _ => \"hit\")(x + y)", "\"hit\""),
        // Merging must not turn these into patterns that match everything.
        ("[(sqrt(u)*sqrt(u) => 1), (_ => 2)](y)", "2"),
        ("[(u - u => 1), (_ => 2)](y)", "2"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, x, y; {src}")), expected, "{src}");
    }
}

// --- Slices that form a matrix or a ruleset ---

#[test]
fn slices_of_mixed_lists_act_like_the_same_list_written_out() {
    let cases = [
        ("transpose(take([[1, 2], [3, 4], [5]], 2))", "[[1, 3], [2, 4]]"),
        ("transpose(([[5], [1, 2], [3, 4]])[2..end])", "[[1, 3], [2, 4]]"),
        ("transpose(set_part([[1, 2]], [1], [1, 2, 3]))", "[[1], [2], [3]]"),
        ("transpose(chunk([[1, 2], [3, 4], [5], [6]], 2)[1])", "[[1, 3], [2, 4]]"),
        ("transpose(reverse([[1, 2], [3, x], [5]])[2..3])", "[[3, 1], [x, 2]]"),
        ("([..r, _] => transpose(r))([[1, 2], [3, 4], 5])", "[[1, 3], [2, 4]]"),
        ("let fs = [7, 1 => \"a\", 2 => \"b\"]; rest(fs)(2)", "\"b\""),
        ("let fs = [7, 1 => \"a\", 2 => \"b\"]; rewrite_once(1, fs[2..2])", "\"a\""),
        ("free_of(take([[1, 2], [3, 4], [x]], 2), x)", "true"),
        // Still ragged or mixed: unchanged.
        ("take([[1, 2], [3], 4], 2)", "[[1, 2], [3]]"),
        ("set_part([[1, 2], [3, 4]], [1], 0)", "[0, [3, 4]]"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x; {src}")), expected, "{src}");
    }
}

// --- `rewrite_top_down` leaves replacements untouched within a pass ---

#[test]
fn rewrite_top_down_does_not_descend_into_replacements() {
    let cases = [
        // Self-embedding rules terminate in a single step instead of looping:
        ("rewrite_top_down(x, ^x => sin(x))", "sin(x)"),
        ("rewrite_top_down(x + y, ^x => sin(x))", "y + sin(x)"),
        ("rewrite_top_down([x, x + 1], ^x => x + dx)", "[x + dx, 1 + x + dx]"),
        // Outermost match stops along each spine, contrasting with `rewrite_bottom_up`:
        ("rewrite_top_down(f(f(x)), f(u) => g(u))", "g(f(x))"),
        ("rewrite_bottom_up(f(f(x)), f(u) => g(u))", "g(g(x))"),
        // Outer rule shields inner subtrees from fallback rules in the same pass:
        (
            "rewrite_top_down(h(x) + x, [h(u) => h(u), ^x => y])",
            "y + h(x)",
        ),
        (
            "rewrite_top_down(sin(2*x) + sin(y), [sin(2*u) => 2*sin(u)*cos(u), sin(u) => u])",
            "y + 2*sin(x)*cos(x)",
        ),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, g, h, x, y, dx; {src}")), expected, "{src}");
    }
}

// --- Post-review fixes: compound `subst`, heads, patterns, grids, DAG flatten, and packing ---

#[test]
fn subst_matches_compound_targets_before_subexpressions() {
    let cases = [
        ("subst(f(x) + x, [f(^x) => y, ^x => 0])", "y"),
        ("subst(x^2 + x, [^x^2 => y, ^x => 3])", "3 + y"),
        ("subst(f(f(x)), [f(f(^x)) => y, f(^x) => 0])", "y"),
        ("subst(sin(x) + cos(x) + x, [sin(^x) => y, ^x => 0])", "1 + y"),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym f, x, y; {src}")), expected, "{src}");
    }
}

#[test]
fn head_by_name_resolves_to_symbol_even_if_interned_earlier() {
    assert_eq!(
        run("let e = with_head([1], \"f\"); sym f; [e == f(1), with_head(f(1), head(f(1))) == f(1)]"),
        "[false, true]"
    );
    assert_eq!(
        run("sym f, t; [free_of(f(t), f), contains(f(t), f), symbols(f(t))]"),
        "[false, true, [t]]"
    );
}

#[test]
fn add_patterns_fold_numeric_literals_and_bigfloat_div_avoids_double_rounding() {
    let cases = [
        ("(1 + 2 + u => u)(3 + x)", "x"),
        ("(2*(u + 1) + 3 => u)(2*x + 5)", "x"),
        ("((u + 1)/2 + 1/2 => u)((x + 1)/2 + 1/2)", "x"),
        ("((u + 1)/2 - 1/2 => u)((x + 1)/2 - 1/2)", "x"),
        ("(0 + u => u)(x)", "x"),
        (
            "((49.00000000000000000000 / 49.00000000000000000000) * u => u)((49.00000000000000000000 / 49.00000000000000000000) * x)",
            "x",
        ),
    ];
    for (src, expected) in cases {
        assert_eq!(run(&format!("sym x; {src}")), expected, "{src}");
    }
    assert!(matches!(
        run_err("sym x; (0.0 + u => u)(x)"),
        RuntimeError::Eval(EvalError::MatchError { .. })
    ));
}

#[test]
fn range_and_linspace_handle_equal_bounds_tiny_steps_and_extreme_exponents() {
    within_seconds(10, || {
        assert_eq!(run("range(1.0, 1.0, step: 1e-20)"), "[1.0]");
        assert_eq!(
            run("range(bf(1, 53), bf(1, 53), step: bf(\"1e-100\", 53))"),
            "[1.0]"
        );
        assert_eq!(
            run("range(bf(1, 53), bf(1, 200) + bf(\"1e-50\", 200), step: bf(\"1e-55\", 200))"),
            "[1.0]"
        );
        assert_eq!(
            run_err("range(bf(1, 53), bf(2, 53), step: bf(\"1e-100\", 53))"),
            RuntimeError::Eval(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN })
        );
        assert_eq!(
            run("linspace(0.0, 10^(-400), 3)"),
            "[0.0, 5.0e-401, 1.0e-400]"
        );
        assert_eq!(
            run("linspace(0.0, 10^400, 3)"),
            "[0.0, 5.0e399, 1.0e400]"
        );
        assert_eq!(
            run("range(0.0, 3*10^(-400), step: 10^(-400))"),
            "[0.0, 1.0e-400, 2.0e-400, 3.0e-400]"
        );
        assert_eq!(
            run("linspace(-1e308, 1e308, 3) == [-1e308, 0.0, 1e308]"),
            "true"
        );
        assert_eq!(
            run("range(-1e308, 1e308, step: 1.5e308) == [-1e308, 0.5e308]"),
            "true"
        );
    });
}

#[test]
fn flatten_on_shared_dag_enforces_size_limit_quickly() {
    within_seconds(10, || {
        assert_eq!(
            run_err("let big = nest(x => [x, x, 0.5], [1], 200); flatten(big)"),
            RuntimeError::Eval(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN })
        );
    });
}

#[test]
fn eval_bf_guard_rounding_skips_dead_piecewise_and_compound_indices_reduce() {
    assert_eq!(
        run("sym f; let s = 1 + 1/2^66; eval_bf(piecewise([Ne(f(s), f(1)) => piecewise([Ne(f(s), f(1)) => 1]), true => 7]), 64)"),
        "7.0"
    );
    let idx_cases = [
        ("eval_f64(x[floor(pi) + 1])", "x[4]"),
        ("eval_f64(x[2*ceil(sqrt(2)) - 1])", "x[3]"),
        ("eval_bf(x[10^30 + floor(pi)], 53)", "x[1000000000000000000000000000003]"),
        ("eval_f64(x[piecewise([Lt(pi, 3) => ln(-1), true => 2])])", "x[2]"),
    ];
    for (src, expected) in idx_cases {
        assert_eq!(run(&format!("sym x; {src}")), expected, "{src}");
    }
}

#[test]
fn tabulated_and_reshaped_rulesets_and_single_chunk_matrices_stay_packed() {
    assert_eq!(
        run("let M = tabulate([2, 2], (i, j) => (x => x + i + j)); M[1](10)"),
        "12"
    );
    assert_eq!(
        run("let M = reshape([1 => \"a\", 2 => \"b\", 3 => \"c\", 4 => \"d\"], [2, 2]); [M[1](2), M[2](4)]"),
        "[\"b\", \"d\"]"
    );
    assert_eq!(
        run("transpose(chunk([1, 2, 3], 5))"),
        "[[1], [2], [3]]"
    );

    // Rust `Guard::cmp(CmpOp::Eq, ...)` builder preserves strict `0` vs `0.0` separation:
    let mut arena = DagArena::new();
    let rule = cardinal_core::pattern::Rule::new(
        "r",
        cardinal_core::pattern::Pat::var("x"),
        cardinal_core::pattern::Rhs::int(1),
    )
    .where_guard(cardinal_core::pattern::Guard::cmp(
        cardinal_core::pattern::CmpOp::Eq,
        cardinal_core::pattern::Rhs::var("x"),
        cardinal_core::pattern::Rhs::int(0),
    ));
    let rv = arena.compile_rule(rule).unwrap();
    assert_eq!(arena.call_callable(rv, &[cardinal_core::Value::Int(0)], &[]).unwrap(), cardinal_core::Value::Int(1));
    assert!(arena.call_callable(rv, &[cardinal_core::Value::float(0.0)], &[]).is_err());
}
