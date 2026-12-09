//! OpenAI Responses API <-> chat-completions translation for the Codex gateway.
//! Pure: no storage, no network.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const INTERRUPTED: &str = "(no output recorded: the call was interrupted)";

#[derive(Debug, Clone, Default)]
pub struct Chat {
    pub model: String,
    /// Chat-completions messages: leading system message, then user/assistant/tool.
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    /// Names of Responses `custom` (free-form) tools, sent upstream as `{input: string}`.
    pub custom: BTreeSet<String>,
    pub max_tokens: Option<u64>,
    /// Upstream tool name -> (Responses namespace, bare name) for namespaced (MCP) tools.
    pub namespaced: BTreeMap<String, (String, String)>,
    /// Tool entries left out of the upstream request (kept for the event log only).
    pub skipped_tools: Vec<String>,
    /// Original Responses items, kept when the upstream itself speaks Responses.
    pub native: Native,
}

/// The Responses items behind a translated history, so a projected history can
/// be sent back to a Responses upstream with its original item shapes.
#[derive(Debug, Clone, Default)]
pub struct Native {
    /// Call id -> the original call item.
    pub calls: BTreeMap<String, Value>,
    /// Call id -> the original output item.
    pub outputs: BTreeMap<String, Value>,
    /// Anchor (call id, or `message_anchor` of an assistant text) -> the reasoning
    /// items that directly preceded it.
    pub reasoning: BTreeMap<String, Vec<Value>>,
    /// `message_anchor` -> the original assistant message item.
    pub messages: BTreeMap<String, Value>,
    /// Items that are not conversation (for example `additional_tools`, where
    /// newer models receive their tool list). Sent first, unchanged.
    pub leading: Vec<Value>,
}

pub fn message_anchor(text: &str) -> String {
    format!("msg:{:x}", Sha256::digest(text.as_bytes()))
}

fn output_text(item: &Value) -> String {
    let output = &item["output"];
    if output.is_object() && !output["content"].is_null() {
        text_of(&output["content"])
    } else {
        text_of(output)
    }
}

fn text_message(role: &str, kind: &str, text: &str) -> Value {
    json!({"type":"message","role":role,"content":[{"type":kind,"text":text}]})
}

/// Projected chat messages back to Responses input items. Unchanged calls,
/// outputs and assistant messages are the original items; reasoning items stay
/// in front of the item they preceded. `instructions` is the request's own
/// instructions text, which the request carries separately.
pub fn to_items(messages: &[Value], native: &mut Native, instructions: &str) -> Vec<Value> {
    let mut items = std::mem::take(&mut native.leading);
    for m in messages {
        let text = m["content"].as_str().unwrap_or("");
        match m["role"].as_str() {
            Some("system") => {
                let rest = text.strip_prefix(instructions).unwrap_or(text).trim();
                if !rest.is_empty() {
                    items.push(text_message("developer", "input_text", rest));
                }
            }
            Some("user") => items.push(text_message("user", "input_text", text)),
            Some("assistant") => {
                if !text.is_empty() {
                    let anchor = message_anchor(text);
                    items.extend(native.reasoning.remove(&anchor).unwrap_or_default());
                    items.push(
                        native
                            .messages
                            .remove(&anchor)
                            .unwrap_or_else(|| text_message("assistant", "output_text", text)),
                    );
                }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    let id = call["id"].as_str().unwrap_or("");
                    items.extend(native.reasoning.remove(id).unwrap_or_default());
                    items.push(native.calls.get(id).cloned().unwrap_or_else(|| {
                        json!({"type":"function_call","call_id":id,"name":call["function"]["name"],"arguments":call["function"]["arguments"]})
                    }));
                }
            }
            Some("tool") => {
                let id = m["tool_call_id"].as_str().unwrap_or("");
                match native.outputs.get(id) {
                    Some(original) if output_text(original) == text => items.push(original.clone()),
                    _ => {
                        let kind = if native.calls.get(id).is_some_and(|c| c["type"] == "custom_tool_call") {
                            "custom_tool_call_output"
                        } else {
                            "function_call_output"
                        };
                        items.push(json!({"type":kind,"call_id":id,"output":text}));
                    }
                }
            }
            _ => {}
        }
    }
    items
}

