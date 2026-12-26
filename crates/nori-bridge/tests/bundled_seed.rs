//! Fresh-machine bundled plugin seeding: installs missing defaults, respects later user choices.

use std::path::Path;

use serde_json::{Value, json};
use tempfile::tempdir;
use tower::ServiceExt;

const ECHO_PLUGIN_PY: &str = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "describe":
        sys.stdout.write(json.dumps({"type": "describe", "tools": [], "hooks": []}) + "\n")
    elif msg.get("method") == "tool":
        sys.stdout.write(json.dumps({"type": "result", "id": msg["id"], "content": "ok", "is_error": False}) + "\n")
    else:
        sys.stdout.write(json.dumps({"type": "result", "id": msg.get("id"), "data": {}}) + "\n")
    sys.stdout.flush()
"#;

fn write_plugin(dir: &Path, id: &str, with_entry: bool) {
    std::fs::create_dir_all(dir).unwrap();
    let manifest = if with_entry {
        format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\ndescription = \"test\"\n\n[entry]\ncommand = [\"python3\", \"-B\", \"-u\", \"main.py\"]\n"
        )
    } else {
        format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\ndescription = \"test\"\n\n[ui]\nmodule = \"ui/index.js\"\n"
        )
    };
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    if with_entry {
        std::fs::write(dir.join("main.py"), ECHO_PLUGIN_PY).unwrap();
    } else {
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("ui/index.js"), b"export default {};").unwrap();
    }
}

async fn build_at(root: &Path, ws: &Path) -> nori_bridge::Shared {
    nori_bridge::build(nori_bridge::BridgeConfig {
        root: root.to_path_buf(),
        workspace: ws.to_path_buf(),
        static_dir: None,
        port: 0,
        model: None,
        extensions: Vec::new(),
    })
    .await
    .unwrap()
}

async fn call(state: &nori_bridge::Shared, method: &str, path: &str, body: Option<Value>) -> Value {
    let req = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let res = nori_bridge::router(state.clone()).oneshot(req).await.unwrap();
    assert!(res.status().is_success(), "status {}", res.status());
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn bundled_plugins_seed_once_and_respect_user_choices() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 unavailable; skipping");
        return;
    }
    let dir = tempdir().unwrap();
    let bundled = dir.path().join("bundled");
    write_plugin(&bundled.join("provx"), "provx", true);
    write_plugin(&bundled.join("uiplug"), "uiplug", false);
    write_plugin(&bundled.join("keepmine"), "keepmine", false);

    // User already linked their own `keepmine` before bundled seeding ever ran.
    let user_keep = dir.path().join("user-keep");
    write_plugin(&user_keep, "keepmine", false);
    let root = dir.path().join("home");
    let packages = nori_pkg::PackageManager::open(&root).await.unwrap();
    packages.link(&user_keep).await.unwrap();
    drop(packages);

    unsafe { std::env::set_var("NORI_BUNDLED_PLUGINS", &bundled); }

    // 1) Fresh start: missing bundled plugins get installed and enabled; user's `keepmine` stays linked.
    let state1 = build_at(&root, dir.path()).await;
    let plugins1 = call(&state1, "GET", "/api/plugins", None).await;
    let arr1 = plugins1.as_array().expect("plugins array");
    assert!(arr1.iter().any(|p| p["id"] == "provx" && p["enabled"] == true && p["running"] == true), "{plugins1}");
    assert!(arr1.iter().any(|p| p["id"] == "uiplug" && p["enabled"] == true), "{plugins1}");
    let km = arr1.iter().find(|p| p["id"] == "keepmine").expect("keepmine listed");
    assert_eq!(km["source"]["type"], "link", "user link overwritten: {km}");
    drop(state1);

    // 2) User disables an installed bundled plugin; a restart must NOT re-enable or duplicate it.
    let state2 = build_at(&root, dir.path()).await;
    call(&state2, "POST", "/api/plugins/uiplug/enable", Some(json!({"enabled": false}))).await;
    drop(state2);

    let state3 = build_at(&root, dir.path()).await;
    let plugins3 = call(&state3, "GET", "/api/plugins", None).await;
    let arr3 = plugins3.as_array().unwrap();
    let ui = arr3.iter().find(|p| p["id"] == "uiplug").expect("uiplug still present");
    assert_eq!(ui["enabled"], false, "user-disabled bundled plugin got re-enabled on restart");
    assert_eq!(arr3.iter().filter(|p| p["id"] == "provx").count(), 1);
    drop(state3);
}
