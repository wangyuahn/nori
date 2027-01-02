# Nori

**官方网站与文档**：<https://wangyuahn.github.io/nori-site/>（功能介绍、界面截图、Manager / 插件与包 / 上下文与运行时说明及下载入口）

插件优先（plugin-first）的编码 Agent 运行时。核心刻意保持很薄，真正的能力由插件提供；其中两个核心支柱是 **Manager 任务管家系统** 和 **可热加载、可依赖解析的插件系统**。

## Manager：管全局、派任务、盯交付的任务管家

`plugins/manager` 不只是另一个聊天身份，而是一层跑在普通 Task 活动之上的协调者。你只跟 Manager 说目标，它负责搞清楚要做什么、找到负责对应项目的活动、把活派下去、核对结果并维护跨任务的长期记忆。

- **以活动为单位编排**：通过 `activities` 查找/列出已有活动、`projects` 查看目录、`create_activity` 新建活动、`dispatch` 把「目标 + 约束 + 验收条件」派给某个 Task 并等待它本轮的最终答复。优先复用负责该项目的已有活动，而不是每说一句话就重开一个新会话。
- **Skill 配装与分组/归档治理**：Manager 按最小必要原则给活动分配 Skill，并维护活动的分组与归档状态（不破坏项目文件委派边界、三档自主契约与前缀缓存稳定）。`create_activity` 支持可选 `group`、`skills`；`activities` 默认不返回已归档活动，支持可选 `group` 过滤与 `include_archived`（boolean）；`list_skills(query?, include_prompt?)` 查询可用 Skill 元信息或最多 8 个 Skill 的正文；`configure_activity` 通过 `id` 加 `group`（空串取消分组）/`archived`/`skills`（最终列表）或 `add_skills`/`remove_skills` 增量参数配置普通活动（至少传一个；当 `id` 是 Manager 自身会话 id 时仅允许改自身 `skills` 用于加载指南）；`group_activities` 用 `ids` 与/或 `source_group` 选目标，按 `target_group`（空串解散分组）与/或 `archived` 批量修改，返回 `{ ok, updated, failed }`（单项失败不中断其余）。
- **精简常驻提示与内置按需 Skill**：Manager 常驻 `SYSTEM` 只保留身份与角色边界、运行时硬事实、自主硬底线，并由 `before_model` 按当前档位稳定追加动态自主契约（位于 rules 用户规则之前）。低频指南抽成 3 个内置按需 Skill（`default_enabled=false`）：`manager:rules-authoring`（rules.py 规则编写 DSL）、`manager:team-topology`（多角色协作与任务拓扑细则）、`manager:context-consolidation`（记忆巩固与 consolidate 细则）。Manager 可在自己回合内用 `configure_activity` 给自身会话挂载这些 Skill，下一轮模型调用即生效。`rules.py`、`prompts.json` 机制、`rules_engine` 动态规则与 `inject` 完全保留不变。
- **严格的动手边界**：任何属于某个项目的更改，哪怕只改一个字符、一行配置，都必须委派给负责该项目的 Task 去做，Manager 绝不亲自改项目文件。Manager 自己动手只做：启动/运行/查看服务和进程（不改源文件）、只读查看与核对、项目目录之外的细小杂事（如临时目录、全局环境）。
- **活动简介与跨任务记忆**：每次交付或状态变化后，Manager 用 `brief` 更新该活动的简介（目标、进展、阻塞、下一步），用户右键活动也能查看或修改。历史变长或长期任务完成时，`consolidate` 把多个仍在进行中的任务的 ID、偏好、决定和未决问题压缩成一份长期记忆替换旧轮次，而不是只记最新一件事。
- **三档自主程度（低 / 中 / 高）**：设置实时决定 Manager 把控制权交还给人类的时机，而不是机械规定派几次活。低档位默认一个聚焦调控批次并核对后汇报、方向分叉早问；中档位在目标明确时于当前回合内连续多轮跟进、验证和纠偏，真正的方向/范围分歧才问；高档位在授权范围内代替人类持续跑完监督闭环（含按需引入独立审查/建议视角、消化 Task 的执行层问题并迭代到验收），只把真正属于人或外部硬阻塞的问题带回来。用户当前消息里的明确要求优先于档位默认；不可逆、越权操作任何档位都先确认。自主契约按当前档位动态注入且跨轮保持稳定（不破坏前缀缓存），Manager 可配置独立模型。
- **闭环调控与克制的任务拓扑**：提示词明确运行事实——不调用工具直接回复就会结束 Manager 回合，且 Manager 没有后台自唤醒能力，Task 跑完不会自动把它叫醒；因此多轮调控发生在同一个 Manager 回合内，Task 的回复只是观测而非验收结论。组织上默认复用项目主力 Task、把 Task 答复当待核实数据、警惕单一代理指标扭曲目标；只在独立审查视角、方案建议/第二意见或低耦合并行有真实收益时新建活动，角色活动跨轮复用，避免同一项目活动过多导致 token 浪费与协作碎片化。
- **内置提示词与触发规则引擎**：提示词规则直接内建在 Manager 里，并且**用户和 Manager 改的是同一份数据**：
  - 数据存在用户目录 `~/.nori/plugin-data/manager/`（随 `NORI_HOME` 移动），不随插件源码更新而丢失：`prompts.json` 是结构化提示词（名称、内容、作用对象 `task`/`manager`/`all`/`none`/具体 profile id、优先级、开关），`rules.py` 是 Python 触发规则（默认规则：上下文占用达到 80% 时要求整理上下文）。
  - 三种修改方式：「设置 → 扩展设置 → 提示词规则」的表单与代码编辑器、直接让 Manager 调 `prompt_rules` / `rules_code` 工具改、或用外部编辑器直接改文件。全部按文件修改时间热重载，立即生效；规则代码保存前先校验，写错不会覆盖正在生效的规则。
  - Manager 声明了 `hooks_global: true`，规则钩子对 Task 和 Manager 会话都会触发；Manager 自己的调控批次计数、自主档位与在途投递状态按 Manager 会话隔离维护，不会被 Task 的全局钩子或其他会话重置。

