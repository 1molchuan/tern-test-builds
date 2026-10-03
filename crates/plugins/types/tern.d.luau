-- Type definitions for the `tern` module of Tern plugins (luau-lsp definition file).
-- `tern plugin types DIR` writes this file into DIR; add its path to the
-- `luau-lsp.types.definitionFiles` setting so `host.luau` and `window.luau` type-check.
-- Members only one context has say `host only` or `window only` in their docs.

--- `"host"` in `host.luau` (daemon side), `"window"` in `window.luau` (UI side).
export type Context = "host" | "window"

--- Level of a toast in Tern's windows.
export type ToastLevel = "success" | "info" | "error"

--- Where a file or block opens relative to the focused pane.
export type How = "default" | "beside" | "below" | "split" | "tab" | "replace" | "preview"

--- What asked Tern to open a file.
export type Origin = "palette" | "files" | "drop" | "link" | "system" | "cli"

--- Side of a pane to split or move toward.
export type Dir = "right" | "down" | "left" | "up"

--- The loaded plugin.
export type PluginInfo = {
	--- Manifest `id`.
	id: string,
	--- Manifest `name`.
	name: string,
	--- Absolute path of the plugin directory.
	dir: string,
	--- Absolute path of the plugin's data directory (holds `kv.json`).
	data: string,
}

--- The machine and VM the plugin runs in.
export type RuntimeInfo = {
	--- Operating system: `"macos"`, `"linux"`, `"windows"` or `"ios"`.
	os: string,
	--- True when Luau native codegen is active (false on iOS and where unsupported).
	jit: boolean,
}

--- Options of `tern.process.run`.
export type ProcessOptions = {
	--- Working directory; relative paths resolve against the plugin dir.
	cwd: string?,
	--- Variables added to the inherited environment.
	env: { [string]: string }?,
	--- Text written to the process's stdin, which then closes.
	stdin: string?,
	--- Kills the process after this many milliseconds.
	timeout_ms: number?,
}

--- Outcome of `tern.process.run`.
export type ProcessResult = {
	--- Exit code; -1 when killed (timeout) or ended by a signal.
	status: number,
	--- Captured stdout, capped at 16 MiB.
	stdout: string,
	--- Captured stderr, capped at 16 MiB.
	stderr: string,
	--- True when `timeout_ms` elapsed and the process was killed.
	timed_out: boolean,
}

--- Options of `tern.fetch`.
export type FetchOptions = {
	--- HTTP method, any case (default `"GET"`).
	method: string?,
	--- Request headers; `User-Agent` is `Tern` unless set here.
	headers: { [string]: string }?,
	--- Request body bytes; without it no body is sent.
	body: string?,
	--- Fails the request when the whole exchange, redirects included, takes longer (default 30000).
	timeout_ms: number?,
}

--- Outcome of `tern.fetch`.
export type FetchResult = {
	--- HTTP status (every status is a response); 0 when `error` is set.
	status: number,
	--- Response headers by lowercase name; a repeated header's values joined with `", "`.
	headers: { [string]: string },
	--- Response body bytes, at most 16 MiB.
	body: string,
	--- Why no whole response arrived (host, connection, TLS, timeout, body over 16 MiB); nil when one did.
	error: string?,
	--- True when the timeout ended the request.
	timed_out: boolean,
}

--- A styled text span, as `tern.ui.span`, `link` and `path` return.
export type Span = {
	--- The text.
	t: string,
	--- Space-separated style tokens (`"muted"`, `"strong error"`; `"key"` renders a keycap chip); absent for plain text.
	s: string?,
	--- Link target.
	href: string?,
}

--- A span list: spans and plain strings in order, or one plain string.
export type Spans = { Span | string } | string

--- A TSP wire node `{k, p, c}`.
export type Node = {
	--- Node kind (`"text"`, `"col"`, `"table"`, …).
	k: string,
	--- Props; any node also takes `key`, `tone`, `role` and `collapsed`. A `list` keeps its selected row in view only with `max = {lines = N}`.
	p: { [string]: any }?,
	--- Children.
	c: { Node }?,
}

--- Cell alignment in a table column.
export type Align = "start" | "center" | "end"

