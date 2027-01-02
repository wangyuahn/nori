//! Plugins that run as their own process. The core starts the process, asks it what it provides, and
//! from then on calls its tools and hooks over line-delimited JSON on stdin/stdout. Restarting the
//! process is a reload, so a package can be changed and picked up while the app runs.
//!
//! Host to plugin:
//!   `{"type":"describe"}`
//!   `{"type":"call","id":"1","method":"tool","name":"x","arguments":{},"context":{...}}`
//!   `{"type":"call","id":"2","method":"hook","hook":"before_tool","payload":{"event":{...},"session":{...}}}`
//!   `{"type":"call","id":"3","method":"plugin_api","op":"custom","params":{...}}` (answered with `data`)
//! Plugin to host:
//!   `{"type":"describe","tools":[{"name","description","parameters"}],"hooks":["before_tool"],"prompts":[{"name","text","priority"}]}`
//!   `{"type":"output","id":"1","chunk":"..."}` (any number, before the result)
//!   `{"type":"result","id":"1","content":"...","is_error":false}`
//!   `{"type":"result","id":"2","data":{...}}`
//!   `{"type":"error","id":"1","message":"..."}`

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{Mutex, mpsc},
};

use crate::{
    AgentEvent, ContextItem, CoreError, CoreResult, Event, EventContext, Hook, Plugin,
    PluginManifest, PromptSection, SessionId, SkillSpec, Tool, ToolContext, ToolResult,
};

const HOOK_TIMEOUT: Duration = Duration::from_secs(30);

/// What the core needs to start a process plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessPluginSpec {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// Working directory of the process, and the place relative command paths resolve against.
    pub dir: PathBuf,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

struct PendingRequest {
    tx: mpsc::UnboundedSender<Value>,
    describe: bool,
}

type PendingMap = Arc<StdMutex<HashMap<String, PendingRequest>>>;

fn lock_map(map: &PendingMap) -> std::sync::MutexGuard<'_, HashMap<String, PendingRequest>> {
    map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Channel {
    child: Arc<Mutex<Child>>,
    #[cfg(unix)]
    pgid: Option<i32>,
    stdin_tx: StdMutex<Option<mpsc::Sender<Vec<u8>>>>,
    pending: PendingMap,
    next_id: AtomicU64,
    alive: Arc<AtomicBool>,
    failure: Arc<StdMutex<Option<String>>>,
    timeouts: AtomicU64,
    shutdown_lock: Mutex<()>,
}

impl Channel {
    fn death_error(&self, fallback: &str) -> CoreError {
        let detail = self
            .failure
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        CoreError::Plugin(detail.unwrap_or_else(|| fallback.to_owned()))
    }

    fn close_stdin(&self) {
        if let Ok(mut slot) = self.stdin_tx.lock() {
            slot.take();
        }
    }

    #[cfg(unix)]
    fn kill_group(&self) {
        if let Some(pgid) = self.pgid {
            unsafe {
                libc::killpg(pgid, libc::SIGKILL);
            }
        }
    }

    async fn note_timeout(&self) {
        if self.timeouts.fetch_add(1, Ordering::Relaxed) + 1 >= 3 {
            self.alive.store(false, Ordering::Relaxed);
            #[cfg(unix)]
            self.kill_group();
            if let Ok(mut child) = self.child.try_lock() {
                let _ = child.start_kill();
            } else {
                let mut child = self.child.lock().await;
                let _ = child.start_kill();
            }
        }
    }

    async fn kill_and_reap(&self, deadline: tokio::time::Instant) {
        self.alive.store(false, Ordering::Relaxed);
        self.close_stdin();
        #[cfg(unix)]
        self.kill_group();
        #[cfg(windows)]
        {
            let pid = self.child.lock().await.id();
            if let Some(pid) = pid {
                let mut taskkill = Command::new("taskkill");
                taskkill
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(0x0800_0000);
                let _ = tokio::time::timeout_at(deadline, taskkill.status()).await;
            }
        }
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = tokio::time::timeout_at(deadline, child.wait()).await;
    }
}

