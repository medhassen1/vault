# Bash completion for vault. Source this file, or copy it to
# /etc/bash_completion.d/vault.
_vault() {
    local cur prev cmds
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    cmds="init add status commit log diff show cat-file hash-object ls-tree ls-files \
          branch checkout reset tag config rm mv restore clean merge merge-base rebase \
          cherry-pick revert stash blame reflog repack gc prune fsck verify count-objects \
          verify-pack clone remote fetch pull push ls-remote serve help version"

    if [[ $COMP_CWORD -eq 1 ]]; then
        COMPREPLY=($(compgen -W "$cmds" -- "$cur"))
        return
    fi

    if [[ "$cur" == -* ]]; then
        case "${COMP_WORDS[1]}" in
            merge) COMPREPLY=($(compgen -W "--no-ff --ff-only --squash --no-commit --abort --continue -m" -- "$cur")); return ;;
            rebase) COMPREPLY=($(compgen -W "--onto --continue --skip --abort" -- "$cur")); return ;;
            cherry-pick|revert) COMPREPLY=($(compgen -W "--continue --abort --no-commit -n" -- "$cur")); return ;;
            log) COMPREPLY=($(compgen -W "--oneline --graph -p --first-parent --merges --no-merges -n" -- "$cur")); return ;;
            diff) COMPREPLY=($(compgen -W "--staged --cached --stat --name-only --name-status -M --find-renames" -- "$cur")); return ;;
            blame) COMPREPLY=($(compgen -W "-L" -- "$cur")); return ;;
            status) COMPREPLY=($(compgen -W "-s -M --renames" -- "$cur")); return ;;
            checkout) COMPREPLY=($(compgen -W "-b --ours --theirs" -- "$cur")); return ;;
            merge-base) COMPREPLY=($(compgen -W "--all --is-ancestor" -- "$cur")); return ;;
            ls-files) COMPREPLY=($(compgen -W "-u" -- "$cur")); return ;;
            repack) COMPREPLY=($(compgen -W "-a -d -q --no-delta --window --depth" -- "$cur")); return ;;
            gc) COMPREPLY=($(compgen -W "--auto --prune= --reflog-expire= -q --no-delta --window --depth" -- "$cur")); return ;;
            prune) COMPREPLY=($(compgen -W "--expire -n -v" -- "$cur")); return ;;
            fsck|verify) COMPREPLY=($(compgen -W "--dangling -q --quiet" -- "$cur")); return ;;
            count-objects) COMPREPLY=($(compgen -W "-v" -- "$cur")); return ;;
            verify-pack) COMPREPLY=($(compgen -W "-v" -- "$cur")); return ;;
            reflog) COMPREPLY=($(compgen -W "show expire -n --expire" -- "$cur")); return ;;
            clone) COMPREPLY=($(compgen -W "-b --branch --token -o --origin" -- "$cur")); return ;;
            fetch) COMPREPLY=($(compgen -W "--all --prune --no-tags" -- "$cur")); return ;;
            pull) COMPREPLY=($(compgen -W "--ff-only --rebase --prune --no-tags" -- "$cur")); return ;;
            push) COMPREPLY=($(compgen -W "-u --set-upstream -f --force --force-with-lease --tags -n --dry-run -d --delete" -- "$cur")); return ;;
            serve) COMPREPLY=($(compgen -W "--root --addr --read-only --token --port-file --exit-after --max-connections --quiet" -- "$cur")); return ;;
            remote) COMPREPLY=($(compgen -W "-v" -- "$cur")); return ;;
            branch) COMPREPLY=($(compgen -W "-d -D -u --unset-upstream -r -v -vv --merged --no-merged" -- "$cur")); return ;;
        esac
    fi

    case "${COMP_WORDS[1]}" in
        checkout|show|log|reset|diff|ls-tree|cat-file|merge|merge-base|rebase|cherry-pick|revert|blame)
            local refs
            refs=$(vault branch 2>/dev/null | sed 's/^[* ] //'; vault tag 2>/dev/null)
            COMPREPLY=($(compgen -W "$refs HEAD" -- "$cur"))
            ;;
        branch|tag)
            COMPREPLY=($(compgen -W "-d -D --merged --no-merged" -- "$cur"))
            ;;
        stash)
            COMPREPLY=($(compgen -W "push list show pop apply drop clear branch" -- "$cur"))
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
