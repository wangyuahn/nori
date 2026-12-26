# 运行时 API 与可选插件

## 全局设置

`GET /api/settings` 返回 `{settings, profiles, tools, providers, default_model}`。`providers` 是启用的模型插件 ID 列表，`default_model` 是环境变量中的模型或 null。`tools` 是当前工具名列表；`profiles` 按插件 ID 索引。`PATCH /api/settings` 只替换提交的顶层字段，返回新的 `settings`。例如：

```json
{"model":"example-model","reasoning_effort":"high","disabled_tools":["bash","write"],"profile_choices":{"manager":"中"}}
```

配置原子落盘到 `NORI_HOME/settings.json`。模型和思考程度从下一次模型调用生效。`model: null` 恢复 `NORI_MODEL`，`reasoning_effort: null` 不发送该参数；可选 `none/minimal/low/medium/high/xhigh`，实际支持范围取决于提供商。`GET /api/models` 仅查询原环境变量服务的 `/models`，失败时退回已配置的默认模型。没有配置环境变量服务时返回空数组。

`disabled_tools` 按工具名在模型声明和工具执行时检查，包含插件工具。它不是系统沙箱：允许 `bash` 或安装进程插件仍可带来文件和网络访问。仅安装可信插件。权限变更不追溯已开始的工具。

## 模型选择与覆盖

`ModelSelection` 是 `{model,reasoning_effort}`；两项一起继承或覆盖。普通 Task 默认使用 `settings` 的顶层字段。Manager 插件声明 `profile.independent_model: true`，主页与设置页读写同一份 `settings.profile_models.manager`，没有设定时跟随 Task 默认。清除这个键可恢复跟随。更新 `profile_models` 时应保留其他身份的条目。

`POST /api/sessions` 可以带 `model_override: ModelSelection`。`PUT /api/sessions/{id}/model` 传 `ModelSelection`，仅覆盖该普通活动；传 JSON `null` 恢复跟随。运行中返回 409，专属身份不允许局部覆盖。UI API 是 `host.agent.setSessionModel(id, selection | null)`。已有活动在管理器派发时也遵守此优先级，不继承发起派发的 Manager 模型。

## 模型服务商插件

链接 `plugins/providers`。支持 OpenAI Chat Completions、OpenAI Responses、Anthropic Messages 的流式调用，预设包括 OpenAI、Anthropic、DeepSeek、OpenRouter、Gemini（OpenAI 兼容）、通义千问、Ollama，也可自定义。填写 API 根地址（通常以 `/v1` 结尾，不含调用路径）。服务商密钥在本机 `NORI_HOME/plugin-data/providers/providers.json` 明文保存，文件权限仅当前用户可读写；不在浏览器持久化，不随模型目录或设置返回。仅连接可信服务，远程使用 HTTPS。

`POST /api/providers/providers` 的 JSON 请求体包含 `op`，支持：

| op | 其他字段 | 返回 |
| --- | --- | --- |
| `list` | 无 | 服务商列表，含 `id`、`has_key`，不含密钥 |
| `catalog` | 无 | `{id,label,context,efforts}` 列表。选择时使用完整 `plugin://providers/<服务商ID>/<模型ID>`，不按同名模型回退 |
| `discover` | `provider`，编辑时传 `id` | 从 `/models` 拉取，不落盘 |
| `save` | `provider`，编辑时传 `id` | 创建或更新，返回 ID。未提供模型或列表为空时自动拉取，失败不会覆盖原配置 |
| `delete` | `id` | 移除服务商。使用该服务商的活动需要重新选择模型 |

```json
{"op":"save","provider":{"name":"本地","protocol":"chat","base":"http://127.0.0.1:11434/v1","models":[{"id":"example","context":32768,"efforts":["low","high"]}]}}
```

