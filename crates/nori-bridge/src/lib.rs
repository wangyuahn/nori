//! The local HTTP API the UI talks to: sessions, turns with live events, the context file, and the
//! plugin packages. It holds no logic of its own; it wires [`nori_core`] to [`nori_pkg`].

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    convert::Infallible,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Path as UrlPath, Query, Request, State, rejection::QueryRejection},
    http::StatusCode,
    response::{
        IntoResponse, Response,
        sse::{Event, Sse},
    },
    routing::{any, get, post},
};
use nori_core::{
    Agent, AgentBuilder, AgentEvent, ContextEdit, ContextItem, CoreResult, FileContextStore, JsonSessionStore,
    Model, OpenAiCompatible, PluginHost, ProcessPluginSpec, Session, SessionId, SessionMetaPatch,
    SkillInfo, SkillOrigin, UnavailableModel, parse_transcript,
};
use nori_pkg::{Installed, Manifest, PackageManager, Source};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{StreamExt, wrappers::BroadcastStream};
use tokio_util::sync::CancellationToken;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Clone)]
pub struct BridgeConfig {
    /// Holds `sessions/` and the package manager's own directories.
    pub root: PathBuf,
    /// Working directory of new sessions.
    pub workspace: PathBuf,
    /// Directory of the built UI.
    pub static_dir: Option<PathBuf>,
    pub port: u16,
    pub model: Option<OpenAiCompatible>,
    /// Rust plugins compiled into the application. None is known to the bridge itself.
    pub extensions: Vec<Arc<dyn BridgeExtension>>,
}

/// A Rust plugin compiled into the application. It can add tools and hooks to the agent, add API
/// routes of its own, and see every event of every turn. Each method has a default that does
/// nothing, so an extension implements only what it needs.
pub trait BridgeExtension: Send + Sync + 'static {
    fn id(&self) -> &str;
    /// Add tools, hooks, a prompt or a configuration to the agent before it is built.
    fn agent(&self, builder: AgentBuilder) -> CoreResult<AgentBuilder> {
        Ok(builder)
    }
    /// Add API routes. Their state is the bridge itself, which exposes the agent, the plugin host
    /// and the package manager.
    fn routes(&self, router: Router<Shared>) -> Router<Shared> {
        router
    }
    /// The application is up and the state is ready to be used.
    fn on_start(&self, _state: &Shared) {}
    /// Every event of every turn, as it happens. Runs on the task that delivers the event, so it
    /// must not block.
    fn on_event(&self, _event: &AgentEvent) {}
}

/// What `build` can fail with.
pub type BuildError = Box<dyn std::error::Error + Send + Sync>;

pub struct Inner {
    profile_lock: Mutex<()>,
    plugin_sync: Mutex<()>,
    bound_port: AtomicU16,
    initial_ready: tokio::sync::watch::Sender<bool>,
    config: BridgeConfig,
    agent: Agent,
    plugins: PluginHost,
    packages: PackageManager,
    sessions: Mutex<HashMap<SessionId, broadcast::Sender<AgentEvent>>>,
    /// The events of the turn that is running in each session, so a stream that opens late still
    /// sees the turn from its start.
    history: Mutex<HashMap<SessionId, VecDeque<AgentEvent>>>,
    turns: Mutex<HashMap<SessionId, CancellationToken>>,
    plugin_events: broadcast::Sender<PluginEvent>,
    plugin_errors: Mutex<BTreeMap<String, String>>,
    watchdog_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    extensions: Vec<Arc<dyn BridgeExtension>>,
}

pub type Shared = Arc<Inner>;

impl Inner {
    /// The agent: sessions, turns, the context file, tools and hooks.
    pub fn agent(&self) -> &Agent {
        &self.agent
    }
    /// The process plugins that are running.
    pub fn plugins(&self) -> &PluginHost {
        &self.plugins
    }
    /// The package manager.
    pub fn packages(&self) -> &PackageManager {
        &self.packages
    }
    /// The port the HTTP server actually bound (equals `config.port` when non-zero).
    pub fn port(&self) -> u16 {
        self.bound_port.load(Ordering::Relaxed)
    }
}

/// Events kept per running turn for streams that open after the turn started.
const HISTORY_LIMIT: usize = 8192;

/// Record an event for SSE replay, merging adjacent streaming chunks of the same kind into one
/// entry. A long model round can emit tens of thousands of `reasoning_delta` tokens; storing each
/// token separately filled the whole history and replayed thousands of tiny updates on every reconnect.
fn push_history(entries: &mut VecDeque<AgentEvent>, event: AgentEvent) {
    if let Some(last) = entries.back_mut() {
        match (last, &event) {
            (
                AgentEvent::TextDelta { session_id: prev_sid, text: prev },
                AgentEvent::TextDelta { session_id, text },
            ) if prev_sid == session_id => {
                prev.push_str(text);
                return;
            }
            (
                AgentEvent::ReasoningDelta { session_id: prev_sid, text: prev },
                AgentEvent::ReasoningDelta { session_id, text },
            ) if prev_sid == session_id => {
                prev.push_str(text);
                return;
            }
            (
                AgentEvent::ToolOutput { call_id: prev_id, chunk: prev_chunk, .. },
                AgentEvent::ToolOutput { call_id, chunk, .. },
            ) if prev_id == call_id => {
                prev_chunk.push_str(chunk);
                return;
            }
            _ => {}
        }
    }
    while entries.len() >= HISTORY_LIMIT {
        entries.pop_front();
    }
    entries.push_back(event);
}

#[derive(Clone, Debug, Serialize)]
pub struct PluginEvent {
    pub changes: Vec<nori_pkg::Change>,
}

/// Every failed request answers with `{"error": "what went wrong", "kind": "what kind of failure"}`
/// and a status that says what the caller can do about it.
#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    kind: &'static str,
    message: String,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": self.message, "kind": self.kind })),
        )
            .into_response()
    }
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            kind: "bad_request",
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            kind: "not_found",
            message: message.into(),
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            kind: "conflict",
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            kind: "internal",
            message: message.into(),
        }
    }
}

impl From<nori_core::CoreError> for ApiError {
    fn from(error: nori_core::CoreError) -> Self {
        use nori_core::CoreError;
        match &error {
            CoreError::InvalidSessionId => ApiError::not_found("session not found"),
            CoreError::Invalid(_) => ApiError::bad_request(error.to_string()),
            CoreError::Busy(_) | CoreError::Cancelled => ApiError::conflict(error.to_string()),
            _ => ApiError::internal(error.to_string()),
        }
    }
}

impl From<nori_pkg::PkgError> for ApiError {
    fn from(error: nori_pkg::PkgError) -> Self {
        match &error {
            nori_pkg::PkgError::NotInstalled(_) => ApiError::not_found(error.to_string()),
            nori_pkg::PkgError::Io { .. } => ApiError::internal(error.to_string()),
            _ => ApiError::bad_request(error.to_string()),
        }
    }
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message)
}

/// A JSON body. A body that is missing or malformed is answered with the same JSON error shape as
/// everything else, not with axum's plain text.
struct ApiJson<T>(T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(ApiError::bad_request(rejection.body_text())),
        }
    }
}

fn parse_id(id: &str) -> Result<SessionId, ApiError> {
    id.parse()
        .map_err(|_| ApiError::bad_request("invalid session id"))
}

pub async fn build(config: BridgeConfig) -> Result<Shared, BuildError> {
    build_state(config, true).await
}

