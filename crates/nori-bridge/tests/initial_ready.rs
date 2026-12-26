//! Fresh-seed first paint: /api/health stays instant, while /api/plugins and /api/settings wait
//! for background initial seed+sync and an SSE completion broadcast is emitted.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SLOW_DESCRIBE_PY: &str = r#"
import json, sys, time
pid = None
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        time.sleep(0.25)
        prof = {"label": "Label", "system": "sys"}
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": [], "profile": prof, "model_provider": True}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {}}) + "\n")
    sys.stdout.flush()
"#;

fn write_bundled(dir: &Path, id: &str) {
    let folder = dir.join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("plugin.toml"),
        format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\ndescription = \"bundled\"\n\n[entry]\ncommand = [\"python3\", \"-B\", \"-u\", \"main.py\"]\n"
        ),
    )
    .unwrap();
    std::fs::write(folder.join("main.py"), SLOW_DESCRIBE_PY).unwrap();
}

async fn http_get_opt(port: u16, path: &str) -> Option<(u16, Value)> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let status: u16 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    Some((status, serde_json::from_str(body).unwrap_or(Value::Null)))
}

async fn http_get(port: u16, path: &str) -> (u16, Value) {
    http_get_opt(port, path).await.expect("http request failed")
}

async fn open_events_sse(port: u16) -> tokio::net::TcpStream {
    let mut sse = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    sse.write_all(b"GET /api/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n")
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        sse.read_exact(&mut byte).await.unwrap();
        head.push(byte[0]);
    }
    assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"));
    sse
}

async fn read_sse_contains(sse: &mut tokio::net::TcpStream, needle: &str, budget: Duration) -> bool {
    tokio::time::timeout(budget, async move {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match sse.read(&mut chunk).await {
                Ok(0) | Err(_) => return false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if String::from_utf8_lossy(&buf).contains(needle) {
                        return true;
                    }
                    if buf.len() > 65_536 {
                        buf.drain(..32_768);
                    }
                }
            }
        }
    })
    .await
    .unwrap_or(false)
}

#[tokio::test]
async fn first_paint_plugins_and_settings_wait_for_initial_sync() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 unavailable; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let bundled = dir.path().join("bundled");
    let ids = ["rplug0", "rplug1", "rplug2", "rplug3", "rplug4"];
    for id in ids {
        write_bundled(&bundled, id);
    }
    unsafe { std::env::set_var("NORI_BUNDLED_PLUGINS", &bundled); }

    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(nori_bridge::serve_with_shutdown(
        nori_bridge::BridgeConfig {
            root: dir.path().join("home"),
            workspace: dir.path().to_path_buf(),
            static_dir: None,
            port,
            model: None,
            extensions: Vec::new(),
        },
        async move {
            let _ = rx.await;
        },
    ));

    // /api/health must respond quickly without waiting for slow plugin describe.
    let health_start = Instant::now();
    let (status, _) = loop {
        if let Ok(Some(res)) = tokio::time::timeout(Duration::from_secs(2), http_get_opt(port, "/api/health")).await {
            break res;
        }
        assert!(health_start.elapsed() < Duration::from_secs(5), "health never came up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(status, 200);
    assert!(health_start.elapsed() < Duration::from_secs(2));

    // Open SSE subscription before initial sync finishes so we can observe its completion event.
    let mut sse = open_events_sse(port).await;

    // First paint calls: must block past background seed+sync and return complete results.
    let (status, plugins) = tokio::time::timeout(Duration::from_secs(20), http_get(port, "/api/plugins"))
        .await
        .expect("/api/plugins hung waiting for initial sync");
    assert_eq!(status, 200);
    let arr = plugins.as_array().expect("plugins array");
    for id in ids {
        assert!(
            arr.iter().any(|p| p["id"] == id && p["running"] == true),
            "plugin {id} missing or not running on first paint: {plugins}"
        );
    }

    let (status, settings) = tokio::time::timeout(Duration::from_secs(20), http_get(port, "/api/settings"))
        .await
        .expect("/api/settings hung waiting for initial sync");
    assert_eq!(status, 200);
    for id in ids {
        assert!(
            settings["profiles"].get(id).is_some(),
            "profile {id} missing from first-paint settings: {settings}"
        );
        assert!(
            settings["providers"].as_array().is_some_and(|a| a.iter().any(|v| v == id)),
            "provider {id} missing from first-paint settings: {settings}"
        );
    }

    // Completion broadcast for clients that already connected to /api/events.
    let got_event = read_sse_contains(&mut sse, "changes", Duration::from_secs(3)).await;
    assert!(got_event, "no plugin_events broadcast after initial sync");

    drop(sse);
    let _ = tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
    unsafe { std::env::remove_var("NORI_BUNDLED_PLUGINS"); }
}
