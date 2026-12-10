use serde_json::json;
#[test]
fn private_lease_release_and_reclaim_validate_entire_ancestry_without_model_aliases() {
    let task = json!({"id":"task","parent_id":null,"title":"task","status":"active","owner":"session","revision":1,"ordinal":64,"episode":0,"result":null,"evidence":[],"unresolved":[]});
    let q = json!({"mode":"mem_lease","protocol_version":1,"project":"project","branch":"main","session":"session","command_id":"release","version":1,"cursor":"task","tasks":[task],"release":true});
    let r = setun_guest::evaluate_mem(q.clone());
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["tasks"][0]["status"], "open");
    assert_eq!(r["tasks"][0]["owner"], serde_json::Value::Null);
    let mut reclaim = q.clone();
    reclaim["release"] = json!(false);
    reclaim["version"] = json!(2);
    reclaim["tasks"] = r["tasks"].clone();
    let r = setun_guest::evaluate_mem(reclaim.clone());
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["tasks"][0]["owner"], "session");
    let mut forged = reclaim;
    forged["tasks"][0]["owner"] = json!("foreign");
    forged["tasks"][0]["status"] = json!("active");
    assert_eq!(setun_guest::evaluate_mem(forged)["ok"], false);
    let mut alias = q;
    alias["allowed_owner"] = json!("foreign");
    assert_eq!(setun_guest::evaluate_mem(alias)["ok"], false);
    for wire in [
        json!({"op":"lease","release":true}),
        json!({"op":"next","release":true}),
        json!({"op":"next","admin":{"owner":"session"}}),
    ] {
        assert!(serde_json::from_value::<setun_mem_protocol::MemOp>(wire).is_err());
    }
}
