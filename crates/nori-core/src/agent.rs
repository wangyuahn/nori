//! The turn loop. Each round: adopt edits of the context file, call the model, run the tools it asked
//! for, append everything to the context and write it back. Everything that happens is an [`Event`]
//! that plugins handle; what they insert goes through the same path as the `context_insert` tool.

use std::{
    collections::{BTreeSet, HashMap},
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Instant,
};

use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, mpsc};
use tokio_util::sync::CancellationToken;

use crate::{
    ContextBreakdown, ContextEdit, ContextFile, ContextItem, ContextStore, CoreError, CoreResult,
    Event, EventContext, Hook, MessageSender, Model, ModelEvent, ModelRequest, Plugin,
    PluginRegistry, PromptBuilder, PromptContext, PromptSection, Role, Session, SessionId,
    SessionMetaPatch, SessionStatus, SessionStore, SkillInfo, Tool, ToolCall, ToolContext, ToolResult,
    tools::builtin_tools,
};
use crate::skill::{
    load_local_skills, merge_skill_table, mounted_skills, skill_tool_allowed,
};

/// A profile plugin being hot-reloaded briefly unregisters before its replacement process registers.
/// In-flight turns wait out that gap instead of failing on their next model round.
const PROFILE_RELOAD_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Clone, Debug)]
pub struct AgentConfig {
    /// Rounds (one model call and its tool calls) per turn before the turn is stopped.
    pub max_tool_rounds: usize,
    /// Append a line with the round number and context size after each round.
    pub status_line: bool,
    /// Longest tool result, in bytes, that enters the context. A longer result is cut in the middle
    /// and its full text is kept in the session's `log/outputs/`. 0 turns the limit off.
    pub max_tool_result_bytes: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_tool_rounds: 256,
            status_line: true,
            max_tool_result_bytes: 120_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStarted {
        session_id: SessionId,
    },
    TextDelta {
        session_id: SessionId,
        text: String,
    },
    ReasoningDelta {
        session_id: SessionId,
        text: String,
    },
    ToolStarted {
        session_id: SessionId,
        call: ToolCall,
    },
    ToolOutput {
        session_id: SessionId,
        call_id: String,
        chunk: String,
    },
    ToolFinished {
        session_id: SessionId,
        call: ToolCall,
        result: ToolResult,
    },
    /// Items entered the context through the internal insert path: the `context_insert` tool, a
    /// tool that returned items, or a plugin's event handler.
    ContextInserted {
        session_id: SessionId,
        source: String,
        items: Vec<ContextItem>,
    },
    ContextEdited {
        session_id: SessionId,
        edit: ContextEdit,
    },
    /// How much of the model's context window the session's next call would use. `estimated` says
    /// the provider reported no usage and the figure is a count of the text.
    ContextUsage {
        session_id: SessionId,
        used: u64,
        output: u64,
        window: Option<u64>,
        ratio: Option<f64>,
        estimated: bool,
        breakdown: ContextBreakdown,
    },
    TurnFinished {
        session_id: SessionId,
        outcome: TurnOutcome,
    },
    TurnFailed {
        session_id: SessionId,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Cancelled,
}

#[derive(Default)]
struct SteerState {
    /// Sessions with an active `run_turn` loop right now.
    active: std::collections::HashSet<SessionId>,
    inbox: HashMap<SessionId, Vec<ContextItem>>,
}

pub struct Agent {
    pub settings: RwLock<crate::RuntimeSettings>,
    model: Arc<dyn Model>,
    contexts: Arc<dyn ContextStore>,
    sessions: Arc<dyn SessionStore>,
    prompt: Arc<dyn PromptBuilder>,
    config: AgentConfig,
    plugins: Arc<RwLock<PluginRegistry>>,
    hooks: Arc<RwLock<Vec<Arc<dyn Hook>>>>,
    prompt_sections: Arc<RwLock<Vec<PromptSection>>>,
    locks: Mutex<HashMap<SessionId, Weak<Mutex<()>>>>,
    steer: Arc<std::sync::Mutex<SteerState>>,
    local_skills_dir: Option<PathBuf>,
    meta_lock: Mutex<()>,
}

impl Agent {
    /// An agent with the built-in tools, the default prompt and no plugins.
    pub fn new(
        model: Arc<dyn Model>,
        contexts: Arc<dyn ContextStore>,
        sessions: Arc<dyn SessionStore>,
    ) -> Self {
        AgentBuilder::new(model, contexts, sessions).build()
    }

    pub fn builder(
        model: Arc<dyn Model>,
        contexts: Arc<dyn ContextStore>,
        sessions: Arc<dyn SessionStore>,
    ) -> AgentBuilder {
        AgentBuilder::new(model, contexts, sessions)
    }

    pub fn plugins(&self) -> Arc<RwLock<PluginRegistry>> {
        self.plugins.clone()
    }

    /// Hooks registered directly on the agent; plugin hooks live in the plugin registry.
    pub fn hooks(&self) -> Arc<RwLock<Vec<Arc<dyn Hook>>>> {
        self.hooks.clone()
    }

    /// The prompt sections in effect: the agent's own and those of every enabled plugin, lowest
    /// priority first.
    pub async fn prompt_sections(&self) -> Vec<PromptSection> {
        let mut sections = self.prompt_sections.read().await.clone();
        sections.extend(
            self.plugins
                .read()
                .await
                .prompt_sections()
                .into_iter()
                .map(|(_, section)| section),
        );
        sections.sort_by_key(|section| section.priority);
        sections
    }

    pub async fn create_session(
        &self,
        title: impl Into<String>,
        workspace: impl Into<PathBuf>,
    ) -> CoreResult<Session> {
        self.create_profile_session(title, workspace, None).await
    }

    pub async fn create_profile_session(
        &self,
        title: impl Into<String>,
        workspace: impl Into<PathBuf>,
        profile: Option<String>,
    ) -> CoreResult<Session> {
        self.create_configured_session(title, workspace, profile, None)
            .await
    }

