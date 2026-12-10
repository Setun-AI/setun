use serde_json::{Value, json};
use setun::{
    model::{Call, Config, Limits, Policy},
    runtime::Runtime,
};

#[test]
fn model_pages_preserve_navigation_utf8_loss_flags_and_scope_at_byte_edges() {
    let root = std::env::temp_dir().join(format!("setun-page-edges-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let cfg = Config {
        endpoint: "fixture://scripted".into(),
        model: "fixture".into(),
        key_env: "unused".into(),
        shell: false,
        policy: Policy::WasmMem,
        limits: Limits {
            turns: 1,
            tools: 100,
            tokens: 1000000,
            seconds: 120,
        },
    };
    let cases = [
        (
            [vec![b'a'; 1023], "Äfollowing".as_bytes().to_vec()].concat(),
            0,
            12000,
            1034,
            false,
        ),
        (
            [vec![b'a'; 1023], "Äfollowing".as_bytes().to_vec()].concat(),
            0,
            1024,
            1023,
            false,
        ),
        // Zero expected bytes selects a maximal-fit assertion below for these
        // nonempty, JSON-expanding inputs; their navigation remains byte-exact.
        (vec![0; 20000], 0, 65536, 0, false),
        (vec![255; 20000], 0, 65536, 0, true),
        ("Äend".as_bytes().to_vec(), 1, 900, 4, true),
        (b"exact end".to_vec(), 9, 900, 0, false),
    ];
    for (i, (raw, offset, limit, expected_bytes, lossy)) in cases.into_iter().enumerate() {
        let mut s = rt.start("inspect edges", cfg.clone()).unwrap();
        let h = rt.store.artifact(&raw).unwrap();
        s.frame_mut().evidence.push(h.clone());
        let args = json!({"handle":h,"offset":offset,"limit":limit}).to_string();
        s.frame_mut().messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":"edge","type":"function","function":{"name":"inspect_evidence","arguments":args}}]}));
        s.pending.push(Call {
            id: "edge".into(),
            name: "inspect_evidence".into(),
            arguments: args,
        });
        rt.store
            .commit(
                &s,
                "assistant",
                json!({"frame":s.active,"message":s.frame().messages.last().unwrap()}),
            )
            .unwrap();
        let version = s.memory.as_ref().unwrap().version;
        rt.drive(&mut s).unwrap();
        assert_eq!(version, s.memory.as_ref().unwrap().version);
        let events = rt.store.events(&s.id).unwrap();
        let event = events
            .iter()
            .find(|e| e["kind"] == "provider_request")
            .unwrap();
        let bytes = rt
            .store
            .read_artifact(event["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let tool = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .unwrap();
        let content = tool["content"].as_str().unwrap();
        let wrapped: Value = serde_json::from_str(content).unwrap();
        let p = &wrapped["result"];
        let expected_bytes = if expected_bytes == 0 && offset < raw.len() {
            let consumed = p["bytes"].as_u64().unwrap() as usize;
            assert!(consumed > 1024 && consumed < raw.len() && consumed <= limit);
            // One more source byte must exceed the same native wrapped cap.
            let mut larger = wrapped.clone();
            larger["result"]["bytes"] = json!(consumed + 1);
            larger["result"]["effective_page_bytes"] = json!(consumed + 1);
            larger["result"]["next_offset"] = json!(offset + consumed + 1);
            larger["result"]["text"] =
                json!(String::from_utf8_lossy(&raw[offset..offset + consumed + 1]));
            assert!(serde_json::to_vec(&larger).unwrap().len() > 8192);
            consumed
        } else {
            expected_bytes
        };
        assert_eq!(p["bytes"], expected_bytes, "case {i}: {content}");
        assert_eq!(p["offset"], offset);
        assert_eq!(p["text_is_lossy"], lossy);
        assert_eq!(
            p["text"],
            String::from_utf8_lossy(&raw[offset..offset + expected_bytes]).as_ref()
        );
        assert_eq!(
            p["next_offset"],
            if offset + expected_bytes < raw.len() {
                json!(offset + expected_bytes)
            } else {
                Value::Null
            }
        );
        assert!(p.get("hex").is_none());
        assert!(content.len() <= 8192);
        assert!(bytes.len() + 4096 <= s.context_bytes);
        assert_eq!(rt.store.read_artifact(&h).unwrap(), raw);
        let other = rt.start("not authorized", cfg.clone()).unwrap();
        assert!(rt.mem_evidence_page(&other, &h, offset, limit).is_err());
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
