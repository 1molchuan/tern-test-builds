# tmux in Tern

tmux runs in a Tern pane like any other program, and Tern understands a
good part of what it shows. This page covers what Tern adds when plain
`tmux` runs in a pane, the settings that go with it, and what does not
reach Tern through tmux.

## What works

| What | How |
| --- | --- |
| The status line | Tern draws the tmux session's windows as its own status line, in the pane headers' look; a click switches windows. Turn it off with Preferences › Appearance › Panes › **tmux status line** (`tmux_status`, on by default). |
| The pane's directory | tmux keeps the OSC 7 its shells write to itself, so Tern asks tmux instead: a pane running tmux works in the directory of the tmux pane its client shows (`pane_current_path`), not where tmux was started. |
| TSP programs in tmux panes | Programs speaking TSP in a tmux pane are drawn by Tern over the tmux client's grid, the same as outside tmux. Keys still go to tmux; a click or scroll over such a program goes to it. Programs detect this through the `@tern-tsp` session option (see [Handshake](../protocol/handshake.md#inside-tmux)). |
| tmux's keys for Tern's own panes | Preferences › Keyboard › Preset › **Shortcuts** › tmux (`"keymap": "tmux"`) binds tmux's prefix table to Tern's splits, tabs and layouts. **Prefix** (`keymap_prefix`, default `ctrl+b`) sets the prefix key; pressing it twice sends it to the program, so a tmux in a pane still gets it. |

To watch a session, Tern's daemon attaches a control-mode client of its own
(`tmux -C attach-session -f ignore-size`) through the same tmux executable,
socket and `TMUX_TMPDIR` as the client in the pane. It never resizes the
session, so it does not show up as a smaller client to other attachments.

```json
{
  "tmux_status": true,
  "keymap": "tmux",
  "keymap_prefix": "ctrl+a"
}
```

## What does not work

Tern does not unwrap tmux's DCS passthrough (`ESC P tmux; … ESC \`) and has
no `tmux -CC` integration (tmux windows as native Tern tabs and panes).
What a shell inside tmux writes for Tern alone therefore stops at tmux:

- **Prompt marks and the native prompt.** Shell integration's prompt and
  command marks do not reach Tern, so blocks, jumping between prompts and
  Tern's native prompt do not work for shells inside tmux.
- **Graphics.** Images a program inside tmux draws with the kitty or iTerm2
  protocols do not show.
- **`allow-passthrough`.** Turning on tmux's `allow-passthrough` changes
  nothing: tmux then wraps those sequences in `tmux;` passthrough, which Tern
  ignores.

TSP is the exception above because the daemon reads the tmux panes' raw
output itself rather than relying on tmux to forward it.

For prompt marks, blocks and graphics, use Tern's own splits and tabs
instead of tmux's, with the tmux keymap preset if your fingers know tmux.
