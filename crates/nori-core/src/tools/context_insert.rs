//! The internal tool for inserting items into the context. It is a tool like any other: the model
//! can call it, a plugin can replace it by name, and its result carries the items the loop appends
//! right after that result.

use std::path::PathBuf;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::{
    ContextItem, CoreError, CoreResult, Role, Tool, ToolContext, ToolResult,
    attachments::{materialize_images, push_attachments},
    tool::optional_string,
};

pub struct ContextInsertTool;

#[async_trait]
impl Tool for ContextInsertTool {
    fn name(&self) -> &str {
        "context_insert"
    }

    fn description(&self) -> &str {
        "Insert items into your own context (text items, or role=user items carrying local image files via `paths`). They follow this call's result and are sent to you from the next model call on. Use it to pin plans/decisions or to attach local screenshots/images when your model supports image input. `name` labels them in the interface. To remove or rewrite stale items/images, edit the context file."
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
                            "content": { "type": "string", "description": "Text content. Can be omitted only when `paths` attaches images (a caption is generated)." },
                            "paths": {
                                "type": "array",
                                "maxItems": 8,
                                "items": { "type": "string" },
                                "description": "Optional local image files (PNG/JPEG/GIF/WebP, workspace-relative or absolute paths) to attach as image attachments on this item. Only allowed with role='user' and when the model supports image input."
                            }
                        },
                        "additionalProperties": false
                    }
                }
            },
            "required": ["items", "context_reason"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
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
        let mut image_count = 0usize;
        for value in raw {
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
            let text_opt = value
                .get("content")
                .and_then(Value::as_str)
                .filter(|content| !content.trim().is_empty());
            let mut resolved_paths = Vec::new();
            if let Some(paths_value) = value.get("paths") {
                let list = paths_value.as_array().ok_or_else(|| CoreError::Tool {
                    tool: "context_insert".into(),
                    message: "`paths` must be an array of image file path strings".into(),
                })?;
                for entry in list {
                    let raw_path =
                        entry
                            .as_str()
                            .filter(|p| !p.trim().is_empty())
                            .ok_or_else(|| CoreError::Tool {
                                tool: "context_insert".into(),
                                message: "every `paths` entry must be a non-empty file path string"
                                    .into(),
                            })?;
                    resolved_paths.push(context.resolve(raw_path));
                }
            }

            let text = if !resolved_paths.is_empty() {
                if role != Role::User {
                    return Ok(ToolResult::failure(
                        "context_insert: items with `paths` (image attachments) must use role='user' so providers send them as image inputs.".to_owned(),
                    ));
                }
                let attachments = match materialize_images(
                    &context.session_dir,
                    &resolved_paths,
                    &context.input_modalities,
                )
                .await
                {
                    Ok(attachments) => attachments,
                    Err(message) => {
                        return Ok(ToolResult::failure(format!("context_insert: {message}")));
                    }
                };
                image_count += attachments.len();
                let caption = text_opt.map(str::to_owned).unwrap_or_else(|| {
                    let names: Vec<&str> = resolved_paths
                        .iter()
                        .filter_map(|p: &PathBuf| p.file_name()?.to_str())
                        .collect();
                    format!("Images attached via context_insert: {}", names.join(", "))
                });
                let mut item = ContextItem::message(role, caption);
                push_attachments(&mut item, attachments);
                item.extra
                    .insert("name".to_owned(), Value::String(name.clone()));
                items.push(item);
                continue;
            } else {
                match text_opt {
                    Some(text) => text.to_owned(),
                    None => {
                        return Err(CoreError::Tool {
                            tool: "context_insert".into(),
                            message: "every item needs a non-empty `content` string unless it provides `paths`".into(),
                        });
                    }
                }
            };
            let mut item = ContextItem::message(role, text);
            item.extra
                .insert("name".to_owned(), Value::String(name.clone()));
            items.push(item);
        }
        let count = items.len();
        let img_note = if image_count > 0 {
            format!(" with {image_count} image attachment(s)")
        } else {
            String::new()
        };
        Ok(ToolResult::success_with_context(
            format!(
                "Inserted {count} item(s){img_note} into the context as `{name}`. They follow this result and are sent to you from the next call on."
            ),
            items,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::fs;

    fn context_in(dir: &std::path::Path, input_modalities: Option<Vec<String>>) -> ToolContext {
        let (events, _rx) = tokio::sync::mpsc::unbounded_channel();
        ToolContext {
            session_id: crate::SessionId::new(),
            workspace: dir.to_path_buf(),
            session_dir: dir.join("session"),
            call_id: "call".into(),
            cancellation: tokio_util::sync::CancellationToken::new(),
            events,
            input_modalities,
        }
    }

    fn context() -> ToolContext {
        context_in(std::path::Path::new("."), None)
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
    async fn paths_attach_images_to_user_items_and_respect_modality_and_role() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("a.png"), b"\x89PNG\r\n\x1a\nAAA")
            .await
            .unwrap();
        fs::write(dir.path().join("b.jpg"), b"\xff\xd8\xffBBB")
            .await
            .unwrap();

        let result = ContextInsertTool
            .execute(
                context_in(dir.path(), Some(vec!["text".into(), "image".into()])),
                json!({
                    "context_reason": "对比两张界面截图。",
                    "name": "ref-images",
                    "items": [{ "paths": ["a.png", "b.jpg"] }]
                }),
            )
            .await
            .unwrap();
        assert!(!result.is_error, "{}", result.content);
        assert_eq!(result.insert.len(), 1);
        assert_eq!(result.insert[0].attachments().len(), 2);
        assert_eq!(result.insert[0].attachments()[1]["mime_type"], "image/jpeg");
        assert_eq!(result.insert[0].name(), Some("ref-images"));

        let text_only = ContextInsertTool
            .execute(
                context_in(dir.path(), Some(vec!["text".into()])),
                json!({"context_reason":"看图", "items":[{"paths":["a.png"]}]}),
            )
            .await
            .unwrap();
        assert!(text_only.is_error && text_only.insert.is_empty());

        let bad_role = ContextInsertTool
            .execute(
                context_in(dir.path(), Some(vec!["image".into()])),
                json!({"context_reason":"看图", "items":[{"role":"assistant","paths":["a.png"]}]}),
            )
            .await
            .unwrap();
        assert!(bad_role.is_error && bad_role.insert.is_empty());

        let missing_both = ContextInsertTool
            .execute(
                context_in(dir.path(), None),
                json!({"context_reason":"空项", "items":[{}]}),
            )
            .await;
        assert!(missing_both.is_err());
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
