//! `parallel_map(f, list)`: call the Killer function `f` on every element of `list` using all CPU
//! cores, and return the results in input order.
//!
//! How it runs:
//! - Worker count: `KILLER_THREADS` (a whole number >= 1) when set, else
//!   `std::thread::available_parallelism()`, and never more than the list length.
//! - Each worker is an OS thread with its own VM built from a detached snapshot of the caller
//!   (globals, classes, capabilities, memory cap; see `VirtualMachine::worker_seed`). No `Rc` is
//!   shared between threads: the function, every element and every result is deep-copied
//!   (`Value::detached`) at the thread boundary.
//! - Workers take the next unprocessed index from a shared counter (dynamic scheduling, so uneven
//!   elements balance out) and run `f` through the function JIT when `f` qualifies, exactly like a
//!   direct call on the main thread would.
//! - An error in any element is raised in the caller; when several elements fail, the one with the
//!   lowest index wins. After a failure workers stop taking higher indexes.
//! - Runs inline on the calling thread (same results, no threads): lists shorter than
//!   [`MIN_PARALLEL_ITEMS`], one available thread, a call from inside a `parallel_map` worker
//!   (nested calls never oversubscribe or deadlock), an execution budget (sandboxed eval), no
//!   permission to start threads, and callees that are not plain function values.
//! - Side effects: in a worker, `f` sees a private snapshot of captured variables and globals;
//!   changes it makes to them are lost when the worker ends. Inline runs use the caller's state.
//!   Write `f` as a pure function of its argument.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::bytecode::Program;
use crate::error::VmError;
use crate::value::Value;
use crate::vm::VirtualMachine;

/// Lists shorter than this run inline on the calling thread.
pub const MIN_PARALLEL_ITEMS: usize = 2;

/// Upper bound on `KILLER_THREADS`.
const MAX_THREADS: usize = 256;

thread_local! {
    /// Set on `parallel_map` worker threads: a nested `parallel_map` runs inline there.
    static IN_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Number of worker threads `parallel_map` uses for a long list: `KILLER_THREADS` when it is a
/// whole number >= 1 (capped at 256), else the available parallelism of this machine.
pub fn worker_count() -> usize {
    if let Ok(s) = std::env::var("KILLER_THREADS") {
        if let Ok(n) = s.trim().parse::<usize>() {
            if n >= 1 {
                return n.min(MAX_THREADS);
            }
        }
    }
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

/// VM-level builtins of this module (`parallel_map`); `None` for any other name.
pub fn vm_call(
    vm: &mut VirtualMachine,
    name: &str,
    args: &[Value],
    program: &Program,
) -> Option<Result<Value, VmError>> {
    if name != "parallel_map" {
        return None;
    }
    Some(parallel_map(vm, args, program))
}

fn err<T>(msg: String) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg))
}

fn parallel_map(vm: &mut VirtualMachine, args: &[Value], program: &Program) -> Result<Value, VmError> {
    let (f, list) = match args {
        [f, Value::Array(list)] => (f, list),
        [_, other] => {
            return err(format!(
                "parallel_map(f, list): list must be an array, got {}",
                other.type_name()
            ))
        }
        _ => return err(format!("parallel_map(f, list) expects 2 arguments, got {}", args.len())),
    };
    let parallel_callee = matches!(f, Value::Function { .. });
    if !parallel_callee && !matches!(f, Value::Object(_) | Value::Str(_)) {
        return err(format!(
            "parallel_map(f, list): f must be a function, got {}",
            f.type_name()
        ));
    }
    let items = list.to_vec();
    let workers = worker_count().min(items.len());
    if !parallel_callee
        || items.len() < MIN_PARALLEL_ITEMS
        || workers <= 1
        || IN_WORKER.with(|w| w.get())
        || !vm.can_start_workers()
    {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(vm.call_value_fast(f, vec![item], program)?);
        }
        return Ok(Value::from(out));
    }
    run_parallel(vm, f, items, workers, program)
}

/// State shared by the workers of one `parallel_map` call. Every `Value` in here is a detached
/// copy owned by exactly one thread at a time (moved in or out under the mutex), never shared.
struct Shared {
    /// Detached elements; a worker takes element `i` out when it claims index `i`.
    items: Mutex<Vec<Option<Value>>>,
    /// Next index to claim.
    next: AtomicUsize,
    /// Lowest index that failed so far (`usize::MAX`: none). Higher indexes are not started.
    stop_at: AtomicUsize,
    /// `(index, detached result or Value::TaskError)` from every worker.
    results: Mutex<Vec<(usize, Value)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn run_parallel(
    vm: &mut VirtualMachine,
    f: &Value,
    items: Vec<Value>,
    workers: usize,
    program: &Program,
) -> Result<Value, VmError> {
    match collect_parallel(vm, f, items, workers, program) {
        Ok(out) => Ok(Value::from(out)),
        Err(Failure::NoThreads(items)) => {
            // no thread could be started: same result on the calling thread
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(vm.call_value_fast(f, vec![item], program)?);
            }
            Ok(Value::from(out))
        }
        Err(Failure::Thrown(thrown)) => {
            let message = format!("{}", thrown);
            vm.set_pending_throw(thrown);
            err(message)
        }
        Err(Failure::Lost(why)) => err(format!("parallel_map(): {}", why)),
    }
}

