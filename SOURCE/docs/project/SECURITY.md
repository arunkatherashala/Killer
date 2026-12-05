# Killer Security Features & Guidelines

## Current Security Implementation

### 1. **Safe Installation**
- ✅ No admin privileges required for user installation
- ✅ Installation to user directory only (no system-wide access)
- ✅ File associations configured safely
- ✅ PATH environment variable isolation

### 2. **Script Execution Safety**
- ✅ Scripts run in isolated Python interpreter context
- ✅ Standard I/O isolation per execution
- ✅ Error handling and exception catching
- ✅ Stack trace prevention in release mode

### 3. **File System Protection**
- ✅ Relative path resolution prevents directory traversal
- ✅ File access limited to user's accessible directories
- ✅ No automatic file deletion or modification
- ✅ Explicit file handling in scripts only

## Planned Security Features (v3.1+)

### Permission System
```killer
// Explicit permission declarations
@permission("file:read")
@permission("file:write")
@permission("network:http")
fn main() {
    // Code that requires these permissions
}
```

### Sandboxed Execution Mode
```bash
killer --sandbox script.killer    # Run in restricted environment
killer --strict script.killer      # No external calls allowed
```

### Code Signing & Verification
```bash
killer --sign script.killer        # Sign a script
killer --verify script.killer      # Verify signature before execution
```

### Resource Limits
- Memory limits per script
- Execution time limits
- File size restrictions
- Network bandwidth restrictions

## Best Practices for Users

### ✅ DO:
- ✅ Review scripts before executing untrusted code
- ✅ Use `--sandbox` mode for untrusted scripts
- ✅ Keep Killer updated for security patches
- ✅ Report security vulnerabilities responsibly

### ❌ DON'T:
- ❌ Run `.killer` files from untrusted sources without review
- ❌ Give `.killer` files admin/elevated privileges
- ❌ Store sensitive data in script files
- ❌ Share sensitive scripts unencrypted

## Security Policies

### Error Handling
- Errors display minimal information (no system paths in release build)
- Stack traces hidden by default
- Permission denied messages clear without details

### Network Security (Future)
- No network access by default
- Explicit permission declarations required
- HTTPS enforced for network requests
- No certificate validation bypass

### File Security (Future)
- No access to system directories
- User directory access only
- Explicit file permissions required
- Audit trail for file operations

## Vulnerability Reporting

If you discover a security vulnerability in Killer:

1. **Do NOT** open a public GitHub issue
2. **Email**: security@killerlang.dev (when available)
3. **Include**: 
   - Description of vulnerability
   - Steps to reproduce
   - Potential impact
   - Suggested fix (if available)

We will:
- Acknowledge within 48 hours
- Investigate and develop fix
- Release security patch
- Credit discoverer (if desired)

## Security Version History

| Version | Security Features |
|---------|------------------|
| v3.0 | Safe installation, script isolation |
| v3.1 | Permission system, sandboxed execution |
| v3.2 | Code signing, resource limits |
| v4.0 | Full security framework |

## Questions?

For security concerns or to report issues:
- GitHub Issues: (Non-security bugs only)
- Documentation: See SECURITY.md in repository

---

**Remember**: Killer prioritizes transparency and security. All source code is visible for audit. We believe in "security through openness" - anyone can review the code!


## Trust model for external helper programs and `eval`

Killer has no HTTP client stack of its own: HTTP (`http_*`, LLM and vision calls) runs `curl`. In a build with
`--no-default-features` there is no TLS stack either: TLS (`tcp_connect_tls`, `ws_connect("wss://...")`, `tls_listen`,
`serve` with TLS) runs the `openssl` command-line tool, and on Windows the TLS server also uses `powershell.exe`.

**rustls backend (cargo feature `tls-rustls`, on by default).** TLS sockets and the TLS server run in-process
through rustls 0.23 (`ring` crypto provider); no `openssl` or `powershell` helper is started. The client verifies the
chain against the Mozilla roots bundled at build time (webpki-roots; the OS store is not used, so a corporate CA must be
given with `ca_file`) plus the `ca_file`, and checks the host name; expired, not-yet-valid, wrongly named and untrusted
certificates are refused, and there is no insecure mode for sockets (an `insecure` option is ignored). One deliberate
exception matches `openssl`: a self-signed certificate that carries the CA flag (what `openssl req -x509` makes) is
accepted as the server's own certificate only when the identical certificate is in `ca_file`, and its host name is still
checked. Updating the bundled roots needs a rebuild. `http_request` still uses `curl` in every build.

