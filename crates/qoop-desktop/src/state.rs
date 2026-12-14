//! What the window shows, worked out from what the daemon said: plain values and functions,
//! tested without a window.
//!
//! The daemon decides every row's status once (`AgentRow::status`); this file only groups,
//! orders, counts and words what it was told. It never classifies a state on its own.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use qoop_domain::status::{self, Status};
use qoop_runtime::control::{
    AgentMenu, AgentRow, AskInfo, ItemCardInfo, LinkState, Pane, ScheduleInfo, ScheduleRun,
    SleepingTab, StepInfo, TaskEventInfo, TaskInfo, TerminalStream, WorkspaceRow,
};
use qoop_runtime::schedule::{Cron, Naive, Zone, next_slot};

/// What a row shows: the daemon's status, or a sleeping tab (a tab fact, not a status).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Status(Status),
    Sleeping,
}

impl Kind {
    pub fn of(row: &AgentRow) -> Kind {
        if row.state == status::SLEEPING || row.slept_at_unix.is_some() {
            return Kind::Sleeping;
        }
        // An older daemon sends no status: shown as unsure rather than worked out here.
        Kind::Status(
            row.status
                .as_deref()
                .and_then(Status::from_token)
                .unwrap_or(Status::Unknown),
        )
    }

    /// Where it sorts: the daemon's rank, a sleeping tab with the unknown ones.
    pub fn rank(self) -> u8 {
        match self {
            Kind::Status(s) => s.rank(),
            Kind::Sleeping => Status::Unknown.rank(),
        }
    }

    /// The word beside the mark, as DECISION's state table writes it: the states that ask
    /// something of a person or say what happened are capitalised, the quiet ones are not.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Status(Status::Blocked) => "Needs you",
            Kind::Status(Status::Failed) => "Failed",
            Kind::Status(Status::Working | Status::Starting) => "Working",
            Kind::Status(Status::Done) => "Done",
            Kind::Status(Status::Parked) => "Parked",
            Kind::Status(s) => s.word(),
            Kind::Sleeping => status::SLEEPING,
        }
    }

    pub fn needs_you(self) -> bool {
        self == Kind::Status(Status::Blocked)
    }
}

/// The dots of a state's mark on the 3x3 grid, `(x, y)` from the top left, as the phone's
/// `marks.ts` and the TUI's sidebar draw them. `frame` is the working mark's breath; `None`
/// is its still picture (reduce motion).
pub fn mark_dots(kind: Kind, frame: Option<u32>) -> Vec<(u8, u8)> {
    const CENTRE: (u8, u8) = (1, 1);
    const ARM: [(u8, u8); 4] = [(1, 0), (2, 1), (1, 2), (0, 1)];
    const RING: [(u8, u8); 8] = [
        (0, 0),
        (1, 0),
        (2, 0),
        (2, 1),
        (2, 2),
        (1, 2),
        (0, 2),
        (0, 1),
    ];
    const DEPTH: [usize; 8] = [1, 1, 2, 3, 4, 4, 3, 2];
    let breath = |f: u32| {
        let f = (f % 32) as usize;
        let mut dots = vec![CENTRE];
        dots.extend((0..DEPTH[f % 8]).map(|i| ARM[(f / 8 + i) % 4]));
        dots
    };
    match kind {
        // Work running in the background breathes as a turn does (qass's pick, 2026-12-13).
        Kind::Status(Status::Working | Status::Background) => match frame {
            Some(f) => breath(f),
            None => vec![CENTRE, ARM[0], ARM[1]],
        },
        Kind::Status(Status::Starting) => vec![CENTRE, ARM[0], ARM[1]],
        Kind::Status(Status::Blocked) => RING.to_vec(),
        Kind::Status(Status::Failed) => vec![(0, 0), (2, 0), CENTRE, (0, 2), (2, 2)],
        Kind::Status(Status::Done) => (0..3).flat_map(|y| (0..3).map(move |x| (x, y))).collect(),
        Kind::Sleeping => vec![(0, 1), CENTRE, (2, 1)],
        Kind::Status(Status::Parked | Status::Idle | Status::Unknown) => vec![CENTRE],
    }
}

/// The space qass lives in on this machine, kept off the owner's lists.
pub const QASS_SPACE: &str = "qass";

/// What the daemon (through the mux) last said.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub rows: Vec<AgentRow>,
    pub spaces: Vec<WorkspaceRow>,
    pub schedules: Vec<ScheduleInfo>,
    /// qass's switch as `QassWatch` read it; `None` before the first answer.
    pub qass_watch: Option<bool>,
    /// The tabs split into panes, as the daemon keeps them (`Agents::splits`).
    pub splits: Vec<Pane>,
    /// Machines whose qoop refused a hand for This Mac's qass as too old: no hand there.
    pub no_hands: BTreeSet<usize>,
    /// What the shared answer rules read about qass and the hands to it (`qoop_tui::answers`):
    /// kept current by `Desk::note_hand` after every list, card read and switch.
    pub hand: qoop_tui::answers::HandInput,
    /// The tabs between awake and asleep (`qoop_tui::sidebar::Between`), kept as the TUI keeps
    /// them: a woken tab whose agent is not back yet (it reads as no agent while a wrapper
    /// starts it) stays listed, faint, in its place, rather than gone for seconds.
    pub between: qoop_tui::sidebar::Betweens,
    /// Each tab's last activity as its awake row last said it: a tab that sleeps keeps its
    /// place in the newest-first order by it, rather than dropping to the bottom.
    pub stamps: BTreeMap<u32, i64>,
}

/// One line of the column's lists: an awake agent's row, or a sleeping tab that held an agent.
#[derive(Clone, Copy, Debug)]
pub enum Entry<'a> {
    Live(&'a AgentRow),
    /// A sleeping tab as a current daemon lists it, under its space (the second field).
    Asleep(&'a SleepingTab, i64),
}

impl<'a> Entry<'a> {
    pub fn kind(self) -> Kind {
        match self {
            Entry::Live(row) => Kind::of(row),
            Entry::Asleep(..) => Kind::Sleeping,
        }
    }

    pub fn terminal(self) -> u32 {
        match self {
            Entry::Live(row) => row.terminal,
            Entry::Asleep(tab, _) => tab.terminal,
        }
    }

    pub fn workspace(self) -> i64 {
        match self {
            Entry::Live(row) => row.workspace,
            Entry::Asleep(_, space) => space,
        }
    }

    /// The agent in it: the program of an awake row, the agent a sleeping tab resumes.
    pub fn program(self) -> Option<&'a str> {
        match self {
            Entry::Live(row) => row.program.as_deref(),
            Entry::Asleep(tab, _) => tab.agent.as_deref(),
        }
    }

    pub fn title(self) -> String {
        match self {
            Entry::Live(row) => title_of(row),
            Entry::Asleep(tab, _) => tab.label().to_string(),
        }
    }
    /// How long it has been as it is; a sleeping tab's list carries no time.
    pub fn age(self, now: i64) -> Option<String> {
        match self {
            Entry::Live(row) => age_of(row, now),
            Entry::Asleep(..) => None,
        }
    }
}

/// When an agent was last active: since it slept, else its last activity. None after a
/// daemon restart, from an older daemon, and for a sleeping tab, whose list carries no time.
pub fn active_at(entry: Entry<'_>) -> Option<i64> {
    match entry {
        Entry::Live(row) => row.slept_at_unix.or(row.last_active_at_unix),
        Entry::Asleep(..) => None,
    }
}

/// Newest activity first by `at`, no time last; a stable sort, so ties keep the daemon's order.
fn newest_first(rows: &mut [Entry<'_>], at: impl Fn(Entry<'_>) -> Option<i64>) {
    rows.sort_by_key(|e| std::cmp::Reverse(at(*e)));
}

/// The column's order: the spaces, or one list by what each agent asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SideView {
    #[default]
    Spaces,
    Priority,
}

/// One tab of the column's state filter, as the TUI's inbox tabs name them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StateTab {
    #[default]
    All,
    Wants,
    Failed,
    Done,
    Saved,
    Working,
    Asleep,
}

impl StateTab {
    pub const ORDER: [StateTab; 7] = [
        StateTab::All,
        StateTab::Wants,
        StateTab::Failed,
        StateTab::Done,
        StateTab::Saved,
        StateTab::Working,
        StateTab::Asleep,
    ];

    pub fn word(self) -> &'static str {
        match self {
            StateTab::All => "all",
            StateTab::Wants => "wants",
            StateTab::Failed => "failed",
            StateTab::Done => "done",
            StateTab::Saved => "saved",
            StateTab::Working => "working",
            StateTab::Asleep => "asleep",
        }
    }

    /// The state whose mark the tab wears: none for all, and saved has a mark of its own.
    pub fn kind(self) -> Option<Kind> {
        match self {
            StateTab::Wants => Some(Kind::Status(Status::Blocked)),
            StateTab::Failed => Some(Kind::Status(Status::Failed)),
            StateTab::Done => Some(Kind::Status(Status::Done)),
            StateTab::Working => Some(Kind::Status(Status::Working)),
            StateTab::Asleep => Some(Kind::Sleeping),
            StateTab::All | StateTab::Saved => None,
        }
    }
}

/// The dots of the saved mark (a person put the agent aside): the TUI's.
pub const SAVED_DOTS: [(u8, u8); 7] = [(0, 0), (1, 0), (2, 0), (0, 1), (2, 1), (0, 2), (2, 2)];

/// Whether a line of the column is on `tab`'s list, by the daemon's state: wants is Needs you,
/// working is a turn going or starting, saved is a parked agent that neither waits on the
/// person nor failed (one that works is in working and in saved, as the TUI keeps it).
pub fn in_filter(entry: &Entry<'_>, tab: StateTab) -> bool {
    let kind = entry.kind();
    match tab {
        StateTab::All => true,
        StateTab::Wants => kind.needs_you(),
        StateTab::Failed => kind == Kind::Status(Status::Failed),
        StateTab::Done => kind == Kind::Status(Status::Done),
        StateTab::Working => {
            matches!(kind, Kind::Status(Status::Working | Status::Starting))
        }
        StateTab::Asleep => kind == Kind::Sleeping,
        StateTab::Saved => match entry {
            Entry::Live(row) => {
                row.parked && !matches!(kind, Kind::Status(Status::Blocked | Status::Failed))
            }
            Entry::Asleep(..) => false,
        },
    }
}

/// One space header and all its agents, as the column lists them.
pub struct Group<'a> {
    pub space: &'a WorkspaceRow,
    pub rows: Vec<Entry<'a>>,
}

impl Model {
    fn qass_spaces(&self) -> Vec<i64> {
        self.spaces
            .iter()
            .filter(|w| w.name == QASS_SPACE)
            .map(|w| w.id)
            .collect()
    }

    /// The owner's awake agents: every agent row outside qass's space (and the sleeping row
    /// an older daemon sends for a tab that held one).
    pub fn live(&self) -> impl Iterator<Item = &AgentRow> {
        let qass = self.qass_spaces();
        self.rows.iter().filter(move |r| {
            !qass.contains(&r.workspace)
                && (r.agent || (Kind::of(r) == Kind::Sleeping && r.program.is_some()))
        })
    }

    /// Each space's plain terminals (a shell or a command, no agent), qass's left out: what a
    /// heading counts as shells beside its agents. `agents` is [`Self::agents`]: a terminal it
    /// lists is an agent, a tab waking from sleep (its row says no agent yet) among them.
    pub fn shells(&self, agents: &[Entry<'_>]) -> HashMap<i64, usize> {
        let qass = self.qass_spaces();
        let listed: BTreeSet<u32> = agents.iter().map(|e| e.terminal()).collect();
        let mut out = HashMap::new();
        for r in self
            .rows
            .iter()
            .filter(|r| !qass.contains(&r.workspace) && !listed.contains(&r.terminal))
        {
            *out.entry(r.workspace).or_insert(0) += 1;
        }
        out
    }

    /// Every agent of the owner: the awake ones, then the sleeping tabs that held an agent,
    /// one per tab, as the spaces list them (`WorkspaceRow::sleeping`, as the TUI reads them).
    pub fn agents(&self) -> Vec<Entry<'_>> {
        let mut out: Vec<Entry<'_>> = self.live().map(Entry::Live).collect();
        let qass = self.qass_spaces();
        for space in self.spaces.iter().filter(|w| !qass.contains(&w.id)) {
            for tab in &space.sleeping {
                let lead = tab.lead.is_none_or(|lead| lead == tab.terminal);
                if tab.agent.is_some() && lead && !out.iter().any(|e| e.terminal() == tab.terminal)
                {
                    out.push(Entry::Asleep(tab, space.id));
                }
            }
        }
        // A tab between awake and asleep that neither list draws yet keeps its faint row.
        let now = qoop_tui::sidebar::now_unix();
        for b in self.between.values() {
            if b.until > now
                && !qass.contains(&b.space)
                && !out.iter().any(|e| e.terminal() == b.tab.terminal)
            {
                out.push(Entry::Asleep(&b.tab, b.space));
            }
        }
        out
    }

    /// When an entry was last active: its own time, or for a sleeping tab the time its awake
    /// row last said, so a sleep moves it nowhere.
    fn active(&self, entry: Entry<'_>) -> Option<i64> {
        active_at(entry).or_else(|| match entry {
            Entry::Asleep(tab, _) => self.stamps.get(&tab.terminal).copied(),
            Entry::Live(_) => None,
        })
    }

