# Agents and Carly

## Agent blocks

An agent block runs a coding agent as a chat. **New agent block** ⇧⌘A
(Ctrl+Shift+A) opens one; Settings › General › Tabs and splits › New tabs
and splits open can make every new tab and split an agent block too.

Settings › Agents › Default sets which agent agent blocks run (omp unless
you pick another) and where a new agent block goes.

### omp

omp is the agent Tern is built around: in Tern it draws its conversation
natively (Settings › Terminal › Programs › Native program surfaces). **Install omp** installs the newest stable omp, keeps it up to
date in the background and makes it the `omp` in every Tern terminal;
**Check for omp updates** checks now and **Stop managing omp** leaves it to
you.

How chats read is under Settings › Appearance › Programs, and in the
palette: **Chat style: Reader**, **Chat style: Spine**, **Chat style:
Console**, **Fold tool calls**, **Expand thoughts** and **Edits: inline or
split**. **Jump to start of reply** ⌘↑ (Ctrl+Shift+Z) goes back to the
start of the answer.

**Copy link to session** ⌥⇧⌘C (Ctrl+Alt+Shift+C), in an omp chat's
right-click menu and its tab's menu, copies a `tern://omp?…` link to that
chat; notes that keep rich text get it named after the chat. Opening the
link later brings Tern forward on the chat, in whichever tab, session or
window it has moved to. Once its block has closed, the link resumes the
session in a new tab (`omp --resume`).

### Other agents (ACP)

With Settings › Agents › ACP chats › Open agent commands as ACP chats on,
typing `claude`, `codex` or `copilot` in a new Tern shell opens that agent
in Tern's chat over ACP; `command claude` runs its own interface. Settings
› Agents › Custom agents adds any command that speaks ACP over stdio, and
Settings › Agents › MCP servers gives agents in Tern's chat more tools.

### When an agent needs you

While Tern is in the background, an agent waiting for you, or finishing its
turn, can post a system notification: Settings › Agents › Notifications ›
Needs attention and Turn finished. Agents waiting for you are also in the
needs-attention inbox, **Show needs-attention inbox** ⇧⌘I (Ctrl+Shift+I).
On a paired phone they arrive as notifications; see [Remote Hosts and
Phones](remote.md#phones-and-tablets).

## Sending a selection to an agent

Select text in a file block and choose **Send selection to agent** ⌥⌘L
(Ctrl+Alt+Shift+L). The selection goes into an agent's prompt with its path
and line numbers. In a git diff, selected or gutter-picked lines go as a
`diff` of just those lines; see [Git](git.md#sending-code-to-an-agent).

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
