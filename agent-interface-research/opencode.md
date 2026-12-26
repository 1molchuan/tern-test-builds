# opencode (v2.4.0 installed) research for Tern

Nothing was run against a model: every verdict comes from reading source at tag `v2.4.0`, the OpenAPI document, `--help` output and GET requests (field names only). ACP behaviour is therefore "verified (source)" but untested live.

**Sources**
- Repo: `https://github.com/anomalyco/opencode` (not `sst/opencode`). Tags read: `v2.4.0` (2026-11-23, installed), `v2.6.7` (2026-12-22, "latest"), `dev` 990ce89 (2026-12-25). Clone at `/tmp/tern-probe/OpencodeResearch/src`.
- Citation prefixes, all `…/blob/v2.4.0/packages/`: `A/` = `cli/src/acp/`, `C/` = `core/src/`, `S/` = `schema/src/`, `P/` = `protocol/src/groups/`, `CLI/` = `cli/src/`.
- ACP SDK pinned by opencode: `@agentclientprotocol/sdk` 1.6.0 (`cli/package.json:29`).
- OAS = the OpenAPI document, saved at `/tmp/tern-probe/OpencodeResearch/openapi.json` (178 operations, 541 schemas). `/doc` returns the web app HTML and a bare `curl /openapi.json` returns 401; `opencode api GET /openapi.json` works.
- Docs: `https://opencode.ai/docs/cli/acp.md`. It describes the latest version, not 2.4.0.
- The shipped binary is the Bun/TypeScript CLI (it contains the `cli.acp.turn` span names). `packages/cli-rs/crates/acp` is a Rust rewrite that is not what 2.4.0 ships.

**Two facts that shape every R3 verdict**
1. `opencode acp` always spawns its own private `opencode serve --stdio --port 0` with a random basic-auth password (`CLI/commands/handlers/acp.ts:25`, `CLI/services/standalone.ts:17-56`). It never uses the background service and takes no `--server` flag, on dev too. Tern cannot reach the live HTTP state of an ACP session: active runs, permission and form replies, jobs, shells, SSE events.
2. All servers share one SQLite file, `~/.local/share/opencode/opencode.db` (`opencode debug paths`; `CLI/database-path.ts`). Durable data (sessions, messages, parts, jobs, inbox, event log) is readable through the background service (`opencode api GET …`) or read-only SQLite. Tables: `session_v2`, `session_message`, `session_part`, `job`, `session_inbox`, `event`. Whether the background service always reflects rows another process just wrote is a guess.

Tern already advertises `elicitation.form`, `session.compaction` and `_meta["terminal-auth"]` (`app/tern-acpchat/src/app/agent.rs:47-77`), so questions arrive as forms and compaction as `compaction_update`. It does not advertise `_meta["opencode/child-session-updates"]`, and it reads none of the `opencode/*` meta keys.

## Feature table

"pinned" = 2.4.0, "latest" = v2.6.7/dev.

