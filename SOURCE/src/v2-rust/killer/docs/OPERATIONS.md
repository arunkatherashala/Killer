# Operating Killer in production (today)

Killer is beta ([STATUS.md](STATUS.md), [STABILITY.md](STABILITY.md)). This page says how to run it and, just as
important, what is **not** there. Threats and residual risks: `SOURCE/docs/project/THREAT_MODEL.md`.

## Deployment shape

* One native executable (`killer`, plus optional `killer_pkg`, `killer_lsp`, `killer_dap`, `killer-mcp`). Install with
  `install.sh` (checksum-verified; use `--sha256` or `--require-pinned`, see SECURITY.md) or build with
  `cargo build --release --bin killer`. TLS is in-process by default (cargo feature `tls-rustls`: rustls with the
  `ring` crypto provider, which needs the platform C compiler that Rust's own linker setup already provides: MSVC
  build tools on Windows, `cc` on Linux and macOS; no cmake or nasm). `cargo build --release --bin killer
  --no-default-features` builds the old backend that runs `openssl` helper processes instead.
* Run-time dependencies outside the binary: `git` for git dependencies; `curl` only for a
  `socks*://` or `https://` proxy setting, and with
  `KILLER_HTTP_CURL=1`; only in a `--no-default-features` build: `curl` for every HTTP client and LLM call,
  `openssl` for TLS sockets and the TLS server front and PowerShell on Windows for the TLS server. Install and pin
  these on the host; point `KILLER_CURL` / `KILLER_OPENSSL` at absolute paths. TLS sockets in the default
  (`tls-rustls`) build trust the Mozilla roots compiled into it (webpki-roots), not the OS store: add a private or
  corporate CA with `{"ca_file": path}`. The in-process HTTP client (below) also trusts the OS store and
  `CURL_CA_BUNDLE`.
