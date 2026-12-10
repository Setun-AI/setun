use setun::store::Store;
use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("setun-privacy-{}", setun::control::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(directory)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn workspace_state_stays_out_of_git_in_nested_and_linked_workspaces() {
    let temp = Temp::new();
    let repo = temp.0.join("main repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.excludesFile", "/dev/null"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Setun Test",
            "-c",
            "user.email=setun@example.test",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-qm",
            "test",
        ],
    );
    let linked = temp.0.join("linked repo");
    git(
        &repo,
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    let exclude = repo.join(".git/info/exclude");
    let previous = "# existing entry without a newline\n*.keep-private";
    fs::write(&exclude, previous).unwrap();
    for workspace in [linked.join("sub project"), repo.clone()] {
        fs::create_dir_all(&workspace).unwrap();
        let store = Store::open(&workspace, false).unwrap();
        fs::write(workspace.join("source.txt"), "ordinary project file").unwrap();
        let staged = git(&workspace, &["add", "--dry-run", "--", "."]);
        assert_eq!(staged.lines().count(), 1, "{staged}");
        assert!(staged.trim_end().ends_with("source.txt'"), "{staged}");
        assert!(!workspace.join(".gitignore").exists());
        drop(store);
        drop(Store::open(&workspace, false).unwrap());
    }
    assert_eq!(
        fs::read_to_string(exclude).unwrap(),
        format!("{previous}\n.setun/\n")
    );
}

#[test]
fn opening_a_store_tightens_existing_permissions_and_preserves_data() {
    let temp = Temp::new();
    let state = temp.0.join(".setun");
    let database = state.join("store.sqlite");
    let lock = state.join("lock");
    let store = Store::open(&temp.0, false).unwrap();
    let artifact = store.artifact(b"test output").unwrap();
    for entry in fs::read_dir(&state).unwrap() {
        assert_eq!(
            entry.unwrap().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o700
    );
    drop(store);

    for (path, mode) in [(&state, 0o755), (&database, 0o644), (&lock, 0o644)] {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }
    let store = Store::open(&temp.0, false).unwrap();
    assert_eq!(store.read_artifact(&artifact).unwrap(), b"test output");
    for (path, mode) in [(&state, 0o700), (&database, 0o600), (&lock, 0o600)] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            mode
        );
    }
}
