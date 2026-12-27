# 核心 API

`nori-core` 里只有四样东西：一个回合循环、一份上下文文件、工具、以及让这三者都能被替换的 trait。没有功能是写死的。

## 回合循环

```rust
let agent = Agent::builder(model, contexts, sessions)
    .prompt(Arc::new(DefaultPrompt))     // 系统提示词
    .config(AgentConfig::default())      // 回合上限、是否追加状态行、工具结果的长度上限
    .prompt_section(section)             // 一段系统提示词
    .plugin(Arc::new(MyPlugin))?         // 工具 + 事件处理器 + 提示词片段
    .tool("my-plugin", 0, Arc::new(Now))? // 单个工具
    .hook(Arc::new(MyHook))              // 单个事件处理器
    .build();

let session = agent.create_session("标题", "/path/to/workspace").await?;
let (tx, mut events) = mpsc::unbounded_channel();
let outcome = agent
    .send_user_message(&session.id, "把 build.rs 里的版本号改成 2", CancellationToken::new(), tx)
    .await?;
```

每一轮（一次模型调用加上它要求的工具调用）：

1. 如果上下文文件被改过，先采用修改。
2. 第一轮把用户消息写进上下文。
3. 发出 `before_model` 事件：处理器可以改请求、插入上下文；然后调用模型。
4. 模型的文字和工具调用进入上下文。
5. 逐个执行工具：`before_tool` 可以改写或拦下调用，`after_tool` 可以改结果。
6. 每个工具结果之后再看一次上下文文件（工具可能改过它）。
7. 写回上下文文件。没有工具调用时这一轮结束。

取消用 `CancellationToken`。被取消时，没跑完的工具调用会补一条失败结果，文件写回，返回 `TurnOutcome::Cancelled`。

## 可以替换的地方

| 想换掉什么 | 实现哪个 trait | 现成的实现 |
| --- | --- | --- |
| 模型或供应商 | `Model` | `OpenAiCompatible`、`UnavailableModel` |
| 上下文存在哪 | `ContextStore` | `FileContextStore` |
| 会话元数据存在哪 | `SessionStore` | `JsonSessionStore` |
| 系统提示词 | `PromptBuilder` | `DefaultPrompt` |
| 工具 | `Tool` | `BashTool`、`ReadTool`、`WriteTool`、`EditTool`、`GrepTool`、`GlobTool`、`ContextInsertTool` |
| 事件处理器 | `Hook` | 没有默认实现，只有一个 `on_event` |
| 一组工具、处理器和提示词片段 | `Plugin` | `ProcessPlugin`（独立进程） |

### Model

```rust
#[async_trait]
pub trait Model: Send + Sync {
    async fn stream(&self, request: ModelRequest) -> CoreResult<ModelEventStream>;
}
```

`ModelEventStream` 是 `mpsc::Receiver<CoreResult<ModelEvent>>`。事件依次是若干 `ReasoningDelta`（模型的思考，和正文分开）、若干 `TextDelta`、若干 `ToolCall`、可选的 `Usage`，最后必须是 `Finished`。供应商拒绝请求（HTTP 400/422）时返回 `CoreError::ModelRejected`，循环会恢复到上一次被接受的上下文再试。

`OpenAiCompatible` 从流里的 `reasoning_content` 或 `reasoning` 字段读思考。思考存在 assistant 条目的 `reasoning` 字段里，不会发给供应商。

`OpenAiCompatible` 对限流（429）、超时（408）、5xx 和连接失败自动重试（`with_retries`，默认 2 次，遵守 `Retry-After`）；对 400/422 和其他 4xx 不重试。流按字节分行后再解码，网络分块不会把一个字符切成两半。

