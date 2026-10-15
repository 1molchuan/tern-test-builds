# Sourced by the tools/android scripts: the Android SDK, NDK and JDK, and the
# NDK's clang for cargo and the cc crate (aarch64-linux-android, API level
# $ANDROID_API).

: "${ANDROID_HOME:=${ANDROID_SDK_ROOT:-/opt/homebrew/share/android-commandlinetools}}"
if [[ -z ${ANDROID_NDK_HOME:-} ]]; then
	ANDROID_NDK_HOME=$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)
fi
if [[ ! -d $ANDROID_NDK_HOME ]]; then
	echo "android: no NDK under $ANDROID_HOME/ndk (sdkmanager 'ndk;27.1.12297006')" >&2
	exit 1
fi
if [[ -z ${JAVA_HOME:-} ]]; then
	for jdk in /opt/homebrew/opt/openjdk@17 /opt/homebrew/opt/openjdk; do
		[[ -x $jdk/bin/java ]] && JAVA_HOME=$jdk && break
	done
fi
: "${ANDROID_API:=28}"
export ANDROID_HOME ANDROID_NDK_HOME JAVA_HOME ANDROID_API
export PATH="$ANDROID_HOME/platform-tools:$ANDROID_HOME/emulator:${JAVA_HOME:+$JAVA_HOME/bin:}$PATH"

toolchain=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin
export CC_aarch64_linux_android=$toolchain/aarch64-linux-android$ANDROID_API-clang
export CXX_aarch64_linux_android=$toolchain/aarch64-linux-android$ANDROID_API-clang++
export AR_aarch64_linux_android=$toolchain/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CC_aarch64_linux_android
unset toolchain
