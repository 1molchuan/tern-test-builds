# 上游同步记录

每天 8:00 同步 `upstream`（`stencil-hq/tern`）的 `main` 到本仓库的 `main`。最新记录写在最上面。

## 规则

- 有冲突或两边各做了同一功能时：对比功能，吸收两边长处，缺的补上；设计上有分歧时以我们的分支为准，上游的调用方和测试适配过来，并记在本文件和 merge commit 里。
- 不动工作区里未提交的改动：在单独的 `git worktree` 里从 `main` 开分支做 merge，完成后 fast-forward `main`。不 force push，不改写 `main`，不向上游提 PR 或 issue。
- 只在本地合并，未经要求不 push。
- 合并后的测试结果和合并前的 `main` 对比（本机合并前就有失败的用例，见 `CLAUDE.md`）。
- 上游没有新提交时也记一行。

## 记录

### 2027-01-01 合并上游到 `f7fd42bef`（156 个提交）

都是 1.0.8 之后的提交，上游没有发新版本。4 个冲突文件，另有 3 处不报冲突但会出问题。随下一个版本发布。

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 聊天里哪些消息算提问（`tern-surface` 的 `view/blocks.rs`） | 保留我们的判断（后台通知和隐藏消息不算），接到上游新抽出的 `restamp_block` 和尾部追加的快速路径上 | 长聊天里追加内容不再重新扫描全部消息 |
| 搜索标记的画法（`lib/term/src/screen.rs`） | 标记仍来自我们的 `Shown::marks`，能标出被折行切开的词；拼文字段用上游的新写法 | 终端输出更省 CPU |
| 长命令里滚动到才画的行（`tern-surface` 的 `kinds/shell.rs`） | 内容仍由调用方传入，我们自己读出步骤的命令也走这里 | 超过 32 行后选中的文字和缩进不再丢 |
| `CHANGELOG.md` | 双方都保留，去掉上游关于 `/resume` 的一条，我们的聊天有自己的做法 | 上游未发布的说明 |

不报冲突，但直接合并会出问题，都在我们聊天的 `/git` 页（`tern-acpchat` 的 `app/git.rs`）：

- **写到一半的提交说明会被覆盖**：上游在合并进行中时自动把合并说明填进空的提交框，而我们的页面只在提交时才把文字交给仓库对象，所以它总以为是空的。现在随时交过去。
- **签名或密码失败时没有任何提示**：上游把这类失败改成弹框要密码，不再报错，我们的页面没有这个框。新增 `RepoSession::refuse_auth_prompt`，照普通失败显示 git 的原话。
- 按行暂存和丢弃改用上游的 `DiffRow::pick`，文件在页面背后变了就拒绝，不会动错行。

顺带补充：上游新加的“提交说明要求”（设置 › Git）只对 omp 生效，我们的 `/git` 让 agent 写提交说明时也带上它，所有 agent 都适用。

行为变化（来自上游）：Git 视图大幅扩充（交互式变基、冲突解决、逐行追溯、图谱筛选等）；拉取、切换分支、合并和变基前会自动存起未提交的改动，做完放回，默认开，可在设置 › Git 关掉；⌘/（Ctrl+Alt+/）列出全部快捷键；账号头像回到标签栏左侧，排在我们的 Agents 按钮后面；窗口先显示，更新检查等服务随后再启动。协议级别跟随上游到 114，和我们自己的级别没有撞号。从 GitHub 拉取请求起草的提示，所有 agent 的聊天都能收到；Git 视图里的 AI 功能（写说明、解释、解决冲突）仍只用 omp。

验证：

- Mac 全工作区 clippy，Windows、Linux、网页版和播放器编译检查，格式、lint、文档测试通过。
- 19165 个测试，8 个失败。5 个和上次一样（3 个中继测试、`phone_renames…`、`agents_wait_reads…`）。`agents_settings_load…` 是满负载时的计时失败，单独跑 5 次都通过。
- `a_chat_in_a_tmux_pane…` 栈溢出：一个测试里放了三个完整程序，超出测试线程的 2 MB。已拆成三个测试。真实程序的主线程有 8 MB。
- 一个绘制测试以 SIGBUS 退出，崩在系统的 Metal 着色器缓存里。12 月 31 日合并前也出现过同样的崩溃。同时跑大量图形测试时，合并后 12 轮里有 2 轮出现，合并前 12 轮没有；换成全新缓存各跑 20 遍，两边都没有。没有确定它是否因这次合并更常出现，以后再遇到时留意。
- 1159 个场景用上游、合并前和合并后的程序各渲染一遍（5160 张）。去掉标签栏后，3884 张和上游相同，748 张的差异和合并前一样，其余 528 张按场景归类，看了差异大的 33 个场景：都是我们的 Agents 入口、我们的待处理卡片，或者截图时机。15 个场景跑不完，在上游也一样。
- 没有用真实的 agent、远程主机、手机、Windows 或 Linux 试过。

### 2027-01-01 合入本地分支，准备 `1.0.7-orch.3`

不是上游同步。合入 `video-pacing`（视频按时出帧、循环不断；agent 不认得旧会话时开新会话）、`feat/virtual-display`（Linux 无人登录时的虚拟桌面、唤醒 Mac 的显示器）和 GitHub 上 `main` 的 macOS 签名证书。`feat/gull` 不合并。

