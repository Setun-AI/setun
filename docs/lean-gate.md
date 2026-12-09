# Lean concrete work verification

## Using the crate

`crates/setun-gate` is a standalone crate with its own workspace.

```rust
use setun_gate::{WorkClaim, verify_work};
let claim = WorkClaim {
    schema: "setun.work.v1".into(), spec: "sum_list.v1".into(),
    module_hash, input_hash, prestate_hash, output_hash, poststate_hash,
    values: vec![1, 2, 3], result: 6,
};
let receipt = verify_work(&claim)?;
assert!(receipt.matches(&claim));
let audit_json = receipt.to_json();
```

The host must extract `values` from the actual VM prestate and `result` from actual guest output, and compute the five hashes from those exact immutable execution snapshots. Values or output that a model merely alleges are not VM verification. A model-facing tool should take an execution/artifact ID and supported spec ID, then let the trusted host construct this claim. The library cannot authenticate an untrusted host's assertions. This crate's diagnostic JSON example accepts claims, not execution artifacts; it is not an execution-provenance oracle.

`schema` and `spec` must match the strings above. Every digest must be exactly 64 lowercase hexadecimal characters (SHA-256). Lists have at most 128 values, each at most 1,000,000; result is at most 128,000,000. Negative numbers, extra JSON fields including proof source, unsupported work and malformed claims fail closed. Before source rendering the typed bounds plus compile-time template-size assertion bound generated source below 8192 bytes. Host/tool JSON parsers must separately bound incoming request bytes before serde allocation; example uses 16 KiB.

For portable trusted startup configuration:

```rust
let verifier = setun_gate::WorkVerifier::new(trusted_checker_path, trusted_expected_sha256)?;
let receipt = verifier.verify_work(&claim)?;
```

This configuration is not serde-deserializable and must never come from model/tool arguments. Supported checker version is Lean 4.34.1. The convenience function uses the binary named by `SETUN_LEAN_BIN`, or else `~/.elan/toolchains/leanprover--lean4---v4.34.1/bin/lean`, not the elan shim. A configured verifier pins the administrator-provided binary digest on construction and every verification. Protect the checker, its entire installation/import tree, and ancestors from adversarial replacement; checking a binary digest before/after is not protection against a malicious same-UID filesystem administrator swapping executable/library contents during execution.

## What the kernel proves

`lean/SumList.lean.in` is the only source template. It generates a named, closed theorem that the concrete `List Nat` left fold with addition starting at zero equals the actual reported natural-number result, conjoined with the exact canonical claim SHA-256 digest. Only bounded decimal integers and validated/generated hex are substituted. No arbitrary proof text, imports, executable source, `sorry`, `admit`, added axioms, `native_decide`, plugins, or executable user proof input is accepted.

The proof is `by decide`, checked by the real Lean kernel. `-t0` rechecks imported modules. Acceptance requires successful exit, empty stderr, and exactly the axiom audit `\u0027verifiedWork\u0027 does not depend on any axioms`. An exit-zero command alone is not a proof. A false result produces a genuine Lean theorem-checking error and is rejected. Receipt records the complete claim, canonical serialized claim hash, generated proof-source hash, template hash, actual checker binary hash, actual `--version` output and empty axiom set.

`VerifiedWork` has private fields and no Deserialize implementation. JSON audit output is not a verification capability and cannot be read back as a valid receipt. The receipt can check binding to an exact claim with `matches`. Persisted receipts must be reverified from the immutable artifact before any subsequent trusted action; this crate supplies no bearer-token authorization protocol.

## Resources and isolation

Each checker invocation has a cleared environment, private temporary working directory, null stdin, one Lean worker, 1024 MiB Lean memory limit, 2,000,000 allocation-budget setting (`-T`, not heartbeats), 10-second CPU limit, 15-second wall timeout with kill/reap, and 64 KiB per stdout/stderr file through RLIMIT_FSIZE. Proof elaboration also has a fixed heartbeat/recursion bound. In-process proof calls serialize to avoid multiplying memory consumption; a multi-process server must impose its own process/concurrency limits. Timeout, missing executable, nonzero status, warning/stderr, unexpected audit output or changed checker hash fails closed. A 256 MiB limit is too small for trust-zero checking of Init.

No model-controlled path or destination is exposed. Source/output files are created inside a freshly allocated private tempfile directory, not a caller-selected path. This is process isolation/resource limiting, not a hostile-code sandbox; only the trusted template is executed.

## Scope and authorization

This proves a concrete I/O arithmetic property. It does **not** prove Wasm semantics, source/module equivalence, general program correctness, independent execution provenance, or arbitrary agent correctness. The five execution hashes bind the certificate to host-supplied execution evidence; they do not assert that the module semantically implements addition for all inputs.

Verification is distinct from authorization. There is no ledger/write/apply API in this crate. A host CLI that requires the gate must disable shell/direct-file-write bypasses and gate its actual VM-state commit path; this library cannot constrain arbitrary OS writes. The host must perform authorization, artifact integrity validation, stale-prestate CAS, replay policy, file/process locking, safe path resolution and atomic durable commit while holding its own trusted commit boundary. None of these are supplied by this crate.

## Running the tests

```
cargo test --manifest-path crates/setun-gate/Cargo.toml
cargo clippy --manifest-path crates/setun-gate/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path crates/setun-gate/Cargo.toml --example verify_json < claim.json
```

The tests cover wrong output, all receipt fields, unknown proof input, unavailable checker, digest mismatch, concurrency, boundary values, wall timeout and bounded output.
