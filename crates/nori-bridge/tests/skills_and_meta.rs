use std::{
    path::Path,
    sync::Arc,
    time::Duration,
};

use nori_bridge::{BridgeConfig, BridgeExtension, Shared, router};
use nori_core::{
    Agent, AgentBuilder, CoreResult, FileContextStore, JsonSessionStore, OpenAiCompatible, Plugin,
    PluginManifest, SessionId, SkillSpec, UnavailableModel,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;
use tower::ServiceExt;

async fn call(state: &Shared, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    let request = match body {
        Some(body) => request.body(axum::body::Body::from(body.to_string())).unwrap(),
        None => request.body(axum::body::Body::empty()).unwrap(),
    };
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

struct BcorePlugin;

impl Plugin for BcorePlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "bcore".into(),
            version: "1".into(),
            display_name: "Bcore".into(),
            description: "Test skills".into(),
            priority: 0,
            hooks_global: false,
        }
    }
    fn skills(&self) -> Vec<SkillSpec> {
        vec![
            SkillSpec {
                id: "rules".into(),
                name: None,
                description: "Rules description".into(),
                prompt: "BCORE RULES PROMPT BODY".into(),
                tools: vec!["grep".into()],
                priority: 5,
                default_enabled: false,
            },
            SkillSpec {
                id: "bcore:always".into(),
                name: Some("Always".into()),
                description: String::new(),
                prompt: "Always prompt".into(),
                tools: Vec::new(),
                priority: 1,
                default_enabled: true,
            },
        ]
    }
}

struct Ext;

impl BridgeExtension for Ext {
    fn id(&self) -> &str {
        "skill-test-ext"
    }
    fn agent(&self, builder: AgentBuilder) -> CoreResult<AgentBuilder> {
        builder.plugin(Arc::new(BcorePlugin))
    }
}

async fn make_state(dir: &Path, model: Option<OpenAiCompatible>) -> Shared {
    let root = dir.join("home");
    std::fs::create_dir_all(root.join("skills/local-note")).unwrap();
    std::fs::write(
        root.join("skills/local-note/SKILL.md"),
        "LOCAL NOTE PROMPT",
    )
    .unwrap();
    nori_bridge::build(BridgeConfig {
        root,
        workspace: dir.to_path_buf(),
        static_dir: None,
        port: 0,
        model,
        extensions: vec![Arc::new(Ext)],
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn session_group_skills_patch_atomicity_and_skills_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let state = make_state(dir.path(), None).await;

    let (status, listed) = call(&state, "GET", "/api/skills", None).await;
    assert_eq!(status, 200, "{listed}");
    let arr = listed.as_array().unwrap();
    assert!(arr.windows(2).all(|w| w[0]["id"].as_str().unwrap() < w[1]["id"].as_str().unwrap()));
    let rule = arr.iter().find(|item| item["id"] == "bcore:rules").unwrap();
    for key in ["id", "name", "description", "plugin_id", "origin", "tools", "priority", "default_enabled", "prompt_chars"] {
        assert!(rule.get(key).is_some(), "missing {key}: {rule}");
    }
    assert_eq!(rule["name"], "rules");
    assert_eq!(rule["origin"], "plugin");
    assert_eq!(rule["plugin_id"], "bcore");
    assert_eq!(rule["prompt_chars"], json!("BCORE RULES PROMPT BODY".chars().count()));
    assert!(rule.get("prompt").is_none(), "list must omit prompt: {rule}");
    let local = arr.iter().find(|item| item["id"] == "local-note").unwrap();
    assert_eq!(local["origin"], "local");
    assert!(local["plugin_id"].is_null());

    let (status, single) = call(&state, "GET", "/api/skills/bcore:rules", None).await;
    assert_eq!(status, 200, "{single}");
    assert_eq!(single["prompt"], "BCORE RULES PROMPT BODY");
    let (status, encoded) = call(&state, "GET", "/api/skills/bcore%3Arules", None).await;
    assert_eq!(status, 200, "{encoded}");
    assert_eq!(encoded["id"], "bcore:rules");
    let (status, missing) = call(&state, "GET", "/api/skills/no-such-skill", None).await;
    assert_eq!(status, 404);
    assert_eq!(missing["kind"], "not_found");

    let (status, created) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"title": "meta", "group": " dev ", "skills": ["bcore:rules"]})),
    )
    .await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["group"], "dev");
    assert_eq!(created["archived"], false);
    assert_eq!(created["skills"], json!(["bcore:rules"]));
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/api/sessions/{id}");

    let raw_meta: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("home/sessions").join(&id).join("meta.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(raw_meta["group"], "dev");
    assert_eq!(raw_meta["skills"], json!(["bcore:rules"]));

    let restarted_agent = Agent::new(
        Arc::new(UnavailableModel("offline".into())),
        Arc::new(FileContextStore::new(dir.path().join("home/sessions"))),
        Arc::new(JsonSessionStore::new(dir.path().join("home/sessions"))),
    );
    let reloaded = restarted_agent
        .get_session(&id.parse::<SessionId>().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.group.as_deref(), Some("dev"));
    assert_eq!(reloaded.skills, vec!["bcore:rules".to_owned()]);

    let initial_updated = created["updated_at_ms"].as_u64().unwrap();
    tokio::time::sleep(Duration::from_millis(15)).await;

    let (status, body) = call(&state, "PATCH", &path, Some(json!({"group": "next"}))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["group"], "next");
    assert_eq!(body["updated_at_ms"], json!(initial_updated));

    let (status, body) = call(&state, "PATCH", &path, Some(json!({"archived": true}))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["archived"], true);
    assert_eq!(body["updated_at_ms"], json!(initial_updated));

    let (status, body) = call(&state, "PATCH", &path, Some(json!({"skills": ["local-note"]}))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["skills"], json!(["local-note"]));

    let (status, _) = call(&state, "PATCH", &path, Some(json!({"skills": ["bcore:rules", "unknown"]}))).await;
    assert_eq!(status, 400);
    let (_, after_bad) = call(&state, "GET", &path, None).await;
    assert_eq!(after_bad["skills"], json!(["local-note"]));

    let (status, body) = call(
        &state,
        "PATCH",
        &path,
        Some(json!({"group": "changed-but-rollback", "skills": ["unknown"]})),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["kind"], "bad_request");
    let (_, after_atomic) = call(&state, "GET", &path, None).await;
    assert_eq!(after_atomic["group"], "next");

    let (status, _) = call(
        &state,
        "PATCH",
        &path,
        Some(json!({"group": "also-rollback", "workspace": "/no/such/workspace/dir"})),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(call(&state, "GET", &path, None).await.1["group"], "next");

    let (status, _) = call(&state, "PATCH", &path, Some(json!({"group": "x".repeat(65)}))).await;
    assert_eq!(status, 400);
    let (status, _) = call(&state, "PATCH", &path, Some(json!({"group": "line1\nline2"}))).await;
    assert_eq!(status, 400);

    let (status, cleared) = call(&state, "PATCH", &path, Some(json!({"group": ""}))).await;
    assert_eq!(status, 200);
    assert!(cleared.get("group").is_none() || cleared["group"].is_null());
    let (status, empty_list) = call(&state, "PATCH", &path, Some(json!({"skills": []}))).await;
    assert_eq!(status, 200);
    assert!(empty_list.get("skills").is_none() || empty_list["skills"] == json!([]));

    let (status, bad_post) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"group": "ok-group", "skills": ["unknown"]})),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(bad_post["kind"], "bad_request");
}

