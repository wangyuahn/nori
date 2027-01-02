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
        input_modalities: None,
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
        input_modalities: None,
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
        input_modalities: None,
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
        input_modalities: None,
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
        input_modalities: None,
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

const STREAM_CRASH_STDERR_SCRIPT: &str = r#"
import json, sys
if "--model-stream" in sys.argv:
    sys.stdout.write("非协议启动横幅信息\n")
    sys.stdout.flush()
    sys.stderr.write("Traceback (most recent call last):\n  File \"upstream.py\", line 42, in generate\nRuntimeError: 模拟模型流崩溃原因代码-E4012\n")
    sys.stderr.flush()
    sys.exit(1)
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
async fn model_stream_crash_without_error_frame_preserves_stderr_traceback_and_noise() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("streamcrash");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), STREAM_CRASH_STDERR_SCRIPT).unwrap();
    let mut stream_spec = spec(&plugin_dir);
    stream_spec.id = "streamcrash".into();
    stream_spec.command = vec!["python3".into(), "plugin.py".into()];
    let plugin = nori_core::ProcessPlugin::spawn(stream_spec).await.unwrap();
    let provider = plugin.model_provider().expect("model provider");
    let mut rx = provider
        .stream(ModelRequest {
            session_dir: None,
            model: Some("crash-model".into()),
            reasoning_effort: None,
            system: "sys".into(),
            items: Vec::new(),
            tools: Vec::new(),
        })
        .await
        .unwrap();
    let err = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("crash error should arrive promptly")
        .expect("stream yields error event");
    let text = match err {
        Err(e) => e.to_string(),
        Ok(ev) => panic!("expected model stream error, got {ev:?}"),
    };
    assert!(text.contains("模型流式子进程提前结束"), "{text}");
    assert!(text.contains("模拟模型流崩溃原因代码-E4012"), "stderr traceback must be preserved: {text}");
    assert!(text.contains("非协议启动横幅信息"), "non-JSON stdout tail must be preserved: {text}");
    assert!(text.contains("crash-model"), "model label must be preserved: {text}");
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

#[tokio::test]
async fn plugin_host_failed_spawn_cleans_hooks_tools_and_recovers() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("demo");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), SCRIPT).unwrap();
    std::fs::write(plugin_dir.join("mode.txt"), "upper").unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry.clone());
    host.start(spec(&plugin_dir)).await.unwrap();
    assert_eq!(host.running().await, ["demo"]);
    {
        let reg = registry.read().await;
        assert!(!reg.hooks().is_empty());
        assert!(!reg.hooks_for(None).is_empty());
        assert!(reg.tools().iter().any(|(name, _)| name == "shout"));
        assert!(reg.plugin("demo").is_some());
    }

    std::fs::write(plugin_dir.join("plugin.py"), "import sys\nsys.exit(3)\n").unwrap();
    let err = host.start(spec(&plugin_dir)).await.unwrap_err();
    assert_eq!(
        err.to_string().matches("plugin registry failed:").count(),
        1,
        "unexpected duplicate prefix: {err}"
    );
    assert!(host.running().await.is_empty());
    assert!(host.dead_running().await.is_empty());
    {
        let reg = registry.read().await;
        assert!(reg.plugin("demo").is_none());
        assert!(reg.manifests().is_empty());
        assert!(reg.tools().is_empty());
        assert!(reg.model_tools().is_empty());
        assert!(reg.hooks().is_empty());
        assert!(reg.hooks_for(None).is_empty());
        assert!(reg.prompt_sections().is_empty());
    }
    assert!(host.restart("demo").await.is_err());
    assert!(host.dead_running().await.is_empty());

    std::fs::write(plugin_dir.join("plugin.py"), SCRIPT).unwrap();
    host.start(spec(&plugin_dir)).await.unwrap();
    assert_eq!(host.running().await, ["demo"]);
    assert!(!registry.read().await.hooks().is_empty());
    assert!(host.dead_running().await.is_empty());
    host.stop_all().await;
    assert!(host.running().await.is_empty());
    assert!(registry.read().await.hooks().is_empty());
}