### Tool

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> serde_json::Value; // JSON Schema
    async fn execute(&self, context: ToolContext, arguments: Value) -> CoreResult<ToolResult>;
}
```

`ToolContext` 给出 `session_id`、`workspace`、`session_dir`、`call_id`、`cancellation`、事件通道 `events`（可以发 `AgentEvent::ToolOutput` 流式输出）以及 `input_modalities`（当前回合所选模型已报告的输入模态列表 `Option<Vec<String>>`：含 `"image"` 表示支持图片输入，`None` 表示服务商未报告模态）。内置 `read` 读取图片文件、`context_insert` 的 `items[].paths` 据此决定是否把图片作为附件条目插入上下文。`Model` trait 对应提供默认方法 `input_modalities(&self, model: Option<&str>) -> Option<Vec<String>>`（默认 `None`），`providers` 插件的 `ProcessProvider` 从 `catalog` 缓存返回各模型 `modalities.input`（`input` 为 null 未确认时也返回 `None`，只有显式非空列表才会在本地硬拦截）。工具返回的 `ToolResult.insert` 附件条目在落盘 `transcript.json` 时只保存 `path` 等轻量字段，核心在每次发模型请求前于内存副本里将 `path` 解析为 `data_url` 并校验已知输入模态，随后再交给内置 `OpenAiCompatible` 或服务商插件协议。

`ToolResult` 除了 `content` 和 `is_error` 还可以带 `insert`：要插进上下文的条目。它们紧跟在这个结果后面进入上下文，名字记为工具名（条目自带 `name` 时用它）。内置的 `context_insert` 工具就是这么工作的，插件的工具也可以这样插入上下文。

### 插入上下文

插入上下文只有一条内部路径：`context_insert` 工具、别的工具的 `ToolResult::insert`、事件处理器的 `EventContext::insert_context`、以及 `Agent::insert_context`（回合之外）最终都走它：条目追加到上下文、记日志（`context_insert`）、发 `AgentEvent::ContextInserted`。没有"核心先帮你插好了"这回事，也没有另一套界面专用的插入。

```rust
// 回合之外（界面、命令行、桥接层）：
agent.insert_context(&id, "note", vec![ContextItem::user("别忘了这个")]).await?;
// 回合之内（事件处理器里）：
ctx.insert_context("memory", vec![ContextItem::user("回忆")]);
```

回合进行中时 `insert_context` 返回 `Busy`：这时要插入就通过事件处理器或工具。

同名工具按优先级覆盖：内置工具是 `BUILTIN_PRIORITY`（-1000），插件默认 0。优先级更高才能覆盖，相同或更低会报错。

### 事件系统

会话里发生的一切都是一个 `Event`，按顺序发给每个处理器。处理器是一个 `Hook`：

```rust
#[async_trait]
pub trait Hook: Send + Sync {
    async fn on_event(&self, _event: &mut Event, _ctx: &mut EventContext) -> CoreResult<()> { Ok(()) }
}
```

| 事件 | 什么时候 | 处理器可以做什么 |
| --- | --- | --- |
| `session_created` | 会话建好、上下文还是空的时候 | 执行自己的代码；往新会话的上下文里插入条目 |
| `session_deleted` | 会话和它的一切被删掉之后 | 执行自己的代码 |
| `turn_started` | 用户消息进上下文之前 | 改用户的消息；插入上下文（会随第一次请求发出） |
| `before_model` | 每次模型调用的请求已经备好 | 改系统提示词、上下文条目、工具列表；插入上下文（进这次请求） |
| `model_responded` | 模型答完、它的条目已进上下文 | 只读：模型的文字、思考、工具调用和用量 |
| `context_usage` | 一次模型调用之后 | 只读：已用、输出、窗口、占比、是否估算、分类估算 `breakdown`（`system`/`tools`/`user`/`reminders`/`assistant`/`tool_results`）；插入上下文（进下一次请求） |
| `before_tool` | 每个工具调用执行之前 | 改写调用；`ctx.block_tool(原因)` 拦下它；插入上下文（排在工具结果之后） |
| `after_tool` | 工具返回、结果进上下文之前 | 改结果的内容和成败；插入上下文（排在工具结果之后） |
| `context_edited` | 上下文文件的外部修改被采用 | 只读 |
| `turn_finished` | 回合结束 | 执行自己的代码；插入上下文（回合之后） |
| `turn_failed` | 回合失败 | 执行自己的代码；插入上下文（回合之后） |

`EventContext` 给出 `session_id`、`workspace`、`session_dir`、`cancellation`，以及三样东西：`block_tool(原因)`、`insert_context(来源, 条目)`、`emit(AgentEvent)`（往事件流里发自己的事件）。

处理器的顺序是插件的在前，Agent 上直接注册的在后。处理器报错或 panic 时的后果取决于事件：`before_model` 失败则这一轮失败；`before_tool` 失败则工具不执行、结果写明检查没通过；其余只记进日志（`hook_failed`），回合继续。详见 [错误处理](errors.md)。

插入的条目在上下文一致的地方进入（当前工具结果之后、下一次模型调用之前），所以处理器不用管工具调用的配对。

### 提示词片段

插件和 Agent 用 `PromptSection { name, text, priority }` 往系统提示词里加有名字的段落，按优先级从低到高排在核心的提示词后面，每段一个 `## 名字` 标题。插件停用，段落就没了；`DefaultPrompt` 之外的 `PromptBuilder` 可以按自己的方式用这些段落。

