use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::fs;

use crate::{
    CoreResult, Role, Tool, ToolContext, ToolResult,
    attachments::{check_image_modality, detect_media, materialize_images, push_attachments},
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
        "Read a text file from the workspace (numbered lines, offset/limit), or attach a local image file into your own context so you can actually see it. On image files (PNG/JPEG/GIF/WebP) it checks the selected model's image input modality and inserts the image as an attachment item for your next model call (requires context_reason; images count toward context until removed). Never returns raw binary bytes as text."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File to read, relative to the workspace or absolute. For viewing an image, pass the image file path." },
                "offset": { "type": "integer", "description": "First line to return, 1-based (text files only). Default 1." },
                "limit": { "type": "integer", "description": "Maximum number of lines (text files only). Default 2000." },
                "context_reason": crate::context::reason_schema()
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let path = context.resolve(&required_string(&arguments, "path")?);
        let shown = display_path(&context.workspace, &path);
        let raw = match fs::read(&path).await {
            Ok(raw) => raw,
            Err(error) => return Ok(ToolResult::failure(format!("read: {shown}: {error}"))),
        };
        match detect_media(&raw, &path) {
            Some(("image", mime)) => {
                return Ok(
                    attach_image(&context, &arguments, &path, &shown, mime, raw.len()).await,
                );
            }
            Some(("audio", _)) => {
                return Ok(ToolResult::failure(format!(
                    "read: {shown} is an audio file; read does not attach audio. Transcribe it to text, or attach audio through a supported model input path."
                )));
            }
            Some(("video", _)) => {
                return Ok(ToolResult::failure(format!(
                    "read: {shown} is a video file; local video cannot be sent directly to model protocols. Extract keyframe screenshots (e.g. with ffmpeg) as PNG/JPG and read those image files if your model supports image input."
                )));
            }
            _ => {}
        }

        let offset = optional_u64(&arguments, "offset")?.unwrap_or(1).max(1) as usize;
        let limit = optional_u64(&arguments, "limit")?.unwrap_or(2000).max(1) as usize;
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

async fn attach_image(
    context: &ToolContext,
    arguments: &Value,
    path: &std::path::Path,
    shown: &str,
    mime: &str,
    size: usize,
) -> ToolResult {
    let known = match check_image_modality(&context.input_modalities) {
        Ok(known) => known,
        Err(message) => return ToolResult::failure(format!("read: {shown}: {message}")),
    };
    if crate::context::context_reason(arguments).is_none() {
        return ToolResult::failure(format!(
            "read: attaching image {shown} into context changes your context. Retry this read with context_reason (one short sentence, 1-120 characters). {}",
            crate::context::REASON_REQUIRED
        ));
    }
    let paths = vec![path.to_path_buf()];
    let attachments =
        match materialize_images(&context.session_dir, &paths, &context.input_modalities).await {
            Ok(attachments) => attachments,
            Err(message) => return ToolResult::failure(format!("read: {shown}: {message}")),
        };
    let kb = size.div_ceil(1024);
    let mut item = crate::ContextItem::message(
        Role::User,
        format!("Image loaded via read: {shown} ({mime}, {kb} KB)."),
    );
    push_attachments(&mut item, attachments);
    let unknown_note = if known {
        ""
    } else {
        " Note: provider did not report input modalities, so the image was attached optimistically."
    };
    ToolResult::success_with_context(
        format!(
            "Attached image `{shown}` ({mime}, {kb} KB) to your context. It follows the current tool batch's results as an image attachment and is visible to you from your next model call.{unknown_note}"
        ),
        vec![item],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    async fn run_with(
        input_modalities: Option<Vec<String>>,
        args: Value,
        files: &[(&str, &[u8])],
    ) -> (ToolResult, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        for (name, bytes) in files {
            fs::write(dir.path().join(name), bytes).await.unwrap();
        }
        let (events, _rx) = tokio::sync::mpsc::unbounded_channel();
        let context = ToolContext {
            session_id: crate::SessionId::new(),
            workspace: dir.path().to_path_buf(),
            session_dir: dir.path().join("session"),
            call_id: "call".into(),
            cancellation: tokio_util::sync::CancellationToken::new(),
            events,
            input_modalities,
        };
        let result = ReadTool.execute(context, args).await.unwrap();
        (result, dir)
    }

    #[tokio::test]
    async fn image_attaches_item_when_model_supports_image_modality() {
        let (result, dir) = run_with(
            Some(vec!["text".into(), "image".into()]),
            json!({"path": "shot.png", "context_reason": "查看页面截图布局。"}),
            &[("shot.png", b"\x89PNG\r\n\x1a\nfake-pixels")],
        )
        .await;
        let session_dir = dir.path().join("session");
        assert!(!result.is_error, "{}", result.content);
        assert_eq!(result.insert.len(), 1);
        let item = &result.insert[0];
        assert_eq!(item.role, Role::User);
        let atts = item.attachments();
        assert_eq!(atts.len(), 1);
        assert_eq!(atts[0]["modality"], "image");
        assert_eq!(atts[0]["mime_type"], "image/png");
        let rel = atts[0]["path"].as_str().unwrap();
        assert!(rel.starts_with("attachments/"));
        assert_eq!(
            atts[0]["id"].as_str().unwrap(),
            std::path::Path::new(rel)
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert!(
            session_dir.join(rel).is_file(),
            "materialized image must exist in session attachments"
        );
        assert!(!result.content.contains("\u{fffd}"));
    }

    #[tokio::test]
    async fn image_rejected_for_text_only_but_unconfirmed_is_optimistic() {
        let (text_only, _) = run_with(
            Some(vec!["text".into()]),
            json!({"path": "shot.png", "context_reason": "看图"}),
            &[("shot.png", b"\x89PNG\r\n\x1a\nfake")],
        )
        .await;
        assert!(text_only.is_error && text_only.insert.is_empty());
        assert!(text_only.content.contains("image"));

        let (unconfirmed, _) = run_with(
            Some(Vec::new()),
            json!({"path": "shot.png", "context_reason": "看图"}),
            &[("shot.png", b"\x89PNG\r\n\x1a\nfake")],
        )
        .await;
        assert!(!unconfirmed.is_error && unconfirmed.insert.len() == 1);

        let (no_reason, _) = run_with(
            Some(vec!["image".into()]),
            json!({"path": "shot.png"}),
            &[("shot.png", b"\x89PNG\r\n\x1a\nfake")],
        )
        .await;
        assert!(no_reason.is_error && no_reason.insert.is_empty());
        assert!(no_reason.content.contains("context_reason"));
    }

    #[tokio::test]
    async fn unknown_modalities_allow_optimistic_attach_and_text_unchanged() {
        let (unknown, _) = run_with(
            None,
            json!({"path": "shot.png", "context_reason": "看图"}),
            &[("shot.png", b"\x89PNG\r\n\x1a\n")],
        )
        .await;
        assert!(!unknown.is_error && unknown.insert.len() == 1);
        assert!(unknown.content.contains("optimistically"));

        let (text, _) = run_with(
            Some(vec!["text".into()]),
            json!({"path": "a.txt"}),
            &[("a.txt", b"hello\nworld")],
        )
        .await;
        assert!(!text.is_error && text.insert.is_empty() && text.content.contains("hello"));
    }
}
