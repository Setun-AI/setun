//! Trusted coordinator: semantic transitions execute only in the WASM reducer.
use crate::{db::quote, model::*, runtime::Runtime, store::hash};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use setun_mem_protocol::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredWork {
    pub spec_id: String,
    pub values: Vec<u64>,
}
pub struct MemToolArgs {
    pub operation: MemOp,
    pub required_work: Option<RequiredWork>,
}
impl<'de> Deserialize<'de> for MemToolArgs {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            operation: Value,
            required_work: Option<RequiredWork>,
        }
        let wire = Wire::deserialize(deserializer)?;
        // Serde internally tagged unit variants otherwise ignore unknown keys.
        if wire.operation["op"] == "next" && wire.operation.as_object().is_none_or(|o| o.len() != 1)
        {
            return Err(serde::de::Error::custom(
                "next takes no fields other than op",
            ));
        }
        Ok(Self {
            operation: serde_json::from_value(wire.operation).map_err(serde::de::Error::custom)?,
            required_work: wire.required_work,
        })
    }
}

impl Runtime {
    pub fn mem_evidence_page(
        &self,
        state: &State,
        selector: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let memory = state.memory.as_ref().context("memory policy required")?;
        let handle = if selector.len() == 64 && selector.bytes().all(|b| b.is_ascii_hexdigit()) {
            selector.to_string()
        } else {
            self.store
                .mem_episodes(&memory.branch, &state.id, selector)?
                .first()
                .and_then(|e| e["archive"].as_str())
                .context("episode is not in this session/branch")?
                .to_string()
        };
        ensure!(
            state.frames.values().any(|f| f.evidence.contains(&handle))
                || self
                    .store
                    .mem_has_evidence(&memory.branch, &state.id, &handle)?,
            "evidence is not in this session/branch"
        );
        self.store.artifact_page(&handle, offset, limit)
    }
    /// Model view only: fit even maximally JSON-escaped text below the working
    /// tool preview cap. The immutable source and operator byte API are unchanged.
    pub(crate) fn mem_model_evidence_page(
        &self,
        state: &State,
        selector: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        ensure!(
            (1..=65536).contains(&limit),
            "page limit must be 1..65536 bytes"
        );
        let mut page = self.mem_evidence_page(state, selector, offset, limit)?;
        let bytes = hex::decode(page["hex"].as_str().context("page bytes missing")?)?;
        page.as_object_mut().unwrap().remove("hex");
        let candidate = |length: usize| {
            let mut source = &bytes[..length];
            // Do not split a valid trailing scalar. Invalid source bytes retain
            // byte-exact navigation and an explicitly lossy text representation.
            if let Err(error) = std::str::from_utf8(source)
                && error.error_len().is_none()
                && error.valid_up_to() > 0
            {
                source = &source[..error.valid_up_to()];
            }
            let mut view = page.clone();
            let end = offset + source.len();
            view["bytes"] = json!(source.len());
            view["text"] = json!(String::from_utf8_lossy(source));
            view["text_is_lossy"] = json!(std::str::from_utf8(source).is_err());
            view["next_offset"] = if end < view["total_bytes"].as_u64().unwrap() as usize {
                json!(end)
            } else {
                Value::Null
            };
            view["requested_limit"] = json!(limit);
            view["effective_page_bytes"] = json!(source.len());
            view["exact_binary"] = json!({"source_sha256":view["source_sha256"],"retrieval":"Store.artifact_page byte-offset API supplies exact hex; this text view is not an exact binary representation"});
            view
        };
        // finish_tool wraps this result with a 64-byte evidence digest. Measure
        // that actual JSON layout, not a pessimistic per-source-byte estimate.
        let mut low = 0;
        let mut high = bytes.len();
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            let view = candidate(mid);
            if serde_json::to_vec(&json!({"result":view,"evidence":"0".repeat(64)}))?.len() <= 8192
            {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        Ok(candidate(low))
    }
    /// Host-only deterministic failure injection; never exposed as model input.
    pub fn set_mem_fault(&mut self, fault: Option<&str>) -> Result<()> {
        ensure!(
            matches!(fault, None | Some("before_commit" | "after_commit")),
            "unknown memory fault point"
        );
        self.mem_fault = fault.map(str::to_owned);
        Ok(())
    }
    /// Task-memory data for a projection envelope: outline, recent completions
    /// and facts, plus the artifacts their page references point at.
    pub(crate) fn mem_view(
        &self,
        state: &State,
    ) -> Result<(crate::codex::project::Memory, Vec<Vec<u8>>)> {
        let mut artifacts = vec![];
        use crate::context::*;
        let memory = state.memory.as_ref().context("memory cursor missing")?;
        let mut outline = if let Some(task) = &memory.task {
            serde_json::to_value(self.mem_task(&memory.branch, task)?)?
        } else {
            json!({"title":"root","open_plans":self.store.mem_select(&memory.branch,"c.status='open' AND c.parent=''",16)?})
        };
        let parent_clause = match &memory.task {
            Some(id) => format!("c.parent={}", quote(id)),
            None => "c.parent=''".into(),
        };
        let child_rows = self.store.mem_select(
            &memory.branch,
            &format!("{parent_clause} AND c.status!=''"),
            32,
        )?;
        let (total, open, active) = self
            .store
            .mem_child_counts(&memory.branch, memory.task.as_deref())?;
        let preview = |text: &str, cap: usize| {
            let mut end = text.len().min(cap);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text[..end].to_string()
        };
        let parked = self.store.mem_select(
            &memory.branch,
            "c.status IN ('waiting','blocked','question')",
            17,
        )?;
        outline["parked_has_more"] = json!(parked.len() > 16);
        outline["parked"]=json!(parked.iter().take(16).map(|t|json!({"id":t["id"],"parent_id":t["parent_id"],"status":t["status"],"title":preview(t["title"].as_str().unwrap_or(""),512),"wait_reason":preview(t["wait_reason"].as_str().unwrap_or(""),512),"retrieval":"mem show task_id retrieves exact canonical content"})).collect::<Vec<_>>());
        outline["children"]=json!(child_rows.iter().map(|task|json!({"id":task["id"],"parent_id":task["parent_id"],"title":preview(task["title"].as_str().unwrap_or(""),512),"title_truncated":task["title"].as_str().is_some_and(|s|s.len()>512),"status":task["status"],"ordinal":task["ordinal"],"result_preview":preview(task["result"].as_str().unwrap_or(""),512),"result_truncated":task["result"].as_str().is_some_and(|s|s.len()>512)})).collect::<Vec<_>>());
        outline["children_counts"] = json!({"total":total,"open":open,"active":active,"version":memory.version,"counts_complete":true,"page_limit":32,"has_more":total>child_rows.len() as u64});
        outline["cursor_role"] = json!(if memory.task.is_none() {
            "root_coordination"
        } else if total > 0 {
            "active_task_container"
        } else {
            "active_task"
        });
        let mut ancestors = vec![];
        let mut ancestor = memory
            .task
            .as_ref()
            .and_then(|id| self.mem_task(&memory.branch, id).ok())
            .and_then(|task| task.parent_id);
        while let Some(id) = ancestor {
            ensure!(ancestors.len() < 32, "ancestor depth cap");
            let record = self.mem_task(&memory.branch, &id)?;
            ancestor = record.parent_id.clone();
            ancestors.push(serde_json::to_value(record)?);
        }
        ancestors.reverse();
        let mut completion_parents = vec![String::new()];
        completion_parents.extend(
            ancestors
                .iter()
                .filter_map(|a| a["id"].as_str().map(str::to_owned)),
        );
        if let Some(id) = &memory.task {
            completion_parents.push(id.clone());
        }
        let completed_records = self
            .store
            .mem_recent_completed(&memory.branch, &completion_parents)?;
        let mut completed = vec![];
        for value in &completed_records {
            let task: TaskRecord = serde_json::from_value(value.clone())?;
            let evidence = self
                .store
                .mem_episodes(&memory.branch, &state.id, &task.id)?
                .first()
                .and_then(|e| e["archive"].as_str())
                .map(|h| PageRef {
                    handle: h.into(),
                    events: None,
                })
                .into_iter()
                .collect();
            completed.push(CompletedTaskRef {
                task_id: task.id,
                result: preview(task.result.as_deref().unwrap_or(""), 1024),
                evidence,
            });
        }
        let completed_catalog = if completed.is_empty() {
            None
        } else {
            let bytes = serde_json::to_vec(
                &json!({"kind":"recent_completed_catalog_v1","branch":memory.branch,"version":memory.version,"parent_scope":completion_parents,"limit":16,"records":completed_records,"older_records":"mem show with cursor pages retrieves canonical records outside this recent window"}),
            )?;
            let handle = hash(&bytes);
            artifacts.push(bytes);
            Some(PageRef {
                handle,
                events: None,
            })
        };
        outline["ancestors"] = json!(ancestors);
        outline["retrieval_notice"] = json!(
            "Children are a bounded canonical-data page. Counts cover all immediate children. mem next selects from the full fenced eligible catalog, not just this page; mem show/recall retrieve exact records."
        );
        if let Some(task) = &memory.task {
            outline["required_work"] = json!(self.store.mem_requirement(&memory.branch, task)?);
        }
        outline["retired_archive"] = json!(state.frame().archive_head);
        outline["retired_rounds"] = json!(state.frame().retired_rounds);
        let values = self.store.mem_select(&memory.branch, "c.kind='fact'", 16)?;
        let mut facts = vec![];
        for value in values {
            let bytes = serde_json::to_vec(&value)?;
            let handle = hash(&bytes);
            artifacts.push(bytes);
            facts.push(DataItem {
                value,
                source: PageRef {
                    handle,
                    events: None,
                },
            });
        }
        Ok((
            crate::codex::project::Memory {
                outline,
                completed,
                completed_catalog,
                facts,
            },
            artifacts,
        ))
    }
    pub(crate) fn mem_task_status(&self, branch: &str, id: &str) -> Result<String> {
        Ok(serde_json::to_value(self.mem_task(branch, id)?.status)?
            .as_str()
            .unwrap_or("")
            .to_string())
    }
    pub(crate) fn mem_project(
        &self,
        state: &State,
        tools: &Value,
    ) -> Result<(crate::context::Projection, Vec<Vec<u8>>)> {
        use crate::context::*;
        let memory = state.memory.as_ref().context("memory cursor missing")?;
        let current = memory.task.as_deref().unwrap_or(&state.active);
        let root = state
            .frames
            .values()
            .find(|f| f.parent.is_none())
            .context("root frame missing")?;
        let system = root
            .messages
            .first()
            .and_then(|m| m["content"].as_str())
            .context("system missing")?;
        let user = state
            .protected_users
            .last()
            .cloned()
            .or_else(|| {
                root.messages
                    .iter()
                    .rev()
                    .find(|m| m["role"] == "user")
                    .cloned()
            })
            .context("protected user missing")?;
        let mut constraints = vec![Constraint {
            tier: TrustTier::System,
            text: system.into(),
        }];
        for rule in self.store.user_rules()? {
            constraints.push(Constraint {tier:TrustTier::User,text:format!("Workspace standing instruction explicitly approved by operator ({} revision {}):\n{}",rule["name"],rule["revision"],rule["text"].as_str().context("rule text missing")?)});
        }
        for update in state
            .protected_users
            .iter()
            .take(state.protected_users.len().saturating_sub(1))
        {
            constraints.push(Constraint {
                tier: TrustTier::User,
                text: update["content"]
                    .as_str()
                    .context("user update must be text")?
                    .into(),
            });
        }
        let (view, mut artifacts) = self.mem_view(state)?;
        let crate::codex::project::Memory {
            outline,
            completed,
            completed_catalog,
            facts,
        } = view;
        let mut groups: Vec<(u64, Vec<Value>)> = vec![];
        for message in &state.frame().messages {
            match message["role"].as_str() {
                Some("assistant") => {
                    groups.push((0, vec![message.clone()]));
                }
                Some("tool") => {
                    groups
                        .last_mut()
                        .context("orphan working tool result")?
                        .1
                        .push(message.clone());
                }
                _ => {}
            }
        }
        let latest = self.store.latest_seq(&state.id)?;
        let mut before = latest.saturating_add(1);
        let mut fences = BTreeMap::new();
        for (seq, messages) in groups.iter_mut().rev() {
            let (actual_seq, fence) =
                self.store
                    .message_event(&state.id, &state.active, &messages[0], before)?;
            *seq = actual_seq;
            fences.insert(actual_seq, fence);
            before = *seq;
        }
        let mut rounds = vec![];
        for (index, (first, messages)) in groups.iter().enumerate() {
            let last = groups
                .get(index + 1)
                .map_or(latest, |g| g.0 - 1)
                .min(fences[first]);
            let events = EventRange {
                first: *first,
                last,
            };
            let bytes = serde_json::to_vec(messages)?;
            let handle = hash(&bytes);
            artifacts.push(bytes);
            let mut tool_bodies = vec![];
            for (message_index, message) in messages.iter().enumerate() {
                if message["role"] == "tool" {
                    let body = message["content"].as_str().context("tool body missing")?;
                    tool_bodies.push(ToolBodyRef {
                        message_index,
                        page: PageRef {
                            handle: {
                                let bytes = body.as_bytes().to_vec();
                                let handle = hash(&bytes);
                                artifacts.push(bytes);
                                handle
                            },
                            events: Some(events.clone()),
                        },
                    });
                }
            }
            rounds.push(Round {
                task_id: current.into(),
                round_id: *first,
                events: events.clone(),
                complete: true,
                archive: PageRef {
                    handle,
                    events: Some(events),
                },
                messages: messages.clone(),
                tool_bodies,
            });
        }
        let envelope=serde_json::to_vec(&json!({"model":state.config.model,"messages":[],"tools":tools,"max_tokens":crate::provider::output_tokens(),"stream":false}))?.len();
        let capacity = state
            .context_bytes
            .checked_sub(envelope)
            .context("context capacity smaller than provider schema envelope")?;
        let projection = project(&ProjectionInput {
            current_task: current.into(),
            current_user: user,
            constraints,
            task_outline: outline,
            completed,
            completed_catalog,
            facts,
            retrieved: vec![],
            rounds,
            config: ContextConfig {
                capacity_bytes: capacity,
                response_reserve_bytes: 4096,
                tool_preview_bytes: 8192,
                completed_window: 16,
                fact_window: 16,
                retrieval_window: 16,
            },
        })
        .map_err(|error| anyhow::anyhow!("context projection failed: {error:?}"))?;
        Ok((projection, artifacts))
    }
    /// Private lifecycle lease path. Public MemOp cannot carry this envelope.
    pub(crate) fn mem_lease(&mut self, state: &mut State, release: bool) -> Result<()> {
        if state.config.policy != Policy::WasmMem {
            return Ok(());
        }
        let cursor = state
            .memory
            .clone()
            .context("checkpoint has no memory version; cannot adopt current memory")?;
        let Some(task) = cursor.task.as_ref() else {
            return Ok(());
        };
        ensure!(
            self.store.mem_head(&cursor.branch)? == cursor.version,
            "memory cursor is stale; isolated checkpoint fork required"
        );
        let first = self.mem_task(&cursor.branch, task)?;
        if (release && first.status == TaskStatus::Open)
            || (!release
                && first.status == TaskStatus::Active
                && first.owner.as_deref() == Some(&state.id))
        {
            return Ok(());
        }
        let mut tasks = vec![];
        let mut id = Some(task.clone());
        while let Some(current) = id {
            ensure!(tasks.len() < 32, "lease depth cap");
            let record = self.mem_task(&cursor.branch, &current)?;
            id = record.parent_id.clone();
            tasks.push(record);
        }
        let command = format!("host-lease-{}", crate::control::id());
        let request = json!({"mode":"mem_lease","protocol_version":1,"project":crate::store::hash(state.workspace.as_bytes()),"branch":cursor.branch,"session":state.id,"command_id":command,"version":cursor.version,"cursor":cursor.task,"tasks":tasks,"release":release});
        let input = serde_json::to_vec(&request)?;
        if self.scratch.get().is_none() {
            let _ = self.scratch.set(crate::scratch_vm::ScratchVm::new()?);
        }
        let vm = self.scratch.get().context("guest unavailable")?;
        let executed = vm.eval_response(&input, crate::scratch_vm::DEFAULT_FUEL)?;
        ensure!(
            executed.output["ok"] == true,
            "private lease rejected: {}",
            executed.output["error"]
        );
        ensure!(
            executed.receipt.input_hash == hash(&input)
                && executed.receipt.output_hash == hash(&executed.output_bytes)
                && executed.receipt.module_hash == vm.module_hash(),
            "lease raw binding mismatch"
        );
        let writes: Vec<TaskRecord> = serde_json::from_value(executed.output["tasks"].clone())?;
        ensure!(writes.len() == tasks.len(), "lease write count mismatch");
        let writes = writes
            .into_iter()
            .map(|t| Ok((t.id.clone(), serde_json::to_value(t)?)))
            .collect::<Result<Vec<_>>>()?;
        let mut accepted = state.clone();
        accepted.memory.as_mut().unwrap().version += 1;
        let receipt = json!({"kind":"mem_lease_execution_v1","host_only":true,"input":request,"output":executed.output,"module_sha256":vm.module_hash(),"input_sha256":hash(&input),"output_sha256":hash(&executed.output_bytes),"host_receipt":executed.receipt});
        self.store.commit_mem_transition_with_artifacts(
            &cursor.branch,
            cursor.version,
            &command,
            &hash(&input),
            &writes,
            &json!({"lease_released":release}),
            &accepted,
            &receipt,
            self.mem_fault.as_deref(),
            &[
                input,
                executed.output_bytes,
                crate::scratch_vm::MODULE.to_vec(),
            ],
            &[],
        )?;
        *state = accepted;
        Ok(())
    }
    pub(crate) fn mem_task(&self, branch: &str, id: &str) -> Result<TaskRecord> {
        let rows = self
            .store
            .mem_select(branch, &format!("r.id={}", quote(id)), 1)?;
        serde_json::from_value(rows.first().context("task not found")?.clone()).map_err(Into::into)
    }
    /// Execute a host-identified command, then publish semantic and context state
    /// together. Argument and ownership identities never come from model metadata.
    pub fn mem_command(
        &mut self,
        state: &mut State,
        command: &str,
        arguments: Value,
    ) -> Result<Value> {
        self.mem_command_with_requirement(state, command, arguments, None)
    }
    pub fn mem_command_with_requirement(
        &mut self,
        state: &mut State,
        command: &str,
        arguments: Value,
        required_work: Option<RequiredWork>,
    ) -> Result<Value> {
        self.mem_command_authorized(state, command, arguments, required_work, false)
    }
    pub fn mem_answer(&mut self, state: &mut State, task: &str, answer: &str) -> Result<Value> {
        self.mem_command_authorized(
            state,
            &crate::control::id(),
            json!({"op":"answer","task_id":task,"answer":answer}),
            None,
            true,
        )
    }
    fn mem_command_authorized(
        &mut self,
        state: &mut State,
        command: &str,
        arguments: Value,
        required_work: Option<RequiredWork>,
        operator: bool,
    ) -> Result<Value> {
        ensure!(
            state.config.policy == Policy::WasmMem,
            "mem requires wasm-mem policy"
        );
        let op = serde_json::from_value::<MemToolArgs>(json!({"operation":arguments.clone()}))?
            .operation;
        ensure!(
            operator || !matches!(op, MemOp::Answer { .. }),
            "answer requires explicit operator action"
        );
        let cursor = state
            .memory
            .as_ref()
            .context("memory cursor missing")?
            .clone();
        if let Some(requirement) = &required_work {
            ensure!(
                matches!(op, MemOp::Todo { .. }),
                "required_work is immutable creation metadata and only allowed with todo"
            );
            ensure!(
                requirement.spec_id == "sum_list.v1"
                    && requirement.values.len() <= 128
                    && requirement.values.iter().all(|v| *v <= 1_000_000),
                "unsupported required work specification or input bound"
            );
        }
        let mut argument_payload = json!({"session":state.id,"operation":arguments});
        if let Some(requirement) = &required_work {
            argument_payload["required_work"] = serde_json::to_value(requirement)?;
        }
        let arg_hash = hash(&serde_json::to_vec(&argument_payload)?);
        if let Some(outcome) = self
            .store
            .mem_invocation(&cursor.branch, command, &arg_hash)?
        {
            if state.inflight.is_some() {
                *state = self.store.load(&state.id, None)?;
            }
            return Ok(outcome["result"].clone());
        }
        ensure!(
            self.store.mem_head(&cursor.branch)? == cursor.version,
            "session memory version is stale; explicit rebase or isolated fork required"
        );
        let mut tasks = BTreeMap::new();
        let mut ancestor = cursor.task.clone();
        while let Some(id) = ancestor {
            ensure!(tasks.len() < 32, "active task depth cap");
            let task = self.mem_task(&cursor.branch, &id)?;
            ancestor = task.parent_id.clone();
            ensure!(tasks.insert(id, task).is_none(), "cyclic task ancestry");
        }
        let mut facts = vec![];
        let mut next_cursor = None;
        let mut query_ids = None;
        match &op {
            MemOp::Next => {
                let parent = match &cursor.task {
                    Some(id) => format!("c.parent={}", quote(id)),
                    None => "c.parent=''".into(),
                };
                for value in self.store.mem_select(
                    &cursor.branch,
                    &format!("{parent} AND c.status='open' AND NOT EXISTS (SELECT 1 FROM json_each(CAST(a.bytes AS TEXT),'$.dependencies') d WHERE NOT EXISTS (SELECT 1 FROM mem_catalog dep WHERE dep.branch=c.branch AND dep.id=d.value AND dep.status='done' AND dep.version=(SELECT MAX(x.version) FROM mem_records x WHERE x.branch=dep.branch AND x.id=dep.id)))"),
                    1,
                )? {
                    let task: TaskRecord = serde_json::from_value(value)?;
                    tasks.insert(task.id.clone(), task);
                }
            }
            MemOp::Push { task_id }
            | MemOp::Reopen { task_id }
            | MemOp::Note { task_id, .. }
            | MemOp::Update { task_id, .. }
            | MemOp::Drop { task_id, .. }
            | MemOp::Reparent { task_id, .. } => {
                let task = self.mem_task(&cursor.branch, task_id)?;
                if matches!(&op, MemOp::Reopen { .. } | MemOp::Reparent { .. })
                    && let Some(parent) = &task.parent_id
                {
                    let record = self.mem_task(&cursor.branch, parent)?;
                    tasks.insert(parent.clone(), record);
                }
                tasks.insert(task.id.clone(), task);
            }
            MemOp::Todo {
                parent_id: Some(id),
                ..
            } => {
                let task = self.mem_task(&cursor.branch, id)?;
                tasks.insert(id.clone(), task);
            }
            MemOp::Show {
                task_id,
                cursor: page,
            } => {
                let mut selected = std::collections::BTreeSet::new();
                if let Some(id) = task_id {
                    let task = self.mem_task(&cursor.branch, id)?;
                    selected.insert(id.clone());
                    tasks.insert(id.clone(), task);
                } else {
                    let after = page.as_deref().unwrap_or("");
                    for value in self.store.mem_page(
                        &cursor.branch,
                        &format!("c.status!='' AND r.id>{}", quote(after)),
                        64,
                    )? {
                        let task: TaskRecord = serde_json::from_value(value)?;
                        selected.insert(task.id.clone());
                        tasks.insert(task.id.clone(), task);
                    }
                    if selected.len() == 64 {
                        next_cursor = selected.last().cloned();
                    }
                }
                query_ids = Some(selected);
            }
            MemOp::Recall {
                query,
                cursor: page,
            } => {
                let rows = self.store.mem_page(
                    &cursor.branch,
                    &format!(
                        "c.kind!='' AND instr(c.normalized,{})>0 AND r.id>{}",
                        quote(&query.to_lowercase()),
                        quote(page.as_deref().unwrap_or(""))
                    ),
                    64,
                )?;
                for row in rows {
                    facts.push(serde_json::from_value::<FactRecord>(row)?);
                }
                if facts.len() == 64 {
                    next_cursor = facts.last().map(|f| f.id.clone());
                }
            }
            _ => {}
        }
        if let MemOp::Drop { task_id, .. } | MemOp::Reparent { task_id, .. } = &op {
            let mut frontier = vec![task_id.clone()];
            let mut seen = std::collections::BTreeSet::new();
            while let Some(id) = frontier.pop() {
                ensure!(seen.insert(id.clone()), "subtree cycle");
                let rows = self.store.mem_select(
                    &cursor.branch,
                    &format!("c.parent={} AND c.status!=''", quote(&id)),
                    128,
                )?;
                let (total, _, _) = self.store.mem_child_counts(&cursor.branch, Some(&id))?;
                ensure!(rows.len() as u64 == total, "subtree page incomplete");
                for row in rows {
                    let t: TaskRecord = serde_json::from_value(row)?;
                    frontier.push(t.id.clone());
                    tasks.insert(t.id.clone(), t);
                    ensure!(tasks.len() <= 128, "subtree exceeds page cap");
                }
            }
        }
        let mut children = vec![];
        // Branch-local referenced rows, not model-provided catalog attestations.
        let target = match &op {
            MemOp::Wait { task_id, .. }
            | MemOp::Resolve { task_id, .. }
            | MemOp::Block { task_id, .. }
            | MemOp::Answer { task_id, .. } => Some(task_id),
            _ => None,
        };
        if let Some(id) = target {
            let t = self.mem_task(&cursor.branch, id)?;
            tasks.insert(id.clone(), t);
        }
        let mut refs = match &op {
            MemOp::Block { dependencies, .. } => dependencies.clone(),
            MemOp::Ask { parent_id, .. } | MemOp::Reparent { parent_id, .. } => {
                parent_id.iter().cloned().collect()
            }
            _ => vec![],
        };
        if matches!(
            op,
            MemOp::Pop { .. } | MemOp::Answer { .. } | MemOp::Resolve { .. } | MemOp::Block { .. }
        ) {
            let rows = self
                .store
                .mem_select(&cursor.branch, "c.status='blocked'", 65)?;
            ensure!(rows.len() <= 64, "blocked wake catalog exceeds 64");
            for row in rows {
                let t: TaskRecord = serde_json::from_value(row)?;
                refs.extend(t.dependencies.clone());
                tasks.insert(t.id.clone(), t);
            }
        }
        refs.extend(tasks.values().flat_map(|t| t.dependencies.clone()));
        let mut visited = std::collections::BTreeSet::new();
        while let Some(id) = refs.pop() {
            if !visited.insert(id.clone()) {
                continue;
            }
            ensure!(
                tasks.len() < 128,
                "dependency/ancestor closure exceeds page cap"
            );
            let t = self.mem_task(&cursor.branch, &id)?;
            refs.extend(t.dependencies.clone());
            if matches!(op, MemOp::Reparent { .. }) {
                refs.extend(t.parent_id.clone());
            }
            tasks.insert(id, t);
        }
        for task in tasks.values() {
            let (total, open, active) = self
                .store
                .mem_child_counts(&cursor.branch, Some(&task.id))?;
            children.push(ChildSummary {
                parent_id: Some(task.id.clone()),
                version: cursor.version,
                total,
                open,
                active,
                complete: true,
            });
        }
        let (total, open, active) = self.store.mem_child_counts(&cursor.branch, None)?;
        children.push(ChildSummary {
            parent_id: None,
            version: cursor.version,
            total,
            open,
            active,
            complete: true,
        });
        let count = match &op {
            MemOp::Todo { children, .. } => children.len() + 1,
            MemOp::Ask { .. }
            | MemOp::Wait { .. }
            | MemOp::Resolve { .. }
            | MemOp::Block { .. }
            | MemOp::Answer { .. } => 1,
            MemOp::Think { .. }
            | MemOp::Fact { .. }
            | MemOp::Note { .. }
            | MemOp::Update { .. }
            | MemOp::Drop { .. }
            | MemOp::Reparent { .. } => 1,
            _ => 0,
        };
        ensure!(count <= 33, "creation cap");
        let reserved_ids: Vec<String> = (0..count).map(|_| crate::control::id()).collect();
        for id in &reserved_ids {
            ensure!(
                self.store
                    .mem_select(&cursor.branch, &format!("r.id={}", quote(id)), 1)?
                    .is_empty(),
                "reserved ID collision"
            );
        }
        let request = MemRequest {
            mode: "mem".into(),
            protocol_version: PROTOCOL_VERSION,
            project: hash(state.workspace.as_bytes()),
            branch: cursor.branch.clone(),
            session: state.id.clone(),
            command_id: command.into(),
            version: cursor.version,
            cursor: cursor.task.clone(),
            reserved_ids,
            tasks: tasks.values().cloned().collect(),
            facts,
            children,
            catalog_complete: true,
            next_cursor,
            op,
        };
        let input = serde_json::to_vec(&request)?;
        ensure!(input.len() <= 262144, "memory guest input cap");
        if self.scratch.get().is_none() {
            let _ = self.scratch.set(crate::scratch_vm::ScratchVm::new()?);
        }
        let vm = self.scratch.get().context("guest unavailable")?;
        let execution = vm.eval_response(&input, crate::scratch_vm::DEFAULT_FUEL)?;
        let output = execution.output_bytes;
        ensure!(
            execution.receipt.input_hash == hash(&input)
                && execution.receipt.output_hash == hash(&output)
                && execution.receipt.module_hash == vm.module_hash(),
            "memory raw execution binding mismatch"
        );
        let envelope: Value = serde_json::from_slice(&output)?;
        ensure!(
            envelope["ok"] == true,
            "memory guest rejected: {}",
            envelope["error"]
        );
        let response: MemResponse = serde_json::from_value(envelope["mem"].clone())?;
        ensure!(
            response.project == request.project
                && response.branch == request.branch
                && response.session == request.session
                && response.command_id == request.command_id
                && response.base_version == request.version
                && response.protocol_version == PROTOCOL_VERSION,
            "guest identity fence mismatch"
        );
        let mut expected: Vec<String> = request
            .tasks
            .iter()
            .map(|t| t.id.clone())
            .chain(request.facts.iter().map(|f| f.id.clone()))
            .collect();
        expected.sort();
        let mut actual = response.read_set.clone();
        actual.sort();
        ensure!(actual == expected, "guest read set mismatch");
        let mut writes = vec![];
        for task in &response.task_writes {
            ensure!(
                task.revision == cursor.version + 1,
                "guest task revision mismatch"
            );
            writes.push((task.id.clone(), serde_json::to_value(task)?));
        }
        for fact in &response.fact_writes {
            ensure!(
                fact.revision == cursor.version + 1 && fact.session == state.id,
                "guest fact identity mismatch"
            );
            writes.push((fact.id.clone(), serde_json::to_value(fact)?));
        }
        let mut artifacts = vec![input.clone(), output.clone()];
        if !self.store.has_artifact(vm.module_hash())? {
            artifacts.push(crate::scratch_vm::MODULE.to_vec());
        }
        let mut requirements = vec![];
        let mut completion = Value::Null;
        let mut episode_archive = None;
        if let Some(requirement) = required_work {
            let task = request
                .reserved_ids
                .first()
                .context("required task ID missing")?
                .clone();
            ensure!(
                response.task_writes.iter().any(|record| record.id == task),
                "required task creation write missing"
            );
            requirements.push((task, serde_json::to_value(requirement)?));
        }
        if let MemOp::Pop { evidence, .. } = &request.op {
            let task = cursor.task.as_ref().context("completion cursor missing")?;
            if let Some(policy) = self.store.mem_requirement(&cursor.branch, task)? {
                let policy: RequiredWork = serde_json::from_value(policy)?;
                let mut matching = None;
                for handle in evidence {
                    if let Ok(receipt) = self.store.execution(handle)
                        && receipt["session"] == state.id
                        && receipt["frame"] == *task
                        && let Ok((values, _)) = crate::execution::sum_io(&receipt)
                        && values == policy.values
                    {
                        matching = Some((handle.clone(), receipt));
                        break;
                    }
                }
                let (handle,receipt)=matching.context("required work needs a matching registered execution for this task/session and exact input values")?;
                let certificate = self.verify_receipt(&receipt, &handle, &policy.spec_id)?;
                let bytes = serde_json::to_vec(&certificate)?;
                completion = json!({"verified":true,"spec_id":policy.spec_id,"execution_handle":handle,"verification_handle":hash(&bytes),"input_values_sha256":hash(&serde_json::to_vec(&policy.values)?),"scope":"exact task-bound pre-execution values sum equals actual guest result; not proof of arbitrary task semantics or filesystem effects"});
                artifacts.push(bytes);
            }
        }
        let mut accepted = state.clone();
        for task in &response.task_writes {
            if task.parent_id.is_some() {
                accepted
                    .memory
                    .as_mut()
                    .unwrap()
                    .goals
                    .retain(|id| id != &task.id);
            }
            if task.parent_id.is_none() {
                let goals = &mut accepted.memory.as_mut().unwrap().goals;
                if matches!(task.status, TaskStatus::Done | TaskStatus::Dropped) {
                    goals.retain(|id| id != &task.id);
                } else if !goals.contains(&task.id) {
                    ensure!(goals.len() < 128, "open goal cap");
                    goals.push(task.id.clone());
                }
            }
        }
        let mut result = serde_json::to_value(&response)?;
        if !completion.is_null() {
            result["completion"] = completion.clone();
        }
        if !requirements.is_empty() {
            result["required_work"] = json!(requirements);
        }
        if let Some(selected) = query_ids {
            result["tasks"] = serde_json::to_value(
                response
                    .tasks
                    .iter()
                    .filter(|task| selected.contains(&task.id))
                    .collect::<Vec<_>>(),
            )?;
            result["query_view"] = json!(
                "host-selected ID-ordered page; receipt preserves raw guest response and ancestry proof inputs"
            );
        }
        if let MemOp::Show {
            task_id: Some(task),
            ..
        } = &request.op
        {
            result["episodes"] = json!(self.store.mem_episodes(&cursor.branch, &state.id, task)?);
            result["required_work"] = json!(self.store.mem_requirement(&cursor.branch, task)?);
        }
        match &response.effect {
            Some(ContextEffect::Enter {
                task_id, ancestry, ..
            }) => {
                ensure!(ancestry.last() == Some(task_id), "entry ancestry mismatch");
                ensure!(accepted.frames.len() < 33, "active depth cap");
                let task = response
                    .task_writes
                    .iter()
                    .find(|t| &t.id == task_id)
                    .context("entered task write missing")?;
                ensure!(task.parent_id == cursor.task, "entry not immediate child");
                let parent = accepted.active.clone();
                // User chronology lives once in protected_users. Do not recursively
                // clone ancestor instruction copies or turn task titles into user input.
                let messages = vec![];
                accepted.frame_mut().status = "waiting".into();
                accepted.frames.insert(
                    task_id.clone(),
                    Frame {
                        id: task_id.clone(),
                        parent: Some(parent),
                        return_call: accepted.inflight.as_ref().map(|call| call.id.clone()),
                        status: "active".into(),
                        messages,
                        evidence: vec![],
                        archive_head: None,
                        retired_rounds: 0,
                    },
                );
                accepted.active = task_id.clone();
                accepted.memory.as_mut().unwrap().task = Some(task_id.clone());
            }
            Some(ContextEffect::Return {
                task_id,
                parent_id,
                result: compact,
                evidence,
                unresolved,
            }) => {
                ensure!(
                    cursor.task.as_ref() == Some(task_id)
                        && &self.mem_task(&cursor.branch, task_id)?.parent_id == parent_id,
                    "return cursor mismatch"
                );
                let mut frame = accepted
                    .frames
                    .remove(task_id)
                    .context("active task frame missing")?;
                if let Some(call) = accepted.inflight.as_ref() {
                    frame.messages.push(tool_message(
                        &call.id,
                        &json!({"accepted":true,"task_id":task_id}),
                    ));
                }
                let archive_bytes = serde_json::to_vec(&frame)?;
                let archive = hash(&archive_bytes);
                episode_archive = Some(archive.clone());
                artifacts.push(archive_bytes);
                accepted.active = frame.parent.context("memory frame parent missing")?;
                accepted.frame_mut().status = "active".into();
                let returned = json!({"result":compact,"evidence":evidence,"unresolved":unresolved,"archive":archive,"task_id":task_id});
                if let Some(call) = frame.return_call {
                    accepted
                        .frame_mut()
                        .messages
                        .push(tool_message(&call, &returned));
                }
                accepted.frame_mut().evidence.push(archive);
                if accepted.frame().evidence.len() > 128 {
                    accepted.frame_mut().evidence.remove(0);
                }
                accepted.memory.as_mut().unwrap().task = parent_id.clone();
            }
            None => {
                if let Some(call) = accepted.inflight.as_ref() {
                    let call_id = call.id.clone();
                    accepted
                        .frame_mut()
                        .messages
                        .push(tool_message(&call_id, &result));
                }
            }
        }
        let starts: Vec<usize> = accepted
            .frame()
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m["role"] == "assistant")
            .map(|(i, _)| i)
            .collect();
        if starts.len() > 16 {
            let cut = starts[starts.len() - 16];
            let retired = serde_json::to_vec(
                &json!({"task_id":accepted.active,"previous":accepted.frame().archive_head,"messages":&accepted.frame().messages[..cut]}),
            )?;
            let handle = hash(&retired);
            artifacts.push(retired);
            let mut keep: Vec<Value> = accepted.frame().messages[..cut]
                .iter()
                .filter(|m| m["role"] == "system" || m["role"] == "user")
                .cloned()
                .collect();
            keep.extend_from_slice(&accepted.frame().messages[cut..]);
            accepted.frame_mut().messages = keep;
            accepted.frame_mut().archive_head = Some(handle);
            accepted.frame_mut().retired_rounds += (starts.len() - 16) as u64;
        }
        accepted.pending_final = false;
        // Plain-loop history is not the memory policy's working view. Full
        // transcript events and immutable episode archives remain durable.
        accepted.plain_history.clear();
        accepted.inflight = None;
        accepted.memory.as_mut().unwrap().version = cursor.version + 1;
        let semantic_read = hash(&serde_json::to_vec(
            &json!({"version":request.version,"cursor":request.cursor,"tasks":request.tasks,"facts":request.facts,"children":request.children}),
        )?);
        let semantic_write = hash(&serde_json::to_vec(
            &json!({"version":accepted.memory.as_ref().unwrap().version,"cursor":accepted.memory.as_ref().unwrap().task,"task_writes":response.task_writes,"fact_writes":response.fact_writes}),
        )?);
        let mut receipt = json!({"kind":"mem_execution_v1","module_sha256":vm.module_hash(),"input_sha256":hash(&input),"output_sha256":hash(&output),"semantic_read_sha256":semantic_read,"semantic_write_sha256":semantic_write,"semantic_scope":"bounded canonical read set + child counts and accepted write set; not a hash of the entire workspace catalog","input":request,"output":response});
        receipt["host_receipt"] = serde_json::to_value(execution.receipt)?;
        receipt["input_artifact"] = json!(hash(&input));
        receipt["output_artifact"] = json!(hash(&output));
        receipt["episode_archive_sha256"] = json!(episode_archive);
        receipt["completion"] = completion;
        receipt["new_requirements"] = json!(requirements);
        let committed = self.store.commit_mem_transition_with_artifacts(
            &cursor.branch,
            cursor.version,
            command,
            &arg_hash,
            &writes,
            &result,
            &accepted,
            &receipt,
            self.mem_fault.as_deref(),
            &artifacts,
            &requirements,
        );
        if let Err(error) = committed {
            if self
                .store
                .mem_invocation(&cursor.branch, command, &arg_hash)?
                .is_some()
            {
                *state = self.store.load(&state.id, None)?;
                return Ok(result);
            }
            return Err(error);
        }
        *state = accepted;
        Ok(result)
    }
}
