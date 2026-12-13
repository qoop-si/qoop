---
name: qoop
description: "Work with the coding agents running in qoop terminals: see who is there, understand one before writing to it, send it text, wait for it to finish, read its screen and transcript, and start new agents in terminals or git worktrees. Use when the user mentions qoop, tabs, terminals, worktrees, or another agent's session."
license: AGPL-3.0-or-later
metadata:
  author: qoopsy
  repository: https://github.com/qoop-si/qoop
allowed-tools: Bash(qoop:*) Read
---

# qoop: agents in terminals

qoop holds shells and coding agents in terminals (tabs). Rule one:
**understand before writing.** Look first (`agents`, `context`),
then write (`send`, `prompt`).

## Who is there

```bash
qoop agents [--json]              # every terminal: number, state, program, session
qoop agents explain <target>      # why one terminal reads the way it does
```

`<target>` is a terminal number, an exact tab name, or an exact program
name. Two matches means `ambiguous`; none means `no such agent or terminal`.

## Understand one

```bash
qoop context <target> [--last N] [--role user|assistant] [--lines N] [--json]
```

One call: who it is, whether it is writable, its live screen and its
recent transcript window. Defaults: last 20 messages, full trimmed screen.

`writable=no` means write to **neither** `send` nor `prompt`:

* `trust_required`: a trust dialog is up; answer it in the terminal first.
* `blocked`: the agent asks a question; do not type over it.

## Write to one

```bash
qoop prompt <target> <text>   # text plus Enter; refused when blocked or trust_required
qoop prompt <target> --wait [--timeout SECS] <text>  # the same, then wait for that turn
qoop send <terminal> <text> [--enter]  # raw typing; enforces nothing, check context first
```

Only `prompt` refuses; `send` checks only that the terminal exists. Both
refuse empty text. Put `prompt` flags right after the target
(`prompt X "text" --wait` is refused, not typed).

`prompt --wait` waits for the turn the prompt caused, with `wait`'s exit
codes. An agent busy when it arrived must stay stopped for 2 s first: it
may have folded the prompt into its turn or queued it.

