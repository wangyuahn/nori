use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{ContextItem, CoreError, CoreResult};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeSettings {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub disabled_tools: std::collections::BTreeSet<String>,
    pub profile_choices: std::collections::BTreeMap<String, String>,
    pub profile_models: std::collections::BTreeMap<String, ModelSelection>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

impl ModelSelection {
    pub fn valid(&self) -> bool {
        self.model
            .as_ref()
            .is_none_or(|m| !m.trim().is_empty() && m.len() <= 512)
            && self.reasoning_effort.as_deref().is_none_or(effort_token_ok)
    }
}

/// Effort names come from each model's catalog (`low/high/max` for DeepSeek, `xhigh` for OpenAI,
/// etc.): allow any short lowercase identifier, and validate support in the provider plugin.
fn effort_token_ok(value: &str) -> bool {
    let mut bytes = value.bytes();
    if value.len() > 32 {
        return false;
    }
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

impl RuntimeSettings {
    pub fn selection(&self, session: &crate::Session) -> ModelSelection {
        let selected = match &session.profile {
            Some(id) => self.profile_models.get(id),
            None => session.model_override.as_ref(),
        };
        selected.cloned().unwrap_or_else(|| ModelSelection {
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelTool {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// Estimated token counts of the six parts of a model request. Their sum is the request estimate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    pub system: u64,
    pub tools: u64,
    pub user: u64,
    pub reminders: u64,
    pub assistant: u64,
    pub tool_results: u64,
}

impl ContextBreakdown {
    pub fn total(self) -> u64 {
        self.system + self.tools + self.user + self.reminders + self.assistant + self.tool_results
    }
}

/// Everything one model call is made of. `items` is the context file's content; `system` is not in the
/// file, it is built for each call and can be replaced by a `PromptBuilder` or a hook.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    #[serde(default)]
    pub session_dir: Option<std::path::PathBuf>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    pub system: String,
    pub items: Vec<ContextItem>,
    pub tools: Vec<ModelTool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelEvent {
    TextDelta(String),
    /// What the model is thinking, as it thinks it. Kept apart from the text for UI display; whether
    /// it is also echoed back on later requests depends on the provider/protocol passback settings.
    ReasoningDelta(String),
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
    },
    /// The response is complete. No event may follow.
    Finished,
}

pub type ModelEventStream = mpsc::Receiver<CoreResult<ModelEvent>>;

/// A provider. Replace it to speak a different API, add caching, route between models, or replay tests.
#[async_trait]
pub trait Model: Send + Sync {
    async fn stream(&self, request: ModelRequest) -> CoreResult<ModelEventStream>;

    /// The context window of `model`, in tokens, when the provider knows it.
    async fn context_window(&self, _model: Option<&str>) -> Option<u64> {
        None
    }

    /// Confirmed input modalities of `model` (for example `["text", "image"]`). `None` means the
    /// provider does not report confirmed modality metadata (treated as unknown/optimistic by media
    /// tools and hydration); explicit non-empty lists are enforced.
    async fn input_modalities(&self, _model: Option<&str>) -> Option<Vec<String>> {
        None
    }
}

/// Provider configuration is separate from model-visible tools and messages.
#[async_trait]
pub trait ModelProvider: Model {
    async fn configure(&self, action: serde_json::Value) -> CoreResult<serde_json::Value>;
}

/// Stands in for a provider that is not configured; every call fails with the given message.
pub struct UnavailableModel(pub String);

#[async_trait]
impl Model for UnavailableModel {
    async fn stream(&self, _request: ModelRequest) -> CoreResult<ModelEventStream> {
        Err(CoreError::Model(self.0.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_accepts_catalog_native_values_and_rejects_garbage() {
        for ok in [None, Some("max"), Some("xhigh"), Some("low"), Some("ultra"), Some("thinking_v2")] {
            assert!(ModelSelection { model: None, reasoning_effort: ok.map(str::to_owned) }.valid(), "should accept {ok:?}");
        }
        for bad in [Some(""), Some("Max"), Some("high\n"), Some(" high"), Some("a b"), Some("x".repeat(40).as_str())] {
            assert!(!ModelSelection { model: None, reasoning_effort: bad.map(str::to_owned) }.valid(), "should reject {bad:?}");
        }
    }
}
