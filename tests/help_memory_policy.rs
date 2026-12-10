#[test]
fn top_level_help_advertises_actual_memory_policy_and_context_limit() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_setun"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("  setun codex [options]"));
    assert!(text.contains("wasm-mem"), "memory policy missing from help");
    assert!(
        text.contains("--context-bytes"),
        "context byte limit missing from help"
    );
}