`rules.py` 写法（SDK 在 `plugins/manager/sdk.py`）：

```python
from sdk import *

style = prompt('style', '回答用中文；代码里的注释用英文。')   # 常驻提示词，也可在表单里加
testing = prompt('testing', '改完代码后运行相关测试，把结果贴出来。', to='none')

@on('turn_started')
def _(event, session):
    if '测试' in event.text:
        inject(testing, to='self')   # 也可按名称或 id 注入表单里的提示词
```

支持 `session_created`、`session_deleted`、`turn_started`、`before_model`、`model_responded`、`context_usage`、`before_tool`、`after_tool`、`context_edited`、`turn_finished`、`turn_failed` 共 11 种事件和 `@when_context(百分比)`；注入文本支持 `{used}`、`{window}`、`{percent}`、`{output}` 占位符。规则函数收到的 `session` 对象除原有 `id`、`workspace`、`dir`、`profile` 外，还新增 `group`（string 或 None）、`archived`（bool，默认 False）和 `skills`（list[str]，独立副本，默认 `[]`）属性；数据来自对 `GET /api/sessions` 的缓存，并在相关事件或写操作后刷新。

## 插件系统：能力都是插件给的，而且可以热插拔

Nori 不把模型接入、MCP、搜索、渲染方式或管理策略写死在核心里，而是通过两层插件 API 开放出来：

- **进程插件**（`stdio` JSON 协议，任何语言都能写，Rust 另有 `nori-plugin` crate 的 SDK）：可以注册工具、生命周期钩子、提示词片段（`prompts`，全局常驻注入）、按需 Skill（`describe.skills`，按会话挂载、默认零上下文开销，可绑定同插件工具且仍受 profile 与 `disabled_tools` 限制）、模型服务商（Provider）、聊天身份（Profile，如 Manager），也可以声明 `hooks_global` 把钩子挂到全部会话，或通过 `describe` 暴露自己的 `call(method, params)` 自定义接口。除插件 Skill 外，`<数据目录>/skills/<id>/`（桌面默认 `~/.nori/skills/<id>/`，放 `SKILL.md` 与可选 `skill.json`）可提供本地 Skill（`origin="local"`，默认按需挂载）。会话元数据支持 `group`、`archived`、`skills` 字段（旧数据兼容），HTTP 侧提供 `GET /api/skills` 与 `GET /api/skills/{id}` 查询 Skill 元信息和正文；协议细节见 [插件 API](docs/plugin-api.md) 与 [运行时 API](docs/runtime.md)。
- **界面插件**（JS/React，`host.ui` / `host.agent`）：可以注册路由、设置页与输入框插槽、消息与工具渲染器、命令、中间件、右侧边栏面板（`registerPanel` / `openPanel`）、每回合底部的卡片（`registerTurnFooter`）、聊天气泡颜色（`registerBubbleColor`）等。插件 UI 可以直接通过 `POST /api/plugins/{id}/call` 调用同插件进程接口的自定义方法，前后端闭环都在插件内部完成。
- **包管理与热加载**（`nori-pkg`）：支持远程 registry 和本地目录链接（`nori pkg link`）、依赖解析（装 `hello-ui` 会自动带上依赖的 `guard`）、安装/更新/移除、变更检测和单独启停。既能用命令行 `nori pkg ...`，也能在「设置 → 插件」里操作。核心默认纯文本输出，连 Markdown 渲染本身都是一个可随时停用换回纯文本的插件。

