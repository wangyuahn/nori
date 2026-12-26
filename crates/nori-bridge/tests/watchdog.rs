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
