use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::fs;

use crate::{
    CoreResult, Tool, ToolContext, ToolResult,
    tool::{optional_u64, required_string},
    tools::display_path,
};

pub struct ReadTool;

const MAX_LINE_CHARS: usize = 2000;

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "Read a text file from the workspace. Returns numbered lines; use offset and limit for large files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File to read, relative to the workspace or absolute." },
                "offset": { "type": "integer", "description": "First line to return, 1-based. Default 1." },
                "limit": { "type": "integer", "description": "Maximum number of lines. Default 2000." }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let path = context.resolve(&required_string(&arguments, "path")?);
        let offset = optional_u64(&arguments, "offset")?.unwrap_or(1).max(1) as usize;
        let limit = optional_u64(&arguments, "limit")?.unwrap_or(2000).max(1) as usize;
        let shown = display_path(&context.workspace, &path);
        let raw = match fs::read(&path).await {
            Ok(raw) => raw,
            Err(error) => return Ok(ToolResult::failure(format!("read: {shown}: {error}"))),
        };
        let text = String::from_utf8_lossy(&raw);
        let lines: Vec<&str> = text.lines().collect();
        if lines.is_empty() {
            return Ok(ToolResult::success(format!("{shown} is empty")));
        }
        if offset > lines.len() {
            return Ok(ToolResult::failure(format!(
                "read: {shown} has {} lines, offset {offset} is past the end",
                lines.len()
            )));
        }
        let end = lines.len().min(offset - 1 + limit);
        let mut out = String::new();
        for (index, line) in lines[offset - 1..end].iter().enumerate() {
            let line = if line.len() > MAX_LINE_CHARS {
                let end = line
                    .char_indices()
                    .nth(MAX_LINE_CHARS)
                    .map_or(line.len(), |(index, _)| index);
                format!("{}…", &line[..end])
            } else {
                (*line).to_owned()
            };
            out.push_str(&format!("{:>6}\t{line}\n", offset + index));
        }
        if end < lines.len() {
            out.push_str(&format!(
                "… {} more lines (continue with offset={})",
                lines.len() - end,
                end + 1
            ));
        }
        Ok(ToolResult::success(out))
    }
}
