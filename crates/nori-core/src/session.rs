//! Session metadata. The conversation itself is not here: it is the context file (see `context.rs`).

use std::{
    path::{Path, PathBuf},
    str::FromStr,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::fs;
use uuid::Uuid;

use crate::{CoreError, CoreResult};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(Uuid);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for SessionId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<crate::ModelSelection>,
    /// Directory the session's tools run in.
    pub workspace: PathBuf,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub created_at_ms: u128,
    pub updated_at_ms: u128,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageSender {
    #[default]
    User,
    Manager,
}

impl Session {
    pub fn new(title: impl Into<String>, workspace: impl Into<PathBuf>) -> Self {
        let now = now_ms();
        Self {
            id: SessionId::new(),
            title: title.into(),
            summary: String::new(),
            profile: None,
            model_override: None,
            workspace: workspace.into(),
            status: SessionStatus::Idle,
            last_error: None,
            created_at_ms: now,
            updated_at_ms: now,
        }
    }

    pub(crate) fn touch(&mut self) {
        self.updated_at_ms = now_ms();
    }
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn load(&self, id: &SessionId) -> CoreResult<Option<Session>>;
    async fn save(&self, session: &Session) -> CoreResult<()>;
    /// Sessions, newest first.
    async fn list(&self) -> CoreResult<Vec<Session>>;
    /// Remove the session's metadata. Returns whether there was any.
    async fn delete(&self, id: &SessionId) -> CoreResult<bool>;
}

/// One directory per session, holding `meta.json` next to the context files.
pub struct JsonSessionStore {
    root: PathBuf,
}

impl JsonSessionStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn session_dir(&self, id: &SessionId) -> PathBuf {
        self.root.join(id.to_string())
    }

    fn meta_path(&self, id: &SessionId) -> PathBuf {
        self.session_dir(id).join("meta.json")
    }
}

#[async_trait]
impl SessionStore for JsonSessionStore {
    async fn load(&self, id: &SessionId) -> CoreResult<Option<Session>> {
        let path = self.meta_path(id);
        let data = match fs::read(&path).await {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage_error(path, error)),
        };
        let session = serde_json::from_slice(&data)
            .map_err(|error| CoreError::Storage(format!("{}: {error}", path.display())))?;
        Ok(Some(session))
    }

    async fn save(&self, session: &Session) -> CoreResult<()> {
        let path = self.meta_path(&session.id);
        let dir = self.session_dir(&session.id);
        fs::create_dir_all(&dir)
            .await
            .map_err(|error| storage_error(&dir, error))?;
        let temp = dir.join(format!(".meta.{}.tmp", Uuid::new_v4()));
        let data = serde_json::to_vec_pretty(session)
            .map_err(|error| CoreError::Storage(error.to_string()))?;
        if let Err(error) = fs::write(&temp, data).await {
            return Err(storage_error(temp, error));
        }
        if let Err(error) = fs::rename(&temp, &path).await {
            let _ = fs::remove_file(&temp).await;
            return Err(storage_error(path, error));
        }
        Ok(())
    }

    async fn list(&self) -> CoreResult<Vec<Session>> {
        let mut entries = match fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(storage_error(&self.root, error)),
        };
        let mut sessions = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| storage_error(&self.root, error))?
        {
            let Ok(id) = SessionId::from_str(&entry.file_name().to_string_lossy()) else {
                continue;
            };
            if let Some(session) = self.load(&id).await? {
                sessions.push(session);
            }
        }
        sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at_ms));
        Ok(sessions)
    }

    async fn delete(&self, id: &SessionId) -> CoreResult<bool> {
        let path = self.meta_path(id);
        let removed = match fs::remove_file(&path).await {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(storage_error(path, error)),
        };
        // The context store owns what else is in the directory; an empty one is removed here.
        let _ = fs::remove_dir(self.session_dir(id)).await;
        Ok(removed)
    }
}

fn storage_error(path: impl AsRef<Path>, error: std::io::Error) -> CoreError {
    CoreError::Storage(format!("{}: {error}", path.as_ref().display()))
}

pub(crate) fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