async fn build_state(config: BridgeConfig, sync_now: bool) -> Result<Shared, BuildError> {
    let port = config.port;
    let sessions = config.root.join("sessions");
    tokio::fs::create_dir_all(&sessions)
        .await
        .map_err(|error| nori_pkg::PkgError::Io {
            path: sessions.clone(),
            error: error.to_string(),
        })?;
    let model: Arc<dyn Model> = match config.model.clone() {
        Some(model) => Arc::new(model),
        None => Arc::new(UnavailableModel(
            "no model is configured; set NORI_API_BASE, NORI_API_KEY and NORI_MODEL".into(),
        )),
    };
    let mut builder = Agent::builder(
        model,
        Arc::new(FileContextStore::new(&sessions)),
        Arc::new(JsonSessionStore::new(&sessions)),
    )
    .local_skills_dir(config.root.join("skills"));
    for extension in &config.extensions {
        builder = extension.agent(builder)?;
    }
    let agent = builder.build();
    match tokio::fs::read(config.root.join("settings.json")).await {
        Ok(bytes) => *agent.settings.write().await = serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let plugins = PluginHost::new(agent.plugins());
    let packages = PackageManager::open(&config.root).await?;
    let (plugin_events, _) = broadcast::channel(64);
    let (initial_ready, _) = tokio::sync::watch::channel(false);
    let extensions = config.extensions.clone();
    let state: Shared = Arc::new(Inner {
        profile_lock: Mutex::new(()),
        plugin_sync: Mutex::new(()),
        bound_port: AtomicU16::new(port),
        initial_ready,
        config,
        agent,
        plugins,
        packages,
        sessions: Mutex::new(HashMap::new()),
        history: Mutex::new(HashMap::new()),
        turns: Mutex::new(HashMap::new()),
        plugin_events,
        plugin_errors: Mutex::new(BTreeMap::new()),
        watchdog_task: Mutex::new(None),
        extensions,
    });
    for extension in &state.extensions {
        extension.on_start(&state);
    }
    if sync_now {
        let _guard = state.plugin_sync.lock().await;
        seed_bundled_plugins(&state).await;
        sync_plugins_inner(&state, &[]).await;
        state.initial_ready.send_replace(true);
    }
    *state.watchdog_task.lock().await = Some(spawn_watchdog(&state));
    Ok(state)
}

fn should_retry_unstarted(error: Option<&str>) -> bool {
    !error.is_some_and(|text| text.contains("Python >= 3.9"))
}

// Revive enabled process plugins that crashed or whose pipes broke, and periodically retry enabled
// process plugins that never started (except missing-Python failures, which wait for manual retry).
fn spawn_watchdog(state: &Shared) -> tokio::task::JoinHandle<()> {
    let weak_state = Arc::downgrade(state);
    tokio::spawn(async move {
        let mut last_attempt: HashMap<String, Instant> = HashMap::new();
        let mut last_unstarted_attempt: HashMap<String, Instant> = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let Some(state) = weak_state.upgrade() else { break };
            wait_initial_ready(&state).await;
            let packages = state.packages.list().await;
            let enabled: BTreeSet<String> = packages
                .iter()
                .filter(|package| package.enabled)
                .map(|package| package.id.clone())
                .collect();

            let dead = state.plugins.dead_running().await;
            let now = Instant::now();
            let due_dead: Vec<String> = dead
                .into_iter()
                .filter(|id| enabled.contains(id))
                .filter(|id| last_attempt.get(id).is_none_or(|t| now.duration_since(*t) >= Duration::from_secs(15)))
                .collect();
            if !due_dead.is_empty() {
                let still_dead: BTreeSet<String> = state.plugins.dead_running().await.into_iter().collect();
                let ids_to_restart: Vec<String> =
                    due_dead.into_iter().filter(|id| still_dead.contains(id)).collect();
                if !ids_to_restart.is_empty() {
                    sync_plugins(&state, &ids_to_restart).await;
                    let finished = Instant::now();
                    for id in ids_to_restart {
                        last_attempt.insert(id, finished);
                    }
                }
            }

            let running = state.plugins.running().await;
            let errors = state.plugin_errors.lock().await.clone();
            let mut unstarted = Vec::new();
            for package in &packages {
                if !package.enabled || running.contains(&package.id) {
                    continue;
                }
                if !should_retry_unstarted(errors.get(&package.id).map(String::as_str)) {
                    continue;
                }
                if state
                    .packages
                    .manifest(&package.id)
                    .await
                    .ok()
                    .is_some_and(|manifest| manifest.entry.is_some())
                {
                    unstarted.push(package.id.clone());
                }
            }
            let now = Instant::now();
            let due_unstarted: Vec<String> = unstarted
                .into_iter()
                .filter(|id| {
                    last_unstarted_attempt
                        .get(id)
                        .is_none_or(|t| now.duration_since(*t) >= Duration::from_secs(60))
                })
                .collect();
            if !due_unstarted.is_empty() {
                let running_now = state.plugins.running().await;
                let ids: Vec<String> = due_unstarted
                    .into_iter()
                    .filter(|id| !running_now.contains(id))
                    .collect();
                if !ids.is_empty() {
                    sync_plugins(&state, &ids).await;
                    let finished = Instant::now();
                    for id in ids {
                        last_unstarted_attempt.insert(id, finished);
                    }
                }
            }
        }
    })
}

/// Install plugins shipped inside a desktop/CLI bundle into the user's package store on first run,
/// and refresh bundle-managed local copies when a later app bundle ships changed files. Triggered by
/// `NORI_BUNDLED_PLUGINS` pointing at a directory of `<id>/plugin.toml` folders. Installs by copying
/// (never symlinks, which fail without privileges on Windows), never overwrites user links/registry
/// packages or plugins the user uninstalled, preserves enabled/disabled choices, and never fails startup.
async fn seed_bundled_plugins(state: &Shared) {
    let Some(dir) = std::env::var_os("NORI_BUNDLED_PLUGINS").map(PathBuf::from) else {
        return;
    };
    if !dir.is_dir() {
        return;
    }
    let marker_path = state.packages.root().join("bundled-seeded.json");
    let mut seeded: Vec<String> = match tokio::fs::read(&marker_path).await {
        Ok(raw) => serde_json::from_slice(&raw).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let mut entries: Vec<PathBuf> = Vec::new();
    match tokio::fs::read_dir(&dir).await {
        Ok(mut rd) => loop {
            match rd.next_entry().await {
                Ok(Some(entry)) => {
                    if entry.path().is_dir() {
                        entries.push(entry.path());
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    eprintln!("bundled plugins directory read stopped: {error}");
                    break;
                }
            }
        },
        Err(error) => {
            eprintln!("cannot read bundled plugins dir {}: {error}", dir.display());
            return;
        }
    }
    entries.sort();
    let mut changed = false;
    for entry in entries {
        if !entry.join("plugin.toml").is_file() {
            continue;
        }
        let Ok(manifest) = Manifest::read(&entry).await else {
            continue;
        };
        let id = manifest.id;
        let already_seeded = seeded.iter().any(|s| s == &id);
        let installed = state.packages.get(&id).await;
        if installed.is_none() {
            // Previously seeded and later removed by the user: respect the uninstall.
            if already_seeded {
                continue;
            }
            let spec = format!("path:{}", entry.display());
            match state.packages.install(&[spec], &dir).await {
                Ok(_) => {
                    seeded.push(id);
                    changed = true;
                }
                Err(error) => eprintln!("failed to install bundled plugin `{id}`: {error}"),
            }
            continue;
        }
        let Some(pkg) = installed else { continue };
        // Refresh only copies that came from an earlier bundle seed and still use a local store copy;
        // a user's `pkg link`, registry install or custom local path is left alone.
        if !already_seeded || !is_bundle_local_source(&pkg.source, &id) {
            continue;
        }
        let up_to_date = match state.packages.package_dir(&id).await {
            Some(installed_dir) => bundled_trees_equal(&entry, &installed_dir),
            None => false,
        };
        if up_to_date {
            continue;
        }
        // Stop a tracked process from an earlier server before replacing files (Windows locks cwd).
        let _ = state.plugins.stop(&id).await;
        let spec = format!("path:{}", entry.display());
        match state.packages.install(&[spec], &dir).await {
            Ok(_) => {
                if !pkg.enabled
                    && let Err(error) = state.packages.set_enabled(&id, false).await
                {
                    eprintln!("failed to keep bundled plugin `{id}` disabled: {error}");
                }
            }
            Err(error) => eprintln!("failed to update bundled plugin `{id}`: {error}"),
        }
    }
    if changed {
        match serde_json::to_vec(&seeded) {
            Ok(bytes) => {
                if let Err(error) = tokio::fs::write(&marker_path, bytes).await {
                    eprintln!("cannot write bundled-seeded marker: {error}");
                }
            }
            Err(error) => eprintln!("cannot encode bundled-seeded marker: {error}"),
        }
    }
}

/// A `Source::Local` install produced by `seed_bundled_plugins` (`<bundle>/plugins/<id>` or the dev
/// `<...>/bundled-plugins/<id>` layout), rather than a custom folder the user installed by hand.
fn is_bundle_local_source(source: &Source, id: &str) -> bool {
    let Source::Local { path } = source else {
        return false;
    };
    path.file_name().is_some_and(|name| name.to_str() == Some(id))
        && path
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "plugins" || name == "bundled-plugins")
}

/// Compare package payloads while ignoring Python bytecode caches written into the installed copy.
fn bundled_trees_equal(left: &Path, right: &Path) -> bool {
    fn collect(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name_str = name.to_str().unwrap_or_default();
            if name_str == "__pycache__" || name_str == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                collect(root, &path, out)?;
            } else if file_type.is_file() {
                if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext == "pyc" || ext == "pyo")
                {
                    continue;
                }
                if let Ok(rel) = path.strip_prefix(root) {
                    out.insert(rel.to_path_buf(), std::fs::read(&path)?);
                }
            }
        }
        Ok(())
    }

    let mut a = BTreeMap::new();
    let mut b = BTreeMap::new();
    collect(left, left, &mut a).is_ok() && collect(right, right, &mut b).is_ok() && a == b
}

pub fn router(state: Shared) -> Router {
    let mut app = Router::new()
        .route("/api/health", get(health))
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route("/api/settings", get(settings).patch(update_settings))
        .route("/api/models", get(models))
        .route("/api/providers/{id}", post(provider_config))
        .route(
            "/api/sessions/{id}/model",
            axum::routing::put(session_model),
        )
        .route(
            "/api/sessions/{id}",
            get(get_session)
                .patch(rename_session)
                .delete(delete_session),
        )
        .route(
            "/api/sessions/{id}/context",
            get(get_context).put(put_context),
        )
        .route("/api/sessions/{id}/context/usage", get(get_context_usage))
        .route("/api/sessions/{id}/attachments", post(upload_attachment).layer(DefaultBodyLimit::max(66 * 1024 * 1024)))
        .route("/api/sessions/{id}/attachments/{file}",get(get_attachment))
        .route("/api/sessions/{id}/journal", get(get_journal))
        .route("/api/sessions/{id}/context/insert", post(insert_context))
        .route("/api/sessions/{id}/messages", post(send_message))
        .route("/api/sessions/{id}/cancel", post(cancel_turn))
        .route("/api/sessions/{id}/events", get(session_events))
        .route("/api/directories", get(list_directories))
        .route("/api/tools", get(list_tools))
        .route("/api/prompts", get(list_prompts))
        .route("/api/skills", get(list_skills))
        .route("/api/skills/{id}", get(get_skill))
        .route("/api/events", get(plugin_events))
        .route("/api/background", get(list_background))
        .route(
            "/api/background/{task_id}",
            get(get_background_task),
        )
        .route("/api/background/{task_id}/events", get(background_events))
        .route("/api/background/{task_id}/cancel", post(cancel_background))
        .route("/api/plugins", get(list_plugins))
        .route("/api/plugins/retry", post(retry_plugins))
        .route("/api/plugins/install", post(install_plugins))
        .route("/api/plugins/update", post(update_plugins))
        .route("/api/plugins/search", get(search_plugins))
        .route(
            "/api/plugins/registries",
            get(list_registries).post(add_registry),
        )
        .route(
            "/api/plugins/registries/{name}",
            axum::routing::delete(remove_registry),
        )
        .route("/api/plugins/link", post(link_plugin))
        .route("/links/{id}/{*file}", get(link_file))
        .route("/api/plugins/{id}", get(plugin_info).delete(remove_plugin))
        .route("/api/plugins/{id}/enable", post(enable_plugin))
        .route("/api/plugins/{id}/call", post(call_plugin))
        // An unknown API path answers with the API's error shape, not with the app's page.
        .route("/api/{*rest}", any(api_not_found));
    for extension in &state.extensions {
        app = extension.routes(app);
    }
    let mut app = app.with_state(state.clone());
    app = app.nest_service("/pkg", ServeDir::new(state.config.root.join("packages")));
    match &state.config.static_dir {
        Some(dir) => {
            let index = dir.join("index.html");
            app.fallback_service(ServeDir::new(dir).not_found_service(ServeFile::new(index)))
        }
        None => app.fallback(get(|| async {
            "The Nori UI is not built. Run `npm run build` in apps/nori-ui."
        })),
    }
}

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_: i32) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