--- Where a table cell that doesn't fit is cut: `end` keeps the start, `start` keeps the end.
export type Truncate = "end" | "start" | "middle"

--- A table column.
export type Col = {
	--- Id cells are keyed by.
	id: string,
	--- Header text.
	head: string,
	--- Cell alignment (default `"start"`).
	align: Align?,
	--- Columns with the lowest priority hide first when narrow (default 0).
	priority: number?,
	--- Share of spare width this column takes (default 0).
	grow: number?,
	--- Where cells that don't fit are cut (default `"end"`).
	truncate: Truncate?,
}

--- A thin-bar table cell from `tern.ui.meter_cell` or `meter_parts_cell`.
export type MeterCell = {
	--- The bar; set `meter.tone` to tint a single-value meter.
	meter: {
		--- Fill, 0 to 1.
		value: number?,
		--- Fill tinted `warn`/`bad` at or above these values.
		thresholds: { warn: number, bad: number }?,
		--- Stacked parts from the left.
		parts: { { value: number, token: string } }?,
		--- Fill tone.
		tone: string?,
	},
}

--- A table cell: a span list or a meter cell.
export type Cell = Spans | MeterCell

--- A node of `tern.ui.tree`.
export type TreeNode = {
	--- Its label.
	label: Spans,
	--- Named icon.
	icon: string?,
	--- Whether its children show (default false).
	open: boolean?,
	--- Its children.
	children: { TreeNode }?,
}

--- A row of `tern.ui.list`.
export type Item = {
	--- Main text.
	label: Spans,
	--- Secondary text after the label.
	detail: Spans?,
	--- Right-aligned value.
	value: Spans?,
	--- Named icon.
	icon: string?,
	--- Tone of the row.
	tone: string?,
}

--- How severe a diagnostic is.
export type Severity = "error" | "warning" | "note" | "help"

--- A compiler or linter diagnostic for `tern.ui.diagnostic`.
export type Diag = {
	--- How severe it is (default `"error"`).
	severity: Severity?,
	--- Lint or error code (`"E0308"`).
	code: string?,
	--- The message.
	message: string,
	--- File it points at, as printed.
	path: string?,
	--- 1-based line.
	line: number?,
	--- 1-based column.
	col: number?,
	--- `{firstLine, source}`: an excerpt and the line number of its first line.
	snippet: { any }?,
	--- Notes and help lines under it.
	notes: { string }?,
	--- Suggested edits, each `{message, firstLine, code}`.
	suggestions: { { any } }?,
}

--- A whitespace-aligned table read by `tern.parse.columns`.
export type Columns = {
	--- Header of each column.
	head: { string },
	--- Cells of each row, one per column, trimmed.
	rows: { { string } },
}

--- An event from a node of a block or lens view (`{ev = "action", act = …, …}`). Blocks get only
--- action/select/activate/toggle/focus/edit/undo; lens events are not filtered. An action name containing `=`
--- is split into `act` and `value`; `mods` lists `shift`/`ctrl`/`alt`/`meta`, present only when a modifier was held.
export type UiEvent = {
	--- Event name.
	ev: string,
	--- Event-specific fields.
	[string]: any,
}

--- A key press in a plugin block (paste arrives as `{name = "paste", text = …}`).
export type Key = {
	--- Key name (`"a"`, `"+"`, `"enter"`, `"up"`, `"f5"`, `"space"`, …).
	name: string,
	--- Text the key types, when it types any.
	text: string?,
	--- Ctrl held.
	ctrl: boolean,
	--- Alt/Option held.
	alt: boolean,
	--- Shift held.
	shift: boolean,
	--- Cmd/Super held.
	meta: boolean,
}

--- What a block's `view` returns: the node tree of each region. A region's root node is never drawn, only its
--- `role` (as the region's data-role) and its children: wrap content in `tern.ui.col` (a bare `text` shows nothing,
--- a bare `list` loses `selected`, `max` and its events).
export type BlockView = {
	--- The block's main area.
	main: Node?,
	--- A dock under the main area.
	dock: Node?,
	--- A layer above the main area.
	layer: Node?,
}

