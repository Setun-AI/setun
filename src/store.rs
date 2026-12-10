use crate::db::{Db, quote};
use crate::model::State;
use anyhow::{Context, Result, bail, ensure};
use std::os::fd::AsRawFd;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn state_directory(workspace: &Path) -> Result<PathBuf> {
    let workspace = workspace.canonicalize()?;
    let directory = workspace.join(".setun");
    match DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&directory)
        .context("cannot open .setun as a directory without following symlinks")?;
    if dir.metadata()?.permissions().mode() & 0o7777 != 0o700 {
        dir.set_permissions(Permissions::from_mode(0o700))?;
    }
    exclude_state_from_git(&workspace)?;
    Ok(directory)
}

fn exclude_state_from_git(workspace: &Path) -> Result<()> {
    if !workspace.ancestors().any(|dir| dir.join(".git").exists()) {
        return Ok(());
    }
    let git = || {
        let mut command = Command::new("git");
        command
            .current_dir(workspace)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE");
        command
    };
    let ignored = || -> Result<bool> {
        let output = git()
            .args(["check-ignore", "--quiet", "--no-index", "--", ".setun/"])
            .output()?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => bail!(
                "cannot check Git ignore rules: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        }
    };
    if ignored()? {
        return Ok(());
    }
    let output = git()
        .args(["rev-parse", "--git-path", "info/exclude"])
        .output()?;
    ensure!(
        output.status.success(),
        "cannot locate Git's local exclude file"
    );
    let path = output
        .stdout
        .strip_suffix(b"\n")
        .context("missing Git exclude path")?;
    let path = workspace.join(std::ffi::OsStr::from_bytes(path));
    fs::create_dir_all(path.parent().context("missing Git exclude parent")?)?;
    let mut exclude = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("cannot open Git's local exclude file")?;
    ensure!(
        exclude.metadata()?.is_file(),
        "Git exclude must be a regular file"
    );
    ensure!(
        unsafe { libc::flock(exclude.as_raw_fd(), libc::LOCK_EX) } == 0,
        "cannot lock Git's local exclude file"
    );
    // Recheck while holding the lock so concurrent Setun launches add one rule.
    if !ignored()? {
        let mut contents = Vec::new();
        exclude.read_to_end(&mut contents)?;
        if !contents
            .split(|&byte| byte == b'\n')
            .any(|line| line == b".setun/")
        {
            let rule = if contents.is_empty() || contents.ends_with(b"\n") {
                b".setun/\n".as_slice()
            } else {
                b"\n.setun/\n".as_slice()
            };
            exclude.write_all(rule)?;
        }
        ensure!(
            ignored()?,
            "Git still includes .setun/; add it to the workspace's .gitignore before running Setun"
        );
    }
    Ok(())
}

pub(crate) fn open_state_file(path: &Path, options: &mut OpenOptions) -> Result<File> {
    let file = options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("cannot open Setun state file {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.nlink() == 1,
        "Setun state requires a regular file with one link: {}",
        path.display()
    );
    if metadata.permissions().mode() & 0o7777 != 0o600 {
        file.set_permissions(Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

pub(crate) fn write_state_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut file = open_state_file(path, OpenOptions::new().create(true).write(true))?;
    file.set_len(0)?;
    file.write_all(contents)?;
    Ok(())
}

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn machine_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "machine name must be 1..64 ASCII letters, digits, _ or -"
    );
    Ok(())
}
/// SQLite owns both immutable blobs and append-only canonical events.
/// A process lock prevents recovery racing a still-running tool executor.
pub struct Store {
    conn: Db,
    _lock: File,
    pub stream: bool,
}
impl Store {
    pub fn open(workspace: &Path, stream: bool) -> Result<Self> {
        let directory = state_directory(workspace)?;
        let lock = open_state_file(
            &directory.join("lock"),
            OpenOptions::new().create(true).read(true).write(true),
        )?;
        ensure!(
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "workspace is in use by another Setun process"
        );
        for name in ["store.sqlite-wal", "store.sqlite-shm", "store.sqlite-journal"] {
            let p = directory.join(name);
            if p.symlink_metadata().is_ok() {
                open_state_file(&p, OpenOptions::new().read(true))?;
            }
        }
        ensure!(
            directory.join("wipe-pending").symlink_metadata().is_err(),
            "managed-store wipe pending; rerun wipe-managed-store with explicit confirmation before ordinary use"
        );
        let conn = Db::open_private(&directory.join("store.sqlite"))?;
        conn.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
          CREATE TABLE IF NOT EXISTS artifacts(hash TEXT PRIMARY KEY, bytes BLOB NOT NULL);
          CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT, session TEXT NOT NULL, kind TEXT NOT NULL, data TEXT NOT NULL, state TEXT NOT NULL, at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')));
          CREATE INDEX IF NOT EXISTS session_events ON events(session,seq);
          CREATE TRIGGER IF NOT EXISTS events_no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT,'append-only'); END;
          CREATE TRIGGER IF NOT EXISTS events_no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT,'append-only'); END;
          CREATE TRIGGER IF NOT EXISTS artifacts_no_update BEFORE UPDATE ON artifacts BEGIN SELECT RAISE(ABORT,'immutable'); END;
          CREATE TRIGGER IF NOT EXISTS artifacts_no_delete BEFORE DELETE ON artifacts BEGIN SELECT RAISE(ABORT,'immutable'); END;")?;
        conn.exec("CREATE TABLE IF NOT EXISTS machine_versions(seq INTEGER PRIMARY KEY AUTOINCREMENT, session TEXT NOT NULL, frame TEXT NOT NULL, name TEXT NOT NULL, state_hash TEXT NOT NULL, execution TEXT NOT NULL);
          CREATE INDEX IF NOT EXISTS machine_lookup ON machine_versions(session,name,seq);
          CREATE TABLE IF NOT EXISTS executions(handle TEXT PRIMARY KEY);
          CREATE TABLE IF NOT EXISTS machine_checkpoints(seq INTEGER PRIMARY KEY, heads TEXT NOT NULL);
          CREATE TRIGGER IF NOT EXISTS checkpoints_no_update BEFORE UPDATE ON machine_checkpoints BEGIN SELECT RAISE(ABORT,'immutable'); END;
          CREATE TRIGGER IF NOT EXISTS checkpoints_no_delete BEFORE DELETE ON machine_checkpoints BEGIN SELECT RAISE(ABORT,'immutable'); END;
          CREATE TRIGGER IF NOT EXISTS machines_no_update BEFORE UPDATE ON machine_versions BEGIN SELECT RAISE(ABORT,'append-only'); END;
          CREATE TRIGGER IF NOT EXISTS machines_no_delete BEFORE DELETE ON machine_versions BEGIN SELECT RAISE(ABORT,'append-only'); END;
          CREATE TRIGGER IF NOT EXISTS executions_no_update BEFORE UPDATE ON executions BEGIN SELECT RAISE(ABORT,'immutable'); END;
          CREATE TRIGGER IF NOT EXISTS executions_no_delete BEFORE DELETE ON executions BEGIN SELECT RAISE(ABORT,'immutable'); END;")?;
        conn.exec("CREATE TABLE IF NOT EXISTS mem_branches(branch TEXT PRIMARY KEY, head INTEGER NOT NULL);
          INSERT OR IGNORE INTO mem_branches VALUES('main',0);
          CREATE TABLE IF NOT EXISTS mem_records(branch TEXT NOT NULL,id TEXT NOT NULL,version INTEGER NOT NULL,hash TEXT NOT NULL,PRIMARY KEY(branch,id,version));
          CREATE INDEX IF NOT EXISTS mem_record_versions ON mem_records(branch,version,id);
          CREATE TABLE IF NOT EXISTS mem_catalog(branch TEXT NOT NULL,id TEXT NOT NULL,version INTEGER NOT NULL,parent TEXT NOT NULL,status TEXT NOT NULL,ordinal INTEGER NOT NULL,kind TEXT NOT NULL,normalized TEXT NOT NULL,PRIMARY KEY(branch,id,version));
          CREATE INDEX IF NOT EXISTS mem_navigation ON mem_catalog(branch,parent,status,ordinal,id,version);
          CREATE INDEX IF NOT EXISTS mem_recent_completions ON mem_catalog(branch,parent,status,version DESC,id);
          CREATE INDEX IF NOT EXISTS mem_fact_pages ON mem_catalog(branch,kind,id,version);
          CREATE TABLE IF NOT EXISTS mem_requirements(branch TEXT NOT NULL,task TEXT NOT NULL,version INTEGER NOT NULL,policy TEXT NOT NULL,PRIMARY KEY(branch,task));
          CREATE TABLE IF NOT EXISTS mem_episodes(branch TEXT NOT NULL,task TEXT NOT NULL,episode INTEGER NOT NULL,session TEXT NOT NULL,archive TEXT NOT NULL,version INTEGER NOT NULL,PRIMARY KEY(branch,task,episode));
          CREATE TABLE IF NOT EXISTS mem_evidence_occurrences(branch TEXT NOT NULL,session TEXT NOT NULL,handle TEXT NOT NULL,event_seq INTEGER NOT NULL,PRIMARY KEY(branch,session,handle));
          CREATE TABLE IF NOT EXISTS mem_evidence_versions(branch TEXT NOT NULL,session TEXT NOT NULL,handle TEXT NOT NULL,version INTEGER NOT NULL,PRIMARY KEY(branch,session,handle));
          CREATE TABLE IF NOT EXISTS mem_evidence(branch TEXT NOT NULL,session TEXT NOT NULL,handle TEXT NOT NULL,PRIMARY KEY(branch,session,handle));
          CREATE TABLE IF NOT EXISTS mem_invocations(branch TEXT NOT NULL,command TEXT NOT NULL,args TEXT NOT NULL,version INTEGER NOT NULL,outcome TEXT NOT NULL,PRIMARY KEY(branch,command));")?;
        let store = Self {
            conn,
            _lock: lock,
            stream,
        };
        store.conn.exec("CREATE TABLE IF NOT EXISTS project_user_rules(seq INTEGER PRIMARY KEY AUTOINCREMENT,name TEXT NOT NULL,revision INTEGER NOT NULL,text TEXT NOT NULL,enabled INTEGER NOT NULL,UNIQUE(name,revision)); CREATE TRIGGER IF NOT EXISTS rules_no_update BEFORE UPDATE ON project_user_rules BEGIN SELECT RAISE(ABORT,'append-only'); END; CREATE TRIGGER IF NOT EXISTS rules_no_delete BEFORE DELETE ON project_user_rules BEGIN SELECT RAISE(ABORT,'append-only'); END;")?;
        loop {
            let rows=store.conn.query("SELECT r.branch,r.id,r.version,r.hash FROM mem_records r LEFT JOIN mem_catalog c ON c.branch=r.branch AND c.id=r.id AND c.version=r.version WHERE c.id IS NULL LIMIT 128")?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                let record: Value = serde_json::from_slice(&store.read_artifact(&row[3])?)?;
                store.index_mem_record(&row[0], &row[1], row[2].parse()?, &record)?;
            }
        }
        Ok(store)
    }
    fn index_mem_record(&self, branch: &str, id: &str, version: u64, record: &Value) -> Result<()> {
        self.index_mem_record_inner(branch, id, version, record)
    }
    /// Explicit host/operator approval, not a model tool. Shell access is not an authorization sandbox.
    pub fn set_user_rule(
        &self,
        name: &str,
        text: &str,
        expected: u64,
        enabled: bool,
    ) -> Result<Value> {
        machine_name(name)?;
        ensure!(
            !text.contains('\0') && text.len() <= 8192 && (!enabled || !text.trim().is_empty()),
            "invalid rule text"
        );
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result = (|| {
            let old=self.conn.query(&format!("SELECT revision,text,enabled FROM project_user_rules WHERE name={} ORDER BY seq DESC LIMIT 1",quote(name)))?;
            let revision = old
                .first()
                .map(|r| r[0].parse::<u64>())
                .transpose()?
                .unwrap_or(0);
            ensure!(revision == expected, "stale rule revision");
            let revision = revision.checked_add(1).context("rule revision overflow")?;
            self.conn.exec(&format!("INSERT INTO project_user_rules(name,revision,text,enabled) VALUES({},{revision},{},{})",quote(name),quote(text),u8::from(enabled)))?;
            self.user_rules()?;
            self.conn.exec("COMMIT")?;
            Ok(
                json!({"name":name,"revision":revision,"text":text,"enabled":enabled,"previous":old.first().map(|r|json!({"revision":r[0],"text":r[1],"enabled":r[2]})),"authority":"explicit host operator; workspace-local USER tier"}),
            )
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        result
    }
    pub fn user_rules(&self) -> Result<Vec<Value>> {
        let rows=self.conn.query("SELECT name,revision,text,seq FROM project_user_rules r WHERE enabled=1 AND seq=(SELECT MAX(seq) FROM project_user_rules x WHERE x.name=r.name) ORDER BY seq")?;
        ensure!(
            rows.len() <= 128 && rows.iter().map(|r| r[2].len()).sum::<usize>() <= 16384,
            "approved rules exceed aggregate admission cap"
        );
        rows.into_iter().map(|r|Ok(json!({"name":r[0],"revision":r[1].parse::<u64>()?,"text":r[2],"approval_order":r[3].parse::<u64>()?}))).collect()
    }
    fn index_mem_record_inner(
        &self,
        branch: &str,
        id: &str,
        version: u64,
        record: &Value,
    ) -> Result<()> {
        let ordinal = record["ordinal"].as_u64().unwrap_or(0);
        ensure!(
            ordinal <= i64::MAX as u64,
            "task ordinal exceeds SQLite bound"
        );
        self.conn.exec(&format!(
            "INSERT OR IGNORE INTO mem_catalog VALUES({},{},{version},{},{},{ordinal},{},{})",
            quote(branch),
            quote(id),
            quote(record["parent_id"].as_str().unwrap_or("")),
            quote(record["status"].as_str().unwrap_or("")),
            quote(record["kind"].as_str().unwrap_or("")),
            quote(&record["text"].as_str().unwrap_or("").to_lowercase())
        ))
    }
    pub fn mem_head(&self, branch: &str) -> Result<u64> {
        let rows = self.conn.query(&format!(
            "SELECT head FROM mem_branches WHERE branch={}",
            quote(branch)
        ))?;
        Ok(rows.first().context("memory branch not found")?[0].parse()?)
    }
    /// Bounded immutable records at an accepted branch version, ordered by ID.
    pub fn mem_records(
        &self,
        branch: &str,
        version: u64,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>> {
        ensure!((1..=128).contains(&limit), "record page must be 1..128");
        ensure!(version <= self.mem_head(branch)?, "future memory version");
        let rows = self.conn.query(&format!("SELECT id,hash FROM mem_records r WHERE branch={} AND version<={version} AND id>{} AND version=(SELECT MAX(version) FROM mem_records x WHERE x.branch=r.branch AND x.id=r.id AND x.version<={version}) ORDER BY id LIMIT {limit}",quote(branch),quote(after.unwrap_or(""))))?;
        rows.iter()
            .map(|row| Ok(serde_json::from_slice(&self.read_artifact(&row[1])?)?))
            .collect()
    }
    pub fn fork_mem_branch(&self, target: &str, source: &str, version: u64) -> Result<()> {
        ensure!(version <= self.mem_head(source)?, "future memory version");
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result = (|| {
            self.conn.exec(&format!("INSERT INTO mem_branches VALUES({},{version}); INSERT INTO mem_records SELECT {},id,version,hash FROM mem_records WHERE branch={} AND version<={version}; INSERT INTO mem_catalog SELECT {},id,version,parent,status,ordinal,kind,normalized FROM mem_catalog WHERE branch={} AND version<={version}",quote(target),quote(target),quote(source),quote(target),quote(source)))?;
            self.conn.exec("COMMIT")
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        result
    }
    /// Storage primitive only: callers must validate guest writes before publication.
    pub fn commit_mem_records(
        &self,
        branch: &str,
        expected: u64,
        command: &str,
        args: &str,
        writes: &[(String, Value)],
        outcome: &Value,
    ) -> Result<u64> {
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result = (|| {
            let old = self.conn.query(&format!(
                "SELECT args,version FROM mem_invocations WHERE branch={} AND command={}",
                quote(branch),
                quote(command)
            ))?;
            if let Some(row) = old.first() {
                ensure!(row[0] == args, "command ID reused with different arguments");
                self.conn.exec("COMMIT")?;
                return Ok(row[1].parse()?);
            }
            ensure!(self.mem_head(branch)? == expected, "stale memory head");
            let version = expected
                .checked_add(1)
                .filter(|v| *v <= i64::MAX as u64)
                .context("memory version overflow")?;
            for (id, record) in writes {
                self.index_mem_record(branch, id, version, record)?;
                let handle = self.artifact(&serde_json::to_vec(record)?)?;
                self.conn.exec(&format!(
                    "INSERT INTO mem_records VALUES({},{},{version},{})",
                    quote(branch),
                    quote(id),
                    quote(&handle)
                ))?;
            }
            self.conn.exec(&format!("UPDATE mem_branches SET head={version} WHERE branch={}; INSERT INTO mem_invocations VALUES({},{},{},{version},{})",quote(branch),quote(branch),quote(command),quote(args),quote(&outcome.to_string())))?;
            self.conn.exec("COMMIT")?;
            Ok(version)
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        result
    }
    pub(crate) fn message_event(
        &self,
        session: &str,
        frame: &str,
        message: &Value,
        before: u64,
    ) -> Result<(u64, u64)> {
        let mut fence = u64::MAX;
        let mut seen = std::collections::BTreeSet::new();
        let mut session = session.to_string();
        let mut before = before;
        while seen.insert(session.clone()) {
            let rows=self.conn.query(&format!("SELECT seq FROM events WHERE session={} AND kind='assistant' AND seq<{before} AND json_extract(data,'$.frame')={} AND json_extract(data,'$.message')={} ORDER BY seq DESC LIMIT 1",quote(&session),quote(frame),quote(&message.to_string())))?;
            if let Some(row) = rows.first() {
                return Ok((row[0].parse()?, fence));
            }
            // Checkpoint messages retain their original event identities. Follow
            // only audited fork provenance and cap every source lookup at its checkpoint.
            let rows = self.conn.query(&format!(
                "SELECT data FROM events WHERE session={} AND kind='forked' ORDER BY seq LIMIT 1",
                quote(&session)
            ))?;
            let Some(row) = rows.first() else {
                break;
            };
            let provenance: Value = serde_json::from_str(&row[0])?;
            session = provenance["source_session"]
                .as_str()
                .context("fork source missing")?
                .to_string();
            fence = fence.min(
                provenance["checkpoint"]
                    .as_u64()
                    .context("fork checkpoint missing")?,
            );
            before = before.min(
                provenance["checkpoint"]
                    .as_u64()
                    .context("fork checkpoint missing")?
                    .saturating_add(1),
            );
        }
        bail!("working assistant message has no durable event")
    }
    pub(crate) fn latest_seq(&self, session: &str) -> Result<u64> {
        let rows = self.conn.query(&format!(
            "SELECT COALESCE(MAX(seq),0) FROM events WHERE session={}",
            quote(session)
        ))?;
        Ok(rows[0][0].parse()?)
    }
    /// Host-selected bounded canonical records. Predicate is internal SQL only.
    pub(crate) fn mem_select(
        &self,
        branch: &str,
        predicate: &str,
        limit: usize,
    ) -> Result<Vec<Value>> {
        self.mem_select_order(branch, predicate, limit, false)
    }
    pub(crate) fn mem_page(
        &self,
        branch: &str,
        predicate: &str,
        limit: usize,
    ) -> Result<Vec<Value>> {
        self.mem_select_order(branch, predicate, limit, true)
    }
    fn mem_select_order(
        &self,
        branch: &str,
        predicate: &str,
        limit: usize,
        by_id: bool,
    ) -> Result<Vec<Value>> {
        ensure!(limit <= 128, "record page cap");
        let order = if by_id { "r.id" } else { "c.ordinal,r.id" };
        let rows = self.conn.query(&format!("SELECT hex(a.bytes) FROM mem_records r JOIN artifacts a ON a.hash=r.hash JOIN mem_catalog c ON c.branch=r.branch AND c.id=r.id AND c.version=r.version WHERE r.branch={} AND r.version=(SELECT MAX(x.version) FROM mem_records x WHERE x.branch=r.branch AND x.id=r.id) AND ({predicate}) ORDER BY {order} LIMIT {limit}",quote(branch)))?;
        rows.iter()
            .map(|row| Ok(serde_json::from_slice(&hex::decode(&row[0])?)?))
            .collect()
    }
    /// Recent accepted completions in caller-selected ancestor/sibling scope.
    pub(crate) fn mem_recent_completed(
        &self,
        branch: &str,
        parents: &[String],
    ) -> Result<Vec<Value>> {
        ensure!(parents.len() <= 33, "completion scope cap");
        let scope = parents
            .iter()
            .map(|p| quote(p))
            .collect::<Vec<_>>()
            .join(",");
        let rows = self.conn.query(&format!("SELECT hex(a.bytes) FROM mem_catalog c JOIN mem_records r ON r.branch=c.branch AND r.id=c.id AND r.version=c.version JOIN artifacts a ON a.hash=r.hash WHERE c.branch={} AND c.parent IN ({scope}) AND c.status='done' AND c.version=(SELECT MAX(x.version) FROM mem_records x WHERE x.branch=c.branch AND x.id=c.id) ORDER BY c.version DESC,c.id LIMIT 16", quote(branch)))?;
        rows.iter()
            .rev()
            .map(|r| Ok(serde_json::from_slice(&hex::decode(&r[0])?)?))
            .collect()
    }
    pub(crate) fn mem_child_counts(
        &self,
        branch: &str,
        parent: Option<&str>,
    ) -> Result<(u64, u64, u64)> {
        let clause = match parent {
            Some(p) => format!("c.parent={}", quote(p)),
            None => "c.parent=''".into(),
        };
        let rows = self.conn.query(&format!("SELECT COUNT(*),COALESCE(SUM(c.status NOT IN ('done','dropped','active')),0),COALESCE(SUM(c.status='active'),0) FROM mem_catalog c WHERE c.branch={} AND c.version=(SELECT MAX(x.version) FROM mem_records x WHERE x.branch=c.branch AND x.id=c.id) AND c.status!='' AND {clause}",quote(branch)))?;
        Ok((
            rows[0][0].parse()?,
            rows[0][1].parse()?,
            rows[0][2].parse()?,
        ))
    }
    pub fn mem_invocation(&self, branch: &str, command: &str, args: &str) -> Result<Option<Value>> {
        let rows = self.conn.query(&format!(
            "SELECT args,outcome FROM mem_invocations WHERE branch={} AND command={}",
            quote(branch),
            quote(command)
        ))?;
        rows.first()
            .map(|row| {
                ensure!(row[0] == args, "command ID reused with different arguments");
                Ok(serde_json::from_str(&row[1])?)
            })
            .transpose()
    }
    /// Atomically publish prepared memory writes, frame/cursor snapshot, receipt
    /// registration and invocation outcome. No helper commits inside this boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_mem_transition(
        &self,
        branch: &str,
        expected: u64,
        command: &str,
        args: &str,
        writes: &[(String, Value)],
        result: &Value,
        state: &State,
        receipt: &Value,
        fault: Option<&str>,
    ) -> Result<Value> {
        self.commit_mem_transition_with_artifacts(
            branch,
            expected,
            command,
            args,
            writes,
            result,
            state,
            receipt,
            fault,
            &[],
            &[],
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_mem_transition_with_artifacts(
        &self,
        branch: &str,
        expected: u64,
        command: &str,
        args: &str,
        writes: &[(String, Value)],
        result: &Value,
        state: &State,
        receipt: &Value,
        fault: Option<&str>,
        artifacts: &[Vec<u8>],
        requirements: &[(String, Value)],
    ) -> Result<Value> {
        if let Some(outcome) = self.mem_invocation(branch, command, args)? {
            return Ok(outcome);
        }
        self.conn.exec("BEGIN IMMEDIATE")?;
        let committed = (|| {
            for bytes in artifacts {
                let handle = self.artifact(bytes)?;
                self.conn.exec(&format!(
                    "INSERT OR IGNORE INTO mem_evidence_versions VALUES({},{},{},{})",
                    quote(branch),
                    quote(&state.id),
                    quote(&handle),
                    expected + 1
                ))?;
                self.conn.exec(&format!(
                    "INSERT OR IGNORE INTO mem_evidence VALUES({},{},{})",
                    quote(branch),
                    quote(&state.id),
                    quote(&handle)
                ))?;
            }
            ensure!(self.mem_head(branch)? == expected, "stale memory head");
            let version = expected
                .checked_add(1)
                .filter(|v| *v <= i64::MAX as u64)
                .context("memory version overflow")?;
            for (id, record) in writes {
                self.index_mem_record(branch, id, version, record)?;
                let handle = self.artifact(&serde_json::to_vec(record)?)?;
                self.conn.exec(&format!(
                    "INSERT INTO mem_records VALUES({},{},{version},{})",
                    quote(branch),
                    quote(id),
                    quote(&handle)
                ))?;
            }
            for (task, policy) in requirements {
                self.conn.exec(&format!(
                    "INSERT INTO mem_requirements VALUES({},{},{version},{})",
                    quote(branch),
                    quote(task),
                    quote(&policy.to_string())
                ))?;
            }
            if receipt["output"]["effect"]["kind"] == "return" {
                let task = receipt["output"]["effect"]["task_id"]
                    .as_str()
                    .context("return task missing")?;
                let episode = receipt["input"]["tasks"]
                    .as_array()
                    .and_then(|tasks| tasks.iter().find(|t| t["id"] == task))
                    .and_then(|t| t["episode"].as_u64())
                    .context("episode missing")?;
                let archive = receipt["episode_archive_sha256"]
                    .as_str()
                    .context("episode archive handle missing")?;
                ensure!(
                    artifacts.iter().any(|bytes| hash(bytes) == archive),
                    "episode archive bytes missing"
                );
                self.conn.exec(&format!(
                    "INSERT INTO mem_episodes VALUES({},{},{episode},{},{},{version})",
                    quote(branch),
                    quote(task),
                    quote(&state.id),
                    quote(archive)
                ))?;
            }
            let handle = self.artifact(&serde_json::to_vec(receipt)?)?;
            self.conn.exec(&format!(
                "INSERT OR IGNORE INTO executions VALUES({})",
                quote(&handle)
            ))?;
            let outcome = json!({"version":version,"result":result,"receipt":handle});
            self.conn.exec(&format!("UPDATE mem_branches SET head={version} WHERE branch={}; INSERT INTO mem_invocations VALUES({},{},{},{version},{})",quote(branch),quote(branch),quote(command),quote(args),quote(&outcome.to_string())))?;
            self.conn.exec(&format!(
                "INSERT INTO events(session,kind,data,state) VALUES({},'mem_transition',{},{})",
                quote(&state.id),
                quote(&json!({"branch":branch,"command_id":command,"outcome":outcome}).to_string()),
                quote(&serde_json::to_string(state)?)
            ))?;
            let seq = self.conn.last_id();
            for bytes in artifacts {
                let handle = hash(bytes);
                self.conn.exec(&format!(
                    "INSERT OR IGNORE INTO mem_evidence_occurrences VALUES({},{},{},{seq})",
                    quote(branch),
                    quote(&state.id),
                    quote(&handle)
                ))?;
            }
            let heads = self.conn.query(&format!("SELECT name,frame,state_hash,execution FROM machine_versions m WHERE session={} AND seq=(SELECT MAX(seq) FROM machine_versions x WHERE x.session=m.session AND x.name=m.name) ORDER BY name",quote(&state.id)))?;
            self.conn.exec(&format!(
                "INSERT INTO machine_checkpoints VALUES({seq},{})",
                quote(&serde_json::to_string(&heads)?)
            ))?;
            ensure!(fault != Some("before_commit"), "injected before commit");
            self.conn.exec("COMMIT")?;
            Ok(outcome)
        })();
        if committed.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        let outcome = committed?;
        if self.stream {
            println!(
                "{}",
                json!({"seq":self.conn.last_id(),"session":state.id,"kind":"mem_transition","data":{"branch":branch,"command_id":command,"outcome":outcome}})
            );
        }
        ensure!(
            fault != Some("after_commit"),
            "injected after commit; inspect durable invocation before retry"
        );
        Ok(outcome)
    }
    /// Commit the accepted state and executor-owned receipt atomically.
    /// A generic artifact alone never qualifies as a recorded execution.
    pub fn commit_machine(
        &self,
        session: &str,
        frame: &str,
        name: &str,
        state: &Value,
        receipt: &Value,
    ) -> Result<String> {
        machine_name(name)?;
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result = (|| {
            let state_hash = self.artifact(&serde_json::to_vec(state)?)?;
            let handle = self.artifact(&serde_json::to_vec(receipt)?)?;
            self.conn.exec(&format!("INSERT OR IGNORE INTO executions VALUES({}); INSERT INTO machine_versions(session,frame,name,state_hash,execution) VALUES({},{},{},{},{})", quote(&handle),quote(session),quote(frame),quote(name),quote(&state_hash),quote(&handle)))?;
            self.conn.exec("COMMIT")?;
            Ok(handle)
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        result
    }
    pub fn machine(&self, session: &str, name: &str) -> Result<Option<Value>> {
        let rows = self.conn.query(&format!("SELECT frame,state_hash,execution,seq FROM machine_versions WHERE session={} AND name={} ORDER BY seq DESC LIMIT 1",quote(session),quote(name)))?;
        rows.first().map(|r| Ok(json!({"name":name,"session":session,"frame":r[0],"state_hash":r[1],"execution_handle":r[2],"version":r[3].parse::<i64>()?,"state":serde_json::from_slice::<Value>(&self.read_artifact(&r[1])?)?}))).transpose()
    }
    pub fn machines(&self, session: &str) -> Result<Vec<Value>> {
        let rows = self.conn.query(&format!(
            "SELECT DISTINCT name FROM machine_versions WHERE session={} ORDER BY name",
            quote(session)
        ))?;
        rows.iter()
            .map(|r| self.machine(session, &r[0])?.context("machine disappeared"))
            .collect()
    }
    pub fn fork_machine(
        &self,
        session: &str,
        frame: &str,
        name: &str,
        target: &str,
    ) -> Result<Value> {
        machine_name(name)?;
        machine_name(target)?;
        ensure!(
            self.machine(session, target)?.is_none(),
            "fork target already exists"
        );
        let source = self
            .machine(session, name)?
            .context("source machine not found")?;
        // Fork is a state snapshot, not a new execution receipt.
        self.conn.exec(&format!("INSERT INTO machine_versions(session,frame,name,state_hash,execution) VALUES({},{},{},{},{})",quote(session),quote(frame),quote(target),quote(source["state_hash"].as_str().context("missing state hash")?),quote(source["execution_handle"].as_str().context("missing execution handle")?)))?;
        self.machine(session, target)?.context("fork missing")
    }
    pub fn execution(&self, handle: &str) -> Result<Value> {
        ensure!(
            !self
                .conn
                .query(&format!(
                    "SELECT handle FROM executions WHERE handle={}",
                    quote(handle)
                ))?
                .is_empty(),
            "not a recorded execution"
        );
        Ok(serde_json::from_slice(&self.read_artifact(handle)?)?)
    }
    pub(crate) fn has_artifact(&self, handle: &str) -> Result<bool> {
        Ok(!self
            .conn
            .query(&format!(
                "SELECT hash FROM artifacts WHERE hash={}",
                quote(handle)
            ))?
            .is_empty())
    }
    pub fn artifact(&self, bytes: &[u8]) -> Result<String> {
        let h = hash(bytes);
        self.conn.exec(&format!(
            "INSERT OR IGNORE INTO artifacts VALUES({},X'{}')",
            quote(&h),
            hex::encode(bytes)
        ))?;
        Ok(h)
    }
    pub fn mem_requirement(&self, branch: &str, task: &str) -> Result<Option<Value>> {
        let rows = self.conn.query(&format!(
            "SELECT policy FROM mem_requirements WHERE branch={} AND task={}",
            quote(branch),
            quote(task)
        ))?;
        rows.first()
            .map(|row| serde_json::from_str(&row[0]).map_err(Into::into))
            .transpose()
    }
    pub fn mem_episodes(&self, branch: &str, session: &str, task: &str) -> Result<Vec<Value>> {
        let rows=self.conn.query(&format!("SELECT episode,archive,version FROM mem_episodes WHERE branch={} AND session={} AND task={} ORDER BY episode DESC LIMIT 16",quote(branch),quote(session),quote(task)))?;
        rows.iter().map(|row|Ok(json!({"task_id":task,"episode":row[0].parse::<u64>()?,"archive":row[1],"version":row[2].parse::<u64>()?}))).collect()
    }
    pub(crate) fn mem_has_evidence(
        &self,
        branch: &str,
        session: &str,
        handle: &str,
    ) -> Result<bool> {
        Ok(!self
            .conn
            .query(&format!(
                "SELECT handle FROM mem_evidence WHERE branch={} AND session={} AND handle={}",
                quote(branch),
                quote(session),
                quote(handle)
            ))?
            .is_empty())
    }
    /// Byte-addressed evidence pages; retrieval never loads the entire blob.
    /// Text is a lossy UTF-8 preview; exact bytes are also supplied as hex.
    pub fn artifact_page(&self, h: &str, offset: usize, limit: usize) -> Result<Value> {
        ensure!(
            h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid artifact handle"
        );
        ensure!(
            (1..=65536).contains(&limit),
            "page limit must be 1..65536 bytes"
        );
        let rows = self.conn.query(&format!(
            "SELECT length(bytes),hex(substr(bytes,{},{limit})) FROM artifacts WHERE hash={}",
            offset.checked_add(1).context("offset overflow")?,
            quote(h)
        ))?;
        let row = rows.first().context("artifact not found")?;
        let total: usize = row[0].parse()?;
        ensure!(offset <= total, "offset exceeds artifact length");
        let bytes = hex::decode(&row[1])?;
        let end = offset + bytes.len();
        Ok(
            json!({"source_sha256":h,"offset":offset,"total_bytes":total,"bytes":bytes.len(),"text":String::from_utf8_lossy(&bytes),"hex":row[1],"next_offset":if end < total { Some(end) } else { None }}),
        )
    }
    pub fn read_artifact(&self, h: &str) -> Result<Vec<u8>> {
        ensure!(
            h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid artifact handle"
        );
        let rows = self.conn.query(&format!(
            "SELECT hex(bytes) FROM artifacts WHERE hash={}",
            quote(h)
        ))?;
        let bytes = hex::decode(
            rows.first()
                .context("artifact not found")?
                .first()
                .context("missing bytes")?,
        )?;
        ensure!(hash(&bytes) == h, "artifact integrity failure");
        Ok(bytes)
    }
    pub fn commit(&mut self, state: &State, kind: &str, data: Value) -> Result<i64> {
        self.commit_with_archives(state, kind, data, &[])
    }
    pub(crate) fn commit_with_archives(
        &mut self,
        state: &State,
        kind: &str,
        data: Value,
        archives: &[Vec<u8>],
    ) -> Result<i64> {
        if let Some(memory) = &state.memory {
            ensure!(
                self.mem_head(&memory.branch)? == memory.version,
                "refusing stale memory session snapshot; reload committed invocation outcome"
            );
        }
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result: Result<i64> = (|| {
            for bytes in archives {
                self.artifact(bytes)?;
            }
            self.conn.exec(&format!(
                "INSERT INTO events(session,kind,data,state) VALUES({},{},{},{})",
                quote(&state.id),
                quote(kind),
                quote(&data.to_string()),
                quote(&serde_json::to_string(state)?)
            ))?;
            let seq = self.conn.last_id();
            if let Some(memory) = &state.memory {
                for handle in archives.iter().map(|bytes| hash(bytes)).chain(
                    state
                        .frames
                        .values()
                        .flat_map(|f| f.evidence.iter().chain(f.archive_head.iter()))
                        .cloned(),
                ) {
                    self.conn.exec(&format!("INSERT OR IGNORE INTO mem_evidence_occurrences VALUES({},{},{},{seq}); INSERT OR IGNORE INTO mem_evidence VALUES({},{},{})",quote(&memory.branch),quote(&state.id),quote(&handle),quote(&memory.branch),quote(&state.id),quote(&handle)))?;
                }
            }
            let heads=self.conn.query(&format!("SELECT name,frame,state_hash,execution FROM machine_versions m WHERE session={} AND seq=(SELECT MAX(seq) FROM machine_versions x WHERE x.session=m.session AND x.name=m.name) ORDER BY name",quote(&state.id)))?;
            self.conn.exec(&format!(
                "INSERT INTO machine_checkpoints VALUES({},{})",
                seq,
                quote(&serde_json::to_string(&heads)?)
            ))?;
            self.conn.exec("COMMIT")?;
            Ok(seq)
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        let seq = result?;
        if self.stream {
            println!(
                "{}",
                json!({"seq":seq,"session":state.id,"kind":kind,"data":data})
            );
        }
        Ok(seq)
    }
    /// Audited HOST-ONLY identity translation, never a public MemOp or owner alias.
    pub(crate) fn fork_memory_session(
        &self,
        source_session: &str,
        checkpoint: i64,
    ) -> Result<State> {
        let mut state = self.load(source_session, Some(checkpoint))?;
        let source = state.memory.clone().context(
            "checkpoint has no memory version; cannot adopt current workspace memory",
        )?;
        ensure!(
            state.config.policy == crate::model::Policy::WasmMem,
            "memory checkpoint policy mismatch"
        );
        let target = crate::control::id();
        let branch = format!("fork-{target}");
        let mut remapped = vec![];
        let mut seen = std::collections::BTreeSet::new();
        let mut cursor = source.task.clone();
        while let Some(id) = cursor {
            ensure!(
                seen.len() < 32 && seen.insert(id.clone()),
                "invalid checkpoint ancestry"
            );
            let rows=self.conn.query(&format!("SELECT hash FROM mem_records WHERE branch={} AND id={} AND version<={} ORDER BY version DESC LIMIT 1",quote(&source.branch),quote(&id),source.version))?;
            let mut task: setun_mem_protocol::TaskRecord = serde_json::from_slice(
                &self.read_artifact(&rows.first().context("checkpoint ancestor missing")?[0])?,
            )?;
            ensure!(
                (task.status == setun_mem_protocol::TaskStatus::Active
                    && task.owner.as_deref() == Some(source_session))
                    || (task.status == setun_mem_protocol::TaskStatus::Open
                        && task.owner.is_none()
                        && state.status != "running"),
                "checkpoint ancestor foreign or not eligible"
            );
            ensure!(
                state.frames.contains_key(&id),
                "checkpoint ancestor frame missing"
            );
            cursor = task.parent_id.clone();
            if task.status == setun_mem_protocol::TaskStatus::Open {
                continue;
            }
            task.owner = Some(target.clone());
            task.revision = source.version + 1;
            remapped.push(task);
        }
        state.id = target.clone();
        state.memory.as_mut().unwrap().branch = branch.clone();
        state.memory.as_mut().unwrap().version = source.version + 1;
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result = (|| {
            self.conn.exec(&format!("INSERT INTO mem_branches VALUES({},{}); INSERT INTO mem_records SELECT {},id,version,hash FROM mem_records WHERE branch={} AND version<={}; INSERT INTO mem_catalog SELECT {},id,version,parent,status,ordinal,kind,normalized FROM mem_catalog WHERE branch={} AND version<={}; INSERT INTO mem_requirements SELECT {},task,version,policy FROM mem_requirements WHERE branch={} AND version<={}",quote(&branch),source.version+1,quote(&branch),quote(&source.branch),source.version,quote(&branch),quote(&source.branch),source.version,quote(&branch),quote(&source.branch),source.version))?;
            for t in &remapped {
                let v = serde_json::to_value(t)?;
                self.index_mem_record(&branch, &t.id, source.version + 1, &v)?;
                let handle = self.artifact(&serde_json::to_vec(t)?)?;
                self.conn.exec(&format!(
                    "INSERT INTO mem_records VALUES({},{},{},{})",
                    quote(&branch),
                    quote(&t.id),
                    source.version + 1,
                    quote(&handle)
                ))?;
            }
            self.conn.exec(&format!("INSERT INTO mem_episodes SELECT {},task,episode,{},archive,version FROM mem_episodes WHERE branch={} AND session={} AND version<={}; INSERT INTO mem_evidence_versions SELECT {},{},handle,version FROM mem_evidence_versions WHERE branch={} AND session={} AND version<={}; INSERT INTO mem_evidence SELECT branch,session,handle FROM mem_evidence_versions WHERE branch={}",quote(&branch),quote(&target),quote(&source.branch),quote(source_session),source.version,quote(&branch),quote(&target),quote(&source.branch),quote(source_session),source.version,quote(&branch)))?;
            self.conn.exec(&format!("DELETE FROM mem_evidence WHERE branch={}; INSERT INTO mem_evidence_occurrences SELECT {},{},handle,event_seq FROM mem_evidence_occurrences WHERE branch={} AND session={} AND event_seq<={checkpoint}; INSERT INTO mem_evidence SELECT branch,session,handle FROM mem_evidence_occurrences WHERE branch={}; INSERT OR IGNORE INTO mem_evidence SELECT {},{},archive FROM mem_episodes WHERE branch={}",quote(&branch),quote(&branch),quote(&target),quote(&source.branch),quote(source_session),quote(&branch),quote(&branch),quote(&target),quote(&branch)))?;
            self.conn.exec(&format!("INSERT OR IGNORE INTO mem_evidence SELECT branch,session,handle FROM mem_evidence_versions WHERE branch={}; INSERT OR IGNORE INTO mem_evidence_occurrences SELECT branch,session,handle,{checkpoint} FROM mem_evidence_versions WHERE branch={}",quote(&branch),quote(&branch)))?;
            let rows = self.conn.query(&format!(
                "SELECT heads FROM machine_checkpoints WHERE seq={checkpoint}"
            ))?;
            let heads: Vec<Vec<String>> = rows
                .first()
                .map(|r| serde_json::from_str(&r[0]))
                .transpose()?
                .unwrap_or_default();
            for r in &heads {
                self.conn.exec(&format!("INSERT INTO machine_versions(session,name,frame,state_hash,execution) VALUES({},{},{},{},{})",quote(&target),quote(&r[0]),quote(&r[1]),quote(&r[2]),quote(&r[3])))?;
            }
            let provenance = json!({"source_session":source_session,"checkpoint":checkpoint,"source_branch":source.branch,"source_version":source.version,"destination_branch":branch,"new_session":target,"remapped_task_ids":remapped.iter().map(|t|&t.id).collect::<Vec<_>>(),"host_only_identity_translation":true,"filesystem_rolled_back":false});
            self.conn.exec(&format!(
                "INSERT INTO events(session,kind,data,state) VALUES({},'forked',{},{})",
                quote(&target),
                quote(&provenance.to_string()),
                quote(&serde_json::to_string(&state)?)
            ))?;
            let seq = self.conn.last_id();
            self.conn.exec(&format!(
                "INSERT INTO machine_checkpoints VALUES({seq},{})",
                quote(&serde_json::to_string(&heads)?)
            ))?;
            self.conn.exec("COMMIT")
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        result?;
        Ok(state)
    }
    pub fn fork_machine_session(&self, target: &str, checkpoint: i64) -> Result<()> {
        let rows = self.conn.query(&format!(
            "SELECT heads FROM machine_checkpoints WHERE seq={checkpoint}"
        ))?;
        // Checkpoints without scratch machines have no heads.
        let heads: Vec<Vec<String>> = rows
            .first()
            .map(|r| serde_json::from_str(&r[0]))
            .transpose()?
            .unwrap_or_default();
        ensure!(
            self.machines(target)?.is_empty(),
            "target session already has machines"
        );
        self.conn.exec("BEGIN IMMEDIATE")?;
        let result = (|| {
            for r in heads {
                self.conn.exec(&format!("INSERT INTO machine_versions(session,name,frame,state_hash,execution) VALUES({},{},{},{},{})",quote(target),quote(&r[0]),quote(&r[1]),quote(&r[2]),quote(&r[3])))?;
            }
            self.conn.exec("COMMIT")
        })();
        if result.is_err() {
            let _ = self.conn.exec("ROLLBACK");
        }
        result
    }
    pub fn load(&self, id: &str, checkpoint: Option<i64>) -> Result<State> {
        let filter = checkpoint
            .map(|seq| format!(" AND seq={seq}"))
            .unwrap_or_default();
        let rows = self.conn.query(&format!(
            "SELECT state FROM events WHERE session={}{} ORDER BY seq DESC LIMIT 1",
            quote(id),
            filter
        ))?;
        Ok(serde_json::from_str(
            &rows.first().context("session/checkpoint not found")?[0],
        )?)
    }

    pub(crate) fn has_ambiguous_effect(&self, session: &str) -> Result<bool> {
        Ok(!self.conn.query(&format!("SELECT seq FROM events WHERE session={} AND (kind='tool_ambiguous' OR json_extract(data,'$.output.result.side_effects_may_have_occurred')=1) LIMIT 1",quote(session)))?.is_empty())
    }
    /// Codex mode: every bound session as (setun session, codex session, bound at), oldest first.
    pub fn codex_sessions(&self) -> Result<Vec<(String, String, String)>> {
        let rows = self.conn.query(
            "SELECT session,json_extract(data,'$.codex_session'),at FROM events WHERE kind='codex_session_bound' ORDER BY seq",
        )?;
        Ok(rows
            .into_iter()
            .map(|r| (r[0].clone(), r[1].clone(), r[2].clone()))
            .collect())
    }
    /// Codex mode: the Setun session bound to a Codex session id, if any.
    pub fn codex_session(&self, codex_id: &str) -> Result<Option<String>> {
        let rows = self.conn.query(&format!(
            "SELECT session FROM events WHERE kind='codex_session_bound' AND json_extract(data,'$.codex_session')={} ORDER BY seq LIMIT 1",
            quote(codex_id)
        ))?;
        Ok(rows.first().map(|row| row[0].clone()))
    }
    pub fn events(&self, id: &str) -> Result<Vec<Value>> {
        let rows = self.conn.query(&format!(
            "SELECT seq,kind,data,at FROM events WHERE session={} ORDER BY seq",
            quote(id)
        ))?;
        rows.iter().map(|r| Ok(json!({"seq":r[0].parse::<i64>()?,"kind":r[1],"data":serde_json::from_str::<Value>(&r[2])?,"at":r[3]}))).collect()
    }
    pub fn doctor(&self) -> Result<Value> {
        let rows = self.conn.query("PRAGMA integrity_check")?;
        if rows[0][0] != "ok" {
            bail!("SQLite integrity check failed");
        }
        let rows = self.conn.query("SELECT hash,hex(bytes) FROM artifacts")?;
        for row in &rows {
            ensure!(
                hash(&hex::decode(&row[1])?) == row[0],
                "artifact integrity failure"
            );
        }
        Ok(json!({"sqlite":"ok","artifacts_verified":rows.len(),"shell_os_sandbox":false}))
    }
}
