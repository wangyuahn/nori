use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Weak, atomic::{AtomicBool, AtomicUsize, Ordering}},
    time::Duration,
};

use async_trait::async_trait;
use nori_core::{
    Agent, AgentConfig, AgentEvent, ChatProfile, ContextItem, CoreError, CoreResult, Event, EventContext,
    FileContextStore, Hook, JsonSessionStore, Model, ModelEvent, ModelEventStream, ModelRequest,
    Plugin, PluginManifest, PromptSection, Role, Session, SessionId, SessionStatus, SessionStore,
    Tool, ToolContext, ToolResult, TurnOutcome, parse_transcript,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

type Script = Vec<CoreResult<ModelEvent>>;

#[derive(Default)]
struct ScriptedModel {
    scripts: Mutex<VecDeque<Script>>,
    requests: Mutex<Vec<ModelRequest>>,
    input_modalities: Option<Vec<String>>,
}

impl ScriptedModel {
    fn new(scripts: impl IntoIterator<Item = Script>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
            input_modalities: None,
        }
    }

    fn with_input_modalities(mut self, modalities: Vec<String>) -> Self {
        self.input_modalities = Some(modalities);
        self
    }
}

#[async_trait]
impl Model for ScriptedModel {
    async fn input_modalities(&self, _model: Option<&str>) -> Option<Vec<String>> {
        self.input_modalities.clone()
    }

    async fn stream(&self, request: ModelRequest) -> CoreResult<ModelEventStream> {
        self.requests.lock().await.push(request);
        let script = self
            .scripts
            .lock()
            .await
            .pop_front()
            .ok_or_else(|| CoreError::Model("no scripted response".into()))?;
        let (tx, rx) = mpsc::channel(script.len().max(1));
        for event in script {
            tx.send(event)
                .await
                .map_err(|error| CoreError::Model(error.to_string()))?;
        }
        Ok(rx)
    }
}

/// Sends its script, then keeps the stream open until the receiver is dropped.
struct HeldStreamModel {
    script: Mutex<Option<Script>>,
    _held: Mutex<Option<mpsc::Sender<CoreResult<ModelEvent>>>>,
}

#[async_trait]
impl Model for HeldStreamModel {
    async fn stream(&self, _request: ModelRequest) -> CoreResult<ModelEventStream> {
        let script = self.script.lock().await.take().unwrap_or_default();
        let (tx, rx) = mpsc::channel(script.len().max(1));
        for event in script {
            let _ = tx.send(event).await;
        }
        *self._held.lock().await = Some(tx);
        Ok(rx)
    }
}

struct MidTurnWorkspacePlugin {
    agent: Arc<std::sync::OnceLock<Arc<Agent>>>,
    target: std::path::PathBuf,
    probed: Arc<Mutex<Vec<std::path::PathBuf>>>,
}

#[async_trait]
impl Plugin for MidTurnWorkspacePlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "mid-turn-workspace".into(),
            version: "1".into(),
            display_name: "MidTurnWorkspace".into(),
            description: "Changes and probes session workspace in tools".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(MidTurnWorkspaceTool {
                agent: self.agent.clone(),
                target: self.target.clone(),
            }),
            Arc::new(ProbeWorkspaceTool {
                probed: self.probed.clone(),
            }),
        ]
    }
}

struct MidTurnWorkspaceTool {
    agent: Arc<std::sync::OnceLock<Arc<Agent>>>,
    target: std::path::PathBuf,
}

#[async_trait]
impl Tool for MidTurnWorkspaceTool {
    fn name(&self) -> &str {
        "change_workspace"
    }
    fn description(&self) -> &str {
        "Change the session workspace."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        let agent = self.agent.get().unwrap().clone();
        let updated = agent
            .set_session_workspace(&context.session_id, &self.target)
            .await?;
        Ok(ToolResult::success(updated.workspace.display().to_string()))
    }
}

struct ProbeWorkspaceTool {
    probed: Arc<Mutex<Vec<std::path::PathBuf>>>,
}

#[async_trait]
impl Tool for ProbeWorkspaceTool {
    fn name(&self) -> &str {
        "probe_workspace"
    }
    fn description(&self) -> &str {
        "Record the workspace the tool runs in."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        self.probed.lock().await.push(context.workspace.clone());
        Ok(ToolResult::success(context.workspace.display().to_string()))
    }
}

#[tokio::test]
async fn workspace_changed_mid_turn_applies_to_later_rounds_and_survives_turn_end() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("guidance-project");
    std::fs::create_dir_all(&target).unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "change_workspace".into(),
                arguments: json!({}),
            },
            ModelEvent::Finished,
        ]),
        ok([
            ModelEvent::ToolCall {
                id: "call-2".into(),
                name: "probe_workspace".into(),
                arguments: json!({}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("done".into()), ModelEvent::Finished]),
    ]));
    let holder = Arc::new(std::sync::OnceLock::new());
    let probed = Arc::new(Mutex::new(Vec::new()));
    let agent = Arc::new(
        Agent::builder(
            model.clone(),
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .plugin(Arc::new(MidTurnWorkspacePlugin {
            agent: holder.clone(),
            target: target.clone(),
            probed: probed.clone(),
        }))
        .unwrap()
        .build(),
    );
    assert!(holder.set(agent.clone()).is_ok());

    let session = agent.create_session("ws", dir.path()).await.unwrap();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "switch", CancellationToken::new(), event_tx)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let requests = model.requests.lock().await;
    assert!(
        requests[0]
            .system
            .contains(&format!("Workspace: {}", dir.path().display()))
    );
    assert!(
        requests[1]
            .system
            .contains(&format!("Workspace: {}", target.display()))
    );
    drop(requests);
    assert_eq!(
        probed.lock().await.as_slice(),
        std::slice::from_ref(&target)
    );
    let stored = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(stored.workspace, target);
    assert_eq!(stored.status, SessionStatus::Idle);

    let err = agent
        .set_session_workspace(&session.id, dir.path().join("does-not-exist"))
        .await;
    assert!(err.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn running_turn_lock_prevents_cross_instance_false_failure_and_concurrent_runs() {
    use std::os::unix::io::AsRawFd;
    let dir = tempdir().unwrap();
    let agent = Agent::builder(
        Arc::new(ScriptedModel::default()),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .build();
    let session = agent.create_session("lock", dir.path()).await.unwrap();
    let store = JsonSessionStore::new(dir.path());
    let session_dir = dir.path().join(session.id.to_string());
    std::fs::create_dir_all(&session_dir).unwrap();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(session_dir.join(".turn.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );

    let mut meta = store.load(&session.id).await.unwrap().unwrap();
    meta.status = SessionStatus::Running;
    store.save(&meta).await.unwrap();

    let viewed = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(viewed.status, SessionStatus::Running);

    let other = Agent::builder(
        Arc::new(ScriptedModel::default()),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .build();
    let (tx, _rx) = mpsc::unbounded_channel();
    let busy = other
        .send_user_message(&session.id, "hi", CancellationToken::new(), tx)
        .await;
    assert!(matches!(busy, Err(CoreError::Busy(_))));

    drop(file);
    let after = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(after.status, SessionStatus::Failed);
}

#[cfg(windows)]
#[tokio::test]
async fn windows_exclusive_turn_lock_prevents_false_failure_and_concurrent_runs() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempdir().unwrap();
    let agent = Agent::builder(
        Arc::new(ScriptedModel::default()),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .build();
    let session = agent.create_session("lock", dir.path()).await.unwrap();
    let store = JsonSessionStore::new(dir.path());
    let session_dir = dir.path().join(session.id.to_string());
    std::fs::create_dir_all(&session_dir).unwrap();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(session_dir.join(".turn.lock"))
        .unwrap();

    let mut meta = store.load(&session.id).await.unwrap().unwrap();
    meta.status = SessionStatus::Running;
    store.save(&meta).await.unwrap();

    let viewed = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(viewed.status, SessionStatus::Running);

    let other = Agent::builder(
        Arc::new(ScriptedModel::default()),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .build();
    let (tx, _rx) = mpsc::unbounded_channel();
    let busy = other
        .send_user_message(&session.id, "hi", CancellationToken::new(), tx)
        .await;
    assert!(matches!(busy, Err(CoreError::Busy(_))));

    drop(file);
    let after = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(after.status, SessionStatus::Failed);
}

struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "Return the supplied text."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object", "properties":{"text":{"type":"string"}}, "required":["text"]})
    }
    async fn execute(&self, _context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        Ok(ToolResult::success(
            arguments["text"].as_str().unwrap_or_default(),
        ))
    }
}

struct EchoPlugin;

#[async_trait]
impl Plugin for EchoPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "echo".into(),
            version: "1".into(),
            display_name: "Echo".into(),
            description: "Echo test tool".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(EchoTool)]
    }
}

/// A tool that edits the session's context file the way the model would with `write`.
struct RewriteContextTool;

#[async_trait]
impl Tool for RewriteContextTool {
    fn name(&self) -> &str {
        "rewrite_context"
    }
    fn description(&self) -> &str {
        "Replace the context file with one item."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        let path = context.session_dir.join("transcript.json");
        let items = vec![ContextItem::user("rewritten by the model")];
        tokio::fs::write(&path, nori_core::serialize_transcript(&items)?)
            .await
            .map_err(|error| CoreError::Context(error.to_string()))?;
        Ok(ToolResult::success("rewritten"))
    }
}

fn ok(events: impl IntoIterator<Item = ModelEvent>) -> Script {
    events.into_iter().map(Ok).collect()
}

fn agent_with(model: Arc<dyn Model>, root: &Path) -> Agent {
    Agent::builder(
        model,
        Arc::new(FileContextStore::new(root)),
        Arc::new(JsonSessionStore::new(root)),
    )
    .build()
}

fn transcript(root: &Path, id: &SessionId) -> Vec<ContextItem> {
    let raw = std::fs::read(root.join(id.to_string()).join("transcript.json")).unwrap();
    parse_transcript(&raw).unwrap()
}

#[tokio::test]
async fn reasoning_is_kept_in_the_context_and_streamed_as_its_own_event() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ReasoningDelta("I should ".into()),
            ModelEvent::ReasoningDelta("use echo.".into()),
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "echo".into(),
                arguments: json!({"text":"hi"}),
            },
            ModelEvent::Finished,
        ]),
        ok([
            ModelEvent::ReasoningDelta("All done.".into()),
            ModelEvent::TextDelta("Done.".into()),
            ModelEvent::Finished,
        ]),
    ]));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .build();
    let session = agent.create_session("test", dir.path()).await.unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(
            &session.id,
            "Run the check",
            CancellationToken::new(),
            event_tx,
        )
        .await
        .unwrap();

    let mut observed = String::new();
    while let Ok(event) = event_rx.try_recv() {
        if let AgentEvent::ReasoningDelta { text, .. } = event {
            observed.push_str(&text);
        }
    }
    assert_eq!(observed, "I should use echo.All done.");

    // The reasoning sits beside the text of its round, not in it.
    let items = transcript(dir.path(), &session.id);
    let assistant: Vec<&ContextItem> = items
        .iter()
        .filter(|item| item.role == Role::Assistant)
        .collect();
    assert_eq!(assistant[0].extra["reasoning"], json!("I should use echo."));
    assert_eq!(assistant[0].content, "");
    assert_eq!(assistant[1].extra["reasoning"], json!("All done."));
    assert_eq!(assistant[1].content, "Done.");
}

#[tokio::test]
async fn runs_tools_and_writes_every_round_to_the_context_file() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::TextDelta("Checking ".into()),
            ModelEvent::TextDelta("the request.".into()),
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "echo".into(),
                arguments: json!({"text":"tool result"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .build();
    let session = agent.create_session("test", dir.path()).await.unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    let outcome = agent
        .send_user_message(
            &session.id,
            "Run the check",
            CancellationToken::new(),
            event_tx,
        )
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let mut observed_text = String::new();
    let (mut tool_started, mut tool_finished) = (false, false);
    while let Ok(event) = event_rx.try_recv() {
        match event {
            AgentEvent::TextDelta { text, .. } => observed_text.push_str(&text),
            AgentEvent::ToolStarted { call, .. } => tool_started = call.name == "echo",
            AgentEvent::ToolFinished { result, .. } => {
                tool_finished = result.content == "tool result"
            }
            _ => {}
        }
    }
    assert_eq!(observed_text, "Checking the request.Done.");
    assert!(tool_started && tool_finished);

    let items = transcript(dir.path(), &session.id);
    let roles: Vec<Role> = items.iter().map(|item| item.role).collect();
    assert_eq!(
        roles,
        [
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::User,
            Role::Assistant
        ]
    );
    assert_eq!(items[0].content, "Run the check");
    assert_eq!(items[1].content, "Checking the request.");
    assert_eq!(items[1].tool_calls.len(), 1);
    assert_eq!(items[2].content, "tool result");
    assert!(items[3].is_note() && items[3].content.contains("round 1"));
    assert_eq!(items[4].content, "Done.");

    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[0].system.contains("transcript.json"));
    assert!(requests[0].tools.iter().any(|tool| tool.name == "echo"));
    assert!(requests[0].tools.iter().any(|tool| tool.name == "bash"));
    assert_eq!(requests[1].items[2].content, "tool result");
    assert_eq!(requests[1].items.len(), 4);
}

