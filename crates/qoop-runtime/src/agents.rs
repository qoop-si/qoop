//! Which agent is in which terminal, and how a claim about one is admitted.
//!
//! Three things that have to move together, which is why they are one type rather than
//! three: the foreground process, the generation, and the token.
//!
//! A pid is not an identity. A shell that `exec`s an agent CLI keeps its pid, and an agent
//! CLI that `exec`s another one keeps it too, so anything keyed on the pid alone reports
//! the first program forever. The generation is what changes, and everything sampled under
//! an older one is refused (ADR-008, invariant I5).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use qoop_domain::{
    AgentBelief, AgentIdentity, AgentRuntimeState, Boundary, CapabilityToken, ClaimRefusal,
    GenerationId, ObservationSource, TerminalCapability, TerminalId,
};
use qoop_pty::procwatch::{ProcEvent, ProcWatch};
use qoop_pty::teardown::Pid;

/// Programs that put the real process somewhere we cannot read.
///
/// A list, and therefore a heuristic that will be wrong sometimes. It is here rather than
/// in the domain for exactly that reason: the domain says what `Unavailable` means, and
/// this says which programs we currently believe produce it. Being wrong here reports
/// `Unavailable` for something we could have read, which is a smaller error than reporting
/// a wrapper's name as an agent's.
pub const BOUNDARY_PROGRAMS: &[&str] = &[
    "docker",
    "podman",
    "nerdctl",
    "nsenter",
    "systemd-nspawn",
    "sandbox-exec",
    "lima",
    "colima",
];

fn boundary_for(program: &str) -> Option<Boundary> {
    let name = program.rsplit('/').next().unwrap_or(program);
    BOUNDARY_PROGRAMS
        .contains(&name)
        .then(|| Boundary::Namespace {
            wrapper: name.to_string(),
        })
}

/// What one terminal knows about its agent.
#[derive(Clone, Debug)]
pub struct TerminalAgent {
    pub capability: TerminalCapability,
    pub identity: AgentIdentity,
    pub belief: AgentBelief,
    /// The screen showed a dialog at its last reading, whoever holds the belief.
    pub dialog: bool,
    /// What a hook last said while that dialog stood: believed once it is gone (see
    /// `AgentRegistry::dialog_gone`).
    pub held: Option<qoop_domain::AgentObservation>,
    /// When this agent last did something, as unix seconds on the daemon's
    /// own clock. Stamped beside every accepted belief change and generation
    /// bump, never inside the domain belief and never from a hook's advisory
    /// clock. `None` until the first accepted observation, so a restart
    /// paints no row as fresh.
    pub last_active_at_unix: Option<i64>,
    /// When this terminal last saw live traffic, as unix seconds on the
    /// daemon's own clock: PTY output, live client input, or any of the
    /// events that stamp `last_active_at_unix`.
    ///
    /// The belief stamp alone cannot tell idle from busy: a build streaming
    /// for an hour without changing the belief looks idle on that clock.
    /// Seeded together with it at spawn (see `note_spawn`), so no terminal
    /// is ever stamp-`None` past creation and the reaper has no immortal
    /// class. Restore replay input never stamps this: replayed bytes are
    /// not live activity.
    pub last_io_unix: Option<i64>,
    /// A startup gate is on screen: answering it creates the session rather
    /// than continuing one. Set from the matched manifest rule, never
    /// inferred, and cleared by any later screen reading without one.
    pub setup_gate: bool,
    /// How many background agents the screen showed running at its last reading. Read
    /// from the live screen by the detect loop, watched or not, because a subagent is
    /// no process and the screen is the only place it shows. Zero on every generation
    /// change, since it described a process that is gone.
    pub background_agents: usize,
    /// How many background agents the screen listed as stopped at its last reading, by the
    /// same loop and with the same reset as `background_agents`: a rise ends the hook count
    /// (see `AgentRegistry::note_background`).
    pub stopped_agents: usize,
    /// How many background shells and monitors the footer showed running at its last reading,
    /// by the same loop and with the same reset as `background_agents`. Read by the index; the
    /// sleep check reads it only for codex, whose terminals are outside the tab's tree
    /// (`idle::screen_holds_sleep`), and leaves the rest to `sleep_blockers`.
    pub background_tasks: usize,
    /// The sub-agents the agent's hooks said started and have not said ended, by the agent's
    /// own id for each. With the same reset as `background_agents`.
    pub subagents: std::collections::BTreeSet<String>,
    /// A hook said a turn ended (`--event done`) in this generation. An agent that never
    /// says so (amp, goose and cursor report states only; the screen-only agents) has its
    /// turn end read off an accepted working to idle instead. Cleared with the counts.
    pub turn_end_reported: bool,
    /// The rule the screen last matched in this generation, if any.
    ///
    /// What `qoop agents explain` reports. Recorded on every evaluation,
    /// accepted or outranked: it says what the screen claimed, while the
    /// belief says what was concluded. Cleared with the belief on every
    /// generation change, because it described a process that is gone.
    pub screen_rule: Option<String>,
    /// The manifest that produced `screen_rule`, by id. Cleared with it.
    pub screen_manifest: Option<String>,
    /// The foreground leader this identity was read from.
    pub leader: Option<Pid>,
    /// When a leader that is not an agent was last looked into, for the wrapper case.
    pub relooked: Option<std::time::Instant>,
    /// A look the read loop skipped for `RELOOK`, still owed: the output that asked for it
    /// can be the last for a long time, an agent a wrapper started drawing once and then
    /// waiting, and nothing else would ever look again.
    pub relook_owed: bool,
    /// The agent here was found, but its command line could not be read: a process in the
    /// middle of its exec shows none yet, for longer on a busy machine than a look waits.
    /// Read once more after `RELOOK`, or a resume would leave its flags and account out.
    pub launch_unread: bool,
    /// When the current generation was minted by a foreground change, which starts
    /// ADR-008's startup grace. `None` only until the first look finds a foreground
    /// process: that look is a change from no leader, so even a terminal spawned straight
    /// into an agent gets the grace.
    pub born: Option<std::time::Instant>,
    /// The foreground leaders this terminal has had and when each was first seen, in unix ms,
    /// the newest last and few. A leader that comes back (ctrl+z, then `fg`) keeps its first
    /// time, which `born` does not: a chat reads work from before the agent started as left
    /// behind, and a stopped agent that was resumed started when it first did.
    pub seen: Vec<(i32, i64)>,
}

/// How many leaders `TerminalAgent::seen` keeps.
const SEEN_LEADERS: usize = 8;

/// What one terminal's agent record is, as a daemon that is becoming another binary carries
/// it: the process in the terminal is the same one, so its generation, what was believed
/// about it and what has been said of its conversation have to be too. A fresh record would
/// call it a new generation, and a conversation id said by the old one would be forgotten.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentCarry {
    pub generation: GenerationId,
    pub identity: AgentIdentity,
    pub belief: AgentBelief,
    pub leader: Option<i32>,
    pub last_active_at_unix: Option<i64>,
    pub last_io_unix: Option<i64>,
    pub setup_gate: bool,
    pub background_agents: usize,
    /// Absent from a daemon that predates it.
    #[serde(default)]
    pub stopped_agents: usize,
    pub background_tasks: usize,
    /// Absent from a daemon that predates it.
    #[serde(default)]
    pub subagents: std::collections::BTreeSet<String>,
    /// Absent from a daemon that predates it, as are the two below.
    #[serde(default)]
    pub turn_end_reported: bool,
    /// The terminal's current stop, as its count and time: a turn end not yet followed by
    /// work, so a handover keeps both its id and whether it was seen.
    #[serde(default)]
    pub stop: Option<(u64, i64)>,
    /// Whether that turn end asked the owner (`asked_him`): the focus log it is read from is
    /// not carried. Absent from a daemon that predates it.
    #[serde(default)]
    pub asked: bool,
    /// The stop a person has looked at.
    #[serde(default)]
    pub seen: Option<String>,
    pub screen_rule: Option<String>,
    pub screen_manifest: Option<String>,
    /// What the agent was launched with, which a resume after a kill types again. Absent
    /// from a daemon that predates it.
    #[serde(default)]
    pub launch: Option<qoop_detect::Launch>,
}

/// How long after a foreground change the weak idle fallback stays quiet: ADR-008's
/// startup grace. Claude Code draws its first frame in pieces, a trust dialog included,
/// well inside this, and a half drawn dialog matches no rule; read as idle, a task typed
/// at it chose the dialog's default, which exits. A program that has matched no rule by
/// the end reads as idle, as before.
pub const STARTUP_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

impl TerminalAgent {
    /// A new generation: the old belief described a process that is gone.
    ///
    /// The one place a foreground change is applied, so the grace starts wherever one is
    /// seen: the read loop's look, the process watcher's exec, the relook.
    fn advance(&mut self) -> GenerationId {
        let generation = self.capability.advance();
        self.belief = fresh_belief(generation);
        self.dialog = false;
        self.held = None;
        self.born = Some(std::time::Instant::now());
        generation
    }

    /// The leader `pid` is in the foreground now: its first time is kept if it had one.
    fn note_leader(&mut self, pid: Pid, now_unix: i64) {
        if self.seen.iter().any(|(p, _)| *p == pid.0) {
            return;
        }
        if self.seen.len() >= SEEN_LEADERS {
            self.seen.remove(0);
        }
        self.seen.push((pid.0, now_unix.saturating_mul(1000)));
    }

    /// When the leader in the foreground was first seen, unix ms. `None` for a leader this
    /// daemon did not see come (one a daemon update carried over).
    pub fn leader_seen_ms(&self) -> Option<i64> {
        let pid = self.leader?;
        self.seen
            .iter()
            .find(|(p, _)| *p == pid.0)
            .map(|(_, at)| *at)
    }

    /// When this generation's startup grace ends, if it has not yet.
    pub fn grace_ends(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        let ends = self.born? + STARTUP_GRACE;
        (now < ends).then_some(ends)
    }
}

/// How long a waiter→target edge may live, seconds. A delegation silent
/// for a full day is over by every definition that matters; the bound keeps
/// the map from holding a wait forever. Swept lazily on every reap pass.
pub const EXPECTATION_TTL_SECS: i64 = 24 * 3600;

/// One atomic snapshot for the idle reaper. See `reap_snapshot()`.
#[derive(Clone, Debug)]
pub struct ReapSnapshot {
    pub generation: GenerationId,
    pub state: AgentRuntimeState,
    pub program: Option<String>,
    /// The program is a coding agent, as decided where its argv was read.
    pub agent: bool,
    /// The identity is `Unavailable` (a wrapper the daemon cannot see
    /// through): reads as no program, but must veto, never close.
    pub boundary: bool,
    pub setup_gate: bool,
    /// Sub-agents running, the count the status shows: what the hooks said started and has
    /// not ended, or what the screen lists, whichever is more (see `subagents`).
    pub background_agents: usize,
    /// The shells and monitors the screen lists (see `background_tasks` on the agent).
    pub background_tasks: usize,
    pub idle_since: Option<i64>,
}

/// The least time between two looks into a leader that is not an agent.
///
/// The look reads the program, its arguments and its whole group, several system calls,
/// and the read loop asks on every read. Unbounded, a shell echoing keys or a build
/// printing its log paid that on every chunk of output: measured, two thirds of the
/// daemon's time under a child streaming at sixty frames a second. Once a second still
/// finds an agent a wrapper starts within a second of it printing anything.
// ponytail: fixed interval, a backoff if a second of idle wrapper looks ever shows up.
const RELOOK: std::time::Duration = std::time::Duration::from_secs(1);

/// How soon after a line is sent the agent must start working for the line to count as the
/// answer that ends a park.
const ANSWER_WINDOW_SECS: i64 = 30;

/// A terminal's stop count, and its newest stop's time and generation while no work came after it.
type Stops = (u64, Option<(i64, GenerationId)>);

pub struct AgentRegistry {
    watch: ProcWatch,
    /// Terminals whose agent has moved, for anyone drawing an index.
    ///
    /// Here rather than at the call sites, and the reason is a bug that shipped for an
    /// afternoon: the notification was sent from the two places that looked like the only
    /// ones, the process watcher and the settle loop, and the third was the read loop's own
    /// `note_foreground`. Interrupting a command therefore updated the registry and told
    /// nobody, so an index showed a command that had already finished. A registry that
    /// announces its own changes cannot have a path that forgets to.
    changes: tokio::sync::broadcast::Sender<u32>,
    /// Terminals owed an [`Self::announce_soon`]: one second trailing window for all of them.
    announce_due: Arc<Mutex<BTreeSet<u32>>>,
    /// The command each shell is running and the last it finished (OSC 133).
    commands: Mutex<BTreeMap<u32, ShellCommands>>,
    /// Which kind of client a person last typed from in each terminal, when, and when that
    /// was last news (unix seconds).
    typed_by: Mutex<BTreeMap<u32, (&'static str, i64, i64)>>,
    /// The menu each terminal last had answered from a client, and that menu's seal, while a
    /// row still says so (`crate::menu::answered_on`). Here and not in a static, so two daemons
    /// in one process never show each other's answers.
    pub(crate) answered: Mutex<HashMap<u32, (crate::control::Answered, u64)>>,
    /// The questions handed to qass and the hands that ran out untold (`crate::asks::hand`).
    /// Memory only: lost on a daemon restart.
    pub(crate) hands: Mutex<crate::asks::HandBook>,
    /// Tasks, board items or a space goal changed: a board reads them again. Its own
    /// channel, because it is not about any terminal's row.
    tasks: tokio::sync::broadcast::Sender<()>,
    /// Each terminal's last [`Coarse`] state: what tells a change a board shows from one it does
    /// not. A terminal's entry goes when it closes, so a number handed out again starts clean.
    tokens: Mutex<BTreeMap<u32, Coarse>>,
    /// How many background jobs a restart ended in each terminal whose agent was resumed, until
    /// the agent is told (`lost_background` of its row). Memory only: the store holds the
    /// count the notice reads, so a second restart loses this marker and not the notice.
    lost_background: Mutex<BTreeMap<u32, usize>>,
    /// The agent each terminal lost to a kill (`exited` of its row), until an agent is there
    /// again or the tab closes. Memory only: a live restart forgets it.
    exited: Mutex<BTreeMap<u32, Exited>>,
    /// What the agent last seen in each terminal was launched with, kept past its end (a
    /// resume types it again) and past a sleep, and dropped when the tab closes for good.
    launch: Mutex<BTreeMap<u32, qoop_detect::Launch>>,
    /// The terminals that hold an open task, read from the store at start and after every task
    /// write: a plain shell, or qass's tab, never makes a board read again.
    task_terminals: Mutex<BTreeSet<u32>>,
    /// A board re-read is already owed (see [`Self::tasks_changed_soon`]).
    tasks_due: Arc<AtomicBool>,
    /// Which terminal a watched pid belongs to.
    by_pid: Mutex<HashMap<i32, u32>>,
    /// Each terminal's last turn end in its own words, masked: the paragraph before the last
    /// and the last (see `ReportAgentState::said`), for the card a question gets. Memory
    /// only, replaced at every turn end.
    said: Mutex<HashMap<u32, String>>,
    terminals: Mutex<BTreeMap<u32, TerminalAgent>>,
    /// Focus events per terminal, oldest first, capped at
    /// [`crate::control::MAX_FOCUS_EVENTS`].
    ///
    /// Display only: hook reports admitted through the token check land
    /// here as well as in the belief. Never journalled, never pushed,
    /// never observed. A terminal that is gone takes its log with it.
    focus: Mutex<BTreeMap<u32, VecDeque<crate::control::FocusEvent>>>,
    /// The terminals taken over with a turn end that asked the owner, read by `asked_him`
    /// until the first focus event of this daemon.
    asked_before: Mutex<BTreeSet<u32>>,
    /// The newest prompt head each terminal's hook reported (redacted and cut like every
    /// focus label) and when, kept apart from the focus log because that log is capped and a
    /// few dozen tool calls push the prompt out of it. What a task opened by qoop is named
    /// after, and how it tells a new request from the one a done claim answered.
    prompts: Mutex<BTreeMap<u32, (String, i64)>>,
    /// Each terminal's admitted turn ends: how many there were, and when the newest was and in
    /// which generation, while no work came after it. What tells qass's watcher a new stop from
    /// the same one said again. The count outlives a clear, so two stops in one second never
    /// share an id; a stop of an older generation is no stop of the agent there now.
    stops: Mutex<BTreeMap<u32, Stops>>,
    /// The stop (`stop_of`) a person has looked at in each terminal: a `Seen` from the client
    /// in front of them, or a key they pressed there. A current stop that is not this one is
    /// a finish nobody has seen yet, which every surface shows as done.
    seen: Mutex<BTreeMap<u32, String>>,
    /// How many times each terminal's agent has gone into a dialog or a failure: a new one is a
    /// new thing to ask the person about, even with no turn end between.
    episodes: Mutex<BTreeMap<u32, u64>>,
    /// Where each terminal stood (its stop and its episodes) when a person put its wait away (Done
    /// on its Inbox item): while it still stands there, a task stage that waits on them, a dialog
    /// on screen or a failure no longer makes the row need them. `None` is a put-away while no
    /// stop stood. In memory: a daemon restart brings the wait back (ponytail: persist it beside
    /// `parked` if that annoys).
    put_away: Mutex<BTreeMap<u32, (Option<String>, u64)>>,
    /// Each terminal's master, so the foreground group can be re-read without asking the
    /// terminal's own task, which may be parked waiting for output that is not coming.
    masters: Mutex<HashMap<u32, std::os::fd::RawFd>>,
    /// Rung by live input to any terminal, for the probe platform: what is typed is often a
    /// command about to start, which prints nothing once it runs. Output does not ring it: a
    /// terminal that prints is looked at by its own read loop, and one drawing a spinner all
    /// day would otherwise hold the probe at its fast end.
    input: tokio::sync::Notify,
    /// Each terminal's leader pid and its terminal, keyed like the process table, so a
    /// sleep can walk what the leader started.
    leaders: Mutex<HashMap<u32, (i32, u64)>>,
    /// Streams an explicit `CloseTerminal` asked to close and that have not
    /// torn down yet. Their rows close even if their space is going to sleep,
    /// and idle sleep leaves them alone. Entries die with the teardown they
    /// mark.
    closed: Mutex<BTreeSet<u32>>,
    /// Who waits on whom: waiter stream → (target stream, edge since, unix
    /// seconds). Set when a verified `qoop send/prompt` arrives from one
    /// terminal to another. The waiter is vetoed while its target is busy;
    /// both idle together sleep together. `since` only ages the edge out.
    expectations: Mutex<BTreeMap<u32, (u32, i64)>>,
    /// Recent proof of life beyond the two activity clocks: admitted hook
    /// focus events. Vetoes while
    /// fresher than the idle timeout. Bounded by live-terminal count,
    /// cleared on forget.
    shield_at_unix: Mutex<BTreeMap<u32, i64>>,
    /// When a person last typed into each terminal, as unix seconds. What the inbox reads
    /// to leave a composer alone: a half written message still reads `idle`, so only this
    /// stamp says someone is in it. Not the restore replay, not the inbox's own sends.
    typed_at_unix: Mutex<BTreeMap<u32, i64>>,
    /// The agents a person parked to answer later, and when, as unix seconds. Kept through a
    /// sleep and a restart (the store's `parked_terminal` has them), taken back by a person,
    /// by the terminal closing for good, or by an answer: see [`Self::announce`].
    parked: Mutex<BTreeMap<u32, i64>>,
    /// Parks an answer took back, for the store: the agent recorder writes them down.
    unparked: Mutex<Vec<u32>>,
    /// When a line last reached each terminal from a person (any client, the inbox's
    /// answers too), as unix seconds: what tells an answer to a parked agent from a key that
    /// only moved something.
    sent_at_unix: Mutex<BTreeMap<u32, i64>>,
    /// When a person last pressed a key in each terminal, as unix seconds: only a person's
    /// connection (not `qoop prompt` or `qoop send`), only keys a person presses
    /// ([`person_key`]). With `person_draft`, what another sender must not type over.
    person_typed: Mutex<BTreeMap<u32, i64>>,
    /// Terminals where a person pressed keys after the last line they sent: an unsent draft.
    /// Only a draft holds a terminal; a line already sent holds nothing.
    person_draft: Mutex<std::collections::BTreeSet<u32>>,
}

/// A person who typed and sent nothing (a draft, or an Esc and a thought) for this long.
pub const PERSON_DRAFT_SECS: i64 = 180;
/// How often the same kind of client typing on in a terminal is news again: under the ten
/// seconds a client shows "typing" after the last news, so it never lapses mid burst.
pub const TYPING_NEWS_SECS: i64 = 5;

/// Whether input from a person's connection holds a key they pressed, not only what their
/// terminal sent by itself. A read may hold several keys (an arrow and the text after it), so
/// each escape sequence in it is judged on its own, and any text is a key.
pub fn person_key(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        if rest[0] != 0x1b {
            return true;
        }
        let len = sequence_len(rest);
        if one_key(&rest[..len]) {
            return true;
        }
        rest = &rest[len..];
    }
    false
}

/// A return, or Enter as a kitty key report (`ESC[13u`, `ESC[13;1u`, `ESC[13;1:1u`, keypad
/// `ESC[57414u`; lock bits 64 and 128 in the modifier field are ignored). Shift+Enter and
/// Ctrl+Enter are a new line inside a draft, not a send, and a key release is no key at all.
fn is_enter(key: &[u8]) -> bool {
    matches!(key, b"\r" | b"\n")
        || kitty_key(key).is_some_and(|(code, mods, event)| {
            matches!(code, 13 | 57414) && event != KITTY_RELEASE && (mods - 1) & !(64 | 128) == 0
        })
}

const KITTY_RELEASE: u32 = 3;

/// A kitty key report `ESC[code[:alt];mods[:event]...u` as (code, modifiers, event type): the
/// modifiers default to 1 (none) and the event type to 1 (press).
fn kitty_key(seq: &[u8]) -> Option<(u32, u32, u32)> {
    let num = |field: &[u8]| std::str::from_utf8(field).ok()?.parse::<u32>().ok();
    let body = seq.strip_prefix(b"\x1b[")?.strip_suffix(b"u")?;
    let mut fields = body.split(|b| *b == b';');
    let code = num(fields.next()?.split(|b| *b == b':').next()?)?;
    let mut mods = fields.next().unwrap_or_default().split(|b| *b == b':');
    let modifiers = mods.next().and_then(num).unwrap_or(1).max(1);
    let event = mods.next().and_then(num).unwrap_or(1);
    Some((code, modifiers, event))
}

/// Whether input holds an Enter anywhere, a pasted line's return too.
fn has_enter(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        let len = if rest[0] == 0x1b {
            sequence_len(rest)
        } else {
            1
        };
        if is_enter(&rest[..len]) {
            return true;
        }
        rest = &rest[len..];
    }
    false
}

/// The length of the escape sequence at the start of `bytes` (which starts with Esc): a CSI up
/// to its final byte, an SS3 key, an OSC or DCS up to its terminator, else Esc and one byte.
fn sequence_len(bytes: &[u8]) -> usize {
    match bytes.get(1) {
        None => 1,
        // An X10 mouse report: `ESC [ M` and three raw bytes.
        Some(b'[') if bytes.get(2) == Some(&b'M') => bytes.len().min(6),
        Some(b'[') => bytes[2..]
            .iter()
            .position(|b| (0x40..=0x7e).contains(b))
            .map_or(bytes.len(), |i| i + 3),
        Some(b'O') => bytes.len().min(3),
        Some(b']' | b'P') => {
            let end = bytes[2..]
                .windows(2)
                .position(|w| w == b"\x1b\\")
                .map(|i| i + 4);
            let bel = bytes[2..].iter().position(|b| *b == 0x07).map(|i| i + 3);
            end.into_iter().chain(bel).min().unwrap_or(bytes.len())
        }
        Some(_) => 2,
    }
}

/// One escape sequence as a key a person pressed: a lone Esc, Alt and a key (`ESC x`), SS3
/// keys (`ESC O A`..`ESC O S`), or a CSI with digits, `;` and `:` only that ends in an arrow,
/// Home, End, F1, F2, F4, `~` or a kitty key report (`ESC[27u`), but not a kitty key release.
/// Not a mouse, focus, colour, device or mode report, nor a DCS or OSC reply: an allow list, since terminals answer in
/// many shapes. A bracketed paste reaches [`AgentRegistry::note_person`] as a paste.
fn one_key(seq: &[u8]) -> bool {
    let Some(rest) = seq.strip_prefix(b"\x1b") else {
        return !seq.is_empty();
    };
    if kitty_key(seq).is_some_and(|(_, _, event)| event == KITTY_RELEASE) {
        return false;
    }
    match rest {
        [] => true,
        [b'O', k] => matches!(k, b'A'..=b'D' | b'H' | b'F' | b'P'..=b'S'),
        [b'[', csi @ ..] => match csi.split_last() {
            // Not `R`: a cursor position report ends in it (`ESC[12;40R`).
            Some((last, params)) => {
                matches!(
                    last,
                    b'A'..=b'D' | b'H' | b'F' | b'P' | b'Q' | b'S' | b'~' | b'u'
                ) && params
                    .iter()
                    .all(|b| b.is_ascii_digit() || matches!(b, b';' | b':'))
            }
            None => false,
        },
        [k] => k.is_ascii_graphic() && *k != b'[' && *k != b']' && *k != b'P',
        _ => false,
    }
}

