//! Frame boundaries derived from a chat history. Pure: the same history always
//! yields the same frames, so nothing has to be remembered between Codex's
//! full-history resends.
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ROOT: &str = "root";
pub const MAX_FRAMES: usize = 128;
pub const MAX_DEPTH: usize = 16;
pub const MAX_TASK_BYTES: usize = 16384;
pub const MAX_SUMMARY_BYTES: usize = 4096;
/// A task that starts with this was written by the daemon, not the model: the
/// daemon opens a frame for every piece of work (see `auto_push`).
pub const AUTO_PREFIX: &str = "[Setun frame] ";
pub const SOLE_CALL: &str = "frame control must be the only tool call in its response; no transition was recorded. Call it again, alone.";

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The `push_frame` tool call id.
    pub id: String,
    pub parent: String,
    pub task: String,
    /// Index of the round whose assistant message pushed this frame.
    pub push_round: usize,
    /// Index of the round that returned it (the `return_frame` call or a final answer).
    pub return_round: Option<usize>,
    pub summary: String,
    pub evidence: Vec<String>,
    pub unresolved: Vec<String>,
    /// Returned by a plain final answer rather than `return_frame`.
    pub auto: bool,
    /// Opened and closed by task memory (`mem` enter / return effects) instead of
    /// the frame tools. The memory outline, not a frame task message, describes it.
    pub mem: bool,
    /// Opened by the daemon (`auto_push`), not by a model's own `push_frame`.
    pub daemon: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Derived {
    pub frames: Vec<Frame>,
    /// Task (frame id or `root`) each round belongs to.
    pub round_task: Vec<String>,
    /// Replacement tool results for rejected frame calls, keyed by tool call id.
    pub rejected: BTreeMap<String, String>,
    /// Open frame ids, outermost first.
    pub open: Vec<String>,
}
impl Derived {
    pub fn current(&self) -> &str {
        self.open.last().map_or(ROOT, String::as_str)
    }
    pub fn frame(&self, id: &str) -> Option<&Frame> {
        self.frames.iter().find(|f| f.id == id)
    }
}

/// `push_frame` / `return_frame`, however the client namespaces MCP tools
/// (`mcp__setun__push_frame`, `setun.push_frame`, ...).
pub fn frame_tool(name: &str) -> Option<&'static str> {
    ["push_frame", "return_frame"].into_iter().find(|&tool| {
        name == tool
            || name
                .strip_suffix(tool)
                .is_some_and(|prefix| prefix.ends_with(['_', '.', '/']))
    })
}

fn clip(text: &str, cap: usize) -> String {
    let mut end = text.len().min(cap);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .take(32)
        .map(|s| clip(s, 1024))
        .collect()
}

/// The context effect of a `mem` tool result, if it carried one. Codex wraps MCP
/// output in a short header, so the JSON starts at the first brace.
fn mem_effect(result: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(&result[result.find('{')?..]).ok()?;
    let effect = &value["effect"];
    effect["kind"].is_string().then(|| effect.clone())
}

fn is_mem_tool(name: &str) -> bool {
    name == "mem" || name.ends_with("__mem")
}

fn error(text: &str) -> String {
    json!({"error":text}).to_string()
}

/// The `push_frame` call the daemon makes itself when work would otherwise
/// run at the root: with it, every provider request is answered inside a frame.
/// `tool` is the name the client gave the tool, `request` the newest user
/// message. `None` when a frame is open already or no further frame can be
/// opened. Pure: the same history gives the same call.
pub fn auto_push(d: &Derived, tool: &str, request: &str, key: &str) -> Option<Value> {
    if !d.open.is_empty() || d.frames.len() >= MAX_FRAMES {
        return None;
    }
    let earlier = d.frames.iter().filter(|f| f.daemon && f.parent == ROOT).count();
    let lead = if earlier == 0 {
        "Do what the user asks:"
    } else {
        "Continue from the earlier frames, whose results are shown above. Do not repeat finished work. The user's newest message:"
    };
    let task = format!("{AUTO_PREFIX}{lead}\n{}", clip(request, 4096));
    Some(json!({"role":"assistant","content":"","tool_calls":[{
        "id":format!("call_setun_{}_{key}", d.frames.len() + 1),
        "type":"function",
        "function":{"name":tool,"arguments":json!({"task":task}).to_string()}
    }]}))
}

/// `rounds[i]` is one assistant message followed by its tool results.
pub fn derive(rounds: &[Vec<Value>]) -> Derived {
    derive_turns(rounds, &[], 0)
}

pub const INTERRUPTED: &str = "Interrupted: the user sent a new message before this frame finished. Its work so far is in the transcript.";

/// A daemon-opened frame belongs to one user turn. When the next user message
/// arrives while it is still open, it returns as interrupted (with every frame
/// inside it), so the new message gets a frame of its own.
fn close_interrupted(d: &mut Derived, stack: &mut Vec<usize>, last_round: usize) {
    if !stack.first().is_some_and(|&f| d.frames[f].daemon) {
        return;
    }
    while let Some(f) = stack.pop() {
        let frame = &mut d.frames[f];
        frame.return_round = Some(last_round.max(frame.push_round));
        frame.summary = INTERRUPTED.to_string();
        frame.auto = true;
    }
}

