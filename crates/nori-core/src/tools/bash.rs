use std::{
    collections::VecDeque,
    io,
    path::PathBuf,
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

const HEAD_MEMORY_LIMIT: usize = 2 * 1024 * 1024;
const TAIL_MEMORY_LIMIT: usize = 2 * 1024 * 1024;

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

impl BashTool {
    pub(crate) fn shell_path() -> io::Result<PathBuf> {
        find_shell()
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        "Run a command with bash -c (non-login shell; uses NORI_SHELL or Git Bash on Windows, /bin/bash or \
         /bin/sh on Unix) in the workspace. Returns combined stdout and stderr with the exit code. The \
         whole process group/tree is killed after timeout_s seconds (default 120). For a job that should \
         keep running, start it detached and log to a file, then read that file later."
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

        let shell = match find_shell() {
            Ok(shell) => shell,
            Err(error) => {
                return Ok(ToolResult::failure(format!(
                    "bash: could not find a shell: {error}. Do not retry bash on this machine; use read/write/edit/glob/grep for file operations instead."
                )));
            }
        };
        let mut child_cmd = Command::new(shell);
        child_cmd
            .arg("-c")
            .arg(&command)
            .current_dir(&context.workspace)
            .env("NORI_SESSION_DIR", &context.session_dir)
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        child_cmd.process_group(0);
        #[cfg(windows)]
        child_cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = match child_cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                return Ok(ToolResult::failure(format!(
                    "bash: could not start a shell: {error}"
                )));
            }
        };
        let pid = child.id();
        let job_guard = pid.and_then(crate::background::WinJob::assign);

        let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(pump(stdout, chunk_tx.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(pump(stderr, chunk_tx.clone()));
        }
        drop(chunk_tx);

        let started = Instant::now();
        let deadline = tokio::time::sleep(Duration::from_secs(timeout_s));
        tokio::pin!(deadline);
        let mut exit_tick = tokio::time::interval(Duration::from_millis(25));
        exit_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut output = BoundedOutput::default();
        let mut utf8_pending: Vec<u8> = Vec::new();
        let mut channel_open = true;
        let mut exit_status = None;
        let mut timed_out = false;

        loop {
            tokio::select! {
                chunk = chunk_rx.recv(), if channel_open => match chunk {
                    Some(chunk) => {
                        emit_chunk(&context, &mut utf8_pending, &chunk, &mut output);
                    }
                    None => {
                        channel_open = false;
                        flush_utf8(&context, &mut utf8_pending);
                        if exit_status.is_none()
                            && let Ok(Some(status)) = child.try_wait()
                        {
                            exit_status = Some(status);
                        }
                    }
                },
                _ = exit_tick.tick(), if exit_status.is_none() => {
                    match child.try_wait() {
                        Ok(Some(status)) => exit_status = Some(status),
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
                _ = &mut deadline, if exit_status.is_none() => {
                    terminate(&mut child, pid, job_guard.as_ref()).await;
                    timed_out = true;
                    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                    break;
                }
                _ = context.cancellation.cancelled() => {
                    terminate(&mut child, pid, job_guard.as_ref()).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                    drain_remaining(&mut chunk_rx, &context, &mut utf8_pending, &mut output);
                    let _ = save_output(&context, &output.to_bytes()).await;
                    return Err(CoreError::Cancelled);
                }
            }
            if exit_status.is_some() {
                break;
            }
        }

        if exit_status.is_none() && !timed_out {
            tokio::select! {
                status = child.wait() => exit_status = status.ok(),
                _ = &mut deadline => {
                    terminate(&mut child, pid, job_guard.as_ref()).await;
                    timed_out = true;
                    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                }
                _ = context.cancellation.cancelled() => {
                    terminate(&mut child, pid, job_guard.as_ref()).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                    drain_remaining(&mut chunk_rx, &context, &mut utf8_pending, &mut output);
                    let _ = save_output(&context, &output.to_bytes()).await;
                    return Err(CoreError::Cancelled);
                }
            }
        }

        if timed_out {
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        } else if exit_status.is_some() && channel_open {
            // Grandchildren may keep stdout/stderr open after the shell exits; give pipes a short grace
            // period instead of waiting for pipe EOF until the command timeout.
            let grace = tokio::time::sleep(Duration::from_millis(300));
            tokio::pin!(grace);
            loop {
                tokio::select! {
                    chunk = chunk_rx.recv(), if channel_open => match chunk {
                        Some(chunk) => emit_chunk(&context, &mut utf8_pending, &chunk, &mut output),
                        None => break,
                    },
                    _ = &mut grace => break,
                }
            }
        }
        drain_remaining(&mut chunk_rx, &context, &mut utf8_pending, &mut output);
        let elapsed = started.elapsed().as_secs_f64();

        let bytes = output.to_bytes();
        let full_path = save_output(&context, &bytes).await?;
        let text = String::from_utf8_lossy(&bytes);
        let shown = truncate_middle(text.trim_end(), self.max_output_chars, Some(&full_path));
        let tail = if timed_out {
            format!("[killed after {timeout_s}s timeout, {elapsed:.1}s]")
        } else {
            let code = exit_status.and_then(|status| status.code()).unwrap_or(-1);
            format!("[exit {code}, {elapsed:.1}s]")
        };
        let memory_note = if output.middle_omitted() > 0 {
            format!(
                "\n[{} bytes produced; middle omitted from memory]",
                output.total
            )
        } else {
            String::new()
        };
        let content = if shown.is_empty() {
            format!("{tail}{memory_note}")
        } else {
            format!("{shown}\n{tail}{memory_note}")
        };
        Ok(ToolResult::success(content))
    }
}

async fn save_output(context: &ToolContext, bytes: &[u8]) -> CoreResult<PathBuf> {
    let dir = context.session_dir.join("log").join("outputs");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| CoreError::Tool {
            tool: "bash".into(),
            message: format!("{}: {error}", dir.display()),
        })?;
    let full_path = dir.join(format!("{}.txt", safe_file_stem(&context.call_id)));
    crate::context::write_private(&full_path, bytes)
        .await
        .map_err(|error| CoreError::Tool {
            tool: "bash".into(),
            message: format!("{}: {error}", full_path.display()),
        })?;
    Ok(full_path)
}

#[derive(Default)]
struct BoundedOutput {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
}

impl BoundedOutput {
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        let mut offset = 0;
        if self.head.len() < HEAD_MEMORY_LIMIT {
            let take = (HEAD_MEMORY_LIMIT - self.head.len()).min(bytes.len());
            self.head.extend_from_slice(&bytes[..take]);
            offset = take;
        }
        let rest = &bytes[offset..];
        if rest.len() >= TAIL_MEMORY_LIMIT {
            self.tail.clear();
            self.tail
                .extend(rest[rest.len() - TAIL_MEMORY_LIMIT..].iter().copied());
        } else {
            self.tail.extend(rest.iter().copied());
            while self.tail.len() > TAIL_MEMORY_LIMIT {
                self.tail.pop_front();
            }
        }
    }

    fn middle_omitted(&self) -> u64 {
        self.total
            .saturating_sub((self.head.len() + self.tail.len()) as u64)
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.head.len() + self.tail.len() + 64);
        bytes.extend_from_slice(&self.head);
        if self.middle_omitted() > 0 {
            bytes.extend_from_slice(b"\n...[middle output omitted from memory]...\n");
        }
        bytes.extend(self.tail.iter().copied());
        bytes
    }
}

