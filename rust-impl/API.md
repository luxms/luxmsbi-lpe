# Native API mapping

The Rust crate implements LPE behavior with native values and callbacks. It is
not a JavaScript object-model compatibility layer. The current differential
evidence and remaining coverage gaps are recorded in `coverage.json`.

| JavaScript entry point | Rust entry point |
| --- | --- |
| `parse` | `parse`, `parser::parse_with_options` |
| `deparse` | `deparse`, `deparser::deparse_with_options` |
| `eval_lpe` | `Runtime::eval`, `eval_with_options` |
| `eval_lisp` | `Runtime::eval_ast`, `eval_async` |
| `EVAL` | `Runtime::eval_in` with an explicit environment |
| `EVAL` on runtime-created AST values | `Runtime::eval_value_in` in the existing environment and control scope |
| Ordinary `String(value)` in host integrations | `Runtime::coerce_string_in` in the existing environment and control scope |
| Host-created regular expression values | `Runtime::regexp(pattern, flags)` returning a typed `Value::RegExp` |
| Native callbacks that must not await a returned Promise | `Runtime::call_host_callback(function, args, env, options)` |
| `STDLIB` | Standard-library environment installed by `Runtime::new` |
| `$getvar$`, `$setvar$`, `$var$` | `lookup`, `lookup_async`, object-only `assign`, `assign_async`, `undefine` |
| `makeSF` | `register_special` with raw AST arguments |
| `makeVararg` | `register_vararg`, `register_vararg_host` |
| `makeSkipForm` | `skip_form` |
| `$VAR$` | `set_lookup_hook`, function-backed environments |
| `$IS_LIB$` | `mark_library` |
| `unbox` | `Runtime::unbox`, `StreamContext`, `StreamResolver` |
| Stream adapter protocol | `create_stream`, `stream_value`, `stream_next`, `stream_subscribe`, `stream_retain`, `stream_release` |
| `isString`, `isArray`, `isHash`, `isFunction`, `isNumber`, `isNumberLike` | Standard-library functions through `call_value` or expressions |
| `LPESyntaxError` | `Error` with `kind`/`message`; opt-in `parser::parse_with_diagnostics` for token/caret metadata |

Parser options and evaluator options are separate. For logical-grammar input,
call `parser::parse_with_options` first, then evaluate the returned AST. A
Rust `EvalOptions::default()` matches omitted JavaScript evaluation options;
`EvalOptions::from_json` preserves the different JS behavior of explicitly
passing an empty options object.

The compatibility target is JavaScript LPE 1.8.0's
**safe evaluation semantics only**. Its unsafe mode is not supported.
`EvalOptions::from_json` rejects `{"unsafe": true}` with `OptionsError`, including
JSON protocol requests. Expression-level `set_options({unsafe=true})` fails
with `LPESecurityError`, matching safe JS evaluation. Only the
boolean `true` requests unsafe mode; omitting the option or supplying another
value does not enable it. Native `EvalOptions` has no unsafe switch.
This policy does not by itself establish complete 1.8.0 compatibility: portable
property, binding, callback, and data-traversal behavior must also match the safe
JavaScript evaluator. The absence of a JavaScript runtime does not remove those
observable language requirements.

`parser::parse_with_diagnostics(source, options)` preserves the ordinary parse
result and error while returning `ParseError { error, diagnostic }` on failure.
The optional JSON diagnostic includes token spans, carets (`crs`), and direct
grouping/tuple/array children (`first`). End-of-input has no token span or caret;
lexer/resource errors may have no diagnostic. This is not a reconstruction of
the complete JS error tree or all diagnostic wording. UTF-16 span indices match
JS internally; source and JSON input/output remain UTF-8. Ordinary `parse` and
`parse_with_options` retain their existing error interface.

## Runtime-Created Expressions

`Runtime::eval_value_in(expression, env, options)` evaluates a native `Value`
as syntax without recursively converting its arrays to JSON. It uses the same
evaluator and special forms as `eval_in`, including lazy branches, native
function heads, lexical contexts, promises and streams. Like `eval_in`, it does
not start or reset a top-level control scope. Call it inside a host special form
or use `ast_expression` followed by the usual `eval_ast`/`eval_async` entry point.

