Paths: ACP = `app/tern-acpchat/src/…`; fixtures = `app/tern/goldens/fixtures/<name>.jsonl`; CSS = `app/tern-surface/styles/…`. Confidence is in the Class column. Roles that exist only in the renderer's CSS (no fixture) are marked `low`: I read the style rule and its comment, not a recorded frame.

Known gaps confirmed in this slice: no per-turn fork (the user card has Copy/Edit/Retry only, `view/transcript.rs:127-166`; `fork_point` is used only by rewind, `transcript.rs:1547`); Retry drops attachments (`app/rewind.rs:21`).

## User message

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs |
|---|---|---|---|---|
| Long-press menu on a prompt lacks "Rewind to here…" and "Fork from here" | `omp-transcript-user`, `omp-chat`: `omp.user` `actions.hold` = copy-message, edit-turn, retry-turn, rewind-turn, fork-turn | No `actions.hold`; the phone menu falls back to the hover icons (`app/tern-surface/src/hold.rs:472-510`), so Copy/Edit/Retry only (`view/transcript.rs:141-159`) | A · high | Emit `actions.hold` with the same ids and handle rewind-turn / fork-turn |
| No delivery label on a prompt sent mid-turn (steered / queued) | `omp-transcript.css:975-986` `omp.user.badges` ("The delivery status is a label") | `User` has no delivery field (`model.rs:131-145`); steered prompts are plain cards (`transcript.rs:851`) | A · low | Carry `Delivery` into `User`, draw the badges row |
| Audio and video sent with a prompt do not play inline | `omp-transcript.css:58-62,123-127` `omp.user.audio` / `omp.user.video` (`media` players) | Attachment chip only, a click opens the file (`view/mod.rs:361-378`) | A · low | Use the `media` kind for audio/video attachments |
| Prompt images are not numbered in the text (`#1` chip) and do not open the original file | `omp-composer-attachments`: `omp.user.images` image `href`, `actions.click:"open"`, `w/h`; md `marks:[{t:"#1"}]` | Blob thumbnail only, a click zooms (`view/transcript.rs:181-192`) | A · high | Pass path/size, add marks |
| No "Read file · N lines" rows for the `@files` a prompt pulled in | `omp-transcript-notice-rows`: `omp.status-block` of `omp.notice.info` ("Read … · 4147 lines", "· image") | `@path` is embedded silently (`prompt.rs:90-100`, `app/prompts.rs:412-416`); only media get chips | A · high | Return resolved mentions from `prompt::build`, draw a status block |
| Loaded sessions show no send time on prompts and no usage footer on turns | `omp-chat`: `omp.user.time` on a resumed transcript | Replayed prompt gets `at: 0` (`transcript.rs:1605`), so the time is hidden (`view/transcript.rs:166-177`) | E · high | ACP v1 replay carries no timestamp or per-turn usage (`ContentChunk` = content, messageId, `_meta`) |

## Assistant message, turn footer, errors

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs |
|---|---|---|---|---|
| Long-press menu on a reply lacks Retry turn, Rewind to here…, Fork from here | `omp-thinking`, `omp-streaming`: `omp.assistant` `actions.hold` = copy-answer, retry-turn, rewind-turn, fork-turn | Reply col carries only `at` (`view/transcript.rs:388-401`); fallback gives Copy reply, and only on the reply holding the footer | A · high | `actions.hold` on every reply of a turn |
| "Request failed" card has no Retry (F5), Copy error, Switch model (⌥P) | `omp-transcript-error`: `omp.error.actions` with retry, copy-error, switch-model and `kbd` | Turn error card is built with no actions (`view/transcript.rs:302-320`, `&[]` at 316); `CardAction` only covers install/restart/sign-in (`model.rs:14-22`) | A · high | Three card actions, an F5 binding; retry can reuse `App::retry` |
| No record of provider retries in the turn ("5 provider retries (500)"), and no folded "↻ Recovered after 1 retry" with the error text | `omp-transcript-error`: `omp.marker.request`; `omp-transcript-recovered`: `omp.assistant.recovered` | Codex only: a "Retrying: …" warning notice and working label (`transcript.rs:1631-1648`, `app/render.rs:120-123`); no count, nothing once it recovers | B for Codex, E otherwise · low | Fold Codex `will_retry` errors into one marker; other agents send no retry events |
| No warning when a different model served the turn | `omp-transcript.css:1759` `omp.marker.served-model` | Per-model tokens only in the footer tooltip, and only for two or more models (`view/transcript.rs:706-714`) | B · low | Compare `quota.models` with the selected model; only agents sending `_meta.quota` |
| No connection line while a request is being set up | `omp-transcript.css:1403-1415` `omp.assistant.request` (+ `.spin`) | Working row only | E · low | No agent reports request phases (connect, first byte) |
| Consecutive pictures in a reply stack full-width instead of a two-up gallery | `omp-transcript.css:879-882` `omp.embeds` / `omp.embed` | Each image is a bare child with no alt or path (`view/transcript.rs:286`) | A · low | Group runs of `Block::Image` in an `omp.embeds` col |
| Agent names in a reply are not live chips (status dot, click to open) | `fleet-mention`, `fleet-thread`: md `marks:[{t, href:"agent://…", status}]` | Plain md; no `marks` anywhere in the chat | A · low | Mark roster names in reply text |

## Compaction and other dividers

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs |
|---|---|---|---|---|
| Compaction divider shows no "184K → 22K tokens" | `omp-transcript-compaction`: `omp.compaction` head spans | Head reads "Compacted" only (`view/transcript.rs:556-585`); `Compaction` has no token fields (`model.rs:446-459`). The tool-shaped compaction does show them (`view/tools/agents.rs:1182-1195`) | B · high | Snapshot `usage_update.used` before and after the `compaction_update` |
| No "context still above 80% after compaction" warning | `omp-transcript-compaction`: `key="warning"` row and `⚠` in the head | Absent | B · high | Same snapshot against `usage.size` |
| No divider where the conversation was rewound or forked | `omp-transcript.css:1803-1804,1872-1873` `omp.branch` | Rewind/fork swaps the session silently (`app/rewind.rs:38-58`) | A · low | A divider entry at the cut |

## Tool cards, shared

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs |
|---|---|---|---|---|
| No hover buttons on a tool head: Copy, and Retry (F5) on a cancelled command | `omp-tool-bash-done`: `tools:[{id:"copy"}]`; `omp-tool-bash-cancelled`: `tools:[{id:"retry",key:"F5"}]` | `finish` never sets `tools` (`view/tools/mod.rs:292-349`); only the built-in Copy-command button via `command` (319) | A · high | `tools` prop and handlers (copy output, re-send the turn) |
| Shell command is plain highlighted code: no Raw/Pseudo switch, no clickable steps | `omp-tool-bash-highlight`: `shell` kind with `presentation`, `steps:true`, `focus` | `ui::code(...).lang("bash")` (`view/tools/shell.rs:109-114`) | C · low | A bash analyzer in Tern producing `ShellVizPresentation`; today only omp computes it (`app/tern-surface/src/kinds/shell.rs:3`) |
| No `!command` run by the user, and no "you" badge on such a card | `omp-tool-user-bang`: `badges:[{text:"you",tone:"user"}]` | No `!` handling in the composer; a Codex user-shell item draws as an ordinary Bash card (`view/tools/shell.rs:772`) | A · low | Composer `!` mode running through the client terminal, plus the badge |
| Write card has no "new file" badge | `omp-tool-write`: `badges:[{text:"new file",tone:"success"}]` | `write` knows create vs update but adds no badge (`view/tools/files.rs:943-1003`) | A · high | One badge |
| Edit card never shows diagnostics that arrive after the edit | `omp-tool-edit-late-diagnostics`: `omp.tool.diagnostics`, badge "1 error", tone error | Absent (no "diagnostic" anywhere in the chat) | E · low | No agent attaches LSP diagnostics to an edit result |
| Diagnostics/LSP tool results draw as a raw JSON tree | `omp-tool-lsp-diagnostics`: `name:"lsp"`, error/warning badges, `omp.tool.diagnostic` rows | No alias for an LSP or `mcp__ide__getDiagnostics` call (`model.rs:746-781`), so `generic` (`view/tools/generic.rs:25`) | B · low | A diagnostics shape |
| Web search: no provider name, source age ("2w"), page excerpts, footnote citations | `omp-tool-web-search`: `meta:["Parallel · 5 sources"]`, `omp.tool.excerpt`, answer with `[^1]` | Title + domain only (`view/tools/web.rs:135-203`) | E · low | Claude's results carry title and URL only; Codex reports no results |
| Notebook reads show cell sources but no cell outputs | `omp-tool-eval-py`: `omp.tool.eval.output` under each input | `notebook_cells` reads source/type/language/id only (`view/tools/files.rs:461-493`) | B · low | Draw `cells[].outputs` if the adapter forwards them |
| No larger preview when hovering a read image | `app/tern-surface/tests/view.rs:16015-16022`: `omp.reads.image` with `hovercard` → `omp.reads.peek` | `read_image` sets blob/alt/path only (`view/tools/files.rs:158-168`) | A · high | `hovercard` with the image and path |
| Todo list has no named phases | `omp-tool-todo`: `phases:[{title:"Wire kinds",collapsed,…}]` | One untitled phase (`view/tools/todo.rs:408-413`); Cursor plans do get phases (350-375) | E · high | `TodoWrite` and ACP `plan` have no phase field |

