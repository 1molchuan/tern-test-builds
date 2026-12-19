# `ssh` for the nushell integration: carries the terminal's terminfo entry to
# the host (see ../ssh/ssh.sh). The terminal has nu read this file after
# tern-integration.nu, on Unix and unless KITTY_SHELL_INTEGRATION has
# no-ssh, so it stands in for an `ssh` the user's own files define.

const __tern_ssh_script = path self ../ssh/ssh.sh

def --wrapped ssh [...args] {
	if ($__tern_ssh_script | path exists) {
		^sh $__tern_ssh_script ...$args
	} else {
		^ssh ...$args
	}
}
