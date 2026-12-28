#!/usr/bin/env bash
# inventory.sh <project folder>: what a move has to carry, read only. Names and sizes, never a secret's value.
set -uo pipefail
root="$(cd "${1:?usage: inventory.sh <project folder>}" && pwd -P)" || exit 2
cd "$root" || exit 2
mb() { du -sm "$1" 2>/dev/null | cut -f1; }

echo "# $root ($(mb .) MB)"
echo "## git folders: kind | path | remote | branch | last commit | unpushed | uncommitted | stashes"
find . -maxdepth 4 \( -name node_modules -o -name .venv -o -name target \) -prune -o -name .git -print 2>/dev/null | sort |
while IFS= read -r g; do
    d="${g%/.git}"
    kind=clone; [ -f "$g" ] && kind=worktree
    stashes="$(git -C "$d" stash list 2>/dev/null </dev/null | wc -l | tr -d ' ')"
    [ $kind = worktree ] && stashes=-
    echo "$kind | $d | $(git -C "$d" remote get-url origin 2>/dev/null | sed -E 's#//[^/@]*@#//#') |" \
        "$(git -C "$d" symbolic-ref -q --short HEAD || echo detached) | $(git -C "$d" log -1 --format=%cs 2>/dev/null) |" \
        "$(git -C "$d" rev-list --count HEAD --not --remotes 2>/dev/null) |" \
        "$(git -C "$d" status --porcelain 2>/dev/null | wc -l | tr -d ' ') | $stashes"
    [ $kind = clone ] || continue
    n=0
    while IFS= read -r b; do
        [ "$(git -C "$d" rev-list --count "$b" --not --remotes </dev/null)" -gt 0 ] && n=$((n + 1))
    done < <(git -C "$d" for-each-ref refs/heads --format='%(refname)')
    [ $n -gt 0 ] && echo "  $n local branches there have commits no remote has"
done

echo "## files git does not carry, by name (settings, keys, private notes)"
find . -maxdepth 5 \( -name node_modules -o -name .git -o -name .venv -o -name target -o -name .next \) -prune -o \
    \( -name '.env*' -o -name '*.local.*' -o -name '.mcp.json' -o -name '*.pem' -o -name '*.key' -o -name '.secrets' -o -name '.aws' \
    -o -name '.npmrc' -o -name '.netrc' -o -name '*.p8' -o -name '*.p12' -o -name 'credentials*.json' -o -name 'id_rsa*' -o -name 'id_ed25519*' \) \
    -print 2>/dev/null | grep -vE '\.(example|sample|template)$' | sort |
    awk 'NR <= 80; END { if (NR > 80) print "... and " NR - 80 " more, not shown" }'

echo "## largest things outside git clones (MB)"
for f in * .[!.]*; do [ -e "$f" ] && [ ! -e "$f/.git" ] && echo "$(mb "$f") $f"; done | sort -rn | head -15

echo "## symlinks that leave the folder"
find . -maxdepth 4 -name node_modules -prune -o -type l -print 2>/dev/null | while IFS= read -r l; do
    t="$(readlink "$l")"; case "$t" in /*) case "$t" in "$root"/*) ;; *) echo "$l -> $t" ;; esac ;; esac
done | head -20

echo "## absolute paths of this computer inside rules, hooks and settings"
grep -rlF "$HOME" .claude .codex .mcp.json AGENTS.md CLAUDE.md 2>/dev/null | head -20

echo "## tools the agents use (names only)"
[ -f .mcp.json ] && command -v jq >/dev/null && jq -r '.mcpServers // {} | to_entries[] |
    "\(.key): \(if .value.url then ([.value.url | capture("^(?<s>[A-Za-z][A-Za-z0-9+.-]*://)([^/?#]*@)?(?<h>[^/?#]*)") | .s + .h][0] // "a url") else .value.command end)\(if .value.oauth then " (sign-in)" elif .value.headers then " (key in a header)" else "" end)"' .mcp.json

# A folder name alone also fits a neighbour (app, app-client): the conversation's own folder decides.
echo "## Claude conversations"
key="$(printf '%s' "$root" | sed 's/[^A-Za-z0-9]/-/g')"
for d in "$HOME/.claude/projects/$key" "$HOME/.claude/projects/$key"-*; do
    [ -d "$d" ] || continue
    n=0 kb=0
    for f in "$d"/*.jsonl; do
        [ -f "$f" ] || continue
        cwd="$(grep -m1 -o '"cwd":"[^"]*"' "$f" 2>/dev/null | head -1 | sed 's/^"cwd":"//; s/"$//')"
        case "$cwd" in
            "$root" | "$root"/*) ;;
            '') [ "${d##*/}" = "$key" ] || continue ;;
            *) continue ;;
        esac
        n=$((n + 1)) kb=$((kb + $(du -k "$f" | cut -f1)))
    done
    [ $n -gt 0 ] && echo "$(basename "$d"): $n conversations, $((kb / 1024)) MB; $(mb "$d") MB with sub-agents and tool output"
done
echo "## Codex conversations"
esc="$(printf '%s' "$root" | sed 's/[][\.*^$+?(){}|]/\\&/g')"
[ -d "$HOME/.codex/sessions" ] && grep -rlE "\"cwd\":\"$esc(/|\")" "$HOME/.codex/sessions" 2>/dev/null | wc -l | tr -d ' '
exit 0