## Subagent (task) cards

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs |
|---|---|---|---|---|
| A running agent's card has no live tail of its last steps | `fleet-thread-omp`: `omp.agent.tail` of `omp.agent.ev` rows (tool, target, `state`, elapsed) | Children draw as full nested cards, or for observed agents only what it said (`view/tools/agents.rs:113-141`) | A · high | Tail rows from `tool.children` / `Observed::parts()` |
| No View / Stop turn / Kill / Fold buttons on the card | `fleet-thread-omp`: `omp.agent.acts` buttons (`tray.open`, `tray.stop`, `tray.kill`, `agent.fold`) | Only "Open transcript", and only for observed agents (`view/tools/agents.rs:97-112`); cancel is known (`transcript.rs:314-317`) but not offered on the card | A · high | Buttons bound to the existing cancel/dismiss |
| No assignment preview on hovering an agent row | `fleet-thread-omp`: agent `hovercard` → `omp.task.assignment` | No `hovercard` | A · high | One prop |
| Agent stats lack requests, context %, "62K / 200K", cost, progress | `omp-tool-task-running`, `fleet-thread-omp`: `stats:{requests,context,contextLabel,cost,done}` | tools, tokens, took/age only (`view/tools/agents.rs:166`, `249`) | E · low | Claude's `AgentOutput` gives tool count, tokens, duration; `subagent_update` gives no usage |
| No "2 succeeded · 19 req · 41.2s" / "1 of 2 done" on a multi-agent task head | `omp-tool-task-done-expanded`, `omp-tool-task-async-finished`: tool `meta` | Codex collab head shows only the op word (`view/tools/agents.rs:187-213`) | A · low | Count `agentsStates` |
| An isolated agent's result shows no branch or patch size | `omp-tool-task-done-expanded`: `kv` items branch, patch "+42 −17 in 2 files" | An `isolated` badge only (`view/tools/agents.rs:91-93`) | B · low | Parse the worktree result if the agent states it |
| No receipt row where a background agent or job finished (✓/▲ name, diff size, time, cost, summary, Show / Retry) | `fleet-receipt`: `omp.fleet.receipt` + `.acts`; `omp-transcript-notice-rows`: "Background job completed · bash · bg_1 · 1m22s" | The old card updates in place; Claude's notification turn gets only a "Background" source row (`view/transcript.rs:245-257`, `transcript.rs:1993-1997`) | A · low | A receipt entry from `SubagentRow` and settled detached jobs |
| A message the user sends to a subagent is not shown ("You → Agent: …"), and cannot be sent | `fleet-composer`, `fleet-thread`: `omp.fleet.sent` | Child view is read-only (`view/tray.rs:150-151`); no send path found | B · low | Use the schema's `session_message`; composer work is outside this slice |

## D: omp-only by nature

- Eval cells (`omp-tool-eval-*`: `omp.tool.eval.*`, `omp.run.caption`, `omp.run.status`).
- Wait and job tiles (`omp-tool-wait*`: `omp.tool.wait`, `omp.wait.*`, `omp.job.tile*`).
- Todo reminder (`omp-tool-todo-reminder`: `checklist mode="reminder"`).
- Rule (TTSR) notices and "↺ rewound" replies (`omp-transcript-ttsr`).
- Advisor cards (`omp-transcript-advisor`).
- Skill invocation card with its folded prompt (`omp-skill-chip`: `omp.skill`, `omp.skill.prompt`); the ACP chat draws the agent's `Skill` call instead (`view/tools/agents.rs:908`).
- Semantic find: relevance meter, "12 lines judged", excerpts (`omp-tool-find`).
- Per-step output of a running pipeline (`omp-tools.css:884-889` `omp.tool.bash.step`).
- Magic-edit described changes (`omp-chat-reader.css:552-555` `omp.tool.edit.change`).
- Spotlight notes (`omp.css:55-58`, `app/tern-surface/src/fold.rs:77`).
- IRC cards between agents (`app/tern-surface/src/irc.rs`, `omp.irc.*`, `omp.tool.irc`).
- Task shared-context line (`omp-tool-task-running`: `omp.tool.context` "Context: …").
- Idle recap, handoff divider, reactions, synthetic and spoken prompts (`omp-transcript.css:1618`, `1803`, `995`, `1012`, `830`).
- "Soft-/Remote-compacted" label (`omp-transcript-compaction`).
- `omp.stats` (`omp-panels.css:3296`), part of the known `/usage` gap.
- `omp.svg` and `omp.richtext` are not transcript roles (a builtin image file name and a clipboard MIME).

## Checked and at parity

- User card: Copy / Edit / Retry hover icons, send time with full-date tooltip, image thumbnails, attachment chips (`view/transcript.rs:127-213`).
- Thinking: live section with spinner and elapsed, folded "Thought for Ns" with `took` (`view/transcript.rs:428-483`); the rail and expand setting are the renderer's.
- Turn footer: Copy, duration, tokens, cost, tooltip breakdown; the ACP chat adds tok/s, cache line, first-output time (`view/transcript.rs:641-737`).
- Interrupted line (`omp.assistant.abort`), notice rows in four tones, error card head/code/message.
- Bash: run box, 6-line command and 10-line following output, foot state word and timer, exit chip, cancelled note, timed out, background badge, Copy command (`view/tools/shell.rs:49-225`).
- Read: single, grouped rows with range, link and error detail, image galleries, inline error gist (`view/tools/files.rs:44-155`).
- Edit / write: `+a −r`, single and multi-file sections, create/delete, streaming open, figure preview for svg/mermaid/3D, 8/26-line clamps (`view/tools/files.rs:781-1003`). Split view follows the user's Edits setting when `mode` is absent (`app/tern-surface/src/kinds/diff.rs:10-11`). Diff expand is the renderer's.
- Grep / glob: counts, scope, per-file groups with marked lines, rows vs chips, truncated badge, zero-result warning (`view/tools/search.rs`).
- Web fetch as a URL read; web search answer plus source rows (`view/tools/files.rs:498-555`, `view/tools/web.rs`).
- Todo checklist and turn plan; ask answered (checked and muted options, custom answer, note); MCP and unknown tools (`server/tool`, args summary, JSON tree or ansi).
- Task card basics: agent row with status, model, effort dot, current tool, assignment, report, background badge; async cards outlive their turn (`transcript.rs:1290-1306`).
- Compaction: running spinner, streamed summary, fold, caption, failed/cancelled states.
- Markdown (mermaid, svg, math, tables, code wrap, file links): both send plain `md` text; rendering is shared. Low confidence on relative file links, which rely on the pane's cwd on both sides.
- Streaming: `stream:true` on the live block and append ops from the SDK (`sdk/rust/src/reconcile.rs:592-596`). `omp-dissolve*` is the no-status-strip layout; its transcript part is the usage footer.
- Long output: clamp, "N earlier lines", ⌃O expand-all (`app/input.rs:286`); Claude's truncation notice moves to the run foot.Legend: `A/` = `app/tern-acpchat/src/`, `S/` = `app/tern-surface/`, fixtures are `app/tern/goldens/fixtures/<name>.jsonl` (written without the suffix). Confidence is in the Class cell. Read and grep only; nothing was built or run.

## Composer modes

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| `!cmd` runs a shell command yourself (`!!` keeps it out of context); the composer turns into a bash field | `omp-composer-bash-mode`: `omp.editor.bash`, `omp.composer.mode` "bash", editor `lang:"bash"`; `omp-panel-hotkeys` rows `!`, `!!` | absent: only a leading `/` is local (`A/app/prompts.rs:309-311`), so `!…` goes to the agent as prose | A (high) | Local exec in `cwd`, a bash card for the output, output prepended to the next prompt unless `!!`, mode chip and `lang` on the editor |
| `/btw` side question answered beside the running turn | `omp-btw`: `omp.editor.btw`, `omp.composer.mode`, `omp.btw.note*` | absent: no such command (`A/app/commands.rs:23-40`) | B (low) | No agent has a side-question call; could run on a throwaway `session/fork` where the agent forks (`A/app/rewind.rs:47-49`), shown as a note |

## Attachments

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| A long paste folds into a numbered chip (4-line preview, "+120 lines") and a `#N` token in the draft | `omp-draft-attachments`: `omp.composer.chip` `kind:"paste"` with `expansion`; editor `decor` on the tokens | pasted text is inserted whole (`A/app/input.rs:169-172`, `A/composer.rs:241-251`); chips carry no draft token | A (high) | Fold pastes over N lines into an attachment, expand on send, token decor |
| Draw on an attached image before sending | `omp-composer-annotate`: chip image `actions.click:"annotate"` | chip picture has no action, so a click only zooms (`A/view/dock.rs:548-551`) | A (high) | Add the `annotate` action and take the host's `change` with the new picture (`S/src/view.rs:911-915`) |
| An image file dropped or copied as a file shows no chip until sent | `omp-composer-attachments`: images are `omp.composer.chip` cards | only audio, video and PDF become chips (`A/composer.rs:44-51,69-73`); an image path stays text and is read at send (`A/prompt.rs:325`, `A/paste.rs` `files`) | A (low) | Turn image paths into image attachments on paste/drop |
| Sent audio plays inline; sent video shows a thumbnail with controls | `S/styles/omp-transcript.css:58-62,123-127` (`omp.user.audio`, `omp.user.video`); no fixture | a file chip that opens the file (`A/view/mod.rs:361-374`) | A (low) | Emit `media` nodes for audio and video in the user card |
| Editing or retrying a past prompt loses its attachments (known gap, confirmed) | — | `attachments: Vec::new()` (`A/app/rewind.rs:19-23`); edit restores text only (`:29-32`) | A (high) | Keep the turn's images and media with the user entry and restore them |

## Mentions and completion

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| `@` opens a picker with a search bar and scopes (Files, Chat, Git, …) | `omp-mention-bar`: `omp.mention-picker` with `scopes`, `anchor.query` | a file list only (`A/overlays/completion.rs:152-181`) | A (high) for git refs; chats are Tern's `#` | Picker kind with scopes; git from the local repo |
| `@` offers folders and shows each file's directory | `omp-autocomplete`, `omp-composer-at-file`: items `help/` with `icon:"folder"`, files with `detail` | files only (`A/files.rs:46-67,89`), `detail: None` (`A/overlays/completion.rs:174`) | A (high) | List directories and add the parent path as detail |
| A mention is highlighted in the draft as one token | `omp-composer-at-file` editor `decor` "accent strong"; `fleet-composer` `richAtom` | the editor sends no `decor` (`A/view/dock.rs:483-492`) | A (high) | Decorate resolved `@path` and `#agent` ranges |
| The slash list shows each command's icon and current value (plan off, model, context 5%) | `omp-composer-slash` item `value:"demo/demo"`; `omp-autocomplete` | every row has icon `slash` and a description (`A/overlays/completion.rs:140-148`) | A (high) | Icon and value for the chat's own commands (model, mode, config) |