    /// The spaces, the one with the newest activity first, each with its agents newest first;
    /// a sleeping tab by the time its awake row last said; what has no time (a daemon restarted,
    /// an older daemon, a tab that slept before this window saw it) last, ties in the
    /// daemon's order. An empty space of This Mac is listed too (its `+` starts work there), but
    /// never qass's nor the session's empty default; another computer's empty spaces are not
    /// (they repeated once per computer, "default 0 agents, nano"; New agent still reaches them).
    pub fn groups(&self) -> Vec<Group<'_>> {
        let agents = self.agents();
        let mut groups: Vec<Group<'_>> = self
            .spaces
            .iter()
            .filter(|w| w.name != QASS_SPACE)
            .filter_map(|space| {
                let mut all: Vec<Entry<'_>> = agents
                    .iter()
                    .copied()
                    .filter(|e| e.workspace() == space.id)
                    .collect();
                newest_first(&mut all, |e| self.active(e));
                // Every computer's spaces show under its heading, empty ones too, but not another
                // computer's default space with no agents (every computer has one; the owner,
                // 2026-11-30, did not want it repeated per computer).
                let here = machine_of(space.id) == 0;
                let shown = match here {
                    true => !empty_default(space),
                    false => space.closable,
                };
                (!all.is_empty() || shown).then_some(Group { space, rows: all })
            })
            .collect();
        // A space is as new as its newest agent, which the sort put first.
        groups.sort_by_key(|g| std::cmp::Reverse(g.rows.first().and_then(|e| self.active(*e))));
        groups
    }

    /// Every agent in one list: Needs you, then Failed, then the other states by the daemon's
    /// rank, newest first inside each.
    pub fn priority(&self) -> Vec<Entry<'_>> {
        let mut all = self.agents();
        newest_first(&mut all, |e| self.active(e));
        all.sort_by_key(|e| e.kind().rank());
        all
    }

    pub fn space(&self, id: i64) -> Option<&WorkspaceRow> {
        self.spaces.iter().find(|w| w.id == id)
    }

    pub fn row(&self, terminal: u32) -> Option<&AgentRow> {
        self.rows.iter().find(|r| r.terminal == terminal)
    }

    fn space_name(&self, id: i64) -> String {
        self.space(id).map_or_else(String::new, |w| w.name.clone())
    }

    /// An agent as the Inbox and the hold bar name it: "acme-web/review-pr".
    pub fn agent_name(&self, row: &AgentRow) -> String {
        format!("{}/{}", self.space_name(row.workspace), title_of(row))
    }

    /// What a screen reader says for a row: "README Coupons section, claude, acme-web,
    /// Needs you, 4m".
    pub fn row_label(&self, entry: Entry<'_>, now: i64) -> String {
        self.row_label_aged(entry, entry.age(now))
    }

    /// [`Self::row_label`] ending in `age` as given: the column says it in words.
    pub fn row_label_aged(&self, entry: Entry<'_>, age: Option<String>) -> String {
        let mut parts = vec![entry.title()];
        if let Some(program) = entry.program() {
            parts.push(program.to_string());
        }
        parts.push(self.space_name(entry.workspace()));
        parts.push(entry.kind().word().to_string());
        parts.extend(age);
        parts.join(", ")
    }

    /// Whether a phone has any of these agents open now ("iPhone, seen now"). From the rows'
    /// `clients` only: nothing is said otherwise.
    pub fn phone_here(&self) -> bool {
        self.rows
            .iter()
            .any(|r| r.clients.iter().any(|c| c == "phone"))
    }

    /// This Mac's qass: the first agent in this machine's space named qass. The one that takes
    /// every hand, remote agents' too.
    pub fn qass_row(&self) -> Option<&AgentRow> {
        self.rows
            .iter()
            .find(|r| r.agent && self.in_qass_space(r.terminal))
    }

    /// Whether `terminal`'s row is in This Mac's qass space: qass's place, whether qass runs in
    /// it or not.
    pub fn in_qass_space(&self, terminal: TerminalStream) -> bool {
        self.row(terminal).is_some_and(|r| {
            machine_of(r.workspace) == 0 && self.qass_spaces().contains(&r.workspace)
        })
    }

    /// The card's answers for `row`'s `menu`: Hand to qass is never offered on a qass's own
    /// card, which would hand qass its own question.
    pub fn offers(&self, row: &AgentRow, menu: &AgentMenu) -> Vec<Offer> {
        let own = self.qass_spaces().contains(&row.workspace);
        offers(menu)
            .into_iter()
            .filter(|o| !(own && o.pick == Pick::Qass))
            .collect()
    }

    /// Whether machine `m` runs a qass of its own: an agent in its space named qass.
    pub fn runs_qass(&self, m: usize) -> bool {
        let spaces: Vec<i64> = self
            .qass_spaces()
            .into_iter()
            .filter(|id| machine_of(*id) == m)
            .collect();
        self.rows
            .iter()
            .any(|r| spaces.contains(&r.workspace) && r.agent)
    }

    /// qass's line in the column: not running, not watching, or "watching 6 agents" (the agents
    /// awake that qass does not leave alone).
    pub fn qass_line(&self) -> String {
        if self.qass_row().is_none() {
            return "not running".into();
        }
        if self.qass_watch == Some(false) {
            return "not watching".into();
        }
        let watched = self
            .live()
            .filter(|r| Kind::of(r) != Kind::Sleeping && !r.qass_skip)
            .count();
        format!("watching {}", count(watched, "agent"))
    }

    /// After a new agent list, card read or switch read at `now` (the window's clock): the
    /// shared hand rules' input (`qoop_tui::inbox_pane::update_hand`) is brought up to date.
    pub fn note_qass(&mut self, cards: &[AskInfo], now: i64) {
        qoop_tui::inbox_pane::update_hand(
            &mut self.hand,
            &self.spaces,
            &self.rows,
            cards,
            &self.no_hands,
            self.qass_watch,
            now,
        );
    }

    /// Why This Mac's qass takes nothing now: it is not running, or not watching. The part of
    /// the one rule an agent's question and a qass card's hand-off share.
    pub fn qass_off(&self) -> Option<String> {
        match self.qass_line().as_str() {
            "not running" => Some("qass is not running".into()),
            "not watching" => Some("qass is not watching".into()),
            _ => None,
        }
    }

    /// Why "Hand to qass" cannot be pressed for `row`, or `None` when it can. One rule
    /// for every place that offers it: This Mac's qass takes every machine's questions.
    pub fn qass_reason(&self, row: &AgentRow) -> Option<String> {
        if row.qass_skip {
            return Some("qass leaves this agent alone".into());
        }
        if let Some(why) = self.qass_off() {
            return Some(why);
        }
        let m = machine_of(row.workspace);
        (m != 0 && self.no_hands.contains(&m)).then(|| {
            let name = self
                .space(row.workspace)
                .map_or_else(|| "that machine".to_string(), machine_name);
            format!("qoop on {name} is too old to hand questions to qass")
        })
    }

    /// Whether `row`'s question waits on qass now, not on the owner. A hand to qass while it
    /// can take it; a hand from this Mac for another machine's agent only while This Mac's qass
    /// has run and watched since the window first saw that hand (a restart never heard of it),
    /// and no card of qass's is about that agent (then the card is what waits on the owner).
    pub fn with_qass(&self, row: &AgentRow) -> bool {
        qoop_tui::answers::handed(row, &self.hand)
    }

    /// What a handed row says where "Hand to qass" would be: "With qass", or with why
    /// nobody takes it now ("With qass, not running"). `None` when it is not handed, or its
    /// hand is no longer one qass holds.
    pub fn qass_words(&self, row: &AgentRow) -> Option<String> {
        if !row.with_qass {
            return None;
        }
        if self.with_qass(row) {
            return Some("With qass".into());
        }
        match self.qass_line().as_str() {
            line @ ("not running" | "not watching") => Some(format!("With qass, {line}")),
            _ => None,
        }
    }

    /// The finish a person looks at when `terminal` is on screen: its turn end, while its
    /// row says Done.
    pub fn finish(&self, terminal: u32) -> Option<(u32, &str)> {
        let row = self.row(terminal)?;
        (Kind::of(row) == Kind::Status(Status::Done))
            .then_some(())
            .and(row.stop.as_deref())
            .map(|stop| (terminal, stop))
    }

    /// The panes `terminal` is shown with: its tab's split tree as the daemon keeps it, or
    /// the terminal alone.
    /// qass's tab drops its board pane: the Board has its own page, so qass's page is qass's
    /// terminal alone (the board pane stays in the daemon's tree for the TUI).
    pub fn tree_of(&self, terminal: u32) -> Pane {
        let tree = self
            .splits
            .iter()
            .find(|tree| tree.leaves().contains(&terminal));
        match tree.and_then(|t| self.board_beside_qass(t)) {
            Some((board, qass)) if terminal != board => Pane::Leaf { terminal: qass },
            Some(_) => Pane::Leaf { terminal },
            None => tree.cloned().unwrap_or(Pane::Leaf { terminal }),
        }
    }

    /// The board pane and qass's terminal of qass's own tab (`qoop_tui::run`'s board_leaves).
    fn board_beside_qass(&self, tree: &Pane) -> Option<(u32, u32)> {
        let qass = self.qass_row()?.terminal;
        let leaves = tree.leaves();
        let board = leaves.iter().copied().find(|t| {
            *t != qass
                && self
                    .row(*t)
                    .is_some_and(|r| r.name.as_deref() == Some(qoop_runtime::idle::BOARD_PANE))
        })?;
        (leaves.len() == 2 && leaves.contains(&qass)).then_some((board, qass))
    }

    /// A space's tabs in the daemon's order: each of its terminals, the other panes of a split
    /// folded into its first; qass's tab is qass, never its board pane.
    pub fn tabs_of(&self, workspace: i64) -> Vec<&AgentRow> {
        let inner: BTreeSet<u32> = self
            .splits
            .iter()
            .flat_map(|tree| match self.board_beside_qass(tree) {
                Some((board, _)) => vec![board],
                None => tree.leaves().into_iter().skip(1).collect(),
            })
            .collect();
        self.rows
            .iter()
            .filter(|r| r.workspace == workspace && !inner.contains(&r.terminal))
            .collect()
    }
}

/// Whether a space is open in the column before the person folds or opens it: when something
/// in it waits on them (`waiting`) or it holds the agent on screen (`open`). Open, it lists
/// all its agents; folded, only its heading.
pub fn opens_by_default(group: &Group<'_>, waiting: &[u32], open: Option<u32>) -> bool {
    group
        .rows
        .iter()
        .any(|e| waiting.contains(&e.terminal()) || Some(e.terminal()) == open)
}

/// The task strip of the tab on screen, from the `Tasks` answer to `TaskRead { terminal }`: its
/// open task, the plan steps of the item it works on, and its events oldest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strip {
    pub task: Option<TaskInfo>,
    pub steps: Vec<StepInfo>,
    pub events: Vec<TaskEventInfo>,
}

/// One evidence line: what was checked and whether it read as a failing run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub at: i64,
    pub text: String,
    pub failed: bool,
}

impl Strip {
    pub fn of(
        tasks: Vec<TaskInfo>,
        mut events: Vec<TaskEventInfo>,
        item: Option<Box<ItemCardInfo>>,
    ) -> Strip {
        events.reverse();
        Strip {
            task: tasks.into_iter().next(),
            steps: item.map(|card| card.steps).unwrap_or_default(),
            events,
        }
    }

    pub fn done(&self) -> usize {
        self.steps.iter().filter(|s| s.done_at.is_some()).count()
    }

    /// The step being worked on: the first one not done.
    pub fn current(&self) -> Option<usize> {
        self.steps.iter().position(|s| s.done_at.is_none())
    }

    /// "Task #12", "2 of 4 done" (or the stage while there is no plan).
    pub fn heading(&self) -> Option<(String, String)> {
        let task = self.task.as_ref()?;
        let progress = if self.steps.is_empty() {
            task.stage.clone()
        } else {
            format!("{} of {} done", self.done(), self.steps.len())
        };
        Some((format!("Task #{}", task.id), progress))
    }

    /// The evidence as recorded, oldest first. A failing run then a passing one shows as both
    /// only when both were recorded: nothing is inferred from a single line.
    pub fn evidence(&self) -> Vec<Evidence> {
        self.events
            .iter()
            .filter(|e| e.kind == "evidence")
            .map(|e| Evidence {
                at: e.at,
                text: e.body.clone(),
                failed: failed_run(&e.body),
            })
            .collect()
    }
}

/// Whether a check's words say it failed: a count of failures above zero (`12 pass, 1 fail`),
/// or one of a few exact phrases (`build failed`). Nothing else is read as a verdict: `the
/// failing test`, `no failures` and `0 failed` say nothing failed.
pub fn failed_run(text: &str) -> bool {
    const PHRASES: [&str; 5] = [
        "build failed",
        "test failed",
        "tests failed",
        "check failed",
        "checks failed",
    ];
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let counted = words.windows(2).any(|pair| {
        pair[0].parse::<u64>().is_ok_and(|n| n > 0)
            && matches!(
                pair[1].as_str(),
                "fail" | "fails" | "failed" | "failing" | "failure" | "failures"
            )
    });
    counted || PHRASES.iter().any(|p| words.join(" ").contains(p))
}

