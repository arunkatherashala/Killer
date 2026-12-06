//! `parallel_map(f, list)`: order, errors, empty and small lists, nesting, closures, large lists,
//! thread-count override, and that worker threads run JIT-compiled code.
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_env(src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_pmap_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_file(&path);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
    .trim()
    .to_string()
}

fn run(src: &str) -> String {
    run_env(src, &[])
}

const SQ: &str = "fn sq(x) {\n  return x * x\n}\n";

#[test]
fn results_keep_input_order() {
    let src = format!("{}println(parallel_map(sq, [5, 1, 4, 2, 3, 9, 8, 7, 6, 0]))\n", SQ);
    assert_eq!(run(&src), "[25, 1, 16, 4, 9, 81, 64, 49, 36, 0]");
}

#[test]
fn order_is_kept_with_uneven_work() {
    // element cost varies a lot, so workers finish out of order
    let src = "fn work(n) {\n  s = 0\n  for i in range(n) {\n    s = s + i % 7\n  }\n  return n * 1000 + s % 1000\n}\nxs = [200000, 10, 150000, 5, 100000, 1, 50000, 0, 3, 120000]\nr = parallel_map(work, xs)\nok = true\nfor i in range(len(xs)) {\n  if r[i] != work(xs[i]) {\n    ok = false\n  }\n}\nprintln(len(r), ok)\n";
    assert_eq!(run(src), "10 true");
}

#[test]
fn empty_and_single_element_lists() {
    let src = format!("{}println(parallel_map(sq, []))\nprintln(parallel_map(sq, [7]))\n", SQ);
    assert_eq!(run(&src), "[]\n[49]");
}

#[test]
fn first_error_by_index_is_raised() {
    let src = "fn bad(x) {\n  if x == 3 {\n    throw \"boom \" + str(x)\n  }\n  if x == 6 {\n    throw \"later\"\n  }\n  return x\n}\nfor round in range(5) {\n  try {\n    parallel_map(bad, range(40))\n    println(\"no error\")\n  } catch e {\n    println(e)\n  }\n}\n";
    assert_eq!(run(src), "boom 3\nboom 3\nboom 3\nboom 3\nboom 3");
}

#[test]
fn thrown_values_and_runtime_errors_reach_catch() {
    let src = "fn bad(x) {\n  if x == 2 {\n    throw {\"code\": 42}\n  }\n  return x\n}\ntry {\n  parallel_map(bad, [0, 1, 2, 3])\n} catch e {\n  println(e[\"code\"])\n}\nfn div(x) {\n  return 10 / (x - 1)\n}\ntry {\n  parallel_map(div, [3, 2, 1, 0])\n} catch e {\n  println(\"caught\", len(str(e)) > 0)\n}\n";
    assert_eq!(run(src), "42\ncaught true");
}

#[test]
fn uncaught_error_stops_the_script() {
    let src = "fn bad(x) {\n  throw \"bad element\"\n}\nparallel_map(bad, [1, 2, 3])\nprintln(\"not reached\")\n";
    let out = run(src);
    assert!(out.contains("bad element"), "{}", out);
    assert!(!out.contains("not reached"), "{}", out);
}

#[test]
fn nested_parallel_map_runs_inline_and_does_not_deadlock() {
    let src = format!("{}fn row(x) {{\n  return parallel_map(sq, [x, x + 1, x + 2])\n}}\nfn grid(x) {{\n  return parallel_map(row, [x, x * 10])\n}}\nprintln(parallel_map(row, [1, 2, 3, 4]))\nprintln(len(parallel_map(grid, range(32))))\n", SQ);
    assert_eq!(run(&src), "[[1, 4, 9], [4, 9, 16], [9, 16, 25], [16, 25, 36]]\n32");
}