## Editing

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| Vim mode | `omp-composer-vim-normal`, `-visual`: editor `mode`, `anchor` | readline keys only (`A/composer.rs:236-383`) | A (high), plus a setting (C) | Modal state machine in `composer.rs`, `mode`/`anchor` props |
| Misspellings underlined, with suggestions in the context menu | `omp-composer-typo`: `decor` `s:"typo"`; `S/src/kinds/editor.rs:101-103` | no `decor` | C (high) | The host's spell checker must mark words for programs that don't send `typo` |
| Keyword cue as you type (`ultrathink` shimmers) | `omp-composer-ultrathink`: `decor` `fx:"shimmer"` | absent | A (low) | Only meaningful for agents that honour the keyword |
| Edit the draft in an external editor (Ctrl+G) | `omp-panel-hotkeys` "Edit message in external editor" | absent (`A/overlays/help.rs:20-51`) | A (high) | Suspend the surface, run `$EDITOR`, read the file back |
| Copy the current line or the whole prompt (⌥⇧L, ⌥⇧C) | `omp-panel-hotkeys` | absent (`A/app/input.rs:72-84`) | A (high) | Two shortcuts |
| History search shows when and in which folder a prompt was sent | `omp-picker-history`: items with `detail` (folder) and a `when` column | history is bare strings (`A/history.rs:17,40-58`); rows have a label only (`A/overlays/picker.rs:613-621`) | A (high) | Store time and cwd per entry |
| Sending while a question is docked shows "Skip & send" and skips the question | `omp-ask`: `omp.composer.skip` | no cue; the send steers or queues and the question stays (`A/app/prompts.rs:296-297`) | A (low) | Relabel Send and cancel the request |

## Bar and status line

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| Session token totals (total, in, out) and cache hit rate | `omp-composer-bar-custom` fact `token_total` "48.2K"; `omp-composer-folded-draft` `x.cache` "87% cached" | not in the bar (`A/view/dock.rs:603-739`); the counts exist (`A/model.rs:274-285`) | A (high) | Sum turn usage into facts |
| Time the agent has worked this session | `omp-prefs-composer-bar` option `time_spent`; `omp.status.time_spent` in styles | absent | A (high) | Sum turn durations |
| Token rate is live while the reply streams | `omp-activity` → `omp-activity-motion`: `rate` node 31.8 → 34.2 | average of the last ended turn, as text (`A/view/dock.rs:695-707`, `A/transcript.rs:553-558`) | A (high) | Estimate from streamed chunks; use the `rate` kind |
| Choose what the bar shows and in what order | `omp-prefs-composer-bar`: `composer.bar` ordered list of 21 items, bar `hostChips` | fixed layout; no setting (`A/lib.rs:59-113`); never sets `hostChips` | C (high) | A Tern setting passed to the chat |
| Context meter and cost open a panel on click; the meter marks the auto-compact point (the click is the known `/context`, `/usage` gap) | `omp-idle`: meter `actions.click:"status.context"`, `marks`; usage `status.cost` | no action, no marks (`A/view/dock.rs:452-466,708-717`) | A for the click; E for the marks: no agent reports its compaction threshold (high) | The panels |
| On a phone, the effort pull-down sets a level | `omp-effort`: action `thinking.set` value `low`; `S/src/kinds/effort.rs:19-25` | effort node only has a click that cycles (`A/view/dock.rs:586-592`) | A (low) | Handle `thinking.set`, send `levels` |

## Working line, hints, toasts

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| The working line says what is happening ("Reading http_test.py", "Waiting on 3 agents, 1 job") | `omp-fresh`, `omp-tray`: `omp.working.label` | "Working" unless a plan entry is in progress or Codex retries (`A/app/render.rs:120-135`, `A/transcript.rs:741-743`) | A (high) | Label from the live tool's title, running subagents and jobs |
| "F5 to retry" after a failed turn, and the key | `omp-composer-retry-hint`: `omp.hint.retry`; `omp-panel-hotkeys` `f5 alt+r` | only a retry icon on each user card (`A/view/transcript.rs:154-160`) | A (high) | Hint row in `omp.hud.status` and a shortcut |
| An automatic retry shows attempt N of M, a countdown ring and Cancel | `omp-composer-retry`: ring `meter`, "Retrying · attempt 1 of 3" | "Retrying: <error>" as the label (`A/transcript.rs:1631-1647`) | E (high) | Codex sends only `willRetry` and the message (`lib/acp/src/ext.rs:526-531`); no attempt count or delay |
| Passing status messages are toasts that fade | `omp-transcript-welcome`: `toast` `omp.toast.status` ttl 2400 | permanent notice rows in the transcript ("Press Esc again", "Press Ctrl+C again", "Copied": `A/app/input.rs:261-264,308-311,564-566`) | A (high) | Use `ui::toast` (`sdk/rust/src/ui/mod.rs:1640`) |

## HUD

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| The to-do stays over the composer after the turn ends | `omp-activity` final frame: `omp.hud.activity` holds only `omp.hud.todo` | shown only while a turn runs (`A/view/dock.rs:178-181`) | A (high) | Keep the last unfinished plan |
| A running command's row shows its last output line; the pill lists jobs on hover | `fleet-jobs`, `omp-console-minimized`: `omp.hud.job.tail`; `omp-job-widget` seg `hovercard` | name and elapsed only (`A/view/dock.rs:302-335`) | A (high) | Tail from the terminal output the chat already holds |
| Cancel or force-kill a background command from its row | `omp-console-minimized`: row `actions.menu` `jobs.cancel`, `console.kill` | a click only reveals the call (`A/view/dock.rs:306`) | B when Tern hosts the terminal (`lib/acp/src/host.rs:279-281`); else E: no kill call for an agent-owned shell (low) | Menu on the row |
| A note when a background command or agent finishes (Show, Re-run) | `fleet-receipt`: `omp.activity` > `omp.fleet.receipt` | the row just disappears (`A/transcript.rs:1079-1084`) | A (high) | A receipt row on exit |
| Live job figures: headline number, sparkline, stage | `omp-job-widget`, `omp-tray-jobs`: `omp.hud.glance`, `omp.hud.spark`, `omp.tray.stage`, `omp.job.widget*` | absent | E (high) | No ACP agent reports structured job progress |

## Subagent tray

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| Closer look at a card: its task, a meta line, the last tool events with ok/err/running, Open and Stop | `omp-tray`: `omp.tray.peek`, `omp.tray.peek.task`, `omp.tray.ev*` | `look: false` (`A/view/tray.rs:99`) | A (high) | Answer `tray.peek` from the child's log |
| Stop, Dismiss, Dismiss all from a card's menu | `docs/src/protocol/surfaces.md:403-409`; `fleet-composer` card `actions.menu` | tray is `readonly` (`A/view/tray.rs:31`); Stop and Archive exist only in `/agents` (`A/overlays/roster.rs:75-95`) | A (high) | Handle `tray.stop` and `tray.dismiss`; drop `readonly` where the child is cancellable |
| Kill, Steer…, Switch model, Retry on a card | `fleet-composer`: menu `agent.steer`, `tray.kill`; button `tray.retry` | absent | E (high) | ACP grants a client only `cancel` on a child session (schema 1.13.0 `SubagentSessionCapabilities`) |
| The card names the tool it runs, with its icon | `fleet-composer`: `omp.tray.call` (strong tool + subject); `omp-tray` "bash · Waiting…" | plain text of the last call's title or last text (`A/view/tray.rs:86-109`, `A/transcript/subagents.rs:158-166`) | A (high) | Emit `omp.tray.call` spans |
| A failed card says why | `fleet-composer`: `omp.tray.why` | shows the last activity (`A/view/tray.rs:86-91`) | A (low) | Take the failing call's error text |
| Context % and thinking level per agent | `omp-tray`: `omp.tray.stats` "72%", model "sonnet-5.5 · high" | model only when the launch or a child config update names it (`A/view/tray.rs:110-124`); a child's `usage_update` is dropped (`A/transcript.rs:997-1027`) | B (low) | Keep child usage and thought level; unverified that adapters send them |
| Unread badge on a card | `omp-tray-jobs`: `omp.tray.unread` | absent; "needs input" is plain text (`A/view/tray.rs:88-91`) | A (low) | Count relayed messages and needs-input since last viewed |
| Finished agents fold into one "N done" card with a list | `omp-tray-done`: card `item:"done"`, `omp.tray.done.item`, `.more` | one card each until archived (`A/view/tray.rs:15-39`) | A (high) | Aggregate settled agents, list in the peek |
| Background commands sit in the tray as cards with their output | `omp-tray`: card `item:"job"`, `omp.tray.id`, `omp.tray.out` | only the two HUD rows (`A/view/dock.rs:196-218`) | A (high) | Job cards from `transcript.jobs()` |
| "1 agent in the background" when the main agent is idle | `omp-tray-idle`: `omp.tray.caption` | absent (`A/view/dock.rs:171-191`) | A (high) | Caption in `omp.hud.activity` |
| Legacy Codex collab subagents get no card (known gap, confirmed) | — | collab calls are skipped (`A/transcript/subagents.rs:337`) | B (high) | Register an agent per `receiverThreadIds` thread |

