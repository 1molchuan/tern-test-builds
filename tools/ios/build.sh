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
# identity) and TERN_IOS_PROFILE (a .mobileprovision for so.stencil.tern or the
# team's wildcard) are set; otherwise left unsigned.
# --release: the app's executable ships without its symbol table or dyld
# export trie, as macOS packages do (tools/build/package-tern.sh); the
# unstripped one stays at target/<target>/release/tern, which `atos -o`
# symbolicates crash reports against.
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
sim) target=aarch64-apple-ios-sim platform=iPhoneSimulator sdk=iphonesimulator ;;
device) target=aarch64-apple-ios platform=iPhoneOS sdk=iphoneos ;;
*) echo "build.sh: expected sim or device, got $kind" >&2; exit 2 ;;
esac

rustup target add "$target" >/dev/null
export IPHONEOS_DEPLOYMENT_TARGET=16.0
if [[ $kind == sim ]]; then
	export CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUSTFLAGS="-C link-arg=-Wl,-sectcreate,__TEXT,__entitlements,$PWD/tools/ios/Tern.entitlements"
fi
# Without exports (crates/tern/build.rs), strip can drop the weak C++
# definitions (Luau's) dyld would otherwise need to coalesce.
if [[ $profile == release ]]; then
	export TERN_NO_EXPORTS=1
fi
cargo build -p stencil-tern --bin tern --target "$target" "${flags[@]}"

app="target/ios/$kind/Tern.app"
rm -rf "$app"
mkdir -p "$app"
if [[ $profile == release ]]; then
	xcrun strip -o "$app/Tern" "target/$target/$profile/tern"
else
	cp "target/$target/$profile/tern" "$app/Tern"
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sed -e "s/@VERSION@/$version/g" -e "s/@PLATFORM@/$platform/g" tools/ios/Info.plist >"$app/Info.plist"

# The app icon (crates/tern/assets/icon/ios, `just tern-icons`): an asset
# catalog compiled into Assets.car, whose Info.plist keys (CFBundleIcons,
# CFBundleIconName) actool reports in a partial plist merged into the app's.
# Without actool, the 60 pt iPhone and 76/83.5 pt iPad renders as loose
# files that CFBundleIconFiles names.
icon=crates/tern/assets/icon/ios/AppIcon-1024.png
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if xcrun --sdk "$sdk" --find actool >/dev/null 2>&1; then
	set_dir="$work/Assets.xcassets/AppIcon.appiconset"
	mkdir -p "$set_dir"
	printf '{"info":{"author":"xcode","version":1}}\n' >"$work/Assets.xcassets/Contents.json"
	cat >"$set_dir/Contents.json" <<-'EOF'
	{
	  "images" : [
	    { "filename" : "AppIcon-1024.png", "idiom" : "universal", "platform" : "ios", "size" : "1024x1024" }
	  ],
	  "info" : { "author" : "xcode", "version" : 1 }
	}
	EOF
	cp "$icon" "$set_dir/AppIcon-1024.png"
	xcrun --sdk "$sdk" actool --compile "$app" --platform "$sdk" \
		--minimum-deployment-target "$IPHONEOS_DEPLOYMENT_TARGET" --target-device iphone --target-device ipad \
		--app-icon AppIcon --output-partial-info-plist "$work/partial.plist" \
		--errors --warnings --notices --output-format human-readable-text \
		"$work/Assets.xcassets" >"$work/actool.log" || { cat "$work/actool.log" >&2; exit 1; }
	/usr/libexec/PlistBuddy -c "Merge $work/partial.plist" "$app/Info.plist" >/dev/null
else
	sips -z 120 120 "$icon" --out "$app/AppIcon60x60@2x.png" >/dev/null
	sips -z 180 180 "$icon" --out "$app/AppIcon60x60@3x.png" >/dev/null
	sips -z 152 152 "$icon" --out "$app/AppIcon76x76@2x~ipad.png" >/dev/null
	sips -z 167 167 "$icon" --out "$app/AppIcon83.5x83.5@2x~ipad.png" >/dev/null
	/usr/libexec/PlistBuddy \
		-c 'Add :CFBundleIcons:CFBundlePrimaryIcon:CFBundleIconFiles array' \
		-c 'Add :CFBundleIcons:CFBundlePrimaryIcon:CFBundleIconFiles:0 string AppIcon60x60' \
		-c 'Add :CFBundleIcons~ipad:CFBundlePrimaryIcon:CFBundleIconFiles array' \
		-c 'Add :CFBundleIcons~ipad:CFBundlePrimaryIcon:CFBundleIconFiles:0 string AppIcon60x60' \
		-c 'Add :CFBundleIcons~ipad:CFBundlePrimaryIcon:CFBundleIconFiles:1 string AppIcon76x76' \
		-c 'Add :CFBundleIcons~ipad:CFBundlePrimaryIcon:CFBundleIconFiles:2 string AppIcon83.5x83.5' \
		"$app/Info.plist" >/dev/null
fi
plutil -lint "$app/Info.plist" >/dev/null

if [[ $kind == sim ]]; then
	codesign --force --sign - --timestamp=none "$app"
elif [[ -n ${TERN_IOS_IDENTITY:-} && -n ${TERN_IOS_PROFILE:-} ]]; then
	cp "$TERN_IOS_PROFILE" "$app/embedded.mobileprovision"
	entitlements=$(mktemp)
	security cms -D -i "$TERN_IOS_PROFILE" >"$entitlements.plist"
	plutil -extract Entitlements xml1 -o "$entitlements" "$entitlements.plist"
	# A wildcard profile (TEAM.*, Xcode's team profile) grants TEAM.<bundle id>:
	# as Xcode does, the signature names the app's own identifier.
	bundle=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Info.plist")
	sed -i '' "s|\.\*</string>|.$bundle</string>|" "$entitlements"
	codesign --force --sign "$TERN_IOS_IDENTITY" --entitlements "$entitlements" "$app"
else
	echo "build.sh: $app is unsigned (set TERN_IOS_IDENTITY and TERN_IOS_PROFILE to sign it)" >&2
fi
echo "$app"
