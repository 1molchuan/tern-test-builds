# Prompt style "spaceship": spaceship-prompt's defaults
# (https://spaceship-prompt.sh, no configuration), drawn with powerlevel10k
# parameters. The native prompt (../native-prompt) sources this file in place
# of the user's p10k configuration: it sets POWERLEVEL9K_* parameters and
# `_npp_look`.
#
# Spaceship's default is two lines after a blank one: the sections, then `➜`.
#
#   stencil/crates/termview on  main [⇡!?] via ⬢ v22.11.0 took 2.3s ✦   (the bar)
#   ➜                                                            (the input line)
#
# Sections, in Spaceship's order, all bold, each but the first after its
# prefix (`in`, `at`, `on`, `via`, `took`): user (yellow; as root, over SSH or
# as another user), dir (cyan, from the git repository's root, else at most
# three components, a red lock when read-only), host (green, over SSH), git
# (branch magenta, status red: `[⇡!?]` in Spaceship's order), node (`⬢`, green),
# golang (`🐹`, cyan), rust (`🦀`, red), venv (blue), exec_time (yellow, from
# 2s, tenths), jobs (`✦`, blue), then `➜`: green, red after a failure.
#
# Deviations: the jobs section sits at the end of the bar rather than before
# `➜` (the input line holds only the prompt character); git status has no
# renamed (`»`) state; language sections show in project trees (files up to the
# repository root).

# Aliases are off while this file is read (see native-prompt), then as they
# were.
'builtin' 'typeset' -g _npp_style_aliases=${options[aliases]}
'builtin' 'setopt' no_aliases

