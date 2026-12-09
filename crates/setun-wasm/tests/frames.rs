use setun_wasm::{Limits, Request, Runtime};
const COUNTER: &str = r#"(module (memory (export "memory") 1 2) (func (export "step") (param i32) (result i32) i32.const 0 i32.const 0 i32.load local.get 0 i32.add i32.store i32.const 0 i32.load))"#;
#[test]
fn executes_real_wat() {
    let rt = Runtime::new(Limits::default()).unwrap();
    let out = rt
        .execute(Request::new(COUNTER.as_bytes().to_vec(), 3))
        .unwrap();
    assert_eq!(out.result, 3);
    assert_eq!(&out.snapshot.memory()[..4], &3i32.to_le_bytes());
}
