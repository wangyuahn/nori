//! Background shell commands. A background command is an independent activity: it survives the tool
//! call and turn that launched it, streams its output to a session log file and live subscribers, and
//! is listed separately from chat sessions (exited commands leave the active list on their own while
//! their result stays readable by `wait`).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    process::Command,
    sync::{Notify, broadcast},
};

use crate::{
    CoreError, CoreResult, SessionId, Tool, ToolContext, ToolResult,
    tool::{optional_string, required_string},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundStatus {
    Running,
    Exited,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackgroundTaskInfo {
    pub id: String,
    pub session_id: SessionId,
    pub workspace: PathBuf,
    pub label: Option<String>,
    pub command: String,
    pub pid: u32,
    pub status: BackgroundStatus,
    pub exit_code: Option<i32>,
    pub started_ms: u128,
    pub ended_ms: Option<u128>,
    pub output_path: PathBuf,
    pub log_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BackgroundEvent {
    Output {
        offset: u64,
        text: String,
    },
    Status {
        status: BackgroundStatus,
        exit_code: Option<i32>,
    },
}

struct TaskState {
    running: bool,
    exit_code: Option<i32>,
    ended_ms: Option<u128>,
}

/// Windows Job Object for shell children: MSYS fork children have Win32 PPIDs outside the root shell's
/// tree, so `taskkill /T` misses them. TerminateJobObject kills by job membership instead of PPID links.
pub(crate) struct WinJob {
    #[cfg(windows)]
    handle: usize,
}

impl WinJob {
    pub(crate) fn assign(pid: u32) -> Option<Self> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() || job == INVALID_HANDLE_VALUE {
                    return None;
                }
                let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if proc.is_null() || proc == INVALID_HANDLE_VALUE {
                    CloseHandle(job);
                    return None;
                }
                let ok = AssignProcessToJobObject(job, proc);
                CloseHandle(proc);
                if ok == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Self { handle: job as usize })
            }
        }
        #[cfg(not(windows))]
        {
            let _ = pid;
            None
        }
    }

    #[cfg(windows)]
    pub(crate) fn terminate(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.handle as _, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for WinJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle as _);
        }
    }
}

pub struct BackgroundTask {
    id: String,
    session_id: SessionId,
    workspace: PathBuf,
    label: Option<String>,
    command: String,
    pid: u32,
    job: Mutex<Option<WinJob>>,
    started_ms: u128,
    output_path: PathBuf,
    log_bytes: Arc<AtomicU64>,
    state: Mutex<TaskState>,
    events: broadcast::Sender<BackgroundEvent>,
    done: Notify,
}

impl BackgroundTask {
    pub fn info(&self) -> BackgroundTaskInfo {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        BackgroundTaskInfo {
            id: self.id.clone(),
            session_id: self.session_id.clone(),
            workspace: self.workspace.clone(),
            label: self.label.clone(),
            command: self.command.clone(),
            pid: self.pid,
            status: if state.running {
                BackgroundStatus::Running
            } else {
                BackgroundStatus::Exited
            },
            exit_code: state.exit_code,
            started_ms: self.started_ms,
            ended_ms: state.ended_ms,
            output_path: self.output_path.clone(),
            log_bytes: self.log_bytes.load(Ordering::Relaxed),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BackgroundEvent> {
        self.events.subscribe()
    }

    pub fn output_path(&self) -> PathBuf {
        self.output_path.clone()
    }

    /// Stop a running background command's process tree. Already-exited tasks are left untouched
    /// so a recycled pid is never signalled.
    pub async fn kill(&self) {
        let running = self.state.lock().unwrap_or_else(|e| e.into_inner()).running;
        if !running || self.pid == 0 {
            return;
        }
        #[cfg(unix)]
        {
            // SAFETY: the command was started in its own process group with pgid == pid and is
            // still unreaped while state.running is true, so the group id cannot be recycled.
            unsafe { libc::killpg(self.pid as i32, libc::SIGKILL) };
        }
        #[cfg(windows)]
        {
            if let Some(job) = self.job.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                job.terminate();
            }
            let pid = self.pid.to_string();
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", pid.as_str(), "/T", "/F"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(0x0800_0000);
            let _ = cmd.status().await;
        }
    }
}

struct Registry {
    tasks: HashMap<String, Arc<BackgroundTask>>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        Mutex::new(Registry {
            tasks: HashMap::new(),
        })
    })
}