--- Host only: a block type, registered with `tern.block.define`; `S` is the block's state.
export type BlockDef<S> = {
	--- Creates the state from the launch `args` and the last `save` result (nil when new).
	init: (cx: BlockCx, args: { string }, saved: any) -> S,
	--- The view of `state`; Tern diffs it against the last one and sends the changes.
	view: (state: S, cx: BlockCx) -> BlockView,
	--- The pane title for `state`.
	title: ((state: S) -> string?)?,
	--- Handles a key press. Return exactly `false` when the key changed nothing (no render, no save); any other
	--- return (`true`, nil) renders and saves. Changing state and returning `false` leaves the view stale.
	key: ((state: S, key: Key, cx: BlockCx) -> boolean?)?,
	--- Handles an event from the view's nodes.
	event: ((state: S, ev: UiEvent, cx: BlockCx) -> ())?,
	--- Called when the pane resizes to `cols` × `rows` cells, then the block renders and saves; without it the block
	--- still re-renders (no save), with `cx.cols`/`cx.rows` updated.
	resize: ((state: S, cols: number, rows: number, cx: BlockCx) -> ())?,
	--- What to persist (JSON values); it is passed back to `init` after a restart.
	save: ((state: S) -> any)?,
}

--- Host only: the command a lens claimed.
export type LensRun = {
	--- The command line (expanded by the shell when it reports it, else as typed).
	line: string,
	--- The line as typed.
	typed: string,
	--- The shell's working directory, when known.
	cwd: string?,
	--- The program, after wrappers and `VAR=` prefixes.
	program: string,
	--- Its arguments.
	args: { string },
}

--- Host only: an OSC 8 hyperlink the program printed on a lens output line (1-based inclusive byte offsets into `text`).
export type LensLink = {
	--- First byte.
	from: number,
	--- Last byte.
	to: number,
	--- Link target.
	href: string,
}

--- Host only: one output line fed to a lens, when its row scrolls off an 8-row scratch screen (the last rows arrive
--- at finish); soft-wrapped rows joined, escapes applied, trailing blanks trimmed.
export type LensLine = {
	--- The line's text.
	text: string,
	--- OSC 8 hyperlinks the program printed on it.
	links: { LensLink },
}

--- Host only: a command lens, registered with `tern.lens.define`; `S` is its state.
export type LensDef<S> = {
	--- Starts a capture; a lens cannot decline (the manifest's `match` decided).
	open: (run: LensRun, cx: EffectCx) -> S,
	--- Feeds one output line.
	line: (state: S, l: LensLine) -> (),
	--- The command finished with exit `status` (always a number).
	finish: (state: S, status: number) -> (),
	--- The view; nil leaves the block showing raw output.
	view: (state: S) -> Node?,
	--- Handles an event from the view's nodes; `view` runs again after it.
	event: ((state: S, ev: UiEvent, cx: EffectCx) -> ())?,
}

--- Host only: a shell pane about to spawn, for the `spawn` hook.
export type SpawnSpec = {
	--- Program to run.
	program: string,
	--- Its arguments.
	args: { string },
	--- Working directory (always set; only the daemon expands a leading `~` in a returned one).
	cwd: string,
	--- Only the variables the daemon sets for the pane (`TERN_IDENTITY`, `TERN_PANE`, `TERN_PANE_SOCKET`,
	--- `TERN_WINDOW_KEY`, `TERN_WINDOW_SOCKET`, `TERN_LENSES`, `TERN_COMPLETE`); the pane's base environment is the
	--- login environment, not the daemon's (`tern.getenv` here reads the daemon's).
	env: { [string]: string },
}

--- A pane, as `tern.pane.list`, `cx.session:panes()` and `tern.chrome.status` see it.
export type PaneInfo = {
	--- Pane id.
	pane: number,
	--- Working directory; in the window always a string (`""` when unknown), only `tern.pane.list` may give nil.
	cwd: string?,
	--- Running program.
	program: string,
	--- Pane title.
	title: string,
}

