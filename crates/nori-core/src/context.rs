//! The context is a file. `transcript.json` holds exactly the items that are sent to the model; it is
//! rewritten after every round and anyone (the model through its tools, the user, a plugin) may edit it
//! between calls. An edit whose bytes differ from what the core last wrote replaces the in-memory items
//! before the next call.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::{fs, io::AsyncWriteExt};

use crate::{CoreError, CoreResult, SessionId, ToolCall, ToolResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One entry of the context file. Unknown fields are preserved so providers and plugins can carry their own
/// data (reasoning blocks, attachments) through the transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextItem {
    pub role: Role,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ContextItem {
    pub fn user(text: impl Into<String>) -> Self {
        Self::user_from(text, crate::MessageSender::User)
    }

    pub fn user_from(text: impl Into<String>, sender: crate::MessageSender) -> Self {
        let mut item = Self::new(Role::User, text);
        if sender != crate::MessageSender::User {
            item.extra.insert("sender".into(), json!(sender));
        }
        item
    }

    pub fn sender(&self) -> crate::MessageSender {
        serde_json::from_value(self.extra.get("sender").cloned().unwrap_or_default())
            .unwrap_or_default()
    }

    pub fn attachments(&self) -> &[Value] {
        self.extra
            .get("attachments")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// An item of any role, without tool calls. What `context_insert` accepts.
    pub fn message(role: Role, content: impl Into<String>) -> Self {
        Self::new(role, content)
    }

    /// The name of what put this item into the context, if it did not come from the model or the user.
    pub fn name(&self) -> Option<&str> {
        self.extra.get("name").and_then(Value::as_str)
    }

    pub fn assistant(text: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            tool_calls,
            ..Self::new(Role::Assistant, text)
        }
    }

    pub fn tool(call: &ToolCall, result: &ToolResult) -> Self {
        let mut item = Self {
            tool_call_id: Some(call.id.clone()),
            tool_name: Some(call.name.clone()),
            is_error: result.is_error,
            ..Self::new(Role::Tool, result.content.clone())
        };
        if let Some(reason) = &result.context_reason {
            item.extra.insert("context_reason".into(), json!(reason));
        }
        item
    }

    /// A message from the harness itself, shown to the model as user text.
    pub fn note(text: impl Into<String>) -> Self {
        Self::new(Role::User, format!("[harness] {}", text.into()))
    }

    /// A message from the harness itself that says where it comes from, e.g. `round_summary`. The
    /// name is kept in the item's `name` field and is not sent to the provider.
    pub fn note_named(name: &str, text: impl Into<String>) -> Self {
        let mut item = Self::note(text);
        item.extra
            .insert("name".to_owned(), Value::String(name.to_owned()));
        item
    }

    pub fn is_note(&self) -> bool {
        self.role == Role::User && self.content.starts_with("[harness]")
    }

    fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            is_error: false,
            extra: Map::new(),
        }
    }
}

pub(crate) const REASON_REQUIRED: &str = "Missing context_reason; nothing was inserted. Retry with context_reason: one short sentence for the user (1-120 characters, no line breaks).";

fn context_file_rejected_message(tool: &str) -> String {
    format!(
        "The `{tool}` tool already ran; this message replaces only its result and any non-context side effects of the tool remain in place. transcript.json changed on disk during the call without context_reason, so the context-file edit was rolled back on disk. If you meant to edit your context, retry the edit with context_reason: one short sentence for the user (1-120 characters, no line breaks). If this call was read-only, transcript.json was changed concurrently outside core."
    )
}

pub(crate) fn context_reason(arguments: &Value) -> Option<&str> {
    arguments
        .get("context_reason")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\n', '\r']) && s.chars().count() <= 120)
}

pub(crate) fn reason_schema() -> Value {
    json!({"type":"string", "minLength":1,"maxLength":120,
        "description":"Required when your tool call edits transcript.json or inserts context (including via bash). Briefly explain why in one sentence in the user's language."})
}

/// Parse `{"items": [...]}` or a bare `[...]`, the two shapes the file may be written in.
pub fn parse_transcript(raw: &[u8]) -> CoreResult<Vec<ContextItem>> {
    let value: Value = serde_json::from_slice(raw)
        .map_err(|error| CoreError::Context(format!("transcript is not valid JSON: {error}")))?;
    let items = match value {
        Value::Object(mut map) => map
            .remove("items")
            .ok_or_else(|| CoreError::Context("transcript object has no `items` field".into()))?,
        other => other,
    };
    serde_json::from_value(items)
        .map_err(|error| CoreError::Context(format!("transcript items are invalid: {error}")))
}

