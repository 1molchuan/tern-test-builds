# Prompt style "agnoster": oh-my-zsh's agnoster theme with its defaults (dark
# Solarized variant, no DEFAULT_USER), drawn with powerlevel10k parameters.
# The native prompt (../native-prompt) sources this file in place of the
# user's p10k configuration: it sets POWERLEVEL9K_* parameters and `_npp_look`.
#
# agnoster is one line of powerline blocks ending in an arrow, then the
# command. A native prompt is a bar above an input line, so the blocks make
# the bar and the input line holds one more arrow in the directory's blue (red
# after a failure), where the command is typed.
#
#    ✘ ⚙  user@host  ~/work/stencil/crates/termview  ↱ main ±    (the bar)
#                                                             (the input line)
#
# Blocks, in the theme's order: status (black; `✘` red after a failure, `⚙`
# cyan with background jobs), virtualenv (blue, `(name)`), context (black,
# `user@host`), dir (blue, full path), git (green when clean, yellow when
# dirty, untracked files included; branch after ``, or `↱` ahead, `↰` behind,
# `⇅` both, `➦ hash` detached; `±` unstaged and `✚` staged changes; `>M<`
# merge, `>R>` rebase, `<B>` bisect).
#
# The status block is p10k's `status` segment, shown in its OK state too when
# there are background jobs (`_npp_jobs`, the native prompt's job count).
#
# Deviations: two blocks on the same background (status, context) are two
# spaces apart instead of one, as p10k joins them. A tag checked out detached
# shows `➦ hash` rather than `◈ tag`. The root indicator (`⚡`) and the
# aws/terraform blocks are left out.
#
# Modeled on oh-my-zsh's themes/agnoster.zsh-theme:
#
# Copyright (c) 2009-2022 Robby Russell and contributors (https://github.com/ohmyzsh/ohmyzsh/contributors)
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
		status virtualenv context dir vcs
		newline
		prompt_char
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=()

	typeset -g POWERLEVEL9K_MODE=nerdfont-v3
	typeset -g POWERLEVEL9K_ICON_PADDING=none
	typeset -g POWERLEVEL9K_VISUAL_IDENTIFIER_EXPANSION=
	typeset -g POWERLEVEL9K_LEFT_SEGMENT_SEPARATOR='\uE0B0'
	typeset -g POWERLEVEL9K_LEFT_SUBSEGMENT_SEPARATOR=
	typeset -g POWERLEVEL9K_LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL=
	typeset -g POWERLEVEL9K_LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL='\uE0B0'
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_{LEFT,RIGHT}_WHITESPACE=' '
	typeset -g POWERLEVEL9K_MULTILINE_{FIRST,NEWLINE,LAST}_PROMPT_{PREFIX,SUFFIX}=

	# The input line's arrow.
	typeset -g POWERLEVEL9K_PROMPT_CHAR_BACKGROUND=
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OK_{VIINS,VICMD,VIVIS,VIOWR}_FOREGROUND=4
	typeset -g POWERLEVEL9K_PROMPT_CHAR_ERROR_{VIINS,VICMD,VIVIS,VIOWR}_FOREGROUND=1
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_{VIINS,VICMD,VIVIS,VIOWR}_CONTENT_EXPANSION=''
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OVERWRITE_STATE=false
	typeset -g POWERLEVEL9K_PROMPT_CHAR_LEFT_{LEFT,RIGHT}_WHITESPACE=
	typeset -g POWERLEVEL9K_PROMPT_CHAR_LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL=
	typeset -g POWERLEVEL9K_PROMPT_CHAR_LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL=

	# `✘` after a failure, whatever the code, then `⚙` with background jobs;
	# nothing when both are absent.
	typeset -g POWERLEVEL9K_STATUS_EXTENDED_STATES=false
	typeset -g POWERLEVEL9K_STATUS_{OK,ERROR}=true
	typeset -g POWERLEVEL9K_STATUS_BACKGROUND=0
	typeset -g POWERLEVEL9K_STATUS_OK_FOREGROUND=6
	typeset -g POWERLEVEL9K_STATUS_ERROR_FOREGROUND=1
	typeset -g POWERLEVEL9K_STATUS_OK_CONTENT_EXPANSION='${${_npp_jobs:#0}:+⚙}'
	typeset -g POWERLEVEL9K_STATUS_ERROR_CONTENT_EXPANSION='✘${${_npp_jobs:#0}:+ %6F⚙}'

	typeset -g POWERLEVEL9K_VIRTUALENV_BACKGROUND=4
	typeset -g POWERLEVEL9K_VIRTUALENV_FOREGROUND=0
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_GENERIC_NAMES=()
	typeset -g POWERLEVEL9K_VIRTUALENV_LEFT_DELIMITER='('
	typeset -g POWERLEVEL9K_VIRTUALENV_RIGHT_DELIMITER=')'

	# user@host always (the theme hides it only for DEFAULT_USER), in yellow
	# as root.
	typeset -g POWERLEVEL9K_CONTEXT_BACKGROUND=0
	typeset -g POWERLEVEL9K_CONTEXT_FOREGROUND=default
	typeset -g POWERLEVEL9K_CONTEXT_TEMPLATE='%n@%m'
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_TEMPLATE='%3F%n@%m'

	typeset -g POWERLEVEL9K_DIR_BACKGROUND=4
	typeset -g POWERLEVEL9K_DIR_FOREGROUND=0
	typeset -g POWERLEVEL9K_DIR_CONTENT_EXPANSION='%~'

	typeset -g POWERLEVEL9K_VCS_BACKENDS=(git)
	typeset -g POWERLEVEL9K_VCS_DISABLE_GITSTATUS_FORMATTING=true
	typeset -g POWERLEVEL9K_VCS_LOADING_TEXT=
	typeset -g POWERLEVEL9K_VCS_MAX_INDEX_SIZE_DIRTY=-1
	typeset -g POWERLEVEL9K_VCS_{CLEAN,LOADING}_BACKGROUND=2
	typeset -g POWERLEVEL9K_VCS_{MODIFIED,UNTRACKED,CONFLICTED}_BACKGROUND=3
	typeset -g POWERLEVEL9K_VCS_FOREGROUND=0
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${$((_npp_style_git()))+${_npp_style_git_format}}'

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

# The theme's prompt_git: sets _npp_style_git_format.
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
	local res
	if [[ -n $VCS_STATUS_LOCAL_BRANCH ]]; then
		if (( VCS_STATUS_COMMITS_AHEAD && VCS_STATUS_COMMITS_BEHIND )); then
			res='⇅'
		elif (( VCS_STATUS_COMMITS_AHEAD )); then
			res='↱'
		elif (( VCS_STATUS_COMMITS_BEHIND )); then
			res='↰'
		else
			res=
		fi
		res+=" ${VCS_STATUS_LOCAL_BRANCH//\%/%%}"
	else
		res="➦ ${VCS_STATUS_COMMIT[1,7]}"
	fi
	local changes=
	(( VCS_STATUS_NUM_UNSTAGED )) && changes+='±'
	(( VCS_STATUS_NUM_STAGED )) && changes+='✚'
	[[ -n $changes ]] && res+=" $changes"
	case $VCS_STATUS_ACTION in
		bisect*) res+=' <B>';;
		merge*) res+=' >M<';;
		rebase*|am*) res+=' >R>';;
	esac
	typeset -g _npp_style_git_format=$res
}
functions -M _npp_style_git 2>/dev/null

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
