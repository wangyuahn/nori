# 上下文

上下文就是一个文件。发给模型的条目原样存在 `transcript.json` 里，每一轮结束后重写。任何人都可以在两次模型调用之间改它：模型自己用工具改，用户在界面右侧的面板里改，插件用代码改。下一次调用之前，核心发现文件变了，就采用改过的版本。

## 目录

一个会话一个目录，在 `<root>/sessions/<id>/`：

```
transcript.json                 上下文：发给模型的全部条目
meta.json                       会话标题、工作目录、状态
.state/transcript.last_good.json  最近一次被供应商接受的上下文
.state/transcript.core_sha       核心最近一次写入上下文的哈希（用来区分核心写入和直接改文件）
log/journal.jsonl               只追加的日志：发生过的一切
log/outputs/<call_id>.txt       工具的完整输出（给模型的是截断版）
```

会话目录里由核心写出的文件（`transcript.json`、`meta.json`、`.state/` 下的文件、`journal.jsonl`、`log/outputs/*.txt`、`log/broken/*.json`）在 Unix 上权限一律是 `0600`（仅当前用户可读写），已存在的 `0644` 旧文件也会在下一次写入时被收紧到 `0600`。

`journal.jsonl` 是只追加的审计日志，**不记录 reasoning（思考链）字段**：它只记录用户消息正文、助手回复正文和工具调用参数。`consolidate`（整理上下文）只改写 `transcript.json`，不会删审计日志；`reasoning` 只存在 `transcript.json` 条目的 `reasoning` 字段里（不发给供应商），把它从 `transcript.json` 删掉或替换字符串后会随下次保存持久生效，但历史 `tool_call.arguments` 或消息正文里出现过的密钥仍留在 `journal.jsonl` 里。

## 格式

`{"items": [...]}`，或者直接一个数组。条目：

```json
{
  "role": "user | assistant | tool | system",
  "content": "文字",
  "tool_calls": [{ "id": "call_1", "name": "bash", "arguments": { "command": "ls" } }],
  "tool_call_id": "call_1",
  "tool_name": "bash",
  "is_error": false
}
```

- 只有 `role` 是必填的；`content` 缺省为空字符串。
- `tool_calls`、`tool_call_id`、`tool_name` 只在需要时出现。
- `is_error` 为 `false` 时不写。
- 其他字段原样保留。供应商返回的推理块、插件自己的数据都可以放在条目里，核心不会丢。

核心自己加的提示是 `role: "user"`、内容以 `[harness] ` 开头的条目，例如每轮末尾的状态行。提示带一个 `name` 字段说明来源（`round_summary`、`context_edit`、`context_revert`、`context_restored`、`tool_pairs_repaired`）。

assistant 条目可以带 `reasoning` 字段，内容是这一轮模型思考的文字。它只留在上下文文件里供界面和插件使用，不会发给供应商。

插入的条目也带 `name`，写的是谁插的：模型用 `context_insert` 工具时是它给的名字，插件用代码插入时是插件给的来源。界面的「上下文注入」按 `name` 认它们。

## 编辑何时生效

- **下一次模型调用之前**：每轮开始时检查一次。
- **每个工具结果之后**：工具可能刚改过文件，所以在写回自己的版本之前再看一次。

采用修改时：

- 核心用哈希判断文件是否变过，不会把没变的文件读一遍。
- 上一轮写文件之后才追加的条目（这一轮模型和工具的输出）接在改过的内容后面，不会丢。
- 改过的文件如果解析不了，文件保持原样，继续用之前的条目，并给模型加一条说明。
- 采用之后给模型加一条说明，告诉它上下文被改成了多少条。

## 插入

上下文除了「改」还有一条「插」的路：模型、插件和界面都走同一条内部路径，条目被追加到上下文末尾，记进日志（`context_insert`），并发出一条 `context_inserted` 事件。

- 模型：`context_insert` 工具（见 [工具](tools.md)），结果之后紧跟着它插入的条目。
- 插件：事件处理器里的 `ctx.insert_context(来源, 条目)`，在上下文一致的地方进入（当前工具结果之后、下一次模型调用之前），处理器不用管工具调用的配对。
- 界面和桥接层：`POST /api/sessions/{id}/context/insert`，回合正在跑时拒绝（`conflict`）。

插入的条目没有任何隐藏内容：它们原样进 `transcript.json`，下一次模型调用就发给供应商。

### Agent 的修改理由

