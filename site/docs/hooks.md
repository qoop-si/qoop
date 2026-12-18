# Hooks and skills

## Hooks

Hooks are optional. Every agent is read from its screen without one. A hook buys two things:
a state known the moment it changes rather than after it is drawn, and the agent's own id
for its conversation, which is what lets a stopped or sleeping tab come back to that conversation.

qoop sets them up by itself: when it is installed or updated, on a computer added over ssh, and
for an agent installed after qoop, which qoop notices within seconds on the computer you are at
and on every ssh computer. Removing one with `qoop hooks uninstall <agent>` keeps it off until
`qoop hooks install <agent>`; the same holds for skills.

| Command | What it does |
|---|---|
| `qoop hooks status` | which are installed, which agents are not on this computer |
| `qoop hooks install` | every agent qoop ships a hook for that is on this computer |
| `qoop hooks install claude` | one of them |
| `qoop hooks uninstall claude` | exactly what was installed, and nothing else |

| Agent | What the hook reports |
|---|---|
| Claude Code, Codex, Gemini CLI, OpenCode | state and conversation id |
| Pi, Grok Build, Crush, Kiro CLI | state and conversation id |
| Antigravity CLI | state and conversation id; no event for a permission prompt, which the screen reads |
| Cursor | partial state |
| Copilot CLI, Droid, Qwen Code, Qoder CLI | conversation id at session start |
| Amp, Goose | `qoop hooks install` does not set up a hook for them; qoop reads them with its generic rules, see [Supported agents](#agents) |

What the installer promises about your configuration files:

- It adds beside what is there, and installing twice changes nothing.
- A file it cannot parse is reported, never overwritten.
- Writes go to a temporary file and are renamed over the real one; a 0600 file stays 0600,
  a symlinked file stays a symlink, and a read-only file is left alone and reported.
- A copy is kept before every write; the first copy and the newest three are kept.
- Uninstalling right after installing gives the file back byte for byte in the common cases,
  and removes a file the install created.

`COPILOT_HOME`, `QWEN_HOME`, `QODER_CONFIG_DIR`, `GROK_HOME`, `KIRO_HOME`,
`CRUSH_GLOBAL_CONFIG` and `PI_CODING_AGENT_DIR` are honoured, and `XDG_CONFIG_HOME` for Crush.
An agent that is already running reads its configuration only at start, so start it afresh
after installing.

## Claude Code

Besides the hook, the install adds 13 allow rules to `permissions.allow` in Claude's
`settings.json`, one for each `qoop task` command an agent runs on its own task:
`Bash(qoop task new:*)`, `stage`, `plan`, `evidence`, `done`, `show`, `ls`, `rules`, `goal`,
`link`, `check`, `steps` and `describe`. Without them Claude asks before each of these, several
times per task. `close`, `add` and `start` are left out on purpose: they end somebody's task or
put new work on the board, so Claude still asks. The rules are not added when one you have
already covers them (`Bash(qoop task:*)`, `Bash(qoop task *)`, `Bash(qoop:*)` or `Bash(qoop *)`).

`qoop hooks uninstall claude` takes out the hook and exactly the rules the install added, never
one that was there before.

## Codex

Codex runs a hook only once you trust it. The installer says so:

> Codex runs these hooks only once trusted: start Codex and pick "Trust all" when it lists them, or use /hooks

Until then `qoop hooks status` shows the hook as installed, but Codex does not run it.

Codex's workspace-write sandbox also keeps qoop's socket out of reach, so a `qoop` command run
from inside Codex cannot reach qoop. The installer says so too, until the setting is in place:

> its workspace-write sandbox keeps qoop's socket out of reach; set sandbox_workspace_write.network_access = true in ~/.codex/config.toml, or run it with full access, for qoop commands from inside Codex

In `~/.codex/config.toml` (in the `[sandbox_workspace_write]` table, if the file has one already):

```
[sandbox_workspace_write]
network_access = true
```

## The `qoop` MCP server (connections)

Not in a release yet: this part describes work that is still on its way to a release.

In the qoop app, `qoop hooks install` also adds one MCP server, named `qoop`, to Claude Code,
Codex, Gemini CLI and OpenCode. Through it the agents of a space get the GitHub, Slack and
Linear connections that space was given (`qoop connect`), read-only unless the space has one
for writing. The entry never changes: it runs the installed qoop, by its full path, as
`qoop mcp`, and that program asks qoop which space the agent is in each time.

| Agent | How the entry is added | When a space's change reaches it |
|---|---|---|
| Claude Code | `claude mcp add --scope user qoop`, Claude's own command | within seconds |
| OpenCode | `opencode mcp add qoop --global`, OpenCode's own command | within seconds, when OpenCode runs `--standalone` |
| Codex | `[mcp_servers.qoop]` in `~/.codex/config.toml` (or `$CODEX_HOME`) | at its next start |
| Gemini CLI | `mcpServers.qoop` in `~/.gemini/settings.json` | at its next start |

- Codex and Gemini's files get the same promises as the hooks above: a copy before every write,
  a temporary file renamed over the real one, and uninstall giving the file back.
- A server of your own already called `qoop` is never replaced or removed; the install says so.
- `qoop hooks uninstall` takes the entry out with the hook: Claude's through its own command,
  Codex's and Gemini's in the file. OpenCode's file is its own and is not edited: uninstall
  prints the one line to delete.
- The daemon adds the entry by itself for an agent installed later, as it does the hook, and it
  reads `CODEX_HOME` from the environment it started with, not from your current shell.
- OpenCode's shared service (`opencode serve --service`) serves every OpenCode window at once,
  so qoop cannot tell which space asks and its agents get no connections. Run OpenCode in a qoop
  tab as `opencode --standalone`.
- `qoop doctor` says T1 for an agent on this computer without the entry (with the command that
  adds it) and T2 while OpenCode's shared service runs.
- A build of the open source alone writes no entry: `qoop mcp` is part of the qoop app.

The space an agent may use is a guardrail against mistakes and against text that tells an agent
what to do, not a sandbox: a program running as you can read this computer's machine key and ask
for any connection's token. Read-only limits what agents are offered, not what a stolen token can
do. Tokens expire on their own, and removing a connection on the connect page revokes it.

## Skills

```
qoop skills install
```

teaches each agent what qoop is for, as a skill placed beside the agent's own skills: how to
look at another terminal before writing to it, how to prompt another agent and wait for it,
how to start work in a new terminal or git worktree. `qoop skills status` and
`qoop skills uninstall` work like the hook commands.