| 冲突 | 处理 |
| --- | --- |
| 视频放到结尾后重来（`lib/av` 的 `video/portable.rs`） | 上游对 MP4 从同一个读取源重新探测，分支对 Matroska 重新打开文件。合成上游那一种，两种格式共用；上游“连续跳转只执行最新一个”接到分支的新循环上 |
| 阻止休眠（`lib/platform` 的 `mac/system.rs`） | 上游已移到 `stencil_os::sleep`，去掉分支的 `mac/power.rs`，点亮显示器也放进那里 |
| `CHANGELOG.md`、`blocks.md` | 双方都保留，AV1 循环的两条合成一条 |

验证：Mac 全工作区 clippy，Windows、Linux、网页版和播放器编译检查，格式、lint、文档测试通过。18817 个测试，6 个失败：5 个是下一条里列出的那些；`agents_settings_load…` 是满负载时的计时失败，单独重跑 5 次都通过。没有在真实的 Linux 服务器、Windows 或休眠的 Mac 上试过合并后的程序。

### 2026-12-31 夜 合并上游到 `b112319b5`（1506 个提交，含 Tern 1.0.8）

上游今天一天合入了 337 个 PR，中午发布了 1.0.8。130 个冲突文件。随 `1.0.7-orch.3` 发布。

聊天：

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 回退、分支时怎么切会话（`lib/acp` 的 `catalog.rs`、`ext.rs`，`tern-acpchat` 的 `transcript.rs`） | 用上游的 `ext::Cut` 和会话游标，去掉我们的 `MessageCut`、`message_cut`、`fork_turn_meta`。任意处回退、撤销、分支到新窗格、交接都接在它上面 | 切点更细，回退后工具结果和附件还在；agent 切不了时，新会话带上工具调用和附件 |
| OpenCode 内置（两边各做了一份） | 留我们的（子智能体、权限、会话、登录都全）。`opencode 目录名` 只在真有这个文件夹时才当文件夹，否则交给 CLI，因为它可能是新版的子命令 | `-p`；会话在别的文件夹打不开时开新会话并说明原会话在哪；`session_folder`、`child_session` |
| Pi 内置（上游新增） | 收下。没有 Node 和 Bun 时也用我们自带的 Bun 运行 | 整个功能 |
| 旁问 `/btw`（上游只给 Antigravity，我们给所有能复制会话的 agent） | 只留我们的 | 副本沿用聊天的模型、选项和附件；Antigravity 在回合中也能问；便签有右键和长按菜单 |
| 记住聊天的模型（上游 `agy::Selection`，我们 `ledger.rs`） | 只留 `ledger.rs`，所有 agent 共用 | 迟到的确认存给原来的聊天，被拒绝时退回原值 |
| 新聊天从上次选的模型开始（#2060） | 采用上游的，写文件改走我们带锁的 `store.rs`。委派出去的聊天不受影响 | 整个功能 |
| 重开聊天的命令（`osc.rs`、`typed/grammar.rs`） | 两套上报合成一个 `reopen` | 重开后保留 `--sandbox` 等启动参数（#1649） |
| 提问框、工具调用嵌套、agent 退出后发的消息、`/clear`、`/resume` | 都留我们的，接上上游的修复 | Codex 的提问只显示一次；嵌套超过 16 层并排列出，不再崩溃；Restart 补装缺失的适配器 |
| 手机上长按消息（`tern-surface` 的 `hold.rs`） | 长按到字先选字，点 ⋯ 打开的是我们原来的消息菜单；桌面右键不变 | 手机选字 |

后台服务和远程：

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 远程连接收发（`remote/client.rs`、`remote/proto.rs`、`serve/proxy.rs`） | 合成一套：屏幕输入单独成流、流头标明类型、音频走数据报都留，控制流用上游带回执的队列，两条队列共用一份字节预算 | 插件输入断线后补发；窗格输出流出错时重连补齐 |
| 更新站地址（`service.rs`、`update.rs`、`managed.rs`、`signed.rs`） | 上游把地址和 HTTP 客户端集中到 `service.rs`，写死为 Stencil。“Tern 走自己的更新站，omp 等仍走 Stencil”的规则移到这里 | 登录也走系统代理 |
| 反馈、崩溃报告和性能报告（`report.rs`、`crash.rs`） | 我们的发行版只存不发，手机上的新入口也一样 | 手机上的报告入口 |
| 断开主机（`session/hosts.rs`、`view/prefs/hosts.rs`） | 用上游的：断开后仍保存，忘记才删除。允许该主机委派的开关跟着保存的主机走，主机没保存过就一并收回 | 取消“添加主机”不再误删已存主机 |
| 更新远程主机（`remote/{update,upgrade}.rs`） | 用上游的进度和跨窗口互斥，新旧判断用我们的 `-orch.N` 规则，主机上是别家的 Tern 时仍先问 | 两个窗口不再同时更新同一台 |
| 语言服务器（`lib/lsp/src/manager.rs`）、直连（`lib/net/src/direct.rs`） | 编辑后诊断接到上游新的绑定结构上；音频数据报分流和上游的后台猜端口都留 | 自定义语言和工作区根目录，Elixir、C#；自选 STUN 服务器，可关闭中继 |

