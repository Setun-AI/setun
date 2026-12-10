use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn runtime_postcommit_delivery_fault_reloads_accepted_state_before_cleanup() {
    let root = std::env::temp_dir().join(format!("setun-mem-delivery-{}", setun::control::id()));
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
                limits: Limits::default(),
            },
        )
        .unwrap();
    rt.set_mem_fault(Some("after_commit")).unwrap();
    let op = json!({"op":"todo","title":"one","children":[],"parent_id":null});
    rt.mem_command(&mut state, "c", op.clone()).unwrap();
    assert_eq!(state.memory.as_ref().unwrap().version, 1);
    rt.store.commit(&state, "cleanup", json!({})).unwrap();
    rt.set_mem_fault(None).unwrap();
    rt.mem_command(&mut state, "c", op).unwrap();
    assert_eq!(rt.store.mem_head("main").unwrap(), 1);
    assert_eq!(
        rt.store
            .load(&state.id, None)
            .unwrap()
            .memory
            .unwrap()
            .version,
        1
    );
    rt.mem_command(&mut state, "next", json!({"op":"next"}))
        .unwrap();
    let original = state.clone();
    let before = rt.store.doctor().unwrap()["artifacts_verified"].clone();
    rt.set_mem_fault(Some("before_commit")).unwrap();
    assert!(
        rt.mem_command(
            &mut state,
            "failed-pop",
            json!({"op":"pop","result":"done","evidence":[],"unresolved":[]})
        )
        .is_err()
    );
    assert_eq!(state.active, original.active);
    assert_eq!(rt.store.doctor().unwrap()["artifacts_verified"], before);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
