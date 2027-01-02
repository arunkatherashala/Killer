# Changelog

All notable changes to `killer-native` are documented here.

## [Unreleased]

### Reliability, performance and launch readiness (2027-01-02)
- **Server idle-timeout no longer hangs on Linux.** `serve(..., {idle_timeout: t})` with no client
  connecting could hang forever on Linux (the watchdog's self-connect did not reliably unblock the
  blocking `accept()`), timing out CI at 40 minutes. When an idle timeout is set the accept loop now
  uses a polled non-blocking `accept()` and enforces stop/close/idle itself, so it cannot block on any
  OS; the no-idle hot path is unchanged (`src/http_serve.rs`).
- **Dict-literal key semantics are explicit.** A bareword key is a literal string (`{name: "Ada"}` is
  `{"name": "Ada"}`); to use a variable or expression as the key, parenthesise it (`{(x): v}`).
- **Performance: faster than CPython on the suite.** A fresh cycles-based measurement of the 24-benchmark
  non-numeric suite gives a geometric mean of 0.70x CPython CPU cycles; `bench/RESULTS.md` now leads with
  these current numbers (the old ~1.8x-slower tables are marked history).
- **KIE (Killer Infrastructure Engine) is runnable.** New `kie` CLI: `kie plan` (offline), `kie read`
  (read-only, verified against real AWS S3), and `kie create`/`delete`; credentials load from the AWS CLI
  (`src/kie/creds.rs`, `src/bin/kie.rs`). Fixed the KIE modules' fmt/clippy/panic-budget gates.
- **UI layout fix.** The flex layout engine now measures content height, so auto-height containers stop
  collapsing and overlapping; a `Tabs` widget lays out only its active panel (`src/killer_ui`).
- **Launch scaffolding.** Added CONTRIBUTING, CODE_OF_CONDUCT, SECURITY, ROADMAP, issue/PR templates and
  a landing page; CI no longer lets flaky macOS free-runner infra gate the branch.

### Trust fixes
- **64-bit integers stay exact in every data layer.** Killer already had exact big integers (`123n`, automatic
  promotion at 2^53, `json_parse`), but the new data layers still rounded an integer beyond 2^53 to a double or
  returned it as text. Parquet INT64, DuckDB BIGINT / UBIGINT / HUGEINT, SQLite INTEGER, PostgreSQL int8 and whole
  numerics, MySQL BIGINT and whole DECIMALs, Redis integer replies and Kafka offsets now come back as an exact
  `bigint` beyond 2^53 (a plain number up to it), and a big integer works as a parameter or a Parquet value
  (`bigint_ops::from_i64`, `to_i64`, `from_decimal_text`). An integer beyond 64 bits in a Parquet column is refused.
  Checked against real PostgreSQL 19 and MySQL 8.3 servers (i64 max / min, unsigned max, 30-digit numerics).
- **`nova_*(...)` call forms work.** `nova_write`, `nova_to_parquet`, `nova_head`, `nova_info` and the other 50 Nova
  builtins answered "use Killer (full) for Nova data operations" and did nothing; only the dot-notation
  (`"x.csv".to("x.kore")`) worked. They now run the real functions (`nova::dispatch`), checked against the file read
  and write capabilities. tests/nova_builtins.rs. (`nova_to_orc` writes the private KORC layout, not Apache ORC.)
- **`killer lint` no longer calls the embedded libraries undefined**: `Matrix`, `matrix_zeros`, `matrix_identity`,
  `Fraction`, `Complex`, `open`, `File`, `gui_show`, `window`, `message_box` (and `spark_*`) were reported as
  `undefined-function`.
- **PostgreSQL verified against a real server** (PostgreSQL 19 from conda-forge, SCRAM-SHA-256): `conn_*` with
  parameters, NULLs, numeric, dates, jsonb, arrays, SQLSTATE errors and a wrong password; the live tests run when
  `KILLER_PG_URL` is set.

### Spark SQL client (REST)
- **`spark_open`, `spark_sql`, `spark_close`, `spark_tables`**: a Spark SQL client written in Killer
  (`src/std/spark.killer`, included automatically when a script calls them, like `Matrix` and `open`). Spark is a
  cluster, so Killer is a client of its two REST front ends: `databricks://host` (Databricks SQL Statement Execution
  API 2.0: bearer token, `warehouse_id`, `catalog` / `schema`, named `:param` parameters, PENDING / RUNNING polling,
  chunked inline results, cancel on timeout, `status.error` messages) and `livy://host:8998` (Apache Livy `sql`
  session: create, wait for idle, poll statements, `evalue` errors, `DELETE` on close). Rows are an array of dicts in
  column order; INT / LONG / DECIMAL / DOUBLE become numbers, BOOLEAN a bool, the rest text. Every wait is bounded
  (`max_wait`, `timeout`, `start_timeout`), errors carry the server's message, SQL text is never built from
  parameters on the client. Spark Connect (gRPC) and the Thrift / JDBC server are not supported. **Tested only
  against a scripted fake server** written from the API documentation (`tests/spark_client.rs`); never run against a
  real Databricks workspace or Livy server.
### MySQL / MariaDB client
- **`mysql_connect` / `mysql_query` / `mysql_exec` / `mysql_ping` / `mysql_close`** (`src/mysql_client.rs`, no new
  crates; SHA-1 from `net_sock`, SHA-256 from the existing `sha2`): the MySQL Client/Server protocol on `std::net`.
  `mysql://user:password@host[:3306]/db` (or a dict), `mysql_native_password` and `caching_sha2_password` logins
  (auth-switch and fast path handled), `COM_QUERY` for plain statements and real server-side prepared statements
  (`COM_STMT_PREPARE` / `COM_STMT_EXECUTE`, binary protocol) when `?` parameters are given, so values are never pasted
  into the SQL. Classic EOF and `CLIENT_DEPRECATE_EOF` framing, 16 MiB packet splitting, ERR packets as
  `ERROR 1146 (42S02): ...`. Numbers come back as numbers, dates and times as text, NULL as null. `?tls=true` upgrades
  the connection with the in-process rustls (verified certificate; `tls_ca`, `tls_server_name`); a
  `caching_sha2_password` account that is not cached on the server logs in over TLS, with a pinned
  `server_public_key=<PEM file>`, or with `get_server_public_key=true` (RSA-OAEP written in Rust on `BigInt`).
  `LOAD DATA LOCAL INFILE` is never offered and a server that asks for a file is refused. Every length from the
  server is bounded, every call has a deadline. The Rust type `mysql_client::MysqlConn` (`connect`, `exec`, `script`,
  `query`, `load`, `ping`, `close`) is what `conn_open("mysql://...")` uses.
### Redis and Kafka clients (no new crates)
- **Redis** (`src/redis_native.rs`): `redis_connect(url[, opts])`, `redis_cmd(h, [args])`, `redis_pipeline(h, [[cmd], ...])`,
  `redis_close(h)`. RESP2 over `std::net`; `redis://[[user]:password@]host[:port][/db]` (AUTH, ACL form, SELECT), and
  `rediss://` through the in-process rustls client. Simple string -> string, integer -> number, bulk -> string (nil ->
  null), array -> array; an error reply is a catchable Killer error (the connection stays usable), and inside a
  pipeline or nested array it is `{"error": text}`. Server replies are capped (bulk 64 MiB, reply 128 MiB / 4M
  elements, nesting 32) and every call has a whole-call deadline. Tested against an in-test fake RESP server only
  (`tests/redis_native.rs`); a live test runs when `KILLER_REDIS_URL` is set. No RESP3, pub/sub or `MONITOR`.
- **Kafka** (`src/kafka_native.rs`): `kafka_connect(bootstrap[, opts])`, `kafka_topics`, `kafka_produce(h, topic,
  partition, messages)`, `kafka_fetch(h, topic, partition, offset, max_bytes)`, `kafka_offsets`, `kafka_close`.
  The real binary protocol (ApiVersions v0, Metadata v4, Produce v3 with record batches v2 and CRC-32C, Fetch v4,
  ListOffsets v1; all still accepted by Kafka 4.0), leader discovery through Metadata, `acks` 1 or all. Not the old
  archived mock. Compressed fetched batches are an error naming the codec; no consumer groups, transactions, SASL,
  TLS. **Not tested against a real broker**: tests use in-test fake brokers that compare request frames byte for
  byte, and a JVM reference broker (`tests/kafka_ref/RefBroker.java`) built on Apache Kafka's own protocol classes
  (kafka-clients 3.4.1) when a JDK and that jar are available.

### Parquet, DuckDB and a shared connection API
- **Real Apache Parquet** (`src/parquet.rs`, no new crates): `parquet_write`, `parquet_read`, `parquet_read_columns`,
  `parquet_schema`. `nova_to_parquet` used to write a private "KPAR" layout that no other tool could open; it now
  writes standard Parquet, and `nova_from_parquet` reads Parquet (old KPAR files still work). Reading handles
  snappy, dictionary pages, data pages v1 and v2, DECIMAL, DATE, TIMESTAMP and INT96; anything it cannot decode
  (nested columns, BROTLI pages) is refused by name rather than misread. Verified against files
  DuckDB wrote (snappy + dictionary, uncompressed, DECIMAL(38), DATE, TIMESTAMP) and DuckDB reading ours.
- **Parquet files from other writers now read**, in pure Rust: GZIP pages (`src/inflate.rs`, RFC 1951 with gzip / zlib
  wrappers), ZSTD pages (`src/zstd_decode.rs`, RFC 8878: Huffman and FSE literals / sequences, repeat offsets,
  XXH64 checksum; what Polars and current pyarrow / DuckDB write by default), LZ4 / LZ4_RAW pages
  (`src/lz4_block.rs`, incl. the Hadoop-framed and LZ4-frame variants), and the DELTA_BINARY_PACKED,
  DELTA_LENGTH_BYTE_ARRAY, DELTA_BYTE_ARRAY, BYTE_STREAM_SPLIT and RLE-boolean encodings
  (`src/parquet_encodings.rs`). Every decoder is capped at the size the page header declares (no decompression
  bombs), page headers are range-checked, and damaged input is an error, never a panic. BROTLI and zstd dictionaries
  stay refused by name. Verified against pyarrow-written fixtures for every codec and encoding, v1 and v2 pages
  (`tests/parquet_codecs.rs`, generator in `tests/fixtures/parquet/make_fixtures.py`), against Python `zstandard`
  frames at levels -5 to 22, and with mutation fuzzing.
- **DuckDB inside the binary** (`cargo build --release --features duckdb`; bundled C++ build, 15-30 minutes, about
  30 MB): `conn_open("duckdb:")`, `conn_query`, `conn_exec`, `conn_script`, `conn_load`, `conn_close`, `conn_engines`.
  Off by default, so the normal build stays free of C++. External file / network access is only given to DuckDB's SQL
  when the script's capabilities allow it, extensions are never auto-loaded, and the configuration is locked.
  `conn_open("sql:...")` reaches Killer's own `sql_*` engine through the same functions. (`db_open` is the older
  key-value store, so the new family is `conn_*`.) The optional dependency is added with `default-features = false`
  so `Cargo.lock` keeps rustls at 0.23.47.
- **SQLite and PostgreSQL through `conn_*`**: `conn_open("sqlite:...")` (optional `--features sqlite`: bundled SQLite via
  `rusqlite` with default features off, so `Cargo.lock` only gains `rusqlite`, `libsqlite3-sys`, `smallvec`, `pkg-config`
  and `vcpkg`; rustls stays at 0.23.47) and `conn_open("postgres://user:password@host/db")` (always built, on the
  `pg_*` client: `?` parameters, rows typed by column OID, `conn_load` in a transaction). SQLite files need the file
  capabilities; without them the database is in memory, `ATTACH` and `VACUUM` are refused, extension loading is not
  compiled in. `conn_engines()` now ends with `"postgres"`.

### Source ergonomics (found building the air mouse)
- **A UTF-8 byte-order mark is ignored** at the start of a script and of every imported file (`Set-Content -Encoding
  UTF8` and many Windows editors write one; it used to be a parse error).
- **One-line blocks after a `;`**: `while c { i = i + 1; if i > 3 { break } }` and
  `if a { x = 1 }; if b { continue }` now parse (the nested `if` after a `;` used to be "unsupported Killer subset
  statement"). `normalize_lines` looks at the statement a `{` belongs to, not the whole text before it.
- **Compile-time "did you mean"** for an unknown function: ``unknown function `helper_on` -- did you mean `helper_one`?``,
  from the script's functions and the builtins (about one edit per three letters; a few aliases such as `now_ms` ->
  `time_ms`). The runtime message uses the same helper (`hints::did_you_mean`).
- **Lint rule `shadowed-global`** (warning): a function that assigns (`x = 1`, `x += 1`) a name that is a top-level
  variable without `global x` makes a local and leaves the global unchanged. `let x = ...` and parameters are exempt.
  tests/source_ergonomics.rs plus unit tests in `hints.rs` and `linter.rs`.

### Overlay windows (`overlay_*`)
- **New builtins `overlay_open`, `overlay_close`, `overlay_clear`, `overlay_snapshot`, `overlay_restore`,
  `overlay_rect`, `overlay_text`, `overlay_present`, `overlay_move`, `overlay_pixel`, `overlay_size`**
  (`src/overlay_native.rs`): a transparent, always-on-top,
  click-through window with per-pixel alpha that never takes focus, for on-screen keyboards and HUDs. Win32 layered
  window (`UpdateLayeredWindow`), rounded rectangles with anti-aliased edges, GDI anti-aliased text. Headless
  (`KILLER_GUI_HEADLESS=1`) and non-Windows builds keep a drawable in-memory canvas. Found while building a
  hand-tracking air mouse and keyboard: the existing window code was a demo window a script could not draw on, and
  the FFI cannot pass window procedures or structs. tests/overlay_native.rs (headless canvas, argument errors, a real
  window moved off-screen) and 4 unit tests.

