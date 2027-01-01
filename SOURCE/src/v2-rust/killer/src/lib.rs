// lib.rs - killer_rcore: High-performance Rust backend for Killer language
// Killer Advanced v4.0 - Benchmarking & Optimization Infrastructure
// Week 3-5: JIT compilation, benchmarking, and loop optimizations

//! Unsafe is denied crate-wide; modules that need `unsafe` (JIT, FFI, VM bridges) use `#![allow(unsafe_code)]`.

#![deny(unsafe_code)]
// Clippy: `cargo clippy --all-targets -- -D warnings` is a CI gate. The lints below are allowed crate-wide
// on purpose; everything else is fixed or allowed on the single item with its own reason.
// VmError carries rich diagnostics; boxing every `Err` would touch most call sites for little benefit.
#![allow(clippy::result_large_err)]
// Compiler and VM helpers thread several pieces of state explicitly instead of bundling them in structs.
#![allow(clippy::too_many_arguments)]
// Nested generic types (callbacks, caches) are spelled out where they are used.
#![allow(clippy::type_complexity)]
// Many runtime types have a `new()` with side effects or arguments-by-convention; a `Default` would add API.
#![allow(clippy::new_without_default)]
// Index loops in the VM, JIT and numeric kernels mirror the algorithms; iterator rewrites risk behaviour/speed.
#![allow(clippy::needless_range_loop)]
// `clamp` panics when min > max or a bound is NaN; the manual max/min form never panics.
#![allow(clippy::manual_clamp)]
// Script-facing methods named `add`, `next`, `from_str`, ... are part of the API, not trait impls.
#![allow(clippy::should_implement_trait)]

// v4.3 Refactoring: Source location tracking and safe mutex operations
pub mod safe_mutex;
pub mod source_location;
// Panic boundaries (a Rust panic caused by a script becomes a Killer error) and the debug-only panic test hook
pub mod panic_guard;

// Cycle-collecting GC (tri-color mark-and-sweep on top of Rc<RefCell<>>)
pub mod gc;

// Optional per-evaluation memory cap (counting allocator used by `eval`/`exec`)
pub mod memcap;
// Result-size checks for builtins whose output can be far larger than their arguments
pub mod size_caps;
// Only with the optional `mem-cap` feature does the library install the counting allocator itself (for embedders
// that want the eval memory cap and declare no allocator of their own). The Killer CLI binaries declare
// `memcap::CountingAlloc` themselves (`#[cfg(not(feature = "mem-cap"))]`, so the two never both exist). An embedder
// without either gets only the explicit pre-checks; see `memcap::is_installed`.
#[cfg(feature = "mem-cap")]
#[global_allocator]
static GLOBAL: memcap::CountingAlloc = memcap::CountingAlloc;

// Module declarations (Week 3-5 focus)
pub mod benchmark;
pub mod jit;
pub mod optimization;

// Error handling system with rich error types and source locations (v4.3)
pub mod error;
pub mod error_handling;

// SECURITY: Input validation, path safety, recursion limits (March 2026)
pub mod security;

// MODULE SYSTEM: Import/export, module registry, module loader
pub mod module_loader;

// HTTP CLIENT: REST API integration
pub mod http_client;

// LSP SERVER: IDE integration (autocomplete, diagnostics, etc)
pub mod lsp_server;

// CORE VM MODULES: Required by optimization_engine and vm (v4.3)
pub mod allocation_pool;
pub mod ast;
pub mod bytecode;
pub mod call_site_cache;
pub mod data_quality;
pub mod instruction_cache;
pub mod jit_compiler;
pub mod jit_x86; // Native x86-64 JIT: hot loop detection + machine code generation
pub mod kie; // KIE v0.1: Killer Infrastructure Engine (K-IR, plan, state, provider, policy)
pub mod kstr;
pub mod loop_pattern_detection;
pub mod nanbox; // NaN-boxing: 8-byte inline scalars, zero heap alloc for f64/bool/trit
pub mod native_codegen;
pub mod runtime_optimization;
pub mod stmt_parser;
pub mod value;
pub mod variable_caching;

// ARCHITECTURE: Consolidated optimization engine (March 2026 refactoring)
pub mod optimization_engine;

