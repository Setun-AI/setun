use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn real_wasm_memory_enters_returns_and_restores_finding() {
    let root = std::env::temp_dir().join(format!("setun-mem-e2e-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt
        .start(
            "USER_CONSTRAINT: preserve",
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
        &mut state,
        "c1",
        json!({"op":"todo","title":"plan","children":["first","second"],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut state, "c2", json!({"op":"next"}))
        .unwrap();
    rt.mem_command(&mut state, "c3", json!({"op":"next"}))
        .unwrap();
    let first = state.active.clone();
    rt.mem_command(
        &mut state,
        "c4",
        json!({"op":"think","text":"UNIQUE_CHILD_FINDING","evidence":[]}),
    )
    .unwrap();
    rt.mem_command(
        &mut state,
        "c5",
        json!({"op":"pop","result":"first complete","evidence":[],"unresolved":[]}),
    )
    .unwrap();
    assert_ne!(state.active, first);
    assert!(
        !serde_json::to_string(&state.frame().messages)
            .unwrap()
            .contains("UNIQUE_CHILD_FINDING")
    );
    rt.mem_command(&mut state, "c6", json!({"op":"next"}))
        .unwrap();
    let id = state.id.clone();
    drop(rt);
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut state = rt.resume(&id, None, None).unwrap();
    let found = rt
        .mem_command(
            &mut state,
            "c7",
            json!({"op":"recall","query":"UNIQUE_CHILD_FINDING","cursor":null}),
        )
        .unwrap();
    assert!(found.to_string().contains("UNIQUE_CHILD_FINDING"));
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