| Feature | Native interface has it? (evidence) | ACP adapter forwards it? pinned / latest (evidence) | Cheapest route | What Tern must do | Confidence |
|---|---|---|---|---|---|
| F1 previews beside options | No. `Question.Prompt` = `{question, header, options[{label, description}], multiple?}` (`S/question.ts:6-16`). | Same data as `elicitation/create` form: `oneOf[{const,title,description}]`, `properties[q<i>].title` = header, `.description` = question, `toolCallId` = the question call (`A/elicitation.ts:86-97, 131-197`; `C/tool/plugin/question.ts:76-79, 117-130`). Same on latest. | none for a real preview; R4 for rendering | Render `description` as markdown. There is no image, code or table field. | verified (source) |
| F1 free-text note with an option | Every question field has `custom: true` (`question.ts:128`). | Extra `<key>_custom` string property. Single choice: custom replaces the option. Multi: appended (`A/elicitation.ts:199-207`). | R2 | For "option + note", send `"<label> — <note>"` in `q<i>_custom`; the model receives answers as plain text (`question.ts:38-46`). | verified (source) |
| F1 deadline | None for questions. Only the websearch-provider form has a 1-minute timeout (`C/tool/plugin/websearch.ts:150-153`). | Not forwarded. | R4 | Own timer, then answer `accept` with defaults or `cancel`. A cancel ends the question as "dismissed" (`question.ts:95`). | verified (source) |
| F2 edit tool input | No. `Permission.Reply` = `"once"\|"always"\|"reject"` (OAS). | Options `once`/`always`/`reject` only (`A/permission.ts:39-43`). | none direct; R2 workaround | Reject, then `_session/steering` with the corrected command while the turn runs. | verified (source) |
| F2 deny with reason | Yes on HTTP: `POST /api/session/{id}/permission/{requestID}/reply {decision, message?}` becomes `CorrectedError{feedback}` (OAS `session.permission.reply`; `C/permission.ts:348`). | No. The adapter sends `{decision}` only (`A/permission.ts:76-81`) and the private server is unreachable. Same on latest. | R2 workaround | Reject, then `_session/steering {sessionId, prompt:[reason]}` (`A/turn.ts:433-451`), or send the reason as the next prompt. | verified (source) |
| F2 deadline | No. | No. | R4 | Timer, then `reject`. | verified |
| F2 preview extras | `metadata.files[]` = `FileDiff.Info`. | `toolCall.content[{type:"diff",path,oldText,newText}]`, `locations`, `rawInput` (`A/permission.ts:47-71, 126-169`). From 2.5 `always` is hidden when nothing can be saved. dev adds a plugin's reason text to `content`. | R1 | Already standard ACP. | verified (source) |
| F3 edit plan / approval variants | No plan object and no exit-plan tool. "Plan" is a primary agent with edits denied except `~/.opencode/plan/*`; it stays until the user switches agents (`C/plugin/plan.ts:12-41`). | Mode appears as config option `mode`. No `plan` update is ever emitted (no such string in `A/`). | R2 + R4 | Build it client-side from the last assistant message. Execute: `set_config_option mode=build`, optionally `model`/`effort`, then prompt with the edited plan. Compact first: prompt `/compact`. Clear context: `session/new` plus the plan. Keep planning: prompt while still in `plan`. | verified (source) |
| F4 size, first prompt, last reply, state, relations | `Session.Info` has `cost`, `tokens`, `outcome`, `time{created,updated,busy,idle,viewed,archived}`, `parentID`, `fork{sessionID,boundary}`, `model`, `agent`, `title` (OAS). `GET /api/session?search&parentID&archived&directory&cursor`. No message count field. | `session/list` gives `sessionId, cwd, additionalDirectories?, title, updatedAt`, 100 per page (`A/service.ts:181-208`). From 2.5: child sessions carry `_meta["opencode/child-session"]{id,parentID,title}`. Pinned: children are listed with no marker. | R3 | `opencode api GET '/api/session?directory=<cwd>&limit=N'`, or SQLite `session_v2`. Running = `time.busy > time.idle`. First prompt / last reply: `GET /api/session/{id}/message?limit=1&order=asc&type=user` and `…order=desc&type=assistant`. Count: `select count(*) from session_message`. | verified (schema, one page sampled); freshness across processes: guess |
| F4 rename | `PATCH /api/session/{id} {title}`; model tool `rename` (`C/tool/plugin/opencode.ts:123`). | No request. From 2.5, `session_info_update{title}` on rename. | R3 (PATCH to the background service, not exercised) or R4 | Keep a Tern-local title, or PATCH when the session is idle. | docs + schema |
| F4 pin / archive | `PATCH {archived: bool}`; `session.archived` events; no pin. | No. | R4 for pin; R3 for archive | Tern-local pin. Archive by PATCH. | schema |
| F5 price, context, capabilities, effort | `Model.Info`: `cost[]{input,output,cache{read,write},tier?}` in USD per million tokens, `limit{context,input?,output}`, `capabilities{input[],output[],tools}`, `variants[].id`, `status`, `time.released` (OAS). Speed: absent. | Config option `model` carries only `value` and `name`; `effort` lists the current model's variants plus `default` (`A/config-option.ts:22-68`). | R3 (same data the adapter uses); R4 as fallback | `opencode api GET '/api/model?directory=<cwd>'`. Fallback `https://models.dev/api.json`. Speed: no route. | verified (schema + keys sampled) |
| F6 message a running subagent | A child is a real session; the `subagent` tool itself takes `sessionID` for follow-ups (`C/tool/plugin/subagent.ts:30-47`). | `session/resume {sessionId: child, cwd}` attaches any session id (`A/service.ts:98-104, 220-227`); then `_session/steering` or `session/prompt`. | R2 | Resume the child id, then steer. `injected` if running, `promptRequired` if idle. | verified (source), untested |
| F6 stop one | `POST /interrupt`; model tool `interrupt`. | `session/close {sessionId: child}` interrupts it even when unattached (`A/turn.ts:455-461`). `session/cancel` is a no-op for a child, since it only ends an ACP prompt (`:452-454`). | R2 | Send `session/close` with the child id. | verified (source), untested |
| F6 change its model | `POST /api/session/{id}/model`. | After resuming the child: `session/set_config_option model` (`A/sessions.ts:186-190`). | R2 | Applies from the child's next model call. | verified (source) |
| F6 per-subagent usage | Child `Session.Info.cost/tokens`; `Job.Subagent{childSessionID,status,time}`; `GET /api/experimental/job?descendants=true` (live only). | Not per child. Root `usage_update.cost` includes children from 2.5 (`subagentCost`); pinned excludes them. | R3 | `GET /api/session?parentID=<root>` gives cost and tokens per child. Request count = assistant messages. Context % = last assistant `tokens` over `limit.context`. | verified (schema) |
| F6 transcript | `GET /api/session/{child}/message`. | Live: child updates (see section C). Afterwards: `session/load` the child id, which replays it. | R1 live, R2 after | Advertise the capability, or load the child. | verified (source) |
| F7 retries | Event `session.retry.scheduled{attempt, at, error{type,message,status?,retryAfterMs?}}`. | `session_info_update._meta["opencode/retry"] = {attempt, nextRetryAt, error}`, set to `null` when the retry starts (`A/translate.ts:286-302`); also on `PromptResponse._meta` if interrupted mid-retry (`:181-183`). From 2.5 the prompt error `data` has `status`, `retryAfterMs`, and code `-32003` for `provider.quota`. | R1 | Read the key. Max attempts is not sent: 10 retries, 2 s → 10 s backoff; unreachable network retries for up to 1 h (`C/model-retry.ts:25-28, 43-52`). | verified (source) |
| F8 phases, TTFT | Events `session.step.started{started}`, `session.step.first-token`, `session.step.streamed`; `Assistant.time{created,firstToken,streamed,completed}` (OAS). | Not forwarded (`A/translate.ts` `sessionEvent` drops them). | R4 live; R3 afterwards | Own timer from prompt to first chunk. For replay, read `time.firstToken - time.created` from the message API, joined on `messageId`. No "connecting" signal. | verified (source) |
| F9 background shells | `Shell.Info{id,status,command,cwd,file,pid,exit}`; `GET /api/shell/{id}/output?cursor`; `DELETE /api/shell/{id}`; job cancel (all on the unreachable private server). | Completed `shell` call carries `rawOutput.metadata{shellID, status:"running", pid, truncated}` when backgrounded (`C/tool/plugin/shell.ts:254-268`; `A/tool.ts:121-123`). Progress metadata is dropped (`A/tool.ts:84-98`), so there is no live output for foreground commands. | R1 for id and pid; R3 file for the tail; R4 for kill | Tail `~/.local/share/opencode/shell/<projectID>/<shellID>.out` (`C/shell.ts:355, 998`; glob on the shellID). Kill: signal the `pid`. Completion arrives as a wake turn with no prompt. | verified (source), untested |
| F10 diagnostics after edit | None. No LSP runtime: `// TODO: Add LSP notification and diagnostics after LSP runtime exists` (`C/tool/plugin/write.ts:33`, dev `edit.ts:280`). | No. | R4 | Tern's own LSP on files in `locations` / diff content. | verified (source, dev too) |
| F11 web search | `WebSearch.Result{url, title?, content?, time.published?}`, `providerID`; providers exa, firecrawl, parallel, tavily, tinyfish (GET sampled). | `websearch` call: `rawInput{query}`; `content` text is `## [title](url)\nPublished: <ISO>\n\n<content>` per hit; `rawOutput.metadata{provider}` (`C/tool/plugin/websearch.ts:159-176`). | R1 | Parse the markdown blocks. `kind` is `other`, so match on the name. | verified (source) |
| F12 to-dos | `todowrite`: `todos[{content, status: pending\|in_progress\|completed\|cancelled}]`. No phases, groups, dependencies, ids or `todoread` (`C/tool/plugin/todo.ts:14-24`). | Only as a tool call: `rawInput.todos`, `rawOutput.metadata.todos`. Never an ACP `plan`. | R1 for the list; none for phases | Map `todowrite` to Tern's plan view. | verified (source) |
| F13 pause / resume | No turn pause. Related only: `/pause_goal`, `/resume_goal` (the goal auto-continue loop), and `interrupt?resume=true`. | Goal commands appear in `available_commands_update`. From 2.5: `session_info_update._meta["opencode/goal"]{status: active\|paused\|complete, objective, rounds, maxRounds, reason?}`. | none for a turn | Cancel, then prompt "continue"; session state is durable. Offer goal pause where a goal exists. | verified (source) |
| F14 window and threshold | Window: `Model.limit.context`. Threshold: config `compaction{auto, buffer}`; default keeps about 15% free (`S/config/compaction.ts`; `C/session/compaction.ts:132, 1151-1158`). | `usage_update{used, size, cost}` once per prompt, just before the response (`A/turn.ts:366-383`). `used` = last model call's total tokens. | R1 for window; R3 for threshold | `GET /api/config?directory=` for `compaction.buffer`, else assume 85%. | verified (source) |
| F14 manual compaction with instructions | `POST /compact {id?, delivery?}` has no instructions field. | `/compact` prompt; arguments are ignored (`A/prompt.ts:33-36`, `A/turn.ts:268-271`). Progress as `compaction_update` + `compaction_summary_chunk`, since Tern advertises `session.compaction`. | R2 without instructions | Send `/compact`. For instructions, send a normal prompt first. | verified (source) |
| F15 context breakdown | No breakdown anywhere (searched `core`, `schema`, `protocol`, `cli`). `GET /api/session/{id}/context` returns the active context messages; `…/instructions/entries`; `Agent.Info.system`. | No. | none exact; R3 + R4 estimate | Bucket the context messages by type and estimate tokens. Tool-definition and MCP sizes are not exposed. | verified (absence in source) |
| F16 quota / limits | `GET /api/experimental/usage/limits` → `{workspace, go?{rolling,weekly,monthly: {percent,limited,resetsAt}}, budgets[{limit,spent,resetsAt,…}]}`. OpenCode Console sign-in only; `data: null` here (`C/usage-limits.ts:35-60`). | No. From 2.5 only the quota error code `-32003`. | R3 | `opencode api GET '/api/experimental/usage/limits?directory=<cwd>'`; hide when null. Other providers: nothing. | verified (schema; live value null) |
| F17 fork / rewind at a message | `POST /api/session/{id}/fork {before?: messageID}`. Revert: `POST /revert/stage {messageID, files?}`, `POST /revert/commit`, `DELETE /revert`. `GET /diff?from&to` per turn. | `session/fork` copies the whole history; no cut parameter and `_meta` is ignored (`A/service.ts:234-243`). No revert. Same on dev. | R3 via the background service (POST, not exercised), then `session/load` | Fork-before or revert while the session is idle, then load. Two servers on one session is a guess. | verified (source/schema); cross-process: guess |
| F17 timestamps and usage on replay | Assistant message: `time{…}`, `cost`, `tokens`, `model`, `agent`, `finish`, `error`, `retry`; `idle` messages mark turn ends. | `session/load` replays user, assistant and compaction messages with `messageId` only. No times or usage; shell, synthetic, idle and switch messages are skipped (`A/replay.ts:43-60`). | R3 | `GET /api/session/{id}/message?order=asc&limit=200`, joined on `messageId`. | verified (source + schema) |
| F17 history after resume | `session/resume` replays nothing (`A/service.ts:220-227`). | Same. | R2 or R3 | Use `session/load`, or the message API / `opencode session export <id>`. | verified (source) |

