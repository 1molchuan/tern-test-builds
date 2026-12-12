# Tern's fish shell integration: OSC 133/7 marks, and the native prompt (`tbr;`)
# drawn by Tern around fish's own line editor.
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
# Tern can hold typeahead while the startup files load; the editor must
# wait for the real ready report before sending anything to this shell.
if isatty stdin; and isatty stdout; and test -z "$TMUX$STY$ZELLIJ"
	and not contains -- no-bridge (string split ' ' -- "$KITTY_SHELL_INTEGRATION")
	and string match -qr '^([4-9]|\d\d)\.' -- "$version"
	printf '\e_tbr;s;fish\e\\'
end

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
# Tern runs things (Ask) in this directory: under WSL, its Windows path.
function __ksi_native_cwd
	if test -z "$__ksi_wsl"
		echo $PWD
	else if string match -qr -- '^/mnt/[a-zA-Z](/|$)' "$PWD"
		set --local rest (string sub -s 7 -- "$PWD")
		test -n "$rest"; or set rest /
		echo (string upper -- (string sub -s 6 -l 1 -- "$PWD")):$rest
	else
		echo "//wsl.localhost/$__ksi_wsl$PWD"
	end
end
function __ksi_cwd_changed --on-variable PWD
	__ksi_report_cwd
end
function __ksi_jstr
	# One list item per line, so that a line break becomes `\n`.
	set --local s (string split \n -- "$argv[1]")
	set s (string replace -a '\\' '\\\\' -- $s)
	set s (string replace -a '"' '\"' -- $s)
	set s (string replace -a \r '\r' -- $s)
	set s (string replace -a \t '\t' -- $s)
	set s (string replace -ra '[\x00-\x1F]' '' -- $s)
	printf '"%s"' (string join '\n' -- $s)
end
function __ksi_unesc
	# Literal backslashes are doubled. Keep embedded and trailing newlines
	# in one argument across command substitution.
	builtin printf '%b' "$argv[1]" | string collect -N
