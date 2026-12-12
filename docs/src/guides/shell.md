# Shell Integration

Tern's shell integration connects the shell in a pane to Tern with a small,
uniform bridge (and standard OSC 133 / OSC 7 marks in raw mode). Blocks,
command lenses, the native prompt, native completion,
`command_started`/`command_finished` hooks and the busy state of a pane all
come from it. Nothing needs installing: Tern hands the integration to the
shells it knows as it starts them, after your own startup files.

## Shells

| Shell | How Tern starts it integrated | Native prompt |
| --- | --- | --- |
| zsh | `ZDOTDIR` points at the integration, which reads your files from where zsh would have (a zsh with no startup files at all is left alone, so `zsh-newuser-install` still runs) | Yes |
| bash | `--rcfile` for an interactive shell, `ENV` with `--posix` for a login shell; the integration reads your profile and `.bashrc` | bash 4.1 or later (macOS's bash 3.2 keeps its own prompt) |
| fish | The integration's directory on `XDG_DATA_DIRS` (`vendor_conf.d`) | fish 4 or later |
| PowerShell (`pwsh`, Windows PowerShell) | `-NoExit -Command` after your profiles | With PSReadLine; on Windows only through the console host Tern ships beside `tern.exe` (`OpenConsole.exe`), as Windows' own drops the native prompt's messages |
| nushell | `-e` sourcing `…/tern-integration.nu`, which nu runs once it has read `env.nu`, `config.nu`, its autoload directories and, for a login shell, `login.nu` | nushell 0.111 or later (an older one keeps its own prompt, with nu's own marks) |
| xonsh | `--rc` with the integration, which reads your run control files first | With prompt_toolkit (not on Windows) |
| cmd | `PROMPT` reports the directory | No |
| WSL (`wsl.exe`) | Starts your distribution's login shell, integrated when it is bash, zsh or fish | As bash, zsh or fish |

A shell started with a command or a script (`-c`, a file) is left as it is:
only a shell that will show a prompt is integrated. So is a shell started
with options Tern doesn't know to be harmless.

With **Native prompt** on (Settings › Terminal › Prompt), Tern draws a
two-line Powerline prompt directly in the terminal. It needs no shell
theme or plugin. If you have a `.p10k.zsh` file, Tern reads its literal
segment lists, colors and icons at launch. It never evaluates shell code
to draw the prompt. Your selections in Settings › Terminal › Prompt ›
Segments take precedence; reset them to follow the file again.

Your shell edits the line itself, below the header: its key bindings,
history and `Ctrl+R` search (fzf, atuin), autosuggestions, syntax
highlighting and Tab completion all work as they do in any terminal. Tern
skips prompt renderers such as Powerlevel10k, Starship and Oh My Posh while
it draws the header, and keeps your aliases, completion definitions and
hooks. What you type while the shell starts or prepares its next prompt
waits and reaches the shell's editor once it is ready.

The native prompt also provides:

- the header shows your chosen segments (Settings › Terminal › Prompt ›
  Segments), computed off-thread from the directory, git state, tool
  versions, cloud contexts and shell state (exit status, duration, jobs);
- when you press Enter, Tern resolves aliases, single-command wrapper
  functions, `VAR=val`/`env`/`command` prefixes and absolute paths for ACP
  agent CLIs (`claude`, `codex`, `copilot`, `agy`), command-lens pager
  variables (`GIT_PAGER=cat`, `MANPAGER=cat`, …) and `ssh` terminfo
  forwarding — keeping the line you typed in your history and in OSC 133;C,
  so alias expansions and secrets never leak;
- Enter on a blank line leaves `❯` and starts a fresh prompt without
  changing the previous exit status. While a command runs, the full header
  stays visible. When the next prompt appears, the previous one shrinks to
  `❯` followed by the command you typed.

With **Native completion** on (Settings › Terminal › Programs), Tab in zsh,
bash and fish shows your shell's completions in Tern's popover; turn it off
to keep your shell's own menu (zsh's, fzf-tab). Other shells, and bash
under Git Bash or Cygwin on Windows, always show their own.

Turn **Native prompt** off (or pass `no-bridge` in `KITTY_SHELL_INTEGRATION`)
to use your shell's own prompt directly, keeping standard OSC 133
prompt/command marks, OSC 7 directory reports, window titles and cursor
shape.

### Asking omp with `?`

In any shell running Tern's native prompt, type `?` followed by a question
and press Enter: `? find the biggest files here`, `? why did that fail`. A
`?` on its own does nothing. The shell runs nothing and keeps the question
out of its history; the reply glows under your prompt while omp works, and
Escape cancels it:

- omp's thoughts stream in italics, then fold to *Thought for 1.2s*;
- a question omp needs answered shows in bold; reply with another `?` line;
- an answer shows in bold, and that's the end of it;
- a command omp proposes shows in a card with what it does. Enter (or
  **Use**) puts it on your shell's line to run or edit; type `?` and what
  to change instead, and omp proposes again. Escape dismisses it.

omp sees the directory, the shell, and the last command you ran with its
exit status; it may read and search files there, but runs nothing. It uses
the `@smol` model with low thinking: set `TERN_ASK_MODEL` and
`TERN_ASK_THINKING` to change them. The same exchange is `tern ask QUESTION`
in any shell, which prints a command you take rather than placing it on
your line.

### nushell

nushell needs nothing in its configuration. The integration turns off nu's
own prompt marks, directory and title reports
(`$env.config.shell_integration.osc133`, `osc7`, `osc9_9` and `osc2`) in
favor of Tern's bridge (or raw OSC 133 / OSC 7 marks when `no-bridge` is
set). The native prompt needs nushell 0.111 or later; an older nushell keeps
its own prompt, with nu's own marks, directory and title reports turned on.

