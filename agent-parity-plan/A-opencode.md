# A opencode 的聊天界面

12 项 · 规模中 · 前后端都有 · 建议排在第 0 段之后

位置简写：**聊天** = `app/tern-acpchat/src/`，**协议** = `lib/acp/src/`，**Tern** = `app/tern/src/`。

## 现状

- 内置 agent 只有 Claude Code、Codex、GitHub Copilot、Antigravity、Mistral Vibe（协议 `catalog.rs:139`），没有 opencode。
- 在 Tern 里输入 `opencode`，打开的是它自己的终端界面。
- 想用 Tern 的聊天，只能在设置里手动加一个自定义 agent（`opencode acp`），没有图标，也不接管命令行。
- 手动加上以后还有一个明显的问题：**子代理说的话会混进主会话**，看起来像主代理自己的回复（见 A.5）。

## 调研确认的事实

来源：opencode 2.4.0 的源码（仓库是 `anomalyco/opencode`）、它的接口文档、本机握手。没有发过真实提问。完整记录在 `agent-interface-research/opencode.md`。

- **握手自报**：会话的载入、列表、恢复、分叉、关闭、删除；附加目录；图片；内嵌文件；http 的 MCP 服务器（不支持 sse）；中途插话；终端登录。
- **运行方式**：`opencode acp` 每次起一个私有服务，Tern 连不上它。它的会话数据在一个数据库里，按你的决定 Tern 不去读。模型目录用 `opencode api` 查。
- **模式和模型**：只有三个配置项 `model`、`effort`、`mode`。没有单独的「模式」字段，也没有旧格式的模型列表。
- **一次只能有一个提问**：第二个会报错。回合进行中要用插话。
- **回合之外也会来更新**：子代理或后台命令结束会唤醒会话，这时没有正在进行的提问。
- **关闭一个没发过提问的新会话会把它删掉**。

## 要做的

| # | 要做什么 | 位置 |
| --- | --- | --- |
| A.1 | 登记成内置 agent：输入 `opencode` 打开 Tern 的聊天；新建块菜单、`#opencode`、`tern agents start opencode`、设置里都有它 | 协议 `catalog.rs` |
| A.2 | 图标、名称、更新说明来源 | 图标已有 `app/tern-icons/svg/tile-opencode.svg` |
| A.3 | 命令行参数的对应，见下表 | Tern `acp/typed/grammar.rs:23` |
| A.4 | 登录：终端里跑 `opencode auth login` | 聊天 `overlays/auth.rs` |
| A.5 | 子代理：声明 `opencode/child-session-updates`，子会话的内容单独走，做成卡片，不再混进主会话。子代理发来的审批和提问标明是谁问的 | 协议 `ext.rs`；聊天 `transcript/subagents.rs`、`app/agent.rs:46-77` |
| A.6 | 工具卡片：13 个工具逐个适配，见下表 | 聊天 `model.rs:746-781`、`view/tools/` |
| A.7 | 模式和模型按三个配置项来。Tern 里为它写的「旧格式模型列表」兼容对不上现在的版本，核对后删掉或留给旧版 | 聊天 `app/session.rs:872-929`；协议 `ext/legacy.rs` |
| A.8 | 回到某一轮、从某一轮分叉：协议里只能分叉整个会话，所以用「新开会话并带上之前的内容」。按消息分叉和恢复文件只在它的 HTTP 接口里，不走那条路 | 聊天 `app/rewind.rs:46-55` |
| A.9 | 用量和状态：每次提问结束发一次已用、总量、累计费用；每轮 token 在提问的返回里；重试、压缩、目标各有一个附加键，Tern 都没读 | 聊天 `transcript.rs:1203-1221` |
| A.10 | 接住回合之外的更新；回合进行中发消息改用插话 | 聊天 `app/prompts.rs`、`app/events.rs` |
| A.11 | 定最低支持版本。Tern 现有的 opencode 测试是按 2.6.6 写的；本机的 2.4.0 少几样东西（目录不对时的提示、子会话在列表里的标记、改名通知） | 聊天 `app/session.rs:453-480` |
| A.12 | 用真的 opencode 走一遍 | 见 `7-real-agent-checks.md` |

## 工具卡片（A.6）

标题只有命令那一个是命令本身，其余都只是工具名，所以卡片标题要 Tern 自己从输入拼。旧会话里可能还有旧名字：`bash`、`task`、`apply_patch`。

| 工具 | 输入 | 画成什么 |
| --- | --- | --- |
| `shell` | 命令、目录、超时、是否后台 | 命令卡片。转到后台的会带任务 id 和进程号 |
| `read` | 路径、起始行、行数 | 读文件。它也用来列目录 |
| `edit` | 路径、旧文本、新文本 | 改文件。结果里有每个文件的补丁和增删行数 |
| `write` | 路径、内容 | 写文件 |
| `patch` | 补丁文本 | 改文件 |
| `grep` | 模式、路径、文件过滤 | 搜索。结果里有匹配数 |
| `glob` | 模式、路径 | 找文件 |
| `webfetch` | 网址、格式 | 抓网页 |
| `websearch` | 查询词 | 搜索。每条结果有标题、链接、发布时间、正文 |
| `todowrite` | 待办列表 | 待办。它不发协议里的「计划」 |
| `subagent` | agent、说明、任务、模型 | 任务卡片。调用立刻返回，带子会话 id |
| `question` | 问题列表 | 实际以表单请求到达，走现有的提问面板 |
| `skill` | 技能 id | 技能 |

## 命令行（A.3）

| 输入 | 在 Tern 的聊天里 |
| --- | --- |
| `opencode`、`opencode <目录>` | 在该目录新开会话 |
| `--continue` | 该目录最近的一个顶层会话（要跳过子会话） |
| `--session <id>` | 载入这个会话；不存在就新开 |
| `--prompt <文字>` | 作为第一条消息发出 |
| `--auto` | 每次审批自动选「允许一次」 |
| `run`、`serve`、`auth`、`models`、`session`、`mcp`、`upgrade` 等子命令，以及 `--help`、`--version` | 照原样运行，不进聊天 |

## 动手前先确认

- **最低版本**：定在 2.5 还是兼容 2.4，取决于你常用的是哪个版本。
- **工具卡片的数据**：上表来自源码，实现前抓一轮真实对话核对。