fn plugin_error_detail(error: CoreError) -> String {
    match error {
        CoreError::Plugin(message) => message
            .strip_prefix("plugin registry failed: ")
            .unwrap_or(&message)
            .to_owned(),
        other => other.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PythonInterpreter {
    program: PathBuf,
    prefix_args: Vec<String>,
}

pub struct ProcessPlugin {
    provider: bool,
    profile: Option<crate::ChatProfile>,
    hooks_global: bool,
    spec: ProcessPluginSpec,
    python: PythonInterpreter,
    channel: Arc<Channel>,
    tools: Vec<Arc<dyn Tool>>,
    hooks: Vec<Arc<dyn Hook>>,
    prompts: Vec<PromptSection>,
    skills: Vec<SkillSpec>,
    /// The model catalog and when it was read, shared by every handle on this process.
    catalog: Arc<tokio::sync::Mutex<Option<(std::time::Instant, Value)>>>,
}

impl ProcessPlugin {
    /// Start the process and ask it what it provides.
    pub async fn spawn(spec: ProcessPluginSpec) -> CoreResult<Arc<dyn Plugin>> {
        Ok(Self::spawn_handle(spec).await?)
    }

    pub(crate) async fn spawn_handle(spec: ProcessPluginSpec) -> CoreResult<Arc<Self>> {
        let raw_program = spec
            .command
            .first()
            .filter(|program| !program.trim().is_empty())
            .ok_or_else(|| CoreError::Plugin(format!("plugin `{}` has no command", spec.id)))?;
        let python = resolve_python_for_spec(&spec, raw_program)
            .await
            .map_err(|error| {
                CoreError::Plugin(format!(
                    "plugin `{}`: {}",
                    spec.id,
                    plugin_error_detail(error)
                ))
            })?;
        let mut command = Command::new(&python.program);
        command
            .args(&python.prefix_args)
            .args(&spec.command[1..])
            .current_dir(&spec.dir)
            .env("NORI_PLUGIN_ID", &spec.id)
            .env("NORI_PLUGIN_VERSION", &spec.version)
            .env("NORI_PLUGIN_DIR", &spec.dir)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .envs(&spec.env)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console popups or console-close signals.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn()
            .map_err(|error| {
                CoreError::Plugin(format!("plugin `{}` did not start: {error}", spec.id))
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CoreError::Plugin("plugin stdin is missing".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CoreError::Plugin("plugin stdout is missing".into()))?;
        let pending: PendingMap = Arc::new(StdMutex::new(HashMap::new()));
        let reader_pending = pending.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let reader_alive = alive.clone();
        let failure = Arc::new(StdMutex::new(None));
        let reader_failure = failure.clone();
        let reader_plugin_id = spec.id.clone();
        tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match stdout.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) => {
                        let message = format!(
                            "plugin `{}` stdout read failed (protocol requires UTF-8): {error}",
                            reader_plugin_id
                        );
                        *reader_failure
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(message.clone());
                        eprintln!("{message}");
                        break;
                    }
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let value = match serde_json::from_str::<Value>(trimmed) {
                    Ok(value) => value,
                    Err(error) => {
                        eprintln!(
                            "plugin `{}` skipped a non-JSON stdout frame: {error}",
                            reader_plugin_id
                        );
                        continue;
                    }
                };
                let kind = value["type"].as_str().unwrap_or("").to_owned();
                let id = value.get("id").and_then(Value::as_str).map(str::to_owned);
                let has_id = value.get("id").is_some_and(|id| !id.is_null());
                let mut map = lock_map(&reader_pending);
                let key = match id.filter(|id| map.contains_key(id)) {
                    Some(id) => Some(id),
                    None if kind == "describe" => {
                        map.iter().find(|(_, req)| req.describe).map(|(k, _)| k.clone())
                    }
                    None => None,
                };
                if let Some(key) = key {
                    if let Some(req) = map.get(&key) {
                        if req.tx.send(value).is_err() || kind != "output" {
                            map.remove(&key);
                        }
                    }
                } else if kind == "error" && !has_id {
                    eprintln!(
                        "process plugin error without request id: {}",
                        value["message"].as_str().unwrap_or("")
                    );
                }
            }
            reader_alive.store(false, Ordering::Relaxed);
            lock_map(&reader_pending).clear();
        });

        // The writer task owns ChildStdin so a cancelled caller never leaves half a frame in the pipe.
        let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(128);
        let writer_alive = alive.clone();
        let writer_pending = pending.clone();
        let writer_failure = failure.clone();
        let writer_plugin_id = spec.id.clone();
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(line) = stdin_rx.recv().await {
                let written = async {
                    stdin.write_all(&line).await?;
                    stdin.flush().await
                }
                .await;
                if let Err(error) = written {
                    let message = format!("plugin `{writer_plugin_id}` stdin write failed: {error}");
                    *writer_failure
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(message.clone());
                    writer_alive.store(false, Ordering::Relaxed);
                    lock_map(&writer_pending).clear();
                    eprintln!("{message}");
                    break;
                }
            }
            drop(stdin);
        });

        #[cfg(unix)]
        let pgid = child.id().map(|id| id as i32);
        let channel = Arc::new(Channel {
            child: Arc::new(Mutex::new(child)),
            #[cfg(unix)]
            pgid,
            stdin_tx: StdMutex::new(Some(stdin_tx)),
            pending,
            next_id: AtomicU64::new(1),
            alive,
            failure,
            timeouts: AtomicU64::new(0),
            shutdown_lock: Mutex::new(()),
        });

        let described = match tokio::time::timeout(
            HOOK_TIMEOUT,
            request(&channel, json!({ "type": "describe" }), |_| {}),
        )
        .await
        {
            Ok(Ok(described)) => described,
            Ok(Err(error)) => {
                channel
                    .kill_and_reap(tokio::time::Instant::now() + Duration::from_millis(2000))
                    .await;
                return Err(CoreError::Plugin(format!(
                    "plugin `{}` failed to describe itself: {}",
                    spec.id,
                    plugin_error_detail(error)
                )));
            }
            Err(_) => {
                channel
                    .kill_and_reap(tokio::time::Instant::now() + Duration::from_millis(2000))
                    .await;
                return Err(CoreError::Plugin(format!(
                    "plugin `{}` did not describe itself in time",
                    spec.id
                )));
            }
        };
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        for tool in described["tools"].as_array().into_iter().flatten() {
            let Some(name) = tool["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
            else {
                channel
                    .kill_and_reap(tokio::time::Instant::now() + Duration::from_millis(2000))
                    .await;
                return Err(CoreError::Plugin(format!(
                    "plugin `{}` has a tool without a name",
                    spec.id
                )));
            };
            let name = name.to_owned();
            tools.push(Arc::new(ProcessTool {
                name,
                description: tool["description"].as_str().unwrap_or_default().to_owned(),
                parameters: tool["parameters"].clone(),
                channel: channel.clone(),
            }));
        }
        let names: HashSet<String> = described["hooks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let hooks: Vec<Arc<dyn Hook>> = if names.is_empty() {
            Vec::new()
        } else {
            vec![Arc::new(ProcessHook {
                channel: channel.clone(),
                names,
            })]
        };
        let prompts: Vec<PromptSection> = described["prompts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|section| serde_json::from_value(section.clone()).ok())
            .filter(|section: &PromptSection| {
                !section.name.trim().is_empty() && !section.text.trim().is_empty()
            })
            .collect();
        let profile = match described
            .get("profile")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
        {
            Ok(profile) => profile,
            Err(error) => {
                channel
                    .kill_and_reap(tokio::time::Instant::now() + Duration::from_millis(2000))
                    .await;
                return Err(CoreError::Plugin(format!("invalid profile: {error}")));
            }
        };
        let mut skills: Vec<SkillSpec> = Vec::new();
        if let Some(items) = described.get("skills").and_then(Value::as_array) {
            let tool_names: HashSet<&str> = tools.iter().map(|tool| tool.name()).collect();
            for item in items {
                let parsed = serde_json::from_value::<SkillSpec>(item.clone());
                let mut skill = match parsed {
                    Ok(skill) => skill,
                    Err(error) => {
                        channel
                            .kill_and_reap(tokio::time::Instant::now() + Duration::from_millis(2000))
                            .await;
                        return Err(CoreError::Plugin(format!(
                            "plugin `{}` has an invalid skill: {error}",
                            spec.id
                        )));
                    }
                };
                if skill.id.trim().is_empty() {
                    channel
                        .kill_and_reap(tokio::time::Instant::now() + Duration::from_millis(2000))
                        .await;
                    return Err(CoreError::Plugin(format!(
                        "plugin `{}` has a skill without an id",
                        spec.id
                    )));
                }
                skill = skill.for_plugin(&spec.id);
                let original_count = skill.tools.len();
                skill.tools.retain(|name| tool_names.contains(name.as_str()));
                if skill.tools.len() != original_count {
                    eprintln!(
                        "plugin `{}` skill `{}` references unknown tools; ignored",
                        spec.id, skill.id
                    );
                }
                if skill.prompt.trim().is_empty() && skill.tools.is_empty() {
                    continue;
                }
                skills.push(skill);
            }
        }
        Ok(Arc::new(Self {
            provider: described["model_provider"] == true,
            profile,
            hooks_global: described["hooks_global"] == true,
            spec,
            python,
            channel,
            tools,
            hooks,
            prompts,
            skills,
            catalog: Arc::new(tokio::sync::Mutex::new(None)),
        }))
    }

    pub fn is_alive(&self) -> bool {
        self.channel.alive.load(Ordering::Relaxed)
    }

    /// Close stdin so the plugin sees EOF, then kill and reap it if it does not exit in time.
    pub async fn shutdown(&self) {
        let _guard = self.channel.shutdown_lock.lock().await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(4500);
        self.channel.alive.store(false, Ordering::Relaxed);
        self.channel.close_stdin();
        {
            let mut child = self.channel.child.lock().await;
            if matches!(child.try_wait(), Ok(Some(_))) {
                #[cfg(unix)]
                self.channel.kill_group();
                return;
            }
            if tokio::time::timeout(Duration::from_millis(1200), child.wait())
                .await
                .is_ok()
            {
                #[cfg(unix)]
                self.channel.kill_group();
                return;
            }
        }
        self.channel.kill_and_reap(deadline).await;
    }
}

