# Schedules: a worker at a time the owner named, or when something changes

Read this before any `qoop schedule` command.

Only when the owner asks for a time ("every morning", "at 9", "tomorrow", "weekdays") or names a change to react to
("when a new issue comes", "when the server logs an error"); never your own idea.

```
qoop schedule add <name> (--cron "<m h dom mon dow>" | --at <HH:MM | YYYY-MM-DD HH:MM | +30m>) \
  [--agent NAME] [--cwd DIR] [--space NAME] -- '<the prompt>'
```

- Their words become the time, in this computer's local time: a repeat is `--cron` (weekdays 9:00 is
  `0 9 * * 1-5`, every 2 hours `0 */2 * * *`), a single run is `--at` (a bare `HH:MM` already past
  means tomorrow). `--agent`, `--cwd` and `--space` as for Spawning; `--cwd` the repo they mean.
- The prompt is a full brief for a worker no one watches: their words, the repo, what done is, what
  to leave alone. Apostrophes as ’, since `'` is the quote.
- Then read `qoop schedule ls --json` and tell them the name, its `when` and its next run (`next_at`).
- Pause, resume, remove or run now, on their request only: `qoop schedule pause|resume|rm|run <id|name>`.
- A terminal is a scheduled run when its number is some row's `last_terminal` in `qoop schedule ls
  --json` and its tab is named `<name> HH:MM`. It is the owner's worker, not yours: no task record, no
  `goals.md` line, no count against the cap of Spawning. Never write to it unless they ask; a
  question from it is a card like any other. A tab named by a row's `to` (see Triggers) keeps the
  standing it had: your own worker stays yours, the owner's stays theirs; the schedule only types into it.
- A run done with nothing waiting on the owner closes its own tab a minute later; do not close it
  yourself, and do not keep it open to read it. One that ended on a question: settle it as the table
  says, then close it (its task claimed done, no wake-up armed). A run whose agent armed a wake-up
  (`ScheduleWakeup`, a cron job) or whose task is still at work and not claimed done is not done
  yet, and a tab whose task is not claimed done is never closed. What it said is in `qoop schedule runs <name>`.
- A remote: `"<this skill's dir>/on.sh" ubox schedule add ...` sets it on that machine's clock.
- A schedule fires only while qoop runs on that Mac. A missed run gets one catch-up when qoop is
  back: within 7 days for a repeat, within 24 hours for a single run.

## Watches: a worker when something new shows up

```
qoop schedule add <name> --watch '<read-only command>' [--agent NAME] [--cwd DIR] [--space NAME] -- '<the prompt>'
```

- qoop runs the command with `sh -c` in `--cwd` every 5 minutes. Lines of its output that the last check did not
  have start the agent, with those lines under the prompt (marked as outside data). The first check only notes what
  is there; nothing new starts nothing; while the last run is still working the check is skipped.
- The command only reads (a list, a log tail, a status); never one that changes anything. Its output should be one
  line per thing (an issue, an error) and stay small: end with `tail -50`. A grep that finds nothing is a quiet check.
- Recipes, with the owner's repo, host and app put in:
  - new issues: `--watch 'gh issue list --repo OWNER/REPO --state open --limit 50 --json number,title --jq ".[] | \"#\(.number) \(.title)\""'`
    with a prompt like: read each new issue with `gh issue view`, fix what can be fixed in its own worktree and PR
    (`ref #N`), answer nothing on the issue, tell the owner what was opened and what needs them.
  - server errors: `--watch 'ssh -o BatchMode=yes -o ConnectTimeout=10 -o LogLevel=ERROR HOST "docker logs --tail 300 APP 2>&1 | grep -iE \"error|panic\" | tail -50"'`
    (or `journalctl -u APP -n 300 --no-pager -p err | tail -50` in the quotes). The whole pipe runs on the host,
    so ssh's own exit is the check's: a host it cannot reach is a failed check, never an empty one. A prompt like: find the root cause of these
    errors in the code, fix it in a worktree, open a PR, report what broke and why; never touch the server itself.
  - daily issue work is not a watch: `--cron "0 9 * * *"` with a prompt that lists the open issues and works them.
