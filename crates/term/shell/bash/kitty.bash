# Tern's bash shell integration: 3-opcode bridge (`tbr;`) + minimal OSC 133/7 fallback.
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
_ksi_unesc() {
	builtin local s="$1" out='' i=0 n=${#1} c
	[[ $s == *\\* ]] || { _ksi_r=$s; return 0; }
	while (( i < n )); do
		c=${s:i:1}
		if [[ $c == '\' ]] && (( i + 1 < n )); then
			(( i++ ))
			case ${s:i:1} in
				'\') out+='\' ;; n) out+=$'\n' ;; r) out+=$'\r' ;; t) out+=$'\t' ;;
				*) out+="\\${s:i:1}" ;;
			esac
		else out+=$c; fi
		(( i++ ))
	done
	_ksi_r=$out
}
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
	else PROMPT_COMMAND="${PROMPT_COMMAND%;}; _ksi_raw_prompt"; fi
	builtin trap '_ksi_raw_preexec' DEBUG
}
_ksi_bridge_ready() {
	_ksi_report_cwd; _ksi_set_title "$PWD"
	(( _ksi_cursor )) && _ksi_emit $'\e[5 q'
	builtin local jcwd jenv='' jps='' sep='' k v aj='{' wj='{' fn_list extra='' jobs=0 amark=''
	(( _ksi_marks )) && amark=$'\e]133;A\a'
	_ksi_jstr "$PWD"; jcwd=$_ksi_r
	for v in "${_ksi_ps[@]:1}"; do jps+="$sep$v"; sep=','; done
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
	builtin command stty -echo icrnl </dev/tty 2>/dev/null
	_ksi_emit "$amark"$'\e_tbr;r;{"v":1,"shell":"bash","cwd":'"$jcwd"',"status":'"$_ksi_rc"',"pipestatus":['"$jps"'],"duration_ms":'"$_ksi_dur"',"jobs":'"$jobs"',"uid":'"${EUID:-0}"',"env":{'"$jenv"'}'"$extra"'}'$'\e\\'
}
_ksi_bridge_complete() {
	builtin local id="$1" cur="$2"; _ksi_unesc "$3"
	builtin local pref="${_ksi_r:0:cur}" items='' sep='' more='false' m w
	builtin local -i n=0
	if [[ $pref != *' '* ]]; then
		while IFS= builtin read -r m; do
			[[ -n $m ]] || continue
			(( n >= 200 )) && { more='true'; break; }
			_ksi_jstr "$m"; items+="$sep{\"w\":$_ksi_r,\"k\":\"command\"}"; sep=','; (( n++ ))
		done <<< "$(\builtin compgen -a -b -c -k -- "$pref" 2>/dev/null | LC_ALL=C \builtin command sort -u)"
	else
		w=${pref##* }
		if [[ $w == \$* ]]; then
			while IFS= builtin read -r m; do
				[[ -n $m ]] || continue
				(( n >= 200 )) && { more='true'; break; }
				_ksi_jstr "\$$m"; items+="$sep{\"w\":$_ksi_r,\"k\":\"var\"}"; sep=','; (( n++ ))
			done <<< "$(\builtin compgen -v -- "${w#\$}" 2>/dev/null)"
		else
			while IFS= builtin read -r m; do
				[[ -n $m ]] || continue
				(( n >= 200 )) && { more='true'; break; }
				_ksi_jstr "$m"
				if [[ -d $m ]]; then items+="$sep{\"w\":$_ksi_r,\"k\":\"dir\",\"s\":\"/\"}"; else items+="$sep{\"w\":$_ksi_r,\"k\":\"file\"}"; fi
				sep=','; (( n++ ))
			done <<< "$(\builtin compgen -f -- "$w" 2>/dev/null)"
		fi
	fi
	_ksi_emit $'\e_tbr;c;{"id":'"$id"',"items":['"$items"'],"more":'"$more"'}'$'\e\\'
}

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

_ksi_rc=0
_ksi_run_resume
if (( _ksi_bridge )) && [[ -t 0 && -t 1 && -z ${TMUX-}${STY-}${ZELLIJ-} ]]; then
	_ksi_dur=0 _ksi_ps=("$_ksi_rc") _ksi_prev_a='' _ksi_prev_w='' _ksi_prev_fn=$'\x01'
	builtin shopt $_ksi_aliases expand_aliases
	while true; do
		_ksi_bridge_ready
		while true; do
			_ksi_int=0
			builtin command stty -echo icrnl </dev/tty 2>/dev/null
			builtin trap '_ksi_int=1' INT
			if ! IFS= builtin read -r _ksi_line; then
				builtin trap - INT
				(( _ksi_int )) && continue
				builtin command stty echo </dev/tty 2>/dev/null
				builtin exit "$_ksi_rc"
			fi
			builtin trap - INT
			_ksi_line=${_ksi_line%$'\r'}
			if [[ $_ksi_line == $'\x1e'E ]]; then
				builtin command stty echo </dev/tty 2>/dev/null
				_ksi_install_raw
				(( _ksi_nounset )) && builtin set -u
				builtin unset _ksi_aliases _ksi_nounset
				break 2
			elif [[ $_ksi_line == $'\x1e'C$'\t'* ]]; then
				_ksi_rest=${_ksi_line#$'\x1e'C$'\t'}
				_ksi_f1=${_ksi_rest%%$'\t'*}; _ksi_rest=${_ksi_rest#*$'\t'}
				_ksi_f2=${_ksi_rest%%$'\t'*}; _ksi_f3=${_ksi_rest#*$'\t'}
				_ksi_bridge_complete "$_ksi_f1" "$_ksi_f2" "$_ksi_f3"
				continue
			elif [[ $_ksi_line == $'\x1e'R$'\t'* ]]; then
				_ksi_rest=${_ksi_line#$'\x1e'R$'\t'}
				_ksi_f1=${_ksi_rest%%$'\t'*}; _ksi_rest=${_ksi_rest#*$'\t'}
				_ksi_f2=${_ksi_rest%%$'\t'*}; _ksi_f3=${_ksi_rest#*$'\t'}
				_ksi_unesc "$_ksi_f2"; _ksi_hist=$_ksi_r
				_ksi_unesc "$_ksi_f3"; _ksi_exec=$_ksi_r
			else
				_ksi_f1=''; _ksi_hist=$_ksi_line; _ksi_exec=$_ksi_line
			fi
			break
		done
		builtin command stty echo </dev/tty 2>/dev/null
		[[ $_ksi_f1 != *h* && -n $_ksi_hist ]] && builtin history -s -- "$_ksi_hist"
		(( _ksi_cursor )) && _ksi_emit $'\e[2 q'
		_ksi_set_title "$_ksi_hist"
		if (( _ksi_marks )); then _ksi_url "$_ksi_hist"; _ksi_osc "133;C;cmdline_url=$_ksi_r"; fi
		_ksi_now_ms; _ksi_t0=$_ksi_r
		(( _ksi_nounset )) && builtin set -u
		if [[ $_ksi_f1 == *a* ]]; then
			_ksi_sa=-u; builtin shopt -q expand_aliases && _ksi_sa=-s
			builtin shopt -u expand_aliases
			builtin eval "$_ksi_exec"
			_ksi_ps=("$?" "${PIPESTATUS[@]}")
			builtin shopt $_ksi_sa expand_aliases
		else
			builtin eval "$_ksi_exec"
			_ksi_ps=("$?" "${PIPESTATUS[@]}")
		fi
		[[ $- == *u* ]] && { _ksi_nounset=1; builtin set +u; } || _ksi_nounset=0
		_ksi_rc=${_ksi_ps[0]}
		_ksi_now_ms; _ksi_dur=$(( _ksi_r - _ksi_t0 )); (( _ksi_dur < 0 )) && _ksi_dur=0
		(( _ksi_marks )) && _ksi_osc "133;D;$_ksi_rc"
		for _ksi_pc in "${PROMPT_COMMAND[@]}"; do
			[[ -n $_ksi_pc && $_ksi_pc != *_ksi_* ]] && builtin eval "$_ksi_pc"
		done
	done
else
	_ksi_install_raw
	builtin shopt $_ksi_aliases expand_aliases
	(( _ksi_nounset )) && builtin set -u
	builtin unset _ksi_aliases _ksi_nounset
fi
