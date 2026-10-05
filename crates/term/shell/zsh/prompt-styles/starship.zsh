# Prompt style "starship": Starship's default prompt (https://starship.rs, no
# starship.toml), drawn with powerlevel10k parameters. The native prompt
# (../native-prompt) sources this file in place of the user's p10k
# configuration: it sets POWERLEVEL9K_* parameters and `_npp_look`.
#
# Starship's default is two lines after a blank one: the modules, then `❯`.
#
#   stencil/crates/termview on  main [!?⇡] via  v22.11.0 took 2s ✦   (the bar)
#   ❯                                                           (the input line)
#
# Modules, in Starship's order: username and hostname (as root, over SSH or as
# another user), directory (bold cyan, from the git repository's root, at most
# three components, 🔒 when read-only), git branch (bold purple, `HEAD (hash)`
# when detached), git state (`(REBASING)`), git status (bold red, one symbol
# per kind: `=$✘!+?`, then `⇡⇣⇕`), golang, nodejs, python (virtualenv), rust,
# command duration (from 2s), then `❯`: bold green, bold red after a failure,
# `❮` in vi command mode.
#
# Deviations: the jobs module (`✦`) sits at the end of the bar rather than
# before `❯` (the input line holds only the prompt character); python shows
# the virtualenv without the interpreter's version; git status has no renamed
# (`»`) state; language modules show in project trees (files up to the
# repository root), not only in the directory holding the project file;
# hostname is not dimmed; durations round to the second (2.5s is `3s`, not
# `2s`).

# Aliases are off while this file is read (see native-prompt), then as they
# were.
'builtin' 'typeset' -g _npp_style_aliases=${options[aliases]}
'builtin' 'setopt' no_aliases

