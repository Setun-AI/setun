//! Anthropic's Messages API, in both directions.
//!
//! Inbound: a Messages client (Claude Code) is served by turning its request
//! into a chat-completions request, which then takes the same path as every
//! other harness, and turning the answer back into Messages shape.
//!
//! Outbound: with `--upstream anthropic` the projected chat request is sent to
//! Anthropic as a Messages request. A Messages client's own credentials are
//! forwarded for that call, so Claude Code keeps using its login; they are
//! never logged or stored. Everything here except [`collect`] is pure.
use serde_json::{Value, json};
use std::io::BufRead;

pub const API: &str = "https://api.anthropic.com/v1/messages";
const VERSION: &str = "2023-06-01";
/// In place of a key variable's name: the daemon has no key, and a Messages
/// client's own credentials are sent upstream.
pub const LOGIN: &str = "CLIENT_LOGIN";

/// The Messages URL of an Anthropic upstream, if `upstream` names one.
pub fn native(upstream: &str) -> Option<String> {
    if upstream == "anthropic" {
        return Some(API.to_string());
    }
    upstream.trim_end_matches('/').ends_with("/v1/messages").then(|| upstream.trim_end_matches('/').to_string())
}

/// What a Messages client sent, kept for an Anthropic upstream: its headers
/// (credentials among them) and its request, whose system prompt and tool
/// definitions go upstream as they came.
pub struct Client {
    pub headers: Vec<(String, String)>,
    pub request: Value,
}

fn blocks_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str().map(str::to_owned),
                Some("image" | "document") => Some("[attachment omitted]".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The system prompt of a Messages request as one text.
pub fn system_text(req: &Value) -> String {
    blocks_text(&req["system"])
}

/// A Messages request as a chat-completions request. Thinking blocks are not
/// carried; images and documents are replaced by a marker.
pub fn to_chat(req: &Value) -> Value {
    let mut messages = Vec::new();
    let system = system_text(req);
    if !system.is_empty() {
        messages.push(json!({"role":"system","content":system}));
    }
    // A client note that has no message to join yet waits for the next one.
    let mut pending = String::new();
    for m in req["messages"].as_array().into_iter().flatten() {
        let mut blocks = match &m["content"] {
            Value::Array(blocks) => blocks.clone(),
            Value::String(text) => vec![json!({"type":"text","text":text})],
            _ => vec![],
        };
        if m["role"] == "system" {
            // Claude Code puts notes of its own (environment, MCP server
            // instructions) between the turns. They are not a turn of the
            // user: each joins the user message or tool result before it.
            // Marked the way Claude Code marks its own notes inside a result.
            let note = format!("<system-reminder>\n{}\n</system-reminder>", blocks_text(&json!(blocks)));
            match messages.last_mut().filter(|last| last["role"] == "user" || last["role"] == "tool") {
                Some(last) => last["content"] = json!(format!("{}\n\n{note}", last["content"].as_str().unwrap_or(""))),
                None => {
                    if !pending.is_empty() {
                        pending.push_str("\n\n");
                    }
                    pending.push_str(&note);
                }
            }
            continue;
        }
        if m["role"] != "assistant" && !pending.is_empty() {
            blocks.insert(0, json!({"type":"text","text":std::mem::take(&mut pending)}));
        }
        if m["role"] == "assistant" {
            let text = blocks_text(&json!(blocks));
            let calls: Vec<Value> = blocks
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| {
                    let input = if b["input"].is_object() { b["input"].to_string() } else { "{}".to_string() };
                    json!({"id":b["id"],"type":"function","function":{"name":b["name"],"arguments":input}})
                })
                .collect();
            if text.is_empty() && calls.is_empty() {
                continue;
            }
            let mut message = json!({"role":"assistant","content":if text.is_empty() { Value::Null } else { json!(text) }});
            if !calls.is_empty() {
                message["tool_calls"] = json!(calls);
            }
            messages.push(message);
            continue;
        }
        let results: Vec<&Value> = blocks.iter().filter(|b| b["type"] == "tool_result").collect();
        let rest: Vec<Value> = blocks.iter().filter(|b| b["type"] != "tool_result").cloned().collect();
        let text = blocks_text(&json!(rest));
        // Text beside tool results is the client's own note on them (Claude
        // Code's reminders), not a new turn of the user: it stays with the
        // last result.
        for (index, b) in results.iter().enumerate() {
            let mut content = blocks_text(&b["content"]);
            if b["is_error"] == true && content.is_empty() {
                content = "(the tool failed)".into();
            }
            if index + 1 == results.len() && !text.is_empty() {
                content = format!("{content}\n\n{text}");
            }
            messages.push(json!({"role":"tool","tool_call_id":b["tool_use_id"],"content":content}));
        }
        if results.is_empty() && !text.is_empty() {
            messages.push(json!({"role":"user","content":text}));
        }
    }
    if !pending.is_empty() {
        messages.push(json!({"role":"user","content":pending}));
    }
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["input_schema"].is_object() && t["name"].as_str().is_some_and(|n| !n.is_empty()))
        .map(|t| json!({"type":"function","function":{"name":t["name"],"description":t["description"].as_str().unwrap_or(""),"parameters":t["input_schema"]}}))
        .collect();
    let mut out = json!({"model":req["model"],"messages":messages,"tools":tools});
    if let Some(max) = req["max_tokens"].as_u64() {
        out["max_tokens"] = json!(max);
    }
    if !req["temperature"].is_null() {
        out["temperature"] = req["temperature"].clone();
    }
    out
}