// MONITORING & OBSERVABILITY: SaaS production features (March-April 2026)
pub mod audit_logging; // Compliance audit trails (financial/security)
pub mod circuit_breaker; // Circuit breaker for error recovery
pub mod encryption;
pub mod health_check; // Health check system (liveness/readiness/startup probes)
pub mod logging; // Structured logging with correlation IDs
pub mod retry; // Retry policies with exponential backoff
pub mod telemetry; // Metrics collection (requests, latency, resources) // Cryptography (AES-256-GCM, password hashing, key management)

// Killer Standard Library - File I/O, Networking, JSON, HTTP
pub mod stdlib;

// Concurrency primitives - channels, mutexes, locks
pub mod concurrency;

// Nova Galaxy Engine v1 — Polyglot @lang{} runtime bridge
pub mod polyglot;
pub mod polyglot_front; // @lang { } bodies taken verbatim from the source before any other pass
pub mod polyglot_sandbox; // KILLER_POLYGLOT_SANDBOX: docker / podman / bwrap argument vectors

// Nova Galaxy Engine v1 — AI Assassin Assist Layer (logging, auto-debug, token budget, cost control)
pub mod assassin_assist;

// KhLM-Polyglot — 5-tier AI intelligence router for polyglot code ops (CAG→LLM→RLM→Ghost-108)
pub mod khlm_polyglot;

// Vision Engine — image_load / image_describe / khlm_vision (PNG/JPEG/BMP/GIF/WebP + LLM vision)
pub mod vision;

// Kala UI — world-class chat UI served at http://127.0.0.1:PORT/ via pure TCP
pub mod kala_ui;

// Killer UI engine — native panels / operator-style UI (TouchDesigner-adjacent *goals*; phased). See SOURCE/docs/KILLER_UI_ENGINE.md
pub mod killer_ui;

// Kala Generator — image generation (DALL-E 3 / Stability AI) + video generation (Runway Gen-3)
pub mod image_gen;
// Nova Native Image Generator — pure Rust procedural image synthesis (zero network, zero crates)
pub mod nova_gen;
// Nova Audio Engine — pure Rust WAV synthesis: ambient · nature · space · beat · ocean
pub mod nova_audio;
// Nova Video Engine — pure Rust animated GIF generator (GIF89a + LZW encoder)
pub mod nova_video;

// ── Android Native Modules — Pure Killer call recording engine ───────────────
// Microphone recording via AAudio NDK (Android) / simulated (Desktop)
pub mod android_audio;
// Phone state monitoring — call detection, VoIP apps, auto-record
pub mod android_phone;
// Foreground service, permissions, notifications, device info
pub mod android_service;
// Encryption, PIN lock, evidence hashing, secure wipe, integrity check
pub mod aead;
pub mod android_security;
pub mod os_random;

// ══════════════════════════════════════════════════════════════════════════════
// Production Module — Regex engine, Help/Docs, File DB, Formatter, Linter
// Score booster: takes Killer from 3/10 → 7/10 production readiness
// ══════════════════════════════════════════════════════════════════════════════
pub mod production;

// ══════════════════════════════════════════════════════════════════════════════
// 10x Module — Package Manager, LSP Server, DAP Debugger, Docs Site Generator
// Score booster: takes Killer from 7/10 → 10/10 production readiness
// ══════════════════════════════════════════════════════════════════════════════
pub mod killer_10x;

// ══════════════════════════════════════════════════════════════════════════════
// Improve Module — Enhanced Errors, Import System, Watch Mode, Stack Traces,
// REPL Completions, Perf Baseline, Doc Comments Parser
// Final push: 8/10 → 9.5/10
// ══════════════════════════════════════════════════════════════════════════════
pub mod killer_improve;

// AI/ML Engine — native Rust primitives & demos (math, classical ML, NN building blocks, NLP, tabular RL, agents, etc.) — not a full PyTorch-scale stack; AGI/ASI are not here
pub mod ml_module;

// Nova Galaxy Engine v1 — Vector Memory (TF-IDF embeddings, cosine similarity, KhLM auto-recall)
pub mod vector_memory;

// Affect Engine — 6-dimensional emotional state that colors all AI responses
pub mod affect;

// Imagination Engine — counterfactual reasoning, conceptual bridges, extrapolation
pub mod imagination;

