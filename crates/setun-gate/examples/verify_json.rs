//! Diagnostic typed-claim verifier, not a VM provenance oracle.
//! Production must construct claims from immutable host-owned VM artifacts.
use std::io::{self, Read};
fn main() {
    let mut input = String::new();
    io::stdin().take(16385).read_to_string(&mut input).unwrap();
    if input.len() > 16384 {
        eprintln!("claim too large");
        std::process::exit(2);
    }
    let claim: setun_gate::WorkClaim = match serde_json::from_str(&input) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    };
    match setun_gate::verify_work(&claim) {
        Ok(receipt) => println!(
            "{}",
            serde_json::to_string_pretty(&receipt.to_json()).unwrap()
        ),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}