```rust
impl Plugin for MyPlugin {
    fn prompts(&self) -> Vec<PromptSection> {
        vec![PromptSection { name: "rules".into(), text: "Be brief.".into(), priority: 10 }]
    }
}
```

`agent.prompt_sections().await` 是当前生效的全部片段；桥接层的 `GET /api/prompts` 把它们列给界面。

### Plugin 和 PluginRegistry

```rust
#[async_trait]
pub trait Plugin: Send + Sync {
    fn manifest(&self) -> PluginManifest;
    fn tools(&self) -> Vec<Arc<dyn Tool>> { Vec::new() }
    fn hooks(&self) -> Vec<Arc<dyn Hook>> { Vec::new() }
    fn prompts(&self) -> Vec<PromptSection> { Vec::new() }
    fn on_unload(&self) {}
}
```

`agent.plugins()` 返回 `Arc<RwLock<PluginRegistry>>`，运行中随时可以改：

- `register(plugin)`：新插件；同 id 报错。
- `replace(plugin)`：顶替同 id 的插件，旧插件先 `on_unload`。热加载走这里。
- `unregister(id)` / `set_enabled(id, enabled)`。
- `register_tool(owner, priority, tool)`：不属于任何插件的工具。
- `tools()` / `model_tools()` / `hooks()` / `prompt_sections()`：只包含启用的插件。

插件 id 是 1 到 64 个字符，只含小写字母、数字、`-` 和 `_`。

### 进程插件

`PluginHost` 管理以独立进程运行的插件，协议见 [插件 API](plugin-api.md)。

```rust
let host = PluginHost::new(agent.plugins());
host.start(ProcessPluginSpec { id, name, version, description, dir, command, env }).await?;
host.sync(wanted_specs).await?;   // 让运行中的插件和期望一致
host.restart("guard").await?;     // 重启就是重载
```

### 编译进应用的 Rust 插件

`nori-bridge` 的 `BridgeExtension` 让一个 Rust 插件挂在应用里：往 Agent 上加工具和钩子、加自己的 HTTP 路由、看到每一轮的全部事件。

```rust
struct MyFeature;

impl BridgeExtension for MyFeature {
    fn id(&self) -> &str { "my-feature" }
    fn agent(&self, builder: AgentBuilder) -> CoreResult<AgentBuilder> {
        Ok(builder.tool("my-feature", 0, Arc::new(MyTool))?)
    }
    fn routes(&self, router: Router<Shared>) -> Router<Shared> {
        router.route("/api/my-feature", get(my_handler))
    }
    fn on_event(&self, event: &AgentEvent) { /* 每一轮的事件 */ }
}

BridgeConfig { extensions: vec![Arc::new(MyFeature)], ..config }
```

