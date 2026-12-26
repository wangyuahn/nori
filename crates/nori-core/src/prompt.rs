use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{ModelTool, SessionId};

/// A named piece of the system prompt that a plugin contributes. Sections are appended to the
/// prompt in priority order (lowest first), each under its name, and disappear with the plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSection {
    pub name: String,
    pub text: String,
    #[serde(default)]
    pub priority: i32,
}

pub struct PromptContext<'a> {
    pub session_id: &'a SessionId,
    pub workspace: &'a Path,
    pub transcript_path: &'a Path,
    pub tools: &'a [ModelTool],
    /// What plugins add to the prompt. The builder decides how to use them.
    pub sections: &'a [PromptSection],
}

/// Builds the system prompt of each model call. Replace it to change what the agent is told.
pub trait PromptBuilder: Send + Sync {
    fn build(&self, context: &PromptContext<'_>) -> String;
}

/// Describes the runtime and names the context file. It states what is true, not what to do.
pub struct DefaultPrompt;

impl PromptBuilder for DefaultPrompt {
    fn build(&self, context: &PromptContext<'_>) -> String {
        let tools = context
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut prompt = format!(
            "You are a coding agent. You run inside a minimal framework: one loop that sends this conversation \
             to you, executes the tools you call, and appends their results. Nothing else is decided for you. \
             How you approach the task, how you use your context, and so on are all yours to manage.\n\n\
             Workspace: {}\n\
             Tools: {}\n\n\
             Your editable context is stored in {}. The framework writes it after every round. You can edit \
             it to remove, shorten or reorganize anything; if the file changes, your version is what gets sent \
             next. Good context management reduces overhead and removes irrelevant information, so you can stay \
             focused on the work. At milestones and whenever the context grows, actively consolidate the \
             file: replace stale history and bulky outputs with verified facts, user constraints, paths, \
             decisions, progress, open questions and next steps. Preserve the latest request and keep \
             tool calls with their matching results. Never invent missing facts. Preserve each message's sender field when editing the file: items with sender=\"manager\" are task assignments from Manager and must not be rewritten as plain user messages.\n\n\
             After each tool round of the current turn the framework appends one line with the tool-round number and the size of the context. \
             When the task is done, reply without calling a tool: that reply ends the turn, so say what was \
             produced and where.",
            context.workspace.display(),
            tools,
            context.transcript_path.display(),
        );
        for section in context.sections {
            prompt.push_str(&format!(
                "\n\n## {}\n\n{}",
                section.name,
                section.text.trim_end()
            ));
        }
        prompt
    }
}
