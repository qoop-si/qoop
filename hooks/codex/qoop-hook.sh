#!/bin/sh
# qoop hook for Codex CLI.
#
# Codex command hooks run per event, so the event-to-state mapping lives in
# the hooks config rather than in payload parsing here. Install in
# `~/.codex/hooks.json` (user) or `.codex/hooks.json` (project, trusted):
#
#   { "hooks": {
#       "SessionStart": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh working" }] }],
#       "UserPromptSubmit": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh working" }] }],
#       "PreToolUse": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh working" }] }],
#       "PermissionRequest": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh blocked" }] }],
#       "Stop": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh idle" }] }],
#       "SubagentStart": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh subagent" }] }],
#       "SubagentStop": [{ "hooks": [{ "type": "command",
#         "command": "qoop-hook.sh subagent" }] }]
#   } }
#
# plus an optional `PostToolUse` entry reporting `working`.
# Put this script's directory on PATH or use an absolute command path.
# A hook that errors fails open and the screen reading keeps working.
# Event reference: https://developers.openai.com/codex/hooks
#
# Every hook payload carries `session_id` on stdin. It is passed through as
# `--session-id`, which is what lets a tab come back to this conversation
# after a restart rather than to whichever one in the directory is newest.
# Refused unless it looks like an id and nothing else.
#
# The payload also names the event (`hook_event_name`). `PreToolUse` and
# `PermissionRequest` add a focus event with the tool and its command or
# path as the label, which is what the sidebar shows under a working agent;
# `UserPromptSubmit` adds a `user` event with no label, so the prompt itself
# never leaves this machine's hook. The state words are unchanged: the
# argument still decides the state.
#
# `SubagentStart` and `SubagentStop` (argument `subagent`, never a state) say a
# sub-agent thread started or ended, by its `agent_id`: counted beside the tab.
# Codex has no list of what still runs, so an end that never comes is held until
# the agent exits.
#
# Without python3, or with a payload that does not parse, the report goes
# out with the state alone, same as before.

set -eu

# Grok Build runs other agents' hooks with GROK_HOOK_EVENT set (Codex's once its reserved
# `[compat.codex]` switch works): a grok tab is reported once, by its own hook, never as Codex.
[ -z "${GROK_HOOK_EVENT:-}" ] || exit 0

# A terminal started before the rename carries the old names.
export QOOP_TERMINAL="${QOOP_TERMINAL:-${QORO_TERMINAL:-}}" QOOP_TOKEN="${QOOP_TOKEN:-${QORO_TOKEN:-}}"
[ -n "${QOOP_TERMINAL:-}" ] || exit 0
[ -n "${QOOP_TOKEN:-}" ] || exit 0
# The installer puts qoop in ~/.local/bin, which a stock Mac does not have on PATH until
# the person adds it: looked for there too, rather than every hook going quiet.
command -v qoop >/dev/null 2>&1 || PATH="${HOME:-/nonexistent}/.local/bin:$PATH"
command -v qoop >/dev/null 2>&1 || exit 0

state="${1:-}"
case "$state" in
  working) flags="--visible-working" ;;
  blocked) flags="--visible-blocker" ;;
  idle) flags="--visible-idle" ;;
  starting | done | failed | unknown) flags="" ;;
  subagent) flags="" ;;
  *) exit 0 ;;
esac

# The report runs inside python with an argv list, never through shell
# interpolation: a command or a path can hold spaces, quotes, `$`, backticks
# and newlines, and none of those may reach a shell word.
if command -v python3 >/dev/null 2>&1; then
  QOOP_HOOK_STATE="$state" QOOP_HOOK_FLAGS="$flags" python3 -c '
import hashlib, json, os, subprocess, sys, tempfile


def worktree_mark(cwd):
    # What the files and the history in cwd look like now, or None outside git. A repo with no
    # commit yet has no HEAD: those parts stay empty and the files still count. No optional locks,
    # so the hook never takes `index.lock` from under the git the agent runs.
    try:
        parts = []
        for git in (["status", "--porcelain=v1", "-uall"], ["diff", "HEAD"], ["rev-parse", "HEAD"]):
            got = subprocess.run(["git", "--no-optional-locks", "-C", cwd] + git, capture_output=True, timeout=5)
            if got.returncode != 0 and git[0] == "status":
                return None
            parts.append(got.stdout if got.returncode == 0 else b"")
        return hashlib.sha256(b"\0".join(parts)).hexdigest()
    except Exception:
        return None


def turn_file(payload):
    session = str(payload.get("session_id") or "")
    if not session or len(session) > 128 or not all(c.isalnum() or c in "-_." for c in session):
        session = "none"
    base = os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir()
    name = "qoop-turn-%d-%s-%s" % (os.getuid(), os.environ.get("QOOP_TERMINAL", "0"), session)
    return os.path.join(base, name)


