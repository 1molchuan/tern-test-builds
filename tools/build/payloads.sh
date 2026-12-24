#!/usr/bin/env bash
# Compiles Tern on a Mac for every target but Android's, and its web client,
# for another host to package.
#
#   tools/build/payloads.sh [--upload REPOSITORY] VERSION OUT_DIR [TARGET...]
#
#   tools/build/payloads.sh --upload someone/tern 1.0.4-orch.1 payloads
#
# TARGET is one of package-tern.sh's --compile targets or web; all of them
# without. One is compiled after the other, and the first failure ends it. It
# writes into OUT_DIR:
#   Tern-VERSION-TARGET-payload.tar.gz  package-tern.sh --compile's; web's holds
#            stencil_tern_web.js, stencil_tern_web_bg.wasm, tern_player.js,
#            tern_player_bg.wasm and payload.txt
#   SHA256SUMS  of this run's payloads
# A payload that names this host or its user (the user's name, the home
# directory, the host's names, four letters or longer) ends it too.
#
# --upload puts them into a draft release of the GitHub REPOSITORY, tagged
# payload-VERSION, with gh as it is logged in; there must be none yet, which
# is checked before compiling. The last line printed is then what
# .github/workflows/packages.yml takes as `payloads`: the tag, the SHA-256 of
# SHA256SUMS and the commit.
#
# The host has rustup (rust-toolchain.toml's toolchain is installed), and on
# PATH, or in TERN_TOOLS_PATH, directories separated by colons that go first:
#   LLVM's own build, 19 or newer (clang, lld, llvm-*, dsymutil): not Apple's
#   CMake 3.20 or newer and Ninja
#   for web, wasm-pack 0.15.0, binaryen 133 (wasm-opt) and the wasm-bindgen
#   of Cargo.lock's version, which wasm-pack would download unchecked
#   for --upload, gh
# The environment also takes:
#   TERN_CROSS_DIR    where package-tern.sh keeps cargo-xwin and the Linux
#            sysroots (target/cross). Without Docker, those are there before:
#            almalinux-8-{x86_64,aarch64} and alpine-3.22-{x86_64,aarch64},
#            which .github/workflows/sysroots.yml makes
#   TERN_MACOS_SDK    the macOS SDK package-tern.sh pins, else downloaded
#   TERN_BUILD_JOBS   the processors to use (a third of the host's)
#   TERN_BUILD_NICE   the niceness to run at (19)
#   TERN_BUILD_COMMIT the commit the payloads say they are of (the
#            checkout's, whose tracked files must then be unchanged)
#   TERN_DIST_ORIGIN, TERN_DIST_KEY, TERN_DIST_MARKER  package-tern.sh's
# and Cargo's own (CARGO_HOME, whose config.toml counts) and TMPDIR.
set -euo pipefail

usage() {
	echo "usage: $0 [--upload REPOSITORY] VERSION OUT_DIR [TARGET...]" >&2
	exit 2
}
fail() {
	echo "$0: $*" >&2
	exit 1
}

