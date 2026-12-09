use serde_json::{Value, json};
use std::process::Command;
fn cli(p: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_setun"))
        .arg(args[0])
        .arg("--workspace")
        .arg(p)
        .args(&args[1..])
        .output()
        .unwrap()
}
#[test]
fn cli_memory_edits_wait_answer_and_resume_are_real_guest_operations() {
    let p = std::env::temp_dir().join(format!("setun-mem-cli-v2-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    let mut runtime = setun::runtime::Runtime::open(&p, false).unwrap();
    let state = runtime
        .start(
            "operator CLI fixture",
            setun::model::Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: setun::model::Policy::WasmMem,
                limits: Default::default(),
            },
        )
        .unwrap();
    let session = state.id.clone();
    drop(runtime);
    let call = |op: Value| {
        let out = cli(
            &p,
            &["mem", "--session", &session, "--operation", &op.to_string()],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let task =
        call(json!({"op":"todo","title":"edit me","children":[],"parent_id":null}))["task_writes"]
            [0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
    call(json!({"op":"note","task_id":task,"text":"CLI finding","evidence":[]}));
    call(json!({"op":"update","task_id":task,"title":"renamed","reason":"new plan"}));
    call(json!({"op":"wait","task_id":task,"reason":"operator approval"}));
    call(json!({"op":"resolve","task_id":task,"reason":"approved"}));
    let prerequisite = call(
        json!({"op":"todo","title":"CLI prerequisite","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        json!({"op":"block","task_id":task,"dependencies":[prerequisite],"reason":"CLI dependency"}),
    );
    assert_eq!(
        call(json!({"op":"next"}))["task_writes"][0]["id"],
        prerequisite
    );
    call(json!({"op":"pop","result":"CLI prerequisite done","evidence":[],"unresolved":[]}));
    let q =
        call(json!({"op":"ask","parent_id":task,"question":"Proceed?"}))["task_writes"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
    let out = cli(
        &p,
        &[
            "mem-answer",
            "--session",
            &session,
            "--task-id",
            &q,
            "--answer",
            "yes",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    call(json!({"op":"next"}));
    call(json!({"op":"pop","result":"finished after real answer","evidence":[],"unresolved":[]}));
    assert_eq!(
        call(json!({"op":"show","task_id":task,"cursor":null}))["tasks"][0]["status"],
        "done"
    );
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn help_documents_operator_memory_rules_and_destructive_scope() {
    let out = Command::new(env!("CARGO_BIN_EXE_setun"))
        .arg("--help")
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    for command in [
        "mem-answer",
        "rule-set",
        "rule-delete",
        "wipe-managed-store",
        "ALL-MANAGED-DATA",
    ] {
        assert!(text.contains(command), "{command}");
    }
}
#[test]
fn cli_rules_and_explicit_whole_wipe_are_offline() {
    let p = std::env::temp_dir().join(format!("setun-cli-v2-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    let r = cli(
        &p,
        &[
            "rule-set",
            "--name",
            "format",
            "--text",
            "CLI_RULE_SENTINEL",
            "--expected-revision",
            "0",
        ],
    );
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let r = cli(&p, &["rule-list"]);
    assert!(r.status.success());
    assert!(String::from_utf8_lossy(&r.stdout).contains("CLI_RULE_SENTINEL"));
    let r = cli(&p, &["wipe-managed-store"]);
    assert!(r.status.success());
    let plan: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(plan["executed"], false);
    assert!(
        !cli(&p, &["wipe-managed-store", "--confirm", "wrong"])
            .status
            .success()
    );
    let r = cli(&p, &["wipe-managed-store", "--confirm", "ALL-MANAGED-DATA"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["executed"],
        true
    );
    let r = cli(&p, &["rule-list"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap(),
        json!([])
    );
    std::fs::remove_dir_all(p).unwrap();
}
