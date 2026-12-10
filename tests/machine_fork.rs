use serde_json::json;
use setun::store::Store;
#[test]
fn fork_is_an_isolated_snapshot_and_list_is_session_scoped() {
    let root = std::env::temp_dir().join(format!("setun-fork-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let store = Store::open(&root, false).unwrap();
    store
        .commit_machine("s", "f", "m", &json!({"n":1}), &json!({"result":1}))
        .unwrap();
    store.fork_machine("s", "f", "m", "branch").unwrap();
    store
        .commit_machine("s", "f", "branch", &json!({"n":2}), &json!({"result":2}))
        .unwrap();
    assert_eq!(store.machine("s", "m").unwrap().unwrap()["state"]["n"], 1);
    assert_eq!(store.machines("s").unwrap().len(), 2);
    assert_eq!(store.machines("other").unwrap().len(), 0);
    assert!(store.fork_machine("s", "f", "m", "branch").is_err());
    assert!(
        store
            .commit_machine(
                "s",
                "bad\0frame",
                "m",
                &json!({"n":999}),
                &json!({"result":999})
            )
            .is_err()
    );
    assert_eq!(store.machine("s", "m").unwrap().unwrap()["state"]["n"], 1);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
