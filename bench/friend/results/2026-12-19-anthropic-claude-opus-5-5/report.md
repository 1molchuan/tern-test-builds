# ui-agent-bench: 2026-12-19-anthropic-claude-opus-5-5

Agent `anthropic/claude-opus-5-5` (thinking default) · judge `anthropic/claude-opus-5-5`, pass at ≥ 90% of the checklist · 60/60 runs · pi `726d3953b6c` · tern `9658b9af1+dirty` · studio · 2026-12-19

*Uncached tokens* are uncached input + cache writes + output over a session’s model requests: each piece of context counts about once, when it is first sent. *Processed tokens* add the cache reads: the whole context, re-read on every request. Means and medians cover runs that finished; *mean of passing* covers the runs whose final shots met the checklist. Turns, tool calls and wall time are medians; *shots* counts the agent’s `./shot` commands, *failed* those that did not build or render.

## chat

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 38k | 37k | 38k | 312k | $0.51 | 100% |
| Electron | 5/5 | 34k | 33k | 34k | 282k | $0.46 | 100% |
| GPUI | 5/5 | 81k | 87k | 81k | 1.31M | $1.23 | 99% |
| Rune | 5/5 | 45k | 48k | 45k | 527k | $0.59 | 100% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 24 | 274k | 26k | 12k | 3k | 10 | 11 | 3.8 (0.0) | 1.9 |
| Electron | 24 | 248k | 22k | 12k | 3k | 10 | 10 | 3.2 (0.0) | 2.1 |
| GPUI | 63 | 1.23M | 54k | 28k | 10k | 29 | 40 | 6.6 (0.4) | 6.6 |
| Rune | 40 | 483k | 33k | 11k | 1k | 19 | 20 | 4.4 (0.2) | 2.4 |

Checklist misses:

- GPUI: extras ×1

## dashboard

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 30k | 30k | 30k | 203k | $0.37 | 100% |
| Electron | 5/5 | 23k | 24k | 23k | 168k | $0.31 | 100% |
| GPUI | 5/5 | 54k | 47k | 54k | 664k | $0.78 | 100% |
| Rune | 5/5 | 42k | 39k | 42k | 658k | $0.58 | 100% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 20 | 174k | 21k | 9k | 2k | 8 | 8 | 1.8 (0.0) | 1.4 |
| Electron | 18 | 145k | 15k | 8k | 1k | 7 | 8 | 2.4 (0.0) | 1.3 |
| GPUI | 43 | 610k | 35k | 19k | 7k | 18 | 21 | 6.0 (0.4) | 3.1 |
| Rune | 51 | 615k | 32k | 10k | 1k | 23 | 23 | 3.8 (0.2) | 2.3 |

## motion

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 30k | 29k | 30k | 214k | $0.34 | 100% |
| Electron | 5/5 | 31k | 31k | 31k | 297k | $0.39 | 100% |
| GPUI | 5/5 | 71k | 71k | 71k | 1.19M | $1.02 | 100% |
| Rune | 5/5 | 107k | 103k | 107k | 2.90M | $1.69 | 100% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 17 | 184k | 24k | 6k | 2k | 8 | 7 | 1.8 (0.0) | 1.1 |
| Electron | 23 | 266k | 24k | 7k | 3k | 10 | 12 | 2.8 (0.0) | 1.6 |
| GPUI | 57 | 1.12M | 51k | 19k | 6k | 29 | 32 | 4.6 (0.0) | 4.1 |
| Rune | 99 | 2.79M | 83k | 23k | 7k | 51 | 53 | 5.0 (0.2) | 5.6 |

## Runs

