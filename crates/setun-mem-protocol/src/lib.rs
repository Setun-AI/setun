//! Pure wire data. Identities and catalog attestations are host supplied.
use serde::{Deserialize, Serialize};
pub const PROTOCOL_VERSION: u32 = 1;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(from = "StrictMemOp")]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemOp {
    Todo {
        title: String,
        children: Vec<String>,
        parent_id: Option<String>,
    },
    Push {
        task_id: String,
    },
    Next,
    Think {
        text: String,
        evidence: Vec<String>,
    },
    Fact {
        text: String,
        evidence: Vec<String>,
    },
    Pop {
        result: String,
        evidence: Vec<String>,
        unresolved: Vec<String>,
    },
    Show {
        task_id: Option<String>,
        cursor: Option<String>,
    },
    Recall {
        query: String,
        cursor: Option<String>,
    },
    Wait {
        task_id: String,
        reason: String,
    },
    Resolve {
        task_id: String,
        reason: String,
    },
    Block {
        task_id: String,
        dependencies: Vec<String>,
        reason: String,
    },
    Ask {
        parent_id: Option<String>,
        question: String,
    },
    Answer {
        task_id: String,
        answer: String,
    },
    Note {
        task_id: String,
        text: String,
        evidence: Vec<String>,
    },
    Update {
        task_id: String,
        title: String,
        reason: String,
    },
    Drop {
        task_id: String,
        reason: String,
    },
    Reparent {
        task_id: String,
        parent_id: Option<String>,
        reason: String,
    },
    Reopen {
        task_id: String,
    },
}
// Serde internally tagged unit variants ignore unknown fields. Deserialize
// through a strict empty struct variant while preserving the public unit API.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum StrictMemOp {
    Todo {
        title: String,
        children: Vec<String>,
        parent_id: Option<String>,
    },
    Push {
        task_id: String,
    },
    Next {},
    Think {
        text: String,
        evidence: Vec<String>,
    },
    Fact {
        text: String,
        evidence: Vec<String>,
    },
    Pop {
        result: String,
        evidence: Vec<String>,
        unresolved: Vec<String>,
    },
    Show {
        task_id: Option<String>,
        cursor: Option<String>,
    },
    Recall {
        query: String,
        cursor: Option<String>,
    },
    Wait {
        task_id: String,
        reason: String,
    },
    Resolve {
        task_id: String,
        reason: String,
    },
    Block {
        task_id: String,
        dependencies: Vec<String>,
        reason: String,
    },
    Ask {
        parent_id: Option<String>,
        question: String,
    },
    Answer {
        task_id: String,
        answer: String,
    },
    Note {
        task_id: String,
        text: String,
        evidence: Vec<String>,
    },
    Update {
        task_id: String,
        title: String,
        reason: String,
    },
    Drop {
        task_id: String,
        reason: String,
    },
    Reparent {
        task_id: String,
        parent_id: Option<String>,
        reason: String,
    },
    Reopen {
        task_id: String,
    },
}

