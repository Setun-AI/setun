use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn repeated_provider_call_id_is_a_new_host_identified_command() {
    let root = std::env::temp_dir().join(format!("setun-mem-repeat-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "fixture-mem-root",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "repeat-memory-id".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::WasmMem,
                limits: Limits {
                    turns: 24,
                    tools: 32,
                    tokens: 1000000,
                    seconds: 120,
                },
            },
        )
        .unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "completed");
    assert_eq!(state.memory.as_ref().unwrap().version, 10);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
