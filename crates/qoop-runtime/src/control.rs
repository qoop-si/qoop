//! The control channel: workspace and terminal lifecycle.
//!
//! Every request carries a client-chosen `id` and every response echoes it. That is what
//! makes a retry after an ambiguous failure safe to send: the client can tell the answer to
//! its own question from the answer to somebody else's, and a daemon that has already done
//! the work can say so instead of doing it twice.
//!
//! The shape is request and response rather than fire and forget because ADR-005's second
//! rule requires that a create be acknowledged only once it is durable. A message with no
//! reply cannot carry that promise.

use qoop_parsed::redact;
use serde::{Deserialize, Serialize};

/// A terminal is addressed by the number that travels in a frame's `stream` field.
pub type TerminalStream = u32;

/// Where in a space's order a moved tab goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// Just before this tab.
    Before(TerminalStream),
    /// After every live tab of the space.
    End,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum ControlRequest {
    /// Start a terminal. `cwd` is where the shell starts; `None` means the space's folder, or
    /// the daemon's own directory when it has none.
    CreateTerminal {
        id: String,
        cwd: Option<String>,
        /// Which workspace to put it in. `None` means the one the daemon opened, which is
        /// what a client that does not know about workspaces means.
        #[serde(default)]
        workspace: Option<i64>,
        /// What a person called it, when they were asked.
        ///
        /// `None` means nobody chose one and the tab is named after whatever is running in
        /// it, which is the right answer for a terminal somebody opened in a hurry. A name
        /// outlives the program, so a tab called `release` stays `release` while it runs a
        /// shell, then cargo, then an agent.
        #[serde(default)]
        name: Option<String>,
    },
    /// Give a terminal a different name, or take its name away.
    ///
    /// A name and not a rename of the program: what is being changed is what a person
    /// calls this terminal, which is the thing that outlives whatever is running in it.
    RenameTerminal {
        id: String,
        terminal: TerminalStream,
        /// `None` gives the terminal back to its program's name.
        name: Option<String>,
    },
    /// Call the conversation in a terminal something else here, or with `None` give it
    /// back the title its agent gave it.
    ///
    /// Keyed by the agent's own id for the conversation, so the name follows it through a
    /// sleep and a restart. Never written into the agent's storage: it is what this
    /// machine calls the conversation, and every client reads it off `AgentRow::agent_title`.
    /// Refused for a terminal whose agent has not said which conversation it is in.
    RenameSession {
        id: String,
        terminal: TerminalStream,
        title: Option<String>,
    },
    /// Put a terminal in a workspace, at `place` in its order.
    ///
    /// Into another workspace a pane leaves the split it was in and the rest of that split
    /// stays. Within its own workspace it is a reorder: the tab moves with its split, and
    /// only a split's first pane can move it. Refused for a sleeping space on either side: a
    /// sleeping tab has nothing running to move, and one moved into a sleep would be running
    /// where nothing may run.
    ///
    /// Without a `place`, the request older clients send: the end of another workspace's
    /// tabs, and nothing at all in its own.
    MoveTerminal {
        id: String,
        terminal: TerminalStream,
        workspace: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<Place>,
        /// Within its own workspace, a pane taken out of its split for a tab of its own at
        /// `place`, whichever pane of the split it is. Absent, a split's first pane moves
        /// the whole split.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        leave_split: bool,
    },
    /// Give a workspace a different name.
    /// Rows of a terminal's scrollback, so a person can read what has gone past.
    ///
    /// Read from what was written to disk rather than from the engine, which is what
    /// ADR-003 decided: the engine keeps a thousand rows of cells and the disk keeps rows
    /// of text, and a person scrolling back wants the second.
    Scrollback {
        id: String,
        terminal: u32,
        /// How far back the first row wanted is, counted from the newest row written.
        ///
        /// Counted from the newest and not from the oldest, because a client asking to
        /// see what just went past knows how far back it wants to look and does not know
        /// how much there is: asking from the oldest end would need a round trip to find
        /// out how many rows exist before the first useful question could be asked.
        up: usize,
        rows: usize,
    },
    /// A page of the chat of the agent in a terminal, parsed from the agent's own session
    /// file by the daemon that owns the disk: the newest `limit` items older than the
    /// newest `skip`, in order. `revision` (always below 2^53, so a JavaScript number holds it
    /// exactly) is the one the client's last page carried; when
    /// it is not the current one the file has changed, `skip` means nothing any more, and
    /// the answer is the newest page with `reset` set.
    ///
    /// Answered for any client and any terminal by number, like `Scrollback`: whoever may
    /// read a terminal's screen may read its chat. Refused with a short reason code in
    /// `Failed`: `no_session` (the agent has not said which session it is in, or its file
    /// is not there yet), `not_agent` (a shell or any other program), `too_large` (a
    /// session the view does not read, use the terminal), `unavailable` (no such terminal,
    /// or the disk did not answer in time). An older daemon answers `unknown variant`.
    Messages {
        id: String,
        terminal: TerminalStream,
        skip: u32,
        limit: u32,
        #[serde(default)]
        revision: Option<u64>,
    },
    /// The full input and output of one tool call listed by `Messages`, each cut at
    /// `max_bytes` (64 KiB when absent, never more than 1 MiB), with secrets masked. Same
    /// authorization and reason codes as `Messages`; `no_session` also when the call is
    /// not in the file.
    MessageDetail {
        id: String,
        terminal: TerminalStream,
        tool_id: String,
        #[serde(default)]
        max_bytes: Option<u32>,
    },
    /// A page of the chat of one subagent of a terminal's agent, answered as `Messages`:
    /// `child` is the id a `subagent` item carries. Same paging, authorization and reason codes
    /// as `Messages`; `no_session` also when `child` is not a subagent of the terminal's own
    /// session. An older daemon answers `unknown variant`, never the terminal's own chat.
    SubagentMessages {
        id: String,
        terminal: TerminalStream,
        child: String,
        skip: u32,
        limit: u32,
        #[serde(default)]
        revision: Option<u64>,
    },
    /// `MessageDetail` for a tool call in a subagent's chat, answered as `MessageDetail`.
    SubagentDetail {
        id: String,
        terminal: TerminalStream,
        child: String,
        tool_id: String,
        #[serde(default)]
        max_bytes: Option<u32>,
    },
    /// Say something to one subagent or teammate of a terminal's agent. Claude has no input
    /// path into a subagent, so the words go to its lead, typed as the prompt
    /// `Tell <name>: <text>` (`<name>` is the child's own, from its `agent-<child>.meta.json`,
    /// else `subagent <child>`), which the lead passes on with `SendMessage`. `child` is the id
    /// a `subagent` item carries, `text` is cleaned to one line of at most 400 characters.
    /// Answered `SubagentSent` once the line and its Enter are typed.
    ///
    /// Refused with a short reason code in `Failed`, nothing typed: `unavailable` (no such
    /// terminal), `not_agent` (a shell or any other program), `no_session` (the agent has said
    /// no session, or `child` is not a subagent of the terminal's own session), `empty` (no
    /// text left once cleaned), `too_long` (over 400 characters), `person_typing` (a person is
    /// at that terminal, as `PersonAt` says: ask again later), and `trust`, `blocked` or
    /// `sleeping` (the lead cannot take a prompt now). An older daemon answers `unknown variant`.
    SubagentSend {
        id: String,
        terminal: TerminalStream,
        child: String,
        text: String,
    },
    /// Answer the agent's own menu with the option `key` (or `Submit`), the menu a row showed
    /// with `seal` (`AgentMenu::seal`). The daemon types the keys only if that agent, in
    /// `generation`, is still blocked on the same menu on its screen now, and works them out
    /// from that screen, as the input of the person who asked. Answered `MenuAnswered`.
    /// Refused with a short code in `Failed`, nothing typed: `already_answered` (anything
    /// changed, or the screen has not been read since the last keys), `busy` (keys still
    /// queued for the terminal: ask again), `no_such_answer` (a key the menu has not, or one
    /// of two digits), `not_a_person` (a program's connection). An older daemon answers
    /// `unknown variant`.
    AnswerMenu {
        id: String,
        terminal: TerminalStream,
        generation: Option<u64>,
        seal: u64,
        key: String,
    },
    /// Answer the agent's menu with words of the person's own, through its option `key`: one
    /// that tells the agent what to do instead (`MenuChoice::tell`) or its answer field
    /// (`MenuChoice::input`). The words are cleaned first (control characters dropped, newlines
    /// made spaces), at most 4000 characters. For `tell` the daemon types the key, waits up to
    /// 5 s for the agent to rest on its input row, then types the words and Enter; for `input`
    /// the key, the words and Enter. Answered `MenuAnswered`. Refused as `AnswerMenu` is, and
    /// with `no_text_field` (the key is neither), `empty`, `too_long`, or `not_at_input` (the
    /// key went but the agent did not come to its input row in time: no words typed). A
    /// daemon from before it answers `unknown variant`, with nothing typed.
    AnswerMenuText {
        id: String,
        terminal: TerminalStream,
        generation: Option<u64>,
        seal: u64,
        key: String,
        text: String,
    },
    /// Hand these agents' questions to qass: the daemon types one `hand-off` line for them
    /// into qass's terminal when qass takes words. Answered `Handed` with the terminals taken;
    /// a hand whose question has moved on, or whose tab qass leaves alone, is left out.
    /// Refused with `not_a_person`, `qass_not_running`, `not_watching`, `already_answered`
    /// (every hand moved on) or `skipped` (every hand left alone). An older daemon answers
    /// `unknown variant`.
    HandToQass {
        id: String,
        hands: Vec<Hand>,
    },
    /// Look for text in what has scrolled past, one bounded step at a time.
    ///
    /// A step and not a whole search, because a week of history is millions of rows and a
    /// scan of all of them is seconds of disk: the daemon looks until a time and a byte
    /// budget run out, then answers with where to carry on, so the person sees progress and
    /// a keystroke is never queued behind a scan. The rows are the ones `Scrollback` counts,
    /// from the oldest written.
    SearchScrollback {
        id: String,
        terminal: TerminalStream,
        query: String,
        /// The first row looked at. Clamped to the newest row there is.
        #[serde(default)]
        from: u64,
        /// Toward older rows rather than newer ones.
        #[serde(default)]
        backward: bool,
    },
    /// End this daemon, and with it every terminal it owns.
    ///
    /// A request rather than a signal, so the daemon tears its terminals down the way
    /// ADR-014 says to rather than leaving whatever a `SIGKILL` leaves, and so the caller
    /// is told it was heard. What is durable survives: the next start of this session
    /// brings back the same spaces and tabs.
    Shutdown {
        id: String,
    },
    RenameWorkspace {
        id: String,
        workspace: i64,
        name: String,
    },
    /// Pick a workspace's colour: one of the six space inks, or `None` for the one its id
    /// gives it. Answered `Renamed`, like the rename beside it, and announced to nobody
    /// either: another client sees it on its next list.
    SetWorkspaceInk {
        id: String,
        workspace: i64,
        ink: Option<u8>,
    },
    /// Say what the owner wants from the work in a workspace, one line; an empty text
    /// clears it. Answered `Renamed`, like the colour, and announced to nobody: clients see
    /// it on their next list.
    SetSpaceGoal {
        id: String,
        workspace: i64,
        goal: String,
    },
    /// Give a workspace its home: where a new tab in it starts when the request names no
    /// directory. Absolute and an existing directory, or refused. Answered `Renamed`, like
    /// the goal; clients see it on their next list.
    SetSpaceDir {
        id: String,
        workspace: i64,
        dir: String,
    },
    /// Give a space an account connection (GitHub, Slack, Linear) under `label`, change the
    /// one it has, or take it away (`change`). Widening (a connection the space did not have,
    /// or read to write) is refused from a process inside a qoop tab, so an agent cannot
    /// widen its own space by typing a command; narrowing is applied from anywhere.
    /// Answered `Renamed`, like the goal; clients see it on their next list, `qoop mcp` on
    /// its next `McpScope`.
    SetSpaceConnection {
        id: String,
        workspace: i64,
        connection: String,
        label: String,
        provider: String,
        /// The account the connection reaches (`qoopsy`, `qoop.slack.com`), as the hub names
        /// it, for the space's settings to show. Absent keeps the one the space has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        /// Required, with no default: a client that left it out would otherwise remove or
        /// widen something it never named.
        change: ConnectionChange,
    },
    /// The space the asking process runs in, from the kernel: its parent chain up to the
    /// shell of a live tab, never anything it says. With it, that space's connections. What
    /// `qoop mcp` asks to know which tools an agent gets. Answered `McpScope`.
    McpScope {
        id: String,
    },
    /// How one of a space's connections is doing, as `qoop mcp` found it: `ready` clears a
    /// problem, `unreachable` or `expired` says one. Kept in the daemon's memory with the
    /// moment the daemon first heard it, and shown with the space's connections. Accepted only
    /// from a process placed in a tab of that space or outside every tab, so an agent cannot
    /// mark another space's connection. Answered `Renamed`.
    ConnectionHealth {
        id: String,
        workspace: i64,
        connection: String,
        health: Health,
    },
    /// Put a workspace just before `before` in the list, or last. Answered `Renamed`, like
    /// the colour; the list is read again by whoever asked, and by the others at their next
    /// listing.
    MoveWorkspace {
        id: String,
        workspace: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<i64>,
    },
    /// Keep a space awake, or with `terminal` one pane of it: idle sleep passes it by. A
    /// sleep a person asks for still sleeps it. Answered `Renamed`, like the colour; a pane's
    /// change is announced, so every client redraws its row.
    SetKeepAwake {
        id: String,
        workspace: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<u32>,
        on: bool,
    },
    /// Have qass leave a space alone, or with `terminal` one pane of it: the watcher says
    /// nothing about it and qass's own commands refuse it. Refused for the qass space and
    /// qass's own tab. Answered `Renamed`, like keep awake; the change is announced, so every
    /// client and the phone redraw the rows.
    SetQassSkip {
        id: String,
        workspace: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<u32>,
        on: bool,
    },
    /// Park a terminal's agent to answer later, or take it back: a person read its reply and
    /// set it aside, or the agent itself (`qoop park`, inside its own turn: the row reads parked once
    /// the turn ends). Refused for a terminal that is no agent. Answered `Renamed`, like keep awake; the
    /// change is announced, so every client and the phone redraw the row.
    SetParked {
        id: String,
        terminal: u32,
        on: bool,
    },
    /// End a terminal and everything it contains, per ADR-014.
    CloseTerminal {
        id: String,
        terminal: TerminalStream,
    },
    ListTerminals {
        id: String,
    },
    /// The workspaces this daemon holds, for a client that shows more than one.
    ListWorkspaces {
        id: String,
    },
    /// Start a workspace. Terminals are created in one, and a client that shows several
    /// needs a way to make the next one.
    CreateWorkspace {
        id: String,
        name: String,
    },
    /// Drop an empty workspace from the list.
    ///
    /// Only an empty one: a workspace that still holds terminals is refused, and so is
    /// the session's default, which is where a client that names no workspace lands.
    /// There is no "close and move its terminals" form: moving terminals between
    /// workspaces does not exist, so closing a full workspace would have to end them,
    /// and ending somebody's terminals as a side effect of tidying a list is not a
    /// trade this protocol makes.
    CloseWorkspace {
        id: String,
        workspace: i64,
    },
    /// Put a tab to sleep, or every tab of a workspace: what sleeps ends, its rows stay,
    /// and nothing of it runs until it wakes.
    ///
    /// A tab sleeps whole, every pane of its split with it, or not at all: one that could
    /// not come back as it is (a command running, an agent busy or not yet telling its
    /// conversation) stays awake. A job in the background does not: this request is a
    /// person's, so the jobs of that tab's own process tree are ended, counted for the agent
    /// that wakes, and said in the answer (`ended_jobs`). The daemon's own sleeps (idle)
    /// keep a job in the background as a reason to stay awake. With `terminal`, that tab (any
    /// of its panes names it), which must be in `workspace`. Without, every awake tab of
    /// the workspace, each on its own: the answer says which stayed awake and why, and a
    /// `Failed` means none slept.
    SleepWorkspace {
        id: String,
        workspace: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
    },
    /// Bring sleeping tabs back: the same numbers, names and directories, and each agent
    /// resumed into its own conversation. With `terminal`, that tab; else every sleeping
    /// tab of `workspace`; with neither, the tab that went to sleep last.
    WakeWorkspace {
        id: String,
        #[serde(default)]
        workspace: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
    },
    /// The index a client draws: one row per terminal, with who is in it.
    ///
    /// Separate from `ListTerminals` rather than an extra field on it, because the two
    /// answer different questions and have different costs: a client that only needs the
    /// stream numbers should not pay for a read of every terminal's foreground process.
    ListAgents {
        id: String,
    },
    /// The rows of these terminals only, written as `ListAgents` writes them and answered as
    /// `Agents` (no splits): what a client that keeps the index reads on `AgentChanged`, one
    /// row rather than every row, over a metered link. A terminal gone is left out. An older
    /// daemon refuses it as an unknown variant, and the client lists them all instead.
    AgentRows {
        id: String,
        terminals: Vec<TerminalStream>,
    },
    /// Show this terminal in every attached interface, the way a click on its row does.
    /// What a notch or another launcher sends so that picking an agent there lands on it.
    Focus {
        id: String,
        terminal: TerminalStream,
        /// Zoom the terminal in its tab (`true`) or show its tab unzoomed (`false`) once shown.
        /// Absent, the zoom is left as it is: what every sender before it meant, and what an
        /// older interface does with it, the field being unknown there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom: Option<bool>,
    },
    /// What an interface before `Seen` sent: the terminals it counted as news. Taken and
    /// ignored, since the daemon decides done itself (`AgentRow::status`).
    News {
        id: String,
        terminals: Vec<TerminalStream>,
    },
    /// A person has looked at this terminal's finish: the client in front of them showed it
    /// (seen rule: the terminal on screen, the window or app in front, their input in the
    /// last minute, held a moment). `stop` names the finish they saw (`AgentRow::stop`), so a
    /// look at an older one never clears a newer; without it, the current one. Only from a
    /// person's interface. Answered `NewsNoted`.
    Seen {
        id: String,
        terminal: TerminalStream,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<String>,
    },
    /// A person is done with this terminal's wait (Done on its Inbox item): while the agent stands
    /// where it did (the same stop, no new dialog or failure), a task stage that waits on them, a
    /// dialog on screen or a failure no longer makes its row need them (a dialog or a failure reads
    /// idle), so it leaves every Inbox; its next turn end, a new dialog or failure, or an open
    /// question brings it back, and the task is untouched. `stop` as in `Seen`. Only from a person's interface. Answered `NewsNoted`.
    PutAway {
        id: String,
        terminal: TerminalStream,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<String>,
    },
    /// Receive renders for these terminals. Subscribing to a terminal twice is not an
    /// error and does not double the traffic: the set is a set.
    Subscribe {
        id: String,
        terminals: Vec<TerminalStream>,
    },
    Unsubscribe {
        id: String,
        terminals: Vec<TerminalStream>,
    },
    /// Ask the current owner to hand over the terminal's geometry.
    ///
    /// A request, not a claim. ADR-007 has no timeout that moves ownership, because a
    /// silent owner is not an absent one: the desktop client whose user stepped away still
    /// has the window the geometry belongs to. The owner answers, or nothing happens.
    RequestOwnership {
        id: String,
        terminal: TerminalStream,
    },
    /// The owner's answer. Sent by the owner, about a request it was told of.
    GrantOwnership {
        id: String,
        terminal: TerminalStream,
        to: String,
    },
    /// A hook or plugin inside the terminal reports the agent's state.
    ///
    /// An arrival, like output: frequent, not journalled, and never replayed. The
    /// daemon admits it through the same token and generation check as any other
    /// claim, then assigns its own sequence number. `clock` is the hook's wall
    /// time, advisory only: it is never copied into the observation's sequence,
    /// because a wall clock is not a counter and would let one source's numbers
    /// dwarf every other source's forever.
    ReportAgentState {
        id: String,
        terminal: TerminalStream,
        token: String,
        /// `starting`, `idle`, `working`, `blocked`, `done`, `failed`, `unknown`.
        state: String,
        #[serde(default)]
        visible_blocker: bool,
        #[serde(default)]
        visible_idle: bool,
        #[serde(default)]
        visible_working: bool,
        /// Wall-clock nanos from the hook. Advisory only, see above.
        #[serde(default)]
        clock: u64,
        /// The agent's own id for this conversation, when its hook knows one.
        ///
        /// What turns a restart into the same conversation rather than the newest one in
        /// the directory: two agents working in one repository both answer to "the newest
        /// one", and only one of them is right. Optional and defaulted, because most hooks
        /// do not report it and a daemon that predates the field ignores it.
        #[serde(default)]
        session: Option<String>,
        /// What happened, as a closed kind: `user`, `tool`, `blocked`, `done`, `failed`.
        ///
        /// Display only: it never enters the belief, the push payload or the
        /// store. Absent or outside the closed set means "a state report with
        /// nothing to show", and the daemon records nothing. Defaulted so
        /// reports from older hooks parse without it.
        #[serde(default)]
        event: Option<String>,
        /// One line saying what the event was: a tool name with its file-ish
        /// argument, or the head of the user's prompt. Cut to 120 characters
        /// by the daemon. Display only, like `event`: never journalled, never
        /// pushed, never observed. An event without a label is a kind with no
        /// words; a label without an event is refused by the CLI.
        #[serde(default)]
        label: Option<String>,
        /// A turn end's closing words, for the owner's card only: the paragraph before the
        /// last and the last, a blank line between, each whole up to the hook's cut. The
        /// question reading still judges `label`. Masked before a card holds it; never
        /// journalled or pushed. Absent from older hooks.
        /// Boxed: a report is the commonest request, and the field must not grow every one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        said: Option<Box<str>>,
        /// The agent whose hook sent this (`claude`, `codex`, ...). A report from another
        /// agent than the terminal's own is refused: an agent the terminal's agent started (Claude
        /// running `codex exec` as a reviewer) inherits the terminal and its token, and would
        /// otherwise speak for it. Absent (an older hook) is admitted as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// Re-read user agent-detection overrides from the config directory.
    ///
    /// Answered live from the files on disk, never journalled: replaying an
    /// old answer would lie about what the files say now.
    ReloadAgentManifests {
        id: String,
    },
    /// A hook or plugin inside the terminal reports the agent's own id for
    /// its conversation, without claiming a state.
    ///
    /// The session-only half of `ReportAgentState`: a third-party agent that
    /// knows its conversation but has no lifecycle event to map still needs
    /// to say which conversation a restart should come back to. Admitted
    /// through the same token and generation check, recorded in the same
    /// store, and answered with the same `AgentStateReported`. Never
    /// journalled and never an observation: the belief is untouched, so this
    /// cannot change what the index shows, only where a resume returns.
    ReportAgentSession {
        id: String,
        terminal: TerminalStream,
        token: String,
        /// The agent's own id for this conversation. Empty is refused: there
        /// is nothing to record, and silence must not clear what is there.
        session: String,
        /// The agent whose hook sent this, as in `ReportAgentState`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// A hook or plugin inside the terminal says a sub-agent started or ended, or which ones
    /// run now. Never a state report and never journalled: the agent's own state is left
    /// alone, and the row only counts them. Admitted through the same token check as
    /// `ReportAgentSession`.
    ReportSubagents {
        id: String,
        terminal: TerminalStream,
        token: String,
        change: SubagentChange,
        /// The agent whose hook sent this, as in `ReportAgentState`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// The focus events a terminal's hooks have reported.
    ///
    /// Answered from the daemon's memory, never from disk: events are
    /// arrivals like state reports, journalled nowhere and replayed never.
    /// `last_n` is capped by the daemon like scrollback rows.
    ListFocusEvents {
        id: String,
        terminal: TerminalStream,
        last_n: usize,
    },
    /// Add a machine to the interface, and keep it: its spaces are listed from now on.
    ///
    /// Answered by the interface's own connection to its daemons, never by a daemon: a
    /// daemon has no business opening ssh connections on a client's behalf. A machine with
    /// no qoop is answered `RemoteMissing` rather than added.
    ConnectRemote {
        id: String,
        target: String,
    },
    /// Put this version of qoop on a machine that has none, into `~/.local/bin` over ssh.
    /// Answered by the interface's connection, like `ConnectRemote`; it never replaces a
    /// qoop that is already there.
    InstallRemote {
        id: String,
        target: String,
    },
    /// The foreground and background of the terminal a person is looking at, as the
    /// interface read them from it, so a program inside that asks for them (`OSC 10 ?`,
    /// `OSC 11 ?`) learns the real ones and picks a readable palette.
    ///
    /// Three bytes each and nothing else, so this can never carry anything to a child
    /// but an answer the engine formats itself. One pair for the whole daemon: the
    /// latest client to report wins, which with two windows on different backgrounds
    /// is the one the person most recently came back to.
    HostColors {
        id: String,
        fg: [u8; 3],
        bg: [u8; 3],
    },
    /// Keep a file sent from another device (a picture attached on the phone) for a
    /// program here to read, and answer where it is.
    ///
    /// Written 0600 into the session's own `uploads/` under a name the daemon makes, so
    /// nothing the sender says reaches the path. Never typed anywhere: the sender pastes
    /// the path on the terminal channel, with the authority of any keystroke.
    SaveUpload {
        id: String,
        /// The picture's kind, as its extension (`daemon::UPLOAD_KINDS`).
        ext: String,
        /// The bytes, as standard base64.
        data: String,
        /// The tab the picture is for. Only the interface's mux reads it, to send a picture
        /// for a remote tab to the daemon that runs the tab; a daemon ignores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<u32>,
    },
    /// Borrow a microphone for a program in `terminal` (qoop's `arecord`): answered
    /// `Listening`, then `Heard` with what it hears until this connection goes. A `probe`
    /// only asks whether an interface that lends one is attached. See `microphone`.
    Listen {
        id: String,
        terminal: u32,
        #[serde(default)]
        probe: bool,
        /// `terminal`'s own token (`QOOP_TOKEN`): only a program in that tab may ask.
        #[serde(default)]
        token: String,
    },
    /// Record one tab's split tree, so a restart or a new client brings the panes back
    /// as one tab rather than as a tab each.
    ///
    /// The tree replaces every stored tree that shares a terminal with it, which is
    /// what moves a tree under a new first pane and what clears one: a single `Leaf`
    /// stores nothing and removes the tree that held it. Answered once durable.
    SetSplit {
        id: String,
        tree: Pane,
    },
    /// Move onto the qoop now on disk, `version`, at the first moment nothing here is
    /// working: every awake tab is one a sleep would take (a shell at its prompt, or an
    /// agent idle in a conversation it has named), and no agent waits on another.
    ///
    /// Refused when the binary this daemon started from does not say it is `version`.
    /// Otherwise the daemon waits, as long as it takes, and the awake tabs come back on the
    /// new binary with the same numbers, each agent resumed into its own conversation; a tab
    /// asleep stays asleep. Asking again while it waits is answered with what it is waiting
    /// on.
    ///
    /// `keep_tabs` and `quiet` are for a move nobody asked for by hand. `keep_tabs`: never end
    /// a tab, so the daemon moves only when it can hand every tab over live. `quiet`: move
    /// only with no client connected, since a live move cuts every client's connection. Asked
    /// again while it waits, a later ask can only weaken them. A daemon from before them
    /// ignores both, which is why a sender checks the version it runs first.
    ///
    /// `same_version`: a build that says the version this daemon runs is one to move onto too,
    /// which is what `qoop restart` asks after an install between two releases. A daemon from
    /// before it answers that it is already there and moves nothing.
    RestartWhenSafe {
        id: String,
        version: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep_tabs: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        quiet: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        same_version: bool,
    },
    /// Whether a newer qoop than this daemon runs is on disk: the version it could move onto,
    /// answered as `UpdateState`. Read only, and what the foot of the interface and the
    /// phone ask every half minute or so. A daemon from before it answers `unknown variant`.
    UpdateState {
        id: String,
    },
    /// This machine's sleep settings, read or changed: `[sleep] idle_minutes` and
    /// `[daemon] exit_when_asleep` in its `config.toml`, the file `qoop settings` edits. With
    /// neither field it is a read; with one or both it writes them in one rewrite of the file
    /// and answers what the file now says. Setting a value never sleeps or ends anything: the
    /// idle pass that follows vets every tab as it always does. A daemon from before it answers
    /// `unknown variant`.
    SleepSettings {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_minutes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_when_asleep: Option<bool>,
    },
    /// Whether qass watches the agents, read or set: with `on` it turns the owner's switch
    /// (qass's `watch` file) and answers what it now is. Turned on, the daemon types one line
    /// into qass's tab so it starts its watcher again. A daemon from before it answers
    /// `unknown variant`.
    QassWatch {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<bool>,
    },
    /// This machine's pet as rectangles to draw, answered `Pet`: what a window shows beside
    /// another machine's name, asked through `Via`. A daemon from before it answers `unknown
    /// variant`, and the window draws no pet.
    Pet {
        id: String,
    },
    /// For an interface's mux only: send `request` to the machine `workspace` is on, for a
    /// request that names no terminal or space of its own (`ScheduleRead`, `SleepSettings`,
    /// `QassWatch`). The mux forwards the inner request unchanged, so the answer carries the
    /// inner request's id. A daemon never serves it: reached directly, it answers `unknown
    /// variant`, as a daemon from before it does.
    Via {
        id: String,
        workspace: i64,
        request: Box<ControlRequest>,
    },
    /// Usage counts (ADR-023). `Status` looks at the conditions and acts on them now, `Show`
    /// answers every day not yet sent as it would be sent, `Off` stops counting and any send at
    /// once and deletes the counts, the id and the notice mark, `On` lifts an `Off`. `On` is
    /// refused to a terminal's token and to the phone: an agent does not undo the owner's off
    /// (a guard, not a boundary). A daemon from before it answers `unknown variant`.
    Telemetry {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        action: TelemetryOp,
    },
    /// Until when a person is at a terminal (an unsent draft there), so another sender
    /// does not type over it. A daemon from before it answers `unknown variant`.
    PersonAt {
        id: String,
        terminal: TerminalStream,
    },
    /// Write to a task: open one, move it, record its plan, evidence or done claim, or
    /// close it.
    ///
    /// `task` names one directly, which any client of this socket may do (the socket is the
    /// owner's own). Without it, the target is the open task of `terminal`, which must come
    /// with that terminal's token, checked like a hook report. `Close` always names its task.
    TaskWrite {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<i64>,
        action: TaskOp,
    },
    /// Read tasks: one by `task` (or the open one of `terminal`, with its token) with its
    /// events newest first, older than `before` when given; with neither, every open task.
    /// A board item named by `task` comes with its card (`Tasks::item`). `board` asks for
    /// the board too (`Tasks::items`), which a daemon from before it never answers.
    TaskRead {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        board: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<i64>,
        /// Also take what a restart ended of this terminal's background work, once, into
        /// `Tasks::lost_background`: `qoop task rules` at a session start asks, nothing else
        /// does. Needs `terminal` with its token. A daemon from before it ignores the key.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        lost: bool,
    },
    /// Write to the owner's question inbox. `Add` and `Close` come from qass, with the token
    /// of a terminal in qass's own space; `Answer` and `Dismiss` are the owner's, from a
    /// client that speaks for no terminal, and are refused to any terminal's token.
    AskWrite {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        action: AskOp,
    },
    /// What the conversation in `terminal` left him unanswered (the agent's own questions
    /// set aside after a day, or when its tab or agent ended), told once: answered as `Asks`
    /// with them in `ended`, oldest first, and never again. From the terminal, with its token;
    /// nothing in qass's own space. A daemon from before it answers `unknown variant`.
    AskLeft {
        id: String,
        terminal: TerminalStream,
        token: String,
    },
    /// The cards waiting for the owner and the last few that ended, answered as `Asks`.
    AskRead {
        id: String,
        /// Every card that ended in the last 14 days (up to 200), not the last five: what qass
        /// reconciles its notes against.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
    },
    /// What qass did on its own since `since` (unix seconds, at most 7 days back), answered
    /// `QassActs`: its prompts to agents, the cards it closed, the tasks it verified. Read on
    /// the home daemon only: its acts on a remote's agents are recorded here.
    QassActs {
        id: String,
        since: i64,
    },
    /// Put a result on the owner's phone (`qoop show`): `target` is an absolute file path or
    /// an `http`/`https` url, sent with the token of the terminal whose agent shows it.
    /// Answered `ShowWritten`.
    ShowWrite {
        id: String,
        terminal: u32,
        token: String,
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Whether this machine is running out of disk or memory, answered as `Pressure`. Read
    /// only; the daemon says `PressureChanged` when the answer moves. A daemon from before it
    /// answers `unknown variant`.
    PressureRead {
        id: String,
    },
    /// The newest results shown, answered as `Shows`.
    ShowRead {
        id: String,
    },
    /// The newest agent sessions on this computer a person typed into, whoever started them,
    /// answered as `AgentSessions`. `dirs` empty: every directory, else the ones in or under
    /// one of them; a range (epoch ms, `[from_ms, to_ms)`) keeps the sessions active in it.
    AgentSessions {
        id: String,
        #[serde(default)]
        dirs: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_ms: Option<i64>,
        limit: u32,
    },
    /// Tokens, prompts and sessions per day for the last `days` days, in a zone
    /// `tz_offset_min` minutes east of UTC, answered as `AgentActivity`.
    AgentActivity {
        id: String,
        days: u32,
        #[serde(default)]
        tz_offset_min: i32,
    },
    /// Up to `len` bytes (cut at [`SHOW_CHUNK`]) of a shown file from `offset`, answered as
    /// `ShowChunk`. Only the path recorded for that show is read.
    ShowFetch {
        id: String,
        show: u64,
        offset: u64,
        len: u32,
    },
    /// Open a byte tunnel to the Mac's own `localhost:<port>` of a shown loopback url,
    /// answered `TunnelOpened`. `conn` is the phone's number for the connection, rising and
    /// never reused. The bytes ride the Blob channel with `conn` as the stream, every frame
    /// END-flagged and at most [`BLOB_MOST`] bytes; an empty frame ends that side. The
    /// tunnel lives as long as the connection that asked.
    TunnelOpen {
        id: String,
        show: u64,
        conn: u32,
    },
    /// What `terminal`'s checkout changed against its default branch, answered `Changes`.
    Changes {
        id: String,
        terminal: u32,
    },
    /// Record a path or url the owner tapped in `terminal`'s chat (the phone's own): an
    /// absolute, `~` or relative path (under the terminal's folder) to a file the phone can
    /// view, or an `http`/`https` url. Answered `Shows` with that one show, which `ShowFetch`
    /// and `TunnelOpen` take by its id; it is not listed by `ShowRead`. `auto` is a load
    /// nobody tapped, refused outside the terminal's folder, `/tmp` and `$TMPDIR`.
    ShowOpen {
        id: String,
        terminal: u32,
        target: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto: bool,
    },
    /// Add, edit, pause, resume, remove, run or complete a schedule, cancel its next run, or
    /// report how a run went (`qoop schedule`).
    /// A write from a terminal carries its token and is refused unless that terminal is qass's;
    /// a client that speaks for no terminal (the app, the CLI outside qoop, the run itself
    /// reporting) sends none. Answered `ScheduleWritten`.
    ScheduleWrite {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalStream>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        action: Box<ScheduleOp>,
    },
    /// Every schedule, answered as `Schedules`.
    ScheduleRead {
        id: String,
    },
    /// The runs of `schedule`, newest first, at most `limit` (at most [`RUNS_MOST`]), started
    /// before `before` when given: the next page is asked with the oldest `started_at` of the
    /// last. Answered `ScheduleRuns`; an older daemon answers `unknown variant`.
    ScheduleRuns {
        id: String,
        schedule: i64,
        #[serde(default)]
        before: Option<i64>,
        limit: u32,
    },
}

/// What a `ScheduleWrite` does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleOp {
    /// Make a schedule: `cron` (five fields, local time) for a repeat, `at` (unix seconds)
    /// for one moment, or `watch`, a shell command whose new output lines start the run,
    /// exactly one of them. `agent` defaults to qass's agent, `space` is made when the run
    /// starts.
    Add {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cron: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        cwd: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
        prompt: String,
        /// The tab whose agent gets every run, woken or started when it has to be (see
        /// `schedule.rs`); an older daemon drops it, which the CLI reads back and refuses.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        /// A watch's interval in seconds; none is every 5 minutes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<i64>,
        /// A watch's quiet hours, `HH:MM-HH:MM` local time: no check inside them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quiet: Option<String>,
    },
    Pause {
        schedule: i64,
    },
    /// Fire again from now on, with nothing caught up for the time it was paused.
    Resume {
        schedule: i64,
    },
    Remove {
        schedule: i64,
    },
    /// Start it now, as a run of its own: its slot and its next time are not touched.
    Run {
        schedule: i64,
    },
    /// How the run of `slot` went (`started` with its terminal, or `failed: <why>`), from the
    /// run itself. Applied only while the schedule still holds that slot. A watch's run also
    /// sends the lines its check saw (`seen`), and `checked` when it started nothing. `run` is
    /// the run's own row, written whatever slot the schedule holds now; a watch's run has none
    /// (its check decided to start), and its `started` makes one.
    Report {
        schedule: i64,
        slot: i64,
        result: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run: Option<i64>,
        /// When a run sent to an agent already open was typed into it, unix seconds: the run
        /// starts then, so it ends at that prompt's turn end and not at an earlier one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompted_at: Option<i64>,
    },
    /// Edit a schedule in place: what is given replaces what it has, checked as `Add` checks
    /// it, and the id and the runs stay. A new timing (any of `cron`, `at`, `watch`, which then
    /// say the whole timing) starts from now: nothing of the old one is caught up. An older
    /// daemon answers `unknown variant`.
    Change {
        schedule: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cron: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        /// As `Add`'s; an empty `to` or `quiet` clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        /// A watch's interval in seconds; none is every 5 minutes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<i64>,
        /// A watch's quiet hours, `HH:MM-HH:MM` local time: no check inside them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quiet: Option<String>,
    },
    /// Cancel the one run due at `slot`, refused with `stale_slot` unless it is the schedule's
    /// `next_at`: the next run is then the one after it (`ScheduleInfo.skip_until` says so),
    /// and nothing else changes. A one-off has no run after it, so it is then complete, its
    /// run row saying `skipped: cancelled`. A watch has no planned run to cancel. An older
    /// daemon answers `unknown variant`.
    Skip {
        schedule: i64,
        slot: i64,
    },
    /// End it for good: paused, `done_at` set, its runs kept; a `Resume` of it is refused. An
    /// older daemon answers `unknown variant`.
    Complete {
        schedule: i64,
    },
}

/// One run of a schedule, as `ScheduleRuns` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub id: i64,
    pub schedule: i64,
    /// The slot the schedule held when it started.
    pub slot: i64,
    pub started_at: i64,
    /// The tab it opened, which may be closed by now.
    #[serde(default)]
    pub terminal: Option<i64>,
    /// The task its agent opened, read when it ended.
    #[serde(default)]
    pub task: Option<i64>,
    /// The start word as written: `claimed` until it reports, then `started`,
    /// `skipped: <why>` or a failure, `failed: <why>`.
    pub result: String,
    #[serde(default)]
    pub ended_at: Option<i64>,
    /// `done` or `failed` when its agent's turn ended (a failure to start is `failed` too),
    /// `gone` when its tab closed first, `skipped` for a skip (`result` says why, and
    /// `skipped: cancelled` is a run the owner cancelled); none while it runs. An older daemon
    /// leaves a skip's out, and a client reads `result` first.
    #[serde(default)]
    pub outcome: Option<String>,
    /// Its agent's newest message when the turn ended, at most [`RUN_SUMMARY_MOST`] bytes.
    #[serde(default)]
    pub summary: Option<String>,
}

/// The most runs one `ScheduleRuns` answer carries.
pub const RUNS_MOST: u32 = 100;

/// The most bytes of a run's summary.
pub const RUN_SUMMARY_MOST: usize = 4 * 1024;

/// A schedule as a client lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleInfo {
    pub id: i64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    /// The command a watch checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    pub agent: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    pub prompt: String,
    pub paused: bool,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_slot: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<i64>,
    /// `claimed`, `started`, `skipped: <why>` or `failed: <why>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    /// The terminal of the last run, which may be closed by now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_terminal: Option<i64>,
    /// When it next comes due, in unix seconds; none when paused or done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at: Option<i64>,
    /// When it was marked complete, in unix seconds; an older daemon never sends it, and an
    /// older client reads a complete schedule as paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<i64>,
    /// Every run up to this slot is cancelled (`ScheduleOp::Skip`) and has not come yet: the
    /// next run is the first after it, while it is off too. None when nothing is cancelled;
    /// an older daemon never sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_until: Option<i64>,
    /// The tab whose agent gets every run; an older daemon never sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// A watch's own interval in seconds; none is the default 5 minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<i64>,
    /// A watch's quiet hours, `HH:MM-HH:MM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<String>,
    /// The daemon's words for the timing, the same on every client: `every day 09:00`,
    /// `weekdays 09:00`, `mondays 08:30`, `every 2h`, `every 15m`, `once oct 24 17:00`,
    /// `on change, every 5m`, else the cron text.
    pub when: String,
}

/// The most bytes of prompt a schedule keeps.
/// The most of a watch's check output kept as the lines it saw, which its run sends back.
pub const SEEN_MOST: usize = 64 * 1024;

pub const SCHEDULE_PROMPT_MAX: usize = 8_000;

/// The most schedules there are at once.
pub const SCHEDULES_MOST: usize = 50;

/// The most bytes one Blob frame of a tunnel carries: inside one record of the phone's link.
pub const BLOB_MOST: usize = 60 * 1024;

/// One changed file of a `Changes` answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    /// git's letter against the base (`M`, `A`, `D`, `R`, `C`, `T`, `U`), or `?` untracked.
    pub status: String,
    /// Lines added and removed, as `git diff --numstat` counts them. `None` for a binary or an
    /// untracked file, and from a daemon that predates the counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

/// The pull request of a `Changes` answer's branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    /// `open`, `closed` or `merged`.
    pub state: String,
    /// `passing`, `failing`, `pending`, or `none` when the branch has no checks.
    pub checks: String,
}

