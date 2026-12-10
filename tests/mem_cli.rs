#[test]
fn cli_sigint_keeps_ambiguous_shell_task_owned_without_replay() {
    use serde_json::json;
    use setun::{
        model::{Call, Config, Limits, Policy},
        runtime::Runtime,
    };
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let root = std::env::temp_dir().join(format!("setun-cli-cancel-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt
        .start(
            "shell task",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: true,
                policy: Policy::WasmMem,
                limits: Limits::default(),
            },
        )
        .unwrap();
    rt.mem_command(
        &mut s,
        "todo",
        json!({"op":"todo","title":"shell task","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    let task = s.active.clone();
    let id = s.id.clone();
    let call = Call {
        id: "external".into(),
        name: "shell".into(),
        arguments: json!({"command":"printf started > marker; sleep 30"}).to_string(),
    };
    let message = json!({"role":"assistant","content":null,"tool_calls":[{"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}]});
    s.frame_mut().messages.push(message.clone());
    s.pending = vec![call];
    rt.store
        .commit(&s, "assistant", json!({"frame":task,"message":message}))
        .unwrap();
    drop(rt);
    let mut child = Command::new(env!("CARGO_BIN_EXE_setun"))
        .args(["resume", "--workspace"])
        .arg(&root)
        .args(["--session", &id])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if serde_json::from_str::<serde_json::Value>(&line).unwrap()["kind"] == "tool_started" {
            break;
        }
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !root.join("marker").exists() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut reader, &mut rest).unwrap();
    assert!(!child.wait().unwrap().success());
    let mut rt = Runtime::open(&root, false).unwrap();
    let stopped = rt.store.load(&id, None).unwrap();
    assert_eq!(stopped.status, "cancelled");
    let record = rt
        .store
        .mem_records("main", stopped.memory.as_ref().unwrap().version, None, 128)
        .unwrap()
        .into_iter()
        .find(|r| r["id"] == task)
        .unwrap();
    assert_eq!(
        record["status"], "active",
        "ambiguous external effect must keep ownership blocked"
    );
    let mut next = rt.start("new session", stopped.config.clone()).unwrap();
    assert!(
        rt.mem_command(&mut next, "cannot-replay", json!({"op":"next"}))
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(root.join("marker")).unwrap(),
        "started"
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn cli_forks_exact_active_memory_checkpoint_and_restarts_without_rewinding_original() {
    use serde_json::json;
    use setun::{
        model::{Config, Limits, Policy},
        runtime::Runtime,
    };
    let root = std::env::temp_dir().join(format!("setun-cli-fork-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt
        .start(
            "original user",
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
    rt.mem_command(
        &mut s,
        "todo",
        json!({"op":"todo","title":"task","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    rt.mem_command(
        &mut s,
        "fact",
        json!({"op":"fact","text":"oldChildAlphaSource","evidence":[]}),
    )
    .unwrap();
    let seq = rt.store.events(&s.id).unwrap().last().unwrap()["seq"]
        .as_i64()
        .unwrap();
    rt.mem_command(
        &mut s,
        "future",
        json!({"op":"fact","text":"future fact","evidence":[]}),
    )
    .unwrap();
    let head = rt.store.mem_head("main").unwrap();
    let id = s.id.clone();
    drop(rt);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_setun"))
        .args(["resume", "--workspace"])
        .arg(&root)
        .args(["--session", &id, "--fork", &seq.to_string(), "--turns", "0"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("session stopped: turn_budget"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rt = Runtime::open(&root, false).unwrap();
    assert_eq!(rt.store.mem_head("main").unwrap(), head);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("forked")
            || String::from_utf8_lossy(&out.stdout).contains("session_stopped")
    );
    assert_eq!(
        rt.store.load(&id, None).unwrap().memory.unwrap().branch,
        "main"
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn cli_wasm_mem_policy_runs_real_scripted_provider_lifecycle() {
    let root = std::env::temp_dir().join(format!("setun-mem-cli-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_setun"))
        .args(["run", "--workspace"])
        .arg(&root)
        .args([
            "--task",
            "fixture-mem-root",
            "--policy",
            "wasm-mem",
            "--endpoint",
            "fixture://scripted",
            "--model",
            "fixture",
            "--tokens",
            "1000000",
            "--turns",
            "24",
            "--context-bytes",
            "131072",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("mem_transition"));
    std::fs::remove_dir_all(root).unwrap();
}
