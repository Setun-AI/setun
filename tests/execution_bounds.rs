use serde_json::json;
#[test]
fn persisted_state_always_fits_a_subsequent_guest_request() {
    assert!(setun::execution::checked_input("0", &json!({"n":1})).is_ok());
    let oversized = json!({"big":"x".repeat(512*1024)});
    assert!(setun::execution::checked_input("0", &oversized).is_err());
    assert!(setun::execution::checked_input(&"x".repeat(256 * 1024 + 1), &json!({})).is_err());
    let escaped = "\"".repeat(256 * 1024);
    let state = json!({"big":"x".repeat(512*1024-20)});
    assert!(
        setun::execution::checked_input(&escaped, &state).is_err(),
        "JSON escaping must count toward ABI input cap"
    );
    assert!(
        setun::execution::checked_output(
            &json!({"ok":true,"state":oversized,"result":0,"stdout":""})
        )
        .is_err()
    );
}