() {
	emulate -L zsh -o extended_glob -o no_aliases
	typeset -g _npp_look=styled

	typeset -g POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(
		dir vcs node_version go_version rust_version virtualenv
		command_execution_time background_jobs
		newline
		prompt_char
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=()

	typeset -g POWERLEVEL9K_MODE=nerdfont-v3
	typeset -g POWERLEVEL9K_ICON_PADDING=none
	typeset -g POWERLEVEL9K_BACKGROUND=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_{LEFT,RIGHT}_WHITESPACE=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SUBSEGMENT_SEPARATOR=' '
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SEGMENT_SEPARATOR=
	typeset -g POWERLEVEL9K_VISUAL_IDENTIFIER_EXPANSION=
	typeset -g POWERLEVEL9K_PROMPT_ADD_NEWLINE=true
	typeset -g POWERLEVEL9K_MULTILINE_{FIRST,NEWLINE,LAST}_PROMPT_{PREFIX,SUFFIX}=

	typeset -g POWERLEVEL9K_PROMPT_CHAR_OK_{VIINS,VICMD,VIVIS,VIOWR}_FOREGROUND=2
	typeset -g POWERLEVEL9K_PROMPT_CHAR_ERROR_{VIINS,VICMD,VIVIS,VIOWR}_FOREGROUND=1
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_{VIINS,VICMD,VIVIS,VIOWR}_CONTENT_EXPANSION='%B➜'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OVERWRITE_STATE=false

	# The user, dir and host sections: see _npp_style_dir.
	typeset -g POWERLEVEL9K_DIR_FOREGROUND=6
	typeset -g POWERLEVEL9K_DIR_CONTENT_EXPANSION='${$((_npp_style_dir()))+${_npp_style_dir_text}}'

	typeset -g POWERLEVEL9K_VCS_BACKENDS=(git)
	typeset -g POWERLEVEL9K_VCS_DISABLE_GITSTATUS_FORMATTING=true
	typeset -g POWERLEVEL9K_VCS_LOADING_TEXT=
	typeset -g POWERLEVEL9K_VCS_MAX_INDEX_SIZE_DIRTY=-1
	typeset -g POWERLEVEL9K_VCS_{STAGED,UNSTAGED,UNTRACKED,CONFLICTED,COMMITS_AHEAD,COMMITS_BEHIND}_MAX_NUM=-1
	typeset -g POWERLEVEL9K_VCS_FOREGROUND=5
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${$((_npp_style_git()))+${_npp_style_git_format}}'

	# Versions without p10k's leading `v`; Spaceship adds it back.
	typeset -g POWERLEVEL9K_{GO,NODE,RUST}_VERSION_PROJECT_ONLY=true
	typeset -g POWERLEVEL9K_NODE_VERSION_FOREGROUND=2
	typeset -g POWERLEVEL9K_NODE_VERSION_CONTENT_EXPANSION='%f%Bvia %b%B%2F⬢ v${P9K_CONTENT#v}'
	typeset -g POWERLEVEL9K_GO_VERSION_FOREGROUND=6
	typeset -g POWERLEVEL9K_GO_VERSION_CONTENT_EXPANSION='%f%Bvia %b%B%6F🐹 v${P9K_CONTENT#v}'
	typeset -g POWERLEVEL9K_RUST_VERSION_FOREGROUND=1
	typeset -g POWERLEVEL9K_RUST_VERSION_CONTENT_EXPANSION='%f%Bvia %b%B%1F🦀 v${P9K_CONTENT#v}'
	typeset -g POWERLEVEL9K_VIRTUALENV_FOREGROUND=4
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_{LEFT,RIGHT}_DELIMITER=
	typeset -g POWERLEVEL9K_VIRTUALENV_CONTENT_EXPANSION='%f%Bvia %b%B%4F${P9K_CONTENT}'

	# `took 2.3s`, from 2s.
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_THRESHOLD=2
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_PRECISION=1
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FORMAT='d h m s'
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FOREGROUND=3
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_CONTENT_EXPANSION='%f%Btook %b%B%3F${P9K_CONTENT}'

	# `✦`, with the count from two jobs.
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE=true
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE_ALWAYS=false
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_FOREGROUND=4
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_CONTENT_EXPANSION='%B✦${P9K_CONTENT}'

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

# Spaceship's user, dir and host sections: sets _npp_style_dir_text.
_npp_style_dir() {
	emulate -L zsh -o extended_glob -o no_aliases
	local cwd=${_npp_cwd:-$PWD} text= root= dir
	local -i ssh=0
	[[ -n $SSH_CONNECTION ]] && ssh=1
	if (( ssh || UID == 0 )) || [[ -n $LOGNAME && $LOGNAME != $USER ]]; then
		(( UID == 0 )) && text+='%B%1F' || text+='%B%3F'
		text+='%n%b%f %Bin %b'
	fi
	# The repository's root: the nearest directory holding .git.
	dir=$cwd
	while [[ ! -e $dir/.git && $dir != / ]]; do
		dir=${dir:h}
	done
	[[ -e $dir/.git ]] && root=$dir
	local p
	if [[ -n $root && $root != / ]]; then
		p=${root:t}${cwd#$root}
		[[ $root:h == / ]] && p=/$p
		p=${p//\%/%%}
	else
		p='%3~'
	fi
	text+="%B%6F$p%b%f"
	[[ -w $cwd ]] || text+='%B%1F %b%f'
	(( ssh )) && text+=' %Bat %b%B%2F%m%b%f'
	typeset -g _npp_style_dir_text=$text
}
functions -M _npp_style_dir 2>/dev/null

# Spaceship's git section (git_branch, git_status): sets _npp_style_git_format.
_npp_style_git() {
	emulate -L zsh -o no_aliases
	if [[ -n $P9K_CONTENT ]]; then
		typeset -g _npp_style_git_format=$P9K_CONTENT
		return
	fi
	# Nothing known yet (the first status is loading).
	if [[ -z $VCS_STATUS_LOCAL_BRANCH$VCS_STATUS_COMMIT ]]; then
		typeset -g _npp_style_git_format=
		return
	fi
	local res='%f%Bon %b%B%5F '
	if [[ -n $VCS_STATUS_LOCAL_BRANCH ]]; then
		res+=${VCS_STATUS_LOCAL_BRANCH//\%/%%}
	else
		res+=${VCS_STATUS_COMMIT[1,7]}
	fi
	res+='%b%f'
	local s=
	if (( VCS_STATUS_COMMITS_AHEAD && VCS_STATUS_COMMITS_BEHIND )); then
		s+='⇕'
	elif (( VCS_STATUS_COMMITS_AHEAD )); then
		s+='⇡'
	elif (( VCS_STATUS_COMMITS_BEHIND )); then
		s+='⇣'
	fi
	(( VCS_STATUS_NUM_CONFLICTED )) && s+='='
	(( VCS_STATUS_STASHES )) && s+='$'
	(( ${VCS_STATUS_NUM_STAGED_DELETED:-0} + ${VCS_STATUS_NUM_UNSTAGED_DELETED:-0} )) && s+='✘'
	(( VCS_STATUS_NUM_UNSTAGED > ${VCS_STATUS_NUM_UNSTAGED_DELETED:-0} )) && s+='!'
	(( VCS_STATUS_NUM_STAGED > ${VCS_STATUS_NUM_STAGED_DELETED:-0} )) && s+='+'
	(( VCS_STATUS_NUM_UNTRACKED )) && s+='?'
	[[ -n $s ]] && res+="%B%1F [$s]%b%f"
	typeset -g _npp_style_git_format=$res
}
functions -M _npp_style_git 2>/dev/null

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
