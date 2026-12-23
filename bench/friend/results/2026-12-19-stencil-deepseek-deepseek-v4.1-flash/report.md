# ui-agent-bench: 2026-12-19-stencil-deepseek-deepseek-v4.1-flash

Agent `stencil/deepseek/deepseek-v4.1-flash` (thinking default) · judge `anthropic/claude-opus-5-5`, pass at ≥ 90% of the checklist · 60/60 runs · pi `2fc74087e9d` · tern `9ee162b42+dirty` · studio · 2026-12-19

*Uncached tokens* are uncached input + cache writes + output over a session’s model requests: each piece of context counts about once, when it is first sent. *Processed tokens* add the cache reads: the whole context, re-read on every request. Means and medians cover runs that finished; *mean of passing* covers the runs whose final shots met the checklist. Turns, tool calls and wall time are medians; *shots* counts the agent’s `./shot` commands, *failed* those that did not build or render.

## chat

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 62k | 64k | 62k | 715k | $0.02 | 100% |
| Electron | 5/5 | 110k | 103k | 110k | 1.11M | $0.03 | 100% |
| GPUI | 5/5 | 388k | 398k | 388k | 4.52M | $0.10 | 98% |
| Rune | 5/5 | 360k | 318k | 360k | 3.86M | $0.08 | 99% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 39k | 653k | 0 | 23k | 12k | 21 | 24 | 8.8 (0.4) | 1.7 |
| Electron | 80k | 1.00M | 0 | 30k | 16k | 28 | 27 | 8.2 (0.0) | 2.1 |
| GPUI | 323k | 4.13M | 0 | 65k | 33k | 77 | 76 | 23.6 (1.2) | 5.8 |
| Rune | 316k | 3.50M | 0 | 43k | 20k | 72 | 73 | 11.2 (0.2) | 4.5 |

Checklist misses:

- GPUI: new-divider ×1, geometry ×1, extras ×1
- Rune: today ×1

## dashboard

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 46k | 45k | 46k | 681k | $0.02 | 100% |
| Electron | 5/5 | 30k | 20k | 30k | 418k | $0.01 | 100% |
| GPUI | 5/5 | 135k | 144k | 135k | 1.52M | $0.04 | 99% |
| Rune | 5/5 | 166k | 161k | 166k | 2.62M | $0.04 | 99% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 29k | 635k | 0 | 17k | 7k | 24 | 25 | 10.6 (0.0) | 1.7 |
| Electron | 17k | 388k | 0 | 13k | 5k | 15 | 17 | 6.2 (0.2) | 0.8 |
| GPUI | 105k | 1.38M | 0 | 30k | 14k | 44 | 43 | 11.4 (0.2) | 2.9 |
| Rune | 138k | 2.45M | 0 | 28k | 13k | 62 | 61 | 6.0 (0.4) | 2.9 |

Checklist misses:

- GPUI: spend ×1
- Rune: row-lines ×1

## motion

| Framework | Pass | Uncached tokens, mean | Uncached, median | Uncached, mean of passing | Processed tokens, mean | Cost | Checklist |
| --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 5/5 | 78k | 70k | 78k | 1.45M | $0.03 | 100% |
| Electron | 5/5 | 114k | 103k | 114k | 1.52M | $0.04 | 100% |
| GPUI | 5/5 | 289k | 212k | 289k | 9.34M | $0.11 | 100% |
| Rune | 5/5 | 374k | 312k | 374k | 16.95M | $0.15 | 100% |

| Framework | Uncached input | Cache reads | Cache writes | Output | of which reasoning | Turns | Tool calls | Shots (failed) | Wall min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| StencilKit | 50k | 1.38M | 0 | 29k | 20k | 25 | 28 | 12.0 (0.2) | 1.8 |
| Electron | 71k | 1.41M | 0 | 43k | 30k | 35 | 34 | 8.4 (0.2) | 4.1 |
| GPUI | 208k | 9.05M | 0 | 82k | 53k | 79 | 97 | 5.8 (0.2) | 6.8 |
| Rune | 284k | 16.58M | 0 | 89k | 55k | 148 | 152 | 6.0 (0.0) | 9.4 |

## Runs

