#!/usr/bin/env bash
# The work git remotes do not have. The source is only read.
#   work.sh pack <project folder> <empty out folder>     on the old computer
#   work.sh restore <project folder> <that folder>       on the new one, after the clones are there
set -uo pipefail
do="${1:-}"; root="$(cd "${2:?usage: work.sh pack|restore <project folder> <folder>}" && pwd -P)" || exit 2
out="${3:?usage: work.sh pack|restore <project folder> <folder>}"
tab="$(printf '\t')"
bad=0

fail() { echo "FAILED $*"; bad=1; }

# Names that look like secrets stay behind: a pack is copied to another computer.
secret() {
    case "${1##*/}" in
        *.example | *.sample | *.template) return 1 ;;
        .env* | .npmrc | .netrc | .secrets | *.pem | *.key | *.p8 | *.p12 | credentials*.json | id_rsa* | id_ed25519* | id_ecdsa* | id_dsa*) return 0 ;;
    esac
    case "/$1" in */.aws/*) return 0 ;; esac
    return 1
}

# Every clone and worktree: a shallow search, and each one's own list of worktrees, which also
# reaches the deep ones and those outside the project.
folders() {
    find "$root" -maxdepth 4 \( -name node_modules -o -name .venv -o -name target \) -prune -o -name .git -print 2>/dev/null |
        while IFS= read -r g; do
            printf '%s\n' "${g%/.git}"
            git -C "${g%/.git}" worktree list --porcelain </dev/null 2>/dev/null | sed -n 's/^worktree //p'
        done |
        while IFS= read -r w; do
            if [ -e "$w/.git" ]; then (cd "$w" && pwd -P); elif [ ! -d "$w" ]; then echo "GONE $w: a worktree with no folder" >&2; fi
        done | sort -u
}

# A repository lying untracked inside another one: named there as left out.
nested() {
    local top
    top="$(git -C "$(dirname "$1")" rev-parse --show-toplevel 2>/dev/null)" || return 1
    case "$top" in "$root" | "$root"/*) ! git -C "$top" check-ignore -q "$1" ;; *) return 1 ;; esac
}

# What one file is, to compare both sides.
content() {
    if [ -L "$1/$2" ]; then printf 'link:%s' "$(readlink "$1/$2")"
    elif [ -f "$1/$2" ]; then git hash-object --no-filters -- "$1/$2" 2>/dev/null
    elif [ -d "$1/$2" ]; then echo folder
    else echo gone; fi
}

record() {
    local h
    h="$(content "$d" "$1")" || { fail "$rel: cannot read $1"; return; }
    printf '%s\t%s\0' "$h" "$1" >> "$out/$name.sums"
}

# The commits of these refs that the default branch does not have.
bundle() {
    local some
    some="$(git -C "$d" rev-list -n 1 "$@" ${base:+--not "$base"} </dev/null)" || { fail "$rel: cannot list its commits"; return; }
    [ -n "$some" ] || return 0
    git -C "$d" bundle create -q "$out/$name.bundle" "$@" ${base:+--not "$base"} 2>/dev/null </dev/null || fail "$rel: its commits"
}

stashes() {
    local i=0 st untracked f
    while IFS= read -r st <&4; do
        untracked=
        if git -C "$d" rev-parse -q --verify "$st^3" >/dev/null; then
            untracked=--include-untracked
            while IFS= read -r -d '' f; do
                secret "$f" && { untracked=; echo "LEFT OUT $rel stash $i new files: $f looks like a secret"; }
            done < <(git -C "$d" ls-tree -r -z --name-only "$st^3")
        fi
        git -C "$d" -c stash.showIncludeUntracked=false stash show -p --binary $untracked "$st" \
            > "$out/$name.stash-$i.patch" </dev/null || fail "$rel: stash $i"
        i=$((i + 1))
    done 4< <(git -C "$d" stash list --format=%gd)
}

# Uncommitted and new files, with what each one holds.
loose() {
    local f ex=()
    while IFS= read -r -d '' f <&4; do
        secret "$f" && { ex+=(":(exclude,literal)$f"); echo "LEFT OUT $rel/$f: looks like a secret"; }
    done 4< <(git -C "$d" diff --name-only --no-renames --diff-filter=A -z HEAD)
    git -C "$d" diff --binary --no-ext-diff --no-textconv --src-prefix=a/ --dst-prefix=b/ HEAD -- . ${ex[@]+"${ex[@]}"} \
        > "$out/$name.patch" || fail "$rel: its changes"
    : > "$out/$name.sums"; : > "$out/.new"
    while IFS= read -r -d '' f <&4; do
        record "$f"
    done 4< <(git -C "$d" diff --name-only --no-renames -z HEAD -- . ${ex[@]+"${ex[@]}"})
    while IFS= read -r -d '' f <&4; do
        case "$f" in
            */) grep -qxF "$d/${f%/}" "$out/.all" && [ -f "$d/${f}.git" ] ||
                    echo "LEFT OUT $rel/$f: a repository inside a repository" ;;
            *) if secret "$f"; then echo "LEFT OUT $rel/$f: looks like a secret"
               else printf '%s\0' "$f" >> "$out/.new"; record "$f"; fi ;;
        esac
    done 4< <(git -C "$d" ls-files -o --exclude-standard -z)
    if [ -s "$out/.new" ]; then
        (cd "$d" && COPYFILE_DISABLE=1 tar --null -czf "$out/$name.new.tgz" -T "$out/.new") || fail "$rel: its new files"
    fi
    rm -f "$out/.new"
}

