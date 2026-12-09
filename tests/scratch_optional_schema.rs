use serde_json::{Value, json};
#[test]
fn optional_scratch_arguments_support_strict_responses_nulls() {
    let tools = setun::provider::schemas(false);
    let run = tools
        .iter()
        .find(|t| t["function"]["name"] == "wasm_run")
        .unwrap();
    let properties = &run["function"]["parameters"]["properties"];
    for key in ["name", "fuel", "verify_spec"] {
        assert!(
            properties[key]["type"]
                .as_array()
                .is_some_and(|types| types.contains(&json!("null"))),
            "optional {key} cannot be omitted under strict Responses normalization; needs null"
        );
    }
    assert!(
        properties["verify_spec"]["enum"]
            .as_array()
            .unwrap()
            .contains(&Value::Null)
    );
    let args:setun::scratch::RunArgs=serde_json::from_value(json!({"code":"state.values=[17,23,41];0","name":"numbers","fuel":null,"reset":false,"verify_spec":null})).unwrap();
    assert!(args.verify_spec.is_none());
    assert!(args.fuel.is_none());
    let defaults: setun::scratch::RunArgs = serde_json::from_value(
        json!({"code":"0","name":null,"fuel":null,"reset":false,"verify_spec":null}),
    )
    .unwrap();
    assert!(defaults.name.is_none());
    assert!(defaults.fuel.is_none());
    assert!(defaults.verify_spec.is_none());
}