/// Active (`running`) background commands across all sessions, newest first. Exited commands are
/// omitted so activity lists drop them automatically while `get_background` still finds them.
pub fn list_running_background() -> Vec<BackgroundTaskInfo> {
    let map = registry().lock().unwrap_or_else(|e| e.into_inner());
    let mut list: Vec<BackgroundTaskInfo> = map
        .tasks
        .values()
        .filter(|task| task.state.lock().unwrap_or_else(|e| e.into_inner()).running)
        .map(|task| task.info())
        .collect();
    list.sort_by_key(|info| std::cmp::Reverse(info.started_ms));
    list
}

pub fn get_background(id: &str) -> Option<Arc<BackgroundTask>> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .get(id)
        .cloned()
}

pub(crate) async fn kill_session_background(session_id: &SessionId) {
    let tasks: Vec<Arc<BackgroundTask>> = {
        let map = registry().lock().unwrap_or_else(|e| e.into_inner());
        map.tasks
            .values()
            .filter(|task| {
                &task.session_id == session_id
                    && task.state.lock().unwrap_or_else(|e| e.into_inner()).running
            })
            .cloned()
            .collect()
    };
    for task in tasks {
        task.kill().await;
    }
}

struct LogSink {
    file: tokio::sync::Mutex<fs::File>,
    bytes: Arc<AtomicU64>,
}

impl LogSink {
    async fn append(&self, data: &[u8]) -> u64 {
        let mut file = self.file.lock().await;
        let offset = self.bytes.load(Ordering::Relaxed);
        if file.write_all(data).await.is_ok() {
            let _ = file.flush().await;
            let next = offset + data.len() as u64;
            self.bytes.store(next, Ordering::Relaxed);
            offset
        } else {
            u64::MAX
        }
    }
}

fn spawn_pump<R>(
    mut reader: R,
    sink: Arc<LogSink>,
    events: broadcast::Sender<BackgroundEvent>,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buf = vec![0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        let mut pending_offset = 0u64;
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let offset = sink.append(&buf[..n]).await;
                    if offset != u64::MAX {
                        if pending.is_empty() {
                            pending_offset = offset;
                        }
                        let old_len = pending.len();
                        let emit_offset = pending_offset;
                        let text = decode_stream_chunk(&mut pending, &buf[..n]);
                        pending_offset += (old_len + n - pending.len()) as u64;
                        if !text.is_empty() {
                            let _ = events.send(BackgroundEvent::Output {
                                offset: emit_offset,
                                text,
                            });
                        }
                    }
                }
            }
        }
        if !pending.is_empty() {
            let _ = events.send(BackgroundEvent::Output {
                offset: pending_offset,
                text: String::from_utf8_lossy(&pending).into_owned(),
            });
        }
    })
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

async fn read_log_tail(path: &Path, max_bytes: usize) -> String {
    let Ok(mut file) = fs::File::open(path).await else {
        return String::new();
    };
    let Ok(meta) = file.metadata().await else {
        return String::new();
    };
    let start = meta.len().saturating_sub(max_bytes as u64);
    if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf).await;
    let text = String::from_utf8_lossy(&buf);
    tail_str(&text, max_bytes)
}

pub struct BackgroundRunTool;

#[async_trait]
impl Tool for BackgroundRunTool {
    fn name(&self) -> &str {
        "bash_background"
    }

