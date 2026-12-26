use std::{
    process::Stdio,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::mpsc,
};

use crate::{
    AgentEvent, CoreError, CoreResult, Tool, ToolContext, ToolResult,
    tool::{optional_string, optional_u64, required_string},
    tools::{safe_file_stem, truncate_middle},
};

pub struct BashTool {
    pub default_timeout_s: u64,
    pub max_output_chars: usize,
}

impl Default for BashTool {
    fn default() -> Self {
        Self {
            default_timeout_s: 120,
            max_output_chars: 40_000,
        }
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        "Run a bash command (bash -lc) in the workspace. Returns combined stdout and stderr with the exit \
         code. The whole process group is killed after timeout_s seconds (default 120). For a job that \
         should keep running, start it detached and log to a file, then read that file later."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "context_reason": crate::context::reason_schema(),
                "command": { "type": "string", "description": "The command to run." },
                "timeout_s": { "type": "integer", "description": "Seconds before the command is killed. Default 120." },
                "description": { "type": "string", "description": "What the command does, in a few plain words, for the user." }
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let command = required_string(&arguments, "command")?;
        let _description = optional_string(&arguments, "description")?;
        let timeout_s = optional_u64(&arguments, "timeout_s")?
            .unwrap_or(self.default_timeout_s)
            .clamp(1, 86_400);

        let mut child = Command::new(find_shell());
        child
            .arg("-lc")
            .arg(&command)
            .current_dir(&context.workspace)
            .env("NORI_SESSION_DIR", &context.session_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        child.process_group(0);
        let mut child = match child.spawn() {
            Ok(child) => child,
            Err(error) => {
                return Ok(ToolResult::failure(format!(
                    "bash: could not start a shell: {error}"
                )));
            }
        };

        let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(pump(stdout, chunk_tx.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(pump(stderr, chunk_tx));
        }

        let started = Instant::now();
        let deadline = tokio::time::sleep(Duration::from_secs(timeout_s));
        tokio::pin!(deadline);
        let mut output: Vec<u8> = Vec::new();
        let mut timed_out = false;
        loop {
            tokio::select! {
                chunk = chunk_rx.recv() => match chunk {
                    Some(chunk) => {
                        context.emit(AgentEvent::ToolOutput {
                            session_id: context.session_id.clone(),
                            call_id: context.call_id.clone(),
                            chunk: String::from_utf8_lossy(&chunk).into_owned(),
                        });
                        output.extend_from_slice(&chunk);
                    }
                    None => break,
                },
                _ = &mut deadline => { timed_out = true; break; }
                _ = context.cancellation.cancelled() => {
                    kill_group(&mut child).await;
                    return Err(CoreError::Cancelled);
                }
            }
        }

        let status = if timed_out {
            kill_group(&mut child).await;
            None
        } else {
            tokio::select! {
                status = child.wait() => Some(status),
                _ = &mut deadline => { timed_out = true; kill_group(&mut child).await; None }
                _ = context.cancellation.cancelled() => {
                    kill_group(&mut child).await;
                    return Err(CoreError::Cancelled);
                }
            }
        };
        let elapsed = started.elapsed().as_secs_f64();

        let dir = context.session_dir.join("log").join("outputs");
        let full_path = dir.join(format!("{}.txt", safe_file_stem(&context.call_id)));
        if let Err(error) = tokio::fs::create_dir_all(&dir).await {
            return Err(CoreError::Tool {
                tool: "bash".into(),
                message: format!("{}: {error}", dir.display()),
            });
        }
        crate::context::write_private(&full_path, &output)
            .await
            .map_err(|error| CoreError::Tool {
                tool: "bash".into(),
                message: format!("{}: {error}", full_path.display()),
            })?;

        let text = String::from_utf8_lossy(&output);
        let shown = truncate_middle(text.trim_end(), self.max_output_chars, Some(&full_path));
        let tail = if timed_out {
            format!("[killed after {timeout_s}s timeout, {elapsed:.1}s]")
        } else {
            let code = status
                .and_then(|status| status.ok())
                .and_then(|status| status.code())
                .unwrap_or(-1);
            format!("[exit {code}, {elapsed:.1}s]")
        };
        let content = if shown.is_empty() {
            tail
        } else {
            format!("{shown}\n{tail}")
        };
        Ok(ToolResult::success(content))
    }
}

async fn pump(
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    tx: mpsc::UnboundedSender<Vec<u8>>,
) {
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                if tx.send(buffer[..count].to_vec()).is_err() {
                    break;
                }
            }
        }
    }
}

async fn kill_group(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: the child was started in its own process group, so the id is a valid group id.
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

fn find_shell() -> &'static str {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).any(|dir| dir.join("bash").is_file());
    if found { "bash" } else { "sh" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionId;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    fn context(workspace: std::path::PathBuf, session_dir: std::path::PathBuf) -> ToolContext {
        let (events, _rx) = mpsc::unbounded_channel();
        ToolContext {
            session_id: SessionId::new(),
            workspace,
            session_dir,
            call_id: "call/1".into(),
            cancellation: CancellationToken::new(),
            events,
        }
    }

    #[tokio::test]
    async fn returns_combined_output_the_exit_code_and_keeps_the_full_output() {
        let dir = tempdir().unwrap();
        let tool = BashTool::default();
        let result = tool
            .execute(
                context(dir.path().to_path_buf(), dir.path().join("session")),
                json!({"command": "echo out; echo err >&2; exit 3"}),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.content.contains("out"));
        assert!(result.content.contains("err"));
        assert!(result.content.ends_with("[exit 3, 0.0s]") || result.content.contains("[exit 3,"));
        assert!(dir.path().join("session/log/outputs/call_1.txt").is_file());
    }

    #[tokio::test]
    async fn kills_the_process_group_after_the_timeout() {
        let dir = tempdir().unwrap();
        let result = BashTool::default()
            .execute(
                context(dir.path().to_path_buf(), dir.path().join("session")),
                json!({"command": "sleep 30", "timeout_s": 1}),
            )
            .await
            .unwrap();
        assert!(result.content.contains("killed after 1s timeout"));
    }

    #[tokio::test]
    async fn a_cancelled_command_stops_and_reports_cancellation() {
        let dir = tempdir().unwrap();
        let context = context(dir.path().to_path_buf(), dir.path().join("session"));
        let cancellation = context.cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancellation.cancel();
        });
        let error = BashTool::default()
            .execute(context, json!({"command": "sleep 30"}))
            .await
            .unwrap_err();
        assert!(matches!(error, CoreError::Cancelled));
    }
}
