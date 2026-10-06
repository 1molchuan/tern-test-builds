# Tern's native prompt for fish. Sourced by the fish integration when the
# terminal asks for a preset style (`native-prompt=<style>`, any but
# `imported`), with TERN_PROMPT_COLUMNS and TERN_PROMPT_ENV as arguments.
#
# Tern computes and draws the whole prompt; fish reports only what the shell
# alone knows. Before each prompt is drawn, fish writes to the terminal
#
#   ESC _ npp;s;<json> ESC \   OSC 133;A
#
# `<json>` is the shell state (stencil-term's `ShellState`):
#
#   {"status":1,"pipestatus":[1,0],"duration_ms":2300,"jobs":1,"uid":501,
#    "env":{"HOME":"/Users/can","PATH":"…"}}
#
# `pipestatus` only for a pipeline of 2+ commands, `duration_ms` only when a
# command line ran since the previous prompt, `env` the TERN_PROMPT_ENV
# variables that are set. The mark puts the bar above the prompt's row. The
# prompt fish draws is TERN_PROMPT_COLUMNS blank columns, over which Tern
# draws the prompt character and the frame, then OSC 133;B. No blank line,
# no right prompt, no mode prompt. The state is not part of the prompt:
# fish's redraws don't resend it, and fish measures the prompt as the blank
# columns it is.
#
# Every redraw of the prompt marks its row with OSC 133;A, so the bar
# follows it: fish 4 writes that mark itself, and for fish 3 (or fish 4
# without its mark-prompt feature) the prompt carries it.
#
# The takeover: fish_prompt, fish_right_prompt and fish_mode_prompt are ours
# from here on and claimed again at every prompt, before fish runs them, so a
# prompt the user's configuration (config.fish, conf.d, starship, tide,
# oh-my-fish) defines later never draws.
#
# No forks per prompt: everything comes from fish's own variables and
# builtins.

# The prompt: the blank columns, the marks fish doesn't write itself. fish
# 4.1 and later write OSC 133;A unless the mark-prompt feature is off, 4.0
# always (`test-feature` doesn't know the feature there), fish 3 never; none
# writes OSC 133;B.
set --global __npp_line (string repeat -n $argv[1] ' ')
set --global __npp_line "$__npp_line"\e']133;B'\a
status test-feature mark-prompt 2>/dev/null
or begin
	test $status = 2; and not string match -qr '^[0-3]\.' -- $version
end
or set __npp_line \e']133;A'\a"$__npp_line"

# The variables to report, by name: TERN_PROMPT_ENV, colon-separated.
set --global __npp_env_keys (string match -r '^[A-Za-z_][A-Za-z0-9_]*$' -- (string split : -- "$argv[2]"))

# The effective uid, which stays for the session.
set --global __npp_uid "$EUID"
string match -qr '^[0-9]+$' -- "$__npp_uid"; or set __npp_uid (command id -u 2>/dev/null)
string match -qr '^[0-9]+$' -- "$__npp_uid"; or set __npp_uid

# Quotes each argument as a JSON string, one per line: `"` and `\` escaped,
# control characters as `\n`, `\t`, `\r` or `\u00XX`, and bytes that are not
# UTF-8 (fish holds them as U+F600…U+F6FF) as U+FFFD, since the terminal
# drops a message that is not valid UTF-8.
function __npp_q --description "Quotes its arguments as JSON strings"
	for s in $argv
		if string match -qr '["\\\\\x01-\x1f\x{F600}-\x{F6FF}]' -- $s
			set s (string replace -ra '(["\\\\])' '\\\\$1' -- $s | string collect)
			if string match -qr '[\x01-\x1f]' -- $s
				set s (string replace -a \n '\\n' -- $s | string collect)
				set s (string replace -a \t '\\t' -- $s)
				set s (string replace -a \r '\\r' -- $s)
				for c in (string match -ar '[\x01-\x1f]' -- $s)
					set s (string replace -a -- $c (printf '\\\\u%04x' "'$c") $s)
				end
			end
			set s (string replace -ra '[\x{F600}-\x{F6FF}]' '\\\\ufffd' -- $s)
		end
		printf '"%s"\n' $s
	end
end

# The shell state's JSON.
function __npp_state --description "The native prompt's shell state"
	set --local f "\"status\":$__npp_status"
	set -q __npp_pipestatus[2]; and set --append f "\"pipestatus\":["(string join , -- $__npp_pipestatus)"]"
	set -q __npp_duration[1]; and set --append f "\"duration_ms\":$__npp_duration"
	set --append f "\"jobs\":"(count (jobs -p 2>/dev/null))
	set -q __npp_uid[1]; and set --append f "\"uid\":$__npp_uid"
	# A list is reported the way fish exports it: joined by `:` for a path
	# variable (PATH, MANPATH, …), by spaces otherwise.
	set --local env
	for key in $__npp_env_keys
		set -q $key; or continue
		set --append env (__npp_q $key)":"(__npp_q "$$key")
	end
	set --append f "\"env\":{"(string join , -- $env)"}"
	printf '{%s}' (string join , -- $f)
end

# Sends the state of the prompt fish is about to draw, and the mark that
# puts its bar above the row the cursor is on: the prompt's.
function __npp_send --description "Sends the native prompt's shell state"
	__ksi_printf '\e_npp;s;%s\e\\\\' (__npp_state)
	__ksi_prompt_start
end

function __npp_claim --description "Makes the native prompt fish's prompt"
	function fish_prompt --description "Tern's native prompt: the columns Tern draws over"
		printf %s $__npp_line
	end
	function fish_right_prompt --description "Tern draws the right side in the bar"
	end
	function fish_mode_prompt --description "The native prompt has no mode indicator"
	end
end

set --global __npp_status 0
set --global __npp_pipestatus 0

# The status of the last command line, and how long it took. Both statuses
# in one `set`: the next would see its own.
function __npp_postexec --on-event fish_postexec --description "Notes how a command line ended"
	set --local codes $status $pipestatus
	set --global __npp_status $codes[1]
	set --global __npp_pipestatus $codes[2..-1]
	set --global __npp_ran_duration
	string match -qr '^[0-9]+$' -- "$CMD_DURATION"; and set __npp_ran_duration $CMD_DURATION
end

# Every prompt starts here, on the prompt's row, before fish runs
# fish_prompt.
function __npp_prompt --on-event fish_prompt --description "Takes the prompt and sends its state"
	__npp_claim
	# A duration only when a command line ran since the last prompt.
	set --global __npp_duration $__npp_ran_duration
	set --erase __npp_ran_duration
	__npp_send
end

# Ctrl+C abandons the line and fish draws the prompt again: a prompt of its
# own, without the last command's duration.
function __npp_cancel --on-event fish_cancel --description "Starts a new prompt after Ctrl+C"
	set --erase __npp_duration
	__npp_send
end

__npp_claim
