use serde_json::json;
#[test]
fn model_preview_is_bounded_without_altering_receipt_payloads() {
    let result = "λ".repeat(20000);
    let stdout = "λ".repeat(20000);
    let receipt =
        json!({"output":{"result":result,"stdout":stdout},"poststate_hash":"a".repeat(64)});
    let preview = setun::execution::model_preview(&receipt, &"b".repeat(64)).unwrap();
    assert!(serde_json::to_vec(&preview).unwrap().len() < 40000);
    assert_eq!(preview["result_truncated"], true);
    assert_eq!(preview["stdout_truncated"], true);
    assert_eq!(preview["verified"], false);
    assert_eq!(receipt["output"]["result"].as_str().unwrap().len(), 40000);
    assert_eq!(preview["execution_handle"], "b".repeat(64));
}
