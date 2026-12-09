//! Loopback HTTP daemon for Codex mode: `/v1/responses` (model gateway),
//! `/mcp` (tools) and `/hook/<event>`. One thread owns the store; connection
//! threads talk to it through a job channel and make the upstream calls themselves.
use super::session::Core;
use super::{Options, mcp, seal, translate};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const MAX_BODY: usize = 64 * 1024 * 1024;
const TRUNCATION_NOTE: &str = "(Harness note, not a new request: your previous response spent the entire output budget on reasoning and produced no answer or tool call, so it was discarded. Think briefly, then act immediately with one tool call or a short answer.)";
const TEXT_CALL_NOTE: &str = "(Harness note, not a new request: your previous response wrote a tool call as plain text, so nothing was executed and it was discarded. If you mean to call a tool, issue a real tool call; otherwise answer in prose.)";

type Job = Box<dyn FnOnce(&mut Core) + Send>;

/// Channel to the thread that owns the store.
#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Job>,
}
impl Handle {
    pub fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Core) -> T + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Box::new(move |core| {
                let _ = tx.send(f(core));
            }))
            .map_err(|_| anyhow!("store thread stopped"))?;
        rx.recv().map_err(|_| anyhow!("store thread stopped"))
    }
}

/// Open the workspace store on its own thread. Fails if another Setun process holds it.
pub fn spawn_core(workspace: &std::path::Path, options: Options) -> Result<Handle> {
    let (tx, rx) = mpsc::channel::<Job>();
    let (ready_tx, ready_rx) = mpsc::channel();
    let workspace = workspace.to_path_buf();
    std::thread::spawn(move || match Core::open(&workspace, options) {
        Ok(mut core) => {
            let _ = ready_tx.send(Ok(()));
            for job in rx {
                job(&mut core);
            }
        }
        Err(error) => {
            let _ = ready_tx.send(Err(error));
        }
    });
    ready_rx
        .recv()
        .map_err(|_| anyhow!("store thread failed to start"))??;
    Ok(Handle { tx })
}

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_request(stream: &TcpStream) -> Result<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().context("empty request")?.to_string();
    let target = parts.next().context("missing request target")?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (path, query) = (path.to_string(), query.to_string());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        ensure!(reader.read_line(&mut line)? > 0, "truncated headers");
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        ensure!(headers.len() < 128, "too many headers");
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let find = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let mut body = Vec::new();
    if find("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size)?;
            let size = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16)
                .context("bad chunk size")?;
            ensure!(body.len() + size <= MAX_BODY, "request body too large");
            if size == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf)?;
        }
    } else if let Some(length) = find("content-length") {
        let length: usize = length.parse().context("bad content-length")?;
        ensure!(length <= MAX_BODY, "request body too large");
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    }
    Ok(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        415 => "Unsupported Media Type",
        503 => "Service Unavailable",
        _ => "Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn respond_json(stream: &mut TcpStream, status: u16, value: &Value) -> Result<()> {
    respond(
        stream,
        status,
        "application/json",
        value.to_string().as_bytes(),
    )
}

/// One upstream chat-completions call with retry on transient failures.
/// Error text never contains the key; remote bodies are clipped.
fn upstream(url: &str, key: Option<&str>, body: &[u8]) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(300))
        .build();
    let mut attempt: u32 = 0;
    loop {
        let mut request = agent
            .post(url)
            .set("content-type", "application/json")
            .set("accept", "application/json");
        if let Some(key) = key {
            request = request.set("Authorization", &format!("Bearer {key}"));
        }
        let (transient, text) = match request.send_bytes(body) {
            Ok(response) => {
                let mut bytes = Vec::new();
                response
                    .into_reader()
                    .take(crate::provider::MAX_RESPONSE as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "upstream read failed".to_string())?;
                if bytes.len() > crate::provider::MAX_RESPONSE {
                    return Err("upstream response exceeds cap".into());
                }
                return serde_json::from_slice(&bytes)
                    .map_err(|_| "upstream returned malformed JSON".to_string());
            }
            Err(ureq::Error::Status(status, response)) => {
                let mut text = String::new();
                let _ = response.into_reader().take(2000).read_to_string(&mut text);
                (
                    status == 408 || status == 429 || status >= 500,
                    format!("upstream HTTP {status}: {text}"),
                )
            }
            Err(other) => (attempt < 3, format!("upstream transport error: {other}")),
        };
        attempt += 1;
        if !transient || attempt >= 6 {
            return Err(text);
        }
        std::thread::sleep(Duration::from_millis(
            (1500u64 << (attempt - 1).min(5)).min(30_000),
        ));
    }
}

