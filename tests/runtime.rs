use serde_json::{Value, json};
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
    store::hash,
};
use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-work")
            .join(setun::control::id());
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server {
    child: Option<Child>,
    endpoint: String,
}
impl Server {
    fn new() -> Self {
        Self {
            child: None,
            endpoint: "fixture://scripted".into(),
        }
    }
    fn tcp() -> Self {
        let mut child = Command::new("python3")
            .arg("fixtures/provider.py")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut endpoint = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut endpoint)
            .unwrap();
        assert!(endpoint.starts_with("http://"));
        Self {
            child: Some(child),
            endpoint: endpoint.trim().into(),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn config(server: &Server) -> Config {
    Config {
        endpoint: server.endpoint.clone(),
        model: "deterministic-fixture".into(),
        key_env: "SETUN_TEST_UNUSED_KEY".into(),
        shell: false,
        policy: Policy::RecoverableFrames,
        limits: Limits {
            tokens: 1_000_000,
            ..Limits::default()
        },
    }
}

#[test]
fn root_return_checkpoint_is_completed_and_resume_is_inert() {
    let temp = Temp::new();
    let server = Server::new();
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.start("fixture-root", config(&server)).unwrap();
    rt.drive(&mut state).unwrap();
    let events = rt.store.events(&state.id).unwrap();
    let root = events
        .iter()
        .find(|e| e["kind"] == "root_returned")
        .unwrap();
    let seq = root["seq"].as_i64().unwrap();
    let checkpoint = rt.store.load(&state.id, Some(seq)).unwrap();
    assert_eq!(checkpoint.status, "completed");
    let mut recovered = rt.resume(&state.id, None, Some(seq)).unwrap();
    let turns = recovered.usage.turns;
    rt.drive(&mut recovered).unwrap();
    assert_eq!(recovered.status, "completed");
    assert_eq!(recovered.usage.turns, turns);
}

#[test]
fn http_tools_child_recovery_and_exact_projections() {
    let temp = Temp::new();
    let server = Server::new();
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.start("fixture-root", config(&server)).unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "completed");
    assert_eq!(state.frames.len(), 2);
    assert_eq!(state.usage.tools, 5);
    assert!(
        std::fs::read_to_string(temp.0.join("finding.txt"))
            .unwrap()
            .starts_with("cobalt-17")
    );
    let events = rt.store.events(&state.id).unwrap();
    let ret = events
        .iter()
        .find(|e| e["kind"] == "frame_returned")
        .unwrap();
    assert_eq!(
        ret["data"]["unresolved"][0],
        "Does the code match the source?"
    );
    let mut projected = 0;
    for event in &events {
        if event["kind"] == "provider_request" {
            let h = event["data"]["prompt_sha256"].as_str().unwrap();
            let body = rt.store.read_artifact(h).unwrap();
            assert_eq!(hash(&body), h);
            let wire: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(wire["stream"], false);
            projected += 1;
        }
    }
    assert_eq!(projected, 6);
    assert_eq!(rt.store.doctor().unwrap()["sqlite"], "ok");
    let id = state.id.clone();
    drop(rt);
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.resume(&id, Some("continue"), None).unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "completed");
    let first = events[0]["seq"].as_i64().unwrap();
    let fork = rt.resume(&id, Some("fork task"), Some(first)).unwrap();
    assert_ne!(fork.id, id);
    assert_eq!(fork.frames.len(), 1);
}
#[test]
fn budgets_and_malformed_input() {
    let server = Server::new();
    for (task, expect_error) in [("malformed-tool", false), ("malformed-response", true)] {
        let temp = Temp::new();
        let mut rt = Runtime::open(&temp.0, false).unwrap();
        let mut state = rt.start(task, config(&server)).unwrap();
        assert_eq!(rt.drive(&mut state).is_err(), expect_error);
        assert!(!temp.0.join("finding.txt").exists());
    }
    for kind in ["turn", "token", "time", "tool"] {
        let temp = Temp::new();
        let mut rt = Runtime::open(&temp.0, false).unwrap();
        let mut c = config(&server);
        match kind {
            "turn" => c.limits.turns = 0,
            "token" => c.limits.tokens = 0,
            "time" => c.limits.seconds = 0,
            _ => c.limits.tools = 0,
        }
        let mut state = rt.start("fixture-root", c).unwrap();
        rt.drive(&mut state).unwrap();
        assert_eq!(state.status, format!("{kind}_budget"));
        assert_eq!(state.usage.tools, 0);
    }
}
#[test]
fn filesystem_and_store_guards() {
    use std::os::unix::fs::symlink;
    let temp = Temp::new();
    let outside = Temp::new();
    std::fs::write(outside.0.join("secret"), "outside").unwrap();
    symlink(&outside.0, temp.0.join("escape")).unwrap();
    let ws = setun::workspace::Workspace::open(&temp.0).unwrap();
    for path in [
        "../secret",
        "/etc/passwd",
        "escape/secret",
        ".setun/store.sqlite",
        ".git/config",
    ] {
        assert!(ws.read(path).is_err());
        assert!(ws.write(path, "bad").is_err());
    }
    ws.write("normal", "hello").unwrap();
    assert_eq!(ws.read("normal").unwrap(), "hello");
    symlink("normal", temp.0.join("alias")).unwrap();
    assert!(ws.read("alias").is_err());
    let rt = Runtime::open(&temp.0, false).unwrap();
    assert!(Runtime::open(&temp.0, false).is_err());
    let db = setun::db::Db::open(&temp.0.join(".setun/store.sqlite")).unwrap();
    assert!(db.exec("DELETE FROM artifacts").is_ok());
    let h = rt.store.artifact(b"immutable").unwrap();
    assert_eq!(h, rt.store.artifact(b"immutable").unwrap());
    assert!(db.exec("UPDATE artifacts SET hash='bad'").is_err());
    assert!(db.exec("DELETE FROM artifacts").is_err());
    assert_eq!(
        std::fs::read_to_string(outside.0.join("secret")).unwrap(),
        "outside"
    );
}
#[test]
fn durable_started_boundary_is_ambiguous_not_replayed() {
    let temp = Temp::new();
    let server = Server::new();
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.start("test", config(&server)).unwrap();
    let id = state.id.clone();
    let call = setun::model::Call {
        id: "crash-call".into(),
        name: "write_file".into(),
        arguments: json!({"path":"once","content":"original"}).to_string(),
    };
    state.frame_mut().messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}]}));
    state.inflight = Some(call);
    rt.store
        .commit(
            &state,
            "tool_started",
            json!({"test":"crash boundary fixture"}),
        )
        .unwrap();
    rt.workspace
        .write("once", "external side effect already happened")
        .unwrap();
    drop(rt);
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.resume(&id, None, None).unwrap();
    assert!(state.inflight.is_none());
    assert!(
        state.frame().messages.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("ambiguous")
    );
    rt.drive(&mut state).unwrap();
    assert_eq!(
        rt.workspace.read("once").unwrap(),
        "external side effect already happened"
    );
    assert_eq!(
        rt.store
            .events(&id)
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "tool_ambiguous")
            .count(),
        1
    );
}
#[test]
fn process_kill_restart_and_cli_inspection() {
    let temp = Temp::new();
    let server = Server::new();
    let bin = env!("CARGO_BIN_EXE_setun");
    let mut child = Command::new(bin)
        .args([
            "run",
            "--workspace",
            temp.0.to_str().unwrap(),
            "--endpoint",
            &server.endpoint,
            "--task",
            "shell-crash",
            "--model",
            "fixture",
            "--enable-shell",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut id = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        let event: Value = serde_json::from_str(&line).unwrap();
        if event["kind"] == "session_started" {
            id = event["session"].as_str().unwrap().into();
        }
        if event["kind"] == "tool_started" {
            break;
        }
    }
    let until = Instant::now() + Duration::from_secs(3);
    while !temp.0.join("marker").exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Kill the runtime only: its shell can outlive SIGKILL. Recovery must not replay it.
    child.kill().unwrap();
    child.wait().unwrap();
    let output = Command::new(bin)
        .args([
            "resume",
            "--workspace",
            temp.0.to_str().unwrap(),
            "--session",
            &id,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("tool_ambiguous"));
    let output = Command::new(bin)
        .args([
            "inspect",
            "--workspace",
            temp.0.to_str().unwrap(),
            "--session",
            &id,
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let state: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(state["status"], "completed");
    assert_eq!(
        std::fs::read_to_string(temp.0.join("marker")).unwrap(),
        "started"
    );
    let pid: i32 = std::fs::read_to_string(temp.0.join("shell.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}

#[test]
#[ignore = "requires localhost TCP bind permission; pipe HTTP fixture tests run by default"]
fn tcp_http_provider_path() {
    let temp = Temp::new();
    let server = Server::tcp();
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.start("fixture-root", config(&server)).unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "completed");
}

#[test]
fn final_response_checkpoint_returns_without_another_request() {
    let temp = Temp::new();
    let server = Server::new();
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.start("final-boundary", config(&server)).unwrap();
    state
        .frame_mut()
        .messages
        .push(json!({"role":"assistant","content":"Already answered."}));
    state.pending_final = true;
    rt.store
        .commit(
            &state,
            "assistant",
            json!({"test":"crash after final response"}),
        )
        .unwrap();
    let id = state.id.clone();
    drop(rt);
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.resume(&id, None, None).unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(state.status, "completed");
    assert_eq!(state.usage.turns, 0);
}
#[test]
fn provider_shapes_are_validated_before_tools_run() {
    let valid = json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"id","type":"function","function":{"name":"read_file","arguments":"{}"}}]}}]});
    assert!(setun::provider::parse_response(&valid).is_ok());
    let mut duplicate = valid.clone();
    duplicate["choices"][0]["message"]["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(valid["choices"][0]["message"]["tool_calls"][0].clone());
    assert!(setun::provider::parse_response(&duplicate).is_err());
    for malformed in [
        json!({}),
        json!({"choices":[]}),
        json!({"choices":[{"message":{"role":"tool","content":"bad"}}]}),
        json!({"choices":[{"message":{"role":"assistant","content":22}}]}),
    ] {
        assert!(setun::provider::parse_response(&malformed).is_err());
    }
}
#[test]
fn shell_caps_output_and_honors_deadline() {
    let temp = Temp::new();
    let ws = setun::workspace::Workspace::open(&temp.0).unwrap();
    let output = ws
        .shell("yes x", &setun::control::Control::new(200))
        .unwrap();
    assert_eq!(output["interrupted"], true);
    assert_eq!(output["truncated"], true);
    assert!(output["stdout"].as_str().unwrap().len() <= 65536);
    let start = Instant::now();
    let output = ws
        .shell("sleep 10", &setun::control::Control::new(50))
        .unwrap();
    assert_eq!(output["interrupted"], true);
    assert!(start.elapsed() < Duration::from_secs(2));
    let output = ws
        .shell(
            "printf '%s' \"${OPENAI_API_KEY-unset}\"",
            &setun::control::Control::new(1000),
        )
        .unwrap();
    assert_eq!(output["stdout"], "unset");
}
#[test]
fn cli_rejects_malformed_options() {
    let temp = Temp::new();
    for args in [
        vec!["run", "--workspace", ".", "--task", "x", "--bogus", "yes"],
        vec!["run", "--workspace", ".", "--task", "x", "--turns", "nope"],
        vec![
            "resume",
            "--workspace",
            ".",
            "--session",
            "x",
            "--fork",
            "not-a-number",
        ],
    ] {
        let args = args
            .into_iter()
            .map(|a| {
                if a == "." {
                    temp.0.to_str().unwrap()
                } else {
                    a
                }
            })
            .collect::<Vec<_>>();
        let out = Command::new(env!("CARGO_BIN_EXE_setun"))
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(serde_json::from_slice::<Value>(&out.stderr).is_ok());
    }
}

