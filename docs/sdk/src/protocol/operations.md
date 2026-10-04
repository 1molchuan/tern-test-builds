# Flow Control, Persistence and Security

## Flow control

- **Credits.** Keep at most `credits` frames (2 unless the `hello` reply says
  otherwise) unacknowledged. While you wait for an `ack`, keep reconciling into
  a pending list of ops, collapsing `set`s on the same id and merging `text`
  appends, and send one frame when the `ack` arrives. A fast window sees every
  frame; a slow one, a busy daemon or ssh latency sees fewer, larger frames,
  and the pty never floods. Credits replace render timers and update
  coalescing. A surface opened with `listen:false` gets no acks, so it sends
  without credits.
- **Streaming.** Stream text as `text append` ops on an `md`, `ansi` or other
  text node: the bytes on the wire are only the new ones, and Tern re-parses
  from the start of the last open block.
- **Settling.** Keep a node's *id* as long as you may want to change the
  node, but not its full description. After `settle`, stop diffing that
  subtree and drop its cached description; send a later change as targeted
  ops by id (`set`, `text replace`, or `del` and `add` of a rebuilt subtree).
  Your memory is then proportional to the live part of the document, not to
  its history.
- **Ages.** Durations travel as ages, so there is no clock to keep in step
  ([Time and animation](documents.md#time-and-animation)).

## Retention

A surface's anchor is one grid row, so the scrollback's length alone can't
bound it. Tern gives each pane a surface budget (64 MiB of document and layout
state by default). Past it, the oldest *settled* top-level children of `main`
go first; each is reported with `gone`, and a later op on it is rejected.
Closed surfaces go whole when their anchor row leaves the scrollback, or
oldest first when the budget is exceeded.

Applying a frame costs Tern time in proportion to its ops, layout is
incremental per changed subtree, and long `list`, `ansi`, `code` and `main`
content is virtualized: an op on a block 10 000 blocks up the scrollback
applies without laying out anything between it and the viewport.

## Persistence

- The pane's screen owns the surface documents. In a Tern session, the
  session daemon's screen holds them and every attached window receives the
  same bytes, so documents survive a window restart the way grid content
  does.
- A snapshot (a window attaching, a pane restored after a crash) replays, after
  the grid, each surface as a synthetic `o` (with its mode and `listen`), its
  palette (`t`) and stylesheets (`s`), and one frame adding the whole document,
  followed by `settle`s for settled subtrees. `elapsed` ages are rewritten to
  the snapshot time. The replay goes through the normal parser.
- Blobs are kept on disk by their SHA-256, so a restored screen shows its
  images without your program resending them, over ssh too.
- On detach and re-attach, a live surface carries on: your program keeps
  writing frames into the pty and the new window draws the current document.
- View-only state (folds, control flips, scroll positions) is the window's and
  isn't in a snapshot. Mirror what matters into your props.

## Debugging

- **Recording.** Log every TSP message you write and read, with a timestamp,
  as JSONL lines `{"t":ms,"dir":"out"|"in","verb":"f","params":{…},"body":{…}}`
  (omp writes this with `PI_TUI_TSP_RECORD=<file>`).
- **Replaying.** Tern's scenario command
  `surface-play "<file.jsonl>" [from <frame>] [until <frame>] [paced [<times>]]`
  feeds a recording's `out` messages into a headless pane, at once or at its
  recorded pace. A hand-written `{"dir":"out","verb":"osc","body":"2;Title"}`
  line plays as a plain OSC and a `pty` line's body is printed as it is, so a
  recording can include the output around its surfaces. The first play
  restarts the pane as a stand-in program that reads and ignores Tern's
  answers. See [Debugging](../guides/debugging.md) for running scenarios and
  the control socket.
- **Inspecting.** The control socket's `tree` command lists a surface's
  elements (`tree "[data-surface='omp.session']"`), and `css` lists the
  installed sheets, yours included as `tsp:<scope>:<name>`.
- **Conformance.** The Tern repository's `crates/term/tests/fixtures/tsp/*.json`
  hold frames with the document expected after applying them, rejected ops and
  chunking included: test an encoder against them.

## Security and limits

- No scripts and no raw HTML. `el` builds elements from a fixed tag list with
  an attribute allowlist ([HTML Elements](../elements/el.md)); Markdown is
  drawn without raw HTML.
- Program CSS only reaches inside its own surface, and it can't load anything
  (`url()`), escape the pane (`position: fixed`) or bring fonts
  ([Stylesheets](theme.md#stylesheets)). Spans and props take tokens, never
  raw colors.
- Links behave like OSC 8 hyperlinks: shown on hover, opened only on an
  explicit gesture. `file://` links are limited to paths; nothing runs a
  command.
- Events carry only ids the program created, plus values the user chose. Tern
  never sends typed text through events, except a `send` the user or Carly
  asked for; keys stay key input.

| Limit | Value |
| --- | --- |
| One blob | 16 MiB |
| Blobs kept per screen | 256 MiB, least recently used and unreferenced first |
| Nodes per surface | 200 000 (further `add`s are rejected with `error`) |
| Depth | 64 levels |
| Stylesheets per surface | 256 KiB |
| One message | 262 144 bytes per APC string; 24 MiB joined from chunks |
| Surface state per pane | 64 MiB by default ([Retention](#retention)) |
