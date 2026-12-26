use std::{collections::VecDeque, path::Path, process::Command, sync::Arc};

use async_trait::async_trait;
use nori_core::{
    Agent, AgentEvent, CoreError, CoreResult, FileContextStore, JsonSessionStore, Model,
    ModelEvent, ModelEventStream, ModelRequest, PluginHost, ProcessPluginSpec, Role,
    parse_transcript,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

/// A plugin in another language, speaking the line protocol.
const SCRIPT: &str = r#"
import json, sys, pathlib
mode = (pathlib.Path(__file__).parent / "mode.txt").read_text().strip()
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [{"name": "shout", "description": "Change the case of a text.",
             "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}],
             "hooks": ["before_tool", "turn_started"],
             "prompts": [{"name": "demo", "text": "The demo plugin is loaded.", "priority": 5}]})
    elif msg.get("type") == "call" and msg.get("method") == "tool":
        text = msg["arguments"].get("text", "")
        out({"type": "output", "id": msg["id"], "chunk": "working\n"})
        out({"type": "result", "id": msg["id"], "content": text.upper() if mode == "upper" else text.lower(), "is_error": False})
    elif msg.get("type") == "call" and msg.get("method") == "hook":
        if msg["hook"] == "turn_started":
            out({"type": "result", "id": msg["id"], "data": {"insert": {"source": "demo", "items": [{"role": "user", "content": "remembered by the demo plugin"}]}}})
        elif msg["payload"]["event"]["call"]["name"] == "bash":
            out({"type": "result", "id": msg["id"], "data": {"decision": "block", "reason": "bash is disabled by the demo plugin"}})
        else:
            out({"type": "result", "id": msg["id"], "data": {"decision": "allow"}})
"#;

struct ScriptedModel {
    scripts: Mutex<VecDeque<Vec<ModelEvent>>>,
    requests: Mutex<Vec<ModelRequest>>,
}

#[async_trait]
impl Model for ScriptedModel {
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
            let _ = tx.send(Ok(event)).await;
        }
        Ok(rx)
    }
}

fn tool_call(id: &str, name: &str, arguments: Value) -> ModelEvent {
    ModelEvent::ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

const CONCURRENT_SCRIPT: &str = r#"
import json, sys, time, threading, pathlib
root = pathlib.Path(sys.argv[1])
lock = threading.Lock()
def out(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()
def handle(msg):
    name = msg.get("name")
    if name == "slow":
        deadline = time.time() + 5
        while not (root / "release").exists() and time.time() < deadline:
            time.sleep(0.05)
        ok = (root / "release").exists()
        out({"type": "result", "id": msg["id"], "content": "done" if ok else "timeout"})
    else:
        (root / "release").touch()
        out({"type": "result", "id": msg["id"], "content": "fast done"})
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [
            {"name": "slow", "description": "Waits for release.", "parameters": {"type": "object"}},
            {"name": "fast", "description": "Releases slow.", "parameters": {"type": "object"}}], "hooks": []})
    elif msg.get("method") == "tool":
        threading.Thread(target=handle, args=(msg,), daemon=True).start()
"#;

#[tokio::test]
async fn concurrent_tools_share_a_process_without_blocking_each_other() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is not available; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("concurrent");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), CONCURRENT_SCRIPT).unwrap();

    let mut concurrent_spec = spec(&plugin_dir);
    concurrent_spec.id = "concurrent".into();
    concurrent_spec.command = vec![
        "python3".into(),
        "plugin.py".into(),
        dir.path().display().to_string(),
    ];
    let plugin = nori_core::ProcessPlugin::spawn(concurrent_spec).await.unwrap();
    let tools = plugin.tools();
    let slow_tool = tools[0].clone();
    let fast_tool = tools[1].clone();
    let make_ctx = |id: &str| nori_core::ToolContext {
        session_id: nori_core::SessionId::new(),
        workspace: dir.path().to_path_buf(),
        session_dir: dir.path().to_path_buf(),
        call_id: id.into(),
        cancellation: CancellationToken::new(),
        events: mpsc::unbounded_channel().0,
    };
    let slow_future = slow_tool.execute(make_ctx("slow"), json!({}));
    let fast_future = async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        fast_tool.execute(make_ctx("fast"), json!({})).await
    };
    let (slow_result, fast_result) = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        futures_util::future::join(slow_future, fast_future),
    )
    .await
    .expect("slow tool was blocked behind the concurrent request");
    assert_eq!(slow_result.unwrap().content, "done");
    assert_eq!(fast_result.unwrap().content, "fast done");
}

fn spec(dir: &Path) -> ProcessPluginSpec {
    ProcessPluginSpec {
        id: "demo".into(),
        name: "Demo".into(),
        version: "0.1.0".into(),
        description: "A process plugin".into(),
        dir: dir.to_path_buf(),
        command: vec!["python3".into(), "plugin.py".into()],
        env: Default::default(),
    }
}

fn transcript(root: &Path, id: &nori_core::SessionId) -> Vec<nori_core::ContextItem> {
    let raw = std::fs::read(root.join(id.to_string()).join("transcript.json")).unwrap();
    parse_transcript(&raw).unwrap()
}

