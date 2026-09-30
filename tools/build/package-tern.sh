#!/usr/bin/env bash
# Builds Tern for one build.stencil.so target and packages it.
#
#   tools/build/package-tern.sh TARGET VERSION OUT_DIR
#
#   tools/build/package-tern.sh linux-musl-arm64 0.1.0 dist
#
# TARGET is one of macos-arm64, macos-x86_64, linux-x86_64, linux-arm64,
# linux-musl-x86_64, linux-musl-arm64, windows-x86_64, windows-arm64. Run it
# on a host of that OS and arch (macOS builds either arch; the x86_64 bundle
# runs under Rosetta). musl targets build on Alpine, linked dynamically so
# Wayland, xkbcommon and Vulkan can be dlopened: off Alpine the script reruns
# itself in an alpine container of the host's arch (Docker required), with
# its Cargo target under target/alpine. It writes
# OUT_DIR/Tern-VERSION-TARGET.{zip,tar.gz} and prints its path last:
#   macOS    tern.app (`tern bundle`), signed (below), zipped with ditto
#   Linux    tern/tern, tarred
#   Windows  tern/tern.exe, zipped
# Each carries assets/fonts where stencil-kit's assets::dir() finds them: the
# bundle's Resources/assets, else an assets/ beside the executable.
#
# The binary carries the commit it was built from ($TERN_BUILD_COMMIT, else
# $GITHUB_SHA in CI): Tern updates itself to the newest build.stencil.so
# build of another commit (crates/tern/src/update.rs). Unset outside CI, the
# package never updates itself.
#
# macOS signing: with $MACOS_SIGN_IDENTITY (a Developer ID Application
# identity, e.g. "Developer ID Application"; from $MACOS_SIGN_KEYCHAIN when
# set) the bundle is signed with the hardened runtime and a secure timestamp,
# and with $APPLE_API_KEY_PATH, $APPLE_API_KEY_ID and $APPLE_API_ISSUER_ID
# (an App Store Connect API key) notarized and stapled. Without an identity
# it is ad-hoc signed: it runs, but Gatekeeper and the keychain know it by
# its hash alone, so each build is a stranger to the last.
set -euo pipefail

if (($# != 3)); then
	echo "usage: $0 TARGET VERSION OUT_DIR" >&2
	exit 2
fi
target=$1
version=$2
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$3"
out=$(cd "$3" && pwd)

case $target in
macos-arm64) triple=aarch64-apple-darwin ;;
macos-x86_64) triple=x86_64-apple-darwin ;;
linux-x86_64) triple=x86_64-unknown-linux-gnu ;;
linux-arm64) triple=aarch64-unknown-linux-gnu ;;
linux-musl-x86_64) triple=x86_64-unknown-linux-musl ;;
linux-musl-arm64) triple=aarch64-unknown-linux-musl ;;
windows-x86_64) triple=x86_64-pc-windows-msvc ;;
windows-arm64) triple=aarch64-pc-windows-msvc ;;
*)
	echo "$0: unknown target $target" >&2
	exit 2
	;;
esac
name=Tern-$version-$target
export TERN_BUILD_COMMIT=${TERN_BUILD_COMMIT:-${GITHUB_SHA:-}}
if [[ $target == linux-musl-* ]]; then
	if [[ ! -e /etc/alpine-release ]]; then
		# Cargo's home (registry, git checkouts) sits beside the target
		# directory so one cache of target/alpine keeps both.
		docker run --rm -v "$root:/src" -v "$out:/out" -w /src -e CARGO_TARGET_DIR=/src/target/alpine \
			-e CARGO_HOME=/src/target/alpine/cargo -e CARGO_INCREMENTAL -e TERN_BUILD_COMMIT \
			alpine:3.22 sh -euc '
				apk add --no-cache bash build-base curl git linux-headers openssl-dev pkgconf >/dev/null
				curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none
				. "$CARGO_HOME/env"
				rustup toolchain install
				tools/build/package-tern.sh "$@" >/dev/null' sh "$target" "$version" /out >&2
		echo "$out/$name.tar.gz"
		exit
	fi
	export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=-crt-static"
fi

cd "$root"
rustup target add "$triple" >&2
cargo build -p stencil-tern --release --locked --target "$triple" >&2
bin=${CARGO_TARGET_DIR:-target}/$triple/release/tern
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

# Signs tern.app at $1 with the Developer ID identity, notarizes it when an
# API key is set, and staples the ticket.
sign_macos() {
	local app=$1 keychain=() submitted status id
	[[ -n ${MACOS_SIGN_KEYCHAIN:-} ]] && keychain=(--keychain "$MACOS_SIGN_KEYCHAIN")
	codesign --force --options runtime --timestamp ${keychain[@]+"${keychain[@]}"} \
		--sign "$MACOS_SIGN_IDENTITY" "$app" >&2
	codesign --verify --strict --verbose=2 "$app" >&2
	if [[ -z ${APPLE_API_KEY_ID:-} ]]; then
		echo "$0: APPLE_API_KEY_ID unset: $app is signed but not notarized" >&2
		return
	fi
	ditto -c -k --keepParent "$app" "$stage/notarize.zip"
	submitted=$(xcrun notarytool submit "$stage/notarize.zip" --key "$APPLE_API_KEY_PATH" \
		--key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID" \
		--wait --timeout 30m --output-format json) || true
	rm "$stage/notarize.zip"
	status=$(jq -r .status <<<"$submitted" 2>/dev/null || echo "no answer: $submitted")
	if [[ $status != Accepted ]]; then
		id=$(jq -r .id <<<"$submitted" 2>/dev/null) || id=
		echo "$0: notarization $id ended $status:" >&2
		xcrun notarytool log "$id" --key "$APPLE_API_KEY_PATH" \
			--key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID" >&2 || true
		exit 1
	fi
	xcrun stapler staple "$app" >&2
}

case $target in
macos-*)
	"$bin" bundle --out "$stage" --version "$version" >&2
	app=$stage/tern.app
	mkdir -p "$app/Contents/Resources/assets"
	cp -R assets/fonts "$app/Contents/Resources/assets/fonts"
	if [[ -n ${MACOS_SIGN_IDENTITY:-} ]]; then
		sign_macos "$app"
	else
		codesign --force --deep --sign - "$app" >&2
	fi
	artifact=$out/$name.zip
	rm -f "$artifact"
	ditto -c -k --keepParent "$app" "$artifact"
	;;
linux-*)
	mkdir -p "$stage/tern/assets"
	cp "$bin" "$stage/tern/tern"
	cp -R assets/fonts "$stage/tern/assets/fonts"
	artifact=$out/$name.tar.gz
	tar -C "$stage" -czf "$artifact" tern
	;;
windows-*)
	mkdir -p "$stage/tern/assets"
	cp "$bin.exe" "$stage/tern/tern.exe"
	cp -R assets/fonts "$stage/tern/assets/fonts"
	artifact=$out/$name.zip
	rm -f "$artifact"
	(cd "$stage" && powershell.exe -NoProfile -Command "Compress-Archive -Path tern -DestinationPath '$(cygpath -w "$artifact")'")
	;;
esac
echo "$artifact"
