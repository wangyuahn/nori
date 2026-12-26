//! The API's failure paths: every failed call answers with the same JSON shape and a status that
//! says what the caller can do about it.

use axum::{Router, extract::State, routing::get};
use nori_bridge::{BridgeConfig, BridgeExtension, Shared, router};
use nori_core::{AgentBuilder, AgentEvent, CoreResult};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

async fn call(
    state: &nori_bridge::Shared,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    let request = match body {
        Some(body) => request
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
        None => request.body(axum::body::Body::empty()).unwrap(),
    };
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

async fn state() -> (TempDir, nori_bridge::Shared) {
    let dir = tempfile::tempdir().unwrap();
    let state = nori_bridge::build(BridgeConfig {
        root: dir.path().join("home"),
        workspace: dir.path().to_path_buf(),
        static_dir: None,
        port: 0,
        model: None,
        extensions: Vec::new(),
    })
    .await
    .unwrap();
    (dir, state)
}

#[tokio::test]
async fn failures_are_json_with_a_kind() {
    let (_dir, state) = state().await;

    let (status, body) = call(&state, "GET", "/api/nothing/here", None).await;
    assert_eq!(status, 404);
    assert_eq!(body["kind"], "not_found");

    let (status, body) = call(&state, "POST", "/api/sessions", Some(json!({"title": "x"}))).await;
    assert_eq!(status, 200, "{body}");
    let id = body["id"].as_str().unwrap().to_owned();

    let (status, body) = call(&state, "GET", "/api/sessions/not-a-uuid", None).await;
    assert_eq!(status, 400);
    assert_eq!(body["kind"], "bad_request");

    let missing = "/api/sessions/00000000-0000-0000-0000-000000000000";
    let (status, body) = call(&state, "GET", missing, None).await;
    assert_eq!(status, 404);
    assert_eq!(body["kind"], "not_found");
    let (status, _) = call(&state, "GET", &format!("{missing}/journal"), None).await;
    assert_eq!(status, 404);

    let (status, body) = call(
        &state,
        "PATCH",
        &format!("/api/sessions/{id}"),
        Some(json!({"title": "  "})),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["kind"], "bad_request");

    let (status, body) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"workspace": "/no/such/dir"})),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("/no/such/dir"));

    let (status, _) = call(&state, "POST", &format!("/api/sessions/{id}/cancel"), None).await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn a_malformed_body_is_answered_with_json() {
    let (_dir, state) = state().await;
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/sessions")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("{ \"title\": "))
        .unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status().as_u16(), 400);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["kind"], "bad_request");
    assert!(!body["error"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn a_session_can_be_renamed_and_removed() {
    let (_dir, state) = state().await;
    let (_, created) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"title": "old"})),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/api/sessions/{id}");

    let (status, renamed) = call(&state, "PATCH", &path, Some(json!({"title": "new"}))).await;
    assert_eq!(status, 200, "{renamed}");
    assert_eq!(renamed["title"], "new");

    let (status, _) = call(&state, "DELETE", &path, None).await;
    assert_eq!(status, 200);
    let (status, _) = call(&state, "GET", &path, None).await;
    assert_eq!(status, 404);
    let (status, _) = call(&state, "DELETE", &path, None).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_sessions_workspace_can_be_updated() {
    let (dir, state) = state().await;
    let (_, created) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"title": "workspace"})),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/api/sessions/{id}");

    let next = dir.path().join("project-a");
    std::fs::create_dir_all(&next).unwrap();

    let (status, updated) = call(
        &state,
        "PATCH",
        &path,
        Some(json!({"workspace": next})),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["workspace"], json!(next.to_string_lossy()));

    let (status, fetched) = call(&state, "GET", &path, None).await;
    assert_eq!(status, 200);
    assert_eq!(fetched["workspace"], json!(next.to_string_lossy()));

    let (status, body) = call(
        &state,
        "PATCH",
        &path,
        Some(json!({"workspace": dir.path().join("missing")})),
    )
    .await;
    assert_eq!(status, 400, "{body}");

    let (status, _) = call(&state, "PATCH", &path, Some(json!({}))).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn items_can_be_inserted_into_a_context_and_the_prompt_sections_are_listed() {
    let (_dir, state) = state().await;
    let (_, created) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"title": "insert"})),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_owned();
    let (status, body) = call(
        &state,
        "POST",
        &format!("/api/sessions/{id}/context/insert"),
        Some(json!({ "source": "note", "items": [{ "role": "user", "content": "kept" }] })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (_, context) = call(&state, "GET", &format!("/api/sessions/{id}/context"), None).await;
    assert_eq!(context["items"][0]["content"], "kept");
    assert_eq!(context["items"][0]["name"], "note");

    let (status, sections) = call(&state, "GET", "/api/prompts", None).await;
    assert_eq!(status, 200);
    assert_eq!(sections, json!([]));
}

/// A Rust plugin compiled into the application: it adds a route and watches the events.
struct Probe {
    seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl BridgeExtension for Probe {
    fn id(&self) -> &str {
        "probe"
    }

    fn agent(&self, builder: AgentBuilder) -> CoreResult<AgentBuilder> {
        Ok(builder)
    }

    fn routes(&self, router: Router<Shared>) -> Router<Shared> {
        router.route(
            "/api/probe",
            get(|State(state): State<Shared>| async move {
                let tools = state.agent().plugins().read().await.tools().len();
                axum::Json(json!({ "tools": tools }))
            }),
        )
    }

    fn on_event(&self, event: &AgentEvent) {
        let name = match event {
            AgentEvent::TurnStarted { .. } => "turn_started",
            AgentEvent::TurnFailed { .. } => "turn_failed",
            _ => return,
        };
        self.seen.lock().unwrap().push(name.to_owned());
    }
}

#[tokio::test]
async fn an_extension_adds_routes_and_sees_turn_events() {
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let state = nori_bridge::build(BridgeConfig {
        root: dir.path().join("home"),
        workspace: dir.path().to_path_buf(),
        static_dir: None,
        port: 0,
        model: None,
        extensions: vec![Arc::new(Probe { seen: seen.clone() })],
    })
    .await
    .unwrap();

    let (status, body) = call(&state, "GET", "/api/probe", None).await;
    assert_eq!(status, 200, "{body}");
    assert!(body["tools"].as_u64().unwrap() >= 6);

    let (_, created) = call(
        &state,
        "POST",
        "/api/sessions",
        Some(json!({"title": "probe"})),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_owned();
    let (status, body) = call(
        &state,
        "POST",
        &format!("/api/sessions/{id}/messages"),
        Some(json!({"text": "go"})),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // No model is configured, so the turn fails; the extension is told, in order.
    for _ in 0..100 {
        if seen.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(*seen.lock().unwrap(), vec!["turn_started", "turn_failed"]);
    let (_, session) = call(&state, "GET", &format!("/api/sessions/{id}"), None).await;
    assert_eq!(session["status"], "failed");
    assert!(
        session["last_error"]
            .as_str()
            .unwrap()
            .contains("no model is configured")
    );
}

#[tokio::test]
async fn directories_are_listed_for_the_activity_chooser() {
    let (dir, state) = state().await;
    std::fs::create_dir(dir.path().join("Beta")).unwrap();
    std::fs::create_dir(dir.path().join("alpha")).unwrap();
    std::fs::write(dir.path().join("a-file.txt"), "x").unwrap();
    let root = dir.path().canonicalize().unwrap();

    // No path: the server's workspace. Only directories are listed, whatever the case of the name.
    let (status, body) = call(&state, "GET", "/api/directories", None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["path"], root.to_str().unwrap());
    let names: Vec<&str> = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["alpha", "Beta", "home"]);

    let inside = root.join("alpha");
    let (status, body) = call(
        &state,
        "GET",
        &format!("/api/directories?path={}", inside.display()),
        None,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["path"], inside.to_str().unwrap());
    assert_eq!(body["parent"], root.to_str().unwrap());
    assert_eq!(body["entries"], json!([]));

    let (status, body) = call(&state, "GET", "/api/directories?path=/no/such/dir", None).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["kind"], "bad_request");
    assert!(body["error"].as_str().unwrap().contains("/no/such/dir"));
}

#[tokio::test]
async fn saving_context_broadcasts_context_edited_to_event_subscribers() {
    use axum::body::HttpBody;

    let (_dir, state) = state().await;
    let (_, session) = call(&state, "POST", "/api/sessions", Some(json!({"title": "ctx-save"}))).await;
    let id = session["id"].as_str().unwrap().to_owned();

    let request = axum::http::Request::builder()
        .method("GET")
        .uri(format!("/api/sessions/{id}/events"))
        .body(axum::body::Body::empty())
        .unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let mut body = response.into_body();

    let (status, _) = call(
        &state,
        "PUT",
        &format!("/api/sessions/{id}/context"),
        Some(json!({"items": [{"role": "user", "content": "updated via test"}]})),
    )
    .await;
    assert_eq!(status, 200);

    let received = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let frame = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await;
            match frame {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        let text = String::from_utf8_lossy(&data);
                        if text.contains("context_edited") {
                            return true;
                        }
                    }
                }
                _ => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(received, "expected a context_edited SSE event after PUT /context");
}

#[tokio::test]
async fn retry_plugins_returns_plugin_views() {
    let (dir, state) = state().await;
    let pdir = dir.path().join("demo-plugin");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(
        pdir.join("plugin.toml"),
        b"id = \"demo-plugin\"\nname = \"demo-plugin\"\nversion = \"0.1.0\"\ndescription = \"retry test\"\n",
    )
    .unwrap();

    let (status, linked) = call(
        &state,
        "POST",
        "/api/plugins/link",
        Some(json!({ "path": pdir })),
    )
    .await;
    assert_eq!(status, 200, "{linked}");

    let (status, retried) = call(&state, "POST", "/api/plugins/retry", None).await;
    assert_eq!(status, 200, "{retried}");
    let items = retried.as_array().expect("retry returns a JSON array");
    assert!(!items.is_empty());
    for item in items {
        assert!(item.get("id").is_some(), "{item}");
        assert!(item.get("enabled").is_some(), "{item}");
        assert!(item.get("running").is_some(), "{item}");
    }

    let (status, listed) = call(&state, "GET", "/api/plugins", None).await;
    assert_eq!(status, 200);
    assert_eq!(retried, listed);
}