/// The text of the cells from `a` to `b` (row, column, either order, both included) of a
/// screen's rows: whole rows between, each row's trailing blanks dropped, rows joined by a
/// newline. ponytail: a wide character's spacer cell is copied as the space it holds.
pub fn selected_text(lines: &[String], a: (usize, usize), b: (usize, usize)) -> String {
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    (from.0..=to.0)
        .filter_map(|row| {
            let line = lines.get(row)?;
            let start = if row == from.0 { from.1 } else { 0 };
            let end = if row == to.0 { to.1 + 1 } else { usize::MAX };
            let cut: String = line
                .chars()
                .skip(start)
                .take(end.saturating_sub(start))
                .collect();
            Some(cut.trim_end().to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub use qoop_tui::answers::{
    HOLD, Hold, Holds, Offer, Pick, Slot, branch_or_clock, clean_prompt, daemon_space, offers,
    refusal_words, takes_prompt, text_key, worktree_agents, worktree_line,
};

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// A local day, as days since 1970-01-01 on the wall clock of `zone`.
pub fn day_of(at: i64, zone: Zone) -> i64 {
    (zone.local)(at).secs().div_euclid(86_400)
}

/// "Fri 13" for a local day.
pub fn day_label(day: i64) -> String {
    let wall = Naive::from_secs(day * 86_400);
    format!("{} {}", DAYS[(day + 4).rem_euclid(7) as usize], wall.day)
}

/// "Fri 13 Nov" for a local day.
pub fn day_long(day: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let wall = Naive::from_secs(day * 86_400);
    format!(
        "{} {}",
        day_label(day),
        MONTHS[(wall.month as usize).saturating_sub(1) % 12]
    )
}

/// A count and its word: "1 run", "2 runs", "0 runs". Every counted word in the window is
/// one that takes an `s`.
pub fn count(n: usize, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// What a computer or a space holds: "7 agents, 2 shells", "2 agents", "2 shells", "no agents".
pub fn holds(agents: usize, shells: usize) -> String {
    match (agents, shells) {
        (0, 0) => "no agents".into(),
        (a, 0) => count(a, "agent"),
        (0, s) => count(s, "shell"),
        (a, s) => format!("{}, {}", count(a, "agent"), count(s, "shell")),
    }
}

/// "1 schedule, 1 on", "3 schedules, 2 on": the Schedules tab and the Schedules top bar.
pub fn schedules_line(schedules: &[ScheduleInfo]) -> String {
    let on = schedules.iter().filter(|s| !s.paused).count();
    format!("{}, {on} on", count(schedules.len(), "schedule"))
}

/// The slots the schedules will run at from `from` up to `until`, soonest first: each one's
/// `next_at`, then its cron slots after it, on the wall clock of `zone` (so a 02:00 cron stays
/// at 02:00 across a change of summer time). A watch or a one-off has only its `next_at`.
pub fn coming_slots(
    schedules: &[ScheduleInfo],
    from: i64,
    until: i64,
    zone: Zone,
) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for s in schedules.iter().filter(|s| !s.paused) {
        let Some(mut at) = s.next_at else { continue };
        let cron = s.cron.as_deref().and_then(|c| Cron::parse(c).ok());
        while at <= until && out.len() < 2000 {
            if at >= from {
                out.push((at, s.id));
            }
            match cron.as_ref().and_then(|c| next_slot(c, at, zone)) {
                Some(next) if next > at => at = next,
                _ => break,
            }
        }
    }
    out.sort_unstable();
    out
}

/// One day of the strip: its runs (how many, how many failed) or, for a coming day, how many
/// will run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripDay {
    pub day: i64,
    pub runs: usize,
    pub failed: usize,
    pub coming: usize,
}

/// The date strip: the last `past` days that had runs, today, and the next `ahead` days that
/// will have some. Only days with something on them, and today.
pub fn strip_days(
    runs: &[ScheduleRun],
    coming: &[(i64, i64)],
    today: i64,
    zone: Zone,
    (past, ahead): (usize, usize),
) -> Vec<StripDay> {
    let mut days: std::collections::BTreeMap<i64, StripDay> = std::collections::BTreeMap::new();
    let blank = |day| StripDay {
        day,
        runs: 0,
        failed: 0,
        coming: 0,
    };
    for run in runs {
        let d = days
            .entry(day_of(run.started_at, zone))
            .or_insert_with_key(|&k| blank(k));
        d.runs += 1;
        d.failed += usize::from(run_failed(run));
    }
    for &(at, _) in coming {
        let day = day_of(at, zone);
        if day >= today {
            days.entry(day).or_insert_with_key(|&k| blank(k)).coming += 1;
        }
    }
    days.entry(today).or_insert_with_key(|&k| blank(k));
    let before: Vec<StripDay> = days.range(..today).map(|(_, d)| *d).collect();
    let mut out: Vec<StripDay> = before[before.len().saturating_sub(past)..].to_vec();
    out.extend(days.range(today..).take(ahead + 1).map(|(_, d)| *d));
    out
}

/// Whether a run failed: it ended so, or it never started.
pub fn run_failed(run: &ScheduleRun) -> bool {
    run.outcome.as_deref() == Some("failed") || run.result.starts_with("failed")
}

/// How a run reads, never as a state word for what is not one: Done, "Failed: <why>", "tab
/// closed", "skipped: <why>", Working while it goes; with the kind for its mark when it has
/// one.
pub fn run_words(run: &ScheduleRun) -> (Option<Kind>, String) {
    if let Some(why) = run.result.strip_prefix("skipped") {
        let why = why.trim_start_matches(':').trim();
        return (
            None,
            format!("skipped: {why}").trim_end_matches(": ").to_string(),
        );
    }
    if let Some(why) = run.result.strip_prefix("failed") {
        let why = why.trim_start_matches(':').trim();
        return (
            Some(Kind::Status(Status::Failed)),
            format!("Failed: {why}").trim_end_matches(": ").to_string(),
        );
    }
    match run.outcome.as_deref() {
        Some("done") => (Some(Kind::Status(Status::Done)), "Done".into()),
        Some("failed") => (Some(Kind::Status(Status::Failed)), "Failed:".into()),
        Some("gone") => (None, "tab closed".into()),
        Some(other) => (None, other.to_string()),
        None if run.ended_at.is_none() => (Some(Kind::Status(Status::Working)), "Working".into()),
        None => (None, run.result.clone()),
    }
}

/// How long a run took: "41 min", "2 h 5 min", "30 s"; `None` while it goes.
pub fn took(run: &ScheduleRun) -> Option<String> {
    let secs = run.ended_at?.saturating_sub(run.started_at).max(0);
    Some(match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    })
}

/// How a setting is changed on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingKind {
    /// A switch: `true` or `false`.
    Switch,
    /// One of a few words, as a segmented control.
    Choice(&'static [&'static str]),
    /// One of many, stepped through by a button (the prefix, a sound).
    Cycle,
    /// Minutes, as a few steps; 0 is never.
    Minutes,
    /// Shown as the file says it; changed in the editor.
    Text,
    /// qass's voice: a filtered list of the catalog, the lines it sends, and their own words.
    Voice,
}

/// One line of the settings page: its key in `config.toml`, its name, what it does, how it
/// is changed, and its group.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: SettingKind,
    pub group: &'static str,
}

/// Every key of `qoop_tui::config::KEYS`, as the page shows it.
pub const SETTINGS: [Setting; 24] = [
    Setting {
        key: "prefix",
        label: "Prefix key",
        help: "The key before every qoop key, in the terminal and here",
        kind: SettingKind::Cycle,
        group: "Keys and look",
    },
    Setting {
        key: "theme",
        label: "Theme",
        help: "Auto follows the system",
        kind: SettingKind::Choice(&["auto", "dark", "light"]),
        group: "Keys and look",
    },
    Setting {
        key: "agent_view",
        label: "Default agent view",
        help: "How a new agent tab opens in the terminal interface",
        kind: SettingKind::Choice(&["chat", "terminal"]),
        group: "Keys and look",
    },
    Setting {
        key: "icons",
        label: "Icons",
        help: "qoop's own icon font in the terminal interface",
        kind: SettingKind::Choice(&["auto", "on", "off"]),
        group: "Keys and look",
    },
    Setting {
        key: "copy_on_select",
        label: "Copy on select",
        help: "A drag in the terminal interface copies when you let go",
        kind: SettingKind::Switch,
        group: "Keys and look",
    },
    Setting {
        key: "notify.desktop",
        label: "Desktop notes",
        help: "A note when an agent finishes, fails or needs you",
        kind: SettingKind::Switch,
        group: "Notifications",
    },
    Setting {
        key: "notify.sound",
        label: "Sound",
        help: "A sound with each note",
        kind: SettingKind::Switch,
        group: "Notifications",
    },
    Setting {
        key: "notify.done_sound",
        label: "Done sound",
        help: "Played when an agent finishes",
        kind: SettingKind::Cycle,
        group: "Notifications",
    },
    Setting {
        key: "notify.alert_sound",
        label: "Alert sound",
        help: "Played when an agent fails or needs you",
        kind: SettingKind::Cycle,
        group: "Notifications",
    },
    Setting {
        key: "notify.mute",
        label: "Mute",
        help: "Off, this computer only, or everywhere",
        kind: SettingKind::Choice(&["off", "here", "everywhere"]),
        group: "Notifications",
    },
    Setting {
        key: "notch.enabled",
        label: "Notch",
        help: "The agents in the MacBook notch",
        kind: SettingKind::Switch,
        group: "Notifications",
    },
    Setting {
        key: "sleep.idle_minutes",
        label: "Sleep idle tabs",
        help: "Minutes a tab idles before it sleeps; never leaves them awake",
        kind: SettingKind::Minutes,
        group: "Sleep",
    },
    Setting {
        key: "sleep.qass_idle_minutes",
        label: "Sleep qass",
        help: "Minutes qass idles before it sleeps",
        kind: SettingKind::Minutes,
        group: "Sleep",
    },
    Setting {
        key: "daemon.exit_when_asleep",
        label: "Leave when all sleep",
        help: "qoop's daemon ends once nothing is awake",
        kind: SettingKind::Switch,
        group: "Sleep",
    },
    Setting {
        key: "update.auto",
        label: "Update automatically",
        help: "This Mac and the computers it connects to, a few minutes after qoop starts and every six hours",
        kind: SettingKind::Switch,
        group: "Updates",
    },
    Setting {
        key: "qass.agent",
        label: "qass runs on",
        help: "The agent qass starts on",
        kind: SettingKind::Choice(&["claude", "codex", "gemini", "opencode"]),
        group: "qass",
    },
    Setting {
        key: "qass.persona",
        label: "qass speaks as",
        help: "The voice of what qass tells you: wording only, never its rules or facts. Claude qass \
               takes it at your next message; other agents at their next start",
        kind: SettingKind::Voice,
        group: "qass",
    },
    Setting {
        key: "qass.models.best",
        label: "Best model",
        help: "What qass's hardest work runs on",
        kind: SettingKind::Text,
        group: "qass",
    },
    Setting {
        key: "qass.models.mid",
        label: "Middle model",
        help: "What qass's usual work runs on",
        kind: SettingKind::Text,
        group: "qass",
    },
    Setting {
        key: "qass.models.low",
        label: "Small model",
        help: "What qass's simple work runs on",
        kind: SettingKind::Text,
        group: "qass",
    },
    Setting {
        key: "board.cards",
        label: "Board cards",
        help: "Full cards or quiet ones",
        kind: SettingKind::Choice(&["full", "quiet"]),
        group: "Board",
    },
    Setting {
        key: "board.view",
        label: "Board view",
        help: "A list or lanes",
        kind: SettingKind::Choice(&["list", "board"]),
        group: "Board",
    },
    Setting {
        key: "report.send",
        label: "Crash reports",
        help: "Ask first, always send, or never",
        kind: SettingKind::Choice(&["ask", "always", "never"]),
        group: "Privacy",
    },
    Setting {
        key: "telemetry",
        label: "Usage counts",
        help: "Daily counts of what is used, nothing typed or shown",
        kind: SettingKind::Switch,
        group: "Privacy",
    },
];

