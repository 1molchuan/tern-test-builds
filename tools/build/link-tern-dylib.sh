#!/usr/bin/env bash
# The linker rustc runs for Tern's macOS library, libtern.dylib
# (`cargo rustc -p stencil-tern --crate-type cdylib -- -C linker=THIS`:
# tools/build/package-tern.sh, `just tern-install`), so that it exports
# `tern_main`, the entry point its loader looks up, and nothing else.
#
# rustc's export list for a cdylib also names every `#[no_mangle]` and
# `#[export_name]` item of the crates it links (rav1d's C API, objc2's class
# statics, which are named after Rust paths), and neither rustc nor ld64
# takes a flag that narrows it: a second list adds to it, and an unexport
# list is refused beside it. So this rewrites the list rustc wrote (passed
# as `-Wl,-exported_symbols_list -Wl,PATH`, in a response file `@FILE` when
# the command line is too long), then runs the real linker,
# TERN_DYLIB_LINKER (default cc), with rustc's arguments.
set -euo pipefail

list=
next=
# Finds the list's path in arguments $@ into `list`.
find_list() {
	local arg lines line
	for arg in "$@"; do
		if [[ -n $next ]]; then
			list=${arg#-Wl,}
			return
		fi
		case $arg in
		-Wl,-exported_symbols_list) next=1 ;;
		-Wl,-exported_symbols_list,*)
			list=${arg#-Wl,-exported_symbols_list,}
			return
			;;
		@*)
			lines=()
			while IFS= read -r line || [[ -n $line ]]; do
				lines+=("$line")
			done <"${arg#@}"
			find_list ${lines[@]+"${lines[@]}"}
			[[ -n $list ]] && return
			;;
		esac
	done
}
find_list "$@"
if [[ -z $list || ! -f $list ]]; then
	echo "$0: rustc passed no exported symbols list" >&2
	exit 1
fi
echo _tern_main >"$list"
exec "${TERN_DYLIB_LINKER:-cc}" "$@"