## Subagent view

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| Write to a subagent from the composer, or while viewing it | `fleet-composer`, `fleet-thread`: `omp.composer.to` with Stop turn; `omp-composer-subagent` placeholder "Message Scout" | the view is read-only and the composer is replaced by a header (`A/view/dock.rs:445-447`, `A/view/tray.rs:180`) | E (high) | No agent accepts a client prompt addressed to a child session |
| Breadcrumb through the parents of a nested subagent | `omp-composer-subagent`: `omp.composer.crumb` | header has no crumbs (`A/view/tray.rs:152-196`); depth and owner are known (`A/transcript/subagents.rs:271`) | A (high) | A `crumb` part per ancestor |

## Welcome and voice

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| A different tip each time | 23 distinct `omp.welcome.tip-text` texts across fixtures | one fixed line (`A/view/welcome.rs:72`, `app/tern-acpchat/locales/messages.toml:17032`) | A (high) | A tip pool, per agent |
| Dictation: mic in the bar, hold Space to talk | `S/styles/omp-composer.css:1225-1229`, `S/src/bar.rs:620-624` (`omp.composer.dictation`); `omp-panel-hotkeys` "Hold space" | absent | C (high) | Tern already runs omp's speech-to-text for Carly (`app/tern/src/view/carly/dictate.rs:1-12`); offer it to chat composers |

## omp-only (D)

| Gap | omp evidence | ACP chat today | Class | What it needs |
| --- | --- | --- | --- | --- |
| Python mode (`$`, `$$`) | `omp-composer-python-mode`: `omp.editor.python` | absent | D (high) | omp's kernel |
| Interactive console and its minimized row | `omp-console-minimized`: `omp.hud.job.icon`, `omp.overlay.console` | absent | D (high) | omp's console |
| Role-model track (Ctrl+P), fast-mode mark on the model | `omp.track*` in styles; `omp-activity` "⚡" | absent | D (high) | omp's model roles |
| Bar facts: goal/loop budget, session tree, hook status, collab, stream | `omp-composer-bar-custom`, `omp-composer-tree`, `omp-composer-folded-draft` | absent | D (high) | omp features |
| `@` scopes Models, MCP, SSH; `#` prompt actions; `#<n>` issue references | `omp-mention-bar`; `omp-panel-hotkeys` | absent | D (high) | omp features |
| HUD judge and downloads slots; queued jobs | `omp.hud.judge`, `omp.hud.downloads` (empty in every fixture); `fleet-jobs` `omp.hud.job.dot.queued` | absent | D (low) | omp features |
| Live voice mode and spoken bubbles | `omp-panel-hotkeys` `ctrl+l`; `omp.user.spoken` in styles | absent | D (high) | omp's voice mode |
| `->` / `=>` prefix to queue a draft | `S/src/kinds/editor.rs` (queue prefix) | Ctrl+Enter does the same | D (high) | — |

## Checked and at parity

- **Images:** paste gives a thumbnail chip with size and a remove target (`A/view/dock.rs:513-571`).
- **Audio, video, PDF:** drop, paste or `@` gives removable pills, sent as audio, resource or link (`A/prompt.rs:41-85`).
- **`@file`:** caret list, fuzzy match, Tab/Enter, sent as resource or link (`A/overlays/completion.rs`, `A/prompt.rs:120-153`).
- **`#` agent and chat mentions:** Tern's own menu serves any prompt composer, omp or ACP (`app/tern/src/view/delegate.rs:377-398`).
- **Slash completion and argument hints:** list plus ghost `input.hint` (`A/overlays/completion.rs:79-93,223-239`).
- **Prompt history:** ↑/↓ at the first/last line and Ctrl+R search (`A/composer.rs:457-476`, `A/app/input.rs:279-282`).
- **Draft editing and folding:** native edits, undo/redo, kill ring, multi-line, `maxLines` 18, fold when unfocused (`A/view/dock.rs:429-492`).
- **Effort chip:** ring folded into the model chip, click or ⇧Tab cycles; a separate `omp.composer.effort` chip is a rename.
- **Model and mode chips:** click or ⌥P, ⌥M (`A/view/dock.rs:577-628`).
- **Status fields:** model, context % meter, cost, plan limits (5h, 7d); session name as the placeholder (`A/app/render.rs:24-29`).
- **Git, path and PR:** Tern's own chips in any composer bar (`docs/src/protocol/documents.md:49-53`); the chat handles `session.move` (`A/view/dock.rs:436-439`).
- **Queue:** steer on Enter, follow-up on Ctrl+Enter, Edit ⌥↑ (`A/view/dock.rs:376-425`, `A/app/prompts.rs:49-124`).
- **Working row:** spinner, elapsed, label, Esc Stop (`A/view/dock.rs:338-373`). No omp fixture shows tokens in this row either.
- **HUD basics:** to-do checklist during a turn, agents and commands pill, two job rows with dot, elapsed and +N.
- **Tray basics:** card with name, elapsed, tool count, activity, model; Result/Log button; viewing header with Task link and Esc back; finished cards go to dots.
- **What's new:** `omp.changelog` card after an update and `/changelog` (`A/view/news.rs:19`); omp's `omp.welcome.new` exists only in styles.
- **Recent sessions on the welcome screen:** neither side has it (no omp role or fixture).
- **Hotkeys sheet:** `omp.hotkeys.*` (`A/overlays/help.rs`).
- **Question over the composer:** `omp.dock.dialog` versus `omp.editor.ask` is a difference of shape only.
- **Compaction in the HUD:** `omp.hud.compaction` is empty in every fixture; the ACP chat shows compaction in the transcript (`A/view/transcript.rs:560-572`).## Questions (`ask`)

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| No final review page before a multi-question ask is sent (answers list, "1 unanswered · Submit still sends the rest") | `omp-panel-ask-multi`, `omp-panel-ask-form`: `omp.ask.notice`, `omp.ask.answers`, tab `submit` | `overlays/ask.rs:848-860` (`advance` submits on the last field) | A | A Review step after the last tab | high |
| Cannot hide a question until ready and bring it back | `omp-panel-ask`: `omp.editor.ask.hidden`, `omp.ask.summary`, Hide/Show ⌥H | absent; `ask.rs:1062-1088` has only decline, cancel, submit | A | Parked state plus peek row; on phone this is also the grabber/"Later" (`kinds/ask_phone.rs:26-27` keys on `omp.editor.ask`, which ACP never emits) | high |
| No note on a chosen answer | `omp-panel-ask-form-notes`: `omp.ask.note`, Note `n`, `✎` detail; `tests/view.rs:5387` `omp.ask.note.editor` | absent (`omp.ask.note` in `ask.rs:942` is the schema description) | E | No elicitation field carries a per-option note; only the `<key>__other` text exists | high |
| No countdown that auto-answers the recommended option | `omp-panel-ask-multi`: `meter #…/timer` "Answers the recommended option when the time runs out" | absent | E | No agent sends a deadline with `elicitation/create` | high |
| No option previews, tables, figures or code blocks beside a question | `omp-ask-swipe`: `omp.ask.figure`, `omp.swipe.media`; renderer-only `omp.ask.preview`, `.table`, `.pre` (`omp-panels.css:2480-2502`) | absent; option is label plus detail (`ask.rs:960-980`) | E | Elicitation schemas carry title/description only | high |
| No context block above a question (heading and bullets of what the agent found) | `omp-panel-ask-form`: `omp.ask.section`, `omp.ask.heading`, `omp.ask.bullets` | one `md` message (`ask.rs:1039-1043`) | E | Schema has no per-question prose beyond `description` | low |
| Questions are not shown as an inline transcript card with all questions, folded ones with quick-pick pills and "1 of 5 answered" | `omp-ask`: `omp.ask.card`, `omp.ask.fold`, `omp.ask.pills`, `omp.ask.card.progress` | docked sheet, one question per tab (`ask.rs:866-880`, `:1059`) | A | Alternative card layout over the same fields | high |
| An answered elicitation leaves no question/answer record in the transcript | `omp-ask-swipe` @55: `omp.tool.ask` sections with `omp.tool.answer` | `app/input.rs:474-481` only responds; a card appears only when the agent has its own ask tool (`view/tools/agents.rs:466`) | A | Push a settled ask card on accept/decline | high |
| No swipe deck (keep/drop/skip cards, undo, pips, tally) | `omp-ask-swipe`, `omp-panel-ask-swipe`: `omp.swipe.*` | absent | E | No agent sends a card-deck question; an all-boolean form could map to it (A) | low |
| Typing in the composer does not skip the questions | `omp-ask-swipe` @48: placeholder "Answer above, or type here to skip the questions" | composer only borrows keys (`overlay.rs:281-296`); a submit steers or queues | A | Submit-while-asked declines the ask, then sends | low |

## Approvals

| Gap | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| A call that is neither a shell command nor a diff shows only its title (web fetch URL, MCP arguments, paths are invisible) | `omp-panels.css:5098-5107`: "the command … or the call's details", `omp.approval.details` | `overlays/permission.rs:279-311` returns command or diff, else nothing; the full text exists in `Told` (`:75-146`) but only as a prop | A | Render `told()` as a details block | high |
| No origin/reason lines above the command | `omp.approval.notes` (`omp-panels.css:5171`) | text content of the request is collected (`permission.rs:104-108`) but not drawn | A | Show the notes | high |
| Long commands are not capped with Show all / Show less | `omp-panels.css:5161` (`…/expand`), `omp.approval.code` eight-line cap | plain `ui::code` (`permission.rs:288`) | A | Capped list plus expand | low |
| A compound command is not split into segments | `omp.approval.segment`, `omp.approval.ps1` | absent | A | Reuse the transcript's shell view | low |
| No countdown on an approval | `omp.approval.timer` | absent | E | No agent sends a permission deadline | high |
| Cannot deny with a typed reason | `omp-panels.css:5105` "a draft's Enter denies" | reject has no text (`permission.rs:265-273`) | B | `RequestPermissionOutcome` has no reason field; reject, then send the draft as steer or prompt | low |
| Cannot edit the command before approving | assignment item; not found in any omp fixture or style | absent | E | No ACP field returns an edited input | low |

