#!/usr/bin/env bash
# Writes the build service a custom Tern installs and updates from, as static
# files a web host such as GitHub Pages serves.
#
#   tools/build/site.sh VERSION DIST_DIR SITE_DIR DOWNLOAD_URL
#
#   tools/build/site.sh 1.0.3-orch.1 dist site \
#     https://github.com/OWNER/REPO/releases/download/v1.0.3-orch.1
#
# DIST_DIR holds the packages package-tern.sh and package-tern-setup.sh wrote
# (Tern-VERSION-TARGET.*) and the web client's files (stencil_tern_web*,
# tern_player*). DOWNLOAD_URL is where the packages themselves are served.
# SITE_DIR may hold the builds before this one, whose files stay:
#   api/products/tern/latest/TARGET             the newest build's answer
#   api/products/tern/versions/VERSION/TARGET   one version's
#   web/tern/VERSION/                           its signed manifest and web client
#   install.sh                                  installs the newest on Linux and macOS
# in the formats of build.stencil.so (app/tern/src/update.rs, signed.rs;
# tools/build/upload.sh writes the same manifest).
#
# $TERN_SIGNING_KEY is the RSA private key (PEM) the manifest is signed with,
# $TERN_DIST_KEY its public key (base64 of the SPKI DER) and $TERN_DIST_ORIGIN
# the site's address, both as the packages were built with. The signature is
# checked before anything is written to SITE_DIR. Needs bun, jq and openssl.
set -euo pipefail

if (($# != 4)); then
	echo "usage: $0 VERSION DIST_DIR SITE_DIR DOWNLOAD_URL" >&2
	exit 2
fi
version=$1 dist=$2 site=$3 downloads=${4%/}
: "${TERN_SIGNING_KEY:?is unset}" "${TERN_DIST_KEY:?is unset}" "${TERN_DIST_ORIGIN:?is unset}"
: "${GITHUB_REPOSITORY:?names the source repository}" "${GITHUB_SHA:?names the source commit}"
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

files=() archives=()
for file in "$dist"/Tern-"$version"-*; do
	[[ $file == *-symbols.* ]] && continue
	target=${file##*/Tern-"$version"-}
	case $target in
	*.zip | *.tar.gz) archives+=("$file") ;;
	esac
	target=${target%.zip} target=${target%.tar.gz} target=${target%.dmg} target=${target%.apk}
	files+=("$file:${target%-setup.exe}")
done
((${#archives[@]})) || {
	echo "$0: $dist holds no Tern-$version package" >&2
	exit 1
}
web=()
for file in "$dist"/stencil_tern_web* "$dist"/tern_player*; do
	[[ -f $file ]] || continue
	web+=("$file")
	files+=("$file:web-wasm32")
done

manifest=$work/tern-build-manifest.txt
{
	printf 'product tern\nversion %s\nchannel stable\nsource %s@%s\n' \
		"$version" "$GITHUB_REPOSITORY" "$GITHUB_SHA"
	for entry in "${files[@]}"; do
		file=${entry%:*}
		sum=$(sha256sum "$file")
		printf 'file %s %s %s %s\n' "${sum%% *}" "$(stat -c %s "$file")" "${entry##*:}" "${file##*/}"
	done
	for file in "${archives[@]}"; do
		bun "$root/tools/build/tree-digest.ts" --output "$work/tree" "$file"
		target=${file##*/Tern-"$version"-}
		target=${target%.zip}
		printf 'tree %s %s\n' "$(<"$work/tree")" "${target%.tar.gz}"
	done
} >"$manifest"
{
	printf 'stencil.build-manifest.v1\n'
	cat "$manifest"
} >"$work/message"
(umask 077 && printf '%s\n' "$TERN_SIGNING_KEY" >"$work/key.pem")
openssl dgst -sha256 -sign "$work/key.pem" -out "$manifest.sig" "$work/message"
rm "$work/key.pem"
base64 -d <<<"$TERN_DIST_KEY" >"$work/public.der"
openssl pkey -pubin -inform DER -in "$work/public.der" -out "$work/public.pem"
openssl dgst -sha256 -verify "$work/public.pem" -signature "$manifest.sig" "$work/message" >&2

here=$site/web/tern/$version
mkdir -p "$here" "$site/api/products/tern/latest" "$site/api/products/tern/versions/$version"
cp "$manifest" "$manifest.sig" "$here/"
((${#web[@]})) && cp "${web[@]}" "$here/"
created=$(date -u +%Y-%m-%dT%H:%M:%SZ)
id=$(date -u -d "$created" +%Y%m%d-%H%M%S)-${GITHUB_SHA:0:7}
for file in "${archives[@]}"; do
	name=${file##*/}
	target=${name#Tern-"$version"-}
	target=${target%.zip}
	target=${target%.tar.gz}
	read -r _ sum size _ < <(grep " $name\$" "$manifest")
	jq -n --arg id "$id" --arg version "$version" --arg commit "$GITHUB_SHA" --arg at "$created" \
		--arg name "$name" --argjson size "$size" --arg sum "$sum" --arg url "$downloads/$name" \
		'{build: {id: $id, version: $version, commit: $commit, created_at: $at},
		  file: {name: $name, size: $size, sha256: $sum}, download: $url}' \
		>"$site/api/products/tern/versions/$version/$target"
	cp "$site/api/products/tern/versions/$version/$target" "$site/api/products/tern/latest/$target"
done

# The installer, for this site and its key alone.
awk -v origin="$TERN_DIST_ORIGIN" -v key="$work/public.pem" '
	/^TERN_RELEASE_KEYS=/ {
		printf "TERN_RELEASE_KEYS=\x27"
		n = 0
		while ((getline line <key) > 0) { if (n++) printf "\n"; printf "%s", line }
		print "\x27"
		skip = 1
		next
	}
	skip { if (/-----END PUBLIC KEY-----/) skip = 0; next }
	{ gsub(/https:\/\/build\.stencil\.so/, origin); print }
' "$root/install.sh" >"$work/install.sh"
sh -n "$work/install.sh"
[[ $(grep -c "BEGIN PUBLIC KEY-----" "$work/install.sh") -ge 1 && $(<"$work/install.sh") == *"$TERN_DIST_ORIGIN"* ]]
cp "$work/install.sh" "$site/install.sh"
touch "$site/.nojekyll"
echo "Tern $version: ${#archives[@]} targets, ${#web[@]} web files" >&2
