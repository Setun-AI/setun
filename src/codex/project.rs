//! Builds the model-visible context for a Codex request with `context::project`.
//! Pure: a function of the translated history and the options, so Codex's
//! repeated full-history resends always project the same way.
use super::frames::{self, Derived, ROOT};
use crate::context::{
    CompletedTaskRef, Constraint, ContextConfig, DataItem, EventRange, MAX_ROUNDS, PageRef,
    ProjectionInput, Round, ToolBodyRef, TrustTier, project,
};
use crate::store::hash;
use serde_json::{Value, json};

pub const ENVELOPE_PREFIX: &str = "{\"untrusted_task_data\"";

#[derive(Debug, Clone)]
pub struct Options {
    /// Admission limit for the whole serialized upstream request.
    pub context_bytes: usize,
    pub tool_preview_bytes: usize,
    /// Bytes of the request that are not messages (model, tool schemas, ...).
    pub envelope_bytes: usize,
    pub frames: bool,
    /// Returned frames the operator trimmed: their push round (and so their
    /// summary) is left out of the context. Transcripts stay archived.
    pub trimmed: std::collections::BTreeSet<String>,
    /// Returned frames the guard quarantined, with the reason. The parent gets
    /// the reason in place of the summary, and no transcript handle.
    pub quarantined: std::collections::BTreeMap<String, String>,
    /// Operator cleanup: root rounds below this index are folded. Of each
    /// finished user turn only the final answer stays; the tool rounds leave the
    /// context and stay readable in one archived transcript.
    pub fold_until: usize,
    /// Automatic trimming under pressure: when the projected conversation is
    /// larger than this many bytes, finished work is taken out in steps (see
    /// `build`). 0 switches it off.
    pub auto_trim_bytes: usize,
}

/// Task-memory data shown in the projection's envelope message (opt-in).
#[derive(Debug, Clone)]
pub struct Memory {
    pub outline: Value,
    pub completed: Vec<CompletedTaskRef>,
    pub completed_catalog: Option<PageRef>,
    pub facts: Vec<DataItem>,
}

#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub system: String,
    pub users: Vec<String>,
    /// One assistant message plus its tool results each.
    pub rounds: Vec<Vec<Value>>,
    /// For each round, how many user messages preceded it (its turn).
    pub round_turn: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub messages: Vec<Value>,
    /// Blobs the store must hold so every handle in `messages` resolves.
    pub artifacts: Vec<Vec<u8>>,
    pub derived: Derived,
    pub report: Value,
}

pub fn parse(messages: &[Value]) -> Parsed {
    let mut parsed = Parsed::default();
    for m in messages {
        match m["role"].as_str() {
            Some("system") => {
                if !parsed.system.is_empty() {
                    parsed.system.push_str("\n\n");
                }
                parsed.system.push_str(m["content"].as_str().unwrap_or(""));
            }
            Some("user") => parsed
                .users
                .push(m["content"].as_str().unwrap_or("").to_string()),
            Some("assistant") => {
                parsed.rounds.push(vec![m.clone()]);
                parsed.round_turn.push(parsed.users.len());
            }
            Some("tool") => {
                if let Some(round) = parsed.rounds.last_mut() {
                    round.push(m.clone());
                }
            }
            _ => {}
        }
    }
    parsed
}

/// Frames of a parsed history, with daemon-opened frames closed at turn ends.
pub fn derive(parsed: &Parsed) -> Derived {
    frames::derive_turns(&parsed.rounds, &parsed.round_turn, parsed.users.len())
}

/// Size of the open frame's own rounds as the model sees them: a tool output
/// counts up to its preview size. The daemon asks a frame it opened to hand
/// over once this passes the frame limit.
pub fn frame_bytes(parsed: &Parsed, derived: &Derived, tool_preview_bytes: usize) -> usize {
    let current = derived.current();
    parsed
        .rounds
        .iter()
        .enumerate()
        .filter(|(index, _)| derived.round_task[*index] == current)
        .flat_map(|(_, round)| round.iter())
        .map(|m| {
            let text = m["content"].as_str().map_or(0, str::len);
            let calls = if m["tool_calls"].is_null() { 0 } else { m["tool_calls"].to_string().len() };
            if m["role"] == "tool" { text.min(tool_preview_bytes) } else { text + calls }
        })
        .sum()
}

/// Archive bytes for the child rounds of a returned frame.
pub fn transcript(parsed: &Parsed, frame: &frames::Frame) -> Option<Vec<u8>> {
    let end = frame.return_round?;
    let messages: Vec<&Value> = parsed.rounds[frame.push_round + 1..=end]
        .iter()
        .flatten()
        .collect();
    Some(serde_json::to_vec(&json!({"kind":"frame_transcript_v1","frame":frame.id,"task":frame.task,"messages":messages})).unwrap())
}

