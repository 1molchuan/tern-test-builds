# Files and the Editor

## The Files pane

**Show/hide files** ⌃⌘E (Ctrl+Shift+E) shows a tree of the focused block's
directory beside your blocks; **Focus Files** ⇧⌘E (Ctrl+0) moves the
keyboard there. It follows the block you work in; **Files: Pin folder /
Follow block** keeps it on one folder, and **Files: Open folder…** picks one.
**Files: Filter…** narrows the tree by name.

A click on a file glimpses it: Tern shows it in a card over your blocks
until you click elsewhere. ↑ and ↓ step through files and Esc closes the
card. Double-click a file, or drag it onto a pane or tab, to keep it open
as a file block. Settings › General › Files › Open on click turns the
glimpse off, so a click only selects (double-click or Space opens).

Settings › General › Files also sets:

- **Show hidden files**: dotfiles show. `.git` and `.DS_Store` never do.
- **Show ignored files**: what git ignores shows dimmed.
- **Search ignored files**: the filter looks inside ignored folders such as
  `node_modules`.
- **Compact folders**: a folder holding only one folder shows as one row.
- **Reveal the active file**: the tree follows the file block you work in.

The Files pane also has Changes and Refs tabs for the repository; see
[Git](git.md).

On a remote host, **Files: Upload files to remote folder…** and **Files:
Download to this machine** move files between the host and your computer.

## File blocks

A file block is an editor. Open one with:

- **Open file…** ⌘P (Ctrl+F12), which finds files by name.
- **Search in project…** ⇧⌘F (Ctrl+Alt+Shift+F), which searches file
  contents.
- A file link in terminal output, or the Files pane.
- `tern open PATH[:LINE[:COL]]` from a shell in Tern; `--split right`,
  `--split down`, `--tab` and `--preview` choose where it opens.

| Action | Shortcut |
| --- | --- |
| **Save** | ⌘S (Ctrl+S) |
| **Save as…** | ⌥⇧⌘S (Ctrl+Alt+Shift+S) |
| **Go to line…** | ⌃G (Ctrl+G) |
| **Wrap lines** | ⌥Z (Alt+Z) |
| **Toggle Markdown source** | ⌘E (Ctrl+E) |
| **Next change**, **Previous change** | ⌥F5 ⌥⇧F5 (Alt+F5 Alt+Shift+F5) |
| **Send selection to agent** | ⌥⌘L (Ctrl+Alt+Shift+L) |

Markdown files open as formatted text you edit in place; **Toggle Markdown
source** shows the source. **Revert to saved**, **Reopen with encoding…**
and **Convert line endings…** are in the palette.

JSON Lines (`.jsonl` and `.ndjson`) opens in the JSON outline with one row per
record, in file order. Expand a row to inspect or edit its fields. Use the
filter above the rows (⌘F / Ctrl+F) to search keys and values without regard
to case, or match one field exactly:

- `.level=error` matches the string `"error"`; `.request.method=POST`
  follows a nested object.
- `.status=404` matches a number; `.status="404"` matches a string.
  Numbers match as written. `.retry=null` matches an explicit null, not a
  missing field.

For jq-style queries, use `jq:` followed by a path or a pipeline:

- `jq: .request.path` shows just the paths. Each result names its original
  record and field; editing it changes that value in the file.
- `select(.level == "error" and .request.status >= 500)` keeps whole
  records. A query starting with `select(` doesn't need the `jq:` prefix.
- `jq: select(.retry) | .attempts[] | .duration` shows one duration per
  attempt. Use `.attempts[-1]` for the last item or `.["request.id"]` for
  a key that contains a dot.

This is a subset of jq for selecting existing values, not a shell command.
Missing projections produce no row; an explicit `null` is a result.
Use **Table** for SQL or run `jq` in a terminal for transformations such as
`map` or `group_by`. Press ↓ to move to results, → to expand, and Esc to
clear the query. **Source** shows the original lines.

Settings › General › Saving › Auto-save saves file blocks after a delay or
when focus moves. Unsaved text survives quitting either way, and a file
changed on disk is never saved over.

**New note** ⌥⌘N (Ctrl+Alt+Shift+N) opens a Markdown note, kept with the
session, beside the focused block. **Session note** shows the session's own
note, which every tab of the session reaches.

## Previews

Besides text, file blocks and glimpses show images, PDFs, video and audio.
Video and audio play when ABKit is installed: **Install ABKit** in the
palette (or Settings › General) installs it and keeps it up to date.

A SQLite file opens as a database, and a notebook as a notebook; see
[Browser and Other Blocks](blocks.md).