pub fn serialize_transcript(items: &[ContextItem]) -> CoreResult<Vec<u8>> {
    serde_json::to_vec_pretty(&json!({ "items": items }))
        .map_err(|error| CoreError::Context(error.to_string()))
}

pub(crate) fn transcript_sha(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One line of the append-only journal: everything that happened, including what was later edited out of
/// the context.
#[derive(Clone, Debug, Serialize)]
pub struct JournalEntry {
    pub at_ms: u128,
    pub kind: String,
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

impl JournalEntry {
    pub fn new(kind: impl Into<String>, data: Value) -> Self {
        let data = match data {
            Value::Object(map) => map,
            other => Map::from_iter([("value".into(), other)]),
        };
        Self {
            at_ms: crate::session::now_ms(),
            kind: kind.into(),
            data,
        }
    }
}

/// What changed when an external edit of the context file was adopted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub when: String,
    pub items_before: usize,
    pub items_after: usize,
    /// Items appended since the file was last written (this round's output); they are kept after the edit.
    pub kept_tail: usize,
}

/// Where a session's context lives. The store moves raw bytes; the file format is the core's.
#[async_trait]
pub trait ContextStore: Send + Sync {
    async fn read(&self, session: &SessionId) -> CoreResult<Option<Vec<u8>>>;
    async fn write(&self, session: &SessionId, raw: &[u8]) -> CoreResult<()>;
    async fn read_last_good(&self, session: &SessionId) -> CoreResult<Option<Vec<u8>>>;
    async fn write_last_good(&self, session: &SessionId, raw: &[u8]) -> CoreResult<()>;
    /// Hash of the last context write done through core (save or `Agent::write_context`), used to tell
    /// core API writes apart from direct file edits made by a running tool.
    async fn read_core_sha(&self, _session: &SessionId) -> CoreResult<Option<String>> {
        Ok(None)
    }
    async fn write_core_sha(&self, _session: &SessionId, _sha: &str) -> CoreResult<()> {
        Ok(())
    }
    async fn journal(&self, session: &SessionId, entry: &JournalEntry) -> CoreResult<()>;
    fn session_dir(&self, session: &SessionId) -> PathBuf;
    fn transcript_path(&self, session: &SessionId) -> PathBuf;
    /// Remove everything the store keeps for the session: the context file, its state and its log.
    async fn delete(&self, session: &SessionId) -> CoreResult<()>;
}

/// One directory per session: `transcript.json`, `.state/transcript.last_good.json`, `log/journal.jsonl`.
pub struct FileContextStore {
    root: PathBuf,
}

impl FileContextStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[async_trait]
impl ContextStore for FileContextStore {
    async fn read(&self, session: &SessionId) -> CoreResult<Option<Vec<u8>>> {
        read_optional(&self.transcript_path(session)).await
    }

    async fn write(&self, session: &SessionId, raw: &[u8]) -> CoreResult<()> {
        write_atomic(&self.transcript_path(session), raw).await
    }

    async fn read_last_good(&self, session: &SessionId) -> CoreResult<Option<Vec<u8>>> {
        read_optional(&self.last_good_path(session)).await
    }

    async fn write_last_good(&self, session: &SessionId, raw: &[u8]) -> CoreResult<()> {
        write_atomic(&self.last_good_path(session), raw).await
    }

    async fn read_core_sha(&self, session: &SessionId) -> CoreResult<Option<String>> {
        Ok(read_optional(&self.core_sha_path(session))
            .await?
            .and_then(|raw| String::from_utf8(raw).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()))
    }

    async fn write_core_sha(&self, session: &SessionId, sha: &str) -> CoreResult<()> {
        write_atomic(&self.core_sha_path(session), sha.as_bytes()).await
    }

    async fn journal(&self, session: &SessionId, entry: &JournalEntry) -> CoreResult<()> {
        let path = self.session_dir(session).join("log").join("journal.jsonl");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|error| context_error(parent, error))?;
        }
        let mut line =
            serde_json::to_vec(entry).map_err(|error| CoreError::Context(error.to_string()))?;
        line.push(b'\n');
        let mut options = fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .await
            .map_err(|error| context_error(&path, error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file
                .set_permissions(std::fs::Permissions::from_mode(0o600))
                .await;
        }
        file.write_all(&line)
            .await
            .map_err(|error| context_error(&path, error))
    }

    fn session_dir(&self, session: &SessionId) -> PathBuf {
        self.root.join(session.to_string())
    }

    fn transcript_path(&self, session: &SessionId) -> PathBuf {
        self.session_dir(session).join("transcript.json")
    }

    async fn delete(&self, session: &SessionId) -> CoreResult<()> {
        let dir = self.session_dir(session);
        match fs::remove_dir_all(&dir).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(context_error(dir, error)),
        }
    }
}