界面：

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 子聊天标签和临时终端（`session/{tab,pane,closed,handoff}.rs`） | `kept` 和 `terminal_glimpse` 都留。只盖着临时终端的标签仍算子聊天：⌘W 只关终端，关标签回到父聊天 | 每个标签一个可收起的临时终端 |
| 主机断开后的块 | 用上游的，另加“主机已回来但不再运行它”的状态，供任务判断 | 断开后保留文字，说明原因，可重新启动 |
| 需要处理的提醒（`needs.rs`、`view/notices.rs`） | 仍只在卡片显示完整请求时提供“允许”；交给调用方 agent 处理的请求不计入 Dock 角标 | 命令等待密码时提醒 |
| 链接（`view/session_link.rs`） | 聊天、块、标签共用一套查找，复制聊天链接仍适用于所有 agent | `tern://pane/ID`、`tern://tab/ID` |
| 标签条和侧边栏（`view/{tabbar,sidebar}.rs`） | 保留 `listed_tabs`；Agents 侧栏打开时标签列不自动隐藏 | 会话颜色、标签滑动、从侧边标签新建会话 |
| 设置（`view/prefs/*`、`prefs.toml`） | 路径框同时有 `Choose…` 和上游的补全、背景预览。插件不能改 `delegating_hosts`、`agents.answer_approvals` 和 `relay` | 应用图标、会话起始文件夹、Files 排除规则、浏览器代理 |
| Files 和笔记本 | 并排传输、图片回退都留 | 多选发给 Agent、Files 靠右、HTML 页面视图、Markdown 和 PDF 评论 |

不报冲突，但直接合并会出问题：

- **Nix 包会把报告发给 Stencil**：上游的 Nix 包按正式版配置构建，却不带我们的更新站和公钥。改为只有写明提交号的打包版本才默认发送。
- **`tern agents model` 会改掉用户的默认模型**：Tern 靠把 `/model 名字` 送进聊天来换模型，会被上游当成用户自己选的。Tern 送来的 `/model`、`/effort` 现在只影响那个会话。
- **旁问副本可能被自动批准放行**：现在它要的授权和提问一律拒绝。
- **更新绕过自己的更新站**、主机上别家版本号更高的 Tern 被当作已更新：都改回我们的规则。
- agent 目录改成跟随 `TERN_CONFIG_DIR` 后，向窗口报告可用 agent 的那处还在看旧位置。
- 选中末尾的标签会让标签条弹回开头；手机的分享列表会列出收起的子聊天；主机回来但已不运行聊天时，任务一直显示离线。都已修并补了测试。
- “替换这台主机上的 Tern？”的回答可能落到后来占用同一位置的另一台主机，现在绑定到原主机。

行为变化（来自上游）：默认应用图标换成 Stencil Minimal，另有 10 个可选，我们原来的图标不在其中；断开的主机仍保存，下次启动会重连；新聊天从上次选的模型和思考强度开始；直连会多问几个公共 STUN 服务器，在中国大陆时区可能问到小米和 B 站的，设置 › Hosts › Direct connections 可以换成自己的；审批里的隐藏字符改用 `<U+202E>` 的写法。协议级别跟随上游到 113，和我们自己的级别没有撞号。

没有收：上游的 Nix 安装说明没写进更新日志，那些命令装的是 Stencil 的 Tern，要不要提供我们自己的 Nix 包以后再定。更新日志里 `/btw`、OpenCode、`/resume` 等重复的条目已合并。

待处理（不影响功能）：Pi 还没有 `/settings` 专页、`/help` 参考和模型价格；新增文案有 600 多条只有中英文，要跑 `just translate`。

当天接着修的 bug，都已在这个分支上。除了“委派报完成”，出错的代码也在上游，上游还没修，以后合并这些文件时留意：

| 修了什么 | 主要文件 |
| --- | --- |
| 审批、提问和计划一弹出就收按键，正在打字时的回车会批准没看过的命令。现在弹出 0.4 秒内不收答案，输入框里有草稿时按键仍归输入框 | `tern-acpchat` 的 `overlay.rs`、`app/input.rs`，`tern` 的 `attention.rs`、`view/surface.rs` |
| 委派的 agent 还有后台命令在跑就报完成。现在说明还剩几个命令，做完再通知一次；我们自己的协议级别升到 5 | `session/orchestration/{tasks,ledger}.rs`、`agent_snapshot.rs` |
| 后台子智能体没做完，聊天就报“已完成”，做完又报一次。`Pane::in_turn` 只看聊天自己是否在一轮中，`Pane::working` 还算上它留下的子智能体，投递消息和判断任务用前者 | `tern-acpchat` 的 `app/{wake,prompts,subagents}.rs`，`session/pane.rs` |
| `claude "…"`、`codex exec` 这类带任务的命令在后台服务重启后自己再跑一遍 | `daemon/state.rs`、`session/closed.rs` |
| 在 fish 和 PowerShell 里激活 Python 虚拟环境后，提示符无限重复 | `lib/term/shell/{fish,powershell}` |
| 网址和文件路径把后面的中文标点和文字也算进去。Markdown 的标点表挪到 `lib/i18n/src/punct.rs`，终端也用它 | `lib/term` 的 `screen/url.rs`，`lib/termview` 的 `pathlink.rs`，`view/termlinks.rs` |
| ⌘F 搜不到被折行切开的词 | `lib/term/src/screen/marks.rs`、`lib/termview/src/draw.rs` |
| ⌘P 和 Files 过滤的文件列表不更新 | `view/palette.rs`、`lib/files/src/{index,worker}.rs` |

