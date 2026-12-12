# Tern's bash shell integration: OSC 133/7 marks, and the native prompt (`tbr;`)
# drawn by Tern around bash's own line editor (Readline).
[[ $- == *i* ]] || return
[[ -n ${KITTY_SHELL_INTEGRATION-} ]] || return
if [[ -n ${_ksi_loaded-} ]]; then
	builtin unset KITTY_SHELL_INTEGRATION TERN_PATH_PREPEND TERN_PROMPT_ENV \
		TERN_PROMPT_COLUMNS TERN_PROMPT_FILE TERN_RESUME_FILE
	return
fi
_ksi_loaded=1
_ksi_value=$KITTY_SHELL_INTEGRATION
_ksi_inject=${KITTY_BASH_INJECT-}
_ksi_rcfile=${KITTY_BASH_RCFILE-}
_ksi_posix_env=${KITTY_BASH_POSIX_ENV-}
_ksi_env_keys=${TERN_PROMPT_ENV-}
_ksi_path_prepend=${TERN_PATH_PREPEND-}
_ksi_resume_file=${TERN_RESUME_FILE-}
builtin unset KITTY_SHELL_INTEGRATION KITTY_BASH_INJECT KITTY_BASH_RCFILE KITTY_BASH_POSIX_ENV ENV \
	TERN_PATH_PREPEND TERN_PROMPT_ENV TERN_PROMPT_COLUMNS TERN_PROMPT_FILE TERN_RESUME_FILE

# The native prompt needs `bind -x` with READLINE_LINE and `read -N` (bash
# 4.1); older bash (macOS /bin/bash 3.2) keeps the shell's own prompt.
_ksi_native_ok=0
(( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 1) )) && _ksi_native_ok=1
# The editor can take typeahead before a login profile returns, but must
# wait for the real ready report before sending anything to this shell.
if (( _ksi_native_ok )) && [[ -t 0 && -t 1 && -z ${TMUX-}${STY-}${ZELLIJ-}$_ksi_resume_file && " $_ksi_value " != *" no-bridge "* ]]; then
	builtin printf '\e_tbr;s;bash\e\\'
fi

_ksi_src() { [[ -f $1 && -r $1 ]]; }
if [[ $_ksi_inject == *posix* ]]; then
	if _ksi_src "$_ksi_posix_env"; then
		builtin source "$_ksi_posix_env"
		builtin export ENV="$_ksi_posix_env"
	fi
else
	builtin set +o posix
	builtin shopt -u inherit_errexit 2>/dev/null
	if [[ -n ${KITTY_BASH_UNEXPORT_HISTFILE-} ]]; then
		builtin export -n HISTFILE
		builtin unset KITTY_BASH_UNEXPORT_HISTFILE
	fi
	if builtin shopt -q login_shell; then
		if [[ $_ksi_inject != *no-profile* ]]; then
			_ksi_src /etc/profile && builtin source /etc/profile
			for _ksi_f in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
				if _ksi_src "$_ksi_f"; then builtin source "$_ksi_f"; break; fi
			done
		fi
	elif [[ $_ksi_inject != *no-rc* ]]; then
		for _ksi_f in /etc/bash.bashrc /etc/bashrc /etc/bash/bashrc; do
			if _ksi_src "$_ksi_f"; then builtin source "$_ksi_f"; break; fi
		done
		[[ -n $_ksi_rcfile ]] || _ksi_rcfile=$HOME/.bashrc
		_ksi_src "$_ksi_rcfile" && builtin source "$_ksi_rcfile"
	fi
fi

_ksi_aliases=-u
\builtin shopt -q expand_aliases && _ksi_aliases=-s
\builtin shopt -u expand_aliases
_ksi_nounset=0
[[ $- == *u* ]] && { _ksi_nounset=1; builtin set +u; }
builtin unset -f _ksi_src
builtin unset _ksi_f _ksi_rcfile _ksi_posix_env

# Tern names the directories as the system does: on Windows, a Windows list.
case ${OSTYPE-} in msys*|cygwin*)
	[[ -z $_ksi_path_prepend ]] ||
		_ksi_path_prepend=$(builtin command cygpath -u -p "$_ksi_path_prepend" 2>/dev/null) || _ksi_path_prepend='' ;;
