# 上游同步记录

每天 8:00 同步 `upstream`（`stencil-hq/tern`）的 `main` 到本仓库的 `main`。最新记录写在最上面。

## 规则

- 有冲突或两边各做了同一功能时：对比功能，吸收两边长处，缺的补上；设计上有分歧时以我们的分支为准，上游的调用方和测试适配过来，并记在本文件和 merge commit 里。
- 不动工作区里未提交的改动：在单独的 `git worktree` 里从 `main` 开分支做 merge，完成后 fast-forward `main`。不 force push，不改写 `main`，不向上游提 PR 或 issue。
- 只在本地合并，未经要求不 push。
- 合并后的测试结果和合并前的 `main` 对比（本机合并前就有失败的用例，见 `CLAUDE.md`）。
- 上游没有新提交时也记一行。

## 记录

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
