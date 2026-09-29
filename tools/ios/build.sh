#!/usr/bin/env bash
# Builds Tern for iOS and assembles target/ios/<sim|device>/Tern.app.
#
#   tools/ios/build.sh [sim|device] [--release]
#
# sim: aarch64-apple-ios-sim, ad-hoc signed. As Xcode does for the
# simulator, tools/ios/Tern.entitlements (the application identifier the
# simulator's Keychain needs) is linked into the binary's
# `__TEXT,__entitlements` section rather than into the signature, which the
# simulator refuses for an ad-hoc identity.
# device: aarch64-apple-ios, signed when TERN_IOS_IDENTITY (a codesigning
# identity) and TERN_IOS_PROFILE (a .mobileprovision for so.stencil.tern) are
# set; otherwise left unsigned.
set -euo pipefail
cd "$(dirname "$0")/../.."

# The iOS SDKs come with Xcode, not the Command Line Tools xcode-select may
# point at.
if [[ -z ${DEVELOPER_DIR:-} ]] && ! xcrun --sdk iphoneos --show-sdk-path >/dev/null 2>&1; then
	for xcode in /Applications/Xcode.app /Applications/Xcode*.app; do
		if [[ -d $xcode/Contents/Developer ]]; then
			export DEVELOPER_DIR=$xcode/Contents/Developer
			break
		fi
	done
fi

kind=${1:-sim}
shift || true
profile=debug
flags=()
for arg in "$@"; do
	case $arg in
	--release) profile=release flags+=(--release) ;;
	*) echo "build.sh: unknown argument $arg" >&2; exit 2 ;;
	esac
done
case $kind in
sim) target=aarch64-apple-ios-sim platform=iPhoneSimulator ;;
device) target=aarch64-apple-ios platform=iPhoneOS ;;
*) echo "build.sh: expected sim or device, got $kind" >&2; exit 2 ;;
esac

rustup target add "$target" >/dev/null
export IPHONEOS_DEPLOYMENT_TARGET=16.0
if [[ $kind == sim ]]; then
	export CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUSTFLAGS="-C link-arg=-Wl,-sectcreate,__TEXT,__entitlements,$PWD/tools/ios/Tern.entitlements"
fi
cargo build -p stencil-tern --bin tern --target "$target" "${flags[@]}"

app="target/ios/$kind/Tern.app"
rm -rf "$app"
mkdir -p "$app"
cp "target/$target/$profile/tern" "$app/Tern"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sed -e "s/@VERSION@/$version/g" -e "s/@PLATFORM@/$platform/g" tools/ios/Info.plist >"$app/Info.plist"
plutil -lint "$app/Info.plist" >/dev/null
# The page and terminal fonts: stencil-kit finds `assets/` beside the
# executable (the flat iOS bundle's root).
mkdir -p "$app/assets"
cp -R assets/fonts "$app/assets/fonts"

if [[ $kind == sim ]]; then
	codesign --force --sign - --timestamp=none "$app"
elif [[ -n ${TERN_IOS_IDENTITY:-} && -n ${TERN_IOS_PROFILE:-} ]]; then
	cp "$TERN_IOS_PROFILE" "$app/embedded.mobileprovision"
	entitlements=$(mktemp)
	security cms -D -i "$TERN_IOS_PROFILE" >"$entitlements.plist"
	plutil -extract Entitlements xml1 -o "$entitlements" "$entitlements.plist"
	codesign --force --sign "$TERN_IOS_IDENTITY" --entitlements "$entitlements" "$app"
else
	echo "build.sh: $app is unsigned (set TERN_IOS_IDENTITY and TERN_IOS_PROFILE to sign it)" >&2
fi
echo "$app"
