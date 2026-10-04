# Chrome

Chrome kinds frame a view rather than hold its content: a `status` strip of
`seg`ments along an edge, a transient `toast` notice, and `overlay` glass
panels floating over the view (popups, pickers, dialogs, sheets).

| Kind | Builder | Draws |
| --- | --- | --- |
| [`status`](#status) | `tern.ui.node("status", …)` | A 24 px strip with left and right segment groups that drop low-priority segments when narrow |
| [`seg`](#seg) | `tern.ui.node("seg", …)` | One status segment: icon, spans, tone, optional click |
| [`toast`](#toast) | `tern.ui.node("toast", …)` | A notice in the window's toast layer; the node itself draws nothing |
| [`overlay`](#overlay) | `tern.ui.node("overlay", …)` | A glass card over the view, centered or anchored, optionally modal |

None of these kinds has a dedicated builder; use
[`tern.ui.node`](../reference/ui.md#node).

## `status`

A strip 24 px tall in the kit status bar look: `--t3` text at 11.5 px, a
`--l1` hairline on top and the page fill (`var(--sf-status-bg, var(--page))`)
unless `transparent`. It owns its children: every child goes into the left
group, except a `seg` with `side = "right"`, which goes into the right group
(pushed to the right edge). Children keep their order within a group.

**Fitting.** After every resize Tern measures the strip. While the
segments' widths exceed the row, it hides (`.sf-drop`) the `seg` with the
lowest `priority`. On a tie it drops the segment farthest from its edge first
(the two sides interleave from their edges inwards: left 1st, right 1st, left
2nd, right 2nd, …, and the later of those goes first, so the right side's on
an exact tie). A `seg` with `min = { w = … }` counts only its minimum width
and truncates down to it with an ellipsis (`.shrinks`) instead of dropping.
The last segment standing always stays and truncates. Children that are not
`seg`s never drop or shrink.

**Build it:** `tern.ui.node("status", { … }, { segs… })`.

| Prop | Type | Default | Meaning |
| --- | --- | --- | --- |
| `transparent` | boolean | `false` | No fill: the strip shows what is behind it (`.transparent`) |
| `aria` | string | `"Status"` | Accessible name of the group |

Common props work as on any node (see [Elements](index.md)).

**Children:** placed by the strip: `seg`s with `side = "right"` in the right
group, everything else in the left group.

**Events:** none of its own; `actions` work as on any node.

**Styling:**

```html
<div class="sf sf-status" data-id="dock.bar" role="group" aria-label="Status">
	<div class="sf-st-row">
		<div class="sf-st-l"><div class="sf sf-seg" …>…</div></div>
		<div class="sf-st-r"><div class="sf sf-seg" …>…</div></div>
	</div>
</div>
```

| Target | Selector |
| --- | --- |
| The node | `.sf-status` |
| No fill | `.sf-status.transparent` |
| Row inside the padding | `.sf-st-row` (inner, may change) |
| Left group | `.sf-st-l` (inner, may change) |
| Right group | `.sf-st-r` (inner, may change) |

Set `--sf-status-bg` on the strip or an ancestor to change its fill without
overriding `background`.

## `seg`

One status segment: an icon, spans and a tone, 20 px tall with 6 px side
padding and 5 px corners. With `actions.click` (or `dblclick`) it gets
`.sf-act` and a hover fill (`--l1`, text `--t1`). Children (a small `meter`,
for example) sit between the icon and the text, and their holder hides
while there are none. A `seg` outside a `status` draws as one segment on its
own.

**Build it:** `tern.ui.node("seg", { text = "main", icon = "branch" })`.

| Prop | Type | Default | Meaning |
| --- | --- | --- | --- |
| `text` | string | `""` | Plain text (used when `spans` is absent) |
| `spans` | spans | none | Styled text; wins over `text` |
| `icon` | string | none | An icon name (see [Data](data.md#icon) for the names). Unknown names show no icon |
| `tone` | string | none | `neutral`, `accent`, `info`, `success`, `warning`, `error`, `pending`, `muted`, `user`: colors the icon (`--tc`) and lifts the text to `--t2`. `neutral` leaves the icon uncolored |
| `side` | `"right"` | left | Inside a `status`, the right group |
| `priority` | number | `0` | Drop order when the strip is narrow: lower drops first |
| `min` | `{ w = extent }` | none | Truncate down to this width instead of dropping. `"20ch"` (cells) or a fraction of the row (`0.3`); `"Nlines"` is ignored here. As a common prop it also sets `min-width` |
| `actions` | `{ click?, dblclick?, menu? }` | none | Common actions: a click sends an `action` event |

A `role` of `omp.status.<icon>` also picks an icon when `icon` is absent;
that is for omp.

**Children:** drawn in order in the `.sf-seg-k` holder between icon and text.

**Events:** none of its own; `actions` send `action` events
(`{ev = "action", id, act}`) as on any node.

**Styling:**

```html
<div class="sf sf-seg sf-act" data-id="dock.bar.branch" data-tone="accent">
	<span class="sf-seg-ic"><svg class="ico">…</svg></span>
	<span class="sf-seg-k sf-hidden"></span>
	<span class="sf-seg-t">main</span>
</div>
```

| Target | Selector |
| --- | --- |
| The node | `.sf-seg` |
| Clickable | `.sf-seg.sf-act` |
| Toned | `.sf-seg[data-tone='warning']` |
| Dropped for room | `.sf-seg.sf-drop` (`display: none`) |
| Truncating | `.sf-seg.shrinks` |
| Icon holder | `.sf-seg-ic` (12 px, inner, may change) |
| Children holder | `.sf-seg-k` (inner, may change) |
| Text | `.sf-seg-t` (ellipsis, tabular numbers, inner, may change) |

```lua
local ui = tern.ui

local function bar(state)
	return ui.node("status", { key = "bar" }, {
		ui.node("seg", { key = "branch", icon = "branch", text = state.branch, priority = 3 }),
		ui.node("seg", {
			key = "path",
			spans = { ui.span(state.path, "path") },
			min = { w = "12ch" },
			priority = 5,
		}),
		ui.node("seg", {
			key = "errors",
			side = "right",
			icon = "warn",
			tone = state.errors > 0 and "error" or "neutral",
			text = tostring(state.errors),
			priority = 4,
			actions = { click = "show-errors" },
		}),
		ui.node("seg", { key = "clock", side = "right", text = state.clock, priority = 1 }),
	})
end

return { dock = ui.col({ bar(state) }) }
```

When the pane narrows, `clock` goes first, then `branch`; `path` truncates to
12 cells before `errors` would drop.

## `toast`

A transient notice. The node's own element is empty and hidden
(`.sf-toast { display: none }`, `aria-hidden`); Tern shows the notice through
kit's toast layer: a glass pill fixed at the bottom center of the window
(28 px from the bottom, at most 560 px wide), under `<body>` rather than in
your surface. It shows when the node is first drawn and again whenever any of
its props change; one toast shows at a time, so a new one replaces the one up.
It fades out after 2.2 s (success) or 5.2 s (info, error); `ttl` takes it
down earlier (fading over 200 ms, at once under reduced motion). Removing the
node removes a toast still showing.

To show a notice from a handler without keeping a node, use `cx:toast` (see
[Host API](../reference/api-host.md)).

**Build it:** `tern.ui.node("toast", { text = "Saved", tone = "success" })`.

| Prop | Type | Default | Meaning |
| --- | --- | --- | --- |
| `text` | string | `""` | The message |
| `sub` | string | `""` | A mono detail after it: first line only, at most 120 characters, hidden when empty |
| `tone` | string | success | `error` → error toast (warn icon, `--bad` ring, `role="alert"`); `info` or `accent` → info toast (info icon, accent); anything else → success (check icon) |
| `ttl` | number (ms) | none | Take it down after this many ms. It can only shorten the stay; past 2.2 s / 5.2 s the toast is already gone |

**Children:** none (ignored).

**Events:** none.

**Styling:**

```html
<!-- the node, in your surface -->
<div class="sf sf-toast" data-id="main.saved" aria-hidden="true"></div>
<!-- what shows, under <body> -->
<div class="toast err" role="alert" aria-live="assertive">
	<svg class="ico" aria-hidden="true">…</svg><span>Save failed</span><span class="mono">disk full</span>
</div>
```

| Target | Selector |
| --- | --- |
| The node (always hidden) | `.sf-toast` |
| The shown notice | kit's `.toast`, `.toast.info`, `.toast.err` (outside your surface) |

The notice sits outside your region, so a sheet scoped to
`[data-surface='plugin.<plugin>.<block>']` doesn't reach it. Treat its look as
Tern's.

```lua
local ui = tern.ui
-- show a toast while state.notice is set; bump state.notice_n to re-show the same text
local main = { ui.text(state.body) }
if state.notice then
	table.insert(main, ui.node("toast", {
		key = "notice",
		text = state.notice,
		sub = state.detail,
		tone = state.failed and "error" or "success",
		ttl = 1500,
	}))
end
return { main = ui.col(main) }
```

## `overlay`

A floating glass card in the `layer` region: a popup, a picker, a dialog or a
full sheet. The node's element covers the whole layer but lets the pointer
through; inside it sit an optional dim backdrop (with `modal`) and the card.
The card has an optional title row (`head`) and a body that scrolls and holds
the children. It arrives with a short pop (scale and fade, 220 ms) and the
backdrop fades in; both are still under reduced motion (`.sf-still`).

Put overlays in your view's `layer`:

```lua
return { main = …, layer = ui.col({ ui.node("overlay", { … }, { … }) }) }
```

**Placement (`anchor`).**

| `anchor` | Class | Placement |
| --- | --- | --- |
| absent, `"center"`, anything unknown | `.at-center` | Centered in the layer (12 px padding) |
| `"top"` | `.at-top` | Horizontally centered, 40 px from the top |
| `"bottom"` | `.at-bottom` | Horizontally centered, 16 px from the bottom |
| `{ node = id, side = "below" \| "above" }` | `.at-node` | Beside node `id`'s element, left-aligned with it, 4 px away, on `side` (default below) |
| `{ caret = id }` | `.at-caret` | Below the caret of editor/input `id`, 10 px left of it so row text lines up with the typed text |

Node and caret anchors are placed after every frame (the anchor may move): the
card goes on the preferred side when it fits there or that side has at least
as much room, else flips (`.above` when it ends up above), is clamped 8 px
inside the layer, and gets a `max-height` (its body scrolls) when short of
room. While the anchor isn't drawn, the card hides (`.lost`). `id` is the full
node id (`main.draft`).

**Size (`size`).** `sm` 320 px, `md` 480 px, `lg` 720 px wide (never wider
than the layer), or `full`: a sheet filling the layer with 8 px inset and
`--r-panel` corners. Default: `sm` for node and caret anchors, `md` otherwise.
Unknown values fall back to the default.

**Covering the view.** While a `modal` or `full` overlay (or a `picker`) is in
the layer, Tern adds `.sf-covered` to the `main` and `dock` regions: every
animation under it pauses (`animation-play-state: paused`) so the backdrop
under the dim and blur stays as rendered. The class goes when the sheet does.

**Keys.** An overlay never takes the keyboard. Keys keep going to your block's
`key` handler, so route them by your own state (an open dialog in state means
↑/↓/Enter/Escape act on it). A `modal` backdrop takes the pointer: clicks on
it reach nothing beneath and send no event, so close the overlay on Escape or
from a button inside it.

**Build it:** `tern.ui.node("overlay", { head = …, anchor = …, size = …, modal = … }, children)`.

| Prop | Type | Default | Meaning |
| --- | --- | --- | --- |
| `anchor` | `"center"`, `"top"`, `"bottom"`, `{node, side?}`, `{caret}` | `"center"` | Placement, see above |
| `size` | `"sm"`, `"md"`, `"lg"`, `"full"` | `sm` anchored, else `md` | Card width or full sheet |
| `modal` | boolean | `false` | Dim backdrop (`--dim`) taking the pointer; `aria-modal="true"`; covers `main`/`dock` |
| `head` | spans | none | Title row; empty or blank spans mean no title row (`.nohead`) |
| `aria` | string | `head` text | The card's accessible name (set on the card, not the node) |

A `role` of `omp.overlay.<name>` adds a head icon for omp's panel sheets;
other roles show none.

**Children:** drawn in order in the card's body (a column, 4 px gap, 6 px
padding; 4 px for node and caret anchors). A `list` inside a card gets the
popup row look.

**Events:** none of its own; children send theirs (`select`, `activate`,
`action`, …), and `actions` work as on any node.

**Styling:**

```html
<div class="sf sf-overlay at-center sz-md modal" data-id="layer.confirm">
	<div class="sf-ov-dim" aria-hidden="true"></div>
	<div class="sf-ov-card" role="dialog" aria-modal="true" aria-label="Delete 3 notes?">
		<div class="sf-ov-head">
			<span class="sf-ov-ic sf-hidden" aria-hidden="true"></span>
			<span class="sf-ov-title">Delete 3 notes?</span>
		</div>
		<div class="sf-ov-body">…children…</div>
	</div>
</div>
```

| Target | Selector |
| --- | --- |
| The node (covers the layer) | `.sf-overlay` |
| Anchor | `.sf-overlay.at-center`, `.at-top`, `.at-bottom`, `.at-node`, `.at-caret` |
| Size | `.sf-overlay.sz-sm`, `.sz-md`, `.sz-lg`, `.sz-full` |
| Modal | `.sf-overlay.modal` |
| Backdrop | `.sf-ov-dim` (inner, may change) |
| Card | `.sf-ov-card` (inner, may change) |
| Card flipped above its anchor | `.sf-ov-card.above` |
| Card hidden, anchor gone | `.sf-ov-card.lost` |
| Card without title | `.sf-ov-card.nohead` |
| Title row | `.sf-ov-head`, `.sf-ov-ic`, `.sf-ov-title` (inner, may change) |
| Body | `.sf-ov-body` (inner, may change) |
| Regions under a sheet | `.sf-main.sf-covered`, `.sf-dock.sf-covered` |

The card uses the glass recipe: `--pop-bg` with `backdrop-filter: blur(32px)
saturate(190%)`, a `--l2` ring, a `--glass-hi` top highlight, a rim-light
`::after` and a deeper shadow under `[data-theme='dark']`. The backdrop is
`--dim`. See [Variables](../styles/variables.md).

A confirm dialog driven by keys:

```lua
local ui = tern.ui

local function view(state)
	local layer
	if state.confirm then
		layer = ui.col({
			ui.node("overlay", {
				key = "confirm",
				head = { ui.span("Delete " .. #state.marked .. " notes?") },
				size = "sm",
				modal = true,
			}, {
				ui.text({ ui.span("This can't be undone.", "muted") }),
				ui.row({
					ui.node("el", { tag = "button", text = "Cancel", actions = { click = "cancel" } }),
					ui.node("el", { tag = "button", text = "Delete", tone = "error", actions = { click = "delete" } }),
				}),
			}),
		})
	end
	return { main = ui.col({ … }), layer = layer }
end

local function key(state, k)
	if not state.confirm then return false end
	if k.name == "escape" then state.confirm = false
	elseif k.name == "enter" then delete_marked(state); state.confirm = false
	else return false end
end
```

A completion popup at an editor's caret:

```lua
layer = ui.col({
	ui.node("overlay", { key = "complete", anchor = { caret = "dock.draft" } }, {
		ui.node("list", { key = "items", selected = state.pick }, state.completions),
	}),
})
```

See [Lists](lists.md) for `list` and `item`, [Text Input](input.md) for the
editor, and [Styling Views](../styles/index.md) for scoping sheets to your
block.