unsafe extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
}

fn restore_default_signals() {
    // SIG_DFL == 0: a second Ctrl+C / SIGTERM immediately terminates via the default disposition.
    unsafe {
        signal(2, 0);
        signal(15, 0);
    }
}

async fn shutdown_signal() {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    unsafe {
        signal(2, handle_shutdown_signal as *const () as usize); // SIGINT (also Ctrl+C on Windows)
        signal(15, handle_shutdown_signal as *const () as usize); // SIGTERM
    }
    let mut interval = tokio::time::interval(Duration::from_millis(50));
    loop {
        interval.tick().await;
        if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
            break;
        }
    }
    restore_default_signals();
}

/// Serve until the process is asked to stop (SIGINT/SIGTERM or desktop parent exit), then stop all running plugins.
pub async fn serve(config: BridgeConfig) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    serve_until(config, async {
        tokio::select! {
            _ = shutdown_signal() => {},
            _ = parent_exit() => eprintln!("nori: parent desktop process exited; shutting down backend"),
        }
    })
    .await
}

/// Future that resolves when the process named by `NORI_PARENT_PID` (set by the desktop shell) is
/// gone, so a crashed or force-killed desktop never leaves an orphan backend holding old settings.
#[cfg(unix)]
async fn parent_exit() {
    unsafe extern "C" { fn kill(pid: i32, sig: i32) -> i32; fn getppid() -> i32; }
    let configured: i32 = std::env::var("NORI_PARENT_PID")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if configured <= 1 {
        std::future::pending::<()>().await;
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        interval.tick().await;
        // `kill(pid, 0)` returns 0 while the target exists (signal 0 sends nothing). A non-zero
        // return means the desktop process is gone; also catch reparenting to init/PID 1.
        if unsafe { kill(configured, 0) } != 0 || unsafe { getppid() } <= 1 {
            return;
        }
    }
}

#[cfg(windows)]
async fn parent_exit() {
    type Handle = *mut std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, timeout_ms: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x102;
    let pid: u32 = std::env::var("NORI_PARENT_PID")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if pid == 0 {
        std::future::pending::<()>().await;
        return;
    }
    // Store handle as usize across `.await` so the future stays `Send` (`*mut c_void` is `!Send`).
    let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) } as usize;
    if handle == 0 {
        // Parent cannot be opened anymore (already exited).
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        interval.tick().await;
        let result = unsafe { WaitForSingleObject(handle as Handle, 0) };
        if result != WAIT_TIMEOUT {
            unsafe { CloseHandle(handle as Handle) };
            if result == WAIT_OBJECT_0 {
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(not(any(unix, windows)))]
async fn parent_exit() {
    std::future::pending::<()>().await;
}

/// Like [`serve`], but resolves with `shutdown` instead of OS signals (used by tests and embedders).
#[doc(hidden)]
pub async fn serve_with_shutdown<F>(config: BridgeConfig, shutdown: F) -> Result<(), BuildError>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    serve_until(config, shutdown).await
}

async fn serve_until<F>(config: BridgeConfig, shutdown: F) -> Result<(), BuildError>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    // Bind before plugin seeding/sync so a port conflict fails fast and /api/health comes up without
    // waiting for slow plugin processes.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", config.port)).await?;
    let port = listener.local_addr()?.port();
    let state = build_state(config, false).await?;
    state.bound_port.store(port, Ordering::Relaxed);
    println!("Nori is running at http://127.0.0.1:{port}");

    let initial_state = state.clone();
    let initial_sync = tokio::spawn(async move {
        {
            let _guard = initial_state.plugin_sync.lock().await;
            seed_bundled_plugins(&initial_state).await;
            let _ = initial_state.packages.poll_changes().await;
            sync_plugins_inner(&initial_state, &[]).await;
        }
        // Mark ready even when individual plugins failed (their errors are in plugin_errors), and
        // notify SSE subscribers so an already-open UI refreshes its plugin and model lists.
        initial_state.initial_ready.send_replace(true);
        let _ = initial_state
            .plugin_events
            .send(PluginEvent { changes: Vec::new() });
    });

    let watcher = state.clone();
    let watch_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(1500));
        let mut reported = None;
        loop {
            interval.tick().await;
            wait_initial_ready(&watcher).await;
            let changes = match watcher.packages.poll_changes().await {
                Ok(changes) => {
                    reported = None;
                    changes
                }
                Err(error) => {
                    // Say so once per problem; a watcher that fails every tick must not flood the log.
                    let message = error.to_string();
                    if reported.as_deref() != Some(message.as_str()) {
                        eprintln!("nori: watching packages failed: {message}");
                        reported = Some(message);
                    }
                    continue;
                }
            };
            if changes.is_empty() {
                continue;
            }
            let ids: Vec<String> = changes
                .iter()
                .filter(|change| change.kind == nori_pkg::ChangeKind::Changed)
                .map(|change| change.id.clone())
                .collect();
            sync_plugins(&watcher, &ids).await;
            let _ = watcher.plugin_events.send(PluginEvent { changes });
        }
    });

    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let signal_task = tokio::spawn(async move {
        shutdown.await;
        signal_cancel.cancel();
    });
    let drain_cancel = cancel.clone();
    let served = axum::serve(listener, router(state.clone()))
        .with_graceful_shutdown(drain_cancel.cancelled_owned())
        .into_future();
    tokio::pin!(served);

    let early = tokio::select! {
        res = &mut served => Some(res),
        _ = cancel.cancelled() => None,
    };
    initial_sync.abort();
    watch_task.abort();
    signal_task.abort();
    if let Some(task) = state.watchdog_task.lock().await.take() {
        task.abort();
    }

    if early.is_none() {
        // Never gate teardown on SSE streams ending: bound HTTP drain to 3s while stopping plugins
        // concurrently. `plugin_sync` acquisition + stops are also capped so a stuck start can't
        // keep `serve` from returning.
        let stop_state = state.clone();
        let stop_task = tokio::spawn(async move { stop_plugins(&stop_state).await });
        let _ = tokio::time::timeout(Duration::from_secs(3), &mut served).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), stop_task).await;
    } else {
        let _ = tokio::time::timeout(Duration::from_secs(5), stop_plugins(&state)).await;
    }
    if let Some(res) = early {
        res?;
    }
    Ok(())
}

async fn stop_plugins(state: &Shared) {
    let _guard = state.plugin_sync.lock().await;
    state.plugins.stop_all().await;
}

async fn wait_initial_ready(state: &Inner) {
    let mut rx = state.initial_ready.subscribe();
    let _ = tokio::time::timeout(Duration::from_secs(15), async {
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
}

async fn health(State(state): State<Shared>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "model": state.agent.settings.read().await.model.as_deref().or_else(||state.config.model.as_ref().map(|model| model.model())),
        "workspace": state.config.workspace,
        "root": state.config.root,
    }))
}

async fn models(State(state): State<Shared>) -> Json<Vec<String>> {
    Json(match &state.config.model {
        Some(provider) => provider.list_models().await,
        None => vec![],
    })
}

#[derive(Deserialize)]
struct PluginCall {
    method: String,
    #[serde(default)]
    params: Value,
}

/// Generic call into a running process plugin's `plugin_api` handler, for its own UI module.
async fn call_plugin(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(call): ApiJson<PluginCall>,
) -> Result<Json<Value>, ApiError> {
    if call.method.trim().is_empty() {
        return Err(bad("method is required"));
    }
    let plugin = state
        .agent
        .plugins()
        .read()
        .await
        .plugin(&id)
        .ok_or_else(|| ApiError::not_found("插件未启用或未运行"))?;
    plugin
        .call(&call.method, call.params)
        .await
        .map(Json)
        .map_err(|error| bad(error.to_string()))
}

async fn provider_config(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(action): ApiJson<Value>,
) -> Result<Json<Value>, ApiError> {
    let provider = state
        .agent
        .plugins()
        .read()
        .await
        .model_providers()
        .remove(&id)
        .ok_or_else(|| ApiError::not_found("模型服务商插件未启用"))?;
    provider
        .configure(action)
        .await
        .map(Json)
        .map_err(|e| bad(e.to_string()))
}