## A. Tool names and shapes over ACP

Common envelope (`A/tool.ts:67-149`):
- `tool_call`: `{toolCallId, name, title, kind, status:"pending", locations, rawInput}`. It is sent when input streaming starts, so `rawInput` is `{}` at first.
- `tool_call_update` in progress: `title, kind, locations, rawInput` with the full input.
- Completed: `content` (text and images; read output without line prefixes), `locations`, `rawOutput: {metadata?}`.
- Failed: `content` ends with the error text; `rawOutput: {metadata?, error}`.
- `title` is the bare tool name except for shell, where it is the command. Tern must build titles from `rawInput`.
- Edits get `content[{type:"diff", path, oldText, newText}]` rebuilt from `metadata.files` (`A/permission.ts:83-119`).
- v1 names are aliased: `bash`→shell, `task`→subagent, `apply_patch`→patch; migrated sessions may carry `filePath` instead of `path` (`A/tool.ts:181-195`).

| Asked name | v2 name (kind) | `rawInput` | `rawOutput.metadata` | Evidence |
|---|---|---|---|---|
| bash | `shell` (execute) | `{command, workdir?, timeout?, background?}`; `cwd` added when no `workdir` | `{status, truncated, exit?, signal?, timeout?, killed?, shellID?, pid?}`; backgrounded `{shellID, status:"running", truncated:false, pid?}`; interrupted `{interrupted:true, truncated, shellID, notice}` | `C/tool/plugin/shell.ts:63-75, 131-136, 254-268, 394-399`; `C/shell/result.ts:66-74` |
| read | `read` (read) | `{path, offset?, limit?}`; also lists directories | `{truncated}` | `read.ts:22-31, 181` |
| edit | `edit` (edit) | `{path, oldString, newString, replaceAll?}` | `{files:[{file, patch, additions, deletions, status}]}` | `edit.ts:23, 363`; `S/file-diff.ts:6-14` |
| write | `write` (edit) | `{path, content}` | `{files:[…]}` when a preview exists | `write.ts:20-25`; `C/file-write.ts:77` |
| grep | `grep` (search) | `{pattern, path?, include?, literal?, caseSensitive?, limit?}` | `{matches, truncated}` | `grep.ts:17, 137` |
| glob | `glob` (search) | `{pattern, path?, hidden?, limit?}` | `{count, truncated}` | `glob.ts:18, 111` |
| list | none; `read` on a directory | | | `read.ts` description |
| webfetch | `webfetch` (fetch) | `{url, format: text\|markdown\|html, timeout?}` | `{contentType}` | `webfetch.ts:24, 187` |
| websearch | `websearch` (other) | `{query}` | `{provider}` | `websearch.ts:26, 176` |
| todowrite / todoread | `todowrite` (other); no todoread | `{todos:[{content, status}]}` | `{todos}` | `todo.ts:12-24, 76` |
| task | `subagent` (think) | `{agent, description, prompt, model?, sessionID?}` | `{sessionID: <child>, status:"running"}`; always returns at once | `subagent.ts:17, 30-52, 222` |
| question | `question` (other) | `{questions:[{question, header, options[{label,description}], multiple?}]}` | `{answers: string[][]}` | `question.ts:23, 107` |
| patch | `patch` (edit) | `{patchText}` | `{files:[…]}` | `patch.ts:24, 300` |
| lsp | none (no LSP runtime) | | | see F10 |
| skill | `skill` (other) | `{id}` | `{name, directory}` | `skill.ts:12, 61` |

