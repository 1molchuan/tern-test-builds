#!/usr/bin/env bash
# Builds Tern's Windows installer from a portable package.
#
#   tools/build/package-tern-setup.sh ZIP VERSION ARCH OUT_DIR
#
#   tools/build/package-tern-setup.sh dist/Tern-0.1.0-windows-arm64.zip 0.1.0 arm64 dist
#
# ARCH is x86_64 or arm64. Unpacks ZIP (package-tern.sh's tern\ folder:
# tern.exe, tern.com, conpty.dll, OpenConsole.exe, assets\),
# compiles tools/build/tern-setup.iss around it and writes
# OUT_DIR/Tern-VERSION-windows-ARCH-setup.exe, printing its path last. Runs on
# Windows (Git Bash) with Inno Setup 6.3 or later, installed through
# Chocolatey when missing. Inno Setup compiles installers for either
# architecture, so one x86-64 runner builds both.
set -euo pipefail

if (($# != 4)); then
	echo "usage: $0 ZIP VERSION ARCH OUT_DIR" >&2
	exit 2
fi
zip=$1
version=$2
arch=$3
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$4"
out=$(cd "$4" && pwd)
case $arch in
x86_64) inno=x64 ;;
arm64) inno=arm64 ;;
*)
	echo "$0: unknown arch $arch" >&2
	exit 2
	;;
esac

iscc=$(cygpath -u "C:\\Program Files (x86)\\Inno Setup 6\\ISCC.exe")
if [[ ! -x $iscc ]]; then
	choco install innosetup --yes --no-progress >&2
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
powershell.exe -NoProfile -Command \
	"Expand-Archive -LiteralPath '$(cygpath -w "$zip")' -DestinationPath '$(cygpath -w "$stage")'" >&2
for file in tern.exe tern.com conpty.dll OpenConsole.exe; do
	if [[ ! -f $stage/tern/$file ]]; then
		echo "$0: $zip holds no tern/$file" >&2
		exit 1
	fi
done

name=Tern-$version-windows-$arch-setup
# Git Bash would rewrite the /D… switches as paths.
MSYS2_ARG_CONV_EXCL='*' "$iscc" /Q \
	"/DAppVersion=$version" "/DArch=$inno" \
	"/DSource=$(cygpath -w "$stage/tern")" \
	"/DOutputDir=$(cygpath -w "$out")" "/DOutputName=$name" \
	"$(cygpath -w "$root/tools/build/tern-setup.iss")" >&2
echo "$out/$name.exe"
