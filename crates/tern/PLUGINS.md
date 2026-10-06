# Tern plugins

The full SDK documentation and example plugins are in `docs/sdk/` (an mdBook: `mdbook serve docs/sdk`); this file is the compact reference.

A plugin is a folder with a `plugin.toml` and Luau files. It can add block types and command lenses, react to pane and window lifecycle, add palette commands and key binds, override built-in commands, route file opens and link clicks, format window chrome, add global CSS and lay out panes. The runtime is `crates/plugins` (`stencil-plugins`); Tern's window half is `crates/tern/src/plugins/`.

**Installing a plugin means trusting it.** A plugin runs in-process with your rights: `tern.fs` writes anywhere, `tern.process` runs any program, `tern.fetch` reaches any HTTP(S) server the machine can (localhost and the local network included), `tern.pane.write` types into your shells. There is no permission system and no consent prompt. The Luau sandbox (no `io`/`os.execute`, `require` confined to the plugin folder, time and memory budgets) exists so a buggy plugin can't hang or crash Tern, not to contain a hostile one.

## 1. Package

```
hello/
  plugin.toml
  host.luau       -- host half (blocks, lenses, pane hooks)
  window.luau     -- window half (commands, keys, routes, chrome, layout)
  hello.css       -- global styles
  util.luau       -- require("./util")
```

### `plugin.toml` (schema 1)

Unknown keys are errors. Every rule below is a load problem for that folder (`tern plugin list` shows it).

| Key | Required | Rule |
| --- | --- | --- |
| `schema` | yes | Integer `1`. Anything else: `unsupported schema N`. |
| `id` | yes | `^[a-z][a-z0-9-]{0,31}$`; unique on the machine (a later folder in sort order with the same id is a problem). `tern` is reserved for native kinds. |
| `name` | yes | 1–64 characters. Palette group, toasts. |
| `version` | yes | Free-form string. |
| `description` | no | One line. |
| `icon` | no | A Tern icon name (`sparkle`, `box`, …); unknown or absent → `puzzle` (there is no `boxes`). |
| `host` | one of `host`/`window` | Host-context entry: relative path inside the folder (no `..`, not absolute), `.luau` or `.lua`. |
| `window` | one of `host`/`window` | Window-context entry, same rules. |
| `styles` | no | Relative CSS paths inside the folder, concatenated; at most 256 KiB in total. Installed as global CSS. |
| `[[blocks]]` | no | Needs `host`. Each defined by `tern.block.define(id, …)`. |
| `[[lenses]]` | no | Needs `host`. Each defined by `tern.lens.define(id, …)`. |

`[[blocks]]`:

| Key | Required | Rule |
| --- | --- | --- |
| `id` | yes | Same pattern as the plugin id, unique in the plugin. Block kind is `<plugin>.<id>`. |
| `title` | yes | Palette row "New `<title>` block"; pane title when `title(state)` gives none. |
| `icon` | no | Icon name; defaults to the plugin's. |
| `files` | no | File-name globs (`*`, `?`, ASCII case-insensitive): "Open with `<title>`" in file menus. |
| `palette` | no | Default `true`: show "New `<title>` block" in the palette. |

`[[lenses]]`:

| Key | Required | Rule |
| --- | --- | --- |
| `id` | yes | Same pattern, unique in the plugin. Lens id `plugin.<plugin>.<id>`, block role `lens.plugin.<plugin>.<id>`. |
| `match` | yes, ≥ 1 | Globs (`*`, `?`, case-sensitive) over `program args…` joined by single spaces. |

Other limits: `plugin.toml` ≤ 64 KiB; at most 64 plugins per machine (the rest: problem "too many plugins"). A block or lens declared in the manifest but not defined when `host.luau` finishes loading fails that plugin.

```toml
schema = 1
id = "k8s"
name = "Kubernetes"
version = "0.1.0"
description = "Pods as a block, kubectl get as a table."
icon = "box"
host = "host.luau"
window = "window.luau"
styles = ["k8s.css"]

[[blocks]]
id = "pods"
title = "Pods"
files = ["*.yaml"]

[[lenses]]
id = "get"
match = ["kubectl get *", "k get *"]
```

## 2. Where plugins live

- **Plugins folder**: `<config>/plugins/` (`tern plugin dir`; honors `TERN_CONFIG_DIR`). On iOS: the app's `Documents/Plugins`, visible in the Files app as On My iPad › Tern › Plugins; copy a plugin folder there (iOS has no CLI or `git`).
- **Entries**: each subdirectory holding a `plugin.toml` (symlinks followed), and each `<name>.path` file whose trimmed content is an absolute package directory (`tern plugin link` writes these). Names starting with `.` are skipped. Plugins load sorted by id.
- **Data**: `<state>/plugin-data/<id>/`, created on load. Lua sees it as `tern.plugin.data`; programs run through `tern.process.run` get it as `TERN_PLUGIN_DATA`. `tern.kv` keeps `kv.json` there (shared by both halves and every window; see `tern.kv`).
- **Settings** (`settings.json`): `plugins` (default `true`) turns every plugin off; `plugins_disabled` (default `[]`) lists ids that stay unloaded. Each machine reads its own settings; nothing syncs between hosts. Both halves re-read these two keys from `settings.json` at every load and reload; a headless session (no `settings.json` otherwise) reads them when `plugins fixtures` loads the fixtures.
- **Watching**: the plugins folder, every plugin folder and every `.path` target are watched (300 ms debounce; a 2 s poll where no live watch is possible). Any change reloads the context that watches it.

## 3. Two contexts

A package has up to two halves, each its own Luau VM. `tern.context` says which one is running.

| | host (`host.luau`) | window (`window.luau`) |
| --- | --- | --- |
| Runs | Where the machine's panes run: the session daemon, or a window running without one. One worker thread per plugin. | In every Tern window on the machine, on that window's UI thread. |
| Owns | Plugin blocks, command lenses, pane hooks (`spawn`, `command_*`, `cwd`, `title`, `pane_exited`), `tern.pane`. | Commands, binds, overrides, routes, chrome formatters, `tern.css`, window events, `cx.layout`. |
| Budget | 2 s per call (a stuck worker only stalls itself). | 4 ms for formatters and `available`, 50 ms for anything else. |

- **Remote hosts**: a plugin's host half runs on the machine whose panes it serves (install it there). Your local window half applies to every pane in your windows, remote ones included.
- **Other clients**: plugin blocks and lens views are ordinary daemon panes and surfaces, so every window, iOS and the web tab show them. The web tab runs no Lua: window halves don't exist there, so it has no `tern.css` sheets; it does install its daemon's plugins' manifest `styles`.
- **iOS**: Tern on iOS is a client only. It runs window halves (interpreted) and skips host entries; `tern.process.run` raises `tern.process is not available on iOS`; `tern.fetch` works.

## 4. The `tern` API

`require("tern")` returns the module (also the global `tern`). Type definitions: `crates/plugins/types/tern.d.luau` (`tern plugin types DIR`). Below, *host only* and *window only* members raise or are absent in the other context.

`require` loads Luau modules by string relative to the requiring file (`require("./util")`, `.luau`, `.lua` or `dir/init.luau`), never outside the plugin folder; no `.luaurc` aliases. Global `print` logs at info level. Besides the standard Luau libraries, the `integer` library, `debug` (`info` and `traceback` only) and `loadstring` are available.

### 4.1 Shared

**Identity**

- `tern.context: "host" | "window"`.
- `tern.plugin: {id, name, dir, data}`; `dir` and `data` are absolute.
- `tern.runtime: {os, jit}`; `os` is `"macos"`, `"linux"`, `"windows"` or `"ios"`; `jit` is true when native codegen is active.

**Utilities**

- `tern.log.debug|info|warn|error(...)`: arguments joined with tabs via `tostring`, logged to Tern's log (target `tern::plugin`). The default filter `warn,stencil=info` drops `print`, `info` and `debug`; enable them with e.g. `STENCIL_LOG=warn,stencil=info,tern::plugin=debug`.
- `tern.json.encode(value, pretty?) -> string`: tables with keys 1..n become arrays; other tables objects.
- `tern.json.decode(text) -> any`: arrays come back array-tagged; `null` object members are dropped, object member order is lost, and numbers outside i64 become floats.
- `tern.json.array(t?) -> t`: tags `t` (or a new table) as an array, so an empty one encodes as `[]` (an untagged empty table encodes as `{}`).
- `tern.json.null`: JSON null, for array items and explicit nulls.
- `tern.now() -> number`: monotonic milliseconds, fractional.
- `tern.getenv(name) -> string?`: the environment of this context's process.
- `tern.timer(ms, fn) -> handle`: calls `fn` once after `ms`; window timers receive a fresh `cx`. `handle:cancel()` has no effect once it fired.
- `tern.sleep(ms) -> Awaitable<nil>`: resolves after finite, nonnegative milliseconds on the owner's timer clock.
- `Awaitable<T>` has `kind`, `id` and `a:next(fn)`. `fn(result, err, cx?)` runs on the VM's thread as hook `await`, under the normal callback budget; window callbacks get a fresh `cx`. Registering after completion still queues the callback. Carly's `lua` calls use `await(a)` instead; synchronous values passed to `await` return unchanged.

