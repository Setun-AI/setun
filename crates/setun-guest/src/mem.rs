use serde_json::{Value, json};
use setun_mem_protocol::*;
pub fn evaluate(v: Value) -> Value {
    if v["mode"] == "mem_lease" {
        return match lease(v) {
            Ok(tasks) => json!({"ok":true,"tasks":tasks}),
            Err(error) => json!({"ok":false,"error":error}),
        };
    }
    match reduce(v) {
        Ok(r) => json!({"ok":true,"mem":r}),
        Err(e) => json!({"ok":false,"error":e}),
    }
}
// Private host envelope. Not a MemOp, never reachable through Rhai or model mem arguments.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LeaseRequest {
    mode: String,
    protocol_version: u32,
    project: String,
    branch: String,
    session: String,
    command_id: String,
    version: u64,
    cursor: String,
    tasks: Vec<TaskRecord>,
    release: bool,
}
fn lease(v: Value) -> Result<Vec<TaskRecord>, String> {
    let mut budget = 8192;
    bounded(&v, 0, &mut budget)?;
    let q: LeaseRequest = serde_json::from_value(v).map_err(|e| e.to_string())?;
    if q.mode != "mem_lease"
        || q.protocol_version != 1
        || q.tasks.is_empty()
        || q.tasks.len() > 32
        || q.version > u64::MAX / 64 - 1
    {
        return Err("invalid lease envelope".into());
    }
    for id in [&q.project, &q.branch, &q.session, &q.command_id, &q.cursor] {
        valid_id(id)?;
    }
    let mut current = Some(q.cursor.clone());
    let mut seen = std::collections::BTreeSet::new();
    let mut writes = vec![];
    while let Some(id) = current {
        if !seen.insert(id.clone()) {
            return Err("lease ancestry cycle".into());
        }
        let t = q
            .tasks
            .iter()
            .find(|t| t.id == id)
            .ok_or("missing lease ancestor")?;
        if t.revision > q.version
            || (q.release
                && (t.status != TaskStatus::Active || t.owner.as_deref() != Some(&q.session)))
            || (!q.release && (t.status != TaskStatus::Open || t.owner.is_some()))
        {
            return Err("ineligible lease ownership".into());
        }
        let mut t = t.clone();
        current = t.parent_id.clone();
        t.revision = q.version + 1;
        t.status = if q.release {
            TaskStatus::Open
        } else {
            TaskStatus::Active
        };
        t.owner = if q.release {
            None
        } else {
            Some(q.session.clone())
        };
        writes.push(t);
    }
    if seen.len() != q.tasks.len() {
        return Err("lease has unrelated tasks".into());
    }
    Ok(writes)
}
fn reduce(v: Value) -> Result<MemResponse, String> {
    let mut budget = 8192;
    bounded(&v, 0, &mut budget)?;
    if serde_json::to_vec(&v).map_err(|e| e.to_string())?.len() > 524288 {
        return Err("mem input exceeds 512 KiB".into());
    }
    let q: MemRequest = serde_json::from_value(v).map_err(|e| e.to_string())?;
    if q.mode != "mem" || q.protocol_version != 1 || q.version > u64::MAX / 64 - 1 {
        return Err("invalid protocol/version".into());
    }
    for id in [&q.project, &q.branch, &q.session, &q.command_id] {
        valid_id(id)?;
    }
    if q.tasks.len() > 128
        || q.facts.len() > 128
        || q.children.len() > 128
        || q.reserved_ids.len() > 64
    {
        return Err("page cap exceeded".into());
    }
    let mut ids = std::collections::BTreeSet::new();
    for id in q
        .tasks
        .iter()
        .map(|t| &t.id)
        .chain(q.facts.iter().map(|f| &f.id))
        .chain(q.reserved_ids.iter())
    {
        valid_id(id)?;
        if !ids.insert(id) {
            return Err("duplicate ID".into());
        }
    }
    for t in &q.tasks {
        if t.revision > q.version || t.title.trim().is_empty() || t.title.len() > 4096 {
            return Err("invalid task record".into());
        }
        if let Some(id) = &t.parent_id {
            valid_id(id)?;
        }
        if let Some(id) = &t.owner {
            valid_id(id)?;
        }
        if (t.status == TaskStatus::Active) != t.owner.is_some() {
            return Err("invalid ownership".into());
        }
    }
    for f in &q.facts {
        if f.revision > q.version {
            return Err("future fact".into());
        }
        valid_id(&f.session)?;
        if let Some(id) = &f.task_id {
            valid_id(id)?;
        }
    }
    if let Some(id) = &q.cursor {
        let mut seen = std::collections::BTreeSet::new();
        let mut node = Some(id.clone());
        while let Some(id) = node {
            if !seen.insert(id.clone()) || seen.len() > 32 {
                return Err("invalid cursor ancestry".into());
            }
            let t = q
                .tasks
                .iter()
                .find(|t| t.id == id)
                .ok_or("missing cursor ancestor")?;
            if t.status != TaskStatus::Active || t.owner.as_deref() != Some(&q.session) {
                return Err("cursor ancestor not active owned".into());
            }
            node = t.parent_id.clone();
        }
        valid_id(id)?;
        let t = q
            .tasks
            .iter()
            .find(|t| &t.id == id)
            .ok_or("missing cursor record")?;
        if t.status != TaskStatus::Active || t.owner.as_deref() != Some(&q.session) {
            return Err("cursor not active owned".into());
        }
    }
    let mut parents = std::collections::BTreeSet::new();
    for s in &q.children {
        if !parents.insert(&s.parent_id)
            || !s.complete
            || s.version != q.version
            || s.open.checked_add(s.active).is_none_or(|n| n > s.total)
        {
            return Err("invalid child summary".into());
        }
        let rows: Vec<_> = q
            .tasks
            .iter()
            .filter(|t| t.parent_id == s.parent_id)
            .collect();
        let open = rows
            .iter()
            .filter(|t| {
                !matches!(
                    t.status,
                    TaskStatus::Active | TaskStatus::Done | TaskStatus::Dropped
                )
            })
            .count() as u64;
        let active = rows
            .iter()
            .filter(|t| t.status == TaskStatus::Active)
            .count() as u64;
        if rows.len() as u64 > s.total
            || open > s.open
            || active > s.active
            || (rows.len() as u64 == s.total && (open != s.open || active != s.active))
        {
            return Err("contradictory child summary".into());
        }
    }
    if let MemOp::Todo {
        title,
        children,
        parent_id,
    } = &q.op
    {
        if title.trim().is_empty()
            || title.len() > 4096
            || children.len() > 32
            || children
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 4096)
        {
            return Err("invalid todo".into());
        }
        if let Some(id) = parent_id.as_ref().or(q.cursor.as_ref()) {
            valid_id(id)?;
            let p = q
                .tasks
                .iter()
                .find(|t| &t.id == id)
                .ok_or("missing parent")?;
            if matches!(p.status, TaskStatus::Done | TaskStatus::Dropped)
                || (p.status == TaskStatus::Active && p.owner.as_deref() != Some(&q.session))
            {
                return Err("invalid parent".into());
            }
        }
    }

    let mut r = MemResponse {
        protocol_version: 1,
        project: q.project.clone(),
        branch: q.branch.clone(),
        session: q.session.clone(),
        command_id: q.command_id.clone(),
        base_version: q.version,
        task_writes: vec![],
        fact_writes: vec![],
        read_set: q
            .tasks
            .iter()
            .map(|t| t.id.clone())
            .chain(q.facts.iter().map(|f| f.id.clone()))
            .collect(),
        effect: None,
        tasks: vec![],
        facts: vec![],
        next_cursor: q.next_cursor.clone(),
    };
    match &q.op {
        MemOp::Todo {
            title,
            children,
            parent_id,
        } => {
            if q.reserved_ids.len() < children.len() + 1 {
                return Err("insufficient reserved IDs".into());
            }
            let rev = q.version.checked_add(1).ok_or("version overflow")?;
            let parent = parent_id.clone().or(q.cursor.clone());
            for (i, title) in std::iter::once(title).chain(children.iter()).enumerate() {
                r.task_writes.push(TaskRecord {
                    dependencies: vec![],
                    wait_reason: None,
                    id: q.reserved_ids[i].clone(),
                    parent_id: if i == 0 {
                        parent.clone()
                    } else {
                        Some(q.reserved_ids[0].clone())
                    },
                    title: title.clone(),
                    status: TaskStatus::Open,
                    owner: None,
                    revision: rev,
                    ordinal: rev * 64 + i as u64,
                    episode: 0,
                    result: None,
                    evidence: vec![],
                    unresolved: vec![],
                });
            }
        }
        MemOp::Next | MemOp::Push { .. } => {
            let target = match &q.op {
                MemOp::Push { task_id } => q
                    .tasks
                    .iter()
                    .find(|t| &t.id == task_id)
                    .ok_or("missing target")?,
                _ => {
                    if !q.catalog_complete {
                        return Err("incomplete selection scope".into());
                    }
                    q.tasks
                        .iter()
                        .filter(|t| t.parent_id == q.cursor && t.status == TaskStatus::Open)
                        .min_by_key(|t| (t.ordinal, &t.id))
                        .ok_or("no eligible task")?
                }
            };
            if target.status != TaskStatus::Open
                || target.parent_id != q.cursor
                || !target.dependencies.iter().all(|id| {
                    q.tasks
                        .iter()
                        .find(|t| &t.id == id)
                        .is_some_and(|t| t.status == TaskStatus::Done)
                })
            {
                return Err("target not eligible immediate child".into());
            }
            let mut ancestry = vec![target.id.clone()];
            let mut parent = target.parent_id.clone();
            while let Some(id) = parent {
                if ancestry.len() >= 32 || ancestry.contains(&id) {
                    return Err("invalid ancestry".into());
                }
                let t = q
                    .tasks
                    .iter()
                    .find(|t| t.id == id)
                    .ok_or("missing ancestor")?;
                if t.status != TaskStatus::Active || t.owner.as_deref() != Some(&q.session) {
                    return Err("ancestor not active owned".into());
                }
                ancestry.push(id);
                parent = t.parent_id.clone();
            }
            ancestry.reverse();
            let mut t = target.clone();
            t.status = TaskStatus::Active;
            t.owner = Some(q.session.clone());
            t.revision = q.version.checked_add(1).ok_or("version overflow")?;
            r.effect = Some(ContextEffect::Enter {
                task_id: t.id.clone(),
                ancestry,
                episode: t.episode,
            });
            r.task_writes.push(t);
        }
        MemOp::Pop {
            result,
            evidence,
            unresolved,
        } => {
            let t = q
                .tasks
                .iter()
                .find(|t| Some(&t.id) == q.cursor.as_ref())
                .ok_or("missing cursor")?;
            if t.status != TaskStatus::Active || t.owner.as_deref() != Some(&q.session) {
                return Err("cursor not active owned".into());
            }
            let s = q
                .children
                .iter()
                .find(|s| s.parent_id == q.cursor)
                .ok_or("missing child summary")?;
            if !s.complete || s.version != q.version || s.open != 0 || s.active != 0 {
                return Err("open children or incomplete summary".into());
            }
            if result.trim().is_empty() || result.len() > 16384 {
                return Err("invalid result".into());
            }
            let mut t = t.clone();
            t.status = TaskStatus::Done;
            t.owner = None;
            t.revision = q.version.checked_add(1).ok_or("version overflow")?;
            t.result = Some(result.clone());
            t.evidence = evidence.clone();
            t.unresolved = unresolved.clone();
            r.effect = Some(ContextEffect::Return {
                task_id: t.id.clone(),
                parent_id: t.parent_id.clone(),
                result: result.clone(),
                evidence: evidence.clone(),
                unresolved: unresolved.clone(),
            });
            r.task_writes.push(t);
        }
        MemOp::Think { text, evidence } | MemOp::Fact { text, evidence } => {
            if matches!(q.op, MemOp::Think { .. }) && q.cursor.is_none() {
                return Err("think requires cursor".into());
            }
            if text.trim().is_empty() || text.len() > 16384 {
                return Err("invalid fact text".into());
            }
            r.fact_writes.push(FactRecord {
                id: q.reserved_ids.first().ok_or("missing fact ID")?.clone(),
                task_id: q.cursor.clone(),
                text: text.clone(),
                evidence: evidence.clone(),
                revision: q.version.checked_add(1).ok_or("version overflow")?,
                session: q.session.clone(),
                kind: if matches!(q.op, MemOp::Think { .. }) {
                    "think"
                } else {
                    "fact"
                }
                .into(),
            });
        }
        MemOp::Ask {
            parent_id,
            question,
        } => {
            if question.trim().is_empty() || question.len() > 4096 {
                return Err("invalid question".into());
            }
            let parent = parent_id.clone().or(q.cursor.clone());
            if let Some(id) = &parent {
                let p = q
                    .tasks
                    .iter()
                    .find(|t| &t.id == id)
                    .ok_or("missing question parent")?;
                if matches!(
                    p.status,
                    TaskStatus::Done | TaskStatus::Dropped | TaskStatus::Question
                ) || (p.owner.is_some() && p.owner.as_deref() != Some(&q.session))
                {
                    return Err("invalid question parent".into());
                }
            }
            r.task_writes.push(TaskRecord {
                dependencies: vec![],
                wait_reason: None,
                id: q.reserved_ids.first().ok_or("missing question ID")?.clone(),
                parent_id: parent,
                title: question.clone(),
                status: TaskStatus::Question,
                owner: None,
                revision: q.version + 1,
                ordinal: (q.version + 1) * 64,
                episode: 0,
                result: None,
                evidence: vec![],
                unresolved: vec![],
            });
        }
        MemOp::Answer { task_id, answer } => {
            let mut t = q
                .tasks
                .iter()
                .find(|t| &t.id == task_id)
                .ok_or("missing question")?
                .clone();
            if t.status != TaskStatus::Question || answer.trim().is_empty() || answer.len() > 16384
            {
                return Err("answer requires pending question and text".into());
            }
            t.status = TaskStatus::Done;
            t.result = Some(answer.clone());
            t.revision = q.version + 1;
            r.fact_writes.push(note(&q, task_id, answer, &[])?);
            r.task_writes.push(t);
        }
        MemOp::Wait { task_id, reason }
        | MemOp::Resolve { task_id, reason }
        | MemOp::Block {
            task_id, reason, ..
        } => {
            let mut t = q
                .tasks
                .iter()
                .find(|t| &t.id == task_id)
                .ok_or("missing waiting task")?
                .clone();
            let parking = t.status == TaskStatus::Active
                && q.cursor.as_ref() == Some(task_id)
                && t.owner.as_deref() == Some(&q.session)
                && !matches!(q.op, MemOp::Resolve { .. });
            if !parking
                && (!matches!(
                    t.status,
                    TaskStatus::Open | TaskStatus::Waiting | TaskStatus::Blocked
                ) || t.owner.is_some())
            {
                return Err(
                    "wait/block/resolve requires unowned unfinished task or own active cursor"
                        .into(),
                );
            }
            if parking {
                t.owner = None;
                t.episode = t.episode.checked_add(1).ok_or("episode overflow")?;
                r.effect = Some(ContextEffect::Return {
                    task_id: t.id.clone(),
                    parent_id: t.parent_id.clone(),
                    result: format!("Parked, not completed: {reason}"),
                    evidence: vec![],
                    unresolved: vec![reason.clone()],
                });
            }
            match &q.op {
                MemOp::Wait { .. } => {
                    t.status = TaskStatus::Waiting;
                    t.wait_reason = Some(reason.clone());
                }
                MemOp::Resolve { .. } => {
                    t.status = TaskStatus::Open;
                    t.wait_reason = None;
                }
                MemOp::Block { dependencies, .. } => {
                    if dependencies.is_empty() || dependencies.len() > 32 {
                        return Err("dependency count must be 1..32".into());
                    }
                    let mut seen = std::collections::BTreeSet::new();
                    for id in dependencies {
                        if !seen.insert(id) {
                            return Err("duplicate dependency".into());
                        }
                        let mut path = vec![];
                        dependency_path(&q, id, task_id, &mut path)?;
                    }
                    t.dependencies = dependencies.clone();
                    t.status = TaskStatus::Blocked;
                }
                _ => unreachable!(),
            }
            t.revision = q.version + 1;
            r.fact_writes.push(note(&q, task_id, reason, &[])?);
            r.task_writes.push(t);
        }
        MemOp::Note {
            task_id,
            text,
            evidence,
        } => {
            if !q.tasks.iter().any(|t| &t.id == task_id) {
                return Err("missing note task".into());
            }
            r.fact_writes.push(note(&q, task_id, text, evidence)?);
        }
        MemOp::Update {
            task_id, reason, ..
        }
        | MemOp::Drop { task_id, reason }
        | MemOp::Reparent {
            task_id, reason, ..
        } => {
            let mut t = q
                .tasks
                .iter()
                .find(|t| &t.id == task_id)
                .ok_or("missing edit task")?
                .clone();
            if matches!(
                t.status,
                TaskStatus::Active | TaskStatus::Done | TaskStatus::Dropped
            ) || t.owner.is_some()
            {
                return Err("edit requires unowned unfinished task".into());
            }
            if let MemOp::Update { title, .. } = &q.op {
                if title.trim().is_empty() || title.len() > 4096 {
                    return Err("invalid title".into());
                }
                t.title = title.clone();
            }
            if matches!(q.op, MemOp::Drop { .. } | MemOp::Reparent { .. }) {
                let summary = q
                    .children
                    .iter()
                    .find(|s| s.parent_id.as_ref() == Some(task_id))
                    .ok_or("missing child summary")?;
                let _ = summary;
                let mut descendants = vec![];
                subtree(&q, task_id, &mut descendants)?;
                if matches!(q.op, MemOp::Drop { .. }) {
                    for id in descendants {
                        let mut child = q
                            .tasks
                            .iter()
                            .find(|t| t.id == id)
                            .ok_or("missing descendant")?
                            .clone();
                        if !matches!(child.status, TaskStatus::Done | TaskStatus::Dropped) {
                            child.status = TaskStatus::Dropped;
                            child.result = Some(reason.clone());
                            child.revision = q.version + 1;
                            r.task_writes.push(child);
                        }
                    }
                }
            }
            if let MemOp::Reparent { parent_id, .. } = &q.op {
                let mut next = parent_id.clone();
                let mut seen = std::collections::BTreeSet::new();
                while let Some(id) = next {
                    if &id == task_id || !seen.insert(id.clone()) || seen.len() > 32 {
                        return Err("reparent cycle/depth".into());
                    }
                    let p = q
                        .tasks
                        .iter()
                        .find(|t| t.id == id)
                        .ok_or("missing new ancestor")?;
                    if p.status != TaskStatus::Open
                        && !(p.status == TaskStatus::Active
                            && p.owner.as_deref() == Some(&q.session))
                    {
                        return Err("ineligible new parent".into());
                    }
                    next = p.parent_id.clone();
                }
                t.parent_id = parent_id.clone();
            }
            if matches!(q.op, MemOp::Drop { .. }) {
                t.status = TaskStatus::Dropped;
                t.result = Some(reason.clone());
            }
            t.revision = q.version + 1;
            r.fact_writes.push(note(&q, task_id, reason, &[])?);
            r.task_writes.push(t);
        }
        MemOp::Recall { query, .. } => {
            let needle = query.to_lowercase();
            r.facts = q
                .facts
                .iter()
                .filter(|f| f.text.to_lowercase().contains(&needle))
                .cloned()
                .collect();
        }
        MemOp::Show { task_id, .. } => {
            r.tasks = q
                .tasks
                .iter()
                .filter(|t| task_id.as_ref().is_none_or(|id| id == &t.id))
                .cloned()
                .collect();
        }
        MemOp::Reopen { task_id } => {
            let mut t = q
                .tasks
                .iter()
                .find(|t| &t.id == task_id)
                .ok_or("missing task")?
                .clone();
            if !matches!(t.status, TaskStatus::Done | TaskStatus::Dropped) {
                return Err("reopen requires done or dropped task".into());
            }
            if let Some(id) = &t.parent_id {
                let p = q
                    .tasks
                    .iter()
                    .find(|t| &t.id == id)
                    .ok_or("missing parent")?;
                if matches!(p.status, TaskStatus::Done | TaskStatus::Dropped) {
                    return Err("parent done".into());
                }
            }
            t.status = TaskStatus::Open;
            t.owner = None;
            t.episode = t.episode.checked_add(1).ok_or("episode overflow")?;
            t.revision = q.version + 1;
            t.result = None;
            t.evidence.clear();
            t.unresolved.clear();
            r.task_writes.push(t);
        }
    }
    // Wake only dependency waits; a user/event wait remains explicitly parked.
    for t in &q.tasks {
        let candidate = r.task_writes.iter().find(|w| w.id == t.id).unwrap_or(t);
        if candidate.status == TaskStatus::Blocked
            || (candidate.status == TaskStatus::Open && !candidate.dependencies.is_empty())
        {
            let ready = candidate.dependencies.iter().all(|id| {
                r.task_writes
                    .iter()
                    .chain(q.tasks.iter())
                    .find(|d| &d.id == id)
                    .is_some_and(|d| d.status == TaskStatus::Done)
            });
            let mut w = candidate.clone();
            let status = if ready {
                TaskStatus::Open
            } else {
                TaskStatus::Blocked
            };
            if w.status != status {
                w.status = status;
                w.revision = q.version + 1;
                if let Some(old) = r.task_writes.iter_mut().find(|old| old.id == w.id) {
                    *old = w;
                } else {
                    r.task_writes.push(w);
                }
            }
        }
    }
    Ok(r)
}

