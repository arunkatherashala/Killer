# testkit

Tiny assertion helpers for Killer programs and tests. No dependencies.

## Use

Copy the `testkit` folder into your project, then:

```killer
import "testkit/testkit.killer"

tk_eq("arithmetic", 2 + 2, 4)
tk_true("non-empty list", len([1, 2]) > 0)
tk_contains("substring", "hello world", "world")

exit(tk_report())   # prints a summary; exit code = number of failures
```

Run it:

```sh
killer_super --run your_program.killer
```

## API

| Function | Checks |
|---|---|
| `tk_eq(name, got, want)` | `got == want` |
| `tk_true(name, cond)` | `cond` is truthy |
| `tk_contains(name, haystack, needle)` | `needle in haystack` |
| `tk_report()` | prints `passed / failed` + each failure; returns the failure count |

See `demo.killer` for a runnable example.

## Note

The tally lives in one shared dict (`tk`) because Killer functions cannot reassign a module-level
scalar (that would make a local, as in Python without `global`) but can mutate a shared object. This is
a good illustration of Killer's scoping for anyone writing their own library.
