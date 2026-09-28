# stencil native command runner — the source of truth for workspace commands.
# `just` or `just --list` shows every recipe; `just <recipe>` runs one.

set shell := ["bash", "-euo", "pipefail", "-c"]

# List available recipes.
default:
    @just --list

# ---------------------------------------------------------------------------
# Format & lint
# ---------------------------------------------------------------------------

# Format every Rust source in place (hard tabs, see rustfmt.toml).
[group('format & lint')]
fmt:
    cargo fmt --all

# Check formatting without writing (CI gate).
[group('format & lint')]
fmt-check:
    cargo fmt --all -- --check

# Shares ./target: clippy and check/build artifacts coexist without rebuilds;
# a separate target dir would only re-check every dependency.
# Lint with clippy.
[group('format & lint')]
clippy:
    cargo clippy --workspace --all-targets --locked

# Run every formatter-check and linter this repo defines.
[group('format & lint')]
lint: fmt-check clippy

# ---------------------------------------------------------------------------
# Build & check
# ---------------------------------------------------------------------------

# Typecheck the whole workspace.
[group('build & check')]
check:
    cargo check --workspace --all-targets --locked

# Lint the workspace for Windows (x86_64-pc-windows-msvc) without a Windows toolchain.
[group('build & check')]
check-windows:
    cargo clippy --workspace --all-targets --locked --target x86_64-pc-windows-msvc

# Build the Windows app (cargo-xwin fetches the MSVC CRT and SDK) into target/xwin.
[group('build & check')]
build-windows *args:
    CARGO_TARGET_DIR=target/xwin cargo xwin build -p stencil-app --release --locked --target x86_64-pc-windows-msvc {{ args }}

# Typecheck a single crate, e.g. `just check-pkg stencil-app`.
[group('build & check')]
check-pkg pkg:
    cargo check -p {{ pkg }} --all-targets --locked

# Build and launch the app, forwarding any arguments.
[group('build & check')]
run *args:
    cargo run -p stencil-app --locked -- {{ args }}

# ---------------------------------------------------------------------------
# Test
# ---------------------------------------------------------------------------

# Run every workspace test (nextest + doctests).
[group('test')]
test: && (doctest "--workspace")
    cargo nextest run --workspace --locked --no-tests=pass

# Run tests for a single crate, e.g. `just test-pkg stencil-app`.
[group('test')]
test-pkg pkg: && (doctest "-p" pkg)
    cargo nextest run -p {{ pkg }} --locked --no-tests=pass

# Doctests, which nextest skips. cargo rejects `--doc` for a selection without
# library targets, so bin-only selections run none.
[private]
doctest flag pkg="":
    #!/usr/bin/env bash
    set -euo pipefail
    n=$(cargo metadata --no-deps --format-version 1 --locked | jq --arg pkg '{{ pkg }}' \
        '[.packages[] | select($pkg == "" or .name == $pkg) | .targets[] | select(.doctest)] | length')
    if (( n > 0 )); then cargo test --doc {{ flag }} {{ pkg }} --locked; fi

# ---------------------------------------------------------------------------
# Fidelity
# ---------------------------------------------------------------------------

# Capture web-prototype reference shots + DOM geometry into target/ref/, e.g.
# `just ref goldens/01-empty.txt` (no args: every goldens/*.txt).
[group('fidelity')]
ref *args:
    [ -d tools/ref/node_modules ] || bun install --cwd tools/ref
    bun tools/ref/capture.ts {{ args }}

# Writes a PNG + layout JSON per `shot` (no args: every goldens/*.txt).
# Render scenarios offscreen into target/shots/, e.g. `just shot goldens/01-empty.txt [--size 1440x900@2]`.
[group('fidelity')]
shot *args:
    cargo run -p stencil-app --locked -- shot {{ args }}

# Keep a warm headless session on a Unix socket (default /tmp/stencil.sock) for `just ctl`.
[group('fidelity')]
serve *args:
    cargo run -p stencil-app --locked -- serve {{ args }}