// Guardian Engine — Human Protection Principle — Killer's first and final law
// Created by Sai Arun Kumar Katherashala
pub mod guardian;

// Generics system - type parameters and constraints
pub mod generics;

// Advanced features: JIT, Package Manager, Memory Profiling, FFI (v4.0+), GC, REPL, Debugger
pub mod advanced_features;

// Foreign Function Interface - Call C libraries from Killer (PLANNED v4.0)
// pub mod ffi;

// Dynamic FFI - Runtime library loading with callbacks (PLANNED v4.0)
// pub mod ffi_dynamic;

// Standard Library Builder - 220+ functions (Math, String, Collections, I/O, Time, Type, Concurrency)
pub mod stdlib_builder;

// ══════════════════════════════════════════════════════════════════════════════
// Standard Library Implementation - Phase 21-28 Solvers (NOW IMPLEMENTED)
// (33 tiny placeholder modules for these domains were archived to archive/stubs/ - see docs/STATUS.md)
// ══════════════════════════════════════════════════════════════════════════════

#[doc(hidden)]
pub mod linear_algebra;

#[doc(hidden)]
pub mod cryptography_solver;

#[doc(hidden)]
pub mod session;

#[doc(hidden)]
#[doc(hidden)]
pub mod streaming;

/// Server-Sent Events: 50+ functions (connection management, event publishing, formats, client management, channels)
pub mod sse;

// Async/Await - Non-blocking I/O and async functions
pub mod async_await;

// Async runtime: global future registry + task scheduler
pub mod async_runtime;

// Type system for static type checking and inference
pub mod type_system;

// Monitoring and metrics framework
pub mod monitoring;

// Killer Super: Advanced 16-stage production compiler
pub mod killer_super;

// Temporal computing: event log, causality, time-series, reversible execution
pub mod time_machine;

