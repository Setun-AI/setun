# Native host API

Path dependency `setun-wasm = { path = "crates/setun-wasm" }`.

```rust
let rt = setun_wasm::Runtime::new(setun_wasm::Limits::default())?;
let guest = rt.compile(&std::fs::read("setun_guest.wasm")?)?; // once
let response = rt.invoke_json(&guest, &serde_json::json!({
  "script": "state.n = 6; state.n * 7", "state": {}
}))?;
assert_eq!(response.output["result"], 42);
// Alternative rt.run_json(module_bytes, exact_input_bytes, requested_fuel).
```

`JsonResponse { output: Value, output_bytes: Vec<u8>, receipt: Receipt }` is serde serializable. Receipt fields: abi,module_hash,input_hash,prestate_hash,output_hash,poststate_hash,fuel_consumed. Module/input/output hashes are exact-byte SHA256 lowercase hex. State hashes are SHA256 of serde_json::to_vec(value["state"]); serde_json default sorted object keys, compact encoding. ABI `setun-json-v1` high32 output ptr / low32 len.

Default64MiB memory,100M fuel (1M demonstrably exhausted by normal Rhai). Per-call requested fuel must be positive and <=configured fuel. One instance/memory/table,65536 table elements,8MiB module,1MiB input,4MiB output. Zero imports. Fresh store+instance per eval; engine+8-entry compiled cache per runtime. `compile()` handle should be retained to avoid repeated input hashing. Parent owns named durableJSON state, forks, committing state only if output.ok==true, and proof checking. Host returns guest-declared failures as JSON rather than pretending they're host traps.

The real-guest test defaults to the sibling `../setun-guest/artifacts/setun_guest.wasm` relative to this crate. Set `SETUN_GUEST_WASM=/absolute/path/to/setun_guest.wasm` to use another build; the test never silently skips.

Actual real Rust/Rhai guest test passed result42,state.n6 (`evidence/05-json-green.log`). Earlier RED logs retained. Standalonecrate workspace avoids rootchanges. Initial raw step API is ancillary and not yet resumable; do not integrate it as durablemachine API.
