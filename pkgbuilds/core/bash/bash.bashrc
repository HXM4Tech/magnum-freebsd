#
# /etc/bash.bashrc
#

# If not running interactively, don't do anything
[[ $- != *i* ]] && return

# if it's not a terminal, don't do anything
[ -t 0 ] || return

if [[ -r /usr/share/bash-completion/bash_completion && ! ${BASH_COMPLETION_VERSINFO:-} ]]; then
    . /usr/share/bash-completion/bash_completion
fi

ncolors=$(tput colors)

if [ -n "$ncolors" ] && [ "$ncolors" -ge 8 ]; then
    c_reset="\[\e[0m\]"
    c_normal_green="${c_reset}\[\e[32m\]"
    c_bold_green="${c_reset}\[\e[1m\]\[\e[32m\]"
    c_normal_red="${c_reset}\[\e[31m\]"
    c_bold_red="${c_reset}\[\e[1m\]\[\e[31m\]"
    c_normal_blue="${c_reset}\[\e[34m\]"
    c_bold_blue="${c_reset}\[\e[1m\]\[\e[34m\]"

    alias ls='ls --color=auto'
    alias grep='grep --color=auto'
    alias diff='diff --color=auto'
else
    c_reset=""
    c_normal_green=""
    c_bold_green=""
    c_normal_red=""
    c_bold_red=""
    c_normal_blue=""
    c_bold_blue=""
fi

if [ "$EUID" -eq 0 ]; then
    export PS1="${c_normal_red}[${c_bold_red}\u@\h ${c_bold_blue}\w${c_normal_red}]#${c_reset} "
else
    export PS1="${c_normal_green}[${c_bold_green}\u@\h ${c_bold_blue}\w${c_normal_green}]\\\$${c_reset} "
fi

unset c_reset c_normal_green c_bold_green c_normal_red c_bold_red c_normal_blue c_bold_blue ncolors
