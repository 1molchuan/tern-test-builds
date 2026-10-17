#!/usr/bin/env bash
# Builds Tern for Android and packages target/android/Tern.apk.
#
#   tools/android/build.sh [--release | --profile NAME] [-- CARGO_ARGS...]
#
# aarch64-linux-android (phones and the Apple Silicon emulator): cargo builds
# stencil-tern's library as a cdylib (its `android_main` is the activity's
# entry point) with the NDK's clang (tools/android/env.sh), in the dev
# profile, --release's or the one named (releases build `ci`,
# tools/build/package-tern.sh), handing it CARGO_ARGS. aapt2 links the
# manifest and launcher icons against the platform's android.jar, the
# stripped library goes in as lib/arm64-v8a/libtern.so beside
# the NDK's libc++_shared.so (profiles but dev strip its symbol table too,
# keeping the dynamic symbols the loader needs; the unstripped library stays
# at target/aarch64-linux-android/PROFILE/libstencil_tern.so for
# llvm-symbolizer). javac builds the NativeActivity subclass (its IME editor
# and launch-screen gate). A pinned D8 packages it with rustls-platform-verifier's
# Android trust manager and its Kotlin runtime into classes.dex. The APK is
# aligned and signed.
#
# The manifest's version is $TERN_VERSION (the release, as package-tern.sh
# sets it), else the workspace's; its version code MAJOR*10000+MINOR*100+PATCH.
# Android installs an update only over an app signed with the same key: with
# $TERN_ANDROID_KEYSTORE (a keystore holding one key, Tern's release key;
# $TERN_ANDROID_KEYSTORE_PASSWORD unlocks both) the APK is signed with it,
# otherwise with the debug keystore (made on first use, as Android Studio
# does).
set -euo pipefail
cd "$(dirname "$0")/../.."
source tools/android/env.sh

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
strip=--strip-all
[[ $profile == debug ]] && strip=--strip-debug
if [[ -n ${TERN_ANDROID_KEYSTORE:-} ]]; then
	: "${TERN_ANDROID_KEYSTORE_PASSWORD:?is unset: TERN_ANDROID_KEYSTORE needs its password}"
	export TERN_ANDROID_KEYSTORE_PASSWORD
fi

target=aarch64-linux-android
rustup target add "$target" >/dev/null
# Only this build links the library as a shared object: desktop builds of
# stencil-tern keep it an rlib.
cargo rustc -p stencil-tern --lib --crate-type cdylib --target "$target" ${flags[@]+"${flags[@]}"} \
	${cargo_args[@]+"${cargo_args[@]}"}

tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
platform=$(ls -d "$ANDROID_HOME"/platforms/android-* | sort -V | tail -1)
if [[ ! -x $tools/aapt2 || ! -f $platform/android.jar ]]; then
	echo "build.sh: needs build-tools and a platform (sdkmanager 'build-tools;35.0.0' 'platforms;android-34')" >&2
	exit 1
fi

out=target/android
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The JVM verifier component must match Cargo's resolved Android shim.
# Keep these pins and checksums in step when that dependency changes.
verifier_version=$(sed -n '/^name = "rustls-platform-verifier-android"$/ { n; s/^version = "\(.*\)"/\1/p; }' Cargo.lock)
if [[ $verifier_version != 0.2.0 ]]; then
	echo "build.sh: update the pinned Android verifier artifacts for Cargo's version $verifier_version" >&2
	exit 1
fi
deps=$out/deps
mkdir -p "$deps"
fetch() {
	local url=$1 name=$2 expected=$3 file actual
	file=$deps/$name
	if [[ ! -f $file ]]; then
		curl -fsSL --retry 3 -o "$work/$name" "$url"
		actual=$(shasum -a 256 "$work/$name")
		if [[ ${actual%% *} != "$expected" ]]; then
			echo "build.sh: $name has SHA-256 ${actual%% *}, not $expected" >&2
			exit 1
		fi
		mv "$work/$name" "$file"
	else
		actual=$(shasum -a 256 "$file")
		if [[ ${actual%% *} != "$expected" ]]; then
			echo "build.sh: cached $file has SHA-256 ${actual%% *}, not $expected" >&2
			exit 1
		fi
	fi
}
verifier=rustls-platform-verifier-$verifier_version.aar
fetch "https://raw.githubusercontent.com/rustls/rustls-platform-verifier/maven-archive/android-release-support/maven/org/rustls/rustls-platform-verifier/$verifier_version/$verifier" \
	"$verifier" aa021794230fbc2f0be355999e2cf67398dd563de066a2e17001ffbd0b69101b