`protocol` 支持 `chat`、`responses`、`anthropic`。`key` 省略时保留旧值，空串清除；修改根地址须重新提供密钥或明确清除。`context` 为上下文窗口（tokens），用于界面显示与上下文整理提示，不会自动截断会话。`efforts` 是可用档位，未返回时只提供默认思考，可手动勾选。`modalities` 接受 `{input:[text,image,audio,video],output:[text,image,audio,video]}`。目录返回相同字段或 `input_modalities`、`output_modalities`、OpenRouter 的 `architecture` 字段时标为“服务商报告”；没有返回时值为未知，用户勾选后标为“手动设置”。仅记录描述信息，界面不会因此自动发送媒体。重新拉取目录会保留手动设置。Chat 使用 `reasoning_effort`，Responses 使用 `reasoning.effort`，Anthropic 将 `none` 转为禁用思考，其余按 1024、2048、4096、8192、16384 tokens 映射思考预算。接口是否支持取决于具体模型。

修改 UI 插件后运行 `node apps/nori-ui/scripts/build-ui-plugin.mjs plugins/providers/src/index.jsx plugins/providers/ui/index.js`（Manager 的 UI 同理，输入输出换成 `plugins/manager/...`）。

## 专属身份

进程插件的 `describe` 可以增加 `profile`。Rust SDK 对应 `nori_plugin::Plugin::profile() -> Option<ChatProfile>`。例如：

```json
{"type":"describe","profile":{"label":"Manager","system":"你的角色说明","default":true,"independent_model":true,"inherit_tools":true,"color":"#458ff2","choices":["低","中","高"]},"tools":[],"hooks":[]}
```

`label`、`system` 必填；其余可省略。插件 ID 是身份 ID。`default` 让 UI 在启动时打开此聊天，多个默认身份时按 ID 取首个。`choices` 的第一项为默认值，用户选择会作为 `Global choice` 写入该身份的系统提示。专属身份使用自己的系统提示和工具；`inherit_tools` 默认为 `false`，设为 `true` 时也可调用全局允许的内置工具和通用插件工具，不包括其他身份的专属工具。专属钩子不会在普通活动上运行。通用插件钩子仍生效。插件停用不会删除历史，也不会把专属身份改为编程身份。

桥接服务向进程插件注入 `NORI_BRIDGE_URL`（本机 HTTP 地址）与 `NORI_PLUGIN_DATA`（`NORI_HOME/plugin-data/<id>`，按需建立）。示例：`plugins/manager/main.py`。

## 活动接口

- `POST /api/sessions` 传 `{title?,workspace?,profile?}`。普通活动每次新建；提供已启用的 `profile` 时返回该身份已有聊天或创建一个。UI 可用 `host.agent.createSession({profile, title})`。工作目录必须已存在。
- `GET /api/sessions` 返回全部元数据，`profile` 缺省为普通活动。`PATCH /api/sessions/{id}` 传 `{summary,previous_summary?}` 或 `{title}`，一次一个；简介最长 2000 字。运行中或传入的 `previous_summary` 与当前简介不符时返回 409。UI 插件可调用 `host.agent.updateSummary(id, summary, previous?)`。
- `POST /api/sessions/{id}/messages` 传 `{text,wait?,parent?}`。默认异步返回 `{ok:true}`。`wait:true` 等待整轮，返回 `{outcome:"completed",reply:"本轮最终答复"}`、`{outcome:"failed",error}` 或 `{outcome:"cancelled",reply:""}`。工具调用前的中间文字不进入最终回复。`parent` 指运行中的父活动 UUID，取消父活动会向下传递；父活动已结束或目标忙时返回 409。事件流仍可同时订阅。
- 消息还可以带 `sender:"manager"`；缺省是 `user`。核心把来源保存到上下文条目的 `sender` 字段，普通 Task 的系统提示会要求它区分管理员派发和用户直接要求；OpenAI 兼容请求使用 `name:"manager"`，UI 将管理员派发显示为蓝色气泡。正文不加前缀，旧上下文没有该字段时按用户消息处理。

## Manager

Manager 使用独立的管理员提示词，开启 `inherit_tools`。明确的小改动可直接在当前工作目录执行，不必新建活动。复杂任务优先复用活动。右键活动或点简介图标可查看、修改 `brief` 所用的同一份简介。委派上限只约束 `dispatch`，不限制直接处理工作。