() {
	emulate -L zsh -o extended_glob -o no_aliases
	typeset -g _npp_look=styled

	typeset -g POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(
		dir vcs go_version node_version virtualenv rust_version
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

	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_{VICMD,VIVIS}_FOREGROUND=2
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OK_{VIINS,VIOWR}_FOREGROUND=2
	typeset -g POWERLEVEL9K_PROMPT_CHAR_ERROR_{VIINS,VIOWR}_FOREGROUND=1
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_{VIINS,VIOWR}_CONTENT_EXPANSION='%B❯'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_{VICMD,VIVIS}_CONTENT_EXPANSION='%B❮'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OVERWRITE_STATE=false

	# The path, and username/hostname before it: see _npp_style_dir.
	typeset -g POWERLEVEL9K_DIR_FOREGROUND=6
	typeset -g POWERLEVEL9K_DIR_CONTENT_EXPANSION='${$((_npp_style_dir()))+${_npp_style_dir_text}}'

	typeset -g POWERLEVEL9K_VCS_BACKENDS=(git)
	typeset -g POWERLEVEL9K_VCS_DISABLE_GITSTATUS_FORMATTING=true
	typeset -g POWERLEVEL9K_VCS_LOADING_TEXT=
	typeset -g POWERLEVEL9K_VCS_MAX_INDEX_SIZE_DIRTY=-1
	typeset -g POWERLEVEL9K_VCS_{STAGED,UNSTAGED,UNTRACKED,CONFLICTED,COMMITS_AHEAD,COMMITS_BEHIND}_MAX_NUM=-1
	typeset -g POWERLEVEL9K_VCS_FOREGROUND=5
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${$((_npp_style_git()))+${_npp_style_git_format}}'

	# Versions without p10k's leading `v`; Starship adds it back.
	typeset -g POWERLEVEL9K_{GO,NODE,RUST}_VERSION_PROJECT_ONLY=true
	typeset -g POWERLEVEL9K_GO_VERSION_FOREGROUND=6
	typeset -g POWERLEVEL9K_GO_VERSION_CONTENT_EXPANSION='%fvia %B%6F🐹 v${P9K_CONTENT#v}'
	typeset -g POWERLEVEL9K_NODE_VERSION_FOREGROUND=2
	typeset -g POWERLEVEL9K_NODE_VERSION_CONTENT_EXPANSION='%fvia %B%2F v${P9K_CONTENT#v}'
	typeset -g POWERLEVEL9K_RUST_VERSION_FOREGROUND=1
	typeset -g POWERLEVEL9K_RUST_VERSION_CONTENT_EXPANSION='%fvia %B%1F🦀 v${P9K_CONTENT#v}'
	typeset -g POWERLEVEL9K_VIRTUALENV_FOREGROUND=3
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_{LEFT,RIGHT}_DELIMITER=
	typeset -g POWERLEVEL9K_VIRTUALENV_CONTENT_EXPANSION='%fvia %B%3F🐍 (${P9K_CONTENT})'

	# `took 1m3s`, from 2s, whole seconds.
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_THRESHOLD=2
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_PRECISION=0
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FORMAT='d h m s'
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FOREGROUND=3
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_CONTENT_EXPANSION='%ftook %B%3F${P9K_CONTENT// }'

	# `✦`, with the count from two jobs.
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE=true
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE_ALWAYS=false
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_FOREGROUND=4
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_CONTENT_EXPANSION='%B✦${P9K_CONTENT}'

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

# Starship's directory module, preceded by its username and hostname modules:
# sets _npp_style_dir_text.
_npp_style_dir() {
	emulate -L zsh -o extended_glob -o no_aliases
	local cwd=${_npp_cwd:-$PWD} text= root= dir
	local -i ssh=0
	[[ -n $SSH_CONNECTION || -n $SSH_CLIENT || -n $SSH_TTY ]] && ssh=1
	if (( ssh || UID == 0 )) || [[ -n $LOGNAME && $LOGNAME != $USER ]]; then
		(( UID == 0 )) && text+='%B%1F' || text+='%B%3F'
		text+='%n%b%f in '
	fi
	(( ssh )) && text+='%B%2F🌐 %m%b%f in '
	# The repository's root: the nearest directory holding .git.
	dir=$cwd
	while [[ ! -e $dir/.git && $dir != / ]]; do
		dir=${dir:h}
	done
	[[ -e $dir/.git ]] && root=$dir
	local p
	if [[ -n $root && $root != / ]]; then
		p=${root:t}${cwd#$root}
	elif [[ $cwd == $HOME || $cwd == $HOME/* ]]; then
		p=\~${cwd#$HOME}
	else
		p=$cwd
	fi
	local -a parts=("${(@s:/:)p}")
	(( $#parts > 3 )) && p=${(j:/:)parts[-3,-1]}
	text+="%B%6F${p//\%/%%}%b"
	[[ -w $cwd ]] || text+='%1F🔒'
	typeset -g _npp_style_dir_text=$text
}
functions -M _npp_style_dir 2>/dev/null

# Starship's git_branch, git_commit, git_state and git_status modules: sets
# _npp_style_git_format.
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
	local res='%fon %B%5F '
	if [[ -n $VCS_STATUS_LOCAL_BRANCH ]]; then
		res+=${VCS_STATUS_LOCAL_BRANCH//\%/%%}%b
	else
		res+="HEAD%b %B%2F(${VCS_STATUS_COMMIT[1,7]})%b"
	fi
	if [[ -n $VCS_STATUS_ACTION ]]; then
		local state
		case $VCS_STATUS_ACTION in
			merge*) state=MERGING;;
			rebase*) state=REBASING;;
			cherry*) state=CHERRY-PICKING;;
			revert*) state=REVERTING;;
			bisect*) state=BISECTING;;
			am*) state=AM;;
			*) state=${(U)VCS_STATUS_ACTION//\%/%%};;
		esac
		res+=" %f(%B%3F$state%b%f)"
	fi
	local s=
	(( VCS_STATUS_NUM_CONFLICTED )) && s+='='
	(( VCS_STATUS_STASHES )) && s+='$'
	local -i del=$(( ${VCS_STATUS_NUM_STAGED_DELETED:-0} + ${VCS_STATUS_NUM_UNSTAGED_DELETED:-0} ))
	(( del )) && s+='✘'
	(( VCS_STATUS_NUM_UNSTAGED > ${VCS_STATUS_NUM_UNSTAGED_DELETED:-0} )) && s+='!'
	(( VCS_STATUS_NUM_STAGED > ${VCS_STATUS_NUM_STAGED_DELETED:-0} )) && s+='+'
	(( VCS_STATUS_NUM_UNTRACKED )) && s+='?'
	if (( VCS_STATUS_COMMITS_AHEAD && VCS_STATUS_COMMITS_BEHIND )); then
		s+='⇕'
	elif (( VCS_STATUS_COMMITS_AHEAD )); then
		s+='⇡'
	elif (( VCS_STATUS_COMMITS_BEHIND )); then
		s+='⇣'
	fi
	[[ -n $s ]] && res+=" %B%1F[$s]%b"
	typeset -g _npp_style_git_format=$res
}
functions -M _npp_style_git 2>/dev/null

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
