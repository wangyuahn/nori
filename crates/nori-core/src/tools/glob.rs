use async_trait::async_trait;
use globset::Glob;
use serde_json::{Value, json};

use crate::{
    CoreResult, Tool, ToolContext, ToolResult,
    tool::{optional_string, optional_u64, required_string},
    tools::{display_path, resolve_or_workspace, walk},
};

pub struct GlobTool;

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn description(&self) -> &str {
        "List files matching a glob pattern such as src/**/*.rs, sorted by path."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Glob pattern, matched against paths relative to the search root." },
                "path": { "type": "string", "description": "Directory to search. Default: the workspace." },
                "max_results": { "type": "integer", "description": "Maximum number of files. Default 500." }
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let pattern = required_string(&arguments, "pattern")?;
        let root = resolve_or_workspace(&context, optional_string(&arguments, "path")?);
        let max_results = optional_u64(&arguments, "max_results")?
            .unwrap_or(500)
            .max(1) as usize;
        let matcher = match Glob::new(&pattern) {
            Ok(glob) => glob.compile_matcher(),
            Err(error) => {
                return Ok(ToolResult::failure(format!(
                    "glob: invalid pattern: {error}"
                )));
            }
        };
        let mut paths: Vec<String> = walk(&root)
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .filter(|entry| {
                entry
                    .path()
                    .strip_prefix(&root)
                    .is_ok_and(|relative| matcher.is_match(relative))
            })
            .map(|entry| display_path(&context.workspace, entry.path()))
            .collect();
        paths.sort();
        if paths.is_empty() {
            return Ok(ToolResult::success("No files match"));
        }
        let truncated = paths.len() > max_results;
        paths.truncate(max_results);
        let mut out = paths.join("\n");
        if truncated {
            out.push_str(&format!("\n… truncated at {max_results} files"));
        }
        Ok(ToolResult::success(out))
    }
}
