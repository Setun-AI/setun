//! Chat-completions clients on the Codex-mode core. A request is rewritten
//! into the Responses shape the core already understands, so projection,
//! masking and the guard are the same code for every harness. Pure.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str().or_else(|| p.as_str()))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// The conversation a request belongs to: a session header when the client
/// sends one, else how the conversation began, which every later request of
/// the same conversation repeats.
pub fn session_id(headers: &[(String, String)], req: &Value) -> String {
    const NAMES: [&str; 7] = ["x-affinity", "x-session-id", "session-id", "session_id", "x-session-affinity", "x-opencode-session", "x-conversation-id"];
    for (name, value) in headers {
        if NAMES.contains(&name.as_str()) && !value.is_empty() && value.len() <= 100 {
            return format!("h-{value}");
        }
    }
    let first = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    format!("chat-{}", &hex::encode(Sha256::digest(first.as_bytes()))[..24])
}

/// A chat-completions request as a Responses request.
pub fn to_responses(req: &Value) -> Value {
    let mut instructions = String::new();
    let mut input: Vec<Value> = Vec::new();
    for m in req["messages"].as_array().into_iter().flatten() {
        let text = text_of(&m["content"]);
        match m["role"].as_str().unwrap_or("") {
            // Instructions that open the conversation are the system prompt;
            // later ones are notes from the client and stay where they are.
            "system" | "developer" if input.is_empty() => {
                if !instructions.is_empty() {
                    instructions.push_str("\n\n");
                }
                instructions.push_str(&text);
            }
            "system" | "developer" | "user" => {
                input.push(json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]}))
            }
            "assistant" => {
                if !text.is_empty() {
                    input.push(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}));
                }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    let arguments = match &call["function"]["arguments"] {
                        Value::String(text) if !text.is_empty() => text.clone(),
                        Value::Null | Value::String(_) => "{}".to_string(),
                        other => other.to_string(),
                    };
                    input.push(json!({"type":"function_call","call_id":call["id"],"name":call["function"]["name"],"arguments":arguments}));
                }
            }
            "tool" => input.push(json!({"type":"function_call_output","call_id":m["tool_call_id"],"output":text})),
            _ => {}
        }
    }
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["function"]["name"].as_str().is_some_and(|n| !n.is_empty()))
        .map(|t| {
            let f = &t["function"];
            let parameters = if f["parameters"].is_object() { f["parameters"].clone() } else { json!({"type":"object","properties":{}}) };
            json!({"type":"function","name":f["name"],"description":f["description"].as_str().unwrap_or(""),"parameters":parameters})
        })
        .collect();
    let mut out = json!({"model":req["model"],"instructions":instructions,"input":input,"tools":tools});
    if let Some(max) = req["max_completion_tokens"].as_u64().or_else(|| req["max_tokens"].as_u64()) {
        out["max_output_tokens"] = json!(max);
    }
    out
}

fn usage(prompt: u64, completion: u64) -> Value {
    json!({"prompt_tokens":prompt,"completion_tokens":completion,"total_tokens":prompt + completion})
}

/// An assistant message as one chat-completions response object.
pub fn completion(id: &str, model: &str, message: &Value, prompt: u64, completion: u64) -> Value {
    let finish = if message.get("tool_calls").is_some() { "tool_calls" } else { "stop" };
    json!({"id":id,"object":"chat.completion","created":crate::control::unix_ms() / 1000,"model":model,
        "choices":[{"index":0,"message":message,"finish_reason":finish}],"usage":usage(prompt, completion)})
}

/// The same message as a chat-completions event stream.
pub fn stream(id: &str, model: &str, message: &Value, prompt: u64, completion: u64) -> Vec<u8> {
    let created = crate::control::unix_ms() / 1000;
    let mut out = Vec::new();
    let mut chunk = |choices: Value, usage: Value| {
        let mut value = json!({"id":id,"object":"chat.completion.chunk","created":created,"model":model,"choices":choices});
        if usage.is_object() {
            value["usage"] = usage;
        }
        out.extend_from_slice(format!("data: {value}\n\n").as_bytes());
    };
    let one = |delta: Value, finish: Value| json!([{"index":0,"delta":delta,"finish_reason":finish}]);
    chunk(one(json!({"role":"assistant","content":""}), Value::Null), Value::Null);
    if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
        chunk(one(json!({"content":text}), Value::Null), Value::Null);
    }
    let calls = message["tool_calls"].as_array().cloned().unwrap_or_default();
    for (index, call) in calls.iter().enumerate() {
        chunk(
            one(json!({"tool_calls":[{"index":index,"id":call["id"],"type":"function","function":call["function"]}]}), Value::Null),
            Value::Null,
        );
    }
    chunk(one(json!({}), json!(if calls.is_empty() { "stop" } else { "tool_calls" })), Value::Null);
    chunk(json!([]), usage(prompt, completion));
    out.extend_from_slice(b"data: [DONE]\n\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_history_becomes_responses_items() {
        let req = json!({"model":"m","max_tokens":9,"messages":[
            {"role":"system","content":"be brief"},
            {"role":"user","content":[{"type":"text","text":"list files"}]},
            {"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"ls\"}"}}]},
            {"role":"tool","tool_call_id":"c1","content":"a.txt"},
            {"role":"system","content":"reminder"}],
            "tools":[{"type":"function","function":{"name":"bash","description":"run","parameters":{"type":"object"}}}]});
        let out = to_responses(&req);
        assert_eq!(out["instructions"], "be brief");
        assert_eq!(out["max_output_tokens"], 9);
        let kinds: Vec<&str> = out["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["message", "function_call", "function_call_output", "message"]);
        assert_eq!(out["input"][1]["call_id"], "c1");
        assert_eq!(out["input"][3]["role"], "user");
        assert_eq!(out["tools"][0]["name"], "bash");
    }

    #[test]
    fn the_session_is_stable_across_resends_and_differs_between_conversations() {
        let a = json!({"messages":[{"role":"system","content":"s"},{"role":"user","content":"one"}]});
        let longer = json!({"messages":[{"role":"user","content":"one"},{"role":"assistant","content":"x"},{"role":"user","content":"two"}]});
        let b = json!({"messages":[{"role":"user","content":"other"}]});
        assert_eq!(session_id(&[], &a), session_id(&[], &longer));
        assert_ne!(session_id(&[], &a), session_id(&[], &b));
        assert_eq!(session_id(&[("x-session-id".into(), "abc".into())], &a), "h-abc");
    }

    #[test]
    fn a_stream_carries_text_calls_usage_and_the_end_marker() {
        let message = json!({"role":"assistant","content":"hi","tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{}"}}]});
        let text = String::from_utf8(stream("id", "m", &message, 3, 4)).unwrap();
        assert!(text.contains("\"content\":\"hi\""));
        assert!(text.contains("\"finish_reason\":\"tool_calls\""));
        assert!(text.contains("\"total_tokens\":7"));
        assert!(text.ends_with("data: [DONE]\n\n"));
    }
}
