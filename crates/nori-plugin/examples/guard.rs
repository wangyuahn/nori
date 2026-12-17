//! A plugin with one tool and one hook: `count_words`, and a `before_tool` hook that refuses
//! `bash` commands containing `rm -rf /`. Run it through a package with
//! `command = ["cargo", "run", "--example", "guard"]`, or use it as a starting point.

use nori_plugin::{Plugin, ToolOutput, ToolSpec, serve};
use serde_json::{Value, json};

struct Guard;

#[async_trait::async_trait]
impl Plugin for Guard {
    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "count_words".into(),
            description: "Count the words in a text.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
                "additionalProperties": false
            }),
        }]
    }

    fn events(&self) -> Vec<&'static str> {
        vec!["before_tool"]
    }

    async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        _context: Value,
    ) -> Result<ToolOutput, String> {
        match name {
            "count_words" => {
                let text = arguments["text"].as_str().ok_or("`text` is required")?;
                Ok(ToolOutput::ok(format!(
                    "{}",
                    text.split_whitespace().count()
                )))
            }
            other => Err(format!("unknown tool {other}")),
        }
    }

    async fn on_event(&self, event: &str, payload: Value) -> Result<Value, String> {
        let call = &payload["event"]["call"];
        if event == "before_tool"
            && call["name"] == "bash"
            && call["arguments"]["command"]
                .as_str()
                .is_some_and(|command| command.contains("rm -rf /"))
        {
            return Ok(json!({ "decision": "block", "reason": "that command is not allowed" }));
        }
        Ok(json!({ "decision": "allow" }))
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    serve(Guard).await
}
