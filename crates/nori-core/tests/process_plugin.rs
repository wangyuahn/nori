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

const BIG_SCRIPT: &str = r#"
import json, sys, time, threading
lock = threading.Lock()
def out(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()
def handle(msg):
    args = msg.get("arguments", {})
    time.sleep(args.get("sleep", 0))
    text = args.get("text", "")
    out({"type": "result", "id": msg["id"], "content": "%s|%d|%s" % (args.get("tag", ""), len(text), text[-16:])})
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [{"name": "big_echo", "description": "Echo metadata.", "parameters": {"type": "object"}}], "hooks": []})
    elif msg.get("method") == "tool":
        threading.Thread(target=handle, args=(msg,), daemon=True).start()
"#;

#[tokio::test]
async fn large_concurrent_requests_survive_timeouts_without_stream_corruption() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("big");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), BIG_SCRIPT).unwrap();
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "big".into();
    plugin_spec.command = vec!["python3".into(), "plugin.py".into()];
    let plugin = nori_core::ProcessPlugin::spawn(plugin_spec).await.unwrap();
    let tool = plugin.tools().into_iter().next().unwrap();

    let make_ctx = |id: &str| nori_core::ToolContext {
        session_id: nori_core::SessionId::new(),
        workspace: dir.path().to_path_buf(),
        session_dir: dir.path().to_path_buf(),
        call_id: id.to_owned(),
        cancellation: CancellationToken::new(),
        events: mpsc::unbounded_channel().0,
    };

    let mut calls = Vec::new();
    for i in 0..16 {
        let tool = tool.clone();
        let ctx = make_ctx(&format!("burst-{i}"));
        let text = format!("payload-{i}-") + &"x".repeat(260_000);
        let tag = format!("tag-{i}");
        let expected = format!("{}|{}|{}", tag, text.len(), &text[text.len() - 16..]);
        calls.push(tokio::spawn(async move {
            let exec = tool.execute(ctx, json!({"text": text, "tag": tag, "sleep": 0.25}));
            if i % 2 == 0 {
                let cancelled = tokio::time::timeout(std::time::Duration::from_millis(40), exec).await;
                assert!(cancelled.is_err(), "short timeout should have cancelled request {i}");
            } else {
                let result = tokio::time::timeout(std::time::Duration::from_secs(10), exec)
                    .await
                    .expect("uncancelled large request timed out")
                    .unwrap();
                assert_eq!(result.content, expected, "mismatched reply for request {i}");
            }
        }));
    }
    for task in calls {
        task.await.unwrap();
    }

    let mut followups = Vec::new();
    for i in 0..20 {
        let tool = tool.clone();
        let ctx = make_ctx(&format!("after-{i}"));
        let text = format!("after-cancel-{i}-") + &"y".repeat(240_000);
        let tag = format!("after-{i}");
        let expected = format!("{}|{}|{}", tag, text.len(), &text[text.len() - 16..]);
        followups.push(tokio::spawn(async move {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                tool.execute(ctx, json!({"text": text, "tag": tag, "sleep": 0})),
            )
            .await
            .expect("follow-up timed out")
            .unwrap();
            assert_eq!(result.content, expected);
        }));
    }
    for task in followups {
        task.await.unwrap();
    }
}

const STUBBORN_SCRIPT: &str = r#"
import json, os, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
(root / ("pid-" + os.environ["NORI_PLUGIN_VERSION"] + ".txt")).write_text(str(os.getpid()))
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [{"name": "ping", "description": "Ping.", "parameters": {"type": "object"}}], "hooks": ["turn_started"]})
    elif msg.get("type") == "call":
        out({"type": "result", "id": msg.get("id"), "content": "pong", "data": {}})
# Simulate a plugin that never exits on stdin EOF: the host must kill it explicitly.
while True:
    time.sleep(0.5)
"#;

