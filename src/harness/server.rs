//! Loopback daemon for harnesses: `/v1/chat/completions`, Anthropic's
//! `/v1/messages` and Gemini's `generateContent` (model gateways) and `/mcp`
//! (Setun's tools). It owns
//! a Codex-mode core and calls only that core's public interface.
use super::{anthropic, chat, gemini};
use crate::codex::gateway::{Handle, spawn_core};
use crate::codex::{Options, mcp, translate};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const MAX_BODY: usize = 64 * 1024 * 1024;
const MAX_RESPONSE: usize = 32 * 1024 * 1024;
pub const HAND_OVER_RETRY: &str = "[Setun: that response was discarded. This frame is over its size limit: call return_frame alone now, with summary, evidence and unresolved.]";

pub struct Server {
    listener: TcpListener,
    pub port: u16,
    pub workspace: std::path::PathBuf,
    pub options: Options,
    handle: Handle,
    key: Option<String>,
    pub shutdown: Arc<AtomicBool>,
    clients: Mutex<Vec<i32>>,
    active: AtomicUsize,
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}
impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

fn read_request(stream: &TcpStream) -> Result<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().context("empty request")?.to_string();
    let target = parts.next().context("request has no path")?;
    let path = target.split('?').next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
        if headers.len() > 200 {
            bail!("too many headers");
        }
    }
    let mut request = Request { method, path, headers, body: Vec::new() };
    if request.header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size)?;
            let size = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16).context("bad chunk size")?;
            if size == 0 {
                break;
            }
            if request.body.len() + size > MAX_BODY {
                bail!("request body too large");
            }
            let start = request.body.len();
            request.body.resize(start + size, 0);
            reader.read_exact(&mut request.body[start..])?;
            let mut end = [0u8; 2];
            reader.read_exact(&mut end)?;
        }
    } else {
        let length: usize = request.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        if length > MAX_BODY {
            bail!("request body too large");
        }
        request.body.resize(length, 0);
        reader.read_exact(&mut request.body)?;
    }
    Ok(request)
}

fn respond(stream: &mut TcpStream, status: u16, value: &Value) -> Result<()> {
    let body = value.to_string();
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    stream.write_all(format!("HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    Ok(())
}

/// One upstream chat-completions call with retry on transient failures.
/// Error text never contains the key; remote bodies are clipped.
fn upstream(url: &str, key: Option<&str>, body: &[u8]) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(300)).build();
    let mut attempt: u32 = 0;
    loop {
        let mut request = agent.post(url).set("content-type", "application/json").set("accept", "application/json");
        if let Some(key) = key {
            request = request.set("Authorization", &format!("Bearer {key}"));
        }
        let (transient, text) = match request.send_bytes(body) {
            Ok(response) => {
                let mut bytes = Vec::new();
                response
                    .into_reader()
                    .take(MAX_RESPONSE as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "upstream read failed".to_string())?;
                if bytes.len() > MAX_RESPONSE {
                    return Err("upstream response exceeds cap".into());
                }
                return serde_json::from_slice(&bytes).map_err(|_| "upstream returned malformed JSON".to_string());
            }
            Err(ureq::Error::Status(status, response)) => {
                let mut text = String::new();
                let _ = response.into_reader().take(2000).read_to_string(&mut text);
                (status == 408 || status == 429 || status >= 500, format!("upstream HTTP {status}: {text}"))
            }
            Err(other) => (attempt < 3, format!("upstream transport error: {other}")),
        };
        attempt += 1;
        if !transient || attempt >= 6 {
            return Err(text);
        }
        std::thread::sleep(Duration::from_millis((1500u64 << (attempt - 1).min(5)).min(30_000)));
    }
}

