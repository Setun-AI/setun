use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn budget_stop_releases_cursor_without_completion_and_new_session_continues_facts() {
    let root = std::env::temp_dir().join(format!("setun-recover-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let cfg = Config {
        endpoint: "fixture://scripted".into(),
        model: "fixture".into(),
        key_env: "unused".into(),
        shell: false,
        policy: Policy::WasmMem,
        limits: Limits {
            turns: 0,
            tools: 100,
            tokens: 100000,
            seconds: 120,
        },
    };
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("first", cfg.clone()).unwrap();
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"continue me","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    let task = s.active.clone();
    rt.mem_command(
        &mut s,
        "fact",
        json!({"op":"fact","text":"oldChildAlphaSource","evidence":[]}),
    )
    .unwrap();
    rt.drive(&mut s).unwrap();
    assert_eq!(s.memory.as_ref().unwrap().task.as_ref(), Some(&task));
    assert_ne!(s.status, "completed");
    drop(rt);
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut next = rt.start("continue", cfg).unwrap();
    rt.mem_command(&mut next, "enter-new", json!({"op":"next"}))
        .unwrap();
    assert_eq!(next.active, task);
    let facts = rt
        .mem_command(
            &mut next,
            "recall",
            json!({"op":"recall","query":"oldChildAlphaSource","cursor":null}),
        )
        .unwrap();
    assert_eq!(facts["facts"].as_array().unwrap().len(), 1);
    assert!(
        rt.resume(&s.id, Some("stale original cannot steal"), None)
            .is_err()
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