    fn description(&self) -> &str {
        "Start a shell command in the background and return immediately with a task_id, log path and entry \
         in the Activities page (labeled as a command). The command runs independently with NO kill timeout \
         and keeps running even after the turn ends. Use the `wait` tool with its task_id to wait for its real \
         exit and result; do not poll with sleep. Exited commands leave the active list automatically."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The command to run in the background." },
                "description": { "type": "string", "description": "Optional short label for what this command does, shown on the activity card." }
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let command = required_string(&arguments, "command")?;
        if command.trim().is_empty() {
            return Err(CoreError::Tool {
                tool: "bash_background".into(),
                message: "`command` must not be empty".into(),
            });
        }
        let label = optional_string(&arguments, "description")?;
        let shell = crate::tools::BashTool::shell_path().map_err(|error| CoreError::Tool {
            tool: "bash_background".into(),
            message: format!("could not find a shell: {error}"),
        })?;
        let id = format!(
            "bg_{}",
            &uuid::Uuid::new_v4().to_string().replace('-', "")[..10]
        );
        let dir = context.session_dir.join("log").join("background");
        fs::create_dir_all(&dir)
            .await
            .map_err(|error| CoreError::Tool {
                tool: "bash_background".into(),
                message: format!("{}: {error}", dir.display()),
            })?;
        let output_path = dir.join(format!("{id}.log"));
        let header = format!(
            "# task {id}\n# command: {command}\n# started_ms: {}\n\n",
            crate::session::now_ms()
        );

        let std_file = {
            let mut opts = std::fs::OpenOptions::new();
            opts.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(&output_path).map_err(|error| CoreError::Tool {
                tool: "bash_background".into(),
                message: format!("{}: {error}", output_path.display()),
            })?
        };
        {
            use std::io::Write;
            let mut f = &std_file;
            f.write_all(header.as_bytes())
                .map_err(|error| CoreError::Tool {
                    tool: "bash_background".into(),
                    message: error.to_string(),
                })?;
        }
        let log_bytes = Arc::new(AtomicU64::new(header.len() as u64));
        let sink = Arc::new(LogSink {
            file: tokio::sync::Mutex::new(fs::File::from_std(std_file)),
            bytes: log_bytes.clone(),
        });

        let mut cmd = Command::new(shell);
        cmd.arg("-c")
            .arg(&command)
            .current_dir(&context.workspace)
            .env("NORI_SESSION_DIR", &context.session_dir)
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(false);
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd.spawn().map_err(|error| CoreError::Tool {
            tool: "bash_background".into(),
            message: format!("could not start command: {error}"),
        })?;
        let pid = child.id().unwrap_or(0);
        let started_ms = crate::session::now_ms();
        let (events_tx, _) = broadcast::channel(512);

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut pumps = Vec::new();
        if let Some(out) = stdout {
            pumps.push(spawn_pump(out, sink.clone(), events_tx.clone()));
        }
        if let Some(err) = stderr {
            pumps.push(spawn_pump(err, sink.clone(), events_tx.clone()));
        }

        let task = Arc::new(BackgroundTask {
            id: id.clone(),
            session_id: context.session_id.clone(),
            workspace: context.workspace.clone(),
            label,
            command: command.clone(),
            pid,
            job: Mutex::new(WinJob::assign(pid)),
            started_ms,
            output_path: output_path.clone(),
            log_bytes,
            state: Mutex::new(TaskState {
                running: true,
                exit_code: None,
                ended_ms: None,
            }),
            events: events_tx,
            done: Notify::new(),
        });
        {
            let mut map = registry()
                .lock()
                .map_err(|_| CoreError::Plugin("background registry poisoned".into()))?;
            let cutoff = started_ms.saturating_sub(30 * 60 * 1000);
            map.tasks.retain(|_, existing| {
                let state = existing.state.lock().unwrap_or_else(|e| e.into_inner());
                state.running || state.ended_ms.unwrap_or(existing.started_ms) >= cutoff
            });
            map.tasks.insert(id.clone(), task.clone());
        }

        tokio::spawn(async move {
            // Reap the command first so its exit status never depends on pipe EOF (a grandchild process
            // may inherit stdout/stderr handles and keep them open after the command itself exits).
            let result = child.wait().await;
            let mut pumps = pumps;
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                for pump in &mut pumps {
                    let _ = pump.await;
                }
            })
            .await;
            for pump in &pumps {
                pump.abort();
            }
            let exit_code = result.ok().and_then(|s| s.code());
            {
                let mut state = task.state.lock().unwrap_or_else(|e| e.into_inner());
                state.running = false;
                state.exit_code = exit_code;
                state.ended_ms = Some(crate::session::now_ms());
            }
            task.job.lock().unwrap_or_else(|e| e.into_inner()).take();
            let _ = task.events.send(BackgroundEvent::Status {
                status: BackgroundStatus::Exited,
                exit_code,
            });
            task.done.notify_waiters();
        });

        Ok(ToolResult::success(json!({
            "task_id": id,
            "pid": pid,
            "status": "running",
            "output_path": output_path,
            "note": "已作为后台命令启动并显示在活动页，独立运行不受超时影响。拿最终结果用 wait 工具传 task_id 等真实退出，不要用 sleep。",
        }).to_string()))
    }
}

