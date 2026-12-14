# Repository Guidelines

## Project Overview

This repository is **Tern**, a GPU-accelerated multiplexing terminal, and the native Rust UI stack it is built on:

- **Tern (`crates/tern`)**: tabs of split panes over a session daemon that keeps programs running when windows close, shell integration, command lenses, native blocks (git, files and editor, browser, notebook, database, board, canvas, agent chats) and Luau plugins. Desktop on macOS, Windows and Linux; apps for iPhone, iPad and Android; a WebAssembly client in the browser.
- **The native workspace (`crates/*`)**: a retained DOM/CSS UI engine (`stencil-ui`), its layout, CSS, text, GPU renderer and app runtime, and the UI-free engines Tern's blocks draw (terminal core, git, text buffer, Markdown, diagrams, TeX, SQLite, notebooks).
- **The Tern SDK (`sdk/`)**: Tern Surface Protocol libraries for Rust, Python, Go and TypeScript, and example Luau plugins; mirrored to github.com/stencil-hq/tern-sdk.
- **The docs (`docs/`)**: Tern's user guide and plugin SDK book (mdBook), published at docs.stencil.so/tern and baked into the binary.

Stencil's services, web apps and other private apps live in other repositories.

Test fixtures, reference images and the docs' figures are not stored in Git: `just assets` fetches them from cdn.stencil.so (`tools/assets/manifest.tsv`). Builds need none of them; tests, clippy over test targets, scenario shots and the docs do, and their recipes run it first. Binaries a build embeds (app icons, the tray mark, Clawdi's sounds, fonts) stay in Git.

---

## Architecture

### Layers

- **App runtime**: apps run on `stencil-window` (`crates/window`), which runs `stencil-ui` documents in `stencil-platform` windows (`crates/platform`: macOS, Win32, Wayland/X11, iOS, Android, web canvas) with frame pacing, menus, accessibility and extensions. `stencil-harness` (`crates/harness`) adds the headless session, the scenario DSL, the control protocol and the `shot` / `serve` / `ctl` commands.
- **UI engine**: `stencil-ui` (`crates/ui`) is a retained DOM. It lays out through `stencil-layout` (block, flex, grid, absolute), cascades CSS through `stencil-css`, shapes text through `stencil-text`, and draws through `stencil-gfx`, whose own GPU layer (`crates/gfx/src/gpu`) runs on Metal (macOS, iOS), Direct3D 11, Vulkan or OpenGL (Windows; `STENCIL_GPU_API` picks the API), Vulkan or OpenGL (Linux, Android) and WebGPU (web).
- **Widgets and theme**: `stencil-kit` (behavioural widgets and motion) styled through a theme pack's tokens; `stencil-theme-geist` is the Geist Glass pack, `stencil-shell` the product layer over it.
- **Engines**: UI-free crates (`term`, `git`, `vcs`, `textbuf`, `markdown`, `db`, `notebook`, `board`, `files`, `procs`, `screen`, `net`, …) that Tern's views drive from background workers.

```
┌──────────────────────────────────────────────────────────────┐
│ Tern (crates/tern): windows, session daemon, blocks, plugins │
├──────────────────────────────┬───────────────────────────────┤
│ Views: termview, surface,    │ Engines: term, lens, git, vcs,│
│ code, editor, markdown-view, │ textbuf, db, notebook, board, │
│ diagram-view, canvas, kit    │ files, procs, screen, net     │
├──────────────────────────────┴───────────────────────────────┤
│ stencil-window + stencil-harness (runtime, headless, control)│
├──────────────────────────────────────────────────────────────┤
│ stencil-ui: DOM · css · layout · text · paint → stencil-gfx  │
├──────────────────────────────────────────────────────────────┤
│ stencil-platform · gfx/gpu: Metal, D3D11, Vulkan, GL, WebGPU │
└──────────────────────────────────────────────────────────────┘
```

### Core Subsystems