Other built-ins: `execute` (Code Mode, `{code}`; `C/codemode/tool.ts:156`), `rename`, `move`, `worktree_create/list/remove`, `models`, session `search`/`read`/`interrupt`, `list_mcp_resources`, `read_mcp_resource`, `list_mcp_events`, `artifact_*`, `automation` tools, image and video generation, `machine`. How namespaced tools are spelled on the wire (for example `opencode_rename`) I did not confirm.

## B. Modes, agents and models over ACP

- `session/new|load|resume|fork` return `{sessionId?, configOptions}` only (`A/service.ts:162, 177, 226, 242`). There is no `modes` and no legacy `models` field in 2.4.0 through dev.
- Tern's comments say opencode answers with legacy `models` (`lib/acp/src/ext/legacy.rs:6, 41`, `app/tern-acpchat/src/app/answers.rs:51`). That does not match v2; it may describe 1.x, which I did not read.
- Three config options (`A/config-option.ts:22-68`):
  - `model` (category `model`): values `providerID/modelID`; a `/variant` suffix is also accepted. Names are `provider/name` in 2.4.0 and `Provider Name / name` from 2.5.
  - `effort` (category `thought_level`): the current model's variants plus `default`; present only when the model has variants.
  - `mode` (category `mode`): visible primary agents. Subagents and hidden agents are filtered out (`A/catalog.ts:155-158`); the default is first. On this machine: `opencode_claude`, `build`, `plan`.
