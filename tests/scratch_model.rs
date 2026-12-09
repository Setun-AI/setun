use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn scripted_model_decisions_execute_real_guest_and_lean() {
    let root = std::env::temp_dir().join(format!("setun-model-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "fixture-wasm-work",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "deterministic-fixture-not-a-model".into(),
                key_env: "SETUN_TEST_UNUSED_KEY".into(),
                shell: false,
                policy: Policy::RecoverableFrames,
                limits: Limits {
                    tokens: 1_000_000,
                    ..Limits::default()
                },
            },
        )
        .unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "completed");
    let machine = rt
        .store
        .machine(&state.id, "numbers")
        .unwrap()
        .expect("fixture must really call guest");
    assert_eq!(machine["state"]["values"], serde_json::json!([1, 2, 3]));
    let events = rt.store.events(&state.id).unwrap();
    let outputs: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "tool_completed")
        .collect();
    assert!(
        outputs
            .iter()
            .any(|e| e["data"]["output"]["result"]["verified"] == true),
        "no real accepted verification artifact"
    );
    assert!(
        outputs
            .iter()
            .any(|e| e["data"]["output"]["result"]["error"].is_string()),
        "wrong guest result must fail"
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