/// `derive` with the user turns known: `round_turn[i]` is the number of user
/// messages before round `i`, `users` the number of user messages in all.
pub fn derive_turns(rounds: &[Vec<Value>], round_turn: &[usize], users: usize) -> Derived {
    let mut d = Derived::default();
    let mut stack: Vec<usize> = Vec::new();
    for (index, round) in rounds.iter().enumerate() {
        if index > 0 && round_turn.get(index).is_some_and(|turn| round_turn[index - 1] != *turn) {
            close_interrupted(&mut d, &mut stack, index - 1);
        }
        d.round_task.push(
            stack
                .last()
                .map_or_else(|| ROOT.to_string(), |&f| d.frames[f].id.clone()),
        );
        let assistant = &round[0];
        let calls: Vec<&Value> = assistant["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        if calls.is_empty() {
            // A plain final answer returns every open frame, innermost first.
            // Task-memory frames stay: only a memory return closes them.
            let text = assistant["content"].as_str().unwrap_or("");
            while let Some(&f) = stack.last() {
                if d.frames[f].mem {
                    break;
                }
                stack.pop();
                let frame = &mut d.frames[f];
                frame.return_round = Some(index);
                frame.summary = clip(text, MAX_SUMMARY_BYTES);
                frame.auto = true;
            }
            continue;
        }
        for call in &calls {
            let name = call["function"]["name"].as_str().unwrap_or("");
            let id = call["id"].as_str().unwrap_or("").to_string();
            if is_mem_tool(name) && calls.len() == 1 {
                // The memory guest already validated the transition; mirror it.
                let effect = round
                    .iter()
                    .skip(1)
                    .find(|m| m["tool_call_id"] == id.as_str())
                    .and_then(|m| mem_effect(m["content"].as_str().unwrap_or("")));
                match effect.as_ref().and_then(|e| e["kind"].as_str()) {
                    Some("enter") if d.frames.len() < MAX_FRAMES * 8 => {
                        let parent = stack
                            .last()
                            .map_or_else(|| ROOT.to_string(), |&f| d.frames[f].id.clone());
                        stack.push(d.frames.len());
                        d.frames.push(Frame {
                            id,
                            parent,
                            task: effect.as_ref().unwrap()["task_id"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            push_round: index,
                            return_round: None,
                            summary: String::new(),
                            evidence: vec![],
                            unresolved: vec![],
                            auto: false,
                            mem: true,
                            daemon: false,
                        });
                    }
                    Some("return") if stack.last().is_some_and(|&f| d.frames[f].mem) => {
                        let effect = effect.as_ref().unwrap();
                        let frame = &mut d.frames[stack.pop().unwrap()];
                        frame.return_round = Some(index);
                        frame.summary = clip(effect["result"].as_str().unwrap_or(""), MAX_SUMMARY_BYTES);
                        frame.evidence = strings(&effect["evidence"]);
                        frame.unresolved = strings(&effect["unresolved"]);
                    }
                    _ => {}
                }
                continue;
            }
            let Some(tool) = frame_tool(name) else {
                continue;
            };
            if calls.len() != 1 {
                d.rejected.insert(id, error(SOLE_CALL));
                continue;
            }
            let args: Value =
                serde_json::from_str(call["function"]["arguments"].as_str().unwrap_or("{}"))
                    .unwrap_or(Value::Null);
            if tool == "push_frame" {
                let task = args["task"].as_str().unwrap_or("");
                let problem = if task.is_empty() {
                    Some("push_frame needs a non-empty task string")
                } else if task.len() > MAX_TASK_BYTES {
                    Some("push_frame task exceeds 16384 bytes")
                } else if d.frames.len() >= MAX_FRAMES {
                    Some("frame cap reached (128 frames in this session)")
                } else if stack.len() >= MAX_DEPTH {
                    Some("frame nesting cap reached (16 levels)")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    d.rejected.insert(id, error(problem));
                    continue;
                }
                let parent = stack
                    .last()
                    .map_or_else(|| ROOT.to_string(), |&f| d.frames[f].id.clone());
                stack.push(d.frames.len());
                d.frames.push(Frame {
                    id,
                    parent,
                    task: task.to_string(),
                    push_round: index,
                    return_round: None,
                    summary: String::new(),
                    evidence: vec![],
                    unresolved: vec![],
                    auto: false,
                    mem: false,
                    daemon: task.starts_with(AUTO_PREFIX),
                });
            } else {
                let summary = args["summary"].as_str().unwrap_or("");
                let problem = if stack.last().is_none_or(|&f| d.frames[f].mem) {
                    Some("no frame is open; return_frame is only valid inside a frame opened by push_frame")
                } else if summary.is_empty() {
                    Some("return_frame needs a non-empty summary string")
                } else if summary.len() > MAX_SUMMARY_BYTES {
                    Some("return_frame summary exceeds 4096 bytes; shorten it and call again")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    d.rejected.insert(id, error(problem));
                    continue;
                }
                let frame = &mut d.frames[stack.pop().unwrap()];
                frame.return_round = Some(index);
                frame.summary = summary.to_string();
                frame.evidence = strings(&args["evidence"]);
                frame.unresolved = strings(&args["unresolved"]);
            }
        }
    }
    if !rounds.is_empty() && round_turn.last().is_some_and(|turn| *turn < users) {
        close_interrupted(&mut d, &mut stack, rounds.len() - 1);
    }
    d.open = stack.iter().map(|&f| d.frames[f].id.clone()).collect();
    d
}