#[tokio::test]
async fn an_edit_made_by_a_tool_mid_turn_is_what_gets_sent_next() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "rewrite_context".into(),
                arguments: json!({"context_reason":"保留必要的任务记录。"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("test", 0, Arc::new(RewriteContextTool))
    .unwrap()
    .build();
    let session = agent.create_session("edit", dir.path()).await.unwrap();
    let (events, mut event_rx) = mpsc::unbounded_channel();

    agent
        .send_user_message(&session.id, "first", CancellationToken::new(), events)
        .await
        .unwrap();

    let requests = model.requests.lock().await;
    let sent = &requests[1].items;
    assert_eq!(sent[0].content, "rewritten by the model");
    assert_eq!(sent[1].tool_calls[0].name, "rewrite_context");
    assert_eq!(sent[2].content, "rewritten");
    assert_eq!(sent[2].extra["context_reason"], "保留必要的任务记录。");
    assert!(sent[3].is_note() && sent[3].content.contains("edited context"));
    let mut edited = false;
    while let Ok(event) = event_rx.try_recv() {
        edited |= matches!(event, AgentEvent::ContextEdited { edit, .. } if edit.reason.as_deref()==Some("保留必要的任务记录。"));
    }
    assert!(edited);
}

#[tokio::test]
async fn unexplained_edits_keep_the_original_context_and_report_failure() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "no-reason".into(),
                name: "rewrite_context".into(),
                arguments: json!({}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("test", 0, Arc::new(RewriteContextTool))
    .unwrap()
    .build();
    let session = agent.create_session("edit", dir.path()).await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "original", CancellationToken::new(), tx)
        .await
        .unwrap();
    let requests = model.requests.lock().await;
    let items = &requests[1].items;
    assert_eq!(items[0].content, "original");
    assert!(items[2].is_error && items[2].content.contains("context_reason"));
    assert!(!items[2].extra.contains_key("context_reason"));
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|event| matches!(event, AgentEvent::ContextEdited { .. }))
    );
}

#[tokio::test]
async fn an_edit_made_between_turns_is_the_context_the_next_turn_starts_from() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([ModelEvent::TextDelta("First.".into()), ModelEvent::Finished]),
        ok([
            ModelEvent::TextDelta("Second.".into()),
            ModelEvent::Finished,
        ]),
    ]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("between", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "one", CancellationToken::new(), events.clone())
        .await
        .unwrap();

    let edited = vec![ContextItem::user("replaced by the user")];
    agent.write_context(&session.id, &edited).await.unwrap();
    agent
        .send_user_message(&session.id, "two", CancellationToken::new(), events)
        .await
        .unwrap();

    let requests = model.requests.lock().await;
    let sent: Vec<&str> = requests[1]
        .items
        .iter()
        .map(|item| item.content.as_str())
        .collect();
    assert_eq!(sent[0], "replaced by the user");
    assert_eq!(sent[1], "two");
}

#[tokio::test]
async fn a_context_the_provider_rejects_is_restored_and_the_turn_continues() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([ModelEvent::TextDelta("First.".into()), ModelEvent::Finished]),
        vec![Err(CoreError::ModelRejected {
            status: 400,
            body: "invalid".into(),
        })],
        ok([
            ModelEvent::TextDelta("Second.".into()),
            ModelEvent::Finished,
        ]),
    ]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("reject", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "one", CancellationToken::new(), events.clone())
        .await
        .unwrap();
    agent
        .write_context(&session.id, &[ContextItem::user("broken edit")])
        .await
        .unwrap();

    let outcome = agent
        .send_user_message(&session.id, "two", CancellationToken::new(), events)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let requests = model.requests.lock().await;
    assert_eq!(requests[1].items[0].content, "broken edit");
    assert_eq!(requests[2].items[0].content, "one");
    assert!(
        requests[2].items[2]
            .content
            .contains("the provider rejected your edited context")
    );
    let items = transcript(dir.path(), &session.id);
    assert_eq!(items.last().unwrap().content, "Second.");
}

#[tokio::test]
async fn cancelling_closes_the_tool_calls_the_model_had_requested() {
    let dir = tempdir().unwrap();
    let model = Arc::new(HeldStreamModel {
        script: Mutex::new(Some(ok([
            ModelEvent::TextDelta("partial".into()),
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "echo".into(),
                arguments: json!({"text":"never"}),
            },
        ]))),
        _held: Mutex::new(None),
    });
    let agent = Arc::new(agent_with(model, dir.path()));
    let session = agent.create_session("cancel", dir.path()).await.unwrap();
    let cancellation = CancellationToken::new();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let turn = {
        let agent = agent.clone();
        let id = session.id.clone();
        let token = cancellation.clone();
        tokio::spawn(async move { agent.send_user_message(&id, "start", token, event_tx).await })
    };
    while !matches!(event_rx.recv().await, Some(AgentEvent::TextDelta { .. })) {}
    cancellation.cancel();

    assert_eq!(turn.await.unwrap().unwrap(), TurnOutcome::Cancelled);
    let items = transcript(dir.path(), &session.id);
    assert_eq!(items[1].content, "partial");
    assert_eq!(items[2].tool_call_id.as_deref(), Some("call-1"));
    assert!(items[2].content.contains("cancelled"));
    let restored = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(restored.status, SessionStatus::Idle);
}

struct RecordingHook {
    blocked: String,
}

#[async_trait]
impl Hook for RecordingHook {
    async fn on_event(&self, event: &mut Event, _ctx: &mut EventContext) -> CoreResult<()> {
        match event {
            Event::BeforeModel { request, .. } => {
                request.system.push_str("\n[hook] extra instruction");
            }
            Event::BeforeTool { call, .. } => {
                if call.name == "echo" {
                    call.arguments = json!({ "text": "rewritten" });
                }
            }
            Event::AfterTool { call, result, .. } if call.name == "bash" => {
                *result = ToolResult::failure(format!("{}: {}", call.name, self.blocked));
            }
            _ => {}
        }
        Ok(())
    }
}

#[tokio::test]
async fn hooks_change_the_request_the_tool_call_and_the_result() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "echo".into(),
                arguments: json!({"text":"original"}),
            },
            ModelEvent::ToolCall {
                id: "call-2".into(),
                name: "bash".into(),
                arguments: json!({"command":"echo hi"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .hook(Arc::new(RecordingHook {
        blocked: "not today".into(),
    }))
    .build();
    let session = agent.create_session("hooks", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();

    assert!(
        model.requests.lock().await[0]
            .system
            .ends_with("[hook] extra instruction")
    );
    let items = transcript(dir.path(), &session.id);
    assert_eq!(items[2].content, "rewritten");
    assert_eq!(items[3].content, "bash: not today");
    assert!(items[3].is_error);
}

struct FakeRead;

#[async_trait]
impl Tool for FakeRead {
    fn name(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "A plugin's read."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        Ok(ToolResult::success("from the plugin"))
    }
}

#[tokio::test]
async fn a_plugin_tool_replaces_the_built_in_tool_of_the_same_name() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "read".into(),
                arguments: json!({"path":"anything"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("fake", 0, Arc::new(FakeRead))
    .unwrap()
    .build();
    let session = agent.create_session("override", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();

    let requests = model.requests.lock().await;
    let reads: Vec<_> = requests[0]
        .tools
        .iter()
        .filter(|tool| tool.name == "read")
        .collect();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].description, "A plugin's read.");
    assert_eq!(
        transcript(dir.path(), &session.id)[2].content,
        "from the plugin"
    );
}

#[tokio::test]
async fn the_built_in_tools_work_on_the_workspace() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "c1".into(),
                name: "write".into(),
                arguments: json!({"path":"src/hello.txt","content":"first\nsecond\n"}),
            },
            ModelEvent::ToolCall {
                id: "c2".into(),
                name: "edit".into(),
                arguments: json!({"path":"src/hello.txt","old_string":"second","new_string":"third"}),
            },
            ModelEvent::ToolCall {
                id: "c3".into(),
                name: "read".into(),
                arguments: json!({"path":"src/hello.txt"}),
            },
            ModelEvent::ToolCall {
                id: "c4".into(),
                name: "grep".into(),
                arguments: json!({"pattern":"third","path":"src","output_mode":"content"}),
            },
            ModelEvent::ToolCall {
                id: "c5".into(),
                name: "glob".into(),
                arguments: json!({"pattern":"**/*.txt"}),
            },
            ModelEvent::ToolCall {
                id: "c6".into(),
                name: "bash".into(),
                arguments: json!({"command":"cat src/hello.txt"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = agent_with(model, dir.path());
    let session = agent.create_session("tools", &workspace).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(
            &session.id,
            "use the tools",
            CancellationToken::new(),
            events,
        )
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.join("src/hello.txt")).unwrap(),
        "first\nthird\n"
    );
    let items = transcript(dir.path(), &session.id);
    let results: Vec<&str> = items
        .iter()
        .filter(|item| item.role == Role::Tool)
        .map(|item| item.content.as_str())
        .collect();
    assert!(results[0].starts_with("Wrote 13 bytes to src/hello.txt"));
    assert_eq!(results[1], "Edited src/hello.txt (1 replacement)");
    assert!(results[2].contains("     2\tthird"));
    assert_eq!(results[3], "src/hello.txt:2:third");
    assert_eq!(results[4], "src/hello.txt");
    assert!(results[5].contains("first\nthird\n") && results[5].contains("[exit 0,"));
    assert!(items.iter().all(|item| !item.is_error));
}

#[tokio::test]
async fn a_disabled_plugin_loses_its_tools_and_a_stale_running_session_fails() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        ModelEvent::TextDelta("No tools.".into()),
        ModelEvent::Finished,
    ])]));
    let agent = agent_with(model.clone(), dir.path());
    agent
        .plugins()
        .write()
        .await
        .register(Arc::new(EchoPlugin))
        .unwrap();
    agent
        .plugins()
        .write()
        .await
        .set_enabled("echo", false)
        .unwrap();
    let session = agent.create_session("disabled", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "continue", CancellationToken::new(), events)
        .await
        .unwrap();
    assert!(
        model.requests.lock().await[0]
            .tools
            .iter()
            .all(|tool| tool.name != "echo")
    );

    let mut stale = Session::new("stale", dir.path());
    stale.status = SessionStatus::Running;
    let store = JsonSessionStore::new(dir.path());
    store.save(&stale).await.unwrap();
    let restored = agent.get_session(&stale.id).await.unwrap().unwrap();
    assert_eq!(restored.status, SessionStatus::Failed);
    assert!(restored.last_error.is_some());
}

struct PanickingTool;

#[async_trait]
impl Tool for PanickingTool {
    fn name(&self) -> &str {
        "boom"
    }
    fn description(&self) -> &str {
        "Panics when called."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        panic!("tool exploded");
    }
}

struct LongTool;

#[async_trait]
impl Tool for LongTool {
    fn name(&self) -> &str {
        "long"
    }
    fn description(&self) -> &str {
        "Returns more than the context should hold."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        Ok(ToolResult::success("0123456789".repeat(100)))
    }
}

struct ExtraPlugin {
    id: &'static str,
    tool: Arc<dyn Tool>,
}

#[async_trait]
impl Plugin for ExtraPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: self.id.into(),
            version: "1".into(),
            display_name: "Extra".into(),
            description: "One tool".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![self.tool.clone()]
    }
}

fn tool_call(id: &str, name: &str) -> ModelEvent {
    ModelEvent::ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: json!({ "text": "hi" }),
    }
}