#[cfg(unix)]
fn pid_alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_host_stop_and_replace_kill_child_despite_external_handles() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("stubborn");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), STUBBORN_SCRIPT).unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry.clone());
    let versioned_spec = |version: &str| {
        let mut s = spec(&plugin_dir);
        s.id = "stubborn".into();
        s.version = version.into();
        s.command = vec![
            "python3".into(),
            "plugin.py".into(),
            dir.path().display().to_string(),
        ];
        s
    };
    let read_pid = |version: &str| -> i32 {
        std::fs::read_to_string(dir.path().join(format!("pid-{version}.txt")))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };

    host.start(versioned_spec("1.0.0")).await.unwrap();
    let pid1 = read_pid("1.0.0");
    assert!(pid_alive(pid1));
    let old_plugin = registry.read().await.plugin("stubborn").unwrap();
    let old_tools = old_plugin.tools();
    let old_hooks = registry.read().await.hooks_for(None);
    assert!(!old_hooks.is_empty());

    assert!(host.stop("stubborn").await.unwrap());
    assert!(host.running().await.is_empty());
    assert!(host.dead_running().await.is_empty());
    assert!(!pid_alive(pid1), "child {pid1} must be dead after PluginHost::stop returns");
    assert!(
        !registry.read().await.manifests().iter().any(|m| m.id == "stubborn")
    );
    let ctx = nori_core::ToolContext {
        session_id: nori_core::SessionId::new(),
        workspace: dir.path().to_path_buf(),
        session_dir: dir.path().to_path_buf(),
        call_id: "after-stop".into(),
        cancellation: CancellationToken::new(),
        events: mpsc::unbounded_channel().0,
    };
    let stale = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        old_tools[0].execute(ctx, json!({})),
    )
    .await
    .expect("stale tool should fail fast");
    assert!(stale.is_err());
    drop(old_hooks);
    drop(old_plugin);

    host.start(versioned_spec("2.0.0")).await.unwrap();
    let pid2 = read_pid("2.0.0");
    assert!(pid_alive(pid2));
    host.start(versioned_spec("3.0.0")).await.unwrap();
    let pid3 = read_pid("3.0.0");
    assert_ne!(pid2, pid3);
    assert!(!pid_alive(pid2), "replaced child {pid2} must be killed by PluginHost::start");
    assert!(pid_alive(pid3));
    host.stop_all().await;
    assert!(!pid_alive(pid3));
}

#[cfg(unix)]
#[tokio::test]
async fn python_probe_skips_fake_python3_and_honors_nori_python() {
    use std::os::unix::fs::PermissionsExt;
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let fake_bin = dir.path().join("fake-bin");
    std::fs::create_dir_all(&fake_bin).unwrap();
    let fake_python = fake_bin.join("python3");
    std::fs::write(&fake_python, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&fake_python, std::fs::Permissions::from_mode(0o755)).unwrap();

    let plugin_dir = dir.path().join("probe-demo");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), SCRIPT).unwrap();
    std::fs::write(plugin_dir.join("mode.txt"), "upper").unwrap();

    // PATH has a broken exit(1) python3 first: real spawn probing must skip it.
    let mut path_spec = spec(&plugin_dir);
    path_spec.command = vec!["python3".into(), "plugin.py".into()];
    let real_path = std::env::var("PATH").unwrap();
    path_spec.env.insert(
        "PATH".into(),
        format!("{}:{}", fake_bin.display(), real_path),
    );
    let plugin = nori_core::ProcessPlugin::spawn(path_spec).await.unwrap();
    let tool = plugin.tools().into_iter().next().unwrap();
    let make_ctx = |call_id: &str| nori_core::ToolContext {
        session_id: nori_core::SessionId::new(),
        workspace: dir.path().to_path_buf(),
        session_dir: dir.path().to_path_buf(),
        call_id: call_id.to_owned(),
        cancellation: CancellationToken::new(),
        events: mpsc::unbounded_channel().0,
    };
    assert_eq!(tool.execute(make_ctx("c1"), json!({"text": "hi"})).await.unwrap().content, "HI");

    // NORI_PYTHON (via spec.env) points at the real interpreter and wins even when PATH only has the stub.
    let real_python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("python3"))
        .find(|p| p.is_file() && !p.starts_with(&fake_bin))
        .unwrap();
    let mut nori_spec = spec(&plugin_dir);
    nori_spec.command = vec!["python3".into(), "plugin.py".into()];
    nori_spec.env.insert("PATH".into(), fake_bin.display().to_string());
    nori_spec
        .env
        .insert("NORI_PYTHON".into(), real_python.display().to_string());
    let plugin2 = nori_core::ProcessPlugin::spawn(nori_spec).await.unwrap();
    let tool2 = plugin2.tools().into_iter().next().unwrap();
    assert_eq!(tool2.execute(make_ctx("c2"), json!({"text": "ok"})).await.unwrap().content, "OK");
}

