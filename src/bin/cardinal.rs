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
use std::io::{self, IsTerminal, Read};
use std::process::ExitCode;

use cardinal_core::{
    compile_module, format_cli_doc, format_diagnostic, with_large_stack, DagArena, Evaluator, RuntimeError,
};

const EXIT_OK: u8 = 0;
const EXIT_RUNTIME_ERR: u8 = 1;
const EXIT_COMPILE_OR_CLI_ERR: u8 = 2;

enum CliAction {
    Help,
    Version,
    Doc(Option<String>),
    EvalInline(String),
    Stdin,
    File(String),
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

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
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
                action = Some(CliAction::EvalInline(code));
            }
            _ if arg.starts_with("--eval=") => {
                if action.is_some() {
                    return Err("multiple input sources specified".to_string());
                }
                let code = arg["--eval=".len()..].to_string();
                action = Some(CliAction::EvalInline(code));
            }
            "-" => {
                if action.is_some() {
                    return Err("multiple input sources specified".to_string());
                }
                action = Some(CliAction::Stdin);
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option `{arg}`"));
            }
            _ => {
                if action.is_some() {
                    return Err(format!("unexpected extra argument `{arg}`"));
                }
                action = Some(CliAction::File(arg));
            }
        }
    }

    match action {
        Some(act) => Ok(act),
        None if !stdin_is_tty => Ok(CliAction::Stdin),
        None => Err("no input file or `-e '<source>'` provided".to_string()),
    }
}

/// Compiles, evaluates and prints `source` on a large stack, so deep recursion reports an error.
fn execute_source(source_name: &str, source: &str) -> u8 {
    with_large_stack(|| execute_source_inner(source_name, source))
}

fn execute_source_inner(source_name: &str, source: &str) -> u8 {
    let compiled = match compile_module(source) {
        Ok(out) => out,
        Err(compile_err) => {
            eprintln!(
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
        eprintln!(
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
                println!("{}", arena.format_value(val));
            }
            EXIT_OK
        }
        Err(RuntimeError::Compile(ce)) => {
            eprintln!(
                "{}",
                format_diagnostic(source_name, source, Some(ce.span()), "error", &ce)
            );
            EXIT_COMPILE_OR_CLI_ERR
        }
        Err(rt_err) => {
            eprintln!(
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
            eprintln!("cardinal: error: {msg}\n\n{}", usage_text());
            return ExitCode::from(EXIT_COMPILE_OR_CLI_ERR);
        }
    };

    match action {
        CliAction::Help => {
            println!("{}", usage_text());
            ExitCode::from(EXIT_OK)
        }
        CliAction::Version => {
            println!("cardinal {}", env!("CARGO_PKG_VERSION"));
            ExitCode::from(EXIT_OK)
        }
        CliAction::Doc(topic) => match format_cli_doc(topic.as_deref()) {
            Ok(text) => {
                println!("{text}");
                ExitCode::from(EXIT_OK)
            }
            Err(err) => {
                eprintln!("cardinal: error: {err}");
                ExitCode::from(EXIT_COMPILE_OR_CLI_ERR)
            }
        },
        CliAction::EvalInline(source) => ExitCode::from(execute_source("<eval>", &source)),
        CliAction::Stdin => {
            let mut buf = String::new();
            if let Err(err) = io::stdin().read_to_string(&mut buf) {
                eprintln!("cardinal: error: failed to read `<stdin>`: {err}");
                return ExitCode::from(EXIT_COMPILE_OR_CLI_ERR);
            }
            ExitCode::from(execute_source("<stdin>", &buf))
        }
        CliAction::File(path) => match fs::read_to_string(&path) {
            Ok(source) => ExitCode::from(execute_source(&path, &source)),
            Err(err) => {
                eprintln!("cardinal: error: failed to read `{path}`: {err}");
                ExitCode::from(EXIT_COMPILE_OR_CLI_ERR)
            }
        },
    }
}
