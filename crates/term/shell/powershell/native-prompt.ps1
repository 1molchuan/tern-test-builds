# Tern's native prompt for Windows PowerShell 5.1 and PowerShell 7: the
# terminal draws the prompt in a preset style (the bar above the prompt, the
# prompt character, the spacing) and computes what the bar shows itself; the
# shell reports only what the shell alone knows, and its prompt is blank
# columns.
#
# kitty-integration.ps1, next to this file, runs it with the values of
# TERN_PROMPT_COLUMNS and TERN_PROMPT_ENV when KITTY_SHELL_INTEGRATION asks
# for a preset (native-prompt=<style>). From then on, at every prompt from the
# first one on and whatever prompt the profiles set up (oh-my-posh, starship,
# posh-git), the integration's prompt function writes the shell's state before
# the prompt:
#
#   APC npp;s;<json> ST  {"status":1,"duration_ms":2300,"jobs":0,"uid":501,
#                        "env":{"HOME":"/Users/can",...}}: the next prompt's
#                        state, which the terminal keeps for
#   OSC 133;A ...        the prompt's start (and the integration's reports)
#   <columns>            blank, for the prompt character the terminal draws
#   OSC 133;B
#
# and returns the prompt from OSC 133;A on. PSReadLine redraws the prompt
# that is up from that string alone, which the terminal takes for the same
# prompt. The state costs no program runs: the status (the integration's),
# how long the command line took (its history entry; absent when none ran),
# the background jobs that run, the uid (read once) and the environment
# variables TERN_PROMPT_ENV names that are set.
#
# Arguments: how many columns the prompt leaves blank for the terminal
# (TERN_PROMPT_COLUMNS), and the names of the environment variables to report,
# colon-separated (TERN_PROMPT_ENV).

param([string] $Columns, [string] $Names)

# Whatever strict mode the profile chose is not this file's.
Set-StrictMode -Off

$blank = 0
$null = [int]::TryParse($Columns, [ref] $blank)

# The effective uid, 0 for root. Windows has none: an elevated administrator
# counts as root, anyone else as unknown. Elsewhere `id -u` tells, asked once
# (.NET has no getuid) and not as a native command, which would set
# $LASTEXITCODE.
$uid = $null
if ([System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Win32NT) {
	try {
		$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
		$principal = [System.Security.Principal.WindowsPrincipal] $identity
		if ($principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) { $uid = 0 }
	} catch {}
} else {
	$process = $null
	try {
		$info = [System.Diagnostics.ProcessStartInfo]::new('id', '-u')
		$info.UseShellExecute = $false
		# All three streams its own: it leaves the terminal alone.
		$info.RedirectStandardInput = $true
		$info.RedirectStandardOutput = $true
		$info.RedirectStandardError = $true
		$process = [System.Diagnostics.Process]::Start($info)
		$process.StandardInput.Close()
		$out = $process.StandardOutput.ReadToEnd()
		$process.WaitForExit()
		$value = [uint32] 0
		if ($process.ExitCode -eq 0 -and [uint32]::TryParse($out.Trim(), [ref] $value)) { $uid = $value }
	} catch {
	} finally {
		if ($process) { $process.Dispose() }
	}
}

# PSReadLine's options, which each prompt sets for its own (see __npp_state).
$options = $null
if ($global:__ksi.readline) {
	try { $options = Get-PSReadLineOption } catch {}
}

$global:__npp = @{
	blank   = ' ' * [System.Math]::Max(0, $blank)
	uid     = $uid
	names   = @($Names.Split([char[]] ':', [System.StringSplitOptions]::RemoveEmptyEntries))
	options = $options
	special = [regex] '[\x00-\x1f"\\]'
	escape  = [System.Text.RegularExpressions.MatchEvaluator] { param($m) '\u{0:x4}' -f [int] $m.Value[0] }
}

# The `s` message with the state of a new prompt: `ran` tells whether a
# command line ran since the last prompt, which `entry` (its history entry)
# describes.
function global:__npp_state([bool] $ran, $entry) {
	Set-StrictMode -Off
	$n = $global:__npp
	# Whatever fails here is not the user's to see in $Error.
	$failure = $global:Error[0]
	if ($n.options) {
		try {
			# PSReadLine redraws a prompt from as many lines above its own as a
			# profile's prompt had (this one has none), and on a parse error
			# repaints in red the text it was told ends the prompt, over the
			# columns the terminal draws in.
			$n.options.ExtraPromptLineCount = 0
			if ($n.options.PromptText) { $n.options.PromptText = '' }
		} catch {}
	}
	$json = '{"status":' + $global:__ksi.status
	if ($ran) {
		$ms = [long] [System.Math]::Max(0, ($entry.EndExecutionTime - $entry.StartExecutionTime).TotalMilliseconds)
		$json += ',"duration_ms":' + $ms
	}
	# Jobs that run, but not the event subscriptions (Register-EngineEvent's
	# -Action, which profiles use), which run from their first event on.
	$jobs = 0
	foreach ($job in Get-Job -State Running -ErrorAction Ignore) {
		if ($job -isnot [System.Management.Automation.PSEventJob]) { $jobs++ }
	}
	$json += ',"jobs":' + $jobs
	if ($null -ne $n.uid) { $json += ',"uid":' + $n.uid }
	$vars = foreach ($name in $n.names) {
		$value = [System.Environment]::GetEnvironmentVariable($name)
		# Windows sets no HOME: PowerShell's own is the user's profile.
		if ($null -eq $value -and $name -eq 'HOME' -and $HOME) { $value = $HOME }
		if ($null -ne $value) { (__npp_str $name) + ':' + (__npp_str $value) }
	}
	$json += ',"env":{' + ($vars -join ',') + '}}'
	while ($global:Error.Count -and -not [object]::ReferenceEquals($global:Error[0], $failure)) {
		$global:Error.RemoveAt(0)
	}
	"$([char]27)_npp;s;$json$([char]27)\"
}

# `text` as a JSON string.
function global:__npp_str([string] $text) {
	'"' + $global:__npp.special.Replace($text, $global:__npp.escape) + '"'
}
