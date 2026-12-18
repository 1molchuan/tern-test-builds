#!/usr/bin/env bash
# Mirrors this checkout to the bench box (default xeon.internal:ui-bench/tern): the working tree as
# it is, uncommitted edits included, without .git, build outputs, node_modules or anything
# .gitignore'd. Files deleted locally are deleted there; the box's own results/ and build outputs
# stay. Then records what was synced in the remote copy's tools/ui-bench/REV (`git rev-parse HEAD`,
# plus ` dirty` when the working tree differs from it), which bench.ts reports as the StencilKit rev.
#
#   tools/ui-bench/sync.sh [HOST [DIR]]
#
# Fetch results back with
#   rsync -a xeon.internal:ui-bench/tern/tools/ui-bench/results/ tools/ui-bench/results/
set -euo pipefail

host=${1:-xeon.internal}
dir=${2:-ui-bench/tern}
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)

rev=$(git -C "$root" rev-parse HEAD)
if [ -n "$(git -C "$root" status --porcelain)" ]; then
	rev="$rev dirty"
fi

ssh -o BatchMode=yes "$host" "mkdir -p '$dir'"
rsync -a --delete \
	--exclude /.git/ \
	--exclude target/ \
	--exclude node_modules/ \
	--exclude /tools/ui-bench/results/ \
	--exclude /tools/ui-bench/REV \
	--filter ':- .gitignore' \
	"$root/" "$host:$dir/"
printf '%s\n' "$rev" | ssh -o BatchMode=yes "$host" "cat > '$dir/tools/ui-bench/REV'"
echo "synced $rev to $host:$dir"
