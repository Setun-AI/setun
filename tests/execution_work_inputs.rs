use serde_json::json;
#[test]
fn work_inputs_come_from_prestate_and_actual_guest_output() {
    let receipt = setun::execution::make_receipt(
        "s",
        "f",
        "m",
        &"a".repeat(64),
        &json!({"script":"state.values=[100];6", "state":{"values":[1,2,3]}}),
        &json!({"ok":true,"state":{"values":[100]},"result":6,"stdout":""}),
    )
    .unwrap();
    let (values, result) = setun::execution::sum_io(&receipt).unwrap();
    assert_eq!(values, vec![1, 2, 3]);
    assert_eq!(result, 6);
    let negative = setun::execution::make_receipt(
        "s",
        "f",
        "m",
        &"a".repeat(64),
        &json!({"script":"-1", "state":{"values":[-1]}}),
        &json!({"ok":true,"state":{"values":[-1]},"result":-1,"stdout":""}),
    )
    .unwrap();
    assert!(setun::execution::sum_io(&negative).is_err());
}