// -- LLM Integration (native, zero external deps) -----------------------------
pub mod ai_cache; // content-hash disk cache for embeddings and opt-in completions
pub mod ai_complete; // llm_complete(opts, prompt): non-streaming completion with the options dict
pub mod bigint; // arbitrary-precision integers (Value::BigInt)
pub mod bigint_ops; // BigInt operators and builtins
pub mod cache_mgr; // built-in cache cap: size + age limits, LRU eviction, `killer cache` (docs/CACHE.md)
pub mod cli_tools; // fmt / lint / run helpers behind the `killer` driver
pub mod closure_scan; // which closure-captured locals must be shared cells
pub mod controlflow; // lowers match/switch/do-while/C-style for/destructuring for into core statements
pub mod csv_builtins; // RFC 4180 parse_csv / to_csv
pub mod dap; // Debug Adapter Protocol server (`killer_dap`)
pub mod embed_builtins; // mock_embed, llm_embed_batch, llm_embed(opts, text)
pub mod eval_builtins; // eval(code, vars) / exec(code, vars)
pub mod exprsplit; // top-level operator splitting for the expression parser
pub(crate) mod fast97; // off switches of the #97 speed work (nested_data, closures)
pub mod fs_builtins; // isDir / isFile
pub mod fuzz_targets; // fuzz entry points shared by fuzz/ (cargo-fuzz) and tests/fuzz_smoke.rs
pub mod gui_builtins; // gui_open(): the browser as a window (see std/gui.killer)
pub mod gui_native; // native widgets: window(), message_box() (see std/gui_native.killer)
pub mod hints; // friendlier explanations for well-known compile mistakes
pub mod http_metrics; // Prometheus metrics for serve and scripts (metric_inc, metric_set)
#[cfg(feature = "tls-rustls")]
pub mod http_native; // in-process HTTP/1.1 client behind http_req (keep-alive pool, proxies; #79)
#[cfg(feature = "tls-rustls")]
pub mod http_native_tls; // rustls trust store and handshake for http_native
pub mod http_req; // hardened curl core for the http_* client builtins
pub mod http_serve; // real HTTP server with Killer handlers
pub mod http_signals; // graceful shutdown of serve on SIGTERM/SIGINT and console control events
pub mod http_sse; // SSE replies for serve handlers
pub mod imports; // compile-time `import "file.killer"` inclusion
pub mod iter_builtins; // list(x), generator materialisation
pub mod json_lang; // strict JSON parser and serializer for json_parse / json_stringify
pub mod jwt; // jwt_sign / jwt_verify (HS256/384/512)
pub mod lambda; // lifts anonymous functions (fn(x){..}, x => ..) into named ones
pub mod lang_builtins; // everyday builtins: ord/chr, padding, logs, stats, base64, sets
pub mod limits; // structural limits (nesting depth, expression length) checked before compiling
pub mod linemask; // the one string/comment mask the string-based passes share
pub mod llm_stream; // streaming LLM output (llm_stream / llm_stream_cb)
pub mod log_builtins; // log_info/warn/error, load_env
pub mod lsp_core; // language server (LSP over stdio) used by killer_lsp / `killer lsp`
pub mod mysql_client; // mysql_connect / mysql_query / mysql_exec / mysql_ping / mysql_close (MySQL and MariaDB client protocol)
pub mod net_ai; // network + AI building blocks: serve/route, http_request, vec_*, chunking, logging
#[cfg(feature = "tls-rustls")]
pub mod net_rustls; // TLS through rustls instead of the openssl helpers (`--features tls-rustls`)
pub mod net_sock; // real TCP / UDP / WebSocket sockets
pub mod net_tls_server; // TLS listener side (openssl s_server per connection)
pub mod ordered_map; // insertion-ordered map behind dictionaries
pub mod overlay_native; // overlay_*: transparent click-through always-on-top drawing window (on-screen keyboards, HUDs)
pub mod package_manager; // semver versions/requirements and in-memory registry model
pub mod parallel_map; // parallel_map(f, list): run a function over a list on all cores
pub mod pg_client; // pg_connect / pg_query / pg_exec / pg_close (PostgreSQL wire protocol v3)
pub mod pkg_cli; // killer_pkg subcommands (new, add, install, publish, ...)
pub mod pkg_files; // package file set, content hash, archive format
pub mod pkg_manifest; // killer.toml and killer.lock
pub mod pkg_paths; // where bare imports find installed packages
pub mod pkg_registry; // file / HTTP package registries
pub mod pkg_resolve; // dependency resolution with conflict diagnostics
pub mod pkg_toml; // TOML subset for killer.toml / killer.lock
pub mod profile_cli; // `killer profile` / `killer_super --profile`
pub mod purity; // purity analysis and bounded automatic memoization (speed plan B1)
pub mod rag_builtins; // chunk_text, chunk_by_sentence, count_tokens, build_rag_prompt
pub mod sourcemap; // per-line origin tracking across the source-rewriting passes
pub mod sql_engine; // sql_open / sql_exec / sql_query / sql_close
pub mod stdio_builtins; // eprintln / eprint (standard error)
pub mod sugar; // surface syntax sugar rewritten to core Killer before compiling
pub mod testfw; // test blocks, assert diffs, `killer test`, JUnit XML
pub mod text_methods; // capitalize/title/find/count/zfill/is* and method-call fallback to builtins
pub mod text_util; // UTF-8 safe truncation helpers
pub mod tool_path; // absolute-path lookup of openssl / curl / powershell (no cwd, no relative PATH)
pub mod uncertain;
pub mod vec_builtins; // dense vector store: vec_new/add/search/save, cosine, dot, top_k
pub mod vm_debug; // step debugger: `killer debug`
pub mod vm_profile; // VM profiler: call counts, self/inclusive time, line hits, flame graph
pub mod wasm_compile; // `killer wasm`: numeric functions to a .wasm module
pub(crate) mod win32_sys; // Win32 functions shared by gui_native and killer_ui::window_win32 // interval arithmetic and three-valued comparison for `believe` values

pub mod cffi; // C FFI: dlopen/LoadLibrary + ffi_call (zero deps)
pub mod fast_hash; // FNV hasher for VM scope maps
pub mod jit_fn; // function-level JIT for pure numeric functions (x86-64)
pub mod llm;
pub mod typecheck; // gradual type checker: optional annotations, definite errors only // Ollama (TCP) + OpenAI/Anthropic/Groq (curl) — complete/embed/ask

// -- Native Inference Engine — Killer runs its own LLMs, no Ollama, no cloud --
pub mod inference; // GGUF loader + BPE tokenizer + transformer forward pass