/// The conversation a Messages request belongs to. Claude Code names its
/// session in `metadata.user_id`, but uses the same one for its side requests
/// (titles, summaries), so how the conversation began is part of the key.
pub fn session_id(headers: &[(String, String)], req: &Value, chat: &Value) -> String {
    use sha2::{Digest, Sha256};
    let base = super::chat::session_id(headers, chat);
    match req["metadata"]["user_id"].as_str() {
        Some(user) if !base.starts_with("h-") => format!("claude-{}", &hex::encode(Sha256::digest(format!("{user}\n{base}").as_bytes()))[..24]),
        _ => base,
    }
}

fn message_id() -> String {
    format!("msg_{}", crate::control::id())
}

fn content_blocks(message: &Value) -> Vec<Value> {
    let mut blocks = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
        blocks.push(json!({"type":"text","text":text}));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let input: Value = serde_json::from_str(call["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
        let input = if input.is_object() { input } else { json!({}) };
        blocks.push(json!({"type":"tool_use","id":call["id"],"name":call["function"]["name"],"input":input}));
    }
    if blocks.is_empty() {
        blocks.push(json!({"type":"text","text":""}));
    }
    blocks
}

fn stop_reason(blocks: &[Value]) -> &'static str {
    if blocks.iter().any(|b| b["type"] == "tool_use") { "tool_use" } else { "end_turn" }
}

/// An assistant message as a Messages response.
pub fn response(message: &Value, model: &str, prompt: u64, completion: u64) -> Value {
    let blocks = content_blocks(message);
    json!({"id":message_id(),"type":"message","role":"assistant","model":model,"stop_reason":stop_reason(&blocks),"stop_sequence":null,
        "content":blocks,"usage":{"input_tokens":prompt,"output_tokens":completion}})
}

/// The same message as a Messages event stream.
pub fn stream(message: &Value, model: &str, prompt: u64, completion: u64) -> Vec<u8> {
    let blocks = content_blocks(message);
    let mut out = Vec::new();
    let mut event = |value: Value| {
        out.extend_from_slice(format!("event: {}\ndata: {value}\n\n", value["type"].as_str().unwrap_or("message")).as_bytes());
    };
    event(json!({"type":"message_start","message":{"id":message_id(),"type":"message","role":"assistant","model":model,"content":[],
        "stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":prompt,"output_tokens":0}}}));
    for (index, block) in blocks.iter().enumerate() {
        if block["type"] == "tool_use" {
            event(json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":block["id"],"name":block["name"],"input":{}}}));
            event(json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":block["input"].to_string()}}));
        } else {
            event(json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}}));
            event(json!({"type":"content_block_delta","index":index,"delta":{"type":"text_delta","text":block["text"]}}));
        }
        event(json!({"type":"content_block_stop","index":index}));
    }
    event(json!({"type":"message_delta","delta":{"stop_reason":stop_reason(&blocks),"stop_sequence":null},"usage":{"output_tokens":completion}}));
    event(json!({"type":"message_stop"}));
    out
}

/// A failure as a Messages error object.
pub fn error(message: &str) -> Value {
    json!({"type":"error","error":{"type":"api_error","message":message}})
}

fn push(messages: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(last) = messages.last_mut()
        && last["role"] == role
        && let Some(content) = last["content"].as_array_mut()
    {
        content.push(block);
        return;
    }
    messages.push(json!({"role":role,"content":[block]}));
}