验证：

- Mac 全工作区 clippy，Windows、Linux、网页版和播放器编译检查（C 代码用替代编译器跳过），格式、lint、文档测试通过。
- 18806 个测试，5 个失败，都不是合并带来的：3 个中继测试要求系统是英文，在没改过的上游也失败；`phone_renames…` 是已知的本机环境失败；`agents_wait_reads…` 是 0.25 秒的计时测试。
- 上游的 1155 个场景用上游、合并前的 `main` 和合并后的程序各渲染一遍（浅色、深色共 5223 张）。4505 张和上游相同，或者差异和 `main` 一样；其余 718 张按位置归类，每类看了代表，都是标签条多了 Agents 入口、上游的新菜单项和截图时机，没有发现合并弄坏的界面。
- 用假的 Claude 适配器在无界面模式里走过审批、提问、旁问、`/git` 和后台子智能体，上面修的每个 bug 都在真实程序里重放过。
- 用合并前的 `main` 起后台服务，把程序换成合并后的再执行 `tern restart`：运行中的程序不中断；整个停掉再启动，聊天会自己恢复。
- 没有用真实的 agent、远程主机、手机、Windows 或 Linux 试过。

### 2026-12-31 10:00 合并上游到 `83605ea61`（160 个提交）

都是 1.0.7 之后的提交，上游没有发新版本。25 个冲突文件，另有 4 处不报冲突但会出问题。随下一个版本发布。

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 收起停靠在输入框上方的提问（`tern-surface` 的 `view/dialog.rs`、`tern-acpchat` 的 `view/dock.rs`） | 两边做了同一功能。我们的聊天保留自己的“收起”（⌥H）：留一行，键盘回到输入框，可以直接写消息跳过提问。上游的折叠只改外观，按键仍归看不见的提问，两个都开还会出现两个按钮。对话框新增 `collapses: false`，我们的聊天用它关掉上游那个 | omp 的提问可以折叠成一行，手机上往下拖 |
| Claude 自动压缩的位置（`tern-acpchat` 的 `transcript.rs`、`lib/acp/src/ext.rs`） | 上游把仪表的满格改成压缩点；我们保留整个上下文窗口加标记的画法，和 Codex、OpenCode 一致，把 Claude 报来的阈值接到标记上 | 读取 Claude 适配器的 `autoCompact`（本机的 0.120.1 还不发这个字段） |
| 主机拒绝握手时不通知对方（`vendor/noq-proto`） | 昨天我们自己修过，今天上游移植了官方的修复（#943），改用上游的。`.patch` 重新生成，打到官方 1.4.0 源码上与 `vendor/` 逐文件一致 | 官方修复 |
| 版本比较（`daemon/remote/service.rs`） | 只留上游移到 `tern-plugins` 的那一份，我们的 `-orch.N` 先后规则建在它上面 | 远程主机和插件共用一套比较 |
| 块的字段（`session/attach.rs`、`session/pane.rs`、`daemon/script.rs`） | 我们的 `thread`（委派关系）和上游的 `no_agent` 都留 | 插件和命令行可以让命令不算作 agent |
| `acp/mod.rs`、`remote/setup.rs`、`remote/client.rs`、`plugins/cx/*`、`view/{tabbar,menus,composer}.rs`、设置文案和测试 | 两边都留；标签相关的一律只算标签条上列出的（`listed_tabs`） | 侧边标签分组和排序、端口转发、查找替换、反馈草稿 |
| `CHANGELOG.md` | `Unreleased` 共 176 条。去掉上游关于压缩仪表的一条，提问收起和反馈两条按我们的做法改写 | 上游未发布的说明 |

不报冲突，但直接合并会出问题：

- 切换到上一个 / 下一个标签：上游改成遍历所有标签，会走进我们收起来的子聊天，并让它从此留在标签条上。改回只走标签条上列出的，并补了测试。
- 插件声明的最低 Tern 版本：上游按版本号比较，`1.0.6-orch.1` 含有 1.0.6 也会被判为更旧，拒绝插件；反过来 `1.0.4-orch.1` 发布时又还没有合入 1.0.4。改为以打包时更新日志里最新的上游版本为准，五个已发布版本都核对过。
- 列出 agent 时的卡顿：上游给回复建了索引，跳过没有回复的分支，但只用在它自己的查找上。我们的列表用的是 `last_answer`，也接了上去。
- 让 agent 起草给 Tern 的反馈（默认关）：我们的发行版不发送报告，只存到日志文件夹，设置里的说明改成了这样写。

行为变化（来自上游）：插件的 `tern.fs.write` 和 `tern.fs.remove` 改为异步；手机配对后不再能用那把密钥通过 SSH 登录，以前配对的用 `tern remote doctor --host` 看怎么处理。协议级别跟随上游到 105，和我们自己的级别没有撞号。

待处理（不影响功能）：反馈用的 `tern mcp` 和我们的 `tern agents mcp` 各有一份 MCP 收发代码，为减少以后的冲突暂时都留着。