## Plan review

| Gap | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| No full-size plan reader with table of contents | `omp-panel-plan-review`: `omp.overlay.planReview`, `omp.plan.toc`, `omp.plan.body` | plan is Markdown in the tool card (`view/tools/agents.rs:785-795`) plus a permission sheet; Cursor gets a docked sheet (`overlays/plan.rs:134-170`) | A | Overlay with TOC from the plan's headings | high |
| No per-section notes (annotate, edit note, delete section, undo) | `omp-panel-plan-review` @3-5: `omp.plan.note`, hints `a`/`e`/`d`/`u` | Cursor only: one free-text reason (`plan.rs:171-185`); others none | B | Collect notes; send as `PlanOutcome::Rejected(reason)` for Cursor, as a follow-up prompt after reject for others | high |
| Cannot edit the plan text, in place or in `$EDITOR` | `omp-panel-plan-edit`: `doc [omp.plan.doc]`, "double-click to edit"; `externalEditor` ⌃G | absent | E | No agent accepts an edited plan back | high |
| No Copy plan | `omp-panel-plan-review`: `copyPlan` `c` | absent | A | Copy action | high |
| No model choice for executing the plan | `omp-panel-plan-doc`: `omp.plan.model` menu | absent | A | `SwitchModel` before answering; model options are already in session config | low |
| No approve variants (execute / compact context / keep context / save and quit) | `omp-panel-plan-review`: `omp.plan.options`; `omp-panel-plan-doc`: `omp.plan.approve` split | only the agent's own permission options, or Accept/Revise (`plan.rs:186-214`) | E | No client request compacts context or parks a plan | low |
| No way to reopen the latest plan (`/plan-review`) | `omp-autocomplete`: `plan-review` | absent | A | Keep the last plan; reopen the reader | low |

## Rewind

| Gap | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| Rewind is a list of prompts, not a walk through the transcript showing what is dropped | `omp-rewind`: `omp.rewind.here` "… 2 turns below dropped", `omp.rewind.bar` 8/10 | `overlays/picker/rewind.rs:10-46` | A | Rewind page over the transcript | high |
| Cannot continue from an assistant step; only from a user prompt | `omp-rewind`: "Continue from here", ↑/↓ step vs ←/→ user turns | `rewind.rs:22-24` filters `Entry::User`; `app/rewind.rs:39` needs `user_text` | B | Fork point at a reply; `fork_meta` takes a message id (`lib/acp/src/ext.rs:22-24`) | low |
| The old path is not kept as a branch; no branch strip, no session tree | `omp-rewind` @10: `omp.rewind.strip`, `omp.rewind.branch`; `omp-picker-tree`: tree picker with filter tabs, Label, Summarize & switch | `app/rewind.rs:50-57` forks or starts fresh; the old session is only in `/sessions` | C | Record parent/child between sessions in Tern's index (`sessions.rs`), then a tree picker | high |
| No per-turn "fork from here" (confirmed) | `rewind.rs:8` `omp.rewind.fork`; `/branch` in `omp-autocomplete` | `/fork` copies the whole session (`app/input.rs:368-398`) | A | `fork_session(id, Some(point))` already exists (`app/session.rs:271`) | high |
| No Undo after a rewind | `tern-surface/src/rewind.rs:27-29` (toast carries Undo) | absent | A | Reopen the previous session id | low |
| No filter while rewinding | `omp-rewind`: hint `f` filter | the picker's search covers it | — | parity | high |

File restore: no omp fixture or role shows restoring files on rewind; omp's rewind is conversation-only there, so nothing to match.

## Sessions

| Gap | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| No preview pane (folder, created, modified, size, first prompt, last answer) | `omp-picker-sessions`: `preview: side`, `omp.picker.title`, `kv`, section "Conversation" | cards with title, time, folder only (`overlays/picker.rs:771-806`) | E | `session/list` returns id, cwd, title, updatedAt only; Tern's index could store the first prompt for indexed agents (C) | high |
| No rename | `omp-picker-sessions`: action `rename` F2; `/rename` | absent (`picker.rs:630-647`) | E | No ACP rename; for index-backed agents `sessions.rs:87` could retitle (A) | high |
| No pin/unpin | action `pin` alt+k; `/pin`, `/unpin` | absent | C | Pin flag in Tern's session state | high |
| No status dot, fork badge, size column, first prompt as subtitle | `omp-picker-sessions` items: `dot`, `badges: fork`, `facts.size`, `detail` | absent | E | Not in `SessionInfo` | high |
| No session info panel (id, file, context meter, provider, message/token/cost totals, LSP and MCP servers) | `omp-panel-session-info`: `omp.overlay.sessionInfo`, `omp.info.*` | absent | A | Id, cwd, agent version, model, mode, context used/size, cost (`transcript.rs:175-197`) and transcript counts are held; LSP list and token split are not (E) | high |
| Cannot delete the current session and start new (`/delete`) | `omp-autocomplete`: `delete` | delete only from the picker (`picker.rs:1019-1024`) | A | Command over `Effect::DeleteSession` | low |
| No command to move the session or change its extra folders (`/move`, `/add-dir`, `/remove-dir`, `/dirs`, `/wt`) | `omp-autocomplete` | move exists only as a dock action (`app/input.rs:416`, `app/session.rs:511`) | A | Commands over `reopen_in`/`move_session`; a worktree needs Tern (C) | low |

## Pickers

| Gap | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| Model rows show no intelligence, speed, context or price columns, no free/reasoning/vision badges | `omp-picker-switch`: `columns` Int, t/s, Ctx, $/M; `facts`, `badges` | `facts: Map::new()` (`picker.rs:276`, `:452`) | E | Agents send name and description only | high |
| No model detail pane (id copy, context, compaction point, fallback chain) | `omp-picker-models`: `preview: side`, `kv` | absent | E | Same | high |
| No Recent group in the model list | `omp-picker-models`: `order` group `recent` | absent | A | Remember picks per agent | low |
| No price-vs-intelligence chart | `omp-picker-frontier`: `chart` | absent | E | Same | high |
| `/copy` copies only the last answer; no picker of turns and code blocks | `omp-picker-copy`: timeline picker, `omp.picker.block` (whole message, bash command, result) | `app/commands.rs:167-184` | A | Picker over transcript entries | high |
| Prompt history shows no time or folder | `omp-picker-history`: `detail` folder, `facts.when` | text only (`picker.rs:599-626`; `history.rs` stores bare strings) | A | Store time and cwd with each prompt | high |
| No `/effort` command or level picker with depth bars | `omp-panel-selector`: "Thinking level", `depth` bar; `/effort` | slider in the model switcher, Shift+Tab, `/config` | A | Small command | low |
| No chat preferences sheet (searchable pages, changed marks) | `omp-prefs-sheet`: `prefs` pages Appearance…Plugins; `omp.prefs.search` | `/config` lists the agent's options only (`picker.rs:488-530`) | C | Chat-level settings (tool output default, queue mode, images) belong in Tern settings | high |
| No theme picker in chat | `omp-picker-theme`, `omp-panel-selector` "Theme" | absent; chat follows Tern's theme | C | Tern setting, not the chat's | low |

## Panels and flows

| Gap | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| No `/usage` panel (confirmed): quotas per window with meters and reset times, limits table, Refresh | `omp-panel-usage`: `omp.overlay.usage`, `omp.usage.window`, `omp.usage.limits`, Refresh `r` | only composer chips (`omp.composer.rate`, `.usage`); data in `app/quota.rs`, `ext.rs:252-400` | A | Panel over quota pools and rate limits; Refresh = `quota/status` (`requests.rs:53`) | high |
| No spend history (year, 30 days, busiest day, activity heatmap) | `omp-panel-usage`: `omp.usage.stats`, `omp.usage.activity` | absent | C | Tern must record per-turn cost over time | high |
| No `/context` panel (confirmed) | `omp-panel-report`: `omp.context.cats`, `omp.context.room` | ring chip only (`omp.composer.context`) | E | No agent sends a per-category breakdown; used/size, cost and per-model tokens (`ext.rs:194-220`) allow a reduced panel (A) | high |
| No background-jobs panel (tabs per job, live output, follow, log source, exit code) | `omp-panel-jobs`: `omp.overlay.jobs`, `omp.jobs.*` | job rows above the composer only (`view/dock.rs:197-330`) | A | Panel over running/background tool calls and their terminal output | low |
| Subagent roster lacks cost/tokens/context columns, an Activity tab, a detail pane | `omp-panel-agent-hub`: columns Cost/Time/Req/Tools/Tok, tabs Agents/Activity, `omp.hub.activity` | `overlays/roster.rs:1-4`: task, status, tool count, time | A | Activity and pane from child transcripts; cost/tokens per child are not sent (E) | low |
| No on-demand sign-in command | `omp-picker-login`: `/login` provider picker with status | sheet opens only on an auth error or a card button (`app/sign_in.rs:52-70`, `app/input.rs:363`) | A | `/login` → `open_auth()` | high |
| No side question while the agent works (`/btw`) or its history | `omp-btw`, `omp-panel-btw-history`: `omp.btw.*` | absent | B | `session/fork` plus a prompt in the fork, shown as a note; only for agents that fork | low |
| No pause/resume of all agents | `omp-panel-pause`: `omp.overlay.pause` | absent; only cancel | E | No ACP pause | high |
| No add-MCP-server wizard | `omp-panel-mcp-add`: `omp.mcpAdd.*` | absent; servers are passed at session open (`app/session.rs:31`) | C | Tern settings UI | high |
| No diff/text annotation panel that turns notes into a prompt | `omp-panel-code-review`, `omp-panel-annotate-text`: `omp.review.*` | absent | C | Tern-side diff source and note collector | low |
| No multi-line answer editor with external-editor handoff | `omp-panel-hook-editor`: `editor`, "Open in editor" ⌃G | single field input (`ask.rs:947-958`) | A | Editor node for long string fields | low |
| Pasting a secret into the composer is not caught | `omp-panels.css:4934-4936`, `omp.secret-paste.*` | absent | D | Depends on omp's secret store | low |

