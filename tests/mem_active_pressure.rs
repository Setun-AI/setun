use serde_json::json;
use setun::{
    model::{Call, Config, Limits, Policy},
    runtime::Runtime,
};
fn config() -> Config {
    Config {
        endpoint: "fixture://scripted".into(),
        model: "fixture".into(),
        key_env: "unused".into(),
        shell: false,
        policy: Policy::WasmMem,
        limits: Limits {
            turns: 0,
            tools: 1000,
            tokens: 10000000,
            seconds: 120,
        },
    }
}
#[test]
fn one_active_task_retires_real_file_rounds_without_mem_calls_and_fences_future_evidence() {
    let root = std::env::temp_dir().join(format!("setun-pressure-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("large"),
        "oldChildAlphaSource".to_owned() + &"x".repeat(20000),
    )
    .unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("original current user", config()).unwrap();
    s.context_bytes = 32768;
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"one task","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    let mut checkpoint = 0;
    let mut old_handle = String::new();
    let mut future_handle = String::new();
    for i in 0..80 {
        let call = Call {
            id: format!("read-{i}"),
            name: "read_file".into(),
            arguments: json!({"path":"large"}).to_string(),
        };
        let message = json!({"role":"assistant","content":null,"tool_calls":[{"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}]});
        s.frame_mut().messages.push(message.clone());
        s.pending = vec![call];
        s.status = "running".into();
        rt.store
            .commit(&s, "assistant", json!({"frame":s.active,"message":message}))
            .unwrap();
        rt.drive(&mut s).unwrap();
        if i == 0 {
            checkpoint = rt.store.events(&s.id).unwrap().last().unwrap()["seq"]
                .as_i64()
                .unwrap();
            old_handle = s.frame().evidence.last().unwrap().clone();
        }
        if i == 1 {
            future_handle = s.frame().archive_head.clone().unwrap_or_default();
        }
    }
    assert!(
        serde_json::to_vec(&s).unwrap().len() < 100000,
        "resident state grew with active tool history: {}",
        serde_json::to_vec(&s).unwrap().len()
    );
    assert!(s.frame().retired_rounds > 0);
    let archive = s.frame().archive_head.clone().unwrap();
    assert!(rt.mem_evidence_page(&s, &archive, 0, 8192).is_ok());
    let latest = rt.store.events(&s.id).unwrap().last().unwrap()["seq"]
        .as_i64()
        .unwrap();
    let chain_fork = rt.resume(&s.id, None, Some(latest)).unwrap();
    let archive_json: serde_json::Value =
        serde_json::from_slice(&rt.store.read_artifact(&archive).unwrap()).unwrap();
    let previous = archive_json["previous"]
        .as_str()
        .expect("multiple retired archives");
    assert!(
        rt.mem_evidence_page(&chain_fork, previous, 0, 1024).is_ok(),
        "fork lost earlier archive chain authorization"
    );
    let fork = rt.resume(&s.id, None, Some(checkpoint)).unwrap();
    assert!(rt.mem_evidence_page(&fork, &old_handle, 0, 1024).is_ok());
    if !future_handle.is_empty() {
        assert!(
            rt.mem_evidence_page(&fork, &future_handle, 0, 1024)
                .is_err()
        );
    }
    assert!(rt.mem_evidence_page(&fork, &archive, 0, 1024).is_err());
    let mut resumed = rt
        .resume(&s.id, Some("child added user: write B instead of A"), None)
        .unwrap();
    resumed.config.limits.turns = 1;
    resumed.context_bytes = 32768;
    rt.drive(&mut resumed).unwrap();
    let event = rt
        .store
        .events(&resumed.id)
        .unwrap()
        .into_iter()
        .find(|e| e["kind"] == "provider_request")
        .unwrap();
    let receipt = &event["data"]["projection"];
    for reference in receipt["page_refs"].as_array().unwrap().iter().chain(
        receipt["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| &r["page"]),
    ) {
        let handle = reference["handle"].as_str().unwrap();
        assert!(
            rt.mem_evidence_page(&resumed, handle, 0, 1024).is_ok(),
            "advertised handle {handle} inaccessible"
        );
    }
    let request: serde_json::Value = serde_json::from_slice(
        &rt.store
            .read_artifact(event["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let users = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(users.iter().any(|s| s.contains("original current user")));
    assert!(users.iter().any(|s| s.contains("child added user")));
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn checkpoint_between_file_rounds_same_mem_version_denies_future_handle_and_projects_fork() {
    let root = std::env::temp_dir().join(format!("setun-acl-fork-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a"), "checkpoint A").unwrap();
    std::fs::write(root.join("b"), "future B").unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("original current user", config()).unwrap();
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"one task","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    let calls = vec![
        Call {
            id: "read-a".into(),
            name: "read_file".into(),
            arguments: json!({"path":"a"}).to_string(),
        },
        Call {
            id: "read-b".into(),
            name: "read_file".into(),
            arguments: json!({"path":"b"}).to_string(),
        },
    ];
    let message = json!({"role":"assistant","content":null,"tool_calls":calls.iter().map(|c|json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments}})).collect::<Vec<_>>()});
    s.frame_mut().messages.push(message.clone());
    s.pending = calls;
    s.config.limits.tools = 1;
    rt.store
        .commit(&s, "assistant", json!({"frame":s.active,"message":message}))
        .unwrap();
    rt.drive(&mut s).unwrap();
    let checkpoint = rt.store.events(&s.id).unwrap().last().unwrap()["seq"]
        .as_i64()
        .unwrap();
    let version = s.memory.as_ref().unwrap().version;
    let a = s.frame().evidence.last().unwrap().clone();
    s.config.limits.tools = 2;
    s.status = "running".into();
    rt.drive(&mut s).unwrap();
    let b = s.frame().evidence.last().unwrap().clone();
    assert_ne!(a, b);
    let mut fork = rt.resume(&s.id, None, Some(checkpoint)).unwrap();
    assert!(fork.memory.as_ref().unwrap().version >= version);
    assert!(rt.mem_evidence_page(&fork, &a, 0, 1024).is_ok());
    assert!(rt.mem_evidence_page(&fork, &b, 0, 1024).is_err());
    fork.config.limits.tools = 100;
    fork.config.limits.turns = 1;
    fork.status = "running".into();
    rt.drive(&mut fork).unwrap();
    let request_event = rt
        .store
        .events(&fork.id)
        .unwrap()
        .into_iter()
        .find(|e| e["kind"] == "provider_request")
        .unwrap();
    for round in request_event["data"]["projection"]["retained"]
        .as_array()
        .unwrap()
    {
        if round["page"]["events"]["first"].as_u64().unwrap() <= checkpoint as u64 {
            assert!(
                round["page"]["events"]["last"].as_u64().unwrap() <= checkpoint as u64,
                "inherited source range leaked beyond checkpoint: {round}"
            );
        }
    }
    assert!(
        rt.store
            .events(&fork.id)
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "provider_request")
    );
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
