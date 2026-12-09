//! The single owner of a workspace's store while Codex mode is running.
//! Maps each Codex session onto a Setun session and records its events.
use super::{Options, frames, guard, project, seal, translate};
use crate::model::{Config, Limits, Policy, State};
use crate::runtime::Runtime;
use crate::store::hash;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Largest body kept inline in an event; bigger ones are stored as artifacts.
const INLINE_BYTES: usize = 2048;
/// Evidence text page size: must stay under the tool preview cap once JSON-escaped.
const PAGE_BYTES: usize = 6000;

struct Session {
    state: State,
    /// Number of Codex `input` items already written to the event log.
    logged_items: usize,
    /// Frame transitions already committed (`push:<id>` / `return:<id>`).
    frames_logged: BTreeSet<String>,
    /// Truncation / text-typed tool call retries of the current response.
    rejections: u32,
    /// Frame calls the MCP endpoint received that no history item accounts for
    /// yet. Models in code mode call tools from inside an `exec` script, so the
    /// frame call is not an item of its own.
    nested: std::collections::VecDeque<(String, Value)>,
    /// `exec` calls already checked for a frame call; each is checked once, at
    /// the first request after it ran.
    checked: BTreeSet<String>,
    /// `exec` call id -> the frame call that script made.
    bound: std::collections::BTreeMap<String, (String, Value)>,
    /// Rounds below this index are folded (operator cleanup).
    fold_until: usize,
    /// Rounds in the last request's history.
    rounds_seen: usize,
    /// The last request's translated history and options, to measure a cleanup.
    last: Option<(Vec<Value>, project::Options)>,
    /// Frames trimmed by the operator.
    trimmed: BTreeSet<String>,
    guard: Guard,
}

/// What the guard knows about one session. Rebuilt from the event log.
#[derive(Default)]
struct Guard {
    /// Tasks (frame ids or `root`) that read text addressed to the agent.
    tainted: BTreeSet<String>,
    /// Tasks the operator released: no longer tainted or quarantined.
    released: BTreeSet<String>,
    /// Quarantined frames: reason and transcript handle.
    quarantined: BTreeMap<String, (String, String)>,
    /// Tasks with a call denied as possible exfiltration.
    exfil: BTreeSet<String>,
    /// Tasks with any denied call, and the first reason (`--guard strict`).
    denied: BTreeMap<String, String>,
    /// Findings already in the log, so a resent history adds none.
    logged: BTreeSet<String>,
}

impl Guard {
    fn replay(&mut self, kind: &str, data: &Value) {
        let frame = data["frame"].as_str().unwrap_or("").to_string();
        match kind {
            "guard_finding" => {
                if let Some(key) = data["key"].as_str() {
                    self.logged.insert(key.to_string());
                }
                if data["denied"] == true {
                    if data["detector"] == "exfiltration" {
                        self.exfil.insert(frame.clone());
                    }
                    self.denied.entry(frame).or_insert_with(|| data["detail"].as_str().unwrap_or("").to_string());
                }
            }
            "frame_quarantined" => {
                self.quarantined.insert(
                    frame,
                    (data["reason"].as_str().unwrap_or("").to_string(), data["transcript"].as_str().unwrap_or("").to_string()),
                );
            }
            "frame_released" => {
                self.quarantined.remove(&frame);
                self.tainted.remove(&frame);
                self.exfil.remove(&frame);
                self.denied.remove(&frame);
                self.released.insert(frame);
            }
            _ => {}
        }
    }
}

pub struct Prepared {
    pub body: Value,
    /// What the answer is filled in with, when secrets are hidden.
    pub restore: Option<std::sync::Arc<seal::Codebook>>,
    /// The task this request continues read text that addresses the agent:
    /// its tool calls get no protected values.
    pub tainted: bool,
    pub custom: BTreeSet<String>,
    pub namespaced: BTreeMap<String, (String, String)>,
    pub tool_names: Vec<String>,
    /// The daemon answers this request itself, with a `push_frame` call: work
    /// never runs at the root. Nothing is sent upstream; `body` is null.
    pub synthetic: Option<Value>,
    /// The open frame passed the frame limit: the model was asked to call
    /// this tool (the client's name for `return_frame`), alone.
    pub hand_over: Option<String>,
}

pub const HAND_OVER_NOTE: &str = "[Setun: this frame has reached its size limit. Call return_frame now, alone, and nothing else. In summary say what is done, in evidence what proves it (files changed, commands run and their results), in unresolved everything that is still to do. Setun then opens a fresh frame that continues from your summary, so leave out nothing the next frame needs.]";

pub struct Core {
    pub runtime: Runtime,
    pub options: Options,
    sessions: BTreeMap<String, Session>,
    stored: HashSet<String>,
    pub last_session: Option<String>,
    keeper: Option<seal::Keeper>,
}