async fn session_model(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(selection): ApiJson<Option<nori_core::ModelSelection>>,
) -> Result<Json<Session>, ApiError> {
    let id = parse_id(&id)?;
    let turns = state.turns.lock().await;
    if turns.contains_key(&id) {
        return Err(ApiError::conflict("活动运行时无法切换模型"));
    }
    Ok(Json(state.agent.set_session_model(&id, selection).await?))
}

async fn settings(State(state): State<Shared>) -> Json<Value> {
    wait_initial_ready(&state).await;
    // Sync settings from disk first so changes saved by another backend sharing NORI_HOME show up.
    if let Ok(bytes) = tokio::fs::read(state.config.root.join("settings.json")).await
        && let Ok(disk) = serde_json::from_slice::<nori_core::RuntimeSettings>(&bytes)
    {
        *state.agent.settings.write().await = disk;
    }
    let registry = state.agent.plugins();
    let registry = registry.read().await;
    let current_settings = state.agent.settings.read().await.clone();
    Json(
        json!({"settings": current_settings,"profiles":registry.profiles(),
        "providers":registry.model_providers().keys().collect::<Vec<_>>(),
        "default_model":state.config.model.as_ref().map(|m|m.model()),
        "tools":registry.tools().into_iter().map(|(name,_)|name).collect::<Vec<_>>() }),
    )
}

async fn update_settings(
    State(state): State<Shared>,
    ApiJson(patch): ApiJson<BTreeMap<String, Value>>,
) -> Result<Json<Value>, ApiError> {
    let profiles = state.agent.plugins().read().await.profiles();
    let mut current = state.agent.settings.write().await;
    // Merge onto the latest on-disk settings inside the write lock, not an old in-memory snapshot
    // from process startup — another backend sharing NORI_HOME must never get clobbered back.
    let settings_path = state.config.root.join("settings.json");
    let mut next = match tokio::fs::read(&settings_path).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|_| json!(*current)),
        Err(_) => json!(*current),
    };
    for (key, value) in patch {
        if next.get(&key).is_none() {
            return Err(bad("unknown setting"));
        }
        next[key] = value;
    }
    let next: nori_core::RuntimeSettings =
        serde_json::from_value(next).map_err(|e| bad(e.to_string()))?;
    let task = nori_core::ModelSelection {
        model: next.model.clone(),
        reasoning_effort: next.reasoning_effort.clone(),
    };
    if !task.valid()
        || next.profile_models.iter().any(|(id, selection)| {
            !selection.valid()
                || (current.profile_models.get(id) != Some(selection)
                    && !profiles.get(id).is_some_and(|p| p.independent_model))
        })
    {
        return Err(bad("invalid model or reasoning_effort"));
    }
    for (id, value) in &next.profile_choices {
        if profiles.get(id).is_some_and(|p| !p.choices.contains(value))
            && current.profile_choices.get(id) != Some(value)
        {
            return Err(bad("invalid profile choice"));
        }
    }
    let body = json!(next).to_string();
    atomic_write(
        &settings_path,
        body.as_bytes(),
    )
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?;
    *current = next;
    Ok(Json(json!(*current)))
}

async fn list_sessions(State(state): State<Shared>) -> Result<Json<Vec<Session>>, ApiError> {
    Ok(Json(state.agent.list_sessions().await?))
}

#[derive(Deserialize)]
struct CreateSession {
    profile: Option<String>,
    model_override: Option<nori_core::ModelSelection>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    workspace: Option<PathBuf>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    skills: Option<Vec<String>>,
}

async fn create_session(
    State(state): State<Shared>,
    ApiJson(body): ApiJson<CreateSession>,
) -> Result<Json<Session>, ApiError> {
    let _guard = state.profile_lock.lock().await;
    if let Some(id) = &body.profile {
        if !state
            .agent
            .plugins()
            .read()
            .await
            .profiles()
            .contains_key(id)
        {
            return Err(bad("profile unavailable"));
        }
        if let Some(existing) = state
            .agent
            .list_sessions()
            .await?
            .into_iter()
            .find(|s| s.profile.as_ref() == Some(id))
        {
            return Ok(Json(existing));
        }
    }
    let workspace = clean_verbatim(
        &body
            .workspace
            .unwrap_or_else(|| state.config.workspace.clone()),
    );
    // Tools run in this directory; a wrong one would only fail later, in the middle of a turn.
    if !tokio::fs::metadata(&workspace)
        .await
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return Err(bad(format!("{} is not a directory", workspace.display())));
    }
    Ok(Json(
        state
            .agent
            .create_session_with_meta(
                body.title.unwrap_or_else(|| "New conversation".into()),
                workspace,
                body.profile,
                body.model_override,
                body.group,
                body.skills,
            )
            .await?,
    ))
}

async fn get_session(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Session>, ApiError> {
    let id = parse_id(&id)?;
    state
        .agent
        .get_session(&id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("session not found"))
}

#[derive(Deserialize)]
struct UpdateSession {
    title: Option<String>,
    summary: Option<String>,
    previous_summary: Option<String>,
    workspace: Option<PathBuf>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    skills: Option<Vec<String>>,
}

async fn rename_session(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(body): ApiJson<UpdateSession>,
) -> Result<Json<Session>, ApiError> {
    let id = parse_id(&id)?;
    let current = state
        .agent
        .get_session(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    if body.title.is_none()
        && body.summary.is_none()
        && body.workspace.is_none()
        && body.group.is_none()
        && body.archived.is_none()
        && body.skills.is_none()
    {
        return Err(bad("provide at least one field to update"));
    }
    if body.title.is_some() && body.summary.is_some() {
        return Err(bad("provide either title or summary"));
    }
    if (body.title.is_some() || body.summary.is_some())
        && state.turns.lock().await.contains_key(&id)
    {
        return Err(ApiError::conflict("activity is running"));
    }
    if let Some(title) = &body.title
        && title.trim().is_empty()
    {
        return Err(bad("the title is empty"));
    }
    if let Some(summary) = &body.summary {
        if summary.chars().count() > 2000 {
            return Err(bad("summary exceeds 2000 characters"));
        }
        if let Some(previous) = &body.previous_summary
            && *previous != current.summary
        {
            return Err(ApiError::conflict("活动简介已更新，请重新读取后再修改。"));
        }
    }
    let workspace = body.workspace.map(|path| clean_verbatim(&path));
    if let Some(workspace) = &workspace
        && !tokio::fs::metadata(workspace)
            .await
            .map(|meta| meta.is_dir())
            .unwrap_or(false)
    {
        return Err(bad(format!("{} is not a directory", workspace.display())));
    }
    let meta_patch = SessionMetaPatch {
        group: body.group,
        archived: body.archived,
        skills: body.skills,
    };
    state.agent.validate_session_meta(&meta_patch).await?;

    if let Some(title) = body.title {
        state.agent.rename_session(&id, title).await?;
    }
    if let Some(summary) = body.summary {
        state.agent.summarize_session(&id, summary).await?;
    }
    if let Some(workspace) = workspace {
        state.agent.set_session_workspace(&id, workspace).await?;
    }
    if meta_patch.group.is_some() || meta_patch.archived.is_some() || meta_patch.skills.is_some() {
        state.agent.update_session_meta(&id, meta_patch).await?;
    }
    state
        .agent
        .get_session(&id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("session not found"))
}

async fn delete_session(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    if state.turns.lock().await.contains_key(&id) {
        return Err(ApiError::conflict("a turn is running in this session"));
    }
    if state.agent.get_session(&id).await?.is_none() {
        return Err(ApiError::not_found("session not found"));
    }
    state.agent.delete_session(&id).await?;
    state.sessions.lock().await.remove(&id);
    state.history.lock().await.remove(&id);
    Ok(Json(json!({ "ok": true })))
}

async fn api_not_found() -> ApiError {
    ApiError::not_found("no such API route")
}

async fn get_context(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    if state.agent.get_session(&id).await?.is_none() {
        return Err(ApiError::not_found("session not found"));
    }
    let path = state.agent.context_path(&id);
    let raw = state.agent.read_context(&id).await?;
    let items: Vec<ContextItem> = match &raw {
        Some(raw) => parse_transcript(raw).map_err(|error| bad(error.to_string()))?,
        None => Vec::new(),
    };
    Ok(Json(json!({
        "path": path,
        "raw": raw.map(|raw| String::from_utf8_lossy(&raw).into_owned()),
        "items": items,
    })))
}

async fn get_context_usage(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    let (breakdown, window) = state.agent.context_usage_snapshot(&id).await?;
    let estimate = breakdown.total();
    Ok(Json(json!({
        "window": window,
        "estimate": estimate,
        "breakdown": breakdown,
    })))
}

#[derive(Deserialize)]
struct PutContext {
    items: Vec<ContextItem>,
}

/// Everything that happened in a session, one entry per line of `log/journal.jsonl`, including what
/// was later edited out of the context.
async fn get_journal(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let id = parse_id(&id)?;
    if state.agent.get_session(&id).await?.is_none() {
        return Err(ApiError::not_found("session not found"));
    }
    let path = state
        .agent
        .context_path(&id)
        .parent()
        .map(|dir| dir.join("log").join("journal.jsonl"))
        .ok_or_else(|| bad("the session has no directory"))?;
    let text = match tokio::fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(ApiError::internal(format!("{}: {error}", path.display())));
        }
    };
    Ok(Json(
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
    ))
}

