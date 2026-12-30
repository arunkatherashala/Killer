//! `killer`: the driver for the Killer toolchain.
//!
//! ```text
//! killer run <file>             run a program
//! killer fmt [--check] <files>  format source files
//! killer lint <files>           lint source files
//! killer profile <file>         run under the profiler (report, --html flame graph)
//! killer test [filter]          run tests
//! killer repl                   interactive prompt
//! killer lsp                    language server over stdio
//! killer cache [clean]        show / prune caches (docs/CACHE.md)
//! killer --explain-purity <file>  purity verdict of every function (memoization)
//! killer --version
//! ```
//!
//! To add a subcommand, add one row to [`COMMANDS`]: `(name, one-line help, handler)`. A handler
//! takes the arguments after the subcommand name and returns the process exit code.

use killer_native::{cli_tools, lsp_core, testfw};

type Handler = fn(&[String]) -> i32;

/// The subcommand table: the single place to extend the driver.
const COMMANDS: &[(&str, &str, Handler)] = &[
    ("run", "run a program: killer run <file.killer>", cli_tools::cmd_run),
    (
        "fmt",
        "format files: killer fmt [--check] <files or dirs>",
        cli_tools::cmd_fmt,
    ),
    (
        "profile",
        "profile a program: killer profile <file.killer> [--html out.html] [--top N] [--lines N]",
        killer_native::profile_cli::cmd_profile,
    ),
    (
        "debug",
        "step debugger: killer debug <file.killer> [--break LINE]...",
        killer_native::vm_debug::cmd_debug,
    ),
    (
        "wasm",
        "compile numeric functions to WebAssembly: killer wasm <file.killer> [-o out.wasm]",
        killer_native::wasm_compile::cmd_wasm,
    ),
    (
        "polyglot",
        "polyglot runtimes: killer polyglot list [--json]",
        killer_native::polyglot::cmd_polyglot,
    ),
    (
        "doctor",
        "check runtimes and polyglot settings: killer doctor [--require python,bash] [--json]",
        killer_native::polyglot::cmd_doctor,
    ),
    (
        "lint",
        "lint files: killer lint [--deny-warnings] <files or dirs>",
        cli_tools::cmd_lint,
    ),
    (
        "test",
        "run tests: killer test [--junit FILE] [filter] [paths]",
        testfw::cmd_test,
    ),
    ("repl", "interactive prompt", cli_tools::cmd_repl),
    ("lsp", "language server over stdio", |_| lsp_core::serve_stdio()),
    ("new", "create a project: killer new <name> [--lib]", |a| {
        pkg_cmd("new", a)
    }),
    ("init", "create killer.toml in the current directory", |a| {
        pkg_cmd("init", a)
    }),
    (
        "add",
        "add a dependency: killer add <name>[@req] [--path DIR | --git URL]",
        |a| pkg_cmd("add", a),
    ),
    ("remove", "remove a dependency", |a| pkg_cmd("remove", a)),
    ("install", "resolve, verify checksums, write killer.lock", |a| {
        pkg_cmd("install", a)
    }),
    ("update", "re-resolve dependencies", |a| pkg_cmd("update", a)),
    ("list", "show dependencies", |a| pkg_cmd("list", a)),
    ("publish", "publish this package to a registry", |a| {
        pkg_cmd("publish", a)
    }),
    ("check", "check manifest and lockfile", |a| pkg_cmd("check", a)),
    (
        "cache",
        "show caches or prune them: killer cache [clean [--dry-run] [--all]]",
        killer_native::cache_mgr::cmd_cache,
    ),
    ("pin", "pin locked registry checksums in killer.toml [checksums]", |a| {
        pkg_cmd("pin", a)
    }),
];

/// Package manager commands share one implementation with the `killer_pkg` binary.
fn pkg_cmd(name: &str, args: &[String]) -> i32 {
    let mut full = vec![name.to_string()];
    full.extend_from_slice(args);
    killer_native::pkg_cli::run(&full)
}

fn version_line() -> String {
    format!("killer {}", env!("CARGO_PKG_VERSION"))
}

fn print_help() {
    println!("{}\n\nUSAGE:\n    killer <command> [args]\n    killer <file.killer>          same as `killer run`\n\nCOMMANDS:", version_line());
    for (name, help, _) in COMMANDS {
        println!("    {name:<8} {help}");
    }
    println!(
        "\nOPTIONS:\n    -V, --version   print the version\n    -h, --help      print this help
    --explain-purity <file.killer>  which functions are pure and memoized, and why"
    );
}

/// Dispatch `args` (without the program name); returns the exit code.
fn dispatch(args: &[String]) -> i32 {
    let started = std::time::SystemTime::now();
    let code = dispatch_inner(args);
    // Built-in cache cap (docs/CACHE.md): prune after commands that fill caches.
    let first = args.first().map(|s| s.as_str()).unwrap_or("");
    if matches!(first, "run" | "test" | "install") || first.ends_with(".killer") {
        killer_native::cache_mgr::after_command(started);
    }
    code
}

fn dispatch_inner(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        None | Some("-h") | Some("--help") | Some("help") => {
            print_help();
            0
        }
        Some("--explain-purity") => cli_tools::cmd_explain_purity(&args[1..]),
        Some("-V") | Some("--version") | Some("version") => {
            println!("{}", version_line());
            0
        }
        Some(cmd) => {
            if let Some((_, _, handler)) = COMMANDS.iter().find(|(n, _, _)| *n == cmd) {
                handler(&args[1..])
            } else if cmd.ends_with(".killer") {
                cli_tools::cmd_run(args)
            } else {
                eprintln!("killer: unknown command `{cmd}`\n");
                print_help();
                2
            }
        }
    }
}

// The eval memory cap needs the counting allocator. The library does not install it (an embedder may have its own);
// this binary does, unless the `mem-cap` feature already makes the library install it (two would not compile).
#[cfg(not(feature = "mem-cap"))]
#[global_allocator]
static ALLOC: killer_native::memcap::CountingAlloc = killer_native::memcap::CountingAlloc;

/// The interpreter recurses on the Rust stack for nested calls (callbacks, `serve` handlers,
/// resumed generators), and the default 1 MB main-thread stack overflows after one or two such
/// levels in a debug build, so every command runs on a thread with a large (lazily committed)
/// stack, like `killer_super` does.
fn main() {
    killer_native::http_metrics::mark_process_start();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let worker_args = args.clone();
    let worker = std::thread::Builder::new()
        .name("killer-main".to_string())
        .stack_size(512 * 1024 * 1024)
        .spawn(move || dispatch(&worker_args));
    let code = match worker {
        Ok(handle) => handle.join().unwrap_or(101),
        Err(_) => dispatch(&args),
    };
    std::process::exit(code);
}
