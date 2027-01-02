# Killer packages

Reusable Killer libraries. This is the start of Killer's package ecosystem — small, tested modules you
can drop into a project and `import`.

## Available packages

| Package | What it does |
|---|---|
| [`testkit`](testkit/) | Tiny assertion helpers for programs and tests (`tk_eq`, `tk_true`, `tk_contains`, `tk_report`). |

## How packages work today

A package is a folder with a `killer.toml` (name, version, description) and one or more `.killer`
modules. You use a library by copying its folder into your project and importing a module by its
path, relative to the importing file:

```killer
import "testkit/testkit.killer"
```

The five applications in [`../examples/apps/`](../examples/apps/) (csvtool, dungeon, kx, rag, todo) are
full example packages with their own `killer.toml`, `src/` and `tests/` — good templates for your own.

## Writing your own package

1. Make a folder with a `killer.toml`:
   ```toml
   [package]
   name = "mylib"
   version = "0.1.0"
   description = "what it does"
   license = "MIT"

   [dependencies]
   ```
2. Put your modules in it as `.killer` files.
3. Add a `tests/` folder with `test "name" { ... }` blocks.
4. Write a short README with usage.

Scoping tip (see `testkit`): a function can mutate a shared object (list/dict) but cannot reassign a
module-level scalar — keep library state in one shared dict.

## Honest status

The language supports packages and there is a package manager (`tools/kpm`, `src/package_manager.rs`)
and a file-backed registry, but there is **no hosted public registry yet**. So today packages are
shared by copying folders or via local/path dependencies. A hosted registry (so `kpm add <name>` pulls
from the internet) is on the [roadmap](../../../../ROADMAP.md) — it's the main thing between Killer and
a real third-party ecosystem. Contributions of small, well-tested libraries here are very welcome.
