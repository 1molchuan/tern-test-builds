# Prompt style "robbyrussell": oh-my-zsh's default theme, as powerlevel10k
# reproduces it (config/p10k-robbyrussell.zsh). The native prompt
# (../native-prompt) sources this file in place of the user's p10k
# configuration: it sets POWERLEVEL9K_* parameters and `_npp_look`.
#
# robbyrussell is one line: `➜  termview git:(main) ✗ `. A native prompt is a
# bar above an input line, so the theme's line is split where it has state
# and input: the bar holds the information (directory, git), the input line
# holds the status arrow, which stays where the command is typed.
#
#   termview git:(main) ✗       (the bar)
#   ➜                           (the input line: green, red after a failure)
#
# Colors as in the theme: `➜` bold green/red, directory (last component) bold
# cyan, `git:(` `)` bold blue, branch bold red, `✗` bold yellow when dirty.
#
# Derived from powerlevel10k's config/p10k-robbyrussell.zsh, itself modeled on
# oh-my-zsh's themes/robbyrussell.zsh-theme:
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
		dir vcs
		newline
		prompt_char
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=()

	typeset -g POWERLEVEL9K_MODE=nerdfont-v3
	typeset -g POWERLEVEL9K_BACKGROUND=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_{LEFT,RIGHT}_WHITESPACE=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SUBSEGMENT_SEPARATOR=' '
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SEGMENT_SEPARATOR=
	typeset -g POWERLEVEL9K_VISUAL_IDENTIFIER_EXPANSION=
	typeset -g POWERLEVEL9K_MULTILINE_{FIRST,NEWLINE,LAST}_PROMPT_{PREFIX,SUFFIX}=

	typeset -g POWERLEVEL9K_PROMPT_CHAR_OK_{VIINS,VICMD,VIVIS}_FOREGROUND=green
	typeset -g POWERLEVEL9K_PROMPT_CHAR_ERROR_{VIINS,VICMD,VIVIS}_FOREGROUND=red
	typeset -g POWERLEVEL9K_PROMPT_CHAR_CONTENT_EXPANSION='%B➜'

	typeset -g POWERLEVEL9K_DIR_FOREGROUND=cyan
	typeset -g POWERLEVEL9K_SHORTEN_STRATEGY=truncate_to_last
	typeset -g POWERLEVEL9K_DIR_CONTENT_EXPANSION='%B$P9K_CONTENT'

	typeset -g POWERLEVEL9K_VCS_DISABLE_GITSTATUS_FORMATTING=true
	typeset -g POWERLEVEL9K_VCS_LOADING_TEXT=
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${$((_npp_style_git(1)))+${_npp_style_git_format}}'
	typeset -g POWERLEVEL9K_VCS_LOADING_CONTENT_EXPANSION='${$((_npp_style_git()))+${_npp_style_git_format}}'
	typeset -g POWERLEVEL9K_VCS_LOADING_FOREGROUND=246

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

# The theme's git_prompt_info; with no argument (while git status loads) in
# the segment's color.
_npp_style_git() {
	emulate -L zsh -o no_aliases
	if [[ -n $P9K_CONTENT ]]; then
		typeset -g _npp_style_git_format=$P9K_CONTENT
	elif [[ -z $VCS_STATUS_LOCAL_BRANCH$VCS_STATUS_COMMIT ]]; then
		# Nothing known yet (the first status is loading).
		typeset -g _npp_style_git_format=
	else
		typeset -g _npp_style_git_format="${1+%B%4F}git:(${1+%1F}"
		_npp_style_git_format+=${${VCS_STATUS_LOCAL_BRANCH:-${VCS_STATUS_COMMIT[1,8]}}//\%/%%}
		_npp_style_git_format+="${1+%4F})"
		if (( VCS_STATUS_NUM_CONFLICTED || VCS_STATUS_NUM_STAGED ||
				VCS_STATUS_NUM_UNSTAGED || VCS_STATUS_NUM_UNTRACKED )); then
			_npp_style_git_format+=" ${1+%3F}✗"
		fi
	fi
}
functions -M _npp_style_git 2>/dev/null

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
