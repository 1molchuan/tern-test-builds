# ui-agent-bench: 2026-12-19-anthropic-claude-sonnet-5-5

Agent `anthropic/claude-sonnet-5-5` (thinking default) · judge `anthropic/claude-opus-5-5`, pass at ≥ 90% of the checklist · 60/60 runs · pi `726d3953b6c` · tern `599bb9c1a+dirty` · studio · 2026-12-19

*Uncached tokens* are uncached input + cache writes + output over a session’s model requests: each piece of context counts about once, when it is first sent. *Processed tokens* add the cache reads: the whole context, re-read on every request. Means and medians cover runs that finished; *mean of passing* covers the runs whose final shots met the checklist. Turns, tool calls and wall time are medians; *shots* counts the agent’s `./shot` commands, *failed* those that did not build or render.

## chat

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 46k | 50k | 46k | 306k | $0.30 | 99% |
| Electron | 5/5 | 30k | 29k | 30k | 175k | $0.19 | 100% |
| GPUI | 5/5 | 54k | 46k | 54k | 383k | $0.36 | 100% |
| Rune | 5/5 | 45k | 43k | 45k | 472k | $0.30 | 100% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 23 | 260k | 32k | 15k | 5k | 11 | 10 | 5.4 (0.0) | 2.3 |
| Electron | 17 | 144k | 21k | 9k | 2k | 6 | 7 | 3.6 (0.2) | 1.1 |
| GPUI | 25 | 328k | 36k | 18k | 7k | 8 | 11 | 5.4 (0.0) | 2.1 |
| Rune | 37 | 427k | 33k | 12k | 2k | 17 | 17 | 3.2 (0.6) | 1.9 |

Checklist misses:

- StencilKit: reactions ×2

## dashboard

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 29k | 27k | 29k | 164k | $0.18 | 100% |
| Electron | 5/5 | 21k | 21k | 21k | 101k | $0.13 | 100% |
| GPUI | 5/5 | 29k | 29k | 29k | 135k | $0.18 | 100% |
| Rune | 5/5 | 40k | 39k | 40k | 490k | $0.26 | 99% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 17 | 135k | 20k | 8k | 2k | 7 | 6 | 3.4 (0.0) | 1.1 |
| Electron | 12 | 80k | 15k | 6k | 983 | 5 | 5 | 2.2 (0.0) | 0.8 |
| GPUI | 14 | 106k | 20k | 9k | 3k | 6 | 7 | 3.0 (0.0) | 1.2 |
| Rune | 40 | 449k | 31k | 10k | 1k | 18 | 19 | 3.2 (1.0) | 1.7 |

Checklist misses:

- Rune: row-lines ×1

## motion

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 29k | 26k | 29k | 197k | $0.16 | 100% |
| Electron | 5/5 | 35k | 35k | 35k | 237k | $0.20 | 100% |
| GPUI | 5/5 | 51k | 45k | 51k | 666k | $0.33 | 100% |
| Rune | 5/5 | 80k | 79k | 80k | 1.53M | $0.56 | 100% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 16 | 168k | 25k | 5k | 1k | 5 | 6 | 2.6 (0.0) | 0.7 |
| Electron | 18 | 202k | 29k | 6k | 2k | 7 | 9 | 3.4 (0.2) | 1.3 |
| GPUI | 37 | 615k | 39k | 12k | 4k | 15 | 17 | 5.2 (0.2) | 1.6 |
| Rune | 65 | 1.45M | 63k | 16k | 5k | 31 | 36 | 7.2 (0.4) | 3.0 |

## Runs