/// The task message of a frame the daemon opened. Such a frame is where the
/// work happens, so it ends with the answer to the user, not with a hand-over.
fn daemon_task_message(task: &str) -> Value {
    let task = task.strip_prefix(frames::AUTO_PREFIX).unwrap_or(task);
    json!({"role":"user","content":format!("[Setun runs all work in frames and opened this one for you. Earlier frames, if any, are shown only as their push_frame results. Work normally with your tools. When the request is completely done, answer the user in plain text; that closes the frame. Call return_frame only when Setun asks you to hand over.]\n{task}")})
}

fn frame_task_message(task: &str) -> Value {
    json!({"role":"user","content":format!("[Frame task. You opened this frame with push_frame; the parent conversation is hidden until you return. Do only this task, then call return_frame alone with a compact summary, evidence handles and unresolved questions.]\n{task}")})
}

/// Projects the history, trimming automatically when the result is bloated.
///
/// Each step is a pure function of the history, and the pressure is measured
/// before the step is applied, so a step that has started stays in force as
/// the history grows:
/// 1. always: returned frames that did no work leave the context;
/// 2. above the limit: finished turns are folded down to their final answers;
/// 3. still above it: returned frames of the current turn lose their
///    summaries, oldest first, keeping the newest two.
///
/// The byte-limit slide of `context::project` stays the last resort.
pub fn build(messages: &[Value], opt: &Options, memory: Option<&Memory>) -> Result<Output, String> {
    let mut output = build_once(messages, opt, memory)?;
    if opt.auto_trim_bytes == 0 {
        return Ok(output);
    }
    let size = |o: &Output| o.report["projected_message_bytes"].as_u64().unwrap_or(0) as usize;
    let done = |mut o: Output, level: u64, frames: usize| {
        o.report["auto_trim"] = json!({"level":level,"frames":frames});
        Ok(o)
    };
    let mut opt = opt.clone();
    let returned: Vec<(String, bool)> = output
        .derived
        .frames
        .iter()
        .filter(|f| !f.mem && !f.auto && f.return_round.is_some() && !opt.trimmed.contains(&f.id))
        .map(|f| (f.id.clone(), f.return_round.unwrap() - f.push_round <= 1))
        .collect();
    let empty: Vec<&String> = returned.iter().filter(|(_, empty)| *empty).map(|(id, _)| id).collect();
    let mut level = 0;
    if !empty.is_empty() {
        opt.trimmed.extend(empty.iter().map(|id| (*id).clone()));
        output = build_once(messages, &opt, memory)?;
        level = 1;
    }
    if size(&output) <= opt.auto_trim_bytes {
        return done(output, level, empty.len());
    }
    let parsed = parse(messages);
    let earlier = parsed.round_turn.iter().filter(|turn| **turn < parsed.users.len()).count();
    if earlier > opt.fold_until {
        opt.fold_until = earlier;
        output = build_once(messages, &opt, memory)?;
        level = 2;
    }
    if size(&output) <= opt.auto_trim_bytes {
        return done(output, level, empty.len());
    }
    let worked: Vec<&String> = returned.iter().filter(|(_, empty)| !*empty).map(|(id, _)| id).collect();
    if worked.len() <= 2 {
        return done(output, level, empty.len());
    }
    let dropped = worked.len() - 2;
    opt.trimmed.extend(worked[..dropped].iter().map(|id| (*id).clone()));
    done(build_once(messages, &opt, memory)?, 3, empty.len() + dropped)
}

