# The zsh `complete-live.txt` runs: compsys and Tern's Tab from this checkout,
# nothing of the user's.
unset HISTFILE
PS1='%1~ %# '
RPS1=''
autoload -Uz compinit && compinit -D
'builtin' 'source' "${ZDOTDIR:A:h:h:h:h}/term/shell/zsh/tern-complete"
