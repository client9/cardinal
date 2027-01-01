//! Regression tests for bugs found in the January 2027 full code review.

use cardinal_core::{
    eval_expr, eval_module, CompileError, DagArena, EvalError, RuntimeError, MAX_CALL_DEPTH,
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
        RuntimeError::Eval(EvalError::IntegerOverflow)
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
