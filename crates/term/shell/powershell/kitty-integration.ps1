# Tern's PowerShell integration: OSC 133/7 marks, and the native prompt (`tbr;`)
# drawn by Tern around PSReadLine.
Set-StrictMode -Off
$ErrorActionPreference = 'Continue'

$global:__ksi = @{
	marks = $true; cwd = $true; title = $true; cursor = $true; bridge = $true
	history = $null; status = 0; code = $global:LASTEXITCODE; error = $global:Error[0]
	host = if ($env:COMPUTERNAME) { $env:COMPUTERNAME } else { [System.Net.Dns]::GetHostName() }
	prompt = $function:prompt; location = $null; envKeys = "$env:TERN_PROMPT_ENV"
}
foreach ($flag in -split "$env:KITTY_SHELL_INTEGRATION") {
	switch ($flag) {
		'no-prompt-mark' { $global:__ksi.marks = $false }
		'no-cwd' { $global:__ksi.cwd = $false }
		'no-title' { $global:__ksi.title = $false }
		'no-cursor' { $global:__ksi.cursor = $false }
		'no-bridge' { $global:__ksi.bridge = $false }
	}
}
if ($env:TERN_PATH_PREPEND) {
	& {
		$sep = [System.IO.Path]::PathSeparator
		$first = @($env:TERN_PATH_PREPEND.Split($sep) | Where-Object { $_ } | Select-Object -Unique)
		$rest = @("$env:PATH".Split($sep) | Where-Object { $_ -and ($first -notcontains $_) })
		$env:PATH = ($first + $rest) -join $sep
	}
}
Remove-Item Env:KITTY_SHELL_INTEGRATION, Env:KITTY_POWERSHELL_SCRIPT, Env:TERN_PROMPT_COLUMNS, Env:TERN_PROMPT_ENV,
	Env:TERN_PROMPT_FILE, Env:TERN_PATH_PREPEND, Env:TERN_RESUME_FILE -ErrorAction SilentlyContinue
# Tern takes the keys typed until the first prompt and shows its header; a
# shell that ends up without the native prompt says so (`tbr;q`).
$global:__ksi.starting = $global:__ksi.bridge -and -not [Console]::IsInputRedirected -and
	-not [Console]::IsOutputRedirected -and -not ($env:TMUX -or $env:STY -or $env:ZELLIJ)
