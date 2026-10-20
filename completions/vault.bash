# Bash completion for vault. Source this file, or copy it to
# /etc/bash_completion.d/vault.
_vault() {
    local cur prev cmds
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    cmds="init add status commit log diff show cat-file hash-object ls-tree ls-files \
          branch checkout reset tag config rm mv restore clean help version"

    if [[ $COMP_CWORD -eq 1 ]]; then
        COMPREPLY=($(compgen -W "$cmds" -- "$cur"))
        return
    fi

    case "${COMP_WORDS[1]}" in
        checkout|show|log|reset|diff|ls-tree|cat-file)
            local refs
            refs=$(vault branch 2>/dev/null | sed 's/^[* ] //'; vault tag 2>/dev/null)
            COMPREPLY=($(compgen -W "$refs HEAD" -- "$cur"))
            ;;
        branch|tag)
            COMPREPLY=($(compgen -W "-d -D" -- "$cur"))
            ;;
        add|rm|mv|restore|hash-object)
            COMPREPLY=($(compgen -f -- "$cur"))
            ;;
        commit)
            COMPREPLY=($(compgen -W "-m -a --amend --allow-empty" -- "$cur"))
            ;;
    esac
}
complete -F _vault vault