Each selected call snapshots its immediate operands. Nested arrays remain live
until evaluated, so a preceding operand can change a later nested expression.
Unused branches are not traversed or rejected merely because they contain
functions or reference cycles. Raw quotation retains the original runtime
array/object identity. A selected array cycle in the same lexical environment
is still rejected with `TypeError: Circular AST array`; this is a native safety
guard, not a claim about JavaScript's behavior on recursive cyclic syntax.
Normal recursive function calls create distinct lexical environments and remain
subject to the existing evaluation limits.

Host special forms supporting this API must use these helpers for raw arguments:

- `ast_syntax(&ast)` inspects one syntax layer without evaluating it. Use this
  before inspecting an array with `as_array`; nested expressions stay deferred.
- `ast_value(&ast)` reads raw syntax as native data. It preserves existing
  runtime handles, including functions and shared/cyclic arrays.
- `ast_expression(value)` creates an expression reference; `ast_literal(value)`
  continues to mean an already evaluated value, not an expression to execute.

Returned AST references are runtime-local, not JSON transport. Never persist
them or move them to another runtime. Active evaluations root newly expanded
syntax across host-triggered GC. Hosts retaining expressions outside evaluation
should root their native values with `collect_garbage` and recreate expression
references afterward; a Rust `Ast` variable alone is not a GC root. Closures and stream continuations retain their
captured syntax; completing, failing or dropping evaluation releases temporary
roots. Existing host specials accepting only plain JSON ASTs are not implicitly
made compatible with deferred arguments.

`tests/runtime_values.rs` covers laziness, binding forms, function heads,
mutation timing, collection, closures, streams, suspended-future cleanup,
expired references and shared work/allocation/interrupt controls. This API does
not implement V8 objects, macros or database callbacks.

## Ordinary String Conversion

`Runtime::coerce_string_in(value, env, options)` returns `Value::String` or
`Value::Utf16`. It invokes ordinary live `toString`/`valueOf` hooks in String-hint
order. Arrays use their current `join` method; default join snapshots length,
reads elements live, and suppresses active array cycles, including reentrant
joins from callbacks. Repeated noncyclic references are converted separately.
Noncallable hooks are skipped, nonprimitive results trigger fallback, and failure
to produce a primitive reports `TypeError: Cannot convert object to primitive value`.
`toJSON` is not used. Promise results from hooks remain objects, not implicitly
awaited values; ordinary returned LPE functions retain their callback semantics.

The API preserves native identity and GC roots across callbacks, shares existing
work/allocation/depth/cancellation controls, and does not start a new evaluation.
Default array traversal is iterative. `q` and its quote aliases use this behavior
for objects/arrays/host regexes while retaining the optimized evaluator's primitive budget
contract and source-defined flag-selection order. Other arithmetic/numeric
coercions and host-specific Date/function formatting are not changed by this API.
`tests/string_coercion.rs` and `tests/string_controls.rs` cover these contracts.

## Portable JSON

The library provides a protected `JSON` object with `parse` and `stringify`:

```lpe
invoke(JSON, 'parse', '{"a":"b"}')
invoke(JSON, 'stringify', {a='b'})
JSON ~> parse('{"a":"b"}')
```

The first expression returns an LPE object; the second returns `'{"a":"b"}'`.
These expressions also work in JS LPE. LPE's `.` operator is a threading
operator; use `invoke` or `~>` for native-style method calls.

Parsing preserves ordinary JSON data, including a literal `$lpe` field: it
never interprets the CLI transport tags. The optional reviver receives
`(key, value, context)`; `context.source` retains the original primitive token.
Stringification supports replacer callbacks or property lists, indentation,
`toJSON` callbacks, JavaScript number formatting, omitted undefined/function
object fields, null array slots, and circular-reference errors. Callbacks use
the normal safe call policy and remain alive across host-triggered collection.
Promises returned by JSON callbacks are values, not implicitly awaited.

