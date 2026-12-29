# Evaluator integration contract

LPE expressions use checked property access and callable dispatch by default.
Applications should account for the following behavior when supplying contexts
and callbacks.

## Data access

- `get_in()` evaluates its input expressions once and traverses own data
  properties. Retrieved values and path elements are never evaluated again.
- Array paths, separate path arguments, and quoted context names are supported.
- Data lookups accept strings, numbers and `undefined`. An `undefined` key
  looks up the property named `"undefined"`. Other key types count as a
  missing property without conversion. A miss returns `undefined` or the
  fallback passed to `get`. An existing property with value `undefined`
  does not use the fallback.
- Inherited data properties are ignored. Accessors, reserved prototype keys,
  and function implementation metadata are unavailable to expressions.
- Writes, deletions, bindings and method calls require string or numeric
  keys. Invalid key types raise `TypeError`. Reserved names still raise
  `LPESecurityError`, including in a lookup path after a missing key.

```js
const context = {user: {roles: ['reader']}};
lpe.eval_lpe('get_in(user, ["roles", 0])', context); // 'reader'
```

## Calls and callbacks

LPE closures and ordinary application callbacks remain supported. `invoke` and
`~>` preserve the receiver for own application methods and supported built-in
methods. Native callables are limited to approved built-ins; native code
generation, reflection, and opaque bound functions are unsupported. The LPE
functions `eval`, `rep`, and `define` continue to interpret LPE expressions.

Special forms can only be dispatched by the evaluator; they cannot be invoked
through ordinary callbacks, `apply`, or construction with caller-supplied
contexts and evaluation options.

The same checks apply to higher-order callbacks, promise results, stream
values, and own `whenReady` callbacks. Security policy violations raise
`LPESecurityError` with code `LPE_SECURITY`.

`JSON.stringify` applies the same callback checks to `toJSON` and replacer
functions. Own `toJSON` methods on application objects and ordinary functions
are supported, as is the built-in `Date.prototype.toJSON` method. Callbacks
retain their receivers and arguments; array traversal uses the initial length
even when a callback changes it. Boxed BigInt values require a callback to
convert them before serialization, just as with native `JSON.stringify`.
Native `JSON.rawJSON` values are preserved when the JavaScript runtime supports
that API.

> [!NOTE]
> Safe-mode JSON serialization now rejects inherited application `toJSON`
> methods, including methods defined on a class prototype, and property
> accessors. Earlier LPE versions delegated these calls to native
> `JSON.stringify`, which could invoke them. Supply `toJSON` as an own data
> property of the instance, or provide plain JSON data. This restriction does
> not change the behavior of explicitly enabled trusted (`unsafe`) evaluation.

Host callbacks are trusted application code. Expose only reviewed operations
and pass untrusted request data as plain JSON. Proxies, executable accessors,
and custom coercion hooks are outside the data contract. Initialize the
library in a trusted realm with intact built-ins. Integrations using bound or
unsupported native callbacks should provide a reviewed ordinary JavaScript
wrapper for the specific permitted operation.

The host remains responsible for authorization and resource limits. Do not
fall back to an unrestricted evaluator after a rejected operation.

## Trusted expressions (`unsafe`)

A trusted host may opt out of the checks for an individual evaluation:

```js
lpe.eval_lpe('window ~> alert("Hello")', {window}, {unsafe: true});
lpe.eval_lisp(ast, context, {unsafe: true});
```

Only the boolean `true` enables this mode. The default remains checked.
Unsafe mode permits native code generation, globals, accessors, inherited
members and bound callbacks. Use it only where expression authors already
have permission to run arbitrary JavaScript, such as trusted dashboard code.
Never derive this option from HTTP parameters, expression data or user claims.
It must not be used to process server-side filters from untrusted callers.

The mode belongs to the evaluation, not global state. LPE `set_options` cannot
change it. Nested evaluation, closures, promises and stream updates retain the
original mode; changing the caller's options object after the call has no effect.
Unsafe LPE closures and unsafe library functions cannot be passed into checked
evaluation, including application objects with an unsafe `then` callback.
Checked evaluation rejects inherited `then` callbacks and `then` accessors.
Promises already created by trusted host code may have invoked their callbacks
before reaching LPE; the evaluator cannot undo those host-side effects.
Ordinary host callbacks remain trusted: a callback that explicitly
starts an unsafe evaluator grants that capability to its caller.

Exported `STDLIB` remains checked. Custom special forms must forward their
received options to nested evaluation and to `unbox(args, resolve, adapter,
options)` when opting into unsafe behavior. There is no change to the default
behavior of the existing three-argument `unbox` API.

To delegate a custom form to the matching built-in implementation, use
`getStdlib(options)[name]` instead of `STDLIB[name]`. For example:

```js
const context = {'sf:.-': (ast, ctx, options) =>
  lpe.eval_lisp([lpe.getStdlib(options)['.-'], ...ast], ctx, options)};
```

## Build and validation

Run `npm run build` before `npm test`; tests consume `dist/lpe.js`. Boundary
coverage is in `test/test-security.js` and `test/test-streams.js`. Bundle loading
and LPE closures are also tested with native string compilation disabled.

Deploy the rebuilt bundle to every consumer, including vendored copies.
