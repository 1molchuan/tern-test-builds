#!/usr/bin/env bash
# Writes THIRD-PARTY-NOTICES.txt, the notices every Tern package carries
# beside LICENSE (tools/build/package-tern.sh, tools/android/build.sh,
# tools/ios/build.sh), or with --check fails when the committed one is out of
# date (CI's `notices` job).
#
#   tools/licenses/third-party-notices.sh [--check]
#
# The file is header.txt, then each notice components.txt names (a directory:
# every file under it, in path order), then the Rust crates cargo-about lists
# from Cargo.lock (about.toml), each with every license and notice file it
# publishes (crates.py): those of stencil-tern-tray, which depends on
# stencil-tern, with the features package-tern.sh ships, for every release
# target, build scripts' dependencies included. tern.com (stencil-tern-console)
# must need no crate beyond those: the script checks. cargo-about runs offline
# after `cargo fetch` and fails on a license about.toml does not accept; the
# same Cargo.lock and notices give the same bytes on every machine. Lines end
# in LF alone, as Git keeps the file
# (.gitattributes), though some crates' license files end theirs in CRLF.
#
# Regenerate after changing Cargo.lock, about.toml, a listed notice, or what a
# package carries; a new embedded asset or ported code gets a notice beside
# it, listed in components.txt.
#
# cargo-about 0.8.2: the one on PATH when it is that version, else the pinned
# release, SHA-256 checked and kept under target/cross.
set -euo pipefail

check=
case ${1:-} in
'') ;;
--check) check=1 ;;
*)
	echo "usage: $0 [--check]" >&2
	exit 2
	;;
esac
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
here=tools/licenses
out=THIRD-PARTY-NOTICES.txt
version=0.8.2

sha256() {
	if command -v sha256sum >/dev/null; then
		sha256sum "$1" | cut -d ' ' -f 1
	else
		shasum -a 256 "$1" | cut -d ' ' -f 1
	fi
}

about=$(command -v cargo-about || true)
if [[ -z $about || $("$about" --version) != "cargo-about $version" ]]; then
	case $(uname -s)-$(uname -m) in
	Linux-x86_64)
		triple=x86_64-unknown-linux-musl
		sum=3d0a79ce63391a9aa49504d347af03cb716ce9abe6a12673d005ccdf3d9a03f6
		;;
	Linux-aarch64)
		triple=aarch64-unknown-linux-musl
		sum=797bee53a904aab73b31c923da521b72ed5d4ac950903c928f6be3ed236de8b2
		;;
	Darwin-arm64)
		triple=aarch64-apple-darwin
		sum=b6f84a64e8be177b7ae61251388cee50349cfb195acb493b37d036a2525f4dd0
		;;
	Darwin-x86_64)
		triple=x86_64-apple-darwin
		sum=6b6b6efc3cd15c89424020b16907790ba3677f2fee9d9973f1ffa6c9e530a7f2
		;;
	*)
		echo "$0: no cargo-about $version release for $(uname -s) $(uname -m): install it" >&2
		exit 1
		;;
	esac
	dir=$root/target/cross/cargo-about-$version
	about=$dir/cargo-about
	if [[ ! -x $about ]]; then
		archive=$(mktemp)
		curl -fsSL --retry 3 -o "$archive" \
			"https://github.com/EmbarkStudios/cargo-about/releases/download/$version/cargo-about-$version-$triple.tar.gz"
		if [[ $(sha256 "$archive") != "$sum" ]]; then
			echo "$0: cargo-about-$version-$triple.tar.gz has SHA-256 $(sha256 "$archive"), not $sum" >&2
			exit 1
		fi
		rm -rf "$dir.part"
		mkdir -p "$dir.part"
		tar -xzf "$archive" -C "$dir.part" --strip-components=1
		rm "$archive"
		mv "$dir.part" "$dir"
	fi
fi

cargo fetch --locked --quiet

# The crates package $1 builds from, by name and version, but itself.
crates() {
	cargo tree --locked --offline -p "$1" -e normal,build --target all --prefix none -f '{p}' |
		awk -v self="$1" '$1 != self { print $1, $2 }' | LC_ALL=C sort -u
}
extra=$(LC_ALL=C comm -23 <(crates stencil-tern-console) <(crates stencil-tern-tray))
if [[ -n $extra ]]; then
	printf '%s\n' "$extra" >&2
	echo "$0: tern.com builds crates tern-tray's notices leave out: list stencil-tern-console too" >&2
	exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$about" generate --offline --locked -c about.toml -m crates/tern-tray/Cargo.toml \
	--no-default-features --features 'stencil-tern/luau-jit stencil-tern/devtools' \
	--format json -o "$work/about.json"
python3 "$here/crates.py" "$work/about.json" >"$work/rust.txt"

# Prints file $1 under a heading naming it, ending in a newline.
notice() {
	printf -- '-%.0s' {1..79}
	printf '\nSOURCE NOTICE: %s\n' "$1"
	printf -- '-%.0s' {1..79}
	printf '\n\n'
	cat "$1"
	[[ -z $(tail -c 1 "$1") ]] || echo
	echo
}

{
	cat "$here/header.txt"
	echo
	while read -r path; do
		[[ -z $path || $path == '#'* ]] && continue
		if [[ -d $path ]]; then
			while read -r file; do
				notice "$file"
			done < <(find "$path" -type f | LC_ALL=C sort)
		elif [[ -f $path ]]; then
			notice "$path"
		else
			echo "$0: $here/components.txt names $path, which does not exist" >&2
			exit 1
		fi
	done <"$here/components.txt"
	cat "$work/rust.txt"
} | sed $'s/\r$//' >"$work/$out"

if [[ -n $check ]]; then
	if ! cmp -s "$work/$out" "$out"; then
		diff -u "$out" "$work/$out" | head -n 40 >&2 || true
		echo "$0: $out is out of date: run \`just third-party-notices\` and commit it" >&2
		exit 1
	fi
	exit
fi
mv "$work/$out" "$out"