fn subtree(q: &MemRequest, id: &str, out: &mut Vec<String>) -> Result<(), String> {
    if out.len() > 128 || out.iter().filter(|s| s.as_str() == id).count() > 1 {
        return Err("subtree cycle/cap".into());
    }
    let summary = q
        .children
        .iter()
        .find(|s| s.parent_id.as_deref() == Some(id))
        .ok_or("missing subtree summary")?;
    let rows: Vec<_> = q
        .tasks
        .iter()
        .filter(|t| t.parent_id.as_deref() == Some(id))
        .collect();
    if summary.total != rows.len() as u64 {
        return Err("incomplete subtree".into());
    }
    for t in rows {
        if t.owner.is_some() || t.status == TaskStatus::Active {
            return Err("active subtree edit forbidden".into());
        }
        out.push(t.id.clone());
        subtree(q, &t.id, out)?;
    }
    Ok(())
}
fn dependency_path(
    q: &MemRequest,
    id: &str,
    target: &str,
    path: &mut Vec<String>,
) -> Result<(), String> {
    if id == target || path.iter().any(|p| p == id) || path.len() >= 32 {
        return Err("dependency cycle/depth".into());
    }
    let t = q
        .tasks
        .iter()
        .find(|t| t.id == id)
        .ok_or("missing/cross-branch dependency")?;
    path.push(id.into());
    for d in &t.dependencies {
        dependency_path(q, d, target, path)?;
    }
    path.pop();
    Ok(())
}

