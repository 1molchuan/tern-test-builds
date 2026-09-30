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
#   macOS    tern.app (`tern bundle`), ad-hoc signed, zipped with ditto
#   Linux    tern/tern, tarred
#   Windows  tern/tern.exe, zipped
# Each carries assets/fonts where stencil-kit's assets::dir() finds them: the
# bundle's Resources/assets, else an assets/ beside the executable.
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
if [[ $target == linux-musl-* ]]; then
	if [[ ! -e /etc/alpine-release ]]; then
		docker run --rm -v "$root:/src" -v "$out:/out" -w /src -e CARGO_TARGET_DIR=/src/target/alpine \
			alpine:3.22 sh -euc '
				apk add --no-cache bash build-base curl git linux-headers openssl-dev pkgconf >/dev/null
				curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none
				. "$HOME/.cargo/env"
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

case $target in
macos-*)
	"$bin" bundle --out "$stage" --version "$version" >&2
	app=$stage/tern.app
	mkdir -p "$app/Contents/Resources/assets"
	cp -R assets/fonts "$app/Contents/Resources/assets/fonts"
	codesign --force --deep --sign - "$app" >&2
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
