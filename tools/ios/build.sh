#!/usr/bin/env bash
# Builds Tern for iOS and assembles target/ios/<sim|device>/Tern.app.
#
#   tools/ios/build.sh [sim|device] [--release | --profile NAME] [-- CARGO_ARGS...]
#
# sim: aarch64-apple-ios-sim, ad-hoc signed. As Xcode does for the
# simulator, tools/ios/Tern.entitlements (the application identifier the
# simulator's Keychain needs) is linked into the binary's
# `__TEXT,__entitlements` section rather than into the signature, which the
# simulator refuses for an ad-hoc identity.
# device: aarch64-apple-ios, signed when TERN_IOS_IDENTITY (a codesigning
# identity) and TERN_IOS_PROFILE (a .mobileprovision for so.stencil.tern or the
# team's wildcard) are set; otherwise left unsigned. An Apple Distribution
# identity and an App Store Connect profile sign it for TestFlight
# (tools/ios/testflight.sh).
# Cargo builds the dev profile, --release's or the one named (TestFlight
# builds `ci`), handing it CARGO_ARGS. Profiles but dev ship the app's
# executable without its symbol table or dyld export trie, as macOS packages
# do (tools/build/package-tern.sh); the unstripped one stays at
# target/<target>/<profile>/tern, which `atos -o` symbolicates crash reports
# against.
# The app's version is $TERN_VERSION (the release), else the workspace's, as
# MAJOR.MINOR.PATCH: App Store Connect takes no pre-release. Its build number
# is $TERN_IOS_BUILD_NUMBER, else that MAJOR.MINOR.PATCH. Info.plist records
# the SDK and Xcode as Xcode's builds do (App Store Connect refuses a build
# without), and the bundle carries tools/ios/PrivacyInfo.xcprivacy.
set -euo pipefail
cd "$(dirname "$0")/../.."
source tools/ios/env.sh

kind=${1:-sim}
shift || true
# $profile is Cargo's output directory: dev builds into debug.
profile=debug
flags=()
cargo_args=()
while (($#)); do
	case $1 in
	--release) profile=release flags=(--release) ;;
	--profile)
		if [[ -z ${2:-} ]]; then
			echo "build.sh: --profile needs a name" >&2
			exit 2
		fi
		profile=$2 flags=(--profile "$2")
		[[ $profile == dev ]] && profile=debug
		shift
		;;
	--)
		shift
		cargo_args=("$@")
		break
		;;
	*) echo "build.sh: unknown argument $1" >&2; exit 2 ;;
	esac
	shift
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
if [[ $profile != debug ]]; then
	export TERN_NO_EXPORTS=1
fi
cargo build -p stencil-tern --bin tern --target "$target" ${flags[@]+"${flags[@]}"} \
	${cargo_args[@]+"${cargo_args[@]}"}

app="target/ios/$kind/Tern.app"
rm -rf "$app"
mkdir -p "$app"
if [[ $profile != debug ]]; then
	xcrun strip -o "$app/Tern" "target/$target/$profile/tern"
else
	cp "target/$target/$profile/tern" "$app/Tern"
fi
version=${TERN_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
version=${version%%[-+]*}
sed -e "s/@VERSION@/$version/g" -e "s/@BUILD@/${TERN_IOS_BUILD_NUMBER:-$version}/g" \
	-e "s/@PLATFORM@/$platform/g" tools/ios/Info.plist >"$app/Info.plist"
cp tools/ios/PrivacyInfo.xcprivacy "$app/"
# The SDK and Xcode, as Xcode records them: `xcodebuild -version` prints
# `Xcode 27.0.1` and `Build version 27A…`, DTXcode is 2701.
sdk_version=$(xcrun --sdk "$sdk" --show-sdk-version)
sdk_build=$(xcrun --sdk "$sdk" --show-sdk-build-version)
xcode=$(xcodebuild -version)
IFS=. read -r xcode_major xcode_minor xcode_patch <<<"$(sed -n 's/^Xcode //p' <<<"$xcode")"
/usr/libexec/PlistBuddy \
	-c "Add :BuildMachineOSBuild string $(sw_vers -buildVersion)" \
	-c 'Add :DTCompiler string com.apple.compilers.llvm.clang.1_0' \
	-c "Add :DTPlatformBuild string $sdk_build" \
	-c "Add :DTPlatformName string $sdk" \
	-c "Add :DTPlatformVersion string $sdk_version" \
	-c "Add :DTSDKBuild string $sdk_build" \
	-c "Add :DTSDKName string $sdk$sdk_version" \
	-c "Add :DTXcode string $(printf '%02d%d%d' "$xcode_major" "${xcode_minor:-0}" "${xcode_patch:-0}")" \
	-c "Add :DTXcodeBuild string $(sed -n 's/^Build version //p' <<<"$xcode")" \
	"$app/Info.plist" >/dev/null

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