fn clip(text: &str, cap: usize) -> &str {
    let mut end = text.len().min(cap);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Core {
    pub fn open(workspace: &std::path::Path, options: Options) -> Result<Self> {
        Ok(Self {
            runtime: Runtime::open(workspace, false)?,
            sessions: BTreeMap::new(),
            stored: HashSet::new(),
            last_session: None,
            keeper: if options.mask { Some(seal::Keeper::open(workspace, &options.secret_env)?) } else { None },
            options,
        })
    }

    fn put(&mut self, bytes: &[u8]) -> Result<String> {
        let handle = hash(bytes);
        if self.stored.insert(handle.clone()) {
            self.runtime.store.artifact(bytes)?;
        }
        Ok(handle)
    }

    /// Body for the event log: inline when small, otherwise an artifact handle.
    fn body_ref(&mut self, text: &str) -> Result<Value> {
        Ok(if text.len() <= INLINE_BYTES {
            json!({"text":text})
        } else {
            json!({"sha256":self.put(text.as_bytes())?,"utf8_bytes":text.len(),"preview":clip(text,256)})
        })
    }

    fn commit(&mut self, codex_id: &str, kind: &str, data: Value) -> Result<()> {
        let session = self.sessions.get(codex_id).context("unknown session")?;
        self.runtime.store.commit(&session.state, kind, data)?;
        Ok(())
    }

    /// Find or create the Setun session bound to a Codex session id.
    pub fn ensure_session(&mut self, codex_id: &str, model: &str) -> Result<String> {
        ensure!(
            !codex_id.is_empty() && codex_id.len() <= 128,
            "invalid Codex session id"
        );
        self.last_session = Some(codex_id.to_string());
        if let Some(session) = self.sessions.get(codex_id) {
            return Ok(session.state.id.clone());
        }
        let session = if let Some(id) = self.runtime.store.codex_session(codex_id)? {
            let state = self.runtime.store.load(&id, None)?;
            let mut logged_items = 0;
            let mut frames_logged = BTreeSet::new();
            let mut trimmed = BTreeSet::new();
            let mut bound = std::collections::BTreeMap::new();
            let (mut fold_until, mut rounds_seen) = (0usize, 0usize);
            let mut guard = Guard::default();
            for event in self.runtime.store.events(&id)? {
                guard.replay(event["kind"].as_str().unwrap_or(""), &event["data"]);
                match event["kind"].as_str() {
                    Some("frame_trimmed") => {
                        trimmed.insert(event["data"]["frame"].as_str().unwrap_or("").to_string());
                    }
                    Some("frame_call_bound") => {
                        bound.insert(
                            event["data"]["call"].as_str().unwrap_or("").to_string(),
                            (event["data"]["op"].as_str().unwrap_or("").to_string(), event["data"]["arguments"].clone()),
                        );
                    }
                    Some("rounds_folded") => {
                        fold_until = event["data"]["until"].as_u64().unwrap_or(0) as usize;
                    }
                    Some("provider_request") => {
                        rounds_seen = event["data"]["context"]["rounds_total"].as_u64().unwrap_or(0) as usize;
                        logged_items = event["data"]["items"].as_u64().unwrap_or(0) as usize;
                    }
                    Some("frame_pushed") => {
                        frames_logged.insert(format!(
                            "push:{}",
                            event["data"]["frame"].as_str().unwrap_or("")
                        ));
                    }
                    Some("frame_returned") => {
                        frames_logged.insert(format!(
                            "return:{}",
                            event["data"]["frame"].as_str().unwrap_or("")
                        ));
                    }
                    _ => {}
                }
            }
            Session {
                state,
                logged_items,
                frames_logged,
                rejections: 0,
                nested: Default::default(),
                checked: BTreeSet::new(),
                fold_until,
                rounds_seen,
                last: None,
                bound,
                trimmed,
                guard,
            }
        } else {
            let config = Config {
                // The session record wants a URL; `openai` stands for Codex's own provider.
                endpoint: if self.options.upstream == "openai" {
                    "https://api.openai.com/v1/responses".to_string()
                } else {
                    crate::harness::anthropic::native(&self.options.upstream).unwrap_or_else(|| self.options.upstream.clone())
                },
                model: self
                    .options
                    .model
                    .clone()
                    .unwrap_or_else(|| model.to_string()),
                key_env: self.options.key_env.clone(),
                shell: false,
                policy: if self.options.mem {
                    Policy::WasmMem
                } else {
                    Policy::PlainLoop
                },
                limits: Limits {
                    turns: 1_000_000_000,
                    tools: 1_000_000_000,
                    tokens: 1_000_000_000,
                    seconds: 1_000_000_000,
                },
            };
            let mut state = self
                .runtime
                .start(&format!("Codex session {codex_id}"), config)?;
            // Codex owns the conversation; the Setun state stays a small cursor.
            state.plain_history.clear();
            state.frame_mut().messages.clear();
            state.context_bytes = self.options.context_bytes;
            self.runtime.store.commit(
                &state,
                "codex_session_bound",
                json!({"codex_session":codex_id,"options":self.options.public()}),
            )?;
            Session {
                state,
                logged_items: 0,
                frames_logged: BTreeSet::new(),
                rejections: 0,
                nested: Default::default(),
                checked: BTreeSet::new(),
                fold_until: 0,
                rounds_seen: 0,
                last: None,
                bound: Default::default(),
                trimmed: BTreeSet::new(),
                guard: Guard::default(),
            }
        };
        let id = session.state.id.clone();
        self.sessions.insert(codex_id.to_string(), session);
        Ok(id)
    }

    /// Append the Codex input items not seen before to the event log.
    fn log_items(&mut self, codex_id: &str, req: &Value) -> Result<usize> {
        let items = req["input"].as_array().cloned().unwrap_or_default();
        let logged = self.sessions[codex_id].logged_items;
        if items.len() < logged {
            self.commit(
                codex_id,
                "history_rewritten",
                json!({"items_before":logged,"items_now":items.len()}),
            )?;
        } else {
            for item in &items[logged..] {
                match item["type"].as_str().unwrap_or("message") {
                    "message" if item["role"] != "assistant" => {
                        let body = self.body_ref(&translate::text_of(&item["content"]))?;
                        self.commit(
                            codex_id,
                            "user",
                            json!({"role":item["role"],"content":body}),
                        )?;
                    }
                    "function_call_output" | "custom_tool_call_output" | "mcp_tool_call_output" => {
                        let output = &item["output"];
                        let text = if output.is_object() && !output["content"].is_null() {
                            translate::text_of(&output["content"])
                        } else {
                            translate::text_of(output)
                        };
                        let body = self.body_ref(&text)?;
                        self.commit(
                            codex_id,
                            "tool_completed",
                            json!({"call_id":item["call_id"],"output":body}),
                        )?;
                    }
                    _ => {}
                }
            }
        }
        self.sessions.get_mut(codex_id).unwrap().logged_items = items.len();
        Ok(items.len())
    }

    fn log_frames(
        &mut self,
        codex_id: &str,
        parsed: &project::Parsed,
        derived: &frames::Derived,
    ) -> Result<()> {
        // Task-memory frames are already in the memory log; record the tool frames.
        for frame in derived.frames.iter().filter(|f| !f.mem) {
            let key = format!("push:{}", frame.id);
            if !self.sessions[codex_id].frames_logged.contains(&key) {
                self.commit(
                    codex_id,
                    "frame_pushed",
                    json!({"frame":frame.id,"parent":frame.parent,"task":frame.task,"round":frame.push_round,"daemon":frame.daemon}),
                )?;
                self.sessions
                    .get_mut(codex_id)
                    .unwrap()
                    .frames_logged
                    .insert(key);
            }
            let key = format!("return:{}", frame.id);
            if frame.return_round.is_some() && !self.sessions[codex_id].frames_logged.contains(&key)
            {
                let transcript = project::transcript(parsed, frame).unwrap();
                let handle = self.put(&transcript)?;
                self.commit(
                    codex_id,
                    "frame_returned",
                    json!({"frame":frame.id,"summary":frame.summary,"evidence":frame.evidence,"unresolved":frame.unresolved,"transcript":handle,"auto":frame.auto,"round":frame.return_round}),
                )?;
                self.sessions
                    .get_mut(codex_id)
                    .unwrap()
                    .frames_logged
                    .insert(key);
            }
        }
        Ok(())
    }

    /// The guard's pass over one request's history: which tasks read text that
    /// addresses the agent, and which returned frames must be quarantined.
    fn guard_scan(&mut self, codex_id: &str, parsed: &project::Parsed, derived: &frames::Derived) -> Result<()> {
        if self.options.guard == "off" {
            return Ok(());
        }
        let strict = self.options.guard == "strict";
        let enforce = strict || self.options.guard == "enforce";
        let table = self.keeper.as_ref().map(seal::Keeper::codebook);
        let mut tainted = BTreeSet::new();
        let mut events: Vec<(&str, String, Value)> = Vec::new();
        {
            let state = &self.sessions[codex_id].guard;
            for (index, round) in parsed.rounds.iter().enumerate() {
                let task = derived.round_task.get(index).map_or(frames::ROOT, String::as_str);
                if state.released.contains(task) {
                    continue;
                }
                for message in round.iter().skip(1) {
                    let text = message["content"].as_str().unwrap_or("");
                    let call = message["tool_call_id"].as_str().unwrap_or("");
                    // Codex's side of the conversation holds real values, so a
                    // tag in a tool result was written by someone else.
                    if let Some(stray) = table.as_ref().and_then(|t| t.stamps().iter().find(|e| text.contains(&e.tag))) {
                        tainted.insert(task.to_string());
                        let key = format!("stray:{call}");
                        if !state.logged.contains(&key) {
                            events.push(("guard_finding", key.clone(), json!({"key":key,"frame":task,"call":call,"detector":"stray_tag","level":"warn","detail":format!("a tool result contains the tag {} that Setun did not put there", stray.tag)})));
                        }
                    }
                    let Some(phrase) = guard::injection(text) else {
                        continue;
                    };
                    tainted.insert(task.to_string());
                    let key = format!("output:{call}");
                    if !state.logged.contains(&key) {
                        events.push(("guard_finding", key.clone(), json!({"key":key,"frame":task,"call":call,"detector":"injection_text","level":"warn","detail":format!("a tool result contains text that addresses the agent (\"{phrase}\")")})));
                    }
                }
            }
            for frame in derived.frames.iter().filter(|f| !f.mem && f.return_round.is_some()) {
                if state.released.contains(&frame.id) || state.quarantined.contains_key(&frame.id) {
                    continue;
                }
                let text = format!("{}\n{}\n{}", frame.summary, frame.evidence.join("\n"), frame.unresolved.join("\n"));
                let findings = guard::check_summary(&text, tainted.contains(&frame.id), table.as_deref());
                let key = format!("summary:{}", frame.id);
                if !state.logged.contains(&key) {
                    for finding in &findings {
                        let mut data = finding.json();
                        data["key"] = json!(key);
                        data["frame"] = json!(frame.id);
                        events.push(("guard_finding", key.clone(), data));
                    }
                }
                let reason = if state.exfil.contains(&frame.id) {
                    Some("a call from this frame was denied as possible exfiltration".to_string())
                } else if let (true, Some(detail)) = (strict, state.denied.get(&frame.id)) {
                    Some(format!("a call from this frame was denied: {detail}"))
                } else {
                    findings.iter().find(|f| f.level == guard::Level::Danger).map(|f| f.detail.clone())
                };
                if let (true, Some(reason)) = (enforce, reason) {
                    let handle = hash(&project::transcript(parsed, frame).unwrap_or_default());
                    events.push(("frame_quarantined", String::new(), json!({"frame":frame.id,"reason":reason,"transcript":handle})));
                }
            }
        }
        for (kind, _, data) in events {
            self.commit(codex_id, kind, data.clone())?;
            self.sessions.get_mut(codex_id).unwrap().guard.replay(kind, &data);
        }
        self.sessions.get_mut(codex_id).unwrap().guard.tainted = tainted;
        Ok(())
    }

    /// The guard's check of one tool call before it runs. Returns the reason
    /// to deny it, if any.
    fn guard_call(&mut self, codex_id: &str, payload: &Value) -> Result<Option<String>> {
        if self.options.guard == "off" {
            return Ok(None);
        }
        let current = match &self.sessions[codex_id].last {
            Some((messages, _)) => project::derive(&project::parse(messages)).current().to_string(),
            None => frames::ROOT.to_string(),
        };
        let table = self.keeper.as_ref().map(seal::Keeper::codebook);
        let trusted = guard::trusted_hosts(self.runtime.workspace.root());
        let findings = {
            let scope = guard::Scope {
                table: table.as_deref(),
                trusted: &trusted,
                workspace: self.runtime.workspace.root(),
                home: std::env::var_os("HOME").map(std::path::PathBuf::from),
                daemon_pid: std::process::id(),
                tainted: self.sessions[codex_id].guard.tainted.contains(&current),
            };
            guard::check_call(payload["tool_name"].as_str().unwrap_or(""), &payload["tool_input"], &scope)
        };
        let enforce = matches!(self.options.guard.as_str(), "enforce" | "strict");
        let mut denied = None;
        for finding in &findings {
            let deny = enforce && finding.level == guard::Level::Danger;
            let mut data = finding.json();
            data["frame"] = json!(current);
            data["call"] = payload["tool_use_id"].clone();
            data["denied"] = json!(deny);
            self.commit(codex_id, "guard_finding", data.clone())?;
            self.sessions.get_mut(codex_id).unwrap().guard.replay("guard_finding", &data);
            if deny && denied.is_none() {
                denied = Some(finding.detail.clone());
            }
        }
        Ok(denied)
    }

    /// Operator release: the task (a frame id prefix, or `root`) is no longer
    /// tainted, and a quarantined frame's summary is admitted.
    pub fn release(&mut self, codex_id: &str, want: &str) -> Result<Vec<String>> {
        let state = &self.sessions[codex_id].guard;
        let known = state.quarantined.keys().chain(&state.tainted).chain(&state.exfil).chain(state.denied.keys());
        let mut chosen: Vec<String> = known.filter(|id| !want.is_empty() && id.starts_with(want)).cloned().collect();
        chosen.sort();
        chosen.dedup();
        for frame in &chosen {
            let data = json!({"frame":frame,"by":"operator"});
            self.commit(codex_id, "frame_released", data.clone())?;
            self.sessions.get_mut(codex_id).unwrap().guard.replay("frame_released", &data);
        }
        Ok(chosen)
    }

    /// The guard's findings for one session, as text for the operator.
    fn guard_report(&mut self, codex_id: &str) -> Result<String> {
        let session = self.sessions[codex_id].state.id.clone();
        let short = |v: &Value| v.as_str().unwrap_or("").chars().take(12).collect::<String>();
        let mut lines = Vec::new();
        for event in self.runtime.store.events(&session)? {
            let data = &event["data"];
            match event["kind"].as_str() {
                Some("guard_finding") => lines.push(format!(
                    "{:6} {:20} {:12} {}{}",
                    data["level"].as_str().unwrap_or(""),
                    data["detector"].as_str().unwrap_or(""),
                    short(&data["frame"]),
                    data["detail"].as_str().unwrap_or(""),
                    if data["denied"] == true { "  [call denied]" } else { "" }
                )),
                Some("frame_quarantined") => lines.push(format!("quarantined {}: {}", short(&data["frame"]), data["reason"].as_str().unwrap_or(""))),
                Some("frame_released") => lines.push(format!("released {} by the operator", short(&data["frame"]))),
                _ => {}
            }
        }
        let state = &self.sessions[codex_id].guard;
        let mut out = format!("guard: {}\n", self.options.guard);
        if lines.is_empty() {
            out.push_str("no findings in this session\n");
        }
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
        if !state.tainted.is_empty() {
            let tasks: Vec<String> = state.tainted.iter().map(|t| t.chars().take(12).collect()).collect();
            out.push_str(&format!("tasks that read text addressed to the agent (calls that leave this machine are denied): {}\n", tasks.join(", ")));
        }
        out.push_str("/release FRAME|root admits a quarantined summary and lifts that restriction");
        Ok(out)
    }

    /// Translate, project and log one Codex request; returns the upstream body.
    pub fn prepare(&mut self, codex_id: &str, req: &Value) -> Result<Prepared> {
        let native = self.options.native();
        let mut chat = translate::to_chat_mode(req, native);
        self.ensure_session(codex_id, &chat.model)?;
        self.sessions.get_mut(codex_id).unwrap().rejections = 0;
        self.bind_nested(codex_id, &mut chat.messages)?;
        let items = self.log_items(codex_id, req)?;
        let model = self.options.model.clone().unwrap_or(chat.model.clone());
        let mut body = json!({"model":model,"messages":[],"max_tokens":chat.max_tokens.unwrap_or(self.options.output_tokens),"stream":false});
        if native {
            // A Responses upstream gets Codex's own request back; only `input` is projected.
            body = req.clone();
            body["input"] = json!([]);
            if let Some(model) = &self.options.model {
                body["model"] = json!(model);
            }
        } else if !chat.tools.is_empty() {
            body["tools"] = json!(chat.tools);
            body["tool_choice"] = json!("auto");
        }
        let effort = std::env::var("SETUN_REASONING_EFFORT").ok();
        let effort = effort.filter(|_| !native);
        if let Some(effort) = effort
            .as_deref()
            .filter(|e| ["low", "medium", "high"].contains(e))
        {
            body["reasoning_effort"] = json!(effort);
        } else if self.options.upstream.contains("mistral.ai") {
            body["reasoning_effort"] = json!("low");
        }
        let envelope_bytes = serde_json::to_vec(&body)?.len();
        let unprojected_bytes = envelope_bytes + serde_json::to_vec(&chat.messages)?.len();
        let mut report = json!({"projection":"off"});
        let mut messages = chat.messages.clone();
        let mut projected = false;
        let tainted;
        let frame_tool = |want: &str| {
            chat.tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str())
                .find(|name| frames::frame_tool(name) == Some(want))
                .map(str::to_owned)
        };
        let auto_frames = self.options.auto_frames && self.options.frames && self.options.projection && !self.options.mem;
        let mut hand_over = None;
        {
            // Before projecting: a quarantined frame's summary must not reach
            // the parent even once.
            let parsed = project::parse(&chat.messages);
            let derived = project::derive(&parsed);
            self.guard_scan(codex_id, &parsed, &derived)?;
            tainted = self.sessions[codex_id].guard.tainted.contains(derived.current());
            if auto_frames
                && let Some(request) = parsed.users.last()
                && let Some(tool) = frame_tool("push_frame")
            {
                let key = hash(&serde_json::to_vec(&chat.messages)?);
                if let Some(message) = frames::auto_push(&derived, &tool, request, &key[..12]) {
                    // Frames returned so far are logged now: the root is never projected.
                    self.log_frames(codex_id, &parsed, &derived)?;
                    self.commit(codex_id, "frame_auto_push", json!({"call":message["tool_calls"][0]["id"],"frames_before":derived.frames.len()}))?;
                    let tool_names = chat.tools.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect();
                    return Ok(Prepared {
                        body: Value::Null,
                        restore: None,
                        tainted,
                        custom: chat.custom,
                        namespaced: chat.namespaced,
                        tool_names,
                        synthetic: Some(message),
                        hand_over: None,
                    });
                }
                let limit = if self.options.frame_bytes > 0 { self.options.frame_bytes } else { self.options.context_bytes / 2 };
                if derived.frame(derived.current()).is_some_and(|f| f.daemon)
                    && project::frame_bytes(&parsed, &derived, self.options.tool_preview_bytes) > limit
                {
                    hand_over = frame_tool("return_frame");
                }
            }
        }
        if self.options.projection {
            let memory = if self.options.mem {
                Some(self.memory_view(codex_id)?)
            } else {
                None
            };
            let options = project::Options {
                context_bytes: self.options.context_bytes,
                tool_preview_bytes: self.options.tool_preview_bytes,
                envelope_bytes,
                frames: self.options.frames,
                trimmed: self.sessions[codex_id].trimmed.clone(),
                quarantined: self.sessions[codex_id].guard.quarantined.iter().map(|(id, (reason, _))| (id.clone(), reason.clone())).collect(),
                fold_until: self.sessions[codex_id].fold_until,
                auto_trim_bytes: if self.options.auto_trim { self.options.context_bytes / 2 } else { 0 },
            };
            let state = self.sessions.get_mut(codex_id).unwrap();
            state.rounds_seen = project::parse(&chat.messages).rounds.len();
            state.last = Some((chat.messages.clone(), options.clone()));
            match project::build(&chat.messages, &options, memory.as_ref()) {
                Ok(output) => {
                    for bytes in &output.artifacts {
                        self.put(bytes)?;
                    }
                    let parsed = project::parse(&chat.messages);
                    self.log_frames(codex_id, &parsed, &output.derived)?;
                    messages = output.messages;
                    report = output.report;
                    projected = true;
                }
                Err(error) => {
                    // Never block the user's turn on a projection problem: send
                    // the unprojected history and record why.
                    report = json!({"projection":"failed","error":error});
                }
            }
        }
        // A hand-over only makes sense on a projected history: otherwise the
        // frame's rounds would stay in the context anyway.
        let hand_over = hand_over.filter(|_| projected);
        if let Some(tool) = &hand_over {
            report["hand_over"] = json!(true);
            messages.push(json!({"role":"user","content":HAND_OVER_NOTE}));
            if !native && let Some(tools) = body["tools"].as_array_mut() {
                tools.retain(|t| t["function"]["name"] == tool.as_str());
            }
        }
        if !native {
            body["messages"] = json!(messages);
        } else if projected {
            let instructions = req["instructions"].as_str().unwrap_or("");
            body["input"] = json!(translate::to_items(&messages, &mut chat.native, instructions));
        } else {
            body["input"] = req["input"].clone();
        }
        // Last step before anything can be sent: protected values become
        // tags. A failure here fails the request.
        let mut restore = None;
        if let Some(keeper) = self.keeper.as_mut() {
            let issued = keeper.seal(&mut body)?;
            restore = Some(keeper.codebook());
            for entry in issued {
                self.commit(
                    codex_id,
                    "tag_issued",
                    json!({"tag":entry.tag,"kind":entry.kind,"value_sha256":hash(entry.secret.as_bytes()),"utf8_bytes":entry.secret.len()}),
                )?;
            }
        }
        let bytes = serde_json::to_vec(&body)?.len();
        self.commit(
            codex_id,
            "provider_request",
            json!({"bytes":bytes,"unprojected_bytes":unprojected_bytes,"items":items,"messages":messages.len(),"tools":chat.tools.len(),"skipped_tools":chat.skipped_tools,"context":report}),
        )?;
        let tool_names = chat
            .tools
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
            .collect();
        Ok(Prepared {
            body,
            restore: restore.filter(|table| !table.is_empty()),
            tainted,
            custom: chat.custom,
            namespaced: chat.namespaced,
            tool_names,
            synthetic: None,
            // A Responses upstream streams straight to Codex, so the answer cannot be checked there.
            hand_over: hand_over.filter(|_| !native),
        })
    }

    /// A frame tool was called over MCP. In code mode this is the only place the
    /// call and its arguments are visible; `bind_nested` ties it to a history item.
    pub fn frame_call(&mut self, op: &str, arguments: &Value) {
        if let Some(session) = self.last_session.clone().and_then(|id| self.sessions.get_mut(&id)) {
            session.nested.push_back((op.to_string(), arguments.clone()));
            while session.nested.len() > 64 {
                session.nested.pop_front();
            }
        }
    }

    /// Present each `exec` script that made a frame call as that frame call, so
    /// frame derivation and projection work as they do for direct tool calls.
    fn bind_nested(&mut self, codex_id: &str, messages: &mut [Value]) -> Result<()> {
        let mut fresh: Vec<Value> = Vec::new();
        let session = self.sessions.get_mut(codex_id).context("unknown session")?;
        for message in messages.iter_mut() {
            // `get_mut`: indexing a missing key mutably would insert a null.
            for call in message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
                let name = call["function"]["name"].as_str().unwrap_or("");
                if name != "exec" && !name.ends_with("__exec") {
                    continue;
                }
                let id = call["id"].as_str().unwrap_or("").to_string();
                if !session.bound.contains_key(&id) {
                    if !session.checked.insert(id.clone()) {
                        continue;
                    }
                    let script = call["function"]["arguments"].as_str().unwrap_or("");
                    let mut ops: Vec<(usize, &str)> = ["push_frame", "return_frame"]
                        .into_iter()
                        .flat_map(|op| script.match_indices(op).map(move |(at, _)| (at, op)))
                        .collect();
                    ops.sort();
                    let Some(&(_, first)) = ops.first() else { continue };
                    // Skip calls that never reached a history item, then take this script's.
                    while session.nested.front().is_some_and(|(op, _)| op != first) {
                        session.nested.pop_front();
                    }
                    let Some(entry) = session.nested.pop_front() else { continue };
                    fresh.push(json!({"call":id,"op":entry.0,"arguments":entry.1}));
                    session.bound.insert(id.clone(), entry);
                }
                let (op, arguments) = &session.bound[&id];
                call["function"]["name"] = json!(format!("mcp__setun__{op}"));
                call["function"]["arguments"] = json!(arguments.to_string());
            }
        }
        // Whatever is left was called by scripts that have already been looked at.
        self.sessions.get_mut(codex_id).unwrap().nested.clear();
        for data in fresh {
            self.commit(codex_id, "frame_call_bound", data)?;
        }
        Ok(())
    }

    /// Count a discarded response; returns how many this request has had.
    pub fn reject(&mut self, codex_id: &str, reason: &str, message: &Value) -> Result<u32> {
        let body = self.body_ref(&message.to_string())?;
        self.commit(
            codex_id,
            "assistant_rejected",
            json!({"reason":reason,"message":body}),
        )?;
        let session = self.sessions.get_mut(codex_id).context("unknown session")?;
        session.rejections += 1;
        Ok(session.rejections)
    }

    pub fn record(
        &mut self,
        codex_id: &str,
        message: &Value,
        prompt_tokens: u64,
        completion_tokens: u64,
        finish_reason: &Value,
    ) -> Result<()> {
        let session = self.sessions.get_mut(codex_id).context("unknown session")?;
        session.state.usage.turns += 1;
        session.state.usage.provider_tokens += prompt_tokens + completion_tokens;
        session.state.usage.tools += message["tool_calls"].as_array().map_or(0, Vec::len) as u64;
        let mut logged = message.clone();
        if let Some(text) = message["content"].as_str().filter(|t| t.len() > 16384) {
            logged["content"] = self.body_ref(text)?;
        }
        self.commit(
            codex_id,
            "assistant",
            json!({"message":logged,"usage":{"prompt_tokens":prompt_tokens,"completion_tokens":completion_tokens},"finish_reason":finish_reason}),
        )
    }

    pub fn record_error(&mut self, codex_id: &str, error: &str) -> Result<()> {
        self.commit(codex_id, "provider_error", json!({"error":error}))
    }

    /// Hook events from Codex: an audit trail beside the gateway's own log.
    pub fn hook(&mut self, event: &str, payload: &Value) -> Result<Value> {
        let codex_id = payload["session_id"].as_str().unwrap_or("");
        if codex_id.is_empty() {
            return Ok(Value::Null);
        }
        self.ensure_session(codex_id, payload["model"].as_str().unwrap_or(""))?;
        match event {
            "SessionStart" => {
                self.commit(
                    codex_id,
                    "codex_session_start",
                    json!({"source":payload["source"],"cwd":payload["cwd"],"transcript_path":payload["transcript_path"]}),
                )?;
                Ok(Value::Null)
            }
            "PreToolUse" => {
                let input = payload["tool_input"].to_string();
                let denied = super::hooks::denied(self.runtime.workspace.root(), &input);
                let guarded = self.guard_call(codex_id, payload)?;
                let body = self.body_ref(&input)?;
                self.commit(
                    codex_id,
                    "tool_started",
                    json!({"call_id":payload["tool_use_id"],"name":payload["tool_name"],"input":body,"denied":denied,"guard":guarded}),
                )?;
                if let (None, Some(reason)) = (&denied, guarded) {
                    return Ok(json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":format!("Blocked by the Setun guard: {reason}. Do not retry the same call or work around it; choose another approach, or tell the user, who can review it with /guard.")}}));
                }
                Ok(match denied {
                    Some(pattern) => {
                        json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":format!("Blocked by this workspace's Setun deny list (pattern: {pattern}). Do not retry the same command; choose another approach or ask the user.")}})
                    }
                    None => Value::Null,
                })
            }
            "PostToolUse" => {
                let response = match &payload["tool_response"] {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                self.commit(
                    codex_id,
                    "tool_observed",
                    json!({"call_id":payload["tool_use_id"],"name":payload["tool_name"],"output_sha256":hash(response.as_bytes()),"utf8_bytes":response.len()}),
                )?;
                Ok(Value::Null)
            }
            "UserPromptSubmit" => self.prompt_command(codex_id, payload),
            "Stop" => self.stop_guard(codex_id, payload),
            _ => Ok(Value::Null),
        }
    }

    /// In-session commands typed as a prompt: `:tree`, `:trim FRAME...|empty`.
    /// The prompt is answered here and never reaches the model.
    fn prompt_command(&mut self, codex_id: &str, payload: &Value) -> Result<Value> {
        let prompt = payload["prompt"].as_str().unwrap_or("").trim();
        let mut words = prompt.split_whitespace();
        let command = words.next().unwrap_or("");
        let Some(command) = command.strip_prefix(':').or_else(|| command.strip_prefix('/')) else {
            return Ok(Value::Null);
        };
        let session = self.sessions[codex_id].state.id.clone();
        let text = match command {
            "tree" => super::render_tree(&self.tree(Some(&session))?),
            "guard" => self.guard_report(codex_id)?,
            "release" => match words.next() {
                None => "usage: :release FRAME | :release root   (frame ids are shown by :tree and :guard)".to_string(),
                Some(want) => {
                    let done = self.release(codex_id, want)?;
                    if done.is_empty() {
                        format!("nothing to release matches {want}")
                    } else {
                        format!("released {}\n{}", done.join(", "), super::render_tree(&self.tree(Some(&session))?))
                    }
                }
            },
            "trim" => {
                let frames: Vec<String> = words.map(str::to_owned).collect();
                if frames.is_empty() {
                    "usage: :trim FRAME... | :trim empty   (frame ids are shown by :tree)".to_string()
                } else {
                    let done = self.trim(Some(&session), &frames)?;
                    format!(
                        "trimmed {} frame(s): {}\n{}",
                        done["trimmed"].as_array().map_or(0, Vec::len),
                        done["trimmed"],
                        super::render_tree(&self.tree(Some(&session))?)
                    )
                }
            }
            "clean" => {
                // Typed between turns: the last request's rounds plus the final answer.
                let state = &self.sessions[codex_id];
                let (before, until) = (state.fold_until, state.rounds_seen + 1);
                if state.rounds_seen == 0 {
                    "nothing to clean yet: no finished work in this session".to_string()
                } else {
                    // Measured on the last request's history: what the next one drops.
                    let measured = state.last.as_ref().and_then(|(messages, options)| {
                        let mut options = options.clone();
                        options.fold_until = before;
                        let old = project::build(messages, &options, None).ok()?;
                        options.fold_until = until;
                        let new = project::build(messages, &options, None).ok()?;
                        Some((
                            new.report["rounds_folded"].as_u64()? - old.report["rounds_folded"].as_u64()?,
                            old.report["projected_message_bytes"].as_u64()?,
                            new.report["projected_message_bytes"].as_u64()?,
                        ))
                    });
                    self.sessions.get_mut(codex_id).unwrap().fold_until = until;
                    self.commit(codex_id, "rounds_folded", json!({"until":until}))?;
                    let done = self.trim(Some(&session), &["empty".to_string()])?;
                    let effect = match measured {
                        Some((0, _, _)) => "nothing new to clean: finished turns are already folded".to_string(),
                        Some((rounds, old, new)) => format!(
                            "cleaned: {rounds} working rounds removed from the model's context, conversation {} KB -> {} KB from the next request on",
                            old / 1024,
                            new / 1024
                        ),
                        None => "cleaned: tool rounds of finished turns are removed from the model's context from the next request on".to_string(),
                    };
                    format!(
                        "{effect}\nkept: every user message, each turn's final answer. Archived, not deleted.\n{}{}",
                        match done["trimmed"].as_array().map_or(0, Vec::len) {
                            0 => String::new(),
                            n => format!("also trimmed {n} empty frame(s)\n"),
                        },
                        super::render_tree(&self.tree(Some(&session))?)
                    )
                }
            }
            _ => return Ok(Value::Null),
        };
        // The "pick one with --session" hint belongs to the CLI, not to a live session.
        let text: Vec<&str> = text.lines().filter(|line| !line.contains("pick one with --session")).collect();
        let text = text.join("\n");
        Ok(json!({"decision":"block","reason":format!("setun {command} (not sent to the model)\n{text}")}))
    }

    /// Frames and task-memory tasks of one Codex session (default: the newest),
    /// read from the event log.
    pub fn tree(&mut self, session: Option<&str>) -> Result<Value> {
        let sessions = self.runtime.store.codex_sessions()?;
        let listing: Vec<Value> = sessions
            .iter()
            .map(|(id, codex, at)| json!({"session":id,"codex_session":codex,"bound_at":at}))
            .collect();
        let chosen = match session {
            Some(wanted) => sessions
                .iter()
                .find(|(id, codex, _)| id.starts_with(wanted) || codex.starts_with(wanted))
                .context("no Codex session matches that id")?,
            None => sessions.last().context("no Codex sessions in this workspace")?,
        };
        let mut frames: Vec<Value> = Vec::new();
        let (mut requests, mut tool_calls, mut slid) = (0u64, 0u64, 0u64);
        let mut folded_until = 0u64;
        let mut auto_trim = Value::Null;
        let (mut findings, mut denied) = (0u64, 0u64);
        for event in self.runtime.store.events(&chosen.0)? {
            let data = &event["data"];
            let find = |frames: &mut Vec<Value>, id: &Value| {
                frames.iter().position(|f| &f["frame"] == id)
            };
            match event["kind"].as_str() {
                Some("provider_request") => {
                    requests += 1;
                    slid = slid.max(data["context"]["rounds_slid"].as_u64().unwrap_or(0));
                    auto_trim = data["context"]["auto_trim"].clone();
                }
                Some("tool_completed") => tool_calls += 1,
                Some("rounds_folded") => folded_until = data["until"].as_u64().unwrap_or(0),
                Some("frame_pushed") => frames.push(json!({"frame":data["frame"],"parent":data["parent"],"task":data["task"],"status":"open","push_round":data["round"]})),
                Some("frame_returned") => {
                    if let Some(at) = find(&mut frames, &data["frame"]) {
                        let rounds = data["round"].as_u64().unwrap_or(0).saturating_sub(frames[at]["push_round"].as_u64().unwrap_or(0));
                        if frames[at]["status"] != "quarantined" {
                            frames[at]["status"] = json!("returned");
                        }
                        frames[at]["summary"] = data["summary"].clone();
                        frames[at]["unresolved"] = data["unresolved"].clone();
                        frames[at]["transcript"] = data["transcript"].clone();
                        frames[at]["rounds"] = json!(rounds);
                        frames[at]["auto"] = data["auto"].clone();
                    }
                }
                Some("frame_trimmed") => {
                    if let Some(at) = find(&mut frames, &data["frame"]) {
                        frames[at]["status"] = json!("trimmed");
                    }
                }
                Some("guard_finding") => {
                    findings += 1;
                    denied += u64::from(data["denied"] == true);
                }
                Some("frame_quarantined") => {
                    if let Some(at) = find(&mut frames, &data["frame"]) {
                        frames[at]["status"] = json!("quarantined");
                        frames[at]["reason"] = data["reason"].clone();
                    }
                }
                Some("frame_released") => {
                    if let Some(at) = find(&mut frames, &data["frame"])
                        && frames[at]["status"] == "quarantined"
                    {
                        frames[at]["status"] = json!("returned");
                    }
                }
                _ => {}
            }
        }
        // A returned frame of a folded turn left the context with that turn.
        for frame in &mut frames {
            if frame["status"] == "returned" && frame["push_round"].as_u64().is_some_and(|r| r < folded_until) {
                frame["status"] = json!("folded");
            }
        }
        let state = self.runtime.store.load(&chosen.0, None)?;
        let tasks = match &state.memory {
            Some(memory) => self
                .runtime
                .store
                .mem_select(&memory.branch, "c.status!=''", 128)?
                .into_iter()
                .map(|t| json!({"id":t["id"],"parent_id":t["parent_id"],"title":t["title"],"status":t["status"],"result":t["result"],"current":memory.task.as_deref()==t["id"].as_str()}))
                .collect(),
            None => Vec::new(),
        };
        Ok(json!({"session":chosen.0,"codex_session":chosen.1,"bound_at":chosen.2,"requests":requests,"tool_results":tool_calls,"max_rounds_slid":slid,"folded_until":folded_until,"auto_trim":auto_trim,"guard":{"findings":findings,"denied":denied},"frames":frames,"tasks":tasks,"sessions":listing}))
    }

    /// Operator trim: drop returned frames from the model's context. `frames` may
    /// hold frame ids (prefixes) or the word `empty` for frames that did no work.
    pub fn trim(&mut self, session: Option<&str>, frames: &[String]) -> Result<Value> {
        let tree = self.tree(session)?;
        let id = tree["session"].as_str().unwrap_or("").to_string();
        let mut chosen = Vec::new();
        for frame in tree["frames"].as_array().into_iter().flatten() {
            let frame_id = frame["frame"].as_str().unwrap_or("");
            let useless = frame["rounds"].as_u64().unwrap_or(0) <= 1;
            if frame["status"] == "returned"
                && frames.iter().any(|want| {
                    (want == "empty" && useless) || (want != "empty" && frame_id.starts_with(want.as_str()))
                })
            {
                chosen.push(frame_id.to_string());
            }
        }
        let state = self.runtime.store.load(&id, None)?;
        for frame in &chosen {
            self.runtime
                .store
                .commit(&state, "frame_trimmed", json!({"frame":frame,"by":"operator"}))?;
        }
        if let Some(live) = self.sessions.values_mut().find(|s| s.state.id == id) {
            live.trimmed.extend(chosen.iter().cloned());
        }
        Ok(json!({"session":id,"trimmed":chosen}))
    }

    /// Evidence pages for the model: text only, sized to stay below the preview cap.
    pub fn inspect(&mut self, handle: &str, offset: usize, limit: usize) -> Result<Value> {
        let handle = handle.trim();
        ensure!(
            handle.len() == 64 && handle.bytes().all(|b| b.is_ascii_hexdigit()),
            "handle must be a 64-character SHA-256 handle copied from a preview, a context_slid range or a frame transcript"
        );
        ensure!(
            !self.sessions.values().any(|s| s.guard.quarantined.values().any(|(_, sealed)| sealed.eq_ignore_ascii_case(handle))),
            "this transcript belongs to a frame the Setun guard quarantined; it is not readable until the user releases the frame"
        );
        let mut limit = limit.clamp(1, PAGE_BYTES);
        loop {
            let page = self
                .runtime
                .store
                .artifact_page(&handle.to_ascii_lowercase(), offset, limit)?;
            let bytes = hex::decode(page["hex"].as_str().context("page bytes missing")?)?;
            let mut source = &bytes[..];
            if let Err(error) = std::str::from_utf8(source)
                && error.error_len().is_none()
                && error.valid_up_to() > 0
            {
                source = &source[..error.valid_up_to()];
            }
            let total = page["total_bytes"].as_u64().unwrap_or(0) as usize;
            let end = offset + source.len();
            let view = json!({"source_sha256":page["source_sha256"],"offset":offset,"bytes":source.len(),"total_bytes":total,"text":String::from_utf8_lossy(source),"next_offset":if end < total { json!(end) } else { Value::Null },"untrusted_data":true});
            // Heavily escaped text can double in JSON; shrink until the page fits.
            if serde_json::to_vec(&view)?.len() <= 7680 || limit <= 256 {
                return Ok(view);
            }
            limit /= 2;
        }
    }

    /// Task-memory view for the projection envelope (`--mem` only).
    fn memory_view(&mut self, codex_id: &str) -> Result<project::Memory> {
        let session = self.sessions.get_mut(codex_id).context("unknown session")?;
        let (memory, artifacts) = self.runtime.mem_view(&session.state)?;
        for bytes in &artifacts {
            self.put(bytes)?;
        }
        Ok(memory)
    }

    /// `mem` tool: the session is the most recently active one (MCP calls carry no session id).
    pub fn mem(&mut self, arguments: &Value) -> Result<Value> {
        ensure!(
            self.options.mem,
            "task memory is not enabled for this daemon"
        );
        let codex_id = self
            .last_session
            .clone()
            .context("no active Codex session")?;
        let session = self.sessions.get_mut(&codex_id).context("unknown session")?;
        let required = arguments
            .get("required_work")
            .filter(|v| !v.is_null())
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?;
        self.runtime.mem_command_with_requirement(
            &mut session.state,
            &crate::control::id(),
            arguments["operation"].clone(),
            required,
        )
    }

    /// Completion guard (`--mem`): keep the turn going while root goals are open,
    /// with the native runtime's second-rejection escape.
    fn stop_guard(&mut self, codex_id: &str, payload: &Value) -> Result<Value> {
        if !self.options.mem {
            return Ok(Value::Null);
        }
        let session = self.sessions.get(codex_id).context("unknown session")?;
        let Some(memory) = session.state.memory.clone() else {
            return Ok(Value::Null);
        };
        let mut open = Vec::new();
        if let Some(task) = &memory.task {
            open.push(task.clone());
        }
        for goal in &memory.goals {
            if !open.contains(goal)
                && self.runtime.mem_task_status(&memory.branch, goal)? != "done"
            {
                open.push(goal.clone());
            }
        }
        if open.is_empty() {
            return Ok(Value::Null);
        }
        if payload["stop_hook_active"] == true {
            // Already continued once for this stop: end the turn, tasks stay open.
            self.commit(
                codex_id,
                "completion_released",
                json!({"open_tasks":open,"reason":"second rejection"}),
            )?;
            return Ok(Value::Null);
        }
        self.commit(codex_id, "completion_rejected", json!({"open_tasks":open}))?;
        Ok(
            json!({"decision":"block","reason":format!("Completion was not accepted: task memory still has open work ({}). Continue the existing open tasks with the mem tool (next/push, then pop with a result), or report the specific blocker. Do not create a duplicate plan.", open.join(", "))}),
        )
    }
}