#[async_trait]
impl Plugin for ProcessPlugin {
    fn model_provider(&self) -> Option<Arc<dyn crate::ModelProvider>> {
        if !self.provider {
            return None;
        }
        Some(Arc::new(ProcessProvider {
            spec: self.spec.clone(),
            python: self.python.clone(),
            channel: self.channel.clone(),
            catalog: self.catalog.clone(),
        }))
    }
    fn profile(&self) -> Option<crate::ChatProfile> {
        self.profile.clone()
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: self.spec.id.clone(),
            version: self.spec.version.clone(),
            display_name: self.spec.name.clone(),
            description: self.spec.description.clone(),
            priority: 0,
            hooks_global: self.hooks_global,
        }
    }

    async fn call(&self, method: &str, params: Value) -> CoreResult<Value> {
        let response = short_request(
            &self.channel,
            json!({"type":"call","method":"plugin_api","op":method,"params":params}),
            Duration::from_secs(60),
            &format!("plugin call `{method}` timed out"),
        )
        .await?;
        Ok(response["data"].clone())
    }

    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.tools.clone()
    }

    fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        self.hooks.clone()
    }

    fn prompts(&self) -> Vec<PromptSection> {
        self.prompts.clone()
    }

    fn skills(&self) -> Vec<SkillSpec> {
        self.skills.clone()
    }
}

struct ProcessProvider {
    spec: ProcessPluginSpec,
    python: PythonInterpreter,
    channel: Arc<Channel>,
    /// The provider's catalog and when it was read.
    catalog: Arc<tokio::sync::Mutex<Option<(std::time::Instant, Value)>>>,
}

#[async_trait]
impl crate::ModelProvider for ProcessProvider {
    async fn configure(&self, action: Value) -> CoreResult<Value> {
        let response = short_request(
            &self.channel,
            json!({"type":"call","method":"provider_config","action":action}),
            HOOK_TIMEOUT,
            "服务商请求超时",
        )
        .await?;
        Ok(response["data"].clone())
    }
}

