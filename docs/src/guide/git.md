# Git

Tern reads the repository of the directory you work in. Git shows up in
three places:

- **Git blocks**: **New git block** ⌥⌘G (Ctrl+Alt+Shift+G) opens one on
  the focused block's checkout, beside it. It shows the commit graph,
  branches, a commit's details and diffs, and your working changes.
- **The Files pane**'s Changes and Refs tabs, for the same work next to
  your files ([Files and the Editor](files.md#the-files-pane)).
- **Review changes**: reviews the focused block's checkout's changes over
  the tab. A click on the branch widget does the same.

`git` commands typed in a shell also show as native views; see [command
lenses](terminal.md#command-lenses).

## Moving around

In a git block or the Files pane's git tabs:

| Key | Does |
| --- | --- |
| j k, or ↓ ↑ | Next and previous commit, or line in a diff |
| ⌥↓ ⌥↑ (also ⌃↓ ⌃↑) | Next and previous hunk |
| ] [ | Next and previous file |
| Space | Peek at the selected commit or file |
| z, ⇧z | Show more context, or all of it |
| w | Wrap lines, or select the working tree |
| e | Edit the file |
| / | Filter refs |
| r | Refresh |
| ⌘F (Ctrl+Shift+F) | Find in the diff, or search the graph |
| ⌃- ⌃⇧- (Alt+← Alt+→) | Back and forward |

## Staging and committing

| Key | Does |
| --- | --- |
| s or u | Stage or unstage the selection |
| x | Discard the selected lines |
| ⌫ or Delete | Discard the file |
| c | Write the commit message |
| ⌘Z ⇧⌘Z (Ctrl+Z Ctrl+Y) | Undo and redo |
| ⌘B (Ctrl+B) | New branch |

Settings › Git sets fetching, how history and diffs show, your commit
identity, SSH and signing, git notifications, an external editor and the
git executable. Its Repository, Git-flow, Large file storage and Sparse
checkout sections apply to the repository in focus.

## AI help

Git blocks can ask an AI model for help. It runs through
[omp](agents.md#omp) with omp's sign-ins, so it needs omp installed:

- **Explain with AI** on a commit, in its details or its right-click menu,
  explains what the commit does. It also reads the `AGENTS.md` at the
  repository's root, as it is in the working tree on the machine where the
  repository lives (up to 24 KiB), for context. **Copy**, beside
  **Dismiss**, copies the whole explanation as Markdown.
- The commit message composer writes the message from the staged changes.
- **Stage with AI…** stages only the changes a description you type
  matches.

Settings › Git › AI assistant › Model picks the omp model or role; empty
uses omp's commit role, else its smol role.

## Sending code to an agent

Select text in a file block and choose **Send selection to agent** ⌥⌘L
(Ctrl+Alt+Shift+L): the selection goes into an agent's prompt with its path
and lines. See [Agents and Carly](agents.md).

The same works in a diff, unstaged, staged, a commit's or a range's, unified
or split: select code text, or pick lines in the line-number gutter (Shift
extends, ⌘ (Ctrl) adds lines apart; in a commit or range picking only
selects), and press ⌥⌘L. The agent's prompt gets the file's path (old → new
for a rename), the change (`unstaged changes`, `staged changes`,
`commit <id> <subject>` or the range) and the old and new line numbers, then
a `diff` block of just those lines: removed lines on their old line numbers,
added ones on their new ones, unchanged lines in between as context, one `@@`
hunk per stretch of lines. In split view the selection takes the side or
sides it covers.
Nothing is sent or staged; finish the prompt and send it yourself.
