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
# its Cargo target under target/alpine. It writes into OUT_DIR, printing each
# file's path on a line of its own:
#   macOS    Tern-VERSION-TARGET.zip: Tern.app (`tern bundle`), signed
#            (below), zipped with ditto, what installed Terns update from;
#            Tern-VERSION-TARGET.dmg: the disk image people install from
#            (Tern.app beside an Applications link to drag it onto)
#   Linux    Tern-VERSION-TARGET.tar.gz: tern/tern, tarred
#   Windows  Tern-VERSION-TARGET.zip: tern/tern.exe (GUI subsystem: no
#            console window), tern/tern.com (stencil-tern-console, the
#            console launcher a typed `tern` runs), and tern/conpty.dll and
#            tern/OpenConsole.exe (the pinned NuGet ConPTY, below), zipped
#            (its installer is package-tern-setup.sh's)
# Each carries assets/fonts where stencil-kit's assets::dir() finds them: the
# bundle's Resources/assets, else an assets/ beside the executable.
#
# Windows' own ConPTY (conhost) re-renders a program's output and drops the
# APC strings Tern's surface protocol travels in; the ConPTY Windows Terminal
# ships passes them through. It comes from NuGet (Microsoft.Windows.Console.ConPTY,
# the version and SHA-256 pinned below, checked before anything is taken
# out of it): conpty.dll beside tern.exe, which portable-pty loads in
# preference to the system's, and OpenConsole.exe beside the dll, which the
# dll starts.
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
# (an App Store Connect API key) notarized and stapled; the disk image is
# signed, notarized and stapled likewise. Without an identity the bundle is
# ad-hoc signed: it runs, but Gatekeeper and the keychain know it by its
# hash alone, so each build is a stranger to the last.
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
			-e CARGO_HOME=/src/target/alpine/cargo -e TERN_BUILD_COMMIT \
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
packages=(-p stencil-tern)
[[ $target == windows-* ]] && packages+=(-p stencil-tern-console)
cargo build "${packages[@]}" --profile ci --locked --target "$triple" >&2
bin=${CARGO_TARGET_DIR:-target}/$triple/ci/tern
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

# Signs $1 (the bundle or the disk image) with the Developer ID identity;
# further arguments go to codesign.
sign_macos() {
	local path=$1 keychain=()
	shift
	[[ -n ${MACOS_SIGN_KEYCHAIN:-} ]] && keychain=(--keychain "$MACOS_SIGN_KEYCHAIN")
	codesign --force --timestamp ${keychain[@]+"${keychain[@]}"} \
		--sign "$MACOS_SIGN_IDENTITY" "$@" "$path" >&2
	codesign --verify --strict --verbose=2 "$path" >&2
}

# Runs one notarytool command with the App Store Connect API key.
notary() {
	xcrun notarytool "$@" --key "$APPLE_API_KEY_PATH" \
		--key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID"
}

# Notarizes $1 (a zip of the bundle, or the disk image) when an API key is
# set, then staples the ticket to $2. Apple's notary requests time out now
# and then while the submission carries on, so the upload, the wait for its
# verdict and the stapling are each retried rather than run as one
# `submit --wait` that fails the build on the first dropped poll.
notarize() {
	local upload=$1 staple=$2 answer status='' id='' attempt
	if [[ -z ${APPLE_API_KEY_ID:-} ]]; then
		echo "$0: APPLE_API_KEY_ID unset: $staple is signed but not notarized" >&2
		return
	fi
	for attempt in 1 2 3; do
		answer=$(notary submit "$upload" --output-format json) || true
		id=$(jq -r '.id // empty' <<<"$answer" 2>/dev/null) || id=
		[[ -n $id ]] && break
		echo "$0: notarization upload attempt $attempt failed: $answer" >&2
		sleep 30
	done
	if [[ -z $id ]]; then
		echo "$0: could not submit $upload for notarization" >&2
		exit 1
	fi
	for attempt in 1 2 3 4 5; do
		answer=$(notary wait "$id" --timeout 30m --output-format json) || true
		status=$(jq -r '.status // empty' <<<"$answer" 2>/dev/null) || status=
		[[ -n $status && $status != "In Progress" ]] && break
		echo "$0: waiting on notarization $id failed (attempt $attempt): $answer" >&2
		sleep 30
	done
	if [[ $status != Accepted ]]; then
		echo "$0: notarization $id ended ${status:-without an answer}:" >&2
		notary log "$id" >&2 || true
		exit 1
	fi
	for attempt in 1 2 3; do
		xcrun stapler staple "$staple" >&2 && return
		echo "$0: stapling $staple attempt $attempt failed" >&2
		sleep 30
	done
	exit 1
}