- `session/set_mode` is still accepted and maps to the `mode` option (`A/service.ts:251-255`), but no `current_mode_update` is sent. Changes, including ones made by another client, arrive as `config_option_update` (`A/sessions.ts:81-90`).
- Custom agents appear in `mode` when their mode is `primary` or `all` and they are not hidden.
- Slash commands arrive as `available_commands_update`: project commands plus built-in `compact`, plus skills from 2.5. Here: `init, review, goal, automation, pause_goal, resume_goal, compact`. An unknown `/x` is sent as plain text (`A/prompt.ts:53-59`).

## C. Child sessions

- **Without the capability (Tern today):** child updates arrive as ordinary `session/update` on the root session (`A/child.ts:39-66`, `A/translate.ts:150-152, 452-457`).
  - Each carries `_meta["opencode/child-session"] = {id, parentID, depth, title?}`.
  - Tool call ids become `"<childSessionId>:<callId>"` and titles `"<child title>: <title>"`.
  - `agent_message_chunk` and `agent_thought_chunk` are included, with the child's `messageId`. A client that ignores the `_meta` shows subagent text as the parent's reply.
  - They flow only while the prompt that spawned the child is active.
- **With `clientCapabilities._meta["opencode/child-session-updates"]: true`:** an extension notification `opencode/session/child_update` replaces them (`A/child.ts:3, 12-37`; `A/turn.ts:168-180`).
  - Params: `{rootSessionId, childSessionId, parentSessionId, depth, title?}` plus one of:
    - `{type:"status", status: created|running|completed|failed|interrupted, error?{type,message}}`
    - `{type:"update", update: <SessionUpdate, same _meta and prefixed ids>}`
  - These continue after the prompt returns (background follower, `A/turn.ts:243-248, 324-350`).
  - Child compaction always uses the `opencode/compaction` marker (`A/compaction.ts:39-44`).