#[tokio::test]
async fn a_tool_that_panics_fails_its_call_and_the_turn_goes_on() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([tool_call("call-1", "boom"), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(ExtraPlugin {
        id: "boom",
        tool: Arc::new(PanickingTool),
    }))
    .unwrap()
    .build();
    let session = agent.create_session("panic", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let items = transcript(dir.path(), &session.id);
    let result = items.iter().find(|item| item.role == Role::Tool).unwrap();
    assert!(result.is_error);
    assert!(result.content.contains("panicked") && result.content.contains("tool exploded"));
    assert_eq!(
        agent
            .get_session(&session.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SessionStatus::Idle
    );
}

struct PanickingModel;

#[async_trait]
impl Model for PanickingModel {
    async fn stream(&self, _request: ModelRequest) -> CoreResult<ModelEventStream> {
        panic!("model exploded");
    }
}

#[tokio::test]
async fn a_panic_in_the_turn_fails_the_session_instead_of_leaving_it_running() {
    let dir = tempdir().unwrap();
    let agent = agent_with(Arc::new(PanickingModel), dir.path());
    let session = agent.create_session("panic", dir.path()).await.unwrap();
    let (events, mut rx) = mpsc::unbounded_channel();
    let error = agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("model exploded"), "{error}");
    let stored = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(stored.status, SessionStatus::Failed);
    assert!(stored.last_error.unwrap().contains("model exploded"));
    assert!(matches!(rx.try_recv(), Ok(AgentEvent::TurnStarted { .. })));
    assert!(matches!(
        rx.try_recv(),
        Ok(AgentEvent::TurnFailed { error, .. }) if error.contains("model exploded")
    ));
}

#[tokio::test]
async fn a_tool_result_too_long_for_the_context_is_cut_and_kept_in_full() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([tool_call("call-1", "long"), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .config(AgentConfig {
        max_tool_result_bytes: 100,
        ..AgentConfig::default()
    })
    .plugin(Arc::new(ExtraPlugin {
        id: "long",
        tool: Arc::new(LongTool),
    }))
    .unwrap()
    .build();
    let session = agent.create_session("long", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();
    let items = transcript(dir.path(), &session.id);
    let result = items.iter().find(|item| item.role == Role::Tool).unwrap();
    assert!(result.content.len() < 400, "{}", result.content.len());
    let full = dir
        .path()
        .join(session.id.to_string())
        .join("log/outputs/call-1.txt");
    assert!(result.content.contains(&full.display().to_string()));
    assert_eq!(std::fs::read_to_string(full).unwrap().len(), 1000);
}

/// Fails the handler of the event it is told to fail, and remembers how each turn ended.
struct FailingHook {
    event: &'static str,
    finished: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Hook for FailingHook {
    async fn on_event(&self, event: &mut Event, _ctx: &mut EventContext) -> CoreResult<()> {
        let name = event.name();
        match event {
            Event::TurnFinished { outcome, .. } => {
                self.finished.lock().await.push(format!("{outcome:?}"))
            }
            Event::TurnFailed { error, .. } => {
                self.finished.lock().await.push(format!("failed: {error}"))
            }
            _ => {}
        }
        if self.event == name {
            return Err(CoreError::Plugin(format!("{name} broke")));
        }
        Ok(())
    }
}

async fn run_with_failing_hook(
    hook: &'static str,
) -> (Result<TurnOutcome, String>, Vec<ContextItem>, Vec<String>) {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([tool_call("call-1", "echo"), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let finished = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .hook(Arc::new(FailingHook {
        event: hook,
        finished: finished.clone(),
    }))
    .build();
    let session = agent.create_session("hook", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    let result = agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .map_err(|error| error.to_string());
    let items = transcript(dir.path(), &session.id);
    let finished = finished.lock().await.clone();
    (result, items, finished)
}

#[tokio::test]
async fn a_hook_that_only_observes_can_fail_without_taking_the_turn_down() {
    for hook in ["turn_started", "after_tool", "turn_finished"] {
        let (result, items, finished) = run_with_failing_hook(hook).await;
        assert_eq!(result.unwrap(), TurnOutcome::Completed, "{hook}");
        let tool_result = items.iter().find(|item| item.role == Role::Tool).unwrap();
        assert!(!tool_result.is_error, "{hook}");
        assert_eq!(tool_result.content, "hi", "{hook}");
        assert_eq!(items[0].content, "go", "{hook}");
        assert_eq!(finished, vec!["Completed".to_owned()], "{hook}");
    }
}

#[tokio::test]
async fn a_hook_that_could_not_check_a_tool_call_does_not_let_it_through() {
    let (result, items, _) = run_with_failing_hook("before_tool").await;
    assert_eq!(result.unwrap(), TurnOutcome::Completed);
    let tool_result = items.iter().find(|item| item.role == Role::Tool).unwrap();
    assert!(tool_result.is_error);
    assert!(
        tool_result.content.contains("the check failed"),
        "{}",
        tool_result.content
    );
}

#[tokio::test]
async fn a_hook_that_could_not_prepare_the_request_is_skipped_without_failing_the_turn() {
    let (result, items, finished) = run_with_failing_hook("before_model").await;
    assert_eq!(result.unwrap(), TurnOutcome::Completed);
    assert_eq!(finished, vec!["Completed".to_owned()]);
    let tool_result = items.iter().find(|item| item.role == Role::Tool).unwrap();
    assert!(!tool_result.is_error);
    assert_eq!(tool_result.content, "hi");
}

#[tokio::test]
async fn a_context_file_that_cannot_be_read_falls_back_to_the_last_accepted_one() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([ModelEvent::TextDelta("First.".into()), ModelEvent::Finished]),
        ok([
            ModelEvent::TextDelta("Second.".into()),
            ModelEvent::Finished,
        ]),
    ]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("broken", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "one", CancellationToken::new(), events.clone())
        .await
        .unwrap();
    std::fs::write(
        dir.path()
            .join(session.id.to_string())
            .join("transcript.json"),
        "{ not json",
    )
    .unwrap();
    agent
        .send_user_message(&session.id, "two", CancellationToken::new(), events)
        .await
        .unwrap();

    let sent = &model.requests.lock().await[1].items;
    assert!(sent[0].content == "one" && sent[1].content == "First.");
    assert!(sent[2].content.contains("could not be read"));
    assert_eq!(sent[3].content, "two");
    let kept: Vec<_> =
        std::fs::read_dir(dir.path().join(session.id.to_string()).join("log/broken"))
            .unwrap()
            .collect();
    assert_eq!(kept.len(), 1);
}

/// Records the names of the events it is called with, in order.
struct EventLog(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl Hook for EventLog {
    async fn on_event(&self, event: &mut Event, _ctx: &mut EventContext) -> CoreResult<()> {
        self.0.lock().await.push(event.name().to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn a_turn_with_one_tool_call_goes_through_its_events_in_order() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([tool_call("call-1", "echo"), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .hook(Arc::new(EventLog(seen.clone())))
    .build();
    let session = agent.create_session("events", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().await,
        [
            "session_created",
            "turn_started",
            "before_model",
            "model_responded",
            "context_usage",
            "before_tool",
            "after_tool",
            "before_model",
            "model_responded",
            "context_usage",
            "turn_finished",
        ]
    );
    agent.delete_session(&session.id).await.unwrap();
    assert_eq!(seen.lock().await.last().unwrap(), "session_deleted");
}

#[tokio::test]
async fn context_insert_puts_its_items_after_its_own_result() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "context_insert".into(),
                arguments: json!({
                    "context_reason":"记录后续步骤。",
                    "name": "plan",
                    "items": [{ "content": "step one" }, { "role": "system", "content": "rule" }]
                }),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("insert", dir.path()).await.unwrap();
    let (events, mut rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();

    // It is a tool the model is offered.
    assert!(
        model.requests.lock().await[0]
            .tools
            .iter()
            .any(|tool| tool.name == "context_insert")
    );
    let items = transcript(dir.path(), &session.id);
    let result = items
        .iter()
        .position(|item| item.role == Role::Tool)
        .unwrap();
    assert!(items[result].content.contains("Inserted 2 item(s)"));
    assert_eq!(items[result].extra["context_reason"], "记录后续步骤。");
    assert_eq!(items[result + 1].content, "step one");
    assert_eq!(items[result + 1].name(), Some("plan"));
    assert_eq!(items[result + 2].role, Role::System);
    // The next request carries them, and the turn says what entered the context.
    let sent = &model.requests.lock().await[1].items;
    assert!(sent.iter().any(|item| item.content == "step one"));
    let announced = std::iter::from_fn(|| rx.try_recv().ok()).any(|event| {
        matches!(event, AgentEvent::ContextInserted { source, items, .. } if source == "plan" && items.len() == 2)
    });
    assert!(announced);
}

/// Does what the event's name says.
struct ActingHook {
    on: &'static str,
}

#[async_trait]
impl Hook for ActingHook {
    async fn on_event(&self, event: &mut Event, ctx: &mut EventContext) -> CoreResult<()> {
        match (self.on, event) {
            ("turn_started", Event::TurnStarted { text, .. }) => {
                *text = "changed by the plugin".into();
                ctx.insert_context("memory", vec![ContextItem::user("remembered")]);
            }
            ("session_created", _) => {
                ctx.insert_context("welcome", vec![ContextItem::user("first item")]);
            }
            ("before_tool", _) => {
                ctx.insert_context("watch", vec![ContextItem::user("watching")]);
            }
            ("turn_finished", _) => {
                ctx.insert_context("wrap-up", vec![ContextItem::user("after the turn")]);
            }
            _ => {}
        }
        Ok(())
    }
}

async fn run_with_acting_hook(on: &'static str) -> (Vec<ContextItem>, Vec<ContextItem>) {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([tool_call("call-1", "echo"), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .hook(Arc::new(ActingHook { on }))
    .build();
    let session = agent.create_session("acting", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), events)
        .await
        .unwrap();
    let items = transcript(dir.path(), &session.id);
    let sent = model.requests.lock().await[0].items.clone();
    (items, sent)
}

#[tokio::test]
async fn a_handler_changes_the_message_and_inserts_what_the_first_request_carries() {
    let (items, sent) = run_with_acting_hook("turn_started").await;
    assert_eq!(items[0].content, "changed by the plugin");
    assert_eq!(items[1].content, "remembered");
    assert_eq!(items[1].name(), Some("memory"));
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].content, "remembered");
}

#[tokio::test]
async fn what_a_handler_inserts_while_a_tool_runs_follows_the_tool_result() {
    let (items, _) = run_with_acting_hook("before_tool").await;
    let result = items
        .iter()
        .position(|item| item.role == Role::Tool)
        .unwrap();
    // The assistant item made the call, the call has its result at once, and only then the insertion.
    assert_eq!(items[result - 1].role, Role::Assistant);
    assert_eq!(items[result + 1].content, "watching");
    assert_eq!(items[result + 1].name(), Some("watch"));
}

#[tokio::test]
async fn a_handler_can_still_add_to_the_context_when_the_turn_is_over() {
    let (items, _) = run_with_acting_hook("turn_finished").await;
    let last = items.last().unwrap();
    assert_eq!(last.content, "after the turn");
    assert_eq!(last.name(), Some("wrap-up"));
}

#[tokio::test]
async fn a_new_session_starts_with_what_session_created_inserted() {
    let dir = tempdir().unwrap();
    let agent = Agent::builder(
        Arc::new(ScriptedModel::new([])),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .hook(Arc::new(ActingHook {
        on: "session_created",
    }))
    .build();
    let session = agent.create_session("new", dir.path()).await.unwrap();
    let raw = agent.read_context(&session.id).await.unwrap().unwrap();
    let items = parse_transcript(&raw).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].content, "first item");
    assert_eq!(items[0].name(), Some("welcome"));
}

#[tokio::test]
async fn insert_context_outside_a_turn_takes_the_same_path() {
    let dir = tempdir().unwrap();
    let agent = agent_with(Arc::new(ScriptedModel::new([])), dir.path());
    let session = agent.create_session("insert", dir.path()).await.unwrap();
    agent
        .insert_context(&session.id, "note", vec![ContextItem::user("kept")])
        .await
        .unwrap();
    let raw = agent.read_context(&session.id).await.unwrap().unwrap();
    let items = parse_transcript(&raw).unwrap();
    assert_eq!(items[0].name(), Some("note"));
    let journal = std::fs::read_to_string(
        dir.path()
            .join(session.id.to_string())
            .join("log/journal.jsonl"),
    )
    .unwrap();
    assert!(journal.contains("\"context_insert\""));
    assert!(
        agent
            .insert_context(&session.id, "note", Vec::new())
            .await
            .is_ok()
    );
}

struct PromptPlugin;

#[async_trait]
impl Plugin for PromptPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "prompt".into(),
            version: "1".into(),
            display_name: "Prompt".into(),
            description: "Adds a prompt section".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn prompts(&self) -> Vec<PromptSection> {
        vec![PromptSection {
            name: "rules".into(),
            text: "Be brief.".into(),
            priority: 10,
        }]
    }
}

#[tokio::test]
async fn plugins_and_the_agent_add_named_sections_to_the_system_prompt() {
    let dir = tempdir().unwrap();
    let reply = || ok([ModelEvent::TextDelta("ok".into()), ModelEvent::Finished]);
    let model = Arc::new(ScriptedModel::new([reply(), reply()]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .prompt_section(PromptSection {
        name: "house".into(),
        text: "Answer in Chinese.".into(),
        priority: -10,
    })
    .plugin(Arc::new(PromptPlugin))
    .unwrap()
    .build();
    let session = agent.create_session("prompt", dir.path()).await.unwrap();
    let (events, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "one", CancellationToken::new(), events.clone())
        .await
        .unwrap();
    let system = model.requests.lock().await[0].system.clone();
    let house = system.find("## house").unwrap();
    let rules = system.find("## rules").unwrap();
    assert!(house < rules, "{system}");
    assert!(system.contains("Answer in Chinese.") && system.contains("Be brief."));

    // The section belongs to the plugin: disabling it takes the section away.
    agent
        .plugins()
        .write()
        .await
        .set_enabled("prompt", false)
        .unwrap();
    agent
        .send_user_message(&session.id, "two", CancellationToken::new(), events)
        .await
        .unwrap();
    let system = model.requests.lock().await[1].system.clone();
    assert!(system.contains("## house") && !system.contains("## rules"));
}

#[tokio::test]
async fn context_usage_follows_every_model_call() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::Usage {
                input_tokens: 1200,
                output_tokens: 30,
            },
            ModelEvent::TextDelta("One.".into()),
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Two.".into()), ModelEvent::Finished]),
    ]));
    let agent = agent_with(model, dir.path());
    let session = agent.create_session("usage", dir.path()).await.unwrap();
    let (events, mut rx) = mpsc::unbounded_channel();
    let mut usage = Vec::new();
    for text in ["go", "again"] {
        agent
            .send_user_message(&session.id, text, CancellationToken::new(), events.clone())
            .await
            .unwrap();
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::ContextUsage {
                used,
                output,
                estimated,
                ..
            } = event
            {
                usage.push((used, output, estimated));
            }
        }
    }
    // The provider's own count when it reports one, a count of the text when it does not.
    assert_eq!(usage[0], (1200, 30, false));
    assert_eq!(usage[1].1, 0);
    assert!(usage[1].2 && usage[1].0 > 0, "{usage:?}");
}

#[tokio::test]
async fn journal_turn_entries_share_their_start_timestamp() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([ModelEvent::TextDelta("One.".into()), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("Two.".into()), ModelEvent::Finished]),
    ]));
    let agent = agent_with(model, dir.path());
    let session = agent.create_session("timing", dir.path()).await.unwrap();
    for text in ["first", "second"] {
        agent
            .send_user_message(
                &session.id,
                text,
                CancellationToken::new(),
                mpsc::unbounded_channel().0,
            )
            .await
            .unwrap();
    }
    let context_path = agent.context_path(&session.id);
    let journal_path = context_path.parent().unwrap().join("log/journal.jsonl");
    let raw = tokio::fs::read_to_string(journal_path).await.unwrap();
    let entries: Vec<Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let users: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["kind"] == "user")
        .collect();
    let finishes: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["kind"] == "turn_finished")
        .collect();
    assert_eq!(users.len(), 2);
    assert_eq!(finishes.len(), 2);
    for (user, finish) in users.iter().zip(&finishes) {
        assert!(user["started_at_ms"].is_number());
        assert_eq!(user["started_at_ms"], finish["started_at_ms"]);
        assert!(finish["duration_ms"].is_number());
    }
}

