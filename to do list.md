# to do list（交接，2026-12-25）

分支 `feat/agent-orchestration`，在 `5c9ded035` 之上的功能提交：

| 提交 | 内容 |
| --- | --- |
| `2df2b24ca` | 没有 node/bun 的机器自动装 Tern 自带的 Bun；Antigravity 单色图标 |
| `51495e429` | 侧栏拖宽、AI 用量、状态灯、`#` 菜单、卡顿、ACP 聊天对齐 |
| `92ed5fdd9` | `AGENTS.md` |

分支在 [`1molchuan/tern-test-builds`](https://github.com/1molchuan/tern-test-builds/tree/feat/agent-orchestration)。那里的 `main` 是另一套快照历史，不要把这个分支强推上去。

## 先做这几件

- [ ] **编译并跑测试**：`51495e429` 里最后一批改动**没有编译过**：令牌缓存（`Panel::tokens`）、顶层圆点（`paint_light`）、侧栏 42% 宽度上限，以及 `agent_panel/tests.rs` 里新加的三个测试。
- [ ] **修颜色检查**：`app/tern/styles/agent-panel.css:7` 的 `--ag-working` 用了裸色值，`tools/css/color-lint.ts` 报 2 条，CI 会失败。换成已有的颜色 token。
- [ ] **看实际画面**：新界面一张截图都没看过，亮色、暗色、手机宽度都要看。

## 各个问题到哪一步

| 问题 | 状态 | 还差什么 |
| --- | --- | --- |
| `#` 里没有可调用的智能体 | 已写，测试通过 | 在真的 omp 聊天里试一次 |
| AI 用量不显示 | 已写，新测试没跑 | 编译、截图 |
| 其他 harness 粗糙、不对齐 | **只做了一部分** | 见下 |
| 打字卡顿 | 找到一个主因并改了 | 在打字的那台电脑上确认 |
| 侧栏不能拖宽 | 已写，新测试没跑 | 编译、实际拖一下 |
| 图标突兀 | 已写 | 截图看渐变效果 |
| 状态灯颜色可配置 | 已写，新测试没跑 | 编译；设置 › 智能体 › 状态灯 |
| 没有 node/bun 装不上 | 完成，实测通过 | 只在 Linux x64 上试过 |

### 卡顿

- 原因：侧栏开着并显示用量时，每个输出帧（包括每次按键的回显）都把所有聊天的记录从头走一遍。
- 实测（8 个长聊天，未优化的测试构建）：光令牌扫描每帧 89.9 ms；改后平均每帧 3.6 ms，侧栏关着是 1.2 ms。
- 当时单次刷新仍要 46 ms，之后才加了按记录版本的缓存，**加完没有重新测**。
- 侧栏跑在客户端，要在打字的那台电脑上装新版本才有效果。装之前可以先关掉侧栏或「AI 用量」，看卡顿是否消失，以此确认原因。
- 远程发送队列（`daemon/remote/client.rs` 的 `pump`）读过，没找到会堵住按键的证据，没有改。

### 其他 harness 的对齐

已做：错误卡片按钮、输入框旁的 tok/s、Antigravity 和 Vibe 的署名、手机上的引用提示、桌宠里的名字。

没做：

- [ ] 和 omp 聊天并排截图对比
- [ ] 多问题提问缺步骤标题（`omp.ask.head`，`app/tern-acpchat/src/overlays/ask.rs`）
- [ ] 重试时工作行没有提示（`omp.hint.retry`，`app/tern-acpchat/src/view/dock.rs`）
- [ ] Copilot 和 Codex 在 Spine 样式里都用「C」（`app/tern-surface/styles/omp-chat-spine.css`）
- 计划面板只有 Cursor 扩展会用到，开场动画是有意只给 omp 的，这两项没动

## 测试结果

- `stencil-acp`：76 个全部通过（在加 Antigravity 图标之前跑的）。
- `tern` 相关部分：299 通过、1 失败，跑在最后一批改动**之前**。失败的是 `long_remote_host_truncates_before_title_preserves_full_tooltip_and_stacks_on_phone`，原因是窄窗口下侧栏没收窄；已改成 42% 上限，没有重跑。
- 从没跑过：`tern-acpchat`、`tern-surface` 的测试，clippy，`oxfmt`，macOS 和 Windows 检查。
- 已跑：`just fmt-check` 通过；样式检查里 shadows、exits、controls、stripes 没有报问题。

## 编译命令

`tern` 的测试构建很吃内存，rustc 用默认线程数会超过 13 GB。内存不宽裕时用单线程，并放进单独的 scope，内存用满也只会停掉编译本身：

```sh
systemd-run --user --scope --quiet -p MemoryMax=15G -p MemorySwapMax=0 -- nice \
  cargo test --offline -j 1 --config 'profile.dev.package.tern.rustflags=["-Zthreads=1"]' \
  -p tern --lib --no-run
```

然后在 `app/tern` 下运行输出里的可执行文件，后面跟 `view::agent_panel view::delegate view::prefs view::widgets settings:: agent_snapshot`。

## 需要决定

- [ ] **Reduce Motion**：`.omp/rules/ui-no-slop-defaults.md` 说已经不支持，`FEATURES.md` 和代码里都还有。侧栏圆点的 `prefers-reduced-motion` 已按规则删掉，要保留的话得加回来。
- [ ] 新文案只有英文、简体和繁体，其他语言要跑 `just translate`。

## 顺手发现、没有改

- `lib/ui/tests/table_chrome.rs` 没有在 `it.rs` 里声明，从来不会运行
- `FEATURES.md` 链接到不存在的 `crates/`
- `lib/svg-gfx/tests/svg.rs:237` 指向不存在的 `tools/ref/capture.ts`
