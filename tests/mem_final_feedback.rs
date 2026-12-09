use serde_json::json;
use setun::{
    model::{Config, Limits, Policy, message},
    runtime::Runtime,
};
#[test]
fn rejected_ordinary_final_preserves_task_and_emits_durable_provider_ready_feedback() {
    let root = std::env::temp_dir().join(format!("setun-final-feedback-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "goal",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::WasmMem,
                limits: Limits {
                    turns: 0,
                    ..Limits::default()
                },
            },
        )
        .unwrap();
    rt.mem_command(
        &mut state,
        "todo",
        json!({"op":"todo","title":"container","children":["unfinished"],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut state, "next", json!({"op":"next"}))
        .unwrap();
    let active = state.active.clone();
    state.pending_final = true;
    let draft = message("assistant", "premature final");
    state.frame_mut().messages.push(draft.clone());
    rt.store
        .commit(
            &state,
            "assistant",
            json!({"frame":state.active,"message":draft}),
        )
        .unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "turn_budget");
    assert_eq!(state.active, active);
    assert!(!state.pending_final);
    assert!(
        state.frame().messages.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("completion_rejected")
    );
    let loaded = rt.store.load(&state.id, None).unwrap();
    assert_eq!(loaded.active, active);
    assert!(!loaded.pending_final);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
