# Agents and Carly

## Agent blocks

An agent block runs a coding agent as a chat. **New agent block** ⇧⌘A
(Ctrl+Shift+A) opens one; Settings › General › Tabs and splits › New tabs
and splits open can make every new tab and split an agent block too.

Settings › Agents › Default sets which agent agent blocks run (omp unless
you pick another) and where a new agent block goes.

### omp

omp is the agent Tern is built around: in Tern it draws its conversation
natively (Settings › Terminal › Programs › Native program surfaces).
`tern plain omp` runs it with its own terminal interface once, in any shell;
in zsh, bash, fish and nushell `TERN_TSP=0 omp` does the same. Both work
for an agent that would open as an ACP chat too (`tern plain claude`).
**Install omp** installs the newest stable omp, keeps it up to
date in the background and makes it the `omp` in every Tern terminal;
**Check for omp updates** checks now and **Stop managing omp** leaves it to
you.

How chats read is under Settings › Agents › Chat, and in the palette:
**Chat style: Reader**, **Chat style: Spine**, **Chat style: Console**,
**Fold work** (tool calls and thoughts under one "Worked for …" head, one
line per step, instead of each call on its own), **Fold thinking** (a thought
as a "Thought for 5s" row that opens into its steps, instead of in full) and **Edits: inline or split**. Settings also has **Fold finished work**: a finished run reads as its "Worked for …" head and tool icons alone, its steps listed when you click the head; and **Thought lines**: how many lines (1 to 5, 1 by default) a folded thinking step shows before it is cut off. **Jump to start of reply** ⌘↑ (Ctrl+Shift+Z) goes back to the
start of the answer.

Hover the **+ / −** count beside **Working** or **Worked** for a tree of
affected files and their line counts. Click it to review all the edits that
run recorded. Select a file in the tree to read its diff, or press `[` and
`]` to move between files. The review stays as it was when opened, even if
the agent keeps editing; it does not read or change your working tree.

**Copy link to chat** ⌥⇧⌘C (Ctrl+Alt+Shift+C), in an agent chat's
right-click menu and its tab's, copies a `tern://omp?…` link to that
chat; notes that keep rich text get it named after the chat. Opening the
link later brings Tern forward on the chat, in whichever tab, session or
window it has moved to. Once its block has closed, the link resumes the
session in a new tab: omp's with `omp --resume`, another agent's in the
folder it worked in, after asking you.

### Other agents (ACP)

With Settings › Agents › ACP chats › Open agent commands as ACP chats on,
typing `claude`, `codex`, `copilot`, `agy` (Antigravity), `vibe` (Mistral
Vibe, through the `vibe-acp` it installs), `opencode` (OpenCode 2.4 or later)
or `pi` (Pi, through the `pi-acp` adapter Tern installs) in a new Tern shell
opens that agent in Tern's chat over ACP, even through an alias, a wrapper
function, `env`, `command` or a full path (`vibe`'s and `pi`'s run as typed);
`tern plain claude` or `TERN_TSP=0 claude` runs its own interface. The chat
takes the agent's interactive flags as typed: the session to open (`-c`,
`--resume` with an id, a name to search for, or
nothing for the session list, `codex resume`), a first prompt, the model,
effort and mode, permission flags such as `--dangerously-skip-permissions`
or `codex --yolo` (`opencode --auto` allows each request once without
asking), extra directories, and the flags the agent applies
itself (`claude --append-system-prompt` or `--allowedTools`, `codex -c`,
`copilot --allow-tool`, `agy --sandbox`). Non-interactive and other
commands, such as `claude -p` or `codex exec`, run the agent's own
interface. Settings › Agents › Custom agents adds any command that
speaks ACP over stdio, and Settings › Agents › MCP servers gives agents in
Tern's chat more tools. Pi is an exception: `pi-acp` does not connect MCP
servers to Pi, so Settings › Agents › MCP servers adds no tools to a Pi chat.

The chat offers what the agent behind it can do, so some things differ:

| Agent | What it doesn't offer |
| --- | --- |
| Claude Code | Stopping a background command from its card, messaging a subagent |
| Codex | Messaging a subagent, a view of what fills the context; deleting a session archives it instead |
| Copilot | Messaging or stopping a subagent, usage widgets, copying a session up to a message |
| Antigravity | Messaging or stopping a subagent, a view of what fills the context |
| Mistral Vibe | Messaging or stopping a subagent, a view of what fills the context |
| OpenCode | Copying a session up to a message, a view of what fills the context; stopping work it started by itself while a subagent or command still runs in the background |

To report a problem with Tern, or suggest something, from the chat where it
came up, turn on Settings › Agents › MCP servers › Let agents draft feedback
to Tern (the question a first `claude` or `codex` asks offers it too) and ask
the agent in a new chat. What it writes opens as a draft in Tern's report
dialog: edit it, add a screenshot or Tern's log if you like, and send or
cancel it. The agent can't send it, and the draft holds only what the agent
wrote, not the chat or the terminal's output; Tern adds its version and your
system's details. It works in chats on remote hosts too, once Tern is updated
there and here, but not from a window on a phone. An agent running its own
interface, or omp, doesn't get the tool. A Tern built as a distribution of
one's own sends no reports: there the dialog saves the draft in the logs
folder.

