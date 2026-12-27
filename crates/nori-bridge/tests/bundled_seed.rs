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

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn bundled_plugins_seed_once_and_respect_user_choices() {
    let _env_guard = ENV_LOCK.lock().await;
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
    unsafe { std::env::remove_var("NORI_BUNDLED_PLUGINS") };
}

fn write_ui_plugin(dir: &Path, id: &str, tag: &str) {
    write_plugin(dir, id, false);
    std::fs::write(
        dir.join("ui/index.js"),
        format!("export default {{ tag: '{tag}' }};\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn bundled_plugins_upgrade_refreshes_copies_and_preserves_user_choices() {
    let _env_guard = ENV_LOCK.lock().await;
    let dir = tempdir().unwrap();
    let bundled1 = dir.path().join("app-v1/plugins");
    let bundled2 = dir.path().join("app-v2/plugins");
    for id in ["auto", "off", "gone"] {
        write_ui_plugin(&bundled1.join(id), id, "v1");
    }
    write_ui_plugin(&bundled1.join("keep"), "keep", "bundle-v1-keep");

    let user_keep = dir.path().join("user-keep");
    write_ui_plugin(&user_keep, "keep", "user-linked");
    let root = dir.path().join("home");
    let packages = nori_pkg::PackageManager::open(&root).await.unwrap();
    packages.link(&user_keep).await.unwrap();
    drop(packages);

    unsafe { std::env::set_var("NORI_BUNDLED_PLUGINS", &bundled1) };
    let state1 = build_at(&root, dir.path()).await;
    let plugins1 = call(&state1, "GET", "/api/plugins", None).await;
    assert_eq!(plugins1.as_array().unwrap().len(), 4, "{plugins1}");
    call(
        &state1,
        "POST",
        "/api/plugins/off/enable",
        Some(json!({"enabled": false})),
    )
    .await;
    drop(state1);

    // Simulate bytecode caches in the store copy (must not trigger refresh loops) and a user uninstall.
    {
        let packages = nori_pkg::PackageManager::open(&root).await.unwrap();
        let auto_dir = packages.package_dir("auto").await.unwrap();
        std::fs::create_dir_all(auto_dir.join("__pycache__")).unwrap();
        std::fs::write(auto_dir.join("__pycache__/main.pyc"), b"bytecode").unwrap();
        packages.remove("gone").await.unwrap();
    }

    // App upgrade: same plugin.toml versions, changed payload files; one new bundle default.
    for id in ["auto", "off"] {
        write_ui_plugin(&bundled2.join(id), id, "v2");
    }
    write_ui_plugin(&bundled2.join("keep"), "keep", "bundle-v2-keep");
    write_ui_plugin(&bundled2.join("added"), "added", "v2");

    unsafe { std::env::set_var("NORI_BUNDLED_PLUGINS", &bundled2) };
    let state2 = build_at(&root, dir.path()).await;
    let plugins2 = call(&state2, "GET", "/api/plugins", None).await;
    let arr2 = plugins2.as_array().unwrap();
    let find = |id: &str| arr2.iter().find(|p| p["id"] == id).unwrap().clone();
    assert_eq!(find("auto")["enabled"], true);
    assert_eq!(find("off")["enabled"], false, "refresh must not re-enable a disabled plugin");
    assert_eq!(find("added")["enabled"], true, "new bundle defaults are seeded");
    assert_eq!(find("keep")["source"]["type"], "link", "user link overwritten by bundle");
    assert!(arr2.iter().all(|p| p["id"] != "gone"), "user-uninstalled bundled plugin came back: {plugins2}");
    drop(state2);

    let auto_index = {
        let packages = nori_pkg::PackageManager::open(&root).await.unwrap();
        let auto_dir = packages.package_dir("auto").await.unwrap();
        assert!(std::fs::read_to_string(auto_dir.join("ui/index.js")).unwrap().contains("v2"));
        let off_dir = packages.package_dir("off").await.unwrap();
        assert!(std::fs::read_to_string(off_dir.join("ui/index.js")).unwrap().contains("v2"));
        assert!(!packages.get("off").await.unwrap().enabled);
        assert!(packages.get("gone").await.is_none());
        assert!(matches!(
            packages.get("keep").await.unwrap().source,
            nori_pkg::Source::Link { .. }
        ));
        assert!(std::fs::read_to_string(user_keep.join("ui/index.js")).unwrap().contains("user-linked"));
        auto_dir.join("ui/index.js")
    };
    // Add a fresh __pycache__ to the upgraded store copy and verify steady-state restarts do not reinstall.
    let auto_store = auto_index.parent().unwrap().parent().unwrap();
    std::fs::create_dir_all(auto_store.join("__pycache__")).unwrap();
    std::fs::write(auto_store.join("__pycache__/new.pyc"), b"cache").unwrap();
    let mtime1 = std::fs::metadata(&auto_index).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));

    let state3 = build_at(&root, dir.path()).await;
    let mtime2 = std::fs::metadata(&auto_index).unwrap().modified().unwrap();
    assert_eq!(mtime1, mtime2, "steady-state restart reinstalled an up-to-date bundle copy");
    let plugins3 = call(&state3, "GET", "/api/plugins", None).await;
    assert_eq!(plugins3.as_array().unwrap().iter().find(|p| p["id"] == "off").unwrap()["enabled"], false);
    drop(state3);
    unsafe { std::env::remove_var("NORI_BUNDLED_PLUGINS") };
}