if ($global:__ksi.starting) { [Console]::Write("$([char]27)_tbr;s;pwsh$([char]27)\") }

function global:__ksi_osc([string] $body) { "$([char]27)]$body$([char]7)" }
function global:__ksi_title([string] $text) {
	if (-not $global:__ksi.title) { return '' }
	__ksi_osc ('2;' + ($text -replace '[\x00-\x1F\x7F]', ''))
}
function global:__ksi_cwd {
	if (-not $global:__ksi.cwd) { return '' }
	$loc = $executionContext.SessionState.Path.CurrentLocation
	if ($loc.Provider.Name -ne 'FileSystem') { return '' }
	$p = $loc.ProviderPath
	if ([System.IO.Path]::DirectorySeparatorChar -eq '\') {
		$p = $p.Replace('\', '/')
		if (-not $p.StartsWith('/')) { $p = '/' + $p }
	}
	__ksi_osc "7;file://$($global:__ksi.host)$([Uri]::EscapeDataString($p).Replace('%2F', '/'))"
}
function global:__ksi_unesc([string] $s) {
	if ($s.IndexOf('\') -lt 0) { return $s }
	$sb = [System.Text.StringBuilder]::new($s.Length)
	for ($i = 0; $i -lt $s.Length; $i++) {
		if ($s[$i] -eq '\' -and $i + 1 -lt $s.Length) {
			$i++
			switch ($s[$i]) {
				'\' { $null = $sb.Append('\') }
				'n' { $null = $sb.Append("`n") }
				'r' { $null = $sb.Append("`r") }
				't' { $null = $sb.Append("`t") }
				default { $null = $sb.Append('\').Append($s[$i]) }
			}
		} else { $null = $sb.Append($s[$i]) }
	}
	$sb.ToString()
}
# `$value` as JSON in ASCII: the console writes text in its output code page,
# which on Windows turns what it lacks into `?`, so every other character
# travels as its `\u` escape (JSON has them in strings only).
function global:__ksi_json($value) {
	$json = ConvertTo-Json -InputObject $value -Compress -Depth 3
	[regex]::Replace($json, '[^\x00-\x7f]', { param($m) '\u{0:x4}' -f [int][char]$m.Value })
}
# The exit status of the command that just ran, from its history entry
# (Ctrl+C stopped it: 130, as a shell's interrupted command), `$?`,
# `$LASTEXITCODE` and the newest error.
function global:__ksi_exit($entry, [bool] $ok, $code, $fail) {
	if ("$($entry.ExecutionStatus)" -eq 'Stopped') { return 130 }
	$cmdlet = $null -ne $fail -and -not [object]::ReferenceEquals($fail, $global:__ksi.error) -and
		-not ($fail.Exception -and $fail.Exception.GetType().Name -eq 'NativeCommandExitException')
	if ($ok) { 0 } elseif ($code -is [int] -and $code -ne 0 -and ($code -ne $global:__ksi.code -or -not $cmdlet)) { $code } else { 1 }
}
function global:__ksi_install_raw {
	if ($ExecutionContext.InvokeCommand.PSObject.Properties['LocationChangedAction']) {
		$global:__ksi.location = $ExecutionContext.InvokeCommand.LocationChangedAction
		$ExecutionContext.InvokeCommand.LocationChangedAction = {
			param($s, $c)
			if ($global:__ksi.location) { $global:__ksi.location.Invoke($s, $c) }
			Set-StrictMode -Off; [Console]::Write((__ksi_cwd))
		}
	}
	function global:prompt {
		$ok = $?; Set-StrictMode -Off
		$code = $global:LASTEXITCODE; $fail = $global:Error[0]; $done = ''; $out = ''
		$entry = Get-History -Count 1; $id = if ($entry) { $entry.Id } else { 0 }
		if ($null -ne $global:__ksi.history -and $id -ne $global:__ksi.history) {
			$global:__ksi.status = __ksi_exit $entry $ok $code $fail
			if ($global:__ksi.marks) { $done = __ksi_osc "133;D;$($global:__ksi.status)" }
		}
		$global:__ksi.history = $id; $global:__ksi.code = $code
		if ($global:__ksi.marks) { $out += __ksi_osc '133;A;redraw=0' }
		$out += (__ksi_cwd) + (__ksi_title $executionContext.SessionState.Path.CurrentLocation.Path)
		if ($global:__ksi.cursor) { $out += "$([char]27)[5 q" }
		$global:LASTEXITCODE = $code
		if (-not $ok) { Write-Error 'failure' -ErrorAction Ignore }
		$out += -join $global:__ksi.prompt.Invoke()
		if ($global:__ksi.marks) { $out += __ksi_osc '133;B' }
		$global:__ksi.error = $global:Error[0]
		$done + $out
	}
}

# The native prompt: PSReadLine edits every line, with the user's key
# handlers and predictions. Tern draws the prompt's header above the input
# row (`tbr;r` before the prompt, `OSC 133;A` where it starts), and answers
# each accepted line with how to run it (`tbr;x`). Tern's frames arrive as
# keys; PSReadLine's private key queue and key tables (reached by
# reflection) let them, and the keys typed around them, go where they belong.
# Without those, the shell keeps its own prompt.
function global:__ksi_can_native {
	if (-not $global:__ksi.bridge -or [Console]::IsInputRedirected -or [Console]::IsOutputRedirected -or
		$env:TMUX -or $env:STY -or $env:ZELLIJ -or $Host.Name -ne 'ConsoleHost' -or
		-not (Get-Module PSReadLine) -or -not (Get-Command PSConsoleHostReadLine -CommandType Function -ErrorAction Ignore)) {
		return $false
	}
	try {
		$t = [Microsoft.PowerShell.PSConsoleReadLine]
		$all = [System.Reflection.BindingFlags]'Instance,Static,Public,NonPublic'
		$single = $t.GetField('_singleton', $all).GetValue($null)
		$queue = $t.GetField('_queuedKeys', $all).GetValue($single)
		$elem = $queue.GetType().GetGenericArguments()[0]
		$from = if ($elem -eq [ConsoleKeyInfo]) { $null } else { $elem.GetMethod('FromConsoleKeyInfo', $all) }
		if ($null -eq $queue -or ($elem -ne [ConsoleKeyInfo] -and $null -eq $from)) { return $false }
		$global:__ksi.psrl = @{ type = $t; all = $all; single = $single; queue = $queue; from = $from }
		$null = __ksi_tables
	} catch { return $false }
	$true
}
# The key tables Enter and RS are bound in: the current one, or Vi's insert
# and command tables.
function global:__ksi_tables {
	$r = $global:__ksi.psrl
	if ((Get-PSReadLineOption).EditMode -eq 'Vi') {
		@(@{ mode = 'Insert'; table = $r.type.GetField('_viInsKeyMap', $r.all).GetValue($null) },
			@{ mode = 'Command'; table = $r.type.GetField('_viCmdKeyMap', $r.all).GetValue($null) })
	} else {
		@(@{ mode = $null; table = $r.type.GetField('_dispatchTable', $r.all).GetValue($r.single) })
	}
}
# Puts keys (taken from the console or the queue) back at the end of
# PSReadLine's queue, to be read as typed.
function global:__ksi_requeue($keys) {
	$r = $global:__ksi.psrl
	foreach ($k in $keys) {
		if ($k -is [ConsoleKeyInfo] -and $null -ne $r.from) { $r.queue.Enqueue($r.from.Invoke($null, @($k))) }
		else { $r.queue.Enqueue($k) }
	}
}
# The next key: from PSReadLine's queue first, then the console, waiting up
# to $ms. Returns @(char, original) ("`n" for Enter), or $null.
function global:__ksi_next_key([int] $ms) {
	$q = $global:__ksi.psrl.queue
	if ($q.Count -gt 0) {
		$k = $q.Dequeue()
		if ($k -is [ConsoleKeyInfo]) { return @((__ksi_console_char $k), $k) }
		$c = switch -CaseSensitive ($k.KeyStr) {
			'Tab' { "`t" } 'Spacebar' { ' ' } 'Enter' { "`n" } 'Ctrl+Enter' { "`n" } 'Ctrl+j' { "`n" } 'Ctrl+m' { "`n" }
			default { $k.KeyChar }
		}
		return @($c, $k)
	}
	$sw = [System.Diagnostics.Stopwatch]::StartNew()
	while (-not [Console]::KeyAvailable) {
		if ($sw.ElapsedMilliseconds -ge $ms) { return $null }
		Start-Sleep -Milliseconds 2
	}
	$k = [Console]::ReadKey($true)
	@((__ksi_console_char $k), $k)
}
function global:__ksi_console_char([ConsoleKeyInfo] $k) {
	if ($k.Key -eq [ConsoleKey]::Enter -or $k.KeyChar -eq "`r" -or $k.KeyChar -eq "`n") { return "`n" }
	if ($k.Key -eq [ConsoleKey]::Tab) { return "`t" }
	if (($k.Modifiers -band [ConsoleModifiers]::Control) -and $k.Key -eq [ConsoleKey]::D6 -and $k.KeyChar -eq [char]0) { return [char]30 }
	$k.KeyChar
}
# Asks Tern how to run $line: the answer frame (R: run, L: keep editing), and
# the keys typed before it came; kind '' when none comes in time.
function global:__ksi_answer([string] $line) {
	$a = @{ kind = ''; ahead = [System.Collections.Generic.List[object]]::new() }
	$req = "$([char]27)_tbr;x;$(__ksi_json @{ line = $line })$([char]27)\"
	# The screen takes APC strings up to 256 KiB (the JSON is ASCII): a longer
	# request would never be answered, so that line runs as typed.
	if ($req.Length -gt 262000) { return $a }
	[Console]::Write($req)
	# Only a whole frame (up to its end of line) answering this very line
	# counts: one cut short, or forged by program output for another line,
	# is passed over.
	$in = $null
	$sw = [System.Diagnostics.Stopwatch]::StartNew()
	while ($sw.ElapsedMilliseconds -lt 5000) {
		$k = __ksi_next_key (5000 - $sw.ElapsedMilliseconds)
		if ($null -eq $k) { break }
		if ($k[0] -eq [char]30) {
			$in = [System.Text.StringBuilder]::new()
		} elseif ($null -eq $in) {
			$a.ahead.Add($k[1])
		} elseif ($k[0] -ne "`n") {
			$null = $in.Append($k[0])
		} else {
			$f = $in.ToString().Split("`t")
			$in = $null
			if ($f[0] -ceq 'R' -and $f.Count -eq 4 -and (__ksi_unesc $f[2]) -ceq $line) {
				$a.kind = 'R'; $a.flags = $f[1]; $a.exec = __ksi_unesc $f[3]
				return $a
			}
			if ($f[0] -ceq 'L' -and $f.Count -eq 2) {
				$keep = __ksi_unesc $f[1]
				if ($keep -eq '' -or $keep -ceq $line) { $a.kind = 'L'; $a.exec = $keep; return $a }
			}
		}
	}
	$a
}
# The entry (Key, Value: the handler) `$chord` has in key table `$table`, or
# $null. PSReadLine 2.1 and later key its tables by keys named as chords are;
# Windows PowerShell's 2.0 by console keys, which the chord converts to.
function global:__ksi_entry($table, [string] $chord) {
	foreach ($kv in $table.GetEnumerator()) { if ($kv.Key.ToString() -ceq $chord) { return $kv } }
	if ($table.GetType().GetGenericArguments()[0] -eq [ConsoleKeyInfo]) {
		$key = @([Microsoft.PowerShell.ConsoleKeyChordConverter]::Convert($chord))[0]
		if ($table.ContainsKey($key)) { return @{ Key = $key; Value = $table[$key] } }
	}
}
# The handler PSReadLine had for a chord before ours, for the current mode.
function global:__ksi_orig([string] $chord) {
	$mode = $null
	if ((Get-PSReadLineOption).EditMode -eq 'Vi') {
		$mode = if ([Microsoft.PowerShell.PSConsoleReadLine]::InViCommandMode()) { 'Command' } else { 'Insert' }
	}
	foreach ($o in $global:__ksi.orig) { if ($o.chord -ceq $chord -and $o.mode -eq $mode) { return $o.handler } }
}
# Enter: what was typed goes to history and the title; Tern may run it
# rewritten (agents as chats, lenses, ssh), or take a `?` question. Blank and
# unfinished lines take PSReadLine's own path. Tern's rewrites call their
# programs by path (`& '...'`), which aliases never reach, so flag `a` needs
# nothing.
function global:__ksi_accept($key, $arg) {
	$rl = [Microsoft.PowerShell.PSConsoleReadLine]
	$orig = __ksi_orig 'Enter'
	$accept = { if ($orig) { $orig.Action.Invoke($key, $arg) } else { $rl::AcceptLine($key, $arg) } }
	$line = $null; $cursor = 0
	$rl::GetBufferState([ref]$line, [ref]$cursor)
	# A frame whose RS no binding took (a keyboard layout naming the chord
	# otherwise): out of the line; leaving is done, a late answer dropped.
	$rs = $line.IndexOf([char]30)
	if ($rs -ge 0) {
		$rl::Replace(0, $line.Length, $line.Substring(0, $rs))
		if ($line.Substring($rs + 1) -ceq 'E') { __ksi_leave }
		return
	}
	if (-not $global:__ksi.native -or -not $line.Trim()) { & $accept; return }
	$tokens = $null; $errors = $null
	$null = [System.Management.Automation.Language.Parser]::ParseInput($line, [ref]$tokens, [ref]$errors)
	if (@($errors | Where-Object { $_.IncompleteInput }).Count) { & $accept; return }
	$a = __ksi_answer $line
	if ($a.kind -eq 'L') {
		$rl::Replace(0, $line.Length, $a.exec)
		$rl::SetCursorPosition($a.exec.Length)
		__ksi_requeue $a.ahead
		return
	}
	__ksi_requeue $a.ahead
	if ($a.kind -eq 'R' -and $a.exec -cne $line) {
		$global:__ksi.hist = $line; $global:__ksi.exec = $a.exec
		# History keeps what was typed, not the command Tern rewrote it to.
		$rl::AddToHistory($line)
		$global:__ksi.skip = $a.exec
		$rl::Replace(0, $line.Length, $a.exec)
	}
	& $accept
}
# Tern's frames reach the editor as keys after RS: leaving the native
# prompt, or an answer that came after __ksi_answer stopped waiting. RS reads
# as Ctrl+@ (what Ctrl+Space sends too) or Ctrl+^: anything but a frame after
# it goes back to the queue for the chord's own handler.
function global:__ksi_frame($key, $arg, [string] $chord = 'Ctrl+@') {
	$taken = [System.Collections.Generic.List[object]]::new()
	$in = [System.Text.StringBuilder]::new()
	$framed = $false
	$k = __ksi_next_key 30
	if ($null -ne $k -and 'E', 'R', 'L' -ccontains $k[0]) {
		while ($null -ne $k) {
			$taken.Add($k[1])
			if ($k[0] -eq "`n") { $framed = $true; break }
			$null = $in.Append($k[0])
			$k = __ksi_next_key 1000
		}
	} elseif ($null -ne $k) {
		$taken.Add($k[1])
	}
	$s = $in.ToString()
	if ($framed -and ($s -ceq 'E' -or $s.StartsWith("R`t") -or $s.StartsWith("L`t"))) {
		if ($s -ceq 'E') { __ksi_leave }
		return
	}
	$q = $global:__ksi.psrl.queue
	$rest = $q.ToArray(); $q.Clear()
	__ksi_requeue $taken
	foreach ($t in $rest) { $q.Enqueue($t) }
	$orig = __ksi_orig $chord
	if ($orig) { $orig.Action.Invoke($key, $arg) }
}
function global:__ksi_native_prompt {
	$ok = $?; Set-StrictMode -Off
	# PSReadLine redrawing its prompt is not a new one.
	if ($global:__ksi.reading) { return $global:__ksi.ps1 }
	if ((Get-PSReadLineOption).EditMode -ne $global:__ksi.editMode) { __ksi_bind_keys }
	$esc = [char]27
	$code = $global:LASTEXITCODE; $fail = $global:Error[0]; $out = ''; $dur = 0
	$entry = Get-History -Count 1; $id = if ($entry) { $entry.Id } else { 0 }
	if ($null -ne $global:__ksi.history -and $id -ne $global:__ksi.history) {
		$global:__ksi.status = __ksi_exit $entry $ok $code $fail
		$out += __ksi_osc "133;D;$($global:__ksi.status)"
		$dur = [int64]($entry.EndExecutionTime - $entry.StartExecutionTime).TotalMilliseconds
		if ($null -ne $global:__ksi.exec -and $entry.CommandLine -ceq $global:__ksi.exec) {
			Clear-History -Id $id
			$entry = [pscustomobject]@{ CommandLine = $global:__ksi.typed; ExecutionStatus = $entry.ExecutionStatus
				StartExecutionTime = $entry.StartExecutionTime; EndExecutionTime = $entry.EndExecutionTime }
			Add-History -InputObject $entry
			$id = (Get-History -Count 1).Id
		}
	}
	$global:__ksi.exec = $null
	$global:__ksi.history = $id; $global:__ksi.code = $code
	# The header's row starts the prompt: after output that did not end its
	# line, the next one.
	if ([Console]::CursorLeft -gt 0) { $out += "`r`n" }
	$cwd = $executionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath
	$out += (__ksi_cwd) + (__ksi_title $cwd)
	if ($global:__ksi.cursor) { $out += "$esc[5 q" }
	$ev = @{}
	foreach ($k in ($global:__ksi.envKeys -split ':')) {
		if ($k -and (Test-Path "Env:$k")) { $ev[$k] = (Get-Item "Env:$k").Value }
	}
	$am = @{}; foreach ($a in (Get-Alias -ErrorAction SilentlyContinue)) { $am[$a.Name] = $a.Definition }
	$wm = @{}
	foreach ($f in (Get-ChildItem Function: -ErrorAction SilentlyContinue)) {
		if ($f.Name -like '_*' -or $f.Name -eq 'prompt' -or $f.Name -eq 'PSConsoleHostReadLine') { continue }
		$d = "$($f.Definition)".Trim()
		if ($d -and $d.IndexOf("`n") -lt 0) { $wm[$f.Name] = $d }
	}
	$aj = ($am | ConvertTo-Json -Compress); $wj = ($wm | ConvertTo-Json -Compress)
	$obj = [ordered]@{ v = 2; shell = 'pwsh'; cwd = $cwd; status = $global:__ksi.status; pipestatus = @()
		duration_ms = $dur; jobs = @(Get-Job -State Running -ErrorAction SilentlyContinue).Count; env = $ev }
	if ($null -ne $global:__ksi.uid) { $obj['uid'] = $global:__ksi.uid }
	if ($aj -ne $global:__ksi.prevA) { $obj['aliases'] = $am; $global:__ksi.prevA = $aj }
	if ($wj -ne $global:__ksi.prevW) { $obj['wrappers'] = $wm; $global:__ksi.prevW = $wj }
	$out += "$esc`_tbr;r;$(__ksi_json $obj)$esc\"
	$global:LASTEXITCODE = $code
	if (-not $ok) { Write-Error 'failure' -ErrorAction Ignore }
	$global:__ksi.error = $global:Error[0]
	$out + $global:__ksi.ps1
}
# Back to the shell's own prompt, as with the native prompt off.
function global:__ksi_leave {
	if (-not $global:__ksi.native) { return }
	$global:__ksi.native = $false
	[Console]::Write("$([char]27)_tbr;q$([char]27)\")
	foreach ($o in $global:__ksi.orig) {
		if ($o.handler) { $o.table[$o.key] = $o.handler }
		elseif ($o.mode) { Remove-PSReadLineKeyHandler -Chord $o.chord -ViMode $o.mode }
		else { Remove-PSReadLineKeyHandler -Chord $o.chord }
	}
	$opt = Get-PSReadLineOption
	$opt.PromptText = $global:__ksi.promptText
	$opt.ExtraPromptLineCount = $global:__ksi.extraLines
	$opt.AddToHistoryHandler = $global:__ksi.addHistory
	__ksi_install_raw
	[Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt()
}
function global:__ksi_install_native {
	$esc = [char]27
	$global:__ksi.native = $true; $global:__ksi.reading = $false
	$global:__ksi.hist = $null; $global:__ksi.exec = $null; $global:__ksi.typed = $null; $global:__ksi.skip = $null
	$global:__ksi.prevA = ''; $global:__ksi.prevW = ''
	$global:__ksi.uid = if ([System.IO.Path]::DirectorySeparatorChar -eq '/') { try { [int](& id -u 2>$null) } catch { $null } } else { $null }
	# The prompt is two rows PSReadLine knows of, and redraws by row (as a
	# Windows console host keeps them): the header's (`tern_header=1`: Tern
	# draws the header there) and the input row, whose frame Tern paints in
	# the blanks left for it (a Windows console writes what its code page
	# lacks as `?`). Clearing a whole row takes Tern's frame off it, so the
	# header's row is cleared before A. PSReadLine draws no prompt again on
	# a resize (`redraw=0`): Tern reflows its rows as any other output.
	$global:__ksi.windows = [System.IO.Path]::DirectorySeparatorChar -eq '\'
	$global:__ksi.ps1 = "$esc[K$esc]133;A;tern_header=1;redraw=0$([char]7)`r`n$esc[K   $esc]133;B$([char]7)"
	# A theme's prompt text (error color) and extra lines would draw over the
	# input row; PSReadLine redraws a two-row prompt from its first row.
	$opt = Get-PSReadLineOption
	$global:__ksi.promptText = $opt.PromptText; $global:__ksi.extraLines = $opt.ExtraPromptLineCount
	$opt.PromptText = $null; $opt.ExtraPromptLineCount = 1
	$global:__ksi.addHistory = $opt.AddToHistoryHandler
	$opt.AddToHistoryHandler = {
		param([string] $line)
		if ($null -ne $global:__ksi.skip -and $line -ceq $global:__ksi.skip) { $global:__ksi.skip = $null; return $false }
		$h = $global:__ksi.addHistory
		if ($null -eq $h) { return $true }
		if ($h -is [scriptblock]) { return (& $h $line) }
		$h.Invoke($line)
	}
	# RS reads as Ctrl+@ on Unix. A Windows console reads it as Ctrl+Shift+6,
	# which PSReadLine names after the keyboard layout's character for it
	# (`Ctrl+^`, `Ctrl+&`); Windows PowerShell's names it `Ctrl+^`.
	$global:__ksi.rs = @('Ctrl+@')
	if ($global:__ksi.windows) {
		$rs = [ConsoleKeyInfo]::new([char]30, [ConsoleKey]::D6, $true, $false, $true)
		$from = $global:__ksi.psrl.from
		$global:__ksi.rs += if ($null -ne $from) { $from.Invoke($null, @($rs)).KeyStr } else { 'Ctrl+^' }
	}
	__ksi_bind_keys
	__ksi_install_readline
	function global:prompt { __ksi_native_prompt }
}
# Binds Enter and RS (and on Windows Ctrl+L) to Tern's handlers in the edit
# mode's key tables, keeping the handlers they had (`orig`).
# `Set-PSReadLineOption -EditMode` builds new tables without them: the
# prompt binds them again when the mode changed.
function global:__ksi_bind_keys {
	$global:__ksi.editMode = (Get-PSReadLineOption).EditMode
	$global:__ksi.orig = @()
	foreach ($t in (__ksi_tables)) {
		foreach ($chord in @('Enter') + $global:__ksi.rs) {
			$o = @{ chord = $chord; mode = $t.mode; table = $t.table; key = $null; handler = $null }
			$kv = __ksi_entry $t.table $chord
			if ($kv) { $o.key = $kv.Key; $o.handler = $kv.Value }
			$global:__ksi.orig += $o
			$block = if ($chord -eq 'Enter') { { param($k, $a) __ksi_accept $k $a } } else {
				[scriptblock]::Create("param(`$k, `$a) __ksi_frame `$k `$a '$chord'")
			}
			if ($t.mode) { Set-PSReadLineKeyHandler -Chord $chord -ViMode $t.mode -ScriptBlock $block }
			else { Set-PSReadLineKeyHandler -Chord $chord -ScriptBlock $block }
		}
		# Windows PowerShell's PSReadLine clears by scrolling its prompt to
		# the top, without drawing it again: after Tern's Clear, which
		# empties the screen first, the header and input row draw again.
		$kv = __ksi_entry $t.table 'Ctrl+l'
		if ($global:__ksi.windows -and $kv -and $kv.Value.BriefDescription -ceq 'ClearScreen') {
			$global:__ksi.orig += @{ chord = 'Ctrl+l'; mode = $t.mode; table = $t.table; key = $kv.Key; handler = $kv.Value }
			$block = {
				param($k, $a)
				[Microsoft.PowerShell.PSConsoleReadLine]::ClearScreen($k, $a)
				[Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt($null, [Console]::WindowTop)
			}
			if ($t.mode) { Set-PSReadLineKeyHandler -Chord 'Ctrl+l' -ViMode $t.mode -ScriptBlock $block }
			else { Set-PSReadLineKeyHandler -Chord 'Ctrl+l' -ScriptBlock $block }
		}
	}
}
# PSReadLine reads each line through this function: whether a prompt is a
# redraw, and where a command starts (after the editor's last row).
function global:__ksi_install_readline {
	$global:__ksi.read3 = @([Microsoft.PowerShell.PSConsoleReadLine].GetMethods() |
		Where-Object { $_.Name -eq 'ReadLine' -and $_.GetParameters().Count -eq 3 }).Count -gt 0
	function global:PSConsoleHostReadLine {
		$lastRunStatus = $?
		Microsoft.PowerShell.Core\Set-StrictMode -Off
		$global:__ksi.reading = $true
		try {
			$line = if ($global:__ksi.read3) {
				[Microsoft.PowerShell.PSConsoleReadLine]::ReadLine($host.Runspace, $ExecutionContext, $lastRunStatus)
			} else {
				[Microsoft.PowerShell.PSConsoleReadLine]::ReadLine($host.Runspace, $ExecutionContext)
			}
		} finally {
			$global:__ksi.reading = $false
		}
		if (($global:__ksi.native -or $global:__ksi.marks) -and $line.Trim()) { [Console]::Write((__ksi_command_start $line)) }
		$line
	}
}
function global:__ksi_command_start([string] $line) {
	$hist = if ($null -ne $global:__ksi.hist) { $global:__ksi.hist } else { $line }
	$global:__ksi.typed = $hist; $global:__ksi.hist = $null
	$pre = ''
	if ($global:__ksi.cursor) { $pre += "$([char]27)[2 q" }
	# One character can occupy 12 URL bytes. Keep OSC below 256 KiB.
	if ($hist.Length -gt 20000) {
		$pre += __ksi_osc '133;C'
	} else {
		$pre += __ksi_title $hist
		$pre += __ksi_osc ('133;C;cmdline_url=' + [Uri]::EscapeDataString($hist))
	}
	$pre
}

if (__ksi_can_native) {
	__ksi_install_native
} else {
	if ($global:__ksi.starting) { [Console]::Write("$([char]27)_tbr;q$([char]27)\") }
	if ((Get-Module PSReadLine) -and (Get-Command PSConsoleHostReadLine -CommandType Function -ErrorAction Ignore)) {
		__ksi_install_readline
	}
	__ksi_install_raw
}