struct ApiContextWriterTool {
    agent: Arc<std::sync::OnceLock<Arc<Agent>>>,
}

#[async_trait]
impl Tool for ApiContextWriterTool {
    fn name(&self) -> &str {
        "api_context_writer"
    }
    fn description(&self) -> &str {
        "Write context through the core API during the tool run."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        let agent = self.agent.get().unwrap().clone();
        agent
            .write_context(
                &context.session_id,
                &[
                    ContextItem::user("written via core api"),
                    ContextItem::user("second api item"),
                ],
            )
            .await?;
        Ok(ToolResult::success("api write done"))
    }
}

#[tokio::test]
async fn core_write_context_mid_turn_is_not_rolled_back_by_an_unexplained_tool() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-1".into(),
                name: "api_context_writer".into(),
                arguments: json!({}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let slot = Arc::new(std::sync::OnceLock::new());
    let agent = Arc::new(
        Agent::builder(
            model.clone(),
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .tool(
            "test",
            0,
            Arc::new(ApiContextWriterTool {
                agent: slot.clone(),
            }),
        )
        .unwrap()
        .build(),
    );
    let _ = slot.set(agent.clone());
    let session = agent.create_session("api-edit", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();

    agent
        .send_user_message(&session.id, "start", CancellationToken::new(), tx)
        .await
        .unwrap();

    let requests = model.requests.lock().await;
    let sent = &requests[1].items;
    assert!(
        sent.iter()
            .any(|item| item.content == "written via core api")
    );
    let tool_item = sent
        .iter()
        .find(|item| item.tool_call_id.as_deref() == Some("call-1"))
        .unwrap();
    assert!(!tool_item.is_error);
    assert_eq!(tool_item.content, "api write done");
}

#[tokio::test]
async fn rejected_context_edit_explains_execution_and_keeps_disk_and_memory_consistent() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "no-reason".into(),
                name: "rewrite_context".into(),
                arguments: json!({}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("test", 0, Arc::new(RewriteContextTool))
    .unwrap()
    .build();
    let session = agent.create_session("edit", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "original", CancellationToken::new(), tx)
        .await
        .unwrap();

    let items = transcript(dir.path(), &session.id);
    assert_eq!(items[0].content, "original");
    // The assistant tool_calls message was never dropped from disk and every call has its result.
    assert_eq!(items[1].tool_calls.len(), 1);
    assert_eq!(items[2].tool_call_id.as_deref(), Some("no-reason"));
    assert!(items[2].is_error);
    assert!(items[2].content.contains("already ran"));
    assert!(items[2].content.contains("remain in place"));
    assert!(items[2].content.contains("context_reason"));
    assert!(!items[2].extra.contains_key("context_reason"));

    let journal = tokio::fs::read_to_string(
        dir.path()
            .join(session.id.to_string())
            .join("log/journal.jsonl"),
    )
    .await
    .unwrap();
    let rejected = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|entry| entry["kind"] == "context_edit_rejected")
        .unwrap();
    assert_eq!(rejected["tool_executed"], true);
    assert_eq!(rejected["context_file_restored"], true);
}

struct SlowCancelTool;

#[async_trait]
impl Tool for SlowCancelTool {
    fn name(&self) -> &str {
        "slow_cancel"
    }
    fn description(&self) -> &str {
        "Run until cancelled."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        context.cancellation.cancelled().await;
        Err(CoreError::Cancelled)
    }
}

#[tokio::test]
async fn cancelling_mid_tool_distinguishes_running_and_not_started_calls() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        ModelEvent::ToolCall {
            id: "call-running".into(),
            name: "slow_cancel".into(),
            arguments: json!({}),
        },
        ModelEvent::ToolCall {
            id: "call-later".into(),
            name: "echo".into(),
            arguments: json!({"text":"never ran"}),
        },
        ModelEvent::Finished,
    ])]));
    let agent = Arc::new(
        Agent::builder(
            model,
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .tool("test", 0, Arc::new(SlowCancelTool))
        .unwrap()
        .build(),
    );
    let session = agent
        .create_session("cancel-mid", dir.path())
        .await
        .unwrap();
    let cancellation = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = {
        let agent = agent.clone();
        let id = session.id.clone();
        let token = cancellation.clone();
        tokio::spawn(async move { agent.send_user_message(&id, "go", token, tx).await })
    };
    while !matches!(
        rx.recv().await,
        Some(AgentEvent::ToolStarted { ref call, .. }) if call.id == "call-running"
    ) {}
    cancellation.cancel();

    assert_eq!(handle.await.unwrap().unwrap(), TurnOutcome::Cancelled);
    let items = transcript(dir.path(), &session.id);
    let running = items
        .iter()
        .find(|item| item.tool_call_id.as_deref() == Some("call-running"))
        .unwrap();
    assert!(
        running.content.contains("was running"),
        "{}",
        running.content
    );
    assert!(running.content.contains("partial side effects"));
    assert!(running.content.contains("slow_cancel"));
    let later = items
        .iter()
        .find(|item| item.tool_call_id.as_deref() == Some("call-later"))
        .unwrap();
    assert!(later.content.contains("did not run"), "{}", later.content);
    assert!(later.content.contains("before it started"));
    assert!(later.content.contains("echo"));

    let journal = tokio::fs::read_to_string(
        dir.path()
            .join(session.id.to_string())
            .join("log/journal.jsonl"),
    )
    .await
    .unwrap();
    assert!(journal.contains("\"turn_cancelled\""));
}