--- A tab, as `tern.chrome.tab_title` and `cx.session:tabs()` see it.
export type TabInfo = {
	--- Tab id.
	id: number,
	--- Name the user gave it.
	name: string?,
	--- Focused pane's working directory (`""` when unknown).
	cwd: string?,
	--- Focused pane's program.
	program: string,
	--- Focused pane's title.
	title: string,
	--- Number of panes.
	panes: number,
	--- Whether a command is running in it.
	busy: boolean,
}

--- Window only: the window being titled, as a table of its state.
export type WindowInfo = { [string]: any }

--- Window only: a segment of the status line.
export type StatusSegment = {
	--- Its text.
	text: string,
	--- Named icon.
	icon: string?,
	--- Tone (`"muted"`, `"error"`, …).
	tone: string?,
	--- Action name run on click (`"new_tab"`, `"plugin.<id>.<cmd>"`).
	command: string?,
}

--- Window only: a palette command for `tern.command`.
export type CommandDef = {
	--- Id; the action name is `plugin.<plugin>.<id>`.
	id: string,
	--- Palette label.
	title: string,
	--- Named icon.
	icon: string?,
	--- Palette group (default: the plugin name).
	group: string?,
	--- Default chords (`"cmd+shift+h"`, `"ctrl+a>c"`).
	keys: { string }?,
	--- Whether the row shows now (4 ms budget).
	available: ((cx: WindowCx) -> boolean)?,
	--- Runs the command.
	run: (cx: WindowCx) -> (),
}

--- Window only: a file open that `tern.route.open` may claim.
export type OpenRequest = {
	--- Absolute path.
	path: string,
	--- 1-based line to reveal.
	line: number?,
	--- 1-based column to reveal.
	col: number?,
	--- Host the file lives on.
	host: string,
	--- Where it opens.
	how: How,
	--- What asked for it.
	origin: Origin,
}

--- Window only: a link click that `tern.route.link` may claim.
export type LinkRequest = {
	--- The URL.
	url: string,
	--- Pane the link is in.
	pane: number,
	--- Modifiers held: `cmd`, `alt`, `shift`, `ctrl`.
	mods: { cmd: boolean, alt: boolean, shift: boolean, ctrl: boolean },
}

--- Window only: a route's answer, with one of `block`, `url`, `path` or `handled` set; returning nil runs the built-in.
export type RouteDecision = {
	--- Opens a plugin block of this kind (`"plugin.kind"`) instead, on the file's host (`route.open`) or the clicked
	--- pane's (`route.link`); when no Ready plugin there defines it, an error toast names the kind and host.
	block: string?,
	--- Launch arguments of that block.
	args: { string }?,
	--- Opens this URL instead.
	url: string?,
	--- Rewrites the path, then runs the built-in open.
	path: string?,
	--- Where the rewritten path opens.
	how: How?,
	--- True when the plugin handled it; nothing else runs.
	handled: boolean?,
}

--- Window only: what a new pane runs (default: a shell).
export type Launch = {
	--- Working directory.
	cwd: string?,
	--- Shell command line to run.
	command: string?,
	--- Plugin block kind (`"plugin.kind"`).
	block: string?,
	--- Block launch arguments.
	args: { string }?,
}

--- Window only: a workspace tab for `cx.layout:tab`; `[1]` and `[2]` are the two sides of `split`.
export type TabSpec = {
	--- Working directory.
	cwd: string?,
	--- Tab name.
	name: string?,
	--- Direction of the split between `[1]` and `[2]`.
	split: Dir?,
	--- What this leaf runs.
	launch: Launch?,
	--- `[1]` and `[2]`: the sides of `split`.
	[number]: TabSpec,
}

--- `command_started` payload: a shell began running a command line.
export type CommandStartedEvent = {
	--- Pane id.
	pane: number,
	--- The command line as the shell's OSC 133;C reports it (typed, not alias-expanded).
	line: string,
	--- Host only: the shell's working directory, when known.
	cwd: string?,
}

--- `command_finished` payload: the command line ended (fires only when its start was seen).
export type CommandFinishedEvent = {
	--- Pane id.
	pane: number,
	--- The command line.
	line: string,
	--- Its exit status.
	status: number,
	--- How long it ran, in milliseconds.
	took_ms: number,
}

