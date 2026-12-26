//! Background shell commands. A background command is an independent activity: it survives the tool
//! call and turn that launched it, streams its output to a session log file and live subscribers, and
//! is listed separately from chat sessions (exited commands leave the active list on their own while
//! their result stays readable by `wait`).

use std::{
    collections::HashMap,
    path::PathBuf,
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
    io::{AsyncReadExt, AsyncWriteExt},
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

pub struct BackgroundTask {
    id: String,
    session_id: SessionId,
    workspace: PathBuf,
    label: Option<String>,
    command: String,
    pid: u32,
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

    /// Stop a background command only when explicitly asked through the cancel API.
    pub async fn kill(&self) {
        #[cfg(unix)]
        if self.pid > 0 {
            // SAFETY: the command was started in its own process group with pgid == pid.
            unsafe { libc::killpg(self.pid as i32, libc::SIGKILL) };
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
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let offset = sink.append(&buf[..n]).await;
                    if offset != u64::MAX {
                        let _ = events.send(BackgroundEvent::Output {
                            offset,
                            text: String::from_utf8_lossy(&buf[..n]).into_owned(),
                        });
                    }
                }
            }
        }
    })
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

        let mut cmd = Command::new(find_shell());
        cmd.arg("-lc")
            .arg(&command)
            .current_dir(&context.workspace)
            .env("NORI_SESSION_DIR", &context.session_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(false);
        #[cfg(unix)]
        cmd.process_group(0);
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
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                for pump in pumps {
                    let _ = pump.await;
                }
            })
            .await;
            let exit_code = result.ok().and_then(|s| s.code());
            {
                let mut state = task.state.lock().unwrap_or_else(|e| e.into_inner());
                state.running = false;
                state.exit_code = exit_code;
                state.ended_ms = Some(crate::session::now_ms());
            }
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
                let raw = fs::read_to_string(&task.output_path)
                    .await
                    .unwrap_or_default();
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
                    "output_tail": tail_str(&raw, tail_chars),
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

fn find_shell() -> &'static str {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).any(|dir| dir.join("bash").is_file());
    if found { "bash" } else { "sh" }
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
