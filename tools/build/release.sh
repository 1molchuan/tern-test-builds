#!/usr/bin/env bash
# Releases a Stencil product: tags HEAD `<product>-v<version>` and pushes the
# tag, which builds the product and publishes it to build.stencil.so
# (.github/workflows/<product>.yml).
#
#   tools/build/release.sh PRODUCT [VERSION | patch | minor | major] [-y]
#
#   tools/build/release.sh tern           # next patch after the newest tern-v* tag
#   tools/build/release.sh tern minor     # 0.3.4 -> 0.4.0
#   tools/build/release.sh tern 1.0.0-rc.1
#
# PRODUCT is tern. Without a VERSION it bumps the patch of the newest tag
# (releasing it when that is a pre-release, 1.1.0-rc.2 -> 1.1.0), or
# releases the product crate's Cargo version when there is none yet. HEAD
# must already be on origin/main, and the version must be above the newest
# tag's. It asks before tagging unless -y is given.
set -euo pipefail

usage() {
	echo "usage: $0 PRODUCT [VERSION | patch | minor | major] [-y]" >&2
	exit 2
}

yes=
args=()
for arg in "$@"; do
	case $arg in
	-y | --yes) yes=1 ;;
	-h | --help) usage ;;
	*) args+=("$arg") ;;
	esac
done
((${#args[@]} >= 1 && ${#args[@]} <= 2)) || usage
product=${args[0]}
request=${args[1]:-patch}

case $product in
tern) crate=stencil-tern changelog=crates/tern/CHANGELOG.md ;;
*)
	echo "$0: unknown product $product (known: tern)" >&2
	exit 2
	;;
esac

cd "$(dirname "$0")/../.."
git fetch --quiet --tags origin main
if ! git merge-base --is-ancestor HEAD origin/main; then
	echo "$0: HEAD ($(git rev-parse --short HEAD)) is not on origin/main; push it first" >&2
	exit 1
fi

# versionsort.suffix puts 1.0.0-rc.1 before 1.0.0.
latest=$(git -c versionsort.suffix=- tag --list "$product-v*" --sort=-v:refname | sed -n 1p)
latest=${latest#"$product-v"}

# Bumps one field of the newest tag's major.minor.patch (its pre-release and
# build suffixes dropped); a patch bump of a pre-release releases it.
bump() {
	local major minor patch
	IFS=. read -r major minor patch <<<"${latest%%[-+]*}"
	case $1 in
	major) echo "$((major + 1)).0.0" ;;
	minor) echo "$major.$((minor + 1)).0" ;;
	patch) [[ $latest == *-* ]] && echo "$major.$minor.$patch" || echo "$major.$minor.$((patch + 1))" ;;
	esac
}

case $request in
major | minor | patch)
	if [[ -n $latest ]]; then
		version=$(bump "$request")
	else
		version=$(cargo metadata --no-deps --format-version 1 |
			jq -r --arg crate "$crate" '.packages[] | select(.name == $crate) | .version')
	fi
	;;
*) version=$request ;;
esac

if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]*)?$ ]]; then
	echo "$0: $version is not a version (MAJOR.MINOR.PATCH[-PRE][+BUILD])" >&2
	exit 2
fi
tag=$product-v$version
if git rev-parse --quiet --verify "refs/tags/$tag" >/dev/null; then
	echo "$0: $tag already exists" >&2
	exit 1
fi
# Above the newest release: a higher MAJOR.MINOR.PATCH, or the same one
# leaving (or advancing) the newest's pre-release.
if [[ -n $latest ]]; then
	core=${version%%[-+]*} latest_core=${latest%%[-+]*}
	if [[ $core == "$latest_core" ]]; then
		[[ $latest == *-* ]]
	else
		[[ $(printf '%s\n%s\n' "$latest_core" "$core" | sort -V | tail -n 1) == "$core" ]]
	fi || {
		echo "$0: $version is not above the newest release $latest" >&2
		exit 1
	}
fi

# The release notes CI publishes with the build are the version's changelog
# section at HEAD.
if ! grep -qxF "## $version" "$changelog"; then
	echo "$0: $changelog has no '## $version' section; add the release notes and push them first" >&2
	exit 1
fi
echo "Releasing $product $version${latest:+ (after $latest)} from $(git log -1 --format='%h %s' HEAD)"
if [[ -z $yes ]]; then
	read -r -p "Tag $tag and push it? [y/N] " answer
	[[ $answer == [yY]* ]] || exit 1
fi
git tag --annotate "$tag" --message "$product $version" HEAD
git push --quiet origin "refs/tags/$tag"
echo "Pushed $tag: https://github.com/stencil-hq/monorepo/actions/workflows/$product.yml"
