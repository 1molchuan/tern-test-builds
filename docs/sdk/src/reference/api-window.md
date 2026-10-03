# Window API

The window context runs `window.luau` in every Tern window on the machine,
each window with its own VM per plugin, on that window's UI thread. It owns
palette commands, key binds, overrides of built-in commands, routing of file
opens and link clicks, chrome formatters, global CSS, window events and
layout scripting. Because it shares the UI thread, its budgets are short:
50 ms per call (including running the entry at load), 4 ms for chrome
formatters and `available` checks. See
[Runtime, Budgets, and JIT](../concepts/runtime.md).

The web client runs no Lua, so window halves don't exist there. iOS runs
them interpreted.

## Registration

Every registering member (`tern.command`, `tern.bind`, `tern.override`,
`tern.route.*`, `tern.chrome.*`, `tern.css`, `tern.on`) may be called while
the entry loads or later, from any handler. Registrations made during a call
take effect when the call returns: the palette rows, the keymap's plugin
layer and the formatters are read again, and new sheets are installed. A
reload drops them all with the VM and runs the entry again.

Plugins are ordered by id. "Plugin order" below means that order, and within
one plugin, registration order.

## Pane and tab ids

Pane and tab ids are Lua numbers. A pane on a remote host carries a host tag
that Tern moves from bit 56 down to bit 44 for Lua, so the id stays exact in
a double. Pass ids back unchanged, as received from `cx.session`, payloads
and `cx.layout` results; don't compute with them or compare them across
windows.

## `tern.command`

```lua
tern.command: (def: CommandDef) -> ()

type CommandDef = {
	id: string,
	title: string,
	icon: string?,
	group: string?,
	keys: { string }?,
	available: ((cx: WindowCx) -> boolean)?,
	run: (cx: WindowCx) -> (),
}
```

Adds a palette row and the action `plugin.<plugin>.<id>`, which key binds
(`tern.bind`, `settings.json` `keybinds`) and status segments can name.

