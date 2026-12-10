//! Gemini `generateContent` clients (Gemini CLI). A request becomes a
//! chat-completions request, which then takes the same path as every other
//! harness; the answer is turned back into Gemini's shape. Pure.
use serde_json::{Value, json};

/// Gemini schemas may spell types in upper case; JSON Schema wants lower.
fn schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, v)| match (key.as_str(), v) {
                    ("type", Value::String(kind)) => (key.clone(), json!(kind.to_ascii_lowercase())),
                    _ => (key.clone(), schema(v)),
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(schema).collect()),
        other => other.clone(),
    }
}

fn parts_text(content: &Value) -> String {
    content["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["thought"] != true)
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("")
}

/// A `generateContent` request as a chat-completions request. Gemini calls
/// carry no ids, so each gets one from its position; a result is matched to
/// the oldest unanswered call of the same name.
pub fn to_chat(req: &Value, model: &str) -> Value {
    let mut messages = Vec::new();
    let system = parts_text(&req["systemInstruction"]);
    if !system.is_empty() {
        messages.push(json!({"role":"system","content":system}));
    }
    let mut open: Vec<(String, String)> = Vec::new();
    let mut count = 0;
    for content in req["contents"].as_array().into_iter().flatten() {
        let parts = content["parts"].as_array().cloned().unwrap_or_default();
        let text = parts_text(content);
        if content["role"] == "model" {
            let calls: Vec<Value> = parts
                .iter()
                .filter(|p| p["functionCall"].is_object())
                .map(|p| {
                    count += 1;
                    let call = &p["functionCall"];
                    let id = call["id"].as_str().map_or_else(|| format!("gemcall{count:03}"), str::to_owned);
                    let name = call["name"].as_str().unwrap_or("").to_string();
                    open.push((name.clone(), id.clone()));
                    let args = if call["args"].is_object() { call["args"].to_string() } else { "{}".to_string() };
                    json!({"id":id,"type":"function","function":{"name":name,"arguments":args}})
                })
                .collect();
            let mut message = json!({"role":"assistant","content":text});
            if !calls.is_empty() {
                message["tool_calls"] = json!(calls);
            }
            messages.push(message);
            continue;
        }
        for part in parts.iter().filter(|p| p["functionResponse"].is_object()) {
            let result = &part["functionResponse"];
            let name = result["name"].as_str().unwrap_or("");
            let position = open.iter().position(|(n, id)| result["id"].as_str().map_or(n == name, |want| id == want));
            let Some(position) = position else { continue };
            let (_, id) = open.remove(position);
            let body = &result["response"];
            let content = match body["output"].as_str().or_else(|| body["error"].as_str()) {
                Some(text) if body.as_object().is_some_and(|o| o.len() == 1) => text.to_string(),
                _ => body.to_string(),
            };
            messages.push(json!({"role":"tool","tool_call_id":id,"content":content}));
        }
        if !text.is_empty() {
            messages.push(json!({"role":"user","content":text}));
        }
    }
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|t| t["functionDeclarations"].as_array().cloned().unwrap_or_default())
        .map(|d| {
            let parameters = if d["parametersJsonSchema"].is_object() {
                d["parametersJsonSchema"].clone()
            } else if d["parameters"].is_object() {
                schema(&d["parameters"])
            } else {
                json!({"type":"object","properties":{}})
            };
            json!({"type":"function","function":{"name":d["name"],"description":d["description"].as_str().unwrap_or(""),"parameters":parameters}})
        })
        .collect();
    let mut out = json!({"model":model,"messages":messages,"tools":tools});
    let config = &req["generationConfig"];
    if let Some(max) = config["maxOutputTokens"].as_u64() {
        out["max_tokens"] = json!(max);
    }
    if !config["temperature"].is_null() {
        out["temperature"] = config["temperature"].clone();
    }
    out
}

/// An assistant message as a `generateContent` response.
pub fn response(message: &Value, model: &str, prompt: u64, completion: u64) -> Value {
    let mut parts = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
        parts.push(json!({"text":text}));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let args: Value = serde_json::from_str(call["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
        parts.push(json!({"functionCall":{"name":call["function"]["name"],"args":args}}));
    }
    if parts.is_empty() {
        parts.push(json!({"text":""}));
    }
    json!({"candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP","index":0}],
        "usageMetadata":{"promptTokenCount":prompt,"candidatesTokenCount":completion,"totalTokenCount":prompt + completion},
        "modelVersion":model})
}

/// `models/<model>:<method>` from a request path under `/v1beta` or `/v1`.
pub fn route(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/v1beta/").or_else(|| path.strip_prefix("/v1/"))?;
    rest.strip_prefix("models/")?.rsplit_once(':')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gemini_history_becomes_chat_messages_with_matched_call_ids() {
        let req = json!({"systemInstruction":{"parts":[{"text":"be brief"}]},
            "contents":[
                {"role":"user","parts":[{"text":"list"}]},
                {"role":"model","parts":[{"text":"ok","thought":true},{"functionCall":{"name":"run_shell_command","args":{"command":"ls"}}}]},
                {"role":"user","parts":[{"functionResponse":{"name":"run_shell_command","response":{"output":"a.txt"}}}]}],
            "tools":[{"functionDeclarations":[{"name":"run_shell_command","description":"run","parameters":{"type":"OBJECT","properties":{"command":{"type":"STRING"}}}}]}],
            "generationConfig":{"maxOutputTokens":50}});
        let chat = to_chat(&req, "m");
        let roles: Vec<&str> = chat["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool"]);
        assert_eq!(chat["messages"][2]["content"], "");
        assert_eq!(chat["messages"][2]["tool_calls"][0]["id"], chat["messages"][3]["tool_call_id"]);
        assert_eq!(chat["messages"][3]["content"], "a.txt");
        assert_eq!(chat["tools"][0]["function"]["parameters"]["properties"]["command"]["type"], "string");
        assert_eq!(chat["max_tokens"], 50);
    }

    #[test]
    fn an_answer_becomes_gemini_parts_and_paths_are_routed() {
        let message = json!({"role":"assistant","content":"hi","tool_calls":[{"id":"x","type":"function","function":{"name":"read_file","arguments":"{\"file_path\":\"a\"}"}}]});
        let out = response(&message, "m", 2, 3);
        assert_eq!(out["candidates"][0]["content"]["parts"][0]["text"], "hi");
        assert_eq!(out["candidates"][0]["content"]["parts"][1]["functionCall"]["args"]["file_path"], "a");
        assert_eq!(out["usageMetadata"]["totalTokenCount"], 5);
        assert_eq!(route("/v1beta/models/my/model:streamGenerateContent"), Some(("my/model", "streamGenerateContent")));
        assert_eq!(route("/v1/chat/completions"), None);
    }
}