| Run | Pass | Uncached tokens | Processed tokens | Cost | Turns | Tool calls | Shots (failed) | Wall min | Checklist | Why not |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| chat-stencil-1 | ✓ | 74k | 882k | $0.03 | 21 | 27 | 9 (1) | 2.0 | 100% |  |
| chat-stencil-2 | ✓ | 64k | 586k | $0.02 | 18 | 19 | 9 (0) | 1.6 | 100% |  |
| chat-stencil-3 | ✓ | 40k | 289k | $0.01 | 12 | 14 | 4 (0) | 1.1 | 100% |  |
| chat-stencil-4 | ✓ | 58k | 1.14M | $0.02 | 28 | 31 | 12 (1) | 2.3 | 100% |  |
| chat-stencil-5 | ✓ | 76k | 686k | $0.02 | 21 | 24 | 10 (0) | 1.7 | 100% |  |
| chat-electron-1 | ✓ | 177k | 1.55M | $0.04 | 46 | 48 | 21 (0) | 2.9 | 100% |  |
| chat-electron-2 | ✓ | 88k | 932k | $0.03 | 20 | 19 | 4 (0) | 2.1 | 100% |  |
| chat-electron-3 | ✓ | 103k | 1.23M | $0.04 | 26 | 25 | 5 (0) | 2.4 | 100% |  |
| chat-electron-4 | ✓ | 113k | 854k | $0.03 | 28 | 28 | 6 (0) | 1.7 | 100% |  |
| chat-electron-5 | ✓ | 67k | 993k | $0.03 | 28 | 27 | 5 (0) | 1.9 | 100% |  |
| chat-gpui-1 | ✓ | 398k | 4.24M | $0.10 | 79 | 78 | 5 (0) | 5.6 | 93% |  |
| chat-gpui-2 | ✓ | 569k | 5.19M | $0.13 | 85 | 84 | 42 (4) | 5.8 | 100% |  |
| chat-gpui-3 | ✓ | 406k | 4.75M | $0.11 | 75 | 74 | 33 (1) | 6.0 | 100% |  |
| chat-gpui-4 | ✓ | 383k | 3.03M | $0.09 | 61 | 71 | 8 (0) | 4.5 | 100% |  |
| chat-gpui-5 | ✓ | 184k | 5.37M | $0.08 | 77 | 76 | 30 (1) | 5.8 | 97% |  |
| chat-rune-1 | ✓ | 517k | 4.06M | $0.11 | 51 | 73 | 5 (0) | 4.5 | 100% |  |
| chat-rune-2 | ✓ | 318k | 4.35M | $0.08 | 80 | 79 | 18 (1) | 4.6 | 100% |  |
| chat-rune-3 | ✓ | 244k | 2.97M | $0.06 | 63 | 65 | 15 (0) | 3.5 | 100% |  |
| chat-rune-4 | ✓ | 297k | 3.54M | $0.07 | 72 | 71 | 11 (0) | 3.8 | 97% |  |
| chat-rune-5 | ✓ | 422k | 4.36M | $0.09 | 85 | 84 | 7 (0) | 5.0 | 100% |  |
| dashboard-stencil-1 | ✓ | 51k | 829k | $0.02 | 28 | 27 | 16 (0) | 1.8 | 100% |  |
| dashboard-stencil-2 | ✓ | 42k | 644k | $0.01 | 24 | 25 | 9 (0) | 1.4 | 100% |  |
| dashboard-stencil-3 | ✓ | 45k | 681k | $0.02 | 25 | 24 | 13 (0) | 1.7 | 100% |  |
| dashboard-stencil-4 | ✓ | 33k | 567k | $0.01 | 21 | 23 | 11 (0) | 0.9 | 100% |  |
| dashboard-stencil-5 | ✓ | 59k | 683k | $0.02 | 22 | 25 | 4 (0) | 1.9 | 100% |  |
| dashboard-electron-1 | ✓ | 19k | 239k | $0.01 | 13 | 13 | 4 (0) | 0.8 | 100% |  |
| dashboard-electron-2 | ✓ | 55k | 948k | $0.02 | 31 | 31 | 15 (1) | 3.3 | 100% |  |
| dashboard-electron-3 | ✓ | 20k | 289k | $0.01 | 15 | 15 | 4 (0) | 0.8 | 100% |  |
| dashboard-electron-4 | ✓ | 20k | 243k | $0.01 | 13 | 17 | 3 (0) | 0.6 | 100% |  |
| dashboard-electron-5 | ✓ | 37k | 370k | $0.01 | 18 | 21 | 5 (0) | 1.0 | 100% |  |
| dashboard-gpui-1 | ✓ | 180k | 1.58M | $0.05 | 40 | 42 | 9 (1) | 3.0 | 100% |  |
| dashboard-gpui-2 | ✓ | 212k | 2.30M | $0.06 | 60 | 59 | 15 (0) | 3.5 | 100% |  |
| dashboard-gpui-3 | ✓ | 70k | 1.57M | $0.03 | 46 | 45 | 17 (0) | 2.2 | 100% |  |
| dashboard-gpui-4 | ✓ | 144k | 1.52M | $0.04 | 44 | 43 | 12 (0) | 2.9 | 100% |  |
| dashboard-gpui-5 | ✓ | 67k | 626k | $0.02 | 25 | 26 | 4 (0) | 1.1 | 96% |  |
| dashboard-rune-1 | ✓ | 257k | 3.19M | $0.07 | 62 | 66 | 4 (0) | 3.9 | 100% |  |
| dashboard-rune-2 | ✓ | 191k | 3.32M | $0.05 | 62 | 61 | 9 (0) | 3.5 | 100% |  |
| dashboard-rune-3 | ✓ | 81k | 2.15M | $0.03 | 56 | 55 | 5 (0) | 2.4 | 100% |  |
| dashboard-rune-4 | ✓ | 161k | 1.45M | $0.04 | 41 | 40 | 4 (1) | 1.7 | 96% |  |
| dashboard-rune-5 | ✓ | 139k | 2.97M | $0.04 | 66 | 65 | 8 (1) | 2.9 | 100% |  |
| motion-stencil-1 | ✓ | 55k | 776k | $0.02 | 25 | 24 | 8 (0) | 1.8 | 100% |  |
| motion-stencil-2 | ✓ | 42k | 494k | $0.01 | 17 | 16 | 6 (0) | 1.3 | 100% |  |
| motion-stencil-3 | ✓ | 73k | 871k | $0.02 | 25 | 29 | 6 (0) | 1.8 | 100% |  |
| motion-stencil-4 | ✓ | 70k | 994k | $0.02 | 29 | 28 | 20 (0) | 2.7 | 100% |  |
| motion-stencil-5 | ✓ | 152k | 4.13M | $0.06 | 58 | 59 | 20 (1) | 5.5 | 100% |  |
| motion-electron-1 | ✓ | 94k | 1.63M | $0.04 | 37 | 38 | 9 (1) | 4.2 | 100% |  |
| motion-electron-2 | ✓ | 103k | 1.55M | $0.04 | 34 | 33 | 8 (0) | 4.1 | 100% |  |
| motion-electron-3 | ✓ | 105k | 1.37M | $0.04 | 35 | 34 | 10 (0) | 3.7 | 100% |  |
| motion-electron-4 | ✓ | 84k | 979k | $0.03 | 29 | 28 | 6 (0) | 3.5 | 100% |  |
| motion-electron-5 | ✓ | 186k | 2.09M | $0.06 | 39 | 39 | 9 (0) | 5.6 | 100% |  |
| motion-gpui-1 | ✓ | 314k | 11.80M | $0.13 | 78 | 140 | 1 (1) | 8.3 | 100% |  |
| motion-gpui-2 | ✓ | 212k | 7.94M | $0.09 | 98 | 97 | 4 (0) | 6.8 | 100% |  |
| motion-gpui-3 | ✓ | 142k | 4.80M | $0.06 | 79 | 78 | 3 (0) | 5.9 | 100% |  |
| motion-gpui-4 | ✓ | 161k | 5.35M | $0.07 | 78 | 77 | 9 (0) | 4.7 | 100% |  |
| motion-gpui-5 | ✓ | 617k | 16.81M | $0.19 | 147 | 146 | 12 (0) | 9.6 | 100% |  |
| motion-rune-1 | ✓ | 508k | 13.11M | $0.15 | 127 | 126 | 7 (0) | 8.8 | 100% |  |
| motion-rune-2 | ✓ | 309k | 20.07M | $0.15 | 148 | 159 | 2 (0) | 10.3 | 100% |  |
| motion-rune-3 | ✓ | 496k | 19.62M | $0.17 | 161 | 162 | 7 (0) | 9.4 | 100% |  |
| motion-rune-4 | ✓ | 244k | 12.51M | $0.11 | 119 | 118 | 6 (0) | 7.3 | 100% |  |
| motion-rune-5 | ✓ | 312k | 19.44M | $0.15 | 152 | 152 | 8 (0) | 9.9 | 100% |  |