end
# Fish writes OSC 133 marks itself unless its `mark-prompt` feature is off
# (Tern starts it with `no-mark-prompt`); then they come from here. The
# prompt's marks go into its text, where fish draws it.
function __ksi_install_raw
	set --local marks 0
	test "$__ksi_marks_on" = 1 -a "$__ksi_own_marks" = 1; and set marks 1
	set --global __ksi_raw_marks $marks
	if not functions -q __ksi_original_prompt; and functions -q fish_prompt
		functions -c fish_prompt __ksi_original_prompt
		function fish_prompt
			__ksi_report_cwd; __ksi_title "$PWD"
			test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[5 q'
			test "$__ksi_raw_marks" = 1; and printf '\e]133;A\a'
			__ksi_original_prompt
			test "$__ksi_raw_marks" = 1; and printf '\e]133;B\a'
		end
	end
	function __ksi_preexec --on-event fish_preexec
		test "$__ksi_raw_marks" = 1; and __ksi_printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- "$argv[1]")
		__ksi_title "$argv[1]"
		test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[2 q'
	end
	function __ksi_postexec --on-event fish_postexec
		set --local code $status
		test "$__ksi_raw_marks" = 1; and __ksi_printf '\e]133;D;%s\a' $code
	end
end
function __ksi_report
	__ksi_report_cwd; __ksi_title "$PWD"
	test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[5 q'
	set --local jps (string join ',' -- $__ksi_ps)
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
	__ksi_printf '\e_tbr;r;{"v":2,"shell":"fish","cwd":%s,"status":%s,"pipestatus":[%s],"duration_ms":%s,"jobs":%s,"uid":%s,"env":{%s}%s}\e\\' \
		(__ksi_jstr (__ksi_native_cwd)) "$__ksi_rc" "$jps" "$__ksi_dur" "$jobs" "$__ksi_uid" "$(string join ',' -- $jenv)" "$extra"
end

# The native prompt: fish's own line editor edits every line, with the
# user's key bindings and plugins. Tern draws the prompt's header above the
# input row (`tbr;r` before the prompt, `OSC 133;A` where it starts), and
# answers each accepted line with how to run it (`tbr;x`). Marks as in raw
# mode, but regardless of `no-prompt-mark`: they are the protocol.
function __ksi_line_prompt
	# Repaints run the prompt again; the report belongs to a new prompt.
	if set -q __ksi_new
		set --erase __ksi_new
		__ksi_report
		# Keys typed while Tern answered the last line, Enter included.
		set -q __ksi_ahead; and __ksi_drain
	end
	# Two rows: the header's, which Tern draws (A with tern_header=1), and
	# the input row, whose first cells Tern paints at B. These marks are
	# the protocol: with fish's own (feature mark-prompt) too.
	printf '\e[K\e]133;A;tern_header=1;click_events=1\a\n\e[K   \e]133;B\a'
	# A typeahead line's request (__ksi_drain), once the input row is
	# there: Tern answers only lines accepted at the prompt.
	if set -q __ksi_later
		printf '%s' $__ksi_later
		set --erase __ksi_later
	end
end
# The input row's frame replaces the prompt and the theme drawing it. A
# theme defining fish_prompt again (or loading late) is set aside too.
function __ksi_ours
	string match -q '*__ksi_native*' -- (functions $argv[1] | string collect)
end
function __ksi_quiet_themes
	__ksi_ours fish_prompt; and return
	for name in fish_prompt fish_right_prompt fish_mode_prompt
		functions -q $name; or continue
		__ksi_ours $name; and continue
		functions --erase __ksi_user_$name
		functions --copy $name __ksi_user_$name
	end
	function fish_prompt --description __ksi_native
		__ksi_line_prompt
	end
	function fish_right_prompt --description __ksi_native
	end
	function fish_mode_prompt --description __ksi_native
	end
end
function __ksi_line_bind
	for mode in default insert
		bind --mode $mode enter __ksi_accept
		bind --mode $mode ctrl-^ __ksi_frame
	end
	# A frame's body, typed into an empty line in a mode of its own.
	bind --mode __ksi_frame '' self-insert
	bind --mode __ksi_frame enter __ksi_frame_end
	bind --mode __ksi_frame ctrl-j __ksi_frame_end
end
# A new prompt: the report goes before it, a theme and reloaded key
# bindings give way, and keys typed while Tern answered come back.
function __ksi_line_prompt_event --on-event fish_prompt
	test "$__ksi_line" = 1; or return
	set --global __ksi_new 1
	__ksi_quiet_themes
	# Reloaded key bindings (fish_vi_key_bindings) drop ours.
	string match -q '*__ksi_accept*' -- (bind enter); or __ksi_line_bind
end
function __ksi_line_preexec --on-event fish_preexec
	test "$__ksi_line" = 1; or return
	set --local cmd "$argv[1]"
	if set -q __ksi_hist
		set cmd "$__ksi_hist"
		# fish keeps a line fish_should_add_to_history refused for the
		# session: drop the rewrite. __ksi_hist stays until postexec.
		builtin history delete --exact --case-sensitive -- "$argv[1]" 2>/dev/null
		__ksi_should_add "$cmd"; and builtin history append -- "$cmd"
	end
	test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[2 q'
	# One character can occupy 12 URL bytes. Keep OSC below 256 KiB.
	if test (string length -- "$cmd") -gt 20000
		test "$__ksi_own_marks" = 1; and __ksi_printf '\e]133;C\a'
	else
		__ksi_title "$cmd"
		test "$__ksi_own_marks" = 1; and __ksi_printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- "$cmd")
	end
end
# The first postexec handler: the command's end before what others print.
function __ksi_line_postexec --on-event fish_postexec
	set --local rcp $status $pipestatus
	test "$__ksi_line" = 1; or return
	set --erase __ksi_hist
	set --global __ksi_rc $rcp[1]
	set --global __ksi_ps $rcp[2..-1]
	set --global __ksi_dur (string match -r '^\d+$' -- "$CMD_DURATION"; or echo 0)
	test "$__ksi_own_marks" = 1; and __ksi_printf '\e]133;D;%s\a' $__ksi_rc
end
# History keeps what was typed, not the command Tern rewrote it to.
function __ksi_should_add
	if functions -q __ksi_user_should_add
		__ksi_user_should_add $argv
	else
		not string match -q ' *' -- "$argv[1]"
	end
end
function __ksi_set_should_add
	functions --erase __ksi_user_should_add
	functions -q fish_should_add_to_history; and functions --copy fish_should_add_to_history __ksi_user_should_add
	function fish_should_add_to_history
		not set -q __ksi_hist; and __ksi_should_add $argv
	end
end
# Keys typed before an answer, as text with Enter as CR: escape sequences
# go, Backspace takes the key before it.
function __ksi_typed
	# No LF is left after the first step: `string collect` drops only the
	# one `string replace` adds.
	set --local t (string replace -a \n \r -- "$argv[1]" | string collect)
	set t (string replace -ra '\e(\[[0-?]*[ -/]*[@-~]|O.|.)' '' -- "$t" | string collect)
	while string match -qr '[^\r\x08\x7f][\x08\x7f]' -- "$t"
		set t (string replace -r '[^\r\x08\x7f][\x08\x7f]' '' -- "$t" | string collect)
	end
	string replace -ra '[\x00-\x0c\x0e-\x1f\x7f]' '' -- "$t" | string collect
end
# Hands the typeahead back to the editor in order: the text up to its first
# Enter goes into the line, and that Enter accepts it; the rest waits for
# the next prompt. A prompt cannot read the answer itself (fish may still
# await a terminal query reply): it arrives as keys, see __ksi_frame.
function __ksi_drain
	set --local parts (string split --max 1 \r -- "$__ksi_ahead")
	set --erase __ksi_ahead
	commandline --insert -- "$parts[1]"
	set -q parts[2]; or return
	test -n "$parts[2]"; and set --global __ksi_ahead "$parts[2]"
	set --local line (commandline | string collect)
	if __ksi_continues "$line"
		commandline --insert -- \n
		set -q __ksi_ahead; and __ksi_drain
	else if string match -qr '\S' -- "$line"
		set --local req (__ksi_request "$line" | string collect)
		and set --global __ksi_later $req
		and set --global __ksi_waiting "$line"
	end
end
# Whether fish goes on to another line after `line` instead of running
# it: an incomplete line, or one ending in an unescaped backslash (valid as
# it stands, so --is-valid passes it).
function __ksi_continues
	commandline --is-valid
	test $status -eq 2; or string match -qr '(^|[^\\\\])(\\\\\\\\)*\\\\$' -- "$argv[1]"
end
# Asks Tern how to run `line`; fails when the request is longer than the
# screen takes in one APC string (parser.rs MAX_ESCAPE_CODE_LENGTH), as it
# would never be answered: the line then runs as typed.
function __ksi_request
	set --local req (__ksi_jstr "$argv[1]")
	if test (string length -- "$req") -gt 65000; and test (printf %s "$req" | command wc -c) -gt 262000
		return 1
	end
	printf '\e_tbr;x;{"line":%s}\e\\' "$req"
end
# Applies answer frame $argv[2] (without RS and end of line) to the line
# $argv[1] that was sent; fails when it does not answer that very line (a
# request program output forged).
function __ksi_apply
	set --local parts (string split --max 3 \t -- "$argv[2]")
	if test "$parts[1]" = L -a (count $parts) -eq 2
		set --local kept (__ksi_unesc "$parts[2]")
		test -z "$kept" -o "$kept" = "$argv[1]"; or return 1
		commandline --replace -- "$kept"
		set -q __ksi_ahead; and __ksi_drain
		return 0
	end
	test "$parts[1]" = R -a (count $parts) -eq 4; or return 1
	test (__ksi_unesc "$parts[3]") = "$argv[1]"; or return 1
	# Flag `a` (no aliases) needs nothing: fish's aliases are functions.
	set --local exec (__ksi_unesc "$parts[4]")
	if test "$exec" != "$argv[1]"
		set --global __ksi_hist "$argv[1]"
		commandline --replace -- "$exec"
	end
	commandline -f execute
end
# Enter: what was typed goes to history and the title; Tern may run it
# rewritten (agents as chats, lenses, ssh), or take a `?` question.
function __ksi_accept
	set --erase __ksi_waiting
	set --local line (commandline | string collect)
	# A `read` at a command (a password too), a pager selection, a line
	# fish continues (it asks once the whole line is in) or a blank one: as
	# usual.
	if test "$__ksi_line" != 1; or status is-interactive-read; or commandline --paging-mode
		or __ksi_continues "$line"; or not string match -qr '\S' -- "$line"
		commandline -f execute
		return
	end
	set --local req (__ksi_request "$line" | string collect)
	if test $pipestatus[1] -ne 0
		commandline -f execute
		return
	end
	# The answer frame, read through fish's own input. Keys typed before it
	# go to the next lines. Only a whole frame (up to its end of line) for
	# this very line counts: a frame cut short, or answering a request that
	# program output forged, does not. Fish's read has no timeout: ctrl-c
	# stops waiting and cancels the line, as it does at the prompt (a late
	# answer then reaches __ksi_frame, which drops it).
	__ksi_printf '%s' $req
	set --local in ''; set --local ahead ''; set --local framed 0; set --local c
	# Ctrl+C as a key, not SIGINT: an interrupted read would first take the
	# next key, then fish would drop this function and the line with it.
	# Echo off throughout, or keys typed meanwhile could show.
	set --local tty (command stty -g 2>/dev/null)
	command stty -isig -echo 2>/dev/null
	while read -z -n 1 c
		if test "$c" = \x1e
			set framed 1; set in ''
		else if test $framed = 0
			# Ctrl+C arrives as a key: stop waiting.
			test "$c" = \x03; and break
			set ahead "$ahead$c"
		else if string match -qr '^[\r\n]$' -- "$c"
			set framed 0
			test -n "$ahead"; and set --global __ksi_ahead "$__ksi_ahead"(__ksi_typed "$ahead")
			set ahead ''
			test -n "$__ksi_ahead"; or set --erase __ksi_ahead
			if __ksi_apply "$line" "$in"
				command stty $tty 2>/dev/null
				return
			end
		else
			set in "$in$c"
		end
	end
	command stty $tty 2>/dev/null
	set --erase __ksi_ahead
	commandline -f cancel-commandline
end
# Tern's frames reach the editor as keys after RS: leaving the native
# prompt, or the answer to a line the typeahead accepted (__ksi_drain). The
# frame's body goes through fish's own input (fish may hold it already, so
# `read` could not get it): typed into an empty line until its end of line.
function __ksi_frame
	set --global __ksi_saved (commandline | string collect)
	set --global __ksi_saved_mode $fish_bind_mode
	commandline --replace ''
	set --global fish_bind_mode __ksi_frame
end
function __ksi_frame_end
	set --local in (commandline | string collect)
	set --global fish_bind_mode $__ksi_saved_mode
	commandline --replace -- "$__ksi_saved"
	set --erase __ksi_saved __ksi_saved_mode
	if test "$in" = E
		__ksi_leave
	else if set -q __ksi_waiting; and test "$__ksi_waiting" = (commandline | string collect)
		__ksi_apply "$__ksi_waiting" "$in"; and set --erase __ksi_waiting
	end
	commandline -f repaint
end
# Back to the shell's own prompt, as with the native prompt off.
function __ksi_leave
	test "$__ksi_line" = 1; or return
	set --global __ksi_line 0
	__ksi_printf '\e_tbr;q\e\\'
	for mode in default insert
		bind --mode $mode --erase enter ctrl-^
	end
	for key in '' enter ctrl-j
		bind --mode __ksi_frame --erase $key
	end
	for name in fish_prompt fish_right_prompt fish_mode_prompt fish_should_add_to_history
		functions --erase $name
	end
	for name in fish_prompt fish_right_prompt fish_mode_prompt
		functions -q __ksi_user_$name; and functions --copy __ksi_user_$name $name
		functions --erase __ksi_user_$name
	end
	functions -q __ksi_user_should_add; and functions --copy __ksi_user_should_add fish_should_add_to_history
	functions --erase __ksi_user_should_add
	set --erase __ksi_hist __ksi_ahead __ksi_new __ksi_waiting __ksi_later
	__ksi_install_raw
	commandline -f repaint
end
function __ksi_native
	set --global __ksi_line 1
	set --global __ksi_rc 0; set --global __ksi_dur 0; set --global __ksi_ps
	set --global __ksi_prev_a ''; set --global __ksi_prev_w ''
	set --global __ksi_uid (command id -u 2>/dev/null; or echo 0)
	__ksi_quiet_themes
	__ksi_set_should_add
	__ksi_line_bind
	# This is the first prompt's event: report before it.
	set --global __ksi_new 1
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
	set --global __ksi_own_marks 1
	status test-feature mark-prompt 2>/dev/null; and set __ksi_own_marks 0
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
	# The native prompt needs fish 4's key names and `history append`.
	if test "$__ksi_bridge_on" = 1; and isatty stdin; and isatty stdout; and test -z "$TMUX$STY$ZELLIJ"
		and string match -qr '^([4-9]|\d\d)\.' -- "$version"
		__ksi_native
	else
		__ksi_install_raw
	end
end
# Tab opens Tern's native completion list: see ../tern-complete.fish.
test "$TERN_COMPLETE" = 1; and source (status dirname)/../tern-complete.fish
