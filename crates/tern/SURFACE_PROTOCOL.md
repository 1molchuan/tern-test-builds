# Tern Surface Protocol (TSP)

**Status:** design, v1 draft. **Scope:** omp (`/work/pi`) running in Tern (`crates/tern`), and in any other app built on `stencil-term` + `stencil-termview`.

TSP lets a terminal program describe its UI as a tree of semantic components. The terminal lays that tree out, draws it and animates it natively. A program that speaks TSP stops painting cells: no box-drawing glyphs, no background-filled padding, no wrap or truncation math, no spinner or shimmer timers, and no resize replay. It sends *what* is on screen, such as "a bash tool card, pending, whose output is these ANSI bytes, collapsed to 10 lines", and Tern decides *how* it looks.

## 1. Decisions

| Question | Decision | Why |
| --- | --- | --- |
| At what level does omp describe its UI? | **A vocabulary of generic components** (card, text spans, markdown, code, diff, ANSI output, list, editor, status bar, spinner, …), **plus `el`**: a fixed subset of HTML elements that the program styles with its own stylesheets, which only reach inside its surface (§8.9, §10.1). Every node can carry a `role` (`omp.tool.bash`) that styling can target. | omp's agent-event model (`AgentSessionEvent`/`SessionEntry`, what collab-web renders) would force Tern to re-implement ~50 tool renderers, ~90 overlays and the status line, and to track every omp release. A component vocabulary keeps omp the authority on *what* to show while Tern owns *how*, and it works for any TUI, not only omp. Software whose UI fits no component (a form, a bespoke widget) builds it from `el` instead of painting `rows`. |
| Transport | **In-band APC on the pty** (`ESC _ tsp;… ESC \`; into a Windows ConPTY, OSC 877, §2.1.1). | Works over ssh. It stays ordered with every other byte the program writes. The Tern daemon (`crates/tern/src/daemon`) already tees raw pty bytes and snapshots the screen, so surfaces persist and re-attach with no second channel. omp already has an APC protocol with the same shape (the Glyph Protocol, `packages/tui/src/glyph-protocol.ts`, `ESC _ 25a1;…`). |
| Encoding | **UTF-8 JSON** in the APC body; base64 only for binary blobs. | JSON escapes every control character (`\u001b`, `\u0007`), so a body can never contain ESC or BEL. `stencil-term` treats 8-bit `0x9C` inside a string as payload, not a terminator (`crates/term/src/parser.rs` test `osc_terminators`), so raw UTF-8 is safe. JSON is also debuggable and native to omp. |
| Who owns layout? | **Tern.** The program never measures text and never learns the width in cells, except for the fallback node (§8.12). | This is the whole point. |
| Who owns animation? | **Tern.** Nodes declare motion (`spinner`, `shimmer`, `elapsed`); Tern runs the clock and honors Reduce Motion. | omp's frame timers (`Loader` at 30 fps, `shimmer.ts`, the thinking starburst) disappear, and so does their render traffic. |
| Who owns state and input? | **The program.** Keys still reach omp as pty input (kitty keyboard protocol). The editor, vim mode, kill ring, autocomplete and selection lists stay omp's state machines, rendered by Tern from state omp sends. Pointer actions come back as structured events. | omp's input logic is large and correct. Moving it would fork behavior and add nothing the user sees. |
| Can content that scrolled out of view still change? | **Yes. Every node stays addressable by id for the surface's lifetime, wherever it sits: viewport, scrollback, or collapsed.** The protocol has no "final" rows. `settle` is a performance hint the next op on the node undoes. Grid rows (non-surface bytes) keep normal terminal semantics. | A description can be updated in place. Examples: a tool card finishing long after it scrolled away, `Ctrl+O` expanding every tool in the whole transcript, rewind/branch replacing past entries, late diagnostics attaching to an old edit, reactions on an old message, and theme or width changes relaying out history. None of these is possible with ANSI rows. |
| Who owns view-only state? | **Tern**, for things like collapse, hover, scroll position and a click on an `el` checkbox or radio. It notifies the program so omp can mirror the state (e.g. `Ctrl+O` "expand all"), and every event from inside an `el` form carries the form's values (§11.3). | Local toggles need no round-trip, and reading a form needs no query. |
| Theme | **The program's theme wins by default.** omp sends its palette (every theme token, dark and light variants) with the surface before the first frame. Tern colors that surface's tokens, tones and card tints from it. A user setting switches back to Tern's own theme (§10). | omp users chose their omp theme. A native surface that ignored it would look like a different app. Tern's theme still owns the window chrome around the pane. |
| Fallback | Negotiated per kind. A kind Tern doesn't list falls back to pre-rendered ANSI rows inside the surface (`rows`, §8.12). A terminal without TSP gets today's ANSI renderer, unchanged. | Lets omp migrate component by component. The default omp screens must end with zero `rows` nodes (tracked by a debug counter, §15). |
| Programs that aren't full-screen | **A `flow` surface** (§4.1): it sits in the command's output like printed text, never owns the pane, and stays in scrollback after the program exits. `listen:false` lets a program that never reads its input print one. | A CLI that prints a table or asks one question must not blank the pane like a full-screen app, and its output must survive the next prompt like any other output. |

```mermaid
flowchart LR
  subgraph omp["omp (/work/pi)"]
    C[Components<br/>describe → Node] --> R[native/reconcile.ts<br/>diff → ops]
    R --> E[native/backend.ts<br/>frames, credits, blobs]
    I[StdinBuffer] -->|tsp;e events| E
    I -->|keys| F[focused component]
  end
  E -->|"APC tsp;f frames (pty out)"| D
  subgraph tern["Tern"]
    D[daemon: stencil-term Screen<br/>parses APC → Surface doc<br/>snapshot/attach] -->|raw bytes tee| S[window: Screen + Surface doc]
    S --> V[stencil-surface<br/>doc → stencil-ui DOM + CSS]
    V --> T[termview segments<br/>grid rows ⇄ surface blocks]
    T -->|"APC tsp;e events (pty in)"| D
  end
```

## 2. Transport

### 2.1 Framing

```
ESC _ tsp ; <verb> [; <key>=<value>]* ; <body> ESC \
```

- `verb` is one letter (table below). `key=value` parameters are ASCII and never contain `;`. `body` is UTF-8 JSON, or base64 for `b`.
- Only 7-bit `ESC \` terminates. Senders never emit BEL-terminated TSP.
- **Chunking.** A body larger than the negotiated `apc` limit (default 65 536 bytes; `stencil-term` abandons strings over `MAX_ESCAPE_CODE_LENGTH` = 262 144, `parser.rs:44`) is split across messages with the same verb. Parameters are `c=<chunk-id>`, a program-chosen token, and `m=1` on every chunk except the last. The receiver joins the bodies byte-wise before parsing. A chunk sequence interrupted by any other TSP message with the same `c`, by RIS, or by 1 s of inactivity is dropped, and the program receives an `error` event.
- Unknown verbs and unknown JSON fields are ignored in both directions. New fields are optional forever; incompatible changes bump the protocol version (§3).

| Verb | Direction | Meaning |
| --- | --- | --- |
| `q` | program → terminal | query (hello, blob presence) |
| `o` | program → terminal | open a surface |
| `f` | program → terminal | frame: an atomic batch of document ops |
| `b` | program → terminal | blob chunk (base64) |
| `t` | program → terminal | program palette (optional, §10) |
| `s` | program → terminal | stylesheet (optional, §10.1) |
| `x` | program → terminal | close a surface |
| `r` | terminal → program | reply to `q` |
| `e` | terminal → program | event (ack, pointer, toggle, resize, error, …) |

Terminal → program messages travel on the pty's *input* side, like DA or OSC 11 replies. omp's `StdinBuffer` already reassembles APC strings up to 16 MiB (`packages/tui/src/stdin-buffer.ts:60`) before they reach key handling.

#### 2.1.1 Windows: OSC 877 on a ConPTY's input

On Windows the pty is a ConPTY, whose host (`OpenConsole.exe`/conhost) sits between Tern and the program in both directions.

- **Terminal → program.** ConPTY's VT input parser discards SOS, PM and APC strings (microsoft/terminal `src/terminal/parser/stateMachine.cpp`, `StateMachine::_EventSosPmApcString`), so `ESC _ tsp;…` input never reaches the program. It passes every OSC string through raw (`InputStateMachineEngine::ActionOscDispatch` returns false and the string is flushed with `WriteStringRaw`). Tern therefore writes terminal → program messages into a ConPTY as

  ```
  ESC ] 877 ; tsp ; <verb> [; <key>=<value>]* ; <body> ESC \
  ```

  with the body byte-identical except for U+0080–U+009F: the parser takes C1 controls inside the string and U+009C would end it, so those code points (only ever inside a JSON string) travel as their JSON escapes `\u0080`…`\u009f`. `stencil-term` rewrites the stream in the ConPTY's input writer (`crates/term/src/pty/conpty_input.rs`), so screen replies, events and daemon-forwarded input are all covered and everything else is untouched. omp accepts both framings (and a BEL-terminated OSC 877) and hands the message on in APC form. 877 is only ever terminal → program; Tern never parses it in program output. Terminals on macOS and Linux keep APC.
- **Program → terminal.** Messages stay APC. The inbox conhost of Windows re-renders the program's output and drops APC, so TSP needs the ConPTY that Tern bundles (`conpty.dll` and `OpenConsole.exe` from NuGet `Microsoft.Windows.Console.ConPTY`, installed next to `tern.exe`, which `portable-pty` loads in preference to the system one). That host writes the program's VT output to the terminal verbatim (`src/host/_stream.cpp`, `WriteCharsVT`) and leaves queries such as DA1 to the terminal, so the hello and its DA1 sentinel (§3) reach Tern in order and are answered in order. Without it, omp's hello goes unanswered, DA1 resolves the probe to no support and omp renders rows.

### 2.2 Example

A frame that appends streamed markdown and marks a tool card done:

```
ESC _ tsp;f;{"sf":"s1","s":812,"ops":[["text","a41","append"," and then the parser"],["set","t9",{"tone":"success","status":"done","took":1840}]]} ESC \
```

## 3. Handshake and capability negotiation

1. **Detection.** omp writes the hello query followed by a DA1 sentinel. This is the pattern `ProcessTerminal` already uses for the kitty keyboard, OSC 11 and Glyph Protocol probes (`packages/tui/src/terminal.ts` DA1 sentinel owners).

   ```
   ESC _ tsp;q;{"q":"hello","v":[1],"app":"omp","features":["edit","undo","send"],"ver":"14.2.0"} ESC \   ESC [ c
   ```

   `features` names what the program handles beyond v1: `edit`, it applies `edit` events (§11.3), so the terminal may keep a native selection in its editors (§8.5); `undo`, it applies `undo` events, so the terminal may take the undo key in them; `send`, it atomically submits supplied text through a composer's normal submission path (§11.3). `send` advertises capability, not startup readiness: the addressed `editor`/`input` must also report `sendable:true` (§8.5). A snapshot's replayed hello keeps the features.

   A terminal that answers DA1 without a `tsp;r` reply first doesn't support TSP. omp keeps its ANSI renderer.

   `app` names the program. While any of its surfaces is open, Tern shows that program as the pane's (the Deck icon on its tab and in the ⌘K palette), even in a window that attached after the command started and never saw its command line. A screen snapshot replays the hello first, so the name survives (§14).

   **Optimistic start.** When the environment names Tern (`TERM_PROGRAM=tern`, item 3), outside a multiplexer and without `PI_TUI_NATIVE=0`, omp doesn't wait for the reply: its very first frame is `o` + `f`, sent on assumed v1 capabilities (every kind, the default `apc` and `credits`, `cols` from the terminal size, `dark` from what omp already detected, `reduceMotion` false). It takes raw input at once so the query goes out alongside the first frame and Tern's events aren't echoed by a cooked tty. The handshake still decides: the reply's `kinds`, `apc`, `credits`, `cell` and appearance replace the assumptions when it arrives (components re-describe, so missing kinds fall back); a DA1 answer without a reply, or no reply within 1 s of responsive event loop, closes the surface (`x`, `keep:false`) and repaints with the ANSI renderer, logging why. Without the variable (ssh, other terminals), omp paints ANSI until the reply switches it.
2. **Reply.**

   ```json
   {"r":"hello","v":1,"term":"tern","ver":"0.1.0",
    "kinds":["col","row","card","text","md","code","diff","ansi","spinner","shimmer","elapsed","progress","list","item","table","tree","kv","tabs","editor","input","status","seg","overlay","toast","badge","kbd","icon","image","math","rule","rows","el"],
    "features":["blobs","settle","adopt","dock","program-palette","reduce-motion","aside","scroll","styles","flow"],
    "apc":65536,"credits":2,
    "cols":120,"cell":{"w":8,"h":17},"dark":true,"reduceMotion":false}
   ```

   `kinds` drives per-kind fallback. `features` names behavior a kind alone doesn't imply (`aside`: §4.3; `scroll`: the `scroll` op, §5.1; `styles`: the `s` verb, §10.1; `flow`: flow surfaces and `listen`, §4.1). `cols` and `cell` exist only so `rows` fallback and ANSI-width decisions can be made (§8.12). `credits` sets flow control (§12).
3. **Environment hints.** Tern sets `TERM_PROGRAM=tern` and `TERM_PROGRAM_VERSION` in `child_env` (`crates/term/src/pty.rs`, from `Config::term_program`) for every pane: in-window, in the session daemon, and in a daemon reached through `tern remote serve`, which all spawn with `profile::config`. omp has `tern` in `TerminalId` (`packages/tui/src/terminal-capabilities.ts`) for capability flags, and the variable enables the optimistic start (item 1). The **handshake is authoritative**: the environment doesn't survive ssh, the query does.
4. **Opt-outs.** omp: `PI_TUI_NATIVE=0` (and `=1` to force the probe on an unknown terminal). Tern: a "Native program surfaces" setting; when off, Tern never answers `hello`. Inside tmux, screen or zellij (`classifyTerminalMultiplexer`), omp doesn't probe, because they swallow APC.

## 4. Surfaces

A **surface** is a program-owned document shown in a pane. A pane can hold any number of *closed* surfaces in its scrollback, but at most one *live* surface of each mode (inline, screen, flow) per screen buffer.

Everything in a live surface is editable at any time, including parts that scrolled up into history. Scrollback is part of the document, not a sealed record of past rows.

### 4.1 Open, close, suspend

```json
// tsp;o
{"id":"s1","mode":"inline","title":"omp","role":"omp.session"}
```

- `mode:"inline"` anchors the surface at the cursor row in the main screen. It flows with scrollback, which is how omp runs today. `mode:"screen"` fills the pane like the alternate screen and is used for omp's full-screen apps (`src/apps/*`, full-screen overlays). It is discarded on close whatever `keep` says, never kept.
- `mode:"flow"` (feature `flow`) is for programs that aren't full-screen: a CLI that prints a table, asks one question or shows progress, then exits. It anchors at the cursor row of the main screen like `inline` (an error on the alternate screen), but it never owns the pane (**Clean pane** doesn't apply): the shell's rows above it and the output below it stay, and it spans the pane like the rows do, without the transcript's chat style. It is command output: closing it (`x` with `keep:true`, the program exiting) keeps it in place, and so does the next prompt (closing it first if the program left it open), like the terminal's command-lens blocks, until its anchor row leaves the scrollback. While open it is a live surface like an inline one: frames, events, `dock` and `layer`.
- `listen:false` (any mode; default `true`) says the program never reads its input. Tern then sends nothing about the surface (§11.3 **Only to a listening program**): no acks (the program sends frames without waiting for credits), no events, no errors, and its controls don't flip. A program that prints a static view this way needs no raw mode and leaves nothing in the input queue for the shell:

  ```
  ESC _ tsp;o;{"id":"ls","mode":"flow","listen":false} ESC \
  ESC _ tsp;s;{"sf":"ls","name":"main","css":".size{text-align:right}"} ESC \
  ESC _ tsp;f;{"sf":"ls","s":1,"ops":[["add","main","ls",null,{"id":"main","k":"col","c":[…]}]]} ESC \
  ESC _ tsp;x;{"id":"ls","keep":true} ESC \
  ```
- **Role.** `o`'s `role` names the surface and is exposed on its three region elements as `[data-surface]`, so sheets style a screen by what it is: omp's session is `omp.session`, and its esc-esc rewind page is a screen surface with role `omp.rewind` (the replayed transcript, which the chat styles keep on their transcript measure instead of spanning the pane like other screens).
- **Screen over inline.** A program that doesn't use the alternate screen (omp in native mode) shows a full-screen view by opening a screen surface while its inline surface is live. The screen surface *covers* the pane: the grid rows and the inline surface's `main`, `dock` and overlays are hidden, and pointer input, the caret and view events (`resize`, `visible`) go to the screen surface. It never closes or changes the inline surface. The inline document, `dock`, `layer`, focus and frame sequence stay as they were, and frames addressed to the inline surface are still applied (the program usually sends none while covered). When the screen surface closes, the inline surface shows again exactly as it was and takes the caret and events back. Nothing has to be resent.
- **Replacement.** A buffer holds at most one live surface of each mode. A new `o` replaces the buffer's live surface of the same mode: an inline or flow one is closed as if `keep:true`, a screen one is discarded. A new inline `o` (a program starting its session) also discards any screen surface still covering the buffer. A screen `o` never touches the inline surface, and neither touches a flow surface.
- `x` with `{"id":"s1","keep":true}` closes the surface: the live-only regions (§4.3 `dock`, overlays, focus) are removed and the `main` document stays in scrollback until the shell's next prompt (**Back at the prompt**; a flow surface stays past it). `keep:false` removes it.
- **Adopt.** `o` with `{"id":"s1","adopt":true}` reopens a closed surface that is still in this pane's scrollback: the same document, fully editable again, with a fresh `dock`. omp adopts after a stop/start cycle (external editor) so the transcript continues in place instead of printing a second copy. If the id isn't in the pane (evicted, or another pane), the reply event is `{"ev":"gone","ids":["s1"]}` and the program opens a new surface.
- `["suspend"]` / `["resume"]` frame ops hand the pane back to the grid temporarily, for example for `!`-interactive bash or an external `$EDITOR`. A suspended surface keeps its place and stops receiving pointer focus. Grid output then appears below it.
- **Crash safety.** Every live surface of the pane is closed automatically on RIS (`ESC c`) and when the pane's process exits: inline and flow ones as if `keep:true` (a dead pane stays to be read), screen ones discarded. The program is then known to be gone, and the terminal sends nothing more until something asks (`q`) or opens a surface (`o`) (§11.3).
- **Back at the prompt.** OSC 133;A (the shell printed a prompt, so the program is gone) discards every program surface of the pane, including the ones the program already closed with `keep:true` (flow surfaces stay, closed, and so do the terminal's own `mode:"block"` command-lens surfaces: they are command output): like leaving the alternate screen, quitting omp takes its transcript off the pane and the shell's rows show as they were, plus the anchor row left blank. `keep:true` therefore only lasts while the program still owns the pane without a prompt in between (an external editor, a stop/start cycle). After a job-control suspend (`^Z`, `fg`) the `adopt` hears `gone` and the program opens a fresh surface. The "no answers" rule of crash safety applies here too.
- **Leaving.** A program closes its surfaces (`x`) *before* it stops reading input, then drains its input briefly, so replies and events already in flight never reach the next reader of the pty. That reader is usually the shell, which takes them as typed text: zsh reads `ESC _` as insert-last-word and types the previous command's last word, then the event's JSON. A program never prints or echoes TSP input it receives.
- **Clean pane.** A live inline surface owns the pane like the alternate screen: the shell's rows, the command that started the program, the scrollback and older closed surfaces are not drawn, and nothing scrolls above the surface's first row (`Screen::owning_anchor`). They come back when the surface closes or suspends.
- **Title.** The tab and pane header show the title the program sets (OSC 0/2). When a command opens its first surface, Tern drops the title the shell gave it (zsh's preexec title is the command line), so the `o` `title` names the pane until the program sets its own; omp therefore writes its title only after the `o`. Later surfaces of the same command (an adopt after a stop/start cycle) leave the program's title alone (`Session::poll`, `Pane::surfaced`).
- **Stray output.** Bytes that aren't TSP while a surface is live (a plugin's `console.log`, stderr) go to the grid as usual, but stay hidden with the rest of the grid while the surface owns the pane. They show again once it closes or suspends.
- **Alternate screen.** A program that switches to the alternate screen (e.g. `vim` launched by omp) covers the pane as usual. Inline surfaces belong to the main screen and come back when it ends.

### 4.2 Anchoring in the grid

The screen gains one per-row field: `Line.surface: Option<SurfaceId>` (`crates/term/src/cell.rs:415`, today `{cells, wrapped, prompt}`). `o` with `mode:"inline"` writes an **anchor line**: zero cells, `wrapped:false`, `surface:Some(id)`. The cursor moves to the next row. The anchor:

- is the only grid row a surface occupies, so a surface's size never enters the row arithmetic: nodes deep in scrollback can grow, shrink, appear or vanish without moving, inserting or rewrapping a single grid row;
- never joins a logical line in `reflow` (`crates/term/src/reflow.rs:78`) and is never trimmed as blank by `push_history` (`screen/history.rs:148`);
- scrolls into history like any line; when it is evicted past `history_cap`, the surface document is dropped with it;
- is carried by `snapshot`/`history_snapshot` (`screen/snapshot.rs`) together with its document (§14).

termview draws the pane as **segments**: runs of grid rows with fixed row height, separated by surface blocks at their natural pixel height. Row → y mapping adds the heights of the blocks above. Everything that converts between pixels and cells (selection, mouse reporting, `url_at`, find highlights, the cursor) goes through that mapping. termview already positions absolutely placed DOM at cell coordinates (`.tv-cursor`, `.tv-input`, `crates/termview/src/lib.rs` `draw`), so a surface block is a DOM subtree in the same stacking scheme (`z-index` 1, below the cursor).

**Scroll anchoring.** When content changes height above what the user is looking at (a collapsed card expands in scrollback, a past entry is replaced), the view stays anchored to the content under the viewport. Nothing jumps. Inside a surface block the scroll position is not px into the block but a child of `main` and how far into it (termview's `Ruler` and `Spot`, published by the view after every sync and fit): children above it changing height carry it along, and its own child scales it while that child's height is an estimate or the child rewraps at a new width, else keeps the px into it (text streaming in below it). While tail-locked (following the live end), the tail stays pinned instead. Ops on nodes outside the viewport are applied immediately to the document. Layout of those nodes is lazy: a cheap height estimate updates the scroll extent now, and exact layout runs when they come into view, correcting the estimate under the same anchoring rule; the view's window follows the viewport by the same spot while it measures, so it never unmounts what the viewport is on.

The anchor follows the child's identity across inserts, deletions and moves
before it, not its previous index. If that child is removed, the former
slot is used when available, otherwise the end of the remaining content.

The view follows its block wherever the block's anchor row goes: output
scrolling the screen below it (at the live end or into a full scrollback)
moves the block's row, not what the view shows. A pane out of sight (a tab
not shown, drawn only for its thumbnails) measures nothing and keeps its
anchor, so it shows the same content when it comes back, whatever arrived
meanwhile.

**Transcript windowing.** Spacer extents use the active stylesheet's resolved gap and padding, measured block margins, and fold-head heights; hidden blocks contribute no space. Width, font or chat-style changes invalidate old measurements. Replacing mounted blocks with spacers must preserve the transcript's extent, so an unchanged tail settles without repeatedly remounting and decoding images.

### 4.3 Regions

A surface's root has three optional children with fixed ids:

- `main`: the flowing document (omp's transcript). It scrolls with the pane.
- `dock`: sticky at the pane's bottom edge while the surface is live (omp's editor, status line, HUDs, working indicator). It is removed on close. The pane's scroll view lays out `main` above it and keeps the tail visible (tail-lock) until the user scrolls up; a plain Return in an editor in `dock` (omp sending a prompt) tail-locks it again.
- `layer`: overlays (§8.7), floating above everything and removed on close.

A screen surface's regions share the cover: `main` takes its height and scrolls itself (a `reveal` scrolls it, not the pane, and keeps the node there while the blocks above it settle to their heights, until the user scrolls), and its `dock` sits under `main` (omp's rewind bar).

**Aside** (feature `aside`). A `prefs` node in an inline surface's `layer` is a sheet docked at the pane's right edge, not an overlay: the pane reserves the width of the terminal's own settings sheet for it (Tern: the width the user dragged its Settings sheet to, 440 px by default; at most 60 % of the pane), the grid rows, `main` and `dock` end beside it, and the program gets the narrower `cols` in a `resize`. The transcript stays live and scrollable next to the sheet; keys still go wherever the program's `focus` says, and a click moves them (`focus` event, §11.3): into the composer beside the sheet, and back to the sheet with a click in it. Closing the node (or the surface) gives the width back. omp's `/settings` opens this way when the terminal advertises `aside`, and as a screen surface's `main` (a full page over the pane) otherwise.

## 5. Document model

A document is a tree of nodes: `{"id": string, "k": kind, "p": props, "c": [children]}`.

- Ids are program-chosen, unique within the surface, and short (omp uses a base-36 counter). They stay stable for a component's lifetime so Tern keeps DOM, highlight state and collapse state across updates.
- Props are kind-specific (§8), plus common props every node accepts (§6).
- Text lives in props (`text`, `spans`) or in `md`/`code`/`ansi` bodies. Nothing inherits font metrics from the program.

### 5.1 Frame ops

A frame is `{"sf": surface, "s": seq, "ops": [op…]}`, applied atomically: Tern renders the document only between frames, which replaces DEC 2026 synchronized output for surfaces. `s` increases monotonically per surface. Events that concern one surface carry its id in `sf` too.

| Op | Shape | Effect |
| --- | --- | --- |
| `add` | `["add", id, parent, before\|null, node]` | Insert `node` (a full subtree) under `parent`, before sibling `before` or last. |
| `set` | `["set", id, props]` | Shallow-merge props. A `null` value deletes a prop. |
| `text` | `["text", id, "append"\|"replace", string]` | Update the node's primary text (`md`/`code`/`ansi`/`text`/`el`). `append` is the streaming path; Tern re-parses only the tail. |
| `splice` | `["splice", id, at, del, string]` | Replace `del` UTF-16 code units at `at` in the primary text (editor edits, large pastes). |
| `move` | `["move", id, parent, before\|null]` | Reparent or reorder. |
| `del` | `["del", id]` | Remove a subtree. |
| `settle` | `["settle", id]` | A hint that the subtree is unlikely to change soon. Tern may flatten it to a cached layer and free its per-node view state. Any later op on the subtree (from any depth) transparently re-materializes it; `settle` never restricts what the program may do. |
| `focus` | `["focus", id\|null]` | The node that owns the caret and IME (an `editor`/`input`), or none. |
| `reveal` | `["reveal", id, "start"\|"end"\|"nearest"]` | Scroll a node into view (selected list items, search hits, the rewind page's caption, the plan section a Contents entry jumps to). A node in `main` scrolls the pane (a screen surface's own `main`); one in `dock` or `layer` scrolls only the containers it sits in, such as a sheet's body. `start` honors the scroller's `scroll-padding`. Only a frame's last `reveal` applies. |
| `scroll` | `["scroll", id, "line-up"\|"line-down"\|"page-up"\|"page-down"\|"start"\|"end"]` | Keyboard scrolling the program forwards (PgUp/PgDn/End reach the program, not the terminal): moves the nearest scroll container at or above the node (an `ansi` block with `max.h`, a `list`, a picker pane, a screen surface's `main`) by a line, a viewport less a line, or to an end. Scrolling a following `ansi` block away from its tail stops the follow, `end` resumes it. An inline surface's `main` scrolls with the pane and ignores it. Sent only when `hello.features` has `scroll`. |
| `suspend`/`resume` | `["suspend"]` / `["resume"]` | §4.1. |

Ops address nodes by id alone, so updating a node in scrollback costs the same as updating one on screen: `["set","t9",{"collapsed":false}]` expands a tool card wherever it is. A frame that references an unknown id or has a kind outside the vocabulary is rejected *op by op*, not as a whole frame. Each rejected op yields `{"ev":"error","s":…,"op":i,"msg":…}`.

## 6. Common props

| Prop | Type | Meaning |
| --- | --- | --- |
| `role` | string | Semantic hook for styling and icons: `omp.user`, `omp.assistant`, `omp.thinking`, `omp.tool.bash`, `omp.status.model`, … Exposed to CSS as `[data-role]`; Tern ships a stylesheet for `omp.*`. Unknown roles are harmless. |
| `key` | string | Stable identity for view state that must survive a rebuild with new ids (collapse, scroll), e.g. a tool call id. |
| `tone` | `neutral`\|`accent`\|`info`\|`success`\|`warning`\|`error`\|`pending`\|`muted`\|`user` | Semantic color of the node's chrome (card ring, badge, status dot). |
| `hidden` | bool | Keep the node mounted but not laid out (cheap toggling). |
| `mark` | `pick`\|`drop` | Transient selection state drawn over the node without restyling it, exposed as `[data-mark]`: on omp's rewind page `pick` marks the turn Enter continues from (an accent bar down the blocks' left edge, adjacent picks one run) and `drop` dims what the rewind discards. |
| `grow`, `shrink`, `basis` | number, number, `auto`\|`content`\|fraction | Flex participation inside `row`/`col`. |
| `min`, `max` | `{"w":…, "h":…}` in `ch`/`lines`/fraction units (`"40ch"`, `"10lines"`, `0.4`) | Size bounds. Never pixels or cells. |
| `actions` | `{"click": act, "dblclick": act, "menu": [act…]}` | Pointer affordances (§11). |
| `title` | string | Tooltip. |
| `aria` | string | Accessible name for icon-only or visual-only nodes. (Not `label`, which several kinds use for visible text.) |

## 7. Text

`text` nodes carry either `text` (one style) or `spans`:

```json
{"id":"h3","k":"text","p":{"spans":[
  {"t":"Edited ","s":"muted"},
  {"t":"crates/term/src/cell.rs","s":"path","href":"file:///work/stencil/crates/term/src/cell.rs"},
  {"t":" +12 −3","s":"mono","fx":"none"}],
  "wrap":"word","truncate":"middle","lines":1}}
```

- **Span style `s`**: a semantic token or several separated by spaces: `muted`, `dim`, `strong`, `em`, `accent`, `success`, `warning`, `error`, `info`, `code`, `mono`, `path`, `key`, `link`, `num`, `ins`, `del`, `mark` (a highlight: a search match, the selected row), `typo` (a misspelled word, dotted as Tern's own text fields mark one), `icon`, `hide` (not drawn: an editor's mode sigil a chip stands in for), plus omp theme tokens by name (`thinkingText`, `toolTitle`, `mdHeading`, `statusLineModel`, …; §10). No raw colors in spans.
- **Span effects `fx`**: `shimmer` (§9), `pulse`, `none`.
- **`wrap`**: `word` (default), `char`, `none`. **`truncate`**: `end` (default when `wrap:none` or `lines` is set), `start`, `middle`; a `truncate` without `wrap` or `lines` keeps the text on one line. When a span has `s:"path"`, `middle` drops whole directory components first (`…/term/src/cell.rs`). **`lines`**: clamp to N visual lines, with an ellipsis.
- **`measure`**: `prose` caps the line length for readable paragraphs; the default fills the width.
- `href` spans are links: ⌘-click opens them, as with OSC 8. A `file://` link opens through Tern's system integration. An `href` without a URL scheme is a path (`./README.md`, `docs/a.md:12`, `../b.md#L3`, `~/x`, `C:\x`), `%XX`-decoded; a relative one resolves against the pane's working directory. It opens in a file block like a `file://` link; one that does not exist is a toast naming the resolved path.

## 8. Node vocabulary

Each kind lists its props and what Tern renders. Everything a card-looking thing needs (ring, radius, padding, header, status) is Tern's; the program sends no glyphs for it.

**Rendering policy.** Spacing is the renderer's: the gap between blocks in `main` and between the parts inside one come from Tern's rhythm (`--sf-block-gap`, `--sf-inner-gap`), never from the program (no blank `text` or `spacer` nodes for rhythm). Some looks are user settings that override the renderer's defaults, not program props: **Markdown headings** (`Annotated`, the default: `md` headings at body size, bold in the heading color, a dim `###` marker on levels 3 and deeper, as omp's terminal render does; `Sized`: scaled by level), **Edits** (`Inline`, the default, or `Split`; applies to every `diff` whose `mode` is absent or `auto`), **Fold tool calls** (off by default: on, each run of tool calls and thinking-only messages in `main` folds under one "Worked · …" head, in every chat style) and **Chat style** (`Reader`, the default: Geist prose on a centered measure with quiet tool rows and source cards; `Spine`: every `main` block a node on one timeline rail, the status line as the composer's toolbar; `Console`: one mono face with a glyph gutter, tree rules and a flat status bar; `stencil_surface::Chat`, one `omp-chat-*.css` sheet each over the same DOM). All of them switch live. One frame per tool call at most: grouped and compact presentations inside it use `card` `variant:"bare"` or plain `col`/`list`, never a nested ring.

### 8.1 Layout

| Kind | Props | Tern renders |
| --- | --- | --- |
| `col` | `gap` (`none`/`xs`/`sm`/`md`/`lg`), `align` | Vertical stack. |
| `row` | `gap`, `align` (`start`/`center`/`baseline`/`end`), `justify` (`start`/`between`/`end`), `wrap` (bool) | Horizontal flex. Replaces omp's `Row`/`Stack`/`SplitPane` geometry. |
| `card` | `tone`, `head` (node id of the header child, or inline `spans`), `status` (`pending`/`running`/`done`/`error`/`cancelled`), `collapsible`, `collapsed`, `preview` (`{"lines":10}` or `"auto"`), `selected`, `inset` (bool), `variant` (`"bare"`) | A rounded card with a hairline ring tinted by `tone`, a header row (icon from `role`, spans, status chip, elapsed timer) and a body. `variant:"bare"` drops the ring, fill and insets but keeps the head, status, collapse and preview: a plain row over its body, for grouped/compact presentations (a read group, one file of a multi-file edit). While collapsed, the body is clamped to `preview`, with a fade and a "N more lines" affordance that toggles locally (§11). Replaces `framedToolCard`/`ToolCard`, `Box` borders, `overlay-box.ts` and composer chrome shapes. |
| `section` | `head`, `collapsible`, `collapsed` | A lighter disclosure group with no ring (`Disclosure`, `Section`). |
| `rule` | `label` | A divider hairline (optionally labeled). Replaces `─` rules. |
| `spacer` | `size` | Vertical space. |

### 8.2 Content

| Kind | Props / body | Tern renders |
| --- | --- | --- |
| `text` | §7 | Styled, wrapped, truncated text. |
| `md` | `text` = markdown source in omp's dialect; `stream` (bool: the tail is still arriving); `marks` (spans: each span's text is drawn as that span wherever it occurs in prose, e.g. a sent prompt's `<icon> #1` chip tokens as `accent strong`, the composer's decoration) | `stencil_kit::MarkdownView` over `stencil-markdown`, which already parses omp's extensions (math, callouts, severity pills, hex swatches, orphan-fence repair; `crates/markdown/src/lib.rs` module doc). Code fences use retained `highlight::Fill` state: existing text keeps its syntax colors while new spans are computed off-thread. Math goes through `stencil-math`. While `stream` is true, an unclosed trailing block renders provisionally. |
| `code` | `text`, `lang`, `path`, `start` (first line number), `numbers` (bool), `marks` (`[{line, tone}]`), `wrap` (bool) | A code block with Tern's highlighter, line numbers and gutter marks. |
| `diff` | `text` = unified diff, or `hunks`; `path`, `lang`, `mode` (`unified`/`split`/`auto`) | A native diff with word-level emphasis, from the same code the git block uses. Replaces `chrome/diff.ts` output. No header of its own: `path` only picks the grammar, the enclosing card's head names the file; inside a card it sits flush (no ring or fill). Hunks are not labeled with `@@` lines: line numbers carry the position, and a quiet `⋯ N lines` fold marker separates hunks. Absent or `auto` `mode` follows the user's Edits setting (Inline: unified; Split: old | new when the block is wider than 140 cells); an explicit `unified`/`split` wins, so omp sends none. |
| `ansi` | `text` = raw bytes as a string (SGR, OSC 8, `\r`, `\b` allowed), `follow` (bool: tail-lock), `preview` (`{"lines":N}`), `cols` (optional wrap hint) | A **mini terminal**: a `stencil-term` Screen sized to the block's width that wraps and reflows natively. This is how tool output, bash streams and `eval` output render. `text append` streams into it. |
| `math` | `text` (TeX), `display` (bool) | `stencil-math` SVG. Replaces `latex-block.ts`/`latex-to-unicode.ts` output. |
| `image` | `blob` (id), `builtin`, `alt`, `w`/`h` (source px), `max` | A native image, fitted. Replaces kitty/iTerm/sixel encoding and `ImageBudget`. Tern keeps every blob it receives on disk by sha256 (`<cache>/Tern/blobs`, least recently shown pruned past 1 GiB), so a restored screen (a window re-attaching to its daemon, a pane restored after a crash) shows its images without the program resending them, also over ssh. `builtin`: an image Tern ships, drawn instead of any blob (`omp`: omp's gradient mark with the welcome card's animation hooks). |
| `kv` | `items: [{k, v: spans}]`, `layout` (`grid`/`inline`) | Aligned key/value list (`KeyValueList`). |
| `table` | `cols: [{id, head, align, truncate, priority, grow}]`, `rows: [{id, cells: {col: spans \| {meter: {value, parts, thresholds, tone, title}}}}]` | A native table. Columns with the lowest `priority` hide first when narrow. A `{meter}` cell is a thin bar across the cell (at least 8 cells wide, wider in a `grow` column) with the `meter` kind's `value`/`parts`/`thresholds`/`tone`. |
| `tree` | `nodes: [{id, label: spans, icon, children, open}]` | A disclosure tree (`TreeView`). |
| `badge` | `text`, `tone` | A pill chip. |
| `kbd` | `keys: ["ctrl","o"]` | Keycaps rendered with platform glyphs (⌃O). |
| `icon` | `name` | A named icon from Tern's set. Glyph Protocol codepoints map to names through a shared table (§13). |

Raster images share decoded uploads by blob id within each surface view. Virtualized images leave uploads in
an idle cache bounded to 64 MiB and 256 entries; mounted images stay live, evicted source blobs lose their idle
uploads, and removing the view releases all of them. Resize, font and theme changes still refit content, but
unchanged terminal geometry and hidden-line labels do not rewrite styles or rebuild their controls.

### 8.3 Motion (Tern-clocked; §9)

| Kind | Props | Tern renders |
| --- | --- | --- |
| `spinner` | `style` (`dots`/`braille`/`starburst`/`orbit`), `label` (spans), `tone` | A native activity indicator. Replaces `Loader` frames and the `THINKING_DOTS_FRAMES` starburst; the working row's (`omp.working`) `starburst` draws the Stencil mark's Spindle loop instead, its layers turning a quarter about the pen one after another and flushing with their brand colors as they turn (`company/brand/thinking.html`). |
| `shimmer` | `text` or `spans`, `mode` (`classic`/`kitt`), `palette` (token triple `low`/`mid`/`high`) | A shimmering label (the working message). Also available per span as `fx:"shimmer"`. |
| `elapsed` | `age` (ms already elapsed at send), `stopped` (ms, freezes), `format` (`short`/`clock`) | A live timer (`12.3s`, `4m 05s`). Replaces countdowns and `took` repaint loops. |
| `progress` | `value` (0–1) or `null` (indeterminate), `label` | A progress bar (`ProgressBar`). |
| `rate` | `value`, `unit` (`tok/s`) | A number that eases between updates (the thinking speed badge). |
| `effort` | `level` (`off`/`minimal`/`low`/`medium`/`high`/`xhigh`/`max`; anything else, e.g. `auto`, is unresolved) | The thinking-effort glyph of the composer's effort chip: a ring filling one sixth per level in the level's `thinking<Level>` color, a flickering fireball at `max`, a dashed empty ring when unresolved. Level changes sweep and ignite. |

### 8.4 Lists and selection

| Kind | Props | Tern renders |
| --- | --- | --- |
| `list` | `selected` (item id), `filter` (the query omp is filtering by, for `<mark>` highlighting), `empty` (spans), `max` (`{"lines":N}` or fraction), `virtual` (bool) | A native list with a selection bar, hover, virtualization and tail/visibility management (`reveal`). Replaces `SelectList`, `MenuSelection` and `SettingsList` drawing. |
| `item` | `label` (spans), `detail` (spans), `icon`, `hint` (`kbd` keys), `disabled`, `tone`, `value` (spans, right) | One row. |
| `tabs` | `items: [{id, label}]`, `active` | A tab strip (`TabBar`). |

Selection stays omp's state: arrows reach omp as keys, and omp sends `set selected`. A click sends `select`/`activate` events (§11).

### 8.5 Text input

| Kind | Props | Tern renders |
| --- | --- | --- |
| `editor` | `text`, `cursor` (UTF-16 offset), `anchor` (selection anchor or `null`), `decor: [{from, to, s}]` (mentions, commands, paste markers, misspellings as `typo`), `ghost` (inline completion suffix), `placeholder`, `prompt` (spans before the first line), `mode` (vim mode label), `lang` (the text is code in this language: highlighted, mono face), `readonly`, `sendable` (bool), `maxLines` | A multi-line input with a native caret (blink and shape from Tern), selection, soft wrap, decorations and ghost text. The IME composition window is placed at the caret Tern already knows. Keys go to omp, which answers with `text`/`splice` and `cursor`. |
| `input` | same minus multi-line | A single-line field (`Input`, form fields). |

**Submission readiness.** `sendable:true` means this field's owner is ready to accept an atomic `send`, including its submission handler and initialization dependencies. Writable text and focus are independent: an editable, focused composer can still have `sendable:false` during bootstrap. False, absent or non-boolean `sendable` is not ready; it does not disable ordinary text editing. The owner publishes a normal frame setting `sendable:true` when ready, even if editability and focus have not changed. Hosts require both the program's advertised `send` feature and this per-field flag. Tern retains window-owned initial prompts and subsequent `cx.agents:ask` prompts until that frame, without treating bootstrap as a delivery error or falling back to paste/Enter.

**Native editing.** Unless the editor has a `mode` (vim) or is `readonly`, Tern also keeps a selection of its own over the text, as a GUI text field has (Settings › Terminal › Native composer editing, on by default), when the program's `hello` lists the `edit` feature (§3): it applies `edit` events. For any other program (omp before it applied them) every key stays the program's, since a key acting on Tern's selection would reach it as an event it drops. ⇧ with the arrows, ⌥/⌘ for words and lines, ⇧Home/End, or a drag in the text select; ⌘A selects all; ⌘C copies locally. On PC keyboards Ctrl stands for ⌘ as their text fields have it: Ctrl+A, Ctrl+C, Ctrl+X, Ctrl+⇧←/→ selecting by word, Ctrl+⇧Home/End to the text's ends, Ctrl+Backspace/Delete deleting a selection; Alt chords stay the program's. Tern draws that selection instead of the program's `cursor`/`anchor` until the text changes. Once there is a selection, typing, pasting, ⌫/⌦ and ⌘X replace it, and a plain arrow collapses it. A click places the caret. Only Tern knows where the text soft-wraps, so a plain ↑/↓ moves the caret to the drawn line above or below, at the x a run of them started from, and ⌘←/⌘→ (Home/End) to the drawn line's start or end (before the soft wrap). Each of those goes to the program as one `edit` event (§11.3), never as keys. Otherwise, with no selection, or in an empty editor, every key is the program's as before: ↑ on the first drawn line and ↓ on the last (omp's prompt history, which then sees the first or last logical line), ↑/↓ while an `overlay` hangs off the caret (its list), ⇧↑ in omp's empty composer (recalls a queued message). A program that takes these moves from Tern keeps its own ↑/↓ and line start/end on logical lines.

**Undo.** When the program's `hello` also lists `undo`, ⌃Z (Ctrl+Z on PC keyboards) in a natively edited editor goes to the program as one `undo` event (§11.3) instead of as a key, with or without a selection and in an empty editor too, so a cleared draft comes back; Tern's selection ends. The history is the program's own, where each `edit` event is one step. ⌃Z is the job-control suspend key a shell would stop omp with; in Tern's composer it undoes, and in Vim mode, with native editing off or for a program without `undo` it stays the program's.

Autocomplete is an `overlay` anchored to the editor caret (`anchor:{"caret":"<editor id>"}`) containing a `list`.

### 8.6 Chrome

| Kind | Props | Tern renders |
| --- | --- | --- |
| `status` | `left`/`right` child `seg`s, `transparent` | A status bar strip in the dock. |
| `seg` | `spans`, `icon`, `side` (`left`/`right`), `priority` (higher stays longer), `min` (`ch`), `tone`, `actions` | Segments drop by ascending priority when space runs out, then truncate. Replaces `status-line` fit math. |
| `toast` | `text`, `sub`, `tone`, `ttl` (ms) | A transient notice in Tern's toast layer (`showStatus`, error banner). |

### 8.7 Overlays

`overlay` nodes live under `layer`:

| Props | Meaning |
| --- | --- |
| `anchor` | `center` \| `bottom` \| `top` \| `{"node": id, "side": "above"\|"below"}` \| `{"caret": editorId}` |
| `size` | `sm`\|`md`\|`lg`\|`full` (a full overlay is a sheet covering the pane) |
| `modal` | bool: dims what is under it and captures pointer input |
| `head` | spans (title) |

Tern draws them with the glass recipe of the design system. Keyboard focus stays with omp (it already routes keys to the overlay component via `OverlayFocusOwner`); `Esc` still reaches omp.

### 8.8 Fallback: `rows`

`{"k":"rows","p":{"cols":118,"lines":["\u001b[1m…", …]}}` contains pre-rendered ANSI rows, painted as a small fixed grid. It exists **only for migration**: components without `describe()` render through their existing `render(width)` at the `cols` the terminal announced (`hello.cols` minus the surface's inner padding, refreshed by `resize` events). A debug counter counts the `rows` nodes on screen (§15). The default omp screens must reach zero.

### 8.9 Elements: `el`

For UI no other kind describes (a form, a bespoke widget, a command's own look), a program builds elements from a fixed subset of HTML and styles them with its own stylesheets (§10.1).

| Prop | Meaning |
| --- | --- |
| `tag` | `div` `span` `p` `section` `header` `footer` `nav` `aside` `main` `article` `figure` `blockquote` `ul` `ol` `li` `dl` `dt` `dd` `h1`–`h4` `pre` `code` `kbd` `strong` `em` `b` `i` `del` `mark` `hr` `table` `thead` `tbody` `tr` `th` `td` `label` `button` `form` `input`. `form` is drawn as a `div` that groups controls (§11.3 **Form values**). Any other tag is drawn as a `div` and reported with an `error` event naming the node. A changed `tag` rebuilds the element. |
| `class` | Space-separated class names, for the program's stylesheets. `sf` and `sf-*` are the view's and ignored. |
| `attrs` | `data-*`, `aria-*`, `role`, `colspan` and `rowspan`, with string, number or bool values. Attributes the view owns (`data-id`, `data-role`, `data-tone`, `data-mark`, `data-href`, `data-scope`, `aria-label`, `aria-checked`) and any other name are ignored. |
| `text` | Plain text drawn before the children; the node's primary text (§5.1 `text`, `splice`). |
| children | Any kinds, in order; none for `input` and `hr`. |

Every common prop applies (§6): `actions` makes any element a click target (`button` is the natural one), `role` is still `[data-role]`, `aria` names the element, `hidden` hides it.

**Controls.** `tag:"input"` with `type` `checkbox` or `radio` (any other `type` counts as an unknown tag) is a native control with `name`, `value` (default `"on"`), `checked` (bool) and `disabled` (bool). It is pointer-only: it never takes the keys, which stay the program's (arrows, Space). A click flips it at once, locally, the way `toggle` folds a card: a checkbox toggles; a radio checks itself and unchecks the radios with its `name` in the same `form` (the radios outside every form, without one; a radio without a `name` has no group), and a checked radio stays checked; a click elsewhere in a `label` flips the first control inside it. Each flip sends `change` (§11.3). The program still owns the state: a change of a control's `checked` replaces the local state (the whole group's, for a radio changed to `true`), while its other props leave the user's flip alone. A program mirrors `change` into `checked`, so that it can set the control later and so that the state survives a window restart, which forgets local state. Controls of a closed surface, or of one opened with `listen:false`, don't flip. Stylesheets see a control as `[role=checkbox]` or `[role=radio]` with `:checked` and `:disabled`; Tern draws them like its own checkboxes until a sheet says otherwise. A control's accessible name is its `aria`, else its `label`'s text.

A flow surface asking for a size, with a button that submits it:

```json
{"id":"f","k":"el","p":{"tag":"form","class":"ask"},"c":[
  {"id":"q","k":"el","p":{"tag":"p","text":"Pick a size"}},
  {"id":"s","k":"el","p":{"tag":"label"},"c":[
    {"id":"s.r","k":"el","p":{"tag":"input","type":"radio","name":"size","value":"s","checked":true}},
    {"id":"s.t","k":"el","p":{"tag":"span","text":"Small"}}]},
  {"id":"l","k":"el","p":{"tag":"label"},"c":[
    {"id":"l.r","k":"el","p":{"tag":"input","type":"radio","name":"size","value":"l"}},
    {"id":"l.t","k":"el","p":{"tag":"span","text":"Large"}}]},
  {"id":"go","k":"el","p":{"tag":"button","text":"Continue","actions":{"click":"submit"}}}]}
```

A click on "Large", then on Continue, sends:

```json
{"ev":"change","sf":"pick","id":"l.r","name":"size","value":"l","checked":true,"values":{"size":"l"}}
{"ev":"action","sf":"pick","id":"go","act":"submit","values":{"size":"l"}}
```

## 9. Animation and time

- The program never sends per-frame updates. Motion nodes (`spinner`, `shimmer`, `elapsed`, `rate`, `fx` spans) are clocked by Tern at display refresh and pause when the pane isn't visible.
- **Time base.** Durations travel as *ages*: `elapsed.age` is the milliseconds already elapsed when the frame was written. Tern stores `start = receive_time − age`. There is no clock sync, and daemon replay stays correct because the daemon rewrites ages in snapshots (§14).
- **Reduce Motion** (the system setting or Tern's) turns motion into static equivalents: a still spinner glyph with its label, no shimmer, timers that still tick. `hello.reduceMotion` tells omp, so it can drop motion-only nodes if it wants.
- omp's shimmer modes map to `mode`; `ShimmerMode = "disabled"` sends plain spans.

## 10. Theme

- **Program palette, sent in advance** (`t` verb). Right after `o` and before the surface's first `f`, the program sends its whole resolved theme: `{"sf":"s1","dark":{…},"light":{…},"name":{"dark":"…","light":"…"}}`. Each variant maps every token the program styles with to `#rrggbb`: omp's `ThemeColor` (text tokens such as `accent`, `muted`, `toolTitle`, `mdHeading`, `statusLineModel`, `syntax*`, `toolDiff*`, …) and `ThemeBg` (`userMessageBg`, `toolPendingBg`, `toolSuccessBg`, `toolErrorBg`, `customMessageBg`, `selectedBg`, `statusLineBg`), plus the export colors (`pageBg`, `cardBg`, `infoBg`). A token omp leaves at the terminal default is omitted. The program resends `t` whenever its theme or chosen variant changes (theme switch, `/theme` preview, auto light/dark). Tern applies it to the surface immediately, with no frame needed.
- **Default: the program palette colors its surface.** With "Use program colors" on (the default):
  - span tokens and omp role colors come straight from the palette;
  - the semantic tokens (`accent`, `success`, `warning`, `error`, `muted`, `dim`, `ins`, `del`, `link`, `path`, `code`, `mark`) and card `tone`s resolve through it (`success` → `success`, `ins` → `toolDiffAdded`, `pending` → `toolPendingBg`, `user` → `userMessageBg`, …);
  - `ThemeBg` tokens become card and selection **tints**, blended over Tern's surface so glass and hairlines survive;
  - `syntax*` tokens color code highlighting and markdown fences.
  
  Tern still owns the pane chrome around the surface, typography, layout and motion. Contrast correction guards every program color against the surface it actually lands on.
- **Off:** Tern resolves tones, span tokens and roles through its active theme (omp's own themes, which tint the window), mapping omp token names to the nearest semantic tone (`toolDiffAdded` → `ins`, `statusLineModel` → `accent`, `userMessageBg` → the `user` tone). The palette is kept, so switching back needs no resend.
- **Variant choice.** Tern picks the palette variant that matches its own appearance (`dark` or `light`), which it also reports to the program with `{"ev":"theme","dark":bool}`. A program with only one variant gets that one either way.

### 10.1 Program stylesheets (`s`)

`ESC _ tsp;s;{"sf":"s1","name":"main","css":"…"} ESC \` (feature `styles`) installs or replaces stylesheet `name` (1–64 of `A–Z a–z 0–9 _ -`) of surface `sf` (the live surface when absent); a null, absent or empty `css` removes it. A surface's sheets cascade after Tern's own in the order they were first sent (a replaced sheet keeps its place), stay with the surface after close so its scrollback keeps its look, and are replayed by snapshots (§14). A surface holds at most 256 KiB of CSS; an `s` over that, with a bad name or for an unknown surface is rejected with an `error` event and changes nothing.

- **Confined to the surface.** Every selector is relative to the surface: `.ask label` matches inside the surface's `main`, `dock` and `layer` regions and nowhere else, so Tern's chrome, other panes and other surfaces are out of reach. The scope adds no specificity: a program rule beats a Tern rule of equal specificity.
- **Stable hooks.** `el` tags and classes, `[data-role]` (§6), `[data-id]`, `.sf-<kind>` on every node's element and the regions' `[data-surface]` (§4.1 **Role**). Other classes in Tern's DOM are its implementation and change without notice.
- **Out of reach.** Declarations with `url()` (images, masks, filters) and `position: fixed` are dropped, and `@font-face` and `@import` are ignored. A sheet's `@keyframes` are its own; an animation naming keyframes the sheet doesn't define gets Tern's.
- **What works.** The CSS stencil-ui implements: custom properties and `var()` (the program palette's tokens are `--sf-p-<token>` while program colors are on, §10, so give a fallback), `light-dark()`, `@media`, nesting, attribute selectors, `:hover`, `:checked`, `:disabled`, `:nth-child()`, `:is()`, `:not()`, `:where()`, and the descendant, child and next-sibling combinators.
- **Errors.** The window skips what it can't parse, declaration by declaration and rule by rule, and reports a sheet's problems once per version as `{"ev":"error","sf","sheet":name,"msg":"<line>:<col>: …"}`.

## 11. Input and events

### 11.1 Keys

Keys still reach the program as pty input: kitty keyboard protocol, bracketed paste, the existing `StdinBuffer`. A focused `editor`/`input` shows the caret, but the text model is omp's. The exception is native editing (§8.5): keys acting on Tern's selection become an `edit` event, and ⌃Z an `undo` event. IME composition happens in Tern's hidden textarea (the termview `.tv-input` path) and is committed to the pty as text, exactly as today. Tern draws the preedit inline at the editor caret.

### 11.2 Pointer and view actions

`actions` declares what a pointer does:

| Action | Where it runs | Event sent |
| --- | --- | --- |
| `toggle` | Tern flips `collapsed` locally | `{"ev":"toggle","id","key","collapsed"}` |
| `copy` | Tern copies the node's text (markdown source for `md`, raw text for `code`/`ansi`), flashes the node and raises its Copied chip there | none |
| `open` | Tern opens the node's `href`/path through the system | none |
| `zoom` | Tern shows the `image` large in its viewer (zoom, pan, ←/→ through the images beside it; Esc closes). An image without a click action of its own zooms on click. | none |
| `select` | program | `{"ev":"select","id","item"}` |
| `activate` | program | `{"ev":"activate","id","item"}` (double-click / ⏎-equivalent) |
| `<custom>` | program | `{"ev":"action","id","act","mods"}` |

Every event an action sends from inside an `el` `form` also carries the form's `values` (§11.3).

Hover, scrolling, text selection, tooltips and the context menu are Tern-local. The context menu offers the node's `menu` actions plus Copy. Over an editor's `typo` decoration, when the program applies `edit` events, the pane menu leads with the platform spell checker's guesses; a pick sends an `edit` replacing the word.

### 11.3 Terminal → program events

| Event | Payload | When |
| --- | --- | --- |
| `ack` | `s` | The highest frame applied *and rendered*; at most one per displayed frame (§12). |
| `resize` | `cols`, `cell`, `visible` | Surface width changed; only needed for `rows` fallback and `ansi` hints. |
| `theme` | `dark` | Appearance switched. |
| `motion` | `reduce` | Reduce Motion toggled. |
| `visible` | `bool` | The pane was hidden or shown (omp may pause expensive work). |
| `toggle` / `select` / `activate` / `action` | §11.2 | User action. |
| `change` | `id`, `name`, `value`, `checked`, `values` | The user flipped an `el` control (§8.9): `id` is the control, `checked` its new state. |
| `focus` | `id` | A primary click asked for the keys: in an `editor`/`input` (not `readonly`) that isn't the focus (§5.1 `focus`), or in a `prefs` node while the focus is in a field outside it. The program moves its keyboard focus there (and answers with a `focus` op), or ignores it: a modal overlay keeps the keys. |
| `edit` | `id`, `from`, `to`, `text`, `cursor`, `len` | Native editing (§8.5): replace UTF-16 `[from, to)` of editor `id`'s text with `text` (one undo unit), then put the caret at `cursor` in the result. `from == to` with an empty `text` only moves the caret. `len` is the UTF-16 length of the text Tern saw: the program ignores the event when its text has changed since (keys in flight). Sent only to a program whose `hello` lists the `edit` feature (§3). |
| `undo` | `id` | Native editing (§8.5): undo the last change to editor `id`'s text through the program's own history (an `edit` is one step); nothing when there is none. Written to the pty in order with the keys around it, so it needs no `len`. Sent only to a program whose `hello` lists the `undo` feature (§3). |
| `send` | `sf`, `id`, `text` | Submit the supplied prompt atomically through editable composer `id`'s ordinary program submission path, preserving multiline text, commands, attachments and history. `sf` and `id` are nonempty strings and `text` is a string. Sent only to a live, editable target whose `sendable` is exactly `true` on a program advertising `send`; invalid, unready, suspended, closed or unsupported targets are silently ignored. It is not a paste followed by an Enter key. The program routes it to the editor owner; native UI submit actions remain unchanged. |
| `error` | `s`, `op`, `msg`; or `sheet`, `msg`; or `id`, `msg` | A rejected op or message, a dropped chunk; from the window, a stylesheet's parse errors (`sheet`, §10.1) or an `el` with an unknown tag (`id`, §8.9). |
| `gone` | `ids` | Tern dropped these nodes or surfaces under its retention budget (§12), or an `adopt` found nothing. The program stops referencing them. |

**Form values.** An `action`, `select`, `activate` or `change` event whose node sits inside an `el` `form` carries `values`: each enabled, named control of that form as it is at that moment. A radio group gives its checked radio's `value` (`null` when none is checked), a lone checkbox `true` or `false`, and checkboxes sharing a name the array of the checked ones' values in document order. The click that submits a form carries what was picked, so the program never has to ask:

```json
{"ev":"action","sf":"pick","id":"go","act":"submit","values":{"size":"l","notify":true,"tags":["a","c"]}}
```

Events are APC on the input side: `ESC _ tsp;e;{…} ESC \` (OSC 877 through a ConPTY, §2.1.1). omp's TUI routes complete `tsp` APC strings to the native backend before key matching, like `isGlyphProtocolSequence` today.

**Only to a listening program.** Whatever the terminal sends is typed text to a shell, so it sends only what a program reads:

- Events Tern originates (`ack`, `resize`, `visible`, `theme`, `motion`, pointer and view actions) go out only while some surface of the pane is open, and an event that names a surface (`sf`) only while that surface is open.
- A surface opened with `listen:false` (§4.1) never hears anything: no acks, events or errors about it, and after its `o` no answers at all until the next `q` or listening `o`.
- Answers to what the program sent (replies to `q`, `error`, `gone`) go out unless the program is known to be gone: after a shell prompt (OSC 133;A), the pane's process exiting, or RIS, until something asks (`q`) or opens a surface (`o`). What a program on its way out still writes, such as a late `f` or the `x` of a surface the prompt already discarded, gets no answer. A program that closed its own surfaces with `x` still hears about its mistakes, because it may still be reading (§4.1 **Leaving**).

## 12. Flow control and performance

- **Credits.** omp may have at most `credits` (default 2) frames unacknowledged. While it waits, it keeps reconciling into a pending op list, collapsing `set` on the same id and merging `text append`s, and sends one frame when an `ack` arrives. A fast terminal sees every frame; a slow window, a busy daemon or ssh latency sees fewer, larger frames, and the pty never floods. This replaces `MIN_RENDER_INTERVAL_MS`, the loader backpressure multipliers and `EventController`'s update coalescing timer for the native path.
- **Streaming.** Assistant text streams as `text append` on an `md` node: bytes on the wire are the new tokens only. Tern re-parses from the start of the last open block.
- **Settling and program memory.** omp keeps a node's *id* for as long as it may want to change the node, but it doesn't keep the node's full description. After `settle`, the reconciler stops diffing that subtree and drops its cached description. A later change to a settled block is sent as targeted ops by id (`set`, `text replace`, or `del` + `add` of a rebuilt subtree), with no diff against old state. Memory on omp's side is O(live blocks), not O(transcript).
- **Retention.** A surface's anchor is one grid row, so `history_cap` alone can't bound it. Tern gives each pane a surface budget (default 64 MiB of document + layout state, the oldest *settled* top-level `main` children evicted first). An evicted node is reported with `gone`, and a later op on it is rejected. Closed surfaces are evicted whole when their anchor row leaves scrollback, or oldest-first when the pane's budget is exceeded.
- **Budgets.** On Tern's side, applying a frame is O(ops). Layout is incremental per changed subtree, and virtualization applies to long `list`/`ansi`/`code`/`main` content. Targets: a streamed token visible within one display frame of the pty read; 10 000 settled transcript blocks scroll at display rate, and an op on a block 10 000 blocks up the scrollback applies without laying out anything between it and the viewport.

## 13. Icons and glyphs

**Inline glyph icons are Nerd Font codepoints in `icon` spans.** While a surface is live, omp forces its Nerd Font symbol preset (a process-local override that never touches saved settings), so no emoji and no Unicode stand-ins reach the wire. The reconciler moves every run of Private Use Area codepoints into its own span, adds the `icon` token (keeping the color token, e.g. `"statusLineModel icon"`) and drops the padding space next to it. Tern draws `icon` spans in its mono face, Berkeley Mono Nerd Font, which covers every Nerd codepoint, at icon metrics with its own gap. Text that is not spans (an editor's buffer, `md` prose) cannot be split on the wire, so Tern splits its Private Use Area runs into `icon` spans itself (keeping the text, spaces included): drawn inline, a Nerd glyph is wider than its advance and would cover the space after it. The mono Nerd face is also in the fallback chain of every surface font. Tern does not answer the Glyph Protocol (`25a1`), so omp's bundle codepoints are never used on this path.

**Named icons.** Roles, `icon` nodes and `seg.icon`/`item.icon` names come from a shared table (`omp.tool.bash` → `terminal`, `omp.tool.edit` → `pencil`, language icons by `lang`, omp's own marks such as `omp`). Tern's icons live in `crates/icons/svg`, extended as needed. Prefer a named icon where a component has a fixed icon slot; glyph spans are for icons inside running text.

## 14. Persistence, daemon and snapshot

- `stencil-term` owns the surface documents: `crates/term/src/surface/` (wire parsing, the document, op application, validation). The Tern daemon's authoritative `Screen` holds them, and every attached window's `Screen` receives the same raw bytes. Documents therefore persist across window restarts the same way grid content does.
- `snapshot`/`history_snapshot` (`crates/term/src/screen/snapshot.rs`) emit, after the grid, one synthetic `o` (with the surface's mode and `listen`), its palette (`t`) and stylesheets (`s`), plus `f` per surface: a single `add` of the full document, followed by `settle`s for settled subtrees. `elapsed` nodes get their ages rewritten to the snapshot time. Attach replays them through the normal parser; no second code path.
- On detach and re-attach, a live surface continues: omp keeps sending frames into the pty and the new window renders the current document.

## 15. Debugging and testing

- **omp.** `OMP_TUI_DEBUG` gains `op=doc` (the current description as JSON) and `op=tsp` (the last N frames). `PI_TUI_TSP_RECORD=<file>` appends every TSP message with a timestamp (JSONL). `PI_TUI_NATIVE_STATS=1` shows the count of `rows` fallback nodes in the status line.
- **Tern.** `tern ctl surface` dumps a pane's documents. The scenario command `surface-play <file.jsonl> [from <frame>] [until <frame>] [paced [<times>]]` feeds a recording (omp's `PI_TUI_TSP_RECORD` JSONL; a hand-written `{"dir":"out","verb":"osc","body":"2;Title"}` line plays as a plain OSC) into a headless pane: at once, or with `paced` at its recorded pace (`<times>` faster) on the document clock while the script goes on, into the pane it started in (`tools/tern/omp-bench.ts` streams a dozen recorded turns across tabs this way). The first play restarts the pane as a stand-in `omp` (a block that turns echo off, hides the cursor and reads its input into nothing), so Tern's answers (acks, events, errors) reach a program that ignores them instead of a shell that would redraw its prompt over the surface; the production reply path is never special-cased. Goldens `goldens/omp-*.txt` render recorded omp sessions (idle prompt, streaming answer, bash running/collapsed/expanded, edit diff, thinking, model selector overlay, autocomplete, the dissolved status line: `omp-dissolve`), in both themes and every layout.
- **Conformance fixtures.** `crates/term/tests/fixtures/tsp/*.json`: frames plus the expected document after applying them (including rejected ops and chunking). They are generated from omp's reconciler tests and checked in both repos, so the TypeScript encoder and the Rust decoder can't drift.
- **Property tests (Rust).** Random op sequences never panic, and applying frames in any chunking produces the same document. Snapshot → replay reproduces the document byte for byte.

## 16. Security

- No scripts and no raw HTML. `el` builds elements from a fixed tag list with an attribute allowlist (§8.9); Markdown is rendered without raw HTML.
- Program CSS only reaches inside its own surface, and it can't load anything (`url()`), escape the pane (`position: fixed`) or bring fonts (§10.1). Spans and props take tokens, never raw colors.
- Links behave like OSC 8: shown on hover, opened only on an explicit gesture. `file://` links are limited to paths; no command execution.
- Limits: 16 MiB per blob, 256 MiB of blobs per surface (LRU-evicted when unreferenced), 200 000 nodes per surface (further `add`s are rejected with `error`), 64 levels of depth, 256 KiB of stylesheets per surface. Blobs are content-addressed (sha256), so a program can't overwrite another's blob.
- Events carry only ids the program created, plus user-chosen values. Tern never sends typed text through events (that stays key input).

## 17. omp mapping

| omp today | TSP |
| --- | --- |
| `Composer.renderFrame` + `TerminalFramePlan`/`HistoryBatch` (`prompt/composer.ts:332`, `tui.ts:148-182`) | `Composer.describe()` → `main` (transcript), `dock` (editor, status, HUDs), `layer` (overlays). There is no history/viewport split: the whole transcript is one document, and the `HistoryBatch` retirement machinery, resize replay, CPR anchor probes and `ResizeScrollbackMode` are unused on the native path. |
| `TranscriptContainer` blocks (`chrome/transcript-container.ts:160`) | One node per block under `main`, `key` = the block's stable key. Finalized blocks (`isTranscriptBlockFinalized`) get `settle`, and they stay editable. |
| `UserMessageComponent` (bg fill, OSC 133 zone) | `card` `role:"omp.user"` `tone:"user"` with an `md` body and reaction badges in the head. No bg fill. OSC 133 zone markers still wrap the anchor so Tern's prompt navigation works. |
| `AssistantMessageComponent` + `Markdown` fast paths | A `col` of `md` nodes (`stream:true` while streaming, `text append` per delta), `role:"omp.assistant"`. |
| Thinking block + starburst + `SpeedTracker` | `section` `role:"omp.thinking"` `collapsible` (collapsed per `hideThinkingBlock`) whose head is one quiet line: a `shimmer` "Thinking…" while streaming, then "Thought for 12s"; tokens and tok/s ride in the head's `title`. No spinner or rate badge. |
| `ToolExecutionComponent` + `framedToolCard` (`render/tool-card.ts:89`) | `card` `role:"omp.tool.<name>"`, `status`, an `elapsed` timer, head spans from `renderCall`. The body depends on the tool, below. Collapse via `collapsible`/`preview`; `Ctrl+O` sets `collapsed` on all of them, and `toggle` events keep `ChatTranscriptBuilder.#expanded` in sync. |
| bash / eval / python output (`tools/bash.ts`, `BASH_DEFAULT_PREVIEW_LINES`) | Inline tools (`ToolRenderer.inline`, frameless in ANSI) are a `col`, never a card. Head is the title only; the command shows once, as a highlighted `code` body, then an `ansi` body `follow:true` `preview:{"lines":10}` fed by `text append`, then a quiet `omp.tool.stats` meta line (no wall time: the head's `elapsed` shows it). |
| edit / apply_patch / write / ast-edit (`chrome/diff.ts`) | A `diff` body (unified text; `path` for the grammar). The card head names the file (working-directory-relative, cut in the middle path-aware); a multi-file call has one card with a `variant:"bare"` card per file. Code bodies under a head that names the path send no `path`. |
| read / grep / find / glob | `code` (with `start`, `marks` for hits) or a `list` of path `item`s. A read group is a `variant:"bare"` card: plain rows, previews the only frames. |
| todo | `list` of `item`s with done/pending tones; strike-through via the `del` token (no `#todoStrikeInterval`). |
| task / subagents | Nested `card`s. The subagent HUD is a `dock` `status`-style strip. |
| `Loader`, working message, shimmer (`components/loader.ts`, `theme/shimmer.ts`) | `row` [`spinner`, `shimmer` label, `elapsed`] in the dock. No timers in omp. |
| `StatusLineComponent` (`status-line/component.ts`) | No `status` node in the dock ("Dissolve"): the session name is the terminal title (OSC 2), path and branch are Tern's pane header, model/effort/context live in the composer's bar (the rarer segments as `seg` facts in a `status` `omp.composer.extras`, priorities from the segment order), and each finished turn carries its time and cost (`omp.turn.usage`). |
| `CustomEditor`/`Editor` + vim (`prompt/custom-editor.ts`, `components/editor.ts`) | `editor` in the dock (`mode` = vim mode, `decor` = mentions/commands/magic keywords; the keyword gradient becomes `fx:"shimmer"` spans with an `accent` palette). `CURSOR_MARKER` is unused on this path. |
| Autocomplete popup | `overlay` anchored to the editor caret containing a `list`. |
| Overlays (`TUI.showOverlay`, `chrome/overlay-box.ts`, `overlays/*`) | `overlay` nodes (`fullscreen` → `size:"full"`) whose content uses `list`/`item`/`kv`/`table`/`tabs`/`input`. |
| Full-screen apps (`src/apps/*`) | A `mode:"screen"` surface. |
| `Image` + kitty/iTerm/sixel | `image` with a `blob`. |
| LaTeX (`latex-block.ts`) | `math`. |
| Welcome header / splash | A `card` `role:"omp.welcome"`, settled immediately. |
| Things ANSI can't do today, now plain ops on old ids | `Ctrl+O` expands or collapses every tool card in the transcript, not just the live region. A background task's card, scrolled far up, turns done and stops its timer. `/rewind` and branch switches `del`/`add` the affected entries in place. Late diagnostics (`LateDiagnosticsMessageComponent`) attach to the edit card they belong to. Reactions and live-steer badges update on old user messages. Thinking blocks can be hidden or shown after the fact. `/compact` can collapse the compacted range into one summary card in place. |
| Desktop notifications, OSC 9;4 progress | Unchanged: they are already semantic OSC sequences Tern handles. |

## 18. Implementation plan

### 18.1 Shared

- `packages/wire/src/tsp.ts` (dependency-free, next to the collab wire types): the TypeScript types for messages, ops, nodes and props; the version constant; the icon/role table.
- `crates/term/src/surface/wire.rs`: the Rust mirror with `serde`. Both sides are checked against the conformance fixtures (§15). The spec (this file) is the source of truth; the types document it by reference.

### 18.2 Tern side

1. **`stencil-term`** (`crates/term`):
   - `surface/` module: chunk reassembly, JSON decode, document store, op application with validation, events out.
   - An APC dispatch arm for `tsp` in `screen/graphics.rs::apc_dispatch` (which today returns early on anything but `G`); moving APC routing to `dispatch.rs` is cleaner.
   - The `Line.surface` anchor through `reflow`, `push_history` and `snapshot`.
   - `Event::Surface(SurfaceChanged { id })` for hosts.
   - The `hello` reply through `Screen::replies`, respecting a host `Config` switch.
   - `TERM_PROGRAM=tern` / `TERM_PROGRAM_VERSION` in `child_env` (host-provided).
2. **`stencil-surface`** (new crate `crates/surface`, on `stencil-ui` + `stencil-kit`): document → retained DOM. One view per kind with the `shown`-key diffing convention; `MarkdownView`, `highlight`, `stencil-math` and the git block's diff rendering reused. The embedded mini-terminal for `ansi` reuses `stencil-term` + termview's painter. Motion runs on the kit's `motion` helpers and CSS keyframes. Styles live in `crates/surface/styles/*.css` plus `omp.css` for `omp.*` roles.
3. **`stencil-termview`**: segmented layout (grid rows ⇄ surface blocks), coordinate mapping for selection, mouse and find, focus handoff between the grid textarea and a surface `editor` caret, and dock pinning.
4. **Tern**: the setting (native surfaces on/off, use program colors), the pane integration in `view/stage.rs` (surface blocks inside the pane's termview), find (⌘F) over surface text, peek/Mission Control thumbnails that include surfaces, and goldens.

### 18.3 omp side

1. **`packages/tui/src/native/`**:
   - `backend.ts`: handshake result, frame encoder, chunking, credits, blob upload, event routing.
   - `reconcile.ts`: keyed diff of `describe()` output → ops. Reference-equal subtrees are skipped, mirroring the render-array identity contract; `text` prefixes are detected into `append`.
   - `describe.ts`: the `Node` builders.
2. **Engine**: `Component.describe?(cx): Node | null`. `TUI.#doRender` branches to the native backend when active. The `Terminal` stays for bytes, input and probes; add the probe in `ProcessTerminal` next to the Glyph Protocol probe. On the native path, timers are gated: `Loader.start`, shimmer and thinking frames don't schedule.
3. **Components.** `describe()` on the library primitives first (`Text`, `Box`→`card`, `Markdown`→`md`, `Loader`, `SelectList`, `Editor`, `Table`, `TreeView`, `TabBar`, `ProgressBar`, `Image`, `KeyValueList`, `Disclosure`/`Section`), then the chat components, the `ToolRenderer` registry (`describeCall`/`describeResult` beside `renderCall`/`renderResult`; the default renderer first so every tool is at least a `card` with `ansi`/`code` bodies), the status line, `Composer`, then overlays.
4. **Coding agent.** `InteractiveMode` wiring doesn't change: it still builds components, and the components describe themselves. `Ctrl+O` sets `collapsed` through component state as today.

### 18.4 Phases

| Phase | Deliverable | Acceptance |
| --- | --- | --- |
| P0 | This spec; `wire/src/tsp.ts` + `surface/wire.rs`; conformance fixtures | Both sides decode every fixture into identical documents. |
| P1 | stencil-term surface model, anchoring, snapshot, adopt, retention; `hello` reply | Rust tests: ops, chunking, rejections, reflow and scrollback eviction with anchors, ops on nodes whose anchor is deep in history, `settle` → op → re-materialized, `adopt` of a closed surface, `gone` on eviction, snapshot → replay byte-equal. |
| P2 | `stencil-surface` core kinds (`col row card section rule text md code ansi spinner shimmer elapsed badge kbd icon rows`) + termview segments + dock + scroll anchoring | `surface-play` goldens of hand-written frames in both themes; selection and find across grid and surface; expanding a card above the viewport leaves the visible content in place. |
| P3 | omp native backend + transcript (user, assistant, thinking, default/bash/edit/read tool cards), status line, editor, loader | Recorded real omp sessions render in Tern with zero `rows` on the default screen; omp in ssh to a remote host works; `PI_TUI_NATIVE=0` restores ANSI. |
| P4 | Lists, overlays, autocomplete, tables, trees, tabs, images, math, `screen` surfaces | The model selector, settings and session picker are native; the fallback counter is 0 across the overlay suite. |
| P5 | Daemon persistence, perf targets, a11y audit, program palette | Quit Tern mid-stream, relaunch: the stream continues in the same surface; §12 targets met; `tests/a11y.rs` passes over the omp goldens. |

## 19. Open decisions

1. **Colors:** Tern's theme by default with an opt-in for omp palettes (proposed), or omp's palette by default?
2. **Prose font:** settled by the Chat style setting (§8): Reader and Spine set prose in Geist, Console keeps the terminal's monospace.
3. **Editor authority:** omp stays the text model (proposed). A native text model would give native editing and spell-check, but would fork vim mode, kill ring and autocomplete.
4. **Name and APC id:** `tsp` is short and unclaimed in both code bases. Rename before P0 if it should be product-branded.
