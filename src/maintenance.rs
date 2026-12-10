//! Explicit offline WHOLE managed-store wipe. Never a model memory operation.
use crate::db::{Db, quote};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
};
const FILES: &[&str] = &[
    "lock",
    "store.sqlite",
    "store.sqlite-wal",
    "store.sqlite-shm",
    "store.sqlite-journal",
    "wipe-pending",
];
const TABLES: &[&str] = &[
    "artifacts",
    "events",
    "machine_versions",
    "executions",
    "machine_checkpoints",
    "mem_branches",
    "mem_records",
    "mem_catalog",
    "mem_requirements",
    "mem_episodes",
    "mem_evidence_occurrences",
    "mem_evidence_versions",
    "mem_evidence",
    "mem_invocations",
    "project_user_rules",
    "sqlite_sequence",
];
const MARKER: &[u8] = b"whole-managed-store-wipe-v1\n";
const EXCLUSIONS: &str = "Not selective forgetting. Excludes workspace source/output files, shell effects, external logs/copies/backups, provider/bridge/remote storage, OS/APFS snapshots and physical SSD remnants. No physical secure deletion guarantee.";
fn sync_dir(p: &Path) -> Result<()> {
    File::open(p)?.sync_all()?;
    Ok(())
}
fn validate(dir: &Path) -> Result<()> {
    ensure!(
        !dir.symlink_metadata()?.file_type().is_symlink(),
        "managed directory is a symlink"
    );
    for entry in fs::read_dir(dir)? {
        let e = entry?;
        let name = e.file_name();
        ensure!(
            FILES.iter().any(|s| name == *s),
            "unrecognized managed file; wipe refused"
        );
        let m = e.path().symlink_metadata()?;
        ensure!(
            m.is_file() && !m.file_type().is_symlink() && m.nlink() == 1,
            "wipe requires regular singly-linked managed files"
        );
    }
    Ok(())
}
/// `execute=false` previews full collateral; no provider or session recovery runs.
pub fn wipe_managed_store(workspace: &Path, execute: bool) -> Result<Value> {
    let workspace = workspace.canonicalize()?;
    let dir = workspace.join(".setun");
    ensure!(dir.exists(), "no managed store");
    validate(&dir)?;
    let lock = crate::store::open_state_file(
        &dir.join("lock"),
        OpenOptions::new().create(true).read(true).write(true),
    )?;
    ensure!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "workspace is in use by another Setun process"
    );
    validate(&dir)?;
    let pending = dir.join("wipe-pending");
    if pending.exists() {
        // A crash between create_new and write_all can leave an empty/prefix marker.
        // It still blocks normal use and only this explicitly confirmed whole wipe resumes it.
        ensure!(
            MARKER.starts_with(&fs::read(&pending)?),
            "invalid wipe marker"
        );
    }
    let path = dir.join("store.sqlite");
    let mut counts = serde_json::Map::new();
    if path.exists() {
        let db = Db::open_private(&path)?;
        for row in db.query("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")? {
            ensure!(
                TABLES.contains(&row[0].as_str()),
                "unknown table; wipe refused"
            );
            let n = db.query(&format!("SELECT COUNT(*) FROM {}", quote(&row[0])))?[0][0]
                .parse::<u64>()?;
            counts.insert(row[0].clone(), json!(n));
        }
        db.close()?;
    }
    let mut report = json!({"operation":"wipe-managed-store","scope":"ALL sessions, transcripts, approved rules and their audit history, all memory branches/forks, facts/tasks, catalogs/invocations/evidence/episodes, scratch machines/versions/forks, checkpoints, trusted executions/receipts, and every artifact in this workspace store","removed_rows":counts,"exclusions":EXCLUSIONS,"executed":false,"pending":pending.exists()});
    if !execute {
        return Ok(report);
    }
    if !pending.exists() {
        let mut f = crate::store::open_state_file(
            &pending,
            OpenOptions::new().create_new(true).write(true),
        )?;
        f.write_all(MARKER)?;
        f.sync_all()?;
        sync_dir(&dir)?;
    }
    if path.exists() {
        let db = Db::open_private(&path)?;
        let checkpoint = db.query("PRAGMA wal_checkpoint(TRUNCATE)")?;
        ensure!(
            checkpoint.first().is_some_and(|r| r.len() == 3
                && r[0] == "0"
                && (r[1] == "0" || r[1] == "-1")
                && (r[2] == "0" || r[2] == "-1")),
            "checkpoint busy/incomplete; wipe remains pending"
        );
        db.close()?;
    }
    // The stable lock inode remains held. A crash leaves only the content-free marker;
    // ordinary opens refuse it. Retrying this operation is idempotent.
    for name in [
        "store.sqlite-wal",
        "store.sqlite-shm",
        "store.sqlite-journal",
        "store.sqlite",
    ] {
        let p = dir.join(name);
        if p.exists() {
            fs::remove_file(p)?;
        }
    }
    sync_dir(&dir)?;
    let db = Db::open_private(&path)?;
    db.exec("PRAGMA journal_mode=DELETE; PRAGMA user_version=0;")?;
    ensure!(
        db.query("PRAGMA integrity_check")? == vec![vec!["ok".to_owned()]],
        "empty store integrity failed"
    );
    ensure!(
        db.query("SELECT name FROM sqlite_master")?.is_empty(),
        "empty store has retained objects"
    );
    db.close()?;
    File::open(&path)?.sync_all()?;
    validate(&dir)?;
    for name in [
        "store.sqlite-wal",
        "store.sqlite-shm",
        "store.sqlite-journal",
    ] {
        let p = dir.join(name);
        ensure!(
            !p.exists() || p.metadata()?.len() == 0,
            "nonempty SQLite sidecar remains"
        );
        if p.exists() {
            fs::remove_file(p)?;
        }
    }
    let db = Db::open_private(&path)?;
    ensure!(
        db.query("SELECT name FROM sqlite_master")?.is_empty(),
        "fresh read retained objects"
    );
    db.close()?;
    fs::remove_file(pending)?;
    sync_dir(&dir)?;
    report["executed"] = json!(true);
    report["pending"] = json!(false);
    report["verification"] = json!(
        "checked WAL truncation and close; replaced complete database, no old free pages or backups retained; fresh empty schema and integrity_check ok; old handles/checkpoints invalidated rather than rehashed"
    );
    Ok(report)
}
