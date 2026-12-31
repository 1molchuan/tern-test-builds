# to do list（交接，2026-12-25）

分支 `feat/agent-orchestration`，在 `5c9ded035` 之上的功能提交：

| 提交 | 内容 |
| --- | --- |
| `2df2b24ca` | 没有 node/bun 的机器自动装 Tern 自带的 Bun；Antigravity 单色图标 |
| `51495e429` | 侧栏拖宽、AI 用量、状态灯、`#` 菜单、卡顿、ACP 聊天对齐 |
| `92ed5fdd9` | `AGENTS.md` |

分支在 [`1molchuan/tern-test-builds`](https://github.com/1molchuan/tern-test-builds/tree/feat/agent-orchestration)。那里的 `main` 是另一套快照历史，不要把这个分支强推上去。

## 先做这几件

- [x] **编译并跑测试**：`51495e429` 的最后一批改动已编译，相关测试全部通过（新测试里有一处借用错误，已修）。
- [x] **修颜色检查**：`--ag-working` 改用 `--accent`，`tools/css/color-lint.ts` 0 条。
- [x] **看实际画面**：亮色、暗色、手机宽度都看过。据此修了：窗口变窄时侧栏不收窄、状态灯设置里的名称是小写、答过的提问标签把名字画两遍。

## 第二轮的五点

| 要求 | 状态 | 说明 |
| --- | --- | --- |
| omp 压缩后看不到之前的会话 | 完成，用真的 omp 19.8.14 对比过 | Tern 启动 omp 时附加 `omp-history.yml`，不改 `~/.omp`；用户自己写过 `collapseCompacted` 就不插手。只对新开的 omp 生效 |
| 其他 agent 对齐 omp | 补了子代理卡片、当前待办、重试此轮 | 用假的 ACP 智能体看过，没有用真的 Claude Code 或 Cursor 试 |
| 子代理的展示、释放、归档、多轮读取 | 完成，派任务到归档走过一遍 | 原生子代理的释放只在当前窗口有效，重开窗口会再出现 |
| 侧栏改版（图 10、11） | 完成，看过亮暗色和手机宽度 | 仓库做顶层，不同机器上的同名文件夹合成一个；会话一行，灯、标题、时间；机器和连接方式在悬浮卡里；可置顶、归档 |
| 玻璃材质、拖宽、拖出分屏 | 完成，无界面试过 | 真窗口里透出桌面的效果没看过；拖动时跟随鼠标的是系统默认图，不是会话卡片 |

## 各个问题到哪一步

| 问题 | 状态 | 还差什么 |
| --- | --- | --- |
| `#` 里没有可调用的智能体 | 完成，在真的 omp 19.8.14 里试过：能列出、筛选、插入 | 发送后真正委派一次 |
| AI 用量不显示 | 完成，测试通过，看过截图 | |
| 其他 harness 粗糙、不对齐 | 列出的几项已做完 | 见下 |
| 打字卡顿 | 完成（用户决定）：找到一个主因并改了，已重测 | 没在打字的那台电脑上确认过；用户之后自己测，还卡再回来查 |
| 侧栏不能拖宽 | 完成，测试通过，无界面拖过 | |
| 图标突兀 | 完成，看过截图 | |
| 状态灯颜色可配置 | 完成，测试通过，看过设置页 | |
| 没有 node/bun 装不上 | 完成，实测通过 | 只在 Linux x64 上试过 |

### 卡顿

- 原因：侧栏开着并显示用量时，每个输出帧（包括每次按键的回显）都把所有聊天的记录从头走一遍。
- 实测（8 个长聊天，未优化的测试构建）：光令牌扫描每帧 89.9 ms；改后平均每帧 3.6 ms，侧栏关着是 1.2 ms。
- 当时单次刷新仍要 46 ms，之后才加了按记录版本的缓存。在 Mac Studio 上重测（8 个聊天各 3000 轮，单次刷新的中位数）：不用缓存 8.3 ms，一个聊天有新输出 0.56 ms，没有变化 0.04 ms。机器和数据不同，不能和 46 ms 直接比。
- 侧栏跑在客户端，要在打字的那台电脑上装新版本才有效果。装之前可以先关掉侧栏或「AI 用量」，看卡顿是否消失，以此确认原因。
- 远程发送队列（`daemon/remote/client.rs` 的 `pump`）读过，没找到会堵住按键的证据，没有改。

### 其他 harness 的对齐

已做：启动失败卡片的按钮换成 omp 的样式、输入框旁的 tok/s、Antigravity 和 Vibe 的署名、手机上的引用提示、桌宠里的名字。

- [x] 和 omp 聊天并排截图对比（用假的 ACP 智能体）：手机宽度的提问、桌面的 Spine 样式。重试行只单独看过，没有和 omp 的并排比
- [x] 多问题提问的步骤标题（`omp.ask.head`）：一次一问，答过的打勾。没有 omp 的 Review 页，最后一问直接提交；只有输入框和开关的表单仍整页显示
- [x] 重试时工作行显示「正在重试：原因」，目前只有 Codex 会报告。`omp.hint.retry` 是回合失败后的「F5 重试」，ACP 没有对应的能力，没有用它
- [x] Spine 样式里 Copilot 改用「⚯」，和 Codex 的「C」分开
- 计划面板只有 Cursor 扩展会用到，开场动画是有意只给 omp 的，这两项没动

## 其他 agent 对齐 omp

110 项都处理过了，随 `1.0.4-orch.2` 发布。结果、和计划不同的地方、没验证的部分见 `agent-parity-plan/results.md`。

- 总纲：`agent-parity-plan.md`；每段一个子文件，在 `agent-parity-plan/` 下。
- 调研依据：`agent-interface-research.md`（摘要）和 `agent-interface-research/`（完整报告）。
- 用户的决定：重试丢图片和其他项一起做；opencode 要有聊天界面；原来标成「做不了」的要调研后再下结论；子代理要把相互调用算进去；桌面要加「从这里分叉」；其他 CLI 的会话还是从现有的 `/sessions` 接入，不直接读各家的会话文件；Cursor CLI 先不做兼容。
- 还没做：用真账号试 Codex、Copilot、Vibe、Antigravity；在真窗口里看一遍。

## 各智能体的设置、档位和命令参考

2026-12-31 做完，已合并到 `main`，随下一个版本发布。

| 要求 | 状态 | 还没验证的 |
| --- | --- | --- |
| 各家的 `/settings` 不再一个样 | 完成。六家各有一张表 `app/tern-acpchat/src/overlays/settings/<agent>.rs`，页面、分组和名称跟着各自的桌面应用与官方文档，文案在 `locales/settings-<agent>.toml` | 这台 Mac 没装 Copilot 和 Vibe，只用不应答的替身看过画面 |
| Claude 的 Ultracode 和 Fast mode，Codex 的 Fast 和 Ultrafast | 完成。模型菜单里思考强度旁边的开关，另有 `/ultracode`、`/fast`、`/ultrafast`；只画智能体自己报告的选项 | 真的 Claude Code 和 Codex 上看过画面，没有发消息比较速度。这里的 Codex 走网关，没有 Ultrafast |
| 在聊天里查指令文档 | 完成。`/help` 列出各家自己的全部命令、参数、说明和文档链接，数据在 `app/tern-acpchat/src/reference/<agent>.rs` | |

- 表里的字段和命令以 2026-12-30 的官方文档与各家源码为准，各文件开头写了核对的版本和有意略去的项。智能体升级后照着重新核对。
- 三种语言缺哪条文案、哪条没用到，`schema.rs` 和 `reference.rs` 的测试会指出来。
- 审查提过、没有改的：Copilot 晚些才报告 `/compact`（它的文档说以报告的列表为准）；OpenCode 会读上级文件夹的 `opencode.json`，页面不显示；Claude 旧的文件夹级本地文件里的权限规则没有并进页面；没装沙盒的 Windows 上 Codex 的默认权限没有核对。

## 测试结果

- 全部通过：`stencil-acp`、`tern-acpchat`、`tern-surface`、`stencil-kit`、`stencil-ui`、`stencil-svg-gfx`，以及 `tern` 的相关部分。
- 通过：`just fmt-check`、`bun run lint`、macOS 的 clippy（没有 error，还有两千多条原有的 warning）、网页版的编译检查。
- `tern` 的集成测试有 11 个在这台机器上失败，改动之前就这样：5 个是远程连接（等不到中继），其余是插件命令、打包声明等。没有修
- [x] Windows 检查：在 `home` 那台 Windows 11 上（先 `ssh mac` 再 `ssh home`）对整个工作区跑 clippy，没有 error（2026-12-26 又跑了两轮）。修了一处：测试辅助函数 `Access::fixed` 只在 Unix 上编译，Windows 的测试代码编译不过。只跑了 clippy，没在 Windows 上跑测试。源码和工具链都在那台机器的 `D:\tern-check`

## 编译命令

`tern` 的测试构建很吃内存，rustc 用默认线程数会超过 13 GB。内存不宽裕时用单线程，并放进单独的 scope，内存用满也只会停掉编译本身：

```sh
systemd-run --user --scope --quiet -p MemoryMax=15G -p MemorySwapMax=0 -- nice \
  cargo test --offline -j 1 --config 'profile.dev.package.tern.rustflags=["-Zthreads=1"]' \
  -p tern --lib --no-run
```

然后在 `app/tern` 下运行输出里的可执行文件，后面跟 `view::agent_panel view::delegate view::prefs view::widgets settings:: agent_snapshot`。

## 需要决定

- [x] **Reduce Motion**：代码里仍然支持，引擎会自己停住位移类动画，样式表不用写规则，所以侧栏圆点不必加回来。`docs/src/styles/css.md`、`.omp/rules/ui-no-slop-defaults.md` 和两份设计 skill 里「不支持」的说法已改。`.omp/robo/` 里拒绝这类需求的分诊规则没动
- [x] 新文案只写英文、简体和繁体，其他语言显示英文（用户决定）

## 顺手发现

- [x] `lib/ui/tests/table_chrome.rs` 没有在 `it.rs` 里声明，从来不会运行：已声明；测试助手漏了 svg 的自然尺寸，补上后通过
- [x] `FEATURES.md` 链接到不存在的 `crates/`：改为 `lib/`
- [x] `lib/svg-gfx/tests/svg.rs` 指向不存在的 `tools/ref/capture.ts`：已删
- [ ] `lib/harness/src/dump.rs`、`lib/harness/src/session.rs` 和 `lib/ui/tests/svg.rs` 里还提到同一个不存在的脚本
