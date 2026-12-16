# Built-in cache management

Killer caps its own caches. Python (`__pycache__`, pip cache), Node (`~/.npm`) and cargo
(`target/`, `~/.cargo/registry`) grow without bound until you clean them by hand; Killer prunes
after each command, inside limits you set in `killer.toml`.

## What Killer caches today

| Root | Default path | Kind | Auto-evicted |
|------|--------------|------|--------------|
| `ai` | `$KILLER_CACHE_DIR`, else `<killer home>/cache/ai` | embeddings / opt-in completions (`ab/cd/<hash>.kac`); has its own 500 MB / 7 day prune (src/ai_cache.rs) | yes (only `*.kac` and `.*.tmp` names) |
| `jit` | `<killer home>/jit_cache` | compiled JIT binaries (src/jit/cache.rs, own 100 MB cap) | yes |
| `git` | `<project>/.killer/git/<name>` | git dependency checkouts, re-cloned by `killer install` | yes (whole checkout per entry) |
| `compile` | `<project>/.cache/killer` | `killer_super` compilation cache (src/bin/killer_super.rs) | yes |
| `packages` | `<project>/.killer/packages` | installed dependencies the project runs from | no (shown only) |
| `models` | `<killer home>/models` | user-installed GGUF models | no (shown only) |
| `registry` | `<killer home>/registry` | local package registry (user data) | no (shown only) |

`<killer home>` is `$KILLER_HOME` if set, else `~/.killer`. There is no global `~/.killer/config`
today, so configuration is `killer.toml` plus environment variables.

## Configuration

```toml
[cache]
limit = "2GB"     # total for all auto-evicted roots; B, KB, MB, GB, TB (1024-based)
max_age = "14d"   # s, m, h, d, w
auto = true       # prune after killer run / test / install
```

Precedence: environment, then the nearest `killer.toml` (searched upward from the working
directory), then the defaults above. Environment: `KILLER_CACHE_LIMIT` (same syntax as `limit`),
`KILLER_CACHE_AUTO=0` turns automatic pruning off.

## Policy

After `killer run`, `killer <file.killer>`, `killer test` and `killer install` finish, if `auto`
is on:

1. entries whose last use (newest of access and modify time) is older than `max_age` are removed;
2. then entries are removed least-recently-used first until the total is at most `limit`.

Never removed: an entry registered as in use by the current process, or used since the process
started; anything in a root marked "no" above; any path that is not inside its canonicalized root;
any symlink (it is refused, never followed, and its target is never touched).

Every removal is appended to `<killer home>/cache/evictions.log` as
`<unix time>\t<reason>\t<bytes>\t<path>` (reason `age`, `limit`, `all`, or `refused`). The log
is trimmed to its newest half when it passes 256 KB.

## CLI

```text
killer cache                         sizes per root, total, limit
killer cache clean [--dry-run]       apply the policy now (ignores auto)
killer cache clean --all [--dry-run] remove every auto-evictable entry not in use
```

`--dry-run` prints the exact list a real clean would remove and deletes nothing.

## Developer helper (not part of the runtime)

`scripts/dev-clean.ps1` / `scripts/dev-clean.sh` report the size of Killer's own cargo `target`
directory and run `cargo clean` only when given `--clean` (`-Clean` in PowerShell).

## Exit tests (tests/cache_mgr.rs, temp dirs only, never the real ~/.killer)

- (i) an over-limit cache is pruned to at most the limit, oldest-used first;
- (ii) entries older than `max_age` are removed;
- (iii) an entry in use by the current process is kept even when old and over limit;
- (iv) a path outside the cache root is refused, and a symlink inside the root pointing outside
  is refused and its target survives;
- (v) `--dry-run` deletes nothing and lists the same set the real clean deletes;
- (vi) `auto = false` prunes nothing after a command.
