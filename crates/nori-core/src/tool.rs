use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{AgentEvent, ContextItem, CoreError, CoreResult, SessionId};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    /// Set by the loop only after an agent-initiated context change succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_reason: Option<String>,
    pub content: String,
    pub is_error: bool,
    /// Items the tool inserts into the context, marked with the tool's name unless already named.
    /// When several tools run in one batch, all `role=tool` results are written contiguously first
    /// and these items follow the whole batch in tool-call order. This is how the internal
    /// `context_insert` tool works; any tool can use it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub insert: Vec<ContextItem>,
}

impl ToolResult {
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            context_reason: None,
            content: content.into(),
            is_error: false,
            insert: Vec::new(),
        }
    }

    pub fn failure(content: impl Into<String>) -> Self {
        Self {
            context_reason: None,
            content: content.into(),
            is_error: true,
            insert: Vec::new(),
        }
    }

    /// A successful result that also inserts `items` into the context.
    pub fn success_with_context(content: impl Into<String>, items: Vec<ContextItem>) -> Self {
        Self {
            insert: items,
            ..Self::success(content)
        }
    }
}

/// What a tool gets to know about the turn it runs in.
pub struct ToolContext {
    pub session_id: SessionId,
    /// Directory relative paths resolve against and commands run in.
    pub workspace: PathBuf,
    /// The session's own directory (context file, journal, tool outputs).
    pub session_dir: PathBuf,
    pub call_id: String,
    pub cancellation: CancellationToken,
    pub events: mpsc::UnboundedSender<AgentEvent>,
    /// Input modalities of the model selected for this turn, when the provider reports them.
    /// `Some(list)` is a known list (empty = none confirmed); `None` means unknown.
    pub input_modalities: Option<Vec<String>>,
}

impl ToolContext {
    pub fn resolve(&self, path: &str) -> PathBuf {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        }
    }

    pub fn emit(&self, event: AgentEvent) {
        let _ = self.events.send(event);
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON Schema of the arguments.
    fn parameters(&self) -> Value;
    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult>;
}

pub fn required_string(arguments: &Value, name: &str) -> CoreResult<String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| CoreError::Tool {
            tool: name.into(),
            message: format!("`{name}` is required and must be a string"),
        })
}

pub fn optional_string(arguments: &Value, name: &str) -> CoreResult<Option<String>> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(CoreError::Tool {
            tool: name.into(),
            message: format!("`{name}` must be a string"),
        }),
    }
}

pub fn optional_u64(arguments: &Value, name: &str) -> CoreResult<Option<u64>> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| CoreError::Tool {
            tool: name.into(),
            message: format!("`{name}` must be a non-negative integer"),
        }),
    }
}

pub fn optional_bool(arguments: &Value, name: &str) -> CoreResult<Option<bool>> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| CoreError::Tool {
            tool: name.into(),
            message: format!("`{name}` must be a boolean"),
        }),
    }
}
