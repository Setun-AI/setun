//! Scripted tool decisions; actual WASM reducer and durable coordinator, no mocked VM.
use serde_json::{Value, json};
use setun::{
    model::{Call, Config, Limits, Policy, State},
    runtime::Runtime,
};
fn command(rt: &mut Runtime, state: &mut State, id: &str, operation: Value) {
    let call = Call {
        id: id.into(),
        name: "mem".into(),
        arguments: json!({"operation":operation}).to_string(),
    };
    let message = json!({"role":"assistant","content":null,"tool_calls":[{"id":id,"type":"function","function":{"name":"mem","arguments":call.arguments}}]});
    state.frame_mut().messages.push(message.clone());
    state.inflight = Some(call);
    rt.store
        .commit(
            state,
            "assistant",
            json!({"frame":state.active,"message":message,"fixture_decisions":true}),
        )
        .unwrap();
    rt.mem_command(state, id, operation).unwrap();
}
#[test]
fn thousand_completed_children_bound_real_working_wire_cache() {
    let root = std::env::temp_dir().join(format!("setun-mem-resident-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "USER_CONSTRAINT",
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
    let mut max_snapshot = 0;
    for n in 0..1000 {
        command(
            &mut rt,
            &mut state,
            &format!("{n}-todo"),
            json!({"op":"todo","title":"work","children":[],"parent_id":null}),
        );
        command(
            &mut rt,
            &mut state,
            &format!("{n}-next"),
            json!({"op":"next"}),
        );
        state
            .frame_mut()
            .messages
            .push(json!({"role":"assistant","content":"x".repeat(4096)}));
        command(
            &mut rt,
            &mut state,
            &format!("{n}-pop"),
            json!({"op":"pop","result":"x".repeat(512),"evidence":[],"unresolved":[]}),
        );
        let size = serde_json::to_vec(&state).unwrap().len();
        max_snapshot = max_snapshot.max(size);
        assert!(size < 65536, "resident state grew at child {n}: {size}");
    }
    assert_eq!(state.frames.len(), 1);
    println!(
        "{}",
        json!({"completed_tasks":1000,"memory_commands":rt.store.mem_head("main").unwrap(),"max_snapshot_bytes":max_snapshot,"resident_frames":state.frames.len(),"guest_input_cap_bytes":262144})
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