impl FileContextStore {
    fn last_good_path(&self, session: &SessionId) -> PathBuf {
        self.session_dir(session)
            .join(".state")
            .join("transcript.last_good.json")
    }

    fn core_sha_path(&self, session: &SessionId) -> PathBuf {
        self.session_dir(session)
            .join(".state")
            .join("transcript.core_sha")
    }
}

async fn read_optional(path: &Path) -> CoreResult<Option<Vec<u8>>> {
    match fs::read(path).await {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(context_error(path, error)),
    }
}

/// Write a file only its owner can read (`0600` on Unix), even when replacing an older `0644` file.
pub(crate) async fn write_private(path: &Path, raw: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let mut file = options.open(path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .await?;
    }
    file.write_all(raw).await?;
    file.flush().await
}

pub(crate) async fn write_private_atomic(path: &Path, raw: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::other(format!("{} has no parent directory", path.display()))
    })?;
    fs::create_dir_all(parent).await?;
    let temp = parent.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    if let Err(error) = write_private(&temp, raw).await {
        let _ = fs::remove_file(&temp).await;
        return Err(error);
    }
    if let Err(error) = rename_replace_retry(&temp, path).await {
        let _ = fs::remove_file(&temp).await;
        return Err(error);
    }
    Ok(())
}

async fn rename_replace_retry(temp: &Path, dest: &Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        fs::rename(temp, dest).await
    }
    #[cfg(windows)]
    {
        let started = std::time::Instant::now();
        let mut delay_ms = 25u64;
        loop {
            match fs::rename(temp, dest).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let retryable = matches!(error.raw_os_error(), Some(5 | 32 | 33 | 183));
                    if !retryable || started.elapsed() >= std::time::Duration::from_secs(2) {
                        return Err(error);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    delay_ms = (delay_ms + 25).min(250);
                }
            }
        }
    }
}

async fn write_atomic(path: &Path, raw: &[u8]) -> CoreResult<()> {
    write_private_atomic(path, raw)
        .await
        .map_err(|error| context_error(path, error))
}

fn context_error(path: impl AsRef<Path>, error: std::io::Error) -> CoreError {
    CoreError::Context(format!("{}: {error}", path.as_ref().display()))
}

/// Keep a context file that could not be parsed under the session's `log/broken/`, so nothing is lost
/// when the next save replaces it. Returns where it was kept, if it could be.
async fn keep_broken(
    store: &Arc<dyn ContextStore>,
    session: &SessionId,
    raw: &[u8],
) -> Option<PathBuf> {
    let dir = store.session_dir(session).join("log").join("broken");
    let path = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).await.ok()?;
    write_private(&path, raw).await.ok()?;
    Some(path)
}

/// A session's context as the turn loop sees it: the items, the hash of the file they were written from,
/// and whether an external edit is waiting for the provider's acceptance.
pub struct ContextFile {
    store: Arc<dyn ContextStore>,
    session: SessionId,
    items: Vec<ContextItem>,
    saved_sha: Option<String>,
    saved_len: usize,
    edited_pending: bool,
}

