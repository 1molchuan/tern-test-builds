# Prompt style "lean": powerlevel10k's wizard style "lean" (config/p10k-lean.zsh)
# with the answers nerdfont-v3, 256 colors, current time (24h), two lines,
# disconnected, no frame, sparse, many icons, concise, no transient prompt. The
# native prompt (../native-prompt) sources this file in place of the user's
# p10k configuration: it sets POWERLEVEL9K_* parameters and `_npp_look`.
#
#     ~/work/stencil/crates/termview   main ⇡2 !2 ?1        22.11.0  10:42:31
#   ❯
#
# A failed command shows only in the prompt character's color (the status
# segment shows signals and pipelines), a duration from 3s.
#
# The right side keeps the wizard's elements that need nothing but the shell's
# environment and the project's files; tool-specific ones (asdf, pyenv, nvm,
# cloud contexts, …) are left out.
#
# Derived from powerlevel10k's config/p10k-lean.zsh:
#
# Copyright (c) 2009-2014 Robby Russell and contributors (see https://github.com/robbyrussell/oh-my-zsh/contributors)
# Copyright (c) 2014-2017 Ben Hilburn <bhilburn@gmail.com>
# Copyright (c) 2019 Roman Perepelitsa <roman.perepelitsa@gmail.com> and contributors (see https://github.com/romkatv/powerlevel10k/contributors)
#
# MIT LICENSE
#
# Permission is hereby granted, free of charge, to any person obtaining a copy of
# this software and associated documentation files (the "Software"), to deal in
# the Software without restriction, including without limitation the rights to
# use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
# the Software, and to permit persons to whom the Software is furnished to do so,
# subject to the following conditions:
#
# The above copyright notice and this permission notice shall be included in all
# copies or substantial portions of the Software.
#
# THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
# IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
# FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
# COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
# IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
# CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

# Aliases are off while this file is read (see native-prompt), then as they
# were.
'builtin' 'typeset' -g _npp_style_aliases=${options[aliases]}
'builtin' 'setopt' no_aliases

