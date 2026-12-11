# Tern's PowerShell integration: 3-opcode bridge (`tbr;`) + minimal OSC 133/7 fallback.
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
			$cmdlet = $null -ne $fail -and -not [object]::ReferenceEquals($fail, $global:__ksi.error) -and
				-not ($fail.Exception -and $fail.Exception.GetType().Name -eq 'NativeCommandExitException')
			$global:__ksi.status = if ($ok) { 0 } elseif ($code -is [int] -and $code -ne 0 -and ($code -ne $global:__ksi.code -or -not $cmdlet)) { $code } else { 1 }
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
function global:__ksi_read_line([bool] $isUnix) {
	if ($isUnix) {
		& stty -echo 2>$null
		try { return [Console]::In.ReadLine() } finally { & stty echo 2>$null }
	}
	$sb = [System.Text.StringBuilder]::new()
	while ($true) {
		$k = [Console]::ReadKey($true)
		if ($k.Key -eq [ConsoleKey]::Enter -or $k.KeyChar -eq "`r" -or $k.KeyChar -eq "`n") { return $sb.ToString() }
		if (($k.Modifiers -band [ConsoleModifiers]::Control) -and $k.Key -eq [ConsoleKey]::D -and $sb.Length -eq 0) { return $null }
		if (($k.Modifiers -band [ConsoleModifiers]::Control) -and $k.Key -eq [ConsoleKey]::C) { $sb.Clear() | Out-Null; continue }
		if (($k.Modifiers -band [ConsoleModifiers]::Control) -and $k.Key -eq [ConsoleKey]::D6 -and $k.KeyChar -eq [char]0) { $null = $sb.Append([char]30) }
		elseif ($k.KeyChar -ne [char]0) { $null = $sb.Append($k.KeyChar) }
	}
}

$__bridge = $global:__ksi.bridge -and -not [Console]::IsInputRedirected -and -not [Console]::IsOutputRedirected -and
	-not $env:TMUX -and -not $env:STY -and -not $env:ZELLIJ
if (-not $__bridge) {
	__ksi_install_raw
	return
}

$__unix = [System.IO.Path]::DirectorySeparatorChar -eq '/'
$__esc = [char]27; $__rs = [char]30; $__st = 0; $__dur = 0; $__prevA = ''; $__prevW = ''; $__first = $true
$__uid = if ($__unix) { try { [int](& id -u 2>$null) } catch { $null } } else { $null }
while ($true) {
	$cwd = $executionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath
	$hdr = (__ksi_cwd) + (__ksi_title $cwd)
	if ($global:__ksi.cursor) { $hdr += "$__esc[5 q" }
	if ($global:__ksi.marks) { $hdr += __ksi_osc '133;A' }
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
	$obj = [ordered]@{ v = 1; shell = 'pwsh'; cwd = $cwd; status = $__st; duration_ms = $__dur; jobs = @(Get-Job -State Running -ErrorAction SilentlyContinue).Count; env = $ev }
	if ($null -ne $__uid) { $obj['uid'] = $__uid }
	if ($aj -ne $__prevA) { $obj['aliases'] = $am; $__prevA = $aj }
	if ($wj -ne $__prevW) { $obj['wrappers'] = $wm; $__prevW = $wj }
	[Console]::Write($hdr + "$__esc`_tbr;r;$($obj | ConvertTo-Json -Compress -Depth 3)$__esc\")
	if ($__first -and $__unix) { $__first = $false; try { $null = [Console]::CursorLeft } catch {} }
	$flags = ''; $hist = ''; $cmd = ''
	while ($true) {
		$line = __ksi_read_line $__unix
		if ($null -eq $line) { exit $__st }
		$line = $line.TrimEnd("`r")
		if ($line -eq "$__rs`E") { __ksi_install_raw; return }
		if ($line.StartsWith("$__rs`C`t")) {
			$p = $line.Split("`t", 4)
			$cl = __ksi_unesc $p[3]; $cur = [Math]::Min([int]$p[2], $cl.Length)
			$items = @(); $more = $false
			try {
				$ms = (TabExpansion2 -inputScript $cl -cursorColumn $cur).CompletionMatches
				foreach ($m in $ms) {
					if ($items.Count -ge 200) { $more = $true; break }
					$items += @{ w = $m.CompletionText; d = $m.ToolTip }
				}
			} catch {}
			$cobj = [ordered]@{ id = [int64]$p[1]; items = $items; more = $more }
			[Console]::Write("$__esc`_tbr;c;$($cobj | ConvertTo-Json -Compress -Depth 3)$__esc\")
			continue
		}
		if ($line.StartsWith("$__rs`R`t")) {
			$p = $line.Split("`t", 4)
			$flags = $p[1]; $hist = __ksi_unesc $p[2]; $cmd = __ksi_unesc $p[3]
		} else {
			$flags = ''; $hist = $line; $cmd = $line
		}
		break
	}
	if ($flags -notlike '*h*' -and $hist) {
		try { [Microsoft.PowerShell.PSConsoleReadLine]::AddToHistory($hist) } catch {}
	}
	$pre = ''
	if ($global:__ksi.cursor) { $pre += "$__esc[2 q" }
	$pre += __ksi_title $hist
	if ($global:__ksi.marks) { $pre += __ksi_osc ('133;C;cmdline_url=' + [Uri]::EscapeDataString($hist)) }
	[Console]::Write($pre)
	$sw = [System.Diagnostics.Stopwatch]::StartNew()
	$prevCode = $global:LASTEXITCODE; $prevErr = $global:Error[0]
	try { Invoke-Expression $cmd | Out-Default } catch { $_ | Out-Default }
	$ok = $?; $sw.Stop(); $__dur = [int64]$sw.ElapsedMilliseconds
	$code = $global:LASTEXITCODE; $fail = $global:Error[0]
	$cmdlet = $null -ne $fail -and -not [object]::ReferenceEquals($fail, $prevErr) -and
		-not ($fail.Exception -and $fail.Exception.GetType().Name -eq 'NativeCommandExitException')
	$__st = if ($ok) { 0 } elseif ($code -is [int] -and $code -ne 0 -and ($code -ne $prevCode -or -not $cmdlet)) { $code } else { 1 }
	if ($global:__ksi.marks) { [Console]::Write((__ksi_osc "133;D;$__st")) }
}
