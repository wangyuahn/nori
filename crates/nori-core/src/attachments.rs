//! Shared helpers for attaching local image files into a session's context and hydrating
//! attachment file paths into wire-ready `data_url`s on the in-memory request copy.

use std::path::{Component, Path, PathBuf};

use base64::Engine;
use serde_json::{Value, json};
use tokio::fs;

use crate::ContextItem;

/// Per-image cap aligned with bridge user-upload limits.
pub(crate) const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// Whole attachment size cap accepted by providers and bridge uploads.
pub(crate) const MAX_ATTACHMENT_BYTES: u64 = 48 * 1024 * 1024;
/// Keep one context item's media fan-out bounded.
pub(crate) const MAX_IMAGES_PER_ITEM: usize = 8;

/// Detect a supported media kind by magic bytes first, extension second. Returns `(modality, mime)`.
pub(crate) fn detect_media(raw: &[u8], path: &Path) -> Option<(&'static str, &'static str)> {
    if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(("image", "image/png"));
    }
    if raw.starts_with(b"\xff\xd8\xff") {
        return Some(("image", "image/jpeg"));
    }
    if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        return Some(("image", "image/gif"));
    }
    if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return Some(("image", "image/webp"));
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(("image", "image/png")),
        "jpg" | "jpeg" => Some(("image", "image/jpeg")),
        "gif" => Some(("image", "image/gif")),
        "webp" => Some(("image", "image/webp")),
        "mp3" => Some(("audio", "audio/mpeg")),
        "wav" => Some(("audio", "audio/wav")),
        "mp4" => Some(("video", "video/mp4")),
        "webm" => Some(("video", "video/webm")),
        _ => None,
    }
}

pub(crate) fn mime_from_path(path: &Path, fallback: &str) -> String {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png".into(),
        "jpg" | "jpeg" => "image/jpeg".into(),
        "gif" => "image/gif".into(),
        "webp" => "image/webp".into(),
        "bmp" => "image/bmp".into(),
        "mp3" => "audio/mpeg".into(),
        "wav" => "audio/wav".into(),
        "mp4" => "video/mp4".into(),
        "webm" => "video/webm".into(),
        _ => fallback.to_owned(),
    }
}

/// `Ok(true)` = model explicitly supports image input; `Ok(false)` = provider did not report
/// confirmed modalities, attach optimistically and let upstream decide; `Err(message)` = known
/// explicit input list that excludes images.
pub(crate) fn check_image_modality(input_modalities: &Option<Vec<String>>) -> Result<bool, String> {
    match input_modalities {
        Some(list) if list.iter().any(|m| m == "image") => Ok(true),
        Some(list) if list.is_empty() => Ok(false),
        Some(list) => Err(format!(
            "model input modalities [{}] do not include 'image' (this model does not accept image input). Use a script/OCR for text or metrics, or switch to a vision-capable model; do not claim to have viewed the image.",
            list.join(", ")
        )),
        None => Ok(false),
    }
}

fn safe_file_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .take(80)
        .collect();
    if cleaned.is_empty() {
        "image".to_owned()
    } else {
        cleaned
    }
}

