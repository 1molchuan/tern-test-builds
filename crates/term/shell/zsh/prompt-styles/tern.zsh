# Prompt style "tern": Tern's own look. The bar carries each segment as
# semantic data and the terminal draws it as chips in its theme (the native
# look in crates/term/src/prompt_bar.rs); the input line is `❯`, green, red
# after a failure. The native prompt (../native-prompt) sources this file in
# place of the user's p10k configuration: it sets POWERLEVEL9K_* parameters and
# `_npp_look`.
#
# Left: directory, git. Right: the failed status, the last command's duration
# (from 2s), background jobs, the Python virtualenv, the Node, Rust and Go
# versions of the project the directory is in, user@host (as root or over
# SSH), the time.

# Aliases are off while this file is read (see native-prompt), then as they
# were.
'builtin' 'typeset' -g _npp_style_aliases=${options[aliases]}
'builtin' 'setopt' no_aliases

() {
	emulate -L zsh -o extended_glob -o no_aliases
	typeset -g _npp_look=native

	typeset -g POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(
		dir vcs
		newline
		prompt_char
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=(
		status command_execution_time background_jobs virtualenv
		node_version rust_version go_version context time
		newline
	)
	typeset -g POWERLEVEL9K_MODE=nerdfont-v3

	typeset -g POWERLEVEL9K_VCS_BACKENDS=(git)
	typeset -g POWERLEVEL9K_VCS_MAX_INDEX_SIZE_DIRTY=-1
	typeset -g POWERLEVEL9K_VCS_{STAGED,UNSTAGED,UNTRACKED,CONFLICTED,COMMITS_AHEAD,COMMITS_BEHIND}_MAX_NUM=-1

	typeset -g POWERLEVEL9K_STATUS_EXTENDED_STATES=true
	typeset -g POWERLEVEL9K_STATUS_OK=false
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE=false
	typeset -g POWERLEVEL9K_STATUS_ERROR=true
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL=true
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE=true
	typeset -g POWERLEVEL9K_STATUS_VERBOSE_SIGNAME=false

	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_THRESHOLD=2
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_PRECISION=1
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FORMAT='d h m s'

	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE=true

	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_{LEFT,RIGHT}_DELIMITER=
	typeset -g POWERLEVEL9K_{NODE,RUST,GO}_VERSION_PROJECT_ONLY=true

	typeset -g POWERLEVEL9K_CONTEXT_{DEFAULT,SUDO}_{CONTENT,VISUAL_IDENTIFIER}_EXPANSION=

	typeset -g POWERLEVEL9K_TIME_FORMAT='%D{%H:%M:%S}'
	typeset -g POWERLEVEL9K_TIME_UPDATE_ON_COMMAND=false
}

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
