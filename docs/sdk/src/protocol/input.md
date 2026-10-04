# Input and Events

Keys reach the program as they always have: on the pty, as input. What a
pointer does in a surface, and what changes in the pane, comes back as events.

## Keys

Keys reach the program as pty input: the kitty keyboard protocol, bracketed
paste. A focused `editor` or `input` (the `focus` op) shows Tern's caret, but
the text model is yours: you answer keys with `text` or `splice` ops and a new
`cursor`. IME composition happens in Tern's hidden text area, is drawn as
preedit at the field's caret, and is committed to the pty as typed text.

The exceptions are native editing below: keys acting on Tern's selection
become an `edit` event, and the undo key an `undo` event.

## Native editing

With the `edit` program feature in your `hello`, Tern keeps a selection of its
own in your `editor` and `input` fields, as a GUI text field has, unless the
field has a `mode` (a Vim mode) or is `readonly`. The user can turn it off
(Settings › Terminal › Native composer editing). For a program without `edit`
every key stays the program's, since a key acting on Tern's selection would
reach it as an event it drops.

- ⇧ with the arrows, ⌥ or ⌘ for words and lines, ⇧Home/End, or a drag
  select; ⌘A selects all; ⌘C copies locally. On PC keyboards Ctrl stands for
  ⌘ as their text fields have it (Ctrl+A, Ctrl+C, Ctrl+X, Ctrl+⇧←/→,
  Ctrl+⇧Home/End, Ctrl+Backspace/Delete); Alt chords stay yours.
- Tern draws its selection instead of your `cursor` and `anchor` until the
  text changes. With a selection, typing, pasting, ⌫, ⌦ and ⌘X replace it, and
  a plain arrow collapses it. A click places the caret.
- Only Tern knows where text soft-wraps, so a plain ↑ or ↓ moves the caret to
  the drawn line above or below (at the x a run of them started from), and
  ⌘← or ⌘→ (Home, End) to the drawn line's start or end. Each of these goes to
  you as one `edit` event, never as keys.
- Otherwise every key is yours as before: ↑ on the first drawn line and ↓ on
  the last (your history), ↑ and ↓ while an `overlay` hangs off the caret (its
  list).
- Over a misspelling decorated `typo`, the context menu leads with the
  platform spell checker's guesses; a pick sends an `edit`.

**Undo.** With the `undo` feature too, ⌃Z (Ctrl+Z on PC keyboards) in a
natively edited field goes to you as one `undo` event instead of a key, with
or without a selection and in an empty field, so a cleared draft can come
back. The history is yours, each `edit` event one step. In Vim mode, with
native editing off, or without `undo`, ⌃Z stays your key.

**Sending.** With the `send` feature, Tern can submit a prompt into your
composer atomically (an initial prompt for an agent, Carly asking it): a
`send` event, not a paste followed by Enter. A field accepts it only while it
reports `sendable:true`, meaning its owner, its submission handler and what
that depends on are ready. Writable text and focus are separate: a focused,
editable field can still be `sendable:false` while the program starts. Send a
frame setting `sendable:true` when ready, even if nothing else changed; Tern
holds its prompts until then.

## Pointer actions

The common `actions` prop says what a pointer does on a node:

| Action | Where it runs | Event |
| --- | --- | --- |
| `toggle` | Tern folds or unfolds the node at once | `{"ev":"toggle","id","key","collapsed"}` |
| `copy` | Tern copies the node's text (Markdown source for `md`, raw text for `code` and `ansi`, the `href` when it has one), flashes the node and shows Copied | none |
| `open` | Tern opens the node's `href` or `path` | none |
| `zoom` | Tern shows the `image` large in its viewer | none |
| `select` | The program | `{"ev":"select","id","item"}` |
| `activate` | The program (double-click) | `{"ev":"activate","id","item"}` |
| any other name | The program | `{"ev":"action","id","act","value?","mods?"}` |