- **Permissions and questions from a child** always come as normal requests on the root `sessionId`. `toolCall._meta` carries the child key and a prefixed id (`A/permission.ts:54-69`); the elicitation `message` is prefixed with the child title.
- **Link from the tool call to the child:** the `subagent` call's completed `rawOutput.metadata.sessionID`. The call completes immediately with `status:"running"`; the result comes back later as a `<background-result kind="subagent">` inbox item that wakes the parent (`P/session.ts:172`).
- **Addressing a child by id:**
  - Load: yes. `session/load` only checks the directory (`A/service.ts:98-104, 164-180`) and replays the child.
  - Prompt and steer: yes, after `session/resume` or `session/load`.
  - Cancel: `session/cancel` does nothing for a child run started by the parent; `session/close {sessionId: childId}` interrupts it (`A/turn.ts:455-461`).
  - Delete: `session/delete` works but removes it.
  - Listing: `session/list` includes children; they are marked only from 2.5.

## D. Fork and revert

- ACP `session/fork` has no cut point. It calls `client.session.fork({sessionID})` and reads only `sessionId`, `cwd`, `mcpServers`, `additionalDirectories` (`A/service.ts:234-243`). Unchanged on dev.
- HTTP fork takes a cut: body parameter `before` (a message id) on `POST /api/session/{sessionID}/fork`; omit it for the full history (`P/session.ts:272`). The result records `fork{sessionID, boundary{type:"before"|"through", messageID}}`.
- Revert exists on HTTP only:
  - `POST …/revert/stage {messageID, files?: boolean}` returns `Session.Revert{messageID, snapshot?, files?[FileDiff.Info]}`; `files` controls whether file changes are restored (`C/session/revert.ts:22-54`).
  - `POST …/revert/commit` makes it permanent; `DELETE …/revert` undoes the staging.
  - Events: `session.revert.staged|committed|cleared`.