/// Why a worker run produced no list.
enum Failure {
    /// No worker thread could be started; the elements are handed back.
    NoThreads(Vec<Value>),
    /// The element with the lowest failing index threw this value.
    Thrown(Value),
    /// A worker died without reporting (it never should: panics in `f` are caught per element).
    Lost(&'static str),
}

/// Run `f` over `items` on `workers` threads and return the results in input order.
fn collect_parallel(
    vm: &mut VirtualMachine,
    f: &Value,
    items: Vec<Value>,
    workers: usize,
    program: &Program,
) -> Result<Vec<Value>, Failure> {
    let n = items.len();
    let shared = Arc::new(Shared {
        items: Mutex::new(items.iter().map(|v| Some(v.detached())).collect()),
        next: AtomicUsize::new(0),
        stop_at: AtomicUsize::new(usize::MAX),
        results: Mutex::new(Vec::with_capacity(n)),
    });
    let mut handles = Vec::with_capacity(workers);
    for w in 0..workers {
        // one detached snapshot per worker: globals and the function travel together, so a
        // closure that captures a global object still sees one object inside its worker
        let (seed, mut copies) = vm.worker_seed(program, std::slice::from_ref(f));
        let func = copies.pop().unwrap_or(Value::Null);
        let shared = Arc::clone(&shared);
        let spawned = seed.spawn(format!("killer-pmap-{}", w), move |child, program| {
            worker_loop(child, program, &func, &shared, n);
            drop(func);
            crate::gc::release_thread();
        });
        match spawned {
            Ok(h) => handles.push(h),
            Err(_) => break, // the workers that did start drain the whole queue
        }
    }
    if handles.is_empty() {
        return Err(Failure::NoThreads(items));
    }
    drop(items);
    let mut panicked = false;
    for h in handles {
        panicked |= h.join().is_err();
    }
    let mut slots: Vec<Option<Value>> = (0..n).map(|_| None).collect();
    for (i, v) in std::mem::take(&mut *lock(&shared.results)) {
        slots[i] = Some(v);
    }
    let mut out = Vec::with_capacity(n);
    for slot in slots {
        match slot {
            Some(Value::TaskError(thrown)) => return Err(Failure::Thrown(*thrown)),
            Some(v) => out.push(v),
            None => {
                return Err(Failure::Lost(if panicked {
                    "a worker thread panicked"
                } else {
                    "an element was not processed"
                }))
            }
        }
    }
    Ok(out)
}

/// Body of one worker thread: claim indexes until the list is done or an element failed.
fn worker_loop(child: &mut VirtualMachine, program: &Program, func: &Value, shared: &Shared, n: usize) {
    IN_WORKER.with(|w| w.set(true));
    child.prepare_task_jit(program);
    let mut local: Vec<(usize, Value)> = Vec::new();
    loop {
        let i = shared.next.fetch_add(1, Ordering::Relaxed);
        if i >= n || i > shared.stop_at.load(Ordering::Relaxed) {
            break;
        }
        let item = lock(&shared.items)[i].take().unwrap_or(Value::Null);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match child.call_value_fast(func, vec![item], program) {
                Ok(v) => Ok(v.detached()),
                Err(e) => Err(child.thrown_value(&e).detached()),
            }
        }));
        let (value, stop) = match outcome {
            Ok(Ok(v)) => (v, false),
            Ok(Err(thrown)) => (Value::TaskError(Box::new(thrown)), true),
            Err(_) => (
                Value::TaskError(Box::new(Value::Str(
                    "parallel_map(): the function panicked".to_string().into(),
                ))),
                true,
            ),
        };
        local.push((i, value));
        if stop {
            shared.stop_at.fetch_min(i, Ordering::Relaxed);
            break;
        }
    }
    lock(&shared.results).extend(local);
}

