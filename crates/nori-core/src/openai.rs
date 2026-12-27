//! An OpenAI-compatible chat completions client. Any provider that speaks that API works with it; other
//! APIs are a `Model` implementation away.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    ContextItem, CoreError, CoreResult, Model, ModelEvent, ModelEventStream, ModelRequest,
    ModelTool, Role,
};

#[derive(Clone)]
pub struct OpenAiCompatible {
    base_url: String,
    api_key: String,
    model: String,
    client: reqwest::Client,
    include_usage: bool,
    retries: usize,
    return_reasoning: bool,
}

impl std::fmt::Debug for OpenAiCompatible {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenAiCompatible")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl OpenAiCompatible {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            model: model.into(),
            client: reqwest::Client::new(),
            include_usage: false,
            retries: 2,
            return_reasoning: std::env::var("NORI_RETURN_REASONING")
                .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
                .unwrap_or(false),
        }
    }

    /// `NORI_API_BASE`, `NORI_API_KEY` and `NORI_MODEL`; `None` when any of them is missing.
    pub fn from_env() -> Option<Self> {
        Some(Self::new(
            std::env::var("NORI_API_BASE").ok()?,
            std::env::var("NORI_API_KEY").ok()?,
            std::env::var("NORI_MODEL").ok()?,
        ))
    }

    /// Ask the provider to report token usage in the stream. Not every compatible API accepts it.
    pub fn with_usage(mut self, include_usage: bool) -> Self {
        self.include_usage = include_usage;
        self
    }

    /// How many times a request that failed for a reason that can pass (a rate limit, an outage, a
    /// connection that was refused) is sent again. Nothing has been streamed at that point, so
    /// retrying cannot duplicate output. A request the provider refused for its content is never
    /// retried. Default 2.
    pub fn with_retries(mut self, retries: usize) -> Self {
        self.retries = retries;
        self
    }

    /// Opt in to echoing stored assistant `reasoning` back as `reasoning_content` (for providers
    /// that require or support it on chat completions, such as DeepSeek thinking mode). Default off
    /// because strict OpenAI chat schemas reject unknown message fields.
    pub fn with_reasoning_passthrough(mut self, enabled: bool) -> Self {
        self.return_reasoning = enabled;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub async fn list_models(&self) -> Vec<String> {
        let mut models = vec![self.model.clone()];
        if let Ok(response) = self
            .client
            .get(format!("{}/models", self.base_url))
            .bearer_auth(&self.api_key)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            && response.status().is_success()
            && let Ok(body) = response.json::<Value>().await
            && let Some(rows) = body["data"].as_array()
        {
            for id in rows.iter().filter_map(|row| row["id"].as_str()) {
                if !id.is_empty() && id != self.model {
                    models.push(id.to_owned());
                }
            }
        }
        models
    }
}

#[async_trait]
impl Model for OpenAiCompatible {
    async fn stream(&self, request: ModelRequest) -> CoreResult<ModelEventStream> {
        let mut messages = to_messages(&request.system, &request.items);
        if self.return_reasoning {
            attach_reasoning_content(&mut messages, &request.items);
        }
        let mut body = json!({
            "model": request.model.as_deref().unwrap_or(&self.model),
            "messages": messages,
            "stream": true,
        });
        if let Some(effort) = request.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        if !request.tools.is_empty() {
            body["tools"] = to_tools(&request.tools);
        }
        if self.include_usage {
            body["stream_options"] = json!({ "include_usage": true });
        }
        let response = self.post(&body).await?;
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(read_stream(response, tx));
        Ok(rx)
    }