**How the program is found.** It is resolved once to an absolute path and never started by bare name.
- `KILLER_OPENSSL` / `KILLER_CURL`, when set, must be an absolute path to an existing file. A relative value is an error.
- Otherwise the directories of PATH are searched in order. Empty entries, relative entries (`.`, `bin`, `../x`) and the
  current directory (even when written as an absolute entry) are skipped. On Windows only `name.exe` is accepted.
- PowerShell is taken from `%SystemRoot%/System32/WindowsPowerShell/v1.0` first.
- PATH and the two variables are read from a snapshot taken on first use, or just before the script's first `env_set`.
  A script that edits PATH and then calls a TLS builtin therefore cannot redirect the helper.
- A missing tool gives an error that names the tool, says where it looked and how to set the override.

**What is trusted.** The operating system, the directories on the startup PATH (an attacker who can write there already
owns the user), the program named by `KILLER_OPENSSL` / `KILLER_CURL` (set by whoever starts Killer, not by scripts),
and the certificate verification done by `openssl s_client` and `curl`. Killer passes the host name to `-verify_hostname`
and never turns verification off for `tcp_connect_tls`; `http_request` verifies unless `insecure` is set.

**What is not trusted.** The current directory, relative PATH entries, PATH changes made by a script, and the content
a peer sends (it is handled as data and never executed). The helper's stderr text is shown to the script as an error
message only.

**Secrets.** HTTP requests, LLM calls and vision calls give curl their URL, headers (API keys) and body as a config on
standard input, so they do not appear in the process list. The temporary PKCS#12 password used by the Windows TLS
server is generated per connection and passed through an environment variable of the child, not argv. Certificate and
key file paths are on the command line (they are not secret; the files are).

**Capabilities.** TLS and HTTP builtins need the network capability. Scripts can only change the environment with
`env_set`, which needs the process capability. The helper is started by the interpreter, not by the script, so a
network-only sandbox can still run `openssl` and `curl` (and nothing else) through these builtins. A script that can
write files and has network access cannot plant a helper anywhere the lookup searches, unless the startup PATH
already contains a directory that script can write to.

**Known remaining weak spots.** `image_gen` and the web-search fetchers in `llm.rs` call curl with `-k` (certificate
errors ignored) for proxy compatibility; do not send secrets through them.

**`eval` / `exec`.** The text runs with all the caller's capabilities (a fresh VM is given the caller's set, so a
restricted script cannot use `eval` to escape), cannot see or change the caller's variables beyond the `vars` dict,
is limited to 8 nested levels, 50 million instructions, 30 seconds and a memory cap, and its errors carry no host
paths. It is still arbitrary code: never evaluate untrusted text.

*Memory cap.* Each evaluation is capped at 256 MB by default (`eval(code, vars, {"max_memory_mb": N})` or the
environment variable `KILLER_EVAL_MAX_MEMORY`; 1 to 2048 MB, anything else is an error). The Killer CLI binaries install a
thin counting wrapper around the system allocator (`killer_native::memcap::CountingAlloc`) that, only while an evaluation runs, keeps a per-thread count of live
bytes; the VM compares it with the limit every 256 instructions and the big allocation sites (string and list repeat
and concatenation, `range`, padding) check before allocating. Exceeding it ends the evaluation with a catchable error
(`memory limit exceeded (N MB)`) that code inside the evaluation cannot swallow, and the evaluation's VM is dropped,
which frees its memory. A nested evaluation is bounded by what is left of its parent's cap. Honest limits: the count
is requested bytes, not resident memory (no allocator overhead or fragmentation); an allocation that is not at a
checked site is only noticed at the next periodic check, and a growing list or string can briefly hold its old and new
buffer, so the real peak can be up to about twice the cap; threads or processes the evaluated code starts are not
counted; builtins that allocate outside the VM (file reads, network bodies, native libraries) are only caught by the
periodic check afterwards; the caller's own memory is not counted. The cap protects against accidents and sloppy
generated code, not against a determined attacker, who should be kept out by not evaluating untrusted text at all.