impl ContextFile {
    pub async fn open(store: Arc<dyn ContextStore>, session: SessionId) -> CoreResult<Self> {
        let mut restored = None;
        let (items, saved_sha, edited_pending) = match store.read(&session).await? {
            Some(raw) => {
                let saved_sha = transcript_sha(&raw);
                match parse_transcript(&raw) {
                    Ok(items) => {
                        // A file that differs from the last accepted copy is an edit the provider has not seen.
                        let edited_pending = match store.read_last_good(&session).await? {
                            Some(good) => transcript_sha(&good) != saved_sha,
                            None => false,
                        };
                        (items, Some(saved_sha), edited_pending)
                    }
                    Err(error) => {
                        // A file that cannot be read must not end the session: the last context the
                        // provider accepted is used, the broken text is kept in the session's log,
                        // and the model is told.
                        let Some(good) = store.read_last_good(&session).await? else {
                            return Err(error);
                        };
                        let kept = keep_broken(&store, &session, &raw).await;
                        restored = Some((error.to_string(), kept));
                        (parse_transcript(&good)?, Some(saved_sha), false)
                    }
                }
            }
            None => (Vec::new(), None, false),
        };
        let saved_len = items.len();
        let mut context = Self {
            store,
            session,
            items,
            saved_sha,
            saved_len,
            edited_pending,
        };
        if let Some((error, kept)) = restored {
            context.push(ContextItem::note_named(
                "context_restored",
                format!(
                    "the context file could not be read ({error}); the last accepted context was restored{}.",
                    kept.map(|path| format!(" and the broken file was kept at {}", path.display()))
                        .unwrap_or_default()
                ),
            ));
            context
                .journal("context_restored", json!({ "error": error }))
                .await?;
        }
        Ok(context)
    }

    pub fn items(&self) -> &[ContextItem] {
        &self.items
    }

    pub fn push(&mut self, item: ContextItem) {
        self.items.push(item);
    }

    pub fn remove_at(&mut self, index: usize) -> Option<ContextItem> {
        if index < self.items.len() {
            Some(self.items.remove(index))
        } else {
            None
        }
    }

    pub fn path(&self) -> PathBuf {
        self.store.transcript_path(&self.session)
    }

    pub fn edit_pending(&self) -> bool {
        self.edited_pending
    }

    /// Write the items to the context file. `good` explicitly records `items` as provider-accepted
    /// (`last_good`); turn loop code uses `false` for intermediate states and calls `mark_accepted`
    /// when a model call has actually accepted a request.
    pub async fn save(&mut self, good: bool) -> CoreResult<()> {
        let raw = serialize_transcript(&self.items)?;
        self.store.write(&self.session, &raw).await?;
        let current = transcript_sha(&raw);
        self.store.write_core_sha(&self.session, &current).await?;
        self.saved_sha = Some(current);
        self.saved_len = self.items.len();
        if good && !self.edited_pending {
            self.store.write_last_good(&self.session, &raw).await?;
        }
        Ok(())
    }

    /// Adopt an edit of the context file. Items appended since the last write are kept after the edited
    /// ones. A file that cannot be parsed is left in place and the previous items are kept.
    pub async fn reload_if_edited(&mut self, when: &str) -> CoreResult<Option<ContextEdit>> {
        self.reload(when, None).await
    }

    pub(crate) async fn reload(
        &mut self,
        when: &str,
        tool: Option<(&ToolCall, &mut ToolResult)>,
    ) -> CoreResult<Option<ContextEdit>> {
        let Some(raw) = self.store.read(&self.session).await? else {
            return Ok(None);
        };
        let current = transcript_sha(&raw);
        let changed = self.saved_sha.as_deref() != Some(current.as_str());
        // Written through core (e.g. `Agent::write_context`) after this turn last saved: an authorized
        // edit, not an unexplained write by the running tool.
        let core_sha = self.store.read_core_sha(&self.session).await?;
        let authorized_core_write = changed && core_sha.as_deref() == Some(current.as_str());
        let mut reason = None;
        let edited = changed.then(|| parse_transcript(&raw));
        if let Some((call, result)) = tool {
            result.context_reason = None;
            let needs_reason = (changed && !authorized_core_write) || !result.insert.is_empty();
            if needs_reason {
                let Some(why) = context_reason(&call.arguments) else {
                    let message = context_file_rejected_message(&call.name);
                    *result = ToolResult::failure(message.clone());
                    if changed {
                        // Revert the context file to the exact current in-memory items (keeping the
                        // unsaved assistant tail so disk and memory never diverge), and record it as core's write.
                        let previous = serialize_transcript(&self.items)?;
                        self.store.write(&self.session, &previous).await?;
                        self.saved_sha = Some(transcript_sha(&previous));
                        self.store
                            .write_core_sha(&self.session, self.saved_sha.as_deref().unwrap())
                            .await?;
                        self.saved_len = self.items.len();
                    }
                    self.journal(
                        "context_edit_rejected",
                        json!({"when":when,"tool":call.name,"tool_executed":true,"context_file_restored":changed,"error":message}),
                    )
                    .await?;
                    return Ok(None);
                };
                if !matches!(edited, Some(Err(_))) {
                    reason = Some(why.to_owned());
                    result.context_reason.clone_from(&reason);
                } else {
                    *result = ToolResult::failure("Context change rejected: invalid transcript.");
                }
            }
        }
        let Some(edited) = edited else {
            return Ok(None);
        };
        let edited = match edited {
            Ok(items) => items,
            Err(error) => {
                self.saved_sha = Some(current);
                self.push(ContextItem::note(format!(
                    "the context file was edited but could not be loaded ({error}); the previous context is used."
                )));
                self.journal(
                    "context_edit_rejected",
                    json!({ "when": when, "error": error.to_string() }),
                )
                .await?;
                return Ok(None);
            }
        };
        let tail = self.items[self.saved_len..].to_vec();
        let edit = ContextEdit {
            reason,
            when: when.to_owned(),
            items_before: self.saved_len,
            items_after: edited.len(),
            kept_tail: tail.len(),
        };
        self.items = edited;
        self.saved_len = self.items.len();
        self.items.extend(tail);
        self.saved_sha = Some(current);
        self.edited_pending = true;
        self.journal("context_edit", json!({ "edit": edit }))
            .await?;
        Ok(Some(edit))
    }