验证：Mac 全工作区 clippy，Windows、Linux、网页版和播放器编译检查（C 代码用替代编译器跳过），格式、lint、文档测试通过。17078 个测试，16 个失败，都是合并前就有的：12 个是已知的本机环境失败，3 个读到了本机真实的模型列表（换空配置目录后通过），1 个是 0.25 秒的计时测试（`agents_wait_reads…`，12-28 在干净的上游里同样失败）。用无界面模式截图看了我们的提问（浅色、深色、手机，收起和展开）、omp 的提问折叠、标签分组和排序、主机页和反馈开关，显示正常。没有用真实的远程主机试过端口转发和配对，也没有在 Windows 或手机上试过。

同日随后把 `feat/sidebar-project-hover` 上的三个提交合入 `main`：Claude Code 工作流卡片，子智能体结束后展开是空的那处修复，以及各智能体自己的设置页、速度开关和指令参考。只有 `CHANGELOG.md` 冲突，双方都保留。17177 个测试，失败的仍是上面那 16 个。`feat/gull` 暂不合并。

### 2026-12-30 08:00 合并上游到 `8f0e950ff`（110 个提交，含 Tern 1.0.7）

15 个冲突文件，另有 1 处不报冲突的功能冲突和 1 个上游自带的 bug。随下一个版本发布。

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| Bash 命令的步骤视图（`tern-surface` 的 `kinds/shell.rs`） | 保留我们从命令文本读出步骤的功能（所有 agent 可用）。上游新的按需绘制只认程序自己发来的步骤，直接合并后，超过 32 行的命令滚到后面只剩纯文字；改为两种来源共用一份行数据，并加回归测试 | 长命令按需绘制，展开、滚动和悬停不再卡顿 |
| 停靠在输入框上方的提问（`omp-panels.css`） | 我们的分标签问答、预览、隐藏后留一行、审批滚动框全部保留 | omp 的提问也改为停靠在输入框上方，不再是对话末尾的彩色卡片 |
| 标签页字段（`session/tab.rs`、`attach.rs`、`closed.rs`、`handoff.rs`、`arrangement.rs`、`daemon/script.rs`） | 两边字段都留：我们的 `kept`（用户打开的子聊天标签）和上游的 `files_width` | 每个标签页记住自己的 Files 宽度；整个标签页移到另一窗口时完整保留，`kept` 也不再丢 |
| HTTP 客户端（`lib/acp/src/registry.rs`） | 保留我们可设超时的 `http_agent_within`，底层改用上游统一的配置 | 后量子密钥交换（X25519MLKEM768） |
| 连接与 QUIC 补丁（`lib/net/src/conn.rs`、`vendor/noq-proto.patch`） | 两边补丁都留，重新生成 `.patch`，打到官方 1.4.0 源码上与 `vendor/` 逐文件一致 | 握手阶段不限速 |
| JSON 脚本连接（`daemon/server/client.rs`）、`view/prefs/hosts.rs` 与 `lib/ui` 的导入 | 字段类型用上游的，导入取两边所需 | omp 的浏览器工具发到它所在的窗口 |
| `CHANGELOG.md` | `Unreleased` 为我们的 78 条加上游未发布的 20 条，`1.0.7` 及以下用上游原文 | 1.0.7 说明 |

上游的 bug，我们自己修了：后量子加密让握手的第一个消息从一个数据报变成两个，主机拒绝连接（例如不支持所请求的协议）时不再通知对方，拨号方要干等到超时。纯上游代码在本机必现（3/3），合并前的 `main` 没有。修在 `vendor/noq-proto`：服务端在反放大限额内直接回复关闭。上游修复后可去掉。

行为变化：自托管云的 API key 要在设置 › Hosts 重新填一次；空闲休眠默认时间改为 1 小时（原来隐藏 15 分钟、可见 45 分钟）。协议级别跟随上游到 104，和我们自己的级别没有撞号。

验证：Mac 全工作区 clippy，Windows、Linux、网页版编译检查（C 代码用替代编译器跳过），格式、lint、文档测试通过。16844 个测试，16 个失败：12 个是已知的本机环境失败；3 个（`delegate_defaults` 2 个、`a_task_starts_with…`）读到了本机真实的模型列表，换空配置目录后通过；1 个（`a_wrapper_leaving_its_output_open…`）是不稳定的计时测试，首轮通过，单独重跑 6 次失败 1 次，上游没改过那个 crate。用无界面模式截图看了 omp 提问（浅色、深色、滑动卡片）和我们的分标签问答，显示正常。没有连真实的新旧版本主机试过后量子加密，也没有在 Intel Mac、Windows 或手机上试过。

同日随后把 `feat/sidebar-project-hover` 和 `feat/agent-hub` 合入 `main`：与上游改到的相同文件都自动合并，两条分支之间只有 2 处各加一行的冲突，双方都保留。`feat/gull` 按要求暂不合并。

### 2026-12-29 08:00 合并上游到 `5dfe810df`（3 个提交）

没有冲突，也没有两边重复的功能：只动了 `app/tern-player`（网页上播放 `.ompcast` 录像的播放器）和 CI 说明，我们没改过这些文件。随下一个版本发布。

- `92d18bb71`：网页播放器分段装载样式表，每约 5 毫秒让页面喘一次气，并一次申请好内存，打开时页面不再卡住。
- `5dfe810df`：`tern-player` 的 `render` 示例多了 `--frames N`（截图前跑多少帧）。
- `c64b41add`：上游 CI 镜像的更新说明，我们不用那套 CI。

