# Tern

Tern is a multiplexing terminal built on Stencil's own native UI stack: a retained DOM and CSS engine, text shaping and a GPU renderer, all in Rust, with no web view or bundled Chromium behind the interface.

- **Sessions that survive.** Panes run in a session daemon, not in the window. Close the window, quit Tern or reboot, and every pane comes back in its directory over its old scrollback. `tern remote serve` does the same for a server, over QUIC.
- **One session, many screens.** The desktop app, the phone apps and a browser tab attach to the same session; type in one and the others follow.
- **Blocks beside your shell.** A git client, a file editor and Markdown editor, a browser, Jupyter notebooks, a SQLite and data-file browser, a kanban board over your `TODO.md`, an infinite canvas, a task manager, screen sharing and agent chats (omp and ACP agents). Each block splits, tabs and floats like any pane.
- **Native graphics in the terminal.** Mermaid diagrams, TeX math, diffs and images drawn natively. Programs describe their UI over the Tern Surface Protocol and Tern lays it out and draws it; outside Tern the same program prints plain text.
- **Command lenses.** With shell integration (OSC 133), output of commands Tern recognizes (git, cargo, docker, kubectl, …) gets a native view; everything else stays in the terminal grid.
- **Scriptable.** `tern split`, `tern run` and `tern capture` drive the session daemon, and Luau plugins add blocks, lenses, commands, key binds and styles.

## Platforms

- macOS (Apple silicon and Intel)
- Windows (x86-64 and ARM64)
- Linux (x86-64 and ARM64; Wayland and X11)
- iPhone, iPad and Android, as apps that drive your computer's sessions
- A browser client (WebAssembly and WebGPU), served by `tern web serve`

## Download

macOS and Linux:

```sh
curl -fsSL https://stencil.so/tern.sh | sh
```

Windows (PowerShell):

```powershell
irm https://stencil.so/tern.ps1 | iex
```

The installers ([`install.sh`](install.sh), [`install.ps1`](install.ps1)) check each download against the release's signed manifest, and Tern then keeps itself up to date. Installers and archives for every platform, phones included, are also on [build.stencil.so/tern](https://build.stencil.so/tern). [Getting Started](https://docs.stencil.so/tern/guide/getting-started.html) covers installing and the first launch.

## Building from source