impl AgentRegistry {
    /// Watch for terminals whose agent has moved.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<u32> {
        self.changes.subscribe()
    }

    /// Watch for changes to tasks, board items and space goals.
    pub fn subscribe_tasks(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.tasks.subscribe()
    }

    /// Say that a write changed tasks, the board or a space goal. Only on a real change: an
    /// older phone reloads its whole agent list on any event.
    pub fn tasks_changed(&self) {
        let _ = self.tasks.send(());
    }

    /// Say that a terminal's agent is not what it was.
    ///
    /// Private, and called from every path that changes one. A send with no receivers is
    /// not an error: nobody is drawing an index.
    /// Tell every watcher that this terminal's row has changed.
    ///
    /// Public because a name is part of the row and nothing in here knows when one is
    /// given: the index is what draws it, so a rename nobody announces is a rename nobody
    /// sees until the next unrelated change.
    ///
    /// Every change passes here, which makes it the one place a park ends on an answer: a
    /// person sent a line to the agent since it was parked (any client, the phone and the
    /// inbox's answers too, never the restore replay; see [`Self::note_sent`]) and it works
    /// again. A key that sends no line, a background wake and a resume after a restart do
    /// not end a park.
    pub fn announce(&self, stream: u32) {
        self.unpark_if_answered(stream);
        self.note_token(stream);
        let _ = self.changes.send(stream);
    }

    /// A board draws what its agents are doing, so an agent of an open task moving between
    /// working, idle, blocked and failed makes it read again. Only a change of that coarse
    /// state: a terminal's first sighting is none (the wake calls [`Self::tasks_changed_soon`]
    /// itself), and a repeat is not news.
    fn note_token(&self, stream: u32) {
        let now = self.terminals.lock().unwrap().get(&stream).map(coarse);
        let mut tokens = self.tokens.lock().unwrap();
        let changed = match now {
            Some(now) => tokens.insert(stream, now).is_some_and(|was| was != now),
            None => tokens.remove(&stream).is_some(),
        };
        drop(tokens);
        if changed && self.task_terminals.lock().unwrap().contains(&stream) {
            self.tasks_changed_soon();
        }
    }

    /// The terminals that hold an open task, as the store has them.
    pub fn set_task_terminals(&self, terminals: BTreeSet<u32>) {
        *self.task_terminals.lock().unwrap() = terminals;
    }

    /// [`Self::tasks_changed`] on the trailing edge of a one-second window: the first call
    /// starts a timer and the ones inside it ride on it, so a flapping agent costs a board
    /// one read a second and the newest change always goes out. Never waits in the caller.
    pub fn tasks_changed_soon(&self) {
        if self.tasks_due.swap(true, Ordering::SeqCst) {
            return;
        }
        let (due, tasks) = (self.tasks_due.clone(), self.tasks.clone());
        after_window(move || {
            // Down first: a change after this send starts the next window.
            due.store(false, Ordering::SeqCst);
            let _ = tasks.send(());
        });
    }

    /// [`Self::announce`]'s news on the trailing edge of a one-second window, for changes a
    /// program can make as fast as it likes (a shell's command marks): a terminal flooding them
    /// costs every client one listing a second. What rides here moves neither a park nor a
    /// board, so the window goes straight to the watchers.
    pub fn announce_soon(&self, stream: u32) {
        {
            let mut due = self.announce_due.lock().unwrap();
            let first = due.is_empty();
            due.insert(stream);
            if !first {
                return;
            }
        }
        let (due, changes) = (self.announce_due.clone(), self.changes.clone());
        after_window(move || {
            for stream in std::mem::take(&mut *due.lock().unwrap()) {
                let _ = changes.send(stream);
            }
        });
    }

    /// A shell's command mark. A command's end is kept only after its start was seen: an
    /// Enter on an empty line, or a command started before a restart, ends nothing.
    pub fn note_shell(&self, stream: u32, mark: qoop_terminal::ShellMark, now_unix: i64) {
        match mark {
            qoop_terminal::ShellMark::Started => {
                // The command can lead the foreground already when its start mark is read (the
                // read loop behind the process probe): an agent read off that leader, the
                // foreground now and not the shell, is the command's own.
                let shell = self
                    .leaders
                    .lock()
                    .unwrap()
                    .get(&stream)
                    .map(|(pid, _)| *pid);
                let front = self
                    .masters
                    .lock()
                    .unwrap()
                    .get(&stream)
                    .and_then(|master| qoop_pty::sys::foreground_leader(*master));
                let (generation, agent) =
                    self.terminals
                        .lock()
                        .unwrap()
                        .get(&stream)
                        .map_or((None, false), |a| {
                            let its = front.is_some_and(|f| {
                                a.leader == Some(f) && shell.is_some_and(|s| s != f.0)
                            });
                            (a.identity.generation(), its && runs_agent(&a.identity))
                        });
                self.commands
                    .lock()
                    .unwrap()
                    .entry(stream)
                    .or_default()
                    .started = Some(Started {
                    at: std::time::Instant::now(),
                    generation,
                    agent,
                });
            }
            qoop_terminal::ShellMark::Finished(exit) => {
                let mut commands = self.commands.lock().unwrap();
                let shell = commands.entry(stream).or_default();
                let Some(started) = shell.started.take() else {
                    return;
                };
                shell.last = Some(crate::control::CommandRow {
                    exit,
                    millis: u64::try_from(started.at.elapsed().as_millis()).unwrap_or(u64::MAX),
                    ended_at: now_unix,
                    agent: started.agent,
                });
                drop(commands);
                self.announce_soon(stream);
            }
        }
    }

    /// The command running in `stream` now, for a handover. Whether an agent runs in it is
    /// decided here, where its start and the identity now are both known, by the rule
    /// `note_command_output` uses: only an agent of a generation newer than the one at the
    /// command's start counts, so a stale identity beside a plain command does not.
    pub fn export_command(&self, stream: u32) -> Option<CarriedCommand> {
        let commands = self.commands.lock().unwrap();
        let started = commands.get(&stream)?.started.as_ref()?;
        let agent = started.agent
            || self
                .terminals
                .lock()
                .unwrap()
                .get(&stream)
                .is_some_and(|a| {
                    runs_agent(&a.identity) && a.identity.generation() > started.generation
                });
        Some(CarriedCommand {
            agent,
            elapsed_ms: u64::try_from(started.at.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// Take a carried command in, after the terminal's agent was adopted: its start is the
    /// one the old daemon saw, at the same age, in the generation that runs now (so only an
    /// agent newer than that is looked for from here on).
    pub fn adopt_command(&self, stream: u32, carried: CarriedCommand) {
        let generation = self
            .terminals
            .lock()
            .unwrap()
            .get(&stream)
            .and_then(|a| a.identity.generation());
        let now = std::time::Instant::now();
        let at = now
            .checked_sub(std::time::Duration::from_millis(carried.elapsed_ms))
            .unwrap_or(now);
        self.commands
            .lock()
            .unwrap()
            .entry(stream)
            .or_default()
            .started = Some(Started {
            at,
            generation,
            agent: carried.agent,
        });
    }

    /// While a command runs, whether an agent is what it runs: an agent typed into the shell
    /// is the foreground neither when its command starts nor once it has ended, so this looks
    /// on the output in between, and at every change of what the terminal runs (a look, a
    /// process event): on Linux the agent is found on a probe tick, often after it printed its
    /// last line before a long quiet, and a kill then would read as a quit. Only an agent of a
    /// generation newer than the one at the command's start counts, so one that just ended is
    /// not taken for the next command. Whether to look again: the read loop calls this only
    /// while a command runs and it has not yet answered no.
    pub fn note_command_output(&self, stream: u32) -> bool {
        // Decided and written under one hold of the commands, in the order `export_command`
        // takes the two locks: a command that ended and a next one that started in between
        // must not get the decision made for the first.
        let mut commands = self.commands.lock().unwrap();
        let Some(started) = commands
            .get_mut(&stream)
            .and_then(|shell| shell.started.as_mut())
            .filter(|started| !started.agent)
        else {
            return false;
        };
        started.agent = self
            .terminals
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|a| {
                runs_agent(&a.identity) && a.identity.generation() > started.generation
            });
        !started.agent
    }

    /// Which kind of client a person last typed from here, and when.
    pub fn typed_by(&self, stream: u32) -> Option<crate::control::TypedBy> {
        self.typed_by
            .lock()
            .unwrap()
            .get(&stream)
            .map(|(kind, at, _)| crate::control::TypedBy {
                kind: kind.to_string(),
                at: *at,
            })
    }

    /// The last command the shell here finished.
    pub fn command(&self, stream: u32) -> Option<crate::control::CommandRow> {
        self.commands
            .lock()
            .unwrap()
            .get(&stream)
            .and_then(|shell| shell.last.clone())
    }

    fn unpark_if_answered(&self, stream: u32) {
        let Some(at) = self.parked.lock().unwrap().get(&stream).copied() else {
            return;
        };
        let working = self
            .terminals
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|a| a.belief.state == AgentRuntimeState::Working);
        // The line that made it work, sent after the park and moments before: an Enter long
        // ago that started nothing does not get to end the park when a background wake does.
        let now = now_unix();
        let typed = self
            .sent_at_unix
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|t| *t > at && now - *t <= ANSWER_WINDOW_SECS);
        if working && typed {
            let mut parked = self.parked.lock().unwrap();
            // The same park still: one made again in between is not this answer's.
            if parked.get(&stream) == Some(&at) {
                parked.remove(&stream);
                drop(parked);
                self.unparked.lock().unwrap().push(stream);
            }
        }
    }

    /// Park this terminal's agent at `at`, or take it back, and say so. A working agent can be
    /// parked: `qoop park` runs inside the agent's own turn, and the row reads working until
    /// the turn ends (`qoop_domain::status::of`). A park ends only on a line a person sent
    /// strictly after it ([`Self::unpark_if_answered`]), so the Enter that approved the park's
    /// own command is no answer. Known edges: a later Enter in the same turn (another dialog),
    /// or a `qoop send` line, ends it as a person's line does. Always taken, so true.
    pub fn set_parked(&self, stream: u32, on: bool, at: i64) -> bool {
        let mut parked = self.parked.lock().unwrap();
        if on {
            parked.insert(stream, at);
        } else {
            parked.remove(&stream);
        }
        drop(parked);
        self.announce(stream);
        true
    }

    /// Whether `stream` holds an agent, as the agents listing's `agent` flag says it: a known
    /// agent program, or one behind a wrapper the daemon cannot see into.
    pub fn is_agent(&self, stream: u32) -> bool {
        self.agent(stream).is_some_and(|a| {
            matches!(
                a.identity,
                AgentIdentity::Known { agent: true, .. }
                    | AgentIdentity::Unavailable {
                        boundary: qoop_domain::Boundary::Namespace { .. },
                        ..
                    }
            )
        })
    }

    pub fn is_parked(&self, stream: u32) -> bool {
        self.parked.lock().unwrap().contains_key(&stream)
    }

    /// The parks the store kept, at start.
    pub fn load_parked(&self, parked: BTreeMap<u32, i64>) {
        *self.parked.lock().unwrap() = parked;
    }

    /// A terminal closed for good is parked no more: its id may be handed out again. Nor does
    /// its agent's launch stay: every path that closes a tab for good, a sleeping one
    /// included, comes through here, and a sleep (`forget`) never does.
    pub fn drop_parked(&self, stream: u32) {
        self.parked.lock().unwrap().remove(&stream);
        self.launch.lock().unwrap().remove(&stream);
    }

    /// The parks answers took back since the last ask, for the store.
    pub fn take_unparked(&self) -> Vec<u32> {
        std::mem::take(&mut *self.unparked.lock().unwrap())
    }

    /// Record what the screen shows running in the background: subagents, and the shells
    /// and monitors the footer counts. Changes no state. The sleep check reads the agents;
    /// the index shows both, so a changed total is announced and a repeat is not.
    ///
    /// `stopped` is how many the screen lists stopped. Claude's Ctrl+C at an idle prompt stops
    /// every background agent and fires no hook (no `SubagentStop`, no `Stop`; 2.1.351), so
    /// more stopped rows than at the last reading, with none running, end the ones the hooks
    /// still count. Once, when they appear: one started while they still show is left alone.
    /// The rows leave the panel a few minutes later, so they cannot be waited out.
    pub fn note_background(&self, stream: u32, agents: usize, stopped: usize, tasks: usize) {
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return;
        };
        let before = (agent.background_tasks, subagents(agent));
        // ponytail: a reading with the panel hidden for a moment (a dialog over it) reads 0
        // stopped, so the next one is a rise again; only an id started in that gap and not on
        // screen is lost. A "panel seen" flag from the screen if that shows up in practice.
        if stopped > agent.stopped_agents && agents == 0 {
            agent.subagents.clear();
        }
        agent.stopped_agents = stopped;
        agent.background_agents = agents;
        agent.background_tasks = tasks;
        let after = (agent.background_tasks, subagents(agent));
        drop(terminals);
        if before != after {
            self.announce(stream);
        }
    }

    /// Apply what a hook said about the agent's sub-agents. Changes no state; a changed
    /// count is announced and a repeat is not.
    pub fn note_subagents(&self, stream: u32, change: crate::control::SubagentChange) {
        use crate::control::SubagentChange;
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return;
        };
        // A late hook of a process that is gone, or one a shell ran: nothing of an agent's.
        if !matches!(agent.identity, AgentIdentity::Known { agent: true, .. }) {
            return;
        }
        let before = subagents(agent);
        // The agent waits on its start hook before the sub-agent runs, so a start lands
        // before its end. ponytail: an end that never comes (a sub-agent killed with an
        // interrupted turn) is held until the agent's next full list (Claude's `Stop`) or a
        // new generation; Ctrl+C at an idle prompt ends them through the screen (see
        // `note_background`). Tombstones for ended ids if more shows up in practice.
        match change {
            SubagentChange::Started(id) => {
                agent.subagents.insert(id);
            }
            SubagentChange::Ended(id) => {
                agent.subagents.remove(&id);
            }
            SubagentChange::Running(ids) => agent.subagents.retain(|id| ids.contains(id)),
        }
        let after = subagents(agent);
        drop(terminals);
        if before != after {
            self.announce(stream);
        }
    }

    /// A restart ended this many background jobs of the resumed agent in `stream`; zero clears
    /// the marker. Announced, so its row and every client hear it.
    pub fn set_lost_background(&self, stream: u32, jobs: usize) {
        {
            let mut lost = self.lost_background.lock().unwrap();
            let before = if jobs == 0 {
                lost.remove(&stream)
            } else {
                lost.insert(stream, jobs)
            };
            if before.unwrap_or(0) == jobs {
                return;
            }
        }
        self.announce(stream);
    }

    /// The agent in `stream` was killed (`Some`), or is back or was never lost (`None`).
    /// Announced, so its row and every client hear it.
    pub fn set_exited(&self, stream: u32, exited: Option<Exited>) {
        let changed = {
            let mut map = self.exited.lock().unwrap();
            match exited {
                Some(e) => map.insert(stream, e.clone()) != Some(e),
                None => map.remove(&stream).is_some(),
            }
        };
        if changed {
            self.announce(stream);
        }
    }

    /// What `pid` is, read from one program: read again when it exec'd during the read (on
    /// Linux the probe compares the program, and a read that straddles an exec would leave it
    /// the old one, reported later as an exec the read already saw). Answers the program it
    /// was read from, for the watch to record once the reading is taken, and whether it is an
    /// agent whose command line could not be read.
    // ponytail: three tries; a process that execs faster than a read keeps the last one.
    fn read_settled(
        &self,
        stream: u32,
        pid: Pid,
        generation: GenerationId,
    ) -> (AgentIdentity, qoop_pty::procwatch::Snapshot, bool) {
        let mut before = self.watch.snapshot(pid);
        let mut tries = 0;
        loop {
            let (identity, unread) = self.read_identity(stream, pid, generation);
            let after = self.watch.snapshot(pid);
            tries += 1;
            if after == before || tries == 3 {
                return (identity, after, unread);
            }
            before = after;
        }
    }

    /// The one place an agent process is identified, shared by every site that mints an
    /// identity (a new leader, a wrapper looked at again, an exec): when the answer is an
    /// agent, what it was launched with replaces what was held, or clears it when this
    /// launch has nothing to repeat (`note_launch` has the one exception). A shell or another
    /// reading leaves it, since the agent that just ended is the one a resume is typed for.
    /// Answers also whether it is an agent whose command line could not be read.
    fn read_identity(
        &self,
        stream: u32,
        pid: Pid,
        generation: GenerationId,
    ) -> (AgentIdentity, bool) {
        let (identity, read) = identity_of(pid, generation);
        let unread = read.is_none() && runs_agent(&identity);
        self.note_launch(stream, &identity, read);
        (identity, unread)
    }

    /// Hold what a reading of an agent found. A reading that failed keeps what is held,
    /// unless that was another program's.
    fn note_launch(&self, stream: u32, identity: &AgentIdentity, read: LaunchRead) {
        let AgentIdentity::Known {
            program,
            agent: true,
            ..
        } = identity
        else {
            return;
        };
        let mut held = self.launch.lock().unwrap();
        match read {
            Some(Some(mut launch)) => {
                // Woken in a safer mode, the agent runs with the flag that only allows bypass
                // (`in_the_mode_left`). The flag it was given first is held beside it, or a
                // tab put back in bypass would not come back in it.
                let has = |l: &qoop_detect::Launch, flag| l.flags.iter().any(|f| f == flag);
                if let Some(old) = held.get(&stream)
                    && old.program == launch.program
                    && has(old, CLAUDE_SKIP)
                    && has(&launch, CLAUDE_ALLOW_SKIP)
                    && !has(&launch, CLAUDE_SKIP)
                {
                    launch.flags.push(CLAUDE_SKIP.into());
                }
                held.insert(stream, launch);
            }
            Some(None) => {
                held.remove(&stream);
            }
            None => {
                if held.get(&stream).is_some_and(|l| l.program != *program) {
                    held.remove(&stream);
                }
            }
        }
    }

    /// What the agent in `stream` was launched with, for the line that resumes it.
    pub fn launch_of(&self, stream: u32) -> Option<qoop_detect::Launch> {
        self.launch.lock().unwrap().get(&stream).cloned()
    }

    /// Hold a launch read back from the store for an agent about to be resumed, so what the
    /// resumed process is read as (or fails to be read as) is judged against it.
    pub fn hold_launch(&self, stream: u32, launch: qoop_detect::Launch) {
        self.launch.lock().unwrap().insert(stream, launch);
    }

    /// The agent `stream` lost to a kill, if it did and it is not a day old: a shell that has
    /// run other things since is not one to type a resume line into.
    pub fn exited_of(&self, stream: u32) -> Option<Exited> {
        let e = self.exited.lock().unwrap().get(&stream).cloned()?;
        (now_unix() - e.at <= EXITED_TTL_SECS).then_some(e)
    }

    /// Whether the agent in `stream` is in a turn of its own (not merely starting). An agent
    /// that never calls `qoop task rules` is told by being prompted, so its turn ends the wait.
    pub fn is_working(&self, stream: u32) -> bool {
        self.terminals
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|a| matches!(a.belief.state, AgentRuntimeState::Working))
    }

    /// How many background jobs a restart ended in `stream`, until its agent is told; zero when
    /// none, and for a terminal that was not restored.
    pub fn lost_background_of(&self, stream: u32) -> usize {
        self.lost_background
            .lock()
            .unwrap()
            .get(&stream)
            .copied()
            .unwrap_or(0)
    }

    /// What runs in the background, all kinds together (the footer's shells and monitors, and
    /// the sub-agents), and how many of those are sub-agents: read under one lock, so the two
    /// agree.
    pub fn background_of(&self, stream: u32) -> (usize, usize) {
        self.terminals
            .lock()
            .unwrap()
            .get(&stream)
            .map_or((0, 0), |a| {
                (a.background_tasks + subagents(a), subagents(a))
            })
    }

    /// The sub-agents the agent's own hooks say still run, without the screen's count as a
    /// floor: a turn end is judged on this, since Claude's own list at its `Stop` (sent before
    /// the state) is the truth there, and a screen read from earlier in the turn is not.
    /// Agents read only from the screen send no question with their turn end.
    pub fn hooked_subagents_of(&self, stream: u32) -> usize {
        self.terminals
            .lock()
            .unwrap()
            .get(&stream)
            .map_or(0, |a| a.subagents.len())
    }
}

/// How many sub-agents an agent runs: what its hooks said started and has not ended, or the
/// background agents its screen lists, whichever is more. The screen alone is what an agent
/// without hooks has, and it lists only background ones.
fn subagents(agent: &TerminalAgent) -> usize {
    agent.subagents.len().max(agent.background_agents)
}

/// An agent that was killed in its live tab: its program, its conversation (the store forgets
/// the id once the agent has left), when (unix seconds), and how many background jobs it had,
/// which the resumed agent is told it lost.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Exited {
    pub program: String,
    pub session: Option<String>,
    pub at: i64,
    pub jobs: i64,
    /// When a wake typed the resume line (unix seconds): a second wake before the agent shows
    /// up must not type it again. The row stays `exited` meanwhile, so the watcher does not
    /// read the tab as closed.
    pub resumed_at: Option<i64>,
}

/// How long a kill stays on a tab: a day, then the shell is its own again.
const EXITED_TTL_SECS: i64 = 24 * 60 * 60;

/// How recent the shell's report of the agent's end and the last typing must be to tell a kill
/// from a person quitting: a kill is a nonzero status the shell reported just now, with nobody
/// typing for a minute. A missing status (a shell that reports none, a tab just restored) is not
/// a death.
const DEATH_WINDOW_SECS: i64 = 60;

impl AgentRegistry {
    /// Whether the agent that just left `stream` was killed rather than quit.
    pub fn agent_died(&self, stream: u32, now_unix: i64) -> bool {
        let ended = self.command(stream).is_some_and(|c| {
            c.agent && c.exit.is_some_and(|n| n != 0) && now_unix - c.ended_at <= DEATH_WINDOW_SECS
        });
        ended
            && self
                .typed_ago(stream, now_unix)
                .is_none_or(|ago| ago > DEATH_WINDOW_SECS)
    }
}

/// A shell's command in progress (when it started, and whether an agent was seen running in
/// it) and the last one it finished.
#[derive(Default)]
struct ShellCommands {
    started: Option<Started>,
    last: Option<crate::control::CommandRow>,
}

/// Whether this is an agent, or a program in a boundary that cannot be read (taken for one).
fn runs_agent(identity: &AgentIdentity) -> bool {
    matches!(
        identity,
        AgentIdentity::Known { agent: true, .. }
            | AgentIdentity::Unavailable {
                boundary: Boundary::Namespace { .. },
                ..
            }
    )
}

/// A shell command that was running at a handover, as the next daemon needs it: it never saw
/// the command start, and without one the shell's end mark of it is dropped, so an agent
/// started by it and killed later would not be told from a quit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CarriedCommand {
    /// Whether an agent had been seen running in it.
    pub agent: bool,
    pub elapsed_ms: u64,
}

/// A command running now: when it started, the generation of what ran in its terminal then,
/// and whether an agent of a newer one has been seen running in it since.
struct Started {
    at: std::time::Instant,
    generation: Option<GenerationId>,
    agent: bool,
}

/// How long a board re-read waits for more changes before it goes out.
pub const TASKS_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

/// Run `send` once [`TASKS_WINDOW`] has passed, on the runtime, or now when there is none
/// (a test without one). The trailing edge of the windows above: what arrives inside one
/// rides on the send already owed.
fn after_window(send: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn(async move {
                tokio::time::sleep(TASKS_WINDOW).await;
                send();
            });
        }
        Err(_) => send(),
    }
}

/// What an agent is doing, coarsely: the states a board words differently. A change between
/// two of them is news to a board; a change inside one is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coarse {
    Working,
    Idle,
    Blocked,
    Failed,
    Unknown,
}

/// The same order a status reads: blocked first, then work (its state or its sub-agents),
/// then a failure.
fn coarse(agent: &TerminalAgent) -> Coarse {
    use AgentRuntimeState as S;
    match agent.belief.state {
        S::Blocked => Coarse::Blocked,
        S::Working | S::Starting => Coarse::Working,
        S::Failed => Coarse::Failed,
        _ if subagents(agent) > 0 => Coarse::Working,
        S::Idle | S::Done => Coarse::Idle,
        S::Uncertain | S::Unknown => Coarse::Unknown,
    }
}

