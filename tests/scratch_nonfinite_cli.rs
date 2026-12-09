use std::process::Command;
#[test]
fn cli_nonfinite_guest_result_rejects_state_mutation() {
    let root = std::env::temp_dir().join(format!("setun-nonfinite-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_setun"))
            .arg(args[0])
            .arg("--workspace")
            .arg(&root)
            .args(&args[1..])
            .output()
            .unwrap()
    };
    let init = call(&["wasm-run", "--name", "finite", "--code", "state.n = 1; 0"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let before = call(&["wasm-list"]);
    assert!(before.status.success());
    let bad = call(&[
        "wasm-run",
        "--name",
        "finite",
        "--code",
        "state.n = 2; 0.0 / 0.0",
    ]);
    assert!(
        !bad.status.success(),
        "nonfinite result was accepted: {}",
        String::from_utf8_lossy(&bad.stdout)
    );
    let after = call(&["wasm-list"]);
    assert_eq!(
        before.stdout, after.stdout,
        "nonfinite result mutated machine head"
    );
    std::fs::remove_dir_all(root).unwrap();
}
