# Designing Views

Tern's own views (omp's sessions, the git block, settings, the pickers)
share one look: a calm desktop app drawn with Geist precision. Sans text for
people and mono for machine strings, quiet grays, hairlines instead of
borders, color only where it means something, one primary action per view,
and every state designed. The kinds in [Elements](../elements/index.md) draw
that look for you. A view built from them, following the rules on this page,
looks like part of Tern without one line of CSS of yours.

This page is for anyone building a view: a plugin block in Luau, or a
program speaking the [Surface Protocol](../protocol/index.md) through an
[SDK](../protocol/sdks.md). Recipes are TSX (the TypeScript SDK) with the
Luau equivalent; the Rust, Python and Go SDKs name the same props, and each
SDK ships a `dashboard` example that puts every recipe below together.

<figure class="tn-figure">
<img class="tn-light" loading="lazy" decoding="async" src="../figures/guides-design-dashboard.light.png" srcset="../figures/guides-design-dashboard.light.png 2x" alt="A Deploys dashboard in sans text: a Services panel whose head has a server icon, a muted count, segmented All and Degraded tabs and a Refresh button with an R keycap, and whose body opens with a well of four stat tiles over a table of services with status dots, state badges, mono versions and latencies and sparklines; the two waiting rows have small Promote buttons, the selected one gradient with a P keycap; a detail card with key/value facts for it; an action bar of a quiet Logs, a Restart and a red-tinted Roll back button, each with its keycap">
<img class="tn-dark" loading="lazy" decoding="async" src="../figures/guides-design-dashboard.dark.png" srcset="../figures/guides-design-dashboard.dark.png 2x" alt="A Deploys dashboard in sans text: a Services panel whose head has a server icon, a muted count, segmented All and Degraded tabs and a Refresh button with an R keycap, and whose body opens with a well of four stat tiles over a table of services with status dots, state badges, mono versions and latencies and sparklines; the two waiting rows have small Promote buttons, the selected one gradient with a P keycap; a detail card with key/value facts for it; an action bar of a quiet Logs, a Restart and a red-tinted Roll back button, each with its keycap">
<figcaption>The recipes on this page together, with no stylesheet.</figcaption>
</figure>

## The rules

