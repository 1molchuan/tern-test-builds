# Tern SDKs

Libraries for programs that run in a terminal pane and speak the
[Tern Surface Protocol](../docs/sdk/src/protocol/index.md) (TSP): a CLI that
prints a table or asks a question, a progress view, a full-screen app, a
coding agent. The program describes its UI as a tree of nodes; Tern lays it
out, draws and animates it natively. Outside Tern the same program falls back
to plain text.

| Language | Path | Package | Import |
| --- | --- | --- | --- |
| Rust | [`rust/`](rust) | crate `tern-sdk` | `use tern_sdk::…` |
| Python | [`python/`](python) | `tern-sdk` | `import tern_sdk` |
| Go | [`go/`](go) | module `github.com/stencil-hq/tern` | `import "github.com/stencil-hq/tern"` |
| TypeScript | [`typescript/`](typescript) | `@stencil-hq/tern` | `import … from '@stencil-hq/tern'` |

The protocol book (`docs/sdk/src/protocol/*`, `docs/sdk/src/elements/*`) is
normative; this file is the contract the four SDKs share on top of it. The
[conformance corpus](conformance) pins the parts that must agree byte for
byte, and every SDK runs it in its test suite.

## What every SDK provides

Six layers, the same in every language, each usable without the ones above
it:

1. **Wire.** Constants, typed messages in both directions, the encoder
   (framing, chunking, blobs) and the decoder.
2. **Input.** A streaming input parser that splits TSP replies and events out
   of the pty's input and passes everything else through as key bytes, and a
   key decoder that turns those bytes into keys.
3. **Nodes.** Typed builders for every kind and every documented prop,
   styled spans, the props every node takes, and event handlers attached to
   nodes.
4. **Reconcile.** Views diffed into frame ops with derived ids, exactly as
   Tern's plugin worker does it.
5. **Session.** Detection and the `hello` handshake, raw mode, surfaces,
   credit-based flow control, blobs, event routing, recording and a clean
   exit.
6. **Helpers.** `print` (static output, kept in the scrollback), `ask` (one
   question, its answer returned) and a plain-text fallback renderer.

### 1. Wire

- Constants: protocol version `1`, default APC limit `65536`, default
  credits `2`, every kind (`col` … `el`, including `block` and `rows`), the
  text kinds (`text`, `md`, `code`, `ansi`, `math`, `editor`, `input`,
  `shimmer`, `el`), the program features (`edit`, `undo`, `send`) and the
  terminal features of the `hello` reply.
- Program → terminal messages: `q` (`hello`, `blobs`), `o`, `f` with all
  twelve ops (`add`, `set`, `text`, `splice`, `move`, `del`, `settle`,
  `focus`, `reveal`, `scroll`, `suspend`, `resume`), `b`, `t`, `s`, `x`.
- Terminal → program: `r` (`hello`, `blobs`, anything else kept raw) and `e`
  with a typed variant for every documented event (`ack`, `resize`, `theme`,
  `motion`, `visible`, `toggle`, `select`, `activate`, `action`, `change`,
  `focus`, `edit`, `undo`, `send`, `error`, `gone`) plus an unknown variant.
  Every decoded reply and event keeps its raw JSON object, and unknown fields
  never fail decoding.
- JSON is written compact. Absent optional fields are omitted, never written
  as `null`; `null` appears only where it means something (`before` of
  `add`/`move`, `focus` to none, a prop deleted by `set`).
- Chunking is Tern's own `tsp_chunks`: a body over the limit is cut into
  pieces of at most `limit` bytes; a cut point is *safe* when it is on a
  UTF-8 character boundary and the piece after it does not lead with a
  parameter-shaped segment (`[A-Za-z0-9_-]+=` then value bytes `0x21–0x7e`
  except `;`, ended by `;`). Each cut is the safe point nearest below
  `start + limit` (above `start`), else the nearest above it, else the end.
  The first chunk carries the message's parameters, then `c=<chunk id>`;
  every chunk but the last adds `m=1`; later chunks carry only `c` (and
  `m`). Chunk ids are a per-session base-36 counter.
- Blobs: `id` is the lowercase hex SHA-256 of the bytes, the body standard
  base64, parameters `id` then `mime`. Bodies over 16 MiB decoded are
  refused before sending.

### 2. Input

The input parser takes bytes as they arrive and yields, in order: key bytes
(passed through exactly), replies, events and DA1 answers.

