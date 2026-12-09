use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
fn config() -> Config {
    Config {
        endpoint: "fixture://scripted".into(),
        model: "fixture".into(),
        key_env: "unused".into(),
        shell: false,
        policy: Policy::WasmMem,
        limits: Limits::default(),
    }
}
#[test]
fn real_large_episode_pages_survive_restart_and_reject_other_session() {
    let root = std::env::temp_dir().join(format!("setun-pages-runtime-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt.start("pages", config()).unwrap();
    rt.mem_command(
        &mut state,
        "todo",
        json!({"op":"todo","title":"child","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut state, "next", json!({"op":"next"}))
        .unwrap();
    let task = state.active.clone();
    state
        .frame_mut()
        .messages
        .push(json!({"role":"assistant","content":"Ä".repeat(160000)}));
    rt.mem_command(
        &mut state,
        "pop",
        json!({"op":"pop","result":"done","evidence":[],"unresolved":[]}),
    )
    .unwrap();
    let id = state.id.clone();
    drop(rt);
    let mut rt = Runtime::open(&root, false).unwrap();
    let state = rt.resume(&id, None, None).unwrap();
    let page = rt.mem_evidence_page(&state, &task, 0, 4096).unwrap();
    assert_eq!(page["bytes"], 4096);
    assert!(page["total_bytes"].as_u64().unwrap() > 262144);
    let handle = page["source_sha256"].as_str().unwrap();
    assert!(
        rt.mem_evidence_page(&state, handle, 4096, 4096).unwrap()["text"]
            .as_str()
            .unwrap()
            .contains('Ä')
    );
    let other = rt.start("other", config()).unwrap();
    assert!(rt.mem_evidence_page(&other, handle, 0, 4096).is_err());
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