pub struct WaitTool;

#[async_trait]
impl Tool for WaitTool {
    fn name(&self) -> &str {
        "wait"
    }

    fn description(&self) -> &str {
        "Wait for a background command started by bash_background (by task_id) to really finish, returning its \
         exit code and output tail as soon as it exits. timeout_s ONLY limits how long this single call waits \
         before returning the current status: reaching timeout_s NEVER stops, cancels or touches the background \
         command; if still running, call wait again to keep waiting. Never use bash sleep to wait."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string", "description": "The task_id returned by bash_background." },
                "timeout_s": { "type": "number", "description": "Optional max seconds this call waits before returning status (default 30, range 1-1700). Never affects the running command." },
                "tail_chars": { "type": "integer", "description": "Optional max characters of output tail returned on completion (default 8000)." }
            },
            "required": ["task_id"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let task_id = required_string(&arguments, "task_id")?;
        let timeout_s = arguments
            .get("timeout_s")
            .and_then(Value::as_f64)
            .unwrap_or(30.0)
            .clamp(1.0, 1700.0);
        let tail_chars = arguments
            .get("tail_chars")
            .and_then(Value::as_u64)
            .unwrap_or(8000)
            .clamp(200, 100_000) as usize;

        let task = {
            let map = registry().lock().unwrap_or_else(|e| e.into_inner());
            map.tasks.get(&task_id).cloned()
        };
        let Some(task) = task.filter(|t| t.session_id == context.session_id) else {
            return Ok(ToolResult::failure(format!(
                "找不到当前会话的后台任务 `{task_id}`（请使用 bash_background 返回的 task_id）。"
            )));
        };

        let started = Instant::now();
        let deadline = started + Duration::from_millis((timeout_s * 1000.0) as u64);
        loop {
            let running = task.state.lock().unwrap_or_else(|e| e.into_inner()).running;
            if !running {
                let state_snapshot = {
                    let state = task.state.lock().unwrap_or_else(|e| e.into_inner());
                    (state.exit_code, state.ended_ms)
                };
                let tail = read_log_tail(&task.output_path, tail_chars).await;
                return Ok(ToolResult::success(json!({
                    "task_id": task.id,
                    "status": "exited",
                    "finished": true,
                    "exit_code": state_snapshot.0,
                    "pid": task.pid,
                    "label": task.label,
                    "command": task.command,
                    "elapsed_ms": state_snapshot.1.map(|end| end.saturating_sub(task.started_ms)),
                    "waited_ms": started.elapsed().as_millis() as u64,
                    "output_path": task.output_path,
                    "output_tail": tail,
                }).to_string()));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(ToolResult::success(json!({
                    "task_id": task.id,
                    "status": "running",
                    "finished": false,
                    "pid": task.pid,
                    "waited_ms": started.elapsed().as_millis() as u64,
                    "output_path": task.output_path,
                    "note": "本次等待窗口到点，后台命令仍在运行且未受任何影响（timeout 不会中断任务）。要结果可继续调用 wait 或用 read 看日志。",
                }).to_string()));
            }
            let tick = (deadline - now).min(Duration::from_millis(500));
            tokio::select! {
                _ = task.done.notified() => {}
                _ = tokio::time::sleep(tick) => {}
                _ = context.cancellation.cancelled() => return Err(CoreError::Cancelled),
            }
        }
    }
}

