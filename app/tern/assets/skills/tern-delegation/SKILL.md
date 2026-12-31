---
name: tern-delegation
description: Give work to other coding agents (Claude Code, Codex, Antigravity, Copilot, opencode, omp) from a Tern terminal, on this machine or others connected to Tern, and read, answer or stop their chats. Use when the user asks to delegate, to run agents in parallel, for another agent's opinion, or about another open chat, and $TERN_EXE is set.
---

# Delegating with Tern

Tern runs each agent in a chat of its own, which the user sees and can take over. This works only
inside Tern, with a Tern window open, which starts the agents and wakes you: without `$TERN_EXE` in
the environment, tell the user so and stop.

`"$TERN_EXE" agents` prints every command with its flags. In PowerShell use
`& "$env:TERN_EXE" agents`, in cmd `"%TERN_EXE%" agents`. Append `--json` for structured output.

## Start

```sh
"$TERN_EXE" agents hosts
"$TERN_EXE" agents start --agent codex --title "Audit the webhook" --watch \
  "Review src/webhook.ts for signature and replay bugs. Report findings, change nothing."
```

- `hosts` lists the machines, the agents each can run, the models, modes and efforts those take, and
  the folders in use there, for `--cwd`.
- The agent sees none of your conversation: put the goal, the files and what to report in the prompt.
- `--host` picks another machine, `--model`, `--mode`, `--effort` and `--option ID=VALUE` what it
  runs with. Without them it takes the user's defaults and decides by itself what is safe.
- `--worktree BRANCH` gives it a checkout of its own. Use it only when several agents edit the same
  repository at once; what you have not committed is not in it. `tasks` shows its path as `checkout`,
  for you to merge.
- `--note TEXT` is repeated to you when you are woken.
- At most sixteen of your tasks run at once. The agents you start can start others, which can't.

## Wait

Start everything that can run at once with `--watch`, then end your turn. You are woken when a task
finishes, needs an answer or stands still. Do not poll, and do not watch again after you answered: the
watch goes on until the turn ends. `agents wait REF` blocks instead, for when you must have the result
within this turn; it fails after `--timeout` (300 seconds) while the task goes on.

A task can finish while commands its agent started, a build say, still run in the background. You are told
how many, and whether the agent goes on by itself once they are done. If so, do not go on with half a
result: end your turn, and you are woken again when it is through with that. If not, ask it with `send`
later. Nothing more comes of a server it left running: go on with what you have.

The user can stop a task in its chat, and go on there. Told that they stopped it, do not run it again on
your own: you are woken once more when they went on and it ended. A `read` then says that its reply is to
what they wrote last; `--turns 10` shows what came before.

## Read, answer, follow up

```sh
"$TERN_EXE" agents read REF
"$TERN_EXE" agents answer REF --request ID --option allow-once
"$TERN_EXE" agents send REF --watch "Please add a regression test."
"$TERN_EXE" agents archive REF
```

- Approvals of the agents you started are yours to decide. Read all of the request first, allow what the
  work needs and deny the rest: `--option deny --text "why"`. Prefer an option that allows once over one
  marked `[lasts]`. Ask the user when you are unsure, or when `read` says only the user can answer.
- `--text` answers a question in your own words; `--answers '[["A"],["B","C"]]'` answers several.
- When more is asked right after, `answer` shows that too: go on with it.
- `send` waits for the turn under way; `--steer` puts the message into it, `--interrupt` stops it first.
  After a turn that failed or was stopped, what was queued waits until you send again or the user goes
  on there; `cancel` drops it.
- Archive a task once you have its result and need nothing more: that closes its chat. It can still be
  read, and `send` opens it again.
- If another agent started you, `send parent TEXT` leaves it a message, without `--watch`. Your result
  needs none: end your turn with it.
- `chats` lists every open chat, the user's own too. You may read, message, answer and stop any of them;
  leave alone what the user did not ask about.

Link a task or chat for the user as `[title](tern://chat/REF)`.
