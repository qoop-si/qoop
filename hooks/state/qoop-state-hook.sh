#!/bin/sh
# qoop state hook, shared by Antigravity CLI (agy), Grok Build, Crush and Kiro CLI.
#
# Each of these runs a hook per event from its own configuration, so which state an event
# means is the script's first argument, as for Gemini's. Which agent it reports for is its
# file name: `qoop hooks install antigravity grok crush kiro` writes one copy per agent,
# `qoop-<agent>-hook.sh`, and registers it:
#
#   antigravity  ~/.gemini/config/hooks.json, a hook named `qoop` at the root
#     { "qoop": { "SessionStart": [{ "command": "/path/to/qoop-antigravity-hook.sh starting" }],
#                 "PreInvocation": [{ "command": "... working" }],
#                 "Stop": [{ "command": "... idle" }] } }
#   grok         ~/.grok/hooks/qoop.json ($GROK_HOME/hooks), in Claude's shape: see
#                hooks/grok/qoop.json
#   crush        ~/.config/crush/crush.json ($CRUSH_GLOBAL_CONFIG/crush.json)
#     { "hooks": { "TurnStart": [{ "command": "/path/to/qoop-crush-hook.sh working" }], ... } }
#                SessionStart starting, TurnStart, PreToolUse and PermissionResult working,
#                PermissionRequest blocked, TurnEnd, Interrupt and SessionEnd idle,
#                StopFailure failed
#   kiro         ~/.kiro/hooks/qoop.json ($KIRO_HOME/hooks): see hooks/kiro/qoop.json
#
# The payload on stdin names the event and the conversation, spelled each agent's way:
# `hook_event_name` or `hookEventName`, and `session_id` (Crush, Kiro, Grok), `sessionId`
# (Grok) or `conversationId` (Antigravity), with `GROK_SESSION_ID`, `KIRO_SESSION_ID` and
# `CRUSH_SESSION_ID` from the environment behind them. The id goes along as `--session-id`,
# which is what lets a restored tab come back to this conversation.
#
# A prompt (`UserPromptSubmit`, Crush's `TurnStart`, Antigravity's first model call of a
# turn, `PreInvocation` with `invocationNum` 0) adds a `user` event with the prompt's head; a
# tool call adds a `tool` event labelled with the tool and its command or path; a turn's end
# adds `done`. Antigravity stops after each run of the model: only a `Stop` with `fullyIdle`
# true ends its turn, and any other is left unreported. Grok's `Notification` is blocked only for the kinds that wait on the person
# (`permission_prompt`, `elicitation_dialog`), and its events from inside a sub-agent (with
# `subagentType`) are not the tab's: only `SubagentStart`/`SubagentStop` (argument
# `subagent`, never a state) count them beside the tab, by `subagentId`.
#
# At a session's start and with every prompt, an agent that takes a hook's output as context
# is told the short rules for recording its task (`qoop task rules`): Kiro as plain text,
# Antigravity as an injected system message. Grok and Crush drop that output, so they are
# not told.
#
# Crush in client-server mode (`CRUSH_CLIENT_SERVER` true) runs its hooks in one background
# server shared by every tab, with the environment of the tab that started it: a report from
# there would land on that tab, so none is sent.
#
# A hook that errors fails open and the screen reading keeps working: this exits zero in
# every case. Without python3 the state alone is reported (nothing for Grok, whose payload
# decides too much of it).

set -eu

# A terminal started before the rename carries the old names.
export QOOP_TERMINAL="${QOOP_TERMINAL:-${QORO_TERMINAL:-}}" QOOP_TOKEN="${QOOP_TOKEN:-${QORO_TOKEN:-}}"
[ -n "${QOOP_TERMINAL:-}" ] || exit 0
[ -n "${QOOP_TOKEN:-}" ] || exit 0
# The installer puts qoop in ~/.local/bin, which a stock Mac does not have on PATH until
# the person adds it: looked for there too, rather than every hook going quiet.
command -v qoop >/dev/null 2>&1 || PATH="${HOME:-/nonexistent}/.local/bin:$PATH"
command -v qoop >/dev/null 2>&1 || exit 0

