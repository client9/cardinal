//! One-shot CLI runner for Cardinal (`cardinal` — `SPEC.md` §9).
//!
//! Invocation modes:
//! - `cardinal <path.cdl>`: evaluate a source file module.
//! - `cardinal -e '<source>'` / `cardinal --eval '<source>'`: evaluate an inline module string.
//! - `cardinal -` (or `cardinal` with piped/non-TTY `stdin`): evaluate `stdin` until EOF.
//!
//! Streams & exit codes:
//! - `stdout`: emits `arena.format_value(val)` + `\n` iff `last_value == Some(val)`.
//! - `stderr`: emits `PatternShadowsSymbol` warnings and `file:line:col` caret diagnostics.
//! - Exit codes: `0` success, `1` runtime/rewrite/pattern error, `2` compile or CLI usage error.

use std::env;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

use cardinal_core::{
    compile_module, format_cli_doc, format_diagnostic, with_large_stack, DagArena, Evaluator, RuntimeError,
};

const EXIT_OK: u8 = 0;
const EXIT_RUNTIME_ERR: u8 = 1;
const EXIT_COMPILE_OR_CLI_ERR: u8 = 2;

/// `eprintln!` that ignores write failures: if `stderr` is closed there is nowhere left to report to.
macro_rules! report {
    ($($arg:tt)*) => {{
        let _ = writeln!(io::stderr(), $($arg)*);
    }};
}

/// Writes `text` and a newline to `stdout`, returning the exit code.
///
/// A reader that stops early (`cardinal ... | head`) is normal and counts as success, whereas
/// `println!` would panic.
fn print_line(text: &str) -> u8 {
    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "{text}").and_then(|()| stdout.flush()) {
        Ok(()) => EXIT_OK,
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => EXIT_OK,
        Err(err) => {
            report!("cardinal: error: failed to write output: {err}");
            EXIT_RUNTIME_ERR
        }
    }
}

enum CliAction {
    Help,
    Version,
    Doc(Option<String>),
    EvalInline { source: String, full_form: bool },
    Stdin { full_form: bool },
    File { path: String, full_form: bool },
}

fn usage_text() -> &'static str {
    "\
Usage:
  cardinal <file.cdl>          Evaluate a Cardinal source file
  cardinal -e '<source>'       Evaluate an inline Cardinal expression or module
  cardinal -                   Read and evaluate Cardinal source from stdin
  <cmd> | cardinal             Read and evaluate piped stdin
  cardinal --doc [topic]       Show documentation index, category, or symbol reference

Options:
  -e, --eval <source>          Inline Cardinal source to evaluate
  --full-form                  Print the final value in canonical zero-sugar FullForm
  --doc [topic]                Print documentation for all topics, a category, or a symbol
  -h, --help                   Print help information
  -V, --version                Print version information"
}

fn parse_cli_args<I>(args: I, stdin_is_tty: bool) -> Result<CliAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut it = args.into_iter().peekable();
    let mut action: Option<CliAction> = None;
    let mut full_form = false;

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--full-form" => {
                full_form = true;
            }
            "--doc" => {
                if action.is_some() {
                    return Err("multiple actions specified".to_string());
                }
                // Consume next argument as topic unless absent (notice `=>`, `^`, `..`, `|`, `_` do not start with `-`).
                let topic = match it.peek() {
                    Some(next) if !next.starts_with('-') => it.next(),
                    _ => None,
                };
                action = Some(CliAction::Doc(topic));
            }
            _ if arg.starts_with("--doc=") => {
                if action.is_some() {
                    return Err("multiple actions specified".to_string());
                }
                let topic = arg["--doc=".len()..].to_string();
                action = Some(CliAction::Doc(if topic.is_empty() { None } else { Some(topic) }));
            }
            "-e" | "--eval" => {
                let Some(code) = it.next() else {
                    return Err(format!("missing source argument after `{arg}`"));
                };
                if action.is_some() {
                    return Err("multiple input sources specified".to_string());
                }
                action = Some(CliAction::EvalInline {
                    source: code,
                    full_form: false,
                });
            }
            _ if arg.starts_with("--eval=") => {
                if action.is_some() {
                    return Err("multiple input sources specified".to_string());
                }
                let code = arg["--eval=".len()..].to_string();
                action = Some(CliAction::EvalInline {
                    source: code,
                    full_form: false,
                });
            }
            "-" => {
                if action.is_some() {
                    return Err("multiple input sources specified".to_string());
                }
                action = Some(CliAction::Stdin { full_form: false });
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option `{arg}`"));
            }
            _ => {
                if action.is_some() {
                    return Err(format!("unexpected extra argument `{arg}`"));
                }
                action = Some(CliAction::File {
                    path: arg,
                    full_form: false,
                });
            }
        }
    }

    match action {
        Some(CliAction::EvalInline { source, .. }) => {
            Ok(CliAction::EvalInline { source, full_form })
        }
        Some(CliAction::Stdin { .. }) => Ok(CliAction::Stdin { full_form }),
        Some(CliAction::File { path, .. }) => Ok(CliAction::File { path, full_form }),
        Some(act) => {
            if full_form {
                return Err("`--full-form` cannot be combined with `--doc`".to_string());
            }
            Ok(act)
        }
        None if !stdin_is_tty => Ok(CliAction::Stdin { full_form }),
        None => Err("no input file or `-e '<source>'` provided".to_string()),
    }
}