pack_one() {
    local rel name common main owner base b n
    case "$d" in
        "$root") rel=. ;;
        "$root"/*) rel="${d#"$root"/}" ;;
        *) echo "OUTSIDE $d: a worktree outside the project"; bad=1; return ;;
    esac
    common="$(cd "$d" && cd "$(git rev-parse --git-common-dir)" && pwd -P)" || { fail "$rel"; return; }
    case "$common" in */.git/modules/*) echo "BY HAND $rel: a submodule, not packed"; return ;; esac
    main="${common%/.git}"
    case "$main" in
        "$root") owner=. ;;
        "$root"/*) owner="${main#"$root"/}" ;;
        *) echo "OUTSIDE $rel belongs to $main"; bad=1; return ;;
    esac
    [ -d "$d/.git" ] && nested "$d" && return
    name="$(printf '%s' "$rel" | tr '/ ' '__')"; [ "$name" = . ] && name=root
    while grep -qxF "$name" "$out/.names"; do name="$name-2"; done
    echo "$name" >> "$out/.names"
    base="$(git -C "$d" symbolic-ref -q --short refs/remotes/origin/HEAD || true)"
    [ -n "$base" ] || for b in origin/main origin/master; do git -C "$d" rev-parse -q --verify "$b" >/dev/null && base=$b && break; done
    # Against the default branch, not every remote branch: a merged one may be gone from the remote.
    if [ -d "$d/.git" ]; then
        git -C "$d" for-each-ref refs/heads --format='%(objectname) %(refname:lstrip=2)' > "$out/$name.branches" || fail "$rel: its branches"
        bundle --branches HEAD
        stashes
    elif ! git -C "$d" symbolic-ref -q HEAD >/dev/null; then
        bundle HEAD
    fi
    n="$(git -C "$d" status --porcelain | wc -l | tr -d ' ')"
    [ "$n" -gt 0 ] && loose
    printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$rel" "$owner" "$name" \
        "$(git -C "$d" symbolic-ref -q --short HEAD || echo -)" "$(git -C "$d" rev-parse HEAD)" "$n" >> "$out/folders.tsv"
}

pack() {
    local d
    mkdir -p "$out" || exit 2
    out="$(cd "$out" && pwd -P)"; [ -z "$(ls -A "$out")" ] || { echo "$out is not empty" >&2; exit 2; }
    umask 077; : > "$out/folders.tsv"; : > "$out/.names"
    folders > "$out/.all"
    while IFS= read -r d <&3; do pack_one; done 3< "$out/.all"
    rm -f "$out/.all" "$out/.names"
    echo "packed $(wc -l < "$out/folders.tsv" | tr -d ' ') folders, $(du -sk "$out" | cut -f1) KB in $out"
    [ $bad = 0 ] || echo "NOT ALL PACKED: see the lines above"
    return $bad
}

have() { git -C "$main" cat-file -e "$1^{commit}" 2>/dev/null; }

# Each local branch as it was. One already there that lacks the old tip is left as it is.
branches() {
    local tip b
    while read -r tip b <&4; do
        have "$tip" || git -C "$main" fetch -q origin "$tip" 2>/dev/null
        have "$tip" || { echo "NO COMMIT $rel $b $tip"; bad=1; continue; }
        if git -C "$main" show-ref -q --verify "refs/heads/$b"; then
            git -C "$main" merge-base --is-ancestor "$tip" "refs/heads/$b" && continue
            git -C "$main" update-ref "refs/moved/$b" "$tip"
            echo "DIFFERS $rel branch $b: theirs stays, the old one is refs/moved/$b"; bad=1
        elif git -C "$main" branch -q --no-track "$b" "$tip"; then
            git -C "$main" branch -q -u "origin/$b" "$b" 2>/dev/null
        else
            echo "NO BRANCH $rel $b"; bad=1
        fi
    done 4< "$out/$name.branches"
}

restore() {
    local rel owner name branch head n d main now same h f p
    out="$(cd "$out" && pwd -P)" || exit 2
    # Clones first: a worktree's commits are in its clone's bundle.
    awk -F "$tab" '$1 == $2' "$out/folders.tsv" > "$out/.order"; awk -F "$tab" '$1 != $2' "$out/folders.tsv" >> "$out/.order"
    while IFS="$tab" read -r rel owner name branch head n <&3; do
        d="$root/$rel"; main="$root/$owner"
        [ -e "$main/.git" ] || { echo "NO CLONE $rel (needs $owner)"; bad=1; continue; }
        if [ -f "$out/$name.bundle" ]; then
            git -C "$main" fetch -q "$out/$name.bundle" '+refs/heads/*:refs/incoming/*' 2>/dev/null
            git -C "$main" fetch -q "$out/$name.bundle" HEAD 2>/dev/null
        fi
        [ -f "$out/$name.branches" ] && branches
        have "$head" || git -C "$main" fetch -q origin "$head" 2>/dev/null
        have "$head" || { echo "NO COMMIT $rel $branch $head"; bad=1; continue; }
        if [ "$rel" = "$owner" ]; then
            if [ "$branch" = - ] && [ -z "$(git -C "$main" for-each-ref --contains "$head" refs/heads)" ]; then
                git -C "$main" branch -q "moved/$name-head" "$head" && echo "KEPT $rel: its detached commit is branch moved/$name-head"
            fi
            for p in "$out/$name".stash-*.patch; do [ -e "$p" ] && echo "STASH $rel: ${p##*/}"; done
            [ "$n" -gt 0 ] && echo "BY HAND $rel: its loose changes are $name.patch and $name.new.tgz, made on $head"
            continue
        fi
        [ -e "$d" ] && { echo "EXISTS $rel, left alone"; continue; }
        if [ "$branch" = - ]; then git -C "$main" worktree add -q --detach "$d" "$head"
        elif git -C "$main" show-ref -q --verify "refs/heads/$branch"; then git -C "$main" worktree add -q "$d" "$branch"
        else git -C "$main" worktree add -q --no-track -b "$branch" "$d" "$head"; fi || { fail "$rel"; continue; }
        [ "$branch" != - ] && git -C "$d" branch -q -u "origin/$branch" 2>/dev/null
        [ -s "$out/$name.patch" ] && git -C "$d" apply --binary "$out/$name.patch"
        [ -f "$out/$name.new.tgz" ] && tar -xzf "$out/$name.new.tgz" -C "$d"
        now="$(git -C "$d" rev-parse HEAD)"; same=1
        [ "$now" = "$head" ] || same=0
        if [ -f "$out/$name.sums" ]; then
            while IFS="$tab" read -r -d '' h f <&4; do
                [ "$(content "$d" "$f")" = "$h" ] || { same=0; echo "  differs: $rel/$f"; }
            done 4< "$out/$name.sums"
        fi
        if [ $same = 1 ]; then echo "OK $rel"; else echo "DIFFERS $rel: at $now, wanted $head with the same files"; bad=1; fi
    done 3< "$out/.order"; rm -f "$out/.order"
    cut -f2 "$out/folders.tsv" | sort -u | while IFS= read -r o; do
        git -C "$root/$o" for-each-ref refs/incoming --format='delete %(refname)' 2>/dev/null | git -C "$root/$o" update-ref --stdin; done
    return $bad
}

case "$do" in pack) pack ;; restore) restore ;; *) echo "usage: work.sh pack|restore <project folder> <folder>" >&2; exit 2 ;; esac