fn fresh_belief(generation: GenerationId) -> AgentBelief {
    AgentBelief {
        generation,
        state: AgentRuntimeState::Unknown,
        source: ObservationSource::ProcessIdentity,
        sequence: 0,
        visible_blocker: false,
        candidates: Vec::new(),
    }
}

/// The daemon's own wall clock, as unix seconds.
///
/// The single source for activity stamps. The hook's wire clock is advisory
/// and stays that way: stamping from it would let a report backdate or
/// predate a row, and the acceptance order would stop meaning anything.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Settle a terminal whose foreground process just exited.
///
/// The identity is gone with the process. The belief is reset and becomes Idle
/// through the acceptance rule rather than around it: a bare screen Idle
/// offered to the previous Hook-held blocker would be `Outranked` and the dead
/// terminal would stick on `blocked` forever. Reset first, then synthesize, is
/// the composition the test below pins.
fn settle_exit(agent: &mut TerminalAgent, stream: u32, now_unix: i64) {
    agent.identity = AgentIdentity::None;
    agent.leader = None;
    agent.belief = fresh_belief(agent.capability.generation);
    agent.dialog = false;
    agent.held = None;
    // A dead process shows no dialog: the exit voids any gate the old
    // screen set, with the old belief. The old screen's rule reading goes
    // with it, for the same reason.
    agent.setup_gate = false;
    agent.screen_rule = None;
    agent.background_agents = 0;
    agent.stopped_agents = 0;
    agent.background_tasks = 0;
    agent.subagents.clear();
    agent.turn_end_reported = false;
    agent.screen_manifest = None;
    let idle = qoop_domain::AgentObservation {
        agent_id: qoop_domain::AgentId::new(stream.to_string()),
        terminal_id: agent.capability.terminal.clone(),
        sampled_generation: agent.belief.generation,
        state: AgentRuntimeState::Idle,
        source: ObservationSource::ProcessIdentity,
        confidence: qoop_domain::Confidence::High,
        sequence: agent.belief.sequence.saturating_add(1),
        visible_blocker: false,
        visible_idle: false,
        visible_working: false,
        turn_line: false,
    };
    if let Ok(next) = agent.belief.clone().accept(&idle) {
        agent.belief = next;
        agent.last_active_at_unix = Some(now_unix);
        agent.last_io_unix = Some(now_unix);
    }
}

impl AgentRegistry {
    pub fn new() -> std::io::Result<Self> {
        Ok(Self {
            watch: ProcWatch::new()?,
            tokens: Mutex::new(BTreeMap::new()),
            lost_background: Mutex::new(BTreeMap::new()),
            exited: Mutex::new(BTreeMap::new()),
            launch: Mutex::new(BTreeMap::new()),
            task_terminals: Mutex::new(BTreeSet::new()),
            tasks_due: Arc::new(AtomicBool::new(false)),
            by_pid: Mutex::new(HashMap::new()),
            said: Mutex::new(HashMap::new()),
            terminals: Mutex::new(BTreeMap::new()),
            focus: Mutex::new(BTreeMap::new()),
            asked_before: Default::default(),
            prompts: Mutex::new(BTreeMap::new()),
            stops: Mutex::new(BTreeMap::new()),
            masters: Mutex::new(HashMap::new()),
            input: tokio::sync::Notify::new(),
            leaders: Mutex::new(HashMap::new()),
            closed: Mutex::new(BTreeSet::new()),
            expectations: Mutex::new(BTreeMap::new()),
            shield_at_unix: Mutex::new(BTreeMap::new()),
            typed_at_unix: Mutex::new(BTreeMap::new()),
            parked: Mutex::new(BTreeMap::new()),
            unparked: Mutex::new(Vec::new()),
            sent_at_unix: Mutex::new(BTreeMap::new()),
            person_typed: Mutex::new(BTreeMap::new()),
            seen: Mutex::new(BTreeMap::new()),
            episodes: Mutex::new(BTreeMap::new()),
            put_away: Mutex::new(BTreeMap::new()),
            person_draft: Mutex::new(std::collections::BTreeSet::new()),
            changes: tokio::sync::broadcast::channel(64).0,
            announce_due: Arc::new(Mutex::new(BTreeSet::new())),
            commands: Mutex::new(BTreeMap::new()),
            typed_by: Mutex::new(BTreeMap::new()),
            answered: Mutex::new(HashMap::new()),
            hands: Mutex::default(),
            tasks: tokio::sync::broadcast::channel(16).0,
        })
    }

    pub fn raw_fd(&self) -> std::os::fd::RawFd {
        self.watch.raw_fd()
    }

    /// Remember a terminal's master, so its foreground group can be re-read on an event.
    pub fn attach_master(&self, stream: u32, master: std::os::fd::RawFd) {
        self.masters.lock().unwrap().insert(stream, master);
    }

    /// Forget a terminal's master before its descriptor closes.
    ///
    /// Left until the terminal was forgotten, the number outlived the descriptor: a new
    /// terminal opened meanwhile can be handed the same number, and a foreground re-read
    /// through the stale entry read that other terminal's group and recorded its leader here.
    pub fn detach_master(&self, stream: u32) {
        self.masters.lock().unwrap().remove(&stream);
        self.leaders.lock().unwrap().remove(&stream);
    }

    /// Remember a terminal's leader and its terminal device, for the sleep walk.
    pub fn attach_leader(&self, stream: u32, pid: i32, tty: u64) {
        self.leaders.lock().unwrap().insert(stream, (pid, tty));
    }

    /// Every running terminal's leader pid and terminal device, for the containment scan.
    pub fn leaders(&self) -> Vec<(i32, u64)> {
        self.leaders.lock().unwrap().values().copied().collect()
    }

    /// A terminal's leader pid and terminal device, while it runs.
    pub fn leader_of(&self, stream: u32) -> Option<(i32, u64)> {
        self.leaders.lock().unwrap().get(&stream).copied()
    }

    /// Re-read a terminal's foreground group and apply any change.
    ///
    /// Called after a process event rather than on a timer. A shell forks, then moves the
    /// child into the foreground, and the fork is the only notice we get that the second
    /// step is coming: the child may not have been moved yet when the event arrives, which
    /// is why the caller re-reads over a short settle window rather than once.
    pub fn refresh_foreground(&self, stream: u32, now_unix: i64) -> Option<GenerationId> {
        let master = self.masters.lock().unwrap().get(&stream).copied()?;
        // Never held back by `RELOOK`: this runs because a process event said the group
        // changed, and the look it makes is the one that finds an agent a wrapper forked.
        let changed = self.look(
            stream,
            qoop_pty::sys::foreground_leader(master),
            false,
            now_unix,
        );
        if changed.is_some() {
            self.note_command_output(stream);
        }
        changed
    }

    /// Start tracking a terminal, and mint the token its child will carry.
    pub fn register(&self, stream: u32, terminal: TerminalId, token: CapabilityToken) {
        let generation = GenerationId::FIRST;
        self.terminals.lock().unwrap().insert(
            stream,
            TerminalAgent {
                capability: TerminalCapability {
                    terminal,
                    token,
                    generation,
                },
                identity: AgentIdentity::None,
                belief: fresh_belief(generation),
                dialog: false,
                held: None,
                last_active_at_unix: None,
                last_io_unix: None,
                setup_gate: false,
                background_agents: 0,
                stopped_agents: 0,
                background_tasks: 0,
                subagents: Default::default(),
                turn_end_reported: false,
                screen_rule: None,
                screen_manifest: None,
                leader: None,
                relooked: None,
                relook_owed: false,
                launch_unread: false,
                born: None,
                seen: Vec::new(),
            },
        );
        self.announce_new(stream);
    }

    /// What this terminal's record says, for the daemon that takes it over.
    pub fn export(&self, stream: u32) -> Option<AgentCarry> {
        let terminals = self.terminals.lock().unwrap();
        let agent = terminals.get(&stream)?;
        Some(AgentCarry {
            generation: agent.capability.generation,
            identity: agent.identity.clone(),
            belief: agent.belief.clone(),
            leader: agent.leader.map(|pid| pid.0),
            last_active_at_unix: agent.last_active_at_unix,
            last_io_unix: agent.last_io_unix,
            setup_gate: agent.setup_gate,
            background_agents: agent.background_agents,
            stopped_agents: agent.stopped_agents,
            background_tasks: agent.background_tasks,
            subagents: agent.subagents.clone(),
            turn_end_reported: agent.turn_end_reported,
            stop: self
                .stops
                .lock()
                .unwrap()
                .get(&stream)
                .and_then(|(count, newest)| {
                    newest
                        .filter(|(_, g)| *g == agent.belief.generation)
                        .map(|(at, _)| (*count, at))
                }),
            asked: self.asked_him(stream),
            seen: self.seen.lock().unwrap().get(&stream).cloned(),
            screen_rule: agent.screen_rule.clone(),
            screen_manifest: agent.screen_manifest.clone(),
            launch: self.launch.lock().unwrap().get(&stream).cloned(),
        })
    }

