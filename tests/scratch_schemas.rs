use setun::provider::schemas;
#[test]
fn scratch_tools_expose_only_claim_free_host_bounded_arguments() {
    let tools = schemas(false);
    for name in ["wasm_run", "wasm_list", "wasm_fork", "work_verify"] {
        assert!(
            tools.iter().any(|v| v["function"]["name"] == name),
            "missing {name}"
        );
    }
    let verify = tools
        .iter()
        .find(|v| v["function"]["name"] == "work_verify")
        .unwrap();
    let params = &verify["function"]["parameters"];
    assert_eq!(params["additionalProperties"], false);
    let fields = params["properties"].as_object().unwrap();
    assert_eq!(fields.len(), 2);
    assert!(fields.contains_key("execution_handle"));
    assert!(fields.contains_key("spec_id"));
    let run = tools
        .iter()
        .find(|v| v["function"]["name"] == "wasm_run")
        .unwrap();
    assert!(
        run["function"]["parameters"]["properties"]
            .get("lean_bin")
            .is_none()
    );
    assert!(
        run["function"]["parameters"]["properties"]
            .get("verify_spec")
            .is_some()
    );
}
