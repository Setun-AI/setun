use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn session_fork_uses_checkpoint_machine_heads_not_live_heads() {
    let root = std::env::temp_dir().join(format!("setun-session-fork-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let state = rt
        .start(
            "checkpoint",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "UNUSED".into(),
                shell: false,
                policy: Policy::RecoverableFrames,
                limits: Limits::default(),
            },
        )
        .unwrap();
    rt.store
        .commit_machine(
            &state.id,
            &state.active,
            "m",
            &json!({"n":1}),
            &json!({"result":1}),
        )
        .unwrap();
    let checkpoint = rt.store.commit(&state, "snapshot", json!({})).unwrap();
    rt.store
        .commit_machine(
            &state.id,
            &state.active,
            "m",
            &json!({"n":2}),
            &json!({"result":2}),
        )
        .unwrap();
    rt.store.commit(&state, "later", json!({})).unwrap();
    let fork = rt.resume(&state.id, None, Some(checkpoint)).unwrap();
    assert_eq!(
        rt.store
            .machine(&fork.id, "m")
            .unwrap()
            .expect("session fork lost machine")["state"]["n"],
        1
    );
    assert_eq!(
        rt.store.machine(&state.id, "m").unwrap().unwrap()["state"]["n"],
        2
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