| Run | Pass | Uncached tokens | Processed tokens | Cost | Turns | Tool calls | Shots (failed) | Wall min | Checklist | Why not |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| chat-stencil-1 | ✓ | 51k | 324k | $0.32 | 11 | 10 | 6 (0) | 2.3 | 100% |  |
| chat-stencil-2 | ✓ | 44k | 182k | $0.25 | 7 | 7 | 4 (0) | 1.4 | 97% |  |
| chat-stencil-3 | ✓ | 51k | 339k | $0.35 | 11 | 10 | 5 (0) | 2.5 | 97% |  |
| chat-stencil-4 | ✓ | 36k | 208k | $0.23 | 8 | 7 | 4 (0) | 1.8 | 100% |  |
| chat-stencil-5 | ✓ | 50k | 478k | $0.35 | 15 | 16 | 8 (0) | 2.6 | 100% |  |
| chat-electron-1 | ✓ | 35k | 107k | $0.19 | 5 | 5 | 2 (0) | 1.0 | 100% |  |
| chat-electron-2 | ✓ | 29k | 139k | $0.18 | 6 | 7 | 3 (1) | 1.1 | 100% |  |
| chat-electron-3 | ✓ | 29k | 271k | $0.19 | 11 | 12 | 5 (0) | 1.2 | 100% |  |
| chat-electron-4 | ✓ | 25k | 106k | $0.16 | 5 | 5 | 3 (0) | 1.0 | 100% |  |
| chat-electron-5 | ✓ | 33k | 250k | $0.21 | 10 | 10 | 5 (0) | 1.4 | 100% |  |
| chat-gpui-1 | ✓ | 79k | 642k | $0.53 | 18 | 28 | 5 (0) | 3.8 | 100% |  |
| chat-gpui-2 | ✓ | 46k | 234k | $0.30 | 8 | 11 | 5 (0) | 2.1 | 100% |  |
| chat-gpui-3 | ✓ | 39k | 175k | $0.26 | 7 | 7 | 3 (0) | 1.8 | 100% |  |
| chat-gpui-4 | ✓ | 39k | 213k | $0.26 | 8 | 9 | 4 (0) | 1.8 | 100% |  |
| chat-gpui-5 | ✓ | 66k | 648k | $0.46 | 17 | 25 | 10 (0) | 3.5 | 100% |  |
| chat-rune-1 | ✓ | 43k | 400k | $0.27 | 17 | 16 | 4 (1) | 1.6 | 100% |  |
| chat-rune-2 | ✓ | 63k | 839k | $0.42 | 26 | 27 | 4 (1) | 2.6 | 100% |  |
| chat-rune-3 | ✓ | 31k | 192k | $0.20 | 9 | 9 | 2 (0) | 1.2 | 100% |  |
| chat-rune-4 | ✓ | 43k | 419k | $0.28 | 17 | 17 | 3 (1) | 1.9 | 100% |  |
| chat-rune-5 | ✓ | 46k | 509k | $0.30 | 19 | 19 | 3 (0) | 1.9 | 100% |  |
| dashboard-stencil-1 | ✓ | 37k | 203k | $0.21 | 9 | 9 | 4 (0) | 1.1 | 100% |  |
| dashboard-stencil-2 | ✓ | 27k | 157k | $0.17 | 7 | 6 | 4 (0) | 1.1 | 100% |  |
| dashboard-stencil-3 | ✓ | 26k | 178k | $0.17 | 8 | 9 | 3 (0) | 1.3 | 100% |  |
| dashboard-stencil-4 | ✓ | 27k | 157k | $0.17 | 7 | 6 | 3 (0) | 1.1 | 100% |  |
| dashboard-stencil-5 | ✓ | 26k | 123k | $0.16 | 6 | 6 | 3 (0) | 1.1 | 100% |  |
| dashboard-electron-1 | ✓ | 21k | 97k | $0.13 | 5 | 5 | 2 (0) | 0.8 | 100% |  |
| dashboard-electron-2 | ✓ | 21k | 96k | $0.13 | 5 | 5 | 2 (0) | 0.8 | 100% |  |
| dashboard-electron-3 | ✓ | 21k | 96k | $0.13 | 5 | 5 | 2 (0) | 0.7 | 100% |  |
| dashboard-electron-4 | ✓ | 24k | 123k | $0.15 | 6 | 7 | 3 (0) | 0.9 | 100% |  |
| dashboard-electron-5 | ✓ | 20k | 95k | $0.12 | 5 | 5 | 2 (0) | 0.7 | 100% |  |
| dashboard-gpui-1 | ✓ | 32k | 164k | $0.20 | 7 | 9 | 3 (0) | 1.4 | 100% |  |
| dashboard-gpui-2 | ✓ | 29k | 137k | $0.18 | 6 | 7 | 3 (0) | 1.2 | 100% |  |
| dashboard-gpui-3 | ✓ | 30k | 135k | $0.19 | 6 | 7 | 3 (0) | 1.3 | 100% |  |
| dashboard-gpui-4 | ✓ | 29k | 136k | $0.18 | 6 | 7 | 3 (0) | 1.1 | 100% |  |
| dashboard-gpui-5 | ✓ | 25k | 103k | $0.16 | 5 | 5 | 3 (0) | 1.0 | 100% |  |
| dashboard-rune-1 | ✓ | 47k | 708k | $0.32 | 26 | 26 | 3 (1) | 2.0 | 100% |  |
| dashboard-rune-2 | ✓ | 43k | 464k | $0.28 | 18 | 20 | 3 (1) | 1.7 | 100% |  |
| dashboard-rune-3 | ✓ | 39k | 493k | $0.25 | 19 | 19 | 3 (2) | 1.7 | 100% |  |
| dashboard-rune-4 | ✓ | 38k | 423k | $0.25 | 17 | 18 | 4 (0) | 1.5 | 96% |  |
| dashboard-rune-5 | ✓ | 35k | 360k | $0.22 | 15 | 16 | 3 (1) | 1.4 | 100% |  |
| motion-stencil-1 | ✓ | 35k | 130k | $0.18 | 5 | 6 | 1 (0) | 0.7 | 100% |  |
| motion-stencil-2 | ✓ | 35k | 411k | $0.22 | 13 | 12 | 7 (0) | 1.2 | 100% |  |
| motion-stencil-3 | ✓ | 25k | 128k | $0.14 | 5 | 4 | 2 (0) | 0.6 | 100% |  |
| motion-stencil-4 | ✓ | 26k | 187k | $0.15 | 7 | 7 | 1 (0) | 0.8 | 100% |  |
| motion-stencil-5 | ✓ | 25k | 129k | $0.13 | 5 | 4 | 2 (0) | 0.7 | 100% |  |
| motion-electron-1 | ✓ | 41k | 387k | $0.25 | 12 | 14 | 6 (0) | 2.2 | 100% |  |
| motion-electron-2 | ✓ | 36k | 210k | $0.19 | 7 | 9 | 3 (0) | 1.3 | 100% |  |
| motion-electron-3 | ✓ | 35k | 232k | $0.20 | 8 | 12 | 3 (0) | 1.3 | 100% |  |
| motion-electron-4 | ✓ | 31k | 166k | $0.17 | 6 | 8 | 2 (0) | 0.9 | 100% |  |
| motion-electron-5 | ✓ | 31k | 190k | $0.17 | 7 | 9 | 3 (1) | 1.1 | 100% |  |
| motion-gpui-1 | ✓ | 47k | 607k | $0.30 | 17 | 19 | 9 (1) | 1.9 | 100% |  |
| motion-gpui-2 | ✓ | 80k | 1.51M | $0.60 | 33 | 46 | 11 (0) | 4.4 | 100% |  |
| motion-gpui-3 | ✓ | 45k | 454k | $0.28 | 13 | 16 | 2 (0) | 1.6 | 100% |  |
| motion-gpui-4 | ✓ | 43k | 273k | $0.24 | 9 | 12 | 2 (0) | 1.4 | 100% |  |
| motion-gpui-5 | ✓ | 40k | 482k | $0.26 | 15 | 17 | 2 (0) | 1.6 | 100% |  |
| motion-rune-1 | ✓ | 84k | 1.57M | $0.60 | 31 | 39 | 7 (1) | 3.5 | 100% |  |
| motion-rune-2 | ✓ | 77k | 1.34M | $0.52 | 31 | 35 | 3 (0) | 2.7 | 100% |  |
| motion-rune-3 | ✓ | 79k | 1.57M | $0.55 | 31 | 36 | 8 (1) | 3.0 | 100% |  |
| motion-rune-4 | ✓ | 88k | 1.92M | $0.65 | 37 | 40 | 10 (0) | 3.7 | 100% |  |
| motion-rune-5 | ✓ | 71k | 1.25M | $0.49 | 27 | 33 | 8 (0) | 2.8 | 100% |  |