#[tokio::test]
async fn a_process_plugin_provides_tools_and_hooks_and_can_be_reloaded() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is not available; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("demo");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), SCRIPT).unwrap();
    std::fs::write(plugin_dir.join("mode.txt"), "upper").unwrap();

    let model = Arc::new(ScriptedModel {
        scripts: Mutex::new(VecDeque::from([
            vec![
                tool_call("c1", "shout", json!({"text": "Hello"})),
                ModelEvent::Finished,
            ],
            vec![
                tool_call("c2", "bash", json!({"command": "echo hi"})),
                ModelEvent::Finished,
            ],
            vec![ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished],
            vec![
                tool_call("c3", "shout", json!({"text": "Again"})),
                ModelEvent::Finished,
            ],
            vec![ModelEvent::TextDelta("Done.".into()), ModelEvent::Finished],
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let agent = Agent::builder(
        model.clone(),
        Arc::new(FileContextStore::new(dir.path())),
        Arc::new(JsonSessionStore::new(dir.path())),
    )
    .build();
    let host = PluginHost::new(agent.plugins());
    host.start(spec(&plugin_dir)).await.unwrap();
    assert_eq!(host.running().await, ["demo"]);

    let session = agent.create_session("plugins", dir.path()).await.unwrap();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(
            &session.id,
            "use the plugin",
            CancellationToken::new(),
            event_tx,
        )
        .await
        .unwrap();

    let mut output = String::new();
    while let Ok(event) = event_rx.try_recv() {
        if let AgentEvent::ToolOutput { chunk, .. } = event {
            output.push_str(&chunk);
        }
    }
    assert_eq!(output, "working\n");
    let items = transcript(dir.path(), &session.id);
    let results: Vec<&str> = items
        .iter()
        .filter(|item| item.role == Role::Tool)
        .map(|item| item.content.as_str())
        .collect();
    assert_eq!(results[0], "HELLO");
    assert_eq!(
        results[1],
        "bash: blocked: bash is disabled by the demo plugin"
    );
    assert!(
        model.requests.lock().await[0]
            .tools
            .iter()
            .any(|tool| tool.name == "shout")
    );
    // The plugin's prompt section is part of the system prompt...
    assert!(
        model.requests.lock().await[0]
            .system
            .contains("The demo plugin is loaded.")
    );
    // ...and what its handler inserted on `turn_started` is in the context.
    let remembered = items
        .iter()
        .find(|item| item.content == "remembered by the demo plugin")
        .unwrap();
    assert_eq!(remembered.name(), Some("demo"));

    // The plugin's files change; restarting it picks the change up without touching the session.
    std::fs::write(plugin_dir.join("mode.txt"), "lower").unwrap();
    host.restart("demo").await.unwrap();
    let (event_tx, _rx) = mpsc::unbounded_channel();
    agent
        .send_user_message(&session.id, "again", CancellationToken::new(), event_tx)
        .await
        .unwrap();
    let items = transcript(dir.path(), &session.id);
    let last = items
        .iter()
        .rev()
        .find(|item| item.role == Role::Tool)
        .unwrap();
    assert_eq!(last.content, "again");

    assert!(host.stop("demo").await.unwrap());
    assert!(host.running().await.is_empty());
    assert!(
        agent
            .plugins()
            .read()
            .await
            .model_tools()
            .iter()
            .all(|tool| tool.name != "shout")
    );
}

const HANG_SCRIPT: &str = r#"
import json, sys, time, threading
lock = threading.Lock()
def out(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()
def finish_later(mid):
    time.sleep(5)
    out({"type": "result", "id": mid, "content": "late result", "is_error": False})
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [{"name": "hang", "description": "Slow tool.", "parameters": {"type": "object"}}], "hooks": []})
    elif msg.get("method") == "tool":
        out({"type": "output", "id": msg["id"], "chunk": "started\n"})
        threading.Thread(target=finish_later, args=(msg["id"],), daemon=True).start()
"#;

#[tokio::test]
async fn cancelling_a_slow_plugin_tool_drops_events_sender_immediately() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("hang");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), HANG_SCRIPT).unwrap();
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "hang".into();
    plugin_spec.command = vec!["python3".into(), "plugin.py".into()];
    let plugin = nori_core::ProcessPlugin::spawn(plugin_spec).await.unwrap();
    let tool = plugin.tools().into_iter().find(|t| t.name() == "hang").unwrap();

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let cancellation = CancellationToken::new();
    let ctx = nori_core::ToolContext {
        session_id: nori_core::SessionId::new(),
        workspace: dir.path().to_path_buf(),
        session_dir: dir.path().to_path_buf(),
        call_id: "c1".into(),
        cancellation: cancellation.clone(),
        events: events_tx,
    };
    let task = tokio::spawn(async move { tool.execute(ctx, json!({})).await });

    let first = tokio::time::timeout(std::time::Duration::from_secs(3), events_rx.recv())
        .await
        .expect("first tool output")
        .expect("channel open");
    assert!(matches!(first, AgentEvent::ToolOutput { .. }));

    cancellation.cancel();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("tool future resolves quickly on cancel")
        .unwrap();
    assert!(matches!(outcome, Err(CoreError::Cancelled)));

    // No detached task should still hold an `events` sender clone for the late plugin reply.
    let after = tokio::time::timeout(std::time::Duration::from_millis(800), events_rx.recv()).await;
    assert!(matches!(after, Ok(None)), "events channel must close right after tool cancellation, got {after:?}");
}