fn emit_chunk(
    context: &ToolContext,
    pending: &mut Vec<u8>,
    chunk: &[u8],
    output: &mut BoundedOutput,
) {
    output.push(chunk);
    let text = decode_stream_chunk(pending, chunk);
    if !text.is_empty() {
        let _ = context.events.send(AgentEvent::ToolOutput {
            session_id: context.session_id.clone(),
            call_id: context.call_id.clone(),
            chunk: text,
        });
    }
}

fn flush_utf8(context: &ToolContext, pending: &mut Vec<u8>) {
    if !pending.is_empty() {
        let _ = context.events.send(AgentEvent::ToolOutput {
            session_id: context.session_id.clone(),
            call_id: context.call_id.clone(),
            chunk: String::from_utf8_lossy(pending).into_owned(),
        });
        pending.clear();
    }
}

fn decode_stream_chunk(pending: &mut Vec<u8>, chunk: &[u8]) -> String {
    pending.extend_from_slice(chunk);
    match std::str::from_utf8(pending) {
        Ok(text) => {
            let out = text.to_owned();
            pending.clear();
            out
        }
        Err(error) if error.error_len().is_none() => {
            let cut = error.valid_up_to();
            let out = String::from_utf8_lossy(&pending[..cut]).into_owned();
            pending.drain(..cut);
            out
        }
        Err(_) => {
            let out = String::from_utf8_lossy(pending).into_owned();
            pending.clear();
            out
        }
    }
}

