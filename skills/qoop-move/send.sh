#!/usr/bin/env bash
# send.sh <KB per second, 0 for no limit> <ssh target> <folder there> <file or folder>... [-- <more rsync flags>]
# One slow, resumable transfer. Writes nothing when a file is already there with other content.
# Ends with a checksum pass, so a piece damaged on a bad line is sent again. Run it in the
# background, one at a time.
set -uo pipefail
[ $# -ge 4 ] || { sed -n 2p "$0" >&2; exit 2; }
limit="$1" to="$2" dir="$3"; shift 3
case "$limit" in '' | *[!0-9]*) echo "the limit is a number of KB per second, 0 for none: $limit" >&2; exit 2 ;; esac
case "$dir" in *[[:space:]]*) echo "no spaces in the folder there: $dir" >&2; exit 2 ;; esac
what=(); while [ $# -gt 0 ] && [ "$1" != -- ]; do what+=("$1"); shift; done; [ $# -gt 0 ] && shift
err="$(mktemp)"; trap 'rm -f "$err"' EXIT
flags=(-az --partial-dir=.rsync-partial --timeout=90 --exclude node_modules --exclude .venv --exclude .DS_Store)
[ "$limit" -gt 0 ] && flags+=(--bwlimit="$limit")
go() {
    local said
    for _ in $(seq 60); do
        said="$(rsync "${flags[@]}" "$@" -e 'ssh -o BatchMode=yes -o ConnectTimeout=20 -o ServerAliveInterval=15' "${what[@]}" "$to:$dir/" 2> "$err")" &&
            { [ -z "$said" ] || printf '%s\n' "$said"; return 0; }
        # A refused sign-in does not get better by asking again.
        grep -qE 'Permission denied|Host key verification failed' "$err" && break
        sleep 10
    done
    tail -3 "$err" >&2; return 1
}
# The files whose content a dry run would write there.
differ() {
    local said
    said="$(go -n --checksum --itemize-changes "$@")" || return 1
    # New (+), or another checksum or size. openrsync also lists, unmarked, the files of a
    # folder that is not there yet.
    printf '%s\n' "$said" | grep -E '^[<>]f(c|.s|\+)' || true
}
theirs="$(differ --existing "$@")" || { echo "NOT SENT"; exit 1; }
[ -z "$theirs" ] || {
    printf '%s\n' "$theirs"
    echo "NOT SENT: these are there with other content. Move them aside, or send to another folder."
    exit 1
}
go "$@" || { echo "NOT SENT"; exit 1; }
go --checksum "$@" || { echo "SENT, NOT CHECKED"; exit 1; }
left="$(differ "$@")" || { echo "SENT, NOT CHECKED"; exit 1; }
[ -z "$left" ] || { printf '%s\n' "$left"; echo "SENT, THESE STILL DIFFER"; exit 1; }
echo "SENT AND CHECKED"