When Tern reopens a Copilot or Antigravity chat after a restart, the agent
gets the flags it was started with again, such as `--sandbox`. MCP servers
given as JSON to Copilot's `--additional-mcp-config` are not saved, as they
can hold credentials, and neither are the permissions given alongside them
(`--allow-tool`, `--yolo`): Copilot asks again. Put the servers in a file
(`--additional-mcp-config @mcp.json`) to keep both. A chat whose flags can't
be saved, because they are too long or Tern runs as root or administrator,
doesn't go back to its session by itself: resume it yourself.

A new chat starts on the model and thinking level you last picked with that
agent in Tern. A model or effort flag goes first, for that chat only. Until
you pick a model, or once the agent no longer offers it, the agent's own
default applies (for Antigravity, the model saved by `agy`). Tern never
changes the agent's settings, and reopening a chat doesn't apply your last
pick to it.

After one of these agents was updated, the next new chat with it opens with
a **What's New** card: the release notes since the version you last used,
folded by kind. Type `/changelog` to see the notes of the installed version
and the four releases before it at any time; an agent with a `/changelog`
command of its own runs that instead. A chat shows one such card: a new one
replaces the last. The notes come from the agent's public repository
on GitHub and are only shown to you, never sent to the agent. Turn the card
off with Settings › Agents › ACP chats › Show What's New after an agent
updates; then nothing is downloaded unless you type `/changelog`. Claude
Code's card also stays away while `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`
is set.

Once a day a new chat also has its agent look for a newer version, with the
updater the agent came with, and says so when it installed one. The chat goes
on with the version it started with; `/restart` or the next chat uses the new
one. An agent stays as it is when its own settings turn updates off
(`DISABLE_AUTOUPDATER` for Claude Code, `check_for_update_on_startup` for
Codex, `autoUpdate` for Copilot, `update` for OpenCode,
`enable_update_checks` for Mistral Vibe) or when Homebrew installed it; update
it yourself from the Updates page of `/settings`. To turn this off for every
agent, use Settings › Agents › ACP chats › **Update agents automatically**.

