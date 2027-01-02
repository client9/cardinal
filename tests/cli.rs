//! Stage 5A End-to-End Integration Tests for the one-shot `cardinal` CLI (`SPEC.md` §9).

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn cardinal_bin() -> &'static str {
    env!("CARGO_BIN_EXE_cardinal")
}

#[test]
fn cli_eval_inline_pure_last_value_full_form_and_empty_declaration_output() {
    let out = Command::new(cardinal_bin())
        .args(["-e", "sym x; 2(x + 1) + 3x - 2"])
        .output()
        .expect("run cardinal -e");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "5*x\n");
    assert!(out.stderr.is_empty());

    // `--full-form` emits zero-sugar canonical M-expression:
    let ff_out = Command::new(cardinal_bin())
        .args(["--full-form", "-e", "sym x; 1/3 - 2x^2"])
        .output()
        .expect("run cardinal --full-form -e");
    assert_eq!(ff_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&ff_out.stdout),
        "Add(Rational(1, 3), Multiply(-2, Power(x, 2)))\n"
    );
    assert!(ff_out.stderr.is_empty());

    // Ending in a declaration produces empty stdout:
    let decl_only = Command::new(cardinal_bin())
        .args(["--eval=let a = 1..5"])
        .output()
        .expect("run cardinal --eval=");
    assert_eq!(decl_only.status.code(), Some(0));
    assert!(decl_only.stdout.is_empty());
    assert!(decl_only.stderr.is_empty());

    // Arbitrary-precision `EvaluateBigFloat` through CLI:
    let bf_out = Command::new(cardinal_bin())
        .args(["-e", "EvaluateBigFloat(Pi, digits: 30)"])
        .output()
        .expect("run cardinal -e EvaluateBigFloat");
    assert_eq!(bf_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&bf_out.stdout),
        "3.14159265358979323846264338328\n"
    );
}

#[test]
fn cli_file_and_piped_stdin_execution() {
    let script_path = std::env::temp_dir().join(format!(
        "cardinal_stage5_cli_test_{}.cdl",
        std::process::id()
    ));
    let source = "\
sym x
fn Diff = [
  (c, v)     => 0                       where IsSymbol(v) && FreeOf(c, v),
  (v, v)     => 1                       where IsSymbol(v),
  (u + w, v) => Diff(u, v) + Diff(w, v) where IsSymbol(v),
  (u * w, v) => Diff(u, v) * w + u * Diff(w, v) where IsSymbol(v),
  (u^n, v)   => n * u^(n - 1) * Diff(u, v) where IsSymbol(v) && IsInteger(n),
]
x^4 + 3x^2 | Diff(_, x) | Substitute(_, ^x => 2)
";
    fs::write(&script_path, source).expect("write temp .cdl script");

    let file_out = Command::new(cardinal_bin())
        .arg(&script_path)
        .output()
        .expect("run cardinal <file.cdl>");
    let _ = fs::remove_file(&script_path);
    assert_eq!(file_out.status.code(), Some(0));
    // d/dx (x^4 + 3x^2) = 4x^3 + 6x; at x = 2 -> 32 + 12 = 44
    assert_eq!(String::from_utf8_lossy(&file_out.stdout), "44\n");
    assert!(file_out.stderr.is_empty());

    // Piped stdin with zero CLI args:
    let mut child = Command::new(cardinal_bin())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cardinal with piped stdin");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"1..5 | Map(_, k => k^3)\n")
        .expect("write to stdin");
    let piped_out = child.wait_with_output().expect("wait piped cardinal");
    assert_eq!(piped_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&piped_out.stdout),
        "[1, 8, 27, 64, 125]\n"
    );
    assert!(piped_out.stderr.is_empty());
}

