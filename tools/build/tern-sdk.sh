#!/usr/bin/env bash
# Assembles the tree of github.com/stencil-hq/tern-sdk, the published Tern
# SDK, into OUT (replaced).
#
#   tools/build/tern-sdk.sh OUT
#
# The tree is sdk/ as the working tree holds it (tracked files and new ones
# git doesn't ignore), less what stays private (below), plus the plugin
# API's definitions, crates/plugins/types/tern.d.luau, as
# plugins/tern.d.luau. Its manifests stand alone: rust/Cargo.toml is the one
# `cargo package` normalizes (the
# workspace's versions, dependencies and lints written out) and
# typescript/package.json takes its `catalog:` versions from the root
# package.json. .github/workflows/tern-sdk.yml pushes the result; run this
# to see what the mirror would hold.
set -euo pipefail

if (($# != 1)); then
	echo "usage: $0 OUT" >&2
	exit 2
fi
mkdir -p "$1"
out=$(cd "$1" && pwd)
root=$(git rev-parse --show-toplevel)
case $root/ in "$out"/*)
	echo "$0: OUT holds the repository" >&2
	exit 2
	;;
esac
cd "$root"
rm -rf "$out"
mkdir -p "$out"

# Kept in the monorepo: the maintainers' spec of what the SDKs share, the
# conformance corpus, and each SDK's tests that read it (sdk/rust/Cargo.toml
# also leaves its test out of the package, so the normalized manifest has no
# target for it).
private=(
	CONTRACT.md
	conformance
	go/tern/conformance_test.go
	python/tests/test_conformance.py
	rust/tests/conformance.rs
	typescript/test/conformance.test.ts
)
git ls-files -z --cached --others --exclude-standard -- sdk "${private[@]/#/:!sdk/}" | while IFS= read -r -d '' file; do
	# A tracked file deleted in the working tree.
	[[ -e $file ]] || continue
	mkdir -p "$out/$(dirname "${file#sdk/}")"
	cp -p "$file" "$out/${file#sdk/}"
done

cp crates/plugins/types/tern.d.luau "$out/plugins/tern.d.luau"

target=$(mktemp -d)
trap 'rm -rf "$target"' EXIT
cargo package --package tern-sdk --no-verify --allow-dirty --quiet --target-dir "$target"
crate=$(basename "$target"/package/tern-sdk-*.crate .crate)
# The `exclude` names a file the mirror doesn't have.
tar -xzOf "$target/package/$crate.crate" "$crate/Cargo.toml" |
	grep -vxF 'exclude = ["tests/conformance.rs"]' >"$out/rust/Cargo.toml"

jq --indent 3 --argjson catalog "$(jq '.workspaces.catalog' package.json)" '
	def pin($name):
		if . == "catalog:" then $catalog[$name] // error("\($name) is not in the root catalog")
		elif startswith("catalog:") then error("\($name): only the default catalog resolves")
		else . end;
	reduce ("dependencies", "devDependencies", "peerDependencies", "optionalDependencies") as $field (.;
		if has($field) then .[$field] |= with_entries(.key as $name | .value |= pin($name)) else . end)
' sdk/typescript/package.json >"$out/typescript/package.json"
