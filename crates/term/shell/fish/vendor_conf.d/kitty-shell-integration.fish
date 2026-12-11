# Tern's fish shell integration: 3-opcode bridge (`tbr;`) + minimal OSC 133/7 fallback.
if set -q KITTY_FISH_XDG_DATA_DIR
	set --local integration_dir "$KITTY_FISH_XDG_DATA_DIR"
	set --erase KITTY_FISH_XDG_DATA_DIR
	if set -q XDG_DATA_DIRS
		set --local kept
		for dir in (string split : -- "$XDG_DATA_DIRS")
			test -n "$dir"; and test "$dir" != "$integration_dir"; and set --append kept "$dir"
		end
		if test (count $kept) -gt 0
			set --global --export XDG_DATA_DIRS (string join : -- $kept)
		else
			set --erase --global XDG_DATA_DIRS
		end
	end
end

set --global __ksi_env_keys (string split : -- "$TERN_PROMPT_ENV")
set --global __ksi_path_prepend (string split : -- "$TERN_PATH_PREPEND")
set --erase TERN_PROMPT_COLUMNS TERN_PROMPT_ENV TERN_PROMPT_FILE TERN_PATH_PREPEND TERN_RESUME_FILE

status is-interactive; or return 0
test -n "$KITTY_SHELL_INTEGRATION"; or return 0

function __ksi_printf
	printf $argv >/dev/tty 2>/dev/null; or printf $argv
end
function __ksi_url
	string replace -a '%2F' / -- (string escape --style=url -- "$argv[1]")
end
function __ksi_title
	test "$__ksi_title_on" = 1; or return 0
	__ksi_printf '\e]2;%s\a' (string replace -ra '[\x00-\x1F\x7F]' '' -- "$argv[1]")
end
function __ksi_report_cwd
	test "$__ksi_cwd_on" = 1; or return 0
	if test -n "$__ksi_wsl"
		if string match -qr -- '^/mnt/[a-zA-Z](/|$)' "$PWD"
			set --local rest (string sub -s 7 -- "$PWD")
			test -n "$rest"; or set rest /
			__ksi_printf '\e]7;file:///%s:%s\a' (string upper -- (string sub -s 6 -l 1 -- "$PWD")) (__ksi_url "$rest")
		else
			__ksi_printf '\e]7;file:////wsl.localhost/%s\a' (__ksi_url "$__ksi_wsl$PWD")
		end
	else
		__ksi_printf '\e]7;file://%s%s\a' $hostname (__ksi_url "$PWD")
	end
end
function __ksi_cwd_changed --on-variable PWD
	__ksi_report_cwd
end
function __ksi_jstr
	set --local s (string replace -a '\\' '\\\\' -- "$argv[1]")
	set s (string replace -a '"' '\"' -- "$s")
	set s (string replace -a \n '\n' -- "$s")
	set s (string replace -a \r '\r' -- "$s")
	set s (string replace -a \t '\t' -- "$s")
	set s (string replace -ra '[\x00-\x1F]' '' -- "$s")
	printf '"%s"' "$s"
end
function __ksi_unesc
	set --local s "$argv[1]"
	if not string match -q '*\\*' -- "$s"
		printf '%s' "$s"
		return 0
	end
	set --local out
	for tok in (string match -ra '\\\\.|[^\\\\]+' -- "$s")
		switch "$tok"
			case '\\\\'; set --append out '\\'
			case '\n'; set --append out \n
			case '\r'; set --append out \r
			case '\t'; set --append out \t
			case '*'; set --append out "$tok"
		end
	end
	string join '' -- $out
