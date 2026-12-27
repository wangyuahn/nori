# 工具

九个内置工具，都是普通的 `Tool`，注册在最低优先级（`BUILTIN_PRIORITY`）。插件用同名工具、优先级更高，就能整个替换掉。

相对路径都相对会话的工作目录；绝对路径原样使用。遍历目录时跳过 `.git`、`node_modules`、`target`。

## bash

`bash -lc` 在工作目录里执行，合并 stdout 和 stderr。

| 参数 | 说明 |
| --- | --- |
| `command`（必填） | 要执行的命令 |
| `timeout_s` | 秒，默认 120，范围 1 到 86400 |
| `description` | 给用户看的简短说明 |

- 超时或取消时杀掉整个进程组。
- 输出边产生边作为 `ToolOutput` 事件发出。
- 结果末尾附上 `[exit N, Xs]`。
- 完整输出存到会话目录的 `log/outputs/<call_id>.txt`；给模型的是截断版，截断处注明完整输出的路径。

## bash_background

在后台独立启动命令并立即返回 `task_id`，不受 `bash` 的 `timeout_s` 限制、不随当前回合结束被杀。它在右侧「活动」页作为带「命令」标签的活动显示，结束后自动从活动列表移除（会话活动不会移除）。

| 参数 | 说明 |
| --- | --- |
| `command`（必填） | 要在后台执行的命令 |
| `description` | 显示在活动卡片上的简短说明 |

返回 `{ task_id, pid, status: "running", output_path }`。命令的 stdout/stderr 实时写入 `log/background/<task_id>.log`（权限 `0600`），并通过 bridge `/api/background` 接口向界面推送实时输出和退出状态。

## wait

等待 `bash_background` 启动的后台命令真实退出，一退出立即返回 `exit_code` 和 `output_tail`。

| 参数 | 说明 |
| --- | --- |
| `task_id`（必填） | `bash_background` 返回的任务 ID |
| `timeout_s` | 本次调用最多等待多少秒（默认 30，范围 1 到 1700）；**只是本次等待窗口，到点只返回 `status: "running"`，绝不会停止或中断后台命令**，需要可再次调用 |
| `tail_chars` | 完成时返回的输出尾部最大字符数（默认 8000） |

## read

| 参数 | 说明 |
| --- | --- |
| `path`（必填） | 文件（文本文件或图片文件） |
| `offset` | 起始行，从 1 开始，默认 1（仅文本） |
| `limit` | 最多行数，默认 2000（仅文本） |
| `context_reason` | 一句话说明把图片放入上下文的目的（1–120 字）；**读取图片时必填**，纯文本读取不需要 |

- **文本文件**：返回带行号的文本（单行超过 2000 字符截断），行为和以前一致。
- **图片文件（PNG / JPEG / GIF / WebP，按文件头或扩展名识别）**：按**当前所选模型的输入模态**处理——
  - 模型输入模态包含 `image`（来自服务商 `catalog` 的 `modalities.input`，或环境变量 `NORI_INPUT_MODALITIES`）：把图片复制进 `<会话目录>/attachments/<uuid>-<文件名>`，并在工具结果后紧跟一个 `role=user`、带 `attachments`（`path` 为相对会话目录的 `attachments/...`、`id` 为文件名、`mime_type`/`size` 齐全）的上下文条目；从下一次模型调用起，模型会收到真正的图像数据（`image_url` / `input_image` / Anthropic `image` 块），界面也显示图片缩略图。必须传 `context_reason`（核心对任何 `result.insert` 都会校验它），漏传返回可重试的工具错误、图片不会进入上下文。同一轮里即使并行调用多个 `read`，所有 `role=tool` 结果也始终连续排列，图片条目统一排在整批 `tool` 结果之后，不会触发 DeepSeek/OpenAI 的工具配对 400。
  - 模型输入模态已知但不含 `image`（服务商或 models.dev 明确给出输入列表且不含 `image`）：直接返回明确的工具失败说明当前模型不支持图片输入，建议改用脚本/OCR 或换模型；**绝不会把二进制图片转成乱码文本返回**。
  - 服务商未确认模态元数据（`None` 或空确认列表）：乐观附加并在工具说明里提示「模态未确认，若接口拒绝需换模型」——不再逼用户手动勾选，交给上游 API 给权威结论。环境变量 `NORI_INPUT_MODALITIES="text,image"` 可为环境变量配置的 OpenAI 兼容接口显式声明。
  - 音频和视频不由 `read` 直接附加：音频提示转写文本，视频提示用 ffmpeg 等抽关键帧图片后再 `read` 图片（各聊天协议对本地视频/音频输入限制不同）。