/// What `read` says for `key`, as `config::set` takes it. `telemetry` is not in a read: it is
/// off only when the file says `telemetry = false`.
pub fn setting_value(read: &qoop_tui::config::Read, text: &str, key: &str) -> String {
    use qoop_tui::config::Theme;
    use qoop_tui::icons::Setting as Icons;
    let c = &read.config;
    let on = |b: bool| if b { "true" } else { "false" }.to_string();
    match key {
        "prefix" => qoop_tui::keys::name_of(c.prefix),
        "theme" => match c.theme {
            Theme::Auto => "auto",
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
        .into(),
        "agent_view" => c.agent_view.name().into(),
        "icons" => match c.icons {
            Icons::Auto => "auto",
            Icons::On => "on",
            Icons::Off => "off",
        }
        .into(),
        "copy_on_select" => on(c.copy_on_select),
        "notify.desktop" => on(c.desktop),
        "notify.sound" => on(c.sound),
        "notify.done_sound" => c.done_sound.to_string(),
        "notify.alert_sound" => c.alert_sound.to_string(),
        "notify.mute" => c.mute.name().to_string(),
        "notch.enabled" => on(c.notch),
        "sleep.idle_minutes" => c.lifecycle.idle_minutes.to_string(),
        "sleep.qass_idle_minutes" => c
            .lifecycle
            .qass_idle_minutes
            .unwrap_or(c.lifecycle.idle_minutes)
            .to_string(),
        "daemon.exit_when_asleep" => on(c.lifecycle.exit_when_asleep),
        "update.auto" => on(read.update_auto),
        "qass.agent" => read.qass_agent.clone(),
        "qass.persona" => read.qass_persona.clone(),
        "qass.models.best" => read.qass_models[0].clone(),
        "qass.models.mid" => read.qass_models[1].clone(),
        "qass.models.low" => read.qass_models[2].clone(),
        "board.cards" => if c.quiet_cards { "quiet" } else { "full" }.into(),
        "board.view" => if c.board_list { "list" } else { "board" }.into(),
        "report.send" => read.report_send.clone(),
        "telemetry" => on(!text
            .lines()
            .any(|l| l.split('#').next().unwrap_or("").replace(' ', "") == "telemetry=false")),
        _ => String::new(),
    }
}

/// The line of `text` that sets `key` (its last part, inside its table), 1 based: where a
/// write landed, said back to the person.
pub fn line_of(text: &str, key: &str) -> Option<usize> {
    let (table, leaf) = match key.rsplit_once('.') {
        Some((table, leaf)) => (table, leaf),
        None => ("", key),
    };
    let mut here = String::new();
    for (n, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            here = name.trim().to_string();
            continue;
        }
        let Some((k, _)) = trimmed.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if (here == table && k == leaf) || (here.is_empty() && k == key) {
            return Some(n + 1);
        }
    }
    None
}

/// Whether a setting matches what the find field holds: its name, key or help.
pub fn setting_found(setting: &Setting, find: &str) -> bool {
    let find = find.trim().to_lowercase();
    find.is_empty()
        || [setting.label, setting.key, setting.help, setting.group]
            .iter()
            .any(|s| s.to_lowercase().contains(&find))
}

/// A pet as filled rects `(x, y, w, h, "#rrggbb")`: how a daemon sends it.
pub type PetRect = (u8, u8, u8, u8, String);

/// The line a person runs to install qoop.
pub const INSTALL_LINE: &str = "curl -fsSL https://qoop.si/install.sh | sh";

/// The `qoop` the app runs: on `PATH` (with Homebrew's folders), else where the one-line install
/// puts it. An app opened from the Finder gets a short `PATH` without `~/.local/bin`.
pub fn qoop_bin() -> Option<std::path::PathBuf> {
    qoop_runtime::changes::tool("qoop").or_else(|| {
        let home = std::env::var_os("HOME")?;
        let local = std::path::PathBuf::from(home).join(".local/bin/qoop");
        local.is_file().then_some(local)
    })
}

/// Why each machine not reached is not, as the mux sends it beside its spaces (the names stay
/// the spaces' own), kept by machine for a tooltip.
pub fn link_reasons(spaces: &[WorkspaceRow]) -> HashMap<usize, String> {
    spaces
        .iter()
        .filter(|w| machine_of(w.id) != 0)
        .filter_map(|w| Some((machine_of(w.id), w.link_reason.clone()?)))
        .collect()
}

/// The terminals whose menu is new since `before` (none then, or another seal): what was said
/// of their last answer belongs to the old question.
pub fn new_menus(before: &[AgentRow], now: &[AgentRow]) -> Vec<TerminalStream> {
    // A menu is new by its turn (`menu_seal`, which changes every time one comes up) as well as
    // its text: the same question asked again is a new one.
    let key = |r: &AgentRow| r.menu.as_ref().map(|m| (m.seal, r.menu_seal));
    now.iter()
        .filter(|r| {
            key(r).is_some()
                && before
                    .iter()
                    .find(|b| b.terminal == r.terminal)
                    .and_then(key)
                    != key(r)
        })
        .map(|r| r.terminal)
        .collect()
}

/// A machine silent this long keeps its rows, but as of when it last answered.
pub const STALE_AFTER: i64 = 15;

/// How each machine was last heard. `heard` is the last answer from the machine's own daemon
/// (the window asks each one that is up every [`PING_EVERY`]): a link that stays up while its
/// daemon says nothing goes stale by it. `down_since` is when the space lists first said every
/// link to it was down, which counts for a machine never heard on its own (a qoop from before
/// the window's ask). The mux pushes a list the moment a link drops.
#[derive(Clone, Debug, Default)]
pub struct Reach {
    pub down_since: std::collections::BTreeMap<usize, i64>,
    pub heard: std::collections::BTreeMap<usize, i64>,
    /// The machines whose link was up in the last list.
    up: BTreeSet<usize>,
    /// Every machine a list has named, and the ones down in the first list that named them
    /// and not up since: down already when the window opened.
    named: BTreeSet<usize>,
    never_up: BTreeSet<usize>,
}

/// How often the window asks each machine that is up for a word from its daemon.
pub const PING_EVERY: i64 = 5;

/// How a machine stands for the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineState {
    Live,
    /// Let go while nothing ran there.
    Parked,
    /// Not answering for less than [`STALE_AFTER`].
    Retrying,
    /// Not answering: its rows are as of `as_of`.
    Stale {
        as_of: i64,
    },
    /// Not answering, and never reached since the window opened: there is no time to give.
    NeverReached,
    /// Another machine while This Mac's daemon is down: it is reached through that daemon, so
    /// it waits on This Mac, not on its own link, and a retry of it can do nothing.
    Behind {
        as_of: i64,
    },
}

/// Whether a space of machine `m` says its link is up (a remote's; this Mac's say nothing).
fn link_up(spaces: &[WorkspaceRow], m: usize) -> bool {
    spaces
        .iter()
        .any(|w| machine_of(w.id) == m && w.link == Some(LinkState::Up))
}

/// Whether every space of machine `m` says its link is down (and it has one).
fn all_down(spaces: &[WorkspaceRow], m: usize) -> bool {
    let mut of = spaces.iter().filter(|w| machine_of(w.id) == m).peekable();
    of.peek().is_some() && of.all(|w| w.link == Some(LinkState::Down))
}

impl Reach {
    /// The space list came: a machine whose every link is down has not answered since the
    /// first list that said so; any other has. Returns the machines whose link just came up:
    /// the mux forgets a link's subscriptions when it drops, so what is on screen of them is
    /// asked for again.
    pub fn note(&mut self, spaces: &[WorkspaceRow], now: i64) -> Vec<usize> {
        let machines: BTreeSet<usize> = spaces.iter().map(|w| machine_of(w.id)).collect();
        self.down_since.retain(|m, _| machines.contains(m));
        self.heard.retain(|m, _| machines.contains(m));
        let up: BTreeSet<usize> = machines
            .iter()
            .copied()
            .filter(|m| link_up(spaces, *m))
            .collect();
        for &m in &machines {
            let down = all_down(spaces, m);
            if self.named.insert(m) && down {
                self.never_up.insert(m);
            }
            if down {
                self.down_since.entry(m).or_insert(now);
            } else {
                self.down_since.remove(&m);
            }
            if up.contains(&m) {
                self.never_up.remove(&m);
            }
        }
        // A link that just came up is the machine's daemon answering.
        let back: Vec<usize> = up.difference(&self.up).copied().collect();
        for m in &back {
            if let Some(heard) = self.heard.get_mut(m) {
                *heard = now;
            }
        }
        self.up = up;
        back
    }

    /// This Mac's daemon came back: a new mux, with no link up yet that it was asked about.
    pub fn forget_links(&mut self) {
        self.up.clear();
    }

    /// An answer from machine `m`'s own daemon came at `now`.
    pub fn hear(&mut self, m: usize, now: i64) {
        self.heard.insert(m, now);
    }

    /// How machine `m` stands at `now`. `lost` is when this Mac's daemon went away, if it has:
    /// then every machine is stale, the remotes too (the mux ended with it).
    pub fn state(
        &self,
        m: usize,
        spaces: &[WorkspaceRow],
        now: i64,
        lost: Option<i64>,
    ) -> MachineState {
        match self.state_as_of(m, spaces, now, lost) {
            MachineState::Stale { .. }
                if self.never_up.contains(&m) && !self.heard.contains_key(&m) =>
            {
                MachineState::NeverReached
            }
            state => state,
        }
    }

    fn state_as_of(
        &self,
        m: usize,
        spaces: &[WorkspaceRow],
        now: i64,
        lost: Option<i64>,
    ) -> MachineState {
        let since = self.down_since.get(&m).copied();
        let heard = self.heard.get(&m).copied();
        // The last word from it: its own answer, else when its link went down.
        let last = match (heard, since) {
            (Some(h), Some(s)) => Some(h.min(s)),
            (h, s) => h.or(s),
        };
        if let Some(lost) = lost {
            let as_of = last.map_or(lost, |l| l.min(lost));
            // Another machine is reached through This Mac's daemon: its own link may be fine.
            return match m {
                0 => MachineState::Stale { as_of },
                _ => MachineState::Behind { as_of },
            };
        }
        let parked = spaces
            .iter()
            .filter(|w| machine_of(w.id) == m)
            .all(|w| w.link == Some(LinkState::Parked));
        let quiet = last.filter(|l| now - l >= STALE_AFTER);
        match (since, quiet) {
            (Some(_), Some(as_of)) => MachineState::Stale { as_of },
            (Some(_), None) => MachineState::Retrying,
            (None, _) if parked && m != 0 => MachineState::Parked,
            // Up, and its daemon has said nothing for the whole time.
            (None, Some(as_of)) if link_up(spaces, m) => MachineState::Stale { as_of },
            (None, _) => MachineState::Live,
        }
    }
}

/// The machine a request goes to: by the terminal or the space it names (a `Via` by its
/// space); zero for this one and for a request that names neither.
pub fn request_machine(request: &qoop_runtime::control::ControlRequest) -> usize {
    let Ok(wire) = serde_json::to_value(request) else {
        return 0;
    };
    let terminal = wire
        .get("terminal")
        .and_then(serde_json::Value::as_u64)
        .and_then(|t| u32::try_from(t).ok());
    if let Some(terminal) = terminal {
        return qoop_tui::mux::machine_of_terminal(terminal);
    }
    wire.get("workspace")
        .and_then(serde_json::Value::as_i64)
        .map_or(0, machine_of)
}

/// A machine's state in the words its sidebar line and the banner both use.
pub fn reach_words(state: MachineState, zone: Zone) -> String {
    match state {
        MachineState::Live => "online".into(),
        MachineState::Parked => "parked".into(),
        MachineState::Retrying => "retrying".into(),
        MachineState::Stale { as_of } => format!("not reached, as of {}", clock(as_of, zone)),
        MachineState::NeverReached => "not reached since the window opened".into(),
        MachineState::Behind { as_of } => format!(
            "not reached while This Mac is down, as of {}",
            clock(as_of, zone)
        ),
    }
}

/// The line under a computer that is not reached: when it was last reached and why it is not,
/// as far as the window knows (`reason` is the mux's, "offline: " said by "not reached"
/// already): "since 15:16, ssh: connect to host atlas port 22: Operation timed out". `None`
/// while it is reached.
pub fn down_line(state: MachineState, reason: Option<&str>, zone: Zone) -> Option<String> {
    let since = match state {
        MachineState::Stale { as_of } => format!("since {}", clock(as_of, zone)),
        MachineState::NeverReached => "since the window opened".into(),
        // Reached through This Mac's daemon: its own link's reason is not why.
        MachineState::Behind { as_of } => {
            return Some(format!(
                "since {}, while This Mac is down",
                clock(as_of, zone)
            ));
        }
        _ => return None,
    };
    let why = reason
        .map(|r| r.strip_prefix("offline:").unwrap_or(r).trim())
        .filter(|r| !r.is_empty());
    Some(match why {
        Some(why) => format!("{since}, {why}"),
        None => since,
    })
}

/// Whether a machine in `state` is not reached: its rows are shown as of a time.
pub fn unreached(state: MachineState) -> bool {
    matches!(
        state,
        MachineState::Stale { .. } | MachineState::NeverReached | MachineState::Behind { .. }
    )
}

/// The banner over the page: every machine not reached, in its sidebar line's words. This
/// Mac's daemon down says how to start it again (the TUI's words).
pub fn reach_banner(machines: &[(String, MachineState)], zone: Zone) -> Option<String> {
    let stale: Vec<String> = machines
        .iter()
        .filter(|(_, s)| unreached(*s))
        .map(|(name, s)| match s {
            MachineState::Stale { .. } if name == "This Mac" => {
                format!(
                    "{name} {}; run qoop to start it again",
                    reach_words(*s, zone)
                )
            }
            _ => format!("{name} {}", reach_words(*s, zone)),
        })
        .collect();
    (!stale.is_empty()).then(|| stale.join("; "))
}

/// Why a row's answers cannot be pressed while its machine is not reached, by the cause:
/// this Mac's daemon stopped (`None`), or the link to another machine is down (its name).
pub fn stale_reason(remote: Option<&str>) -> String {
    match remote {
        None => "Answering opens again when the daemon is back".into(),
        Some(name) => format!("Answering opens again when {name} is reached"),
    }
}