fn tail_str(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut start = text.len() - limit;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "…[earlier log truncated; full log at output_path]…\n{}",
        &text[start..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tempfile::tempdir;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    fn ctx(session: SessionId, dir: &Path) -> ToolContext {
        let (events, _keep) = mpsc::unbounded_channel();
        std::mem::forget(_keep);
        ToolContext {
            input_modalities: None,
            session_id: session,
            workspace: dir.to_path_buf(),
            session_dir: dir.join("session"),
            call_id: "call-bg".into(),
            cancellation: CancellationToken::new(),
            events,
        }
    }

    #[tokio::test]
    async fn wait_timeout_never_stops_task_and_wait_wakes_on_exit() {
        let dir = tempdir().unwrap();
        let session = SessionId::new();
        let run = BackgroundRunTool;
        let res = run
            .execute(
                ctx(session.clone(), dir.path()),
                json!({"command": "sleep 2; printf BG_FINISHED_OK", "description": "sleep job"}),
            )
            .await
            .unwrap();
        let val: Value = serde_json::from_str(&res.content).unwrap();
        let task_id = val["task_id"].as_str().unwrap().to_owned();

        // Activity list shows the command while running.
        assert!(list_running_background().iter().any(|i| i.id == task_id));

        let wait = WaitTool;
        // Short timeout returns still-running and leaves the command alive.
        let t0 = Instant::now();
        let w1 = wait
            .execute(
                ctx(session.clone(), dir.path()),
                json!({"task_id": task_id, "timeout_s": 1}),
            )
            .await
            .unwrap();
        assert!(t0.elapsed() >= Duration::from_millis(900));
        let j1: Value = serde_json::from_str(&w1.content).unwrap();
        assert_eq!(j1["status"], "running");
        assert_eq!(j1["finished"], false);

        // Command is STILL running after wait timed out, and exits cleanly on its own.
        assert!(list_running_background().iter().any(|i| i.id == task_id));

        // Next wait wakes as soon as process exits (well before timeout_s=20).
        let t1 = Instant::now();
        let w2 = wait
            .execute(
                ctx(session.clone(), dir.path()),
                json!({"task_id": task_id, "timeout_s": 20}),
            )
            .await
            .unwrap();
        assert!(t1.elapsed() < Duration::from_secs(5));
        let j2: Value = serde_json::from_str(&w2.content).unwrap();
        assert_eq!(j2["status"], "exited");
        assert_eq!(j2["exit_code"], 0);
        assert!(
            j2["output_tail"]
                .as_str()
                .unwrap()
                .contains("BG_FINISHED_OK")
        );

        // Exited command automatically drops out of the active activity list, but result is kept.
        assert!(!list_running_background().iter().any(|i| i.id == task_id));
        assert!(get_background(&task_id).is_some());
    }

    #[tokio::test]
    async fn log_tail_seek_reads_last_bytes_without_swallowing_non_utf8() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("big.log");
        let mut bytes = vec![b'a'; 300_000];
        bytes.extend_from_slice(&[0xc4, 0xe3, 0xff]);
        bytes.extend_from_slice(b"GBK_AND_INVALID_OK");
        std::fs::write(&path, &bytes).unwrap();
        let tail = read_log_tail(&path, 4096).await;
        assert!(tail.contains("GBK_AND_INVALID_OK"), "{tail}");
        assert!(tail.len() <= 4096 + 64, "{}", tail.len());

        let bad_only = dir.path().join("gbk.log");
        std::fs::write(&bad_only, [0xc4, 0xe3]).unwrap();
        assert_eq!(read_log_tail(&bad_only, 4096).await, "\u{fffd}\u{fffd}");
    }

    struct ChunkReader(std::collections::VecDeque<Vec<u8>>);

    impl tokio::io::AsyncRead for ChunkReader {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            match self.0.pop_front() {
                Some(chunk) => {
                    buf.put_slice(&chunk);
                    std::task::Poll::Ready(Ok(()))
                }
                None => std::task::Poll::Ready(Ok(())),
            }
        }
    }

    #[tokio::test]
    async fn background_pump_joins_multibyte_utf8_across_reads() {
        let dir = tempdir().unwrap();
        let file = fs::File::create(dir.path().join("out.log")).await.unwrap();
        let sink = Arc::new(LogSink {
            file: tokio::sync::Mutex::new(file),
            bytes: Arc::new(AtomicU64::new(0)),
        });
        let (tx, mut rx) = broadcast::channel(64);
        let text = "前缀中文🙂后缀";
        let bytes = text.as_bytes();
        let split1 = 2;
        let split2 = "前缀".len() + 1;
        let reader = ChunkReader(
            vec![
                bytes[..split1].to_vec(),
                bytes[split1..split2].to_vec(),
                bytes[split2..].to_vec(),
            ]
            .into(),
        );
        let handle = spawn_pump(reader, sink, tx);
        handle.await.unwrap();
        let mut combined = String::new();
        while let Ok(event) = rx.try_recv() {
            if let BackgroundEvent::Output { text, .. } = event {
                combined.push_str(&text);
            }
        }
        assert_eq!(combined, text);
        assert!(!combined.contains('\u{fffd}'));
    }

    #[tokio::test]
    async fn session_background_cleanup_kills_running_and_ignores_exited() {
        let dir = tempdir().unwrap();
        let session = SessionId::new();
        let res = BackgroundRunTool
            .execute(
                ctx(session.clone(), dir.path()),
                json!({"command": "sleep 30"}),
            )
            .await
            .unwrap();
        let val: Value = serde_json::from_str(&res.content).unwrap();
        let task_id = val["task_id"].as_str().unwrap().to_owned();
        let task = get_background(&task_id).unwrap();
        assert_eq!(task.info().status, BackgroundStatus::Running);

        kill_session_background(&session).await;
        let wait = WaitTool
            .execute(
                ctx(session.clone(), dir.path()),
                json!({"task_id": task_id, "timeout_s": 10}),
            )
            .await
            .unwrap();
        let waited: Value = serde_json::from_str(&wait.content).unwrap();
        assert_eq!(waited["status"], "exited");
        assert_eq!(task.info().status, BackgroundStatus::Exited);
        task.kill().await;
    }

    #[tokio::test]
    async fn bash_tool_definition_untouched_and_new_tools_registered() {
        let names: Vec<String> = crate::tools::builtin_tools()
            .into_iter()
            .map(|t| t.name().to_owned())
            .collect();
        assert!(names.iter().any(|n| n == "bash"));
        assert!(names.iter().any(|n| n == "bash_background"));
        assert!(names.iter().any(|n| n == "wait"));
    }
}