`activities` 检索普通活动，`projects` 列出目录，`create_activity` 选择已有绝对路径创建活动，`dispatch` 派发任务，`brief` 覆写简介，`activity_result` 查询活动运行状态与最近一轮的最终回复。低、中、高每条用户消息分别最多委派 1、4、12 次；低档由提示词要求先确认方向，高档允许在授权范围内迭代。这是监督策略，不是逐操作审批系统。未完成的任务由下一条用户消息继续。

`dispatch` 的 `wait` 参数默认 `true`（同步等待该活动跑完一轮并返回 `{outcome, reply}`）。`wait=false` 时立即返回 `{ok, dispatched_async: true, id, dispatched_at_ms, ...}` 而不等待完成：bridge 对不同目标活动各自独立并发运行，因此 Manager 可以在一次回复中发出多个 `wait=false` 的 `dispatch` 同时启动多个活动（同一活动仍在运行时再投递会被 bridge 以 409 拒绝；注意 core 同一轮内的工具调用仍是串行执行的，异步模式下每个 `wait=false` 立即返回，因此多个 `wait=false` 会在毫秒级依次发出并真正并发执行）。等异步活动结果用 `wait_activities`（传 `ids`，刚异步派发的可传 `since_ms=dispatched_at_ms` 防止读到上一轮旧结果）。它的 `timeout_s`（默认 900s）只是本次最多等待多少秒后返回当前状态的窗口，到点绝不会中断活动本身，活动跑完会立即返回，严禁用 `sleep` 猜时间；只即时看一眼用 `activity_result`。

后台 shell 命令使用所有会话（Task 与 Manager 通用）的内置工具：`bash_background` 启动命令并返回 `task_id`（命令独立运行、无杀命令超时、不随回合结束被杀），活动页将其作为「命令」活动列出，结束后自动从活动列表移除（会话不会移除）。用 `wait` 工具传 `task_id` 等真实退出拿 `exit_code` 与输出尾部；`wait` 的 `timeout_s`（默认 30s）同样只是本次等待窗口，到点只返回 `status: "running"` 不影响命令，可继续调用 `wait`。界面右侧「活动」页区分显示「会话」与「命令」标签，点击「命令」卡片查看实时运行状态与实时输出（通过 `/api/background/{id}/events` 推送），也可在详情页主动停止命令。

Manager 的 `dispatch` 不携带 bridge 的 `parent` 取消绑定（仅 `sender='manager'` 标记来源），因此 **停止 Manager 当前轮不会连带取消已派出的 Task**；Task 继续独立跑完，结果可随时用 `wait_activities` / `activity_result` 取回。bridge 通用 `parent` 参数的父子取消语义对其他调用方保持不变。

`consolidate` 将以往回合替换为模型撰写的记忆，保留当前用户请求及当轮工具链，原始历史不再显示在聊天区。超过 48 项或 32000 字提醒模型整理；是否执行由模型决定。任务和管家的上下文文件各自独立。

## MCP 和 Search

`mcp` 支持本地 stdio JSON-RPC 工具，配置文件是 `NORI_MCP_CONFIG` 指定的路径或 `NORI_HOME/plugin-data/mcp/servers.json`。无配置时不启动子进程。示例：

```json
{"mcpServers":{"docs":{"command":"/absolute/path/to/server","args":[],"env":{}}}}
```

改配置后停用再启用插件。插件初始化、分页读取 `tools/list`，按 `mcp_<服务>_<工具>` 注册并转发 `tools/call`，单次调用超时 90 秒。只向子进程传递 `PATH`、`HOME` 和显式配置的 `env`。不支持远程 HTTP 传输、资源或提示模板。

`search` 提供 `web_search({query,limit?})`，默认使用中文维基百科；启动 Nori 前设置 `NORI_SEARXNG_URL` 为启用 JSON 输出的 SearXNG 根地址可切换为网页搜索。查询会发给对应服务，结果为标题、链接和摘要，最多 10 条。
