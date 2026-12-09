use serde_json::{Value, json};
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
            tools: 2000,
            tokens: 100000000,
            seconds: 120,
        },
    }
}
fn round(rt: &mut Runtime, s: &mut setun::model::State, id: usize, name: &str, args: Value) {
    let call = Call {
        id: format!("round-{id}"),
        name: name.into(),
        arguments: args.to_string(),
    };
    let message = json!({"role":"assistant","content":null,"tool_calls":[{"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}]});
    s.frame_mut().messages.push(message.clone());
    s.pending = vec![call];
    s.status = "running".into();
    rt.store
        .commit(s, "assistant", json!({"frame":s.active,"message":message}))
        .unwrap();
    rt.drive(s).unwrap();
}
fn wire(rt: &Runtime, s: &setun::model::State) -> Value {
    let event = rt
        .store
        .events(&s.id)
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e["kind"] == "provider_request")
        .unwrap();
    serde_json::from_slice(
        &rt.store
            .read_artifact(event["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap()
}
#[test]
fn adaptive_pages_honor_ascii_request_and_bound_actual_wrapped_bytes() {
    let root = std::env::temp_dir().join(format!("setun-adaptive-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    for (raw, limit, exact) in [
        (vec![b'a'; 20000], 4096, Some(4096)),
        ("Ä🙂".repeat(10000).into_bytes(), 65536, None),
        (vec![0; 20000], 65536, None),
        (vec![255; 20000], 65536, None),
    ] {
        let mut s = rt.start("page", config()).unwrap();
        let h = rt.store.artifact(&raw).unwrap();
        s.frame_mut().evidence.push(h.clone());
        round(
            &mut rt,
            &mut s,
            0,
            "inspect_evidence",
            json!({"handle":h,"offset":0,"limit":limit}),
        );
        s.config.limits.turns = 1;
        s.status = "running".into();
        rt.drive(&mut s).unwrap();
        let body = wire(&rt, &s);
        let content = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .unwrap()["content"]
            .as_str()
            .unwrap();
        let wrapped: Value = serde_json::from_str(content).unwrap();
        let p = &wrapped["result"];
        let n = p["bytes"].as_u64().unwrap() as usize;
        if let Some(exact) = exact {
            assert_eq!(n, exact);
        } else {
            assert!(n > 1024);
        }
        assert!(content.len() <= 8192);
        assert!(n <= limit);
        assert_eq!(p["next_offset"], n);
        assert_eq!(p["text"], String::from_utf8_lossy(&raw[..n]).as_ref());
        assert_eq!(p["text_is_lossy"], std::str::from_utf8(&raw[..n]).is_err());
        assert_eq!(
            rt.mem_evidence_page(&s, &h, 0, n).unwrap()["hex"],
            hex::encode_upper(&raw[..n])
        );
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn adaptive_pages_keep_byte_cursors_eof_loss_flags_limits_and_scope() {
    let root = std::env::temp_dir().join(format!("setun-adaptive-edges-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    for (raw, offset, limit, expected, lossy) in [
        ("abcÄfollowing".as_bytes().to_vec(), 0, 4, 3, false),
        ("Äend".as_bytes().to_vec(), 1, 900, 4, true),
        (b"exact end".to_vec(), 9, 900, 0, false),
        (vec![0xff, 0, 1, 2], 0, 1, 1, true),
    ] {
        let mut s = rt.start("edge pages", config()).unwrap();
        let h = rt.store.artifact(&raw).unwrap();
        s.frame_mut().evidence.push(h.clone());
        let other = rt.start("other scope", config()).unwrap();
        assert!(rt.mem_evidence_page(&other, &h, offset, limit).is_err());
        assert!(rt.mem_evidence_page(&s, &h, offset, 0).is_err());
        assert!(rt.mem_evidence_page(&s, &h, offset, 65537).is_err());
        round(
            &mut rt,
            &mut s,
            0,
            "inspect_evidence",
            json!({"handle":h,"offset":offset,"limit":limit}),
        );
        s.config.limits.turns = 1;
        s.status = "running".into();
        rt.drive(&mut s).unwrap();
        let body = wire(&rt, &s);
        let text = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(text.len() <= 8192);
        let wrapped: Value = serde_json::from_str(text).unwrap();
        let page = &wrapped["result"];
        assert_eq!(page["bytes"], expected);
        assert_eq!(page["offset"], offset);
        assert_eq!(page["text_is_lossy"], lossy);
        assert_eq!(
            page["text"],
            String::from_utf8_lossy(&raw[offset..offset + expected]).as_ref()
        );
        assert_eq!(
            page["next_offset"],
            if offset + expected < raw.len() {
                json!(offset + expected)
            } else {
                Value::Null
            }
        );
        assert_eq!(rt.store.read_artifact(&h).unwrap(), raw);
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn thousand_small_rounds_are_count_bounded_with_authorized_complete_archives() {
    let root = std::env::temp_dir().join(format!("setun-count-pressure-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("small"), "small evidence").unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("bounded work", config()).unwrap();
    s.context_bytes = 262144;
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"bounded episode","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    let mut plateau = 0;
    for i in 0..1000 {
        round(&mut rt, &mut s, i, "read_file", json!({"path":"small"}));
        if i == 199 {
            plateau = serde_json::to_vec(&s).unwrap().len();
        }
    }
    assert_eq!(s.frame().retired_rounds, 872);
    assert!(serde_json::to_vec(&s).unwrap().len() <= plateau + 4096);
    let handle = s.frame().archive_head.as_ref().unwrap();
    assert!(rt.mem_evidence_page(&s, handle, 0, 4096).is_ok());
    let archived: Value = serde_json::from_slice(&rt.store.read_artifact(handle).unwrap()).unwrap();
    let messages = archived["messages"].as_array().unwrap();
    let call = &messages.iter().find(|m| m["role"] == "assistant").unwrap()["tool_calls"][0]["id"];
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "tool" && &m["tool_call_id"] == call)
    );
    s.config.limits.turns = 1;
    s.status = "running".into();
    rt.drive(&mut s).unwrap();
    let body = wire(&rt, &s);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.iter().filter(|m| m["role"] == "tool").count(), 128);
    for tool in messages.iter().filter(|m| m["role"] == "tool") {
        assert!(messages.iter().any(|m| {
            m["role"] == "assistant"
                && m["tool_calls"]
                    .as_array()
                    .is_some_and(|calls| calls.iter().any(|c| c["id"] == tool["tool_call_id"]))
        }));
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn twelve_small_complete_rounds_remain_on_provider_wire() {
    let root = std::env::temp_dir().join(format!("setun-small-rounds-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("small"), "small literal evidence").unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt.start("retain work", config()).unwrap();
    s.context_bytes = 262144;
    rt.mem_command(
        &mut s,
        "plan",
        json!({"op":"todo","title":"read pages","children":[],"parent_id":null}),
    )
    .unwrap();
    rt.mem_command(&mut s, "enter", json!({"op":"next"}))
        .unwrap();
    for i in 0..12 {
        round(&mut rt, &mut s, i, "read_file", json!({"path":"small"}));
    }
    s.config.limits.turns = 1;
    s.status = "running".into();
    rt.drive(&mut s).unwrap();
    let body = wire(&rt, &s);
    let ids: Vec<_> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["tool_call_id"].as_str().unwrap())
        .collect();
    for i in 0..12 {
        assert!(
            ids.contains(&format!("round-{i}").as_str()),
            "missing round {i}: {ids:?}"
        );
    }
    assert_eq!(s.frame().retired_rounds, 0);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