#[cfg(windows)]
mod win_job_tests {
    use super::{BackgroundRunTool, BackgroundStatus, get_background};
    use crate::{BashTool, SessionId, Tool, ToolContext};
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    fn ctx(dir: &std::path::Path) -> ToolContext {
        let (events, rx) = mpsc::unbounded_channel();
        std::mem::forget(rx);
        ToolContext {
            session_id: SessionId::new(),
            workspace: dir.to_path_buf(),
            session_dir: dir.join("session"),
            call_id: "win-job-test".into(),
            cancellation: CancellationToken::new(),
            events,
            input_modalities: None,
        }
    }

    #[tokio::test]
    async fn background_kill_and_foreground_timeout_kill_msys_grandchildren() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("work");
        std::fs::create_dir_all(&dir).unwrap();

        let bg = BackgroundRunTool
            .execute(ctx(&dir), json!({"command": "sleep 120 & while true; do echo tick >> hb.log; sleep 0.2; done"}))
            .await
            .unwrap();
        let id: Value = serde_json::from_str(&bg.content).unwrap();
        let task = get_background(id["task_id"].as_str().unwrap()).unwrap();
        for _ in 0..50 {
            if std::fs::metadata(dir.join("hb.log")).map(|m| m.len()).unwrap_or(0) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        task.kill().await;
        for _ in 0..30 {
            if task.info().status == BackgroundStatus::Exited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let s1 = std::fs::metadata(dir.join("hb.log")).map(|m| m.len()).unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let s2 = std::fs::metadata(dir.join("hb.log")).map(|m| m.len()).unwrap_or(0);
        assert_eq!(s1, s2, "background command kept running after kill");

        let fg = BashTool::default()
            .execute(ctx(&dir), json!({"command": "sleep 120 & sleep 120", "timeout_s": 2}))
            .await
            .unwrap();
        assert!(fg.content.contains("timeout"), "expected timeout: {}", fg.content);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let tl = tokio::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq sleep.exe", "/FO", "CSV", "/NH"])
            .output()
            .await
            .unwrap();
        let tl_text = String::from_utf8_lossy(&tl.stdout).to_lowercase();
        assert!(!tl_text.contains("sleep.exe"), "sleep processes still alive after job terminate: {tl_text}");
    }
}