#[tokio::test]
async fn plugin_host_replace_conflict_cleans_failed_plugin_only() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let other_dir = dir.path().join("other");
    let demo_dir = dir.path().join("demo");
    std::fs::create_dir_all(&other_dir).unwrap();
    std::fs::create_dir_all(&demo_dir).unwrap();
    let other_script = SCRIPT.replace("\"name\": \"shout\"", "\"name\": \"other_shout\"");
    std::fs::write(other_dir.join("plugin.py"), other_script).unwrap();
    std::fs::write(other_dir.join("mode.txt"), "upper").unwrap();
    std::fs::write(demo_dir.join("plugin.py"), SCRIPT).unwrap();
    std::fs::write(demo_dir.join("mode.txt"), "upper").unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry.clone());
    let mut other_spec = spec(&other_dir);
    other_spec.id = "other".into();
    host.start(other_spec).await.unwrap();
    host.start(spec(&demo_dir)).await.unwrap();

    // Replace demo with a script whose tool name collides with other's `other_shout`.
    let conflict_script = SCRIPT.replace("\"name\": \"shout\"", "\"name\": \"other_shout\"");
    std::fs::write(demo_dir.join("plugin.py"), conflict_script).unwrap();
    assert!(host.start(spec(&demo_dir)).await.is_err());

    assert_eq!(host.running().await, ["other"]);
    assert!(host.dead_running().await.is_empty());
    let reg = registry.read().await;
    assert!(reg.plugin("demo").is_none());
    assert!(reg.plugin("other").is_some());
    assert_eq!(reg.tools().len(), 1);
    assert_eq!(reg.tools()[0].0, "other_shout");
    drop(reg);
    host.stop_all().await;
    assert!(host.running().await.is_empty());
    assert!(registry.read().await.hooks().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn dead_plugin_filtered_from_running_but_reported_dead_until_stopped() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("pidplug");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), STUBBORN_SCRIPT).unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry.clone());
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "pidplug".into();
    plugin_spec.command = vec![
        "python3".into(),
        "plugin.py".into(),
        dir.path().display().to_string(),
    ];
    host.start(plugin_spec).await.unwrap();
    let pid: i32 = std::fs::read_to_string(dir.path().join("pid-0.1.0.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(host.running().await, ["pidplug"]);
    assert_eq!(host.dead_running().await, Vec::<String>::new());

    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while host.dead_running().await.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("killed plugin should show up in dead_running");
    assert!(host.running().await.is_empty());
    assert_eq!(host.dead_running().await, ["pidplug"]);
    assert_eq!(host.tracked_ids().await, ["pidplug"]);
    assert!(registry.read().await.plugin("pidplug").is_some());

    host.stop_all().await;
    assert!(host.dead_running().await.is_empty());
    assert!(host.running().await.is_empty());
    assert!(host.tracked_ids().await.is_empty());
    assert!(registry.read().await.plugin("pidplug").is_none());
    assert!(registry.read().await.hooks().is_empty());
}

#[cfg(unix)]
const EOF_AWARE_SCRIPT: &str = r#"
import atexit, json, os, pathlib, sys, threading, time
root = pathlib.Path(sys.argv[1])
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
(root / "eof-pid.txt").write_text(str(os.getpid()))
atexit.register(lambda: (root / "clean-atexit.txt").write_text("atexit"))
def slow_call(mid):
    time.sleep(3)
    out({"type": "result", "id": mid, "content": "late", "is_error": False})
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [{"name": "slow_eof", "description": "Slow.", "parameters": {"type": "object"}}], "hooks": ["before_tool"]})
    elif msg.get("method") == "tool":
        (root / "eof-request-started.txt").write_text("1")
        threading.Thread(target=slow_call, args=(msg["id"],), daemon=True).start()
(root / "saw-stdin-eof.txt").write_text("eof")
"#;