# The agent this copy is for, from the name the installer gives it.
agent=$(basename "$0")
agent=${agent#qoop-}
agent=${agent%-hook.sh}
case "$agent" in
  antigravity | grok | kiro) ;;
  crush)
    # Go's strconv.ParseBool, which is how Crush reads it.
    case "${CRUSH_CLIENT_SERVER:-}" in
      1 | t | T | true | TRUE | True) exit 0 ;;
    esac
    ;;
  *) exit 0 ;;
esac

state="${1:-}"
case "$state" in
  working) flags="--visible-working" ;;
  blocked) flags="--visible-blocker" ;;
  idle) flags="--visible-idle" ;;
  starting | failed) flags="" ;;
  subagent) flags="" ;;
  *) exit 0 ;;
esac

# The report runs inside python with an argv list, never through shell
# interpolation: a command or a path can hold spaces, quotes, `$`, backticks
# and newlines, and none of those may reach a shell word.
if command -v python3 >/dev/null 2>&1; then
  QOOP_HOOK_AGENT="$agent" QOOP_HOOK_STATE="$state" QOOP_HOOK_FLAGS="$flags" python3 -c '
import hashlib, json, os, subprocess, sys, tempfile

AGENT = os.environ["QOOP_HOOK_AGENT"]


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


def turn(starts, cwd, session):
    # A turn that changed the files or the history, by any tool, is real work: qoop opens the
    # task record at its end if none is open. Marked when the request arrives, compared when the
    # turn ends in the same directory; the mark is removed either way.
    base = os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir()
    name = "qoop-turn-%d-%s-%s" % (os.getuid(), os.environ.get("QOOP_TERMINAL", "0"), session or "none")
    path = os.path.join(base, name)
    try:
        if starts:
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


def text(*keys):
    for key in keys:
        value = payload.get(key)
        if isinstance(value, (str, int)) and not isinstance(value, bool) and str(value).strip():
            return str(value).strip()
    return ""


def one_line(value, limit=120):
    return " ".join(str(value).split())[:limit]


def first_fileish(tool_input):
    if not isinstance(tool_input, dict):
        return ""
    for key in ("description", "command", "file_path", "filePath", "path", "pattern", "url"):
        value = tool_input.get(key)
        if isinstance(value, str) and value.strip():
            return value.strip()
    return ""