/// Codex adds these whenever any MCP server is configured. Setun's server has no
/// resources, so they would only cost tokens on every request.
const DROPPED_TOOLS: [&str; 3] = [
    "list_mcp_resources",
    "list_mcp_resource_templates",
    "read_mcp_resource",
];

/// Upstream name of a namespaced tool: `mcp__setun` + `push_frame` -> `mcp__setun__push_frame`.
pub fn flat_name(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_string()
    } else {
        format!("{}__{}", namespace.trim_end_matches('_'), name.trim_start_matches('_'))
    }
}

/// Flatten Responses content (string, or a list of typed parts) to text.
pub fn text_of(content: &Value) -> String {
    match content {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p {
                Value::String(s) => s.clone(),
                Value::Object(_) => p["text"].as_str().unwrap_or("").to_string(),
                _ => String::new(),
            })
            .collect(),
        other => other.to_string(),
    }
}

/// Mistral accepts only 9-character alphanumeric tool call ids. Ids that already
/// have that shape pass through, so ids the upstream issued round-trip unchanged.
pub fn call_id(raw: &str) -> String {
    if raw.len() == 9 && raw.bytes().all(|b| b.is_ascii_alphanumeric()) {
        raw.to_string()
    } else {
        format!("{:x}", Sha256::digest(raw.as_bytes()))[..9].to_string()
    }
}

fn function_tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({"type":"function","function":{"name":name,"description":description,"parameters":parameters}})
}

fn push_tool(tool: &Value, namespace: &str, chat: &mut Chat) {
    let bare = tool["name"].as_str().unwrap_or("");
    let name = flat_name(namespace, bare);
    if DROPPED_TOOLS.contains(&bare) && namespace.is_empty() {
        chat.skipped_tools.push(name);
        return;
    }
    if !namespace.is_empty() {
        chat.namespaced
            .insert(name.clone(), (namespace.to_string(), bare.to_string()));
    }
    let description = tool["description"].as_str().unwrap_or("");
    match tool["type"].as_str() {
        Some("function") => {
            let parameters = if tool["parameters"].is_object() {
                tool["parameters"].clone()
            } else {
                json!({"type":"object","properties":{}})
            };
            chat.tools.push(function_tool(&name, description, parameters));
        }
        Some("custom") => {
            let grammar = tool["format"]["definition"].as_str().unwrap_or("");
            let mut text = description.to_string();
            if !grammar.is_empty() {
                text.push_str("\n\nThe `input` string must follow this grammar:\n");
                text.push_str(grammar);
            }
            let mut end = text.len().min(6000);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            chat.tools.push(function_tool(
                &name,
                &text[..end],
                json!({"type":"object","properties":{"input":{"type":"string","description":"Raw tool input"}},"required":["input"]}),
            ));
            chat.custom.insert(name);
        }
        Some("namespace") => {
            let inner = tool["name"].as_str().unwrap_or("");
            for nested in tool["tools"].as_array().into_iter().flatten() {
                push_tool(nested, inner, chat);
            }
        }
        other => chat
            .skipped_tools
            .push(other.unwrap_or("untyped").to_string()),
    }
}

/// Translate one Responses request body into a chat-completions conversation.
/// The result is always wire-valid: every tool call has exactly one tool result
/// directly after its assistant message, and orphan results are dropped.
pub fn to_chat(req: &Value) -> Chat {
    to_chat_mode(req, false)
}

