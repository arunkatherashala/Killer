# Security Policy

## Status

Killer is **beta** software and has **not** had an independent security audit. Do not run untrusted
Killer programs, or point Killer's network/file/process builtins at untrusted input, without
sandboxing. The cryptography comes from the widely used RustCrypto crates (`chacha20poly1305` — which
has had an NCC Group audit — `sha2`, `pbkdf2`, `hmac`, `subtle`); Killer's own code around them is not
audited.

## Reporting a vulnerability

**Please do not open a public issue for security problems.**

Report privately through GitHub's "Report a vulnerability" (Security → Advisories) on the repository,
or by a private message to the maintainer, [@arunkatherashala](https://github.com/arunkatherashala).

Include:

- a description of the issue and its impact,
- steps or a small program that reproduces it,
- the version or commit you tested.

You'll get an acknowledgement as soon as the maintainer sees it. Because this is a solo-maintained
project, please allow reasonable time for a fix before any public disclosure.

## Scope

Of particular interest:

- sandbox or capability escapes in the file / network / process builtins (`src/security.rs`),
- memory-safety issues reachable from Killer source (the VM should never panic, hang, or overflow the
  native stack — see `tests/fuzz_smoke.rs` and the `no_panics_*` suites),
- TLS / HTTP client or server issues (`src/http_serve.rs`, `src/net_*`),
- anything that lets a Killer program exceed its declared capabilities.

Thank you for helping keep Killer and its users safe.