/// The largest file `qoop show` puts on the phone.
pub const SHOW_MOST: u64 = 25 * 1024 * 1024;

/// The most bytes one `ShowFetch` answers: small enough to arrive well inside the
/// reassembly deadline on a slow link.
pub const SHOW_CHUNK: u32 = 128 * 1024;

/// An agent session as a history list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    /// Unique per session, unlike `id`.
    pub key: String,
    /// `claude`, `codex`, `opencode` or `gemini`.
    pub agent: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    /// Within the asked range, when there was one.
    pub tokens: u64,
    pub prompts: u32,
    /// The line that carries the conversation on, typed in `cwd`; none when the agent has no
    /// resume or the directory is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// The directory it ran in is no longer there.
    #[serde(default)]
    pub gone: bool,
    /// The first message a person typed in it, and the git branch it recorded: what a list
    /// searches in besides the title. Absent from a daemon that predates them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// Whether the machine is running out of something, as the daemon last looked: nothing set
/// is calm. Neither names an agent: qoop cannot tell who writes the disk, and an agent's builds
/// run in process groups of their own, outside the job qoop sees in its terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pressure {
    /// Bytes free on the volume of the home directory, while it is nearly full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_free: Option<u64>,
    /// The machine's memory pressure is high.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memory: bool,
}

/// A result as the phone lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowInfo {
    pub show: u64,
    /// `image`, `video`, `file` or `url`: an icon and a label. The viewer goes by the name.
    pub kind: String,
    /// The file's name (never its path), or the url itself.
    pub name: String,
    #[serde(default)]
    pub note: Option<String>,
    /// Bytes when shown; 0 for a url.
    pub size: u64,
    /// When it was shown, in unix seconds.
    pub at: i64,
    pub terminal: u32,
    /// Whether the agent that showed it is still the one in that terminal: the same daemon,
    /// the terminal open, the same generation.
    pub current: bool,
    #[serde(default)]
    pub space: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

/// What a `Telemetry` request does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryOp {
    Status,
    Show,
    On,
    Off,
}

