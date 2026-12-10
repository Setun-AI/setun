use serde_json::json;
use setun::store::Store;

#[test]
fn artifact_pages_are_bounded_and_survive_restart() {
    let root = std::env::temp_dir().join(format!("setun-pages-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let handle;
    {
        let store = Store::open(&root, false).unwrap();
        handle = store.artifact(&vec![b'x'; 300_000]).unwrap();
        let page = store.artifact_page(&handle, 0, 4096).unwrap();
        assert_eq!(page["bytes"], 4096);
        assert_eq!(page["next_offset"], 4096);
        assert_eq!(page["source_sha256"], handle);
        assert!(store.artifact_page(&handle, 0, 65537).is_err());
        assert!(store.artifact_page(&handle, 300001, 4096).is_err());
    }
    let store = Store::open(&root, false).unwrap();
    let page = store.artifact_page(&handle, 299999, 4096).unwrap();
    assert_eq!(page["text"], "x");
    assert_eq!(page["next_offset"], json!(null));
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn memory_branch_versions_fence_writes_and_idempotent_invocations() {
    let root = std::env::temp_dir().join(format!("setun-mem-version-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let store = Store::open(&root, false).unwrap();
    assert_eq!(store.mem_head("main").unwrap(), 0);
    let writes = vec![(
        "t".to_string(),
        json!({"id":"t","parent_id":null,"status":"open","title":"plan"}),
    )];
    assert_eq!(
        store
            .commit_mem_records("main", 0, "c1", "args", &writes, &json!({"ok":true}))
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .commit_mem_records("main", 0, "c1", "args", &writes, &json!({"ok":true}))
            .unwrap(),
        1
    );
    assert!(
        store
            .commit_mem_records("main", 0, "c1", "changed", &writes, &json!({}))
            .is_err()
    );
    assert!(
        store
            .commit_mem_records("main", 0, "c2", "args", &writes, &json!({}))
            .is_err()
    );
    store.fork_mem_branch("fork", "main", 1).unwrap();
    let updated = vec![(
        "t".to_string(),
        json!({"id":"t","parent_id":null,"status":"done","title":"plan"}),
    )];
    store
        .commit_mem_records("main", 1, "c2", "args2", &updated, &json!({}))
        .unwrap();
    assert_eq!(
        store.mem_records("fork", 1, None, 10).unwrap()[0]["status"],
        "open"
    );
    assert_eq!(
        store.mem_records("main", 2, None, 10).unwrap()[0]["status"],
        "done"
    );
    assert!(store.mem_records("fork", 2, None, 10).is_err());
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