### 仓库自带的插件

| 插件 | 位置 | 作用 |
| --- | --- | --- |
| Manager | `plugins/manager` | 任务协调、委派边界、活动记忆、内置提示词与规则引擎（见上） |
| 模型服务商 (`providers`) | `plugins/providers` | 多服务商与协议配置、拉取/手动添加模型、思考档位、按模型查询上下文窗口 |
| MCP (`mcp`) | `plugins/mcp` | 连接本地 stdio MCP 服务，把每个工具独立注册到全局权限体系 |
| Search (`search`) | `plugins/search` | 搜索公开资料，支持 Wikipedia 和自建 SearXNG |
| 变更预览 (`changes`) | `plugins/changes` | 每轮工作结束后在该轮回复下方生成冻结的「N 个文件已修改 +增 -删」卡片，点文件在右侧边栏查看那一轮的逐行 diff；非 git 目录也支持基于改前快照的 `write`/`edit` 追踪 |
| Markdown (`markdown`) | `plugins/markdown/package` | CommonMark、GFM 表格/任务列表/删除线/脚注、代码高亮、LaTeX 公式；禁原始 HTML，增量补丁 DOM 避免闪烁 |

## 上下文文件系统：发给模型的就是你能直接改的那个文件

Nori 不把对话上下文藏在内存对象或数据库黑盒里。发给模型的全部条目原样落盘成 `<数据目录>/sessions/<id>/transcript.json`，每轮结束重写；模型看到什么、你能改什么，就是这一个普通 JSON 文件（`{"items": [...]}`，只有 `role` 必填）。改它的入口对**模型自己、用户、插件**三方同时开放：

- **模型可以改自己的上下文**：直接用 `read` / `write` / `edit` 改写上下文文件，或用 `context_insert` 工具在工具结果后插入条目。模型主动修改上下文时必须附带 `context_reason`（1–120 字的修改理由），否则核心拒绝这次改动；理由会直接显示在对话里，不用展开工具记录就能看懂它为什么删/改了什么。
- **用户可以直接改**：右侧上下文面板里查看和编辑文件、插入条目（「上下文注入」按条目上的 `name` 字段标出是谁插的）。`reasoning` 字段留在文件里给界面和插件看，不会发给模型供应商；插件塞进条目的自定义字段核心也原样保留。
- **插件可以在安全时点插入或改写**：进程插件在事件处理里调 `ctx.insert_context(来源, 条目)`（或 Rust 侧 `read_context` / `write_context`），核心会安排在当前工具结果之后、下一次模型调用之前执行，自动维护工具调用配对，插件不用操心协议一致性。插入的条目没有任何隐藏内容，下一次请求就原样发给供应商。

改坏了也不会把会话搞挂：

- **生效时机明确**：核心用哈希检测文件变化（没变不重读），在每次模型调用前和每个工具结果后重载；你在上一轮之后新产生的模型回复和工具输出会接在改过的内容后面，不会丢。
- **自动容错与回滚**：文件 JSON 写坏了就不采用这份修改，保留原内容并告知模型，原坏文件备份到 `log/broken/`；每次请求被供应商接受后都会更新 `.state/transcript.last_good.json`，一旦因上下文问题被供应商 400/422 拒绝，自动回滚到 `last_good`、加一条说明并重试。
- **工具配对自动修补**：有调用缺结果就补失败结果，有结果缺调用就移除，回合中途取消也会给未完成的调用补上「已取消」结果。
- **只追加的完整日志**：`log/journal.jsonl` 记下发生过的所有事（包括后来被从上下文里删掉的条目、每次编辑前后的条数与理由、插入、回滚、工具结果和回合耗时）；工具完整输出另存在 `log/outputs/<call_id>.txt`（发给模型的才是截断版）。

这套文件机制和上下文用量面板是连在一起的：改完文件下一次请求就生效，输入框的 `上下文 X%` 和六类明细随时反映当前文件的真实构成。

## 核心底座与其余能力

