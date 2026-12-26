//! `serve` must exit promptly and stop plugin processes even when SSE clients stay connected.


use std::time::{Duration, Instant};

use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PID_PLUGIN_PY: &str = r#"
import json, os, sys
pid_file = sys.argv[1]
with open(pid_file, "w", encoding="utf-8") as f:
    f.write(str(os.getpid()))
    f.flush()
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": []}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {}}) + "\n")
    sys.stdout.flush()
"#;

async fn http_get_opt(port: u16, path: &str) -> Option<(u16, serde_json::Value)> {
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
    Some((status, serde_json::from_str(body).unwrap_or(serde_json::Value::Null)))
}

async fn http_get(port: u16, path: &str) -> (u16, serde_json::Value) {
    http_get_opt(port, path).await.expect("http request failed")
}

fn child_running_or_zombie(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let proc_dir = std::path::PathBuf::from(format!("/proc/{pid}"));
        proc_dir.exists()
            && std::fs::read_to_string(proc_dir.join("stat"))
                .map(|s| !s.contains(") Z "))
                .unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

#[tokio::test]
async fn serve_exits_and_stops_plugins_with_sse_open_on_shutdown() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 unavailable; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path().join("home");
    let pdir = dir.path().join("src-plugin");
    let pid_file = dir.path().join("child.pid");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(
        pdir.join("plugin.toml"),
        format!(
            "id = \"ssestop\"\nname = \"ssestop\"\nversion = \"0.1.0\"\ndescription = \"t\"\n\n[entry]\ncommand = [\"python3\", \"-B\", \"-u\", \"main.py\", \"{}\"]\n",
            pid_file.to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    std::fs::write(pdir.join("main.py"), PID_PLUGIN_PY).unwrap();

    let packages = nori_pkg::PackageManager::open(&root).await.unwrap();
    packages
        .install(&[format!("path:{}", pdir.display())], dir.path())
        .await
        .unwrap();
    drop(packages);

    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(nori_bridge::serve_with_shutdown(
        nori_bridge::BridgeConfig {
            root,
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

    // Wait until health and plugin sync are both up.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Some((200, plugins))) = tokio::time::timeout(Duration::from_secs(2), http_get_opt(port, "/api/plugins")).await
            && plugins.as_array().is_some_and(|a| a.iter().any(|p| p["id"] == "ssestop" && p["running"] == true))
        {
            break;
        }
        if Instant::now() >= deadline {
            let (_, plugins) = http_get(port, "/api/plugins").await;
            panic!("plugin did not start in time: {plugins}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let child_pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(child_running_or_zombie(child_pid), "child {child_pid} should be running");

    // Open an SSE connection, read response headers, and deliberately NEVER close it.
    let mut sse = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    sse.write_all(b"GET /api/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n")
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        tokio::time::timeout(Duration::from_secs(5), sse.read_exact(&mut byte))
            .await
            .expect("timed out reading SSE headers")
            .unwrap();
        head.push(byte[0]);
        assert!(head.len() < 16_384, "SSE header too large");
    }
    let head_text = String::from_utf8_lossy(&head);
    assert!(head_text.starts_with("HTTP/1.1 200"), "{head_text}");
    assert!(head_text.to_lowercase().contains("text/event-stream"), "{head_text}");

    // Trigger shutdown without touching process-global signals or killing the test runner.
    let start = Instant::now();
    tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("serve hung with SSE stream still open after shutdown")
        .expect("serve task panicked")
        .expect("serve returned error");
    assert!(start.elapsed() < Duration::from_secs(5));

    drop(sse);

    // The Python plugin child process must have been killed by plugin teardown.
    let deadline = Instant::now() + Duration::from_secs(3);
    while child_running_or_zombie(child_pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !child_running_or_zombie(child_pid),
        "plugin child process {child_pid} still alive after serve returned"
    );
}
