use serde_json::json;
use setun_guest::evaluate;

#[test]
fn nonfinite_outputs_roll_back_before_json_conversion() {
    for expression in ["0.0/0.0", "1.0/0.0", "-1.0/0.0"] {
        for script in [
            format!("state.n=2; {expression}"),
            format!("state.n=2; state.x={expression}; 42"),
            format!("state.n=2; #{{a: [#{{b: {expression}}}]}}"),
            format!("state.n=2; state.x=[#{{b: [{expression}]}}]; 42"),
            format!("state.n=2; state.x={expression}; state.x"),
        ] {
            let out = evaluate(&script, json!({"n":1}));
            assert_eq!(out["ok"], false, "{script}: {out}");
            assert_eq!(out["state"], json!({"n":1}), "{script}");
            assert!(
                out["error"].as_str().unwrap().contains("non-finite"),
                "{out}"
            );
        }
    }
}

#[test]
fn finite_floats_remain_valid_and_unsupported_types_fail() {
    let out = evaluate("state.x=[#{v: 1.25}]; -2.5", json!({"n":1}));
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["state"], json!({"n":1,"x":[{"v":1.25}]}));
    assert_eq!(out["result"], -2.5);
    for script in [
        "state.n=2; Fn(\"abc\")",
        "state.n=2; 0..3",
        "state.n=2; state.x=Fn(\"abc\"); 42",
    ] {
        let out = evaluate(script, json!({"n":1}));
        assert_eq!(out["ok"], false, "{out}");
        assert_eq!(out["state"], json!({"n":1}));
    }
}

#[test]
fn output_traversal_is_bounded_transactionally() {
    let initial = json!({"n":1,"wide": vec![vec![0; 32]; 300]});
    let out = evaluate("42", initial.clone());
    assert_eq!(out["ok"], false, "{out}");
    assert_eq!(out["state"], initial);
    assert!(
        out["error"].as_str().unwrap().contains("8192 nodes"),
        "{out}"
    );
    for script in [
        "state.n=2; let a=0; for i in 0..40 { a=[a]; } a",
        "state.n=2; let a=[]; for i in 0..300 { a.push([0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]); } a",
    ] {
        let out = evaluate(script, json!({"n":1}));
        assert_eq!(out["ok"], false, "{out}");
        assert_eq!(out["state"], json!({"n":1}));
    }
}