#[test]
fn cli_warnings_compile_errors_runtime_errors_and_exit_codes() {
    // 1. PatternShadowsSymbol warning goes to stderr with caret; pure value stays on stdout (exit 0):
    let warn_out = Command::new(cardinal_bin())
        .args(["-e", "sym x\nlet f = x => x + 1\nf(10)"])
        .output()
        .expect("run shadow warning");
    assert_eq!(warn_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&warn_out.stdout), "11\n");
    let warn_err = String::from_utf8_lossy(&warn_out.stderr);
    assert!(warn_err.contains("<eval>:2:9: warning:"));
    assert!(warn_err.contains("shadows outer `sym x`"));
    assert!(warn_err.contains("^"));

    // 2. Static compile error (`UndeclaredIdent`) -> exit code 2, line:col + caret on stderr:
    let comp_out = Command::new(cardinal_bin())
        .args(["-e", "let a = 5\nSni(a)"])
        .output()
        .expect("run compile error");
    assert_eq!(comp_out.status.code(), Some(2));
    assert!(comp_out.stdout.is_empty());
    let comp_err = String::from_utf8_lossy(&comp_out.stderr);
    assert!(comp_err.contains("<eval>:2:1: error: undeclared identifier `Sni`"));
    assert!(comp_err.contains("^^^"));

    // 3. Runtime error (`DivisionByZero`) -> exit code 1, exact subexpression line:col + caret on stderr:
    let rt_out = Command::new(cardinal_bin())
        .args(["-e", "let a = 10\nlet b = a / 0\nb"])
        .output()
        .expect("run runtime error");
    assert_eq!(rt_out.status.code(), Some(1));
    assert!(rt_out.stdout.is_empty());
    let rt_err = String::from_utf8_lossy(&rt_out.stderr);
    assert!(rt_err.contains("<eval>:2:9: error: division by zero"));
    assert!(rt_err.contains("^^^^^"));

    // 4. Help / Version exit 0; unknown flag / missing file exit 2:
    let help_out = Command::new(cardinal_bin()).arg("--help").output().unwrap();
    assert_eq!(help_out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help_out.stdout).contains("Usage:"));

    let bad_flag = Command::new(cardinal_bin())
        .arg("--nonexistent")
        .output()
        .unwrap();
    assert_eq!(bad_flag.status.code(), Some(2));
}

#[test]
fn cli_doc_index_category_symbol_and_unknown_suggestions() {
    // 1. `cardinal --doc` lists all categories:
    let idx_out = Command::new(cardinal_bin()).arg("--doc").output().unwrap();
    assert_eq!(idx_out.status.code(), Some(0));
    let idx_txt = String::from_utf8_lossy(&idx_out.stdout);
    assert!(idx_txt.contains("Syntax, Bindings & Operators"));
    assert!(idx_txt.contains("RealDigits"));
    assert!(idx_txt.contains("Join"));

    // 2. `cardinal --doc sequences` lists the category:
    let cat_out = Command::new(cardinal_bin())
        .args(["--doc", "sequences"])
        .output()
        .unwrap();
    assert_eq!(cat_out.status.code(), Some(0));
    let cat_txt = String::from_utf8_lossy(&cat_out.stdout);
    assert!(cat_txt.contains("PadLeft"));
    assert!(cat_txt.contains("FromBytes"));
    assert!(cat_txt.contains("FullForm"));

    // 3. `cardinal --doc RealDigits` and `cardinal --doc =>` print full reference cards:
    let fn_out = Command::new(cardinal_bin())
        .args(["--doc", "RealDigits"])
        .output()
        .unwrap();
    assert_eq!(fn_out.status.code(), Some(0));
    let fn_txt = String::from_utf8_lossy(&fn_out.stdout);
    assert!(fn_txt.contains("RealDigits(x, length, base: 10, at: exp - 1)"));
    assert!(fn_txt.contains("See also:"));

    let op_out = Command::new(cardinal_bin())
        .args(["--doc", "=>"])
        .output()
        .unwrap();
    assert_eq!(op_out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&op_out.stdout).contains("pattern => body where guard"));

    // 4. Unknown topic prints suggestion on stderr and exits with code 2:
    let miss_out = Command::new(cardinal_bin())
        .args(["--doc", "RealDig"])
        .output()
        .unwrap();
    assert_eq!(miss_out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&miss_out.stderr).contains("did you mean: RealDigits"));
}

#[test]
fn cli_runaway_recursion_and_nesting_exit_cleanly() {
    let runaway = Command::new(cardinal_bin())
        .args(["-e", "fn f(n) => f(n + 1); f(1)"])
        .output()
        .unwrap();
    assert_eq!(runaway.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&runaway.stderr).contains("recursion limit exceeded"));

    let nested = format!("{}1{}", "(".repeat(20_000), ")".repeat(20_000));
    let too_deep = Command::new(cardinal_bin())
        .args(["-e", &nested])
        .output()
        .unwrap();
    assert_eq!(too_deep.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&too_deep.stderr).contains("nested too deeply"));
}

#[test]
fn cli_exits_quietly_when_the_output_pipe_closes_early() {
    for args in [&["-e", "1..200000"][..], &["--doc"], &["--help"]] {
        let mut child = Command::new(cardinal_bin())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Close the read end without reading, as `| head` does once it has enough.
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(
            out.stderr.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // A closed `stderr` must not turn an ordinary error into a panic either.
    let mut child = Command::new(cardinal_bin())
        .args(["-e", "1/0"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    assert_eq!(child.wait().unwrap().code(), Some(1));
}
