# Nori（Rust 重写版）

新 Nori 的核心：一个回合循环、一份可以直接编辑的上下文文件、七个基础工具、可热加载的插件，以及一个带依赖解析的插件包管理器。活动就是会话，在右侧统一搜索和切换。设置和插件管理在浮窗中打开。

这个目录是独立工程，不依赖也不改动旧的 `nori-code`。

## 现在有什么

| 部分 | 位置 | 作用 |
| --- | --- | --- |
| `nori-core` | `crates/nori-core` | 回合循环、上下文文件、工具、模型接口、插件与钩子、进程插件 |
| `nori-plugin` | `crates/nori-plugin` | 用 Rust 写进程插件的 SDK |
| `nori-pkg` | `crates/nori-pkg` | 插件包管理器：清单、源、依赖解析、安装/更新/移除、变更检测 |
| `nori-bridge` | `crates/nori-bridge` | 本地 HTTP/SSE 接口，把 core 和包管理器接给 UI |
| `nori-cli` | `crates/nori-cli` | `nori serve` 启动应用，`nori pkg` 在终端里管理插件 |
| `nori-ui` | `apps/nori-ui` | 界面本体 |
| 示例 | `examples/` | 两个示例插件和一个本地源 |

`plugins/` 下的 Manager、MCP、搜索、模型服务商、提示词规则和 Markdown 可以独立链接和停用。除 Markdown 外需要 Python 3.11+。Manager 启用后默认进入管理员聊天，简单改动可直接完成，复杂工作可委派给右侧的活动。右键活动可查看或修改简介。

## 运行

```sh
cargo build -p nori-cli
cd apps/nori-ui && npm install && npm run build && cd ../..

# 可选，按需链接。使用自定义 NORI_HOME 时，链接和启动须使用同一目录。
./target/debug/nori pkg link ./plugins/manager
./target/debug/nori pkg link ./plugins/providers
./target/debug/nori pkg link ./plugins/search
./target/debug/nori pkg link ./plugins/mcp

NORI_API_BASE=https://api.example.com/v1 \
NORI_API_KEY=... \
NORI_MODEL=... \
./target/debug/nori serve --static apps/nori-ui/dist
```

打开 http://127.0.0.1:8787 。数据放在 `~/.nori`（用 `NORI_HOME` 改），会话的工具在启动时的目录里运行（`--workspace`）。

启用 `providers` 后，也可以不设 `NORI_API_BASE`、`NORI_API_KEY`、`NORI_MODEL`，直接启动 `./target/debug/nori serve --static apps/nori-ui/dist`，在「设置 → 模型服务商」中添加服务商、拉取或手动添加模型。随后在「默认模型」选择 Task 和 Manager 模型。Manager 聊天框与设置双向同步，普通活动里的选择仅限该活动，工具权限和自主程度仍是全局的。详见[插件配置与全局 API](docs/runtime.md)。

核心默认以纯文本显示回复。可选的 Markdown 插件可在「插件 → 安装」里链接 `plugins/markdown/package` 的绝对路径，或在项目根目录运行。它支持 CommonMark、GitHub 的表格、任务列表、删除线、自动链接和脚注、代码高亮，以及 LaTeX 公式（`$…$`、`$$…$$`、`\[…\]`、`\(…\)`、`\begin{…}` 和单独成行的 `[…]`）。模型输出不可信，所以不开原始 HTML，图片显示为链接、点击后才加载：

```sh
./target/debug/nori pkg link ./plugins/markdown/package
```

修改插件源码后，先安装上面的 UI 构建依赖，再运行 `npm --prefix plugins/markdown ci` 和 `npm --prefix plugins/markdown run build`（后者会先把 KaTeX 的字体内联进样式）。停用插件即可切回纯文本。

试示例插件：

```sh
node examples/registry/build.mjs
nori pkg registry add examples examples/registry
nori pkg install hello-ui        # 会把依赖 guard 一起装上
```

## 桌面版

`apps/nori-desktop` 把同一个本地服务放进系统自带的 WebView（Tauri），不额外带一份浏览器内核，体积和内存占用都远小于 Electron。推送 `v*` 标签，或在 Actions 页面手动运行 `release` 工作流，会在 GitHub 的 x86_64 与 ARM64 runner 上各自构建：

| 平台 | 产物 |
| --- | --- |
| Linux | AppImage、deb、rpm（x86_64、aarch64） |
| macOS | dmg（Apple Silicon、Intel） |
| Windows | NSIS 安装包 exe、MSI（x86_64、ARM64） |

标签触发时，所有产物会汇总成一个发布。发布说明取自 `docs/releases/<标签>.md`，没有这个文件时由 GitHub 自动生成。安装包未签名：macOS 首次打开要右键「打开」，Windows 会弹出 SmartScreen 提示。

桌面窗口不带系统标题栏：最小化、最大化和关闭按钮在应用顶栏的右侧，拖动顶栏的空白处可以移动窗口。新建活动时点击顶栏的目录可以选择项目目录（桌面版打开系统的文件夹选择框，浏览器里弹出目录浏览窗口，路径栏里也可以直接输入绝对路径）。桌面版与 `nori serve` 共用数据目录（`~/.nori` 或 `NORI_HOME`）。窗口没有工作目录，所以会话的工具默认在用户主目录里运行，可用 `NORI_WORKSPACE` 指定。Python 插件仍需系统里有 Python 3.11+。

本地构建需要 Tauri 的[系统依赖](https://v2.tauri.app/start/prerequisites/)：先在 `apps/nori-ui` 里运行 `npm ci && npm run build`，再在 `apps/nori-desktop` 里运行 `npx @tauri-apps/cli@2 build`。

## 提示词规则

`plugins/prompts` 把自定义提示词和触发规则写成代码：提示词先进列表（唯一名字，id 为 `rules.<名字>`），规则是 `rules.py` 里的 `if` 和事件处理，触发时用 `inject(提示词, to=谁)` 注入上下文。默认规则是上下文占用达到 80% 时要求模型整理上下文。可用的函数见 `plugins/prompts/sdk.py`，改完 `rules.py` 后插件自动重载。

```python
from sdk import *

style = prompt('style', '回答用中文；代码里的注释用英文。')      # 所有普通活动的系统提示词都带上它

testing = prompt('testing', '改完代码后运行相关测试，把结果贴出来。', to='none')

@on('turn_started')
def _(event, session):
    if '测试' in event.text:
        inject(testing, to='self')                              # 只注入当前会话
```

输入框工具栏里显示当前会话的上下文占用；80% 变黄，95% 变红。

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

- [核心 API](docs/core-api.md)：Rust 侧的接口和所有可以替换的地方
- [上下文](docs/context.md)：上下文文件的格式、编辑何时生效、日志和恢复
- [错误处理](docs/errors.md)：每一层的失败怎么恢复、怎么报告
- [工具](docs/tools.md)：七个内置工具
- [插件 API](docs/plugin-api.md)：界面插件、进程插件协议、`plugin.toml`
- [包管理器](docs/packages.md)：源、依赖、命令行、应用内接口、热加载
