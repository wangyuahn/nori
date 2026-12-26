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
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc},
};

use crate::{
    AgentEvent, ContextItem, CoreError, CoreResult, Event, EventContext, Hook, Plugin,
    PluginManifest, PromptSection, SessionId, Tool, ToolContext, ToolResult,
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
    // Tools, hooks and outstanding requests share this channel. A registry reload
    // must not close the pipe while a turn still owns an old hook.
    _child: Child,
    stdin: Mutex<ChildStdin>,
    pending: PendingMap,
    next_id: AtomicU64,
    alive: Arc<AtomicBool>,
}

pub struct ProcessPlugin {
    provider: bool,
    profile: Option<crate::ChatProfile>,
    hooks_global: bool,
    spec: ProcessPluginSpec,
    channel: Arc<Channel>,
    tools: Vec<Arc<dyn Tool>>,
    hooks: Vec<Arc<dyn Hook>>,
    prompts: Vec<PromptSection>,
    /// The model catalog and when it was read, shared by every handle on this process.
    catalog: Arc<tokio::sync::Mutex<Option<(std::time::Instant, Value)>>>,
}

impl ProcessPlugin {
    /// Start the process and ask it what it provides.
    pub async fn spawn(spec: ProcessPluginSpec) -> CoreResult<Arc<dyn Plugin>> {
        Ok(Self::spawn_handle(spec).await?)
    }

    pub(crate) async fn spawn_handle(spec: ProcessPluginSpec) -> CoreResult<Arc<Self>> {
        let program = spec
            .command
            .first()
            .filter(|program| !program.trim().is_empty())
            .ok_or_else(|| CoreError::Plugin(format!("plugin `{}` has no command", spec.id)))?;
        let program = resolve_program(&spec.dir, program);
        let mut command = Command::new(program);
        command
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
        tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match stdout.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                let kind = value["type"].as_str().unwrap_or("").to_owned();
                let id = value["id"].as_str().map(str::to_owned);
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
                } else if kind == "error" && value.get("id").is_none() {
                    // An error without a request id is a plugin-level failure.
                    for (_, req) in map.drain() {
                        let _ = req.tx.send(value.clone());
                    }
                }
            }
            reader_alive.store(false, Ordering::Relaxed);
            lock_map(&reader_pending).clear();
        });
        let channel = Arc::new(Channel {
            _child: child,
            stdin: Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
            alive,
        });

        let described = tokio::time::timeout(
            HOOK_TIMEOUT,
            request(&channel, json!({ "type": "describe" }), |_| {}),
        )
        .await
        .map_err(|_| {
            CoreError::Plugin(format!(
                "plugin `{}` did not describe itself in time",
                spec.id
            ))
        })?
        .map_err(|error| {
            CoreError::Plugin(format!(
                "plugin `{}` failed to describe itself: {error}",
                spec.id
            ))
        })?;
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        for tool in described["tools"].as_array().into_iter().flatten() {
            let name = tool["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| {
                    CoreError::Plugin(format!("plugin `{}` has a tool without a name", spec.id))
                })?
                .to_owned();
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
        Ok(Arc::new(Self {
            provider: described["model_provider"] == true,
            profile: described
                .get("profile")
                .map(|value| serde_json::from_value(value.clone()))
                .transpose()
                .map_err(|e| CoreError::Plugin(format!("invalid profile: {e}")))?,
            hooks_global: described["hooks_global"] == true,
            spec,
            channel,
            tools,
            hooks,
            prompts,
            catalog: Arc::new(tokio::sync::Mutex::new(None)),
        }))
    }

    pub fn is_alive(&self) -> bool {
        self.channel.alive.load(Ordering::Relaxed)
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
        let response = tokio::time::timeout(
            Duration::from_secs(60),
            request(
                &self.channel,
                json!({"type":"call","method":"plugin_api","op":method,"params":params}),
                |_| {},
            ),
        )
        .await
        .map_err(|_| CoreError::Plugin(format!("plugin call `{method}` timed out")))??;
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
}

struct ProcessProvider {
    spec: ProcessPluginSpec,
    channel: Arc<Channel>,
    /// The provider's catalog and when it was read.
    catalog: Arc<tokio::sync::Mutex<Option<(std::time::Instant, Value)>>>,
}

#[async_trait]
impl crate::ModelProvider for ProcessProvider {
    async fn configure(&self, action: Value) -> CoreResult<Value> {
        let response = tokio::time::timeout(
            HOOK_TIMEOUT,
            request(
                &self.channel,
                json!({"type":"call","method":"provider_config","action":action}),
                |_| {},
            ),
        )
        .await
        .map_err(|_| CoreError::Plugin("服务商请求超时".into()))??;
        Ok(response["data"].clone())
    }
}