You need [rustup](https://rustup.rs) and [just](https://github.com/casey/just). The pinned nightly toolchain in `rust-toolchain.toml` installs itself on the first build.

```sh
just tern     # build and run Tern (release) with one tab in the current directory
```

Test fixtures, reference images and the docs' figures aren't stored in Git: `just assets` (Python 3.11 or later) fetches them from cdn.stencil.so, and the recipes that need them (tests, clippy, scenario shots, the docs) run it first. `just` alone lists every recipe. Some you will want:

```sh
just tern ~/src            # open Tern with one tab in ~/src
just tern-install          # macOS: build, sign and install /Applications/Tern.app
just check                 # typecheck the workspace
just test                  # every Rust test (cargo-nextest) and doctest
just lint                  # rustfmt check and clippy
just tern-shots            # render Tern's headless scenarios to target/shots/tern/
```

Mobile builds: `just tern-ios`, `just tern-android`; the browser client: `just tern-web`. Linux builds need the Vulkan, Wayland and xkbcommon libraries; `tools/linux/Dockerfile` lists a full environment and `just linux-verify` builds and checks Tern in it.

## Repository layout

```
lib/       the native stack Tern runs on: reusable crates that never depend on app/
app/       Tern's own crates: the app, its CLI, web and tray clients, plugins, agents
sdk/       the Tern SDK: Surface Protocol libraries and example plugins
docs/      Tern's user guide and plugin SDK book (mdBook)
bench/     benchmarks: perf (StencilKit vs Electron, GPUI, Rune), friend (agent tokens); a Cargo workspace of their own
tools/     build, packaging, release and test-oracle scripts
vendor/    patched third-party crates
```

Main crates:

| Crate | Path | What it is |
| --- | --- | --- |
| `tern` | `app/tern` | Tern: windows, the session daemon, blocks, settings, the `tern` CLI |
| `stencil-term` | `lib/term` | The terminal core: PTY, VT parsing into a kitty-compatible screen model |
| `stencil-termview` | `lib/termview` | Terminal grids drawn as retained UI |
| `tern-surface` | `app/tern-surface` | The Tern Surface Protocol, rendered natively |
| `tern-plugins` | `app/tern-plugins` | Luau plugins: packages, VMs and the `tern` API |
| `stencil-ui` | `lib/ui` | Retained UI toolkit: document tree, CSS cascade, layout, paint, events, animation |
| `stencil-layout`, `stencil-css`, `stencil-text` | `lib/layout`, `lib/css`, `lib/text` | Box layout (block, flex, grid); CSS; font matching, shaping and line breaking |
| `stencil-gfx` | `lib/gfx` | GPU renderer and compositor on Metal, Direct3D 11, Vulkan, OpenGL and WebGPU |
| `stencil-window`, `stencil-platform` | `lib/window`, `lib/platform` | App runtime and window hosts for every platform |
| `stencil-harness` | `lib/harness` | Headless sessions, scenario scripts and the control protocol behind `tern shot` / `serve` / `ctl` |
| `stencil-kit`, `stencil-theme-geist` | `lib/kit`, `lib/theme-geist` | Widgets and motion; the Geist Glass theme |
| `stencil-git`, `stencil-vcs` | `lib/git`, `lib/vcs` | The git client behind git blocks; in-process gitoxide reads |
| `stencil-textbuf`, `stencil-code`, `stencil-editor` | `lib/textbuf`, `lib/code`, `lib/editor` | Rope text buffer; the code view; file views |

## Plugin SDK

[`sdk/`](sdk) holds Tern's SDK: libraries that let a program in a pane draw native UI over the Tern Surface Protocol, for Rust (`tern-sdk` on crates.io), Python (`tern-sdk` on PyPI), Go (`github.com/stencil-hq/tern-sdk/go/tern`) and TypeScript, plus example Luau plugins in [`sdk/plugins/examples`](sdk/plugins/examples). It is mirrored, with the plugin API's types (`app/tern-plugins/types/tern.d.luau`), to [github.com/stencil-hq/tern-sdk](https://github.com/stencil-hq/tern-sdk), from which plugins install:

```sh
tern plugin install github.com/stencil-hq/tern-sdk/plugins/examples/jsonx
```

## Documentation

The user guide and the plugin SDK book are published at [docs.stencil.so/tern](https://docs.stencil.so/tern/) and built into Tern itself. The source is [`docs/src`](docs/src). To read it locally with live reload (needs [mdBook](https://rust-lang.github.io/mdBook/)):

```sh
just tern-sdk-docs
```

`just tern-sdk-site` builds the published site into `target/tern-sdk-site`.

## Contributing

- Read [AGENTS.md](AGENTS.md): conventions (hard tabs, `thiserror`, `parking_lot`, `flume`, `jiff`, threads through `stencil-thread`, logging through `tracing`), the test and scenario workflow, and how to inspect the running app.
- Before sending a change, run `just ci` (formatting, clippy for macOS and Windows, tests); for UI changes, render the affected scenarios with `just tern-shots`.
- User-visible changes get an entry under `## Unreleased` in [`app/tern/CHANGELOG.md`](app/tern/CHANGELOG.md), written for people using Tern.
- Report bugs and send pull requests at [github.com/stencil-hq/tern](https://github.com/stencil-hq/tern).

## License

Tern is released under the [MIT License](LICENSE). The software, fonts, icons, grammars and ported code of others that Tern includes keep their own licenses, noted beside them. [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) gathers all their notices and license texts, with the Rust crates Tern builds from and what the Windows and Android packages carry; every package ships it beside `LICENSE`. Maintain it when dependencies or notices change.
