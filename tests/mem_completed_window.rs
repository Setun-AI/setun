use serde_json::{Value, json};
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn recent_completed_window_is_scoped_bounded_and_catalog_keeps_full_literals() {
    let root =
        std::env::temp_dir().join(format!("setun-completed-window-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let cfg = Config {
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
    };
    let mut s = rt.start("preserve original", cfg).unwrap();
    rt.mem_command(&mut s,"other-plan",json!({"op":"todo","title":"unrelated container","children":["unrelated child"],"parent_id":null})).unwrap();
    rt.mem_command(&mut s, "other-enter", json!({"op":"next"}))
        .unwrap();
    let other = s.active.clone();
    rt.mem_command(&mut s, "other-child", json!({"op":"next"}))
        .unwrap();
    let excluded = s.active.clone();
    rt.mem_command(
        &mut s,
        "other-pop",
        json!({"op":"pop","result":"unrelated private subtree","evidence":[],"unresolved":[]}),
    )
    .unwrap();
    rt.mem_command(
        &mut s,
        "other-close",
        json!({"op":"pop","result":"unrelated container complete","evidence":[],"unresolved":[]}),
    )
    .unwrap();
    let titles = (0..21).map(|i| format!("work {i}")).collect::<Vec<_>>();
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"relevant container","children":titles,"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    let literal = "literal Ä exact  \n".repeat(100);
    let mut ids = vec![];
    for i in 0..20 {
        rt.mem_command(&mut s, &format!("enter-{i}"), json!({"op":"next"}))
            .unwrap();
        ids.push(s.active.clone());
        rt.mem_command(
            &mut s,
            &format!("pop-{i}"),
            json!({"op":"pop","result":literal,"evidence":[],"unresolved":[]}),
        )
        .unwrap();
    }
    rt.mem_command(&mut s, "last", json!({"op":"next"}))
        .unwrap();
    rt.drive(&mut s).unwrap();
    let events = rt.store.events(&s.id).unwrap();
    let e = events
        .iter()
        .find(|e| e["kind"] == "provider_request")
        .unwrap();
    let bytes = rt
        .store
        .read_artifact(e["data"]["prompt_sha256"].as_str().unwrap())
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let data = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_str())
        .filter_map(|v| serde_json::from_str::<Value>(v).ok())
        .find(|v| v.get("untrusted_task_data").is_some())
        .unwrap();
    let data = &data["untrusted_task_data"];
    let completed = data["completed"].as_array().unwrap();
    assert_eq!(completed.len(), 16);
    assert!(
        completed
            .iter()
            .all(|c| ids[4..].iter().any(|id| c["task_id"] == *id))
    );
    assert!(
        completed
            .iter()
            .all(|c| c["task_id"] != excluded && c["task_id"] != other)
    );
    assert!(
        completed
            .iter()
            .all(|c| c["result"].as_str().unwrap().len() <= 1024)
    );
    let h = data["completed_catalog"]["handle"].as_str().unwrap();
    let catalog: Value = serde_json::from_slice(&rt.store.read_artifact(h).unwrap()).unwrap();
    assert_eq!(catalog["records"].as_array().unwrap().len(), 16);
    assert!(
        catalog["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["result"] == literal)
    );
    assert!(rt.mem_evidence_page(&s, h, 0, 1024).is_ok());
    assert!(bytes.len() + 4096 <= s.context_bytes);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
