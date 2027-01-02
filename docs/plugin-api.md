# 插件 API

一个插件包可以提供三样东西：`plugin.toml`（清单）、一个进程（工具和钩子）、一个界面模块（改 UI）。三样都是可选的。

```toml
id = "hello-ui"            # 1-64 个字符：小写字母、数字、- 和 _
name = "Hello UI"
version = "0.1.0"          # semver
description = "…"
authors = ["…"]
license = "MIT"
homepage = "…"

[dependencies]             # 包 id -> 版本要求；包管理器负责安装和排序
guard = "0.1.0"

[entry]                    # 进程插件
command = ["python3", "main.py"]
env = { KEY = "value" }

[ui]                       # 界面插件
module = "ui/index.js"
```

`entry.command` 的第一个元素含 `/` 时相对包目录解析，否则从 `PATH` 找。进程的工作目录是包目录，环境变量里有 `NORI_PLUGIN_ID`、`NORI_PLUGIN_VERSION`、`NORI_PLUGIN_DIR`。

## 进程插件

进程和核心之间是 stdin/stdout 上按行分隔的 JSON。任何语言都能写，示例见 `examples/plugins/guard/main.py`。

核心发给插件：

```json
{"type":"describe"}
{"type":"call","id":"1","method":"tool","name":"count_words","arguments":{},"context":{"session_id":"…","workspace":"…","session_dir":"…","call_id":"…"}}
{"type":"call","id":"2","method":"hook","hook":"before_tool","payload":{"event":{"type":"before_tool","session_id":"…","call":{"id":"…","name":"bash","arguments":{}}},"session":{"session_id":"…","workspace":"…","session_dir":"…"}}}
{"type":"call","id":"3","method":"plugin_api","op":"custom_op","params":{"key":"value"}}
```

`plugin_api` 是给插件自己的 UI 模块用的自定义通道：外部请求 `POST /api/plugins/{id}/call`，请求体 `{"method":"op名","params":{...}}`，核心转成上面的 `plugin_api` 调用发给正在运行的进程插件，并把插件回答的 `result.data` 原样作为 HTTP JSON 返回。插件在 `respond` 里分支处理（`if msg['method'] == 'plugin_api': return {'type':'result', 'data': handle(msg['op'], msg.get('params') or {})}`）。`plugin_api` 的进程应答等待超时为 60 秒：超时、插件返回 `{"type":"error","id":"…","message":"…"}` 或处理抛异常时，桥接层返回 HTTP 400 和 `{"error":"…","kind":"bad_request"}`；插件未启用或未运行时返回 HTTP 404 和 `{"error":"…","kind":"not_found"}`。示例见 `plugins/manager/rules_engine.py` 的 `rpc` 与 `plugins/changes/main.py` 的 `respond`。

插件回答：

```json
{"type":"describe","tools":[{"name":"count_words","description":"…","parameters":{}}],"hooks":["before_tool"],"prompts":[{"name":"rules","text":"…","priority":10}],"skills":[{"id":"proofreading","name":"文案校对","description":"检查文案与用词","prompt":"你是文案校对助手……","tools":["count_words"],"priority":10,"default_enabled":false}]}
{"type":"output","id":"1","chunk":"边产生边发，可多次"}
{"type":"result","id":"1","content":"…","is_error":false,"insert":[{"role":"user","content":"…"}]}
{"type":"result","id":"2","data":{"decision":"block","reason":"…"}}
{"type":"error","id":"1","message":"…"}
```

