#!/usr/bin/env bash
# Verifies Tern's Linux (Wayland) client in a container.
#
#   tools/linux/verify.sh [OUT_DIR]      (default: target/linux-verify)
#
# On the host it builds the image (tools/linux/Dockerfile) and reruns itself
# inside with the repository at /src and OUT_DIR at /out; the Cargo target
# and registry live in Docker volumes between runs. Inside it:
#   1. builds `tern` (stencil-tern) for Linux;
#   2. renders the default goldens and two more headless (`tern shot`,
#      wgpu on lavapipe) into OUT_DIR/headless;
#   3. starts a headless Weston (pixman renderer, --debug for the
#      screenshooter), launches `tern` on it with a control socket, opens a
#      second tab (in the same window's tab strip), lifts the sign-in gate
#      (`account signed-in`) so its glass shows, shoots the window through
#      the control channel into OUT_DIR/live and the whole compositor with
#      weston-screenshooter into OUT_DIR/weston-*.png: Weston grants no
#      server-side decorations, so the window carries the host's client-side
#      frame (shadow outside, rounded corners) over the desktop pattern its
#      translucent glass shows through. Headless Weston has no seat and
#      activates no window, so the shadow is libadwaita's lighter inactive
#      one;
#   4. clicks the window's own maximize and minimize controls and
#      screenshots the result (OUT_DIR/live/main-maximized.png,
#      OUT_DIR/weston-maximized.png: square, no shadow;
#      OUT_DIR/weston-minimized.png: the bare desktop);
#   5. writes the logs (build, weston, tern, the window's state, and the
#      decoration, frame and blur requests of the protocol log in
#      wayland.log) to OUT_DIR.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

if [[ "${1:-}" != "--inside" ]]; then
	out=$(mkdir -p "${1:-$root/target/linux-verify}" && cd "${1:-$root/target/linux-verify}" && pwd)
	# The image needs only the toolchain file; the repository (and its huge
	# target/) is bind-mounted at run time, never sent as build context.
	tar -C "$root" -c rust-toolchain.toml tools/linux/Dockerfile |
		docker build -f tools/linux/Dockerfile -t stencil-linux -
	exec docker run --rm \
		-v "$root:/src" \
		-v "$out:/out" \
		-v stencil-linux-target:/target \
		-v stencil-linux-registry:/usr/local/cargo/registry \
		-e CARGO_TARGET_DIR=/target \
		stencil-linux /src/tools/linux/verify.sh --inside
fi

out=/out
cd /src
export XDG_RUNTIME_DIR=/tmp/xdg-runtime
export HOME=/tmp/home
mkdir -p "$HOME" "$out/headless" "$out/live"
mkdir -p -m 0700 "$XDG_RUNTIME_DIR"

echo "== build"
cargo build -p stencil-tern --bin tern 2>&1 | tee "$out/build.log"
tern="${CARGO_TARGET_DIR:-/src/target}/debug/tern"

echo "== headless goldens"
"$tern" shot --out "$out/headless"
"$tern" shot --out "$out/headless" crates/tern/goldens/blocks.txt crates/tern/goldens/deck.txt

echo "== weston"
weston --backend=headless --renderer=pixman --width=1920 --height=1200 \
	--socket=wayland-tern --shell=desktop --idle-time=0 --debug --log="$out/weston.log" &
weston_pid=$!
cleanup() {
	pkill -f "$tern --control" 2>/dev/null || true
	kill "$weston_pid" 2>/dev/null || true
	pkill -f "tern daemon" 2>/dev/null || true
}
trap cleanup EXIT
for _ in $(seq 100); do
	[[ -S "$XDG_RUNTIME_DIR/wayland-tern" ]] && break
	sleep 0.1
done
[[ -S "$XDG_RUNTIME_DIR/wayland-tern" ]] || { echo "weston did not start"; cat "$out/weston.log"; exit 1; }
export WAYLAND_DISPLAY=wayland-tern

echo "== tern on weston"
# The protocol log (stderr) keeps only the window-management requests and
# events; everything else goes to tern.log.
WAYLAND_DEBUG=1 "$tern" --control /tmp/tern.sock --out "$out/live" 2> >(
	grep --line-buffered -E 'decoration|set_window_geometry|subsurface|set_input_region|background_effect|xdg_toplevel#[0-9]+\.configure' \
		>"$out/wayland.log"
) >"$out/tern.log" &
for _ in $(seq 300); do
	[[ -S /tmp/tern.sock ]] && break
	sleep 0.1
done
[[ -S /tmp/tern.sock ]] || { echo "tern did not open its control socket"; cat "$out/tern.log"; exit 1; }

cat >/tmp/two-tabs.txt <<'EOF'
ready
tab new
wait 2000
account signed-in
wait 500
ready
shot main-window
state
EOF
"$tern" ctl --control /tmp/tern.sock --file /tmp/two-tabs.txt | tee "$out/state.jsonl"
sleep 1

shooter=$(command -v weston-screenshooter || find /usr -name weston-screenshooter -type f -perm -u+x 2>/dev/null | head -n 1)
# Whole-compositor screenshot named `weston-<label>.png`.
screenshot() {
	(cd "$out" && "$shooter")
	for shot in "$out"/wayland-screenshot-*.png; do
		[[ -e "$shot" ]] && mv "$shot" "$out/weston-$1.png"
	done
}

echo "== compositor screenshot"
screenshot two-tabs

# Weston grants no server-side decorations, so the window draws its own
# controls. Its headless backend has no seat, and Wayland moves windows only
# on a real press's serial, so a drag cannot be injected: the controls are
# exercised by clicking them through the control channel instead.
echo "== client-side decorations"
cat >/tmp/csd.txt <<'EOF'
state
shot main-csd
click .csd-max
wait 1500
shot main-maximized
EOF
"$tern" ctl --control /tmp/tern.sock --file /tmp/csd.txt | tee "$out/csd.jsonl"
screenshot maximized
cat >/tmp/minimize.txt <<'EOF'
click .csd-min
wait 1000
EOF
"$tern" ctl --control /tmp/tern.sock --file /tmp/minimize.txt | tee -a "$out/csd.jsonl"
screenshot minimized

echo "== done: $out"
ls -R "$out" | head -n 80
