# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

@AGENTS.md

`AGENTS.md`, imported above, is the repository's guide: architecture and data flow, commands (including running one test), conventions, UI rules, GUI inspection, testing and the changelog. Shared guidance belongs there. This file holds only what it leaves out and what differs under Claude Code.

## Under Claude Code

`AGENTS.md` and `.omp/` are written for omp, whose rules, skills and tools do not load here by themselves.

- **Rules**: `.omp/rules/*.md` fire automatically only in omp. Read the three of them (pixel nudges, side stripes, slop defaults) before editing any `.css`, and run `bun run lint` after.
- **Skills**: `skill://<name>` is `.omp/skills/<name>/SKILL.md`. Each skill's `references/` holds the detail; open the ones the task touches.
- **GUI tools**: the `gui_*` tools are omp's (`.omp/tools/gui`). Drive the app from Bash instead: `target/debug/tern serve --control SOCK --out DIR` in the background, then `target/debug/tern ctl --control SOCK "<cmd>"`. `tern help dev` documents `shot`, `serve`, `ctl`, `audit` and the scenario language (its text follows the system language).
- **Review bar**: `.omp/robo/philosophy.md` is what fixes and reviews are held to. The parts that change how a fix is written: repair the primitive in `lib/` for every caller instead of patching one view; cut over hard, with no compatibility aliases or shims (shipped wire protocols and auth tokens excepted); one implementation per concept.

## Commands AGENTS.md does not list

```sh
cargo nextest run -p tern --tests --locked -E 'binary(it) & test(/^daemon::/)'   # one module of a single-binary suite (tests/it.rs)
bun run fix:changelog          # put app/tern/CHANGELOG.md back in release shape (misplaced or duplicate bullets)
bun run typecheck              # the TypeScript SDK
just devtools-shots [name]     # render lib/devtools/goldens
just tern-render --help        # render a TSP view (HTML + CSS or a .tsp transcript) to light and dark PNGs
```

## Agent chats

Two paths end in one renderer, `tern-surface`, which diffs Tern Surface Protocol (TSP) documents held by `stencil-term` into retained DOM:

- **omp** draws its own conversation by emitting TSP. `app/tern/src/omp.rs` and `managed.rs` only locate, install and launch it.
- **Every other agent** (Claude Code, Codex, Copilot, Antigravity, Vibe, opencode, custom commands) runs as `tern acp <id>` in a pane (`app/tern/src/acp/`). `stencil-acp` (`lib/acp`, no UI) spawns the agent or its adapter and speaks ACP, JSON-RPC over stdio; what vendors add beyond the schema (steering, quota, subagents, Cursor's methods) is typed in `lib/acp/src/ext/`. `tern-acpchat` holds the chat's model, transcript and composer and emits TSP for the same renderer.

Bringing an ACP chat up to omp's therefore usually means reading data the agent already sends or declaring a capability in `stencil-acp` and modelling it in `tern-acpchat`; `tern-surface` changes only for a new kind of element. `app/tern/src/agents.rs` detects which agents a machine can open.

## This fork

- This repository is a fork of Tern (`stencil-hq/tern`) maintained as its own distribution at `1molchuan/tern-test-builds` (`origin`). Work stays here: do not open pull requests or issues against `stencil-hq/tern`, and read `README.md`'s "send pull requests at github.com/stencil-hq/tern" as upstream's process, not this fork's.
- `upstream` is `stencil-hq/tern`, fetched only to merge its `main` into this fork's (`git fetch upstream main`, then merge on a branch and fast-forward `main`). The fork and upstream both work on agent chats, so `app/tern-acpchat` conflicts, and the two have built the same thing apart more than once (the permission sheet's asker, a rewind the agent refuses to cut, refreshing quota): keep the fork's, adapt upstream's callers and tests to it, and say so in the merge commit. The tests that fail on this machine before a merge fail after it too (the relay, plugin commands and the bundle's declaration under a Chinese system language): compare against `main`, not against zero.
- `main` is the fork's mainline: branch from it and merge back into it. Until a merge on 2026-12-26 it held only squashed test snapshots (`Test snapshot N`, `Try: …`) with no commit in common with the project's history; those commits are still under it, so never force-push or rewrite `main`.
- The fork's own workflows are all started by hand (`workflow_dispatch`): `packages.yml` builds the distribution's packages (versions such as `1.0.4-orch.2`) and publishes the update site to the `site` branch; `sysroots.yml`, `try.yml`, `rehearse.yml` and `verify.yml` support and check those builds. Upstream's `ci.yml`, `tern.yml` and `tern-sdk.yml` skip their jobs outside `stencil-hq/tern`, so nothing gates a push here: run `just ci` yourself. `pr.yml` does run on the fork's pull requests.
- The handoff notes at the repository root are in Chinese. Read them before continuing the agent work: `to do list.md` (status of each request and what was never verified on a real agent or window; its warning about `main` predates the merge), `agent-parity-plan.md` with `agent-parity-plan/results.md` (what was built and where it departs from the plan), and `agent-interface-research.md` with `agent-interface-research/` (what each agent's interface exposes).
- Commit subjects are `type(scope): what the change did`, lowercase and in the past tense, e.g. `feat(acp): brought Tern's own Bun to machines without a JS runtime`.
- For a pull request inside the fork, `.github/pull_request_template.md` asks any UI change for before and after captures at the same window size, theme and state, and phone and iPad captures when shared views, CSS, layout or input are touched.