    /// Go back to the last context the provider accepted. Returns false when there is none.
    pub async fn restore_last_good(&mut self) -> CoreResult<bool> {
        let Some(raw) = self.store.read_last_good(&self.session).await? else {
            return Ok(false);
        };
        self.items = parse_transcript(&raw)?;
        self.edited_pending = false;
        self.save(true).await?;
        Ok(true)
    }

    /// Record the exact items a model call just accepted (its request `items`) as `last_good`.
    /// Written only here in the turn loop, never from unverified tool results after a round, so
    /// `restore_last_good` truly rolls back to something the provider accepted.
    pub async fn mark_accepted(&mut self, accepted_items: &[ContextItem]) -> CoreResult<()> {
        self.edited_pending = false;
        let raw = serialize_transcript(accepted_items)?;
        self.store.write_last_good(&self.session, &raw).await?;
        Ok(())
    }

    /// Tool calls that have no result item yet.
    pub fn open_tool_calls(&self) -> Vec<ToolCall> {
        let answered = self.answered_call_ids();
        self.items
            .iter()
            .flat_map(|item| item.tool_calls.iter())
            .filter(|call| !answered.contains(&call.id))
            .cloned()
            .collect()
    }

    /// Give every tool call a result, drop results whose call is gone, and pull non-tool items that
    /// were wedged between a batch's tool results out to after the batch, so the next request is valid.
    /// Returns the number of items added and removed.
    pub fn repair_tool_pairs(&mut self, text: &str) -> (usize, usize) {
        self.group_tool_results();
        let answered = self.answered_call_ids();
        let called: Vec<String> = self
            .items
            .iter()
            .flat_map(|item| item.tool_calls.iter().map(|call| call.id.clone()))
            .collect();
        let before = self.items.len();
        self.items.retain(|item| {
            item.role != Role::Tool
                || item
                    .tool_call_id
                    .as_ref()
                    .is_some_and(|id| called.contains(id))
        });
        let removed = before - self.items.len();
        let mut added = 0;
        let mut index = 0;
        while index < self.items.len() {
            let missing: Vec<ToolCall> = self.items[index]
                .tool_calls
                .iter()
                .filter(|call| !answered.contains(&call.id))
                .cloned()
                .collect();
            let mut insert_at = index + 1;
            while self
                .items
                .get(insert_at)
                .is_some_and(|item| item.role == Role::Tool)
            {
                insert_at += 1;
            }
            for (offset, call) in missing.iter().enumerate() {
                let result = ToolResult::failure(text.to_owned());
                self.items
                    .insert(insert_at + offset, ContextItem::tool(call, &result));
                added += 1;
            }
            index = insert_at + missing.len();
        }
        (added, removed)
    }

    pub async fn journal(&self, kind: &str, data: Value) -> CoreResult<()> {
        self.store
            .journal(&self.session, &JournalEntry::new(kind, data))
            .await
    }