    async fn input_modalities(&self, _model: Option<&str>) -> Option<Vec<String>> {
        // Env-configured OpenAI-compatible endpoints do not report modality lists; allow an explicit override.
        let raw = std::env::var("NORI_INPUT_MODALITIES").ok()?;
        Some(
            raw.split(',')
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// A request that did not produce a response.
struct SendFailure {
    error: CoreError,
    /// Whether sending the same request again can succeed.
    retryable: bool,
    retry_after: Option<Duration>,
}

impl OpenAiCompatible {
    async fn post(&self, body: &Value) -> CoreResult<reqwest::Response> {
        let mut attempt = 0;
        loop {
            match self.send_once(body).await {
                Ok(response) => return Ok(response),
                Err(failure) if failure.retryable && attempt < self.retries => {
                    attempt += 1;
                    let backoff = Duration::from_millis(500 * (1u64 << (attempt - 1)).min(16));
                    tokio::time::sleep(failure.retry_after.unwrap_or(backoff).min(MAX_RETRY_WAIT))
                        .await;
                }
                Err(failure) => return Err(failure.error),
            }
        }
    }

    async fn send_once(&self, body: &Value) -> Result<reqwest::Response, SendFailure> {
        let response = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|error| SendFailure {
                retryable: error.is_timeout() || error.is_connect(),
                retry_after: None,
                error: CoreError::Model(error.to_string()),
            })?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_secs);
            let body = response.text().await.unwrap_or_default();
            let code = status.as_u16();
            let retryable = code == 408 || code == 429 || code >= 500;
            let error = if matches!(code, 400 | 422) {
                CoreError::ModelRejected {
                    status: status.as_u16(),
                    body,
                }
            } else {
                CoreError::Model(format!("HTTP {status}: {body}"))
            };
            return Err(SendFailure {
                error,
                retryable,
                retry_after,
            });
        }
        Ok(response)
    }
}

/// The longest a retry waits, whatever the provider asked for.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

async fn read_stream(response: reqwest::Response, tx: mpsc::Sender<CoreResult<ModelEvent>>) {
    let mut bytes = response.bytes_stream();
    let mut lines = LineBuffer::default();
    let mut calls: BTreeMap<u64, (String, String, String)> = BTreeMap::new();
    let mut done = false;
    let mut saw_finish = false;
    'outer: while let Some(chunk) = bytes.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(error) => {
                let _ = tx.send(Err(CoreError::Model(error.to_string()))).await;
                return;
            }
        };
        for line in lines.push(&chunk) {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                done = true;
                break 'outer;
            }
            let Ok(value) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(error) = value.get("error") {
                let _ = tx.send(Err(CoreError::Model(error.to_string()))).await;
                return;
            }
            if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
                let _ = tx
                    .send(Ok(ModelEvent::Usage {
                        input_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
                        output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
                    }))
                    .await;
            }
            let Some(choice) = value["choices"].get(0) else {
                continue;
            };
            let delta = &choice["delta"];
            for field in ["reasoning_content", "reasoning"] {
                if let Some(text) = delta[field].as_str()
                    && !text.is_empty()
                    && tx
                        .send(Ok(ModelEvent::ReasoningDelta(text.to_owned())))
                        .await
                        .is_err()
                {
                    return;
                }
            }
            if let Some(text) = delta["content"].as_str()
                && !text.is_empty()
                && tx
                    .send(Ok(ModelEvent::TextDelta(text.to_owned())))
                    .await
                    .is_err()
            {
                return;
            }
            for call in delta["tool_calls"].as_array().into_iter().flatten() {
                let entry = calls
                    .entry(call["index"].as_u64().unwrap_or(0))
                    .or_default();
                if let Some(id) = call["id"].as_str() {
                    entry.0 = id.to_owned();
                }
                if let Some(name) = call["function"]["name"].as_str() {
                    entry.1 = name.to_owned();
                }
                if let Some(arguments) = call["function"]["arguments"].as_str() {
                    entry.2.push_str(arguments);
                }
            }
            if choice["finish_reason"].is_string() {
                saw_finish = true;
            }
        }
    }
    if !done && !saw_finish {
        let _ = tx
            .send(Err(CoreError::Model(
                "provider stream ended without a finish reason".into(),
            )))
            .await;
        return;
    }
    for (_, (id, name, arguments)) in calls {
        let arguments = serde_json::from_str(&arguments).unwrap_or(Value::String(arguments));
        if tx
            .send(Ok(ModelEvent::ToolCall {
                id,
                name,
                arguments,
            }))
            .await
            .is_err()
        {
            return;
        }
    }
    let _ = tx.send(Ok(ModelEvent::Finished)).await;
}