/// What an `AskWrite` does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AskOp {
    /// Put a card in the inbox. `agent` is `T52`, `ubox/T2` or none, as `qoop ask add`
    /// normalized it.
    Add {
        card: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        body: Box<AskCard>,
        /// Keep the agent's terminal, so the card sits on its item, but no conversation: his
        /// answer goes to qass, which acts on it (a plan approval), never straight to the agent.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        via_qass: bool,
        /// Older cards this one replaces (`replaces: E351 E387` in its block): those still
        /// `open` end as superseded once it is stored.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        replaces: Vec<String>,
    },
    /// The owner's answer: an option's key, his own words, or both.
    Answer {
        card: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// The words of `option` as the owner saw them. Refused when the card was rewritten
        /// since: he must never send words he did not read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<String>,
        /// The owner hands the card to qass to decide: no option and no words of his, qass gets
        /// `<handle> you decide` even when the agent itself could take an answer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        to_qass: bool,
    },
    /// End a card: it was answered in the chat, qass answered it, or its agent is done.
    Close { card: String, note: String },
    /// The owner puts a card away unanswered.
    Dismiss { card: String },
    /// The agent in the asking terminal asks him (`qoop task ask`): card `Q<n>` on its open
    /// task, two to four options keyed `a` to `d`, while it goes on with the rest. With the
    /// terminal's token; never from qass's own space. The daemon writes the rest of the card.
    Ask {
        asks: String,
        options: Vec<AskOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pick: Option<AskPick>,
    },
    /// qass tells the owner, in its own words, that board `items` it carried are done
    /// (`qoop qass say`): one push to his phone. From qass's own terminal only; each item must
    /// be closed verified, and one already told since its close is left out.
    Say { items: Vec<String>, text: String },
}

/// An item a [`EventMessage::QassSaid`] names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaidItem {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

/// What an `AskWrite` came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskResult {
    Added,
    /// The same card again: nothing changed.
    Unchanged,
    /// An open card was rewritten.
    Replaced,
    /// His answer goes to the worker: typed at once, or when it is next at rest.
    Answered,
    /// His answer goes to qass, which relays it: typed at once, or when qass is at rest.
    Passed,
    /// What a daemon from before answers were queued said when qass could not be typed to:
    /// the card stayed open. Nothing produces it now; it stays so an older daemon's word parses.
    Busy,
    Closed,
    /// The card had already ended.
    Ended,
    /// qass's message to the owner was stored and sent on (`AskOp::Say`).
    Said,
}

/// The longest one value of a card may be, in characters: a safety cap only, far over what any
/// screen needs, since every screen wraps a value whole.
pub const ASK_FIELD_MAX: usize = 4000;

/// The longest a card's question may be: the whole question an agent closed its turn with,
/// which the card shows folded to three lines and whole when opened. A safety cap, like
/// [`ASK_FIELD_MAX`].
pub const ASK_QUESTION_MAX: usize = 4000;

/// One option of a card: what a tap sends and why it is offered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    /// `a` to `d`, in order.
    pub key: String,
    pub label: String,
    pub reason: String,
    /// What the worker is told when this option is picked.
    pub words: String,
}

/// The option qass would take, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskPick {
    pub key: String,
    pub reason: String,
}

/// A question card as qass writes it (`skills/qass/SKILL.md`). Identity (its number, the
/// agent, the urgency) is not in here: it is the arguments of `escalate.sh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskCard {
    /// The word of the agent's sidebar name the owner types to answer: lowercase.
    pub handle: String,
    /// `now` rings his phone, `later` waits.
    pub urgency: String,
    /// What he asked the agent for. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    pub doing: String,
    pub why: String,
    pub asks: String,
    /// Two to four, keyed `a` to `d` in order.
    pub options: Vec<AskOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<AskPick>,
}

impl AskCard {
    /// Every rule of the format that is not grammar: what is required, how long a value may
    /// be, which keys. All the problems at once, so the writer fixes them in one go.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        check_value(&mut out, "doing", &self.doing);
        check_value(&mut out, "why", &self.why);
        check_value_within(&mut out, "asks", &self.asks, ASK_QUESTION_MAX);
        if let Some(asked) = &self.asked {
            check_value(&mut out, "asked", asked);
        }
        for o in &self.options {
            let key = &o.key;
            check_value(&mut out, &format!("option {key} label"), &o.label);
            check_value(&mut out, &format!("option {key} reason"), &o.reason);
            check_value(&mut out, &format!("option {key} words"), &o.words);
        }
        if let Some(p) = &self.pick {
            check_value(&mut out, "pick reason", &p.reason);
        }
        let handle_ok = !self.handle.is_empty()
            && self.handle.chars().count() <= 40
            && self
                .handle
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !handle_ok {
            out.push("the handle is one lowercase word (a to z, 0 to 9, -), at most 40".into());
        }
        if !matches!(self.urgency.as_str(), "now" | "later") {
            out.push("the urgency is now or later".into());
        }
        let keys: Vec<&str> = self.options.iter().map(|o| o.key.as_str()).collect();
        if !(2..=4).contains(&keys.len()) || keys != ["a", "b", "c", "d"][..keys.len()] {
            out.push("two to four options, keyed A to D in order".into());
        }
        if let Some(p) = &self.pick
            && !keys.contains(&p.key.as_str())
        {
            out.push(format!("pick names {}, which is not an option", p.key));
        }
        out
    }
}

/// One value of a card: not empty, one line, within `ASK_FIELD_MAX`.
fn check_value(out: &mut Vec<String>, what: &str, text: &str) {
    check_value_within(out, what, text, ASK_FIELD_MAX);
}

/// [`check_value`] within `max` characters.
fn check_value_within(out: &mut Vec<String>, what: &str, text: &str, max: usize) {
    if text.chars().any(char::is_control) {
        out.push(format!("{what} holds a control character or a newline"));
    }
    if text.trim().is_empty() {
        out.push(format!("{what} is empty"));
    }
    let len = text.chars().count();
    if len > max {
        out.push(format!(
            "{what} is {len} characters, over the {max} limit; shorten it"
        ));
    }
}

/// A card as the inbox shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskInfo {
    pub card: String,
    #[serde(default)]
    pub agent: Option<String>,
    /// The local terminal it is about, when it is about one.
    #[serde(default)]
    pub terminal: Option<u32>,
    /// `open`, `passed`, `answered` or `closed`.
    pub status: String,
    #[serde(default)]
    pub note: Option<String>,
    pub opened_at: i64,
    #[serde(default)]
    pub closed_at: Option<i64>,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub option: Option<String>,
    #[serde(default)]
    pub task: Option<i64>,
    /// The board item the card is about, by the rule its open questions are counted by: its
    /// task is linked to the item, or its terminal is an open linked agent's. Local cards only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<AskItem>,
    /// The name of the space its terminal is in, read for a tab awake, asleep or closed, so a
    /// card names its agent's place when no live row stands for the tab. Local cards only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    pub body: AskCard,
}

/// What a `TaskWrite` does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskOp {
    New {
        goal: String,
        replace: bool,
    },
    /// The terminal's open task, or a new one named after its newest prompt: what a hook
    /// sends at the agent's first file edit, so the record never waits on the agent.
    Begin,
    Stage {
        stage: String,
    },
    /// Rewrite the goal: what the owner wants, in plain words, with its done bar. From a
    /// terminal it lands on that terminal's live task, begun first as `Begin` does.
    Goal {
        goal: String,
    },
    Plan {
        text: String,
    },
    Evidence {
        text: String,
    },
    Done {
        summary: String,
    },
    Close {
        outcome: TaskOutcome,
        reason: String,
        /// Who asks: the caller's terminal and token, only recorded on the close (`qass`,
        /// `T<n>/<generation>`, or `unknown` without them or when the token does not
        /// match), never used to admit or refuse it. A daemon from before it ignores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<Actor>,
    },
    /// The speaker started `terminal` (`qoop worktree new`): from qass's own space it is
    /// marked `spawned_by` qass for its lifetime, and every task opened in it carries the
    /// mark. From anywhere else nothing is written. A daemon from before it answers
    /// `unknown variant`, which the caller ignores.
    Spawned {
        terminal: TerminalStream,
    },
    /// Put an item on a space's board: a task with no terminal, answered with its key. From
    /// anywhere, never in qass's own space. No `workspace`: the asking terminal's own space.
    /// Added from an agent's terminal, it waits for the owner's start: qass never takes it by
    /// itself.
    Add {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<i64>,
        goal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Describe, Steps and Check write on an item: by id, that item; from a terminal, the
    /// item its task is linked to, refused when it is not on the board.
    Describe {
        text: String,
    },
    /// Replace the item's steps; a step whose text is unchanged keeps its tick.
    Steps {
        steps: Vec<String>,
    },
    /// `Steps` with phase headers (`## <name>` lines): its own op, so a daemon from before
    /// phases refuses it out loud instead of storing the headers as steps to tick.
    PhasedSteps {
        steps: Vec<String>,
    },
    /// Tick step `n` (from 1), or untick it.
    Check {
        n: i64,
        done: bool,
    },
    /// Link a task to the item `item`. From a terminal, its live task, begun first as `Begin`
    /// does, and refused where a begin opens nothing (qass's space).
    Link {
        item: i64,
    },
    /// Take a task off its item: from a terminal, its open task; by id, that task, or an
    /// item, which loses every agent and a waiting start and so moves back to Todo.
    Unlink,
    /// Ask for the item named by id to be started: Doing for ten minutes, until an agent is
    /// linked. Answered with its key as stored.
    Start,
    /// Bring the closed item named by id back, its steps kept.
    Reopen,
    /// Put the closed item named by id away from the board, or (`undo`) bring it back on.
    /// Nothing of it is deleted: it stays closed, with its outcome and history.
    Dismiss {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        undo: bool,
    },
    /// Link a plan file to an item (by id, or the one the terminal's task is linked to): the
    /// daemon reads and hashes it. From the terminal of an agent on that item, or qass.
    PlanFile {
        path: String,
    },
    /// Approve the plan of the item named by id, for the hash the approver read; `owner` when
    /// it is the owner's word qass carries. qass only.
    Approve {
        hash: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        owner: bool,
    },
    /// Mark the item named by id as one whose plan the owner wants to see, or unmark it.
    /// qass only, on his word.
    ShowMe {
        on: bool,
    },
    /// The Todo item qass should start now, answered as `Next`; `take` writes its start in
    /// the same transaction, and is qass's only.
    Next {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        take: bool,
    },
    /// qass reports an agent on an ssh remote working on `item`, from that machine's
    /// events: its task there, its name and its stage.
    LinkRemote {
        item: i64,
        remote: String,
        task: i64,
        name: String,
        stage: String,
    },
}

/// A caller named only to be recorded, never admitted by it: its terminal and that
/// terminal's token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub terminal: TerminalStream,
    pub token: String,
}

/// How a task is closed by a person or qass. Superseded happens to a task; nobody asks for
/// it. Dropped is abandoned, asked for: an item taken off the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Verified,
    Failed,
    Dropped,
}

/// A board item as the board shows it: no description and no step texts, so a whole board
/// fits one frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemInfo {
    pub id: i64,
    /// `<PREFIX>-<n>`, fixed when it was added.
    pub key: String,
    #[serde(default)]
    pub workspace: Option<i64>,
    pub title: String,
    /// `todo`, `doing` or `done`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    pub steps_done: usize,
    pub steps_total: usize,
    #[serde(default)]
    pub agents: Vec<ItemAgentInfo>,
    pub updated_at: i64,
    /// When it came into its lane (Done: when it closed), for "how long"; 0 from an older daemon.
    #[serde(default)]
    pub since: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<i64>,
    /// Put away by the owner (`dismiss`): closed, left out of the Done lane by every client.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Where its plan is: `written`, `stale`, `asked`, `approved` or `changed`; empty with no
    /// plan file and from an older daemon.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plan: String,
    /// Who approved it, `qass` or `owner`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_by: Option<String>,
    /// When its plan last changed: linked, or approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_at: Option<i64>,
    /// The owner asked to see its plan before it is built.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_me: bool,
    /// Questions open on it: its agents' cards not answered yet, qass's plan card left to
    /// `plan` (`asked`).
    #[serde(default, skip_serializing_if = "none_open")]
    pub open_asks: usize,
    /// The phase its work is in, from its steps' `## ` headers; none without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<PhaseInfo>,
}

/// The item a card is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskItem {
    pub id: i64,
    pub key: String,
    /// Its plan state, as `ItemInfo::plan`: empty with no plan file.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plan: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<PhaseInfo>,
}

/// Where an item is among its phases: the `n`th of `of`, called `name`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseInfo {
    pub n: usize,
    pub of: usize,
    pub name: String,
}

fn none_open(n: &usize) -> bool {
    *n == 0
}

/// An item's plan file, on its card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanFileInfo {
    pub path: String,
    pub hash: String,
    /// The terminal that linked it, where qass sends "approved, build"; 0 when qass did.
    pub terminal: i64,
    pub summary: String,
    pub at: i64,
}

/// An agent working on an item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemAgentInfo {
    pub task: i64,
    #[serde(default)]
    pub terminal: Option<i64>,
    pub name: String,
    /// `this Mac`, or the remote's name.
    pub machine: String,
    /// For a remote agent, the stage qass last reported.
    pub stage: String,
    #[serde(default)]
    pub claimed: bool,
    #[serde(default)]
    pub closed: bool,
    /// When it began on the item, for how long it has worked; 0 from an older daemon.
    #[serde(default)]
    pub since: i64,
    /// What it is doing, one token for every surface (see [`Status`]); empty from an older
    /// daemon, which a client reads by the stage as it always did.
    #[serde(default)]
    pub status: String,
    /// When `status` began, for its age; 0 when empty.
    #[serde(default)]
    pub status_at: i64,
}

/// One step of an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepInfo {
    pub n: i64,
    pub text: String,
    #[serde(default)]
    pub done_at: Option<i64>,
}

/// An item as its card shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCardInfo {
    #[serde(flatten)]
    pub item: ItemInfo,
    pub description: String,
    pub steps: Vec<StepInfo>,
    /// Its own events and its agents', newest first, each with the task it is on.
    pub activity: Vec<ItemEventInfo>,
    /// Its plan file; none from an older daemon. Not `plan`: the item flattened beside it
    /// carries its plan state under that key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_file: Option<PlanFileInfo>,
}

/// One line of an item's activity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemEventInfo {
    pub task: i64,
    pub at: i64,
    pub kind: String,
    pub body: String,
}

/// What a machine's own agents are called on the board.
pub const THIS_MACHINE: &str = "this Mac";

/// What every reader calls a local agent, in one order: its agent title (what a person called
/// the conversation here, else the agent's own), the conversation's stored name, the tab's
/// name, the head of the conversation's id, its terminal. The same everywhere, so the board,
/// its Markdown and the sidebar never name one agent two ways.
pub fn agent_name(
    terminal: i64,
    title: Option<String>,
    stored: Option<String>,
    tab: Option<String>,
    session: Option<&str>,
) -> String {
    title
        .or(stored)
        .or(tab)
        .or_else(|| session.map(|s| s.chars().take(8).collect()))
        .unwrap_or_else(|| format!("terminal {terminal}"))
}

/// What a local agent's stage reads once its task is closed.
pub const FINISHED: &str = "finished";

/// A stored item as the protocol carries it. `name` names a local agent by its terminal
/// ([`agent_name`]), for a terminal still open; a closed one keeps the name it was linked
/// under (its terminal may be gone, or its number handed to another tab), and its stage
/// reads [`FINISHED`]. A remote one comes with the name and stage qass reported.
///
/// `tab` answers for a terminal: what its tab is doing, for the agent's status.
pub fn item_info(
    row: qoop_store::ItemRow,
    name: impl Fn(i64) -> Option<String>,
    tab: impl Fn(i64) -> Tab,
) -> ItemInfo {
    let agents = row
        .agents
        .into_iter()
        .map(|a| {
            let live = a.terminal.filter(|_| !a.closed).and_then(&name);
            let local = a.remote.is_none();
            let (token, at) = status(StatusInput {
                remote: !local,
                outcome: a.outcome.as_deref(),
                claimed_at: a.claimed_at,
                closed_at: a.closed_at,
                stage: &a.stage,
                waiting_at: a.waiting_at,
                updated_at: a.updated_at,
                tab: a.terminal.map(&tab).unwrap_or_default(),
            });
            ItemAgentInfo {
                // A closed agent never borrows the name of whatever tab holds its old number now.
                name: live
                    .or(a.name)
                    .or_else(|| a.terminal.filter(|_| !a.closed).and_then(&name))
                    .unwrap_or_else(|| match a.terminal {
                        Some(t) => format!("terminal {t}"),
                        None => format!("task #{}", a.task),
                    }),
                machine: a.remote.unwrap_or_else(|| THIS_MACHINE.to_string()),
                task: a.task,
                terminal: a.terminal,
                stage: if a.closed && local {
                    FINISHED.to_string()
                } else {
                    a.stage
                },
                claimed: a.claimed,
                closed: a.closed,
                since: a.since,
                status: token.as_str().to_string(),
                status_at: at,
            }
        })
        .collect();
    ItemInfo {
        id: row.task.id,
        key: row.key,
        workspace: row.task.workspace,
        title: row.task.goal,
        state: row.state.as_str().to_string(),
        outcome: row.task.outcome,
        steps_done: row.steps_done,
        steps_total: row.steps_total,
        agents,
        updated_at: row.updated_at,
        since: row.since,
        closed_at: row.task.closed_at,
        hidden: row.hidden,
        plan: match row.plan {
            qoop_store::plan::PlanState::None => String::new(),
            state => state.as_str().to_string(),
        },
        plan_by: row.plan.by().map(|b| b.as_str().to_string()),
        plan_at: row.plan_at,
        show_me: row.show_me,
        open_asks: row.open_asks,
        phase: row.phase.map(|(n, of, name)| PhaseInfo { n, of, name }),
    }
}

/// What the board says an agent is doing, decided in one place from the task's record and its
/// tab, and sent as a token: each surface words it as it already words things and draws the
/// age beside it. `Remote` is an agent on another machine, which keeps the stage it reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Closed checked or failed.
    Finished,
    /// Closed because a newer request took its place, claimed or not: nobody checked it.
    Replaced,
    /// Closed with its tab or its space.
    Closed,
    /// Waits on the owner.
    Waits,
    /// Said it is done; qass checks.
    Checks,
    Asleep,
    Working,
    Error,
    Idle,
    /// Nothing is known of its tab.
    Unknown,
    Remote,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Replaced => "replaced",
            Self::Closed => "closed",
            Self::Waits => "waits",
            Self::Checks => "checks",
            Self::Asleep => "asleep",
            Self::Working => "working",
            Self::Error => "error",
            Self::Idle => "idle",
            Self::Unknown => "unknown",
            Self::Remote => "remote",
        }
    }
}

/// A terminal's live row, as far as the status reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Live {
    /// The belief's state by its wire name (`working`, `blocked`, ...).
    pub state: &'static str,
    /// When the agent last did something, on the daemon's clock.
    pub last_active: Option<i64>,
    /// Sub-agents running: work the agent waits on. A shell or monitor left running after
    /// its turn is not one (`qoop_domain::Status::Background`).
    pub subagents: usize,
}

impl Live {
    /// What a daemon's agents listing says of a terminal: `None` for a tombstone of a sleeping
    /// tab, which has no live row to read.
    pub fn of_row(row: &AgentRow) -> Option<Live> {
        (row.state != "sleeping").then(|| Live {
            state: state_name(state_from_name(&row.state)),
            last_active: row.last_active_at_unix,
            subagents: row.subagents as usize,
        })
    }
}

/// What a task's terminal is: a live row, a sleep since some time, or nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tab {
    pub live: Option<Live>,
    pub asleep_since: Option<i64>,
    /// qass would check a claim made here: the daemon's snapshot holds (watching on, its
    /// watcher alive, qass not stuck) and qass does not leave this tab alone. A claim is
    /// shown as checked only when this holds and the tab is live, so a switch that is on is
    /// never taken for a working checker.
    pub checks: bool,
}

/// A terminal's tab: its live row, if any, its sleep from `asleep` (terminal to since), and
/// whether qass would check a claim in it (`checks`, see [`Tab::checks`]). The one way every
/// reader of a board makes a [`Tab`].
pub fn tab_of(
    live: Option<Live>,
    asleep: &std::collections::BTreeMap<i64, i64>,
    terminal: i64,
    checks: bool,
) -> Tab {
    Tab {
        live,
        asleep_since: asleep.get(&terminal).copied(),
        checks,
    }
}

/// Everything [`status`] reads, as plain values.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatusInput<'a> {
    pub remote: bool,
    pub outcome: Option<&'a str>,
    pub claimed_at: Option<i64>,
    pub closed_at: Option<i64>,
    pub stage: &'a str,
    /// When the task last went to `waiting-human`.
    pub waiting_at: Option<i64>,
    pub updated_at: i64,
    pub tab: Tab,
}

/// The status of one agent's task and the moment it began. The first case that holds wins.
/// The time is the field that names the moment (`updated_at` moves on every write), and
/// `updated_at` only where nothing better is known.
pub fn status(i: StatusInput) -> (Status, i64) {
    if i.remote {
        return (Status::Remote, i.updated_at);
    }
    if i.closed_at.is_some() || i.outcome.is_some() {
        let at = i.closed_at.unwrap_or(i.updated_at);
        return match i.outcome {
            Some("verified" | "failed") => (Status::Finished, at),
            // A new request took its place. A done claim it ended was never checked, so it
            // is not finished either (75 of 208 claims ended this way by 2026-10-28).
            Some("superseded") => (Status::Replaced, at),
            _ => (Status::Closed, at),
        };
    }
    let live = i.tab.live;
    let last_active = live.and_then(|l| l.last_active).unwrap_or(i.updated_at);
    // A claimed task with no tab, awake or asleep, has nobody to answer its wait: it falls
    // through to the claim, which waits for its check.
    let orphan = i.claimed_at.is_some() && live.is_none() && i.tab.asleep_since.is_none();
    // A turn that runs is no wait, whatever the stage still says (the row's status reads it so).
    let running =
        live.is_some_and(|l| matches!(l.state, "working" | "starting") || l.subagents > 0);
    if i.stage == "waiting-human" && !orphan && !running {
        return (Status::Waits, i.waiting_at.unwrap_or(i.updated_at));
    }
    if live.is_some_and(|l| l.state == "blocked") {
        return (Status::Waits, last_active);
    }
    // A claim nobody can check now (watching off, no watcher, qass stuck, its tab left alone or
    // asleep) waits on the owner, at the claim all the same. One with no tab at all is qass's to
    // close failed at its Start, whatever its watcher does: it reads Checks.
    if let Some(at) = i.claimed_at {
        let checked = orphan || i.tab.checks && live.is_some();
        return (
            if checked {
                Status::Checks
            } else {
                Status::Waits
            },
            at,
        );
    }
    if let Some(since) = i.tab.asleep_since {
        return (Status::Asleep, since);
    }
    let Some(live) = live else {
        return (Status::Unknown, i.updated_at);
    };
    match live.state {
        "working" | "starting" => (Status::Working, last_active),
        "failed" => (Status::Error, last_active),
        _ if live.subagents > 0 => (Status::Working, last_active),
        "idle" | "done" => (Status::Idle, last_active),
        _ => (Status::Unknown, i.updated_at),
    }
}

