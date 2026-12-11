# Tern's nushell integration: 3-opcode bridge (`tbr;`) + minimal OSC 133/7 fallback.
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
	let bridge_on = (
		("no-bridge" not-in $flags)
		and (($env.TMUX? | default "") == "")
		and (($env.STY? | default "") == "")
		and (($env.ZELLIJ? | default "") == "")
	)
	let windows = $nu.os-info.name == "windows"
	let host = (try { sys host | get hostname } catch { "" } | default "")
	let uid = if $windows { null } else { try { ^id -u | str trim | into int } catch { null } }

	try {
		if $marks { $env.config.shell_integration.osc133 = false }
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

	let p_start = if $marks { "\e]133;A\e\\" } else { "" }
	let p_end = if $marks { "\e]133;B\e\\" } else { "" }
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
		PROMPT_COMMAND: {|| if $env.__tern.bridge { $p_start } else { $p_start + (do $user_p PROMPT_COMMAND) } }
		PROMPT_COMMAND_RIGHT: {|| if $env.__tern.bridge { "" } else { do $user_p PROMPT_COMMAND_RIGHT } }
		PROMPT_INDICATOR: {|| if $env.__tern.bridge { "" } else { (do $user_p PROMPT_INDICATOR) + $p_end } }
		PROMPT_INDICATOR_VI_INSERT: {|| if $env.__tern.bridge { "" } else { (do $user_p PROMPT_INDICATOR_VI_INSERT) + $p_end } }
		PROMPT_INDICATOR_VI_NORMAL: {|| if $env.__tern.bridge { "" } else { (do $user_p PROMPT_INDICATOR_VI_NORMAL) + $p_end } }
		PROMPT_MULTILINE_INDICATOR: {|| if $env.__tern.bridge { "" } else { do $user_p PROMPT_MULTILINE_INDICATOR } }
	}
	$env.__tern = { user: {}, ran: false, bridge: $bridge_on, prev_a: "", hist: null }

	let claim = {||
		for name in ($ours | columns) {
			let cur = if $name in $env { $env | get $name } else { null }
			let own = ($ours | get $name)
			if $cur == $own { continue }
			$env.__tern.user = ($env.__tern.user | merge {$name: $cur})
			load-env {$name: $own}
		}
	}
	if $marks or $bridge_on { do --env $claim }

	let finished = {||
		if $env.__tern.ran and $marks { do $emit $"\e]133;D;($env.LAST_EXIT_CODE? | default 0)\a" }
	}
	let prompt = {||
		let ran = $env.__tern.ran; $env.__tern.ran = false
		if $marks or $env.__tern.bridge { do --env $claim }
		do $report_cwd; do $set_title $env.PWD
		if $cursor_on { do $emit "\e[5 q" }
		if $env.__tern.bridge {
			mut ev = {}
			for k in ($env_keys | where $it in $env) {
				let v = ($env | get $k)
				let txt = if ($v | describe | str starts-with "list") { $v | each { into string } | str join (char esep) } else { $v | into string }
				$ev = ($ev | insert $k $txt)
			}
			let am = (scope aliases | reduce -f {} {|r, acc| $acc | insert $r.name $r.expansion })
			let aj = ($am | to json -r)
			let dur = if $ran { try { $env.CMD_DURATION_MS | into int } catch { 0 } } else { 0 }
			mut msg = { v: 1, shell: "nu", cwd: $env.PWD, status: ($env.LAST_EXIT_CODE? | default 0),
				duration_ms: $dur, jobs: (try { job list | length } catch { 0 }), env: $ev }
			if $uid != null { $msg = ($msg | insert uid $uid) }
			if $aj != $env.__tern.prev_a { $msg = ($msg | insert aliases $am); $env.__tern.prev_a = $aj }
			do $emit $"\e_tbr;r;($msg | to json -r)\e\\"
		}
	}
	let execute = {||
		let line = (commandline)
		if ($line | str trim | is-empty) { return }
		$env.__tern.ran = true
		let shown = ($env.__tern.hist | default $line); $env.__tern.hist = null
		if $marks { do $emit $"\e]133;C;cmdline_url=($shown | url encode --all)\a" }
		do $set_title $shown
		if $cursor_on { do $emit "\e[2 q" }
	}
	$env.config.hooks.pre_prompt = ($env.config.hooks.pre_prompt? | default [] | prepend $finished | append $prompt)
	$env.config.hooks.pre_execution = ($env.config.hooks.pre_execution? | default [] | append $execute)

	if $bridge_on {
		$env.__tern_submit = {||
			let l = (commandline)
			if not ($l starts-with "\u{1e}") { return }
			let r = ($l | str substring 1..)
			if $r == "E" {
				$env.__tern.bridge = false
				$env.config.keybindings = ($env.config.keybindings | where name not-in [__tern_rs __tern_tab __tern_lf])
				commandline edit --replace ""
			} else if ($r starts-with "C\t") {
				let p = ($r | split row "\t")
				commandline edit --replace ""
				let cl = (do $unesc ($p | get 3? | default ""))
				let cur = (try { $p | get 2 | into int } catch { $cl | str length })
				let pref = ($cl | str substring 0..$cur)
				let raw = (try { $pref | commandline complete -d } catch { [] })
				let items = ($raw | first 200 | each {|x| { w: $x.value, d: ($x.description? | default "") } })
				let obj = { id: ($p | get 1 | into int), items: $items, more: (($raw | length) > 200) }
				do $emit $"\e_tbr;c;($obj | to json -r)\e\\"
			} else if ($r starts-with "R\t") {
				let p = ($r | split row "\t")
				$env.__tern.hist = (do $unesc ($p | get 2? | default ""))
				commandline edit --replace (do $unesc ($p | get 3? | default ""))
				do $emit "\r\e[K"
			}
		}
		$env.config.keybindings = ($env.config.keybindings? | default [] | append [
			{ name: __tern_rs, modifier: control, keycode: "char_6", mode: [emacs vi_insert],
				event: { edit: insertchar, value: "\u{1e}" } }
			{ name: __tern_tab, modifier: none, keycode: tab, mode: [emacs vi_insert],
				event: { send: executehostcommand, cmd: "if ((commandline) starts-with \"\u{1e}\") { commandline edit --insert \"\t\" }" } }
			{ name: __tern_lf, modifier: control, keycode: "char_j", mode: [emacs vi_insert],
				event: [{ send: executehostcommand, cmd: "do --env $env.__tern_submit" }, { send: enter }] }
		])
	}
}