/// Splits a byte stream into lines. A network chunk can end in the middle of a character, so bytes
/// are kept until the line they belong to is complete and only then decoded.
#[derive(Default)]
struct LineBuffer {
    buffer: Vec<u8>,
}

impl LineBuffer {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            lines.push(line.trim_end_matches(['\r', '\n']).to_owned());
        }
        lines
    }
}

fn attach_reasoning_content(messages: &mut [Value], items: &[ContextItem]) {
    // to_messages pushes exactly one message per item after the system message, in order.
    for (message, item) in messages.iter_mut().skip(1).zip(items.iter()) {
        if item.role != Role::Assistant {
            continue;
        }
        if let Some(thought) = item
            .extra
            .get("reasoning")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            && let Some(map) = message.as_object_mut()
        {
            map.insert("reasoning_content".into(), json!(thought));
        }
    }
}

fn to_messages(system: &str, items: &[ContextItem]) -> Vec<Value> {
    let mut messages = vec![json!({ "role": "system", "content": system })];
    for item in items {
        messages.push(match item.role {
            Role::System => json!({ "role": "system", "content": item.content }),
            Role::User => {
                let mut content=vec![json!({"type":"text","text":item.content})];
                for attachment in item.attachments(){
                    let url=attachment["data_url"].as_str().unwrap_or("");
                    match attachment["modality"].as_str().unwrap_or("") {
                        "image" if !url.is_empty()=>content.push(json!({"type":"image_url","image_url":{"url":url}})),
                        "audio" if !url.is_empty()=>content.push(json!({"type":"input_audio","input_audio":{"data":url.split(',').nth(1).unwrap_or(url),"format":attachment["mime_type"].as_str().unwrap_or("audio/wav").split('/').nth(1).unwrap_or("wav")}})),
                        _=>(),
                    }
                }
                let mut message = json!({ "role": "user", "content": content });
                if item.sender() == crate::MessageSender::Manager {
                    message["name"] = json!("manager");
                }
                message
            }
            Role::Assistant => {
                let mut message = json!({ "role": "assistant", "content": item.content });
                if !item.tool_calls.is_empty() {
                    message["tool_calls"] = Value::Array(
                        item.tool_calls
                            .iter()
                            .map(|call| {
                                json!({
                                    "id": call.id,
                                    "type": "function",
                                    "function": { "name": call.name, "arguments": call.arguments.to_string() }
                                })
                            })
                            .collect(),
                    );
                }
                message
            }
            Role::Tool => json!({
                "role": "tool",
                "tool_call_id": item.tool_call_id,
                "content": item.content,
            }),
        });
    }
    messages
}