case $target in
macos-*)
	"$bin" bundle --out "$stage/bundle" --version "$version" >&2
	app=$(echo "$stage"/bundle/*.app)
	mkdir -p "$app/Contents/Resources/assets"
	cp -R assets/fonts "$app/Contents/Resources/assets/fonts"
	archive=$out/$name.zip
	image=$out/$name.dmg
	rm -f "$archive" "$image"
	if [[ -n ${MACOS_SIGN_IDENTITY:-} ]]; then
		sign_macos "$app" --options runtime
		ditto -c -k --keepParent "$app" "$archive"
		notarize "$archive" "$app"
	else
		codesign --force --deep --sign - "$app" >&2
	fi
	# The stapled bundle: installed Terns update from this.
	rm -f "$archive"
	ditto -c -k --keepParent "$app" "$archive"
	# The disk image: the bundle and an Applications link to drag it onto.
	mkdir "$stage/image"
	ditto "$app" "$stage/image/$(basename "$app")"
	ln -s /Applications "$stage/image/Applications"
	# hdiutil now and then fails "Resource busy" on CI runners.
	for attempt in 1 2 3; do
		hdiutil create -volname Tern -srcfolder "$stage/image" -fs HFS+ -format UDZO \
			-imagekey zlib-level=9 -ov "$image" >&2 && break
		((attempt < 3)) || exit 1
		sleep 5
	done
	if [[ -n ${MACOS_SIGN_IDENTITY:-} ]]; then
		sign_macos "$image"
		notarize "$image" "$image"
	fi
	echo "$archive"
	echo "$image"
	exit
	;;
linux-*)
	mkdir -p "$stage/tern/assets"
	cp "$bin" "$stage/tern/tern"
	cp -R assets/fonts "$stage/tern/assets/fonts"
	artifact=$out/$name.tar.gz
	tar -C "$stage" -czf "$artifact" tern
	;;
windows-*)
	conpty_version=1.24.260710001
	conpty_sha256=175640566a3b59c4b132070ee96c2c77e5ab7edd2e92732a5eb3610bbf63d90e
	case $target in
	windows-x86_64) conpty_arch=x64 ;;
	windows-arm64) conpty_arch=arm64 ;;
	esac
	# Windows' bsdtar reads the package (a zip) and, below, writes Tern's.
	bsdtar=$(cygpath -u "$SYSTEMROOT")/System32/tar.exe
	nupkg=$stage/conpty.nupkg
	curl -fsSL -o "$nupkg" \
		"https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty/$conpty_version/microsoft.windows.console.conpty.$conpty_version.nupkg"
	sum=$(sha256sum "$nupkg" | cut -d ' ' -f 1)
	if [[ $sum != "$conpty_sha256" ]]; then
		echo "$0: ConPTY $conpty_version has SHA-256 $sum, not $conpty_sha256" >&2
		exit 1
	fi
	dll=runtimes/win-$conpty_arch/native/conpty.dll
	console=build/native/runtimes/$conpty_arch/OpenConsole.exe
	mkdir "$stage/conpty"
	"$bsdtar" -x -f "$(cygpath -w "$nupkg")" -C "$(cygpath -w "$stage/conpty")" "$dll" "$console"

	mkdir -p "$stage/tern/assets"
	cp "$bin.exe" "$stage/tern/tern.exe"
	cp "$(dirname "$bin")/tern-console.exe" "$stage/tern/tern.com"
	cp "$stage/conpty/$dll" "$stage/conpty/$console" "$stage/tern/"
	cp -R assets/fonts "$stage/tern/assets/fonts"
	artifact=$out/$name.zip
	rm -f "$artifact"
	# Windows' bsdtar (the one the updater unpacks with) writes a zip with
	# portable `/` paths, which PowerShell 5's Compress-Archive does not.
	"$bsdtar" -a -c -f "$(cygpath -w "$artifact")" -C "$(cygpath -w "$stage")" tern
	;;
esac
echo "$artifact"
