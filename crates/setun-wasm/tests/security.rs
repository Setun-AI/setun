use setun_wasm::{Limits, Request, Runtime};
#[test]
fn ancillary_raw_api_enforces_module_cap_before_compilation() {
    let runtime = Runtime::new(Limits::default()).unwrap();
    let error = runtime
        .execute(Request::new(vec![0; 8 * 1024 * 1024 + 1], 0))
        .unwrap_err();
    assert!(
        error.to_string().contains("module too large"),
        "raw module size cap was not enforced before compilation"
    );
}
