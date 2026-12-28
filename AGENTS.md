# Repository Guidelines

## Project Overview

Tern is a native multiplexing terminal in Rust: panes run in a per-user daemon and outlive the windows showing them; shells sit beside native blocks (agent chats, git, files, browser, notebooks). It is built on StencilKit, the reusable UI stack in `lib/` (retained DOM, CSS, layout, text, GPU renderer), with no web view behind the interface. Use [FEATURES.md](FEATURES.md) to trace a feature to its source and [README.md](README.md#repository-layout) to map crate names to directories.

## Architecture & Data Flow

- **Output**: program → PTY reader thread → daemon loop (`app/tern/src/daemon/server.rs`), which parses with `Terminal::pump_tee` into the authoritative `stencil_term::Screen` and sends `Reply::Output` → window client (`daemon/client/shared.rs`) → `Inbox` → mirror `Terminal::remote`, parsed again by `Session::poll` (`app/tern/src/session/poll.rs`) → `Grid::draw` (`lib/termview/src/draw.rs`) → `Document::update` (animate → style → layout → paint) → `gfx::Scene` → GPU.
- **Input**: `stencil_platform::Event` → `lib/window` → document handlers → `lib/termview` → `Terminal::key` (`lib/term/src/pty.rs`) → `Link` → `Request::Input` / `Request::Key` → daemon → PTY.
- **Daemon protocol**: messages are defined in `app/tern/proto/*.proto` with Rust types in `app/tern/src/daemon/wire/`. Windows and daemons of different builds talk to each other: a new feature gets a protocol level in `wire/levels.rs`, and peers below it must keep working. `tern remote serve` (QUIC) and `tern web serve` (WebSocket) carry the protocol to other machines and browsers.
- **State**: `Tern` (`app/tern/src/view/mod.rs`) owns the `Document`, the view state and `Session` (`app/tern/src/session.rs`: spaces, tabs, panes, settings). `Tern::turn` (`view/window.rs`) applies host effects once per sync.
- **Views** are retained: build once with `ui!`, then mutate or patch. Components subscribe to inputs through `view/reactive.rs`; a document never borrows the window, so handlers return effects for the window to apply.
- **Seams**: `App` / `Doc` (`lib/window/src/{app,lib}.rs`), `Mode::{Window, Headless}`, `Link` (a terminal's far end), `Transport` (`daemon/client/socket.rs`), per-OS modules in `lib/platform`, and synthetic sources in `lib/procs` and `lib/screen`.

## Key Directories

- `app/tern/src/`: `daemon/` (server, client, wire, remote, web), `session/` (window-side model), `view/` (UI), `settings/`, `omp/` and `acp/` (agents).
- `app/tern-surface` (Tern Surface Protocol renderer), `app/tern-plugins` (Luau host; API types in `types/tern.d.luau`), `app/tern-lens` (command lenses).
- `lib/`: `term` (PTY, parser, screen; no UI), `termview`, `ui`, `css`, `layout`, `text`, `gfx`, `platform`, `window`, `harness` (headless and `ctl`), `kit` (widgets, tokens), `theme-geist`.
- `sdk/{rust,python,go,typescript}` and `sdk/plugins/examples`; `docs/src/guide/` is the user guide, `docs/src/guides/` the plugin author's.
- `vendor/` holds patched crates (`[patch.crates-io]` in `Cargo.toml`); `bench/` is a separate Cargo workspace.

## Important Files

- `app/tern/src/main.rs` dispatches `tern <subcommand>`; `app/tern/src/view/app.rs` holds the `#[stencil_window::app]` boot.
- `justfile` defines every workspace command. `Cargo.toml` holds all dependency versions and features (members use `dep.workspace = true`), lints and profiles; `.cargo/config.toml` mirrors the dev profile.
- **Generated, never hand-edit** (edit the source, then run the generator):
  - `lib/icons/src/files/table.rs`, `lib/icons/svg/mi-*.svg`: `just file-icons`
  - `app/tern/assets/icon/`, `app/tern/assets/tray.png`: `just tern-icons`
  - `app/tern/themes/omp.json`: `just tern-omp-themes`
  - `app/tern/goldens/fixtures/*.jsonl`: `just tern-omp-fixtures [names]`
  - `docs/src/figures/`: `just tern-sdk-figures` (sources in `docs/figures/`)
  - `lib/ui/tests/fixtures/chrome/*.{cases,expected}.txt`: `bun tools/oracle/chrome/gen.ts`
  - Protobuf messages go to `OUT_DIR`: edit `app/tern/proto/`, not `src/pb.rs`.

## Development Commands

`just --list` shows every recipe.

```sh
just check-pkg stencil-term          # typecheck one crate, all targets
just test-pkg stencil-term           # its nextest tests and doctests
just fmt                             # format Rust
just tern ~/src                      # run Tern (release build)
just tern-shots split --theme dark   # render scenarios to target/shots/tern/
just check-tern-web                  # typecheck the wasm32 client
just tern-sdk-docs                   # serve docs/ (needs mdBook)
just ci                              # fmt, clippy (host, macOS, Windows), all tests: slow, before pushing
```

Off a Mac, `just check-macos` (part of `just ci`) needs a macOS SDK in `SDKROOT` or `TERN_MACOS_SDK`, plus clang and LLVM's lld. `bun run format`, `check` and `fix` rewrite files; `bun run lint` only reports.

## Runtime/Tooling Preferences

- Use rustup with the nightly pinned in `rust-toolchain.toml`. Rust sources use hard tabs (`rustfmt.toml`).
- **JS/TS**: Bun only — never `npm`, `pnpm`, or `yarn`. **Python**: `uv run` only — never `pip`.
- **CDN assets**: test fixtures, reference images, and doc figures live on CDN (`tools/assets/manifest.tsv`), not in Git. Builds need none of them; tests, clippy, shots, and docs need `just assets` (their `just` recipes run it).
- **Build cache**: iterate in dev profile (`cargo check -p <crate>`, `cargo nextest run -p <crate>`). Don't use `--release` for tests, don't add `--all-features` or extra `--features` unless needed, and never set a custom `CARGO_TARGET_DIR` (all bypass the warm `target/` directory and trigger full workspace rebuilds).
- **Build locks**: `Blocking waiting for file lock on build directory` (or silent waiting) means queued, not stuck — wait. Only cancel builds you started through the tool that started them, never by pattern (`pkill -f nextest`, `pkill -f "cargo build"`): pattern kills hit other sessions and orphan `cargo test --no-run` holding the lock.
- **Framework boundary**: `lib/` holds the reusable crates, `app/` Tern's (folders prefixed `tern-`); a `lib/` crate must not depend on an `app/` crate or mention app names (`just boundary`).

## Code Conventions & Common Patterns

- **Errors**: `thiserror` enums in libraries (e.g. `TermError` in `lib/term/src/pty.rs`); `App::boot` returns `Result<_, String>`. `anyhow` is banned.
- **Async**: the UI thread runs no executor. Work goes to `stencil_thread::{Builder, blocking, pool}` and returns over a `flume` channel plus a `Wake`.
- **Retained-node APIs**: use the owner-scoped `Document` methods (`after_for`, `debounce`, `cancel_timer_for`, `add_image_for`) and `reconcile_children` or `ui!(patch ...)`; `clippy.toml` bans the unscoped forms.
- **UI strings**: `stencil_i18n::tr!("key", name = value)` with an `en` entry in the crate's `locales/*.toml`; `just translate` fills the other languages (needs a model endpoint).
- **Lint exceptions**: every `#[allow]` / `#[expect]` carries a `reason`.
- **API choices** — Use `parking_lot::Mutex`, `flume` channels (`Selector`, `recv_async`/`send_async`), `thiserror`, `jiff`, and `stencil-hash`. See `clippy.toml` for banned APIs and their replacements.
- **Threads and blocking work** — Use `stencil-thread` / `stencil-os` with the appropriate QoS class (`Interactive`, `User`, `Utility`, `Background`). Never use `std::thread::spawn`, `rayon::ThreadPoolBuilder`, `tokio::task::spawn_blocking`, or `tokio::net::lookup_host`.
- **Hashing**: `stencil_hash::{HashMap, HashSet}` uses a fixed seed (deterministic order); keep `std::collections::{HashMap, HashSet}` for maps keyed by untrusted network input. Use `hash`/`hasher` in memory, `stable_hash`/`StableHasher` (XXH3) when stored or sent, and `fnv1a_*` only for existing names.
- **Unsafe**: every `unsafe` block must have a preceding `// SAFETY:` comment stating its invariants.
- **Source paths**: no `env!("CARGO_MANIFEST_DIR")` outside build scripts — it makes every checkout compile its own copy of the crate. Use `stencil_checkout::crate_dir!()` (tests, examples) or a relative `include_*!`.
- **Logging**: `tracing` only — no `eprintln!` or ad-hoc loggers (`STENCIL_TRACE=1` or `ctl` `trace start`/`trace stop` writes Perfetto traces).
- **UI code**: use typed colors from `stencil-color` (no raw triples or hand-parsed hex) and semantic `light-dark()` tokens. Animations and timers must read `ui.now`, never `Instant::now`.
- **WGSL loops**: use hand-stepped `while` loops, never `for` (Naga's gated MSL loop hangs legacy AMD Metal); add new shader modules to `lib/gfx/tests/msl.rs`.

## UI & CSS

For any view, stylesheet, motion, or interaction work, read `.omp/skills/native-app-design/SKILL.md` and `.omp/skills/design-rulebook/SKILL.md` (scoped auto-triggered rules live in `.omp/rules/`). For non-trivial UI changes, propose 3–6 structurally distinct inline SVG mockups before editing code, propagate the chosen direction virally across owned pickers/popovers/sub-views, inspect rendered light/dark/mobile output before yielding, and never mutate user-visible UI just to appease a test.

- **No pixel nudges**: never use `top: ±1px`, 1–2px `translate`, 1–3px `margin-top`/`padding-top`, `vertical-align: ±1px`, or `height == line-height` centering. Use `text-box: trim-both cap alphabetic` on the text's own element and `align-content: center`. If a pixel is still off, fix `lib/ui` or `lib/text`.
- **Floating chrome**: always use `glass()` via tokens (`--pop-fill`/`--pop-filter`, `--modal-fill`/`--modal-filter`, `glass(clear|frosted)`), never hand-rolled `blur()`/`saturate()` stacks or rims.
- **Banned UI patterns** (never add in native CSS, views, plugins, or docs; replace any you touch; cross-stack rulebook: `skill://design-rulebook`):
  - *Side stripes on rounded boxes*: no colored leading/trailing edge bar (`inset 2px 0 0`, `border-left: 2px solid`, edge `::before`/`<i>` strips, half-rounded callouts). Straight bars on square full-bleed rows (marked code lines, diff gutters) and blockquote rules are fine. Enforced by `bun run lint:stripes`.
  - *Accent for selection & focus rings on feed cards*: no accent bar, tint, or ring on selected rows — use neutral plates (`--row-cur`/`--row-cur-idle`), lifted cards (`--sel-bg`/`--sel-shadow`) in sidebars, or a check glyph; `--row-focus` is keyboard focus on lists only, never notification/feed cards (`--plat-hl` neutral tint only).
  - *Card-in-card nesting & words in bubbles*: one surface per container (divide inside with `1px` `--l1` hairlines; inner terminals/code run flush); no text actions or status notices inside capsule pills (`bun run lint:controls`).
  - *Two markers for one fact & dead chrome*: pick one carrier (chip, icon, or tint) and delete duplicates across parent/child layers; collapse empty/done chrome with `display: none` (never `visibility: hidden` holding gaps); suppress `+1` collapse stubs; omit `Cancel | Select` / `Close | Use` footers on keyboard-dismissible popovers; attach hover tooltips **only** to unnamed icon buttons (or overflow-truncated text), never labeled controls or file rows.
  - *Generic dimmed modals for contextual prompts*: keep blocking chat prompts (`/btw`, `ask`, secret/paste/approval) inline or composer-morphing (iOS-27 style) rather than dimming the transcript behind centered modals; no separate "Agent Hub" pages.
  - *Decorative hue / glows*: idle chrome is ink (`--t2`, `--t3`), derived from the theme's background OKLCH hue only (`bun run lint:colors`); no `--grad` outside hero marks; shadows are black at low alpha (`bun run lint:shadows`); only `--live` presence, Carly turns, and omp's thinking level may glow.
  - *ALL-CAPS & web defaults*: no `text-transform: uppercase`, no underlined links, no default scrollbars (`scrollbar-width: thin|none`), no browser-blue focus rings, no Tailwind slate-blue darks (`#1e293b`/`#334155`).
  - *Explained fields*: no titled box around one text field, no accent ring or halo on it, no `↵ save · esc cancel` legend. Naming and renaming is an implicit field row (the skill's §5 Modal composition, `menus.rs` `open_rename`): the field as a menu's first row, its blank value as placeholder, offers as rows under it.

## GUI Inspection & Live CSS Reload

- **Never use OS tools** (`screencapture`, Quartz/`CGWindowListCopyWindowInfo`, `osascript`, OS accessibility) to screenshot or drive native apps. Use the control protocol (`tern help dev` lists commands).
- **Default to headless**: run `tern serve --control SOCK --out DIR` in the background and drive with `tern ctl --control SOCK "<cmd>"` (or `gui_*` tools). Headless uses virtual time, in-memory secrets, and synthetic procs (`STENCIL_PROCS_SOURCE=synthetic` forced; set `STENCIL_SCREEN_SOURCE=synthetic` for screen capture). Key commands: `shot NAME` (PNG + layout JSON), `dump SEL`, `tree SEL`, `pick X Y`, `state`, `a11y`, `record start/stop` (headless `.mp4`), `quit`.
- **Real window** (`tern --control SOCK`) only for native web views (browser, PDF/video/audio blocks) or OS window chrome. `shot` never captures native web views — use `webcall SEL {"op":"capture"}` or `{"op":"eval",...}` (`lib/webview/src/call.rs`).
- **Live CSS iteration (no rebuild)**: start `tern serve --control SOCK --out DIR` from the repo root on an existing binary, edit the real `.css` file, send `css reload` (fix every reported parse error; bare `css` lists loaded sheets; `css NAME PATH` loads a throwaway override and `css NAME` drops it), inspect with `shot`/`dump`/`tree`/`pick`, then rebuild once at the end.
  - Whole scenarios with edited CSS and exact pixel reproducibility: `tern shot SCENARIO... --css .` (`serve` advances real time between commands; `shot` uses pure virtual time).
  - Restyling a running dev Tern (`just tern`) from one of its panes: `tern ctl "css reload"` from the checkout needs no `--control`.

## Testing & QA

- Rust tests run on `cargo-nextest`, which skips doctests; `just test-pkg <package>` runs both. For one test: `cargo nextest run -p stencil-ui --tests --locked -E 'test(scoped_urls)'`.
- For changes spanning crates, `just test-changed` and `just clippy-changed` include dependent packages. Both default to `HEAD`. Pass a base ref such as `origin/main` to include branch commits.
- `just lint` checks Rust formatting and runs Clippy. `bun run lint` covers TypeScript and stylesheets. `just sdk-test` runs the Rust, Python, Go and TypeScript SDK suites.
- **Scenarios** are command scripts in `app/tern/goldens/<name>.txt` (also `lib/devtools/goldens`, `app/tern-clawdi/goldens`). `just tern-shots <name>` renders PNGs to inspect; it compares against no stored image.
- No coverage tool or threshold is configured. A test still running after 4 minutes is killed (`.config/nextest.toml`).
- **Single-binary integration tests**: `tern`, `tern-surface`, `stencil-gfx`, `stencil-css`, `stencil-ui`, and `stencil-window` use `autotests = false` with `tests/it.rs`. Add new integration tests as a `mod` in `it.rs`; a file not listed there never runs. Inherent `impl` methods on shared types are visible across all modules in that binary — put shared helpers in the shared module and give file-local ones unique names.
- **Zero retries** (`retries = 0`): a flaky test is broken code.
- **Headless scenario waits**: virtual time freezes during `Settle::Until` / `Settle::Retry`. Waits that need app clock time (animations, `ui.after_for`) must return `Settle::Await` (`Awaiting::Work` vs `Awaiting::Clock`).
- **Test observable behavior, not plumbing**: keep wire formats, edge cases, state-transition invariants, and regression proofs. Never add (and purge): assertion-less tests, static constant/metadata baking, fragile prose assertions, tautologies / bare does-not-panic checks, unparsed formatting assertions, or mock-mirroring tests.

## Changelog (`app/tern/CHANGELOG.md`)

Baked into Tern ("What's new") and posted to Discord — write for Tern users (including plugin authors), not developers.

- Add entries in the same commit under `## Unreleased` (`### Added`, `### Changed`, `### Fixed`, `### Removed`, `### Breaking Changes`). Never add bullets to released `## <version>` sections unless asked (rewording in place is fine). Fixing an unreleased feature edits its existing Unreleased bullet — no `Fixed` bullet for bugs no release shipped.
- One bullet per user-visible change (merge related ones). Group shared areas under `#### <area>` (`omp & agent chats`, `Tabs`, `Carly`, `macOS`, `Windows`, `iOS & Android`, `iPad`), ungrouped bullets first.
- Style: one concise sentence (~150 chars), no leading "Added"/"Fixed", headline features first as `**Name**: ...`, `Fixed` names the user symptom (not cause or code path), name things as the UI does (`Settings › Page › Item`, chords, platform scope), backticks only for user-typed strings (`settings.json`, CLI flags, env vars).
- Omit: implementation details (crates, modules, types, file paths, algorithms), dev-only changes (refactors, tests, goldens, headless/ctl, CI, dep bumps), config keys when a Settings path names the same thing, issue numbers, and commit hashes.