**Storage and files**

- `tern.kv.get(key) -> any`, `tern.kv.set(key, value)` (`nil` deletes): JSON values in `<data>/kv.json`, rewritten atomically (temp file + rename) on every set. Each VM keeps the map in memory and re-reads `kv.json` when its (mtime, length) changed, so both halves and every window share one coherent store; a set never writes back a stale copy.
- `tern.fs.read(path) -> string` (raw bytes, no UTF-8 check), `write(path, text)`, `list(path) -> {string}` (sorted names), `exists(path) -> boolean`, `mkdir(path)` (with parents), `remove(path)` (directories recursively). Synchronous, on this context's machine; relative paths resolve against the plugin folder; failures raise.

**Processes**

Without a callback, `tern.process.run(argv, opts?) -> Awaitable<ProcessResult>` and `tern.fetch(url, opts?) -> Awaitable<FetchResult>` return an async value. Existing callback forms below are unchanged. For example, `tern.process.run({"git", "status", "--short"}):next(function(r, err, cx) if err then error(err) end; cx:toast("info", r.stdout) end)` in a window plugin.

- `tern.process.run(argv, opts?, cb)`: runs `argv` on a pool thread; `opts = {cwd?, env?, stdin?, timeout_ms?}` (`cwd` relative to the plugin folder, `env` added to the inherited environment, `stdin` written then closed, `timeout_ms` kills). `cb(result, cx?)` with `result = {status, stdout, stderr, timed_out}`; `status` is -1 when killed or ended by a signal; each stream keeps at most 16 MiB. Window callbacks get a fresh `cx`. Spawn failures raise at the call.
- `tern.fetch(url, opts?, cb)`: sends one HTTP/1.1 request from this context's machine on its own thread and returns at once; works on iOS too. `url` is an absolute, already percent-encoded `http`/`https` URL; `opts = {method?, headers?, body?, timeout_ms?}` (`method` default `"GET"`, any token, sent uppercase; `User-Agent` is `Tern` unless `headers` sets it; `body` sent with `Content-Length`, none without it; `timeout_ms` default 30000 covers the whole exchange, ≤ 0 means the default). `cb(result, cx?)` runs as hook `fetch` with `result = {status, headers, body, error?, timed_out}`; every HTTP status is a response; on failure (DNS, refused, TLS, timeout, over 10 redirects, body over 16 MiB) `error` holds the client's text, `status` is 0, `headers` empty, `body` `""`. Headers come back by lowercase name, repeats joined with `", "`. `Authorization` is dropped on redirect; a 307/308 of a request with a body fails. OS trust store, proxy variables honored, no compression or cookies, connections reused per VM. Window callbacks get a fresh `cx`. Bad arguments, a non-http(s) or relative URL, or a malformed URL/method/header raise at the call; network failures never raise.