// -- Native AI subsystem -------------------------------------------------------
pub mod ai; // Core AI runtime: providers, cache, batching, config
pub mod ai_analyzer; // Pattern detector + hint generator (Phase 2)
pub mod ai_annotations; // @ai_assist / @ai_schedule / @ai_validate annotations
pub mod ai_code_analyzer; // AST-level code analyzer with optimization hints
pub mod ai_optimizer; // ML-driven JIT threshold tuning
pub mod ai_workflow_engine; // Secure workflow orchestration (Phase 3)

// LLM client façade, multi-agent framework, super-agent workflows (see tests/ai_integration_tests.rs)
pub mod super_agent_layer;

// -- Compression primitives (RLE, base64, hex) — wired as builtins -------------
pub mod compression_module;

// JSON (used by `web_framework` request helpers)
pub mod json_module;

// SuperProcessor stack + HTTP helpers (std only) — integration tests in `tests/superprocessor_*`, `tests/http_server_tests.rs`
pub mod batch_processing;
pub mod data_sharding;
pub mod distributed_queues;
pub mod http_server;
pub mod lazy_evaluation;
pub mod spill_to_disk;
pub mod stream_processing;
pub mod super_processor;
pub mod web_framework;

// -- Debug Intelligence — "Developer Can Relax" system ------------------------
// debug_check / auto_fix / explain_error / suggest_refactor / auto_test /
// perf_profile / ai_pair / killer_debug_agent / watch / watch_report
pub mod debug_intelligence;

// -- Core interpreter pipeline ------------------------------------------------
pub mod builtin; // Built-in functions (len, push, etc.)
pub mod builtin_dispatch; // Forward `BuiltinFunctions::call` for modules that must not cycle with `builtin`
pub mod channel_registry; // Global channel registry for chan_new/send/recv builtins
pub mod compiler; // Killer → bytecode compiler
pub mod datetime; // Date/time operations
pub mod exception; // Exception manager for try/catch/throw
pub mod generator; // Generator/yield manager
pub mod ghost_hive; // Ghost Hive — 1M-agent evolution engine on Ghost VM
pub mod ghost_lang; // GhostLang — high-level language that compiles to Ghost assembly
pub mod ghost_vm; // Ghost VM — cold-resumable capsule (GHST) + fuel-bounded interpreter
pub mod ghost_world; // Ghost WorldHost — file I/O, HTTP, time, pages, data processing
pub mod http; // HTTP client utils
pub mod json_csv; // JSON and CSV parsing
pub mod lexer; // Tokenizer: source text → Vec<Token>
pub mod net; // Networking stdlib
pub mod objects; // Object / class instance support
pub mod operations; // Arithmetic & comparison helpers
#[path = "optimizer.rs"]
pub mod optimizer; // Bytecode optimizer (dead-code, CSE)
pub mod regex_engine; // Native regex engine (no external crates)
pub mod simd_ops; // SIMD-accelerated operations
pub mod stack; // Value stack helpers
pub mod tool_calling; // KhLM tool registry + dispatch (uses `builtin_dispatch`, not `builtin` directly)
pub mod version;
pub mod vm; // Bytecode virtual machine // Version constants

// Supernova Lightning Engine — native built-in runtime (no external .killer file needed)
pub mod supernova;