fn stream_failure_detail(
    summary: &str,
    model: &str,
    stderr_tail: &Arc<StdMutex<std::collections::VecDeque<String>>>,
    noise_tail: &Arc<StdMutex<Vec<String>>>,
) -> String {
    let stderr_text = {
        let guard = stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().cloned().collect::<Vec<_>>().join("\n")
    };
    let noise_text = noise_tail.lock().unwrap_or_else(|e| e.into_inner()).join("\n");
    let mut out = format!(
        "{summary}\n\n── 详细信息（模型流子进程诊断）──\n模型标识: {model}\nstderr 尾部（最多保留最后 40 行）:\n{}",
        if stderr_text.trim().is_empty() { "（子进程 stderr 无输出）".into() } else { stderr_text }
    );
    if !noise_text.trim().is_empty() {
        out.push_str(&format!("\nstdout 非协议输出尾部（启动横幅或异常打印）:\n{noise_text}"));
    }
    out
}

impl ProcessProvider {
    async fn cached_catalog(&self) -> Value {
        let mut cached = self.catalog.lock().await;
        let fresh = cached
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < std::time::Duration::from_secs(60));
        if !fresh {
            let asked = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                crate::ModelProvider::configure(self, json!({"op": "catalog"})),
            )
            .await;
            let catalog = match asked {
                Ok(Ok(catalog)) => catalog,
                Ok(Err(_)) => Value::Null,
                Err(_) => {
                    self.channel.note_timeout().await;
                    Value::Null
                }
            };
            *cached = Some((std::time::Instant::now(), catalog));
        }
        cached
            .as_ref()
            .map(|(_, value)| value.clone())
            .unwrap_or(Value::Null)
    }
}

#[async_trait]
impl crate::Model for ProcessProvider {
    async fn stream(&self, request: crate::ModelRequest) -> CoreResult<crate::ModelEventStream> {
        // One cancellable worker per stream: simultaneous activities must not lock the config channel.
        let spec = &self.spec;
        let mut pcmd = Command::new(&self.python.program);
        pcmd.args(&self.python.prefix_args)
            .args(&spec.command[1..])
            .arg("--model-stream")
            .current_dir(&spec.dir)
            .envs(&spec.env)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env("NORI_PLUGIN_ID", &spec.id)
            .env("NORI_PLUGIN_VERSION", &spec.version)
            .env("NORI_PLUGIN_DIR", &spec.dir)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        pcmd.creation_flags(0x0800_0000);
        let mut child = pcmd.spawn()
            .map_err(|e| CoreError::Model(e.to_string()))?;
        // Drain stderr concurrently into a bounded tail buffer: pipe never fills up and blocks the
        // child, and crashes without an error frame still surface their real traceback to the user.
        let stderr_tail: Arc<StdMutex<std::collections::VecDeque<String>>> =
            Arc::new(StdMutex::new(std::collections::VecDeque::new()));
        let noise_tail: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let stderr_reader = child.stderr.take().map(|stderr| {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.len() >= 40 {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            })
        });
        let model_label = request.model.clone().unwrap_or_else(|| "(未指定模型)".into());
        let payload = serde_json::to_vec(&request).map_err(|e| CoreError::Model(e.to_string()))?;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move {
            let read = {
                async {
                    let mut input = child.stdin.take().expect("piped stdin");
                    let written = input.write_all(&payload).await;
                    drop(input);
                    let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
                    if let Err(write_error) = written {
                        let read_error = async {
                            while let Ok(Some(line)) = lines.next_line().await {
                                if let Ok(value) = serde_json::from_str::<Value>(&line)
                                    && let Some(error) = value["error"].as_str()
                                {
                                    return Some(error.to_owned());
                                }
                            }
                            None
                        };
                        if let Ok(Some(message)) =
                            tokio::time::timeout(Duration::from_secs(3), read_error).await
                        {
                            return Err(CoreError::Model(message));
                        }
                        return Err(CoreError::Model(stream_failure_detail(
                            &format!("模型流式子进程管道提前关闭（子进程可能启动后立即退出）: {write_error}"),
                            &model_label,
                            &stderr_tail,
                            &noise_tail,
                        )));
                    }
                    while let Some(line) = lines
                        .next_line()
                        .await
                        .map_err(|e| CoreError::Model(stream_failure_detail(&format!("读取模型流输出失败: {e}"), &model_label, &stderr_tail, &noise_tail)))?
                    {
                        let Ok(value) = serde_json::from_str::<Value>(&line) else {
                            eprintln!("model-stream skipping non-JSON line: {line}");
                            let mut noise = noise_tail.lock().unwrap_or_else(|e| e.into_inner());
                            if noise.len() >= 5 {
                                noise.remove(0);
                            }
                            noise.push(line.chars().take(300).collect());
                            continue;
                        };
                        if let Some(error) = value["error"].as_str() {
                            // Explicit upstream error frame already carries the provider's message; keep verbatim.
                            return Err(CoreError::Model(error.to_owned()));
                        }
                        let event = serde_json::from_value(value)
                            .map_err(|e| CoreError::Model(stream_failure_detail(
                                &format!("模型流协议事件字段格式不符: {e}；事件预览: {}", line.chars().take(600).collect::<String>()),
                                &model_label, &stderr_tail, &noise_tail)))?;
                        let done = matches!(event, crate::ModelEvent::Finished);
                        if tx.send(Ok(event)).await.is_err() || done {
                            return Ok(());
                        }
                    }
                    Err(CoreError::Model(stream_failure_detail(
                        "模型流式子进程提前结束，未发送完成标记或错误帧（进程崩溃、异常退出或被外部杀死）",
                        &model_label, &stderr_tail, &noise_tail,
                    )))
                }
            };
            tokio::select! {
                _=tx.closed()=>(),
                result=read=>if let Err(error)=result {let _=tx.send(Err(error)).await;},
            }
            let _ = child.kill().await;
            if let Some(handle) = stderr_reader {
                let _ = tokio::time::timeout(Duration::from_millis(100), handle).await;
            }
        });
        Ok(rx)
    }

    /// The provider's own catalog says how large each model's window is. It is read at most once a
    /// minute, and a provider that is busy or slow never holds a turn up.
    async fn context_window(&self, model: Option<&str>) -> Option<u64> {
        let model = model?;
        let catalog = self.cached_catalog().await;
        catalog
            .as_array()?
            .iter()
            .find(|entry| entry["id"].as_str() == Some(model))
            .and_then(|entry| entry["context"].as_u64())
            .filter(|window| *window > 0)
    }

    async fn input_modalities(&self, model: Option<&str>) -> Option<Vec<String>> {
        let model = model?;
        let catalog = self.cached_catalog().await;
        let entry = catalog
            .as_array()?
            .iter()
            .find(|entry| entry["id"].as_str() == Some(model))?;
        // Unconfirmed (`input: null`) is genuinely unknown -> `None`, so tools/hydration treat it
        // optimistically rather than as an explicit empty list of allowed modalities.
        let values = entry["modalities"]["input"].as_array()?;
        Some(
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
    }
}