impl From<StrictMemOp> for MemOp {
    fn from(op: StrictMemOp) -> Self {
        match op {
            StrictMemOp::Todo {
                title,
                children,
                parent_id,
            } => Self::Todo {
                title,
                children,
                parent_id,
            },
            StrictMemOp::Push { task_id } => Self::Push { task_id },
            StrictMemOp::Next {} => Self::Next,
            StrictMemOp::Wait { task_id, reason } => Self::Wait { task_id, reason },
            StrictMemOp::Resolve { task_id, reason } => Self::Resolve { task_id, reason },
            StrictMemOp::Block {
                task_id,
                dependencies,
                reason,
            } => Self::Block {
                task_id,
                dependencies,
                reason,
            },
            StrictMemOp::Ask {
                parent_id,
                question,
            } => Self::Ask {
                parent_id,
                question,
            },
            StrictMemOp::Answer { task_id, answer } => Self::Answer { task_id, answer },
            StrictMemOp::Think { text, evidence } => Self::Think { text, evidence },
            StrictMemOp::Fact { text, evidence } => Self::Fact { text, evidence },
            StrictMemOp::Pop {
                result,
                evidence,
                unresolved,
            } => Self::Pop {
                result,
                evidence,
                unresolved,
            },
            StrictMemOp::Show { task_id, cursor } => Self::Show { task_id, cursor },
            StrictMemOp::Recall { query, cursor } => Self::Recall { query, cursor },
            StrictMemOp::Reopen { task_id } => Self::Reopen { task_id },
            StrictMemOp::Note {
                task_id,
                text,
                evidence,
            } => Self::Note {
                task_id,
                text,
                evidence,
            },
            StrictMemOp::Update {
                task_id,
                title,
                reason,
            } => Self::Update {
                task_id,
                title,
                reason,
            },
            StrictMemOp::Drop { task_id, reason } => Self::Drop { task_id, reason },
            StrictMemOp::Reparent {
                task_id,
                parent_id,
                reason,
            } => Self::Reparent {
                task_id,
                parent_id,
                reason,
            },
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Open,
    Active,
    Done,
    Dropped,
    Waiting,
    Blocked,
    Question,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TaskRecord {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    pub id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub status: TaskStatus,
    pub owner: Option<String>,
    pub revision: u64,
    pub ordinal: u64,
    pub episode: u64,
    pub result: Option<String>,
    pub evidence: Vec<String>,
    pub unresolved: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FactRecord {
    pub id: String,
    pub task_id: Option<String>,
    pub text: String,
    pub evidence: Vec<String>,
    pub revision: u64,
    pub session: String,
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ChildSummary {
    pub parent_id: Option<String>,
    pub version: u64,
    pub total: u64,
    pub open: u64,
    pub active: u64,
    pub complete: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MemRequest {
    pub mode: String,
    pub protocol_version: u32,
    pub project: String,
    pub branch: String,
    pub session: String,
    pub command_id: String,
    pub version: u64,
    pub cursor: Option<String>,
    pub reserved_ids: Vec<String>,
    pub tasks: Vec<TaskRecord>,
    pub facts: Vec<FactRecord>,
    pub children: Vec<ChildSummary>,
    pub catalog_complete: bool,
    pub next_cursor: Option<String>,
    pub op: MemOp,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContextEffect {
    Enter {
        task_id: String,
        ancestry: Vec<String>,
        episode: u64,
    },
    Return {
        task_id: String,
        parent_id: Option<String>,
        result: String,
        evidence: Vec<String>,
        unresolved: Vec<String>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MemResponse {
    pub protocol_version: u32,
    pub project: String,
    pub branch: String,
    pub session: String,
    pub command_id: String,
    pub base_version: u64,
    pub task_writes: Vec<TaskRecord>,
    pub fact_writes: Vec<FactRecord>,
    pub read_set: Vec<String>,
    pub effect: Option<ContextEffect>,
    pub tasks: Vec<TaskRecord>,
    pub facts: Vec<FactRecord>,
    pub next_cursor: Option<String>,
}
#[cfg(test)]
mod tests {
    #[test]
    fn next_rejects_unknown_fields() {
        for field in ["task_id", "owner", "session", "forged"] {
            let wire = serde_json::json!({"op": "next", field: "spoofed"});
            assert!(
                serde_json::from_value::<super::MemOp>(wire).is_err(),
                "{field}"
            );
        }
        assert_eq!(
            serde_json::from_str::<super::MemOp>(r#"{"op":"next"}"#).unwrap(),
            super::MemOp::Next
        );
    }
    #[test]
    fn unknown_operation_and_fields_rejected() {
        assert!(
            serde_json::from_str::<super::MemOp>(
                r#"{"op":"todo","title":"x","children":[],"parent_id":null,"forged":true}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<super::MemOp>(r#"{"op":"invent"}"#).is_err());
    }
}
