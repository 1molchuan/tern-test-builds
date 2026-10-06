# The PowerShell half of the terminal's shell integration, for Windows
# PowerShell 5.1 and PowerShell 7 (pwsh) on any system.
#
# The terminal starts PowerShell with `-NoExit -Command`, naming this file in
# KITTY_POWERSHELL_SCRIPT. The command runs once the user's profiles have been
# read, so the prompt they set up is the one wrapped. It reads this file as text
# and runs it as a script block rather than as a script, so the execution policy
# does not stand in the way.
#
# What is written to the terminal:
#
#   OSC 133;A          the prompt is starting
#   OSC 133;B          the prompt has been printed
#   OSC 133;C          a command is starting; its output follows (PSReadLine)
#   OSC 133;D;<status> a command finished with <status>
#   OSC 7              the working directory, as a file:// URL; a drive path is
#                      file://host/C:/dir, and only file system locations count
#   OSC 2              the window title: the directory, or the running command
#   CSI 5 SP q         the cursor is a bar while the prompt is up
#   CSI 2 SP q         the cursor is a block while a command runs
#
# `ssh` becomes a function that carries the terminal's terminfo entry to the
# host (see ../ssh/ssh.sh), unless the profiles defined one. Windows has no sh
# to run that with, and its ssh shares no connections: there, ssh runs with
# TERM=xterm-256color when TERM's entry is the terminal's own (in TERMINFO),
# which hosts don't have.
#
# KITTY_SHELL_INTEGRATION turns each group off with no-prompt-mark, no-cwd,
# no-title, no-cursor and no-ssh.

$global:__ksi = @{
	marks   = $true
	cwd     = $true
	title   = $true
	cursor  = $true
	# The id of the last command in the session's history, to tell a prompt
	# after a command from one after an empty line; none before the first
	# prompt, whose history holds the command that ran this file.
	history = $null
	host    = if ($env:COMPUTERNAME) { $env:COMPUTERNAME } else { [System.Net.Dns]::GetHostName() }
	prompt  = $function:prompt
	readline = $null
	# The LocationChangedAction there was before ours, which ours runs first.
	location = $null
	# Whether to wrap ssh, and the script that does it.
	ssh     = $true
	sshScript = if ($env:KITTY_POWERSHELL_SCRIPT) {
		[System.IO.Path]::GetFullPath([System.IO.Path]::Combine(
			[System.IO.Path]::GetDirectoryName($env:KITTY_POWERSHELL_SCRIPT), '..', 'ssh', 'ssh.sh'))
	}
}
foreach ($flag in -split "$env:KITTY_SHELL_INTEGRATION") {
	switch ($flag) {
		'no-prompt-mark' { $global:__ksi.marks = $false }
		'no-cwd' { $global:__ksi.cwd = $false }
		'no-title' { $global:__ksi.title = $false }
		'no-cursor' { $global:__ksi.cursor = $false }
		'no-ssh' { $global:__ksi.ssh = $false }
	}
}
Remove-Item Env:KITTY_SHELL_INTEGRATION, Env:KITTY_POWERSHELL_SCRIPT -ErrorAction SilentlyContinue

# An OSC sequence with its BEL terminator.
function global:__ksi_osc([string] $body) {
	"$([char]27)]$body$([char]7)"
}

# The window title sequence for `text`, without its control characters.
function global:__ksi_title([string] $text) {
	if (-not $global:__ksi.title) { return '' }
	__ksi_osc ('2;' + ($text -replace '[\x00-\x1F\x7F]', ''))
}