async fn put_context(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(body): ApiJson<PutContext>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    if state.turns.lock().await.contains_key(&id) {
        return Err(ApiError::conflict("a turn is running in this session"));
    }
    let items_before = state
        .agent
        .read_context(&id)
        .await?
        .and_then(|raw| parse_transcript(&raw).ok())
        .map_or(0, |items| items.len());
    state.agent.write_context(&id, &body.items).await?;
    let sender = state
        .sessions
        .lock()
        .await
        .entry(id.clone())
        .or_insert_with(|| broadcast::channel(512).0)
        .clone();
    let _ = sender.send(AgentEvent::ContextEdited {
        session_id: id,
        edit: ContextEdit {
            reason: None,
            when: "context saved via API".into(),
            items_before,
            items_after: body.items.len(),
            kept_tail: 0,
        },
    });
    Ok(Json(json!({ "ok": true, "items": body.items.len() })))
}

#[derive(Deserialize)]
struct SendMessage {
    text: String,
    #[serde(default)]
    attachments: Vec<Value>,
    #[serde(default)]
    wait: bool,
    parent: Option<String>,
    #[serde(default)]
    sender: nori_core::MessageSender,
    /// Force-insert into an already-running turn's context instead of returning 409.
    #[serde(default)]
    steer: bool,
}

