//! The harness daemon end to end against an in-process fake chat-completions
//! upstream. No model is called.
use serde_json::{Value, json};
use setun::codex::Options;
use setun::harness::server::Server;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn workspace(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("setun-harness-{name}-{}", setun::control::id()));
    std::fs::create_dir_all(dir.join(".setun")).unwrap();
    dir
}

/// Serves the scripted assistant messages in order and records what it was sent.
fn fake_upstream(replies: Vec<Value>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1/chat/completions", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            let mut message = replies.next().unwrap_or(json!({"role":"assistant","content":"(script ended)"}));
            if message["content"] == "ECHO" {
                let sent = String::from_utf8_lossy(&body).into_owned();
                let tag = sent.split("TOKEN=@@").nth(1).and_then(|rest| rest.split("@@").next()).unwrap_or("").to_string();
                message["content"] = json!(format!("The token is @@{tag}@@."));
            }
            let reply = json!({"choices":[{"message":message,"finish_reason":"stop"}],"usage":{"prompt_tokens":11,"completion_tokens":5}}).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
    });
    (url, seen)
}

fn start(dir: &std::path::Path, upstream: &str) -> Arc<Server> {
    let options = Options { upstream: upstream.into(), model: Some("test-model".into()), ..Options::default() };
    let server = Server::bind(dir, options, 0, Some("upstream-key".into())).unwrap();
    let serving = server.clone();
    std::thread::spawn(move || serving.serve().unwrap());
    server
}

fn post(url: &str, body: &Value) -> (u16, String) {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    match agent.post(url).set("content-type", "application/json").send_string(&body.to_string()) {
        Ok(response) => (response.status(), response.into_string().unwrap()),
        Err(ureq::Error::Status(status, response)) => (status, response.into_string().unwrap()),
        Err(error) => panic!("{error}"),
    }
}

