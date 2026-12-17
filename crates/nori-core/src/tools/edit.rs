use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::fs;

use crate::{
    CoreResult, Tool, ToolContext, ToolResult,
    tool::{optional_bool, required_string},
    tools::display_path,
};

pub struct EditTool;

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn description(&self) -> &str {
        "Replace an exact string in a file. The old string must be unique unless replace_all is true."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "context_reason": crate::context::reason_schema(),
                "path": { "type": "string", "description": "File to edit, relative to the workspace or absolute." },
                "old_string": { "type": "string", "description": "The exact text to replace, including indentation." },
                "new_string": { "type": "string", "description": "The replacement text." },
                "replace_all": { "type": "boolean", "description": "Replace every occurrence. Default false." }
            },
            "required": ["path", "old_string", "new_string"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let path = context.resolve(&required_string(&arguments, "path")?);
        let old = required_string(&arguments, "old_string")?;
        let new = required_string(&arguments, "new_string")?;
        let replace_all = optional_bool(&arguments, "replace_all")?.unwrap_or(false);
        let shown = display_path(&context.workspace, &path);
        if old == new {
            return Ok(ToolResult::failure(
                "edit: old_string and new_string are identical",
            ));
        }
        let content = match fs::read_to_string(&path).await {
            Ok(content) => content,
            Err(error) => return Ok(ToolResult::failure(format!("edit: {shown}: {error}"))),
        };
        let matches = content.matches(&old).count();
        if matches == 0 {
            return Ok(ToolResult::failure(format!(
                "edit: old_string was not found in {shown}"
            )));
        }
        if matches > 1 && !replace_all {
            return Ok(ToolResult::failure(format!(
                "edit: old_string occurs {matches} times in {shown}; add surrounding context or set replace_all"
            )));
        }
        let updated = if replace_all {
            content.replace(&old, &new)
        } else {
            content.replacen(&old, &new, 1)
        };
        match fs::write(&path, updated).await {
            Ok(()) => Ok(ToolResult::success(format!(
                "Edited {shown} ({matches} replacement{})",
                if matches == 1 { "" } else { "s" }
            ))),
            Err(error) => Ok(ToolResult::failure(format!("edit: {shown}: {error}"))),
        }
    }
}