upload=
if [[ ${1:-} == --upload ]]; then
	upload=${2:-}
	[[ $upload == */* ]] || usage
	shift 2
fi
(($# >= 2)) || usage
version=$1
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
shift 2
all=(macos-arm64 macos-x86_64 windows-x86_64 windows-arm64
	linux-x86_64 linux-arm64 linux-musl-x86_64 linux-musl-arm64 web)
targets=("$@")
((${#targets[@]})) || targets=("${all[@]}")
for target in "${targets[@]}"; do
	[[ " ${all[*]} " == *" $target "* ]] || fail "unknown target $target"
done
[[ $(uname -s) == Darwin ]] || fail "runs on macOS, where package-tern.sh keeps the host's paths out"
cd "$root"

export PATH=${TERN_TOOLS_PATH:+$TERN_TOOLS_PATH:}$PATH
tools=(rustup cargo clang clang++ ld.lld ld64.lld lld-link llvm-ar llvm-lib llvm-rc dsymutil cmake ninja sha256sum)
[[ " ${targets[*]} " != *" web "* ]] || tools+=(wasm-pack wasm-bindgen wasm-opt)
[[ -z $upload ]] || tools+=(gh)
for tool in "${tools[@]}"; do
	command -v "$tool" >/dev/null || fail "no $tool on PATH or in TERN_TOOLS_PATH"
done
# Apple's says "Apple clang version".
llvm=$(clang --version | sed -n 's/^clang version \([0-9]*\).*/\1/p')
((${llvm:-0} >= 19)) || fail "$(command -v clang) is not LLVM's own, 19 or newer"
# Fails unless $1 --version says $2.
expect() {
	local said
	said=$("$1" --version)
	[[ " $said " == *" $2 "* ]] || fail "$1 is \"$said\", not $2"
}
if [[ " ${targets[*]} " == *" web "* ]]; then
	expect wasm-pack 0.15.0
	expect wasm-opt 133
	expect wasm-bindgen "$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)"
fi

if [[ -z ${TERN_BUILD_COMMIT:-} ]]; then
	changed=$(git status --porcelain --untracked-files=no)
	[[ -z $changed ]] || fail "the checkout has changes no commit holds"
	TERN_BUILD_COMMIT=$(git rev-parse HEAD)
fi
export TERN_BUILD_COMMIT
jobs=$(($(sysctl -n hw.ncpu) / 3))
export CARGO_BUILD_JOBS=${TERN_BUILD_JOBS:-$((jobs > 0 ? jobs : 1))}
renice "${TERN_BUILD_NICE:-19}" -p $$ >/dev/null || true

tag=payload-$version
# Prints the draft's assets, as SHA256SUMS lists files, after a line for the
# release itself: nothing when there is none.
draft() {
	gh api --paginate "repos/$upload/releases?per_page=100" --jq ".[] | select(.tag_name == \"$tag\") |
		\"release\", (.assets[] | (.digest // \"\" | ltrimstr(\"sha256:\")) + \"  \" + .name)"
}
if [[ -n $upload ]]; then
	there=$(draft)
	[[ -z $there ]] || fail "$upload has a release $tag already"
fi

stage=$(mktemp -d "${TMPDIR:-/tmp}/payloads.XXXXXX")
trap 'rm -rf "$stage"' EXIT
{
	printf '%s\n' "$HOME" "$(id -un)" "$(hostname)" "$(hostname -s)"
	for name in ComputerName LocalHostName HostName; do scutil --get "$name" 2>/dev/null || true; done
} | awk 'length >= 4 && tolower($0) != "localhost"' | sort -u >"$stage/names"

# Counts the names of this host and its user in what it reads. Without its
# zero bytes, UTF-16 reads as ASCII.
count_names() {
	LC_ALL=C tr -d '\000' | { LC_ALL=C grep -aoiFf "$stage/names" || (($? == 1)); } | wc -l | tr -d ' '
}

# Fails when the archive $1 holds one: in a file, or its own headers.
check_names() {
	local count member
	count=$(gzip -dc "$1" | count_names)
	((count)) || return 0
	tar -tzf "$1" | while IFS= read -r member; do
		echo "$member: $(tar -xzOf "$1" "$member" | count_names)" >&2
	done
	fail "$1 names this host or its user $count times"
}

# Compiles the web client as packages.yml's web job does, into the archive $1.
web() {
	local pkg=target/tern-web/pkg player=target/tern-player/pkg
	TERN_VERSION=$version wasm-pack build app/tern-web --profile wasm-player --target web --no-pack \
		--out-name stencil_tern_web --out-dir "../../$pkg" >&2
	TERN_VERSION=$version wasm-pack build app/tern-player --profile wasm-player --target web --no-pack \
		--out-name tern_player --out-dir "../../$player" >&2
	mkdir "$stage/web"
	cp "$pkg"/stencil_tern_web{.js,_bg.wasm} "$player"/tern_player{.js,_bg.wasm} "$stage/web/"
	echo "web $version $TERN_BUILD_COMMIT" >"$stage/web/payload.txt"
	COPYFILE_DISABLE=1 tar --no-xattrs --numeric-owner -czf "$1" -C "$stage/web" \
		payload.txt stencil_tern_web.js stencil_tern_web_bg.wasm tern_player.js tern_player_bg.wasm
}

rustup toolchain install --no-self-update >&2
rm -f "$out/SHA256SUMS"
files=()
for target in "${targets[@]}"; do
	file=Tern-$version-$target-payload.tar.gz
	start=$SECONDS
	echo "== $target" >&2
	rm -f "$out/$file"
	if [[ $target == web ]]; then
		web "$out/$file"
	else
		tools/build/package-tern.sh --compile "$target" "$version" "$out" >/dev/null
	fi
	check_names "$out/$file"
	files+=("$file")
	echo "== $target took $((SECONDS - start)) s" >&2
done
(cd "$out" && sha256sum "${files[@]}" >"$stage/SHA256SUMS")
mv "$stage/SHA256SUMS" "$out/"
echo "== all took $SECONDS s" >&2
printf '%s\n' "${files[@]/#/$out/}" "$out/SHA256SUMS"
[[ -n $upload ]] || exit 0

there=$(draft)
[[ -z $there ]] || fail "$upload has a release $tag already"
gh release create "$tag" -R "$upload" --draft --title "Payloads $version" \
	--notes "Compiled from $TERN_BUILD_COMMIT" >&2
# SHA256SUMS last: a draft without it is not whole.
for file in "${files[@]}" SHA256SUMS; do
	for attempt in 1 2 3; do
		gh release upload "$tag" "$out/$file" -R "$upload" --clobber >&2 && break
		((attempt < 3)) || fail "uploading $file failed: delete the draft $tag before another run"
		sleep 10
	done
done
sum=$(sha256sum "$out/SHA256SUMS" | cut -d ' ' -f 1)
there=$(draft | sort)
want=$({ echo release && cat "$out/SHA256SUMS" && echo "$sum  SHA256SUMS"; } | sort)
[[ $there == "$want" ]] || fail "the draft $tag does not hold what was uploaded"
echo "$tag $sum $TERN_BUILD_COMMIT"
