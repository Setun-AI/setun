//! Streamable-HTTP MCP endpoint (JSON responses only) exposing Setun's tools to Codex.
use super::Options;
use super::gateway::Handle;
use serde_json::{Value, json};

const PROTOCOL: &str = "2025-03-26";

pub fn tools(options: &Options) -> Vec<Value> {
    let mut tools = Vec::new();
    if options.projection {
        tools.push(json!({
            "name":"inspect_evidence",
            "description":"Read archived text by SHA-256 handle: the hidden part of a previewed tool output (source.handle), a round listed under context_slid, or a returned frame's transcript. offset is a byte offset (default 0). Pages are at most 6000 bytes; follow next_offset (null at the end).",
            "inputSchema":{"type":"object","properties":{"handle":{"type":"string"},"offset":{"type":["integer","null"],"minimum":0},"limit":{"type":["integer","null"],"minimum":1,"maximum":65536}},"required":["handle"],"additionalProperties":false}
        }));
    }
    if options.projection && options.frames {
        tools.push(json!({
            "name":"push_frame",
            "description":"Enter a child task with an isolated context. Call alone. The parent conversation is hidden until the frame returns; the child returns compact evidence to the parent.",
            "inputSchema":{"type":"object","properties":{"task":{"type":"string"}},"required":["task"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"return_frame",
            "description":"Return a compact result and unresolved questions from the current frame to its parent. Call alone. The frame's working rounds leave the context and stay readable through inspect_evidence.",
            "inputSchema":{"type":"object","properties":{"summary":{"type":"string"},"evidence":{"type":"array","items":{"type":"string"}},"unresolved":{"type":"array","items":{"type":"string"}}},"required":["summary","evidence","unresolved"],"additionalProperties":false}
        }));
    }
    if options.mem {
        let schema = crate::provider::mem_schema();
        tools.push(json!({
            "name":"mem",
            "description":schema["function"]["description"],
            "inputSchema":schema["function"]["parameters"]
        }));
    }
    tools
}

fn text_result(value: &Value, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":value.to_string()}],"isError":is_error})
}

fn call(handle: &Handle, name: &str, arguments: Value) -> Value {
    let result = match name {
        "inspect_evidence" => handle.call(move |core| {
            core.inspect(
                arguments["handle"].as_str().unwrap_or(""),
                arguments["offset"].as_u64().unwrap_or(0) as usize,
                arguments["limit"].as_u64().unwrap_or(8192) as usize,
            )
        }),
        // Frame transitions are derived by the gateway from the conversation itself
        // (and the model never sees this text: the projection replaces it).
        "push_frame" | "return_frame" => {
            let op = name.to_string();
            handle.call(move |core| {
                core.frame_call(&op, &arguments);
                let state = if op == "push_frame" { "opened" } else { "returned" };
                Ok(json!({"frame":state,"note":"The Setun gateway applies this transition to the next model request."}))
            })
        }
        "mem" => handle.call(move |core| core.mem(&arguments)),
        _ => Ok(Err(anyhow::anyhow!("unknown tool"))),
    };
    match result {
        Ok(Ok(value)) => text_result(&value, false),
        Ok(Err(error)) => text_result(&json!({"error":format!("{error:#}")}), true),
        Err(error) => text_result(&json!({"error":format!("{error:#}")}), true),
    }
}

/// Handle one JSON-RPC message. `None` means a notification (reply 202, no body).
pub fn handle(handle: &Handle, options: &Options, message: &Value) -> Option<Value> {
    if let Some(batch) = message.as_array() {
        let replies: Vec<Value> = batch
            .iter()
            .filter_map(|m| self::handle(handle, options, m))
            .collect();
        return if replies.is_empty() {
            None
        } else {
            Some(json!(replies))
        };
    }
    let id = message.get("id").filter(|id| !id.is_null())?.clone();
    let method = message["method"].as_str().unwrap_or("");
    let ok = |result: Value| Some(json!({"jsonrpc":"2.0","id":id,"result":result}));
    match method {
        "initialize" => ok(json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
            "capabilities": {"tools":{"listChanged":false}},
            "serverInfo": {"name":"setun","version":env!("CARGO_PKG_VERSION")},
            "instructions": "Setun context tools for this workspace."
        })),
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools":tools(options)})),
        "resources/list" => ok(json!({"resources":[]})),
        "resources/templates/list" => ok(json!({"resourceTemplates":[]})),
        "prompts/list" => ok(json!({"prompts":[]})),
        "tools/call" => {
            let name = message["params"]["name"].as_str().unwrap_or("").to_string();
            let arguments = message["params"]["arguments"].clone();
            ok(call(handle, &name, arguments))
        }
        _ => Some(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"method not found"}}),
        ),
    }
}