// -- KORE — Killer Optimized Record Exchange -----------------------------------
// Binary columnar format: PAX layout + bloom filters + delta/dict/LZ77 + per-column encryption
// Beats Parquet+Snappy in read speed; beats CSV in size; unique AI metadata block
pub mod kore;
// -- KORE v2 — World-Class Columnar Format (beats Parquet on every dimension) ----
// Per-column Huffman(LZ77), 9 codecs, CRC32, bloom filters, predicate pushdown
pub mod kore_v2;
// -- KORE Query Engine — SQL-like queries on KORE files (SELECT/WHERE/GROUP BY) --
pub mod kore_query;
// -- KORE Transactions — ACID writes + Time Travel versioning --------------------
pub mod kore_txn;
// -- KORE Transaction Registry — global handle store for builtin kore_txn_* -----
pub mod txn_registry;
// -- KORE Engine FFI — Killer ↔ kore-ffi static library (Phase 2) ---------------
pub mod kore_engine;
// -- Nova Compression — KORE columnar encoding + LZ77 (no external deps) ---------
// nova_write / nova_info / nova_read_col builtins
pub mod conn_native; // conn_*: one API over the databases Killer talks to (its own SQL engine, DuckDB, SQLite, PostgreSQL, MySQL)
#[cfg(feature = "duckdb")]
pub mod duckdb_engine; // DuckDB embedded in the binary (`--features duckdb`)
pub mod fft_native; // fft, ifft, fft_mag, dominant_freq
pub mod formatter; // `killer-native --format` code formatter
pub mod inflate; // DEFLATE / gzip / zlib decoder (Parquet GZIP pages)
pub mod kafka_native; // kafka_connect / kafka_topics / kafka_produce / kafka_fetch / kafka_offsets / kafka_close
pub mod linter;
pub mod lz4_block; // LZ4 block / frame decoder (Parquet LZ4 pages)
pub mod nova;
/// Trit packing (NOVT) — orthogonal to [`nova`] NOVZ file compression; see module docs.
pub mod nova_trit_codec;
pub mod onnx_native; // onnx_*, f32_*: a dependency-free ONNX inference engine for convolutional models
pub mod parquet; // Apache Parquet reader/writer for flat tables (Kore/Nova interop with DuckDB, Spark, pandas, Polars)
pub mod parquet_encodings; // Parquet DELTA_* and BYTE_STREAM_SPLIT value decoders
pub mod parquet_native; // parquet_*: builtins over `parquet`
pub mod redis_native; // redis_connect / redis_cmd / redis_pipeline / redis_close (RESP2 client)
#[cfg(feature = "sqlite")]
pub mod sqlite_engine; // SQLite embedded in the binary (`--features sqlite`)
pub mod test_runner; // `killer-native --test` runner // Source linter (INFO/WARN/ERROR)
pub mod trace_native; // image_read, trace_contours, simplify_path, join_contours, resample_path
pub mod voice_native; // voice_*: offline speech recognition (Windows SAPI) for voice-controlled scripts
pub mod zstd_decode; // Zstandard frame decoder (Parquet ZSTD pages)

// -- World-Class Stdlib Modules ------------------------------------------------
pub mod killer_async; // Executor pool, TaskHandle, select/join, AsyncChannel
pub mod killer_cli; // CLI arg parser: flags, options, subcommands, help gen
pub mod killer_collections; // Set, OrderedMap, PriorityQueue, Deque, LinkedList, Iterator
pub mod killer_serialization;
pub mod killer_subprocess; // ProcessBuilder, Pipeline, shell, capture, which
pub mod killer_testing; // Mock, Fixture, PropTest, SnapshotStore, ParamTest // TOML parser/writer + MessagePack encoder/decoder
                        //
                        // Re-export main components at crate level
pub use benchmark::{BenchmarkHarness, BenchmarkMetrics, BenchmarkRunner, LoopType, PerformanceReport};
pub use error_handling::{suggest_similar, ErrorKind, ErrorRecovery, ErrorSeverity, KillerError, Result};
pub use jit::{JITCache, JITLoader, LoopSignature, RustCompiler};
pub use optimization::{LoopAnalyzer, LoopUnroller, OptimizationConfig, OptimizedCodeGenerator};
// pub use parser::{Parser, Lexer, AstNode, AstNodeType, Token, TokenType};  // Use killer_super parser
pub use monitoring::{HealthMonitor, HealthStatus, Measurement, Monitor, PhaseMetrics, ResourceMetrics};
pub use type_system::{FunctionSignature, TypeAnnotation, TypeChecker, TypeEnvironment, TypeKind};
// pub use ffi::{CType, CValue, CFunction, FFIError, FFIBindings, load_library, call_c_function};  // PLANNED v4.0

// Re-export Killer Super components
pub use killer_super::{
    CacheAnalyzer, CompilationProfile, CompilationResult, CompilerMode, CompilerStats, GpuDevice, GpuDeviceType,
    GpuExecutionPlan, GpuKernel, KillerSuper, KillerSuperConfig, LLVMFunction, LLVMInstruction, LLVMModule,
    MemoryAccessAnalyzer, OptimizationLevel, StageProfiler, TargetArch,
};

// Re-export core interpreter types for binary and external consumers
pub use bytecode::Program;
pub use compiler::{compile_killer_ast, compile_killer_debug, compile_killer_default, compile_killer_subset};
pub use error::VmError;
pub use stmt_parser::{parse_killer_program, run_killer_parsed};
pub use vm::VirtualMachine;