| Field | Required | Meaning |
| --- | --- | --- |
| `id` | yes | ASCII letters, digits, `_` and `-`; not `bind` |
| `title` | yes | Palette label |
| `icon` | no | A Tern icon name; unknown or absent shows `puzzle` |
| `group` | no | Palette group (default: the plugin's `name`) |
| `keys` | no | Default chords, each bound to the action as `tern.bind` would (`"cmd+shift+h"`, sequences `"ctrl+a>c"`) |
| `available` | no | Called each time the palette lists rows; a falsy result hides the row. 4 ms budget, hook `available plugin.<plugin>.<id>`; an error hides the row |
| `run` | yes | Runs the command, hook `command <id>`, 50 ms |

Raises ``tern.command: bad id `<id>` (letters, digits, `_` and `-`; not
`bind`)``, and a conversion error when `title` is not a string or `run` is
not a function.

Registering an `id` again replaces the row; its `keys` are added to the
binds already registered.

```lua
tern.command({
	id = "scratch",
	title = "Open scratch file",
	icon = "file",
	keys = { "cmd+alt+j" },
	run = function(cx)
		cx:open(tern.plugin.data .. "/scratch.md", "beside")
	end,
})
```

## `tern.bind`

```lua
tern.bind: (chord: string, action: string | ((cx: WindowCx) -> ())) -> ()
```

| Parameter | Type | Meaning |
| --- | --- | --- |
| `chord` | `string` | Keys as `settings.json` `keybinds` spells them: `+`-joined modifiers (`ctrl`, `alt`/`opt`, `shift`, `cmd`/`super`) and a key, sequences `>`-joined |
| `action` | `string` or function | An action name ([Built-in Actions](actions.md)), or a function |

A function gets the action name `plugin.<plugin>.bind.<n>`, where `n` counts
this plugin's function binds from 0 in registration order; it runs with a
fresh `cx` as hook `bind <n>`.

Raises `tern.bind: the action is a name or a function`. Nothing else is
checked at the call: the keymap reads the bind when it is rebuilt, and leaves
it out, logging `plugin bind left out`, when the chord or the action name
doesn't parse, or when Tern's defaults or the keyboard preset already bind
the chord, a sequence it starts, or a sequence that starts with it. A user's
`keybinds` entry for the same keys replaces the plugin's.

Keymap layers, lowest first: Tern's defaults and the keyboard preset, the
plugins' binds, the user's `keybinds`. See
[Commands, Keys, and Overrides](../guides/commands.md#keymap-layering).

```lua
tern.bind("ctrl+alt+shift+h", "plugin.hello.say_hi")
tern.bind("ctrl+alt+shift+t", function(cx)
	local pane = cx.session:focused()
	if pane then
		cx:run(pane, "cargo test\r")
	end
end)
```

## `tern.override`

```lua
tern.override: (command_id: string, fn: (cx: WindowCx) -> boolean?) -> ()
```

Runs `fn` before built-in command `command_id` each time it runs, from the
palette, a key, a menu, or another part of Tern. Overrides run in plugin
order; the first that returns a truthy value stops the rest and skips the
built-in. A handler that raises counts as `false`. Hook name
`override <command_id>`.

| Parameter | Type | Meaning |
| --- | --- | --- |
| `command_id` | `string` | A built-in command id ([Built-in Actions](actions.md#commands)) |
| `fn` | function | Returns `true` to replace the built-in |

Raises ``tern.override: unknown command `<id>` ``. Only palette commands can
be overridden; other action names (`palette`, `goto_tab:N`, `edit.*`, …) are
not commands.

While any plugin handler runs, the window's plugins are out of reach: a
built-in reached from a handler (`cx:command`, `cx:open`, `cx.layout:new_tab`)
runs Tern's own behavior with no overrides and no routes. An override can
therefore call its own command without recursing:

```lua
tern.override("new_tab", function(cx)
	cx:toast("info", "New tab")
	cx:command("new_tab")
	return true
end)
```

## `tern.route.open`

```lua
tern.route.open: (fn: (req: OpenRequest, cx: WindowCx) -> RouteDecision?) -> ()

type OpenRequest = {
	path: string,
	line: number?,
	col: number?,
	host: string,
	how: How,
	origin: Origin,
}

type How = "default" | "beside" | "below" | "split" | "tab" | "replace" | "preview"
type Origin = "palette" | "files" | "drop" | "link" | "system" | "cli"
```

Registers a handler for file opens a person asks for. Handlers run in plugin
order until one returns a decision; with none, Tern opens the file itself.
Hook name `route.open`.

| Field | Meaning |
| --- | --- |
| `path` | Absolute path; canonical (symlinks and `..` resolved) when it exists |
| `line`, `col` | Position to reveal, 1-based, when the request names one |
| `host` | Name of the host the file lives on |
| `how` | Where it would open: `default`, `beside`, `below`, `split`, `tab`, `replace` (in place of the focused block), `preview` |
| `origin` | What asked: `palette`, `files` (the Files pane), `drop`, `link` (a file link in a pane or file block), `system` (Finder's Open With, the Dock), `cli` (`tern open`) |

`tern open` in a daemon pane is relayed to a window that takes opens, where
this route runs. Opens Tern makes on its own (restoring state, git and board
views, Files previews) don't route.

```lua
tern.route.open(function(req, _cx)
	if req.path:sub(-5) == ".json" and req.how ~= "replace" then
		return { block = "jsonx.viewer", args = { req.path } }
	end
	return nil
end)
```

## `tern.route.link`

```lua
tern.route.link: (fn: (link: LinkRequest, cx: WindowCx) -> RouteDecision?) -> ()

type LinkRequest = {
	url: string,
	pane: number?,
	mods: { cmd: boolean, alt: boolean, shift: boolean, ctrl: boolean },
}
```

Registers a handler for link clicks in panes, the link menu's "Open link"
items, opens requested by host plugins and surfaces, and URLs the system
hands Tern. It runs before any built-in handling, so it can claim custom
schemes and paths that don't exist. Hook name `route.link`.

| Field | Meaning |
| --- | --- |
| `url` | The link as clicked (`https://…`, `file://…`, a path, a custom scheme) |
| `pane` | The pane the link is in; `nil` when there is none (the declaration says `number`) |
| `mods` | Modifiers held: `cmd` (⌘, Super on PCs), `alt`, `shift`, `ctrl` |

```lua
tern.route.link(function(link, cx)
	local ticket = link.url:match("^jira://(%u+%-%d+)$")
	if ticket then
		cx:open("https://example.atlassian.net/browse/" .. ticket)
		return { handled = true }
	end
	return nil
end)
```

## Route decisions

```lua
type RouteDecision = {
	block: string?,
	args: { string }?,
	url: string?,
	path: string?,
	how: How?,
	handled: boolean?,
}
```

A handler returns `nil` to pass, or a table. The first field present, in the
order below, decides; the others are ignored.

| Decision | From `route.open` | From `route.link` |
| --- | --- | --- |
| `nil` | Next handler, then the built-in open | Next handler, then the built-in handling |
| `{ block = "<plugin>.<id>", args = {…} }` | Opens that plugin block with `args` on the file's host (`req.host`), in the file's directory, placed by the request's `how` | Opens the block on the clicked pane's host, in the pane's directory, beside the pane when ⌥ was held |
| `{ url = "…" }` | Treats the URL as a clicked link: link routes see it once, then the built-in handling | The built-in link handling of that URL (routes don't run again) |
| `{ path = "…", how = … }` | Replaces the path (and the placement, when `how` is set), then the built-in open | Opens the path in a file block on the pane's host, placed by `how` (default: beside with ⌥, else default) |
| `{ handled = true }` | Nothing else runs | Nothing else runs |

A route whose `block` names a kind no Ready plugin on that host defines
opens nothing and toasts an error: "Could not open the block", with `No
plugin on <host> defines block type <kind>` beneath (also logged as `no
plugin block type for a route decision`). The decision still counts: the
built-in open doesn't run.

A bad result is reported as a failure of the route's hook and counts as
`nil`:

- `a route returns a decision table or nil`;
- ``a route decision has an unknown how `<how>` ``;
- `a route decision sets block, url, path or handled = true`.

## Chrome formatters

Pure functions over a small input table: no `cx`, 4 ms budget, hook names
`tab_title`, `window_title` and `status`. Each plugin has one formatter of
each kind (a later call replaces it). Results are cached per distinct input
(up to 256 inputs per kind, then the cache starts over) and the cache is
cleared whenever a plugin's registrations change or a plugin calls
[`tern.chrome.refresh`](#ternchromerefresh), so otherwise a formatter runs
again only when its input changes. Failures are toasted at the window's
next poll; a formatter that runs past 4 ms is disabled until the next
reload.

### `tern.chrome.tab_title`

```lua
tern.chrome.tab_title: (fn: (tab: TabInfo) -> string?) -> ()

type TabInfo = {
	id: number,
	name: string?,
	cwd: string?,
	program: string,
	title: string,
	panes: number,
	busy: boolean,
}
```

The tab's title from the first plugin whose formatter returns a non-empty
string; `nil` or `""` keeps Tern's.

| Field | Meaning |
| --- | --- |
| `id` | Tab id |
| `name` | The name the user gave the tab, if any |
| `cwd` | The focused pane's working directory (`""` when unknown) |
| `program` | The focused pane's program |
| `title` | The focused pane's title |
| `panes` | Number of panes in the tab |
| `busy` | Whether a command runs in any of them |

Returning anything other than a string or `nil` fails with `a title
formatter returns a string or nil`.

### `tern.chrome.window_title`

```lua
tern.chrome.window_title: (fn: (win: WindowInfo) -> string?) -> ()

type WindowInfo = { [string]: any }
```

The window's title from the first plugin whose formatter returns a non-empty
string. The runtime passes these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `space` | `string` | The current session's name |
| `tab` | `string?` | The active tab's title |
| `pane` | `number?` | The focused pane |
| `cwd` | `string?` | The focused pane's working directory |
| `tabs` | `number` | Number of tabs in the current session |

### `tern.chrome.status`

```lua
tern.chrome.status: (fn: (pane: PaneInfo) -> { StatusSegment }?) -> ()

type PaneInfo = {
	pane: number,
	cwd: string?,
	program: string,
	title: string,
}

type StatusSegment = {
	text: string,
	icon: string?,
	tone: string?,
	command: string?,
}
```

Status line segments for the focused pane. Every plugin's segments show, in
plugin order; `nil` adds none. The declaration types `cwd` as optional; the
window always sets it, to `""` when the directory is unknown.

| Segment field | Meaning |
| --- | --- |
| `text` | Its text (required) |
| `icon` | A Tern icon name, shown before the text |
| `tone` | Sets `data-tone` (`"accent"`, `"muted"`, `"error"`, …) |
| `command` | Any action name ([Built-in Actions](actions.md)), run on click |

Segments render as `<span class="sl-plugin" data-plugin="<id>">` inside the
status line, with `data-tone` when set, and class `on` and `role="button"`
when clickable. A `command` that doesn't parse toasts "A status segment's
command is unknown" on click. A result that isn't a list or `nil` fails with
`a status formatter returns a list of segments or nil`.

```lua
tern.chrome.status(function(pane)
	if pane.program == "kubectl" then
		return { { text = "k8s", icon = "box", tone = "accent", command = "plugin.k8s.contexts" } }
	end
	return nil
end)
```

### `tern.chrome.refresh`

```lua
tern.chrome.refresh: () -> ()
```

Drops this window's cached results of every formatter and wakes the window,
which redraws its tabs, status line and title on the next frame: every
formatter runs again with the current input. Call it after data a formatter
reads outside its input changes (an upvalue fed by a timer, a process, an
event). Other windows keep their caches; each runs its own window half.

Raises `tern.chrome.refresh: not from a formatter` when called from a
formatter. A ticking segment refreshes from a timer only while there is
something to count:

```lua
local started: { [number]: number } = {}
local tick: TimerHandle? = nil

local function schedule()
	if tick == nil and next(started) ~= nil then
		tick = tern.timer(1000, function()
			tick = nil
			tern.chrome.refresh()
			schedule()
		end)
	end
end

tern.on("command_started", function(ev, _cx)
	started[ev.pane] = tern.now()
	schedule()
end)
tern.on("command_finished", function(ev, _cx)
	started[ev.pane] = nil
	tern.chrome.refresh()
end)

tern.chrome.status(function(pane)
	local since = started[pane.pane]
	if since == nil then
		return nil
	end
	return { { text = string.format("%ds", (tern.now() - since) // 1000), icon = "clock" } }
end)
```

## `tern.css`

```lua
tern.css: (name: string, source: string) -> ()
```

Installs `source` as global style sheet `plugin:local:<plugin>:<name>`, after
Tern's own sheets, or replaces the sheet of that name. The manifest's
`styles` are sheet `plugin:local:<plugin>:styles`.

| Parameter | Type | Meaning |
| --- | --- | --- |
| `name` | `string` | ASCII letters, digits, `_` and `-`; not `styles` |
| `source` | `string` | CSS |

Raises ``tern.css: bad name `<name>` (letters, digits, `_` and `-`; not
`styles`)``. CSS parse errors don't raise; they are logged as `plugin style
sheet has errors`. A reload removes every plugin sheet and installs them
again. (`tern.d.luau` names the sheet `plugin:<plugin>:<name>`; the runtime
uses the `local` segment shown here.) The web tab runs no window entry, so
`tern.css` sheets never reach it; it installs the manifest `styles` of its
daemon's Ready plugins from the catalog.

A plugin block's region elements (`.sf-main`, `.sf-dock`, `.sf-layer`) carry
`data-surface="plugin.<plugin>.<id>"`; lens blocks carry
`.sf-block[data-role="lens.plugin.<plugin>.<id>"]`. See
[Chrome and Styling](../guides/chrome.md).

```lua
tern.css("status", [[
#statusline .sl-plugin[data-plugin="k8s"] { color: var(--accent); }
]])
```

## `tern.on`

```lua
tern.on: (name: string, fn: (...any) -> ...any) -> ()
```

Subscribes `fn` to window event `name`. The handler receives the payload and
a fresh `cx`, except `window_start`, which receives only `cx`.

| Event | Handler |
| --- | --- |
| `window_start` | `(cx)` |
| `focus` | `({pane, tab}, cx)` |
| `pane_created`, `pane_closed` | `({pane}, cx)` |
| `tab_created`, `tab_closed` | `({tab}, cx)` |
| `command_started` | `({pane, line}, cx)` |
| `command_finished` | `({pane, line, status, took_ms}, cx)` |
| `cwd` | `({pane, path}, cx)` |
| `title` | `({pane, title}, cx)` |

Raises ``tern.on: unknown window event `<name>` ``. Hook names are the event
names. [Events](events.md#window-events) covers when each fires and in what
order.

## Window cx

```lua
declare extern type WindowCx with
	session: SessionCx
	layout: LayoutCx
	function run(self, pane: number, text: string): ()
	function open(self, target: string, how: How?): ()
	function new_block(self, kind: string, args: { string }?, how: How?): number?
	function command(self, id: string): ()
	function toast(self, level: ToastLevel, text: string, sub: string?): ()
	function copy(self, text: string): ()
end

type ToastLevel = "success" | "info" | "error"
```

Window handlers that act get a `cx`: commands, binds, overrides, routes,
`available` checks, window events, and window timer, process and fetch
callbacks. A `cx` is valid only during the call that received it; using a
stored one later raises an error. Timer, process and fetch callbacks get a
fresh one. A call made through a `cx` while another of its calls is still
running raises `cx is already in use`.

| Member | Behavior | Raises |
| --- | --- | --- |
| `cx.session` | [Session cx](#session-cx) | |
| `cx.layout` | [Layout cx](#layout-cx) | |
| `cx:run(pane, text)` | Writes `text` to the pane's program as typed; end with `"\r"` to run a shell command | `no program runs in that pane` |
| `cx:open(target, how?)` | Tern's own open (routes don't run). With `how`, a path (absolute, `file://`, or relative to the focused pane's directory) opens in a file block placed by `how`. Without `how`, or for a non-path, `target` opens as a link clicked in the focused pane: files in a file block, folders in the Files pane, web links in a browser block or the browser, anything else through the system | ``unknown how `<how>` `` |
| `cx:new_block(kind, args?, how?)` | Opens a plugin block of `kind` (`"<plugin>.<id>"`) with `args` on the window's current host, placed by `how` (default `default`), and focuses it; returns its pane, or `nil` (no toast: the caller decides) when no Ready plugin there defines `kind` | ``unknown how `<how>` `` |
| `cx:command(id)` | Runs built-in command `id`; overrides don't run | ``unknown command `<id>` `` |
| `cx:toast(level, text, sub?)` | Shows a toast in this window; `sub` is a second line | ``unknown toast level `<level>` (success, info or error)`` |
| `cx:copy(text)` | Puts `text` on the clipboard | |

`how` values: `default`, `beside`, `split` (same as `beside`), `below`,
`tab`, `replace` (in place of the focused block; `default` when nothing has
focus), `preview`.

Layout and session changes replicate to the other windows of the session;
focus stays this window's own.

### Session cx

```lua
declare extern type SessionCx with
	function panes(self): { PaneInfo }
	function tabs(self): { TabInfo }
	function focused(self): number?
	function resolve(self, spec: string): number?
end
```

| Method | Returns |
| --- | --- |
| `panes()` | Every pane in the window's tabs, as [`PaneInfo`](#ternchromestatus) (`cwd` is always a string here) |
| `tabs()` | Every tab of the window, in every session, as [`TabInfo`](#ternchrometab_title) |
| `focused()` | The focused pane's id, or `nil` |
| `resolve(spec)` | The pane `spec` names, or `nil`: `"@focused"`, a pane id, an exact title, a title in any case, then a program name; among several matches, one in the active tab first |

```lua
local pane = cx.session:resolve("nvim")
if pane then
	cx.layout:focus(pane)
end
```

### Layout cx

```lua
declare extern type LayoutCx with
	function new_tab(self, launch: Launch?): number?
	function split(self, target: number, dir: Dir, launch: Launch?): number?
	function focus(self, pane: number): ()
	function close(self, pane: number): ()
	function move(self, pane: number, target: number, dir: Dir): ()
	function resize(self, pane: number, dir: Dir, cells: number): ()
	function tab(self, spec: TabSpec): (number?, string?)
end

type Dir = "right" | "down" | "left" | "up"
```

| Method | Behavior | Returns |
| --- | --- | --- |
| `new_tab(launch?)` | Opens a tab in the current session running `launch`, makes it active | The new pane, or `nil` when `launch.block` names a type the host lacks |
| `split(target, dir, launch?)` | Splits pane `target` with a new pane on its `dir` side, on `target`'s host, in `target`'s directory unless `launch.cwd` is set; the new pane takes its tab's focus | The new pane, or `nil` when `target` is in no tab or the block type is missing |
| `focus(pane)` | Focuses the pane (in this window) | nothing |
| `close(pane)` | Closes the pane | nothing |
| `move(pane, target, dir)` | Moves `pane` to `target`'s `dir` edge | `true` when it moved (the declaration says nothing is returned) |
| `resize(pane, dir, cells)` | Moves the pane's nearest divider toward `dir` by about `cells` cells; negative moves it the other way | `true` when a divider moved (the declaration says nothing is returned) |
| `tab(spec)` | Builds a workspace tab and names it | The tab id (`nil` when its first pane can't start), then an error string when any pane couldn't start ([Workspaces](#workspaces)) |

`split`, `move` and `resize` raise ``unknown direction `<dir>` (right, down,
left or up)``. `move` refuses (returns `false`) to move a pane to another
host.

### `Launch`

```lua
type Launch = {
	cwd: string?,
	command: string?,
	block: string?,
	args: { string }?,
}
```

| Field | Meaning |
| --- | --- |
| `cwd` | Working directory (default: where a new tab or split starts) |
| `command` | A command line the pane's login shell runs instead of an interactive shell |
| `block` | A plugin block kind `"<plugin>.<id>"`; the pane runs that block instead (and `command` is unused) |
| `args` | The block's launch arguments |

No `launch` (or an empty one) runs a shell.

### Workspaces

```lua
type TabSpec = {
	cwd: string?,
	name: string?,
	split: Dir?,
	launch: Launch?,
	[number]: TabSpec,
}
```

`cx.layout:tab(spec)` builds a tab from a tree. A node with `[1]` and `[2]`
is a split between them along `split` (default `"right"`); a node without
them is a leaf that runs its `launch`. `cwd` is inherited downward until a
node names its own, and a leaf's `launch.cwd` wins over both. `name` on the
root names the tab, whether or not it is the active one when the build
ends. A `launch` on a node that has children is ignored.

The leftmost leaf opens the tab; the tree is then filled by splitting, `[1]`
before `[2]` at each level. `tab` returns two values: the tab's id, and an
error string when a pane couldn't start (`nil` when all did).

- When the leftmost leaf can't start (its `launch.block` names a kind no
  Ready plugin on the host defines), no tab opens: ``nil, "could not start
  block `<kind>`"``.
- When a split's new side can't start, that side and everything under it
  are left out, the rest of the tree is still built and the tab is named:
  ``<id>, "could not start block `<kind>`"``. Several are listed,
  comma-separated; a `command` leaf shows as `` `<command>` ``.

Nothing is toasted for you; report the error the way your plugin should:

```lua
local tab, err = cx.layout:tab(spec)
if err then
	cx:toast("error", if tab then "Workspace opened incomplete" else "Workspace not opened", err)
end
```

```lua
tern.on("window_start", function(cx)
	cx.layout:tab({
		name = "stencil",
		cwd = (tern.getenv("HOME") or "") .. "/work/stencil",
		split = "right",
		{ launch = { command = "nvim" } },
		{
			split = "down",
			{ launch = { command = "cargo watch -x check" } },
			{},
		},
	})
end)
```

## Related pages

- [Commands, Keys, and Overrides](../guides/commands.md),
  [Routing Opens and Links](../guides/routing.md),
  [Chrome and Styling](../guides/chrome.md), [Layout and Workspaces](../guides/layout.md).
- [Built-in Actions](actions.md) for command ids and action names.
- [Events](events.md) for window event payloads and ordering.