/// One Messages call to an Anthropic upstream, answered in chat-completions
/// shape. The request is streamed and read to its end, so a long answer does
/// not run into a response timeout. Error text never contains a credential.
fn upstream_anthropic(url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(300)).build();
    let mut attempt: u32 = 0;
    loop {
        let mut request = agent.post(url).set("content-type", "application/json").set("accept", "text/event-stream");
        for (name, value) in headers {
            request = request.set(name, value);
        }
        let (transient, text) = match request.send_bytes(body) {
            Ok(response) => return anthropic::collect(BufReader::new(response.into_reader()), MAX_RESPONSE),
            Err(ureq::Error::Status(status, response)) => {
                let mut text = String::new();
                let _ = response.into_reader().take(2000).read_to_string(&mut text);
                (status == 408 || status >= 500, format!("upstream HTTP {status}: {text}"))
            }
            Err(other) => (attempt < 3, format!("upstream transport error: {other}")),
        };
        attempt += 1;
        if !transient || attempt >= 6 {
            return Err(text);
        }
        std::thread::sleep(Duration::from_millis((1500u64 << (attempt - 1).min(5)).min(30_000)));
    }
}

impl Server {
    pub fn bind(workspace: &std::path::Path, options: Options, port: u16, key: Option<String>) -> Result<Arc<Self>> {
        let workspace = workspace.canonicalize().context("workspace must already exist")?;
        let handle = spawn_core(&workspace, options.clone())?;
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        Ok(Arc::new(Self {
            listener,
            port,
            workspace,
            options,
            handle,
            key,
            shutdown: Arc::new(AtomicBool::new(false)),
            clients: Mutex::new(Vec::new()),
            active: AtomicUsize::new(0),
        }))
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Accept loop; returns after `/shutdown` or once every attached client has exited.
    pub fn serve(self: &Arc<Self>) -> Result<()> {
        self.listener.set_nonblocking(true)?;
        let mut last_check = std::time::Instant::now();
        while !self.shutdown.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let server = Arc::clone(self);
                    std::thread::spawn(move || {
                        server.active.fetch_add(1, Ordering::Relaxed);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
                        if let Err(error) = server.connection(stream) {
                            eprintln!("harnessd: connection error: {error:#}");
                        }
                        server.active.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(15)),
                Err(error) => return Err(error.into()),
            }
            if last_check.elapsed() > Duration::from_secs(5) {
                last_check = std::time::Instant::now();
                let mut clients = self.clients.lock().unwrap();
                if !clients.is_empty() {
                    clients.retain(|pid| unsafe { libc::kill(*pid, 0) } == 0);
                    if clients.is_empty() && self.active.load(Ordering::Relaxed) == 0 {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    fn connection(&self, mut stream: TcpStream) -> Result<()> {
        let request = read_request(&stream)?;
        // Loopback only, and never a browser: refuse foreign Host or any Origin.
        let host = request.header("host").unwrap_or("");
        let host = host.rsplit_once(':').map_or(host, |(name, _)| name);
        if !["127.0.0.1", "localhost", "[::1]"].contains(&host) || request.header("origin").is_some() {
            return respond(&mut stream, 403, &json!({"error":{"message":"loopback clients only"}}));
        }
        let path = request.path.trim_end_matches('/');
        match (request.method.as_str(), path) {
            ("GET", "/health") => respond(
                &mut stream,
                200,
                &json!({"ok":true,"pid":std::process::id(),"workspace":self.workspace,"options":self.options.public()}),
            ),
            ("GET", "/v1/models" | "/models") => {
                let model = self.options.model.clone().unwrap_or_else(|| "setun".into());
                respond(&mut stream, 200, &json!({"object":"list","data":[{"id":model,"object":"model","owned_by":"setun"}]}))
            }
            ("POST", "/shutdown") => {
                self.shutdown.store(true, Ordering::Relaxed);
                respond(&mut stream, 200, &json!({"ok":true}))
            }
            ("POST", "/attach") => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                if let Some(pid) = body["pid"].as_i64().filter(|p| *p > 1) {
                    self.clients.lock().unwrap().push(pid as i32);
                }
                respond(&mut stream, 200, &json!({"ok":true}))
            }
            ("POST", "/tree") => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                match self.handle.call(move |core| core.tree(body["session"].as_str()))? {
                    Ok(value) => respond(&mut stream, 200, &value),
                    Err(error) => respond(&mut stream, 400, &json!({"error":format!("{error:#}")})),
                }
            }
            ("POST", "/v1/chat/completions" | "/chat/completions") => self.chat(&mut stream, &request),
            ("POST", "/v1/messages") => self.messages(&mut stream, &request),
            ("POST", "/v1/messages/count_tokens") => respond(&mut stream, 200, &json!({"input_tokens":request.body.len() / 4})),
            ("POST", "/mcp") => {
                let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
                    return respond(&mut stream, 400, &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}));
                };
                match mcp::handle(&self.handle, &self.options, &body) {
                    Some(reply) => respond(&mut stream, 200, &reply),
                    None => {
                        stream.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                        Ok(())
                    }
                }
            }
            ("POST", path) if gemini::route(path).is_some() => {
                let (model, method) = gemini::route(path).unwrap_or_default();
                self.gemini(&mut stream, &request, model, method)
            }
            // Hermes checks the content type of an MCP URL before connecting.
            ("HEAD" | "GET", "/mcp") => {
                stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Type: application/json\r\nAllow: POST\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                Ok(())
            }
            _ => respond(&mut stream, 404, &json!({"error":{"message":"unknown path"}})),
        }
    }

