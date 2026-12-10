use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn scripted_provider_drives_real_memory_guest_and_valid_parent_projection() {
    let root = std::env::temp_dir().join(format!("setun-mem-provider-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "fixture-mem-root",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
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
    assert_eq!(state.memory.as_ref().unwrap().version, 9);
    assert_eq!(state.frames.len(), 1);
    for event in rt
        .store
        .events(&state.id)
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "provider_request")
    {
        assert_eq!(
            event["data"]["projection"]["estimator"],
            "serialized_utf8_bytes"
        );
        let bytes = rt
            .store
            .read_artifact(event["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for message in body["messages"].as_array().unwrap() {
            if let Some(text) = message["content"].as_str()
                && let Ok(data) = serde_json::from_str::<serde_json::Value>(text)
            {
                let outline = &data["untrusted_task_data"]["outline"];
                if outline["title"] == "fixture-mem-plan" {
                    assert_eq!(outline["children_counts"]["total"], 2);
                    assert_eq!(outline["children"].as_array().unwrap().len(), 2);
                    assert_eq!(outline["cursor_role"], "active_task_container");
                }
            }
        }
        assert!(bytes.len() + 4096 <= state.context_bytes);
    }
    for event in rt
        .store
        .events(&state.id)
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "mem_transition")
    {
        let receipt = rt
            .store
            .execution(event["data"]["outcome"]["receipt"].as_str().unwrap())
            .unwrap();
        assert_eq!(receipt["semantic_read_sha256"].as_str().unwrap().len(), 64);
        let input = rt
            .store
            .read_artifact(receipt["input_sha256"].as_str().unwrap())
            .unwrap();
        let output = rt
            .store
            .read_artifact(receipt["output_sha256"].as_str().unwrap())
            .unwrap();
        assert_eq!(setun::store::hash(&input), receipt["input_sha256"]);
        assert_eq!(setun::store::hash(&output), receipt["output_sha256"]);
        let replay = setun::scratch_vm::ScratchVm::new()
            .unwrap()
            .eval(&input, setun::scratch_vm::DEFAULT_FUEL)
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&replay).unwrap(),
            serde_json::from_slice::<serde_json::Value>(&output).unwrap()
        );
        assert_eq!(receipt["semantic_write_sha256"].as_str().unwrap().len(), 64);
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