# Examples: `just ctl 'click .backlink.sm'`, `just ctl 'pick 200 30'`, `just ctl stats`.
# Send one command line to `just serve` and print the reply.
[group('fidelity')]
[positional-arguments]
ctl *args:
    cargo run -p stencil-app --locked -- ctl "$@"

# The live window with its control socket (/tmp/stencil-live.sock), release-dev build.
# `STENCIL_PERF=1 just live` also prints frame timings (p50/p95/max per phase) every 120 frames.
# Scenario commands inject input through the app's own event path (never the OS cursor/keyboard);
# extra: `dump [sel]`, `pick x y`, `stats`, `perf [reset]`, `resize W H`, `thaw`, `quit`.
[group('fidelity')]
live *args:
    cargo run -p stencil-app --profile release-dev --locked -- live {{ args }}

# Examples: `just live-ctl 'click .backlink.sm'`, `just live-ctl 'wheel 0 -40 ctrl'`, `just live-ctl perf`.
# Send one command line to `just live` and print the reply.
[group('fidelity')]
[positional-arguments]
live-ctl *args:
    cargo run -p stencil-app --profile release-dev --locked -- ctl --socket /tmp/stencil-live.sock "$@"

# Shots go to target/shots/live/. Works against `just serve` too (`--socket /tmp/stencil.sock`).
# Replay a scenario file against `just live` in real time, e.g. `just live-run goldens/06-*.txt`.
[group('fidelity')]
live-run scenario:
    cargo run -p stencil-app --profile release-dev --locked -- ctl --socket /tmp/stencil-live.sock --file {{ scenario }}

# Report: target/golden/<scenario>/index.html (side-by-side, onion skin, heat map, rect deltas).
# Capture the Chrome reference and our render of one scenario and diff them, e.g. `just golden 01-empty`.
[group('fidelity')]
golden scenario:
    just ref goldens/{{ scenario }}.txt
    just shot goldens/{{ scenario }}.txt
    uv run --with pillow --with numpy python3 tools/compare/compare.py {{ scenario }}

# ---------------------------------------------------------------------------
# Reel
# ---------------------------------------------------------------------------

# Review a repo's unstaged changes in Reel's floating card + diff popup (default: the cwd).
# `REEL_AI=0` disables the AI briefing (default endpoint http://localhost:4000).
[group('reel')]
reel dir=invocation_directory():
    cargo run -p stencil-reel --release --locked -- {{ dir }}

# Render Reel's offscreen captures (reel-{decision,card,diff,chores}.png, reel-mapping.png on the
# map-reduce path) into `out`, e.g. `REEL_AI=0 just reel-shots /tmp/reel-empty`.
[group('reel')]
reel-shots dir=invocation_directory() out="target/shots/reel":
    SHOT_DIR={{ absolute_path(out) }} cargo run -p stencil-reel --locked -- {{ dir }}

# Regenerate Reel's analysis/clustering/AI parity fixtures from the Electron prototype
# (`REEL_SRC`, default /work/llm-git/demos/reel).
[group('reel')]
reel-oracle:
    bun tools/reel/oracle.ts

# ---------------------------------------------------------------------------
# Web
# ---------------------------------------------------------------------------

# Build the app as a WebAssembly module + JS bindings into target/web/pkg (`stencil-web`).
[group('web')]
web:
    wasm-pack build crates/web --release --target web --no-pack --out-dir ../../target/web/pkg
    cp crates/web/index.html target/web/index.html

# Serve target/web (the demo page embedding the app) on localhost; needs a WebGPU browser.
[group('web')]
web-serve port="8080": web
    python3 -m http.server {{ port }} --bind 127.0.0.1 --directory target/web

# ---------------------------------------------------------------------------
# Licensing
# ---------------------------------------------------------------------------

# Verify locked dependency licenses and sources.
[group('release')]
license-check:
    cargo deny --locked check licenses sources

# ---------------------------------------------------------------------------
# Housekeeping
# ---------------------------------------------------------------------------

[group('housekeeping')]
clean:
    cargo clean

# Reproduce CI locally before pushing.
[group('housekeeping')]
ci: fmt-check clippy check-windows test