fn note(q: &MemRequest, task: &str, text: &str, evidence: &[String]) -> Result<FactRecord, String> {
    if text.trim().is_empty() || text.len() > 16384 {
        return Err("invalid note/reason".into());
    }
    Ok(FactRecord {
        id: q.reserved_ids.first().ok_or("missing note ID")?.clone(),
        task_id: Some(task.into()),
        text: text.into(),
        evidence: evidence.to_vec(),
        revision: q.version + 1,
        session: q.session.clone(),
        kind: "note".into(),
    })
}
fn valid_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
    {
        Err("malformed ID".into())
    } else {
        Ok(())
    }
}
fn bounded(v: &Value, depth: usize, n: &mut usize) -> Result<(), String> {
    if depth > 32 || *n == 0 {
        return Err("JSON depth/node cap".into());
    }
    *n -= 1;
    match v {
        Value::String(s) if s.len() > 65536 => return Err("JSON string cap".into()),
        Value::Array(a) => {
            if a.len() > 4096 {
                return Err("array cap".into());
            }
            for v in a {
                bounded(v, depth + 1, n)?
            }
        }
        Value::Object(o) => {
            if o.len() > 4096 {
                return Err("object cap".into());
            }
            for (k, v) in o {
                if k.len() > 65536 {
                    return Err("key cap".into());
                }
                bounded(v, depth + 1, n)?
            }
        }
        _ => {}
    }
    Ok(())
}
