# setun-guest

Real Rhai interpreter compiled inside a freestanding Wasm module. Host receives explicit JSON state; host naming/persistence/forks are intentionally outside this crate. See [ABI.md](ABI.md) and [scratch syntax](../../docs/scratch-language.md).

## Rebuild and test

Prerequisites: Rust 1.95.0, `rustup target add wasm32-unknown-unknown`; Python 3 with `wasmtime==51.0.0` for the independent runtime proof.

```sh
export CARGO_TARGET_DIR=/your/build/cache
cargo test --manifest-path crates/setun-guest/Cargo.toml --locked
python3 crates/setun-guest/build.py
python3 crates/setun-guest/tests/wasm_proof.py
```

`build.py` runs locked `cargo build --target wasm32-unknown-unknown --release` and copies the generated binary to the committed `artifacts/setun_guest.wasm`. No native target outputs are shipped. Dependencies: Rhai 1.25.1 (default features off; std, serde, no_time, no_module, no_custom_syntax), Serde and serde_json; exact transitive versions are locked. Rhai/ahash uses build-time hash seeds, so this is a reproducible build procedure, not a claim of byte-identical clean rebuilds across environments. No runtime entropy or time sources are imported.

Evaluation includes constructing Rhai's engine and parsing the script on each request; only the Wasm module/instance is cached. No AST cache is implemented. Guest operation limits complement—not replace—host fuel and memory bounds. Host must not commit state after a trap, malformed response, or `ok:false`.

Malformed JSON cannot supply a recoverable state and returns null state with error. Invalid ABI pointers/lengths and oversized ABI output return zero. An allocation/OOM/stack/fuel trap requires host instance disposal, preserving the host's last committed state. JSON null maps to Rhai unit; integer inputs must fit signed i64 for Rhai conversion. The state/result JSON serialization is not a proof of language semantics or a Lean refinement; that is outside this guest's scope.