def report(*args):
    try:
        subprocess.run(["qoop", "hook-report", "--agent", AGENT, *args], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
    except Exception:
        pass


# `PreToolUse`, `pre_tool_use` and `preToolUse` are one event.
event = str(payload.get("hook_event_name") or payload.get("hookEventName") or "").replace("_", "").lower()
state = os.environ["QOOP_HOOK_STATE"]
flags = os.environ.get("QOOP_HOOK_FLAGS") or ""

# Grok runs its hooks inside a sub-agent too, naming its type: that is not the tab.
if payload.get("subagentType") and state != "subagent":
    raise SystemExit(0)
if state == "subagent":
    called = text("subagentId", "subagent_id", "agent_id")
    flag = {"subagentstart": "--subagent-start", "subagentstop": "--subagent-end"}.get(event)
    if called and flag:
        report(flag, called)
    raise SystemExit(0)
# Antigravity stops after each run of the model; only `fullyIdle` says nothing more runs.
# Protobuf JSON leaves a false out, so a missing one is not idle either.
if AGENT == "antigravity" and event == "stop" and payload.get("fullyIdle") is not True:
    raise SystemExit(0)
# Grok fires `Stop` (reason `shutdown`) after `SessionEnd` when it quits, and once more on
# a resumed session as it quits: no turn ended there.
if AGENT == "grok" and event == "stop" and payload.get("reason") == "shutdown":
    raise SystemExit(0)
kind = text("notificationType", "notification_type")
if event == "notification" and kind not in ("permission_prompt", "elicitation_dialog"):
    raise SystemExit(0)

# A sub-agent runs a conversation of its own inside the tab: Antigravity gives it its own
# `conversationId` under the tab root one, Crush names its session `<message>$$<call>`. Its
# events are not the tab, and its id is not the one a restart resumes.
root = text("rootConversationId")
if root and text("conversationId") and text("conversationId") != root:
    raise SystemExit(0)
session = root or text("session_id", "sessionId", "conversationId")
for name in ("GROK_SESSION_ID", "KIRO_SESSION_ID", "CRUSH_SESSION_ID", "ANTIGRAVITY_CONVERSATION_ID"):
    session = session or os.environ.get(name, "")
if "$$" in session:
    raise SystemExit(0)
# ASCII letters, digits, `-` and `_` only, as qoop reads a session id back, and never a
# leading dash, which a command line would read as a flag.
if not (
    session
    and len(session) <= 128
    and not session.startswith("-")
    and all((c.isascii() and c.isalnum()) or c in "-_" for c in session)
):
    session = ""

# Antigravity reports a prompt as PreInvocation: the first model call of a turn (it carries
# lastUserInput) is the prompt. Its payload leaves a zero `invocationNum` out.
prompted = event in ("userpromptsubmit", "turnstart") or (
    event == "preinvocation" and not payload.get("invocationNum")
)
ended = event in ("stop", "turnend", "interrupt", "stopcancelled")
# A session starting is not a turn, whatever the argument says. Kiro starts its session
# after the `UserPromptSubmit` of the first prompt, inside that turn, and Grok once its input
# box is already at rest (at launch and on a resume): only the id is news there.
if event == "sessionstart":
    state, flags = "starting", ""
args = [] if (AGENT in ("kiro", "grok") and event == "sessionstart") else ["--state", state] + ([flags] if flags else [])
if session:
    args += ["--session-id", session]
if event == "pretooluse":
    call = payload.get("toolCall") if isinstance(payload.get("toolCall"), dict) else {}
    tool = text("tool_name", "toolName") or str(call.get("name") or "")
    called = payload.get("tool_input") or payload.get("toolInput") or call.get("args")
    label = one_line(f"{tool} {first_fileish(called)}".strip())
    args += ["--event", "tool"] + (["--label", label] if label else [])
elif event in ("permissionrequest", "notification"):
    # A question names its type, as for Claude; a permission carries no label.
    args += ["--event", "blocked"]
    if kind == "elicitation_dialog":
        args += ["--label", kind]
elif prompted:
    args += ["--event", "user"]
    prompt = one_line(text("prompt", "lastUserInput"))
    if prompt:
        args += ["--label", prompt]
elif state == "failed":
    args += ["--event", "failed"]
elif ended and event in ("stop", "turnend"):
    args += ["--event", "done"]
if args:
    report(*args)
# Sub-agents run inside the turn: none outlives it, and one whose end never came goes too.
if ended and AGENT == "grok":
    report("--subagents", "")
cwd = str(payload.get("cwd") or os.getcwd())
# Mark or compare the turn after the report, so the state never waits on its git calls.
if prompted or ended:
    turn(prompted, cwd, session)
# A session starting, and every prompt: tell the agent the short rules for recording its
# task, and the task it has open, where its hook output reaches the model. After the
# report, so the state is never late for it; quiet on any failure.
if AGENT in ("kiro", "antigravity") and (event == "sessionstart" or prompted):
    ask = ["qoop", "task", "rules"] + (["--turn"] if prompted else [])
    prompt = text("prompt", "lastUserInput") if prompted else ""
    if prompt:
        ask += ["--prompt", "-"]
    try:
        here = cwd if os.path.isdir(cwd) else None
        got = subprocess.run(ask, input=prompt, capture_output=True, timeout=2, text=True, cwd=here)
        rules = got.stdout.strip()
        if got.returncode == 0 and rules:
            if AGENT == "antigravity":
                sys.stdout.write(json.dumps({"injectSteps": [{"systemMessage": {"systemMessage": rules}}]}))
            else:
                sys.stdout.write(rules)
    except Exception:
        pass
' 2>/dev/null && exit 0
fi

# Without python a sub-agent event has nothing to say, and Grok's and Antigravity's payloads
# decide too much (a sub-agent's event, a stop with more to run).
[ "$state" = subagent ] && exit 0
case "$agent" in grok | antigravity) exit 0 ;; esac
# shellcheck disable=SC2086
qoop hook-report --agent "$agent" --state "$state" $flags >/dev/null 2>&1 || true
exit 0
