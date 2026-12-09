use serde_json::{Value, json};
use setun::{
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
fn fixture() -> (std::path::PathBuf, Runtime, setun::model::State) {
    let p = std::env::temp_dir().join(format!("setun-memops-{}", setun::control::id()));
    std::fs::create_dir(&p).unwrap();
    let mut r = Runtime::open(&p, false).unwrap();
    let s = r
        .start(
            "v2",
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
    (p, r, s)
}
fn command(r: &mut Runtime, s: &mut setun::model::State, v: Value) -> Value {
    r.mem_command(s, &setun::control::id(), v).unwrap()
}
#[test]
fn root_provider_projection_exposes_parked_questions_and_wait_reasons() {
    let (p, mut r, mut s) = fixture();
    let a = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"parked","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(
        &mut r,
        &mut s,
        json!({"op":"wait","task_id":a,"reason":"WAIT_REASON_SENTINEL"}),
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"ask","parent_id":null,"question":"QUESTION_SENTINEL"}),
    );
    s.config.limits.turns = 1;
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
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("WAIT_REASON_SENTINEL"));
    assert!(text.contains("QUESTION_SENTINEL"));
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn active_cursor_can_park_and_return_without_claiming_completion() {
    let (p, mut r, mut s) = fixture();
    let a = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"active wait","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(&mut r, &mut s, json!({"op":"push","task_id":a}));
    command(
        &mut r,
        &mut s,
        json!({"op":"wait","task_id":a,"reason":"needs user input"}),
    );
    assert!(s.memory.as_ref().unwrap().task.is_none());
    assert_eq!(s.frames.len(), 1);
    let v = command(
        &mut r,
        &mut s,
        json!({"op":"show","task_id":a,"cursor":null}),
    );
    assert_eq!(v["tasks"][0]["status"], "waiting");
    assert_eq!(v["tasks"][0]["result"], Value::Null);
    command(
        &mut r,
        &mut s,
        json!({"op":"resolve","task_id":a,"reason":"input arrived"}),
    );
    command(&mut r, &mut s, json!({"op":"next"}));
    assert_eq!(s.active, a);
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn reopening_prerequisite_makes_next_skip_dependent_and_wait_can_be_cancelled() {
    let (p, mut r, mut s) = fixture();
    let a = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"dependent first","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"prerequisite second","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(&mut r, &mut s, json!({"op":"push","task_id":b}));
    command(
        &mut r,
        &mut s,
        json!({"op":"pop","result":"initial done","evidence":[],"unresolved":[]}),
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"block","task_id":a,"dependencies":[b],"reason":"requires current completion"}),
    );
    command(&mut r, &mut s, json!({"op":"reopen","task_id":b}));
    command(&mut r, &mut s, json!({"op":"next"}));
    assert_eq!(s.active, b);
    command(
        &mut r,
        &mut s,
        json!({"op":"pop","result":"done again","evidence":[],"unresolved":[]}),
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"wait","task_id":a,"reason":"external"}),
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"drop","task_id":a,"reason":"cancel parked goal"}),
    );
    assert!(!s.memory.as_ref().unwrap().goals.contains(&a));
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn subtree_reparent_and_drop_preserve_ids_and_reopen_cancellation() {
    let (p, mut r, mut s) = fixture();
    let a = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"plan","children":["child"],"parent_id":null}),
    );
    let id = a["task_writes"][0]["id"].as_str().unwrap().to_owned();
    let child = a["task_writes"][1]["id"].as_str().unwrap().to_owned();
    let b = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"other","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(
        &mut r,
        &mut s,
        json!({"op":"reparent","task_id":id,"parent_id":b,"reason":"move entire plan"}),
    );
    assert!(
        !s.memory.as_ref().unwrap().goals.contains(&id),
        "moved plan is no longer a root goal"
    );
    let v = command(
        &mut r,
        &mut s,
        json!({"op":"show","task_id":child,"cursor":null}),
    );
    assert_eq!(v["tasks"][0]["parent_id"], id);
    assert!(
        r.mem_command(
            &mut s,
            "tree-cycle",
            json!({"op":"reparent","task_id":b,"parent_id":child,"reason":"cycle"})
        )
        .is_err()
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"drop","task_id":id,"reason":"cancel subtree"}),
    );
    let v = command(
        &mut r,
        &mut s,
        json!({"op":"show","task_id":child,"cursor":null}),
    );
    assert_eq!(v["tasks"][0]["status"], "dropped");
    command(&mut r, &mut s, json!({"op":"reopen","task_id":id}));
    command(&mut r, &mut s, json!({"op":"reopen","task_id":child}));
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn notes_and_plan_edits_are_durable_and_active_edits_rejected() {
    let (p, mut r, mut s) = fixture();
    let a = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"old","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(
        &mut r,
        &mut s,
        json!({"op":"note","task_id":a,"text":"finding","evidence":[]}),
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"update","task_id":a,"title":"new","reason":"changed plan"}),
    );
    let view = command(
        &mut r,
        &mut s,
        json!({"op":"show","task_id":a,"cursor":null}),
    );
    assert_eq!(view["tasks"][0]["title"], "new");
    command(&mut r, &mut s, json!({"op":"push","task_id":a}));
    assert!(
        r.mem_command(
            &mut s,
            "unsafe",
            json!({"op":"drop","task_id":a,"reason":"unsafe"})
        )
        .is_err()
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"pop","result":"done","evidence":[],"unresolved":[]}),
    );
    command(&mut r, &mut s, json!({"op":"reopen","task_id":a}));
    command(
        &mut r,
        &mut s,
        json!({"op":"drop","task_id":a,"reason":"superseded"}),
    );
    let view = command(
        &mut r,
        &mut s,
        json!({"op":"show","task_id":a,"cursor":null}),
    );
    assert_eq!(view["tasks"][0]["status"], "dropped");
    assert!(
        command(
            &mut r,
            &mut s,
            json!({"op":"recall","query":"finding","cursor":null})
        )
        .to_string()
        .contains("finding")
    );
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
#[test]
fn waiting_dependencies_and_questions_wake_without_completing_work() {
    let (p, mut r, mut s) = fixture();
    let a = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"blocked","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = command(
        &mut r,
        &mut s,
        json!({"op":"todo","title":"ready","children":[],"parent_id":null}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(
        &mut r,
        &mut s,
        json!({"op":"block","task_id":a,"dependencies":[b],"reason":"needs prerequisite"}),
    );
    let before = serde_json::to_value(&s).unwrap();
    assert!(
        r.mem_command(
            &mut s,
            "cycle",
            json!({"op":"block","task_id":b,"dependencies":[a],"reason":"cycle"})
        )
        .is_err()
    );
    assert_eq!(serde_json::to_value(&s).unwrap(), before);
    assert!(
        r.mem_command(
            &mut s,
            "missing",
            json!({"op":"block","task_id":a,"dependencies":["absent"],"reason":"missing"})
        )
        .is_err()
    );
    command(&mut r, &mut s, json!({"op":"next"}));
    assert_eq!(s.active, b);
    command(
        &mut r,
        &mut s,
        json!({"op":"pop","result":"prerequisite done","evidence":[],"unresolved":[]}),
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"wait","task_id":a,"reason":"external event"}),
    );
    assert!(
        r.mem_command(&mut s, "nothing", json!({"op":"next"}))
            .is_err()
    );
    command(
        &mut r,
        &mut s,
        json!({"op":"resolve","task_id":a,"reason":"event observed"}),
    );
    let q = command(
        &mut r,
        &mut s,
        json!({"op":"ask","parent_id":a,"question":"which target?"}),
    )["task_writes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    command(&mut r, &mut s, json!({"op":"push","task_id":a}));
    assert!(
        r.mem_command(
            &mut s,
            "premature",
            json!({"op":"pop","result":"not yet","evidence":[],"unresolved":[]})
        )
        .is_err()
    );
    assert!(
        r.mem_command(
            &mut s,
            "forged",
            json!({"op":"answer","task_id":q,"answer":"forged"})
        )
        .is_err()
    );
    r.mem_answer(&mut s, &q, "approved target").unwrap();
    command(
        &mut r,
        &mut s,
        json!({"op":"pop","result":"actual work remains separate","evidence":[],"unresolved":[]}),
    );
    drop(r);
    std::fs::remove_dir_all(p).unwrap();
}
