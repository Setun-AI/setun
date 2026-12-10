use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
fn cfg() -> Config {
    Config {
        endpoint: "fixture://scripted".into(),
        model: "fixture".into(),
        key_env: "unused".into(),
        shell: false,
        policy: Policy::WasmMem,
        limits: Limits {
            turns: 1,
            tools: 100,
            tokens: 10000000,
            seconds: 120,
        },
    }
}
#[test]
fn nested_tasks_keep_one_canonical_user_set_in_bounded_state() {
    let root = std::env::temp_dir().join(format!("setun-nested-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start(&"original user ".repeat(100), cfg()).unwrap();
    for i in 0..16 {
        rt.mem_command(
            &mut s,
            &format!("todo-{i}"),
            json!({"op":"todo","title":format!("depth {i}"),"children":[],"parent_id":null}),
        )
        .unwrap();
        rt.mem_command(&mut s, &format!("enter-{i}"), json!({"op":"next"}))
            .unwrap();
        assert!(
            serde_json::to_vec(&s).unwrap().len() < 100000,
            "nested state exploded at depth {i}"
        );
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn actual_provider_preserves_late_conflicting_user_chronology_and_advertised_fact_scope() {
    let root = std::env::temp_dir().join(format!("setun-user-order-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("write A instead", cfg()).unwrap();
    rt.mem_command(
        &mut s,
        "fact",
        json!({"op":"fact","text":"oldChildAlphaSource","evidence":[]}),
    )
    .unwrap();
    let mut s = rt.resume(&s.id, Some("write B instead"), None).unwrap();
    rt.drive(&mut s).unwrap();
    let events = rt.store.events(&s.id).unwrap();
    let e = events
        .iter()
        .find(|e| e["kind"] == "provider_request")
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(
        &rt.store
            .read_artifact(e["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let users = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(
        users
            .iter()
            .position(|s| s.contains("write A instead"))
            .unwrap()
            < users
                .iter()
                .position(|s| s.contains("write B instead"))
                .unwrap(),
        "{users:?}"
    );
    let fact = rt
        .store
        .mem_records("main", 1, None, 128)
        .unwrap()
        .into_iter()
        .find(|r| r["text"] == "oldChildAlphaSource")
        .unwrap();
    let handle = setun::store::hash(&serde_json::to_vec(&fact).unwrap());
    assert!(
        rt.mem_evidence_page(&s, &handle, 0, 1024).is_ok(),
        "advertised fact handle not scoped"
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
