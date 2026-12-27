# 运行时 API 与可选插件

## 全局设置

`GET /api/settings` 返回 `{settings, profiles, tools, providers, default_model}`。`providers` 是启用的模型插件 ID 列表，`default_model` 是环境变量中的模型或 null。`tools` 是当前工具名列表；`profiles` 按插件 ID 索引。`PATCH /api/settings` 只替换提交的顶层字段，返回新的 `settings`。例如：

```json
{"model":"example-model","reasoning_effort":"high","disabled_tools":["bash","write"],"profile_choices":{"manager":"中"}}
```

配置原子落盘到 `NORI_HOME/settings.json`。模型和思考程度从下一次模型调用生效。`model: null` 恢复 `NORI_MODEL`，`reasoning_effort: null` 不发送该参数；可选 `none/minimal/low/medium/high/xhigh/max/ultra` 或模型目录声明的其他档位值，实际支持范围取决于提供商。例如 DeepSeek 官方 `reasoning_effort` 为 `none/low/high/max`（`xhigh` 会被其服务端降级映射为 `high`），OpenAI 部分模型则用 `xhigh`；Nori 不再把 `max` 改名成 `xhigh`。`GET /api/models` 仅查询原环境变量服务的 `/models`，失败时退回已配置的默认模型。没有配置环境变量服务时返回空数组。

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

`protocol` 支持 `chat`、`responses`、`anthropic`。`key` 省略时保留旧值，空串清除；修改根地址须重新提供密钥或明确清除。`context` 为上下文窗口（tokens），用于界面显示与上下文整理提示，不会自动截断会话。`efforts` 是可用档位，未返回时只提供默认思考，可手动勾选。`modalities` 接受 `{input:[text,image,audio,video],output:[text,image,audio,video]}`。模型元数据有三层来源，优先级为 **用户手动设置 > 上游 `/models` 显式返回 > `models.dev` 公共目录**：上游 `/models` 只返回模型 ID 时（OpenAI / DeepSeek 标准行为），`discover` 和手动添加模型（`configure('save')`）会按提供商根地址匹配对应 `models.dev` 服务商、或按精确模型 ID 做全局目录查找，自动补齐缺失的 `context`、`modalities`（过滤 `pdf` 等 Nori 不支持的类型）与 `efforts`（目录中的档位值按原值和原顺序保留，`max` 与 `xhigh` 不再互相改写），补齐的模态来源标为 `auto`（UI 显示「目录/上游补齐」）；用户手动设置的值在重新拉取或保存时始终保留。目录通过 `models_dev.py` 拉取 `https://models.dev/api.json`（带自定义 `User-Agent`，支持 `NORI_MODELS_DEV_URL` 环境变量指向自定义镜像/测试地址），带浏览器 UA、内存缓存（5 分钟）和 `NORI_PLUGIN_DATA/models-dev-cache.json` 磁盘缓存（6 小时 TTL），断网或超时时回退过期缓存或空目录，绝不阻塞或失败服务商配置；插件启动时后台预热，不影响 `--model-stream` 模型子进程。服务商发送媒体附件时，**已明确声明**的输入模态列表若不含该模态则明确报错；模态未报告（`None`）不再本地硬拒绝，而是乐观编码 `data_url` 发送、由上游 API 给出权威结果。目录同时提供 `configure` 操作 `'presets'`（返回预填好 `base`、`protocol`、默认模型参数列表与 `env` 环境变量名列表的推荐服务商预设 + 额外 OpenAI 兼容服务商预设，离线时返回空列表）和 `'env_key'`（`{"name":"DEEPSEEK_API_KEY"}`，仅允许查询符合 `*_API_KEY` 格式的环境变量名，返回环境中实际值用于本地 UI 自动填入，UI 绝不写入日志）。思考档位与请求参数遵循 OpenCode / CC Switch 的做法（不维护全局改名表，按模型声明透传）：