async fn send_message(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(body): ApiJson<SendMessage>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    if body.text.trim().is_empty() && body.attachments.is_empty() {
        return Err(bad("the message is empty"));
    }
    if body.attachments.len()>8 {return Err(bad("每条消息最多 8 个附件"));}
    if body.steer {
        // Subscribe before enqueueing so TurnFinished broadcast after active-set removal cannot be missed.
        let events = {
            state
                .sessions
                .lock()
                .await
                .entry(id.clone())
                .or_insert_with(|| broadcast::channel(512).0)
                .clone()
        };
        let mut rx = events.subscribe();
        let mut item = nori_core::ContextItem::user_from(body.text.clone(), body.sender);
        if !body.attachments.is_empty() {
            item.extra.insert("attachments".into(), Value::Array(body.attachments.clone()));
        }
        if state.agent.steer_session(&id, item) {
            if !body.wait {
                return Ok(Json(json!({ "ok": true, "injected": true })));
            }
            let mut reply = String::new();
            loop {
                match rx.recv().await {
                    Ok(AgentEvent::TextDelta { session_id, text }) if session_id == id => reply.push_str(&text),
                    Ok(AgentEvent::ToolStarted { session_id, .. }) if session_id == id => reply.clear(),
                    Ok(AgentEvent::TurnFinished { session_id, outcome }) if session_id == id => {
                        return Ok(Json(json!({"outcome": outcome, "reply": reply, "injected": true})));
                    }
                    Ok(AgentEvent::TurnFailed { session_id, error }) if session_id == id => {
                        return Ok(Json(json!({"outcome": "failed", "error": error, "injected": true})));
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        return Ok(Json(json!({"outcome": "failed", "error": "session event stream closed", "injected": true})));
                    }
                }
            }
        }
    }
    let mut turns = state.turns.lock().await;
    if turns.contains_key(&id) {
        return Err(ApiError::conflict(
            "a turn is already running in this session",
        ));
    }
    let session = state
        .agent
        .get_session(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    if let Some(profile) = session.profile
        && !state
            .agent
            .plugins()
            .read()
            .await
            .profiles()
            .contains_key(&profile)
    {
        return Err(ApiError::conflict("profile unavailable"));
    }
    let cancellation = if let Some(parent) = body.parent {
        let token = turns
            .get(&parse_id(&parent)?)
            .filter(|token| !token.is_cancelled())
            .ok_or_else(|| ApiError::conflict("parent inactive"))?;
        token.child_token()
    } else {
        CancellationToken::new()
    };
    turns.insert(id.clone(), cancellation.clone());
    drop(turns);
    let wait = body.wait;
    let events = state
        .sessions
        .lock()
        .await
        .entry(id.clone())
        .or_insert_with(|| broadcast::channel(512).0)
        .clone();
    let (tx, mut rx) = mpsc::unbounded_channel();
    state
        .history
        .lock()
        .await
        .insert(id.clone(), VecDeque::new());
    let turn = {
        let state = state.clone();
        let id = id.clone();
        tokio::spawn(async move {
            state
                .agent
                .send_content(&id, body.text, body.attachments, body.sender, cancellation, tx)
                .await
        })
    };
    let cleanup = state.clone();
    let finished = tokio::spawn(async move {
        let mut reply = String::new();
        let mut turn = turn;
        // Stop waiting for the turn as soon as the turn itself finishes; a tool or hook that leaked an
        // event sender clone must never keep the session marked "turn running" forever.
        let outcome = loop {
            tokio::select! {
                res = &mut turn => break res,
                maybe = rx.recv() => match maybe {
                    Some(event) => forward_turn_event(&cleanup, &id, &events, event, &mut reply, wait).await,
                    None => break (&mut turn).await,
                },
            }
        };
        // Flush events queued before the turn ended (including TurnFinished) before clearing replay state.
        while let Ok(event) = rx.try_recv() {
            forward_turn_event(&cleanup, &id, &events, event, &mut reply, wait).await;
        }
        if let Err(join) = &outcome {
            // The turn's own errors are reported as events; reaching here means the task itself died.
            let error = format!("the turn stopped unexpectedly: {join}");
            let _ = cleanup.agent.fail_session(&id, &error).await;
            let _ = events.send(AgentEvent::TurnFailed {
                session_id: id.clone(),
                error,
            });
        }
        cleanup.history.lock().await.remove(&id);
        cleanup.turns.lock().await.remove(&id);
        match outcome {
            Ok(Ok(outcome)) => {
                json!({"outcome":outcome,"reply":if outcome==nori_core::TurnOutcome::Completed{reply}else{String::new()}})
            }
            Ok(Err(e)) => json!({"outcome":"failed","error":e.to_string()}),
            Err(e) => json!({"outcome":"failed","error":e.to_string()}),
        }
    });
    if wait {
        return Ok(Json(
            finished
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?,
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct UploadAttachment { name:String, mime_type:String, data:String }

async fn upload_attachment(State(state):State<Shared>,UrlPath(raw_id):UrlPath<String>,ApiJson(body):ApiJson<UploadAttachment>)->Result<Json<Value>,ApiError>{
    let id=parse_id(&raw_id)?;
    if state.turns.lock().await.contains_key(&id){return Err(ApiError::conflict("活动运行时不能上传附件"));}
    if state.agent.get_session(&id).await?.is_none(){return Err(ApiError::not_found("activity not found"));}
    let mime=body.mime_type.to_ascii_lowercase();
    let modality=if mime.starts_with("image/"){"image"}else if mime.starts_with("audio/"){"audio"}else if mime.starts_with("video/"){"video"}else{return Err(bad("只支持图片、音频和视频附件"));};
    let encoded=body.data.strip_prefix("data:").and_then(|s|s.split_once(',').map(|(_,d)|d)).ok_or_else(||bad("attachment must be a data URL"))?;
    let limit=if modality=="video"{48*1024*1024}else{20*1024*1024};
    use base64::Engine;
    let bytes=base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_|bad("invalid base64 attachment"))?;
    if bytes.is_empty()||bytes.len()>limit{return Err(bad("附件大小超限（图片/音频 20MB，视频 48MB）"));}
    let safe=Path::new(&body.name).file_name().and_then(|n|n.to_str()).unwrap_or("attachment").chars().filter(|c|c.is_ascii_alphanumeric()||"._-".contains(*c)).take(80).collect::<String>();
    let path=state.agent.context_path(&id).parent().ok_or_else(||ApiError::internal("activity directory unavailable"))?.join("attachments").join(format!("{}-{}",uuid::Uuid::new_v4(),if safe.is_empty(){"attachment".into()}else{safe}));
    tokio::fs::create_dir_all(path.parent().unwrap()).await.map_err(|e|ApiError::internal(e.to_string()))?;
    tokio::fs::write(&path,&bytes).await.map_err(|e|ApiError::internal(e.to_string()))?;
    Ok(Json(json!({"id":path.file_name().unwrap().to_string_lossy(),"name":body.name,"mime_type":mime,"modality":modality,"size":bytes.len(),"path":path.strip_prefix(state.agent.context_path(&id).parent().unwrap()).unwrap().to_string_lossy()})))
}

async fn get_attachment(State(state):State<Shared>,UrlPath((raw_id,file)):UrlPath<(String,String)>)->Result<Response,ApiError>{
    let id=parse_id(&raw_id)?;
    if state.agent.get_session(&id).await?.is_none(){return Err(ApiError::not_found("activity not found"));}
    if file.contains('/')||file.contains('\\')||file.contains("..") {return Err(bad("invalid attachment name"));}
    let path=state.agent.context_path(&id).parent().ok_or_else(||ApiError::not_found("attachment not found"))?.join("attachments").join(file);
    let data=tokio::fs::read(&path).await.map_err(|_|ApiError::not_found("attachment not found"))?;
    if data.len()>48*1024*1024{return Err(bad("attachment is too large"));}
    let ext=path.extension().and_then(|s|s.to_str()).unwrap_or("");
    let mime=match ext.to_ascii_lowercase().as_str(){"png"=>"image/png","jpg"|"jpeg"=>"image/jpeg","gif"=>"image/gif","webp"=>"image/webp","svg"=>"image/svg+xml","mp3"=>"audio/mpeg","wav"=>"audio/wav","mp4"=>"video/mp4","webm"=>"video/webm",_=>"application/octet-stream"};
    Ok(([(axum::http::header::CONTENT_TYPE,mime),(axum::http::header::X_CONTENT_TYPE_OPTIONS,"nosniff")],data).into_response())
}

async fn cancel_turn(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    let token = state.turns.lock().await.get(&id).cloned();
    match token {
        Some(token) => {
            token.cancel();
            Ok(Json(json!({ "ok": true })))
        }
        None => Err(ApiError::conflict("no turn is running in this session")),
    }
}

async fn session_events(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let id = parse_id(&id)?;
    let sender = state
        .sessions
        .lock()
        .await
        .entry(id.clone())
        .or_insert_with(|| broadcast::channel(512).0)
        .clone();
    let history = state.history.lock().await;
    let replay = history
        .get(&id)
        .map(|events| events.iter().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let missed_id = id.clone();
    let live = BroadcastStream::new(sender.subscribe()).filter_map(move |event| match event {
        Ok(event) => Event::default()
            .json_data(event)
            .ok()
            .map(Ok::<_, Infallible>),
        // A client that fell behind is told so and reloads from the context file, instead of
        // silently missing what the turn did.
        Err(BroadcastStreamRecvError::Lagged(missed)) => Event::default()
            .json_data(
                json!({ "type": "stream_lagged", "session_id": missed_id, "missed": missed }),
            )
            .ok()
            .map(Ok),
    });
    drop(history);
    let replay = tokio_stream::iter(
        replay
            .into_iter()
            .filter_map(|event| Event::default().json_data(event).ok())
            .map(Ok::<_, Infallible>),
    );
    Ok(Sse::new(replay.chain(live)).keep_alive(axum::response::sse::KeepAlive::default()))
}

async fn forward_turn_event(
    cleanup: &Inner,
    id: &SessionId,
    broadcast_tx: &tokio::sync::broadcast::Sender<AgentEvent>,
    event: AgentEvent,
    reply: &mut String,
    wait: bool,
) {
    if wait {
        match &event {
            AgentEvent::TextDelta { text, .. } => reply.push_str(text),
            AgentEvent::ToolStarted { .. } => reply.clear(),
            _ => (),
        }
    }
    // Broadcast and record under one lock, so a stream that opens at any moment sees every
    // event exactly once: either replayed from the history or live, never both.
    let mut history = cleanup.history.lock().await;
    for extension in &cleanup.extensions {
        extension.on_event(&event);
    }
    let _ = broadcast_tx.send(event.clone());
    let entries = history.entry(id.clone()).or_default();
    push_history(entries, event);
}

async fn list_background() -> Json<Vec<nori_core::background::BackgroundTaskInfo>> {
    Json(nori_core::background::list_running_background())
}

async fn get_background_task(
    UrlPath(task_id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(task) = nori_core::background::get_background(&task_id) else {
        return Err(ApiError::not_found("background task not found"));
    };
    const MAX_RETURN: usize = 200_000;
    let (output, truncated) = match read_log_tail(&task.output_path(), MAX_RETURN).await {
        Ok(tail) => tail,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), false),
        Err(error) => {
            return Err(ApiError::internal(format!(
                "cannot read background task log: {error}"
            )));
        }
    };
    Ok(Json(json!({
        "info": task.info(),
        "output": output,
        "truncated": truncated,
    })))
}

async fn read_log_tail(path: &Path, max_bytes: usize) -> std::io::Result<(String, bool)> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut file = tokio::fs::File::open(path).await?;
    let len = file.metadata().await?.len();
    let truncated = len > max_bytes as u64;
    if truncated {
        file.seek(std::io::SeekFrom::End(-(max_bytes as i64))).await?;
    }
    let mut buf = Vec::with_capacity(if truncated { max_bytes } else { len as usize });
    file.read_to_end(&mut buf).await?;
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

async fn background_events(
    UrlPath(task_id): UrlPath<String>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let Some(task) = nori_core::background::get_background(&task_id) else {
        return Err(ApiError::not_found("background task not found"));
    };
    let stream = BroadcastStream::new(task.subscribe()).filter_map(|event| {
        let event = event.ok()?;
        Event::default().json_data(event).ok().map(Ok)
    });
    Ok(Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default()))
}

async fn cancel_background(UrlPath(task_id): UrlPath<String>) -> Result<Json<Value>, ApiError> {
    let Some(task) = nori_core::background::get_background(&task_id) else {
        return Err(ApiError::not_found("background task not found"));
    };
    let was_running =
        matches!(task.info().status, nori_core::background::BackgroundStatus::Running);
    task.kill().await;
    // The reaper marks the task exited asynchronously; give it a brief moment so callers reading
    // `info`/`status`/`running` see the post-cancel state rather than a stale `running`.
    let deadline = Instant::now() + Duration::from_secs(1);
    let info = loop {
        let info = task.info();
        if !matches!(info.status, nori_core::background::BackgroundStatus::Running)
            || Instant::now() >= deadline
        {
            break info;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let running = matches!(info.status, nori_core::background::BackgroundStatus::Running);
    if running {
        return Err(ApiError::internal(
            "后台任务取消失败：进程在取消后仍在运行，未能终止",
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "was_running": was_running,
        "running": running,
        "status": info.status,
        "exit_code": info.exit_code,
        "info": info,
    })))
}

async fn plugin_events(
    State(state): State<Shared>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(state.plugin_events.subscribe()).filter_map(|event| {
        let event = event.ok()?;
        Event::default().json_data(event).ok().map(Ok)
    });
    Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

async fn list_tools(State(state): State<Shared>) -> Json<Vec<Value>> {
    let plugins = state.agent.plugins();
    let registry = plugins.read().await;
    Json(
        registry
            .tools()
            .into_iter()
            .map(|(name, tool)| json!({ "name": name, "description": tool.description() }))
            .collect(),
    )
}

/// The named pieces the system prompt is made of: the agent's own and every enabled plugin's.
async fn list_prompts(State(state): State<Shared>) -> Json<Vec<Value>> {
    let sections = state.agent.prompt_sections().await;
    Json(
        sections
            .into_iter()
            .map(|section| {
                json!({ "name": section.name, "text": section.text, "priority": section.priority })
            })
            .collect(),
    )
}

#[derive(Serialize)]
struct SkillView {
    id: String,
    name: String,
    description: String,
    plugin_id: Option<String>,
    origin: SkillOrigin,
    tools: Vec<String>,
    priority: i32,
    default_enabled: bool,
    prompt_chars: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
}

impl SkillView {
    fn new(skill: SkillInfo, with_prompt: bool) -> Self {
        let prompt_chars = skill.prompt_chars();
        Self {
            id: skill.id,
            name: skill.name,
            description: skill.description,
            plugin_id: skill.plugin_id,
            origin: skill.origin,
            tools: skill.tools,
            priority: skill.priority,
            default_enabled: skill.default_enabled,
            prompt_chars,
            prompt: with_prompt.then_some(skill.prompt),
        }
    }
}

async fn list_skills(State(state): State<Shared>) -> Json<Vec<SkillView>> {
    wait_initial_ready(&state).await;
    Json(
        state
            .agent
            .list_skills()
            .await
            .into_iter()
            .map(|skill| SkillView::new(skill, false))
            .collect(),
    )
}

async fn get_skill(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<SkillView>, ApiError> {
    wait_initial_ready(&state).await;
    state
        .agent
        .get_skill(&id)
        .await
        .map(|skill| Json(SkillView::new(skill, true)))
        .ok_or_else(|| ApiError::not_found("skill not found"))
}

#[derive(Deserialize)]
struct InsertContext {
    source: String,
    items: Vec<ContextItem>,
}

/// Insert items into a session's context through the same path the `context_insert` tool takes.
async fn insert_context(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(body): ApiJson<InsertContext>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_id(&id)?;
    if state.agent.get_session(&id).await?.is_none() {
        return Err(ApiError::not_found("session not found"));
    }
    let items = state
        .agent
        .insert_context(&id, &body.source, body.items)
        .await?;
    let sender = state
        .sessions
        .lock()
        .await
        .entry(id.clone())
        .or_insert_with(|| broadcast::channel(512).0)
        .clone();
    let _ = sender.send(AgentEvent::ContextInserted {
        session_id: id,
        source: body.source,
        items: items.clone(),
    });
    Ok(Json(json!({ "ok": true, "items": items.len() })))
}

#[derive(Serialize)]
struct PluginView {
    #[serde(flatten)]
    installed: Installed,
    running: bool,
    error: Option<String>,
    ui: Option<String>,
    has_process: bool,
    /// How many named pieces of the system prompt the plugin contributes.
    prompts: usize,
}

async fn plugin_views(state: &Shared) -> Vec<PluginView> {
    let running = state.plugins.running().await;
    let errors = state.plugin_errors.lock().await.clone();
    let sections = state.agent.plugins().read().await.prompt_sections();
    let mut views = Vec::new();
    for installed in state.packages.list().await {
        let manifest = state.packages.manifest(&installed.id).await.ok();
        let ui = manifest
            .as_ref()
            .and_then(|manifest| manifest.ui.as_ref())
            .map(|ui| {
                let base = match installed.source {
                    Source::Link { .. } => format!("/links/{}", installed.id),
                    _ => format!("/pkg/{}/{}", installed.id, installed.version),
                };
                format!("{base}/{}", ui.module)
            });
        views.push(PluginView {
            running: running.contains(&installed.id),
            error: errors.get(&installed.id).cloned(),
            ui,
            has_process: manifest
                .as_ref()
                .is_some_and(|manifest| manifest.entry.is_some()),
            prompts: sections
                .iter()
                .filter(|(owner, _)| owner == &installed.id)
                .count(),
            installed,
        });
    }
    views
}

async fn list_plugins(State(state): State<Shared>) -> Json<Vec<PluginView>> {
    wait_initial_ready(&state).await;
    Json(plugin_views(&state).await)
}

async fn retry_plugins(State(state): State<Shared>) -> Json<Vec<PluginView>> {
    wait_initial_ready(&state).await;
    let mut ids = Vec::new();
    for installed in state.packages.list().await {
        if !installed.enabled {
            continue;
        }
        if let Ok(manifest) = state.packages.manifest(&installed.id).await
            && manifest.entry.is_some()
        {
            ids.push(installed.id);
        }
    }
    sync_plugins(&state, &ids).await;
    let _ = state.plugin_events.send(PluginEvent {
        changes: Vec::new(),
    });
    Json(plugin_views(&state).await)
}

async fn plugin_info(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Json<nori_pkg::PackageInfo> {
    Json(state.packages.info(&id).await)
}

#[derive(Deserialize)]
struct Specs {
    specs: Vec<String>,
}

fn has_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/')
}

async fn candidate_install_ids(specs: &[String], cwd: &Path) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for spec in specs {
        let local = spec
            .strip_prefix("path:")
            .or_else(|| spec.strip_prefix("file:"))
            .unwrap_or(spec);
        let is_path = spec.starts_with("path:")
            || spec.starts_with("file:")
            || local.starts_with('/')
            || local.starts_with('.')
            || local.contains('/')
            || local.contains('\\')
            || has_drive_prefix(local);
        if is_path {
            let dir = if Path::new(local).is_absolute() || has_drive_prefix(local) {
                PathBuf::from(local)
            } else {
                cwd.join(local)
            };
            if let Ok(manifest) = Manifest::read(&dir).await {
                ids.insert(manifest.id);
            }
            // Archives cannot be Manifest::read directly; `<id>-<version>.tar.gz` (or `<id>.tar.gz`)
            // names the package id in its file name.
            if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                let stem = name
                    .strip_suffix(".tar.gz")
                    .or_else(|| name.strip_suffix(".tgz"));
                if let Some(stem) = stem {
                    let id = stem
                        .rfind('-')
                        .filter(|&idx| stem.as_bytes().get(idx + 1).is_some_and(u8::is_ascii_digit))
                        .map(|idx| &stem[..idx])
                        .unwrap_or(stem);
                    if nori_pkg::valid_id(id) {
                        ids.insert(id.to_owned());
                    }
                }
            }
        } else {
            let id = spec.split('@').next().unwrap_or(spec);
            if nori_pkg::valid_id(id) {
                ids.insert(id.to_owned());
            }
        }
    }
    ids.into_iter().collect()
}

/// Running plugins whose processes could block or be invalidated by changing `roots` on disk:
/// the roots themselves plus their dependency/dependent closure.
async fn affected_running_ids(state: &Shared, roots: &[String]) -> Vec<String> {
    let installed = state.packages.list().await;
    let mut adjacency: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pkg in &installed {
        for dep in pkg.dependencies.keys() {
            adjacency.entry(pkg.id.clone()).or_default().push(dep.clone());
            adjacency.entry(dep.clone()).or_default().push(pkg.id.clone());
        }
    }
    let mut seen: BTreeSet<String> = roots.iter().cloned().collect();
    let mut queue: Vec<String> = seen.iter().cloned().collect();
    while let Some(id) = queue.pop() {
        if let Some(next) = adjacency.get(&id) {
            for n in next {
                if seen.insert(n.clone()) {
                    queue.push(n.clone());
                }
            }
        }
    }
    state
        .plugins
        .tracked_ids()
        .await
        .into_iter()
        .filter(|id| seen.contains(id))
        .collect()
}

async fn install_plugins(
    State(state): State<Shared>,
    ApiJson(body): ApiJson<Specs>,
) -> Result<Json<nori_pkg::InstallReport>, ApiError> {
    let _guard = state.plugin_sync.lock().await;
    // Stop any currently running package that this install may overwrite first: on Windows a
    // running plugin's working directory cannot be removed or replaced by `install`.
    for id in candidate_install_ids(&body.specs, &state.config.workspace).await {
        let _ = state.plugins.stop(&id).await;
    }
    let installed = state
        .packages
        .install(&body.specs, &state.config.workspace)
        .await;
    // Even a failed install may have changed part of the store; resync to restore usable plugins.
    sync_plugins_inner(&state, &[]).await;
    let report = installed?;
    let _ = state.plugin_events.send(PluginEvent {
        changes: Vec::new(),
    });
    Ok(Json(report))
}

#[derive(Deserialize)]
struct Ids {
    #[serde(default)]
    ids: Vec<String>,
}

async fn update_plugins(
    State(state): State<Shared>,
    ApiJson(body): ApiJson<Ids>,
) -> Result<Json<nori_pkg::InstallReport>, ApiError> {
    let _guard = state.plugin_sync.lock().await;
    let to_stop = if body.ids.is_empty() {
        state.plugins.running().await
    } else {
        affected_running_ids(&state, &body.ids).await
    };
    for id in to_stop {
        let _ = state.plugins.stop(&id).await;
    }
    let updated = state.packages.update(&body.ids).await;
    sync_plugins_inner(&state, &[]).await;
    let report = updated?;
    let _ = state.plugin_events.send(PluginEvent {
        changes: Vec::new(),
    });
    Ok(Json(report))
}

async fn remove_plugin(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let _guard = state.plugin_sync.lock().await;
    for pid in affected_running_ids(&state, std::slice::from_ref(&id)).await {
        let _ = state.plugins.stop(&pid).await;
    }
    let _ = state.plugins.stop(&id).await;
    let removed = state.packages.remove(&id).await;
    sync_plugins_inner(&state, &[]).await;
    let removed = removed?;
    let _ = state.plugin_events.send(PluginEvent {
        changes: Vec::new(),
    });
    Ok(Json(json!({ "removed": removed })))
}

#[derive(Deserialize)]
struct Enabled {
    enabled: bool,
}

async fn enable_plugin(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    ApiJson(body): ApiJson<Enabled>,
) -> Result<Json<Value>, ApiError> {
    let _guard = state.plugin_sync.lock().await;
    state.packages.set_enabled(&id, body.enabled).await?;
    sync_plugins_inner(&state, &[]).await;
    let _ = state.plugin_events.send(PluginEvent {
        changes: Vec::new(),
    });
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct DirectoryQuery {
    path: Option<String>,
}

/// The directories inside `path`, or inside the server's workspace when no path is given. The UI
/// browses this to choose where a new activity runs.
async fn list_directories(
    State(state): State<Shared>,
    Query(query): Query<DirectoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let wanted = query
        .path
        .map(PathBuf::from)
        .unwrap_or_else(|| state.config.workspace.clone());
    let path = tokio::fs::canonicalize(&wanted)
        .await
        .map_err(|error| bad(format!("{}: {error}", wanted.display())))?;
    let path = clean_verbatim(&path);
    if !path.is_dir() {
        return Err(bad(format!("{} is not a directory", path.display())));
    }
    let mut reader = tokio::fs::read_dir(&path)
        .await
        .map_err(|error| bad(format!("{}: {error}", path.display())))?;
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|error| bad(format!("{}: {error}", path.display())))?
    {
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        // A link is listed when what it points at is a directory.
        let is_dir = if file_type.is_symlink() {
            tokio::fs::metadata(entry.path())
                .await
                .is_ok_and(|meta| meta.is_dir())
        } else {
            file_type.is_dir()
        };
        if is_dir {
            entries.push((
                entry.file_name().to_string_lossy().into_owned(),
                clean_verbatim(&entry.path()),
            ));
        }
    }
    entries.sort_by_key(|(name, _)| name.to_lowercase());
    Ok(Json(json!({
        "path": path.to_string_lossy(),
        "parent": path.parent().map(|parent| parent.to_string_lossy()),
        "entries": entries
            .iter()
            .map(|(name, path)| json!({"name": name, "path": path.to_string_lossy()}))
            .collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
}

async fn search_plugins(
    State(state): State<Shared>,
    query: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Vec<nori_pkg::SearchHit>>, ApiError> {
    let Query(query) = query.map_err(|rejection| ApiError::bad_request(rejection.body_text()))?;
    Ok(Json(state.packages.search(&query.q).await))
}

async fn list_registries(State(state): State<Shared>) -> Json<Vec<nori_pkg::Registry>> {
    Json(state.packages.registries().await)
}

async fn remove_registry(
    State(state): State<Shared>,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<Vec<nori_pkg::Registry>>, ApiError> {
    state.packages.remove_registry(&name).await?;
    Ok(Json(state.packages.registries().await))
}

#[derive(Deserialize)]
struct RegistryBody {
    name: String,
    url: String,
}

async fn add_registry(
    State(state): State<Shared>,
    ApiJson(body): ApiJson<RegistryBody>,
) -> Result<Json<Vec<nori_pkg::Registry>>, ApiError> {
    state.packages.add_registry(&body.name, &body.url).await?;
    Ok(Json(state.packages.registries().await))
}

#[derive(Deserialize)]
struct LinkBody {
    path: PathBuf,
}

async fn link_plugin(
    State(state): State<Shared>,
    ApiJson(body): ApiJson<LinkBody>,
) -> Result<Json<Installed>, ApiError> {
    let _guard = state.plugin_sync.lock().await;
    if let Ok(manifest) = Manifest::read(&body.path).await {
        for pid in affected_running_ids(&state, std::slice::from_ref(&manifest.id)).await {
            let _ = state.plugins.stop(&pid).await;
        }
    }
    let linked = state.packages.link(&body.path).await;
    sync_plugins_inner(&state, &[]).await;
    let installed = linked?;
    let _ = state.plugin_events.send(PluginEvent {
        changes: Vec::new(),
    });
    Ok(Json(installed))
}

async fn link_file(
    State(state): State<Shared>,
    UrlPath((id, file)): UrlPath<(String, String)>,
) -> Response {
    let Some(dir) = state.packages.package_dir(&id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let rel = Path::new(&file);
    if rel.as_os_str().is_empty()
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let path = dir.join(rel);
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mime = match path.extension().and_then(|s| s.to_str()).unwrap_or("") {
                "js" | "mjs" => "text/javascript",
                "css" => "text/css",
                "json" => "application/json",
                "html" => "text/html",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                "wasm" => "application/wasm",
                _ => "application/octet-stream",
            };
            (
                [
                    (axum::http::header::CONTENT_TYPE, mime),
                    (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn clean_verbatim(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

async fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match tokio::fs::rename(from, to).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                let retryable = matches!(error.raw_os_error(), Some(5 | 32 | 33 | 183));
                if !retryable || Instant::now() >= deadline {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    }
}

async fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| "file".into());
    let tmp = path.with_file_name(format!(
        ".{name}.tmp-{}-{nanos}",
        std::process::id()
    ));
    if let Err(error) = tokio::fs::write(&tmp, bytes).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(error);
    }
    if let Err(error) = rename_retry(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(error);
    }
    Ok(())
}

async fn sync_plugins(state: &Shared, restart: &[String]) {
    let _guard = state.plugin_sync.lock().await;
    sync_plugins_inner(state, restart).await;
}

/// Make the running process plugins match the installed, enabled packages. Dependencies start first.
/// Caller must hold `state.plugin_sync`.
async fn sync_plugins_inner(state: &Shared, restart: &[String]) {
    let mut manifests: BTreeMap<String, Manifest> = BTreeMap::new();
    let mut unreadable: Vec<(String, String)> = Vec::new();
    for installed in state.packages.list().await {
        if !installed.enabled {
            continue;
        }
        match state.packages.manifest(&installed.id).await {
            Ok(manifest) if manifest.entry.is_some() => {
                manifests.insert(manifest.id.clone(), manifest);
            }
            Ok(_) => {}
            // A package whose manifest cannot be read is not silently skipped: the plugins page says why.
            Err(error) => unreadable.push((installed.id, format!("清单读取失败：{error}"))),
        }
    }
    let wanted: Vec<String> = manifests.keys().cloned().collect();
    for id in state.plugins.tracked_ids().await {
        if !wanted.contains(&id) {
            let _ = state.plugins.stop(&id).await;
            state.plugin_errors.lock().await.remove(&id);
        }
    }
    {
        let mut errors = state.plugin_errors.lock().await;
        errors.retain(|id, _| wanted.contains(id));
        errors.extend(unreadable);
    }
    for id in dependency_order(&manifests) {
        if !restart.contains(&id) && state.plugins.running().await.contains(&id) {
            continue;
        }
        let manifest = &manifests[&id];
        let Some(dir) = state.packages.package_dir(&id).await else {
            state
                .plugin_errors
                .lock()
                .await
                .insert(id, "包目录不存在".to_owned());
            continue;
        };
        let Some(entry) = manifest.entry.clone() else {
            continue;
        };
        let mut env = entry.env;
        env.insert(
            "NORI_BRIDGE_URL".into(),
            format!("http://127.0.0.1:{}", state.port()),
        );
        env.insert("NORI_HOME".into(),state.config.root.to_string_lossy().into_owned());
        env.insert(
            "NORI_PLUGIN_DATA".into(),
            state
                .config
                .root
                .join("plugin-data")
                .join(&id)
                .to_string_lossy()
                .into_owned(),
        );
        let spec = ProcessPluginSpec {
            id: id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            dir,
            command: entry.command,
            env,
        };
        let started = state.plugins.start(spec).await;
        {
            let mut errors = state.plugin_errors.lock().await;
            match started {
                Ok(()) => {
                    errors.remove(&id);
                }
                Err(error) => {
                    errors.insert(id.clone(), error.to_string());
                }
            }
        }
        // Recheck after a potentially slow start: the package may have been disabled or removed
        // (e.g. by another process writing lock.json) while it was starting.
        let still_enabled = state
            .packages
            .get(&id)
            .await
            .is_some_and(|package| package.enabled);
        if !still_enabled {
            let _ = state.plugins.stop(&id).await;
        }
    }
}

/// Package ids with every dependency before the package that needs it. A cycle is broken by id order.
fn dependency_order(manifests: &BTreeMap<String, Manifest>) -> Vec<String> {
    fn visit(
        id: &str,
        manifests: &BTreeMap<String, Manifest>,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) {
        if visited.contains(id) || !visiting.insert(id.to_owned()) {
            return;
        }
        if let Some(manifest) = manifests.get(id) {
            for dependency in manifest.dependencies.keys() {
                if manifests.contains_key(dependency) {
                    visit(dependency, manifests, visiting, visited, order);
                }
            }
        }
        visiting.remove(id);
        if visited.insert(id.to_owned()) {
            order.push(id.to_owned());
        }
    }
    let mut order = Vec::new();
    let (mut visiting, mut visited) = (BTreeSet::new(), BTreeSet::new());
    for id in manifests.keys() {
        visit(id, manifests, &mut visiting, &mut visited, &mut order);
    }
    order
}

#[cfg(test)]
mod history_replay_tests {
    use super::*;

    #[test]
    fn adjacent_deltas_merge_so_replay_stays_small() {
        let sid = SessionId::new();
        let mut entries = VecDeque::new();
        push_history(&mut entries, AgentEvent::TurnStarted { session_id: sid.clone() });
        for i in 0..20_000 {
            push_history(&mut entries, AgentEvent::ReasoningDelta { session_id: sid.clone(), text: format!("r{i}") });
        }
        for i in 0..5_000 {
            push_history(&mut entries, AgentEvent::TextDelta { session_id: sid.clone(), text: format!("t{i}") });
        }
        push_history(&mut entries, AgentEvent::ToolStarted { session_id: sid.clone(), call: nori_core::ToolCall { id: "c1".into(), name: "bash".into(), arguments: json!({}) } });
        for i in 0..1_000 {
            push_history(&mut entries, AgentEvent::ToolOutput { session_id: sid.clone(), call_id: "c1".into(), chunk: format!("o{i}") });
        }
        assert_eq!(entries.len(), 5, "expected coalesced history entries, got {}", entries.len());
        match &entries[1] {
            AgentEvent::ReasoningDelta { text, .. } => {
                assert_eq!(text.len(), (0..20_000).map(|i| format!("r{i}").len()).sum::<usize>());
            }
            other => panic!("expected reasoning delta, got {other:?}"),
        }
        match &entries[4] {
            AgentEvent::ToolOutput { chunk, .. } => assert!(chunk.starts_with("o0o1o2")),
            other => panic!("expected tool output, got {other:?}"),
        }
    }

    #[test]
    fn verbatim_prefixes_are_stripped() {
        assert_eq!(
            clean_verbatim(Path::new(r"\\?\C:\Users\nori\proj")),
            PathBuf::from(r"C:\Users\nori\proj")
        );
        assert_eq!(
            clean_verbatim(Path::new(r"\\?\UNC\srv\share\proj")),
            PathBuf::from(r"\\srv\share\proj")
        );
        assert_eq!(
            clean_verbatim(Path::new("/home/nori/proj")),
            PathBuf::from("/home/nori/proj")
        );
    }

    #[tokio::test]
    async fn read_log_tail_reads_end_with_multibyte_boundary_and_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        let text = "汉字".repeat(100);
        tokio::fs::write(&path, &text).await.unwrap();
        let (tail, truncated) = read_log_tail(&path, 20).await.unwrap();
        assert!(truncated);
        assert!(tail.ends_with('字'), "expected utf8 content, got {tail}");
        assert!(tail.len() <= 20 * 3, "unexpected tail length {}", tail.len());

        let (all, truncated) = read_log_tail(&path, 10_000).await.unwrap();
        assert_eq!(all, text);
        assert!(!truncated);

        assert!(read_log_tail(&dir.path().join("missing"), 20).await.is_err());
    }

    #[tokio::test]
    async fn atomic_write_replaces_target_without_leaving_tmp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        tokio::fs::write(&path, "old").await.unwrap();
        atomic_write(&path, b"new").await.unwrap();
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "new");
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["settings.json"]);
    }

    #[test]
    fn shutdown_restores_default_signal_dispositions() {
        unsafe {
            signal(2, handle_shutdown_signal as *const () as usize);
            signal(15, handle_shutdown_signal as *const () as usize);
            restore_default_signals();
            // Reading the disposition back via signal() returns the previous handler (0 == SIG_DFL);
            // no signal is ever sent to this test process.
            let prev_int = signal(2, handle_shutdown_signal as *const () as usize);
            let prev_term = signal(15, handle_shutdown_signal as *const () as usize);
            restore_default_signals();
            assert_eq!(prev_int, 0, "SIGINT was not reset to SIG_DFL");
            assert_eq!(prev_term, 0, "SIGTERM was not reset to SIG_DFL");
        }
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;

    #[test]
    fn missing_python_errors_are_excluded_from_unstarted_backfill() {
        let missing_python =
            "插件启动失败: 未检测到可用的 Python 运行环境（需要 Python >= 3.9，推荐 3.11+），插件无法启动。请前往 https://www.python.org/downloads/ 安装 Python";
        assert!(!should_retry_unstarted(Some(missing_python)));
        assert!(!should_retry_unstarted(Some("Python >= 3.9 is required")));
        assert!(should_retry_unstarted(Some("describe timed out after 30s")));
        assert!(should_retry_unstarted(Some("Python >= 3.8 found")));
        assert!(should_retry_unstarted(None));
    }
}
