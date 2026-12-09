use setun_wasm::{Limits, Runtime};
#[test]
fn json_abi_real_guest() {
    let rt = Runtime::new(Limits::default()).unwrap();
    let path = std::env::var_os("SETUN_GUEST_WASM")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../setun-guest/artifacts/setun_guest.wasm")
        });
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("real guest artifact {} unavailable: {error}; set SETUN_GUEST_WASM for an isolated component worktree", path.display()));
    let guest = rt.compile(&bytes).unwrap();
    let out = rt
        .invoke_json(
            &guest,
            &serde_json::json!({"script":"state.n = 6; state.n * 7", "state":{}}),
        )
        .unwrap();
    assert_eq!(out.output["result"], 42);
    assert_eq!(out.output["state"]["n"], 6);
}