- 附加的图片在后续每次模型调用中都会随上下文重发（每张约 1–2k tokens）；模型提示词里已说明不要反复重读同一张图，看完应从上下文文件移除或 consolidate。

## write

| 参数 | 说明 |
| --- | --- |
| `path`（必填） | 文件 |
| `content`（必填） | 完整内容 |

创建缺失的父目录，文件已存在则替换。

## edit

| 参数 | 说明 |
| --- | --- |
| `path`（必填） | 文件 |
| `old_string`（必填） | 要替换的原文，含缩进 |
| `new_string`（必填） | 替换成什么 |
| `replace_all` | 替换所有出现处，默认 `false` |

`old_string` 不唯一且没有 `replace_all` 时失败，不会改文件。

## grep

| 参数 | 说明 |
| --- | --- |
| `pattern`（必填） | 正则表达式 |
| `path` | 文件或目录，默认工作目录 |
| `include` | 只搜匹配这个 glob 的文件，例如 `*.rs` |
| `case_insensitive` | 忽略大小写，默认 `false` |
| `output_mode` | `files_with_matches`（默认）、`content`、`count` |
| `max_results` | 最多结果数，默认 200 |

## glob

| 参数 | 说明 |
| --- | --- |
| `pattern`（必填） | glob 模式，匹配相对搜索根目录的路径 |
| `path` | 搜索目录，默认工作目录 |
| `max_results` | 最多文件数，默认 500 |

按路径排序返回。

## context_insert

模型往自己的上下文里插入条目。它是内部工具：插件和界面插入上下文走的是同一条路径（见 [上下文](context.md#插入)）。

| 参数 | 说明 |
| --- | --- |
| `items`（必填） | 至少一个条目：`{"role": "user" \| "assistant" \| "system", "content": "…", "paths": ["图片路径", …]}`，`role` 默认 `user` |
| `name` | 这几条是什么，几个词；界面的「上下文注入」按它显示 |
| `context_reason`（必填） | 一句话说明修改目的，最多 120 字。`write`、`edit`、`bash` 修改自己的上下文文件时也需要传入 |

- 条目紧跟在这个工具结果之后进上下文，从下一次模型调用起发给模型。
- 纯文本条目：`content` 不能为空，`role` 只能是 `user`、`assistant`、`system`。
- 图片附件条目（`items[].paths`，每项 1–8 张本地图片，工作目录相对路径或绝对路径）：`role` 必须为 `user`（图片附件只放在 user 条目上以保证 OpenAI/Responses/Anthropic 协议接受），`content` 可省略（自动生成图片说明）；同样按当前模型 `image` 输入模态校验并物化到会话 `attachments/` 目录，整批验证通过后才写入。
- 模型也可以直接编辑 `transcript.json` 自己添加 `role: "user"` 的文本条目（带 `context_reason`、保留工具调用配对和 `sender` 字段）；附件路径 `path` 在核心发请求前的内存副本里被解析成 `data_url`（不改落盘文件），若已知模型输入模态不含该附件模态会在请求前被核心明确拦下。
- 要删掉或重写大量上下文，改上下文文件，不要用这个工具。

## 失败

工具失败时返回 `ToolResult { is_error: true }`，回合继续，模型看到失败原因。只有取消会中断回合。
