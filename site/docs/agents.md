# Supported agents

qoop recognises an agent by what is running in the terminal, even when it runs through a
runtime (`node`, `bun`, `python`): an agent installed as a node package reads as itself, not
as `node`. It then reads what the agent is doing from its screen, and from its hook when one
is installed.

States: `starting`, `working`, `blocked` (waiting for you), `done`, `failed`, `idle`,
`uncertain` (two sources disagree, which never pages you) and `sleeping` (put to sleep by
hand or after it sat idle, conversation kept; see [Sleep](#sleep)).

What you see is one status per agent, decided by qoop and the same in the interface, the
notch, the phone and the web app (`status` in `qoop agents --json`): `blocked` (needs you: a
dialog, an open question, or its task waiting on you), `failed`, `working` (its turn, or
sub-agents it waits on), `starting`, `background` (its turn is over and a shell or monitor it
started still runs), `done` (a finish nobody has looked at yet), `parked`, `idle` and
`unknown`. A `done` clears everywhere at once when you look at it: its tab on screen in a
window in front, with a key or a touch there in the last minute, for a moment; typing in it;
or putting it away on the phone.

A restart or a reboot ends what an agent ran in the background (shells, monitors, sub agents),
and the agent does not know. qoop writes down how many each agent has running, and when it
resumes the agent after a restart it keeps that number: the agent's row reads
`restart ended N jobs` and `lost_background` in `qoop agents --json` carries it, so qass or
you can prompt the agent. The agent is also told once, in the rules its hook prints at its
next session start, to check what it still needs and start it again. A tab that went to sleep
on purpose, or an agent you quit, has nothing owed.

The desktop app, the phone and the notch count what needs you the same way: agents that are
`blocked` or `failed`, plus the other things waiting on you in the Inbox. An agent whose question
you handed to qass is held under With qass and leaves the count, and a `done` nobody has looked at
is listed apart and is not counted. The notch reads only the agents, so it counts the agents that
need you by that rule and always points to the Inbox for questions from qass. `qoop agents --watch --json`,
which the notch reads, says `with_qass` for an agent only while the question is with qass
by the same rule as the desktop's Inbox: qass runs, watches and does not skip that agent. A
question handed while qass is stopped or paused is counted again, and one you keep from qass is
never held under With qass. The terminal interface counts a blocked agent as needing you whether
or not its question went to qass.

## Detected agents

Every agent's rules are written from its own sources, and the table says which. Where those
sources give the words but not where they are drawn, the screen is not read and the generic
rules or the hook carry the state.

| Agent | Screen rules | Hook | Written from |
|---|---|---|---|
| Claude Code | yes | full | its package's strings, plus screens from real sessions |
| Codex | yes | full | its open source, plus screens from real sessions |
| OpenCode | yes | full (plugin) | its open source, plus screens from real sessions |
| Gemini CLI | yes | full | its open source |
| Cursor agent | yes | partial | its package |
| Pi | yes | full (extension) | its open source |
| Grok Build, Crush | yes | full | their open source |
| Kiro CLI | yes | full | its package |
| Antigravity CLI | yes | full | its binary and documentation |
| Amp | resume only | not set up by `qoop hooks install` | its package (no screen layout in it) |
| Qwen Code, Kilo, Cline, Kimi, Maki, Hermes | yes | none or conversation id | their open source |
| GitHub Copilot CLI, Factory Droid, Qoder CLI | yes | none or conversation id | their packages |
| Devin | working and idle only | none | its binary and documentation |
| Muse | startup gates only | none | its binary and documentation |
| Aider, Goose | generic | not set up by `qoop hooks install` | generic rules |

Grok Build also runs the hooks of Claude Code and Cursor. qoop's Claude, Codex and Cursor hooks
stay quiet there, so a Grok tab is reported once, as Grok. Crush reports through its hook only
when each tab runs its own Crush: in client-server mode one shared server runs every tab's
hooks, and the screen carries the state.

Not in a release yet: Claude Code, Codex, Gemini CLI and OpenCode also get the `qoop` MCP
server, through which a space's GitHub, Slack and Linear connections reach its agents.
OpenCode gets them only when run as `opencode --standalone`. See
[Hooks and skills](#hooks).

Anything else is read by the generic rules, and a shell reads as a shell.

## Names that other programs use

`pi`, `hermes`, `kilo`, `muse` and `maki` are also the names of unrelated programs, so they
count as agents only when the process shows it: the package it came from or a runtime
running it. A plain `kilo` editor is never treated as an agent, so idle sleep and
restore never act on it. Muse installs only a launcher named `muse`, so it is not
recognised yet.

## Overriding a rule

Rules live in manifests you can override without a release: put a manifest with the same id
in `~/.config/qoop/agent-detection/` and run `qoop reload-manifests`. `qoop agents explain
<terminal>` says which rule last matched and which source holds the state.
