# Prompt style "rainbow": powerlevel10k's wizard style "rainbow"
# (config/p10k-rainbow.zsh) with the answers nerdfont-v3, current time (24h),
# angled separators, sharp heads, flat tails, two lines,
# disconnected, full frame, sparse, many icons, concise, no transient prompt.
# The native prompt (../native-prompt) sources this file in place of the
# user's p10k configuration: it sets POWERLEVEL9K_* parameters and `_npp_look`.
# With the full frame the input line holds only the frame (`╰─` … `─╯`); vi
# mode shows on the bar's right, as the wizard configures it.
#
# The right side keeps the wizard's elements that need nothing but the shell's
# environment and the project's files; tool-specific ones (asdf, pyenv, nvm,
# cloud contexts, …) are left out.
#
# Derived from powerlevel10k's config/p10k-rainbow.zsh:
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
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=(
		status command_execution_time background_jobs direnv virtualenv anaconda
		node_version go_version rust_version context vi_mode time
		newline
	)

	typeset -g POWERLEVEL9K_MODE=nerdfont-v3
	typeset -g POWERLEVEL9K_ICON_PADDING=none
	typeset -g POWERLEVEL9K_ICON_BEFORE_CONTENT=
	typeset -g POWERLEVEL9K_PROMPT_ADD_NEWLINE=true

	typeset -g POWERLEVEL9K_MULTILINE_FIRST_PROMPT_PREFIX='%242F╭─'
	typeset -g POWERLEVEL9K_MULTILINE_NEWLINE_PROMPT_PREFIX='%242F├─'
	typeset -g POWERLEVEL9K_MULTILINE_LAST_PROMPT_PREFIX='%242F╰─'
	typeset -g POWERLEVEL9K_MULTILINE_FIRST_PROMPT_SUFFIX='%242F─╮'
	typeset -g POWERLEVEL9K_MULTILINE_NEWLINE_PROMPT_SUFFIX='%242F─┤'
	typeset -g POWERLEVEL9K_MULTILINE_LAST_PROMPT_SUFFIX='%242F─╯'
	typeset -g POWERLEVEL9K_MULTILINE_FIRST_PROMPT_GAP_CHAR=' '
	typeset -g POWERLEVEL9K_MULTILINE_{FIRST,NEWLINE}_PROMPT_GAP_BACKGROUND=

	typeset -g POWERLEVEL9K_LEFT_SUBSEGMENT_SEPARATOR='\uE0B1'
	typeset -g POWERLEVEL9K_RIGHT_SUBSEGMENT_SEPARATOR='\uE0B3'
	typeset -g POWERLEVEL9K_LEFT_SEGMENT_SEPARATOR='\uE0B0'
	typeset -g POWERLEVEL9K_RIGHT_SEGMENT_SEPARATOR='\uE0B2'
	typeset -g POWERLEVEL9K_LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL='\uE0B0'
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_FIRST_SEGMENT_START_SYMBOL='\uE0B2'
	typeset -g POWERLEVEL9K_LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL=
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_LAST_SEGMENT_END_SYMBOL=
	typeset -g POWERLEVEL9K_EMPTY_LINE_LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL=

	typeset -g POWERLEVEL9K_OS_ICON_FOREGROUND=232
	typeset -g POWERLEVEL9K_OS_ICON_BACKGROUND=7

	typeset -g POWERLEVEL9K_DIR_BACKGROUND=4
	typeset -g POWERLEVEL9K_DIR_FOREGROUND=254
	typeset -g POWERLEVEL9K_SHORTEN_STRATEGY=truncate_to_unique
	typeset -g POWERLEVEL9K_SHORTEN_DELIMITER=
	typeset -g POWERLEVEL9K_DIR_SHORTENED_FOREGROUND=250
	typeset -g POWERLEVEL9K_DIR_ANCHOR_FOREGROUND=255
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

	typeset -g POWERLEVEL9K_VCS_CLEAN_BACKGROUND=2
	typeset -g POWERLEVEL9K_VCS_MODIFIED_BACKGROUND=3
	typeset -g POWERLEVEL9K_VCS_UNTRACKED_BACKGROUND=2
	typeset -g POWERLEVEL9K_VCS_CONFLICTED_BACKGROUND=3
	typeset -g POWERLEVEL9K_VCS_LOADING_BACKGROUND=8
	typeset -g POWERLEVEL9K_VCS_BRANCH_ICON='\uF126 '
	typeset -g POWERLEVEL9K_VCS_UNTRACKED_ICON='?'
	typeset -g POWERLEVEL9K_VCS_MAX_INDEX_SIZE_DIRTY=-1
	typeset -g POWERLEVEL9K_VCS_DISABLED_WORKDIR_PATTERN='~'
	typeset -g POWERLEVEL9K_VCS_DISABLE_GITSTATUS_FORMATTING=true
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${$((_npp_style_git()))+${_npp_style_git_format}}'
	typeset -g POWERLEVEL9K_VCS_{STAGED,UNSTAGED,UNTRACKED,CONFLICTED,COMMITS_AHEAD,COMMITS_BEHIND}_MAX_NUM=-1
	typeset -g POWERLEVEL9K_VCS_BACKENDS=(git)

	typeset -g POWERLEVEL9K_STATUS_EXTENDED_STATES=true
	typeset -g POWERLEVEL9K_STATUS_OK=true
	typeset -g POWERLEVEL9K_STATUS_OK_VISUAL_IDENTIFIER_EXPANSION='✔'
	typeset -g POWERLEVEL9K_STATUS_OK_FOREGROUND=2
	typeset -g POWERLEVEL9K_STATUS_OK_BACKGROUND=0
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE=true
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE_VISUAL_IDENTIFIER_EXPANSION='✔'
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE_FOREGROUND=2
	typeset -g POWERLEVEL9K_STATUS_OK_PIPE_BACKGROUND=0
	typeset -g POWERLEVEL9K_STATUS_ERROR=true
	typeset -g POWERLEVEL9K_STATUS_ERROR_VISUAL_IDENTIFIER_EXPANSION='✘'
	typeset -g POWERLEVEL9K_STATUS_ERROR_FOREGROUND=3
	typeset -g POWERLEVEL9K_STATUS_ERROR_BACKGROUND=1
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL=true
	typeset -g POWERLEVEL9K_STATUS_VERBOSE_SIGNAME=false
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL_VISUAL_IDENTIFIER_EXPANSION='✘'
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL_FOREGROUND=3
	typeset -g POWERLEVEL9K_STATUS_ERROR_SIGNAL_BACKGROUND=1
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE=true
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE_VISUAL_IDENTIFIER_EXPANSION='✘'
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE_FOREGROUND=3
	typeset -g POWERLEVEL9K_STATUS_ERROR_PIPE_BACKGROUND=1

	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FOREGROUND=0
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_BACKGROUND=3
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_THRESHOLD=3
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_PRECISION=0
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FORMAT='d h m s'

	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_FOREGROUND=6
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_BACKGROUND=0
	typeset -g POWERLEVEL9K_BACKGROUND_JOBS_VERBOSE=false

	typeset -g POWERLEVEL9K_DIRENV_FOREGROUND=3
	typeset -g POWERLEVEL9K_DIRENV_BACKGROUND=0

	typeset -g POWERLEVEL9K_VI_MODE_FOREGROUND=0
	typeset -g POWERLEVEL9K_VI_COMMAND_MODE_STRING=NORMAL
	typeset -g POWERLEVEL9K_VI_MODE_NORMAL_BACKGROUND=2
	typeset -g POWERLEVEL9K_VI_VISUAL_MODE_STRING=VISUAL
	typeset -g POWERLEVEL9K_VI_MODE_VISUAL_BACKGROUND=4
	typeset -g POWERLEVEL9K_VI_OVERWRITE_MODE_STRING=OVERTYPE
	typeset -g POWERLEVEL9K_VI_MODE_OVERWRITE_BACKGROUND=3
	typeset -g POWERLEVEL9K_VI_INSERT_MODE_STRING=
	typeset -g POWERLEVEL9K_VI_MODE_INSERT_FOREGROUND=8

	typeset -g POWERLEVEL9K_VIRTUALENV_FOREGROUND=0
	typeset -g POWERLEVEL9K_VIRTUALENV_BACKGROUND=4
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_WITH_PYENV=false
	typeset -g POWERLEVEL9K_VIRTUALENV_{LEFT,RIGHT}_DELIMITER=

	typeset -g POWERLEVEL9K_ANACONDA_FOREGROUND=0
	typeset -g POWERLEVEL9K_ANACONDA_BACKGROUND=4
	typeset -g POWERLEVEL9K_ANACONDA_CONTENT_EXPANSION='${${${${CONDA_PROMPT_MODIFIER#\(}% }%\)}:-${CONDA_PREFIX:t}}'

	typeset -g POWERLEVEL9K_NODE_VERSION_FOREGROUND=7
	typeset -g POWERLEVEL9K_NODE_VERSION_BACKGROUND=2
	typeset -g POWERLEVEL9K_NODE_VERSION_PROJECT_ONLY=true
	typeset -g POWERLEVEL9K_GO_VERSION_FOREGROUND=255
	typeset -g POWERLEVEL9K_GO_VERSION_BACKGROUND=2
	typeset -g POWERLEVEL9K_GO_VERSION_PROJECT_ONLY=true
	typeset -g POWERLEVEL9K_RUST_VERSION_FOREGROUND=0
	typeset -g POWERLEVEL9K_RUST_VERSION_BACKGROUND=208
	typeset -g POWERLEVEL9K_RUST_VERSION_PROJECT_ONLY=true

	# user@host only over SSH or as root.
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_FOREGROUND=1
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_BACKGROUND=0
	typeset -g POWERLEVEL9K_CONTEXT_{REMOTE,REMOTE_SUDO}_FOREGROUND=3
	typeset -g POWERLEVEL9K_CONTEXT_{REMOTE,REMOTE_SUDO}_BACKGROUND=0
	typeset -g POWERLEVEL9K_CONTEXT_FOREGROUND=3
	typeset -g POWERLEVEL9K_CONTEXT_BACKGROUND=0
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_TEMPLATE='%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_{REMOTE,REMOTE_SUDO}_TEMPLATE='%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_TEMPLATE='%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_{DEFAULT,SUDO}_{CONTENT,VISUAL_IDENTIFIER}_EXPANSION=

	typeset -g POWERLEVEL9K_TIME_FOREGROUND=0
	typeset -g POWERLEVEL9K_TIME_BACKGROUND=7
	typeset -g POWERLEVEL9K_TIME_FORMAT='%D{%H:%M:%S}'
	typeset -g POWERLEVEL9K_TIME_UPDATE_ON_COMMAND=false

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

# The wizard's git formatter, dark text on the segment's state color.
_npp_style_git() {
	emulate -L zsh -o no_aliases
	if [[ -n $P9K_CONTENT ]]; then
		typeset -g _npp_style_git_format=$P9K_CONTENT
		return
	fi
	local meta='%7F' clean='%0F' modified='%0F' untracked='%0F' conflicted='%1F'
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