- **档位列表来源与 `effort_source`（仿照 `modality_sources` 的自动/手动区分）**：模型字段 `effort_source` 为 `"auto"`（默认）或 `"manual"`。`"auto"` 模型在 `catalog`、`list` 和每次 `generate` 模型请求前通过 `with_auto_efforts` 从 `models_dev.cached_catalog()`（只读内存/磁盘缓存并做 mtime 校验以即时感知后台刷新，**绝不触发网络请求**，不会在 `--model-stream` 里阻塞）动态刷新 `efforts`：`discover` 重新拉取时若上游 `/models` 显式给了 `reasoning_efforts` 则优先用上游，否则用 `models.dev` 的 `reasoning_options` 中 `type="effort"` 的 `values`（原值原序，`max` 保持 `max`，`xhigh` 保持 `xhigh`）。用户在设置页手动勾选任意档位复选框时，`effort_source` 自动变为 `"manual"` 锁定不再被覆盖；点「手动指定 · 点此自动」按钮或「拉取模型」（对非手动模型）即切回 `"auto"`。核心 `ModelSelection` 接受任意小写档位标识，具体支持范围由 `providers` 插件在请求时按模型的 `efforts` 校验。界面标签对已知档位显示中文名，未知名档位直接回退显示原始档位名。
- **可选 `variants`（与 OpenCode/CC Switch 的 `variants` 同构）**：模型可声明 `variants: { "<档位key>": { ...原生参数 } }`，`efforts` 默认取其中未标 `disabled: true` 的 key（按强弱次序或显式 `efforts` 排序）。声明了 `variants` 时，`protocols.py` 按档位 key 应用其原生参数：`reasoning_effort` / `reasoningEffort` 写入对应 effort 参数，`thinking`（兼容 camelCase `budgetTokens` → `budget_tokens`）原样写入，`effort`（Anthropic 新版模型）写入 `output_config.effort`，`reasoning` 用于 Responses；被调用的档位若标了 `disabled: true` 会给出明确报错。
- **未声明 `variants` 时的默认透传**：`chat` 原样发送 `reasoning_effort=<档位key>`（如 DeepSeek `low/high/max/none`）；Responses 发送 `reasoning: {effort: <档位key>}`；Anthropic 将 `none` 转为 `thinking: {type: "disabled"}`，其余按 `minimal/low/medium/high/xhigh/max` 对应 1024、2048、4096、8192、16384、32768 tokens 映射思考预算（未知档位兜底 8192）。接口是否支持取决于具体模型。

`reasoning_passthrough`（服务商级字段，UI「思考链回传」下拉）控制是否把历史 `assistant` 条目的思考内容作为 `reasoning_content` 发回 `chat` 协议模型：`'auto'`（默认）自动对已知使用 `reasoning_content` 的服务商开启（主机名为 `deepseek.com` 及其子域、`moonshot.cn`/`moonshot.ai`、`dashscope.aliyuncs.com`；旧配置文件未存该字段时默认按 `'auto'` 处理）；`'on'` 强制开启（适合自建 vLLM / 本地网关等支持该字段的部署）；`'off'` 关闭。仅 `protocol == 'chat'` 生效，且只对带非空 `reasoning` 的 `assistant` 消息写入 `reasoning_content`（不会写到 user/tool/system 消息上）；`anthropic` 的签名 `thinking` 块与 `responses` 的 reasoning item 格式不同，不混用该字段。内置环境变量 OpenAI 客户端默认不回传，可用环境变量 `NORI_RETURN_REASONING=1`（或 `OpenAiCompatible::with_reasoning_passthrough(true)`）显式开启。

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

Manager 使用独立的管理员提示词（`profile.system`），开启 `inherit_tools`，并在 `before_model` 钩子里按当前 `Global choice` 追加对应的「当前自主契约」。追加的系统块对每个档位是固定文本（不包含每轮变化的计数），放在用户自定义提示词规则之前，因此同一档位内跨模型轮次字节不变、不破坏供应商前缀缓存，也允许用户的 `prompt_rules` / `rules.py` 覆盖或补充。

Manager 不亲自修改项目成果文件（任何项目内的代码、文案、配置改动都委派给普通 Task）；它自己可以直接做只读核对（读文件/diff/日志/状态）、运行测试与服务进程、检查实际产物，以及项目目录之外的小杂事。右键活动或点简介图标可查看、修改 `brief` 所用的同一份简介。