fn tools() -> Value {
    json!([{"type":"function","function":{"name":"bash","description":"run a command","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}}])
}

#[test]
fn a_chat_client_gets_its_answer_and_the_provider_never_sees_a_listed_secret() {
    let dir = workspace("mask");
    std::fs::write(dir.join(".setun/secrets"), "TOKEN=s3cr3t-value-0123456789abcdef\n").unwrap();
    // The fake model answers with whatever tag it was shown.
    let (upstream, seen) = fake_upstream(vec![json!({"role":"assistant","content":"ECHO"})]);
    let server = start(&dir, &upstream);
    let request = json!({"model":"whatever","messages":[
        {"role":"system","content":"You are a coding agent."},
        {"role":"user","content":"what is in .env?"},
        {"role":"assistant","content":null,"tool_calls":[{"id":"call00001","type":"function","function":{"name":"bash","arguments":"{\"command\":\"cat .env\"}"}}]},
        {"role":"tool","tool_call_id":"call00001","content":"TOKEN=s3cr3t-value-0123456789abcdef"}],
        "tools":tools()});
    let (status, body) = post(&format!("{}/v1/chat/completions", server.url()), &request);
    assert_eq!(status, 200, "{body}");
    let sent = seen.lock().unwrap()[0].to_string();
    assert!(!sent.contains("s3cr3t-value"), "the secret reached the provider: {sent}");
    assert!(sent.contains("\"model\":\"test-model\""));
    assert!(sent.contains("cat .env"));
    let reply: Value = serde_json::from_str(&body).unwrap();
    let text = reply["choices"][0]["message"]["content"].as_str().unwrap();
    assert!(text.contains("s3cr3t-value-0123456789abcdef"), "the client's answer has the value back: {text}");
    assert_eq!(reply["usage"]["total_tokens"], 16);
    assert_eq!(reply["choices"][0]["finish_reason"], "stop");
}

#[test]
fn a_destructive_call_is_withheld_from_the_client_and_the_model_is_asked_again() {
    let dir = workspace("guard");
    let (upstream, seen) = fake_upstream(vec![
        json!({"role":"assistant","content":null,"tool_calls":[{"id":"callbad01","type":"function","function":{"name":"bash","arguments":"{\"command\":\"rm -rf /\"}"}}]}),
        json!({"role":"assistant","content":null,"tool_calls":[{"id":"callgood1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"ls\"}"}}]}),
    ]);
    let server = start(&dir, &upstream);
    let request = json!({"model":"m","stream":true,"messages":[{"role":"user","content":"clean up"}],"tools":tools()});
    let (status, body) = post(&format!("{}/v1/chat/completions", server.url()), &request);
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("rm -rf"), "the blocked call reached the client: {body}");
    assert!(body.contains("callgood1") && body.contains("\"finish_reason\":\"tool_calls\""), "{body}");
    assert!(body.trim_end().ends_with("data: [DONE]"));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let second = seen[1]["messages"].as_array().unwrap();
    let note = second.last().unwrap();
    assert_eq!(note["role"], "tool");
    assert!(note["content"].as_str().unwrap().contains("Blocked by the Setun guard"), "{note}");
}

#[test]
fn the_daemon_lists_its_model_and_serves_setun_tools_over_mcp() {
    let dir = workspace("mcp");
    let (upstream, _) = fake_upstream(vec![]);
    let server = start(&dir, &upstream);
    let models = ureq::get(&format!("{}/v1/models", server.url())).call().unwrap().into_string().unwrap();
    assert!(models.contains("test-model"));
    let (status, body) = post(&format!("{}/mcp", server.url()), &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
    assert_eq!(status, 200);
    assert!(body.contains("push_frame") && body.contains("inspect_evidence"), "{body}");
    let (status, _) = post(&format!("{}/nope", server.url()), &json!({}));
    assert_eq!(status, 404);
}

#[test]
fn a_gemini_client_is_served_in_its_own_wire_format() {
    let dir = workspace("gemini");
    let (upstream, seen) = fake_upstream(vec![
        json!({"role":"assistant","content":null,"tool_calls":[{"id":"callread1","type":"function","function":{"name":"read_file","arguments":"{\"file_path\":\"a.txt\"}"}}]}),
    ]);
    let server = start(&dir, &upstream);
    let request = json!({"systemInstruction":{"parts":[{"text":"You are an agent."}]},
        "contents":[{"role":"user","parts":[{"text":"read a.txt"}]}],
        "tools":[{"functionDeclarations":[{"name":"read_file","description":"read","parameters":{"type":"OBJECT","properties":{"file_path":{"type":"STRING"}}}}]}]});
    let (status, body) = post(&format!("{}/v1beta/models/some/model:streamGenerateContent?alt=sse", server.url()), &request);
    assert_eq!(status, 200, "{body}");
    let event: Value = serde_json::from_str(body.trim().strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(event["candidates"][0]["content"]["parts"][0]["functionCall"]["name"], "read_file");
    assert_eq!(event["candidates"][0]["content"]["parts"][0]["functionCall"]["args"]["file_path"], "a.txt");
    assert_eq!(event["usageMetadata"]["totalTokenCount"], 16);
    let sent = &seen.lock().unwrap()[0];
    assert_eq!(sent["tools"][0]["function"]["parameters"]["properties"]["file_path"]["type"], "string");
    let (status, body) = post(&format!("{}/v1beta/models/m:countTokens", server.url()), &request);
    assert_eq!(status, 200);
    assert!(body.contains("totalTokens"));
}

#[test]
fn a_client_with_the_frame_tools_starts_every_turn_in_a_frame_the_daemon_opens() {
    let dir = workspace("auto-frame");
    let (upstream, seen) = fake_upstream(vec![json!({"role":"assistant","content":"all done"})]);
    let server = start(&dir, &upstream);
    let mut tools = tools();
    for name in ["push_frame", "return_frame"] {
        tools.as_array_mut().unwrap().push(json!({"type":"function","function":{"name":format!("setun_{name}"),"description":"frame","parameters":{"type":"object","properties":{}}}}));
    }
    let url = format!("{}/v1/chat/completions", server.url());
    let mut messages = vec![json!({"role":"user","content":"tidy the repo"})];
    let (status, body) = post(&url, &json!({"model":"m","messages":messages,"tools":tools}));
    assert_eq!(status, 200, "{body}");
    assert!(seen.lock().unwrap().is_empty(), "opening a frame costs no provider call");
    let reply: Value = serde_json::from_str(&body).unwrap();
    let message = reply["choices"][0]["message"].clone();
    assert_eq!(reply["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(message["tool_calls"][0]["function"]["name"], "setun_push_frame");
    // The client runs the tool and comes back: now the model is called, inside the frame.
    let id = message["tool_calls"][0]["id"].clone();
    messages.push(message);
    messages.push(json!({"role":"tool","tool_call_id":id,"content":"{\"frame\":\"opened\"}"}));
    let (status, body) = post(&url, &json!({"model":"m","messages":messages,"tools":tools}));
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("all done"), "{body}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].to_string().contains("Setun runs all work in frames"), "{}", seen[0]);
}

/// A fake Anthropic Messages upstream: answers with an event stream and
/// records the headers and body of each request.
fn fake_anthropic(reply: Value) -> (String, Arc<Mutex<Vec<(String, Value)>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/v1/messages", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut length, mut headers) = (0, String::new());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                headers.push_str(&line.to_ascii_lowercase());
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock().unwrap().push((headers, serde_json::from_slice(&body).unwrap()));
            let events = setun::harness::anthropic::stream(&reply, "claude-x", 21, 4);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap();
            stream.write_all(&events).unwrap();
        }
    });
    (url, seen)
}

fn claude_request(stream: bool) -> Value {
    json!({"model":"claude-x","max_tokens":512,"stream":stream,"metadata":{"user_id":"session-1"},
        "thinking":{"type":"enabled","budget_tokens":2000},
        "system":[{"type":"text","text":"You are Claude Code."},{"type":"text","text":"Be brief.","cache_control":{"type":"ephemeral"}}],
        "messages":[
            {"role":"user","content":[{"type":"text","text":"what is in .env?"}]},
            {"role":"assistant","content":[{"type":"thinking","thinking":"look","signature":"sig"},{"type":"tool_use","id":"toolu_01","name":"Bash","input":{"command":"cat .env"}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_01","content":"TOKEN=s3cr3t-value-0123456789abcdef"}]}],
        "tools":[{"name":"Bash","description":"run a command","input_schema":{"type":"object","properties":{"command":{"type":"string"}}}}]})
}

fn post_as(url: &str, headers: &[(&str, &str)], body: &Value) -> (u16, String) {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let mut request = agent.post(url).set("content-type", "application/json");
    for (name, value) in headers {
        request = request.set(name, value);
    }
    match request.send_string(&body.to_string()) {
        Ok(response) => (response.status(), response.into_string().unwrap()),
        Err(ureq::Error::Status(status, response)) => (status, response.into_string().unwrap()),
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn claude_code_reaches_anthropic_with_its_own_login_and_a_projected_request() {
    let dir = workspace("claude-login");
    std::fs::write(dir.join(".setun/secrets"), "TOKEN=s3cr3t-value-0123456789abcdef\n").unwrap();
    let (upstream, seen) = fake_anthropic(json!({"role":"assistant","content":"It holds a token.","tool_calls":[{"id":"toolu_02","type":"function","function":{"name":"Bash","arguments":"{\"command\":\"ls\"}"}}]}));
    // No model and no key: each request keeps its model, and the client's credentials are used.
    let options = Options { upstream, key_env: setun::harness::anthropic::LOGIN.into(), ..Options::default() };
    let server = Server::bind(&dir, options, 0, None).unwrap();
    let serving = server.clone();
    std::thread::spawn(move || serving.serve().unwrap());
    let login = [("authorization", "Bearer claude-login-token"), ("anthropic-beta", "oauth-test"), ("anthropic-version", "2023-06-01")];
    let (status, body) = post_as(&format!("{}/v1/messages", server.url()), &login, &claude_request(true));
    assert_eq!(status, 200, "{body}");
    assert!(body.starts_with("event: message_start\n"), "{body}");
    assert!(body.contains("\"type\":\"tool_use\"") && body.contains("\"stop_reason\":\"tool_use\"") && body.contains("event: message_stop"), "{body}");
    assert!(body.contains("It holds a token."));
    let (headers, sent) = seen.lock().unwrap()[0].clone();
    assert!(headers.contains("authorization: bearer claude-login-token"), "the login goes upstream: {headers}");
    assert!(headers.contains("anthropic-beta: oauth-test"));
    assert!(!headers.contains("x-api-key"));
    assert!(!sent.to_string().contains("s3cr3t-value"), "the secret reached the provider: {sent}");
    assert_eq!(sent["model"], "claude-x");
    assert_eq!(sent["system"], claude_request(true)["system"], "the client's system prompt is sent as written");
    assert_eq!(sent["tools"][0]["name"], "Bash");
    assert_eq!(sent["stream"], true);
    assert!(sent["thinking"].is_null());
    assert_eq!(sent["messages"][1]["content"][0]["type"], "tool_use");
    assert_eq!(sent["messages"][2]["content"][0]["type"], "tool_result");
    let (status, body) = post_as(&format!("{}/v1/messages/count_tokens", server.url()), &login, &claude_request(false));
    assert_eq!(status, 200);
    assert!(serde_json::from_str::<Value>(&body).unwrap()["input_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn an_anthropic_key_of_the_daemon_replaces_the_clients_credentials() {
    let dir = workspace("claude-key");
    let (upstream, seen) = fake_anthropic(json!({"role":"assistant","content":"done"}));
    let options = Options { upstream, model: Some("claude-y".into()), ..Options::default() };
    let server = Server::bind(&dir, options, 0, Some("sk-ant-daemon".into())).unwrap();
    let serving = server.clone();
    std::thread::spawn(move || serving.serve().unwrap());
    let (status, body) = post_as(&format!("{}/v1/messages", server.url()), &[("authorization", "Bearer setun")], &claude_request(false));
    assert_eq!(status, 200, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reply["type"], "message");
    assert_eq!(reply["content"][0]["text"], "done");
    assert_eq!(reply["stop_reason"], "end_turn");
    assert_eq!(reply["usage"]["input_tokens"], 21);
    let (headers, sent) = seen.lock().unwrap()[0].clone();
    assert!(headers.contains("x-api-key: sk-ant-daemon"));
    assert!(!headers.contains("authorization"), "{headers}");
    assert_eq!(sent["model"], "claude-y");
    // A chat-completions client can use the same Anthropic upstream.
    let chat = json!({"model":"m","messages":[{"role":"system","content":"s"},{"role":"user","content":"hi"}],"tools":tools()});
    let (status, body) = post(&format!("{}/v1/chat/completions", server.url()), &chat);
    assert_eq!(status, 200, "{body}");
    let sent = seen.lock().unwrap()[1].1.clone();
    assert_eq!(sent["system"][0]["text"], "s");
    assert_eq!(sent["tools"][0]["input_schema"]["type"], "object");
}

#[test]
fn claude_code_works_over_a_chat_completions_upstream() {
    let dir = workspace("claude-chat");
    let (upstream, seen) = fake_upstream(vec![json!({"role":"assistant","content":"two files"})]);
    let server = start(&dir, &upstream);
    let (status, body) = post_as(&format!("{}/v1/messages", server.url()), &[("authorization", "Bearer setun")], &claude_request(false));
    assert_eq!(status, 200, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reply["content"][0]["text"], "two files");
    assert_eq!(reply["model"], "test-model");
    let sent = seen.lock().unwrap()[0].clone();
    assert_eq!(sent["messages"][0]["role"], "system");
    assert_eq!(sent["tools"][0]["function"]["name"], "Bash");
    assert!(!sent.to_string().contains("claude-login-token"));
}