**View builders** (`tern.ui`, the same builders as Tern's built-in lenses; they return TSP nodes `{k, p?, c?}`). A span is `{t, s?, href?}`; `Spans` is a list of spans and strings, or one string.

| Builder | Signature |
| --- | --- |
| `span` | `(t, style?) -> Span`; `style` is space-separated tokens (`"muted"`, `"strong error"`; `"key"` renders a keycap chip) |
| `link` | `(t, href, style?) -> Span` |
| `path` | `(p, cwd?) -> Span`, linking to the file (relative paths resolve against `cwd`; unlinked without it) |
| `text` | `(spans) -> Node` |
| `col` / `lines` / `row` | `(children) -> Node`: stack with gaps / stacked lines without gaps / horizontal row |
| `card` / `section` | `(head: Spans, children) -> Node` |
| `rule` | `(label: Spans) -> Node` |
| `badge` | `(t, tone) -> Node` |
| `kv` | `({{keySpans, valueSpans}, …}) -> Node` |
| `table` | `(cols, rows) -> Node`; `cols[j] = {id, head, align?, priority?, grow?, truncate?}`, `rows[i][j]` a `Spans` or meter cell |
| `meter_cell` | `(value 0–1, {warn, bad}?) -> MeterCell` |
| `meter_parts_cell` | `({{value, themeToken}, …}) -> MeterCell` |
| `tree` | `({{label, icon?, open?, children?}, …}) -> Node` |
| `list` | `({{label, detail?, value?, icon?, tone?}, …}) -> Node`; keeps its selected row in view only with `max = {lines = N}` |
| `code` | `(text, lang?, start?) -> Node` |
| `diff` | `(text, path?) -> Node` |
| `md` | `(text) -> Node` |
| `meter` | `(value, label: Spans) -> Node` |
| `progress` | `(value?, label: Spans) -> Node`; `nil` is indeterminate |
| `bars` / `spark` | `({{label, value}, …}) -> Node` |
| `ansi` | `(text) -> Node`: a mini terminal |
| `diagnostic` | `({severity?, code?, message, path?, line?, col?, snippet?, notes?, suggestions?}, cwd?) -> Node` |
| `test_summary` | `(passed, failed, skipped, took?) -> Node` |
| `overflow` | `(hidden) -> Node`: "… N more" |
| `node` | `(kind, props?, children?) -> Node`: any TSP kind |

Every node takes `key`, `tone`, `role` and `collapsed` props. To make a node clickable, set `node.p.actions = {click = "name"}`; the click arrives as event `{ev = "action", act = "name", …}`. Tern keeps `toggle`, `copy`, `open` and `zoom` for itself and sends `select` and `activate` as events of their own, so those names never arrive as actions.

**Parsers** (`tern.parse`)

- `columns(lines) -> {head, rows}?`: whitespace-aligned output, first line the header; `nil` for prose.
- `packed(lines) -> {string}`: entries of `ls`-style packed columns.
- `json_tree(text) -> Node?`: a JSON document or stream as a collapsible tree.
- `location(s) -> (path?, line?, col?)`: `file:line[:col]` at the start of `s`.
- `size(s) -> number?`: `"4.0K"`, `"1.2GB"` in bytes.

### 4.2 Host context

#### Blocks: `tern.block.define(id, def)`

A plugin block is a pane whose program is Lua, living in the daemon's pane table like a shell. It replicates to every window, persists across daemon restarts and reaches iOS and the web tab.

| Field | Required | Signature |
| --- | --- | --- |
| `init` | yes | `(cx, args: {string}, saved) -> state`; `saved` is the last `save` result, `nil` for a new block |
| `view` | yes | `(state, cx) -> {main?, dock?, layer?}`: a node tree per region; the region's root node itself is not drawn (see below) |
| `title` | no | `(state) -> string?` |
| `key` | no | `(state, key, cx)`: return exactly `false` when the key changed nothing (no render, no save; use it for keys the block ignores); any other return (`true`, `nil`) renders and saves |
| `event` | no | `(state, ev, cx)`: an event from the view's nodes (`{ev = "action", act, …}`, `select`, `activate`, `toggle`, `focus`, `edit`, `undo`) |
| `resize` | no | `(state, cols, rows, cx)`, then a render and a save; without it the block still re-renders (no save) on resize, with `cx.cols`/`cx.rows` updated |
| `save` | no | `(state) -> any`: JSON-able; passed back to `init` after a restart |

**Regions.** A region's root node is never drawn: only its `role` prop (set as `data-role` on the region element) and its children are. `main = tern.ui.text(…)` shows nothing, and a `list` returned as `main` loses `selected`, `max` and its events; wrap the root in `tern.ui.col`.

**View model.** `view` returns the whole tree every time; Tern diffs it against the last tree sent and sends only the changes. After every handler (`init`, `key` unless it returned `false`, `event`, `resize`, `cx:render()`), Tern calls `view`, sends one frame of changes and, when `title` changed, the new title; then `save` runs (when defined) and is stored only if its JSON changed. A resize without a `resize` handler renders but doesn't save. Node ids are `region.(props.key or index)` down the tree: give list items a `key` so they keep their identity (scroll, focus, collapsed state) across reorders. Two siblings with the same key are an error. Same id and kind → changed props (removed props become `null`) and, for text kinds, an append when the new text extends the old; a kind change replaces the node; children are deleted, moved and added by id.

**Keys.** `key = {name, text?, ctrl, alt, shift, meta}`; `name` is `"a"`, `"+"`, `"enter"`, `"up"`, `"f5"`, `"space"`, …. Paste arrives at `key` as `{name = "paste", text = …}`.

**Block `cx`:** `cx.pane`, `cx.cwd`, `cx.cols`, `cx.rows`, and

- `cx:render()`: re-render after a change from a timer, process or fetch callback.
- `cx:save()`: run `save` and persist now.
- `cx:exit(code)`: end the block.
- `cx:frame(ops)`: send raw TSP frame ops.
- `cx:blob(bytes, mime) -> id`: store bytes for an `image` node's `blob` prop.
- `cx:toast(level, text, sub?)` (`"success" | "info" | "error"`), `cx:open(target)` (path or URL; goes through the window's `route.link`, then `route.open` with origin `link`), `cx:copy(text)`: effects in the windows showing the pane.

An `init` error ends the block with the error text shown and exit status 1. A block that fails to start (`no block type K on this host`) toasts "Could not start the block", through the daemon or without one, and its pane shows the same card.

#### Lenses: `tern.lens.define(id, def)`

A lens turns a shell command's output into a native view.

| Field | Required | Signature |
| --- | --- | --- |
| `open` | yes | `(run, cx) -> state` |
| `line` | yes | `(state, l)` per output line |
| `finish` | yes | `(state, status)`: `status` is always a number |
| `view` | yes | `(state) -> Node?` |
| `event` | no | `(state, ev, cx)`; `view` runs again after it. Lens events are not filtered (blocks only get `action`, `select`, `activate`, `toggle`, `focus`, `edit`, `undo`) |

- `run = {line, typed, cwd?, program, args}`: `line` is the alias-expanded line when the shell reports one; `program`/`args` are after wrappers (`sudo`, `env`, `time`, …) and `VAR=` prefixes.
- `line` is called when a row scrolls off an 8-row scratch screen; the last rows arrive at `finish`. Soft-wrapped rows are joined, escapes applied, trailing blanks trimmed.
- `l = {text, links = {{from, to, href}}}`: `links` holds only OSC 8 hyperlinks the program printed, with 1-based inclusive byte offsets into `text`.
- Action events: an action name containing `=` is split into `act` and `value`; `mods` is a list of `shift`/`ctrl`/`alt`/`meta`, present only when a modifier was held.
- `cx` has `toast`, `open`, `copy` (to every window of the pane).

**Claims are declarative.** Whether a command gets a plugin lens is decided by the manifest's `match` globs alone: the first Ready plugin in id order, then its lenses in manifest order, whose pattern matches `program args…`; plugin lenses are tried before the built-in ones. Pipelines and lists never match; stdout redirections, heredocs and process substitution decline, while stderr and stdin redirections (`2>&1`, `2>/dev/null`, `< in`) are dropped from `args` and the command still matches. Every replica of a pane (the daemon, each window, iOS, the web tab) runs lenses on the same bytes and must open the same blocks, but only the host runs Lua; the others learn the claim from the host's catalog. So `open` cannot decline: the block exists the moment the pattern matched. Narrow your `match` globs instead.

The host feeds the capture to the worker and relays the view to every replica out of band, at most once per 250 ms per block plus once at finish. A `nil` view leaves the block showing the raw output, kept as a finished block. Lens state stays on the worker (the last 256 captures per plugin); a click on an older block re-runs `open`, `line` and `finish` over its saved output before `event`, including after a daemon restart.

#### Hooks: `tern.on(name, fn)`

| Event | Handler |
| --- | --- |
| `spawn` | `(spec) -> spec?`: synchronous filter for shell panes before they start; `spec = {program, args, cwd, env}` (`cwd` always set). Return the (modified) spec, or `nil` to leave it unchanged. Plugins run in id order; the daemon waits at most 50 ms per plugin, counted from when the request is queued (time the worker spends on other messages counts), and drops a slower plugin's change (the pane still starts). Not called for plugin blocks. |
| `command_started` | `({pane, line, cwd?}, cx)`; `line` is the shell's typed command line (OSC 133;C), not alias-expanded |
| `command_finished` | `({pane, line, status, took_ms}, cx)`; fires only when a start was seen |
| `cwd` | `({pane, path}, cx)` |
| `title` | `({pane, title}, cx)` |
| `pane_exited` | `({pane, status}, cx)` |

Hook `cx` has `toast`, `open` (through the window's `route.link`, then `route.open` with origin `link`), `copy`; effects go to every window of the pane's session.

**Spawn spec.** `spec.env` holds only the variables the daemon sets for the pane (`TERN_IDENTITY`, `TERN_PANE`, `TERN_PANE_SOCKET`, `TERN_WINDOW_KEY`, `TERN_WINDOW_SOCKET`, `TERN_LENSES`, `TERN_COMPLETE`). The pane's base environment is the login environment, not the daemon's, so `tern.getenv` in a filter reads the daemon's variables, not the pane's. Only the daemon expands a leading `~` in a returned `cwd`. A login shell's profile can reorder `PATH` after the filter.

#### Panes

- `tern.pane.write(pane, text)`: writes into a pane's pty (`cmd .. "\r"` runs it).
- `tern.pane.list() -> {{pane, cwd?, program, title, busy}}`. A block's own pane is listed before its `init` runs. `busy` reports a running shell-integrated command, not general process activity.

### 4.3 Window context

`cx.settings` exposes the whole `Settings` tree, not a curated subset:
`:get("carly.model")`, `:set("terminal.font_size", 16)` (`font_size` is the
canonical root key), `:set_many({["carly.model"] = "@smol", notebook =
{start_on_open = true}})`, `:list(prefix?)`, and `:describe(key)`.
Descriptions derive types/enums from serde, defaults from `Settings::default`,
clamp ranges from the real clamp, and docs from the existing Rust fields.
Patches validate atomically, merge nested preference objects, and use the ordinary
settings save/application pipeline; headless sessions never persist them.
`:themes()` lists theme names; setting `theme_dark`/`theme_light` to nil follows omp.
`:keybinds()` lists user overrides, `:bind(chord, action_or_actions)` installs one,
and `:unbind(chord)` leaves its keys to the program (empty override). Replacing
`keybinds` with a table omitting a chord restores that chord's defaults. Use
`cx.actions:keys()` for the effective keymap, including presets and plugins.

`cx.procs` is desktop/local only, even on remote-host tabs. `list(options?)`,
`find(name_or_pid)` and `children(pid)` return awaitables using the shared process
sampler. `list` accepts `sort` (name/pid/user/cpu/memory/gpu/threads/disk),
`descending`, case-insensitive substring filters `name`, `user`, `cwd`, `limit`
(default 100, 1–5000), and `tree`; filters combine with AND. It returns
`{local, sample, total, more, processes}` with process details and tree `depth`
and ancestor `context`. `find` returns the busiest name match or exact PID,
nil if absent; `children` returns immediate children only, at most 5000.
Unknown cwd/user/executable details are nil. Ports/port filters are not exposed:
the sampler has no sockets and socket-to-PID lookup requires a separate OS scan.
`signal(pid, signal)` directly signals one positive PID using terminate/kill/
interrupt/hangup/stop/continue and shares the direct tool's structured errors.
`open()` opens and focuses a task-manager block beside focus (new tab if empty).
`profile(pid, {seconds=20})` opens a profile block and awaits its top 25
self-heavy functions (`name`, `self`, `total` sample counts) plus `pane`, `pid`,
`process`, `samples`; duration 1–3600 seconds. OS profiler failures and block
closure reject the awaitable. Carly uses `await(cx.procs:profile(pid, opts))`;
plugins use `:next(function(result, err, cx) ... end)`.

`cx.actions:list(query?)` discovers builtin and plugin palette commands, including
unavailable rows, with id, label, group, effective key chords and availability.
`cx.actions:describe(id)` describes one exact id; `cx.actions:keys()` maps each
effective chord to its action ids in focus-resolution priority order.
`cx.actions:run(id_or_exact_label)` and `cx:action(name)` share action dispatch;
ambiguous labels fail, and closes use the same noninteractive behavior as Carly's
`actions` tool.


#### Commands: `tern.command(def)`

`def = {id, title, icon?, group?, keys?, available?, run}`:

- Adds a palette row in `group` (default: the plugin name).
- `id` is ASCII letters, digits, `_`, `-`; the action name is `plugin.<plugin>.<id>`, bindable in `settings.json` `keybinds` and in status segments.
- `keys`: default chords (`"cmd+shift+h"`, sequences `"ctrl+a>c"`).
- `available(cx) -> boolean`: whether the row shows now (4 ms; an error hides the row).
- `run(cx)`.

#### Binds: `tern.bind(chord, action)`

`action` is an action name (built-in, e.g. `"new_tab"`, or `"plugin.*"`; `"unbind"` is not valid) or a function `fn(cx)` (named `plugin.<plugin>.bind.<n>`). A bind whose chord or action doesn't parse is left out. Keymap layering, lowest first: Tern's defaults and the keyboard preset, then plugin binds, then the user's `keybinds`. Plugins only add keys: a bind whose chord the preset already binds (or that starts or is started by a preset sequence) is left out with a warning in the log, and a user `keybinds` entry always wins.

#### Overrides: `tern.override(command_id, fn)`

`fn(cx) -> boolean?` runs before built-in command `command_id` (its palette/action id, e.g. `new_tab`, `split_right`, `close_pane`), in plugin order; any truthy return skips the built-in. `command_id` must be a built-in command id (not another action name); anything else errors ``unknown command `<id>` ``. **Recursion guard:** while any plugin handler runs, the window's plugins are taken out of it, so built-ins reached from a handler (`cx:command(id)`, `cx:open`, …) run Tern's own behavior: an override of `new_tab` can call `cx:command("new_tab")` without recursing.

#### Routes

- `tern.route.open(fn(req, cx) -> decision?)`: file opens a person asks for. `req = {path, line?, col?, host, how, origin}`; `path` is absolute (canonical when it exists); `host` is the file's host name; `how` is `default|beside|below|split|tab|replace|preview`; `origin` is `palette|files|drop|link|system|cli|carly`. Runs before the built-in open (and before databases and notebooks take their blocks) for the palette, the Files pane, drops, file links in panes and file blocks, the system (Finder's Open With, the Dock), and `tern open` from any pane: a daemon pane's `tern open` is relayed by the daemon to a window that takes opens, and only when none does is it a plain structure edit. Opens Tern makes on its own (state snapshots, git and board views, Files previews) don't route.
- `tern.route.link(fn(link, cx) -> decision?)`: link clicks in panes, the link menu's "Open link" items, surface and effect opens, and URLs the system hands Tern. `link = {url, pane, mods = {cmd, alt, shift, ctrl}}`. Runs before the built-in handling, so it can claim paths that don't exist and custom schemes.

Handlers run in plugin order until one decides. Decisions:

| Decision | Effect |
| --- | --- |
| `nil` | Next plugin, then the built-in. |
| `{block = "<plugin>.<kind>", args = {…}}` | Opens that plugin block instead, on the file's host (`route.open`; in the file's folder) or the clicked pane's host (`route.link`; in its directory). When no Ready plugin there defines the kind, an error toast says so: "Could not open the block", `No plugin on <host> defines block type <kind>`. |
| `{url = "…"}` | Opens the URL instead (from `route.open`, link routes see it once; from `route.link`, built-in handling). |
| `{path = "…", how? = …}` | Rewrites the path (and placement), then the built-in open. |
| `{handled = true}` | Nothing else runs. |

#### Chrome formatters

Pure functions: no `cx`, 4 ms budget, cached per distinct input and re-run only when it changes; the cache is cleared on reload, a new registration or `tern.chrome.refresh()`. The chrome redraws on session changes and pane output. The first plugin giving a non-`nil` result wins (status segments: every plugin's, in plugin order).

- `tern.chrome.refresh()`: drops this window's cached formatter results and redraws its tabs, status line and title on the next frame (it wakes the window). Call it when an answer depends on more than its input: a clock, a file, a process result. A segment that ticks calls it from a `tern.timer` (see `sdk/plugins/examples/longrun`). Calling it from a formatter raises `tern.chrome.refresh: not from a formatter`.
- `tern.chrome.tab_title(fn(tab) -> string?)`, `tab = {id, name?, cwd, program, title, panes, busy}`.
- `tern.chrome.window_title(fn(win) -> string?)`, `win` a table of the window's state.
- `tern.chrome.status(fn(pane) -> segments?)` for the focused pane (`{pane, cwd, program, title, busy}`; in the window `cwd` is always a string, `""` when unknown, and `busy` becomes false on command completion or program exit); `segments = {{text, icon?, tone?, command?}}`, `command` an action name run on click. Segments render as `.sl-plugin` elements with `data-plugin="<id>"`.

#### CSS

- Manifest `styles` install as global sheet `plugin:local:<id>:styles`, after Tern's own sheets; a remote host's plugin styles are `plugin:<slot>:<id>:styles`. The web tab installs its daemon's Ready plugins' `styles` from the catalog, as `plugin:0:<id>:styles`.
- `tern.css(name, source)` installs or replaces sheet `plugin:local:<id>:<name>` (`name`: letters, digits, `_`, `-`; not `styles`).
- A sheet's `url()`s resolve against the plugin's directory when it installs (`plugins/css.rs`): relative paths to files inside it become absolute; absolute paths, schemes, `..`, links out and missing files become `about:invalid` with one warning each; `data:` and `#fragment` stay. A remote host's sheets load only `data:`.
- Parse errors are logged; reload removes and re-adds every plugin sheet.

Plugin blocks show up as `data-surface="plugin.<plugin>.<block>"` on `.sf-main`/`.sf-dock`/`.sf-layer` (not as `data-role`); lens blocks are `.sf-block[data-role='lens.plugin.<plugin>.<lens>']`. The web tab runs no window entry, so `tern.css` sheets never reach it; manifest `styles` do.

#### Window events: `tern.on(name, fn)`

| Event | Handler |
| --- | --- |
| `window_start` | `(cx)`: once per plugin per window after the session settled (restored or started); a reload doesn't re-run it for a plugin that already ran it here |
| `focus` | `({pane, tab}, cx)` |
| `pane_created` / `pane_closed` | `({pane}, cx)` |
| `tab_created` / `tab_closed` | `({tab}, cx)` |
| `command_started` | `({pane, line}, cx)` |
| `command_finished` | `({pane, line, status, took_ms}, cx)` |
| `cwd` | `({pane, path}, cx)` |
| `title` | `({pane, title}, cx)` |
| `canvas_action` | `(ev, cx) -> boolean?`: only the canvas owner's handlers, in registration order; first truthy result consumes the action |

Events are delivered after the window renders, never in the middle of a session change.

#### Carly

Desktop window plugins can expose functions without adding JSON-schema tools:

```lua
tern.carly.export("greet", {
	sig = "(name: string) -> string",
	doc = "Greet someone from this plugin.",
}, function(name, cx, call)
	return "Hello, " .. name
end)

tern.carly.export("later", {
	sig = "() -> string", doc = "Answer from a callback.",
}, function(cx, call)
	tern.timer(25, function() call:reply("ready") end)
	return call:wait(1000)
end)

tern.carly.context(function(cx)
	return "Current pane " .. tostring(cx.session:focused())
end)
```

Every loaded local window plugin's registered exports and context are available to
Carly by default. Export handlers receive a fresh ordinary window-plugin `cx`;
their shared APIs and later callbacks have normal plugin capabilities and budgets.
Carly's own Lua tool can use the same environment, filesystem, process, network,
pane and window APIs. `inspect`, `configure`, `actions`, `session` and `processes`
are her higher-level tools for Tern's hosts, sessions, tabs, panes, settings,
commands and local process inventory. `read_block` reads Markdown, boards, screens
and other native blocks; `open` and `arrange` act on them directly. Installing a
plugin means trusting its local code, not creating a new sandbox.

Carly calls `await(plugins.hello.greet("Ada"))`. Every export returns an awaitable,
even synchronous ones. `help()` lists registered exports; `help("plugins.hello")` gives
their `sig` and `doc`. Lookup happens when called, so reload replaces exports without
resetting Carly's VM; pending calls fail with `plugin <id> reloaded before answering`.

An export name matches `[a-z][a-z0-9_]{0,23}`; at most 16 per plugin. `sig` and `doc`
must each contain 1–1024 bytes. Functions receive positional arguments followed by
`cx, call` and run under the usual 50 ms budget. Declare both trailing parameters
even when unused; missing fixed arguments are padded with nil so optional arguments
do not shift the context. Too many fixed arguments fail. Returns and arguments cross VMs as
JSON-safe values: functions, userdata, threads, cycles and non-finite numbers raise
with a value path. Multiple returns become an array; a single return remains one
value. Encoded values are capped at 16 KiB.

`call:reply(value)` and `call:fail(message)` answer once and return false after an
answer, timeout, cancellation or reload; `call.cancelled` is then true. Return
`call:wait(ms?)` to answer later (default 30000, maximum 120000 ms). The handle may
survive in callbacks; its `cx` may not. No return and no answer is an immediate error.

`tern.carly.context(fn)` replaces one provider; `fn(cx)` returns a string or nil.
Each provider has 4 ms; failures and overruns are dropped. Request context appends
a labelled **Plugins** heading, at most 400 characters per plugin and 1600 total,
including the plugin's exported names.

`cx:ask_carly(text)` opens Carly and submits a shown, nonempty question from any
window-plugin context, including callbacks, exports and Carly's own tool context. `cx:action(name)` accepts the same action names as key binds, including other
loaded plugins' commands. Carly has these same action capabilities, including all
built-in commands, keymap-only actions and focused-view actions. Normal argument
validation, lookup errors and operation failures still apply.

Desktop window callbacks also expose durable scheduling. Every loaded window
plugin can call `tern.carly.schedule(spec)`; Carly's Lua tool calls the same API.
A plugin-created task records its creating plugin id in `by`.

- `tern.carly.schedule(spec) -> id`: creates a task, or replaces `spec.id` while keeping its history. Errors name the invalid field; checks compile and dry-run before saving. `spec` has `title` (1–60 characters), exactly one of `when`/`on`, optional `check` source, `prompt`, anchor `pane`, `once`, event-watch `expires`, and replacement `id`. At most 50 tasks.
- `when`: `in 20m`, `at 15:00`, `at 2026-10-04 09:00`, `every 30m`, `daily 09:00`, `weekdays 09:00`, or `mon,thu 18:30`. Intervals are at least five minutes for model turns, one minute for promptless checks.
- `on`: `command_finished`, `command_started`, `pane_closed`, `pane_created`, `tab_created`, `tab_closed`, `title`, `cwd` or `focus`. Event tasks need a check or pane; `expires` defaults to `"12h"` and is at most `"7d"`. `once` defaults true for event tasks and `in`/`at`.
- `check`: source returning `function(ev, cx, state)`. It runs synchronously in its own VM under 50 ms, never awaits, and saves JSON `state`. `nil` stays quiet; `false` ends the task; string/table plus `prompt` starts a Carly turn; a string without `prompt` becomes an alert. No check means every fire starts a turn. Creation sends `ev.ev = "dry_run"`; reopening sends `"resume"` so a watch can inspect current pane state.
- `tern.carly.tasks() -> {TaskInfo}`: all windows' tasks, including heartbeat task 0. Each includes the spec, `id`, creating `window`, `by` (`carly|user|plugin:<id>|heartbeat`), `paused`, next RFC 3339 time and the last ten `runs` (`at`, `outcome`, optional `text`). Outcomes are `quiet|said|failed|missed|skipped`.
- `tern.carly.cancel(id) -> boolean`: deletes a task; false if absent or built-in task 0. Manage heartbeat through the existing interval setting.

Tasks persist across plugin reloads and launches, but fire only in their creating
window. Settings › Carly › Scheduled manages them; `carly_tasks` opens that section.
See the SDK guide below for reminder and event-watch examples.

See the [SDK guide](../../docs/sdk/src/guides/carly.md) for a complete async example.

#### Documents (desktop)

`cx.docs:open(path, {how?, line?})` returns a pane; `new_note(title, markdown)`
returns a session-owned Markdown note seeded with a title heading. Paths resolve
against the focused pane's directory like file opens; line numbers start at one.

The remaining methods return awaitables (`await(...)` in Carly, `:next(...)` in
plugins): `read(path, {from?, lines?})` returns exact text; `outline(path)` returns
`{title, level, line}` headings; `search(path, query)` returns literal,
case-sensitive matches `{line, column, text}`. `write(path, text)` replaces all
text, `append(path, text)` adds exact text at EOF, and `edit(path, spec)` accepts
one of `{find, replace, all?}`, `{line, insert}` (before the line), or
`{heading, append}` (at the section's end, keeping its subsections).
Edits return `{from, to}`, an inclusive one-based changed line span. Missing
find text and missing/ambiguous heading titles fail without changing anything.
`save(path)` waits for a buffer save to be confirmed, returning true.

Open documents include unsaved edits and use the shared buffer's undo history,
dirty state and autosave. Closed files use an atomic same-directory write,
preserving encoding and permissions; `write` can create a missing file when its
parent exists. A concurrent buffer change while preparing an edit fails with a
retry message rather than replacing newer text. Async calls fail after 30 seconds.

#### Agent conversations

`cx.agents:list()` lists agents across sessions, agent blocks and shells running
omp (`kind = "agent"` both; a shell's `command` is null), with `pane`, `command`,
`model` when known, `cwd`, `state` (`idle`, `working`, `waiting_input`, `exited`),
`delivery_error` when a queued prompt cannot be delivered, and `last_message`.
Targets accept pane ids or `cx.session:resolve` specs. Inspection methods are synchronous.

`cx.agents:start({prompt, cwd, command?, how?}) -> pane` uses New agent block
placement (`how = "split" | "tab" | "replace_if_alone"` overrides the setting).
`start` returns the pane synchronously; `cwd = "~"` or `"~/…"` expands using the
launch host's shell home, including remote launches. Its window-owned prompt is
submitted once the editable composer reports `sendable:true`, even if the launching
VM resets. Editability and focus alone do not mean its submission handler is ready.
Synchronous `:ask(agent, text)` likewise retains its prompt until that readiness
frame; bootstrap `sendable:false` is pending, not an error. Both preserve multiline
text and send exactly one TSP `send` event to native omp advertising that feature,
not a paste/Enter sequence. Older native omp fails with an actionable update error
(`delivery_error` and `wait`); its queued prompt is retained, never typed raw.
Other agents retain PTY submission. Blank prompts and concurrent pending prompts
error rather than overwrite a queue. `:interrupt(agent)` synchronously sends
Ctrl-C; `:stop(agent)` synchronously closes the block and ends the program.

Desktop `:wait(agent, {timeout?}) -> Awaitable<string?>` resolves when idle with the last
assistant text; timeout is milliseconds, default 30000. Progress OSC 9;4 drives
working/idle, paused progress or an ask overlay means waiting for input. A queued
or newly submitted prompt is not idle. Gone/exited agents and timeout fail the
awaitable, as do prompt delivery errors. Carly uses `await(...)`; plugins use `:next(function(text, err, cx) … end)`.

`:transcript(agent, {last?})` reads the omp TSP chat as chronological
`{role = "user"|"assistant", text, tools}` records, excluding thinking and UI
chrome. Tool records retain name, target, status, metadata and output text.
`last` defaults to 50 (maximum 1000; zero returns none). Other agents without an
omp chat surface return an empty transcript and no last assistant message.

#### Canvases

`tern.canvas` is a native, persistent block, not a package or Lua host worker. A window-only plugin or Carly can supply its view with the same `tern.ui` builders:

- `cx.canvas:open(spec) -> (pane?, err?)`: `spec = {title, about?, view?, md?, dock?, how?, focus?}`. Supply `view` or Markdown `md`, not both. `how` defaults to `"beside"` and `focus` to true for plugins and Carly. On a host without canvas support it returns `nil, err`.
- `cx.canvas:set(pane, change)`: `change = {title?, about?, view?, md?, dock?, set?}`. `set` maps paths within `view` (keys, or zero-based indices for unkeyed children) to a replacement node; `false` removes it. A new key appends under an existing parent. Unknown parents and invalid trees raise.
- `cx.canvas:get(pane) -> CanvasInfo?`: reads this window's replica, including `view` and `dock`; `nil` for a non-canvas or a canvas not received yet.
- `cx.canvas:list() -> {CanvasInfo}`: canvases in this session's replica, without `view` and `dock`.
- `CanvasInfo = {pane, owner, title, about, view?, dock?}`.

The owner is fixed at creation: a plugin's id, or `"carly"`. Every caller may read; plugin updates must name their own id, while Carly may update any canvas. Title, `about`, view and dock persist through plugin reloads and daemon restarts and replicate as an ordinary pane. The supplied root node is drawn, unlike a host block's region root. `dock` stays pinned at the bottom. Canvases take no keyboard input.

The view root key `__canvas` is reserved for the hidden metadata node and raises synchronously. Other user keys are preserved, including the root key `"0"`.

Limits, enforced before sending and again by the native host: an encoded change ≤ 256 KiB, ≤ 2000 nodes, depth ≤ 32, title ≤ 80 characters and `about` ≤ 2000 characters. `editor`, `input` and `image` nodes are rejected. Updates use an envelope on the existing pane-input transport, not a new daemon protocol request.

Only `action` events are routed; toggle and selection remain local to the view. `ev = {pane, owner, act, node, value?, mods?, text?, title?, about?}` includes the clicked node id and text. In the clicking window, only the owner's `tern.on("canvas_action", fn)` handlers run. The first truthy return consumes it. Without a loaded or consuming handler, a plugin-owned action toasts `Nothing handles “<act>” here`. `cx.session:event(pane, {ev = "action", id = node, act = name})` delivers the same action without a pointer (after the calling handler returns), for example from a test command; its `text`, `title` and `about` come from the canvas as the call left it, updates made just before included.

Carly's conversation VM instead registers `tern.carly.on_canvas(function(ev, cx) ... return true end)`. Its synchronous handlers have a fresh context with ordinary window-plugin API capabilities and the usual 50 ms window budget; async continuations use `:next`, not `await`. Handlers disappear when the conversation resets. Unhandled Carly clicks queue a shown agent turn carrying quoted JSON with the action, node text, title and durable `about`, which describes the button's purpose. The reply uses Carly's normal card/chips and toasts if her card is closed. iOS has no Carly fallback; the web client has no window handlers.

```lua
local pane, err = cx.canvas:open({
	title = "CI",
	about = "Retry updates this demonstration's status; it runs no programs.",
	view = tern.ui.col({
		tern.ui.node("text", { key = "status", text = "failing" }),
		tern.ui.node("badge", {
			key = "retry", text = "Retry", actions = { click = "retry" },
		}),
	}),
})
tern.on("canvas_action", function(ev, cx)
	if ev.act ~= "retry" then return false end
	cx.canvas:set(ev.pane, { set = {
		status = tern.ui.node("text", { key = "status", text = "passing" }),
	} })
	return true
end)
```

A complete window-only package is in `sdk/plugins/examples/canvas`. The hello fixture's `plugin.hello.canvas` command and `plugin-canvas` / `carly-canvas` goldens exercise both ownership paths. Headless `carly last` shows the queued Action request, also exposed as `state.carly.last_tool`.

#### Window `cx`

A `cx` is valid only during the call that received it; a stored `cx` errors when used later. Timers, process and fetch callbacks get a fresh one.

Pane and tab ids are Lua numbers. A remote host's panes carry a host tag that Tern moves into lower bits for Lua so the id stays exact in a double; pass ids back unchanged and don't compare them across windows.

- `cx.sessions:list()` / `:current()` expose session id, name, host, lock, note and tab count. `:create({name?, cwd?})` creates and shows a session on the current host; `:switch(id_or_name?)`, `:rename(id_or_name, name)`, `:close(id_or_name?)`, `:lock(id_or_name?)` and `:unlock(id_or_name?)` reuse normal session operations. Omission or `"@current"` selects the current session. Close is raw (no interactive confirmation/lock guard); the final session remains open and empty.
- `cx.hosts:list()` / `:current()` expose identity chains, connection state/detail, RTT in milliseconds and session/pane ids. Desktop `:add("user@host:port")` returns an awaitable resolving to the connected host or failing on connection failure/disconnect. A new key waits for ordinary verification: inspect `detail.fingerprint`, independently verify it, then `:trust(host, fingerprint)` (or use the host dialog). `:switch(host)` shows its last session; `:terminal(host, {cwd?, command?})` opens a focused shell tab and returns its pane. Host specs accept slots, names, addresses, `"local"` and `"@current"`. `:disconnect(host)` also forgets the remote host, leaving its programs running; local disconnect errors.
- `cx.session:panes() -> {PaneInfo}`, `:tabs() -> {TabInfo}` (`cwd` always a string, `""` when unknown), `:focused() -> pane?`, `:resolve(spec) -> pane?` (`spec`: an id, `"@focused"`, a title or a program name).
- Desktop `cx.session:settle(pane, ms?) -> Awaitable<string>` waits for shell completion (OSC 133), or the deadline, and returns the terminal's last output lines. Default 30000 ms, maximum 120000; closing the pane fails the awaitable. Plugins use `:next(function(text, err, cx) … end)`; Carly uses `await(cx.session:settle(pane))`. This shares `send_input`'s output settling rules.
- `cx.session:pane(id_or_spec) -> PaneInfo?` adds window-only `kind`, `tab`, `focused`, `floating`, `busy`, `at_prompt`, `running = {line, ms}`, `last = {line, status, took_ms}`, `exited`, `error`, `alert`, `url`, `path` and `block`; `:panes()` receives the same projection. `program`, `busy`, `at_prompt`, `running`, `last` and `exited` exist only for terminal/agent kinds; native and plugin blocks are never described as shells. Host `tern.pane.list` retains its original four fields. `tern.chrome.status` preserves its existing `StatusPaneInfo` backing-program and busy fields for every kind.
- `cx.session:read(id_or_spec, opts?) -> BlockRead | string | nil` reads real window-side models without focus. `opts.as = "text"` renders compact text; the default is a table with `kind` and `info`. Terminals include TSP text, plugin blocks expose text, browsers expose URL/title/loading/history (no JavaScript), files include unsaved edits, and git/database/notebook/board/procs/profile/screen expose their current model. Unloaded data is marked loading/failed/not sampled, never invented.
  - `terminal/agent`: `lines`, `more`, `surface`; `plugin`: `title`, `text` from main/dock/layer; `browser`: `url`, `title`, `loading`, `progress`, `error`, `back`, `forward`, `driven`.
  - `file`: `path`, `host`, `file_kind`, `mode`, `dirty`, `load`, `first`, `total`, `lines`, `caret`, `selection`; nontext files expose `size`, `image` or `hex` facts.
  - `git`: `root`, `ready`, `provisional`, `head`, `upstream`, `operation`, `staged`, `unstaged`, `conflicts`, `selection`, `open`, `commits`, `stashes`, `running`.
  - `database`: `path`, `memory`, `phase`, `read_only`, `dirty`, `area`, `schema`, `browse`, `execute`. Query rows retain SQL NULL and distinguish uncached rows.
  - `notebook`: `path`, `phase`, `kernel`, `dirty`, `active`, `cells` with capped source/outputs and execution count/state/tags.
  - `board`: `path`, `phase`, `view`, `filter`, `hide_done`, `lanes` with complete/folded and cards with text/done/tags/due/subtasks/cursor.
  - `procs`: `sampled`, `totals`, `sort`, `descending`, `tree`, `filter`, `rows`, `selected`; `profile`: `process`, `pid`, `take`, `show`, `samples`, `functions` (name/self/total), `focus`, `thread`, `query`; `screen`: `host`, `display`, `phase`, `failure`, `control`, `frame = {w, h}`.
  - Capped row lists report `more` or `<list>_more`; supported ranges include `first`/`total`. Unsupported per-kind builds return only `kind`/`info`.
  - SQL NULL cells and uncached whole-row slots are `tern.json.null`; a loaded row is a table even if every cell is NULL. Empty arrays retain the shared JSON array tag; absent object fields are omitted.
- `cx.session:surface(id_or_spec, opts?) -> SurfaceTree | string | nil` reads the live surface (else newest retained inline one), with metadata and `main`/`dock`/`layer` TSP wire nodes `{id, k, p?, c?, more?}`; whole omitted regions contribute to top-level `more`. `opts.root` selects one node. `cx.session:view(id_or_spec, opts?)` returns the block's exposed accessibility subtree without ids or bounds; hidden/unmounted blocks return `nil`, never gain focus.
- `cx.session:event(id_or_spec, ev)` sends a TSP event to its program for plugins and Carly, for example `{ev = "action", id = "main.button", act = "click"}`. A canvas has no program: it takes only `action` events (anything else raises) and delivers each to its owner as a click on node `id`, after the calling handler returns.
- `cx.screen:displays()` awaits local display ids, names, pixel sizes, scale and primary status. `cx.screen:share(display_id, {how = "view"})` opens a screen pane (`"control"` also forwards input); nil or `"main"` chooses the primary display. `status(pane)` reads connection/frame/failure facts; `stop(pane)` closes it. Pane arguments accept ids or session resolve specs.
- `cx.notebook:open(path) -> nb` opens a notebook beside the focused pane. `:cells(nb) -> {NotebookCell}` returns all cells in order with stable numeric `id`, `nbformat_id`, `kind`, complete `source`, execution `count`, `state`, and full `outputs` (streams, rich MIME bundles, results and error tracebacks). These cell ids are not row indices; they last while the loaded view lives.
- `cx.notebook:run(nb, {cell = id})` or `:run(nb, {all = true}) -> Awaitable<{NotebookCell}>` runs cells on the existing Python kernel, starting it off the UI thread if needed, and resolves with their complete output snapshots in run order. Python exceptions remain error outputs. Already-running targets error; closed notebooks, replaced cells and kernel loss fail outstanding awaits. No execution timeout is imposed; input prompts are handled by the notebook UI. VM reset drops the await, not the user's kernel execution.
- `cx.notebook:add(nb, {kind = "code"|"markdown"|"raw", source = text, after = id?}) -> cell` inserts undoably (default append; `after = 0` prepends). `:edit(nb, cell, source)` undoably replaces source while retaining outputs; it refuses queued/running cells. `:kernel_status(nb) -> NotebookKernel` returns status/interpreter/input/failure details; `:kernel_restart(nb) -> Awaitable<NotebookKernel>` restarts without confirmation and resolves when the new kernel is idle. Plugins use `:next(function(result, err, cx) … end)`; Carly uses `await`.
- Desktop `cx.git` takes a repo descriptor, local path, pane id or pane spec (`"@focused"`). Every method returns an Awaitable: Carly uses `await(...)`, plugins `:next(function(result, err, cx) … end)`. `repo(target)` reports root/branch/head/upstream/ahead/behind/operation; `status(repo)` groups staged, unstaged and conflict files.
- `cx.git:log(repo, {limit = 50, path = "src/main.rs"})` follows that file's HEAD history; without `path` it reads the git graph across refs. `diff(repo, {path?, staged?, rev?})` returns unified text: unstaged by default, index for `staged = true`, or a commit patch for `rev` (not both).
- `cx.git:stage(repo, {"path"})`, `unstage`, `commit(repo, message, {amend?})`, `branches(repo)`, `checkout(repo, name, {detached?})`, `create_branch(repo, name, {at?})`, `stash_push(repo, {message?})`, `stash_pop(repo, {index = 0})` use the same configured engine as git blocks. Mutations share their serialized worker, undo journal and refresh; errors reject normally. Paths are literal and repo-relative; an empty path list changes nothing. `open(repo, {how = "tab"})` returns a git pane id.
- Desktop `cx.db:open(path, {read_only = true}?) -> Awaitable<Database>` opens an existing local SQLite file on an ordered database worker, without opening a pane. Relative paths use the focused pane's cwd (home without one). The opaque numeric handle belongs to its Lua VM, which owns the connection until dropped. SQLite opens read-only by default; only explicit `{read_only = false}` permits `:exec(db, sql) -> Awaitable<tern.json.null>`. Writes autocommit unless SQL explicitly starts a transaction.
- `cx.db:tables(db) -> Awaitable<{string}>` lists main's user tables and views in name order; `:schema(db, table) -> Awaitable<string>` returns stored CREATE SQL or fails for an unknown name. `:query(db, sql, {limit = 1000}?) -> Awaitable<{columns, rows}>` accepts one row-producing read-only statement, even on writable handles. The limit caps returned rows; zero returns column names only. Rows are positional arrays: NULL is `tern.json.null`, blobs are `{blob = {byte, ...}}`, integers outside the exact Luau number range are `{integer = decimal_string}`, and nonfinite reals are `{real = "inf"|"-inf"}`. All operations run off the UI thread; errors fail the awaitable. Plugins use `:next(function(result, err, cx) … end)` and Carly uses `await`.
- Desktop `cx.board:open(path, {how = "beside"}) -> pane` opens or reveals a task board. `boards()` awaits open boards and task/Kanban Markdown files at local pane cwds and checkout roots. `read(path_or_pane, {rows = 500})` awaits the common board-reader lanes/cards; `from` selects the first lane, `more` reports omitted data. Relative paths use the focused local pane's cwd.
- `cx.board:add(board, {lane = "Doing", text = "Ship", tags = {"release"}, due = "2026-10-05", subtasks = {"Review"}})` awaits a card id. `move(card_id, lane_title_or_id, {position = 1})`, `check(card_id, true)`, `edit(card_id, {text?, tags?, due?})`, `remove(card_id)` all await completion. Supplied metadata replaces that field only; `{tags = {}}` clears tags, `{due = false}` clears due. Positions are one-based, counted without the moved card; omitted means append. Done-lane movement/checking follows the board engine.
- `cx.board:add_lane(board, {title = "Review", position?})`, `rename_lane(board, lane_title_or_id, title)` and `remove_lane(board, lane_title_or_id)` await their changes (adding returns a lane id; removing also removes its cards). Card/lane ids from `read` or `add` are opaque, stable across edits, invalid after file reload/reopen; duplicate lane titles require ids. Open boards use their live model, Undo, rendering and autosave; closed boards retain model identities and save atomically off the window thread. Plugins use `:next(function(result, err, cx) … end)`; Carly uses `await`.
- `cx.browser:call(op) -> Awaitable<BrowserResult>` runs the same operations as `tern browser`. Plugins use `:next(function(result, err, cx) … end)`; Carly uses `await(cx.browser:call({op = "snapshot", block = pane}))`. Browser failures resolve as `{error = {kind, message}}`, successes as `{ok = answer}`; VM reset drops late answers.
- Browser `snapshot` takes `root?` (stable ref or CSS selector), `depth?`, `nodes?` (400, maximum 3000), `mode? = "outline" | "text"` and `format? = "tree" | "text"`. It returns URL/title, the visible accessibility-like tree or text, omitted-node count and iframe list; passwords are masked. It does not enable Tern's driven-page/dialog policy, though native platform evaluation installs its driver delegate. `act` takes `action = "click" | "fill" | "press" | "select" | "check" | "uncheck" | "hover" | "scroll"`, `ref`, `text?`, `keys?` (chord or array), `dx?`, `dy?`; stale refs answer `not_found`. Carly can use every browser operation with ordinary window-plugin capabilities.
- `cx.session:sessions() -> {SessionInfo}` lists `{id, name, current, locked, tabs}`; `:layout(tab) -> TabLayout?` reads `{tab, root, floats, zoomed, focus}`. `root` has `pane` at a leaf, or `{split = "right"|"down", ratio, [1], [2]}`; floats are `{pane, over, corner = "tl"|"tr"|"bl"|"br"}`.
- `cx.session:find_tab(spec, session?) -> tab?` matches a one-based position or title words in that session (default current); `:find_session(spec) -> session?` matches id, exact name, then name ignoring case; `:tab_of(pane) -> tab?` includes floats.
- `TabInfo` also supplies `session`, `color`, `position` (one-based) and `pane` (focused); these invalidate the chrome formatter cache when changed.
- `cx.layout`:
  - `:new_tab(launch?, reveal?) -> pane?`, `:split(target, dir, launch?, reveal?) -> pane?`, `:tab(spec, reveal?) -> (tab?, err?)`
  - `:focus(pane)`; `:close(pane)` uses raw session close and has no return for plugins and Carly.
  - `:move(pane, target, dir|"swap", reveal?) -> boolean`; `:resize(pane, dir, cells) -> boolean` (negative shrinks)
  - `:move_to_tab(pane, tab, reveal?) -> (boolean, why?)`, `:move_to_new_tab(pane, session?, reveal?) -> (tab?, why?)`
  - `:float(pane, over?, corner?, reveal?) -> (boolean, why?)`; `:dock(pane, target?, dir?, reveal?) -> (boolean, why?)`. Float defaults to the leaf taking its old area; dock defaults to its original split, else beside its owner.
  - `:even(tab)`, `:name_tab(tab, name?)` (nil/blank restores the pane label), `:color_tab(tab, color?)` (nil clears), `:order_tab(tab, position)` (one-based), `:rename_session(session, name) -> (boolean, why?)`
  - `:snapshot() -> LayoutSnapshot`, `:restore(snapshot) -> (boolean, why?)`: trees, floats, names, colors and order, not programs. Restore refuses if blocks opened or closed since, or a saved session disappeared.
  - `:arrange({session?, rest?, tabs}) -> ({TabArrangement}?, why?)`: one atomic regrouping. Each group is `{tab?, name?, color?, blocks = {id_or_spec, ...}, split? = "columns"|"rows"|"grid"}`; tab accepts an id or `find_tab` spec. Empty `blocks` is rename-only. Groups lead the tab list in order, reuse an explicit tab or the tab holding most of their blocks (ties: first), and close emptied tabs without ending programs. `rest = "keep"` (default) leaves unmentioned blocks; `"last"` collects them into a final **Other** tab. Unknown/duplicate/cross-host blocks refuse before any change. Results contain `{id, position, name, blocks}`; focus stays with the previously focused block.
- `reveal = {focus = boolean}`: plugins and Carly share existing defaults (including `move` revealing; a default `split` changes its target tab's focus without switching tabs). Explicit true reveals the result; false preserves shown focus. `dir` is `right|down|left|up`; colors are the tab menu's red/orange/yellow/green/teal/blue/purple/pink.
- `launch = {cwd?, command?, block?, args?}`: a shell (running `command` when set) or plugin block `block = "<plugin>.<kind>"`.
- `cx:run(pane, text)`: types into a pane (end with `"\r"` to run).
- `cx:open(target, how?, reveal?)`: built-in open of a path or URL; plugin calls don't run routes again. Carly's context routes file opens with origin `carly` and URLs through `tern.route.link`.
- `cx:new_block(kind, args?, how?, reveal?) -> pane?`: on the window's current host; `nil` (no toast) when no Ready plugin there defines `kind`.
- `cx:command(id)`: runs a built-in command (built-in ids only; else ``unknown command `<id>` ``); overrides don't run again.
- `cx:toast(level, text, sub?)`, `cx:copy(text)`.

Layout changes replicate to other windows of the session; focus stays this window's own.

**Carly contexts.** Carly has ordinary loaded-window-plugin API capabilities, including revealing moves, raw closes, typing into any specified pane, every command/action, processes and network requests. Normal argument validation, lookup errors, operation failures and resource budgets still apply. The first layout mutation captures one per-turn snapshot; when the turn ends, a changed arrangement offers one **Carly rearranged your workspace · Undo** toast. A scoped context expires after its call (including each coroutine slice).

**Workspaces.** `cx.layout:tab(spec)` builds a tab from a tree: `spec = {cwd?, name?, split?, ratio?, launch?, [1] = spec, [2] = spec}`; `[1]` and `[2]` are the two sides of `split`, `cwd` is inherited downward, a leaf runs its `launch` (default: a shell). It returns the tab id (`nil` when the first leaf can't start, and no tab opens) and, when any pane couldn't start, a second value: an error string such as ``could not start block `<kind>` `` (several comma-separated; a command shows as `` `<command>` ``). A split whose new side can't start (an unknown block kind) is left out with its subtree while everything else is built and the tab named. Nothing is toasted: check the error (`local tab, err = cx.layout:tab(spec)`) and report it. Run it from `window_start` to open a workspace at launch.

## 5. Lifecycle

- **Load.** Each context creates a VM per allowed plugin, runs its entry, and the `tern.*` registration calls made during that run fill the plugin's tables. A load error marks the plugin failed (`tern plugin list`: `failed: <first line>`); the others load normally.
- **Reload.** Triggered by a change in a watched folder, `tern plugin reload` and every mutating `tern plugin` verb (daemon), the palette's "Reload plugins" and Preferences › Plugins.
  - Host: workers stop and start again. Running plugin blocks move to the new worker and restart from their last `save`d state; running lens captures finish on the worker that opened them. Windows receive the new catalog.
  - Window: VMs are dropped and recreated, `plugin:local:*` sheets removed and re-added, the keymap's plugin layer rebuilt. `window_start` runs only for plugins that never ran it in this window. A window also reloads when this machine's daemon sends a new catalog (`tern plugin reload`), and a reload whose load failures match the previous load's does not toast them again.
- **Daemon restart.** Plugin blocks restore with their saved state on a blank screen (anything outside their view is gone), never as a login shell.

## 6. Budgets and failures

| Call | Budget |
| --- | --- |
| Window chrome formatters, `available` | 4 ms |
| Every other window call | 50 ms |
| Every host call | 2 s |
| `spawn` filter, as the daemon waits | 50 ms per plugin |
| Memory per VM | 256 MiB |

- A call over budget raises `tern: <hook> exceeded <n> ms`, and that hook stays disabled until the next reload.
- Any handler error shows a toast "Plugin `<name>`: `<hook>` failed" with the error's first line beneath, and is logged; host errors go to the windows of the pane concerned. The plugin keeps running; only that call is lost.
- Budgets catch accidents (a loop, a slow parse). Long work belongs in `tern.process.run` or a timer, never in a loop on the UI thread.
- Reads are capped: `lines` defaults to 60 (maximum 2000), `rows` to 25 (500), tree `nodes` to 500 (5000), and text `max_chars` to 8000 (64000). File `from` is one-based; terminal `scrollback` defaults to true; tree `depth` defaults to all (maximum 64). Omission markers name the option that reads further. Native read work counts toward the same 50 ms window budget.
- Carly's async callbacks have ordinary window-plugin API capabilities and receive a fresh scoped context.
- Carly's separate VM has a 64 MiB memory limit, captures `print` output, and has no plugin registration members. Its coroutine slices preempt the root after 8 ms and fail non-yieldable work after 50 ms; the driver additionally enforces 1 s CPU per call and a 30 s default wall timeout (120 s maximum). A failed Carly call does not disable future calls. Plugin budgets and disable-on-trip behavior above are unchanged.

## 7. JIT

On macOS, Linux and Windows, Luau compiles plugin code to native code where the CPU supports it, else interprets. The macOS app carries the `com.apple.security.cs.allow-jit` entitlement for it. iOS forbids executable memory, so it always interprets. `tern.runtime.jit` and `tern plugin list --json` (`"jit"`) say which runs.

## 8. CLI

`tern plugin` manages this machine's plugins folder. Every verb accepts `--json` and `--window`. Local sources (`install`, `link`) expand a leading `~` to the home directory.

| Command | Does | Prints |
| --- | --- | --- |
| `tern plugin list` | The running daemon's catalog, else the folder's (no plugin run) | One line per plugin: `ID VERSION NAME — N blocks, M lenses[, window]  ready\|disabled\|failed: …`, then `problem DIR: ERROR` lines; `no plugins` when empty |
| `tern plugin reload` | The daemon loads every plugin again | Same as `list`; exit 1 when a plugin failed or there are problems; fails with `no daemon running` without one |
| `tern plugin dir` | | The plugins folder |
| `tern plugin install SRC [--force]` | `SRC` starting with `https://`, `http://`, `git@`, `ssh://` or `github.com/` is cloned (`git clone --depth 1`; `github.com/OWNER/REPO/PATH` takes the package from the clone's directory `PATH`), anything else is a local directory; validated, then copied to `<plugins>/<id>` without `.git` | `installed ID VERSION → DIR`. An installed id fails `ID is already installed (DIR); --force replaces it`. A linked id fails `ID is linked (DIR); use unlink first`, with or without `--force`. Git sources take the default branch; to pin a commit, clone it yourself and install the directory |
| `tern plugin remove ID` | Deletes an installed copy | `removed ID (DIR)`; a linked id fails `ID is linked; use unlink` |
| `tern plugin link DIR` | Uses the package where it is (`<plugins>/<id>.path`) | `linked ID VERSION → DIR` |
| `tern plugin unlink ID` | Removes the `.path` file | `unlinked ID (FILE)`; an installed id fails `ID is installed, not linked; use remove` |
| `tern plugin types DIR` | Writes `DIR/tern.d.luau` | `wrote FILE` |

After `install`, `remove`, `link` and `unlink` the daemon reloads; the command then prints the plugins that failed and the folder's problems, or `no daemon running; changes apply at next start`.

## 9. Preferences › Plugins

- A master switch (`plugins`).
- A row per local plugin: name, `version · id`, status (the worse of the daemon's and the window's), and a switch that edits `plugins_disabled`. Changing either switch saves the settings and reloads the daemon and the window.
- Buttons: Reload, Open plugins folder, Install… (a git URL or path; on iOS the page points to the Files-app folder instead). The placeholder suggests `~/src/plugin`, but local paths aren't `~`-expanded: enter an absolute path.
- Plugins of attached remote hosts are listed read-only under each host's name.

## 10. Examples

### A lens

`plugin.toml`:

```toml
schema = 1
id = "todo"
name = "Todos"
version = "0.1.0"
host = "host.luau"

[[lenses]]
id = "grep"
match = ["rg TODO*", "grep * TODO *"]
```

`host.luau`:

```lua
local tern = require("tern")
local ui = tern.ui

tern.lens.define("grep", {
	open = function(run, _cx)
		return { cwd = run.cwd, rows = {} }
	end,
	line = function(state, l)
		local path, line = tern.parse.location(l.text)
		if path and line then
			table.insert(state.rows, { { ui.path(path, state.cwd), ":" .. line }, l.text })
		end
	end,
	finish = function(_state, _status) end,
	view = function(state)
		if #state.rows == 0 then
			return nil -- raw output
		end
		return ui.table({ { id = "at", head = "Where" }, { id = "text", head = "Line", grow = 1 } }, state.rows)
	end,
})
```

### A block

```toml
[[blocks]]
id = "counter"
title = "Counter"
```

```lua
local tern = require("tern")
local ui = tern.ui

local function button(label)
	local node = ui.badge(label, "accent")
	node.p = node.p or {}
	node.p.actions = { click = label }
	return node
end

tern.block.define("counter", {
	init = function(_cx, args, saved)
		return { count = if saved then saved.count else tonumber(args[1]) or 0 }
	end,
	title = function(state)
		return "Counter " .. state.count
	end,
	view = function(state, _cx)
		return { main = ui.col({
			ui.text({ ui.span("Count: ", "muted"), ui.span(tostring(state.count), "strong num") }),
			ui.row({ button("-"), button("+") }),
		}) }
	end,
	key = function(state, key, _cx)
		local k = key.text or key.name
		if k == "+" or k == "-" then
			state.count += if k == "+" then 1 else -1
		end
	end,
	event = function(state, ev, _cx)
		if ev.ev == "action" then
			state.count += if ev.act == "+" then 1 else -1
		end
	end,
	save = function(state)
		return { count = state.count }
	end,
})
```

### A command, a bind and an override

```lua
local tern = require("tern")

tern.command({
	id = "scratch",
	title = "Open scratch file",
	icon = "file",
	run = function(cx)
		cx:open(tern.plugin.data .. "/scratch.md", "beside")
	end,
})

tern.bind("cmd+shift+j", "plugin.mine.scratch")
tern.bind("cmd+alt+r", function(cx)
	local pane = cx.session:focused()
	if pane then
		cx:run(pane, "cargo test\r")
	end
end)

tern.override("new_tab", function(cx)
	cx:toast("info", "New tab")
	cx:command("new_tab") -- the built-in; this override doesn't run again
	return true
end)
```

### Routing `*.json` to a block

The block (`viewer` in plugin `json`) is declared and defined in the host half; the window half routes to it:

```lua
tern.route.open(function(req, _cx)
	if string.sub(req.path, -5) == ".json" and req.how ~= "replace" then
		return { block = "json.viewer", args = { req.path } }
	end
	return nil
end)
```

Adding `files = ["*.json"]` to the `[[blocks]]` entry also offers "Open with …" in file menus without taking over every open.

### A workspace

`window.luau` that opens `nvim` beside `cargo watch` in a new tab when a window starts:

```lua
local tern = require("tern")

tern.on("window_start", function(cx)
	cx.layout:tab({
		name = "stencil",
		cwd = tern.getenv("HOME") .. "/work/stencil",
		split = "right",
		{ launch = { command = "nvim" } },
		{ launch = { command = "cargo watch -x check" } },
	})
end)
```

## 11. Writing plugins

1. `tern plugin link ~/src/my-plugin` while developing: Tern loads it in place and reloads on every save.
2. `tern plugin types ~/src/my-plugin` writes `tern.d.luau`. With [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp), add it to `luau-lsp.types.definitionFiles` so `host.luau` and `window.luau` type-check and complete. Annotate a definition as `BlockDef<MyState>` / `LensDef<MyState>` to type its state.
3. Watch the log for `plugin handler failed` and `plugin bind left out`; `tern plugin list` shows load errors.

The `crates/plugins/fixtures/hello` package exercises every surface (a lens, a block, hooks, a command, a bind, an override, routes, chrome, CSS, a workspace).
