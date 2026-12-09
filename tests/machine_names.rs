use serde_json::json;
#[test]
fn scratch_names_are_bounded_identifiers() {
    let root = std::env::temp_dir().join(format!("setun-names-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let store = setun::store::Store::open(&root, false).unwrap();
    for name in ["", "../escape", "has space", &"x".repeat(65)] {
        assert!(
            store
                .commit_machine("s", "f", name, &json!({}), &json!({}))
                .is_err(),
            "accepted invalid name {name}"
        );
    }
    store
        .commit_machine("s", "f", "valid_1-test", &json!({}), &json!({}))
        .unwrap();
    assert!(
        store
            .fork_machine("s", "f", "valid_1-test", "../bad")
            .is_err()
    );
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