### Speed ladder follow-ups (#96)
- **`KILLER_NO_JIT=1` turns the JIT off**: the loop JIT (`jit_x86`) and the function JIT (`jit_fn`) on every path
  that enters them (direct and closure calls, the memo-miss path, `call_value_fast` for task entries, `parallel_map`
  workers and `map` / `filter` / `reduce` / `sorted` callbacks). Output is unchanged (everything runs in the
  interpreter); `jit_stats()` gains `native_calls` (calls the function JIT ran natively, 0 with the switch).
  tests/no_jit.rs runs loops, numeric functions, closures, callbacks, memo, `parallel_map`, tasks and errors with
  and without it. The speed ladder's "everything off" step S0 now includes it.
- **Shared memo results for `parallel_map` workers: measured, not shipped.** A per-call, lock-striped table of the
  workers' scalar memo results was built and tested, then reverted: on the speed ladder its cycles were unchanged
  (own / shared 0.98, paired, 15 rounds); it saved about 12% only on a memo-heavy `parallel_map` program. The
  measurements are in bench/RESULTS.md, "#96b".
- **Vector building on the JIT: `bench/ladder_vec.killer`.** The ladder program builds its f32 vectors element by
  element in top-level loops, which only the interpreter runs. The variant moves the same formulas into two pure
  numeric functions that fill a preallocated list (`v[j] = ...`), which the function JIT already compiles; no
  engine change was needed. Same printed lines. Release build, default engine, 9 alternating rounds, paired cycles
  variant / original: retrieval phase 0.72 (0.62-0.82), the query vectors alone 0.97 (0.87-1.02), whole program
  0.90 (0.86-0.95); wall time unchanged within the noise. `bench/ladder.killer` is unchanged.