## Detecting Tern from a shell

### Environment variables

| Variable | Set in | Holds |
| --- | --- | --- |
| `TERM_PROGRAM`, `TERM_PROGRAM_VERSION` | Every pane's program | `tern` and Tern's version |
| `TERN_PANE`, `TERN_PANE_SOCKET` | Panes Tern's session daemon starts | The pane's id, and the daemon's socket `tern` commands talk to |
| `TERN_WINDOW_KEY` | Panes the daemon starts | The window the pane was opened in (empty: the first) |
| `TERN_IDENTITY` | Panes the daemon starts | Who started the pane, as JSON: the chain of people and machines from the keyboard to this user (what `tern whoami` prints) |
| `TERN_EXE` | Every pane | The `tern` executable that started it |

`TERM_PROGRAM=tern` is the check to use from a startup file:

```sh
if [ "$TERM_PROGRAM" = tern ]; then
	# set up what only makes sense in Tern
fi
```

`TERN_IDENTITY` is for access decisions and audit (`tern whoami`, remote
panes), not detection: it says who started the pane, and like every
variable it is inherited by whatever runs below the pane, while
`TERM_PROGRAM` is also set by every other terminal that names itself, so
it changes when one starts in a Tern pane.

No variable can say what terminal is drawing your output now: a `tmux` or
`screen` session started in Tern keeps its environment when you reattach
it from another terminal, and `ssh` carries none of these unless the server
accepts them (`TERM_PROGRAM` is sent when the server's `AcceptEnv` lists
it).

### Asking the terminal

To know for certain, ask the terminal itself with the surface protocol's
[`hello`](../protocol/handshake.md): Tern answers it with `"term":"tern"`
before the reply to the `ESC [ c` every terminal answers, so a terminal
that isn't Tern costs nothing more than that reply. For a POSIX shell:

```sh
in_tern() {
	[ -t 0 ] && [ -t 1 ] || return 1
	saved=$(stty -g) || return 1
	stty raw -echo min 0 time 10
	printf '\033_tsp;q;{"q":"hello","v":[1]}\033\\\033[c'
	esc=$(printf '\033') reply=
	while byte=$(dd bs=1 count=1 2>/dev/null) && [ -n "$byte" ]; do
		reply=$reply$byte
		case $reply in *"$esc[?"*c) break ;; esac
	done
	stty "$saved"
	case $reply in *'tsp;r;'*'"term":"tern"'*) return 0 ;; esac
	return 1
}
```

Tern answers only while **Native program surfaces** is on (Settings ›
Terminal › Programs). Inside tmux, follow
[Inside tmux](../protocol/handshake.md#inside-tmux) instead. A terminal
that answers nothing within a second reads as not Tern.

## The environment capture

Programs Tern starts other than your prompt (agent blocks, omp, `git` for
the file and git views) start from the environment your prompt would have:
the `PATH`, the XDG directories and every variable your startup files
export. On macOS and Linux Tern learns it by running your login shell in
the background, once per Tern process (again until it answers):

```sh
$SHELL -l -i -c 'printf MARK; /usr/bin/env -0; printf MARK'
```

It is a login shell and an interactive one, so it reads the same files as
your prompt (`.zprofile` and `.zshrc`, `.bash_profile` and `.bashrc`,
`config.fish`, `env.nu` and `config.nu`) and `[[ -o interactive ]]`,
`case $- in *i*)` and `status is-interactive` are all true there. It runs
from your home directory, without a terminal (its input is `/dev/null`, in
a session of its own), gets 3 seconds the first time and 10 after, and is
stopped with everything it started once it has answered. What it prints
outside the marks is ignored. On Windows there is no capture: programs
start from the user's environment as the registry has it.

Tern sets `TERN_ENV_CAPTURE=1` for that shell and for no other, and leaves
it out of what it captured. Skip in it what only a prompt wants, such as
starting an SSH agent that asks for a PIN:

```sh
# ~/.bashrc or ~/.zshrc
if [ -z "$TERN_ENV_CAPTURE" ]; then
	# start or unlock ssh-agent, gpg-agent, a password prompt…
fi
```

```fish
# ~/.config/fish/config.fish
if not set -q TERN_ENV_CAPTURE
	# …
end
```

```nu
# config.nu
if ($env.TERN_ENV_CAPTURE? | is-empty) {
	# …
}
```

Whatever such a block exports then doesn't reach the programs Tern starts
from the capture (an `SSH_AUTH_SOCK` your session already has does: Tern
passes it on as it is). A Tern too old to set `TERN_ENV_CAPTURE` can be
told apart by the missing terminal: `[ -t 0 ]` is false in the capture and
true at a prompt.

On macOS and Linux every program Tern starts, your prompt included, runs
the `tern` of the Tern that started it: the folder of its executable
(`Tern.app/Contents/MacOS` on macOS) goes first on `PATH`, unless that
`PATH` already runs the same `tern` (a package's `/usr/bin/tern`, the link
Tern made). A `tern` link to another copy of Tern, or none at all, makes
no difference, and the shell integration puts the folder first again after
your startup files.