Turn on Settings › Agents › ACP chats › **Show errors after an edit** to see
what a [language server](files.md#language-servers) finds wrong with a file
the agent edited: the count and the errors and warnings show on the edit's
card, and go once the file is edited again. It uses the servers installed on
the machine running the chat that Settings › Files & Editor › Language Servers
allows, one per project however many chats edit it. It is off by default
because a server reads the whole project when it starts, and some, such as
`rust-analyzer`, also build it. New chats follow the setting.

These agents are written for a terminal and tell their models so. With a
session's first message Tern adds that its chat draws Markdown and typesets
LaTeX math, so formulas come as `$…$` and `$$…$$` rather than as plain text
in a code block. You don't see the note, and it is sent again after the agent
compacts its context. Settings › Agents › ACP chats › **Ask agents for
Markdown and LaTeX** turns it off.

A chat is named for its tab and the sessions list. Most agents name a session
once, from its first message, and some not at all; Tern asks the agent for a
name when it gave none, and every five messages whether the name still fits
what the conversation is about. The question goes to a session of its own,
deleted afterwards, on the cheapest model the agent offers from the provider
the chat uses, so it costs a fraction of a cent and stays out of the
conversation and its usage; an agent whose models all cost more than a few
cents a question isn't asked. `/rename NAME` names the chat yourself, and
Tern leaves that name alone until you run `/rename` by itself, which asks for
a new one at once. Settings › Agents › ACP chats › **Name chats
automatically** turns the asking off.

### Writing a message

While an agent works, Enter and **Send** queue your message for the next
turn. Press Ctrl+Enter to steer the current turn immediately. If an ACP
agent cannot take a message mid-turn, Tern stops the turn and sends the
message next. An idle chat sends immediately either way. Alt+↑ takes the
last waiting message back to edit.

- **Shell commands**: `!git status` runs a command in the chat's folder, and
  the agent gets its output with your next message. `!!git status` keeps the
  output to you. One runs at a time, for up to ten minutes; Esc stops it.
- **Files**: `@` finds files and folders; pick a folder to look inside it. In
  a Git repository, Tab switches between all files and the changed ones.
- **Long pastes** (over 10 lines or 1,000 bytes) fold into a label. Click it
  to read or change the text. The agent gets all of it.
- **Secrets**: paste an API key, a token, a private key or a URL with a
  password, and Tern asks about it before it reaches your draft. Press Enter
  and the draft gets a name such as `$GITHUB_TOKEN` in its place; the agent's
  commands read the secret as that variable, and the model is told to use the
  name. Leave the name blank and the secret lasts until the chat closes. Type
  a name and it is kept in your system's keychain: any chat whose message
  names it gets it. Esc, or **Not a secret**, pastes the text as it is.
  `/secrets` lists the names you keep. This keeps a secret out of the
  conversation, not out of a command's output: a command that prints the
  variable shows it to the model. It works on macOS and Linux, where the
  agent runs its commands in bash or zsh.
- **Images**: paste or drop them, or type the path of an image file. Click a
  thumbnail to draw on it before you send. Audio and video files attach too.
- **Dictation**: hold Space, speak and let go. The text goes into your draft
  and isn't sent. It works in desktop windows, uses the speech-to-text of the
  omp on this computer and is off while Carly's voice is on.
- **Spelling**: misspelled words are marked; right-click one for corrections.
  In the browser nothing is checked.
- **Vim**: turn on Settings › Agents › ACP chats › **Vim keys in the message
  box**. Esc goes to normal mode, and Enter sends in any mode.

### Going back and branching

Right-click a message or an answer, or long-press it on a phone:

- **Copy message** or **Copy reply**.
- **Edit & resend** puts your message back in the message box, its files
  included, and drops what came after it.
- **Retry turn** sends it again from there.
- **Rewind to here…** shows the conversation with what would go dimmed. ↑ ↓
  move, ← → jump between your messages, F filters them, Enter goes back and
  Esc leaves. Esc twice with an empty message box opens the same page.
- **Fork from here** opens the conversation up to there in a new pane.

Stop a running turn first to edit, retry or rewind. **Undo** on the line a
rewind leaves brings everything back until you send the next message. Going
back changes the conversation only: files the agent edited stay as they are.
With Copilot and OpenCode, and with any agent that can't copy a session up to
a message, Tern starts a new session and tells the agent what was said until
then.

A failed turn offers **Retry**, **Copy error** and **Change model**.

### Plans, questions and permissions

What an agent asks can come up while you are doing something else. In its
first 0.4 seconds it takes no key or click but one that turns it down. If the
message box holds something you have not sent, it keeps the keys: go on
writing and send it, and the question stays open. Press Esc or click in the
question to answer it.

**Permissions.** The request shows the whole command, every other input and
all file changes. Enter allows it once, Esc rejects it and 1–9 pick a button.
Press R to reject it and say why, or E to change the command: that rejects
the request and sends the agent your version, and the agent asks again before
it runs.

**Questions.** Several questions come under a tab each, with a **Review** tab
at the end. Space or a number picks an answer, N adds a note where the agent
takes one, Tab moves on and Ctrl+D declines. Alt+H hides the questions until
you are ready. Sending a message instead skips them, unless they came up while
you were writing. Esc cancels them.

**Plans.** A plan opens as a document with its contents beside it. Edit it in
place or select text to comment. **Approve and execute** runs it on the model
you pick; the arrow beside it has the agent's other ways to approve and, for
agents with a `/compact` command, **Compact, then execute**. With comments,
Enter sends them back instead (**Refine**). **Keep planning** turns the plan
down, and Esc puts it aside to decide later; one that comes up while you are
writing waits there too. `/plan-review` opens the last plan again.

### Subagents and background commands

Each subagent gets a card above the message box with its current step, time
and, where the agent reports them, tools and tokens. Click a card for a closer
look, double-click it to follow its conversation, or right-click it for what
else you can do. `/agents` lists them all, with an **Activity** page. In a
subagent's conversation, click **Task** to find its launch in the main chat,
or **Back** or Esc to return to your draft; the agent keeps working. The
cards fold into dots once nothing runs or failed.

Only OpenCode lets you message a subagent or switch its model. Elsewhere the
conversation is read-only, and you can only ask the main agent. **Stop** shows
on a card when the agent allows it. For Antigravity, Tern reads the
transcripts, and the pictures the subagents looked at, saved on the machine
running the chat.

Claude Code and OpenCode go on by themselves with what a subagent reports. When
one of them answers you while a subagent still works in the background, its tab
keeps showing work, and you can write to it meanwhile. The chat counts as
finished, and you hear so, once the agent has taken up the last report, or ten
seconds after it when the agent has nothing to add. A command left running in
the background, such as a development server, doesn't keep a chat from
finishing.

Commands running in the background get a card too, with their latest output.
When one ends, a line in the chat says how it went; a failed one keeps its
card until you put it away. OpenCode's can be stopped from the card or from
`/jobs`, as can any command an agent runs in Tern's own terminal. Claude
Code's can't: ask Claude to stop it.

### Commands and shortcuts

Type `/` for the list. A command shows only when the agent supports it, and
the agent's own commands follow Tern's. If both have one of the same name,
`/name` is Tern's and `//name` the agent's. `/changelog`, `/add-dir` and
`/remove-dir` are the exception: the agent's own replaces Tern's. After a
command, the message box shows what can follow it, and lists the words it
takes as you type one (`/effort ul`). Enter runs a command typed in full and
completes one that isn't. The message you write after `/new`, `/fork` or
`/retry` stays in the message box, as does a line Tern can't make out.

`/help` looks them up: every command of the agent's own interface with what it
does, what it takes and a link to the agent's documentation, by what it is
for. Type to search their names and explanations, press Tab for the next
group, and Enter to put one in the message box. Dimmed ones do nothing in
the chat: only the agent's own interface has them, the agent dropped them, or
your version, plan or model doesn't offer them. Type one of those and the chat
says so rather than send it to the model as a message; where Tern has a
command for the same, that runs instead (`/resume` opens `/sessions`).
`//name` sends it as it is.

| Command | What it does |
| --- | --- |
| `/agent` | Switch to another agent |
| `/model [NAME]` | Choose the model |
| `/effort [LEVEL]` | Change the thinking level |
| `/fast`, `/ultrafast [on\|off]` | Answer faster for more usage, where the agent and the model offer it |
| `/ultracode [on\|off]` | Have Claude Code work with workflows of subagents in this session |
| `/mode [NAME]` | Choose the mode, such as plan mode |
| `/settings [PAGE]` | Change the session's options and the agent's [own settings](#agent-settings), or update the agent; other words are searched for |
| `/config` | Pick an option for the current session |
| `/sessions` | Open an earlier session |
| `/new` | Start a new session |
| `/fork` | Copy this chat into a new pane |
| `/rewind` | Go back to an earlier message |
| `/retry` | Send the last message again |
| `/btw QUESTION` | Ask a side question that stays out of the conversation |
| `/plan-review` | Read, comment on or execute the last plan |
| `/agents` | Show the subagents |
| `/jobs` | Show running commands and subagents with their output |
| `/context` | Show how full the context is. Claude Code and Copilot can also tell what fills it |
| `/usage` | Show what is left of your quotas |
| `/session` | Show the session's id, folder, model, tokens and cost |
| `/rename [NAME]` | Name the chat; alone, have the agent name it again |
| `/copy` | Copy the last answer; `/copy pick` chooses a message or code block |
| `/export [FILE]` | Save the chat as Markdown |
| `/secrets` | List the secrets you keep; `/secrets forget NAME` removes one |
| `/move FOLDER` | Move the chat to another folder |
| `/dirs` | Show the folders the session can reach |
| `/add-dir FOLDER`, `/remove-dir FOLDER` | Add or remove one |
| `/delete` | Delete this session, after asking, and start a new one |
| `/log` | Show the messages exchanged with the agent |
| `/changelog` | Show the agent's release notes |
| `/login`, `/logout` | Sign in to or out of the agent |
| `/help [WORDS]` | Look up what can be typed |
| `/quit`, `/exit` | Leave the chat |

Press `?` in an empty message box for every shortcut, the text editing ones
included. These use Ctrl and Alt on a Mac too, where Alt is ⌥. If ⌥ types
characters with your keyboard layout, set Settings › Keyboard › Option as Alt.

| Shortcut | What it does |
| --- | --- |
| Enter, Ctrl+Q | Send now when idle or queue while the agent works |
| Ctrl+Enter | Send into the running turn |
| Shift+Enter, Alt+Enter, Ctrl+J | New line |
| ↑ ↓ | Move between lines, then through earlier messages |
| Ctrl+R | Search the messages you sent, by text, folder or day |
| Ctrl+G | Edit the draft in Tern's editor; with an empty one, in `$VISUAL` or `$EDITOR` |
| Alt+Shift+L, Alt+Shift+C | Copy the current line, or the whole draft |
| Alt+↑ | Edit the last waiting message |
| Esc | Stop the turn; twice, clear the draft |
| Alt+M | Next mode |
| Alt+P | Choose the model |
| Ctrl+P | Next recently used model |
| Shift+Tab, Alt+T | Next thinking level |
| Ctrl+O | Show or hide every tool's output |
| Ctrl+Shift+O, Alt+Shift+O | Show or hide tool activity (on a PC only Alt+Shift+O, as Ctrl+Shift+O splits the block) |
| Ctrl+T | Show or hide thinking |
| Alt+Shift+T | Show or hide the to-do list |
| F5, Alt+R | Retry the failed turn |
| Alt+A | Show the subagents |
| Ctrl+C | Clear the draft, else stop the turn; twice, leave the chat |
| Ctrl+D | Leave the chat, when the message box is empty |

### Sessions

`/sessions` lists the agent's sessions in the chat's folder, and Tab those in
every folder. The list says which ones are open or running. Enter opens one;
stop a running turn first.

- F2 renames the session, and Alt+K pins it to the top (Alt+Shift+K unpins).
- Alt+A archives it: it leaves the list and stays with the agent.
  Alt+Shift+A shows the archived ones, where Alt+A restores one.
- ⌫ deletes it, after asking, if the agent can delete sessions. Codex archives
  it instead, and `codex unarchive` brings it back.

Start a new session before you archive or delete the open one.

OpenCode reopens a session only in the folder it belongs to. A chat restored
in another folder follows its session to that one. Moving an open chat to
another folder starts a new session there and names the folder that has the
old one.

A session you open again goes on with the model and thinking level it was left
on, and with the speed and Ultracode if you set them in it. The rest follows
the agent's settings, as in a new chat.

### Agent settings

`/settings` opens the agent's settings in pages. The first has the options of
the current session, the last ones its MCP servers, its updates and the files
behind them. Those between are the agent's own, named and sorted as in its apps
and documentation, with the settings a chat in Tern goes by: Claude Code has
pages for its sandbox and for agents and workflows, Codex for its environment
and personalization, OpenCode for the roles of its models. An agent you added
yourself has its session options only. Type to search all pages, and press
`Tab` for the next one. The link at a page's end leads to the agent's
documentation.

- **Save to** picks the file a change goes to: yours for every project, the
  project's shared one, or your own for this project where the agent has one
  (Tern keeps that out of Git when it makes it). A setting the agent ignores in
  a project's file isn't offered there, and one another file has the last word
  on says which.
- A dot marks what the file sets. **Reset** takes the setting out of the file,
  so that the agent's default applies. What no control can show, such as a
  policy you wrote yourself or a setting under the name an older version of the
  agent had for it, is left to the file: **Edit** opens it.
- Rules, folders and variables have a row each. Type a new one in **Add**. A
  permission rule goes to the allowed ones unless it starts with `ask` or
  `deny`, and the menu on its row moves or removes it.
- Tern changes that one setting and leaves comments and everything else in the
  file as they are. It doesn't write to a file with a syntax error; open it
  with **Edit** to fix it.
- The options of the current session apply at once. Everything else applies to
  new chats; **Restart**, which shows after a change, or `/restart` applies it
  to the open one.
- **MCP servers** lists the servers in the agent's own files; turn one off or
  remove it from the menu on its row. To add one, write its name and then its
  command or address, as for the agent's own `mcp add`:
  `github npx -y @modelcontextprotocol/server-github` or
  `docs https://example.com/mcp`. Put `-e KEY=VALUE` before the name to set an
  environment variable and `-H 'NAME: VALUE'` to send a header; the agent's
  file keeps both as plain text, and the list doesn't show them. Claude Code
  remembers for each project which servers are off, and asks before it first
  uses one from a project's `.mcp.json`. For servers every agent gets, use
  Settings › Agents › MCP servers.
- **Configuration files** opens the files themselves in Tern's editor, with
  the agent's instructions (`CLAUDE.md`, `AGENTS.md`). Settings without a
  control, such as hooks, are changed there.

### Chat settings

Under Settings › Agents, beside those above:

- **ACP chats › Show Claude's thinking** shows a summary of Claude's
  reasoning.
- **ACP chats › Fold tool output** shows only the first lines of commands,
  edits and searches.
- **Chat status bar** chooses the facts under the message box and their order:
  account, usage limits, tokens, cache hits, time worked, speed and cost. An
  agent that doesn't report one leaves it out.
- **Status lights** sets the color of each state in the Agents sidebar and on
  tabs.
- A group per agent has **Open … as an ACP chat** and **Use …'s own file and
  terminal tools**.

### Sending a chat to the cloud

**Send to cloud** and **Bring back from cloud** are in development builds only
for now: a Tern built from source offers them, a release does not.

**Send to cloud**, in the palette and a tab's menu, moves a tab of this
computer to a cloud machine, its Git checkout and chats included. Settings ›
Hosts › Cloud sets who runs the machine. **Bring back from cloud** returns the
tab, then discards the machine or keeps it paused.

OpenCode keeps its session. Claude Code, Codex and the others open a new one
there that gets the conversation as text, without tool calls and attachments.
Their sign-ins don't travel: if the agent isn't installed or signed in there,
the chat shows the conversation and says what is missing.

`/btw` and a question asks the agent on the side. A copy of the session
answers in a note where you asked, with the chat's model, settings and
attachments, in a mode that changes nothing where the agent has one; the chat
itself never sees the question or the answer. What the copy would need your
approval for is declined. Each question starts from the chat as it is, not from
earlier side questions. It works with every agent that can copy a session.
While a turn runs, Antigravity copies the chat as it stands; with Claude Code,
Codex and Mistral Vibe the copy ends with the turn before, and with other
agents you ask once the turn is over. Where Tern can't ask, it says so and
sends nothing to the chat.

### Usage widgets

Open a chat, then choose **Edit widgets…** in the palette and add its
usage widget. You don't need omp. Tern uses the limits the agent reports
over ACP, including from custom agents and chats on remote hosts. Both the
window and the host running the chat need this version of Tern. An older
chat can keep running; reopen it after upgrading to share its readings.

Claude Code, Codex and Vibe report their limits; Codex's are the plan's
5-hour and weekly ones. Claude Code and Codex do so through an adapter Tern
installs. If theirs are missing, look for **Update** beside **Command line
tool** in the agent's group under Settings › Agents. Antigravity needs version
1.6.1 or later: Tern runs its `agy usage` command when the chat opens and
after a turn if the reading is over five minutes old. Copilot has no widget;
it tells its usage only when you press **Send /usage** in the `/usage` panel.

Tern also runs `omp usage --json` on each connected remote host while a
usage widget shows, when both sides have this version of Tern. A widget
shows one reading, never a sum across hosts or accounts, because two hosts
may be signed in to the same account. It picks, in order:

1. omp on the focused pane's host
2. omp on this machine
3. the newest open agent chat
4. omp on another connected host

A reading from a remote host names that host. The reading is the
provider's, not necessarily the account the focused pane uses. When a chat
closes or a host drops off, its reading dims and stays available for up to
a day from when it was read.

### When an agent needs you

An agent that waits for you (an approval, a question, a plan to review, a
sign-in) and a command that failed stay as cards at the window's top right
until they're resolved, one stack per kind with how long each has waited.
Click a stack to unfold it; hover a card for **Options**, **›** to open it
in place and answer there, or **×** to put it off for later. A click on a
card brings its pane up over the tab you're in, a double click goes to its
tab. What finished shows as a passing banner instead. What an agent started
by the chat you're in asks stands over that chat's message box instead of on a
card.

⇧⌘I (Ctrl+Shift+I) moves the keys to the cards: ↑↓ move, Space unfolds a
stack or opens a card, Enter picks (Allow once, an option, a reply), 1–9
pick an option, ⌫ puts a card off, O opens its Options and Esc steps back.
A card allows a request with one key only when all of it is in view. Otherwise
Enter or a number opens the card, where you can scroll through the whole
request before you answer.
⇧⌘I again opens the Notification Center: everything that needs you, what's
working now and earlier notifications, grouped per tab. **Peek next
waiting** ⇧⌘U (Ctrl+Alt+U) brings up the pane that has waited longest.

While Tern is in the background, an agent waiting for you, or finishing its
turn, can post a system notification: Settings › Agents › Notifications ›
Needs attention and Turn finished. On a paired phone they arrive as
notifications; see [Remote Hosts and Phones](remote.md#phones-and-tablets).
**Sound while Tern is in front** there (off by default) plays a sound
instead while you are in Tern, for the same agents, unless you are already
in their pane.

**Password needed** there (on by default) has a command that stops to ask
for a password, such as an install that reaches `sudo`, call for you the way
a waiting agent does: a card at the top right, a mark on its tab and, while
you are elsewhere, a system notification. It does so once the prompt has
rested for two seconds without you in its pane. Tern goes by the terminal
hiding what is typed, which it never reads, and by a prompt that ends in a
colon. Muted tabs stay quiet. A prompt inside an SSH or tmux session goes
unnoticed, and so does any in a pane that runs on Windows. A phone hears of
one while Tern is open there; it is not pushed to a closed app.

On macOS, turn on Settings › Agents › Notifications › Dock badge to count
panes with unread requests for input, finished turns or failed turns across
Tern's windows. Each pane counts once. The badge follows the Notification
Center and works even when system notifications are off.

With Settings › Agents › Notifications › Bring to the middle on (it is off by
default), an agent in another tab or session that starts waiting for you comes
to the middle of the window over the tab you are in, with the keys, so you can
answer it there. Once it no longer waits it goes back where it was. Esc (or
its bell button) leaves it in the Notification Center for later, a click on
the dim around it puts every one off, and its tab button or a double click
on its header goes to it. Several that wait at once stack, the next ones'
cards peeking out
above the front one; click one to bring it forward. While you type, a new one
waits for a pause first.

## Hand off a conversation

Type `#` and choose **Hand off** beside an agent under **New chat**, or
highlight the agent and press Shift+Enter. To choose an earlier stopping
point, right-click a message and choose **Hand off through this turn**.

Tern opens a new chat on the selected machine. On the same machine it
inherits the source folder. On another it starts in the last folder used
there. The new chat shows the source and the last included turn above the
composer. You can choose a model there before sending your first message.

That message carries up to 16,000 bytes of history from completed turns,
including the initial request, latest plan, recent replies, file edits and
command status. Tern assembles this locally. The original chat stays open.

## Delegate and reference chats

Type `#` or `＃` in a native chat composer and keep typing to filter by
name, machine or chat title. The menu lists agents on the current chat's
host first, then agents on other connected hosts, then up to six recent
chats. Click a row or use the arrow keys and Tab or Enter. Escape dismisses
the menu and leaves your text in place.

- Pick an agent to name it in your message: `#codex` on this machine,
  `#devbox/codex` on another. Typing or pasting the name works too.
- Under **Existing chats**, click **Delegate** beside an open chat or highlight
  it and press Shift+Enter. Type the task after the inserted chat name and
  send your message. Enter asks your agent to queue the task. Ctrl+Enter
  asks it to steer the running turn in that chat.
  Click the chat title or **Reference** to let the agent read its latest reply.
  A chat on a remote host lists the chats on that host, and those on your
  other machines once Settings › Hosts lets it use them.

Your message goes to the chat you are in, word for word, with a short note
on how to call the agents you named. That agent decides what each one does,
so you can write "`#claude` designs it, `#codex` builds it" in one message. A
`#` that names no available agent, such as `#123`, is ordinary text.

The agent starts the others with `tern agents start`, each in a chat of its
own that the Agents sidebar shows under the original (**Show/hide agents** in
the palette). A child chat gets a tab in the top bar once you open it. The tab
stays until you close it, which only takes it off the bar: the chat goes on
under its parent in the Agents sidebar. Use **Back to parent chat** above the draft to return one level, or press
Escape with an empty draft while the child is idle. On a phone, use Back
in the top bar or swipe from the left edge.
Each also has a card above the message box of the chat that
started it. Click the card to open the chat, or, while it waits for you, to show
what it asks. Right-click it to send a message, switch the model, stop the turn or
finish and archive the task. For a running task, choose **Queue** (Enter),
**Steer** (Ctrl+Enter) or **Stop and send**. The agent can ask to be woken
when they finish, need an approval or stop making progress, and then reads
their replies itself. Tasks keep running when you close the window. Tern
wakes the original chat once you open it again. A machine whose Tern is too
old to keep tasks forgets them with the window (`window only` in `tern
agents hosts`).

- An agent can read, message, answer, watch and stop every open chat on its
  machine, not only the tasks it started. It can archive only its own tasks.
  To the chat it works for it can leave a message, which says who wrote it; on
  another machine only once Settings › Hosts lets it use that one.
  The agents it starts can start others, which can start none, and one chat
  runs at most sixteen tasks at once.
- A Tern window has to be open: it starts the agents, gives them their messages
  and wakes the chat that asked. With none open, agents at work go on, and the
  rest happens once you open one.
- When an agent writes to a task whose chat you closed, or that was archived,
  Tern opens the chat again in a tab of its own, with all that was said in it.
  A chat you opened yourself keeps its own settings then.
- A task stands as its chat does. Stop an agent in its chat and go on there
  whenever you like: the task runs again, and ends with what comes of it. The
  agent that started it hears that you stopped it, and hears again once there
  is a result. If you only talk on after a task is done, it isn't woken, and
  reading the task gives it the latest reply with a note that you wrote there.
  What it had queued behind a turn you stopped, or that failed, waits until it
  writes again or you go on there.
- A Claude Code or OpenCode task isn't over while subagents of its own still
  work in the background. Commands it left running there, such as a build or a
  development server, don't keep a task open: the agent that started it is told
  how many still run. When Claude Code or OpenCode goes on by itself once such
  a command is done, the task runs again and the agent that started it hears how
  that ends, unless you wrote in the chat in between.
- The agent that started a task is woken for its permission requests and
  questions and answers them: it can refuse with a reason, allow once or, as
  you can, allow for longer. You can still answer first, in the sidebar or the
  task's chat. Tern notifies you only when a request is left to you, or has
  waited for half a minute while you are in another app.
- When it's your turn, the request stands over the message box of the chat that
  started the task, exactly as the task's own chat shows it: allow, refuse with
  a reason, change the command or fill in the form there, and go on writing
  below it. That is when agents don't answer approvals, when Tern can't tell
  all of a request, and when the agent that started the task hasn't answered
  and rests or is busy with something else. The arrow puts the request aside,
  and its card brings it back. A sign-in still needs the task's own chat.
- To answer everything yourself, turn off **Agents answer
  approvals** in Settings › Agents › Agent delegation. The switch of the window
  that shows the chats counts, also for agents on remote hosts.
- The Agents sidebar shows all of a request before you answer it: the whole
  command, every other input and the changes to each file. When Tern isn't
  told all of it, you and the agent that asked can only deny it there. To
  allow it, use the request over the message box of the chat that started the
  task, or open the task's own chat. omp can't confirm that it told all of a
  request, so read those with care.
- An agent on a remote host can start agents on that same host. To let it use
  your other machines, this one included, turn on the switch for that host in
  Settings › Hosts. Turn it on only for hosts you trust: their agents can then
  start agents on every machine you are connected to, and read, answer and
  stop every chat there. Hosts you keep from other devices stay hidden from
  them.

Settings › Hosts also has the model, permission mode and reasoning effort
each agent on a machine starts with when another agent calls it. Agents you
open yourself keep their own. The choices come from the agent's last chat on
that machine, so one never used there has none yet. With no permission mode
chosen, a called agent starts in the one that decides by itself what is safe
(such as **Auto**), or accepts edits where it has no such mode. It never starts
with full access unless you or the agent that calls it chose that.

`tern agents guide` lists the commands. Among others an agent can:

- see in `tern agents hosts` which models, modes, efforts and options each
  agent takes, and start one with them (`--model`, `--mode`, `--effort`,
  `--option ID=VALUE`), in one of the folders in use there (`--cwd`);
- give a task a checkout of its own with `--worktree BRANCH` (and `--base REV`),
  in `<repository>.worktrees/<branch>` beside the repository, so that several
  agents can edit at once. What you have not committed is not in it, and Tern
  leaves the checkout for you to merge and remove;
- list every open chat (`tern agents chats`), read its last turns or a range of
  them (`--from`, `--to`) with what was done in each, wait for it
  (`tern agents wait REF`), switch its model or archive a task. An archived
  task can still be read;
- have a `--note` repeated to it when it is woken.

`tern agents tasks` shows every task from any shell. When an agent tells you of
a task it can link it (`tern://chat/REF`): click the link to go to the chat, or
to open an archived one again.

Tern tells your agents of all this in a skill, `tern-delegation`, which it
writes to `~/.agents/skills` and `~/.claude/skills` on each machine and keeps
up to date. If you edit it or delete its `SKILL.md`, Tern leaves it alone.

`tern agents send REF TEXT` queues the message by default. Use `--queue`
to request this explicitly, `--steer` to insert it into a running task or
chat, or `--interrupt` to stop the task's current turn first. The MCP
`send` tool takes `delivery` set to `queue` or `steer`, or `interrupt` set
to true. A chat waiting for approval takes the message once it can accept
input.

For agents that prefer tools, `tern agents mcp` is an MCP server over stdio
with the same operations and the same limits. Add it under Settings › Agents ›
MCP servers with the command `tern` and the arguments `agents mcp`, and Tern
tells it which chat it serves. If you add it to `~/.codex/config.toml`
yourself instead, list `TERN_EXE`, `TERN_PANE`, `TERN_PANE_SOCKET`,
`TERN_WINDOW_KEY`, `TERN_DAEMON_SOCKET` and `TERN_CONFIG_DIR` in the server's
`env_vars`, as Codex passes on nothing else.

When a delegated agent can't start, its task fails at once and the agent that
asked learns why. The first start of Claude Code or Codex as a chat on a
machine without npm or Bun downloads Tern's own copy of Bun, which other
programs don't see. If your Codex configuration sets
`shell_environment_policy.include_only`, add `TERN_*` to it, or Codex can't
call other agents.

## Agent Inspector

Turn on **Agent Inspector** under Settings › Appearance › Programs or run
**Show Agent Inspector** in the palette. The inspector follows the focused
agent chat and lists its subagents and the agents it started through Tern;
while it is on, a button in the tab bar hides it. It needs
**Agents tray** on the same settings page.

- Each row shows the agent's name, current activity, model and thinking
  effort when available. A dot next to the timer marks a running agent.
- Click the magnifying glass or press `/` in the inspector to search by
  agent, assignment, model or recent tool activity. Filter by
  status or use the sliders button to sort siblings by status, recent activity
  or name. Searching also looks inside collapsed branches. Switching chats
  keeps the sort order and restores each pane's search, filter and selection.
- Select an agent to see its task, context usage and cost when they are
  reported. Click the history icon to inspect recent tools and their targets.
  The message button addresses a draft to that agent. It
  doesn't send it. The other controls depend on what the agent offers, such
  as switching its model, stopping a turn or retrying a failed run.
- Press ↑ or ↓ in search to inspect a result and Enter to open it. Escape
  clears the search, then returns to the chat. **Tape** opens the Tape of
  the session. While the inspector is open the tray folds to
  status dots unless a job is queued, running or failed. Its keyboard shortcut
  still brings the cards back.
- Drag the left edge to resize. Double-click the edge or press Home with
  it focused to reset the width. The inspector folds when the chat needs
  the room, then returns at your preferred width. Close it with × to leave
  it off.

## Workplane

**New Workplane** opens a Workplane in a tab of its own: a plane you pan and
zoom, where each agent works on a sheet of its own. Workplanes are in
development builds only for now: a Tern built from source offers them, a
release does not.

- **Start an agent**: double-click the plane, or press N, and write what it
  should do. Enter starts the agent you chose under Settings › Agents ›
  Default on a sheet where you clicked, in the Workplane's directory, with
  that prompt. **New agent block** ⇧⌘A (Ctrl+Shift+A) adds one beside the
  sheet you are on.
- **Move around**: drag the plane or scroll to pan, pinch or ⌘-scroll
  (Ctrl-scroll) to zoom, = and - to zoom by steps, 1 for 100%, 0 to see
  everything, the arrow keys to pan. Double-click a sheet's head (its top
  line) to bring the camera to it.
- **Arrange**: drag a sheet by its head; drag its right or bottom edge, or
  the corner between them, to resize it. Closing a sheet closes its agent,
  and closing the Workplane closes its tab with every sheet on it.
- **Read a sheet**: its head says what the agent was asked and how long its
  turn has run, its foot what it is doing now and how many tools it ran.
  The sheet shows the conversation alone: omp's welcome and its prompt stay
  hidden until you go in.
- **Go in**: click a sheet. It opens over the plane, which dims and steps
  back, with its prompt at the bottom to answer or steer the agent.
  Escape, the × or a click beside it brings you back to the plane.
- **Subagents**: when an omp agent hands work to subagents, each shows as a
  card on a ring above and below its sheet, tied to its row in the agent's
  task. Click a card to turn the ring to it, and click it again to go into
  it; Escape, **Back** or a click on the sheet turns the ring back.

What belongs to a sheet hangs beside it, tied to it by a line:

- **Files the agent writes for you.** An omp agent's `local://` files, such
  as a plan or a report, each show as a small preview beside its sheet as
  they are written, Markdown rendered, marked new, or updated when the agent
  writes it again. Click one to open it full size. Close one and it comes
  back when the agent writes that file again; at most six show per sheet,
  and they close with it unless you edited them. This needs omp running on
  this computer.
- **Pictures in picture.** A browser page, a file or any other block opened
  floating from a sheet hangs there instead of floating over it. It resizes
  like a sheet, and stays with the sheet as you move it. When its sheet
  closes, it moves to a tab of its own.
- **Files you drop.** A file dragged from the Files pane or your file
  manager onto a sheet's edge opens hanging off it. Dropped on the middle of
  the sheet it goes to the agent, as on any agent block.

Blocks you already have join the plane by a drag. Drop a terminal block on
the plane and it lies there as a sheet, where you dropped it; drop any
block on a sheet and it hangs off that sheet. From another tab, drag the
block by its grip to the Workplane's tab and hold it there until the
Workplane opens (dropped on the tab itself, or with **Move pane to tab…**,
it takes the next free place). Parked panes drop the same way, and so do
the blocks of the New tab button's strip: the terminal anywhere on the
plane, any of them on a sheet. A sheet moved out to another tab is a split
like any other, and its tiles float over it.

## Sending a selection to an agent

Select text in a file block and choose **Send selection to agent** ⌥⌘L
(Ctrl+Alt+Shift+L). The selection goes into an agent's prompt with its path
and line numbers. In a git diff, selected or gutter-picked lines go as a
`diff` of just those lines; see [Git](git.md#sending-code-to-an-agent).

To review a PDF or a rendered Markdown document an agent made, comment on it
and send the comments together; see
[Commenting on documents](files.md#commenting-on-documents).

## Carly

Carly is Tern's own assistant. Tap ⌘ twice (Ctrl twice on a PC), or choose
**Ask Carly…**, to ask her something. She runs on your omp's sign-ins and
can switch tabs, open files, start agents and draw on canvas blocks.

- **New Carly block** opens your conversation with her as a chat, earlier
  messages included.
- **Carly: New conversation** starts over.
- **Carly: Scheduled tasks** lists reminders and checks you asked her to
  schedule.
- Hold Space in her field, or in a Carly block's, to dictate. What you say
  fills the field, and letting go sends it if it's two words or more; a tap
  still types a space. It uses omp's speech-to-text (`stt.enabled` in omp's
  settings) and works in desktop windows while her voice is off.

Settings › Carly sets her model, her memory (Markdown files she reads at
the start of every conversation and writes as she learns), her voice and
how often she goes through her heartbeat checklist.
Leave the model blank on a phone or in the browser to use the host’s Carly
model. If the host has no model selected, Carly uses `@smol`.

Her voice also follows your preferences in `USER.md`, in her memory folder: how
to address you, which language to speak, how much detail to give. It reads the
first 4,000 characters each time you turn it on.
