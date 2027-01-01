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