- There is no ACP method or slash command for either. The CLI offers only `run --fork` / `mini --fork`, which fork the whole session.

## E. Usage

- `usage_update {used, size, cost:{amount, currency:"USD"}}` is sent once per prompt, right before the response, and only if tokens were used and the model's context size is known (`A/turn.ts:366-387`).
  - `used` = total tokens of the last model call; `size` = `limit.context`.
  - `cost` = cumulative session cost. Children are included from 2.5, excluded in 2.4.0.
- `PromptResponse.usage {inputTokens, outputTokens, totalTokens, thoughtTokens?, cachedReadTokens?, cachedWriteTokens?}` sums this prompt's model calls in the root session (`A/translate.ts:167-178`).
- `_meta` carries no usage; it carries `opencode/retry` only.
- Mid-turn updates, wake turns (subagent or shell completion), per-step cost and per-child numbers are not on ACP. They are durable in `Session.Info.cost/tokens` and `Assistant.cost/tokens` (R3). `opencode stats --json` gives aggregates (`sessions, subagents, prompts, steps, tokens, cost, models[], tools.totals`).

## F. CLI flags

- Chat launch is the default command: `opencode [<directory>] [--continue|-c] [--session|-s <id>] [--prompt <text>] [--auto] [--standalone | --server <url>]`.

| Flag | Meaning | ACP equivalent |
|---|---|---|
| `<directory>` | Must be an existing directory, otherwise help is shown (`CLI/commands/handlers/default.ts:22-37`). | `cwd` of `session/new` (absolute). |
| `--continue` | Newest top-level session of the location (`CLI/session-target.ts:121-130, 177-180`). | `session/list {cwd}`, skip children, `session/load` the first. |
| `--session <id>` | Continue, or create with that id if missing (`session-target.ts:62-75`). | `session/load`. ACP cannot create with a chosen id; fall back to `session/new`. |
| `--prompt` | Initial prompt. | First `session/prompt`. |
| `--auto` | Hidden aliases `--yolo`, `--dangerously-skip-permissions` (`default.ts:133`). Not an `acp` flag. `run` implements it by replying `once` to each request (`CLI/run/noninteractive.ts:98-109`). | Tern auto-selects `once`; I infer the TUI does the same. |