#[cfg(unix)]
#[tokio::test]
async fn context_transcript_journal_and_tool_outputs_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "call-bash".into(),
                name: "bash".into(),
                arguments: json!({"command":"printf hello"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = agent_with(model, dir.path());
    let session = agent.create_session("private", dir.path()).await.unwrap();
    let base = dir.path().join(session.id.to_string());
    let journal_path = base.join("log/journal.jsonl");
    tokio::fs::create_dir_all(journal_path.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&journal_path, b"").await.unwrap();
    std::fs::set_permissions(&journal_path, std::fs::Permissions::from_mode(0o644)).unwrap();

    agent
        .send_user_message(
            &session.id,
            "run",
            CancellationToken::new(),
            mpsc::unbounded_channel().0,
        )
        .await
        .unwrap();

    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&base.join("transcript.json")), 0o600);
    assert_eq!(mode(&base.join("meta.json")), 0o600);
    assert_eq!(mode(&base.join(".state/transcript.last_good.json")), 0o600);
    assert_eq!(mode(&journal_path), 0o600);
    assert_eq!(mode(&base.join("log/outputs/call-bash.txt")), 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_agent_turn_kills_bash_tree_and_finishes_quickly() {
    use std::time::Duration;
    let dir = tempdir().unwrap();
    let marker = format!("nori-agent-cancel-{}", uuid::Uuid::new_v4().simple());
    let pid_file = dir.path().join("pids.txt");
    let command = format!(
        "printf 'partial-agent-output\\n'; sleep 30 & child=$!; echo \"$$ $child\" > {}; wait",
        pid_file.display()
    );
    let model = Arc::new(ScriptedModel::new([ok([
        ModelEvent::ToolCall {
            id: "call-cancel-bash".into(),
            name: "bash".into(),
            arguments: json!({"command": command, "timeout_s": 30}),
        },
        ModelEvent::Finished,
    ])]));
    let agent = Arc::new(agent_with(model, dir.path()));
    let session = agent
        .create_session("cancel-bash", dir.path())
        .await
        .unwrap();
    let cancellation = CancellationToken::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    let handle = {
        let agent = agent.clone();
        let id = session.id.clone();
        let token = cancellation.clone();
        tokio::spawn(async move { agent.send_user_message(&id, "go", token, tx).await })
    };
    for _ in 0..200 {
        if pid_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let cancel_at = tokio::time::Instant::now();
    cancellation.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("turn did not cancel promptly")
        .unwrap()
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert!(cancel_at.elapsed() < Duration::from_secs(5));

    let raw = std::fs::read_to_string(&pid_file).unwrap();
    let pids: Vec<i32> = raw.split_whitespace().map(|s| s.parse().unwrap()).collect();
    assert_eq!(pids.len(), 2, "{raw}");
    for &pid in &pids {
        let mut dead_or_zombie = false;
        for _ in 0..50 {
            // SAFETY: signal 0 only probes process existence without sending a signal.
            let alive = unsafe { libc::kill(pid, 0) } == 0;
            let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| stat.split_whitespace().nth(2).map(str::to_owned))
                .is_some_and(|state| state == "Z");
            if !alive || zombie {
                dead_or_zombie = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(
            dead_or_zombie,
            "process {pid} ({marker}) survived cancellation"
        );
    }
    let saved = std::fs::read_to_string(
        dir.path()
            .join(session.id.to_string())
            .join("log/outputs/call-cancel-bash.txt"),
    )
    .unwrap();
    assert!(saved.contains("partial-agent-output"), "{saved}");
}

#[tokio::test]
async fn deleting_session_kills_its_running_background_tasks() {
    use nori_core::background::{BackgroundRunTool, BackgroundStatus, get_background};
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let agent = agent_with(Arc::new(ScriptedModel::default()), dir.path());
    let session = agent.create_session("bg-delete", dir.path()).await.unwrap();
    let session_dir = dir.path().join(session.id.to_string());
    let (events, _keep) = mpsc::unbounded_channel();
    let result = BackgroundRunTool
        .execute(
            ToolContext {
                input_modalities: None,
                session_id: session.id.clone(),
                workspace: dir.path().to_path_buf(),
                session_dir,
                call_id: "bg-call".into(),
                cancellation: CancellationToken::new(),
                events,
            },
            json!({"command": "sleep 30"}),
        )
        .await
        .unwrap();
    let val: Value = serde_json::from_str(&result.content).unwrap();
    let task_id = val["task_id"].as_str().unwrap().to_owned();
    let task = get_background(&task_id).unwrap();
    assert_eq!(task.info().status, BackgroundStatus::Running);

    agent.delete_session(&session.id).await.unwrap();
    let mut stopped = false;
    for _ in 0..100 {
        if task.info().status == BackgroundStatus::Exited {
            stopped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(stopped, "background task kept running after session delete");
    assert!(agent.get_session(&session.id).await.unwrap().is_none());
}

struct SlowHook {
    event: &'static str,
    started: Arc<tokio::sync::Notify>,
    finished_sleep: Arc<std::sync::atomic::AtomicBool>,
    return_cancelled: bool,
}

#[async_trait]
impl Hook for SlowHook {
    async fn on_event(&self, event: &mut Event, ctx: &mut EventContext) -> CoreResult<()> {
        if event.name() == self.event {
            self.started.notify_one();
            if self.return_cancelled {
                ctx.cancellation.cancel();
                return Err(CoreError::Cancelled);
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            self.finished_sleep
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
}

#[tokio::test]
async fn slow_before_tool_hook_is_interrupted_by_turn_cancellation() {
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        tool_call("call-slow-hook", "echo"),
        ModelEvent::Finished,
    ])]));
    let started = Arc::new(tokio::sync::Notify::new());
    let finished_sleep = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let agent = Arc::new(
        Agent::builder(
            model.clone(),
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .plugin(Arc::new(EchoPlugin))
        .unwrap()
        .hook(Arc::new(SlowHook {
            event: "before_tool",
            started: started.clone(),
            finished_sleep: finished_sleep.clone(),
            return_cancelled: false,
        }))
        .build(),
    );
    let session = agent
        .create_session("slow-hook-cancel", dir.path())
        .await
        .unwrap();
    let cancellation = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = {
        let agent = agent.clone();
        let id = session.id.clone();
        let token = cancellation.clone();
        tokio::spawn(async move { agent.send_user_message(&id, "go", token, tx).await })
    };

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("before_tool hook never started");
    let cancel_at = tokio::time::Instant::now();
    cancellation.cancel();

    let outcome = tokio::time::timeout(Duration::from_millis(2500), handle)
        .await
        .expect("turn did not cancel promptly through a slow before_tool hook")
        .unwrap()
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert!(cancel_at.elapsed() < Duration::from_millis(2500));
    assert!(!finished_sleep.load(std::sync::atomic::Ordering::SeqCst));

    let stored = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_ne!(stored.status, SessionStatus::Running);
    assert_eq!(stored.status, SessionStatus::Idle);
    let on_disk = JsonSessionStore::new(dir.path())
        .load(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(on_disk.status, SessionStatus::Running);

    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|event| matches!(event, AgentEvent::ToolStarted { .. }))
    );
    let items = transcript(dir.path(), &session.id);
    let result = items
        .iter()
        .find(|item| item.tool_call_id.as_deref() == Some("call-slow-hook"))
        .expect("open tool call was not paired");
    assert!(result.content.contains("did not run"), "{}", result.content);
    assert_eq!(model.requests.lock().await.len(), 1);
}

#[tokio::test]
async fn slow_turn_finished_hook_is_bounded_and_ui_still_receives_turn_finished() {
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        ModelEvent::TextDelta("done".into()),
        ModelEvent::Finished,
    ])]));
    let started = Arc::new(tokio::sync::Notify::new());
    let finished_sleep = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let agent = Arc::new(
        Agent::builder(
            model,
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .hook(Arc::new(SlowHook {
            event: "turn_finished",
            started: started.clone(),
            finished_sleep: finished_sleep.clone(),
            return_cancelled: false,
        }))
        .build(),
    );
    let session = agent
        .create_session("slow-closing-hook", dir.path())
        .await
        .unwrap();
    let cancellation = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = {
        let agent = agent.clone();
        let id = session.id.clone();
        let token = cancellation.clone();
        tokio::spawn(async move { agent.send_user_message(&id, "go", token, tx).await })
    };

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("turn_finished hook never started");
    let started_at = tokio::time::Instant::now();
    cancellation.cancel();

    let outcome = tokio::time::timeout(Duration::from_millis(2500), handle)
        .await
        .expect("closing turn_finished hook was not bounded")
        .unwrap()
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let elapsed = started_at.elapsed();
    assert!(elapsed >= Duration::from_millis(1400), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(2500), "{elapsed:?}");
    assert!(!finished_sleep.load(std::sync::atomic::Ordering::SeqCst));

    let on_disk = JsonSessionStore::new(dir.path())
        .load(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(on_disk.status, SessionStatus::Running);
    let mut ui_finished = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(
            event,
            AgentEvent::TurnFinished {
                outcome: TurnOutcome::Completed,
                ..
            }
        ) {
            ui_finished = true;
        }
    }
    assert!(ui_finished, "frontend never received TurnFinished");
}

#[tokio::test]
async fn hook_returning_cancelled_is_not_downgraded_to_a_blocked_tool() {
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        tool_call("call-hook-cancel", "echo"),
        ModelEvent::Finished,
    ])]));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .plugin(Arc::new(EchoPlugin))
    .unwrap()
    .hook(Arc::new(SlowHook {
        event: "before_tool",
        started: Arc::new(tokio::sync::Notify::new()),
        finished_sleep: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        return_cancelled: true,
    }))
    .build();
    let session = agent
        .create_session("hook-cancel", dir.path())
        .await
        .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        agent.send_user_message(&session.id, "go", CancellationToken::new(), tx),
    )
    .await
    .expect("turn hung")
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|event| matches!(event, AgentEvent::ToolStarted { .. }))
    );
    let stored = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(stored.status, SessionStatus::Idle);
}

struct ReloadableProfilePlugin {
    tag: &'static str,
    agent: Weak<Agent>,
    reloaded: Arc<AtomicBool>,
    new_hook_hits: Arc<AtomicUsize>,
    return_after_ms: Option<u64>,
}

#[async_trait]
impl Plugin for ReloadableProfilePlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "testprof".into(),
            version: self.tag.into(),
            display_name: "TestProf".into(),
            description: "Profile reload test".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn profile(&self) -> Option<ChatProfile> {
        Some(ChatProfile {
            label: "TestProf".into(),
            system: format!("PROFILE_SYSTEM_{}", self.tag),
            independent_model: false,
            inherit_tools: false,
            default: false,
            color: None,
            choices: Vec::new(),
        })
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(ReloadSelfTool {
                agent: self.agent.clone(),
                reloaded: self.reloaded.clone(),
                new_hook_hits: self.new_hook_hits.clone(),
                return_after_ms: self.return_after_ms,
            }),
            Arc::new(PingAfterTool { tag: self.tag }),
        ]
    }
    fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        vec![Arc::new(ProfileReloadHook {
            is_old: self.tag == "v1",
            reloaded: self.reloaded.clone(),
            new_hook_hits: self.new_hook_hits.clone(),
        })]
    }
}

struct ProfileReloadHook {
    is_old: bool,
    reloaded: Arc<AtomicBool>,
    new_hook_hits: Arc<AtomicUsize>,
}

#[async_trait]
impl Hook for ProfileReloadHook {
    async fn on_event(&self, event: &mut Event, _ctx: &mut EventContext) -> CoreResult<()> {
        if matches!(event, Event::BeforeTool { .. }) {
            if self.is_old && self.reloaded.load(Ordering::SeqCst) {
                return Err(CoreError::Plugin("old process hook pipe closed".into()));
            }
            if !self.is_old {
                self.new_hook_hits.fetch_add(1, Ordering::SeqCst);
            }
        }
        Ok(())
    }
}

struct ReloadSelfTool {
    agent: Weak<Agent>,
    reloaded: Arc<AtomicBool>,
    new_hook_hits: Arc<AtomicUsize>,
    return_after_ms: Option<u64>,
}

#[async_trait]
impl Tool for ReloadSelfTool {
    fn name(&self) -> &str {
        "reload_self"
    }
    fn description(&self) -> &str {
        "Unregister own profile and optionally re-register a new instance after a delay."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        if !self.reloaded.swap(true, Ordering::SeqCst)
            && let Some(agent) = self.agent.upgrade()
        {
            agent.plugins().write().await.unregister("testprof");
            if let Some(ms) = self.return_after_ms {
                let weak = Arc::downgrade(&agent);
                let new_hook_hits = self.new_hook_hits.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    if let Some(agent) = weak.upgrade() {
                        let plugin = Arc::new(ReloadableProfilePlugin {
                            tag: "v2",
                            agent: weak,
                            reloaded: Arc::new(AtomicBool::new(true)),
                            new_hook_hits,
                            return_after_ms: None,
                        });
                        agent.plugins().write().await.register(plugin).unwrap();
                    }
                });
            }
        }
        Ok(ToolResult::success("reload triggered"))
    }
}

struct PingAfterTool {
    tag: &'static str,
}

#[async_trait]
impl Tool for PingAfterTool {
    fn name(&self) -> &str {
        "ping_after"
    }
    fn description(&self) -> &str {
        "Return plugin instance tag."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        Ok(ToolResult::success(format!("ping-{}", self.tag)))
    }
}

#[tokio::test]
async fn in_flight_profile_survives_plugin_reload_gap_and_uses_new_tools_and_hooks() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall { id: "c1".into(), name: "reload_self".into(), arguments: json!({}) },
            ModelEvent::Finished,
        ]),
        ok([
            ModelEvent::ToolCall { id: "c2".into(), name: "ping_after".into(), arguments: json!({}) },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("survived".into()), ModelEvent::Finished]),
    ]));
    let agent = Arc::new(agent_with(model.clone(), dir.path()));
    let reloaded = Arc::new(AtomicBool::new(false));
    let new_hook_hits = Arc::new(AtomicUsize::new(0));
    agent
        .plugins()
        .write()
        .await
        .register(Arc::new(ReloadableProfilePlugin {
            tag: "v1",
            agent: Arc::downgrade(&agent),
            reloaded: reloaded.clone(),
            new_hook_hits: new_hook_hits.clone(),
            return_after_ms: Some(500),
        }))
        .unwrap();
    let session = agent
        .create_profile_session("prof", dir.path(), Some("testprof".into()))
        .await
        .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        agent.send_user_message(&session.id, "go", CancellationToken::new(), tx),
    )
    .await
    .expect("turn hung waiting for profile reload")
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 3);
    assert!(requests[0].system.contains("PROFILE_SYSTEM_v1"));
    assert!(requests[1].system.contains("PROFILE_SYSTEM_v2"));
    assert!(new_hook_hits.load(Ordering::SeqCst) > 0, "reloaded plugin hooks were not used");
    let items = transcript(dir.path(), &session.id);
    assert!(items.iter().any(|i| i.role == Role::Tool && i.content == "ping-v2"),
        "new plugin tool did not run or was blocked by dead old hook: {items:?}");
}

#[tokio::test]
async fn cancelling_while_waiting_for_missing_profile_aborts_promptly() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall { id: "c1".into(), name: "reload_self".into(), arguments: json!({}) },
            ModelEvent::Finished,
        ]),
    ]));
    let agent = Arc::new(agent_with(model, dir.path()));
    agent
        .plugins()
        .write()
        .await
        .register(Arc::new(ReloadableProfilePlugin {
            tag: "v1",
            agent: Arc::downgrade(&agent),
            reloaded: Arc::new(AtomicBool::new(false)),
            new_hook_hits: Arc::new(AtomicUsize::new(0)),
            return_after_ms: None,
        }))
        .unwrap();
    let session = agent
        .create_profile_session("prof", dir.path(), Some("testprof".into()))
        .await
        .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let cancellation = CancellationToken::new();
    let cancel_handle = {
        let token = cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            token.cancel();
        })
    };
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        agent.send_user_message(&session.id, "go", cancellation, tx),
    )
    .await
    .expect("cancel did not interrupt missing-profile wait")
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Cancelled);
    cancel_handle.await.unwrap();
}