/// A tool call the model typed as prose instead of issuing it.
fn text_tool_call(text: &str, tool_names: &[String]) -> bool {
    let text = text.trim_start();
    if text.starts_with("[TOOL_CALLS]") {
        return true;
    }
    tool_names.iter().any(|name| {
        let bare = name.rsplit("__").next().unwrap_or(name);
        [name.as_str(), bare].iter().any(|candidate| {
            text.strip_prefix(candidate)
                .is_some_and(|rest| rest.trim_start().starts_with(['{', '(', '[']))
        })
    })
}

pub struct Daemon {
    pub listener: TcpListener,
    pub port: u16,
    pub handle: Handle,
    pub options: Options,
    pub workspace: std::path::PathBuf,
    key: Option<String>,
    pub shutdown: Arc<AtomicBool>,
    /// PIDs of launchers that attached; the daemon exits once all are gone.
    pub clients: Arc<Mutex<Vec<i32>>>,
    pub active: Arc<std::sync::atomic::AtomicUsize>,
}

impl Daemon {
    pub fn bind(
        workspace: &std::path::Path,
        options: Options,
        port: u16,
        key: Option<String>,
    ) -> Result<Arc<Self>> {
        let workspace = workspace
            .canonicalize()
            .context("workspace must already exist")?;
        let handle = spawn_core(&workspace, options.clone())?;
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        Ok(Arc::new(Self {
            listener,
            port,
            handle,
            options,
            workspace,
            key,
            shutdown: Arc::new(AtomicBool::new(false)),
            clients: Arc::new(Mutex::new(Vec::new())),
            active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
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
                    let daemon = Arc::clone(self);
                    std::thread::spawn(move || {
                        daemon.active.fetch_add(1, Ordering::Relaxed);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
                        if let Err(error) = daemon.connection(stream) {
                            eprintln!("codexd: connection error: {error:#}");
                        }
                        daemon.active.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(error) => return Err(error.into()),
            }
            if last_check.elapsed() > Duration::from_secs(5) {
                last_check = std::time::Instant::now();
                let mut clients = self.clients.lock().unwrap();
                if !clients.is_empty() {
                    clients.retain(|pid| unsafe { libc::kill(*pid, 0) } == 0);
                    if clients.is_empty() && self.active.load(Ordering::Relaxed) == 0 {
                        self.shutdown.store(true, Ordering::Relaxed);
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
        if !["127.0.0.1", "localhost", "[::1]"].contains(&host) || request.header("origin").is_some()
        {
            return respond_json(
                &mut stream,
                403,
                &json!({"error":{"message":"loopback clients only"}}),
            );
        }
        if request
            .header("content-encoding")
            .is_some_and(|v| !v.eq_ignore_ascii_case("identity"))
        {
            return respond_json(
                &mut stream,
                415,
                &json!({"error":{"message":"compressed request bodies are not supported; set enable_request_compression = false under [features] in the setun profile"}}),
            );
        }
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/health") => respond_json(
                &mut stream,
                200,
                &json!({"ok":true,"pid":std::process::id(),"workspace":self.workspace,"options":self.options.public()}),
            ),
            ("GET", "/v1/models") => {
                if self.options.native() {
                    let base = self.native_url(&request);
                    let base = base.strip_suffix("/responses").unwrap_or(&base);
                    let mut url = format!("{base}/models");
                    if !request.query.is_empty() {
                        url = format!("{url}?{}", request.query);
                    }
                    let agent = ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(20)).build();
                    if let Ok(response) = forwarded(agent.get(&url), &request).call() {
                        let mut bytes = Vec::new();
                        if response.into_reader().take(MAX_BODY as u64).read_to_end(&mut bytes).is_ok() {
                            return respond(&mut stream, 200, "application/json", &bytes);
                        }
                    }
                }
                respond_json(&mut stream, 200, &json!({"object":"list","data":[]}))
            }
            ("POST", "/shutdown") => {
                self.shutdown.store(true, Ordering::Relaxed);
                respond_json(&mut stream, 200, &json!({"ok":true}))
            }
            ("POST", "/attach") => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let mut clients = self.clients.lock().unwrap();
                // Decided under the same lock as the exit check, so a launcher never
                // attaches to a daemon that has already chosen to stop.
                if self.shutdown.load(Ordering::Relaxed) {
                    return respond_json(&mut stream, 503, &json!({"ok":false}));
                }
                if let Some(pid) = body["pid"].as_i64().filter(|p| *p > 1) {
                    clients.push(pid as i32);
                }
                drop(clients);
                respond_json(&mut stream, 200, &json!({"ok":true}))
            }
            ("POST", "/tree" | "/trim") => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let trim = request.path == "/trim";
                let result = self.handle.call(move |core| {
                    let session = body["session"].as_str();
                    if trim {
                        let frames: Vec<String> = body["frames"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|f| f.as_str().map(str::to_owned))
                            .collect();
                        core.trim(session, &frames)
                    } else {
                        core.tree(session)
                    }
                })?;
                match result {
                    Ok(value) => respond_json(&mut stream, 200, &value),
                    Err(error) => respond_json(
                        &mut stream,
                        400,
                        &json!({"error":format!("{error:#}")}),
                    ),
                }
            }
            ("POST", "/v1/responses") => self.responses(&mut stream, &request),
            ("POST", "/mcp") => {
                let body: Value = match serde_json::from_slice(&request.body) {
                    Ok(body) => body,
                    Err(_) => {
                        return respond_json(
                            &mut stream,
                            400,
                            &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}),
                        );
                    }
                };
                match mcp::handle(&self.handle, &self.options, &body) {
                    Some(reply) => respond_json(&mut stream, 200, &reply),
                    None => respond(&mut stream, 202, "application/json", b""),
                }
            }
            (_, "/mcp") => respond(&mut stream, 405, "text/plain", b"POST only"),
            ("POST", path) if path.starts_with("/hook/") => {
                let event = path["/hook/".len()..].to_string();
                let payload: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let reply = self
                    .handle
                    .call(move |core| core.hook(&event, &payload))?
                    .unwrap_or_else(|error| {
                        eprintln!("codexd: hook error: {error:#}");
                        Value::Null
                    });
                respond_json(&mut stream, 200, &reply)
            }
            _ => respond_json(
                &mut stream,
                404,
                &json!({"error":{"message":"unknown path"}}),
            ),
        }
    }