扩展的路由拿到的是桥接层的状态（`Shared`），里面有 `agent()`、`plugins()` 和 `packages()`。桥接层自己不知道任何扩展的存在。

## 事件

`AgentEvent`（`serde` 标签为 `type`）发给 `send_user_message` 的通道：

| 事件 | 字段 |
| --- | --- |
| `turn_started` | `session_id` |
| `text_delta` | `session_id`, `text` |
| `reasoning_delta` | `session_id`, `text` |
| `tool_started` | `session_id`, `call` |
| `tool_output` | `session_id`, `call_id`, `chunk` |
| `tool_finished` | `session_id`, `call`, `result` |
| `context_inserted` | `session_id`, `source`, `items` |
| `context_edited` | `session_id`, `edit` |
| `turn_finished` | `session_id`, `outcome`（`completed` / `cancelled`） |
| `turn_failed` | `session_id`, `error` |

`turn_started` 在用户消息写进上下文文件之后才发：收到它时重新读上下文，读到的最后一条用户消息就是这一轮。

## 上下文条目

```rust
ContextItem::user("文字")
ContextItem::assistant("文字", vec![call])
ContextItem::tool(&call, &result)
ContextItem::note("给模型的提示")   // role 是 user，内容以 [harness] 开头
ContextItem::note_named("round_summary", "给模型的提示")   // 同上，另带 name 说明来源
```

`ContextItem` 会保留未知字段，供应商或插件可以把自己的数据带在条目里。assistant 条目的 `reasoning` 字段是核心自己写的，存这一轮的思考。格式和编辑规则见 [上下文](context.md)。

## 会话

```rust
agent.list_sessions().await?;                    // 新的在前
agent.get_session(&id).await?;                   // Option<Session>；停在半路的回合会被标成失败
agent.rename_session(&id, "新标题").await?;        // 空标题是 Invalid
agent.set_session_workspace(&id, "/path/dir").await?; // 目录须存在；运行中也可改，下一轮模型调用起生效
agent.delete_session(&id).await?;                // 回合进行中时是 Busy
agent.fail_session(&id, "原因").await?;           // 回合之外把会话标成失败
```

删除会把会话目录整个去掉：上下文文件、状态和日志。`ContextStore` 和 `SessionStore` 各有一个 `delete`。

回合运行期间会在会话目录持有 `.turn.lock` 排他文件锁（Unix `flock`，进程退出自动释放）。多个 `nori serve` / 桌面版进程共用同一数据目录时不会同时跑同一会话；`get_session` 只有拿到这把锁（确认没有别的进程正在跑）才会把残留的 `Running` 标成失败。

## 错误

`CoreError` 的变体：`Model`、`ModelRejected { status, body }`、`Tool { tool, message }`、`Context`、`Storage`、`Plugin`、`Cancelled`、`MaxToolRounds`、`InvalidSessionId`。工具执行失败通常不终止回合，而是变成一条 `is_error: true` 的工具结果。

另外两个与请求有关的变体：`Invalid(String)`（参数不对）和 `Busy(String)`（这一轮正在跑）。整个系统怎么处理失败见 [错误处理](errors.md)。
# 全局设置与插件专属聊天

`Agent.settings` 是 `RwLock<RuntimeSettings>`。每次模型调用读取 `model`、`reasoning_effort`、`disabled_tools` 和 `profile_choices`。`ModelRequest` 新增 `model` 与 `reasoning_effort`（均为 `Option<String>`）。自定义模型可选择支持这些字段。`Session` 新增 `summary`、`profile`，旧数据兼容。`Agent::create_profile_session` 创建带身份的聊天，`summarize_session` 更新空闲活动简介。宿主侧 `Plugin::profile()` 可返回 `ChatProfile`。详情见[运行时 API](runtime.md)。

