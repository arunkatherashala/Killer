# Killer

**Killer** is a fast, from-scratch programming language with a bytecode VM and an optional x86-64 JIT,
written in Rust with near-zero dependencies. It has Python-like syntax (braces for blocks), closures,
classes, generators, exceptions with file and line numbers, big integers, a large builtin library, and
a few unusual features: three-valued logic, uncertain numbers, and offline building blocks for AI
programs.

On the non-numeric benchmark suite Killer now averages **0.70× CPython's CPU cycles** — faster on
average (see [Performance](PERFORMANCE.md)).

> **Status: beta.** Killer works and is heavily tested (4,800+ tests, parity probes, a fuzzer), but it
> is young and not yet security-audited. See [Status](STATUS.md) and [Stability](STABILITY.md).

## How to read these docs

- New to Killer? Start with the [Tutorial](TUTORIAL.md).
- Need details? The [Language Reference](LANGUAGE.md) and [Standard Library](STDLIB_INDEX.md) are the
  day-to-day references.
- Coming from Python? See [Coming from Python](PYTHON_COMPARISON.md).
- Running it in production? See [Operations](OPERATIONS.md) and [Deployment](DEPLOYMENT.md).

## Install and quick start

The five-minute [Quick Start](https://github.com/arunkatherashala/Killer/blob/main/SOURCE/src/v2-rust/killer/QUICKSTART.md)
and the one-line installers are in the repository. In short:

```sh
# build from source
git clone https://github.com/arunkatherashala/Killer
cd Killer/SOURCE/src/v2-rust/killer
cargo build --release
./target/release/killer_super --run hello.killer
```

## Project links

- Repository: <https://github.com/arunkatherashala/Killer>
- Roadmap: <https://github.com/arunkatherashala/Killer/blob/main/ROADMAP.md>
- Changelog: <https://github.com/arunkatherashala/Killer/blob/main/SOURCE/src/v2-rust/killer/CHANGELOG.md>
- Contributing: <https://github.com/arunkatherashala/Killer/blob/main/CONTRIBUTING.md>

Killer is created and owned by **Sai Arun Kumar Katherashala**
([@arunkatherashala](https://github.com/arunkatherashala)).
