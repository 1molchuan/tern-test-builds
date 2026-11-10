#!/usr/bin/env bash
# Builds the Live Activity preview for the iOS simulator by hand (swiftc,
# clang, appintentsmetadataprocessor, codesign; no Xcode project):
# target/ios/preview/TernPreview.app, a throwaway host app around the bridge
# (tools/ios/extensions/bridge) with the activity extension
# (tools/ios/extensions/activity) in PlugIns/TernActivity.appex, and the two
# Mac tools run.sh drives it with (seal, simhid).
#
#   tools/ios/extensions/preview/build.sh
#
# The steps are the ones Tern's own build takes for the bridge and the
# extension; the bundle ids differ (so.stencil.tern.preview) so the preview
# never stands in for an installed Tern.
set -euo pipefail
cd "$(dirname "$0")/../../../.."
source tools/ios/env.sh

src=$PWD/tools/ios/extensions
out=$PWD/target/ios/preview
obj=$out/obj
app=$out/TernPreview.app
appex=$app/PlugIns/TernActivity.appex
bundle=so.stencil.tern.preview

# The app keeps Tern's deployment target, so the bridge is compiled for it
# and guards ActivityKit with @available, which leaves the framework
# weak-linked; the extension only exists where its API does.
app_os=16.0 activity_os=17.2
triple() { echo "arm64-apple-ios$1-simulator"; }

# `xcrun --sdk iphonesimulator` exports the simulator SDK as SDKROOT; a bare
# `xcrun swiftc` exports the Mac's and the link step warns about it.
sim() { xcrun --sdk iphonesimulator "$@"; }
sdk=$(sim --show-sdk-path)
toolchain=$(dirname "$(dirname "$(dirname "$(sim --find swiftc)")")")
xcode_build=$(xcodebuild -version | sed -n 's/^Build version //p')

rm -rf "$obj" "$app"
mkdir -p "$obj" "$appex" "$out/bin"

# 1. The bridge: a static library of @_cdecl functions. -wmo makes it one
# object file, so a link that takes any of its symbols takes the App Intent
# types too, which the system finds by name. The const values are what
# step 3 makes the App Intents metadata from.
bridge_sources=(
	"$src/shared/ActivityState.swift"
	"$src/shared/ActivityAttributes.swift"
	"$src/shared/ActivityText.swift"
	"$src/shared/AnswerIntent.swift"
	"$src/shared/KeyStore.swift"
	"$src/shared/Sealed.swift"
	"$src/bridge/ActivityBridge.swift"
)
sim swiftc -target "$(triple $app_os)" -sdk "$sdk" \
	-parse-as-library -emit-library -static -wmo -O \
	-module-name TernActivityBridge \
	-emit-const-values-path "$obj/TernActivityBridge.swiftconstvalues" \
	-Xfrontend -const-gather-protocols-file -Xfrontend "$src/bridge/appintents-protocols.json" \
	-o "$obj/libTernActivityBridge.a" \
	"${bridge_sources[@]}"

# 2. The host executable, linked by clang with what tools/ios/build.sh hands
# rustc for Tern: the library force-loaded (so the intent types are in the
# executable whatever calls it) under -dead_strip, the two Swift search
# paths (compatibility archives in the toolchain, libswift*.tbd in the SDK)
# and the rpath; the frameworks and Swift libraries the bridge needs are
# autolinked from its object file. For the simulator the entitlements are a
# section of the executable, not part of the signature, and the linker's
# dependency info is for step 3.
sim clang -target "$(triple $app_os)" -isysroot "$sdk" -fobjc-arc -O1 \
	-Wno-arc-performSelector-leaks -c "$src/preview/host/main.m" -o "$obj/main.o"
sim clang -target "$(triple $app_os)" -isysroot "$sdk" \
	"$obj/main.o" -Wl,-force_load,"$obj/libTernActivityBridge.a" -Wl,-dead_strip \
	-L "$toolchain/usr/lib/swift/iphonesimulator" \
	-L "$sdk/usr/lib/swift" \
	-Wl,-rpath,/usr/lib/swift \
	-framework UIKit -framework Foundation -framework Security \
	-Wl,-dependency_info,"$obj/TernPreview_dependency_info.dat" \
	-Wl,-sectcreate,__TEXT,__entitlements,"$src/preview/host/TernPreview.entitlements" \
	-o "$app/TernPreview"