A prompt from another qoop terminal starts `[from <space> / <name>, tab <n>]`: who wrote it and
where to answer (`qoop prompt <n> ...`). When you tell the owner, or another agent, about an agent,
name it that way and write it as a link, `[<space> / <name>](<link>)`: tapping or
ctrl-clicking it opens that agent. `qoop agents --json` gives `ref` and `link` to copy; the `link` (`qoop://tab?t=<n>&s=<id>`)
names the agent, so it never opens another one that took the tab. A link built from a tag's `tab <n>` alone has no id. Never a
branch name (`crw-83`), a bare tab number or `<space>-<n>`: the owner knows the space and the name,
not those. Plain text without link syntax where text is not markdown (a question card's fields).

```bash
qoop send <terminal> --key esc              # interrupt an agent
qoop send <terminal> --key down --key enter  # pick the next menu option
```

Keys: `enter esc tab shift-tab backspace space up down left right home end
pageup pagedown ctrl-a..ctrl-z`. Text and `--key` do not mix in one call.

`send`, `prompt` and `close` take `--generation G` (from `agents`): refused
when the process in that terminal is no longer the one you read. Pass it
whenever you write based on something you read earlier.

## Read from one

```bash
qoop read <terminal> [--lines N]                          # live screen
qoop history <target> [--last N] [--role user|assistant] [--json]  # transcript window
```

`history` reads the agent product's own store, local files only
(file transcripts tail at 8 MiB; the opencode database reads whole).
`--last` max 200, default 20. `no session id reported` means the agent's
hook never reported its conversation: run `qoop hooks install`.

## Wait instead of polling

```bash
qoop wait [target...] [--until idle,blocked] [--timeout 600] [--json]
qoop wait <target> --match "TEXT" [--until STATE] [--timeout 600]
```

Returns once a target is in one of the states (already there counts) and
prints the matching rows. Default states `idle,done,blocked,failed`; no
target means every agent terminal but yours. Exit 124: timeout; exit 1: a
target closed. Wait on busy terminals, not idle ones. A state that comes
and goes in a blink can be missed; `idle` and `blocked` last until someone
answers. Right after writing, use `prompt --wait`: a bare `wait` on an
agent that has not started returns at once. `--match` reads the live
screen only, not the scrollback; with `--until` both must hold.

## Start and end terminals

```bash
t=$(qoop new --name worker --cwd ~/repo -- <agent>)  # prints the number
qoop new --space review -- <agent>                     # a space by id or name
qoop close <terminal>                                  # never your own
qoop worktree new <branch> [--base REF] [--no-setup] [-- <agent>]   # a worktree and a terminal in it
qoop worktree setup [<branch|path>]                    # set a worktree up again
qoop worktree finish <branch|path> [--pr|--merge|--discard] [--base REF]
qoop worktree ls [--json]
qoop worktree ls --stale [--json]                      # clean ones that are merged or old
qoop worktree rm <branch|path> [--force]
```

Parallel or helper work is for your own sub-agents (Claude: the Agent tool;
Codex, opencode, Gemini: their own), not for a new tab. A tab is a terminal
the person sees in their sidebar. Open one with `new` or `worktree new` only
when the person or qass asked for it, or the work needs a different agent
product, or a long-lived session the person will talk to themselves. A tab
you opened is yours to close once its work is done and nothing waits on the
person there; "close only when asked" below is for tabs you did not open.

`<agent>` is the command that starts one: `claude`, `codex`, `gemini`, `opencode`.
`new` never starts qoop; a new `--space` name is made once. `worktree new`
adds `<repo>-wt-<slug>` beside the repository (the branch lowercased, other
characters as dashes) with a terminal named after the branch; a branch only
on a remote is checked out tracking it. Before the terminal opens, the
worktree is set up from its space's `[spaces.<name>.worktree]` in
`config.toml` (`copy` for ignored files, `setup` for a command; each worktree
has `QOOP_WORKTREE_INDEX`, 0 for the main checkout). Stdout says
`setup=done`, `none`, `skipped` (`--no-setup`) or `failed`; a failure keeps the
worktree, opens no terminal and exits 1, and `worktree setup <branch>` retries
(also for a worktree made by plain `git worktree add`; not on the main
checkout). `worktree rm` refuses while any process is inside it (`--force` only
overrides a dirty tree); run it from outside. The branch is kept.

`worktree finish` ends the work. Plain: refused with uncommitted changes or any
process inside (run it from outside), and refused unless the branch is proven
merged into the base; then it removes the worktree, the branch and
`origin/<branch>`. `--pr` pushes and opens a pull request (`pr=<url>`) and keeps
the worktree and branch. `--merge` fast-forwards the main checkout's branch
locally, never pushing. `--discard` drops the worktree and the branch with their
changes, the only mode that loses work. `worktree ls --stale` only lists the
clean worktrees that are merged or old, with `why=`.

```bash
qoop race new <name> --agents A,B[,...] [--base REF] [--wait [--timeout SECS]] -- <prompt>|-
qoop race ls <name> [--test CMD]
qoop race rm <name> [--keep AGENT] [--force]
```

A race is the person's or qass's: from a worker agent's terminal `race new` and
`race rm` are refused, so never start or drop one as a worker. It gives 2 to 5 agents the same prompt,
each on `race/<name>/<agent>` in its own worktree and tab, from one base commit
(the ref `refs/qoop/race/<name>`). Each racer is told: change files in its
worktree only, no commit, push, PR, merge, closing its tab or starting agents,
end with a self-report. `--wait` prints an `end=` per racer (finished, failed,
blocked, sleeping, closed, exited, not-started), exit 0 only when all finished; a
blocked line names the `qoop wait` to keep waiting. `race ls` shows each racer's
status, files, lines added and removed since the base, and `--test` results. End
it with `race rm <name> --keep <winner> --force` (losers are dirty, a working
racer is never dropped); after the winner lands, `race rm <name> --force`.

## Supervising other agents

1. `qoop agents --json`: note each worker's `terminal` and `generation`.
2. `qoop wait <busy terminals> --timeout 600`: sleep until one needs you
   (right after a prompt, `prompt --wait` covers this step).
3. `qoop context <n>`: read what it did or what it asks.
4. Answer: blocked on a menu -> `send <n> --key ... --generation G`;
   finished -> `prompt <n> "next task" --generation G`.
5. Back to 2.

When you supervise for a person:

* Read only until they approve: `agents`, `context`, `history`, `read`,
  `wait`. Report each worker that finished with its answer, and each one
  that is blocked with exactly what it asks and every option it offers.
* Propose the exact command, with `--generation`, and write nothing to a
  worker until the person approves that action.
* Before writing, read that worker again; after writing, confirm with
  `wait` and `context` and report what you saw, not what you expected.
* Never `stop` qoop or `sleep` a space, and `close` a worker only when
  asked. Sit in a space of your own, so putting the workers' to sleep
  cannot end you.
* In Claude Code this skill pre-approves `qoop` for one turn only; a
  supervisor runs for many. Start it with
  `claude --allowedTools "Bash(qoop *)"` and run each `qoop` command on its
  own, without pipes, so that rule covers it.

## Spaces and sleep

```bash
qoop ls [--json]               # spaces: id, name, state, tabs, which sleep
qoop sleep --tab <terminal>    # end one tab, keep it; refused with reasons
qoop sleep <space>             # every tab of a space that can sleep
qoop wake --tab <terminal>     # bring one tab back; `wake <space>` all of it
qoop wake                      # the tab that slept last
qoop space dir <id|name> [path] # the folder its new tabs start in: print or set
qoop space rm <id|name>        # drop a space with no tabs; refused if it has any
qoop restart                   # daemon onto the qoop on disk, every tab still running
qoop stop                      # end qoop; what was awake comes back next open
```

One qoop per machine; spaces group tabs. A sleeping tab runs nothing; on
wake its agent resumes its own conversation. A sleep is refused while a tab
runs a command, an agent is busy or has not reported its conversation, or a
job runs in the background. `qoop agents` lists only what is awake (an
empty list when nothing is).

## Testing what you build

Run your own browser and simulator tests headless and read the screenshots yourself (headless
Chrome or Playwright `headless: true`; `xcrun simctl boot` and `xcrun simctl io <udid>
screenshot`, never `open -a Simulator`; Android `-no-window` and `adb exec-out screencap`). Open
a window only when the owner asks to see something, and close every browser, simulator and
emulator you started.

## Show the result

When the work ends with something to look at, put it on the owner's phone before you say it is
done: `qoop show <file> --note "<what it shows>"`. The phone lists it and opens it in its own
viewer; `qoop show <url>` does the same for a public url (a deploy, a PR). A dev server running
here is shown as `qoop show http://localhost:<port>`: the phone opens it as a live preview of the
running site, hot reload included, for as long as the server runs. Write captures to
`"${TMPDIR:-/tmp}"`, never into the repo:

- the screen: `screencapture -x "${TMPDIR:-/tmp}/shot.png"`
- a clip of 15 s or less: `screencapture -v -V 15 "${TMPDIR:-/tmp}/clip.mov"`, then shrink it with
  `avconvert --preset Preset1280x720 --source "${TMPDIR:-/tmp}/clip.mov" --output "${TMPDIR:-/tmp}/small.mov"`
- a simulator: `xcrun simctl io booted screenshot "${TMPDIR:-/tmp}/sim.png"` or
  `xcrun simctl io booted recordVideo "${TMPDIR:-/tmp}/sim.mov"`
- a browser: a Playwright screenshot or video
- a long report: write it to a file and show the file

A file is at most 25 MiB. A local url is written `http://localhost:<port>` (or `127.0.0.1`,
`[::1]`) with a port from 1024; `0.0.0.0` and `*.localhost` are refused. The path is read again
when the owner opens it, so a file changed or deleted since must be shown again.

## Tasks

```bash
qoop task new [--replace] "<outcome>"  # open this terminal's task (one at a time)
qoop task plan -                       # stdin: acceptance, plan, how it is verified, risks
qoop task stage <stage>                # investigating planning implementing reviewing verifying waiting-human
qoop task evidence "<check: result>"   # a check that proves an acceptance point
qoop task done "<summary>"             # a claim; checked outside the agent
qoop task ask "<question>" "<label>" "<label | why>" [--pick a]   # ask the owner (2 to 4 options)
qoop task close <id> --verified|--failed [reason]   # qass or the person ends it
qoop task ls [--json]                  # open tasks, every terminal
qoop task show [id] [--before E] [--json]           # one task and what was recorded
```

The record lives in qoop, not the repo, and outlives a crash, a restart or
a compaction. An agent inside qoop gets the short rules at session start
(`qoop task rules`). `qoop agents --json` rows carry `task: {id, goal,
stage, claimed}`. A task named by id needs no terminal; without one the
command speaks for its own terminal (`QOOP_TERMINAL`, `QOOP_TOKEN`). What
an agent wrote there is its own account: check it before acting on it.

`qoop task ask` puts a card `Q<n>` with one-tap options in the owner's
inbox and on his phone, and returns at once: the agent goes on with what
does not depend on the answer, which is typed into its tab at its next
rest. A card he leaves unanswered for a day is set aside as `left`; the
next time he prompts that conversation, its turn line tells the agent once,
and it asks again if the question still matters.

## Schedules

```bash
qoop schedule add <name> (--cron "<m h dom mon dow>" | --at <HH:MM | YYYY-MM-DD HH:MM | +30m> | --watch '<command>') [--agent NAME] [--cwd DIR] [--space NAME] -- <prompt>
qoop schedule ls [--json]
qoop schedule edit <id|name> [--name NAME] [--cron ... | --at ... | --watch ...] [--agent NAME] [--cwd DIR] [--space NAME] [-- <prompt>]
qoop schedule pause|resume|rm|run <id|name>
```

Times are this Mac's local time. A `--watch` runs its read-only command every 5 minutes in `--cwd` and starts the
agent when the output has lines the last check did not. A worker never schedules on its own: only qass, or the owner, does,
and the daemon refuses a schedule write from a worker terminal. A scheduled run is a terminal like
any other (its tab is `<name> HH:MM`), found as some row's `last_terminal` in `schedule ls --json`.
