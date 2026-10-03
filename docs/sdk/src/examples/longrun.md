# Long-Running Commands

`longrun` notices the commands that keep you waiting. When a command line
runs past a threshold (15 seconds by default) it toasts the outcome as it
ends, keeps the last 50 such commands, and lists them in a "Slow Commands"
block next to the commands running right now. It is the smallest example
that uses both halves for one feature, with a module they share.

## What it demonstrates

| Surface | Half | Used for |
| --- | --- | --- |
| `tern.on("command_started" / "command_finished" / "pane_exited")` | Host | Timing every pane's commands, including panes no window shows |
| `EffectCx:toast` | Host | "cargo build --release finished in 1m 12s" |
| `tern.kv` | Host | The history and the threshold, as one writer |
| `tern.block.define` with `title`, `view`, `key`, `event` | Host | The Slow Commands block, its dock and its keys |
| `tern.timer`, `BlockCx:render` | Host | Live elapsed times, only while something runs |
| `tern.command`, `tern.bind` | Window | "Show slow commands" and its key |
| `cx.session:panes()`, `cx.layout:focus`, `cx:new_block` | Window | Focusing the block, or opening it |
| `tern.chrome.status` | Window | A status segment that opens the block |
| `require("./common")` | Both | Shared parsing and formatting |

## Install

From the repository root:

```sh
tern plugin install docs/sdk/examples/longrun
```

While you change it, link it instead so Tern reloads it on every save:

```sh
tern plugin link docs/sdk/examples/longrun
```

The timings come from shell integration's prompt marks, so panes need it on
(the default). Run `sleep 20` and wait for the toast, then press
`cmd+alt+shift+l` (`ctrl+alt+shift+l` off macOS) to see the block.

## Design

### Why the work is on the host

The daemon measures each command itself: when a shell reports that a
command line ended, the daemon emits `command_finished` with the exit
status and `took_ms`, the time since the matching `command_started`. Both
halves can hear these events, and `longrun` deliberately records them on
the host:

| Concern | Host half | Window half |
| --- | --- | --- |
| Panes it hears | Every pane of the daemon, including sessions no window shows | Only the panes of its own window, and only while the window is open |
| `tern.kv` writers | One VM per daemon: the only writer | One VM per window, each caching `kv.json` after its first read; concurrent writers would overwrite each other's history |
| Command directory | `command_started` carries `cwd` | No `cwd` on the event |

A build that finishes in a session whose window was closed still lands in
the history, and the toast reaches every window of that pane's window key
when one is open. The window half only does what needs a window: the
command, the key and the status segment.

### Deciding what is slow

`command_finished` compares `took_ms` with the threshold, read from kv
`threshold_ms` on every event so the block's `+` and `-` keys take effect
at once. A few programs are excluded: an editor, pager, `ssh` session or
REPL runs exactly as long as you use it, and a toast saying "vim finished
in 41m" is noise. `common.interactive` finds the program a command line
runs (skipping `VAR=value` prefixes and wrappers such as `sudo`, `env` and
`time`) and checks it against a list. Interpreters count as interactive only
without a script: `python` is a prompt, `python train.py` is a job.

Durations are written the way people say them: `8.4s` under ten seconds,
`42s`, `1m 12s`, `2h 5m`. A failure toasts with the error tone and puts the
exit status first in the secondary line.

### The history

The history is a Lua array read from kv once, when the host half loads,
and written back whole after every change. Each record keeps the command
line, its directory, `took_ms`, the exit status and `os.time()` at the end,
so the block can show "14:02" for today and "Mar 03 14:02" otherwise. The
newest record is first and the array is trimmed to 50, which keeps
`kv.json` small: kv rewrites the whole file on every `set`.

The `cwd` comes from the `command_started` the hook saw for that pane. When
the plugin loaded mid-command there is none, and `tern.pane.list()` supplies
the pane's current directory instead.

### The block and its clock

The Slow Commands block has two parts: "Running now", the commands at
least a second old with their elapsed times, and the history table. Its
title counts the history ("Slow Commands (12)").

Elapsed times must move, but Tern runs a block's `view` only after one of
its handlers (`init`, `key`, `event`, `resize`) or a `cx:render()` call.
The host keeps every open block's `BlockCx` from `init` (a block's `cx`
outlives the call that received it), and `schedule()` arms a one-second
`tern.timer` only while at least one
block is open and at least one command runs. The timer re-renders the
blocks and schedules itself again, so it stops by itself when the last
command ends or the last block closes, and `longrun` runs no timer while
nothing is running.

Plugin blocks get no close callback. `prune()` drops a block whose pane is
no longer in `tern.pane.list()`, but only after two seconds, because `init`
can run before the daemon lists the new pane.

Keys follow the list conventions: `↑`/`↓` or `j`/`k` select, `Enter`
copies the selected command line, `c` clears the history and `+`/`-`
change the threshold by five seconds. The dock repeats the keys and offers
Copy and Clear badges, whose `actions.click` names arrive in the block's
`event` handler as `{ev = "action", act = ...}`. The `key` handler returns
`true` for the keys it uses and `false` for the rest, as the API declares;
the current host ignores that return value, so it documents intent rather
than changing which keys reach the block.

### Opening the block

"Show slow commands" first looks for a pane in this window whose title
starts with "Slow Commands" and focuses it; otherwise
`cx:new_block("longrun.slow", nil, "tab")` opens one. `new_block` returns
`nil` when no loaded plugin on the pane's host defines the kind, for
example a window attached to a remote host where `longrun` isn't
installed, and the command toasts that instead of failing silently.

The manifest sets `palette = false` on the block, so the palette shows only
the command, not a second "New Slow Commands block" row.

### The status segment does not tick

The obvious status segment would show "cargo · 1m 12s" for the focused
pane, counting up. Tern's status formatter cannot do that, for three
reasons in how it is called:

- The result is cached per input, `{pane, cwd, program, title}`, and the
  cache is dropped only when a plugin reloads or registers something.
- The status line is redrawn when the session changes or the pane prints
  output, not merely because a plugin timer fired.
- Re-registering the formatter every second to drop the cache would also
  rebuild the keymap and the menu bar every second, and would still not
  redraw a quiet pane.

So the segment uses an input that changes exactly when the answer does:
`pane.program` is the running command's program while one runs and the
login shell's name at a prompt. The formatter returns a segment naming the
program (nothing at a prompt or in an interactive program), and clicking it
runs `plugin.longrun.show`, which opens the block where the clock is live.
See [Chrome and Styling](../guides/chrome.md) for the formatter rules.

## Limits

- Panes without shell integration report no commands, so nothing is timed.
- The program name in the segment is the first word of the command line,
  so `FOO=1 cargo build` shows `FOO=1`.
- The history and threshold belong to the daemon's machine
  (`<state>/plugin-data/longrun/kv.json`).

## Code

`plugin.toml`:

```toml
{{#include ../../examples/longrun/plugin.toml}}
```

`common.luau`, required by both halves:

```lua
{{#include ../../examples/longrun/common.luau}}
```

`host.luau`:

```lua
{{#include ../../examples/longrun/host.luau}}
```

`window.luau`:

```lua
{{#include ../../examples/longrun/window.luau}}
```
