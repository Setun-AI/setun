# Scratch guest ABI v1

Standalone Rust/Rhai interpreter compiled into wasm32-unknown-unknown. No imports, WASI, filesystem, clocks or network.

Exports: `memory`, `alloc(i32)->i32`, `run(i32,i32)->i64` (plus Rust linker globals). `alloc` returns zero for rejected lengths (maximum 1 MiB). Only the most recent allocation is valid input; `run` checks its pointer and exact length, consumes it, and returns zero for invalid ABI calls. Output pointer is high 32 bits, byte length low 32 bits. Copy output before the next alloc/run; guest owns all buffers. No host deallocation needed. Maximum output 4 MiB. Host must bound memory (recommended 64 MiB) and fuel; discard/reinstantiate guest after a trap.

Input UTF-8 JSON: `{ "script": "state.n += 1; print(state.n); state.n", "state": {"n":0} }`.
Output JSON: `{ "ok": true, "state": {"n":1}, "result":1, "stdout":"1\n" }`; failures include `error` and return original input state with null result. Script mutations commit only if evaluation and JSON conversion both succeed. JSON null is Rhai unit. State is explicit; host associates it with machine names and handles durable writes/forks. Script variables are ephemeral. Host persistence should commit only `ok:true` output.

Limits: 100,000 operations, 64 KiB strings, 4096 array/map elements, 32 expression/call/JSON nesting, 64 KiB stdout, 256 KiB script. No module import or eval. Integer arithmetic is signed 64-bit checked; floats use Rhai f64 semantics. Before any lossy serde conversion, state and result are recursively checked for non-finite floats (NaN and positive/negative Infinity), including map/array descendants; rejection returns `ok:false`, null result and the original state. Finite floats remain supported; unsupported Rhai types still fail conversion. The pre-conversion walk permits depth at most 32, at most 4096 entries per container and a shared 8192-node budget across state and result. These are defense in depth, not replacements for host memory/fuel limits.

Build: `CARGO_TARGET_DIR=/external/path cargo build --manifest-path crates/setun-guest/Cargo.toml --target wasm32-unknown-unknown --release --locked`. Artifact: `artifacts/setun_guest.wasm` under this crate. Standalone manifest intentionally has its own workspace/lockfile.

## Versioned task memory

Input mode=mem and protocol_version=1 selects the typed reducer in this SAME compiled guest, with no imports. See docs/mem-protocol.md and setun-mem-protocol for the frozen contract. Success returns {ok:true,mem:MemResponse}; failure returns {ok:false,error} and no proposed writes. Memory inputs are bounded to512KiB,8192JSON nodes,32 depth and128 records per page. The host owns the durable catalog and must validate completeness against its database, not trust a model assertion.