    /// The same projection, masking and guard as for Codex, for one
    /// chat-completions request. The guard reads the model's answer here,
    /// because these clients have no pre-tool hook Setun could rely on: a
    /// blocked call never reaches the client. `streaming` means the response
    /// headers are already sent and keep-alive comments may be written. `client`
    /// is the request of a Messages client, for an Anthropic upstream.
    fn run(&self, stream: &mut TcpStream, session: &str, req: &Value, streaming: bool, client: Option<Arc<anthropic::Client>>) -> Result<Result<(Value, u64, u64), String>> {
        let model = req["model"].as_str().unwrap_or("setun").to_string();
        let prepared = {
            let session = session.to_string();
            let translated = chat::to_responses(req);
            match self.handle.call(move |core| core.prepare(&session, &translated))? {
                Ok(prepared) => prepared,
                Err(error) => return Ok(Err(format!("{error:#}"))),
            }
        };
        if let Some(message) = prepared.synthetic.clone() {
            // The daemon's own push_frame: no provider call, the client runs the tool.
            let for_log = (session.to_string(), message.clone());
            if let Err(error) = self.handle.call(move |core| core.record(&for_log.0, &for_log.1, 0, 0, &json!("tool_calls")))? {
                eprintln!("harnessd: event log error: {error:#}");
            }
            return Ok(Ok((message, 0, 0)));
        }
        let mut body = prepared.body;
        // Sampling settings the client chose pass through unchanged.
        for key in ["temperature", "top_p", "reasoning_effort", "seed", "stop"] {
            if !req[key].is_null() && body[key].is_null() {
                body[key] = req[key].clone();
            }
        }
        // Opt-in local debugging only; this is the masked request.
        crate::control::debug_log("upstream_request", body.clone());
        let mut denials = 0;
        let mut hand_over_retries = 0;
        let outcome: Result<(Value, u64, u64, Value), String> = loop {
            let (tx, rx) = mpsc::channel();
            let key = self.key.clone();
            if let Some(url) = anthropic::native(&self.options.upstream) {
                let bytes = serde_json::to_vec(&anthropic::request(&body, client.as_deref()))?;
                let headers = anthropic::headers(key.as_deref(), client.as_deref());
                std::thread::spawn(move || {
                    let _ = tx.send(upstream_anthropic(&url, &headers, &bytes));
                });
            } else {
                let bytes = serde_json::to_vec(&body)?;
                let url = self.options.upstream.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(upstream(&url, key.as_deref(), &bytes));
                });
            }
            let result = loop {
                match rx.recv_timeout(Duration::from_secs(15)) {
                    Ok(result) => break result,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if streaming {
                            stream.write_all(b": keepalive\n\n")?;
                            stream.flush()?;
                        }
                    }
                    Err(_) => break Err("upstream worker stopped".to_string()),
                }
            };
            let response = match result {
                Ok(response) => response,
                Err(error) => break Err(error),
            };
            let Some(choice) = response["choices"].as_array().and_then(|c| c.first()) else {
                break Err("upstream response has no choice".to_string());
            };
            let masked = translate::normalize_assistant(&choice["message"]);
            let mut message = masked.clone();
            if let Some(table) = &prepared.restore {
                // Text gets the values back; a tool call only if its input stays on this machine.
                if let Some(text) = message["content"].as_str() {
                    message["content"] = json!(table.show(text));
                }
                for call in message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
                    let name = call["function"]["name"].as_str().unwrap_or("").to_string();
                    if let Some(arguments) = call["function"]["arguments"].as_str() {
                        call["function"]["arguments"] = json!(table.show_call(&name, arguments, prepared.tainted));
                    }
                }
            }
            let prompt = response["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
            let completion = response["usage"]["completion_tokens"].as_u64().unwrap_or(0);
            let calls = message["tool_calls"].as_array().cloned().unwrap_or_default();
            if let Some(tool) = &prepared.hand_over
                && !(calls.len() == 1 && calls[0]["function"]["name"] == tool.as_str())
                && hand_over_retries < 2
            {
                // Asked to hand over, the model did something else: ask again.
                hand_over_retries += 1;
                if let Some(messages) = body["messages"].as_array_mut() {
                    messages.push(json!({"role":"user","content":HAND_OVER_RETRY}));
                }
                continue;
            }
            let mut denied: Option<(String, String)> = None;
            for call in &calls {
                let input: Value = serde_json::from_str(call["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or(Value::Null);
                let payload = json!({"session_id":session,"model":model.clone(),"tool_name":call["function"]["name"],"tool_use_id":call["id"],"tool_input":input});
                let verdict = self.handle.call(move |core| core.hook("PreToolUse", &payload))?.unwrap_or(Value::Null);
                if verdict["hookSpecificOutput"]["permissionDecision"] == "deny" {
                    let reason = verdict["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap_or("blocked").to_string();
                    denied = Some((call["id"].as_str().unwrap_or("").to_string(), reason));
                    break;
                }
            }
            if let Some((call_id, reason)) = denied {
                denials += 1;
                if denials > 2 {
                    break Ok((json!({"role":"assistant","content":reason}), prompt, completion, json!("stop")));
                }
                // The client never sees the call: the model is told and asked again.
                if let Some(messages) = body["messages"].as_array_mut() {
                    messages.push(masked.clone());
                    for call in &calls {
                        let this = call["id"].as_str().unwrap_or("");
                        let content = if this == call_id { reason.clone() } else { "Not run: another call in the same response was blocked.".to_string() };
                        messages.push(json!({"role":"tool","tool_call_id":this,"content":content}));
                    }
                }
                continue;
            }
            if calls.is_empty() && message["content"].as_str().unwrap_or("").is_empty() {
                message["content"] = json!("(The model produced no answer.)");
            }
            break Ok((message, prompt, completion, choice["finish_reason"].clone()));
        };
        match outcome {
            Ok((message, prompt, completion, finish)) => {
                let for_log = (session.to_string(), message.clone());
                if let Err(error) = self.handle.call(move |core| core.record(&for_log.0, &for_log.1, prompt, completion, &finish))? {
                    eprintln!("harnessd: event log error: {error:#}");
                }
                Ok(Ok((message, prompt, completion)))
            }
            Err(error) => {
                let for_log = (session.to_string(), error.clone());
                let _ = self.handle.call(move |core| core.record_error(&for_log.0, &for_log.1))?;
                eprintln!("harnessd: {error}");
                Ok(Err(error))
            }
        }
    }

    const SSE: &'static [u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";

    fn chat(&self, stream: &mut TcpStream, request: &Request) -> Result<()> {
        let Ok(req) = serde_json::from_slice::<Value>(&request.body) else {
            return respond(stream, 400, &json!({"error":{"message":"request body is not JSON"}}));
        };
        let session = chat::session_id(&request.headers, &req);
        let streaming = req["stream"] == true;
        let model = req["model"].as_str().unwrap_or("setun").to_string();
        let id = format!("chatcmpl-{}", crate::control::id());
        if streaming {
            stream.write_all(Self::SSE)?;
            stream.flush()?;
        }
        match self.run(stream, &session, &req, streaming, None)? {
            Ok((message, prompt, completion)) if streaming => stream.write_all(&chat::stream(&id, &model, &message, prompt, completion))?,
            Ok((message, prompt, completion)) => return respond(stream, 200, &chat::completion(&id, &model, &message, prompt, completion)),
            Err(error) => {
                let failure = json!({"error":{"message":format!("setun gateway: {error}"),"type":"upstream_error"}});
                if !streaming {
                    return respond(stream, 502, &failure);
                }
                stream.write_all(format!("data: {failure}\n\ndata: [DONE]\n\n").as_bytes())?;
            }
        }
        stream.flush()?;
        Ok(())
    }

    /// Anthropic's Messages API, for Claude Code. With an Anthropic upstream
    /// and no key of the daemon's own, the client's credentials go upstream
    /// with the projected request.
    fn messages(&self, stream: &mut TcpStream, request: &Request) -> Result<()> {
        let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
            return respond(stream, 400, &anthropic::error("request body is not JSON"));
        };
        let req = anthropic::to_chat(&body);
        let session = anthropic::session_id(&request.headers, &body, &req);
        let streaming = body["stream"] == true;
        let model = self.options.model.clone().unwrap_or_else(|| body["model"].as_str().unwrap_or("setun").to_string());
        let client = Arc::new(anthropic::Client { headers: request.headers.clone(), request: body });
        if streaming {
            stream.write_all(Self::SSE)?;
            stream.flush()?;
        }
        match self.run(stream, &session, &req, streaming, Some(client))? {
            Ok((message, prompt, completion)) if streaming => stream.write_all(&anthropic::stream(&message, &model, prompt, completion))?,
            Ok((message, prompt, completion)) => return respond(stream, 200, &anthropic::response(&message, &model, prompt, completion)),
            Err(error) => {
                let failure = anthropic::error(&format!("setun gateway: {error}"));
                if !streaming {
                    return respond(stream, 502, &failure);
                }
                stream.write_all(format!("event: error\ndata: {failure}\n\n").as_bytes())?;
            }
        }
        stream.flush()?;
        Ok(())
    }

    /// Gemini's `generateContent` API, for clients that speak nothing else.
    fn gemini(&self, stream: &mut TcpStream, request: &Request, model: &str, method: &str) -> Result<()> {
        let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
            return respond(stream, 400, &json!({"error":{"code":400,"message":"request body is not JSON","status":"INVALID_ARGUMENT"}}));
        };
        if method == "countTokens" {
            return respond(stream, 200, &json!({"totalTokens":request.body.len() / 4}));
        }
        let streaming = method == "streamGenerateContent";
        if !streaming && method != "generateContent" {
            return respond(stream, 404, &json!({"error":{"code":404,"message":"unknown method","status":"NOT_FOUND"}}));
        }
        let req = gemini::to_chat(&body, model);
        let session = chat::session_id(&request.headers, &req);
        if streaming {
            stream.write_all(Self::SSE)?;
            stream.flush()?;
        }
        match self.run(stream, &session, &req, streaming, None)? {
            Ok((message, prompt, completion)) => {
                let reply = gemini::response(&message, model, prompt, completion);
                if !streaming {
                    return respond(stream, 200, &reply);
                }
                stream.write_all(format!("data: {reply}\n\n").as_bytes())?;
            }
            Err(error) => {
                let failure = json!({"error":{"code":502,"message":format!("setun gateway: {error}"),"status":"UNAVAILABLE"}});
                if !streaming {
                    return respond(stream, 502, &failure);
                }
                stream.write_all(format!("data: {failure}\n\n").as_bytes())?;
            }
        }
        stream.flush()?;
        Ok(())
    }
}