1. **Open apps in sans.** `font: "sans"` on the surface (or the block)
   draws text in the UI face; machine strings stay mono through span
   tokens and column flags. ([Typography](#typography))
2. **Reach for a kind before an `el`.** A `button`, a `table`, a `card`
   with `end` controls, a `stats` well: each is drawn, sized, copied,
   read aloud and themed by Tern. ([What to reach for](#what-to-reach-for))
3. **Color carries meaning only.** Tones and span tokens, never hex,
   never your own color classes. ([Color](#color-only-for-meaning))
4. **One primary action per view.** Everything else is a default or
   `quiet` button; in a table only the selected row's action is primary.
   ([Buttons](#buttons))
5. **Two densities.** Heads, bars and forms take `md` controls; rows and
   tables take `sm`. ([Density](#density))
6. **Every view has four states:** loading, empty, error and success.
   ([The four states](#the-four-states))
7. **Keys are yours, and visible.** Your program handles every key; `keys`
   and `kbd` show them. ([Keyboard](#keyboard))
8. **Tern owns the pointer.** Anything clickable already shows the hand;
   never set `cursor`. ([Cursor](#cursor))
9. **CSS last.** Rarely, scoped to your surface, colored with tokens.
   ([When to write CSS](#when-to-write-css))

## What to reach for

| You want | Use | Not |
| --- | --- | --- |
| A panel: a titled group with its own controls | [`card`](../elements/layout.md#card) with `icon`, `head`, `meta`, `end` | A `text` line over an `el` box |
| A few headline numbers | [`stats`](../elements/data.md#stats) at the top of the card it summarizes | A row of `text` and badges |
| An app's top-level sections, some holding a few sub-pages | [`nav`](../elements/lists.md#nav) (pills in a toolbar, links under a page head); `tabs` when every section is one flat view | A row of `button`s that swap the view |
| An app's commands grouped the way a Mac app's menu bar groups them (File, Edit, View) | [`menubar`](../elements/lists.md#menubar): `strip` in a head row or the dock, `pill` floating over an app with its mark | One `menu` button per group in a row; a toolbar of `button`s past five or six |
| Act on several rows at once (restart, delete, export) | `table` with `multi: true` and `bar` actions; `variant: "bar"` when checkboxes would crowd a dense, keyboard-driven table | An `el` checkbox in every row; a button on every row |
| A long table or list, one page at a time | [`pager`](../elements/lists.md#pager) under it: `range` in a table's foot, `pages` when people jump around, `more` for a feed that grows | Prev/Next `button`s and a "Page 3" `text` |
| Two or three views at once the user sizes (a list and its detail, a query and its results) | [`split`](../elements/layout.md#split): `hairline` in one framed box, `tiles` for separate cards | A `row` of `card`s with fixed `basis`; `tabs` when one view at a time is enough |
| A handful of labeled facts | [`kv`](../elements/data.md#kv) | An `el` `dl` grid |
| Rows that share columns; pick one | [`table`](../elements/data.md#table) with `selectable`, `selected` | `html.table` with a stylesheet |
| A column of things to pick from (label, detail, value) | [`list`](../elements/lists.md#list) of `item`s | A table of one column |
| A long list, log or chat in a fixed height | [`scroll`](../elements/layout.md#scroll) with `max.h`; `stick: "end"` for output that grows | `max.h` on a `col`, which cuts what runs past it |
| An action | [`button`](../elements/input.md#button) | `html.button` with a stylesheet |
| Two to five related actions or toggles (Undo/Redo, a view switch, an action and its menu, a pane's tool strip) | [`buttons`](../elements/input.md#buttons) around `button` nodes | Loose `button`s in a `row` |
| More commands than a toolbar holds; a sort or view menu | [`menu`](../elements/lists.md#menu): `default` for actions, `dense` for sort/filter groups, `detail` rows for a few weighty choices; `actions.menu` for right-click | A row of `button`s; a `picker` (that is for finding, not commands) |
| An on/off toggle in a bar | `button` with `on` | A checkbox outside a form |
| A setting that is on or off | [`switch`](../elements/input.md#switch): `default` with `label` and `hint` in settings, `compact` in dense lists | An `el` checkbox; a `button` with `on` outside a bar |
| A switch between views | [`tabs`](../elements/lists.md#tabs), `variant: "segmented"` in a head or bar | Radios drawn as segments |
| One value out of a set (a model, a region, a branch) | [`select`](../elements/input.md#select): `field` in forms, `quiet` in heads and bars, `search` past a dozen options | A `list` that opens on a button; a row of buttons; `el` radios for more than three choices |
| A status word | [`badge`](../elements/data.md#badge) with a `tone`, or a table text cell's `dot` | Colored text in a cell |
| Who did it, who is on it, which model or repo | [`avatar`](../elements/data.md#avatar) beside the name; [`avatars`](../elements/data.md#avatars) for several people (reviewers, watchers), `max` 3–5 | Initials in a `badge`; a row of `image`s |
| A key hint | `keys` on a `button`; a panel's other keys as a [`kbd`](../elements/data.md#kbd) or `key` spans in its head's `end`, or a legend in the status bar | `[r] refresh` as text |
| A trend | a table [spark cell](../elements/data.md#table), or [`chart`](../elements/motion.md#chart) `kind: "spark"` | `▁▂▃▅` glyphs |
| A value over time with its latest reading, or several series over the same time (p50/p95/p99) | `chart` `kind: "line"`; `values` series and `labels` for several | A `table` of numbers; a `spark` stretched tall; one chart per series stacked up |
| A share of something | [`meter`](../elements/motion.md#meter), a table meter cell, [`progress`](../elements/motion.md#progress) | A text percentage alone |
| How a whole splits into parts | `chart` `kind: "donut"` with a `caption` | A `meter` of many parts with a hand-made legend |
| Work in progress | [`spinner`](../elements/motion.md#spinner) or [`shimmer`](../elements/motion.md#shimmer) naming the work, [`elapsed`](../elements/motion.md#elapsed) (outside tables) | "Loading…" |
| A view whose data is on its way | [`skeleton`](../elements/motion.md#skeleton) in the view's place, the shape of what will arrive (`rows` for a table, `card` for stat tiles), with the view's `key` | A bare spinner in an empty pane, "Loading…" |
| A view, list or zone with nothing in it yet | [`empty`](../elements/layout.md#empty) in the view's place: what is missing, why, and the one `button` that fixes it | An empty frame, a lone "No data" `text` |
| A dialog or sheet | [`overlay`](../elements/chrome.md#overlay) with `foot` for its buttons | A card in `main` |
| Details or settings for the selection beside the view | [`overlay`](../elements/chrome.md#sheets-and-drawers) with `side: "right"` (an inspector sheet), `foot` for Apply | A centered dialog over what it describes |
| Logs, a terminal or a preview that rises from the bottom | `overlay` with `side: "bottom"` (a drawer) | A second view replacing the page |
| A fleeting confirmation | [`toast`](../elements/chrome.md#toast) (`cx:toast` in a block) | A line that stays |
| Facts along the bottom | [`status`](../elements/chrome.md#status) with `seg`s in `dock` | A `text` footer |
| Prose, logs, code | [`md`](../elements/text.md#md), [`ansi`](../elements/text.md#ansi), [`code`](../elements/text.md#code) | `text` with hand-made wrapping |
| An answer that names its sources | [`text`](../elements/text.md#text) spans with `cite`; `cite: "note"` with the sources list for long reads | Bare URLs; `[1]` typed into the text |
| A conversation (an agent chat, a team thread, comments on a change) | [`message`](../elements/work.md#message) nodes in a `col`, `variant: "auto"` for agent chats, `"flat"` for people; `md` and `code` children as the body | A `card` per message; your own bubbles out of `el`s |
| Files a message carries or a composer will send | [`attachment`](../elements/data.md#attachment): `chip` in messages, `tile` for images, `pill` in a composer tray | A `card` or `badge` per file; an `image` for a file that is not a picture |
| A handful of pictures or panels the user flips through (screenshots, renders, alternatives) | [`carousel`](../elements/data.md#carousel) of `image` (or any) slides | A `col` of full-size images; `tabs` for pictures |
| Offering the next things to ask an agent | [`suggestions`](../elements/work.md#suggestions) under the last answer: chips for a few short prompts, `rows` with number keys when the program binds 1–9, `cards` when each needs a reason | A row of `button`s, a bulleted `md` list of prompts |
| Ask the user one or more multiple-choice questions and wait | [`questions`](../elements/work.md#questions) (`inline` for one quick question in the flow) | Numbered choices in `md` and a typed answer |
| What an agent did, step by step, or its reasoning with sources | [`trace`](../elements/work.md#trace): `rail` for a live log, `summary` once it settled, `card` for reasoning | A `checklist` (a plan, not a log); a column of `text` rows with emoji |
| Ask before a risky step runs (delete, push, spend) | [`tool`](../elements/work.md#tool) with `status: "ask"` and `confirm` | A `card` of Allow and Deny `button`s |
| An exception or crash with its stack | [`stacktrace`](../elements/work.md#stacktrace): `frames` in a transcript, `split` when you have the source, `mono` for a compact copyable log | A `code` block of the raw trace; `ansi` with colored lines |
| Mark a moment in a transcript or log (a checkpoint to restore, someone joined, context compacted) | [`rule`](../elements/layout.md#rule) with `variant: "note"` or `"pin"`, a Restore button as its `end` child | A `card` per event; a bold `text` line |
| A text field | [`input`](../elements/input.md#input), [`editor`](../elements/input.md#editor) | — |
| A search or filter box with its shortcut | [`input`](../elements/input.md#addons) with `icon: "search"`, `keys`, `clear` | A `row` of an icon, an `input` and a `button` |
| A URL, a size, an amount with its unit | `input` with `prefix`/`suffix` or `stepper` + `unit` | Text beside the field; `+`/`-` buttons beside it |
| A message box with its Send button | `input` (or `editor`) with `buttons`, one `primary` | A field and a separate button row |
| A token or password | `input` with `secret` (and a `copy` button) | Drawing `•` yourself |
| A verification or one-time code | [`otp`](../elements/input.md#otp): your program takes the keys and sets `text` | An `input` with a placeholder like `______`; six `input`s |
| A number the user sets by feel (opacity, a size, a temperature, a time window) | [`slider`](../elements/input.md#slider), a `[lo, hi]` `value` for a range | An `input` the user types digits into; `+`/`−` buttons |
| A day or a date range the user picks | [`date`](../elements/input.md#date) in a form; [`calendar`](../elements/input.md#calendar) when the month itself is the view | An `input` that parses `2026-10-30`; a `table` of days |
| A form or settings: a control with its label, help and error | [`field`](../elements/input.md#field) around each control (`stacked` in a form, `row` for settings, `grid` in a dialog) | Your own label `text` over the control and a red `text` under it |
| A form of choices | an `el` `form` of labelled radios and checkboxes ([HTML Elements](../elements/el.md#controls)), submitted by a `button` | — |

## Typography

**Sans for people, mono for machine strings.** A program's surface draws in
the terminal's mono face by default, which suits output that lives among
shell output. An app (a `screen` surface, a session, a dashboard, a form)
opens in the UI face instead:

```tsx
const surface = session.open({ mode: 'screen', title: 'Deploys', font: 'sans' });
```

```lua
tern.block.define("deploys", {
	font = "sans",
	init = function(cx, args, saved) … end,
	view = function(state, cx) … end,
})
```

In a sans surface ([`font`](../protocol/surfaces.md#open-and-close)) text is
13px Geist, and what a person would copy stays mono:

- span tokens `mono`, `num`, `path`, `code` and `key` draw in mono at 12.5px:
  ids, hashes, versions, sizes, times, `+12 −3`;
- a table column with `mono: true` draws its cells in mono;
- `code`, `diff`, `ansi`, `json`, `kbd`, `editor` and `input` stay mono.

**Numbers line up.** An `align: "end"` table column and the `num` and `mono`
tokens use tabular figures. Right-align every number in a column.

**Emphasis is a weight step**, not a color: `strong` for the one word that
matters, `muted` for meta (counts, units, "updated 2 min ago"), `dim` for
what barely matters. Sentence case everywhere ("Error rate", not "ERROR
RATE"); column heads take no colon; a command that asks for more ends in
"…".

**Cut long strings where they are least distinctive.** Paths, branches and
refs truncate in the middle (`truncate: "middle"` on a column, the `path`
token), prose at the end; the full value goes in `title`.

## Color only for meaning

Most of a view is neutral. Color says one thing per use:

| Tone | Means |
| --- | --- |
| `accent` | Selection, the primary action, focus, a link; work in progress (running, thinking) |
| `info` | A second in-progress state running beside the first (evaluating while others think); neutral news |
| `pending` | Waiting on someone: queued, awaiting approval, not started |
| `success` | Healthy, passed, done, added |
| `warning` | Degraded, slow, needs attention soon, a conflict |
| `error` | Failed, down, deleted, destructive |
| `muted` | Idle, stale, off, skipped, cancelled |
| `user` | The user's own content |

- A **node** gets a `tone` (a badge, a card, a text cell's `dot`, a meter);
  a **word** gets a span token (`{ t: '3 failed', s: 'error' }`). The span
  tokens are `accent`, `info`, `success`, `warning`, `error`, `muted` and
  `dim`; there is no `pending` token, so a waiting state colors its dot or
  badge with the tone and leaves the text plain or `muted`.
- Color the word or the dot, not the row. A table whose rows are tinted by
  status reads as noise; a 6px dot before the name reads at a glance.
- A card takes a tone only when the whole panel means it: a failed run, a
  confirm strip. A panel with one bad number keeps a neutral ring and colors
  the number.
- Never a hex value and never classes of your own such as `.ok { color: … }`:
  tones and tokens follow light, dark and the user's theme, and screen readers
  and copies get the text without your styling.

## Density

Two tiers, as in macOS:

| Tier | Where | Controls | Text |
| --- | --- | --- | --- |
| Chrome | Panel heads, action bars, forms, dialogs | `md` buttons (28px), segmented tabs (28px) | 13px |
| Content | Tables, lists, trees, rows | `sm` buttons (22px), badges (18px), dots, sparklines | 12.5–13px, mono at 12.5px |

- Space with `gap` (`xs` 2px, `sm` 6px, `md` 10px, `lg` 16px), never
  margins. `main` already spaces its top-level nodes 16px apart; cards side by
  side go in a `row` with `wrap`, each with `grow` and a `min.w` in `ch`.
- Reading copy caps at about 66 characters: `max: { w: '66ch' }` on its `md`.
- One panel per job. Six cards of three lines each read worse than two cards
  with a table each. A summary belongs to what it summarizes: a `stats` well
  sits at the top of its panel's card, a page-level one in the head card.

## Buttons

The [`button`](../elements/input.md#button) kind draws Tern's buttons:

| `variant` | For | Per view |
| --- | --- | --- |
| `default` | Most actions: Refresh, Open, Retry | any |
| `primary` | The one action the view exists for: Deploy, Approve, Commit; the confirm button of a consequential confirm strip | one |
| `quiet` | Secondary actions in a bar or head, Cancel, toggles that sit in text | any |
| `danger` | The destructive action: the confirm button of its confirm strip or dialog, or a trigger in an action bar that opens that strip (never acting directly) | one, in context |

- `size: "sm"` inside rows and tables, `md` (the default) in heads, bars and
  forms.
- `keys` shows the shortcut your program handles (`keys: ['cmd', 'enter']`);
  the tooltip repeats it.
- `busy` while the action runs: the button keeps its width, shows a spinner
  and sends nothing more. `disabled` with a reason string says why not.
- `on` makes a toggle (`Follow`, `Wrap`).
- Labels are verbs in sentence case ("Roll back", "Open logs"), not "OK".
- Never style `html.button`: the `button` kind already has the look, the
  press, the keycaps and the states. An `el` `button` exists for forms, where
  it gets the same default look ([HTML Elements](../elements/el.md#default-look)).

```tsx
<row gap="sm">
   <button icon="repeat" keys={['r']} onClick={refresh}>Refresh</button>
   <button variant="quiet" on={state.follow} onClick={toggleFollow}>Follow</button>
   <button variant="primary" keys={['cmd', 'enter']} busy={state.deploying} onClick={deploy}>
      Deploy
   </button>
</row>
```

```lua
ui.row({
	ui.button("Refresh", { key = "refresh", icon = "repeat", keys = { "r" }, actions = { click = "refresh" } }),
	ui.button("Follow", { key = "follow", variant = "quiet", on = state.follow, actions = { click = "follow" } }),
	ui.button("Deploy", { key = "deploy", variant = "primary", keys = { "cmd", "enter" }, busy = state.deploying,
		actions = { click = "deploy" } }),
})
```

## Tables

A [`table`](../elements/data.md#table) sizes its columns, hides the least
important ones when narrow, mounts only the rows on screen, copies as text and
reads as a table to assistive technology. With `selectable` its rows are the
pickable rows of a native app:

- `selectable` makes rows clickable: a click sends `select` with the row's id
  as `item`, a double click `activate`. You keep the selection: send it back as
  `selected`, which draws the accent tint and leading bar and keeps the row in
  view. Move it from your key handler (↑/↓, j/k) the same way.
- Cells say what they hold: text with a status `dot` or an `icon`, a `badge`,
  a `button` (`sm`, its click sends `action` with the row as `item` and
  doesn't select), a `spark`, a `meter`.
- Columns: `align: "end"` for numbers, `mono: true` for ids, versions, sizes
  and times, `truncate: "middle"` for paths, `grow` on the one column that
  takes spare width, `priority` for what hides first.
- Rows: `menu` for the right-click actions, `title` for a tooltip,
  `disabled` (with a reason) for rows that can't be picked.
- `empty` is the line shown with no rows.
- A row's action is an `sm` button cell. Only the **selected** row's action
  is `primary`, with its key (`keys: ['a']`); every other row's is `default`.
  So the view has one primary, and it follows the selection.
- There is no elapsed cell. Write a duration as text (`4m 12s`) and render
  again as it grows: the view diff patches only the cells that changed. The
  [`elapsed`](../elements/motion.md#elapsed) kind is for outside tables.

Never `html.table` for data: it has none of the above, and its rows can't
look like Tern's without a stylesheet that fights every theme.

## Panels

A [`card`](../elements/layout.md#card) is a panel. Its head is the panel's
title bar:

- `icon`: what the panel is about (`server`, `branch`, `activity`).
- `head`: its name, a noun ("Services").
- `meta`: muted facts about it ("24 · 2 degraded", "updated 2 min ago").
- `end`: its controls at the right: a segmented `tabs`, `button`s, status
  `badge`s, and the keys the panel takes (a `kbd`, or a `text` with `key`
  spans: `1–5 select`). A click there never folds the card.
- `status` for a running/done/failed chip, `selected` for the panel that
  has the keys, `collapsible` for panels the user may fold.

The body takes the rest, starting with the panel's `stats` well when it has
one. Without an icon the body lines up with the head text.

**The head card.** A page's first card names the app. Identity facts (the
URL it watches, uptime) go in its `meta`; status facts (mode, connection) go
as badges in its `end`; a page-level `stats` well opens its body. Four tiles
at most: further numbers go in `meta` or a tile's `sub`.

## Recipes

### An app shell

A `screen` surface in sans, `main` for the panels and `dock` for the action
bar. Every handler changes state and calls `render`; keys come through the
loop.

Outside Tern, `plain()` prints the same view as text. It writes a `row`'s
children on one line, so a view of `col`s of cards falls back well; when
yours doesn't, pass your own text as `print`'s `fallback`.

```tsx
import { connect, plain, type Key } from '@stencil-hq/tern';

const session = await connect({ app: 'deploys' });
if (!session) {
   console.log(plain(view(state).main));
   process.exit(0);
}
const surface = session.open({ mode: 'screen', title: 'Deploys', font: 'sans', closable: true });
const render = (): void => surface.render(view(state));

function view(s: State) {
   return {
      main: (
         <col>
            <Services s={s} />
            <Detail s={s} />
         </col>
      ),
      dock: <col><ActionBar s={s} /></col>,
   };
}

render();
for await (const input of session) {
   if (input.type === 'key' && !onKey(input.key)) break;
   render();
}
await session.close();
```

```lua
local ui = tern.ui

tern.block.define("deploys", {
	font = "sans",
	init = function(cx, args, saved)
		return { services = {}, selected = nil, filter = "all", loading = true }
	end,
	view = function(state, cx)
		return {
			main = ui.col({ services(state), detail(state) }),
			dock = ui.col({ action_bar(state) }),
		}
	end,
	key = on_key,
	event = on_event,
})
```

### A panel with controls in its head

```tsx
<card
   key="services"
   icon="server"
   head="Services"
   meta={`${s.services.length} · ${degraded(s).length} degraded`}
   end={
      <row gap="sm">
         <tabs
            variant="segmented"
            active={s.filter}
            items={[{ id: 'all', label: 'All' }, { id: 'degraded', label: 'Degraded' }]}
            onSelect={ev => { s.filter = ev.item; render(); }}
         />
         <button icon="repeat" keys={['r']} onClick={refresh}>Refresh</button>
      </row>
   }
>
   <Overview s={s} />
   <ServiceTable s={s} />
</card>
```

The SDKs add the `end` node as the card's child keyed `end` and send its id.
In Luau, name the child yourself (`end` is a keyword, so quote it):

```lua
ui.card("Services", {
	ui.node("row", { key = "end", gap = "sm" }, {
		ui.node("tabs", { key = "filter", variant = "segmented", active = state.filter, items = {
			{ id = "all", label = "All" },
			{ id = "degraded", label = "Degraded" },
		} }),
		ui.button("Refresh", { key = "refresh", icon = "repeat", keys = { "r" }, actions = { click = "refresh" } }),
	}),
	overview(state),
	service_table(state),
}, {
	key = "services",
	icon = "server",
	meta = #state.services .. " · " .. #degraded(state) .. " degraded",
	["end"] = "main.services.end",
})
```

**Segmented or underlined tabs.** A segmented strip is a control: it sits in
a head or a bar and filters or switches what one panel shows. The underlined
strip (the default `variant`) heads a whole pane whose content it replaces.

### A stats well

The few numbers a panel is about, at the top of that panel's card (the
`Overview` above opens the Services card); a summary of the whole page opens
the head card instead. Four tiles at most. A `tone` colors a value that needs
attention; `sub` says compared with what.

```tsx
<stats
   key="overview"
   items={[
      { label: 'Services', value: String(s.services.length), sub: `${degraded(s).length} degraded` },
      { label: 'Error rate', value: '0.42%', tone: 'warning', sub: 'last 15 min' },
      { label: 'p95 latency', value: '182 ms' },
      { label: 'Deploys today', value: '7', sub: '1 rolled back' },
   ]}
/>
```

```lua
ui.stats({
	{ label = "Services", value = tostring(#state.services), sub = #degraded(state) .. " degraded" },
	{ label = "Error rate", value = "0.42%", tone = "warning", sub = "last 15 min" },
	{ label = "p95 latency", value = "182 ms" },
	{ label = "Deploys today", value = "7", sub = "1 rolled back" },
})
```

Four tiles is plenty; the well wraps to a second row when narrow.

### Master and detail

A selectable table, and a card that shows the selected row. The table's
`select` sets the selection, `activate` opens it, and the button cell and the
row menu send `action` with the row as `item`. Every waiting row has a small
Promote button; only the selected row's is `primary` and shows its key.

```tsx
const TONE = { live: 'success', degraded: 'warning', down: 'error', waiting: 'pending' } as const;

<table
   key="table"
   selectable
   selected={s.selected}
   empty="No services match this filter"
   cols={[
      { id: 'name', head: 'Service', grow: 1, truncate: 'middle', priority: 5 },
      { id: 'state', head: 'State', priority: 4 },
      { id: 'version', head: 'Version', mono: true, priority: 1 },
      { id: 'p95', head: 'p95', align: 'end', mono: true, priority: 3 },
      { id: 'trend', head: 'Latency', priority: 0 },
      { id: 'act', align: 'end', priority: 6 },
   ]}
   rows={shown(s).map(svc => ({
      id: svc.name,
      menu: ['logs', 'restart'],
      cells: {
         name: { text: svc.name, dot: TONE[svc.state] },
         state: { badge: { text: svc.state, tone: TONE[svc.state] } },
         version: svc.version,
         p95: `${svc.p95} ms`,
         trend: { spark: { values: svc.latency } },
         act:
            svc.state !== 'waiting'
               ? ''
               : svc.name === s.selected
                 ? { button: { text: 'Promote', act: 'promote', variant: 'primary', keys: ['p'] } }
                 : { button: { text: 'Promote', act: 'promote' } },
      },
   }))}
   onSelect={ev => { s.selected = ev.item; render(); }}
   onActivate={ev => openLogs(ev.item)}
   onAction={{ promote: ev => promote(ev.item), logs: ev => openLogs(ev.item), restart: ev => askRestart(ev.item) }}
/>

<card key="detail" head={sel.name} meta={sel.version}>
   <kv
      items={[
         { k: 'Region', v: sel.region },
         { k: 'Instances', v: [{ t: `${sel.ready}/${sel.instances}`, s: 'num' }] },
         { k: 'Image', v: [{ t: sel.image, s: 'mono' }] },
         { k: 'Last deploy', v: [{ t: sel.deployedBy }, { t: ` · ${sel.deployedAgo}`, s: 'muted' }] },
      ]}
   />
</card>
```

```lua
local TONE = { live = "success", degraded = "warning", down = "error", waiting = "pending" }

local rows = {}
for i, svc in shown(state) do
	local promote = nil
	if svc.state == "waiting" then
		promote = { text = "Promote", act = "promote" }
		if svc.name == state.selected then
			promote.variant, promote.keys = "primary", { "p" }
		end
	end
	rows[i] = {
		id = svc.name,
		menu = { "logs", "restart" },
		cells = {
			name = { text = svc.name, dot = TONE[svc.state] },
			state = { badge = { text = svc.state, tone = TONE[svc.state] } },
			version = svc.version,
			p95 = svc.p95 .. " ms",
			trend = { spark = { values = svc.latency } },
			act = promote and { button = promote } or "",
		},
	}
end
ui.node("table", {
	key = "table",
	selectable = true,
	selected = state.selected,
	empty = "No services match this filter",
	cols = {
		{ id = "name", head = "Service", grow = 1, truncate = "middle", priority = 5 },
		{ id = "state", head = "State", priority = 4 },
		{ id = "version", head = "Version", mono = true, priority = 1 },
		{ id = "p95", head = "p95", align = "end", mono = true, priority = 3 },
		{ id = "trend", head = "Latency", priority = 0 },
		{ id = "act", align = "end", priority = 6 },
	},
	rows = rows,
})

-- event(state, ev, cx): the table is main.services.table, the filter tabs main.services.end.filter
if ev.ev == "select" and ev.id == "main.services.table" then
	state.selected = ev.item
elseif ev.ev == "select" and ev.id == "main.services.end.filter" then
	state.filter = ev.item
elseif ev.ev == "activate" or (ev.ev == "action" and ev.act == "logs") then
	open_logs(cx, ev.item)
elseif ev.ev == "action" and ev.act == "promote" then
	promote_service(state, ev.item)
end
```

The `p` key promotes the selected row, as its button shows. Keep the detail
card when nothing is selected, with a muted line ("Select a service"), so the
layout doesn't jump.

### An action bar

The selected row's actions in the `dock`, right-aligned, each showing its
key. The table already holds this view's one primary (the selected row's
Promote), so the bar has none; in a view without one, the bar's main action
is `primary` and goes last. Roll back is destructive: its button is `danger`
and only opens a confirm strip, it never acts on its own.

```tsx
<row key="bar" gap="sm" justify="end">
   <button variant="quiet" keys={['l']} onClick={() => openLogs(s.selected)}>Logs</button>
   <button keys={['shift', 'r']} disabled={!s.selected && 'Select a service'} onClick={() => askRestart(s.selected)}>
      Restart
   </button>
   <button variant="danger" icon="history" keys={['b']} onClick={() => askRollback(s.selected)}>Roll back</button>
</row>
```

```lua
ui.node("row", { key = "bar", gap = "sm", justify = "end" }, {
	ui.button("Logs", { key = "logs", variant = "quiet", keys = { "l" }, actions = { click = "logs" } }),
	ui.button("Restart", { key = "restart", keys = { "shift", "r" },
		disabled = not state.selected and "Select a service" or nil, actions = { click = "restart" } }),
	ui.button("Roll back", { key = "rollback", variant = "danger", icon = "history", keys = { "b" },
		actions = { click = "rollback" } }),
})
```

### A confirm strip

A destructive action asks in place: an error-toned card naming the
consequence in one sentence, with Cancel and the action itself in its head's
`end`. Cancel is `quiet` with `keys: ['esc']`, the action `danger` with
`keys: ['enter']`: Escape cancels, Enter confirms. Anything undoable is undone
instead of confirmed.

An action that is consequential but not destructive (it spends a quota or
can't be taken back, such as Approve on a scored run) asks the same way with
`tone="accent"` and a `primary` confirm button. While that strip is open its
button is the view's one primary: draw the row's button `default` until the
strip closes.

```tsx
<card
   key="confirm"
   tone="error"
   icon="history"
   head={`Roll back ${s.confirm.service} to ${s.confirm.to}?`}
   end={
      <row gap="sm">
         <button variant="quiet" keys={['esc']} onClick={cancel}>Cancel</button>
         <button variant="danger" keys={['enter']} busy={s.rollingBack} onClick={rollBack}>Roll back</button>
      </row>
   }
>
   <text>
      <span s="muted">Traffic moves to </span>
      <span s="mono">{s.confirm.to}</span>
      <span s="muted"> at once; the current version keeps running for 10 minutes.</span>
   </text>
</card>
```

```lua
ui.card("Roll back " .. c.service .. " to " .. c.to .. "?", {
	ui.node("row", { key = "end", gap = "sm" }, {
		ui.button("Cancel", { key = "cancel", variant = "quiet", keys = { "esc" }, actions = { click = "cancel" } }),
		ui.button("Roll back", { key = "go", variant = "danger", keys = { "enter" }, busy = state.rolling_back,
			actions = { click = "rollback-confirm" } }),
	}),
	ui.text({ ui.span("Traffic moves to ", "muted"), ui.span(c.to, "mono"),
		ui.span(" at once; the current version keeps running for 10 minutes.", "muted") }),
}, { key = "confirm", tone = "error", icon = "history", ["end"] = "main.confirm.end" })
```

The consequential kind, in TSX:

```tsx
<card
   key="confirm"
   tone="accent"
   icon="check"
   head={`Approve ${s.ask.step} as a scored run?`}
   end={
      <row gap="sm">
         <button variant="quiet" keys={['esc']} onClick={cancel}>Cancel</button>
         <button variant="primary" keys={['enter']} onClick={approve}>Approve</button>
      </row>
   }
>
   <text><span s="muted">It uses 1 of today's 3 scored runs.</span></text>
</card>
```

Put the strip where the action happens (above the table, or in the `dock`
above the action bar). A modal [`overlay`](../elements/chrome.md#overlay)
with the buttons in its `foot` is for decisions that need more than a
sentence.

<figure class="tn-figure">
<img class="tn-light" loading="lazy" decoding="async" src="../figures/guides-design-confirm.light.png" srcset="../figures/guides-design-confirm.light.png 2x" alt="A card with a red ring and a history icon asking Roll back api-gateway to 2.3.0?, with a quiet Cancel button with an esc keycap and a red-tinted Roll back button with a return keycap at the right of its head, over one muted sentence with the version in mono">
<img class="tn-dark" loading="lazy" decoding="async" src="../figures/guides-design-confirm.dark.png" srcset="../figures/guides-design-confirm.dark.png 2x" alt="A card with a red ring and a history icon asking Roll back api-gateway to 2.3.0?, with a quiet Cancel button with an esc keycap and a red-tinted Roll back button with a return keycap at the right of its head, over one muted sentence with the version in mono">
<figcaption>A confirm strip: the consequence in one sentence, the danger button tinted rather than filled.</figcaption>
</figure>

## The four states

Design each one; none is an afterthought.

| State | Show | Not |
| --- | --- | --- |
| Loading | The panels as they will be: a [`skeleton`](../elements/motion.md#skeleton) shaped like the panel where its data goes, or a `shimmer` or `spinner` naming the work ("Fetching services…") | A bare spinner in an empty pane, "Loading…" |
| Empty | The table's `empty` line, or an [`empty`](../elements/layout.md#empty) in the panel's place: what is missing, why, and the one `button` that fixes it | An empty frame, a missing panel |
| Error | A `card` with `tone: "error"`, what failed in its head, the tool's own message in `code`, and a Retry `button` | A red line that scrolls away, a toast for a lasting failure |
| Success | The change itself: the row's badge turns, the count ticks. A `toast` only when the effect is out of sight | A dialog, a banner that stays |

```tsx
function Services({ s }: { s: State }) {
   if (s.loading && s.services.length === 0)
      return (
         <card key="services" icon="server" head="Services">
            <shimmer>Fetching services…</shimmer>
         </card>
      );
   if (s.error)
      return (
         <card key="services" icon="server" head="Couldn't fetch services" tone="error"
            end={<button icon="repeat" keys={['r']} onClick={refresh}>Retry</button>}>
            <code>{s.error}</code>
         </card>
      );
   return <ServicesPanel s={s} />;
}
```

```lua
local function services(state)
	if state.loading and #state.services == 0 then
		return ui.card("Services", {
			ui.node("shimmer", { text = "Fetching services…" }),
		}, { key = "services", icon = "server" })
	end
	if state.error then
		return ui.card("Couldn't fetch services", {
			ui.button("Retry", { key = "end", icon = "repeat", keys = { "r" }, actions = { click = "refresh" } }),
			ui.code(state.error),
		}, { key = "services", icon = "server", tone = "error", ["end"] = "main.services.end" })
	end
	return services_panel(state)
end
```

Keep the panel's key the same across the states, so the card stays put while
its content changes.

<figure class="tn-figure">
<img class="tn-light" loading="lazy" decoding="async" src="../figures/guides-design-states.light.png" srcset="../figures/guides-design-states.light.png 2x" alt="Three Services cards: one with a shimmering Fetching services… line, one whose table shows the muted line No services match this filter, and one with a red ring titled Couldn't fetch services holding the tool's error in mono and a Retry button in its head">
<img class="tn-dark" loading="lazy" decoding="async" src="../figures/guides-design-states.dark.png" srcset="../figures/guides-design-states.dark.png 2x" alt="Three Services cards: one with a shimmering Fetching services… line, one whose table shows the muted line No services match this filter, and one with a red ring titled Couldn't fetch services holding the tool's error in mono and a Retry button in its head">
<figcaption>Loading, empty and error, in the same panel.</figcaption>
</figure>

## Keyboard

Every action reachable by pointer is reachable by key, and the keys show.

- Your program owns the keys: they reach a block's `key` handler or a TSP
  program's input, never a node. A `button` never takes focus, so clicking
  one leaves the keys with you.
- Show each key where its action is: `keys` on the button; a panel's own
  keys (`1–5` to pick a lane, `/` to filter) in its head's `end`, as a `kbd`
  or a `text` with `key` spans; a key legend in a `status` segment for the
  rest.
- Use the usual ones: ↑/↓ and j/k move the selection, Enter opens it, `r`
  refreshes, `/` filters, ⌘Enter submits.
- Escape backs out one layer at a time: a confirm strip, then a filter or
  search, then an open detail. A selection is not a layer, so Escape doesn't
  clear it. With nothing left to back out of, Escape and `q` quit a
  full-screen app.
- Moving the selection by key changes `selected`; the table scrolls it into
  view. Don't animate what happens a hundred times a day.

## Cursor

Tern shows the pointing hand on everything clickable in a view: buttons,
selectable rows, tabs, list items, foldable heads, links, nodes with a
`click` action, and `el` labels, checkboxes and radios. Disabled and busy
controls show the arrow ([`.sf-act`](../styles/index.md#on-node-elements)).
Never set `cursor` yourself: a row with `cursor: pointer` beside a button
without it is the inconsistency the kinds avoid.

## When to write CSS

Rarely. Reach for a prop first: `tone`, span tokens, `gap`, `grow`,
`min`/`max`, `variant`, `size`, `mono`, `align`. When something truly has no
prop:

- scope every rule to your surface (`[data-surface='plugin.<plugin>.<block>']`)
  or your own `role`;
- color with tokens (`--t1`…`--t4`, `--l1`…`--l4`, `--accent`, `--ok`, `--warn`,
  `--bad`, `--tc`), tints as `rgb(from var(--accent) r g b / 10%)`, never a
  hex value or `#fff`;
- hairlines are `box-shadow: inset 0 0 0 1px var(--l2)`, not borders;
- don't restyle Tern's kinds, set `cursor`, or style `button` and `table`
  elements from scratch: their defaults already match.

See [Styling Views](../styles/index.md) for scoping and hooks.

## Anti-patterns

These come from a real dashboard built from an earlier version of these docs.
Each one is fixed by a prop, not by more CSS.

**A stylesheet of hand-made tables, buttons and colors.** Seventy lines of
CSS to rebuild what the kinds draw, with literal `#fff` that breaks in themes
and a pointer cursor on rows only:

```css
.g { width: 100%; border-collapse: collapse; font-variant-numeric: tabular-nums; }
.g th { text-align: left; font-weight: 400; color: var(--sf-c-muted); padding: 1px 6px; … }
.g tr.pick { cursor: pointer; }
.g tr.pick:hover td { background: var(--l1); }
.g tr.sel td { background: rgb(from var(--sf-c-accent) r g b / 14%); }
.ok { color: var(--sf-c-success); }
.warn { color: var(--sf-c-warning); }
.bad { color: var(--sf-c-error); }
button.btn { padding: 0 9px; margin-left: 6px; border-radius: 5px; background: var(--l1); … }
.g td button.btn { padding: 0 6px; line-height: 1.2; }
button.btn.go { background: var(--accent-fill); color: #fff; box-shadow: none; }
```

After: no stylesheet. `selectable` and `selected` give the hover, the hand
and the selection; tones and span tokens give the colors; the `button` kind
and button cells give the buttons.

**An `html.table` dashboard with an accent slab in a cell.** Rows that are
`html.tr` with `onClick`, a sparkline nested in a `td`, colors by class, and
an accent-filled `html.button` squeezed into the row:

```tsx
<card key="lanes" head={[{ t: 'Lanes', s: 'strong' }, { t: '  1-5 select', s: 'dim' }]}>
   <html.table key="t" class="g">
      <html.tr key="h">
         <html.th key="a">Lane</html.th>
         <html.th key="b" class="n">Our best</html.th>
         <html.th key="c">Trend</html.th>
         <html.th key="f" class="n">Gap</html.th>
         <html.th key="i">Awaiting approval</html.th>
      </html.tr>
      {lanes.map(lane => (
         <html.tr key={lane.id} class={lane.id === m.lane ? 'pick sel' : 'pick'} onClick={() => selectLane(lane.id)}>
            <html.td key="lane" class="lane">{lane.name}</html.td>
            <html.td key="best" class="n"><html.span key="x" class="b">{x3(lane.best)}</html.span></html.td>
            <html.td key="trend" class="trend"><chart key="c" kind="spark" token="success" series={lane.series} /></html.td>
            <html.td key="gap" class={`n ${lane.gap < 0.1 ? 'warn' : 'bad'}`}>{pct(lane.gap)}</html.td>
            <html.td key="aw">
               {lane.awaiting ? <html.button key="b" class="btn go" onClick={() => askApprove(lane.id)}>Approve</html.button> : null}
            </html.td>
         </html.tr>
      ))}
   </html.table>
</card>
```

After: a panel head that says what the panel is, counts what awaits in
`meta` and shows its keys in `end`, and a table that sizes, selects, copies
and hides columns by itself. Approve is an `sm` button cell, the row's
height: `primary` with its `a` key on the selected row, `default` on the other
rows that await approval, so the view keeps one primary. The awaiting state
is `pending`.

```tsx
<card
   key="lanes"
   icon="activity"
   head="Lanes"
   meta={awaiting > 0 ? `${awaiting} awaiting approval` : ''}
   end={
      <text>
         <span s="key">1</span>
         <span s="muted">–</span>
         <span s="key">5</span>
         <span s="muted"> select · </span>
         <span s="key">a</span>
         <span s="muted"> approve</span>
      </text>
   }
>
   <table
      key="t"
      selectable
      selected={m.lane}
      cols={[
         { id: 'lane', head: 'Lane', grow: 1, priority: 5 },
         { id: 'best', head: 'Our best', align: 'end', mono: true, priority: 4 },
         { id: 'trend', head: 'Trend', priority: 1 },
         { id: 'gap', head: 'Gap', align: 'end', mono: true, priority: 3 },
         { id: 'act', align: 'end', priority: 6 },
      ]}
      rows={lanes.map(lane => ({
         id: lane.id,
         cells: {
            lane: lane.awaiting ? { text: lane.name, dot: 'pending' } : lane.name,
            best: x3(lane.best),
            trend: { spark: { values: lane.series, tone: 'success' } },
            gap: [{ t: pct(lane.gap), s: lane.gap < 0.1 ? 'warning' : 'error' }],
            act: !lane.awaiting
               ? ''
               : lane.id === m.lane
                 ? { button: { text: 'Approve', act: 'approve', variant: 'primary', keys: ['a'] } }
                 : { button: { text: 'Approve', act: 'approve' } },
         },
      }))}
      onSelect={ev => selectLane(ev.item)}
      onAction={{ approve: ev => askApprove(ev.item) }}
   />
</card>
```

<figure class="tn-figure">
<img class="tn-light" loading="lazy" decoding="async" src="../figures/guides-design-before.light.png" srcset="../figures/guides-design-before.light.png 2x" alt="Before: a mono, hand-styled table with uneven padding, a pale selection, colored text and a cramped accent-filled Approve button in a cell">
<img class="tn-dark" loading="lazy" decoding="async" src="../figures/guides-design-before.dark.png" srcset="../figures/guides-design-before.dark.png 2x" alt="Before: a mono, hand-styled table with uneven padding, a pale selection, colored text and a cramped accent-filled Approve button in a cell">
<figcaption>Before: <code>html.table</code>, a stylesheet and mono everywhere.</figcaption>
</figure>

<figure class="tn-figure">
<img class="tn-light" loading="lazy" decoding="async" src="../figures/guides-design-after.light.png" srcset="../figures/guides-design-after.light.png 2x" alt="After: a Lanes panel with an activity icon, a muted awaiting count and key hints in its head, a sans table with mono numbers right-aligned and sparklines; the selected awaiting row has an accent bar and a small gradient Approve button with an A keycap, another awaiting row a plain small Approve button">
<img class="tn-dark" loading="lazy" decoding="async" src="../figures/guides-design-after.dark.png" srcset="../figures/guides-design-after.dark.png 2x" alt="After: a Lanes panel with an activity icon, a muted awaiting count and key hints in its head, a sans table with mono numbers right-aligned and sparklines; the selected awaiting row has an accent bar and a small gradient Approve button with an A keycap, another awaiting row a plain small Approve button">
<figcaption>After: the same data with kinds and props, in a sans surface.</figcaption>
</figure>

**Facts as a run of text.** A header line of `muted` labels and values
(`tokens 1.2M in / 340k out · cost ≈ $4.10`) packs numbers where the eye
can't find them. After: a head card with the identity facts (the arena URL,
uptime) in `meta`, the status facts (live or dry judge, connection) as badges
in `end`, and a `stats` well of at most four tiles opening its body, units and
the rest in `sub`.

**Mono everywhere.** The surface opened without `font`, so labels, heads and
prose read like terminal output. After: `font: "sans"`, and `mono: true` or
the `num` token on what is a machine string.

**Hand-made colors.** `.ok`, `.warn`, `.bad` and `.acc` classes over
`--sf-c-*` variables. After: the `success`, `warning`, `error` and `accent`
span tokens, or a `tone` on the node.

**Pointer on rows, arrow on buttons.** `cursor: pointer` on `tr.pick` only.
After: nothing; Tern shows the hand on everything clickable.

## Review checklist

Before you ship a view, check:

- [ ] An app opens with `font: "sans"`; ids, versions, paths, sizes and times
      are mono (`mono` column, `num`/`mono`/`path` tokens).
- [ ] No `html.table` holds data; no `html.button` outside a form; no
      stylesheet rebuilds a kind.
- [ ] No hex colors, no color classes of your own, no `cursor`.
- [ ] At most one `primary` button on screen: in a table, only the selected
      row's action (with its key); every other row's is `default`.
- [ ] Destructive actions ask in an error-toned confirm strip with a `danger`
      button; consequential ones in an accent-toned strip with a `primary`
      one; Cancel is `quiet` with `esc`, the confirm has `enter`, both in the
      strip's `end`.
- [ ] Buttons in rows and tables are `sm`; buttons in heads and bars are `md`.
- [ ] Every panel has a `head`, an `icon` where it helps, its counts in
      `meta`, and its controls, status badges and keys in `end`.
- [ ] A `stats` well opens the card it summarizes (the head card for the
      whole page), with four tiles at most.
- [ ] States take their tones: waiting `pending`, working `accent` (a second
      working state `info`), healthy `success`, degraded `warning`, failed
      `error`, idle `muted`.
- [ ] Durations in tables are text, re-rendered as they change.
- [ ] Numbers are right-aligned in their columns; long paths cut in the
      middle with the full value in `title`.
- [ ] Color appears only where it means a state, on a dot, a badge, a word.
- [ ] Loading, empty, error and success each look designed.
- [ ] Every action has a key, the key works, and `keys` or `kbd` shows it.
- [ ] Escape backs out one layer at a time (strip, filter, open detail; not
      the selection), and quits with `q` when nothing is left.
- [ ] Both light and dark themes read well; nothing is clipped at 80
      columns.
- [ ] Outside Tern, the program prints a plain-text fallback that reads well
      (`col`s of cards, or your own `fallback`).

## Related pages

- [Elements](../elements/index.md): every kind, prop and event.
- [Building Views](views.md) and [Blocks](blocks.md): views in plugins.
- [Surface Protocol](../protocol/index.md) and [SDKs](../protocol/sdks.md):
  views from programs.
- [Styling Views](../styles/index.md): when a prop isn't enough.
