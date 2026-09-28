# The fish half of the terminal's shell integration.
#
# The terminal puts the directory above this file on XDG_DATA_DIRS, which is how
# fish finds it; the first thing to do is put XDG_DATA_DIRS back the way the user
# had it. Setup itself waits for the first prompt, by which time the user's own
# configuration has been read.
#
# What is written to the terminal:
#
#   OSC 133;A          the prompt is starting
#   OSC 133;B          the prompt has been printed
#   OSC 133;C          a command is starting; its output follows
#   OSC 133;D;<status> a command finished with <status>
#   OSC 7              the working directory, as a file:// URL
#   OSC 2              the window title: the directory, or the running command
#   CSI 5 SP q         the cursor is a bar while the prompt is up
#   CSI 2 SP q         the cursor is a block while a command runs
#
# KITTY_SHELL_INTEGRATION turns each group off with no-prompt-mark, no-cwd,
# no-title and no-cursor.

if set -q KITTY_FISH_XDG_DATA_DIR
	set --local integration_dir "$KITTY_FISH_XDG_DATA_DIR"
	set --erase KITTY_FISH_XDG_DATA_DIR
	if set -q XDG_DATA_DIRS
		set --local kept
		for dir in (string split : -- "$XDG_DATA_DIRS")
			test -n "$dir"; or continue
			test "$dir" = "$integration_dir"; and continue
			set --append kept "$dir"
		end
		if test (count $kept) -gt 0
			set --global --export XDG_DATA_DIRS (string join : -- $kept)
		else
			set --erase --global XDG_DATA_DIRS
		end
	end
end

status is-interactive; or return 0
test -n "$KITTY_SHELL_INTEGRATION"; or return 0

# Writes a printf format, whose backslash escapes are interpreted, straight to
# the terminal rather than to stdout, so that a redirected command does not
# swallow the marks. Falls back to stdout when there is no tty.
function __ksi_printf --description "Writes a sequence straight to the terminal"
	printf $argv > /dev/tty 2> /dev/null; or printf $argv
end

# Percent-encodes a path, keeping the separators readable.
function __ksi_url --description "Percent-encodes a path"
	string replace -a '%2F' / -- (string escape --style=url -- "$argv[1]")
end

function __ksi_title --description "Sets the window title"
	test "$__ksi_title_on" = 1; or return 0
	__ksi_printf '\e]2;%s\a' (string replace -ra '[\x00-\x1F\x7F]' '' -- "$argv[1]")
end

function __ksi_report_cwd --description "Reports the working directory"
	test "$__ksi_cwd_on" = 1; or return 0
	__ksi_printf '\e]7;file://%s%s\a' $hostname (__ksi_url "$PWD")
end

function __ksi_prompt_start --description "The marks and reports that belong at the start of a prompt"
	test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;A\a'
	__ksi_report_cwd
	__ksi_title "$PWD"
	test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[5 q'
end

function __ksi_prompt_end --description "The mark that belongs after the prompt"
	test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;B\a'
end

# Wraps the prompt so that the mark for its end is written after it rather than
# before it. fish only autoloads its prompt function when the first prompt is
# drawn, so the wrap happens then, and from the second prompt on the marks are
# around the prompt.
function __ksi_wrap_prompt --on-event fish_prompt --description "Wraps the prompt in the terminal's prompt marks"
	functions -q __ksi_original_prompt; and return 0
	functions -q fish_prompt; or return 0
	functions -c fish_prompt __ksi_original_prompt
	function fish_prompt
		__ksi_prompt_start
		__ksi_original_prompt
		__ksi_prompt_end
	end
end

function __ksi_preexec --on-event fish_preexec --description "Marks the start of a command's output"
	test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- "$argv[1]")
	__ksi_title "$argv[1]"
	test "$__ksi_cursor_on" = 1; and __ksi_printf '\e[2 q'
end

function __ksi_postexec --on-event fish_postexec --description "Reports how a command ended"
	set --local code $status
	test "$__ksi_marks_on" = 1; and __ksi_printf '\e]133;D;%s\a' $code
end

function __ksi_setup --on-event fish_prompt --description "Turns the integration on after the user's configuration has run"
	functions --erase __ksi_setup
	set --global __ksi_marks_on 1
	set --global __ksi_cwd_on 1
	set --global __ksi_title_on 1
	set --global __ksi_cursor_on 1
	for flag in (string split ' ' -- "$KITTY_SHELL_INTEGRATION")
		switch $flag
			case no-prompt-mark
				set --global __ksi_marks_on 0
			case no-cwd
				set --global __ksi_cwd_on 0
			case no-title
				set --global __ksi_title_on 0
			case no-cursor
				set --global __ksi_cursor_on 0
		end
	end
	set --erase KITTY_SHELL_INTEGRATION
end
