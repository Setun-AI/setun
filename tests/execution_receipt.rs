use serde_json::json;
#[test]
fn execution_receipt_binds_actual_canonical_payloads() {
    let input = json!({"script":"6", "state":{"values":[1,2,3]}});
    let output = json!({"ok":true,"state":{"values":[1,2,3]},"result":6,"stdout":""});
    let mut receipt =
        setun::execution::make_receipt("s", "f", "m", &"a".repeat(64), &input, &output).unwrap();
    setun::execution::validate_receipt(&receipt).unwrap();
    assert_eq!(
        receipt["input_hash"],
        setun::store::hash(&serde_json::to_vec(&input).unwrap())
    );
    assert_eq!(
        receipt["output_hash"],
        setun::store::hash(&serde_json::to_vec(&output).unwrap())
    );
    assert_eq!(receipt["source_hash"], setun::store::hash(b"6"));
    receipt["output"]["result"] = json!(999);
    assert!(setun::execution::validate_receipt(&receipt).is_err());
}