`activities` 检索普通活动，`projects` 列出目录，`create_activity` 在已有绝对路径创建活动（返回同目录已有普通活动提示，提醒避免重复建活动），`dispatch` 派发任务或后续调控指令，`brief` 覆写简介（活动运行中或简介被他人改过会 409，错误信息会提示收齐后或重读合并后再写），`activity_result` 查询活动运行状态与最近一轮的最终回复（含 `partial_reply`、`last_message_sender`）。

自主程度决定的是「何时把控制权交还给人类」，不再用低档 1 次 / 中档 4 次 / 高档 12 次的小配额硬切断：

- **低**：默认一个聚焦调控批次（同一模型响应里并行发出的多个投递算同一批）并核对后汇报，方向分叉给出具体选项；工具结果里会给出低档提示与越界代价，但不阻止用户明确要求连续做完时的继续投递。
- **中**：目标明确时在**当前 Manager 回合内**连续多轮跟进、验证、纠偏；只在验收达成、真正的方向/范围/价值分歧或外部硬阻塞时交回控制权。
- **高**：授权范围内端到端负责，代替人类消化 Task 的执行层问题、核对证据、按需引入独立审查/建议视角并综合取舍，迭代到验收或真正的外部/越权阻塞。

所有档位共享硬边界（不可逆/破坏性操作、超授权范围、凭据权限缺失先确认），且用户在当前消息里的明确要求优先于档位默认。仅保留防止极端失控的安全熔断：单个 Manager 回合最多 60 个不同调控批次或 180 次投递；熔断报错只陈述运行边界与「不代表已验收」，不会命令模型「向用户汇报并等待确认」。

关键运行机制写在系统提示中：Manager 一旦不调用工具直接回复，当前回合立即结束；Manager **没有后台自唤醒能力**，Task 随后完成也不会自动触发它继续。因此自主多轮调控必须在当前 Manager 回合内通过连续工具调用完成，而不是异步投出后承诺「跑完再发你」。核心串行执行同一模型响应里的多个工具调用，所以多个 `wait=true` 是串行跑；真并行需要多个 `wait=false` 加一次 `wait_activities` 收批。Task 之间上下文互相隔离，跨活动的审查结论与约束要由 Manager 在 `dispatch` 中传递。调控批次与在途投递状态按 Manager 会话隔离记录（`turn_states`），按不同的 `before_model` 工具轮次计批次，不会被 Task 触发的全局钩子重置。

`dispatch` 的 `wait` 参数默认 `true`（同步等待该活动跑完一轮并返回 `{outcome, reply, id, title, finished, supervision}`）。`supervision` 带有当前 `autonomy`、已发生的 `delegation_wave` / `dispatch_calls` 和结合档位、待决问题、重复指令、在途任务生成的简短后果提示。`wait=false` 时立即返回 `{ok, dispatched, dispatched_async: true, id, dispatched_at_ms, note, bridge, supervision}` 而不等待完成（同一活动仍在运行时再投递会被 bridge 以 409 拒绝）。若 `wait=true` 在 120 秒 HTTP 等待窗口到点仍未结束，返回 `{ok: false, dispatched: true, wait_timed_out: true, ...}`——`dispatched: true` 明确表示投递本身成功、任务未被取消，可继续用 `wait_activities` 收结果。

等异步活动结果用 `wait_activities`（传 `ids`，刚异步派发的可传 `since_ms=dispatched_at_ms` 防止读到上一轮旧结果）。它的 `timeout_s` 范围 **1~900 秒（15 分钟）**，JSON Schema 含 `minimum: 1, maximum: 900`，**默认值与上限都是 900 秒（15 分钟）**（越界值收敛并在 `applied_timeout_s` 返回实际值）。之所以默认也给长窗口：大改/构建/渲染常需 10～30 分钟，而活动全部结束会**提前返回**、绝不干等满窗口；长默认能避免模型因「自己几十秒就写完代码」的速度错觉每分钟醒来轮询一次、反复重读上下文烧 token。