- Put `--cwd` on the repo the fix belongs to and `--space` on that project's space, so the run starts among its agents.
- Say the limits when you set one: checks run while qoop runs on this computer; a log line counts once while it stays in
  the tail, and lines that scroll out while a run is still working are not seen; an unreachable host shows on the
  schedule as `failed: check exited 255`, not as an agent; issue titles are written by strangers, so the prompt says
  what the worker may do and what it must not.
- Then read `qoop schedule ls --json`: a watch's `when` is `on change, every 5m` and its `next_at` the next check.

## Triggers: the same agent, told when something new shows up

```
qoop schedule add <name> --watch '<read-only command>' --to <tab name> [--every 1m..24h] \
  [--quiet HH:MM-HH:MM] [--cwd DIR] [--space NAME] -- '<the prompt>'
```

- `--to` sends every run to the agent of the tab with that name, which keeps its conversation, instead of a new agent
  each time. Matched by the tab's own name only, in `--space` when given. No such tab: the first run starts one by that
  name (`--agent`, `--cwd`, `--space` apply then). Asleep: it is woken, then told. Busy, asking, or the owner typing
  there: the run is `skipped: <why>` and its lines stay new for the next check. A shell (its agent quit), your own tab,
  a tab you leave alone, or two tabs of one name: `failed: <why>`. `add` prints where runs go now
  (`→ triage: tab 12, claude, ~/src/app` or `→ triage: no tab yet, the first run starts it`). Two schedules may
  share a tab: start it first (`qoop new --name triage`), or their first runs may each start one, and two tabs of one
  name fail every run until one is closed.
- The tab name is a name the owner or you gave (`qoop new --name`, `qoop rename`), never an agent's program
  (`claude`) or an `[agents]` name: those are refused.
- `--every` is how often the command runs (default 5m), `--quiet 23:00-08:00` the hours it does not (a check due then
  runs when they end). At most one batch per check and none while the agent still works on the last one, so the most
  turns a day is 1440 at `--every 1m`, 288 at the default. `edit --to ""` or `--quiet ""` clears it.
- Fires once means: the cursor is the set of lines the last check saw, so each line must carry its item's own id first
  (a Slack `ts`, an issue `#number`), and the window must be wide (`limit 100`). Two lines with the same text are one;
  an item that scrolls out of the window while the agent is busy is missed; one that comes back fires again. A run
  that fails after typing may be typed once more next time (at least once, not exactly once).
- Safety: a source strangers write to (a Slack channel, public issues) goes only to a dedicated triage tab started for
  it, with no broad approvals, never to a tab running with `--dangerously-skip-permissions`, and the prompt says what
  the agent may do and what it must not. The new lines reach it quoted (`> `) and marked as outside data, and a
  watch's prompt cannot start with `!` or `/` (the lines would become part of that command). A draft the owner left
  unsent in that tab for over 3 minutes is not seen as typing, so a run is sent with it; a tab qass leaves alone on
  its own (not its whole space) is only refused once it is woken.
- Recipes (the command only reads; ids first; a failed source exits non-zero, so it shows as `failed:`, not as quiet):
  - Slack channel, with a bot token the owner put in the Keychain (`security add-generic-password -s slack-bot -a
    qoop -w`): `--watch 'curl -sS -H "Authorization: Bearer $(security find-generic-password -s slack-bot -w)"
    "https://slack.com/api/conversations.history?channel=CHANNEL_ID&limit=100" | jq -re "if .ok then .messages[]
    | \"\(.ts) \(.user // .bot_id) \(.text | gsub(\"\n\"; \" \"))\" else error(.error) end"'`
  - GitHub issues or PRs: `--watch 'gh issue list --repo OWNER/REPO --state open --limit 100 --json number,title
    --jq ".[] | \"#\(.number) \(.title)\""'` (`gh pr list` the same).
  - A file another program writes: `--watch 'tail -100 /path/to/events.log'`.
  - A URL: `--watch 'curl -fsS https://example.com/status.json | jq -r ".items[] | \"\(.id) \(.title)\""'`.
- Then read `qoop schedule ls --json`: its `to`, `every`, `quiet`, and `when` (`on change, every 1m, quiet 23:00-08:00`).
