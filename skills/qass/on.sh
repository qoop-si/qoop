#!/bin/bash
# qass on: run a qoop command on one of the remotes this Mac's qoop links to.
#
#   on.sh <remote> <qoop subcommand> [args...]      e.g. on.sh ubox context 2 --last 1
#   on.sh --master <remote> agents --watch --json   (watch.sh only: the long stream)
#
# The remote is a name from `qoop remote ls`; its ssh target comes from there, never from
# the caller. Every argument goes single-quoted to the remote shell (an argument holding a
# quote is refused), so prompt text arrives as one argument whatever it holds, in any
# script. The stream watch.sh keeps open is the shared connection the other calls ride on
# when they can; no call here ever leaves a connection running in the background.
set -euo pipefail

master=no
if [ "${1:-}" = --master ]; then
    # Always its own connection: riding on another process's would drop the stream the
    # moment that process ends. If the socket is taken it just runs without sharing.
    master=yes
    shift
fi
name="${1:?usage: on.sh <remote> <qoop subcommand> [args...]}"
shift
[ "$#" -gt 0 ] || { echo "usage: on.sh <remote> <qoop subcommand> [args...]" >&2; exit 2; }
no_usable() { echo "on.sh: no usable remote $name" >&2; exit 2; }
# The saved target, whole: what `qoop remote add` writes (saved.rs `canonical`), option pairs
# then the host. Only those forms pass, word by word as saved.rs checks them, so a hand-edited
# remotes.json can never hand ssh an option that runs a command here.
read -r -a words <<< "$(qoop remote ls | awk -v n="$name" '$1 == n { $1 = ""; print; exit }')"
[ "${#words[@]}" -gt 0 ] || no_usable
host="${words[${#words[@]} - 1]}"
[[ "$host" =~ ^[A-Za-z0-9][A-Za-z0-9._@-]*$ ]] || no_usable
safe='^[]A-Za-z0-9._@:,/~%+=[-]+$'
opts=()
i=0
last=$((${#words[@]} - 1))
while [ "$i" -lt "$last" ]; do
    w="${words[$i]}"
    case "$w" in
    -4 | -6) opts+=("$w"); i=$((i + 1)); continue ;;
    -p | -l | -i | -J | -o) ;;
    *) no_usable ;;
    esac
    [ $((i + 1)) -lt "$last" ] || no_usable
    v="${words[$((i + 1))]}"
    [[ "$v" =~ $safe ]] && [ "${v#-}" = "$v" ] || no_usable
    hops="$v"
    if [ "$w" = -o ]; then
        key="${v%%=*}" hops="${v#*=}"
        [ "$key" != "$v" ] && [ -n "$hops" ] || no_usable
        case "$(printf '%s' "$key" | tr '[:upper:]' '[:lower:]')" in
        port | user | identityfile | proxyjump | hostname | identitiesonly) ;;
        *) no_usable ;;
        esac
    fi
    # A jump list is hosts ssh reads as command lines of their own: none may start like an option.
    IFS=, read -r -a hop <<< "$hops,"
    for h in "${hop[@]}"; do [ -n "$h" ] && [ "${h#-}" = "$h" ] || no_usable; done
    opts+=("$w" "$v")
    i=$((i + 2))
done
# Marked as qass's own, so the qoop there refuses a tab its owner keeps from qass (`qass_skip`).
cmd='QOOP_FROM_QASS=1 "$HOME/.local/bin/qoop"'
for a in "$@"; do
    case "$a" in *\'*) echo "on.sh: an argument holds a quote" >&2; exit 2 ;; esac
    cmd="$cmd '$a'"
done
# A write to an agent there is noted where the watcher reads qass's writes, as `qoop prompt`
# notes one here. Before the exec below, so it notes the attempt; a note that fails stops nothing.
case "$1" in prompt | send)
    from="${QOOP_TERMINAL:-${QORO_TERMINAL:-}}"
    if [ -d "@QASS_DATA@" ] && [ -n "$from" ]; then
        { printf '%s %s %s/T%s\n' "$(date +%s)" "$from" "$name" "${2:-}" >> "@QASS_DATA@/prompted.log"; } 2>/dev/null || true
    fi ;;
esac
# The shared connection's socket: in this user's own cache folder, never under a name in /tmp
# that another user of the computer could make first. A socket path past 104 bytes is refused on
# macOS, and ssh adds 60 to this one. A folder too deep for that, with a character ssh reads
# its own way, or that cannot be made private shares no connection; the call still goes out.
# shortcut: a socket left by a killed stream or a power cut stays, and that remote shares no
# connection until it is deleted; ask ssh to clear it if calls are ever seen to get slow.
dir="${XDG_CACHE_HOME:-${HOME:-}/.cache}/qoop"
sock=none
if [[ "$dir" =~ ^/[A-Za-z0-9._/-]{1,39}$ ]] && { mkdir -p "$dir" && chmod 700 "$dir"; } 2>/dev/null; then
    sock="$dir/q-%C"
fi
# A call that hangs ends after a minute (killed by SIGALRM, exit 142 in a shell) instead of
# holding qass's turn: one `context` once held it 15 minutes. The alarm survives the exec, so
# this stays one process. The stream watch.sh keeps open is never cut; with no perl (a slim
# Linux), no limit.
limit=()
if [ "$master" = no ] && command -v perl >/dev/null 2>&1; then
    limit=(perl -e 'alarm shift; exec @ARGV or die "on.sh: $!\n"' "${QASS_REMOTE_LIMIT:-60}")
fi
exec ${limit[@]+"${limit[@]}"} ssh -o BatchMode=yes -o ConnectTimeout=3 -o ServerAliveInterval=15 \
    -o ServerAliveCountMax=3 -o Compression=yes -o ControlMaster="$master" -o "ControlPath=$sock" \
    ${opts[@]+"${opts[@]}"} -- "$host" "$cmd"