/// Validate every image first, then materialize copies into `<session_dir>/attachments/` and return
/// attachment descriptors matching user-uploaded attachments (so both providers and the UI work).
pub(crate) async fn materialize_images(
    session_dir: &Path,
    paths: &[PathBuf],
    input_modalities: &Option<Vec<String>>,
) -> Result<Vec<Value>, String> {
    check_image_modality(input_modalities)?;
    if paths.is_empty() || paths.len() > MAX_IMAGES_PER_ITEM {
        return Err(format!(
            "expected 1 to {MAX_IMAGES_PER_ITEM} image paths per item, got {}",
            paths.len()
        ));
    }
    let mut prepared = Vec::with_capacity(paths.len());
    let mut total = 0usize;
    for path in paths {
        let meta = fs::metadata(path)
            .await
            .map_err(|e| format!("image {}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("image {} is not a regular file", path.display()));
        }
        if meta.len() == 0 || meta.len() > MAX_IMAGE_BYTES as u64 {
            return Err(format!(
                "image {} size {} bytes is outside 1..{} bytes",
                path.display(),
                meta.len(),
                MAX_IMAGE_BYTES
            ));
        }
        let bytes = fs::read(path)
            .await
            .map_err(|e| format!("image {}: {e}", path.display()))?;
        let Some((modality, mime)) = detect_media(&bytes, path) else {
            return Err(format!(
                "file {} is not a supported image (use PNG, JPEG, GIF or WebP)",
                path.display()
            ));
        };
        if modality != "image" {
            return Err(format!(
                "file {} is {} input, not an image; only image files can be attached here",
                path.display(),
                modality
            ));
        }
        total += bytes.len();
        if total > MAX_ATTACHMENT_BYTES as usize {
            return Err(format!(
                "images in one item exceed the {} byte total attachment limit",
                MAX_ATTACHMENT_BYTES
            ));
        }
        let original = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image.png")
            .to_owned();
        prepared.push((bytes, mime, original));
    }

    let dir = session_dir.join("attachments");
    fs::create_dir_all(&dir).await.map_err(|e| {
        format!(
            "cannot create session attachments directory {}: {e}",
            dir.display()
        )
    })?;
    let mut out = Vec::with_capacity(prepared.len());
    for (bytes, mime, original) in prepared {
        let final_name = format!("{}-{}", uuid::Uuid::new_v4(), safe_file_stem(&original));
        let disk_path = dir.join(&final_name);
        fs::write(&disk_path, &bytes)
            .await
            .map_err(|e| format!("cannot store attachment {}: {e}", disk_path.display()))?;
        out.push(json!({
            "id": final_name,
            "name": original,
            "mime_type": mime,
            "modality": "image",
            "size": bytes.len(),
            "path": format!("attachments/{final_name}"),
        }));
    }
    Ok(out)
}

pub(crate) fn push_attachments(item: &mut ContextItem, attachments: Vec<Value>) {
    if attachments.is_empty() {
        return;
    }
    let slot = item
        .extra
        .entry("attachments".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(list) = slot.as_array_mut() {
        list.extend(attachments);
    }
}

fn safe_relative(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Fill missing `data_url` fields on in-memory request attachments from `path` (never mutating the
/// persisted transcript), and check attachment modalities against known model input modalities.
pub(crate) async fn hydrate_request_attachments(
    session_dir: Option<&Path>,
    workspace: &Path,
    items: &mut [ContextItem],
    input_modalities: &Option<Vec<String>>,
) -> Result<(), String> {
    for item in items.iter_mut() {
        if item.role == crate::Role::Tool {
            // Tool-role messages do not carry media on OpenAI/Responses wire formats.
            continue;
        }
        let Some(list) = item
            .extra
            .get_mut("attachments")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for entry in list.iter_mut() {
            let Some(map) = entry.as_object_mut() else {
                continue;
            };
            let mime_existing = map.get("mime_type").and_then(Value::as_str).unwrap_or("");
            let modality = map
                .get("modality")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    mime_existing
                        .split_once('/')
                        .map(|(kind, _)| kind.to_owned())
                })
                .unwrap_or_else(|| "image".to_owned());
            if let Some(allowed) = input_modalities
                && !allowed.is_empty()
                && modality != "text"
                && !allowed.iter().any(|m| m == &modality)
            {
                return Err(format!(
                    "context attachment modality '{modality}' is not supported by the selected model input modalities [{}]; remove that attachment from context or switch model",
                    allowed.join(", ")
                ));
            }
            let has_data_url = map
                .get("data_url")
                .and_then(Value::as_str)
                .is_some_and(|url| url.starts_with("data:") && url.contains(','));
            if has_data_url {
                continue;
            }
            let Some(raw_path) = map
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| !p.trim().is_empty())
            else {
                return Err(format!(
                    "context {modality} attachment has neither data_url nor path"
                ));
            };
            let candidate = resolve_attachment_path(raw_path, session_dir, workspace)
                .ok_or_else(|| format!("context attachment path not found: {raw_path}"))?;
            let meta = fs::metadata(&candidate)
                .await
                .map_err(|e| format!("context attachment {}: {e}", candidate.display()))?;
            if meta.len() > MAX_ATTACHMENT_BYTES {
                return Err(format!(
                    "context attachment {} exceeds 48MB limit",
                    candidate.display()
                ));
            }
            let bytes = fs::read(&candidate)
                .await
                .map_err(|e| format!("context attachment {}: {e}", candidate.display()))?;
            let mime = map
                .get("mime_type")
                .and_then(Value::as_str)
                .filter(|m| m.contains('/'))
                .map(str::to_owned)
                .unwrap_or_else(|| mime_from_path(&candidate, "application/octet-stream"));
            if modality == "image" && !mime.starts_with("image/") {
                return Err(format!(
                    "context attachment {} mime {mime} is not an image",
                    candidate.display()
                ));
            }
            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
            map.insert("mime_type".into(), json!(mime));
            map.insert("modality".into(), json!(modality));
            map.insert(
                "data_url".into(),
                json!(format!("data:{mime};base64,{encoded}")),
            );
        }
    }
    Ok(())
}

fn resolve_attachment_path(
    raw: &str,
    session_dir: Option<&Path>,
    workspace: &Path,
) -> Option<PathBuf> {
    let path = Path::new(raw);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    if !safe_relative(path) {
        return None;
    }
    if let Some(dir) = session_dir {
        let joined = dir.join(path);
        if joined.is_file() {
            return Some(joined);
        }
    }
    let in_ws = workspace.join(path);
    in_ws.is_file().then_some(in_ws)
}
