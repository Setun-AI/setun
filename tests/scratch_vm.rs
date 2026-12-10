use serde_json::json;
#[test]
fn rust_host_executes_actual_guest_abi_and_enforces_fuel() {
    let vm = setun::scratch_vm::ScratchVm::new().unwrap();
    let input =
        serde_json::to_vec(&json!({"script":"state.n += 1; state.n","state":{"n":41}})).unwrap();
    let output = vm.eval(&input, setun::scratch_vm::DEFAULT_FUEL).unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(parsed["result"], 42);
    assert_eq!(parsed["state"]["n"], 42);
    assert!(vm.eval(&input, 1).is_err());
    assert!(vm.eval(&input, setun::scratch_vm::MAX_FUEL + 1).is_err());
    assert_eq!(
        vm.module_hash(),
        setun::store::hash(include_bytes!(
            "../crates/setun-guest/artifacts/setun_guest.wasm"
        ))
    );
}