* HTTP client (`http_*`, `http_request`, `llm_complete`, `llm_embed`, `llm_embed_batch`, `llm_stream`; #79): in the
  default build it is in-process (HTTP/1.1, rustls, a keep-alive pool of up to 4 idle connections per host, closed
  after 30 s idle), so a loop of AI calls reuses one connection and starts no process. Trusted roots: webpki-roots,
  the OS store (Windows ROOT store as schannel curl uses it; the system CA bundle on Unix) and the PEM file in
  `CURL_CA_BUNDLE` or `SSL_CERT_FILE` (for a proxy that replaces certificates). `HTTPS_PROXY` / `HTTP_PROXY` /
  `ALL_PROXY` (and the lower-case forms) with `http://[user:pw@]host[:port]` are used through CONNECT (https) or
  absolute-form requests (http); `NO_PROXY` takes names, `.suffix`, IPs and CIDR ranges; loopback targets never use a
  proxy. Timeouts are deadlines for the whole request (as `curl --max-time`), redirects are not followed (as before),
  responses are uncompressed (`Accept-Encoding: identity`, sent on the curl path too; nothing decodes gzip or br).
  `KILLER_HTTP_CURL=1` goes back to curl. Not supported in native mode: SOCKS proxies (`socks4://`, `socks5://`,
  `socks5h://`) and `https://` proxy URLs (such a setting sends the request through curl automatically) and HTTP/2
  (the native client speaks HTTP/1.1 only; with `KILLER_HTTP_CURL=1` curl negotiates whatever it supports). A stream
  (`llm_stream`) also has an idle limit (`idle_timeout`, default 60 s): a server that sends nothing for that long
  fails the stream with `Operation too slow. Less than 1 bytes/sec transferred the last N seconds`; the curl path
  gets the same limit as `--speed-limit 1 --speed-time N` (#95), which fires a few seconds later because curl
  averages the rate (about 7 s for a 1 s limit).
* Release profile unwinds on panic: a Rust panic in script work (a request handler, an LSP/DAP request, an MCP tool
  call, a test) becomes an `internal error` for that piece of work and the process keeps running. A panic on the HTTP
  server's own threads (accept loop, readers, rejecter, the metrics and health endpoints) is logged (`serve: internal
  error, connection dropped`) and costs only that connection; a panic in a GUI window procedure gets the default
  message handling (it never unwinds across the Win32 callback). A panic outside
  those boundaries, a stack overflow or an allocation failure still ends the process, so run servers under a
  supervisor (systemd, a Windows service wrapper, `restart: always`) because Killer does not restart itself.
* Platforms actually run in CI: x86-64 Windows, x86-64 Linux, Apple Silicon macOS ([PLATFORMS.md](PLATFORMS.md)). The
  JIT is x86-64 only; elsewhere the interpreter is used.
* Running a server: `serve(port, handler, {host: "0.0.0.0"})` (default host `127.0.0.1`). Handlers run on a pool of
  `workers` threads (default min(CPUs, 8)) behind a bounded `queue` (default 1024, `503` when full); each worker
  has its own copy of the globals. Put a reverse proxy in front for TLS termination, auth and rate limiting. TLS is available
  through `serve(..., {tls: {cert, key}})`, in-process in the default build; a `--no-default-features` build costs one
  `openssl s_server` child (a PowerShell process on Windows) per connection, which starts slowly under load.
* Containers and Kubernetes: [DEPLOYMENT.md](DEPLOYMENT.md) (Dockerfile, probes on `/healthz` and `/readyz`, resource
  limits, the variables that matter).

## Environment variables

Read in the source (`grep 'env::var("KILLER_'`) or by the installers. Booleans: "on" means `1`, `true` or `yes` unless noted.

### Security-relevant

| Variable | Default | Meaning | Security impact |
|---|---|---|---|
| `KILLER_ALLOW_PRIVATE_NET` | off | allow `http_*` to loopback and private ranges | disables the main SSRF protection for the whole process; leave off unless the script must reach local services (per-call `allow_private` is narrower) |
| `KILLER_ALLOW_METADATA_NET` | off | allow link-local and cloud-metadata addresses | exposes cloud credentials to any script or injected URL; almost never set |
| `KILLER_TOOL_ALLOW` | unset (deny) | comma list of LLM tools enabled, or `*` | `*` lets a model call file/network tools |
| `KILLER_OPENSSL`, `KILLER_CURL`, `KILLER_POWERSHELL` | PATH search, absolute only | absolute path of helper program | whoever sets these chooses the program run for TLS/HTTP |
| `KILLER_HTTP_CURL` | off | send `http_*` / `http_request` / LLM / embedding / streaming requests through `curl` (config on stdin) instead of the in-process client (#79) | same checks either way (SSRF guard, scheme policy, TLS verification); the curl path costs a process start (about 220 ms on Windows) per request and uses curl's own trust store |
| `CURL_CA_BUNDLE`, `SSL_CERT_FILE` | unset | extra PEM CA file trusted by the in-process HTTP client (curl reads them too) | adds trust anchors for every HTTPS request of the process; point it only at your proxy's CA |
| `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY` | unset | proxy for the HTTP client (lower-case forms too, read first) | the proxy sees the target host names (and full plain-http requests); HTTPS stays end-to-end verified through CONNECT |
| `KILLER_ALLOW_INSECURE_REGISTRY` | off | accept a non-loopback `http://` registry | checksums and publish tokens travel unauthenticated |
| `KILLER_REQUIRE_PINS` | off | `killer install` refuses registry releases without a `[checksums]` pin | stricter, safer |
| `KILLER_REGISTRY`, `KILLER_REGISTRY_TOKEN` | unset | registry URL and publish token | token is a secret; appears in the environment |
| `KILLER_MCP_TOKEN` | unset (no auth) | shared secret required in each `killer-mcp` request | see THREAT_MODEL: pipe-level secret only |
| `KILLER_KHLM_LLM_API_KEY` | unset | API key for the KhLM router's LLM tier | secret in the environment |
| `KILLER_TLS_DEBUG` | off (any value turns on) | trace the TLS server helper | may log connection details to stderr |

### Polyglot blocks (`@lang { }`)

Read once from the environment at first use; a script's `env_set` cannot change them. Details: LANGUAGE.md
"Polyglot blocks", threat model "Polyglot blocks".

| Variable | Default | Meaning |
|---|---|---|
| `KILLER_POLYGLOT_ALLOW` | unset | comma list of languages allowed (`python,bash`; aliases count: `js` = `node`), `all` / `*`, or `none`. When set, nothing else is allowed and the one-time warning is not printed |
| `KILLER_PROFILE` | unset | `strict`, `prod` or `production`: polyglot blocks are denied unless `KILLER_POLYGLOT_ALLOW` lists the language and `KILLER_POLYGLOT_SANDBOX` is not `none` |
| `KILLER_POLYGLOT_SANDBOX` | `none` | where blocks run: `none` (on the host, no isolation), `docker`, `podman` or `bwrap` (Linux). Any other value denies every block (`POLYGLOT_E_POLICY_DENIED`). A missing sandbox program is `POLYGLOT_E_RUNTIME_MISSING` naming `KILLER_POLYGLOT_DOCKER` / `KILLER_POLYGLOT_PODMAN` / `KILLER_POLYGLOT_BWRAP` (absolute path overrides; otherwise absolute PATH entries only). Timeouts, the output cap and the audit log apply to the sandbox process. See below |
| `KILLER_POLYGLOT_WORKER` | off | `1`: `@python` blocks run in one persistent python process per Killer process (about 12 ms instead of about 170 ms per trivial block on the Windows development machine). Each block gets a fresh namespace; imported modules stay loaded. Only with `KILLER_POLYGLOT_SANDBOX=none`; `polyglot_stream` and other languages still start a process per block. A timeout, the output cap or the CPU limit kills the worker and the next block starts a new one. See LANGUAGE.md "Polyglot blocks" |
| `KILLER_POLYGLOT_IMAGE_<LANG>` | see below | image a `docker` / `podman` sandbox runs the language in (`KILLER_POLYGLOT_IMAGE_PYTHON=python:3.12-slim`) |
| `KILLER_POLYGLOT_TIMEOUT` | 60 (s) | wall-clock limit of a block's run step; compile steps (javac, rustc, gcc) get twice this. Fractions allowed; `0` = no limit. On expiry the process tree is killed and the error is `POLYGLOT_E_TIMEOUT` |
| `KILLER_POLYGLOT_MAX_OUTPUT` | 8388608 (bytes) | cap on stdout + stderr of one step; above it the process tree is killed (`POLYGLOT_E_OUTPUT_LIMIT`) |
| `KILLER_POLYGLOT_MAX_MEMORY_MB` | 1024 | memory limit of each step, `0` = no limit. Windows: committed memory per process and for the whole process tree (Job Object); Linux: `RLIMIT_DATA` per process (private writable memory, so the address-space reservations of node, Java and Go do not count); other Unix: `RLIMIT_AS`; macOS: no memory limit (its kernel neither enforces nor accepts `RLIMIT_AS`). An allocation over the limit fails inside the block; the error is `POLYGLOT_E_LIMIT ... memory limit` (Windows: reported by the job; Unix: recognised from the runtime's out-of-memory message on stderr) |
| `KILLER_POLYGLOT_MAX_CPU_S` | the run timeout | CPU time limit of a run step in seconds (compile steps twice this), `0` = no limit. Windows: user-mode CPU of the whole process tree together (Job Object); Unix: `RLIMIT_CPU` per process (`SIGXCPU`, then `SIGKILL` one second later). The error is `POLYGLOT_E_LIMIT ... CPU time limit` |
| `KILLER_POLYGLOT_ENV_PASS` | unset | comma list of extra environment variables passed to blocks. Otherwise a block only gets `PATH`, `SYSTEMROOT`, `SystemDrive`, `TEMP`, `TMP`, `TMPDIR`, `HOME`, `USERPROFILE`, `LANG`, `LC_ALL`, `TZ`, `RUSTUP_HOME`, `CARGO_HOME`, `RUSTUP_TOOLCHAIN`, the OS basics (Windows: `WINDIR`, `COMSPEC`, `PATHEXT`, `ProgramFiles*`, `ProgramData`, `APPDATA`, `LOCALAPPDATA`, `NUMBER_OF_PROCESSORS`, `PROCESSOR_ARCHITECTURE`, `OS`, `USERNAME`; Unix: `USER`, `LOGNAME`), plus `PYTHONIOENCODING=utf-8`, `PYTHONUTF8=1`, `KILLER_CWD` and `KILLER_ARGS` / `KILLER_ARGS_FILE` |
| `KILLER_POLYGLOT_AI` | off | send a failing block's code and stderr to the AI assist layer (also needs the LLM and network capabilities); the suggestion goes to `nova_assist_log()` |
| `KILLER_POLYGLOT_<LANG>` | PATH search, absolute only | absolute path of the runtime for one language (`KILLER_POLYGLOT_PYTHON`, `KILLER_POLYGLOT_JAVA`, `KILLER_POLYGLOT_JAVAC`, `KILLER_POLYGLOT_CPP`, ...); a relative path is an error. Short forms `KILLER_PYTHON`, `KILLER_NODE`, `KILLER_BASH`, `KILLER_SH`, `KILLER_RUBY`, `KILLER_PERL`, `KILLER_PHP`, `KILLER_LUA` |
| `KILLER_AUDIT_LOG` | unset | append one JSON line per block run (ts in ms, pid, lang, exe, version, code_sha256, code_len, duration_ms, exit_code, outcome) to this file (0600 on Unix). No rotation: use logrotate |
| `KILLER_AUDIT_CODE` | off | include the block source in audit lines and the assist log (otherwise only its SHA-256) |

`killer polyglot list [--json]` shows every language with its status (`ok`, `missing`, `denied`), absolute path,
version and override variable; `killer doctor [--require python,bash]` also prints the effective policy and limits
and exits 1 when a required language is missing or denied.

Windows Store app aliases: PATH lookup tries every copy of every runtime name and uses one under a `WindowsApps`
directory (`%LOCALAPPDATA%\Microsoft\WindowsApps\python3.exe`) only when no regular interpreter runs. Such an
alias starts its children outside the block's Job Object, so a timeout cannot kill them: both commands then print
`warning: python is a Windows Store app alias (...)` (`"app_alias":true` in `--json`), and `POLYGLOT_E_TIMEOUT` /
`POLYGLOT_E_OUTPUT_LIMIT` say the block's process was killed but child processes may still be running. Fix: install
a regular `python.exe` (python.org installer) or set `KILLER_POLYGLOT_PYTHON` to one. The same applies to the memory
and CPU limits: the alias's real interpreter runs outside the Job Object, so they do not hold it.

### Polyglot sandbox backends (`KILLER_POLYGLOT_SANDBOX`)

| Value | Command | Needs |
|---|---|---|
| `none` | the runtime on the host | nothing; no isolation |
| `docker` | `docker run --rm --name killer_<id> --pull never --network none --read-only --tmpfs /tmp:rw,exec,nosuid,size=256m --cap-drop ALL --security-opt no-new-privileges --pids-limit 256 --cpus 1 --memory <MB>m --memory-swap <MB>m --ulimit cpu=<s>:<s+1> [--user <uid>:<gid> on Unix] -e HOME=/tmp -e <names> -v <private work dir>:/work:rw -w /work <image> <runtime> /work/<file>` | docker and the image, pulled beforehand (`docker pull python:3-slim`): `--pull never` keeps a block from fetching images |
| `podman` | the same with `podman` (no `--user`: rootless podman maps the container root to the caller) | podman and the image |
| `bwrap` | `bwrap --unshare-all --die-with-parent --new-session --ro-bind /usr /usr ... --proc /proc --dev /dev --tmpfs /tmp --bind <private work dir> /work --chdir /work --setenv HOME /tmp ... -- <host runtime> /work/<file>` | Linux, bubblewrap, unprivileged user namespaces; the host runtime (its install prefix is bound read-only when it is outside `/usr`) |

Default images: python `python:3-slim`, node `node:lts-slim`, ruby `ruby:slim`, perl `perl:slim`, php `php:cli`, bash
`bash:latest`, sh `alpine:latest`, go `golang:alpine`, java `eclipse-temurin:21`, rust `rust:slim`, c / cpp
`gcc:latest`, r `r-base:latest`, elixir `elixir:slim`, haskell `haskell:slim`, swift `swift:slim`, powershell
`mcr.microsoft.com/powershell:latest`; other languages need `KILLER_POLYGLOT_IMAGE_<LANG>`. Inside the image the
runtime is the language's first program name (`python3`, `node`, `gcc`, `javac` + `java`, `pwsh`). Compiled
languages compile and run inside the image (two containers). Block values (`KILLER_ARGS`, `KILLER_ARGS_FILE` as
`/work/killer_args.json`) and `KILLER_POLYGLOT_ENV_PASS` variables are passed with `-e NAME`, so their values are
not on the command line; `KILLER_CWD` is not passed (the host directory is not visible). The engine client keeps
`DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG`, `DOCKER_CERT_PATH`, `DOCKER_TLS_VERIFY`, `CONTAINER_HOST`,
`CONTAINERS_CONF`, `XDG_RUNTIME_DIR`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `DBUS_SESSION_BUS_ADDRESS`. On a
timeout or the output cap the client is killed and `<engine> rm -f killer_<id>` removes the container (killing the
client alone leaves it running). The temp directory must not contain `:` (a container volume cannot name it).
Memory and CPU limits: containers get `--memory` / `--ulimit cpu` from the limits above; under bwrap the `setrlimit`
limits are inherited. Not tested on this project's Windows development machine (docker, podman and bwrap are not
installed there): the argument vectors are unit-tested and an end-to-end test runs a stand-in engine;
`tests/polyglot.rs` runs real docker / podman / bwrap only where they are installed.

### Resource limits

| Variable | Default | Meaning |
|---|---|---|
| `KILLER_EVAL_MAX_MEMORY` | 256 (MB) | memory cap of `eval`/`exec`, 1 to 2048; other values are an error. Live check only in the CLI binaries or with the `mem-cap` feature |
| `KILLER_KORE_MAX_BYTES` | a quarter of physical memory, 1 GiB to 16 GiB (2 GiB if unknown); independent of the file size | allocation budget of one `.kore` file, from the counts it declares: its decoded rows (about 40 bytes per value: 1M rows x 3 columns is 120 MB), block and dictionary sizes must fit, checked before allocating (over budget: open fails; the header row count is checked first, before any decompression). Each block must also be plausible for its chunk's row count (fixed-width columns at most 21 bytes per value; other blocks at most 65536x expansion or 16 MiB, a ratio an explicit value lifts) and must decode to exactly that count. The repeated string text of one read call shares what is left. `KoreReadOptions::max_bytes` sets it per call |
| `KILLER_CHAN_RECV_TIMEOUT_SECS` | 30 | how long a channel receive may block, 1 to 3600 (invalid values fall back to 30) |
| `KILLER_MCP_RUN_TIMEOUT_S` | 30 | wall-clock budget of `killer_run` in `killer-mcp` |
| `KILLER_KHLM_SYNTH_CONTEXT_CHARS` | 12000 | characters of external context fed to RLM synthesis, clamped 512 to 120000 |
| `KILLER_BENCH_MAX_LEVEL` | (benchmark binary) | level cap of `killer_10_level_benchmark` |

### Logging

| Variable | Default | Meaning |
|---|---|---|
| `KILLER_LOG` | `info` | minimum level of the `log_*` builtins (output goes to stderr) |
| `KILLER_LOG_FORMAT` | text | `json` for one JSON object per line |
| `KILLER_LOG_LEVEL` | `INFO` | level for the Rust `logging` module (`from_env`); the language builtins use `KILLER_LOG` |

### AI, GUI and misc

| Variable | Meaning |
|---|---|
| `KILLER_KHLM_LLM_PROVIDER` (`ollama`, `groq`, `openai`, `anthropic`), `KILLER_KHLM_LLM_MODEL`, `KILLER_KHLM_LLM_MAX_TOKENS` (512), `KILLER_KHLM_LLM_TEMPERATURE` (0.7) | KhLM router LLM tier |
| `KILLER_KHLM_RLM`, `KILLER_KHLM_GGUF` | path or name of the local GGUF model |
| `KILLER_KV_Q8` | quantize the inference KV cache |
| `KILLER_AI_CACHE` (unset) | AI disk cache: `0`/`off` disables it, `all` also caches every completion (default: embeddings only, completions with `cache: true`) |
| `KILLER_CACHE_DIR` (`~/.killer/cache/ai/`) | AI disk cache directory; it holds cached replies and embedding vectors in plain form, never API keys |
| `KILLER_CACHE_MAX_MB` (500) | AI cache size budget; the oldest entries (by mtime) go first |
| `KILLER_CACHE_MAX_AGE_DAYS` (7) | AI cache entries older than this are pruned or ignored |
| `KILLER_GUI_HEADLESS` | non-empty and not `0` forces the headless GUI model (default: headless on every platform but Windows) |
| `KILLER_GUI_HIDDEN` | set to keep native windows hidden (tests) |
| `KILLER_NATIVE` | path of the `killer-native` binary used by `killer-mcp` |

**AI cache in production.** Remote embeddings (`llm_embed`, `llm_embed_batch`) are cached on disk by default and
completions only with `cache: true` or `KILLER_AI_CACHE=all`; streaming is never cached and errors are never written.
API keys are not part of the cache key and never touch the disk, but cached completion replies and embedding vectors are
stored in plain form (inputs only as SHA-256 hashes), and a reply can quote the prompt: put `KILLER_CACHE_DIR` on a
volume with the same protection as the data you send to the provider (on Unix it is created mode 0700), or set
`KILLER_AI_CACHE=0` where nothing may be persisted. Several processes may share one directory (atomic temp-file +
rename writes; a damaged entry is a miss and is deleted). `ai_cache_stats()`, `ai_cache_prune()` and
`ai_cache_clear()` inspect and manage it from Killer; deleting the directory is also safe. See `docs/LANGUAGE.md`,
"One-shot completions and the AI cache".

### Memoization of pure functions (speed plan B1)

`KILLER_MEMO=0` (also `off` / `false`) turns the result cache of pure functions off for the whole process (an
escape hatch and for A/B benchmarks; outputs are identical either way). `KILLER_MEMO_MAX_MB` (default 64) is the
byte budget of all caches of the process together; `KILLER_MEMO_MAX_ENTRIES` (default 100000) the entry cap of one
function's cache. `killer --explain-purity file.killer` prints which functions are pure and cached, and why not. See
[PURITY_RULES.md](PURITY_RULES.md).

### Vector search kernels (#80)

`KILLER_NO_SIMD_SEARCH=1` (any value but empty or `0`) makes the f32 vector store (`vec_search`, `vec_add` norms,
the `VectorStore` / `cosine_similarity` / `l2_distance` of the inference module) use the plain scalar loops, read once
per process. Without it they use AVX2 + FMA on x86-64 CPUs that have both (detected at run time) and NEON on aarch64;
other CPUs always use the scalar loops. With the switch the scores are bit for bit those of the code before #80; the
SIMD scores differ from them by at most `2 * (dim + 2) * f32::EPSILON` (see
[ARCHITECTURE.md](ARCHITECTURE.md#vector-search-kernels-80)). The f64 builtins `dot`, `norm`, `cosine` and `top_k`
(speed plan A2) do not read this switch.

### Compiler switches (debugging only, any value sets them)

`KILLER_NO_FUSION`, `KILLER_NO_PARAM_SLOTS`, `KILLER_NO_RO_CAPTURES`, `KILLER_NO_CAP_SLOTS`, `KILLER_NO_IC`, `KILLER_NO_LOOP_SLOTS`, `KILLER_NO_A3`, `KILLER_NO_JIT_HOT`, `KILLER_NO_FIELD_FLAGS`, `KILLER_NO_GC_PACE`, `KILLER_NO_FAST_EXIT`, `KILLER_NO_FIELD_SIZING`, `KILLER_NO_LEAF_CALLS`, `KILLER_NO_JIT`, `KILLER_NO_FUSED_FIELDS`, `KILLER_NO_FUSED_RET`, `KILLER_NO_DICT_BUILD`, `KILLER_NO_GC_SHALLOW`, `KILLER_NO_SLOT_CALLS`. They turn optimizations off to bisect a miscompile; not for production. `KILLER_NO_LOOP_SLOTS` keeps every top-level `for` variable a named variable (speed plan A3 puts the ones no function can see into frame slots; see [ARCHITECTURE.md](ARCHITECTURE.md#loop-variables-in-frame-slots-speed-plan-a3)). `KILLER_NO_A3` leaves out the speed plan A3 `slot op constant` instruction shortcut (see [ARCHITECTURE.md](ARCHITECTURE.md#slot-constant-shortcuts-and-cheaper-numbers-and-text-speed-plan-a3)). `KILLER_NO_IC` turns off the object / method / dict / closure fast paths of speed plan A1 (the `this` slot rewrite, calls without a call scope, the method-name early-out, in-place index writes, closures through the function JIT, the `str(n)` and `delete` shortcuts; see [ARCHITECTURE.md](ARCHITECTURE.md#inline-caches-and-fast-paths-speed-plan-a1)). The #91 switches (see [ARCHITECTURE.md](ARCHITECTURE.md#calls-field-reads-collection-pace-and-exit-91)): `KILLER_NO_JIT_HOT` makes the function JIT look every call up in its tables (no table of the two most recently run units); `KILLER_NO_FIELD_FLAGS` makes the field-read shortcuts ask the method-name set on every read instead of once per instruction; `KILLER_NO_GC_PACE` starts the next cycle collection after as many new containers as are live (the default waits for twice as many); `KILLER_NO_FAST_EXIT` makes `killer_super --run` and `killer run` free every value at exit instead of leaving that to the operating system (nothing observable differs: no value owns a file, socket or transaction). `KILLER_NO_SIMD_SEARCH` (#80; here `0` or empty also leaves it off) makes the f32 vector store use the scalar loops instead of AVX2 + FMA / NEON (see [Vector search kernels](#vector-search-kernels-80) above). `KILLER_NO_FIELD_SIZING` (#94, see [ARCHITECTURE.md](ARCHITECTURE.md#object-field-sizing-94)) gives every new object the default field vector (four entries on the first field) instead of one sized like the last object made by the same `new`; `KILLER_NO_IC` turns it off too. `KILLER_NO_LEAF_CALLS` (#94b, see [ARCHITECTURE.md](ARCHITECTURE.md#hidden-classes-shapes-and-leaf-calls-94b)) sends a cached call of a scope-free method with `this` in a slot through the general call binders and the general `Ret` instead of the light call; `KILLER_NO_IC` turns it off too. `KILLER_NO_JIT` turns off both native code tiers, the loop JIT and the function JIT, on every path that enters them (direct and closure calls, the memo-miss path, task entries, `parallel_map` workers, `map` / `filter` / `reduce` / `sorted` callbacks), so everything runs in the interpreter with the same output; `jit_stats()["native_calls"]` is then 0 (see [ARCHITECTURE.md](ARCHITECTURE.md#jit)). `KILLER_NO_FUSED_FIELDS` (#94c, see [ARCHITECTURE.md](ARCHITECTURE.md#fused-field-instructions-94c)) compiles `this.f = this.f <op> <rhs>` and `ConstNull; Ret` as the separate instructions instead of the fused ones; `KILLER_NO_FUSED_RET` leaves out only the `ConstNull; Ret` shortcut (`KILLER_NO_FUSION` turns all of them off too). The #97 switches (see bench/RESULTS.md "#97 nested_data and closures"): `KILLER_NO_DICT_BUILD` builds a dict literal of up to 8 pairs through a temporary pair list again instead of straight into its map; `KILLER_NO_GC_SHALLOW` makes the cycle collector put a container whose contents are all leaves into its graph again (it cannot be on a cycle, so it is normally left out); `KILLER_NO_SLOT_CALLS` copies a function held in a frame slot onto the stack for every call again instead of running a call the function JIT takes straight from the slot. `KILLER_NO_IC` turns off `KILLER_NO_DICT_BUILD`'s and `KILLER_NO_SLOT_CALLS`'s paths too.

### Installer (`install.sh`)

`KILLER_VERSION`, `KILLER_HOME` (default `~/.killer`), `KILLER_REPO`, `KILLER_BASE_URL` (mirror; prints a notice),
`KILLER_SHA256`, `KILLER_REQUIRE_PINNED`, `KILLER_CHECKSUMS_URL`, `KILLER_OS`, `KILLER_ARCH`. `install.ps1` is untested.

### Test-only

`KILLER_FUZZ_ITERS`, `KILLER_FUZZ_SEED` (`tests/robustness.rs`), `KILLER_EVAL_ESCAPE`, `KILLER_CAPS_LOADENV_X`,
`KILLER_EMBED_TEST_KEY`, `KILLER_EMBED_UNSET_VAR`, `KILLER_TEST*`, `KILLER_X`, `KILLER_PFX_PW` (internal, set on the
TLS helper child). Do not set them.

`KILLER_PG_URL` (for example `postgres://user:password@127.0.0.1:5432/postgres`) enables the otherwise skipped live
test `live_server_when_killer_pg_url_is_set` in `tests/pg_client.rs`; it creates only a TEMP table.

## PostgreSQL client (`pg_*`)

* **Plaintext only.** The client has no TLS; `sslmode=require|verify-ca|verify-full` is refused at connect. Across a
  network put a TLS proxy next to the script (stunnel, pgbouncer with `server_tls_sslmode`, an SSH tunnel) and connect
  to it on loopback; use `sslmode=disable` directly only on a trusted network. Query text and results are visible to
  anyone on the path.
* **Authentication:** configure the server for `scram-sha-256` (`password_encryption = scram-sha-256`, `pg_hba.conf`
  method `scram-sha-256`). The client checks the server's SCRAM signature. `md5` and `password` (cleartext) methods
  are refused unless the script passes `allow_md5: true` / `allow_cleartext: true`; GSSAPI, SSPI, Kerberos and
  certificate authentication are not supported. `trust` connects without a password.
* **Limits:** connect timeout 10 s, 30 s for each whole call (`timeout_ms`: the login, or one query
  with all its rows, however slowly the server sends them; 0 = none; set `statement_timeout` on the server for
  long queries), 64 MiB per server message, 256 MiB of estimated row memory per result (column names count once per
  row), 256 KiB of column names per result, SCRAM iteration count at most 1 million (the server's
  `scram_iterations` default is 4096).
  Exceeding a limit, a malformed message or the server hanging up breaks that connection (an error, never a crash).
* **Not there:** connection pooling, cancel requests, COPY, LISTEN/NOTIFY, binary formats, automatic reconnect. One
  connection per handle, used by the thread that opened it. Needs the network capability.

## Resource limits that exist

* `eval`/`exec`: 50M steps, 30 s, 8 nested levels, memory cap above (`tests/eval_safety.rs`, `tests/eval_memory*.rs`).
* Recursion depth, allocation size and nesting limits give catchable errors (`tests/robustness.rs`).
* `serve`: 64 KB headers, 16 MB body, `read_timeout` 10 s, `request_timeout` 60 s, `stream_timeout` 300 s, `workers` min(CPUs, 8) (at most 256), `queue` 1024, `drain_timeout` 30 s; TLS front 128 connections.
* `.kore` files: 16M rows per chunk, 256 MiB per decompressed block, and a per-file allocation budget (`KILLER_KORE_MAX_BYTES` above; `src/kore_v2.rs` tests `kore_budget_*`, `kore_block_sizes_*`, `kore_truncated_*`). Measured (release, 32 GB machine): 1M rows x 3 constant columns (1.4 KB file) open 2 ms, `read_all` 0.5 s, 155 MiB peak; 10M rows x 3 columns (24 KB file, 1.2 GB decoded, refused before) `read_all` 5.8 s, 1.5 GiB peak; `for_each_row` on either stays under 16 MiB.
* `killer-mcp`: 8 MiB message, 64 nesting levels. Package registry client 64 MB / 120 s.
* **No** process-wide memory, CPU or file-descriptor limit: use the operating system (cgroups, ulimit, job objects).

## Metrics

`serve(port, handler, {metrics: true})` serves Prometheus text format 0.0.4 on `/metrics` (`metrics: "/path"` for
another path). Off by default. Scrape it from the same network as the server (bind `host` accordingly; the endpoint has
no authentication, so do not expose it publicly; put it on a path your reverse proxy does not forward). What is exported:
`killer_http_requests_total{server,method,status}` (method from a fixed set of eight, never the path, so cardinality is
bounded), `killer_http_request_duration_seconds{server}` (histogram, buckets 5 ms to 10 s), `killer_http_in_flight{server}`,
`killer_http_queue_depth{server}`, `killer_http_rejected_total{server}` (queue full), `process_start_time_seconds`,
`killer_build_info{version}`, plus the script's own `metric_inc` / `metric_set` series (at most 1000 label sets per
metric and 1000 metrics). `server` is the `name` option of `serve`, else its port; each server of a process has its
own series (at most 32 labels per process, later servers share `server="other"`). `process_start_time_seconds` comes
from the OS on Windows and Linux, from the start of `main` elsewhere. Details:
[LANGUAGE.md](LANGUAGE.md#http-server-prometheus-metrics).

Alert on: `rate(killer_http_rejected_total[5m]) > 0` (queue full: add workers or replicas), a high
`killer_http_queue_depth`, `up == 0` (when the queue is full the scrape itself is refused with `503`; this is deliberate,
the scrape is not allowed to look healthy while clients are being turned away) and the 5xx share of
`killer_http_requests_total`.

## Health probes

`serve(port, handler, {health: true})` adds `/healthz` (liveness, `200` while the accept loop runs, also when the queue is
full) and `/readyz` (readiness, `503` while stopping, when the queue is full, or once `ready_queue` requests wait for a
worker; default half of `queue`). `health_check: fn` adds a script check to readiness (run on a worker, 5 s at most).
Probes bypass the handler and do not count as requests. Point the liveness probe at `/healthz` and the readiness probe
at `/readyz`; see [DEPLOYMENT.md](DEPLOYMENT.md) for Kubernetes YAML and
[LANGUAGE.md](LANGUAGE.md#http-server-health-probes) for details.

## Signals

While `serve` runs (option `handle_signals`, default `true`) the first SIGTERM or SIGINT on Unix, or Ctrl+C,
Ctrl+Break or closing the console window on Windows, does exactly what `server_stop()` does: stop accepting, answer
queued connections `503`, answer `/readyz` `503`, wait up to `drain_timeout` (default 30 s) for handlers in flight,
then `serve` returns and the script continues (exit status `0` when it ends normally). A log line at level info,
`serve: shutdown signal received, draining`, marks it. A second signal ends the process at once: status 143
(SIGTERM) / 130 (SIGINT) on Unix, `0xC000013A` on Windows. The handlers exist only while a `serve` call runs; the
previous ones (the default: end the process) are put back when it returns, and a signal that was ignored before
(`nohup`) stays ignored. Windows ends a process whose console is closed about 5 s after the event whatever the
handler does, so a drain longer than that is cut there; logoff and shutdown events keep the default handling.
`handle_signals: false` installs nothing. SIGHUP is not handled (no reload).

## Logging

`log_*` builtins write to stderr, text or JSON lines (`KILLER_LOG_FORMAT=json`). There is no log rotation, no file
sink, no syslog. Redirect stderr in your supervisor.

## What is missing (do not assume)

* **Observability**: Prometheus metrics exist (see [Metrics](#metrics)); there is no OpenTelemetry, no tracing
  exporter and no push. Old docs mention telemetry and probes in the Rust library; those are library modules, not
  wired into the CLI.
* **Container image**: none published. A `Dockerfile` is maintained in the crate directory (multi-stage, non-root,
  HEALTHCHECK on `/healthz`) and its paths are checked by `tests/dockerfile.rs`, and the `docker-image` job of the
  killer-integration workflow builds and runs it (not yet required to pass); see [DEPLOYMENT.md](DEPLOYMENT.md) for the image and Kubernetes probe YAML.
* **Signed releases**: none; verify with a pinned SHA-256.
* **Real release run**: the release workflow has never run on a real tag; `install.ps1` is untested.
* **Reload**: no in-place reload (no SIGHUP handling); restart the process. Graceful shutdown exists: see
  [Signals](#signals).
* **Clustering, HA, authn/authz for scripts written in Killer**: none.
* **Long-run evidence**: `tests/memory_soak.rs` covers memory in cycles and tasks; there is no multi-day soak result.