这些都是运行 Agent 的基础设施，Nori 保持它们简单、可检查、可替换，不把它们当独门卖点：

- **薄核心**（`nori-core`）：一个回合循环、上面说的上下文文件机制、9 个基础工具（`bash`、`bash_background`、`wait`、`context_insert`、`read`、`write`、`edit`、`grep`、`glob`）、OpenAI 兼容模型客户端。会话的工具默认在启动目录（`--workspace`）下运行。
- **上下文用量透明**：底层会话提供 `context_usage` 事件、journal 记录和 `GET /api/sessions/{id}/context/usage`（`host.agent.readContextUsage`），按系统提示词、工具定义、用户消息、系统提醒、模型回复、工具结果六类给出约等于（四舍五入到 k）的 token 占用（系统提示词与工具定义估算已包含挂载 Skill 的正文和绑定工具）；输入框的 `上下文 X%` 按钮点开明细面板，可压缩上下文或查看上下文文件详情，Manager 和 Task 完全一致。
- **工程结构与运行形态**：`nori-bridge` 提供本地 HTTP/SSE 接口（仅监听 `127.0.0.1`）；`nori-ui` 是 Web 界面（会话即右侧活动列表，刷新页面保留当前会话，新建活动可选项目目录）。活动列表支持分组折叠与聚合状态、活跃/已归档分层展示与恢复归档、高密度列表、分组/时间线视图切换，以及活动 Skill 标签的查看与编辑；顶栏活动圆点只统计未归档的非 profile 活动（有 `failed` 优先亮红点，否则有 `running` 亮绿点）。`nori-desktop` 是 Electron 桌面版（自带 Chromium 内核，不依赖系统浏览器或 WebKitGTK），内嵌编译好的 `nori` 后端随包分发，Windows/Linux 无边框自绘控制按钮、macOS 使用 hiddenInset 原生红绿灯标题栏，与 `nori serve` 共用 `~/.nori` 数据目录。另有 CLI `nori serve` 与 `nori pkg`。

| 目录 | 作用 |
| --- | --- |
| `crates/nori-core` | 回合循环、上下文文件、工具、模型接口、插件与钩子、进程插件宿主 |
| `crates/nori-plugin` | 用 Rust 编写进程插件的 SDK |
| `crates/nori-pkg` | 插件包管理器：清单、源、依赖解析、安装/更新/移除、变更检测 |
| `crates/nori-bridge` | 本地 HTTP/SSE 接口，把 core 和包管理器接给 UI 与外部插件 |
| `crates/nori-cli` | `nori serve` 启动服务、`nori pkg` 在终端管理插件 |
| `apps/nori-ui` / `apps/nori-desktop` | Web 界面 / Electron 桌面版 |
| `plugins/`、`examples/` | 自带插件与示例插件、本地 registry 示例 |

## 运行（开发版）

```sh
cargo build -p nori-cli
cd apps/nori-ui && npm install && npm run build && cd ../..

# 按需链接插件。使用自定义 NORI_HOME 时，链接和启动须用同一个 NORI_HOME。
./target/debug/nori pkg link ./plugins/manager
./target/debug/nori pkg link ./plugins/providers
./target/debug/nori pkg link ./plugins/search
./target/debug/nori pkg link ./plugins/mcp
./target/debug/nori pkg link ./plugins/changes
./target/debug/nori pkg link ./plugins/markdown/package

NORI_API_BASE=https://api.example.com/v1 \
NORI_API_KEY=... \
NORI_MODEL=... \
./target/debug/nori serve --static apps/nori-ui/dist
```

> **Windows `pkg link` 权限说明**：当前 `pkg link` 直接从原目录加载插件，不要求开启 Windows 开发者模式或软链接权限（磁盘软链只是可选便利项，创建失败会自动忽略，插件照常运行并热加载）。如果某些场景不希望链接、想复制一份安装快照，可改用 `nori pkg install path:./plugins/manager`（注意：复制安装不会跟踪本地目录的后续修改）。桌面应用退出、崩溃或被强杀时，后端进程会自动检测父进程（`NORI_PARENT_PID`）退出并优雅停止，避免残留旧后端覆盖 `settings.json`。

打开 http://127.0.0.1:8787 。数据默认放在 `~/.nori`（`NORI_HOME` 可改）。除纯前端的 Markdown 插件外，Python 进程插件需要系统有 Python（>= 3.9，推荐 3.11+），会自动避开 Windows 应用商店的 Python 占位桩程序，也可以用环境变量 `NORI_PYTHON` 指定 Python 解释器路径。