async fn serve_blocking_sse(
    listener: tokio::net::TcpListener,
    started: Arc<Notify>,
    release: Arc<Notify>,
) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let started = started.clone();
        let release = release.clone();
        tokio::spawn(async move {
            let _ = handle_conn(&mut stream, started, release).await;
        });
    }
}

async fn handle_conn(
    stream: &mut tokio::net::TcpStream,
    started: Arc<Notify>,
    release: Arc<Notify>,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(end) = find_subslice(&buf, b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buf[..end]).into_owned();
            let len = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                })
                .unwrap_or(0);
            if buf.len() >= end + 4 + len {
                break;
            }
        }
    }
    started.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), release.notified())
        .await
        .ok();
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[tokio::test]
async fn running_patch_group_archived_skills_succeed_and_survive_turn_end() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = tokio::spawn(serve_blocking_sse(listener, started.clone(), release.clone()));

    let model = OpenAiCompatible::new(format!("http://{addr}"), "key", "model");
    let state = make_state(dir.path(), Some(model)).await;

    let (_, created) = call(&state, "POST", "/api/sessions", Some(json!({"title": "running"}))).await;
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/api/sessions/{id}");

    let (status, sent) = call(
        &state,
        "POST",
        &format!("{path}/messages"),
        Some(json!({"text": "hello", "wait": false})),
    )
    .await;
    assert_eq!(status, 200, "{sent}");
    tokio::time::timeout(Duration::from_secs(10), started.notified())
        .await
        .expect("model request started");
    tokio::time::sleep(Duration::from_millis(30)).await;

    let (_, before) = call(&state, "GET", &path, None).await;
    let updated_at = before["updated_at_ms"].as_u64().unwrap();
    assert_eq!(before["status"], "running");

    let (status, patched) = call(
        &state,
        "PATCH",
        &path,
        Some(json!({"group": "during-turn", "archived": true})),
    )
    .await;
    assert_eq!(status, 200, "{patched}");
    assert_eq!(patched["group"], "during-turn");
    assert_eq!(patched["archived"], true);
    assert_eq!(patched["updated_at_ms"], json!(updated_at));

    let (status, patched) = call(
        &state,
        "PATCH",
        &path,
        Some(json!({"skills": ["bcore:rules"]})),
    )
    .await;
    assert_eq!(status, 200, "{patched}");
    assert_eq!(patched["skills"], json!(["bcore:rules"]));
    assert_eq!(patched["updated_at_ms"], json!(updated_at));

    let (status, _) = call(&state, "PATCH", &path, Some(json!({"title": "blocked"}))).await;
    assert_eq!(status, 409);

    release.notify_waiters();
    let mut finished = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let (_, current) = call(&state, "GET", &path, None).await;
        if current["status"] == "idle" {
            finished = true;
            assert_eq!(current["group"], "during-turn");
            assert_eq!(current["archived"], true);
            assert_eq!(current["skills"], json!(["bcore:rules"]));
            break;
        }
    }
    assert!(finished, "turn did not finish cleanly");
    server.abort();
}