fn marked(value: &Value) -> usize {
    match value {
        Value::Object(map) => map.iter().map(|(key, v)| if key == "cache_control" { 1 } else { marked(v) }).sum(),
        Value::Array(items) => items.iter().map(marked).sum(),
        _ => 0,
    }
}

/// The projected chat request as a Messages request for an Anthropic upstream.
/// With a Messages client, its system prompt and tool definitions are sent as
/// it wrote them (cache markers and server tools included) wherever Setun did
/// not change them. Extended thinking is not requested: the thinking blocks of
/// earlier turns do not survive projection, and the API requires them.
pub fn request(body: &Value, client: Option<&Client>) -> Value {
    let original = client.map(|c| &c.request);
    let mut system = String::new();
    let mut messages: Vec<Value> = Vec::new();
    for m in body["messages"].as_array().into_iter().flatten() {
        let text = blocks_text(&m["content"]);
        match m["role"].as_str().unwrap_or("") {
            "system" | "developer" if messages.is_empty() => {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&text);
            }
            "assistant" => {
                if !text.is_empty() {
                    push(&mut messages, "assistant", json!({"type":"text","text":text}));
                }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    let input: Value = serde_json::from_str(call["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
                    let input = if input.is_object() { input } else { json!({}) };
                    push(&mut messages, "assistant", json!({"type":"tool_use","id":call["id"],"name":call["function"]["name"],"input":input}));
                }
            }
            "tool" => push(&mut messages, "user", json!({"type":"tool_result","tool_use_id":m["tool_call_id"],"content":text})),
            _ => {
                if !text.is_empty() {
                    push(&mut messages, "user", json!({"type":"text","text":text}));
                }
            }
        }
    }
    if messages.first().is_none_or(|m| m["role"] != "user") {
        messages.insert(0, json!({"role":"user","content":[{"type":"text","text":"(continuing)"}]}));
    }
    let mut out = json!({"model":body["model"],"max_tokens":body["max_tokens"].as_u64().unwrap_or(8192),"stream":true});
    match original {
        Some(original) if original["system"].is_array() && system_text(original) == system => out["system"] = original["system"].clone(),
        _ if !system.is_empty() => out["system"] = json!([{"type":"text","text":system}]),
        _ => {}
    }
    let kept: Vec<&str> = body["tools"].as_array().into_iter().flatten().filter_map(|t| t["function"]["name"].as_str()).collect();
    let mut tools: Vec<Value> = Vec::new();
    for tool in body["tools"].as_array().into_iter().flatten() {
        let f = &tool["function"];
        let own = original.and_then(|o| o["tools"].as_array()).and_then(|all| all.iter().find(|t| t["name"] == f["name"] && t["input_schema"].is_object()));
        tools.push(match own {
            Some(own) => own.clone(),
            None => json!({"name":f["name"],"description":f["description"].as_str().unwrap_or(""),
                "input_schema":if f["parameters"].is_object() { f["parameters"].clone() } else { json!({"type":"object","properties":{}}) }}),
        });
    }
    if let Some(original) = original {
        let declared = original["tools"].as_array().into_iter().flatten().filter(|t| t["input_schema"].is_object()).count();
        // Server tools (web search and the like) have no schema and never
        // entered the chat request; they return unless the tool list was cut.
        if kept.len() == declared {
            tools.extend(original["tools"].as_array().into_iter().flatten().filter(|t| !t["input_schema"].is_object()).cloned());
        }
        for key in ["metadata", "temperature", "top_p", "top_k", "stop_sequences"] {
            if !original[key].is_null() {
                out[key] = original[key].clone();
            }
        }
    }
    if !tools.is_empty() {
        out["tools"] = json!(tools);
    }
    for key in ["temperature", "top_p"] {
        if out[key].is_null() && !body[key].is_null() {
            out[key] = body[key].clone();
        }
    }
    // One cache breakpoint at the end of the history, within the API's limit of four.
    if marked(&out["system"]) + marked(&out["tools"]) < 4
        && let Some(block) = messages.last_mut().and_then(|m| m["content"].as_array_mut()).and_then(|c| c.last_mut())
    {
        block["cache_control"] = json!({"type":"ephemeral"});
    }
    out["messages"] = json!(messages);
    out
}

