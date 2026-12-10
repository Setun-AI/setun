use serde_json::{Value, json};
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
        limits: Limits {
            turns: 1,
            tools: 100,
            tokens: 1000000,
            seconds: 120,
        },
    }
}
fn request(rt: &Runtime, id: &str) -> Value {
    let events = rt.store.events(id).unwrap();
    let e = events
        .iter()
        .find(|e| e["kind"] == "provider_request")
        .unwrap();
    serde_json::from_slice(
        &rt.store
            .read_artifact(e["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap()
}
#[test]
fn completed_sibling_result_and_archive_reach_real_provider() {
    let root = std::env::temp_dir().join(format!("setun-live-completed-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("original chronological goal", config()).unwrap();
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"container","children":["first","second"],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "container", json!({"op":"next"}))
        .unwrap();
    rt.mem_command(&mut s, "first", json!({"op":"next"}))
        .unwrap();
    let first = s.active.clone();
    rt.mem_command(&mut s,"pop",json!({"op":"pop","result":"prior compact result retained literally","evidence":[],"unresolved":[]})).unwrap();
    let archive = rt.store.mem_episodes("main", &s.id, &first).unwrap()[0]["archive"]
        .as_str()
        .unwrap()
        .to_owned();
    rt.mem_command(&mut s, "second", json!({"op":"next"}))
        .unwrap();
    rt.drive(&mut s).unwrap();
    let body = request(&rt, &s.id);
    let data = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_str())
        .filter_map(|t| serde_json::from_str::<Value>(t).ok())
        .find(|v| v.get("untrusted_task_data").is_some())
        .unwrap();
    let completed = data["untrusted_task_data"]["completed"].as_array().unwrap();
    assert!(
        completed.iter().any(|c| c["task_id"] == first
            && c["result"] == "prior compact result retained literally"
            && c["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["handle"] == archive)),
        "missing completed sibling: {data}"
    );
    assert_eq!(first.len(), 32);
    assert_eq!(archive.len(), 64);
    assert!(rt.mem_evidence_page(&s, &archive, 0, 100).is_ok());
    let catalog = data["untrusted_task_data"]["completed_catalog"]["handle"]
        .as_str()
        .unwrap();
    assert!(rt.mem_evidence_page(&s, catalog, 0, 1024).is_ok());
    assert!(serde_json::to_vec(&body).unwrap().len() + 4096 <= s.context_bytes);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn large_model_inspection_keeps_text_and_navigation_on_provider_wire() {
    let root = std::env::temp_dir().join(format!("setun-live-page-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("page evidence", config()).unwrap();
    let raw = "literal evidence Ä with exact spacing  \n".repeat(8000);
    let h = rt.store.artifact(raw.as_bytes()).unwrap();
    s.frame_mut().evidence.push(h.clone());
    let args = json!({"handle":h,"offset":0,"limit":65536}).to_string();
    s.frame_mut().messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":"page","type":"function","function":{"name":"inspect_evidence","arguments":args}}]}));
    s.pending.push(setun::model::Call {
        id: "page".into(),
        name: "inspect_evidence".into(),
        arguments: args,
    });
    rt.store
        .commit(
            &s,
            "assistant",
            json!({"frame":s.active,"message":s.frame().messages.last().unwrap()}),
        )
        .unwrap();
    rt.drive(&mut s).unwrap();
    let body = request(&rt, &s.id);
    let tool = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap();
    let content = tool["content"].as_str().unwrap();
    let view: Value = serde_json::from_str(content).unwrap();
    assert!(
        view["result"]["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("literal evidence Ä")),
        "targeted page became opaque: {content}"
    );
    assert!(view["result"].get("hex").is_none());
    let n = view["result"]["next_offset"].as_u64().unwrap() as usize;
    assert!(n > 0 && n <= 65536);
    assert_eq!(view["result"]["text"], &raw[..n]);
    assert!(content.len() <= 8192);
    assert!(serde_json::to_vec(&body).unwrap().len() + 4096 <= s.context_bytes);
    assert_eq!(rt.store.read_artifact(&h).unwrap(), raw.as_bytes());
    let other = rt.start("other", config()).unwrap();
    assert!(rt.mem_evidence_page(&other, &h, 0, 100).is_err());
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