/// Compiles, evaluates and prints `source` on a large stack, so deep recursion reports an error.
fn execute_source(source_name: &str, source: &str, full_form: bool) -> u8 {
    with_large_stack(|| execute_source_inner(source_name, source, full_form))
}

fn execute_source_inner(source_name: &str, source: &str, full_form: bool) -> u8 {
    let compiled = match compile_module(source) {
        Ok(out) => out,
        Err(compile_err) => {
            report!(
                "{}",
                format_diagnostic(
                    source_name,
                    source,
                    Some(compile_err.span()),
                    "error",
                    &compile_err,
                )
            );
            return EXIT_COMPILE_OR_CLI_ERR;
        }
    };

    for warning in &compiled.warnings {
        report!(
            "{}",
            format_diagnostic(
                source_name,
                source,
                Some(warning.span()),
                "warning",
                warning,
            )
        );
    }

    let mut arena = DagArena::new();
    let mut evaluator = Evaluator::new();
    match evaluator.eval_resolved_module(&mut arena, &compiled.resolved) {
        Ok(out) => {
            if let Some(val) = out.last_value {
                let res = if full_form {
                    arena.try_format_full_form(val)
                } else {
                    arena.try_format_value(val)
                };
                return match res {
                    Ok(text) => print_line(&text),
                    Err(err) => {
                        report!("cardinal: error: result is too large to print: {err}");
                        EXIT_RUNTIME_ERR
                    }
                };
            }
            EXIT_OK
        }
        Err(RuntimeError::Compile(ce)) => {
            report!(
                "{}",
                format_diagnostic(source_name, source, Some(ce.span()), "error", &ce)
            );
            EXIT_COMPILE_OR_CLI_ERR
        }
        Err(rt_err) => {
            report!(
                "{}",
                format_diagnostic(
                    source_name,
                    source,
                    evaluator.last_error_span(),
                    "error",
                    &rt_err,
                )
            );
            EXIT_RUNTIME_ERR
        }
    }
}

fn main() -> ExitCode {
    let stdin_tty = io::stdin().is_terminal();
    let parsed = parse_cli_args(env::args().skip(1), stdin_tty);

    let action = match parsed {
        Ok(act) => act,
        Err(msg) => {
            report!("cardinal: error: {msg}\n\n{}", usage_text());
            return ExitCode::from(EXIT_COMPILE_OR_CLI_ERR);
        }
    };

    match action {
        CliAction::Help => {
            ExitCode::from(print_line(usage_text()))
        }
        CliAction::Version => {
            ExitCode::from(print_line(concat!("cardinal ", env!("CARGO_PKG_VERSION"))))
        }
        CliAction::Doc(topic) => match format_cli_doc(topic.as_deref()) {
            Ok(text) => ExitCode::from(print_line(&text)),
            Err(err) => {
                report!("cardinal: error: {err}");
                ExitCode::from(EXIT_COMPILE_OR_CLI_ERR)
            }
        },
        CliAction::EvalInline { source, full_form } => {
            ExitCode::from(execute_source("<eval>", &source, full_form))
        }
        CliAction::Stdin { full_form } => {
            let mut buf = String::new();
            if let Err(err) = io::stdin().read_to_string(&mut buf) {
                report!("cardinal: error: failed to read `<stdin>`: {err}");
                return ExitCode::from(EXIT_COMPILE_OR_CLI_ERR);
            }
            ExitCode::from(execute_source("<stdin>", &buf, full_form))
        }
        CliAction::File { path, full_form } => match fs::read_to_string(&path) {
            Ok(source) => ExitCode::from(execute_source(&path, &source, full_form)),
            Err(err) => {
                report!("cardinal: error: failed to read `{path}`: {err}");
                ExitCode::from(EXIT_COMPILE_OR_CLI_ERR)
            }
        },
    }
}