/// `native` keeps call ids as issued and remembers the original items, for an
/// upstream that speaks Responses itself.
pub fn to_chat_mode(req: &Value, native: bool) -> Chat {
    let id_of = |raw: &str| if native { raw.to_string() } else { call_id(raw) };
    let mut pending: Vec<Value> = Vec::new();
    let mut chat = Chat {
        model: req["model"].as_str().unwrap_or("").to_string(),
        max_tokens: req["max_output_tokens"].as_u64(),
        ..Chat::default()
    };
    let mut msgs: Vec<Value> = Vec::new();
    if let Some(text) = req["instructions"].as_str().filter(|s| !s.is_empty()) {
        msgs.push(json!({"role":"system","content":text}));
    }
    let single;
    let items: &[Value] = match &req["input"] {
        Value::Array(items) => items,
        Value::String(text) => {
            single = [json!({"type":"message","role":"user","content":text})];
            &single
        }
        _ => &[],
    };
    for item in items {
        match item["type"].as_str().unwrap_or("message") {
            "message" => {
                let text = text_of(&item["content"]);
                let mut role = item["role"].as_str().unwrap_or("user");
                if role == "developer" || role == "system" {
                    role = if msgs.iter().all(|m| m["role"] == "system") {
                        "system"
                    } else {
                        "user"
                    };
                }
                if role == "assistant" {
                    if native && !text.is_empty() {
                        let anchor = message_anchor(&text);
                        if !pending.is_empty() {
                            chat.native.reasoning.entry(anchor.clone()).or_insert(std::mem::take(&mut pending));
                        }
                        chat.native.messages.entry(anchor).or_insert(item.clone());
                    }
                    pending.clear();
                    msgs.push(json!({"role":"assistant","content":text}));
                } else if let Some(last) = msgs.last_mut()
                    && last["role"] == role
                    && last.get("tool_calls").is_none()
                {
                    let merged = format!("{}\n\n{text}", last["content"].as_str().unwrap_or(""));
                    last["content"] = json!(merged);
                } else {
                    msgs.push(json!({"role":role,"content":text}));
                }
            }
            kind @ ("function_call" | "custom_tool_call") => {
                let name = flat_name(
                    item["namespace"].as_str().unwrap_or(""),
                    item["name"].as_str().unwrap_or(""),
                );
                let arguments = if kind == "function_call" {
                    item["arguments"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("{}")
                        .to_string()
                } else {
                    json!({"input":item["input"].as_str().unwrap_or("")}).to_string()
                };
                let id = id_of(item["call_id"].as_str().unwrap_or(""));
                if native {
                    if !pending.is_empty() {
                        chat.native.reasoning.entry(id.clone()).or_insert(std::mem::take(&mut pending));
                    }
                    chat.native.calls.entry(id.clone()).or_insert(item.clone());
                }
                pending.clear();
                let call = json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments}});
                match msgs.last_mut() {
                    Some(last) if last["role"] == "assistant" => {
                        if let Some(calls) = last["tool_calls"].as_array_mut() {
                            calls.push(call);
                        } else {
                            last["tool_calls"] = json!([call]);
                        }
                    }
                    _ => msgs.push(json!({"role":"assistant","content":"","tool_calls":[call]})),
                }
            }
            "function_call_output" | "custom_tool_call_output" | "mcp_tool_call_output" => {
                let text = output_text(item);
                let id = id_of(item["call_id"].as_str().unwrap_or(""));
                if native {
                    chat.native.outputs.entry(id.clone()).or_insert(item.clone());
                }
                msgs.push(json!({"role":"tool","tool_call_id":id,"content":text}));
            }
            "reasoning" if native => pending.push(item.clone()),
            _ if native => chat.native.leading.push(item.clone()),
            _ => {}
        }
    }
    chat.messages = repair(msgs);
    for tool in req["tools"].as_array().into_iter().flatten() {
        push_tool(tool, "", &mut chat);
    }
    chat
}

/// Enforce tool-call wire rules on a translated history.
fn repair(msgs: Vec<Value>) -> Vec<Value> {
    // Results may arrive after an interleaved message; index them by call id first.
    let mut results: BTreeMap<String, String> = BTreeMap::new();
    for m in &msgs {
        if m["role"] == "tool"
            && let Some(id) = m["tool_call_id"].as_str()
        {
            results
                .entry(id.to_string())
                .or_insert_with(|| m["content"].as_str().unwrap_or("").to_string());
        }
    }
    let mut out: Vec<Value> = Vec::with_capacity(msgs.len());
    let mut seen = BTreeSet::new();
    for mut m in msgs {
        if m["role"] == "tool" {
            continue;
        }
        let Some(calls) = m.get_mut("tool_calls").and_then(Value::as_array_mut) else {
            out.push(m);
            continue;
        };
        // A call id may be issued only once; later duplicates are dropped.
        calls.retain(|c| seen.insert(c["id"].as_str().unwrap_or("").to_string()));
        let ids: Vec<String> = calls
            .iter()
            .map(|c| c["id"].as_str().unwrap_or("").to_string())
            .collect();
        if ids.is_empty() {
            m.as_object_mut().unwrap().remove("tool_calls");
            if m["content"].as_str().is_some_and(|s| !s.is_empty()) {
                out.push(m);
            }
            continue;
        }
        out.push(m);
        for id in ids {
            let content = results
                .get(&id)
                .cloned()
                .unwrap_or_else(|| INTERRUPTED.to_string());
            out.push(json!({"role":"tool","tool_call_id":id,"content":content}));
        }
    }
    out
}

