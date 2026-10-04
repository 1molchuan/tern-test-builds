# Surface Protocol

The Tern Surface Protocol (TSP) lets a program in a terminal pane describe its
UI as a tree of semantic components. Tern lays that tree out, draws it and
animates it natively. A program that speaks TSP stops painting cells: no
box-drawing glyphs, no background-filled padding, no wrap or truncation math,
no spinner timers and no redraw on resize. It sends *what* is on screen, such
as "a card, pending, whose body is these ANSI bytes, folded to 10 lines", and
Tern decides *how* it looks.

Plugins don't need this part of the book: Tern speaks TSP for a plugin's blocks
and lenses, and a plugin only returns [views](../guides/views.md). These pages
are for programs that run in a pane and write to its pty: a CLI that prints a
table or asks a question, a full-screen TUI, a coding agent such as omp. TSP
works over ssh and through Tern's session daemon, because it travels in-band
with the program's other output.

## Who owns what

| | Owner | How |
| --- | --- | --- |
| What is shown | The program | A document of nodes from the [element vocabulary](../elements/index.md), changed by frames of ops. |
| Layout | Tern | The program never measures text or learns the width in cells, except for the `rows` fallback. |
| Animation | Tern | Motion kinds (`spinner`, `shimmer`, `elapsed`, …) are clocked by Tern, which honors Reduce Motion. The program sends no per-frame updates. |
| State and input | The program | Keys reach the program as pty input. Its editors, selection lists and modes stay its own state machines, drawn from the state it sends. Pointer actions come back as events. |
| View-only state | Tern | Folding, hover, scroll position and a click on a checkbox or radio change at once in the window and are reported as events, so the program can mirror them. |
| Theme | The program, by default | The program sends its palette; a user setting switches back to Tern's theme. Tern's theme always owns the window around the pane. |
| History | The program | Every node stays addressable by id for the surface's lifetime, in the viewport or deep in scrollback. There are no "final" rows: a card that scrolled away can still change. |

A terminal that doesn't speak TSP never answers the [handshake](handshake.md),
and the program keeps its own ANSI renderer.

## A whole session

A CLI asks one question below its own output, reads the answer from the click
that submits it, and exits, leaving its form in the scrollback (`→` program to
terminal on the pty's output, `←` terminal to program on its input):

```text
→ ESC _ tsp;q;{"q":"hello","v":[1],"app":"create-app"} ESC \  ESC [ c
← ESC _ tsp;r;{"r":"hello","v":1,"features":[…,"styles","flow"],…} ESC \
→ ESC _ tsp;o;{"id":"pick","mode":"flow"} ESC \
→ ESC _ tsp;s;{"sf":"pick","name":"main","css":".ask{max-width:460px}"} ESC \
→ ESC _ tsp;f;{"sf":"pick","s":1,"ops":[["add","main","pick",null,{"id":"main","k":"col","c":[…form…]}]]} ESC \
← ESC _ tsp;e;{"ev":"ack","sf":"pick","s":1} ESC \
← ESC _ tsp;e;{"ev":"change","sf":"pick","id":"l.r","name":"size","value":"l","checked":true,"values":{"size":"l"}} ESC \
← ESC _ tsp;e;{"ev":"action","sf":"pick","id":"go","act":"submit","values":{"size":"l"}} ESC \
→ ESC _ tsp;x;{"id":"pick","keep":true} ESC \
```

A full form like this one is in [HTML Elements](../elements/el.md#recipe-a-styled-form).

## Pages

| Page | Covers |
| --- | --- |
| [Transport](transport.md) | Framing, the verbs, chunking, Windows |
| [Handshake](handshake.md) | Detecting Tern, the `hello` query and reply, features |
| [Surfaces](surfaces.md) | Opening and closing surfaces, the inline, screen and flow modes, anchoring, regions |
| [Documents and Frames](documents.md) | The document model, frame ops, time |
| [Input and Events](input.md) | Keys, native editing, pointer actions, every event Tern sends |
| [Palette, Stylesheets and Icons](theme.md) | The program palette, program stylesheets, icon glyphs |
| [Flow Control, Persistence and Security](operations.md) | Credits, retention, snapshots, debugging, limits |

The node vocabulary, every kind with its props, is in [Elements](../elements/index.md),
and styling in [Styling Views](../styles/index.md).