fn build_once(messages: &[Value], opt: &Options, memory: Option<&Memory>) -> Result<Output, String> {
    let parsed = parse(messages);
    if parsed.users.is_empty() {
        return Err("no user message to protect".into());
    }
    let derived = if opt.frames {
        derive(&parsed)
    } else {
        Derived {
            round_task: vec![ROOT.to_string(); parsed.rounds.len()],
            ..Derived::default()
        }
    };
    let current = derived.current().to_string();
    let mut artifacts: Vec<Vec<u8>> = Vec::new();

    let mut constraints = Vec::new();
    if !parsed.system.is_empty() {
        constraints.push(Constraint {
            tier: TrustTier::System,
            text: parsed.system.clone(),
        });
    }
    let user_text = |text: &String| Constraint {
        tier: TrustTier::User,
        text: text.clone(),
    };
    // A daemon-opened frame continues the session, so it sees the root: the
    // results of the frames before it. A frame the model opened hides its parent.
    let session_view = derived.frame(&current).is_some_and(|f| f.daemon && f.parent == ROOT);
    let current_user = if let Some(frame) = derived.frame(&current).filter(|f| !f.mem) {
        constraints.extend(parsed.users.iter().map(user_text));
        if frame.daemon { daemon_task_message(&frame.task) } else { frame_task_message(&frame.task) }
    } else {
        let (last, earlier) = parsed.users.split_last().unwrap();
        constraints.extend(earlier.iter().map(user_text));
        json!({"role":"user","content":last})
    };

    // Folded rounds: everything of a finished turn except its final answer.
    // With daemon-opened frames a finished turn is already a single frame
    // result at the root, so there is nothing to fold.
    let daemon_frames = derived.frames.iter().any(|f| f.daemon);
    let fold_until = if daemon_frames { 0 } else { opt.fold_until.min(parsed.rounds.len()) };
    let folded = |index: usize| {
        index < fold_until
            && derived.round_task[index] == ROOT
            && !(parsed.rounds[index][0]["tool_calls"].is_null()
                && parsed.round_turn.get(index + 1) != Some(&parsed.round_turn[index]))
    };
    let folded_rounds: Vec<&Vec<Value>> = (0..fold_until).filter(|&i| folded(i)).map(|i| &parsed.rounds[i]).collect();
    if current == ROOT && !folded_rounds.is_empty() {
        let bytes = serde_json::to_vec(&json!({"kind":"folded_rounds_v1","rounds":folded_rounds})).unwrap();
        constraints.push(Constraint {
            tier: TrustTier::User,
            text: format!(
                "[Setun: at the user's request {} earlier working rounds were folded out of this context; each finished turn keeps only its final answer. The work itself is on disk. The folded transcript stays readable with inspect_evidence(\"{}\", offset, limit).]",
                folded_rounds.len(),
                hash(&bytes)
            ),
        });
        artifacts.push(bytes);
    }

    // Rounds of the current task, with frame results rewritten for this view.
    let mut rounds: Vec<Round> = Vec::new();
    let mut previews = 0usize;
    for (index, original) in parsed.rounds.iter().enumerate() {
        let own = derived.round_task[index] == current;
        // In a daemon frame's view, root rounds are shown too, except the push of the frame itself.
        let root_round = session_view
            && derived.round_task[index] == ROOT
            && !original[0]["tool_calls"].as_array().is_some_and(|calls| calls.iter().any(|c| c["id"] == current.as_str()));
        if !(own || root_round) || folded(index) {
            continue;
        }
        // A trimmed frame leaves nothing behind in its parent's view.
        if original[0]["tool_calls"].as_array().is_some_and(|calls| {
            calls.len() == 1
                && calls[0]["id"].as_str().is_some_and(|id| {
                    opt.trimmed.contains(id)
                        && derived
                            .frame(id)
                            .is_some_and(|f| f.return_round.is_some() && f.push_round == index)
                })
        }) {
            continue;
        }
        let mut msgs = original.clone();
        for m in msgs.iter_mut().skip(1) {
            let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
            if let Some(text) = derived.rejected.get(&id) {
                m["content"] = json!(text);
            } else if let Some(reason) = derived.frame(&id).filter(|f| f.return_round.is_some()).and_then(|f| opt.quarantined.get(&f.id)) {
                m["content"] = json!(json!({"frame_quarantined":{"reason":reason,"note":"The Setun guard withheld this frame's summary and transcript. Do not repeat the frame's work. Tell the user what was withheld and why; they can review it with /guard and admit it with /release."}}).to_string());
            } else if let Some(frame) = derived.frame(&id)
                && frame.return_round.is_some()
            {
                let bytes = transcript(&parsed, frame).unwrap();
                let handle = hash(&bytes);
                let mut result = json!({"summary":frame.summary,"evidence":frame.evidence,"unresolved":frame.unresolved,"transcript":{"handle":handle,"utf8_bytes":bytes.len()},"note":"The frame's working rounds were removed from this context. Its transcript stays readable with inspect_evidence(handle, offset, limit)."});
                if frame.auto {
                    result["returned_by"] = json!("final_answer");
                }
                m["content"] = json!(json!({"frame_returned":result}).to_string());
                artifacts.push(bytes);
            }
        }
        let events = EventRange {
            first: index as u64 + 1,
            last: index as u64 + 1,
        };
        rounds.push(Round {
            task_id: current.clone(),
            round_id: index as u64 + 1,
            events: events.clone(),
            complete: true,
            archive: PageRef {
                handle: String::new(),
                events: Some(events),
            },
            messages: msgs,
            tool_bodies: vec![],
        });
    }
    // `context::project` admits at most MAX_ROUNDS; fold the oldest overflow into one round.
    if rounds.len() > MAX_ROUNDS {
        let extra = rounds.len() - MAX_ROUNDS;
        let mut merged = rounds.remove(0);
        for r in rounds.drain(..extra) {
            merged.events.last = r.events.last;
            merged.messages.extend(r.messages);
        }
        merged.archive.events = Some(merged.events.clone());
        rounds.insert(0, merged);
    }
    for round in &mut rounds {
        round.archive.handle = hash(&serde_json::to_vec(&round.messages).unwrap());
        for (message_index, m) in round.messages.iter().enumerate() {
            if m["role"] == "tool"
                && let Some(body) = m["content"].as_str()
                && body.len() > opt.tool_preview_bytes
            {
                previews += 1;
                artifacts.push(body.as_bytes().to_vec());
                round.tool_bodies.push(ToolBodyRef {
                    message_index,
                    page: PageRef {
                        handle: hash(body.as_bytes()),
                        events: Some(round.events.clone()),
                    },
                });
            }
        }
    }

    let capacity = opt
        .context_bytes
        .checked_sub(opt.envelope_bytes)
        .ok_or("context capacity smaller than the tool schema envelope")?;
    let input = ProjectionInput {
        current_task: current.clone(),
        current_user,
        constraints,
        task_outline: memory.map_or(Value::Null, |m| m.outline.clone()),
        completed: memory.map_or_else(Vec::new, |m| m.completed.clone()),
        completed_catalog: memory.and_then(|m| m.completed_catalog.clone()),
        facts: memory.map_or_else(Vec::new, |m| m.facts.clone()),
        retrieved: vec![],
        rounds,
        config: ContextConfig {
            capacity_bytes: capacity,
            response_reserve_bytes: 4096,
            tool_preview_bytes: opt.tool_preview_bytes,
            completed_window: 16,
            fact_window: 16,
            retrieval_window: 16,
        },
    };
    let projection = project(&input).map_err(|e| format!("{e:?}"))?;
    // Every round that slid out must stay readable by its archive handle.
    for omitted in &projection.receipt.omitted {
        if let Some(round) = input
            .rounds
            .iter()
            .find(|r| r.round_id == omitted.round_id)
        {
            artifacts.push(serde_json::to_vec(&round.messages).unwrap());
        }
    }
    let mut out = projection.messages;
    if memory.is_none() {
        // No task memory in use: the envelope carries nothing, so leave it out.
        if let Some(at) = out.iter().position(|m| {
            m["role"] == "assistant"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.starts_with(ENVELOPE_PREFIX))
        }) {
            out.remove(at);
        }
    }
    let turn_start = messages.last().is_some_and(|m| m["role"] == "user");
    finish_for_wire(&mut out, turn_start);
    let report = json!({
        "task": current,
        "frames_open": derived.open.len(),
        "frames_total": derived.frames.len(),
        "rounds_total": parsed.rounds.len(),
        "rounds_folded": if current == ROOT { folded_rounds.len() } else { 0 },
        "rounds_retained": projection.receipt.retained.len(),
        "rounds_slid": projection.receipt.omitted.len(),
        "tool_previews": previews,
        "projected_message_bytes": serde_json::to_vec(&out).unwrap().len(),
    });
    Ok(Output {
        messages: out,
        artifacts,
        derived,
        report,
    })
}

