#!/usr/bin/env bash
# Builds Tern for Android and packages target/android/Tern.apk.
#
#   tools/android/build.sh [--release]
#
# aarch64-linux-android (phones and the Apple Silicon emulator): cargo builds
# stencil-tern's library as a cdylib (its `android_main` is the activity's
# entry point) with the NDK's clang (tools/android/env.sh), aapt2 links the
# manifest and launcher icons against the platform's android.jar, the
# stripped library goes in as lib/arm64-v8a/libtern.so beside
# the NDK's libc++_shared.so (--release strips its symbol table too, keeping
# the dynamic symbols the loader needs; the unstripped library stays in
# target/ for llvm-symbolizer). A pinned D8 packages rustls-platform-verifier's
# Android trust manager and its Kotlin runtime into classes.dex, and
# the APK is aligned and signed with the debug keystore (made on first use,
# as Android Studio does).
set -euo pipefail
cd "$(dirname "$0")/../.."
source tools/android/env.sh

profile=debug
flags=()
strip=--strip-debug
for arg in "$@"; do
	case $arg in
	--release) profile=release flags+=(--release) strip=--strip-all ;;
	*) echo "build.sh: unknown argument $arg" >&2; exit 2 ;;
	esac
done

target=aarch64-linux-android
rustup target add "$target" >/dev/null
# Only this build links the library as a shared object: desktop builds of
# stencil-tern keep it an rlib.
cargo rustc -p stencil-tern --lib --crate-type cdylib --target "$target" ${flags[@]+"${flags[@]}"}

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

# The launcher icon at three densities; the system scales the rest.
icons=crates/tern/assets/icon/png
for pair in mdpi:48 xhdpi:128 xxxhdpi:256; do
	density=${pair%%:*} px=${pair##*:}
	mkdir -p "$work/res/mipmap-$density"
	cp "$icons/tern-$px.png" "$work/res/mipmap-$density/ic_launcher.png"
done

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
IFS=. read -r major minor patch <<<"${version%%[-+]*}"
code=$((major * 10000 + minor * 100 + patch))
sed -e "s/@VERSION@/$version/g" -e "s/@VERSION_CODE@/$code/g" tools/android/AndroidManifest.xml >"$work/AndroidManifest.xml"

"$tools/aapt2" compile --dir "$work/res" -o "$work/res.zip"
"$tools/aapt2" link -o "$work/unsigned.apk" -I "$platform/android.jar" \
	--manifest "$work/AndroidManifest.xml" "$work/res.zip"

mkdir -p "$work/apk/lib/arm64-v8a"
java -cp "$deps/$r8" com.android.tools.r8.D8 --release --min-api "$ANDROID_API" --lib "$platform/android.jar" \
	--output "$work/apk" "$work/verifier/classes.jar" "$deps/$kotlin"
"$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/darwin-x86_64/bin/llvm-strip "$strip" \
	-o "$work/apk/lib/arm64-v8a/libtern.so" "target/$target/$profile/libstencil_tern.so"
# The C++ runtime the C++ dependencies (Luau, SQLite's tooling) link to.
cp "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/sysroot/usr/lib/$target/libc++_shared.so" \
	"$work/apk/lib/arm64-v8a/"
(cd "$work/apk" && zip -qr "$work/unsigned.apk" lib classes*.dex)

keystore=$HOME/.android/debug.keystore
if [[ ! -f $keystore ]]; then
	mkdir -p "$(dirname "$keystore")"
	keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
		-alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
		-dname "CN=Android Debug,O=Android,C=US" >/dev/null
fi

mkdir -p "$out"
"$tools/zipalign" -f -p 4 "$work/unsigned.apk" "$work/aligned.apk"
"$tools/apksigner" sign --ks "$keystore" --ks-pass pass:android --key-pass pass:android \
	--ks-key-alias androiddebugkey --out "$out/Tern.apk" "$work/aligned.apk"
echo "$out/Tern.apk"
