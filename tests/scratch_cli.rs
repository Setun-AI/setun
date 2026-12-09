use serde_json::Value;
use std::{path::Path, process::Command};

fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_setun"))
        .arg(args[0])
        .arg("--workspace")
        .arg(root)
        .args(&args[1..])
        .output()
        .unwrap()
}
fn success(root: &Path, args: &[&str]) -> Value {
    let output = cli(root, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn scratch_survives_restart_and_forks_without_aliasing() {
    let root = std::env::temp_dir().join(format!("setun-scratch-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let init = success(
        &root,
        &[
            "wasm-run",
            "--name",
            "numbers",
            "--code",
            "state.values = [1, 2, 3]; 0",
        ],
    );
    assert!(init["execution_handle"].as_str().is_some());
    let sum = success(
        &root,
        &[
            "wasm-run",
            "--name",
            "numbers",
            "--code",
            "let total = 0; for n in state.values { total += n; } total",
        ],
    );
    assert_eq!(sum["result"], 6);
    success(&root, &["wasm-fork", "--name", "numbers", "--to", "branch"]);
    success(
        &root,
        &[
            "wasm-run",
            "--name",
            "branch",
            "--code",
            "state.values.push(4); 0",
        ],
    );
    let failed = cli(
        &root,
        &[
            "wasm-run",
            "--name",
            "numbers",
            "--code",
            "state.values.push(99); throw \"rollback\";",
        ],
    );
    assert!(!failed.status.success());
    let sum = success(
        &root,
        &[
            "wasm-run",
            "--name",
            "numbers",
            "--code",
            "let total = 0; for n in state.values { total += n; } total",
        ],
    );
    assert_eq!(sum["result"], 6);
    let branch = success(
        &root,
        &[
            "wasm-run",
            "--name",
            "branch",
            "--code",
            "let total = 0; for n in state.values { total += n; } total",
        ],
    );
    assert_eq!(branch["result"], 10);
    std::fs::remove_dir_all(root).unwrap();
}