验证：`tern-player` 在 Mac、Linux、Windows（后两个的 C 代码用替代编译器跳过）和网页版编译检查通过，`tern-web` 网页版检查、clippy、格式通过，2 个测试通过。示例录像用合并前后两个版本各渲染一遍（浅色、深色共 6 张），逐字节相同。没有在浏览器里实际打开播放器，也没有跑全工作区测试，因为别的代码没有变化。

### 2026-12-28 合并上游到 `67f5e3697`（`v1.0.6` 之后的 5 个重构提交）

没有冲突，不在 `1.0.6-orch.1` 里，随下一个版本发布。

- 与 omp 共用的库：CPU 渲染 SVG / PDF（`lib/raster`）、剪贴板（`lib/clipboard`）、SIXEL（`lib/sixel`）、语法加载（`lib/syntax`），字体移到 `lib/theme-geist/fonts`。
- CSS 解析从 `cssparser` 换成 `stencil-css` 自己的实现；`merman-core` 放进 `vendor/`。

验证：Mac 全工作区 clippy，Windows、Linux、网页版编译检查（C 代码用替代编译器跳过），格式、lint、文档测试通过；16665 个测试只有 15 个已知失败。1129 个主场景和开发者工具场景用合并前后两个版本各渲染一遍（浅色、深色共 5004 张）：4923 张逐像素相同，其余 81 张重跑后确认是计时数字、动画和加载先后的波动。14 个场景在本机两个版本都跑不了。

已知问题（早上合并 1.0.5 时留下，`1.0.6-orch.1` 里也有）：设置 › Hosts 在约 460px 宽的窗口里，带按钮和任务摘要的行，行末箭头会单独落到下一行。

### 2026-12-28 合并上游 `v1.0.6`，发布 `1.0.6-orch.1`

上游到标签 `v1.0.6`（`d6485d8bb`，32 个提交）。标签之后的 5 个提交（共享无界面渲染、去掉 cssparser 等重构）留给下次同步。此前已单独取了其中 3 个修复：`dda8b86f7`、`3b8270792`、`2776cbca4`。

| 冲突 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 输入框的思考等级环（`app/render.rs`、`view/dock.rs`） | 保留我们的等级名映射、手机等级菜单和 `active_mode` | 传入整个选项而不是名字：环按 id 画，提示保留 agent 自己的叫法 |
| surface 节点的挂载记录（`view/walk.rs`、`tray/hosted.rs`） | 保留我们的 `Mounted::made`（视图自建、没有对应节点的元素） | 节点记录出生版本，压缩后旧消息不再出现在折叠的工具调用之间 |
| `CHANGELOG.md` | `Unreleased` 只留我们自己的 73 条，`1.0.6` 及以下用上游原文 | 上游精简后的 1.0.6 说明 |

同日更正：

- 早上的合并让 Windows 版编译不过（`agents.rs` 的 `path_now`），上游自带的网页版和 Windows 编译错误当时也没发现，因为只在 Mac 上检查了部分 crate。以后每次合并后都要检查 Windows、Linux 和网页版。
- 手机推送注册的测试当时改成了迁就代码，实际是上游代码的 bug；已换成上游的修复并还原测试。

打包：第一次（运行 `52231950663`）两个 Mac 版链接失败，`ld64.lld: undefined symbol: __isPlatformVersionAtLeast`。原因是我们 12-27 加的 H.264 编码（`lib/screen/src/mac/video.c`）用了 `__builtin_available`，它需要 compiler-rt，而云端在 Linux 上交叉编译 Mac 版时没有这个库。`142863622` 改为判断弱符号是否为空后，第二次（运行 `52242096622`）10 个平台和网页版全部成功并发布。本机编译发现不了这个问题，以后打包前用 `nm target/debug/tern | grep -E 'isPlatformVersionAtLeast|isOSVersionAtLeast'` 检查，应当没有输出。

验证：Mac 全工作区 clippy，Windows、Linux、网页版编译检查（C 代码用替代编译器跳过），格式、lint、文档测试通过。16616 个测试，17 个失败：15 个是已知的本机环境失败，另 2 个是 `stencil-net` 的毫秒级计时测试，单独重跑 3 次和整个 crate 重跑都通过。没有截图检查界面。

### 2026-12-28 08:00 合并 `3538b41d1`

