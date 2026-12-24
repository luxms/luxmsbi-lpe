# Statement separators

> Top-level statements must be separated by `;` or `\n`. Whitespace adjacency is
> a parse error.

## What changed

Before:

```
a() b()      → parses as ["begin", ["a"], ["b"]]   ← silent thread-firsting
a()b()       → parses as ["begin", ["a"], ["b"]]   ← even worse, no whitespace
```

After:

```
a() b()      → LPESyntaxError: "Statement separator expected (';' or newline)."
a()b()       → LPESyntaxError: same
a(); b()     → ["begin", ["a"], ["b"]]              (still works)
a()
b()          → ["begin", ["a"], ["b"]]              (still works)
```

## Why this matters

Whitespace adjacency was making typos invisible. Two function calls without
a separator have no useful interpretation — they were getting bundled into a
`begin` block by accident. Better to force the user to be explicit.

## How it works

The lexer emits `LF` only after a possible expression end at the top level.
The parser drops it before most infix operators and after words used as
operators. Both `a +\nb` and `a\n+ b` are additions. Use `;` to start a
separate statement with a unary sign.
At the start of a line, `#` and `@` act as prefix operators. An opening
parenthesis immediately after `and` or `or` starts a function call there.
The parser requires a separator between consecutive top-level statements.

## Edge cases

| Source | Result |
|---|---|
| `\na()\nb()\n` (leading/trailing) | `["begin", ["a"], ["b"]]` ✓ |
| `a()\n\nb()` (blank lines) | `["begin", ["a"], ["b"]]` ✓ |
| `a();\nb()` (mixed `;` and `\n`) | `["begin", ["a"], ["b"]]` ✓ |
| `a +\nb` (newline inside expression) | `["+", "a", "b"]` ✓ |
| `a\n- b` (continued subtraction) | `["-", "a", "b"]` ✓ |
| `a;\n-b` (separate negation) | `["begin", "a", ["-", "b"]]` ✓ |
| `a\n#1` | `["begin", "a", ["#", 1]]` |
| `x := In\n#1` | `["begin", [":=", "x", "In"], ["#", 1]]` |
| `a IN\nb` | `["in", "a", "b"]` |
| `a\nand(b, c)` | `["begin", "a", ["and", "b", "c"]]` |
| `a\nAND (b OR c)` | `["and", "a", ["()", ["or", "b", "c"]]]` |
| empty string / only whitespace | `null` (unchanged) |

## Tests

`test/test.js` — `describe('statement separators', …)` covers `;`, `\n`,
mixed forms, leading/trailing whitespace, and the rejection cases.
`test/test-dax-syntax.js` covers multiline expressions and prefix operators.