D, omp-only: spotlight (`omp-panel-spotlight`), advisor (`omp-panel-advisor`), tape (`fleet-tape`), agent definitions and hub tags (`omp-panel-agents-config`, `omp-panel-agent-hub-tags`), autoresearch, setup wizard (`omp-setup`), console and debug stream, cleanse board, `/tan` tangents, rate-limit reset spending and account pinning (`omp-panel-selector`), model roles/assign/Task-Main toggle (`omp-picker-models-roles`, `-assign`), fireworks.

## Slash commands

omp offers 94 commands plus six aliases in the `omp.autocomplete` lists of `omp-autocomplete` and `omp-composer-slash`. ACP has 16 (`app/commands.rs:23-40`). Any other `/name` goes to the agent as prompt text (`commands.rs:98-103`, `:228-243`), so "agent" below means it works only if that agent advertises the command.

Covered: `model`/`switch`/`models`, `plan` (via `/mode`), `settings` (partly, `/config`), `resume` (`/sessions`), `new`, `fork`, `rewind`/`branch`, `copy` (reduced), `changelog`, `hotkeys` (`/help`), `logout`, `exit`, `quit`, `hub`/`subagents` (`/agents`), `debug` (partly, `/log`), `queue` (Ctrl+Enter).

| omp commands with no ACP counterpart | Could an ACP agent or the chat serve it? | Class |
|---|---|---|
| `usage`, `context`, `jobs`, `session`, `login`, `effort`, `open`, `export`, `dump`, `retry`, `restart`, `delete`, `move`, `dirs`, `add-dir`, `remove-dir`, `loop` | Yes, by the chat from data or requests it already has | A |
| `tree`, `pin`, `unpin`, `wt`/`worktree`, `mcp`, `stats`, `trace`, `share`, `git` | Only with Tern work (session index, worktrees, settings, usage log; Tern has its own git block) | C |
| `btw`, `plan-review` | Chat logic over fork / the kept plan | B / A |
| `compact`, `clear`, `handoff`, `shake`, `init`, `review`, `memory`, `skills`, `plugins`, `marketplace`, `reload-plugins`, `security`, `green`, `annotate`, `commit`, `goal`, `guided-goal`, `fast`, `slow`, `extended-context` | Agent only: forwarded if advertised (Claude Code and Codex name some); `fast` and `extended-context` may appear as `/config` options | agent |
| `rename` | No ACP rename; the index could retitle for indexed agents | E |
| `pause`, `tools`, `force`, `todo` (modify), `forget-approvals`, `fresh` | No: no ACP request pauses, lists or forces tools, edits the agent's plan, or clears its stored grants | E |
| `setup`/`providers`, `extensions`/`status`, `agents` (definitions), `advisor`, `modelpreset`, `prewalk`, `ratchet`, `vibe`, `skillful`, `computer`, `browser`, `collab`, `join`, `leave`, `live`, `record`, `tan`, `omfg`, `cleanse`, `autoresearch`, `ssh`, `local` | No: omp's own features | D |

## Keyboard shortcuts

omp: `omp-panel-hotkeys` (`omp.overlay.hotkeys` tables). ACP: `overlays/help.rs:20-51`, `app/input.rs:71-98`, `composer.rs:234-300`.

| omp key | Action | ACP chat | Class |
|---|---|---|---|
| alt+shift+L / alt+shift+C | Copy current line / whole prompt | absent | A |
| ctrl+P / shift+ctrl+P | Cycle models | absent (alt+P opens the picker) | A |
| ctrl+T | Toggle thinking blocks | bound to the to-do list (`input.rs:83`); no thinking toggle | A |
| ctrl+shift+O | Toggle tool activity visibility | absent (ctrl+O expands outputs) | A |
| ctrl+G | Edit message in external editor | absent | A |
| F5 / alt+R | Retry last failed turn | absent as a key (retry is a turn action, `input.rs:326`) | A |
| alt+A / ctrl+S / double-tap ← | Open the agent hub | no key (`/agents` only) | A |
| ctrl+Z | Suspend to background | is undo (`composer.rs:269`) | A |
| alt+L | Reset terminal display | absent | A |
| ctrl+D with a draft | Delete char forward | same; help lists only the exit (`help.rs:49`) | parity |
| alt+M | Model picker that sets roles | cycles mode | D |
| alt+shift+P | Toggle plan mode | alt+M cycles modes | parity |
| hold Space / ctrl+L | Speech-to-text / live voice | absent | D |
| `!`, `!!`, `$`, `$$` | Run bash / Python from the prompt | absent | D (the chat could run a Tern shell: C) |
| `#<n>`, `#` | Issue/PR reference, prompt actions | absent | D / A |
| alt+H, `n` (in an ask) | Hide question, note | absent | see Questions |

ACP-only keys: ctrl+Enter/ctrl+Q follow-up, alt+↑ unqueue, alt+T, `?`, ctrl+Y, ctrl+J.

## Checked and at parity

- Single-choice questions: option rows with detail, Recommended mark, digits, Space/Enter (`ask.rs:960-980`, `:1133-1143`).
- "Other" free-text answer (`ask.rs:705-728`) and multi-select checkboxes (`:972-974`).
- Several questions as tabs with ✓ on answered ones (`ask.rs:883-913`); multi-field forms with required marks and per-field validation.
- Skip/Decline and Cancel (`ask.rs:780-794`); secret fields masked.
- Approval basics: title, shell command or diff, the agent's own choice set including always-allow options, Enter/Esc/digits (`permission.rs:340-420`).
- Cursor plan sheet: overview, Markdown, phased todos, Accept / Revise with reason / Cancel (`overlays/plan.rs`).
- Sessions: list with day groups, search, this-folder / all-folders on Tab, paging, delete with confirm, resume, startup picker (`picker.rs:534-556`, `:1006-1060`).
- Model switcher with search, groups and thinking slider; legacy models (`picker.rs:414-460`). Mode picker and alt+M cycle.
- Prompt-history search on ctrl+R; Esc Esc rewind to a prompt with its text back in the composer.
- Sign-in: method list, masked API key, URL/device-code sheet with copy, open and waiting state (`overlays/auth.rs`, `overlays/link.rs`); sign-out confirm.
- Hotkeys/help sheet (`omp.overlay.hotkeys`), changelog, whole-session fork into a pane, subagent roster open/stop.
- Phone: the ACP ask and permission are styled in `omp.dock.dialog` (`omp-phone.css:526-529`); pickers share `picker_phone.rs`.

Not checked: ACP agents' advertised command lists (no agent was launched). `omp.approval.*`, `omp.secret-paste.*` and `omp.hook-select.*` have no fixture, so those rows rest on stylesheet comments.# ACP chat back end: protocol coverage, per-agent data, and what the chat reports to Tern

The chat implements nearly all of ACP schema 1.13.0 (`Cargo.lock:124-125`); the gaps are mostly in what it tells Tern, not in what it reads from agents. Nothing was built, run or edited.

**Adapter packages were not read.** The requested `find` timed out twice (300 s and 240 s) with no output. Narrower searches of `~/.cache`, `~/.local` and `~/Library/{Application Support,Caches,pnpm,Preferences}` found neither `claude-agent-acp*` nor `codex-acp*`. The pins are `0.118.1` and `2.13.0` (`lib/acp/src/catalog.rs:143-160`). Adapter-side claims therefore rest on repo fixtures and `lib/acp/src/ext.rs` only.