end
function __ksi_install_raw
	if not functions -q __ksi_original_prompt; and functions -q fish_prompt
		functions -c fish_prompt __ksi_original_prompt
		function fish_prompt
			test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;A\a'
			__ksi_report_cwd; __ksi_title "$PWD"
			test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[5 q'
			__ksi_original_prompt
			test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;B\a'
		end
	end
	function __ksi_preexec --on-event fish_preexec
		test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- "$argv[1]")
		__ksi_title "$argv[1]"
		test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[2 q'
	end
	function __ksi_postexec --on-event fish_postexec
		set --local code $status
		test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;D;%s\a' $code
	end
end
function __ksi_bridge_ready
	set --local rc $argv[1]; set --local dur $argv[2]; set --local ps $argv[3..-1]
	__ksi_report_cwd; __ksi_title "$PWD"
	test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[5 q'
	set --local jps (string join ',' -- $ps)
	set --local jenv
	for k in $__ksi_env_keys
		test -n "$k"; and set -q $k; or continue
		set --append jenv (printf '%s:%s' (__ksi_jstr "$k") (__ksi_jstr (string join : -- $$k)))
	end
	set --local apairs
	for line in (alias)
		if set --local m (string match -r -- "^alias ([^ ]+) (?:'(.*)'|(.*))\$" "$line")
			set --local body "$m[3]"
			test -z "$body"; and set body "$m[4]"
			set body (string replace -a "\\'" "'" -- "$body")
			set --append apairs (printf '%s:%s' (__ksi_jstr "$m[2]") (__ksi_jstr "$body"))
		end
	end
	set --local aj '{'(string join ',' -- $apairs)'}'
	set --local wpairs
	for fn in (functions --names)
		string match -q '_*' -- "$fn"; and continue
		set --local src (functions --details "$fn")
		switch "$src"
			case stdin - "$__fish_config_dir/*" "$HOME/*"
			case '*'; continue
		end
		set --local lines (functions --no-details "$fn" | string match -rv '^\s*(#|$|function |end$)')
		test (count $lines) -eq 1; or continue
		set --local body (string trim -- "$lines[1]")
		set --append wpairs (printf '%s:%s' (__ksi_jstr "$fn") (__ksi_jstr "$body"))
	end
	set --local wj '{'(string join ',' -- $wpairs)'}'
	set --local extra ''
	if test "$aj" != "$__ksi_prev_a"
		set extra "$extra,\"aliases\":$aj"; set --global __ksi_prev_a "$aj"
	end
	if test "$wj" != "$__ksi_prev_w"
		set extra "$extra,\"wrappers\":$wj"; set --global __ksi_prev_w "$wj"
	end
	set --local jobs (count (jobs -p))
	set --local a_mark ''
	test "$__ksi_marks_on" = 1; and set a_mark (printf '\e]133;A\a')
	command stty -echo icrnl </dev/tty 2>/dev/null
	__ksi_printf '%s\e_tbr;r;{"v":1,"shell":"fish","cwd":%s,"status":%s,"pipestatus":[%s],"duration_ms":%s,"jobs":%s,"uid":%s,"env":{%s}%s}\e\\' \
		"$a_mark" (__ksi_jstr "$PWD") "$rc" "$jps" "$dur" "$jobs" "$__ksi_uid" (string join ',' -- $jenv) "$extra"
end
function __ksi_bridge_complete
	set --local id "$argv[1]"; set --local cur "$argv[2]"; set --local line (__ksi_unesc "$argv[3]")
	set --local pref (string sub -l "$cur" -- "$line")
	set --local items; set --local more false; set --local n 0
	for rec in (complete -C "$pref" 2>/dev/null)
		if test $n -ge 200; set more true; break; end
		set --local parts (string split --max 1 \t -- "$rec")
		if test (count $parts) -ge 2 -a -n "$parts[2]"
			set --append items (printf '{"w":%s,"d":%s}' (__ksi_jstr "$parts[1]") (__ksi_jstr "$parts[2]"))
		else
			set --append items (printf '{"w":%s}' (__ksi_jstr "$parts[1]"))
		end
		set n (math $n + 1)
	end
	__ksi_printf '\e_tbr;c;{"id":%s,"items":[%s],"more":%s}\e\\' "$id" (string join ',' -- $items) "$more"
end
function __ksi_bridge
	set --local rc 0; set --local dur 0; set --local ps
	set --global __ksi_prev_a ''; set --global __ksi_prev_w ''
	set --global __ksi_uid (command id -u 2>/dev/null; or echo 0)
	while true
		__ksi_bridge_ready "$rc" "$dur" $ps
		set --local flags ''; set --local hist ''; set --local cmd ''
		while true
			command stty -echo icrnl </dev/tty 2>/dev/null
			set --local line (command sh -c 'IFS= read -r x && printf "%s" "$x"')
			set --local rstat $status
			if test $rstat -ne 0
				test $rstat -eq 130; and continue
				command stty echo </dev/tty 2>/dev/null
				exit $rc
			end
			set line (string replace -r '\r$' '' -- "$line")
			if test "$line" = (printf '\x1eE')
				command stty echo </dev/tty 2>/dev/null
				__ksi_install_raw
				return 0
			else if string match -q (printf '\x1eC\t*') -- "$line"
				set --local parts (string split --max 3 \t -- "$line")
				__ksi_bridge_complete "$parts[2]" "$parts[3]" "$parts[4]"
				continue
			else if string match -q (printf '\x1eR\t*') -- "$line"
				set --local parts (string split --max 3 \t -- "$line")
				set flags "$parts[2]"
				set hist (__ksi_unesc "$parts[3]")
				set cmd (__ksi_unesc "$parts[4]")
			else
				set flags ''; set hist "$line"; set cmd "$line"
			end
			break
		end
		command stty echo </dev/tty 2>/dev/null
		if not string match -q '*h*' -- "$flags"; and test -n "$hist"
			builtin history append -- "$hist" 2>/dev/null
		end
		test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[2 q'
		__ksi_title "$hist"
		test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- "$hist")
		eval "$cmd"
		set --local rcp $status $pipestatus
		set rc $rcp[1]; set ps $rcp[2..-1]
		set dur (test -n "$CMD_DURATION"; and echo $CMD_DURATION; or echo 0)
		test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;D;%s\a' "$rc"
	end
end
function __ksi_setup --on-event fish_prompt
	functions --erase __ksi_setup
	set --global __ksi_marks_on 1; set --global __ksi_cwd_on 1
	set --global __ksi_title_on 1; set --global __ksi_cursor_on 1
	set --global __ksi_bridge_on 1; set --global __ksi_wsl ''
	for flag in (string split ' ' -- "$KITTY_SHELL_INTEGRATION")
		switch $flag
			case no-prompt-mark; set --global __ksi_marks_on 0
			case no-cwd; set --global __ksi_cwd_on 0
			case no-title; set --global __ksi_title_on 0
			case no-cursor; set --global __ksi_cursor_on 0
			case no-bridge; set --global __ksi_bridge_on 0
			case wsl; set --global __ksi_wsl "$WSL_DISTRO_NAME"
		end
	end
	set --erase KITTY_SHELL_INTEGRATION
	set --local first
	for dir in $__ksi_path_prepend
		test -n "$dir"; and not contains -- "$dir" $first; and set --append first "$dir"
	end
	set --erase __ksi_path_prepend
	if test (count $first) -gt 0
		set --local rest
		for dir in $PATH
			contains -- "$dir" $first; or set --append rest "$dir"
		end
		set --global --export PATH $first $rest
	end
	if test "$__ksi_bridge_on" = 1; and isatty stdin; and isatty stdout; and test -z "$TMUX$STY$ZELLIJ"
		__ksi_bridge
	else
		__ksi_install_raw
	end
end