fn drain_remaining(
    chunk_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>,
    context: &ToolContext,
    pending: &mut Vec<u8>,
    output: &mut BoundedOutput,
) {
    for _ in 0..4096 {
        match chunk_rx.try_recv() {
            Ok(chunk) => emit_chunk(context, pending, &chunk, output),
            Err(_) => break,
        }
    }
    flush_utf8(context, pending);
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

async fn terminate(child: &mut tokio::process::Child, pid: Option<u32>, job: Option<&crate::background::WinJob>) {
    #[cfg(not(windows))]
    let _ = job;
    #[cfg(unix)]
    if let Some(pid) = pid {
        // SAFETY: the child was started in its own process group, so the id is a valid group id.
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    }
    #[cfg(windows)]
    if let Some(job) = job {
        job.terminate();
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        // Keep the root shell alive until taskkill finishes enumerating the tree, or grandchildren
        // are orphaned before they can be found.
        let pid = pid.to_string();
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", pid.as_str(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(mut taskkill) = cmd.spawn() {
            let _ = tokio::time::timeout(Duration::from_secs(3), taskkill.wait()).await;
        }
    }
    let _ = child.start_kill();
}

pub(crate) fn find_shell() -> io::Result<PathBuf> {
    if let Some(custom) = std::env::var_os("NORI_SHELL").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(custom));
    }
    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        for (key, suffix) in [
            ("ProgramFiles", r"Git\bin\bash.exe"),
            ("ProgramFiles(x86)", r"Git\bin\bash.exe"),
            ("LocalAppData", r"Git\bin\bash.exe"),
            ("LocalAppData", r"Programs\Git\bin\bash.exe"),
        ] {
            if let Some(base) = std::env::var_os(key).filter(|v| !v.is_empty()) {
                let path = PathBuf::from(base).join(suffix);
                if path.is_file() {
                    candidates.push(path);
                }
            }
        }
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join("bash.exe");
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
        pick_windows_bash(candidates).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "bash.exe not found (install Git for Windows or set NORI_SHELL to a bash.exe path)",
            )
        })
    }
    #[cfg(not(windows))]
    {
        let bin_bash = PathBuf::from("/bin/bash");
        if bin_bash.is_file() {
            return Ok(bin_bash);
        }
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join("bash");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
        let bin_sh = PathBuf::from("/bin/sh");
        if bin_sh.is_file() {
            return Ok(bin_sh);
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no bash or /bin/sh found (set NORI_SHELL to a shell path)",
        ))
    }
}

#[cfg(any(windows, test))]
fn pick_windows_bash(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    // Prefer native Git bash.exe (never WSL System32 or WindowsApps shims when a Git bash exists),
    // but fall back to System32/WSL bash.exe as a last resort instead of refusing to run any bash.exe.
    candidates
        .iter()
        .find(|path| is_windows_bash_path(path))
        .cloned()
        .or_else(|| {
            candidates.into_iter().find(|path| {
                path.to_string_lossy()
                    .replace('/', "\\")
                    .to_ascii_lowercase()
                    .rsplit('\\')
                    .next()
                    == Some("bash.exe")
            })
        })
}