#[test]
fn closures_and_globals_are_snapshots() {
    // captured values are read normally; a worker's writes to captured/global state stay private
    let src = "k = 10\nadd_k = fn(x) {\n  return x + k\n}\nprintln(parallel_map(add_k, [1, 2, 3, 4]))\nscale = 3\nfn times(x) {\n  return x * scale\n}\nprintln(parallel_map(times, [1, 2, 3]))\nprintln(parallel_map(fn(s) { return upper(s) + \"!\" }, [\"a\", \"b\"]))\n";
    assert_eq!(run(src), "[11, 12, 13, 14]\n[3, 6, 9]\n[A!, B!]");
}

#[test]
fn arguments_and_results_are_deep_copies() {
    let src = "fn grow(xs) {\n  push(xs, 99)\n  return {\"n\": len(xs), \"items\": xs}\n}\ndata = [[1], [2, 2], [3, 3, 3]]\nr = parallel_map(grow, data)\nprintln(r[0][\"n\"], r[1][\"n\"], r[2][\"items\"])\nprintln(r[0][\"items\"])\n";
    let out = run(src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "2 3 [3, 3, 3, 99]", "{}", out);
    assert_eq!(lines[1], "[1, 99]", "{}", out);
}

#[test]
fn large_list() {
    let src = format!("{}xs = range(20000)\nr = parallel_map(sq, xs)\ns = 0\nfor v in r {{\n  s = s + v\n}}\nprintln(len(r), s, r[19999])\n", SQ);
    // sum of i^2 for i < 20000 = (n-1) n (2n-1) / 6
    let n: i64 = 20000;
    assert_eq!(
        run(&src),
        format!("20000 {} {}", (n - 1) * n * (2 * n - 1) / 6, 19999i64 * 19999)
    );
}

#[test]
fn killer_threads_override_and_single_thread_give_same_results() {
    let src = format!("{}println(parallel_map(sq, range(12)))\n", SQ);
    let want = "[0, 1, 4, 9, 16, 25, 36, 49, 64, 81, 100, 121]";
    for t in ["1", "2", "3", "16", "not-a-number"] {
        assert_eq!(run_env(&src, &[("KILLER_THREADS", t)]), want, "KILLER_THREADS={}", t);
    }
}

#[test]
fn bad_arguments_are_errors() {
    let src = "fn t(f) {\n  try {\n    f()\n  } catch e {\n    println(e)\n  }\n}\nt(fn() { return parallel_map(5, [1]) })\nt(fn() { return parallel_map(fn(x) { return x }, 7) })\nt(fn() { return parallel_map([1]) })\n";
    let out = run(src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{}", out);
    assert!(lines[0].contains("f must be a function, got number"), "{}", out);
    assert!(lines[1].contains("list must be an array, got number"), "{}", out);
    assert!(lines[2].contains("expects 2 arguments"), "{}", out);
}

const HEAVY_TASK: &str = "fn task(seed) {
  x = seed
  acc = 0
  for i in range(3000000) {
    x = (x * 75 + 74) % 65537
    if x % 3 == 0 {
      acc = acc + x % 101
    } else {
      acc = acc - x % 7
    }
  }
  return acc
}
t0 = system_time_ms()
d = task(1)
direct = system_time_ms() - t0
";

// Interpreted, one task takes about 5x the JIT-compiled direct call in a release build and far more
// in a debug build; JIT-compiled on a worker it costs about the same as the direct call. The bound
// (3x + 300 ms) separates the two with room for a loaded machine.
#[test]
fn workers_run_jit_compiled_code() {
    let src = format!(
        "{}t0 = system_time_ms()
r = parallel_map(task, [1, 1001])
ms = system_time_ms() - t0
println(r[0] == d, ms < 3 * direct + 300)
",
        HEAVY_TASK
    );
    assert_eq!(run_env(&src, &[("KILLER_THREADS", "2")]), "true true");
}

#[test]
fn async_spawn_tasks_also_get_the_jit() {
    let src = format!(
        "{}t0 = system_time_ms()
h = async_spawn(task, 1)
r = async_await(h)
ms = system_time_ms() - t0
println(r == d, ms < 3 * direct + 300)
",
        HEAVY_TASK
    );
    assert_eq!(run(&src), "true true");
}