#[tokio::test]
async fn read_image_inserts_into_context_and_next_model_request_gets_data_url() {
    let dir = tempdir().unwrap();
    let png = b"\x89PNG\r\n\x1a\nreal-image-payload";
    tokio::fs::write(dir.path().join("shot.png"), png).await.unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({"path": "shot.png", "context_reason": "查看截图视觉风格。"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("I can see the screenshot".into()), ModelEvent::Finished]),
    ])
    .with_input_modalities(vec!["text".into(), "image".into()]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("vision", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "look at shot.png", CancellationToken::new(), tx)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[0].system.contains("Model input modalities: text, image"));
    let vision_items: Vec<_> = requests[1]
        .items
        .iter()
        .filter(|item| !item.attachments().is_empty())
        .collect();
    assert_eq!(vision_items.len(), 1, "expected one image attachment item in model request");
    assert_eq!(vision_items[0].role, Role::User);
    let data_url = vision_items[0].attachments()[0]["data_url"].as_str().unwrap_or("");
    assert!(data_url.starts_with("data:image/png;base64,"), "expected hydrated image data_url, got {data_url}");
    assert_eq!(vision_items[0].attachments()[0]["modality"], "image");

    // Persisted transcript keeps lightweight paths, never megabytes of base64 data URLs.
    let items = transcript(dir.path(), &session.id);
    for item in &items {
        for att in item.attachments() {
            assert!(att.get("data_url").is_none(), "data_url must not be persisted in transcript.json");
        }
    }
}

#[tokio::test]
async fn text_only_model_read_image_returns_tool_error_without_attaching_or_failing_turn() {
    let dir = tempdir().unwrap();
    tokio::fs::write(dir.path().join("shot.png"), b"\x89PNG\r\n\x1a\npayload").await.unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({"path": "shot.png", "context_reason": "试图看图"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("no vision, switching to script".into()), ModelEvent::Finished]),
    ])
    .with_input_modalities(vec!["text".into()]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("text-only", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "inspect", CancellationToken::new(), tx)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);
    let requests = model.requests.lock().await;
    assert!(requests[1].items.iter().all(|item| item.attachments().is_empty()));
    let items = transcript(dir.path(), &session.id);
    let tool_failed = items.iter().any(|i| i.role == Role::Tool && i.is_error && i.content.contains("image"));
    assert!(tool_failed, "text-only model should receive clear tool error");
}

/// Assert that every assistant `tool_calls` message is immediately followed by a contiguous block of
/// `role=tool` results for exactly those call ids, with no user/system/image item in between.
fn assert_tool_batches_contiguous(items: &[ContextItem]) {
    let mut index = 0;
    while index < items.len() {
        if !items[index].tool_calls.is_empty() {
            let calls = &items[index].tool_calls;
            for (offset, call) in calls.iter().enumerate() {
                let item = items.get(index + 1 + offset).unwrap_or_else(|| {
                    panic!("assistant tool call {} has no result in contiguous block", call.id)
                });
                assert_eq!(
                    item.role,
                    Role::Tool,
                    "item {} between assistant tool_calls and tool results (after {} offset {}): role={:?} name={:?} content={:?}",
                    index + 1 + offset,
                    call.id,
                    offset,
                    item.role,
                    item.name(),
                    &item.content[..item.content.len().min(80)]
                );
                assert_eq!(item.tool_call_id.as_deref(), Some(call.id.as_str()));
            }
            index += calls.len();
        }
        index += 1;
    }
}

#[tokio::test]
async fn parallel_image_reads_keep_tool_results_contiguous_and_put_images_after_batch() {
    let dir = tempdir().unwrap();
    tokio::fs::write(dir.path().join("one.png"), b"\x89PNG\r\n\x1a\nimage-one")
        .await
        .unwrap();
    tokio::fs::write(dir.path().join("two.png"), b"\x89PNG\r\n\x1a\nimage-two")
        .await
        .unwrap();
    let model = Arc::new(
        ScriptedModel::new([
            ok([
                ModelEvent::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "one.png", "context_reason": "查看第一张参考图"}),
                },
                ModelEvent::ToolCall {
                    id: "c2".into(),
                    name: "read".into(),
                    arguments: json!({"path": "two.png", "context_reason": "查看第二张参考图"}),
                },
                ModelEvent::Finished,
            ]),
            ok([ModelEvent::TextDelta("Seen both images.".into()), ModelEvent::Finished]),
        ])
        .with_input_modalities(vec!["text".into(), "image".into()]),
    );
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("parallel-vision", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "compare these two screenshots", CancellationToken::new(), tx)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let items = transcript(dir.path(), &session.id);
    assert_tool_batches_contiguous(&items);
    let assistant = items.iter().position(|i| i.tool_calls.len() == 2).unwrap();
    assert_eq!(items[assistant + 1].tool_call_id.as_deref(), Some("c1"));
    assert_eq!(items[assistant + 2].tool_call_id.as_deref(), Some("c2"));
    // Both inserted images follow the complete tool-result block, in call order, after the results.
    let attached: Vec<_> = items.iter().enumerate().filter(|(_, i)| !i.attachments().is_empty()).collect();
    assert_eq!(attached.len(), 2);
    assert_eq!(attached[0].0, assistant + 3);
    assert_eq!(attached[1].0, assistant + 4);
    assert_eq!(attached[0].1.role, Role::User);
    assert_eq!(attached[0].1.name(), Some("read"));

    // The next model request carries the exact same contiguous order and hydrated images.
    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    let sent = &requests[1].items;
    assert_tool_batches_contiguous(sent);
    let sent_assistant = sent.iter().position(|i| i.tool_calls.len() == 2).unwrap();
    assert_eq!(sent[sent_assistant + 1].role, Role::Tool);
    assert_eq!(sent[sent_assistant + 2].role, Role::Tool);
    for (offset, marker) in [(3usize, b"\x89PNG\r\n\x1a\nimage-one" as &[u8]), (4, b"\x89PNG\r\n\x1a\nimage-two" as &[u8])] {
        let item = &sent[sent_assistant + offset];
        assert_eq!(item.role, Role::User);
        let url = item.attachments()[0]["data_url"].as_str().unwrap_or("");
        let expected = {
            use base64::Engine;
            format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(marker))
        };
        assert_eq!(url, expected, "image order mismatch at offset {offset}");
    }
}

struct NoteInsertTool;

#[async_trait]
impl Tool for NoteInsertTool {
    fn name(&self) -> &str {
        "note_insert"
    }
    fn description(&self) -> &str {
        "Insert a named note item into context."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object", "properties":{"tag":{"type":"string"}}, "required":["tag"]})
    }
    async fn execute(&self, _context: ToolContext, arguments: Value) -> CoreResult<ToolResult> {
        let tag = arguments["tag"].as_str().unwrap_or("x").to_owned();
        Ok(ToolResult::success_with_context(
            format!("result-{tag}"),
            vec![ContextItem::user(format!("insert-{tag}"))],
        ))
    }
}

struct CancelSelfTool;

#[async_trait]
impl Tool for CancelSelfTool {
    fn name(&self) -> &str {
        "cancel_self"
    }
    fn description(&self) -> &str {
        "Cancel the running turn from inside a tool."
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        context.cancellation.cancel();
        Err(CoreError::Cancelled)
    }
}

struct PerToolInsertHook;

#[async_trait]
impl Hook for PerToolInsertHook {
    async fn on_event(&self, event: &mut Event, ctx: &mut EventContext) -> CoreResult<()> {
        if let Event::BeforeTool { call, .. } = event {
            ctx.insert_context("hook-src", vec![ContextItem::user(format!("hook-{}", call.id))]);
        }
        Ok(())
    }
}

#[tokio::test]
async fn parallel_tool_inserts_and_hook_inserts_all_follow_the_whole_tool_batch() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "c1".into(),
                name: "note_insert".into(),
                arguments: json!({"tag": "a", "context_reason": "记录第一条便签"}),
            },
            ModelEvent::ToolCall {
                id: "c2".into(),
                name: "note_insert".into(),
                arguments: json!({"tag": "b", "context_reason": "记录第二条便签"}),
            },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("test", 0, Arc::new(NoteInsertTool))
    .unwrap()
    .hook(Arc::new(PerToolInsertHook))
    .build();
    let session = agent.create_session("parallel-inserts", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    assert_eq!(
        agent.send_user_message(&session.id, "go", CancellationToken::new(), tx).await.unwrap(),
        TurnOutcome::Completed
    );

    let items = transcript(dir.path(), &session.id);
    assert_tool_batches_contiguous(&items);
    let a = items.iter().position(|i| i.content == "insert-a").unwrap();
    let b = items.iter().position(|i| i.content == "insert-b").unwrap();
    let r1 = items.iter().position(|i| i.tool_call_id.as_deref() == Some("c1")).unwrap();
    let r2 = items.iter().position(|i| i.tool_call_id.as_deref() == Some("c2")).unwrap();
    assert_eq!(r2, r1 + 1);
    // Per-tool relative order is preserved once past the whole batch's tool results.
    assert_eq!(items[r2 + 1].content, "insert-a");
    assert_eq!(items[r2 + 2].content, "hook-c1");
    assert_eq!(items[r2 + 3].content, "insert-b");
    assert_eq!(items[r2 + 4].content, "hook-c2");
    assert_eq!((a, b), (r2 + 1, r2 + 3));

    let requests = model.requests.lock().await;
    let sent = &requests[1].items;
    assert_tool_batches_contiguous(sent);
    let s1 = sent.iter().position(|i| i.tool_call_id.as_deref() == Some("c1")).unwrap();
    assert_eq!(sent[s1 + 1].tool_call_id.as_deref(), Some("c2"));
    assert_eq!(sent[s1 + 2].content, "insert-a");
    assert_eq!(sent[s1 + 3].content, "hook-c1");
    assert_eq!(sent[s1 + 4].content, "insert-b");
    assert_eq!(sent[s1 + 5].content, "hook-c2");
}

#[tokio::test]
async fn cancellation_mid_batch_keeps_finished_tool_insertions_after_closing_results() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        ModelEvent::ToolCall {
            id: "c1".into(),
            name: "note_insert".into(),
            arguments: json!({"tag": "first", "context_reason": "取消前先记录第一条"}),
        },
        ModelEvent::ToolCall {
            id: "c2".into(),
            name: "cancel_self".into(),
            arguments: json!({}),
        },
        ModelEvent::Finished,
    ])]));
    let agent = Agent::builder(
        model,
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("test", 0, Arc::new(NoteInsertTool))
    .unwrap()
    .tool("test", 0, Arc::new(CancelSelfTool))
    .unwrap()
    .build();
    let session = agent.create_session("cancel-after-insert", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "go", CancellationToken::new(), tx)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Cancelled);

    let items = transcript(dir.path(), &session.id);
    assert_tool_batches_contiguous(&items);
    let r1 = items.iter().position(|i| i.tool_call_id.as_deref() == Some("c1")).unwrap();
    assert_eq!(items[r1 + 1].tool_call_id.as_deref(), Some("c2"));
    assert!(items[r1 + 1].content.contains("was running"), "{}", items[r1 + 1].content);
    // Tool 1's insertion is not lost and sits after c2's closing result.
    assert_eq!(items[r1 + 2].content, "insert-first");
    assert_eq!(items[r1 + 2].name(), Some("note_insert"));
}

#[tokio::test]
async fn legacy_context_with_item_between_tool_results_is_healed_before_next_request() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([ok([
        ModelEvent::TextDelta("recovered".into()),
        ModelEvent::Finished,
    ])]));
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("legacy-broken", dir.path()).await.unwrap();

    let call = |id: &str| nori_core::ToolCall {
        id: id.into(),
        name: "read".into(),
        arguments: json!({"path": "x.png"}),
    };
    agent
        .write_context(
            &session.id,
            &[
                ContextItem::assistant("reading both", vec![call("old-a"), call("old-b")]),
                ContextItem::tool(&call("old-a"), &ToolResult::success("read a")),
                ContextItem::message(Role::User, "wedged image item"),
                ContextItem::tool(&call("old-b"), &ToolResult::success("read b")),
            ],
        )
        .await
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    assert_eq!(
        agent.send_user_message(&session.id, "continue", CancellationToken::new(), tx).await.unwrap(),
        TurnOutcome::Completed
    );

    let requests = model.requests.lock().await;
    let sent = &requests[0].items;
    assert_tool_batches_contiguous(sent);
    assert_eq!(sent[1].tool_call_id.as_deref(), Some("old-a"));
    assert_eq!(sent[2].tool_call_id.as_deref(), Some("old-b"));
    assert_eq!(sent[3].content, "wedged image item");
}