#[cfg(unix)]
#[tokio::test]
async fn shutdown_with_inflight_request_closes_stdin_and_exits_via_atexit() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("eof");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), EOF_AWARE_SCRIPT).unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry.clone());
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "eof".into();
    plugin_spec.command = vec![
        "python3".into(),
        "plugin.py".into(),
        dir.path().display().to_string(),
    ];
    host.start(plugin_spec).await.unwrap();
    let pid: i32 = std::fs::read_to_string(dir.path().join("eof-pid.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let tool = registry
        .read()
        .await
        .tools()
        .into_iter()
        .find(|(name, _)| name == "slow_eof")
        .map(|(_, tool)| tool)
        .unwrap();

    let ctx = nori_core::ToolContext {
        input_modalities: None,
        session_id: nori_core::SessionId::new(),
        workspace: dir.path().to_path_buf(),
        session_dir: dir.path().to_path_buf(),
        call_id: "inflight".into(),
        cancellation: CancellationToken::new(),
        events: mpsc::unbounded_channel().0,
    };
    let inflight = tokio::spawn(async move { tool.execute(ctx, json!({})).await });
    let started_marker = dir.path().join("eof-request-started.txt");
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !started_marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("tool request should start before shutdown");

    let started_at = std::time::Instant::now();
    assert!(host.stop("eof").await.unwrap());
    let elapsed = started_at.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "graceful EOF shutdown should be fast, took {elapsed:?}"
    );
    assert!(dir.path().join("saw-stdin-eof.txt").exists(), "plugin never saw stdin EOF");
    assert!(dir.path().join("clean-atexit.txt").exists(), "atexit handler did not run");
    assert!(!pid_alive(pid), "child {pid} should be reaped");
    assert!(host.running().await.is_empty());
    assert!(host.dead_running().await.is_empty());
    assert!(registry.read().await.hooks().is_empty());
    assert!(registry.read().await.tools().is_empty());

    let inflight_res = tokio::time::timeout(std::time::Duration::from_secs(2), inflight)
        .await
        .expect("inflight task should resolve after shutdown")
        .unwrap();
    assert!(inflight_res.is_err());
}

#[cfg(unix)]
const PROCESS_GROUP_SCRIPT: &str = r#"
import json, os, pathlib, subprocess, sys, time
root = pathlib.Path(sys.argv[1])
grandchild = subprocess.Popen(["sleep", "30"])
(root / "pg-pids.txt").write_text(f"{os.getpid()}\n{grandchild.pid}\n")
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [], "hooks": []})
while True:
    time.sleep(0.5)
"#;

#[cfg(unix)]
#[tokio::test]
async fn forced_shutdown_kills_plugin_process_group_and_reaps() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("pg");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), PROCESS_GROUP_SCRIPT).unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry);
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "pg".into();
    plugin_spec.command = vec![
        "python3".into(),
        "plugin.py".into(),
        dir.path().display().to_string(),
    ];
    host.start(plugin_spec).await.unwrap();
    let pids: Vec<i32> = std::fs::read_to_string(dir.path().join("pg-pids.txt"))
        .unwrap()
        .lines()
        .map(|line| line.trim().parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 2);
    let (child_pid, grandchild_pid) = (pids[0], pids[1]);
    assert!(pid_alive(child_pid) && pid_alive(grandchild_pid));

    assert!(host.stop("pg").await.unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while pid_alive(child_pid) || pid_alive(grandchild_pid) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both plugin and grandchild must be dead after force kill");
}