def turn(payload, starts, ends):
    # A turn that changed the files or the history, by any tool, is real work: qoop opens the
    # task record at its end if none is open. Marked when the request arrives, compared when the
    # turn ends in the same directory; the mark is removed either way.
    name = payload.get("hook_event_name") or ""
    if name not in (starts, ends):
        return
    cwd = str(payload.get("cwd") or os.getcwd())
    path = turn_file(payload)
    try:
        if name == starts:
            mark = worktree_mark(cwd)
            if not mark:
                os.remove(path)
                return
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write(cwd + "\n" + mark)
            return
        with open(path) as f:
            was_cwd, _, was = f.read().partition("\n")
        os.remove(path)
        mark = worktree_mark(cwd)
        if mark and was and was_cwd == cwd and mark != was:
            subprocess.run(["qoop", "task", "begin"], capture_output=True, timeout=5)
    except Exception:
        pass


try:
    payload = json.load(sys.stdin)
except Exception:
    payload = {}
if not isinstance(payload, dict):
    payload = {}


def one_line(text, limit=120):
    return " ".join(str(text).split())[:limit]


def first_fileish(tool_input):
    if not isinstance(tool_input, dict):
        return ""
    for key in ("command", "cmd", "file_path", "path", "pattern"):
        value = tool_input.get(key)
        if isinstance(value, list):
            # A patch rides in the command list as its second part: file content,
            # never a label. The tool name says enough.
            if value[:1] == ["apply_patch"]:
                return "apply_patch"
            value = " ".join(str(part) for part in value)
        if isinstance(value, str) and value.strip():
            return value.strip()
    return ""


name = payload.get("hook_event_name") or ""
state = os.environ["QOOP_HOOK_STATE"]
flags = os.environ.get("QOOP_HOOK_FLAGS") or ""
# A sub-agent starting or ending, by its thread id: counted beside the tab, never its state.
if state == "subagent":
    agent = str(payload.get("agent_id") or "")
    flag = {"SubagentStart": "--subagent-start", "SubagentStop": "--subagent-end"}.get(name)
    if agent and flag:
        try:
            subprocess.run(["qoop", "hook-report", "--agent", "codex", flag, agent], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
        except Exception:
            pass
    raise SystemExit(0)
# A session starting is not a turn. Said here and not only by the argument,
# because an entry installed earlier still passes `working` for it.
if name == "SessionStart":
    state, flags = "starting", ""
# An edit is real work in this terminal: qoop opens its task record now if it has none, so
# the record never waits on the agent to open it.
if name == "PreToolUse" and (payload.get("tool_name") == "apply_patch" or first_fileish(payload.get("tool_input")) == "apply_patch"):
    try:
        subprocess.run(["qoop", "task", "begin"], capture_output=True, timeout=5)
    except Exception:
        pass
args = ["qoop", "hook-report", "--agent", "codex", "--state", state]
if flags:
    args.append(flags)
session = str(payload.get("session_id") or "")
if session and len(session) <= 128 and all(c.isalnum() or c in "-_." for c in session):
    args += ["--session-id", session]
if name in ("PreToolUse", "PermissionRequest"):
    tool = str(payload.get("tool_name") or "").strip()
    arg = first_fileish(payload.get("tool_input"))
    label = one_line(f"{tool} {arg}".strip())
    args += ["--event", "tool" if name == "PreToolUse" else "blocked"]
    if label:
        args += ["--label", label]
elif name == "UserPromptSubmit":
    args += ["--event", "user"]
    # The head of the request, as the Claude hook sends it: what a task qoop opens is
    # named after.
    prompt = one_line(payload.get("prompt") or "")
    if prompt:
        args += ["--label", prompt]
elif name == "Stop":
    # The turn ended: its last tool is not what the agent is doing any more.
    args += ["--event", "done"]
try:
    subprocess.run(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
except Exception:
    pass
# Mark or compare the turn after the report, so the state never waits on its git calls.
turn(payload, "UserPromptSubmit", "Stop")
# A session starting or resuming: tell the agent the short rules for recording its task,
# and the task it has open. After the report, so the state is never late for it; quiet on
# any failure, and qoop itself prints nothing in the qass space. Codex adds this output
# to what the agent reads.
# With every request too, one line about the task: given once, the rules were read and then
# not followed.
if name in ("SessionStart", "UserPromptSubmit"):
    ask = ["qoop", "task", "rules"] + (["--turn"] if name == "UserPromptSubmit" else [])
    # The request itself goes along on standard input: a question this conversation left the
    # owner comes back once, at his own next prompt.
    prompt = payload.get("prompt") if name == "UserPromptSubmit" else None
    prompt = prompt if isinstance(prompt, str) else ""
    if prompt:
        ask += ["--prompt", "-"]
    try:
        # Run where the agent works (the payload cwd), as the other calls do: the repo
        # block follows it.
        here = str(payload.get("cwd") or "")
        here = here if os.path.isdir(here) else None
        got = subprocess.run(ask, input=prompt, capture_output=True, timeout=2, text=True, cwd=here)
        rules = got.stdout.strip()
        if got.returncode == 0 and rules:
            sys.stdout.write(rules + "\n")
    except Exception:
        pass
' 2>/dev/null && exit 0
fi

# Without python a sub-agent event has nothing to say: it is never a state.
[ "$state" = subagent ] && exit 0
# shellcheck disable=SC2086
qoop hook-report --agent codex --state "$state" $flags >/dev/null 2>&1 || true
exit 0
