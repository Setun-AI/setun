# Persistent scratch language

`wasm_run({code, name?, fuel?, reset?})` is the intended host-facing interface. The guest receives `{script: code, state}`; the host owns machine names, list/fork, reset and durable storage. Gnosh's `gnovm_run` likewise evaluates statements and a trailing value, captures printed output, and preserves named state transactionally. This replacement uses explicit JSON `state`, not persistent language globals or chain realms.

Rhai is interpreted **inside the compiled WebAssembly guest**; scripts never invoke a compiler on the host. Syntax is JS-like but not JavaScript:

```text
// First evaluation with state = {}
state.count = 0;
state.squares = [];
for n in 0..5 {
    if n % 2 == 0 { state.squares.push(n * n); }
    state.count += 1;
}
print(state.squares);
state.count // trailing expression is result; no trailing semicolon
```

Next call: `state.count += 1; state.count`. `let x = ...` defines an ephemeral local. Maps use `#{key: value}`, arrays `[1, 2]`, null is `()`, strings use double quotes. Use `print(value)` for newline-terminated captured output. Functions, for/while loops and conditionals are real Rhai features. Only values assigned into `state` persist. A `throw "reason"`, syntax error, operation limit or unrepresentable JSON value rolls back all state mutations. Output is diagnostic even on failure; a host must never commit failed state.

To fork, copy committed JSON state under another machine name. Later writes are independent. Guest memory snapshots are optional host-level machinery, not necessary for durable state. Drop/reinstantiate a trapped guest and preserve the last committed host state.

See `crates/setun-guest/ABI.md` for byte ownership, limits and build commands. No relative performance claims are made: measure Wasm module compilation, instantiation, and cached-script evaluation separately from the native build. No runtime filesystem/network/clock/random APIs are exposed.