/// The status of a stored open or closed task, for `tab` and with `waiting_at` the time it
/// last went to `waiting-human`. The one place a task's record becomes a [`StatusInput`].
pub fn task_status(t: &qoop_store::TaskRow, waiting_at: Option<i64>, tab: Tab) -> (Status, i64) {
    status(StatusInput {
        remote: false,
        outcome: t.outcome.as_deref(),
        claimed_at: t.claimed_at,
        closed_at: t.closed_at,
        stage: &t.stage,
        waiting_at,
        updated_at: t.updated_at,
        tab,
    })
}

/// A task as a row in the agents listing: enough to say what the terminal is working on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRef {
    pub id: i64,
    /// Cut to `TASK_REF_GOAL` characters: every row carries it, and the listing is one frame.
    pub goal: String,
    pub stage: String,
    /// The agent said it is done and nothing has moved it since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub claimed: bool,
    /// The board item the task is linked to, `None` when it is on none, and from a daemon that
    /// predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<i64>,
    /// That item's steps ticked and all of them, the numbers `qoop task show` prints. Zero
    /// without an item.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub steps_done: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub steps_total: u32,
}

/// How much of a goal an agents row carries.
pub const TASK_REF_GOAL: usize = 100;

/// A task as `qoop task` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub id: i64,
    #[serde(default)]
    pub workspace: Option<i64>,
    #[serde(default)]
    pub terminal: Option<i64>,
    pub goal: String,
    pub stage: String,
    pub opened_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub claimed_at: Option<i64>,
    #[serde(default)]
    pub closed_at: Option<i64>,
    #[serde(default)]
    pub outcome: Option<String>,
    /// Where its agent works, kept past its tab (see `TaskRow::folder`).
    #[serde(default)]
    pub folder: Option<String>,
    /// What its agent is doing and since when, as on [`ItemAgentInfo`]; empty from an older
    /// daemon.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub status_at: i64,
    /// Since when its tab sleeps, when it does: a waiting task reads `waits` asleep or not, and
    /// a list folds the asleep ones apart. `None` awake and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asleep_since: Option<i64>,
    /// Questions about this task that wait on the owner: a board row says so, and lists it
    /// first. 0 from an older daemon.
    #[serde(default)]
    pub open_asks: usize,
}

/// One thing recorded on a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEventInfo {
    pub id: i64,
    pub at: i64,
    pub kind: String,
    pub body: String,
}

impl ControlRequest {
    /// `SaveUpload` of `bytes`, encoded the way the daemon reads them, for `terminal`.
    pub fn save_upload(id: String, ext: &str, bytes: &[u8], terminal: u32) -> Self {
        use base64::Engine as _;
        Self::SaveUpload {
            id,
            ext: ext.to_string(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            terminal: Some(terminal),
        }
    }

    pub fn request_id(&self) -> &str {
        match self {
            Self::CreateTerminal { id, .. }
            | Self::RenameTerminal { id, .. }
            | Self::RenameSession { id, .. }
            | Self::MoveTerminal { id, .. }
            | Self::RenameWorkspace { id, .. }
            | Self::SetWorkspaceInk { id, .. }
            | Self::SetSpaceGoal { id, .. }
            | Self::SetSpaceDir { id, .. }
            | Self::SetSpaceConnection { id, .. }
            | Self::McpScope { id }
            | Self::ConnectionHealth { id, .. }
            | Self::MoveWorkspace { id, .. }
            | Self::SetKeepAwake { id, .. }
            | Self::SetQassSkip { id, .. }
            | Self::SetParked { id, .. }
            | Self::Shutdown { id, .. }
            | Self::Scrollback { id, .. }
            | Self::SearchScrollback { id, .. }
            | Self::Messages { id, .. }
            | Self::MessageDetail { id, .. }
            | Self::SubagentMessages { id, .. }
            | Self::SubagentDetail { id, .. }
            | Self::SubagentSend { id, .. }
            | Self::AnswerMenu { id, .. }
            | Self::AnswerMenuText { id, .. }
            | Self::HandToQass { id, .. }
            | Self::QassActs { id, .. }
            | Self::CloseTerminal { id, .. }
            | Self::ListTerminals { id }
            | Self::ListAgents { id }
            | Self::AgentRows { id, .. }
            | Self::Focus { id, .. }
            | Self::News { id, .. }
            | Self::Seen { id, .. }
            | Self::PutAway { id, .. }
            | Self::ListWorkspaces { id }
            | Self::CreateWorkspace { id, .. }
            | Self::CloseWorkspace { id, .. }
            | Self::SleepWorkspace { id, .. }
            | Self::WakeWorkspace { id, .. }
            | Self::Subscribe { id, .. }
            | Self::Unsubscribe { id, .. }
            | Self::RequestOwnership { id, .. }
            | Self::ReportAgentState { id, .. }
            | Self::ReportAgentSession { id, .. }
            | Self::ReportSubagents { id, .. }
            | Self::ListFocusEvents { id, .. }
            | Self::HostColors { id, .. }
            | Self::SaveUpload { id, .. }
            | Self::Listen { id, .. }
            | Self::SetSplit { id, .. }
            | Self::RestartWhenSafe { id, .. }
            | Self::UpdateState { id }
            | Self::SleepSettings { id, .. }
            | Self::QassWatch { id, .. }
            | Self::Pet { id, .. }
            | Self::Via { id, .. }
            | Self::Telemetry { id, .. }
            | Self::PersonAt { id, .. }
            | Self::TaskWrite { id, .. }
            | Self::TaskRead { id, .. }
            | Self::AskWrite { id, .. }
            | Self::AskRead { id, .. }
            | Self::AskLeft { id, .. }
            | Self::ShowWrite { id, .. }
            | Self::ShowRead { id }
            | Self::PressureRead { id }
            | Self::AgentSessions { id, .. }
            | Self::AgentActivity { id, .. }
            | Self::ShowFetch { id, .. }
            | Self::TunnelOpen { id, .. }
            | Self::Changes { id, .. }
            | Self::ShowOpen { id, .. }
            | Self::ScheduleWrite { id, .. }
            | Self::ScheduleRead { id }
            | Self::ScheduleRuns { id, .. }
            | Self::ReloadAgentManifests { id }
            | Self::ConnectRemote { id, .. }
            | Self::InstallRemote { id, .. }
            | Self::GrantOwnership { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum ControlResponse {
    TerminalCreated {
        id: String,
        terminal: TerminalStream,
    },
    TerminalClosed {
        id: String,
        terminal: TerminalStream,
    },
    Terminals {
        id: String,
        terminals: Vec<TerminalStream>,
    },
    /// The interfaces told to show a terminal, by the pid of each one's process, so the
    /// sender can raise the window the interface runs in. Empty when nobody is attached.
    Focused {
        id: String,
        clients: Vec<u32>,
    },
    Agents {
        id: String,
        agents: Vec<AgentRow>,
        /// The stored split trees, each cut down to the terminals alive now and sent
        /// only while two or more are left. In the same message as the rows so the two
        /// never disagree. Defaulted, so an older daemon reads as "no splits".
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        splits: Vec<Pane>,
        /// qass can check a done claim on this machine now: watching on, its watcher alive,
        /// qass not stuck. A reader that decides statuses itself (the CLI board) needs it
        /// beside the rows; each row's `qass_skip` and liveness are added per tab. Always
        /// sent by a daemon; `None` from one that predates it (whose claims read checked)
        /// and from a list merged across machines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        qass_checks: Option<bool>,
    },
    Workspaces {
        id: String,
        workspaces: Vec<WorkspaceRow>,
    },
    WorkspaceCreated {
        id: String,
        workspace: i64,
    },
    /// A workspace left the list. Only an empty one ever does; see `CloseWorkspace`.
    WorkspaceClosed {
        id: String,
        workspace: i64,
    },
    /// Tabs of a workspace are asleep: `terminals` terminals ended with their rows kept.
    WorkspaceAsleep {
        id: String,
        workspace: i64,
        terminals: usize,
        /// Which terminals went to sleep. Always present from a daemon that sleeps one tab
        /// at a time, empty when nothing needed to; absent (`None`) only from an older
        /// daemon, which put the whole workspace to sleep whatever was asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changed: Option<Vec<TerminalStream>>,
        /// The tabs that stayed awake, and why.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        stayed: Vec<Stayed>,
        /// The background jobs the sleep ended in a tab, which a hand-asked sleep does
        /// instead of staying awake for them. Empty when none, and from an older daemon.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ended_jobs: Vec<EndedJobs>,
    },
    /// Tabs of a workspace are awake again: `terminals` reopened, `resumed` of them agents
    /// typed back into their own conversations.
    WorkspaceAwake {
        id: String,
        workspace: i64,
        terminals: usize,
        resumed: usize,
        /// Which terminals came back, as `WorkspaceAsleep::changed` says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changed: Option<Vec<TerminalStream>>,
    },
    /// A terminal or a workspace now carries a different name.
    /// Rows of scrollback, and how many there are in total.
    ///
    /// The total is what lets a client turn a wheel into a position: without it a client
    /// would have to discover the end of the history by asking past it.
    Scrollback {
        id: String,
        terminal: u32,
        from: u64,
        total: u64,
        lines: Vec<String>,
    },
    /// A page of a terminal's chat, newest items last. `revision` stamps the session file at
    /// the read; `reset` says the client's revision was not it, so `skip` was ignored and
    /// this is the newest page. `first_seq` is the `seq` of the first (oldest) item in this
    /// response: its distance from the newest item (an order, not a cursor), `has_older` that more lie before it, and
    /// `warnings` how many records the parser could not use. At most 256 KiB of items, and
    /// never a raw record.
    Messages {
        id: String,
        revision: u64,
        reset: bool,
        first_seq: u32,
        has_older: bool,
        items: Vec<qoop_parsed::Item>,
        warnings: u32,
    },
    /// What `MessageDetail` asked for: `truncated` when `input` or `output` hit the limit.
    MessageDetail {
        id: String,
        input: String,
        output: String,
        truncated: bool,
    },
    /// A `SubagentSend` was typed into the lead; `to` is the name it was addressed to.
    SubagentSent {
        id: String,
        to: String,
    },
    /// An `AnswerMenu` was typed. `answers`: the keys answered the menu, rather than tick a
    /// box or put the cursor in the agent's answer field.
    MenuAnswered {
        id: String,
        answers: bool,
    },
    /// A `HandToQass` was taken: the terminals whose questions qass is told of.
    Handed {
        id: String,
        taken: Vec<u32>,
    },
    /// What `QassActs` asked for, newest first, at most 200.
    QassActs {
        id: String,
        acts: Vec<QassAct>,
    },
    /// Where a `SearchScrollback` step got to.
    ///
    /// `row` is the first match in the direction asked, `None` when this step found none.
    /// `resume` is where the next step should start when the step ran out of budget before
    /// the end of the history, and `None` when the history was searched to its end.
    ///
    /// `col` is the cell the match starts in: one cell per character of the stored row, so
    /// the daemon never reasons about how wide anything is drawn. The client turns it into
    /// a screen column with its own width module.
    ScrollbackMatch {
        id: String,
        terminal: TerminalStream,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<u64>,
        #[serde(default)]
        col: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<u64>,
    },
    /// The daemon heard, and is going. The count is what it is ending.
    Stopping {
        id: String,
        terminals: usize,
    },
    Renamed {
        id: String,
    },
    /// The space the asking process runs in, and the connections its agents get. `None`
    /// (and no connections) for a process outside every tab, or one under OpenCode's shared
    /// service, whose parent is the first tab that started it rather than the asking one.
    McpScope {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<i64>,
        #[serde(default)]
        connections: Vec<SpaceConnection>,
    },
    /// A terminal is in `workspace` now.
    TerminalMoved {
        id: String,
        terminal: TerminalStream,
        workspace: i64,
    },
    Subscribed {
        id: String,
        terminals: Vec<TerminalStream>,
    },
    /// The request reached the owner. Whether the owner answers is the owner's business,
    /// which is why this says "asked" and not "granted".
    OwnershipRequested {
        id: String,
        terminal: TerminalStream,
    },
    OwnershipGranted {
        id: String,
        terminal: TerminalStream,
        to: String,
    },
    /// A hook report was admitted and applied (or admitted and outranked: either
    /// way the daemon heard it and the answer is not a retryable failure).
    AgentStateReported {
        id: String,
        terminal: TerminalStream,
    },
    /// The override reload ran. `loaded` names manifest ids now serving
    /// override rules; `errors` names `file: reason` pairs that kept the
    /// previous rules. A missing override directory is an empty success.
    ManifestsReloaded {
        id: String,
        loaded: Vec<String>,
        errors: Vec<String>,
    },
    /// A `SetSplit` is on disk.
    SplitSaved {
        id: String,
    },
    /// A `RestartWhenSafe` was taken: the daemon moves once nothing is working. Not sent
    /// when the first look found nothing in the way, because then the daemon is already
    /// going and its connections close.
    RestartArmed {
        id: String,
        /// What the last look found still working, as a person would be told it ("tab 3:
        /// sleep is running in it"). `None` when no look has finished yet, and when this
        /// daemon already runs that version or a newer one, so there is nothing to move to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting_on: Option<String>,
    },
    /// What an `UpdateState` found: the version the qoop on disk says it is when that is newer
    /// than the one this daemon runs (which is what a click on `restart for update` asks to
    /// move onto), and nothing when there is none or this daemon cannot move.
    UpdateState {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ready: Option<String>,
    },
    /// What a `SleepSettings` found in the file: the minutes a tab idles before it sleeps by
    /// itself (`0` is never) and whether the daemon leaves once nothing is awake. `problem`
    /// says why a value in the file could not be used (it then shows its default); a file that
    /// is not TOML is a `Failed`, not defaults.
    SleepSettings {
        id: String,
        idle_minutes: u64,
        exit_when_asleep: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        problem: Option<String>,
    },
    /// What a `QassWatch` left the switch at.
    QassWatch {
        id: String,
        on: bool,
    },
    /// This machine's pet, as `avatar::rects` draws it: `(x, y, width, height, "#rrggbb")`;
    /// empty when none was picked.
    Pet {
        id: String,
        rects: Vec<(u8, u8, u8, u8, String)>,
    },
    /// Where usage counts stand after a `Telemetry`: `on`, `paused` or `off`, why when not on,
    /// and for `Show` the days as they would be sent. `counting` is false on a daemon that
    /// keeps no counts at all (not a release build).
    Telemetry {
        id: String,
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
        counting: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<serde_json::Value>,
    },
    /// The answer to `PersonAt`: until when, as unix seconds, `None` when nobody is there.
    PersonAt {
        id: String,
        until: Option<i64>,
    },
    /// A `TaskWrite` landed on `task`; `key` is an item's, when one was added or started, or
    /// the hash of the plan file a `PlanFile` linked.
    TaskWritten {
        id: String,
        task: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// What `TaskOp::Next` found: the item to start (taken, when asked), how many are at
    /// work, and the keys left in Todo because their starts never got an agent.
    Next {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        at_work: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skipped: Vec<String>,
    },
    /// What a `TaskRead` asked for, kept under one frame: `more` says the list or the events
    /// were cut there, and older events come with `before`. `space` is the asking terminal's
    /// space name, when one was asked about and it could be read in time.
    Tasks {
        id: String,
        tasks: Vec<TaskInfo>,
        #[serde(default)]
        events: Vec<TaskEventInfo>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
        /// The board, when it was asked for. `None` from a daemon from before the board,
        /// which a client shows as too old rather than as an empty board.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        items: Option<Vec<ItemInfo>>,
        /// The card of the item `task` named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<Box<ItemCardInfo>>,
        /// For a board read: how many open tasks no open item has, of which `tasks` holds
        /// the newest that fit. Absent from an older daemon, whose `tasks` is every open
        /// task with no status: a client then draws no row of them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loose: Option<usize>,
        /// How many background jobs a restart ended in the asking terminal's agent, when the
        /// read asked (`lost`) and some were owed: told once. Absent otherwise, and from an
        /// older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lost_background: Option<usize>,
    },
    /// An `AskWrite` landed on `card`.
    AskWritten {
        id: String,
        card: String,
        result: AskResult,
    },
    /// The inbox: cards waiting (oldest first) and the last few that ended (newest first).
    Asks {
        id: String,
        live: Vec<AskInfo>,
        ended: Vec<AskInfo>,
    },
    /// A `ShowWrite` was recorded as `show`.
    ShowWritten {
        id: String,
        show: u64,
    },
    /// `reading`: the sessions are still being read for the first time; ask again.
    AgentSessions {
        id: String,
        reading: bool,
        sessions: Vec<SessionRow>,
    },
    /// Only days with something in them, oldest first.
    AgentActivity {
        id: String,
        reading: bool,
        days: Vec<qoop_parsed::index::Day>,
    },
    /// What a `PressureRead` found: calm is the default, with nothing set.
    Pressure {
        id: String,
        pressure: Pressure,
    },
    /// The newest results shown, newest first, at most 50.
    Shows {
        id: String,
        shows: Vec<ShowInfo>,
    },
    /// A `ScheduleWrite` was applied to `schedule`.
    ScheduleWritten {
        id: String,
        schedule: i64,
    },
    /// Every schedule, oldest first.
    Schedules {
        id: String,
        schedules: Vec<ScheduleInfo>,
    },
    /// What `ScheduleRuns` asked for, newest first; none for a schedule that is not there.
    ScheduleRuns {
        id: String,
        runs: Vec<ScheduleRun>,
    },
    /// Bytes of a shown file, as standard base64, with the file's size and modification
    /// time (unix milliseconds) now: a reader starts over when either changed.
    ShowChunk {
        id: String,
        data: String,
        total: u64,
        mtime: u64,
    },
    /// `TunnelOpen` reached the port: Blob frames on stream `conn` carry its bytes.
    TunnelOpened {
        id: String,
        conn: u32,
    },
    /// A terminal's checkout against `base`: `diff` is `git diff` from where the two met,
    /// committed and uncommitted together (untracked files are only listed), and `cut` when
    /// it or the list was longer than 256 KiB. `branch` is `None` on a detached HEAD. `pr` is
    /// the branch's newest pull request; `pr_known` says gh answered, so a `None` there means
    /// there is none rather than that nobody could ask.
    Changes {
        id: String,
        root: String,
        branch: Option<String>,
        base: String,
        files: Vec<ChangedFile>,
        diff: String,
        cut: bool,
        pr: Option<PullRequest>,
        pr_known: bool,
    },
    /// A refusal, with a reason a person can act on. Never a silent drop: a client waiting
    /// for a response it will never get is indistinguishable from a hung daemon.
    Failed {
        id: String,
        reason: String,
    },
    /// What `ListFocusEvents` asked for: the terminal's recent hook events,
    /// oldest first, at most as many as were asked for.
    FocusEvents {
        id: String,
        terminal: TerminalStream,
        events: Vec<FocusEvent>,
    },
    /// The machine is added under `name`, and its spaces are on their way.
    RemoteAdded {
        id: String,
        name: String,
    },
    /// The machine has no qoop, and is one qoop is built for: `platform` as shown to a
    /// person ("linux x86_64"), and whether the connection logs in as root.
    RemoteMissing {
        id: String,
        target: String,
        platform: String,
        root: bool,
    },
    /// qoop `version` is now on the machine.
    RemoteInstalled {
        id: String,
        target: String,
        version: String,
    },
    /// `HostColors` was taken: programs asking from now on get these.
    HostColorsNoted {
        id: String,
    },
    /// `SaveUpload` kept the file here.
    Uploaded {
        id: String,
        path: String,
    },
    /// `Listen` may go on: a probe is answered, a recording has started.
    Listening {
        id: String,
    },
    /// What the lent microphone heard for `Listen`: 16 kHz mono signed 16-bit little
    /// endian samples, as standard base64.
    Heard {
        id: String,
        data: String,
    },
    /// `News` or `Seen` was taken: the rows say it from now on.
    NewsNoted {
        id: String,
    },
}

/// One hook event, as the focus view draws it.
///
/// Plain strings on the wire, like `AgentRow`: a client that does not
/// recognise a kind renders the string it was given. The daemon only ever
/// stores the closed set (`user`, `tool`, `blocked`, `done`, `failed`, whose
/// label is the failure in words, [`failure_words`]), so an unknown
/// kind here would be a daemon bug, not a version skew.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusEvent {
    pub kind: String,
    pub label: String,
    pub at_unix: i64,
}

/// One tab's split tree, as it crosses the socket.
///
/// The client owns the tree and the daemon only keeps it, so this is the client's shape
/// with nothing the daemon would have to understand. Typed rather than a string so the
/// ssh mux can renumber the terminals in it. The ratio is in thousandths, which keeps the
/// type `Eq` like everything else on the wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Pane {
    Leaf {
        terminal: TerminalStream,
    },
    Split {
        dir: SplitDir,
        permille: u16,
        /// qass's questions column, in columns: the width the owner dragged it to. Zero is not
        /// set (the default width), and is not written, so an older reader sees the tree it knew.
        #[serde(default, skip_serializing_if = "is_zero")]
        questions: u32,
        first: Box<Pane>,
        second: Box<Pane>,
    },
}

/// `V` puts the panes side by side, `H` stacks them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    V,
    H,
}

impl Pane {
    /// The terminals in the tree, in tree order. The first one is the tab.
    pub fn leaves(&self) -> Vec<TerminalStream> {
        match self {
            Self::Leaf { terminal } => vec![*terminal],
            Self::Split { first, second, .. } => {
                let mut out = first.leaves();
                out.extend(second.leaves());
                out
            }
        }
    }

    /// The tree with only the terminals `keep` accepts. A split that lost one side
    /// becomes the other side; `None` when nothing is left.
    pub fn retain(&self, keep: &impl Fn(TerminalStream) -> bool) -> Option<Pane> {
        match self {
            Self::Leaf { terminal } => keep(*terminal).then(|| self.clone()),
            Self::Split {
                dir,
                permille,
                questions,
                first,
                second,
            } => match (first.retain(keep), second.retain(keep)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    dir: *dir,
                    permille: *permille,
                    questions: *questions,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (one, other) => one.or(other),
            },
        }
    }

    /// Every terminal renumbered, or `None` when any one cannot be.
    pub fn map(&self, f: &impl Fn(TerminalStream) -> Option<TerminalStream>) -> Option<Pane> {
        match self {
            Self::Leaf { terminal } => Some(Self::Leaf {
                terminal: f(*terminal)?,
            }),
            Self::Split {
                dir,
                permille,
                questions,
                first,
                second,
            } => Some(Self::Split {
                dir: *dir,
                permille: *permille,
                questions: *questions,
                first: Box::new(first.map(f)?),
                second: Box::new(second.map(f)?),
            }),
        }
    }
}

/// One workspace, as a client lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRow {
    pub id: i64,
    pub name: String,
    /// How many terminals are open in it, so a client can show a workspace as busy or
    /// empty without asking about every terminal in it.
    pub terminals: usize,
    /// Asleep: it has tabs and every one of them sleeps, so nothing in it runs. Defaulted
    /// so an older daemon's answer reads as awake.
    #[serde(default)]
    pub asleep: bool,
    /// Its sleeping tabs, whether or not anything else in it is awake.
    #[serde(default)]
    pub sleeping: Vec<SleepingTab>,
    /// Whether this daemon will close this space when asked. False for the session's
    /// default, which is where a client that names no workspace lands and which cannot be
    /// dropped without every later default creation becoming a foreign-key refusal.
    ///
    /// Defaulted false, not true: an older daemon omits the field, and a client reading
    /// that as "yes" offers a close that is always refused. Missing means "no", and the
    /// cost of missing is one control that is not drawn.
    #[serde(default)]
    pub closable: bool,
    /// The colour a person picked for it, one of the six space inks. Absent is the colour
    /// its id gives it, which is also what an older daemon's row reads as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ink: Option<u8>,
    /// How the machine a space lives on is reached, for a space of another machine. Set
    /// only by the interface that merges the machines' lists; a daemon never sends it, so
    /// a space of this machine has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<LinkState>,
    /// Why that machine is not reached while its link is down: "connecting", "asleep",
    /// "offline: ssh: ...". Set beside `link` by the same interface; the name stays the
    /// space's own, and each interface shows the reason its way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_reason: Option<String>,
    /// A person asked to keep it awake: idle sleep passes its tabs by. Written only when
    /// true, and false from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_awake: bool,
    /// A person asked qass to leave it alone: the space's own flag, which every tab in it
    /// takes. Written only when true, and false from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub qass_skip: bool,
    /// What the owner wants from the work in it, one line, when he said. Absent from a
    /// daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// Its home: where a new tab in it starts when nobody names a directory. Absent when it
    /// has none yet, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// The account connections its agents get, by label. Empty when it has none, and from
    /// a daemon that predates them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<SpaceConnection>,
    /// Whether the daemon that listed it keeps a space's connections at all: false from one
    /// that predates them, whose empty list means "cannot", not "none".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keeps_connections: bool,
}

/// One account connection a space's agents get: the hub's id for it, the label its tools
/// are named by, its provider (`github`, `slack`, `linear`), and whether they may write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceConnection {
    pub connection: String,
    pub label: String,
    pub provider: String,
    #[serde(default)]
    pub write: bool,
    /// The account it reaches, as the hub names it; absent when nobody told the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// A problem `qoop mcp` reported and nothing has cleared since. Absent says nothing,
    /// never "ready": no report is not proof it works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthNote>,
}

impl From<qoop_store::SpaceConnection> for SpaceConnection {
    fn from(c: qoop_store::SpaceConnection) -> Self {
        Self {
            connection: c.connection,
            label: c.label,
            provider: c.provider,
            write: c.write,
            account: c.account,
            health: None,
        }
    }
}

/// How a space's connection is doing, as `qoop mcp` reports it (`ConnectionHealth`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    /// It answered: any problem said before is over.
    Ready,
    /// This computer could not reach the service.
    Unreachable,
    /// The service refused the token and the hub could not renew it: sign in again.
    Expired,
}

