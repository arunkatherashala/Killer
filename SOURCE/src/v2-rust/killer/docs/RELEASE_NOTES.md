# Killer v1.0.0

## What is new since v1.0.0-rc.2

Speed numbers are CPU cycles measured with `bench/run.py`, old and new binaries alternating, on one Windows machine
that was shared with other builds (Python's own runs vary 10-20% there). Full tables: `bench/RESULTS.md`.

* **AI HTTP calls run in-process (#79).** `llm_embed`, `llm_embed_batch`, `llm_complete`, streaming and
  `http_request` no longer start a `curl` process per call. HTTP/1.1 over rustls, a keep-alive pool, chunked and
  SSE bodies, `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY` with CONNECT, proxy credentials in the pool key.
  Certificates are verified against the bundled Mozilla roots, the operating system store and `CURL_CA_BUNDLE` /
  `SSL_CERT_FILE`. The SSRF guard still runs first and the client dials only the addresses it checked. API keys
  travel only on the socket. 50 `llm_embed` calls against a local mock: 13.9 s and 51 processes before, 1.3 s and
  1 process after. `KILLER_HTTP_CURL=1` restores the old path. `http_download`, the web-search helpers, image
  helpers and SOCKS proxies still use curl.
* **Vector search (#80).** `vec_search` uses AVX2+FMA (x86-64) or NEON (aarch64) f32 kernels, cached norms, a
  bounded top-k heap and one contiguous store: 10k x 384 vectors 11.0x fewer cycles per search, 100k x 1536
  10.3x, same top-k results. `KILLER_NO_SIMD_SEARCH=1` gives the old scalar order bit for bit.
* **Slower spots (#91, #94).** Against CPython: nested_data 1.49x -> 1.15-1.20x and closures 1.29x -> 1.14-1.20x
  (now about equal within the noise); obj_methods 1.63x -> about 1.35x, still slower. Object creation sizes its
  field storage from the last object of the same `new`. A command-line run no longer frees its values one by one
  at exit (`KILLER_NO_FAST_EXIT=1` to keep it); no value owns an operating-system resource, so files, sockets and
  databases are unaffected (tests/exit_teardown.rs).
* **Streams can no longer hang forever.** `llm_stream` / `llm_stream_cb` take `idle_timeout` (seconds without a
  byte, default 60, 0 = off) inside the whole-stream `timeout`.
* **Tooling (#78).** The CI lint job runs clippy on current stable Rust (1.100) instead of a pinned 1.96.

## Known issue in earlier releases

* **v1.0.0-rc.1:** `killer_super --version` reports 4.0.0 instead of 1.0.0. The `killer` binary reports the correct
  version. Fixed in v1.0.0-rc.2, whose release smoke test checks both binaries.

## Security: read this before upgrading

**Old encryption in the Rust crate was a fake. Treat anything it protected as unprotected.**
Before this release the `encryption` module of the `killer-native` crate (`EncryptionEngine`, `HashingEngine`,
the `EncryptionAlgorithm` / `KeyDerivationFunction` types) did not encrypt. It XOR-ed the text with the key while
labelling the result "AES-256-GCM" or "ChaCha20-Poly1305"; its authentication tag was a placeholder that `decrypt`
never checked, its "SHA-256" and "PBKDF2" were not those functions, and keys, salts and nonces came from a
time-seeded generator. `cryptography_solver::aes_encrypt` returned the plain text unchanged and its `sha256`
returned 32 zero bytes.

What this means for you:

* If you called that Rust API directly (as a library user) and stored or sent the output, **the data is readable by
  anyone who has it and anyone can alter it undetected**. Do not rely on it, and **rotate any secret that was
  protected only by it** (passwords, keys, tokens).
* The new code uses real ChaCha20-Poly1305, SHA-256, SHA-512 and PBKDF2 and **cannot decrypt the old output**:
  decrypt it first with the old version, then encrypt again with this one.
* AES-256-GCM, AES-256-CBC, SHA-3, Argon2, HKDF and scrypt are not implemented; asking for them is now an error
  instead of silently doing something else.
* The Killer language builtins `secure_encrypt` / `secure_decrypt` (format KSE2) were real ChaCha20-Poly1305 and
  are not affected. `secure_decrypt` can still read data written by an older, never-reviewed scheme (a SHA-256
  keystream with a SHA-256 tag, not AES); that data was not strong encryption, so **decrypt it and re-encrypt it with
  `secure_encrypt`**.
* Nothing else in the crate called the fake module, so Killer scripts that did not use it directly are not affected.

Other security fixes in this release:

* Download integrity: `install.sh` / `install.ps1` can verify the archive against a checksum that does not come from the
  release assets (`--sha256` / `-Sha256`, or `checksums/<tag>.sha256` in the repository; `--require-pinned` makes it
  mandatory). `killer.toml` has a `[checksums]` section (`killer pin` writes it, `killer install --require-pins`
  enforces it) so registry releases can be pinned before any lockfile exists. There are still no signatures; see
  `SOURCE/docs/project/SECURITY.md` for the trust model.
* Password-based encryption and hashing use PBKDF2-HMAC-SHA256 with 600,000 iterations (was 100,000). `secure_encrypt`
  now writes format `KSE3` (iteration count and salt are authenticated in the header); `KSE2` and older data still
  decrypt, and `android_security::rewrap` re-seals them in the new format. `PasswordHasher` writes version 2 hashes
  (`$pbkdf2-sha256$v=2$i=600000$...`), still verifies version 1, and `verify_and_upgrade` returns the replacement hash.
  Stored iteration counts above 10,000,000 are rejected (they used to be a denial of service). `KeyManager::rotate_key`
  keeps the old key versions so old data still decrypts. New hashes and `secure_encrypt` are slower (about 7 s per
  call in a debug build; much less in a release build).
* `eval` / `exec` ran with full trust, so a restricted script could use them to read files, use the network or run
  processes. They now inherit the caller's restrictions, stop after a step and time budget and refuse deep nesting.
  Never `eval` text you do not trust.
* TLS and HTTP helpers (`openssl`, `curl`) are now resolved to absolute paths, so a planted program in the current
  directory or a relative `PATH` entry is never run. `KILLER_OPENSSL` and `KILLER_CURL` can point at a specific
  absolute path.
* API keys no longer appear on a command line (vision calls) and the Windows TLS server no longer uses a fixed
  password for its temporary certificate bundle.
* `curl -k` (certificate checks off) is gone from the LLM web-search fetchers and from image download. Certificates are
  verified by default. Behind a proxy that replaces certificates, set `CURL_CA_BUNDLE` to the proxy's CA file. The
  only way to turn checks off is the explicit `insecure: true` option of `http_request` (also `embed` and streaming
  calls), which prints a warning to stderr naming the host each time.
* `hex_decode` panicked (crashing the interpreter) on odd-length or multi-byte input; malformed base64 was accepted;
  `uuid()` did not use the operating system's random generator; the PIN was an unsalted hash. All fixed.

## Behaviour changes

* `%` is floor modulo for numbers (`-7 % 3` is `2`). Use `rem(a, b)` for the truncated remainder.
* `i--` is a compile error (`--` starts a comment, so it did nothing); write `i -= 1`.
* `base64_decode` is stricter: malformed input and non-zero trailing bits are rejected.

## New

* TLS servers (`tls_listen`, `tls_accept`, HTTPS from `serve`), native GUI windows, hygienic macros, SQL joins and
  subqueries, WebAssembly strings and lists, TLS client sockets and `wss://`, `killer debug`, `killer wasm`.
* `+=` and `++` work inside one-line blocks such as `for s in xs { total += s }`.

## Not tested

* The live LLM provider tests (`docs/LLM_TESTING.md`) have never run against a real OpenAI, Anthropic or Ollama
  service. Offline tests against a local fake server pass.
* The Windows installer script `install.ps1` is untested. Real tag runs of the release workflow passed for
  v1.0.0-rc.1 and v1.0.0-rc.2; the macos-x64 archive is cross-built on an ARM runner and is not run in CI.
* The in-process HTTP client was tested against local servers on Windows, Linux and macOS CI, not yet against real
  provider endpoints.
* Native GUI windows were driven by tests but never looked at on a screen.