| Run | Pass | Uncached tokens | Processed tokens | Cost | Turns | Tool calls | Shots (failed) | Wall min | Checklist | Why not |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| chat-stencil-1 | ✓ | 48k | 538k | $0.66 | 16 | 21 | 8 (0) | 2.8 | 100% |  |
| chat-stencil-2 | ✓ | 36k | 206k | $0.45 | 8 | 7 | 1 (0) | 1.7 | 100% |  |
| chat-stencil-3 | ✓ | 37k | 276k | $0.48 | 10 | 11 | 4 (0) | 1.9 | 100% |  |
| chat-stencil-4 | ✓ | 34k | 238k | $0.44 | 9 | 10 | 3 (0) | 1.7 | 100% |  |
| chat-stencil-5 | ✓ | 38k | 303k | $0.50 | 11 | 12 | 3 (0) | 2.1 | 100% |  |
| chat-electron-1 | ✓ | 40k | 253k | $0.51 | 10 | 10 | 3 (0) | 1.9 | 100% |  |
| chat-electron-2 | ✓ | 29k | 190k | $0.39 | 8 | 8 | 2 (0) | 1.7 | 100% |  |
| chat-electron-3 | ✓ | 34k | 339k | $0.48 | 13 | 14 | 4 (0) | 2.1 | 100% |  |
| chat-electron-4 | ✓ | 33k | 371k | $0.48 | 14 | 14 | 4 (0) | 2.1 | 100% |  |
| chat-electron-5 | ✓ | 33k | 255k | $0.45 | 10 | 10 | 3 (0) | 2.1 | 100% |  |
| chat-gpui-1 | ✓ | 87k | 1.17M | $1.24 | 29 | 40 | 5 (0) | 6.8 | 100% |  |
| chat-gpui-2 | ✓ | 95k | 1.92M | $1.52 | 40 | 57 | 9 (0) | 6.8 | 100% |  |
| chat-gpui-3 | ✓ | 67k | 872k | $0.98 | 23 | 27 | 5 (1) | 4.7 | 100% |  |
| chat-gpui-4 | ✓ | 90k | 1.71M | $1.43 | 37 | 45 | 9 (1) | 6.6 | 97% |  |
| chat-gpui-5 | ✓ | 68k | 864k | $0.99 | 24 | 30 | 5 (0) | 4.3 | 100% |  |
| chat-rune-1 | ✓ | 56k | 654k | $0.73 | 24 | 24 | 4 (0) | 2.8 | 100% |  |
| chat-rune-2 | ✓ | 31k | 239k | $0.38 | 10 | 11 | 4 (0) | 1.6 | 100% |  |
| chat-rune-3 | ✓ | 34k | 345k | $0.45 | 14 | 13 | 4 (0) | 1.8 | 100% |  |
| chat-rune-4 | ✓ | 48k | 569k | $0.62 | 19 | 20 | 5 (1) | 2.4 | 100% |  |
| chat-rune-5 | ✓ | 55k | 829k | $0.76 | 28 | 29 | 5 (0) | 2.9 | 100% |  |
| dashboard-stencil-1 | ✓ | 30k | 240k | $0.38 | 10 | 12 | 2 (0) | 1.4 | 100% |  |
| dashboard-stencil-2 | ✓ | 32k | 187k | $0.40 | 8 | 8 | 2 (0) | 1.5 | 100% |  |
| dashboard-stencil-3 | ✓ | 30k | 187k | $0.37 | 8 | 7 | 1 (0) | 1.4 | 100% |  |
| dashboard-stencil-4 | ✓ | 28k | 152k | $0.35 | 7 | 6 | 2 (0) | 1.3 | 100% |  |
| dashboard-stencil-5 | ✓ | 29k | 250k | $0.37 | 11 | 12 | 2 (0) | 1.5 | 100% |  |
| dashboard-electron-1 | ✓ | 24k | 147k | $0.31 | 7 | 8 | 2 (0) | 1.3 | 100% |  |
| dashboard-electron-2 | ✓ | 24k | 171k | $0.33 | 8 | 8 | 3 (0) | 1.5 | 100% |  |
| dashboard-electron-3 | ✓ | 22k | 143k | $0.29 | 7 | 7 | 2 (0) | 1.2 | 100% |  |
| dashboard-electron-4 | ✓ | 24k | 243k | $0.34 | 11 | 12 | 3 (0) | 1.5 | 100% |  |
| dashboard-electron-5 | ✓ | 22k | 138k | $0.29 | 7 | 7 | 2 (0) | 1.2 | 100% |  |
| dashboard-gpui-1 | ✓ | 47k | 525k | $0.66 | 18 | 21 | 6 (0) | 3.1 | 100% |  |
| dashboard-gpui-2 | ✓ | 34k | 274k | $0.45 | 11 | 11 | 5 (0) | 2.0 | 100% |  |
| dashboard-gpui-3 | ✓ | 61k | 972k | $0.92 | 28 | 28 | 6 (1) | 3.9 | 100% |  |
| dashboard-gpui-4 | ✓ | 82k | 1.06M | $1.22 | 28 | 27 | 9 (0) | 6.1 | 100% |  |
| dashboard-gpui-5 | ✓ | 47k | 491k | $0.66 | 17 | 18 | 4 (1) | 3.0 | 100% |  |
| dashboard-rune-1 | ✓ | 38k | 427k | $0.51 | 17 | 17 | 4 (0) | 2.3 | 100% |  |
| dashboard-rune-2 | ✓ | 47k | 857k | $0.67 | 30 | 30 | 3 (0) | 2.6 | 100% |  |
| dashboard-rune-3 | ✓ | 39k | 567k | $0.52 | 23 | 23 | 3 (1) | 2.0 | 100% |  |
| dashboard-rune-4 | ✓ | 48k | 953k | $0.70 | 33 | 34 | 6 (0) | 2.9 | 100% |  |
| dashboard-rune-5 | ✓ | 38k | 484k | $0.50 | 19 | 19 | 3 (0) | 2.1 | 100% |  |
| motion-stencil-1 | ✓ | 30k | 226k | $0.35 | 8 | 9 | 3 (0) | 1.1 | 100% |  |
| motion-stencil-2 | ✓ | 29k | 166k | $0.32 | 6 | 5 | 2 (0) | 1.0 | 100% |  |
| motion-stencil-3 | ✓ | 28k | 192k | $0.32 | 7 | 6 | 1 (0) | 1.0 | 100% |  |
| motion-stencil-4 | ✓ | 29k | 225k | $0.33 | 8 | 7 | 1 (0) | 1.1 | 100% |  |
| motion-stencil-5 | ✓ | 33k | 262k | $0.40 | 9 | 8 | 2 (0) | 1.4 | 100% |  |
| motion-electron-1 | ✓ | 27k | 269k | $0.33 | 10 | 9 | 2 (0) | 1.5 | 100% |  |
| motion-electron-2 | ✓ | 31k | 275k | $0.39 | 10 | 12 | 3 (0) | 1.6 | 100% |  |
| motion-electron-3 | ✓ | 37k | 419k | $0.49 | 14 | 14 | 3 (0) | 2.1 | 100% |  |
| motion-electron-4 | ✓ | 35k | 318k | $0.43 | 11 | 12 | 4 (0) | 2.1 | 100% |  |
| motion-electron-5 | ✓ | 27k | 206k | $0.32 | 8 | 8 | 2 (0) | 1.4 | 100% |  |
| motion-gpui-1 | ✓ | 57k | 790k | $0.76 | 21 | 23 | 3 (0) | 3.0 | 100% |  |
| motion-gpui-2 | ✓ | 71k | 910k | $0.94 | 22 | 29 | 4 (0) | 3.4 | 100% |  |
| motion-gpui-3 | ✓ | 72k | 1.26M | $1.06 | 29 | 32 | 2 (0) | 4.3 | 100% |  |
| motion-gpui-4 | ✓ | 64k | 1.20M | $0.96 | 29 | 33 | 7 (0) | 4.1 | 100% |  |
| motion-gpui-5 | ✓ | 91k | 1.82M | $1.39 | 37 | 43 | 7 (0) | 5.9 | 100% |  |
| motion-rune-1 | ✓ | 95k | 2.43M | $1.45 | 44 | 45 | 5 (0) | 4.9 | 100% |  |
| motion-rune-2 | ✓ | 111k | 3.08M | $1.78 | 51 | 55 | 6 (0) | 6.2 | 100% |  |
| motion-rune-3 | ✓ | 127k | 3.69M | $2.11 | 57 | 63 | 5 (0) | 7.8 | 100% |  |
| motion-rune-4 | ✓ | 97k | 2.18M | $1.43 | 40 | 47 | 4 (0) | 4.7 | 100% |  |
| motion-rune-5 | ✓ | 103k | 3.11M | $1.68 | 51 | 53 | 5 (1) | 5.6 | 100% |  |
