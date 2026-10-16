#!/usr/bin/env bash
# Publishes a build of a Stencil product to build.stencil.so from GitHub
# Actions.
#
#   tools/build/upload.sh PRODUCT VERSION FILE:PLATFORM:ARCH[:KIND]...
#
#   tools/build/upload.sh tern 0.1.0 dist/Tern-0.1.0-macos-arm64.zip:macos:arm64 \
#     dist/Tern-0.1.0-macos-arm64.dmg:macos:arm64:installer
#
# Authenticates with the job's GitHub OIDC token (the workflow needs
# `permissions: id-token: write`) for audience $BUILD_AUDIENCE (default
# build.stencil.so), declares the build with each file's name, size and
# sha256, PUTs every file straight to R2 through the presigned URL the service
# returns, then publishes the build. PLATFORM is macos, linux, linux-musl,
# windows, android or web; ARCH is arm64, x86_64, universal or wasm32; KIND is archive
# (the default: the portable package the app updates itself from), installer
# (what people download and run), symbols (the target's debug symbols, for
# admins, kept after the build is gone) or web (a file of the product's web
# client, served to anyone at /web/PRODUCT/VERSION/NAME). $BUILD_URL
# (default https://build.stencil.so) selects the service. $BUILD_NOTES, when
# set, names a Markdown file published as the build's release notes (the
# version's CHANGELOG.md section).
set -euo pipefail

if (($# < 3)); then
	echo "usage: $0 PRODUCT VERSION FILE:PLATFORM:ARCH[:KIND]..." >&2
	exit 2
fi
product=$1
version=$2
shift 2
: "${ACTIONS_ID_TOKEN_REQUEST_URL:?not set: run in GitHub Actions with permissions: id-token: write}"
: "${ACTIONS_ID_TOKEN_REQUEST_TOKEN:?not set: run in GitHub Actions with permissions: id-token: write}"
url=${BUILD_URL:-https://build.stencil.so}
audience=${BUILD_AUDIENCE:-build.stencil.so}

# curl with the given arguments: prints the response body, or on an HTTP
# error prints it to stderr and fails.
request() {
	local body
	if ! body=$(curl --fail-with-body --silent --show-error "$@"); then
		printf '%s\n' "$body" >&2
		return 1
	fi
	printf '%s' "$body"
}

token=$(request --header "Authorization: bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \
	"$ACTIONS_ID_TOKEN_REQUEST_URL&audience=$(jq -rn --arg a "$audience" '$a | @uri')")
token=$(jq -r .value <<<"$token")

# Splits FILE:PLATFORM:ARCH[:KIND] into $file, $platform, $arch and $kind,
# from the right, so FILE may hold `:`. A last field naming a kind is KIND
# (no arch is named archive, installer, symbols or web); otherwise KIND is
# archive.
parse() {
	local spec=$1
	kind=${spec##*:}
	case $kind in
	archive | installer | symbols | web) spec=${spec%:*} ;;
	*) kind=archive ;;
	esac
	arch=${spec##*:}
	local rest=${spec%:*}
	platform=${rest##*:}
	file=${rest%:*}
	if [[ $rest == "$spec" || $file == "$rest" || -z $platform || -z $arch || ! -f $file ]]; then
		echo "$0: $1: expected FILE:PLATFORM:ARCH[:KIND] naming an existing file" >&2
		exit 2
	fi
}

files='[]'
for spec in "$@"; do
	parse "$spec"
	size=$(stat -c%s "$file" 2>/dev/null || stat -f%z "$file")
	sha256=$(shasum -a 256 "$file" | cut -d' ' -f1)
	files=$(jq -c --arg name "$(basename "$file")" --arg platform "$platform" --arg arch "$arch" \
		--arg kind "$kind" --argjson size "$size" --arg sha256 "$sha256" \
		'. + [{name: $name, platform: $platform, arch: $arch, kind: $kind, size: $size, sha256: $sha256}]' <<<"$files")
done

notes=
if [[ -n ${BUILD_NOTES:-} ]]; then
	notes=$(<"$BUILD_NOTES")
fi
created=$(jq -n --arg version "$version" --arg notes "$notes" --argjson files "$files" \
	'{version: $version, files: $files} + (if $notes == "" then {} else {notes: $notes} end)' |
	request --header "Authorization: Bearer $token" \
		--header "Content-Type: application/json" \
		--data-binary @- \
		"$url/api/products/$product/builds")
id=$(jq -r .build.id <<<"$created")
echo "created $product build $id ($version)"

for spec in "$@"; do
	parse "$spec"
	name=$(basename "$file")
	upload=$(jq -r --arg name "$name" '.uploads[] | select(.name == $name) | .url' <<<"$created")
	echo "uploading $name"
	request --retry 3 --upload-file "$file" "$upload"
done

published=$(request --retry 3 --header "Authorization: Bearer $token" \
	--data-binary '' \
	"$url/api/products/$product/builds/$id/publish")
echo "published $product build $id"
jq -r --arg url "$url" '.build.files[] | "  \(.kind)\t\($url)\(.url)"' <<<"$published"