    /// Keep each assistant's `role=tool` results in one contiguous run immediately after its
    /// `tool_calls`: providers reject a context where an image, note or other user/system item sits
    /// between two results of the same batch. Non-tool items keep their relative order after the run.
    fn group_tool_results(&mut self) {
        let items = std::mem::take(&mut self.items);
        let mut out = Vec::with_capacity(items.len());
        let mut iter = items.into_iter().peekable();
        while let Some(item) = iter.next() {
            let has_calls = !item.tool_calls.is_empty();
            out.push(item);
            if !has_calls {
                continue;
            }
            let mut segment = Vec::new();
            while let Some(peek) = iter.peek() {
                if peek.role == Role::Assistant && !peek.tool_calls.is_empty() {
                    break;
                }
                segment.push(iter.next().unwrap());
            }
            let mut tail = Vec::new();
            if let Some(last_tool) = segment.iter().rposition(|entry| entry.role == Role::Tool) {
                tail = segment.split_off(last_tool + 1);
                let mut tools = Vec::new();
                let mut non_tools = Vec::new();
                for entry in segment {
                    if entry.role == Role::Tool {
                        tools.push(entry);
                    } else {
                        non_tools.push(entry);
                    }
                }
                out.extend(tools);
                out.extend(non_tools);
            } else {
                out.extend(segment);
            }
            out.extend(tail);
        }
        self.items = out;
    }

    fn answered_call_ids(&self) -> Vec<String> {
        self.items
            .iter()
            .filter_map(|item| item.tool_call_id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "read".into(),
            arguments: json!({}),
        }
    }

    async fn open(dir: &Path) -> ContextFile {
        let store: Arc<dyn ContextStore> = Arc::new(FileContextStore::new(dir));
        ContextFile::open(store, SessionId::new()).await.unwrap()
    }

    #[test]
    fn reads_wrapped_and_bare_transcripts_and_keeps_unknown_fields() {
        let wrapped = br#"{"items":[{"role":"user","content":"hi","custom":7}]}"#;
        let bare = br#"[{"role":"user","content":"hi"}]"#;
        assert_eq!(parse_transcript(wrapped).unwrap()[0].content, "hi");
        assert_eq!(
            parse_transcript(wrapped).unwrap()[0].extra["custom"],
            json!(7)
        );
        assert_eq!(parse_transcript(bare).unwrap().len(), 1);
        assert!(parse_transcript(b"{\"items\": 3}").is_err());
        assert!(parse_transcript(b"not json").is_err());
    }