/// A problem with a connection and since when, in seconds since 1970 by the daemon's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthNote {
    pub state: Health,
    pub since: u64,
}

/// What `SetSpaceConnection` does to a space's connection: give it read only, give it with
/// write, or take it away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionChange {
    Read,
    Write,
    Remove,
}

/// Whether the machine behind a space answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// Connected: what the row says is the machine's own answer.
    Up,
    /// Let go while nothing ran there: not connected, and not broken either.
    Parked,
    /// Connecting, or not answering.
    Down,
}

/// A tab that stayed awake when its workspace was put to sleep, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stayed {
    pub terminal: TerminalStream,
    pub reason: String,
}

/// The background jobs a sleep ended in a tab: processes off its terminal, a shell's job
/// groups, an agent's sub-agents. The agent that wakes is told the same count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedJobs {
    pub terminal: TerminalStream,
    pub jobs: usize,
    /// The programs of the processes ended, once each (empty when only sub-agents ran).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<String>,
}

impl EndedJobs {
    /// As a person reads it: `ended 2 background jobs in tab 7 (ssh, zsh)`.
    pub fn said(&self) -> String {
        let jobs = if self.jobs == 1 { "job" } else { "jobs" };
        let what = if self.programs.is_empty() {
            String::new()
        } else {
            format!(" ({})", self.programs.join(", "))
        };
        format!(
            "ended {} background {jobs} in tab {}{what}",
            self.jobs, self.terminal
        )
    }
}

/// A sleeping terminal, as its row in the store keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SleepingTab {
    /// The number it comes back under.
    pub terminal: u32,
    /// The tab it is a pane of, named by its first pane: the panes of one split share it,
    /// and a list shows one row per tab. Defaulted to the terminal itself for an older
    /// daemon, where every sleeping terminal is its own row.
    #[serde(default)]
    pub lead: Option<u32>,
    /// What a person called it, if anyone did.
    pub title: Option<String>,
    /// The agent that was in it, resumed into its own conversation on wake.
    pub agent: Option<String>,
    /// What that agent called the conversation, read from its own storage when listed:
    /// the name an awake row shows, so a sleep does not turn it back into a bare agent.
    #[serde(default)]
    pub session: Option<String>,
    /// Where it was, and where it starts again.
    pub cwd: String,
}

impl SleepingTab {
    /// What a list calls this tab, in the order an awake row is named: the conversation's
    /// name (what a person called it here, else the agent's own), else the tab's, else the
    /// agent, else a shell. A tab keeps the name it had awake when it falls asleep.
    pub fn label(&self) -> &str {
        [
            self.session.as_deref().map(str::trim),
            self.title.as_deref().map(str::trim),
            self.agent.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .unwrap_or("shell")
    }
}

/// What a terminal threw away rather than drew, as an index row carries it.
///
/// Its own shape and not the engine's, for the reason every type here is: a counter
/// renamed in the engine must not change what crosses the socket. Counters only, so a
/// field added later reads as zero from an older daemon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Discards {
    /// Control strings over their bound, dropped whole, and their bytes.
    pub control_strings: u64,
    pub control_string_bytes: u64,
    /// Image envelopes over their bound or deadline, dropped whole, and their bytes.
    pub images: u64,
    pub image_bytes: u64,
    /// Feeds that found the scrollback ring full, and so may have lost rows unseen.
    pub evicted_unobserved: u64,
    /// Pictures the daemon's flood guard dropped before any client was sent them.
    pub images_flooded: u64,
}

/// One terminal, as an index shows it.
///
/// Strings on the wire and not the domain's own enums, deliberately. ADR-010 freezes the
/// shape of what crosses the socket, and a domain type that grows a variant would change
/// that shape without anyone deciding to. A client that does not recognise a state renders
/// the string it was given, which is the honest fallback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRow {
    pub terminal: TerminalStream,
    /// The workspace it belongs to, so a client can group by one without asking twice.
    /// No default. Zero is not a workspace, the store counts from one, and a row that
    /// arrived without this field would be filtered into a group that cannot exist: the tab
    /// bar would come up empty with terminals running in it, and the panel would name the
    /// space `0`. A missing field is a daemon that does not speak this protocol, which is
    /// worth failing on rather than drawing.
    pub workspace: i64,
    /// What a person called this terminal, when they were asked. Shown in place of the
    /// program on the tab, because a name somebody chose says more than the name of
    /// whatever happens to be running right now.
    #[serde(default)]
    pub name: Option<String>,
    /// The name of the workspace (the space) it belongs to, so an agent or a person is named
    /// `<space> / <name>` without asking twice (`agentref`). Defaulted: a row from an older
    /// daemon has none, and the name then stands alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// The foreground program, when it can be read.
    pub program: Option<String>,
    /// What stands in the way, when it cannot. Never the wrapper's name as the program:
    /// a person shown `docker` concludes their agent is called docker.
    pub behind: Option<String>,
    /// `starting`, `idle`, `working`, `blocked`, `done`, `failed`, `uncertain`, `unknown`.
    pub state: String,
    /// Whether this terminal is past setup: `spawning`, `trust_required`,
    /// `booting`, or `ready`.
    ///
    /// A second dimension beside `state`, because "what the agent is doing"
    /// and "whether anything typed will reach a session" are different
    /// questions. A trust dialog reads as `blocked`, and blocked is refused
    /// by `prompt` either way, but an automation that cannot tell "session
    /// does not exist yet" from "agent is busy" cannot decide whether to wait
    /// for a person or for the agent. `ready` means past setup, not accepting
    /// tasks: a shell at its prompt is ready, and so is a finished agent.
    /// Defaulted, so a client from an older build reading a row from an older
    /// daemon sees `unknown` rather than failing to parse the row.
    #[serde(default = "unknown_readiness")]
    pub readiness: String,
    /// True when the program in this terminal is a coding agent rather than a shell or an
    /// ordinary command.
    ///
    /// Sent rather than worked out by the client, because the answer is a table of known
    /// agents that the daemon already consults and a client guessing from the name would be
    /// a second, quietly different copy of it. Defaulted, so a client from an older build
    /// reading a newer daemon sees "not an agent" rather than failing to parse the row.
    #[serde(default)]
    pub agent: bool,
    /// The agent's own id for its conversation, when it has reported one.
    /// Shortened for display by the client. Defaulted so rows from an older
    /// daemon parse without it.
    #[serde(default)]
    pub agent_session: Option<String>,
    /// The agent's own title for its conversation, when the daemon could read
    /// it out of the agent's own storage. Opencode keeps titles in its
    /// database next to the session id the hook already reports, so the panel
    /// names the conversation the way the agent does rather than the way the
    /// tab does. Re-resolved while the conversation runs, so a rename arrives
    /// on its own. Defaulted like every younger field.
    #[serde(default)]
    pub agent_title: Option<String>,
    /// Bumped when the process in the terminal is replaced, so a client can tell a new
    /// agent from a new state.
    pub generation: Option<u64>,
    /// Which source holds the belief: `Hook`, `ScreenHeuristic`, `ProcessIdentity`.
    ///
    /// What `qoop agents explain` shows as the authority behind the state. Absent
    /// when no observation has been accepted yet, and absent on rows from a
    /// daemon that predates the field.
    #[serde(default)]
    pub source: Option<String>,
    /// The screen rule that last matched in this generation, if any.
    ///
    /// The rule's name, never the screen it matched: a screen is somebody's
    /// source code and their client's name. `known_agent_idle_fallback`
    /// means no rule matched and the known-agent fallback read idle. Absent
    /// when the screen has not been evaluated in this generation, and absent
    /// on rows from a daemon that predates the field.
    #[serde(default)]
    pub rule: Option<String>,
    /// The manifest that produced the rule, by id.
    ///
    /// Absent together with `rule`. Absent on rows from a daemon that
    /// predates the field.
    #[serde(default)]
    pub manifest: Option<String>,
    /// When the agent in this terminal last did something, as unix seconds.
    ///
    /// Stamped by the daemon at arrival, from its own clock, on every
    /// accepted belief change and generation bump. Never copied from a
    /// hook's advisory clock. Absent until the first accepted observation
    /// (including after a restart, which must not paint a fleet as fresh),
    /// and absent on rows from a daemon that predates the field. What the
    /// client's idle tiers are computed from.
    #[serde(default)]
    pub last_active_at_unix: Option<i64>,
    /// The agent's current stop, `<at>.<seq>`: its newest admitted turn end while no work came
    /// after it (`AgentRegistry::stop_of`). What qass's watcher tells a new stop from the same
    /// one said again by. Absent before the first, after new work, after a daemon restart, and
    /// on rows from a daemon that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// What every surface shows for this row, as a `qoop_domain::Status` token (`blocked`,
    /// `failed`, `working`, `starting`, `parked`, `background`, `done`, `idle`, `unknown`):
    /// decided once here so no client works it out from `state` on its own. Absent on rows
    /// from a daemon that predates it, where a client keeps its own reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// When this terminal was slept by the idle reaper, as unix seconds on
    /// the daemon's own clock. Present only on rows with `state:
    /// "sleeping"`: a tombstone kept so a slept tab stays visible instead
    /// of vanishing. The process is gone; the agent's own conversation
    /// survives in the agent's own store. Absent on every live row and on
    /// rows from a daemon that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slept_at_unix: Option<i64>,
    /// What the agent is doing right now, as its own hook last said it: the newest tool
    /// label (`Edit src/a.rs`, `Bash cargo test`), or `thinking` after a prompt and before
    /// any tool. Only while the agent is working, starting, blocked or failed, and `None`
    /// otherwise or from a daemon that predates it. Raw: the client words it, except for a
    /// failed agent whose hook said why: then the daemon's words for it ([`failure_words`]),
    /// the one value a push may carry ([`is_failure_words`]). The prompt
    /// itself never travels here: focus events stay out of the push payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// The terminal's foreground process group on the daemon's machine, for a client on the
    /// same machine that shows what the agent costs. Meaningless anywhere else: a client
    /// never reads it for a terminal of another machine. `None` from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgid: Option<i32>,
    /// The pid of the process the terminal started (its shell), on the daemon's machine,
    /// for a client on the same machine that reads the process table under it. Meaningless
    /// anywhere else, like `pgid`. `None` once it has exited, and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_pid: Option<u32>,
    /// Where this terminal is, last known, as an absolute path.
    ///
    /// Best effort with a documented bound: the per-terminal task writes it
    /// to the registry whenever its throttled read sees a change, so it can
    /// lag the shell by the containment scan interval plus spawn lag. Unknown is `None`,
    /// never an empty string; a client treats missing and blank alike.
    /// Absent on rows from a daemon that predates the field. What the
    /// client's place line disambiguates with.
    #[serde(default)]
    pub cwd: Option<String>,
    /// What this terminal's engine threw away rather than parsed or kept, counted since
    /// the terminal started: control strings over their bound, image envelopes over theirs,
    /// feeds that may have lost scrollback unseen. Present only once something was, which
    /// is what lets `qoop agents explain` say a screen is missing something rather than
    /// leave the discard silent. Absent on rows from a daemon that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discards: Option<Discards>,
    /// Whether an interface counts this terminal as news for the person: an agent that
    /// finished while they were on another tab, or a `done` they have not read. The
    /// interface decides, since it is what showed the person the terminal; it says so with
    /// `News`, and this is true while any attached interface holds it. What the notch
    /// shows as done. Written only when true, and false from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub news: bool,
    /// A person asked to keep this pane awake. Only the pane's own flag: its space's is on
    /// the space's row. Written only when true, and false from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_awake: bool,
    /// qass leaves this agent alone: its pane's own flag or its space's, so a reader needs
    /// no second look. A client that toggles it per tab reads the space's row first. Written
    /// only when true, and false from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub qass_skip: bool,
    /// A person parked this agent to answer later. Clients show it apart only while the agent
    /// is idle or done: a blocked or failed one shows as such. Written only when true, and
    /// false from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked: bool,
    /// How many things the agent has running in the background that its own state does not
    /// show: shells and monitors its footer counts, and subagents. An agent with its turn over
    /// reads `idle` while these run, so a client says so beside it. The state is left alone on
    /// purpose: scripts that wait on `idle` keep their meaning. Written only when above zero,
    /// and zero from a daemon that predates it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub background: u32,
    /// How many sub-agents the agent runs now, in its turn or in the background: what its
    /// hooks said started and has not ended, or what its screen lists, whichever is more.
    /// Also counted in `background`, so `background - subagents` is its shells and monitors.
    /// Written only when above zero, and zero from a daemon that predates it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub subagents: u32,
    /// How many background jobs (shells, monitors, sub agents) a restart ended in this resumed
    /// agent, until the agent is told on its session start. The agent believes its watches are
    /// armed when they are not, so a client shows it and qass re-prompts it. Written only when
    /// above zero, and zero from a daemon that predates it: an older client ignores the key.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lost_background: u32,
    /// The agent that was killed in this live tab (a nonzero exit with nobody typing), until an
    /// agent runs here again: the row reads as a plain shell meanwhile, and `qoop wake --tab`
    /// resumes it. Written only when there is one, and absent from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exited: Option<ExitedRow>,
    /// The task the agent in this terminal opened and has not had closed (`qoop task`).
    /// Absent when there is none, and from a daemon that predates tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskRef>,
    /// The last command the shell here finished, as its own marks (OSC 133) told it. Absent
    /// until one has, for a shell that sends none, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<CommandRow>,
    /// Who has this terminal open now, one entry per connection: `computer` (an interface,
    /// here or over a link), `phone`, `browser`, `attach` (`qoop attach`). A repeat is a
    /// second window. Strings, so a kind a client does not know is shown as given. Empty from
    /// a daemon that predates it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clients: Vec<String>,
    /// Which kind of client a person last typed from here, and when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed_by: Option<TypedBy>,
    /// The agent's own numbered menu on its screen, while it is blocked on one.
    ///
    /// Screen text, so only on rows sent to a person's connection (a computer, a phone, a
    /// browser, `qoop attach`) and to the phone bridge's watcher (`client::BRIDGE`), which seals
    /// it for that person's phones: any other program's `ListAgents` never carries it, the one
    /// exception to the rule on `rule`. Answered with `AnswerMenu`. Absent from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<AgentMenu>,
    /// The menu just answered from a client: which option, from which kind of connection, so
    /// another client shows who answered rather than a menu that vanished. Kept 10 s, or until
    /// the next menu. Only on a person's rows, like `menu`. Absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<Answered>,
    /// The owner handed this agent's question to qass (`HandToQass`), and it has not been
    /// answered, carded or given up on yet. False from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_qass: bool,
    /// A hand to qass ran out with qass never told of it: said for 10 s, so a client can say
    /// qass did not take it. False from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub qass_missed: bool,
    /// The hand is for the qass of another machine, whose window handed it (`Hand::away`):
    /// when, and that machine's hand id. Only that machine's qass watcher says it; this
    /// machine's own qass is never told. Absent for a hand to this machine's qass, and from a
    /// daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qass_away: Option<AwayHand>,
    /// The seal of the menu up while the agent is blocked and of this turn of it (the menu's
    /// `AgentMenu::seal` with how many times a menu came up there): a number, no screen text,
    /// so on every row. `qoop send --seal` refuses once another menu is up, the same question
    /// asked again included. Not the seal `AnswerMenu` takes.
    /// Absent with no menu qoop reads, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu_seal: Option<u64>,
}

/// A hand for another machine's qass: when it was handed (unix seconds, a new one on every
/// hand) and the hand id of the machine that handed it (`paths::hand_id`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayHand {
    pub at: i64,
    pub by: String,
}

/// Who answered a menu: the option's label, the kind of connection it came from (`computer`,
/// `phone`, `browser`, `attach`), and when, as unix seconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answered {
    pub label: String,
    pub by: String,
    pub at: i64,
}

/// One agent handed to qass: its terminal, the conversation, and the menu the person saw
/// (`AgentMenu::seal`), when there was one qoop could read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hand {
    pub terminal: TerminalStream,
    #[serde(default)]
    pub generation: Option<u64>,
    #[serde(default)]
    pub seal: Option<u64>,
    /// Handed from another machine's window, for that machine's qass: its hand id
    /// (`paths::hand_id`). The daemon here keeps the hand without a qass of its own and never
    /// types it to one. Ignored by a daemon that predates it, which answers as it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<String>,
}

/// One thing qass did on its own: `wrote` to an agent, `closed` a card, `verified` a task.
/// `terminal` is a tab of this machine; a remote's is only in `text` (`wrote to ubox/T3`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QassAct {
    pub at: i64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<i64>,
    pub text: String,
}

/// An agent's own menu as a person's client shows it: its question and its options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMenu {
    /// Empty when the agent asked nothing above its options.
    #[serde(default)]
    pub question: String,
    pub options: Vec<MenuChoice>,
    /// Boxes to tick, sent with the key `Submit`: a number only ticks its box.
    #[serde(default)]
    pub multi: bool,
    /// Which menu this is, over which command: what `AnswerMenu` sends back so the daemon types
    /// nothing into another menu with the same words. Below 2^53, so a JavaScript number holds
    /// it exactly.
    #[serde(default)]
    pub seal: u64,
    /// The prompt above the options as the agent drew it (the command, the file and lines it
    /// would change): at most 12 rows of 200 characters, control characters dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
}

/// One option of an `AgentMenu`, as the agent numbers and names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuChoice {
    pub key: String,
    pub label: String,
    /// The rows the agent drew under it: a description, or the rest of a long label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A box of a multiple choice question, ticked or not; absent on a plain option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    /// The agent's field for an answer of one's own ("Type something."): its key only puts the
    /// cursor in it, so a client offers it as a field to open rather than as an answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input: bool,
    /// The option that declines and asks for different instructions ("No, and tell Claude
    /// what to do differently"): a client offers it with a field, answered `AnswerMenuText`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tell: bool,
}

/// The agent a tab lost to a kill: its program, and when (unix seconds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitedRow {
    pub program: String,
    pub at: i64,
}

/// A command a shell finished. Says nothing of what the command was: any program can print
/// the marks, so they are trusted for timing only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRow {
    /// Its exit status, when the shell said one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<i32>,
    pub millis: u64,
    /// Unix seconds.
    pub ended_at: i64,
    /// An agent ran in this terminal while it did: the agent's own state says when it is
    /// done, so the command's end is no news.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
}

/// The kind of client a person last typed from, and when (unix seconds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedBy {
    pub kind: String,
    pub at: i64,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// The readiness an older daemon's row carries when the field is absent.
///
/// `unknown` and not `ready`: a row that predates readiness says nothing
/// about setup, and reading silence as ready would type over a trust screen.
fn unknown_readiness() -> String {
    "unknown".to_string()
}

