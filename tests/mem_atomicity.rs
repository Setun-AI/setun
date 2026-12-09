use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
    store::Store,
};

#[test]
fn memory_records_session_receipt_and_invocation_share_one_commit() {
    let root = std::env::temp_dir().join(format!("setun-atomic-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut runtime = Runtime::open(&root, false).unwrap();
    let mut state = runtime
        .start(
            "retain user request",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::RecoverableFrames,
                limits: Limits::default(),
            },
        )
        .unwrap();
    let id = state.id.clone();
    state.status = "atomic-marker".into();
    let writes = vec![("task".to_string(), json!({"id":"task"}))];
    let receipt = json!({"kind":"mem_execution_v1","input_sha256":"test","output_sha256":"test"});
    assert!(
        runtime
            .store
            .commit_mem_transition(
                "main",
                0,
                "command",
                "args",
                &writes,
                &json!({"ok":true}),
                &state,
                &receipt,
                Some("before_commit")
            )
            .is_err()
    );
    assert_eq!(runtime.store.mem_head("main").unwrap(), 0);
    assert_ne!(
        runtime.store.load(&id, None).unwrap().status,
        "atomic-marker"
    );
    assert!(
        runtime
            .store
            .commit_mem_transition(
                "main",
                0,
                "command",
                "args",
                &writes,
                &json!({"ok":true}),
                &state,
                &receipt,
                Some("after_commit")
            )
            .is_err()
    );
    drop(runtime);
    let mut store = Store::open(&root, false).unwrap();
    let mut stale = store.load(&id, None).unwrap();
    stale.memory = Some(setun::model::MemoryCursor {
        branch: "main".into(),
        version: 0,
        task: None,
        goals: vec![],
    });
    assert!(
        store
            .commit(&stale, "stale_cleanup", json!({"error":"after commit"}))
            .is_err()
    );
    assert_eq!(store.mem_head("main").unwrap(), 1);
    assert_eq!(store.load(&id, None).unwrap().status, "atomic-marker");
    let outcome = store
        .mem_invocation("main", "command", "args")
        .unwrap()
        .unwrap();
    assert_eq!(outcome["result"]["ok"], true);
    assert_eq!(
        store
            .execution(outcome["receipt"].as_str().unwrap())
            .unwrap(),
        receipt
    );
    assert_eq!(
        store
            .commit_mem_transition(
                "main",
                0,
                "command",
                "args",
                &writes,
                &json!({"ok":true}),
                &state,
                &receipt,
                None
            )
            .unwrap(),
        outcome
    );
    assert_eq!(store.mem_head("main").unwrap(), 1);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