--- `cwd` payload: a pane's working directory changed.
export type CwdEvent = {
	--- Pane id.
	pane: number,
	--- The new directory.
	path: string,
}

--- `title` payload: a pane's title changed.
export type TitleEvent = {
	--- Pane id.
	pane: number,
	--- The new title.
	title: string,
}

--- Host only: `pane_exited` payload: a pane's program exited.
export type PaneExitedEvent = {
	--- Pane id.
	pane: number,
	--- Exit status.
	status: number,
}

--- Window only: `focus` payload: the focused pane changed.
export type FocusEvent = {
	--- Focused pane id.
	pane: number,
	--- Its tab id.
	tab: number,
}

--- Window only: `pane_created` / `pane_closed` payload.
export type PaneEvent = {
	--- Pane id.
	pane: number,
}

--- Window only: `tab_created` / `tab_closed` payload.
export type TabEvent = {
	--- Tab id.
	tab: number,
}

--- `tern.json.null`: stands for JSON null in tables (Lua nil can't).
declare extern type JsonNull with end

--- A pending `tern.timer`.
declare extern type TimerHandle with
	--- Cancels the timer; no effect once it fired.
	function cancel(self): ()
end

--- Host only: the `cx` of lenses and host hooks; effects go to every window of the pane's window key.
declare extern type EffectCx with
	--- Shows a toast; `sub` is a secondary line.
	function toast(self, level: ToastLevel, text: string, sub: string?): ()
	--- Opens a file path or URL through the window's `route.link`, then `route.open` with origin `link`.
	function open(self, target: string): ()
	--- Copies `text` to the clipboard.
	function copy(self, text: string): ()
end

--- Host only: the `cx` of a plugin block.
declare extern type BlockCx extends EffectCx with
	--- Pane id.
	pane: number
	--- Working directory, when known.
	cwd: string?
	--- Width in cells.
	cols: number
	--- Height in cells.
	rows: number
	--- Re-renders the view (after changes from timers or processes).
	function render(self): ()
	--- Runs `save` and persists the result now.
	function save(self): ()
	--- Ends the block with exit `code`.
	function exit(self, code: number): ()
	--- Sends raw TSP frame ops.
	function frame(self, ops: { any }): ()
	--- Stores `bytes` of type `mime` (`"image/png"`); returns the blob id for an `image` node's `blob` prop.
	function blob(self, bytes: string, mime: string): string
end

--- Window only: `cx.session`, the window's panes and tabs.
declare extern type SessionCx with
	--- Every pane.
	function panes(self): { PaneInfo }
	--- Every tab.
	function tabs(self): { TabInfo }
	--- The focused pane id.
	function focused(self): number?
	--- Pane id for `spec`: an id, `"@focused"`, a title or a program.
	function resolve(self, spec: string): number?
end

--- Window only: `cx.layout`, pane and tab arrangement.
declare extern type LayoutCx with
	--- Opens a tab running `launch`; returns its pane.
	function new_tab(self, launch: Launch?): number?
	--- Splits pane `target` toward `dir` with a pane running `launch`; returns the new pane.
	function split(self, target: number, dir: Dir, launch: Launch?): number?
	--- Focuses a pane in this window.
	function focus(self, pane: number): ()
	--- Closes a pane.
	function close(self, pane: number): ()
	--- Moves `pane` beside `target` toward `dir`.
	function move(self, pane: number, target: number, dir: Dir): ()
	--- Grows (or, negative, shrinks) `pane` toward `dir` by `cells`.
	function resize(self, pane: number, dir: Dir, cells: number): ()
	--- Builds a workspace tab from `spec`, named `spec.name`; returns the tab id (nil when its first pane can't start)
	--- and, when any pane couldn't start, an error (``could not start block `<kind>` ``). A split whose new side can't
	--- start (an unknown block kind) is left out with its subtree; the rest is still built and named.
	function tab(self, spec: TabSpec): (number?, string?)
end

--- Window only: the `cx` of window handlers, valid only during the call.
declare extern type WindowCx with
	--- Panes and tabs.
	session: SessionCx
	--- Pane and tab arrangement.
	layout: LayoutCx
	--- Types `text` into `pane` (end with `"\r"` to run it).
	function run(self, pane: number, text: string): ()
	--- Opens a file path or URL with the built-in open (routes don't re-run).
	function open(self, target: string, how: How?): ()
	--- Opens a plugin block of `kind` (`"plugin.kind"`) on the window's current host; returns its pane (nil, with no
	--- toast, when no Ready plugin there defines it).
	function new_block(self, kind: string, args: { string }?, how: How?): number?
	--- Runs a built-in command by id (`"new_tab"`; built-in ids only, else ``unknown command `<id>` ``); overrides don't re-run.
	function command(self, id: string): ()
	--- Shows a toast; `sub` is a secondary line.
	function toast(self, level: ToastLevel, text: string, sub: string?): ()
	--- Copies `text` to the clipboard.
	function copy(self, text: string): ()
end

declare tern: {
	--- Which half of the plugin this VM runs.
	context: Context,
	--- The loaded plugin.
	plugin: PluginInfo,
	--- The machine and VM.
	runtime: RuntimeInfo,

	--- Logging to Tern's log (target `tern::plugin`); arguments are joined with tabs via `tostring` (global `print` is `info`).
	--- The default filter drops info/debug: set e.g. `STENCIL_LOG=warn,stencil=info,tern::plugin=debug`.
	log: {
		--- Logs at debug level.
		debug: (...any) -> (),
		--- Logs at info level.
		info: (...any) -> (),
		--- Logs at warn level.
		warn: (...any) -> (),
		--- Logs at error level.
		error: (...any) -> (),
	},

	--- JSON conversion.
	json: {
		--- Encodes `value` as JSON, indented when `pretty`; tables with keys 1..n become arrays.
		encode: (value: any, pretty: boolean?) -> string,
		--- Decodes JSON `text`; arrays come back array-tagged, null object members are dropped, member order is lost,
		--- numbers outside i64 become floats.
		decode: (text: string) -> any,
		--- Tags `t` (or a new empty table) as a JSON array, so an empty one encodes as `[]`.
		array: (<T>(t: T) -> T) & (() -> { any }),
		--- JSON null, for array items and explicit nulls.
		null: JsonNull,
	},

	--- Monotonic milliseconds (fractional).
	now: () -> number,

	--- The value of environment variable `name` in this context's process, or nil.
	getenv: (name: string) -> string?,

	--- Calls `fn` once after `ms` milliseconds; in the window context it receives a fresh `cx`.
	timer: (ms: number, fn: (cx: WindowCx?) -> ()) -> TimerHandle,

	--- Persistent key/value store of JSON values in `<data>/kv.json`, shared by both halves and every window: each
	--- VM reads the file again when it changed on disk, so gets see other VMs' sets.
	kv: {
		--- The value stored under `key`, or nil.
		get: (key: string) -> any,
		--- Stores `value` under `key`; nil deletes it.
		set: (key: string, value: any) -> (),
	},

	--- Synchronous file access on this context's machine; relative paths resolve against the plugin dir, failures raise.
	fs: {
		--- Reads a file's raw bytes (no UTF-8 check).
		read: (path: string) -> string,
		--- Writes `text` to a file, replacing it.
		write: (path: string, text: string) -> (),
		--- Entry names of a directory, sorted.
		list: (path: string) -> { string },
		--- Whether the path exists.
		exists: (path: string) -> boolean,
		--- Creates a directory and its parents.
		mkdir: (path: string) -> (),
		--- Removes a file, or a directory recursively.
		remove: (path: string) -> (),
	},

	--- Child processes on this context's machine.
	process: {
		--- Runs `argv` on a pool thread and calls `cb` with the result (window: plus a fresh `cx`); spawn failures raise. Raises on iOS.
		run: ((argv: { string }, opts: ProcessOptions?, cb: (result: ProcessResult, cx: WindowCx?) -> ()) -> ())
			& ((argv: { string }, cb: (result: ProcessResult, cx: WindowCx?) -> ()) -> ()),
	},

	--- Sends an HTTP(S) request from this context's machine on its own thread and calls `cb` with the whole response
	--- (window: plus a fresh `cx`); a malformed URL, method or header raises, network failures set `result.error`.
	fetch: ((url: string, opts: FetchOptions?, cb: (result: FetchResult, cx: WindowCx?) -> ()) -> ())
		& ((url: string, cb: (result: FetchResult, cx: WindowCx?) -> ()) -> ()),

	--- View builders, ported from Tern's built-in lenses (`stencil_lens::build`).
	ui: {
		--- A span of `t` styled with the tokens `s`.
		span: (t: string, s: string?) -> Span,
		--- A span of `t` linking to `href`.
		link: (t: string, href: string, s: string?) -> Span,
		--- A `path` span linking to the file (relative paths resolve against `cwd`; unlinked without it).
		path: (p: string, cwd: string?) -> Span,
		--- A text node of `spans`.
		text: (spans: Spans) -> Node,
		--- A vertical stack of parts, small gaps between them.
		col: (children: { Node }) -> Node,
		--- Lines of one text stream stacked with no gap.
		lines: (children: { Node }) -> Node,
		--- A horizontal row, small gaps between children.
		row: (children: { Node }) -> Node,
		--- A card headed by `head`.
		card: (head: Spans, children: { Node }) -> Node,
		--- A lighter disclosure group headed by `head`.
		section: (head: Spans, children: { Node }) -> Node,
		--- A divider, labeled when `label` isn't empty.
		rule: (label: Spans) -> Node,
		--- A pill chip of `t` in `tone`.
		badge: (t: string, tone: string) -> Node,
		--- An aligned key/value list of `{keySpans, valueSpans}` pairs.
		kv: (items: { { Spans } }) -> Node,
		--- A table; `rows[i][j]` is the cell of `cols[j]`.
		table: (cols: { Col }, rows: { { Cell } }) -> Node,
		--- A meter cell at `value` (0–1), tinted warn/bad at or above `thresholds` `{warn, bad}`.
		meter_cell: (value: number, thresholds: { number }?) -> MeterCell,
		--- A meter cell stacking `{value, themeToken}` parts from the left.
		meter_parts_cell: (parts: { { any } }) -> MeterCell,
		--- A disclosure tree.
		tree: (nodes: { TreeNode }) -> Node,
		--- A list of items.
		list: (items: { Item }) -> Node,
		--- Highlighted code in `lang`; line numbers show from `start` when given.
		code: (text: string, lang: string?, start: number?) -> Node,
		--- A unified diff; `path` picks the grammar.
		diff: (text: string, path: string?) -> Node,
		--- Markdown.
		md: (text: string) -> Node,
		--- A meter at `value` (0–1) labeled `label`.
		meter: (value: number, label: Spans) -> Node,
		--- A progress bar at `value` (0–1), indeterminate when nil.
		progress: (value: number?, label: Spans) -> Node,
		--- A bar chart of `{label, value}` pairs.
		bars: (series: { { any } }) -> Node,
		--- A sparkline of `{label, value}` pairs.
		spark: (series: { { any } }) -> Node,
		--- A mini terminal showing ANSI `text`.
		ansi: (text: string) -> Node,
		--- A diagnostic card; its location links to the file (relative paths resolve against `cwd`).
		diagnostic: (d: Diag, cwd: string?) -> Node,
		--- A pass/fail/skip meter with counts and an optional duration.
		test_summary: (passed: number, failed: number, skipped: number, took: string?) -> Node,
		--- A muted "… N more (Raw shows everything)" line.
		overflow: (hidden: number) -> Node,
		--- Any TSP node: `{k = kind, p = props, c = children}`.
		node: (kind: string, props: { [string]: any }?, children: { Node }?) -> Node,
	},

	--- Output parsers from Tern's built-in lenses (`stencil_lens::parse`).
	parse: {
		--- Reads whitespace-aligned lines (the first is the header) as a table; nil for prose.
		columns: (lines: { string }) -> Columns?,
		--- Splits packed multi-column listings (`ls`) into their entries.
		packed: (lines: { string }) -> { string },
		--- A JSON document (or stream of documents) as a collapsible tree; nil when not JSON.
		json_tree: (text: string) -> Node?,
		--- `file:line[:col]` at the start of `s`: path, line, column.
		location: (s: string) -> (string?, number?, number?),
		--- Human size (`"4.0K"`, `"1.2GB"`) in bytes.
		size: (s: string) -> number?,
	},

	--- Host only: plugin block types.
	block: {
		--- Host only: implements manifest block `id` (kind `<plugin>.<id>`); annotate `def` as `BlockDef<MyState>` to type its state.
		define: (id: string, def: BlockDef<any>) -> (),
	},

	--- Host only: command lenses.
	lens: {
		--- Host only: implements manifest lens `id` (matched by its `match` globs); annotate `def` as `LensDef<MyState>` to type its state.
		define: (id: string, def: LensDef<any>) -> (),
	},

	--- Host only: the host's panes.
	pane: {
		--- Host only: writes `text` into a pane's pty (`cmd .. "\r"` runs it).
		write: (pane: number, text: string) -> (),
		--- Host only: every pane on this host.
		list: () -> { PaneInfo },
	},

	--- Subscribes `fn` to lifecycle event `name`; annotate its parameters with the payload types.
	--- Host: `spawn(spec: SpawnSpec) -> SpawnSpec?` (sync filter) and `(ev, cx: EffectCx)` for `command_started`,
	--- `command_finished`, `cwd`, `title`, `pane_exited`. Window: `window_start(cx: WindowCx)` and `(ev, cx: WindowCx)`
	--- for `focus`, `pane_created`, `pane_closed`, `tab_created`, `tab_closed`, `command_started`, `command_finished`, `cwd`,
	--- `title`. `window_start` runs once per plugin per window. The `spawn` wait (50 ms) counts from when the request is queued.
	on: (name: string, fn: (...any) -> ...any) -> (),

	--- Window only: adds a palette command, also bindable as action `plugin.<plugin>.<id>`.
	command: (def: CommandDef) -> (),

	--- Window only: binds `chord` to an action name (`"new_tab"`, `"plugin.*"`; not `"unbind"`) or a function; binds whose
	--- chord or action doesn't parse, or whose chord the preset takes, are left out.
	bind: (chord: string, action: string | ((cx: WindowCx) -> ())) -> (),

	--- Window only: runs `fn` before built-in command `command_id` (built-in ids only, else ``unknown command `<id>` ``);
	--- any truthy return skips the built-in.
	override: (command_id: string, fn: (cx: WindowCx) -> boolean?) -> (),

	--- Window only: routing of file opens and link clicks.
	route: {
		--- Window only: may claim file opens; nil runs the built-in open.
		open: (fn: (req: OpenRequest, cx: WindowCx) -> RouteDecision?) -> (),
		--- Window only: may claim link clicks; nil runs the built-in handling.
		link: (fn: (link: LinkRequest, cx: WindowCx) -> RouteDecision?) -> (),
	},

	--- Window only: pure formatters for window chrome, cached per input (cleared on reload, a registration or
	--- `refresh`). The chrome redraws on session changes and pane output; `refresh` redraws it for anything else.
	chrome: {
		--- Window only: a tab's title; nil keeps the default.
		tab_title: (fn: (tab: TabInfo) -> string?) -> (),
		--- Window only: the window's title; nil keeps the default.
		window_title: (fn: (win: WindowInfo) -> string?) -> (),
		--- Window only: status line segments for the focused pane; nil adds none.
		status: (fn: (pane: PaneInfo) -> { StatusSegment }?) -> (),
		--- Window only: drops this window's cached formatter results and redraws its tabs, status line and title on
		--- the next frame, so answers that depend on more than their input (a clock, a file, a process result) show.
		--- Call it from a timer, event or command, not from a formatter (that raises an error).
		refresh: () -> (),
	},

	--- Window only: installs global CSS as sheet `plugin:local:<id>:<name>`, replacing an earlier one of that name.
	--- Plugin blocks carry `data-surface="plugin.<plugin>.<block>"` on `.sf-main`/`.sf-dock`/`.sf-layer`; lens blocks
	--- are `.sf-block[data-role='lens.plugin.<plugin>.<lens>']`. The web tab runs no window entry, so `tern.css`
	--- sheets don't reach it; manifest `styles` do.
	css: (name: string, source: string) -> (),
}
