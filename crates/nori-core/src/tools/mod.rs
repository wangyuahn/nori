//! The built-in tools. They are ordinary tools registered at the lowest priority: a plugin that
//! registers a tool with the same name replaces it.

mod bash;
mod context_insert;
mod edit;
mod glob;
mod grep;
mod read;
mod write;

use std::path::{Path, PathBuf};

pub use bash::BashTool;
pub use crate::background::{BackgroundRunTool, WaitTool};
pub use context_insert::ContextInsertTool;
pub use edit::EditTool;
pub use glob::GlobTool;
pub use grep::GrepTool;
pub use read::ReadTool;
pub use write::WriteTool;

use crate::Tool;
use std::sync::Arc;

pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(BashTool::default()),
        Arc::new(BackgroundRunTool),
        Arc::new(WaitTool),
        Arc::new(ContextInsertTool),
        Arc::new(ReadTool),
        Arc::new(WriteTool),
        Arc::new(EditTool),
        Arc::new(GrepTool),
        Arc::new(GlobTool),
    ]
}

/// Directories no tool walks into on its own.
pub(crate) const SKIPPED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

pub(crate) fn is_skipped_dir(entry: &walkdir::DirEntry) -> bool {
    entry.file_type().is_dir()
        && entry
            .file_name()
            .to_str()
            .is_some_and(|name| SKIPPED_DIRS.contains(&name))
}

/// How a path is shown to the model: relative to the workspace when it is inside it.
pub(crate) fn display_path(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn walk(
    root: &Path,
) -> walkdir::FilterEntry<walkdir::IntoIter, fn(&walkdir::DirEntry) -> bool> {
    walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(keep)
}

fn keep(entry: &walkdir::DirEntry) -> bool {
    !is_skipped_dir(entry)
}

pub(crate) fn truncate_middle(text: &str, limit: usize, full_path: Option<&Path>) -> String {
    if limit == 0 || text.len() <= limit {
        return text.to_owned();
    }
    // `limit` counts bytes, but cuts have to land on character boundaries.
    let head = floor_boundary(text, limit / 2);
    let tail = ceil_boundary(text, text.len() - (limit - limit / 2));
    if head == 0 || tail >= text.len() || tail <= head {
        return text.to_owned();
    }
    let removed = text[head..tail].chars().count();
    let where_ = full_path
        .map(|path| format!("; full output: {}", path.display()))
        .unwrap_or_default();
    format!(
        "{}\n…[{removed} chars truncated{where_}]…\n{}",
        &text[..head],
        &text[tail..]
    )
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

pub(crate) fn safe_file_stem(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn resolve_or_workspace(context: &crate::ToolContext, path: Option<String>) -> PathBuf {
    match path {
        Some(path) => context.resolve(&path),
        None => context.workspace.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_in_the_middle_and_names_the_full_output() {
        let text = "abcdefghij";
        assert_eq!(
            truncate_middle(text, 4, None),
            "ab\n…[6 chars truncated]…\nij"
        );
        assert_eq!(truncate_middle(text, 0, None), text);
        assert!(truncate_middle(text, 4, Some(Path::new("/tmp/out.txt"))).contains("/tmp/out.txt"));
    }

    #[test]
    fn file_stems_stay_safe() {
        assert_eq!(safe_file_stem("call/../1"), "call____1");
    }

    #[test]
    fn truncation_never_cuts_a_character_in_half() {
        let text = "一二三四五六七八九十";
        let shown = truncate_middle(text, 9, None);
        assert_eq!(shown, "一\n…[8 chars truncated]…\n十");
        // A limit too small to hold a head and a tail leaves the text alone.
        assert_eq!(truncate_middle(text, 2, None), text);
        assert_eq!(
            truncate_middle("a中b文c", 5, None),
            "a\n…[3 chars truncated]…\nc"
        );
    }
}
