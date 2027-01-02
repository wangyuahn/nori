/*!
Write a Nori plugin as a process. [`serve`] speaks the protocol the core expects (the same one any
other language can implement): describe what the plugin provides (tools, the events it handles,
the pieces it adds to the system prompt), then answer tool and event calls, one JSON object per
line on stdin and stdout.

```no_run
use nori_plugin::{Plugin, ToolOutput, ToolSpec, serve};
use serde_json::{Value, json};

struct Hello;

#[async_trait::async_trait]
impl Plugin for Hello {
    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "hello".into(),
            description: "Greet someone.".into(),
            parameters: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
        }]
    }
    async fn call_tool(&self, name: &str, arguments: Value, _context: Value) -> Result<ToolOutput, String> {
        match name {
            "hello" => Ok(ToolOutput::ok(format!("Hello, {}!", arguments["name"].as_str().unwrap_or("world")))),
            other => Err(format!("unknown tool {other}")),
        }
    }
}

# async fn run() -> std::io::Result<()> { serve(Hello).await }
```
*/

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Clone, Debug, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    /// Items to insert into the context after this result: `[{"role": "user", "content": "..."}]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub insert: Vec<Value>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            insert: Vec::new(),
        }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            insert: Vec::new(),
        }
    }

    /// A successful output that also inserts items into the context.
    pub fn with_context(mut self, items: Vec<Value>) -> Self {
        self.insert = items;
        self
    }
}

/// A named piece of the system prompt.
#[derive(Clone, Debug, Serialize)]
pub struct PromptSpec {
    pub name: String,
    pub text: String,
    #[serde(default)]
    pub priority: i32,
}

/// A skill the plugin offers. An id without `:` is prefixed with the plugin id by the core.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "text")]
    pub prompt: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub default_enabled: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChatProfile {
    pub independent_model: bool,
    pub inherit_tools: bool,
    pub label: String,
    pub system: String,
    pub default: bool,
    pub color: Option<String>,
    pub choices: Vec<String>,
}

/// The events a plugin may handle.
pub const EVENTS: [&str; 11] = [
    "session_created",
    "session_deleted",
    "turn_started",
    "before_model",
    "model_responded",
    "context_usage",
    "before_tool",
    "after_tool",
    "context_edited",
    "turn_finished",
    "turn_failed",
];

#[async_trait]
pub trait Plugin: Send + Sync {
    fn profile(&self) -> Option<ChatProfile> {
        None
    }
    fn tools(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    /// Names from [`EVENTS`].
    fn events(&self) -> Vec<&'static str> {
        Vec::new()
    }
    /// Pieces this plugin adds to the system prompt.
    fn prompts(&self) -> Vec<PromptSpec> {
        Vec::new()
    }
    /// Skills this plugin provides.
    fn skills(&self) -> Vec<SkillSpec> {
        Vec::new()
    }
    /// `context` has `session_id`, `workspace`, `session_dir` and `call_id`.
    async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        context: Value,
    ) -> Result<ToolOutput, String>;
    /// `payload` is `{"event": {...}, "session": {...}}`. Return the fields to change, e.g.
    /// `{"decision": "block", "reason": "..."}` for `before_tool`, or
    /// `{"insert": {"source": "...", "items": [{"role": "user", "content": "..."}]}}` for any event.
    async fn on_event(&self, _event: &str, _payload: Value) -> Result<Value, String> {
        Ok(json!({}))
    }
}

#[derive(Deserialize)]
struct Incoming {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    hook: Option<String>,
    #[serde(default)]
    arguments: Value,
    #[serde(default)]
    context: Value,
    #[serde(default)]
    payload: Value,
}

/// Run the plugin until stdin closes.
pub async fn serve(plugin: impl Plugin) -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        let Ok(message) = serde_json::from_str::<Incoming>(&line) else {
            continue;
        };
        let answer = match message.kind.as_str() {
            "describe" => {
                let mut reply = json!({
                "type": "describe",
                "tools": plugin.tools(),
                "hooks": plugin.events(),
                "prompts": plugin.prompts(),
                "skills": plugin.skills(),
                });
                if let Some(profile) = plugin.profile() {
                    reply["profile"] = json!(profile);
                }
                reply
            }
            "call" => {
                let id = message.id.unwrap_or_default();
                let result = match message.method.as_deref() {
                    Some("tool") => plugin
                        .call_tool(message.name.as_deref().unwrap_or_default(), message.arguments, message.context)
                        .await
                        .map(|output| json!({ "type": "result", "id": id, "content": output.content, "is_error": output.is_error, "insert": output.insert })),
                    Some("hook") => plugin
                        .on_event(message.hook.as_deref().unwrap_or_default(), message.payload)
                        .await
                        .map(|data| json!({ "type": "result", "id": id, "data": data })),
                    other => Err(format!("unknown method {other:?}")),
                };
                match result {
                    Ok(value) => value,
                    Err(message) => json!({ "type": "error", "id": id, "message": message }),
                }
            }
            _ => continue,
        };
        out.write_all(serde_json::to_string(&answer)?.as_bytes())
            .await?;
        out.write_all(b"\n").await?;
        out.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_spec_accepts_text_alias_and_optional_defaults() {
        let spec: SkillSpec = serde_json::from_value(json!({"id": "rules", "text": "Body"})).unwrap();
        assert_eq!(spec.id, "rules");
        assert_eq!(spec.prompt, "Body");
        assert_eq!(spec.name, None);
        assert!(spec.tools.is_empty());
        assert_eq!(spec.priority, 0);
        assert!(!spec.default_enabled);
        let value = serde_json::to_value(&spec).unwrap();
        assert_eq!(value["prompt"], "Body");
        assert!(value.get("name").is_none());
    }
}
