use serde_json::json;
use setun::{
    model::{Call, Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn frame_controls_cannot_bypass_memory_policy() {
    let root = std::env::temp_dir().join(format!("setun-mem-guard-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "guard",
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
    state.pending.push(Call {
        id: "legacy".into(),
        name: "push_frame".into(),
        arguments: json!({"task":"bypass"}).to_string(),
    });
    state.frame_mut().messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":"legacy","type":"function","function":{"name":"push_frame","arguments":"{}"}}]}));
    rt.drive(&mut state).unwrap();
    assert_eq!(state.frames.len(), 1);
    assert!(
        state.frame().messages.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("mem")
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
