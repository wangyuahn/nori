# 包管理器

`nori-pkg` 管理插件包：清单、源、依赖解析、安装、更新、移除，以及发现文件变化。它被两处使用：应用内部（插件页和 HTTP 接口）和终端里的 `nori pkg`。两者操作同一份数据，运行中的应用会看到终端里的改动。

## 目录

根目录是 `NORI_HOME`（默认 `~/.nori`）：

```
config.json                 源列表
lock.json                   已安装的包、来源、校验和、谁是被明确要求的
index/<源名>.json            源索引的缓存
packages/<id>/<version>/     从源或本地安装的包
links/<id>                   链接的包（指向原目录）
sessions/<id>/               会话（属于核心，不属于包管理器）
```

## 源

一个源就是一个 `index.json`，可以是 `http(s)` 地址，也可以是本地文件或目录（目录取其中的 `index.json`）。

```json
{
  "packages": {
    "guard": {
      "description": "…",
      "versions": {
        "0.1.0": {
          "archive": "dist/guard-0.1.0.tar.gz",
          "sha256": "36a3474d…",
          "dependencies": {}
        }
      }
    }
  }
}
```

`archive` 是绝对地址，或相对索引文件的路径。`sha256` 给出时，下载后会核对，不一致就拒绝安装。多个源合并使用，同一个包的同一个版本以先加入的源为准。

## 依赖

- 依赖写在 `plugin.toml` 的 `[dependencies]` 里（包对包），也写在索引里（源对包的说明）。
- 解析时每个包选一个版本，优先选最新的满足要求的版本；选不出来就回溯，20,000 步内找不到解就报错。
- 版本要求是 semver：裸版本号按 `^` 处理（`1.0.0` 即 `^1.0.0`），`=1.0.0` 是精确，`*` 是任意。
- 安装、启用时，进程插件按依赖顺序启动：被依赖的先启动。
- 移除一个包时，只有它需要的依赖一起移除。
- `lock.json` 记着哪些包是用户明确要求的，哪些只是依赖。
- 从本地目录、压缩包安装或 `link` 的包，自己被固定在本地这个版本，它的依赖照常从源里解析并安装。`link` 时依赖解析不了就不建立链接。

## 命令行

```
nori pkg init                          创建包目录
nori pkg registry list                 列出源
nori pkg registry add NAME URL         添加源
nori pkg registry remove NAME
nori pkg search [QUERY]                在源里搜索
nori pkg info ID                       已装版本和可用版本
nori pkg install SPEC...               安装
nori pkg remove ID                     移除，连同只为它装的依赖
nori pkg update [ID...]                更新到要求允许的最新版本
nori pkg list                          已安装的包
nori pkg enable ID | disable ID
nori pkg link DIR                      把一个目录当包用，不复制
nori pkg verify                        检查磁盘和 lock.json 是否一致
```

安装的 SPEC：

| 写法 | 含义 |
| --- | --- |
| `guard` | 源里的 `guard`，任意版本 |
| `guard@^0.2` | 源里的 `guard`，满足要求 |
| `path:./dir`、`./dir`、含 `/` 的路径 | 本地目录（复制进 `packages/`） |
| `file:./pkg.tar.gz` | 本地压缩包 |

压缩包里的 `plugin.toml` 在根目录，或在唯一的子目录里。带 `..` 或绝对路径的条目会被拒绝。

## 应用内

`nori serve` 在 `127.0.0.1:8787` 上提供：

| 方法和路径 | 作用 |
| --- | --- |
| `GET /api/plugins` | 已安装的包，含是否启用、进程是否在运行、界面模块地址、错误 |
| `GET /api/plugins/{id}` | 一个包的已装版本和可用版本 |
| `POST /api/plugins/install` | `{"specs":[…]}` |
| `POST /api/plugins/update` | `{"ids":[…]}`，空表示全部 |
| `DELETE /api/plugins/{id}` | 移除 |
| `POST /api/plugins/{id}/enable` | `{"enabled":true|false}` |
| `GET /api/plugins/search?q=` | 搜索 |
| `GET / POST /api/plugins/registries` | 列出、添加源 |
| `DELETE /api/plugins/registries/{name}` | 移除源 |
| `POST /api/plugins/link` | `{"path":"…"}` |
| `GET /api/events` | SSE：包有变化时推送 |
| `GET /pkg/…`、`GET /links/…` | 包里的文件（界面模块从这里加载） |

## 随包分发的默认插件

桌面版和设置了 `NORI_BUNDLED_PLUGINS` 的服务会把随包内置的默认插件（Manager、providers、search、mcp、changes、Markdown）复制安装到包仓库里：

- 首次启动安装缺失的默认插件并记录到 `bundled-seeded.json`；用户预先 `link` 的同名插件不会被覆盖。
- 应用升级到带新版内置插件的安装包时，凡是**当初由内置种子自动安装、且仍是本地复制来源**的插件，若包内文件与安装包里的新版本不同（忽略 `__pycache__` / `.pyc` 等运行缓存）会自动刷新为新副本；比较的是文件内容而不只是 `version`，因此同一 `plugin.toml` 版本号的内置修复也能送达。
- 用户自己做的 `link`、从 registry 安装或手动指定的自定义本地目录不会被刷新；用户手动停用的插件刷新后仍保持停用；用户卸载过的内置插件不会被重新装回。

## 热加载

应用每 1.5 秒检查一次：

- 已安装包的文件变了（链接的包，或直接改了 `packages/` 里的文件）：停止并替换对应插件进程，从当前包目录启动新进程并原子替换注册表条目；界面插件重新加载。链接目录下任何文件（包括测试文件）变化都会触发指纹变化，因此调试身份插件时不应在它回合运行途中保存包内文件。
- **身份插件回合内热重载容错**：`PluginHost` 先注销旧插件、新进程 `describe` 完成后再原子注册工具和 profile，中间存在短暂 profile 空窗。核心的正在运行回合遇到自己的 profile 暂时不在注册表时，会每 150ms 重试、最多等待 20 秒（用户取消可立即中断），而不是直接报 `profile ... is unavailable` 终止整轮；每轮模型调用前还会从当前注册表重新拉取 `hooks`，避免继续使用旧进程的钩子（否则旧 `before_tool` 钩子报错会按规则拦截后续所有工具调用）。新进程原子注册完成后，profile 与新工具同时可用，回合继续跑完。
- `lock.json` 变了（终端里安装、移除、启用、停用）：运行中的进程插件和已加载的界面插件调整为和磁盘一致。

依赖先启动；启动失败的插件不影响其他插件，错误显示在插件页。

开发时用 `nori pkg link ./my-plugin`：包目录不动，改完保存即可生效。

## 自己建一个源

```sh
node examples/registry/build.mjs          # 打包 examples/plugins/*，写出 index.json
nori pkg registry add examples examples/registry
nori pkg install hello-ui
```