esac
if [[ -n $_ksi_path_prepend ]]; then
	_ksi_rest=":$PATH:"
	IFS=: builtin read -r -a _ksi_dirs <<< "$_ksi_path_prepend"
	for _ksi_d in "${_ksi_dirs[@]}"; do
		[[ -n $_ksi_d ]] || continue
		while [[ $_ksi_rest == *":$_ksi_d:"* ]]; do _ksi_rest=${_ksi_rest/":$_ksi_d:"/:}; done
	done
	_ksi_rest=${_ksi_rest#:}; _ksi_rest=${_ksi_rest%:}
	PATH=$_ksi_path_prepend${_ksi_rest:+:$_ksi_rest}
	builtin unset _ksi_rest _ksi_dirs _ksi_d
fi
builtin unset _ksi_path_prepend

_ksi_marks=1 _ksi_cwd=1 _ksi_title=1 _ksi_cursor=1 _ksi_bridge=1 _ksi_wsl='' _ksi_cygwin=0
for _ksi_flag in $_ksi_value; do
	case $_ksi_flag in
		no-prompt-mark) _ksi_marks=0 ;;
		no-cwd) _ksi_cwd=0 ;;
		no-title) _ksi_title=0 ;;
		no-cursor) _ksi_cursor=0 ;;
		no-bridge) _ksi_bridge=0 ;;
		wsl) _ksi_wsl=${WSL_DISTRO_NAME-} ;;
	esac
done
case ${OSTYPE-} in msys*|cygwin*) _ksi_cygwin=1 ;; esac
builtin unset _ksi_value _ksi_flag _ksi_inject

