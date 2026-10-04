# Elements

A view is a tree of nodes, and every node has a kind: `text`, `card`,
`table`, `el`, and so on. Tern draws each kind natively. It lays the node
out, colors it from the theme, animates it and keeps its view state, while
your code only says what is on screen. This part of the book documents
every kind: its props, how it behaves, the events it sends, and the
elements and classes a style sheet can target.

```lua
type Node = {
	k: string,               -- the kind
	p: { [string]: any }?,   -- props
	c: { Node }?,            -- children
}
```

`tern.ui` has builders for the common kinds (see [UI Builders](../reference/ui.md)),
and `tern.ui.node(kind, props, children)` builds any kind:

```lua
local ui = tern.ui
ui.card("Deploy", { ui.progress(0.4, "uploading") })
ui.node("spinner", { style = "dots", label = { ui.span("Waiting for CI", "muted") } })
```

How your views reach the screen, how block node ids and keys work, and how
events come back are in [Building Views](../guides/views.md) and
[Blocks](../guides/blocks.md). A program that isn't a plugin sends the same
nodes over the [Surface Protocol](../protocol/index.md). How to style what
these pages describe is in [Styling Views](../styles/index.md).

## Every kind

| Kind | Page | Builder | Children | Draws |
| --- | --- | --- | --- | --- |
| `col` | [Layout](layout.md#col) | `col`, `lines` | in order | A vertical stack |
| `row` | [Layout](layout.md#row) | `row` | in order | A horizontal flex row |
| `card` | [Layout](layout.md#card) | `card`, `diagnostic` | placed by the card | A rounded card with a header and a body, optionally folding |
| `section` | [Layout](layout.md#section) | `section` | placed by the section | A lighter disclosure group with no ring |
| `rule` | [Layout](layout.md#rule) | `rule` | none | A divider hairline, optionally labeled |
| `spacer` | [Layout](layout.md#spacer) | `node` | none | Vertical space |
| `text` | [Text and Code](text.md#text) | `text`, `overflow` | none | Styled spans, wrapped or truncated |
| `md` | [Text and Code](text.md#md) | `md` | none | Markdown |
| `code` | [Text and Code](text.md#code) | `code` | none | Highlighted code with line numbers |
| `diff` | [Text and Code](text.md#diff) | `diff` | none | A unified or split diff |
| `ansi` | [Text and Code](text.md#ansi) | `ansi` | none | A small terminal fed escape sequences |
| `rows` | [Text and Code](text.md#rows) | `node` | none | Pre-rendered ANSI rows (migration fallback) |
| `math` | [Text and Code](text.md#math) | `node` | none | TeX math |
| `kv` | [Data](data.md#kv) | `kv` | none | An aligned key/value list |
| `table` | [Data](data.md#table) | `table` | none | A table with priority-hidden columns and meter cells |
| `tree` | [Data](data.md#tree) | `tree`, `parse.json_tree` | none | A disclosure tree |
| `badge` | [Data](data.md#badge) | `badge` | none | A pill chip |
| `kbd` | [Data](data.md#kbd) | `node` | none | Keycaps |
| `icon` | [Data](data.md#icon) | `node` | none | A named icon |
| `image` | [Data](data.md#image) | `node` | none | An image from a blob |
| `list` | [Lists, Tabs and Pickers](lists.md#list) | `list` | its `item`s | A selectable list |
| `item` | [Lists, Tabs and Pickers](lists.md#item) | `list` | none | One list row |
| `tabs` | [Lists, Tabs and Pickers](lists.md#tabs) | `node` | none | A tab strip |
| `picker` | [Lists, Tabs and Pickers](lists.md#picker) | `node` | the preview | A searchable picker sheet |
| `spinner` | [Progress and Motion](motion.md#spinner) | `node` | none | An activity indicator |
| `shimmer` | [Progress and Motion](motion.md#shimmer) | `node` | none | A shimmering label |
| `elapsed` | [Progress and Motion](motion.md#elapsed) | `node` | none | A live timer |
| `rate` | [Progress and Motion](motion.md#rate) | `node` | none | A number easing between updates |
| `progress` | [Progress and Motion](motion.md#progress) | `progress` | none | A progress bar |
| `meter` | [Progress and Motion](motion.md#meter) | `meter`, `test_summary` | none | A value as a bar, ring or grid |
| `chart` | [Progress and Motion](motion.md#chart) | `bars`, `spark` | none | Bars, a sparkline or a heatmap |
| `effort` | [Progress and Motion](motion.md#effort) | `node` | none | A thinking-effort glyph |
| `editor` | [Inputs](input.md#editor) | `node` | none | A multi-line text field with a caret |
| `input` | [Inputs](input.md#input) | `node` | none | A single-line text field |
| `status` | [Bars, Toasts and Overlays](chrome.md#status) | `node` | its `seg`s | A status bar strip |
| `seg` | [Bars, Toasts and Overlays](chrome.md#seg) | `node` | in order | A status bar segment |
| `toast` | [Bars, Toasts and Overlays](chrome.md#toast) | `node` | none | A transient notice |
| `overlay` | [Bars, Toasts and Overlays](chrome.md#overlay) | `node` | in order | A floating panel or sheet in `layer` |
| `tool` | [Tool, Agent and Task Kinds](work.md#tool) | `node` | placed by the tool | One coding-agent tool call |
| `agent` | [Tool, Agent and Task Kinds](work.md#agent) | `node` | placed by the agent | One subagent row |
| `checklist` | [Tool, Agent and Task Kinds](work.md#checklist) | `node` | none | A todo list |
| `block` | [Tool, Agent and Task Kinds](work.md#block) | Tern's own | placed by the block | A shell command's output and its lens view |
| `prefs` | [Tool, Agent and Task Kinds](work.md#prefs) | `node` | placed by role | A settings page or sheet |
| `el` | [HTML Elements](el.md) | `el` | in order | A plain HTML element, or a checkbox or radio |

"In order" means Tern draws the node's children one after another inside
it. "Placed by" means the kind decides where each child goes, such as a
card putting its head child in the header row. Children of a kind marked
"none" are ignored.

Text kinds (`text`, `md`, `code`, `ansi`, `math`, `editor`, `input`,
`shimmer`, `el`) keep their text in the `text` prop. In a block view, a
`text` prop that grows by a suffix goes to the window as an append, so
streaming long output costs only the new bytes (see
[Host API](../reference/api-host.md#view-model)).

## Props every node takes

These work on every kind, in addition to the kind's own props.

| Prop | Type | Effect |
| --- | --- | --- |
| `key` | string | Identity among siblings in a block view. It keeps the node's id, and with it Tern's view state for the node (collapsed, scroll, control state), across reorders. Siblings must not share a key |
| `role` | string | A name of yours, exposed to CSS as `data-role`. Use names under your plugin id (`myplugin.row`) |
| `tone` | `neutral`, `accent`, `info`, `success`, `warning`, `error`, `pending`, `muted`, `user` | The semantic color of the node's chrome (a card's ring, a badge's pill, a list row). Exposed as `data-tone`; other values are ignored |
| `hidden` | boolean | Keeps the node mounted but not laid out (class `sf-hidden`). Cheaper than removing and adding it again |
| `mark` | `pick`, `drop` | Transient selection drawn over the node without restyling it, exposed as `data-mark` |
| `actions` | `{click?, dblclick?, menu?}` | What a pointer does: see [Actions and events](../guides/views.md#actions-and-events). A node with a click or double-click action gets class `sf-act` |
| `title` | string | A tooltip |
| `aria` | string | The accessible name of a node that shows no text (`aria-label`) |
| `href` | string | A link for the node: ⌘-click opens it, and the `copy` and `open` actions use it. Exposed as `data-href` |
| `grow`, `shrink` | number | Flex grow and shrink inside a `row` or `col` |
| `basis` | number or `"content"` | Flex basis: a fraction of the parent (`0.5` is half), or `"content"` for the node's own size without shrinking |
| `min`, `max` | `{w?, h?}` | Size bounds. Each is `"<n>ch"` (character cells), `"<n>lines"` (text lines) or a number as a fraction of the parent. Never pixels, so a view scales with the font. A `max.h` also clips the node (class `sf-clip`) |

`collapsible` and `collapsed` are props of `card` and `section` (and of
the tool and agent kinds); see [Layout](layout.md#card).

## What a node becomes

Every node becomes one element in the window's document:

```html
<div class="sf sf-card" data-id="main.0" data-role="deploy.summary" data-tone="success">
	<!-- the kind's own parts, then its children -->
</div>
```

- The element is a `div`. Inline kinds (`badge`, `kbd`, `icon`,
  `spinner`, `shimmer`, `elapsed`, `rate`, `effort`) are a `span`, and an
  `el` uses its own tag.
- Classes `sf` and `sf-<kind>` are always there. `data-id` is the node's
  id.
- The common props add `data-role`, `data-tone`, `data-mark`,
  `data-href`, `title` and `aria-label`, and the flex and size props become
  the element's inline style.
- Inside, each kind builds its own parts with classes such as
  `.sf-card-head`. The kind pages list them. They are Tern's structure and
  may change between versions. Style by kind, role, tone and your own `el`
  classes where you can.

A block's regions are three elements around the nodes: `.sf-main`,
`.sf-dock` and `.sf-layer`, each with `data-surface="plugin.<plugin>.<block>"`.
See [Styling Views](../styles/index.md) for every hook, the cascade and
recipes.

## Mistakes

Tern checks each node when it arrives. An unknown kind, an op on a node
that doesn't exist, or an `el` with an unknown tag is rejected or drawn as
a plain `div`, and reported with an `error` event. Those events don't
reach a block's `event` handler, which only hears user events, so when a
node doesn't show up, list the block's elements with the control socket's
`tree` command (`tree "[data-surface='plugin.<plugin>.<block>']"`, see
[Debugging](../guides/debugging.md)). The `tern.ui` builders catch most
mistakes earlier and raise with the argument's path.