Agent 调用工具改变自己的上下文时，在工具参数传入 `context_reason`，用用户的语言简述目的（单行，去除首尾空白后 1 至 120 字）。例如 `"为后续验收保留已确认的需求，移除重复日志。"`。这包括工具（含 `bash` 脚本）改写文件及工具结果携带 `insert`。

- **缺少合规理由时**：工具本身**已经执行完毕**（非上下文文件的副作用不会撤销），报错信息只替换该工具的结果；磁盘上的 `transcript.json` 被恢复为当前内存中的上下文快照（保留未落盘的尾部条目，内存与磁盘保持一致）。报错文案会明确写出“已执行、非上下文副作用未撤销、上下文文件改动已回滚”。
- **通过核心接口的修改不需要 `context_reason`**：用户手动保存、`PUT /api/sessions/{id}/context` / `Agent::write_context`、插件钩子自动注入都会被核心记录授权哈希并直接采用，不会被正在跑的工具误判回滚。回合运行中或模型报错保存前，核心也会先检查并采用外部对 `transcript.json` 的修改，避免覆盖。

成功后 `tool_finished.result.context_reason` 和历史工具条目 `context_reason` 用于在对话中显示理由，无需展开工具记录。文件改写另有 `context_edited.edit.reason`。日志中保留对应工具结果和修改记录。

## 出错时

供应商返回 400 或 422（请求被拒绝）且上下文里有未确认的修改时，核心把上下文恢复成 `.state/transcript.last_good.json`，加一条说明，然后重试这一轮。模型因此知道它改坏了什么。

一次调用被接受后，`.state/transcript.last_good.json` 更新为当时的内容。

上下文文件自己读不懂（不是合法 JSON）时：

- 有上一次被接受的版本：用它继续，坏的原文存到 `log/broken/`，给模型一条说明（`context_restored`）。文件留在原处，下一次保存才覆盖它。
- 没有：这一轮以明确的错误失败。

## 工具调用配对

供应商要求每个工具调用都有结果、每个结果都有调用。核心保证这一点：

- 一轮开始时修补：有调用没结果的补一条失败结果，有结果没调用的删掉，并加一条说明。
- 回合被取消时，没结果的调用按所处阶段分别补结果，并记一条 `turn_cancelled` 日志：
  - 取消时正在执行的工具：结果明确说明“工具已在运行中被取消，可能已产生部分副作用，重试前先检查状态”；
  - 尚未开始执行的工具：结果明确说明“在开始前被取消、未执行，没有产生该工具的副作用”。

## 日志

`log/journal.jsonl` 每行一个 JSON：`at_ms`、`kind` 和该种类的数据。它记录发生过的一切，包括后来被从上下文里删掉的内容。界面用它显示每一轮的耗时。

| kind | 数据 |
| --- | --- |
| `user` | `text` |
| `assistant` | `text` |
| `tool_call` | `tool`, `id`, `arguments` |
| `tool_result` | `tool`, `id`, `is_error`, `chars` |
| `turn_finished` | `duration_ms`, `result`（`outcome` 或 `error`） |
| `context_edit` | `edit`（`when`, `items_before`, `items_after`, `kept_tail`, `reason?`） |
| `context_edit_rejected` | `when`, `error`；工具后检查时另带 `tool`, `tool_executed`, `context_file_restored` |
| `turn_cancelled` | `interrupted_tool`（取消时正在跑的工具 id 或 null）, `not_started_tool_ids` |
| `context_revert` | `error` |
| `context_restored` | `error` |
| `context_write` | `items` |
| `context_insert` | `source`、`items`（条目数） |
| `context_insert_failed` | `error`（回合之外的插入失败） |
| `tool_pairs_repaired` | `added`, `removed` |
| `hook_failed` | `hook`, `error` |

## 用代码读写

```rust
let raw = agent.read_context(&id).await?;              // Option<Vec<u8>>，文件原样
agent.write_context(&id, &items).await?;                // 整体替换；下一轮按编辑处理
let path = agent.context_path(&id);                     // 文件路径，给工具或提示词用
```

`PUT /api/sessions/{id}/context` 保存成功后会向该会话的事件流广播 `context_edited`（`edit.reason` 为空、`edit.when` 为 `context saved via API`），界面会话视图和上下文面板会立即刷新，无需切换会话。上下文编辑器加载完成后默认滚动到文件末尾。

`parse_transcript` / `serialize_transcript` 是公开的格式函数。`ContextFile` 是循环内部用的视图：`open`、`items`、`push`、`save(good)`、`reload_if_edited`、`restore_last_good`、`repair_tool_pairs`、`open_tool_calls`。
