# Killer feature status

One table of what Killer has and what it does not, kept in step with the code. Status values:
**yes** (built, and a test or checked example named in the Proof column exercises it), **partial** (works with a stated limit, or only partly tested), **untested** (code exists but no test or run proves it), **no** (not built). The Proof column names test files found by grep; they were not re-run for this page, so "yes" means "a named test exists", not "passes today". Stability of each area: [STABILITY.md](STABILITY.md); security: `SOURCE/docs/project/THREAT_MODEL.md`.
The row-by-row history is in the root `tracker.csv`; the Python comparison is in [PYTHON_COMPARISON.md](PYTHON_COMPARISON.md).

## Language

| Feature | Status | Notes | Proof |
|---|---|---|---|
| Variables, functions, closures, recursion | yes | f64 numbers, automatic big integers at 2^53 | tests/language_basics.rs, tests/bigint.rs, parity/probes.py (166 probes) |
| Classes, inheritance, `this`, `new` | yes | | tests/language_basics.rs, tests/python_gap.rs |
| Operator overloading (`__add__`, `__eq__`, ...) | yes | reflected forms too | tests/language_basics.rs (`__add__`), tests/python_gap.rs |
| Properties (`get` / `set`) | yes | | tests/python_gap.rs (`getters_and_setters_work_like_python_properties`) |
| `abstract`, `interface`, `implements` | yes | an interface is a parent class whose bodiless methods throw | tests/language_additions.rs |
| `enum` | yes | | tests/language_additions.rs |
| `const` | yes | checked at compile time | tests/language_additions.rs, tests/language_basics.rs, tests/language_semantics.rs |
| Private members | yes | `private fn`, `private a, b`; compile error outside the class | tests/language_additions.rs |
| Pattern matching: values, `\|`, guards, bindings | yes | | tests/language_basics.rs, parity/probes.py (166 probes) |
| Pattern matching: list patterns `[a, ...rest]` | yes | nested too | tests/language_basics.rs, tests/slots_diff.rs |
| Pattern matching: dict patterns `{name, age: n}` | yes | nested too | tests/language_additions.rs |
| Destructuring: lists, dicts | yes | `{a, b: c} = d` | tests/language_basics.rs, tests/language_additions.rs |
| Spread `...` in lists and dicts | yes | | tests/language_basics.rs, tests/language_additions.rs |
| Sets, dicts, lists, strings, ranges | yes | set literal `{1, 2}` | tests/language_basics.rs, tests/builtin_pythonic.rs |
| Comprehensions, lambdas, generators | yes | | tests/generators.rs, tests/language_basics.rs |
| `for`, `while`, `do-while`, `break`, `continue` | yes | | tests/for_loops.rs, tests/language_additions.rs, parity/probes.py (166 probes) |
| Labeled `break` / `continue` | yes | `for`, `while`, `do-while` | tests/language_additions.rs (`break <label>`) |
| `try` / `catch` / `finally`, `throw` | yes | | tests/language_basics.rs, tests/error_lines.rs |
| `with` (context managers) | yes | `__exit__` cannot swallow an exception | tests/python_gap.rs (`__exit__`) |
| `async` / `await`, threads, channels | yes | | tests/concurrency_stress.rs, tests/thread_safety.rs, tests/language_basics.rs |
| Modules and `import` | yes | | tests/language_basics.rs, tests/packages.rs |
| Type hints | partial | checked; Python-style names accepted | tests/compiler_consistency.rs (annotated functions); no dedicated type-error test found by name |
| Unicode names and text | yes | | tests/string_index.rs, tests/perf_regress.rs |
| Fractions and complex numbers | yes | library written in Killer | tests/language_additions.rs, tests/bigint.rs |
| Macros | yes | `macro name(a) { ... }` and `name!(x)`, text expansion, hygienic (body-local names renamed per expansion, `$name` to capture) | tests/language_additions.rs |
| Polyglot `@lang { }` blocks | yes | runs an installed interpreter or compiler as a subprocess and returns its stdout (no transpiling); body taken verbatim; `@lang(a, b) { }` passes values as JSON (`KILLER_ARGS`); timeout, output cap, memory and CPU limits (`POLYGLOT_E_LIMIT`), optional persistent python worker (`KILLER_POLYGLOT_WORKER=1`, fresh namespace per block), optional sandbox (`KILLER_POLYGLOT_SANDBOX` = docker, podman or bwrap; argument vectors unit-tested, real engines tested only where installed), scrubbed env, private temp dir, absolute runtime paths, `POLYGLOT_E_*` errors, policy (`KILLER_POLYGLOT_ALLOW`, `KILLER_PROFILE=strict` needs a sandbox), audit log; no isolation with the default sandbox `none`. Runtimes tested here: python, bash, sh, ruby, perl, java, PowerShell (Windows); node, go, lua, gcc only if installed | tests/polyglot.rs, tests/capabilities.rs, unit tests in src/polyglot.rs and src/polyglot_front.rs |
| `eval` / `exec` of text | yes | fresh VM, same capabilities as the caller (no new power), 50M-step / 30 s / 256 MB memory limit (`max_memory_mb` option, `KILLER_EVAL_MAX_MEMORY`, 1 to 2048); live-memory check only in the CLI binaries or with the `mem-cap` feature / `CountingAlloc` installed (without it the live-memory check does not exist, only the pre-checks, steps and time apply); WARNING: never eval untrusted text, it runs with all of the caller's powers | tests/eval_safety.rs, tests/eval_memory.rs, tests/eval_memory_cli.rs, tests/eval_memory_embedded.rs, tests/memory_soak.rs |