上游到 `935c3a68a`（835 个提交，含 Tern 1.0.5 的改动）。43 个冲突文件，集中在 `tern-acpchat`、hosts 设置页、softkeys 和 `CHANGELOG.md`。

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| ACP chat 的模型选择与思考等级（`overlays/picker.rs`、`picker/models.rs`、`lists.rs`、`commands.rs`） | 保留我们的 `picker/models.rs`（目录、最近使用、模型厂商标志、每个模型的等级）；删除上游新拆出的 `picker/level.rs`，把 Antigravity 的 per-model thinking levels 通过 `antigravity_models` 并进 `models.rs`；保留我们的 `moved()` 规则（同一模型不重复发送配置），改掉与之相反的测试期望 | Antigravity 各模型的等级与 `-low`/`-high`/`-xhigh` 旧后缀解析；没有等级时不显示滑杆 |
| 提交、排队与 `Action::Send`（`app/input.rs`、`app/prompts.rs`、`app/shell.rs`、`app/answers.rs`、`plans.rs`、`rewind.rs`） | 保留我们的 `send_draft`、`held`、`submit` 跳过空文本与 shell 命令路由；保留 `Action::Send` 区分外部发送与草稿转发 | 上游 `submit_draft` 对空白草稿的拒绝、`earlier_messages`、Gate 的 drains 语义 |
| Claude 自身回合与 SDK 消息（`app/events.rs`、`transcript.rs`、`lib/acp`） | 保留我们已有的 `_claude/sdkMessage` 解析与展示；同一通知里同时解析上游新增的 `ext::ClaudeMessage` | 上游 `ClaudeMessage`/`ClaudeCycle` 的回合起止、`SdkMessage` 对 task/compact/retry 的读取、`cost` 与 `Usage` 拆分 |
| usage / cost（`transcript.rs`、`app/render.rs`、`app/panels.rs`、`app/session.rs`） | 保留我们的 `outdated` 标记和 Usage 展示；修复 `charge()` 在重开会话时把历史总 cost 记到新回合的问题 | 上游的 `cost` 字段与 `Usage` 拆分；reopen 时清空 cost |
| rewind 页面与子会话（`view/mod.rs`、`view/transcript.rs`） | 保留我们的 `page` / `entries` / `build` 保留节点结构；保留 `rewind_context` 的 `context_start` 与早前消息重放 | 上游 `nodes_with_child` / `child` / `tail_rev` / `assignments`（Antigravity subagent 的后续消息） |
| subagents（`transcript/subagents.rs`） | 保留我们的 `Observed.agent` 与 `NEEDS_INPUT` | 上游 `tail_rev()` / `follow_ups()` |
| hosts 列表行（`view/prefs/hosts.rs`、`styles/prefs.css`） | 保留我们的 delegate summary 与 chevron；采用上游的 `labeled`、`mark_below`、`icon_group`、`attention` 和换行规则；当按钮换到下一行时让 summary/chevron 留在名字那一行而不是多出第三行；调整 `settings_width` 测试，让 Tab 位置按行内相对坐标比较（页面滚动不影响）并允许行末 summary/chevron | 上游 `.below` 状态、图标按钮不在 hover 时也显示、窄屏按钮换行与标签按钮贴边 |
| 手机 Back 页（`styles/agent-panel.css`） | 保留我们的 phone top bar 上的 agents 按钮，但在有 Back 的子页和最窄手机上隐藏，给 Back 名字留位置 | 上游 Back 按钮保留完整标签的测试要求 |
| 滚动条与 softkeys（`softkeys.rs`、`lib/kit/styles/scrollbar.css`、`lib/code`、`termview`） | 采用上游统一的 `.kit-bar` 滚动条样式和 `SCROLLBAR` 选择器；修正上游新测试的 fixture 类名，补上真实 DOM 里的 `kit-bar` | 终端/编辑器/所有面板共用一套 overlay 滚动条；触摸滚动条不再唤起键盘 |
| 协议与休眠（`proto/daemon.proto`、`wire/levels.rs`、`daemon/client/*`） | 保留我们的 `HibernatedMeta.chat`（上游仍是 `omp_session_file`，其测试改为构造 `SessionHandle::Omp`）和 `Reply::Welcome.orchestration`；采用上游的 `Request::Hello.native`；`surface.unacked()` 替换 `unacknowledged()` | 新协议层级、`Hello.native` |
| 其它自动合并与测试适配 | `tern-surface` tray 保留我们的 `doc`，补上上游 kill 重置与 hosted `kill_only`；opencode 测试 helper 改名避开我们的 `Chat::turns`；`Pending::Fork` 改 unit；`TempRepo` 路径 canonicalize（macOS `/var` → `/private/var`）；push 测试按上游要求先 attach client | 上游 1.0.5 的其余修复与新测试（含 `CHANGELOG.md` 的合并） |

验证：

- `cargo fmt --all -- --check` 通过；合并前的完整 `cargo check --workspace --tests --locked` 通过。
- `tern-acpchat` 550/550 通过；`tern-surface`、`stencil-acp`、`stencil-term` 共 2488/2488 通过。
- `cargo nextest run -p tern --locked --no-fail-fast`：4086 个测试，4071 通过、15 失败、2 跳过。失败均非合并引入：
  - 基线 11 个（relay 5、bundle、plugin_commands、commands_edit…、plugins::a_plugin_block…、remote::phone_renames…、plugin_load::plugin_test_exits_1…）。
  - 上游新增的 relay 测试 `remote::a_host_says_when_its_relay_link_comes_back_and_when_it_stays_down` 以同样的本机 relay 环境原因失败。
  - `session::orchestration::defaults` 的 2 个测试读取真实 state dir 的 `acp/delegate-options`，本机 codex 的选项列表里没有测试所用的 `gpt-5`，导致 `codex no longer offers...`；用空的 `TERN_CONFIG_DIR` 隔离后 2 个都通过。
  - `cli::agents_wait_reads_a_reply_ready_during_the_last_poll_interval` 是紧时间的 0.25s 测试，在干净的 `upstream/main` worktree 里同样失败（本机往返延迟），非合并引入。

复查补记（同日）：