fn to_tools(tools: &[ModelTool]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolCall, ToolResult};
    use std::sync::Arc;

    #[test]
    fn maps_context_items_to_chat_messages() {
        let call = ToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: json!({ "path": "a" }),
        };
        let items = vec![
            ContextItem::user("hi"),
            ContextItem::assistant("looking", vec![call.clone()]),
            ContextItem::tool(&call, &ToolResult::success("file")),
        ];
        let messages = to_messages("system text", &items);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[2]["tool_calls"][0]["function"]["name"], "read");
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "c1");
    }

    #[test]
    fn reasoning_is_not_sent_to_the_provider() {
        let mut item = ContextItem::assistant("done", vec![]);
        item.extra
            .insert("reasoning".into(), json!("what the model thought"));
        let messages = to_messages("system text", &[item]);
        assert_eq!(
            messages[1],
            json!({ "role": "assistant", "content": "done" })
        );
    }

    #[test]
    fn reasoning_passthrough_opt_in_attaches_only_to_assistant_messages() {
        let mut a1 = ContextItem::assistant("", vec![]);
        a1.extra.insert("reasoning".into(), json!("step one thought"));
        let mut a2 = ContextItem::assistant("final answer", vec![]);
        a2.extra.insert("reasoning".into(), json!("step two thought"));
        let u = ContextItem::user("question");
        let items = vec![a1, a2, u];
        let mut messages = to_messages("sys", &items);
        attach_reasoning_content(&mut messages, &items);
        assert_eq!(messages[1]["reasoning_content"], "step one thought");
        assert_eq!(messages[2]["reasoning_content"], "step two thought");
        assert!(messages[3].get("reasoning_content").is_none(), "user rows must not get reasoning_content");
    }

    #[test]
    fn a_character_split_across_network_chunks_is_decoded_whole() {
        let mut lines = LineBuffer::default();
        let event = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n";
        let bytes = event.as_bytes();
        // The cut falls inside the second character.
        let cut = event.find('好').unwrap() + 1;
        assert!(lines.push(&bytes[..cut]).is_empty());
        assert_eq!(
            lines.push(&bytes[cut..]),
            vec![
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}".to_owned(),
                String::new(),
            ]
        );
    }

    #[tokio::test]
    async fn an_outage_and_a_rate_limit_are_retried_but_a_refusal_is_not() {
        let stream = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n\
                      data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                      data: [DONE]\n\n";
        let attempts = serve(vec![
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n".to_owned(),
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\n".to_owned(),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{stream}",
                stream.len()
            ),
        ])
        .await;
        let model = OpenAiCompatible::new(attempts.url(), "key", "model");
        let mut events = model.stream(request()).await.unwrap();
        let mut text = String::new();
        let mut finished = false;
        while let Some(event) = events.recv().await {
            match event.unwrap() {
                ModelEvent::TextDelta(delta) => text.push_str(&delta),
                ModelEvent::Finished => finished = true,
                _ => {}
            }
        }
        assert_eq!(text, "你好");
        assert!(finished);
        assert_eq!(attempts.count(), 3);

        let refused = serve(vec![
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 5\r\n\r\nnope!".to_owned(),
        ])
        .await;
        let error = OpenAiCompatible::new(refused.url(), "key", "model")
            .stream(request())
            .await
            .err()
            .unwrap();
        assert!(matches!(
            error,
            CoreError::ModelRejected { status: 400, .. }
        ));
        assert_eq!(refused.count(), 1);
    }

    fn request() -> ModelRequest {
        ModelRequest {
            session_dir:None,
            model: None,
            reasoning_effort: None,
            system: "system".into(),
            items: vec![ContextItem::user("hi")],
            tools: Vec::new(),
        }
    }

    /// Answers each request with the next response in `responses`, then closes the connection.
    struct Attempts {
        addr: std::net::SocketAddr,
        count: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Attempts {
        fn url(&self) -> String {
            format!("http://{}", self.addr)
        }
        fn count(&self) -> usize {
            self.count.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    async fn serve(responses: Vec<String>) -> Attempts {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                // Read the head, then the body it announces, so the client is not writing into a closed socket.
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if socket.read(&mut byte).await.unwrap_or(0) == 0 {
                        break;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).to_lowercase();
                let length: usize = head
                    .split("content-length:")
                    .nth(1)
                    .and_then(|rest| rest.split("\r\n").next())
                    .and_then(|value| value.trim().parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                if length > 0 {
                    let _ = socket.read_exact(&mut body).await;
                }
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = socket
                    .write_all(format!("{response}Connection: close\r\n\r\n").as_bytes())
                    .await;
                let _ = socket.shutdown().await;
            }
        });
        Attempts { addr, count }
    }
}