/// Whether a terminal is past setup, from what the index already knows.
///
/// The gate first: a trust dialog on screen means no session exists yet no
/// matter what else the row says. Then identity: nothing observed yet means
/// the process may not have printed its first byte. Then starting. Everything
/// else is past setup, including a shell at its prompt and a finished agent:
/// `ready` answers "will typed bytes reach a session", never "will the agent
/// do the task".
pub fn readiness_of(
    program: Option<&str>,
    behind: Option<&str>,
    state: &str,
    setup_gate: bool,
) -> &'static str {
    if setup_gate {
        "trust_required"
    } else if program.is_none() && behind.is_none() {
        "spawning"
    } else if state == "starting" {
        "booting"
    } else {
        "ready"
    }
}

/// The first daemon version that keeps what `RestartWhenSafe`'s `keep_tabs` and `quiet` promise.
/// An older one ignores both fields and moves the old way (tabs ended, windows closed), so no
/// move nobody asked for by hand is ever sent to it.
pub const KEEPS_PROMISES_FROM: &str = "0.9.2";

/// What a daemon that moves onto a build of its own version (`RestartWhenSafe`'s
/// `same_version`) says among the welcome's capabilities. One without it stays where it is.
pub const SAME_VERSION_RESTART: &str = "restart-same-version";

/// What a daemon that keeps a folder per space says among the welcome's capabilities: a tab
/// asked for with no `cwd` starts in its space's folder, so a client sends none rather than
/// guessing one from where the space's tabs are.
pub const SPACE_HOMES: &str = "space-homes";

/// What a daemon that keeps a space's connections says among the welcome's capabilities: it
/// answers `SetSpaceConnection`, `McpScope` and `ConnectionHealth`, and lists each space's
/// connections. A phone shows a space's connections only where its daemon says this.
pub const SPACE_CONNECTIONS: &str = "space-connections";

/// What a daemon that honours the `quiet_rows` hello key says among the welcome's capabilities:
/// it says a row changed only when what a phone shows of it did, and compares every row now and
/// then itself, so such a client needs no whole listing of its own on a timer.
pub const QUIET_ROWS: &str = "quiet-rows";

/// The welcome's key for the tabs a daemon took over running when it became its binary.
pub const ADOPTED: &str = "adopted";

/// The welcome's key for a mark of the daemon's process image, new at every exec.
pub const BOOT: &str = "boot";

/// Whether a daemon running `version` keeps those promises.
pub fn keeps_promises(version: &str) -> bool {
    crate::paths::parse_version(version)
        .is_some_and(|v| Some(v) >= crate::paths::parse_version(KEEPS_PROMISES_FROM))
}

/// Whether a refusal is a daemon older than the request: it says `unknown variant`, and when
/// the request is a single one that `variant` names, that it is that one. A daemon that could
/// not read the request's id answers with none, so callers match on this and not on the id.
pub fn too_old_for(reason: &str, variant: Option<&str>) -> bool {
    reason.contains("unknown variant")
        && variant.is_none_or(|variant| reason.contains(&format!("`{variant}`")))
}

impl ControlResponse {
    pub fn request_id(&self) -> &str {
        match self {
            Self::TerminalCreated { id, .. }
            | Self::TerminalClosed { id, .. }
            | Self::Terminals { id, .. }
            | Self::Agents { id, .. }
            | Self::Focused { id, .. }
            | Self::Workspaces { id, .. }
            | Self::WorkspaceCreated { id, .. }
            | Self::WorkspaceClosed { id, .. }
            | Self::WorkspaceAsleep { id, .. }
            | Self::WorkspaceAwake { id, .. }
            | Self::Renamed { id, .. }
            | Self::McpScope { id, .. }
            | Self::TerminalMoved { id, .. }
            | Self::Stopping { id, .. }
            | Self::Scrollback { id, .. }
            | Self::ScrollbackMatch { id, .. }
            | Self::Messages { id, .. }
            | Self::MessageDetail { id, .. }
            | Self::SubagentSent { id, .. }
            | Self::MenuAnswered { id, .. }
            | Self::Handed { id, .. }
            | Self::QassActs { id, .. }
            | Self::Subscribed { id, .. }
            | Self::OwnershipRequested { id, .. }
            | Self::OwnershipGranted { id, .. }
            | Self::AgentStateReported { id, .. }
            | Self::ManifestsReloaded { id, .. }
            | Self::FocusEvents { id, .. }
            | Self::RemoteAdded { id, .. }
            | Self::RemoteMissing { id, .. }
            | Self::RemoteInstalled { id, .. }
            | Self::HostColorsNoted { id }
            | Self::Uploaded { id, .. }
            | Self::Listening { id }
            | Self::Heard { id, .. }
            | Self::NewsNoted { id }
            | Self::SplitSaved { id }
            | Self::RestartArmed { id, .. }
            | Self::UpdateState { id, .. }
            | Self::SleepSettings { id, .. }
            | Self::QassWatch { id, .. }
            | Self::Pet { id, .. }
            | Self::Telemetry { id, .. }
            | Self::PersonAt { id, .. }
            | Self::TaskWritten { id, .. }
            | Self::Next { id, .. }
            | Self::Tasks { id, .. }
            | Self::AskWritten { id, .. }
            | Self::Asks { id, .. }
            | Self::ShowWritten { id, .. }
            | Self::Shows { id, .. }
            | Self::Pressure { id, .. }
            | Self::AgentSessions { id, .. }
            | Self::AgentActivity { id, .. }
            | Self::ShowChunk { id, .. }
            | Self::ScheduleWritten { id, .. }
            | Self::Schedules { id, .. }
            | Self::ScheduleRuns { id, .. }
            | Self::TunnelOpened { id, .. }
            | Self::Changes { id, .. }
            | Self::Failed { id, .. } => id,
        }
    }
}

/// The most focus events one terminal keeps.
///
/// A bound, not a target: the list is a glance, and an unbounded per-terminal
/// log in daemon memory grows with how long the session has been open.
pub const MAX_FOCUS_EVENTS: usize = 50;

/// The most characters of a focus label the daemon keeps.
///
/// Characters, not bytes: a label is cut on a char boundary, and a cut in
/// the middle of a multi-byte character would paint garbage.
pub const MAX_FOCUS_LABEL_CHARS: usize = 120;

/// Whether a reported focus kind names a real event.
///
/// The set is closed on purpose, like the push reasons: a free string is
/// where a second protocol grows. Anything else means "a state report with
/// nothing to show", never a failure: older hooks predate the field.
pub fn parse_focus_event(kind: &str) -> bool {
    matches!(kind, "user" | "tool" | "blocked" | "done" | "failed")
}

/// Why a turn failed, in the words every surface shows, by the class the agent's hook
/// reported (Claude Code's `StopFailure` `error`). A class nobody taught this reads as
/// [`API_ERROR`]. One table, so the sidebar, the focus view and the phone say the same.
const FAILURE_WORDS: [(&str, &str); 10] = [
    ("rate_limit", "usage limit reached"),
    ("authentication_failed", "login failed"),
    ("oauth_org_not_allowed", "organization not allowed"),
    ("account_on_hold", "account on hold"),
    ("billing_error", "billing problem"),
    ("invalid_request", "request rejected"),
    ("model_not_found", "model not found"),
    ("server_error", "API server error"),
    ("max_output_tokens", "reply hit the length limit"),
    ("cloud_credential_error", "cloud credentials failed"),
];

/// What a failure says for anything not in [`FAILURE_WORDS`].
const API_ERROR: &str = "API error";

/// A failed event's label (`<class>[ resets <when>]`) in words: `rate_limit resets 5pm`
/// reads `usage limit reached, resets 5pm`. The reset is the agent's own text, already
/// cut and cleaned by [`truncate_focus_label`].
pub fn failure_words(label: &str) -> String {
    let (class, rest) = label.trim().split_once(' ').unwrap_or((label.trim(), ""));
    let words = FAILURE_WORDS
        .iter()
        .find(|(c, _)| *c == class)
        .map_or(API_ERROR, |(_, w)| *w);
    // At most 40 characters of it, as the hook sends: any other sender stays a row's width.
    let when: String = rest
        .trim()
        .strip_prefix("resets ")
        .unwrap_or("")
        .chars()
        .take(40)
        .collect();
    match when.trim() {
        when if !when.is_empty() => format!("{words}, resets {when}"),
        _ => words.to_string(),
    }
}

/// Whether a row's activity is a failure's words, so a push may say it: a failed row
/// from an older hook still carries its last tool label, which never leaves the machine.
pub fn is_failure_words(activity: &str) -> bool {
    let head = activity.split(", resets ").next().unwrap_or("");
    head == API_ERROR || FAILURE_WORDS.iter().any(|(_, w)| *w == head)
}

/// What a hook says about an agent's sub-agents, each named by the agent's own id for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentChange {
    Started(String),
    Ended(String),
    /// Every sub-agent that runs now, from the agent's own list: one held and missing from it
    /// has ended. Never adds one: a start comes as `Started`, and a list read before an end
    /// that lands first would bring that one back.
    Running(Vec<String>),
}

/// Cut a focus label to [`MAX_FOCUS_LABEL_CHARS`] characters.
///
/// Runs of whitespace collapse to one space first: a label travels on one
/// row, and a multi-line prompt head would otherwise break the row it is
/// drawn on.
/// The secrets a command line tends to carry are masked first, by `qoop_parsed::redact`,
/// where every label enters.
pub fn truncate_focus_label(label: &str) -> String {
    // Control characters out first: a label is shown on screens and printed by
    // `qoop agents --json`, and an escape in a command must not travel as one.
    let clean: String = label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let single = redact(&clean.split_whitespace().collect::<Vec<_>>().join(" "));
    if single.chars().count() <= MAX_FOCUS_LABEL_CHARS {
        return single;
    }
    single
        .chars()
        .take(MAX_FOCUS_LABEL_CHARS)
        .collect::<String>()
}

/// The wire name of a runtime state.
///
/// A table and not a derive, because this string is on the socket: ADR-010 freezes the
/// shape of what crosses it, and a rename in the domain would silently rename a field
/// clients match on.
pub fn state_name(state: qoop_domain::AgentRuntimeState) -> &'static str {
    use qoop_domain::AgentRuntimeState as S;
    match state {
        S::Starting => "starting",
        S::Idle => "idle",
        S::Working => "working",
        S::Blocked => "blocked",
        S::Done => "done",
        S::Failed => "failed",
        S::Uncertain => "uncertain",
        S::Unknown => "unknown",
    }
}

/// The runtime state a wire name stands for, the inverse of [`state_name`]; a name it does not
/// know (a tombstone's `sleeping`, a newer daemon's) is `Unknown`.
pub fn state_from_name(name: &str) -> qoop_domain::AgentRuntimeState {
    use qoop_domain::AgentRuntimeState as S;
    match name {
        "starting" => S::Starting,
        "idle" => S::Idle,
        "working" => S::Working,
        "blocked" => S::Blocked,
        "done" => S::Done,
        "failed" => S::Failed,
        "uncertain" => S::Uncertain,
        _ => S::Unknown,
    }
}

/// The state a hook may report, as the daemon reads it.
///
/// The same seven a manifest rule may declare. `uncertain` is deliberately
/// absent: it is a conclusion the precedence layer draws when two sources
/// disagree, and a single report cannot disagree with itself.
pub fn parse_reported_state(name: &str) -> Option<qoop_domain::AgentRuntimeState> {
    use qoop_domain::AgentRuntimeState as S;
    Some(match name {
        "starting" => S::Starting,
        "idle" => S::Idle,
        "working" => S::Working,
        "blocked" => S::Blocked,
        "done" => S::Done,
        "failed" => S::Failed,
        "unknown" => S::Unknown,
        _ => return None,
    })
}