- `bench/ladder_bench.py`: S0 now also sets `KILLER_NO_LEAF_CALLS` and `KILLER_NO_JIT`; new lever-alone variant
  `L_jit`; `--program` runs another program (the LEVER line must be in it); `--timeout` (default 3600 s; the
  child-kill timeout of `bench/run.py`'s `run()` is now a parameter, default 300 s as before).
- **Speed ladder, run 2** (bench/RESULTS.md, "Speed ladder experiment, run 2"; docs/SPEED_LAW.md): with the JIT
  off in S0, `bench/ladder.killer` goes from 1879 Gcyc / 920 s (S0) to 4.3 Gcyc / 1.34 s (S4): 433x in cycles, 689x
  in wall time (run 1, JIT always on: 9.55x / 17.2x). Steps in cycles: fast engine incl. JIT 53.8x (pass), memo
  6.12x (pass), `parallel_map` 1.01x (fail), SIMD 1.30x (fail); the JIT alone is 46x. S0 and the other JIT-off
  variants ran once or twice (13-22 minutes per run), S1-S4 nine alternating rounds.

### Fused field instructions (#94c)
- `this.f = this.f <op> <rhs>` (`+`, `-`, `*`; also `this.f += k`) with the receiver in a slot is one
  instruction (`SlotFieldUpdate`, src/fused_fields.rs) when the field and the right-hand side (a number constant,
  a slot, or a field of an object in a slot) are numbers: the field is updated in place. Text, lists, `null`,
  missing fields, setters, fields that are method names, operator overloads, dicts and calls without a receiver
  take the unchanged instructions after it, with the same results and errors. A method that ends without
  `return` returns from a light call (#94b) and skips the caller's `Pop` in one instruction (`NullRet`).
- Cycles (bench/RESULTS.md "#94c", old / new, median / min): obj_methods 0.795 / 0.794, 3M `c.inc()` 0.643 /
  0.670, 3M `this.n += 1` 0.633 / 0.642; no other benchmark repeatably more than 5% slower. Killer/Python on
  obj_methods is 1.06 in cycles (1.35 after #94b).
- Measured and not kept: the same fusion for `return this.f` (method_read 0.993 / 0.981).
- `KILLER_NO_FUSED_FIELDS=1` (or `KILLER_NO_FUSION=1`) compiles the old instructions; `KILLER_NO_FUSED_RET=1`
  leaves out only `NullRet`. tests/fused_fields.rs runs every program with and without them, with
  `KILLER_NO_IC=1` and with `KILLER_NO_LEAF_CALLS=1`.

### Speed: nested_data and closures (#97)
- A dict literal of up to 8 pairs is built straight into its map instead of through a temporary pair list (one
  allocation and copy less per literal). `KILLER_NO_DICT_BUILD=1` turns it off.
- The cycle collector leaves out containers whose contents are all leaves (a record dict holding a list of
  numbers cannot be on a reference cycle), so record-like data adds almost nothing to its graph; cycles are still
  found and freed. `KILLER_NO_GC_SHALLOW=1` turns it off.
- `f(x)` where `f` is a function in a local slot and the arguments are numbers goes straight into the function JIT
  without first copying the function value onto the stack. `KILLER_NO_SLOT_CALLS=1` turns it off.
- Measured in CPU cycles against e01cdc4 (bench/RESULTS.md "#97"): closures 0.74x, nested_data 0.93x, nothing
  else repeatably slower. Killer/Python: closures 1.28 -> 0.96, nested_data 1.36 -> 1.10.
- tests/fast97.rs runs records, dict literals, `in`, aliases, index errors, closures, recursion, throws and the
  collector with each switch, all of them and `KILLER_NO_IC=1`, and requires the same output.

### Example: time dilation simulator
- `examples/time_dilation.killer` prints how much a clock gains or loses per day from speed (special relativity) and
  gravity (general relativity): an airliner, the ISS, a GPS satellite (+38.5 us/day net, the textbook figure), a
  traveller near light speed, Mars, and a clock hovering near a 10-solar-mass black hole; `killer
  examples/time_dilation.killer <speed m/s> <altitude km>` adds your own clock. tests/time_dilation.rs checks it
  against the GPS figures and against a second Killer calculation with the first-order formulas.

### Native HTTP client follow-ups (#95, after v1.0.0)
- **`http_download` is in-process** (`http_req::download`, `http_native::download_once`); `KILLER_HTTP_CURL=1` still
  uses curl. It used to hand the URL to curl with `output = path`: no redirect was followed (the 3xx body was saved),
  any size was accepted and curl wrote straight into the destination. Now, on both paths: the body goes to a
  temporary file next to the destination and is renamed over it only when complete (a failed, refused or oversized
  download leaves the destination as it was); up to 5 redirects are followed, each hop checked by the SSRF guard and
  the scheme policy before anything connects to it (cross-host hops included); a body over 1 GiB fails with `response
  larger than 1073741824 bytes` (a declared Content-Length is refused before the body is read; curl gets
  `max-filesize`). Unchanged: the `Downloaded to: path` / `HTTP Error: ...` results, the destination check, the
  timeout (default 120 s), and that an error status still saves its body.
- Tests (tests/http_native.rs): a 5 MB body and a chunked one, no `.part` file left, no curl started; the size limit
  with the old file kept; redirects followed, a redirect to 169.254.169.254 and a direct 10.x URL refused without a
  connection, a redirect loop; the timeout; the builtin with curl unavailable, and the same output and files with
  `KILLER_HTTP_CURL=1`.
- **The web lookups of src/llm.rs are in-process** (`llm::web_fetch`, used by `native_think`, `ghost_108`, the
  person / company searches: DuckDuckGo, Wikipedia, Bing, Yahoo, Google News, GitHub, Zaubacorp, ...). They ran
  `curl` with the URL and the form body on its command line, no SSRF guard, no size limit and no redirect followed,
  and turned any curl failure into an empty page. Now they go through `http_req::fetch_body`: the scheme policy (https;
  plain http only to loopback), the SSRF guard on every hop, up to 5 redirects (curl -L's method rules; credential
  headers dropped on a hop to another host), at most 8 MiB, the same per-call timeouts (8-12 s); `KILLER_HTTP_CURL=1`
  sends them through curl with the config on stdin. The body is still returned whatever the status; a connection
  failure is now an error (`if let Ok` callers skip it, as they skipped the empty page).
- Tests (tests/http_native.rs): lookups against local servers (headers sent, redirects, an error status's body, the
  size limit, a redirect to 169.254.169.254, a 10.x URL and plain http to a public host refused, the timeout, form
  POST with 303 and 307, the credential dropped across hosts, no curl started); `native_think` through an
  `HTTPS_PROXY` to a TLS mock of api.duckduckgo.com with a test CA: works with curl unavailable, same output with
  `KILLER_HTTP_CURL=1`.
- **Image generation and vision are in-process** (`http_req::post_api`): DALL-E 3, Stability and Runway in
  src/image_gen.rs, the OpenAI / Anthropic / Gemini vision calls of `image_describe` / `khlm_vision` in src/vision.rs.
  They started curl themselves (config on stdin, so keys were already off the command line). Now: the usual checks,
  no redirect followed, at most 32 MiB of response, the same 60 s timeouts, curl with `KILLER_HTTP_CURL=1`. The
  Gemini key moved from the URL (`?key=`) to the `x-goog-api-key` header, so it cannot appear in a URL in a log or
  message.
- Tests (tests/http_native.rs): `kala_generate_image` (DALL-E) and `khlm_vision` (OpenAI, Anthropic) through an
  `HTTPS_PROXY` to TLS mocks that answer only with the right key: curl unavailable, same output with
  `KILLER_HTTP_CURL=1`, no key in the output; a source check that src/llm.rs, image_gen.rs, vision.rs and
  http_client.rs never build a command line (`Command::new`, `tool_path::curl`).
- `Accept-Encoding: identity` is now sent on every client path: the curl config adds it unless the caller set an
  `Accept-Encoding` (curl sent none, which lets a server compress), and so do the two raw local-Ollama requests in
  src/llm.rs. No decompression crate was added. SOCKS proxies, `https://` proxy URLs and HTTP/2 stay unsupported in
  native mode (documented in docs/OPERATIONS.md; proxies of those kinds fall back to curl). Test: the config unit
  test in src/http_req.rs.
- Measured (debug builds, Windows, before = 2e7ecc9, two sets of 5 alternating rounds, medians; bench/http95_bench.py,
  bench/RESULTS.md section "#95"): 20 web lookups through an HTTPS proxy to a local mock 5.57-5.92 s wall, 4.56-4.94 s
  tree CPU, 21 processes before; 0.18-0.30 s, 0.11-0.14 s, 1 process after. One 5 MB `http_download` from a local
  server 0.22-0.25 s / 0.17-0.22 s / 2 processes before, 0.11-0.18 s / 0.08-0.11 s / 1 process after.

### Light method call; hidden classes measured and not built (#94b)
- A cached `obj.m(..)` of a method that has `this` in a frame slot, a scope-free body and exactly as many
  arguments as parameters now moves the arguments and `this` straight into a pooled frame and marks the return
  address; its `Ret` only pops the frame. `KILLER_NO_LEAF_CALLS=1` (or `KILLER_NO_IC=1`) turns it off;
  tests/leaf_calls.rs runs every program both ways. Cycles, old 54a501f / new, alternating rounds, med / min:
  obj_methods 0.90 / 1.00 and 0.92 / 0.96, 3M `c.inc()` 0.90 / 0.95 and 0.98 / 0.94; no other benchmark
  repeatably more than 5% slower. Killer/Python cycles: obj_methods 1.35 (Python spread 39%), still slower.
- A hidden-class layout (shapes with field transitions and per-instruction slot caches) was designed
  (docs/ARCHITECTURE.md) and bounded with a prototype first: reading and writing fields at a cached position
  with no check at all was not faster, so it was not built; a class id for the method cache gave no gain above
  the noise and was reverted. bench/RESULTS.md section "#94b".

## [1.0.0] - 2026-12-08

Everything below up to the "1.0.0 draft" heading went into v1.0.0 (the release candidates v1.0.0-rc.1 and
v1.0.0-rc.2 were cut from earlier points of this list).

### Native HTTP client follow-ups (#95)
- **Stream idle limit.** `llm_stream` / `llm_stream_cb` take `idle_timeout` (seconds without a byte, default 60;
  `0` = off). Before, a stream was bounded only by `timeout` (whole stream, default 120 s, curl's `--max-time`); a
  server that stalled after the head held the client for all of it. The native read now waits at most the smaller of
  the two, and the curl path gets the same limit as `--speed-limit 1 --speed-time N`; both fail with `Operation too
  slow. Less than 1 bytes/sec transferred the last N seconds` (curl averages the rate over a few seconds, so its
  limit fires later: about 7 s for `idle_timeout: 1`, measured; the native one after 1.0 s). A timeout inside a chunked body was reported as
  `transfer closed with a chunk remaining to read`; it now keeps its timeout message.
- **The stream-test hang in tests/streaming_profile.rs (macOS 83cc30a, Linux 8342f88).** Cause: the stream tests
  start the client with `async_spawn` and then call `serve(port, api, {max_requests: 1})`. A client that connects before `serve` listens is
  refused; on macOS and Linux that fails at once (Windows retries a refused connect for about 2 s, which hides the
  race: 200 of 200 local runs passed, a 5 s delay before `serve` reproduces it), `llm_stream` has no retries, and
  `serve` then waits forever for its one request; the client's error stays in the task nobody awaits, so the run
  prints nothing, as the Linux hang on 8342f88 showed (empty stdout and stderr at the 120 s bound). Measured on the
  test's script (200 runs, client timestamp just before it connects vs. the debug-build `KILLER_TEST_LISTEN_FILE`
  written once `serve` has bound): in 19 runs the client was ready to connect before the listener existed, by up to
  13.9 ms; the median margin the other way was 12.7 ms. Each of those is a hang on macOS / Linux. The `http_request`
  clients in the same file already pass `retries: 6` for this reason. The stream clients now wait for `/healthz` first (health probes do not count towards
  `max_requests`), and those servers stop after 30 s without a connection (`idle_timeout`).
- Tests: tests/http_native.rs (a server that sends the head and one event and stalls: the stream fails after the
  1 s idle limit, natively and with `KILLER_HTTP_CURL=1`), the argv unit test in src/llm_stream.rs.
### Clippy gate on current stable Rust (#78)
- The CI lint job runs clippy on `stable` instead of the pinned 1.96.0. The lints Rust 1.100.1 added are fixed in the
  code, with no new `allow`: `chunks_exact(N)` with a constant `N` became `as_chunks::<N>()` (inference dequant and
  dot paths, the UI framebuffer, the `.kore` CRC32, `char_len`), `AtomicUsize::fetch_update` became `try_update`, map
  loops that ignored the key use `values()` / `values_mut()`, a slice loop became `fill`, and redundant `&` in `format!`
  arguments and `field: _` before `..` in patterns are gone. The manifest drops `homepage` (same URL as
  `repository`). Behaviour is unchanged; the tree is still clippy-clean on 1.96. CONTRIBUTING.md updated.
### Faster vector search: f32 SIMD kernels, cached norms, top-k heap (#80)
- `vec_search` computed three scalar f32 sums per entry (dot product and both norms), pushed every score into a
  new vector and sorted all of it. Now each entry caches its norm (computed when it is added or loaded), a search
  is one dot product per entry with SIMD kernels, and a bounded heap keeps the best k (no allocation per entry).
  The store also keeps all vectors in one contiguous `Vec<f32>` (stride = dim) instead of one `Vec` per entry
  (1.13-1.20x fewer cycles on its own). Cycles per search, k = 10, release build, 9 alternating rounds,
  medians, c060916 -> now: 10k x 384 27.4 -> 2.5 M (11.0x), 10k x 1536 94 -> 10.8 M (8.8x), 100k x 384
  200 -> 23 M (8.6x), 100k x 1536 1276 -> 124 M (10.3x). The machine was loaded by other builds (spreads up to 68% in
  this run); `bench/vec_search_bench.py` reproduces the numbers, bench/RESULTS.md section "#80" has all runs.
- Kernels (`src/simd_ops.rs`): f32 dot product and squared L2 distance with AVX2 + FMA (run-time detection) on
  x86-64, NEON on aarch64, the old scalar loops elsewhere. The inference `VectorStore`, `cosine_similarity` and
  `l2_distance` use them too.
- **Same answers:** the SIMD scores differ from the scalar ones by at most `2 * (dim + 2) * f32::EPSILON`; entries
  whose scores are that close can swap places, every other position is the same. Ties keep the lower index
  first, as before. `KILLER_NO_SIMD_SEARCH=1` uses the scalar loops, whose scores and order are bit for bit the
  old ones (that path alone, with the cached norms and the heap, is about 3x faster than before).
- **NaN:** a NaN score (only possible from a loaded file with NaN bits or from f32 overflow of a huge number) now
  ranks after every number, lower index first; before it made the sort order undefined. NaN or infinity in a query
  is still an error.
- Tests (`vec_builtins`, `simd_ops`): SIMD vs scalar vs the old sort for dims 1-70, 384, 768 and 1536, exact
  duplicates (tie order), zero vectors, NaN entries, k larger than the store, k = 0, save / load / delete / upsert.
### Object creation (#94)
- `new C(...)` sizes the new object's field vector like the last object made by the same `new` (a two-field object
  allocates 144 bytes for its fields instead of 288): 300k kept `new Counter(i)` 0.88-0.92x cycles (medians of two
  11-round sets), obj_methods 0.96-0.98x (within the noise). `KILLER_NO_FIELD_SIZING=1` turns it off. Test:
  tests/obj_sites.rs.
- Tried and not shipped: the method inline cache as a table by instruction index instead of a hash map (3M `c.inc()`
  0.99-1.00x, obj_methods 0.95-1.00x). Killer/Python cycles after #94: obj_methods 1.35, nested_data 1.27, closures
  1.25, within the noise of the #91 sets; obj_methods is still slower. bench/RESULTS.md section "#94".
### In-process HTTP client: AI calls no longer start curl (#79)
- `http_request`, the `http_*` verbs, `llm_complete` and the providers, `llm_embed`, `llm_embed_batch`, `llm_stream`
  and image fetches send HTTP/1.1 themselves (src/http_native.rs, src/http_native_tls.rs): plain `TcpStream` for
  `http://`, rustls for `https://`, and a keep-alive pool per host (at most 4 idle connections, closed after 30 s idle),
  so a loop of AI calls reuses one connection instead of starting one `curl` process per call (about 220 ms each on
  Windows). Bodies by Content-Length, chunked or read to the end; SSE is read as it arrives; responses are asked for
  uncompressed (`Accept-Encoding: identity`; curl decoded nothing either).
- Same guarantees as the curl path: the scheme policy, header checks and SSRF guard run first, and the client connects
  only to the addresses the guard checked; TLS verification is on (bundled roots, the OS store, plus `CURL_CA_BUNDLE` /
  `SSL_CERT_FILE`), `insecure: true` still warns on stderr naming the host; no process is started, so no key can reach
  a command line; the timeout is a deadline for the whole request; retries and backoff are unchanged; `exec` follows no
  redirect; `fetch_bytes` checks every hop and stops at its byte limit.
- `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY` are honoured (CONNECT for https, absolute-form for http,
  `Proxy-Authorization` from `http://user:pw@proxy`); loopback targets never use a proxy. `socks*://` and `https://`
  proxy settings, `http_download` and `--no-default-features` builds keep curl; `KILLER_HTTP_CURL=1` forces curl.
- Measured (release, Windows, back to back with the parent commit): bench/rag_demo_bench.py cold run 5.28-7.74 s wall
  and 1.27-1.88 s tree CPU (12 processes) before, 0.72-0.80 s and 0.20-0.23 s (1 process) after, against Python's
  1.05-1.43 s; 50 `llm_embed` calls 13.95 s / 7.89 s CPU / 51 processes before, 1.33 s / 0.11 s / 1 process after.
- Tests: tests/http_native.rs (keep-alive reuse, chunked, a stale pooled connection, HTTP/1.0, HEAD, 204, timeouts, a
  dribbling server, retries, the byte limit, redirects, SSE, no curl started for a request with a key, the SSRF guard
  first, HTTPS with a test CA via `CURL_CA_BUNDLE` / `SSL_CERT_FILE`, a missing CA file, `insecure` and its warning,
  keep-alive over TLS, a proxy with CONNECT / absolute-form / `NO_PROXY` / loopback bypass, `KILLER_HTTP_CURL=1`
  parity) and unit tests in src/http_native.rs. tests/tool_resolution.rs's planted-curl test now sets
  `KILLER_HTTP_CURL=1`.

### Faster objects, closures and record building (#91)
- A command-line run (`killer_super --run`, `killer run`) no longer frees its values one by one at exit: after a
  successful run the values the VM still holds and the compiled program are left to the operating system. No value
  owns a file, socket or transaction (those live in registries keyed by number handles), so nothing observable
  changes; `KILLER_NO_FAST_EXIT=1` frees everything as before. nested_data 0.92x, obj_methods 0.94x cycles.
- The function JIT keeps its two most recently run compiled units (without named locals) and finds them without the
  two hash probes per call: closures 0.93x, 3M closure calls 0.90x. `KILLER_NO_JIT_HOT=1` turns it off.
- `FastMap` / `FastSet` hash integer keys with one multiply instead of eight byte steps (the method inline cache, the
  JIT tables and the memo cache use them); string keys hash exactly as before. 3M `c.inc()` 0.93x, closures 0.93x.
- The field-read shortcuts (`this.n`, `p.x`) decide once per instruction whether the field name is a method name
  instead of hashing it on every read; an existing field is overwritten without copying its key. 3M `c.inc()`
  0.87x, obj_methods 0.96x. `KILLER_NO_FIELD_FLAGS=1` turns it off.
- The cycle collector waits for twice as many new containers as are live before the next collection (a program that
  only builds data walked its containers 1.75 times, now once): nested_data and recursion_objects about 0.95x.
  `KILLER_NO_GC_PACE=1` restores the old pace.
- Tried and not shipped (no cycle gain on the three targets): a size-class allocator in front of the system
  allocator (4-key dict literal in a loop 0.80x, but nested_data 1.01x / obj_methods 1.04x medians: building data
  is bound by fresh-memory page faults, not by `HeapAlloc`).
- Tests: tests/exit_teardown.rs, tests/jit_hot.rs, tests/field_flags.rs, tests/gc_pace.rs (each program with the path
  on, with its switch, with `KILLER_NO_IC=1`); tests/obj_fast_paths.rs also runs with `KILLER_NO_FIELD_FLAGS=1`.
  tests/exit_teardown.rs also covers buffered `db_*` databases, open and closed sockets and `__del__` objects.
  bench/RESULTS.md section "#91": Killer/Python cycles obj_methods 1.37-1.48 (was 1.63, still slower),
  nested_data 1.15-1.20 (1.49), closures 1.14-1.20 (1.29), the last two about equal within the noise.

### Fixed
- `killer_super --version` / `--help` printed a stale `v4.0.0`; they now print the crate version (1.0.0) from
  `CARGO_PKG_VERSION`. The only test of it was behind the off-by-default `cli-e2e-tests` feature;
  `tests/killer_cli.rs` now checks it on every run.

### Final measurement (Phase 2-3): cycles replace the wall-only headline numbers
- bench/RESULTS.md "Final measurement after Phase 2-3": every benchmark pair re-measured in one run of
  `bench/run.py -n 9 --warmup 1 --alternate` on the release build of this branch, in process cycles, with the Python
  side's own spread per pair and groups by that noise band (faster 10, about equal 11, slower 3: closures,
  nested_data, obj_methods). Geometric mean Killer/Python 0.66 over 24 pairs, 0.85 without str_concat and
  memo_recursion, median 0.87. Old (64d536d) vs new binary: no benchmark more than 5% slower. The older wall-clock
  tables and geometric means (2.14 -> 1.81, 0.94, 0.79) are marked superseded; README and docs/PERFORMANCE.md quote
  the new table.
- `bench/run.py --raw FILE` writes every single measurement as JSON. `bench/memo_curve.py`: fib(30/35/40) in Killer
  with and without `KILLER_MEMO=0` against naive CPython and `functools.lru_cache` (memoization matches
  `lru_cache`; it does not beat it: both are start-up plus a few dozen cached calls).

### RAG demo: offline end to end, cold and warm (Phase 2-3)
- `examples/rag_demo.killer` gained a one-shot mode (`RAG_ASK="q1|q2"`: answer, print, exit) and a remote mode
  (`EMBED_BASE` = an OpenAI-compatible server): the chunks are embedded with one `llm_embed_batch`, each question
  with `llm_embed`, and the answer comes from `llm_complete` with `cache: true`, so everything goes through the AI
  cache and a second run sends no request. `RAG_TOP_K` is now honoured (it was documented but fixed at 2). The
  corpus grew from 4 to 8 documents (16 chunks). The default stays fully offline (`mock_embed`, stub answer).
- `bench/mock_embed_server.py` also serves a stub `/chat/completions` (answers with the first context passage) and
  a `mock-embed-text-N` embedding model (letter/digit words without stop words, N dims) so retrieval in the demo
  is meaningful; `mock-embed-64` is unchanged.
- `bench/rag_demo.py` is the Python twin (urllib, the same chunking, cosine top-k, prompt and a SHA-256 disk cache)
  and `bench/rag_demo_bench.py` runs both cold (fresh cache) and warm, alternating, against the mock server.
- `tests/rag_demo.rs`: the offline mode retrieves the right chunks; the remote mode against a Killer mock server on
  127.0.0.1 retrieves the right chunks cold and warm, misses 22 times cold and hits 22 times warm (no request).
- Measured (release, 9 rounds, 20 ms server latency, 5 questions; medians): Killer cold 2.30 s wall, 1212 Mcyc in
  the main process, 1.94 s CPU for the process tree (11 requests, each a `curl` process); warm 0.19 s, 364 Mcyc,
  0.13 s. Python cold 0.82 s, 1482 Mcyc, 0.45 s; warm 0.29 s, 691 Mcyc, 0.20 s. The warm run is where Killer is
  ahead (0.53x the cycles of Python); the cold run is slower than Python because every HTTP request starts a
  `curl` process (about 0.17 s CPU each on this machine), which the main-process cycles do not include.

### Speed plan Phase 2-3: memoization and the function JIT compose
- A call that misses the cache of a memoized function (B1) now first tries the function JIT, as an uncached call
  would. Before, every miss ran the body in the interpreter, so `@memo` on a function with a loop made its misses
  slower than no cache at all. The JIT still never compiles a call *to* a cached function into native code (that
  call must reach the cache), so tree-recursive functions are unchanged; the result of a native miss is cached as
  usual. Test: `tests/memo_correctness.rs` (`@memo` Collatz function, memo on and off, cache entries and hits).
- `map`, `filter`, `reduce` and `sorted(xs, key)` run a plain function value (no captures) through the function JIT
  first, as a direct call and `parallel_map` do; before, every callback was interpreted. Closures, objects and
  callbacks the JIT cannot compile take the old path. Test: `tests/callback_jit.rs` (results equal to direct calls,
  string results, array arguments changed in place, a callback assigning an outer name, closures).
  Speed (release, cycles, 9 alternating rounds, old = the memo commit): `map` over 8 tasks of 300k loop steps
  (bench/parallel_map.killer with `map`) 1107 -> 454 Mcyc (0.41x); `map` over 2000 elements of 3000 / 300 loop
  steps 2103 -> 715 (0.34x) / 408 -> 283 (0.69x); sorted_key 418 -> 381 (0.91x); vector_math 443 -> 406 (0.92x);
  list_ops 749 -> 728, closures 724 -> 735 (noise).
- Tried and reverted: an automatic parallel map (commit 9ef0560, reverted by the next commit). `map(list, f)` and a
  top-level `[f(x) for x in list]` handed the rest of a long list of scalars to `parallel_map` workers when purity.rs
  proved `f` pure and the first elements showed enough work; a failed worker run repeated on the calling thread, so
  errors stayed the sequential ones, and `tests/auto_par.rs` (order, first error, globals, closures, print,
  counters, list elements, tiny lists, all against `KILLER_NO_AUTO_PAR=1`) passed. It cut wall time (2000 x 30000
  loop steps through `map` 2.14 -> 0.38 s, the same comprehension 2.06 -> 0.77 s, 2000 x 3000 steps 0.29 -> 0.16 s)
  but not CPU cycles, which count every worker: 5955 -> 5814, 4745 -> 5487 and 799 -> 977 Mcyc (0.98x, 1.16x,
  1.22x; 9 alternating rounds). This round ships only measured cycle gains, so it is not in. The commit can be
  re-applied as is if wall time on idle cores becomes the goal.
- Speed (release, process cycles, median of 9 alternating rounds, old = 64d536d): an `@memo` Collatz function over
  300,000 calls with 20,000 distinct arguments 1294 -> 573 Mcyc (0.44x; `KILLER_MEMO=0`: 2001 Mcyc, Python
  `functools.lru_cache`: 776 Mcyc); bench/memo_recursion 262 -> 242 Mcyc and recursion_pure 297 -> 296 Mcyc
  (within noise: unchanged).

### Speed plan A3: loop variables in slots, cheaper numbers and text
- **Loop and comprehension variables in frame slots**: a top-level `for x in ..` and a top-level comprehension
  stored `x` by name on every iteration (a hash store, plus a hash probe per read). The compiler now keeps it in a
  frame slot (`ForNextSlot`) when nothing can tell the difference: no function, method or closure body reads the
  name by name (checked after a first compile; such names are compiled again by name), the program has no dynamic
  name access (`eval`, `exec`, `locals`, `globals`, `vars`, the debugger, `live`, `x@-1`, imports, `global`,
  `nonlocal`, `del`), the name is not read by name earlier, and block scoping stays as it was (a name new inside a
  scoped block goes out of scope with it and shadows an outer loop variable, as the named one did). The REPL keeps
  named loop variables (each line is compiled on its own). `KILLER_NO_LOOP_SLOTS=1` turns it off.
- **Numbers**: `%` on whole numbers below 2^53 uses an integer remainder (the same value; the float formula called
  `fmod`), and `%` / `*` on two numbers are tried before the operator-overloading and text checks.
- **Text**: `text + text` builds one exactly sized string (inline when short) instead of going through `format!`;
  K-string fusions build short results on the stack; dict literals size their storage once.
- **`slot op number`**: `LoadSlot; ConstNum; Add/Sub/Mul/Mod` gets a look-ahead shortcut (`LoadSlotConstOp`) that
  computes a number result in one dispatch; the function JIT and the purity scan treat it as the `LoadSlot` it
  replaced. `KILLER_NO_A3=1` leaves it out.
- Tried and reverted: running small straight-line methods without a call frame (an inline executor that
  materialized the frame at the first slow case). Dispatches per `c.inc()` went from 12 to 5, but the cycles did not
  go down (1.02-1.06x): the work inside the instructions, not the call frame, dominates.
- Tests: `tests/loop_slots.rs` runs every program with the paths on, with `KILLER_NO_LOOP_SLOTS`, `KILLER_NO_A3`,
  `KILLER_NO_IC` and both switches (iterables of every kind, functions and methods reading the loop variable by
  name, closures and nested functions in loops, block scoping, earlier named reads, break / continue / nested loops,
  exceptions, generators, `__iter__` objects, comprehensions in loops and comprehension variables read later,
  `parallel_map` / `async_spawn`, `eval`, debugger builds, small methods in every fallback case, inheritance,
  setters, polymorphic sites, number and text edge cases, JIT-compiled and memoized functions); unit tests compare
  `floor_mod` with the float formula and `KStr::concat` with `format!`.
- Speed (release, process CPU cycles including about 140 Mcyc start-up, new/old, old = 9572a12, 9 alternating rounds on
  a loaded machine; see bench/RESULTS.md "A3"): dict_ops 0.79, str_index 0.82, word_freq 0.82, list_comp 0.85,
  str_concat 0.86, split_join 0.87, 10M top-level `for` 0.89, try_catch 0.90, nested_data 0.90, sorted_key 0.91,
  list_ops 0.91, recursion_objects 0.96, closures 0.97, obj_methods 0.95 (min 1.00); fib(30), memo_recursion,
  vector_math, parallel_map, the `while` loop and start-up unchanged. Killer/Python in cycles: list_comp 1.50 -> 1.19,
  dict_ops 1.36 -> 1.17, word_freq 1.25 -> 1.08, split_join 1.26 -> 1.11, sorted_key 1.15 -> 0.94, str_index 1.15 ->
  0.99, try_catch 1.06 -> 1.00; obj_methods (1.6-1.7), nested_data (1.56), closures (1.3-1.4) and recursion_objects
  (1.26) are still slower than Python.

### Automatic memoization of pure functions (speed plan B1)
- **Purity analysis** (`src/purity.rs`) on the final bytecode: a function is pure when every reachable
  instruction is on an allowlist (slots, arithmetic, jumps, `for` loops, static calls of pure functions, builtins
  in `PURE_BUILTINS`, built-in string / list / dict methods); any named read of a variable not bound locally on
  every path, any named store, I/O, time, random, closures, method calls on objects, try, spawn/await, generators
  and every unclassified instruction make it impure. Callee purity is a greatest fixpoint (recursion passes).
- **Cache**: pure functions that call themselves at least twice (`fib`, grid paths, partitions) are cached
  automatically; `@memo` caches any pure function, `@nomemo` none (compiler annotations, never decorators).
  Keys are the scalar arguments (numbers by bit pattern, NaN never cached, `1` and `true` distinct, strings,
  nil, BigInts); only scalar results are stored; errors are never cached. Per-function cap 100,000 entries
  (two-generation LRU, `KILLER_MEMO_MAX_ENTRIES`), process budget 64 MB (`KILLER_MEMO_MAX_MB`), automatic caches
  with a hit rate under 1/8 switch themselves off, `KILLER_MEMO=0` turns it all off. Caches belong to the VM
  (one per thread; reset per program, task and `parallel_map` worker).
- Interpreter hook: static `Call` of a cached function (one `is_empty` test for programs without any) and the
  `MEMO_CALL` call-stack mark checked by `Ret`; the function JIT does not compile all-number calls to a cached
  function, so they reach the cache.
- `killer --explain-purity file.killer [--bytecode]` prints the verdict and the reason for every function;
  `memo_stats()` / `memo_stats("name")` report hits, misses and entries.
- Tests: `tests/purity_memo.rs` (24, the two B1 tests enabled), `tests/memo_correctness.rs` (every program run
  with and without the cache: rebound globals, defaults, varargs, mutual recursion, strings, -0.0 / NaN / BigInt /
  bool keys, nested caches, exceptions, returned lists, `parallel_map` / `async_spawn`, `KILLER_NO_IC`, 40 random
  programs). Benchmark `bench/memo_recursion` (see bench/RESULTS.md). Docs: PURITY_RULES.md (implemented, with
  deviations), LANGUAGE.md, OPERATIONS.md.

### Ghost VM: crash-safe checkpoints and a clock capsule that survives power loss
- **Recovery files are now crash-safe** (`src/ghost_checkpoint.rs`, `ghost_vm::checkpoint`). `save_recovery` used
  `std::fs::write`, so a power cut mid-write left a torn file, and a damaged file was resumed as garbage. New format
  `GRC2`: version, flags, sequence number, a SHA-256 binding to the capsule (code, RAM size, GHST format, VM revision,
  capabilities), the full state (pc, stack, RAM, current code, pages) and a SHA-256 over all of it. A save writes
  `<p>.tmp`, `sync_all`s it, renames `<p>` to `<p>.prev`, then renames the temp file to `<p>`, so one of the two always
  holds a complete snapshot; restore takes `<p>`, else `<p>.prev`, else starts fresh. Nothing changes in the capsule
  unless a file passed every check.
- **Bound to its capsule and, with a key, authenticated**: a recovery file of another capsule is refused; with
  `--key-file` / `GHOST_VM_SECRET` (and `--require-sig`) each snapshot carries an HMAC-SHA256 with the capsule's
  signing key and an edited or unsigned snapshot is refused, so a signed capsule cannot be bypassed through its
  recovery file. Without a key the checksum only catches accidents (documented threat model).
- **Old `GRCV` recovery files are still read** (strict length and RAM-size checks) when no key is configured; with a
  key they are refused. `save_recovery` now always writes `GRC2`; `load_recovery` reads both and no longer changes
  the capsule before validating.
- New `ghost_vm durable <file>`: never rewrites the capsule, resumes from `<file>.recover`, checkpoints after every
  touch and on `SYS_CHECKPOINT`; `--wakes N`, `--wake-ms MS`, `--checkpoint PATH`, `--fresh`; exit code 3 when it
  refuses a foreign or tampered checkpoint. `ghost_vm run` now replaces the capsule file atomically too.
- `examples/clock_capsule.ghost`: on each wake reads `SYS_TIME_NOW`, catches up missed 60 s ticks (at most 100 per
  wake, the rest counted as skipped), prints the UTC date-time and counters, checkpoints, yields. Tick state is
  exactly-once (it is committed in the same atomic snapshot as the schedule); printed output is at-least-once.
- Test-only fake clock: `KILLER_GHOST_FAKE_TIME=<unix seconds>` (CLI) / `WorldHost::fake_time` (library).
- Tests: `tests/ghost_power_loss.rs` (16: 100 random `kill`s of a running `ghost_vm durable` with a seeded RNG and a
  result identical to an uninterrupted run, torn temp / half-written target / crash between the renames / bit flips /
  every truncation, wrong capsule, HMAC tampering, legacy files, clock catch-up and cap, crashes inside a wake that
  never double-count, CLI refusal paths); unit tests in `ghost_checkpoint.rs` and `ghost_world.rs`.
  Docs: [docs/GHOST_CAPSULES.md](docs/GHOST_CAPSULES.md), including the RTC truth (software cannot keep time while the
  CPU is off) and what is not built (no `no_std` microcontroller port).

### Speed plan A1: objects, methods, dicts and closures
- **Objects**: fields are a `KStr`-keyed insertion-ordered table (`FieldMap`, linear up to 8 fields) and the class
  name is an inline `KStr`, so `new C(..)` allocates 2 blocks instead of 5-6 and a field read is a short scan
  instead of a hash probe through a heap key. Field writes (`obj.f = v`), dict writes (`d[k] = v`) and list writes
  (`a[i] = v`) go through the shared handle in place (setters, `__setitem__` and unusual keys keep the old path).
- **Methods**: an instance method whose only uses of `this` are plain reads and `this.f = v` writes keeps `this` in
  frame slot `arity` (no named binding per call, no name lookups for `this.x`); a method name no class defines is
  answered without walking the class chain (`obj == null`, setter / `__getitem__` / `toString` probes allocated a
  set and two strings each time); `new C` takes constructor start and arity from its cache.
- **Calls**: function and method bodies that touch no named variable are entered without a call scope (the
  call-stack entry is marked, `Ret` pops none); the method inline cache pops a receiver instead of shifting the
  stack.
- **Closures**: closures with read-only number/list captures and plain function values called through a variable
  run through the function JIT (captures passed as trailing arguments); the JIT's hit path no longer clones its
  name list or allocates per call (an interpreted `f()` used to be faster than a compiled one).
- **Dicts**: the index of dicts with more than 8 keys is a compact open-addressing table of 4-byte positions
  (CPython's layout) instead of a `HashMap<KStr, usize>` with a second copy of every key; `str(n)` of whole
  numbers and `delete(d, k)` skip the generic builtin path.
- **GC**: containers that hold no container are left out of the cycle collection graph, each container's edges
  are recorded once, and survivors are kept without touching every container again.
- New switch `KILLER_NO_IC=1` turns these fast paths off (documented in docs/OPERATIONS.md); the invariants and
  invalidation rules are in docs/ARCHITECTURE.md ("Inline caches and fast paths") and docs/call_frames.md.
- Tests: `tests/obj_fast_paths.rs` runs every program with and without `KILLER_NO_IC` (dunders through inheritance,
  late and many fields, methods vs function-valued fields, polymorphic call sites and `super`, errors through
  constructors and methods, recursion, objects in `parallel_map` / `async_spawn`, `this` in methods with closures /
  nested functions / generators, methods without a receiver, a seeded randomized object program, closures through
  the JIT, scoping around scope-free calls, in-place writes, `str` / `delete`); `ordered_map` gains a randomized
  test against a reference map.
- Speed (release, old = f2e020d, new/old wall and CPU time including about 0.09 s process start, 9 alternating rounds
  on a loaded machine; see bench/RESULTS.md "A1"): obj_methods 0.72 / 0.70, recursion_objects 0.61 / 0.63,
  nested_data 0.90 / 0.89, dict_ops 0.86 / 0.88, closures 0.91 / 0.91 (quieter sets: 0.61-0.66, 0.56-0.65,
  0.88-0.93, 0.71-0.80, 0.82-0.87). With start-up subtracted obj_methods is 1.5x and recursion_objects 1.7x faster,
  the dict and closure benchmarks 1.1-1.4x; the 2-3x target was not reached. fib(30), the 10M loops, vector_math
  and parallel_map are unchanged; the rest of the suite is within noise.

### AI cache: repeated embeddings and completions are not paid for twice (speed plan B2)
- New content-hash disk cache (`src/ai_cache.rs`). Embeddings (`llm_embed(opts, text)`, `llm_embed_batch`, the
  positional `llm_embed`) are cached per text by default, so a re-run RAG pipeline re-embeds only changed chunks and a
  batch sends only its misses (each distinct text once). Cached vectors are bit-identical (raw little-endian f64).
- New `llm_complete(opts, prompt)`: a non-streaming completion with the `llm_stream` options plus `retries` and
  `cache`. Completions are cached only with `cache: true` or `KILLER_AI_CACHE=all`, keyed by the exact request body
  (messages, system prompt, temperature, max_tokens, model). Streaming, `provider: "mock"` and errors are not cached.
- Key: SHA-256 over a length-prefixed encoding of format version, kind, provider, normalized endpoint URL, model and
  input. API keys are never part of the key or on disk; replies and vectors are stored in plain form.
- `KILLER_AI_CACHE` (`0` off, `all`), `KILLER_CACHE_DIR` (default `~/.killer/cache/ai/`), `KILLER_CACHE_MAX_MB` (500),
  `KILLER_CACHE_MAX_AGE_DAYS` (7); per call `cache: false`. Atomic writes, corrupt entries are misses and are removed,
  oldest-first pruning. New builtins `ai_cache_stats()` and `ai_cache_prune()`; `ai_cache_clear()` (was a no-op
  returning null) now deletes the disk cache and returns the number of entries removed.
- `bench/ai_cache_rag.killer` + `bench/mock_embed_server.py --bench` (20 ms per request): 90 chunks + 20 queries,
  cold 24.6 s, warm 0.15 s, two documents edited 0.57 s on the Windows dev box (debug build; each uncached call also pays
  about 200 ms of curl process start there). `bench/run.py` skips `.killer` files that have no Python twin.
- Tests: `tests/ai_cache.rs` (16, fake servers on 127.0.0.1, a temporary cache dir each); `tests/net_ai.rs` keeps its
  runs out of `~/.killer/cache`.

### Speed plan A2: SIMD vector builtins, `parallel_map`, JIT on task threads
- **Semantics change: `dot`, `norm`, `cosine` and `top_k` now compute in full f64 precision.** They used to round
  every element to f32 first, so `dot([0.1], [0.1])` printed `0.010000000298023226` and is now
  `0.010000000000000002`; `top_k` now tells apart scores that are equal in f32. Values that are exact in f32
  (small whole numbers, halves, quarters) give the same results as before. The vector store (`vec_add`,
  `vec_search`, `vec_save`) still stores f32. Errors are unchanged (non-arrays, non-numbers, NaN or infinity,
  different lengths).
- **Summation order:** on x86-64 CPUs with AVX2 and FMA (detected at run time) vectors of 8 or more elements use
  SIMD kernels (`src/simd_ops.rs`, 4 lanes, several partial sums, fused multiply-add), so a sum can differ from a
  left-to-right sum in the last bits. Other CPUs and other architectures (aarch64) use the plain scalar loop.
- Speed: the old code copied the argument array, converted it to a fresh `Vec<f32>` and again to `Vec<f64>` on
  every call; that conversion, not the arithmetic, was over 99 percent of the time. The numbers are now read
  straight from the array into a reused per-thread buffer. `dot` of two 256-element vectors: about 7.5 us -> 0.9 us
  per call; of two 1M-element vectors: 70 ms -> 12 ms; `top_k` on 1M scores selects the k best in linear time
  (130 ms -> 23 ms per call). The builtin section of `bench/vector_math` went from about 65 ms to 12 ms.
- **New builtin `parallel_map(f, list)`**: runs `f` over the list on all CPU cores (worker count =
  `available_parallelism`, `KILLER_THREADS` overrides), results in input order, the error of the lowest failing
  index is raised in the caller, deep copies at the thread boundary (workers see a snapshot of globals and
  captured variables; their writes to them are lost). Runs inline for lists shorter than 2, a single thread,
  nested calls, an execution budget or no thread permission. See `docs/LANGUAGE.md`
  ("parallel_map: one function over a list on all cores"). New benchmark pair `bench/parallel_map.killer` / `.py`
  (Python side: `concurrent.futures.ProcessPoolExecutor`).
- **Fixed: tasks started with `async_spawn` (and `spawn`) ran without the function JIT**, about 5x slower than a
  direct call. The function JIT only triggers on `Call` instructions, but a task's entry function is invoked from
  Rust (`call_value_nested`), and task VMs never set the JIT's calling convention (`param_slots`). Task threads
  now reset the function JIT for their program (pooled VMs could otherwise keep code compiled for another
  program) and call the entry function through the JIT first (`VirtualMachine::call_value_fast`).
  `bench/parallel_spawn`: 0.26 s -> 0.17 s.

### Quality: rustfmt and clippy are blocking CI gates (#11)
- The whole crate is formatted with `cargo fmt` in one commit that changes no code (`rustfmt.toml`: `max_width = 120`,
  the width the tree was already written to; otherwise rustfmt's defaults). The commit is listed in the new
  `.git-blame-ignore-revs` at the repository root (`git config blame.ignoreRevsFile .git-blame-ignore-revs`).
- `cargo clippy --all-targets --locked -- -D warnings` passes, also with `--features jwt-pubkey`,
  `--no-default-features`, `--features kore-engine` and for the Linux target. Before: 570 warnings and 7 deny-level
  errors with all targets, plus about 900 more hidden by a 39-lint allow list in `src/lib.rs`. That list now holds 7
  lints, each with a reason (`result_large_err`, `too_many_arguments`, `type_complexity`, `new_without_default`,
  `needless_range_loop`, `manual_clamp`, `should_implement_trait`); everything else is fixed or allowed on the one
  item, with a comment. `clippy.toml` tells `mutable_key_type` that `KStr` is a sound key.
- The fixes keep behaviour: same-type casts, clones of `Copy` values, `map_or(false, ..)`, manual `strip_prefix` /
  `div_ceil` / `checked_div`, identical `if` branches, nested `if let`, `&mut Vec` parameters that only need a slice,
  and dead code (superseded `parse_json` / `parse_csv` / `ws_*` helpers in `builtin.rs`, two unused compiler
  functions, a write-only generator field in the VM). Four `to_string` methods became `Display` impls that print
  the same text. Where clippy's form would change behaviour (a `% 0` panic, `flatten` vs `map_while` on lines, a NaN
  check written `!(x < limit)`) the code stays and the lint is allowed on that item.
- Fixed while doing this: `--features kore-engine` did not compile after the first automatic clippy pass (now
  cfg-gated properly), and the Linux build had unused imports in `killer_ui::runtime_native`.
- CI (`ci.yml`, job "Check & Lint"): `cargo fmt --check` and the three clippy runs above are blocking.
  `CONTRIBUTING.md` says so. The panic budget drops by the 3 sites removed with the dead code (TOTAL 231).

### CI: killer-integration workflow (#23, #42, #57, #65)
- New `.github/workflows/killer-integration.yml` (push to feature/assistant-ki and main, pull requests, manual), one
  ubuntu-latest job per item, each `continue-on-error: true` until it has passed a few times:
  - `llm-live` (#23): installs Ollama with the official script, pulls `qwen2.5:0.5b` and `all-minilm`, runs
    `tests/llm_live.rs` with `OLLAMA_TEST_MODEL`, `OLLAMA_EMBED_MODEL` and the new `KILLER_LIVE_REQUIRE=ollama`, which
    turns a provider's `skipped:` into a failure (comma list: `ollama`, `openai`, `anthropic`). Without Ollama a
    chat model is no longer picked from embedding-only models (`minilm`, `bge-`).
  - `quant-ggml` (#42): new `scripts/quant_reference.py` writes reference data with gguf-py (`gguf.quants`, the
    llama.cpp project's numpy dequantizers): random blocks of all 17 supported types plus blocks gguf-py quantized
    itself, then the two smallest tensors per type (first 1M elements) of SmolLM2-135M and TinyLlama GGUF files from
    Hugging Face. New opt-in test `tests/quant_ggml_reference.rs` (`KILLER_QUANT_REF_DIR`, `KILLER_QUANT_REF_EXPECT`)
    checks type id mapping, block sizes, the GGUF loader and every value (bit-identical or within 1e-6) and prints
    a PASS / FAIL line per type.
  - `docker-image` (#57): builds the Dockerfile, runs `killer --version`, a script, a TLS connection from the slim
    image (rustls roots, no CA package), `/healthz` and the HEALTHCHECK, and `http_get` over HTTPS in the image built
    with `RUNTIME_PACKAGES="ca-certificates curl"`.
  - `polyglot-sandbox` (#65): installs bubblewrap, pulls `python:3-slim`, and runs the new opt-in
    `tests/polyglot_real_sandbox.rs` (`KILLER_TEST_REAL_SANDBOX=1`, `KILLER_TEST_REAL_SANDBOX_ENGINES`) on the host,
    in bwrap and in docker: a write outside the sandbox fails and does not reach the host, the network is denied, the
    CPU limit kills a spinning block and the memory limit stops a 2 GB allocation; then the sandbox / limit tests of
    `tests/polyglot.rs`.
- Fix (llm): the raw-socket Ollama client decoded the reply as UTF-8 before removing chunked transfer framing, so a
  chunk boundary inside a multi-byte character (Go's net/http cuts chunks at buffer boundaries) lost the whole body.
  Chunked bodies are now decoded on bytes; regression test `chunked_reply_with_a_character_split_across_chunks_stays_whole`.
- Fix (polyglot, Unix): exit code 128 + `SIGXCPU`, which bwrap and shells report when the block's process got the
  CPU-limit signal, is now `POLYGLOT_E_LIMIT ... CPU time limit` instead of a plain non-zero exit. In docker / podman
  the block's process is PID 1, which ignores `SIGXCPU`; the hard limit's `SIGKILL` ends it (exit code 137, still
  reported as a non-zero exit, as is a cgroup out-of-memory kill).

### JWT: RS256/384/512, PS256/384/512, ES384 and EdDSA (#17)
- The optional `jwt-pubkey` feature adds the remaining JWS algorithms, from crates.io with the owner's approval:
  `rsa` 0.10.0 (RS*, PS*; RUSTSEC-2023-0071, the Marvin timing attack, is fixed from 0.10.0), `p384` 0.14.0
  (ES384) and `ed25519-dalek` 3.0.0 with curve25519-dalek 5.1.0 (EdDSA; RUSTSEC-2026-0620 fixed from 5.1.0). No
  crate in `Cargo.lock` has an open RustSec advisory. Default builds are unchanged (`cargo tree` with default
  features lists the same crates before and after).
- Keys: PEM (SPKI, PKCS#1 public and private, PKCS#8, SEC1) and JWK (RSA, EC P-256 / P-384, OKP Ed25519). The
  algorithm decides the key type; verification takes only public keys; a JWK `alg` / `use` must fit; RSA keys need
  2048 bits or more; encrypted PEM keys and certificates are refused with a hint. PSS salts and RSA blinding use the
  OS generator. HMAC secrets and public keys never cross; `alg: none` is still always refused.
- Errors: without the feature, every public-key algorithm says "unsupported algorithm RS256: needs the jwt-pubkey
  feature" (the old "not built: needs a crate not available offline" message is gone); ES512 says "P-521 is not
  supported".
- Code: `src/jwt/pubkey.rs` (new) holds the public-key algorithms; ES256 moved there from `src/jwt.rs`.
- Tests: unit tests reproduce RFC 7515 A.2 (RS256), RFC 8037 A.4 (Ed25519) and RFC 6979 A.2.6 (P-384) signatures;
  tests/jwt.rs `pubkey::*` checks openssl-signed tokens, round trips with every key form, algorithm and key
  confusion, strict signature lengths, key errors and a script; `public_key_algorithms_are_reported_as_not_built` is
  replaced by `public_key_algorithms_without_the_feature_name_the_feature` and `es512_is_not_built_in_any_configuration`.
- Docs: CRYPTO.md (new "JWT signatures" section with crate versions and advisories), LANGUAGE.md, FEATURES.md.

### JWT: ES256 signing is back (p256 0.14, crypto-bigint 0.7; #76)
- The optional `jwt-pubkey` feature now uses `p256` 0.14 (RustCrypto elliptic-curve 0.14 stack), whose
  crypto-bigint is 0.7.11; RUSTSEC-2026-0387 affected crypto-bigint 0.5 and is fixed from 0.7.6. crypto-bigint 0.5
  is no longer in `Cargo.lock`. Default builds are unchanged (`cargo tree` with default features lists the same
  crates before and after).
- `jwt_sign(claims, key, {"alg": "ES256"})` works again: the key is a PKCS#8 PEM (`BEGIN PRIVATE KEY`), a SEC1 PEM
  (`BEGIN EC PRIVATE KEY`) or a JWK `{kty: "EC", crv: "P-256", x, y, d}` whose `d` must match `x`, `y`.
  Signatures are deterministic (RFC 6979) and raw `r || s`. A public key, a JWK without `d` or an HMAC secret is
  refused with a clear error. Verification is unchanged (a JWK `d` is still ignored there).
- CI: `cargo audit` no longer ignores RUSTSEC-2026-0387 (the comment in ci.yml and the SECURITY.md section are
  updated).
- Tests: unit test `es256_signing_matches_rfc6979_a_2_5` (RFC 6979 A.2.5 P-256 / SHA-256 "sample" vector); in
  tests/jwt.rs `es256_sign_round_trips_with_every_private_key_form` (PKCS#8, SEC1 and JWK give the same token),
  `es256_signing_needs_a_matching_private_key`, and the ES256 script test now signs and verifies. The
  `jwt_sign_es256_is_refused_with_the_advisory` test is replaced by `es256_signing_without_the_feature_names_the_feature`.

### Performance: the interpreter loop no longer pays for `panic = "unwind"` (#61)
- The release build keeps `panic = "unwind"` (panics become Killer errors at the VM boundaries). Under unwind,
  `Vec::push` carries a cleanup funclet and LLVM left it out of line in the dispatch loop (183 calls, plus 46 to
  `pop_value`), so a top-level loop over globals ran 15% slower than the same source built with `panic = "abort"`.
- The operand stack now uses an inlined push whose growth is a cold `extern "C"` (nounwind) call, `pop_value` is
  inlined with a cold error path, `Add`/`Sub`/`Lt` on two numbers and `JumpIfFalse` on a Bool work on the stack in
  place, `Load` copies numbers without `Value::clone`, and `Store` moved history and live-variable recomputation out
  of line. No behaviour change.
- Measured (CPU, median, release, round-robin with the abort build): the 50M-iteration top-level loop went from +15.3%
  to +4.2% over abort and is 22.8% faster than before (7.29 -> 5.63 s); 10M: +15.3% -> +1.4%, -22.7%. fib(36), the
  loop inside a function and `bench/run.py` workloads: unchanged or faster. Details in `bench/RESULTS.md`, Round 10.

### CI: checkout v5, fuzz job blocking
- Every workflow uses `actions/checkout` v5.1.0 (runs on Node 24; v4 ran on the deprecated Node 20), still pinned by
  commit SHA (`fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09`).
- The `fuzz` job in `killer-native.yml` is now blocking (no `continue-on-error`): its first run fuzzed all six
  targets for 60 s each (35,797 to 1,840,900 executions per target) with no crash, hang or out-of-memory input.
- The cross-target type-check jobs in `ci.yml` use `--no-default-features`: with tls-rustls on by default, ring's
  build script needs a C compiler for each target, which the Linux runner lacks. The rustls build is still built and
  tested natively on all three OSes.
- Flaky tests: three `tests/streaming_profile.rs` server tests retry on a new port when another process took
  theirs between the probe and `serve()` ("Address already in use", macOS CI); the Windows `@ps` test gets 200 s
  (a runner once took over 60 s to start PowerShell during the full suite).

### TLS: rustls is the default backend
- The cargo feature `tls-rustls` is now on by default (`default = ["tls-rustls"]`): `tcp_connect_tls`, `wss://`,
  `tls_listen` / `tls_accept` and `serve(..., {tls})` run TLS in-process through rustls in a plain `cargo build`, and
  the release binaries and the Docker image no longer need `openssl` (or PowerShell on Windows) for TLS. The client
  trusts the Mozilla roots compiled in (webpki-roots) plus `ca_file`, not the OS certificate store: add a private or
  corporate CA with `{"ca_file": path}`. `http_request` and LLM calls still use `curl`.
- The old OS-helper backend (`openssl s_client` / `s_server`, a PowerShell `SslStream` script for the TLS server on
  Windows) is still there: `cargo build --no-default-features`.
- Helper backend start-up (#77, `--no-default-features` on Windows): the PKCS#12 bundle the PowerShell TLS helper
  loads is now made by `openssl pkcs12 -export` once per certificate and key file pair and kept in the process
  (made again when either file's length or modification time changes; at most 8 pairs). Each connection used to
  start one `openssl` process for that before PowerShell; that conversion measured about 115-130 ms per connection
  on an idle machine here (more under load), a cache hit about 1 ms. Each helper still gets its own one-off file,
  deleted by the script once loaded. New unit test `net_tls_server::pkcs12_cache`. Not changed: one PowerShell
  process per connection on Windows (about 0.5 s on an idle machine, much more under load) and one `openssl s_server`
  per connection elsewhere; removing that needs a long-lived multi-connection helper, which was not done. Use the
  default rustls build for TLS under load.
- CI: the `test` job (whole suite) now runs the default build, i.e. with rustls; the former `tls-rustls` job is now
  `no-default-features`: it builds and compiles every test without default features and runs the TLS tests
  (`tls_server`, `sockets`, `tls_verify`, `tool_resolution`, `panic_budget`) against the openssl helper backend on
  Windows, Linux and macOS. Docs (FEATURES, OPERATIONS, LANGUAGE, DEPLOYMENT, STATUS, SECURITY, THREAT_MODEL, README,
  Dockerfile comment) describe rustls as the default.

### JWT: ES256 is verify-only (RUSTSEC-2026-0387)
- `jwt_sign` with `alg: "ES256"` now fails in every build: "jwt_sign(): ES256 signing is disabled: the p256 dependency
  (crypto-bigint 0.5) has timing advisory RUSTSEC-2026-0387 that could leak the private key; ES256 verification is
  available (with the jwt-pubkey feature)". p256 0.13 pulls crypto-bigint 0.5.5, whose operations meant to be constant
  time are not (fixed in crypto-bigint 0.7.6, not available offline). The private-key code (PKCS#8 / SEC1 PEM and JWK
  `d` parsing, RFC 6979 signing) is removed, so no `SigningKey` is compiled in. `jwt_verify` with ES256 is unchanged
  (SPKI PEM or JWK public key; it handles only public data); a JWK `d` is now ignored without being parsed, so a JWK
  whose `d` does not match is no longer an error for verification.
- CI: `cargo audit --ignore RUSTSEC-2026-0387`, with the reason in the workflow and SECURITY.md (the crate is only
  reached through the optional, default-off `jwt-pubkey` feature). Remove the ignore and re-enable signing when
  p256 / crypto-bigint can be upgraded.
- Tests: the ES256 tests use pre-signed fixtures (the RFC 7515 A.3 token and tokens signed once by openssl with the
  A.3 example key, plus a high-S twin); new `jwt_sign_es256_is_refused_with_the_advisory`.

### TLS server (`openssl` helper backend, Windows)
- Fixed an occasional `curl: (35) Recv failure: Connection was reset` under load. The PowerShell TLS helper used to be
  given a port picked (and released) by Killer, and the bridge polled it for at most 15 s; PowerShell sometimes took
  longer to start while a full test suite ran, the bridge then closed the client socket with the ClientHello unread
  (an RST), and the helper was left listening for ever, holding the pipes it inherited. The helper now listens on a
  port of its own choice and reports it on stderr (`KILLER_TLS_PORT <n>`) once it listens, the bridge connects as soon
  as that line arrives (no polling, no released-port race, up to 120 s for a slow start, at once when the helper
  dies), and the helper exits when no connection arrives within 120 s.
- Same symptom, second cause (`serve` with `tls`): the 30 s handshake watchdog of each front connection counted from
  the accept, so a helper that took longer than that to start under load had the client socket shut down with the
  ClientHello unread (traced as `client->helper read error ... ConnectionAborted after 0 bytes`). The deadline now
  starts when the helper is ready (`KILLER_TLS_DEBUG` logs "helper ready N ms after the accept"); a helper that never
  gets ready is still given up after 120 s. A failed helper start is now logged with `KILLER_TLS_DEBUG` too.

### Tests: no unbounded reads from child processes
- `tests/common/proc.rs` (`Proc`): reads a child's stdout/stderr on threads; every line, byte count, wait and final
  collect has a deadline; on a timeout the child the test started is killed (only that process) and the test fails with
  everything the child printed. Output is complete once the child exited even when a grandchild (a TLS helper, a
  foreign runtime) still holds the pipe open, which used to block `read_line` / `read_to_end` / `wait_with_output`
  for ever (one `tls_server` run was seen stuck for 40+ minutes). Used by `tls_server`, `sockets`, `dap_session`,
  `lsp_roundtrip`, `mcp_hardening`, `http_*`, `panic_boundary`, `net_ai`, `streaming_profile`, `polyglot`, `apps`,
  `no_panics_*` and the shared `run_killer`; `tests/proc_bounded.rs` checks it.

### CI: fuzzing
- New non-blocking `fuzz` job in `.github/workflows/killer-native.yml` (ubuntu, nightly, `cargo install cargo-fuzz
  --locked`): writes the seed corpus with the smoke harness, builds the `fuzz/` crate and runs every target for 60 s
  (`-max_total_time=60 -timeout=10`). `continue-on-error: true` for now; crash inputs under `fuzz/artifacts/` are
  uploaded as the `fuzz-artifacts` artifact. Documented in `fuzz/README.md` ("In CI").

### Performance: calls, dictionaries, non-ASCII indexing (bench/RESULTS.md, Round 9)
- Dictionary keys are `KStr` (inline up to 22 bytes, shared otherwise): dict literals, `d[k] = v` with a new key,
  `for k in d` and `keys(d)` no longer allocate a `String` per key. dict_ops -12% CPU, a 2,000-key iteration plus
  200k dict-literal benchmark -20%.
- Long non-ASCII strings cache a checkpoint table (byte offset of every 32nd character, built on the first index past
  256, extended on in-place append): `s[i]` and slices scan at most 32 characters instead of the prefix. Indexing every
  character of a 213k-character string with one `é`: 0.41 s -> 0.06 s CPU. ASCII strings unchanged.
- Calls move their arguments into the callee frame without a `Drain`, and an empty call scope is not drained when
  recycled: closures -17% CPU.
- The cycle collector's address index uses a one-multiply hasher instead of SipHash (nested_data -10% together with
  the dict-key change).
- Behaviour unchanged (full suite, parity 166/166); fib(32) and the 5M-iteration loop unchanged.
### Performance: strings
- `Value::Str` holds a `KStr` (src/kstr.rs) instead of a `String`. Strings of up to 22 bytes are stored inline in the
  24-byte handle (no heap allocation); longer ones live in an `Arc` together with their character count, so copying a
  string value (variable load, push, list store, argument) no longer copies its bytes, `len(s)` is O(1) and `s[i]`,
  `charAt`, `s[a:b]` on ASCII strings are O(1) / O(b - a). One-character results never allocate; string literals in the
  bytecode are shared. `s = s + x` still appends in place (copy-on-write: a shared string is copied once). `Arc`, not
  `Rc`: string values cross threads (spawn, channels, the HTTP worker pool). `SetKey::Str` uses `KStr` too. Behaviour is
  unchanged (parity 166/166). Release build, median of 9 alternating runs (wall s, old -> new): str_index_long
  1.60 -> 0.21, str_index 0.37 -> 0.24, str_index_unicode 0.37 -> 0.32; split_join, word_freq, dict_ops, json_bench,
  sorted_key, nested_data, str_concat, fib(32), 5M loop within noise.
### Language
- Compound assignment for every binary operator that has one: `**=`, `<<=`, `>>=`, `&=`, `|=`, `^=` join `+=`, `-=`,
  `*=`, `/=`, `%=`, on variables, index targets and fields (`x op= e` is `x = x op (e)`, an index call is evaluated
  once). There is no `//=` (`//` is a comment). The debugger, LSP and closure scans recognise the new operators.
- A `"..."` string that is not closed on its line is now the parse error "unterminated string literal"
  on the line where it started, suggesting `"""..."""` or `\n`, instead of "unsupported expression" (only computed
  after a compile already failed; no cost for valid programs).
- New builtin `chan_poll(ch)`: non-blocking receive returning `[true, value]` or `[false, null]`, so an empty channel
  is no longer ambiguous with a received `null`. `chan_try_recv` is unchanged.
- Docs: `docs/LANGUAGE.md` documents the new operators, the unterminated-string error, `chan_poll`, and that
  out-of-range reads (`xs[5]`, `xs[-4]`, `d["missing"]`) give `null` by design, with the safe alternatives.
  One-line bodies (`fn sq(x) { return x * x }`, one-line methods, lambdas) already worked; they now have tests.
- Tests: `tests/language_rough_edges.rs`, `sugar::tests`, `hints::tests`.
### LLM providers (`src/llm.rs`, `Conversation`, `AIRuntime`, tool calling)
- `json_mode` / `with_json_mode(true)` / `Conversation::say_json` now reach the provider: OpenAI and Groq get
  `response_format: {"type":"json_object"}`, Ollama `format: "json"`, and every provider a JSON-only system
  instruction (before, the flag was stored and never sent).
- Replies are parsed as JSON (`json_lang`) instead of by searching for the first `"content":` / `"text":` key.
  An OpenAI reply that only requests tool calls (`content: null`) is a clear error naming the tool calls (before:
  "cannot parse"); content sent as a list of parts is joined; `"error": null` is not an error; an Anthropic reply
  returns all of its text blocks in order (before: only the first), skipping thinking and tool_use blocks, and a
  reply with no text block is an error naming the block types; token counts come from the `usage` object.
- A non-2xx reply that is not provider JSON (a gateway's HTML page, Ollama's plain-text 404) says
  `HTTP <status>: ...`. A `base_url` ending in `/` works for chat completions (it already did for embeddings).
- Embeddings: pretty-printed replies (`"embedding": [ ... ]`) parse; an empty or non-numeric vector is an error
  (an empty one was returned as a success); the model name is JSON-escaped in the request.
- `Conversation::say` / `say_json`: a failed turn no longer leaves its user message in the history (it was sent
  again, two user messages in a row, with the next turn).
- `AIRuntime` (`ai_generate`, `ai_embed`): the cache key was the prompt's length, so two different prompts of the
  same length got each other's answers; it is now the whole prompt plus provider, model and sampling options.
- `TOOL_CALL:` lines from a model are parsed with the JSON parser (escaped quotes, `]` and nested JSON in
  arguments used to cut the arguments short); the `TOOL_CALL` / `TOOL_RESULT` lines fed back to the model are
  fully escaped, and a tool result cut at 500 bytes stays one valid JSON string.
- Tests: `tests/ai_integration_tests.rs` replaces the 11 tests removed with the archived stub modules with 21 tests
  of the real client code against a fake provider on 127.0.0.1 (`tests/fake_llm`, shared with `tests/llm_live.rs`):
  exact request bodies and headers for OpenAI, Anthropic, Groq and Ollama, usage, multi-turn history, JSON mode,
  concurrent clients, 15 kinds of malformed or truncated reply per provider, a hung provider with a 1 s timeout,
  truncated streams, keys kept off the curl command line, the tool registry, and two `killer_super` scripts (a RAG
  pipeline and a tool-using agent loop against a fake Ollama). Unit tests for the cache key and tool-call parsing.

### VS Code extension (`editors/vscode`)
- `client/extension.js` is a dependency-free LSP client (Node built-ins and the host's `vscode` module only):
  Content-Length framing, `initialize`/`initialized`, `didOpen`/`didChange`/`didClose`, `publishDiagnostics`,
  hover, completion, definition, document symbols, `shutdown`/`exit`. The server defaults to `killer lsp`
  (`killer.server.path` = `killer`, `killer.server.args` = `["lsp"]`; a `killer_lsp` path drops the subcommand;
  empty disables it). A missing server gives one clear warning and highlighting/snippets keep working. New
  command `Killer: Restart Language Server`.
- `package_vsix.py` builds `dist/killer-lang-<version>.vsix` without Node, npm or vsce: the vsce layout
  (`[Content_Types].xml`, `extension.vsixmanifest`, `extension/...`), fixed timestamps and stored entries, so
  rebuilding gives byte-identical output; it first validates the `package.json` fields VS Code needs and rejects
  `require()` of anything but Node built-ins and `vscode` (`--check` validates only).
- Installed and run in VS Code 1.149 with an isolated `--extensions-dir`/`--user-data-dir`:
  `test/smoke/run_smoke.py` runs `test/smoke/index.js` through `--extensionTestsPath` (language id, activation,
  server start, diagnostics, hover, definition, completion, diagnostics clearing after an edit).
- Tests: `tests/vscode_extension.rs` packages the extension, reads the zip and checks the manifest, content types,
  file list and contents.
### Debugger (`killer debug`, `killer_dap`)
- A breakpoint on a short line of an anonymous function (`return w` in `map([3], fn(v) {
 w = v*v
 return w
})`)
  now stops: lambda lifting had mapped such lines to the line above (it located body lines by their text, and lines
  under two characters after `return ` were never matched). Runtime error locations in lambdas are fixed with it.
- A breakpoint on the last line of a closure body stops once per call: the code that builds the closure value (in the
  enclosing frame) was attributed to that line, so it also stopped while the closure was being defined.
- `killer debug`: returning from a call into the rest of the calling line no longer fires that line's breakpoint again
  or stops a `next` there; each call of a one-line callback (`map(xs, fn(v) { return v * v })`) is a new stop.
- `killer_dap`: checkpoints carry the call depth (the VM debug event is now `(line, depth, vars)`); `next` / `stepOut`
  compare depths instead of guessing from named-function line ranges, so `next` no longer stops inside `map` / `filter`
  callbacks, `stepOut` leaves a callback, and `next` in a recursive function stays in its call. Multi-line lambdas
  appear as `<lambda>` in `stackTrace`, with their own parameter names.
- Tests: `tests/new_features.rs` (`debugger_*`), `tests/dap_session.rs` (callbacks, recursion).
### Fuzzing
- `src/fuzz_targets.rs`: one entry point per untrusted-input decoder (lexer, compiler, JSON, CSV, HTTP request and
  response heads, WebSocket frames, SQL, GGUF header, `.kore` reader, JWT, `@lang` front end) with seed corpora.
  `fuzz/` is a separate cargo-fuzz crate (own workspace, `libfuzzer-sys`; the offline build never touches it) with
  one target per entry point; see `fuzz/README.md`. `tests/fuzz_smoke.rs` runs the same entry points in the normal
  test suite: seeded xorshift mutation plus pathological inputs, checking no panic, no hang (30 s watchdog per input)
  and no stack overflow (8 MB for decoders, 128 MB for the compiler and SQL), about a second in debug
  (`KILLER_FUZZ_ITERS`, `KILLER_FUZZ_SEED`, `KILLER_FUZZ_ONLY`, `KILLER_FUZZ_TRACE`, `KILLER_FUZZ_WRITE_CORPUS`).
- WebSocket frame decoding is the pure `net_sock::ws_parse_frame` (what `ws_recv` runs); `GgufFile::from_bytes`
  parses GGUF bytes in memory.
- Fixed (found by the fuzzer): `polyglot_front::decode` panicked on a non-ASCII character after the hex prefix
  (reachable from `polyglot_exec`); the expression compiler recursed without bound on `not not ...`,
  `await await ...`, inline `a if c else b if ...` chains and lambdas nested in lambda bodies and overflowed the
  stack (runs of `not` / `await` are limited to 200, an inline `else` counts as an operator, and a new
  `limits::MAX_EXPR_DEPTH` = 1000 bounds the recursion); the compiler hung forever on a second multi-line literal
  opened on an already joined line (`normalize_lines` re-appended the same lines); `parse_csv` and `to_csv` were
  quadratic in the number of columns.

### Polyglot blocks
- Memory and CPU limits for `@lang { }` blocks, without new dependencies: `KILLER_POLYGLOT_MAX_MEMORY_MB` (default
  1024) and `KILLER_POLYGLOT_MAX_CPU_S` (default: the run timeout), `0` = no limit. Windows sets them on the block's
  Job Object (committed memory per process and per job, per-job user CPU time); Unix uses `setrlimit` before `exec`
  (`RLIMIT_DATA` on Linux, `RLIMIT_AS` elsewhere, `RLIMIT_CPU`). A block over a limit fails with the new
  `POLYGLOT_E_LIMIT`, which names the memory or the CPU limit. `killer doctor` prints both.
- Sandbox backends: `KILLER_POLYGLOT_SANDBOX=none|docker|podman|bwrap` (default `none`). docker / podman run each
  step in a container (`--network none --read-only --tmpfs /tmp --cap-drop ALL --pids-limit 256 --cpus 1 --memory`,
  the private work directory at `/work`, `--pull never`) from `KILLER_POLYGLOT_IMAGE_<LANG>` or a default image
  (`python:3-slim`, ...); bwrap (Linux) unshares every namespace and binds the system directories read-only. The
  engine program is resolved by absolute path only (`KILLER_POLYGLOT_DOCKER`, ...); a missing one is
  `POLYGLOT_E_RUNTIME_MISSING`; after a timeout the container is removed. Behaviour change: `KILLER_PROFILE=strict`
  (or `prod`) now also requires a sandbox other than `none` (`POLYGLOT_E_POLICY_DENIED` otherwise), and an unknown
  `KILLER_POLYGLOT_SANDBOX` value denies every block.
- Persistent python worker: `KILLER_POLYGLOT_WORKER=1` runs every `@python` block of a process in one long-lived
  interpreter (length-prefixed frames over stdin / stdout; the block's fds 1 and 2 go to files in its private
  directory, so child-process output is captured). Each block gets a fresh namespace; environment, working
  directory, `sys.path` and `sys.argv` are reset. Same scrub, policy, audit, timeout, output cap and limits; a
  timeout kills and later restarts the worker. 50 trivial blocks: median 8.6 s without, 0.75 s with the worker
  (about 170 ms vs 12 ms per block, debug build, Windows).

### TLS
- New optional cargo feature `tls-rustls` (off by default; default builds are unchanged): `tcp_connect_tls`, `wss://`,
  `tls_listen` / `tls_accept` and `serve(..., {tls})` run TLS in-process through rustls 0.23 (`ring` provider) with the
  Mozilla roots from webpki-roots plus `ca_file`, instead of `openssl s_client` / `s_server` (and PowerShell on Windows)
  child processes. Build with `cargo build --release --bin killer --features tls-rustls`. A client handshake plus first
  reply takes about 7 ms instead of about 1.3 s (debug build, Windows). `http_request` and LLM calls still use `curl`.
  Differences: a refused TCP connection is an error from `tcp_connect_tls` at once (the helper reported it later through
  `tls_error`), and the OS certificate store is not used. New tests: `tests/tls_verify.rs` (hostname mismatch, expired
  and self-signed certificates refused, sockets ignore `insecure`), run against both backends; CI runs the TLS tests
  with the feature on Windows, Linux and macOS.

### JWT
- New optional cargo feature `jwt-pubkey` (off by default; default builds and their dependency graph are unchanged):
  `jwt_sign` / `jwt_verify` support ES256 (ECDSA P-256 + SHA-256, RFC 7518 section 3.4) through RustCrypto `p256`
  0.13.2 (with ecdsa 0.16.9, elliptic-curve 0.13.8, pkcs8 0.10.2, spki 0.7.3, sec1 0.7.3, der 0.7.10 and their
  dependencies). Sign with a PKCS#8 or SEC1 PEM private key or a JWK dict `{kty: "EC", crv: "P-256", x, y, d}`;
  verify with an SPKI PEM public key or a JWK dict. ES256 must be in `opts.algorithms`; signatures must be the
  64-byte `r || s` form (DER refused); signing is deterministic (RFC 6979); high-S signatures are accepted, as the
  RFC allows (documented). Tests: RFC 7515 A.3 vector, a token signed by openssl, strictness and confusion cases
  (`cargo test --features jwt-pubkey --test jwt`).
- Every build: a secret that contains a PEM block, or a key dict, is refused as an HMAC secret (stops the
  "HS256 signed with the public key" forgery), and a plain secret is never used for ES256.
- Errors: without the feature ES256 says "unsupported algorithm ES256: needs the jwt-pubkey feature"; RS*, PS*,
  ES384, ES512 and EdDSA say "unsupported algorithm X: not built: needs a crate not available offline" (was
  "needs a public-key crate (not built)").

### Robustness
- A Rust panic caused by a script no longer ends the process. The release profile unwinds (`panic = "unwind"`,
  was `"abort"`) and the VM boundaries catch the panic (`src/panic_guard.rs`): it becomes the runtime error
  `internal error: <message> (panicked at <file:line:col>)`, which a script's `try`/`catch` can catch. Covered:
  the interpreter loop (also in `async_spawn` tasks), `killer run` and `run_killer_source`, the REPLs, `killer test`
  (only the panicking test fails), `eval`/`exec`, each HTTP `serve` request (`500`, the worker keeps serving), each
  LSP and DAP request (error reply, session kept) and each killer-mcp tool call (error result). The panic message is
  shown once, inside the error; `RUST_BACKTRACE=1` also prints the standard report. JIT code never calls into Rust,
  so no panic unwinds through generated code. Debug builds have a test hook, `KILLER_TEST_PANIC_AT=<builtin name |
  lsp:<method> | dap:<command> | mcp:<tool>>` (`tests/panic_boundary.rs`).
- A hostile `.kore` file can no longer make the reader allocate hundreds of MB. Everything a file declares (the
  decompressed sizes in its Huffman / range-coder block headers, raw and LZ77 block lengths, dictionary, decoded
  rows x columns) is charged to a per-file budget before it is allocated (default: see the next entry),
  `KoreReadOptions { max_bytes }` (`KoreReader::open_with` / `from_bytes_with`) or
  `KILLER_KORE_MAX_BYTES`. Over budget, opening fails with `... allocation budget of N bytes ...`. Each block
  decompression (LZ77 included) is capped by the budget, and dictionary / RLE string blocks whose repeated text
  would exceed it decode as nulls with a warning.
- The `.kore` allocation budget is now based on the value counts a file declares, not on its length. The default is
  a quarter of physical memory, clamped to 1 GiB .. 16 GiB (2 GiB if it cannot be read), so 1M rows x 3 constant
  columns (1.4 KB on disk, 120 MB decoded) and 10M-row files load without `KILLER_KORE_MAX_BYTES` (which still
  overrides it, as does `KoreReadOptions::max_bytes`). A lying file still cannot make the reader allocate without
  bound: the header row count is checked against the budget before anything is decompressed and must equal the
  footer's chunk row counts; a fixed-width (Int / Float / Bool) column block may declare at most 21 bytes per row
  of its chunk, other blocks at most 65536x their compressed size or 16 MiB with the default budget (LZ77 output is
  capped the same way); each block must decode to the row count its chunk declares; and the repeated string text
  of one read call is reserved from one budget shared by all its blocks (it was per block). Behaviour change:
  `read_all` / `for_each_row` (`kore_checkout`, `kore_as_of`, ...) now fail on a block that is truncated, fails its
  CRC, does not decompress, holds fewer values than declared or exceeds the text budget (it decoded as nulls);
  `read_column`, `read_row` and `filter_pushdown` still return the declared number of nulls with a warning.

### Inference
- Byte-level BPE models now split text into pre-tokens before merges, like the reference tokenizers: GPT-2,
  LLaMA 3 (`llama-bpe`), Qwen2 (one digit per pre-token) and StarCoder families, selected by
  `tokenizer.ggml.pre`. Token ids for such models change (they were merged across word boundaries before). A
  missing or unsupported pre name falls back to GPT-2 splitting and prints a warning.
- The pre-tokenizer classifies `\p{L}` / `\p{N}` / `\s` by General_Category / White_Space tables generated from
  Unicode 15.0 (`src/inference/unicode_tables.rs`, `scripts/gen_unicode_tables.py`) instead of Rust's
  `is_alphabetic` / `is_numeric`. Text with combining marks (Devanagari vowel signs, U+0301), circled letters or
  Roman numerals now splits like the reference regex, so token ids for such text change. The LLaMA 3 / Qwen2
  contractions also fold U+017F (long s) to `s`, as the reference `(?i:)` group does.
- GGUF architectures are an allowlist: only `llama`, `mistral` and `qwen2` load. Every other
  `general.architecture` (including `phi2`, `phi3`, `gemma`, `gemma2`, `qwen`, `qwen3`, `stablelm`, `falcon`,
  `gptneox`, `gptj`, `gpt2`, `bloom`, `mpt`, `starcoder`) is rejected with
  `unsupported architecture <name> (supported: llama, mistral, qwen2)[: reason]` instead of running with LLaMA
  settings. Breaking: phi/gemma names were accepted before and produced wrong output.

### Documentation
- New: `docs/STABILITY.md` (stability and deprecation policy, past behaviour changes), `docs/OPERATIONS.md` (every `KILLER_*` variable, limits, what is missing), `docs/PERFORMANCE.md` (honest index of `bench/RESULTS.md`), `SOURCE/docs/project/THREAT_MODEL.md` (threat, mitigation, proof test, residual risk).
- `docs/FEATURES.md` now has a Proof column naming a test file per row; unproven rows were downgraded (`untested`/`partial`) and the Not built list was extended. README claims aligned (HTTP server TLS, release signing, test count).
- The HTTP server examples in `docs/LANGUAGE.md` and `docs/TUTORIAL.md` hung under the SSRF guard (their client calls `127.0.0.1`); they now pass `allow_private: true` and `python docs/check_examples.py` is back to 71 of 71. The guard is documented next to the HTTP client.
- `docs/STATUS.md` no longer says the HTTP server has no TLS (TLS serving through the system `openssl`, `tests/tls_server.rs`); test count, dead-file count and CI date refreshed. `TUTORIAL.md` and `parity/PARITY_REPORT.md` corrected the same way.
- Old v3.0 / week-24B documents under `SOURCE/docs/` that mention the removed `websocket_new` / `websocket_server_new` builtins carry a "historical document" banner pointing to the current docs; the four old WebSocket examples in `SOURCE/examples/` carry a HISTORICAL comment.
- `parity/FILE_INVENTORY.csv` regenerated for the current tree (391 files, 5 never compiled; archived files no longer listed at their old paths); `parity/inventory.py` counts `src/main.rs` as a binary. Root `tracker.csv` entries 194-198 got their missing date column.

### Added
- Container image (not built in this repo): `Dockerfile` (multi-stage, `cargo build --release --locked --bin killer`,
  `debian:trixie-slim` runtime with only the binary, user 10001, `EXPOSE 8080`, HEALTHCHECK on `/healthz` through
  `docker/healthcheck.killer` without curl), `.dockerignore`, `docker/main.killer`, and `docs/DEPLOYMENT.md` with
  Kubernetes liveness/readiness probes, resource limits and the relevant variables. `tests/dockerfile.rs` checks that
  every `COPY` source exists and is in the build context and runs the healthcheck script against a live server.
- Health probes for `serve`: opt-in `health: true` adds `/healthz` (liveness: `200` while the accept loop runs, also when
  the queue is full) and `/readyz` (readiness: `503` while stopping, with a full queue, or once `ready_queue` requests,
  default half the queue, wait for a worker). Both bypass the handler and do not count as requests. An optional
  `health_check: fn` runs on a worker and decides readiness (`tests/http_health.rs`).
- Prometheus metrics for `serve`: opt-in `metrics: true` (or `metrics: "/path"`) serves the text exposition format 0.0.4
  with `killer_http_requests_total{method,status}`, `killer_http_request_duration_seconds` (histogram),
  `killer_http_in_flight`, `killer_http_queue_depth`, `killer_http_rejected_total`, `process_start_time_seconds` and
  `killer_build_info{version}`, all kept in relaxed atomics (no lock per request). Off by default; when the queue is
  full the scrape gets `503` like every other request. Script metrics: `metric_inc(name[, labels[, by]])`,
  `metric_set(name, value[, labels])` and `metrics_text()`, with name validation and at most 1000 label sets per
  metric (`src/http_metrics.rs`, `tests/http_metrics.rs`).
- `jwt_sign(claims, secret[, opts])` / `jwt_verify(token, secret[, opts])`: JSON Web Tokens with HS256 (default), HS384, HS512 (`src/jwt.rs`, `tests/jwt.rs`, RFC 7515 A.1 vector). `alg: none` is always refused, the alg must be in `opts.algorithms` (default `["HS256"]`), constant-time signature compare, `exp`/`nbf`/`iat` with 60 s leeway and `exp` required by default, `aud`/`iss` checks, strict base64url, 16 KiB token limit, secrets shorter than 32/48/64 bytes refused. RS256/ES256/PS256/EdDSA fail with "unsupported algorithm X: needs a public-key crate (not built)". No capability needed (pure computation). See docs/LANGUAGE.md, "JSON Web Tokens (JWT)".
- PostgreSQL client: `pg_connect(url_or_dict[, opts])`, `pg_query(conn, sql[, params])` (columns, rows as dicts of
  text values, command tag, row count), `pg_exec(conn, sql[, params])` (affected rows), `pg_close(conn)`. Protocol v3
  over plain TCP, SCRAM-SHA-256 with server-signature check, MD5/cleartext only with `allow_md5`/`allow_cleartext`,
  `$1` parameters bound as text through the extended protocol, errors carry the SQLSTATE, every length field is
  bounds-checked (64 MiB per message; 256 MiB of estimated memory per result, counting the column names every row
  repeats; 256 KiB of column names). No TLS (`sslmode=require` is an error; use a local TLS proxy). Tested against an in-test fake server (`tests/pg_client.rs`); a live test runs when `KILLER_PG_URL` is set.
- Tooling: `killer new|init|add|remove|install|update|list|publish|check` in the `killer` driver (same code as `killer_pkg`); tests for `killer lsp` (hover, completion, definition of classes and variables), the VS Code extension files (`tests/vscode_extension.rs`), lockfile checksum verification when a registry and its checksum are both rewritten, `fmt` convergence over `examples/` with comments kept, and every lint suppression form.

### Security
- **Warning: the old `encryption` module of the crate (XOR "AES-256-GCM"/"ChaCha20-Poly1305", unchecked tag, fake
  SHA-256/PBKDF2) did not encrypt.** Treat anything it protected as unprotected and rotate those secrets; the new
  real implementation cannot decrypt its output. Full details in `docs/RELEASE_NOTES.md`.
- `eval`/`exec` inherit the caller's capabilities and have a step and time budget; `curl -k` removed from the
  web-search fetchers and image download (certificates are verified); `openssl`/`curl` resolved to absolute paths;
  API keys no longer on command lines.

### Changed
- **Behaviour change: `serve` runs handlers on a bounded worker pool, and handlers no longer share global state.**
  The accept loop hands each connection to a bounded queue (`queue`, default 1024) served by `workers` threads (default
  min(CPUs, 8), at most 256); a full queue answers `503` with `Retry-After: 1` at once, so one slow client or SSE stream
  no longer blocks everyone. Requests are read by up to 64 reader threads (no VM) before a worker takes them, so
  clients that send slowly do not hold the workers. Each worker runs its own VM on a private deep copy of the program data taken when `serve`
  starts (globals, the handler, the routes and what their closures captured, copied in one walk, so closures sharing a
  store still share it inside a worker). A handler's change to a global is therefore not seen by the other workers nor by
  the script after `serve` returns: share state with `mutex_*` / `atomic_*` cells, channels or a database, or pass
  `workers: 1`, which runs the handler on the script's own VM and data as before (one request at a time, no copy:
  the script sees the handler's changes after `serve` returns; `serve_once` too; `examples/apps/todo` does this for its
  in-memory store).
  `max_requests` counts requests admitted to routing across all workers (exactly that many reach a handler; a later one
  that was already accepted gets `503`; `serve` returns once they are answered). `server_stop()` stops accepting at
  once, answers queued connections `503` and waits up to the new `drain_timeout` (default 30 s) for running handlers.
  `serve` returns the number of requests answered. `request_timeout`, `read_timeout`, `stream_timeout`, `idle_timeout`
  and `tls` keep their meaning. Bad `workers` / `queue` values are errors. Handlers on workers run in the interpreter
  (the JIT is not used on worker threads, as for `async_spawn` tasks). Tests: `tests/http_pool.rs`, new HTTPS pool test
  in `tests/tls_server.rs`. The accept loop blocks in `accept` (a watchdog thread
  wakes it for `server_stop`, `max_requests` and `idle_timeout`) instead of polling with a 2 ms sleep. Load (release
  builds, Windows, 8 CPUs, shared machine, Python client, 7 alternating runs, medians; base = the one-at-a-time server):
  trivial handler, 5 bursts of 200 concurrent `GET`s: 317 req/s -> 2264 req/s, no request refused, server CPU about
  470 vs 520 us per request; 2000 sequential `GET`s: 2.84 ms -> 2.40 ms per request (a loopback connect+close alone
  costs about 2.5 ms on this machine); 20 clients trickling their request over 5 s plus one fast client: the fast one
  waited 5.6 s -> 0.036 s (5 runs). `fib(32)` and a 5M-iteration loop are unchanged (CPU median of 7).
- The eval memory cap's counting allocator is now declared by the Killer CLI binaries (`killer`, `killer_super`,
  `killer-native`, `killer-repl`) instead of the library, so the library no longer conflicts with an embedder's own
  `#[global_allocator]`; `unsafe` is allowed only in `memcap.rs` for it. Without the allocator (embedder, no
  `mem-cap`) the live-memory check does not exist and only the pre-checks, step and time budgets apply;
  `memcap::is_installed()` reports it.
- Cryptography now uses the RustCrypto crates `chacha20poly1305`, `sha2`, `hmac`, `pbkdf2` and `subtle`
  instead of hand-written code. These are the first external dependencies of `killer-native` apart from `libc` on Unix, which the JIT uses (the "zero
  external crates" claim no longer applies). The five duplicate SHA-256 implementations, the SHA-512,
  HMAC, PBKDF2, ChaCha20 and Poly1305 code were removed and replaced by thin wrappers. Builtins, error
  messages and the `KSE2` blob format are unchanged, and all RFC and FIPS test vectors still pass.
  `chacha20poly1305` had an independent NCC Group audit; `sha2`, `hmac` and `pbkdf2` are widely used and
  reviewed. SHA-1 (WebSocket handshake accept key only, no builtin exposes it) and base64 stay hand-written.

### Changed
- `%` is now **floor modulo** (Python) for plain numbers too: the result has the sign of the divisor, so
  `-7 % 3` is `2` (was `-1`), `7 % -3` is `-2`, `-5.5 % 2` is `0.5`. BigInt `%` already behaved this way.
  Applies to the VM, constant folding, the native function JIT, `%=`, and `divmod`'s remainder. Division by
  zero errors are unchanged; `x % inf` and `inf % x` follow Python.

### Added
- Optional Cargo feature `mem-cap` (off by default): the library installs `memcap::CountingAlloc` as the global
  allocator for embedders that want the eval live-memory cap.
- `rem(a, b)`: the C-style truncated remainder (sign of the dividend, like Rust `%` / C `fmod`) for numbers
  and bigints; `mod(a, b)`: function form of `%`. A script-defined function of the same name wins.
- `LICENSE` file (MIT)
- `README.md` — user-facing documentation with quickstart, features, and binary reference
- `.gitignore` to exclude build artifacts from version control
- Crate-level `exclude` list in `Cargo.toml` to keep artifacts out of published package
- `CHANGELOG.md` and `CONTRIBUTING.md`

### Fixed
- `Cargo.toml` `readme` field now correctly points to `README.md` at the crate root
- Duplicate entries removed from `module_names_in_order.json`
- The printed form of values (`str`, `to_string`, string concatenation and K-strings, `format`, `%` formatting, `println`/`print`, `join`) is measured before it is built and refused with a "too large" error past the 256 MB string limit or an `eval` memory cap. Shared nested lists made gigabytes of text from a few MB of data: `str([[1] * 1000000] * 2000)` ran for minutes toward 6 GB, and now fails in about 20 ms (debug build). `join` no longer builds each item in full before checking the total. Repeating a list of strings (`['x' * 1000000] * 2000`) counts the copied text against an `eval` memory cap.
- `mutex_*` keep working after a task panicked while holding the mutex store lock (it was "mutex is poisoned" for the rest of the process). Tests now force a real Rust panic inside a task (debug-only `KILLER_TEST_PANIC_IN_TASK` / `KILLER_TEST_PANIC_IN_MUTEX`) and check that the other tasks and the script carry on.
- `math_eval` counts each parenthesis, unary sign and `^` as one nesting level, so 256 parentheses are accepted, matching the "limit 256 levels" message (before, one parenthesis counted as two levels).
- `Operations::mul` string repeat checks the 256 MB limit before it builds the string.

---

## [1.0.0 draft] — 2026 (feature list written before the release candidates; kept as history)

### Core VM & JIT
- NaN-boxing (`nanbox`) — 8-byte inline scalars, zero heap allocation for f64/bool/trit
- x86-64 JIT compiler (`jit_x86`) — hot loop detection + native machine code generation
- Bytecode compiler, AST, and multi-pass optimizer
- Trinary (3-valued) logic — native `trit` type (True / False / Unknown)

### Standard Library
- 600+ functions across math, I/O, networking, JSON, HTTP, crypto, concurrency, collections
- KORE / Nova binary columnar formats with SIMD-accelerated encode/decode

### AI Integration
- Built-in LLM client with provider routing (OpenAI-compatible, local models)
- KhLM polyglot AI router — 5-tier intelligence: CAG → LLM → RLM → Ghost-108
- Vector memory — TF-IDF embeddings + cosine similarity, auto-recall
- Affect engine — 6-dimensional emotional state for AI responses
- Imagination engine — counterfactual reasoning and conceptual bridges
- Agent framework — composable AI agents with tool use

### Production Features
- Telemetry — request/latency/resource metrics
- Circuit breaker — automatic error recovery
- Structured logging with correlation IDs
- Retry policies with exponential backoff
- Health check system (liveness / readiness / startup probes)
- Audit logging — compliance trails for financial/security use cases
- Encryption — AES-256-GCM, password hashing, key management

### Tooling
- `killer-mcp` — MCP server bridge (`killer_compile`, `killer_run`, `killer_version`)
- `killer_ui_serve` — Kala chat UI over HTTP
- `ghost_hive` — Ghost VM hive coordinator
- LSP server — IDE integration (autocomplete, diagnostics)
- Package manager (`killer_10x`)

### Multimedia
- Image/audio/video generation in pure Rust (zero external crates)
- Nova Audio Engine — WAV synthesis (ambient, nature, space, beat, ocean)
- Nova Video Engine — animated GIF generator (GIF89a + LZW encoder)

### Android
- AAudio NDK microphone recording engine
- Phone state monitoring — call detection, VoIP, auto-record
- Foreground service, permissions, notifications
- Encrypted evidence storage with secure wipe