/// The headers of an Anthropic call: the daemon's key when it has one, else
/// what the Messages client itself sent.
pub fn headers(key: Option<&str>, client: Option<&Client>) -> Vec<(String, String)> {
    const DROP: [&str; 9] = ["host", "content-length", "content-type", "connection", "accept", "accept-encoding", "transfer-encoding", "keep-alive", "expect"];
    let mut out = Vec::new();
    match (key, client) {
        (Some(key), _) => {
            out.push(("x-api-key".to_string(), key.to_string()));
            out.push(("anthropic-version".to_string(), VERSION.to_string()));
        }
        (None, Some(client)) => {
            out.extend(client.headers.iter().filter(|(name, _)| !DROP.contains(&name.as_str())).cloned());
            if !out.iter().any(|(name, _)| name == "anthropic-version") {
                out.push(("anthropic-version".to_string(), VERSION.to_string()));
            }
        }
        (None, None) => out.push(("anthropic-version".to_string(), VERSION.to_string())),
    }
    out
}

/// Reads a Messages event stream to its end and returns the answer in
/// chat-completions shape: `{choices:[{message,finish_reason}],usage}`.
pub fn collect(reader: impl BufRead, cap: usize) -> Result<Value, String> {
    let mut text = String::new();
    let mut calls: Vec<(Value, Value, String)> = Vec::new();
    let mut open: Option<usize> = None;
    let (mut prompt, mut completion) = (0u64, 0u64);
    let mut stop = Value::Null;
    let mut read = 0usize;
    let mut ended = false;
    for line in reader.lines() {
        let line = line.map_err(|_| "upstream read failed".to_string())?;
        read += line.len();
        if read > cap {
            return Err("upstream response exceeds cap".into());
        }
        let Some(data) = line.strip_prefix("data:") else { continue };
        let Ok(event) = serde_json::from_str::<Value>(data.trim()) else { continue };
        match event["type"].as_str().unwrap_or("") {
            "message_start" => {
                let usage = &event["message"]["usage"];
                prompt = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter().filter_map(|k| usage[*k].as_u64()).sum();
            }
            "content_block_start" => {
                let block = &event["content_block"];
                open = None;
                if block["type"] == "tool_use" {
                    calls.push((block["id"].clone(), block["name"].clone(), String::new()));
                    open = Some(calls.len() - 1);
                } else if let Some(start) = block["text"].as_str() {
                    text.push_str(start);
                }
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                if let Some(piece) = delta["text"].as_str().filter(|_| delta["type"] == "text_delta") {
                    text.push_str(piece);
                } else if let (Some(piece), Some(index)) = (delta["partial_json"].as_str(), open) {
                    calls[index].2.push_str(piece);
                }
            }
            "content_block_stop" => open = None,
            "message_delta" => {
                if !event["delta"]["stop_reason"].is_null() {
                    stop = event["delta"]["stop_reason"].clone();
                }
                if let Some(n) = event["usage"]["output_tokens"].as_u64() {
                    completion = n;
                }
            }
            "message_stop" => ended = true,
            "error" => return Err(format!("upstream error: {}", event["error"]["message"].as_str().unwrap_or("unknown"))),
            _ => {}
        }
    }
    if !ended {
        return Err("upstream stream ended early".into());
    }
    let mut message = json!({"role":"assistant","content":if text.is_empty() { Value::Null } else { json!(text) }});
    if !calls.is_empty() {
        let calls: Vec<Value> = calls
            .into_iter()
            .map(|(id, name, input)| json!({"id":id,"type":"function","function":{"name":name,"arguments":if input.trim().is_empty() { "{}".to_string() } else { input }}}))
            .collect();
        message["tool_calls"] = json!(calls);
    }
    let finish = match stop.as_str() {
        Some("tool_use") => "tool_calls",
        Some("max_tokens") => "length",
        _ => "stop",
    };
    Ok(json!({"choices":[{"message":message,"finish_reason":finish}],"usage":{"prompt_tokens":prompt,"completion_tokens":completion}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_request() -> Value {
        json!({"model":"claude-x","max_tokens":100,"metadata":{"user_id":"u1"},"thinking":{"type":"enabled","budget_tokens":1000},
            "system":[{"type":"text","text":"You are Claude Code."},{"type":"text","text":"Be brief.","cache_control":{"type":"ephemeral"}}],
            "messages":[
                {"role":"user","content":[{"type":"text","text":"list files"}]},
                {"role":"assistant","content":[{"type":"thinking","thinking":"hm","signature":"s"},{"type":"text","text":"ok"},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"a.txt"}]},{"type":"text","text":"and now?"}]},
                {"role":"system","content":[{"type":"text","text":"# Note"}]}],
            "tools":[{"name":"Bash","description":"run","input_schema":{"type":"object","properties":{"command":{"type":"string"}}},"cache_control":{"type":"ephemeral"}},
                {"type":"web_search_20250305","name":"web_search"}]})
    }

    #[test]
    fn a_messages_history_becomes_chat_messages() {
        let chat = to_chat(&claude_request());
        let roles: Vec<&str> = chat["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool"]);
        assert_eq!(chat["messages"][0]["content"], "You are Claude Code.\nBe brief.");
        assert_eq!(chat["messages"][2]["content"], "ok");
        assert_eq!(chat["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"command\":\"ls\"}");
        assert_eq!(chat["messages"][3]["tool_call_id"], "toolu_1");
        assert_eq!(chat["messages"][3]["content"], "a.txt\n\nand now?\n\n<system-reminder>\n# Note\n</system-reminder>", "notes beside a result are not a new turn");
        assert_eq!(chat["tools"].as_array().unwrap().len(), 1, "server tools have no chat form");
        assert_eq!(chat["max_tokens"], 100);
    }

    #[test]
    fn the_way_back_keeps_the_clients_system_and_tools_and_drops_thinking() {
        let original = claude_request();
        let mut chat = to_chat(&original);
        chat["max_tokens"] = json!(100);
        let client = Client { headers: vec![], request: original.clone() };
        let out = request(&chat, Some(&client));
        assert_eq!(out["system"], original["system"]);
        assert_eq!(out["tools"][0], original["tools"][0]);
        assert_eq!(out["tools"][1]["type"], "web_search_20250305");
        assert!(out["thinking"].is_null());
        assert_eq!(out["stream"], true);
        assert_eq!(out["metadata"]["user_id"], "u1");
        let messages = out["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(messages[1]["content"][1]["input"]["command"], "ls");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[2]["content"][0]["cache_control"]["type"], "ephemeral");
        // A changed system prompt (a masked value, say) is sent as Setun has it.
        chat["messages"][0]["content"] = json!("changed");
        assert_eq!(request(&chat, Some(&client))["system"][0]["text"], "changed");
        // Without a Messages client the tools are built from the chat request.
        let plain = request(&chat, None);
        assert_eq!(plain["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(plain["tools"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn credentials_come_from_the_daemon_key_or_else_from_the_client() {
        let client = Client { headers: vec![("authorization".into(), "Bearer login".into()), ("host".into(), "127.0.0.1".into()), ("anthropic-beta".into(), "b".into())], request: Value::Null };
        let own = headers(None, Some(&client));
        assert!(own.contains(&("authorization".into(), "Bearer login".into())));
        assert!(own.contains(&("anthropic-beta".into(), "b".into())));
        assert!(!own.iter().any(|(name, _)| name == "host"));
        let keyed = headers(Some("k"), Some(&client));
        assert!(keyed.contains(&("x-api-key".into(), "k".into())));
        assert!(!keyed.iter().any(|(name, _)| name == "authorization"));
    }

    #[test]
    fn an_answer_round_trips_through_the_event_stream() {
        let message = json!({"role":"assistant","content":"hi","tool_calls":[{"id":"toolu_2","type":"function","function":{"name":"Bash","arguments":"{\"command\":\"ls\"}"}}]});
        let bytes = stream(&message, "m", 7, 3);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("event: message_start\n"));
        assert!(text.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"));
        let back = collect(std::io::Cursor::new(bytes), 1 << 20).unwrap();
        assert_eq!(back["choices"][0]["message"]["content"], "hi");
        assert_eq!(back["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"], "{\"command\":\"ls\"}");
        assert_eq!(back["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(back["usage"]["prompt_tokens"], 7);
        assert_eq!(back["usage"]["completion_tokens"], 3);
        let whole = response(&message, "m", 7, 3);
        assert_eq!(whole["stop_reason"], "tool_use");
        assert_eq!(whole["content"][1]["input"]["command"], "ls");
        assert!(collect(std::io::Cursor::new(b"data: {\"type\":\"message_start\",\"message\":{}}\n".to_vec()), 1 << 20).is_err());
        assert_eq!(native("anthropic").as_deref(), Some(API));
        assert_eq!(native("http://127.0.0.1:1/v1/messages/").as_deref(), Some("http://127.0.0.1:1/v1/messages"));
        assert_eq!(native("https://openrouter.ai/api/v1/chat/completions"), None);
    }
}
