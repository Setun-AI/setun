use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn protected_prompt_and_schema_envelope_cannot_silently_overflow_context() {
    let root = std::env::temp_dir().join(format!("setun-mem-budget-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            &"p".repeat(12000),
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::WasmMem,
                limits: Limits::default(),
            },
        )
        .unwrap();
    state.context_bytes = 8000;
    assert!(
        rt.drive(&mut state)
            .unwrap_err()
            .to_string()
            .contains("context")
    );
    assert_eq!(state.usage.turns, 0);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