/// KhLM / RLM helpers for embedders and tools (model path heuristics, synthesis context budget).
pub use llm::{is_rlm_model_path, khlm_synth_context_char_limit};

/// Run Killer **source text** through the default line-oriented pipeline → VM.
///
/// For the **token parser → full AST compiler** path (classes, richer `Stmt` coverage when parsed),
/// use [`run_killer_parsed`]. See `SOURCE/docs/LANGUAGE_PIPELINE.md`.
///
/// A Rust panic in the compiler or the VM is returned as an `internal error` runtime error (the VM is dropped).
pub fn run_killer_source(source: &str) -> std::result::Result<(), error::VmError> {
    panic_guard::catch_vm(|| {
        let program = compiler::compile_killer_default(source)?;
        let mut machine = vm::VirtualMachine::new();
        machine.run(&program)
    })?
}

/// [`run_killer_source`] for a command-line run whose process exits right after it returns
/// (`killer_super --run`, `killer run`). After a successful run the program's data (every value
/// still held by the VM: globals, frame slots, the operand stack) and the compiled program are not
/// freed one by one: the process is about to end, and freeing 100k dicts cost about a fifth of a
/// record-building script (#91). Nothing observable is skipped: no `Value` owns an operating-system
/// resource (sockets, files, database connections and transactions live in registries keyed by a
/// number handle, which this does not touch), and the VM itself is still dropped normally.
/// `KILLER_NO_FAST_EXIT=1` frees everything as before. Never call this from a process that goes on
/// running (tests, servers, the REPL): the memory would stay allocated.
pub fn run_killer_source_exiting(source: &str) -> std::result::Result<(), error::VmError> {
    panic_guard::catch_vm(|| {
        let program = compiler::compile_killer_default(source)?;
        let mut machine = vm::VirtualMachine::new();
        let r = machine.run(&program);
        if r.is_ok() && vm::exit_teardown_skip_enabled() {
            machine.leak_values_for_exit();
            std::mem::forget(program);
        }
        r
    })?
}

/// Run a pre-built [`ast::Stmt`] program through the **AST** compiler → VM (classes, methods, full `Stmt` surface).
///
/// Use when constructing the AST in Rust or when a future parser feeds [`ast::Stmt`].
pub fn run_killer_ast(statements: &[ast::Stmt]) -> std::result::Result<(), error::VmError> {
    panic_guard::catch_vm(|| {
        let program = compiler::compile_killer_ast(statements)?;
        let mut machine = vm::VirtualMachine::new();
        machine.run(&program)
    })?
}

// Version string
pub const VERSION: &str = "4.0.0-week5";

/// Main entry point for JIT compilation pipeline
///
/// # Example
/// ```ignore
/// use killer_rcore::{LoopDetector, RustCodegen, RustCompiler, JITLoader, JITCache};
/// use std::path::Path;
///
/// // Step 1: Detect hot loops in AST
/// let detector = LoopDetector::new();
/// let hot_loops = detector.detect_hot_loops(&ast);
///
/// // Step 2: Generate Rust code
/// for loop_profile in hot_loops {
///     let generator = RustCodegen::new();
///     let rust_code = generator.generate(&loop_profile);
///     
///     // Step 3: Compile to native binary
///     let compiler = RustCompiler::new();
///     let result = compiler.compile(&rust_code, "killer_jit_loop");
///     
///     if result.success {
///         // Step 4: Load and execute
///         let loader = JITLoader::new();
///         if let Some(binary) = result.binary_path {
///             let _result = loader.execute_loop_function(&binary, "killer_jit_loop_0");
///         }
///     }
/// }
/// ```
pub fn compile_pipeline_version() -> &'static str {
    "Week 3-5: JIT compilation + Benchmarking + Loop optimization (unrolling, vectorization)"
}

#[cfg(test)]
mod lib_tests {
    use super::*;

    #[test]
    fn test_version_string() {
        assert_eq!(VERSION, "4.0.0-week5");
    }

    #[test]
    fn test_pipeline_description() {
        let desc = compile_pipeline_version();
        assert!(desc.contains("Week 3"));
        assert!(desc.contains("optimization") || desc.contains("week 5"));
    }
}
