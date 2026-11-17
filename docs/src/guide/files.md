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