- A TSP message is `ESC _ tsp;` or `ESC ] 877;tsp;` (Windows ConPTY), then
  `<verb>[;k=v]*;<body>`, ended by ST (`ESC \`) or BEL. Parameters are parsed
  by the same rule as above and ignored. `r` and `e` bodies that are JSON
  objects are delivered; malformed bodies and other verbs are dropped, never
  passed through.
- `ESC [ ? <digits and ;> c` is a DA1 answer, its own item.
- Any other byte, including other APC, OSC and CSI strings, passes through
  unchanged. Bytes inside a bracketed paste (`ESC [200~` … `ESC [201~`) pass
  through unexamined: pasted text can never forge an event.
- A prefix that can't be decided yet (a lone `ESC`, `ESC _ ts`, a partial
  CSI) is held until more bytes decide it or `flush()` releases it as keys.
  A TSP message already recognized is never flushed, nor is a bracketed
  paste in progress (a partial `ESC [201~` stays held); a TSP message that
  grows past 32 MiB is dropped. Sessions call `flush()` once 30 ms have
  passed without input.

The key decoder turns key bytes into keys named as in the plugin API
(`docs/sdk/src/reference/api-host.md#key`): `{name, text?, ctrl, alt,
shift, meta}`, a paste as `name: "paste"` with its text. It reads legacy
xterm input (control characters, `ESC` as Alt, CSI and SS3 cursor, tilde and
function keys with `;<mods>`), kitty `CSI <code>[;<mods>] u` keys, and
bracketed paste; unknown sequences are dropped, and so is a sequence still
incomplete at a flush. A lone `ESC` is Escape once flushed; a paste waits for
its end across flushes. Names follow Tern's own decoder
(`crates/plugins/src/block/input.rs`): kitty keypad keys type their
character, `0x08` is Ctrl+Backspace, `CSI 29~` is `menu`. Cases:
[`conformance/keys.json`](conformance/keys.json).

### 3. Nodes

- A node is a kind, props, children and handlers; it has no id until it is
  reconciled. Builders exist for every kind except `block` (Tern's own),
  with typed props for everything the element pages document, the common
  props (`key`, `role`, `tone`, `hidden`, `mark`, `actions`, `title`,
  `aria`, `href`, `grow`, `shrink`, `basis`, `min`, `max`), and text given
  as a string or as styled spans (`{t, s?, fx?, href?}`).
- `el` has one builder per allowed tag (`div`, `form`, `button`, `label`,
  `input`, `table`, …) with `class`, `attrs`, `text` and the control props.
- Where a kind gives a common prop name its own meaning (`tool`'s and
  `picker`'s `title`, `list`'s `max`, `picker`'s `actions`), the kind's
  typed prop replaces the common one, so setting it can't be silently lost.
  Statuses are typed per kind (`agent` has its own set). A table meter cell
  is `{meter: {…}}` on the wire.
- Enumerations (tones, statuses, spinner styles, icon names, …) are typed
  where the language can say so, with an escape hatch for values newer than
  the SDK. Any kind and any prop can also be set untyped.
- **Handlers.** A node can carry handlers instead of naming actions by hand:
  - click and double-click handlers set `actions.click` / `actions.dblclick`
    to `"click"` / `"dblclick"` (unless the node names that action itself);
  - menu handlers add their names to `actions.menu`;
  - a handler for any action name runs on `action` events with that `act`;
  - `toggle`, `select`, `activate`, `change`, `focus`, `edit`, `undo` and
    `send` handlers run on those events.
  An event is routed by its `sf` and `id` to the node with that id in the
  view last rendered (for a list's `select`/`activate`, `id` is the list).
  Handled events are consumed; every other event reaches the program's own
  loop. Rust maps handlers to messages of the program's type instead of
  closures.

### 4. Reconcile

`render(view)` takes `{main?, dock?, layer?}` and sends only the difference
from the last view sent. A node given for a region is that region's root,
which Tern draws only as its children (make it a container); a list of
nodes given for a region is wrapped in a `col`; a bare node or list given as
the whole view is `main`'s children. Tern's plugin worker uses
`tern_sdk::reconcile` directly; the shared conformance corpus pins its diff:

- Ids derive from the tree: a region root is its region's name; a child is
  `<parent id>.<key>`, where `key` is its `key` prop (a string, or an integer
  in decimal), else its index among its siblings. Two siblings with one id
  reject the whole view.
- Regions are added under the surface id in the order `main`, `dock`,
  `layer`, with `before: null`; a region left out is deleted; a region whose
  kind changes is deleted and added.
- The same id and kind: one `set` of the changed props (deep JSON equality;
  removed props `null`), then for text kinds a `text` op: `append` when the
  new text extends a non-empty old one, else `replace`; text removed is
  `set` to `null`.
- Children: deletions first, in old order; then from the last new child
  back, each new child is added, each re-kinded child deleted and added, and
  each kept child not on the longest run of rising old positions moved,
  every one placed before its next sibling (`null` when last); each kept
  child is diffed right after it is placed.

Cases: [`conformance/reconcile.json`](conformance/reconcile.json).

### 5. Session

- **Connect.** `connect({app, version?, features?, timeout? = 1 s})` returns
  a session, or reports that TSP isn't available (no exception for that
  case). It isn't when `TERN_TSP=0`, when stdin or stdout isn't a tty, inside
  tmux, screen or zellij (`TMUX`, `STY`, `ZELLIJ`), or when DA1 answers
  first or nothing answers in time. It switches the tty to raw mode *before*
  writing `hello` + `ESC [ c`, and restores it when it fails. `app`
  defaults to the executable's name.
- **Capabilities** from the reply (`kinds`, `features`, `apc`, `credits`,
  `cols`, `cell`, `dark`, `reduceMotion`, `hour12`), kept current by
  `resize`, `theme` and `motion` events. `hour12` (the user's 12-hour
  clock preference) is false on terminals that don't send it.
- **Modes.** Once connected the session enables bracketed paste
  (`ESC [?2004h`) and pushes the kitty keyboard flag 1 (`ESC [>1u`), and
  undoes both on close; each can be turned off.
- **Surfaces.** `open({id?, mode = inline|screen|flow, title?, role?,
  listen? = true, adopt?})` sends `o`, ids defaulting to `s1`, `s2`, … per
  session. A surface has `render(view)`, `stylesheet(name, css | null)`,
  `palette({dark?, light?, name?})`, the view ops `focus`, `reveal`,
  `scroll`, `settle`, `suspend`, `resume`, raw `send(ops)` as an escape
  hatch, and `close({keep = true})`. A `gone` for the surface marks it
  closed. `adopt` of a surface this session closed keeps its state: the
  last view sent minus `dock` and `layer` (close dropped them) and its frame
  sequence, so the next render diffs against what Tern still shows.
  Adopting an id the session never had starts empty, and its first frame
  deletes `main` before adding it.
- **Flow control.** Frames number from 1 per surface. At most `credits`
  frames are unacknowledged; an `ack` covers every frame up to its `s`. A
  `render` while blocked only stores the view; queued view ops and raw ops
  wait too. When credit returns, one frame carries the reconciled
  difference from the last view sent, then the queued ops. A frame with no
  ops is never sent. `listen: false` surfaces get no acks and send at once.
  `close` sends whatever is pending as one last frame, credit or not, before
  `x`, so a kept surface shows its final state. The SDK keeps waiting for
  acks indefinitely (a detached session acks on attach). A frame's state
  (the view counted as sent, the sequence, the queue) is committed only once
  its write succeeds, and a failed write is reported to the caller, never
  swallowed.
- **Blobs.** `blob(bytes, mime?) → id` sends each blob once per session;
  `blobs(ids) → have` asks which Tern still holds.
- **Input loop.** The program reads keys and unhandled events from the
  session in its language's idiom; resizes, theme and motion changes, errors
  and `gone` arrive as events. Ctrl+C is a key in raw mode, not a signal.
- **Recording.** With `TERN_TSP_RECORD=<file>`, every logical message in
  both directions is appended as a JSONL line
  `{"t":ms,"dir":"out"|"in","verb":"f","params":{…},"body":{…}}`, which
  Tern's `surface-play` scenario command replays.
- **Close.** Closes open surfaces (as each says, `keep` by default), undoes
  the modes, drains input for 50 ms so late replies never reach the shell,
  and restores the tty. It also runs on the language's normal exit paths
  (`Drop`, `defer`, context managers, `using`, process exit and signals
  where the runtime allows).

### 6. Helpers

- `print(view, {css?, fallback?})` (`show` in Python, where `print` is a
  builtin) shows a static view that stays in the scrollback, like command
  output: a `flow` surface opened with `listen: false`, its sheet, one
  frame, `x` with `keep`. Without TSP (or
  when stdout is not a tty) it writes the plain-text rendering, or
  `fallback` when given.
- `ask(view, {css?, submit? = "submit"})` shows a form in a `flow` surface
  and returns the first `action` whose `act` is `submit` as
  `{id, act, values}`, or nothing when the user presses Escape, Ctrl+C or
  Ctrl+D. The form stays in the scrollback. Handlers on its nodes run while
  it waits; a submit action is still returned after its handler runs.
  Without TSP it reports that it can't ask, so the program asks its own
  way.
- `plain(view, cols?)` renders a view as readable plain text without
  escapes: text kinds as their text, rows joined on one line, cards and
  sections as a head line over an indented body, tables and `kv` as aligned
  columns, lists as bullets, progress and meters as `[####----] 50%`,
  motion kinds as their label, `el` as its text with block tags on lines of
  their own. It is for fallback output, not a copy of Tern's layout.

## Examples

Each SDK ships the same four examples under `examples/`:

| Example | Shows |
| --- | --- |
| `table` | `print`: the current directory as a table with sizes right-aligned by a stylesheet; plain text outside Tern |
| `ask` | `ask`: the "Which size?" form from the protocol book; prints the answer |
| `progress` | A `flow` surface: a running card with a spinner and an elapsed timer, log lines streamed into it, a progress bar, then done |
| `chat` | An `inline` surface: a transcript in `main`, an `editor` in `dock` that the program edits from keys, Enter to send, Escape to quit |

## Environment

| Variable | Effect |
| --- | --- |
| `TERN_TSP=0` | Never speak TSP (fall back as outside Tern) |
| `TERN_TSP_RECORD=<file>` | Record every TSP message as JSONL |
| `TMUX`, `STY`, `ZELLIJ` | Inside a multiplexer: never probe |

## Testing

| SDK | Command |
| --- | --- |
| Rust | `just test-pkg tern-sdk` |
| Python | `cd sdk/python && uv run pytest` |
| Go | `cd sdk/go && go test ./...` |
| TypeScript | `cd sdk/typescript && bun test` |
| All four | `just sdk-test` |