    pub async fn create_configured_session(
        &self,
        title: impl Into<String>,
        workspace: impl Into<PathBuf>,
        profile: Option<String>,
        selection: Option<crate::ModelSelection>,
    ) -> CoreResult<Session> {
        self.create_session_with_meta(title, workspace, profile, selection, None, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_session_with_meta(
        &self,
        title: impl Into<String>,
        workspace: impl Into<PathBuf>,
        profile: Option<String>,
        selection: Option<crate::ModelSelection>,
        group: Option<String>,
        skills: Option<Vec<String>>,
    ) -> CoreResult<Session> {
        if selection
            .as_ref()
            .is_some_and(|s| profile.is_some() || !s.valid())
        {
            return Err(CoreError::Invalid("invalid activity model".into()));
        }
        let group = group
            .as_deref()
            .map(crate::session::normalize_group)
            .transpose()?
            .flatten();
        let skills = match skills {
            Some(ids) => {
                let all = self.available_skills().await;
                Self::validate_skill_ids(&all, &ids)?
            }
            None => Vec::new(),
        };
        let mut session = Session::new(title, workspace);
        session.profile = profile;
        session.model_override = selection;
        session.group = group;
        session.skills = skills;
        self.sessions.save(&session).await?;
        let hooks = self.all_hooks(&session).await;
        let mut ctx = self.event_context(
            &session,
            &CancellationToken::new(),
            &mpsc::unbounded_channel().0,
        );
        let mut event = Event::SessionCreated {
            session_id: session.id.clone(),
            title: session.title.clone(),
            workspace: session.workspace.clone(),
        };
        self.emit(&mut event, &mut ctx, &hooks, None).await?;
        // What a handler put into the new session's context is its first content.
        if ctx.has_insertions() {
            let mut context = ContextFile::open(self.contexts.clone(), session.id.clone()).await?;
            self.flush(&mut ctx, &mut context, None).await?;
            context.save(false).await?;
        }
        Ok(session)
    }

    pub async fn set_session_model(
        &self,
        id: &SessionId,
        selection: Option<crate::ModelSelection>,
    ) -> CoreResult<Session> {
        if self.turn_active(id).await {
            return Err(CoreError::Busy("activity is running".into()));
        }
        let mut session = self.session(id).await?;
        if session.profile.is_some() || selection.as_ref().is_some_and(|s| !s.valid()) {
            return Err(CoreError::Invalid("invalid activity model".into()));
        }
        session.model_override = selection;
        self.sessions.save(&session).await?;
        Ok(session)
    }

    pub async fn get_session(&self, id: &SessionId) -> CoreResult<Option<Session>> {
        let mut session = self.sessions.load(id).await?;
        let active = self.turn_active(id).await;
        if let Some(session) = session.as_mut()
            && session.status == SessionStatus::Running
            && !active
            && let Ok(Some(_turn_lock)) =
                TurnFileLock::acquire(&self.contexts.session_dir(id)).await
        {
            session.status = SessionStatus::Failed;
            session.last_error = Some("The application stopped before this turn completed.".into());
            session.touch();
            self.sessions.save(session).await?;
        }
        Ok(session)
    }

    pub async fn list_sessions(&self) -> CoreResult<Vec<Session>> {
        self.sessions.list().await
    }

    pub async fn list_skills(&self) -> Vec<SkillInfo> {
        self.available_skills().await
    }

    pub async fn get_skill(&self, id: &str) -> Option<SkillInfo> {
        self.available_skills()
            .await
            .into_iter()
            .find(|skill| skill.id == id)
    }

    /// Validate a meta patch without writing anything.
    pub async fn validate_session_meta(&self, patch: &SessionMetaPatch) -> CoreResult<()> {
        if let Some(group) = &patch.group {
            crate::session::normalize_group(group)?;
        }
        if let Some(ids) = &patch.skills {
            let all = self.available_skills().await;
            Self::validate_skill_ids(&all, ids)?;
        }
        Ok(())
    }

    /// Atomically apply group/archived/skills to session metadata without touching `updated_at_ms`.
    pub async fn update_session_meta(
        &self,
        id: &SessionId,
        patch: SessionMetaPatch,
    ) -> CoreResult<Session> {
        let _guard = self.meta_lock.lock().await;
        let mut session = self
            .sessions
            .load(id)
            .await?
            .ok_or(CoreError::InvalidSessionId)?;
        self.validate_session_meta(&patch).await?;
        if let Some(group) = &patch.group {
            session.group = crate::session::normalize_group(group)?;
        }
        if let Some(archived) = patch.archived {
            session.archived = archived;
        }
        if let Some(ids) = &patch.skills {
            let all = self.available_skills().await;
            session.skills = Self::validate_skill_ids(&all, ids)?;
        }
        self.sessions.save(&session).await?;
        Ok(session)
    }

    fn validate_skill_ids(all: &[SkillInfo], ids: &[String]) -> CoreResult<Vec<String>> {
        let known: BTreeSet<&str> = all.iter().map(|skill| skill.id.as_str()).collect();
        let mut unique = BTreeSet::new();
        for id in ids {
            if !known.contains(id.as_str()) {
                return Err(CoreError::Invalid(format!("unknown skill `{id}`")));
            }
            unique.insert(id.clone());
        }
        Ok(unique.into_iter().collect())
    }

    fn skill_table(&self, registry: &PluginRegistry) -> Vec<SkillInfo> {
        merge_skill_table(
            registry.skills(),
            load_local_skills(self.local_skills_dir.as_deref()),
        )
    }

    async fn available_skills(&self) -> Vec<SkillInfo> {
        let registry = self.plugins.read().await;
        self.skill_table(&registry)
    }

    pub async fn summarize_session(&self, id: &SessionId, summary: String) -> CoreResult<Session> {
        if self.turn_active(id).await {
            return Err(CoreError::Busy("activity is running".into()));
        }
        if summary.chars().count() > 2000 {
            return Err(CoreError::Invalid("summary exceeds 2000 characters".into()));
        }
        let mut session = self.session(id).await?;
        session.summary = summary;
        self.sessions.save(&session).await?;
        Ok(session)
    }

    /// Give a session a new title. The title must not be empty.
    pub async fn rename_session(
        &self,
        id: &SessionId,
        title: impl Into<String>,
    ) -> CoreResult<Session> {
        let title = title.into();
        let title = title.trim();
        if title.is_empty() {
            return Err(CoreError::Invalid("the title is empty".into()));
        }
        let mut session = self.session(id).await?;
        session.title = title.to_owned();
        session.touch();
        self.sessions.save(&session).await?;
        Ok(session)
    }

    /// Change the directory a session's tools run in. Applies from the next model round on, even
    /// when the session's turn is running.
    pub async fn set_session_workspace(
        &self,
        id: &SessionId,
        workspace: impl Into<PathBuf>,
    ) -> CoreResult<Session> {
        let workspace = workspace.into();
        if !tokio::fs::metadata(&workspace)
            .await
            .map(|meta| meta.is_dir())
            .unwrap_or(false)
        {
            return Err(CoreError::Invalid(format!(
                "{} is not a directory",
                workspace.display()
            )));
        }
        let mut session = self.session(id).await?;
        session.workspace = workspace;
        session.touch();
        self.sessions.save(&session).await?;
        Ok(session)
    }

    /// Remove a session and everything it holds. A session with a turn in it is left alone.
    pub async fn delete_session(&self, id: &SessionId) -> CoreResult<()> {
        if self.turn_active(id).await {
            return Err(CoreError::Busy("the session is being deleted".into()));
        }
        let session = self.session(id).await?;
        crate::background::kill_session_background(id).await;
        self.contexts.delete(id).await?;
        self.sessions.delete(id).await?;
        self.locks.lock().await.remove(id);
        let hooks = self.all_hooks(&session).await;
        let mut ctx = self.event_context(
            &session,
            &CancellationToken::new(),
            &mpsc::unbounded_channel().0,
        );
        let mut event = Event::SessionDeleted {
            session_id: id.clone(),
        };
        self.emit(&mut event, &mut ctx, &hooks, None).await
    }

    /// Record that a session's turn failed outside the turn itself, so it is not left "running".
    pub async fn fail_session(&self, id: &SessionId, error: &str) -> CoreResult<()> {
        let Some(mut session) = self.sessions.load(id).await? else {
            return Ok(());
        };
        session.status = SessionStatus::Failed;
        session.last_error = Some(error.to_owned());
        session.touch();
        self.sessions.save(&session).await
    }

    async fn session(&self, id: &SessionId) -> CoreResult<Session> {
        self.sessions
            .load(id)
            .await?
            .ok_or(CoreError::InvalidSessionId)
    }

    /// Whether a turn holds the session right now.
    async fn turn_active(&self, id: &SessionId) -> bool {
        self.locks
            .lock()
            .await
            .get(id)
            .is_some_and(|lock| lock.strong_count() > 0)
    }

    pub fn context_path(&self, id: &SessionId) -> PathBuf {
        self.contexts.transcript_path(id)
    }

    /// The context file as stored, or `None` when the session has none yet.
    pub async fn read_context(&self, id: &SessionId) -> CoreResult<Option<Vec<u8>>> {
        self.contexts.read(id).await
    }

    /// Estimated tokens of each request part for a session right now, and the model's context window.
    /// Uses the same system prompt, tool filter and context items the next model call would send, so
    /// it works before the first model call and after context edits or compaction.
    pub async fn context_usage_snapshot(
        &self,
        id: &SessionId,
    ) -> CoreResult<(ContextBreakdown, Option<u64>)> {
        let session = self
            .sessions
            .load(id)
            .await?
            .ok_or(CoreError::InvalidSessionId)?;
        let context = ContextFile::open(self.contexts.clone(), id.clone()).await?;
        let settings = self.settings.read().await.clone();
        let selection = settings.selection(&session);
        let (tools, profile) = self.session_tools(&session, &settings).await?;
        let context_path = context.path();
        let system = self
            .session_system_prompt(&session, profile.as_ref(), &tools, &context_path, &settings)
            .await;
        let window = self.context_window(selection.model.as_deref()).await;
        let mut breakdown = breakdown_items_tokens(context.items());
        breakdown.system = estimate_tokens(&system);
        breakdown.tools = estimate_tools_tokens(&tools);
        Ok((breakdown, window))
    }

    async fn session_tools(
        &self,
        session: &Session,
        settings: &crate::RuntimeSettings,
    ) -> CoreResult<(Vec<crate::ModelTool>, Option<crate::ChatProfile>)> {
        let registry = self.plugins.read().await;
        let profiles = registry.profiles();
        let profile = match &session.profile {
            Some(id) => profiles.get(id).cloned(),
            None => None,
        };
        let all_skills = self.skill_table(&registry);
        let mut tools = registry.model_tools();
        tools.retain(|tool| {
            registry.allowed(&tool.name, session.profile.as_deref())
                && !settings.disabled_tools.contains(&tool.name)
                && skill_tool_allowed(&all_skills, &tool.name, &session.skills)
        });
        Ok((tools, profile))
    }

    async fn session_system_prompt(
        &self,
        session: &Session,
        profile: Option<&crate::ChatProfile>,
        tools: &[crate::ModelTool],
        context_path: &std::path::Path,
        settings: &crate::RuntimeSettings,
    ) -> String {
        let sections = self.prompt_sections().await;
        let input_modalities = self
            .input_modalities(settings.selection(session).model.as_deref())
            .await;
        // Only the persona header differs between plain and profile sessions; tools, prompt
        // sections and trailing context rules are appended once on the shared tail below so
        // profile sessions (e.g. Manager) never drift from the actual tools sent to the model.
        let mut system = if let Some(profile) = profile {
            let choice = session
                .profile
                .as_ref()
                .and_then(|id| settings.profile_choices.get(id))
                .or(profile.choices.first());
            format!(
                "{}\nWorkspace: {}\nContext file: {}\nGlobal choice: {}",
                profile.system,
                session.workspace.display(),
                context_path.display(),
                choice.map(String::as_str).unwrap_or_default()
            )
        } else {
            self.prompt.build(&PromptContext {
                session_id: &session.id,
                workspace: &session.workspace,
                transcript_path: context_path,
                tools,
                sections: &[],
                input_modalities: input_modalities.as_deref(),
            })
        };
        let tool_names = tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        system.push_str(&format!("\nTools: {tool_names}"));
        for section in &sections {
            system.push_str(&format!(
                "\n\n## {}\n\n{}",
                section.name,
                section.text.trim_end()
            ));
        }
        if session.profile.is_none() {
            system.push_str("\nMessage sources in this activity: in transcript.json, direct user items omit sender (sender defaults to user); items with sender=manager are task assignments or feedback from the Manager administrator (shown to you as user messages named manager). Treat manager assignments as delegated requirements, distinguish them from direct user instructions, report conflicts or missing authority instead of silently overriding the user, and keep the sender field of existing items when editing or consolidating transcript.json.");
        }
        if session.profile.is_some() {
            let summary = match input_modalities.as_deref() {
                Some(list) if !list.is_empty() => format!("Model input modalities: {} (confirmed). You can view local images yourself with read(path, context_reason) or attach them via context_insert item paths.", list.join(", ")),
                Some(_) => "Model input modalities: none confirmed in catalog (image input unconfirmed; enable in provider settings).".to_owned(),
                None => "Model input modalities: not reported by provider (read on an image attaches it optimistically; API may reject).".to_owned(),
            };
            system.push_str(&format!("\n{summary}"));
        }
        system.push_str("\nContext items (both user uploads and images you attach yourself via read or context_insert) carry local attachment path, mime_type and modality on role=user items, resolved to image data on the wire before sending. Inspect attached images that are present in your request; only claim to have viewed an image when image is among your input modalities and the attachment item is in your context.");
        system.push_str("\nWhen a tool changes your own context (including insertion, file edits and consolidation), supply context_reason: one short sentence in the user's language explaining the purpose, at most 120 characters. It is shown to the user after the change. Omit it for unrelated work.");
        let mounted = {
            let registry = self.plugins.read().await;
            mounted_skills(&self.skill_table(&registry), &session.skills)
                .into_iter()
                .map(|skill| (skill.name.clone(), skill.prompt.clone()))
                .collect::<Vec<_>>()
        };
        for (name, prompt) in mounted {
            let prompt = prompt.trim_end();
            if !prompt.is_empty() {
                system.push_str(&format!("\n\n## Skill: {name}\n\n{prompt}"));
            }
        }
        system
    }

    /// Replace the context file. The next turn adopts it like any other edit.
    /// Queue an item into an already-running turn's context (force-insert / steer). Returns false
    /// atomically when no turn loop is active anymore, so the caller can start a normal turn instead.
    pub fn steer_session(&self, session_id: &SessionId, item: ContextItem) -> bool {
        let mut steer = self.steer.lock().unwrap_or_else(|e| e.into_inner());
        if !steer.active.contains(session_id) {
            return false;
        }
        steer.inbox.entry(session_id.clone()).or_default().push(item);
        true
    }

    /// Drain queued steer items into the context after all tool results of the previous batch are
    /// already in place (tool pairing stays intact). Returns true when items were added.
    async fn absorb_steer(
        &self,
        session_id: &SessionId,
        context: &mut ContextFile,
        events: Option<&mpsc::UnboundedSender<AgentEvent>>,
    ) -> CoreResult<bool> {
        let items = self
            .steer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .inbox
            .remove(session_id)
            .unwrap_or_default();
        if items.is_empty() {
            return Ok(false);
        }
        context
            .journal("steer", json!({ "count": items.len() }))
            .await?;
        if let Some(events) = events {
            let _ = events.send(AgentEvent::ContextInserted {
                session_id: session_id.clone(),
                source: "steer".into(),
                items: items.clone(),
            });
        }
        for item in items {
            context.push(item);
        }
        context.save(false).await?;
        Ok(true)
    }

    pub async fn write_context(&self, id: &SessionId, items: &[ContextItem]) -> CoreResult<()> {
        let raw = crate::context::serialize_transcript(items)?;
        self.contexts.write(id, &raw).await?;
        self.contexts
            .write_core_sha(id, &crate::context::transcript_sha(&raw))
            .await?;
        self.contexts
            .journal(
                id,
                &crate::JournalEntry::new("context_write", json!({ "items": items.len() })),
            )
            .await
    }

    /// Insert items into a session's context the way the internal `context_insert` tool and the
    /// event handlers do: named by `source`, journaled, and appended to the file. A session with a
    /// turn in it is left alone; inside a turn, handlers use `EventContext::insert_context`.
    pub async fn insert_context(
        &self,
        id: &SessionId,
        source: &str,
        items: Vec<ContextItem>,
    ) -> CoreResult<Vec<ContextItem>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        if self.turn_active(id).await {
            return Err(CoreError::Busy("context is being inserted".into()));
        }
        let items = mark(source, items);
        let mut context = ContextFile::open(self.contexts.clone(), id.clone()).await?;
        apply_insertions(id, &mut context, items.clone(), None).await?;
        context.save(false).await?;
        Ok(items)
    }

    pub async fn send_user_message(
        &self,
        session_id: &SessionId,
        text: impl Into<String>,
        cancellation: CancellationToken,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<TurnOutcome> {
        self.send_message(session_id, text, MessageSender::User, cancellation, events)
            .await
    }

    pub async fn send_user_content(
        &self,
        session_id: &SessionId,
        text: impl Into<String>,
        attachments: Vec<Value>,
        cancellation: CancellationToken,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<TurnOutcome> {
        self.send_content(
            session_id,
            text,
            attachments,
            MessageSender::User,
            cancellation,
            events,
        )
        .await
    }

    /// Send a message with its origin preserved in the activity context.
    pub async fn send_message(
        &self,
        session_id: &SessionId,
        text: impl Into<String>,
        sender: MessageSender,
        cancellation: CancellationToken,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<TurnOutcome> {
        self.send_content(session_id, text, Vec::new(), sender, cancellation, events)
            .await
    }

    pub async fn send_content(
        &self,
        session_id: &SessionId,
        text: impl Into<String>,
        attachments: Vec<Value>,
        sender: MessageSender,
        cancellation: CancellationToken,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<TurnOutcome> {
        let lock = {
            let mut locks = self.locks.lock().await;
            locks.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = locks.get(session_id).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(Mutex::new(()));
                locks.insert(session_id.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        let _turn_guard = lock.lock().await;
        let turn_file_lock = TurnFileLock::acquire(&self.contexts.session_dir(session_id))
            .await
            .map_err(|error| CoreError::Storage(error.to_string()))?
            .ok_or_else(|| CoreError::Busy("session is being run in another process".into()))?;
        let mut session = self
            .sessions
            .load(session_id)
            .await?
            .ok_or(CoreError::InvalidSessionId)?;
        if session.status == SessionStatus::Running {
            return Err(CoreError::Storage("session is not idle".into()));
        }
        session.status = SessionStatus::Running;
        session.last_error = None;
        session.touch();
        self.sessions.save(&session).await?;

        self.steer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .insert(session.id.clone());
        let started = Instant::now();
        let started_at_ms = crate::session::now_ms();
        // Nothing a plugin, a tool or a provider does may take the application down with it: a panic
        // becomes a failed turn like any other error.
        let result = match AssertUnwindSafe(self.run_turn(
            &session,
            text.into(),
            attachments,
            sender,
            started_at_ms,
            &cancellation,
            &events,
        ))
        .catch_unwind()
        .await
        {
            Ok(result) => result,
            Err(panic) => Err(CoreError::Plugin(format!(
                "the turn panicked: {}",
                panic_message(panic)
            ))),
        };
        // Atomically stop accepting new steer items and persist any that arrived after the loop's
        // last drain, so nothing is ever silently dropped.
        let leftover_steer = {
            let mut steer = self.steer.lock().unwrap_or_else(|e| e.into_inner());
            steer.active.remove(&session.id);
            steer.inbox.remove(&session.id).unwrap_or_default()
        };
        if !leftover_steer.is_empty()
            && let Ok(mut context) = ContextFile::open(self.contexts.clone(), session.id.clone()).await
        {
            let count = leftover_steer.len();
            let _ = context.journal("steer", json!({ "count": count })).await;
            let _ = events.send(AgentEvent::ContextInserted {
                session_id: session.id.clone(),
                source: "steer".into(),
                items: leftover_steer.clone(),
            });
            for item in leftover_steer {
                context.push(item);
            }
            let _ = context.save(false).await;
        }

        // The turn is over for the plugins too, and they may still add to its context.
        let hooks = self.all_hooks(&session).await;
        let mut ctx = self.event_context(&session, &cancellation, &events);
        let mut ended = match &result {
            Ok(outcome) => Event::TurnFinished {
                session_id: session.id.clone(),
                outcome: outcome.clone(),
            },
            Err(error) => Event::TurnFailed {
                session_id: session.id.clone(),
                error: error.to_string(),
            },
        };
        let ended_name = ended.name();
        let closing = self.emit(&mut ended, &mut ctx, &hooks, None);
        if tokio::time::timeout(std::time::Duration::from_millis(1500), closing)
            .await
            .is_err()
        {
            let _ = self
                .contexts
                .journal(
                    &session.id,
                    &crate::JournalEntry::new(
                        "hook_failed",
                        json!({
                            "hook": ended_name,
                            "error": "closing hooks timed out after 1500ms",
                        }),
                    ),
                )
                .await;
        }
        self.flush_outside_turn(&mut ctx).await;

        let summary = match &result {
            Ok(outcome) => json!({ "outcome": outcome }),
            Err(error) => json!({ "error": error.to_string() }),
        };
        let _ = self
            .contexts
            .journal(
                &session.id,
                &crate::JournalEntry::new(
                    "turn_finished",
                    json!({ "duration_ms": started.elapsed().as_millis() as u64, "started_at_ms": started_at_ms, "result": summary }),
                ),
            )
            .await;
        let _meta_guard = self.meta_lock.lock().await;
        if let Ok(Some(latest)) = self.sessions.load(&session.id).await {
            session.workspace = latest.workspace;
            session.group = latest.group;
            session.archived = latest.archived;
            session.skills = latest.skills;
        }
        match &result {
            Ok(outcome) => {
                session.status = SessionStatus::Idle;
                session.touch();
                self.sessions.save(&session).await?;
                let _ = events.send(AgentEvent::TurnFinished {
                    session_id: session.id.clone(),
                    outcome: outcome.clone(),
                });
            }
            Err(error) => {
                session.status = SessionStatus::Failed;
                session.last_error = Some(error.to_string());
                session.touch();
                let save_result = self.sessions.save(&session).await;
                let _ = events.send(AgentEvent::TurnFailed {
                    session_id: session.id.clone(),
                    error: error.to_string(),
                });
                save_result?;
            }
        }
        // Release the cross-process flock explicitly before the in-process mutex guard drops.
        drop(turn_file_lock);
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_turn(
        &self,
        session: &Session,
        text: String,
        attachments: Vec<Value>,
        sender: MessageSender,
        started_at_ms: u128,
        cancellation: &CancellationToken,
        events: &mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<TurnOutcome> {
        let mut context = ContextFile::open(self.contexts.clone(), session.id.clone()).await?;
        let mut ctx = self.event_context(session, cancellation, events);
        let mut after_tools: Vec<AfterTool> = Vec::new();
        let mut interrupted_call: Option<ToolCall> = None;
        let turn_result: CoreResult<TurnOutcome> = async {
        let hooks = self.all_hooks(session).await;
        let mut live_session = session.clone();

        let mut started = Event::TurnStarted {
            session_id: session.id.clone(),
            text: text.clone(),
        };
        self.emit(&mut started, &mut ctx, &hooks, Some(cancellation))
            .await?;
        let Event::TurnStarted { text, .. } = started else {
            return Err(CoreError::Plugin("the turn did not start".into()));
        };
        context
            .journal(
                "user",
                json!({ "text": text, "started_at_ms": started_at_ms, "sender": sender }),
            )
            .await?;

        // A previous run may have stopped between a tool call and its result.
        let (added, removed) = context.repair_tool_pairs(
            "This tool call had no result because the agent stopped before it returned. Re-run it if still needed.",
        );
        if added + removed > 0 {
            context.push(ContextItem::note_named("tool_pairs_repaired", format!(
                "{added} tool call(s) had no result and {removed} result(s) had no call; the context was repaired."
            )));
            context
                .journal(
                    "tool_pairs_repaired",
                    json!({ "added": added, "removed": removed }),
                )
                .await?;
        }

        let mut user = ContextItem::user_from(text, sender);
        if !attachments.is_empty() {
            user.extra
                .insert("attachments".into(), Value::Array(attachments));
        }
        context.push(user);
        // The file is what the model may edit from here on, so it exists before the first call. The turn
        // is announced only now: a client that reloads the context on TurnStarted always sees the new
        // turn, never the one before it.
        context.save(false).await?;
        let _ = events.send(AgentEvent::TurnStarted {
            session_id: session.id.clone(),
        });
        self.flush(&mut ctx, &mut context, None).await?;

        let started = Instant::now();
        let mut round = 0usize;
        loop {
            if cancellation.is_cancelled() {
                return finish_cancelled(&mut context, None).await;
            }
            self.absorb_steer(&session.id, &mut context, Some(events)).await?;
            if let Some(edit) = self
                .adopt_edit(
                    &mut context,
                    "before the call",
                    &hooks,
                    &mut ctx,
                    None,
                    cancellation,
                )
                .await?
            {
                context.push(context_edit_note(&edit));
            }
            if let Ok(Some(latest)) = self.sessions.load(&session.id).await {
                if latest.workspace != live_session.workspace {
                    live_session.workspace = latest.workspace;
                    ctx.workspace = live_session.workspace.clone();
                }
                live_session.group = latest.group;
                live_session.archived = latest.archived;
                live_session.skills = latest.skills;
            }
            let session = &live_session;
            let settings = self.settings.read().await.clone();
            let selection = settings.selection(session);
            let (tools, profile) = if session.profile.is_some() {
                let profile_id = session.profile.as_deref().unwrap_or_default();
                let deadline = Instant::now() + PROFILE_RELOAD_GRACE;
                loop {
                    let (next_tools, next_profile) = self.session_tools(session, &settings).await?;
                    if next_profile.is_some() {
                        break (next_tools, next_profile);
                    }
                    if Instant::now() >= deadline {
                        return Err(CoreError::Plugin(format!("profile {profile_id} is unavailable")));
                    }
                    tokio::select! {
                        _ = cancellation.cancelled() => return Err(CoreError::Cancelled),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(150)) => {}
                    }
                }
            } else {
                self.session_tools(session, &settings).await?
            };
            // Use hooks from the currently registered plugins (a reload replaces their channels).
            let hooks = self.all_hooks(session).await;
            let context_path = context.path();
            let system = self
                .session_system_prompt(session, profile.as_ref(), &tools, &context_path, &settings)
                .await;
            let mut before_model = Event::BeforeModel {
                session_id: session.id.clone(),
                round: round + 1,
                request: ModelRequest {
                    session_dir: Some(self.contexts.session_dir(&session.id)),
                    system,
                    model: selection.model.clone(),
                    reasoning_effort: selection.reasoning_effort,
                    items: context.items().to_vec(),
                    tools,
                },
            };
            self.emit(&mut before_model, &mut ctx, &hooks, Some(cancellation))
                .await?;
            let Event::BeforeModel { request, .. } = before_model else {
                return Err(CoreError::Plugin("the request was not prepared".into()));
            };
            let mut request = request;
            // What handlers inserted goes into the context and into this very request.
            self.flush(&mut ctx, &mut context, Some(&mut request.items))
                .await?;
            let estimate = estimate_request_tokens(&request);
            let mut breakdown = ContextBreakdown {
                system: estimate_tokens(&request.system),
                tools: estimate_tools_tokens(&request.tools),
                ..ContextBreakdown::default()
            };

            let sent_items = request.items.clone();
            let step = self
                .call_model(
                    &session.id,
                    &mut context,
                    request,
                    &session.workspace,
                    cancellation,
                    events,
                )
                .await;
            let ModelStep {
                text: reply,
                reasoning,
                calls,
                usage,
            } = match step {
                Ok(Some(reply)) => reply,
                Ok(None) => continue,
                Err(CoreError::Cancelled) => {
                    return finish_cancelled(&mut context, None).await;
                }
                Err(error) => {
                    if context.edit_pending() && context.restore_last_good().await? {
                        let message = error.to_string();
                        context.push(ContextItem::note_named("context_revert", format!(
                            "the provider rejected your edited context; the last accepted context was restored. Error: {error}"
                        )));
                        context
                            .journal("context_revert", json!({ "error": message }))
                            .await?;
                        continue;
                    }
                    return Err(error);
                }
            };
            context.mark_accepted(&sent_items).await?;

            context.push(assistant_item(
                reply.clone(),
                calls.clone(),
                reasoning.clone(),
            ));
            if !reply.is_empty() {
                context
                    .journal("assistant", json!({ "text": reply }))
                    .await?;
            }
            let mut responded = Event::ModelResponded {
                session_id: session.id.clone(),
                round: round + 1,
                text: reply,
                reasoning,
                calls: calls.clone(),
                usage,
            };
            self.emit(&mut responded, &mut ctx, &hooks, Some(cancellation))
                .await?;
            let items_breakdown = breakdown_items_tokens(context.items());
            breakdown.user = items_breakdown.user;
            breakdown.reminders = items_breakdown.reminders;
            breakdown.assistant = items_breakdown.assistant;
            breakdown.tool_results = items_breakdown.tool_results;
            // How full the context window is after this call, for whoever watches or reacts to it.
            let window = self.context_window(selection.model.as_deref()).await;
            let (used, output, estimated) = match usage {
                Some((input, output)) => (input, output, false),
                None => (estimate, 0, true),
            };
            let ratio = window.map(|window| used as f64 / window as f64);
            context
                .journal(
                    "usage",
                    json!({ "used": used, "output": output, "window": window, "ratio": ratio, "estimated": estimated, "breakdown": breakdown }),
                )
                .await?;
            let _ = events.send(AgentEvent::ContextUsage {
                session_id: session.id.clone(),
                used,
                output,
                window,
                ratio,
                estimated,
                breakdown,
            });
            let mut usage_event = Event::ContextUsage {
                session_id: session.id.clone(),
                round: round + 1,
                used,
                output,
                window,
                ratio,
                estimated,
                breakdown,
            };
            self.emit(&mut usage_event, &mut ctx, &hooks, Some(cancellation))
                .await?;
            if calls.is_empty() {
                self.flush(&mut ctx, &mut context, None).await?;
                if self.absorb_steer(&session.id, &mut context, Some(events)).await? {
                    continue;
                }
                // A completed final assistant reply with no open tool calls is provider-produced
                // and part of a valid complete conversation: include it in last_good.
                let final_items = context.items().to_vec();
                context.mark_accepted(&final_items).await?;
                context.save(false).await?;
                return Ok(TurnOutcome::Completed);
            }

            round += 1;
            for call in calls {
                if cancellation.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                let mut before_tool = Event::BeforeTool {
                    session_id: session.id.clone(),
                    call,
                };
                self.emit(&mut before_tool, &mut ctx, &hooks, Some(cancellation))
                    .await?;
                if cancellation.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                let Event::BeforeTool { call, .. } = before_tool else {
                    return Err(CoreError::Plugin("the tool call was not prepared".into()));
                };
                let blocked = ctx.blocked_tool();
                let _ = events.send(AgentEvent::ToolStarted {
                    session_id: session.id.clone(),
                    call: call.clone(),
                });
                context
                    .journal(
                        "tool_call",
                        json!({ "tool": call.name, "id": call.id, "arguments": call.arguments }),
                    )
                    .await?;
                // A provider that could not parse its own arguments sends them as a string.
                let malformed = match &call.arguments {
                    Value::String(raw) => Some(raw.clone()),
                    _ => None,
                };
                let result = match (blocked, malformed) {
                    (Some(reason), _) => {
                        ToolResult::failure(format!("{}: blocked: {reason}", call.name))
                    }
                    (None, Some(raw)) => ToolResult::failure(format!(
                        "{}: arguments are not valid JSON: {raw}",
                        call.name
                    )),
                    (None, None) => match self.run_tool(session, &call, cancellation, events).await
                    {
                        Ok(result) => result,
                        Err(CoreError::Cancelled) => {
                            interrupted_call = Some(call.clone());
                            return Err(CoreError::Cancelled);
                        }
                        Err(error) => ToolResult::failure(error.to_string()),
                    },
                };
                let mut after_tool = Event::AfterTool {
                    session_id: session.id.clone(),
                    call: call.clone(),
                    result,
                };
                self.emit(&mut after_tool, &mut ctx, &hooks, Some(cancellation))
                    .await?;
                let Event::AfterTool { mut result, .. } = after_tool else {
                    return Err(CoreError::Plugin("the tool result was not prepared".into()));
                };
                // Check the file before hooks or the tool result can overwrite the edit.
                let edit = self
                    .adopt_edit(
                        &mut context,
                        "mid-turn",
                        &hooks,
                        &mut ctx,
                        Some((&call, &mut result)),
                        cancellation,
                    )
                    .await?;
                self.cap_result(&session.id, &call, &mut result).await;
                context.journal(
                    "tool_result",
                    json!({ "tool": call.name, "id": call.id, "is_error": result.is_error, "chars": result.content.len(), "context_reason": result.context_reason }),
                ).await?;
                // Push the tool result right away so every role=tool item of this batch forms one
                // contiguous run after the assistant's tool_calls (OpenAI/DeepSeek/Anthropic reject
                // a user or image insertion wedged between two tool results). Insertions the tool or
                // hooks produced are queued and appended once the whole batch has answered.
                let inserted = result.insert.clone();
                context.push(ContextItem::tool(&call, &result));
                if !inserted.is_empty() {
                    after_tools.push(AfterTool::ToolItems(mark(&call.name, inserted)));
                }
                let hook_items = ctx.take_insertions();
                if !hook_items.is_empty() {
                    after_tools.push(AfterTool::HookItems(hook_items));
                }
                if let Some(edit) = edit {
                    after_tools.push(AfterTool::Item(context_edit_note(&edit)));
                }
                context.save(false).await?;
                let _ = events.send(AgentEvent::ToolFinished {
                    session_id: session.id.clone(),
                    call: call.clone(),
                    result,
                });
            }
            flush_after_tools(&mut after_tools, &session.id, &mut context, Some(events)).await?;

            if self.config.status_line {
                let items = context.items().len();
                context.push(ContextItem::note_named("round_summary", format!(
                    "tool round {round} of this turn completed ({items} items in context, {:.0}s elapsed)",
                    started.elapsed().as_secs_f64()
                )));
            }
            context.save(false).await?;
            if round >= self.config.max_tool_rounds {
                return Err(CoreError::MaxToolRounds(self.config.max_tool_rounds));
            }
        }
        }
        .await;
        let outcome = match turn_result {
            Err(CoreError::Cancelled) => {
                finish_cancelled(&mut context, interrupted_call.as_ref()).await
            }
            other => other,
        };
        // If the batch was interrupted or failed partway through, insertions from the tools that did
        // finish still belong in the context — after the closing tool results, never between them.
        if !after_tools.is_empty() || ctx.has_insertions() {
            if let Err(error) = flush_after_tools(
                &mut after_tools,
                &ctx.session_id,
                &mut context,
                Some(events),
            )
            .await
            {
                let _ = context
                    .journal("context_insert_failed", json!({ "error": error.to_string() }))
                    .await;
            }
            if ctx.has_insertions()
                && let Err(error) = self.flush(&mut ctx, &mut context, None).await
            {
                let _ = context
                    .journal("context_insert_failed", json!({ "error": error.to_string() }))
                    .await;
            }
        }
        outcome
    }

    /// One model call. `Ok(None)` means the request was refused and the context was put back in a state
    /// that can be retried.
    /// The context window of the model a call would use. A plugin's provider is asked the same way
    /// `call_model` picks it.
    async fn context_window(&self, model: Option<&str>) -> Option<u64> {
        if let Some(path) = model.and_then(|model| model.strip_prefix("plugin://")) {
            let (owner, _) = path.split_once('/')?;
            let provider = self.plugins.read().await.model_providers().remove(owner)?;
            return provider.context_window(model).await;
        }
        self.model.context_window(model).await
    }

    async fn input_modalities(&self, model: Option<&str>) -> Option<Vec<String>> {
        if let Some(path) = model.and_then(|model| model.strip_prefix("plugin://")) {
            let (owner, _) = path.split_once('/')?;
            let provider = self.plugins.read().await.model_providers().remove(owner)?;
            return provider.input_modalities(model).await;
        }
        self.model.input_modalities(model).await
    }

    async fn call_model(
        &self,
        session_id: &SessionId,
        context: &mut ContextFile,
        mut request: ModelRequest,
        workspace: &std::path::Path,
        cancellation: &CancellationToken,
        events: &mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<Option<ModelStep>> {
        // Hydrate attachment file paths to data_url on this in-memory request copy only (persisted
        // transcript keeps lightweight paths, never megabytes of base64), checking known modalities.
        if request.items.iter().any(|item| !item.attachments().is_empty()) {
            let input_modalities = self.input_modalities(request.model.as_deref()).await;
            crate::attachments::hydrate_request_attachments(
                request.session_dir.as_deref(),
                workspace,
                &mut request.items,
                &input_modalities,
            )
            .await
            .map_err(CoreError::Model)?;
        }
        let create_stream = async {
            if let Some(path) = request
                .model
                .as_deref()
                .and_then(|m| m.strip_prefix("plugin://"))
            {
                let (owner, _) = path
                    .split_once('/')
                    .ok_or_else(|| CoreError::Model("invalid plugin model".into()))?;
                let provider = self
                    .plugins
                    .read()
                    .await
                    .model_providers()
                    .remove(owner)
                    .ok_or_else(|| {
                        CoreError::Model(format!("模型服务商插件 {owner} 未启用，请重新选择模型"))
                    })?;
                provider.stream(request).await
            } else {
                self.model.stream(request).await
            }
        };
        let mut stream = tokio::select! {
            _ = cancellation.cancelled() => {
                return Err(CoreError::Cancelled);
            }
            result = create_stream => result?,
        };
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut usage = None;
        let mut failure = None;
        loop {
            let next = tokio::select! {
                _ = cancellation.cancelled() => {
                    if !text.is_empty() || !reasoning.is_empty() || !calls.is_empty() {
                        context.push(assistant_item(text.clone(), calls.clone(), reasoning.clone()));
                    }
                    return finish_cancelled(context, None).await.map(|_| None);
                }
                next = stream.recv() => next,
            };
            let Some(event) = next else {
                failure = Some(CoreError::Model(
                    "provider stream closed without a Finished event".into(),
                ));
                break;
            };
            match event {
                Ok(ModelEvent::TextDelta(delta)) => {
                    let _ = events.send(AgentEvent::TextDelta {
                        session_id: session_id.clone(),
                        text: delta.clone(),
                    });
                    text.push_str(&delta);
                }
                Ok(ModelEvent::ReasoningDelta(delta)) => {
                    let _ = events.send(AgentEvent::ReasoningDelta {
                        session_id: session_id.clone(),
                        text: delta.clone(),
                    });
                    reasoning.push_str(&delta);
                }
                Ok(ModelEvent::ToolCall {
                    id,
                    name,
                    arguments,
                }) => calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                }),
                Ok(ModelEvent::Usage {
                    input_tokens,
                    output_tokens,
                }) => usage = Some((input_tokens, output_tokens)),
                Ok(ModelEvent::Finished) => break,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = failure {
            // Keep what the model had produced so the next turn can continue from it, without
            // overwriting context-file edits made while the model was streaming.
            if !text.is_empty() || !reasoning.is_empty() || !calls.is_empty() {
                context.reload_if_edited("after model error").await?;
                context.push(assistant_item(text, calls, reasoning));
                context.save(false).await?;
            }
            return Err(error);
        }
        Ok(Some(ModelStep {
            text,
            reasoning,
            calls,
            usage,
        }))
    }

    async fn run_tool(
        &self,
        session: &Session,
        call: &ToolCall,
        cancellation: &CancellationToken,
        events: &mpsc::UnboundedSender<AgentEvent>,
    ) -> CoreResult<ToolResult> {
        if self
            .settings
            .read()
            .await
            .disabled_tools
            .contains(&call.name)
        {
            return Ok(ToolResult::failure(format!(
                "{} disabled in global settings",
                call.name
            )));
        }
        let tool = {
            let registry = self.plugins.read().await;
            let all_skills = self.skill_table(&registry);
            registry
                .get_tool(&call.name)
                .filter(|_| registry.allowed(&call.name, session.profile.as_deref()))
                .filter(|_| skill_tool_allowed(&all_skills, &call.name, &session.skills))
        };
        let Some(tool) = tool else {
            return Ok(ToolResult::failure(format!(
                "Tool `{}` is unavailable. Enable its plugin or choose another tool.",
                call.name
            )));
        };
        let input_modalities = {
            let settings = self.settings.read().await;
            let model = settings.selection(session).model;
            drop(settings);
            self.input_modalities(model.as_deref()).await
        };
        let tool_context = ToolContext {
            session_id: session.id.clone(),
            workspace: session.workspace.clone(),
            session_dir: self.contexts.session_dir(&session.id),
            call_id: call.id.clone(),
            cancellation: cancellation.clone(),
            events: events.clone(),
            input_modalities,
        };
        let arguments = if call.arguments.is_null() {
            json!({})
        } else {
            call.arguments.clone()
        };
        // Do not drop a running tool's future from an outer select: bash and wait perform their
        // own process-tree termination and cleanup when cancellation fires inside execute.
        AssertUnwindSafe(tool.execute(tool_context, arguments))
            .catch_unwind()
            .await
            .map_or_else(
                |panic| {
                    Ok(ToolResult::failure(format!(
                        "the `{}` tool panicked: {}",
                        call.name,
                        panic_message(panic)
                    )))
                },
                |result| match result {
                    Ok(result) => Ok(result),
                    Err(CoreError::Cancelled) => Err(CoreError::Cancelled),
                    Err(error) => Ok(ToolResult::failure(error.to_string())),
                },
            )
    }

    /// Keep a tool result that is too long for the context out of it: the full text goes to the
    /// session's `log/outputs/`, the model gets the head and the tail and the path.
    async fn cap_result(&self, session_id: &SessionId, call: &ToolCall, result: &mut ToolResult) {
        let limit = self.config.max_tool_result_bytes;
        if limit == 0 || result.content.len() <= limit {
            return;
        }
        let dir = self
            .contexts
            .session_dir(session_id)
            .join("log")
            .join("outputs");
        let path = dir.join(format!("{}.txt", crate::tools::safe_file_stem(&call.id)));
        let stored = async {
            tokio::fs::create_dir_all(&dir).await.ok()?;
            crate::context::write_private(&path, result.content.as_bytes())
                .await
                .ok()?;
            Some(path)
        }
        .await;
        // Not being able to keep the full text is not a reason to fail the turn: cut it anyway.
        result.content = crate::tools::truncate_middle(&result.content, limit, stored.as_deref());
    }

    async fn adopt_edit(
        &self,
        context: &mut ContextFile,
        when: &str,
        hooks: &[Arc<dyn Hook>],
        ctx: &mut EventContext,
        tool: Option<(&ToolCall, &mut ToolResult)>,
        cancellation: &CancellationToken,
    ) -> CoreResult<Option<ContextEdit>> {
        let Some(edit) = context.reload(when, tool).await? else {
            return Ok(None);
        };
        let mut event = Event::ContextEdited {
            session_id: ctx.session_id.clone(),
            edit: edit.clone(),
        };
        self.emit(&mut event, ctx, hooks, Some(cancellation))
            .await?;
        ctx.emit(AgentEvent::ContextEdited {
            session_id: ctx.session_id.clone(),
            edit: edit.clone(),
        });
        Ok(Some(edit))
    }

    fn event_context(
        &self,
        session: &Session,
        cancellation: &CancellationToken,
        events: &mpsc::UnboundedSender<AgentEvent>,
    ) -> EventContext {
        EventContext::new(
            session.id.clone(),
            session.workspace.clone(),
            self.contexts.session_dir(&session.id),
            cancellation.clone(),
            events.clone(),
        )
    }

    /// Deliver one event to every hook, in order. What a hook's failure means depends on the event:
    /// the one that checks a tool call blocks that tool call, and every other failure (including
    /// before_model and turn_started) is recorded and skipped so the turn goes on.
    async fn emit(
        &self,
        event: &mut Event,
        ctx: &mut EventContext,
        hooks: &[Arc<dyn Hook>],
        cancellation: Option<&CancellationToken>,
    ) -> CoreResult<()> {
        let name = event.name();
        let cancellable =
            cancellation.is_some() && !matches!(name, "turn_finished" | "turn_failed");
        for hook in hooks {
            if let Some(token) = cancellation.filter(|_| cancellable)
                && token.is_cancelled()
            {
                return Err(CoreError::Cancelled);
            }
            let result = match cancellation.filter(|_| cancellable) {
                Some(token) => {
                    tokio::select! {
                        _ = token.cancelled() => Err(CoreError::Cancelled),
                        result = guard(name, hook.on_event(event, ctx)) => result,
                    }
                }
                None => guard(name, hook.on_event(event, ctx)).await,
            };
            if let Err(error) = result {
                match error {
                    CoreError::Cancelled => return Err(CoreError::Cancelled),
                    error => match name {
                        "before_tool" => ctx.block_tool(format!("the check failed: {error}")),
                        _ => {
                            // The journal is diagnostic; a journal that cannot be written does not fail a turn.
                            let _ = self
                                .contexts
                                .journal(
                                    &ctx.session_id,
                                    &crate::JournalEntry::new(
                                        "hook_failed",
                                        json!({ "hook": name, "error": error.to_string() }),
                                    ),
                                )
                                .await;
                        }
                    },
                }
            }
        }
        Ok(())
    }

    /// Append what handlers inserted to the context, and to `extra` when that is the request being
    /// sent. The context is saved when something was added.
    async fn flush(
        &self,
        ctx: &mut EventContext,
        context: &mut ContextFile,
        mut extra: Option<&mut Vec<ContextItem>>,
    ) -> CoreResult<()> {
        let pending = ctx.take_insertions();
        if pending.is_empty() {
            return Ok(());
        }
        let session_id = ctx.session_id.clone();
        for (source, items) in pending {
            let items = mark(&source, items);
            if let Some(extra) = extra.as_deref_mut() {
                extra.extend(items.iter().cloned());
            }
            apply_insertions(&session_id, context, items, None).await?;
        }
        context.save(false).await
    }

    /// Append what handlers inserted after a turn, or into a session that has no turn open. The turn
    /// is already over, so a failure here is recorded and nothing else.
    async fn flush_outside_turn(&self, ctx: &mut EventContext) {
        if !ctx.has_insertions() {
            return;
        }
        let failed = async {
            let mut context =
                ContextFile::open(self.contexts.clone(), ctx.session_id.clone()).await?;
            self.flush(ctx, &mut context, None).await?;
            context.save(false).await
        }
        .await
        .err();
        if let Some(error) = failed {
            let _ = self
                .contexts
                .journal(
                    &ctx.session_id,
                    &crate::JournalEntry::new(
                        "context_insert_failed",
                        json!({ "error": error.to_string() }),
                    ),
                )
                .await;
        }
    }

    async fn all_hooks(&self, session: &Session) -> Vec<Arc<dyn Hook>> {
        let mut hooks = self
            .plugins
            .read()
            .await
            .hooks_for(session.profile.as_deref());
        hooks.extend(self.hooks.read().await.iter().cloned());
        hooks
    }
}

/// Name the items by what inserted them, unless they already carry a name.
/// Cross-process exclusive lock on a session's running turn. On Unix `flock` is released when the
/// file closes (including on process exit), so a crashed instance never leaves the lock held.
struct TurnFileLock {
    #[cfg(any(unix, windows))]
    _file: std::fs::File,
}

impl TurnFileLock {
    async fn acquire(session_dir: &std::path::Path) -> std::io::Result<Option<Self>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            std::fs::create_dir_all(session_dir)?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(session_dir.join(".turn.lock"))?;
            // A child forked by another thread briefly inherits this fd until exec closes it
            // (O_CLOEXEC); retry EWOULDBLOCK briefly so that window is not mistaken for contention.
            for attempt in 0..10 {
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    return Ok(Some(Self { _file: file }));
                }
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::EWOULDBLOCK) {
                    return Err(error);
                }
                if attempt + 1 < 10 {
                    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
                }
            }
            Ok(None)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::create_dir_all(session_dir)?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .share_mode(0)
                .open(session_dir.join(".turn.lock"));
            match file {
                Ok(file) => Ok(Some(Self { _file: file })),
                Err(error) if error.raw_os_error() == Some(32) => Ok(None),
                Err(error) => Err(error),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = session_dir;
            Ok(Some(Self {}))
        }
    }
}

fn mark(source: &str, items: Vec<ContextItem>) -> Vec<ContextItem> {
    items
        .into_iter()
        .map(|mut item| {
            if item.name().is_none() {
                item.extra
                    .insert("name".to_owned(), Value::String(source.to_owned()));
            }
            item
        })
        .collect()
}

fn context_edit_note(edit: &ContextEdit) -> ContextItem {
    ContextItem::note_named(
        "context_edit",
        format!(
            "loaded your edited context ({} -> {} items{}) from transcript.json; later context saves build on this version.",
            edit.items_before,
            edit.items_after,
            if edit.kept_tail > 0 {
                format!(
                    "; the {} items of this round were appended after it",
                    edit.kept_tail
                )
            } else {
                String::new()
            }
        ),
    )
}

/// Context changes produced while running one batch of tools, held back until every `role=tool`
/// result in the batch has been appended so tool calls and results stay paired on the wire.
enum AfterTool {
    ToolItems(Vec<ContextItem>),
    HookItems(Vec<(String, Vec<ContextItem>)>),
    Item(ContextItem),
}

async fn flush_after_tools(
    after_tools: &mut Vec<AfterTool>,
    session_id: &SessionId,
    context: &mut ContextFile,
    events: Option<&mpsc::UnboundedSender<AgentEvent>>,
) -> CoreResult<()> {
    let pending = std::mem::take(after_tools);
    if pending.is_empty() {
        return Ok(());
    }
    for entry in pending {
        match entry {
            AfterTool::ToolItems(items) => {
                apply_insertions(session_id, context, items, events).await?;
            }
            AfterTool::HookItems(batches) => {
                for (source, items) in batches {
                    apply_insertions(session_id, context, mark(&source, items), None).await?;
                }
            }
            AfterTool::Item(item) => context.push(item),
        }
    }
    context.save(false).await
}

/// The one path items take into the context: they are appended, journaled and announced.
async fn apply_insertions(
    session_id: &SessionId,
    context: &mut ContextFile,
    items: Vec<ContextItem>,
    events: Option<&mpsc::UnboundedSender<AgentEvent>>,
) -> CoreResult<()> {
    if items.is_empty() {
        return Ok(());
    }
    let source = items[0].name().unwrap_or_default().to_owned();
    context
        .journal(
            "context_insert",
            json!({ "source": source, "items": items.len() }),
        )
        .await?;
    if let Some(events) = events {
        let _ = events.send(AgentEvent::ContextInserted {
            session_id: session_id.clone(),
            source,
            items: items.clone(),
        });
    }
    for item in items {
        context.push(item);
    }
    Ok(())
}

/// What one model call produced.
struct ModelStep {
    text: String,
    reasoning: String,
    calls: Vec<ToolCall>,
    usage: Option<(u64, u64)>,
}

/// Runs a hook so that neither an error nor a panic escapes as something other than a `CoreError`
/// that names the event.
async fn guard<T>(
    name: &str,
    future: impl std::future::Future<Output = CoreResult<T>>,
) -> CoreResult<T> {
    match AssertUnwindSafe(future).catch_unwind().await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(CoreError::Cancelled)) => Err(CoreError::Cancelled),
        Ok(Err(error)) => Err(CoreError::Plugin(format!(
            "handler of `{name}` failed: {error}"
        ))),
        Err(panic) => Err(CoreError::Plugin(format!(
            "handler of `{name}` panicked: {}",
            panic_message(panic)
        ))),
    }
}

fn panic_message(panic: Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown cause".to_owned())
}

/// A rough token count for text no provider has counted: ASCII at about four characters a token,
/// everything else (CJK, emoji) at about one.
fn estimate_tokens(text: &str) -> u64 {
    let ascii = text.bytes().filter(|byte| byte.is_ascii()).count() as u64;
    ascii / 4 + (text.chars().count() as u64 - ascii)
}

/// The same estimate for a whole request: what the system prompt, the tools and the context hold.
/// An attachment is counted at a fixed guess, as its size on the wire says little about its tokens.
fn estimate_request_tokens(request: &ModelRequest) -> u64 {
    breakdown_request_tokens(request).total()
}

fn breakdown_request_tokens(request: &ModelRequest) -> ContextBreakdown {
    let mut breakdown = breakdown_items_tokens(&request.items);
    breakdown.system = estimate_tokens(&request.system);
    breakdown.tools = estimate_tools_tokens(&request.tools);
    breakdown
}

fn estimate_tools_tokens(tools: &[crate::ModelTool]) -> u64 {
    tools
        .iter()
        .map(|tool| {
            8 + estimate_tokens(&tool.name)
                + estimate_tokens(&tool.description)
                + estimate_tokens(&tool.parameters.to_string())
        })
        .sum()
}

fn breakdown_items_tokens(items: &[ContextItem]) -> ContextBreakdown {
    let mut breakdown = ContextBreakdown::default();
    for item in items {
        let reasoning_tokens = item
            .extra
            .get("reasoning")
            .and_then(Value::as_str)
            .map(estimate_tokens)
            .unwrap_or(0);
        let mut tokens = 4
            + estimate_tokens(&item.content)
            + reasoning_tokens
            + 1_500 * item.attachments().len() as u64;
        for call in &item.tool_calls {
            tokens +=
                8 + estimate_tokens(&call.name) + estimate_tokens(&call.arguments.to_string());
        }
        match item.role {
            Role::Tool => breakdown.tool_results += tokens,
            Role::Assistant => breakdown.assistant += tokens,
            Role::User if !item.is_note() && item.name().is_none() => breakdown.user += tokens,
            _ => breakdown.reminders += tokens,
        }
    }
    breakdown
}

/// The assistant's item for one round. Its reasoning is kept in the item's `reasoning` field for UI
/// display and optional provider passback (`reasoning_content` where enabled/supported).
fn assistant_item(text: String, calls: Vec<ToolCall>, reasoning: String) -> ContextItem {
    let mut item = ContextItem::assistant(text, calls);
    if !reasoning.is_empty() {
        item.extra.insert("reasoning".to_owned(), json!(reasoning));
    }
    item
}

async fn finish_cancelled(
    context: &mut ContextFile,
    running_call: Option<&ToolCall>,
) -> CoreResult<TurnOutcome> {
    // Adopt context-file edits made while the turn was running before saving the closing results.
    context.reload_if_edited("on cancellation").await?;
    if context.open_tool_calls().is_empty()
        && let Some(pos) = context.items().iter().rposition(|i| {
            i.role == Role::User && i.name().is_none() && !i.content.starts_with("[harness]")
        })
        && !context.items()[pos + 1..].iter().any(|i| i.role == Role::Assistant)
    {
        // Cancelled before the provider produced any reply: withdraw the unanswered user message
        // so the UI can return it to the composer draft without leaving a duplicate in context.
        let removed = context.remove_at(pos).expect("index from items()");
        context
            .journal(
                "cancel_unanswered",
                json!({ "text": removed.content, "attachments": removed.attachments().len() }),
            )
            .await?;
    }
    let open_before = context.open_tool_calls();
    let mut interrupted_id = None;
    if let Some(running) = running_call
        && open_before.iter().any(|call| call.id == running.id)
    {
        interrupted_id = Some(running.id.clone());
        context.push(ContextItem::tool(
            running,
            &ToolResult::failure(format!(
                "The turn was cancelled while the `{}` tool was running. It started and may have produced partial side effects; inspect its state before retrying.",
                running.name
            )),
        ));
    }
    let mut not_started = Vec::new();
    for call in context.open_tool_calls() {
        not_started.push(call.id.clone());
        context.push(ContextItem::tool(
            &call,
            &ToolResult::failure(format!(
                "This `{}` tool call did not run: the turn was cancelled before it started, so it produced no side effects.",
                call.name
            )),
        ));
    }
    context
        .journal(
            "turn_cancelled",
            json!({
                "interrupted_tool": interrupted_id,
                "not_started_tool_ids": not_started,
            }),
        )
        .await?;
    context.save(false).await?;
    Ok(TurnOutcome::Cancelled)
}

pub struct AgentBuilder {
    model: Arc<dyn Model>,
    contexts: Arc<dyn ContextStore>,
    sessions: Arc<dyn SessionStore>,
    prompt: Arc<dyn PromptBuilder>,
    config: AgentConfig,
    registry: PluginRegistry,
    hooks: Vec<Arc<dyn Hook>>,
    prompt_sections: Vec<PromptSection>,
    local_skills_dir: Option<PathBuf>,
}

impl AgentBuilder {
    pub fn new(
        model: Arc<dyn Model>,
        contexts: Arc<dyn ContextStore>,
        sessions: Arc<dyn SessionStore>,
    ) -> Self {
        let mut registry = PluginRegistry::default();
        for tool in builtin_tools() {
            registry
                .register_tool("core", crate::BUILTIN_PRIORITY, tool)
                .expect("built-in tools have unique names");
        }
        let local_skills_dir = sessions
            .root()
            .and_then(|root| root.parent().map(|parent| parent.join("skills")));
        Self {
            model,
            contexts,
            sessions,
            prompt: Arc::new(crate::DefaultPrompt),
            config: AgentConfig::default(),
            registry,
            hooks: Vec::new(),
            prompt_sections: Vec::new(),
            local_skills_dir,
        }
    }

    pub fn local_skills_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.local_skills_dir = Some(dir.into());
        self
    }

    pub fn prompt(mut self, prompt: Arc<dyn PromptBuilder>) -> Self {
        self.prompt = prompt;
        self
    }

    pub fn config(mut self, config: AgentConfig) -> Self {
        self.config = config;
        self
    }

    pub fn plugin(mut self, plugin: Arc<dyn Plugin>) -> CoreResult<Self> {
        self.registry.register(plugin)?;
        Ok(self)
    }

    /// A tool that is not part of a plugin. A higher priority than the tool it shares a name with replaces it.
    pub fn tool(mut self, owner: &str, priority: i32, tool: Arc<dyn Tool>) -> CoreResult<Self> {
        self.registry.register_tool(owner, priority, tool)?;
        Ok(self)
    }

    pub fn hook(mut self, hook: Arc<dyn Hook>) -> Self {
        self.hooks.push(hook);
        self
    }

    /// A named piece of the system prompt that is not tied to a plugin.
    pub fn prompt_section(mut self, section: PromptSection) -> Self {
        self.prompt_sections.push(section);
        self
    }

    pub fn build(self) -> Agent {
        Agent {
            settings: RwLock::new(crate::RuntimeSettings::default()),
            model: self.model,
            contexts: self.contexts,
            sessions: self.sessions,
            prompt: self.prompt,
            config: self.config,
            plugins: Arc::new(RwLock::new(self.registry)),
            hooks: Arc::new(RwLock::new(self.hooks)),
            prompt_sections: Arc::new(RwLock::new(self.prompt_sections)),
            locks: Mutex::new(HashMap::new()),
            steer: Arc::new(std::sync::Mutex::new(SteerState::default())),
            local_skills_dir: self.local_skills_dir,
            meta_lock: Mutex::new(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_estimated_per_script() {
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 1);
        assert_eq!(estimate_tokens("上下文"), 3);
        assert_eq!(estimate_tokens("ab上下文"), 3);
    }

    #[test]
    fn a_request_counts_its_prompt_tools_and_items() {
        let request = ModelRequest {
            session_dir: None,
            model: None,
            reasoning_effort: None,
            system: "abcd".into(),
            items: vec![ContextItem::user("上下文")],
            tools: vec![crate::ModelTool {
                name: "bash".into(),
                description: "Run.".into(),
                parameters: json!({}),
            }],
        };
        // 1 for the prompt, 4 + 3 for the item, 8 + 1 + 1 for the tool.
        assert_eq!(estimate_request_tokens(&request), 18);
        let mut with_reasoning = request.items.clone();
        let mut item = ContextItem::assistant("answer", Vec::new());
        item.extra.insert("reasoning".into(), Value::String("a".repeat(400)));
        with_reasoning.push(item);
        let bd = breakdown_items_tokens(&with_reasoning);
        assert_eq!(bd.assistant, 4 + 1 + 100);
        assert_eq!(
            breakdown_request_tokens(&request),
            ContextBreakdown {
                system: 1,
                tools: 10,
                user: 7,
                reminders: 0,
                assistant: 0,
                tool_results: 0
            }
        );
    }
}