#[cfg(unix)]
#[tokio::test]
async fn python_negative_cache_shared_and_invalidated_by_candidate_change() {
    use std::os::unix::fs::PermissionsExt;
    if ["/opt/homebrew/bin/python3", "/usr/local/bin/python3"]
        .iter()
        .any(|p| Path::new(p).is_file())
    {
        return;
    }
    let Some(real_python) = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("python3"))
            .find(|p| p.is_file())
    }) else {
        return;
    };

    let dir = tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let fake_python = bin_dir.join("python3");
    std::fs::write(&fake_python, "#!/bin/sh\nsleep 2\n").unwrap();
    std::fs::set_permissions(&fake_python, std::fs::Permissions::from_mode(0o755)).unwrap();

    let plugin_dir = dir.path().join("negcache");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), SCRIPT).unwrap();
    std::fs::write(plugin_dir.join("mode.txt"), "upper").unwrap();

    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "negcache".into();
    plugin_spec
        .env
        .insert("PATH".into(), bin_dir.display().to_string());

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry);

    let first_at = std::time::Instant::now();
    let err1 = host.start(plugin_spec.clone()).await.unwrap_err().to_string();
    let first_elapsed = first_at.elapsed();
    assert!(err1.contains("Python >= 3.9"), "{err1}");
    assert_eq!(err1.matches("plugin registry failed:").count(), 1, "{err1}");
    assert!(
        first_elapsed >= std::time::Duration::from_millis(1200)
            && first_elapsed < std::time::Duration::from_millis(4000),
        "unexpected single probe duration {first_elapsed:?}"
    );

    let rest_at = std::time::Instant::now();
    for _ in 0..2 {
        let err = host.start(plugin_spec.clone()).await.unwrap_err().to_string();
        assert!(err.contains("Python >= 3.9"), "{err}");
        assert_eq!(err.matches("plugin registry failed:").count(), 1, "{err}");
    }
    let rest_elapsed = rest_at.elapsed();
    assert!(
        rest_elapsed < std::time::Duration::from_millis(600),
        "cached failures should be near-instant, took {rest_elapsed:?}"
    );

    // Changing the candidate existence vector (python3 removed, python3.11 added) must bypass
    // the 12s negative-cache TTL immediately.
    std::fs::remove_file(&fake_python).unwrap();
    let py311 = bin_dir.join("python3.11");
    std::fs::write(
        &py311,
        format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", real_python.display()),
    )
    .unwrap();
    std::fs::set_permissions(&py311, std::fs::Permissions::from_mode(0o755)).unwrap();

    let recover_at = std::time::Instant::now();
    host.start(plugin_spec).await.unwrap();
    assert!(
        recover_at.elapsed() < std::time::Duration::from_secs(4),
        "candidate change should invalidate failure cache without TTL wait"
    );
    assert_eq!(host.running().await, ["negcache"]);
    host.stop_all().await;
}

const STREAM_FAIL_SCRIPT: &str = r#"
import json, os, pathlib, sys
if "--model-stream" in sys.argv:
    pathlib.Path(os.environ["NORI_PLUGIN_DIR"], "stream-env.txt").write_text(
        os.environ.get("NORI_PLUGIN_VERSION", "") + "|" + os.environ.get("NORI_PLUGIN_ID", "")
    )
    sys.stdin.close()
    if os.environ.get("STREAM_ERROR_FRAME") == "1":
        sys.stdout.write('{"error": "真实上游错误 401"}' + "\n")
        sys.stdout.flush()
    os._exit(0)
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
async fn model_stream_write_failure_surfaces_child_error_frame_or_clear_message() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("streamfail");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), STREAM_FAIL_SCRIPT).unwrap();
    let mut stream_spec = spec(&plugin_dir);
    stream_spec.id = "streamfail".into();
    stream_spec.version = "2.3.4".into();
    stream_spec.command = vec!["python3".into(), "plugin.py".into()];
    stream_spec
        .env
        .insert("STREAM_ERROR_FRAME".into(), "1".into());

    let plugin = nori_core::ProcessPlugin::spawn(stream_spec.clone())
        .await
        .unwrap();
    let provider = plugin.model_provider().expect("model provider");
    let make_request = || ModelRequest {
        session_dir: None,
        model: None,
        reasoning_effort: None,
        system: "x".repeat(4 * 1024 * 1024),
        items: Vec::new(),
        tools: Vec::new(),
    };

    let mut rx = provider.stream(make_request()).await.unwrap();
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("stream error should arrive within 5s")
        .expect("stream channel should yield an error");
    match first {
        Err(CoreError::Model(message)) => {
            assert!(message.contains("真实上游错误 401"), "{message}");
            assert!(!message.contains("os error"), "{message}");
        }
        other => panic!("expected Model error frame, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(plugin_dir.join("stream-env.txt")).unwrap(),
        "2.3.4|streamfail"
    );

    // Without an error frame on stdout the host reports a descriptive closed-pipe error.
    std::fs::remove_file(plugin_dir.join("stream-env.txt")).unwrap();
    stream_spec
        .env
        .insert("STREAM_ERROR_FRAME".into(), "0".into());
    let plugin2 = nori_core::ProcessPlugin::spawn(stream_spec).await.unwrap();
    let provider2 = plugin2.model_provider().expect("model provider");
    let mut rx2 = provider2.stream(make_request()).await.unwrap();
    let second = tokio::time::timeout(std::time::Duration::from_secs(5), rx2.recv())
        .await
        .expect("fallback stream error should arrive within 5s")
        .expect("stream channel should yield a fallback error");
    match second {
        Err(CoreError::Model(message)) => {
            assert!(message.contains("模型流式子进程管道提前关闭"), "{message}");
        }
        other => panic!("expected fallback Model error, got {other:?}"),
    }
}

