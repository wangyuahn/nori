//! Nori core: a turn loop, an editable context file, built-in tools, and the traits that let every one of
//! those be replaced.
//!
//! - [`Model`] is the provider. [`OpenAiCompatible`] speaks the OpenAI chat completions API.
//! - [`ContextStore`] is where a session's context file lives. [`FileContextStore`] keeps it on disk.
//! - [`PromptBuilder`] builds the system prompt. [`DefaultPrompt`] describes the runtime.
//! - [`Tool`] and [`Plugin`] add or replace tools and hooks. A tool with a higher priority replaces a
//!   built-in tool of the same name.
//! - [`Hook`] takes part in a turn: it can rewrite the request, block or rewrite tool calls, and change
//!   results before they enter the context.
//!
//! See `docs/core-api.md` for the full guide.

mod agent;
mod attachments;
pub mod background;
mod context;
mod error;
mod hooks;
mod model;
mod openai;
mod plugin;
mod plugin_host;
mod process_plugin;
mod prompt;
mod session;
mod skill;
mod tool;
pub mod tools;

pub use agent::{Agent, AgentBuilder, AgentConfig, AgentEvent, TurnOutcome};
pub use context::{
    ContextEdit, ContextFile, ContextItem, ContextStore, FileContextStore, JournalEntry, Role,
    parse_transcript, serialize_transcript,
};
pub use error::{CoreError, CoreResult};
pub use hooks::{Event, EventContext, Hook};
pub use model::{
    ContextBreakdown, Model, ModelEvent, ModelEventStream, ModelRequest, ModelTool, RuntimeSettings,
    UnavailableModel,
};
pub use model::{ModelProvider, ModelSelection};
pub use openai::OpenAiCompatible;
pub use plugin::ChatProfile;
pub use plugin::{BUILTIN_PRIORITY, Plugin, PluginManifest, PluginRegistry};
pub use plugin_host::PluginHost;
pub use process_plugin::{ProcessPlugin, ProcessPluginSpec};
pub use prompt::{DefaultPrompt, PromptBuilder, PromptContext, PromptSection};
pub use session::{
    JsonSessionStore, MessageSender, Session, SessionId, SessionMetaPatch, SessionStatus,
    SessionStore,
};
pub use skill::{SkillInfo, SkillOrigin, SkillSpec};
pub use tool::{Tool, ToolCall, ToolContext, ToolResult};
pub use tools::{
    BashTool, ContextInsertTool, EditTool, GlobTool, GrepTool, ReadTool, builtin_tools,
};
