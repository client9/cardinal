//! Stack-safety support for recursive parsing, resolution and evaluation.
//!
//! Cardinal evaluates on the native Rust stack, so unbounded user recursion would abort the process.
//! Entry points therefore run on a dedicated large stack (`with_large_stack`), where recursive code
//! can ask `stack_exhausted` whether it must stop and return an ordinary error.

use std::cell::Cell;
use std::panic::resume_unwind;
use std::thread;

/// Maximum nesting of user `Rule` / ruleset calls before `EvalError::RecursionLimitExceeded`.
pub const MAX_CALL_DEPTH: usize = 10_000;

/// Maximum syntactic nesting of expressions before `CompileError::NestingTooDeep`.
pub const MAX_NESTING_DEPTH: usize = 2_000;

const MIB: usize = 1024 * 1024;

/// Stack sizes to try, largest first. Pages are only committed by the OS once touched.
const STACK_SIZES: [usize; 2] = [512 * MIB, 64 * MIB];

thread_local! {
    /// Lowest address recursive code may reach on this thread, or `0` outside `with_large_stack`.
    static STACK_LIMIT: Cell<usize> = const { Cell::new(0) };
}

#[inline(never)]
fn approx_stack_pointer() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

/// True if this thread runs under `with_large_stack` and has used up all but its safety reserve.
///
/// Always `false` on other threads, whose stack size is unknown.
#[inline]
pub(crate) fn stack_exhausted() -> bool {
    let limit = STACK_LIMIT.with(Cell::get);
    limit != 0 && approx_stack_pointer() < limit
}

/// Runs `f` on a dedicated large stack, or directly if this thread already has one.
///
/// Panics inside `f` propagate to the caller. Falls back to the current stack if the OS refuses
/// to create the thread.
pub fn with_large_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if STACK_LIMIT.with(Cell::get) != 0 {
        return f();
    }
    let mut task = Some(f);
    for size in STACK_SIZES {
        let task_ref = &mut task;
        let joined = thread::scope(|scope| {
            thread::Builder::new()
                .name("cardinal".to_string())
                .stack_size(size)
                .spawn_scoped(scope, move || {
                    let reserve = size / 8;
                    let limit = approx_stack_pointer().saturating_sub(size - reserve);
                    STACK_LIMIT.with(|cell| cell.set(limit));
                    let run = task_ref.take().expect("task runs at most once");
                    run()
                })
                .ok()
                .map(|handle| handle.join())
        });
        match joined {
            Some(Ok(result)) => return result,
            Some(Err(payload)) => resume_unwind(payload),
            None => {}
        }
    }
    let run = task.take().expect("task not consumed by a failed spawn");
    run()
}
