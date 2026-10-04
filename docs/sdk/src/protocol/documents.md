# Documents and Frames

A surface's content is a document: a tree of nodes the program builds and
changes with frames of ops.

## The document

A node is `{"id": string, "k": kind, "p": props, "c": [children]}`.

- Ids are yours, unique within the surface, and short (omp uses a base-36
  counter). Keep a component's id stable for its lifetime, so Tern keeps its
  elements, highlighting and folding across updates.
- Props are the kind's own plus the props every node takes. The kinds and
  their props are in [Elements](../elements/index.md).
- Text lives in props (`text`, `spans`). Text kinds (`text`, `md`, `code`,
  `ansi`, `math`, `editor`, `input`, `shimmer`, `el`) keep their primary text
  in `text`, which the `text` and `splice` ops address. Nothing inherits font
  metrics from the program.

The root is the surface itself (its id is the surface's `id`); its children
are the [regions](surfaces.md#regions) `main`, `dock` and `layer`.

## Frames

A frame is `{"sf": surface, "s": seq, "ops": [op…]}`, applied atomically: Tern
draws the document only between frames, so a frame replaces synchronized
output for surfaces. `s` increases with each frame of a surface, and Tern
acknowledges what it drew with `ack` events ([Flow control](operations.md#flow-control)).

## Frame ops

| Op | Shape | Effect |
| --- | --- | --- |
| `add` | `["add", id, parent, before\|null, node]` | Insert `node` (a whole subtree) under `parent`, before sibling `before` or last. |
| `set` | `["set", id, props]` | Merge props shallowly. A `null` value deletes a prop. |
| `text` | `["text", id, "append"\|"replace", string]` | Update a text kind's primary text. `append` is the streaming path: Tern re-parses only the tail. |
| `splice` | `["splice", id, at, del, string]` | Replace `del` UTF-16 code units at `at` in the primary text (editor edits, large pastes). |
| `move` | `["move", id, parent, before\|null]` | Reparent or reorder. |
| `del` | `["del", id]` | Remove a subtree. |
| `settle` | `["settle", id]` | A hint that the subtree is unlikely to change soon. Tern may flatten it and free its view state. Any later op on it, at any depth, brings it back; `settle` never restricts what you may do. |
| `focus` | `["focus", id\|null]` | The `editor` or `input` that owns the caret and IME, or none ([Input and Events](input.md#keys)). |
| `reveal` | `["reveal", id, "start"\|"end"\|"nearest"]` | Scroll a node into view (a selected list item, a search hit). A node in `main` scrolls the pane (a screen surface's own `main`); one in `dock` or `layer` scrolls only the containers it sits in. `start` honors the scroller's `scroll-padding`. Only a frame's last `reveal` applies. |
| `scroll` | `["scroll", id, "line-up"\|"line-down"\|"page-up"\|"page-down"\|"start"\|"end"]` | Keyboard scrolling you forward (PgUp, PgDn and End reach the program): moves the nearest scroll container at or above the node (an `ansi` block with `max.h`, a `list`, a picker pane, a screen surface's `main`) by a line, a viewport less a line, or to an end. Scrolling a following `ansi` away from its tail stops the follow; `end` resumes it. An inline surface's `main` scrolls with the pane and ignores it. Feature `scroll`. |
| `suspend`, `resume` | `["suspend"]`, `["resume"]` | Hand the pane back to the grid and take it again ([Surfaces](surfaces.md#open-and-close)). |

Ops address nodes by id alone, so changing a node deep in the scrollback costs
the same as changing one on screen: `["set","t9",{"collapsed":false}]`
unfolds a card wherever it is.

Tern applies a frame op by op. An op that names an unknown id, adds a kind
outside the vocabulary, or breaks a limit is rejected alone, with an event
`{"ev":"error","sf":…,"s":…,"op":i,"msg":…}` naming its index; the rest of the
frame applies.

## What Tern decides

- **Spacing.** The gap between blocks in `main` and between the parts inside
  one is Tern's rhythm. Don't send blank `text` or `spacer` nodes for it.
- **User settings.** Some looks are the user's, not props: how Markdown
  headings look (annotated at body size, or sized by level), how diffs whose
  `mode` is absent or `auto` lay out (inline or split), whether runs of tool
  calls fold under one head, and the chat style of a transcript (Reader,
  Spine or Console). All of them switch live.
- **Fallback.** A kind the terminal doesn't list in its `hello` reply can be
  sent as `rows`: pre-rendered ANSI lines at the announced `cols`
  ([Text and Code](../elements/text.md#rows)). It exists for migrating a
  renderer component by component.

## Time and animation

- You never send per-frame updates. Motion kinds (`spinner`, `shimmer`,
  `elapsed`, `rate`) and span effects (`fx`) are clocked by Tern at the
  display's refresh rate and pause when the pane is hidden.
- **Ages, not times.** Durations travel as ages: `elapsed.age` is the
  milliseconds already elapsed when you wrote the frame, and Tern stores
  `start = receive time − age`. There is no clock to sync, and replaying a
  snapshot stays right because Tern rewrites ages when it takes the snapshot.
- **Reduce Motion** (the system's setting or Tern's) turns motion into still
  equivalents: a still spinner with its label, no shimmer, timers that still
  tick. The `hello` reply's `reduceMotion` and `motion` events tell you, so you
  can drop motion-only nodes. Per-kind details are in
  [Progress and Motion](../elements/motion.md).