#[cfg(any(windows, test))]
fn is_windows_bash_path(path: &std::path::Path) -> bool {
    let normalized = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let name_ok = normalized.rsplit('\\').next() == Some("bash.exe");
    let excluded = ["system32", "windowsapps"].iter().any(|dir| {
        normalized.contains(&format!("\\{dir}\\")) || normalized.starts_with(&format!("{dir}\\"))
    });
    name_ok && !excluded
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
            input_modalities: None,
            session_id: SessionId::new(),
            workspace,
            session_dir,
            call_id: "call/1".into(),
            cancellation: CancellationToken::new(),
            events,
        }
    }

    #[test]
    fn windows_shell_filter_excludes_wsl_and_windowsapps_and_requires_exe() {
        let candidates = vec![
            PathBuf::from(r"C:\Windows\System32\bash.exe"),
            PathBuf::from(r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\bash.exe"),
            PathBuf::from(r"C:\Program Files\Git\cmd\bash"),
            PathBuf::from(r"C:\tools\not-bash.exe"),
            PathBuf::from(r"D:\Tools\Git\bin\bash.exe"),
        ];
        assert_eq!(
            pick_windows_bash(candidates),
            Some(PathBuf::from(r"D:\Tools\Git\bin\bash.exe"))
        );
        assert!(is_windows_bash_path(&PathBuf::from(r"C:\Git\bin\bash.exe")));
        assert!(!is_windows_bash_path(&PathBuf::from(r"c:\windows\system32\bash.exe")));
        // Only System32 (WSL) bash.exe available: fall back to it rather than failing shell discovery.
        assert_eq!(
            pick_windows_bash(vec![PathBuf::from(r"c:\windows\system32\bash.exe")]),
            Some(PathBuf::from(r"c:\windows\system32\bash.exe"))
        );
        // Non-bash executables are still rejected even as fallback.
        assert_eq!(
            pick_windows_bash(vec![PathBuf::from(r"C:\Windows\System32\sh.exe"), PathBuf::from(r"C:\tools\not-bash.exe")]),
            None
        );
        assert_eq!(
            pick_windows_bash(vec![
                PathBuf::from(r"C:\Git\bin\bash.exe"),
                PathBuf::from(r"C:\Other\bash.exe"),
            ]),
            Some(PathBuf::from(r"C:\Git\bin\bash.exe"))
        );
        // Git Bash still wins even when System32 WSL bash is listed first.
        assert_eq!(
            pick_windows_bash(vec![
                PathBuf::from(r"C:\Windows\System32\bash.exe"),
                PathBuf::from(r"C:\Git\bin\bash.exe"),
            ]),
            Some(PathBuf::from(r"C:\Git\bin\bash.exe"))
        );
    }

    #[test]
    fn utf8_stream_buffer_holds_incomplete_multibyte_tail() {
        let source = "hello 中文🙂 world";
        for split in 1..source.len() {
            let mut pending = Vec::new();
            let a = decode_stream_chunk(&mut pending, &source.as_bytes()[..split]);
            let b = decode_stream_chunk(&mut pending, &source.as_bytes()[split..]);
            let tail = String::from_utf8_lossy(&pending).into_owned();
            assert_eq!(format!("{a}{b}{tail}"), source, "split at {split}");
            assert!(!a.contains('\u{fffd}') && !b.contains('\u{fffd}'));
        }
    }

    #[test]
    fn bounded_output_keeps_head_and_tail_and_counts_total() {
        let mut output = BoundedOutput::default();
        let mut big = vec![b'x'; HEAD_MEMORY_LIMIT + TAIL_MEMORY_LIMIT + 50];
        let len = big.len();
        big[len - 10..].copy_from_slice(b"END_MARKER");
        output.push(&big);
        assert!(output.head.len() == HEAD_MEMORY_LIMIT);
        assert!(output.tail.len() == TAIL_MEMORY_LIMIT);
        assert_eq!(output.total, big.len() as u64);
        assert_eq!(output.middle_omitted(), 50);
        let bytes = output.to_bytes();
        assert!(
            bytes
                .windows(b"END_MARKER".len())
                .any(|w| w == b"END_MARKER")
        );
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
    async fn grandchild_holding_pipes_does_not_cause_timeout() {
        let dir = tempdir().unwrap();
        let start = Instant::now();
        let result = BashTool::default()
            .execute(
                context(dir.path().to_path_buf(), dir.path().join("session")),
                json!({"command": "sleep 5 & echo hi", "timeout_s": 10}),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.content.contains("hi"), "{}", result.content);
        assert!(result.content.contains("[exit 0,"), "{}", result.content);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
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

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_kills_marked_process_group_and_saves_partial_output() {
        use std::io::Read as _;

        let dir = tempdir().unwrap();
        let marker = format!("nori-cancel-{}", uuid::Uuid::new_v4().simple());
        let pid_file = dir.path().join("pids");
        let command = format!(
            "printf 'partial-before-cancel\\n'; sleep 30 & echo \"$$ $!\" > {}; wait",
            pid_file.display()
        );
        let ctx = context(dir.path().to_path_buf(), dir.path().join("session"));
        let cancellation = ctx.cancellation.clone();
        let pid_path = pid_file.clone();
        tokio::spawn(async move {
            for _ in 0..100 {
                if pid_path.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancellation.cancel();
        });
        let start = Instant::now();
        let error = BashTool::default()
            .execute(ctx, json!({"command": command, "timeout_s": 30}))
            .await
            .unwrap_err();
        assert!(matches!(error, CoreError::Cancelled));
        assert!(start.elapsed() < Duration::from_secs(5));

        let mut text = String::new();
        std::fs::File::open(&pid_file)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let pids: Vec<i32> = text
            .split_whitespace()
            .map(|part| part.parse().unwrap())
            .collect();
        assert_eq!(pids.len(), 2);
        for pid in pids {
            // SAFETY: signal 0 only probes whether the pid still refers to a live (non-zombie) process.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc == 0 {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                let zombie = stat.split_whitespace().nth(2) == Some("Z");
                assert!(zombie, "process {pid} ({marker}) is still running");
            }
        }
        let saved =
            std::fs::read_to_string(dir.path().join("session/log/outputs/call_1.txt")).unwrap();
        assert!(saved.contains("partial-before-cancel"), "{saved}");
    }
}