/// The id of a request that did not parse, when its JSON still names one.
///
/// A request from a newer client carries an op this daemon has never heard of. Answering
/// its refusal with an empty id leaves the client unable to tell whose refusal it is, so
/// the id is read out of the raw object when there is one.
pub fn raw_request_id(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("id")?.as_str().map(str::to_string))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connection change says what it does: one that leaves `change` out is not read as a
    /// removal, or as anything else.
    #[test]
    fn a_connection_change_is_named_or_refused() {
        let base = serde_json::json!({
            "op": "SetSpaceConnection", "id": "a", "workspace": 1,
            "connection": "c1", "label": "gh", "provider": "github",
        });
        assert!(serde_json::from_value::<ControlRequest>(base.clone()).is_err());
        for (word, change) in [
            ("read", ConnectionChange::Read),
            ("write", ConnectionChange::Write),
            ("remove", ConnectionChange::Remove),
        ] {
            let mut asked = base.clone();
            asked["change"] = word.into();
            let ControlRequest::SetSpaceConnection { change: read, .. } =
                serde_json::from_value(asked).expect("a named change")
            else {
                panic!("another request");
            };
            assert_eq!(read, change);
        }
    }

    /// A connection's health is one of three words, and a space's connection reads back with
    /// its account and its problem, or without either from an older daemon.
    #[test]
    fn a_connection_health_is_named_and_shown() {
        let asked = serde_json::json!({
            "op": "ConnectionHealth", "id": "h", "workspace": 2,
            "connection": "c1", "health": "unreachable",
        });
        let ControlRequest::ConnectionHealth { health, .. } =
            serde_json::from_value(asked.clone()).expect("a health")
        else {
            panic!("another request");
        };
        assert_eq!(health, Health::Unreachable);
        let mut odd = asked;
        odd["health"] = "fine".into();
        assert!(serde_json::from_value::<ControlRequest>(odd).is_err());
        let old: SpaceConnection = serde_json::from_value(serde_json::json!({
            "connection": "c1", "label": "gh", "provider": "github", "write": false,
        }))
        .expect("an older daemon's row");
        assert_eq!((old.account, old.health), (None, None));
        let now = SpaceConnection {
            account: Some("qoopsy".into()),
            health: Some(HealthNote {
                state: Health::Expired,
                since: 7,
            }),
            ..old
        };
        let text = serde_json::to_value(&now).expect("json");
        assert_eq!(text["account"], "qoopsy");
        assert_eq!(
            text["health"],
            serde_json::json!({"state": "expired", "since": 7})
        );
    }

    /// One chain names a local agent in every reader: the agent title, the stored name, the
    /// tab's name, the head of the conversation id, then its terminal.
    #[test]
    fn an_agent_is_named_by_one_chain() {
        let some = |s: &str| Some(s.to_string());
        let id = Some("0123456789abcdef");
        assert_eq!(
            agent_name(3, some("title"), some("stored"), some("tab"), id),
            "title"
        );
        assert_eq!(
            agent_name(3, None, some("stored"), some("tab"), id),
            "stored"
        );
        assert_eq!(agent_name(3, None, None, some("tab"), id), "tab");
        assert_eq!(agent_name(3, None, None, None, id), "01234567");
        assert_eq!(agent_name(3, None, None, None, None), "terminal 3");
    }

    fn leaf(terminal: u32) -> Pane {
        Pane::Leaf { terminal }
    }

    fn split(dir: SplitDir, first: Pane, second: Pane) -> Pane {
        Pane::Split {
            dir,
            permille: 500,
            questions: 0,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Two by two: 1 and 2 side by side over 3 and 4.
    fn quad() -> Pane {
        split(
            SplitDir::H,
            split(SplitDir::V, leaf(1), leaf(2)),
            split(SplitDir::V, leaf(3), leaf(4)),
        )
    }

    #[test]
    fn a_split_tree_keeps_its_shape_across_the_wire() {
        let json = serde_json::to_string(&quad()).expect("encode");
        let back: Pane = serde_json::from_str(&json).expect("decode");
        assert_eq!(back, quad());
        assert_eq!(back.leaves(), vec![1, 2, 3, 4]);
    }

    /// The width of qass's questions column rides on the root split: it is written only when set,
    /// read as unset from a tree without it, and kept by the two functions that rebuild a tree.
    #[test]
    fn the_questions_width_is_kept_by_the_wire_retain_and_map() {
        let Pane::Split {
            dir,
            permille,
            first,
            second,
            ..
        } = quad()
        else {
            unreachable!("quad is a split")
        };
        let wide = Pane::Split {
            dir,
            permille,
            questions: 70,
            first,
            second,
        };
        let json = serde_json::to_string(&wide).expect("encode");
        assert!(json.contains("\"questions\":70"), "{json}");
        assert_eq!(serde_json::from_str::<Pane>(&json).expect("decode"), wide);
        assert_eq!(wide.retain(&|_| true), Some(wide.clone()));
        assert_eq!(wide.map(&Some), Some(wide.clone()));
        let plain = serde_json::to_string(&quad()).expect("encode");
        assert!(!plain.contains("questions"), "{plain}");
        let old = r#"{"k":"split","dir":"v","permille":500,"first":{"k":"leaf","terminal":1},"second":{"k":"leaf","terminal":2}}"#;
        assert_eq!(
            serde_json::from_str::<Pane>(old).expect("decode"),
            split(SplitDir::V, leaf(1), leaf(2))
        );
    }

    #[test]
    fn retain_collapses_a_split_that_lost_a_side() {
        let kept = quad().retain(&|t| t != 2 && t != 3).expect("two left");
        assert_eq!(kept, split(SplitDir::H, leaf(1), leaf(4)));
        assert_eq!(quad().retain(&|t| t == 4), Some(leaf(4)));
        assert_eq!(quad().retain(&|_| false), None);
    }

    #[test]
    fn map_renumbers_every_leaf_or_gives_up() {
        let moved = quad().map(&|t| Some(t + 10)).expect("all map");
        assert_eq!(moved.leaves(), vec![11, 12, 13, 14]);
        assert_eq!(quad().map(&|t| (t != 3).then_some(t)), None);
    }

    #[test]
    fn an_index_from_an_older_daemon_has_no_splits() {
        let answer: ControlResponse =
            serde_json::from_str(r#"{"op":"Agents","id":"i","agents":[]}"#).expect("decode");
        assert_eq!(
            answer,
            ControlResponse::Agents {
                id: "i".into(),
                agents: Vec::new(),
                splits: Vec::new(),
                qass_checks: None,
            }
        );
        // And an index with none says nothing about them, for an older client.
        let json = serde_json::to_string(&answer).expect("encode");
        assert!(!json.contains("splits"), "{json}");
    }

    #[test]
    fn sleep_settings_cross_the_wire_and_a_bare_one_is_a_read() {
        let read = ControlRequest::SleepSettings {
            id: "s".into(),
            idle_minutes: None,
            exit_when_asleep: None,
        };
        let json = serde_json::to_string(&read).expect("encode");
        assert_eq!(json, r#"{"op":"SleepSettings","id":"s"}"#);
        assert_eq!(
            serde_json::from_str::<ControlRequest>(&json).expect("decode"),
            read
        );

        let write = ControlRequest::SleepSettings {
            id: "w".into(),
            idle_minutes: Some(15),
            exit_when_asleep: Some(false),
        };
        let json = serde_json::to_string(&write).expect("encode");
        assert_eq!(
            serde_json::from_str::<ControlRequest>(&json).expect("decode"),
            write
        );
        assert_eq!(write.request_id(), "w");

        let answer = ControlResponse::SleepSettings {
            id: "w".into(),
            idle_minutes: 15,
            exit_when_asleep: false,
            problem: None,
        };
        let json = serde_json::to_string(&answer).expect("encode");
        assert!(!json.contains("problem"), "{json}");
        assert_eq!(
            serde_json::from_str::<ControlResponse>(&json).expect("decode"),
            answer
        );
        assert_eq!(answer.request_id(), "w");
    }

    #[test]
    fn qass_watch_crosses_the_wire_and_a_bare_one_is_a_read() {
        let read = ControlRequest::QassWatch {
            id: "q".into(),
            on: None,
        };
        let json = serde_json::to_string(&read).expect("encode");
        assert_eq!(json, r#"{"op":"QassWatch","id":"q"}"#);
        assert_eq!(
            serde_json::from_str::<ControlRequest>(&json).expect("decode"),
            read
        );
        let answer = ControlResponse::QassWatch {
            id: "q".into(),
            on: false,
        };
        let json = serde_json::to_string(&answer).expect("encode");
        assert_eq!(json, r#"{"op":"QassWatch","id":"q","on":false}"#);
        assert_eq!(answer.request_id(), "q");
    }

    #[test]
    fn a_daemon_without_an_op_refuses_it_in_words_a_client_can_test_for() {
        let said = serde_json::from_slice::<ControlRequest>(br#"{"op":"FromTheFuture","id":"x"}"#)
            .expect_err("unknown")
            .to_string();
        assert!(too_old_for(&said, Some("FromTheFuture")), "{said}");
        assert!(
            !too_old_for("some other refusal", Some("FromTheFuture")),
            "{said}"
        );
    }

    #[test]
    fn an_unknown_op_still_gives_up_its_id() {
        let body = br#"{"op":"FromTheFuture","id":"tree-7"}"#;
        assert!(serde_json::from_slice::<ControlRequest>(body).is_err());
        assert_eq!(raw_request_id(body), "tree-7");
        assert_eq!(raw_request_id(b"not json"), "");
    }

    #[test]
    fn readiness_names_setup_before_identity_before_starting() {
        // The gate wins over everything: no session exists while it stands.
        assert_eq!(
            readiness_of(Some("codex"), None, "blocked", true),
            "trust_required"
        );
        // Nothing observed yet: the process may not have printed its first byte.
        assert_eq!(readiness_of(None, None, "unknown", false), "spawning");
        assert_eq!(
            readiness_of(None, None, "starting", false),
            "spawning",
            "no identity outranks the state string"
        );
        // A known program still coming up.
        assert_eq!(
            readiness_of(Some("claude"), None, "starting", false),
            "booting"
        );
        // Past setup, whatever the state: a shell at its prompt, a busy
        // agent, a mid-task approval, a finished one.
        for state in ["idle", "working", "blocked", "done", "failed", "unknown"] {
            assert_eq!(
                readiness_of(Some("sh"), None, state, false),
                "ready",
                "{state}"
            );
        }
        assert_eq!(
            readiness_of(None, Some("docker"), "unknown", false),
            "ready",
            "a wrapper hides the program, not the session"
        );
    }

    #[test]
    fn a_row_from_an_older_daemon_reads_unknown_rather_than_ready() {
        // No `readiness` key: the row predates the field, and silence must
        // not read as permission to type over a trust screen.
        let row: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"blocked"}"#)
                .expect("decode");
        assert_eq!(row.readiness, "unknown");
        assert_eq!(row.agent_session, None);
    }

    #[test]
    fn an_explanation_from_an_older_daemon_is_absent_rather_than_wrong() {
        // No `source`, `rule` or `manifest` keys: the row predates the
        // fields, and silence must read as "nothing to say" rather than as a
        // rule that never matched.
        let row: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"blocked"}"#)
                .expect("decode");
        assert_eq!(row.source, None);
        assert_eq!(row.rule, None);
        assert_eq!(row.manifest, None);
        // And a row that carries them keeps them across the wire.
        let explained: AgentRow = serde_json::from_str(
            r#"{"terminal":2,"workspace":1,"state":"blocked","source":"ScreenHeuristic","rule":"needs_approval","manifest":"claude"}"#,
        )
        .expect("decode");
        assert_eq!(explained.source.as_deref(), Some("ScreenHeuristic"));
        assert_eq!(explained.rule.as_deref(), Some("needs_approval"));
        assert_eq!(explained.manifest.as_deref(), Some("claude"));
    }

    /// The two promises of an unattended move are new: a request without them reads as it
    /// always did (neither), one with neither on the wire is the old bytes, and a daemon from
    /// before them, which ignores keys it does not know, reads the same request without them.
    #[test]
    fn a_restart_ask_without_the_promises_is_the_old_ask() {
        let old: ControlRequest =
            serde_json::from_str(r#"{"op":"RestartWhenSafe","id":"u","version":"1.0.0"}"#)
                .expect("decode");
        assert!(matches!(
            old,
            ControlRequest::RestartWhenSafe {
                keep_tabs: false,
                quiet: false,
                same_version: false,
                ..
            }
        ));
        let plain = serde_json::to_string(&old).expect("encode");
        assert!(
            !plain.contains("keep_tabs") && !plain.contains("quiet") && !plain.contains("same"),
            "{plain}"
        );
        let kept = ControlRequest::RestartWhenSafe {
            id: "u".into(),
            version: "1.0.0".into(),
            keep_tabs: true,
            quiet: true,
            same_version: true,
        };
        let wire = serde_json::to_string(&kept).expect("encode");
        assert!(wire.contains(r#""keep_tabs":true"#) && wire.contains(r#""quiet":true"#));
        assert!(wire.contains(r#""same_version":true"#), "{wire}");
        assert_eq!(
            serde_json::from_str::<ControlRequest>(&wire).expect("decode"),
            kept
        );
        // What an older daemon does with a key it does not know.
        let ignored: ControlRequest = serde_json::from_str(
            r#"{"op":"ListWorkspaces","id":"x","keep_tabs":true,"quiet":true}"#,
        )
        .expect("an unknown key is ignored");
        assert!(matches!(ignored, ControlRequest::ListWorkspaces { .. }));
    }

    /// What a sleep says about the jobs it ended, as a person reads it.
    #[test]
    fn ended_jobs_are_said_with_their_tab_and_programs() {
        let one = EndedJobs {
            terminal: 7,
            jobs: 1,
            programs: vec!["ssh".into(), "zsh".into()],
        };
        assert_eq!(one.said(), "ended 1 background job in tab 7 (ssh, zsh)");
        let agents = EndedJobs {
            terminal: 2,
            jobs: 3,
            programs: Vec::new(),
        };
        assert_eq!(agents.said(), "ended 3 background jobs in tab 2");
    }

    /// The background work a restart ended crosses old clients and daemons both ways: written
    /// only when there is some, absent from an older daemon, and a client from before it (the
    /// phone, an older `qoop`) parses the new daemon's answers and ignores the new keys.
    #[test]
    fn lost_background_work_crosses_old_clients_both_ways() {
        // A row from an older daemon parses with it absent; a new one skips it at zero.
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"idle"}"#).expect("decode");
        assert_eq!(old.lost_background, 0);
        let none = serde_json::to_string(&old).expect("encode");
        assert!(!none.contains("lost_background"), "{none}");
        let mut row = old;
        row.lost_background = 3;
        let json = serde_json::to_string(&row).expect("encode");
        assert!(json.contains(r#""lost_background":3"#), "{json}");
        // An old client: a row type that knows none of it still reads everything else.
        #[derive(serde::Deserialize)]
        struct OldRow {
            terminal: u32,
            workspace: i64,
            state: String,
        }
        let seen: OldRow = serde_json::from_str(&json).expect("an old client parses the row");
        assert_eq!(
            (seen.terminal, seen.workspace, seen.state.as_str()),
            (1, 1, "idle")
        );

        // The answer: the key is written only when something was owed.
        let tasks = |lost_background| ControlResponse::Tasks {
            id: "t".into(),
            tasks: Vec::new(),
            events: Vec::new(),
            more: false,
            space: None,
            items: None,
            item: None,
            loose: None,
            lost_background,
        };
        let plain = serde_json::to_string(&tasks(None)).expect("encode");
        assert!(!plain.contains("lost_background"), "{plain}");
        let told = serde_json::to_string(&tasks(Some(2))).expect("encode");
        assert!(told.contains(r#""lost_background":2"#), "{told}");
        #[derive(serde::Deserialize)]
        struct OldTasks {
            id: String,
            tasks: Vec<serde_json::Value>,
            #[serde(default)]
            more: bool,
        }
        let seen: OldTasks = serde_json::from_str(&told).expect("an old client parses the answer");
        assert_eq!(
            (seen.id.as_str(), seen.tasks.len(), seen.more),
            ("t", 0, false)
        );
        // And the new client reads an old daemon's answer, which has no such key.
        let back: ControlResponse = serde_json::from_str(&plain).expect("decode");
        assert!(matches!(
            back,
            ControlResponse::Tasks {
                lost_background: None,
                ..
            }
        ));

        // The request: the key is written only when asked, and an old daemon ignores it.
        let ask = |lost| ControlRequest::TaskRead {
            id: "r".into(),
            board: false,
            task: None,
            terminal: Some(1),
            token: Some("t".into()),
            before: None,
            lost,
        };
        let quiet = serde_json::to_string(&ask(false)).expect("encode");
        assert!(!quiet.contains("lost"), "{quiet}");
        let asked = serde_json::to_string(&ask(true)).expect("encode");
        assert!(asked.contains(r#""lost":true"#), "{asked}");
        let old_daemon: ControlRequest =
            serde_json::from_str(&quiet.replace("}", r#","future_key":1}"#)).expect("decode");
        assert!(matches!(
            old_daemon,
            ControlRequest::TaskRead { lost: false, .. }
        ));
    }

    /// A sleeping row carries when it slept; a row from an older daemon
    /// parses with it absent, and an older client ignores what it does not
    /// know (no `deny_unknown_fields` on the struct).
    #[test]
    fn a_sleeping_row_carries_when_it_slept_both_ways() {
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"sleeping"}"#)
                .expect("decode");
        assert_eq!(old.slept_at_unix, None);
        let new: AgentRow = serde_json::from_str(
            r#"{"terminal":2,"workspace":1,"state":"sleeping","slept_at_unix":1750000000,"future_key":"ignored"}"#,
        )
        .expect("decode");
        assert_eq!(new.slept_at_unix, Some(1_750_000_000));
        // Skipped on the wire when absent: live rows say nothing new.
        let live = AgentRow {
            space: None,
            command: None,
            clients: Vec::new(),
            menu: None,
            typed_by: None,
            parked: false,
            news: false,
            keep_awake: false,
            qass_skip: false,
            background: 0,
            subagents: 0,
            lost_background: 0,
            exited: None,
            task: None,
            terminal: 3,
            workspace: 1,
            name: None,
            program: Some("zsh".into()),
            behind: None,
            state: "idle".into(),
            readiness: "ready".into(),
            agent: false,
            agent_session: None,
            agent_title: None,
            generation: None,
            source: None,
            rule: None,
            manifest: None,
            last_active_at_unix: None,
            stop: None,
            cwd: None,
            slept_at_unix: None,
            activity: None,
            pgid: None,
            shell_pid: None,
            discards: None,
            status: None,
            answered: None,
            with_qass: false,
            qass_missed: false,
            qass_away: None,
            menu_seal: None,
        };
        let encoded = serde_json::to_string(&live).expect("encode");
        assert!(!encoded.contains("slept_at_unix"), "{encoded}");
        assert!(
            !encoded.contains("qass_away") && !encoded.contains("menu_seal"),
            "{encoded}"
        );
    }

    /// A hand for another machine's qass and a menu's seal cross both ways: absent from an
    /// older daemon or client, kept when sent, and ignored by an older reader.
    #[test]
    fn an_away_hand_and_a_menu_seal_parse_both_ways() {
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"blocked"}"#)
                .expect("decode");
        assert_eq!((old.qass_away, old.menu_seal), (None, None));
        let new: AgentRow = serde_json::from_str(
            r#"{"terminal":2,"workspace":1,"state":"blocked","with_qass":true,
                "qass_away":{"at":1750000000,"by":"ab12"},"menu_seal":812}"#,
        )
        .expect("decode");
        assert_eq!(
            new.qass_away,
            Some(AwayHand {
                at: 1_750_000_000,
                by: "ab12".into()
            })
        );
        assert_eq!(new.menu_seal, Some(812));
        let back = serde_json::to_string(&new).expect("encode");
        assert!(
            back.contains(r#""qass_away":{"at":1750000000,"by":"ab12"}"#),
            "{back}"
        );

        let old_hand: Hand =
            serde_json::from_str(r#"{"terminal":3,"generation":2,"seal":9}"#).expect("decode");
        assert_eq!(old_hand.away, None);
        let local = serde_json::to_string(&old_hand).expect("encode");
        assert!(!local.contains("away"), "{local}");
        let away: Hand = serde_json::from_str(r#"{"terminal":3,"away":"ab12"}"#).expect("decode");
        assert_eq!(away.away.as_deref(), Some("ab12"));
    }

    /// G8: activity and place fields cross old daemons both ways. A row from
    /// an older daemon parses with both absent; a row that carries them keeps
    /// them. `future_key` stands in for the next version's field: no
    /// `deny_unknown_fields` anywhere on the struct, so an older client
    /// reading a newer daemon's rows ignores what it does not know.
    #[test]
    fn activity_and_place_fields_parse_both_ways() {
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"idle"}"#).expect("decode");
        assert_eq!(old.last_active_at_unix, None);
        assert_eq!(old.cwd, None);
        let new: AgentRow = serde_json::from_str(
            r#"{"terminal":2,"workspace":1,"state":"idle","last_active_at_unix":1750000000,"cwd":"/tmp/work","future_key":"ignored"}"#,
        )
        .expect("decode");
        assert_eq!(new.last_active_at_unix, Some(1_750_000_000));
        assert_eq!(new.cwd.as_deref(), Some("/tmp/work"));
    }

    /// A row's task crosses old daemons both ways: absent from an older daemon's row, kept
    /// from a newer one's, and a row with none writes no key at all.
    #[test]
    fn the_task_field_parses_both_ways() {
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"idle"}"#).expect("decode");
        assert_eq!(old.task, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("\"task\""));
        let new: AgentRow = serde_json::from_str(
            r#"{"terminal":1,"workspace":1,"state":"idle","task":{"id":3,"goal":"g","stage":"planning","claimed":true,"later":1}}"#,
        )
        .expect("decode");
        assert_eq!(
            new.task,
            Some(TaskRef {
                id: 3,
                goal: "g".into(),
                stage: "planning".into(),
                claimed: true,
                item: None,
                steps_done: 0,
                steps_total: 0,
            })
        );
    }

    /// A task's item and its step counts cross old daemons both ways: absent from an older
    /// daemon's row (no item, no steps), kept from a newer one's, and written only when there.
    #[test]
    fn a_task_refs_steps_parse_both_ways() {
        let old: TaskRef =
            serde_json::from_str(r#"{"id":3,"goal":"g","stage":"planning"}"#).expect("decode");
        assert_eq!((old.item, old.steps_done, old.steps_total), (None, 0, 0));
        let bare = serde_json::to_string(&old).unwrap();
        assert!(!bare.contains("item") && !bare.contains("steps"), "{bare}");
        let linked = TaskRef {
            item: Some(7),
            steps_done: 2,
            steps_total: 4,
            ..old
        };
        let back: TaskRef =
            serde_json::from_str(&serde_json::to_string(&linked).unwrap()).expect("decode");
        assert_eq!(back, linked);
    }

    /// A row's stop crosses old daemons both ways, as the task does.
    #[test]
    fn the_stop_field_parses_both_ways() {
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"idle"}"#).expect("decode");
        assert_eq!(old.stop, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("\"stop\""));
        let new: AgentRow = serde_json::from_str(
            r#"{"terminal":1,"workspace":1,"state":"idle","stop":"1750000005.2"}"#,
        )
        .expect("decode");
        assert_eq!(new.stop.as_deref(), Some("1750000005.2"));
        assert!(
            serde_json::to_string(&new)
                .unwrap()
                .contains(r#""stop":"1750000005.2""#)
        );
    }

    /// `Focus`'s zoom crosses older peers both ways: absent is read as no zoom asked, and
    /// no zoom is written as nothing, so an older daemon or interface sees the shape it knows.
    #[test]
    fn the_focus_zoom_parses_both_ways() {
        let old: ControlRequest =
            serde_json::from_str(r#"{"op":"Focus","id":"f","terminal":3}"#).expect("decode");
        assert!(matches!(old, ControlRequest::Focus { zoom: None, .. }));
        let plain = ControlRequest::Focus {
            id: "f".into(),
            terminal: 3,
            zoom: None,
        };
        assert!(
            !serde_json::to_string(&plain)
                .expect("encode")
                .contains("zoom")
        );
        let event = EventMessage::Focus {
            terminal: 3,
            zoom: Some(true),
        };
        let wire = serde_json::to_string(&event).expect("encode");
        assert_eq!(
            serde_json::from_str::<EventMessage>(&wire).expect("decode"),
            event
        );
        let older: EventMessage =
            serde_json::from_str(&wire.replace(",\"zoom\":true", "")).expect("an older event");
        assert_eq!(
            older,
            EventMessage::Focus {
                terminal: 3,
                zoom: None
            }
        );
    }

    /// A row's shell pid crosses old daemons both ways, as the stop does.
    #[test]
    fn the_shell_pid_field_parses_both_ways() {
        let old: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"idle"}"#).expect("decode");
        assert_eq!(old.shell_pid, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("shell_pid"));
        let new: AgentRow =
            serde_json::from_str(r#"{"terminal":1,"workspace":1,"state":"idle","shell_pid":4242}"#)
                .expect("decode");
        assert_eq!(new.shell_pid, Some(4242));
        assert!(
            serde_json::to_string(&new)
                .unwrap()
                .contains(r#""shell_pid":4242"#)
        );
    }

    #[test]
    fn a_request_and_its_response_carry_the_same_id() {
        let request = ControlRequest::CreateTerminal {
            id: "r1".into(),
            cwd: None,
            workspace: None,
            name: None,
        };
        let response = ControlResponse::TerminalCreated {
            id: request.request_id().to_string(),
            terminal: 7,
        };
        assert_eq!(request.request_id(), response.request_id());
    }

    #[test]
    fn the_wire_form_round_trips() {
        for request in [
            ControlRequest::CreateTerminal {
                id: "a".into(),
                cwd: Some("/tmp".into()),
                workspace: Some(2),
                name: None,
            },
            ControlRequest::CloseTerminal {
                id: "b".into(),
                terminal: 3,
            },
            ControlRequest::Subscribe {
                id: "c".into(),
                terminals: vec![1, 2, 3],
            },
            ControlRequest::ReportAgentState {
                from: None,
                id: "d".into(),
                terminal: 3,
                token: "qoop-3-abc".into(),
                state: "working".into(),
                visible_blocker: false,
                visible_idle: false,
                visible_working: true,
                clock: 1758000000000000000,
                session: None,
                event: Some("tool".into()),
                label: Some("Read foo.rs".into()),
                said: None,
            },
            ControlRequest::ReloadAgentManifests { id: "e".into() },
        ] {
            let encoded = serde_json::to_vec(&request).expect("encode");
            let decoded: ControlRequest = serde_json::from_slice(&encoded).expect("decode");
            assert_eq!(request, decoded);
        }
    }

    #[test]
    fn a_hook_report_carries_its_id_and_an_old_client_omits_the_new_fields() {
        // New fields are defaulted, so a hook built against an older schema still
        // parses: it just claims no visible flags, no clock, and no focus event.
        let minimal =
            br#"{"op":"ReportAgentState","id":"x","terminal":1,"token":"t","state":"idle"}"#;
        let request: ControlRequest = serde_json::from_slice(minimal).expect("decode");
        assert_eq!(
            request,
            ControlRequest::ReportAgentState {
                from: None,
                id: "x".into(),
                terminal: 1,
                token: "t".into(),
                state: "idle".into(),
                visible_blocker: false,
                visible_idle: false,
                visible_working: false,
                clock: 0,
                session: None,
                event: None,
                label: None,
                said: None,
            }
        );
    }

    #[test]
    fn a_failure_reads_in_words_and_only_its_words_count_as_one() {
        assert_eq!(failure_words("authentication_failed"), "login failed");
        assert_eq!(
            failure_words("rate_limit resets 5pm"),
            "usage limit reached, resets 5pm"
        );
        assert_eq!(failure_words("rate_limit resets "), "usage limit reached");
        let long = format!("rate_limit resets {}", "x".repeat(200));
        assert_eq!(
            failure_words(&long).chars().count(),
            "usage limit reached, resets ".len() + 40
        );
        assert_eq!(failure_words("unknown"), "API error");
        assert_eq!(failure_words("some_new_class"), "API error");
        assert_eq!(failure_words(""), "API error");
        for words in [
            "login failed",
            "usage limit reached, resets 5pm",
            "API error",
        ] {
            assert!(is_failure_words(words), "{words}");
        }
        // A tool label stays on the machine: never taken for a cause.
        for label in ["Bash cargo publish", "Edit src/a.rs", "thinking", ""] {
            assert!(!is_failure_words(label), "{label}");
        }
    }

    #[test]
    fn only_the_five_focus_kinds_count_as_an_event() {
        for kind in ["user", "tool", "blocked", "done", "failed"] {
            assert!(parse_focus_event(kind), "{kind}");
        }
        // Anything else is a state report with nothing to show, never a failure.
        for kind in ["", "working", "idle", "started", "TOOL", "note"] {
            assert!(!parse_focus_event(kind), "{kind}");
        }
    }

    #[test]
    fn a_focus_label_is_single_line_and_cut_on_a_char_boundary() {
        assert_eq!(truncate_focus_label("Read foo.rs"), "Read foo.rs");
        assert_eq!(
            truncate_focus_label("first line\nsecond line"),
            "first line second line"
        );
        // Secrets a command line carries are masked where every label enters.
        assert_eq!(
            truncate_focus_label("Bash curl -H \"Authorization: Bearer ghx123\" https://x"),
            "Bash curl -H \"Authorization: Bearer *** https://x"
        );
        assert_eq!(
            truncate_focus_label("Bash OPENAI_API_KEY=sk-abc npm test"),
            "Bash OPENAI_API_KEY=*** npm test"
        );
        assert_eq!(
            truncate_focus_label("Bash gh auth ghp_abcdef"),
            "Bash gh auth ***"
        );
        assert_eq!(truncate_focus_label("Edit src/key.rs"), "Edit src/key.rs");
        assert_eq!(
            truncate_focus_label("Bash deploy --token abc123 https://u:pw@h.io/x?api_key=k1&a=2"),
            "Bash deploy --token *** https://u:***@h.io/x?api_key=***&a=2"
        );
        // An escape in a command is text on the way out, never a sequence.
        assert_eq!(
            truncate_focus_label("Bash \x1b]52;c;aGk=\x07 ls"),
            "Bash ]52;c;aGk= ls"
        );
        let long = "x".repeat(MAX_FOCUS_LABEL_CHARS + 40);
        let cut = truncate_focus_label(&long);
        assert_eq!(cut.chars().count(), MAX_FOCUS_LABEL_CHARS);
        // Multibyte survives the cut: no half character at the edge.
        let wide = "ö".repeat(MAX_FOCUS_LABEL_CHARS + 40);
        let cut = truncate_focus_label(&wide);
        assert_eq!(cut.chars().count(), MAX_FOCUS_LABEL_CHARS);
        assert!(cut.is_char_boundary(cut.len()));
    }

    #[test]
    fn a_focus_event_list_round_trips_with_its_id() {
        let request = ControlRequest::ListFocusEvents {
            id: "f1".into(),
            terminal: 2,
            last_n: 20,
        };
        let encoded = serde_json::to_vec(&request).expect("encode");
        let decoded: ControlRequest = serde_json::from_slice(&encoded).expect("decode");
        assert_eq!(request, decoded);
        let response = ControlResponse::FocusEvents {
            id: request.request_id().to_string(),
            terminal: 2,
            events: vec![FocusEvent {
                kind: "tool".into(),
                label: "Read foo.rs".into(),
                at_unix: 100,
            }],
        };
        assert_eq!(request.request_id(), response.request_id());
        let encoded = serde_json::to_vec(&response).expect("encode");
        let decoded: ControlResponse = serde_json::from_slice(&encoded).expect("decode");
        assert_eq!(response, decoded);
    }

    /// A picked colour crosses the wire; a row from an older daemon reads as auto, and a
    /// row with no pick says nothing about it, so an older client sees the row it knew.
    #[test]
    fn a_space_colour_crosses_the_wire_and_its_absence_is_auto() {
        let old: WorkspaceRow =
            serde_json::from_str(r#"{"id":1,"name":"w","terminals":0}"#).expect("decode");
        assert_eq!(old.ink, None);
        let picked = WorkspaceRow {
            ink: Some(4),
            ..old.clone()
        };
        let text = serde_json::to_string(&picked).expect("encode");
        assert_eq!(
            serde_json::from_str::<WorkspaceRow>(&text).expect("decode"),
            picked
        );
        let text = serde_json::to_string(&old).expect("encode");
        assert!(!text.contains("ink"), "{text}");
        assert!(!text.contains("link"), "{text}");
        let linked = WorkspaceRow {
            link: Some(LinkState::Parked),
            ..old.clone()
        };
        let text = serde_json::to_string(&linked).expect("encode");
        assert_eq!(
            serde_json::from_str::<WorkspaceRow>(&text).expect("decode"),
            linked
        );

        for ink in [Some(2), None] {
            let request = ControlRequest::SetWorkspaceInk {
                id: "ink-1".into(),
                workspace: 3,
                ink,
            };
            let encoded = serde_json::to_vec(&request).expect("encode");
            assert_eq!(
                serde_json::from_slice::<ControlRequest>(&encoded).expect("decode"),
                request
            );
            assert_eq!(request.request_id(), "ink-1");
        }
    }

    #[test]
    fn a_scrollback_search_round_trips_and_a_miss_carries_no_row_on_the_wire() {
        let request = ControlRequest::SearchScrollback {
            id: "search-1".into(),
            terminal: 3,
            query: "ERROR".into(),
            from: 70_000,
            backward: true,
        };
        let encoded = serde_json::to_vec(&request).expect("encode");
        let decoded: ControlRequest = serde_json::from_slice(&encoded).expect("decode");
        assert_eq!(request, decoded);
        let miss = ControlResponse::ScrollbackMatch {
            id: "search-1".into(),
            terminal: 3,
            row: None,
            col: 0,
            resume: Some(12_000),
        };
        assert_eq!(request.request_id(), miss.request_id());
        let text = serde_json::to_string(&miss).expect("encode");
        assert!(
            !text.contains("\"row\""),
            "an absent row is left off: {text}"
        );
        let decoded: ControlResponse = serde_json::from_str(&text).expect("decode");
        assert_eq!(miss, decoded);
    }

    #[test]
    fn only_the_seven_reportable_states_parse_and_uncertain_does_not() {
        use qoop_domain::AgentRuntimeState as S;
        for (name, state) in [
            ("starting", S::Starting),
            ("idle", S::Idle),
            ("working", S::Working),
            ("blocked", S::Blocked),
            ("done", S::Done),
            ("failed", S::Failed),
            ("unknown", S::Unknown),
        ] {
            assert_eq!(parse_reported_state(name), Some(state), "{name}");
        }
        assert_eq!(parse_reported_state("uncertain"), None);
        assert_eq!(parse_reported_state("busy"), None);
        assert_eq!(parse_reported_state(""), None);
    }

    /// The session history survives the wire, and a client that names no range asks for all.
    #[test]
    fn the_session_history_round_trips_and_an_old_client_leaves_the_range_out() {
        fn back<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(value: T) {
            let wire = serde_json::to_vec(&value).expect("encode");
            assert_eq!(serde_json::from_slice::<T>(&wire).expect("decode"), value);
        }
        back(ControlRequest::AgentSessions {
            id: "s".into(),
            dirs: vec!["/w/a".into()],
            from_ms: Some(1),
            to_ms: Some(2),
            limit: 8,
        });
        back(ControlResponse::AgentSessions {
            id: "s".into(),
            reading: false,
            sessions: vec![SessionRow {
                key: "/p/x.jsonl".into(),
                agent: "claude".into(),
                id: "x".into(),
                cwd: Some("/w/a".into()),
                title: Some("fix it".into()),
                started_at: Some(1),
                updated_at: Some(2),
                tokens: 30,
                prompts: 2,
                resume: Some("claude --resume x".into()),
                gone: false,
                first: Some("fix it in the parser".into()),
                branch: Some("fix/parser".into()),
            }],
        });
        back(ControlResponse::AgentActivity {
            id: "a".into(),
            reading: true,
            days: vec![qoop_parsed::index::Day {
                day: "2026-10-20".into(),
                tokens: 5,
                prompts: 1,
                sessions: 1,
                projects: Vec::new(),
                agents: Vec::new(),
            }],
        });
        let bare = br#"{"op":"AgentSessions","id":"s","limit":3}"#;
        assert!(matches!(
            serde_json::from_slice(bare),
            Ok(ControlRequest::AgentSessions {
                from_ms: None,
                to_ms: None,
                ..
            })
        ));
    }

    /// The chat requests, answers and news survive the wire, and what an older client or
    /// daemon does not know degrades to the refusal the clients already handle.
    #[test]
    fn the_chat_messages_round_trip_and_an_old_peer_refuses_them_by_name() {
        fn back<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(value: T) {
            let wire = serde_json::to_vec(&value).expect("encode");
            assert_eq!(serde_json::from_slice::<T>(&wire).expect("decode"), value);
        }
        back(ControlRequest::Messages {
            id: "m".into(),
            terminal: 3,
            skip: 60,
            limit: 30,
            revision: Some(qoop_parsed::REVISION_MASK),
        });
        back(ControlRequest::MessageDetail {
            id: "d".into(),
            terminal: 3,
            tool_id: "toolu_1".into(),
            max_bytes: Some(4096),
        });
        back(ControlResponse::Messages {
            id: "m".into(),
            revision: qoop_parsed::REVISION_MASK,
            reset: true,
            first_seq: 7,
            has_older: true,
            items: vec![
                qoop_parsed::Item::User {
                    seq: 7,
                    ts: Some(1),
                    text: "hi".into(),
                    attachments: Vec::new(),
                    queued: false,
                },
                qoop_parsed::Item::Compaction { seq: 8, text: None },
            ],
            warnings: 2,
        });
        back(ControlResponse::MessageDetail {
            id: "d".into(),
            input: "in".into(),
            output: "out".into(),
            truncated: true,
        });
        back(EventMessage::MessagesChanged {
            terminal: 3,
            revision: 9,
        });
        // A client that predates `revision` and `max_bytes` leaves them out.
        let old = br#"{"op":"Messages","id":"m","terminal":3,"skip":0,"limit":5}"#;
        assert!(matches!(
            serde_json::from_slice(old),
            Ok(ControlRequest::Messages { revision: None, .. })
        ));
        let old = br#"{"op":"MessageDetail","id":"d","terminal":3,"tool_id":"t"}"#;
        assert!(matches!(
            serde_json::from_slice(old),
            Ok(ControlRequest::MessageDetail {
                max_bytes: None,
                ..
            })
        ));
        // A daemon that does not have the variant answers `unknown variant`, which both
        // interfaces take for "too old" and fall back to the terminal on.
        #[derive(Debug, Deserialize)]
        #[serde(tag = "op")]
        #[allow(dead_code)]
        enum Before {
            Scrollback { id: String },
        }
        let asked = serde_json::to_vec(&ControlRequest::Messages {
            id: "m".into(),
            terminal: 1,
            skip: 0,
            limit: 1,
            revision: None,
        })
        .expect("encode");
        let refusal = serde_json::from_slice::<Before>(&asked)
            .expect_err("an older daemon cannot read it")
            .to_string();
        assert!(too_old_for(&refusal, Some("Messages")), "{refusal}");
        assert!(!too_old_for(&refusal, Some("MessageDetail")), "{refusal}");
    }

    /// Skip and complete are the phone's shapes (`protocol.ts` `ScheduleOp`), serde names either
    /// one `unknown variant` to a decoder without it, and `done_at` and `skip_until` are left off
    /// for an older client and read as none from an older daemon.
    #[test]
    fn a_skip_and_a_complete_round_trip_and_serde_names_an_unknown_op() {
        let skip = ScheduleOp::Skip {
            schedule: 3,
            slot: 1_800_000_000,
        };
        let complete = ScheduleOp::Complete { schedule: 3 };
        assert_eq!(
            serde_json::to_value(&skip).expect("encode"),
            serde_json::json!({"kind": "skip", "schedule": 3, "slot": 1_800_000_000})
        );
        assert_eq!(
            serde_json::to_value(&complete).expect("encode"),
            serde_json::json!({"kind": "complete", "schedule": 3})
        );
        #[derive(Debug, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum Before {
            Pause { schedule: i64 },
        }
        for (op, name) in [(skip, "skip"), (complete, "complete")] {
            let request = ControlRequest::ScheduleWrite {
                id: "w".into(),
                terminal: None,
                token: None,
                action: Box::new(op.clone()),
            };
            let wire = serde_json::to_vec(&request).expect("encode");
            assert_eq!(
                serde_json::from_slice::<ControlRequest>(&wire).expect("decode"),
                request
            );
            let refusal = serde_json::from_value::<Before>(serde_json::to_value(&op).unwrap())
                .expect_err("a decoder without the op cannot read it")
                .to_string();
            assert!(
                refusal.contains(&format!("unknown variant `{name}`")),
                "{refusal}"
            );
        }
        let old = serde_json::json!({
            "id": 1, "name": "n", "agent": "claude", "cwd": "/tmp", "prompt": "go",
            "paused": true, "created_at": 0, "when": "every day 09:00",
        });
        let info: ScheduleInfo = serde_json::from_value(old).expect("an older daemon's row");
        assert_eq!((info.done_at, info.skip_until), (None, None));
        let bare = serde_json::to_value(&info).expect("encode");
        assert!(bare.get("done_at").is_none() && bare.get("skip_until").is_none());
        let done = ScheduleInfo {
            done_at: Some(5),
            skip_until: Some(7),
            ..info
        };
        let wire = serde_json::to_vec(&done).expect("encode");
        assert_eq!(
            serde_json::from_slice::<ScheduleInfo>(&wire).expect("decode"),
            done
        );
    }

    #[test]
    fn an_unknown_operation_is_rejected_rather_than_defaulted() {
        let bad = br#"{"op":"DestroyEverything","id":"x"}"#;
        assert!(serde_json::from_slice::<ControlRequest>(bad).is_err());
    }

    /// A state read back from its wire name is the state: no name is lost on the way, and one
    /// nobody knows reads `unknown`.
    #[test]
    fn a_state_name_reads_back_as_its_state() {
        use qoop_domain::AgentRuntimeState as S;
        for state in [
            S::Starting,
            S::Idle,
            S::Working,
            S::Blocked,
            S::Done,
            S::Failed,
            S::Uncertain,
            S::Unknown,
        ] {
            assert_eq!(state_from_name(state_name(state)), state);
        }
        assert_eq!(state_from_name("sleeping"), S::Unknown);
    }

    fn live(state: &'static str, last_active: Option<i64>, subagents: usize) -> Tab {
        Tab {
            live: Some(Live {
                state,
                last_active,
                subagents,
            }),
            asleep_since: None,
            // qass would check a claim here: the case a claim reads `checks` in.
            checks: true,
        }
    }

    /// A wait stage on a claimed task whose tab is gone reads Checks: nobody is there to answer
    /// the wait, and the claim waits for its check. A sleeping tab, a live tab and a task with
    /// no claim keep Waits.
    #[test]
    fn a_wait_on_a_claimed_task_with_no_tab_reads_checks() {
        let waits = StatusInput {
            stage: "waiting-human",
            waiting_at: Some(400),
            updated_at: 500,
            ..Default::default()
        };
        let claimed = StatusInput {
            claimed_at: Some(420),
            ..waits
        };
        assert_eq!(status(claimed), (Status::Checks, 420), "claimed, no tab");
        let asleep = Tab {
            live: None,
            asleep_since: Some(100),
            checks: true,
        };
        assert_eq!(
            status(StatusInput {
                tab: asleep,
                ..claimed
            }),
            (Status::Waits, 400),
            "claimed, asleep"
        );
        assert_eq!(
            status(StatusInput {
                tab: live("idle", Some(490), 0),
                ..claimed
            }),
            (Status::Waits, 400),
            "claimed, live"
        );
        assert_eq!(status(waits), (Status::Waits, 400), "unclaimed, no tab");
    }

    /// The board reads an agent off its row the way the row's own status does: a shell or
    /// monitor left running after its turn is not work, sub-agents it waits on are, and a
    /// failure is a failure whatever still runs.
    #[test]
    fn a_shell_left_running_is_not_work_on_the_board() {
        let row = |state: &str, background: u32, subagents: u32| -> AgentRow {
            serde_json::from_value(serde_json::json!({
                "terminal": 3, "workspace": 1, "state": state, "readiness": "ready",
                "agent": true, "background": background, "subagents": subagents,
            }))
            .expect("a row")
        };
        let of = |r: AgentRow| {
            status(StatusInput {
                stage: "implementing",
                updated_at: 500,
                tab: Tab {
                    live: Live::of_row(&r),
                    asleep_since: None,
                    checks: true,
                },
                ..Default::default()
            })
            .0
        };
        assert_eq!(of(row("idle", 1, 0)), Status::Idle, "one shell");
        assert_eq!(of(row("idle", 3, 2)), Status::Working, "two sub-agents");
        assert_eq!(
            of(row("failed", 2, 2)),
            Status::Error,
            "failed with sub-agents"
        );
    }

    /// One case per row of the status table, in its order: the first that holds wins, and
    /// each takes its time from the field that names the moment.
    #[test]
    fn a_status_is_decided_by_the_first_case_that_holds() {
        let open = StatusInput {
            stage: "implementing",
            updated_at: 500,
            ..Default::default()
        };
        let closed = |outcome, claimed_at| StatusInput {
            outcome: Some(outcome),
            claimed_at,
            closed_at: Some(300),
            ..open
        };
        assert_eq!(status(closed("verified", None)), (Status::Finished, 300));
        assert_eq!(status(closed("failed", None)), (Status::Finished, 300));
        assert_eq!(
            status(closed("superseded", Some(200))),
            (Status::Replaced, 300)
        );
        assert_eq!(status(closed("superseded", None)), (Status::Replaced, 300));
        assert_eq!(status(closed("abandoned", None)), (Status::Closed, 300));
        // A stage wait: the time of the event, whatever `updated_at` says now.
        let waits = StatusInput {
            stage: "waiting-human",
            waiting_at: Some(400),
            ..open
        };
        assert_eq!(status(waits), (Status::Waits, 400));
        assert_eq!(
            status(StatusInput {
                waiting_at: None,
                ..waits
            }),
            (Status::Waits, 500)
        );
        // Its turn running is no wait (tab 752): the board says working, as the row does.
        assert_eq!(
            status(StatusInput {
                tab: live("working", Some(480), 0),
                ..waits
            }),
            (Status::Working, 480)
        );
        assert_eq!(
            status(StatusInput {
                tab: live("idle", Some(480), 2),
                ..waits
            }),
            (Status::Working, 480),
            "its turn over, its sub-agents still running"
        );
        assert_eq!(
            status(StatusInput {
                tab: live("idle", Some(480), 0),
                ..waits
            }),
            (Status::Waits, 400)
        );
        // A blocked tab: the live row's time.
        let blocked = StatusInput {
            tab: live("blocked", Some(450), 0),
            ..open
        };
        assert_eq!(status(blocked), (Status::Waits, 450));
        // Claimed beats asleep and a live tab; a wait beats a claim. A claim nobody can check
        // waits on him (`qass_checks_*` in asks.rs takes each way it cannot).
        let claimed = StatusInput {
            claimed_at: Some(420),
            tab: live("working", Some(490), 0),
            ..open
        };
        assert_eq!(status(claimed), (Status::Checks, 420));
        let unchecked = Tab {
            checks: false,
            ..claimed.tab
        };
        assert_eq!(
            status(StatusInput {
                tab: unchecked,
                ..claimed
            }),
            (Status::Waits, 420)
        );
        assert_eq!(
            status(StatusInput {
                tab: live("blocked", Some(1), 0),
                ..claimed
            })
            .0,
            Status::Waits
        );
        let asleep = StatusInput {
            tab: Tab {
                live: None,
                asleep_since: Some(100),
                checks: true,
            },
            ..open
        };
        assert_eq!(status(asleep), (Status::Asleep, 100));
        for state in ["working", "starting"] {
            let tab = live(state, Some(490), 0);
            assert_eq!(
                status(StatusInput { tab, ..open }),
                (Status::Working, 490),
                "{state}"
            );
        }
        // Running sub-agents keep a settled tab working; a failure is a failure whatever runs.
        for state in ["idle", "done", "unknown"] {
            let tab = live(state, Some(480), 2);
            assert_eq!(
                status(StatusInput { tab, ..open }),
                (Status::Working, 480),
                "{state}"
            );
        }
        let tab = live("failed", Some(480), 2);
        assert_eq!(status(StatusInput { tab, ..open }), (Status::Error, 480));
        let failed = StatusInput {
            tab: live("failed", Some(470), 0),
            ..open
        };
        assert_eq!(status(failed), (Status::Error, 470));
        for state in ["idle", "done"] {
            let tab = live(state, Some(460), 0);
            assert_eq!(
                status(StatusInput { tab, ..open }),
                (Status::Idle, 460),
                "{state}"
            );
        }
        // No last-active time yet (a restart): the record's.
        let tab = live("idle", None, 0);
        assert_eq!(status(StatusInput { tab, ..open }), (Status::Idle, 500));
        // Not known: an unsure tab, or a task with a terminal and no live row.
        for tab in [
            live("unknown", Some(460), 0),
            live("uncertain", Some(460), 0),
            Tab::default(),
        ] {
            assert_eq!(status(StatusInput { tab, ..open }), (Status::Unknown, 500));
        }
        // A remote agent keeps the stage it reported, at its report.
        let remote = StatusInput {
            remote: true,
            outcome: Some("verified"),
            ..open
        };
        assert_eq!(status(remote), (Status::Remote, 500));
    }

    /// An agent whose tab closed reads `closed` on its item and one that was checked reads
    /// `finished`; an agent still open reads from its tab.
    #[test]
    fn an_abandoned_agent_reads_closed_and_a_verified_one_finished() {
        let mut s = qoop_store::Store::in_memory().expect("store");
        let ws = s.create_workspace("work", 1).unwrap();
        let (item, _) = s.add_item(ws, "ship", "", None, 2).unwrap();
        let mut tasks = Vec::new();
        for terminal in [1, 2, 3] {
            let t = s
                .create_terminal(terminal, ws, "/tmp", "/bin/sh", 3)
                .unwrap();
            let task = s.open_task(t, "work", false, 4).unwrap();
            s.link_task(task, item, 5).unwrap();
            tasks.push((t, task));
        }
        s.close_task(tasks[0].1, qoop_store::Outcome::Verified, "checked", 10)
            .unwrap();
        s.close_terminal(tasks[1].0, 11).unwrap();
        let row = s.items(20).unwrap().remove(0);
        let info = item_info(
            row,
            |_| None,
            |t| {
                if t == tasks[2].0 {
                    live("working", Some(19), 0)
                } else {
                    Tab::default()
                }
            },
        );
        let said: Vec<_> = info
            .agents
            .iter()
            .map(|a| (a.task, a.status.as_str(), a.status_at))
            .collect();
        assert_eq!(
            said,
            [
                (tasks[0].1, "finished", 10),
                (tasks[1].1, "closed", 11),
                (tasks[2].1, "working", 19)
            ]
        );
    }
}

/// What the daemon says without being asked.
///
/// On its own channel, because a notification is not an answer: a client waiting for the
/// response to its own request must not have to filter somebody else's news out of the
/// same lane, and a client that ignores events entirely still works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum EventMessage {
    /// The process in this terminal, or what is believed about it, is not what it was.
    ///
    /// Deliberately not the new state: a notification that carries state is a second source
    /// of truth that can arrive out of order with the first. This says where to look, and
    /// `ListAgents` says what is there.
    AgentChanged { terminal: TerminalStream },
    /// Show this terminal, asked for by `qoop focus`. An interface switches to it as if
    /// its row were clicked; every other client ignores it, and so does an older
    /// interface, the event lane being lenient.
    Focus {
        terminal: TerminalStream,
        /// As the request's `zoom`: absent leaves the zoom alone, and an older interface
        /// ignores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom: Option<bool>,
    },
    /// Some news for this connection was dropped before it arrived. Re-read the whole
    /// index rather than waiting for the next change: the missed change may be the last
    /// one for a while, and waiting would leave the client behind silently.
    ///
    /// An older client that does not know this variant ignores it (the event lane
    /// decodes leniently by design), which degrades to the old behaviour of waiting
    /// for the next change rather than breaking the connection.
    Resync,
    /// A task, a board item or a space goal changed: a board reads them again. Sent only
    /// when a write changed something. An older client drops it, the event lane being
    /// lenient.
    TasksChanged,
    /// The question inbox changed: a card came, was answered or ended. Says where to look,
    /// like `AgentChanged`; `AskRead` says what is there. An older client ignores it.
    AsksChanged,
    /// The chat of `terminal` has a new `revision`: its session file grew. Sent only for a
    /// terminal a client asked about in the last 30 seconds, at most once a second; says
    /// where to look, and `Messages` says what is there. An older client ignores it, the
    /// event lane being lenient.
    MessagesChanged {
        terminal: TerminalStream,
        revision: u64,
    },
    /// The machine started or stopped running out of disk or memory: `PressureRead` says
    /// what is there. An older client ignores it, the event lane
    /// being lenient.
    PressureChanged,
    /// A result was shown: `ShowRead` says what is there. An older client ignores it.
    ShowsChanged,
    /// A space was made, closed, renamed, moved or given something of its own (a colour, a
    /// folder, a goal, keep-awake, a qass skip): `ListWorkspaces` says what is there. An older
    /// client ignores it and learns of a new space with its first tab.
    SpacesChanged,
    /// A schedule was added, changed, removed or run, or a run of one was written (started,
    /// reported or ended): `ScheduleRead` and `ScheduleRuns` say what is there. An older client
    /// ignores it.
    SchedulesChanged,
    /// qass told the owner it finished board items (`qoop qass say`): the message whole, for the
    /// phone's bridge to push once. `id` is the message's own, `terminal` and `space` are
    /// qass's tab (a tap opens it). Sent once, never read again: a connection that misses it
    /// misses that push. An older client ignores it.
    QassSaid {
        id: i64,
        at: i64,
        text: String,
        items: Vec<SaidItem>,
        terminal: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
    },
    /// A program in `terminal` is recording (`on`), and will say so every second while it
    /// does, or has stopped. `listener` numbers the recording. An interface lends its
    /// microphone only right after a key the person pressed there; every other client, and
    /// an older interface, ignores it. See `microphone`.
    Listen {
        terminal: TerminalStream,
        listener: u64,
        on: bool,
    },
}

#[cfg(test)]
mod version_message_tests {
    /// An old daemon says so, rather than reporting a serde error at a person.
    ///
    /// Measured against the real thing: a daemon two days old answered a rename with
    /// `unknown variant RenameWorkspace, expected one of ...`, which reads as a broken
    /// client. The situation is ordinary, because a daemon keeps running across an
    /// upgrade, and the fix is one command.
    #[test]
    fn a_daemon_older_than_its_client_says_which_one_is_old() {
        let said = crate::daemon::unparsable(
            "unknown variant `RenameWorkspace`, expected one of `CreateTerminal`, `Subscribe`",
        );
        assert!(said.contains("older"), "{said}");
        assert!(
            said.contains("`qoop stop`"),
            "the fix has to be in the message: {said}"
        );
        assert!(
            said.contains("comes back"),
            "and it has to say the work is not lost, or nobody will run it: {said}"
        );
        // Anything else is still reported as what it is.
        let other = crate::daemon::unparsable("expected value at line 1 column 1");
        assert!(other.contains("malformed"), "{other}");
        assert!(!other.contains("older"), "{other}");
    }
}