`{"click": act, "dblclick": act, "menu": [act…]}` takes an action per
gesture; `menu` adds context-menu entries above Tern's Copy. For `select` and
`activate` on an `item` of a `list`, `id` is the list and `item` the item. A
custom name with `=` splits into `act` and `value` (`"sort=name"`), and `mods`
lists the modifiers held. Hover, scrolling, text selection, tooltips and the
context menu are Tern's own. Kinds such as `list`, `tabs`, `picker`, `prefs`
and `el` controls send events of their own; each is described on its
[element page](../elements/index.md).

## Events

Every terminal → program message is an `e` event, `ESC _ tsp;e;{…} ESC \`
(OSC 877 through a Windows ConPTY, see [Transport](transport.md#windows)). An
event about one surface carries its id as `sf`.

| Event | Payload | When |
| --- | --- | --- |
| `ack` | `s` | The highest frame applied *and drawn*; at most one per displayed frame ([Flow control](operations.md#flow-control)). |
| `resize` | `cols`, `cell`, `visible` | The surface's width changed. Only needed for `rows` and ANSI-width decisions. |
| `theme` | `dark` | The appearance switched. |
| `motion` | `reduce` | Reduce Motion was toggled. |
| `visible` | `visible` | The pane was hidden or shown: pause expensive work. |
| `toggle`, `select`, `activate`, `action` | above | A user action. |
| `change` | `id`, `name`, `value`, `checked`, `values` | The user flipped an `el` checkbox or radio ([HTML Elements](../elements/el.md#the-change-event)). |
| `focus` | `id` | A click asked for the keys: in an `editor` or `input` (not `readonly`) that isn't the focus, or in a `prefs` node while the focus is in a field outside it. Move your focus there (and answer with a `focus` op), or ignore it: a modal overlay keeps the keys. |
| `edit` | `id`, `from`, `to`, `text`, `cursor`, `len` | Native editing: replace UTF-16 `[from, to)` of field `id`'s text with `text` (one undo step), then put the caret at `cursor`. `from == to` with empty `text` only moves the caret. `len` is the length of the text Tern saw: ignore the event when your text has changed since (keys in flight). Only with the `edit` feature. |
| `undo` | `id` | Undo the last change to field `id` through your own history; nothing when there is none. Written in order with the keys around it. Only with the `undo` feature. |
| `send` | `id`, `text` | Submit `text` through composer `id`'s normal submission path, keeping multi-line text, commands and attachments. Only to a live, editable field reporting `sendable:true` of a program with the `send` feature; anything else is dropped. |
| `error` | `s`, `op`, `msg`; or `sheet`, `msg`; or `id`, `msg` | A rejected op or message, a dropped chunk; from the window, a stylesheet's parse errors (`sheet`) or an `el` with an unknown tag (`id`). |
| `gone` | `ids` | Tern dropped these nodes or surfaces under its retention budget, or an `adopt` found nothing. Stop referencing them. |

## Form values

An `action`, `select`, `activate` or `change` event whose node sits inside an
`el` `form` carries `values`: each enabled, named control of that form as it
is at that moment. A radio group gives its checked radio's `value` (`null`
when none is), a lone checkbox `true` or `false`, and checkboxes sharing a
name the array of the checked ones' values in document order. The click that
submits a form carries what was picked, so you never have to ask:

```json
{"ev":"action","sf":"pick","id":"go","act":"submit","values":{"size":"l","notify":true,"tags":["a","c"]}}
```

The algorithm, with a worked example, is in
[HTML Elements](../elements/el.md#form-values).

## Only to a listening program

Whatever the terminal writes to the pty is typed text to a shell, so Tern
sends only what a program reads:

- Events Tern originates (`ack`, `resize`, `visible`, `theme`, `motion`,
  pointer and view events) go out only while some surface of the pane is open,
  and an event that names a surface only while that surface is open.
- A surface opened with `listen:false` never hears anything: no acks, events
  or errors about it, and after its `o` no answers at all until your next `q`
  or listening `o`.
- Answers to what you sent (replies to `q`, `error`, `gone`) go out unless the
  program is known to be gone: after a shell prompt, the pane's process
  exiting, or RIS, until something asks (`q`) or opens a surface (`o`). A late
  `f`, or the `x` of a surface the prompt already discarded, gets no answer. A
  program that closed its own surfaces with `x` still hears about its
  mistakes, because it may still be reading ([Leaving](surfaces.md#open-and-close)).
