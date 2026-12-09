//! Canonical executor-owned receipts. This module does not execute or verify programs.
use crate::store::hash;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub const MAX_CODE: usize = 256 * 1024;
pub const MAX_STATE: usize = 512 * 1024;
pub const MAX_INPUT: usize = 1024 * 1024;
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
pub fn checked_input(code: &str, state: &Value) -> Result<Value> {
    ensure!(code.len() <= MAX_CODE, "code exceeds 256 KiB");
    ensure!(state.is_object(), "machine state must be a map");
    ensure!(
        serde_json::to_vec(state)?.len() <= MAX_STATE,
        "machine state exceeds 512 KiB"
    );
    let input = json!({"script":code,"state":state});
    ensure!(
        serde_json::to_vec(&input)?.len() <= MAX_INPUT,
        "guest input exceeds 1 MiB"
    );
    Ok(input)
}
pub fn checked_output(output: &Value) -> Result<()> {
    ensure!(
        serde_json::to_vec(output)?.len() <= MAX_OUTPUT,
        "guest output exceeds 4 MiB"
    );
    ensure!(
        output["ok"] == true,
        "guest rejected execution: {}",
        output["error"].as_str().unwrap_or("unknown guest error")
    );
    ensure!(output["state"].is_object(), "guest poststate must be a map");
    ensure!(
        serde_json::to_vec(&output["state"])?.len() <= MAX_STATE,
        "guest poststate exceeds 512 KiB; refusing to brick persistent machine"
    );
    ensure!(
        output.get("result").is_some() && output["stdout"].is_string(),
        "invalid guest output payload"
    );
    Ok(())
}
/// A bounded view; full actual payloads remain only in the immutable receipt.
pub fn model_preview(receipt: &Value, handle: &str) -> Result<Value> {
    let output = &receipt["output"];
    let result_truncated = serde_json::to_vec(&output["result"])?.len() > 16384;
    let stdout = output["stdout"].as_str().context("missing stdout")?;
    let mut end = stdout.len().min(16384);
    while !stdout.is_char_boundary(end) {
        end -= 1;
    }
    Ok(
        json!({"execution_handle":handle,"result":if result_truncated {Value::Null}else{output["result"].clone()},"result_truncated":result_truncated,"stdout":&stdout[..end],"stdout_truncated":end<stdout.len(),"poststate_hash":receipt["poststate_hash"],"verified":false}),
    )
}
pub fn payload_hash(payload: &Value) -> Result<String> {
    Ok(hash(&serde_json::to_vec(payload)?))
}
pub fn make_receipt(
    session: &str,
    frame: &str,
    name: &str,
    module_hash: &str,
    input: &Value,
    output: &Value,
) -> Result<Value> {
    let source = input["script"]
        .as_str()
        .context("guest input missing script")?;
    ensure!(
        input["state"].is_object() && output["state"].is_object(),
        "machine state must be a map"
    );
    ensure!(output["ok"] == true, "unsuccessful guest execution");
    Ok(
        json!({"kind":"setun.execution.v1","execution_id":crate::control::id(),"session":session,"frame":frame,"name":name,
        "module_hash":module_hash,"source":source,"source_hash":hash(source.as_bytes()),
        "prestate":input["state"],"prestate_hash":payload_hash(&input["state"] )?,
        "input":input,"input_hash":payload_hash(input)?,
        "output":output,"output_hash":payload_hash(output)?,
        "poststate":output["state"],"poststate_hash":payload_hash(&output["state"])?}),
    )
}
/// Extract only concrete I/O; no expected result is computed or accepted here.
pub fn sum_io(receipt: &Value) -> Result<(Vec<u64>, u64)> {
    validate_receipt(receipt)?;
    let raw = receipt["prestate"]["values"]
        .as_array()
        .context("sum_list.v1 requires pre-execution state.values array")?;
    ensure!(raw.len() <= 4096, "sum input too large");
    let values = raw
        .iter()
        .map(|v| {
            v.as_u64()
                .context("sum_list.v1 requires natural-number values")
        })
        .collect::<Result<Vec<_>>>()?;
    let result = receipt["output"]["result"]
        .as_u64()
        .context("sum_list.v1 requires a natural-number guest result")?;
    Ok((values, result))
}
pub fn validate_receipt(receipt: &Value) -> Result<()> {
    ensure!(
        receipt["kind"] == "setun.execution.v1",
        "unsupported execution receipt"
    );
    ensure!(
        receipt["module_hash"]
            .as_str()
            .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid module hash"
    );
    let source = receipt["source"]
        .as_str()
        .context("receipt missing source")?;
    ensure!(
        receipt["input"]["script"] == source && receipt["source_hash"] == hash(source.as_bytes()),
        "source hash mismatch"
    );
    ensure!(
        receipt["input"]["state"] == receipt["prestate"]
            && receipt["output"]["state"] == receipt["poststate"],
        "state payload mismatch"
    );
    ensure!(
        receipt["prestate"].is_object()
            && receipt["poststate"].is_object()
            && receipt["output"]["ok"] == true,
        "invalid accepted execution"
    );
    for (payload, digest) in [
        ("prestate", "prestate_hash"),
        ("input", "input_hash"),
        ("output", "output_hash"),
        ("poststate", "poststate_hash"),
    ] {
        ensure!(
            receipt[digest] == payload_hash(&receipt[payload])?,
            "{payload} hash mismatch"
        );
    }
    Ok(())
}
