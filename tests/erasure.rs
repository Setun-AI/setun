use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
    store::Store,
};
#[test]
fn wipe_covers_every_table_binary_encodings_lock_and_pending_restart() {
    use setun::db::{Db, quote};
    use std::os::unix::fs::MetadataExt;
    let p = std::env::temp_dir().join(format!("setun-wipe-all-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    let store = Store::open(&p, false).unwrap();
    assert!(setun::maintenance::wipe_managed_store(&p, true).is_err());
    drop(store);
    let sentinel = "RARE_ERASE_ALL_TABLES_6d3b_🦀";
    let hexed = hex::encode(sentinel);
    let escaped = serde_json::to_string(sentinel).unwrap();
    let db = Db::open(&p.join(".setun/store.sqlite")).unwrap();
    for row in db
        .query("SELECT name FROM sqlite_master WHERE type='table' AND name!='sqlite_sequence'")
        .unwrap()
    {
        let table = &row[0];
        let columns = db
            .query(&format!("PRAGMA table_info({})", quote(table)))
            .unwrap();
        let values: Vec<String> = columns
            .iter()
            .map(|c| match c[2].as_str() {
                "INTEGER" => "9999997".into(),
                "BLOB" => format!("X'{}'", hex::encode(format!("{sentinel}{hexed}{escaped}"))),
                _ => quote(&format!("{sentinel}{hexed}{escaped}")),
            })
            .collect();
        db.exec(&format!(
            "INSERT INTO {} VALUES({})",
            quote(table),
            values.join(",")
        ))
        .unwrap();
    }
    db.close().unwrap();
    let inode = p.join(".setun/lock").metadata().unwrap().ino();
    // Simulate crash at durable intent boundary, before any unlink.
    std::fs::write(
        p.join(".setun/wipe-pending"),
        b"whole-managed-store-wipe-v1\n",
    )
    .unwrap();
    assert!(Store::open(&p, false).is_err());
    setun::maintenance::wipe_managed_store(&p, true).unwrap();
    assert_eq!(p.join(".setun/lock").metadata().unwrap().ino(), inode);
    for e in std::fs::read_dir(p.join(".setun")).unwrap() {
        let bytes = std::fs::read(e.unwrap().path()).unwrap();
        for forbidden in [sentinel.as_bytes(), hexed.as_bytes(), escaped.as_bytes()] {
            assert!(!bytes.windows(forbidden.len()).any(|w| w == forbidden));
        }
    }
    let store = Store::open(&p, false).unwrap();
    assert_eq!(store.mem_head("main").unwrap(), 0);
    drop(store);
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn torn_intent_marker_and_missing_database_resume_only_under_confirmed_wipe() {
    let p = std::env::temp_dir().join(format!("setun-wipe-torn-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    drop(Store::open(&p, false).unwrap());
    std::fs::write(p.join(".setun/wipe-pending"), b"").unwrap();
    assert!(Store::open(&p, false).is_err());
    setun::maintenance::wipe_managed_store(&p, true).unwrap();
    std::fs::write(
        p.join(".setun/wipe-pending"),
        b"whole-managed-store-wipe-v1\n",
    )
    .unwrap();
    std::fs::remove_file(p.join(".setun/store.sqlite")).unwrap();
    assert!(Store::open(&p, false).is_err());
    setun::maintenance::wipe_managed_store(&p, true).unwrap();
    drop(Store::open(&p, false).unwrap());
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn busy_checkpoint_does_not_claim_success_and_pending_is_retryable() {
    use setun::db::Db;
    let p = std::env::temp_dir().join(format!("setun-wipe-busy-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    drop(Store::open(&p, false).unwrap());
    let reader = Db::open(&p.join(".setun/store.sqlite")).unwrap();
    reader
        .exec("BEGIN; SELECT COUNT(*) FROM artifacts")
        .unwrap();
    let writer = Db::open(&p.join(".setun/store.sqlite")).unwrap();
    writer
        .exec("INSERT INTO artifacts VALUES('busy',X'736563726574')")
        .unwrap();
    assert!(setun::maintenance::wipe_managed_store(&p, true).is_err());
    assert!(p.join(".setun/wipe-pending").exists());
    assert!(Store::open(&p, false).is_err());
    reader.exec("ROLLBACK").unwrap();
    reader.close().unwrap();
    writer.close().unwrap();
    setun::maintenance::wipe_managed_store(&p, true).unwrap();
    drop(Store::open(&p, false).unwrap());
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn wipe_refuses_unknown_schema_symlinks_and_hardlinks() {
    use setun::db::Db;
    let p = std::env::temp_dir().join(format!("setun-wipe-guards-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    drop(Store::open(&p, false).unwrap());
    let db = Db::open(&p.join(".setun/store.sqlite")).unwrap();
    db.exec("CREATE TABLE unknown_secrets(secret TEXT)")
        .unwrap();
    db.close().unwrap();
    assert!(setun::maintenance::wipe_managed_store(&p, true).is_err());
    let db = Db::open(&p.join(".setun/store.sqlite")).unwrap();
    db.exec("DROP TABLE unknown_secrets").unwrap();
    db.close().unwrap();
    for name in ["store.sqlite-shm", "store.sqlite-wal"] {
        let path = p.join(".setun").join(name);
        if path.exists() {
            std::fs::remove_file(path).unwrap();
        }
    }
    let outside = p.join("outside");
    std::fs::write(&outside, b"keep me").unwrap();
    std::os::unix::fs::symlink(&outside, p.join(".setun/store.sqlite-shm")).unwrap();
    assert!(setun::maintenance::wipe_managed_store(&p, true).is_err());
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep me");
    std::fs::remove_file(p.join(".setun/store.sqlite-shm")).unwrap();
    std::fs::hard_link(&outside, p.join(".setun/store.sqlite-shm")).unwrap();
    assert!(setun::maintenance::wipe_managed_store(&p, true).is_err());
    std::fs::remove_file(p.join(".setun/store.sqlite-shm")).unwrap();
    setun::maintenance::wipe_managed_store(&p, true).unwrap();
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep me");
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn whole_store_wipe_removes_bytes_and_invalidates_every_old_handle() {
    let p = std::env::temp_dir().join(format!("setun-wipe-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    let sentinel = "RARE_ERASURE_SENTINEL_7cb9fdc671";
    let mut r = Runtime::open(&p, false).unwrap();
    let mut s = r
        .start(
            sentinel,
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
    r.mem_command(
        &mut s,
        "secret-fact",
        json!({"op":"fact","text":sentinel,"evidence":[]}),
    )
    .unwrap();
    let handle = r.store.artifact(sentinel.as_bytes()).unwrap();
    let seq = r.store.events(&s.id).unwrap().last().unwrap()["seq"]
        .as_u64()
        .unwrap();
    r.store.fork_mem_branch("fork", "main", 1).unwrap();
    r.store.set_user_rule("private", sentinel, 0, true).unwrap();
    let id = s.id.clone();
    drop(r);
    let plan = setun::maintenance::wipe_managed_store(&p, false).unwrap();
    assert_eq!(plan["executed"], false);
    assert!(Store::open(&p, false).unwrap().load(&id, None).is_ok());
    let result = setun::maintenance::wipe_managed_store(&p, true).unwrap();
    assert_eq!(result["executed"], true);
    for entry in std::fs::read_dir(p.join(".setun")).unwrap() {
        let path = entry.unwrap().path();
        let bytes = std::fs::read(path).unwrap();
        assert!(
            !bytes
                .windows(sentinel.len())
                .any(|w| w == sentinel.as_bytes())
        );
        assert!(
            !bytes
                .windows(hex::encode(sentinel).len())
                .any(|w| w == hex::encode(sentinel).as_bytes())
        );
    }
    let store = Store::open(&p, false).unwrap();
    assert!(store.load(&id, None).is_err());
    assert!(store.load(&id, Some(seq.try_into().unwrap())).is_err());
    assert!(store.read_artifact(&handle).is_err());
    assert!(store.mem_head("fork").is_err());
    assert!(store.user_rules().unwrap().is_empty());
    assert_eq!(store.mem_head("main").unwrap(), 0);
    drop(store);
    std::fs::remove_dir_all(p).unwrap();
}