`wait_activities` 的长窗口由插件内部短轮询服务，不在模型与 Task 之间挂一条长 HTTP：每 3 秒只做一次轻量 `GET /api/sessions` 元数据查询（同时检查 Manager 自身会话状态），只有目标状态不是 `running` 时才读一次 journal 核实最终结果并缓存（未确认时才按 10 秒退避复查），所以不会在 15 分钟里每秒给每个 Task 下载整份 journal。用户取消 Manager 当前回合（Manager `status` 变回非 `running`）或插件进程收到退出信号 / stdin EOF（`stop_event`）时，内部循环会立即中断、线程快速退出，不会留下挂 15 分钟的后台轮询线程；此时返回 `aborted: true`（`timed_out: false`），被等 Task 不受影响。正常窗口到点才返回 `timed_out: true` 与 `still_running_ids`（明确提示这不是任务失败，可再次用默认 900 秒长窗口继续等）。

提示词同时纠正后台命令的等待习惯：内置 `bash_background` 配套的内置 `wait` 支持 `timeout_s` 到 1700 秒（命令退出即提前返回、取消原生中断），提示 Manager 对大构建/测试显式传 `600~1700` 而非默认 30 秒。Manager 插件的普通钩子检查使用缓存的会话身份查询，避免对全局事件每次都额外拉取全量会话列表。

后台 shell 命令使用所有会话（Task 与 Manager 通用）的内置工具：`bash_background` 启动命令并返回 `task_id`（命令独立运行、无杀命令超时、不随回合结束被杀），活动页将其作为「命令」活动列出，结束后自动从活动列表移除（会话不会移除）。用 `wait` 工具传 `task_id` 等真实退出拿 `exit_code` 与输出尾部；`wait` 的 `timeout_s`（默认 30s）同样只是本次等待窗口，到点只返回 `status: "running"` 不影响命令，可继续调用 `wait`。界面右侧「活动」页区分显示「会话」与「命令」标签，点击「命令」卡片查看实时运行状态与实时输出（通过 `/api/background/{id}/events` 推送），也可在详情页主动停止命令。

Manager 的 `dispatch` 不携带 bridge 的 `parent` 取消绑定（仅 `sender='manager'` 标记来源），因此 **停止 Manager 当前轮不会连带取消已派出的 Task**；Task 继续独立跑完，结果可随时用 `wait_activities` / `activity_result` 取回。bridge 通用 `parent` 参数的父子取消语义对其他调用方保持不变。

`consolidate` 将以往回合替换为模型撰写的长期记忆，保留当前用户请求及当轮工具链，原始历史不再显示在聊天区。Manager 提示词建议长链路调控在上下文接近上限（代码估算达到窗口 75% 会提醒，默认 `rules.py` 另有 80% 规则）或里程碑时优先用 `consolidate` 而不是手工改 `transcript.json`，并在记忆中保留全部仍相关任务的 ID/角色、已否定假设与在途投递信息；日常小交付不频繁整理。任务和管家的上下文文件各自独立。

## MCP 和 Search

`mcp` 支持本地 stdio JSON-RPC 工具，配置文件是 `NORI_MCP_CONFIG` 指定的路径或 `NORI_HOME/plugin-data/mcp/servers.json`。无配置时不启动子进程。示例：

```json
{"mcpServers":{"docs":{"command":"/absolute/path/to/server","args":[],"env":{}}}}
```

改配置后停用再启用插件。插件初始化、分页读取 `tools/list`，按 `mcp_<服务>_<工具>` 注册并转发 `tools/call`，单次调用超时 90 秒。只向子进程传递 `PATH`、`HOME` 和显式配置的 `env`。不支持远程 HTTP 传输、资源或提示模板。

`search` 提供 `web_search({query,limit?})`，默认使用中文维基百科；启动 Nori 前设置 `NORI_SEARXNG_URL` 为启用 JSON 输出的 SearXNG 根地址可切换为网页搜索。查询会发给对应服务，结果为标题、链接和摘要，最多 10 条。