    fn responses(&self, stream: &mut TcpStream, request: &Request) -> Result<()> {
        let req: Value = match serde_json::from_slice(&request.body) {
            Ok(req) => req,
            Err(_) => {
                return respond_json(
                    stream,
                    400,
                    &json!({"error":{"message":"request body is not JSON"}}),
                );
            }
        };
        let session = request
            .header("session-id")
            .or_else(|| request.header("thread-id"))
            .map(str::to_owned)
            .or_else(|| req["prompt_cache_key"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "default".to_string());
        let prepared = {
            let session = session.clone();
            match self.handle.call(move |core| core.prepare(&session, &req))? {
                Ok(prepared) => prepared,
                Err(error) => {
                    return respond_json(
                        stream,
                        500,
                        &json!({"error":{"message":format!("setun gateway: {error:#}")}}),
                    );
                }
            }
        };
        // Opt-in local debugging only (SETUN_DEBUG_LOG); never enabled by default.
        // It records what the provider is sent, so protected values are masked.
        crate::control::debug_log("upstream_request", prepared.body.clone());
        if let Some(message) = prepared.synthetic.clone() {
            // The daemon's own push_frame: no provider call, Codex runs the tool.
            let response_id = format!("resp_{}", crate::control::id());
            let id = session.clone();
            let logged = message.clone();
            if let Err(error) = self.handle.call(move |core| core.record(&id, &logged, 0, 0, &json!("tool_calls")))? {
                eprintln!("codexd: event log error: {error:#}");
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
            stream.write_all(&translate::sse_created(&response_id))?;
            stream.write_all(&translate::sse_completed(&response_id, &message, &prepared.custom, &prepared.namespaced, 0, 0))?;
            stream.flush()?;
            return Ok(());
        }
        if self.options.native() {
            let restore = prepared.restore.clone().map(|table| Restorer::new(table, prepared.tainted));
            return self.responses_native(stream, request, &session, &prepared.body, restore);
        }
        let response_id = format!("resp_{}", crate::control::id());
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
        stream.write_all(&translate::sse_created(&response_id))?;
        stream.flush()?;

        let mut body = prepared.body;
        let mut hand_over_retries = 0;
        let outcome: Result<(Value, u64, u64, Value), String> = loop {
            let bytes = serde_json::to_vec(&body)?;
            let (tx, rx) = mpsc::channel();
            let url = self.options.upstream.clone();
            let key = self.key.clone();
            std::thread::spawn(move || {
                let _ = tx.send(upstream(&url, key.as_deref(), &bytes));
            });
            let result = loop {
                match rx.recv_timeout(Duration::from_secs(15)) {
                    Ok(result) => break result,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // Keeps Codex's idle-stream timer from firing on slow generations.
                        stream.write_all(b": keepalive\n\n")?;
                        stream.flush()?;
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
            let mut message = translate::normalize_assistant(&choice["message"]);
            if let Some(table) = &prepared.restore {
                // The model answered with tags: text gets the values
                // back, a tool call only if its input stays on this machine.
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
            if let Some(tool) = &prepared.hand_over
                && !message["tool_calls"].as_array().is_some_and(|calls| calls.len() == 1 && calls[0]["function"]["name"] == tool.as_str())
                && hand_over_retries < 2
            {
                // Asked to hand over, the model did something else: ask again.
                hand_over_retries += 1;
                if let Some(messages) = body["messages"].as_array_mut() {
                    messages.push(json!({"role":"user","content":crate::harness::server::HAND_OVER_RETRY}));
                }
                continue;
            }
            let has_calls = message["tool_calls"].is_array();
            let text = message["content"].as_str().unwrap_or("");
            let problem = if !has_calls && text.is_empty() {
                Some(("empty_response", TRUNCATION_NOTE))
            } else if !has_calls && text_tool_call(text, &prepared.tool_names) {
                Some(("text_typed_tool_call", TEXT_CALL_NOTE))
            } else {
                None
            };
            if let Some((reason, note)) = problem {
                let rejected = message.clone();
                let id = session.clone();
                let count = self
                    .handle
                    .call(move |core| core.reject(&id, reason, &rejected))?
                    .unwrap_or(u32::MAX);
                if count <= 2 {
                    if let Some(messages) = body["messages"].as_array_mut() {
                        messages.push(json!({"role":"user","content":note}));
                    }
                    continue;
                }
                if text.is_empty() {
                    let fallback = json!({"role":"assistant","content":"(The model produced no answer: it used its whole output budget twice. Nothing was changed by this response.)"});
                    break Ok((fallback, prompt, completion, choice["finish_reason"].clone()));
                }
            }
            break Ok((message, prompt, completion, choice["finish_reason"].clone()));
        };
        match outcome {
            Ok((message, prompt, completion, finish)) => {
                let id = session.clone();
                let logged = message.clone();
                if let Err(error) = self.handle.call(move |core| {
                    core.record(&id, &logged, prompt, completion, &finish)
                })? {
                    eprintln!("codexd: event log error: {error:#}");
                }
                stream.write_all(&translate::sse_completed(
                    &response_id,
                    &message,
                    &prepared.custom,
                    &prepared.namespaced,
                    prompt,
                    completion,
                ))?;
            }
            Err(error) => {
                let id = session.clone();
                let text = error.clone();
                let _ = self
                    .handle
                    .call(move |core| core.record_error(&id, &text))?;
                eprintln!("codexd: {error}");
                stream.write_all(&translate::sse_failed(&response_id, &error))?;
            }
        }
        stream.flush()?;
        Ok(())
    }
}

/// Headers Codex sent, minus the ones that describe this hop. Codex's own
/// credentials travel here; they are forwarded and never logged or stored.
fn forwarded(mut upstream: ureq::Request, request: &Request) -> ureq::Request {
    const HOP: [&str; 7] = ["host", "content-length", "connection", "transfer-encoding", "accept-encoding", "content-encoding", "origin"];
    for (name, value) in &request.headers {
        if !HOP.contains(&name.to_ascii_lowercase().as_str()) {
            upstream = upstream.set(name, value);
        }
    }
    upstream
}

impl Daemon {
    /// Where vanilla Codex would have sent this request: the ChatGPT backend for
    /// a ChatGPT login, the OpenAI API for an API key.
    fn native_url(&self, request: &Request) -> String {
        if self.options.upstream != "openai" {
            self.options.upstream.trim_end_matches('/').to_string()
        } else if request.header("chatgpt-account-id").is_some() {
            "https://chatgpt.com/backend-api/codex/responses".to_string()
        } else {
            "https://api.openai.com/v1/responses".to_string()
        }
    }

    /// Responses upstream: the projected request goes out with Codex's own
    /// headers and the event stream is piped back as it arrives.
    fn responses_native(&self, stream: &mut TcpStream, request: &Request, session: &str, body: &Value, mut restore: Option<Restorer>) -> Result<()> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(600))
            .build();
        let bytes = serde_json::to_vec(body)?;
        let fail = |text: String| {
            let id = session.to_string();
            eprintln!("codexd: {text}");
            let _ = self.handle.call(move |core| core.record_error(&id, &text));
        };
        let response = match forwarded(agent.post(&self.native_url(request)), request).send_bytes(&bytes) {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                // Passed through as is: Codex refreshes its login on 401 and retries.
                let mut text = Vec::new();
                let _ = response.into_reader().take(65536).read_to_end(&mut text);
                fail(format!("upstream HTTP {status}: {}", String::from_utf8_lossy(&text[..text.len().min(2000)])));
                return respond(stream, status, "application/json", &text);
            }
            Err(other) => {
                let text = format!("upstream transport error: {other}");
                fail(text.clone());
                return respond_json(stream, 502, &json!({"error":{"message":text}}));
            }
        };
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
        let mut reader = response.into_reader();
        let mut captured: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 16384];
        loop {
            let n = match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            // With no tags in play the stream is relayed byte for byte.
            let relayed = match restore.as_mut() {
                Some(restorer) => restorer.feed(&chunk[..n]),
                None => chunk[..n].to_vec(),
            };
            stream.write_all(&relayed)?;
            stream.flush()?;
            if captured.len() < crate::provider::MAX_RESPONSE {
                captured.extend_from_slice(&relayed);
            }
        }
        if let Some(rest) = restore.as_mut().map(Restorer::finish).filter(|rest| !rest.is_empty()) {
            stream.write_all(&rest)?;
            stream.flush()?;
            captured.extend_from_slice(&rest);
        }
        // Log what the model answered, read from the stream that was just relayed.
        let (mut items, mut usage, mut failed) = (Vec::new(), Value::Null, None);
        for line in String::from_utf8_lossy(&captured).lines() {
            let Some(data) = line.strip_prefix("data:") else { continue };
            let Ok(event) = serde_json::from_str::<Value>(data.trim()) else { continue };
            match event["type"].as_str() {
                Some("response.output_item.done") => items.push(event["item"].clone()),
                Some("response.completed") => usage = event["response"]["usage"].clone(),
                Some("response.failed" | "error") => failed = Some(clip(&event.to_string(), 2000)),
                _ => {}
            }
        }
        if let Some(text) = failed {
            fail(format!("upstream stream failed: {text}"));
            return Ok(());
        }
        let chat = translate::to_chat_mode(&json!({"input":items}), true);
        let mut message = json!({"role":"assistant","content":""});
        for m in chat.messages.iter().filter(|m| m["role"] == "assistant") {
            let text = format!("{}{}", message["content"].as_str().unwrap_or(""), m["content"].as_str().unwrap_or(""));
            message["content"] = json!(text);
            if let Some(calls) = m["tool_calls"].as_array() {
                let mut all = message["tool_calls"].as_array().cloned().unwrap_or_default();
                all.extend(calls.iter().cloned());
                message["tool_calls"] = json!(all);
            }
        }
        let id = session.to_string();
        let (prompt, completion) = (usage["input_tokens"].as_u64().unwrap_or(0), usage["output_tokens"].as_u64().unwrap_or(0));
        if let Err(error) = self.handle.call(move |core| core.record(&id, &message, prompt, completion, &Value::Null))? {
            eprintln!("codexd: event log error: {error:#}");
        }
        Ok(())
    }
}

/// Rewrites a Responses event stream on its way to Codex: tags in the
/// model's text become the real values again, and tool calls get them only
/// when their input stays on this machine. Reasoning is left as it is.
pub struct Restorer {
    table: Arc<seal::Codebook>,
    tainted: bool,
    /// Bytes of an event that has not ended yet.
    pending: Vec<u8>,
    /// One text stream per output text part.
    streams: std::collections::HashMap<String, seal::Unsealer>,
}

impl Restorer {
    pub fn new(table: Arc<seal::Codebook>, tainted: bool) -> Self {
        Restorer { table, tainted, pending: Vec::new(), streams: Default::default() }
    }