**Path prefixes:** `S/` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/agent-client-protocol-schema-1.13.0/src/v1/`, `C/` = `app/tern-acpchat/src/`, `L/` = `lib/acp/src/`, `T/` = `app/tern/src/`, `F/` = `app/tern/goldens/fixtures/`.

## 1. Protocol coverage

Compiled schema features are `unstable_session_fork`, `unstable_plan_operations`, `unstable_subagents` (`Cargo.toml:147`). Rows with Class `–` are fully handled.

| Protocol item | Schema | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| `initialize`, version check, `clientInfo`, `agentInfo` | `S/agent.rs:37,114` | handled: `C/app/agent.rs:355-362`, `C/app/answers.rs:72-93` (disconnects when not V1) | – | – | high |
| `authenticate`, `logout`, auth methods (`agent`, `terminal`) | `S/agent.rs:563-572,5040,5077` | handled: `C/overlays/auth.rs:116-150`, `C/app/input.rs:486-510`, gate `C/app/agent.rs:139` | – | – | high |
| `session/new` with `cwd`, `additionalDirectories`, `mcpServers` | `S/agent.rs:803-818` | handled: `C/app/session.rs:286-300,348-394` | – | – | high |
| `session/load`; `session/resume` | `S/agent.rs:991,1380` | load handled (`C/app/session.rs:425-442`); resume partly: opens with a "resumed without showing earlier messages" notice (`C/app/answers.rs:161-175`) | E | `session/resume` replays nothing; an agent that resumes but cannot load sends no history | high |
| `session/fork` (whole session, and cut at a message) | `S/agent.rs:1182`; cut meta `L/ext.rs:782-800` | partly: `/fork` copies the whole session into a new pane (`C/app/input.rs:368-396`, `ForkRequest` has no cut point, `C/lib.rs:45-51`). The cut is used only by rewind (`C/app/rewind.rs:46-55`, `C/transcript.rs:1510`) | A + C | "Fork from here" per turn: pass `fork_point` through `ForkRequest` and the daemon's fork (`T/daemon/server/fork.rs:80`) | high |
| `session/list` (`cwd`, `cursor`, `title`, `updatedAt`) | `S/agent.rs:1660-1731,1872-1896` | handled: `C/app/session.rs:98-106,557-566`, `C/overlays/picker.rs:794-823`. The picked row's title is not adopted (`Effect::Load`, `C/app/input.rs:519-531`) | A | Set the session title from the picked `SessionInfo.title` | high |
| `session/close`, `session/delete` | `S/agent.rs:1568,1786` | handled: `C/app/session.rs:548-554`, `C/app/agent.rs:446-463`, `C/app/input.rs:482-485` | – | – | high |
| `session/set_mode`, `session/set_config_option` (select, grouped, boolean), legacy `session/set_model` | `S/agent.rs:2096,2653,2423-2448` | handled: `C/app/session.rs:872-929,827-838`, `C/config.rs:9-43`. `model_config` options appear only in `/config` (`C/config.rs:29-32`) | A | Surface `model_config` options next to the model chip | high |
| `session/cancel`, `$/cancel_request` both ways | `S/agent.rs:5061`, `S/protocol_level.rs:18` | handled: `C/app/prompts.rs:543-571`, `L/client.rs:171-175,316-322`, `C/app/events.rs:205` | – | – | high |
| Prompt content out: text, image, audio, resource, resource_link; `promptCapabilities` | `S/content.rs:38-55`, `S/agent.rs:4870-4888` | handled: `C/prompt.rs:41-84,101-186`, image limits `C/app/prompts.rs:153-176`. Retry resends text only (`C/app/rewind.rs:15-25`, `attachments: Vec::new()`) | A | Keep the user card's images and media on retry | high |
| Content in: `user_message_chunk`, `agent_message_chunk`, `agent_thought_chunk` | `S/client.rs:105-109,1955` | partly: agent audio is dropped (`C/transcript.rs:1746`); non-text thoughts dropped (`:1127`); a user chunk during a live turn is dropped (`:1567`) | B | An audio chip for agent audio; show user messages arriving mid-turn | high |
| `session/request_permission` and its four option kinds | `S/client.rs:2331-2339,2394-2405` | handled: `C/app/events.rs:171-175`, `C/overlays/permission.rs:222-251`, cancelled outcome `C/app/requests.rs:226-228` | – | – | high |
| `fs/read_text_file` (`line`, `limit`), `fs/write_text_file` | `S/client.rs:2565-2575` | handled: `L/host.rs:436-497`; can be refused per launch (`C/app/agent.rs:343-345`, `L/client.rs:277-285`) | – | – | high |
| `terminal/create`, `output`, `wait_for_exit`, `kill`, `release` | `S/client.rs:2698-2725` | handled: `L/host.rs:225-320` | – | – | high |
| `tool_call`, `tool_call_update`: content (content, diff, terminal), locations, kinds, status | `S/tool_call.rs:29-73,473-495,546-556,739-746` | handled: `C/transcript/tools.rs:70-175`, `C/model.rs:653,733-741`, `C/view/tools/files.rs:199-225,703`. `think` draws as a generic tool card (`C/model.rs:741`) | A | Cosmetic only | high |
| `plan`, `plan_update` (items, markdown, file), `plan_removed` | `S/plan.rs:33,109,155,361` | handled: `C/transcript.rs:1152-1159`, `C/transcript/plans.rs:110-112`, priority `C/view/tools/todo.rs:317` | – | – | high |
| `available_commands_update`, `current_mode_update`, `config_option_update` | `S/client.rs:132-138,2086-2158` | handled: `C/transcript.rs:1179-1190`, hint `C/overlays/completion.rs:77-90` | – | – | high |
| `session_info_update` (`title`, `updatedAt`) | `S/client.rs:1785-1795` | partly: title handled (`C/transcript.rs:1191-1201`, `C/app/events.rs:157-166`); `updatedAt` unused. The pane title is written only here and on `/new` (`C/app/answers.rs:134`), so it stays the old session's after loading another | A | Reset the pane title on every session switch | low |
| `usage_update` (`used`, `size`, `cost`); `PromptResponse.usage` | `S/client.rs:1848-1857`, `S/agent.rs:3455-3476` | partly: context meter and cost shown (`C/transcript.rs:1203-1221`, `C/view/dock.rs:447-465,708-716`); `thoughtTokens` not read (`C/transcript.rs:2367-2376`); no `/usage` or `/context` panel | A | A usage panel from data already held; a per-category context breakdown is E (no agent sends one) | high |
| `notice`, `compaction_update`, `compaction_summary_chunk` | `S/client.rs:726,828,899` | handled: `C/transcript.rs:1163-1178`, `C/transcript/plans.rs:10`; advertised `C/app/agent.rs:66-74` | – | – | high |
| `subagent_update`, `session_message`, `session_message_chunk`, `capabilities.cancel` | `S/client.rs:198,244,960-999,1190-1200` | handled: `C/transcript.rs:976-988,1160-1162,1832-1838`, `C/transcript/relays.rs:56`, stop `C/app/input.rs:551-557`. `requires_action` is only a "needs input" note | A | Report a subagent waiting on the user as blocked | high |
| Stop reasons (five) | `S/agent.rs:3422-3440` | handled: `C/transcript.rs:1249-1267`, `C/app/prompts.rs:177-187` | – | – | high |
| Elicitation: form (five property types, formats), URL, `elicitation/complete`, scopes | `S/elicitation.rs:41,969,1490,1641,1915` | handled: `C/app/events.rs:176-204,259-275`, `C/overlays/ask.rs:234-325`, `C/app/requests.rs:156-176` | – | – | high |
| MCP servers at `session/new` (stdio, http, sse) | `S/agent.rs:2763-2998,4951-4961` | handled: `C/app/session.rs:31-55` | – | – | high |
| Not compiled: `providers/*`, `mcp/message` (MCP over ACP), `systemPrompt`, protocol v2 | `S/agent.rs:5113-5119,828,2780` | ignored (`Cargo.toml:147`). Claude's system prompt goes through forwarded `_meta` instead (`C/lib.rs:121-127`) | E | No fixture shows an agent using these | low |
| `_meta` | everywhere | read: list under table 2. Sent: `terminal_output`, `terminal-auth` (`C/app/agent.rs:46-51`); `claudeCode.options.thinking` (`:98-101`); fork cut; steering; api-key. Never read: `_meta` on session responses, commands, `session/prompt` | – | – | high |

## 2. Per agent

| Agent · data | Evidence it is offered | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| Claude · consumed | fixtures `C/view/tools/agents.rs:1288-1380,1507-1573`, `files.rs:1143-1277`, `shell.rs:650-846` | `claudeCode.toolName`, `parentToolUseId`, `toolResponse` (`C/model.rs:660-682`); `terminal_info`/`terminal_output`/`terminal_exit` (`C/transcript.rs:2335-2362`); `_claude/rateLimit` (`L/ext.rs:262-311`); `_meta.quota` (`L/ext.rs:221-247`); steering, `_auth/status_update`, `quota/status`, `subagent_spawned` (`L/ext.rs:65,335,420`); compaction (`agents.rs:1378-1380`); background shells (`C/transcript.rs:1077-1090`) | – | – | high |
| Claude, Codex · reasoning tokens | `reasoningOutputTokens` in `_meta.quota` (`L/ext.rs:916`) | parsed into `Quota.reasoning` (`L/ext.rs:204,244`), read nowhere in the chat | B | Add to the turn footer's token breakdown | high |
| Claude · subagent usage | `toolResponse.usage` on Task (`C/view/tools/agents.rs:1572`) | only `totalTokens`, `totalToolUseCount`, `totalDurationMs` are read (`agents.rs:70-74`) | B | Per-subagent context fill; the fixture shows only an empty `usage: {}`, so its fields are unobserved | low |
| Claude · hooks, checkpoints/file rewind, retries, context breakdown | none in any fixture; adapter `dist` not readable | absent; rewind restores the conversation only (`C/app/rewind.rs:36-58`) | E | No observed adapter output carries these `[INFERENCE]` | low |
| Codex · consumed | fixtures `files.rs:1292-1380`, `shell.rs:745-800`, `agents.rs:1392-1416,1741`, `C/transcript/tests/subagents.rs:911`, `C/overlays/ask.rs:1364-1386` | `_meta.codex` error, `willRetry`, closed, archived (`C/transcript.rs:1630-1665`); form hints `isSecret`/`isOther`/`questionId` (`C/overlays/ask.rs:173-180`); `is_mcp_tool_call`, `tool_name` (`C/model.rs:677,813`); `mcp_output_delta` (`C/view/tools/generic.rs:53`); guardian review (`agents.rs:1080-1152`); collab threads (`C/transcript.rs:965-1030`) | – | – | high |
| Codex · thread status | `_meta.codex.threadStatus {type, activeFlags}` (`L/ext.rs:538-548`) | parsed into `CodexStatus.thread` (`L/ext.rs:515`), never read | B | Show the thread's waiting flags in the working row and status report | high |
| Codex · legacy collab subagents | `rawInput.receiverThreadIds` / `agentThreadId` (`C/model.rs:717-721`) | no tray card: `track_task` returns for calls that claim threads (`C/transcript/subagents.rs:329-338`); their updates only nest under the call (`C/transcript/tools.rs:365-371`) | A | Register a tray agent per receiver thread | high |
| Cursor · consumed | `cursor/ask_question`, `create_plan`, `update_todos`, `task`, `generate_image` (`L/ext/cursor.rs:19-27`) | all five handled: `C/app/events.rs:321-420`, `C/transcript/tools.rs:234-300` | – | – | high |
| Cursor · subagent id, reference images | `agentId` (`L/ext/cursor.rs:329`), `referenceImagePaths` (`:365`) | parsed, never read | B | A resume/continue affordance on the task card; show the reference images | high |
| Antigravity · consumed | fixtures `agents.rs:1631-1693`, `files.rs:1428-1474`, `shell.rs:866-903`, `todo.rs:569`, `C/app/tests.rs:946-1070` | `update_steps` as the plan (`L/ext.rs:626-655`); steering by a second prompt (`L/ext.rs:78-88`); saved model (`C/agy.rs:30-39`); child sessions read from its local store (`C/agy.rs:54-336`); `agy usage` quota (`C/agy/quota.rs:1-40`) | – | – | high |
| Antigravity · turn usage | `agentCapabilities._meta.antigravity.turnUsage: true` (`L/ext.rs:848`, agy 1.6.1's answer) | never read; its payload shape is not in any fixture | B | Capture one live `session/prompt` answer, then feed the turn footer and context meter | low |
| Copilot | no fixture; no adapter-specific parsing anywhere | only CLI-flag forwarding (`T/acp/typed/grammar.rs:675-689`) and a quota provider id that applies only if it advertises `agentCapabilities.quota` (`C/app/quota.rs:59`) | E | No observed Copilot-specific data | low |
| Vibe | `vibe-setup` terminal auth (`C/overlays/auth.rs:710-723`); the test comment at `C/app/tests.rs:307` treats Vibe as taking no HTTP/SSE MCP | terminal sign-in handled (`C/overlays/auth.rs:104-113`); nothing else specific | E | No observed Vibe-specific data | low |
| All agents without `usage_update` | the context meter needs `used` and `size` (`C/view/dock.rs:447`) | no meter and no session cost for them | E | The agent must send `usage_update`; no fixture shows Copilot, Vibe or Cursor sending one | low |

## 3. What the chat reports to Tern

### What the ACP chat sends

- **Program status (OSC 7501):** `state` idle/working/blocked/done/error, `kind` permission or question, `app` = agent id, `msg` on blocked and error only, `model`, `tokens` (`C/osc.rs:41-141`, `C/app/prompts.rs:236-265`). Cleared on session switch and exit (`C/osc.rs:23`).
- **Progress ring (OSC 9;4):** indeterminate while a turn runs (`C/osc.rs:19-21`).
- **Title (OSC 2):** from `session_info_update.title` (`C/app/events.rs:157-161`) and the agent name on `/new` (`C/app/answers.rs:134`).
- **Session id:** user variable `tern_acp_session=<agent>:<id>` (`C/osc.rs:203-211`, `C/app/session.rs:639`) and the signed resume record OSC 7577 (`C/osc.rs:219-266`, `C/app/session.rs:618-626,681-691`).
- **Folder (OSC 7)** `C/osc.rs:285`; **clipboard (OSC 52)** `:290`.
- **TSP:** hello with app, version and features edit/undo/send, and an inline surface with role `omp.session` (`C/app.rs:104-113`); render, focus, reveal, blob, close (`C/app/render.rs:188-197`, `C/app/commands.rs:342`, `C/app/agent.rs:432`).
- **Read off the surface by Tern:**
  - model: `omp.composer.model`, `C/view/dock.rs:582`
  - context %: `omp.composer.context` with its "N of M tokens" title, `:455-463`
  - session cost: `omp.composer.usage`, `:711`
  - turn tokens, duration, cost: `omp.turn.usage`, `C/view/transcript.rs:633-644`
  - working label, which is the plan's in-progress entry: `C/app/render.rs:124-137`
  - subagent count and cards: `omp.hud.seg`, `omp.tray.card`, `C/view/dock.rs:258-262`, `C/view/tray.rs:93-100`
  - approvals and questions: `omp.overlay.permission` with a `request` prop, `omp.overlay.ask`, `C/overlays/permission.rs:393-394`
  - `startError`: `C/view/dock.rs:497`
  - quota snapshot `ternQuota`: `C/app/render.rs:185`, read at `T/view/widgets/chat_usage.rs:9`

### What omp reports that the ACP chat does not

| Gap (in user terms) | omp evidence | ACP chat today | Class | What it needs | Conf |
|---|---|---|---|---|---|
| "Needs you to sign in" never reaches the inbox | `kind=auth` feeds the Sign-ins group (`T/needs.rs:71-80`, `lib/term/src/status.rs:537`; test input `T/view/needs/mod.rs` `state=blocked:kind=auth:app=omp`) | status kinds are permission and question only (`C/osc.rs:70-85`); the sign-in sheet opens with no blocker (`C/app/sign_in.rs:61-79`) | A | Add `Kind::Auth`; report blocked while the auth sheet is open | low |
| A browser sign-in link is filed as a question | same; omp's `msg` carries the device code | URL elicitation reports `Kind::Question` (`C/app/input.rs:617-623`) | A | Report `kind=auth` with the code or link as `msg` | low |
| Plan approvals are not filed under Plans | `F/needs-plan.jsonl` role `omp.overlay.planReview`, read at `T/attention.rs:1139-1158` | Cursor's plan sheet uses `omp.overlay.ask` (`C/overlays/plan.rs:188`); Claude's ExitPlanMode arrives as a permission | A | Give plan sheets the `omp.overlay.planReview` role with approve/deny buttons | high |
| No "what it is doing" or "what it finished" line | `msg` is read for inbox work rows (`T/view/inbox.rs:1365-1368`), live activities (`T/view/push/live.rs:216-219`) and the park digest (`T/view/park/digest.rs:664`); omp samples with `msg` on working/done exist only as Tern test input (`T/view/vtabs.rs`) | `msg` only on blocked and error (`C/osc.rs:122-127`) | A | Send the working label or running tool as `msg` while working, and the reply's first line on done | low |
| No per-subagent or per-job status records | child records `id=…` feed the step and subagent count (`T/agent_snapshot.rs:118-126,828-842`); omp sample only as test input (`T/view/vtabs.rs` `id=jobs/1`) | no `id` field at all (`C/osc.rs:103-141`) | A | One child record per running subagent and background job | low |
| Agent inspector lacks the subagent's last call, outcome, failure reason and recent events | `omp.tray.call`, `.outcome`, `.why`, `.peek`/`.tail`/`.ev`, card props `acted`, `waiting` (`T/view/inspector/model.rs:366-372,438-450,471-494`); `F/fleet-glance.jsonl` | card has status, name, model, plain `omp.tray.doing`, tools, time, `look:false` (`C/view/tray.rs:86-108`) | A | Emit those parts from the child calls the transcript already holds | high |
| No steer, stop or kill from a subagent's card | card `actions.menu` ids `agent.steer`, `tray.stop`, `tray.kill` (`F/fleet-glance.jsonl`; `T/view/inspector/model.rs:520-545`) | stop exists only in the `/agents` roster (`C/overlays/roster.rs:82,113`) | A (stop) / E (steer, kill) | Offer `tray.stop` on cancellable cards; the compiled schema has no way to steer or kill a child | high |
| No per-subagent context %, cost or request count | agent row `stats {requests, context, contextLabel, cost}` (`F/fleet-thread-omp.jsonl`), `omp.tray.stats` | `stats {tools, tokens, took}` only (`C/view/tools/agents.rs:70-74,172`) | E | No agent sends per-subagent context or cost | high |
| Sessions from agents that never send a title stay untitled | omp titles its pane (`F/needs-plan.jsonl` pty `OSC 2`) | title only from the agent (`C/transcript.rs:1195-1198`); the index keeps `None` (`C/sessions.rs:86-106`) | A | Derive a title from the first prompt when none arrives | high |
| Tern cannot read an ACP chat's transcript file | `omp_session_file` (`T/session/shell_events.rs:18`) drives moving a tab to the cloud (`T/cloud/job.rs:1010-1021`, `T/cloud/back.rs:684`), session links (`T/view/session_link.rs:407`) and the plugin agents row (`T/plugins/cx/agents.rs:256`) | reports `<agent>:<id>` only (`C/osc.rs:209`) | C | Teach those features the ACP handle | high |
| An ACP chat's output does not keep the host awake | keepalive counts only omp panes (`T/daemon/server.rs:2454-2461`) | – | C | Include `Handle::Acp` panes | high |
| A sleeping ACP pane is not recognised by its saved session | asleep-pane agent test and title read only `omp_session_file` (`T/session/pane.rs:1311-1317,1532-1538`) | `acp_session` is saved (`T/daemon/wire/state.rs:266`) but unread on the window side | C | Read `acp_session` there too | low |
| Usage widgets are empty for agents without a quota API | omp: `omp usage --json` on the host (`T/daemon/omp.rs:35-45`) | `ternQuota` only when the agent advertises quota or is Antigravity (`C/app/quota.rs:26-70,72-94`) | E | Copilot, Vibe and Cursor send no quota in any fixture | low |
| omp-only (grouped) | inference through `omp auth-gateway` and the hosted Carly (`T/daemon/omp.rs:22-33,51`); omp's own palette via the `t` verb (177 lines in `F/omp-*.jsonl`); screen surfaces `omp.rewind`, `omp.app.setup` | absent | D | – | high |

## Checked and at parity

- **Working / blocked / done / error / idle states and the progress ring:** same record fields Tern reads (`T/agent_snapshot.rs:90-141`).
- **Model and vendor:** OSC 7501 `model=` plus `omp.composer.model`.
- **Tokens:** OSC 7501 `tokens=`, `omp.turn.usage`, and the context meter title Tern parses (`T/agent_snapshot.rs:940-953`).
- **Finished-turn receipt:** edit cards carry `+N −M` (`C/view/tools/mod.rs:693`), status and target.
- **Approvals and questions:** same overlay roles; the ACP permission adds a `request` prop with `once` and `complete`.
- **Subagent count:** tray cards with `item`, `ref`, `status`, with the `omp.hud.seg` fallback.
- **Resume after sleep or restart:** OSC 7577 plus `tern_acp_session`; the daemon restores both handles (`T/daemon/server/hibernate.rs:1160-1163`).
- **Folder following (OSC 7) and the folder chip's `session.move`:** `C/view/dock.rs:435`.
- **Start failures:** `startError` is read by Tern (`T/plugins/ops/agents.rs:353-359`).
- **Cursor's extension:** all five methods handled.
- **Permission option kinds, stop reasons, elicitation, fs, terminals, plans, notices, compaction, schema subagents:** fully handled, as in table 1.