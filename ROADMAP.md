# Killer Roadmap

This is an honest snapshot of where Killer is and where it's going. Dates are deliberately omitted:
these are engineering stages, not promises. "Done" means it exists and is covered by tests.

## Done

- **Core language** — bytecode VM, closures, classes, generators, exceptions with file/line, big
  integers, three-valued logic, uncertain numbers. Python-like syntax with braces.
- **Performance** — optional x86-64 JIT for numeric code; on the non-numeric benchmark suite Killer
  now averages **0.70x CPython's CPU cycles** (`bench/RESULTS.md`), i.e. faster on average.
- **Standard library** — a large builtin set: strings, collections, JSON, files, HTTP client/server,
  databases, vectors/RAG building blocks, parquet, and more.
- **Reliability** — 4,800+ tests, 166 parity probes, a fuzzer (`fuzz_smoke`) and `no_panics_*` suites,
  step/time/memory budgets and recursion limits. CI on Linux, Windows and macOS.
- **Tooling** — REPL, formatter, linter, a language server (`killer_lsp`), a debugger (`killer_dap`),
  a VS Code extension (`editors/vscode/`), and a package manager (`kpm` + registry).
- **Apps** — five real example applications (`examples/apps/`: csvtool, dungeon, kx, rag, todo).
- **Docs** — quick start, language reference, tutorial; every doc example is auto-tested.
- **Distribution** — `install.sh` / `install.ps1` and a release workflow that builds signed archives
  for Windows, Linux, and macOS (x64 + arm64).
- **KIE v0.1-v0.3** — the Killer Infrastructure Engine: typed K-IR, deterministic planning, versioned
  state, drift detection, policy, and an AWS S3 provider with real SigV4 + HTTPS (read-only verified
  against real AWS; see below for what's not done).

## Next (toward a public 1.0 launch)

- Cut the first tagged release so the installers have binaries to download.
- Community: contributing guide, code of conduct, security policy, issue/PR templates (this batch).
- A simple landing page and a "why Killer" page with the real benchmark numbers.
- Publish the VS Code extension to the Marketplace.

## Growing (adoption)

- **Ecosystem** — the package registry works but is empty; grow a library of shareable packages.
- **KIE maturity** — `kie create` is currently IAM-gated in practice (the engine is correct, the AWS
  role just needs permission); add object-level writes, more AWS resources, then more providers, and
  workload-aware recommendations driven by KORE metrics. No real cloud resource is created yet.
- **Tooling polish** — marketplace-published extension, richer LSP (completion/hover/goto), debugger UX.

## Longer term

- More providers (Azure, GCP, Kubernetes) behind KIE's provider trait.
- Remaining performance work on the few benchmarks still ~1.2x slower (recursion_global, nested_data,
  obj_methods).
- A real track record of stability through real-world use.

## Honesty note

Killer is beta. We measure before claiming performance, mark stubs and unverified paths plainly, and
never overstate status. If something here reads as "done," it has tests behind it.