() {
	emulate -L zsh -o extended_glob -o no_aliases
	typeset -g _npp_look=styled

	typeset -g POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(
		os_icon dir vcs
		newline
		prompt_char
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=(
		status command_execution_time background_jobs direnv virtualenv anaconda
		node_version go_version rust_version context time
		newline
	)

	typeset -g POWERLEVEL9K_MODE=nerdfont-v3
	typeset -g POWERLEVEL9K_ICON_PADDING=none
	typeset -g POWERLEVEL9K_BACKGROUND=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_{LEFT,RIGHT}_WHITESPACE=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SUBSEGMENT_SEPARATOR=' '
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SEGMENT_SEPARATOR=
	typeset -g POWERLEVEL9K_ICON_BEFORE_CONTENT=true
	typeset -g POWERLEVEL9K_PROMPT_ADD_NEWLINE=true

	typeset -g POWERLEVEL9K_MULTILINE_{FIRST,NEWLINE,LAST}_PROMPT_{PREFIX,SUFFIX}=
	typeset -g POWERLEVEL9K_LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL=
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_LAST_SEGMENT_END_SYMBOL=
	typeset -g POWERLEVEL9K_SHOW_RULER=false
	typeset -g POWERLEVEL9K_MULTILINE_FIRST_PROMPT_GAP_CHAR=' '

	typeset -g POWERLEVEL9K_OS_ICON_FOREGROUND=

	typeset -g POWERLEVEL9K_PROMPT_CHAR_OK_{VIINS,VICMD,VIVIS,VIOWR}_FOREGROUND=76
	typeset -g POWERLEVEL9K_PROMPT_CHAR_ERROR_{VIINS,VICMD,VIVIS,VIOWR}_FOREGROUND=196
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VIINS_CONTENT_EXPANSION='❯'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VICMD_CONTENT_EXPANSION='❮'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VIVIS_CONTENT_EXPANSION='V'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VIOWR_CONTENT_EXPANSION='▶'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OVERWRITE_STATE=true
	typeset -g POWERLEVEL9K_PROMPT_CHAR_LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL=''
	typeset -g POWERLEVEL9K_PROMPT_CHAR_LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL=

	typeset -g POWERLEVEL9K_DIR_FOREGROUND=31
	typeset -g POWERLEVEL9K_SHORTEN_STRATEGY=truncate_to_unique
	typeset -g POWERLEVEL9K_SHORTEN_DELIMITER=
	typeset -g POWERLEVEL9K_DIR_SHORTENED_FOREGROUND=103
	typeset -g POWERLEVEL9K_DIR_ANCHOR_FOREGROUND=39
	typeset -g POWERLEVEL9K_DIR_ANCHOR_BOLD=true
	local anchor_files=(
		.bzr .citc .git .hg .node-version .python-version .go-version .ruby-version
		.lua-version .java-version .perl-version .php-version .tool-versions .mise.toml
		.shorten_folder_marker .svn .terraform CVS Cargo.toml composer.json go.mod
		package.json stack.yaml
	)
	typeset -g POWERLEVEL9K_SHORTEN_FOLDER_MARKER="(${(j:|:)anchor_files})"
	typeset -g POWERLEVEL9K_DIR_TRUNCATE_BEFORE_MARKER=false
	typeset -g POWERLEVEL9K_SHORTEN_DIR_LENGTH=1
	typeset -g POWERLEVEL9K_DIR_MAX_LENGTH=80
	typeset -g POWERLEVEL9K_DIR_MIN_COMMAND_COLUMNS=40
	typeset -g POWERLEVEL9K_DIR_MIN_COMMAND_COLUMNS_PCT=50
	typeset -g POWERLEVEL9K_DIR_HYPERLINK=false
	typeset -g POWERLEVEL9K_DIR_SHOW_WRITABLE=v3

	typeset -g POWERLEVEL9K_VCS_BRANCH_ICON='\uF126 '
	typeset -g POWERLEVEL9K_VCS_UNTRACKED_ICON='?'
	typeset -g POWERLEVEL9K_VCS_MAX_INDEX_SIZE_DIRTY=-1
	typeset -g POWERLEVEL9K_VCS_DISABLED_WORKDIR_PATTERN='~'
	typeset -g POWERLEVEL9K_VCS_DISABLE_GITSTATUS_FORMATTING=true
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${$((_npp_style_git(1)))+${_npp_style_git_format}}'
	typeset -g POWERLEVEL9K_VCS_LOADING_CONTENT_EXPANSION='${$((_npp_style_git(0)))+${_npp_style_git_format}}'
	typeset -g POWERLEVEL9K_VCS_{STAGED,UNSTAGED,UNTRACKED,CONFLICTED,COMMITS_AHEAD,COMMITS_BEHIND}_MAX_NUM=-1
	typeset -g POWERLEVEL9K_VCS_VISUAL_IDENTIFIER_COLOR=76
	typeset -g POWERLEVEL9K_VCS_LOADING_VISUAL_IDENTIFIER_COLOR=244
	typeset -g POWERLEVEL9K_VCS_BACKENDS=(git)
	typeset -g POWERLEVEL9K_VCS_CLEAN_FOREGROUND=76
	typeset -g POWERLEVEL9K_VCS_UNTRACKED_FOREGROUND=76
	typeset -g POWERLEVEL9K_VCS_MODIFIED_FOREGROUND=178

	typeset -g POWERLEVEL9K_STATUS_EXTENDED_STATES=true
	typeset -g POWERLEVEL9K_STATUS_OK=false
	typeset -g POWERLEVEL9K_STATUS_OK_FOREGROUND=70
	typeset -g POWERLEVEL9K_STATUS_OK_VISUAL_IDENTIFIER_EXPANSION='✔'
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE=true
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE_FOREGROUND=70
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE_VISUAL_IDENTIFIER_EXPANSION='✔'
	typeset -g POWERLEVEL9K_STATUS_ERROR=false
	typeset -g POWERLEVEL9K_STATUS_ERROR_FOREGROUND=160
	typeset -g POWERLEVEL9K_STATUS_ERROR_VISUAL_IDENTIFIER_EXPANSION='✘'
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL=true
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL_FOREGROUND=160
	typeset -g POWERLEVEL9K_STATUS_VERBOSE_SIGNAME=false
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL_VISUAL_IDENTIFIER_EXPANSION='✘'
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE=true
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE_FOREGROUND=160
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE_VISUAL_IDENTIFIER_EXPANSION='✘'

	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_THRESHOLD=3
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_PRECISION=0
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FOREGROUND=101
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FORMAT='d h m s'

	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE=false
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_FOREGROUND=70

	typeset -g POWERLEVEL9K_DIRENV_FOREGROUND=178

	typeset -g POWERLEVEL9K_VIRTUALENV_FOREGROUND=37
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_WITH_PYENV=false
	typeset -g POWERLEVEL9K_VIRTUALENV_{LEFT,RIGHT}_DELIMITER=

	typeset -g POWERLEVEL9K_ANACONDA_FOREGROUND=37
	typeset -g POWERLEVEL9K_ANACONDA_CONTENT_EXPANSION='${${${${CONDA_PROMPT_MODIFIER#\(}% }%\)}:-${CONDA_PREFIX:t}}'

	typeset -g POWERLEVEL9K_NODE_VERSION_FOREGROUND=70
	typeset -g POWERLEVEL9K_NODE_VERSION_PROJECT_ONLY=true
	typeset -g POWERLEVEL9K_GO_VERSION_FOREGROUND=37
	typeset -g POWERLEVEL9K_GO_VERSION_PROJECT_ONLY=true
	typeset -g POWERLEVEL9K_RUST_VERSION_FOREGROUND=37
	typeset -g POWERLEVEL9K_RUST_VERSION_PROJECT_ONLY=true

	# user@host only over SSH or as root.
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_FOREGROUND=178
	typeset -g POWERLEVEL9K_CONTEXT_{REMOTE,REMOTE_SUDO}_FOREGROUND=180
	typeset -g POWERLEVEL9K_CONTEXT_FOREGROUND=180
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_TEMPLATE='%B%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_{REMOTE,REMOTE_SUDO}_TEMPLATE='%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_TEMPLATE='%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_{DEFAULT,SUDO}_{CONTENT,VISUAL_IDENTIFIER}_EXPANSION=

	typeset -g POWERLEVEL9K_TIME_FOREGROUND=66
	typeset -g POWERLEVEL9K_TIME_FORMAT='%D{%H:%M:%S}'
	typeset -g POWERLEVEL9K_TIME_UPDATE_ON_COMMAND=false

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

# The wizard's git formatter: $1 is 1 for fresh state, 0 while it loads (gray).
_npp_style_git() {
	emulate -L zsh -o no_aliases
	if [[ -n $P9K_CONTENT ]]; then
		typeset -g _npp_style_git_format=$P9K_CONTENT
		return
	fi
	if (( $1 )); then
		local meta='%f' clean='%76F' modified='%178F' untracked='%39F' conflicted='%196F'
	else
		local meta='%244F' clean='%244F' modified='%244F' untracked='%244F' conflicted='%244F'
	fi
	local res
	if [[ -n $VCS_STATUS_LOCAL_BRANCH ]]; then
		local branch=${(V)VCS_STATUS_LOCAL_BRANCH}
		(( $#branch > 32 )) && branch[13,-13]="…"
		res+="${clean}${(g::)POWERLEVEL9K_VCS_BRANCH_ICON}${branch//\%/%%}"
	fi
	if [[ -n $VCS_STATUS_TAG && -z $VCS_STATUS_LOCAL_BRANCH ]]; then
		local tag=${(V)VCS_STATUS_TAG}
		(( $#tag > 32 )) && tag[13,-13]="…"
		res+="${meta}#${clean}${tag//\%/%%}"
	fi
	[[ -z $VCS_STATUS_LOCAL_BRANCH && -z $VCS_STATUS_TAG ]] &&
		res+="${meta}@${clean}${VCS_STATUS_COMMIT[1,8]}"
	if [[ -n ${VCS_STATUS_REMOTE_BRANCH:#$VCS_STATUS_LOCAL_BRANCH} ]]; then
		res+="${meta}:${clean}${(V)VCS_STATUS_REMOTE_BRANCH//\%/%%}"
	fi
	if [[ $VCS_STATUS_COMMIT_SUMMARY == (|*[^[:alnum:]])(wip|WIP)(|[^[:alnum:]]*) ]]; then
		res+=" ${modified}wip"
	fi
	if (( VCS_STATUS_COMMITS_AHEAD || VCS_STATUS_COMMITS_BEHIND )); then
		(( VCS_STATUS_COMMITS_BEHIND )) && res+=" ${clean}⇣${VCS_STATUS_COMMITS_BEHIND}"
		(( VCS_STATUS_COMMITS_AHEAD && !VCS_STATUS_COMMITS_BEHIND )) && res+=" "
		(( VCS_STATUS_COMMITS_AHEAD )) && res+="${clean}⇡${VCS_STATUS_COMMITS_AHEAD}"
	fi
	(( VCS_STATUS_PUSH_COMMITS_BEHIND )) && res+=" ${clean}⇠${VCS_STATUS_PUSH_COMMITS_BEHIND}"
	(( VCS_STATUS_PUSH_COMMITS_AHEAD && !VCS_STATUS_PUSH_COMMITS_BEHIND )) && res+=" "
	(( VCS_STATUS_PUSH_COMMITS_AHEAD )) && res+="${clean}⇢${VCS_STATUS_PUSH_COMMITS_AHEAD}"
	(( VCS_STATUS_STASHES )) && res+=" ${clean}*${VCS_STATUS_STASHES}"
	[[ -n $VCS_STATUS_ACTION ]] && res+=" ${conflicted}${VCS_STATUS_ACTION}"
	(( VCS_STATUS_NUM_CONFLICTED )) && res+=" ${conflicted}~${VCS_STATUS_NUM_CONFLICTED}"
	(( VCS_STATUS_NUM_STAGED )) && res+=" ${modified}+${VCS_STATUS_NUM_STAGED}"
	(( VCS_STATUS_NUM_UNSTAGED )) && res+=" ${modified}!${VCS_STATUS_NUM_UNSTAGED}"
	(( VCS_STATUS_NUM_UNTRACKED )) && res+=" ${untracked}${(g::)POWERLEVEL9K_VCS_UNTRACKED_ICON}${VCS_STATUS_NUM_UNTRACKED}"
	(( VCS_STATUS_HAS_UNSTAGED == -1 )) && res+=" ${modified}─"
	typeset -g _npp_style_git_format=$res
}
functions -M _npp_style_git 2>/dev/null

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