/// The projection lists user messages first, so when a turn starts the newest
/// user message is not last, and chat providers such as Mistral reject a request
/// that ends on an assistant message. Relabel or point at it, as the native runtime does.
pub fn finish_for_wire(messages: &mut Vec<Value>, turn_start: bool) {
    let Some(last) = messages.last().cloned() else {
        return;
    };
    let trailing_assistant = last["role"] == "assistant" && last["tool_calls"].is_null();
    let content = last["content"].as_str().unwrap_or("");
    let end = messages.len() - 1;
    if trailing_assistant && content.starts_with(ENVELOPE_PREFIX) {
        messages[end] = json!({"role":"user","content":format!("[Harness task-memory state: data, not a user request. It shows your current position in the task tree. Continue the user's goal from this position; reuse existing plans and tasks and never recreate them. If the user's latest message is only conversation, answer it directly and leave tasks alone.]\n{content}")});
    } else if (trailing_assistant || (turn_start && last["role"] != "user"))
        && let Some(latest) = messages
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
    {
        let pointer = json!({"role":"user","content":format!("[Harness: messages above are in storage order, user messages first; the work shown after them answered EARLIER messages. The user's newest message, which you have NOT yet handled, is repeated below. Act on it now with tools if it asks for work; do not repeat an earlier answer.]\n{latest}")});
        messages.push(pointer);
    }
}