- `mini` and `run` add `--fork`, `--model provider/model[#variant]`, `--agent`; `run` also has `--format json`, `--file`, `--title`, `--archived`, `--thinking`, `--worktree`.
- Pass through untouched: `upgrade|update`, `uninstall`, `acp`, `api`, `debug`, `auth`, `mcp`, `plugin`, `models`, `stats`, `mini`, `run`, `session`, `service`, `reload`, `machine`, `pair`, `serve`; also `--help`, `--version`, `--wizard`, `--completions`.
- `opencode models` prints `provider/model` lines and has no `--verbose`.

## Surprises

1. **Unprompted turns.** After a prompt returns, a finishing subagent or background shell wakes the session, and the adapter keeps sending `session/update` for the root session with no active `session/prompt`. Those wake turns have no stop reason, no `usage_update` and no end marker (`A/turn.ts:324-350`; from 2.6 the follower runs until the next prompt).
2. **Version drift.** 2.4.0 is installed, but a test fixture under `app/tern-acpchat/src` (path not recorded) uses `agentInfo.version` 2.6.6. Added in 2.5.0: child marker in `session/list`, `session_info_update{title}`, `_meta["opencode/goal"]`, children in `usage_update.cost`, `-32003` for quota, skills as slash commands, and `data.directory` on the cwd-mismatch error. The last one is what Tern's `opencode_startup_reopens…` tests rely on, and 2.4.0 does not send it.
3. **Undocumented meta keys on standard updates** that Tern does not read: `opencode/retry`, `opencode/compaction`, `opencode/goal` (on `session_info_update`), and `opencode/child-session` (on every update type and on `toolCall`).
4. **`session/close` deletes unprompted sessions.** A session created by `session/new` and closed without a prompt is removed (`A/service.ts:106-117, 228-233`).
5. **`session/close` on an idle session still interrupts server work**, and on an unattached id it interrupts that session.
6. **One prompt per session.** A second `session/prompt` fails with "Session already has an active ACP prompt" (`A/turn.ts:417-423`). `_session/steering` is the mid-turn path and returns `{outcome:"injected"}` or `{outcome:"promptRequired", reason:"noRunningTurn"}`.
7. **Message ids.** `agent_message_chunk.messageId` is the real message id, and thoughts use `<messageId>:reasoning:<n>`, so ACP chunks join directly to HTTP or SQLite rows. `user_message_chunk` carries `messageId` on replay only.
8. **MCP servers passed by the client are per directory**, not per session, for the life of the process; a same-named server replaces the configured one (docs; `A/sessions.ts:93-112`). SSE servers are rejected with an invalid-params error (`A/service.ts:266-276`).
9. **Prompt audience annotations.** A text block with `annotations.audience:["assistant"]` is sent as synthetic context outside the user message; `["user"]` is hidden from the model (`A/turn.ts:250-263`).
10. **Cancel reporting.** Tool calls that do not settle within 5 s of a cancel are reported `failed` with "Cancelled" (`A/turn.ts:46-49, 290-308`). A cancelled compaction is `cancelled` on standard updates and `failed` in the marker.
11. **Other HTTP-only features** a chat UI might want: queued versus steered delivery with an editable inbox, moving running tools to the background (`POST …/background`), `!` shell commands, moving a session to a worktree, per-turn diffs, session search, artifacts, automations, persistent terminals, `pair`.

Not exercised: any POST/PATCH/DELETE, any ACP session, and whether the background service can safely mutate a session the ACP process is attached to.