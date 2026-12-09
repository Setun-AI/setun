#[test]
fn cli_help_exposes_scratch_and_trusted_checker_options() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_setun"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for token in [
        "wasm-run",
        "wasm-list",
        "wasm-fork",
        "work-verify",
        "--verify-spec",
        "--lean-bin",
    ] {
        assert!(help.contains(token), "help omitted {token}");
    }
}
