//! The event system. Everything that happens in a session is an [`Event`]; a plugin's [`Hook`] is
//! called for each one and, depending on the event, can change it, stop a tool, run code of its own
//! or insert items into the context through the internal insert path.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    AgentEvent, ContextBreakdown, ContextEdit, ContextItem, CoreResult, ModelRequest, SessionId,
    ToolCall, ToolResult, TurnOutcome,
};

/// Everything that happens in a session. The fields are what a handler may change; everything else
/// is there to be read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// A session was created. Its context is empty and accepts insertions.
    SessionCreated {
        session_id: SessionId,
        title: String,
        workspace: PathBuf,
    },
    /// A session and everything it held were removed. Nothing can be inserted.
    SessionDeleted { session_id: SessionId },
    /// A turn began. `text` is the user's message and may be changed.
    TurnStarted { session_id: SessionId, text: String },
    /// The request of a model call is ready. `request` may be changed.
    BeforeModel {
        session_id: SessionId,
        round: usize,
        request: ModelRequest,
    },
    /// The model answered. For reading only.
    ModelResponded {
        session_id: SessionId,
        round: usize,
        text: String,
        reasoning: String,
        calls: Vec<ToolCall>,
        usage: Option<(u64, u64)>,
    },
    /// How much of the model's context window the session's next call would use. For reading only.
    /// `estimated` says the provider reported no usage and the figure is a count of the text.
    ContextUsage {
        session_id: SessionId,
        round: usize,
        used: u64,
        output: u64,
        window: Option<u64>,
        ratio: Option<f64>,
        estimated: bool,
        breakdown: ContextBreakdown,
    },
    /// A tool is about to run. `call` may be changed; `EventContext::block_tool` stops it.
    BeforeTool {
        session_id: SessionId,
        call: ToolCall,
    },
    /// A tool returned. `result` may be changed.
    AfterTool {
        session_id: SessionId,
        call: ToolCall,
        result: ToolResult,
    },
    /// An edit of the context file was adopted. For reading only.
    ContextEdited {
        session_id: SessionId,
        edit: ContextEdit,
    },
    /// A turn ended. For reading only.
    TurnFinished {
        session_id: SessionId,
        outcome: TurnOutcome,
    },
    /// A turn failed. For reading only.
    TurnFailed {
        session_id: SessionId,
        error: String,
    },
}

impl Event {
    /// The event's name, as a plugin's `describe` and the process protocol spell it.
    pub fn name(&self) -> &'static str {
        match self {
            Event::SessionCreated { .. } => "session_created",
            Event::SessionDeleted { .. } => "session_deleted",
            Event::TurnStarted { .. } => "turn_started",
            Event::BeforeModel { .. } => "before_model",
            Event::ModelResponded { .. } => "model_responded",
            Event::ContextUsage { .. } => "context_usage",
            Event::BeforeTool { .. } => "before_tool",
            Event::AfterTool { .. } => "after_tool",
            Event::ContextEdited { .. } => "context_edited",
            Event::TurnFinished { .. } => "turn_finished",
            Event::TurnFailed { .. } => "turn_failed",
        }
    }
}

/// What a handler has beyond the event: the session it is about, and what it can do to the turn.
pub struct EventContext {
    pub session_id: SessionId,
    /// Directory the session's tools run in.
    pub workspace: PathBuf,
    /// The session's own directory (context file, journal, tool outputs).
    pub session_dir: PathBuf,
    pub cancellation: CancellationToken,
    insert: Vec<(String, Vec<ContextItem>)>,
    blocked: Option<String>,
    events: mpsc::UnboundedSender<AgentEvent>,
}

impl EventContext {
    pub(crate) fn new(
        session_id: SessionId,
        workspace: PathBuf,
        session_dir: PathBuf,
        cancellation: CancellationToken,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        Self {
            session_id,
            workspace,
            session_dir,
            cancellation,
            insert: Vec::new(),
            blocked: None,
            events,
        }
    }

    /// Do not run the tool of the `before_tool` event being handled. The reason becomes the tool's
    /// result and the model is told.
    pub fn block_tool(&mut self, reason: impl Into<String>) {
        self.blocked = Some(reason.into());
    }

    /// Insert items into the session's context. `source` names them in the context file, the journal
    /// and the interface. The items are appended at the next point where the context is consistent
    /// (right after the tool result of the current step, before the next model call), so a handler
    /// never has to think about tool call pairing.
    pub fn insert_context(&mut self, source: &str, items: Vec<ContextItem>) {
        if !items.is_empty() {
            self.insert.push((source.to_owned(), items));
        }
    }

    /// Send an event of its own to whoever is watching the turn.
    pub fn emit(&self, event: AgentEvent) {
        let _ = self.events.send(event);
    }

    pub(crate) fn blocked_tool(&mut self) -> Option<String> {
        self.blocked.take()
    }

    pub(crate) fn has_insertions(&self) -> bool {
        !self.insert.is_empty()
    }

    pub(crate) fn take_insertions(&mut self) -> Vec<(String, Vec<ContextItem>)> {
        std::mem::take(&mut self.insert)
    }
}

#[async_trait]
pub trait Hook: Send + Sync {
    /// Called for every event, plugin by plugin. Change what the event lets you change, call
    /// `EventContext::block_tool` or `EventContext::insert_context`, or do nothing.
    async fn on_event(&self, _event: &mut Event, _ctx: &mut EventContext) -> CoreResult<()> {
        Ok(())
    }
}