const STREAM_SCRIPT: &str = r#"
import json, sys
if "--model-stream" in sys.argv:
    sys.stdout.write("Loading backend...\n")
    sys.stdout.flush()
    sys.stdout.write('{"text_delta": "streamed ok"}\n')
    sys.stdout.write('"finished"\n')
    sys.stdout.flush()
    sys.exit(0)
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": [], "model_provider": True}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {}}) + "\n")
    sys.stdout.flush()
"#;

#[tokio::test]
async fn model_stream_skips_non_json_banner_lines() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("streamer");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), STREAM_SCRIPT).unwrap();
    let mut stream_spec = spec(&plugin_dir);
    stream_spec.id = "streamer".into();
    stream_spec.command = vec!["python3".into(), "plugin.py".into()];
    let plugin = nori_core::ProcessPlugin::spawn(stream_spec).await.unwrap();
    let provider = plugin.model_provider().expect("model provider");
    let request = ModelRequest {
        session_dir: None,
        model: None,
        reasoning_effort: None,
        system: "sys".into(),
        items: Vec::new(),
        tools: Vec::new(),
    };
    let mut rx = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        provider.stream(request),
    )
    .await
    .expect("stream start timed out")
    .unwrap();
    let mut saw_text = false;
    let mut saw_finished = false;
    while let Ok(Some(event)) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await {
        match event.unwrap() {
            ModelEvent::TextDelta(text) if text == "streamed ok" => saw_text = true,
            ModelEvent::Finished => {
                saw_finished = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_text && saw_finished, "stream did not deliver events past non-JSON banner");
}

const SLOW_DESCRIBE_SCRIPT: &str = r#"
import json, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        (root / "a_describe_started").touch()
        deadline = time.time() + 10
        while not (root / "release_a").exists() and time.time() < deadline:
            time.sleep(0.02)
        out({"type": "describe", "tools": [], "hooks": []})
    elif msg.get("type") == "call":
        out({"type": "result", "id": msg.get("id"), "data": {}})
"#;

#[tokio::test]
async fn slow_plugin_start_does_not_block_other_plugins_lifecycle() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let slow_dir = dir.path().join("slow_a");
    let fast_dir = dir.path().join("fast_b");
    std::fs::create_dir_all(&slow_dir).unwrap();
    std::fs::create_dir_all(&fast_dir).unwrap();
    std::fs::write(slow_dir.join("plugin.py"), SLOW_DESCRIBE_SCRIPT).unwrap();
    std::fs::write(fast_dir.join("plugin.py"), SCRIPT).unwrap();
    std::fs::write(fast_dir.join("mode.txt"), "upper").unwrap();

    let mut slow_spec = spec(&slow_dir);
    slow_spec.id = "slow_a".into();
    slow_spec.command = vec![
        "python3".into(),
        "plugin.py".into(),
        dir.path().display().to_string(),
    ];
    let mut fast_spec = spec(&fast_dir);
    fast_spec.id = "fast_b".into();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = Arc::new(PluginHost::new(registry));
    host.start(fast_spec.clone()).await.unwrap();

    let host_slow = host.clone();
    let start_a = tokio::spawn(async move { host_slow.start(slow_spec).await });
    let started_marker = dir.path().join("a_describe_started");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !started_marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("slow plugin never reached describe");

    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        host.restart("fast_b"),
    )
    .await
    .expect("restart of fast_b was blocked by slow_a's describe")
    .unwrap();
    let stopped = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        host.stop("fast_b"),
    )
    .await
    .expect("stop of fast_b was blocked by slow_a's describe")
    .unwrap();
    assert!(stopped);
    assert!(!host.running().await.contains(&"fast_b".to_string()));

    std::fs::write(dir.path().join("release_a"), b"1").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), start_a)
        .await
        .expect("slow_a did not finish after release")
        .unwrap()
        .unwrap();
    assert_eq!(host.running().await, ["slow_a"]);
    host.stop_all().await;
}
