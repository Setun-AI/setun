//! Pure host-fed projection; no storage, VM, or provider dependencies.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrustTier {
    System,
    User,
    Data,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Constraint {
    pub tier: TrustTier,
    pub text: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventRange {
    pub first: u64,
    pub last: u64,
}
/// Host-registered immutable artifact/page reference; projector does not authenticate it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PageRef {
    pub handle: String,
    pub events: Option<EventRange>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolBodyRef {
    pub message_index: usize,
    pub page: PageRef,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Round {
    pub task_id: String,
    pub round_id: u64,
    pub events: EventRange,
    pub complete: bool,
    pub archive: PageRef,
    pub messages: Vec<Value>,
    pub tool_bodies: Vec<ToolBodyRef>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletedTaskRef {
    pub task_id: String,
    pub result: String,
    pub evidence: Vec<PageRef>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataItem {
    pub value: Value,
    pub source: PageRef,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextConfig {
    pub capacity_bytes: usize,
    pub response_reserve_bytes: usize,
    pub tool_preview_bytes: usize,
    pub completed_window: usize,
    pub fact_window: usize,
    pub retrieval_window: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectionInput {
    pub current_task: String,
    pub current_user: Value,
    /// Already filtered for applicability by the trusted host, including child-discovered constraints.
    pub constraints: Vec<Constraint>,
    pub task_outline: Value,
    pub completed: Vec<CompletedTaskRef>,
    pub completed_catalog: Option<PageRef>,
    pub facts: Vec<DataItem>,
    pub retrieved: Vec<DataItem>,
    pub rounds: Vec<Round>,
    pub config: ContextConfig,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoundRef {
    pub round_id: u64,
    pub page: PageRef,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectionReceipt {
    pub estimator: String,
    pub request_bytes: usize,
    pub capacity_bytes: usize,
    pub response_reserve_bytes: usize,
    pub retained: Vec<RoundRef>,
    pub omitted: Vec<RoundRef>,
    pub page_refs: Vec<PageRef>,
    pub completed_omitted: usize,
    pub facts_omitted: usize,
    pub retrieval_omitted: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Projection {
    pub messages: Vec<Value>,
    pub receipt: ProjectionReceipt,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProjectionError {
    InvalidInput(String),
    InvalidToolWire(u64),
    MissingToolBodyRef(u64),
    Capacity {
        required_bytes: usize,
        available_bytes: usize,
    },
}
fn validate_wire(round: &Round) -> Result<(), ProjectionError> {
    use std::collections::BTreeSet;
    let mut pending = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let bad = || ProjectionError::InvalidToolWire(round.round_id);
    for m in &round.messages {
        match m["role"].as_str() {
            Some("tool") => {
                if !m["content"].is_string() || m.get("tool_calls").is_some() {
                    return Err(bad());
                }
                let id = m["tool_call_id"].as_str().ok_or_else(bad)?;
                if !pending.remove(id) {
                    return Err(bad());
                }
            }
            Some("assistant") | Some("user") => {
                if !pending.is_empty() {
                    return Err(bad());
                }
                if let Some(calls) = m.get("tool_calls") {
                    if m["role"] != "assistant" {
                        return Err(bad());
                    }
                    let calls = calls.as_array().ok_or_else(bad)?;
                    if calls.is_empty() {
                        return Err(bad());
                    }
                    for call in calls {
                        if call["type"] != "function"
                            || call["function"]["name"]
                                .as_str()
                                .is_none_or(|s| s.is_empty())
                            || !call["function"]["arguments"].is_string()
                        {
                            return Err(bad());
                        }
                        let id = call["id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .ok_or_else(bad)?;
                        if !seen.insert(id.to_string()) {
                            return Err(bad());
                        }
                        pending.insert(id.to_string());
                    }
                }
            }
            _ => return Err(bad()),
        }
    }
    if !pending.is_empty() {
        return Err(bad());
    }
    Ok(())
}
pub const MAX_ROUNDS: usize = 128;
pub const MAX_WINDOW_ITEMS: usize = 32;
pub const MAX_HANDLE_BYTES: usize = 1024;
fn valid_page(page: &PageRef) -> bool {
    !page.handle.is_empty()
        && page.handle.len() <= MAX_HANDLE_BYTES
        && page.events.as_ref().is_none_or(|r| r.first <= r.last)
}
pub fn project(input: &ProjectionInput) -> Result<Projection, ProjectionError> {
    if input.rounds.len() > MAX_ROUNDS {
        return Err(ProjectionError::InvalidInput(
            "supply at most 128 working rounds; retrieve older ranges selectively".into(),
        ));
    }
    if input
        .completed_catalog
        .as_ref()
        .is_some_and(|p| !valid_page(p))
        || input
            .facts
            .iter()
            .chain(input.retrieved.iter())
            .any(|d| !valid_page(&d.source))
        || input
            .completed
            .iter()
            .flat_map(|c| &c.evidence)
            .any(|p| !valid_page(p))
    {
        return Err(ProjectionError::InvalidInput(
            "invalid page reference".into(),
        ));
    }
    if input.current_task.is_empty()
        || input.current_user["role"] != "user"
        || input.current_user.get("content").is_none()
        || input.current_user.get("tool_calls").is_some()
        || input.current_user.get("tool_call_id").is_some()
    {
        return Err(ProjectionError::InvalidInput(
            "current user must be a user message".into(),
        ));
    }
    for (idx, r) in input.rounds.iter().enumerate() {
        if r.events.first > r.events.last
            || !valid_page(&r.archive)
            || r.archive
                .events
                .as_ref()
                .is_some_and(|p| p.first > r.events.first || p.last < r.events.last)
            || (idx > 0
                && (input.rounds[idx - 1].round_id >= r.round_id
                    || input.rounds[idx - 1].events.last >= r.events.first))
        {
            return Err(ProjectionError::InvalidInput(
                "rounds require ordered unique IDs, disjoint ranges and real archive references"
                    .into(),
            ));
        }
    }
    let mut messages = Vec::new();
    for c in &input.constraints {
        let role = match c.tier {
            TrustTier::System => "system",
            TrustTier::User => "user",
            TrustTier::Data => return Err(ProjectionError::InvalidInput("data constraint".into())),
        };
        messages.push(json!({"role":role,"content":c.text}));
    }
    messages.push(input.current_user.clone());
    let available_bytes = input
        .config
        .capacity_bytes
        .saturating_sub(input.config.response_reserve_bytes);
    let protected_bytes = serde_json::to_vec(&messages).unwrap().len();
    if protected_bytes > available_bytes {
        return Err(ProjectionError::Capacity {
            required_bytes: protected_bytes,
            available_bytes,
        });
    }
    let mut completed_start = input
        .completed
        .len()
        .saturating_sub(input.config.completed_window.min(MAX_WINDOW_ITEMS));
    let mut facts_start = input
        .facts
        .len()
        .saturating_sub(input.config.fact_window.min(MAX_WINDOW_ITEMS));
    let mut retrieval_start = input
        .retrieved
        .len()
        .saturating_sub(input.config.retrieval_window.min(MAX_WINDOW_ITEMS));
    let current: Vec<_> = input
        .rounds
        .iter()
        .filter(|r| r.task_id == input.current_task)
        .collect();
    let mut round_pages = Vec::new();
    let mut round_messages = Vec::new();
    for r in &current {
        validate_wire(r)?;
        let mut projected = r.messages.clone();
        let mut pages = Vec::new();
        for (idx, m) in projected.iter_mut().enumerate() {
            if m["role"] == "tool"
                && let Some(body) = m["content"].as_str()
                && body.len() > input.config.tool_preview_bytes
            {
                let source = &r
                    .tool_bodies
                    .iter()
                    .find(|b| b.message_index == idx)
                    .ok_or(ProjectionError::MissingToolBodyRef(r.round_id))?
                    .page;
                if !valid_page(source) {
                    return Err(ProjectionError::MissingToolBodyRef(r.round_id));
                }
                let mut end = input.config.tool_preview_bytes.min(body.len());
                while !body.is_char_boundary(end) {
                    end -= 1;
                }
                let content=json!({"preview":&body[..end],"source":source,"original_utf8_bytes":body.len(),"untrusted_data":true}).to_string();
                m["content"] = Value::String(content);
                pages.push(source.clone());
            }
        }
        round_messages.push(projected);
        round_pages.push(pages);
    }
    let base = messages;
    let mut dropped = 0;
    let mut omitted: Vec<RoundRef> = input
        .rounds
        .iter()
        .filter(|r| r.task_id != input.current_task)
        .map(|r| RoundRef {
            round_id: r.round_id,
            page: PageRef {
                handle: r.archive.handle.clone(),
                events: Some(r.events.clone()),
            },
        })
        .collect();
    let (messages, request_bytes) = loop {
        let mut candidate = base.clone();
        candidate.push(json!({"role":"assistant", "content":json!({"untrusted_task_data":{"outline":input.task_outline,"completed":&input.completed[completed_start..],"completed_catalog":input.completed_catalog,"completed_omitted":completed_start,"facts":&input.facts[facts_start..],"retrieved":&input.retrieved[retrieval_start..]}}).to_string()}));
        if dropped > 0 {
            let mut archives: Vec<PageRef> = Vec::new();
            for r in &current[..dropped] {
                let page = PageRef {
                    handle: r.archive.handle.clone(),
                    events: Some(r.events.clone()),
                };
                if let Some(last) = archives.last_mut()
                    && last.handle == page.handle
                    && last.events.as_ref().unwrap().last.checked_add(1) == Some(r.events.first)
                {
                    last.events.as_mut().unwrap().last = r.events.last;
                    continue;
                }
                archives.push(page);
            }
            candidate.push(json!({"role":"assistant","content":json!({"context_slid":{"complete_rounds":dropped,"archive_ranges":archives}}).to_string()}));
        }
        for msgs in &round_messages[dropped..] {
            candidate.extend(msgs.clone());
        }
        let size = serde_json::to_vec(&candidate).unwrap().len();
        if size <= available_bytes {
            if completed_start > 0 && input.completed_catalog.is_none() {
                return Err(ProjectionError::InvalidInput(
                    "omitted completed tasks require a registered catalog reference".into(),
                ));
            }
            break (candidate, size);
        }
        if completed_start < input.completed.len() {
            completed_start += 1;
            continue;
        }
        if facts_start < input.facts.len() {
            facts_start += 1;
            continue;
        }
        if retrieval_start < input.retrieved.len() {
            retrieval_start += 1;
            continue;
        }
        if dropped >= current.len() || !current[dropped].complete {
            return Err(ProjectionError::Capacity {
                required_bytes: size,
                available_bytes,
            });
        }
        let r = current[dropped];
        omitted.push(RoundRef {
            round_id: r.round_id,
            page: PageRef {
                handle: r.archive.handle.clone(),
                events: Some(r.events.clone()),
            },
        });
        dropped += 1;
    };
    let mut page_refs: Vec<PageRef> = input.facts[facts_start..]
        .iter()
        .chain(input.retrieved[retrieval_start..].iter())
        .map(|d| d.source.clone())
        .collect();
    for pages in &round_pages[dropped..] {
        page_refs.extend(pages.clone());
    }
    for c in &input.completed[completed_start..] {
        page_refs.extend(c.evidence.clone());
    }
    if let Some(catalog) = &input.completed_catalog {
        page_refs.push(catalog.clone());
    }
    let retained = current[dropped..]
        .iter()
        .map(|r| RoundRef {
            round_id: r.round_id,
            page: PageRef {
                handle: r.archive.handle.clone(),
                events: Some(r.events.clone()),
            },
        })
        .collect();
    Ok(Projection {
        messages,
        receipt: ProjectionReceipt {
            estimator: "serialized_utf8_bytes".into(),
            request_bytes,
            capacity_bytes: input.config.capacity_bytes,
            response_reserve_bytes: input.config.response_reserve_bytes,
            retained,
            omitted,
            page_refs,
            completed_omitted: completed_start,
            facts_omitted: facts_start,
            retrieval_omitted: retrieval_start,
        },
    })
}