#[derive(Clone)]
struct PythonCandidate {
    program: PathBuf,
    prefix_args: Vec<String>,
}

fn is_windows_apps(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .contains("windowsapps")
}

fn path_python_matches(name: &str, path_env: Option<&OsStr>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Some(path_env) = path_env else {
        return found;
    };
    for dir in std::env::split_paths(path_env) {
        let paths = if cfg!(windows) {
            vec![dir.join(format!("{name}.exe")), dir.join(name)]
        } else {
            vec![dir.join(name)]
        };
        for path in paths {
            if path.is_file() && !is_windows_apps(&path) && !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

fn python_candidates(
    nori_python: Option<&str>,
    path_env: Option<&OsStr>,
    system_root: Option<&OsStr>,
) -> Vec<PythonCandidate> {
    let mut out: Vec<PythonCandidate> = Vec::new();
    let mut push = |program: PathBuf, prefix_args: Vec<String>| {
        if !is_windows_apps(&program)
            && !out
                .iter()
                .any(|c| c.program == program && c.prefix_args == prefix_args)
        {
            out.push(PythonCandidate {
                program,
                prefix_args,
            });
        }
    };
    if let Some(nori) = nori_python.map(str::trim).filter(|s| !s.is_empty()) {
        push(PathBuf::from(nori), Vec::new());
    }
    #[cfg(windows)]
    {
        if let Some(root) = system_root {
            push(PathBuf::from(root).join("py.exe"), vec!["-3".into()]);
        }
        for py in path_python_matches("py", path_env) {
            push(py, vec!["-3".into()]);
        }
    }
    #[cfg(not(windows))]
    let _ = system_root;
    #[cfg(not(windows))]
    for fixed in ["/opt/homebrew/bin/python3", "/usr/local/bin/python3"] {
        push(PathBuf::from(fixed), Vec::new());
    }
    for name in [
        "python3",
        "python3.13",
        "python3.12",
        "python3.11",
        "python3.10",
        "python3.9",
        "python",
    ] {
        for found in path_python_matches(name, path_env) {
            push(found, Vec::new());
        }
    }
    out
}

async fn probe_python(candidate: &PythonCandidate) -> Option<(u32, u32)> {
    let mut command = Command::new(&candidate.program);
    command
        .args(&candidate.prefix_args)
        .arg("-c")
        .arg("import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let child = command.spawn().ok()?;
    let output = tokio::time::timeout(Duration::from_millis(1500), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.trim().split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    Some((major, minor))
}

async fn resolve_python_from_candidates(
    candidates: &[PythonCandidate],
) -> CoreResult<PythonInterpreter> {
    let mut fallback: Option<PythonInterpreter> = None;
    for candidate in candidates {
        if is_windows_apps(&candidate.program) {
            continue;
        }
        let Some((major, minor)) = probe_python(candidate).await else {
            continue;
        };
        let interpreter = PythonInterpreter {
            program: candidate.program.clone(),
            prefix_args: candidate.prefix_args.clone(),
        };
        if major > 3 || (major == 3 && minor >= 11) {
            return Ok(interpreter);
        }
        if fallback.is_none() && major == 3 && minor >= 9 {
            fallback = Some(interpreter);
        }
    }
    fallback.ok_or_else(|| {
        CoreError::Plugin(
            "未检测到可用的 Python 运行环境（需要 Python >= 3.9，推荐 3.11+），插件无法启动。请前往 https://www.python.org/downloads/ 安装 Python 后点击“重新检测”，或设置环境变量 NORI_PYTHON 指向 Python 可执行文件路径"
                .into(),
        )
    })
}

fn is_python_program_name(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "py"
        || stem == "python"
        || stem == "python3"
        || stem
            .strip_prefix("python3.")
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

async fn resolve_python_for_spec(
    spec: &ProcessPluginSpec,
    program: &str,
) -> CoreResult<PythonInterpreter> {
    if program.contains('/') || program.contains('\\') {
        return Ok(PythonInterpreter {
            program: spec.dir.join(program),
            prefix_args: Vec::new(),
        });
    }
    if !is_python_program_name(program) {
        return Ok(PythonInterpreter {
            program: PathBuf::from(program),
            prefix_args: Vec::new(),
        });
    }
    let nori_python = spec
        .env
        .get("NORI_PYTHON")
        .cloned()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("NORI_PYTHON").ok().filter(|v| !v.trim().is_empty()));
    let path_env = spec
        .env
        .get("PATH")
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"));
    let key = format!(
        "{program}|{}|{}",
        nori_python.as_deref().unwrap_or(""),
        path_env
            .as_deref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    struct FailedResolution {
        failed_at: Instant,
        existence: Vec<(PathBuf, bool)>,
        error: String,
    }

    static CACHE: OnceLock<StdMutex<HashMap<String, PythonInterpreter>>> = OnceLock::new();
    static FAIL_CACHE: OnceLock<StdMutex<HashMap<String, FailedResolution>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| StdMutex::new(HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(hit) = map.get(&key).cloned()
    {
        return Ok(hit);
    }
    let candidates = python_candidates(
        nori_python.as_deref(),
        path_env.as_deref(),
        std::env::var_os("SystemRoot").as_deref(),
    );
    let existence: Vec<(PathBuf, bool)> = candidates
        .iter()
        .map(|candidate| (candidate.program.clone(), candidate.program.is_file()))
        .collect();
    let fail_cache = FAIL_CACHE.get_or_init(|| StdMutex::new(HashMap::new()));
    if let Ok(map) = fail_cache.lock()
        && let Some(failed) = map.get(&key)
        && failed.failed_at.elapsed() < Duration::from_secs(12)
        && failed.existence == existence
    {
        return Err(CoreError::Plugin(failed.error.clone()));
    }
    match resolve_python_from_candidates(&candidates).await {
        Ok(resolved) => {
            if let Ok(mut map) = cache.lock() {
                map.insert(key.clone(), resolved.clone());
            }
            if let Ok(mut map) = fail_cache.lock() {
                map.remove(&key);
            }
            Ok(resolved)
        }
        Err(error) => {
            let message = match error {
                CoreError::Plugin(message) => message,
                other => other.to_string(),
            };
            if let Ok(mut map) = fail_cache.lock() {
                map.insert(
                    key,
                    FailedResolution {
                        failed_at: Instant::now(),
                        existence,
                        error: message.clone(),
                    },
                );
            }
            Err(CoreError::Plugin(message))
        }
    }
}

struct PendingCleanup(PendingMap, String);

impl Drop for PendingCleanup {
    fn drop(&mut self) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(&self.1);
        }
    }
}

/// Queue a full frame on the writer task and wait for the reply with the same id. Replies are
/// routed by id, and dropping this future only removes the waiter, never a half-written line.
async fn request(
    channel: &Channel,
    mut message: Value,
    mut on_output: impl FnMut(String),
) -> CoreResult<Value> {
    if !channel.alive.load(Ordering::Relaxed) {
        return Err(channel.death_error("the plugin process exited"));
    }
    let id = channel.next_id.fetch_add(1, Ordering::Relaxed).to_string();
    message["id"] = Value::String(id.clone());
    let describe = message["type"].as_str() == Some("describe");
    let (tx, mut rx) = mpsc::unbounded_channel();
    lock_map(&channel.pending).insert(id.clone(), PendingRequest { tx, describe });
    let _cleanup = PendingCleanup(channel.pending.clone(), id);

    let mut line =
        serde_json::to_vec(&message).map_err(|error| CoreError::Plugin(error.to_string()))?;
    line.push(b'\n');
    {
        let sender = channel
            .stdin_tx
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let Some(sender) = sender else {
            channel.alive.store(false, Ordering::Relaxed);
            return Err(CoreError::Plugin("plugin is not accepting input".into()));
        };
        let sent = sender.send(line).await;
        drop(sender);
        if sent.is_err() {
            channel.alive.store(false, Ordering::Relaxed);
            return Err(CoreError::Plugin(
                "plugin is not accepting input: input channel closed".into(),
            ));
        }
    }
    while let Some(value) = rx.recv().await {
        match value["type"].as_str() {
            Some("describe") => return Ok(value),
            Some("output") => {
                if let Some(chunk) = value["chunk"].as_str() {
                    on_output(chunk.to_owned());
                }
            }
            Some("result") => return Ok(value),
            Some("error") => {
                return Err(CoreError::Plugin(
                    value["message"]
                        .as_str()
                        .unwrap_or("the plugin reported an error")
                        .to_owned(),
                ));
            }
            _ => {}
        }
    }
    channel.alive.store(false, Ordering::Relaxed);
    Err(channel.death_error("the plugin process exited"))
}

async fn short_request(
    channel: &Channel,
    message: Value,
    duration: Duration,
    timeout_message: &str,
) -> CoreResult<Value> {
    match tokio::time::timeout(duration, request(channel, message, |_| {})).await {
        Ok(result) => {
            channel.timeouts.store(0, Ordering::Relaxed);
            result
        }
        Err(_) => {
            channel.note_timeout().await;
            Err(CoreError::Plugin(timeout_message.to_owned()))
        }
    }
}

struct ProcessTool {
    name: String,
    description: String,
    parameters: Value,
    channel: Arc<Channel>,
}

#[async_trait]
impl Tool for ProcessTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> Value {
        self.parameters.clone()
    }

    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let message = json!({
            "type": "call",
            "method": "tool",
            "name": self.name,
            "arguments": arguments,
            "context": {
                "session_id": context.session_id.to_string(),
                "workspace": context.workspace,
                "session_dir": context.session_dir,
                "call_id": context.call_id,
            }
        });
        let events = context.events.clone();
        let session_id: SessionId = context.session_id.clone();
        let call_id = context.call_id.clone();
        let cancellation = context.cancellation.clone();
        let channel = self.channel.clone();
        let result = tokio::select! {
            // Cancel in place: dropping `request` runs PendingCleanup and drops the `events` sender
            // clone immediately. Spawning this task would detach it on cancel and leak the sender
            // (and late ToolOutput events) until the plugin eventually answers.
            _ = cancellation.cancelled() => return Err(CoreError::Cancelled),
            result = request(&channel, message, |chunk| {
                let _ = events.send(AgentEvent::ToolOutput {
                    session_id: session_id.clone(),
                    call_id: call_id.clone(),
                    chunk,
                });
            }) => result?,
        };
        Ok(ToolResult {
            context_reason: None,
            content: result["content"].as_str().unwrap_or_default().to_owned(),
            is_error: result["is_error"].as_bool().unwrap_or(false),
            insert: serde_json::from_value(result["insert"].clone()).unwrap_or_default(),
        })
    }
}

struct ProcessHook {
    channel: Arc<Channel>,
    names: HashSet<String>,
}

#[async_trait]
impl Hook for ProcessHook {
    async fn on_event(&self, event: &mut Event, ctx: &mut EventContext) -> CoreResult<()> {
        let name = event.name();
        if !self.names.contains(name) {
            return Ok(());
        }
        let message = json!({
            "type": "call",
            "method": "hook",
            "hook": name,
            "payload": {
                "event": event,
                "session": {
                    "session_id": ctx.session_id,
                    "workspace": ctx.workspace,
                    "session_dir": ctx.session_dir,
                },
            },
        });
        let result = short_request(
            &self.channel,
            message,
            HOOK_TIMEOUT,
            &format!("plugin handler of `{name}` timed out"),
        )
        .await?;
        let data = result["data"].clone();
        apply_reply(event, ctx, &data);
        Ok(())
    }
}

/// What a plugin's answer changes. Unknown or absent fields change nothing.
fn apply_reply(event: &mut Event, ctx: &mut EventContext, data: &Value) {
    match event {
        Event::TurnStarted { text, .. } => {
            if let Some(changed) = data["text"].as_str() {
                *text = changed.to_owned();
            }
        }
        Event::BeforeModel { request, .. } => {
            if let Some(system) = data["system"].as_str() {
                request.system = system.to_owned();
            }
            if let Ok(items) = serde_json::from_value(data["items"].clone()) {
                request.items = items;
            }
            if let Ok(tools) = serde_json::from_value(data["tools"].clone()) {
                request.tools = tools;
            }
        }
        Event::BeforeTool { call, .. } => match data["decision"].as_str() {
            Some("block") => ctx.block_tool(
                data["reason"]
                    .as_str()
                    .unwrap_or("blocked by a plugin")
                    .to_owned(),
            ),
            Some("rewrite") => {
                if let Ok(rewritten) = serde_json::from_value(data["call"].clone()) {
                    *call = rewritten;
                }
            }
            _ => {}
        },
        Event::AfterTool { result, .. } => {
            if let Some(content) = data["content"].as_str() {
                result.content = content.to_owned();
            }
            if let Some(is_error) = data["is_error"].as_bool() {
                result.is_error = is_error;
            }
        }
        _ => {}
    }
    // Any handler may add to the context: `{"insert": {"source": "...", "items": [{role, content}]}}`.
    let insert = &data["insert"];
    if let Ok(items) = serde_json::from_value::<Vec<ContextItem>>(insert["items"].clone())
        && !items.is_empty()
    {
        let source = insert["source"]
            .as_str()
            .filter(|source| !source.trim().is_empty())
            .unwrap_or("plugin");
        ctx.insert_context(source, items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn windows_apps_candidates_are_excluded_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let apps = tmp.path().join("Microsoft").join("WiNdOwSaPpS");
        let normal = tmp.path().join("Python312");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(&normal).unwrap();
        for dir in [&apps, &normal] {
            std::fs::write(dir.join("python3"), b"#!/bin/sh\n").unwrap();
            #[cfg(windows)]
            std::fs::write(dir.join("python3.exe"), b"MZ").unwrap();
        }
        let path_env = std::env::join_paths([apps.clone(), normal.clone()]).unwrap();
        let candidates = python_candidates(None, Some(&path_env), None);
        let in_tmp: Vec<_> = candidates
            .iter()
            .filter(|c| c.program.starts_with(tmp.path()))
            .collect();
        assert_eq!(in_tmp.len(), 1);
        assert_eq!(in_tmp[0].program.parent(), Some(normal.as_path()));
        assert!(is_windows_apps(&apps.join("python3")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_skips_exit1_stub_and_prefers_311_over_39() {
        let tmp = tempfile::tempdir().unwrap();
        let stub = tmp.path().join("stub-python3");
        let py310 = tmp.path().join("py310");
        let py311 = tmp.path().join("py311");
        write_script(&stub, "#!/bin/sh\nexit 1\n");
        write_script(&py310, "#!/bin/sh\nprintf '3.10\\n'\n");
        write_script(&py311, "#!/bin/sh\nprintf '3.11\\n'\n");
        let candidate = |path: &Path, prefix: &[&str]| PythonCandidate {
            program: path.to_path_buf(),
            prefix_args: prefix.iter().map(|s| s.to_string()).collect(),
        };

        let fallback = resolve_python_from_candidates(&[
            candidate(&stub, &[]),
            candidate(&py310, &["-3"]),
        ])
        .await
        .unwrap();
        assert_eq!(fallback.program, py310);
        assert_eq!(fallback.prefix_args, vec!["-3".to_string()]);

        let preferred =
            resolve_python_from_candidates(&[candidate(&py310, &[]), candidate(&py311, &[])])
                .await
                .unwrap();
        assert_eq!(preferred.program, py311);

        let err = resolve_python_from_candidates(&[candidate(&stub, &[])])
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("3.9") && err.contains("NORI_PYTHON"), "{err}");

        let path_env = std::env::var_os("PATH");
        let mut real = None;
        for name in ["python3", "python"] {
            for path in path_python_matches(name, path_env.as_deref()) {
                let cand = candidate(&path, &[]);
                if probe_python(&cand).await.is_some() {
                    real = Some(cand);
                    break;
                }
            }
            if real.is_some() {
                break;
            }
        }
        if let Some(real) = real {
            let resolved =
                resolve_python_from_candidates(&[candidate(&stub, &[]), real.clone()])
                    .await
                    .unwrap();
            assert_eq!(resolved.program, real.program);
        }
    }

    #[cfg(unix)]
    async fn spawn_script_plugin(body: &str) -> (Arc<ProcessPlugin>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.py"), body).unwrap();
        let spec = ProcessPluginSpec {
            id: "unit-test".into(),
            name: "Unit".into(),
            version: "0.1.0".into(),
            description: String::new(),
            dir: dir.path().to_path_buf(),
            command: vec!["python3".into(), "plugin.py".into()],
            env: BTreeMap::new(),
        };
        let plugin = ProcessPlugin::spawn_handle(spec).await.unwrap();
        (plugin, dir)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn three_consecutive_short_timeouts_kill_child_and_success_resets() {
        let (plugin, _dir_guard) = spawn_script_plugin(
            r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        print(json.dumps({"type": "describe", "tools": [], "hooks": [], "model_provider": True}), flush=True)
    elif msg.get("method") == "provider_config" and msg.get("action", {}).get("op") == "ping":
        print(json.dumps({"type": "result", "id": msg["id"], "data": {"ok": True}}), flush=True)
"#,
        )
        .await;
        let short = |action: Value| json!({"type": "call", "method": "provider_config", "action": action});
        for _ in 0..2 {
            let res = short_request(
                &plugin.channel,
                short(json!({"op": "hang"})),
                Duration::from_millis(80),
                "timeout",
            )
            .await;
            assert!(res.is_err());
            assert!(plugin.is_alive());
        }
        short_request(
            &plugin.channel,
            short(json!({"op": "ping"})),
            Duration::from_millis(2000),
            "timeout",
        )
        .await
        .unwrap();
        assert_eq!(plugin.channel.timeouts.load(Ordering::Relaxed), 0);
        assert!(plugin.is_alive());

        for i in 0..3 {
            let _ = short_request(
                &plugin.channel,
                short(json!({"op": "hang"})),
                Duration::from_millis(80),
                "timeout",
            )
            .await;
            if i < 2 {
                assert!(plugin.is_alive());
            }
        }
        assert!(!plugin.is_alive());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if matches!(plugin.channel.child.lock().await.try_wait(), Ok(Some(_))) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("child should be killed after consecutive timeouts");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn null_and_missing_id_error_frames_do_not_drain_pending() {
        let (plugin, _dir) = spawn_script_plugin(
            r#"
import json, sys, time
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        print(json.dumps({"type": "describe", "tools": [], "hooks": []}), flush=True)
    elif msg.get("method") == "plugin_api":
        print(json.dumps({"type": "error", "id": None, "message": "null-id noise"}), flush=True)
        print(json.dumps({"type": "error", "message": "no-id noise"}), flush=True)
        print(json.dumps({"type": "error", "id": "999999", "message": "stale-id noise"}), flush=True)
        print(json.dumps({"type": "result", "id": msg["id"], "data": {"tag": msg["params"]["tag"]}}), flush=True)
"#,
        )
        .await;
        let futures = (0..6).map(|i| {
            let channel = &plugin.channel;
            async move {
                let value = request(
                    channel,
                    json!({"type": "call", "method": "plugin_api", "op": "echo", "params": {"tag": i}}),
                    |_| {},
                )
                .await
                .unwrap();
                assert_eq!(value["data"]["tag"], i);
            }
        });
        futures_util::future::join_all(futures).await;
        assert!(lock_map(&plugin.channel.pending).is_empty());
        assert!(plugin.is_alive());
        plugin.shutdown().await;
        assert!(!plugin.is_alive());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn non_utf8_stdout_reports_decode_error_with_plugin_id_not_generic_exit() {
        let (plugin, _dir) = spawn_script_plugin(
            r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.buffer.write((json.dumps({"type": "describe", "tools": [], "hooks": []}) + "\n").encode("utf-8"))
        sys.stdout.buffer.flush()
    else:
        sys.stdout.buffer.write(b"\xff\xfe\n")
        sys.stdout.buffer.flush()
"#,
        )
        .await;
        let err = short_request(
            &plugin.channel,
            json!({"type":"call","method":"plugin_api","op":"ping","params":{}}),
            Duration::from_secs(2),
            "timeout",
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("unit-test") && err.contains("stdout read failed"), "{err}");
        assert!(!err.contains("the plugin process exited"), "must surface decode cause instead of generic exit: {err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn non_json_stdout_frames_are_skipped_without_killing_plugin() {
        let (plugin, _dir) = spawn_script_plugin(
            r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        print("DEBUG not-json banner line", flush=True)
        print(json.dumps({"type": "describe", "tools": [], "hooks": []}), flush=True)
    else:
        print("still logging plain text to stdout", flush=True)
        print(json.dumps({"type": "result", "id": msg["id"], "data": {"ok": True}}), flush=True)
"#,
        )
        .await;
        let res = short_request(
            &plugin.channel,
            json!({"type":"call","method":"plugin_api","op":"ping","params":{}}),
            Duration::from_secs(2),
            "timeout",
        )
        .await
        .unwrap();
        assert_eq!(res["data"]["ok"], json!(true));
        assert!(plugin.is_alive());
    }
}
