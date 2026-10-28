# `tern`'s command line, completed by the Tern that started this shell, which
# names itself in TERN_EXE: `$TERN_EXE __complete WORD…` (protocol:
# crates/tern/src/completion.rs). fish finds this file through the directory
# the terminal put on XDG_DATA_DIRS, so it is for that shell alone; the user's
# own completion of `tern`, earlier on fish_complete_path, wins.

function __ksi_tern_complete --description "Completes tern's command line"
	test -n "$TERN_EXE"; or return
	set --local words (commandline -opc)[2..-1]
	set --local current (commandline -ct)
	set --local paths
	for rec in (command $TERN_EXE __complete $words $current 2>/dev/null)
		switch $rec
			case :files :dirs
				set paths $rec
			case ':line *'
				# Word N of those given starts a command line of its own.
				set --local at (math (string replace ':line ' '' -- $rec) + 1)
				set --local line (string join ' ' -- (string escape -- $words[$at..-1]) $current)
				complete -C "$line"
				return
			case '*'
				set --local parts (string split \t -- $rec)
				test (count $parts) -eq 3; and printf '%s\t%s\n' $parts[2] $parts[3]
		end
	end
	switch "$paths"
		case :files
			__fish_complete_path $current
		case :dirs
			__fish_complete_directories $current
	end
end

complete --command tern --no-files --arguments '(__ksi_tern_complete)'