/// Each machine with a space, This Mac first, as a person names it, with one space of it
/// (`None` for This Mac) to ask it through.
pub fn machines(spaces: &[WorkspaceRow]) -> Vec<(usize, String, Option<i64>)> {
    let mut out: Vec<(usize, String, Option<i64>)> = vec![(0, "This Mac".into(), None)];
    for w in spaces {
        let m = machine_of(w.id);
        if m != 0 && !out.iter().any(|(n, _, _)| *n == m) {
            out.push((m, machine_name(w), Some(w.id)));
        }
    }
    out
}

/// The session's own default space with nothing in it: the daemon keeps it and refuses to
/// close it (`closable` false), so it is never a place a person made. It is left out of the
/// lists and of New agent's first choice until a tab is in it.
pub fn empty_default(space: &WorkspaceRow) -> bool {
    !space.closable && space.terminals == 0 && space.sleeping.is_empty()
}

/// The space New agent opens on and what to say when it is not the one asked for: `current`
/// (the space of the page on screen) when it is one a person works in and its computer is
/// reached; else a space of This Mac, with the words that say why. With no `current`, `last`
/// (the space last worked in) while its computer is reached; else the first space of a reached
/// computer that has tabs in it, and the empty default only when nothing else is. `lost` says
/// whether a computer is not reached.
pub fn work_space(
    spaces: &[WorkspaceRow],
    current: Option<i64>,
    last: Option<i64>,
    lost: &dyn Fn(usize) -> bool,
) -> (Option<i64>, Option<String>) {
    let offered = || spaces.iter().filter(|w| w.name != QASS_SPACE);
    let reached = |w: &&WorkspaceRow| !lost(machine_of(w.id));
    let first_reached = || {
        offered()
            .find(|w| reached(w) && !empty_default(w))
            .or_else(|| offered().find(reached))
            .or_else(|| offered().next())
    };
    let find = |id: i64| offered().find(|w| w.id == id);
    // The last space is a default only: one that cannot be reached is passed over silently.
    let want = current
        .and_then(find)
        .or_else(|| last.and_then(find).filter(reached));
    match want {
        Some(w) if !lost(machine_of(w.id)) => (Some(w.id), None),
        Some(asked) => {
            let instead = offered()
                .find(|w| machine_of(w.id) == 0 && !empty_default(w))
                .or_else(first_reached);
            let said = instead.map(|w| {
                format!(
                    "{} is not reached; {} is picked instead.",
                    machine_name(asked),
                    machine_name(w)
                )
            });
            (instead.map(|w| w.id), said)
        }
        None => (first_reached().map(|w| w.id), None),
    }
}

/// A space chip's words: its own name, or `fallback` while there is no space.
pub fn short_space_or(space: Option<&WorkspaceRow>, fallback: &str) -> String {
    space.map_or_else(|| fallback.to_string(), short_space)
}

/// The agent that started in `space` since `before` (the terminals listed when Start was
/// pressed): an agent row there running `program` (the one picked) that was not listed then. The
/// newest when several came, so an agent another client or a schedule starts in that space is
/// not taken for it unless it runs the same program.
pub fn landed(rows: &[AgentRow], before: &BTreeSet<u32>, space: i64, program: &str) -> Option<u32> {
    rows.iter()
        .filter(|r| {
            r.agent
                && r.workspace == space
                && !before.contains(&r.terminal)
                && r.program.as_deref() == Some(program)
        })
        .map(|r| r.terminal)
        .max()
}

/// A space's own name, without its machine or the reason a link adds while down.
pub fn short_space(space: &WorkspaceRow) -> String {
    let name = space.name.rsplit(':').next().unwrap_or(&space.name);
    name.split(" (").next().unwrap_or(name).to_string()
}

/// A new agent list, before it replaces `model.rows`: the tabs between awake and asleep move
/// on (`qoop_tui::sidebar::between_on_index`), and each row's activity is remembered for the
/// moment it sleeps.
pub fn rows_came(model: &mut Model, agents: &[AgentRow]) {
    qoop_tui::sidebar::between_on_index(
        &mut model.between,
        &model.rows,
        &model.spaces,
        agents,
        qoop_tui::sidebar::now_unix(),
    );
    for row in agents {
        if let Some(at) = row.last_active_at_unix {
            model.stamps.insert(row.terminal, at);
        }
    }
}

/// A new space list, before it replaces `model.spaces`: a sleeping tab it no longer lists is
/// waking (`qoop_tui::sidebar::between_on_spaces`; this window closes no tab), and a tab that
/// is neither running nor asleep has no time left to keep.
pub fn spaces_came(model: &mut Model, workspaces: &[WorkspaceRow]) {
    qoop_tui::sidebar::between_on_spaces(
        &mut model.between,
        &model.spaces,
        &model.rows,
        workspaces,
        &BTreeSet::new(),
        qoop_tui::sidebar::now_unix(),
    );
    let rows = &model.rows;
    model.stamps.retain(|t, _| {
        rows.iter().any(|r| r.terminal == *t)
            || workspaces
                .iter()
                .any(|w| w.sleeping.iter().any(|s| s.terminal == *t))
    });
}

/// A machine not answering keeps the rows it last had: the mux drops a lost link's agents,
/// the window keeps them, as of then. The rows of `before` to add to `now`.
pub fn unreached_rows(
    before: &[AgentRow],
    now: &[AgentRow],
    spaces: &[WorkspaceRow],
) -> Vec<AgentRow> {
    let listed: BTreeSet<usize> = now.iter().map(|r| machine_of(r.workspace)).collect();
    before
        .iter()
        .filter(|r| {
            let m = machine_of(r.workspace);
            m != 0 && !listed.contains(&m) && all_down(spaces, m)
        })
        .cloned()
        .collect()
}

/// While a machine has not answered yet and has no rows: which spaces are in, and whose
/// rows are still to come. "acme-web and api are in; billing-api rows come when staging
/// answers".
pub fn loading_line(spaces: &[WorkspaceRow], rows: &[AgentRow]) -> Option<String> {
    let has_rows = |m: usize| rows.iter().any(|r| machine_of(r.workspace) == m);
    let waiting: Vec<String> = machines(spaces)
        .into_iter()
        .filter(|(m, _, _)| all_down(spaces, *m) && !has_rows(*m))
        .map(|(m, name, _)| {
            let names: Vec<String> = spaces
                .iter()
                .filter(|w| machine_of(w.id) == m)
                .map(short_space)
                .collect();
            format!("{} rows come when {name} answers", and_list(&names))
        })
        .collect();
    if waiting.is_empty() {
        return None;
    }
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    let ins: Vec<String> = rows
        .iter()
        .filter(|r| seen.insert(r.workspace))
        .filter_map(|r| spaces.iter().find(|w| w.id == r.workspace))
        .filter(|w| w.name != QASS_SPACE)
        .map(short_space)
        .collect();
    let rest = waiting.join("; ");
    Some(if ins.is_empty() {
        rest
    } else {
        format!(
            "{} {} in; {rest}",
            and_list(&ins),
            if ins.len() == 1 { "is" } else { "are" }
        )
    })
}

/// "a", "a and b", "a, b and c".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The question on `before` was answered by another client: its closed options stay on the
/// card, greyed, under this line. `None` when it was not, or the window answered it.
pub fn answered_elsewhere(before: &AgentRow, now: &AgentRow, zone: Zone) -> Option<String> {
    before.menu.as_ref()?;
    if now.menu.is_some() {
        return None;
    }
    let answered = now.answered.as_ref()?;
    let by = match answered.by.as_str() {
        "computer" => "Mac",
        "phone" => "iPhone",
        "attach" => "terminal",
        other => other,
    };
    Some(format!(
        "Answered on your {by}: {}, {}",
        answered.label,
        clock(answered.at, zone)
    ))
}

/// A unix time as "15:58" in `zone`.
pub fn clock(at: i64, zone: Zone) -> String {
    (zone.local)(at).clock()
}

/// A row's title: its conversation's (the daemon puts a name a person gave the conversation
/// first), else the tab's name, else its program. The title leads, as the TUI's row does
/// (`qoop_tui::sidebar::session_name`): a tab named after its program read "claude" over a
/// conversation called "Disk usage analysis".
pub fn title_of(row: &AgentRow) -> String {
    [
        row.agent_title.as_deref(),
        row.name.as_deref(),
        row.program.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|s| !s.is_empty())
    .unwrap_or("shell")
    .to_string()
}
/// How long the row has been as it is: "32s", "4m", "2h", "3d".
pub fn age_of(row: &AgentRow, now: i64) -> Option<String> {
    let since = row.slept_at_unix.or(row.last_active_at_unix)?;
    Some(short_span(now.saturating_sub(since).max(0)))
}

/// [`short_span`] as a screen reader says it: "32 seconds", "23 minutes", "1 hour", "3 days"
/// (a short "23m" reads as metres).
pub fn spoken_span(secs: i64) -> String {
    match secs {
        s if s < 60 => count(s as usize, "second"),
        s if s < 3600 => count((s / 60) as usize, "minute"),
        s if s < 86_400 => count((s / 3600) as usize, "hour"),
        s => count((s / 86_400) as usize, "day"),
    }
}

pub fn short_span(secs: i64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// A path with the home folder as `~`.
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => tilde_in(path, &home),
        _ => path.to_string(),
    }
}

/// `home` matched as whole path components: `/Users/usx` is not under `/Users/us`.
fn tilde_in(path: &str, home: &str) -> String {
    match std::path::Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.to_string(),
    }
}

/// Which machine a space is on: zero for this one (the mux's numbering).
pub fn machine_of(workspace: i64) -> usize {
    qoop_tui::mux::machine_of(workspace)
}

/// The machine a space is on, as a person names it.
pub fn machine_name(space: &WorkspaceRow) -> String {
    if machine_of(space.id) == 0 {
        return "This Mac".into();
    }
    space
        .name
        .split_once(':')
        .map_or_else(|| space.name.clone(), |(machine, _)| machine.to_string())
}

/// Which of the six space inks a space wears: the one picked for it, else its number's.
pub fn space_slot(space: &WorkspaceRow) -> usize {
    match space.ink {
        Some(ink) if ink < 6 => ink as usize,
        _ => (space.id & ((1 << 40) - 1)).rem_euclid(6) as usize,
    }
}

/// The fixed pet seed of each agent kind (`AgentRow::program`), dealt by
/// `qoop_runtime::avatar::Deal`. A program not listed has no pet.
pub const KIND_SEEDS: [(&str, u64); 9] = [
    ("claude", 10),
    ("codex", 15),
    ("opencode", 3),
    ("gemini", 6),
    ("antigravity", 1),
    ("pi", 2),
    ("grok", 4),
    ("crush", 5),
    ("kiro", 7),
];

