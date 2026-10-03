Rust (`rust/omp-rpc`) and Go (`go/omp-rpc`) now have hosted tools, host URIs, prompt waiting and protocol v2, matching the Python client. All checks pass, including real-server smoke runs against a scripted fake model. The smokes found a server bug that hung prompt waiting, which I fixed. A second, existing problem is still open: shell commands an agent is running in the background outlive client shutdown (details at the end).

**Protocol v2**
- After `ready`, the clients switch to v2 only when the server advertises exactly 1 MiB frames and a 64 MiB reassembly limit.
- Split (`rpc_chunk`) frames are rebuilt and checked by the same rules as Python. A bad sequence closes the client, and every waiting call fails.
- `get_messages` reads the history in pages of 256. If the server reports `session_busy` or `stale_cursor`, it falls back to the single `get_messages` command.

**Prompt waiting**
- Rust `prompt_and_wait` and Go `PromptAndWait` return the turn's events, messages, the final assistant message and text, and the `prompt_result`.
- A wait finishes only on its own request id, so earlier turns and other prompts' results don't end it. A server error after the prompt was accepted fails the wait.
- Several waits can run at once, which Python doesn't allow.

**Hosted tools and host URIs**
- Tools and URI schemes can be registered at startup or replaced later (`set_custom_tools` / `set_host_uris`); replacements are serialized.
- Handlers run off the reader thread, can send progress updates, and send nothing after a cancel. Errors use Python's exact messages.
- Tool events for host tools show the host tool's name instead of `write`.
- Both are handled inside the client and no longer appear on the event stream.

**API changes you'll notice**
- **Rust:** `Client::spawn` now takes `ClientOptions`. There are new `from_io`, `close` and `pid` functions. `Event::HostRequest` and `Undecodable` are gone; a line that isn't JSON is now fatal, as in Python.
- **Go:** `Start` and `NewClient` take options (`WithHostTools`, `WithHostUris`). `Start` now creates stdin/stdout itself, so leave them unset on the command.
- **Both:** shutdown matches Python: the server runs in its own process group; closing sends it SIGTERM, then SIGKILL after a second.
- **New dependency:** the Rust crate now uses `libc` on Unix to signal the process group.

**Server bug fixed:** a turn that crossed the compaction threshold with handoff compaction never got its `prompt_result`. The handoff ran as a deferred task, and the turn's `agent_end` claimed a follow-up run that never started, so Python hung too. The handoff now runs before the turn settles, like the other compaction methods. That removed the deferral code in `session-maintenance.ts`, `agent-session.ts` and `turn-recovery.ts`. A regression test was added to `agent-session-handoff.test.ts`, and the docs and changelog are updated.

**Review:** a reviewer pass over each client found shutdown deadlocks, writes that ignored deadlines, a race between a host-call cancel and its reply, and leaked threads. All are fixed, each with a regression test. I also removed a Go smoke test that always skipped.

**Verification**
- Rust: 60 tests pass, clippy and fmt are clean, and both smoke tests pass.
- Go: gofmt and vet are clean (darwin, linux, windows), and the tests and both smokes pass under `-race`.
- Python: 103 tests pass.
- TypeScript: `gen:rpc` output matches the committed files, `tsgo`, oxlint and oxfmt are clean, and 161 handoff/RPC tests plus the 244-test RPC suite pass.
- The Rust and Go smokes cover:
  - a plain prompt returns `pong`;
  - `echo_host` returns `tool said: host:hello`;
  - `read_uri` / `write_uri` reach the URI handlers;
  - a 1.2 MiB prompt arrives intact over split frames with auto-compaction on;
  - `get_messages` matches the server's message count.

**Still open (existing, not fixed):** shell commands the agent is running outlive client shutdown. omp's bash tool starts each external command in its own process group, so the group kill doesn't reach it. A `/bin/sleep` still running when Python's `stop()` was called survived, and Rust and Go behave the same. Fixing it means changing how the server cleans up on SIGTERM or stdin EOF; both READMEs state the limitation.