use serde_json::{Value, json};
fn request(op: Value) -> Value {
    json!({"mode":"mem","protocol_version":1,"project":"p","branch":"b","session":"s","command_id":"c","version":0,"cursor":null,"reserved_ids":["t1","t2","t3"],"tasks":[],"facts":[],"children":[],"catalog_complete":true,"next_cursor":null,"op":op})
}
#[test]
fn next_rejects_spoofed_fields_without_writes() {
    for field in ["task_id", "owner", "session", "forged"] {
        let mut op = json!({"op":"next"});
        op[field] = json!("spoofed");
        let mut q = request(op);
        q["reserved_ids"] = json!([]);
        q["tasks"] = plan();
        q["version"] = json!(1);
        let response = setun_guest::evaluate_mem(q);
        assert_eq!(response["ok"], false, "{field}: {response}");
        assert!(response.get("mem").is_none());
    }
}
#[test]
fn todo_writes_without_entering() {
    let v = setun_guest::evaluate_mem(request(
        json!({"op":"todo","title":"plan","children":["child"],"parent_id":null}),
    ));
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["mem"]["task_writes"].as_array().unwrap().len(), 2);
    assert!(v["mem"]["effect"].is_null());
    assert_eq!(v["mem"]["task_writes"][1]["parent_id"], "t1");
}

fn plan() -> Value {
    let q = request(json!({"op":"todo","title":"plan","children":["child"],"parent_id":null}));
    setun_guest::evaluate_mem(q)["mem"]["task_writes"].clone()
}
#[test]
fn next_enters_actual_parent_first() {
    let mut q = request(json!({"op":"next"}));
    q["version"] = json!(1);
    q["reserved_ids"] = json!([]);
    q["tasks"] = plan();
    let v = setun_guest::evaluate_mem(q);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["mem"]["effect"]["task_id"], "t1");
    assert_eq!(v["mem"]["effect"]["ancestry"], json!(["t1"]));
}

fn active() -> Value {
    let mut q = request(json!({"op":"next"}));
    q["version"] = json!(1);
    q["tasks"] = plan();
    q["reserved_ids"] = json!([]);
    setun_guest::evaluate_mem(q)["mem"]["task_writes"].clone()
}
#[test]
fn pop_returns_when_complete_children_summary() {
    let mut q = request(json!({"op":"pop","result":"done","evidence":[],"unresolved":[]}));
    q["version"] = json!(2);
    q["cursor"] = json!("t1");
    q["reserved_ids"] = json!([]);
    q["tasks"] = active();
    q["children"] =
        json!([{"parent_id":"t1","version":2,"total":0,"open":0,"active":0,"complete":true}]);
    let v = setun_guest::evaluate_mem(q);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["mem"]["effect"]["kind"], "return");
    assert_eq!(v["mem"]["task_writes"][0]["status"], "done");
}

#[test]
fn finding_and_recall() {
    let mut q = request(json!({"op":"think","text":"Port issue","evidence":["exec:1"]}));
    q["version"] = json!(2);
    q["cursor"] = json!("t1");
    q["reserved_ids"] = json!([]);
    q["tasks"] = active();
    q["reserved_ids"] = json!(["f1"]);
    let v = setun_guest::evaluate_mem(q);
    assert_eq!(v["ok"], true, "{v}");
    let mut q = request(json!({"op":"recall","query":"PORT","cursor":null}));
    q["version"] = json!(3);
    q["facts"] = v["mem"]["fact_writes"].clone();
    q["reserved_ids"] = json!([]);
    let v = setun_guest::evaluate_mem(q);
    assert_eq!(v["mem"]["facts"][0]["text"], "Port issue");
}

#[test]
fn malformed_versions_and_ids_rejected() {
    for (key, val) in [
        ("protocol_version", json!(2)),
        ("session", json!("bad id")),
        ("version", json!(u64::MAX)),
    ] {
        let mut q = request(json!({"op":"show","task_id":null,"cursor":null}));
        q[key] = val;
        assert_eq!(setun_guest::evaluate_mem(q)["ok"], false, "{key}");
    }
}
#[test]
fn contradictory_child_summary_rejected() {
    let mut q = request(json!({"op":"pop","result":"done","evidence":[],"unresolved":[]}));
    q["version"] = json!(2);
    q["cursor"] = json!("t1");
    let mut tasks = active().as_array().unwrap().clone();
    tasks.push(plan()[1].clone());
    q["tasks"] = json!(tasks);
    q["children"] =
        json!([{"parent_id":"t1","version":2,"total":0,"open":0,"active":0,"complete":true}]);
    assert_eq!(setun_guest::evaluate_mem(q)["ok"], false);
}

#[test]
fn reopen_creates_new_episode() {
    let mut t = plan()[0].clone();
    t["status"] = json!("done");
    t["result"] = json!("old");
    let mut q = request(json!({"op":"reopen","task_id":"t1"}));
    q["reserved_ids"] = json!([]);
    q["tasks"] = json!([t]);
    q["version"] = json!(2);
    let v = setun_guest::evaluate_mem(q);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["mem"]["task_writes"][0]["episode"], 1);
    assert!(v["mem"]["effect"].is_null());
}

#[test]
fn pop_requires_actual_owned_ancestry() {
    let mut t = active()[0].clone();
    t["parent_id"] = json!("missing");
    let mut q = request(json!({"op":"pop","result":"done","evidence":[],"unresolved":[]}));
    q["version"] = json!(2);
    q["reserved_ids"] = json!([]);
    q["cursor"] = json!("t1");
    q["tasks"] = json!([t]);
    q["children"] =
        json!([{"parent_id":"t1","version":2,"total":0,"open":0,"active":0,"complete":true}]);
    assert_eq!(setun_guest::evaluate_mem(q)["ok"], false);
}

#[test]
fn rejected_mutations_have_no_write_set() {
    for case in 0..8 {
        let mut q = request(json!({"op":"pop","result":"done","evidence":[],"unresolved":[]}));
        q["version"] = json!(2);
        q["cursor"] = json!("t1");
        q["reserved_ids"] = json!([]);
        q["tasks"] = active();
        q["children"] =
            json!([{"parent_id":"t1","version":2,"total":0,"open":0,"active":0,"complete":true}]);
        match case {
            0 => q["session"] = json!("other"),
            1 => q["children"][0]["complete"] = json!(false),
            2 => q["children"][0]["version"] = json!(1),
            3 => {
                q["children"][0]["total"] = json!(1);
                q["children"][0]["open"] = json!(1);
            }
            4 => q["op"]["result"] = json!(""),
            5 => q["op"]["result"] = json!("x".repeat(16385)),
            6 => q["op"]["enter"] = json!("t1"),
            _ => q["tasks"][0]["revision"] = json!(3),
        }
        let before = q.clone();
        let v = setun_guest::evaluate_mem(q.clone());
        assert_eq!(v["ok"], false, "case {case}: {v}");
        assert!(v.get("mem").is_none());
        assert_eq!(q, before);
    }
}

#[test]
fn malformed_fact_reference_rejected() {
    let mut q = request(json!({"op":"show","task_id":null,"cursor":null}));
    q["facts"] = json!([{"id":"f","task_id":"bad id","text":"x","evidence":[],"revision":0,"session":"s","kind":"fact"}]);
    assert_eq!(setun_guest::evaluate_mem(q)["ok"], false);
}
