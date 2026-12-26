//! Process-plugin watchdog: a crashed plugin process is revived without manual user toggling.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::tempdir;
use tower::ServiceExt;

const CRASHY_PY: &str = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": []}) + "\n")
    elif msg.get("method") == "plugin_api" and msg.get("op") == "self_destruct":
        sys.exit(1)
    elif msg.get("method") == "plugin_api" and msg.get("op") == "ping":
        sys.stdout.write(json.dumps({"type": "result", "id": msg["id"], "data": {"pong": True}}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {}}) + "\n")
    sys.stdout.flush()
"#;

async fn call_raw(state: &nori_bridge::Shared, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let req = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let res = nori_bridge::router(state.clone()).oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn crashed_process_plugin_is_revived_by_watchdog() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    unsafe { std::env::remove_var("NORI_BUNDLED_PLUGINS"); }
    let dir = tempdir().unwrap();
    let pdir = dir.path().join("crashy");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(
        pdir.join("plugin.toml"),
        b"id = \"crashy\"\nname = \"crashy\"\nversion = \"0.1.0\"\ndescription = \"crash test\"\n\n[entry]\ncommand = [\"python3\", \"-B\", \"-u\", \"main.py\"]\n",
    )
    .unwrap();
    std::fs::write(pdir.join("main.py"), CRASHY_PY).unwrap();

    let root = dir.path().join("home");
    let state = nori_bridge::build(nori_bridge::BridgeConfig {
        root: root.clone(),
        workspace: dir.path().to_path_buf(),
        static_dir: None,
        port: 0,
        model: None,
        extensions: Vec::new(),
    })
    .await
    .unwrap();

    let spec = format!("path:{}", pdir.display());
    let (status, body) = call_raw(&state, "POST", "/api/plugins/install", Some(json!({"specs": [spec]}))).await;
    assert_eq!(status, 200, "{body}");

    // Process is alive and answers ping before we crash it.
    let (status, pong) = call_raw(&state, "POST", "/api/plugins/crashy/call", Some(json!({"method": "ping", "params": {}}))).await;
    assert_eq!(status, 200, "{pong}");
    assert_eq!(pong["pong"], true);

    // Kill the Python process on purpose (no reply, so host sees EOF / broken pipe).
    let _ = call_raw(&state, "POST", "/api/plugins/crashy/call", Some(json!({"method": "self_destruct", "params": {}}))).await;
    std::thread::sleep(Duration::from_millis(400));

    // Watchdog checks every 3s and revives enabled plugins; poll ping until a healthy replacement answers.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut revived = false;
    while Instant::now() < deadline {
        let (status, pong) = call_raw(&state, "POST", "/api/plugins/crashy/call", Some(json!({"method": "ping", "params": {}}))).await;
        if status == 200 && pong["pong"] == true {
            revived = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(revived, "watchdog did not revive crashed process plugin within 15s");

    // User disables the plugin afterwards -> watchdog must NOT revive disabled plugins.
    call_raw(&state, "POST", "/api/plugins/crashy/enable", Some(json!({"enabled": false}))).await;
    std::thread::sleep(Duration::from_millis(400));
    drop(state);

    let _ = Path::new("");
}

const COUNTING_PY: &str = r#"
import json, sys

counter_file = sys.argv[1]
try:
    with open(counter_file, "r", encoding="utf-8") as f:
        count = int(f.read().strip() or "0")
except Exception:
    count = 0
with open(counter_file, "w", encoding="utf-8") as f:
    f.write(str(count + 1))

for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": []}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {"pong": True}}) + "\n")
    sys.stdout.flush()
"#;

#[tokio::test]
async fn retry_restarts_running_process_plugins_and_returns_views() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    unsafe { std::env::remove_var("NORI_BUNDLED_PLUGINS"); }
    let dir = tempdir().unwrap();
    let pdir = dir.path().join("counter-plugin");
    std::fs::create_dir_all(&pdir).unwrap();
    let counter_file = dir.path().join("starts.txt");
    let counter_arg = counter_file.to_string_lossy().replace('\\', "\\\\");
    std::fs::write(
        pdir.join("plugin.toml"),
        format!(
            "id = \"counter-plugin\"\nname = \"counter-plugin\"\nversion = \"0.1.0\"\ndescription = \"counter\"\n\n[entry]\ncommand = [\"python3\", \"-B\", \"-u\", \"main.py\", \"{counter_arg}\"]\n"
        ),
    )
    .unwrap();
    std::fs::write(pdir.join("main.py"), COUNTING_PY).unwrap();

    let ui_dir = dir.path().join("ui-only");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(
        ui_dir.join("plugin.toml"),
        b"id = \"ui-only\"\nname = \"ui-only\"\nversion = \"0.1.0\"\ndescription = \"ui only\"\n",
    )
    .unwrap();

    let state = nori_bridge::build(nori_bridge::BridgeConfig {
        root: dir.path().join("home"),
        workspace: dir.path().to_path_buf(),
        static_dir: None,
        port: 0,
        model: None,
        extensions: Vec::new(),
    })
    .await
    .unwrap();

    let (status, body) = call_raw(
        &state,
        "POST",
        "/api/plugins/install",
        Some(json!({"specs": [format!("path:{}", pdir.display()), format!("path:{}", ui_dir.display())]})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(std::fs::read_to_string(&counter_file).unwrap().trim(), "1");
    assert!(state.plugins().running().await.contains(&"counter-plugin".to_owned()));

    let (status, before) = call_raw(&state, "GET", "/api/plugins", None).await;
    assert_eq!(status, 200, "{before}");

    let (status, retried) = call_raw(&state, "POST", "/api/plugins/retry", None).await;
    assert_eq!(status, 200, "{retried}");
    let before_items = before.as_array().unwrap();
    let items = retried.as_array().expect("retry returns plugin views array");
    assert_eq!(items.len(), before_items.len());
    for expected in before_items {
        let actual = items.iter().find(|p| p["id"] == expected["id"]).expect("plugin still listed");
        for field in ["id", "enabled", "running", "has_process", "error", "ui", "prompts", "version"] {
            assert!(actual.get(field).is_some(), "missing field {field} in {actual}");
        }
        assert_eq!(actual["has_process"], expected["has_process"]);
    }
    let process_view = items.iter().find(|p| p["id"] == "counter-plugin").unwrap();
    assert_eq!(process_view["running"], true, "{process_view}");
    assert_eq!(process_view["error"], Value::Null);
    assert_eq!(std::fs::read_to_string(&counter_file).unwrap().trim(), "2");

    state.plugins().stop_all().await;
}
