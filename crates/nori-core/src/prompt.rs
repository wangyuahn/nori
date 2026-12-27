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
    /// Confirmed input modalities of the selected model (`None` = provider did not report them).
    pub input_modalities: Option<&'a [String]>,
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
        let shell = match crate::tools::BashTool::shell_path() {
            Ok(path) => format!("{} (invoked as shell -c, non-login)", path.display()),
            Err(error) => format!("unavailable ({error})"),
        };
        let modalities_line = match context.input_modalities {
            Some(list) if !list.is_empty() => {
                format!("Model input modalities: {} (confirmed by provider).", list.join(", "))
            }
            Some(_) => "Model input modalities: provider catalog reported an empty/unconfirmed list. Images attached via read/context_insert are sent optimistically and you see them on the next call if the API accepts them.".to_owned(),
            None => "Model input modalities: not reported by provider. Images attached via read/context_insert are sent optimistically, and the API response confirms whether image input works.".to_owned(),
        };
        let mut prompt = format!(
            "You are a coding agent. You run inside a minimal framework: one loop that sends this conversation \
             to you, executes the tools you call, and appends their results. Nothing else is decided for you. \
             How you approach the task, how you use your context, and so on are all yours to manage.\n\n\
             Workspace: {}\n\
             Platform: {} ({})\n\
             Shell: {}\n\
             Tools: {}\n\
             {modalities_line}\n\n\
             Your editable context is stored in {}. The framework writes it after every round. You can edit \
             it to remove, shorten or reorganize anything; if the file changes, your version is what gets sent \
             next. Good context management reduces overhead and removes irrelevant information, so you can stay \
             focused on the work. At milestones and whenever the context grows, actively consolidate the \
             file: replace stale history and bulky outputs with verified facts, user constraints, paths, \
             decisions, progress, open questions and next steps. Preserve the latest request and keep \
             tool calls with their matching results. Never invent missing facts. Preserve each message's sender field when editing the file: items with sender=\"manager\" are task assignments from Manager and must not be rewritten as plain user messages. \
             Always pass `context_reason` (one short sentence, 1-120 chars) in the arguments of any tool call that inserts items into context (including reading an image into context with `read` or calling `context_insert`) or rewrites transcript.json, so the framework treats that context change as intentional and records your reason for the user.\n\n\
             Loading local files/images into your context yourself:\n\
             - To actually SEE a local image (screenshot, UI mockup, render, chart), call `read` with `path` and `context_reason` on the image file (`context_reason` is required whenever `read` attaches an image into context). `read` attaches the real image as a `role=user` item after all `role=tool` results of the current tool batch, and you see the image on the next model call. You can `read` several images in parallel in one reply to compare them side by side — all tool results are kept contiguous and all images are appended right after them. Do not claim you cannot view images when `image` input works, and do not rely only on pixel/statistics scripts when you can look at the render yourself. Only if the provider explicitly confirms text-only input (above, without `image` in a non-empty confirmed list) does `read` refuse image attachment; then use scripts/OCR/metrics or state the limit honestly.\n\
             - `context_insert` inserts text items (role user/assistant/system) and can also attach local images via each item's optional `paths` array (role user). Pass `context_reason` with `context_insert`.\n\
             - Editing transcript.json directly with a tool such as `edit`/`write`/`bash` also works for adding text items (role='user', content, optional name) or removing superseded image items; pass `context_reason` in that tool call's arguments too. Attached image items carry `attachments` entries (path/mime_type/modality, role user); keep `attachments` untouched when you want an image to stay visible.\n\
             - Managing image lifecycle: you see an image only while an item carrying it is in the context sent on the current model call. Images you keep in context are re-sent (and consume vision tokens, roughly up to ~1k tokens per image depending on model) on later calls. Keep the current render views you are actively comparing and evaluating; once newer renders supersede old debug screenshots, remove the outdated image items (and pass `context_reason`) so your visual attention stays on the current version rather than dozens of old renders. Do not re-read an unchanged image that is already in your context. If you removed an image and need to look at it again, simply `read` its file path again — never guess its appearance from memory.\n\
             - Keeping conclusions durable: your `reasoning`/thinking is shown to the human in the UI, and is echoed back to you on later model calls as `reasoning_content` when the provider's `reasoning_passthrough` setting passes it through (enabled automatically on known chat thinking providers such as DeepSeek, Moonshot and DashScope). Before pruning images or consolidating history, write the concrete visual observations, measurements, decisions and next steps into short visible assistant text (or a project notes/README file). Text in context and files on disk is always available to you verbatim, so you never have to rely on remembering a picture that is no longer attached.\n\n\
             After each tool round of the current turn the framework appends one short progress line with the tool-round number and context item count (token usage is shown to the user in the UI, not estimated for you here). \
             When the task is done, reply without calling a tool: that reply ends the turn, so say what was \
             produced and where.",
            context.workspace.display(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            shell,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prompt_names_platform_and_shell() {
        let session_id = SessionId::new();
        let prompt = DefaultPrompt.build(&PromptContext {
            session_id: &session_id,
            workspace: Path::new("/workspace"),
            transcript_path: Path::new("/workspace/transcript.json"),
            tools: &[],
            sections: &[],
            input_modalities: Some(&["text".to_owned(), "image".to_owned()]),
        });
        assert!(prompt.contains(&format!("Platform: {} (", std::env::consts::OS)));
        assert!(prompt.contains("Shell: "));
        assert!(prompt.contains("Model input modalities: text, image"));
    }
}