    /// Take upstream bytes; return the complete events they finish, rewritten.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let end = [&b"\n\n"[..], &b"\r\n\r\n"[..]]
                .iter()
                .filter_map(|mark| self.pending.windows(mark.len()).position(|w| w == *mark).map(|at| at + mark.len()))
                .min();
            let Some(end) = end else { break };
            let block: Vec<u8> = self.pending.drain(..end).collect();
            out.extend(self.block(&block));
        }
        out
    }

    /// Whatever is left when the upstream closes.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    fn block(&mut self, block: &[u8]) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(block) else {
            return block.to_vec();
        };
        let data: Vec<&str> = text.lines().filter_map(|line| line.strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
        let Ok(event) = serde_json::from_str::<Value>(&data.join("\n")) else {
            return block.to_vec();
        };
        let events = self.event(event.clone());
        if events.len() == 1 && events[0] == event {
            return block.to_vec();
        }
        let mut out = Vec::new();
        for event in events {
            out.extend_from_slice(format!("event: {}\ndata: {}\n\n", event["type"].as_str().unwrap_or("message"), event).as_bytes());
        }
        out
    }

    fn event(&mut self, mut event: Value) -> Vec<Value> {
        let key = format!("{}:{}", event["item_id"].as_str().unwrap_or(""), event["content_index"]);
        match event["type"].as_str().unwrap_or("") {
            "response.output_text.delta" => {
                let delta = self.streams.entry(key).or_default().feed(&self.table, event["delta"].as_str().unwrap_or(""));
                if delta.is_empty() {
                    // Held back: it may be the start of a tag.
                    return Vec::new();
                }
                event["delta"] = json!(delta);
            }
            "response.output_text.done" => {
                let held = self.streams.remove(&key).map(|mut s| s.drain()).unwrap_or_default();
                if let Some(text) = event["text"].as_str() {
                    event["text"] = json!(self.table.show(text));
                }
                if !held.is_empty() {
                    let mut delta = event.clone();
                    delta["type"] = json!("response.output_text.delta");
                    delta["delta"] = json!(held);
                    if let Some(map) = delta.as_object_mut() {
                        map.remove("text");
                    }
                    return vec![delta, event];
                }
            }
            "response.content_part.added" | "response.content_part.done" => {
                if let Some(text) = event["part"]["text"].as_str().filter(|_| event["part"]["type"] == "output_text") {
                    event["part"]["text"] = json!(self.table.show(text));
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                self.table.show_item(&mut event["item"], self.tainted);
            }
            "response.completed" | "response.incomplete" => {
                for item in event["response"]["output"].as_array_mut().into_iter().flatten() {
                    self.table.show_item(item, self.tainted);
                }
            }
            _ => {}
        }
        vec![event]
    }
}

fn clip(text: &str, cap: usize) -> String {
    let mut end = text.len().min(cap);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Minimal blocking HTTP client for the launcher and the hook command.
pub fn http(method: &str, url: &str, body: Option<&[u8]>, timeout: Duration) -> Result<Vec<u8>> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(timeout)
        .build();
    let request = agent.request(method, url);
    let response = match body {
        Some(body) => request
            .set("content-type", "application/json")
            .send_bytes(body),
        None => request.call(),
    };
    let response = match response {
        Ok(response) => response,
        Err(error) => bail!("{error}"),
    };
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}
