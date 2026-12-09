use serde_json::{Value, json};
use setun_guest::evaluate;
#[test]
fn nested_state_is_rejected_transactionally() {
    let mut state = Value::Null;
    for _ in 0..40 {
        state = json!([state]);
    }
    let r = evaluate("42", state.clone());
    assert_eq!(r["ok"], false);
    assert_eq!(r["state"], state);
}
#[test]
fn stdout_overflow_rolls_back() {
    let r = evaluate(
        &format!(
            "state.n = 2; let s = \"{}\"; for n in 0..100 {{ print(s); }}",
            "x".repeat(1000)
        ),
        json!({"n":1}),
    );
    assert_eq!(r["ok"], false);
    assert_eq!(r["state"], json!({"n":1}));
}
#[test]
fn loops_maps_forks_and_rollback() {
    let initial = json!({"n":2});
    let a = evaluate(
        "state.values=[]; for n in 0..6 { if n%2==0 {state.values.push(n*n);} } state.values",
        initial.clone(),
    );
    assert_eq!(a["result"], json!([0, 4, 16]));
    for (code, n) in [
        ("state.n += 10; state.n", 12),
        ("state.n += 100; state.n", 102),
    ] {
        assert_eq!(evaluate(code, initial.clone())["state"]["n"], n);
    }
    for code in [
        "state.n=999; throw \"no\";",
        "state.n=999; loop {}",
        "state.n=999; 1/0",
        "state.n=999; eval(\"42\")",
        "state.n=999; timestamp()",
    ] {
        let r = evaluate(code, initial.clone());
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(r["state"], initial);
    }
}
#[test]
fn data_limits() {
    for code in [
        "state.x = \"x\"; for n in 0..17 { state.x += state.x; }",
        "state.a=[]; for n in 0..4097 {state.a.push(n);}",
        "fn f(){f()} f()",
    ] {
        assert_eq!(evaluate(code, json!({}))["ok"], false);
    }
}