`describe` 里的 `hooks` 是插件要处理的事件名（见 [事件系统](core-api.md#事件系统)）；`prompts` 是往系统提示词里加的常驻片段，`skills` 是按会话挂载的按需能力。没有声明 `profile` 的插件，钩子对所有身份的会话触发；声明了 `profile` 的插件，钩子默认只发给本身份的会话，若在 `describe` 里额外声明 `"hooks_global": true`，则对所有身份的会话触发（由插件自己按会话 profile 区分逻辑——Manager 内置提示词规则引擎就用它让 `rules.py` 和提示词同时作用于 Task 和 Manager）。

### 按需 Skill 协议

`prompts` 与 `skills` 的根本区别在于注入范围与上下文开销：

- **`prompts`（全局常驻注入）**：声明后所有会话都会把片段拼进 system prompt，不按 profile 隔离；只有插件停用或卸载才移除。
- **`skills`（按会话挂载的按需能力）**：通过会话的 `skills` 列表或 `default_enabled` 按需生效。`default_enabled=false` 的 Skill 未挂载时对 system prompt 和工具列表都是零开销。

`describe.skills` 是数组，每项字段如下：

| 字段 | 类型与默认值 | 含义 |
| --- | --- | --- |
| `id` | string，必填 | Skill 标识。局部 id 不含 `:` 时核心规范化为 `<plugin_id>:<local_id>`；已含 `:` 则原样保留 |
| `name` | 可选 string，默认 `id` 末段 | 显示名称（注入标题里的 `{name}`） |
| `description` | 可选 string，默认空字符串 | 一句话简介，供列表与检索展示 |
| `prompt` | string（或别名 `text`），正文 | 注入的 Skill 正文；核心同时接受别名 `text`。可为空字符串，表示纯工具 Skill |
| `tools` | 可选 string[]，默认 `[]` | 引用的工具名，必须是同插件 `describe.tools` 中声明的工具；引用未知工具名会被过滤并记警告 |
| `priority` | 可选 int，默认 `0` | 挂载 Skill 块的排序键（与 `id` 组成 `(priority, id)`） |
| `default_enabled` | 可选 bool，默认 `false` | 为 `true` 时作为常驻 Skill 自动进入所有会话的有效挂载集合；默认 `false` 按需挂载 |

**有效挂载与工具隔离**：

- 有效挂载集合 =（`default_enabled == true` 的 Skill）∪ `session.skills`（按 Skill id 去重，按 `(priority, id)` 排序）。`session.skills` 里写的是规范化后的全局 Skill id（如 `my-plugin:proofreading`）。
- `default_enabled=false` 的 Skill 未挂载时，既不注入 system prompt，其 `tools` 绑定的工具也不出现在会话工具列表中，且在工具执行侧会被拒绝调用。
- 即使 Skill 已挂载，其绑定工具仍受原有 profile 工具规则（如 profile 的 `allowed` 限制：Manager 专属工具不会因此开放给普通 Task）和全局 `disabled_tools` 限制。
- 绑定的工具实体仍在 `describe.tools` 中声明，调用时走原有的 `method: "tool"` RPC 执行（插件的工具 `execute` / `call_tool` 处理无需任何新协议）。
- 插件禁用、卸载或热重载时，其声明的 Skill 与相应绑定会自动注销。

**system prompt 拼装顺序**（Skill 块插在固定尾注之后、`before_model` hooks 之前）：

1. core 头部：普通会话为 `DefaultPrompt`；profile 会话为 `profile.system` + `Workspace` + `Context file` + `Global choice`。
2. `\nTools: ...`（有效工具列表，按工具名字典序）。
3. 全局常驻 sections（`describe.prompts` 等）：每段 `\n\n## {name}\n\n{text}`。
4. 现有 sender/模态与附件、`context_reason` 固定尾注。
5. 挂载 Skill 块：有效挂载集合按 `(priority, id)` 排序去重后，非空 `prompt` 以 `\n\n## Skill: {name}\n\n{text}` 依次拼接（空 `prompt` 的纯工具 Skill 不产出正文块）。
6. 随后进入 `BeforeModel`（`before_model`）hooks：Manager 自主契约块（按当前档位）与用户 `rules` 规则仍在 hook 阶段稳定追加（Manager 契约块在 rules 用户规则之前）。

**前缀缓存与用量估算**：有效挂载集合相同时，system 中 Skill 块（以及整个拼装结果，输入条件不变时）字节完全一致，供应商前缀缓存稳定命中；挂载集合变化只在下一次模型调用时改变一次尾部。`context/usage` 的 token 估算（含 `system` / `tools` 分类估算）自动包含已挂载 Skill 的 prompt 正文和其绑定工具的定义。

**本地/用户 Skill 目录**：在 `<root>/skills/<id>/`（`<root>` 为 `NORI_HOME`，桌面默认 `~/.nori`，即默认 `~/.nori/skills/<id>/`）下放置：

- `SKILL.md`：Skill 的 `prompt` 正文（Markdown）。
- 可选 `skill.json`：`{ "name", "description", "tools", "priority", "default_enabled" }`，字段含义与上表相同；若 `skill.json` 里直接给出 `prompt` 字段，也可作为正文来源。

本地 Skill 的 id 就是目录名，`origin` 为 `"local"`、`plugin_id` 为 `null`；`default_enabled` 默认 `false`（按需挂载）。本地 Skill 的 `tools` 引用已存在的工具名，同样受挂载状态、profile 规则与 `disabled_tools` 约束。

事件调用的 `payload` 是 `{"event": {...}, "session": {...}}`，`event` 就是核心的事件，带 `type` 字段。处理器返回的 `data`：

| 事件 | 可以返回 |
| --- | --- |
| `turn_started` | 新的 `text` |
| `before_model` | 新的 `system`、`items`、`tools` |
| `before_tool` | `{"decision":"allow"}`、`{"decision":"block","reason":"…"}`、`{"decision":"rewrite","call":{…}}` |
| `after_tool` | 新的 `content`、`is_error` |
| `context_usage` | 只读：上下文用了多少、窗口多大、占比多少、分类估算 `breakdown`（`system`/`tools`/`user`/`reminders`/`assistant`/`tool_results`）；可以插入上下文 |
| 任何事件 | `{"insert":{"source":"…","items":[{"role":"user","content":"…"}]}}`：往上下文里插入条目 |

工具的 `result` 可以带 `insert`，和上面走同一条插入路径。

事件调用 30 秒内不回答算超时。宿主写 stdin 只在写入一行时加锁，回复按 `id` 分发给对应请求：同一个进程上可以同时有多个未完成的请求（例如一个 `tool` 还在等子活动跑完，核心的 `hook` 请求已经发了进来）。插件若多线程处理 `call` 来避免长工具阻塞 hook，写 stdout 时必须加锁保证每次完整写一行，共享状态（如规则队列）也要加锁隔离。单线程插件只要保证任何 `call` 都能及时处理即可，但不要在长工具执行期间同步等待会回调到本插件的会话完成。

工具调用被取消时，核心取消本次等待（后台读取会丢弃迟到的回复）。重启进程就是重载。处理器出错不会一律让回合失败：后果取决于事件，见 [错误处理](errors.md)。

用 Rust 写的话，`nori-plugin` 的 `serve` 已经处理了协议：

```rust
use nori_plugin::{Plugin, PromptSpec, ToolOutput, ToolSpec, serve};
use serde_json::{Value, json};

struct Hello;

#[async_trait::async_trait]
impl Plugin for Hello {
    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec { name: "hello".into(), description: "Greet someone.".into(), parameters: json!({"type": "object"}) }]
    }
    fn events(&self) -> Vec<&'static str> {
        vec!["before_tool", "turn_finished"]
    }
    fn prompts(&self) -> Vec<PromptSpec> {
        vec![PromptSpec { name: "rules".into(), text: "Be brief.".into(), priority: 10 }]
    }
    async fn call_tool(&self, _name: &str, arguments: Value, _context: Value) -> Result<ToolOutput, String> {
        Ok(ToolOutput::ok(format!("Hello, {}!", arguments["name"].as_str().unwrap_or("world"))))
    }
    async fn on_event(&self, event: &str, payload: Value) -> Result<Value, String> {
        match event {
            // payload 是 {"event": {...}, "session": {...}}
            "before_tool" if payload["event"]["call"]["name"] == "bash" => {
                Ok(json!({ "decision": "block", "reason": "bash is not allowed here" }))
            }
            "turn_finished" => Ok(json!({ "insert": { "source": "hello", "items": [{ "role": "user", "content": "…" }] } })),
            _ => Ok(json!({})),
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> { serve(Hello).await }
```

`events()` 里列的事件名取自 `nori_plugin::EVENTS`。`on_event` 的返回值就是上表里「可以返回」的东西。

## 界面插件

`[ui] module` 指向包里的一个 ES 模块，默认导出：

```js
export default {
  manifest: { id: 'hello-ui', name: 'Hello UI', version: '0.1.0', description: '…', defaultRoute: 'hello' },
  activate(host) { /* 注册想要的东西；可以返回一个清理函数 */ },
};
```

### React

插件必须用核心的 React 实例，否则 hooks 会报错。核心在加载任何插件之前把它放在 `globalThis.__NORI__.react`，`host.react` 也是它。

`apps/nori-ui/scripts/build-ui-plugin.mjs` 把插件打成一个模块，并把 `import ... from 'react'` 换成核心的实例：

```sh
node apps/nori-ui/scripts/build-ui-plugin.mjs examples/plugins/hello-ui/src/index.jsx examples/plugins/hello-ui/ui/index.js
```

### host

| 成员 | 作用 |
| --- | --- |
| `agent` | 会话、发送消息、取消、读写上下文、插入上下文、读提示词片段、读日志、订阅事件 |
| `packages` | 包管理器：列表、启用、安装、更新、移除、搜索、源、链接 |
| `ui` | 路由、插槽、覆盖、渲染器 |
| `commands` | 注册和执行命令 |
| `middleware` | 包住每一次发送 |
| `storage` | 按插件 id 隔离的 localStorage |
| `react` | 核心的 React |

### host.agent

除了会话和发送消息，插件常用的三个方法：

```ts
// 和模型的 context_insert 工具、进程插件的 insert 走同一条内部路径；回合正在跑时抛 conflict。
await host.agent.insertContext(sessionId, 'plan', [{ role: 'user', content: '下一步做 X' }]);

// 当前生效的提示词片段，优先级从低到高：{ name, text, priority }[]。
const sections = await host.agent.listPrompts();

// 每一轮的事件；插入发生时收到 { type: 'context_inserted', session_id, source, items }。
const stop = host.agent.subscribe(event => { /* … */ });

// 当前会话上下文与系统提示、工具的实时 token 估算与分类明细（无需先跑模型）：
// { window, estimate, breakdown: { system, tools, user, reminders, assistant, tool_results } }
const snapshot = await host.agent.readContextUsage(sessionId);
```

事件类型见 [核心 API 的事件表](core-api.md#事件)。

### 路由、插槽、外壳

```ts
host.ui.registerRoute({ id: 'hello', label: '示例', icon: Sparkle, component: HelloRoute, order: 500 });
host.ui.registerSlot('topbar', Counter);                 // 追加
host.ui.registerSlot('composer', MyComposer, { placement: 'replace' }); // 替换掉核心的
host.ui.overrideRoute('plugins', MyPluginsPage, 200);     // 优先级高的覆盖核心的路由
host.ui.setShell(MyShell, 200);                           // 换掉整个外框
```

- 路由组件收到 `{ host, navigate, sessionId, onSessionChange }`。
- 插槽有 `topbar`、`navigation`、`workspace`、`composer`、`aboveComposer`、`modelSettings`、`settings`。插件路由和 `navigation`、`topbar` 组件在顶栏右侧。`activity` 路由显示在右侧栏，`settings` 路由在设置浮窗中。`aboveComposer` 显示在输入框正上方。所有插槽组件统一收到 `{ host, sessionId, activeRoute }`。要在每个回合工作结束后、随消息流在该轮内容下方放组件（比如这一轮的文件改动卡片），用 `host.ui.registerTurnFooter(Component, priority?)`：组件收到 `{ host, sessionId, turn, userText, live }`（`turn` 是上下文里用户消息的下标，`userText` 是该轮用户消息，`live` 表示该回合是否仍在运行），停用插件时自动移除。示例见 `plugins/changes/src/index.jsx`。
- 右侧边栏可以注册插件面板：`host.ui.registerPanel({ id, label, icon, component })`（`id` 不能与核心的 `activity`、`context` 或其他插件面板重复），组件收到 `{ host, sessionId }`，外层自动带标题栏、关闭按钮和与「活动」侧栏相同的宽度过渡。调 `host.ui.openPanel(id)`（`id` 为 `'activity'`、`'context'` 或插件面板 id）即可打开对应侧栏；停用插件会注销它的面板并移除 UI 模块。示例见 `plugins/changes/src/index.jsx`。
- `host.ui.openSession(sessionId)`：切换主视图到指定的已有会话。
- 插件管理在设置浮窗的「插件」分栏中，顶栏不再单独放插件按钮。`navigate('plugins')` 会打开设置并切到「插件」分栏；若插件用 `overrideRoute('plugins', ...)` 覆盖了 `plugins` 路由，仍会在独立浮窗里显示覆盖组件。
- 进程插件的 `profile`、专属聊天、全局权限、跨活动等待与取消见[运行时 API](runtime.md)。
- `modelSettings` 插槽显示在设置「模型」分栏的默认模型下方；`settings` 插槽显示在「扩展设置」分栏（没有插件提供内容时不显示该分栏）。更新目录后发出 `window.dispatchEvent(new Event('nori:models-changed'))` 即可刷新模型选项。

进程插件声明 `"model_provider":true` 即可提供模型。宿主将 `POST /api/providers/{插件ID}` 转发成 `{"type":"call","method":"provider_config","id":"…","action":请求体}`，插件通过 `result.data` 回答。`action.op="catalog"` 返回公开目录，模型 ID 应为 `plugin://<插件ID>/<内部ID>`。配置通道不属于模型工具。每次流式请求以原命令加 `--model-stream` 启动独立工作进程，从 stdin 读取一个 JSON `ModelRequest`，stdout 每行一个外部标记事件，如 `{"text_delta":"你好"}`、`{"tool_call":{"id":"1","name":"read","arguments":{"path":"README.md"}}}`、`"finished"` 或 `{"error":"说明"}`。取消时宿主终止本次工作进程。Rust 原生插件可实现 `Plugin::model_provider()` 返回 `Arc<dyn ModelProvider>`。示例见 `plugins/providers`。
- `placement: 'replace'` 会隐藏这个插槽里其他组件，包括核心自己的。
- 停用插件时它注册的一切都被移除，核心的路由和外壳恢复。

### 渲染器

气泡不是写死的。核心按优先级从高到低问每个渲染器的 `match`，第一个接受的负责画这一块。插件可以加新的种类，也可以用更高的优先级换掉核心的。

```jsx
host.ui.registerRenderer({
  id: 'hello-ui-shout',            // 小写字母、数字、- 和 _；会出现在 CSS 变量名里
  priority: 200,
  color: { label: '示例喊话', dark: '#f59e0b', light: '#f59e0b' },  // 可选：设置里可调的颜色
  match: item => item.role === 'user' && item.content.startsWith('!'),
  render: (view, host) => <article className="message message-user">
    <div className="capsule" style={host.ui.bubbleStyle('hello-ui-shout')}>📣 {view.item.content.slice(1)}</div>
  </article>,
});
```

一个 assistant 条目分成几块来画，各有各的 `view`：它的思考（`view.reasoning`）、它的文字、它的每个工具调用（`view.call`）。文字永远是气泡，思考和工具调用永远是工作过程里的行。

`view` 的字段：

| 字段 | 含义 |
| --- | --- |
| `item` | 上下文条目 |
| `sessionId` | 条目所在的会话；没有打开会话时为 `null`。附件图片的地址用 `host.agent.attachmentUrl(view.sessionId, file.id)` |
| `live` | 正在产生，内容还会变（一轮里只有最新的一块是 live） |
| `reasoning` | 这一块是条目的思考文字 |
| `call` | 这一块是条目的某个工具调用 |
| `output` | 运行中的工具已经输出的内容 |
| `resultOf(callId)` | 某个工具调用的结果 |
| `callOf(callId)` | 上下文里某个工具调用 |
| `turnMs` | 所在回合已用的时间 |

渲染器用 `placement` 说明这一块放在哪：

| `placement` | 含义 |
| --- | --- |
| `message`（默认） | 独立的一条消息，比如气泡 |
| `work` | 回合工作过程里的一行；`work: { kind, label }` 说明汇总行怎么数它 |
| `hidden` | 不画，由别的块负责显示 |

核心的渲染器：

| id | 优先级 | 位置 | 画什么 |
| --- | --- | --- | --- |
| `user` | 100 | `message` | 用户消息，灰色气泡 |
| `reply` | 100 | `message` | Agent 说的话，蓝色气泡 |
| `thinking` | 100 | `work`：`段思考` | 模型的思考 |
| `tool-call` | 100 | `work`：`次工具调用` | 条目里的一个工具调用 |
| `tool` | 50 | `work`：`次工具调用` | 没有对应调用的工具结果 |
| `tool-result` | 40 | `hidden` | 已有调用负责显示的结果 |
| `injection` | 150 | `work`：`次上下文注入` | 带 `name` 的条目（插入的上下文和 `[harness]` 提示）以及 system 条目 |
| `unknown` | -1000 | `message` | 兜底：显示原始 JSON |

回复在流式输出时就是气泡，不会事后改。模型说的话不在工作过程里，它留在它发生的位置。

一个回合里连续的 `work` 块收进同一个工作过程容器：上面一行汇总（`3 段思考、4 次工具调用、3 次上下文注入`），里面每块一行，点开看细节。回合在跑时容器是展开的，结束后收成一行。

`host.ui.registerWorkGroup(Component, priority)` 换掉这个容器，组件收到 `{ host, live, durationMs, rows, children }`：`rows` 是每一步的 `{ id, kind, label }`，`children` 是已经画好的各行。`host.ui.registerTurnHeader(Component, priority)` 换掉每轮开头那一行（`{ host, live, durationMs }`）。`host.ui.bubbleStyle(id)` 返回让 `.capsule` 使用某个渲染器颜色的 style；带 `color` 的渲染器会在设置里出现一个颜色选择器。不想占用条目渲染器的插件（例如改某个身份的回复颜色）可以调 `host.ui.registerBubbleColor({ id, label, dark, light })`：设置 → 外观 → 消息颜色里会出现一行 `label`，全局 CSS 变量 `--bubble-<id>` 会取用户选择的颜色（默认 `dark`/`light`），插件自己注入 CSS 引用这个变量即可；停用插件时颜色和 CSS 变量一起移除。会话根节点 `.chat-view` 带有 `data-profile`（普通活动没有该属性），插件 CSS 可据此只作用于某个身份的界面。

加一种新的工作行不用改核心：

```jsx
host.ui.registerRenderer({
  id: 'review-step',
  priority: 150,
  placement: 'work',
  work: { kind: 'review', label: '次审查' },
  match: (item, view) => item.role === 'assistant' && view.call?.name === 'review',
  render: view => <div className="work-row">审查：{view.call.arguments.target}</div>,
});
```

渲染器抛错时只影响那一个条目，界面上显示条目的角色名，不会让对话崩溃。

### 命令、中间件、存储

```ts
host.commands.register({ id: 'hello-ui.reset', label: '清零', shortcut: 'Mod+Shift+R', run: () => { /* … */ } });
await host.commands.run('hello-ui.reset');

host.middleware.use(async (request, next) => {       // 优先级低的先执行
  if (request.text.startsWith('/')) return;          // 不调用 next 就不发送
  await next(request);
}, 50);

host.storage.set('count', 1);
host.storage.get('count', 0);
```

`shortcut` 是 `Mod+K`、`Mod+Shift+P` 这种写法，`Mod` 在 macOS 上是 Cmd，其他系统是 Ctrl。快捷键在输入框里不触发；插件停用时自动解绑。

### 出错时

- `host.agent` 的每个方法失败时抛出 `ApiError`，带 `message`、`kind`（`bad_request`、`not_found`、`conflict`、`internal`、`offline`）和 `status`。
- 事件流断开后重连成功，核心发出 `stream_reset`；服务端发现落后时发出 `stream_lagged`。两种情况都要从 `readContext` 重建，不要依赖错过的事件。
- 插件的路由、插槽、外壳、回合标题、工作过程容器出错的处理在 [错误处理](errors.md)。

### 加载和热更新

- 启动时和每次包发生变化时，核心重新读取已启用的包，用带时间戳的地址重新 `import` 界面模块，然后 `activate`。
- 同 id 的插件先被停用再激活，所以热更新不会留下旧的注册。
- 新版本加载失败时，已经在运行的版本保持不动，错误显示在插件页。
- 包被停用或卸载时，插件注册的一切被移除。

## 示例

- `examples/plugins/hello-ui`：路由、顶栏插槽、命令、渲染器、依赖。
- `examples/plugins/guard`：进程插件，Python。