启用 `providers` 后可以不设 `NORI_API_BASE` / `NORI_API_KEY` / `NORI_MODEL` 环境变量，直接在「设置 → 模型服务商」里添加服务商并拉取模型，再到「默认模型」分别为 Task 和 Manager 选模型。详见 [插件配置与全局 API](docs/runtime.md)。

修改 Markdown 插件源码后重新打包：

```sh
npm --prefix plugins/markdown ci
npm --prefix plugins/markdown run build
```

试示例插件与依赖解析：

```sh
node examples/registry/build.mjs
nori pkg registry add examples examples/registry
nori pkg install hello-ui
```

## 桌面版与发布

不想从源码构建可直接到[官网](https://wangyuahn.github.io/nori-site/)或 [GitHub Releases](https://github.com/wangyuahn/nori/releases) 下载桌面安装包（内置全部六个默认插件）。

推送 `v*` 标签（或在 Actions 手动运行 `release` 工作流）会触发 `.github/workflows/release.yml` 在各平台原生 runner 上构建并汇总成一个 GitHub Release；发布说明取 `docs/releases/<标签>.md`（英文）。

| 平台 | 产物 |
| --- | --- |
| Linux | AppImage、deb、rpm（x86_64、aarch64） |
| macOS | dmg（Apple Silicon、Intel） |
| Windows | NSIS 安装包 exe（x86_64、ARM64）；MSI 仅 x86_64 |

macOS 包为 ad-hoc 签名（重签修复包内封条）且未经 Apple 公证，首次打开**不要再用右键「打开」**（macOS 15 起已移除该绕过方式），两种做法任选其一：
1. 先正常双击打开一次被拦截后，进入「系统设置 → 隐私与安全性」，在安全性提示处点「仍要打开」（Open Anyway）并确认；
2. 或在终端执行 `xattr -cr /Applications/Nori.app` 清除隔离属性后再打开。

macOS 安装包按芯片区分：Apple Silicon（M 系列）选 `-arm64.dmg`（如 `Nori-0.3.1-pre.4-arm64.dmg`），Intel 芯片选 `-x64.dmg`。Windows x86_64 下载 `...-x64.exe`（另有 `.msi` 可选），ARM64 设备下载 `-arm64.exe`（仅 NSIS 安装包）；Windows 安装包未签名，SmartScreen 蓝色拦截页点「更多信息」→「仍要运行」即可。Python 插件需系统 Python >= 3.9（推荐 3.11+），会自动跳过 Windows 商店 Python 桩，可用 `NORI_PYTHON` 指定解释器。桌面窗口没有工作目录，工具默认在用户主目录运行，可用 `NORI_WORKSPACE` 指定。

本地构建桌面版（不需要系统 WebKitGTK 开发库，只需要 Rust 工具链和 Node.js）：

```sh
cd apps/nori-ui && npm ci && npm run build && cd ../..
cargo build --release -p nori-cli

# 把后端二进制放到桌面版打包资源目录（Windows 复制 target/release/nori.exe 到 server/nori.exe）
mkdir -p apps/nori-desktop/server
cp target/release/nori apps/nori-desktop/server/nori

cd apps/nori-desktop && npm ci
npx electron-builder --linux    # macOS 用 --mac，Windows 用 --win
```

本地调试也可以在 `cargo build -p nori-cli` 和前端构建后直接运行 `cd apps/nori-desktop && npm start`（默认找 `../../target/debug/nori` 和 `../nori-ui/dist`）。产物输出在 `apps/nori-desktop/release/`。

## 验证

```sh
cargo test --workspace
python3 plugins/test_integration.py
python3 plugins/test_providers.py
cargo clippy --workspace --all-targets -- -D warnings
cd apps/nori-ui && npm run build
npm --prefix plugins/markdown test
```

## 文档

- [插件 API](docs/plugin-api.md)：界面插件、进程插件协议、自定义 RPC、插槽与 `plugin.toml`
- [核心 API](docs/core-api.md)：Rust 侧接口与可替换点
- [上下文](docs/context.md)：上下文文件格式、编辑生效时机、日志与恢复
- [错误处理](docs/errors.md)：各层失败的恢复与报告
- [工具](docs/tools.md)：工具机制与说明（当前内置工具共 9 个：`bash`、`bash_background`、`wait`、`context_insert`、`read`、`write`、`edit`、`grep`、`glob`）
- [包管理器](docs/packages.md)：源、依赖、命令行与应用内接口