#[cfg(unix)]
async fn assert_pids_gone(pids: &[i32]) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while pids.iter().any(|&pid| pid_alive(pid)) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected pids {pids:?} to be dead and reaped"));
}

#[cfg(unix)]
const LINGER_GROUP_SCRIPT: &str = r#"
import json, os, pathlib, subprocess, sys, time
root = pathlib.Path(sys.argv[1])
grandchild = subprocess.Popen(["sleep", "30"])
(root / f"linger-pids-{os.environ['NORI_PLUGIN_ID']}.txt").write_text(f"{os.getpid()}\n{grandchild.pid}\n")
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [], "hooks": ["before_tool"]})
# Refuse to exit on stdin EOF: forces the 1.2s grace timeout and group kill.
while True:
    time.sleep(0.5)
"#;

#[cfg(unix)]
#[tokio::test]
async fn stop_all_runs_concurrently_and_kills_lingering_plugin_groups() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("linger");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), LINGER_GROUP_SCRIPT).unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry.clone());
    let mut expected_pids = Vec::new();
    for index in 0..3 {
        let id = format!("linger_{index}");
        let mut plugin_spec = spec(&plugin_dir);
        plugin_spec.id = id.clone();
        plugin_spec.command = vec![
            "python3".into(),
            "plugin.py".into(),
            dir.path().display().to_string(),
        ];
        host.start(plugin_spec).await.unwrap();
        let content =
            std::fs::read_to_string(dir.path().join(format!("linger-pids-{id}.txt"))).unwrap();
        for line in content.lines() {
            expected_pids.push(line.trim().parse::<i32>().unwrap());
        }
    }
    assert_eq!(host.tracked_ids().await.len(), 3);
    assert!(!registry.read().await.hooks().is_empty());

    let started = std::time::Instant::now();
    host.stop_all().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= std::time::Duration::from_millis(1000)
            && elapsed < std::time::Duration::from_millis(2500),
        "3 stubborn plugins should stop concurrently in ~1.2s, took {elapsed:?}"
    );
    assert!(host.tracked_ids().await.is_empty());
    assert!(host.running().await.is_empty());
    assert!(host.dead_running().await.is_empty());
    assert!(registry.read().await.hooks().is_empty());
    assert!(registry.read().await.tools().is_empty());
    assert_pids_gone(&expected_pids).await;
}

