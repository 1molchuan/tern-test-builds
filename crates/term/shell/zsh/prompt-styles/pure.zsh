# Prompt style "pure": sindresorhus/pure as powerlevel10k's configuration
# wizard draws it (config/p10k-pure.zsh, "Original" colors, no time). The
# native prompt (../native-prompt) sources this file in place of the user's
# p10k configuration: it sets POWERLEVEL9K_* parameters and `_npp_look`.
#
#   ~/work/stencil/crates/termview main* ⇡ 5s          (the bar)
#   ❯                                                  (the input line)
#
# Deviation from the wizard's config: `virtualenv` sits at the end of the bar
# instead of before `❯`, since the input line holds only the prompt character.
#
# Derived from powerlevel10k's config/p10k-pure.zsh:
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

	local gray=242 red=1 yellow=3 blue=4 magenta=5 cyan=6 white=7

	typeset -g POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(
		context dir vcs command_execution_time virtualenv
		newline
		prompt_char
	)
	typeset -g POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=(newline)

	typeset -g POWERLEVEL9K_MODE=nerdfont-v3
	typeset -g POWERLEVEL9K_BACKGROUND=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_{LEFT,RIGHT}_WHITESPACE=
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SUBSEGMENT_SEPARATOR=' '
	typeset -g POWERLEVEL9K_{LEFT,RIGHT}_SEGMENT_SEPARATOR=
	typeset -g POWERLEVEL9K_VISUAL_IDENTIFIER_EXPANSION=
	typeset -g POWERLEVEL9K_PROMPT_ADD_NEWLINE=true

	typeset -g POWERLEVEL9K_PROMPT_CHAR_OK_{VIINS,VICMD,VIVIS}_FOREGROUND=$magenta
	typeset -g POWERLEVEL9K_PROMPT_CHAR_ERROR_{VIINS,VICMD,VIVIS}_FOREGROUND=$red
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VIINS_CONTENT_EXPANSION='❯'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VICMD_CONTENT_EXPANSION='❮'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_{OK,ERROR}_VIVIS_CONTENT_EXPANSION='❮'
	typeset -g POWERLEVEL9K_PROMPT_CHAR_OVERWRITE_STATE=false

	typeset -g POWERLEVEL9K_VIRTUALENV_FOREGROUND=$gray
	typeset -g POWERLEVEL9K_VIRTUALENV_SHOW_PYTHON_VERSION=false
	typeset -g POWERLEVEL9K_VIRTUALENV_{LEFT,RIGHT}_DELIMITER=

	typeset -g POWERLEVEL9K_DIR_FOREGROUND=$blue

	# user@host only over SSH or as root.
	typeset -g POWERLEVEL9K_CONTEXT_ROOT_TEMPLATE="%F{$white}%n%f%F{$gray}@%m%f"
	typeset -g POWERLEVEL9K_CONTEXT_TEMPLATE="%F{$gray}%n@%m%f"
	typeset -g POWERLEVEL9K_CONTEXT_{DEFAULT,SUDO}_CONTENT_EXPANSION=

	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_THRESHOLD=5
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_PRECISION=0
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FORMAT='d h m s'
	typeset -g POWERLEVEL9K_COMMAND_EXECUTION_TIME_FOREGROUND=$yellow

	# Branch and `*` in gray, `⇣⇡` in cyan.
	typeset -g POWERLEVEL9K_VCS_FOREGROUND=$gray
	typeset -g POWERLEVEL9K_VCS_LOADING_TEXT=
	typeset -g POWERLEVEL9K_VCS_MAX_SYNC_LATENCY_SECONDS=0
	typeset -g POWERLEVEL9K_VCS_{INCOMING,OUTGOING}_CHANGESFORMAT_FOREGROUND=$cyan
	typeset -g POWERLEVEL9K_VCS_GIT_HOOKS=(vcs-detect-changes git-untracked git-aheadbehind)
	typeset -g POWERLEVEL9K_VCS_BRANCH_ICON=
	typeset -g POWERLEVEL9K_VCS_COMMIT_ICON='@'
	typeset -g POWERLEVEL9K_VCS_{STAGED,UNSTAGED,UNTRACKED}_ICON=
	typeset -g POWERLEVEL9K_VCS_DIRTY_ICON='*'
	typeset -g POWERLEVEL9K_VCS_INCOMING_CHANGES_ICON=':⇣'
	typeset -g POWERLEVEL9K_VCS_OUTGOING_CHANGES_ICON=':⇡'
	typeset -g POWERLEVEL9K_VCS_{COMMITS_AHEAD,COMMITS_BEHIND}_MAX_NUM=1
	typeset -g POWERLEVEL9K_VCS_CONTENT_EXPANSION='${${${P9K_CONTENT/⇣* :⇡/⇣⇡}// }//:/ }'

	typeset -g POWERLEVEL9K_TIME_FOREGROUND=$gray
	typeset -g POWERLEVEL9K_TIME_FORMAT='%D{%H:%M:%S}'
	typeset -g POWERLEVEL9K_TIME_UPDATE_ON_COMMAND=false

	typeset -g POWERLEVEL9K_TRANSIENT_PROMPT=off
}

options[aliases]=$_npp_style_aliases
'builtin' 'unset' _npp_style_aliases
