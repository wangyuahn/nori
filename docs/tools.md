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
| `path`（必填） | 文件 |
| `offset` | 起始行，从 1 开始，默认 1 |
| `limit` | 最多行数，默认 2000 |

返回带行号的文本。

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
| `items`（必填） | 至少一个条目：`{"role": "user" \| "assistant" \| "system", "content": "…"}`，`role` 默认 `user` |
| `name` | 这几条是什么，几个词；界面的「上下文注入」按它显示 |
| `context_reason`（必填） | 一句话说明修改目的，最多 120 字。`write`、`edit`、`bash` 修改自己的上下文文件时也需要传入 |

- 条目紧跟在这个工具结果之后进上下文，从下一次模型调用起原样发给模型。
- `content` 不能为空，`role` 只能是 `user`、`assistant`、`system`；不对就失败，不插任何东西。
- 要删掉或重写大量上下文，改上下文文件，不要用这个工具。

## 失败

工具失败时返回 `ToolResult { is_error: true }`，回合继续，模型看到失败原因。只有取消会中断回合。