Native builds use [sonic-rs](https://github.com/cloudwego/sonic-rs) for SIMD JSON
parsing and string escaping. WASI uses `serde_json`. Exceptional numeric and
surrogate inputs retain compatibility fallbacks. Ordinary strings stay UTF-8;
JavaScript code-unit semantics remain where observable. JSON is data parsing,
never source-code evaluation. Neither method can be replaced from LPE.

`Runtime::register_sync_host` registers a synchronous host callback that also
receives the runtime, for integrations needing native values or collection.
`Runtime::set_clock_millis` supplies a fixed trusted clock for deterministic
`now`, `today`, and relative-time evaluation; passing `None` restores wall time.

## Assignment And Call Dispatch

The default `def`, `assign`, and `:=` forms use `assign_async`. It searches
function-backed contexts as well as writable object frames. Like JS 1.7.3
`varSetter`, it calls a function context with `(name, undefined, options)` even
when assigning a defined RHS. A result other than undefined claims the name and
becomes the assignment result; undefined continues to the next context. An
unresolved name is created in the first non-library object frame, not on a
function context. `assign` remains a synchronous, object-only embedding helper.

Passing undefined to the function on writes is a source behavior, not a proposed
setter API: `ContextResolverFunction` in `src/types.js` documents the second
argument as the assigned value (undefined for a read), but `varSetter` in
`src/lisp.var.js` passes undefined. A conventional setter that branches on its
second argument therefore runs its getter branch. Rust preserves this behavior
pending a separate JS fix.

`undef` and `Runtime::undefine` remove the first own property in context order,
including library bindings in the default profile, and return its previous
value. An own undefined value stops deletion; it does not delete a later
binding. Lookup hooks and function-backed resolvers are not called. The LPE
form validates literal and dynamic property keys before deletion. This does
not change assignment policy or invalidate copies of removed functions or
special forms. The legacy profile retains its existing deletion policy:
marked library value frames are skipped; object-backed frames are unchanged.

The library belongs to each `Runtime::new()` instance. Deletion persists across
evaluations in that runtime, including its internal asynchronous task facades,
but does not affect another runtime. Hosts requiring query isolation must use
a fresh runtime per query, not just a fresh environment in a reused runtime.
`Runtime` has no public `Clone` implementation. Existing `library_env`, `new_env`
and `eval_in` APIs suffice for library-before-request context ordering; no
additional deletion option is required.

Non-callable expression operators fail before argument evaluation, including
argument side effects and errors. Immediate planning declines unsupported calls
without executing a partial plan, so ordinary, closure, and full async dispatch
share this order. JS symbol-keyed callable objects remain outside the native
object model; this change does not add symbol or prototype emulation.

`fixtures/runtime-dispatch.json` retains 53 JS 1.7.3 observations. Its JS test can
also probe an installed release via `LPE_JS_MODULE`; native tests replay the
observations through optimized/full paths and applicable legacy dispatch paths.

## Legacy contexts

`Runtime::set_legacy_context(true)` enables a bounded 1.6.7 context profile.
It defaults to false and must be selected before evaluation. It changes
undefined-slot lookup, bare callable evaluation, and variable assignment through
`def`, `assign`, and `:=`. `assign_async(env, name, evaluated_rhs, options)`
provides the same assignment path to native adapters, including function-backed
context setters with the historical 1.6.7 semantics. The original synchronous
`assign` is unchanged.

The profile does not enable mutation of marked library frames or claim complete
1.6.7 compatibility. See [LEGACY_CONTEXT.md](LEGACY_CONTEXT.md) for the exact
contract, original-JS evidence, stream distinction, remaining boundaries, and
adapter integration recipe. The current default profile uses the JS 1.7.3
assignment behavior described above; it does not enable the legacy profile.

## Host functions

- `register`: synchronous callback returning an LPE value or error.
- `register_async`: callback returning a detached local future.
- `register_host`: callback with runtime access while constructing a detached
  future. Allocate any returned objects before returning the future.
- `register_special`: callback with raw AST arguments, context, options, and
  evaluator access. The callback controls which expressions are evaluated.
- `register_vararg_host`: template-based positional/named/typed argument
  processing followed by a callback with runtime access.

Ordinary asynchronous evaluation and reactive streams are in scope.
The core uses local futures and does not require Tokio or an implicit executor.
Host callbacks may perform effects, but the core has no database, filesystem,
process-execution, or network integration. Output functions append to
`Runtime::output`, which the host may consume.

## Streams

`create_stream` returns `Value::Stream` with one creator reference. Hosts push
updates through `stream_next` or `stream_next_async`; `stream_value` reads the
current value. `stream_subscribe` returns an explicit `StreamSubscription` for
`stream_unsubscribe`. `stream_subscribe_host` also passes an immutable runtime
for inspecting compound values. Unsubscribing is idempotent; subscriptions do
not retain their source. `stream_retain` and `stream_release` manage ownership;
the final release detaches dependencies and invokes the optional disposer from
`create_stream_with_dispose`. Disposers also run when the owning runtime drops.
`stream_stats` exposes reference/listener counts and disposal state.

`unbox` lifts a `StreamResolver` over input streams. `StreamContext` roots the
lexical environment, AST literals (`with_asts`) and captured values (`with_values`)
for GC. Never capture a Runtime inside a resolver. Input occurrences each get
their own subscription, so `a+a` emits intermediate values on one update, as JS
does. The same selected child is reused without duplicate retains or emissions.

Stream payloads can be ordinary values, `Value::Promise`, or `Value::Stream`.
Unboxing streams does not await Promise arguments or results. It forwards a
selected child's values without recursively flattening their types. Promise-only
unboxing awaits arguments without a second Stream-detection pass. Final top-level
evaluation awaits a returned Promise, but never implicitly reads a returned
Stream. Use `resolve_value` explicitly to await a Promise-valued payload. Rust
futures require host polling; there is no background scheduler.

This preserves the current JS limitation for mixed operands: `stream() + promise()`
with current stream value `2` produces `"2[object Promise]"` immediately, even
when that Promise later resolves to `3`. Promise settlement alone does not
recompute the stream. Only the Promise-only path waits before calling the resolver.

The resolver's Rust future runs interpreter work; a language-visible asynchronous
result must be represented as `Value::Promise`, not implicitly awaited by the
resolver. Registered async callbacks preserve that representation once a stream
has been created. `call_value` applies callbacks directly; expression evaluation
and explicit `unbox` provide reactive argument handling.

Creation references are not implicitly transferred. Nested computed streams can
therefore remain subscribed after an outer release, matching the JS baseline.
Use a bounded runtime lifetime to dispose such graphs; GC traces live subscription
edges and cannot collect an active graph still reachable from a global source.
Initial construction failures do roll back retains. Disposed-stream operations
and direct JSON serialization of stream handles fail explicitly.
Host-specific stream object layouts are not reproduced: `toStr` uses ordinary
object coercion, while `str`/`jsonStringify` cannot serialize nested stream handles.

## Values and interchange

`Ast` is JSON-shaped syntax. `Value` additionally represents undefined, special
numbers, functions, dates, promises, and shared mutable collections. Values
referencing an arena belong to exactly one runtime; cloning a handle preserves
identity, not a deep copy. Hosts must not move handles between runtimes.

JSON interchange uses UTF-8. The test protocol reserves `$lpe` tagged objects
for values not representable in JSON, such as undefined and non-finite numbers.
These tagged objects are not ordinary application objects in that protocol.
Rust callers can construct ordinary objects directly through `Runtime::object`.

Cycles are supported in runtime graphs but cannot be serialized as JSON.
Serialization returns an error for cycles. Collection is explicit: retain
external values by passing them as roots to `collect_garbage`. Native closure
captures and pending futures are opaque to the tracer and require host roots.

## Regular expressions

String patterns in `re_match`, `words`, `update_in`, and vararg type matching
use the pure-Rust `regress` ECMAScript engine, without V8. `re_match` validates
flags and preserves global/sticky matching, captures, named groups, and `d`
indices. Unicode `u`/`v` matching and legacy code-unit matching are distinct;
the public input/output contract remains UTF-8.

Hosts can create a runtime-visible expression with `Runtime::regexp(pattern,
flags) -> Result<Value>`. The returned `Value::RegExp` is a typed arena handle,
not an ordinary hash. Its compiled matcher is reused across calls. No global
`RegExp` constructor is installed and there is no JSON wire tag for constructing
regexes. As with other native handles, callers must retain external values in
`collect_garbage` roots; handles must not be moved between runtimes.

```rust
let mut runtime = lpe::Runtime::new();
let pattern = runtime.regexp("(?<word>a+)", "dg")?;
runtime.set_global("pattern", pattern);
let matched = runtime.eval("invoke(pattern, \"test\", \"aa\")")?;
# Ok::<(), lpe::Error>(())
```

Safe reads expose own properties only. `lastIndex` is an own, writable,
non-enumerable, nondeletable property (deletion throws `TypeError`); `source`,
`flags`, and inherited methods are not exposed by `get_in` unless shadowed by
an own property. The safe setter defines own properties, so `source`, `flags`,
and boolean flag fields can be shadowed. Their live overrides affect inherited
`toString` in source-then-flags order, not the compiled matcher.
`invoke` and bound receiver dispatch provide
`test`, `exec`, `toString`, and `valueOf`. Own method overrides remain live;
inherited `test` respects a callable own `exec`. Matching uses UTF-16 offsets,
including named captures and `d` indices. Non-global matching still converts
`lastIndex` to a length before ignoring it. Empty matches do not automatically
advance `lastIndex`.

Typed regexes are accepted by `invoke(text, "match", pattern)`,
`invoke(text, "replace", pattern, replacement)`, and
`invoke(text, "replaceAll", pattern, replacement)`, including internal UTF-16
strings. Global LPE `replace` and `replaceAll` use the same regex path. Hosts
can call these through `call_host_callback(Value::Builtin("invoke"), ...)`;
no additional public callback API is required. String-pattern overloads are
unchanged.

`coerce_primitive_in(value, PrimitiveHint, env, options)` exposes narrow ordinary
primitive conversion for host algorithms that need default/number/string hint
ordering without immediately stringifying the result. `PrimitiveHint::Default`
uses number order except for Date; `Number` and `String` choose the explicit
order. Methods are read live and called at most once in that order. An array's
default `toString` invokes its live `join` once: a nonprimitive join result does
not restart conversion or retry `valueOf`. Numeric regex lengths/positions use
this helper. General arithmetic and the existing String evaluator entry point
are unchanged; no `Symbol.toPrimitive` reflection is introduced.

These paths target the converted-`flags` contract in
[ECMAScript 2024](https://tc39.es/ecma262/2024/multipage/text-processing.html#sec-regexp.prototype-@@replace),
observed with Node 26.13.0. Node 22.23.4 instead consults the `global` property
for match/replace; own `flags` string hooks therefore have different traces
and may produce different `lastIndex` effects on that older runtime. This is
an intentional Node-version compatibility boundary, not universal V8 parity.
`replaceAll` performs its global-flags preflight before input conversion, then
the replacement algorithm reads flags again. Global empty matches advance by
UTF-16 units or code points according to the converted `u`/`v` flags.

A callable own `exec` supplies live array-like match objects; noncallable `exec`
falls back to the compiled matcher. Replacement stages all result handles
before calling replacers, retaining identity and observing later mutations.
Length, position, captures, groups, and replacement values are converted in
algorithm order. Substitution supports dollar escapes, full match, prefix,
suffix, numbered captures, and named captures. Missing captures stay undefined
in callback arguments and substitute empty text. Callback Promise results are
not awaited. Raw thrown values retain their existing LPE error contract.

Additional own properties are enumerable, mutable, and GC-traced. String
conversion uses the regex literal and live string hooks. JSON serialization
omits `lastIndex` and inherited methods: a fresh regex serializes as `{}`.
Enumerable extras and own `toJSON` callbacks follow the ordinary serializer.
This does not add prototype reflection, arbitrary accessors, JavaScript `this`
binding, legacy `RegExp.prototype.compile`, the global constructor, or symbol
protocol customization. Other string-pattern functions are unchanged. It is not the full
JavaScript RegExp object/prototype surface.

`Runtime::call_host_callback` exposes the callback mode already used by JSON
conversion. It retains Promise results as objects, shares the active control
scope, and roots the function and arguments during the call. It still preserves
LPE's existing returned-function application behavior. Ordinary `call_value`
and `call_with_options` behavior is unchanged. The returned future may suspend
while executing the callback itself; the API is not a synchronous executor.

`Runtime::own_callable(&value, key) -> Result<Option<Value>>` lets hosts inspect
own callable properties on application objects, arrays, and typed RegExp values
without copying noncallable payloads. It checks the existing forbidden-key
policy, polls active controls, and charges a callable value and its owned
payload before cloning it. It neither invokes hooks nor starts a control scope.
Both an absent property and a present noncallable property return `None`; use
`has_own` to distinguish an explicit shadow from an inherited-method fallback.
Inherited methods and synthetic host-object methods are not returned. This is
a Rust host accessor, not a new LPE builtin or a prototype/reflection interface.

`Runtime::get_checked(&value, key) -> Result<Value>` reads the same values as
`get`, with forbidden-key validation and the active evaluation's controls.
It borrows object fields, array slots/properties, and RegExp fields, then charges
owned strings, UTF-16 units, and builtin/special names before copying them.
Arena handles remain shallow: their contents are neither copied nor traversed.
Synthetic JSON methods, callable names, string lengths, and UTF-16 indexed
characters preserve `get` results. Key bytes and UTF-16 units scanned in UTF-8
strings have cooperative work checkpoints. Generated strings/characters are
charged for their actual owned payload; stack values and shared handles require
no payload allocation. No callbacks are invoked and no control scope is started
or reset. Without an active scope, only the forbidden-key check is added to
`get`. The existing unchecked `get` API and its callers are unchanged. This host
accessor is not the interpreter's broader `safe_get` policy or a new LPE builtin.

`tests/host_regexp.rs`, `tests/host_regexp_controls.rs`,
`tests/host_regexp_string.rs`, and `tests/host_regexp_string_controls.rs` exercise the host
surface separately from the existing string-pattern differential fixtures.

Without opt-in controls, the historical checks remain between matches.
`RuntimeControls` adds same-thread host polling and deterministic work accounting
inside UTF-16/UCS-2 searches, plus bounded compiler input and compiler-input
polling. This is cooperative, not a hard time or heap quota. See
[Runtime controls](RUNTIME-CONTROLS.md) for the API, accounting coverage and gaps.

## Explicit exclusions

- Arbitrary JavaScript execution, prototypes, reflection, and native host objects.
- The JavaScript global `RegExp` constructor and its prototype/reflection
  surface. Typed host-created regexes and portable string-pattern operations
  are supported separately; neither exclusion waives their compatibility tests.
- Documentation APIs and data remain JS/V8-only: `makeDoc`,
  `makeDocForContextes`, `prepareContext`, `DOC`, `LOCALE_DOC`, `DOC_WARNINGS`,
  and `findDoc`. Rust provides neither these exports nor documentation metadata.
- Documentation helpers `generateSimpleHash` and `selectPerfectFunctionName`,
  and localization tooling `localizationUpdate`/`LOCALIZATION_OPTIONS`.
- Isolated surrogate input/output, which is outside the UTF-8 contract.

The JS-only runtime surface is specific, not a blanket exclusion of objects or
regular expressions:

| JS-only surface | Portable Rust behavior retained |
| --- | --- |
| Global `RegExp()` constructor and prototype/reflection APIs | Typed host-created regexes with `invoke` methods, plus string patterns in `re_match`, `words`, `update_in`, and vararg types, using `regress` |
| JS `new`, native `Array`/`Object`/`Date` constructors and prototypes | LPE arrays, hashes, tuples, dates, conversions, and datetime functions |
| `invoke`, `_call_obj_meth_`, `_get_obj_meth_`, and `~>` receiver dispatch with JS `this` binding | LPE member access, assignment, registered Rust callbacks, and parsing/deparsing that syntax |
| Native `console`, arbitrary JS host objects, execution and reflection | Portable JSON functions and LPE AST evaluation (`eval`, `eval_ast`, `eval_lpe`, `rep`) |

`fixtures/scope.json` lists excluded runtime names and reviewed source-test
declarations with reasons. The coverage checker validates each runtime test's
file, line, and full name; a moved or renamed exclusion fails validation.
Only runtime tests are excluded: parser tests in the same suite remain active.
Documentation-only files are excluded separately. All original JavaScript tests
still run, including JS-only cases; an exclusion is never counted as a Rust pass.

Runtime behavior, regex, or diagnostic differences are implementation gaps, not additional
scope exclusions. See the coverage inventory and regression tests before
treating the implementation as a drop-in replacement.