// ---- automatic parallel map (speed plan Phase 2-3) -------------------------------------------
//
// `map(list, f)` and `[f(x) for x in list]` hand the rest of a long list to `parallel_map` workers
// when all of this holds: `KILLER_NO_AUTO_PAR` is not set, `f` is a plain function (no captures)
// that purity.rs proves pure (docs/PURITY_RULES.md: no global, no I/O, no outside state), every
// element is a scalar (number, string, bool, null: nothing a worker could change in place), the
// list has at least [`AUTO_MIN_ITEMS`] elements, and the elements already run on this thread show
// that the rest is worth it (at least [`AUTO_MIN_ITEM_NS`] per element and [`AUTO_MIN_REST_NS`] in
// total). The first elements always run here, in order, as the probe. When a worker run fails in
// any way the rest runs here again from where the probe stopped, so the first error is raised by
// the same element with the same message as in a sequential run (a pure function gives the same
// result every time). `KILLER_AUTO_PAR_TRACE=1` prints one `[auto-par]` line per parallel run on
// stderr.

/// Lists shorter than this never go to workers.
pub const AUTO_MIN_ITEMS: usize = 4;
/// Measured cost per element (on this thread) below which workers do not pay.
pub const AUTO_MIN_ITEM_NS: u128 = 20_000;
/// Estimated time of the rest of the list below which workers do not pay (thread start, snapshot).
pub const AUTO_MIN_REST_NS: u128 = 2_000_000;

/// `KILLER_NO_AUTO_PAR=1` (any value but empty or `0`) turns the automatic parallel map off.
pub fn auto_par_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("KILLER_NO_AUTO_PAR") {
        Ok(v) => v.is_empty() || v == "0",
        Err(_) => true,
    })
}

fn auto_trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_AUTO_PAR_TRACE").is_some_and(|v| !v.is_empty() && v != "0"))
}

fn is_scalar(v: &Value) -> bool {
    matches!(
        v,
        Value::Number(_) | Value::Integer(_) | Value::Str(_) | Value::Bool(_) | Value::Null
    )
}

/// May `f` over `items` go to workers at all? Cheap checks first; the purity verdict is computed
/// once per program.
pub(crate) fn auto_eligible(vm: &mut VirtualMachine, f: &Value, items: &[Value], program: &Program) -> bool {
    if items.len() < AUTO_MIN_ITEMS || !auto_par_enabled() || IN_WORKER.with(|w| w.get()) {
        return false;
    }
    let Value::Function {
        bytecode_start,
        captured,
        ..
    } = f
    else {
        return false;
    };
    captured.is_empty()
        && items.iter().all(is_scalar)
        && worker_count() > 1
        && vm.can_start_workers()
        && vm.pure_function_params(program, *bytecode_start).is_some()
}

/// Run `f` on `items` in order on this thread, and once the elements run so far show that the rest
/// pays for workers, finish the list on workers. Stops after `limit` elements when it has not gone
/// parallel by then (the caller runs the rest its own way); otherwise returns every result.
/// Call only after [`auto_eligible`].
pub(crate) fn auto_map(
    vm: &mut VirtualMachine,
    f: &Value,
    items: &[Value],
    program: &Program,
    limit: usize,
) -> Result<Vec<Value>, VmError> {
    let n = items.len();
    let mut out = Vec::with_capacity(n);
    // the first element pays one-time costs (JIT compilation): the clock starts after it, and
    // the cost per element is measured over the 1, 2, 4, ... elements after it
    let mut started = std::time::Instant::now();
    let mut check = 1usize;
    while out.len() < n.min(limit) {
        out.push(vm.call_value_fast(f, vec![items[out.len()].clone()], program)?);
        let done = out.len();
        if done == 1 {
            started = std::time::Instant::now();
            continue;
        }
        let measured = done - 1;
        if measured != check {
            continue;
        }
        check = check.saturating_mul(2);
        let rest = n - done;
        let per = started.elapsed().as_nanos() / measured as u128;
        if rest < 2 || per < AUTO_MIN_ITEM_NS || per * (rest as u128) < AUTO_MIN_REST_NS {
            continue;
        }
        let workers = worker_count().min(rest);
        if workers <= 1 {
            continue;
        }
        match collect_parallel(vm, f, items[done..].to_vec(), workers, program) {
            Ok(rest_values) => {
                if auto_trace() {
                    eprintln!("[auto-par] {} of {} elements on {} workers", rest, n, workers);
                }
                out.extend(rest_values);
                return Ok(out);
            }
            // an element failed (or no thread started): the rest runs here, so the error (if
            // any) comes from the same element as in a sequential run
            Err(_) => {
                if auto_trace() {
                    eprintln!(
                        "[auto-par] {} of {} elements on workers failed; running them here",
                        rest, n
                    );
                }
                check = usize::MAX;
            }
        }
    }
    Ok(out)
}