/// Normalise an upstream assistant message: reasoning providers return typed
/// chunks; keep the answer text only.
pub fn normalize_assistant(message: &Value) -> Value {
    let mut clean = json!({"role":"assistant","content":Value::Null});
    let text = match &message["content"] {
        Value::String(s) => s.clone(),
        Value::Array(chunks) => chunks
            .iter()
            .filter(|c| c["type"] == "text")
            .filter_map(|c| c["text"].as_str())
            .collect(),
        _ => String::new(),
    };
    if !text.is_empty() {
        clean["content"] = json!(text);
    }
    let calls: Vec<Value> = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["function"]["name"].as_str().is_some_and(|n| !n.is_empty()))
        .map(|c| {
            let arguments = match &c["function"]["arguments"] {
                Value::String(s) if !s.is_empty() => s.clone(),
                Value::Null | Value::String(_) => "{}".to_string(),
                other => other.to_string(),
            };
            json!({"id":c["id"].as_str().unwrap_or(""),"type":"function","function":{"name":c["function"]["name"],"arguments":arguments}})
        })
        .collect();
    if !calls.is_empty() {
        clean["tool_calls"] = json!(calls);
    }
    clean
}

fn event(out: &mut Vec<u8>, value: &Value) {
    out.extend_from_slice(
        format!(
            "event: {}\ndata: {value}\n\n",
            value["type"].as_str().unwrap_or("")
        )
        .as_bytes(),
    );
}

/// First SSE event; sent before the upstream call so Codex sees a live stream.
pub fn sse_created(response_id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    event(
        &mut out,
        &json!({"type":"response.created","response":{"id":response_id}}),
    );
    out
}

/// Remaining SSE events for a normalised assistant message.
pub fn sse_completed(
    response_id: &str,
    message: &Value,
    custom: &BTreeSet<String>,
    namespaced: &BTreeMap<String, (String, String)>,
    prompt_tokens: u64,
    completion_tokens: u64,
) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|s| !s.is_empty()) {
        event(
            &mut out,
            &json!({"type":"response.output_item.done","item":{"type":"message","role":"assistant","id":format!("msg_{}",crate::control::id()),"content":[{"type":"output_text","text":text}]}}),
        );
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let name = call["function"]["name"].as_str().unwrap_or("");
        let arguments = call["function"]["arguments"].as_str().unwrap_or("{}");
        let item = if custom.contains(name) {
            let input = serde_json::from_str::<Value>(arguments)
                .ok()
                .and_then(|v| v["input"].as_str().map(str::to_owned))
                .unwrap_or_else(|| arguments.to_string());
            json!({"type":"custom_tool_call","id":format!("ctc_{}",crate::control::id()),"call_id":call["id"],"name":name,"input":input})
        } else if let Some((namespace, bare)) = namespaced.get(name) {
            json!({"type":"function_call","id":format!("fc_{}",crate::control::id()),"call_id":call["id"],"namespace":namespace,"name":bare,"arguments":arguments})
        } else {
            json!({"type":"function_call","id":format!("fc_{}",crate::control::id()),"call_id":call["id"],"name":name,"arguments":arguments})
        };
        event(
            &mut out,
            &json!({"type":"response.output_item.done","item":item}),
        );
    }
    event(
        &mut out,
        &json!({"type":"response.completed","response":{"id":response_id,"usage":{"input_tokens":prompt_tokens,"input_tokens_details":{"cached_tokens":0},"output_tokens":completion_tokens,"output_tokens_details":{"reasoning_tokens":0},"total_tokens":prompt_tokens+completion_tokens}}}),
    );
    out
}

/// Terminal SSE event for an upstream failure.
pub fn sse_failed(response_id: &str, message: &str) -> Vec<u8> {
    let mut out = Vec::new();
    event(
        &mut out,
        &json!({"type":"response.failed","response":{"id":response_id,"error":{"code":"upstream_error","message":message}}}),
    );
    out
}
