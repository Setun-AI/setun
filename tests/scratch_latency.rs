//! Timing diagnostic, not a model or Gnosh comparison. Excludes SQLite and Lean.
use serde_json::json;
use setun::scratch_vm::{DEFAULT_FUEL, ScratchVm};
use std::{collections::BTreeSet, time::Instant};
#[test]
#[ignore = "explicit repeatable cold/warm timing diagnostic"]
fn cold_and_warm_actual_guest_evaluation_latency() {
    let input =
        serde_json::to_vec(&json!({"script":"state.n += 1; state.n","state":{"n":41}})).unwrap();
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    let mut hashes = BTreeSet::new();
    let mut last = None;
    for _ in 0..3 {
        let start = Instant::now();
        let vm = ScratchVm::new().unwrap();
        let compiled = start.elapsed();
        let before = Instant::now();
        let response = vm.eval_response(&input, DEFAULT_FUEL).unwrap();
        let eval = before.elapsed();
        assert_eq!(response.output["result"], 42);
        hashes.insert(setun::store::hash(&response.output_bytes));
        cold.push(json!({"compile_ms":compiled.as_secs_f64()*1000.0,"eval_ms":eval.as_secs_f64()*1000.0,"total_ms":start.elapsed().as_secs_f64()*1000.0,"fuel_consumed":response.receipt.fuel_consumed}));
        last = Some(vm);
    }
    let vm = last.unwrap();
    for _ in 0..20 {
        let start = Instant::now();
        let response = vm.eval_response(&input, DEFAULT_FUEL).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(response.output["result"], 42);
        hashes.insert(setun::store::hash(&response.output_bytes));
        warm.push(json!({"eval_ms":elapsed.as_secs_f64()*1000.0,"fuel_consumed":response.receipt.fuel_consumed}));
    }
    assert_eq!(
        hashes.len(),
        1,
        "actual output bytes changed across repeats"
    );
    let report = json!({"scope":"Rust host+actual WASM guest only; no persistence, Lean or model","script":"state.n += 1; state.n","state":{"n":41},"module_hash":vm.module_hash(),"input_hash":setun::store::hash(&input),"output_hashes":hashes,"cold":cold,"warm":warm});
    let path = std::env::var("SETUN_LATENCY_OUTPUT")
        .unwrap_or_else(|_| "docs/scratch-latency.json".into());
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!("{}", report);
}
