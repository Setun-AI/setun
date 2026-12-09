use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub turns: u64,
    pub tools: u64,
    pub tokens: u64,
    pub seconds: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            turns: 32,
            tools: 64,
            tokens: 100_000,
            seconds: 300,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub endpoint: String,
    pub model: String,
    pub key_env: String,
    pub shell: bool,
    pub policy: Policy,
    pub limits: Limits,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    PlainLoop,
    RecoverableFrames,
    WasmMem,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryCursor {
    pub branch: String,
    pub version: u64,
    pub task: Option<String>,
    #[serde(default)]
    pub goals: Vec<String>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Usage {
    pub turns: u64,
    pub tools: u64,
    /// Conservative UTF-8 byte charges for requests plus reserved output tokens.
    pub tokens: u64,
    pub elapsed_ms: u64,
    pub provider_tokens: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub id: String,
    pub parent: Option<String>,
    pub return_call: Option<String>,
    pub status: String,
    pub messages: Vec<Value>,
    pub evidence: Vec<String>,
    #[serde(default)]
    pub archive_head: Option<String>,
    #[serde(default)]
    pub retired_rounds: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    pub id: String,
    pub workspace: String,
    pub config: Config,
    pub active: String,
    pub frames: BTreeMap<String, Frame>,
    pub pending: Vec<Call>,
    pub inflight: Option<Call>,
    pub plain_history: Vec<Value>,
    pub clock_anchor_ms: Option<u64>,
    pub pending_final: bool,
    pub request_inflight: bool,
    pub status: String,
    pub usage: Usage,
    #[serde(default)]
    pub memory: Option<MemoryCursor>,
    #[serde(default = "default_context_bytes")]
    pub context_bytes: usize,
    #[serde(default)]
    pub protected_users: Vec<Value>,
}
fn default_context_bytes() -> usize {
    131072
}
impl State {
    pub fn frame(&self) -> &Frame {
        &self.frames[&self.active]
    }
    pub fn frame_mut(&mut self) -> &mut Frame {
        self.frames
            .get_mut(&self.active)
            .expect("active frame exists")
    }
}
pub fn message(role: &str, content: impl Into<String>) -> Value {
    serde_json::json!({"role":role,"content":content.into()})
}
pub fn tool_message(id: &str, content: &Value) -> Value {
    serde_json::json!({"role":"tool","tool_call_id":id,"content":content.to_string()})
}
