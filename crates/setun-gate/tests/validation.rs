use setun_gate::{verify_work, WorkClaim};
fn claim() -> WorkClaim {
    WorkClaim {
        schema: "setun.work.v1".into(),
        spec: "sum_list.v1".into(),
        module_hash: "a".repeat(64),
        input_hash: "b".repeat(64),
        prestate_hash: "c".repeat(64),
        output_hash: "d".repeat(64),
        poststate_hash: "e".repeat(64),
        values: vec![1, 2, 3],
        result: 6,
    }
}
#[test]
fn schema_is_validated() {
    let mut c = claim();
    c.schema = "x".into();
    assert!(verify_work(&c).is_err());
}
#[test]
fn hashes_are_validated() {
    let mut c = claim();
    c.module_hash = "../../x".into();
    assert!(verify_work(&c).is_err());
}
#[test]
fn list_length_is_bounded() {
    let mut c = claim();
    c.values = vec![0; 129];
    c.result = 0;
    assert!(verify_work(&c).is_err());
}
#[test]
fn values_are_bounded() {
    let mut c = claim();
    c.values = vec![1_000_001];
    c.result = 1_000_001;
    assert!(verify_work(&c).is_err());
}
#[test]
fn result_is_bounded() {
    let mut c = claim();
    c.values = vec![1_000_000; 129];
    c.result = 129_000_000;
    assert!(verify_work(&c).is_err());
}
#[test]
fn unsupported_spec_is_not_verified() {
    let mut c = claim();
    c.spec = "arbitrary_work".into();
    assert!(verify_work(&c).is_err());
}