pub fn kind_pet(program: Option<&str>) -> Option<qoop_runtime::avatar::Avatar> {
    let program = program?;
    let (_, seed) = KIND_SEEDS.iter().find(|(kind, _)| *kind == program)?;
    Some(qoop_runtime::avatar::Deal::new(*seed).pet())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A zone at UTC, so tests never depend on the machine's.
    pub fn utc() -> Zone {
        Zone {
            local: Naive::from_secs,
            unix: Naive::secs,
        }
    }

    pub fn row(
        terminal: u32,
        workspace: i64,
        status: &str,
        program: &str,
        title: &str,
    ) -> AgentRow {
        let mut row: AgentRow = serde_json::from_value(serde_json::json!({
            "terminal": terminal,
            "workspace": workspace,
            "program": program,
            "behind": null,
            "state": status,
            "generation": 1,
            "agent": true,
        }))
        .expect("row");
        row.status = Some(status.to_string());
        row.agent_title = Some(title.to_string());
        row
    }

    pub fn space(id: i64, name: &str) -> WorkspaceRow {
        serde_json::from_value(serde_json::json!({"id": id, "name": name, "terminals": 1}))
            .expect("space")
    }

    /// A space with sleeping tabs, as a current daemon lists it (through the mux, so a remote
    /// one's tabs carry the interface's numbers): `(terminal, lead, agent, session)`.
    pub fn sleepy_space(
        id: i64,
        name: &str,
        tabs: &[(u32, u32, Option<&str>, &str)],
    ) -> WorkspaceRow {
        let sleeping: Vec<serde_json::Value> = tabs
            .iter()
            .map(|(terminal, lead, agent, session)| {
                serde_json::json!({
                    "terminal": terminal, "lead": lead, "title": null, "agent": agent,
                    "session": session, "cwd": "/srv/work",
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "terminals": tabs.len() + 1, "sleeping": sleeping,
        }))
        .expect("space")
    }

    /// The design's data set: seven agents in three spaces on two machines. The remote's
    /// sleeping tab is listed under its space, as a current daemon sends it (its row is not in
    /// the agent list at all); beside it the second pane of the same tab and a sleeping shell,
    /// neither of which is an agent row.
    pub fn fixture() -> Model {
        let remote = 1i64 << 40 | 1;
        Model {
            rows: vec![
                row(1, 1, "working", "claude", "Bun test suite status"),
                row(2, 1, "blocked", "claude", "README Coupons section"),
                row(3, 1, "done", "claude", "Coupon.ts test suggestion"),
                row(4, 2, "done", "claude", "CHANGELOG.md summary"),
                row(5, 2, "working", "codex", "POST /orders route in routes.ts"),
                row(0x8100_0001, remote, "working", "codex", "Bun run test:soak"),
                row(9, 3, "working", "claude", "qass"),
            ],
            spaces: vec![
                space(1, "acme-web"),
                space(2, "api"),
                space(3, "qass"),
                sleepy_space(
                    remote,
                    "staging:billing-api",
                    &[
                        (
                            0x8100_0002,
                            0x8100_0002,
                            Some("claude"),
                            "Test suite status",
                        ),
                        (
                            0x8100_0003,
                            0x8100_0002,
                            Some("claude"),
                            "Test suite status",
                        ),
                        (0x8100_0004, 0x8100_0004, None, ""),
                    ],
                ),
            ],
            // Never the owner's own file: a test's hand for a remote agent names this.
            hand: qoop_tui::answers::HandInput {
                hand_id: Some("testmac".into()),
                ..Default::default()
            },
            ..Model::default()
        }
    }

    /// A space where everything sleeps has no awake row at all: it is still in the column, with
    /// its sleeping agent. And an older daemon's sleeping row still counts once.
    #[test]
    fn a_space_asleep_is_in_the_column_and_an_older_daemons_sleeper_counts_once() {
        let mut m = fixture();
        m.spaces
            .push(sleepy_space(7, "docs", &[(70, 70, Some("codex"), "")]));
        let sleeping = |m: &Model| {
            m.agents()
                .iter()
                .filter(|e| e.kind() == Kind::Sleeping)
                .count()
        };
        let groups = m.groups();
        let docs = groups
            .iter()
            .find(|g| g.space.name == "docs")
            .expect("the sleeping space is listed");
        assert_eq!(docs.rows.len(), 1);
        assert_eq!(docs.rows[0].title(), "codex", "no name: the agent");
        assert_eq!(sleeping(&m), 2);
        let mut old = row(70, 7, "unknown", "codex", "");
        old.state = "sleeping".into();
        old.agent = false;
        m.rows.push(old);
        assert_eq!(sleeping(&m), 2, "listed both ways, counted once");
    }

    #[test]
    fn the_column_groups_by_space_without_qass_and_with_each_sleeping_tab_once() {
        let m = fixture();
        let groups = m.groups();
        let names: Vec<&str> = groups.iter().map(|g| g.space.name.as_str()).collect();
        assert_eq!(
            names,
            ["acme-web", "api", "staging:billing-api"],
            "qass's space is left out"
        );
        assert_eq!(
            groups[0].rows.len(),
            3,
            "acme-web's three, in the daemon's order"
        );
        assert_eq!(
            groups[2].rows.len(),
            2,
            "the sleeping tab is listed, once per tab"
        );
        let asleep = groups[2]
            .rows
            .iter()
            .find(|e| e.kind() == Kind::Sleeping)
            .expect("the sleeper");
        assert_eq!(asleep.title(), "Test suite status");
    }

    /// The conversation's title leads, as on the TUI: a tab named after its program does not
    /// hide it. With no title the tab's name, then the program.
    #[test]
    fn a_title_leads_over_a_tab_named_after_its_program() {
        let mut r = row(4, 1, "blocked", "claude", "Disk usage analysis");
        r.name = Some("claude".into());
        assert_eq!(title_of(&r), "Disk usage analysis");
        r.agent_title = Some("  ".into());
        assert_eq!(title_of(&r), "claude");
        r.name = Some("p-r".into());
        assert_eq!(title_of(&r), "p-r");
        r.name = None;
        assert_eq!(title_of(&r), "claude");
    }

    #[test]
    fn the_hold_bar_names_the_agent_and_row_labels_say_the_state_words() {
        let m = fixture();
        assert_eq!(
            m.agent_name(m.row(2).expect("row")),
            format!("acme-web/{}", title_of(m.row(2).expect("row")))
        );
        // Another claude tab in the same space working: the name still tells them apart.
        assert_ne!(
            title_of(m.row(1).expect("row")),
            title_of(m.row(2).expect("row"))
        );
        let blocked = m.row(2).expect("row").clone();
        let mut b = blocked.clone();
        b.last_active_at_unix = Some(1000);
        assert_eq!(
            m.row_label(Entry::Live(&b), 1240),
            "README Coupons section, claude, acme-web, Needs you, 4m"
        );
    }

    /// A space opens by itself when something in it waits or it holds the agent on screen;
    /// a quiet one starts folded.
    #[test]
    fn a_space_opens_by_default_only_when_something_waits_or_is_on_screen() {
        let m = fixture();
        let groups = m.groups();
        let web = groups.iter().find(|g| g.space.id == 1).expect("acme-web");
        let api = groups.iter().find(|g| g.space.id == 2).expect("api");
        assert!(opens_by_default(web, &[2], None), "2 waits");
        assert!(!opens_by_default(api, &[2], None), "quiet");
        assert!(opens_by_default(api, &[], Some(5)), "the agent on screen");
    }

    /// Spaces by their newest agent, agents newest first inside each; what has no time sinks,
    /// and ties keep the daemon's order.
    #[test]
    fn groups_sort_spaces_and_agents_by_newest_activity() {
        let mut m = fixture();
        let at = |m: &mut Model, t: u32, when: i64| {
            m.rows
                .iter_mut()
                .filter(|r| r.terminal == t)
                .for_each(|r| r.last_active_at_unix = Some(when));
        };
        // api's 5 is the newest of all; in acme-web 3 is newer than 1, and 2 has no time.
        at(&mut m, 5, 900);
        at(&mut m, 3, 500);
        at(&mut m, 1, 100);
        let groups = m.groups();
        let names: Vec<&str> = groups.iter().map(|g| g.space.name.as_str()).collect();
        assert_eq!(names, ["api", "acme-web", "staging:billing-api"]);
        let web: Vec<u32> = groups[1].rows.iter().map(|e| e.terminal()).collect();
        assert_eq!(web, [3, 1, 2], "newest first, the one with no time last");
        let api: Vec<u32> = groups[0].rows.iter().map(|e| e.terminal()).collect();
        assert_eq!(api, [5, 4]);
        // No times at all: the daemon's order, spaces and agents.
        let plain = fixture();
        let names: Vec<&str> = plain
            .groups()
            .iter()
            .map(|g| g.space.name.as_str())
            .collect();
        assert_eq!(names, ["acme-web", "api", "staging:billing-api"]);
    }

    /// A tab that sleeps keeps its place in its space by the time its awake row last said, and
    /// one waking stays listed in it while a wrapper starts its agent (it reads as no agent then),
    /// through the same lists the window gets.
    #[test]
    fn a_tab_keeps_its_place_while_it_sleeps_and_stays_listed_while_it_wakes() {
        let mut m = fixture();
        let mut rows = m.rows.clone();
        for (t, when) in [(1, 300), (2, 200), (3, 100)] {
            if let Some(r) = rows.iter_mut().find(|r| r.terminal == t) {
                r.last_active_at_unix = Some(when);
            }
        }
        rows_came(&mut m, &rows);
        m.rows = rows.clone();
        let web = |m: &Model| -> Vec<u32> {
            m.groups()
                .iter()
                .find(|g| g.space.name == "acme-web")
                .map(|g| g.rows.iter().map(|e| e.terminal()).collect())
                .unwrap_or_default()
        };
        assert_eq!(web(&m), [1, 2, 3]);

        // 2 sleeps: the space list names it asleep, the agent list drops it.
        let mut spaces = m.spaces.clone();
        spaces[0].sleeping =
            sleepy_space(1, "acme-web", &[(2, 2, Some("claude"), "readme")]).sleeping;
        spaces_came(&mut m, &spaces);
        m.spaces = spaces.clone();
        let without: Vec<AgentRow> = rows.iter().filter(|r| r.terminal != 2).cloned().collect();
        rows_came(&mut m, &without);
        m.rows = without;
        assert_eq!(web(&m), [1, 2, 3], "asleep where it was, not last");

        // 2 wakes: it runs with no agent yet, and the space list no longer names it.
        let mut starting = rows.clone();
        if let Some(r) = starting.iter_mut().find(|r| r.terminal == 2) {
            r.agent = false;
            r.state = "unknown".into();
            r.last_active_at_unix = None;
        }
        rows_came(&mut m, &starting);
        m.rows = starting;
        let mut awake = spaces.clone();
        awake[0].sleeping.clear();
        spaces_came(&mut m, &awake);
        m.spaces = awake;
        assert_eq!(web(&m), [1, 2, 3], "waking, still listed in its place");

        // Its agent is back.
        rows_came(&mut m, &rows);
        m.rows = rows;
        assert_eq!(web(&m), [1, 2, 3]);
        assert!(m.between.is_empty(), "let go once its agent is back");
    }

    /// Priority is one list: Needs you, then Failed, then the rest by rank, newest first in
    /// each.
    #[test]
    fn priority_puts_needs_you_then_failed_then_newest() {
        let mut m = fixture();
        for r in &mut m.rows {
            match r.terminal {
                4 => {
                    r.status = Some("failed".into());
                    r.state = "failed".into();
                }
                1 => r.last_active_at_unix = Some(100),
                5 => r.last_active_at_unix = Some(900),
                _ => {}
            }
        }
        let order: Vec<u32> = m.priority().iter().map(|e| e.terminal()).collect();
        assert_eq!(order[..2], [2, 4], "Needs you, then Failed: {order:?}");
        let working: Vec<u32> = order
            .iter()
            .copied()
            .filter(|t| [1, 5, 0x8100_0001].contains(t))
            .collect();
        assert_eq!(
            working,
            [5, 1, 0x8100_0001],
            "newest first among the working"
        );
        assert!(!order.contains(&9), "qass is not listed");
    }

    /// An empty space is listed, folded by the column, but never qass's own space nor the
    /// session's empty default.
    #[test]
    fn an_empty_space_is_listed_but_not_qass_or_the_empty_default() {
        let mut m = fixture();
        m.spaces.push(space(8, "ideas"));
        let mut default: WorkspaceRow = serde_json::from_value(
            serde_json::json!({"id": 7, "name": "default", "terminals": 0, "closable": false}),
        )
        .expect("space");
        default.sleeping.clear();
        m.spaces.push(default);
        m.spaces.push(space(9, QASS_SPACE));
        let ids: Vec<i64> = m.groups().iter().map(|g| g.space.id).collect();
        assert!(ids.contains(&8), "{ids:?}");
        assert!(!ids.contains(&7) && !ids.contains(&9) && !ids.contains(&3));
        let ideas = m
            .groups()
            .into_iter()
            .find(|g| g.space.id == 8)
            .expect("ideas");
        assert!(ideas.rows.is_empty());
    }

    /// The filter counts by the daemon's state, and saved by `parked`: a parked agent that
    /// works is in working and in saved; a parked one that waits is only in wants.
    #[test]
    fn the_filter_counts_by_kind_and_saved_by_parked() {
        let mut m = fixture();
        for r in &mut m.rows {
            if r.terminal == 1 || r.terminal == 2 {
                r.parked = true;
            }
        }
        let count =
            |m: &Model, tab: StateTab| m.agents().iter().filter(|e| in_filter(e, tab)).count();
        assert_eq!(count(&m, StateTab::All), m.agents().len());
        assert_eq!(count(&m, StateTab::Wants), 1, "2 waits");
        assert_eq!(count(&m, StateTab::Done), 2, "3 and 4");
        assert_eq!(count(&m, StateTab::Working), 3, "1, 5 and the remote one");
        assert_eq!(
            count(&m, StateTab::Saved),
            1,
            "1 works and is saved; 2 waits, so not"
        );
        assert_eq!(count(&m, StateTab::Asleep), 1, "the remote's sleeping tab");
        assert_eq!(count(&m, StateTab::Failed), 0);
        let one = m
            .agents()
            .into_iter()
            .find(|e| e.terminal() == 1)
            .expect("1");
        assert!(in_filter(&one, StateTab::Working) && in_filter(&one, StateTab::Saved));
    }

    /// The state word table: never "blocked" anywhere a person reads.
    #[test]
    fn no_visible_word_says_blocked() {
        let mut kinds: Vec<Kind> = status::ALL.into_iter().map(Kind::Status).collect();
        kinds.push(Kind::Sleeping);
        let mut words: Vec<String> = kinds.iter().map(|k| k.word().to_string()).collect();
        let m = fixture();
        words.push(m.qass_line());
        for entry in m.agents() {
            words.push(m.row_label(entry, 2000));
        }
        for word in words {
            assert!(!word.to_lowercase().contains("blocked"), "{word}");
            assert!(!word.to_lowercase().contains("asleep"), "{word}");
        }
    }

    #[test]
    fn marks_are_the_phone_pictures() {
        assert_eq!(mark_dots(Kind::Status(Status::Blocked), None).len(), 8);
        assert_eq!(mark_dots(Kind::Status(Status::Done), None).len(), 9);
        assert_eq!(mark_dots(Kind::Status(Status::Failed), None).len(), 5);
        assert_eq!(mark_dots(Kind::Sleeping, None), [(0, 1), (1, 1), (2, 1)]);
        assert_eq!(
            mark_dots(Kind::Status(Status::Working), None).len(),
            3,
            "still breath"
        );
        assert_eq!(mark_dots(Kind::Status(Status::Working), Some(4)).len(), 5);
    }

    #[test]
    fn qass_pill_says_running_watching_and_the_count() {
        let mut m = fixture();
        assert_eq!(m.qass_line(), "watching 6 agents");
        m.rows[0].qass_skip = true;
        assert_eq!(m.qass_line(), "watching 5 agents");
        m.qass_watch = Some(false);
        assert_eq!(m.qass_line(), "not watching");
        // The one rule a qass card's hand-off shares with an agent's question.
        assert_eq!(m.qass_off().as_deref(), Some("qass is not watching"));
        m.rows.retain(|r| r.workspace != 3);
        assert_eq!(m.qass_line(), "not running");
    }

    #[test]
    fn each_agent_kind_has_its_own_pet() {
        let pets: Vec<_> = KIND_SEEDS
            .iter()
            .map(|(kind, _)| kind_pet(Some(kind)).expect("pet"))
            .collect();
        for (i, a) in pets.iter().enumerate() {
            assert!(a.valid());
            for b in &pets[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(kind_pet(Some("vim")), None);
        assert_eq!(kind_pet(Some("claude")), kind_pet(Some("claude")), "fixed");
    }

    fn schedule(name: &str, cron: Option<&str>, next_at: Option<i64>) -> ScheduleInfo {
        serde_json::from_value(serde_json::json!({
            "id": 1, "name": name, "cron": cron, "agent": "claude", "cwd": "/tmp",
            "space": "acme-web", "prompt": "go", "paused": false, "created_at": 0,
            "next_at": next_at, "when": "every 2h",
        }))
        .expect("schedule")
    }

    #[test]
    fn tilde_takes_home_only_as_whole_folders() {
        assert_eq!(tilde_in("/Users/us/code/a", "/Users/us"), "~/code/a");
        assert_eq!(tilde_in("/Users/us", "/Users/us"), "~");
        assert_eq!(tilde_in("/Users/us/", "/Users/us/"), "~");
        assert_eq!(tilde_in("/Users/usx/a", "/Users/us"), "/Users/usx/a");
        assert_eq!(tilde_in("/srv/a", "/Users/us"), "/srv/a");
    }

    #[test]
    fn the_schedules_line_says_one_schedule() {
        let mut paused = schedule("deps-weekly", Some("0 9 * * 1"), None);
        paused.paused = true;
        let nightly = schedule("nightly", Some("0 2 * * *"), None);
        assert_eq!(schedules_line(&[]), "0 schedules, 0 on");
        assert_eq!(
            schedules_line(std::slice::from_ref(&nightly)),
            "1 schedule, 1 on"
        );
        assert_eq!(schedules_line(&[nightly, paused]), "2 schedules, 1 on");
        // A closed answer names its cause: the daemon here, the link to a remote.
        assert_eq!(
            stale_reason(None),
            "Answering opens again when the daemon is back"
        );
        assert_eq!(
            stale_reason(Some("staging")),
            "Answering opens again when staging is reached"
        );
        // The day card's "1 run", never "1 runs".
        let runs: Vec<String> = [0, 1, 2].map(|n| count(n, "run")).to_vec();
        assert_eq!(runs, ["0 runs", "1 run", "2 runs"]);
    }

    pub fn split(first: u32, second: u32) -> Pane {
        Pane::Split {
            dir: qoop_runtime::control::SplitDir::V,
            permille: 600,
            questions: 0,
            first: Box::new(Pane::Leaf { terminal: first }),
            second: Box::new(Pane::Leaf { terminal: second }),
        }
    }

    /// A split tab lays out its panes and is one tab on the strip; a tab of its own is a leaf.
    #[test]
    fn a_split_is_one_tab_with_its_panes() {
        let mut m = fixture();
        m.splits = vec![split(1, 3)];
        assert_eq!(m.tree_of(3), split(1, 3));
        assert_eq!(m.tree_of(2), Pane::Leaf { terminal: 2 });
        let tabs: Vec<u32> = m.tabs_of(1).iter().map(|r| r.terminal).collect();
        assert_eq!(tabs, [1, 2]);
    }

    /// qass's tab is qass alone: its board pane (the Board has its own page) is neither drawn
    /// nor a tab, whichever pane is asked for.
    #[test]
    fn qass_tab_is_qass_without_its_board_pane() {
        let mut m = fixture();
        let mut board = row(10, 3, "idle", "qoop", "board");
        board.agent = false;
        board.name = Some(qoop_runtime::idle::BOARD_PANE.into());
        m.rows.push(board);
        m.splits = vec![split(10, 9)];
        assert_eq!(m.tree_of(9), Pane::Leaf { terminal: 9 });
        let tabs: Vec<u32> = m.tabs_of(3).iter().map(|r| r.terminal).collect();
        assert_eq!(tabs, [9]);
        // Another split stays whole.
        m.splits.push(split(1, 3));
        assert_eq!(m.tree_of(3), split(1, 3));
    }

    fn event(at: i64, kind: &str, body: &str) -> TaskEventInfo {
        TaskEventInfo {
            id: at,
            at,
            kind: kind.into(),
            body: body.into(),
        }
    }

    /// The strip from a `Tasks` answer: the steps of the task's item with the current one, the
    /// evidence oldest first with the failing run marked, and none without a task.
    #[test]
    fn the_task_strip_reads_steps_and_evidence() {
        let task: TaskInfo = serde_json::from_value(serde_json::json!({
            "id": 12, "terminal": 1, "goal": "Fix the suite", "stage": "implementing",
            "opened_at": 0, "updated_at": 0,
        }))
        .expect("task");
        let step = |n: i64, done_at: Option<i64>| StepInfo {
            n,
            text: format!("step {n}"),
            done_at,
        };
        let card: ItemCardInfo = serde_json::from_value(serde_json::json!({
            "id": 3, "key": "I3", "workspace": 1, "title": "t", "state": "open",
            "steps_done": 2, "steps_total": 4, "updated_at": 0, "description": "",
            "steps": [], "activity": [],
        }))
        .unwrap_or_else(|e| panic!("card: {e}"));
        let card = ItemCardInfo {
            steps: vec![
                step(1, Some(10)),
                step(2, Some(20)),
                step(3, None),
                step(4, None),
            ],
            ..card
        };
        let strip = Strip::of(
            vec![task],
            vec![
                event(
                    30,
                    "evidence",
                    "bun test src/coupon.test.ts: 2 pass, 0 fail",
                ),
                event(20, "stage", "implementing"),
                event(10, "evidence", "bun test: 12 pass, 1 fail"),
            ],
            Some(Box::new(card)),
        );
        assert_eq!(
            strip.heading(),
            Some(("Task #12".into(), "2 of 4 done".into()))
        );
        assert_eq!(strip.current(), Some(2));
        let evidence: Vec<(i64, bool)> =
            strip.evidence().iter().map(|e| (e.at, e.failed)).collect();
        assert_eq!(evidence, [(10, true), (30, false)]);
        assert_eq!(Strip::of(Vec::new(), Vec::new(), None).heading(), None);
    }

    #[test]
    fn a_selection_copies_its_cells() {
        let lines: Vec<String> = ["$ ls   ", "a.txt  b.txt", "c.txt"]
            .map(String::from)
            .to_vec();
        assert_eq!(selected_text(&lines, (1, 7), (1, 11)), "b.txt");
        assert_eq!(
            selected_text(&lines, (2, 2), (0, 2)),
            "ls\na.txt  b.txt\nc.t"
        );
    }

    #[test]
    fn a_failing_run_is_told_by_its_count() {
        assert!(failed_run("bun test: 12 pass, 1 fail"));
        assert!(failed_run("cargo build failed"));
        assert!(!failed_run("cargo test: 40 passed; 0 failed"));
        assert!(!failed_run("bun test: 15 pass, 0 fail, 35 expect() calls"));
        assert!(!failed_run("Fixed the failing coupon test: 2 pass, 0 fail"));
        assert!(!failed_run("all green, no failures"));
        assert!(failed_run("cargo test: 3 failed; 40 passed"));
    }

    /// Claude Code's edit question: Yes, an "always" option, No and tell it, and its field.
    pub fn edit_menu(seal: u64) -> qoop_runtime::control::AgentMenu {
        serde_json::from_value(serde_json::json!({
            "question": "Do you want to make this edit to README.md?",
            "seal": seal,
            "options": [
                {"key": "1", "label": "Yes"},
                {"key": "2", "label": "Yes, allow all edits during this session (shift+tab)"},
                {"key": "3", "label": "Yes, and always allow access to src/ from this project"},
                {"key": "4", "label": "No, and tell Claude what to do differently (esc)", "tell": true},
            ],
        }))
        .expect("menu")
    }

    /// Summer time from 2026-03-29 01:00 UTC: a Central European zone, one hour ahead, then two.
    const SUMMER: i64 = 1_774_746_000;

    fn cet_local(at: i64) -> Naive {
        Naive::from_secs(at + if at >= SUMMER { 7200 } else { 3600 })
    }

    fn cet_unix(wall: Naive) -> i64 {
        let s = wall.secs();
        if s - 7200 >= SUMMER {
            s - 7200
        } else {
            s - 3600
        }
    }

    fn cet() -> Zone {
        Zone {
            local: cet_local,
            unix: cet_unix,
        }
    }

    pub fn schedule_info(id: i64, name: &str, cron: &str, next_at: i64) -> ScheduleInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "cron": cron, "agent": "claude", "cwd": "/srv/acme-web",
            "prompt": "go", "paused": false, "created_at": 0, "when": "every day 09:00",
            "next_at": next_at,
        }))
        .expect("schedule")
    }

    fn run(
        id: i64,
        schedule: i64,
        started_at: i64,
        result: &str,
        outcome: Option<&str>,
    ) -> ScheduleRun {
        serde_json::from_value(serde_json::json!({
            "id": id, "schedule": schedule, "slot": started_at, "started_at": started_at,
            "terminal": 11, "result": result, "ended_at": outcome.map(|_| started_at + 41 * 60),
            "outcome": outcome,
        }))
        .expect("run")
    }

    /// The coming slots of a 09:00 cron stay at 09:00 on the wall clock across the change to
    /// summer time, so the night it changes is an hour shorter.
    #[test]
    fn coming_slots_keep_the_wall_clock_across_summer_time() {
        let from = 1_774_648_800;
        let s = schedule_info(1, "nightly", "0 9 * * *", 1_774_684_800);
        let slots = coming_slots(&[s], from, from + 3 * 86_400, cet());
        let walls: Vec<String> = slots.iter().map(|(at, _)| cet_local(*at).clock()).collect();
        assert_eq!(walls, ["09:00", "09:00", "09:00"]);
        assert_eq!(slots[1].0 - slots[0].0, 86_400 - 3600, "the short night");
        assert_eq!(slots[2].0 - slots[1].0, 86_400);
    }

    /// The strip: days with runs, today, and the coming days; a failure counted; each run in
    /// words that are never a state word for what is not one.
    #[test]
    fn the_strip_and_the_runs_read_as_the_page_says() {
        let zone = utc();
        let day: i64 = 86_400;
        let today = 20_000;
        let runs = [
            run(1, 1, (today - 3) * day + 7200, "started", Some("done")),
            run(2, 1, (today - 1) * day + 7200, "started", Some("failed")),
            run(
                3,
                2,
                (today - 1) * day + 9000,
                "skipped: the tab was busy",
                None,
            ),
            run(4, 2, today * day + 3600, "started", None),
        ];
        let coming = [((today + 2) * day + 7200, 1)];
        let strip = strip_days(&runs, &coming, today, zone, (7, 3));
        let seen: Vec<(i64, usize, usize, usize)> = strip
            .iter()
            .map(|d| (d.day - today, d.runs, d.failed, d.coming))
            .collect();
        assert_eq!(
            seen,
            [(-3, 1, 0, 0), (-1, 2, 1, 0), (0, 1, 0, 0), (2, 0, 0, 1)]
        );
        let words: Vec<String> = runs.iter().map(|r| run_words(r).1).collect();
        assert_eq!(
            words,
            ["Done", "Failed:", "skipped: the tab was busy", "Working"]
        );
        let mut gone = run(5, 1, today * day, "started", Some("gone"));
        assert_eq!(run_words(&gone).1, "tab closed");
        gone.result = "failed: bun install could not reach the registry".into();
        assert_eq!(
            run_words(&gone).1,
            "Failed: bun install could not reach the registry"
        );
        assert_eq!(took(&runs[0]).as_deref(), Some("41 min"));
        assert_eq!(took(&runs[3]), None);
        assert_eq!(
            day_label(today),
            format!(
                "{} {}",
                DAYS[(today + 4).rem_euclid(7) as usize],
                Naive::from_secs(today * day).day
            )
        );
    }

    /// The page covers every key the config knows, in its order.
    #[test]
    fn the_page_lists_every_setting() {
        let keys: Vec<&str> = SETTINGS.iter().map(|s| s.key).collect();
        assert_eq!(keys, qoop_tui::config::KEYS);
    }

    /// A value reads as `config::set` takes it, from the file or its default; a write is found
    /// on its line; find matches the name, key or help.
    #[test]
    fn a_setting_reads_its_value_and_its_line() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("config.toml");
        let text = "# mine\nprefix = \"ctrl-b\"\n\n[notify]\nsound = true\n# keep\n\n[sleep]\nidle_minutes = 30\ntelemetry = false\n";
        std::fs::write(&path, text).expect("file");
        let read = qoop_tui::config::read_from(&path);
        let blank = qoop_tui::config::read_from(&dir.path().join("none.toml"));
        let value = |key| setting_value(&read, text, key);
        let default = |key| setting_value(&blank, "", key);
        assert_eq!(value("prefix"), "ctrl-b");
        assert_eq!(value("notify.sound"), "true");
        assert_eq!(default("notify.sound"), "false");
        assert_eq!(value("sleep.idle_minutes"), "30");
        assert_eq!(value("theme"), default("theme"));
        assert_eq!(default("telemetry"), "true");
        assert_eq!(line_of(text, "notify.sound"), Some(5));
        assert_eq!(line_of(text, "prefix"), Some(2));
        assert_eq!(line_of(text, "notify.desktop"), None);
        let sound = SETTINGS
            .iter()
            .find(|s| s.key == "notify.sound")
            .expect("sound");
        assert!(setting_found(sound, "SOUND"));
        assert!(setting_found(sound, ""));
        assert!(!setting_found(sound, "prefix"));
    }

    /// A remote silent 15 s goes stale as of when it went quiet; back, it is live again.
    /// This Mac's daemon gone makes every machine stale. The sidebar line and the banner say it
    /// in the same words.
    #[test]
    fn a_silent_machine_goes_stale_after_fifteen_seconds() {
        let zone = utc();
        let mut m = fixture();
        let remote = 1usize;
        let mut reach = Reach::default();
        reach.note(&m.spaces, 1_000);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_000, None),
            MachineState::Live
        );
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Down);
            }
        }
        reach.note(&m.spaces, 1_005);
        reach.note(&m.spaces, 1_009);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_010, None),
            MachineState::Retrying
        );
        let stale = reach.state(remote, &m.spaces, 1_005 + STALE_AFTER, None);
        assert_eq!(stale, MachineState::Stale { as_of: 1_005 });
        assert_eq!(
            reach.state(0, &m.spaces, 1_020, None),
            MachineState::Live,
            "this Mac"
        );
        let words = reach_words(stale, zone);
        assert_eq!(words, format!("not reached, as of {}", clock(1_005, zone)));
        let banner = reach_banner(
            &[
                ("This Mac".into(), MachineState::Live),
                ("staging".into(), stale),
            ],
            zone,
        );
        assert_eq!(banner, Some(format!("staging {words}")));
        // Its rows stay while it is down.
        let rows = m.rows.clone();
        let local: Vec<AgentRow> = rows
            .iter()
            .filter(|r| machine_of(r.workspace) == 0)
            .cloned()
            .collect();
        let kept = unreached_rows(&rows, &local, &m.spaces);
        assert!(!kept.is_empty());
        assert!(kept.iter().all(|r| machine_of(r.workspace) == remote));
        // Back: live again, and its own rows are what counts.
        for w in &mut m.spaces {
            w.link = Some(LinkState::Up);
        }
        reach.note(&m.spaces, 1_030);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_031, None),
            MachineState::Live
        );
        assert!(unreached_rows(&rows, &local, &m.spaces).is_empty());
        // This Mac's daemon gone: every machine stale, as of then; another one because it is
        // reached through This Mac, which the words and the banner say, with how to start it.
        let behind = reach.state(remote, &m.spaces, 1_040, Some(1_035));
        assert_eq!(behind, MachineState::Behind { as_of: 1_035 });
        let here = reach.state(0, &m.spaces, 1_040, Some(1_035));
        assert_eq!(here, MachineState::Stale { as_of: 1_035 });
        let zone = utc();
        let at = clock(1_035, zone);
        assert_eq!(
            reach_banner(
                &[("This Mac".into(), here), ("staging".into(), behind)],
                zone
            ),
            Some(format!(
                "This Mac not reached, as of {at}; run qoop to start it again; \
                 staging not reached while This Mac is down, as of {at}"
            ))
        );
    }

    /// A link that stays up while its daemon says nothing: stale 15 s after the last answer
    /// from that daemon, as of then; an answer brings it back. A parked machine is not asked
    /// and never goes stale this way.
    #[test]
    fn an_up_link_with_a_silent_daemon_goes_stale() {
        let zone = utc();
        let mut m = fixture();
        let remote = 1usize;
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Up);
            }
        }
        let mut reach = Reach::default();
        reach.note(&m.spaces, 1_000);
        assert_eq!(
            reach.state(remote, &m.spaces, 5_000, None),
            MachineState::Live,
            "never heard"
        );
        reach.hear(remote, 1_002);
        reach.note(&m.spaces, 1_010);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_016, None),
            MachineState::Live
        );
        let stale = reach.state(remote, &m.spaces, 1_017, None);
        assert_eq!(stale, MachineState::Stale { as_of: 1_002 });
        assert_eq!(
            reach_banner(&[("staging".into(), stale)], zone),
            Some(format!("staging not reached, as of {}", clock(1_002, zone)))
        );
        reach.hear(remote, 1_020);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_021, None),
            MachineState::Live
        );
        // The link drops 10 s after its last answer: stale 5 s later, as of that answer.
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Down);
            }
        }
        reach.note(&m.spaces, 1_030);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_034, None),
            MachineState::Retrying
        );
        assert_eq!(
            reach.state(remote, &m.spaces, 1_035, None),
            MachineState::Stale { as_of: 1_020 }
        );
        // Back up: heard again as it comes up.
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Up);
            }
        }
        reach.note(&m.spaces, 1_100);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_101, None),
            MachineState::Live
        );
        // Parked: let go, never asked, never stale.
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Parked);
            }
        }
        reach.note(&m.spaces, 1_200);
        assert_eq!(
            reach.state(remote, &m.spaces, 9_000, None),
            MachineState::Parked
        );
    }

    /// A down link's reason is kept by machine; an up one has none.
    #[test]
    fn a_down_links_reason_is_kept_by_machine() {
        let mut spaces = fixture().spaces;
        for w in &mut spaces {
            if machine_of(w.id) == 1 {
                w.link = Some(LinkState::Down);
                w.link_reason = Some(
                    "offline: ssh: connect to host staging port 22: Network is unreachable".into(),
                );
            }
        }
        let why = link_reasons(&spaces);
        assert_eq!(
            why.get(&1).map(String::as_str),
            Some("offline: ssh: connect to host staging port 22: Network is unreachable")
        );
        assert!(link_reasons(&fixture().spaces).is_empty());
    }

    /// A question after the one answered is a new menu; the same menu read again is not.
    #[test]
    fn a_new_menu_is_one_with_another_seal() {
        let mut before = fixture().rows;
        before[1].menu = Some(edit_menu(7));
        let mut now = before.clone();
        assert!(new_menus(&before, &now).is_empty(), "the same menu");
        now[1].menu = Some(edit_menu(8));
        assert_eq!(new_menus(&before, &now), vec![now[1].terminal]);
        // The same words asked again are a new menu: only its turn differs.
        now[1].menu = before[1].menu.clone();
        before[1].menu_seal = Some(1);
        now[1].menu_seal = Some(1);
        assert!(new_menus(&before, &now).is_empty(), "the same turn");
        now[1].menu_seal = Some(2);
        assert_eq!(
            new_menus(&before, &now),
            vec![now[1].terminal],
            "another turn"
        );
        now[1].menu = None;
        assert!(new_menus(&before, &now).is_empty(), "no menu now");
    }

    /// A request is another machine's by the terminal or the space it names.
    #[test]
    fn a_request_goes_to_the_machine_it_names() {
        use qoop_runtime::control::ControlRequest;
        let remote = 1i64 << 40 | 1;
        let via = ControlRequest::Via {
            id: "v".into(),
            workspace: remote,
            request: Box::new(ControlRequest::Pet { id: "p".into() }),
        };
        assert_eq!(request_machine(&via), 1);
        let read = ControlRequest::Scrollback {
            id: "s".into(),
            terminal: 0x8100_0001,
            up: 0,
            rows: 10,
        };
        assert_eq!(request_machine(&read), 1);
        let here = ControlRequest::ListAgents { id: "a".into() };
        assert_eq!(request_machine(&here), 0);
    }

    /// A machine already down when the window opened has no time to give: "not reached since
    /// the window opened" until it is reached once.
    #[test]
    fn a_machine_down_from_the_start_has_no_as_of() {
        let zone = utc();
        let mut m = fixture();
        let remote = 1usize;
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Down);
            }
        }
        let mut reach = Reach::default();
        reach.note(&m.spaces, 1_000);
        let state = reach.state(remote, &m.spaces, 1_000 + STALE_AFTER, None);
        assert_eq!(state, MachineState::NeverReached);
        assert_eq!(
            reach_words(state, zone),
            "not reached since the window opened"
        );
        assert_eq!(
            reach_banner(&[("staging".into(), state)], zone),
            Some("staging not reached since the window opened".into())
        );
        // Reached once, then lost: a real time again.
        for w in &mut m.spaces {
            w.link = Some(LinkState::Up);
        }
        reach.note(&m.spaces, 1_100);
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Down);
            }
        }
        reach.note(&m.spaces, 1_200);
        assert_eq!(
            reach.state(remote, &m.spaces, 1_200 + STALE_AFTER, None),
            MachineState::Stale { as_of: 1_200 }
        );
    }

    /// A machine not heard from yet: the spaces in are named, and whose rows come when.
    #[test]
    fn loading_names_what_is_in_and_what_comes() {
        let mut m = fixture();
        let remote = 1usize;
        assert_eq!(loading_line(&m.spaces, &m.rows), None);
        for w in &mut m.spaces {
            if machine_of(w.id) == remote {
                w.link = Some(LinkState::Down);
                w.name = format!("{} (connecting)", w.name);
            }
        }
        let local: Vec<AgentRow> = m
            .rows
            .iter()
            .filter(|r| machine_of(r.workspace) == 0)
            .cloned()
            .collect();
        let line = loading_line(&m.spaces, &local).expect("a line");
        let machine = m
            .spaces
            .iter()
            .find(|w| machine_of(w.id) == remote)
            .map(machine_name)
            .unwrap_or_default();
        assert!(
            line.ends_with(&format!("rows come when {machine} answers")),
            "{line}"
        );
        assert!(!line.contains("connecting"), "{line}");
        assert_eq!(
            and_list(&["a".into(), "b".into(), "c".into()]),
            "a, b and c"
        );
    }

    /// A menu that closed with an answer from the phone keeps its card, with who answered.
    #[test]
    fn a_question_answered_on_the_phone_says_so() {
        let zone = utc();
        let m = fixture();
        let mut before = m.rows[1].clone();
        before.menu = Some(edit_menu(7));
        let mut now = before.clone();
        now.menu = None;
        assert_eq!(
            answered_elsewhere(&before, &now, zone),
            None,
            "not answered"
        );
        now.answered = Some(qoop_runtime::control::Answered {
            label: "Yes".into(),
            by: "phone".into(),
            at: 1_000,
        });
        assert_eq!(
            answered_elsewhere(&before, &now, zone),
            Some(format!(
                "Answered on your iPhone: Yes, {}",
                clock(1_000, zone)
            ))
        );
    }

    /// A space as the daemon lists the session's own default when nothing is in it.
    fn empty_default_space(id: i64) -> WorkspaceRow {
        serde_json::from_value(serde_json::json!({"id": id, "name": "default", "terminals": 0}))
            .expect("space")
    }

    /// New agent's space: the page on screen, else the space last worked in, else the first
    /// space with tabs; the session's empty default only when nothing else is there.
    #[test]
    fn new_agent_skips_the_empty_default_space() {
        let reached = |_: usize| false; // `lost`: every computer is reached
        let mut spaces = vec![empty_default_space(1), space(2, "shop"), space(3, "api")];
        assert!(empty_default(&spaces[0]) && !empty_default(&spaces[1]));
        // Nothing on screen, nothing worked in: the first space that has tabs.
        assert_eq!(work_space(&spaces, None, None, &reached).0, Some(2));
        // Worked in api last.
        assert_eq!(work_space(&spaces, None, Some(3), &reached).0, Some(3));
        // The page on screen wins over the space last worked in.
        assert_eq!(work_space(&spaces, Some(2), Some(3), &reached).0, Some(2));
        // A last space whose computer is not reached is passed over without a word.
        let remote = (1i64 << 40) | 1;
        spaces.push(space(remote, "staging:billing"));
        let (picked, said) = work_space(&spaces, None, Some(remote), &|m| m == 1);
        assert_eq!((picked, said), (Some(2), None));
        // Only the default: it is the answer, and it is shown again once a tab is in it.
        spaces.truncate(1);
        assert_eq!(work_space(&spaces, None, None, &reached).0, Some(1));
        spaces[0].terminals = 1;
        assert!(!empty_default(&spaces[0]));
        // A space a person made, empty, is not the daemon's default.
        let made: WorkspaceRow = serde_json::from_value(
            serde_json::json!({"id": 4, "name": "made", "terminals": 0, "closable": true}),
        )
        .expect("space");
        assert!(!empty_default(&made));
    }
}