- **Frame pipeline (`crates/ui`)**: an immutable document model with per-frame updates (`Document::update` in `src/frame.rs`: animations → styles → layout → paint display lists → `gfx::Scene`). Painting runs on the main thread; subtrees given a fragment `Retention` (`Document::set_retention`, `src/retention.rs`; each Tern pane) record into retained `gfx::Fragment`s, re-recorded only when something inside changed, and the renderer draws each into its own canvas, planning and encoding changed canvases as jobs of the interactive thread pool (`crates/gfx/src/canvas.rs`).
- **Session daemon**: Tern's panes run in a daemon process; windows (desktop, phone, `tern web serve` in a browser, `tern remote serve` on another machine) attach to it over its protocol (`crates/tern/proto/*.proto`). Panes outlive their windows.
- **Terminal and command lenses (`crates/term`, `crates/lens`, `crates/termview`)**: `stencil-term` parses a shell on a pseudoterminal into a kitty-compatible screen model; `stencil-termview` draws it as retained rows. Tern reads semantic prompt markers (OSC 133); recognized commands (git, cargo, docker, kubectl, …) get native lens views, other output stays in the grid.
- **Tern Surface Protocol (`crates/surface`)**: programs describe a UI as a tree of nodes; Tern diffs it into retained DOM and CSS and draws it natively. The SDKs in `sdk/` speak it.
- **Plugins (`crates/plugins`)**: Luau packages with a host half (in the session daemon: blocks, lenses, pane hooks) and a window half (on each window's UI thread: commands, keys, CSS, layout).
- **Framework boundary**: framework crates must not depend on app crates or name apps; `just boundary` (`tools/framework-boundary.py`) reports violations.

---

## Key Directories

```
.
├── crates/                 # Cargo workspace (with sdk/rust)
│   ├── tern/               # Tern: the `tern` binary, session daemon, blocks, CHANGELOG.md, goldens/
│   ├── tern-console/       # Windows `tern.com` console launcher
│   ├── tern-tray/          # macOS menu bar icon, Tern.app's helper app
│   ├── tern-web/           # Web client (WebAssembly, WebGPU) attached to `tern web serve`
│   ├── tern-player/        # `.ompcast` pane recording player (WebAssembly)
│   ├── tern-icons/         # Tern's icon set over stencil-icons
│   ├── clawdi/             # Clawdi, Tern's desktop pet that tracks coding agents
│   ├── carly/ ask/         # Carly assistant engine; `tern ask` (`?` at the prompt)
│   ├── acp/ acpchat/       # Agent Client Protocol client; Tern's native ACP chat
│   ├── prompt/             # Native prompt bar segments
│   ├── plugins/            # Luau plugin engine
│   ├── surface/            # Tern Surface Protocol renderer
│   ├── term/ termview/     # Terminal core (PTY, VT, kitty protocols); its retained grid view
│   ├── lens/               # Command lenses (OSC 133)
│   ├── docs/               # docs/src baked into the binary, with search
│   ├── window/             # App runtime: windows, frame pacing, menus, accessibility, extensions
│   ├── harness/            # Scenarios, headless sessions, control protocol, shot/serve/ctl
│   ├── platform/           # Window hosts: macOS, Win32, Wayland/X11, iOS, Android, web
│   ├── ui/                 # Retained DOM: tree, cascade, layout, paint, events, animation, text input
│   ├── ui-loaders/         # Host resource loaders (images, SVG off the UI thread)
│   ├── layout/ css/        # Box layout (block, flex, grid, absolute); CSS parser and cascade
│   ├── text/               # Font matching, shaping, line breaking, glyph rasterization
│   ├── gfx/                # Renderer and compositor on its own GPU layer (`src/gpu`)
│   ├── effects/            # Vendor CSS effects, procedural paints, screen transitions
│   ├── kit/                # Widgets and motion styled through theme tokens
│   ├── theme-geist/        # Geist Glass theme pack and fonts
│   ├── shell/              # Product theme layer over Geist
│   ├── chrome/ devtools/   # Default document chrome (tooltips, menus); Chrome-style DevTools
│   ├── system/ webview/    # Dialogs, notifications, shortcuts; native web views
│   ├── spelling/ secrets/  # Spell checking; secure storage (keychain or file fallback)
│   ├── i18n/ i18n-macros/  # Translation catalogs (`locales/*.toml`)
│   ├── icons/ icons-build/ fonts-symbols/   # Icon sets and their build helper; Nerd Font symbols
│   ├── macros/ cfg/        # `ui!`, `#[app]`; target-class cfg aliases
│   ├── code/ editor/       # Code view; file views (hex, image, 3D, Markdown, Word, compare)
│   ├── textbuf/ diff/      # B-tree rope, change sets, undo, OT; Myers diff
│   ├── highlight/          # Syntax highlighting into `.tk-*` token classes
│   ├── markdown/ markdown-view/   # CommonMark/GFM parser; its DOM view
│   ├── diagram/ diagram-view/     # Native Mermaid layout and SVG figures; their view
│   ├── tex/ math/          # TeX math typesetting; vectors, matrices, rects on std::simd
│   ├── tikz/               # TikZ pictures interpreted into SVG
│   ├── svg/ svg-gfx/ path/ media/ xml/   # SVG model, its renderer, outlines, SVG loading, XML
│   ├── image/ mesh/ model/ # Raster codecs; 3D model parsers; 3D model elements
│   ├── canvas/ board/      # Infinite canvas; Markdown task board
│   ├── db/ notebook/       # SQLite and data-file engine; Jupyter notebook engine
│   ├── git/ vcs/           # Git client core; in-process gitoxide reads
│   ├── files/ procs/       # File tree engine; process sampler
│   ├── screen/ net/        # Screen capture and sharing; mesh transport
│   ├── e2b/ sshkey/        # E2B sandboxes; OpenSSH keys and signatures
│   ├── login/ os/ sys/     # Login environment and omp; OS primitives
│   ├── io/ thread/         # Async I/O runtimes per QoS class; threads and pools per QoS class
│   ├── trace/ time/        # Tracing subscriber, logs, Perfetto traces; wall clock
│   ├── hash/ cache/        # Every hash; weighted LRU cache
│   ├── color/ input/       # Typed colors; key, pointer and gesture vocabulary
│   ├── encoding/ hpatch/   # SIMD base64; HDiffPatch binary patches
│   ├── checkout/           # Finds a developer crate at run time
│   └── shader-bench/       # GPU timing and pixel parity for the WGSL shaders
├── sdk/                    # Tern SDK: rust/, python/, go/, typescript/, plugins/examples/ (the mirror adds crates/plugins/types/tern.d.luau)
├── docs/                   # mdBook: src/ (guide, concepts, protocol, reference, …), figures/, theme/
├── vendor/                 # Patched third-party crates ([patch.crates-io]) and their .patch files
├── tools/
│   ├── assets/             # assets.py and manifest.tsv: the binary assets on cdn.stencil.so (`just assets`)
│   ├── build/              # Packaging, signing, release (release.sh), changelog.ts, tern-sdk.sh
│   ├── tern/               # Benchmarks (VT, window, launch, omp), videos, Markdown fuzzer
│   ├── android/ ios/       # Mobile build, run and test scripts
│   ├── linux/              # Containerized Linux verification (Weston, Xvfb)
│   ├── oracle/             # Fixture generators checking Rust against Chrome and references
│   ├── css/ icons/ i18n/   # Stylesheet, icon and translation maintenance
│   ├── ci/                 # CI runner helpers
│   ├── licenses/           # THIRD-PARTY-NOTICES.txt's generator, header, notice list and crate renderer
│   └── framework-boundary.py
├── .github/workflows/      # tern.yml (release builds), tern-sdk.yml (SDK mirror), ci.yml
└── .omp/                   # Assistant skills (native-app-design) and GUI control tools
```

---

## Development Commands

`just` lists every recipe; `just --list` shows each one's description.

### Setup

```bash
just assets                                      # Fetch the test fixtures and docs figures Git doesn't store
```

### Building & Running

```bash
just tern [dir] [flags...]                       # Run Tern (release) with one tab in dir
just tern-install                                # Build, sign and install /Applications/Tern.app, restart into it (macOS)
just tern-install-defer                          # Same, without the restart
just clawdi-demo [args]                          # Preview reactions on the running desktop pet
just tern-web                                    # Build the web client into target/tern-web (`tern web serve`)
just tern-player                                 # Build the .ompcast player into target/tern-player/pkg
just tern-ios [args] / tern-ios-sim / tern-ios-run [device]   # iOS builds (see `just --list`)
just tern-android [args] / tern-android-emu      # Android APK; emulator run
```

### Linting, Formatting & Type Checking

```bash
just fmt                                         # Format Rust in place
just fmt-check                                   # Check formatting (CI gate)
just clippy                                      # Clippy across the workspace
just lint                                        # fmt-check + clippy
just check                                       # Typecheck the workspace
just check-pkg <pkg>                             # Typecheck one crate
just check-macos / check-windows / check-linux   # Cross-target lint and typecheck
just check-tern-web / check-tern-android         # Typecheck Tern for wasm32 / Android
just boundary                                    # Framework/app boundary report
```

### Testing & CI

```bash
just test                                        # Every workspace test (nextest + doctests)
just test-pkg <pkg>                              # One crate, e.g. just test-pkg stencil-term
just sdk-test                                    # SDK tests: Rust, Python, Go, TypeScript
just linux-verify                                # Linux build, Wayland and X11 checks in a container
just ci                                          # The CI gate locally (fmt, notices, clippy, check-macos, check-windows, test)
just third-party-notices [--check]               # Regenerate (or check) THIRD-PARTY-NOTICES.txt
just tern-omp-bench / remote-bench [args]        # Frame and remote benchmarks over recordings in TERN_BENCH
```

The benchmark recordings are real sessions and stay private: `TERN_BENCH` names their directory (`omp/`, `session/`), by default `../tern-wip/bench/tern`. The stencil-net field runbook lives in tern-wip's `net/TESTING.md`.

### Scenarios & Shots

```bash
just tern-shots [scenarios]                      # Render crates/tern/goldens to target/shots/tern/
just devtools-shots [scenarios]                  # Render crates/devtools/goldens with Tern
just clawdi-shots [scenarios]                    # Render crates/clawdi/goldens
just tern-audit [scenarios]                      # Touch audit of the goldens on an iPhone → target/audit/tern-phone/
just tern-render [args]                          # Render TSP views (HTML + CSS or .tsp) to PNGs
```

### Docs

```bash
just tern-sdk-docs                               # Serve docs/ with live reload (mdbook)
just tern-sdk-figures [files]                    # Re-render docs/figures → docs/src/figures
just tern-sdk-site [out]                         # Build the published site into target/tern-sdk-site
```

---

## Code Conventions & Common Patterns

### Formatting & Style

- **Rust**: hard tabs at a display width of 3 (`rustfmt.toml`), max width 100, edition 2024. Imports merged per crate (`imports_granularity = "Crate"`) and grouped `StdExternalCrate`.
- **TypeScript** (`tools/`, `sdk/typescript`): 3 spaces, single quotes, semicolons, no parens around a single arrow parameter (`.oxfmtrc.json`); no `any`, unused names prefixed `_` (`.oxlintrc.json`).

### Banned Patterns (enforced by `clippy.toml`)

- **Mutexes**: `std::sync::Mutex` and `MutexGuard` are forbidden. Use `parking_lot::Mutex`.
- **Channels**: `std::sync::mpsc` and `crossbeam_channel` are forbidden. Use `flume::{unbounded, bounded, Sender, Receiver}`; `flume::Selector` waits on several (arms are tried in order, `wait_deadline` stands in for a timer), and `recv_async`/`send_async` serve tokio tasks on the same channel.
- **Errors**: `anyhow` is banned. Define error enums with `thiserror`.
- **Date & time**: `chrono` is banned. Use `jiff` (e.g. `jiff::Timestamp::now`).
- **Hashing**: every hash goes through `stencil-hash` (`crates/hash`); `rustc_hash` and `std::hash::DefaultHasher` are banned. Tables are `stencil_hash::{HashMap, HashSet}` (fixed seed: same order every run); maps keyed by what the network sends stay `std`'s. Content hashes kept in memory: `stencil_hash::{hash, hasher}`. Stored or sent: `stencil_hash::{stable_hash, StableHasher}` (XXH3). FNV-1a (`fnv1a_*`, `Fnv32`, `Fnv64`) only for names that already exist. Protocol and crypto hashes (SHA-2, CRC-32, rsync's XXH3) stay with their crates.
- **Threads**: `std::thread::spawn` and its kin are banned; see [Concurrency](#concurrency).
- **Unsafe**: every `unsafe` block is preceded by a `// SAFETY:` comment stating the invariants it relies on.

### Error Handling

Typed domain errors per crate:

```rust
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
	#[error("terminal session {0} not found")]
	NotFound(SessionId),
	#[error("pty failed to spawn: {0}")]
	SpawnFailed(#[from] std::io::Error),
}
```

### Concurrency

- The main UI thread runs the event loop and document updates; heavy work (syntax highlighting, git diffing, file system crawls, process sampling) runs on background workers that talk to the UI over `flume` channels.
- **Starting threads**: only through `stencil-thread` (`crates/thread`), which puts every thread in a QoS class (`Qos::Interactive`, `User`, `Utility`, `Background`; macOS otherwise leaves it in the default class with compilers): `stencil_thread::Builder` for long-lived or blocking work (sockets, pipes, children, channel loops), `stencil_thread::pool(qos)` for short CPU-bound jobs (rayon; parallel iterators go inside `pool(qos).install`). Async I/O uses `stencil-io`'s tokio runtime for its QoS class.

### State & UI Patterns

- **`stencil-ui`**: retained DOM; elements derive state from document models. A running app restyles without recompiling over the control socket (`css reload` / `gui_css`); see [CSS Changes](#css-changes).
- **Colors**: typed colors from `stencil-color` (`Rgb8`, `Rgba8`, `Oklab`); no raw integer triples or hand-parsed hex. Stylesheets use semantic `light-dark()` tokens.
- **Vertical alignment (native CSS)**: no pixel nudges (`top: ±1px`, one- or two-pixel `translate`, 1–3px `margin-top`/`padding-top`, `vertical-align: ±1px`, `height` = `line-height` centering). Trim the text instead (`text-box: trim-both cap alphabetic` on the text's own element, then center), and center text in a fixed-height box with `align-content: center`. Boxes and baselines snap to device pixels like Chrome; a pixel still off is an engine bug to fix in `crates/ui`/`crates/text`. The native-app-design skill (§3) has the details.
- **Time in the UI**: animations and timers read the document clock (`ui.now`), never `Instant::now`.
- **Floating chrome (native CSS)**: floating surfaces use the built-in `glass()` material through the tokens (`--pop-fill`/`--pop-filter`, `--modal-fill`/`--modal-filter`, or `glass(clear|frosted)`), never a hand-rolled `blur()`/`saturate()` stack or rim; see the `native-app-design` skill (`references/glass.md`).

### Banned UI Patterns

Each of these reads as generated UI. Never add one, in native CSS (`crates/*/styles/*.css`), views, plugin sheets or docs samples; one you find in code you touch is yours to replace. The `native-app-design` skill has what replaces them (`references/recipes.md`).

- **Side stripes on rounded boxes**: no colored bar down the leading or trailing edge of anything with a `border-radius`, where it bends around the corner or is cut by it: `box-shadow: inset 2px 0 0 <color>`, `border-left: 2px solid <color>`, a `::before` or `<i>` strip pinned to the edge, and the half-rounded callout built around one (`border-radius: 0 6px 6px 0`). A status goes on one icon, dot or chip, or on a filled symbol (a disc of the tone under a white glyph, as the notification badge `.tn-bn-k`); a note is a tinted callout rounded on every corner with a hairline of its own tone (the chip recipe's fill and ring); where a dragged item lands is a mark in the gap between items, not a bar on an item's edge. A straight bar on a square, full-bleed row (a marked code line, a diff gutter) and a blockquote's rule are not this.
- **Accent for selection**: no accent bar, accent tint or accent ring on a selected row. Rows take the neutral plate (`--row-cur`, `--row-cur-idle`), sidebar-like lists the lifted card (`--sel-bg`, `--sel-shadow`), a chosen content row a check glyph; the accent ring is the keyboard's (`--row-focus`).
- **Two markers for one fact**: what a chip, an icon or a tint already says gets no second marker (a stripe beside a mode chip, a bar on a tinted card). Pick one carrier; a marker a newer one replaced is deleted in the same change.
- **Decorative hue**: idle chrome is ink (`--t2`, `--t3`); a hue appears only where it says something (a state, a tone, a diff sign, the one primary action), never one per item for variety. No gradient text or fill outside the few hero marks `--grad` is for, and no colored glow or tinted shadow: shadows are black at low alpha (`bun tools/css/shadows.ts`), and only `--live` presence and omp's thinking level glow.
- **ALL-CAPS labels**: no ALL-CAPS section labels, no `text-transform: uppercase`.
- **Web-page defaults**: no underlined links, no default scrollbars (`scrollbar-width: thin|none`), no browser-blue focus rings.

`rg -n 'inset -?[2-4]px 0 0|border-(left|right): *[2-3]px solid' crates/*/styles sdk` lists the side bars the sheets hold, to check a change against: a new hit must sit on a square, full-bleed row or be a blockquote's rule.

### Logging & Diagnostics

- No `eprintln!` or ad-hoc loggers. Crates log through the `tracing` facade (`trace_span!`, `debug_span!`, `info!`, `warn!`, `error!`).
- The subscriber (`stencil-trace`) writes rolling log files in the platform log directory (`~/Library/Logs/<App>` on macOS, `%LOCALAPPDATA%\<App>\Logs` on Windows), warnings and errors to stderr, and Chrome traces (`.json`, for ui.perfetto.dev) with `STENCIL_TRACE=1` or between the control commands `trace start` and `trace stop`.

### Third-Party Code, Assets and Notices

- `THIRD-PARTY-NOTICES.txt` gathers the notices and license texts of everything Tern's packages contain from others. Every package carries it beside `LICENSE` (Tern.app's `Contents/Resources`, the Linux and Windows `tern/` folder and installer, the APK's `assets/`, the iOS app), and packaging fails without either.
- `just third-party-notices` writes it (`tools/licenses/third-party-notices.sh`): `tools/licenses/header.txt`, then the notice files `tools/licenses/components.txt` lists, then the Rust crates cargo-about 0.8.2 lists from `Cargo.lock` (`about.toml`), each with every license and notice file it publishes (`tools/licenses/crates.py`). CI's `notices` job fails when the committed file is stale.
- Regenerate and commit it with any change to `Cargo.lock` (a dependency added, removed or bumped), `about.toml`, or a listed notice. A crate under a license `about.toml` doesn't accept fails generation: add the license there only after checking it allows shipping in Tern, never to silence the failure.
- A new font, icon, grammar or other data compiled into Tern, code ported or translated from another project, and anything a package carries beside the program gets a `NOTICE.md` beside it: what it is, the upstream version or commit, and the upstream license text copied from the upstream repository. List shipped ones in `components.txt`; test fixtures and docs-only assets get their notice but stay out.

---

## Important Files

| File | Purpose |
|------|---------|
| `crates/tern/src/main.rs` | Tern entry point. |
| `crates/tern/CHANGELOG.md` | Tern's release notes; see [Changelog](#changelog). |
| `crates/clawdi/src/lib.rs` | Clawdi, the desktop pet Tern opens. |
| `crates/window/src/lib.rs` | App runtime: windows, frame pacing, menus, extensions. |
| `crates/harness/src/scenario.rs` | Scenario DSL. |
| `crates/ui/src/tree.rs`, `crates/ui/src/frame.rs` | The `Document` and its frame pipeline (`Document::update`). |
| `crates/term/src/screen.rs` | Terminal grid state machine, escape sequence decoding, damage tracking. |
| `crates/textbuf/src/rope.rs` | Persistent B-tree rope text buffer. |
| `THIRD-PARTY-NOTICES.txt` | Third-party notices every package carries; see [Third-Party Code, Assets and Notices](#third-party-code-assets-and-notices). |
| `Cargo.toml` | Workspace manifest: members (`crates/*`, `sdk/rust`), profiles, `[patch.crates-io]` into `vendor/`. |
| `.cargo/config.toml` | Per-target rustflags, MSVC linker flags, workspace feature unification. |
| `rust-toolchain.toml` | Pinned nightly toolchain and extra targets. |
| `clippy.toml` | Lints and banned types, methods and macros. |
| `rustfmt.toml` | Rust formatting (hard tabs, width 100, edition 2024). |
| `.config/nextest.toml` | Nextest profiles: no retries, slow-test timeouts, GPU tests one at a time on macOS. |
| `justfile` | Every workspace command. |
| `docs/book.toml` | The docs book (mdBook), published at docs.stencil.so/tern. |

---

## Runtime & Tooling

- **Rust**: the nightly pinned in `rust-toolchain.toml`, edition 2024.
- **JavaScript / TypeScript** (`tools/`, `sdk/typescript`): **Bun** only; never `npm`, `pnpm` or `yarn`.
- **Python** (`tools/`, `sdk/python`): **uv** (`uv run`); never `pip` directly.

### Rust Builds & the Compile Cache

kache (`rustc-wrapper` in `~/.cargo/config.toml`, where set up) serves a crate only when its sources, flags, target, features and the compiled output of every dependency match an earlier build. Everything else compiles:

- **Everything above an edited crate.** An edit to `stencil-gfx`, `stencil-ui` or `stencil-platform` recompiles the 30-odd workspace crates above it, and cargo relinks every binary and test binary over them.
- **Every new profile, target or feature set**, for every crate in it. Iterate in the dev profile (`cargo check -p <crate>`, `cargo nextest run -p <crate>`); build `--release` to measure performance, not to run tests. Leave out `--all-features` and extra `--features` unless the change is behind them.
- **Every new target directory.** Build in the `target/` of the checkout you edit; don't give an agent its own `CARGO_TARGET_DIR`. A checkout at another commit rebuilds everything above the crates that differ.

`cargo build --release -p stencil-tern` links `tern` alone; the bundle's helper `tern-tray` is a package of its own (`-p stencil-tern-tray`). `kache explain <crate>` names why a crate missed; `kache stats` shows the hit rate.

Builds of one checkout and profile take turns on a lock over the build directory; the others print `Blocking waiting for file lock on build directory`, or nothing, and wait. That build is queued, not stuck: wait for it. Stop only a build you started, through the tool that started it, never by pattern (`pkill -f nextest`, `pkill -f "cargo build"`): the pattern matches every session's builds, and killing `cargo nextest` leaves its `cargo test --no-run` child building for nobody, holding the lock, until it dies on a broken pipe.

---

## Testing & QA

### Rust Tests (`cargo nextest`)

- Unit tests live inline: `#[cfg(test)] mod tests { ... }`.
- Integration tests live in `crates/<crate>/tests/*.rs`. Each test binary links its crate and all its dependencies, so stencil-tern, stencil-surface, stencil-gfx, stencil-css and stencil-ui link theirs into one (`tests/it.rs`, `autotests = false`): a new test file there is a `mod` in `it.rs`, and shared helpers are declared there once and used via `crate::`. Methods a file adds to a shared type (`impl Pane { … }`) are visible to every file of the binary: put a helper two files need in the shared module, and give file-local ones names no other file uses.
- `just test` runs `cargo nextest run --workspace` then the doctests; `just test-pkg <pkg>` one crate.
- **Zero retries** (`retries = 0`): a flaky test is broken code.

### GUI Scenarios & Goldens

Deterministic scenario scripts (`crates/tern/goldens/*.txt`, `crates/devtools/goldens/*.txt`, `crates/clawdi/goldens/*.txt`) drive headless sessions to check pixels and layout:

- **Scenario DSL**: plain-text commands (`size 1280 800`, `click #tab-2`, `key Enter`, `wait 100`, `shot golden-name`), documented in `crates/harness/src/scenario.rs`.
- **Deterministic backends**:
  - `STENCIL_SCREEN_SOURCE=synthetic` replaces display captures with predictable test cards.
  - `STENCIL_PROCS_SOURCE=synthetic` (forced in every headless Tern) replaces the machine's processes, CPU, memory and GPU figures with a fixed table (`crates/procs/src/synthetic.rs`), sampled when a monitor starts and on refresh only (`procs sample` in scenarios); profiles recorded from it are a fixed folded profile.
  - Headless sessions use a virtual monotonic clock and an in-memory store for secrets (`crates/secrets`), bypassing the OS keychain.
  - Virtual time stands still while a world command waits for background work (`Settle::Until`, `Settle::Retry`), so the same script shoots the same pixels. A wait that needs app time to pass (an animation ending, a `ui.after` delay) returns `Settle::Await` and answers `Awaiting::Work` while work is out, `Awaiting::Clock` while only the clock can help.
- **Videos**: `record start NAME [fps N] [speed X]` … `record stop` in a scenario (`tern shot script.txt`) or over `serve` (the `gui_record` tool) films the target document into `NAME.mp4` beside the shots, a frame every `X × 1000 / N` ms of virtual time, encoded by `ffmpeg`. `speed 20` makes a time-lapse, `speed 0.25` slow motion; `record speed X` changes pace mid-take. Headless only; `read` the `.mp4` for a frame grid.
- **Accessibility audits**: no test plays the goldens for accessibility (too slow for CI); audit a screen with `ctl a11y` (or the scenario `a11y ACTION SELECTOR`) on a headless `serve`, or `stencil_harness::audit::audit` on a document.

### Screenshots & Inspection

Never screenshot or drive a native app through the OS: no `screencapture`, `CGWindowListCopyWindowInfo`/Quartz, `osascript` or accessibility scripting. They need Screen Recording permission, capture whatever covers the window at the display's scale, race the next frame, and return pixels without layout. The control protocol does all of it:

- **Default to headless**: start `tern serve --control SOCK --out DIR` as a background job and send lines with `tern ctl --control SOCK "<line>"` or the `gui_*` tools (`endpoint` set to `SOCK`). No window opens, time is virtual, and `shot NAME` writes `DIR/NAME.png` plus its layout JSON; `dump`, `tree SEL`, `pick X Y` and `state` answer what pixels can't. `tern help dev` lists the lines that reach a state (`size`, `click`, `key`, world commands); a repro you rerun goes in a script for `tern shot script.txt`.
- **A real window** (`tern --control SOCK`) only for what headless lacks: native web pages (browser blocks and PDF, video and audio file blocks show in a platform web view; headless shows none) and OS-drawn window chrome. Drive it over the same socket; `shot`, `dump` and `tree` work there too.
- **Native pages**: `shot` renders the document, never a native page (the element holding one paints its own content). `tree` marks those elements `web` with their `url`; `webcall SEL {"op":"capture"}` (the `gui_webcall` tool, which returns the image) answers the page's pixels as `{"data": base64 PNG, "width", "height"}`, `{"op":"eval",…}` reads its DOM. Ops: `crates/webview/src/call.rs`.

### CSS Changes

Asked to change native CSS (`crates/*/styles/*.css`, `crates/ui/src/style/ua.css`)? Try it on a binary you already have before rebuilding. Apps compile their sheets in but remember each one's source file, and the control command `css reload` swaps in every sheet edited on disk since the build.

1. From the repo root (sheet files resolve from the app's cwd upward), start a headless session on an existing build (`target/release/tern` or `target/debug/tern`) as a background job. A window started with `--control EP` works the same.
   ```bash
   target/release/tern serve --control /tmp/tern-css.sock --out /tmp/tern-css
   ```
2. Drive it to the UI you're styling with scenario commands (`tern help dev` lists them) and shoot the before state (PNG and layout JSON under `--out`):
   ```bash
   target/release/tern ctl --control /tmp/tern-css.sock "size 1280 800"
   target/release/tern ctl --control /tmp/tern-css.sock "status-bar on"
   target/release/tern ctl --control /tmp/tern-css.sock "shot before"
   ```
3. Edit the real CSS file, then send `css reload`. The reply has:
   - `reloaded`: sheets swapped in place, each with its `errors` (line and column in the file). An invalid declaration is dropped and the rest applies, so fix every error.
   - `failed`: files it could not read; `not found from DIR` means the lookup started outside the checkout (`ctl` looks from its own cwd, a raw socket client from the app's).
   - `unchanged`: the count of the rest. Your sheet isn't in `reloaded`? This app doesn't load that file: bare `css` lists every sheet's `name` and `file`.
4. Check the result with `shot after`, `dump SEL` (box, color and font of each match), `tree SEL` and `pick X Y`. Repeat steps 3–4 until it's right.
5. Rebuild once and run the scenarios and tests covering the change. Reload swaps CSS only: classes, elements or state the CSS needs from Rust need the rebuild first (an empty `dump SEL` is the tell).
6. `quit` stops the session.

- `{"ok":true,"dropped":0}` in reply to a raw `css reload`, or `css: DIR: Is a directory` to `ctl`'s (which sends `css reload DIR`), means the binary predates the command or its `DIR` (it took `reload` for a sheet name). Rebuild, or use `css NAME PATH` with the name bare `css` lists (Tern's own `shell.css` and `prefs.css` are `tern-shell.css` and `tern-prefs.css`).
- Whole scenarios with edited CSS, no rebuild: `tern shot SCENARIO… --css .` reads the app document's sheets again before each scenario (the lookup of `css reload DIR`: from `DIR` up) and prints each parse error; a document opened later (DevTools) keeps its compiled sheets. Use it for before/after comparisons: a served session's clock follows real time between commands, a shot's does not, so only `shot` gives the same pixels twice.
- Throwaway overrides: `css patch /abs/path/patch.css` adds a sheet after all others (it beats equal specificity, not higher), `css reload` re-reads it too, and `css patch` drops it. Through `ctl`, a relative PATH resolves against your cwd; over a raw socket (`gui_css`), against the app's.
- Restyling the Tern you run in (a developer build, such as `just tern`): `tern ctl "css reload"` from the checkout, in one of its panes, needs no `--control`: the session daemon relays it to the window showing that pane.
- omp agents have the same as tools: `gui_css` (`reload: true`), `gui_shot`, `gui_dump`, `gui_tree` and `gui_pick`, each with `endpoint` set to the socket.

### QA Rules

- **Test observable behavior, not plumbing**: a test fails when visible output or a protocol contract breaks, not when internals are refactored.
- **Purge**:
  - `P0`: tests with zero runtime assertions.
  - `P1`: snapshot/metadata baking (asserting static constants or echoed configuration nothing consumes).
  - `P2`: asserting specific prose in user-facing text or error messages without semantic impact.
  - `P3`: tautologies and bare does-not-panic checks.
  - `P4`: exact whitespace/formatting of output no parser consumes.
  - `P5`: mock mirroring (asserting a mock was called with mock arguments instead of observing real output).
- **Keep**:
  - Wire formats (JSON, binary framing, IPC and daemon payloads, TSP).
  - Branches and edges (zero, negative, overflow, near misses).
  - Invariants across state transitions (reconnects, cancellations, rollbacks).
  - Regression proofs for confirmed bugs.

---

## Changelog

`crates/tern/CHANGELOG.md` is Tern's release notes. It is baked into the binary (the note Tern opens after an update, and "What's new: release notes" in the palette) and published with every build and its Discord announcement, so its reader is someone using Tern, not someone reading the code. The commit message tells the developer story; the changelog says what changed for the user.

### Where Entries Go

- Add the entry in the same commit as the user-visible change, under `## Unreleased` in `### Added`, `### Changed`, `### Fixed`, `### Removed` or `### Breaking Changes`.
- Never add bullets to a released `## <version>` section unless asked: `bun tools/build/changelog.ts fix` (and `tools/build/release.sh`) moves them back to Unreleased. Rewording a released bullet in place is fine.
- Something still unreleased that you fix or adjust: edit its Unreleased entry. A bug no release shipped gets no Fixed entry.
- One entry per user-visible change. Merge related ones (four plugin image features → **Richer plugin images**).
- Entries that share an area go under a `#### <area>` subsection of their kind instead of repeating a prefix: `#### omp & agent chats`, `#### Tabs`, `#### Carly`, `#### macOS`, `#### Windows`, `#### iOS & Android`, `#### iPad`. Reuse an area the section already has; entries of no area come first, outside any subsection.
- Only changes that reach Tern users belong here, plugin authors included. Build, CI and other Stencil products don't.

### What to Write

- One line, usually one sentence, most under ~150 characters. Lead with what the user can now do or what now happens. The `###` heading already says Added/Fixed: write "Scroll speed setting (Settings › Terminal › Scrolling)", not "Added a scroll speed setting".
- Headline features get a bold name and a colon, and go first in their kind or area: `**Global hotkey**: set one in Settings › Keyboard (such as ⌥Space) to bring Tern to the front from any app and hide it again (macOS and Windows)`.
- Fixed entries name the symptom users hit, now gone: "`ls` on macOS no longer merges names one space apart into one entry". Don't name the cause or the code path.
- Name things as the UI does: Settings › Page › Item, palette command and menu titles, keys as chords (with the PC chord when it differs). Name the platforms when a change is limited to some.
- Use backticks only for what users type or edit: commands and flags (`tern remote update HOST`), environment variables, shell options, `settings.json`, `access.toml`.
- Say what a migration does to the user ("a value you set before goes back to the default"). For performance work, say what they notice ("reopens faster, uses less power"), not how it was done.

### What Not to Write

- Implementation: crates, modules, functions, types, caches, threads, protocols, algorithms, file paths in the repo.
- Developer-only changes: refactors, tests, goldens and scenarios, headless or control-socket behavior, tracing, build and CI, dependency bumps, comment and doc edits.
- Config identifiers (`settings.json` keys, palette command ids) when a Settings path or command title names the same thing.
- Every edge case, variant and example. If a clause only matters to someone reading the diff, cut it.
- Issue numbers, reporter names, commit hashes, or leading "Added"/"Fixed" verbs.

Before → after:

```
- Text no longer disappears after a block zooms in under the pointer: when the glyph cache runs out of room, Tern repacks it and draws the missing letters on the next frame
- Text no longer goes missing after zooming into a block
```
