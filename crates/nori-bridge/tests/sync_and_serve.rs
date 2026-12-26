//! Bridge plugin sync mutex/lifecycle and serve port/graceful-start invariants.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const REPORT_PLUGIN_PY: &str = r#"
import json, os, sys
url_file = sys.argv[1]
with open(url_file, "w", encoding="utf-8") as f:
    f.write(os.environ.get("NORI_BRIDGE_URL", ""))
    f.flush()
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": []}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {}}) + "\n")
    sys.stdout.flush()
"#;

fn write_plugin(dir: &Path, id: &str, entry: bool, url_out: Option<&Path>) {
    std::fs::create_dir_all(dir).unwrap();
    if entry {
        let out = url_out.map(|p| p.to_string_lossy().replace('\\', "\\\\")).unwrap_or_default();
        let manifest = format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\ndescription = \"test\"\n\n[entry]\ncommand = [\"python3\", \"-B\", \"-u\", \"main.py\", \"{out}\"]\n"
        );
        std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
        std::fs::write(dir.join("main.py"), REPORT_PLUGIN_PY).unwrap();
    } else {
        std::fs::write(
            dir.join("plugin.toml"),
            format!("id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\ndescription = \"ui only\"\n"),
        )
        .unwrap();
    }
}

async fn call(state: &nori_bridge::Shared, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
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

async fn http_get(port: u16, path: &str) -> (u16, Value) {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let raw = String::from_utf8_lossy(&raw);
    let status: u16 = raw.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn run_serve_case(config_port: u16) {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 unavailable; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path().join("home");
    let pdir = dir.path().join("src-plugin");
    let url_out = dir.path().join("bridge-url.txt");
    write_plugin(&pdir, "urlprobe", true, Some(&url_out));

    // Install before serve so the background initial sync starts it right away.
    let packages = nori_pkg::PackageManager::open(&root).await.unwrap();
    packages
        .install(&[format!("path:{}", pdir.display())], dir.path())
        .await
        .unwrap();
    drop(packages);

    let expected_fixed = if config_port == 0 {
        None
    } else {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        Some(p)
    };
    let cfg_port = expected_fixed.unwrap_or(0);
    let handle = tokio::spawn(nori_bridge::serve(nori_bridge::BridgeConfig {
        root: root.clone(),
        workspace: dir.path().to_path_buf(),
        static_dir: None,
        port: cfg_port,
        model: None,
        extensions: Vec::new(),
    }));

    let deadline = Instant::now() + Duration::from_secs(20);
    let url = loop {
        let text = std::fs::read_to_string(&url_out).unwrap_or_default();
        if !text.trim().is_empty() {
            break text.trim().to_owned();
        }
        assert!(Instant::now() < deadline, "timed out waiting for plugin NORI_BRIDGE_URL");
        if handle.is_finished() {
            panic!("serve exited early before initial plugin sync wrote NORI_BRIDGE_URL");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    let port: u16 = url
        .trim_start_matches("http://127.0.0.1:")
        .parse()
        .unwrap_or_else(|e| panic!("unexpected NORI_BRIDGE_URL {url}: {e}"));
    assert_ne!(port, 0);
    if let Some(fixed) = expected_fixed {
        assert_eq!(port, fixed, "NORI_BRIDGE_URL port mismatch for fixed port");
    } else {
        assert_eq!(config_port, 0);
        assert_ne!(url, "http://127.0.0.1:0");
    }

    // The bound port is the one reported to plugins, and health answers on it.
    let (health_status, health) = tokio::time::timeout(
        Duration::from_secs(5),
        async {
            loop {
                if let Ok(res) = tokio::time::timeout(Duration::from_secs(2), http_get(port, "/api/health")).await {
                    break res;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        },
    )
    .await
    .expect("health timed out");
    assert_eq!(health_status, 200, "{health}");
    assert_eq!(health["ok"], true);

    let (status, plugins) = http_get(port, "/api/plugins").await;
    assert_eq!(status, 200);
    let arr = plugins.as_array().expect("plugins array");
    assert!(
        arr.iter().any(|p| p["id"] == "urlprobe" && p["running"] == true),
        "{plugins}"
    );

    handle.abort();
    let _ = handle.await;
}

#[tokio::test]
async fn serve_port_zero_reports_actual_port_in_nori_bridge_url() {
    run_serve_case(0).await;
}

#[tokio::test]
async fn serve_fixed_port_reports_same_port_in_nori_bridge_url() {
    run_serve_case(1).await;
}

#[tokio::test]
async fn removing_running_plugin_stops_process_and_leaves_consistent_state() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempdir().unwrap();
    let pdir = dir.path().join("svc");
    write_plugin(&pdir, "svc", true, Some(&dir.path().join("unused.txt")));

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

    let (status, body) = call(
        &state,
        "POST",
        "/api/plugins/install",
        Some(json!({"specs": [format!("path:{}", pdir.display())]})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(state.plugins().running().await.contains(&"svc".to_string()));

    // Disable stops it and does not allow revival; enable brings it back.
    let (status, _) = call(&state, "POST", "/api/plugins/svc/enable", Some(json!({"enabled": false}))).await;
    assert_eq!(status, 200);
    assert!(!state.plugins().running().await.contains(&"svc".to_string()));
    let (status, _) = call(&state, "POST", "/api/plugins/svc/enable", Some(json!({"enabled": true}))).await;
    assert_eq!(status, 200);
    assert!(state.plugins().running().await.contains(&"svc".to_string()));

    // Failed install (unknown registry package with no registries configured) still resyncs and keeps svc running.
    let (status, _) = call(&state, "POST", "/api/plugins/install", Some(json!({"specs": ["missing-registry-pkg"]}))).await;
    assert!(status >= 400);
    assert!(state.plugins().running().await.contains(&"svc".to_string()));

    // Removing a running plugin stops its process before removing files and reports it gone.
    let (status, body) = call(&state, "DELETE", "/api/plugins/svc", None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["removed"], json!(["svc"]));
    assert!(!state.plugins().running().await.contains(&"svc".to_string()));
    assert!(state.packages().get("svc").await.is_none());
    let (status, list) = call(&state, "GET", "/api/plugins", None).await;
    assert_eq!(status, 200);
    assert!(list.as_array().unwrap().iter().all(|p| p["id"] != "svc"));

    // Removing a non-existent package returns 404 and still leaves sync healthy.
    let (status, body) = call(&state, "DELETE", "/api/plugins/svc", None).await;
    assert_eq!(status, 404, "{body}");
}
