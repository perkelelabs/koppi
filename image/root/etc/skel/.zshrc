# The start of a new home. Change it as you like: a rebuild of the koppi leaves it alone.
HISTFILE=~/.zsh_history HISTSIZE=50000 SAVEHIST=50000
setopt share_history hist_ignore_dups
bindkey -e
autoload -Uz compinit && compinit
PROMPT='%F{cyan}%m%f %~ %# '
