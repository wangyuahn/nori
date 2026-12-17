//! The internal tool for inserting items into the context. It is a tool like any other: the model
//! can call it, a plugin can replace it by name, and its result carries the items the loop appends
//! right after that result.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::{
    ContextItem, CoreError, CoreResult, Role, Tool, ToolContext, ToolResult, tool::optional_string,
};

pub struct ContextInsertTool;

#[async_trait]
impl Tool for ContextInsertTool {
    fn name(&self) -> &str {
        "context_insert"
    }

    fn description(&self) -> &str {
        "Insert items into your own context. They follow this call's result and are sent to you from the next \
         model call on, exactly as written. Use it to pin what must not get lost: a plan, a decision, the \
         state of a long task. `name` says in a few words what the items are; the interface shows it. To \
         remove or rewrite a lot of the context, edit the context file instead."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "context_reason": crate::context::reason_schema(),
                "name": { "type": "string", "description": "What these items are, in a few words." },
                "items": {
                    "type": "array",
                    "minItems": 1,
                    "description": "The items, in the order they should be read.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "role": { "type": "string", "enum": ["user", "assistant", "system"], "default": "user" },
                            "content": { "type": "string" }
                        },
                        "required": ["content"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["items", "context_reason"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, _context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        if crate::context::context_reason(&arguments).is_none() {
            return Ok(ToolResult::failure(crate::context::REASON_REQUIRED));
        }
        let name = optional_string(&arguments, "name")?
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "context_insert".to_owned());
        let raw = arguments
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| CoreError::Tool {
                tool: "context_insert".into(),
                message: "`items` is required and must be an array".into(),
            })?;
        if raw.is_empty() {
            return Err(CoreError::Tool {
                tool: "context_insert".into(),
                message: "`items` must hold at least one item".into(),
            });
        }
        let mut items = Vec::with_capacity(raw.len());
        for value in raw {
            let content = value
                .get("content")
                .and_then(Value::as_str)
                .filter(|content| !content.trim().is_empty())
                .ok_or_else(|| CoreError::Tool {
                    tool: "context_insert".into(),
                    message: "every item needs a non-empty `content` string".into(),
                })?;
            let role = match value.get("role").and_then(Value::as_str).unwrap_or("user") {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                "system" => Role::System,
                other => {
                    return Err(CoreError::Tool {
                        tool: "context_insert".into(),
                        message: format!("`{other}` is not a role; use user, assistant or system"),
                    });
                }
            };
            let mut item = ContextItem::message(role, content);
            item.extra
                .insert("name".to_owned(), Value::String(name.clone()));
            items.push(item);
        }
        let count = items.len();
        Ok(ToolResult::success_with_context(
            format!(
                "Inserted {count} item(s) into the context as `{name}`. They follow this result and are sent to you from the next call on."
            ),
            items,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> ToolContext {
        let (events, _rx) = tokio::sync::mpsc::unbounded_channel();
        ToolContext {
            session_id: crate::SessionId::new(),
            workspace: std::path::PathBuf::from("."),
            session_dir: std::path::PathBuf::from("."),
            call_id: "call".into(),
            cancellation: tokio_util::sync::CancellationToken::new(),
            events,
        }
    }

    #[tokio::test]
    async fn items_carry_their_name_and_become_the_result() {
        let result = ContextInsertTool
            .execute(
                context(),
                json!({
                    "context_reason": "保留下次需要的执行计划。",
                    "name": "plan",
                    "items": [{ "content": "first" }, { "role": "system", "content": "second" }]
                }),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.insert.len(), 2);
        assert_eq!(result.insert[0].role, Role::User);
        assert_eq!(result.insert[1].role, Role::System);
        assert_eq!(result.insert[0].name(), Some("plan"));
    }

    #[tokio::test]
    async fn insertion_requires_a_short_reason() {
        for reason in [
            String::new(),
            " \n ".into(),
            "two\nlines".into(),
            "长".repeat(121),
        ] {
            let result = ContextInsertTool
                .execute(
                    context(),
                    json!({"items":[{"content":"note"}], "context_reason":reason}),
                )
                .await
                .unwrap();
            assert!(result.is_error && result.insert.is_empty());
        }
    }

    #[tokio::test]
    async fn empty_items_and_unknown_roles_are_refused() {
        let empty = ContextInsertTool
            .execute(
                context(),
                json!({ "context_reason":"保留计划", "items": [] }),
            )
            .await;
        assert!(empty.is_err());
        let role = ContextInsertTool
            .execute(
                context(),
                json!({ "context_reason":"保留计划", "items": [{ "role": "tool", "content": "x" }] }),
            )
            .await;
        assert!(role.is_err());
    }
}