cp "$src/preview/host/Info.plist" "$app/Info.plist"

# 3. Metadata.appintents in the app bundle, without which the activity's
# buttons do nothing; with it there (and not in the extension), the system
# performs their intents in the app's process. The sources must be the very
# paths swiftc was given.
printf '%s\n' "${bridge_sources[@]}" >"$obj/TernActivityBridge.SwiftFileList"
echo "$obj/TernActivityBridge.swiftconstvalues" >"$obj/TernActivityBridge.SwiftConstValuesFileList"
: >"$obj/TernActivityBridge.DependencyMetadataFileList"
: >"$obj/TernActivityBridge.DependencyStaticMetadataFileList"
sim appintentsmetadataprocessor \
	--toolchain-dir "$toolchain" \
	--module-name TernActivityBridge \
	--sdk-root "$sdk" \
	--xcode-version "$xcode_build" \
	--platform-family iOS \
	--deployment-target "$app_os" \
	--bundle-identifier "$bundle" \
	--output "$app" \
	--target-triple "$(triple $app_os)" \
	--binary-file "$app/TernPreview" \
	--dependency-file "$obj/TernPreview_dependency_info.dat" \
	--stringsdata-file "$obj/TernActivityBridge.stringsdata" \
	--source-file-list "$obj/TernActivityBridge.SwiftFileList" \
	--metadata-file-list "$obj/TernActivityBridge.DependencyMetadataFileList" \
	--static-metadata-file-list "$obj/TernActivityBridge.DependencyStaticMetadataFileList" \
	--swift-const-vals-list "$obj/TernActivityBridge.SwiftConstValuesFileList" \
	--compile-time-extraction --deployment-aware-processing --validate-assistant-intents \
	--no-app-shortcuts-localization 2>"$obj/appintents.log" || { cat "$obj/appintents.log" >&2; exit 1; }
[[ -f $app/Metadata.appintents/extract.actionsdata ]] || {
	cat "$obj/appintents.log" >&2
	echo "build.sh: no Metadata.appintents was made" >&2
	exit 1
}

# 4. The activity extension: an executable whose entry point is Foundation's
# NSExtensionMain (with the @main one it traps at launch), its entitlements
# again a section.
sed "s/so\.stencil\.tern/$bundle/g" "$src/activity/TernActivity.entitlements" >"$obj/TernActivity.entitlements"
sim swiftc -target "$(triple $activity_os)" -sdk "$sdk" \
	-parse-as-library -application-extension -wmo -O \
	-module-name TernActivity \
	-Xlinker -e -Xlinker _NSExtensionMain \
	-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$obj/TernActivity.entitlements" \
	-o "$appex/TernActivity" \
	"$src/shared/ActivityState.swift" "$src/shared/ActivityAttributes.swift" "$src/shared/ActivityText.swift" \
	"$src/shared/AnswerIntent.swift" "$src/shared/KeyStore.swift" "$src/shared/Sealed.swift" "$src"/activity/*.swift
sed -e 's/@VERSION@/1.0.0/g' -e 's/@BUILD@/1.0.0/g' -e 's/@PLATFORM@/iPhoneSimulator/g' \
	-e "s/so\.stencil\.tern\.TernActivity/$bundle.TernActivity/" "$src/activity/Info.plist" >"$appex/Info.plist"
plutil -lint "$app/Info.plist" "$appex/Info.plist" >/dev/null

# 5. Sign inside out, ad hoc and without entitlements: the extension, then
# the app, whose seal covers the extension and the metadata.
codesign --force --sign - --timestamp=none "$appex" 2>/dev/null
codesign --force --sign - --timestamp=none "$app" 2>/dev/null
codesign --verify --deep --strict "$app"

# The Mac tools: seal plays the host's sealer and checks the extension's
# opener against the gateway's known-answer vector; simhid presses the lock
# button and taps.
xcrun --sdk macosx swiftc -parse-as-library -O -o "$out/bin/seal" \
	"$src/preview/seal.swift" "$src/shared/Sealed.swift" "$src/shared/KeyStore.swift"
"$out/bin/seal" --check "$src/tests/sealed-v1.json"
"$out/bin/seal" --check "$src/tests/activity-v1.json"
xcrun --sdk macosx clang -fobjc-arc -framework AppKit "$src/preview/simhid.m" -o "$out/bin/simhid"
echo "$app"
