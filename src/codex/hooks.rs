//! `setun codex-hook <event>`: the command Codex hooks run. It forwards the hook's
//! JSON to the workspace daemon and prints the daemon's reply. It never fails the
//! hook: without a reachable daemon it exits 0 and prints nothing.
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DAEMON_FILE: &str = "codexd.json";
pub const DENY_FILE: &str = "codex-deny.txt";

/// Operator deny list: `<workspace>/.setun/codex-deny.txt`, one substring per line
/// (`#` comments). Absent or empty by default, so nothing is denied.
pub fn denied(workspace: &Path, tool_input: &str) -> Option<String> {
    let text = std::fs::read_to_string(workspace.join(".setun").join(DENY_FILE)).ok()?;
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .find(|pattern| tool_input.contains(pattern))
        .map(str::to_owned)
}

/// The daemon record for the workspace containing `start`, searching upwards.
pub fn find_daemon(start: &Path) -> Option<(PathBuf, Value)> {
    let mut dir = Some(start);
    while let Some(path) = dir {
        let file = path.join(".setun").join(DAEMON_FILE);
        if let Ok(text) = std::fs::read_to_string(&file)
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            return Some((path.to_path_buf(), value));
        }
        dir = path.parent();
    }
    None
}

pub fn client(event: &str) {
    let mut input = Vec::new();
    if std::io::stdin()
        .take(16 * 1024 * 1024)
        .read_to_end(&mut input)
        .is_err()
    {
        return;
    }
    let payload: Value = serde_json::from_slice(&input).unwrap_or(Value::Null);
    let url = std::env::var("SETUN_CODEXD")
        .ok()
        .filter(|u| u.starts_with("http://127.0.0.1:"))
        .or_else(|| {
            let cwd = payload["cwd"].as_str().map(PathBuf::from)?;
            find_daemon(&cwd)?.1["url"].as_str().map(str::to_owned)
        });
    let Some(url) = url else {
        return;
    };
    if !event
        .bytes()
        .all(|b| b.is_ascii_alphanumeric())
    {
        return;
    }
    if let Ok(reply) = super::gateway::http(
        "POST",
        &format!("{url}/hook/{event}"),
        Some(&input),
        Duration::from_secs(10),
    ) && let Ok(value) = serde_json::from_slice::<Value>(&reply)
        && !value.is_null()
    {
        println!("{value}");
    }
}