## Standard library

| Feature | Status | Notes | Proof |
|---|---|---|---|
| Math, statistics, random, big integers | yes | | tests/bigint.rs, tests/builtin_pythonic.rs, tests/modulo.rs |
| Strings, formatting (`format`, `%`), regex | yes | | tests/builtin_pythonic.rs, tests/string_index.rs, tests/string_append.rs |
| Files: `open`, `with`, `for line in f` | yes | text only (`r`, `w`, `a`); no binary mode | tests/capabilities.rs (gating); open/with in tests/python_gap.rs; not every mode tested by name |
| JSON, CSV, base64, hashing, HMAC | yes | SHA-256, HMAC-SHA256, base64 verified against FIPS 180 / RFC 4231 / RFC 4648 | hashing, HMAC, base64: tests/crypto_vectors.rs; JSON and CSV: tests/realworld.rs and parity realworld programs only |
| JWT HS256 (also HS384, HS512) | yes | `jwt_sign` / `jwt_verify`: alg allow list (default `["HS256"]`, `none` always refused), constant-time signature check, `exp`/`nbf`/`iat` with 60 s leeway, `exp` required by default, `aud`/`iss`, strict base64url, 16 KiB limit, secret at least 32/48/64 bytes; no capability needed ([LANGUAGE.md](LANGUAGE.md#json-web-tokens-jwt)) | tests/jwt.rs (`rfc7515_appendix_a1_token_verifies_with_the_rfc_key`, tamper, alg none, alg confusion, time claims, audience, size, short secret); src/jwt.rs unit tests (RFC 4231 HMAC-SHA384/512) |
| JWT ES256 | optional (off by default) | cargo feature `jwt-pubkey` (RustCrypto `p256` 0.14, crypto-bigint 0.7): sign with a PKCS#8 / SEC1 PEM or a JWK with `d` (deterministic RFC 6979), verify with an SPKI PEM or JWK public key (a JWK `d` is ignored, a private-key PEM refused); ES256 must be in `algorithms`; 64-byte `r || s` signatures only (no DER), high-S accepted per RFC 7518; an HMAC secret never verifies ES256 and a PEM key or JWK is never an HMAC secret (that last check is in every build). Without the feature, verification says "unsupported algorithm ES256: needs the jwt-pubkey feature" ([LANGUAGE.md](LANGUAGE.md#es256-optional-feature-jwt-pubkey)) | `cargo test --features jwt-pubkey --test jwt` (tests/jwt.rs `es256::*`: RFC 7515 A.3 vector, RFC 6979 A.2.5 signing vector (unit test), sign round trips with every private key form, openssl-signed fixture tokens and a high-S twin, strict signatures, key confusion, malformed JWKs, a script that signs and verifies); default build: `es256_verification_without_the_feature_names_the_feature`, `es256_signing_without_the_feature_names_the_feature`, `a_pem_key_is_never_an_hmac_secret` |
| JWT RS256, PS256, ES384, ES512, EdDSA | no | their crates (rsa, p384, p521, ed25519-dalek) are not available offline; `jwt_sign`/`jwt_verify` fail with "unsupported algorithm RS256: not built: needs a crate not available offline" | tests/jwt.rs (`public_key_algorithms_are_reported_as_not_built`) |
| Dates and times | partial | | no dedicated test found by name; parity probes only |
| Encryption | yes | ChaCha20-Poly1305 (RFC 8439), SHA-2, HMAC, PBKDF2-HMAC-SHA256 from the RustCrypto crates (`chacha20poly1305` had an [NCC Group audit](https://github.com/RustCrypto/AEADs/tree/master/chacha20poly1305#readme); `sha2`, `hmac`, `pbkdf2` are widely used and reviewed), OS random; checked against RFC/FIPS vectors, Killer itself not audited; no AES, SHA-3, Argon2 or public-key crypto ([CRYPTO.md](CRYPTO.md)) | tests/crypto_vectors.rs (FIPS 180-4, RFC 4231, RFC 7914, RFC 8439, RFC 4648; tamper tests) |
| HTTP client and server | yes | | tests/net_ai.rs, tests/ssrf_guard.rs, tests/http_server_tests.rs (request parsing only) |
| Prometheus metrics | yes | opt-in `serve(..., {metrics: true})`: text format 0.0.4, `killer_http_requests_total{server,method,status}` (bounded labels, one `server` label per server), duration histogram, in-flight and queue-depth gauges, `killer_http_rejected_total`, `process_start_time_seconds`, `killer_build_info`; script counters and gauges `metric_inc` / `metric_set` with name validation and a 1000 label-set cap; the scrape gets `503` when the queue is full ([LANGUAGE.md](LANGUAGE.md#http-server-prometheus-metrics)) | tests/http_metrics.rs (exposition parsed by a test parser, exact counts over 20 concurrent rounds, escaping, cardinality cap, off by default, queue-full 503) |
| Health probes | yes | opt-in `serve(..., {health: true})`: `/healthz` liveness (`200` while accepting, also with a full queue) and `/readyz` readiness (`503` while stopping, with a full queue or `ready_queue` requests waiting), optional `health_check` hook; both bypass the handler ([LANGUAGE.md](LANGUAGE.md#http-server-health-probes)) | tests/http_health.rs (bypass and not counted, readiness flips while requests wait and with a full queue, hook true/false/throw, bad options); off by default: tests/http_metrics.rs |
| Container image | partial | `Dockerfile` (multi-stage `rust:1-slim` builder with `cargo build --release --locked --bin killer`, `debian:slim` runtime with only the binary, non-root user, `EXPOSE 8080`, curl-free HEALTHCHECK on `/healthz`) and `.dockerignore` are present; **the image is not built in this repo** (no Docker in CI) and none is published; Kubernetes probe YAML in [DEPLOYMENT.md](DEPLOYMENT.md) | tests/dockerfile.rs (COPY sources exist and are not ignored, `--locked`, non-root, HEALTHCHECK script passes against a live server and fails without one); no image build |
| TCP sockets | yes | `tcp_listen`, `tcp_connect`, `sock_send`, `sock_recv` | tests/sockets.rs |
| UDP sockets | yes | `udp_bind`, `udp_send`, `udp_recv` | tests/sockets.rs |
| WebSocket client and server | yes | `ws://`, and `wss://` through TLS; text messages | tests/sockets.rs, tests/tls_server.rs |
| TLS client sockets | yes | `tcp_connect_tls`, `wss://`; verified in-process through rustls (default build, feature `tls-rustls`: bundled Mozilla roots plus `ca_file`, host name checked, no way to turn checks off) or through the system `openssl` command (`--no-default-features`) | tests/sockets.rs, tests/tls_verify.rs (hostname mismatch, expired, self-signed, `insecure` ignored), tests/tool_resolution.rs; a `--no-default-features` build needs system `openssl` |
| TLS servers (HTTPS, `wss://`) | yes | `tls_listen` / `tls_accept`, `serve(..., {tls: {cert, key}})`, `ws_accept` on a TLS listener; default build: in-process rustls, PEM chain + PKCS#8/RSA/EC key; `--no-default-features`: one `openssl s_server` child per connection (a PowerShell `SslStream` script on Windows), needs `openssl` on the PATH | tests/tls_server.rs; a `--no-default-features` build needs system `openssl` |
| rustls TLS backend | yes (default) | cargo feature `tls-rustls`, on by default (rustls 0.23 with the `ring` provider, webpki-roots, rustls-pki-types), replaces the `openssl` helpers for TLS sockets and the TLS server; handshakes are in-process (about 7 ms instead of about 1.3 s per client connection in a debug build on Windows). `http_request` and LLM calls still use `curl`. `cargo build --no-default-features` keeps the old OS-helper backend (`openssl`, plus PowerShell for the TLS server on Windows), whose per-connection helper start is slow under load (see LANGUAGE.md, TLS server) | `cargo test` (tests/tls_server.rs, tests/sockets.rs, tests/tls_verify.rs, net_rustls unit tests); CI runs the whole suite with the default features and the TLS tests with `--no-default-features` on Windows, Linux and macOS |
| SQL database | yes | `sql_open` / `sql_exec` / `sql_query`: SQL with joins (INNER, LEFT, CROSS), aliases, subqueries, GROUP BY / HAVING, DISTINCT; file or memory | tests/sql_joins.rs, tests/language_additions.rs |
| PostgreSQL client | partial | `pg_connect` / `pg_query` / `pg_exec` / `pg_close`: protocol v3, SCRAM-SHA-256 (MD5/cleartext only by opt-in), simple and parameterized (`$1`) queries, SQLSTATE errors; plaintext only (no TLS), text values only, no COPY. Tested against an in-test fake server only; the live test runs only when `KILLER_PG_URL` is set | tests/pg_client.rs (`scram_login_simple_query_rows_and_close`, `extended_query_binds_parameters_as_text`, `malformed_or_oversized_server_messages_are_errors_not_panics`, `live_server_when_killer_pg_url_is_set`), src/pg_client.rs (`scram_rfc7677_test_vector`) |
| Process control, environment | partial | | tests/capabilities.rs (gating only); behaviour not separately tested by name |
| Graphical windows (GUI) | yes | native widgets with `window(...)` (label, button, input, checkbox, list, combo, `message_box`): real Win32 controls on Windows, a headless model elsewhere or with `KILLER_GUI_HEADLESS=1`; the browser window `gui_show` / `gui_open` works everywhere. Real windows were created and driven in tests but never looked at on a screen | tests/gui_native.rs (programmatic only) |
| WebAssembly output | partial | `killer wasm`: numbers, ASCII strings (concat, compare, index, iterate) and lists of numbers (index, assign, push, iterate) with a bump allocator and host helpers; no dicts, objects, `str()`, lists of strings, or non-ASCII text | tests/wasm.rs |
| Matrix library | yes | `Matrix`, det, inverse, solve; written in Killer (not fast for big sizes) | tests/integration_week6_phase2_realworld.rs, tests/integration_week8_phase_b.rs (mention Matrix; not re-verified) |

## AI

| Feature | Status | Notes | Proof |
|---|---|---|---|
| Local model inference (GGUF) | partial | LLaMA-family decoder models. BPE merge ranks, GPT-2 / LLaMA 3 / Qwen2 / StarCoder pre-tokenizers (`tokenizer.ggml.pre`; other names warn and use GPT-2; Unicode 15 General_Category classes, 200000 random strings identical to a Python `re` reference), NEOX RoPE (Qwen2) and shape validation at load are unit tested; architectures are an allowlist (`llama`, `mistral`, `qwen2`), every other `general.architecture` (Phi, Gemma, Qwen3, StableLM, Falcon, GPT-NeoX, ...) is rejected at load. **Not validated end to end against a real model in this repo**. Quantization and tokenizer limits: see `docs/INFERENCE_QUANT.md` (IQ1/IQ2/IQ3 and TQ1_0 return an error) | unit tests in `src/inference/` (BPE ranks, `pre_tokenizer_comes_from_gguf_metadata`, `pretokenizer::tests`, `load_rejects_falcon_and_gptneox_instead_of_running_as_llama`, `load_rejects_architectures_outside_the_allowlist`, RoPE pairing, quant layouts, shape validation); no end-to-end run on a real model |
| Local provider (`ai` runtime `local`) | Ollama only | `generate` calls a local Ollama; embeddings, classify, extract and ONNX inference return a "not implemented" error | `unimplemented_features_error_instead_of_returning_fake_results` |
| LLM providers (OpenAI, Anthropic, Groq, Ollama) | partial | request building, headers, JSON mode, reply parsing (tool-call replies, multi-block replies, usage), multi-turn `Conversation`, streaming, timeouts and malformed/truncated replies tested against a local fake server (`tests/fake_llm`); the opt-in live suite (`docs/LLM_TESTING.md`) is written but **NOT TESTED** against any real provider (waiting for an Ollama install or a key) | tests/llm_live.rs, tests/ai_integration_tests.rs (offline fake-server tests); live suite never run |
| Embeddings, vector store, chunking, RAG | yes | scale measured at 33k and 332k chunks | tests/apps.rs (RAG app), tests/net_ai.rs, tests/ai_integration_tests.rs (RAG script and embedding replies against a fake provider) |
| Streaming responses | yes | | tests/streaming_profile.rs, tests/llm_live.rs (fake server only) |

## Tooling

| Feature | Status | Notes | Proof |
|---|---|---|---|
| Interpreter (bytecode VM) | yes | | tests/vm_tests.rs, tests/language_basics.rs, tests/examples_run.rs |
| x86-64 JIT | partial | falls back to the VM on other CPUs | tests/modulo.rs (`native_function_jit_matches_python`), tests/fusion_diff.rs, tests/perf_regress.rs; no dedicated JIT-versus-VM suite found |
| Formatter, linter, test runner, profiler, REPL | yes | `killer fmt`, `lint`, `test`, `profile`, `repl`; `fmt` is idempotent over `examples/` and keeps comments, `lint` has rule ids and `lint:ignore` suppression (`tests/killer_cli.rs`, `tests/formatter_corpus.rs`) | tests/killer_cli.rs, tests/formatter_corpus.rs |
| Package manager | yes | `killer new/add/install/update/remove/list/check`; `killer.toml` plus `killer.lock` with sha256 checksums, verified on install against the lockfile (`tests/pkg_driver.rs`, `tests/packages.rs`); file, path and git dependencies; a missing import is a hard error; no public registry (a self-hosted one works) | tests/pkg_driver.rs, tests/packages.rs |
| Language server | yes | `killer lsp` and `killer_lsp`: diagnostics from the real compiler, completion (keywords, builtins, symbols in the file), hover, go-to-definition for functions, classes and variables in the same file, document symbols; single-file only, no cross-file index (`tests/lsp_roundtrip.rs`) | tests/lsp_roundtrip.rs |
| Step debugger | yes | `killer debug`: step, next, finish, breakpoints, call stack; locals by source name (parameters, closure captures, locals); breakpoints and stepping in closures and builtin callbacks (`map`, `filter`, `reduce`, `sort`) | tests/dap_session.rs (DAP adapter, incl. callbacks and recursion); `killer debug` CLI: tests/new_features.rs (`debugger_*`) |
| Editor support | yes | VS Code extension in `editors/vscode`: grammar, snippets, language configuration and a dependency-free LSP client (plain JS, starts `killer lsp`); `package_vsix.py` builds a deterministic `.vsix` without Node/vsce. Verified on VS Code 1.149 (Windows) in an isolated profile: installs and lists, and `test/smoke/run_smoke.py` sees the `killer` language id, server diagnostics, hover, definition, completion and edit-driven re-diagnosis. The smoke run is manual (opens a VS Code window), not in CI; not published to the Marketplace | tests/vscode_extension.rs (files, .vsix layout, no npm requires); editors/vscode/test/smoke (manual, inside VS Code) |
| Installers and release workflow | partial | `install.sh` verified locally against a served archive (checksum pass and fail); the workflow has a manual dry-run mode; a real tag run and `install.ps1` are still untested; see [RELEASING.md](RELEASING.md) | tests/installer_integrity.rs (install.sh against a file:// release) |
| CI on Linux, macOS, Windows | yes | | workflows outside this crate; last verified 2026-10-18 at b3de537 (PLATFORMS.md); not re-run for this pass |

## Not built

1. WebAssembly for dicts, sets, lambdas and lists of strings.
2. Native GUI widgets beyond the vertical stack; SQL RIGHT/FULL joins, UNION and window functions.
3. Live LLM provider tests (need an API key) and a run of the release workflow (needs a tag).
4. An HTTP client stack inside Killer: the HTTP client always needs `curl` (TLS sockets and the TLS server are in-process through rustls in the default build; a `--no-default-features` build needs the system `openssl`).
5. Database drivers for MongoDB, MySQL and others (PostgreSQL has a minimal plaintext client, see above), TLS to PostgreSQL; Kafka, Spark; a message queue (archived 7-21 line stubs, see STATUS.md).
6. Observability: OpenTelemetry and distributed tracing exporters (Prometheus metrics are built).
7. Authentication standards: JWT with RS256, PS256, ES384, ES512, EdDSA (HS256/HS384/HS512 are built; ES256 with `--features jwt-pubkey`), JWE, JWKS fetching, OAuth2, OIDC, RBAC/ABAC (archived stubs only).
8. AES, SHA-3, Argon2, public-key crypto, code or release signing.
9. A published (or CI-built) container image, a signed release, a Marketplace-published VS Code extension (a `.vsix` is built locally), a tested `install.ps1`.
10. Dependent types, effect system, trait system (archived, never compiled).
11. Cluster/distributed execution (`cluster_coordinator` and its test were archived to `archive/uncompiled/`, see STATUS.md; the `cluster-demo-tests` feature gates nothing).
