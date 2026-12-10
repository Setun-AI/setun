use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn checkpoint_fork_remaps_only_ancestry_and_never_reads_future() {
    let root = std::env::temp_dir().join(format!("setun-mem-fork-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt
        .start(
            "original user",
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
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"plan","children":["child"],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    rt.mem_command(&mut s, "child", json!({"op":"next"}))
        .unwrap();
    rt.mem_command(
        &mut s,
        "fact",
        json!({"op":"fact","text":"oldChildAlphaSource","evidence":[]}),
    )
    .unwrap();
    let checkpoint = rt.store.events(&s.id).unwrap().last().unwrap()["seq"]
        .as_i64()
        .unwrap();
    let version = s.memory.as_ref().unwrap().version;
    rt.mem_command(
        &mut s,
        "future",
        json!({"op":"fact","text":"FUTURE_SECRET","evidence":[]}),
    )
    .unwrap();
    let head = rt.store.mem_head("main").unwrap();
    let mut fork = rt.resume(&s.id, None, Some(checkpoint)).unwrap();
    assert_ne!(fork.memory.as_ref().unwrap().branch, "main");
    let records = rt
        .store
        .mem_records(&fork.memory.as_ref().unwrap().branch, version, None, 128)
        .unwrap();
    assert!(records.iter().any(|r| r["text"] == "oldChildAlphaSource"));
    assert!(!records.iter().any(|r| r["text"] == "FUTURE_SECRET"));
    rt.mem_command(
        &mut fork,
        "finish",
        json!({"op":"pop","result":"child done","evidence":[],"unresolved":[]}),
    )
    .unwrap();
    assert_eq!(rt.store.mem_head("main").unwrap(), head);
    rt.mem_command(
        &mut s,
        "original",
        json!({"op":"pop","result":"original done","evidence":[],"unresolved":[]}),
    )
    .unwrap();
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