#[test]
fn unstarted_call_continues_once_and_events_are_append_only() {
    let temp = Temp::new();
    let server = Server::new();
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.start("pending-test", config(&server)).unwrap();
    let id = state.id.clone();
    let call = setun::model::Call {
        id: "pending".into(),
        name: "write_file".into(),
        arguments: json!({"path":"once","content":"executed once"}).to_string(),
    };
    state.frame_mut().messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}]}));
    state.pending.push(call);
    rt.store
        .commit(
            &state,
            "assistant",
            json!({"test":"before started boundary"}),
        )
        .unwrap();
    drop(rt);
    let mut rt = Runtime::open(&temp.0, false).unwrap();
    let mut state = rt.resume(&id, None, None).unwrap();
    rt.drive(&mut state).unwrap();
    assert_eq!(rt.workspace.read("once").unwrap(), "executed once");
    assert_eq!(state.usage.tools, 1);
    let db = setun::db::Db::open(&temp.0.join(".setun/store.sqlite")).unwrap();
    assert!(db.exec("UPDATE events SET kind='bad'").is_err());
    assert!(db.exec("DELETE FROM events").is_err());
}
#[test]
fn sigint_persists_cancellation_and_kills_shell_group() {
    let temp = Temp::new();
    let bin = env!("CARGO_BIN_EXE_setun");
    let mut child = Command::new(bin)
        .args([
            "run",
            "--workspace",
            temp.0.to_str().unwrap(),
            "--endpoint",
            "fixture://scripted",
            "--task",
            "shell-crash",
            "--enable-shell",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut id = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        let event: Value = serde_json::from_str(&line).unwrap();
        if event["kind"] == "session_started" {
            id = event["session"].as_str().unwrap().into();
        }
        if event["kind"] == "tool_started" {
            break;
        }
    }
    let until = Instant::now() + Duration::from_secs(3);
    while !temp.0.join("marker").exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut reader, &mut rest).unwrap();
    assert!(!child.wait().unwrap().success());
    let rt = Runtime::open(&temp.0, false).unwrap();
    let state = rt.store.load(&id, None).unwrap();
    assert_eq!(state.status, "cancelled");
    assert!(state.inflight.is_none());
    assert_eq!(rt.workspace.read("marker").unwrap(), "started");
}
#[test]
fn policies_share_executor_but_project_different_histories() {
    let server = Server::new();
    let mut requests = Vec::new();
    for policy in [Policy::PlainLoop, Policy::RecoverableFrames] {
        let temp = Temp::new();
        let mut rt = Runtime::open(&temp.0, false).unwrap();
        let mut config = config(&server);
        config.policy = policy;
        let mut state = rt.start("fixture-root", config).unwrap();
        rt.drive(&mut state).unwrap();
        assert_eq!(state.status, "completed");
        assert_eq!(state.usage.tools, 5);
        assert_eq!(state.usage.turns, 6);
        let events = rt.store.events(&state.id).unwrap();
        let event = events
            .iter()
            .filter(|e| e["kind"] == "provider_request")
            .nth(1)
            .unwrap();
        let body = rt
            .store
            .read_artifact(event["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        requests.push(request);
    }
    assert!(
        requests[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["content"] == "fixture-root")
    );
    assert!(
        !requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["content"] == "fixture-root")
    );
}