#[cfg(unix)]
const EXIT_ON_EOF_GROUP_SCRIPT: &str = r#"
import json, os, pathlib, subprocess, sys
root = pathlib.Path(sys.argv[1])
grandchild = subprocess.Popen(["sleep", "30"])
(root / "eof-group-pids.txt").write_text(f"{os.getpid()}\n{grandchild.pid}\n")
def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg.get("type") == "describe":
        out({"type": "describe", "tools": [], "hooks": []})
"#;

#[cfg(unix)]
#[tokio::test]
async fn graceful_eof_exit_also_kills_leftover_process_group_grandchildren() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("eofgroup");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), EXIT_ON_EOF_GROUP_SCRIPT).unwrap();

    let registry = Arc::new(tokio::sync::RwLock::new(nori_core::PluginRegistry::default()));
    let host = PluginHost::new(registry);
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "eofgroup".into();
    plugin_spec.command = vec![
        "python3".into(),
        "plugin.py".into(),
        dir.path().display().to_string(),
    ];
    host.start(plugin_spec).await.unwrap();
    let pids: Vec<i32> = std::fs::read_to_string(dir.path().join("eof-group-pids.txt"))
        .unwrap()
        .lines()
        .map(|line| line.trim().parse().unwrap())
        .collect();
    assert!(pids.iter().all(|&pid| pid_alive(pid)));

    let started = std::time::Instant::now();
    assert!(host.stop("eofgroup").await.unwrap());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "main plugin should exit cleanly on stdin EOF without force timeout"
    );
    assert_pids_gone(&pids).await;
}


const SKILLS_SCRIPT: &str = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        print(json.dumps({
            "type": "describe",
            "tools": [
                {"name": "shout", "description": "Shout.", "parameters": {"type": "object"}},
                {"name": "quiet", "description": "Quiet.", "parameters": {"type": "object"}}
            ],
            "hooks": [],
            "skills": [
                {"id": "rules", "name": "  ", "text": "Rules body\n", "tools": ["shout", "ghost"], "priority": 4, "default_enabled": True},
                {"id": "ns:explicit", "name": "Explicit", "prompt": "Explicit body", "tools": ["quiet"]},
                {"id": "empty", "prompt": ""}
            ]
        }), flush=True)
"#;

const BAD_SKILL_SCRIPT: &str = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        print(json.dumps({"type": "describe", "tools": [], "hooks": [], "skills": [{"prompt": "missing id"}]}), flush=True)
"#;

#[tokio::test]
async fn describe_skills_are_normalized_filtered_and_validated() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is not available; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let plugin_dir = dir.path().join("skills-plugin");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(plugin_dir.join("plugin.py"), SKILLS_SCRIPT).unwrap();
    let mut plugin_spec = spec(&plugin_dir);
    plugin_spec.id = "mgr".into();
    let plugin = nori_core::ProcessPlugin::spawn(plugin_spec).await.unwrap();
    let skills = plugin.skills();
    assert_eq!(skills.len(), 2);
    assert_eq!(skills[0].id, "mgr:rules");
    assert_eq!(skills[0].name.as_deref(), Some("rules"));
    assert_eq!(skills[0].prompt, "Rules body\n");
    assert_eq!(skills[0].tools, vec!["shout".to_owned()]);
    assert_eq!(skills[0].priority, 4);
    assert!(skills[0].default_enabled);
    assert_eq!(skills[1].id, "ns:explicit");
    assert_eq!(skills[1].name.as_deref(), Some("Explicit"));
    assert_eq!(skills[1].tools, vec!["quiet".to_owned()]);

    let bad_dir = dir.path().join("bad-skill-plugin");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(bad_dir.join("plugin.py"), BAD_SKILL_SCRIPT).unwrap();
    let mut bad_spec = spec(&bad_dir);
    bad_spec.id = "bad-skills".into();
    let error = match nori_core::ProcessPlugin::spawn(bad_spec).await {
        Ok(_) => panic!("expected missing skill id to fail describe"),
        Err(error) => error,
    };
    assert!(matches!(error, CoreError::Plugin(_)), "{error}");
    assert!(error.to_string().contains("skill"), "{error}");
}