*Embedders.* The library does not install an allocator itself, so it cannot conflict with an embedder's own
`#[global_allocator]`. The live-bytes check is on in the Killer CLI binaries. An embedder that wants it either
declares `killer_native::memcap::CountingAlloc` as its global allocator or enables the optional `mem-cap` Cargo
feature (the library then installs it; the CLI binaries skip their own declaration in that case). Otherwise the
live-memory check does not exist: there is no periodic live-bytes check at all, and only the explicit pre-checks
(string and list repeat and concatenation, `range`, padding), the step budget, the time limit and the capability
inheritance apply; nothing panics and no false "limit exceeded" is reported. `memcap::is_installed()` reports which
case applies. `tests/eval_memory_embedded.rs` covers the no-allocator case.

## Hardening notes (security branch)

- *Package manager.* Git dependency URLs and refs that start with `-` or contain whitespace/control characters are
  rejected, and `--` precedes positional arguments to `git clone`/`checkout`. Plain-HTTP registries are only accepted on
  loopback; any other host needs `KILLER_ALLOW_INSECURE_REGISTRY=1` (a warning is printed). There is no TLS client in the
  crate, so `https://` registries are still unsupported. The manifest served for resolution must equal the `killer.toml`
  inside the downloaded archive. The registry client caps responses at 64 MB and 120 s; the server caps concurrent
  connections (64) and per-request time (120 s).
- *Sockets.* `ws_recv` caps a reassembled message at 64 MB, rejects continuation frames without a start and control
  frames over 125 bytes; line reads are capped at 1 MB. `ws_accept(listener, ms, {"allowed_origins": "https://a,https://b"})`:
  a handshake carrying an `Origin` header is refused unless it matches the `Host` (same origin) or the list (`*` = any);
  clients without `Origin` are unaffected. The handshake must be a GET with `Upgrade: websocket` and `Connection: Upgrade`.
- *SQL.* `LIKE` is iterative (no exponential backtracking); expressions nested deeper than 200 levels are an error.
- *TLS front (`serve(..., {tls})`, `tls_listen`).* At most 128 concurrent connections; 30 s to deliver the first request,
  300 s idle limit. Known limitation: the `serve` loop is single threaded, so a streaming (SSE) reply occupies it until the
  stream ends or its time limit passes; one slow SSE client delays other requests. Not fixed (the VM is not shared across
  threads).
- *Capabilities.* `env()`, `args()` and `load_env()` need the process capability, like `env_get`/`env_set`.
- *`http_download`.* Destinations are resolved (`~`, `..`, symlinks) and refused under system directories, startup folders,
  `.ssh`/`.gnupg`/`.aws` and similar, and shell/PowerShell profile files.
- *Kala UI.* Requests need a loopback `Host` and, when sent, a same-origin `Origin`; wildcard CORS was removed; at most
  32 concurrent connections.
- *Tool calling.* `http_*` and `readFile` tools are denied unless enabled with `tool_calling::enable_tool(name)` or
  `KILLER_TOOL_ALLOW=name1,name2` (or `*`).
- *Installers.* Version tags must match `[A-Za-z0-9._-]`; setting `KILLER_BASE_URL` prints a notice. Release archives are
  checked against a SHA256 file from the same location, and, independently, against a pinned checksum (see below).
  There are no signatures.

## Dependency advisories (cargo audit)

CI runs `cargo audit` on every package in `Cargo.lock`. One advisory is ignored, on purpose and with a reason:

- **RUSTSEC-2026-0387, crypto-bigint 0.5.5** ("Multiple timing variability issues in operations intended to be
  constant-time"; fixed in crypto-bigint 0.7.6, which is not yet available to this build). crypto-bigint is reached only
  through `p256` 0.13, which only the optional, default-off cargo feature `jwt-pubkey` (ES256 JSON Web Tokens) pulls in;
  default builds do not contain it. Timing leaks matter for private-key operations, so **ES256 signing is disabled**:
  `jwt_sign` with `alg: "ES256"` fails with an error that names this advisory, and no ECDSA private-key code is compiled
  into Killer (no `SigningKey` is used; PEM private keys and a JWK `d` are never parsed). ES256 *verification* stays
  available with the feature: it works only on public data (the token, the signature and the public key), so timing
  variability there reveals nothing secret. The ignore is in `.github/workflows/ci.yml`
  (`cargo audit --ignore RUSTSEC-2026-0387`). Remove it, and re-enable ES256 signing, once `p256` / crypto-bigint can
  be upgraded to a fixed version.

## Network targets (SSRF guard)

Every request made through `http_req` (all `http_*` builtins, `llm_stream`, embeddings, the LLM providers) checks its
target before curl runs:

* **Link-local and cloud-metadata addresses are always blocked**: 169.254.0.0/16 (including 169.254.169.254),
  fe80::/10, fd00:ec2::254, 100.100.100.200, 192.0.0.192 and the names `metadata.google.internal`, `metadata`,
  `instance-data`. `allow_private` does NOT unlock them. The only overrides are the environment variable
  `KILLER_ALLOW_METADATA_NET=1` (or the Rust-only `ReqSpec.allow_metadata`); scripts cannot set it through an option.
* **Loopback and private ranges are blocked by default** for the script-facing `http_get/post/put/patch/delete/head/status/download/request`
  builtins: 127.0.0.0/8, 0.0.0.0/8, ::1, 10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7, reserved 240/4. Opt in per call with
  `http_request({..., "allow_private": true})`, or process-wide with `KILLER_ALLOW_PRIVATE_NET=1` (the simple verbs such
  as `http_get(url)` have no options dict, so they need the environment variable).
* IPv4-mapped / compatible / NAT64 IPv6 forms are judged by the IPv4 address inside; odd IPv4 spellings such as
  `2130706433`, `0x7f.1`, `0177.0.0.1`, `127.1` are decoded the way curl and libc would.
* Host names are resolved up front and every address is checked; curl is then pinned to exactly those addresses
  (`resolve =` in the stdin config), so a DNS-rebinding answer cannot differ between check and connect. curl runs
  without `-L`, so redirects are never followed (a redirect cannot lead to a blocked address).
* Not subject to the loopback/private default: the endpoint of an LLM/embedding provider the user configured
  (`base_url`, local Ollama on localhost, a LAN gateway): these set `allow_private` themselves. Metadata addresses
  stay blocked for them too.
* Not covered: the raw-socket Ollama client in `llm.rs` (fixed localhost:11434) and the package-registry client
  (`pkg_registry.rs`, plain HTTP to a registry the user names; a publish token travels in clear text unless the
  registry is behind a TLS terminator). That registry behaviour is an open decision.

## killer-mcp server limits

`killer-mcp` (MCP over stdio) enforces: message bodies of at most 8 MiB (larger `Content-Length` is answered with
error -32600 and discarded without being allocated), JSON nesting of at most 64 levels (error -32700), a wall-clock
budget for `killer_run` (`KILLER_MCP_RUN_TIMEOUT_S`, default 30 s, the child is killed; its captured output is capped at
1 MiB), and tool calls run on a large-stack worker thread under `catch_unwind`, so a compiler panic is an error result.
There is no step budget: the time budget is the execution limit.

Authentication is opt-in: set `KILLER_MCP_TOKEN` and every request must carry the same value as `params._meta.token`
(or a top-level `token`), compared in constant time; others get error -32001 (notifications are dropped silently). The
token is a shared secret on a stdio pipe, not transport security: anything that can read the launching client's
environment or process can use it. `killer_run` can still execute any `.killer` file the server user can read, so keep
the server off untrusted clients.


## Language server and debug adapter framing (LSP / DAP)

`killer lsp` and `killer_dap` read `Content-Length` frames through one shared reader (`lsp_core::read_frame`): a body larger
than 32 MiB is refused with an error (and discarded without being allocated), header lines are length-limited, and bytes
that are not UTF-8 are replaced instead of ending the session. LSP positions use UTF-16 code units as the protocol
requires. The debug adapter reports `exited` and `terminated` also when the debuggee dies before it connects, and
`setBreakpoints` only applies to the launched program (other files are answered with unverified breakpoints).

## Download and package integrity (trust model)

What is checked, and against what. Nothing here is a signature: there is no signing key, no certificate pinning and no
transparency log.

### Installers (`install.sh`, `install.ps1`)

| Check | Source of the expected hash | Protects against | Does not protect against |
|---|---|---|---|
| release `.sha256` next to the archive | same release assets as the archive | corrupted or truncated downloads | anyone who can replace release assets (they replace the `.sha256` too) |
| `--sha256 HEX` / `-Sha256` / `KILLER_SHA256` | the user, copied from the release notes body or from `checksums/<tag>.sha256` | a replaced archive, even with a matching `.sha256` | a compromised release notes page or repository at the moment you copy the hash |
| pinned file `checksums/<tag>.sha256` in the repository (fetched from `raw.githubusercontent.com/<repo>/main/`, or `KILLER_CHECKSUMS_URL`) | a git commit on `main`, a different write path than release assets | replaced release assets | anyone who can push to `main`; the repository owner publishing a bad build |

* By default the installer fetches the pinned file for the tag. If it is missing it prints a warning and continues with
  the release `.sha256` only (so a release made before this feature still installs); `--require-pinned` /
  `KILLER_REQUIRE_PINNED=1` makes that an error. An explicitly given `--sha256` or `KILLER_CHECKSUMS_URL` is never
  skipped: a mismatch, a missing entry or an unreachable file fails the install and nothing is installed.
* With `KILLER_BASE_URL` (a mirror) there is no default pinned file, because the mirror says nothing about where the
  repository's hashes live; pass `--sha256` or `KILLER_CHECKSUMS_URL`.
* Transport: `install.sh` downloads with `curl -fsSL` (or `wget`), `install.ps1` with `Invoke-WebRequest`, both over
  HTTPS with the operating system's certificate store. Killer does not pin certificates. Piping `curl ... | sh` runs the
  installer itself without any check: download `install.sh`, read it, and run it with `--sha256` if the hash matters.
* Publishing: after the release workflow finishes and its `SHA256SUMS` has been compared with the workflow log, run
  `scripts/pin_release_checksums.sh <tag> SHA256SUMS`, commit `checksums/<tag>.sha256` to `main` and paste the block it
  prints into the release notes (see `docs/RELEASING.md`). The workflow does not do this itself.
* `install.ps1` was edited with the same logic but has not been executed in this environment.

### Packages (`killer install`)

* The registry sends a checksum of each release with the archive. It comes from the same server, so on its own it only
  detects corruption. Each registry release is also checked in two places that do not depend on that server:
  1. `killer.lock` (committed with the project) records the content hash of every package. `install` and `check`
     refuse a release that differs from the lockfile, even if the registry and its own checksum were both rewritten
     (`tests/pkg_driver.rs`).
  2. `[checksums]` in `killer.toml` pins releases before any lockfile exists (a fresh clone, `update`, a new
     dependency): `"name@1.2.3" = "<sha256>"`. `killer pin` writes the entries from the current `killer.lock`;
     `killer install --require-pins` (or `KILLER_REQUIRE_PINS=1`) refuses a registry release that has no pin.
     `killer check` reports a lockfile that disagrees with a pin.
* A pin is only as trustworthy as the install it was made from: review a release before pinning it. The first install of
  an unpinned dependency without a lockfile is trust on first use.
* Plain `http://` registries are refused (unless `KILLER_ALLOW_INSECURE_REGISTRY=1`), except loopback; HTTPS registries
  are reached through `curl` and the system certificate store. Git dependencies are pinned by commit in `killer.lock`.
* Not provided: package signatures, a signed index, key rotation, revocation. The registry server is trusted for
  availability and for the first download of anything that is not pinned.

See also: [THREAT_MODEL.md](THREAT_MODEL.md) (threats, mitigations, the test that proves each, residual risk).
