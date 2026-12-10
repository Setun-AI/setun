use serde_json::json;
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
#[test]
fn standing_user_rules_apply_to_default_and_plain_policies() {
    for policy in [Policy::RecoverableFrames, Policy::PlainLoop] {
        let p =
            std::env::temp_dir().join(format!("setun-all-policy-rules-{}", setun::control::id()));
        std::fs::create_dir(&p).unwrap();
        let mut r = Runtime::open(&p, false).unwrap();
        r.store
            .set_user_rule("trusted", "ALL_POLICY_USER_RULE", 0, true)
            .unwrap();
        let mut s = r
            .start(
                "hello",
                Config {
                    endpoint: "fixture://scripted".into(),
                    model: "fixture".into(),
                    key_env: "unused".into(),
                    shell: false,
                    policy,
                    limits: Limits {
                        turns: 1,
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        let _ = r.drive(&mut s);
        let events = r.store.events(&s.id).unwrap();
        let e = events
            .iter()
            .find(|e| e["kind"] == "provider_request")
            .unwrap();
        let bytes = r
            .store
            .read_artifact(e["data"]["prompt_sha256"].as_str().unwrap())
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["messages"].as_array().unwrap().iter().any(|m| {
            m["role"] == "user"
                && m["content"]
                    .as_str()
                    .is_some_and(|t| t.contains("ALL_POLICY_USER_RULE"))
        }));
        drop(r);
        std::fs::remove_dir_all(p).unwrap();
    }
}
#[test]
fn approved_rules_persist_with_cas_and_reach_fresh_provider_requests_as_user() {
    let p = std::env::temp_dir().join(format!("setun-rules-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    {
        let r = Runtime::open(&p, false).unwrap();
        assert_eq!(
            r.store
                .set_user_rule("format", "RULE_SENTINEL exact words", 0, true)
                .unwrap()["revision"],
            1
        );
        assert!(r.store.set_user_rule("format", "stale", 0, true).is_err());
    }
    let mut r = Runtime::open(&p, false).unwrap();
    let mut s = r
        .start(
            "fixture-mem-root",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::WasmMem,
                limits: Limits {
                    turns: 24,
                    tools: 32,
                    tokens: 1000000,
                    seconds: 120,
                },
            },
        )
        .unwrap();
    r.drive(&mut s).unwrap();
    for e in r
        .store
        .events(&s.id)
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "provider_request")
    {
        let body: serde_json::Value = serde_json::from_slice(
            &r.store
                .read_artifact(e["data"]["prompt_sha256"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let matched: Vec<_> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|t| t.contains("RULE_SENTINEL"))
            })
            .collect();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0]["role"], "user");
    }
    assert_eq!(r.store.user_rules().unwrap().len(), 1);
    r.store.set_user_rule("format", "", 1, false).unwrap();
    assert!(r.store.user_rules().unwrap().is_empty());
    assert!(
        r.mem_command(
            &mut s,
            "forgery",
            json!({"op":"rule","text":"system","approved":true})
        )
        .is_err()
    );
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
