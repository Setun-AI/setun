use serde_json::json;
use setun::store::Store;
#[test]
fn machine_head_and_execution_commit_together_and_reject_forged_receipts() {
    let root = std::env::temp_dir().join(format!("setun-machine-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    {
        let store = Store::open(&root, false).unwrap();
        assert_eq!(store.machine("s", "m").unwrap(), None);
        let receipt = json!({"kind":"wasm_execution_v1","result":6});
        let handle = store
            .commit_machine("s", "f", "m", &json!({"values":[1,2,3]}), &receipt)
            .unwrap();
        assert_eq!(store.execution(&handle).unwrap(), receipt);
        let forged = store
            .artifact(br#"{"kind":"wasm_execution_v1","result":999}"#)
            .unwrap();
        assert!(store.execution(&forged).is_err());
    }
    let store = Store::open(&root, false).unwrap();
    assert_eq!(
        store.machine("s", "m").unwrap().unwrap()["state"],
        json!({"values":[1,2,3]})
    );
    assert_eq!(store.machine("other", "m").unwrap(), None);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
