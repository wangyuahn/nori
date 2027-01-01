#![cfg(windows)]

use std::{path::Path, process::Stdio, time::{Duration, Instant}};

use nori_core::{BashTool, SessionId, Tool, ToolContext};
use nori_core::background::{BackgroundRunTool, BackgroundStatus, get_background};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn make_ctx(dir: &Path) -> ToolContext {
    let (events, rx) = mpsc::unbounded_channel();
    std::mem::forget(rx);
    ToolContext {
        session_id: SessionId::new(),
        workspace: dir.to_path_buf(),
        session_dir: dir.join("session"),
        call_id: "verify-win".into(),
        cancellation: CancellationToken::new(),
        events,
        input_modalities: None,
    }
}

async fn run_bash(dir: &Path, command: &str, timeout_s: u64) -> CoreOrString {
    let res = tokio::time::timeout(
        Duration::from_secs(timeout_s + 20),
        BashTool::default().execute(make_ctx(dir), json!({"command": command, "timeout_s": timeout_s})),
    )
    .await
    .expect("bash tool timed out beyond outer guard")
    .expect("bash tool returned Err");
    CoreOrString {
        is_error: res.is_error,
        content: res.content,
    }
}

struct CoreOrString {
    is_error: bool,
    content: String,
}

async fn dump_win_procs(label: &str) {
    let out = tokio::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='bash.exe' or Name='sleep.exe'\" | Select-Object ProcessId,ParentProcessId,Name,CommandLine | Format-Table -AutoSize | Out-String -Width 400",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await;
    println!("=== PROCESS TREE {label} ===\n{}", match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(e) => format!("ps dump failed: {e}"),
    });
}

async fn probe_taskkill(pid: u32) {
    let out = tokio::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .output()
        .await;
    match out {
        Ok(o) => println!("manual taskkill {pid}: code={:?} stdout={} stderr={}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
        Err(e) => println!("manual taskkill {pid} spawn failed: {e}"),
    }
}

#[tokio::test]
async fn issue3_windows_shell_discovery_both_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let out = run_bash(dir, "echo hello-from-bash-exe", 20).await;
    assert!(!out.is_error, "bash failed: {}", out.content);
    assert!(out.content.contains("hello-from-bash-exe"), "unexpected output: {}", out.content);

    let bg = tokio::time::timeout(
        Duration::from_secs(20),
        BackgroundRunTool.execute(make_ctx(dir), json!({"command": "echo bg-bash-ok && sleep 1", "description": "verify bg shell"})),
    )
    .await
    .expect("background tool timed out")
    .expect("background tool Err");
    assert!(!bg.is_error, "background failed: {}", bg.content);
    let v: Value = serde_json::from_str(&bg.content).expect("background json result");
    let task_id = v["task_id"].as_str().expect("task_id string").to_string();
    let task = get_background(&task_id).expect("task in registry");

    for _ in 0..50 {
        if task.info().status == BackgroundStatus::Exited {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(task.info().status, BackgroundStatus::Exited, "bg task did not exit");
    let log = std::fs::read_to_string(task.output_path()).unwrap_or_default();
    assert!(log.contains("bg-bash-ok"), "bg log missing marker: {log}");
    println!("PASS issue #3: foreground bash.exe and background shell discovery both work");
}

#[tokio::test]
async fn issue4_windows_background_cancel_stops_tree() {
    let tmp = tempfile::tempdir().unwrap();
    // Keep tempdir out of process CWD so we never block on tempdir cleanup retries.
    let dir = tmp.path().join("inner");
    std::fs::create_dir_all(&dir).unwrap();

    let cmd = "sleep 120 & p1=$!; sleep 120 & p2=$!; echo \"$p1 $p2\" > child_pids.txt; while true; do echo tick >> heartbeat.log; sleep 0.2; done";
    let bg = BackgroundRunTool.execute(make_ctx(&dir), json!({"command": cmd, "description": "heartbeat cancel verify"}))
        .await
        .expect("start bg");
    let v: Value = serde_json::from_str(&bg.content).expect("bg json");
    let task_id = v["task_id"].as_str().unwrap().to_string();
    let task = get_background(&task_id).unwrap();
    println!("background root bash win pid = {}", task.info().pid);

    let mut ready = false;
    for _ in 0..60 {
        let hb = std::fs::metadata(dir.join("heartbeat.log")).map(|m| m.len()).unwrap_or(0);
        if hb > 0 && dir.join("child_pids.txt").exists() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(ready, "heartbeat never started");
    dump_win_procs("before kill").await;

    let t0 = Instant::now();
    task.kill().await;
    let kill_secs = t0.elapsed().as_secs_f64();
    println!("task.kill() took {kill_secs:.2}s");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    dump_win_procs("1s after kill").await;

    let size1 = std::fs::metadata(dir.join("heartbeat.log")).map(|m| m.len()).unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let size2 = std::fs::metadata(dir.join("heartbeat.log")).map(|m| m.len()).unwrap_or(0);

    let pids_txt = std::fs::read_to_string(dir.join("child_pids.txt")).unwrap();
    let parts: Vec<&str> = pids_txt.split_whitespace().collect();
    let check = run_bash(&dir, &format!("ps -p {},{} 2>/dev/null; true", parts[0], parts[1]), 10).await;
    println!("ps of original sleep MSYS pids: {}", check.content);

    // Clean up any survivors via explicit per-winpid taskkill for test hygiene and diagnostics.
    let psout = tokio::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Process sleep -ErrorAction SilentlyContinue | ForEach-Object { $_.Id }"])
        .output()
        .await
        .ok();
    if let Some(o) = psout {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            if let Ok(wpid) = line.trim().parse::<u32>() {
                probe_taskkill(wpid).await;
            }
        }
    }

    assert_eq!(task.info().status, BackgroundStatus::Exited);
    assert_eq!(size1, size2, "heartbeat kept being written after cancel");
    assert!(!check.content.lines().any(|l| l.contains("/usr/bin/sleep")), "grandchild sleep survived cancel (see process tree above)");
    println!("PASS issue #4a: background cancel killed whole tree and heartbeat stopped");
}

#[tokio::test]
async fn issue4_windows_foreground_timeout_kills_descendants() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("inner");
    std::fs::create_dir_all(&dir).unwrap();

    let t0 = Instant::now();
    let out = run_bash(&dir, "sleep 120 & echo $! > fg_pid.txt; echo ready; sleep 120", 2).await;
    println!("foreground timeout BashTool returned after {:.2}s: {}", t0.elapsed().as_secs_f64(), out.content);
    tokio::time::sleep(Duration::from_millis(500)).await;
    dump_win_procs("after foreground timeout").await;

    let pid_str = std::fs::read_to_string(dir.join("fg_pid.txt")).expect("pid file written before timeout");
    let pid = pid_str.trim();
    let check = run_bash(&dir, &format!("ps -p {pid} 2>/dev/null; true"), 10).await;

    let psout = tokio::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Process sleep -ErrorAction SilentlyContinue | ForEach-Object { $_.Id }"])
        .output()
        .await
        .ok();
    if let Some(o) = psout {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            if let Ok(wpid) = line.trim().parse::<u32>() {
                probe_taskkill(wpid).await;
            }
        }
    }

    assert!(out.content.contains("timeout"), "expected timeout result");
    assert!(!check.content.lines().any(|l| l.contains("/usr/bin/sleep")), "foreground grandchild sleep survived timeout (see process tree above)");
    println!("PASS issue #4b: foreground timeout killed shell and descendant sleep processes");
}
