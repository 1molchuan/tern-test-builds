# Tern's nushell integration: OSC 133/7 marks, and the native prompt (`tbr;`)
# drawn by Tern around Reedline.
do --env {
	let flags = ($env.KITTY_SHELL_INTEGRATION? | default "" | split row " " | where $it != "")
	let env_keys = ($env.TERN_PROMPT_ENV? | default "" | split row ":" | where $it =~ '^[A-Za-z_][A-Za-z0-9_]*$')
	let path_first = ($env.TERN_PATH_PREPEND? | default "" | split row (char esep) | where $it != "" | uniq)
	hide-env -i KITTY_SHELL_INTEGRATION TERN_PROMPT_COLUMNS TERN_PROMPT_ENV TERN_PROMPT_FILE TERN_PATH_PREPEND TERN_RESUME_FILE
	if ($flags | is-empty) or ("disabled" in $flags) or not $nu.is-interactive { return }

	if ($path_first | is-not-empty) {
		let path = if ($env.PATH | describe) == "string" { $env.PATH | split row (char esep) } else { $env.PATH }
		$env.PATH = ($path_first | append ($path | where $it not-in $path_first))
	}

	let marks = "no-prompt-mark" not-in $flags
	let cwd_on = "no-cwd" not-in $flags
	let title_on = "no-title" not-in $flags
	let cursor_on = "no-cursor" not-in $flags
	let native_on = (
		("no-bridge" not-in $flags)
		and (is-terminal --stdin) and (is-terminal --stdout)
		and (($env.TMUX? | default "") == "")
		and (($env.STY? | default "") == "")
		and (($env.ZELLIJ? | default "") == "")
	)
	let windows = $nu.os-info.name == "windows"
	# Tern takes the keys typed until the first prompt and shows its header.
	# (Through standard error, which nu writes out at once.)
	if $native_on { print -e -n "\e_tbr;s;nu\e\\" }
	let host = (try { sys host | get hostname } catch { "" } | default "")
	let uid = if $windows { null } else { try { ^id -u | str trim | into int } catch { null } }
	let osc133_user = ($env.config.shell_integration?.osc133? | default false)

	try {
		if $marks or $native_on { $env.config.shell_integration.osc133 = false }
		if $cwd_on {
			$env.config.shell_integration.osc7 = false
			$env.config.shell_integration.osc9_9 = false
		}
		if $title_on { $env.config.shell_integration.osc2 = false }
	}

	let emit = {|t| print -n $t }
	let report_cwd = {||
		if not $cwd_on { return }
		mut p = $env.PWD
		if $windows {
			$p = ($p | str replace -a '\' '/')
			if not ($p starts-with "/") { $p = "/" + $p }
		}
		let url = ($p | url encode | str replace -a "%2D" "-" | str replace -a "%5F" "_" | str replace -a "%7E" "~")
		do $emit $"\e]7;file://($host)($url)\a"
	}
	let set_title = {|t| if $title_on { do $emit $"\e]2;($t | str replace -ar '[\x00-\x1f\x7f]' '')\a" } }
	let unesc = {|s|
		if not ($s | str contains '\') { return $s }
		mut out = ""; mut i = 0; let chars = ($s | split chars); let n = ($chars | length)
		while $i < $n {
			let c = ($chars | get $i)
			if $c == '\' and ($i + 1) < $n {
				$i = $i + 1
				let nx = ($chars | get $i)
				$out = $out + (match $nx { '\' => '\', 'n' => "\n", 'r' => "\r", 't' => "\t", _ => ('\' + $nx) })
			} else { $out = $out + $c }
			$i = $i + 1
		}
		$out
	}

	# Raw mode wraps the user's prompt in marks. The native prompt is two
	# rows Reedline knows of: the header's (`tern_header=1`: Tern draws the
	# header there) and the input row, whose frame Tern paints in the blanks
	# left for it. Reedline repaints both by row, as a Windows console host
	# keeps them. Clearing a whole row takes Tern's frame off it, so the
	# header's row is cleared before A. B ends the prompt's own text: a menu
	# puts its marker in place of the indicator.
	let p_start = if $marks { "\e]133;A\e\\" } else { "" }
	let p_end = if $marks { "\e]133;B\e\\" } else { "" }
	let line_start = "\e[K\e]133;A;tern_header=1\a\r\n\e[K   \e]133;B\a"
	let line_end = ""
	let defaults = { PROMPT_COMMAND: {|| $env.PWD }, PROMPT_COMMAND_RIGHT: "", PROMPT_INDICATOR: "> ",
		PROMPT_INDICATOR_VI_INSERT: ": ", PROMPT_INDICATOR_VI_NORMAL: "> ", PROMPT_MULTILINE_INDICATOR: "::: " }
	let user_p = {|name|
		let u = $env.__tern.user
		let v = if $name in $u { $u | get $name } else if $name in $defaults { $defaults | get $name } else { "" }
		match ($v | describe | str replace -r '<.*' '') {
			"closure" => { do $v | default "" | into string }, "nothing" => "", _ => ($v | into string)
		}
	}
	let ours = {
		PROMPT_COMMAND: {|| if $env.__tern.native { $line_start } else { $p_start + (do $user_p PROMPT_COMMAND) } }
		PROMPT_COMMAND_RIGHT: {|| if $env.__tern.native { "" } else { do $user_p PROMPT_COMMAND_RIGHT } }
		PROMPT_INDICATOR: {|| if $env.__tern.native { $line_end } else { (do $user_p PROMPT_INDICATOR) + $p_end } }
		PROMPT_INDICATOR_VI_INSERT: {|| if $env.__tern.native { $line_end } else { (do $user_p PROMPT_INDICATOR_VI_INSERT) + $p_end } }
		PROMPT_INDICATOR_VI_NORMAL: {|| if $env.__tern.native { $line_end } else { (do $user_p PROMPT_INDICATOR_VI_NORMAL) + $p_end } }
		PROMPT_MULTILINE_INDICATOR: {|| do $user_p PROMPT_MULTILINE_INDICATOR }
	}
	# A transient prompt (a theme's) would redraw the accepted line with the
	# user's prompt; the native prompt keeps its own row instead.
	let transient = {
		TRANSIENT_PROMPT_COMMAND: {|| $line_start }
		TRANSIENT_PROMPT_COMMAND_RIGHT: ""
		TRANSIENT_PROMPT_INDICATOR: {|| $line_end }
		TRANSIENT_PROMPT_INDICATOR_VI_INSERT: {|| $line_end }
		TRANSIENT_PROMPT_INDICATOR_VI_NORMAL: {|| $line_end }
		TRANSIENT_PROMPT_MULTILINE_INDICATOR: {|| do $user_p PROMPT_MULTILINE_INDICATOR }
	}
	$env.__tern = { user: {}, user_t: {}, ran: false, native: $native_on, prev_a: "",
		ahead: "", host: false, status: 0, code: null, overlay: false, unhook: false }

	let claim = {||
		for name in ($ours | columns) {
			let cur = if $name in $env { $env | get $name } else { null }
			let own = ($ours | get $name)
			if $cur == $own { continue }
			$env.__tern.user = ($env.__tern.user | merge {$name: $cur})
			load-env {$name: $own}
		}
		if not $env.__tern.native { return }
		for name in ($transient | columns | where $it in $env) {
			let cur = ($env | get $name)
			let own = ($transient | get $name)
			if $cur == $own { continue }
			$env.__tern.user_t = ($env.__tern.user_t | merge {$name: $cur})
			load-env {$name: $own}
		}
	}
	if $marks or $native_on { do --env $claim }
	# The hooks that run one rewritten line (see __tern_submit).
	let overlay_new = "overlay new __tern_run"
	let overlay_hide = "overlay hide __tern_run --keep-env [LAST_EXIT_CODE CMD_DURATION_MS]"
	let external_hook = "def --wrapped run-external [...rest] { __tern_run }"

	# The status before a theme's hook changes it, and the command's end
	# before what the hooks print.
	let finished = {||
		if $env.__tern.host { return }
		if $env.__tern.native {
			if not $env.__tern.ran { return }
			$env.__tern.status = ($env.LAST_EXIT_CODE? | default 0)
			do $emit $"\e]133;D;($env.__tern.status)\a"
		} else if $env.__tern.ran and $marks {
			do $emit $"\e]133;D;($env.LAST_EXIT_CODE? | default 0)\a"
		}
	}
	let prompt = {||
		# Reedline returns to the prompt after each host command (Enter, a
		# frame); that is the same prompt, not another ready shell.
		if $env.__tern.host { $env.__tern.host = false; return }
		if $env.__tern.unhook {
			$env.__tern.unhook = false
			$env.config.hooks.pre_prompt = ($env.config.hooks.pre_prompt | where {|h| $h != $overlay_hide })
		}
		let ran = $env.__tern.ran; $env.__tern.ran = false
		if $marks or $env.__tern.native { do --env $claim }
		do $report_cwd; do $set_title $env.PWD
		if $cursor_on { do $emit "\e[5 q" }
		if not $env.__tern.native { return }
		mut ev = {}
		for k in ($env_keys | where $it in $env) {
			let v = ($env | get $k)
			let txt = if ($v | describe | str starts-with "list") { $v | each { into string } | str join (char esep) } else { $v | into string }
			$ev = ($ev | insert $k $txt)
		}
		let am = (scope aliases | reduce -f {} {|r, acc| $acc | insert $r.name $r.expansion })
		let aj = ($am | to json -r)
		let dur = if $ran { try { $env.CMD_DURATION_MS | into int } catch { 0 } } else { 0 }
		mut msg = { v: 2, shell: "nu", cwd: $env.PWD, status: $env.__tern.status, pipestatus: [],
			duration_ms: $dur, jobs: (try { job list | length } catch { 0 }), env: $ev }
		if $uid != null { $msg = ($msg | insert uid $uid) }
		if $aj != $env.__tern.prev_a { $msg = ($msg | insert aliases $am); $env.__tern.prev_a = $aj }
		do $emit $"\e_tbr;r;($msg | to json -r)\e\\"
		# Keys typed while Tern answered the last line: a line with its Enter
		# runs as if typed now, the rest stays for the next prompt.
		if $env.__tern.ahead != "" {
			let lines = ($env.__tern.ahead | split row "\r")
			$env.__tern.ahead = ($lines | skip 1 | str join "\r")
			commandline edit --replace ($lines | first)
			if ($lines | length) > 1 { do --env $env.__tern_submit ($lines | first) }
		}
	}
	# Ctrl+C while Tern's code runs (waiting for an answer) stops it with an
	# error showing that code: not the user's error, so it shows nothing.
	let accept_cmd = 'try { do --env $env.__tern_accept } catch {|e| do $env.__tern_failed $e }'
	let frame_cmd = 'try { do --env $env.__tern_frame } catch {|e| do $env.__tern_failed $e }'
	$env.__tern_failed = {|e| if $e.msg != "Operation interrupted" { print -e $e.rendered } }
	let execute = {||
		let line = (commandline)
		if $line == $accept_cmd or $line == $frame_cmd { return }
		# The host commands before this line reset the last status.
		if $env.__tern.code != null { $env.LAST_EXIT_CODE = $env.__tern.code; $env.__tern.code = null }
		if $env.__tern.overlay {
			# This line's hooks define the rewrite; the next prompt drops it
			# first thing, keeping the status the line leaves.
			$env.__tern.overlay = false
			$env.__tern.unhook = true
			$env.config.hooks.pre_execution = ($env.config.hooks.pre_execution | where {|h|
				not ($h | describe | str starts-with "string") or not (($h starts-with $overlay_new) or $h == $external_hook)
			})
			$env.config.hooks.pre_prompt = ($env.config.hooks.pre_prompt | prepend $overlay_hide)
		}
		if ($line | str trim | is-empty) { return }
		$env.__tern.ran = true
		let mark = $marks or $env.__tern.native
		if $cursor_on { do $emit "\e[2 q" }
		# Each UTF-8 byte can occupy three URL bytes. Keep OSC below 256 KiB.
		if ($line | str length --utf-8-bytes) > 80000 {
			if $mark { do $emit "\e]133;C\a" }
		} else {
			do $set_title $line
			if $mark { do $emit $"\e]133;C;cmdline_url=($line | url encode --all)\a" }
		}
	}
	$env.config.hooks.pre_prompt = ($env.config.hooks.pre_prompt? | default [] | prepend $finished | append $prompt)
	$env.config.hooks.pre_execution = ($env.config.hooks.pre_execution? | default [] | append $execute)

	if not $native_on { return }

	# Asks Tern how to run `line`: the answer frame (R: run, L: keep editing),
	# and the keys typed before it came. `term query` reads it raw, without
	# echo, up to its end (Ctrl+C gives up waiting), but first drops the events
	# Reedline read past the Enter; those are taken (as text) beforehand. A
	# frame ends with LF, or with RS CR behind Windows' console host, which
	# turns an LF into a key that reads as no text (a CR alone could be an
	# Enter typed ahead).
	let frame_end = if $windows { "\u{1e}\r" } else { "\n" }
	# A Windows console holds keys it reports no event for (Shift going down
	# for a capital) between those typed ahead: waiting a moment for the
	# next one keeps them from `term query`, which drops what is left.
	let drain_wait = if $windows { 10ms } else { 0sec }
	let ask = {|line|
		let req = $"\e_tbr;x;({line: $line} | to json -r)\e\\"
		# The screen takes APC strings up to 256 KiB: a longer request would
		# never be answered, so that line runs as typed.
		if ($req | str length --utf-8-bytes) > 262000 { return { kind: "", ahead: "" } }
		mut keys = ""
		loop {
			let e = (try { input listen --types [key] --timeout $drain_wait } catch { null })
			if $e == null { break }
			let ctrl = ($e.modifiers | any {|m| $m =~ 'control' })
			if $ctrl and $e.key_type == "char" and $e.code in ["6" "^"] { $keys += "\u{1e}"; continue }
			if $ctrl and $e.key_type == "char" and $e.code == "j" { $keys += "\n"; continue }
			if ($e.modifiers | any {|m| $m !~ 'shift' }) { continue }
			$keys += if $e.key_type == "char" { $e.code } else { match $e.code { "enter" => "\r", "tab" => "\t", _ => "" } }
		}
		# Frames read before the request went out answer none: forged. An LF
		# outside one is an Enter the terminal turned into one (ICRNL, while
		# a command ran).
		$keys = ($keys | str replace -ar "\u{1e}[^\n]*\n?" "" | str replace -a "\n" "\r")
		# Only a whole frame answering this very line counts: one that
		# program output forged (for another line, or cut short by the real
		# one) is passed over, and the wait goes on.
		mut query = $req
		loop {
			let got = (try { term query $query --terminator $frame_end | decode utf-8 } catch { null })
			if $got == null { return null }
			$query = ""
			let parts = ($got | str trim -r -c "\r" | split row "\u{1e}")
			let typed = ($parts | first)
			$keys += if ($typed | str contains "\e") { "" } else { $typed | str replace -ar '[\x00-\x08\x0a-\x0c\x0e-\x1f\x7f]' '' }
			# An LF ended this read outside a frame: an Enter typed ahead.
			if ($parts | length) < 2 { $keys += "\r"; continue }
			let f = ($parts | last | split row "\t")
			let n = ($f | length)
			if ($f | first) == "R" and $n == 4 and (do $unesc ($f | get 2)) == $line {
				return { kind: "R", flags: ($f | get 1), exec: (do $unesc ($f | get 3)), ahead: $keys }
			}
			if ($f | first) == "L" and $n == 2 {
				let keep = (do $unesc ($f | get 1))
				if $keep == "" or $keep == $line { return { kind: "L", exec: $keep, ahead: $keys } }
			}
		}
	}
	# Enter: what was typed goes to history and the title; Tern may run it
	# rewritten (agents as chats, lenses, ssh), or take a `?` question. Blank
	# and unfinished lines take Reedline's own path. Tern's rewrites call
	# externals with `^`, which aliases never reach, so flag `a` needs nothing.
	let hold_code = {||
		if $env.__tern.code == null { $env.__tern.code = ($env.LAST_EXIT_CODE? | default 0) }
	}
	$env.__tern_accept = {||
		# A frame that ended with CR (on Windows) reaches Enter.
		if (commandline | str contains "\u{1e}") { do --env $env.__tern_frame; return }
		do --env $hold_code
		$env.__tern.host = true
		do --env $env.__tern_submit (commandline)
	}
	# Runs `line`, the editor's buffer, as Tern answers (from Enter, or for
	# a line typed ahead with its Enter).
	$env.__tern_submit = {|line|
		if not $env.__tern.native or ($line | str trim | is-empty) {
			commandline edit --replace --accept $line
			return
		}
		let err = (try { ast --json $line | get error | from json } catch { null })
		if ($err | describe | str starts-with "record") and (($err | columns | first) in [UnexpectedEof Unclosed]) {
			commandline edit --insert "\n"
			return
		}
		let a = (do $ask $line)
		if $a == null { return }
		# Keys typed ahead before this line's run come before the new ones.
		let ahead = $env.__tern.ahead + $a.ahead
		$env.__tern.ahead = ""
		if $a.kind == "L" {
			commandline edit --replace ($a.exec + ($ahead | split row "\r" | first))
			return
		}
		$env.__tern.ahead = $ahead
		if $a.kind != "R" or $a.exec == $line {
			commandline edit --replace --accept $line
			return
		}
		# Reedline keeps the line it accepts, so it accepts the typed one:
		# for that line only (in an overlay of its own, shadowing nothing for
		# good), its command word is an alias of Tern's command, or, for an
		# external named otherwise (`^claude`, a path, a quoted name), every
		# external call is. The blank lines keep the hook's own lines out of
		# the context an error in Tern's command shows.
		let words = ($line | str trim | split row -r '\s+' | skip while {|w| $w =~ '^[A-Za-z_][A-Za-z0-9_]*=' })
		let word = if ($words | is-empty) { "" } else { $words | first }
		let run = $"($overlay_new)\ndef --wrapped __tern_run [...rest] {\n\n\n($a.exec)\n\n\n}"
		let hooks = if $word =~ '^[A-Za-z_][A-Za-z0-9_-]*$' {
			[$"($run)\nalias ($word) = __tern_run"]
		} else {
			[$run $external_hook]
		}
		$env.config.hooks.pre_execution = ($env.config.hooks.pre_execution | append $hooks)
		$env.__tern.overlay = true
		commandline edit --replace --accept $line
	}
	# Tern's frames reach the editor as keys after RS (inserted as text up to
	# the LF): leaving the native prompt, or an answer that came after
	# Ctrl+C stopped the wait. A bare Ctrl+J stays Enter.
	let leave = {||
		$env.__tern.native = false
		do $emit "\e_tbr;q\e\\"
		$env.config.keybindings = ($env.config.keybindings | where name not-in [__tern_enter __tern_rs __tern_lf])
		if not $marks { $env.config.shell_integration.osc133 = $osc133_user }
		load-env $env.__tern.user_t
		$env.__tern.user_t = {}
		do $report_cwd; do $set_title $env.PWD
		if $cursor_on { do $emit "\e[5 q" }
	}
	$env.__tern_frame = {||
		let l = (commandline | str trim -r -c "\u{1e}")
		if not ($l | str contains "\u{1e}") { do --env $env.__tern_accept; return }
		do --env $hold_code
		$env.__tern.host = true
		let parts = ($l | split row "\u{1e}")
		commandline edit --replace ($parts | drop 1 | str join "\u{1e}")
		if ($parts | last) == "E" and $env.__tern.native { do --env $leave }
	}
	let modes = [emacs vi_insert vi_normal]
	$env.config.keybindings = ($env.config.keybindings? | default [] | append [
		{ name: __tern_enter, modifier: none, keycode: enter, mode: $modes,
			event: { until: [{ send: menuaccept } { send: executehostcommand, cmd: $accept_cmd }] } }
		# RS: Ctrl+^ on a terminal, Ctrl+Shift+6 from a Windows console.
		{ name: __tern_rs, modifier: (if $windows { "control_shift" } else { "control" }), keycode: char_6,
			mode: $modes, event: { edit: insertchar, value: "\u{1e}" } }
		{ name: __tern_lf, modifier: control, keycode: char_j, mode: $modes,
			event: { send: executehostcommand, cmd: $frame_cmd } }
	])
}