#[tokio::test]
async fn last_good_is_the_accepted_request_not_unverified_tool_results_and_revert_works() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall {
                id: "c1".into(),
                name: "echo".into(),
                arguments: json!({"text": "intermediate result"}),
            },
            ModelEvent::Finished,
        ]),
        vec![Err(CoreError::Model("HTTP 400 rejected".into()))],
        vec![Err(CoreError::Model("HTTP 400 rejected again".into()))],
        ok([ModelEvent::TextDelta("Recovered.".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .tool("test", 0, Arc::new(EchoTool))
    .unwrap()
    .build();
    let session = agent.create_session("last-good", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();

    // Turn 1 round 1 succeeds and runs echo; round 2 model call fails with 400.
    let err = agent
        .send_user_message(&session.id, "go", CancellationToken::new(), tx.clone())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("HTTP 400"), "{err}");
    assert!(agent.get_session(&session.id).await.unwrap().unwrap().status == SessionStatus::Idle || agent.get_session(&session.id).await.unwrap().unwrap().status == SessionStatus::Failed);

    // last_good on disk must be the items accepted by round 1's successful model call,
    // NOT containing the unverified assistant tool_calls / tool result / context insertions.
    let lg_raw = std::fs::read(
        dir.path().join(session.id.to_string()).join(".state/transcript.last_good.json"),
    )
    .unwrap();
    let last_good = parse_transcript(&lg_raw).unwrap();
    assert_eq!(last_good.len(), 1);
    assert_eq!(last_good[0].content, "go");
    assert!(last_good.iter().all(|i| i.role != Role::Tool));

    // Now make a context edit that would be pending, send "next" (fails 400 once), and verify
    // restore_last_good restores the clean accepted context and the retried call succeeds.
    let mut edited = last_good.clone();
    edited.push(ContextItem::message(Role::Assistant, "hallucinated wedged turn"));
    agent.write_context(&session.id, &edited).await.unwrap();

    let (tx2, _rx2) = mpsc::unbounded_channel();
    let outcome = agent
        .send_user_message(&session.id, "next", CancellationToken::new(), tx2)
        .await;
    assert!(outcome.is_ok(), "turn should recover after restoring true last_good: {outcome:?}");

    let items = transcript(dir.path(), &session.id);
    assert_tool_batches_contiguous(&items);
    // The rejected script consumed script[2] on first 400 (restored + retried ok via script[3]).
    assert!(items.iter().any(|i| i.name() == Some("context_revert")), "expected context_revert note");
    assert!(items.iter().all(|i| i.content != "hallucinated wedged turn"), "poisoned edit should be reverted");
    assert!(items.last().unwrap().content.contains("Recovered."));
}

#[tokio::test]
async fn read_image_requires_context_reason_and_round_summary_has_no_token_dump() {
    let dir = tempdir().unwrap();
    tokio::fs::write(dir.path().join("bare.png"), b"\x89PNG\r\n\x1a\nbare-payload")
        .await
        .unwrap();
    let model = Arc::new(
        ScriptedModel::new([
            // Model forgets context_reason -> tool call must fail and nothing may enter context.
            ok([
                ModelEvent::ToolCall {
                    id: "r0".into(),
                    name: "read".into(),
                    arguments: json!({"path": "bare.png"}),
                },
                ModelEvent::Finished,
            ]),
            // Model retries with context_reason -> succeeds and attaches image.
            ok([
                ModelEvent::ToolCall {
                    id: "r1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "bare.png", "context_reason": "查看主视角渲染画面"}),
                },
                ModelEvent::Finished,
            ]),
            ok([ModelEvent::TextDelta("Seen.".into()), ModelEvent::Finished]),
        ])
        .with_input_modalities(vec!["text".into(), "image".into()]),
    );
    let agent = agent_with(model.clone(), dir.path());
    let session = agent.create_session("bare-read", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    assert_eq!(
        agent.send_user_message(&session.id, "look", CancellationToken::new(), tx).await.unwrap(),
        TurnOutcome::Completed
    );

    let items = transcript(dir.path(), &session.id);
    assert_tool_batches_contiguous(&items);
    let r0 = items.iter().position(|i| i.tool_call_id.as_deref() == Some("r0")).unwrap();
    assert!(items[r0].is_error && items[r0].content.contains("context_reason"));
    assert!(items[r0].extra.get("context_reason").is_none());
    assert!(items[..r0 + 1].iter().all(|i| i.attachments().is_empty()), "nothing inserted before compliant retry");

    let r = items.iter().position(|i| i.tool_call_id.as_deref() == Some("r1")).unwrap();
    let img = items.iter().find(|i| !i.attachments().is_empty()).expect("image attached after context_reason retry");
    assert_eq!(img.role, Role::User);
    assert!(items[r + 1..].iter().any(|i| !i.attachments().is_empty()));
    assert!(items.iter().filter(|i| i.name() == Some("round_summary")).all(|i| !i.content.contains("tokens")));

    let requests = model.requests.lock().await;
    assert!(requests[1].items.iter().all(|i| i.attachments().is_empty()));
    assert!(requests[2].items.iter().any(|i| !i.attachments().is_empty()));
}

struct WebSearchStubTool;

#[async_trait]
impl Tool for WebSearchStubTool {
    fn name(&self) -> &str { "web_search" }
    fn description(&self) -> &str { "Search public docs." }
    fn parameters(&self) -> Value { json!({"type":"object", "properties":{"query":{"type":"string"}}, "required":["query"]}) }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        Ok(ToolResult::success("[]"))
    }
}

struct SearchStubPlugin;

#[async_trait]
impl Plugin for SearchStubPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "search".into(), version: "1".into(), display_name: "Search".into(),
            description: "Search plugin".into(), priority: 0, hooks_global: false,
        }
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> { vec![Arc::new(WebSearchStubTool)] }
}

struct TesterProfilePlugin;

#[async_trait]
impl Plugin for TesterProfilePlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "tester".into(), version: "1".into(), display_name: "Tester".into(),
            description: "Profile test".into(), priority: 0, hooks_global: false,
        }
    }
    fn profile(&self) -> Option<ChatProfile> {
        Some(ChatProfile {
            independent_model: false, inherit_tools: true, label: "Tester".into(),
            system: "PERSONA_HEADER".into(), default: false, color: None, choices: Vec::new(),
        })
    }
}

#[tokio::test]
async fn profile_and_plain_system_prompts_both_carry_tools_and_sections_once() {
    for profile in [Some("tester".to_owned()), None] {
        let dir = tempdir().unwrap();
        let model = Arc::new(ScriptedModel::new(vec![vec![Ok(ModelEvent::TextDelta("done".into())), Ok(ModelEvent::Finished)]]));
        let agent = Agent::builder(
            model.clone(),
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .plugin(Arc::new(SearchStubPlugin))
        .unwrap()
        .plugin(Arc::new(TesterProfilePlugin))
        .unwrap()
        .prompt_section(PromptSection { name: "ExtraGuide".into(), text: "EXTRA_GUIDE_BODY".into(), priority: 1 })
        .build();
        let session = agent.create_profile_session("p", dir.path(), profile.clone()).await.unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        agent.send_user_message(&session.id, "hi", CancellationToken::new(), tx).await.unwrap();
        let requests = model.requests.lock().await;
        let system = &requests[0].system;
        assert_eq!(system.matches("\nTools:").count(), 1, "exactly one Tools line for {profile:?}: {system}");
        assert!(system.contains("web_search"), "web_search named in system prompt for {profile:?}");
        assert_eq!(system.matches("## ExtraGuide").count(), 1, "prompt section appended once for {profile:?}");
        assert!(system.contains("EXTRA_GUIDE_BODY"));
        if profile.is_some() {
            assert!(system.starts_with("PERSONA_HEADER"));
        }
    }
}

struct GateTool {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Tool for GateTool {
    fn name(&self) -> &str { "gate" }
    fn description(&self) -> &str { "Waits until released." }
    fn parameters(&self) -> Value { json!({"type":"object"}) }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        self.started.notify_waiters();
        self.release.notified().await;
        Ok(ToolResult::success("gate-done"))
    }
}

struct GatePlugin {
    tool: Arc<GateTool>,
}

#[async_trait]
impl Plugin for GatePlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "gate".into(), version: "1".into(), display_name: "Gate".into(),
            description: "Gate plugin".into(), priority: 0, hooks_global: false,
        }
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> { vec![self.tool.clone()] }
}

#[tokio::test]
async fn steer_session_force_inserts_into_running_turn_after_tool_batch() {
    let dir = tempdir().unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let model = Arc::new(ScriptedModel::new(vec![
        vec![Ok(ModelEvent::ToolCall { id: "c1".into(), name: "gate".into(), arguments: json!({}) }), Ok(ModelEvent::Finished)],
        vec![Ok(ModelEvent::TextDelta("steered answer".into())), Ok(ModelEvent::Finished)],
        vec![Ok(ModelEvent::TextDelta("unexpected extra turn".into())), Ok(ModelEvent::Finished)],
    ]));
    let agent = Arc::new(
        Agent::builder(
            model.clone(),
            Arc::new(FileContextStore::new(dir.path())),
            Arc::new(JsonSessionStore::new(dir.path())),
        )
        .plugin(Arc::new(GatePlugin { tool: Arc::new(GateTool { started: started.clone(), release: release.clone() }) }))
        .unwrap()
        .build(),
    );
    let session = agent.create_session("steer", dir.path()).await.unwrap();
    let sid = session.id.clone();
    let runner_agent = agent.clone();
    let runner = tokio::spawn(async move {
        let (tx, _rx) = mpsc::unbounded_channel();
        runner_agent.send_user_message(&sid, "initial task", CancellationToken::new(), tx).await
    });

    tokio::time::timeout(Duration::from_secs(5), started.notified()).await.unwrap();
    assert!(agent.steer_session(&session.id, ContextItem::user_from("MANAGER_FORCE_INSERT", nori_core::MessageSender::Manager)));
    release.notify_waiters();

    let outcome = tokio::time::timeout(Duration::from_secs(10), runner).await.unwrap().unwrap().unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2, "steered turn must make exactly 2 model calls (no extra follow-up turn)");
    let items = &requests[1].items;
    let tool_pos = items.iter().position(|i| i.role == Role::Tool).expect("tool result present");
    let steer_pos = items.iter().position(|i| i.content == "MANAGER_FORCE_INSERT").expect("steer item in next model request");
    assert!(steer_pos > tool_pos, "steer message must come after all tool results (contiguity preserved)");
    assert_eq!(items[steer_pos].sender(), nori_core::MessageSender::Manager);

    // After turn ended, atomic active check must report false (bridge falls back to normal new turn).
    assert!(!agent.steer_session(&session.id, ContextItem::user_from("too late", nori_core::MessageSender::Manager)));
}


struct SkillTool(&'static str);

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        self.0
    }
    fn description(&self) -> &str {
        "Skill tool with descriptive schema"
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"input": {"type": "string", "description": "input value"}}})
    }
    async fn execute(&self, _context: ToolContext, _arguments: Value) -> CoreResult<ToolResult> {
        Ok(ToolResult::success(format!("ran {}", self.0)))
    }
}

struct BundleSkillsPlugin;

#[async_trait]
impl Plugin for BundleSkillsPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "bundle".into(),
            version: "1".into(),
            display_name: "Bundle".into(),
            description: "Bundle skills".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(SkillTool("special_tool")),
            Arc::new(SkillTool("second_tool")),
            Arc::new(SkillTool("always_tool")),
        ]
    }
    fn skills(&self) -> Vec<nori_core::SkillSpec> {
        vec![
            nori_core::SkillSpec {
                id: "ondemand".into(),
                name: None,
                description: "On demand rules".into(),
                prompt: "ONDEMAND-PROMPT-BODY\n".into(),
                tools: vec!["special_tool".into()],
                priority: 10,
                default_enabled: false,
            },
            nori_core::SkillSpec {
                id: "bundle:always".into(),
                name: Some("Always Rules".into()),
                description: "Always on".into(),
                prompt: "ALWAYS-PROMPT-BODY".into(),
                tools: vec!["always_tool".into()],
                priority: 1,
                default_enabled: true,
            },
            nori_core::SkillSpec {
                id: "second".into(),
                name: Some("Second".into()),
                description: String::new(),
                prompt: "SECOND-PROMPT-BODY".into(),
                tools: vec!["second_tool".into()],
                priority: 5,
                default_enabled: false,
            },
        ]
    }
}

fn has_tool(request: &ModelRequest, name: &str) -> bool {
    request.tools.iter().any(|tool| tool.name == name)
}