- 已知问题，由本次合并引入：hosts 行的 `.below` 样式会自锁，窗口变窄再拉宽后按钮仍停在第二行，大字号窄窗口下主机名会被压到约 30px。已去掉 `prefs.css` 里那段 `.tn-ph.below` 排版规则并加回归测试，`main` 上是 `e19bf2690`。
- `bun run lint` 在 `main` 上不通过：`app/tern/styles/disasm.css`、`lib/kit/styles/scrollbar.css` 格式不合规，两个文件与上游完全相同；已在 `feat/sidebar-project-hover` 上修正。
- 冲突涉及的 6 个主要 crate 的 `cargo clippy` 无错误；没有跑 `just ci`，也没有截图检查界面。

把 `main` 合进 `feat/sidebar-project-hover`（同日，12 个文件冲突）：

- 协议级别撞号：功能分支和上游各自用了 99–102。`VERSION` 跟随上游的 103；远程屏幕的 H.264、关键帧请求和自适应流量额度改用我们自己的级别 `ORCHESTRATION` 3（`SCREEN_LEVEL`），`Hello` 新增 `orchestration` 字段（编号 1000）。旧编号没有随任何版本发布，但 12-27 之后自行编译的 Tern 和新版互连时会退回 JPEG。以后我们新增的协议能力都用这套级别。
- 引导被接受后自动接发下一条的逻辑原来不认上游的 `held`，会把排队的 Codex `/status` 塞进当前回合；已修并补测试。
- Enter 排队、Ctrl+Enter 引导按我们的来，吸收上游对空白草稿的拦截。
- 验证：`tern`、`tern-acpchat`、`tern-mentions`、`stencil-screen` 共 4819 个测试，4804 通过、15 个失败，与上面同一批；clippy、fmt、`bun run lint` 通过。没有截图检查，也没有用真实远程主机试过屏幕共享。

### 2026-12-27 08:00 合并 `7818d39d9`

上游到 `95bbcf8fa`（74 个提交，以 bug 修复为主）。冲突 4 个文件：

| 冲突/分歧 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 排队中的 prompt 归属哪个 chat（`plugins/ops/agents.rs`、`session/pane.rs`） | 用上游的 `QueuedPrompt` / `ChatTarget`；保留我们的 `SendState`、`chat_send_state`、`run_command`，适配新的 `ready(pane, prompt, target)` 签名 | 排队期间目标 chat 关闭或被替换时丢弃 prompt 并让 `wait` 报错；chat 还在启动时不把 prompt 发给 shell |
| needs-you 卡片在请求更新后的点击（`view/needs/mod.rs`） | 保留我们的规则：卡片请求变化后先解除武装，要等变化后绘制一帧再过 `ARM_MS` 才接受点击 | 上游回归测试 `a_late_permission_sheet_updates_the_waiting_card_without_a_focus_change`，改用我们的 `arm(&mut app)` 后再点击展开 |
| `CHANGELOG.md` | 上游 23 条通用修复放入 `Unreleased › Fixed`，2 条 agent chat 修复并入 `#### omp & agent chats` | — |
| `docs/src/reference/api-window.md` | 保留我们的 `host` / `parent` / `task` 说明，采用上游对 `ask` 排队与目标 chat 的新描述 | — |

其余自动合并了上游的 Escape 层级与弹窗焦点、Mermaid 标签、编辑器 / 终端 / 笔记本 / UI 无障碍等修复。

验证：受影响 13 个 crate 的 `cargo check --tests` 通过；`tern-lens`、`stencil-code/db/diagram/diagram-view/editor/kit/notebook/platform/term/ui` 4255 个测试全部通过；`tern-surface` 1178 个全部通过；`tern` 3718 通过、11 失败，与 `main` 基线相同（relay 5 个、bundle、plugin_commands 以及 4 个在本机环境同样失败的用例）。

### 2026-12-26 18:14 检查

没有新内容。`upstream/main` 仍是 `fa1ef9ea7`，已包含在 `main`（`48720650e`）里。

### 2026-12-26 17:08 合并 `48720650e`

上游到 `fa1ef9ea7`（230 个提交，Tern 1.0.4）。以下内容整理自 merge commit；两边代码在 18:14 复查过，本次未重新运行测试。

| 分歧点 | 处理 | 吸收的上游内容 |
| --- | --- | --- |
| 权限弹窗：每个请求的 key、标明发起请求的 subagent | 保留我们的 | Antigravity 从调用 id 读取发起者，作为我们 asker 的一个分支；该行沿用上游的 `omp.ask.from` |
| agent 拒绝裁剪历史时的 rewind | 保留我们的（改在新会话里继续） | 上游对 Antigravity 的版本判断（1.6.0 起可按消息裁剪）；没有得到回复的 prompt 之后不裁剪 |
| 重新查询账户额度 | 保留我们的 `refresh_quota`，不用 `ask_quota` | 上游的 `Snapshot` 发布和 `drop_quota`，已和我们的 status / error / plan 合在一起 |

另外补充：rewind 撤销时同时恢复上游新增的会话起点，否则撤销后第二次 rewind 会找不到可裁剪的消息。上游的审批结果测试改为通过工具审批的编号按钮发起。

待处理（不影响功能）：上游遗留的 `overlays_permission.subagent_asks` 文案，以及 `omp.ask.from` 作为弹窗直接子元素时的样式，我们这边用不到；为减少以后的冲突暂时保留。