_ksi_emit() { { builtin printf '%s' "$1" >/dev/tty; } 2>/dev/null || builtin printf '%s' "$1"; }
_ksi_osc() { _ksi_emit $'\e]'"$1"$'\a'; }
_ksi_url() {
	builtin local LC_ALL=C text="$1" out='' i ch hex
	for (( i = 0; i < ${#text}; i++ )); do
		ch=${text:i:1}
		case $ch in
			[a-zA-Z0-9/._~-]) out+=$ch ;;
			*) builtin printf -v hex '%%%02X' "'$ch"; out+=$hex ;;
		esac
	done
	_ksi_r=$out
}
_ksi_drive_url() {
	builtin local lo=abcdefghijklmnopqrstuvwxyz up=ABCDEFGHIJKLMNOPQRSTUVWXYZ d="$1"
	if [[ $lo == *"$d"* ]]; then lo=${lo%%"$d"*}; d=${up:${#lo}:1}; fi
	_ksi_url "${2:-/}"; _ksi_r="/${d}:$_ksi_r"
}
_ksi_report_cwd() {
	_ksi_pwd=$PWD
	(( _ksi_cwd )) || return 0
	if [[ -n $_ksi_wsl ]]; then
		if [[ $PWD == /mnt/[a-zA-Z] || $PWD == /mnt/[a-zA-Z]/* ]]; then
			_ksi_drive_url "${PWD:5:1}" "${PWD:6}"
		else
			_ksi_url "$_ksi_wsl$PWD"; _ksi_r="//wsl.localhost/$_ksi_r"
		fi
		_ksi_osc "7;file://$_ksi_r"
	elif (( _ksi_cygwin )); then
		if [[ $PWD =~ ^(/cygdrive)?/([a-zA-Z])(/.*)?$ ]]; then
			_ksi_drive_url "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}"
		else
			builtin local w; w=$(builtin command cygpath -m "$PWD" 2>/dev/null) || w=$PWD
			if [[ $w =~ ^([a-zA-Z]):(/.*)?$ ]]; then _ksi_drive_url "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}"
			else _ksi_url "$w"; fi
		fi
		_ksi_osc "7;file://${HOSTNAME:-localhost}$_ksi_r"
	else
		_ksi_url "$PWD"; _ksi_osc "7;file://${HOSTNAME:-localhost}$_ksi_r"
	fi
}
_ksi_set_title() { (( _ksi_title )) && _ksi_osc "2;${1//[[:cntrl:]]/}"; }
_ksi_jstr() {
	builtin local s="$1"
	s=${s//\\/\\\\}; s=${s//\"/\\\"}; s=${s//$'\n'/\\n}; s=${s//$'\r'/\\r}
	s=${s//$'\t'/\\t}; s=${s//$'\b'/\\b}; s=${s//$'\f'/\\f}
	[[ $s == *[[:cntrl:]]* ]] && s=${s//[[:cntrl:]]/}
	_ksi_r="\"$s\""
}
# The encoder doubles every literal backslash before escaping TAB, CR and LF.
_ksi_unesc() { builtin printf -v _ksi_r '%b' "$1"; }
_ksi_now_ms() {
	if [[ -n ${EPOCHREALTIME-} ]]; then
		builtin local t=$EPOCHREALTIME sec frac
		sec=${t%.*}; frac=${t#*.}; frac=${frac:0:3}
		_ksi_r=$(( sec * 1000 + 10#$frac ))
	else
		_ksi_r=$(( SECONDS * 1000 ))
	fi
}
_ksi_raw_preexec() {
	[[ $_ksi_state == 0 ]] || return 0
	[[ $BASH_COMMAND == *_ksi_* ]] && return 0
	_ksi_state=1
	builtin local cmd="$BASH_COMMAND"
	if (( _ksi_marks )); then _ksi_url "$cmd"; _ksi_osc "133;C;cmdline_url=$_ksi_r"; fi
	_ksi_set_title "$cmd"
	(( _ksi_cursor )) && _ksi_emit $'\e[2 q'
	[[ $PWD != $_ksi_pwd ]] && _ksi_report_cwd
}
_ksi_raw_prompt() {
	builtin local rc=$?
	(( _ksi_state == 1 && _ksi_seen && _ksi_marks )) && _ksi_osc "133;D;$rc"
	_ksi_state=0; _ksi_seen=1
	_ksi_report_cwd; _ksi_set_title "$PWD"
	(( _ksi_cursor )) && _ksi_emit $'\e[5 q'
	if (( _ksi_marks )); then
		builtin local a=$'\[\e]133;A\a\]' b=$'\[\e]133;B\a\]' s=$'\[\e]133;A;k=s\a\]'
		[[ $PS1 == *"$a"* ]] || PS1="$a$PS1"
		[[ $PS1 == *"$b"* ]] || PS1="$PS1$b"
		[[ $PS2 == *"$s"* ]] || PS2="$s$PS2"
	fi
	return "$rc"
}
_ksi_install_raw() {
	_ksi_state=1; _ksi_seen=0; _ksi_pwd=''
	if [[ -z ${PROMPT_COMMAND-} ]]; then PROMPT_COMMAND=_ksi_raw_prompt
	elif [[ $(builtin declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
		PROMPT_COMMAND+=(_ksi_raw_prompt)
	else PROMPT_COMMAND="$PROMPT_COMMAND"$'\n'_ksi_raw_prompt; fi
	_ksi_trap
}
# One DEBUG trap for both prompts, ahead of the user's own (taken in once;
# bash-preexec later takes ours in the same way).
_ksi_preexec() {
	builtin local s=$?
	if (( _ksi_line )); then _ksi_line_preexec; else _ksi_raw_preexec; fi
	builtin return "$s"
}
_ksi_trap() {
	(( _ksi_trapped )) && builtin return 0
	_ksi_trapped=1
	builtin eval "builtin set -- $(builtin trap -p DEBUG)"
	builtin trap -- '_ksi_preexec "$_"'"${3:+$'\n'$3}" DEBUG
}

# The native prompt: Readline edits every line, with the user's key
# bindings and plugins. Tern draws the prompt's header above the input row
# (`tbr;r` before the prompt, `OSC 133;A` where it starts), and answers each
# accepted line with how to run it (`tbr;x`).
_ksi_report() {
	_ksi_report_cwd; _ksi_set_title "$PWD"
	(( _ksi_cursor )) && _ksi_emit $'\e[5 q'
	builtin local jcwd jenv='' jps='' sep='' k v aj='{' wj='{' fn_list extra='' jobs=0
	# Tern runs things (Ask) in this directory: on Windows, its Windows path.
	builtin local w=$PWD
	if [[ -n $_ksi_wsl ]]; then
		if [[ $PWD == /mnt/[a-zA-Z] || $PWD == /mnt/[a-zA-Z]/* ]]; then
			w=${PWD:5:1}; w=${w^}:${PWD:6}; [[ $w == ?: ]] && w+=/
		else
			w=//wsl.localhost/$_ksi_wsl$PWD
		fi
	elif (( _ksi_cygwin )); then
		w=$(builtin command cygpath -w "$PWD" 2>/dev/null) || w=$PWD
	fi
	_ksi_jstr "$w"; jcwd=$_ksi_r
	for v in "${_ksi_ps[@]}"; do jps+="$sep$v"; sep=','; done
	sep=''
	if [[ -n $_ksi_env_keys ]]; then
		builtin local -a ek
		IFS=: builtin read -r -a ek <<< "$_ksi_env_keys"
		for k in "${ek[@]}"; do
			[[ -n $k && -n ${!k+x} ]] || continue
			_ksi_jstr "$k"; v=$_ksi_r; _ksi_jstr "${!k}"
			jenv+="$sep$v:$_ksi_r"; sep=','
		done
	fi
	sep=''
	if (( BASH_VERSINFO[0] >= 4 )); then
		for k in "${!BASH_ALIASES[@]}"; do
			_ksi_jstr "$k"; v=$_ksi_r; _ksi_jstr "${BASH_ALIASES[$k]}"
			aj+="$sep$v:$_ksi_r"; sep=','
		done
	else
		while IFS= builtin read -r k; do
			[[ $k == "alias "* ]] || continue
			k=${k#alias }; v=${k#*=}; k=${k%%=*}
			v=${v#\'}; v=${v%\'}; v=${v//\'\\\'\'/\'}
			_ksi_jstr "$k"; k=$_ksi_r; _ksi_jstr "$v"
			aj+="$sep$k:$_ksi_r"; sep=','
		done <<< "$(\builtin alias -p 2>/dev/null)"
	fi
	aj+='}'
	if [[ $aj != "${_ksi_prev_a-}" ]]; then extra+=",\"aliases\":$aj"; _ksi_prev_a=$aj; fi
	fn_list=$(\builtin declare -f 2>/dev/null)
	if [[ $fn_list != "${_ksi_prev_fn-}" ]]; then
		_ksi_prev_fn=$fn_list; sep=''
		builtin local fname='' st=0 body='' ln
		while IFS= builtin read -r ln; do
			if (( st == 0 )) && [[ $ln == *" ()"* ]]; then
				fname=${ln% ()*}; body=''
				[[ $fname == _* ]] && st=9 || st=1
			elif (( st == 1 )); then [[ $ln == "{"* ]] && st=2 || st=0
			elif (( st == 2 )); then
				if [[ $ln == "}" ]]; then st=0
				else body=${ln#"${ln%%[![:space:]]*}"}; body=${body%;}; st=3; fi
			elif (( st == 3 )); then
				if [[ $ln == "}" && -n $body ]]; then
					_ksi_jstr "$fname"; v=$_ksi_r; _ksi_jstr "$body"
					wj+="$sep$v:$_ksi_r"; sep=','
				fi
				st=0
			elif (( st == 9 )); then [[ $ln == "}" ]] && st=0; fi
		done <<< "$fn_list"
		wj+='}'
		if [[ $wj != "${_ksi_prev_w-}" ]]; then extra+=",\"wrappers\":$wj"; _ksi_prev_w=$wj; fi
	fi
	while IFS= builtin read -r k; do [[ -n $k ]] && (( jobs++ )); done <<< "$(\builtin jobs -p 2>/dev/null)"
	_ksi_emit $'\e_tbr;r;{"v":2,"shell":"bash","cwd":'"$jcwd"',"status":'"$_ksi_rc"',"pipestatus":['"$jps"'],"duration_ms":'"$_ksi_dur"',"jobs":'"$jobs"',"uid":'"${EUID:-0}"',"env":{'"$jenv"'}'"$extra"'}'$'\e\\'
}
# First prompt hook: the status before any other hook changes it, and the
# command's end before what the hooks print. Hands the status on.
_ksi_status() {
	builtin local rc="$1"
	_ksi_state=1
	if [[ -n $_ksi_sa ]]; then builtin shopt $_ksi_sa expand_aliases; _ksi_sa=''; fi
	_ksi_addhistory
	if (( _ksi_running )); then
		_ksi_running=0 _ksi_rc=$rc
		builtin shift; _ksi_ps=("$@")
		_ksi_osc "133;D;$rc"
		_ksi_now_ms; _ksi_dur=$(( _ksi_r - _ksi_t0 )); (( _ksi_dur < 0 )) && _ksi_dur=0
	elif (( _ksi_wait )); then
		# An accepted line nothing marked when it started: syntax bash
		# rejected, or (bash < 4.4, no PS0) a first command the DEBUG trap
		# does not see, such as a subshell `( … )`. It ran, or failed, all
		# the same.
		_ksi_rc=$rc _ksi_ps=("$rc") _ksi_dur=0
		_ksi_emit "$_ksi_cmark"; _ksi_osc "133;D;$rc"
	fi
	builtin return "$_ksi_rc"
}
# Last prompt hook: the report, then the input row's frame as the prompt.
_ksi_line_prompt() {
	_ksi_sync_pc
	_ksi_report
	# The header row starts at column 0: a line the last output left open
	# ends (a full row of spaces wraps only from another column).
	builtin printf '%*s\r' "${COLUMNS:-80}" '' >/dev/tty 2>/dev/null
	PS1=$_ksi_ps1
	[[ -z $_ksi_ps0 || ${PS0-} == *"$_ksi_ps0"* ]] || PS0=$_ksi_ps0${PS0-}
	_ksi_state=0 _ksi_wait=0 _ksi_cmd='' _ksi_cmark=''
	builtin return "$_ksi_rc"
}
# What a command's start prints (cursor shape, title, the start mark), for
# the accepted line in _ksi_cmd. One character can occupy 12 URL bytes:
# keep OSC below 256 KiB without limiting the command being run.
_ksi_mark_start() {
	builtin local s=''
	(( _ksi_cursor )) && s=$'\e[2 q'
	if (( ${#_ksi_cmd} > 20000 )); then
		s+=$'\e]133;C\a'
	else
		(( _ksi_title )) && s+=$'\e]2;'"${_ksi_cmd//[[:cntrl:]]/}"$'\a'
		_ksi_url "$_ksi_cmd"; s+=$'\e]133;C;cmdline_url='"$_ksi_r"$'\a'
	fi
	_ksi_cmark=$s
}
_ksi_line_preexec() {
	# The first command of the line Enter accepted; not a prompt hook, a
	# key binding's command or a completion function.
	(( _ksi_state == 0 && _ksi_wait )) || builtin return 0
	[[ -z ${READLINE_LINE+x}${COMP_LINE+x} && $BASH_COMMAND != _ksi_* ]] || builtin return 0
	_ksi_state=1
	# The rewritten command was parsed without aliases; the next is not.
	if [[ -n $_ksi_sa ]]; then builtin shopt $_ksi_sa expand_aliases; _ksi_sa=''; fi
	_ksi_addhistory
	# With PS0 (bash 4.4) the start is marked there, for every line.
	(( _ksi_running )) && builtin return 0
	_ksi_running=1
	_ksi_emit "$_ksi_cmark"
	_ksi_now_ms; _ksi_t0=$_ksi_r
}
# History keeps what was typed, not the command Tern rewrote it to: the
# entry Readline added for the rewrite goes (a `bind -x` command cannot turn
# history off for the line it accepts), and the typed line goes in under
# the shell's own HISTCONTROL (but erasedups, which would lose
# entries `history -a` has yet to write) and HISTIGNORE.
_ksi_addhistory() {
	[[ -n ${_ksi_hist+x} ]] || builtin return 0
	builtin local h="$_ksi_hist" last='' p n
	builtin unset _ksi_hist
	[[ :$SHELLOPTS: == *:history:* ]] || builtin return 0
	last=$(HISTTIMEFORMAT='' builtin history 1)
	if [[ $last != "$_ksi_hlast" && $last =~ ^\ *([0-9]+).\ (.*)$ && ${BASH_REMATCH[2]} == "$_ksi_exec" ]]; then
		builtin history -d "${BASH_REMATCH[1]}"
	fi
	case :${HISTCONTROL-}: in
		*:ignorespace:*|*:ignoreboth:*) [[ $h == ' '* ]] && builtin return 0 ;;
	esac
	if [[ -n ${HISTIGNORE-} || :${HISTCONTROL-}: == *:ignoredups:* || :${HISTCONTROL-}: == *:ignoreboth:* ]]; then
		last=$(HISTTIMEFORMAT='' builtin history 1)
		[[ $last =~ ^\ *[0-9]+.\ (.*)$ ]] && last=${BASH_REMATCH[1]}
	fi
	if [[ -n ${HISTIGNORE-} ]]; then
		builtin local -a pats
		IFS=: builtin read -r -a pats <<< "$HISTIGNORE"
		for p in "${pats[@]}"; do
			if [[ $p == '&' ]]; then [[ $h == "$last" ]] && builtin return 0
			else [[ $h == $p ]] && builtin return 0; fi
		done
	fi
	case :${HISTCONTROL-}: in
		*:ignoredups:*|*:ignoreboth:*) [[ $h == "$last" ]] && builtin return 0 ;;
	esac
	builtin history -s -- "$h"
}

# The user's hooks run between ours: the status first, the report last.
# PROMPT_COMMAND keeps its own text, with theme hooks set aside.
_ksi_pc_head='_ksi_status "$?" "${PIPESTATUS[@]}"' _ksi_pc_tail='_ksi_line_prompt'
_ksi_pc_text() { builtin local IFS=$'\n'; _ksi_r="${PROMPT_COMMAND[*]-}"; }
_ksi_set_pc() {
	builtin local raw="$1" filt last=''
	_ksi_filter_prompt "$raw"; filt=$_ksi_pc
	# bash-preexec needs its interactive-mode hook to stay last.
	if [[ ${filt%"${filt##*[![:space:];]}"} == *__bp_interactive_mode ]]; then
		last=$'\n__bp_interactive_mode'
		filt=${filt%__bp_interactive_mode*}; raw=${raw%__bp_interactive_mode*}
	fi
	_ksi_uraw=$raw _ksi_ufilt=$filt
	_ksi_pcset=$_ksi_pc_head$'\n'$filt$'\n'$_ksi_pc_tail$last
	builtin unset PROMPT_COMMAND
	PROMPT_COMMAND=$_ksi_pcset
}
# The user's PROMPT_COMMAND as it is now, without our hooks.
_ksi_user_pc() {
	builtin local t
	_ksi_pc_text; t=$_ksi_r
	t=${t/"$_ksi_pc_head"$'\n'/}
	t=${t/$'\n'"$_ksi_pc_tail"/}
	[[ -n $_ksi_ufilt ]] && t=${t/"$_ksi_ufilt"/"$_ksi_uraw"}
	_ksi_r=$t
}
# A plugin that changed PROMPT_COMMAND since (bash-preexec wraps it once
# installed) is taken in, our hooks staying around it.
_ksi_sync_pc() {
	_ksi_pc_text
	[[ $_ksi_r == "$_ksi_pcset" ]] && builtin return 0
	_ksi_user_pc; _ksi_set_pc "$_ksi_r"
}
# What Readline does after a frame or an accepted line ($1: accept it or
# not): the keys typed meanwhile ($2) are read again, in the next line.
_ksi_after() {
	builtin local m="$2" km
	m=${m//\\/\\\\}; m=${m//\"/\\\"}
	(( $1 )) && m='\e[0;9c'$m
	for km in emacs vi-insert vi-command; do builtin bind -m $km "\"\\e[0;9b\": \"$m\""; done
}
_ksi_bytes() { builtin local LC_ALL=C; _ksi_r=${#1}; }
# Enter: what was typed goes to history and the title; Tern may run it
# rewritten (agents as chats, lenses, ssh), or take a `?` question.
_ksi_accept() {
	_ksi_after 1 ''
	if (( _ksi_wait )); then
		# A continuation line of the command accepted before.
		_ksi_cmd+=$'\n'$READLINE_LINE
		_ksi_mark_start
		builtin return 0
	fi
	[[ $READLINE_LINE == *[![:space:]]* ]] || builtin return 0
	builtin local line="$READLINE_LINE" req in='' c='' ahead='' framed=0 flags='' hist='' exec=''
	_ksi_wait=1 _ksi_cmd=$line
	_ksi_jstr "$line"
	req=$'\e_tbr;x;{"line":'"$_ksi_r"$'}\e\\'
	# A request longer than the screen takes in one APC string (parser.rs
	# MAX_ESCAPE_CODE_LENGTH) would never be answered: run it as typed.
	_ksi_mark_start
	_ksi_bytes "$req"
	(( _ksi_r > 262000 )) && builtin return 0
	_ksi_emit "$req"
	# The answer frame through Readline's input, where Enter arrives as CR.
	# Keys typed before it go back to Readline afterwards. Only a whole
	# frame (up to its end of line) for this very line counts: a frame cut
	# short, or answering a request that program output forged, does not.
	# Echo stays off for the whole wait: `read -s` alone turns it back on
	# between two keys, and keys arriving then would show.
	builtin local tty
	tty=$(builtin command stty -g 2>/dev/null; builtin command stty -echo 2>/dev/null)
	while IFS= builtin read -r -s -N 1 -t 5 c; do
		if [[ $c == $'\x1e' ]]; then
			framed=1 in=''
		elif (( ! framed )); then
			ahead+=$c
		elif [[ $c == [$'\r\n'] ]]; then
			framed=0
			case $in in
				R$'\t'*$'\t'*$'\t'*)
					in=${in#R$'\t'}
					flags=${in%%$'\t'*}; in=${in#*$'\t'}
					_ksi_unesc "${in%%$'\t'*}"; hist=$_ksi_r
					[[ $hist == "$line" ]] || continue
					_ksi_unesc "${in#*$'\t'}"; exec=$_ksi_r
					if [[ $exec != "$line" ]]; then
						READLINE_LINE=$exec
						_ksi_hist=$hist _ksi_exec=$exec
						_ksi_hlast=$(HISTTIMEFORMAT='' builtin history 1)
						if [[ $flags == *a* ]]; then
							_ksi_sa=-u; builtin shopt -q expand_aliases && _ksi_sa=-s
							builtin shopt -u expand_aliases
						fi
					fi
					break ;;
				L$'\t'*)
					_ksi_unesc "${in#L$'\t'}"
					[[ -z $_ksi_r || $_ksi_r == "$line" ]] || continue
					READLINE_LINE=$_ksi_r
					_ksi_bytes "$_ksi_r"; READLINE_POINT=$_ksi_r
					_ksi_wait=0 _ksi_cmd='' _ksi_cmark=''
					_ksi_after 0 "$ahead"
					break ;;
			esac
		else
			in+=$c
		fi
	done
	[[ -n $tty ]] && builtin command stty "$tty" 2>/dev/null
	(( _ksi_wait )) && _ksi_after 1 "$ahead"
}
# Tern's frames reach Readline as keys after RS: leaving the native
# prompt, or an answer that came after _ksi_accept stopped waiting.
_ksi_frame() {
	_ksi_after 0 ''
	builtin local in='' c=''
	while IFS= builtin read -r -s -N 1 -t 1 c && [[ $c != [$'\r\n'] ]]; do in+=$c; done
	[[ $in == E ]] && _ksi_leave
}
# Back to the shell's own prompt, as with the native prompt off.
_ksi_leave() {
	(( _ksi_line )) || builtin return 0
	_ksi_line=0
	_ksi_emit $'\e_tbr;q\e\\'
	builtin local km
	for km in emacs vi-insert vi-command; do
		builtin bind -m $km '"\C-m": accept-line'
		builtin bind -m $km '"\C-j": accept-line'
		builtin bind -m $km -r '\036'
	done
	_ksi_user_pc
	builtin unset PROMPT_COMMAND
	PROMPT_COMMAND=$_ksi_r
	PS1=$_ksi_user_ps1
	[[ -n $_ksi_ps0 ]] && PS0=${PS0/"$_ksi_ps0"/}
	_ksi_install_raw
	# A new prompt, the shell's own, with the line being edited.
	_ksi_after 1 "$READLINE_LINE"
	READLINE_LINE='' READLINE_POINT=0
}
_ksi_native() {
	_ksi_line=1 _ksi_running=0 _ksi_state=1 _ksi_wait=0 _ksi_cmd='' _ksi_sa='' _ksi_exec='' _ksi_hlast=''
	_ksi_dur=0 _ksi_t0=0 _ksi_ps=() _ksi_prev_a='' _ksi_prev_w='' _ksi_prev_fn=$'\x01'
	_ksi_ufilt='' _ksi_uraw='' _ksi_pcset=''
	_ksi_user_ps1=$PS1 _ksi_cmark=''
	# bash 4.4 shows PS0 once it read a line, before running anything: the
	# start of every line, also one whose first command the DEBUG trap does
	# not see (a subshell). Arithmetic in it sets state in this shell.
	_ksi_ps0=''
	if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
		builtin local t0='SECONDS*1000'
		[[ -n ${EPOCHREALTIME-} ]] && t0='${EPOCHREALTIME/[^0-9]/}/1000'
		_ksi_ps0='${_ksi_cmark}${_ksi_cmark:0:$((_ksi_running=_ksi_wait,_ksi_t0='"$t0"',0))}'
	fi
	# Two rows: the header's, which Tern draws (A with tern_header=1), and
	# the input row, whose first cells Tern paints with its frame at B.
	_ksi_ps1=$'\[\e[K\e]133;A;tern_header=1\a\r\]\n\[\e[K\]   \[\e]133;B\a\]'
	builtin local km
	_ksi_pc_text; _ksi_set_pc "$_ksi_r"
	_ksi_trap
	for km in emacs vi-insert vi-command; do
		builtin bind -m $km -x '"\e[0;9a": _ksi_accept'
		builtin bind -m $km -x '"\e[0;9d": _ksi_frame'
		builtin bind -m $km '"\e[0;9c": accept-line'
		builtin bind -m $km '"\e[0;9b": "\e[0;9c"'
		builtin bind -m $km '"\C-m": "\e[0;9a\e[0;9b"'
		builtin bind -m $km '"\C-j": "\e[0;9a\e[0;9b"'
		builtin bind -m $km '"\036": "\e[0;9d\e[0;9b"'
	done
}

# Starship wraps existing hooks with newlines; other installers use
# semicolons or separate array entries. Replace only recognized commands
# and evaluate the whole script once: deleting a statement can break an
# if/then/fi, and evaluating individual fragments loses control flow and
# exit status.
_ksi_theme_hook() {
	builtin local body
	case $1 in
		_ksi_*|*starship*|*oh-my-posh*|*oh_my_posh*|*_omp_*|*powerline*|__git_ps1|PS1=*|PS1+=*|\
		*theme_precmd*|*theme_prompt*|*prompt_theme*|*set_ps1|*build_ps1|*update_ps1) return 0 ;;
	esac
	[[ -n $1 ]] && builtin declare -F -- "$1" >/dev/null || return 1
	body=$(builtin declare -f -- "$1")
	[[ $body == *PS1=* || $body == *PS1+=* || $body == *'starship prompt'* || $body == *'oh-my-posh print'* ]]
}
_ksi_filter_prompt() {
	builtin local text="$1" i ch quote='' start=0 depth=0 part cmd
	_ksi_pc=''
	for (( i=0; i<=${#text}; i++ )); do
		ch=${text:i:1}
		if [[ $ch == \\ && $quote != "'" ]]; then (( i++ )); continue; fi
		if [[ -n $quote ]]; then [[ $ch == "$quote" ]] && quote=''; continue; fi
		case $ch in
			"'"|'"'|'`') quote=$ch; continue ;;
			'(') (( depth++ )); continue ;;
			')') (( depth > 0 )) && (( depth-- )); continue ;;
			';'|$'\n'|'') (( depth )) && continue ;;
			*) continue ;;
		esac
		part=${text:start:i-start}; start=$(( i+1 ))
		cmd=${part#"${part%%[![:space:]]*}"}
		case ${cmd%%[[:space:]]*} in
			then|else|do|if|elif|while|until|'{')
				cmd=${cmd#*[[:space:]]}; cmd=${cmd#"${cmd%%[![:space:]]*}"} ;;
		esac
		if _ksi_theme_hook "${cmd%%[[:space:]]*}"; then part=${part%"$cmd"}'_ksi_set_status "$?"'; fi
		_ksi_pc+="$part$ch"
	done
	_ksi_pc+=${text:start}
}
_ksi_set_status() { builtin return "$1"; }
_ksi_run_resume() {
	[[ -n ${_ksi_resume_file-} ]] || return 0
	builtin local rf="$_ksi_resume_file" line
	builtin unset _ksi_resume_file
	[[ -r $rf ]] || return 0
	builtin local -a argv
	argv=()
	while IFS= builtin read -r line || [[ -n $line ]]; do argv+=("$line"); done < "$rf"
	builtin command rm -f -- "$rf" 2>/dev/null
	(( ${#argv[@]} )) || return 0
	(( _ksi_cursor )) && _ksi_emit $'\e[2 q'
	_ksi_set_title "${argv[*]}"
	if (( _ksi_marks )); then _ksi_url "${argv[*]}"; _ksi_osc "133;C;cmdline_url=$_ksi_r"; fi
	builtin command "${argv[0]}" "${argv[@]:1}"
	_ksi_rc=$?
	(( _ksi_marks )) && _ksi_osc "133;D;$_ksi_rc"
}

_ksi_rc=0 _ksi_line=0 _ksi_trapped=0
_ksi_run_resume
if (( _ksi_bridge && _ksi_native_ok )) && [[ -t 0 && -t 1 && -z ${TMUX-}${STY-}${ZELLIJ-} ]] &&
	[[ -o emacs || -o vi ]]; then
	_ksi_native
else
	_ksi_install_raw
fi
# Tab opens Tern's native completion list: see tern-complete.bash.
# Not under Git Bash or Cygwin: their console layer drops the escape
# strings the popover answers in, so its pick would arrive as typed text;
# bash's own completion stays.
[[ ${TERN_COMPLETE-} != 1 || ! -r ${BASH_SOURCE[0]%/*}/tern-complete.bash ]] || (( ! _ksi_native_ok || _ksi_cygwin )) ||
	builtin source "${BASH_SOURCE[0]%/*}/tern-complete.bash"
builtin shopt $_ksi_aliases expand_aliases
(( _ksi_nounset )) && builtin set -u
builtin unset _ksi_aliases _ksi_nounset _ksi_native_ok
