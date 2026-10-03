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
| `id` | yes | `^[a-z][a-z0-9-]{0,31}$`; unique on the machine (a later folder in sort order with the same id is a problem). |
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

**Storage and files**

- `tern.kv.get(key) -> any`, `tern.kv.set(key, value)` (`nil` deletes): JSON values in `<data>/kv.json`, rewritten atomically (temp file + rename) on every set. Each VM keeps the map in memory and re-reads `kv.json` when its (mtime, length) changed, so both halves and every window share one coherent store; a set never writes back a stale copy.
- `tern.fs.read(path) -> string` (raw bytes, no UTF-8 check), `write(path, text)`, `list(path) -> {string}` (sorted names), `exists(path) -> boolean`, `mkdir(path)` (with parents), `remove(path)` (directories recursively). Synchronous, on this context's machine; relative paths resolve against the plugin folder; failures raise.

**Processes**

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

Every node takes `key`, `tone`, `role` and `collapsed` props. To make a node clickable, set `node.p.actions = {click = "name"}`; the click arrives as event `{ev = "action", act = "name", …}`.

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
- `tern.pane.list() -> {{pane, cwd?, program, title}}`. A block's own pane is listed before its `init` runs.

### 4.3 Window context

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

- `tern.route.open(fn(req, cx) -> decision?)`: file opens a person asks for. `req = {path, line?, col?, host, how, origin}`; `path` is absolute (canonical when it exists); `host` is the file's host name; `how` is `default|beside|below|split|tab|replace|preview`; `origin` is `palette|files|drop|link|system|cli`. Runs before the built-in open (and before databases and notebooks take their blocks) for the palette, the Files pane, drops, file links in panes and file blocks, the system (Finder's Open With, the Dock), and `tern open` from any pane: a daemon pane's `tern open` is relayed by the daemon to a window that takes opens, and only when none does is it a plain structure edit. Opens Tern makes on its own (state snapshots, git and board views, Files previews) don't route.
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

- `tern.chrome.refresh()`: drops this window's cached formatter results and redraws its tabs, status line and title on the next frame (it wakes the window). Call it when an answer depends on more than its input: a clock, a file, a process result. A segment that ticks calls it from a `tern.timer` (see `docs/sdk/examples/longrun`). Calling it from a formatter raises `tern.chrome.refresh: not from a formatter`.
- `tern.chrome.tab_title(fn(tab) -> string?)`, `tab = {id, name?, cwd, program, title, panes, busy}`.
- `tern.chrome.window_title(fn(win) -> string?)`, `win` a table of the window's state.
- `tern.chrome.status(fn(pane) -> segments?)` for the focused pane (`{pane, cwd, program, title}`; in the window `cwd` is always a string, `""` when unknown); `segments = {{text, icon?, tone?, command?}}`, `command` an action name run on click. Segments render as `.sl-plugin` elements with `data-plugin="<id>"`.

#### CSS

- Manifest `styles` install as global sheet `plugin:local:<id>:styles`, after Tern's own sheets; a remote host's plugin styles are `plugin:<slot>:<id>:styles`. The web tab installs its daemon's Ready plugins' `styles` from the catalog, as `plugin:0:<id>:styles`.
- `tern.css(name, source)` installs or replaces sheet `plugin:local:<id>:<name>` (`name`: letters, digits, `_`, `-`; not `styles`).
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

Events are delivered after the window renders, never in the middle of a session change.

#### Window `cx`

A `cx` is valid only during the call that received it; a stored `cx` errors when used later. Timers, process and fetch callbacks get a fresh one.

Pane and tab ids are Lua numbers. A remote host's panes carry a host tag that Tern moves into lower bits for Lua so the id stays exact in a double; pass ids back unchanged and don't compare them across windows.

- `cx.session:panes() -> {PaneInfo}`, `:tabs() -> {TabInfo}` (`cwd` always a string, `""` when unknown), `:focused() -> pane?`, `:resolve(spec) -> pane?` (`spec`: an id, `"@focused"`, a title or a program name).
- `cx.layout`:
  - `:new_tab(launch?) -> pane?`
  - `:split(target, dir, launch?) -> pane?` with `dir` one of `right|down|left|up`
  - `:focus(pane)`, `:close(pane)`, `:move(pane, target, dir)`, `:resize(pane, dir, cells)` (negative shrinks)
  - `:tab(spec) -> (tab?, err?)`: the workspace builder (below)
- `launch = {cwd?, command?, block?, args?}`: a shell (running `command` when set) or plugin block `block = "<plugin>.<kind>"`.
- `cx:run(pane, text)`: types into a pane (end with `"\r"` to run).
- `cx:open(target, how?)`: built-in open of a path or URL; routes don't run again.
- `cx:new_block(kind, args?, how?) -> pane?`: on the window's current host; `nil` (no toast) when no Ready plugin there defines `kind`.
- `cx:command(id)`: runs a built-in command (built-in ids only; else ``unknown command `<id>` ``); overrides don't run again.
- `cx:toast(level, text, sub?)`, `cx:copy(text)`.

Layout changes replicate to other windows of the session; focus stays this window's own.

**Workspaces.** `cx.layout:tab(spec)` builds a tab from a tree: `spec = {cwd?, name?, split?, launch?, [1] = spec, [2] = spec}`; `[1]` and `[2]` are the two sides of `split`, `cwd` is inherited downward, a leaf runs its `launch` (default: a shell). It returns the tab id (`nil` when the first leaf can't start, and no tab opens) and, when any pane couldn't start, a second value: an error string such as ``could not start block `<kind>` `` (several comma-separated; a command shows as `` `<command>` ``). A split whose new side can't start (an unknown block kind) is left out with its subtree while everything else is built and the tab named. Nothing is toasted: check the error (`local tab, err = cx.layout:tab(spec)`) and report it. Run it from `window_start` to open a workspace at launch.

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

## 7. JIT

On macOS, Linux and Windows, Luau compiles plugin code to native code where the CPU supports it, else interprets. The macOS app carries the `com.apple.security.cs.allow-jit` entitlement for it. iOS forbids executable memory, so it always interprets. `tern.runtime.jit` and `tern plugin list --json` (`"jit"`) say which runs.

## 8. CLI

`tern plugin` manages this machine's plugins folder. Every verb accepts `--json` and `--window`. Local sources (`install`, `link`) expand a leading `~` to the home directory.

| Command | Does | Prints |
| --- | --- | --- |
| `tern plugin list` | The running daemon's catalog, else the folder's (no plugin run) | One line per plugin: `ID VERSION NAME — N blocks, M lenses[, window]  ready\|disabled\|failed: …`, then `problem DIR: ERROR` lines; `no plugins` when empty |
| `tern plugin reload` | The daemon loads every plugin again | Same as `list`; exit 1 when a plugin failed or there are problems; fails with `no daemon running` without one |
| `tern plugin dir` | | The plugins folder |
| `tern plugin install SRC [--force]` | `SRC` starting with `https://`, `http://`, `git@`, `ssh://` or `github.com/` is cloned (`git clone --depth 1`), anything else is a local directory; validated, then copied to `<plugins>/<id>` without `.git` | `installed ID VERSION → DIR`. An installed id fails `ID is already installed (DIR); --force replaces it`. A linked id fails `ID is linked (DIR); use unlink first`, with or without `--force`. Git sources take the default branch; to pin a commit, clone it yourself and install the directory |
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
