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
#
# Every build carries its signed manifest, which this adds: PRODUCT-VERSION.
# manifest lists each file's sha256, size and name (crates/tern/src/signed.rs
# has the format), and PRODUCT-VERSION.manifest.p7s is its detached CMS
# signature by Stencil Labs, Inc.'s code-signing key (codesign.ts
# sign-detached, through Cloud KMS with the same OIDC token: Bun is needed),
# uploaded as kinds manifest and signature on platform and arch `any`.
# Installed Terns refuse a build without them. Before anything is created the
# signature is checked with openssl, and its signer's key must be one Tern
# pins (PINNED in signed.rs): a release that clients would refuse fails here.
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
here=$(cd "$(dirname "$0")" && pwd)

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
	archive | installer | symbols | web | manifest | signature) spec=${spec%:*} ;;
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

# Adds FILE:PLATFORM:ARCH[:KIND] to $files.
declare_file() {
	parse "$1"
	size=$(stat -c%s "$file" 2>/dev/null || stat -f%z "$file")
	sha256=$(shasum -a 256 "$file" | cut -d' ' -f1)
	files=$(jq -c --arg name "$(basename "$file")" --arg platform "$platform" --arg arch "$arch" \
		--arg kind "$kind" --argjson size "$size" --arg sha256 "$sha256" \
		'. + [{name: $name, platform: $platform, arch: $arch, kind: $kind, size: $size, sha256: $sha256}]' <<<"$files")
}

files='[]'
for spec in "$@"; do
	declare_file "$spec"
done

# The signed manifest of every file above (sorted by name: jq compares code
# points, the byte order of UTF-8), signed and checked.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
manifest="$work/$product-$version.manifest"
{
	printf 'stencil-build-manifest 1\nproduct %s\nversion %s\n' "$product" "$version"
	jq -r 'sort_by(.name)[] | "\(.sha256) \(.size) \(.name)"' <<<"$files"
} >"$manifest"
bun "$here/codesign.ts" sign-detached "$manifest"
openssl cms -verify -binary -inform DER -in "$manifest.p7s" -content "$manifest" \
	-purpose any -noverify -signer "$work/signer.pem" -out /dev/null
spki=$(openssl x509 -in "$work/signer.pem" -noout -pubkey |
	openssl pkey -pubin -outform DER | shasum -a 256 | cut -d' ' -f1)
if ! grep -q "\"$spki\"" "$here/../../crates/tern/src/signed.rs"; then
	echo "$0: the manifest's signer key ($spki) isn't one Tern pins (crates/tern/src/signed.rs)" >&2
	exit 1
fi
echo "signed $(basename "$manifest") (signer key $spki)"
set -- "$@" "$manifest:any:any:manifest" "$manifest.p7s:any:any:signature"
declare_file "$manifest:any:any:manifest"
declare_file "$manifest.p7s:any:any:signature"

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
