use std::process::Command;
#[test]
fn cli_lists_only_requested_session() {
    let root = std::env::temp_dir().join(format!("setun-list-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let store = setun::store::Store::open(&root, false).unwrap();
    store
        .commit_machine(
            "cli",
            "cli",
            "m",
            &serde_json::json!({"n":1}),
            &serde_json::json!({"result":1}),
        )
        .unwrap();
    drop(store);
    let out = Command::new(env!("CARGO_BIN_EXE_setun"))
        .args(["wasm-list", "--workspace", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["machines"].as_array().unwrap().len(), 1);
    std::fs::remove_dir_all(root).unwrap();
}