#[async_trait]
impl crate::Model for ProcessProvider {
    async fn stream(&self, request: crate::ModelRequest) -> CoreResult<crate::ModelEventStream> {
        // One cancellable worker per stream: simultaneous activities must not lock the config channel.
        let spec = &self.spec;
        let mut pcmd = Command::new(resolve_program(&spec.dir, &spec.command[0]));
        pcmd.args(&spec.command[1..])
            .arg("--model-stream")
            .current_dir(&spec.dir)
            .envs(&spec.env)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env("NORI_PLUGIN_ID", &spec.id)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        #[cfg(windows)]
        pcmd.creation_flags(0x0800_0000);
        let mut child = pcmd.spawn()
            .map_err(|e| CoreError::Model(e.to_string()))?;
        let payload = serde_json::to_vec(&request).map_err(|e| CoreError::Model(e.to_string()))?;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move {
            let read = async {
                let mut input = child.stdin.take().expect("piped stdin");
                input
                    .write_all(&payload)
                    .await
                    .map_err(|e| CoreError::Model(e.to_string()))?;
                drop(input);
                let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
                while let Some(line) = lines
                    .next_line()
                    .await
                    .map_err(|e| CoreError::Model(e.to_string()))?
                {
                    let value: Value =
                        serde_json::from_str(&line).map_err(|e| CoreError::Model(e.to_string()))?;
                    if let Some(error) = value["error"].as_str() {
                        return Err(CoreError::Model(error.to_owned()));
                    }
                    let event = serde_json::from_value(value)
                        .map_err(|e| CoreError::Model(e.to_string()))?;
                    let done = matches!(event, crate::ModelEvent::Finished);
                    if tx.send(Ok(event)).await.is_err() || done {
                        return Ok(());
                    }
                }
                Err(CoreError::Model("模型服务商意外结束".into()))
            };
            tokio::select! {
                _=tx.closed()=>(),
                result=read=>if let Err(error)=result {let _=tx.send(Err(error)).await;},
            }
            let _ = child.kill().await;
        });
        Ok(rx)
    }

    /// The provider's own catalog says how large each model's window is. It is read at most once a
    /// minute, and a provider that is busy or slow never holds a turn up.
    async fn context_window(&self, model: Option<&str>) -> Option<u64> {
        let model = model?;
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
                _ => Value::Null,
            };
            *cached = Some((std::time::Instant::now(), catalog));
        }
        let (_, catalog) = cached.as_ref()?;
        catalog
            .as_array()?
            .iter()
            .find(|entry| entry["id"].as_str() == Some(model))
            .and_then(|entry| entry["context"].as_u64())
            .filter(|window| *window > 0)
    }
}

fn command_on_path(name: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| {
        dir.join(name).is_file() || (cfg!(windows) && dir.join(format!("{name}.exe")).is_file())
    })
}

/// Resolves a plugin entry program. Windows' official Python often installs `python` without a
/// `python3` alias on PATH; fall back to `python` rather than failing to launch every plugin.
fn resolve_program(dir: &Path, program: &str) -> PathBuf {
    if program.contains('/') || program.contains('\\') {
        return dir.join(program);
    }
    if program == "python3" && !command_on_path("python3") && command_on_path("python") {
        return PathBuf::from("python");
    }
    PathBuf::from(program)
}

struct PendingCleanup(PendingMap, String);

impl Drop for PendingCleanup {
    fn drop(&mut self) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(&self.1);
        }
    }
}

/// Send one request and wait for the reply with the same id. Writing takes the stdin lock only for
/// the write itself and replies are routed by id to each caller, so an in-flight tool never blocks
/// concurrent hooks, plugin calls or other tools on the same process.
async fn request(
    channel: &Channel,
    mut message: Value,
    mut on_output: impl FnMut(String),
) -> CoreResult<Value> {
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
        let mut stdin = channel.stdin.lock().await;
        stdin
            .write_all(&line)
            .await
            .map_err(|error| { channel.alive.store(false, Ordering::Relaxed); CoreError::Plugin(format!("plugin is not accepting input: {error}")) })?;
        stdin
            .flush()
            .await
            .map_err(|error| { channel.alive.store(false, Ordering::Relaxed); CoreError::Plugin(format!("plugin is not accepting input: {error}")) })?;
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
    Err(CoreError::Plugin("the plugin process exited".into()))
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
        let result = tokio::time::timeout(HOOK_TIMEOUT, request(&self.channel, message, |_| {}))
            .await
            .map_err(|_| CoreError::Plugin(format!("plugin handler of `{name}` timed out")))??;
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