    /// Put a carried record into a terminal just registered, before anything reads it. No
    /// startup grace: the agent was not started now.
    ///
    /// A leader that can no longer be watched is gone, and what the carry says of it is
    /// kept without it: the next look finds whatever is there and says so as usual.
    pub fn adopt(&self, stream: u32, carry: AgentCarry) {
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return;
        };
        agent.capability.generation = carry.generation;
        agent.identity = carry.identity;
        agent.belief = carry.belief;
        // The screen stays as quiet after an update as before it. Wrong at worst until the
        // first report held for it, which asks for a look.
        agent.dialog = agent.belief.visible_blocker;
        agent.last_active_at_unix = carry.last_active_at_unix;
        agent.last_io_unix = carry.last_io_unix;
        agent.setup_gate = carry.setup_gate;
        agent.background_agents = carry.background_agents;
        agent.stopped_agents = carry.stopped_agents;
        agent.background_tasks = carry.background_tasks;
        agent.subagents = carry.subagents;
        agent.turn_end_reported = carry.turn_end_reported;
        if let Some((count, at)) = carry.stop {
            self.stops
                .lock()
                .unwrap()
                .insert(stream, (count, Some((at, carry.generation))));
        }
        if carry.asked {
            self.asked_before.lock().unwrap().insert(stream);
        }
        if let Some(seen) = carry.seen {
            self.seen.lock().unwrap().insert(stream, seen);
        }
        agent.screen_rule = carry.screen_rule;
        agent.screen_manifest = carry.screen_manifest;
        // A record from a daemon that predates the launch has none: the agent is still the
        // same process, so it is read once now, as at its start.
        match carry.launch {
            Some(launch) => {
                self.launch.lock().unwrap().insert(stream, launch);
            }
            None => {
                if let Some(pid) = carry.leader
                    && matches!(agent.identity, AgentIdentity::Known { agent: true, .. })
                {
                    let (fresh, read) = identity_of(Pid(pid), carry.generation);
                    self.note_launch(stream, &fresh, read);
                }
            }
        }
        agent.born = None;
        if let Some(pid) = carry.leader.map(Pid)
            && matches!(self.watch.watch(pid), Ok(true))
        {
            self.by_pid.lock().unwrap().insert(pid.0, stream);
            agent.leader = Some(pid);
        }
    }

    /// Seed both activity clocks at spawn. Creation counts as activity, so a
    /// terminal that never produces an accepted observation still ages from
    /// a known point instead of living forever stamp-`None`. Only fills
    /// clocks that are still `None`: seeding must never move a live stamp
    /// backwards. Every creation path (first boot, `CreateTerminal`,
    /// restore) flows through `open_terminal`, which calls this right after
    /// `register`, so restored fleets get one full fresh grace period after
    /// every restart.
    pub fn note_spawn(&self, stream: u32, now_unix: i64) {
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return;
        };
        if agent.last_active_at_unix.is_none() {
            agent.last_active_at_unix = Some(now_unix);
        }
        if agent.last_io_unix.is_none() {
            agent.last_io_unix = Some(now_unix);
        }
    }

    /// Record live traffic on a terminal: PTY output or live client input.
    ///
    /// Once per PTY read chunk, never per byte, on paths that already hold
    /// no lock (this takes its own). Restore replay input must not call
    /// this: replayed bytes are not live activity.
    pub fn note_io(&self, stream: u32, now_unix: i64) {
        if let Some(agent) = self.terminals.lock().unwrap().get_mut(&stream) {
            agent.last_io_unix = Some(now_unix);
        }
    }

    /// Live input reached a terminal.
    pub fn note_input(&self) {
        self.input.notify_one();
    }

    /// Wait for live input to any terminal since the last wait.
    pub async fn input_seen(&self) {
        self.input.notified().await;
    }

    /// The terminals whose foreground group is not the one last read: one ioctl each, for the
    /// probe platform, which has no event to say which terminal moved. The ioctls run before
    /// the lock is taken, so a hundred terminals never hold it for their reads.
    pub fn moved(&self) -> Vec<u32> {
        let masters: Vec<(u32, std::os::fd::RawFd)> = self
            .masters
            .lock()
            .unwrap()
            .iter()
            .map(|(stream, master)| (*stream, *master))
            .collect();
        let now: Vec<(u32, Option<Pid>)> = masters
            .into_iter()
            .map(|(stream, master)| (stream, qoop_pty::sys::foreground_leader(master)))
            .collect();
        let terminals = self.terminals.lock().unwrap();
        now.into_iter()
            .filter(|(stream, leader)| terminals.get(stream).is_some_and(|a| a.leader != *leader))
            .map(|(stream, _)| stream)
            .collect()
    }

    /// Record that a person typed into this terminal. The focus reports an interface sends
    /// when its window changes are not typing.
    pub fn note_typed(&self, stream: u32, bytes: &[u8], now_unix: i64) {
        if bytes == b"\x1b[I" || bytes == b"\x1b[O" {
            return;
        }
        self.typed_at_unix.lock().unwrap().insert(stream, now_unix);
    }

    /// Record that a line reached this terminal from a person: input with an Enter in it.
    pub fn note_sent(&self, stream: u32, bytes: &[u8], now_unix: i64) {
        if has_enter(bytes) {
            self.sent_at_unix.lock().unwrap().insert(stream, now_unix);
        }
    }

    /// When this terminal last took input from a person: a key they pressed in an interface
    /// or the phone (never a mouse or terminal report), or a line sent (the inbox's answers
    /// too). A scheduled wake or a harness notice types nothing.
    pub fn input_at(&self, stream: u32) -> Option<i64> {
        let typed = self.person_typed.lock().unwrap().get(&stream).copied();
        let sent = self.sent_at_unix.lock().unwrap().get(&stream).copied();
        typed.max(sent)
    }

    /// Input from a person's own connection: a key they pressed stamps the draft clock, a line
    /// with a return ends the draft. A paste is typed, never sent: its return waits for theirs.
    ///
    /// `kind` is the kind of client the keys came from (`AgentRow::typed_by`). A change of
    /// kind is news at once; the same kind typing on is news again every [`TYPING_NEWS_SECS`],
    /// so a client's "typing" never runs out while someone types, and keys are never news one
    /// by one.
    pub fn note_person(
        &self,
        stream: u32,
        bytes: &[u8],
        paste: bool,
        kind: &'static str,
        now_unix: i64,
    ) {
        if !paste && !person_key(bytes) {
            return;
        }
        self.stamp_person(stream, kind, now_unix);
        // A return, or Enter as a kitty key report (`ESC[13u`, `ESC[13;1u`), sends the line and
        // ends the draft; any key after the last one in the same read starts the next draft.
        let (mut sent, mut after) = (false, false);
        let mut rest = bytes;
        while !rest.is_empty() && !paste {
            let len = if rest[0] == 0x1b {
                sequence_len(rest)
            } else {
                1
            };
            let key = &rest[..len];
            if is_enter(key) {
                (sent, after) = (true, false);
            } else if one_key(key) {
                after = true;
            }
            rest = &rest[len..];
        }
        let mut draft = self.person_draft.lock().unwrap();
        if !sent || after {
            draft.insert(stream);
        } else {
            draft.remove(&stream);
        }
    }

    /// A person's answer to an agent's dialog (the question card, the phone, the interface):
    /// it says who typed, as [`Self::note_person`] does, and leaves the draft as it was. The
    /// keys of an answer are no draft, and a draft typed before the dialog came up stays.
    pub fn note_answer(&self, stream: u32, kind: &'static str, now_unix: i64) {
        self.stamp_person(stream, kind, now_unix);
    }

    /// What a person's input says about who is at this terminal: the clock, the finish seen, the
    /// news of typing.
    fn stamp_person(&self, stream: u32, kind: &'static str, now_unix: i64) {
        self.person_typed.lock().unwrap().insert(stream, now_unix);
        // A person typing here has the finish in front of them.
        self.mark_seen(stream, None);
        let news = {
            let mut typed = self.typed_by.lock().unwrap();
            let was = typed.get(&stream).copied();
            let news = was.is_none_or(|(was_kind, _, told)| {
                was_kind != kind || now_unix - told >= TYPING_NEWS_SECS
            });
            let told = match was {
                Some((_, _, told)) if !news => told,
                _ => now_unix,
            };
            typed.insert(stream, (kind, now_unix, told));
            news
        };
        if news {
            self.announce_soon(stream);
        }
    }

    /// Until when a person is at this terminal, as unix seconds, `None` when nobody is: only an
    /// unsent draft holds it, [`PERSON_DRAFT_SECS`] after the last key. A line already sent
    /// holds nothing.
    pub fn person_until(&self, stream: u32, now_unix: i64) -> Option<i64> {
        let typed = self.person_typed.lock().unwrap().get(&stream).copied();
        typed
            .filter(|_| self.person_draft.lock().unwrap().contains(&stream))
            .map(|t| t + PERSON_DRAFT_SECS)
            .filter(|until| *until > now_unix)
    }

    /// Seconds since a person last typed into this terminal, `None` when nobody has.
    pub fn typed_ago(&self, stream: u32, now_unix: i64) -> Option<i64> {
        let at = *self.typed_at_unix.lock().unwrap().get(&stream)?;
        Some((now_unix - at).max(0))
    }

    /// Take in how long ago a person last typed here, as the old daemon saw it: the death
    /// rule reads nobody-typed from the absence of this.
    pub fn adopt_typed(&self, stream: u32, ago_secs: i64, now_unix: i64) {
        self.typed_at_unix
            .lock()
            .unwrap()
            .insert(stream, now_unix - ago_secs);
    }

    /// When this terminal was last live, the later of the two clocks, or
    /// `None` before the spawn seeding. Test only: production reads the
    /// same value through `reap_snapshot`, which holds the lock once for
    /// the whole snapshot rather than pairing two lock reads across a
    /// generation change.
    #[cfg(test)]
    pub fn idle_since(&self, stream: u32) -> Option<i64> {
        let terminals = self.terminals.lock().unwrap();
        let agent = terminals.get(&stream)?;
        match (agent.last_active_at_unix, agent.last_io_unix) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// One atomic snapshot for the idle reaper: state, program, boundary,
    /// gate and clocks read under a single lock hold, so a generation
    /// change cannot slip between two reads and pair a state from one
    /// generation with a program from the next. The reaper must never call
    /// `program_of` plus `agent()` separately for this reason.
    pub fn reap_snapshot(&self, stream: u32) -> Option<ReapSnapshot> {
        let terminals = self.terminals.lock().unwrap();
        let agent = terminals.get(&stream)?;
        let (program, is_agent, boundary) = match &agent.identity {
            AgentIdentity::Known { program, agent, .. } => (Some(program.clone()), *agent, false),
            AgentIdentity::Unavailable { .. } => (None, false, true),
            AgentIdentity::None => (None, false, false),
        };
        let idle_since = match (agent.last_active_at_unix, agent.last_io_unix) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        Some(ReapSnapshot {
            generation: agent.belief.generation,
            state: agent.belief.state,
            program,
            agent: is_agent,
            boundary,
            setup_gate: agent.setup_gate,
            background_agents: subagents(agent),
            background_tasks: agent.background_tasks,
            idle_since,
        })
    }

    /// A copy of this terminal's master fd for the reaper's foreground-group
    /// check. Copied under the lock; the syscalls run outside it.
    pub fn master_of(&self, stream: u32) -> Option<std::os::fd::RawFd> {
        self.masters.lock().unwrap().get(&stream).copied()
    }

    /// Mark a stream an explicit close asked about. Call before asking, so a
    /// teardown that runs first still reads it, and idle sleep leaves the tab
    /// alone while it tears down. True when this call set the mark, false
    /// when an earlier close already had: only the caller that set it may
    /// take it back.
    pub fn mark_closed(&self, stream: u32) -> bool {
        self.closed.lock().unwrap().insert(stream)
    }

    /// Take back an explicit-close mark and say whether one was there: the
    /// close was refused, and the tab lives on; or the teardown reads it.
    pub fn take_closed(&self, stream: u32) -> bool {
        self.closed.lock().unwrap().remove(&stream)
    }

    /// Whether an explicit close is asking or was accepted for this stream
    /// and teardown has not run yet. Idle sleep skips these. A refused close
    /// takes its mark back, so at worst idle sleep waits one pass.
    pub fn is_closed(&self, stream: u32) -> bool {
        self.closed.lock().unwrap().contains(&stream)
    }

    /// The token this terminal's child was launched with, for binding a
    /// `from_terminal` claim to its sender (same strength as hook
    /// admission: per-terminal unguessable nonces, equality only, no
    /// generation involved since a CLI cannot know it).
    pub fn token_of(&self, stream: u32) -> Option<CapabilityToken> {
        self.terminals
            .lock()
            .unwrap()
            .get(&stream)
            .map(|a| a.capability.token.clone())
    }

    /// Record that waiter asked target, now. One edge per waiter: asking
    /// again moves the wait, it never stacks.
    pub fn note_expectation(&self, waiter: u32, target: u32, now_unix: i64) {
        self.expectations
            .lock()
            .unwrap()
            .insert(waiter, (target, now_unix));
    }

    /// Waiter → (target, since), if one is recorded.
    pub fn expectation_of(&self, waiter: u32) -> Option<(u32, i64)> {
        self.expectations.lock().unwrap().get(&waiter).copied()
    }

    /// Every recorded edge as (waiter, target), for snapshot evaluation.
    pub fn expectation_edges(&self) -> Vec<(u32, u32)> {
        self.expectations
            .lock()
            .unwrap()
            .iter()
            .map(|(w, (t, _))| (*w, *t))
            .collect()
    }

    /// Drop every edge where this stream waits or is waited on.
    pub fn drop_expectations_touching(&self, stream: u32) {
        let mut edges = self.expectations.lock().unwrap();
        edges.remove(&stream);
        edges.retain(|_, (target, _)| *target != stream);
    }

    /// Drop edges older than [`EXPECTATION_TTL_SECS`]. Runs on every reap
    /// pass over all edges: a wait silent for a full day is over, and no
    /// edge may live forever.
    pub fn sweep_expectations(&self, now_unix: i64) {
        self.expectations
            .lock()
            .unwrap()
            .retain(|_, (_, since)| now_unix.saturating_sub(*since) <= EXPECTATION_TTL_SECS);
    }

    /// Proof of life beyond the activity clocks: an admitted hook focus
    /// event.
    pub fn note_shield(&self, stream: u32, now_unix: i64) {
        self.shield_at_unix.lock().unwrap().insert(stream, now_unix);
    }

    /// Whether the shield is fresher than the reap timeout.
    pub fn shield_fresh(&self, stream: u32, now_unix: i64, timeout_secs: i64) -> bool {
        self.shield_at_unix
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|at| now_unix.saturating_sub(*at) < timeout_secs)
    }

    pub fn forget(&self, stream: u32) {
        self.remove_live(stream);
        self.closed.lock().unwrap().remove(&stream);
        self.shield_at_unix.lock().unwrap().remove(&stream);
        self.typed_at_unix.lock().unwrap().remove(&stream);
        self.sent_at_unix.lock().unwrap().remove(&stream);
        self.person_typed.lock().unwrap().remove(&stream);
        self.seen.lock().unwrap().remove(&stream);
        self.person_draft.lock().unwrap().remove(&stream);
        self.commands.lock().unwrap().remove(&stream);
        self.typed_by.lock().unwrap().remove(&stream);
        self.lost_background.lock().unwrap().remove(&stream);
        self.exited.lock().unwrap().remove(&stream);
        self.drop_expectations_touching(stream);
        // A terminal that is gone is a change like any other. Closing one answers as soon
        // as the request is accepted, but the terminal itself lives until its teardown
        // finishes, which takes as long as the escalation in ADR-014 allows: measured, an
        // index still listed a closed terminal fifteen seconds later, because the client
        // had asked once, at the moment of the answer, and nothing told it to ask again.
        self.announce(stream);
    }

    /// Drop the live record without touching shields or edges.
    fn remove_live(&self, stream: u32) {
        self.said.lock().unwrap().remove(&stream);
        self.masters.lock().unwrap().remove(&stream);
        self.focus.lock().unwrap().remove(&stream);
        self.asked_before.lock().unwrap().remove(&stream);
        self.prompts.lock().unwrap().remove(&stream);
        self.stops.lock().unwrap().remove(&stream);
        if let Some(agent) = self.terminals.lock().unwrap().remove(&stream)
            && let Some(pid) = agent.leader
        {
            self.watch.unwatch(pid);
            self.by_pid.lock().unwrap().remove(&pid.0);
        }
    }

    /// A terminal that now exists is a change too, for the same reason.
    fn announce_new(&self, stream: u32) {
        self.announce(stream);
    }

    /// Every terminal being tracked.
    pub fn streams(&self) -> Vec<u32> {
        self.terminals.lock().unwrap().keys().copied().collect()
    }

    /// The name to read a terminal's screen by: the program when it is an agent, and
    /// `generic` for anything else that can be read.
    ///
    /// Not the bare program name, because a name is not enough to pick a manifest: a
    /// stranger's native `pi` or `muse` is not the agent of that name, and reading it with
    /// the agent's rules (and its idle fallback) would claim states for a program those
    /// rules were never written for. The carried agent bit decides.
    ///
    /// Its own accessor rather than a field read through `agent()`, because the read loop
    /// asks on every screen evaluation and cloning the whole record for a name is the kind
    /// of cost that only shows up at a hundred terminals.
    pub fn rules_name_of(&self, stream: u32) -> Option<String> {
        match &self.terminals.lock().unwrap().get(&stream)?.identity {
            AgentIdentity::Known {
                program,
                agent: true,
                ..
            } => Some(program.clone()),
            AgentIdentity::Known { agent: false, .. } => Some("generic".to_string()),
            _ => None,
        }
    }

    /// What a terminal's live row says, as far as a status reads it; no clone of the record.
    pub fn live(&self, stream: u32) -> Option<crate::control::Live> {
        self.terminals
            .lock()
            .unwrap()
            .get(&stream)
            .map(|a| crate::control::Live {
                state: crate::control::state_name(a.belief.state),
                last_active: a.last_active_at_unix,
                subagents: subagents(a),
            })
    }

    pub fn agent(&self, stream: u32) -> Option<TerminalAgent> {
        self.terminals.lock().unwrap().get(&stream).cloned()
    }

    /// Whether any terminal's agent is working or starting. Its state only, not its sub-agents:
    /// a sub-agent end that never arrives would hold what asks this for ever.
    pub fn any_working(&self) -> bool {
        self.terminals.lock().unwrap().values().any(|agent| {
            matches!(
                agent.belief.state,
                AgentRuntimeState::Working | AgentRuntimeState::Starting
            )
        })
    }

    /// The terminal's foreground leader, as observed now.
    ///
    /// A change of leader is a new generation, and so is an `exec` by the same leader.
    /// Both clear the previous evidence: what was believed described a process that is no
    /// longer there, and carrying it forward is how a finished agent stays "working".
    ///
    /// This is the read loop's call, on every chunk of output, so a leader that is not an
    /// agent is looked into at most once per `RELOOK` from here.
    pub fn note_foreground(
        &self,
        stream: u32,
        leader: Option<Pid>,
        now_unix: i64,
    ) -> Option<GenerationId> {
        let changed = self.look(stream, leader, true, now_unix);
        if changed.is_some() {
            self.note_command_output(stream);
        }
        changed
    }

    /// When the look `note_foreground` last held back is due, if one is owed.
    ///
    /// The read loop sleeps until then and asks again, so a held back look is late by at
    /// most `RELOOK` and never lost.
    pub fn relook_due(&self, stream: u32) -> Option<std::time::Instant> {
        let terminals = self.terminals.lock().unwrap();
        let agent = terminals.get(&stream)?;
        (agent.relook_owed || agent.launch_unread)
            .then(|| agent.relooked.map(|at| at + RELOOK))
            .flatten()
    }

    /// `note_foreground`, with the look into a same leader held back only when `throttled`.
    fn look(
        &self,
        stream: u32,
        leader: Option<Pid>,
        throttled: bool,
        now_unix: i64,
    ) -> Option<GenerationId> {
        let mut terminals = self.terminals.lock().unwrap();
        let agent = terminals.get_mut(&stream)?;
        if agent.leader == leader {
            // The same leader, but not necessarily the same answer. A wrapper leads the
            // group and starts the agent a moment later, and the fork that starts it is not
            // a foreground change, so nothing else would ever look again: measured, an
            // opencode behind a tunnelling script stayed `opencode-vpn` for the life of the
            // session and never appeared on the agents panel at all.
            //
            // Only while the reading is not an agent, and for as long as that lasts. There
            // is no deadline here on purpose: the wrapper measured on a real machine sets
            // up a tunnel before it starts opencode, which took twenty five seconds, and
            // any window short enough to be cheap would have closed first.
            //
            // `RELOOK` is what bounds the cost instead: the read loop asks on every read.
            let provisional = matches!(&agent.identity, AgentIdentity::Known { agent: false, .. });
            if !provisional || leader.is_none() {
                // Settled some other way, an exec into an agent or an exit: nothing is
                // owed any more, and a debt left here would re-arm an expired timer on
                // every read.
                agent.relook_owed = false;
                if agent.launch_unread
                    && agent.relooked.is_none_or(|at| at.elapsed() >= RELOOK)
                    && let (Some(pid), Some(generation)) = (leader, agent.identity.generation())
                {
                    agent.launch_unread = false;
                    self.read_identity(stream, pid, generation);
                    drop(terminals);
                    // The recorder writes the launch down when it hears of the tab.
                    self.announce(stream);
                }
                return None;
            }
            let now = std::time::Instant::now();
            if throttled
                && agent
                    .relooked
                    .is_some_and(|at| now.duration_since(at) < RELOOK)
            {
                agent.relook_owed = true;
                return None;
            }
            agent.relooked = Some(now);
            agent.relook_owed = false;
            let pid = leader?;
            // Looked at with the generation it already has, because most of these look
            // again and find the same thing: minting one per probe would advance the
            // generation of every terminal running a wrapper several times a second, and a
            // generation is how everything else knows something actually changed.
            let current = agent.identity.generation().unwrap_or(GenerationId::FIRST);
            let (identity, seen, unread) = self.read_settled(stream, pid, current);
            let program = match identity {
                AgentIdentity::Known {
                    program,
                    agent: true,
                    ..
                } => program,
                // Nothing taken, nothing recorded: an exec into anything else (`sleep`) is
                // still the next probe's to report and read.
                _ => return None,
            };
            // Taken: the exec it read is seen, and the next probe does not report it a second
            // time and mint another generation, which would void a conversation id a hook said
            // in between.
            self.watch.record(pid, seen);
            agent.launch_unread = unread;
            // A different program is in this terminal than the one we had been reading, so
            // what was believed about the old one does not carry over, and that is a new
            // generation by definition.
            let generation = agent.advance();
            agent.note_leader(pid, now_unix);
            agent.last_active_at_unix = Some(now_unix);
            agent.last_io_unix = Some(now_unix);
            // The gate belonged to the old generation's screen: a new process
            // means the old dialog reading is void, not held. The old rule
            // reading is void with it.
            agent.setup_gate = false;
            agent.screen_rule = None;
            agent.background_agents = 0;
            agent.stopped_agents = 0;
            agent.background_tasks = 0;
            agent.subagents.clear();
            agent.turn_end_reported = false;
            agent.screen_manifest = None;
            agent.identity = AgentIdentity::Known {
                program,
                generation,
                agent: true,
            };
            drop(terminals);
            self.announce(stream);
            return Some(generation);
        }
        if let Some(old) = agent.leader.take() {
            self.watch.unwatch(old);
            self.by_pid.lock().unwrap().remove(&old.0);
        }
        let generation = agent.advance();
        // A new foreground generation is activity even before anything is
        // known about the process: something replaced what was there.
        agent.last_active_at_unix = Some(now_unix);
        agent.last_io_unix = Some(now_unix);
        // A new foreground generation voids the old screen's gate with the
        // old belief: whatever dialog was showing belonged to a process that
        // is no longer there. The old rule reading belonged to it too.
        agent.setup_gate = false;
        agent.screen_rule = None;
        agent.background_agents = 0;
        agent.stopped_agents = 0;
        agent.background_tasks = 0;
        agent.subagents.clear();
        agent.turn_end_reported = false;
        agent.screen_manifest = None;
        agent.launch_unread = false;
        agent.identity = match leader {
            None => AgentIdentity::None,
            Some(pid) => {
                self.by_pid.lock().unwrap().insert(pid.0, stream);
                // A pid that is already gone is not watched and is not an identity.
                match self.watch.watch(pid) {
                    Ok(true) => {
                        // Recorded as what was read, so an exec between the watch and the read
                        // is not reported by the next probe as a second one.
                        let (identity, seen, unread) = self.read_settled(stream, pid, generation);
                        agent.launch_unread = unread;
                        self.watch.record(pid, seen);
                        identity
                    }
                    _ => AgentIdentity::None,
                }
            }
        };
        agent.leader = leader;
        if let Some(pid) = leader {
            agent.note_leader(pid, now_unix);
        }
        agent.relooked = agent.launch_unread.then(std::time::Instant::now);
        agent.relook_owed = false;
        // Dropped before announcing: a subscriber that reacts by asking what is there would
        // otherwise be asking while this lock is still held.
        drop(terminals);
        self.announce(stream);
        Some(generation)
    }

    /// Apply whatever the platform has reported. Returns the terminals whose generation
    /// changed, so a caller can tell clients.
    pub fn apply_events(&self, now_unix: i64) -> Vec<u32> {
        let mut changed = Vec::new();
        // Drained and applied under the terminals, the lock a look reads and records under:
        // an exec a look has just read and recorded is then never also drained beside it and
        // minted a second time, and a drain never moves the record under a look.
        let mut terminals = self.terminals.lock().unwrap();
        for event in self.watch.drain() {
            let (pid, exited) = match event {
                ProcEvent::Exec(pid) => (pid, false),
                ProcEvent::Exit(pid) => (pid, true),
                ProcEvent::Fork(pid) => {
                    // Not a change in itself. What it says is that the foreground group is
                    // about to move, so the terminal is marked for a settle rather than
                    // acted on: reading now usually still finds the forking shell.
                    if let Some(stream) = self.by_pid.lock().unwrap().get(&pid.0).copied() {
                        changed.push(stream);
                    }
                    continue;
                }
            };
            let Some(stream) = self.by_pid.lock().unwrap().get(&pid.0).copied() else {
                continue;
            };
            let Some(agent) = terminals.get_mut(&stream) else {
                continue;
            };
            let generation = agent.advance();
            // An exec replaced the program: activity. An exit settles below,
            // and `settle_exit` stamps the idle it synthesizes, so the exit
            // path stamps nothing here: one stamp per event, at the belief
            // that actually holds afterwards.
            if !exited {
                agent.last_active_at_unix = Some(now_unix);
                agent.last_io_unix = Some(now_unix);
            }
            // The gate belonged to the exited or execed process: a new
            // generation voids the old screen's reading with the old belief.
            // The old rule reading goes with it.
            agent.setup_gate = false;
            agent.screen_rule = None;
            agent.background_agents = 0;
            agent.stopped_agents = 0;
            agent.background_tasks = 0;
            agent.subagents.clear();
            agent.turn_end_reported = false;
            agent.screen_manifest = None;
            if exited {
                self.by_pid.lock().unwrap().remove(&pid.0);
                settle_exit(agent, stream, now_unix);
            } else {
                // The same pid, a different program. This is the case a pid keyed identity
                // gets wrong, and it is the common one: a shell that becomes an agent.
                let (identity, seen, unread) = self.read_settled(stream, pid, generation);
                self.watch.record(pid, seen);
                agent.launch_unread = unread;
                if unread {
                    agent.relooked = Some(std::time::Instant::now());
                }
                agent.identity = identity;
            }
            changed.push(stream);
        }
        drop(terminals);
        for stream in &changed {
            self.note_command_output(*stream);
            self.announce(*stream);
        }
        changed
    }

    /// Whether an observation claiming to be from this terminal is admitted.
    /// Record what a terminal's screen says about the agent in it.
    ///
    /// The screen is the weakest source in ADR-008's order and it goes through the same
    /// acceptance rule as every other one: a hook that said `working` a moment ago is not
    /// overruled by a screen that has not caught up, and a screen that positively saw a
    /// blocking prompt is the one case that may overrule a stronger source. None of that
    /// is decided here, which is the point: there is one acceptance rule and this is a
    /// caller of it.
    ///
    /// Answers whether anything changed, so a caller can avoid announcing a non event.
    pub fn observe_screen(
        &self,
        stream: u32,
        manifest: &str,
        verdict: &qoop_detect::Verdict,
        now_unix: i64,
    ) -> bool {
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return false;
        };
        // Recorded before acceptance, and kept when outranked: the rule says
        // what the screen claimed, the belief says what was concluded, and an
        // explanation needs both halves to say why a state reads the way it
        // does.
        agent.screen_rule = Some(verdict.rule.clone());
        agent.screen_manifest = Some(manifest.to_string());
        agent.dialog = verdict.visible_blocker;
        let generation = agent.belief.generation;
        let observation = qoop_domain::AgentObservation {
            agent_id: qoop_domain::AgentId::new(stream.to_string()),
            terminal_id: agent.capability.terminal.clone(),
            sampled_generation: generation,
            state: verdict.state,
            source: qoop_domain::ObservationSource::ScreenHeuristic,
            confidence: qoop_domain::Confidence::Medium,
            // One per terminal per generation, so two screens in a row cannot arrive out of
            // order with each other.
            sequence: agent.belief.sequence.saturating_add(1),
            visible_blocker: verdict.visible_blocker,
            visible_idle: verdict.visible_idle,
            visible_working: verdict.visible_working,
            // The agent's own turn line over a hook's idle that has stood two seconds: a turn no
            // hook reported (a message queued during the last). The wait keeps the last spinner
            // frame drawn before the agent redraws after its turn end from reopening the turn.
            // ponytail: whole seconds, so the wait is one to two of them.
            // ponytail: Claude's manifest only, the one measured (T748); another agent's turn
            // line joins once a recorded screen of its rest shows that line gone.
            turn_line: verdict.turn_line
                && manifest == "claude"
                && agent.belief.source == qoop_domain::ObservationSource::Hook
                && agent.belief.state == AgentRuntimeState::Idle
                && agent
                    .last_active_at_unix
                    .is_some_and(|at| now_unix.saturating_sub(at) >= 2),
        };
        let before = agent.belief.state;
        let before_blocker = agent.belief.visible_blocker;
        let before_gate = agent.setup_gate;
        // `accept` is the one that consumes the belief and returns the new one, so an
        // observation cannot be applied without going through the acceptance rule first.
        let Ok(next) = agent.belief.clone().accept(&observation) else {
            return false;
        };
        agent.belief = next;
        let stopped = self.note_turn(stream, agent, before, now_unix);
        // The gate rides with the accepted reading, not beside it: a refused
        // observation changes nothing, and a later reading without a gate
        // clears one, because the dialog is gone when the screen no longer
        // shows it.
        agent.setup_gate = verdict.setup_gate;
        // Published when anything observable changed: the state, the visible
        // blocker, or the gate. A soak of identical evaluations publishes nothing.
        let changed = agent.belief.state != before
            || agent.belief.visible_blocker != before_blocker
            || agent.setup_gate != before_gate;
        // An accepted change is activity; a refused observation stamps
        // nothing, and the rule recording above stays stamp-free with it.
        if changed {
            agent.last_active_at_unix = Some(now_unix);
            agent.last_io_unix = Some(now_unix);
        }
        drop(terminals);
        if changed || stopped {
            self.announce(stream);
        }
        changed
    }

    /// The screen was read and shows no dialog: what a hook said while one stood is believed
    /// now. Called ahead of that reading's own observation, so the screen still has its say.
    pub fn dialog_gone(&self, stream: u32, now_unix: i64) {
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return;
        };
        agent.dialog = false;
        let Some(mut held) = agent.held.take() else {
            return;
        };
        held.sequence = agent.belief.sequence.saturating_add(1);
        let before = agent.belief.state;
        let Ok(next) = agent.belief.clone().accept(&held) else {
            return;
        };
        agent.belief = next;
        self.note_turn(stream, agent, before, now_unix);
        agent.setup_gate = false;
        agent.last_active_at_unix = Some(now_unix);
        agent.last_io_unix = Some(now_unix);
        drop(terminals);
        self.announce(stream);
    }

    /// What an accepted belief change does to the terminal's stop: work ends it, as a hook's
    /// `user`, `tool` or `blocked` does; and for an agent no hook has told of a turn end in
    /// this generation, a turn read going from working to idle is one (never from
    /// `starting`: a session opening did nothing). Called under the terminals lock, which is
    /// taken before the stops one everywhere. Answers whether the stop changed.
    fn note_turn(
        &self,
        stream: u32,
        agent: &TerminalAgent,
        before: AgentRuntimeState,
        now_unix: i64,
    ) -> bool {
        use AgentRuntimeState as S;
        let after = agent.belief.state;
        // A dialog or a failure that starts is a new episode (`put_away` keys on it).
        if matches!(after, S::Blocked | S::Failed) && before != after {
            *self.episodes.lock().unwrap().entry(stream).or_insert(0) += 1;
        }
        let mut stops = self.stops.lock().unwrap();
        if after == S::Working && before != S::Working {
            return stops
                .get_mut(&stream)
                .is_some_and(|entry| entry.1.take().is_some());
        }
        // An agent's turn, not a shell's command: a shell's prompt coming back is no finish.
        let is_agent = matches!(agent.identity, AgentIdentity::Known { agent: true, .. });
        if is_agent
            && before == S::Working
            && matches!(after, S::Idle | S::Done)
            && !agent.turn_end_reported
        {
            let entry = stops.entry(stream).or_insert((0, None));
            *entry = (entry.0 + 1, Some((now_unix, agent.belief.generation)));
            return true;
        }
        false
    }

    /// Whether the terminal's current stop is one nobody has looked at yet.
    pub fn unseen_stop(&self, stream: u32) -> bool {
        self.stop_of(stream)
            .is_some_and(|stop| self.seen.lock().unwrap().get(&stream) != Some(&stop))
    }

    /// A person has looked at `stream`'s finish: its current stop, or only `stop` when one is
    /// named, so a look at an older finish never clears a newer one. Announces a change.
    pub fn mark_seen(&self, stream: u32, stop: Option<&str>) -> bool {
        let Some(current) = self.stop_of(stream) else {
            return false;
        };
        if stop.is_some_and(|s| s != current) {
            return false;
        }
        let changed = self.seen.lock().unwrap().insert(stream, current.clone()) != Some(current);
        if changed {
            self.announce(stream);
        }
        changed
    }

    /// A person is done with `stream`'s wait (Done on its Inbox item): where it stands now, or
    /// only at `stop` when one is named, so a click on an older turn never hides a newer one. The
    /// stop counts as seen too. Announces a change.
    pub fn put_away(&self, stream: u32, stop: Option<&str>) -> bool {
        let current = self.stop_of(stream);
        if stop.is_some() && stop != current.as_deref() {
            return false;
        }
        if let Some(now) = current.as_deref() {
            self.mark_seen(stream, Some(now));
        }
        let at = (current, self.episodes_of(stream));
        let changed = self.put_away.lock().unwrap().insert(stream, at.clone()) != Some(at);
        if changed {
            self.announce(stream);
        }
        changed
    }

    /// Whether `stream`'s wait is put away: a person did so where it still stands. Its next turn
    /// end (a new stop), a turn that starts (no stop), or a new dialog or failure ends it.
    pub fn is_put_away(&self, stream: u32) -> bool {
        let now = (self.stop_of(stream), self.episodes_of(stream));
        self.put_away.lock().unwrap().get(&stream) == Some(&now)
    }

    fn episodes_of(&self, stream: u32) -> u64 {
        self.episodes
            .lock()
            .unwrap()
            .get(&stream)
            .copied()
            .unwrap_or(0)
    }

    /// Whether `token` is the one this terminal's children carry, checked under one lock
    /// against the terminal's own generation: a write that asks who is calling has no
    /// generation of its own, and one read before a separate check goes stale whenever the
    /// foreground moves in between (the caller's own command starting is such a move).
    pub fn holds(&self, stream: u32, terminal: &TerminalId, token: &CapabilityToken) -> bool {
        let terminals = self.terminals.lock().unwrap();
        terminals.get(&stream).is_some_and(|agent| {
            agent
                .capability
                .admit(terminal, Some(token), agent.capability.generation)
                .is_ok()
        })
    }

    pub fn admit(
        &self,
        stream: u32,
        terminal: &TerminalId,
        token: Option<&CapabilityToken>,
        sampled: GenerationId,
    ) -> Result<(), ClaimRefusal> {
        let terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get(&stream) else {
            return Err(ClaimRefusal::WrongTerminal);
        };
        agent.capability.admit(terminal, token, sampled)
    }

    /// Record what a hook or plugin inside the terminal reports about the agent.
    ///
    /// The claim goes through the existing `admit()` check first: a report with
    /// the wrong token is a forgery and never becomes an observation. The wire
    /// clock is advisory only and is not even a parameter here, which is what
    /// makes "the wall time leaked into the sequence" inexpressible: the
    /// sequence is assigned from the same per-terminal counter the screen path
    /// uses, so a hook's huge nanos can never dwarf a later screen reading.
    /// Sampled under the current generation, because a hook cannot know the
    /// generation and anything older would be refused as stale anyway.
    ///
    /// Answers whether anything changed, or why the report was refused.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_hook(
        &self,
        stream: u32,
        terminal: &TerminalId,
        token: &CapabilityToken,
        state: AgentRuntimeState,
        visible_blocker: bool,
        visible_idle: bool,
        now_unix: i64,
    ) -> Result<bool, ClaimRefusal> {
        self.observe_hook_event(
            stream,
            terminal,
            token,
            state,
            visible_blocker,
            visible_idle,
            now_unix,
            None,
        )
    }

    /// [`Self::observe_hook`] for a report that carries a focus event: an admitted `done` is a
    /// new stop, and a `user`, `tool` or `blocked` one is work that ends the last stop. Set
    /// after the token check and before the state is announced, so the first row that shows
    /// the rest names its stop; a changed stop announces the row even when the state held.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_hook_event(
        &self,
        stream: u32,
        terminal: &TerminalId,
        token: &CapabilityToken,
        state: AgentRuntimeState,
        visible_blocker: bool,
        visible_idle: bool,
        now_unix: i64,
        event: Option<&str>,
    ) -> Result<bool, ClaimRefusal> {
        let mut terminals = self.terminals.lock().unwrap();
        let Some(agent) = terminals.get_mut(&stream) else {
            return Err(ClaimRefusal::WrongTerminal);
        };
        let generation = agent.belief.generation;
        agent.capability.admit(terminal, Some(token), generation)?;
        let stopped = match event {
            Some("done") => {
                agent.turn_end_reported = true;
                let mut stops = self.stops.lock().unwrap();
                let entry = stops.entry(stream).or_insert((0, None));
                *entry = (entry.0 + 1, Some((now_unix, generation)));
                true
            }
            Some("user" | "tool" | "blocked") => {
                if let Some(entry) = self.stops.lock().unwrap().get_mut(&stream) {
                    entry.1 = None;
                }
                false
            }
            _ => false,
        };
        let observation = qoop_domain::AgentObservation {
            agent_id: qoop_domain::AgentId::new(stream.to_string()),
            terminal_id: agent.capability.terminal.clone(),
            sampled_generation: generation,
            state,
            source: qoop_domain::ObservationSource::Hook,
            confidence: qoop_domain::Confidence::High,
            sequence: agent.belief.sequence.saturating_add(1),
            visible_blocker,
            visible_idle,
            visible_working: false,
            turn_line: false,
        };
        // A dialog the screen shows is no lag of the hook's: Claude Code draws a sub-agent's
        // permission dialog while its lead works on or ends its turn, and the lead's report
        // took the tab off `blocked` until the next output, which a waiting dialog never
        // makes. The report waits until the screen shows the dialog gone. Not for a startup
        // gate: it comes before the session, which the report shows is running.
        if agent.dialog
            && !agent.setup_gate
            && !matches!(
                state,
                AgentRuntimeState::Blocked | AgentRuntimeState::Failed
            )
        {
            agent.held = Some(observation);
            drop(terminals);
            if stopped {
                self.announce(stream);
            }
            return Ok(false);
        }
        // A `blocked` is the dialog's own, and the word held behind it still stands.
        if state != AgentRuntimeState::Blocked {
            agent.held = None;
        }
        let before = agent.belief.state;
        let before_blocker = agent.belief.visible_blocker;
        let before_gate = agent.setup_gate;
        let Ok(next) = agent.belief.clone().accept(&observation) else {
            drop(terminals);
            if stopped {
                self.announce(stream);
            }
            return Ok(false);
        };
        agent.belief = next;
        let stopped = self.note_turn(stream, agent, before, now_unix) || stopped;
        // A hook report comes from inside a live session, so the session
        // exists no matter what the screen last showed: accepting it clears
        // a startup gate a refused screen reading would otherwise hold
        // forever.
        agent.setup_gate = false;
        let changed = agent.belief.state != before
            || agent.belief.visible_blocker != before_blocker
            || before_gate;
        // An admitted report that changed something is activity; a refused
        // or outranked one stamps nothing.
        if changed {
            agent.last_active_at_unix = Some(now_unix);
            agent.last_io_unix = Some(now_unix);
        }
        drop(terminals);
        if changed || stopped {
            self.announce(stream);
        }
        Ok(changed)
    }

    /// Record one admitted focus event for a terminal.
    ///
    /// The caller admits first: only reports through the token check reach
    /// here, so a forged token cannot write the log. The kind is already
    /// validated against the closed set and the label already truncated;
    /// this only caps the per-terminal log. Admission is per-terminal, so
    /// an event can only ever shield its own tab: cross-terminal
    /// self-shielding is inexpressible here.
    ///
    /// An admitted event is also shield proof of life: an agent
    /// mid-delegation emits `tool` events while its belief still reads
    /// Idle, and the reaper must not mistake that wait for idleness.
    /// `at_unix` is daemon time at admission (see the call site), never
    /// the hook's advisory wire clock, so a skewed hook cannot stretch
    /// the shield.
    /// Keep a turn end's closing words for `stream`, masked; none forgets the last ones.
    pub fn set_said(&self, stream: u32, said: Option<&str>) {
        let mut all = self.said.lock().unwrap();
        // Cut before masking, as a label is: the hook sends at most 8002 characters (two
        // paragraphs of 4000 and the blank line between).
        let cut = said.map(|s| s.chars().take(8002).collect::<String>());
        match cut
            .as_deref()
            .map(qoop_parsed::redact)
            .filter(|s| !s.trim().is_empty())
        {
            Some(text) => {
                all.insert(stream, text);
            }
            None => {
                all.remove(&stream);
            }
        }
    }

    /// The closing words of `stream`'s last turn end: what it just did, and its question.
    pub fn said(&self, stream: u32) -> Option<(Option<String>, String)> {
        let all = self.said.lock().unwrap();
        let text = all.get(&stream)?;
        Some(match text.rsplit_once("\n\n") {
            Some((before, last)) => (Some(before.trim().to_string()), last.trim().to_string()),
            None => (None, text.trim().to_string()),
        })
    }

    pub fn push_focus_event(&self, stream: u32, event: crate::control::FocusEvent) {
        self.note_shield(stream, event.at_unix);
        // A harness message in the prompt's place (a task notification, pasted content, a
        // command's output) is not what the person asked: never a goal.
        if event.kind == "user" && !event.label.is_empty() && !harness_text(&event.label) {
            self.prompts
                .lock()
                .unwrap()
                .insert(stream, (event.label.clone(), event.at_unix));
        }
        let mut focus = self.focus.lock().unwrap();
        let log = focus.entry(stream).or_default();
        log.push_back(event);
        while log.len() > crate::control::MAX_FOCUS_EVENTS {
            log.pop_front();
        }
    }

    /// What a terminal's agent is doing right now, from its newest focus events: the
    /// newest non-empty tool or blocked label, `thinking` when a prompt is newer than any
    /// such label, and `None` once the turn ended or failed, or before anything was said.
    ///
    /// Labels, not the prompt: a `user` event reads as the word `thinking`, so what a
    /// person typed is not shown as activity. Its redacted head is kept apart (`prompts`)
    /// and becomes the goal of a task qoop opens at an edit, which is stored and listed with
    /// that terminal's row. Empty labels are skipped rather than
    /// taken, because a labelled permission request is followed by a label-less
    /// notification that says the same thing with less.
    pub fn activity(&self, stream: u32) -> Option<String> {
        let focus = self.focus.lock().unwrap();
        for event in focus.get(&stream)?.iter().rev() {
            match event.kind.as_str() {
                // A failure ends a turn as a finish does: what it said is `failure`'s, and only
                // while the agent still reads failed. A resumed one says nothing of it.
                "done" | "failed" => return None,
                "user" => return Some("thinking".to_string()),
                // A dialog's label is the daemon's, not a word for the sidebar.
                "tool" | "blocked"
                    if !event.label.is_empty() && !crate::asks::is_dialog(&event.label) =>
                {
                    return Some(event.label.clone());
                }
                _ => {}
            }
        }
        None
    }

    /// Why the terminal's agent failed, in words, when its newest focus event is the failure
    /// its hook reported; `None` once anything came after it, or when no hook said why.
    pub fn failure(&self, stream: u32) -> Option<String> {
        let focus = self.focus.lock().unwrap();
        focus
            .get(&stream)?
            .back()
            .filter(|e| e.kind == "failed" && !e.label.is_empty())
            .map(|e| e.label.clone())
    }

    /// Whether the terminal's newest focus event is a turn end that asked the owner: a `done`
    /// keeps its label only for such a turn. Before any event, what the daemon before said.
    pub fn asked_him(&self, stream: u32) -> bool {
        let focus = self.focus.lock().unwrap();
        match focus.get(&stream).and_then(|log| log.back()) {
            Some(e) => e.kind == "done" && !e.label.trim().is_empty(),
            None => self.asked_before.lock().unwrap().contains(&stream),
        }
    }

    /// The terminal's current stop, `<at>.<seq>`: the newest admitted turn end (or, for an agent
    /// no hook tells of one, its working to idle), while no work came after it. `None` before the first, after new work, after a daemon restart, and for a
    /// new process in the terminal (a new generation) until its own first.
    pub fn stop_of(&self, stream: u32) -> Option<String> {
        let generation = self
            .terminals
            .lock()
            .unwrap()
            .get(&stream)?
            .belief
            .generation;
        let stops = self.stops.lock().unwrap();
        let (seq, newest) = stops.get(&stream)?;
        newest
            .filter(|(_, g)| *g == generation)
            .map(|(at, _)| format!("{at}.{seq}"))
    }

    /// The newest prompt head this terminal's hook reported, and when, if any.
    pub fn last_prompt(&self, stream: u32) -> Option<(String, i64)> {
        self.prompts.lock().unwrap().get(&stream).cloned()
    }

    /// A terminal's focus events, oldest first.
    pub fn focus_events(&self, stream: u32) -> Vec<crate::control::FocusEvent> {
        self.focus
            .lock()
            .unwrap()
            .get(&stream)
            .map(|log| log.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// Whether a prompt head is an agent harness's own message: it opens with a tag whose name
/// is lower case with a dash or an underscore (`<task-notification>`, `<agent-message from=..>`,
/// `<pasted_content id=..>`, `<command-name>`). A request that only starts with `<`, such as
/// "`<Header>` overlaps the nav", is the person's and is kept.
fn harness_text(label: &str) -> bool {
    let Some(rest) = label.trim_start().strip_prefix('<') else {
        return false;
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_lowercase() || *c == '-' || *c == '_')
        .collect();
    let after = rest[name.len()..].chars().next();
    name.contains(['-', '_']) && matches!(after, Some('>' | ' '))
}

/// What an agent process was started with, as its manifest says a resume repeats it: read
/// from its argv and the environment it was started with.
fn launch_of_process(program: &str, pid: Pid, argv: &[String]) -> LaunchRead {
    // An empty argv is a process that could not be read (gone, or not ours), not one that
    // was started with nothing: what is held of it stays.
    if argv.is_empty() {
        return None;
    }
    Some(qoop_detect::launch_of(program, argv, |name| {
        qoop_pty::sys::env_of(pid, name)
    }))
}

/// Claude's flag that starts it in bypass, over any mode it would restore by itself.
pub(crate) const CLAUDE_SKIP: &str = "--dangerously-skip-permissions";
/// Claude's flag that only lets the person choose bypass.
pub(crate) const CLAUDE_ALLOW_SKIP: &str = "--allow-dangerously-skip-permissions";

/// What reading a process for its launch found: `None` when it could not be read, and
/// `Some(None)` when it was read and there is nothing a resume repeats.
type LaunchRead = Option<Option<qoop_detect::Launch>>;

/// What runs in a terminal whose foreground leader is `pid`, and what the agent in it was
/// launched with when one is (the leader, or a member of its group behind a wrapper).
fn identity_of(pid: Pid, generation: GenerationId) -> (AgentIdentity, LaunchRead) {
    // The leader of the foreground group first, since it is the process a person started
    // and the answer in every ordinary case.
    let leader = match qoop_pty::sys::program_of(pid) {
        None => return (AgentIdentity::None, None),
        Some(path) => match boundary_for(&path) {
            Some(boundary) => {
                return (
                    AgentIdentity::Unavailable {
                        boundary,
                        generation,
                    },
                    None,
                );
            }
            None => {
                // The name a person would say, not the executable that happens to be
                // running it. An agent installed as a node package runs as `node
                // /path/cli.js`, and an index that says `node` has told nobody anything.
                // `qoop_domain::program` decides; the argv is only fetched here.
                let argv = qoop_pty::sys::argv_of(pid);
                let program = qoop_domain::program::identify(&path, &argv);
                let launch = program
                    .agent
                    .then(|| launch_of_process(&program.name, pid, &argv))
                    .flatten();
                (program, launch)
            }
        },
    };
    let (leader, leader_launch) = leader;
    // An agent started through a wrapper is not the leader: the wrapper is. Both are in the
    // foreground group, because starting one job puts the whole job in one group, so the
    // agent is in there somewhere. Measured on a real machine: opencode launched through a
    // shell script that tunnels it read as `opencode-vpn`, which is not an agent by any
    // table, and the agents panel left the terminal out of the list entirely.
    //
    // Only a known agent is promoted. Everything else the group happens to contain, the
    // `rg` an agent is running this second included, is not an answer to "what is in this
    // terminal", and a rule that took the deepest child would report exactly that.
    if !leader.agent {
        let members = qoop_pty::sys::group_members(qoop_pty::Pgid(pid.0));
        if let Some(found) = members
            .into_iter()
            .filter(|member| member.0 != pid.0)
            .filter_map(|member| {
                let path = qoop_pty::sys::program_of(member)?;
                if boundary_for(&path).is_some() {
                    return None;
                }
                let argv = qoop_pty::sys::argv_of(member);
                let program = qoop_domain::program::identify(&path, &argv);
                program.agent.then(|| {
                    let launch = launch_of_process(&program.name, member, &argv);
                    (program, launch)
                })
            })
            .next()
        {
            let (found, launch) = found;
            return (
                AgentIdentity::Known {
                    program: found.name,
                    generation,
                    agent: true,
                },
                launch,
            );
        }
    }
    (
        AgentIdentity::Known {
            program: leader.name,
            generation,
            agent: leader.agent,
        },
        leader_launch,
    )
}

/// The token a terminal's child is launched with.
///
/// 256 random bits (ADR-015), so that no other terminal's child can guess it. Without the
/// system's randomness the clock still tells two terminals apart, and the terminal opens.
pub fn mint_token(stream: u32) -> CapabilityToken {
    let random =
        || Ok::<_, std::io::Error>(crate::paths::random_hex()? + &crate::paths::random_hex()?);
    let nonce = random().unwrap_or_else(|_| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| format!("{:x}", d.as_nanos()))
            .unwrap_or_default()
    });
    CapabilityToken::new(format!("qoop-{stream}-{nonce}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed wall clock for activity stamps: tests pin behavior, never time.
    const NOW: i64 = 1_750_000_000;
    /// A second reading of the same clock: a stamp that must not move stays put.
    const LATER: i64 = 1_750_000_100;

    fn registry() -> AgentRegistry {
        AgentRegistry::new().expect("registry")
    }

    /// Keys a person presses count; what a terminal sends by itself does not.
    #[test]
    fn a_person_key_is_one_they_pressed() {
        for key in [
            &b"a"[..],
            b"\r",
            b"\x7f",
            b"\x1b",
            b"\x1b[27u",
            b"\x1b[A",
            b"\x1b[1;5C",
            b"\x1b[3~",
            b"\x1bOP",
            b"\x1bb",
            b"\x1b[97;1:1u",
            b"ab\x1b[D",
            b"\x1b[Ahello",
            b"\x1b[I\x1b[A",
        ] {
            assert!(person_key(key), "{key:?}");
        }
        for not in [
            &b""[..],
            b"\x1b[97;1:3u",
            b"\x1b[<0;10;5M",
            b"\x1b[M !!",
            b"\x1b[I",
            b"\x1b[O",
            b"\x1b[?62;22c",
            b"\x1b[12;40R",
            b"\x1b]11;rgb:0000/0000/0000\x1b\\",
            b"\x1b[>1;10;0c",
            b"\x1b[?0u",
            b"\x1b[?2004;1$y",
            b"\x1b[?997;1n",
            b"\x1b[8;40;120t",
            b"\x1bP1$r0m\x1b\\",
            b"\x1b[I\x1b[<0;3;4M",
        ] {
            assert!(!person_key(not), "{not:?}");
        }
    }

    /// Only an unsent draft (keys after the last line, a paste, an Esc) holds a tab, three
    /// minutes after the last key. A line a person sent holds nothing, and keys in another
    /// tab hold this one not at all.
    #[test]
    fn only_a_draft_holds_a_tab() {
        let r = registry();
        assert_eq!(r.person_until(4, NOW), None);
        r.note_person(4, b"\x1b[<0;1;1M", false, "computer", NOW);
        assert_eq!(r.person_until(4, NOW), None, "a mouse report is nobody");
        r.note_person(4, b"go on\r", false, "computer", NOW);
        assert_eq!(
            r.person_until(4, NOW + 1),
            None,
            "a sent line holds nothing"
        );
        r.note_person(4, b"\x1b", false, "computer", NOW + 200);
        assert_eq!(
            r.person_until(4, NOW + 210),
            Some(NOW + 200 + PERSON_DRAFT_SECS)
        );
        assert_eq!(r.person_until(5, NOW + 210), None, "another tab is free");
        r.note_person(4, b"ok\r", false, "computer", NOW + 230);
        assert_eq!(
            r.person_until(4, NOW + 231),
            None,
            "the line ended the draft"
        );
        r.note_person(4, b"and th", false, "computer", NOW + 230);
        assert_eq!(
            r.person_until(4, NOW + 231),
            Some(NOW + 230 + PERSON_DRAFT_SECS),
            "a new draft in the second of a line is a draft"
        );
        r.note_person(4, b"\x1b[13u\x1b[97u", false, "computer", NOW + 240);
        assert_eq!(
            r.person_until(4, NOW + 241),
            Some(NOW + 240 + PERSON_DRAFT_SECS),
            "a key after a kitty Enter is a new draft"
        );
        r.note_person(4, b"half a sente", true, "computer", NOW + 300);
        assert_eq!(
            r.person_until(4, NOW + 301),
            Some(NOW + 300 + PERSON_DRAFT_SECS),
            "a paste is a draft"
        );
        r.forget(4);
        assert_eq!(r.person_until(4, NOW + 301), None);
    }

    /// Every way a terminal reports a plain Enter sends the line; Shift+Enter and Ctrl+Enter
    /// are a new line inside a draft; a key release is neither an Enter nor a key.
    #[test]
    fn a_kitty_enter_sends_but_a_modified_one_keeps_the_draft() {
        let after = |bytes: &[u8]| {
            let r = registry();
            r.note_person(4, b"x", false, "computer", NOW);
            r.note_person(4, bytes, false, "computer", NOW + 1);
            r.person_until(4, NOW + 2)
        };
        let draft = Some(NOW + 1 + PERSON_DRAFT_SECS);
        for enter in [
            &b"\r"[..],
            b"\x1b[13u",
            b"\x1b[13;1u",
            b"\x1b[13;1:1u",
            b"\x1b[13;65u",
            b"\x1b[13;129u",
            b"\x1b[57414u",
        ] {
            assert_eq!(after(enter), None, "{enter:?} sends");
        }
        for newline in [&b"\x1b[13;2u"[..], b"\x1b[13;5u", b"\x1b[13;2:1u"] {
            assert_eq!(
                after(newline),
                draft,
                "{newline:?} is a new line, not a send"
            );
        }
        // A key release is no key: it never starts a draft after a send ...
        assert_eq!(
            after(b"\x1b[13u\x1b[107;1:3u"),
            None,
            "a release after Enter"
        );
        // ... and a release of Enter does not end a draft typed after it.
        assert_eq!(
            after(b"\x1b[13u\x1b[97u\x1b[13;1:3u"),
            draft,
            "an Enter release after a new key"
        );
    }

    /// An answer to a dialog says who typed and leaves the draft as it was: it neither makes
    /// a draft nor ends one a person typed before the dialog came up.
    #[test]
    fn an_answer_to_a_dialog_leaves_the_draft_alone() {
        let r = registry();
        r.note_answer(4, "computer", NOW);
        assert_eq!(r.person_until(4, NOW + 1), None, "no draft made");
        assert_eq!(r.typed_by(4).map(|t| t.at), Some(NOW), "but it typed");
        r.note_person(4, b"half", false, "computer", NOW + 10);
        r.note_answer(4, "computer", NOW + 20);
        assert_eq!(
            r.person_until(4, NOW + 21),
            Some(NOW + 20 + PERSON_DRAFT_SECS),
            "a draft stays, its clock moved by the answer"
        );
    }

    /// What one registry exports another adopts, through the file between them: the same
    /// generation and belief, no startup grace, and the token the child still holds is
    /// the one that admits a report.
    #[test]
    fn a_carried_agent_is_the_same_agent_in_the_registry_that_takes_it() {
        let old = registry();
        let token = mint_token(7);
        old.register(7, TerminalId::new("7"), token.clone());
        old.note_foreground(7, Some(Pid(std::process::id() as i32)), NOW);
        old.observe_hook(
            7,
            &TerminalId::new("7"),
            &token,
            AgentRuntimeState::Working,
            false,
            false,
            NOW,
        )
        .expect("admitted");
        let carry = old.export(7).expect("a record");
        let wire = serde_json::to_string(&carry).expect("serialises");
        let carry: AgentCarry = serde_json::from_str(&wire).expect("reads back");

        let new = registry();
        new.register(7, TerminalId::new("7"), token.clone());
        new.adopt(7, carry);
        let (before, after) = (old.agent(7).unwrap(), new.agent(7).unwrap());
        assert_eq!(after.belief, before.belief);
        assert_eq!(after.capability.generation, before.capability.generation);
        assert_eq!(after.identity, before.identity);
        assert_eq!(after.leader, before.leader);
        assert!(after.born.is_none(), "no startup grace for an old agent");
        new.observe_hook(
            7,
            &TerminalId::new("7"),
            &token,
            AgentRuntimeState::Idle,
            false,
            true,
            LATER,
        )
        .expect("the old token is admitted");
        assert_eq!(new.agent(7).unwrap().belief.state, AgentRuntimeState::Idle);
        // The same leader is not a new process: no generation was minted for it.
        new.note_foreground(7, before.leader, LATER);
        assert_eq!(
            new.agent(7).unwrap().capability.generation,
            before.capability.generation
        );
    }

    /// What an agent was launched with travels with it, survives a sleep (`forget` runs for a
    /// tab that sleeps), and goes only when the tab closes for good. A record from a daemon
    /// that predates it reads as none.
    #[test]
    fn a_launch_travels_with_the_agent_and_outlives_a_forget() {
        let launch = qoop_detect::Launch {
            program: "claude".into(),
            flags: vec!["--dangerously-skip-permissions".into()],
            env: vec![("CLAUDE_CONFIG_DIR".into(), "/acct".into())],
        };
        let old = registry();
        old.register(7, TerminalId::new("7"), mint_token(7));
        let mut carry = old.export(7).expect("a record");
        assert_eq!(carry.launch, None);
        let mut wire = serde_json::to_value(&carry).expect("serialises");
        wire.as_object_mut().unwrap().remove("launch");
        let older: AgentCarry = serde_json::from_value(wire).expect("a record without it");
        assert_eq!(older.launch, None);

        carry.launch = Some(launch.clone());
        let wire = serde_json::to_string(&carry).expect("serialises");
        let carry: AgentCarry = serde_json::from_str(&wire).expect("reads back");
        let new = registry();
        new.register(7, TerminalId::new("7"), mint_token(7));
        new.adopt(7, carry);
        assert_eq!(new.launch_of(7), Some(launch.clone()));
        assert_eq!(new.export(7).unwrap().launch, Some(launch.clone()));

        new.forget(7);
        assert_eq!(new.launch_of(7), Some(launch), "a sleeping tab keeps it");
        // Every path that closes a tab for good, a sleeping one too, drops the park.
        new.drop_parked(7);
        assert_eq!(new.launch_of(7), None);
    }

    /// A look again at the same leader that reads a plain program takes nothing, and leaves the
    /// exec for the process watch to report: on Linux the relook used to mark the new program
    /// seen first, and a `sleep` a shell forked stayed `dash` on the row for good.
    #[test]
    fn an_exec_a_relook_did_not_take_is_still_reported() {
        let dir = tempfile::tempdir().expect("dir");
        let wrapper = dir.path().join("wrapper");
        qoop_testkit::write_program(&wrapper, "#!/bin/sh\nread -r go\nexec sleep 30\n");
        let mut child = std::process::Command::new(&wrapper)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn");
        let leader = Pid(child.id() as i32);
        let program = |r: &AgentRegistry| match r.agent(1).map(|a| a.identity) {
            Some(AgentIdentity::Known { program, .. }) => program,
            other => format!("{other:?}"),
        };
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while program(&r) != "wrapper" && std::time::Instant::now() < deadline {
            r.note_foreground(1, Some(leader), NOW);
            r.apply_events(NOW);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(program(&r), "wrapper");
        // It execs into `sleep`, and a relook (a hook's report, a settle) reads it first.
        use std::io::Write as _;
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"go\n")
            .expect("go");
        while qoop_pty::sys::argv_of(leader).first().map(String::as_str) != Some("sleep")
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            r.look(1, Some(leader), false, NOW),
            None,
            "sleep is no agent"
        );
        while program(&r) != "sleep" && std::time::Instant::now() < deadline {
            r.apply_events(NOW);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(program(&r), "sleep", "the exec was never reported");
    }

    /// An agent found after its command printed its last line is still the command's: the
    /// look that finds it marks the command, so a kill in the quiet that follows is told from
    /// a quit. On Linux the agent is found on a probe tick, often after its one line was read.
    #[test]
    fn an_agent_found_after_the_commands_last_output_makes_it_an_agents_command() {
        use qoop_terminal::ShellMark::{Finished, Started};
        let dir = tempfile::tempdir().expect("dir");
        let claude = dir.path().join("claude");
        // Waits on its input with no child of its own, so the kill below leaves nothing behind.
        qoop_testkit::write_program(&claude, "#!/bin/sh\nread -r line\n");
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        r.note_shell(1, Started, NOW);
        // Its output came while the shell still led: nothing to mark yet.
        assert!(r.note_command_output(1), "nothing found yet");
        let mut child = std::process::Command::new(&claude)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn");
        let leader = Pid(child.id() as i32);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let is_agent = |r: &AgentRegistry| {
            r.agent(1)
                .is_some_and(|a| matches!(a.identity, AgentIdentity::Known { agent: true, .. }))
        };
        // Looked at until the exec is seen, as the probe ticks do, and no output in between.
        while !is_agent(&r) && std::time::Instant::now() < deadline {
            r.note_foreground(1, Some(leader), NOW);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(is_agent(&r), "the stand in was never read as an agent");
        r.note_shell(1, Finished(Some(143)), NOW + 1);
        assert!(r.command(1).expect("the ended command").agent);
    }

    /// What a handover says of the running command: an agent that came up after the command
    /// started is its agent, a stale agent identity beside a plain command is not, and the
    /// adopted side keeps exactly what was exported. A person's last typing crosses too.
    #[test]
    fn a_running_command_and_its_agent_flag_cross_a_handover_as_the_old_side_decided() {
        let claude = |generation| AgentIdentity::Known {
            program: "claude".into(),
            generation,
            agent: true,
        };
        let set = |r: &AgentRegistry, identity| {
            r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = identity;
        };
        let old = registry();
        old.register(1, TerminalId::new("1"), mint_token(1));
        assert_eq!(old.export_command(1), None, "no command runs");

        // An agent from before stays beside a plain command (`make`): not its agent.
        set(&old, claude(GenerationId::FIRST));
        old.note_shell(1, qoop_terminal::ShellMark::Started, 0);
        assert!(!old.export_command(1).unwrap().agent);

        // A command that starts the agent: the agent is newer than the command's start.
        let running = registry();
        running.register(1, TerminalId::new("1"), mint_token(1));
        running.note_shell(1, qoop_terminal::ShellMark::Started, 0);
        set(&running, claude(GenerationId::FIRST));
        let carried = running.export_command(1).unwrap();
        assert!(carried.agent, "a running agent exports true");

        let new = registry();
        new.register(1, TerminalId::new("1"), mint_token(1));
        set(&new, claude(GenerationId::FIRST));
        new.adopt_command(1, carried);
        new.note_shell(1, qoop_terminal::ShellMark::Finished(Some(143)), 100);
        let row = new
            .command(1)
            .expect("the end of a command it never saw start");
        assert!(row.agent && row.exit == Some(143));

        // The stale case adopted: the flag stays false, and the end says so.
        let plain = registry();
        plain.register(1, TerminalId::new("1"), mint_token(1));
        set(&plain, claude(GenerationId::FIRST));
        plain.adopt_command(1, old.export_command(1).unwrap());
        plain.note_shell(1, qoop_terminal::ShellMark::Finished(Some(1)), 100);
        assert!(!plain.command(1).unwrap().agent);

        // Typing: kept as an age, and written back as the same moment.
        old.note_typed(1, b"a", 1_000);
        let ago = old.typed_ago(1, 1_030);
        assert_eq!(ago, Some(30));
        new.adopt_typed(1, 30, 2_000);
        assert_eq!(new.typed_ago(1, 2_010), Some(40));
    }

    /// A reading that failed leaves what is held, unless it was another program's; a reading
    /// that found nothing to repeat clears it; a shell says nothing about the agent.
    #[test]
    fn a_failed_reading_keeps_the_launch_that_is_held() {
        let held = || qoop_detect::Launch {
            program: "claude".into(),
            flags: vec!["--dangerously-skip-permissions".into()],
            env: vec![],
        };
        let known = |program: &str, agent: bool| AgentIdentity::Known {
            program: program.into(),
            generation: GenerationId::FIRST,
            agent,
        };
        let r = registry();
        r.note_launch(1, &known("claude", true), Some(Some(held())));
        r.note_launch(1, &known("claude", true), None);
        assert_eq!(r.launch_of(1), Some(held()), "an unreadable process");
        r.note_launch(1, &known("zsh", false), Some(None));
        assert_eq!(r.launch_of(1), Some(held()), "a shell is not the agent");
        r.note_launch(1, &known("codex", true), None);
        assert_eq!(r.launch_of(1), None, "another program's launch goes");
        r.note_launch(1, &known("claude", true), Some(Some(held())));
        // Woken with the allow flag in its place, it may still be put back in bypass.
        let flagged = |flag: &str| qoop_detect::Launch {
            flags: vec![flag.into()],
            ..held()
        };
        let (skip, allow) = (
            flagged("--dangerously-skip-permissions"),
            flagged("--allow-dangerously-skip-permissions"),
        );
        r.note_launch(1, &known("claude", true), Some(Some(skip.clone())));
        r.note_launch(1, &known("claude", true), Some(Some(allow.clone())));
        let both = [allow.flags.clone(), skip.flags].concat();
        assert_eq!(r.launch_of(1).map(|l| l.flags), Some(both));
        r.note_launch(2, &known("claude", true), Some(Some(allow.clone())));
        assert_eq!(r.launch_of(2), Some(allow), "a skip flag was made up");
        r.note_launch(1, &known("claude", true), Some(None));
        assert_eq!(r.launch_of(1), None, "read, and nothing to repeat");
    }

    /// An agent adopted from a daemon that predates the launch is read once on adoption, so a
    /// later kill still resumes it with its flag and account folder.
    #[test]
    fn an_adopted_agent_without_a_carried_launch_is_read_once() {
        let held = tempfile::tempdir().expect("a folder");
        // Compiled, not a shell script: another process cannot read the environment of one
        // running a system binary (`/bin/sh`).
        let source = held.path().join("agent.rs");
        std::fs::write(
            &source,
            "fn main() { std::thread::sleep(std::time::Duration::from_secs(30)); }\n",
        )
        .expect("source");
        let script = held.path().join("claude");
        let built = std::process::Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&script)
            .output()
            .expect("run rustc");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let mut child = std::process::Command::new(&script)
            .arg("--dangerously-skip-permissions")
            .env("CLAUDE_CONFIG_DIR", held.path())
            .spawn()
            .expect("a stand-in agent");
        let pid = Pid(child.id() as i32);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !qoop_pty::sys::argv_of(pid)
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let old = registry();
        old.register(9, TerminalId::new("9"), mint_token(9));
        let mut carry = old.export(9).expect("a record");
        carry.identity = AgentIdentity::Known {
            program: "claude".into(),
            generation: GenerationId::FIRST,
            agent: true,
        };
        carry.leader = Some(pid.0);
        assert_eq!(carry.launch, None);
        let new = registry();
        new.register(9, TerminalId::new("9"), mint_token(9));
        new.adopt(9, carry.clone());
        let read = new.launch_of(9);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            read,
            Some(qoop_detect::Launch {
                program: "claude".into(),
                flags: vec!["--dangerously-skip-permissions".into()],
                env: vec![(
                    "CLAUDE_CONFIG_DIR".into(),
                    held.path().display().to_string()
                )],
            })
        );

        // A leader that cannot be read leaves nothing, and an adoption of a shell reads none.
        let gone = registry();
        gone.register(9, TerminalId::new("9"), mint_token(9));
        carry.leader = Some(i32::MAX);
        gone.adopt(9, carry);
        assert_eq!(gone.launch_of(9), None);
    }

    /// A stranger's program sharing an agent's name is read by the generic rules: the
    /// carried bit, not the name, picks the manifest.
    #[test]
    fn a_program_that_is_not_an_agent_is_read_by_the_generic_rules() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let set = |program: &str, agent: bool| {
            r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = AgentIdentity::Known {
                program: program.into(),
                generation: GenerationId::FIRST,
                agent,
            };
        };
        set("pi", false);
        assert_eq!(r.rules_name_of(1).as_deref(), Some("generic"));
        set("pi", true);
        assert_eq!(r.rules_name_of(1).as_deref(), Some("pi"));
        r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = AgentIdentity::None;
        assert_eq!(r.rules_name_of(1), None);
    }

    #[test]
    fn a_wrapper_is_reported_as_unavailable_and_not_by_name() {
        assert!(boundary_for("/usr/local/bin/docker").is_some());
        assert!(boundary_for("/opt/homebrew/bin/nsenter").is_some());
        assert!(boundary_for("/usr/bin/claude").is_none());
    }

    /// Measured on a real Claude Code start: the idle fallback read a half drawn trust
    /// dialog as idle, and a task typed at the "idle" agent chose the dialog's default,
    /// which exits. A foreground change opens the grace; the first generation does not.
    #[test]
    fn a_foreground_change_opens_the_startup_grace() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let now = std::time::Instant::now();
        assert_eq!(r.agent(1).expect("agent").grace_ends(now), None);

        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        let agent = r.agent(1).expect("agent");
        let ends = agent
            .grace_ends(std::time::Instant::now())
            .expect("inside the grace");
        assert!(ends <= std::time::Instant::now() + STARTUP_GRACE);
        assert_eq!(agent.grace_ends(ends), None, "over at its end");
    }

    #[test]
    fn a_new_foreground_process_mints_a_new_generation_and_clears_the_belief() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let before = r.agent(1).expect("agent");
        assert_eq!(before.capability.generation, GenerationId::FIRST);

        let me = Pid(std::process::id() as i32);
        let generation = r.note_foreground(1, Some(me), NOW).expect("a change");
        assert!(generation > before.capability.generation);
        let after = r.agent(1).expect("agent");
        assert_eq!(after.belief.state, AgentRuntimeState::Unknown);
        assert_eq!(after.belief.generation, generation);
        assert!(matches!(after.identity, AgentIdentity::Known { .. }));

        // The same leader again is not a change, and must not mint a generation: a
        // generation per read would reject every observation ever sampled.
        assert_eq!(r.note_foreground(1, Some(me), NOW), None);
    }

    /// An agent found before its command line could be read is read once more, so a resume
    /// has its flags. An empty name and no arguments read the same as a process in the
    /// middle of its exec.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_line_that_could_not_be_read_is_read_again() {
        use std::os::unix::process::CommandExt as _;
        let dir = tempfile::tempdir().expect("dir");
        let claude = dir.path().join("claude");
        let copied = std::process::Command::new("cp")
            .args(["/bin/sh".as_ref(), claude.as_os_str()])
            .status()
            .expect("cp");
        assert!(copied.success());
        let mut child = std::process::Command::new(&claude)
            .arg0("")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn");
        let leader = Pid(child.id() as i32);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        // A spawn can return before the exec has put the new program in place, and `/proc` then
        // still shows this test binary.
        while !qoop_pty::sys::program_of(leader).is_some_and(|path| path.ends_with("/claude"))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        r.note_foreground(1, Some(leader), NOW).expect("a change");
        assert!(runs_agent(&r.agent(1).expect("agent").identity));
        assert_eq!(r.launch_of(1), None);
        assert!(r.relook_due(1).is_some(), "nothing would look again");
        use std::io::Write as _;
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(
            stdin,
            "exec '{}' -c 'read -r end' --dangerously-skip-permissions",
            claude.display()
        )
        .expect("exec");
        while qoop_pty::sys::argv_of(leader).is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        while r.launch_of(1).is_none() && std::time::Instant::now() < deadline {
            r.note_foreground(1, Some(leader), NOW);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        let flags = r.launch_of(1).map(|l| l.flags);
        assert_eq!(flags, Some(vec![CLAUDE_SKIP.to_string()]));
        assert_eq!(r.relook_due(1), None, "read once more, not on and on");
    }

    /// A leader that is not an agent is looked into once per `RELOOK`, not on every read:
    /// the read loop asks on every chunk of output.
    #[test]
    fn a_leader_that_is_not_an_agent_is_looked_into_at_most_once_a_relook() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        assert_eq!(r.agent(1).expect("agent").relooked, None);

        assert_eq!(r.note_foreground(1, Some(me), NOW), None);
        let first = r.agent(1).expect("agent").relooked.expect("looked into");
        for _ in 0..100 {
            assert_eq!(r.note_foreground(1, Some(me), NOW), None);
        }
        assert_eq!(r.agent(1).expect("agent").relooked, Some(first));
        // Held back, not dropped: the read loop is told when to ask again.
        assert_eq!(r.relook_due(1), Some(first + RELOOK));
        // A process event's look is never held back: it is the one that finds the agent a
        // wrapper just forked.
        assert_eq!(r.look(1, Some(me), false, NOW), None);
        assert!(r.agent(1).expect("agent").relooked > Some(first));
        assert_eq!(r.relook_due(1), None, "a look pays what was owed");
    }

    /// A debt for a leader that stopped being provisional some other way is dropped by the
    /// next look, not carried: the read loop would otherwise re-arm an expired timer.
    #[test]
    fn a_debt_for_a_settled_leader_is_dropped() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        r.note_foreground(1, Some(me), NOW);
        r.note_foreground(1, Some(me), NOW);
        assert!(r.relook_due(1).is_some());
        // Settled into an agent by another path.
        r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = AgentIdentity::Known {
            program: "claude".into(),
            generation: GenerationId::FIRST,
            agent: true,
        };
        assert_eq!(r.note_foreground(1, Some(me), NOW), None);
        assert_eq!(r.relook_due(1), None);
    }

    /// Explain: the screen's last rule rides the terminal even when the reading
    /// is outranked, and dies with the generation it described. An explanation
    /// that only showed accepted readings could never say why a state stuck.
    #[test]
    fn the_screen_rule_is_recorded_even_when_outranked_and_cleared_on_a_new_generation() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        // A hook holds Blocked; a screen Working with no blocker is refused...
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Blocked,
            true,
            false,
            NOW,
        )
        .expect("applies");
        assert!(!r.observe_screen(
            1,
            "claude",
            &screen_verdict(AgentRuntimeState::Working, false),
            NOW
        ));
        // ...but the explanation still says what the screen claimed.
        let seen = r.agent(1).expect("agent");
        assert_eq!(seen.belief.state, AgentRuntimeState::Blocked);
        assert_eq!(seen.screen_rule.as_deref(), Some("test"));
        assert_eq!(seen.screen_manifest.as_deref(), Some("claude"));
        // A new foreground generation voids the old screen's reading with the
        // old belief: the rule described a process that is no longer there.
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        let after = r.agent(1).expect("agent");
        assert_eq!(after.screen_rule, None);
        assert_eq!(after.screen_manifest, None);
    }

    /// The count of background agents the screen shows rides to the reaper's snapshot, and a
    /// new foreground generation voids it: it counted agents inside a process that is gone.
    #[test]
    fn running_background_agents_reach_the_snapshot_and_a_new_generation_voids_them() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        assert_eq!(r.reap_snapshot(1).expect("snapshot").background_agents, 0);
        r.note_background(1, 2, 0, 0);
        assert_eq!(r.reap_snapshot(1).expect("snapshot").background_agents, 2);
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        assert_eq!(r.reap_snapshot(1).expect("snapshot").background_agents, 0);
    }

    /// The sleep guard reads the same sub-agent count as the status: a workflow the hook
    /// started counts though the screen lists no running row for it (status-flow#1).
    #[test]
    fn a_hooked_subagent_reaches_the_snapshot_with_no_screen_row() {
        use crate::control::SubagentChange::Started;
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = AgentIdentity::Known {
            program: "claude".into(),
            generation: GenerationId::FIRST,
            agent: true,
        };
        r.note_subagents(1, Started("w1".into()));
        r.note_background(1, 0, 0, 0);
        assert_eq!(r.reap_snapshot(1).expect("snapshot").background_agents, 1);
    }

    /// Background work the footer shows is told to the index when the total moves and not
    /// on a repeat, changes no state (`idle` stays `idle` for whoever waits on it), and is
    /// void with the generation it was read from.
    #[test]
    fn background_work_is_announced_on_change_only_and_voided_by_a_new_generation() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let mut rx = r.subscribe();
        let state = || r.agent(1).expect("agent").belief.state;
        let before = state();

        r.note_background(1, 0, 0, 0);
        assert!(rx.try_recv().is_err(), "nothing moved");
        r.note_background(1, 1, 0, 2);
        rx.try_recv().expect("the index is told about the work");
        assert_eq!(r.background_of(1), (3, 1));
        r.note_background(1, 1, 0, 2);
        assert!(rx.try_recv().is_err(), "a repeat is not news");
        assert_eq!(state(), before, "the state is left alone");

        r.note_background(1, 0, 0, 0);
        rx.try_recv().expect("the work ended");
        r.note_background(1, 0, 0, 1);
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        assert_eq!(
            r.background_of(1),
            (0, 0),
            "counted inside a process now gone"
        );
    }

    /// A leader that was in the foreground, went to a shell and came back (ctrl+z, `fg`) keeps
    /// the time it was first seen, though every change of foreground is a new generation; the
    /// time of one never seen is `None`, and the list is capped.
    #[test]
    fn a_leader_that_comes_back_keeps_the_time_it_was_first_seen() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let seen = |r: &AgentRegistry| r.agent(1).expect("agent").leader_seen_ms();
        let go = |pid: i32, at: i64| {
            let mut terminals = r.terminals.lock().unwrap();
            let agent = terminals.get_mut(&1).unwrap();
            agent.advance();
            agent.leader = Some(Pid(pid));
            agent.note_leader(Pid(pid), at);
        };
        assert_eq!(seen(&r), None, "no leader yet");
        go(100, 1_000);
        assert_eq!(seen(&r), Some(1_000_000));
        go(200, 2_000);
        go(100, 3_000);
        assert_eq!(
            seen(&r),
            Some(1_000_000),
            "the agent started when it first did"
        );
        assert_eq!(r.agent(1).unwrap().seen.len(), 2, "one entry per leader");
        for pid in 300..320 {
            go(pid, 4_000);
        }
        assert!(r.agent(1).unwrap().seen.len() <= SEEN_LEADERS);
        r.terminals.lock().unwrap().get_mut(&1).unwrap().leader = Some(Pid(7));
        assert_eq!(seen(&r), None, "a leader this daemon did not see come");
    }

    /// Three turns that drafted cards ended on a question the agent had put to its own
    /// sub-agents, each still running: none waits on the owner.
    /// The same words with no sub-agent at work do.
    #[test]
    fn a_turn_ending_while_its_sub_agents_run_asks_him_nothing() {
        use crate::control::SubagentChange::{Ended, Started};
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = AgentIdentity::Known {
            program: "claude".into(),
            generation: GenerationId::FIRST,
            agent: true,
        };
        let turns = [
            (
                "W692",
                "a0000000000000001",
                "Did who may close a task change? A worker on its own ... do the board, doctor, phone and `report.py` that read it break?",
            ),
            (
                "W702",
                "a0000000000000002",
                "1. **The root cause of the rise in wakes:** Is the rise real ... can it create the `play` file and run any code?",
            ),
            (
                "W705",
                "a0000000000000003",
                "Two sub-agents are checking the root fix. I asked one to look at ... . Does this undo the \"run the stuck work\" aim of `abc1234`?",
            ),
        ];
        for (card, sub, label) in turns {
            r.note_subagents(1, Started(sub.into()));
            let running = r.hooked_subagents_of(1);
            assert_eq!(running, 1, "{card}: its sub-agent runs");
            assert!(
                !crate::asks::turn_asks_him(Some(label), None, running),
                "{card}: a question to its own sub-agent is not his"
            );
            r.note_subagents(1, Ended(sub.into()));
            let running = r.hooked_subagents_of(1);
            assert!(
                crate::asks::turn_asks_him(Some(label), None, running),
                "{card}: the same question with nothing of its own at work is his"
            );
        }
        // A shell left running (a dev server) never keeps a question from him, nor does a
        // screen that listed a background agent earlier in the turn once the turn's own list
        // says none runs.
        r.note_background(1, 1, 0, 1);
        assert_eq!(
            r.background_of(1),
            (2, 1),
            "the row still shows what the screen listed"
        );
        let running = r.hooked_subagents_of(1);
        assert_eq!(running, 0);
        assert!(crate::asks::turn_asks_him(
            Some("Merge it now?"),
            None,
            running
        ));
    }

    /// Sub-agents a hook names are counted by id beside the agent, with what its screen lists
    /// as the floor: a start and its end cancel, the agent's own full list replaces the set,
    /// a shell's late hook counts nothing, and a new generation voids them. The state is
    /// never touched, and only a moved count is news.
    #[test]
    fn sub_agents_a_hook_names_are_counted_beside_the_agent() {
        use crate::control::SubagentChange::{Ended, Running, Started};
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let mut rx = r.subscribe();
        let state = || r.agent(1).expect("agent").belief.state;
        let before = state();

        // Not an agent yet: a late hook of a process that is gone counts nothing.
        r.note_subagents(1, Started("old".into()));
        assert_eq!(r.background_of(1), (0, 0));
        r.terminals.lock().unwrap().get_mut(&1).unwrap().identity = AgentIdentity::Known {
            program: "claude".into(),
            generation: GenerationId::FIRST,
            agent: true,
        };

        r.note_subagents(1, Started("a".into()));
        rx.try_recv().expect("the index is told");
        r.note_subagents(1, Started("b".into()));
        r.note_subagents(1, Started("b".into()));
        assert_eq!(r.background_of(1).1, 2, "an id counts once");
        r.note_subagents(1, Ended("a".into()));
        r.note_subagents(1, Ended("never-started".into()));
        assert_eq!(r.background_of(1).1, 1);
        while rx.try_recv().is_ok() {}
        r.note_subagents(1, Ended("never-started".into()));
        assert!(rx.try_recv().is_err(), "a repeat is not news");
        assert_eq!(state(), before, "the state is left alone");

        // The screen lists more than the hooks said: the screen is the floor. Background
        // work is the sub-agents and the shells together.
        r.note_background(1, 3, 0, 2);
        assert_eq!(r.background_of(1), (5, 3));
        r.note_background(1, 0, 0, 2);
        assert_eq!(r.background_of(1), (3, 1));

        // The agent's own list at the end of its turn ends what is missing from it, and never
        // brings back one whose end landed first.
        r.note_subagents(1, Started("c".into()));
        r.note_subagents(1, Running(vec!["b".into(), "gone".into()]));
        assert_eq!(r.background_of(1).1, 1);
        r.note_subagents(1, Running(Vec::new()));
        assert_eq!(r.background_of(1).1, 0);

        // Claude's Ctrl+C at an idle prompt stops its background agents with no hook: a panel
        // of stopped rows with none running ends them, and they stay ended once the rows go.
        r.note_subagents(1, Started("x".into()));
        r.note_subagents(1, Started("y".into()));
        r.note_background(1, 1, 1, 0);
        assert_eq!(r.background_of(1).1, 2, "one still runs: the hooks stand");
        r.note_background(1, 0, 2, 1);
        assert_eq!(r.background_of(1), (1, 0));
        // One started while the stopped rows still show (a workflow with no counter row, or
        // a row not drawn yet) is not ended by them.
        r.note_subagents(1, Started("w".into()));
        r.note_background(1, 0, 2, 1);
        assert_eq!(r.background_of(1), (2, 1));
        r.note_background(1, 0, 0, 0);
        assert_eq!(r.background_of(1), (1, 1), "the rows going ends nothing");
        r.note_subagents(1, Ended("w".into()));
        assert_eq!(r.background_of(1), (0, 0));

        r.note_subagents(1, Started("e".into()));
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        assert_eq!(
            r.background_of(1),
            (0, 0),
            "counted inside a process now gone"
        );
    }

    #[test]
    fn a_claim_is_admitted_only_with_this_terminals_token() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let generation = r.agent(1).expect("agent").capability.generation;

        assert_eq!(
            r.admit(1, &TerminalId::new("1"), Some(&token), generation),
            Ok(())
        );
        assert_eq!(
            r.admit(1, &TerminalId::new("1"), None, generation),
            Err(ClaimRefusal::NoToken)
        );
        assert_eq!(
            r.admit(
                1,
                &TerminalId::new("1"),
                Some(&CapabilityToken::new("forged")),
                generation
            ),
            Err(ClaimRefusal::WrongTerminal)
        );
    }

    #[test]
    fn every_terminal_gets_a_different_token() {
        let a = mint_token(1);
        let b = mint_token(2);
        let random = |t: &CapabilityToken| t.as_str().rsplit('-').next().unwrap().len();
        assert_eq!(random(&a), 64, "256 bits, as ADR-015 promises");
        assert_ne!(a, mint_token(1), "nor the same one twice");
        assert_ne!(
            a, b,
            "a token that is the same for two terminals proves nothing"
        );
    }

    fn screen_verdict(state: AgentRuntimeState, visible_blocker: bool) -> qoop_detect::Verdict {
        qoop_detect::Verdict {
            state,
            rule: "test".into(),
            visible_blocker,
            visible_idle: false,
            visible_working: false,
            setup_gate: false,
            turn_line: false,
        }
    }

    /// B3: a hook beats a screen reading from the same generation.
    #[test]
    fn a_hook_report_overrules_a_screen_reading_from_the_same_generation() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        assert!(r.observe_screen(
            1,
            "test-manifest",
            &screen_verdict(AgentRuntimeState::Working, false),
            NOW
        ));
        let changed = r
            .observe_hook(
                1,
                &TerminalId::new("1"),
                &token,
                AgentRuntimeState::Idle,
                false,
                false,
                NOW,
            )
            .expect("an admitted report applies");
        assert!(changed);
        let after = r.agent(1).expect("agent");
        assert_eq!(after.belief.state, AgentRuntimeState::Idle);
        assert_eq!(after.belief.source, ObservationSource::Hook);
    }

    /// B3 + B1: the wire clock is advisory only. A hook carrying huge nanos gets
    /// a small counter sequence, so a later screen blocker still outranks it
    /// through the visible-blocker override instead of drowning under it.
    #[test]
    fn a_hook_with_a_huge_wire_clock_still_gets_a_small_counter_sequence() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        // The clock is not even a parameter of `observe_hook`: there is no call
        // that could copy it. What matters is the assigned sequence.
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Working,
            false,
            false,
            NOW,
        )
        .expect("applies");
        let held = r.agent(1).expect("agent");
        assert_eq!(held.belief.sequence, 1, "a counter, never a wall clock");
        // A newer screen reading that positively sees a blocker must win, which
        // is exactly what a leaked wall clock would break: no later screen
        // sequence could ever exceed nanos.
        assert!(r.observe_screen(
            1,
            "test-manifest",
            &screen_verdict(AgentRuntimeState::Blocked, true),
            NOW
        ));
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Blocked
        );
    }

    /// B3: a claim sampled under an older generation is refused after the
    /// foreground process moved on.
    #[test]
    fn a_claim_from_before_a_leader_change_is_refused() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let first = r.agent(1).expect("agent").capability.generation;
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), NOW).expect("a change");
        assert_eq!(
            r.admit(1, &TerminalId::new("1"), Some(&token), first),
            Err(ClaimRefusal::StaleGeneration)
        );
    }

    /// B3 end to end: a hook event goes through `admit()` into a state change,
    /// and a forged token never becomes an observation.
    #[test]
    fn each_admitted_turn_end_is_a_new_stop_and_work_ends_it() {
        let r = registry();
        let token = mint_token(1);
        let id = TerminalId::new("1");
        r.register(1, id.clone(), token.clone());
        let mut news = r.subscribe();
        let report = |token: &CapabilityToken, state, event, at| {
            r.observe_hook_event(1, &id, token, state, false, false, at, event)
        };
        report(&token, AgentRuntimeState::Working, Some("user"), NOW).expect("admitted");
        assert_eq!(r.stop_of(1), None, "no turn has ended");
        while news.try_recv().is_ok() {}
        // The turn's end: the row that shows the rest is announced with its stop.
        report(&token, AgentRuntimeState::Idle, Some("done"), NOW + 5).expect("admitted");
        assert_eq!(news.try_recv(), Ok(1));
        assert_eq!(r.stop_of(1).as_deref(), Some("1750000005.1"));
        // Another turn end with no state change and no work between: a new stop, announced.
        report(&token, AgentRuntimeState::Idle, Some("done"), NOW + 5).expect("admitted");
        assert_eq!(news.try_recv(), Ok(1), "a changed stop is news");
        assert_eq!(r.stop_of(1).as_deref(), Some("1750000005.2"));
        // Work ends it; the count goes on, so a stop in the same second is not an old one.
        report(&token, AgentRuntimeState::Working, Some("tool"), NOW + 5).expect("admitted");
        assert_eq!(r.stop_of(1), None);
        report(&token, AgentRuntimeState::Idle, Some("done"), NOW + 5).expect("admitted");
        assert_eq!(r.stop_of(1).as_deref(), Some("1750000005.3"));
        // A refused report sets nothing.
        assert!(
            report(
                &CapabilityToken::new("forged"),
                AgentRuntimeState::Idle,
                Some("done"),
                NOW + 9
            )
            .is_err()
        );
        assert_eq!(r.stop_of(1).as_deref(), Some("1750000005.3"));
        // A report without an event leaves the stop as it is.
        report(&token, AgentRuntimeState::Idle, None, NOW + 9).expect("admitted");
        assert_eq!(r.stop_of(1).as_deref(), Some("1750000005.3"));
        // A new process in the terminal has no stop until its own first turn end.
        r.terminals.lock().unwrap().get_mut(&1).unwrap().advance();
        assert_eq!(r.stop_of(1), None, "a new generation has no old stop");
    }

    fn screen_reading(state: AgentRuntimeState) -> qoop_detect::Verdict {
        qoop_detect::Verdict {
            visible_working: state == AgentRuntimeState::Working,
            ..screen_verdict(state, false)
        }
    }

    /// An agent no hook tells of a turn end (amp, goose, cursor, the screen-only ones) has its
    /// finish read off the screen: working to idle is one, a session opening is not, the next
    /// work ends it, and a look clears it as done, never a look at an older one.
    #[test]
    fn a_screen_only_agent_finishes_from_working_to_idle_and_a_look_sees_it() {
        use AgentRuntimeState as S;
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let known = |agent: bool| {
            let mut terminals = r.terminals.lock().unwrap();
            let a = terminals.get_mut(&1).unwrap();
            a.identity = AgentIdentity::Known {
                program: if agent { "aider" } else { "zsh" }.into(),
                generation: a.belief.generation,
                agent,
            };
        };
        let screen = |state, at| r.observe_screen(1, "m", &screen_reading(state), at);
        // A shell's command coming back to its prompt is no finish.
        known(false);
        screen(S::Working, NOW);
        screen(S::Idle, NOW);
        assert_eq!(r.stop_of(1), None, "a shell");
        known(true);
        screen(S::Starting, NOW);
        screen(S::Idle, NOW + 1);
        assert_eq!(r.stop_of(1), None, "a session opening did nothing");
        screen(S::Working, NOW + 2);
        screen(S::Idle, NOW + 3);
        let stop = r.stop_of(1).expect("a turn end read off the screen");
        assert!(r.unseen_stop(1));
        let mut news = r.subscribe();
        assert!(!r.mark_seen(1, Some("1.1")), "a look at another finish");
        assert!(r.unseen_stop(1));
        assert!(r.mark_seen(1, Some(&stop)));
        assert_eq!(news.try_recv(), Ok(1), "a look changes the row");
        assert!(!r.unseen_stop(1));
        assert!(!r.mark_seen(1, None), "seen twice is no change");
        screen(S::Working, NOW + 4);
        assert_eq!(r.stop_of(1), None, "work ends the stop");
        screen(S::Idle, NOW + 5);
        assert!(r.unseen_stop(1), "the next end is a new finish");
    }

    /// Done on a waiting agent puts its wait away at the stop it stands at, and sees that stop;
    /// a click on another stop does nothing; its next turn brings the wait back. One put away
    /// while no stop stood comes back at the next turn end too.
    #[test]
    fn a_wait_put_away_holds_until_the_next_turn_end() {
        use AgentRuntimeState as S;
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        {
            let mut terminals = r.terminals.lock().unwrap();
            let a = terminals.get_mut(&1).unwrap();
            a.identity = AgentIdentity::Known {
                program: "claude".into(),
                generation: a.belief.generation,
                agent: true,
            };
        }
        let screen = |state, at| r.observe_screen(1, "m", &screen_reading(state), at);
        // No stop yet (a restarted daemon): put away all the same, back at the next turn end.
        assert!(!r.is_put_away(1));
        assert!(r.put_away(1, None));
        assert!(r.is_put_away(1));
        screen(S::Working, NOW);
        screen(S::Idle, NOW + 1);
        let stop = r.stop_of(1).expect("a turn end");
        assert!(!r.is_put_away(1), "the next turn end brings it back");
        let mut news = r.subscribe();
        assert!(!r.put_away(1, Some("1.1")), "a click on another turn");
        assert!(!r.is_put_away(1));
        assert!(r.put_away(1, Some(&stop)));
        assert_eq!(news.try_recv(), Ok(1), "putting away changes the row");
        assert!(r.is_put_away(1));
        assert!(!r.unseen_stop(1), "its finish counts as seen");
        assert!(!r.put_away(1, None), "twice is no change");
        screen(S::Working, NOW + 2);
        assert!(!r.is_put_away(1), "a turn that starts ends it");
        screen(S::Idle, NOW + 3);
        assert!(!r.is_put_away(1), "and its end is a new wait");
    }

    /// An agent whose hook says when its turn ends finishes only then: an Esc that leaves the
    /// composer on screen is no finish, and a person typing there has seen the last one.
    #[test]
    fn a_hooked_agent_finishes_by_its_turn_end_and_a_key_sees_it() {
        use AgentRuntimeState as S;
        let r = registry();
        let token = mint_token(1);
        let id = TerminalId::new("1");
        r.register(1, id.clone(), token.clone());
        let report = |state, event, at| {
            r.observe_hook_event(1, &id, &token, state, false, false, at, event)
                .expect("admitted")
        };
        report(S::Working, Some("user"), NOW);
        report(S::Idle, Some("done"), NOW + 1);
        assert!(r.unseen_stop(1));
        r.note_person(1, b"a", false, "computer", NOW + 2);
        assert!(!r.unseen_stop(1), "a person typing there has seen it");
        // A line sent by a program (`qoop prompt`, the inbox's answer) is no look.
        report(S::Working, Some("user"), NOW + 2);
        report(S::Idle, Some("done"), NOW + 2);
        r.note_sent(1, b"go\r", NOW + 2);
        assert!(r.unseen_stop(1), "a line sent is not a look");
        report(S::Working, Some("user"), NOW + 3);
        let composer = qoop_detect::Verdict {
            visible_idle: true,
            ..screen_verdict(S::Idle, false)
        };
        assert!(
            r.observe_screen(1, "m", &composer, NOW + 4),
            "the Esc reads idle"
        );
        assert_eq!(r.stop_of(1), None, "an interrupted turn is no finish");
    }

    /// A message queued during a turn starts the next with no hook said: the agent's own spinner,
    /// seen once its hook's idle has stood two seconds, is that turn; the window title alone (busy
    /// through a wait on sub-agents) is not, and neither is the last frame before the redraw.
    #[test]
    fn the_agents_own_turn_line_restarts_a_turn_a_hook_said_idle() {
        use AgentRuntimeState as S;
        let r = registry();
        let token = mint_token(1);
        let id = TerminalId::new("1");
        r.register(1, id.clone(), token.clone());
        r.observe_hook_event(1, &id, &token, S::Working, false, false, NOW, Some("user"))
            .expect("admitted");
        r.observe_hook_event(1, &id, &token, S::Idle, false, false, NOW + 1, Some("done"))
            .expect("admitted");
        let spinner = qoop_detect::Verdict {
            visible_working: true,
            turn_line: true,
            ..screen_verdict(S::Working, false)
        };
        let title = qoop_detect::Verdict {
            turn_line: false,
            ..spinner.clone()
        };
        assert!(
            !r.observe_screen(1, "claude", &spinner, NOW + 1),
            "the frame before the redraw"
        );
        assert!(
            !r.observe_screen(1, "claude", &title, NOW + 5),
            "the title alone"
        );
        assert!(
            !r.observe_screen(1, "codex", &spinner, NOW + 5),
            "an agent whose rest was not measured"
        );
        assert_eq!(r.agent(1).expect("agent").belief.state, S::Idle);
        assert!(
            r.observe_screen(1, "claude", &spinner, NOW + 5),
            "a turn no hook reported"
        );
        assert_eq!(r.agent(1).expect("agent").belief.state, S::Working);
        assert_eq!(r.stop_of(1), None, "the new turn ends the finish");
    }

    /// A Linux remote, 2026-11-18: the turn ended by its hook, then Claude compacted the idle
    /// session (its spinner reopened a turn on the screen) and left a draft unsent under the
    /// compaction's note. The draft is no work: the tab reads idle again, not working for good.
    /// The screens are written for the case, with a line under the note so only the draft
    /// rule reads the composer.
    #[test]
    fn a_draft_left_after_an_idle_compaction_reads_idle() {
        use AgentRuntimeState as S;
        let r = registry();
        let token = mint_token(1);
        let id = TerminalId::new("1");
        r.register(1, id.clone(), token.clone());
        r.observe_hook_event(1, &id, &token, S::Working, false, false, NOW, Some("user"))
            .expect("admitted");
        r.observe_hook_event(1, &id, &token, S::Idle, false, false, NOW + 1, Some("done"))
            .expect("admitted");
        let claude = qoop_detect::for_program("claude").expect("claude's manifest");
        let rule = "─".repeat(60);
        let read = |lines: &[&str]| {
            let screen: Vec<String> = lines.iter().map(|l| (*l).to_string()).collect();
            claude.evaluate(&screen).expect("a verdict")
        };
        let compacting = read(&[
            "✻ Crunched for 26s · done 12:27 AM",
            "",
            "✻ Compacting conversation… (8s)",
            &rule,
            "❯ go on",
            &rule,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
        ]);
        assert_eq!(
            (compacting.rule.as_str(), compacting.turn_line),
            ("spinner_row", true),
            "{compacting:?}"
        );
        r.observe_screen(1, "claude", &compacting, NOW + 5);
        assert_eq!(r.agent(1).expect("agent").belief.state, S::Working);
        // A frame of the running turn with no spinner row over the draft: its busy title
        // still holds the turn, so a screen-held turn does not flicker to idle.
        let screen: Vec<String> = [
            "  The piano began around 1700 in Florence, and its hammers",
            &rule,
            "❯ go on",
            &rule,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
        ]
        .iter()
        .map(|l| (*l).to_string())
        .collect();
        let busy = claude
            .evaluate_with_osc(
                &screen,
                &qoop_detect::OscContext {
                    title: "◐ Claude Code",
                },
            )
            .expect("a verdict");
        assert_eq!(busy.rule, "title_busy", "{busy:?}");
        r.observe_screen(1, "claude", &busy, NOW + 5);
        assert_eq!(r.agent(1).expect("agent").belief.state, S::Working);
        let after = read(&[
            "● Compacted while idle, before the prompt cache expired · turn off with \"idleCompaction\": false in settings.json",
            "                       ✔ Update installed · Restart to update",
            "",
            "Wrote the handoff note.",
            &rule,
            "❯ go on",
            &rule,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
        ]);
        assert_eq!(
            (after.rule.as_str(), after.visible_idle),
            ("composer_draft", false),
            "{after:?}"
        );
        r.observe_screen(1, "claude", &after, NOW + 6);
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            S::Idle,
            "{after:?}"
        );
    }

    /// A turn that ends while its sub-agents run is still working on what was asked (Claude
    /// reads "Waiting for 2 background agents to finish"); once they end with no new turn, it is
    /// a finish nobody has seen.
    #[test]
    fn a_turn_waiting_on_its_sub_agents_reads_working_until_they_end() {
        use crate::control::SubagentChange;
        use AgentRuntimeState as S;
        let r = registry();
        let token = mint_token(1);
        let id = TerminalId::new("1");
        r.register(1, id.clone(), token.clone());
        {
            let mut terminals = r.terminals.lock().unwrap();
            let a = terminals.get_mut(&1).unwrap();
            a.identity = AgentIdentity::Known {
                program: "claude".into(),
                generation: a.belief.generation,
                agent: true,
            };
        }
        let report = |state, event| {
            r.observe_hook_event(1, &id, &token, state, false, false, NOW, Some(event))
                .expect("admitted")
        };
        let status = || {
            let (background, subagents) = r.background_of(1);
            qoop_domain::status::of(qoop_domain::StatusFacts {
                state: r.agent(1).expect("agent").belief.state,
                subagents,
                background_tasks: background - subagents,
                needs_you: false,
                unseen_stop: r.unseen_stop(1),
                parked: false,
            })
        };
        report(S::Working, "user");
        r.note_subagents(1, SubagentChange::Started("a1".into()));
        report(S::Idle, "done");
        assert_eq!(status(), qoop_domain::Status::Working);
        r.note_subagents(1, SubagentChange::Ended("a1".into()));
        assert_eq!(status(), qoop_domain::Status::Done);
    }

    /// A daemon that becomes another binary keeps a terminal's finish and whether it was seen.
    #[test]
    fn a_handover_keeps_the_finish_and_its_look() {
        use AgentRuntimeState as S;
        let r = registry();
        let token = mint_token(1);
        let id = TerminalId::new("1");
        r.register(1, id.clone(), token.clone());
        r.observe_hook_event(1, &id, &token, S::Working, false, false, NOW, Some("user"))
            .expect("admitted");
        r.observe_hook_event(1, &id, &token, S::Idle, false, false, NOW, Some("done"))
            .expect("admitted");
        let stop = r.stop_of(1).expect("a stop");
        let carry = r.export(1).expect("a record");
        let next = registry();
        next.register(1, id.clone(), token.clone());
        next.adopt(1, carry.clone());
        assert_eq!(next.stop_of(1), Some(stop.clone()));
        assert!(next.unseen_stop(1));
        assert!(next.agent(1).expect("agent").turn_end_reported);
        r.mark_seen(1, None);
        let seen = registry();
        seen.register(1, id, token);
        seen.adopt(1, r.export(1).expect("a record"));
        assert_eq!(seen.stop_of(1), Some(stop));
        assert!(!seen.unseen_stop(1));
        // A turn that asked him still does after one handover and the next, until an event.
        let event = |kind: &str, label: &str| crate::control::FocusEvent {
            kind: kind.into(),
            label: label.into(),
            at_unix: NOW,
        };
        r.push_focus_event(1, event("done", "ship it?"));
        let mut asked = r.export(1).expect("a record");
        for _ in 0..2 {
            let after = registry();
            after.register(1, TerminalId::new("1"), mint_token(1));
            after.adopt(1, asked);
            assert!(after.asked_him(1));
            asked = after.export(1).expect("a record");
            after.push_focus_event(1, event("user", "yes"));
            assert!(!after.asked_him(1));
        }
        // A record from a daemon that predates these fields still reads.
        let mut old = serde_json::to_value(&carry).expect("json");
        for key in ["turn_end_reported", "stop", "seen", "asked"] {
            old.as_object_mut().expect("object").remove(key);
        }
        let old: AgentCarry = serde_json::from_value(old).expect("an older record");
        assert_eq!(old.stop, None);
    }

    #[test]
    fn a_hook_event_drives_a_state_change_through_admit_and_a_forgery_does_not() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let generation = r.agent(1).expect("agent").capability.generation;
        r.admit(1, &TerminalId::new("1"), Some(&token), generation)
            .expect("the real token is admitted");
        let changed = r
            .observe_hook(
                1,
                &TerminalId::new("1"),
                &token,
                AgentRuntimeState::Blocked,
                true,
                false,
                NOW,
            )
            .expect("applies");
        assert!(changed);
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Blocked
        );

        let forged = CapabilityToken::new("forged");
        assert_eq!(
            r.observe_hook(
                1,
                &TerminalId::new("1"),
                &forged,
                AgentRuntimeState::Idle,
                false,
                false,
                NOW
            ),
            Err(ClaimRefusal::WrongTerminal)
        );
        assert_eq!(
            r.observe_hook(
                9,
                &TerminalId::new("9"),
                &token,
                AgentRuntimeState::Idle,
                false,
                false,
                NOW
            ),
            Err(ClaimRefusal::WrongTerminal)
        );
        // The forgery changed nothing.
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Blocked
        );
    }

    /// What says a person answered in a tab: a key or a line from them, the latest; a kitty
    /// Enter sends a line as a return does, and a focus report is no input.
    #[test]
    fn input_is_a_persons_key_or_line_and_a_kitty_enter_sends() {
        let r = registry();
        assert_eq!(r.input_at(1), None, "nothing typed: a scheduled wake");
        r.note_person(1, b"\x1b[I", false, "computer", 5);
        r.note_person(1, b"\x1b[<35;10;5M", false, "computer", 5);
        assert_eq!(r.input_at(1), None, "a focus or mouse report");
        r.note_person(1, b"2", false, "computer", 7);
        assert_eq!(r.input_at(1), Some(7), "one key picks a dialog option");
        r.note_sent(1, b"\x1b[13u", 9);
        assert_eq!(r.input_at(1), Some(9), "a kitty Enter sends the line");
        r.note_sent(1, b"\x1b[13;1u", 10);
        assert_eq!(r.input_at(1), Some(10));
        r.note_sent(1, b"y", 12);
        assert_eq!(r.input_at(1), Some(10), "a key with no Enter sends nothing");
        assert_eq!(r.input_at(2), None, "another tab");
    }

    /// A park made while the agent works, as `qoop park` does inside its turn, holds: the Enter
    /// that approved the command, sent in the same second, is not an answer to it.
    #[test]
    fn a_park_made_while_working_holds_through_the_enter_that_approved_it() {
        use AgentRuntimeState::{Idle, Working};
        let now = now_unix();
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let report = |state, now| {
            r.observe_hook(1, &TerminalId::new("1"), &token, state, false, false, now)
                .expect("an admitted report applies")
        };
        report(Working, now);
        // The Enter that approved the permission dialog of `qoop park`, in the same second.
        r.note_sent(1, b"\r", now);
        assert!(r.set_parked(1, true, now), "a working agent can be parked");
        assert!(r.is_parked(1), "the approving Enter is not an answer");
        report(Idle, now);
        assert!(r.is_parked(1), "settled, it reads parked");
        assert!(r.take_unparked().is_empty());
        // A line after the park that starts work is the answer.
        r.note_sent(1, b"\r", now + 1);
        report(Working, now + 1);
        assert!(!r.is_parked(1));
        assert_eq!(r.take_unparked(), [1], "and the store is told");
    }

    /// A park ends only on an answer: a person sent a line to the agent after the park and
    /// it works again. Working without a line sent (a resume, a background wake) keeps it, and
    /// keys that send nothing keep it.
    #[test]
    fn a_park_ends_when_an_answer_makes_the_agent_work_and_not_otherwise() {
        use AgentRuntimeState::{Idle, Working};
        // The answer window is read off the real clock.
        let now = now_unix();
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let report = |state, now| {
            r.observe_hook(1, &TerminalId::new("1"), &token, state, false, false, now)
                .expect("an admitted report applies")
        };
        report(Working, now);
        report(Idle, now);
        // Sent before the park: not an answer to it.
        r.note_sent(1, b"x\r", now - 5);
        assert!(r.set_parked(1, true, now));
        report(Working, now + 1);
        assert!(
            r.is_parked(1),
            "working with nobody typing since keeps the park"
        );
        report(Idle, now + 1);
        r.note_sent(1, b"\x1b[I", now + 2);
        r.note_sent(1, b"y", now + 2);
        report(Working, now + 2);
        assert!(r.is_parked(1), "keys that send no line keep the park");
        report(Idle, now + 2);
        assert!(r.take_unparked().is_empty());
        r.note_sent(1, b"\r", now + 3);
        report(Working, now + 3);
        assert!(!r.is_parked(1), "an answer ended the park");
        assert_eq!(r.take_unparked(), [1], "and the store is told");
        assert!(r.take_unparked().is_empty());
        // A line sent long before the agent works again is not the answer that ends a park.
        report(Idle, now + 4);
        assert!(r.set_parked(1, true, now - 100));
        r.note_sent(1, b"\r", now - 60);
        report(Working, now + 4);
        assert!(r.is_parked(1), "a stale line keeps the park");
        report(Idle, now + 4);
        assert!(r.set_parked(1, false, now + 4));
        // Taken back by hand, and gone with a terminal closed for good.
        report(Idle, now + 4);
        assert!(r.set_parked(1, true, now + 4));
        assert!(r.set_parked(1, false, now + 4));
        assert!(!r.is_parked(1));
        assert!(r.set_parked(1, true, now + 4));
        r.drop_parked(1);
        assert!(!r.is_parked(1));
        assert!(
            r.take_unparked().is_empty(),
            "a hand or a close tells the store itself"
        );
    }

    /// A board draws what the agent of an open task is doing, so it reads again when that
    /// changes: once for a run of changes (the trailing edge of a one-second window), not for
    /// a repeat, and never for a terminal that holds no task.
    #[tokio::test(start_paused = true)]
    async fn a_task_terminal_changing_state_makes_a_board_read_once_per_window() {
        use AgentRuntimeState::{Blocked, Idle, Working};
        let r = registry();
        let (one, two) = (mint_token(1), mint_token(2));
        r.register(1, TerminalId::new("1"), one.clone());
        r.register(2, TerminalId::new("2"), two.clone());
        r.set_task_terminals([1].into());
        let mut rx = r.subscribe_tasks();
        let report = |stream: u32, token: &CapabilityToken, state| {
            r.observe_hook(
                stream,
                &TerminalId::new(stream.to_string()),
                token,
                state,
                false,
                false,
                now_unix(),
            )
            .expect("an admitted report applies")
        };
        // Paused time: a sleep here moves the clock the window waits on, and nothing else.
        let window = TASKS_WINDOW + std::time::Duration::from_millis(1);
        report(1, &one, Working);
        report(1, &one, Idle);
        report(1, &one, Blocked);
        assert!(rx.try_recv().is_err(), "it goes out at the window's end");
        tokio::time::sleep(window).await;
        rx.try_recv().expect("one read for the run of changes");
        assert!(rx.try_recv().is_err(), "only one");
        // The same token again, and a terminal with no task: nothing to read again.
        report(1, &one, Blocked);
        report(2, &two, Working);
        report(2, &two, Idle);
        tokio::time::sleep(window).await;
        assert!(rx.try_recv().is_err(), "no change a board shows");
        // A closed terminal's agent is gone, which a board shows, and its token goes with it:
        // a number handed out again starts clean.
        r.forget(1);
        tokio::time::sleep(window).await;
        rx.try_recv().expect("a closed agent is a change");
        r.register(1, TerminalId::new("1"), one.clone());
        tokio::time::sleep(window).await;
        assert!(rx.try_recv().is_err(), "a first sighting is no change");
        report(1, &one, Idle);
        tokio::time::sleep(window).await;
        rx.try_recv().expect("and its next change is");
    }

    /// D2: a soak of identical evaluations publishes nothing, while a newly
    /// appearing blocker publishes once.
    #[test]
    fn a_no_change_soak_publishes_nothing_and_a_new_blocker_publishes_once() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let mut rx = r.subscribe();
        let _ = rx.try_recv(); // the registration announcement

        let working = screen_verdict(AgentRuntimeState::Working, false);
        assert!(r.observe_screen(1, "test-manifest", &working, NOW));
        rx.try_recv().expect("the change announces");
        for _ in 0..10 {
            assert!(
                !r.observe_screen(1, "test-manifest", &working, NOW),
                "no change, no publish"
            );
        }
        assert!(rx.try_recv().is_err(), "the soak must not publish anything");

        // Same state, newly visible blocker: observable, so published once.
        assert!(r.observe_screen(
            1,
            "test-manifest",
            &screen_verdict(AgentRuntimeState::Working, true),
            NOW
        ));
        rx.try_recv().expect("the new blocker announces");
        assert!(!r.observe_screen(
            1,
            "test-manifest",
            &screen_verdict(AgentRuntimeState::Working, true),
            NOW
        ));
        assert!(rx.try_recv().is_err());
    }

    /// D3: a Hook-held blocker plus exit settles to Idle through the
    /// acceptance rule. The regression this guards: a bare screen Idle offered
    /// to the Hook belief would be `Outranked` and the dead terminal would
    /// stick on `blocked`.
    #[test]
    fn a_hook_held_blocker_plus_exit_settles_to_idle() {
        use qoop_domain::{ObservationSource, ObservationVerdict};
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Blocked,
            true,
            false,
            NOW,
        )
        .expect("applies");
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Blocked
        );

        // A bare screen Idle against that belief is outranked: the composition
        // below must not be built that way.
        let stale_screen = qoop_domain::AgentObservation {
            agent_id: qoop_domain::AgentId::new("1"),
            terminal_id: TerminalId::new("1"),
            sampled_generation: r.agent(1).expect("agent").belief.generation,
            state: AgentRuntimeState::Idle,
            source: ObservationSource::ScreenHeuristic,
            confidence: qoop_domain::Confidence::Medium,
            sequence: 99,
            visible_blocker: false,
            visible_idle: false,
            visible_working: false,
            turn_line: false,
        };
        assert_eq!(
            r.agent(1).expect("agent").belief.evaluate(&stale_screen),
            ObservationVerdict::Outranked
        );

        {
            let mut terminals = r.terminals.lock().unwrap();
            let agent = terminals.get_mut(&1).expect("agent");
            settle_exit(agent, 1, NOW);
        }
        let after = r.agent(1).expect("agent");
        assert_eq!(after.belief.state, AgentRuntimeState::Idle);
        assert!(!after.belief.visible_blocker);
    }

    /// A hook that missed the end of a turn holds `working` while the live
    /// composer waits on screen. Positive idle evidence clears it; a weak
    /// idle with no composer behind it must not.
    #[test]
    fn a_visible_idle_composer_clears_a_hook_held_working_state() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Working,
            false,
            false,
            NOW,
        )
        .expect("applies");
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Working
        );

        let composer = qoop_detect::Verdict {
            state: AgentRuntimeState::Idle,
            rule: "composer_idle".into(),
            visible_blocker: false,
            visible_idle: true,
            visible_working: false,
            setup_gate: false,
            turn_line: false,
        };
        assert!(r.observe_screen(1, "test-manifest", &composer, NOW));
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Idle
        );
    }

    /// A draft typed into the composer is weak working evidence. It must not start a turn
    /// after the screen has taken the belief over from a hook (a fresh session, or one that
    /// finished a turn), and must keep one that is running.
    #[test]
    fn a_draft_does_not_start_a_turn_but_keeps_one_running() {
        let hook = |r: &AgentRegistry, token: &CapabilityToken, state| {
            r.observe_hook(1, &TerminalId::new("1"), token, state, false, false, NOW)
                .expect("applies");
        };
        let composer = qoop_detect::Verdict {
            visible_idle: true,
            ..screen_verdict(AgentRuntimeState::Idle, false)
        };
        let draft = screen_verdict(AgentRuntimeState::Working, false);

        // Cases 1 and 2: a session that was never prompted, and one whose turn ended.
        for before_draft in [AgentRuntimeState::Starting, AgentRuntimeState::Idle] {
            let r = registry();
            let token = mint_token(1);
            r.register(1, TerminalId::new("1"), token.clone());
            hook(&r, &token, before_draft);
            r.observe_screen(1, "test-manifest", &composer, NOW);
            r.observe_screen(1, "test-manifest", &draft, NOW);
            assert_eq!(
                r.agent(1).expect("agent").belief.state,
                AgentRuntimeState::Idle,
                "{before_draft:?}"
            );
        }

        // Case 3: the prompt was sent, so the hook says working, and the draft under the
        // streaming answer keeps it so.
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        hook(&r, &token, AgentRuntimeState::Working);
        r.observe_screen(1, "test-manifest", &draft, NOW);
        assert_eq!(
            r.agent(1).expect("agent").belief.state,
            AgentRuntimeState::Working
        );
    }

    /// A permission prompt answered while a long tool runs: the hook said `blocked`
    /// and has nothing more to say until the tool ends, so only the screen sees the
    /// agent work again. A screen that positively shows work clears the hook's
    /// blocker; a weak working reading with no rule behind it must not.
    #[test]
    fn a_visible_working_screen_clears_a_hook_held_blocker() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Blocked,
            false,
            false,
            NOW,
        )
        .expect("applies");
        let state = || r.agent(1).expect("agent").belief.state;
        assert_eq!(state(), AgentRuntimeState::Blocked);

        let weak = screen_verdict(AgentRuntimeState::Working, false);
        assert!(!r.observe_screen(1, "test-manifest", &weak, NOW));
        assert_eq!(state(), AgentRuntimeState::Blocked, "absence of evidence");

        let spinner = qoop_detect::Verdict {
            visible_working: true,
            ..weak
        };
        let mut rx = r.subscribe();
        assert!(r.observe_screen(1, "test-manifest", &spinner, NOW));
        assert_eq!(state(), AgentRuntimeState::Working);
        rx.try_recv()
            .expect("the index is told the agent works again");
    }

    /// A trust dialog on screen raises the setup gate, and the reading after
    /// it clears the gate: the dialog is gone when the screen no longer
    /// shows it, so holding the flag would refuse prompts over a live
    /// session.
    #[test]
    fn a_trust_dialog_raises_the_setup_gate_until_the_screen_moves_on() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        let trust = qoop_detect::Verdict {
            state: AgentRuntimeState::Blocked,
            rule: "trust_directory".into(),
            visible_blocker: true,
            visible_idle: false,
            visible_working: false,
            setup_gate: true,
            turn_line: false,
        };
        assert!(r.observe_screen(1, "test-manifest", &trust, NOW));
        assert!(r.agent(1).expect("agent").setup_gate);
        assert!(r.observe_screen(
            1,
            "test-manifest",
            &screen_verdict(AgentRuntimeState::Working, false),
            NOW
        ));
        assert!(!r.agent(1).expect("agent").setup_gate);
    }

    /// A hook report comes from a live session, so accepting one clears a
    /// gate the screen set: without this a session whose screen readings are
    /// refused after the hook is accepted would read `trust_required` forever.
    #[test]
    fn an_accepted_hook_clears_a_screen_raised_setup_gate() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let trust = qoop_detect::Verdict {
            state: AgentRuntimeState::Blocked,
            rule: "trust_directory".into(),
            visible_blocker: true,
            visible_idle: false,
            visible_working: false,
            setup_gate: true,
            turn_line: false,
        };
        assert!(r.observe_screen(1, "test-manifest", &trust, NOW));
        assert!(r.agent(1).expect("agent").setup_gate);
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Working,
            false,
            false,
            NOW,
        )
        .expect("a hook from the live session applies");
        assert!(!r.agent(1).expect("agent").setup_gate);
    }

    /// A dialog that waits over an update of the daemon still outlives the lead's next word.
    #[test]
    fn a_dialog_carried_over_an_update_holds_a_hook_report() {
        let old = registry();
        old.register(1, TerminalId::new("1"), mint_token(1));
        let dialog = screen_verdict(AgentRuntimeState::Blocked, true);
        assert!(old.observe_screen(1, "test-manifest", &dialog, NOW));

        let new = registry();
        let token = mint_token(1);
        new.register(1, TerminalId::new("1"), token.clone());
        new.adopt(1, old.export(1).expect("a record"));
        let idle = AgentRuntimeState::Idle;
        new.observe_hook(1, &TerminalId::new("1"), &token, idle, false, false, NOW)
            .expect("heard");
        let state = || new.agent(1).expect("agent").belief.state;
        assert_eq!(state(), AgentRuntimeState::Blocked);
        new.dialog_gone(1, NOW);
        assert_eq!(state(), idle);
    }

    /// Behind a dialog the lead's last word waits, also past the dialog's own `blocked`. A
    /// failure does not wait.
    #[test]
    fn a_blocked_report_keeps_the_word_held_and_a_failure_counts_at_once() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        let dialog = screen_verdict(AgentRuntimeState::Blocked, true);
        assert!(r.observe_screen(1, "test-manifest", &dialog, NOW));
        let hook = |state, blocker| {
            r.observe_hook(1, &TerminalId::new("1"), &token, state, blocker, false, NOW)
                .expect("heard");
            r.agent(1).expect("agent").belief.state
        };
        let (blocked, idle) = (AgentRuntimeState::Blocked, AgentRuntimeState::Idle);
        assert_eq!(hook(idle, false), blocked);
        assert_eq!(hook(blocked, true), blocked);
        r.dialog_gone(1, NOW);
        assert_eq!(r.agent(1).expect("agent").belief.state, idle);

        assert!(r.observe_screen(1, "test-manifest", &dialog, NOW));
        let failed = AgentRuntimeState::Failed;
        assert_eq!(hook(failed, false), failed);
    }

    /// Focus: the per-terminal log caps at MAX_FOCUS_EVENTS, oldest first.
    #[test]
    fn a_focus_log_caps_at_fifty_and_reads_oldest_first() {
        let r = registry();
        for n in 0..(crate::control::MAX_FOCUS_EVENTS + 5) {
            r.push_focus_event(
                1,
                crate::control::FocusEvent {
                    kind: "tool".into(),
                    label: format!("Read {n}.rs"),
                    at_unix: n as i64,
                },
            );
        }
        let events = r.focus_events(1);
        assert_eq!(events.len(), crate::control::MAX_FOCUS_EVENTS);
        assert_eq!(events.first().expect("a head").label, "Read 5.rs");
        assert_eq!(
            events.last().expect("a tail").label,
            format!("Read {}.rs", crate::control::MAX_FOCUS_EVENTS + 4)
        );
    }

    /// Activity: the newest non-empty tool or blocked label, `thinking` after a prompt,
    /// nothing once the turn is done, and never the prompt's own text.
    #[test]
    fn activity_is_the_newest_label_and_never_the_prompt() {
        let r = registry();
        let push = |kind: &str, label: &str| {
            r.push_focus_event(
                1,
                crate::control::FocusEvent {
                    kind: kind.into(),
                    label: label.into(),
                    at_unix: 0,
                },
            )
        };
        assert_eq!(r.activity(1), None, "nothing said yet");
        push("user", "delete the prod database please");
        assert_eq!(r.activity(1).as_deref(), Some("thinking"));
        push("tool", "Edit src/a.rs");
        assert_eq!(r.activity(1).as_deref(), Some("Edit src/a.rs"));
        push("blocked", "Bash cargo publish");
        // Claude follows a labelled permission request with a label-less notification.
        push("blocked", "");
        assert_eq!(r.activity(1).as_deref(), Some("Bash cargo publish"));
        // A question dialog's type is the daemon's mark, never the sidebar's word.
        push("blocked", "elicitation_dialog");
        assert_eq!(r.activity(1).as_deref(), Some("Bash cargo publish"));
        push("done", "");
        assert_eq!(r.activity(1), None, "a finished turn has no activity");
        assert_eq!(r.activity(2), None, "another terminal has its own log");
    }

    /// Focus: forgetting a terminal drops its log with it.
    #[test]
    fn forgetting_a_terminal_drops_its_focus_log() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token);
        r.push_focus_event(
            1,
            crate::control::FocusEvent {
                kind: "user".into(),
                label: "hello".into(),
                at_unix: 1,
            },
        );
        assert_eq!(r.focus_events(1).len(), 1);
        r.forget(1);
        assert!(r.focus_events(1).is_empty());
    }

    /// G8: the activity stamp moves on accepted change only. Registration
    /// starts unstamped (restore walks the same path, so a restarted fleet
    /// paints nothing as fresh); an accepted hook stamps; a repeat that
    /// changes nothing and a refused screen reading leave the stamp alone;
    /// a new foreground generation stamps even before anything is known.
    #[test]
    fn the_activity_stamp_moves_on_accepted_change_only() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        assert_eq!(
            r.agent(1).expect("agent").last_active_at_unix,
            None,
            "registration is not activity"
        );
        // Accepted hook: stamps.
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Working,
            false,
            false,
            NOW,
        )
        .expect("applies");
        assert_eq!(r.agent(1).expect("agent").last_active_at_unix, Some(NOW));
        // Same report again: admitted but unchanged, so the stamp stays.
        assert_eq!(
            r.observe_hook(
                1,
                &TerminalId::new("1"),
                &token,
                AgentRuntimeState::Working,
                false,
                false,
                LATER,
            ),
            Ok(false),
            "a repeat changes nothing"
        );
        assert_eq!(
            r.agent(1).expect("agent").last_active_at_unix,
            Some(NOW),
            "a repeat is not activity"
        );
        // A screen reading that changes nothing, refused or outranked or
        // identical, leaves the stamp alone.
        assert!(!r.observe_screen(
            1,
            "claude",
            &screen_verdict(AgentRuntimeState::Idle, false),
            LATER,
        ));
        assert_eq!(r.agent(1).expect("agent").last_active_at_unix, Some(NOW));
        // An accepted screen reading stamps: fresh belief, first screen.
        let r2 = registry();
        r2.register(2, TerminalId::new("2"), mint_token(2));
        assert!(r2.observe_screen(
            2,
            "claude",
            &screen_verdict(AgentRuntimeState::Working, false),
            LATER,
        ));
        assert_eq!(
            r2.agent(2).expect("agent").last_active_at_unix,
            Some(LATER),
            "an accepted screen reading is activity"
        );
        // The same screen again: accepted but unchanged, stamp stays.
        assert!(!r2.observe_screen(
            2,
            "claude",
            &screen_verdict(AgentRuntimeState::Working, false),
            LATER + 1,
        ));
        assert_eq!(
            r2.agent(2).expect("agent").last_active_at_unix,
            Some(LATER),
            "an identical screen is not activity"
        );
        // Same leader again: no generation, no stamp.
        let me = Pid(std::process::id() as i32);
        r.note_foreground(1, Some(me), LATER).expect("a change");
        assert_eq!(
            r.agent(1).expect("agent").last_active_at_unix,
            Some(LATER),
            "a new generation is activity"
        );
        assert_eq!(r.note_foreground(1, Some(me), LATER + 1), None);
        assert_eq!(
            r.agent(1).expect("agent").last_active_at_unix,
            Some(LATER),
            "the same leader again is not activity"
        );
    }

    /// G8: settling an exit stamps the idle it synthesizes, through the
    /// acceptance rule like every other stamp.
    #[test]
    fn settling_an_exit_stamps_the_synthesized_idle() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        r.observe_hook(
            1,
            &TerminalId::new("1"),
            &token,
            AgentRuntimeState::Blocked,
            true,
            false,
            NOW,
        )
        .expect("applies");
        {
            // Called directly because process events are not injectable in a
            // unit test; the composition stamps the same value twice, so
            // there is no observable difference to pin through `apply_events`.
            let mut terminals = r.terminals.lock().unwrap();
            let agent = terminals.get_mut(&1).expect("agent");
            settle_exit(agent, 1, LATER);
        }
        let after = r.agent(1).expect("agent");
        assert_eq!(after.belief.state, AgentRuntimeState::Idle);
        assert_eq!(after.last_active_at_unix, Some(LATER));
    }

    /// Spawn seeding: creation counts as activity on both clocks, so a
    /// terminal that never produces an accepted observation still ages from
    /// a known point. Seeding never moves a live stamp.
    #[test]
    fn spawn_seeds_both_clocks_and_never_moves_a_live_stamp() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        assert_eq!(r.idle_since(1), None, "register alone stamps nothing");
        r.note_spawn(1, NOW);
        assert_eq!(r.idle_since(1), Some(NOW));
        // Live traffic moves the IO clock; the idle point follows the later.
        r.note_io(1, LATER);
        assert_eq!(r.idle_since(1), Some(LATER));
        // A second seed (e.g. a repeated call) never moves anything.
        r.note_spawn(1, LATER + 1000);
        assert_eq!(r.agent(1).expect("agent").last_active_at_unix, Some(NOW));
        assert_eq!(r.agent(1).expect("agent").last_io_unix, Some(LATER));
        assert_eq!(r.idle_since(1), Some(LATER));
        // Unknown terminal: silent no-op, never a panic.
        r.note_spawn(9, NOW);
        r.note_io(9, NOW);
        assert_eq!(r.idle_since(9), None);
    }

    /// The reaper snapshot reads state, program, boundary, gate and clocks
    /// together: a boundary identity reads as no program but still vetoes.
    #[test]
    fn the_reap_snapshot_carries_boundary_gate_and_clocks_together() {
        let r = registry();
        let token = mint_token(1);
        r.register(1, TerminalId::new("1"), token.clone());
        r.note_spawn(1, NOW);
        let snap = r.reap_snapshot(1).expect("snapshot");
        assert_eq!(snap.state, AgentRuntimeState::Unknown);
        assert_eq!(snap.program, None);
        assert!(!snap.boundary);
        assert!(!snap.setup_gate);
        assert_eq!(snap.idle_since, Some(NOW));
        assert!(
            r.reap_snapshot(9).is_none(),
            "gone terminal has no snapshot"
        );
        assert!(r.master_of(1).is_none(), "no master attached in tests");
    }

    /// Forget clears every idle-time trace of the stream: shields, and edges
    /// on either end, and leaves the other terminals' alone.
    #[test]
    fn forget_clears_idle_time_state() {
        let r = registry();
        for stream in [1, 2] {
            r.register(
                stream,
                TerminalId::new(stream.to_string()),
                mint_token(stream),
            );
        }
        r.note_shield(1, NOW);
        r.note_shield(2, NOW);
        r.note_expectation(1, 2, NOW);
        assert!(r.shield_fresh(1, NOW + 10, 1800));
        assert_eq!(r.expectation_of(1), Some((2, NOW)));

        r.forget(1);
        assert!(!r.shield_fresh(1, NOW + 10, 1800));
        assert_eq!(r.expectation_of(1), None);
        // Terminal 2's shield survives: only the gone stream is cleared.
        assert!(r.shield_fresh(2, NOW + 10, 1800));
    }

    /// Edges live a day and not a second longer, swept lazily.
    #[test]
    fn expectations_expire_after_a_day() {
        let r = registry();
        r.note_expectation(1, 2, NOW);
        r.sweep_expectations(NOW + EXPECTATION_TTL_SECS);
        assert_eq!(r.expectation_of(1), Some((2, NOW)), "boundary keeps");
        r.sweep_expectations(NOW + EXPECTATION_TTL_SECS + 1);
        assert_eq!(r.expectation_of(1), None, "a day-old wait is over");
    }

    /// Shields veto while fresher than the timeout, then go quiet.
    #[test]
    fn shields_veto_while_fresh_only() {
        let r = registry();
        r.note_shield(1, NOW);
        assert!(r.shield_fresh(1, NOW + 1799, 1800));
        assert!(!r.shield_fresh(1, NOW + 1800, 1800), "boundary frees");
        assert!(!r.shield_fresh(9, NOW, 1800), "unknown stream unshielded");
    }

    /// An admitted focus event shields its own tab: the event clock is the
    /// shield clock, no extra parameter to get wrong.
    #[test]
    fn an_admitted_focus_event_shields_its_own_tab() {
        let r = registry();
        r.register(1, TerminalId::new("1"), mint_token(1));
        r.push_focus_event(
            1,
            crate::control::FocusEvent {
                kind: "tool".into(),
                label: "Read foo.rs".into(),
                at_unix: NOW,
            },
        );
        assert!(r.shield_fresh(1, NOW + 10, 1800));
        assert!(!r.shield_fresh(2, NOW + 10, 1800), "never cross-terminal");
    }

    /// A failure its hook explained is the newest word until anything follows it, and never
    /// the activity: a resumed agent does not keep saying why it once stopped.
    #[test]
    fn a_failure_is_said_until_anything_follows_it() {
        let r = registry();
        let event = |kind: &str, label: &str, at_unix| crate::control::FocusEvent {
            kind: kind.into(),
            label: label.into(),
            at_unix,
        };
        r.push_focus_event(1, event("tool", "Bash cargo test", NOW));
        assert_eq!(r.failure(1), None);
        r.push_focus_event(
            1,
            event("failed", "usage limit reached, resets 5pm", NOW + 1),
        );
        assert_eq!(
            r.failure(1).as_deref(),
            Some("usage limit reached, resets 5pm")
        );
        assert_eq!(r.activity(1), None, "the failure is not a tool label");
        // A quota resume waiting for Enter: a label-less blocked after it.
        r.push_focus_event(1, event("blocked", "", NOW + 2));
        assert_eq!(r.failure(1), None);
        assert_eq!(r.activity(1), None, "no older tool label resurfaces");
        r.push_focus_event(1, event("user", "go on", NOW + 3));
        assert_eq!(r.activity(1).as_deref(), Some("thinking"));
        // A failure no hook explained says nothing of its own.
        r.push_focus_event(2, event("failed", "", NOW));
        assert_eq!(r.failure(2), None);
    }

    /// A prompt head starting with `<` is a harness message, never a goal: the request
    /// before it stays the one a begin names its task after.
    #[test]
    fn a_harness_message_is_not_kept_as_the_prompt() {
        let r = registry();
        let user = |label: &str, at_unix| crate::control::FocusEvent {
            kind: "user".into(),
            label: label.into(),
            at_unix,
        };
        r.push_focus_event(1, user("make greet shout", NOW));
        r.push_focus_event(1, user("<task-notification> agent finished", NOW + 1));
        r.push_focus_event(1, user("  <command-name>/clear", NOW + 2));
        assert_eq!(r.last_prompt(1), Some(("make greet shout".into(), NOW)));
        r.push_focus_event(
            1,
            user("<pasted_content id=\"3386\"> the owner said", NOW + 3),
        );
        r.push_focus_event(1, user("<agent-message from=\"a97\"> report", NOW + 4));
        assert_eq!(r.last_prompt(1), Some(("make greet shout".into(), NOW)));
        r.push_focus_event(2, user("<system-reminder>", NOW));
        assert_eq!(r.last_prompt(2), None);
        r.push_focus_event(3, user("<Header> overlaps the nav", NOW));
        assert_eq!(
            r.last_prompt(3),
            Some(("<Header> overlaps the nav".into(), NOW)),
            "a request that only starts with < is the person's"
        );
    }

    /// An explicit close is marked once and taken once: a repeat close does not
    /// own the mark, and the teardown's take leaves nothing behind.
    #[test]
    fn an_explicit_close_is_marked_once_and_taken_once() {
        let r = registry();
        assert!(r.mark_closed(5), "first close sets the mark");
        assert!(!r.mark_closed(5), "a repeat close finds it set");
        assert!(r.is_closed(5));
        assert!(r.take_closed(5));
        assert!(!r.take_closed(5), "taken once");
        assert!(!r.is_closed(5));
    }

    /// A command's end is kept only after its start, and a terminal printing marks in a loop
    /// costs its watchers one announcement for the window, not one per mark.
    #[tokio::test]
    async fn shell_marks_keep_the_last_command_and_announce_once_a_window() {
        use qoop_terminal::ShellMark::{Finished, Started};
        let r = registry();
        let mut changes = r.subscribe();
        r.note_shell(3, Finished(Some(1)), 100);
        assert_eq!(r.command(3), None, "an end with no start ends nothing");
        for _ in 0..500 {
            r.note_shell(3, Started, 100);
            r.note_shell(3, Finished(Some(2)), 101);
        }
        let last = r.command(3).expect("a command ended");
        assert_eq!(
            (last.exit, last.ended_at, last.agent),
            (Some(2), 101, false)
        );
        tokio::time::sleep(TASKS_WINDOW + std::time::Duration::from_millis(200)).await;
        assert_eq!(changes.try_recv().ok(), Some(3));
        assert!(
            changes.try_recv().is_err(),
            "one announcement for the flood"
        );
        r.forget(3);
        assert_eq!(r.command(3), None);
    }

    /// The same kind typing on is news once per window, a new kind at once.
    #[tokio::test]
    async fn typing_is_news_once_a_window_and_on_a_change_of_kind() {
        let r = registry();
        for at in 0..4 {
            r.note_person(2, b"a", false, "phone", 1_000 + at);
        }
        let typed = r.typed_by(2).expect("typed");
        assert_eq!((typed.kind.as_str(), typed.at), ("phone", 1_003));
        assert_eq!(
            r.typed_by.lock().unwrap()[&2].2,
            1_000,
            "told once in the window"
        );
        r.note_person(2, b"a", false, "phone", 1_000 + TYPING_NEWS_SECS);
        assert_eq!(r.typed_by.lock().unwrap()[&2].2, 1_000 + TYPING_NEWS_SECS);
        r.note_person(2, b"a", false, "computer", 1_006);
        assert_eq!(
            r.typed_by.lock().unwrap()[&2].2,
            1_006,
            "a new kind is news"
        );
        r.note_person(2, b"[I", false, "phone", 1_007);
        assert_eq!(
            r.typed_by(2).unwrap().kind,
            "computer",
            "a focus report is no key"
        );
    }
}
