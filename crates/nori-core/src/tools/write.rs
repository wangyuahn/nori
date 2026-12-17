use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::fs;

use crate::{
    CoreResult, Tool, ToolContext, ToolResult, tool::required_string, tools::display_path,
};

pub struct WriteTool;

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn description(&self) -> &str {
        "Write a text file, creating parent directories and replacing the file if it exists."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "context_reason": crate::context::reason_schema(),
                "path": { "type": "string", "description": "File to write, relative to the workspace or absolute." },
                "content": { "type": "string", "description": "The full content of the file." }
            },
            "required": ["path", "content"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let path = context.resolve(&required_string(&arguments, "path")?);
        let content = required_string(&arguments, "content")?;
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent).await
        {
            return Ok(ToolResult::failure(format!(
                "write: {}: {error}",
                parent.display()
            )));
        }
        match fs::write(&path, &content).await {
            Ok(()) => Ok(ToolResult::success(format!(
                "Wrote {} bytes to {}",
                content.len(),
                display_path(&context.workspace, &path)
            ))),
            Err(error) => Ok(ToolResult::failure(format!(
                "write: {}: {error}",
                display_path(&context.workspace, &path)
            ))),
        }
    }
}
