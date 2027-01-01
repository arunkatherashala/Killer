# Killer language reference

Status: beta / pre-release (version as in `Cargo.toml`). This reference describes what the
interpreter actually does. Every `killer` example below is executed by `docs/check_examples.py`
(`# expect:` comments are the expected output, one line each), so the examples cannot drift from
the implementation. Anything that does not work is listed under [Known limitations](#known-limitations).

Run a program with `killer run file.killer` (the `killer` driver, see [Tooling](#tooling)) or
`killer_super file.killer --run`. Both use the same compiler and VM.

- [Values and types](#values-and-types)
- [Operators and precedence](#operators-and-precedence)
- [Big integers](#big-integers)
- [Comments](#comments)
- [Strings](#strings)
- [Lists, dicts and sets](#lists-dicts-and-sets)
- [Control flow](#control-flow)
- [Functions](#functions)
- [Classes](#classes)
- [Errors](#errors)
- [Generators](#generators)
- [Imports](#imports)
- [Async, channels and mutexes](#async-channels-and-mutexes)
- [HTTP servers and clients](#http-servers-and-clients)
- [Vectors, RAG and embeddings](#vectors-rag-and-embeddings)
- [Logging and environment](#logging-and-environment)
- [Packages](#packages)
- [Tests](#tests)
- [Tooling](#tooling)
- [Resource limits and capabilities](#resource-limits-and-capabilities)
- [Killer-specific values](#killer-specific-values)
- [Standard library](#standard-library)
- [Known limitations](#known-limitations)

## Values and types

Variables are created by assignment; there is no `let`/`var`. Blocks use braces and statements end
at the line break (semicolons are optional).

```killer
n = 42
pi_ish = 3.14
name = "killer"
ok = true
nothing = null
xs = [1, 2, 3]
d = {"a": 1}
s = set([1, 2, 2])
println(type(n))
println(type(pi_ish))
println(type(name))
println(type(ok))
println(type(nothing))
println(type(xs))
println(type(d))
println(type(s))
# expect: number
# expect: number
# expect: string
# expect: bool
# expect: null
# expect: array
# expect: dict
# expect: set
```

Integers and floats are both reported as `number`; integers print without a decimal point and
`10 / 5` is `2`, `10 / 4` is `2.5`. Hex literals (`0xFF`) are supported. Plain numbers are 64-bit
floats, exact for whole numbers up to 2^53. When `+`, `-`, `*` or `**` is applied to whole numbers and
the exact result reaches 2^53, Killer computes it exactly as a [big integer](#big-integers) instead
(`2 ** 100` has all 31 digits). Anything involving a fraction stays a float. An integer literal above
2^53 is read as a float before any arithmetic, so write it with an `n` suffix (`9007199254740993n`).

`type_of(x)` is the same as `type(x)`. Conversions: `str`, `int`, `float`, `bool`.

```killer
println(int(3.9))
println(float("2.5") + 1)
println(str(1) + str(true))
println(bool(0))
println(0xFF)
println(1 == 1.0)
# expect: 3
# expect: 3.5
# expect: 1true
# expect: false
# expect: 255
# expect: true
```

`null` is the absence of a value. `x ?? y` yields `y` when `x` is null and `x?.field` is null when
`x` is null.

```killer
x = null
println(x ?? 5)
println(x?.a)
# expect: 5
# expect: null
```

## Operators and precedence

From tightest to loosest:

| Level | Operators |
|-------|-----------|
| 1 | call `f(x)`, index `a[i]`, slice `a[i:j]`, member `a.b`, `a?.b` |
| 2 | unary `-`, `!`, `not` |
| 3 | `**` (right associative; binds tighter than unary minus on its left: `-2 ** 2` is `-4`) |
| 4 | `*`, `/`, `%` |
| 5 | `+`, `-` |
| 6 | `<<`, `>>` |
| 7 | `&`, `^`, `\|` |
| 8 | `<`, `<=`, `>`, `>=`, `==`, `!=`, `in` (comparisons chain: `1 < 2 < 3`) |
| 9 | `&&` / `and` |
| 10 | `\|\|` / `or` |
| 11 | `??` |
| 12 | `c ? a : b`, `a if c else b` |

```killer
println(2 + 3 * 4 - 6 / 2)
println(2 ** 10)
println(2 ** 3 ** 2)
println(-2 ** 2)
println(17 % 5)
println(true && false)
println(true || false)
println(not false)
println(1 < 2 < 3)
println(6 & 3)
println(6 | 3)
println(6 ^ 3)
println(1 << 4)
println(32 >> 2)
println(2 in [1, 2, 3])
x = 5
println(x > 2 ? "big" : "small")
println("big" if x > 2 else "small")
# expect: 11
# expect: 1024
# expect: 512
# expect: -4
# expect: 2
# expect: false
# expect: true
# expect: true
# expect: true
# expect: 2
# expect: 7
# expect: 5
# expect: 16
# expect: 8
# expect: true
# expect: big
# expect: big
```

Assignment forms: `=`, the compound operators `+=`, `-=`, `*=`, `/=`, `%=`, `**=`, `<<=`, `>>=`,
`&=`, `|=`, `^=`, `x++`, `x--`, and multiple assignment `a, b = 1, 2` (so `a, b = b, a` swaps).
`x op= e` means `x = x op (e)`; it works on variables, index targets (`a[i] <<= 1`, `d["k"] ^= 1`) and
fields (`this.n **= 2`), and an index containing a call (`a[next()] += 1`) is evaluated once. There is
no `//=`, because `//` starts a comment.

```killer
x = 10
x += 5
x -= 3
x *= 2
x /= 4
println(x)
a, b = 1, 2
a, b = b, a
println(a)
println(b)
i = 1
i++
println(i)
f = 1
f <<= 4
f >>= 1
f |= 1
f &= 7
f ^= 2
f **= 2
println(f)
a = [1, 2]
a[0] <<= 3
println(a)
# expect: 6
# expect: 2
# expect: 1
# expect: 2
# expect: 9
# expect: [8, 2]
```

Division by zero is a runtime error, not infinity:

```killer
try {
  x = 1 / 0
} catch e {
  println("caught")
}
# expect: caught
```

### Remainder: `%`, `rem`, `mod`, `divmod`

`%` is **floor modulo**, like Python, for numbers and bigints alike: the result has the sign of the
divisor, and `a == floor(a / b) * b + a % b`.

| Expression | Result |
|------------|--------|
| `-7 % 3` | `2` |
| `7 % -3` | `-2` |
| `-7 % -3` | `-1` |
| `5.5 % 2` | `1.5` |
| `-5.5 % 2` | `0.5` |

- `rem(a, b)` is the C-style truncated remainder (the sign of the dividend, like Rust `%` or C `fmod`):
  `rem(-7, 3)` is `-1`, `rem(7, -3)` is `1`. It accepts numbers and bigints.
- `mod(a, b)` is a function form of `%` (identical results). A function you define yourself with the name
  `mod` or `rem` takes precedence over the builtin.
- `divmod(a, b)` returns `[floor(a / b), a % b]`.
- A zero divisor is a catchable `Modulo by zero` error for `%`, `%=`, `rem` and `mod`.
- Floats follow Python: `5 % inf` is `5`, `-5 % inf` is `inf`, `inf % 3` is `NaN`. A zero result is always
  `0` (never `-0`).

```killer
println(-7 % 3)
println(7 % -3)
println(-7 % -3)
println(-5.5 % 2)
println(rem(-7, 3))
println(rem(7, -3))
println(mod(-7, 3))
println(divmod(-7, 3))
y = -10
y %= 7
println(y)
# expect: 2
# expect: -2
# expect: -1
# expect: 0.5
# expect: -1
# expect: 1
# expect: 2
# expect: [-3, 2]
# expect: 4
```

## Big integers

A literal with an `n` suffix (`123n`, `0xFFn`) or `big(x)` makes an arbitrary-precision integer, type
name `bigint`. `factorial(n)`, `powmod(base, exp, mod)`, `divmod(a, b)`, `idiv(a, b)`, `isqrt`,
`bit_length` and `gcd` accept them, and so do `abs`, `pow`, `sorted`, comparisons, `str`, f-strings and
JSON output. Nothing overflows: `2n ** 100` has 31 digits.

```killer
println(2n ** 100)
println(factorial(25))
println(big(2) ** 70 + 1)
println(123456789012345678901234567890n * 987654321n)
println(powmod(4, 13, 497))
println(divmod(17, 5))
println(idiv(7, 2))
println(type(5n))
println(0xFFn)
println(factorial(20) == 2432902008176640000)
println(sorted([3n, 1, 2n]))
println(json_stringify({"n": 2n ** 70}))
# expect: 1267650600228229401496703205376
# expect: 15511210043330985984000000
# expect: 1180591620717411303425
# expect: 121932631124828532112482853211126352690
# expect: 445
# expect: [3, 2]
# expect: 3
# expect: bigint
# expect: 255
# expect: true
# expect: [1, 2, 3]
# expect: {"n":1180591620717411303424}
```

Mixed arithmetic rules:

- `+ - * **` with a bigint and an integral number give an exact bigint.
- A bigint combined with a non-integral float gives a float (precision is lost).
- `a / b` is an exact bigint when `b` divides `a`, otherwise a float.
- `%`, `idiv` and `divmod` use **floor** semantics (like Python): `-7n % 3n` is `2`, and a plain Number
  `-7 % 3` is `2` too. `rem(a, b)` gives the truncated remainder.
- Truthiness is one rule everywhere (`if`, `while`, `not`, `&&`, `||`, ternary, `bool()`, `filter`, `all`,
  `any`): `0n` is falsy like `0`, as are `null`, `false`, `""`, `[]` and `{}`.
- `int(b)` of a bigint returns the bigint unchanged (like Python); `int("123...")` with more than 15
  digits and `json_parse` of such an integer also give a bigint. `float`, `str`, `abs`, `min`, `max`,
  `sum`, `round`, `sorted`, `range` (small values), `chr` (small values) accept bigints; `5n in [5]` and
  `[5].index_of(5n)` are true/0; a bigint dict key is its decimal string.
- A bigint equals and orders exactly against a number (`2n ** 64 == 18446744073709551616n`).
- `**` refuses absurd result sizes with an error; division by zero is a catchable error.

```killer
println(-7n % 3n)
println(-7 % 3)
println(6n / 2n)
println(7n % 3n)
println(2n ** 64 == 18446744073709551616n)
println(2n ** 64 > 1e19)
try {
  println(1n / 0n)
} catch e {
  println("caught")
}
# expect: 2
# expect: 2
# expect: 3
# expect: 1
# expect: true
# expect: true
# expect: caught
```

## Comments

Three comment styles exist: `#`, `//` and `--`, each running to the end of the line.

```killer
# hash comment
// slash comment
-- dash comment
x = 1 # trailing hash
y = 2 // trailing slash
z = 3 -- trailing dash
println(x + y + z)
# expect: 6
```

**`//` is always a comment, never integer division.** Because `x // 2` would silently become `x`, the
compiler rejects it: a `//` that follows an expression-ending token (a name, number, `)` or `]`) and is
followed by an operand (a number or `(`, a lowercase name glued to it, or a name already used earlier in
the program) is a compile error: "`//` starts a comment in Killer; use floor(a / b) for integer
division". `// some prose`, `//TODO`, full-line comments, strings and `@lang` blocks are unaffected.
Use `floor` (or `idiv(a, b)` for exact big-integer division):

```killer
println(floor(7 / 2))
# expect: 3
```

```killer
x = 7
y = x // 2
# expect-error: starts a comment in Killer
```

**`x--` is a mistake, not a decrement.** Killer has `x++`, but `--` starts a comment, so `i--` would silently
become `i` and a `while i > 0` loop would never end. A name, `)` or `]` with `--` glued to it and nothing after it
(except `;`) is a compile error: "-- starts a comment in Killer, so `x--` would do nothing; write x -= 1".
`x -= 1` is the way to decrement; `x -- note` (with a space) is still a comment.

**One-line blocks take `+=` and `++`.** `for s in xs { total += s }`, `while n < 3 { n++ }` and
`if a { n += 1 } else { n -= 1 }` work like their multi-line forms, nested one-line blocks included.

## Strings

Strings use `"..."` or `'...'`, support the escapes `\n \t \\ \"`, triple-quoted `"""..."""` for
multiple lines (a `"..."` string must end on the line it starts on: one left open is the parse error
"unterminated string literal" on the line where it started; use `"""..."""` or `\n` instead),
indexing and slicing (negative indexes count from the end), `+` and `*` (repetition), and iteration
over characters. `f"..."` interpolates `{expr}`; `k"..."` is the same
with Killer's own string type.

```killer
s = "hello"
println(len(s))
println(s[1])
println(s[-1])
println(s[1:3])
println(upper(s))
println("ab" * 3)
println("a" < "b")
println(f"n is {1 + 2}")
println(k"n is {1 + 2}")
println('single')
println("tab:\there")
println(len("""a
b"""))
for c in "abc" {
  println(c)
}
# expect: 5
# expect: e
# expect: o
# expect: el
# expect: HELLO
# expect: ababab
# expect: true
# expect: n is 3
# expect: n is 3
# expect: single
# expect: tab:	here
# expect: 3
# expect: a
# expect: b
# expect: c
```

Common functions: `split`, `join`, `replace`, `trim`, `upper`, `lower`, `starts_with`,
`ends_with`, `contains`, `index_of`, `pad_left`, `pad_right`, `ord`, `chr`, `reverse`, `repeat`.
`len` counts characters, not bytes. Calling a builtin as a method also works for some
(`"abc".upper()`), but the function form is the supported one.

```killer
parts = split("a,b,c", ",")
println(len(parts))
println(join(parts, "-"))
println(replace("a-b", "-", "+"))
println(trim("  x  "))
println(index_of("hello", "l"))
println(starts_with("hello", "he"))
println(contains("hello", "ell"))
println(pad_left("7", 3, "0"))
println(ord("a"))
println(chr(98))
println(reverse("abc"))
println(len("héllo"))
# expect: 3
# expect: a-b-c
# expect: a+b
# expect: x
# expect: 2
# expect: true
# expect: true
# expect: 007
# expect: 97
# expect: b
# expect: cba
# expect: 5
```

`"a" + 1` concatenates (the number is converted), so `"n" + 1` is `"n1"`.

## Lists, dicts and sets

Lists and dicts are shared references: assigning `b = a` makes both names refer to the same
object, and functions can mutate their arguments. Use `copy(x)` for a shallow copy.

```killer
a = [3, 1, 2]
push(a, 4)
println(len(a))
println(a[0])
println(a[-1])
println(a[1:3])
println(pop(a))
insert(a, 0, 9)
println(a)
println(sorted(a))
println(reverse(a))
println([1, 2] + [3])
println(sum([1, 2, 3]))
println(min(4, 2, 9))
println(max(4, 2, 9))
println(2 in [1, 2, 3])
println([x * x for x in range(4)])
println([x for x in range(8) if x % 2 == 0])
m = [[1, 2], [3, 4]]
println(m[1][0])
b = a
push(b, 100)
println(len(a))
# expect: 4
# expect: 3
# expect: 4
# expect: [1, 2]
# expect: 4
# expect: [9, 3, 1, 2]
# expect: [1, 2, 3, 9]
# expect: [2, 1, 3, 9]
# expect: [1, 2, 3]
# expect: 6
# expect: 2
# expect: 9
# expect: true
# expect: [0, 1, 4, 9]
# expect: [0, 2, 4, 6]
# expect: 3
# expect: 5
```

**Out-of-range reads give `null`, not an error.** `xs[5]` on a three-element list is `null`, and so is
`xs[-4]` (negative indexes count from the end); `d["missing"]` on a dict is `null` too. This is
deliberate and will stay. When a missing element must be told apart from a stored `null`, or you want a
default, use one of:

- a bounds check: `if i < len(xs) { ... }` (or `-len(xs) <= i < len(xs)` when `i` may be negative);
- `xs[i] ?? default` when the list never holds `null`;
- for dicts, `get(d, key, default)` or `key in d`.

```killer
xs = [1, 2, 3]
println(xs[5])
println(xs[-4])
println(xs[5] ?? "none")
i = 5
println(xs[i] if -len(xs) <= i < len(xs) else "none")
d = {"a": 1}
println(d["b"])
println(get(d, "b", 0))
println("b" in d)
# expect: null
# expect: null
# expect: none
# expect: none
# expect: null
# expect: 0
# expect: false
```

`sorted(list, key_fn)` takes an optional key function; `map`, `filter`, `reduce`, `zip`,
`enumerate`, `any`, `all` are functions, not methods.

```killer
fn neg(x) {
  return 0 - x
}
fn even(x) {
  return x % 2 == 0
}
fn add(a, b) {
  return a + b
}
println(sorted([1, 3, 2], neg))
println(map([1, 2, 3], neg))
println(filter([1, 2, 3, 4], even))
println(reduce([1, 2, 3, 4], add, 0))
println(zip([1, 2], [3, 4]))
for i, x in enumerate(["a", "b"]) {
  println(str(i) + x)
}
# expect: [3, 2, 1]
# expect: [-1, -2, -3]
# expect: [2, 4]
# expect: 10
# expect: [[1, 3], [2, 4]]
# expect: 0a
# expect: 1b
```

Dicts: string, number or bool keys; a missing key reads as `null`. Insertion order is preserved.
`keys(d)`, `values(d)` and `entries(d)` (a list of `[key, value]`) give lists; `delete(d, k)`
removes a key; `in` tests for a key. `for k in d` yields the keys and `for k, v in d` yields key and
value (it iterates the `[key, value]` pairs; any non-dict is iterated as before).

**Keys in a dict literal.** A bare identifier before the `:` is the *literal string* of that name:
`{name: "Alice"}` is the same as `{"name": "Alice"}`, even if a variable called `name` exists. To use
a variable's value (or any expression) as the key, wrap it in parentheses: `{(x): 1}` uses the value
of `x`, and `{(a + b): 1}` uses the computed sum. Quoted keys (`{"name": 1}`) always mean the literal
string. (In a dict *comprehension* like `{k: k * 2 for k in range(3)}` the key `k` is the loop
variable, as usual.)

```killer
d = {"a": 1}
d["b"] = 2
println(d["a"] + d["b"])
println(len(keys(d)))
println(d["zz"] == null)
println("a" in d)
println("z" in d)
println(values(d))
for e in entries(d) {
  println(e[0] + str(e[1]))
}
for k, v in d {
  println(k, v)
}
delete(d, "a")
println(len(keys(d)))
println({k: k * 2 for k in range(3)})
println({"x": {"y": 5}}["x"]["y"])
# expect: 3
# expect: 2
# expect: true
# expect: true
# expect: false
# expect: [1, 2]
# expect: a1
# expect: b2
# expect: a 1
# expect: b 2
# expect: 1
# expect: {0: 0, 1: 2, 2: 4}
# expect: 5
```

Sets are created with `set([...])` and are shared and mutable like lists. Operators and functions:
`|`/`set_union`, `&`/`set_intersection`, `set_difference`, `set_add`, `set_remove`, `set_has`,
`set_size`, `set_to_array`.

```killer
s = set([1, 2, 2, 3])
println(len(s))
set_add(s, 10)
println(set_has(s, 10))
println(set([1, 2]) | set([2, 3]))
println(set([1, 2]) & set([2, 3]))
# expect: 3
# expect: true
# expect: {1, 2, 3}
# expect: {2}
```

Tuples `(1, 2, 3)` are written like lists and indexed the same way. A function may return a list
and the caller unpacks it: `a, b = f()`.

## Control flow

The condition is not parenthesised and the body uses braces. A body may be on separate lines or on
the same line (`if c { stmt }`, also for `else`, `while`, `for` and `try`/`catch`): a brace after a
control header opens a block, never a dict literal. A dict literal may follow `in` (`for k, v in {"a": 1} {`, `if x in {"a": 1} {`). Named one-line definitions work too: `fn f(x) { return x }`, `class A { fn m() { return 1 } }`.

```killer
x = 7
if x < 5 {
  println("low")
} else if x < 10 {
  println("mid")
} else {
  println("high")
}
if x > 100 {
  println("huge")
} elif x > 5 {
  println("elif works")
}
i = 0
while i < 3 {
  i = i + 1
}
println(i)
if x > 5 { println("one line") } else { println("never") }
for n in range(2) { println(n) }
# expect: mid
# expect: elif works
# expect: 3
# expect: one line
# expect: 0
# expect: 1
```

Loops: `while`, `for x in iterable` (every iteration rebinds the loop variable, even when a variable of
that name already exists: after `i = 7`, `for i in range(2)` leaves `i == 1`; an empty loop leaves the old
value alone), `for k, v in dict`, `for i in range(...)`, C-style `for (i = 0; i < n; i++)`, and
`do { } while cond`. `break` and `continue` work in all of them. `range(n)`, `range(a, b)`,
`range(a, b, step)` build a list.

```killer
for i in range(0, 10, 3) {
  println(i)
}
t = 0
for (k = 0; k < 4; k++) {
  t = t + k
}
println(t)
n = 0
do {
  n = n + 1
} while n < 3
println(n)
for i in range(6) {
  if i == 1 {
    continue
  }
  if i == 4 {
    break
  }
  println(i)
}
# expect: 0
# expect: 3
# expect: 6
# expect: 9
# expect: 6
# expect: 3
# expect: 0
# expect: 2
# expect: 3
```

`match` compares a value against patterns with `=>`; `_` is the default. `switch` uses `case`
labels and runs only the matching case (no fall-through).

```killer
x = 2
match x {
  1 => println("one")
  2 => println("two")
  _ => println("other")
}
switch x {
  case 1:
    println("one")
  case 2:
    println("two")
}
# expect: two
# expect: two
```

`switch` never falls through: each `case` runs only its own body, so an empty `case 1:` body does
nothing (the compiler prints a warning when an empty case is followed by another label). To share one
body between values, list them together: `case 1, 2:`.

An `if / else if / else` chain that is the last statement of a function, with a bare expression ending
every branch, returns the value of the branch that ran (`kfn fib(n) { if n <= 1 { n } else { fib(n - 1) + fib(n - 2) } }`).
Without a final `else`, or anywhere else in a function, the values are discarded.

## Scope

Killer follows Python's rule. A plain assignment `x = ...` creates a variable for the whole function
(for the whole file at top level); blocks (`if`, `else`, `while`, `for`, `try`, `catch`) do not open a
scope for it:

```killer
ready = true
items = ["a", "b", "c"]
if ready {
  mode = "fast"
} else {
  mode = "slow"
}
println(mode)          // visible after the block

for item in items {
  last = item
}
println(last)          // the loop variable and `last` keep their final values
# expect: fast
# expect: c
```

- `let x = ...` is block-scoped: it shadows an outer `x` and is gone after the closing brace.
- A `for` loop variable (and a `let` in the loop body) is a fresh binding per iteration for closures;
  a plain assigned variable is one variable per call.
- Comprehension variables never overwrite an outer variable of the same name.
- Parameters are local; assigning a top-level variable inside a function needs `global x`.
- Reading a local variable that was not assigned on the path actually taken is an error ("a local variable
  was used before it was assigned"), as in Python; assign it on every path first, or set it to `null`
  explicitly. (A name that is not assigned anywhere in the function is "Undefined variable".)

## Functions

Functions are declared with `fn`. A function without `return` yields `null`. Parameters may have
defaults, there may be one variadic parameter `...xs` (a list), and calls may use keyword
arguments. Functions are values: store them in variables and dicts, pass them as arguments, and
use lambdas `fn(a) { ... }` or `(a) => expr`.

```killer
fn greet(name, greeting = "Hi") {
  return greeting + " " + name
}
println(greet("Sai"))
println(greet("Sai", "Yo"))
fn total(...xs) {
  t = 0
  for x in xs {
    t = t + x
  }
  return t
}
println(total(1, 2, 3))
fn sub(a, b) {
  return a - b
}
println(sub(b = 1, a = 10))
fn nothing() {
  x = 1
}
println(nothing())
f = fn(a) {
  return a * 3
}
println(f(4))
g = (a) => a * 3
println(g(5))
table = {"say": fn() {
  return "hi"
}}
println(table["say"]())
# expect: Hi Sai
# expect: Yo Sai
# expect: 6
# expect: 9
# expect: null
# expect: 12
# expect: 15
# expect: hi
```

Closures **share** the variables they capture. A local that a nested function assigns (or that the
enclosing function reassigns after the nested definition) lives in one cell for the whole call: every
closure created by that call, and the enclosing function itself, see the same variable. Loop variables
are captured per iteration (like JavaScript `let`): each closure created in a loop remembers its own
value. Assigning inside a function creates a local variable unless the name is declared `global`;
reading globals needs no declaration.

```killer
fn make() {
  n = 0
  fn inc() {
    n = n + 1
    return n
  }
  return inc
}
c = make()
println(c())
println(c())
total = 0
fn add_local(n) {
  total = total + n
}
add_local(5)
println(total)
fn counter() {
  n = 0
  fn inc() {
    n = n + 1
    return n
  }
  fn get() {
    return n
  }
  return [inc, get]
}
pair = counter()
pair[0]()
pair[0]()
println(pair[1]())
fns = []
for i in range(3) {
  push(fns, fn() {
    return i * 10
  })
}
println(fns[0](), fns[1](), fns[2]())
fn add_global(n) {
  global total
  total = total + n
}
add_global(5)
println(total)
# expect: 1
# expect: 2
# expect: 0
# expect: 2
# expect: 0 10 20
# expect: 5
```

Decorators wrap a function: `@loud` above `fn base` means `base = loud(base)`. Recursion works
(depth 50,000 is fine; the limit is 100,000 frames, see [Resource limits](#resource-limits-and-capabilities))
and self tail-calls run in constant stack depth. Parameters may carry
type annotations (`a: number`, `-> number`) which are checked at call time. The names are `number`,
`string`, `bool`, `array`, `dict`, `any`; Python-style `int`, `float`, `str`, `list` and `boolean` are accepted
as aliases (there is one number type, so `int` does not reject `1.5`).

```killer
fn loud(f) {
  fn wrapper(x) {
    return f(x) + 1
  }
  return wrapper
}
@loud
fn base(x) {
  return x * 2
}
println(base(5))
fn add(a: number, b: number) -> number {
  return a + b
}
println(add(1, 2))
fn depth(n) {
  if n == 0 {
    return 0
  }
  return 1 + depth(n - 1)
}
println(depth(5000))
# expect: 11
# expect: 3
# expect: 5000
```

Built-in functions are first-class values: `f = print`, `map(xs, str)`, `sorted(xs, abs)` work. A bare
builtin name compiles to a lookup that prefers a variable of that name and falls back to a callable
wrapper around the builtin. Every registered builtin qualifies, including the library ones (`vec_new`, `mock_embed`, `llm_embed_batch`,
`log_info`, `serve`, `chunk_text`, `isDir`, ...). The original core builtins have a fixed arity; every other
builtin value forwards the arguments actually passed (up to 6), and trailing `null` arguments count as
"not passed", so `f = log_info; f("x")` keeps the optional parameters at their defaults (an explicit trailing
`null` cannot be passed through such a value; wrap the call in a `fn` when you need one).

```killer
f = len
println(f([1, 2, 3]))
println(map(["a", "b"], upper))
println(reduce([1, 5, 2], max, 0))
say = println
say("hi")
# expect: 3
# expect: [A, B]
# expect: 5
# expect: hi
```

Beyond the basics, `format("{} is {:.2}", name, x)` fills `{}`, `{N}` and `{:.N}` placeholders,
`substr(s, start[, len])` slices by character count, `time_now()` is the current time as a number, and
`to_float`, `to_int`, `to_string`, `type_of`, `parse_int`, `parse_float` and the snake_case file names
(`file_read`, `file_write`, `file_append`, `file_exists`, `file_delete`) are aliases of the longer
builtins.

```killer
println(format("{} + {} = {}", 1, 2, 3))
println(format("{1} {0}", "a", "b"))
println(format("{:.3}", 2))
println(substr("hello", 1, 3))
println(to_float("2.5") + 1)
println(type(time_now()))
println(parse_int("42") + 1)
# expect: 1 + 2 = 3
# expect: b a
# expect: 2.000
# expect: ell
# expect: 3.5
# expect: number
# expect: 43
```

### Memoization: `@memo`, `@nomemo`

A function is **pure** when its result depends only on its arguments and it changes nothing outside its own
call: it reads no global or captured variable, calls only pure builtins (`len`, `str`, `sqrt`, `split`, ...;
never `print`, `random`, time, files, network) and other pure functions, makes no method call on an object,
and spawns, awaits and yields nothing. A pure function that calls itself at least twice (`fib`, grid paths,
partitions) has its results cached automatically, so the naive exponential version runs in polynomial
time. `@memo` before `fn` caches any pure function; `@nomemo` never caches one. Both are compiler
annotations, not decorators (a function named `memo` is not called). `@memo` on an impure function is
ignored: the cache never changes what a program prints.

Only calls whose arguments are all numbers, strings, booleans, `null` or big integers are cached (numbers by
bit pattern, so `0.0` and `-0.0` differ; `1` and `true` differ; a NaN argument is not cached), and only
results of those kinds are stored. A call that raises is never cached: the next call runs again. Each
function keeps at most 100,000 entries (`KILLER_MEMO_MAX_ENTRIES`) and all caches together at most 64 MB
(`KILLER_MEMO_MAX_MB`); `KILLER_MEMO=0` turns caching off. `memo_stats()` and `memo_stats("name")` return
the counters (`hits`, `misses`, `entries`, `memoized`), and `killer --explain-purity file.killer` prints the
verdict for every function with the reason for each impure one. Details: [PURITY_RULES.md](PURITY_RULES.md).

```killer
fn fib(n) {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
@memo
fn sq(x) {
  return x * x
}
@nomemo
fn slow(n) {
  if n < 2 {
    return n
  }
  return slow(n - 1) + slow(n - 2)
}
println(fib(30))
println(sq(9) + sq(9))
println(slow(15))
println(memo_stats("slow")["memoized"])
# expect: 832040
# expect: 162
# expect: 610
# expect: false
```

## Classes

```killer
class Animal {
  fn init(name) {
    this.name = name
  }
  fn speak() {
    return this.name + " makes a sound"
  }
}
a = new Animal("Rex")
println(a.speak())
println(a instanceof Animal)
println(a.missing)
# expect: Rex makes a sound
# expect: true
# expect: null
```

Instances are created with `new`, `init` is the constructor and `this` the receiver. Objects are
references. Inheritance uses `extends`; `super.method(...)` calls the parent version, including
`super.init(...)`.

```killer
class Animal {
  fn init(name) {
    this.name = name
  }
  fn speak() {
    return this.name + " makes a sound"
  }
}
class Dog extends Animal {
  fn init(name, breed) {
    super.init(name)
    this.breed = breed
  }
  fn speak() {
    return super.speak() + " loudly"
  }
  fn fetch() {
    return this.name + " fetches"
  }
}
d = new Dog("Rex", "lab")
println(d.speak())
println(d.fetch())
println(d.breed)
e = d
e.name = "Max"
println(d.name)
# expect: Rex makes a sound loudly
# expect: Rex fetches
# expect: lab
# expect: Max
```

`static fn` defines a method called on the class. Operator overloading uses dunder methods such as
`__add__`; `toString()` controls how `println` shows an object. Returning `this` allows chaining.

```killer
class V {
  fn init(x) {
    this.x = x
  }
  fn __add__(o) {
    return new V(this.x + o.x)
  }
  fn toString() {
    return "V(" + str(this.x) + ")"
  }
  static fn twice(v) {
    return v * 2
  }
  fn bump() {
    this.x = this.x + 1
    return this
  }
}
r = new V(1) + new V(2)
println(r.x)
println(r)
println(V.twice(4))
println(new V(0).bump().bump().x)
# expect: 3
# expect: V(3)
# expect: 8
# expect: 2
```

More dunder methods make objects behave like built-in values:

| Method | Used by |
|---|---|
| `__len__()` | `len(obj)` (also the truthiness fallback) |
| `__getitem__(i)` / `__setitem__(i, v)` | `obj[i]`, `obj[i] = v` for non-string keys; a string key reads or sets a field (a missing field on read goes to `__getitem__`) |
| `__contains__(x)` | `x in obj`, `x not in obj` |
| `__iter__()` | `for x in obj`, list comprehensions: returns a list, a generator, or an object with `__next__` |
| `__next__()` | the iterator protocol: return the next value, `throw "StopIteration"` when done |
| `__call__(...)` | `obj(args)`, and `map(xs, obj)` |
| `__bool__()` | `if obj`, `not obj`, `&&`, `||`, `bool(obj)`; else `__len__` decides; else an object is truthy |
| `__pow__(o)`, `__rpow__(o)` | `obj ** o`, `o ** obj` |
| `__neg__()`, `__mod__(o)`, `__str__()` | `-obj`, `obj % o`, `str(obj)` / `println(obj)` (same as `toString`) |

A class with only `__len__` and `__getitem__` is iterable too (the sequence protocol). The `__next__`
protocol is drained eagerly when the loop starts (an endless iterator fails after 10 million items; use a
generator for lazy sequences). Using an operation on an object whose class lacks the method is an error
that names the class and the missing method.

```killer
class Bag {
  fn init() {
    this.items = [10, 20, 30]
  }
  fn __len__() { return len(this.items) }
  fn __getitem__(i) { return this.items[i] }
  fn __setitem__(i, v) { this.items[i] = v }
  fn __contains__(x) { return x in this.items }
  fn __iter__() { return this.items }
  fn __call__(k) { return k * len(this.items) }
  fn __pow__(e) { return len(this.items) ** e }
  fn __neg__() { return "negated" }
  fn __mod__(m) { return len(this.items) % m }
  fn __bool__() { return len(this.items) > 3 }
}
b = new Bag()
b[1] = 25
println(len(b), b[1], 25 in b, 99 in b)
for x in b { println(x) }
println(b(2), b ** 2, -b, b % 2, bool(b))
if not b { println("small bag") }
# expect: 3 25 true false
# expect: 10
# expect: 25
# expect: 30
# expect: 6 9 negated 1 false
# expect: small bag
```

## Properties and `with`

A class can define a property with `get name() { ... }` and, optionally, `set name(v) { ... }`. Reading
`obj.name` with no field of that name runs the getter; assigning `obj.name = v` runs the setter (a real
field of the same name is read and written directly, so keep the stored value under another name such as
`_name`). Properties are inherited.

```killer
class Temp {
  fn init(c) {
    this._c = c
  }
  get celsius() {
    return this._c
  }
  set celsius(v) {
    if v < -273 {
      throw "below absolute zero"
    }
    this._c = v
  }
  get fahrenheit() {
    return this._c * 9 / 5 + 32
  }
}
t = new Temp(100)
println(t.celsius, t.fahrenheit)
t.celsius = 0
println(t.fahrenheit)
try {
  t.celsius = -300
} catch e {
  println(e)
}
# expect: 100 212
# expect: 32
# expect: below absolute zero
```

`with expr as name { body }` calls the value's `__enter__()` (its result becomes `name`; `as name` is
optional), runs the body, and always calls `__exit__(error)` afterwards: after the last statement, after
`return`, `break` or `continue`, and when the body throws (the error is passed to `__exit__` and then
re-thrown; `__exit__` cannot swallow it). One item per `with`; nest them for more.

```killer
class Res {
  fn init(n) {
    this.n = n
  }
  fn __enter__() {
    println("open " + this.n)
    return this
  }
  fn __exit__(err) {
    println("close " + this.n + " " + str(err))
  }
}
with new Res("a") as r {
  println("using " + r.n)
}
try {
  with new Res("b") as r {
    throw "boom"
  }
} catch e {
  println("caught " + e)
}
# expect: open a
# expect: using a
# expect: close a null
# expect: open b
# expect: close b boom
# expect: caught boom
```

### File objects: `open`

`open(path, mode)` returns a file object with `read()`, `readline()`, `readlines()`, `write(text)`,
`writelines(list)`, `flush()`, `close()` and a `closed` field, and it works with `with`. Modes: `"r"` read
(default; the file must exist), `"w"` write (truncates), `"a"` append. Text only: `"rb"`, `"wb"` and update
modes are errors. Reading a closed file, reading a write-only file or writing a read-only one is an error.
The library is written in Killer and is included automatically when a script calls `open(` and does not
define its own `open` or `File`. File access is subject to the same capability checks as `file_read` and
`file_write`.

```killer
with open("open_demo.txt", "w") as f {
  f.write("first\n")
  f.write("second\n")
}
with open("open_demo.txt") as f {
  println(trim(f.readline()))
  println(len(f.readlines()))
}
println(f.closed)
file_delete("open_demo.txt")
# expect: first
# expect: 1
# expect: true
```

## More syntax: spread, sets, enums, destructuring, labels, `const`, interfaces

**Spread.** `[...a, 3, ...b]` joins lists into a new list and `{...d, "k": 1}` merges dicts left to right (a
later key wins; it is `dict_merge(d, {"k": 1})`). Spreading something that is not a list (or dict) is an error.

**Set literals.** `{1, 2, 3}` is a set (items separated by commas, no colons); `{}` is still an empty dict.

**Enums.** `enum Color { RED, GREEN = 5, BLUE }` makes a dict, read as `Color.RED`. Members count up from 0 (or
from the last explicit number); a member may be given a string (`A = "a"`), after which the next member needs
its own value. A repeated member name is an error.

**Dict destructuring.** `{a, b: c} = d` reads `d["a"]` into `a` and `d["b"]` into `c`; a missing key gives `null`.

**Labeled loops.** `outer: for ... { ... break outer ... }` and `continue outer` leave or continue a loop from any
depth of inner `for` / `while` loops.

**`const`.** `const LIMIT = 10` declares a name that cannot be assigned again in its block (`=`, `+=`, `++` and a
second `const` of the same name are compile errors); a top-level constant is checked everywhere except inside a
function that has a local of that name (add `global LIMIT` in the function to check it too). The contents of a
constant list or dict can still change, as in JavaScript.

**Abstract methods and interfaces.** `abstract fn area()` (no body) defines a method that throws when called, so a
subclass must override it. `interface Shape { fn area() }` is a class whose bodiless methods throw; a method with a
body is a default. `class Square implements Shape { ... }` makes `Shape` the parent (one interface is used as the
parent; with an existing `extends`, the `implements` part is accepted but not enforced).

**Names.** Variable, function, class and key names may use any letters: `π`, `naïve`, `größe`, `名前`.

```killer
a = [1, 2]
println([0, ...a, 3])
println({...{"x": 1}, "y": 2}["y"])
println(len({1, 2, 2, 3}))

enum Level { LOW = 10, MID, HIGH = 50 }
println(Level.LOW, Level.MID, Level.HIGH)

{name, age: years} = {"name": "Ann", "age": 5}
println(name, years)

rows = [[1, 2], [3, 4], [5, 6]]
found = null
search: for r in rows {
  for c in r {
    if c == 4 {
      found = c
      break search
    }
  }
}
println(found)

const RATE = 3
println(RATE * 2)

interface Shape {
  fn area()
  fn describe() {
    return "area " + str(this.area())
  }
}
class Square implements Shape {
  fn init(s) {
    this.s = s
  }
  fn area() {
    return this.s * this.s
  }
}
println((new Square(3)).describe())
π = 3
println(π + 1)
# expect: [0, 1, 2, 3]
# expect: 2
# expect: 3
# expect: 10 11 50
# expect: Ann 5
# expect: 4
# expect: 6
# expect: area 9
# expect: 4
```

**List patterns in `match`.** `[]`, `[a]`, `[1, b]`, `[head, ...tail]` and nested `[a, [b, c]]` match a list of that
shape: a bare name binds, `_` ignores, anything else must be equal; `...rest` takes the remaining items (and needs at
least the items before it). A guard (`[h, ...t] if len(t) > 2`) can use the bound names. A non-list never matches.

**Labels on `do-while`.** `outer: do { ... } while cond` takes `break outer` and `continue outer` like any loop
(`continue` runs the condition test first).

**Files in a `for` loop.** `for line in open("notes.txt") { ... }` visits each line (the newline is kept).

```killer
fn shape(x) {
  match x {
    [] => { return "empty" }
    [h, ...t] => { return str(h) + " then " + str(len(t)) + " more" }
    _ => { return "not a list" }
  }
}
println(shape([]), shape([4, 5, 6]), shape(1))
# expect: empty 4 then 2 more not a list
```

### Fractions and complex numbers

`Fraction(n, d)` is an exact fraction kept in lowest terms (`Fraction("3/4")` also works) and `Complex(re, im)` a
complex number. Both support `+ - * /`, unary `-` and mixing with plain numbers (`2 * Fraction(1, 4)`);
`Fraction` also has `**` with a whole exponent, `== < >`, `.num`, `.den` and `.to_float()`; `Complex` has
`.re`, `.im`, `.abs()` and `.conj()`. The library is written in Killer and is included automatically when a
script calls `Fraction(` or `Complex(` and does not define its own.

```killer
println(Fraction(1, 3) + Fraction(1, 6))
println(2 * Fraction(1, 4), Fraction(2, 3) ** 3)
println(Complex(1, 2) * Complex(3, -1), Complex(3, 4).abs())
# expect: 1/2
# expect: 1/2 8/27
# expect: 5+5i 5
```

## Sockets: TCP, UDP and WebSocket

A socket is a whole number (a handle) returned by the opening call. Every call needs the network capability. Timeouts
are in milliseconds and 0 means wait forever. A receive that times out returns `null`; `sock_recv` returns `""` once
the peer has closed. Handles belong to the thread that opened them.

| Call | Does |
|---|---|
| `tcp_listen(addr)` | listen on `"host:port"` (port 0 picks a free one; `sock_addr(l)` tells which) |
| `tcp_accept(l[, ms])` | next connection, or `null` after `ms` |
| `tcp_connect(addr[, ms])` | connect (default 10000 ms) |
| `sock_send(s, text)` | send; returns the byte count |
| `sock_recv(s[, max, ms])` | up to `max` bytes (default 4096) |
| `sock_recv_line(s[, ms])` | one line without its newline; `null` at the end |
| `sock_addr(s)`, `sock_peer(s)` | local and remote address |
| `sock_close(s)` | close any socket |
| `udp_bind(addr)`, `udp_send(s, addr, text)` | UDP |
| `udp_recv(s[, max, ms])` | `{"data": ..., "from": "host:port"}` or `null` |
| `tls_listen(addr, cert_file, key_file)` | like `tcp_listen`, but connections are TLS (see below); checks the files first (and `openssl`, in a `--no-default-features` build) |
| `tls_accept(l[, ms])` | take a connection from a `tls_listen` listener (`tcp_accept` and `ws_accept` do the same on one); returns a socket for `sock_send` / `sock_recv` / `sock_recv_line` / `sock_close`, or `null` on timeout |
| `ws_connect("ws://host:port/path"[, opts])` | WebSocket client (`wss://` through TLS, see below) |
| `ws_accept(l[, ms])` | take a connection from a `tcp_listen` listener and do the WebSocket handshake |
| `ws_send(s, text)`, `ws_recv(s[, ms])` | text messages; `ws_recv` gives `null` on timeout or close; pings are answered |
| `ws_close(s)` | send a close frame and drop the socket |

```killer
l = tcp_listen("127.0.0.1:0")
c = tcp_connect(sock_addr(l))
s = tcp_accept(l)
sock_send(c, "hello\nworld")
println(sock_recv_line(s))
println(sock_recv(s, 100, 1000))
# expect: hello
# expect: world
```

## Patterns, private members, macros, `eval`

**Dict patterns in `match`.** `{name, age: years, "kind": "user"}` matches a dict that has all those keys: a bare
key binds a variable of that name, `key: name` binds `name`, `key: literal` must be equal, and a nested list or dict
pattern may follow the colon. Extra keys are ignored; a guard can use the bound names.

**Private members.** Inside a class, `private fn secret() { ... }` makes a method private and `private balance, pin`
makes the fields `this.balance` and `this.pin` private. They work everywhere inside that class's body (on `this`
and on other objects of the class) and are a compile error anywhere else, including subclasses.

**Macros.** `macro square(x) { x * x }` defines a text template and `square!(3 + 1)` expands it before the program
is compiled. An argument that is an expression is wrapped in parentheses (so that example is `(3 + 1) * (3 + 1)`);
an argument that is a statement (an assignment or a block) is pasted as it is, so `macro twice(s) { s` newline `s }`
can repeat code. Macros may use other macros (16 levels at most), and the text `name!(...)` inside a string is left alone.

Macros are **hygienic**. A name the macro body introduces itself (an assignment at the start of a statement, `let` /
`const`, a `for` variable, a `catch` variable, a `fn(...)` or `(a, b) =>` parameter) is renamed per expansion to a unique
name such as `_m3__tmp`, so it can neither overwrite nor read a caller variable of the same name, and two expansions in
one scope do not share it. Left alone: parameters (replaced by the argument text), names the body only reads (globals,
functions, classes, builtins), member names after `.`, dict keys, and string text; `{expr}` inside `f"..."` is renamed.
The consequence is that a macro cannot leave a result in a plain variable: `macro out() { result = 5 }` makes
`result` private. To capture a caller's variable on purpose, write `$name` in the body (the `$` is dropped):
`macro count_up() { $counter = $counter + 1 }`. Pass the variable as an argument instead when you can.
Limits: the rule is a text scan, not a full parse, so a name introduced only in a way it does not recognise (for
example `a, b = ...` or a single-parameter `x => ...` lambda) is not renamed; and names a macro defines with `fn name`
or `class` stay global.

**`eval` and `exec`.** `eval("1 + 2 * 3")` returns the value of one expression; `exec(code)` runs statements and
returns a dict of the names the code defined (variables assigned at column 0, functions, classes). Both take an
optional dict of variables (numbers, strings, lists, dicts) that the code can read: `eval("x * 2", {"x": 5})`. The
code runs in a fresh virtual machine, so it cannot see or change the caller's variables, and it runs under the
caller's capabilities: with files, network or processes denied by the sandbox, the evaluated code is denied too.
Nesting is limited to 8 levels; an error inside the text becomes an ordinary error with the message. Each evaluation
is also limited to 50 million instructions, 30 seconds of wall-clock time (shared by nested calls) and 256 MB of
memory, so an endless loop or a runaway allocation in the text ends with an error instead of hanging or exhausting
the caller. The memory cap is an ordinary catchable error (`eval(): memory limit exceeded (256 MB)`). Change it with
a third argument, `eval(code, vars, {"max_memory_mb": 64})`, or for the whole process with the environment variable
`KILLER_EVAL_MAX_MEMORY` (megabytes; the option wins). Allowed values are 1 to 2048 MB; anything else is an error. A
nested evaluation has its own cap but can never use more than what is left of the cap of the evaluation that started
it. The count is approximate (bytes the allocator hands out inside the evaluation, a growing list or string can
briefly use up to twice its size, threads the code starts are not counted).

The live-memory part of the cap is on in the Killer command-line programs (`killer`, `killer_super`, `killer-native`,
`killer-repl`). A program that embeds the library must either declare `killer_native::memcap::CountingAlloc` as its
`#[global_allocator]` or build the crate with the `mem-cap` Cargo feature (the library then declares it). Without
that, the live-memory check does not exist: there is no periodic live-bytes check at all, and only the explicit
checks before big allocations (string and list repeat and concatenation, `range`, padding), the 50 million
instruction limit and the 30 second time limit apply. Allocations that are not at a checked site, such as a loop that
pushes many small items, are then bounded only by the instruction and time limits. `killer_native::memcap::is_installed()`
tells which case a process is in.

> **Warning: never pass untrusted text to `eval` or `exec`.** The text is code and runs with every capability the
> caller has (files, network, processes, environment). Text that came from the network, a file, a user or an LLM
> must not be evaluated unless the whole script runs in a restricted sandbox. Passing data in through the `vars`
> dict is safe; building code by joining strings is not. The time, instruction and memory limits stop runaway
> loops and allocations, not malicious code.

```killer
class Account {
  private balance
  fn init(b) {
    this.balance = b
  }
  fn deposit(n) {
    this.balance = this.balance + n
    return this.balance
  }
}
macro square(x) { x * x }
println((new Account(10)).deposit(5))
println(square!(2 + 1))
println(eval("x * 2 + 1", {"x": 4}))
user = {"kind": "user", "name": "Ann"}
match user {
  {"kind": "user", name} => { println("hello " + name) }
  _ => { println("other") }
}
# expect: 15
# expect: 9
# expect: 9
# expect: hello Ann
```

## Matrices

`Matrix([[1, 2], [3, 4]])`, `matrix_zeros(rows[, cols])` and `matrix_identity(n)` make matrices (a library written in
Killer, included when a script uses those names and defines no `Matrix`). Operators: `+ -` with a matrix or a
number, `*` (matrix product, or scalar), unary `-`, `==`. Indexing: `m[i][j]`. Methods: `rows`, `cols`, `get(i, j)`,
`set(i, j, v)`, `row(i)`, `col(j)`, `transpose()`, `trace()`, `det()`, `inverse()`, `solve(b)` (a list or a
one-column matrix), `map(f)`, `sum()`, `to_list()` and `close(other, eps)` (use it to compare the float results of
`inverse()`). A wrong size or a singular matrix is an error.

```killer
a = Matrix([[2, 1], [1, 3]])
println(a * matrix_identity(2) == a, a.det(), a.transpose())
println(a.solve([3, 5]))
# expect: true 5 [[2, 1], [1, 3]]
# expect: [0.8, 1.4]
```

## SQL database

`sql_open(path)` opens a database file (created when missing, saved after every change; `":memory:"` keeps it in
memory) and returns a handle. `sql_exec(db, sql[, params])` runs CREATE TABLE, DROP TABLE, INSERT, UPDATE or DELETE
and returns the number of rows changed; `sql_query(db, sql[, params])` runs a SELECT and returns a list of dicts;
`sql_close(db)` closes it. `?` marks a parameter taken from the list (use parameters, never text pasting).

Supported SQL: `CREATE TABLE [IF NOT EXISTS] t (col type, ...)`, `DROP TABLE [IF EXISTS] t`,
`INSERT INTO t [(cols)] VALUES (...), (...)` or `INSERT INTO t [(cols)] SELECT ...`,
`UPDATE t SET c = expr, ... [WHERE ...]`, `DELETE FROM t [WHERE ...]`, and

```text
SELECT [DISTINCT] item, ... FROM source [[INNER | LEFT [OUTER] | CROSS] JOIN source [ON cond] | , source] ...
  [WHERE cond] [GROUP BY expr, ...] [HAVING cond] [ORDER BY expr [ASC | DESC], ...] [LIMIT n [OFFSET m]]
```

An item is `*`, `t.*` or `expr [AS name]`. A source is `table [AS] alias` or `(SELECT ...) [AS] alias`. Columns may be
written `alias.col`; a bare name that exists in two joined tables is an "ambiguous column" error, and an unknown table,
alias or column is an error that lists what exists. `SELECT *` over a join names two columns with the same name
`alias.col` so that neither is lost in the result dict. ORDER BY and GROUP BY accept output aliases and 1-based
positions; HAVING and WHERE accept aliases too.

Subqueries: `x [NOT] IN (SELECT ...)`, `EXISTS (SELECT ...)`, a scalar `(SELECT ...)` anywhere a value goes (first row,
first column; null when empty), and `FROM (SELECT ...) alias`. Subqueries may refer to columns of the enclosing query
(correlated); they are checked for unknown columns when they run, so a typo inside one is only reported once the outer
query has a row to run it on. `UPDATE` and `DELETE` conditions may use subqueries.

Expressions: numbers, `'strings'` (`''` is a quote), `NULL`, columns, `?`, `+ - * / %`, `= != <> < <= > >=`,
`AND OR NOT` (three-valued, as in SQL), `IS [NOT] NULL`, `[NOT] LIKE` (`%` and `_`), `[NOT] IN (...)`,
`[NOT] BETWEEN a AND b`, `CASE [x] WHEN ... THEN ... [ELSE ...] END`, aggregates `COUNT(*)`, `COUNT/SUM/AVG/MIN/MAX([DISTINCT] x)`,
and the functions `COALESCE IFNULL NULLIF ABS ROUND UPPER LOWER LENGTH SUBSTR`. Differences from SQLite worth knowing:
numbers are all floating point (so `7 / 2` is `3.5`, not `3`), division by zero is an error rather than null, column
types are accepted but not enforced, and a bare column next to an aggregate takes its value from the group's first
row. Not supported: RIGHT and FULL joins (swap the tables and use LEFT), `JOIN ... USING`, `UNION`, window functions,
indexes, transactions, more than one statement per call. Opening a file needs the file capabilities. The file format
is unchanged, so databases written by earlier versions open as before.

```killer
db = sql_open(":memory:")
sql_exec(db, "CREATE TABLE users (id INTEGER, name TEXT, age INTEGER)")
sql_exec(db, "CREATE TABLE orders (user_id INTEGER, total REAL)")
sql_exec(db, "INSERT INTO users VALUES (1, 'Ann', 30), (2, 'Bo', 20), (3, 'Cy', 41)")
sql_exec(db, "INSERT INTO orders VALUES (?, ?), (?, ?), (?, ?)", [1, 9.5, 1, 20, 2, 5])
q = "SELECT u.name, COUNT(o.total) AS n, SUM(o.total) AS spent FROM users u LEFT JOIN orders o ON o.user_id = u.id GROUP BY u.name HAVING n >= 0 ORDER BY spent DESC, u.name"
for r in sql_query(db, q) {
  println(r["name"], r["n"], r["spent"])
}
for r in sql_query(db, "SELECT name FROM users WHERE id IN (SELECT user_id FROM orders WHERE total > ?) ORDER BY name", [6]) {
  println(r["name"])
}
println(sql_query(db, "SELECT COUNT(*) AS n, AVG(age) AS mean FROM users")[0]["mean"])
# expect: Ann 2 29.5
# expect: Bo 1 5
# expect: Cy 0 null
# expect: Ann
# expect: 30.333333333333332
```

## PostgreSQL client

`pg_connect(url_or_dict[, opts])` connects to a PostgreSQL server (frontend/backend protocol 3) and returns a handle.
The URL form is `postgres://user:password@host:port/database` (or `postgresql://`; user, password and database are
percent-decoded; URL parameters `sslmode`, `application_name`, `connect_timeout` in seconds). The dict form has
`host` (default `localhost`), `port` (5432), `user` (required), `password`, `database` (default: the user name).
Options, in the dict or in `opts`: `allow_md5`, `allow_cleartext` (both false), `connect_timeout_ms` (10000),
`timeout_ms` (30000; a deadline for each whole call, the login or one query with all its rows; 0 waits forever),
`application_name`, `sslmode`.

`pg_query(conn, sql[, params])` returns `{"columns": [...], "rows": [...], "command": "SELECT 2", "row_count": 2}`.
Each row is a dict from column name to the value **as text** (`null` for SQL NULL; convert with `int()` / `float()`);
two columns with the same name keep the last value in the row dict (the `columns` list keeps both; use `AS`).
Without `params` the simple query protocol runs the text (several `;`-separated statements are allowed and the
result of the last one is returned). With `params` (a list of strings, numbers, booleans or null) the extended
protocol binds `$1`, `$2`, ... as text, so a value is never parsed as SQL. `pg_exec(conn, sql[, params])` returns the
affected row count from the command tag (`UPDATE 3` gives 3; `BEGIN`, `COMMIT` and DDL give 0). Transactions are
plain statements: `pg_exec(c, "BEGIN")` ... `pg_exec(c, "COMMIT")`. `pg_close(conn)` sends Terminate and closes.

```text
c = pg_connect("postgres://app:secret@127.0.0.1:5432/shop")
pg_exec(c, "BEGIN")
n = pg_exec(c, "UPDATE items SET stock = stock - 1 WHERE id = $1", [42])
r = pg_query(c, "SELECT id, name FROM items WHERE name LIKE $1", ["pen%"])
pg_exec(c, "COMMIT")
for row in r["rows"] { println(row["id"], row["name"]) }
try { pg_query(c, "SELECT * FROM nope") } catch e { println(e) }   # ...ERROR: relation "nope" does not exist (SQLSTATE 42P01)
pg_close(c)
```

Authentication is SCRAM-SHA-256 with the server's signature checked (a server that skips its proof is refused;
an iteration count above 1,000,000 is refused, PostgreSQL's default is 4096).
MD5 (weak) and cleartext passwords are refused unless `allow_md5` / `allow_cleartext` is set; `trust` needs no
password. The password is used as its UTF-8 bytes without SASLprep normalization (ASCII passwords are unaffected).
A server error is a catchable error containing the severity, message, SQLSTATE, detail and hint; the connection stays
usable. A protocol problem (malformed or oversized message, the server hanging up, a timeout) breaks the connection:
later calls on it fail until `pg_close`. One server message may be at most 64 MiB, one result at most 256 MiB of estimated memory (values, overhead, and
the column names that every row dict repeats), and the column names of one result at most 256 KiB in total.
**There is no TLS**: `sslmode=require`, `verify-ca` and `verify-full` are an error; use a local TLS proxy (stunnel,
pgbouncer, an SSH tunnel) for a server across a network, and plaintext only on trusted networks. Not supported:
COPY, LISTEN/NOTIFY delivery, binary results, cancel requests, prepared statement reuse. Every call needs the network
capability; handles belong to the thread that opened them.

## Spark SQL client

Spark is a cluster, so Killer is a client of its REST front ends. `spark_open(address[, opts])`, `spark_sql(s, sql[, params])`,
`spark_close(s)` and `spark_tables(s[, db])` are a library written in Killer (`src/std/spark.killer`, included when a script
calls them and defines no `spark_open`). They use `http_request`, so every call needs the network capability and
the SSRF guard applies: a loopback or private-network host needs `"allow_private": true`.

**Addresses.** `databricks://host[:port]` is the Databricks SQL Statement Execution API 2.0 over https
(`databricks+http://` for plain http, for tests); `livy://host:8998[/path]` is Apache Livy over http (`livys://` for
https). Spark Connect (`sc://`, gRPC) and the Thrift / JDBC server are **not supported**.

```killer skip
s = spark_open("databricks://adb-123.azuredatabricks.net", {"token": "dapi...", "warehouse_id": "abc123", "catalog": "main"})
rows = spark_sql(s, "SELECT id, name FROM users WHERE age > :min", {"min": 21})
for r in rows { println(r["id"], r["name"]) }
spark_close(s)

s = spark_open("livy://spark-gateway:8998", {"auth": "Bearer ...", "conf": {"spark.executor.memory": "2g"}, "allow_private": true})
println(spark_tables(s))
spark_close(s)
```

**Results.** `spark_sql` returns an array of dicts with the columns in query order (a repeated column name becomes `name_2`,
`name_3`, ...). Cells of type BYTE, SHORT, INT, LONG, FLOAT, DOUBLE and DECIMAL become numbers (a LONG beyond 2^53 is an
exact big integer; a DECIMAL is a double, so very wide decimals lose digits), BOOLEAN a bool, SQL NULL `null`; DATE,
TIMESTAMP, STRING, BINARY, ARRAY, MAP, STRUCT and the rest stay text. A statement with no result (DDL) gives `[]`.
Databricks results are inline JSON, read chunk by chunk (up to 25 MiB per statement, a server limit); EXTERNAL_LINKS,
ARROW_STREAM and CSV results are not used.

**Parameters.** Databricks takes a dict of named parameters for `:name` markers (strings, numbers, bools, `null`); they are
sent as typed parameters and never pasted into the SQL. Positional `?` markers are not supported by the API, and Livy
has no binding at all: `params` is rejected with an error instead of being concatenated.

**Options.** Common: `timeout` (seconds per HTTP call, 30), `max_wait` (seconds one statement may take, 300; then the
statement is cancelled and the call throws), `poll_ms` (500), `headers`, `allow_private`, `insecure`. Databricks: `token`
and `warehouse_id` (required), `catalog`, `schema`, `wait` (the server-side wait of the first call, 0 or 5-50 seconds,
default 10). Livy: `auth` (a full Authorization value) or `token` (Bearer), `conf` (Spark settings), `user` (proxyUser),
`name`, `start_timeout` (seconds until the new session is idle, 300). Unknown options are an error. `spark_open` on Livy
creates a `kind: "sql"` session and waits for it to be idle; `spark_close` deletes it (Databricks keeps no state, so
`spark_open` does not contact the server and `spark_close` only marks the handle closed). A started Livy session that
fails to start or does not become idle is deleted before the error is thrown.

**Errors** are plain text starting with the function name and carry the server's own message: `spark_sql: statement failed
[BAD_REQUEST, SQLSTATE 42P01]: ...`, `spark_sql: server answered HTTP 401 UNAUTHENTICATED: ... (check the token or
credentials)`, `spark_sql: timed out after 300 s waiting for statement ...; cancel requested`, `malformed JSON in the reply`.
Polling `GET` calls are retried twice on connection errors and 5xx answers; `POST` calls (which start work) never are.

**Status.** Written from the published API documentation (Databricks Statement Execution API, Apache Livy REST API) and
tested only against a scripted fake server (`tests/spark_client.rs`). It has **never been run against a real Databricks
workspace or Livy server**.

## Windows (GUI) and the step debugger

**Browser windows.** The browser is the window. `gui_show(title, body_html, handlers, opts)` serves the page on a free local
port, opens it with `gui_open`, and handles events until the page calls `quit()`. In the page, `send(name, data)`
posts JSON to `handlers[name]` and returns a promise with the handler's result. `gui_open(target)` opens any
`http(s)://` address or existing file in the default browser (it needs the process-spawn capability). Options:
`"open": false` (do not start a browser), `"port"`, `"max_requests"`, `"max_seconds"` (default 3600).

**Native widgets.** `win = window(title, width = 400, height = 300)` makes a real window; `win.label(text[, name])`,
`win.button(text, handler[, name])`, `win.input(name[, text])`, `win.checkbox(name[, text, handler])`,
`win.list(name, items[, handler])` and `win.combo(name, items[, handler])` stack widgets from the top. A widget is
addressed by its name (for a label or button that is its text unless a name is given). `win.get(name)` reads text,
a bool (checkbox) or the selected item or `null` (list, combo); `win.set(name, value)` writes; `win.set_items(name,
items)` replaces list items; `win.on(name, handler)` sets a handler later; `win.on_close(f)` runs when the window
ends. A handler receives the window. `win.run([max_seconds])` is the blocking event loop (it returns the number of
events handled when the window is closed by the user or by `win.close()`); handlers run on the VM thread, so a long
one freezes the window. `message_box(title, text[, "ok" | "okcancel" | "yesno"])` returns `"ok"`, `"cancel"`, `"yes"`
or `"no"`. Creating a window or a message box needs the process-spawn capability, like `gui_open`.

On Windows the widgets are real Win32 controls (declared with `extern "system"`, no crate). On other systems, or with
`KILLER_GUI_HEADLESS=1`, the same API runs on an in-memory model with no screen: `win.simulate_click(name[, item])`
acts as a click (a checkbox toggles; a list or combo selects `item`), `run()` returns when the queued events are used
up, and `message_box` answers `"ok"` / `"yes"` at once. Without a display and without the variable, other systems get an
error that points to `gui_show`. `KILLER_GUI_HIDDEN=1` creates real windows without showing them (used by the tests).
`gui_win_mode()` returns `"win32"` or `"headless"`.

```killer
win = window("Counter", 320, 240)
count = [0]
win.label("Count: 0", "shown")
win.button("Add", fn(w) {
  count[0] = count[0] + 1
  w.set("shown", "Count: " + str(count[0]))
}, "add")
win.button("Quit", fn(w) { w.close() }, "quit")
win.simulate_click("add")
win.simulate_click("add")
win.simulate_click("quit")
win.run()
println(win.get("shown"))
# expect: Count: 2
```

**Debugger.** `killer debug script.killer [--break LINE]...` stops at the first line and reads commands from standard
input: `s` step into, `n` next (step over), `f` finish the function, `c` continue, `b N` / `d N` / `bl` breakpoints,
`l [N]` list source, `bt` call stack, `locals`, `globals`, `p NAME`, `q` quit. `locals` shows the frame slots of
the current call by their source names (parameters, also of anonymous `fn(..)`, the read-only variables a closure
captured, locals), from the debug info the compiler keeps; only compiler temporaries show as `slot N`.
Callbacks run by builtins (`map`, `filter`, `reduce`, `sort`, ...) are ordinary calls: a breakpoint in one stops at
every call, `n` on the line that calls the builtin does not enter the callback, and `f` inside it returns to that
line. Returning from a call into the rest of the calling line does not fire that line's breakpoint again.

## TLS (`wss://`) and WebAssembly

**TLS client.** `tcp_connect_tls("host:port"[, {"ca_file": path}])` opens a TLS connection and returns an ordinary
TCP handle (`sock_send`, `sock_recv`, `sock_recv_line`, `sock_close` work as before), and `ws_connect("wss://host/path"[,
opts])` is a secure WebSocket. In the default build the connection is made in-process through rustls: it checks the
certificate chain against the Mozilla roots compiled into Killer (plus the extra CA file in `ca_file`; the OS store is
not used) and checks that the certificate matches the host name. A `--no-default-features` build uses the system
`openssl s_client` instead, which must be on the PATH and checks against the system trust store (or `ca_file`). A server that fails the check is dropped, so the first receive sees the
connection closed; `tls_error(socket)` returns why (with `openssl`, what it said, for example `verify error:num=18:self-signed
certificate`). The HTTP client
(`http_get` and friends) already handles `https://` (in-process through rustls; through `curl` with `KILLER_HTTP_CURL=1`).

**TLS server.** `tls_listen("host:port", "cert.pem", "key.pem")` returns a listener (use port 0 and `sock_addr` for a free
port); `tls_accept(listener[, ms])` returns an ordinary socket handle for each client, so `sock_send`, `sock_recv`,
`sock_recv_line`, `sock_peer` and `sock_close` work as for any TCP connection (`tls_error(socket)` reports what
`openssl` said about a failed handshake). `ws_accept` on a TLS listener gives a `wss://` server. The certificate and key
are PEM files (the key unencrypted); `tls_listen` checks that `openssl` is installed, that both files exist and parse,
and that the key belongs to the certificate, and raises a clear error otherwise. The default build terminates TLS
in-process through rustls (no helper processes; PEM chain plus PKCS#8, RSA or EC key). The rest of this paragraph
describes the `--no-default-features` build. Design: every accepted connection starts
one TLS helper child on a private loopback port (`openssl s_server -naccept 1`; on Windows a short PowerShell script using
.NET `SslStream`, because the Windows build of `openssl s_server` was found to ignore the network while its piped stdin is
idle; `openssl` turns the PEM files into a PKCS#12 bundle once per certificate and key file pair (kept in the process
until either file changes), which is written to a one-off file per connection that the script deletes once loaded; the script listens on
a port of its own choice and reports it on stderr once it listens, so the bridge never connects too early or to a port
something else took, and a script that gets no connection within 120 s exits), and a bridge thread
copies the encrypted bytes between the client and that child while the plain text goes through the child's pipes. The handshake runs in the background, so
`tls_accept` returns at once and the first read waits for it; a client that fails the handshake only loses its own
connection. `sock_close` lets `openssl` flush pending output (up to 20 s, normally a few milliseconds) before it is stopped, so a reply sent right before
closing arrives complete; the bridge only half-closes towards the client and waits for the client's own close (up to 10 s), because closing a socket that still has unread data sends a reset that discards the reply, and `serve` waits (up to 15 s) for TLS connections still delivering a reply before it returns, so the last of `max_requests` is answered completely. Limits: each connection costs one `openssl` process (on Windows one PowerShell process, which takes
about half a second to start on an idle machine and has been seen to take more than 15 s under heavy load) plus a few
threads (fine for tens of clients, not thousands; use the default rustls build for more); no client certificates, ALPN or session resumption; `sock_addr` of a TLS connection is
`"(tls)"`.

**HTTPS.** `serve(port, handler, {"tls": {"cert": "cert.pem", "key": "key.pem"}})` serves HTTPS. A TLS front on
`host:port` forwards the decrypted requests to a private plain listener on 127.0.0.1 that the usual accept loop
serves; requests run on the worker pool as for plain HTTP, and TLS handshakes of waiting clients run in parallel. Handlers
see the same request dict (the client address is not available), and `max_requests`, `idle_timeout` and
`server_stop()` work unchanged. The internal loopback port accepts plain HTTP from other local processes.

**WebAssembly.** `killer wasm script.killer [-o out.wasm]` compiles the functions of a script to a small
WebAssembly module that runs in a browser, Node or `wasmtime`. The script may contain only `fn` definitions and
`const NAME = number`; every function is exported under its own name and may call the others (recursion too).
Inside a function you can use:

- numbers and `true` / `false` (1 / 0), parameters, local variables, constants
- `+ - * / %` (floor modulo, as in the VM), unary `-`, `== != < <= > >=`, `&& || !` (short-circuit)
- strings: literals (`"..."` or `'...'`, ASCII only), `a + b` (concatenation), `==` / `!=`, `len(s)`, `s[i]` (a
  one-character string, a negative index counts from the end), `for c in s`
- lists of numbers: `[1, 2, 3]`, `xs[i]`, `xs[i] = e`, `xs[i] += e`, `len(xs)`, `push(xs, n)`, `for x in xs`
- `x = e`, `x += e` (also `-= *= /=`), `x++`, `x--`
- `if` / `else if` / `else`, `while`, `for i in range(n)` / `range(a, b)`, `break`, `continue`, `return`
- the math functions `sqrt abs floor ceil trunc min max`

Types are worked out by the compiler: a parameter is a string or a list when the body or a caller uses it as one
(`s + "x"`, `xs[0] = 1`, `push(xs, 1)`, `for x in xs`, passing it to a function that needs one), and anything with no
clue is a number. You can also write them: `fn f(name: string, scores: array) -> string` (`number`, `string` and
`array`, plus the aliases `int float bool str list`), which is needed for `len(x)` and `for c in x` when nothing
else says what `x` is. A variable has one type for the whole function. Everything else (dicts, sets, lambdas, other
builtins such as `str()` or `upper()`, number-to-text conversion, lists of strings or lists, non-ASCII text) is an
error that names the line.

A module that uses only numbers has no memory and no imports. One that uses strings or lists has one linear memory
(exported as `memory`) and a bump allocator that never frees, so it suits short calls, not long-running loops that
build text. A string value is an `i32` pointer `p` to `[length: u32][bytes]` (the text starts at `p + 4`); a list is an
`i32` pointer to `[length: u32][capacity: u32][data pointer: u32]` whose elements are `f64`. The host builds and reads
them through the exported helpers `killer_str_new(len)` (allocates a string and sets its length; you write the bytes at
`p + 4`), `killer_str_len(p)`, `killer_list_new()`, `killer_list_push(p, x)`, `killer_list_len(p)`,
`killer_list_get(p, i)`, `killer_list_set(p, i, x)` and `killer_alloc(bytes)`.

```js
// Node or a browser: const { instance } = await WebAssembly.instantiate(bytes);
const { memory, greet, squares, killer_str_new, killer_list_len, killer_list_get } = instance.exports;
function toStr(text) {              // JS string -> wasm string
  const b = new TextEncoder().encode(text);
  const p = killer_str_new(b.length);
  new Uint8Array(memory.buffer, p + 4, b.length).set(b);
  return p;
}
function fromStr(p) {               // wasm string -> JS string
  const n = new Uint32Array(memory.buffer, p, 1)[0];
  return new TextDecoder().decode(new Uint8Array(memory.buffer, p + 4, n));
}
function fromList(p) {              // wasm list -> JS array
  return Array.from({ length: killer_list_len(p) }, (_, i) => killer_list_get(p, i));
}
console.log(fromStr(greet(toStr("Ada"))));   // Hello, Ada!
console.log(fromList(squares(5)));           // [0, 1, 4, 9, 16]
```

Differences from the VM: an index outside a string or list traps (the VM gives `null`); dividing by zero gives
infinity or NaN instead of an error; text is counted in bytes, so only ASCII strings behave the same; `for x in xs`
reads the length once before the loop; a function that ends without `return` gives 0, an empty string or an empty
list according to its type; the allocator traps when the memory cannot grow. Re-fetch `memory.buffer` after any call
(growing the memory replaces it). Function names `memory` and `killer_*` are reserved in such modules.

```text
$ killer wasm text.killer -o text.wasm
wrote text.wasm (911 bytes)
  export greet(name: string) -> string
  export squares(n: number) -> list
  memory + host helpers: killer_alloc killer_str_new killer_str_len killer_list_new killer_list_len killer_list_get killer_list_set killer_list_push
```

## Errors

`throw` any value; `try { } catch e { }` binds it; `finally` runs on **every** exit of its `try`: normal
end, caught or uncaught error, `return` (the value is computed before `finally` runs), `break` and
`continue`. A `return` or `throw` inside `finally` overrides the pending one. Runtime errors (division
by zero, bad index, calling an undefined function) are also catchable. An uncaught error prints
`ERROR: ...` with the file and line to stderr and exits non-zero.

```killer
try {
  throw "boom"
} catch e {
  println("caught " + str(e))
}
try {
  throw {"code": 42}
} catch e {
  println(e["code"])
}
try {
  println("a")
} finally {
  println("b")
}
try {
  throw "x"
} catch e {
  println("c")
} finally {
  println("f")
}
fn bad() {
  throw "deep"
}
fn mid() {
  bad()
}
try {
  mid()
} catch e {
  println("got " + str(e))
}
assert(1 == 1)
println("ok")
fn f() {
  try {
    return "from try"
  } finally {
    println("cleanup")
  }
}
println(f())
for j in range(3) {
  try {
    if j == 1 {
      continue
    }
    println("body", j)
  } finally {
    println("fin", j)
  }
}
# expect: caught boom
# expect: 42
# expect: a
# expect: b
# expect: c
# expect: f
# expect: got deep
# expect: ok
# expect: cleanup
# expect: from try
# expect: body 0
# expect: fin 0
# expect: fin 1
# expect: body 2
# expect: fin 2
```

An uncaught error carries the line number:

```killer
println("before")
println(never_defined)
# expect-error: main.killer:2
```

## Generators

A function containing `yield` is a generator. It is lazy: values are produced one at a time as the
`for` loop asks for them, so infinite generators work when the loop `break`s.

```killer
fn gen() {
  yield 1
  yield 2
}
for x in gen() {
  println(x)
}
fn naturals() {
  n = 0
  while true {
    yield n
    n = n + 1
  }
}
for x in naturals() {
  if x > 2 {
    break
  }
  println(x)
}
# expect: 1
# expect: 2
# expect: 0
# expect: 1
# expect: 2
```

## Imports

`import "file.killer"` includes another file at compile time and makes its top-level functions,
classes and variables available, as if its text had been written at that place (error lines still
point into the imported file). Paths are relative to the importing file; a file is included once, so
repeated or circular imports are skipped. `import name` (bare) and `import "name/sub.killer"` also
resolve through installed packages (see [Packages](#packages)). An import that cannot be found is a
compile error that lists the places searched.

```killer
# file: helper.killer
fn helper_add(a, b) {
  return a + b
}
```

```killer
import "helper.killer"
println(helper_add(2, 3))
# expect: 5
```

## Async, channels and mutexes

`async fn` declares an asynchronous function and `await` waits for its result. `spawn f()` starts a
function concurrently and returns a handle that `await` accepts. The functional forms are
`async_spawn(f)`, `async_await(handle)`. Channels pass values between tasks and a mutex guards a
shared value.

**Tasks get deep copies.** Arguments, the function's captured variables, a snapshot of the globals,
channel messages and results are all copied across the thread boundary (no object is ever shared between
OS threads). Mutating a list, dict, object or set inside a task is invisible to the parent and the
parent's later changes are invisible to the task; communicate with channels, `mutex_*` cells or the
returned value. `async_spawn(f, args...)` passes arguments.

```killer
async fn five() {
  return 5
}
println(await five())
fn w() {
  return 7
}
h = spawn w()
println(await h)
h2 = async_spawn(w)
println(async_await(h2))
ch = chan_new()
chan_send(ch, 9)
println(chan_recv(ch))
m = mutex_new(1)
mutex_add(m, 4)
println(mutex_get(m))
mutex_set(m, 9)
println(mutex_get(m))
items = [1, 2]
fn work(xs) {
  push(xs, 99)
  return len(xs)
}
h3 = async_spawn(work, items)
println(async_await(h3))
println(len(items))
# expect: 5
# expect: 7
# expect: 7
# expect: 9
# expect: 5
# expect: 9
# expect: 3
# expect: 2
```

`chan_recv(ch)` blocks until a value arrives. `chan_try_recv(ch)` does not block and returns `null` when
nothing is waiting, which looks the same as a received `null`. `chan_poll(ch)` does not block either and
is unambiguous: it returns `[true, value]` when it took a value (even a `null`) and `[false, null]` when
the channel is empty (or closed and drained).

```killer
ch = chan_new()
println(chan_poll(ch))
chan_send(ch, null)
chan_send(ch, 7)
println(chan_poll(ch))
r = chan_poll(ch)
if r[0] {
  println(r[1])
}
println(chan_try_recv(ch))
# expect: [false, null]
# expect: [true, null]
# expect: 7
# expect: null
```

### parallel_map: one function over a list on all cores

`parallel_map(f, list)` calls `f(item)` for every element and returns the results **in input order**.
It splits the work over OS threads, one per available CPU (`KILLER_THREADS=N` in the environment
overrides the count; it is never more than the list length). Workers take the next unprocessed
element as they finish, so uneven elements balance out, and they run `f` through the function JIT
like a direct call would, so a numeric `f` runs as native code on every core.

- **Errors**: if `f` throws or fails for any element, `parallel_map` raises that error in the caller;
  when several elements fail, the one with the lowest index wins (`catch e` receives the thrown value).
- **Copies, as for tasks**: every element, the function, its captured variables and a snapshot of the
  globals are deep-copied into each worker, and the results are copied back. Changes `f` makes to
  captured variables or globals happen on the worker's private copy and are lost; write `f` as a
  pure function of its argument and return what you need.
- **Runs inline on the calling thread** (same results, no threads) for lists with fewer than 2
  elements, when only one thread is available, inside another `parallel_map` (so nesting neither
  deadlocks nor multiplies the thread count), under an execution budget or without the permission to
  start threads, and when `f` is a callable object or a builtin name rather than a function. Inline runs
  use the caller's variables directly.
- Each call starts its own threads and copies the globals once per worker, so it pays off when the
  elements take real work (milliseconds, not microseconds); for tiny `f` a plain loop or `map` is faster.

```killer
fn collatz_steps(n) {
  steps = 0
  while n != 1 {
    if n % 2 == 0 {
      n = n / 2
    } else {
      n = 3 * n + 1
    }
    steps = steps + 1
  }
  return steps
}
println(parallel_map(collatz_steps, [27, 97, 871, 1, 6]))
fn check(x) {
  if x < 0 {
    throw "negative: " + str(x)
  }
  return x
}
try {
  parallel_map(check, [1, -2, 3, -4])
} catch e {
  println(e)
}
println(parallel_map(fn(s) { return upper(s) }, ["a", "b"]))
# expect: [111, 118, 178, 0, 8]
# expect: negative: -2
# expect: [A, B]
```

## HTTP servers and clients

**Server.** `serve(port, handler[, opts])` binds a TCP port and runs the accept loop on the calling
thread and the handlers on a pool of worker threads (see [HTTP server: worker pool](#http-server-worker-pool);
each worker has its own copy of the globals). The handler receives a dict `{method, path, query, headers, body,
params}` (header names are lower case) and returns a string (200 `text/plain`), a dict with `status`
(and optional `headers` and `body`), or any other dict or list (sent as JSON). A handler that throws
produces a `500` and the server keeps going. `route(method, path, fn)` registers handlers instead of one
catch-all: `:name` segments land in `req["params"]`, a trailing `*` matches the rest, and `serve(port,
null)` dispatches to the routes (unmatched requests get `404`). Options: `host` (default `127.0.0.1`;
`"0.0.0.0"` exposes the server), `workers`, `queue`, `max_requests`, `idle_timeout` (seconds). `serve_once(port, handler)`
serves one request, `server_stop()` called from a handler stops accepting and lets running requests finish,
`routes_clear()` forgets the routes and `free_port()` returns an unused local port. `serve` returns the
number of requests answered. For HTTPS pass `tls: {cert, key}` (see the TLS section). `metrics: true` adds a
Prometheus endpoint ([HTTP server: Prometheus metrics](#http-server-prometheus-metrics)) and `health: true` adds
`/healthz` and `/readyz` ([HTTP server: health probes](#http-server-health-probes)).

**Client.** `http_get(url[, headers, timeout])` returns the body text. `http_post`, `http_put`,
`http_delete`, `http_patch`, `http_head`, `http_get_json` and `http_download` are the other verbs.
`http_download(url, path[, headers, timeout])` writes the body to a temporary file next to `path` and
renames it into place once complete (a failed download leaves `path` as it was); it follows up to 5
redirects, each checked by the SSRF guard below, and refuses a body over 1 GiB.
`http_request({method, url, headers, body, timeout, retries})` returns `{status, headers, body}`; a dict
body is sent as JSON, and failures on connection errors or `5xx` are retried with exponential backoff.
The client is in-process (HTTP/1.1 with a keep-alive connection pool per host, TLS through rustls), so a
request starts no process and API keys never show up in a process list; it honours `HTTPS_PROXY`,
`HTTP_PROXY` and `NO_PROXY`. `KILLER_HTTP_CURL=1` (and a `--no-default-features` build) use `curl`
instead, with the URL, headers and body on curl's **stdin**, never its command line. TLS certificates are verified by default (`insecure: true` opts out and prints a warning to stderr naming the host, once per request); plain `http://`
is refused except for `localhost`, `127.0.0.1` and `::1` (or `allow_http: true`); header values with
control characters are rejected; every request has a timeout. An SSRF guard refuses loopback and
private-network addresses (`127.0.0.1`, `10.x`, `192.168.x`, ...) unless the request passes
`allow_private: true` (or the process sets `KILLER_ALLOW_PRIVATE_NET=1`); link-local and cloud metadata
addresses are always refused.

A server and its client cannot share one thread, so the example starts the client as a task. (Tasks get
copies, so the port is passed as an argument.) The client talks to `127.0.0.1`, so it uses
`http_request` with `allow_private: true`.

```killer
port = free_port()
route("GET", "/hello/:name", fn(req) {
  return "hello " + req["params"]["name"]
})
route("POST", "/sum", fn(req) {
  data = json_parse(req["body"])
  return {"total": data["a"] + data["b"]}
})
fn client(port) {
  base = "http://127.0.0.1:" + str(port)
  a = http_request({"url": base + "/hello/ada", "timeout": 10, "allow_private": true})
  b = http_request({"method": "POST", "url": base + "/sum", "body": {"a": 2, "b": 3}, "timeout": 10, "allow_private": true})
  c = http_request({"url": base + "/nope", "timeout": 10, "allow_private": true})
  return [a, b, c]
}
h = async_spawn(client, port)
n = serve(port, null, {"max_requests": 3})
r = async_await(h)
println("served", n)
println(r[0]["body"])
println(r[1]["status"], r[1]["body"])
println(r[2]["status"], r[2]["body"])
routes_clear()
# expect: served 3
# expect: hello ada
# expect: 200 {"total":5}
# expect: 404 Not Found: GET /nope
```

## JSON Web Tokens (JWT)

`jwt_sign(claims, secret[, opts])` returns a compact token `header.payload.signature`; `jwt_verify(token,
secret[, opts])` returns the claims dict or throws. The default build has the HMAC algorithms HS256 (default),
HS384 and HS512; a build with `--features jwt-pubkey` adds RS256/384/512, PS256/384/512, ES256, ES384 and EdDSA (see
"Public-key algorithms" below). The secret is a string or bytes and must be at least as long as the hash: 32 bytes for HS256, 48 for
HS384, 64 for HS512 (RFC 7518 section 3.2); shorter secrets are an error on both sides. Use a random secret,
for example `secure_random_bytes(48)` (a base64 string of 48 random bytes, 64 characters).

`jwt_sign` options: `alg` (`"HS256"`, `"HS384"`, `"HS512"`, or a public-key algorithm), `kid` (copied into the header), `expires_in`
(seconds; sets `iat` to now and `exp` to now + `expires_in`).

`jwt_verify` options and rules:

- `algorithms`: allowed algorithms, default `["HS256"]`. The token's `alg` must be in this list; it is checked
  before the signature, so a token cannot pick a different algorithm than the one you expect. `alg: "none"` (in
  any letter case) is always refused, even when listed. A header with `crit` is refused.
- `leeway`: seconds of clock skew allowed for `exp`, `nbf` and `iat` (default 60).
- `require_exp`: a token without `exp` is refused unless this is `false` (default `true`).
- `aud`: expected audience (string or list). A token that has `aud` is refused when no `aud` option is given.
- `iss`: expected issuer (string or list).
- `now`: unix seconds to use as the current time (default the system clock), for tests and replays.
- The signature is compared in constant time; base64url is strict (no padding, no `+` `/` or spaces, unused
  bits must be zero); tokens longer than 16 KiB are refused, and `jwt_sign` refuses to produce one.
- An HS secret that contains a PEM block (`-----BEGIN `) is refused, and so is a key dict: a public or private
  key is never used as an HMAC secret (this stops the "verify an HS256 token with the server's public key"
  forgery even when both kinds of algorithm are in `algorithms`).
- Without the `jwt-pubkey` feature the public-key algorithms fail with `unsupported algorithm RS256: needs the
  jwt-pubkey feature`. ES512 (P-521) is not built in any configuration: `unsupported algorithm ES512: P-521 is not
  supported`. Algorithm names are case-sensitive.

Both functions are pure computation and need no capability, so they work under `--sandbox`.

### ES256 (optional feature `jwt-pubkey`)

Build with `cargo build --features jwt-pubkey` (RustCrypto `p256`: ECDSA on P-256 with SHA-256, RFC 7518
section 3.4). Then `jwt_sign(claims, private_key, {"alg": "ES256"})` and
`jwt_verify(token, public_key, {"algorithms": ["ES256"]})` work like the HMAC versions; ES256 must be listed in
`algorithms` (the default is only `["HS256"]`).

- Private key (signing): a PKCS#8 PEM (`-----BEGIN PRIVATE KEY-----`, from `openssl genpkey -algorithm EC -pkeyopt
  ec_paramgen_curve:P-256`), a SEC1 PEM (`-----BEGIN EC PRIVATE KEY-----`) or a JWK dict with `d`; the JWK's `d` must
  match its `x`, `y`. Signatures are deterministic (RFC 6979): the same claims and key give the same token.

- Public key: an SPKI PEM string (`-----BEGIN PUBLIC KEY-----`, from `openssl pkey -pubout`) or a JWK dict
  `{"kty": "EC", "crv": "P-256", "x": ..., "y": ...}` (`x`, `y`: base64url of 32 bytes; a JWK `alg`, when present,
  must be `"ES256"`). A JWK that also has the private `d` is accepted and `d` is ignored (it is not parsed or
  checked); a private-key PEM (`BEGIN PRIVATE KEY` / `BEGIN EC PRIVATE KEY`) is refused: give verifiers only the
  public key.
- The key kind must match the algorithm: a plain string or bytes is an HMAC secret and is never used for ES256, so
  an HS secret can never verify an ES256 token, and an EC key can never verify an HS token.
- The signature must be exactly 64 bytes, `r || s` (RFC 7518 section 3.4); DER-encoded signatures and r or s out
  of range are refused. Like RFC 7518 and FIPS 186, verification accepts
  both low-S and high-S signatures, so a token has two valid signatures: do not use the token text as a unique id
  (use `jti`).

```killer skip
x = "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU"
y = "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"
pub = {"kty": "EC", "crv": "P-256", "x": x, "y": y}
t = readFile("token.txt")   # an ES256 token signed by the issuer
println(jwt_verify(t, pub, {"algorithms": ["ES256"]})["sub"])
```

(The key above is the public half of the RFC 7515 Appendix A.3 example key: never use it for real tokens.)

### Public-key algorithms (optional feature `jwt-pubkey`)

The same build also has RS256, RS384, RS512 (RSASSA-PKCS1-v1_5), PS256, PS384, PS512 (RSASSA-PSS, salt as long as
the hash), ES384 (ECDSA P-384, 96-byte `r || s`) and EdDSA (Ed25519, RFC 8037). Each must be listed in `algorithms`.
The algorithm decides the key type; any other key is an error:

| Algorithms | Private key (`jwt_sign`) | Public key (`jwt_verify`) |
|---|---|---|
| RS*, PS* | PKCS#8 PEM (`BEGIN PRIVATE KEY`), PKCS#1 PEM (`BEGIN RSA PRIVATE KEY`), JWK `{"kty": "RSA", n, e, d, p, q}` (`p`, `q` optional together) | SPKI PEM (`BEGIN PUBLIC KEY`), PKCS#1 PEM (`BEGIN RSA PUBLIC KEY`), JWK `{"kty": "RSA", n, e}` |
| ES256, ES384 | PKCS#8 PEM, SEC1 PEM (`BEGIN EC PRIVATE KEY`), JWK `{"kty": "EC", "crv": "P-256"` / `"P-384", x, y, d}` | SPKI PEM, JWK `{"kty": "EC", crv, x, y}` |
| EdDSA | PKCS#8 PEM, JWK `{"kty": "OKP", "crv": "Ed25519", x, d}` | SPKI PEM, JWK `{"kty": "OKP", "crv": "Ed25519", x}` |

- RSA keys need at least 2048 bits (RFC 7518 section 3.3). RS*, ES* and EdDSA signatures are deterministic; PS*
  draws a random salt from the operating system each time.
- Verification takes only public keys: a private-key PEM is refused, and the private members of a JWK are ignored.
  Encrypted PEM keys and certificates are refused with a hint (`openssl pkey`, `openssl x509 -pubkey -noout`).
- A JWK `alg`, when present, must be the algorithm in use (an `RS256` key does not verify `PS256`); `use`, when
  present, must be `"sig"`. Ed448 and multi-prime RSA (`oth`) are not supported.
- An HMAC secret (string or bytes) is never a public-key algorithm key, and a PEM key or JWK is never an HMAC secret,
  so listing both kinds in `algorithms` does not open the "HS256 signed with the public key" forgery.

```killer skip
priv = readFile("rsa_private.pem")   # openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048
pub = readFile("rsa_public.pem")     # openssl pkey -in rsa_private.pem -pubout
t = jwt_sign({"sub": "ada"}, priv, {"alg": "PS256", "kid": "2026-12", "expires_in": 3600})
println(jwt_verify(t, pub, {"algorithms": ["PS256", "RS256"]})["sub"])
```

```killer
secret = "0123456789abcdef0123456789abcdef"
t = jwt_sign({"sub": "ada", "aud": "api"}, secret, {"expires_in": 600})
c = jwt_verify(t, secret, {"aud": "api"})
println(c["sub"])
try {
  jwt_verify(t, secret, {"aud": "other"})
} catch e {
  println(e)
}
try {
  jwt_verify(t, secret + "!", {"aud": "api"})
} catch e {
  println(e)
}
# expect: ada
# expect: jwt_verify(): wrong audience (aud does not match opts.aud)
# expect: jwt_verify(): invalid signature
```

## Vectors, RAG and embeddings

Offline building blocks for retrieval-augmented generation, with no model required.

- `vec_new(dim)` creates a store handle; `vec_add(store, id, vector[, meta])` inserts or replaces an entry
  (`meta` is any JSON-like dict); `vec_search(store, query, k[, filter])` returns the `k` nearest entries by
  cosine similarity as `[{id, score, meta}]`, best first, optionally only those whose metadata matches
  `filter`; `vec_get`, `vec_delete`, `vec_len`, `vec_clear`, `vec_free`; `vec_save(store, path)` and
  `vec_load(path)` use a validated binary file.
- `cosine(a, b)`, `dot(a, b)`, `norm(v)` and `top_k(scores, k)` (indexes of the largest scores, best
  first, ties in index order). They compute in full f64 precision (until 2026-12 the elements were first
  rounded to f32, so `dot([0.1], [0.1])` printed `0.010000000298023226`; now `0.010000000000000002`).
  On x86-64 CPUs with AVX2 and FMA, vectors of 8 or more elements use SIMD kernels that keep several
  partial sums, so a result can differ from a left-to-right sum in the last bits; other CPUs use the
  plain loop. Elements must be finite numbers and both vectors the same length, or the call fails.
  The vector store (`vec_new` / `vec_search`) still keeps f32 values.
- `chunk_text(text, size, overlap)` makes overlapping character windows that avoid cutting words;
  `chunk_by_sentence(text, max_chars)` packs whole sentences; `count_tokens(text)` is an
  **approximation** (letters cost one token per 4 characters, digits one per 3, punctuation one each),
  usually within 10-20 percent of GPT-style counts, good for budgeting but not exact;
  `build_rag_prompt(question, chunks)` builds a grounded prompt from strings, `{text: ...}` dicts or search hits.
- `mock_embed(text, dim)` is a deterministic offline embedding for tests and demos. `llm_embed_batch`
  and `llm_embed(opts, text)` call a real provider (`provider`, `model`, `base_url` for any
  OpenAI-compatible server, `key_env` naming the environment variable that holds the key); they use the
  hardened client above, and their results are cached on disk (see "One-shot completions and the AI cache").

```killer
store = vec_new(3)
vec_add(store, "a", [1, 0, 0], {"tag": "x"})
vec_add(store, "b", [0, 1, 0], {"tag": "y"})
hits = vec_search(store, [0.9, 0.1, 0], 1)
println(hits[0]["id"], round(hits[0]["score"] * 100) / 100, hits[0]["meta"]["tag"])
println(vec_len(store))
println(cosine([1, 0], [1, 1]))
println(dot([1, 2], [3, 4]), norm([3, 4]), top_k([0.1, 0.9, 0.5], 2))
chunks = chunk_text("one two three four five six seven eight nine ten", 20, 5)
println(len(chunks), chunks[0])
println(chunk_by_sentence("Hi there. How are you? Fine.", 15))
println(count_tokens("Hello, world! 12345"))
println(len(mock_embed("hello", 8)), mock_embed("hello", 8) == mock_embed("hello", 8))
println(build_rag_prompt("What is Killer?", ["Killer is a scripting language."]))
# expect: a 0.99 x
# expect: 2
# expect: 0.7071067811865475
# expect: 11 5 [1, 2]
# expect: 3 one two three four
# expect: [Hi there., How are you?, Fine.]
# expect: 8
# expect: 8 true
# expect: Answer the question using only the context below. If the context does not contain the answer, say you do not know.
# expect:
# expect: Context:
# expect: [1] Killer is a scripting language.
# expect:
# expect: Question: What is Killer?
# expect: Answer:
```

`examples/rag_demo.killer` combines all of this with `serve` into a small question-answering service. With
`RAG_ASK="question|question"` it answers once and exits; with `EMBED_BASE` pointing at an OpenAI-compatible server
(for example `bench/mock_embed_server.py`) it embeds through `llm_embed_batch` / `llm_embed` and answers through
`llm_complete` with `cache: true`, so a second run is served from the AI cache without a request
(`bench/rag_demo_bench.py` measures cold and warm runs against a Python twin).

## Number conversion and text formatting

`round(x, digits)` rounds to that many decimals (negative digits round to tens, hundreds, ...; halves
round away from zero). `int(text, base)` parses digits in base 2 to 36 (a `0x`, `0o` or `0b` prefix is
accepted). `hex`, `bin` and `oct` give `"0xff"`, `"0b101"`, `"0o10"`. `uuid()` returns a random version 4
identifier from the operating system's random generator. Hashing, HMAC, base64, `secure_encrypt` (all built on the RustCrypto crates `sha2`, `hmac`, `pbkdf2` and `chacha20poly1305`) and the
limits of all of them are listed in [CRYPTO.md](CRYPTO.md).

```killer
println(round(2.567, 2), round(1234.5678, -2))
println(int("ff", 16), int("-101", 2))
println(hex(255), bin(5), oct(8))
println(len(uuid()))
# expect: 2.57 1200
# expect: 255 -5
# expect: 0xff 0b101 0o10
# expect: 36
```

`format(template, args...)` fills `{}` (next argument) or `{N}` (argument N); after a colon comes a
Python-style spec `[[fill]align][sign][#][0][width][,][.precision][type]` with align `<` `>` `^` `=` and
type `d f e x X o b s %`. A string followed by `%` is printf-style formatting with `%d %i %s %f %e %x %X
%o %c %%`, flags `- + 0 space #`, a width and a precision; the right side is one value or a list. A
wrong type, too few or too many arguments is an error.

```killer
println(format("{:>8.2f}|{:<6}|{:05d}|{:x}", 3.14159, "ab", 42, 255))
println(format("{:,}|{:.1%}", 1234567, 0.256))
println("%s is %5.1f%% done, id %04d" % ["job", 42.567, 7])
println("%d items" % 3)
# expect:     3.14|ab    |00042|ff
# expect: 1,234,567|25.6%
# expect: job is  42.6% done, id 0007
# expect: 3 items
```

## Logging and environment

`log_debug`, `log_info`, `log_warn` and `log_error(message[, fields])` write one line to stderr. The
minimum level comes from the `KILLER_LOG` environment variable (`debug`, `info`, `warn`, `error`, `off`;
default `info`) or `log_set_level(name)`. `KILLER_LOG_FORMAT=json` switches to one JSON object per line.
`load_env(path)` reads a `.env` file (`KEY=VALUE`, `export KEY=VALUE`, `#` comments, quotes) into the
process environment without overriding variables that already exist, and returns the names it set (never
the values); read them with `env_get(name)`.

```killer
writeFile("demo.env", "A_KEY=1\nexport B=\"two words\"\n# comment\n")
println(load_env("demo.env"))
println(env_get("B"))
log_set_level("warn")
log_info("not shown")
log_warn("shown on stderr", {"code": 7})
# expect: [A_KEY, B]
# expect: two words
```

## Packages

A project is a folder with a `killer.toml` manifest; dependencies are pinned in `killer.lock` with a
SHA-256 per package. The `killer_pkg` tool manages them:

```text
killer_pkg new app              # application: killer.toml, src/main.killer, tests/, .gitignore
killer_pkg new mathx --lib      # library: entry src/lib.killer
killer_pkg add mathx --path ../mathx        # also: add name@^1.2 | --git URL [--rev R] | --dev
killer_pkg install              # resolve, download, verify, write killer.lock, fill .killer/packages
killer_pkg update [name]        # re-resolve to the newest allowed versions
killer_pkg list | remove NAME
killer_pkg publish --registry URL --token T [--dry-run]   # registry: file:///dir, a directory, or http://host:port
killer_pkg check                # re-hash installed packages against killer.lock
```

```toml
[package]
name = "app"
version = "0.1.0"
entry = "src/main.killer"

[dependencies]
mathx = { path = "../mathx" }       # or  libA = "^1.2"  or  libC = { git = "https://host/c.git", rev = "abc" }
```

Version requirements are `^1.2`, `~1.2.3`, `>=1.0, <2.0`, `=1.2.3`, `1.2.3` and `*`; conflicts name the
packages involved. Imports are resolved at **compile time**: after `killer_pkg install`,
`import mathx` inlines the package's entry file (and `import "mathx/sub.killer"` a file inside it), so its
functions are called by name. Lookup order: the importing file's own folder, then `packages/<name>` and `.killer/packages/<name>` in
each folder from the script's up to the project root (nearest `killer.toml`), then path dependencies
from the manifest and lock file. Registries are served by
`kpm-registry` (a directory of immutable releases over HTTP, token-protected publish) or are simply a
directory used as a `file://` registry.

## Tests

A `test "name" { ... }` block defines a test; so does any top-level zero-argument `fn test_*()`. A plain
run (`killer run`) only defines them; `killer test` runs each one inside its own `try/catch`, so one
failure never stops the others, and prints a table. `assert_eq(a, b)` fails with both values and where
they first differ, `assert_throws(fn, "text")` passes when the function throws an error containing the
text, and `assert`, `assert_ne`, `assert_true`, `assert_false`, `assert_contains`, `assert_nil` are also
available.

```killer
fn double(x) {
  return x * 2
}
test "doubles" {
  assert_eq(double(2), 4)
}
test "rejects bad input" {
  assert_throws(fn() {
    throw "boom"
  }, "boom")
}
println("tests are only defined here")
# expect: tests are only defined here
```

```text
$ killer test                      # every test in ./ (test blocks, fn test_*, legacy test_*.killer files)
  ok    t.killer::doubles (0 ms)
  FAIL  t.killer::fails
          assert_eq failed
            left:  4
            right: 5
3 passed, 1 failed, 4 total in 0.01s
$ killer test --junit out.xml doubles     # filter = substring of "file::test name"; JUnit XML for CI
$ killer test --list
```

The exit code is 1 when any test fails.

## Tooling

One driver, `killer`, covers everyday work (`cargo build --bin killer`):

| Command | What it does |
|---------|--------------|
| `killer run file.killer` (or `killer file.killer`) | run a program |
| `killer fmt [--check] paths` | re-indent brace code (2 spaces), strip trailing whitespace, collapse blank lines; behaviour-preserving and idempotent; `--check` exits 1 if a file would change |
| `killer lint [--deny-warnings] [--allow RULE] [--rules] paths` | lint; exit 1 on errors (or any warning with `--deny-warnings`) |
| `killer test [--junit FILE] [--list] [filter] [paths]` | run tests (above) |
| `killer repl` | interactive prompt; variables persist, a line ending in `{` continues until braces balance |
| `killer lsp` | language server over stdio |
| `killer --version` | print the version |

**Lint rules** (`killer lint --rules`): `undefined-function` (error: call of a name that is not a function,
class, variable or builtin), `unused-variable`, `unreachable-code` (after `return`/`throw`/`break`/`continue`),
`shadowed-builtin`, `shadowed-global` (assigning a top-level name inside a function without `global` makes a
local), `floor-division-comment` (`a // 2` is a comment). Suppress a finding with
`# lint:ignore RULE` on the line or alone on the line above (no rule id ignores every rule), or
`# lint:ignore-file RULE` for a whole file.

**Editor support.** `killer_lsp` (also `killer lsp`) is a language server built on the real compiler:
diagnostics with the user's line numbers, completion of keywords, builtins and your own functions, hover
with one-line docs, go-to-definition and the document outline. `editors/vscode` is a VS Code extension
(syntax highlighting, snippets including `test` blocks, and the language client); see its README for
installation. **Debugger.** `killer_dap` is a Debug Adapter Protocol server (stdio) with line
breakpoints, step in/over/out, continue and variable inspection; point any DAP client at it. It reports
only the innermost scope plus globals and a single stack frame. Step over / out compare the real call depth, so
they also handle callbacks passed to `map` / `filter` / `sort` and recursive calls; a stop inside a multi-line
anonymous function is named `<lambda>`.

## Resource limits and capabilities

Whatever a script contains, the compiler and VM report a Killer error instead of crashing or hanging:

| Limit | Value | Result |
|-------|-------|--------|
| Call depth | 100,000 frames | catchable `stack overflow: recursion too deep` |
| Re-entry through callbacks, `__add__`, `toString`, generators | 400 levels | same error |
| String built by `+`, `*`, `repeat`, `pad_*` | 256 MB | `string is too large` |
| List built by `+` or `*` | 16M elements | `list is too large` |
| `range(n)` materialised | 32M elements | `range is too large ... use a while loop` |
| `json_stringify` output | 64 MB | `output is too large` |
| Source nesting (brackets, blocks, lambdas) | 200 levels | `nesting is too deep` |
| Operators in one expression | 1,000 | `expression is too long` |

```killer
fn forever(n) {
  return forever(n + 1) + 1
}
try {
  forever(0)
} catch e {
  println(e)
}
try {
  x = repeat("ab", 1e12)
} catch e {
  println("too large")
}
# expect: stack overflow: recursion too deep
# expect: too large
```

Capabilities: every builtin that touches files, the network, processes, native code (FFI) or language
models first checks a per-thread `CapabilitySet` (`allow_file_read`, `allow_file_write`,
`allow_network`, `allow_process_spawn`, `allow_native_jit`, `allow_llm`, `allow_ffi`). The `killer`
binaries run with everything allowed (`CapabilitySet::trusted_local()`); an embedder that runs untrusted
scripts installs `CapabilitySet::restricted()` (everything denied) or its own set with
`CapabilityScopeGuard`, and `tests/capabilities.rs` checks that every dispatcher name honours it.

## Killer-specific values

Killer has three-valued logic (trits `T_POS`, `T_ZERO`, `T_NEG`), uncertain numbers declared with
`believe x = 10 ± 1` that propagate error bounds, plus signals, qubits and AI helpers. The
three-valued comparison of an uncertain number returns a trit.

```killer
believe a = 10 ± 1
believe b = 20 ± 2
println(a + b)
println(a > 5)
println(a > 10)
println(T_POS)
println(trit_and(T_POS, T_ZERO))
# expect: 30 ± 3
# expect: T_POS
# expect: T_ZERO
# expect: T_POS
# expect: T_ZERO
```

## HTTP server: worker pool

`serve(port, handler[, opts])` runs the accept loop on the calling thread and hands every connection
to a **bounded queue** served by a **fixed pool of worker threads**, so a slow handler or a long
Server-Sent Events stream occupies one worker and the other requests keep being answered.

- `workers` (default min(number of CPUs, 8), at most 256): how many requests run at the same time.
  `workers: 1` gives the old behaviour: one request at a time, with the handler running on the
  script's own thread and data (see below). `serve_once` always uses one worker.
- `queue` (default 1024, `0` = no queue): connections accepted but not yet picked up by a worker. When
  the queue is full the client gets `503 Service Unavailable` with `Retry-After: 1` at once instead
  of waiting.
- `read_timeout` (seconds, default 10): the total time a client has to send its request. An idle
  or dribbling connection gets `408 Request Timeout`; requests are read by
  separate reader threads (up to 64, no VM), so a client that sends slowly holds a reader, not a
  worker, and the workers keep answering complete requests.
- `request_timeout` (seconds, default 60, `0` turns it off): wall-clock deadline for one handler
  call, checked on loop back-edges. A handler stuck in `while true` is aborted and the client gets
  `503`; the server keeps running. A single blocking builtin (`sleep_ms(1e6)`) cannot be interrupted.
- `max_requests`: requests that reach routing are counted across all workers; exactly that many are
  admitted, a later request that was already accepted gets `503`, and `serve` returns once the
  admitted ones have been answered (each is still bounded by its own `request_timeout` /
  `stream_timeout`). Connections that never send a complete request (`408`, `400`) do not count.
- `server_stop()` is process-wide: call it from a handler or from a task on another thread (for
  example a watchdog started with `async_spawn`). The server stops accepting at once, reads and
  streams in progress are interrupted within about 200 ms, queued connections get `503`, and `serve`
  waits up to `drain_timeout` (seconds, default 30) for handlers that are still running (a handler
  that runs longer is abandoned: `serve` returns and its reply may never be sent). With `workers: 1`
  the handler runs on the script's thread, so `serve` returns only once it has finished.
- Signals: while `serve` runs, SIGTERM / SIGINT (Windows: Ctrl+C, Ctrl+Break, closing the console)
  do exactly what `server_stop()` does, and `serve` returns after the drain so the script can clean up
  and exit `0`. A second signal exits at once (status 143 / 130; `0xC000013A` on Windows). The
  previous handlers are restored when `serve` returns. `handle_signals: false` leaves the signals
  alone (the process then ends at once on SIGTERM). See [OPERATIONS.md](OPERATIONS.md#signals).
- `stream_timeout` (seconds, default 300) bounds a Server-Sent Events reply.
- Other options: `host`, `idle_timeout` (stops after that long with no connection and nothing in flight),
  `metrics` (Prometheus endpoint, see [HTTP server: Prometheus metrics](#http-server-prometheus-metrics)),
  `health`, `ready_queue` and `health_check` (see [HTTP server: health probes](#http-server-health-probes)),
  `name` (the `server` label of the metrics) and `handle_signals` (see Signals above).
- `serve` returns the number of requests answered.

**Handlers do not share global state (behaviour change).** With two or more workers (the default),
each worker runs its own VM on a private
copy of the program's data, taken when `serve` starts: top-level variables, the handler and the
routes (and whatever their closures captured) are deep-copied once per worker. Inside one worker
the copy persists between requests, and closures that captured the same object still share it; but
a change made by a handler is not seen by the other workers, nor by the script after `serve`
returns. To share state between requests use:

- `mutex_new` / `mutex_get` / `mutex_set` / `mutex_add` cells (and `atomic_*`): one cell, visible to
  every worker and to the main script;
- channels (`chan_new`, `chan_send`, `chan_recv`) to hand work or results to one owner task;
- a database or a file (for data that must survive a restart anyway);
- or `workers: 1`: then there is no copy at all. The handler runs on the script's own VM, one
  request at a time, exactly as before the pool: what it changes in a global (an in-memory store) is
  seen by the next request and by the script after `serve` returns. `serve_once` works the same way.

```killer skip
hits = mutex_new(0)
fn handler(req) {
  mutex_add(hits, 1)
  return "hello"
}
n = serve(8080, handler, {"workers": 4, "max_requests": 100})
println(n, mutex_get(hits))
```

## HTTP server: Prometheus metrics

`serve(port, handler, {metrics: true})` answers `GET /metrics` (or the path you give:
`metrics: "/internal/metrics"`) with the Prometheus text exposition format 0.0.4
(`Content-Type: text/plain; version=0.0.4; charset=utf-8`). It is **off by default**: without the
option `/metrics` is an ordinary request for your handler. The scrape is answered by the reader thread
that read it: it does not call the handler, does not wait for a worker and does not count towards
`max_requests` or the value `serve` returns.

| Metric | Type | Meaning |
|---|---|---|
| `killer_http_requests_total{server, method, status}` | counter | requests answered by a worker. `method` is one of GET, HEAD, POST, PUT, DELETE, PATCH, OPTIONS or `OTHER`; `status` is the code (100-599). The path is never a label, so the number of series is bounded (8 x 500 at most). `408`/`400` from the readers count with method `OTHER`. Scrapes and probes are not counted. |
| `killer_http_request_duration_seconds{server}` | histogram | time from a worker taking a request to its reply being written (a Server-Sent Events reply counts its whole stream); buckets 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10 s and `+Inf` |
| `killer_http_in_flight{server}` | gauge | handlers running now |
| `killer_http_queue_depth{server}` | gauge | requests read in full and waiting for a free worker |
| `killer_http_rejected_total{server}` | counter | connections answered `503` (or closed) because the queue was full |
| `process_start_time_seconds` | gauge | when the process started (unix seconds): asked of the OS on Windows (`GetProcessTimes`) and Linux (`/proc/self/stat` and the boot time, whole seconds); on macOS and other systems the moment `killer`'s `main` started |
| `killer_build_info{version}` | gauge | always 1 |

The counters are relaxed atomics: one request costs a few atomic adds and two clock reads, and no lock
is taken. The counters only move while a server with `metrics` on is running. **Every series is per
server**: the `server` label is the `name` option of `serve` (a string of 1 to 128 bytes) or, without
it, the port clients connect to. Two servers in one process (one started in an `async_spawn` task)
have separate gauges and counters, and either server's endpoint shows both. A later `serve` with the
same label (the same port again) continues that label's series. At most 32 labels exist per process;
servers beyond that share `server="other"`, so the number of series stays bounded. `/readyz` reads
its own server's queue depth.

**Overload is not hidden.** When the queue is full the accept loop hands the connection to the
rejecter, which answers `503` to everything, the scrape included, and counts it in
`killer_http_rejected_total`. A failed scrape is itself the overload signal (`up == 0` in Prometheus);
the next successful scrape shows how many connections were refused.

**Your own metrics.** `metric_inc(name[, labels[, by]])` adds `by` (default 1, must be >= 0 for a
counter) to a counter and returns the new value; `metric_set(name, value[, labels])` sets a gauge.
The first call fixes the type (`metric_inc` creates a counter, `metric_set` a gauge; `metric_inc` on a
gauge adds, `metric_set` on a counter is an error). `labels` is a dict; values are converted to strings
and escaped on output (`\\`, `\"`, `\n`). Names must match `[a-zA-Z_:][a-zA-Z0-9_:]*` and may not be
the server's own (`killer_http_*`, `killer_build_info`, `process_start_time_seconds`); label names
must match `[a-zA-Z_][a-zA-Z0-9_]*` and not start with `__`. **Cardinality cap:** one metric holds at
most 1000 label sets and a process at most 1000 metrics; the call after that throws, so a label fed from
user input (an id, a path) cannot grow memory or the scrape without bound. `metrics_text()` returns the
same text as the endpoint (for a server of your own or a push gateway). Script metrics are
process-wide: every worker and task updates the same series.

```killer
metric_inc("jobs_total", {"queue": "mail"})
metric_inc("jobs_total", {"queue": "mail"}, 2)
metric_set("temperature_celsius", 21.5)
t = metrics_text()
println(contains(t, "jobs_total{queue=" + chr(34) + "mail" + chr(34) + "} 3"))
println(contains(t, "# TYPE temperature_celsius gauge"))
try {
  metric_inc("bad-name")
} catch e {
  println("rejected")
}
# expect: true
# expect: true
# expect: rejected
```

## HTTP server: health probes

`serve(port, handler, {health: true})` adds two endpoints for orchestrators (Kubernetes, a load
balancer). Both answer `GET` and `HEAD` only (another method on those paths goes to your handler), are
answered without calling the handler, carry `Cache-Control: no-store`, and count neither towards
`max_requests` nor in the request metrics. **Off by default.**

- `/healthz` (liveness): `200 ok` while the accept loop runs. It stays `200` when the queue is full
  (the rejecter answers it), because a busy server must not be restarted for being busy. Once the
  server stops accepting there is no answer (the port is closed).
- `/readyz` (readiness): `200 ready` while the server accepts and fewer than `ready_queue` requests
  (default half of `queue`, at least 1) are read in full and waiting for a worker; `503 not ready: ...`
  otherwise, also while `server_stop()` drains and whenever the queue is full (the rejecter answers
  `503` to everything except `/healthz`). Take the pod out of the load balancer on `503`, do not
  restart it.
- `health_check: fn` (optional; implies `health: true`): when the cheap checks pass, `/readyz` goes
  through the queue to a worker, which calls `fn()` with a deadline of `request_timeout` (at most 5 s).
  A truthy result is `200`; `false`, `null`, an error or the deadline is `503 not ready: health_check
  failed`. Use it for "can I reach my database". The hook runs on a worker's copy of the globals like
  any handler, so read shared state through `mutex_*` cells. With a hook, readiness also fails when
  the workers are too busy to answer within the probe's own timeout.

```killer skip
db_ok = mutex_new(1)
fn ready() {
  return mutex_get(db_ok) == 1
}
serve(8080, handler, {"host": "0.0.0.0", "health": true, "health_check": ready, "metrics": true})
```

## One-shot completions and the AI cache

`llm_complete(opts, prompt)` sends one non-streaming chat request and returns the reply text. It takes
the same options as `llm_stream` (below) plus `retries` and `cache`; `prompt` is a string or an array of
`{role, content}` dicts. The older positional form `llm_complete(provider, model, api_key, prompt)`
still works.

Repeated AI work is not paid for twice: results are kept in a content-addressed disk cache.

- **Embeddings are cached by default.** `llm_embed(opts, text)`, `llm_embed_batch(opts, texts)` and the
  positional `llm_embed(provider, model, key, text)` look every text up on its own and send only the
  misses (each distinct text once, still in `batch_size` groups). Re-running a RAG pipeline therefore
  re-embeds only the chunks that changed. Cached vectors are bit-identical to the provider's answer.
- **Completions are cached only on request**, because with `temperature > 0` the same prompt can
  legitimately give a different answer: pass `cache: true`, or set `KILLER_AI_CACHE=all` for every
  completion (then `cache: false` opts a call out). The key covers the exact request body, so any change
  to a message, the system prompt, `temperature`, `max_tokens` or the model is a miss.
- **Not cached:** streaming (`llm_stream`, `llm_stream_cb`) in this version, `provider: "mock"`, the
  local GGUF builtins (`llm_chat`, `llm_ask`, ...), and errors or partial responses (never written).
- **Off switches:** `KILLER_AI_CACHE=0` disables the cache entirely; `cache: false` skips it for one call.
- **Key:** SHA-256 over the cache format version, kind (embed/complete), provider, endpoint URL (scheme
  and host lower-cased, trailing `/` dropped), model and the full input. Different models or base URLs
  never share an entry. The API key is not part of the key, so rotating a key keeps the cache.
- **Privacy:** the API key is never written to disk. Cached **replies and embedding vectors are stored
  in plain form**, and replies often repeat what the prompt said; inputs are stored only as their
  SHA-256 (enough to tell whether a known text was sent). Treat the cache directory like the data you
  send to the provider; `ai_cache_clear()` or deleting the directory removes it. On Unix it is created
  mode 0700.
- **Where and how big:** `KILLER_CACHE_DIR` (default `~/.killer/cache/ai/`, entries fanned out as
  `ab/cd/<hash>.kac`), at most `KILLER_CACHE_MAX_MB` (default 500) and `KILLER_CACHE_MAX_AGE_DAYS`
  (default 7). A process prunes on its first write (skipped if another process pruned in the last hour)
  and whenever a write pushes the cache over its budget: expired entries first, then the oldest by
  modification time until it is under 90% of the budget. Writes are atomic (temp file + rename), so
  concurrent tasks and processes are safe; a corrupt or truncated entry is a miss and is deleted.
- `ai_cache_stats()` returns `{entries, bytes, hits, misses, writes, dir, mode, max_mb, max_age_days}`
  (hits, misses and writes count this process); `ai_cache_prune()` applies the limits now and returns
  the number of entries removed; `ai_cache_clear()` deletes every entry and returns how many.

```killer
println(llm_complete({"provider": "mock", "reply": "pong", "cache": true}, "ping"))
s = ai_cache_stats()
println(s["hits"], s["misses"])
# expect: pong
# expect: 0 0
```

## Streaming model output

`llm_stream(opts, prompt)` returns a lazy generator of text chunks (deltas): the request goes out
when the first chunk is asked for and the reply is read as it arrives, so output shows up while the
model is still writing. `break` stops consuming; `gen_close(g)` also closes the connection.
`llm_stream_cb(opts, prompt, fn)` calls `fn(chunk)` for every chunk (return `false` to stop) and
returns the whole text. `opts`: `provider` (`openai` default, `openai_compatible`, `groq`,
`anthropic`, `ollama`, `mock`), `model`, `base_url`, `key` or `key_env`, `system`, `max_tokens`,
`temperature`, `timeout` (seconds for the whole stream, default 120), `idle_timeout` (seconds the
stream may go without receiving a byte, default 60; `0` leaves only `timeout`). `prompt` is a string or an
array of `{role, content}` dicts. Wire formats: OpenAI-compatible SSE (`data: {...}` ... `[DONE]`),
Anthropic SSE (`content_block_delta`), Ollama NDJSON. Keys and prompts travel only on the connection
(or on curl's stdin with `KILLER_HTTP_CURL=1`), never on a command line. `provider: "mock"` needs no network (`reply`, `chunks`, `delay_ms`, `fail_after`).

```killer
for chunk in llm_stream({"provider": "mock", "chunks": ["str", "eam", "ing"]}, "hi") {
  println(chunk)
}
# expect: str
# expect: eam
# expect: ing
```

A `serve` handler can stream too: return `{stream: generator_or_array, headers: {...}}` and the
server sends `text/event-stream`, one `data:` event per item, flushing each (a string is the data; a
dict with only `event`/`data`/`id` becomes a named event; other values are sent as JSON). A
generator that raises ends the stream with an `event: error`; a client that disconnects closes the
generator. The serve option `stream_timeout` (seconds, default 300) bounds a stream.

```killer skip
fn ticker() {
  for i in range(3) {
    yield {"event": "tick", "data": {"n": i}}
  }
}
serve(8080, fn(req) { return {"stream": ticker()} })
```

## Profiling

`killer profile script.killer [--html out.html] [--top N] [--lines N]` (or
`killer_super script.killer --profile [--profile-html out.html]`) runs the script and prints a table
of functions sorted by self time (calls, self ms, total ms, self %) and the hottest source lines
(hit counts and time). `--html` writes a self-contained flame graph page (inline CSS and
JavaScript, click a box to zoom). In a script, `profile_start()` / `profile_stop()` bracket a
region and `profile_report(format)` returns `"text"` (default), `"html"`, `"functions"` (array of
`{name, calls, self_ms, total_ms, self_pct}`) or `"lines"` (array of `{file, line, hits, ms}`).
Self time excludes callees; total time counts a recursive function once. The native JIT is switched
off while profiling so every call and loop iteration is counted; with profiling off the cost is one
branch per instruction. Spawned tasks run on their own VMs and are not profiled.

```killer
fn square(x) {
  return x * x
}
profile_start()
total = 0
for i in range(5) {
  total = total + square(i)
}
profile_stop()
for row in profile_report("functions") {
  if row["name"] == "square" {
    println(row["calls"])
  }
}
# expect: 5
```

## Polyglot blocks (`@lang { }`)

A block of another language runs with the interpreter or compiler installed on this machine; its stdout (UTF-8,
invalid bytes replaced, trailing whitespace removed) is the value. The block is not transpiled and does not run in
the Killer VM.

```text
x = @python {
    for i in range(3):
        print(i // 1)
}
println(x)                                   # 0, 1, 2 on three lines
println(@bash { echo a--b })                 # a block is an expression
@python { print("statement form prints") }   # alone on a line: the output is printed
name = "World"
r = @python(name) { print("Hello " + name) } # pass Killer values in
d = json_parse(@python { import json; print(json.dumps({"a": 1})) })
```

* **Verbatim body.** The text between the braces reaches the runtime unchanged except that the common indentation
  is removed: `//`, `--`, `#`, quotes and indentation are not Killer syntax inside a block. The closing `}` is
  found by counting braces outside the block language's own strings and comments (single, double and triple
  quotes, JS template literals, shell heredocs, PowerShell here-strings, Lua long strings, Rust raw strings and
  char literals), so `print('a "quote')` or `# don't }` cannot end or hide the block. A block that never closes is
  a compile error naming its line. Lines after a block keep their line numbers in error messages.
* **Languages:** python (python3), node (js), ts (typescript), ruby, perl, php, lua, r, go, bash, sh, powershell (ps,
  pwsh), swift, kotlin, scala, elixir, haskell, zig, java, rust, c, cpp (c++). Java, Rust, C and C++ are compiled
  first; bare statements are wrapped in `main`. The runtime must be installed: `killer polyglot list` shows what is.
* **Variables:** a block sees no Killer variables unless they are named in the header, `@python(a, b) { }`. The
  values are passed as a JSON object in the environment variable `KILLER_ARGS` (or, above 8 KiB, in a file named by
  `KILLER_ARGS_FILE`). Python, Ruby and Node get a one-line prelude that defines `a` and `b` (their error line
  numbers are one higher); bash and sh get `a='...'` assignments (strings as text, other values as JSON); every other
  language reads `KILLER_ARGS` itself. Return structured data by printing JSON and calling `json_parse`.
* **Where it runs:** in a fresh private temp directory that is removed afterwards; `KILLER_CWD` holds the directory
  Killer was started in. The environment is reduced to an allowlist (see OPERATIONS.md, `KILLER_POLYGLOT_ENV_PASS`) whose values come from
  the environment at startup: `env_set("PATH", ...)` in a script does not change a block's PATH.
* **Limits:** 60 s per run step (twice that for compile steps) and 8 MiB of output; then the process tree is killed
  (Unix: the process group; Windows: a Job Object plus the descendants found by parent process id, which also
  reaches children that outlived their parent). The error says the tree was killed only when that is proven;
  otherwise it says the block's process was killed but child processes may still be running. Memory is limited
  to 1024 MB (`KILLER_POLYGLOT_MAX_MEMORY_MB`) and CPU time to the run timeout (`KILLER_POLYGLOT_MAX_CPU_S`); a
  block over either fails with `POLYGLOT_E_LIMIT` naming the memory or the CPU limit. On Windows both hold the
  whole process tree (Job Object); on Unix they are `setrlimit` limits of each process (Linux counts private
  writable memory, `RLIMIT_DATA`).
* **Windows Store aliases:** the `python3.exe` / `python.exe` app execution aliases in
  `%LOCALAPPDATA%\Microsoft\WindowsApps` (and anything else under a `WindowsApps` directory) start their children
  outside the Job Object, so a timeout cannot contain them. A regular interpreter anywhere on PATH is used before
  an alias (an alias only when nothing else runs); `killer polyglot list` and `killer doctor` print a warning when
  an alias is used, and its timeout errors add "Windows Store app alias python cannot be contained: set
  KILLER_POLYGLOT_PYTHON to a regular python.exe".
* **Errors** are catchable with `try` / `catch` and start with a stable code: `POLYGLOT_E_UNKNOWN_LANG`,
  `POLYGLOT_E_RUNTIME_MISSING`, `POLYGLOT_E_POLICY_DENIED`, `POLYGLOT_E_TIMEOUT`, `POLYGLOT_E_OUTPUT_LIMIT`,
  `POLYGLOT_E_SPAWN`, `POLYGLOT_E_LIMIT` (memory or CPU limit), `POLYGLOT_E_EXIT` (with `exit code N` and the
  last 2 KiB of stderr).
* **Functions:** `polyglot_exec(lang, code)` (stdout or an error), `polyglot_run(lang, code)` (a dict with `stdout`,
  `stderr` and `code`; a non-zero exit is not an error), `polyglot_stream(lang, code)` (prints lines as they arrive),
  `polyglot_check(lang)`, `polyglot_list()`.
* **Persistent worker:** with `KILLER_POLYGLOT_WORKER=1` every `@python` block of a Killer process runs in one
  long-lived python process instead of a new interpreter per block (50 trivial blocks: about 0.75 s instead of
  about 8.6 s on the Windows development machine). Each block runs in a fresh namespace, so its variables,
  functions and classes are not visible in the next block, and `os.environ`, the working directory, `sys.path`,
  `sys.argv` and `sys.stdout` / `sys.stderr` are reset. Shared between blocks: imported modules (and their
  module-level state), the process id, threads or files a block leaves behind. Output, errors, exit codes
  (`sys.exit(3)`, `os._exit(4)`), values passed in, the environment scrub, the policy, the audit log, the timeout,
  the output cap and the memory and CPU limits behave as without the worker; a timeout, the output cap or the CPU
  limit kills the worker and the next block starts a new one. On Unix a block could raise its own CPU soft limit
  (the worker sets it per block from inside). Not used for `polyglot_stream`, other languages or a sandbox.
* **Sandbox:** `KILLER_POLYGLOT_SANDBOX=docker|podman|bwrap` runs every block in a container (an image per
  language, `KILLER_POLYGLOT_IMAGE_<LANG>`, no network, read-only root, the private directory at `/work`) or under
  bubblewrap on Linux (no network, read-only system directories). The default, `none`, runs the block on the host.
  The commands are in OPERATIONS.md.
* **Permissions:** blocks need the process capability. `killer run` allows them and warns once per process;
  `KILLER_PROFILE=strict` denies them unless `KILLER_POLYGLOT_ALLOW` lists the language and a sandbox is set. With
  `KILLER_POLYGLOT_SANDBOX=none` a block runs with your OS account's full permissions.

## Standard library

The full list of registered builtin names, grouped, with one-line descriptions, is in
[STDLIB_INDEX.md](STDLIB_INDEX.md). It is generated from `const BUILTINS` in `src/compiler.rs` and the
`NAMES` tables of the net/AI modules by `docs/gen_stdlib_index.py`. Every registered name is callable
(`parity/REGISTERED_BUT_DEAD.txt` is empty). Many AI, device and OS-level builtins need external services
or hardware and are not exercised by the examples here.

## Known limitations

Observed, not hypothetical:

- **Block scoping**: a variable first assigned inside an `if`, `while` or `for` body is not visible after
  the block (`Undefined variable`). Assign it before the block. A fix is in progress.
- **Big literals**: an integer literal above 2^53 is read as a float (`9007199254740993` is
  `9007199254740992`); write `9007199254740993n`. Arithmetic on whole numbers is promoted to an exact big
  integer once it passes 2^53, but whole floats beyond about 9.3e18 are treated as plain floats, and
  `type(2 ** 70)` is `bigint`, not `number`.
- `%` is floor modulo everywhere (`-7 % 3` is `2`); use `rem(a, b)` for the C-style remainder (`-1`).
- **Closures created before the enclosing function first assigns a captured variable** keep the old copy
  semantics instead of sharing it.
- `//` is a comment, so there is no integer-division operator (use `floor(a / b)` or `idiv`).
- `len(s)` and `s[i]` on very long strings are O(n) per call.
- `count_tokens` is an approximation, not a model tokenizer.
- The HTTP server runs handlers on a fixed worker pool, each worker on its own copy of the globals (HTTPS is in-process through rustls; a `--no-default-features` build needs `openssl` and costs one child process per connection); the HTTP client is in-process (it needs `curl` only with `KILLER_HTTP_CURL=1` or in a `--no-default-features` build).
- The debugger shows one stack frame.
- The x86-64 JIT only handles pure numeric functions; on other CPU architectures everything runs in the
  interpreter (same results, slower).
- Performance claims: only `bench/RESULTS.md` is measured; anything else is not measured.