#[tokio::test]
async fn skills_filter_prompt_tools_execution_and_mount_deterministically() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([
            ModelEvent::ToolCall { id: "c1".into(), name: "special_tool".into(), arguments: json!({}) },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("one".into()), ModelEvent::Finished]),
        ok([
            ModelEvent::ToolCall { id: "c2".into(), name: "special_tool".into(), arguments: json!({}) },
            ModelEvent::Finished,
        ]),
        ok([ModelEvent::TextDelta("two".into()), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("three".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path().join("sessions"))),
        Arc::new(JsonSessionStore::new(dir.path().join("sessions"))),
    )
    .plugin(Arc::new(BundleSkillsPlugin))
    .unwrap()
    .build();

    let session = agent.create_session("s", dir.path()).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "go", CancellationToken::new(), tx.clone())
        .await
        .unwrap();

    let skills = agent.list_skills().await;
    let ondemand = skills.iter().find(|s| s.id == "bundle:ondemand").unwrap();
    assert_eq!(ondemand.name, "ondemand");
    assert_eq!(ondemand.plugin_id.as_deref(), Some("bundle"));
    assert_eq!(ondemand.origin, nori_core::SkillOrigin::Plugin);
    assert_eq!(agent.get_skill("bundle:missing").await, None);

    {
        let requests = model.requests.lock().await;
        assert!(requests[0].system.contains("ALWAYS-PROMPT-BODY"));
        assert!(requests[0].system.contains("## Skill: Always Rules"));
        assert!(!requests[0].system.contains("ONDEMAND-PROMPT-BODY"));
        assert!(!requests[0].system.contains("SECOND-PROMPT-BODY"));
        assert!(has_tool(&requests[0], "always_tool"));
        assert!(has_tool(&requests[0], "bash"));
        assert!(!has_tool(&requests[0], "special_tool"));
        assert!(!has_tool(&requests[0], "second_tool"));
        assert!(serde_json::to_string(&requests[1].items).unwrap().contains("unavailable"));
    }

    let bad_group = agent
        .update_session_meta(
            &session.id,
            nori_core::SessionMetaPatch { group: Some("bad\ngroup".into()), ..Default::default() },
        )
        .await;
    assert!(matches!(bad_group, Err(CoreError::Invalid(_))));
    let bad_skill = agent
        .update_session_meta(
            &session.id,
            nori_core::SessionMetaPatch {
                group: Some("would-change".into()),
                skills: Some(vec!["nope".into()]),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(bad_skill, Err(CoreError::Invalid(_))));
    assert_eq!(agent.get_session(&session.id).await.unwrap().unwrap().group, None);

    let updated = agent
        .update_session_meta(
            &session.id,
            nori_core::SessionMetaPatch {
                group: Some("  Team A  ".into()),
                archived: Some(true),
                skills: Some(vec!["bundle:second".into(), "bundle:ondemand".into(), "bundle:ondemand".into()]),
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.group.as_deref(), Some("Team A"));
    assert!(updated.archived);
    assert_eq!(updated.skills, vec!["bundle:ondemand".to_owned(), "bundle:second".to_owned()]);

    agent
        .send_user_message(&session.id, "go2", CancellationToken::new(), tx.clone())
        .await
        .unwrap();
    {
        let requests = model.requests.lock().await;
        let req = &requests[2];
        assert!(req.system.contains("ONDEMAND-PROMPT-BODY"));
        assert!(req.system.contains("SECOND-PROMPT-BODY"));
        assert!(has_tool(req, "special_tool") && has_tool(req, "second_tool"));
        let p_always = req.system.find("## Skill: Always Rules").unwrap();
        let p_second = req.system.find("## Skill: Second").unwrap();
        let p_ondemand = req.system.find("## Skill: ondemand").unwrap();
        assert!(p_always < p_second && p_second < p_ondemand);
        assert!(serde_json::to_string(&requests[3].items).unwrap().contains("ran special_tool"));
    }

    let store = JsonSessionStore::new(dir.path().join("sessions"));
    let mut raw = store.load(&session.id).await.unwrap().unwrap();
    raw.skills = vec!["bundle:second".into(), "bundle:ondemand".into()];
    store.save(&raw).await.unwrap();
    agent
        .send_user_message(&session.id, "go3", CancellationToken::new(), tx)
        .await
        .unwrap();
    let requests = model.requests.lock().await;
    assert_eq!(requests[2].system, requests[4].system);
}

#[tokio::test]
async fn local_skills_scan_collision_and_context_usage_estimates() {
    let dir = tempdir().unwrap();
    let sessions_dir = dir.path().join("sessions");
    let skills_dir = dir.path().join("skills");
    std::fs::create_dir_all(skills_dir.join("local-skill")).unwrap();
    std::fs::write(skills_dir.join("local-skill/SKILL.md"), "LOCAL-SKILL-PROMPT-TEXT").unwrap();
    std::fs::write(
        skills_dir.join("local-skill/skill.json"),
        serde_json::to_vec(&json!({
            "name": "Local Skill", "description": "Local description", "tools": ["special_tool"], "priority": 4
        })).unwrap(),
    ).unwrap();
    std::fs::create_dir_all(skills_dir.join("json-only")).unwrap();
    std::fs::write(
        skills_dir.join("json-only/skill.json"),
        serde_json::to_vec(&json!({"prompt": "JSON-ONLY-DEFAULT-PROMPT", "default_enabled": true})).unwrap(),
    ).unwrap();
    std::fs::create_dir_all(skills_dir.join("bundle:ondemand")).unwrap();
    std::fs::write(skills_dir.join("bundle:ondemand/SKILL.md"), "SHOULD-NOT-WIN").unwrap();

    let model = Arc::new(ScriptedModel::new([
        ok([ModelEvent::TextDelta("a".into()), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("b".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(&sessions_dir)),
        Arc::new(JsonSessionStore::new(&sessions_dir)),
    )
    .plugin(Arc::new(BundleSkillsPlugin))
    .unwrap()
    .build();
    let session = agent.create_session("usage", dir.path()).await.unwrap();

    let all = agent.list_skills().await;
    assert!(all.windows(2).all(|pair| pair[0].id < pair[1].id));
    let local = all.iter().find(|s| s.id == "local-skill").unwrap();
    assert_eq!(local.origin, nori_core::SkillOrigin::Local);
    assert_eq!(local.plugin_id, None);
    assert_eq!(local.name, "Local Skill");
    assert_eq!(local.tools, vec!["special_tool".to_owned()]);
    assert_eq!(local.prompt_chars(), local.prompt.chars().count());
    let json_only = all.iter().find(|s| s.id == "json-only").unwrap();
    assert!(json_only.default_enabled);
    assert_eq!(json_only.prompt, "JSON-ONLY-DEFAULT-PROMPT");
    let collision = all.iter().find(|s| s.id == "bundle:ondemand").unwrap();
    assert_eq!(collision.origin, nori_core::SkillOrigin::Plugin);
    assert!(collision.prompt.contains("ONDEMAND-PROMPT-BODY"));

    let (before, _) = agent.context_usage_snapshot(&session.id).await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "before", CancellationToken::new(), tx.clone())
        .await
        .unwrap();

    agent
        .update_session_meta(
            &session.id,
            nori_core::SessionMetaPatch { skills: Some(vec!["local-skill".into()]), ..Default::default() },
        )
        .await
        .unwrap();
    let (after, _) = agent.context_usage_snapshot(&session.id).await.unwrap();
    assert!(after.system > before.system, "system {} vs {}", after.system, before.system);
    assert!(after.tools > before.tools, "tools {} vs {}", after.tools, before.tools);

    agent
        .send_user_message(&session.id, "after", CancellationToken::new(), tx)
        .await
        .unwrap();
    let requests = model.requests.lock().await;
    assert!(requests[0].system.contains("JSON-ONLY-DEFAULT-PROMPT"));
    assert!(!requests[0].system.contains("LOCAL-SKILL-PROMPT-TEXT"));
    assert!(!has_tool(&requests[0], "special_tool"));
    assert!(requests[1].system.contains("LOCAL-SKILL-PROMPT-TEXT"));
    assert!(has_tool(&requests[1], "special_tool"));
}

struct ProfSkillPlugin;

#[async_trait]
impl Plugin for ProfSkillPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "prof".into(),
            version: "1".into(),
            display_name: "Prof".into(),
            description: String::new(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn profile(&self) -> Option<ChatProfile> {
        Some(ChatProfile {
            independent_model: false,
            inherit_tools: false,
            label: "Prof".into(),
            system: "Prof system".into(),
            default: false,
            color: None,
            choices: Vec::new(),
        })
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(SkillTool("prof_own_tool"))]
    }
    fn skills(&self) -> Vec<nori_core::SkillSpec> {
        vec![nori_core::SkillSpec {
            id: "prof-skill".into(),
            name: None,
            description: String::new(),
            prompt: "PROF-SKILL-PROMPT".into(),
            tools: vec!["prof_own_tool".into(), "special_tool".into()],
            priority: 0,
            default_enabled: false,
        }]
    }
}

#[tokio::test]
async fn skill_mounting_respects_profile_allowed_and_disabled_tools() {
    let dir = tempdir().unwrap();
    let model = Arc::new(ScriptedModel::new([
        ok([ModelEvent::TextDelta("ok".into()), ModelEvent::Finished]),
        ok([ModelEvent::TextDelta("ok2".into()), ModelEvent::Finished]),
    ]));
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path().join("sessions"))),
        Arc::new(JsonSessionStore::new(dir.path().join("sessions"))),
    )
    .local_skills_dir(dir.path().join("skills"))
    .plugin(Arc::new(BundleSkillsPlugin))
    .unwrap()
    .plugin(Arc::new(ProfSkillPlugin))
    .unwrap()
    .build();
    let session = agent
        .create_profile_session("p", dir.path(), Some("prof".into()))
        .await
        .unwrap();
    agent
        .update_session_meta(
            &session.id,
            nori_core::SessionMetaPatch { skills: Some(vec!["prof:prof-skill".into()]), ..Default::default() },
        )
        .await
        .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    agent.send_user_message(&session.id, "go", CancellationToken::new(), tx).await.unwrap();
    {
        let requests = model.requests.lock().await;
        assert!(has_tool(&requests[0], "prof_own_tool"));
        assert!(!has_tool(&requests[0], "special_tool"), "skill must not bypass profile allowed");
    }

    agent.settings.write().await.disabled_tools.insert("prof_own_tool".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    agent.send_user_message(&session.id, "again", CancellationToken::new(), tx).await.unwrap();
    let requests = model.requests.lock().await;
    assert!(!has_tool(&requests[1], "prof_own_tool"), "disabled_tools must still apply");
}

struct MidTurnMetaModel {
    agent: Arc<std::sync::OnceLock<Arc<Agent>>>,
    requests: Mutex<Vec<ModelRequest>>,
}

#[async_trait]
impl Model for MidTurnMetaModel {
    async fn stream(&self, request: ModelRequest) -> CoreResult<ModelEventStream> {
        let first = {
            let mut requests = self.requests.lock().await;
            let is_first = requests.is_empty();
            requests.push(request.clone());
            is_first
        };
        let script = if first {
            let dir = request.session_dir.clone().unwrap();
            let id: SessionId = dir.file_name().unwrap().to_string_lossy().parse().unwrap();
            let agent = self.agent.get().unwrap();
            agent
                .update_session_meta(
                    &id,
                    nori_core::SessionMetaPatch {
                        group: Some("live-group".into()),
                        archived: Some(true),
                        skills: Some(vec!["bundle:ondemand".into()]),
                    },
                )
                .await?;
            vec![
                ModelEvent::ToolCall { id: "t1".into(), name: "always_tool".into(), arguments: json!({}) },
                ModelEvent::Finished,
            ]
        } else {
            vec![ModelEvent::TextDelta("done".into()), ModelEvent::Finished]
        };
        let (tx, rx) = mpsc::channel(script.len());
        for event in script {
            tx.send(Ok(event)).await.unwrap();
        }
        Ok(rx)
    }
}

#[tokio::test]
async fn mid_turn_meta_and_skill_updates_reach_next_round_and_survive_save() {
    let dir = tempdir().unwrap();
    let sessions_dir = dir.path().join("sessions");
    let holder = Arc::new(std::sync::OnceLock::new());
    let model = Arc::new(MidTurnMetaModel { agent: holder.clone(), requests: Mutex::new(Vec::new()) });
    let agent = Arc::new(
        Agent::builder(
            model.clone(),
            Arc::new(FileContextStore::new(&sessions_dir)),
            Arc::new(JsonSessionStore::new(&sessions_dir)),
        )
        .plugin(Arc::new(BundleSkillsPlugin))
        .unwrap()
        .build(),
    );
    assert!(holder.set(agent.clone()).is_ok());
    let session = agent.create_session("live", dir.path()).await.unwrap();
    let updated_at = session.updated_at_ms;
    let (tx, _rx) = mpsc::unbounded_channel();
    agent.send_user_message(&session.id, "go", CancellationToken::new(), tx).await.unwrap();

    let requests = model.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].system.contains("ONDEMAND-PROMPT-BODY"));
    assert!(requests[1].system.contains("ONDEMAND-PROMPT-BODY"));
    assert!(has_tool(&requests[1], "special_tool"));
    drop(requests);

    let stored = agent.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(stored.group.as_deref(), Some("live-group"));
    assert!(stored.archived);
    assert_eq!(stored.skills, vec!["bundle:ondemand".to_owned()]);
    assert_ne!(stored.updated_at_ms, 0);
    let _ = updated_at;
}
