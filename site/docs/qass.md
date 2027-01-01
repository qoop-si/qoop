# qass

## What it is

qass comes with the skill install: an assistant that sits above every other agent. It is told
when one stops, reads where that work stands (its task, its plan file, the repo's rules),
answers what it can the way you would, and sends you only what needs your word. You answer it
on its screen (`ctrl-a i`), or in the desktop app's or the phone's Inbox, and it passes your answer
on. Start it in its own space:

```
qoop qass
```

It opens qass in its own space on the agent `qoop settings` names (`qass runs on`: claude by
default, codex, gemini, opencode, or one of your own `[agents]` lines, such as
`claudes = "claude --model sonnet"`), or shows or wakes the one you have. `ctrl-a Q` goes there
and back. In the desktop app, qass in the sidebar opens qass's own agent page; while qass is not
running it says so, with Start. What qass watches, per space and per agent, is in the app's
Settings. Close it as any tab: `ctrl-a x` in it, or `qoop close`.

## When it acts

Work that stops is its to move on. An agent on an open task that comes to rest reaches it
within about half a minute. Stopped again in the same stage with nothing from qass in between,
it reaches qass after 10 minutes at rest, and not if it works again first, though at least once
an hour while it keeps stopping.

qass answers a question the agent's rules already settle, resumes after an error or a usage
limit, and pushes the step the task's goal still lacks. A question left to you for 5 minutes
stays open while the agent does the parts of its task that do not depend on it; your answer
reaches it once it is at rest. It never types into a tab while you are at it (your keys there in
the last minutes), and stops after a few writes to one agent that do not move it, asking you
instead.

## What it may do without asking

Its rules live in the skill itself: what it answers alone, what it asks you, and what it never
does. It writes to an agent within those rules without asking you first; tell it "ask me first"
and it keeps that until you say otherwise.

Agents themselves are told to take the next step their rules allow and to end a turn on you
only for your decision. In a repository whose GitHub `origin` belongs to the login `gh` is
signed in as, every agent is told the standing way (`qoop task rules`): commit through /commit,
push, open a PR, rebase-and-merge its own PR, install and clean up. Elsewhere it asks first, and
delete, release, production, money and anything external always ask. A repository's `AGENTS.md`
may ask for more, never allow more.

## On another computer

qass can live on another computer of yours, a server that never sleeps for example. Add it with
`qoop remote add`, set qass up there (`qoop skills install`, and its agent signed in), then:

```
qoop qass move devbox
```

Its goals, notes, lessons and voice go along. From then on `qoop qass`, `ctrl-a Q` and the desktop
app open the one there, and `qoop qass move here` brings it back. Nothing is deleted: notes a
computer already had are set aside in `before-move-<time>` in its qass folders. The board, its
cards and the schedules stay on the computer they are on. New questions the moved qass has for you
are cards of its own computer: answer them in its chat, or in `qoop --remote devbox`, not in this
computer's inbox.

qass watches the computers saved where it runs. To have it watch this one too, that computer
needs to reach it by ssh: the move prints the `qoop remote add` lines to run there. Such a key
opens a shell on this computer, so give it only to one you trust as much.

## Learning

When you correct it or say how you want things, it keeps the rule in
`$(qoop paths qass-config)/lessons.md` (4,500 characters at most, loaded at every start and
after every compaction, with its own notes in `memory.md`). A lesson can let it settle a kind of
reversible step at once, never anything that always asks. qass compacts its conversation
at 300,000 tokens, so every wake re-reads less, and what it learned stays in the
lessons and notes it is handed again.

Each night at 04:30 a run in `$(qoop paths data)/learn` reads what you typed to every agent that
day (`qoop history --since <when>`, which leaves out what qoop and qass typed for you, other
agents' messages, pasted blocks and runs nobody sat at) and keeps what you said in two or more
sessions in `$(qoop paths qass-config)/owner.md`. Every agent is handed it with
`qoop task rules`; a rule you keep repeating although it is written moves to the line said beside
each request. It looks at when you say a thing, by what the agent had just written, so a rule names
its situation. It also learns from what you had to ask for: proof that something works, where a job
stands, a question you could not follow. Asked in three or more sessions, it becomes a rule for the
moment before you ask. A learned rule never lets an agent do what it asks about today; one that would
waits for your word.

When anything changed, a short report reaches your phone. Tell qass "learn drop <n>" to remove
a rule, "learn keep <n>" to accept one that waited, "learned" to see them.

## Files

Its folder's `.claude/settings.json` keeps what would fill that window on its own out of qass:
every plugin you turned on in Claude (turned off for qass alone, again at each `qoop qass`),
every MCP tool, the built-in tools qass never calls, a skill list past 3,000 characters and a
command's output past 15,000. `qoop paths` lists every folder qoop writes to and how big each
is.