    #[tokio::test]
    async fn adopts_an_external_edit_and_keeps_the_current_round_after_it() {
        let dir = tempdir().unwrap();
        let mut context = open(dir.path()).await;
        context.push(ContextItem::user("first"));
        context.push(ContextItem::user("second"));
        context.save(true).await.unwrap();
        context.push(ContextItem::assistant("this round", vec![]));

        let edited = serialize_transcript(&[ContextItem::user("first")]).unwrap();
        context
            .store
            .write(&context.session, &edited)
            .await
            .unwrap();

        let edit = context
            .reload_if_edited("before the call")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (edit.items_before, edit.items_after, edit.kept_tail),
            (2, 1, 1)
        );
        assert_eq!(context.items()[0].content, "first");
        assert_eq!(context.items()[1].content, "this round");
        assert!(context.edit_pending());
        assert!(context.reload_if_edited("again").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_broken_edit_keeps_the_previous_context_and_says_so() {
        let dir = tempdir().unwrap();
        let mut context = open(dir.path()).await;
        context.push(ContextItem::user("keep me"));
        context.save(true).await.unwrap();
        context
            .store
            .write(&context.session, b"{ broken")
            .await
            .unwrap();

        assert!(
            context
                .reload_if_edited("before the call")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(context.items()[0].content, "keep me");
        assert!(context.items()[1].is_note());
        assert!(!context.edit_pending());
    }

    #[tokio::test]
    async fn restores_the_last_accepted_context() {
        let dir = tempdir().unwrap();
        let mut context = open(dir.path()).await;
        context.push(ContextItem::user("accepted"));
        context.save(true).await.unwrap();
        let edited = serialize_transcript(&[ContextItem::user("rejected")]).unwrap();
        context
            .store
            .write(&context.session, &edited)
            .await
            .unwrap();
        context
            .reload_if_edited("before the call")
            .await
            .unwrap()
            .unwrap();

        assert!(context.restore_last_good().await.unwrap());
        assert_eq!(context.items().len(), 1);
        assert_eq!(context.items()[0].content, "accepted");
        assert!(!context.edit_pending());
    }

    #[test]
    fn repairs_calls_without_results_and_results_without_calls() {
        let mut context = ContextFile {
            store: Arc::new(FileContextStore::new("unused")),
            session: SessionId::new(),
            items: vec![
                ContextItem::assistant("calling", vec![call("a"), call("b")]),
                ContextItem::tool(&call("a"), &ToolResult::success("done")),
                ContextItem::tool(&call("gone"), &ToolResult::success("orphan")),
            ],
            saved_sha: None,
            saved_len: 0,
            edited_pending: false,
        };
        assert_eq!(context.open_tool_calls().len(), 1);
        let (added, removed) = context.repair_tool_pairs("interrupted");
        assert_eq!((added, removed), (1, 1));
        assert!(context.open_tool_calls().is_empty());
        assert_eq!(context.items()[2].tool_call_id.as_deref(), Some("b"));
        assert!(context.items()[2].is_error);
    }

    #[test]
    fn repair_tool_pairs_pulls_items_wedged_between_tool_results_after_the_batch() {
        let wedged = ContextItem::message(Role::User, "image from read #1");
        let note = ContextItem::note("inserted mid-batch");
        let trailing = ContextItem::user("next user message");
        let mut context = ContextFile {
            store: Arc::new(FileContextStore::new("unused")),
            session: SessionId::new(),
            items: vec![
                ContextItem::assistant("calling", vec![call("a"), call("b")]),
                ContextItem::tool(&call("a"), &ToolResult::success("done a")),
                wedged.clone(),
                note.clone(),
                ContextItem::tool(&call("b"), &ToolResult::success("done b")),
                trailing.clone(),
            ],
            saved_sha: None,
            saved_len: 0,
            edited_pending: false,
        };
        assert_eq!(context.repair_tool_pairs("interrupted"), (0, 0));
        assert_eq!(
            context.items(),
            &[
                ContextItem::assistant("calling", vec![call("a"), call("b")]),
                ContextItem::tool(&call("a"), &ToolResult::success("done a")),
                ContextItem::tool(&call("b"), &ToolResult::success("done b")),
                wedged,
                note,
                trailing,
            ]
        );

        // A missing result is filled into the contiguous tool run, before displaced insertions.
        let wedged = ContextItem::message(Role::User, "inserted after result a");
        context.items = vec![
            ContextItem::assistant("calling", vec![call("a"), call("b")]),
            ContextItem::tool(&call("a"), &ToolResult::success("done a")),
            wedged.clone(),
        ];
        assert_eq!(context.repair_tool_pairs("interrupted"), (1, 0));
        assert_eq!(context.items()[1].tool_call_id.as_deref(), Some("a"));
        assert_eq!(context.items()[2].tool_call_id.as_deref(), Some("b"));
        assert_eq!(context.items()[3], wedged);
    }

    #[tokio::test]
    async fn concurrent_atomic_writes_and_reads_leave_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("nori-atomic-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).await.unwrap();
        let target = dir.join("transcript.json");
        write_private_atomic(&target, b"initial").await.unwrap();

        let mut handles = Vec::new();
        for _ in 0..4 {
            let target = target.clone();
            handles.push(tokio::spawn(async move {
                for _ in 0..400 {
                    let raw = fs::read(&target).await.unwrap();
                    assert!(!raw.is_empty());
                    tokio::task::yield_now().await;
                }
            }));
        }
        for writer in 0..4 {
            let target = target.clone();
            handles.push(tokio::spawn(async move {
                for round in 0..200 {
                    let payload = format!("writer-{writer}-round-{round}-{}", "x".repeat(round % 64));
                    write_private_atomic(&target, payload.as_bytes()).await.unwrap();
                }
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }

        let mut entries = fs::read_dir(&dir).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            assert!(
                !(name.starts_with('.') && name.ends_with(".tmp")),
                "leftover temp file: {name}"
            );
        }
        assert!(fs::metadata(&target).await.unwrap().is_file());
        fs::remove_dir_all(&dir).await.unwrap();
    }
}
