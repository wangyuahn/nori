use async_trait::async_trait;
use globset::Glob;
use regex::RegexBuilder;
use serde_json::{Value, json};
use tokio::fs;

use crate::{
    CoreResult, Tool, ToolContext, ToolResult,
    tool::{optional_bool, optional_string, optional_u64, required_string},
    tools::{display_path, resolve_or_workspace, walk},
};

pub struct GrepTool;

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search file contents with a regular expression. Returns matching files, matching lines or per-file counts."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regular expression to search for." },
                "path": { "type": "string", "description": "File or directory to search. Default: the workspace." },
                "include": { "type": "string", "description": "Only search files matching this glob, e.g. *.rs." },
                "case_insensitive": { "type": "boolean", "description": "Ignore case. Default false." },
                "output_mode": {
                    "type": "string",
                    "enum": ["files_with_matches", "content", "count"],
                    "description": "What to return. Default files_with_matches."
                },
                "max_results": { "type": "integer", "description": "Maximum number of results. Default 200." }
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let pattern = required_string(&arguments, "pattern")?;
        let root = resolve_or_workspace(&context, optional_string(&arguments, "path")?);
        let case_insensitive = optional_bool(&arguments, "case_insensitive")?.unwrap_or(false);
        let mode = optional_string(&arguments, "output_mode")?
            .unwrap_or_else(|| "files_with_matches".into());
        let max_results = optional_u64(&arguments, "max_results")?
            .unwrap_or(200)
            .max(1) as usize;
        let regex = match RegexBuilder::new(&pattern)
            .case_insensitive(case_insensitive)
            .build()
        {
            Ok(regex) => regex,
            Err(error) => {
                return Ok(ToolResult::failure(format!(
                    "grep: invalid pattern: {error}"
                )));
            }
        };
        let include = match optional_string(&arguments, "include")? {
            Some(glob) => match Glob::new(&glob) {
                Ok(glob) => Some(glob.compile_matcher()),
                Err(error) => {
                    return Ok(ToolResult::failure(format!(
                        "grep: invalid include glob: {error}"
                    )));
                }
            },
            None => None,
        };

        let mut out: Vec<String> = Vec::new();
        let mut truncated = false;
        'files: for entry in walk(&root).filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if let Some(include) = &include
                && !include.is_match(path)
                && !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| include.is_match(name))
            {
                continue;
            }
            let Ok(raw) = fs::read(path).await else {
                continue;
            };
            if raw.iter().take(8000).any(|byte| *byte == 0) {
                continue;
            }
            let text = String::from_utf8_lossy(&raw);
            let shown = display_path(&context.workspace, path);
            match mode.as_str() {
                "content" => {
                    for (index, line) in text.lines().enumerate() {
                        if regex.is_match(line) {
                            out.push(format!("{shown}:{}:{line}", index + 1));
                            if out.len() >= max_results {
                                truncated = true;
                                break 'files;
                            }
                        }
                    }
                }
                "count" => {
                    let count = text.lines().filter(|line| regex.is_match(line)).count();
                    if count > 0 {
                        out.push(format!("{shown}:{count}"));
                        if out.len() >= max_results {
                            truncated = true;
                            break;
                        }
                    }
                }
                _ => {
                    if text.lines().any(|line| regex.is_match(line)) {
                        out.push(shown);
                        if out.len() >= max_results {
                            truncated = true;
                            break;
                        }
                    }
                }
            }
        }
        if out.is_empty() {
            return Ok(ToolResult::success("No matches"));
        }
        if truncated {
            out.push(format!("… truncated at {max_results} results"));
        }
        Ok(ToolResult::success(out.join("\n")))
    }
}