# The working directory as an OSC 7 sequence, or nothing outside the file system.
function global:__ksi_cwd {
	if (-not $global:__ksi.cwd) { return '' }
	$location = $executionContext.SessionState.Path.CurrentLocation
	if ($location.Provider.Name -ne 'FileSystem') { return '' }
	$path = $location.ProviderPath
	if ([System.IO.Path]::DirectorySeparatorChar -eq '\') {
		# C:\dir becomes /C:/dir and \\server\share //server/share.
		$path = $path.Replace('\', '/')
		if (-not $path.StartsWith('/')) { $path = '/' + $path }
	}
	$url = [Uri]::EscapeDataString($path).Replace('%2F', '/')
	__ksi_osc "7;file://$($global:__ksi.host)$url"
}

# PowerShell 7 calls LocationChangedAction the moment the location changes, so
# `cd dir; program` reports `dir` before the program starts rather than once it
# is done. Windows PowerShell 5.1 has no such hook and reports at the prompt.
if ($ExecutionContext.InvokeCommand.PSObject.Properties['LocationChangedAction']) {
	$global:__ksi.location = $ExecutionContext.InvokeCommand.LocationChangedAction
	$ExecutionContext.InvokeCommand.LocationChangedAction = {
		param($source, $change)
		if ($global:__ksi.location) { $global:__ksi.location.Invoke($source, $change) }
		[Console]::Write((__ksi_cwd))
	}
}

function global:prompt {
	$ok = $?
	$code = $global:LASTEXITCODE
	Set-StrictMode -Off
	$esc = [char]27
	$out = ''
	$entry = Get-History -Count 1
	$id = if ($entry) { $entry.Id } else { 0 }
	if ($null -ne $global:__ksi.history -and $id -ne $global:__ksi.history -and $global:__ksi.marks) {
		$status = if ($ok) { 0 } elseif ($code -is [int] -and $code -ne 0) { $code } else { 1 }
		$out += __ksi_osc "133;D;$status"
	}
	$global:__ksi.history = $id
	if ($global:__ksi.marks) { $out += __ksi_osc '133;A' }
	$out += __ksi_cwd
	$out += __ksi_title $executionContext.SessionState.Path.CurrentLocation.Path
	if ($global:__ksi.cursor) { $out += "$esc[5 q" }
	# The user's prompt sees the status of the command the way it ended.
	$global:LASTEXITCODE = $code
	if (-not $ok) { Write-Error 'failure' -ErrorAction Ignore }
	$out += -join $global:__ksi.prompt.Invoke()
	if ($global:__ksi.marks) { $out += __ksi_osc '133;B' }
	$out
}

# PSReadLine reads each command line through this function: the line is
# reported as it is accepted, before PowerShell runs it.
if (Get-Command PSConsoleHostReadLine -CommandType Function -ErrorAction SilentlyContinue) {
	$global:__ksi.readline = $function:PSConsoleHostReadLine
	function global:PSConsoleHostReadLine {
		Set-StrictMode -Off
		$line = -join $global:__ksi.readline.Invoke()
		# Whatever goes wrong reporting the line, the line itself must get through
		# (.NET Framework's EscapeDataString refuses one over 32766 characters).
		if ($line.Trim()) {
			try {
				$out = ''
				if ($global:__ksi.marks) {
					$out += __ksi_osc ('133;C;cmdline_url=' + [Uri]::EscapeDataString($line))
				}
				$out += __ksi_title $line
				if ($global:__ksi.cursor) { $out += "$([char]27)[2 q" }
				[Console]::Write($out)
			} catch {}
		}
		$line
	}
}

# ssh through ssh.sh where there is a sh, else (Windows) with TERM replaced by
# one hosts know when TERM's entry is the terminal's own.
if ($global:__ksi.ssh -and -not (Get-Command ssh -CommandType Function, Alias -ErrorAction SilentlyContinue)) {
	function global:ssh {
		$script = $global:__ksi.sshScript
		if ([System.IO.Path]::DirectorySeparatorChar -eq '/' -and $script -and [System.IO.File]::Exists($script)) {
			& sh $script @args
			return
		}
		$exe = Get-Command ssh -CommandType Application -ErrorAction Stop | Select-Object -First 1
		$term = $env:TERM
		if (-not ($term -and $env:TERMINFO -and
			[System.IO.File]::Exists([System.IO.Path]::Combine($env:TERMINFO, $term.Substring(0, 1), $term)))) {
			& $exe @args
			return
		}
		$env:TERM = 'xterm-256color'
		try {
			& $exe -o 'SendEnv COLORTERM TERM_PROGRAM TERM_PROGRAM_VERSION' @args
		} finally {
			$env:TERM = $term
		}
	}
}