# This component release was built with Kotlin 2.2.10; its standard library
# contains the jdk7/jdk8 runtime too (no separate jars).
kotlin=kotlin-stdlib-2.2.10.jar
fetch "https://repo.maven.apache.org/maven2/org/jetbrains/kotlin/kotlin-stdlib/2.2.10/$kotlin" \
	"$kotlin" 9c67cc79efd6b9215b49d2a4308f5f3433537376c7c88e89bdd6729bd096e61a
# Kotlin 2.2 needs D8/R8 8.10.21 or newer; SDK build-tools 35 ships 8.6.
r8=r8-8.10.21.jar
fetch "https://dl.google.com/dl/android/maven2/com/android/tools/r8/8.10.21/$r8" \
	"$r8" bbdf3f6431af895d72a5f4bed6fbdde2b43241ec98b36992c554ce4a6dd7892b
unzip -q "$deps/$verifier" classes.jar 'res/*' -d "$work/verifier"
# The verifier permits HTTP only for the certificate revocation hosts in
# its network_security_config; the app manifest references this resource.
cp -R "$work/verifier/res" "$work/res"

# Android 9+ uses adaptive vector layers; the launcher owns their mask and size.
cp -R crates/tern/assets/icon/android/. "$work/res/"

version=${TERN_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
IFS=. read -r major minor patch <<<"${version%%[-+]*}"
code=$((major * 10000 + minor * 100 + patch))
sed -e "s/@VERSION@/$version/g" -e "s/@VERSION_CODE@/$code/g" tools/android/AndroidManifest.xml >"$work/AndroidManifest.xml"

"$tools/aapt2" compile --dir "$work/res" -o "$work/res.zip"
"$tools/aapt2" link -o "$work/unsigned.apk" -I "$platform/android.jar" \
	--manifest "$work/AndroidManifest.xml" "$work/res.zip"

# Keep NativeActivity's native surface/input queue; this Java subclass supplies
# the real InputConnection for composing text and keyboard clipboard commits,
# and holds the launch screen until the first native frame presented.
mkdir -p "$work/java"
javac -source 8 -target 8 -bootclasspath "$platform/android.jar:$tools/core-lambda-stubs.jar" -d "$work/java" \
	crates/platform/src/android/java/so/stencil/platform/StencilActivity.java
jar cf "$work/stencil-platform.jar" -C "$work/java" .

mkdir -p "$work/apk/lib/arm64-v8a"
java -cp "$deps/$r8" com.android.tools.r8.D8 --release --min-api "$ANDROID_API" --lib "$platform/android.jar" \
	--output "$work/apk" "$work/stencil-platform.jar" "$work/verifier/classes.jar" "$deps/$kotlin"
"$ANDROID_NDK_TOOLCHAIN/bin/llvm-strip" "$strip" \
	-o "$work/apk/lib/arm64-v8a/libtern.so" "target/$target/$profile/libstencil_tern.so"
# The C++ runtime the C++ dependencies (Luau, SQLite's tooling) link to.
cp "$ANDROID_NDK_TOOLCHAIN/sysroot/usr/lib/$target/libc++_shared.so" "$work/apk/lib/arm64-v8a/"
(cd "$work/apk" && zip -qr "$work/unsigned.apk" lib classes*.dex)

if [[ -n ${TERN_ANDROID_KEYSTORE:-} ]]; then
	key=(--ks "$TERN_ANDROID_KEYSTORE" --ks-pass env:TERN_ANDROID_KEYSTORE_PASSWORD
		--key-pass env:TERN_ANDROID_KEYSTORE_PASSWORD)
else
	keystore=$HOME/.android/debug.keystore
	if [[ ! -f $keystore ]]; then
		mkdir -p "$(dirname "$keystore")"
		keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
			-alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
			-dname "CN=Android Debug,O=Android,C=US" >/dev/null
	fi
	key=(--ks "$keystore" --ks-pass pass:android --key-pass pass:android --ks-key-alias androiddebugkey)
fi

mkdir -p "$out"
"$tools/zipalign" -f -p 4 "$work/unsigned.apk" "$work/aligned.apk"
"$tools/apksigner" sign "${key[@]}" --out "$out/Tern.apk" "$work/aligned.apk"
echo "$out/Tern.apk"
