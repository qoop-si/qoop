//! Painting a frame, as a pure function of what the daemon said.
//!
//! No terminal library. What has to be produced is a byte string of positioned writes, and
//! the alternative was a dependency whose own idea of a frame would then have to be
//! reconciled with the one the daemon already sends. Everything here is text in, text out,
//! so a test can read a frame instead of looking at one.

use qoop_runtime::control::{AgentRow, FocusEvent, WorkspaceRow};
use qoop_runtime::daemon::{ColourWire, SnapshotWire, SpanWire, attrs};

use crate::palette::{Filter, Palette};
use crate::{layout, sidebar, tabs, theme, width};

/// One visible terminal and where it sits in the pane, in pane-local cells.
///
/// Empty in every test that draws a single pane: an empty list means the legacy
/// path, exactly one terminal filling the pane.
pub struct Tile<'a> {
    pub terminal: u32,
    pub rect: layout::Rect,
    pub snapshot: Option<&'a SnapshotWire>,
    pub focused: bool,
}

/// What the screen shows: the tab bar across the top, the spaces and agents down the left,
/// one terminal filling the rest, and a line saying what the keys do.
pub struct Frame<'a> {
    /// Every terminal the daemon reports, across every space. The panel on the left is a
    /// list across spaces on purpose, so it takes the whole thing.
    pub rows: &'a [AgentRow],
    pub spaces: &'a [WorkspaceRow],
    /// The space whose tabs are on the bar. `None` before the daemon has answered.
    pub space: Option<i64>,
    /// Split panes hidden from the top tab bar, each with the tab it sits in. Sub-terminals
    /// inside their tab, still listed in the sidebar when an agent runs in them.
    pub panes: std::collections::BTreeMap<u32, u32>,
    pub focused: u32,
    /// The focused terminal's last snapshot. `None` before the first one arrives, which is
    /// a real state: a terminal that has produced nothing yet has nothing to draw.
    pub snapshot: Option<&'a SnapshotWire>,
    pub cols: u16,
    pub lines: u16,
    /// The space whose rule is asking whether it should close, or `None` while no rule is.
    pub armed: Option<i64>,
    /// The space whose drawer of controls is out, and how many places of it.
    pub drawer: Option<(i64, usize)>,
    /// Shown instead of the key list, when there is something to say.
    pub message: Option<&'a str>,
    /// Something worth saying while nothing else is happening, said until the person does
    /// anything. Under everything urgent, and never in place of it.
    pub hint: Option<&'a str>,
    /// How the column orders its agents: the tree of spaces, or flat by urgency.
    pub view: sidebar::View,
    /// The done rows this client has already looked at.
    pub seen: &'a sidebar::Seen,
    /// Rows that finished while the keyboard was away.
    pub unseen: &'a sidebar::Unseen,
    /// The animation step the working spinner is on.
    ///
    /// Advanced by the run loop while an agent is working, held while none is: a still
    /// panel is a panel with nothing to say, and a ticking one is a repainting one.
    pub tick: u64,
    /// How wide the open left column paints this frame.
    ///
    /// Read once per frame like the clock: every width below derives from
    /// this, so one paint never disagrees with itself.
    pub sidebar_width: usize,
    /// Paint-time unix seconds, read once per frame by the run loop.
    ///
    /// What idle tiers and recency order are computed from: one paint never
    /// disagrees with itself, and hit testing re-reads the clock for the
    /// same reason.
    pub now_unix: i64,
    /// The open search palette, drawn over the terminal when present.
    pub palette: Option<&'a Palette>,
    /// The open naming box, drawn over everything when a person is being asked what to
    /// call the thing they just asked for.
    pub prompt: Option<&'a crate::run::Prompt>,
    /// The open menu: which of its rows is selected, and which list it is showing.
    pub menu: Option<(usize, &'a crate::run::MenuKind)>,
    /// Whether the left column is folded away to a strip.
    pub collapsed: bool,
    /// A read only overlay opened from the menu.
    pub reading: Option<crate::run::Reading>,
    /// What the mouse has selected in the pane, so it can be shown as selected.
    pub selection: Option<crate::selection::Selection>,
    /// How many of the pane's rows come from behind the screen.
    pub scroll: usize,
    /// The row the top of the pane is pinned to, when it is not at the bottom.
    pub anchor: u64,
    /// How far back from the newest row that pin is.
    ///
    /// Passed in rather than worked out here, because it is a distance to the newest row
    /// the terminal has written and the painter knows only what this client has fetched:
    /// computing it from that stopped counting the moment the terminal printed again.
    pub rows_back: u64,
    /// The rows behind the screen this client has been given.
    pub behind: &'a crate::run::Behind,
    /// A picture the focused terminal emitted that the outer terminal cannot draw,
    /// as one dim line. `None` when there is no picture or the picture is on screen
    /// as itself. Painted as an overlay, never as grid, so the snapshot contract
    /// (plain rows) holds for every gate and the whole corpus.
    pub image_notice: Option<&'a str>,
    /// A small confirmation box over the pane ("copied ..."), kept on a clock so a
    /// render arriving mid-stream cannot wipe it before anybody reads it. `None`
    /// while nothing was copied lately. Painted as an overlay, never as grid.
    pub toast: Option<&'a str>,
    /// The visible terminals and their rectangles, in pane-local cells. Empty
    /// means one terminal filling the pane, drawn from `snapshot` exactly as
    /// before, so a single pane paints pixel for pixel what it always has.
    pub tiles: Vec<Tile<'a>>,
    /// What this client alone decided about how things look, beside the daemon's rows.
    pub chrome: Chrome<'a>,
}

/// Client-local display state, borrowed into each frame like the daemon's rows.
///
/// Kept together so a frame gains one field when the client learns one more thing to
/// remember, rather than one more field at every place a frame is built.
#[derive(Clone, Debug)]
pub struct Chrome<'a> {
    /// The daemon would not serve the focused terminal's chat, so the key row does not offer it.
    pub chat_refused: bool,
    /// The spaces folded away under their rule.
    pub shut: &'a sidebar::Shut,
    /// The awake spaces whose sleeping agents are listed rather than folded to one row.
    pub doze_open: &'a sidebar::Shut,
    /// The tabs between awake and asleep, drawn in their place until the lists agree.
    pub between: &'a sidebar::Betweens,
    /// Where the keyboard's attention is, for the key row.
    pub keys: KeyContext,
    /// What each local agent costs, sampled while `QOOP_USAGE=1`.
    pub usage: &'a sidebar::Usage,
    /// What the daemon found wrong with the machine (disk or memory running out), while it is.
    /// The notice row leads with it.
    pub pressure: Option<&'a qoop_runtime::control::Pressure>,
    /// An agent's last answer is open over the pane, and the key row says how to read it.
    pub answer: bool,
    /// The sleeping tab the keyboard rests on while the space on screen is asleep, zero
    /// otherwise. The column raises it the way it raises the focused terminal.
    pub dim: u32,
    /// What is typed into the keys overlay's search, while one runs.
    pub keys_query: Option<&'a str>,
    /// The page of a keys overlay too tall for the window, turned by `j` and `k`.
    pub keys_page: usize,
    /// A pane of the tab on screen is zoomed: the notice row says so.
    pub zoomed: bool,
    /// The busy terminal a close is waiting on its capital `Y` for, asked in a box.
    pub closing: Option<u32>,
    /// A mode on the notice row: its name and its keys, empty when the mode has something
    /// else to say (copy mode's search), which `message` then carries.
    pub mode: Option<(&'static str, &'static [(&'static str, &'static str)])>,
    /// The first column row the wheel moved the list to, `None` while it follows the keys.
    pub list_scroll: Option<usize>,
    /// The inbox at the top of the column, as this client left it.
    pub inbox: sidebar::Inbox,
    /// A row held by the mouse and moving, drawn while it is carried.
    pub drag: Option<&'a DragPaint>,
    /// The keyboard's hold on the column: its filter and the row it stands on.
    pub nav: Option<&'a sidebar::Nav>,
    /// The pane is qass's screen: a header over qass's terminal in a box, or over qass's
    /// split tab (the board above qass). Set only while one of those has the keyboard, by the
    /// one place that knows (`State::qass_header`).
    pub qass: Option<crate::qass_screen::Ui>,
    /// The question inbox, as this client keeps it, while qass's screen is up.
    pub asks: Option<&'a crate::asks::Pane>,
    /// The schedules ("on the clock"), as this client keeps them, while qass's screen is up.
    pub clock: Option<&'a crate::schedules::Pane>,
    /// Where the questions are drawn on qass's split tab: cut from the board beside it, or
    /// over the board's tile. The tree knows where the board is, so the client says.
    pub questions: Option<crate::qass_screen::Side>,
    /// qass's rail while a pane is folded: the tabs, one per folded pane.
    pub rail: Option<RailPaint>,
    /// qass's right column, on a tab wide enough for it: its head over the open column, or its
    /// strip at the right edge.
    pub column: Option<crate::qass_screen::Column>,
    /// Where qass's split tab draws the schedules while they are its tab on show: over the right
    /// column, or stacked over the open pane's tile. The tree knows where, so the client says.
    pub schedules: Option<crate::qass_screen::Clock>,
    /// The handle on the divider of qass's split tab, in ember.
    pub handle: Option<crate::qass_screen::Handle>,
    /// qass's split tab: whose titles fold their pane, and the pane folded.
    pub fold: Option<FoldPaint>,
    /// A plugin's agent view, the agents it shows in its order (`sidebar::Column::order`).
    pub agent_order: Option<&'a crate::plugins::AgentView>,
    /// The questions rails of the tab on screen, one at the right of each agent pane's tile
    /// (`crate::tabq`); at most one of them unfolded.
    pub tab_rails: Vec<crate::tabq::Paint<'a>>,
    /// The question cards as this client last read them, for the column's counts.
    pub cards: &'a [qoop_runtime::control::AskInfo],
}

/// qass's rail, in pane cells: its tabs start at (`x`, `y`) and are `w` wide, one row per pane in
/// screen order; the rail runs `rows` rows down from `y`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailPaint {
    pub x: usize,
    pub y: usize,
    pub rows: usize,
    pub w: usize,
    pub panes: [Option<crate::rail::Pane>; 4],
}

impl RailPaint {
    /// The folded panes in screen order.
    pub fn tabs(&self) -> Vec<crate::rail::Pane> {
        self.panes.iter().flatten().copied().collect()
    }
}

/// qass's tab with the board, for its titles and the rail: the two panes a click on the title
/// folds, the one folded to its strip, and whether qass's top edge carries its folder (the
/// tab bar's path, which the header took the place of).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldPaint {
    pub board: u32,
    pub qass: u32,
    pub folded: Option<u32>,
    pub path: bool,
    /// The titles wear the caret that folds their pane: not with the right column, where
    /// neither pane folds by its title.
    pub caret: bool,
}

/// A pane's name on its top edge, the one its row in the column shows: on qass's tab with the
/// board, behind the caret that folds it (the one a space's fold wears in the column). The
/// click reads the same words.
pub(crate) fn pane_title(agent: &AgentRow, caret: bool) -> String {
    let name = crate::sidebar::session_name(agent);
    if caret {
        format!("\u{25be} {name}")
    } else {
        name
    }
}

/// The cells a pane's close mark takes on its top edge, counted back from the pane's right
/// side: a space, the mark, a space, and the line cell before the corner, so the target is
/// four cells wide where a terminal row cannot be taller. The mirror of the name on the left.
const CLOSE_CELLS: usize = 4;

/// The close mark: the glyph the tab bar's close wears.
const CLOSE_MARK: char = '\u{00d7}';

/// Where the close mark of a pane sits on its top edge: the first of its cells and one past
/// the last, in the pane area's columns. `None` for a pane too narrow to hold it and a name.
pub(crate) fn close_span(r: layout::Rect) -> Option<(usize, usize)> {
    (r.cols >= CLOSE_CELLS + 4).then(|| (r.x + r.cols - CLOSE_CELLS, r.x + r.cols))
}

/// How many cells a pane's name may take on its top edge, with the close mark's cells kept
/// free when the pane wears one. `None` when none are left.
pub(crate) fn name_cells(cols: usize, marked: bool) -> Option<usize> {
    let kept = if marked { CLOSE_CELLS + 3 } else { 4 };
    cols.checked_sub(kept).filter(|cells| *cells >= 1)
}

/// What a carried row looks like while the button is held: the rows it leaves dimmed, a
/// chip with its mark and name riding beside the pointer, the rule where it would land in
/// the column, and over a pane the rectangle it would take.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPaint {
    /// The terminals whose rows dim: the carried tab and the panes riding with it.
    pub carried: Vec<u32>,
    /// The carried space, whose rule dims with its rows.
    pub space: Option<i64>,
    /// The chip: the still mark and its role, then the name.
    pub chip: (String, theme::Role, String),
    /// The pointer, one based screen row and column.
    pub pointer: (u16, u16),
    /// The landing rule: the column row it opens before, and the space whose colour it wears.
    pub rule: Option<(usize, i64)>,
    /// Over a pane, the cells the dropped tab would take: one based screen row and column of
    /// the top left corner, then rows and columns.
    pub outline: Option<(usize, usize, usize, usize)>,
}

/// Nothing folded and nothing sampled, for a frame built without a client behind it.
static NO_SHUT: sidebar::Shut = sidebar::Shut::new();
static NO_USAGE: sidebar::Usage = sidebar::Usage::new();
static NO_BETWEEN: sidebar::Betweens = sidebar::Betweens::new();

impl Default for Chrome<'_> {
    fn default() -> Self {
        Chrome {
            chat_refused: false,
            shut: &NO_SHUT,
            doze_open: &NO_SHUT,
            between: &NO_BETWEEN,
            keys: KeyContext::default(),
            usage: &NO_USAGE,
            pressure: None,
            answer: false,
            dim: 0,
            keys_query: None,
            keys_page: 0,
            zoomed: false,
            closing: None,
            mode: None,
            list_scroll: None,
            inbox: sidebar::Inbox::default(),
            drag: None,
            nav: None,
            qass: None,
            asks: None,
            clock: None,
            questions: None,
            rail: None,
            column: None,
            schedules: None,
            handle: None,
            fold: None,
            agent_order: None,
            tab_rails: Vec::new(),
            cards: &[],
        }
    }
}

impl Frame<'_> {
    /// A close waiting on its answer, when its box fits. Otherwise the question stays on
    /// the notice row, or the keys would be taken with nothing on screen saying why.
    fn confirm(&self) -> Option<u32> {
        self.chrome.closing.filter(|t| confirm_fits(self, *t))
    }

    /// Whether a box is open over the screen, which fades everything behind it.
    fn spotlight(&self) -> bool {
        self.prompt.is_some()
            || self.palette.is_some()
            || self.menu.is_some()
            || self.reading.is_some()
            || self.confirm().is_some()
    }

    /// The pieces the left column is drawn from, at this frame's clock and tick.
    pub fn column(&self) -> sidebar::Column<'_> {
        let (spaces, agents) = sidebar::shown(self.spaces, self.rows);
        sidebar::Column {
            spaces,
            agents,
            focused_space: self.space.unwrap_or_default(),
            focused_terminal: if self.focused != 0 {
                self.focused
            } else {
                self.chrome.dim
            },
            armed: self.armed,
            drawer: self.drawer,
            tick: self.tick,
            view: self.view,
            seen: self.seen,
            unseen: self.unseen,
            now_unix: self.now_unix,
            width: self.sidebar_width,
            shut: self.chrome.shut,
            doze_open: self.chrome.doze_open,
            between: self.chrome.between,
            usage: Some(self.chrome.usage),
            scroll: self.chrome.list_scroll,
            inbox: self.chrome.inbox,
            icons: crate::icons::on(),
            nav: self.chrome.nav,
            order: self.chrome.agent_order,
            cards: self.chrome.cards,
        }
    }
}

/// Where the keyboard's attention is, for the key row to name what works there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyContext {
    /// Typing goes to the terminal; the prefix commands are what work.
    #[default]
    Pane,
    /// The last press landed in the left column: what the column answers to.
    Sidebar,
    /// `ctrl-a` is down and the next key is a command: every command there is.
    Prefix,
    /// qass's tab with the board: its titles fold their panes, and the keys that fold.
    Qass,
    /// An agent tab's questions pane has the keyboard (`crate::tabq`): its own keys.
    Questions,
    /// A space's settings box with its connections, by the stop that has the keyboard: the
    /// name, the colour, qass's watch, a connection, or a connection staged to go.
    SheetName,
    SheetColour,
    SheetWatch,
    SheetList,
    SheetKeep,
}

/// One entry of the key row: the key, what it does, and how soon it goes when the row
/// is short, where zero never goes. An entry with no action is a label, the prefix
/// named once before the letters it applies to.
type Hint = (&'static str, Option<&'static str>, u8);

/// What the key row offers in each place, most useful first within each rank.
fn all_hints(context: KeyContext) -> &'static [Hint] {
    match context {
        KeyContext::Pane => &[
            ("ctrl-a:", None, 0),
            ("space", Some("find"), 1),
            ("c", Some("new tab"), 2),
            ("n", Some("next"), 3),
            ("m", Some("menu"), 4),
            ("t", Some("chat"), 4),
            ("v", Some("split"), 5),
            ("f", Some("fold"), 6),
            ("F", Some("focus"), 6),
            ("[", Some("copy"), 5),
            ("?", Some("keys"), 2),
            ("d", Some("detach"), 0),
        ],
        KeyContext::Sidebar => &[
            ("click", Some("open"), 1),
            ("drag edge", Some("resize"), 7),
            ("ctrl-a:", None, 0),
            ("g", Some("tree/priority"), 3),
            ("w", Some("new space"), 2),
            ("R", Some("space settings"), 4),
            ("b", Some("hide column"), 5),
            ("d", Some("detach"), 0),
        ],
        KeyContext::Qass => &[
            ("click title", Some("fold or open"), 1),
            ("ctrl-a:", None, 0),
            ("T", Some("fold pane"), 2),
            ("i", Some("questions"), 2),
            ("t", Some("chat"), 3),
            ("space", Some("find"), 3),
            ("?", Some("keys"), 4),
            ("d", Some("detach"), 0),
        ],
        KeyContext::SheetName => &[
            ("space settings:", None, 0),
            ("tab", Some("next"), 1),
            ("\u{21b5}", Some("save"), 0),
            ("esc", Some("cancel"), 0),
        ],
        KeyContext::SheetColour => &[
            ("space settings:", None, 0),
            ("tab", Some("next"), 1),
            ("\u{2190}\u{2192}", Some("colour"), 2),
            ("\u{21b5}", Some("save"), 0),
            ("esc", Some("cancel"), 0),
        ],
        KeyContext::SheetWatch => &[
            ("space settings:", None, 0),
            ("tab", Some("next"), 1),
            ("space", Some("watch or skip"), 2),
            ("\u{21b5}", Some("save"), 0),
            ("esc", Some("cancel"), 0),
        ],
        KeyContext::SheetList => &[
            ("space settings:", None, 0),
            ("tab", Some("next"), 3),
            ("\u{2191}\u{2193}", Some("pick"), 2),
            ("w", Some("read/write"), 1),
            ("x", Some("remove"), 1),
            ("\u{21b5}", Some("save"), 0),
            ("esc", Some("cancel"), 0),
        ],
        KeyContext::SheetKeep => &[
            ("space settings:", None, 0),
            ("x", Some("keep"), 1),
            ("\u{2191}\u{2193}", Some("pick"), 2),
            ("\u{21b5}", Some("save"), 0),
            ("esc", Some("cancel"), 0),
        ],
        KeyContext::Questions => &[
            ("questions:", None, 0),
            ("1-9", Some("answer"), 1),
            ("enter", Some("open"), 2),
            ("r", Some("reply"), 2),
            ("q", Some("hand to qass"), 3),
            ("s", Some("task"), 4),
            ("j k", Some("move"), 5),
            ("esc", Some("back to the agent"), 0),
        ],
        // Grouped as the keys box groups them, under the same names, so the row and the
        // box teach one vocabulary. Within a group the most used comes first.
        KeyContext::Prefix => &[
            ("tab", None, 0),
            ("c", Some("new"), 1),
            ("n/p", Some("next/prev"), 1),
            ("x", Some("close"), 2),
            ("P", Some("save"), 5),
            ("T", Some("fold pane"), 2),
            ("i", Some("questions"), 3),
            ("r", Some("rename"), 4),
            ("t", Some("chat"), 4),
            ("1..9", Some("go to"), 6),
            ("pane", None, 0),
            ("v/-", Some("split"), 2),
            ("o", Some("next"), 3),
            ("z", Some("zoom"), 4),
            ("[", Some("copy"), 4),
            ("e", Some("resize"), 6),
            ("=", Some("equalize"), 7),
            ("space", None, 0),
            ("s/S", Some("next/prev"), 2),
            ("w", Some("new"), 5),
            ("f", Some("fold"), 5),
            ("R", Some("settings"), 6),
            ("Z", Some("sleep"), 7),
            ("W", Some("close empty"), 8),
            ("general", None, 0),
            ("space", Some("find"), 1),
            ("m", Some("menu"), 4),
            ("F", Some("focus"), 6),
            ("M", Some("last answer"), 6),
            ("g", Some("tree/priority"), 7),
            ("U", Some("update"), 8),
            ("?", Some("keys"), 1),
            ("d", Some("detach"), 0),
        ],
    }
}

/// What the column can do right now, which decides which of its keys the row offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// A space can fold: the tree is showing (open or folded to the strip).
    pub fold: bool,
    /// The column is folded away to its strip.
    pub collapsed: bool,
    /// The tab the keyboard is in is split, zoomed or not, so the pane keys do something.
    pub panes: bool,
    /// qass's screen or its split tab: its questions open and its box zooms.
    pub qass: bool,
    /// qass's split tab with the board, the one place its pane folds.
    pub qass_split: bool,
    /// That tab draws the right column: no title folds, and `T` opens and closes the column.
    pub column: bool,
    /// Another space awake in the column, so `s` has somewhere to go.
    pub spaces: bool,
    /// The focused terminal is an agent's, the only kind `t` shows as a chat.
    pub chat: bool,
}

/// Keys that do nothing in some places, and the fact that makes them work.
fn works(key: &str, place: Place) -> bool {
    match key {
        "f" => place.fold,
        "T" => place.qass_split,
        "i" => place.qass,
        "z" => place.panes || place.qass,
        "o" | "e" | "=" => place.panes,
        "s/S" => place.spaces,
        "t" => place.chat,
        _ => true,
    }
}

/// The entries that are true right now: no key that would do nothing here, no divider to
/// drag on the strip, and the strip's `b` shows the column rather than hiding it.
fn hints(context: KeyContext, place: Place) -> Vec<Hint> {
    all_hints(context)
        .iter()
        .filter(|h| h.1.is_none() || works(h.0, place))
        .filter(|h| !place.collapsed || h.0 != "drag edge")
        .filter(|h| !place.column || h.0 != "click title")
        .map(|h| {
            if place.collapsed && h.1 == Some("hide column") {
                (h.0, Some("show column"), h.2)
            } else if place.column && h.0 == "T" {
                (h.0, Some("column"), h.2)
            } else {
                *h
            }
        })
        .collect()
}

/// Drop each label with no key left after it: a group's name goes with its last key.
fn without_empty_labels(hints: &mut Vec<Hint>) {
    let mut at = 0;
    while at < hints.len() {
        let empty = hints[at].1.is_none() && hints.get(at + 1).is_none_or(|next| next.1.is_none());
        if empty {
            hints.remove(at);
        } else {
            at += 1;
        }
    }
}

/// The ink of a label that names a group of the keys box, which also sets it a step apart.
fn group_ink(label: &str) -> Option<usize> {
    KEY_GROUPS
        .iter()
        .find(|group| group.0 == label)
        .map(|group| group.1)
}

/// The columns one entry takes: ` [key→action]`, ` label` for the prefix, `  group`.
fn hint_width(hint: &Hint) -> usize {
    match hint.1 {
        Some(action) => 4 + width::width(hint.0) + width::width(action),
        None if group_ink(hint.0).is_some() => 2 + width::width(hint.0),
        None => 1 + width::width(hint.0),
    }
}

/// The entries that fit in `cols`: the highest rank goes first, the latest of a rank
/// before the earliest, and rank zero never goes, so the way out is always on the row.
fn fitted(context: KeyContext, place: Place, cols: usize) -> Vec<Hint> {
    let mut kept: Vec<Hint> = hints(context, place);
    without_empty_labels(&mut kept);
    while kept.iter().map(hint_width).sum::<usize>() > cols {
        let Some(worst) = kept
            .iter()
            .enumerate()
            .filter(|(_, h)| h.2 > 0)
            .max_by_key(|(at, h)| (h.2, *at))
            .map(|(at, _)| at)
        else {
            break;
        };
        kept.remove(worst);
        without_empty_labels(&mut kept);
    }
    // Still too wide with only what never goes: the prefix label gives way to the way out.
    if kept.iter().map(hint_width).sum::<usize>() > cols {
        kept.retain(|h| h.1.is_some());
    }
    kept
}

/// The key row in brackets, `[key→action]`, in the status colours, exactly `cols` wide.
///
/// The key wears the brand orange so the eye finds the letters first; the arrow and
/// brackets are quiet, the action is detail.
fn key_row(context: KeyContext, place: Place, cols: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for hint in fitted(context, place, cols) {
        let wide = hint_width(&hint);
        if used + wide > cols {
            break;
        }
        used += wide;
        match hint.1 {
            None => {
                // A group's name wears its ink from the keys box; the prefix label is faint.
                let ink = group_ink(hint.0);
                out.push_str(&theme::status_in(
                    ink.map_or(theme::Role::FaintText, theme::Role::Space),
                ));
                out.push_str(if ink.is_some() { "  " } else { " " });
                out.push_str(hint.0);
            }
            Some(action) => {
                out.push_str(&theme::status_in(theme::Role::Rule));
                out.push_str(" [");
                out.push_str(&theme::status_in(theme::Role::BrandText));
                out.push_str(hint.0);
                out.push_str(&theme::status_in(theme::Role::FaintText));
                out.push('\u{2192}');
                out.push_str(&theme::status_in(theme::Role::Detail));
                out.push_str(action);
                out.push_str(&theme::status_in(theme::Role::Rule));
                out.push(']');
            }
        }
    }
    out.push_str(&theme::status());
    if used == 0 {
        // Narrower than one bracketed entry: the way out, plainly, cut to what fits.
        let plain = width::fit(" d detach", cols);
        used = width::width(&plain);
        out.push_str(&plain);
    }
    out.push_str(&" ".repeat(cols.saturating_sub(used)));
    out
}

/// Rows the tab bar takes, at the top of the pane.
pub const TABS: usize = tabs::ROWS;

/// The screen row the left column's content starts on.
///
/// Two: the column itself starts at the very top, where the rule beside it bends toward
/// it, and its rows start one under that bend, so the line at the top sits inside the
/// curve rather than level with it. The tab bar sits over the pane and not over the whole
/// width: the tabs belong to the space, the space is what the column on the left selects,
/// and a bar spanning both puts the thing being selected under the thing selecting it.
pub const SIDEBAR_TOP: usize = 2;

/// The rows the column's content has in a window `lines` tall: from [`SIDEBAR_TOP`] down
/// to the status line.
pub fn column_rows(lines: usize) -> usize {
    lines.saturating_sub(STATUS + SIDEBAR_TOP - 1)
}

/// Rows the status lines take, at the bottom: the notice, then the keys.
pub const STATUS: usize = 2;

/// The columns and rows left for the terminal once the tab bar, the left column and the
/// status line have taken theirs.
///
/// Public because it is also what the client tells the daemon to size the child to, and a
/// second copy of that arithmetic in the caller is how a pane and its child end up
/// disagreeing about how wide they are.
pub fn pane_size(cols: u16, lines: u16) -> (u16, u16) {
    pane_size_for(cols, lines, false, 0, sidebar::WIDTH)
}

/// The same, for a column that may be folded away to a strip and pulled to
/// a width.
pub fn pane_size_for(
    cols: u16,
    lines: u16,
    collapsed: bool,
    right: usize,
    sidebar_width: usize,
) -> (u16, u16) {
    (
        cols.saturating_sub(left_for(cols, collapsed, sidebar_width) as u16)
            .saturating_sub(right as u16)
            .max(1),
        lines.saturating_sub((TABS + STATUS) as u16).max(1),
    )
}

/// Whether the pane area paints as tiles inside their frame: always, but for qass's lone box,
/// which draws its own. One pane is a tile like any split one, in the same blank margin, with no
/// line drawn round it.
fn tiled(frame: &Frame) -> bool {
    frame.tiles.len() >= 2
        || (frame.tiles.len() == 1 && (frame.chrome.qass.is_none() || qass_plan(frame).is_none()))
}

/// The size a lone pane's terminal is given in a window of `cols` by `lines`: the pane inside
/// the frame every pane stands in. A shell's: an agent's tab also gives its questions rail its
/// columns (`crate::tabq`).
pub fn lone_pane_size(cols: u16, lines: u16) -> (u16, u16) {
    let (pane_cols, pane_rows) = pane_size(cols, lines);
    let framed = layout::framed(layout::Rect {
        x: 0,
        y: 0,
        cols: pane_cols as usize,
        rows: pane_rows as usize,
    });
    (framed.cols as u16, framed.rows as u16)
}

/// The qass screen's plan for this frame's pane, when the pane is qass's screen and big
/// enough to frame.
pub(crate) fn qass_plan(frame: &Frame) -> Option<crate::qass_screen::Plan> {
    let ui = frame.chrome.qass?;
    let (cols, rows) = pane_size_for(
        frame.cols,
        frame.lines,
        frame.collapsed,
        0,
        frame.sidebar_width,
    );
    // qass's split tab: the header over its panes, which draw their own edges, and the
    // questions where the tree put them.
    if frame.tiles.len() >= 2 {
        // The schedules are a tab over the board's tile (the right column's, or stacked the open
        // pane's), never under the panes.
        return crate::qass_screen::Plan::band(cols as usize, rows as usize).map(|plan| {
            crate::qass_screen::Plan {
                side: frame.chrome.questions,
                clock: frame.chrome.schedules,
                ..plan
            }
        });
    }
    crate::qass_screen::Plan::new(cols as usize, rows as usize, ui.zoomed, ui.inbox)
        .map(|plan| plan.with_clock(ui.clock))
}

/// qass's screen painted for this frame, with its plan, when the pane is qass's and qass has
/// a tab to speak for.
pub(crate) fn qass_screen_of(
    frame: &Frame,
    pet: Option<&qoop_runtime::avatar::Avatar>,
    spotlight: bool,
) -> Option<(crate::qass_screen::Plan, crate::qass_screen::Screen)> {
    let plan = qass_plan(frame)?;
    let facts = crate::qass_screen::facts(
        frame.rows,
        frame.spaces,
        frame.focused,
        frame.chrome.asks.and_then(|asks| asks.count()),
    )?;
    let ctx = crate::qass_screen::Ctx {
        pet,
        colour: crate::colorlevel::level() != crate::colorlevel::Level::Mono,
        icons: crate::icons::on(),
        tick: frame.tick,
        now: frame.now_unix,
        fade: spotlight,
    };
    let wake_at = frame.chrome.qass.and_then(|ui| ui.wake_at);
    let mut screen = crate::qass_screen::Screen::new(plan, &facts, wake_at, ctx);
    if let (Some(side), Some(asks)) = (plan.side, frame.chrome.asks) {
        let seen = crate::asks::Ctx {
            rows: frame.rows,
            spaces: frame.spaces,
            now_unix: frame.now_unix,
            fade: spotlight,
            // The board is already a pane of qass's tab: no tab of the inbox's own for it.
            board_above: frame.tiles.len() >= 2,
            tab: None,
        };
        let view = crate::asks::view(asks, &seen, side.rect.cols, side.rect.rows);
        screen = screen.with_inbox(view.rows);
    }
    if let (Some(clock), Some(pane)) = (plan.clock, frame.chrome.clock) {
        let view = crate::schedules::view(
            pane,
            &clock_ctx(frame, spotlight),
            clock.rect.cols,
            clock.rect.rows,
        );
        screen = screen.with_clock(view.rows);
    }
    Some((plan, screen))
}

/// What the "on the clock" panel is painted with: this frame's clock, in the machine's zone
/// (the one the daemon words its times in).
pub(crate) fn clock_ctx(frame: &Frame, fade: bool) -> crate::schedules::Ctx {
    crate::schedules::Ctx {
        now_unix: frame.now_unix,
        zone: qoop_runtime::schedule::system_zone(),
        fade,
    }
}

/// The columns spent before the pane starts: the left column and the rule beside it, or
/// nothing at all when the window is too narrow to hold both.
///
/// Dropped rather than squeezed. The column is as wide as the person left
/// it plus the rule beside it, so a window of twenty three columns or fewer
/// had every row painted wider than the terminal: each line wrapped, the
/// screen slid up, and every position this module writes addressed the wrong
/// row, which also puts every click on the wrong thing. Measured at 10,
/// 20 and 23 columns, all of which painted 24. A narrow window is a real one:
/// two panes side by side in a tmux split is how it happens.
pub fn left(cols: u16) -> usize {
    left_for(cols, false, sidebar::WIDTH)
}

/// The same, for a column that may be folded away to a strip, at a pulled
/// width.
///
/// Folded, it keeps the one thing a glance needs: a state mark and a number per row. The
/// names come back with the column, and the terminal gets twenty six columns back in the
/// meantime.
pub fn left_for(cols: u16, collapsed: bool, sidebar_width: usize) -> usize {
    let width = if collapsed {
        sidebar::COLLAPSED
    } else {
        sidebar_width
    };
    // One column for the pane, or there is nothing to show and the left column is the whole
    // point of nothing.
    if (cols as usize) > width + 2 {
        width + 1
    } else {
        0
    }
}

/// The terminals of one space, in the order the daemon reports them.
///
/// The tab bar is per space and the panel on the left is not, so this filter lives here
/// rather than in either of them: both a click and a repaint have to agree on which
/// terminals the bar is carrying, and two copies of the filter is how they stop agreeing.
///
/// A `None` space is every terminal, which is the honest answer before the daemon has said
/// what spaces exist: showing nothing at that moment would read as a daemon with no
/// terminals in it.
pub fn in_space(rows: &[AgentRow], space: Option<i64>) -> Vec<AgentRow> {
    rows.iter()
        .filter(|r| space.is_none_or(|s| r.workspace == s))
        .cloned()
        .collect()
}

/// The tabs on the bar: the live ones of the space, splits folded into their tab, and its
/// sleeping tabs, one per tab, in the state `sleeping` so they paint dim. A sleeping shell
/// has no other door: the column lists agents, and a click here is what wakes it.
///
/// A sleeping tab stands where it stood awake, by its number as the column places it, so a
/// sleep or a wake moves no other tab (nor its `ctrl-a N`). One that runs again while a list
/// from before its wake still names it is on the bar once, awake.
pub fn bar_tabs(
    rows: &[AgentRow],
    panes: &std::collections::BTreeMap<u32, u32>,
    space: Option<i64>,
    spaces: &[WorkspaceRow],
) -> Vec<AgentRow> {
    let mut tabs: Vec<AgentRow> = in_space(rows, space)
        .into_iter()
        .filter(|r| !panes.contains_key(&r.terminal))
        .collect();
    let sleeping = spaces
        .iter()
        .find(|w| Some(w.id) == space)
        .map_or(&[][..], |w| &w.sleeping[..]);
    for tab in sleeping
        .iter()
        .filter(|t| t.lead.is_none_or(|lead| lead == t.terminal))
        .filter(|t| !rows.iter().any(|r| r.terminal == t.terminal))
    {
        // ponytail: by number, as the column places them (see `sidebar::content`).
        let at = tabs
            .iter()
            .position(|r| r.terminal > tab.terminal)
            .unwrap_or(tabs.len());
        tabs.insert(
            at,
            AgentRow {
                space: None,
                command: None,
                clients: Vec::new(),
                menu: None,
                typed_by: None,
                parked: false,
                keep_awake: false,
                qass_skip: false,
                background: 0,
                subagents: 0,
                lost_background: 0,
                exited: None,
                task: None,
                news: false,
                terminal: tab.terminal,
                name: tab.title.clone(),
                workspace: space.unwrap_or_default(),
                agent: tab.agent.is_some(),
                // A shell keeps no program name through a sleep: called one, not a bare number.
                program: Some(tab.agent.clone().unwrap_or_else(|| "shell".to_string())),
                behind: None,
                state: "sleeping".to_string(),
                generation: None,
                readiness: "asleep".to_string(),
                source: None,
                rule: None,
                manifest: None,
                agent_session: None,
                agent_title: tab.session.clone(),
                last_active_at_unix: None,
                stop: None,
                cwd: Some(tab.cwd.clone()),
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
            },
        );
    }
    tabs
}

/// Whether the focused terminal shows the park control, and as what: `Some(false)` to park an
/// agent that has answered (idle or done), `Some(true)` to take back a park, `None` while it
/// works, waits on a question, or is not an agent.
pub(crate) fn park_state(rows: &[AgentRow], focused: u32) -> Option<bool> {
    let agent = rows.iter().find(|r| r.terminal == focused && r.agent)?;
    matches!(crate::sidebar::shown_state(agent), "idle" | "done").then(|| sidebar::is_parked(agent))
}

/// The park control, as the owner picked it (2026-10-20): `[ ⚑ park ]` in a quiet ink,
/// `[ ⚑ parked ]` in the brand's ember once parked; the bookmark is left out where icons are
/// not drawn.
fn park_label(parked: bool) -> String {
    let word = if parked { "saved" } else { "save" };
    match (crate::icons::on(), parked) {
        (false, _) => format!("[ {word} ]"),
        (true, false) => format!("[ {} {word} ]", crate::icons::PARK),
        (true, true) => format!("[ {} {word} ]", crate::icons::PARKED),
    }
}

/// Where the park label sits among split panes: on the focused pane's bottom edge, a blank
/// after the arm of its bottom left corner (`╰─ [ ⚑ park ]`, the owner's pick, 2026-10-20),
/// as its first pane cell. In qoop's own frame, never over the agent's screen. `None` without
/// that corner or the room.
fn park_corner(tiles: &[Tile], cols: usize, rows: usize, wide: usize) -> Option<(usize, usize)> {
    if tiles.is_empty() {
        return None;
    }
    let r = tiles.iter().find(|t| t.focused)?.rect;
    let (right, bottom) = (r.x + r.cols, r.y + r.rows);
    // A blank after the bottom left corner's arm, and clear of the right one's.
    (r.x >= 1 && r.y >= 1 && right < cols && bottom < rows && r.cols >= wide + 5)
        .then_some((r.x + 2, bottom))
}

/// Where the park control stands on a frame.
pub(crate) enum ParkSpot {
    /// The label on the split panes' edge grid: its first cell, in pane cells, and its text.
    Corner(usize, usize, String),
    /// The label ending the notice row: its one-based column and its text.
    Notice(usize, String),
}

/// Whether the park control shows on this frame, where, and whether it says parked. One
/// answer for the paint and for a click, so a click lands only on what was drawn: the
/// corner when it is free (no pane's name or handle in that cell), else the notice row's
/// end, which a mode, a close question in that row or the spotlight keeps for themselves.
pub(crate) fn park_spot(frame: &Frame) -> Option<(bool, ParkSpot)> {
    if frame.spotlight() {
        return None;
    }
    let parked = park_state(frame.rows, frame.focused)?;
    let (cols, rows) = pane_size_for(
        frame.cols,
        frame.lines,
        frame.collapsed,
        0,
        frame.sidebar_width,
    );
    let (cols, rows) = (cols as usize, rows as usize);
    let label = park_label(parked);
    let wide = width::width(&label);
    // Every cell it takes and the blank each side of it are free: no pane's name or handle
    // there, only the frame's line, which the label stands on.
    if let Some((x, y)) = park_corner(&frame.tiles, cols, rows, wide)
        && edge_grid(frame, cols, rows)
            .get(y)
            .and_then(|row| row.get(x - 1..=x + wide))
            .is_some_and(|cells| cells.iter().copied().all(bare_line))
    {
        return Some((parked, ParkSpot::Corner(x, y, label)));
    }
    if frame.chrome.mode.is_some() || frame.confirm().is_some() {
        return None;
    }
    let (col, text) = park_notice(frame.cols, parked);
    Some((parked, ParkSpot::Notice(col, text)))
}

/// Whether an edge cell holds nothing, or only a straight run of a pane frame's line: no name,
/// mark, handle or joint, so what is written over it leaves no line hanging.
fn bare_line(cell: Option<(char, EdgeInk)>) -> bool {
    cell.is_none_or(|(c, ink)| {
        matches!(ink, EdgeInk::Line | EdgeInk::Frame(_)) && matches!(c, '\u{2500}' | '\u{2502}')
    })
}

/// The focused pane's space ink: its agent's space, else the tab bar's (a shell runs no
/// agent), else the brand's ember.
fn focus_ink(frame: &Frame) -> theme::Role {
    let focused = frame.tiles.iter().find(|t| t.focused).map(|t| t.terminal);
    frame
        .rows
        .iter()
        .find(|a| Some(a.terminal) == focused)
        .map(|a| a.workspace)
        .or(frame.space)
        .map_or(theme::Role::Brand, |space| {
            theme::space_in(frame.spaces, space)
        })
}

/// The lines around the panes and what rides them: the folded panes' titles and the
/// handles. Empty where nothing paints as tiles (qass's lone box).
fn edge_grid(frame: &Frame, cols: usize, rows: usize) -> Vec<Vec<Option<(char, EdgeInk)>>> {
    if !tiled(frame) {
        return Vec::new();
    }
    let rails: Vec<(layout::Rect, bool)> = frame
        .chrome
        .tab_rails
        .iter()
        .map(|rail| (rail.rect, rail.terminal == frame.focused))
        .collect();
    let mut edges = pane_edges(
        &frame.tiles,
        &rails,
        frame.rows,
        focus_ink(frame),
        cols,
        rows,
    );
    if let Some(fold) = frame.chrome.fold {
        put_fold_titles(&mut edges, &frame.tiles, frame.rows, fold);
    }
    put_close_marks(&mut edges, &frame.tiles, frame.chrome.fold);
    if let Some(handle) = frame.chrome.handle {
        put_handle(&mut edges, handle);
    }
    edges
}

/// The park label opening the notice row, for a pane with no corners (one pane alone), in
/// qoop's own row under the agent's screen: its one-based column and text.
pub(crate) fn park_notice(_cols: u16, parked: bool) -> (usize, String) {
    (1, format!(" {} ", park_label(parked)))
}

/// The escape sequence that puts the cursor at a one-based row and column.
pub(crate) fn at(row: usize, col: usize) -> String {
    format!("\x1b[{row};{col}H")
}

/// The picked pet stamped at the right of the column's foot, as raw output.
///
/// Pure so tests stamp the same bytes the paint does: same fits gate, same
/// rows, same escapes. Empty whenever the pet does not fit, the column is
/// folded, or colour is off.
pub(crate) fn avatar_overlay_paint(
    column_rows: usize,
    sidebar_width: usize,
    collapsed: bool,
    wide_enough: bool,
    avatar: Option<&qoop_runtime::avatar::Avatar>,
    colour: bool,
) -> String {
    let Some(pet) = avatar else {
        return String::new();
    };
    if !wide_enough || collapsed {
        return String::new();
    }
    if !sidebar::avatar_fits(column_rows, sidebar_width, true) {
        return String::new();
    }
    let (cols, art) = sidebar::avatar_overlay(pet, colour);
    let rows = sidebar::avatar_overlay_rows(SIDEBAR_TOP, column_rows);
    // At the right of the foot, one cell of margin before the column's edge.
    let col = sidebar_width.saturating_sub(cols);
    let mut out = String::new();
    for (i, row) in art.iter().enumerate() {
        out.push_str(&at(rows[i], col));
        out.push_str(row);
    }
    out
}

/// The version on the menu row, written again as a link to the site (`OSC 8`), for the outer
/// terminal to open on its own click. Stamped over the same cells in the same ink, so the
/// column looks as it did; empty where the row does not show the version, the column is
/// folded, or the target is not safe to write.
pub(crate) fn version_link_paint(
    column_rows: usize,
    collapsed: bool,
    width: usize,
    icons: bool,
) -> String {
    version_link_paint_in(
        column_rows,
        collapsed,
        width,
        icons,
        sidebar::pending_now().get(),
    )
}

/// [`version_link_paint`] for a given state of the foot: nothing while `restart for update`
/// stands where the version does, since the site is not what those words open.
fn version_link_paint_in(
    column_rows: usize,
    collapsed: bool,
    width: usize,
    icons: bool,
    pending: sidebar::Pending,
) -> String {
    let (Some(col), false) = (sidebar::version_link_in(width, icons, pending), collapsed) else {
        return String::new();
    };
    link_paint(
        column_rows,
        col,
        theme::Role::Faint,
        sidebar::SITE,
        sidebar::VERSION,
    )
}

/// The hub word on the menu row (`online`, `local`), written again as a link to the web app
/// the same way; empty for `offline`, which links nowhere, and where the row does not show it.
pub(crate) fn app_link_paint(
    column_rows: usize,
    collapsed: bool,
    width: usize,
    icons: bool,
) -> String {
    let (Some((col, word, role)), false) = (sidebar::app_link_at(width, icons), collapsed) else {
        return String::new();
    };
    link_paint(column_rows, col, role, sidebar::APP, word)
}

/// `text` stamped at column `col` (zero based) of the menu row, in the ink of `role`, as a
/// link to `uri`. Empty without a menu row or when the target is not safe to write.
fn link_paint(column_rows: usize, col: usize, role: theme::Role, uri: &str, text: &str) -> String {
    let Some(uri) = crate::hyperlink::clean_uri(uri).filter(|_| column_rows > 0) else {
        return String::new();
    };
    format!(
        "{}{}{}{}{}{}",
        at(SIDEBAR_TOP + column_rows - 1, col + 1),
        theme::fg(role),
        crate::hyperlink::open(uri),
        text,
        crate::hyperlink::CLOSE,
        theme::RESET,
    )
}

/// Where a real picture's top-left cell goes: the focused pane's first row, one based.
/// Pictures draw downward, so anchored anywhere lower they cover the status rows.
pub(crate) fn picture_cell(frame: &Frame) -> Option<(usize, usize)> {
    // A window too short to hold a pane has nowhere to put one: placed anyway, it lands
    // on the status rows.
    if (frame.lines as usize) <= TABS + STATUS {
        return None;
    }
    let left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
    if !tiled(frame) {
        let (y, x) = qass_plan(frame).map_or((0, 0), |p| (p.inner.y, p.inner.x));
        return Some((TABS + 1 + y, left + 1 + x));
    }
    let t = frame.tiles.iter().find(|t| t.focused)?;
    Some((TABS + 1 + t.rect.y, left + 1 + t.rect.x))
}

/// Where the host cursor goes for the focused snapshot, one-based, or `None`
/// when no tile carries it.
///
/// The cursor lives on the focused tile alone: unfocused tiles never carry
/// one, so a glance always knows where typing goes. With fewer than two tiles
/// the legacy arithmetic is byte for byte what it always was. One place, so
/// the cursor-only fast path cannot drift from the full repaint.
pub(crate) fn pane_cursor(frame: &Frame, snapshot: &SnapshotWire) -> Option<(usize, usize)> {
    let (pane_cols, pane_rows) = pane_size_for(
        frame.cols,
        frame.lines,
        frame.collapsed,
        0,
        frame.sidebar_width,
    );
    // The keyboard is in the inbox: its own caret is drawn, and the chat's is not.
    if frame.chrome.asks.is_some_and(|asks| asks.focus)
        && qass_plan(frame).is_some_and(|p| p.side.is_some())
    {
        return None;
    }
    // The same for an agent pane's open pane, and the agent's own under the pane over its tile.
    if frame.chrome.tab_rails.iter().any(|rail| {
        rail.open
            .is_some_and(|open| open.focus || (open.over && rail.terminal == frame.focused))
    }) {
        return None;
    }
    // The same for the schedules: their form draws its own caret.
    if frame.chrome.clock.is_some_and(|clock| clock.focus)
        && qass_plan(frame).is_some_and(|p| p.clock.is_some())
    {
        return None;
    }
    if !tiled(frame) {
        let (row, cell) = snapshot.cursor;
        let col = cursor_column(
            snapshot.lines.get(row).map(String::as_str).unwrap_or(""),
            cell,
        );
        // Inside qass's box, the cursor is offset by the header and the frame.
        let (area, y, x) = match qass_plan(frame) {
            Some(p) => (p.inner, p.inner.y, p.inner.x),
            None => (
                layout::Rect {
                    x: 0,
                    y: 0,
                    cols: pane_cols as usize,
                    rows: pane_rows as usize,
                },
                0,
                0,
            ),
        };
        let row = row.min(area.rows - 1) + y + 1 + TABS;
        let col = col.min(area.cols - 1)
            + x
            + left_for(frame.cols, frame.collapsed, frame.sidebar_width)
            + 1;
        Some((row, col))
    } else {
        let tile = frame.tiles.iter().find(|t| t.focused)?;
        let (row, cell) = snapshot.cursor;
        let col = cursor_column(
            snapshot.lines.get(row).map(String::as_str).unwrap_or(""),
            cell,
        );
        let pane_left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
        let row = tile.rect.y + row.min(tile.rect.rows.saturating_sub(1)) + 1 + TABS;
        let col = pane_left + tile.rect.x + col.min(tile.rect.cols.saturating_sub(1)) + 1;
        Some((row, col))
    }
}

/// The tab a terminal belongs on the bar as: itself, or for a split pane the tab it sits in.
pub fn tab_of(terminal: u32, panes: &std::collections::BTreeMap<u32, u32>) -> u32 {
    panes.get(&terminal).copied().unwrap_or(terminal)
}

/// Columns `from..to` of a painted row, counting columns and not characters, so a wide
/// character in a name cannot be split.
fn cut(text: &str, from: usize, to: usize) -> String {
    text.chars()
        .scan(0usize, |col, c| {
            let start = *col;
            *col += width::columns(c);
            Some((start, c))
        })
        .filter(|(start, _)| *start >= from && *start < to)
        .map(|(_, c)| c)
        .collect()
}

/// A row of the keyboard's agent with an ember line in its first column: one straight line
/// down every row of the agent, and nothing else. A box-drawing line, which the terminal
/// draws itself across the whole cell, so the rows' lines meet with no gap between them.
/// A first cell that is not blank, or that a coloured run covers, is left as it is.
fn with_bar(line: &sidebar::Line) -> sidebar::Line {
    let mut line = line.clone();
    let covered = line
        .runs
        .iter()
        .chain(line.accent.iter())
        .chain(line.indicator.iter())
        .any(|(from, len, _)| *from == 0 && *len > 0);
    if covered || !line.text.starts_with(' ') {
        return line;
    }
    line.text.replace_range(0..1, "\u{2502}");
    line.runs.push((0, 1, theme::Role::Brand));
    line
}

/// The smallest window the interface draws in. Under it the screen says how big it must be, the
/// way the pages say it, instead of a layout that does not fit.
pub const FLOOR: (u16, u16) = (40, 12);

/// The screen under [`FLOOR`]: what it must be, wrapped on words, no row wider than the window.
pub fn too_small(cols: u16, lines: u16) -> String {
    let say = format!(
        "make the window at least {} x {} (it is {cols} x {lines})",
        FLOOR.0, FLOOR.1
    );
    let mut rows = vec![String::new()];
    for word in say.split(' ') {
        let row = rows.last_mut().expect("a row");
        if !row.is_empty() && width::width(row) + 1 + width::width(word) > cols as usize {
            rows.push(word.to_string());
        } else {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(word);
        }
    }
    let mut out = format!("\x1b[?25l\x1b[H\x1b[2J{}", theme::fg(theme::Role::Text));
    for (at, row) in rows.iter().take(lines as usize).enumerate() {
        out.push_str(&format!(
            "\x1b[{};1H{}",
            at + 1,
            width::fit(row, cols as usize)
        ));
    }
    out.push_str(theme::RESET);
    out
}

/// Paint the whole screen.
///
/// Whole, not incremental, so a frame is a pure function a test can read. What actually
/// reaches the terminal is only the rows that changed: see [`crate::present`].
pub fn paint(frame: &Frame) -> String {
    let left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
    let right = 0;
    let (pane_cols, pane_rows) = pane_size_for(
        frame.cols,
        frame.lines,
        frame.collapsed,
        right,
        frame.sidebar_width,
    );
    let mut out = String::with_capacity(frame.cols as usize * frame.lines as usize + 256);

    // Hidden while painting: a cursor walking the screen during a repaint is the flicker
    // people notice most.
    out.push_str("\x1b[?25l");

    let wide_enough = left > 0;

    // Any box open fades what is behind it to one grey, so the box is what gets read.
    let spotlight = frame.spotlight();
    let faded = theme::fg(theme::Role::Unobserved);

    // The pet stands on the foot of the column. Read once per frame so the
    // reservation below and the overlay further down paint the same pet.
    let avatar = sidebar::current_avatar();
    let qass = qass_screen_of(frame, avatar.as_ref(), spotlight);
    // qass's full header stands in the tab bar's rows: its screen goes without the tabs.
    let above: Vec<&str> = qass
        .as_ref()
        .map(|(_, screen)| (0..TABS).map_while(|i| screen.above(i)).collect())
        .unwrap_or_default();
    for (at_row, header) in above.iter().enumerate() {
        out.push_str(&at(at_row + 1, left + 1));
        out.push_str(header);
        out.push_str(theme::RESET);
    }

    // The tab bar, over the pane and only over the pane. It starts where the pane starts,
    // past the column and its rule. Split panes are sub-terminals, never top tabs.
    let tabs = bar_tabs(frame.rows, &frame.panes, frame.space, frame.spaces);
    // With the keyboard in a split, the tab it is a split of is the one that reads focused.
    let focused_tab = tab_of(frame.focused, &frame.panes);
    for (at_row, pieces) in tabs::painted(&tabs, focused_tab, pane_cols as usize)
        .into_iter()
        .enumerate()
        .filter(|_| above.is_empty())
    {
        out.push_str(&at(at_row + 1, left + 1));
        for (piece, style) in pieces {
            out.push_str(&match style {
                _ if spotlight => faded.clone(),
                tabs::Ink::Focused => theme::tab_on(),
                tabs::Ink::FocusedMark => theme::fg(theme::Role::Brand),
                // The bar shows one space's terminals, so one space colour lands on
                // all of them: identity, not confetti. Focus keeps the pink name.
                tabs::Ink::Other => theme::tab_in(theme::space_in(
                    frame.spaces,
                    frame.space.unwrap_or_default(),
                )),
                tabs::Ink::Curve => theme::fg(theme::Role::Rule),
                tabs::Ink::Sub | tabs::Ink::Quiet => theme::fg(theme::Role::FaintText),
            });
            out.push_str(&piece);
        }
        out.push_str(theme::RESET);
    }

    // The column runs the whole height, from the top row to the status line; its content
    // starts one row under the top, beneath the rule's bend.
    let column_rows = column_rows(frame.lines as usize);
    let column = frame.column();
    let panel: Vec<(sidebar::Line, Option<sidebar::Hit>)> = if wide_enough && frame.collapsed {
        sidebar::rows_collapsed(&column, column_rows)
    } else if wide_enough {
        let rule = frame
            .chrome
            .drag
            .and_then(|drag| drag.rule)
            .map(|(at, space)| (at, theme::space_in(frame.spaces, space)));
        sidebar::rows_folded_with(&column, column_rows, avatar.as_ref(), rule)
    } else {
        Vec::new()
    };
    // The lines around split panes, worked out once for the whole frame, and the park mark
    // against the focused corner when it stands there.
    let mut edges = edge_grid(frame, pane_cols as usize, pane_rows as usize);
    // The rows qass paints itself from the pane's first column: its lone box whole, or on its
    // split tab the header over the panes and the schedules under them. Painted ahead, so the
    // rule can take their left side over just as it does the split panes'.
    let mut qass_rows: Vec<Option<String>> = match &qass {
        Some((plan, screen)) => (0..pane_rows as usize)
            .map(|pane_row| {
                if !tiled(frame) {
                    Some(qass_box_row(frame, plan, screen, pane_row))
                } else if pane_row < plan.header.rows() {
                    Some(screen.row(pane_row, |_| String::new()))
                } else if plan.clock.is_some_and(|c| c.under) {
                    screen.clock_row(pane_row)
                } else {
                    // In the right column the schedules are painted over the panes, like the
                    // questions, and never take the rule's side.
                    None
                }
            })
            .collect(),
        None => Vec::new(),
    };
    let rule_side = if wide_enough {
        let panes = take_left_side(&mut edges);
        let qass = take_left_cells(&mut qass_rows);
        (0..pane_rows as usize)
            .map(|at| match qass_rows.get(at) {
                Some(Some(_)) => qass[at].clone(),
                _ => panes.get(at).cloned().flatten(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let park = park_spot(frame);
    if let Some((parked, ParkSpot::Corner(x, y, label))) = &park
        && let Some(row) = edges.get_mut(*y)
    {
        let ink = if *parked {
            EdgeInk::Saved
        } else {
            EdgeInk::Quiet
        };
        // A blank each side, so the label stands on the frame's line as a name does.
        for (cell, c) in row.iter_mut().skip(x - 1).zip(format!(" {label} ").chars()) {
            *cell = Some((c, ink));
        }
    }
    // qass's rail: its rows, painted over the cells the tree left for it.
    let rail_rows = frame
        .chrome
        .rail
        .map(|rail| rail_rows_of(frame, &rail, spotlight));
    // Each agent pane's questions rail: its rows, over the cells its tile left for it.
    let tab_rail_rows: Vec<(layout::Rect, Vec<String>)> = frame
        .chrome
        .tab_rails
        .iter()
        .filter(|rail| rail.open.is_none_or(|open| open.over))
        .map(|rail| {
            let task = frame
                .rows
                .iter()
                .find(|r| r.terminal == rail.terminal)
                .and_then(|r| r.task.as_ref());
            (rail.rect, crate::tabq::rows(rail, task, spotlight))
        })
        .collect();
    let tab_pane = frame.chrome.tab_rails.iter().find_map(|rail| {
        let open = rail.open?;
        let (view, _) = crate::tabq::pane_view(
            rail,
            &open,
            frame.rows,
            frame.spaces,
            frame.now_unix,
            spotlight,
        );
        Some((open.rect, view.rows))
    });
    // The space of the focused tab when that tab runs no agent, and so draws no row.
    let shell_space = frame
        .rows
        .iter()
        .find(|r| r.terminal == column.focused_terminal && !r.agent)
        .map(|r| r.workspace);
    // The rows of the keyboard's agent: an ember line down their first column, in place of
    // a raised background.
    // The row the keyboard's own pick stands on while the column has the keyboard.
    let stood = sidebar::picked(&column);
    let picked: Vec<usize> = panel
        .iter()
        .enumerate()
        .filter(|(_, (_, hit))| {
            matches!(hit, Some(sidebar::Hit::Terminal(t)) if *t == column.focused_terminal)
        })
        .map(|(at, _)| at)
        .collect();
    // The top row: the column left blank, and the rule bending toward it in ember.
    if wide_enough && SIDEBAR_TOP > 1 {
        out.push_str(&at(1, 1));
        out.push_str(&" ".repeat(left - 1));
        out.push_str(&theme::fg(theme::Role::Brand));
        out.push('\u{256e}');
        out.push_str(theme::RESET);
    }
    // The rows a held drag carries away stay where they were, dimmed, until it lands.
    let carried = |hit: &Option<sidebar::Hit>| {
        frame.chrome.drag.is_some_and(|drag| match hit {
            Some(sidebar::Hit::Terminal(t)) => drag.carried.contains(t),
            Some(sidebar::Hit::Space(s)) => drag.space == Some(*s),
            _ => false,
        })
    };
    for row in 0..column_rows {
        out.push_str(&at(row + SIDEBAR_TOP, 1));
        // The state's colour, on the whole row. A person scanning this column is looking
        // for the one row that needs them, and a coloured word inside an otherwise grey
        // line is a word they have to find first.
        //
        // The keyboard's own terminal rows carry the raised background, which is
        // what the designs draw as a selected background. No marker character:
        // the rows are text and the background alone says where the
        // keyboard is. A space rule never takes it: the focused space already
        // reads as the tab bar's colour and the raised rows sitting inside its
        // box, so raising the rule too paints one selection straddling the box
        // edge.
        if let Some((line, _)) = panel.get(row).filter(|_| spotlight) {
            out.push_str(&faded);
            out.push_str(&line.text);
            out.push_str(theme::RESET);
        } else if let Some((line, _)) = panel.get(row).filter(|(_, hit)| carried(hit)) {
            out.push_str(&theme::fg(theme::Role::Faint));
            out.push_str(&line.text);
            out.push_str(theme::RESET);
        } else if let Some((line, hit)) = panel.get(row) {
            let selected = match hit {
                // A tab with no agent has no row in the column, so the keyboard on one is
                // shown on its space's rule instead: the column always says where it is.
                // While the keyboard has the column, its pick is the one raised row.
                Some(sidebar::Hit::Space(space)) if column.nav.is_some() => {
                    stood == Some(sidebar::Pick::Space(*space))
                }
                Some(sidebar::Hit::Space(space)) => shell_space == Some(*space),
                // The keyboard's agent is marked by its ember line, and raised only when the
                // column's own pick stands on it.
                Some(sidebar::Hit::Terminal(t)) => stood == Some(sidebar::Pick::Terminal(*t)),
                Some(sidebar::Hit::Doze(space)) => stood == Some(sidebar::Pick::Doze(*space)),
                Some(
                    sidebar::Hit::Title
                    | sidebar::Hit::Search
                    | sidebar::Hit::Foot
                    | sidebar::Hit::Pet(_)
                    | sidebar::Hit::Eye(_)
                    | sidebar::Hit::Next(_)
                    | sidebar::Hit::Tabs,
                )
                | None => false,
            };
            let marked;
            let line = if picked.contains(&row) {
                marked = with_bar(line);
                &marked
            } else {
                line
            };
            let base = match (selected, line.colour) {
                (true, Some(role)) => theme::selected_in(role),
                (true, None) => theme::selected(),
                (false, Some(role)) => theme::fg(role),
                (false, None) => theme::fg(theme::Role::Text),
            };
            out.push_str(&base);
            // The coloured runs inside the row: the space's name, the opening sign, and
            // whatever else the row carries (rule dashes, a count, a quiet worktree).
            // Painted by cutting the row at their edges rather than by drawing over it, so
            // the row is still written once and left to right, and a wide character in a
            // name cannot be split. Runs never overlap by construction; ordered by column,
            // the paint below reads as one pass over the text.
            let mut runs: Vec<(usize, usize, theme::Role)> = line.runs.clone();
            if let Some(run) = line.accent {
                runs.push(run);
            }
            if let Some(run) = line.indicator {
                runs.push(run);
            }
            if let Some(run) = line.fill {
                runs.push(run);
            }
            runs.retain(|(at, len, _)| *len > 0 && at + len <= width::width(&line.text));
            runs.sort_by_key(|(at, _, _)| *at);
            if runs.is_empty() {
                out.push_str(&line.text);
            } else {
                let cut = |from: usize, to: usize| cut(&line.text, from, to);
                let escape = |run: (usize, usize, theme::Role)| {
                    if line.fill == Some(run) {
                        theme::filled(run.2)
                    } else if selected {
                        theme::selected_in(run.2)
                    } else {
                        theme::fg(run.2)
                    }
                };
                let mut pos = 0;
                for (at, len, role) in runs {
                    // A run that starts inside the previous one is a caller bug, and the
                    // honest answer is to skip it rather than paint backwards.
                    if at < pos {
                        continue;
                    }
                    out.push_str(&cut(pos, at));
                    out.push_str(&escape((at, len, role)));
                    out.push_str(&cut(at, at + len));
                    out.push_str(&base);
                    pos = at + len;
                }
                out.push_str(&cut(pos, width::width(&line.text)));
            }
            out.push_str(theme::RESET);
        }
        // The rule between the column and the terminal, drawn every row so that a terminal
        // line long enough to reach it cannot swallow it.
        if wide_enough {
            out.push_str(&theme::fg(theme::Role::Rule));
            // The panel separator runs into this column, so the two meet in a join rather
            // than a horizontal line stopping one column short of a vertical one.
            let joins = panel
                .get(row)
                .is_some_and(|(line, _)| line.colour == Some(theme::Role::Rule));
            // Beside the panes it is also their left side, in the ink of the pane it frames.
            let side = (row + SIDEBAR_TOP - 1)
                .checked_sub(TABS)
                .and_then(|pane_row| rule_side.get(pane_row).and_then(Option::as_ref));
            let right = side.is_some_and(|(right, _)| *right);
            // Its ends bend toward the column, the only part of it in ember.
            if row + 1 == column_rows {
                out.push_str(&theme::fg(theme::Role::Brand));
                out.push(if right { '\u{2534}' } else { '\u{256f}' });
            } else {
                if let Some((_, style)) = side {
                    out.push_str(style);
                }
                out.push(match (joins, right) {
                    (true, true) => '\u{253c}',
                    (true, false) => '\u{2524}',
                    (false, true) => '\u{251c}',
                    (false, false) => '\u{2502}',
                });
            }
            out.push_str(theme::RESET);
        }
        // The pane starts under the tab bar, so the column's first rows have the bar beside
        // them and every row after that has a row of the terminal. Counted on the screen,
        // since the column's content starts under its top row.
        let Some(pane_row) = (row + SIDEBAR_TOP - 1).checked_sub(TABS) else {
            continue;
        };
        if pane_row >= pane_rows as usize {
            continue;
        }
        // Scrolled back, the window is the tail of what has gone past followed by the top
        // of the live screen, so a person reading upwards sees one continuous terminal
        // rather than two. The rows behind it are text alone: what was written to disk is
        // rows, and colour there would be a second format nobody reads back.
        // Tiled rows for every pane in its frame; the plain path for qass's lone box, which
        // draws its own, and a frame with no tile at all.
        if !tiled(frame) {
            if let Some(Some(row)) = qass_rows.get(pane_row) {
                out.push_str(row);
                continue;
            }
            let (line, spans) = window_row(
                frame.snapshot,
                frame.behind,
                frame.scroll,
                frame.anchor,
                pane_row,
            );
            let selected = frame
                .selection
                .and_then(|s| s.columns_on(pane_row, pane_cols as usize));
            out.push_str(&pane_row_paint(
                frame,
                line,
                spans,
                links_of(frame.snapshot),
                pane_cols as usize,
                selected,
            ));
        } else {
            // qass's header over its split: the rows above the panes.
            if let Some((plan, _)) = &qass
                && pane_row < plan.header.rows()
            {
                out.push_str(qass_rows[pane_row].as_deref().unwrap_or_default());
                continue;
            }
            // The questions beside the board, or over its tile: the panes paint first, the
            // questions over their own cells, so qass's tile is never lost under them.
            let inbox = qass
                .as_ref()
                .and_then(|(plan, screen)| Some((plan.side?, screen.inbox_row(pane_row)?)));
            paint_tiled_row(frame, &edges, pane_row, pane_cols as usize, left, &mut out);
            if let Some((side, row)) = inbox {
                out.push_str(&at(pane_row + TABS + 1, left + 1 + side.rect.x));
                out.push_str(&row);
            }
            // The schedules under the panes, in the rows the tree leaves free, or over the right
            // column on its tab.
            if let Some((plan, screen)) = &qass
                && let Some(clock) = plan.clock
                && let Some(row) = match clock.under {
                    true => qass_rows.get(pane_row).cloned().flatten(),
                    false => screen.clock_row(pane_row),
                }
            {
                out.push_str(&at(pane_row + TABS + 1, left + 1 + clock.rect.x));
                out.push_str(&row);
            }
            // The right column's head over its top edge, or its strip when it is closed.
            if let Some(column) = frame.chrome.column {
                let r = column.rect;
                let row = match (column.open, pane_row.checked_sub(r.y)) {
                    (true, Some(0)) => Some((r.x + 1, column.head(spotlight))),
                    (false, Some(at)) => column.strip(spotlight).get(at).map(|s| (r.x, s.clone())),
                    _ => None,
                };
                if let Some((x, row)) = row {
                    out.push_str(&at(pane_row + TABS + 1, left + 1 + x));
                    out.push_str(&row);
                }
                // The questions and the schedules draw their own box over the column, its left
                // side on the border qass shares: that border is painted again as the frame has
                // it, with its joints, qass's lit edge and the handle that drags it.
                if column.open
                    && column.tab != crate::qass_screen::ColumnTab::Board
                    && pane_row.checked_sub(r.y).is_some_and(|at| at < r.rows)
                    && let Some(Some((c, ink))) = edges.get(pane_row).and_then(|row| row.get(r.x))
                {
                    out.push_str(&at(pane_row + TABS + 1, left + 1 + r.x));
                    out.push_str(&edge_style(*ink));
                    out.push(*c);
                    out.push_str(theme::RESET);
                }
            }
            if let (Some(rail), Some(rows)) = (frame.chrome.rail, &rail_rows)
                && let Some(row) = pane_row.checked_sub(rail.y).and_then(|at| rows.get(at))
            {
                out.push_str(&at(pane_row + TABS + 1, left + 1 + rail.x));
                out.push_str(row);
            }
            for (rect, rows) in &tab_rail_rows {
                if let Some(row) = pane_row.checked_sub(rect.y).and_then(|at| rows.get(at)) {
                    out.push_str(&at(pane_row + TABS + 1, left + 1 + rect.x));
                    out.push_str(row);
                }
            }
            // The rail unfolded: its pane over its own cells, beside the agent or over its tile.
            if let Some((rect, rows)) = &tab_pane
                && let Some(row) = pane_row.checked_sub(rect.y).and_then(|at| rows.get(at))
            {
                out.push_str(&at(pane_row + TABS + 1, left + 1 + rect.x));
                out.push_str(row);
            }
        }
    }

    // The version links to the site and the hub word to the web app: an overlay on the menu row, so the column's own rows stay
    // plain text for every gate.
    if wide_enough && !spotlight {
        let icons = crate::icons::on();
        out.push_str(&version_link_paint(
            column_rows,
            frame.collapsed,
            frame.sidebar_width,
            icons,
        ));
        out.push_str(&app_link_paint(
            column_rows,
            frame.collapsed,
            frame.sidebar_width,
            icons,
        ));
    }

    // Two lines, not one. The keys never change and the notice always does, and one row
    // carrying both meant the key list vanished exactly when something went wrong: a person
    // who has just been told a terminal is blocked is the same person who then cannot see
    // which key gets them there. They also read differently, one being a reference and the
    // other an event, and a row that is sometimes one and sometimes the other is a row
    // nobody learns the shape of.
    //
    // Both rows always exist, whether or not there is anything to say, because the pane is
    // a real pty: a row that came and went would resize the child and reflow its output
    // every time an agent changed state.
    out.push_str(&at(frame.lines as usize - 1, 1));
    // A close waiting on its answer asks in a box, and the notice row goes back to its
    // news.
    let confirm = frame.confirm();
    let message = if confirm.is_some() {
        None
    } else {
        frame.message
    };
    // A transient message wins, then the single next thing to do, then where the keyboard
    // is. Never empty: a blank row is a row that has to be explained.
    // qass's own idling and finishing is not the owner's to see to: only what he watches.
    let (_, watched) = sidebar::shown(frame.spaces, frame.rows);
    // What the row has for the next line, past the park label and the zoom note it may share
    // it with.
    let label = match &park {
        Some((_, ParkSpot::Notice(_, label))) => width::width(label),
        _ => 0,
    };
    let zoom = match frame.chrome.zoomed {
        true => width::width(&zoomed_note()) + 5,
        false => 0,
    };
    let room = (frame.cols as usize).saturating_sub(label + zoom);
    let (notice, notice_role) = match (
        message,
        triage(
            watched,
            frame.spaces,
            frame.focused,
            frame.seen,
            frame.unseen,
            room,
        ),
    ) {
        (Some(message), _) => (
            message.to_string(),
            waiting(watched, frame.focused, frame.seen, frame.unseen),
        ),
        // Being somewhere other than the bottom wins over what needs a person, because it
        // is the one thing on this row that explains what the pane is showing: a screen
        // that is not moving while an agent works looks broken until it says why.
        _ if frame.scroll > 0 => {
            // How far back the top of the pane is, which is not how much of the pane is
            // history: scrolled far enough, the whole pane is history and the distance
            // keeps growing behind it.
            let back = frame.rows_back.max(1);
            (
                format!(
                    "{back} {} back, type to come down",
                    if back == 1 { "row" } else { "rows" }
                ),
                None,
            )
        }
        // A zoom is said after what waits, and in place of the calm line: it hides the other
        // panes, which nothing else on screen tells.
        (None, Some(next)) => (
            match frame.chrome.zoomed {
                true => format!("{next}  \u{b7}  {}", zoomed_note()),
                false => next,
            },
            waiting(watched, frame.focused, frame.seen, frame.unseen),
        ),
        (None, None) => match frame.hint {
            Some(hint) => (hint.to_string(), None),
            None if frame.chrome.zoomed => (zoomed_note(), None),
            None => (calm(frame, watched), None),
        },
    };
    // A machine running out of disk or memory leads the row for as long as it does, in the alarm
    // ink. Not over a transient message or the scroll note, which say what is on screen, nor
    // inside a mode, whose row is its own. What the row would have said follows it while both
    // fit, so a wait is not hidden for days behind a full disk.
    let (notice, notice_role) = match frame.chrome.pressure.and_then(crate::pressure::line) {
        Some(line) if message.is_none() && frame.scroll == 0 && frame.chrome.mode.is_none() => {
            let both = format!("{line}  \u{b7}  {notice}");
            let said = if width::width(&both) <= frame.cols as usize {
                both
            } else {
                line
            };
            (said, Some(theme::Role::Blocked))
        }
        _ => (notice, notice_role),
    };
    // `mode` is never set while a close is asked, so the two never meet.
    match frame.chrome.mode {
        Some((word, keys)) => {
            out.push_str(&mode_row(word, keys, &notice, frame.cols as usize));
        }
        None => {
            out.push_str(&match notice_role {
                Some(role) => theme::status_in(role),
                None => theme::status(),
            });
            // Without a corner to carry it, the park label opens this row and the notice
            // follows it.
            match &park {
                Some((parked, ParkSpot::Notice(_, label))) => {
                    out.push_str(&theme::status_in(if *parked {
                        theme::Role::Saved
                    } else {
                        theme::Role::FaintText
                    }));
                    out.push_str(label);
                    out.push_str(&match notice_role {
                        Some(role) => theme::status_in(role),
                        None => theme::status(),
                    });
                    let room = (frame.cols as usize).saturating_sub(width::width(label));
                    out.push_str(&fit_notice(&notice, room));
                }
                _ => out.push_str(&fit_notice(&notice, frame.cols as usize)),
            }
        }
    }
    out.push_str(theme::RESET);

    out.push_str(&at(frame.lines as usize, 1));
    // Raised, not reverse. A full width bar of reverse video is the brightest thing on the
    // screen, and the key list is the least urgent thing on it.
    out.push_str(&theme::status());
    // A box says its own keys in its footer, so under one the row is quiet, except a space's
    // settings with its connections, whose keys change with the stop and are said here.
    // Otherwise a mode names its own keys, because in a mode the others do not work.
    let sheet = frame.prompt.filter(|prompt| {
        prompt_sheet(
            frame.cols,
            frame.lines,
            left_for(frame.cols, frame.collapsed, frame.sidebar_width),
            prompt,
        )
    });
    let sheet_row = sheet.map(|prompt| {
        crate::keys::named(&key_row(
            sheet_keys(prompt),
            Place::default(),
            frame.cols as usize,
        ))
    });
    let mode = if spotlight {
        Some("")
    } else if frame.chrome.answer {
        Some("j/k scroll  space page  g/G top/bottom  q close")
    } else {
        None
    };
    // Otherwise the keys of the place the keyboard is: the pane, the column after a click
    // in it, or every command while `ctrl-a` waits for its letter. A short window drops
    // the least used first and never the way out.
    if let Some(row) = &sheet_row {
        out.push_str(row);
    } else {
        match mode {
            // Written with ctrl-a and named on the way out, like the keys box.
            Some(keys) => out.push_str(&width::fit(&crate::keys::named(keys), frame.cols as usize)),
            None => out.push_str(&crate::keys::named(&key_row(
                frame.chrome.keys,
                Place {
                    fold: frame.view == sidebar::View::Tree,
                    collapsed: frame.collapsed,
                    panes: {
                        let tab = tab_of(frame.focused, &frame.panes);
                        frame.panes.values().any(|&of| of == tab)
                    },
                    qass: frame.chrome.qass.is_some(),
                    qass_split: frame.chrome.fold.is_some(),
                    column: frame.chrome.column.is_some(),
                    // The way `s` walks: the column's spaces, qass's own left out, the asleep
                    // skipped.
                    spaces: sidebar::shown(frame.spaces, frame.rows)
                        .0
                        .iter()
                        .any(|w| !w.asleep && Some(w.id) != frame.space),
                    chat: !frame.chrome.chat_refused
                        && frame
                            .rows
                            .iter()
                            .any(|r| r.terminal == frame.focused && r.agent),
                },
                frame.cols as usize,
            ))),
        }
    }
    out.push_str(theme::RESET);

    // A picture the outer terminal cannot draw, named on the focused pane's last
    // row. Before the floating overlays, so an open palette covers it the way it
    // covers terminal text.
    if let Some(notice) = frame.image_notice {
        let (tile_x, tile_y, tile_cols, tile_rows) = if !tiled(frame) {
            match qass_plan(frame) {
                Some(p) => (p.inner.x, p.inner.y, p.inner.cols, p.inner.rows),
                None => (0, 0, pane_cols as usize, pane_rows as usize),
            }
        } else if let Some(tile) = frame.tiles.iter().find(|t| t.focused) {
            (tile.rect.x, tile.rect.y, tile.rect.cols, tile.rect.rows)
        } else {
            (0, 0, 0, 0)
        };
        if tile_cols > 0 && tile_rows > 0 {
            out.push_str(&at(TABS + tile_y + tile_rows, left + 1 + tile_x));
            out.push_str(&theme::fg(theme::Role::FaintText));
            out.push_str(&width::fit(notice, tile_cols));
            out.push_str(theme::RESET);
        }
    }

    // The picked pet, as itself, at the right of the foot's first rows. An
    // overlay like the picture notice: never grid, so the snapshot contract
    // (plain rows) holds for every gate and the whole corpus. Before the
    // floating overlays, so an open palette covers it the way it covers
    // terminal text.
    // Only where the column gave the pet its rows: the list comes first.
    if wide_enough && !frame.collapsed && sidebar::pet_shown(&column, column_rows, avatar.is_some())
    {
        let colour = crate::colorlevel::level() != crate::colorlevel::Level::Mono && !spotlight;
        out.push_str(&avatar_overlay_paint(
            column_rows,
            frame.sidebar_width,
            frame.collapsed,
            wide_enough,
            avatar.as_ref(),
            colour,
        ));
    }

    // A carried row over everything the column and the panes drew, and under every box a
    // person can open, so a palette or a question still reads in front of it.
    if let Some(drag) = frame.chrome.drag.filter(|_| !spotlight) {
        paint_drag(frame, drag, &mut out);
    }

    // The palette floats over the terminal, so it is painted last: every row it takes
    // overwrites what the pane and the column drew under it.
    if let Some(toast) = frame.toast.filter(|_| !spotlight) {
        paint_toast(frame, toast, &mut out);
    }
    if let Some(palette) = frame.palette {
        paint_palette(frame, palette, &mut out);
    }
    if let Some(prompt) = frame.prompt {
        paint_prompt(frame, prompt, &mut out);
    }
    if let Some((selected, kind)) = frame.menu {
        paint_menu(frame, selected, kind, &mut out);
    }
    let reading_cursor = frame
        .reading
        .and_then(|reading| paint_reading(frame, reading, &mut out));
    if let Some(terminal) = confirm {
        paint_confirm(frame, terminal, &mut out);
    }

    // The cursor goes where the child put it, offset into the pane, so that what the user
    // types appears where they are looking. With the palette open it sits at the end of
    // the query instead, because that is where typing goes. While a box or the questions
    // hold the keyboard the child's caret is not where typing goes, so it is not shown.
    let held = frame.menu.is_some()
        || confirm.is_some()
        || frame.reading.is_some()
        || frame.chrome.asks.is_some_and(|asks| asks.focus)
        || frame.chrome.clock.is_some_and(|clock| clock.focus);
    if let Some(prompt) = frame.prompt {
        // At the end of what has been typed, as much of it as the field shows, or at the
        // start of an empty field before the faint name it keeps.
        let left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
        if let Some(sheet) = Sheet::at(frame.cols, frame.lines, left, prompt) {
            let (row, col) = sheet.cursor(prompt);
            out.push_str(&at(row + 1, col + 1));
        } else if let Some(b) = PromptBox::at(frame.cols, frame.lines, prompt) {
            // On the stop that has the keyboard: the name's end, the colour picked, the watch.
            let colour = (prompt.stop == 1)
                .then(|| b.swatch_row())
                .flatten()
                .map(|row| (row, b.field_col()));
            let watch = (prompt.stop == 2)
                .then(|| {
                    b.buttons(prompt.what, prompt.skip.map(|s| (s.now, prompt.stop == 2)))
                        .into_iter()
                        .find(|button| button.key == crate::run::SKIP_BUTTON)
                        .map(|button| (button.row, button.col))
                })
                .flatten();
            match colour.or(watch) {
                Some((row, col)) => out.push_str(&at(row + 1, col + 1)),
                None => {
                    let shown = width::width(&field_tail(&prompt.text, b.span() - 1));
                    out.push_str(&at(b.text_row() + 1, b.field_col() + shown + 1));
                }
            }
        }
    } else if let Some(palette) = frame.palette {
        // At the end of the query, inside the box, wherever the box ended up.
        let w = palette_width(frame.cols);
        let left = (frame.cols as usize).saturating_sub(w) / 2;
        let rows = palette
            .items(
                frame.rows,
                frame.spaces,
                frame.focused,
                frame.seen,
                frame.unseen,
            )
            .len()
            .max(1);
        let row = palette_query_row(frame.lines, rows + count_headers(frame, palette));
        // Past the border and the prompt marker, at the end of what has been typed, and
        // never on the filters beside it.
        let inner = w.saturating_sub(2);
        let chips = chips_width(&palette_chips(palette.filter, &palette.query, inner));
        let col = (left + 4 + width::width(&palette.query))
            .min(left + 3 + inner.saturating_sub(3 + chips).max(1));
        out.push_str(&at(row + 1, col + 1));
    } else if let Some((row, col)) = reading_cursor {
        // At the end of the keys search, where typing goes.
        out.push_str(&at(row + 1, col + 1));
    } else if !held && let Some(snapshot) = frame.snapshot {
        // Shown only when the program wants it seen. A child redraws with its
        // cursor hidden, and a shown-anyway cursor is one the program hid:
        // flicker. The frame starts hidden, so a hidden snapshot cursor stays
        // hidden with nothing more said.
        if snapshot.modes.cursor_visible
            && let Some((row, col)) = pane_cursor(frame, snapshot)
        {
            out.push_str(&at(row, col));
        }
    }
    // Back on for our own placements (prompt, palette) and for a shown
    // snapshot cursor. A hidden snapshot cursor stays off, and a terminal that
    // has produced nothing yet keeps the visible default it always had.
    let show = frame.prompt.is_some()
        || frame.palette.is_some()
        || reading_cursor.is_some()
        || (!held && frame.snapshot.is_none_or(|s| s.modes.cursor_visible));
    if show {
        out.push_str("\x1b[?25h");
    }
    out
}

/// The single next thing to do, when something is waiting: the first of the next row's
/// queue, so the status line, the next row and `ctrl-a tab` name the same agent.
///
/// Blocked first, then failed, then finished-while-away: the first of each in
/// daemon order, never the focused one. `None` when nothing waits, and then the
/// status line carries the key list instead, which is how a person finds out they
/// are done.
fn triage(
    rows: &[AgentRow],
    spaces: &[WorkspaceRow],
    focused: u32,
    seen: &sidebar::Seen,
    unseen: &sidebar::Unseen,
    room: usize,
) -> Option<String> {
    let row = *sidebar::queue(rows, focused, seen, unseen).first()?;
    let space = spaces
        .iter()
        .find(|s| s.id == row.workspace)
        .map(|s| s.name.clone())
        .unwrap_or_else(|| row.workspace.to_string());
    // A derived idle-after-work is news, not calm: name it finished work
    // rather than repeating the daemon's idle word.
    let word = if sidebar::is_new(row, focused, seen, unseen) {
        "done"
    } else {
        crate::sidebar::shown_state(row)
    };
    // Named as the inbox names it, by its conversation: several tabs of a space run `claude`,
    // and that word alone reads as whichever of them is on screen. A long one gives way to the
    // state and the key.
    let line =
        |name: &str| crate::keys::named(&format!("next: {space}/{name} is {word}  ctrl-a tab"));
    let room = room.saturating_sub(width::width(&line("")));
    Some(line(&sidebar::shorten_middle(
        &sidebar::session_name(row),
        room,
    )))
}

/// The notice in `room` columns. One that ends on the key to press (`…: ctrl-a Q`) keeps the
/// key and gives up the words before it.
fn fit_notice(notice: &str, room: usize) -> String {
    match notice.rsplit_once(": ") {
        Some((words, key)) if width::width(notice) > room && width::width(key) <= 12 => {
            let left = room.saturating_sub(width::width(key) + 3);
            let words = width::text(words, left);
            width::fit(&format!("{}\u{2026}: {key}", words.trim_end()), room)
        }
        _ => width::fit(notice, room),
    }
}

/// What the notice row says while a pane is zoomed: that it is, and the key that shows every
/// pane again.
fn zoomed_note() -> String {
    crate::keys::named("zoomed: ctrl-a z shows every pane")
}

/// Where the keyboard is, for the notice row when nothing is waiting.
///
/// Said rather than left blank. The row exists whether or not there is news, so the calm
/// case gets the one thing worth restating: which space, which tab, and what it is doing.
fn here(frame: &Frame) -> String {
    let space = frame
        .spaces
        .iter()
        .find(|s| Some(s.id) == frame.space)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    match frame.rows.iter().find(|r| r.terminal == frame.focused) {
        Some(row) => {
            let shown = sidebar::shown_state(row);
            let state = if shown == "unknown" {
                String::new()
            } else if row.state == "sleeping" {
                // A slept tab has no screen and takes no keys: name the way
                // out, or the blank pane reads as a hang.
                crate::keys::named(", sleeping  ctrl-a x dismiss")
            } else if sidebar::is_parked(row) {
                crate::keys::named(", saved  ctrl-a P unsave")
            } else {
                format!(", {shown}")
            };
            format!("{space} / {}{state}", crate::palette::label(row))
        }
        None => format!("{space} / nothing open"),
    }
}

/// What the calm row says while no agent runs here: a person who just installed qoop sees a
/// shell and nothing that tells them what to type into it.
pub(crate) const START_AGENT: &str = "type claude or codex here to start an agent";

/// The calm row: [`here`], or [`START_AGENT`] while no agent outside qass is on the list and
/// the keyboard is on a live tab outside qass. A sleeping or missing tab keeps [`here`], which
/// names the way out of a blank pane, and qass's own tab is already an agent.
fn calm(frame: &Frame, watched: &[AgentRow]) -> String {
    let live_tab = watched
        .iter()
        .any(|r| r.terminal == frame.focused && r.state != "sleeping");
    if live_tab && !watched.iter().any(|r| r.agent) {
        return START_AGENT.to_string();
    }
    here(frame)
}

/// The state of the thing the status line is about to name, when something waits.
///
/// The same queue [`triage`] reads, so the colour and the words are about one terminal.
fn waiting(
    rows: &[AgentRow],
    focused: u32,
    seen: &sidebar::Seen,
    unseen: &sidebar::Unseen,
) -> Option<theme::Role> {
    let queue = sidebar::queue(rows, focused, seen, unseen);
    sidebar::urgency_ink(queue, focused, seen, unseen)
}

/// How wide the palette box is: most of the window on a narrow one, a centred
/// card on a wide one.
fn palette_width(cols: u16) -> usize {
    let cols = cols as usize;
    cols.min(60).max(cols.min(20))
}

/// The open palette, painted over the pane and the column.
///
/// One query line, then section headers and rows, scrolled to keep the selection
/// on screen. Every line is padded to the box width so nothing underneath shows
/// through. The selected row is reverse video rather than bracketed, like the
/// status line.
fn paint_palette(frame: &Frame, palette: &Palette, out: &mut String) {
    let cols = frame.cols as usize;
    let lines = frame.lines as usize;
    if cols < 10 || lines < TABS + STATUS + 2 {
        return;
    }
    let entries = palette.items(
        frame.rows,
        frame.spaces,
        frame.focused,
        frame.seen,
        frame.unseen,
    );
    let w = palette_width(frame.cols);
    let left = cols.saturating_sub(w) / 2;
    // What each row is, so the painter can put the same colours on it that the column puts
    // on the same things: a header, a row and which entry it came from.
    enum Kind<'a> {
        Header(&'a str),
        Row(&'a crate::palette::Entry),
        Empty,
    }
    let mut display: Vec<(Kind<'_>, bool)> = Vec::new();
    let mut section = "";
    for (at, entry) in entries.iter().enumerate() {
        if entry.section != section {
            section = entry.section;
            display.push((Kind::Header(section), false));
        }
        display.push((Kind::Row(entry), at == palette.selected));
    }
    if display.is_empty() {
        display.push((Kind::Empty, false));
    }
    // The edges, the query line and the footer, and the entries take what is left.
    let chrome = PALETTE_CHROME;
    let budget = (lines.saturating_sub(TABS + STATUS + chrome))
        .max(1)
        .min(display.len());
    let first = if display.len() <= budget {
        0
    } else {
        let selected_at = display
            .iter()
            .position(|(_, selected)| *selected)
            .unwrap_or(0);
        selected_at
            .saturating_sub(budget.saturating_sub(1))
            .min(display.len() - budget)
    };
    // Centred down the screen as well as across it. Pinned near the top it sat in the
    // corner of a window three times its height, which reads as something that failed to
    // open rather than something waiting to be typed into.
    let height = budget + chrome;
    let top = (lines.saturating_sub(height)) / 2;
    let inner = w.saturating_sub(2);

    // The query, with the prompt in the colour the pane's own prompts are not, so the box
    // says where typing goes. The filters sit at its right, the one in force bright.
    let chips = palette_chips(palette.filter, &palette.query, inner);
    let mut query = format!(
        "{} > {}{}",
        theme::fg(theme::Role::Brand),
        theme::fg(theme::Role::Focused),
        width::fit(
            &palette.query,
            inner.saturating_sub(3 + chips_width(&chips))
        )
    );
    for (i, chip) in chips.iter().enumerate() {
        query.push_str(&theme::fg(if *chip == palette.filter {
            theme::Role::Focused
        } else {
            theme::Role::FaintText
        }));
        query.push_str(chip.name());
        query.push_str(if i + 1 == chips.len() { " " } else { "  " });
    }
    let mut body = vec![query];
    for (kind, selected) in display.iter().skip(first).take(budget) {
        let mut line = String::new();
        match kind {
            Kind::Header(name) => {
                line.push_str(&theme::fg(theme::Role::Title));
                line.push_str(&width::fit(&format!(" {name}"), inner));
            }
            Kind::Empty => {
                line.push_str(&theme::fg(theme::Role::FaintText));
                line.push_str(&width::fit(" no match", inner));
            }
            Kind::Row(entry) => {
                // The same three colours the column uses, for the same three things: the
                // space in its own, the state in its own, and everything else plain. A row
                // that arrives here grey is a row a person has to read to place.
                let base = if *selected {
                    picked(theme::selected())
                } else {
                    theme::fg(theme::Role::Text)
                };
                let state_ink = entry.state.as_deref().map(theme::of);
                let space_ink = entry.space.map(|id| theme::space_in(frame.spaces, id));
                // Cut to the box: on the narrowest windows a state word alone is wider
                // than the room beside its two spaces, and the row ran off the screen.
                let sub = width::text(
                    &entry.sub,
                    width::width(&entry.sub).min(inner.saturating_sub(3)),
                );
                let room = inner.saturating_sub(width::width(&sub) + 3);
                // Too long for the row, the space's name gives way first, behind a `…`:
                // what follows it is a tab's own name, and two tabs of one long named space
                // must still read apart. Whatever is still too long ends in a `…` too.
                let (space, rest) = split_cols(&entry.text, entry.space_len);
                let space = if width::width(&entry.text) > room {
                    let keep = room.saturating_sub(width::width(rest));
                    sidebar::shorten_middle(space, keep.max(entry.space_len.min(PALETTE_SPACE)))
                } else {
                    space.to_string()
                };
                let len = width::width(&space);
                // Composed text, so every space in it is meant: the grid fitter would drop
                // the one after a wide character.
                let head = width::text(
                    &sidebar::shorten_middle(&format!("{space}{rest}"), room),
                    room,
                );
                line.push_str(&base);
                line.push(if *selected { PICK_MARK } else { ' ' });
                line.push(' ');
                match space_ink {
                    Some(ink) if len > 0 && len <= width::width(&head) => {
                        line.push_str(&if *selected {
                            picked(theme::selected_in(ink))
                        } else {
                            theme::fg(ink)
                        });
                        let (lead, tail) = split_cols(&head, len);
                        line.push_str(lead);
                        line.push_str(&base);
                        line.push_str(tail);
                    }
                    _ => line.push_str(&head),
                }
                line.push(' ');
                line.push_str(&match (state_ink, *selected) {
                    (Some(ink), true) => picked(theme::selected_in(ink)),
                    (Some(ink), false) => theme::fg(ink),
                    (None, true) => picked(theme::selected()),
                    (None, false) => theme::fg(theme::Role::FaintText),
                });
                line.push_str(&sub);
                line.push_str(&base);
            }
        }
        body.push(line);
    }
    body.push(hint_line(PALETTE_HINT, inner));
    // The frame, so the box has edges: a floating list with no border is a list that has
    // fallen into whatever is behind it.
    let (rule, title) = spot_inks();
    paint_boxed(out, lines, (left, top, w), "find", (&rule, &title), &body);
}

/// The palette's rows that are not entries: both edges, the query line and the footer.
const PALETTE_CHROME: usize = 4;

/// The keyboard's row in the menu and the find palette leads with this, and is bold on its
/// raised ground, so it reads without colour and apart from the palette's bold headings.
const PICK_MARK: char = '\u{25b8}';

/// The escape of the keyboard's row in the menu and the palette: its own, because
/// [`theme::selected`] also raises the frozen sidebar's picked rows, which keep their look.
fn picked(escape: String) -> String {
    escape + "\x1b[1m"
}

/// The columns a cut space name keeps on a palette row however long the tab's name after it.
const PALETTE_SPACE: usize = 12;

/// `text` split where its columns reach `cols`, not after `cols` characters: counted in
/// characters, a wide space name lost text and pulled the right border two columns in.
fn split_cols(text: &str, cols: usize) -> (&str, &str) {
    let mut used = 0;
    let cut = text
        .char_indices()
        .find_map(|(i, c)| {
            let here = (used >= cols).then_some(i);
            used += width::columns(c);
            here
        })
        .unwrap_or(text.len());
    text.split_at(cut)
}

/// The palette's keys. Tab is the one nobody would guess, so it is said here.
const PALETTE_HINT: &[(&str, &str)] = &[("enter", "go"), ("tab", "filter"), ("esc", "close")];

/// Which filters the query row can name beside a query of this width.
///
/// All of them when they fit. Otherwise the query wins, but the filter in force stays
/// named, or the list would shrink with nothing on screen saying why; under `all` there
/// is nothing to explain, so nothing is shown.
fn palette_chips(filter: Filter, query: &str, inner: usize) -> Vec<Filter> {
    let all = Filter::ORDER.to_vec();
    if 3 + width::width(query) + 1 + chips_width(&all) <= inner {
        all
    } else if filter != Filter::All && 3 + 1 + chips_width(&[filter]) <= inner {
        vec![filter]
    } else {
        Vec::new()
    }
}

/// The columns the named filters take: two spaces between them and one after the last.
fn chips_width(chips: &[Filter]) -> usize {
    if chips.is_empty() {
        return 0;
    }
    chips.iter().map(|c| c.name().len()).sum::<usize>() + 2 * (chips.len() - 1) + 1
}

/// How many section headers the palette will draw, which take rows like anything else.
fn count_headers(frame: &Frame, palette: &Palette) -> usize {
    let entries = palette.items(
        frame.rows,
        frame.spaces,
        frame.focused,
        frame.seen,
        frame.unseen,
    );
    let mut sections = 0;
    let mut section = "";
    for entry in &entries {
        if entry.section != section {
            section = entry.section;
            sections += 1;
        }
    }
    sections
}

/// Where the palette's query line is drawn, so the cursor can be put at the end of it.
fn palette_query_row(lines: u16, rows: usize) -> usize {
    let lines = lines as usize;
    let budget = (lines.saturating_sub(TABS + STATUS + PALETTE_CHROME))
        .max(1)
        .min(rows);
    (lines.saturating_sub(budget + PALETTE_CHROME)) / 2 + 1
}

/// The screen column the cursor sits at, counted from zero, given the row it is on and the
/// grid cell it is in.
///
/// Two conversions, and the old arithmetic got both of them backwards.
///
/// A snapshot row arrives right trimmed, so a cursor to the right of the last printed
/// character is in a cell the string does not contain. Taking that many characters returned
/// fewer, and the cursor landed left of where the person was typing: measured against a
/// `sh` prompt, which prints `"$ "` and arrives as `"$"`, the cursor sat on top of the `$`
/// on every line anybody typed. The cells past the end are spaces the engine dropped, and
/// each of them is one column.
///
/// The other way, the grid's spacer after a wide character is a cell and not a column, so
/// counting it moved the cursor one column right for every wide character on the row.
fn cursor_column(line: &str, cell: usize) -> usize {
    let mut cells = 0;
    let mut cols = 0;
    let mut spacer = false;
    for c in line.chars() {
        if cells == cell {
            break;
        }
        cells += 1;
        if spacer && c == ' ' {
            spacer = false;
            continue;
        }
        spacer = width::columns(c) == 2;
        cols += width::columns(c);
    }
    cols + (cell - cells)
}

/// Where the naming box sits and how its rows fall. Shared by the painter, the cursor and
/// the mouse, so a click and a repaint agree on where each button is.
pub(crate) struct PromptBox {
    /// Zero based screen column of the left edge and row of the top edge, and the width.
    left: usize,
    top: usize,
    w: usize,
    /// With its blank rows and the label over the field, or squeezed into a short window
    /// without them.
    roomy: bool,
    /// The rows a space's settings add under the name: a blank, the colour label, the
    /// swatches and, on a space of another machine, that machine. None when the box is
    /// not a space's or has no room for them, which leaves it the plain rename.
    extra: usize,
}

/// Both edges and eight rows: blank, label, field, underline, note, blank, buttons, blank.
const PROMPT_ROOMY: usize = 10;
/// One swatch: three cells and the blank after it.
const SWATCH_W: usize = 4;
/// The swatch row: a swatch for each space ink, then `[auto]`.
const SWATCHES_W: usize = theme::SPACE_INK_COUNT * SWATCH_W + "[auto]".len();
/// Both edges and the three rows a short window keeps: field, note, buttons.
const PROMPT_TIGHT: usize = 5;

/// What a click on the naming box does: press a key, or pick a colour (`None` is auto).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoxClick {
    Key(u8),
    Pick(Option<u8>),
    /// A connection's row in a space's settings, by its index.
    Row(usize),
}

/// One button of the naming box: zero based row and column, its label, and the key it
/// stands for, which is what a click on it presses.
pub(crate) struct PromptButton {
    row: usize,
    col: usize,
    label: String,
    key: u8,
    primary: bool,
}

impl PromptButton {
    /// Its columns on screen: the label and a cell of padding either side.
    fn width(&self) -> usize {
        width::width(&self.label) + 2
    }
}

impl PromptBox {
    /// In the upper third of the pane, where the eye already is, or `None` on a window
    /// too small for even the tight box.
    pub(crate) fn at(cols: u16, lines: u16, prompt: &crate::run::Prompt) -> Option<Self> {
        let (cols, lines) = (cols as usize, lines as usize);
        let room = lines.saturating_sub(TABS + STATUS);
        let w = cols.min(66);
        // A space's colours, only where the whole row of them fits: a pick nobody can see
        // is not one.
        let extra = if prompt.ink.is_some() {
            3 + usize::from(prompt.machine.is_some())
        } else {
            0
        };
        let extra = if room >= PROMPT_ROOMY + extra && w >= SWATCHES_W + 6 {
            extra
        } else {
            0
        };
        let (roomy, h) = match room {
            _ if cols < 20 => return None,
            r if r >= PROMPT_ROOMY => (true, PROMPT_ROOMY + extra),
            r if r >= PROMPT_TIGHT => (false, PROMPT_TIGHT),
            _ => return None,
        };
        Some(Self {
            left: (cols - w) / 2,
            top: TABS + (room - h) / 3,
            w,
            roomy,
            extra,
        })
    }

    /// Zero based screen row of the swatches, when the box shows them.
    fn swatch_row(&self) -> Option<usize> {
        (self.extra > 0).then_some(self.top + BOX_FIRST_ROW + 7)
    }

    /// The pick a click at the zero based `col` of the swatch row makes, if it lands on one.
    fn swatch_at(&self, col: usize) -> Option<Option<u8>> {
        let at = col.checked_sub(self.field_col())?;
        match at {
            _ if at < theme::SPACE_INK_COUNT * SWATCH_W && at % SWATCH_W < SWATCH_W - 1 => {
                Some(Some((at / SWATCH_W) as u8))
            }
            _ if (theme::SPACE_INK_COUNT * SWATCH_W..SWATCHES_W).contains(&at) => Some(None),
            _ => None,
        }
    }

    /// The blank columns inside each side rule.
    fn pad(&self) -> usize {
        if self.roomy { 2 } else { 1 }
    }

    /// The columns between the paddings: the field, its underline and the buttons row.
    fn span(&self) -> usize {
        self.w - 2 - 2 * self.pad()
    }

    /// Zero based screen column where the field starts.
    fn field_col(&self) -> usize {
        self.left + 1 + self.pad()
    }

    /// Zero based screen row of the typed text.
    fn text_row(&self) -> usize {
        self.top + BOX_FIRST_ROW + if self.roomy { 2 } else { 0 }
    }

    /// The buttons: clear and reset on the left, cancel and the answer on the right, the
    /// answer last where the eye ends. A narrow box drops the left ones first, then
    /// cancel, and never the answer. `skip` is a space's qass skip as the box holds it and
    /// whether the keyboard is on it, which puts a button for turning it over beside the
    /// others, marked `▸` like the colour row while it has the keyboard.
    fn buttons(&self, what: crate::run::Naming, skip: Option<(bool, bool)>) -> Vec<PromptButton> {
        let chip = |label: &str, key: u8, primary: bool| (label.to_string(), key, primary);
        let verb = format!("\u{21b5} {}", what.verb());
        let mut right = vec![chip("esc cancel", 0x1b, false), chip(&verb, b'\r', true)];
        let mut left = vec![chip("^u clear", 0x15, false)];
        if what.resets() {
            left.push(chip("^r reset", 0x12, false));
        }
        // qass's watch as it is now, never the action it would take; tab reaches it.
        if let Some((skipped, on)) = skip {
            let label = if skipped {
                "qass skips"
            } else {
                "qass watches"
            };
            let label = if on {
                format!("\u{25b8} {label}")
            } else {
                label.to_string()
            };
            left.push(chip(&label, crate::run::SKIP_BUTTON, false));
        }
        // A prefix chosen as ctrl-u or ctrl-r is the prefix in here too, so its button
        // would say a key that does something else.
        left.retain(|(_, key, _)| *key != crate::keys::shown_prefix());
        let size = |set: &[(String, u8, bool)]| {
            set.iter().map(|(l, ..)| width::width(l) + 2).sum::<usize>()
                + 2 * set.len().saturating_sub(1)
        };
        let room = self.span();
        if size(&right) > room {
            right.remove(0);
        }
        if size(&left) + 2 + size(&right) > room {
            left.clear();
        }
        let row = self.top + BOX_FIRST_ROW + if self.roomy { 6 + self.extra } else { 2 };
        let mut out = Vec::new();
        for (set, mut col) in [
            (left, self.field_col()),
            (right.clone(), self.field_col() + room - size(&right)),
        ] {
            for (label, key, primary) in set {
                let button = PromptButton {
                    row,
                    col,
                    label,
                    key,
                    primary,
                };
                col += button.width() + 2;
                out.push(button);
            }
        }
        out
    }
}

/// What a click at the zero based `row` and `col` does in the naming box: the key of the
/// button it lands on, or the colour of the swatch.
pub(crate) fn prompt_click(
    cols: u16,
    lines: u16,
    left: usize,
    prompt: &crate::run::Prompt,
    row: usize,
    col: usize,
) -> Option<BoxClick> {
    if let Some(sheet) = Sheet::at(cols, lines, left, prompt) {
        return sheet.click(row, col);
    }
    let b = PromptBox::at(cols, lines, prompt)?;
    if b.swatch_row() == Some(row) {
        return b.swatch_at(col).map(BoxClick::Pick);
    }
    b.buttons(prompt.what, prompt.skip.map(|s| (s.now, prompt.stop == 2)))
        .into_iter()
        .find(|b| b.row == row && (b.col..b.col + b.width()).contains(&col))
        .map(|b| BoxClick::Key(b.key))
}

/// Whether the naming box shows qass's watch button at this size, which is when tab stops on
/// it and space turns it.
pub(crate) fn prompt_watch(
    cols: u16,
    lines: u16,
    left: usize,
    prompt: &crate::run::Prompt,
) -> bool {
    if let Some(sheet) = Sheet::at(cols, lines, left, prompt) {
        return sheet.watch();
    }
    PromptBox::at(cols, lines, prompt).is_some_and(|b| {
        b.buttons(prompt.what, prompt.skip.map(|s| (s.now, prompt.stop == 2)))
            .iter()
            .any(|b| b.key == crate::run::SKIP_BUTTON)
    })
}

/// Whether the naming box shows a space's colours at this size, which is when the arrows
/// pick one.
pub(crate) fn prompt_colours(
    cols: u16,
    lines: u16,
    left: usize,
    prompt: &crate::run::Prompt,
) -> bool {
    prompt_sheet(cols, lines, left, prompt)
        || PromptBox::at(cols, lines, prompt).is_some_and(|b| b.extra > 0)
}

/// The space settings box once it holds the space's connections (`Prompt::conns`): the box
/// a person approved, grown by one section and moved right of the column, as tall as the pane.
/// Name and colour first, then the connections, then how to add one, then the buttons. Under
/// 100 columns it takes the pane whole and gives each connection two rows. Everything is
/// laid out once here, for the paint, a click and the cursor alike, so a click lands only on
/// what was drawn.
pub(crate) struct Sheet {
    x0: usize,
    x1: usize,
    y0: usize,
    narrow: bool,
    /// The body, between the side rules, each row exactly `x1 - x0 - 1` columns.
    rows: Vec<String>,
    /// Zero based screen row of the name.
    text_row: usize,
    /// Zero based screen row and column of the first swatch.
    swatch: (usize, usize),
    /// Each connection on show: its index and the screen rows it takes.
    conns: Vec<(usize, std::ops::Range<usize>)>,
    buttons: Vec<PromptButton>,
}

/// What the settings box says about a connection's problem, in its own words.
const SHEET_EXPIRED: &str = "sign in again on the phone or at qoop.si/connect";

/// One run of text in a role, bold or not.
type Seg = (String, theme::Role, bool);

fn seg(text: impl Into<String>, role: theme::Role) -> Seg {
    (text.into(), role, false)
}

/// Words broken into lines of at most `w` columns; a word longer than that is cut into
/// pieces that fit, never off.
fn wrap_words(text: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        let mut word = word.to_string();
        while width::width(&word) > w {
            let head: String = width::text(&word, w).trim_end().to_string();
            let taken = head.chars().count().max(1);
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(word.chars().take(taken).collect());
            word = word.chars().skip(taken).collect();
        }
        if cur.is_empty() {
            cur = word;
        } else if width::width(&cur) + 1 + width::width(&word) <= w {
            cur.push(' ');
            cur.push_str(&word);
        } else {
            out.push(std::mem::replace(&mut cur, word));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Builds the sheet's body a row at a time.
struct SheetBody {
    inner: usize,
    /// Columns from the left rule to the content.
    off: usize,
    rows: Vec<String>,
}

impl SheetBody {
    /// One row: `indent` columns in from the content's edge, the runs, then blanks. A
    /// highlighted row has the raised background from rule to rule.
    fn row(&self, indent: usize, segs: &[Seg], hl: bool) -> String {
        let ink = |role: theme::Role, bold: bool| {
            let base = if hl {
                theme::selected_in(role)
            } else {
                theme::fg(role)
            };
            if bold { format!("{base}\x1b[1m") } else { base }
        };
        let blank = ink(theme::Role::Text, false);
        let mut out = format!("{}{blank}{}", theme::RESET, " ".repeat(self.off + indent));
        let mut used = self.off + indent;
        for (text, role, bold) in segs {
            let room = self.inner.saturating_sub(used);
            let shown = width::text(text, width::width(text).min(room));
            used += width::width(&shown);
            out.push_str(&ink(*role, *bold));
            out.push_str(&shown);
        }
        out.push_str(&blank);
        out.push_str(&" ".repeat(self.inner.saturating_sub(used)));
        out.push_str(theme::RESET);
        out
    }

    fn push(&mut self, indent: usize, segs: &[Seg]) {
        let row = self.row(indent, segs, false);
        self.rows.push(row);
    }

    fn blank(&mut self) {
        self.push(0, &[]);
    }

    /// Prose, broken into lines of `w` columns at `indent`.
    fn para(&mut self, indent: usize, text: &str, w: usize, role: theme::Role) {
        for line in wrap_words(text, w) {
            self.push(indent, &[seg(line, role)]);
        }
    }
}

/// A name as one shell word: quoted when it holds anything a shell would split or read.
fn shell_word(name: &str) -> String {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:@".contains(c))
    {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "'\\''"))
    }
}

/// The read and write switch, the access it will be saved with in brackets.
fn switch_segs(write: bool) -> Vec<Seg> {
    let (read, write_word) = if write {
        (" read ", "[write]")
    } else {
        ("[read]", " write ")
    };
    vec![
        (
            read.to_string(),
            if write {
                theme::Role::Faint
            } else {
                theme::Role::Text
            },
            !write,
        ),
        (
            write_word.to_string(),
            if write {
                theme::Role::Text
            } else {
                theme::Role::Faint
            },
            write,
        ),
    ]
}

/// A problem `qoop mcp` reported, as the row says it: its mark and word, and the line under it.
/// `machine` is the computer of a remote space, which is the one that saw the problem; a local
/// space says it of this one.
fn health_segs(
    note: Option<qoop_runtime::control::HealthNote>,
    provider: &str,
    space: &str,
    machine: Option<&str>,
) -> (Vec<Seg>, Option<String>) {
    use qoop_runtime::control::Health;
    let Some(note) = note else {
        return (Vec::new(), None);
    };
    match note.state {
        Health::Ready => (Vec::new(), None),
        Health::Unreachable => {
            let zone = qoop_runtime::schedule::system_zone();
            let at = (zone.local)(i64::try_from(note.since).unwrap_or(i64::MAX)).clock();
            let here = match machine {
                Some(machine) => machine,
                None if cfg!(target_os = "macos") => "the Mac",
                None => "this computer",
            };
            (
                vec![seg("\u{25cf} unreachable", theme::Role::Blocked)],
                Some(format!(
                    "{here} could not reach {} at {at}, so agents in {space} get none of its \
                     tools until it answers",
                    crate::run::provider_name(provider)
                )),
            )
        }
        Health::Expired => (
            vec![seg("\u{25c6} expired", theme::Role::FailedText)],
            Some(SHEET_EXPIRED.to_string()),
        ),
    }
}

impl Sheet {
    /// The sheet for this prompt at this size, or `None`: a box that is not a space's
    /// settings, or a window too small for it, which then gets the plain settings box.
    pub(crate) fn at(
        cols: u16,
        lines: u16,
        left: usize,
        prompt: &crate::run::Prompt,
    ) -> Option<Self> {
        let crate::run::Naming::SpaceSettings(_) = prompt.what else {
            return None;
        };
        let pick = prompt.conns.as_ref()?;
        let (cols, lines) = (cols as usize, lines as usize);
        let narrow = cols < 100;
        let (x0, x1, y0, y1) = if narrow {
            (
                left,
                cols.checked_sub(1)?,
                0,
                lines.checked_sub(STATUS + 1)?,
            )
        } else {
            (
                left + 1,
                cols.checked_sub(2)?,
                TABS + 1,
                lines.checked_sub(STATUS + 3)?,
            )
        };
        if x1 < x0 + 40 || y1 < y0 + 12 || SWATCHES_W + 8 > x1 - x0 {
            return None;
        }
        let inner = x1 - x0 - 1;
        let off = if narrow { 1 } else { 2 };
        let iw = inner - 2 * off;
        let height = y1 - y0 - 1;
        // Only a remote space's name carries its machine: a local name may hold a colon itself.
        let name = if prompt.machine.is_some() {
            crate::sidebar::machine_of(&prompt.was).1
        } else {
            prompt.was.as_str()
        };
        let remote = prompt.machine.as_ref().map(|(machine, _)| machine.as_str());
        let stop = prompt.stop;
        let mut b = SheetBody {
            inner,
            off,
            rows: Vec::new(),
        };

        // Name, as the plain box has it, and the note under it only where there is room.
        if !narrow {
            b.blank();
        }
        b.push(0, &[seg(prompt.what.label(), theme::Role::Detail)]);
        let text_row = y0 + 1 + b.rows.len();
        // The name as the machine has it (the machine is on its own line below), broken into
        // lines when it is wider than the field: the first in the field, the rest under its rule.
        let mut held = if prompt.text.is_empty() {
            wrap_words(name, iw - 1).into_iter()
        } else {
            Vec::new().into_iter()
        };
        b.push(
            0,
            &[if prompt.text.is_empty() {
                seg(
                    format!(" {}", held.next().unwrap_or_default()),
                    theme::Role::FaintText,
                )
            } else {
                seg(field_tail(&prompt.text, iw - 1), theme::Role::Focused)
            }],
        );
        b.push(
            0,
            &[seg(
                "\u{2594}".repeat(iw),
                if prompt.text.is_empty() {
                    theme::Role::Rule
                } else {
                    theme::Role::Brand
                },
            )],
        );
        for line in held {
            b.push(0, &[seg(format!(" {line}"), theme::Role::FaintText)]);
        }
        if !narrow {
            let typed = width::width(&prompt.text);
            let limit = prompt.what.limit();
            let note = match stop {
                _ if typed >= limit => "at the limit".to_string(),
                1 => "\u{2190}\u{2192} colour  tab next".to_string(),
                2 => "space turns qass  tab next".to_string(),
                _ => format!("tab colour  {}", prompt.what.note(&prompt.was)),
            };
            let count = if typed > 0 {
                format!("{typed}/{limit}")
            } else {
                String::new()
            };
            let cw = width::width(&count);
            let mut lines = wrap_words(&note, iw.saturating_sub(cw + 1).max(1)).into_iter();
            let first = lines.next().unwrap_or_default();
            let gap = iw.saturating_sub(width::width(&first) + cw);
            b.push(
                0,
                &[
                    seg(first, theme::Role::FaintText),
                    seg(" ".repeat(gap), theme::Role::FaintText),
                    seg(count, theme::Role::FaintText),
                ],
            );
            for line in lines {
                b.push(0, &[seg(line, theme::Role::FaintText)]);
            }
            b.blank();
        }

        // Colour.
        b.push(
            0,
            &[if stop == 1 {
                ("\u{25b8} colour".to_string(), theme::Role::Focused, true)
            } else {
                seg("colour", theme::Role::Detail)
            }],
        );
        let swatch_indent = usize::from(!narrow);
        let swatch = (y0 + 1 + b.rows.len(), x0 + 1 + off + swatch_indent);
        let pad = " ".repeat(off + swatch_indent);
        b.rows
            .push(swatches(prompt.ink.and_then(|p| p.now), &pad, inner));
        if let Some((machine, link)) = &prompt.machine {
            b.rows
                .push(machine_line(machine, *link, &" ".repeat(off), iw, inner));
        }
        b.blank();

        // The connections.
        b.push(
            0,
            &[if stop == 3 {
                (
                    "\u{25b8} connections".to_string(),
                    theme::Role::Focused,
                    true,
                )
            } else {
                seg("connections", theme::Role::Detail)
            }],
        );
        // As the daemon had each when the box opened: the paint, a click and the cursor all
        // read the same layout.
        let now_of = |c: &qoop_runtime::control::SpaceConnection| c.clone();
        let lab = pick
            .rows
            .iter()
            .map(|r| width::width(&r.conn.label))
            .max()
            .unwrap_or(0);
        let prov = pick
            .rows
            .iter()
            .map(|r| width::width(crate::run::provider_name(&r.conn.provider)))
            .max()
            .unwrap_or(0);
        let acc = pick
            .rows
            .iter()
            .map(|r| now_of(&r.conn).account.map_or(0, |a| width::width(&a)))
            .max()
            .unwrap_or(0);
        let (lw, pw, aw) = ((lab + 1).max(9), (prov + 1).max(10), (acc + 1).max(18));
        // One row each where label, provider, account, switch and status fit side by side.
        let one_row = !narrow && 2 + lw + pw + aw + 13 + 3 + 13 <= iw;
        let nlw = (lab + 1).max(7);
        let mut blocks: Vec<Vec<String>> = Vec::new();
        for (i, row) in pick.rows.iter().enumerate() {
            let on = stop == 3 && pick.at == i;
            let conn = now_of(&row.conn);
            let provider = crate::run::provider_name(&conn.provider).to_string();
            let (status, why) = health_segs(conn.health, &conn.provider, name, remote);
            let marker = seg(if on { "\u{25b8} " } else { "  " }, theme::Role::Text);
            let label = |w: usize| (format!("{:<w$}", conn.label), theme::Role::Text, true);
            let removing = vec![
                seg("removes on save", theme::Role::FailedText),
                seg(", x keeps it", theme::Role::FaintText),
            ];
            let mut block = Vec::new();
            if one_row {
                let mut segs = vec![
                    marker,
                    label(lw),
                    seg(format!("{provider:<pw$}"), theme::Role::FaintText),
                    seg(
                        format!("{:<aw$}", conn.account.clone().unwrap_or_default()),
                        theme::Role::FaintText,
                    ),
                ];
                if row.remove {
                    segs.extend(removing);
                } else {
                    segs.extend(switch_segs(row.write));
                    if !status.is_empty() {
                        segs.push(seg("   ", theme::Role::Text));
                        segs.extend(status);
                    }
                }
                block.push(b.row(0, &segs, on));
                if let Some(why) = why.filter(|_| !row.remove) {
                    for line in wrap_words(&why, iw - 11) {
                        block.push(b.row(11, &[seg(line, theme::Role::FaintText)], on));
                    }
                }
            } else {
                let under = 2 + nlw;
                let about = match &conn.account {
                    Some(account) => format!("{provider}, {account}"),
                    None => provider.clone(),
                };
                let mut about = wrap_words(&about, iw - under).into_iter();
                block.push(b.row(
                    0,
                    &[
                        marker,
                        label(nlw),
                        seg(about.next().unwrap_or_default(), theme::Role::FaintText),
                    ],
                    on,
                ));
                for more in about {
                    block.push(b.row(under, &[seg(more, theme::Role::FaintText)], on));
                }
                let room = iw - under;
                let fits =
                    |segs: &[Seg]| segs.iter().map(|s| width::width(&s.0)).sum::<usize>() <= room;
                if row.remove {
                    if fits(&removing) {
                        block.push(b.row(under, &removing, on));
                    } else {
                        block.push(b.row(
                            under,
                            &[seg("removes on save,", theme::Role::FailedText)],
                            on,
                        ));
                        block.push(b.row(under, &[seg("x keeps it", theme::Role::FaintText)], on));
                    }
                } else {
                    let mut segs = switch_segs(row.write);
                    let mut beside = segs.clone();
                    beside.push(seg("  ", theme::Role::Text));
                    beside.extend(status.iter().cloned());
                    if status.is_empty() || fits(&beside) {
                        segs = beside;
                        if status.is_empty() {
                            segs.truncate(2);
                        }
                        block.push(b.row(under, &segs, on));
                    } else {
                        block.push(b.row(under, &segs, on));
                        block.push(b.row(under, &status, on));
                    }
                    // The unreachable line is long and says what the mark already does: kept
                    // to the wide sheet, as drawn.
                    let says = conn
                        .health
                        .is_some_and(|h| h.state == qoop_runtime::control::Health::Expired);
                    if let Some(why) = why.filter(|_| says) {
                        for line in wrap_words(&why, iw - under) {
                            block.push(b.row(under, &[seg(line, theme::Role::FaintText)], on));
                        }
                    }
                }
            }
            blocks.push(block);
        }

        // After the list: how to add one, and with none yet how to connect an account first.
        let mut tail = SheetBody {
            inner,
            off,
            rows: Vec::new(),
        };
        if !pick.kept {
            // A machine whose qoop predates connections lists none because it cannot: nothing
            // can be added to it from here until it is updated. One not connected right now
            // is said as such, since what it runs is not known.
            let down = prompt
                .machine
                .as_ref()
                .is_some_and(|(_, link)| *link != qoop_runtime::control::LinkState::Up);
            let said = if down {
                "that computer is not connected now"
            } else {
                "update qoop on that computer"
            };
            tail.para(1, said, iw - 1, theme::Role::FaintText);
        } else if pick.rows.is_empty() {
            tail.push(1, &[seg("none yet", theme::Role::FaintText)]);
        }
        if pick.kept {
            tail.blank();
            // A remote space's name only means something on its own machine: run here, the
            // command would target a local space of the same name.
            let how = match (remote, narrow) {
                (Some(machine), true) => {
                    format!("add on the phone, or in a terminal on {machine}, outside qoop:")
                }
                (Some(machine), false) => format!(
                    "add a connection on the phone, or in a terminal on {machine}, outside qoop:"
                ),
                (None, true) => "add on the phone, or outside qoop:".to_string(),
                (None, false) => {
                    "add a connection on the phone, or in a terminal outside qoop:".to_string()
                }
            };
            tail.para(0, &how, iw, theme::Role::FaintText);
            tail.para(
                0,
                &format!("qoop connect use <label> --space {}", shell_word(name)),
                iw,
                theme::Role::Text,
            );
        }
        if pick.kept && pick.rows.is_empty() {
            tail.blank();
            tail.para(
                0,
                "to connect a new account first, run",
                iw,
                theme::Role::FaintText,
            );
            tail.push(0, &[seg("qoop connect", theme::Role::Text)]);
        }

        // The buttons' row is the last but one of a wide sheet, the last of a narrow one.
        let foot = if narrow { 1 } else { 2 };
        let room = height.checked_sub(b.rows.len() + tail.rows.len() + foot)?;
        // More connections than rows: the ones around the picked one, with what is above and
        // below said, never cut.
        let total: usize = blocks.iter().map(Vec::len).sum();
        let (from, to) = if total <= room {
            (0, blocks.len())
        } else {
            let room = room.checked_sub(2)?;
            let focus = if stop == 3 { pick.at } else { 0 };
            let (mut from, mut to, mut used) = (focus, focus, 0);
            while to < blocks.len() && used + blocks[to].len() <= room {
                used += blocks[to].len();
                to += 1;
            }
            while from > 0 && used + blocks[from - 1].len() <= room {
                from -= 1;
                used += blocks[from].len();
            }
            if to == from {
                return None;
            }
            (from, to)
        };
        let mut conns = Vec::new();
        if from > 0 {
            b.push(
                2,
                &[seg(format!("\u{2191} {from} more"), theme::Role::FaintText)],
            );
        }
        for (i, block) in blocks.into_iter().enumerate().take(to).skip(from) {
            let start = y0 + 1 + b.rows.len();
            conns.push((i, start..start + block.len()));
            b.rows.extend(block);
        }
        if to < pick.rows.len() {
            b.push(
                2,
                &[seg(
                    format!("\u{2193} {} more", pick.rows.len() - to),
                    theme::Role::FaintText,
                )],
            );
        }
        b.rows.extend(tail.rows);
        while b.rows.len() + foot < height {
            b.blank();
        }

        // The buttons: clear and qass's watch on the left, cancel and save on the right.
        let row = y0 + height + 1 - foot;
        let chip = |label: &str, key: u8, primary: bool| (label.to_string(), key, primary);
        let mut left_set = Vec::new();
        if !narrow {
            left_set.push(chip("^u clear", 0x15, false));
        }
        if let Some(skip) = prompt.skip {
            let word = if skip.now {
                "qass skips"
            } else {
                "qass watches"
            };
            let label = if stop == 2 {
                format!("\u{25b8} {word}")
            } else {
                word.to_string()
            };
            left_set.push(chip(&label, crate::run::SKIP_BUTTON, false));
        }
        left_set.retain(|(_, key, _)| *key != crate::keys::shown_prefix());
        let right_set = vec![
            chip("esc cancel", 0x1b, false),
            chip(&format!("\u{21b5} {}", prompt.what.verb()), b'\r', true),
        ];
        let (gap_left, gap_right, margin) = if narrow { (1, 1, 1) } else { (4, 3, 3) };
        let size = |set: &[(String, u8, bool)], gap: usize| {
            set.iter().map(|(l, ..)| width::width(l) + 2).sum::<usize>()
                + gap * set.len().saturating_sub(1)
        };
        let ix = x0 + 1 + off;
        let right_at = (x1 - margin).checked_sub(size(&right_set, gap_right))?;
        // Short of room, clear goes first, then the watch; never cancel or save.
        if ix + size(&left_set, gap_left) + 1 > right_at {
            left_set.retain(|(_, key, _)| *key != 0x15);
        }
        if ix + size(&left_set, gap_left) + 1 > right_at {
            left_set.clear();
        }
        let mut buttons = Vec::new();
        for (set, mut col, gap) in [(left_set, ix, gap_left), (right_set, right_at, gap_right)] {
            for (label, key, primary) in set {
                let button = PromptButton {
                    row,
                    col,
                    label,
                    key,
                    primary,
                };
                col += button.width() + gap;
                buttons.push(button);
            }
        }
        let mut line = theme::RESET.to_string();
        let mut used = 0;
        for button in &buttons {
            let at = button.col - (x0 + 1);
            line.push_str(&" ".repeat(at - used));
            line.push_str(&theme::button(button.primary));
            line.push_str(&format!(" {} ", button.label));
            line.push_str(theme::RESET);
            used = at + button.width();
        }
        line.push_str(&" ".repeat(inner - used));
        b.rows.push(line);
        if !narrow {
            b.blank();
        }
        Some(Self {
            x0,
            x1,
            y0,
            narrow,
            rows: b.rows,
            text_row,
            swatch,
            conns,
            buttons,
        })
    }

    /// What a click at the zero based `row` and `col` does.
    fn click(&self, row: usize, col: usize) -> Option<BoxClick> {
        if let Some(b) = self
            .buttons
            .iter()
            .find(|b| b.row == row && (b.col..b.col + b.width()).contains(&col))
        {
            return Some(BoxClick::Key(b.key));
        }
        if row == self.swatch.0 {
            let at = col.checked_sub(self.swatch.1)?;
            return match at {
                _ if at < theme::SPACE_INK_COUNT * SWATCH_W && at % SWATCH_W < SWATCH_W - 1 => {
                    Some(BoxClick::Pick(Some((at / SWATCH_W) as u8)))
                }
                _ if (theme::SPACE_INK_COUNT * SWATCH_W..SWATCHES_W).contains(&at) => {
                    Some(BoxClick::Pick(None))
                }
                _ => None,
            };
        }
        (self.x0 < col && col < self.x1)
            .then(|| self.conns.iter().find(|(_, rows)| rows.contains(&row)))
            .flatten()
            .map(|(i, _)| BoxClick::Row(*i))
    }

    /// Where the cursor sits: on the stop that has the keyboard.
    fn cursor(&self, prompt: &crate::run::Prompt) -> (usize, usize) {
        let ix = self.x0 + 1 + if self.narrow { 1 } else { 2 };
        match prompt.stop {
            1 => self.swatch,
            2 => self
                .buttons
                .iter()
                .find(|b| b.key == crate::run::SKIP_BUTTON)
                .map_or((self.text_row, ix), |b| (b.row, b.col)),
            3 => {
                let at = prompt.conns.as_ref().map_or(0, |p| p.at);
                self.conns
                    .iter()
                    .find(|(i, _)| *i == at)
                    .map_or((self.text_row, ix), |(_, rows)| (rows.start, ix))
            }
            _ => {
                let iw = self.x1 - self.x0 - 1 - 2 * (ix - self.x0 - 1);
                let shown = width::width(&field_tail(&prompt.text, iw - 1));
                (self.text_row, ix + shown)
            }
        }
    }

    fn paint(&self, lines: usize, out: &mut String) {
        let (rule, title) = spot_inks();
        paint_boxed(
            out,
            lines,
            (self.x0, self.y0, self.x1 - self.x0 + 1),
            crate::run::Naming::SpaceSettings(0).asks(),
            (&rule, &title),
            &self.rows,
        );
    }

    /// Whether the qass watch button is drawn, which is when tab stops on it.
    fn watch(&self) -> bool {
        self.buttons
            .iter()
            .any(|b| b.key == crate::run::SKIP_BUTTON)
    }
}

/// Whether the space settings box is drawn as the sheet with its connections at this size.
pub(crate) fn prompt_sheet(
    cols: u16,
    lines: u16,
    left: usize,
    prompt: &crate::run::Prompt,
) -> bool {
    Sheet::at(cols, lines, left, prompt).is_some()
}

/// The key row under the sheet: the keys of the stop that has the keyboard.
fn sheet_keys(prompt: &crate::run::Prompt) -> KeyContext {
    let staged_remove = prompt
        .conns
        .as_ref()
        .and_then(|p| p.rows.get(p.at))
        .is_some_and(|r| r.remove);
    match prompt.stop {
        1 => KeyContext::SheetColour,
        2 => KeyContext::SheetWatch,
        3 if staged_remove => KeyContext::SheetKeep,
        3 => KeyContext::SheetList,
        _ => KeyContext::SheetName,
    }
}

/// The zero based row and column of the naming box's button for `key`, for a test to
/// click it.
#[cfg(test)]
pub(crate) fn prompt_button(
    cols: u16,
    lines: u16,
    left: usize,
    prompt: &crate::run::Prompt,
    key: u8,
) -> Option<(usize, usize)> {
    if let Some(sheet) = Sheet::at(cols, lines, left, prompt) {
        return sheet
            .buttons
            .iter()
            .find(|b| b.key == key)
            .map(|b| (b.row, b.col));
    }
    PromptBox::at(cols, lines, prompt)?
        .buttons(prompt.what, prompt.skip.map(|s| (s.now, prompt.stop == 2)))
        .into_iter()
        .find(|b| b.key == key)
        .map(|b| (b.row, b.col))
}

/// The zero based row and column of the swatch for `pick` (`None` is auto), for a test to
/// click it.
#[cfg(test)]
pub(crate) fn prompt_swatch(
    cols: u16,
    lines: u16,
    left: usize,
    prompt: &crate::run::Prompt,
    pick: Option<u8>,
) -> Option<(usize, usize)> {
    let at = pick.map_or(theme::SPACE_INK_COUNT * SWATCH_W, |n| {
        usize::from(n) * SWATCH_W
    });
    if let Some(sheet) = Sheet::at(cols, lines, left, prompt) {
        return Some((sheet.swatch.0, sheet.swatch.1 + at));
    }
    let b = PromptBox::at(cols, lines, prompt)?;
    Some((b.swatch_row()?, b.field_col() + at))
}

/// What fits of `text` in `room` columns: all of it, or its end behind a `…`, so the
/// letter being typed is always the one on screen and the cursor never lands on it.
fn field_tail(text: &str, room: usize) -> String {
    if width::width(text) <= room {
        return text.to_string();
    }
    let mut kept = Vec::new();
    let mut used = 1;
    for c in text.chars().rev() {
        let w = width::columns(c);
        if used + w > room {
            break;
        }
        used += w;
        kept.push(c);
    }
    std::iter::once('\u{2026}')
        .chain(kept.into_iter().rev())
        .collect()
}

/// The naming box, painted over the upper middle of the screen.
///
/// A form: what is asked on the edge, a label over the field, the answer on an underline,
/// a note under it saying what an empty answer does, and buttons for the keys. A rename
/// opens empty over the name it has, shown faint, so a new name is typed straight in.
/// In the middle of the pane rather than in the column, because it is a question about
/// something that is about to exist and has no row of its own to sit in yet.
fn paint_prompt(frame: &Frame, prompt: &crate::run::Prompt, out: &mut String) {
    let left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
    if let Some(sheet) = Sheet::at(frame.cols, frame.lines, left, prompt) {
        sheet.paint(frame.lines as usize, out);
        return;
    }
    let Some(b) = PromptBox::at(frame.cols, frame.lines, prompt) else {
        return;
    };
    let inner = b.w - 2;
    let span = b.span();
    let pad = " ".repeat(b.pad());
    let tail = " ".repeat(b.pad());
    // One row: the padding, `text` (at most `span` columns) in its ink, then blanks. Text,
    // not a grid row, so a space after a wide character is a space.
    let row = |text: &str, ink: &str| {
        format!(
            "{}{pad}{ink}{}{}{tail}",
            theme::RESET,
            width::text(text, span),
            theme::RESET
        )
    };
    let limit = prompt.what.limit();
    let typed = width::width(&prompt.text);
    let field = if prompt.text.is_empty() {
        // The cursor's cell, then the name it has, faint.
        row(
            &format!(" {}", prompt.was),
            &theme::fg(theme::Role::FaintText),
        )
    } else {
        row(
            &field_tail(&prompt.text, span - 1),
            &theme::fg(theme::Role::Focused),
        )
    };
    let underline = row(
        &"\u{2594}".repeat(span),
        &theme::fg(if prompt.text.is_empty() {
            theme::Role::Rule
        } else {
            theme::Role::Brand
        }),
    );
    // What empty does, or at the limit that typing has stopped, and the count on the right
    // once anything is typed.
    let full = typed >= limit;
    let count = if typed > 0 {
        format!("{typed}/{limit}")
    } else {
        String::new()
    };
    // A space's box with its colours names the stops' keys where the keyboard is.
    let (said, said_ink) = match (full, b.extra > 0, prompt.stop) {
        (true, ..) => ("at the limit".to_string(), theme::Role::Brand),
        (false, true, 1) => (
            "\u{2190}\u{2192} colour  tab next".to_string(),
            theme::Role::FaintText,
        ),
        (false, true, 2) => (
            "space turns qass  tab next".to_string(),
            theme::Role::FaintText,
        ),
        (false, true, _) => (
            // The key first: a long name cuts the note, never the way to the colour.
            format!("tab colour  {}", prompt.what.note(&prompt.was)),
            theme::Role::FaintText,
        ),
        _ => (prompt.what.note(&prompt.was), theme::Role::FaintText),
    };
    let note = format!(
        "{}{pad}{}{}{}{count}{}{tail}",
        theme::RESET,
        theme::fg(said_ink),
        width::text(&said, span - count.len()),
        theme::fg(if full {
            theme::Role::Brand
        } else {
            theme::Role::FaintText
        }),
        theme::RESET
    );
    let mut buttons = theme::RESET.to_string();
    let mut used = 0;
    for button in b.buttons(prompt.what, prompt.skip.map(|s| (s.now, prompt.stop == 2))) {
        let at = button.col - (b.left + 1);
        buttons.push_str(&" ".repeat(at - used));
        buttons.push_str(&theme::button(button.primary));
        buttons.push_str(&format!(" {} ", button.label));
        buttons.push_str(theme::RESET);
        used = at + button.width();
    }
    buttons.push_str(&" ".repeat(inner - used));
    let blank = " ".repeat(inner);
    let body: Vec<String> = if b.roomy {
        let mut body = vec![
            blank.clone(),
            row(prompt.what.label(), &theme::fg(theme::Role::Detail)),
            field,
            underline,
            note,
        ];
        if b.extra > 0 {
            body.push(blank.clone());
            body.push(if prompt.stop == 1 {
                row(
                    "\u{25b8} colour",
                    &format!("{}\x1b[1m", theme::fg(theme::Role::Focused)),
                )
            } else {
                row("colour", &theme::fg(theme::Role::Detail))
            });
            body.push(swatches(prompt.ink.and_then(|pick| pick.now), &pad, inner));
            if let Some((machine, link)) = &prompt.machine {
                body.push(machine_line(machine, *link, &pad, span, inner));
            }
        }
        body.extend([blank.clone(), buttons, blank]);
        body
    } else {
        vec![field, note, buttons]
    };
    // A space's box with no room for its colours is the plain rename, and says so.
    let asks = match prompt.what {
        crate::run::Naming::SpaceSettings(_) if b.extra == 0 => "rename this space",
        what => what.asks(),
    };
    let (rule, title) = spot_inks();
    paint_boxed(
        out,
        frame.lines as usize,
        (b.left, b.top, b.w),
        asks,
        (&rule, &title),
        &body,
    );
}

/// The swatch row: each space ink with its number on it, the pick in brackets, then
/// `auto`, the colour the space's id gives it. `inner` columns wide.
fn swatches(pick: Option<u8>, pad: &str, inner: usize) -> String {
    let mut line = format!("{}{pad}", theme::RESET);
    for n in 0..theme::SPACE_INK_COUNT as u8 {
        let (open, shut) = if pick == Some(n) {
            ('[', ']')
        } else {
            (' ', ' ')
        };
        line.push_str(&format!(
            "{}{open}{}{shut}{} ",
            theme::swatch(usize::from(n)),
            n + 1,
            theme::RESET
        ));
    }
    let (auto, ink) = if pick.is_none() {
        ("[auto]", theme::Role::Text)
    } else {
        (" auto ", theme::Role::FaintText)
    };
    line.push_str(&format!("{}{auto}{}", theme::fg(ink), theme::RESET));
    line.push_str(&" ".repeat(inner - pad.len() - SWATCHES_W));
    line
}

/// `computer  <name> · connected`: where a remote space lives and how it is reached, in the
/// same inks as the rule's machine chip.
fn machine_line(
    machine: &str,
    link: qoop_runtime::control::LinkState,
    pad: &str,
    span: usize,
    inner: usize,
) -> String {
    use qoop_runtime::control::LinkState;
    let word = match link {
        LinkState::Up => "connected",
        LinkState::Parked => "resting",
        LinkState::Down => "offline",
    };
    let lead = "computer  ";
    let tail = format!(" \u{b7} {word}");
    let room = span.saturating_sub(lead.len() + width::width(&tail));
    let name = width::text(machine, width::width(machine).min(room));
    let used = lead.len() + width::width(&name) + width::width(&tail);
    format!(
        "{}{pad}{}{lead}{}{name}{} \u{b7} {}{word}{}{}",
        theme::RESET,
        theme::fg(theme::Role::Detail),
        theme::fg(theme::Role::Text),
        theme::fg(theme::Role::FaintText),
        theme::fg(theme::link_ink(link)),
        theme::RESET,
        " ".repeat(inner - pad.len() - used),
    )
}

/// How many menu rows show in a window `lines` tall: the two borders, the hint row and a
/// line above and below the box take five, so a long list scrolls rather than the box
/// running off the screen or not drawing at all.
pub(crate) fn menu_shown(lines: usize, rows: usize) -> usize {
    rows.min(lines.saturating_sub(5)).max(1)
}

/// The first of `rows` on show when `shown` fit and `selected` is picked: the list scrolls
/// as the pick moves past its last row, so the pick is always in view.
pub(crate) fn menu_first(rows: usize, shown: usize, selected: usize) -> usize {
    selected
        .saturating_add(1)
        .saturating_sub(shown)
        .min(rows.saturating_sub(shown))
}

/// The rows the menu draws, by index: the blanks between groups only while every row and blank
/// fit the window, so a short window scrolls through choices and not through gaps.
pub(crate) fn menu_drawn(lines: usize, rows: &[(String, String)]) -> Vec<usize> {
    let all = rows.len() <= lines.saturating_sub(5);
    (0..rows.len())
        .filter(|&i| all || !rows[i].0.is_empty())
        .collect()
}

/// Where the centred menu box sits: left, top, width and height in cells.
///
/// Zero based, like the painter counts. The height covers both borders (the title sits
/// in the top one), one row per menu entry and one hint row. Shared with hit testing,
/// so a click and a repaint agree on which row is which and a second copy of
/// this arithmetic cannot drift.
pub(crate) fn menu_rect(
    cols: u16,
    lines: u16,
    rows: &[(String, String)],
    title: &str,
) -> Option<(usize, usize, usize, usize)> {
    let cols = cols as usize;
    let lines = lines as usize;
    let (max_name, max_key) = rows.iter().fold((0, 0), |(n, k), (name, right)| {
        let keypart = if right.is_empty() {
            0
        } else {
            width::width(right)
        };
        (n.max(width::width(name)), k.max(keypart))
    });
    // The marker's column and a space before every name, so the picked row never shifts.
    let inner = (2 + max_name + 1 + max_key)
        // The title is cut to the box when painted, so it never keeps the menu from showing.
        .max((width::width(title.trim()) + 4).min(cols.saturating_sub(4)))
        .max(footer_width(MENU_HINT));
    let w = inner + 2;
    let height = menu_shown(lines, menu_drawn(lines, rows).len()) + 3;
    if cols < w + 2 || lines < height + 2 {
        return None;
    }
    let left = cols.saturating_sub(w) / 2;
    let top = lines.saturating_sub(height) / 2;
    Some((left, top, w, height))
}

/// Which menu row a one based screen position lands on, if it lands on one, with
/// `selected` picked: the rows on show are the ones the painter drew for that pick.
pub(crate) fn menu_row_at(
    cols: u16,
    lines: u16,
    rows: &[(String, String)],
    title: &str,
    selected: usize,
    (row, col): (u16, u16),
) -> Option<usize> {
    let (left, top, w, height) = menu_rect(cols, lines, rows, title)?;
    let r = (row as usize).checked_sub(1)?;
    let c = (col as usize).checked_sub(1)?;
    if c < left || c >= left + w || r < top || r >= top + height {
        return None;
    }
    let shown = height - 3;
    let line = r.checked_sub(top + BOX_FIRST_ROW)?;
    let drawn = menu_drawn(lines as usize, rows);
    let pick = drawn.iter().position(|&i| i == selected).unwrap_or(0);
    let at = menu_first(drawn.len(), shown, pick) + line;
    drawn.get(at).copied().filter(|_| line < shown)
}

/// The menu's keys, said once for the box and for the width it needs.
const MENU_HINT: &[(&str, &str)] = &[("j k", "move"), ("enter", "choose"), ("esc", "close")];

/// The agents list is searched by typing, so its letters are never moves; the arrows are.
const AGENTS_HINT: &[(&str, &str)] = &[("type", "find"), ("enter", "choose"), ("esc", "close")];

/// The menu, centred over the pane like the palette.
///
/// It used to sit low over the left column, above the row it was opened from,
/// where it covered the spaces list and read as a glitch of the column rather
/// than a choice. A short list opened from a word at the foot of the column is
/// still a modal choice, so it gets the modal treatment: centred, with a title
/// and a hint row, painted last over everything except the read only overlay.
fn paint_menu(frame: &Frame, selected: usize, kind: &crate::run::MenuKind, out: &mut String) {
    let rows = crate::run::menu_rows(kind);
    let title = crate::run::menu_title(kind);
    let Some((left, top, w, height)) = menu_rect(frame.cols, frame.lines, &rows, &title) else {
        return;
    };
    let inner = w.saturating_sub(2);
    let shown = height - 3;
    let drawn = menu_drawn(frame.lines as usize, &rows);
    let pick = drawn.iter().position(|&i| i == selected).unwrap_or(0);
    let mut body: Vec<String> = drawn
        .iter()
        .skip(menu_first(drawn.len(), shown, pick))
        .take(shown)
        .map(|&i| {
            let (name, keypart) = &rows[i];
            let (ink, lead) = if i == selected {
                (picked(theme::selected()), PICK_MARK)
            } else {
                (theme::fg(theme::Role::Text), ' ')
            };
            // The name on the left, its key or its state on the right: the main menu
            // teaches the shortcut each row replaces, so the next visit skips it.
            let gap = inner.saturating_sub(2 + width::width(name) + width::width(keypart));
            let cell = format!("{lead} {name}{}{keypart}", " ".repeat(gap));
            format!("{ink}{}", width::fit(&cell, inner))
        })
        .collect();
    let hint = if matches!(kind, crate::run::MenuKind::Agents { .. }) {
        AGENTS_HINT
    } else {
        MENU_HINT
    };
    body.push(hint_line(hint, inner));
    let (rule, ink) = spot_inks();
    // The title names what is open, the way the palette names its query.
    paint_boxed(
        out,
        frame.lines as usize,
        (left, top, w),
        &title,
        (&rule, &ink),
        &body,
    );
}

/// A read only overlay: the keys. Answers where the cursor goes while they are searched.
fn paint_reading(
    frame: &Frame,
    reading: crate::run::Reading,
    out: &mut String,
) -> Option<(usize, usize)> {
    match reading {
        crate::run::Reading::Keybinds => {
            paint_keys(frame, frame.chrome.keys_query, frame.chrome.keys_page, out)
        }
    }
}

/// One group of the keys overlay: its name, which ink of the space wheel tells it apart,
/// and each key with what it does.
type KeyGroup = (&'static str, usize, &'static [(&'static str, &'static str)]);

/// Every key, grouped the way a person looks for one. The keys are what follows `ctrl-a`,
/// which the box's title says once; copy mode's and the mouse's say where they work.
/// Short on purpose: three columns of these fit an 80 by 24 window, which is where a person
/// who does not know the keys yet is most likely to be.
pub(crate) const KEY_GROUPS: &[KeyGroup] = &[
    (
        "tab",
        3,
        &[
            ("n/p", "next, prev"),
            ("1..9", "go to tab"),
            ("c", "new tab"),
            ("r", "rename tab"),
            ("x/P", "close, save"),
            // On qass's tab `T` folds the board, which closes the right column (the key row says
            // `column` there); a longer word does not fit the box at 80 by 24.
            ("i/T", "questions, fold"),
        ],
    ),
    (
        "space",
        4,
        &[
            ("s/S", "next, prev"),
            ("w", "new space"),
            ("W", "close empty"),
            ("R", "settings"),
            ("Q/C", "qass, schedules"),
            ("Z", "sleep, wake"),
            ("f", "fold"),
            ("g", "tree/priority"),
            ("a", "agents column"),
        ],
    ),
    (
        "pane",
        1,
        &[
            ("v/-", "split beside, below"),
            ("H/J/K/L", "focus side"),
            ("o", "next pane"),
            ("z/t", "zoom, chat"),
            ("enter", "open chat step"),
            ("X", "back to a tab"),
            ("e =", "resize, equalize"),
        ],
    ),
    (
        "copy mode",
        0,
        &[
            ("[", "start, then:"),
            ("hjkl", "move"),
            ("w b e", "by word"),
            ("g G", "top, bottom"),
            ("^u ^d", "half page"),
            ("v V y", "select, copy"),
            ("/ ? n N", "search"),
            ("q esc", "leave"),
        ],
    ),
    (
        "general",
        5,
        &[
            ("space", "find"),
            ("tab", "needs you"),
            ("m", "menu"),
            ("M", "last answer"),
            ("F", "focus view"),
            ("b", "fold column"),
            ("d", "detach, ^q"),
            ("U", "update"),
            ("l", "repaint"),
            ("?", "this list"),
        ],
    ),
    // The mouse is not a key, and it is the part of this a person is least likely to
    // guess: an interface that takes the mouse has taken their terminal's own selection
    // with it, so it owes them these lines.
    (
        "mouse",
        2,
        &[
            ("click", "focus, open"),
            ("drag", "select"),
            ("drag rule", "resize"),
            ("wheel", "scroll"),
            ("shift-drag", "over apps"),
        ],
    ),
];

/// Which groups stand side by side, widest first: the first that fits the window is used.
/// Always every group, so a search empties rows and never moves the box.
const KEY_COLUMNS: [&[&[usize]]; 3] = [
    &[&[0, 1], &[2, 3], &[4, 5]],
    &[&[0, 1, 2], &[3, 4, 5]],
    &[&[0, 1, 2, 3, 4, 5]],
];

const KEYS_HINT: &[(&str, &str)] = &[("/", "search"), ("esc", "close")];
const KEYS_PAGED_HINT: &[(&str, &str)] = &[("j k", "more"), ("/", "search"), ("esc", "close")];

/// The widest key in groups `ids`.
fn key_w(ids: &[usize]) -> usize {
    ids.iter()
        .flat_map(|i| KEY_GROUPS[*i].2.iter())
        .map(|(key, _)| width::width(key))
        .max()
        .unwrap_or(0)
}

/// The columns a column of groups `ids` takes: its widest key and word, or its widest name.
fn cell_w(ids: &[usize]) -> usize {
    let words = ids
        .iter()
        .flat_map(|i| KEY_GROUPS[*i].2.iter())
        .map(|(_, word)| width::width(word))
        .max()
        .unwrap_or(0);
    let names = ids
        .iter()
        .map(|i| width::width(KEY_GROUPS[*i].0))
        .max()
        .unwrap_or(0);
    (1 + key_w(ids) + 1 + words).max(1 + names)
}

/// The columns a layout of the keys box takes inside its edges.
fn keys_wanted(columns: &[&[usize]]) -> usize {
    columns.iter().map(|ids| cell_w(ids)).sum::<usize>() + 2 * (columns.len() - 1) + 1
}

/// The keys box's layout in a window `cols` wide: the widest that fits, or one column cut to
/// the window.
fn key_columns(cols: u16) -> &'static [&'static [usize]] {
    let room = (cols as usize).saturating_sub(2);
    KEY_COLUMNS
        .iter()
        .find(|columns| keys_wanted(columns) <= room)
        .unwrap_or(&KEY_COLUMNS[2])
}

/// The rows the tallest column of a layout takes, every group drawn: a search empties rows
/// and never moves the box.
fn keys_height(columns: &[&[usize]]) -> usize {
    let full = |ids: &[usize]| {
        ids.iter()
            .map(|i| 1 + KEY_GROUPS[*i].2.len())
            .sum::<usize>()
            + ids.len()
            - 1
    };
    columns.iter().map(|ids| full(ids)).max().unwrap_or(0)
}

/// How many pages the keys box turns through in a window `cols x lines`: one when it fits.
pub(crate) fn keys_pages(cols: u16, lines: u16) -> usize {
    let fit = box_rows(lines as usize).saturating_sub(1).max(1);
    keys_height(key_columns(cols)).div_ceil(fit).max(1)
}

/// The keys overlay: the groups in columns, filtered by the search when one is typed.
/// Answers where the cursor goes while searching.
fn paint_keys(
    frame: &Frame,
    query: Option<&str>,
    page: usize,
    out: &mut String,
) -> Option<(usize, usize)> {
    let title = crate::keys::named("keys, after ctrl-a");
    let columns = key_columns(frame.cols);
    let inner = box_inner(frame, keys_wanted(columns), &title);
    if inner < 4 {
        return None;
    }
    let cells: Vec<usize> = if columns.len() == 1 {
        vec![inner - 1]
    } else {
        columns.iter().map(|ids| cell_w(ids)).collect()
    };

    let needle = query.unwrap_or("").to_lowercase();
    let height = keys_height(columns);
    let painted: Vec<Vec<String>> = columns
        .iter()
        .zip(&cells)
        .map(|(ids, &cell)| {
            let mut rows = Vec::new();
            for &i in *ids {
                let (name, ink, keys) = KEY_GROUPS[i];
                let whole = name.contains(&needle);
                let shown: Vec<_> = keys
                    .iter()
                    .filter(|(key, word)| {
                        whole
                            || key.to_lowercase().contains(&needle)
                            || word.to_lowercase().contains(&needle)
                    })
                    .collect();
                if shown.is_empty() {
                    continue;
                }
                if !rows.is_empty() {
                    rows.push(" ".repeat(cell));
                }
                rows.push(format!(
                    "{}{}",
                    theme::fg(theme::Role::Space(ink)),
                    width::fit(&format!(" {name}"), cell)
                ));
                let kw = key_w(ids).min(cell.saturating_sub(2));
                for (key, word) in shown {
                    rows.push(key_cell(key, word, kw, cell, &needle));
                }
            }
            rows.resize(height, " ".repeat(cell));
            rows
        })
        .collect();
    let mut body: Vec<String> = (0..height)
        .map(|row| {
            let mut line = String::new();
            for (i, column) in painted.iter().enumerate() {
                if i > 0 {
                    line.push_str("  ");
                }
                line.push_str(&column[row]);
            }
            line.push(' ');
            line
        })
        .collect();
    // Taller than the window: a page of what fits, `j k` to the others, which the footer
    // names.
    let lines = frame.lines as usize;
    let fit = box_rows(lines).saturating_sub(1);
    let paged = body.len() > fit;
    if paged && fit > 0 {
        let pages = body.len().div_ceil(fit);
        let start = (page.min(pages - 1) * fit).min(body.len() - fit);
        body = body.split_off(start);
    }
    body.truncate(fit);
    let (footer, typed_at) = match query {
        Some(query) => {
            // ` / query  esc clear`, the query cut to what is left of the row.
            let room = inner.saturating_sub(3 + "  esc clear".len() + 1);
            // Built here and not by `hint_line`: the query is not a key and a word.
            let shown = width::text(query, width::width(query).min(room));
            let plain = 3 + width::width(&shown) + "  esc clear".len();
            if plain > inner {
                // Too narrow for the words: the query alone, cut to the box.
                let row = format!(
                    "{}{}",
                    theme::fg(theme::Role::Text),
                    width::fit(&format!(" / {shown}"), inner)
                );
                (row, Some((3 + width::width(&shown)).min(inner - 1)))
            } else {
                (
                    format!(
                        "{} {}/ {}{shown}{}  {}esc{} clear{}",
                        theme::fg(theme::Role::FaintText),
                        theme::fg(theme::Role::Focused),
                        theme::fg(theme::Role::Text),
                        theme::fg(theme::Role::FaintText),
                        theme::fg(theme::Role::Focused),
                        theme::fg(theme::Role::FaintText),
                        " ".repeat(inner.saturating_sub(plain))
                    ),
                    Some(3 + width::width(&shown)),
                )
            }
        }
        None if paged => (hint_line(KEYS_PAGED_HINT, inner), None),
        None => (hint_line(KEYS_HINT, inner), None),
    };
    body.push(footer);
    let (left, top) = paint_box(frame, &title, inner, &body, out)?;
    typed_at.map(|col| (top + BOX_FIRST_ROW + body.len() - 1, left + 1 + col))
}

/// One key of the keys overlay, `cell` columns: the key bright, what it does faint, and the
/// part of that the search matched underlined.
fn key_cell(key: &str, word: &str, kw: usize, cell: usize, needle: &str) -> String {
    let key = width::text(key, kw);
    let room = cell.saturating_sub(kw + 2);
    let word = width::text(word, width::width(word).min(room));
    let word = word.trim_end();
    let pad = " ".repeat(room.saturating_sub(width::width(word)));
    let faint = theme::fg(theme::Role::FaintText);
    let marked = match word.to_lowercase().find(needle) {
        Some(at) if !needle.is_empty() && word.is_ascii() => format!(
            "{}\x1b[4m{}\x1b[24m{}",
            &word[..at],
            &word[at..at + needle.len()],
            &word[at + needle.len()..]
        ),
        _ => word.to_string(),
    };
    format!(
        "{faint} {}{key}{faint} {marked}{pad}",
        theme::fg(theme::Role::Focused)
    )
}

/// The inner width of a box whose rows need `content` columns, with this title on its
/// edge, on this window.
fn box_inner(frame: &Frame, content: usize, title: &str) -> usize {
    content
        .max(width::width(title.trim()) + 4)
        .min((frame.cols as usize).saturating_sub(2))
}

/// The rows a box can hold between the tab bar and the foot, edges not counted.
fn box_rows(lines: usize) -> usize {
    lines.saturating_sub(BOX_TOP + STATUS + 2)
}

/// The first row an overlay box may take: under the tab bar's names. It may cover the
/// folders under them, which a modal box has no use for, so the keys still fit an 80 by 24
/// window.
const BOX_TOP: usize = 1;

/// A bordered box in the middle of the screen: `rows` already styled to `inner` columns,
/// clipped to the window. Answers where its top left corner went.
fn paint_box(
    frame: &Frame,
    title: &str,
    inner: usize,
    rows: &[String],
    out: &mut String,
) -> Option<(usize, usize)> {
    let cols = frame.cols as usize;
    let lines = frame.lines as usize;
    let w = inner + 2;
    // Clipped to the window rather than skipped: skipping painted nothing while the
    // overlay still took the next key, which read as a frozen screen. Between the tab bar's
    // names and the two rows at the foot, which keep saying what is going on.
    let rows = &rows[..rows.len().min(box_rows(lines))];
    if rows.is_empty() || w < 6 {
        return None;
    }
    let left = cols.saturating_sub(w) / 2;
    let top = (lines.saturating_sub(rows.len() + 2) / 2)
        .max(BOX_TOP)
        .min(lines.saturating_sub(STATUS + rows.len() + 2));
    let (rule, ink) = spot_inks();
    paint_boxed(out, lines, (left, top, w), title, (&rule, &ink), rows);
    Some((left, top))
}

/// Resize mode's keys, for the notice row.
pub(crate) const RESIZE_HINT: &[(&str, &str)] = &[
    ("hjkl", "move 5%"),
    ("HJKL", "20%"),
    ("=", "equalize"),
    ("esc", "done"),
];

/// The agents column's keys while the keyboard has it, for the notice row.
pub(crate) const SIDE_HINT: &[(&str, &str)] = &[
    ("j/k", "move"),
    ("enter", "open"),
    ("/", "search"),
    ("s", "sleep"),
    ("S", "all"),
    ("w", "wake"),
    ("n", "new"),
    ("x", "close"),
    ("f", "fold"),
    ("q", "back"),
];

/// The same while the search chip has the typing.
pub(crate) const SEARCH_HINT: &[(&str, &str)] =
    &[("type", "filter"), ("enter", "pick"), ("esc", "clear")];

/// Copy mode's keys, for the notice row while it has nothing else to say.
pub(crate) const COPY_HINT: &[(&str, &str)] = &[
    ("hjkl", "move"),
    ("w b e", "words"),
    ("/ ?", "search"),
    ("n N", "again"),
    ("v V", "select"),
    ("y", "copy"),
    ("q", "quit"),
];

/// A mode on the notice row: its name in the brand colour, the one mode colour, then its
/// keys the way the key row says them, or what it has to say instead when `keys` is empty.
fn mode_row(word: &str, keys: &[(&str, &str)], said: &str, cols: usize) -> String {
    let mut out = format!("{} {word}", theme::status_in(theme::Role::BrandText));
    let mut used = 1 + width::width(word);
    if keys.is_empty() {
        let text = width::fit(&format!("  {said}"), cols.saturating_sub(used));
        used += width::width(&text);
        out.push_str(&theme::status());
        out.push_str(&text);
    }
    for (key, what) in keys {
        let wide = 3 + width::width(key) + width::width(what);
        if used + wide > cols {
            break;
        }
        used += wide;
        out.push_str(&theme::status());
        out.push_str("  ");
        out.push_str(&theme::status_key());
        out.push_str(key);
        out.push_str(&theme::status());
        out.push(' ');
        out.push_str(what);
    }
    out.push_str(&theme::status());
    out.push_str(&" ".repeat(cols.saturating_sub(used)));
    out
}

/// Whether the box asking about closing `terminal` fits this window, so the notice row
/// can leave the question to it.
fn confirm_fits(frame: &Frame, terminal: u32) -> bool {
    frame.cols >= 24
        && frame.lines as usize >= TABS + STATUS + 5
        && frame.rows.iter().any(|r| r.terminal == terminal)
}

/// A carried row: the rectangle it would take over a pane, then its chip beside the pointer.
///
/// The chip sits two columns right of the pointer so the pointer never hides its mark, and
/// is pulled back inside the screen and above the notice row, which says the same thing in
/// words.
fn paint_drag(frame: &Frame, drag: &DragPaint, out: &mut String) {
    let (cols, lines) = (frame.cols as usize, frame.lines as usize);
    if let Some((top, left, rows, wide)) = drag.outline.filter(|o| o.2 >= 2 && o.3 >= 2) {
        out.push_str(&theme::fg(theme::Role::Text));
        let inner = "\u{2500}".repeat(wide - 2);
        out.push_str(&at(top, left));
        out.push_str(&format!("\u{256d}{inner}\u{256e}"));
        for row in top + 1..top + rows - 1 {
            out.push_str(&at(row, left));
            out.push('\u{2502}');
            out.push_str(&at(row, left + wide - 1));
            out.push('\u{2502}');
        }
        out.push_str(&at(top + rows - 1, left));
        out.push_str(&format!("\u{2570}{inner}\u{256f}"));
        out.push_str(theme::RESET);
    }
    let (mark, role, name) = &drag.chip;
    // A file dragged in from outside has an outline and nothing riding beside the pointer.
    if name.is_empty() {
        return;
    }
    let text_cols = 1 + width::width(mark) + width::width(name) + 1;
    if text_cols > cols || lines <= STATUS {
        return;
    }
    let row = (drag.pointer.0 as usize).clamp(1, lines - STATUS);
    let col = (drag.pointer.1 as usize + 2).clamp(1, cols + 1 - text_cols);
    out.push_str(&at(row, col));
    out.push_str(&theme::selected_in(*role));
    out.push(' ');
    out.push_str(mark);
    out.push_str(&theme::selected_in(theme::Role::Focused));
    out.push_str(name);
    out.push(' ');
    out.push_str(theme::RESET);
}

/// A small confirmation over the pane ("copied ..."), the same box every overlay
/// goes through, drawn just above the status rows and centred. One row, no title:
/// it confirms and goes, and a bigger box would be in the way of the text it
/// just took.
fn paint_toast(frame: &Frame, toast: &str, out: &mut String) {
    let cols = frame.cols as usize;
    let lines = frame.lines as usize;
    // Cut to the window rather than skipped: a toast that never draws still owns
    // its clock, and the next copy would reuse a standing one.
    let clean = width::text(toast, width::width(toast));
    let inner = width::width(&clean).min(cols.saturating_sub(6)).max(1);
    let shown = width::fit(&clean, inner);
    let styled = format!(
        "{}{}",
        theme::fg(theme::Role::Focused),
        width::fit(&shown, inner)
    );
    let rows = vec![styled];
    let w = inner + 2;
    if lines <= STATUS + 3 || w >= cols {
        return;
    }
    let left = cols.saturating_sub(w) / 2;
    let top = lines.saturating_sub(STATUS + 3);
    let (rule, ink) = spot_inks();
    paint_boxed(out, lines, (left, top, w), "", (&rule, &ink), &rows);
}

/// Asking before a busy agent is closed: the only box in the colour that says work can be
/// lost, what it is and what it is doing, and the one key that closes it.
fn paint_confirm(frame: &Frame, terminal: u32, out: &mut String) {
    let Some(row) = frame.rows.iter().find(|r| r.terminal == terminal) else {
        return;
    };
    let program = crate::tabs::called(row).unwrap_or("this agent");
    let space = frame
        .spaces
        .iter()
        .find(|s| s.id == row.workspace)
        .map(|s| s.name.as_str())
        .unwrap_or("");
    // Cleaned like the title: a name can come from another machine, and a control
    // character in it would be written to the terminal as one.
    let clean = |text: &str| width::text(text, width::width(text));
    let (space, program, state) = (clean(space), clean(program), clean(&row.state));
    let cols = frame.cols as usize;
    let lines = frame.lines as usize;
    let w = palette_width(frame.cols);
    let inner = w - 2;
    let plain = format!(" {space} / {program} is {state}");
    let body = if width::width(&plain) <= inner {
        format!(
            "{} {}{space}{} / {}{program} is {}{}{}",
            theme::fg(theme::Role::Text),
            theme::fg(theme::space_in(frame.spaces, row.workspace)),
            theme::fg(theme::Role::FaintText),
            theme::fg(theme::Role::Text),
            theme::fg(theme::of(&row.state)),
            state,
            " ".repeat(inner - width::width(&plain))
        )
    } else {
        format!(
            "{}{}",
            theme::fg(theme::Role::Text),
            width::fit(&plain, inner)
        )
    };
    let footer = hint_line(&[("Y", "close it"), ("any other key", "keep it")], inner);
    let ink = theme::fg(theme::Role::Blocked);
    // In one colour the warning ink is plain, so the title says it in bold instead.
    let title_ink = if crate::colorlevel::level() == crate::colorlevel::Level::Mono {
        theme::fg(theme::Role::Focused)
    } else {
        ink.clone()
    };
    let left = cols.saturating_sub(w) / 2;
    let top = lines.saturating_sub(4) / 2;
    paint_boxed(
        out,
        lines,
        (left, top, w),
        &format!("close {program}?"),
        (&ink, &title_ink),
        &[body, footer],
    );
}

/// The row under a box's top edge, where its first row goes. Hit testing reads it too.
pub(crate) const BOX_FIRST_ROW: usize = 1;

/// A box's rule and title inks: a rule bright enough to stand over the faded screen
/// behind it, and a bold title. The close question keeps its warning ink instead.
fn spot_inks() -> (String, String) {
    (
        theme::fg(theme::Role::Detail),
        format!("{}\x1b[1m", theme::fg(theme::Role::Focused)),
    )
}

/// One floating box: the rounded edge in `inks.0`, `title` cut into the top edge in
/// `inks.1`, and `rows` between the side rules, each already styled and exactly `w - 2`
/// columns wide.
///
/// Every overlay goes through here, so a box looks the same whoever opens it. A row past
/// the bottom of the window is dropped rather than written below the screen.
fn paint_boxed(
    out: &mut String,
    lines: usize,
    (left, top, w): (usize, usize, usize),
    title: &str,
    (ink, title_ink): (&str, &str),
    rows: &[String],
) {
    let inner = w.saturating_sub(2);
    let put = |row: usize, text: &str, out: &mut String| {
        if row < lines {
            out.push_str(&at(row + 1, left + 1));
            out.push_str(text);
            out.push_str(theme::RESET);
        }
    };
    let title = title.trim();
    // `─ title ` and at least one more rule after it, or no title at all. A wide character
    // cut at the limit leaves a pad, which is not part of the name.
    let shown = width::text(title, width::width(title).min(inner.saturating_sub(4)));
    let shown = shown.trim_end();
    let used = width::width(shown);
    // The brand's one dash beside the corner, on every box.
    let brand = theme::fg(theme::Role::Brand);
    let top_edge = if used == 0 {
        format!(
            "{ink}\u{256d}{brand}{}{ink}{}\u{256e}",
            "\u{2500}".repeat(inner.min(1)),
            "\u{2500}".repeat(inner.saturating_sub(1))
        )
    } else {
        format!(
            "{ink}\u{256d}{brand}\u{2500}{ink} {title_ink}{shown}{ink} {}\u{256e}",
            "\u{2500}".repeat(inner - used - 3)
        )
    };
    put(top, &top_edge, out);
    for (i, row) in rows.iter().enumerate() {
        put(
            top + BOX_FIRST_ROW + i,
            &format!("{ink}\u{2502}{row}{ink}\u{2502}"),
            out,
        );
    }
    let bottom = format!("{ink}\u{2570}{}\u{256f}", "\u{2500}".repeat(inner));
    put(top + BOX_FIRST_ROW + rows.len(), &bottom, out);
}

/// The columns a footer of `hints` needs: a leading space, each `key word`, two spaces
/// between them, and one to spare.
fn footer_width(hints: &[(&str, &str)]) -> usize {
    hints
        .iter()
        .map(|(key, word)| width::width(key) + 1 + width::width(word))
        .sum::<usize>()
        + 2 * hints.len()
}

/// A box's footer: keys bright, what they do faint, two spaces apart, padded to `inner`.
///
/// Cut whole from the end when the box is narrow, never the first entry: it is the one
/// that says how to answer.
fn hint_line(hints: &[(&str, &str)], inner: usize) -> String {
    let mut shown = hints.len();
    while shown > 1 && footer_width(&hints[..shown]) > inner {
        shown -= 1;
    }
    let mut line = String::new();
    let mut plain = String::new();
    for (i, (key, word)) in hints[..shown].iter().enumerate() {
        let gap = if i == 0 { " " } else { "  " };
        line.push_str(&theme::fg(theme::Role::FaintText));
        line.push_str(gap);
        line.push_str(&theme::fg(theme::Role::Focused));
        line.push_str(key);
        line.push_str(&theme::fg(theme::Role::FaintText));
        line.push(' ');
        line.push_str(word);
        plain.push_str(&format!("{gap}{key} {word}"));
    }
    let used = width::width(&plain);
    if used > inner {
        // Narrower than even the first entry: its words, cut, in one ink.
        return format!(
            "{}{}",
            theme::fg(theme::Role::FaintText),
            width::fit(&plain, inner)
        );
    }
    line.push_str(&" ".repeat(inner - used));
    line
}

/// One row of the terminal, with its colour.
///
/// The runs are in the grid's columns and the text is painted in the screen's, and those
/// two are the same number only until a wide character appears on the row. So the row is
/// walked once, in cells, and each cell is emitted with the style the run says it has: a
/// style change writes one escape sequence and nothing else does.
/// One row of the pane, wherever it comes from.
///
/// The window is one buffer: every row ever written, then the rows on the screen now.
/// Scrolled back by `s`, the first `s` rows of the pane come from behind the screen and the
/// rest are the screen itself, shifted down by `s`, so reading upwards crosses no seam.
///
/// One function, because the painter and the copier both have to answer this the same way:
/// a selection made over rows that went past has to copy those rows and not whatever is at
/// the same position on the live screen.
pub fn window_row<'a>(
    snapshot: Option<&'a SnapshotWire>,
    behind: &'a crate::run::Behind,
    scroll: usize,
    anchor: u64,
    pane_row: usize,
) -> (&'a str, &'a [SpanWire]) {
    if pane_row < scroll {
        let at = anchor + pane_row as u64;
        // Rows behind the screen are text alone: what was written to disk is rows, and
        // colour there would be a second format nobody reads back.
        return (behind.row(at).unwrap_or(""), &[]);
    }
    let row = pane_row - scroll;
    (
        snapshot
            .and_then(|s| s.lines.get(row))
            .map(String::as_str)
            .unwrap_or(""),
        snapshot
            .and_then(|s| s.styles.get(row))
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    )
}

/// The link targets a screen's runs point into.
fn links_of(snapshot: Option<&SnapshotWire>) -> &[String] {
    snapshot.map(|s| s.links.as_slice()).unwrap_or(&[])
}

/// Whether a tile covers a pane-local cell.
fn covers(frame: &Frame, x: usize, pane_row: usize) -> bool {
    frame.tiles.iter().any(|t| {
        pane_row >= t.rect.y
            && pane_row < t.rect.y + t.rect.rows
            && x >= t.rect.x
            && x < t.rect.x + t.rect.cols
    })
}

/// The rail's painted rows, one per pane row it covers: the tabs built from the same facts the
/// header's chip says, and under them what waits.
fn rail_rows_of(frame: &Frame, rail: &RailPaint, fade: bool) -> Vec<String> {
    use crate::rail::{Pane, Preview, Tab};
    let facts = crate::qass_screen::facts(
        frame.rows,
        frame.spaces,
        frame.focused,
        frame.chrome.asks.and_then(|asks| asks.count()),
    );
    let asks = facts.as_ref().map_or(0, |f| f.asks);
    let said = facts.as_ref().map(crate::qass_screen::say);
    let panes = rail.tabs();
    let tabs: Vec<Tab> = panes
        .iter()
        .map(|pane| match pane {
            Pane::Board => Tab {
                pane: *pane,
                count: None,
                state: None,
                dot: theme::Role::Detail,
            },
            Pane::Questions => Tab {
                pane: *pane,
                // Its count is its state: `questions 2`, the word the header's chip says.
                count: Some(asks),
                state: None,
                dot: if asks > 0 {
                    theme::Role::Blocked
                } else {
                    theme::Role::Faint
                },
            },
            Pane::Schedules => {
                // The schedules on, once read: what the right column's strip counts too.
                let on = frame
                    .chrome
                    .clock
                    .filter(|clock| clock.loaded)
                    .map(|clock| clock.list.iter().filter(|s| !s.paused).count());
                Tab {
                    pane: *pane,
                    count: on,
                    state: None,
                    dot: if on.unwrap_or(0) > 0 {
                        theme::Role::Working
                    } else {
                        theme::Role::Faint
                    },
                }
            }
            Pane::Qass => Tab {
                pane: *pane,
                count: None,
                state: said.as_ref().map(|s| s.word.clone()),
                dot: said.as_ref().map_or(theme::Role::Idle, |s| s.role),
            },
        })
        .collect();
    let card = frame
        .chrome
        .asks
        .and_then(|pane| pane.live.iter().find(|c| c.status == "open"));
    let preview = card
        .filter(|_| {
            asks > 0 && panes.contains(&Pane::Questions) && frame.chrome.questions.is_none()
        })
        .map(|c| Preview {
            count: asks,
            title: c.body.asks.clone(),
            agent: c.body.handle.clone(),
        });
    crate::rail::rows(rail.rows, rail.w, &tabs, preview.as_ref(), fade)
}

/// One row of qass's screen: its header and the frame around its terminal, whose rows are the
/// box's inside, counted from its first.
fn qass_box_row(
    frame: &Frame,
    plan: &crate::qass_screen::Plan,
    screen: &crate::qass_screen::Screen,
    pane_row: usize,
) -> String {
    screen.row(pane_row, |local| {
        let (line, spans) = window_row(
            frame.snapshot,
            frame.behind,
            frame.scroll,
            frame.anchor,
            local,
        );
        let selected = frame
            .selection
            .and_then(|s| s.columns_on(local, plan.inner.cols));
        pane_row_paint(
            frame,
            line,
            spans,
            links_of(frame.snapshot),
            plan.inner.cols,
            selected,
        )
    })
}

/// [`take_left_side`] for rows qass paints itself: the first cell after the row's leading
/// escapes is taken the same way, and the rule wears those escapes.
fn take_left_cells(rows: &mut [Option<String>]) -> Vec<Option<(bool, String)>> {
    rows.iter_mut()
        .map(|row| {
            let row = row.as_mut()?;
            let at = escapes_len(row);
            let glyph = row[at..].chars().next()?;
            let (right, with) = match glyph {
                '\u{2502}' => (false, ' '),
                '\u{256d}' | '\u{2570}' | '\u{251c}' | '\u{2500}' => (true, '\u{2500}'),
                _ => return None,
            };
            let style = row[..at].to_string();
            row.replace_range(at..at + glyph.len_utf8(), with.encode_utf8(&mut [0; 4]));
            Some((right, style))
        })
        .collect()
}

/// How many bytes of escapes (CSI and OSC) `row` starts with.
fn escapes_len(row: &str) -> usize {
    let bytes = row.as_bytes();
    let mut at = 0;
    while bytes.get(at) == Some(&0x1b) {
        match bytes.get(at + 1) {
            Some(b'[') => {
                at += 2;
                while bytes.get(at).is_some_and(|b| !(0x40..=0x7e).contains(b)) {
                    at += 1;
                }
                at += 1;
            }
            Some(b']') => {
                at += 2;
                while at < bytes.len() && bytes[at] != 0x07 && !bytes[at..].starts_with(b"\x1b\\") {
                    at += 1;
                }
                at += if bytes.get(at) == Some(&0x07) { 1 } else { 2 };
            }
            _ => break,
        }
    }
    at.min(row.len())
}

/// The column's rule stands right beside the pane area's first column, where the panes' left
/// side would draw a second line next to it. The rule takes that side over: the first column's
/// side cells go blank and its corners and joints become the start of their line. Per area
/// row: whether the rule there meets a line going right, and the style of the side it stands for.
fn take_left_side(edges: &mut [Vec<Option<(char, EdgeInk)>>]) -> Vec<Option<(bool, String)>> {
    edges
        .iter_mut()
        .map(|row| {
            let cell = row.first_mut()?;
            let (glyph, ink) = (*cell)?;
            let right = match glyph {
                '\u{2502}' => false,
                '\u{256d}' | '\u{2570}' | '\u{251c}' => true,
                _ => return None,
            };
            *cell = right.then_some(('\u{2500}', ink));
            Some((right, edge_style(ink)))
        })
        .collect()
}

/// How a cell of the marks around split panes is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeInk {
    /// The handle and the fold's caret, in the brand's ember.
    Lit,
    /// The frame round a pane the keyboard is not in: a quiet line.
    Line,
    /// The frame round the focused pane, in its space's ink.
    Frame(theme::Role),
    /// A pane's name on its top edge.
    Title,
    /// The focused pane's name.
    TitleLit,
    /// The park label before it is used: a quiet ink.
    Quiet,
    /// The label once saved: the saved gold.
    Saved,
}

/// The marks around split panes, as a grid over the pane area.
///
/// Every pane has a quiet frame, one line shared where two panes meet, so panes never run
/// into each other; the focused pane's frame wears its space's ink (`focus`), the owner's
/// pick, 2026-10-28. Every pane keeps its name on the edge above it, the focused one bold.
/// The frame is drawn in the cells round the tiles, so panes keep their gap and a divider
/// still drags. One pane alone has no frame, only the blank cells round it: nothing
/// runs into it, so a line there is noise, the owner's word, 2026-10-28.
fn pane_edges(
    tiles: &[Tile],
    rails: &[(layout::Rect, bool)],
    agents: &[AgentRow],
    focus: theme::Role,
    cols: usize,
    rows: usize,
) -> Vec<Vec<Option<(char, EdgeInk)>>> {
    const UP: u8 = 1;
    const DOWN: u8 = 2;
    const LEFT: u8 = 4;
    const RIGHT: u8 = 8;
    let mut grid: Vec<Vec<Option<(char, EdgeInk)>>> = vec![vec![None; cols]; rows];
    // The ways a frame's line leaves each cell, from every pane's frame, so a shared side is
    // one line and its ends are joints; and the cells of the focused pane's frame. An agent
    // pane's questions rail is framed like one more pane inside the agent's tile, lit with it
    // when it is focused, so the line between them is one rule, the lit frame runs round the
    // whole tile, and a pane beside one is never alone.
    let mut ways = vec![vec![0u8; cols]; rows];
    let mut lit = vec![vec![false; cols]; rows];
    let framed: Vec<(layout::Rect, bool)> = tiles
        .iter()
        .map(|t| (t.rect, t.focused))
        .chain(rails.iter().copied())
        .collect();
    let alone = framed.len() < 2;
    for (r, focused) in framed
        .iter()
        .copied()
        .filter(|(r, _)| !alone && r.cols > 0 && r.rows > 0)
    {
        // A tile against the area's edge (an area too small for the frame) has none.
        let (Some(left), Some(top)) = (r.x.checked_sub(1), r.y.checked_sub(1)) else {
            continue;
        };
        let (right, bottom) = (r.x + r.cols, r.y + r.rows);
        if right >= cols || bottom >= rows {
            continue;
        }
        for x in left..=right {
            let way = if x > left { LEFT } else { 0 } | if x < right { RIGHT } else { 0 };
            ways[top][x] |= way;
            ways[bottom][x] |= way;
            lit[top][x] |= focused;
            lit[bottom][x] |= focused;
        }
        for y in top..=bottom {
            let way = if y > top { UP } else { 0 } | if y < bottom { DOWN } else { 0 };
            ways[y][left] |= way;
            ways[y][right] |= way;
            lit[y][left] |= focused;
            lit[y][right] |= focused;
        }
    }
    for (y, row) in ways.iter().enumerate() {
        for (x, way) in row.iter().enumerate().filter(|(_, w)| **w != 0) {
            let glyph = match (
                way & UP != 0,
                way & DOWN != 0,
                way & LEFT != 0,
                way & RIGHT != 0,
            ) {
                (true, true, true, true) => '\u{253c}',
                (false, true, true, true) => '\u{252c}',
                (true, false, true, true) => '\u{2534}',
                (true, true, false, true) => '\u{251c}',
                (true, true, true, false) => '\u{2524}',
                (false, true, false, true) => '\u{256d}',
                (false, true, true, false) => '\u{256e}',
                (true, false, false, true) => '\u{2570}',
                (true, false, true, false) => '\u{256f}',
                (_, _, false, false) => '\u{2502}',
                _ => '\u{2500}',
            };
            let ink = if lit[y][x] {
                EdgeInk::Frame(focus)
            } else {
                EdgeInk::Line
            };
            grid[y][x] = Some((glyph, ink));
        }
    }
    // Each pane's name on its top edge, two cells in from its corner: one pane alone is
    // named on the tab bar already, beside a rail too.
    for tile in tiles.iter().filter(|_| tiles.len() >= 2) {
        let r = tile.rect;
        let Some(top) = r.y.checked_sub(1) else {
            continue;
        };
        let Some(row) = agents.iter().find(|a| a.terminal == tile.terminal) else {
            continue;
        };
        // The close mark's cells stay free; qass's tab rewrites its two titles after this.
        let Some(cells) = name_cells(r.cols, true) else {
            continue;
        };
        let name = pane_title(row, false);
        let name = width::fit(&name, width::width(&name).min(cells));
        let ink = if tile.focused {
            EdgeInk::TitleLit
        } else {
            EdgeInk::Title
        };
        let mut x = r.x + 1;
        for c in format!(" {} ", name.trim_end()).chars() {
            let wide = width::columns(c) == 2;
            if let Some(cell) = grid[top].get_mut(x) {
                *cell = Some((c, ink));
            }
            // The cell a wide character spills into paints nothing of its own.
            if wide && let Some(cell) = grid[top].get_mut(x + 1) {
                *cell = Some(('\0', ink));
            }
            x += if wide { 2 } else { 1 };
        }
    }
    grid
}

/// The close on the right of every pane's top edge in a split, the tab bar's `\u{d7}`: the
/// focused pane's in the brand's ember, the others quiet. Not on qass's tab, whose two panes
/// are fixed and have no close.
fn put_close_marks(
    grid: &mut [Vec<Option<(char, EdgeInk)>>],
    tiles: &[Tile],
    fold: Option<FoldPaint>,
) {
    if tiles.len() < 2 {
        return;
    }
    let fixed = |t: u32| fold.is_some_and(|f| t == f.board || t == f.qass);
    for tile in tiles.iter().filter(|t| !fixed(t.terminal)) {
        let (Some(top), Some((from, _))) = (tile.rect.y.checked_sub(1), close_span(tile.rect))
        else {
            continue;
        };
        let ink = if tile.focused {
            EdgeInk::Lit
        } else {
            EdgeInk::Title
        };
        for (at, c) in (from..).zip([' ', CLOSE_MARK, ' ']) {
            if let Some(cell) = grid.get_mut(top).and_then(|row| row.get_mut(at)) {
                *cell = Some((c, ink));
            }
        }
    }
}

/// qass's tab with the board: the titles of the board and qass rewritten behind the caret that
/// folds them, and qass's folder on the right of its top edge, two cells in from its corner.
fn put_fold_titles(
    grid: &mut [Vec<Option<(char, EdgeInk)>>],
    tiles: &[Tile],
    agents: &[AgentRow],
    fold: FoldPaint,
) {
    for tile in tiles
        .iter()
        .filter(|t| t.terminal == fold.board || t.terminal == fold.qass)
    {
        let r = tile.rect;
        let (Some(top), Some(agent)) = (
            r.y.checked_sub(1),
            agents.iter().find(|a| a.terminal == tile.terminal),
        ) else {
            continue;
        };
        let room = r.cols.saturating_sub(2);
        if room < 3 {
            continue;
        }
        let title = pane_title(agent, fold.caret);
        let title = width::fit(&title, width::width(&title).min(room - 2));
        let ink = if tile.focused {
            EdgeInk::TitleLit
        } else {
            EdgeInk::Title
        };
        let mut x = r.x + 1;
        for c in format!(" {} ", title.trim_end()).chars() {
            let at_ink = if c == '\u{25be}' { EdgeInk::Lit } else { ink };
            let wide = width::columns(c) == 2;
            if let Some(cell) = grid[top].get_mut(x) {
                *cell = Some((c, at_ink));
            }
            // The cell a wide character spills into paints nothing of its own.
            if wide && let Some(cell) = grid[top].get_mut(x + 1) {
                *cell = Some(('\0', at_ink));
            }
            x += if wide { 2 } else { 1 };
        }
        let path = (fold.path && tile.terminal == fold.qass)
            .then(|| crate::tabs::folder(agent, crate::tabs::MAX_PATH))
            .filter(|p| !p.is_empty());
        if let Some(path) = path {
            let tag = format!(" {path} ");
            let w = width::width(&tag);
            if x + 2 + w + 2 <= r.x + r.cols {
                for (at, c) in (r.x + r.cols - 1 - w..).zip(tag.chars()) {
                    if let Some(cell) = grid[top].get_mut(at) {
                        *cell = Some((c, EdgeInk::Title));
                    }
                }
            }
        }
    }
}

/// The handle's cells in the edge grid, in the brand's ember over the frame's straight line; a
/// cell that holds a name or a joint is left as it is.
fn put_handle(grid: &mut [Vec<Option<(char, EdgeInk)>>], handle: crate::qass_screen::Handle) {
    let glyph = if handle.vertical {
        '\u{2502}'
    } else {
        '\u{2500}'
    };
    for at in 0..handle.len {
        let (x, y) = if handle.vertical {
            (handle.x, handle.y + at)
        } else {
            (handle.x + at, handle.y)
        };
        if let Some(cell) = grid.get_mut(y).and_then(|row| row.get_mut(x))
            && bare_line(*cell)
            && cell.is_none_or(|(c, _)| c == glyph)
        {
            *cell = Some((glyph, EdgeInk::Lit));
        }
    }
}

/// The escape for one kind of edge cell: the focused pane's frame in its space's ink, its name
/// bold in the text's ink, every other frame and name quiet. Bold carries the focus without
/// colour, which is how every other focus on this screen reads in monochrome.
fn edge_style(ink: EdgeInk) -> String {
    let mono = crate::colorlevel::level() == crate::colorlevel::Level::Mono;
    match ink {
        EdgeInk::Title => theme::fg(theme::Role::Detail),
        EdgeInk::Quiet => theme::fg(theme::Role::FaintText),
        EdgeInk::Saved => theme::fg(theme::Role::Saved),
        EdgeInk::Line => theme::fg(theme::Role::Rule),
        EdgeInk::Lit if !mono => theme::fg(theme::Role::Brand),
        EdgeInk::Frame(role) if !mono => theme::fg(role),
        EdgeInk::Lit | EdgeInk::Frame(_) | EdgeInk::TitleLit => {
            format!("{}\x1b[1m", theme::fg(theme::Role::Text))
        }
    }
}

/// One pane row with several tiles in it, and the lines around them.
///
/// Each tile shows the leftmost columns of its own snapshot. Every tile is
/// sized to its rectangle, so nothing is hidden, unless another client owns
/// that terminal's size and it is cropped. Scrollback, selection and the
/// cursor belong to the focused tile alone. Cells no tile covers are the
/// frame and the lines between the tiles, from [`pane_edges`].
fn paint_tiled_row(
    frame: &Frame,
    edges: &[Vec<Option<(char, EdgeInk)>>],
    pane_row: usize,
    pane_cols: usize,
    pane_left: usize,
    out: &mut String,
) {
    // One based, like every other position on the screen.
    let screen_row = pane_row + TABS + 1;
    for tile in &frame.tiles {
        if pane_row < tile.rect.y || pane_row >= tile.rect.y + tile.rect.rows {
            continue;
        }
        let local = pane_row - tile.rect.y;
        let (line, spans) = if tile.focused {
            window_row(
                frame.snapshot,
                frame.behind,
                frame.scroll,
                frame.anchor,
                local,
            )
        } else {
            (
                tile.snapshot
                    .and_then(|s| s.lines.get(local))
                    .map(String::as_str)
                    .unwrap_or(""),
                tile.snapshot
                    .and_then(|s| s.styles.get(local))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            )
        };
        let selected = if tile.focused {
            frame
                .selection
                .and_then(|s| s.columns_on(local, tile.rect.cols))
        } else {
            None
        };
        out.push_str(&at(screen_row, pane_left + 1 + tile.rect.x));
        let links = links_of(if tile.focused {
            frame.snapshot
        } else {
            tile.snapshot
        });
        out.push_str(&pane_row_paint(
            frame,
            line,
            spans,
            links,
            tile.rect.cols,
            selected,
        ));
    }
    let row = edges.get(pane_row);
    let mut x = 0;
    while x < pane_cols {
        if covers(frame, x, pane_row) {
            x += 1;
            continue;
        }
        // A run of uncovered cells in one ink, written with one escape.
        let cell = |x: usize| row.and_then(|r| r.get(x).copied().flatten());
        let ink = cell(x).map(|(_, ink)| ink);
        out.push_str(&at(screen_row, pane_left + 1 + x));
        out.push_str(&ink.map_or_else(|| theme::fg(theme::Role::Rule), edge_style));
        while x < pane_cols && !covers(frame, x, pane_row) && cell(x).map(|(_, ink)| ink) == ink {
            match cell(x).map_or(' ', |(c, _)| c) {
                '\0' => {}
                c => out.push(c),
            }
            x += 1;
        }
        out.push_str(theme::RESET);
    }
}

/// One chrome row, left column or right: its text in its own colour, with the
/// keyboard's own row in reverse.
///
/// The state's colour goes on the whole row. A person scanning the column is looking for
/// the one row that needs them, and a coloured word inside an otherwise grey line is a
/// word they have to find first.
///
/// One run inside the row wears a colour of its own, which is the name of the space the
pub(crate) fn paint_row(
    line: &str,
    spans: &[SpanWire],
    links: &[String],
    cols: usize,
    selected: Option<std::ops::Range<usize>>,
) -> String {
    if spans.is_empty() && selected.is_none() {
        return width::fit(line, cols);
    }
    let mut out = String::with_capacity(cols * 2);
    let mut used = 0;
    let mut current: Option<&SpanWire> = None;
    // The grid puts a spacer after a wide character; it is a cell for the run arithmetic
    // and not a column for the screen, so it is counted and not painted.
    let mut skip_spacer = false;
    // Whether the cell just painted was part of the selection, so the escape is written
    // once at each edge of it rather than before every character.
    let mut reversed = false;
    // Whether a link is open on the terminal above. Closed before any change of run and
    // at the end of what this paints, so a link never reaches a cell it was not on: not
    // the next tile, not the chrome, not the next frame's rows.
    let mut linked = false;
    for (cell, c) in line.chars().enumerate() {
        // A grid cell never holds a control character when this machine's engine filled
        // it, but a screen relayed from another machine is only as honest as that
        // machine: an escape in one would reach this terminal as a command. Still counted
        // as a cell, so the styles after it stay aligned.
        if c.is_control() {
            continue;
        }
        if skip_spacer && c == ' ' {
            skip_spacer = false;
            continue;
        }
        skip_spacer = width::columns(c) == 2;
        let w = width::columns(c);
        if used + w > cols {
            break;
        }
        let span = spans
            .iter()
            .find(|s| cell >= s.at && cell < s.at + s.len)
            .filter(|s| !is_plain(s));
        // Reverse video for the selection, and reverse deliberately: a background colour
        // would have to win against whatever the program painted underneath, and on a dark
        // answer in a light theme it loses. Reverse is what every terminal marks a
        // selection with, so it is also what a person already recognises.
        let mark = selected.as_ref().is_some_and(|r| r.contains(&used));
        if span.map(|s| s as *const _) != current.map(|s| s as *const _) || mark != reversed {
            if std::mem::take(&mut linked) {
                out.push_str(crate::hyperlink::CLOSE);
            }
            out.push_str("\x1b[0m");
            if let Some(span) = span {
                out.push_str(&sgr(span));
            }
            if mark {
                out.push_str("\x1b[7m");
            }
            if let Some(uri) = span
                .and_then(|s| s.link)
                .and_then(|at| links.get(at as usize))
                .and_then(|uri| crate::hyperlink::clean_uri(uri))
                // A `qoop:` link is this interface's own (`agentref`: ctrl+click opens the tab):
                // the outer terminal would hand it to the system, which acts on `qoop://answer`
                // as readily as on a tab, so an agent's text never reaches it that way.
                .filter(|uri| {
                    !uri.get(..5)
                        .is_some_and(|p| p.eq_ignore_ascii_case("qoop:"))
                })
            {
                out.push_str(&crate::hyperlink::open(uri));
                linked = true;
            }
            current = span;
            reversed = mark;
        }
        out.push(c);
        used += w;
    }
    if linked {
        out.push_str(crate::hyperlink::CLOSE);
    }
    if current.is_some() || reversed {
        out.push_str("\x1b[0m");
    }
    for _ in used..cols {
        out.push(' ');
    }
    out
}

/// One row of a terminal in the pane, faded to a single grey while a box is open, so the box is the only thing on the screen a person reads. The text stays,
/// only its colour, selection and links go, and they come back with the next frame.
fn pane_row_paint(
    frame: &Frame,
    line: &str,
    spans: &[SpanWire],
    links: &[String],
    cols: usize,
    selected: Option<std::ops::Range<usize>>,
) -> String {
    if !frame.spotlight() {
        return paint_row(line, spans, links, cols, selected);
    }
    format!(
        "{}{}{}",
        theme::fg(theme::Role::Unobserved),
        paint_row(line, &[], &[], cols, None),
        theme::RESET
    )
}

fn is_plain(s: &SpanWire) -> bool {
    s.fg.is_none() && s.bg.is_none() && s.attrs == 0 && s.link.is_none()
}

/// The focus list, as rows of text with the role each wears.
///
/// Oldest first in, bottom-pinned out: `offset` counts rows hidden below the
/// window, so zero shows the tail and the list follows new events by itself.
/// A short list shows what it has; an empty one says why, with the way out
/// and the command that fills it. Pure, so a test reads rows, not a screen.
pub fn paint_focus_list(
    events: &[FocusEvent],
    width: usize,
    offset: usize,
    height: usize,
) -> Vec<(String, theme::Role)> {
    if events.is_empty() {
        return vec![(
            "no hook reports yet: F closes, qoop hooks install".to_string(),
            theme::Role::FaintText,
        )];
    }
    // Clamped before slicing, not after: an offset past the head shows the
    // head, never an empty window.
    let height = height.max(1);
    let offset = offset.min(events.len().saturating_sub(height));
    let end = events.len() - offset;
    let start = end.saturating_sub(height);
    events[start..end]
        .iter()
        .map(|event| {
            let (mark, role) = match event.kind.as_str() {
                "user" => ("›", theme::Role::Text),
                "blocked" => ("!", theme::Role::Blocked),
                "done" => ("·", theme::Role::FaintText),
                "failed" => ("!", theme::Role::Failed),
                // `tool`, and anything a newer daemon stored that this build
                // does not name: one collapsed row, never a failure.
                _ => ("▸", theme::Role::FaintText),
            };
            // A prompt with no words is his answer in a question dialog.
            let label = if event.kind == "user" && event.label.is_empty() {
                "answered"
            } else {
                event.label.as_str()
            };
            // Fitted here, so every row paints exactly `width` columns and
            // nothing of the terminal shows through the list.
            (width::fit(&format!("{mark} {label}"), width), role)
        })
        .collect()
}

/// The focus list over the pane, painted after the frame like the palette.
///
/// Full-width rows, so nothing of the terminal shows through. The cursor is
/// left hidden behind it: the list takes no input, and a caret on a
/// read-only view points at nothing. The next repaint shows it again.
pub fn paint_focus(frame: &Frame, events: &[FocusEvent], offset: usize, out: &mut String) {
    let left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
    let right = 0;
    let (pane_cols, pane_rows) = pane_size_for(
        frame.cols,
        frame.lines,
        frame.collapsed,
        right,
        frame.sidebar_width,
    );
    let rows = paint_focus_list(events, pane_cols as usize, offset, pane_rows as usize);
    // Every row of the pane, the ones past the list blank, as the last answer does.
    for i in 0..pane_rows as usize {
        let (text, role) = rows.get(i).map_or(("", theme::Role::Text), |(text, role)| {
            (text.as_str(), *role)
        });
        out.push_str(&at(TABS + 1 + i, left + 1));
        out.push_str(&theme::fg(role));
        out.push_str(&width::fit(text, pane_cols as usize));
        out.push_str(theme::RESET);
    }
    out.push_str("\x1b[?25l");
}

/// An agent's last answer as a page over the pane: its title on the first row, then the
/// answer laid out to the pane's width from where the reader has scrolled to, every row of
/// the pane covered so nothing of the terminal shows through.
pub fn paint_answer(frame: &Frame, answer: &crate::answer::Answer, out: &mut String) {
    let left = left_for(frame.cols, frame.collapsed, frame.sidebar_width);
    let (pane_cols, pane_rows) = pane_size_for(
        frame.cols,
        frame.lines,
        frame.collapsed,
        0,
        frame.sidebar_width,
    );
    let (cols, rows) = (pane_cols as usize, pane_rows as usize);
    if cols == 0 || rows == 0 {
        return;
    }
    let body = answer.rows_for(cols);
    let height = rows - 1;
    let first = answer.offset.min(body.len().saturating_sub(height));
    out.push_str(&at(TABS + 1, left + 1));
    out.push_str(&theme::fg(theme::Role::Title));
    out.push_str(&width::text(
        &format!(
            " last answer: {}   {} of {} rows",
            answer.title,
            first + height.min(body.len()),
            body.len()
        ),
        cols,
    ));
    out.push_str(theme::RESET);
    for i in 0..height {
        out.push_str(&at(TABS + 2 + i, left + 1));
        match body.get(first + i) {
            Some(row) => out.push_str(row),
            None => {
                out.push_str(&theme::fg(theme::Role::Text));
                out.push_str(&" ".repeat(cols));
                out.push_str(theme::RESET);
            }
        }
    }
    out.push_str("\x1b[?25l");
}

/// The escape sequence for one run's style, at the session's colour level.
fn sgr(span: &SpanWire) -> String {
    sgr_in(span, crate::colorlevel::level())
}

/// The escape sequence for one run's style at an explicit colour level. Pure,
/// so the downgrade is tested without touching process globals. Attributes
/// (bold, inverse and the rest) always survive: they are not colour, and under
/// `NO_COLOR` they are what is left to tell runs apart.
fn sgr_in(span: &SpanWire, level: crate::colorlevel::Level) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (bit, code) in [
        (attrs::BOLD, "1"),
        (attrs::DIM, "2"),
        (attrs::ITALIC, "3"),
        (attrs::UNDERLINE, "4"),
        (attrs::INVERSE, "7"),
        (attrs::STRIKE, "9"),
    ] {
        if span.attrs & bit != 0 {
            parts.push(code.to_string());
        }
    }
    parts.extend(span.fg.and_then(|fg| colour_in(fg, true, level)));
    parts.extend(span.bg.and_then(|bg| colour_in(bg, false, level)));
    format!("\x1b[{}m", parts.join(";"))
}

/// A colour, written the way every terminal since xterm reads it.
///
/// The first sixteen palette entries get their own short codes rather than `38;5;n`,
/// because those are the ones a person has themed and some terminals treat the two spellings
/// differently.
/// A colour at an explicit colour level, or nothing when the level leaves no
/// colour to spend. Pure, see [`sgr_in`]. Indexed entries pass through
/// untouched at every coloured level: 0 to 15 belong to the pane program's
/// own theme. RGB values pass through on truecolour and map to the nearest
/// palette entry in 16 to 255 on the palette level, never into the themed
/// range (see `colorlevel::nearest_256`).
fn colour_in(c: ColourWire, foreground: bool, level: crate::colorlevel::Level) -> Option<String> {
    use crate::colorlevel::Level as ColourLevel;
    match level {
        ColourLevel::Mono => None,
        ColourLevel::True => Some(match c {
            ColourWire::Indexed { i } if i < 8 => {
                format!("{}", if foreground { 30 + i } else { 40 + i })
            }
            ColourWire::Indexed { i } if i < 16 => {
                format!("{}", if foreground { 82 + i } else { 92 + i })
            }
            ColourWire::Indexed { i } => format!("{};5;{i}", if foreground { 38 } else { 48 }),
            ColourWire::Rgb { r, g, b } => {
                format!("{};2;{r};{g};{b}", if foreground { 38 } else { 48 })
            }
        }),
        ColourLevel::Palette => Some(match c {
            ColourWire::Indexed { i } if i < 8 => {
                format!("{}", if foreground { 30 + i } else { 40 + i })
            }
            ColourWire::Indexed { i } if i < 16 => {
                format!("{}", if foreground { 82 + i } else { 92 + i })
            }
            ColourWire::Indexed { i } => format!("{};5;{i}", if foreground { 38 } else { 48 }),
            ColourWire::Rgb { r, g, b } => {
                let near = crate::colorlevel::nearest_256(r, g, b);
                format!("{};5;{near}", if foreground { 38 } else { 48 })
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paint-time clock for frame tests: every row here is unstamped, so
    /// tiers never apply, but the clock is named rather than zero so a
    /// stamped row added later reads a real tier instead of a silent Fresh.
    const TEST_NOW: i64 = 1_750_000_000;

    fn spaces() -> Vec<WorkspaceRow> {
        vec![WorkspaceRow {
            connections: Vec::new(),
            keeps_connections: false,
            dir: None,
            keep_awake: false,
            qass_skip: false,
            id: 1,
            name: "app".to_string(),
            terminals: 1,
            asleep: false,
            sleeping: Vec::new(),
            closable: true,
            ink: None,
            link: None,
            link_reason: None,
            goal: None,
        }]
    }

    fn row(terminal: u32, program: &str, state: &str) -> AgentRow {
        AgentRow {
            space: None,
            command: None,
            clients: Vec::new(),
            menu: None,
            typed_by: None,
            parked: false,
            keep_awake: false,
            qass_skip: false,
            background: 0,
            subagents: 0,
            lost_background: 0,
            exited: None,
            task: None,
            news: false,
            terminal,
            name: None,
            workspace: 1,
            agent: true,
            program: Some(program.to_string()),
            behind: None,
            state: state.to_string(),
            generation: Some(1),
            readiness: "ready".to_string(),
            source: None,
            rule: None,
            manifest: None,
            agent_session: None,
            agent_title: None,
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
        }
    }

    fn snapshot(lines: &[&str]) -> SnapshotWire {
        SnapshotWire {
            modes: Default::default(),
            behind: 0,
            title: String::new(),
            cols: 40,
            rows: lines.len(),
            cursor: (0, 0),
            lines: lines.iter().map(|l| l.to_string()).collect(),
            styles: Vec::new(),
            links: Vec::new(),
        }
    }

    #[test]
    fn the_pane_is_what_is_left_after_the_index_and_the_status_line() {
        // Two rows at the bottom now: the notice and the keys.
        assert_eq!(
            pane_size(80, 24),
            (80 - sidebar::WIDTH as u16 - 1, (24 - TABS - STATUS) as u16)
        );
    }

    #[test]
    fn a_window_too_small_for_the_index_still_leaves_a_pane() {
        // Never zero and never a panic: a person dragging a window narrow is not an error.
        let (cols, rows) = pane_size(4, 1);
        assert!(cols >= 1 && rows >= 1);
    }

    fn sky_pet() -> qoop_runtime::avatar::Avatar {
        qoop_runtime::avatar::Avatar {
            body: qoop_runtime::avatar::BODY.into(),
            hair: "mohawk".into(),
            eyes: "squint".into(),
            hair_ink: 39,
            body_ink: 33,
        }
    }

    /// The overlay stamps the pet itself: cursor moves plus art rows, in the
    /// pet's own inks, at the right of the foot's first five rows.
    #[test]
    fn the_overlay_stamps_the_pet_above_the_foot() {
        let pet = sky_pet();
        let (cols, art) = sidebar::avatar_overlay(&pet, true);
        let rows = sidebar::avatar_overlay_rows(SIDEBAR_TOP, 38);
        let col = sidebar::WIDTH.saturating_sub(cols);
        let out = avatar_overlay_paint(38, sidebar::WIDTH, false, true, Some(&pet), true);
        assert!(out.starts_with(&at(rows[0], col)), "{out:?}");
        assert!(out.contains(&at(rows[1], col)), "{out:?}");
        assert!(out.contains("\x1b[38;5;39m"), "hair ink: {out:?}");
        assert!(out.contains("\x1b[48;5;33m"), "body ink: {out:?}");
        // Five rows of half blocks, the pet's own width, stamped byte for byte.
        for row in &art {
            assert!(out.contains(row.as_str()), "{out:?}");
        }
        assert_eq!(rows.len(), qoop_runtime::avatar::ART_ROWS, "{rows:?}");
    }

    /// Folded, narrow, short, colourless, or petless: no overlay bytes at all.
    #[test]
    fn the_overlay_stays_quiet_when_the_pet_does_not_fit() {
        let pet = sky_pet();
        assert!(avatar_overlay_paint(38, sidebar::WIDTH, true, true, Some(&pet), true).is_empty());
        assert!(avatar_overlay_paint(38, 10, false, true, Some(&pet), true).is_empty());
        let short = sidebar::STAGE_FOOT_ROWS - 1;
        assert!(
            avatar_overlay_paint(short, sidebar::WIDTH, false, true, Some(&pet), true).is_empty()
        );
        assert!(
            avatar_overlay_paint(38, sidebar::WIDTH, false, false, Some(&pet), true).is_empty()
        );
        assert!(avatar_overlay_paint(38, sidebar::WIDTH, false, true, None, true).is_empty());
        assert!(
            avatar_overlay_paint(38, sidebar::WIDTH, false, true, Some(&pet), false).is_empty()
        );
    }

    /// The version on the menu row is written again as an OSC 8 link to the site, over the
    /// cells the column already drew it in, and nowhere else.
    #[test]
    fn the_version_on_the_menu_row_is_a_link_to_the_site() {
        let out = version_link_paint(38, false, sidebar::WIDTH, false);
        let row = SIDEBAR_TOP + 38 - 1;
        assert_eq!(
            out,
            format!(
                "{}{}\x1b]8;;https://qoop.si\x1b\\{}{}{}",
                at(row, 2),
                theme::fg(theme::Role::Faint),
                sidebar::VERSION,
                crate::hyperlink::CLOSE,
                theme::RESET,
            )
        );
        // Folded, or too short to have a menu row: no bytes.
        assert!(version_link_paint(38, true, sidebar::WIDTH, false).is_empty());
        // The words that replace the version are not stamped over with it, nor linked.
        let ready =
            version_link_paint_in(38, false, sidebar::WIDTH, false, sidebar::Pending::Ready);
        assert!(ready.is_empty(), "{ready:?}");
        let newer = version_link_paint_in(
            38,
            false,
            sidebar::WIDTH,
            false,
            sidebar::Pending::Newer("9.9.9"),
        );
        assert!(newer.contains(sidebar::VERSION), "{newer:?}");
        assert!(version_link_paint(0, false, sidebar::WIDTH, false).is_empty());
    }

    /// The hub word on the menu row is written again as a link to the web app, over the
    /// cells the column drew it in. No bridge under test, so the word is `local`.
    #[test]
    fn the_hub_word_on_the_menu_row_is_a_link_to_the_app() {
        let out = app_link_paint(38, false, sidebar::WIDTH, false);
        let row = SIDEBAR_TOP + 38 - 1;
        assert_eq!(
            out,
            format!(
                "{}{}\x1b]8;;https://qoop.si/app\x1b\\local{}{}",
                at(row, 3 + sidebar::VERSION.len()),
                theme::fg(theme::Role::Faint),
                crate::hyperlink::CLOSE,
                theme::RESET,
            )
        );
        assert!(app_link_paint(38, true, sidebar::WIDTH, false).is_empty());
        assert!(app_link_paint(0, false, sidebar::WIDTH, false).is_empty());
        // Too narrow for the word beside the tail: no link in the air.
        assert!(app_link_paint(38, false, 16, false).is_empty());
    }

    /// A screen relayed from another machine can hold an escape in a cell. The styled path
    /// draws cells one by one, and it must drop it as the plain path does.
    #[test]
    fn a_relayed_screen_cannot_smuggle_an_escape() {
        let out = paint_row("a\x1b]52;c;aGk=\x07b", &[], &[], 20, Some(0..3));
        assert!(!out.contains('\x07'), "{out:?}");
        assert!(!out.contains("\x1b]"), "{out:?}");
        assert!(out.contains('b'), "{out:?}");
    }

    /// An agent TUI survives the paint byte for byte: truecolour runs, box
    /// drawing and an inverse sweep all arrive on screen, cropped to the tile
    /// and never spilling past it.
    #[test]
    fn an_agent_tui_with_truecolour_and_inverse_paints_faithfully() {
        let line = "┃  Ask anything… \"Fix it\"";
        let spans = vec![
            SpanWire {
                at: 0,
                len: 1,
                fg: Some(ColourWire::Rgb {
                    r: 92,
                    g: 156,
                    b: 245,
                }),
                bg: None,
                attrs: 0,
                link: None,
            },
            SpanWire {
                at: 3,
                len: 12,
                fg: None,
                bg: None,
                attrs: attrs::INVERSE,
                link: None,
            },
        ];
        let painted = paint_row(line, &spans, &[], 40, None);
        // Truecolour arrives as truecolour, inverse as inverse, and a reset
        // closes every run so no style bleeds into the next cell.
        assert!(painted.contains("38;2;92;156;245"), "{painted:?}");
        assert!(painted.contains("\x1b[7m"), "{painted:?}");
        assert!(painted.contains("Ask anything"), "{painted:?}");
        assert!(
            painted.ends_with("\x1b[0m") || !painted.contains("\x1b[7m \x1b"),
            "a style leaked past its run: {painted:?}"
        );
        let mut plain = String::new();
        let mut chars = painted.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
                continue;
            }
            plain.push(c);
        }
        assert_eq!(crate::width::width(&plain), 40, "{plain:?}");
    }

    /// Under `NO_COLOR` a pane run keeps its attributes and loses its colours:
    /// bold survives, truecolour and indexed runs do not.
    #[test]
    fn a_monochrome_run_keeps_attributes_and_drops_colour() {
        use crate::colorlevel::Level;
        let span = SpanWire {
            at: 0,
            len: 3,
            fg: Some(ColourWire::Rgb {
                r: 92,
                g: 156,
                b: 245,
            }),
            bg: Some(ColourWire::Indexed { i: 200 }),
            attrs: attrs::BOLD,
            link: None,
        };
        let mono = sgr_in(&span, Level::Mono);
        assert!(mono.contains('1'), "bold lost: {mono:?}");
        assert!(
            !mono.contains("38;") && !mono.contains("48;"),
            "colour leaked into a monochrome run: {mono:?}"
        );
    }

    /// On the palette level an RGB run arrives as the nearest 256 entry and
    /// never as truecolour; indexed runs pass through untouched.
    #[test]
    fn a_palette_run_downgrades_rgb_and_passes_indexed_through() {
        use crate::colorlevel::Level;
        let rgb = SpanWire {
            at: 0,
            len: 1,
            fg: Some(ColourWire::Rgb {
                r: 92,
                g: 156,
                b: 245,
            }),
            bg: None,
            attrs: 0,
            link: None,
        };
        let downgraded = sgr_in(&rgb, Level::Palette);
        assert!(downgraded.contains("38;5;75"), "{downgraded:?}");
        assert!(!downgraded.contains("38;2"), "{downgraded:?}");
        let indexed = SpanWire {
            at: 0,
            len: 1,
            fg: Some(ColourWire::Indexed { i: 3 }),
            bg: Some(ColourWire::Indexed { i: 200 }),
            attrs: 0,
            link: None,
        };
        let kept = sgr_in(&indexed, Level::Palette);
        assert!(kept.contains("33"), "{kept:?}");
        assert!(kept.contains("48;5;200"), "{kept:?}");
        let full = sgr_in(&rgb, Level::True);
        assert!(full.contains("38;2;92;156;245"), "{full:?}");
    }

    fn linked(at: usize, len: usize, link: u32) -> SpanWire {
        SpanWire {
            at,
            len,
            fg: None,
            bg: None,
            attrs: 0,
            link: Some(link),
        }
    }

    /// A linked run opens after its colour and closes before the next run starts, so
    /// the link covers exactly its own text and two neighbouring links never merge.
    #[test]
    fn a_link_opens_after_its_colour_and_closes_before_the_next_run() {
        let spans = vec![
            SpanWire {
                at: 0,
                len: 2,
                fg: Some(ColourWire::Indexed { i: 1 }),
                bg: None,
                attrs: 0,
                link: Some(0),
            },
            linked(2, 2, 1),
        ];
        let links = [
            "https://a.example".to_string(),
            "https://b.example".to_string(),
        ];
        let painted = paint_row("abcd tail", &spans, &links, 20, None);
        let open_a = "\x1b]8;;https://a.example\x1b\\";
        let open_b = "\x1b]8;;https://b.example\x1b\\";
        let expected = format!(
            "\x1b[0m\x1b[31m{open_a}ab{close}\x1b[0m\x1b[m{open_b}cd{close}\x1b[0m tail",
            close = crate::hyperlink::CLOSE
        );
        assert!(painted.starts_with(&expected), "{painted:?}");
        assert_eq!(painted.matches("\x1b]8;;h").count(), 2);
        assert_eq!(painted.matches(crate::hyperlink::CLOSE).count(), 2);
    }

    /// A linked run cut by the edge of its tile is still closed, inside the tile, so the
    /// divider and the next tile are not part of the link.
    #[test]
    fn a_link_cut_by_the_tile_edge_is_closed_at_the_edge() {
        let spans = vec![linked(0, 30, 0)];
        let links = ["https://example.com".to_string()];
        let painted = paint_row(&"x".repeat(30), &spans, &links, 10, None);
        assert!(
            painted.ends_with(&format!("{}\x1b[0m", crate::hyperlink::CLOSE)),
            "{painted:?}"
        );
        assert_eq!(painted.matches(crate::hyperlink::CLOSE).count(), 1);
    }

    /// A `qoop:` link in a pane is the interface's own: its text paints, the outer terminal
    /// is never handed the address.
    #[test]
    fn a_qoop_link_is_not_handed_to_the_outer_terminal() {
        let spans = vec![linked(0, 4, 0)];
        for target in ["qoop://tab?t=83", "QOOP://answer?m=k", "Qoop:x"] {
            let painted = paint_row("tab!", &spans, &[target.to_string()], 10, None);
            assert!(!painted.contains("\x1b]8"), "{target}: {painted:?}");
            assert!(painted.contains("tab!"), "{painted:?}");
        }
        let links = ["qoop://tab?t=83".to_string()];
        let painted = paint_row("tab!", &spans, &links, 10, None);
        assert!(!painted.contains("\x1b]8"), "{painted:?}");
        assert!(painted.contains("tab!"), "{painted:?}");
    }

    /// A target that could end the escape early, or an index past the table, paints its
    /// text unlinked.
    #[test]
    fn a_hostile_link_target_paints_its_text_unlinked() {
        let spans = vec![linked(0, 4, 0), linked(4, 4, 7)];
        let links = ["https://x\x07\x1b]2;owned".to_string()];
        let painted = paint_row("linklink", &spans, &links, 10, None);
        assert!(!painted.contains("\x1b]"), "{painted:?}");
        assert!(painted.contains("link"), "{painted:?}");
    }

    /// The whole screen as a terminal shows it, over one agent, with what the notice row is given.
    fn painted_notice(
        rows: &[AgentRow],
        pressure: Option<&qoop_runtime::control::Pressure>,
        message: Option<&str>,
        scroll: usize,
        cols: u16,
    ) -> String {
        strip(&paint(&Frame {
            armed: None,
            drawer: None,
            rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols,
            lines: 30,
            message,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: scroll as u64,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Chrome {
                pressure,
                ..Default::default()
            },
        }))
    }

    #[test]
    fn the_notice_row_leads_with_a_full_disk_and_drops_it_when_the_disk_clears() {
        let rows = [row(1, "claude", "idle")];
        let low = qoop_runtime::control::Pressure {
            disk_free: Some(3_100_000_000),
            ..Default::default()
        };
        let said = painted_notice(&rows, Some(&low), None, 0, 120);
        assert!(said.contains("Disk almost full: 3.1 GB free"), "{said}");
        let calm = painted_notice(&rows, None, None, 0, 120);
        assert!(!calm.contains("Disk almost full"), "{calm}");
        // What the row would have said stays beside it while both fit, and gives way when not.
        assert!(said.contains("3.1 GB free  \u{b7}  "), "{said}");
        let narrow = painted_notice(&rows, Some(&low), None, 0, 40);
        assert!(narrow.contains("Disk almost full: 3.1 GB free"), "{narrow}");
        assert!(!narrow.contains("3.1 GB free  \u{b7}"), "{narrow}");
    }

    #[test]
    fn the_notice_row_says_when_memory_runs_out() {
        let memory = qoop_runtime::control::Pressure {
            memory: true,
            ..Default::default()
        };
        let said = painted_notice(&[row(1, "claude", "working")], Some(&memory), None, 0, 140);
        assert!(said.contains("Memory pressure is high"), "{said}");
    }

    #[test]
    fn a_message_and_the_scroll_note_say_what_is_on_screen_and_keep_the_row() {
        let rows = [row(1, "claude", "idle")];
        let low = qoop_runtime::control::Pressure {
            disk_free: Some(3_100_000_000),
            ..Default::default()
        };
        let message = painted_notice(&rows, Some(&low), Some("copied hello"), 0, 120);
        assert!(message.contains("copied hello"), "{message}");
        assert!(!message.contains("Disk almost full"), "{message}");
        let scrolled = painted_notice(&rows, Some(&low), None, 3, 120);
        assert!(scrolled.contains("back, type to come down"), "{scrolled}");
        assert!(!scrolled.contains("Disk almost full"), "{scrolled}");
    }

    /// The whole screen with the naming box open over one idle shell.
    fn painted_prompt(prompt: &crate::run::Prompt, cols: u16, lines: u16) -> String {
        let rows = [row(1, "zsh", "idle")];
        paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols,
            lines,
            message: None,
            hint: None,
            palette: None,
            prompt: Some(prompt),
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        })
    }

    fn prompt(what: crate::run::Naming, text: &str, was: &str) -> crate::run::Prompt {
        crate::run::Prompt {
            text: text.to_string(),
            ..crate::run::Prompt::new(what, was)
        }
    }

    /// The escape that puts the caret `shown` columns into the naming box's field.
    fn caret_in_field(cols: u16, lines: u16, shown: usize) -> String {
        let b = PromptBox::at(cols, lines, &prompt(crate::run::Naming::Space, "", ""))
            .expect("the box fits");
        at(b.text_row() + 1, b.field_col() + shown + 1)
    }

    /// A copy toast draws the confirmation as a small box over the pane, and with no
    /// toast nothing of it is drawn.
    #[test]
    fn a_copy_toast_draws_a_small_box_over_the_pane() {
        let rows = [row(1, "zsh", "idle")];
        let spaces = spaces();
        let seen = sidebar::Seen::new();
        let unseen = sidebar::Unseen::new();
        let behind = crate::run::Behind {
            terminal: 0,
            from: 0,
            lines: Vec::new(),
            total: 0,
        };
        fn frame_of<'a>(
            rows: &'a [AgentRow],
            spaces: &'a [WorkspaceRow],
            seen: &'a sidebar::Seen,
            unseen: &'a sidebar::Unseen,
            behind: &'a crate::run::Behind,
            toast: Option<&'a str>,
        ) -> Frame<'a> {
            Frame {
                armed: None,
                drawer: None,
                rows,
                spaces,
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: None,
                cols: 80,
                lines: 24,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen,
                unseen,
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind,
                image_notice: None,
                toast,
                chrome: Default::default(),
            }
        }
        let painted = paint(&frame_of(
            &rows,
            &spaces,
            &seen,
            &unseen,
            &behind,
            Some("copied hello"),
        ));
        assert!(
            painted.contains("copied hello"),
            "no toast text: {painted:?}"
        );
        assert!(
            painted.contains("\u{256d}") && painted.contains("\u{2570}"),
            "no box around the toast: {painted:?}"
        );
        let plain = paint(&frame_of(&rows, &spaces, &seen, &unseen, &behind, None));
        assert!(
            !plain.contains("copied hello"),
            "a toast with nothing to say still drew: {plain:?}"
        );
    }

    /// The caret sits right after what has been typed.
    #[test]
    fn the_naming_box_cursor_sits_at_the_end_of_the_typed_text() {
        let painted = painted_prompt(&prompt(crate::run::Naming::Space, "ab", ""), 100, 24);
        assert!(
            painted.contains(&caret_in_field(100, 24, 2)),
            "no caret at the end of the typed text: {painted:?}"
        );
    }

    /// A name at the limit says so with a count, and the caret still sits after its last
    /// letter rather than on it. Behind the box, the tab's pill fades with the rest.
    #[test]
    fn a_name_at_the_limit_shows_the_count_and_a_caret_past_it() {
        let what = crate::run::Naming::RenameSession(1);
        let painted = painted_prompt(&prompt(what, &"x".repeat(what.limit()), ""), 100, 24);
        assert!(painted.contains("54/54"), "no count: {painted:?}");
        assert!(painted.contains("at the limit"), "{painted:?}");
        assert!(
            painted.contains(&caret_in_field(100, 24, 54)),
            "caret on the last letter: {painted:?}"
        );
        assert!(!painted.contains(&theme::tab_on()), "{painted:?}");
    }

    /// A name longer than the field, one given before today's limit, shows its end behind
    /// a `…`, and the caret sits after its last letter inside the box.
    #[test]
    fn a_name_wider_than_the_field_shows_its_end() {
        let long = format!("{}END", "x".repeat(80));
        let painted = painted_prompt(&prompt(crate::run::Naming::Remote, &long, ""), 70, 24);
        let b = PromptBox::at(70, 24, &prompt(crate::run::Naming::Remote, "", "")).expect("fits");
        assert!(painted.contains("\u{2026}"), "{painted:?}");
        assert!(painted.contains("xEND"), "{painted:?}");
        assert!(
            painted.contains(&caret_in_field(70, 24, b.span() - 1)),
            "{painted:?}"
        );
    }

    /// A rename opens empty over the name it has, shown in the field and in the note.
    #[test]
    fn a_rename_opens_empty_over_the_name_it_has() {
        let what = crate::run::Naming::RenameTerminal(1);
        let painted = painted_prompt(&prompt(what, "", "build logs"), 100, 24);
        assert!(painted.contains(" build logs"), "{painted:?}");
        assert!(
            painted.contains("empty keeps \"build logs\""),
            "{painted:?}"
        );
        assert!(painted.contains(&caret_in_field(100, 24, 0)), "{painted:?}");
        assert!(painted.contains("^r reset"), "{painted:?}");
        // A space has no default to go back to.
        let space = painted_prompt(
            &prompt(crate::run::Naming::SpaceSettings(1), "", "x"),
            100,
            24,
        );
        assert!(!space.contains("^r reset"), "{space:?}");
    }

    /// Each button is painted where a click on it lands, the answer last on the right.
    #[test]
    fn the_buttons_are_where_a_click_lands() {
        let what = crate::run::Naming::RenameTerminal(1);
        let asked = prompt(what, "", "");
        let b = PromptBox::at(100, 24, &asked).expect("fits");
        let buttons = b.buttons(what, None);
        let keys: Vec<u8> = buttons.iter().map(|b| b.key).collect();
        assert_eq!(keys, [0x15, 0x12, 0x1b, b'\r']);
        let painted = painted_prompt(&prompt(what, "", ""), 100, 24);
        for button in &buttons {
            assert!(
                painted.contains(&format!(" {} ", button.label)),
                "{painted:?}"
            );
            assert_eq!(
                prompt_click(100, 24, 0, &asked, button.row, button.col + 1),
                Some(BoxClick::Key(button.key))
            );
        }
        assert_eq!(prompt_click(100, 24, 0, &asked, buttons[0].row, 0), None);
        // A window too narrow for all of them keeps the answer.
        let narrow = PromptBox::at(24, 24, &asked)
            .expect("fits")
            .buttons(what, None);
        assert!(narrow.iter().any(|b| b.key == b'\r'), "{:?}", narrow.len());
    }

    /// A space's settings box: its colour as the pick of a row of six numbered swatches and
    /// `auto`.
    fn settings(
        pick: Option<u8>,
        machine: Option<qoop_runtime::control::LinkState>,
    ) -> crate::run::Prompt {
        crate::run::Prompt {
            ink: Some(crate::run::InkPick {
                was: None,
                now: pick,
            }),
            machine: machine.map(|link| ("devbox".to_string(), link)),
            ..prompt(crate::run::Naming::SpaceSettings(1), "", "devbox:api")
        }
    }

    /// The three connections the approved drawing shows: GitHub ready, Slack this computer
    /// could not reach (read and write), Linear whose sign-in expired.
    fn three_connections() -> Vec<qoop_runtime::control::SpaceConnection> {
        use qoop_runtime::control::{Health, HealthNote, SpaceConnection};
        let conn = |id: &str, label: &str, provider: &str, account: &str, write| SpaceConnection {
            connection: id.into(),
            label: label.into(),
            provider: provider.into(),
            write,
            account: Some(account.into()),
            health: None,
        };
        vec![
            conn("c1", "gh", "github", "qoopsy", false),
            SpaceConnection {
                health: Some(HealthNote {
                    state: Health::Unreachable,
                    since: TEST_NOW as u64,
                }),
                ..conn("c2", "work", "slack", "qoop.slack.com", true)
            },
            SpaceConnection {
                health: Some(HealthNote {
                    state: Health::Expired,
                    since: TEST_NOW as u64,
                }),
                ..conn("c3", "linear", "linear", "qoop", false)
            },
        ]
    }

    /// Space `web`'s settings box holding these connections, the keyboard on the first.
    fn sheet_of(conns: Vec<qoop_runtime::control::SpaceConnection>) -> crate::run::Prompt {
        crate::run::Prompt {
            ink: Some(crate::run::InkPick {
                was: None,
                now: None,
            }),
            skip: Some(crate::run::SkipPick {
                was: false,
                now: false,
            }),
            conns: Some(crate::run::ConnPick {
                rows: conns
                    .into_iter()
                    .map(|conn| crate::run::ConnRow {
                        write: conn.write,
                        remove: false,
                        conn,
                    })
                    .collect(),
                at: 0,
                asked: None,
                pending: false,
                kept: true,
            }),
            stop: 3,
            ..prompt(crate::run::Naming::SpaceSettings(1), "", "web")
        }
    }

    /// The settings box grows a connections section under name and colour, right of the
    /// column: each connection's label, provider, account, read or write and its problem in
    /// words, how to add one, and the buttons; at 80 columns each takes two rows and the long
    /// unreachable line stays with the wide box, as drawn.
    #[test]
    fn the_settings_box_lists_the_spaces_connections() {
        let asked = sheet_of(three_connections());
        let wide = strip(&painted_prompt(&asked, 120, 36));
        for said in [
            "space settings",
            "\u{25b8} connections",
            "\u{25b8} gh",
            "GitHub",
            "qoopsy",
            "[read]",
            "[write]",
            "qoop.slack.com",
            "\u{25cf} unreachable",
            "could not reach Slack at",
            "\u{25c6} expired",
            "sign in again on the phone or at qoop.si/connect",
            "add a connection on the phone, or in a terminal outside qoop:",
            "qoop connect use <label> --space web",
            "^u clear",
            "qass watches",
            "esc cancel",
            "\u{21b5} save",
            "w\u{2192}read/write",
            "x\u{2192}remove",
        ] {
            assert!(wide.contains(said), "{said:?} not in {wide:?}");
        }
        let narrow = strip(&painted_prompt(&asked, 80, 24));
        for said in [
            "GitHub, qoopsy",
            "Slack, qoop.slack.com",
            "\u{25cf} unreachable",
            "sign in again on the phone",
            "add on the phone, or outside qoop:",
            "qoop connect use <label> --space web",
            "\u{21b5} save",
        ] {
            assert!(narrow.contains(said), "{said:?} not in {narrow:?}");
        }
        assert!(!narrow.contains("could not reach"), "{narrow:?}");
        assert!(!narrow.contains("^u clear"), "{narrow:?}");
    }

    /// A remove staged on a connection says so in its row and the key row offers to keep it;
    /// with none yet the box says so and how to connect an account first.
    #[test]
    fn the_settings_box_says_a_staged_remove_and_none_yet() {
        let mut asked = sheet_of(three_connections());
        if let Some(pick) = asked.conns.as_mut() {
            pick.at = 1;
            pick.rows[1].remove = true;
        }
        let narrow = strip(&painted_prompt(&asked, 80, 24));
        assert!(narrow.contains("removes on save, x keeps it"), "{narrow:?}");
        assert!(narrow.contains("x\u{2192}keep"), "{narrow:?}");
        let mut empty = sheet_of(Vec::new());
        empty.stop = 0;
        let none = strip(&painted_prompt(&empty, 80, 24));
        for said in [
            "none yet",
            "to connect a new account first, run",
            "qoop connect",
            "tab\u{2192}next",
        ] {
            assert!(none.contains(said), "{said:?} not in {none:?}");
        }
        assert!(!none.contains("\u{2191}\u{2193}\u{2192}pick"), "{none:?}");
    }

    /// A click on a connection's rows picks it, a click on save saves, and the box never
    /// reaches into the column; a window too small for it gets the plain settings box.
    #[test]
    fn a_click_on_the_settings_box_lands_on_what_was_drawn() {
        let asked = sheet_of(three_connections());
        for (cols, lines) in [(120u16, 36u16), (80, 24)] {
            let left = left_for(cols, false, sidebar::WIDTH);
            let sheet = Sheet::at(cols, lines, left, &asked).expect("it fits");
            assert!(sheet.x0 >= left, "{cols}: {} < {left}", sheet.x0);
            assert_eq!(sheet.conns.len(), 3, "{cols}");
            for (i, rows) in &sheet.conns {
                for row in rows.clone() {
                    assert_eq!(
                        prompt_click(cols, lines, left, &asked, row, sheet.x0 + 4),
                        Some(BoxClick::Row(*i))
                    );
                }
            }
            let (row, col) = prompt_button(cols, lines, left, &asked, b'\r').expect("save");
            assert_eq!(
                prompt_click(cols, lines, left, &asked, row, col + 1),
                Some(BoxClick::Key(b'\r'))
            );
        }
        assert!(!prompt_sheet(
            60,
            16,
            left_for(60, false, sidebar::WIDTH),
            &asked
        ));
    }

    /// Nothing is cut: a twelve letter label on the narrowest box puts the status, or the
    /// staged remove, on a row of its own, and every word of each row is on screen.
    #[test]
    fn a_long_label_on_a_narrow_box_cuts_nothing() {
        let mut conns = three_connections();
        conns[1].label = "slackworkhq1".into();
        let mut asked = sheet_of(conns);
        let wanted = [
            "slackworkhq1",
            "Slack, qoop.slack.com",
            "\u{25cf} unreachable",
            "[write]",
            // The expired note wraps on a narrow box; its first words and its end both show.
            "sign in again",
            "qoop.si/connect",
            "qoop connect use <label> --space web",
        ];
        for (cols, lines, collapsed) in [(80u16, 30u16, false), (70, 30, true)] {
            let left = left_for(cols, collapsed, sidebar::WIDTH);
            assert!(Sheet::at(cols, lines, left, &asked).is_some(), "{cols}");
            let text = strip(&painted_sheet(&asked, cols, lines, collapsed));
            for said in wanted {
                assert!(text.contains(said), "{cols}: {said:?} not in {text:?}");
            }
        }
        if let Some(pick) = asked.conns.as_mut() {
            pick.at = 1;
            pick.rows[1].remove = true;
        }
        let text = strip(&painted_sheet(&asked, 80, 30, false));
        assert!(text.contains("removes on save,"), "{text:?}");
        assert!(text.contains("x keeps it"), "{text:?}");
    }

    /// A machine whose qoop predates connections says so in place of the list and the way to
    /// add one.
    #[test]
    fn a_machine_without_connections_says_to_update_it() {
        let mut asked = sheet_of(Vec::new());
        if let Some(pick) = asked.conns.as_mut() {
            pick.kept = false;
        }
        asked.machine = Some(("devbox".to_string(), qoop_runtime::control::LinkState::Up));
        let text = strip(&painted_prompt(&asked, 120, 36));
        assert!(text.contains("update qoop on that computer"), "{text:?}");
        assert!(!text.contains("none yet"), "{text:?}");
        assert!(!text.contains("qoop connect use"), "{text:?}");
    }

    /// A remote space's box names its machine where the problem was seen and where to run the
    /// add command; a name with spaces is quoted in that command.
    #[test]
    fn a_remote_spaces_box_names_its_machine_and_quotes_the_space() {
        let mut asked = sheet_of(three_connections());
        asked.was = "devbox:my web".to_string();
        asked.machine = Some(("devbox".to_string(), qoop_runtime::control::LinkState::Up));
        let text = strip(&painted_prompt(&asked, 120, 36));
        for said in [
            "devbox could not reach Slack at",
            "in a terminal on devbox, outside qoop:",
            "qoop connect use <label> --space 'my web'",
        ] {
            assert!(text.contains(said), "{said:?} not in {text:?}");
        }
        assert!(!text.contains("the Mac could not"), "{text:?}");
        // A local space keeps its words and its plain name.
        let mut local = sheet_of(three_connections());
        local.was = "my web".to_string();
        let text = strip(&painted_prompt(&local, 120, 36));
        assert!(text.contains("--space 'my web'"), "{text:?}");
        assert!(!text.contains("in a terminal on"), "{text:?}");
        // A local name with a colon is a name, not a machine and a space.
        local.was = "client:acme".to_string();
        let text = strip(&painted_prompt(&local, 120, 36));
        assert!(text.contains("client:acme"), "{text:?}");
        assert!(text.contains("--space client:acme"), "{text:?}");
    }

    /// A space name wider than the field is wrapped under its rule, never cut, and carries no
    /// machine prefix.
    #[test]
    fn a_long_space_name_wraps_in_the_settings_box() {
        let mut asked = sheet_of(three_connections());
        let long = "alpha bravo charlie delta echo foxtrot golf hotel india juliet";
        asked.was = format!("recep-macbook-pro:{long}");
        asked.machine = Some((
            "recep-macbook-pro".to_string(),
            qoop_runtime::control::LinkState::Up,
        ));
        for (cols, collapsed) in [(80u16, false), (70, true)] {
            let text = strip(&painted_sheet(&asked, cols, 30, collapsed));
            assert!(!text.contains("recep-macbook-pro:"), "{cols}: {text:?}");
            for word in ["alpha", "foxtrot", "juliet"] {
                assert!(text.contains(word), "{cols}: {word:?} not in {text:?}");
            }
        }
    }

    /// The prompt painted with the column folded or not.
    fn painted_sheet(
        prompt: &crate::run::Prompt,
        cols: u16,
        lines: u16,
        collapsed: bool,
    ) -> String {
        let rows = [row(1, "zsh", "idle")];
        paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols,
            lines,
            message: None,
            hint: None,
            palette: None,
            prompt: Some(prompt),
            menu: None,
            collapsed,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        })
    }

    /// More connections than rows: the ones around the picked one, with how many are above
    /// and below said in words, and none cut.
    #[test]
    fn a_long_list_of_connections_scrolls_with_the_pick() {
        let many: Vec<_> = (0..12)
            .map(|n| qoop_runtime::control::SpaceConnection {
                connection: format!("c{n}"),
                label: format!("gh{n}"),
                provider: "github".into(),
                write: false,
                account: Some("qoopsy".into()),
                health: None,
            })
            .collect();
        let mut asked = sheet_of(many);
        if let Some(pick) = asked.conns.as_mut() {
            pick.at = 11;
        }
        let narrow = strip(&painted_prompt(&asked, 80, 24));
        assert!(narrow.contains("\u{25b8} gh11"), "{narrow:?}");
        assert!(narrow.contains("more"), "{narrow:?}");
        assert!(!narrow.contains("gh0 "), "{narrow:?}");
    }

    /// The settings box shows the name, the six swatches with the pick in brackets, and on
    /// a remote space the computer and how it is reached; the buttons sit under all of it.
    #[test]
    fn the_settings_box_shows_the_colours_and_the_computer() {
        use qoop_runtime::control::LinkState;
        let painted = painted_prompt(&settings(Some(2), Some(LinkState::Up)), 100, 24);
        assert!(painted.contains("space settings"), "{painted:?}");
        assert!(painted.contains("colour"), "{painted:?}");
        assert!(
            painted.contains(&format!("{} 1 ", theme::swatch(0))),
            "{painted:?}"
        );
        assert!(
            painted.contains(&format!("{}[3]", theme::swatch(2))),
            "{painted:?}"
        );
        assert!(painted.contains(" auto "), "{painted:?}");
        assert!(painted.contains("computer  "), "{painted:?}");
        assert!(painted.contains("devbox"), "{painted:?}");
        assert!(painted.contains("connected"), "{painted:?}");
        assert!(painted.contains(" \u{21b5} save "), "{painted:?}");
        let here = painted_prompt(&settings(None, None), 100, 24);
        assert!(here.contains("[auto]"), "{here:?}");
        assert!(!here.contains("computer  "), "{here:?}");
        // The buttons move down past the extra rows, and a click finds them there.
        let asked = settings(None, Some(LinkState::Down));
        let (row, col) = prompt_button(100, 24, 0, &asked, b'\r').expect("a save button");
        let b = PromptBox::at(100, 24, &asked).expect("fits");
        assert_eq!(row, b.top + BOX_FIRST_ROW + 6 + 4);
        assert_eq!(
            prompt_click(100, 24, 0, &asked, row, col + 1),
            Some(BoxClick::Key(b'\r'))
        );
    }

    /// A click on a swatch picks its colour, on `auto` picks auto, and between two swatches
    /// picks nothing.
    #[test]
    fn a_swatch_click_picks_its_colour() {
        let asked = settings(Some(0), None);
        for pick in [Some(0), Some(3), Some(5), None] {
            let (row, col) = prompt_swatch(100, 24, 0, &asked, pick).expect("swatches shown");
            for c in col..col + 3 {
                assert_eq!(
                    prompt_click(100, 24, 0, &asked, row, c),
                    Some(BoxClick::Pick(pick))
                );
            }
        }
        let (row, col) = prompt_swatch(100, 24, 0, &asked, Some(1)).expect("shown");
        assert_eq!(prompt_click(100, 24, 0, &asked, row, col + 3), None);
    }

    /// Too narrow or too short for the row of colours, the box is the plain rename: no
    /// colour, nothing to pick, and the title says so.
    #[test]
    fn a_cramped_settings_box_is_the_plain_rename() {
        let asked = settings(Some(1), None);
        assert!(prompt_colours(100, 24, 0, &asked));
        for (cols, lines) in [(35, 24), (100, (TABS + STATUS + PROMPT_ROOMY + 2) as u16)] {
            assert!(!prompt_colours(cols, lines, 0, &asked), "{cols}x{lines}");
            assert_eq!(prompt_swatch(cols, lines, 0, &asked, Some(1)), None);
            let painted = painted_prompt(&asked, cols, lines);
            assert!(painted.contains("rename this space"), "{painted:?}");
            assert!(!painted.contains("colour"), "{painted:?}");
        }
    }

    /// A short window keeps the field, the note and the buttons, without the blank rows.
    #[test]
    fn a_short_window_gets_the_tight_box() {
        let lines = (TABS + STATUS + PROMPT_TIGHT) as u16;
        let asked = prompt(crate::run::Naming::Space, "ab", "");
        let b = PromptBox::at(80, lines, &asked).expect("the tight box fits");
        assert!(!b.roomy);
        assert!(PromptBox::at(80, lines - 1, &asked).is_none());
        let painted = painted_prompt(&asked, 80, lines);
        assert!(
            painted.contains(&caret_in_field(80, lines, 2)),
            "{painted:?}"
        );
    }

    /// A keys box taller than the window shows a page and says `j k` turn it: the next page
    /// holds the groups the first one could not.
    #[test]
    fn a_keys_box_taller_than_the_window_turns_its_pages() {
        let rows = [row(1, "zsh", "idle")];
        let paint_page = |keys_page: usize| {
            strip(&paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: None,
                cols: 60,
                lines: 24,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: Some(crate::run::Reading::Keybinds),
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Chrome {
                    keys_page,
                    ..Default::default()
                },
            }))
        };
        let (first, second) = (paint_page(0), paint_page(1));
        assert!(first.contains("j k more"), "{first}");
        // The turn stops at the real last page: one past it draws the same page.
        let last = keys_pages(60, 24) - 1;
        assert!(last >= 1 && keys_pages(200, 60) == 1);
        assert_ne!(paint_page(last), paint_page(last - 1));
        assert_eq!(paint_page(last + 1), paint_page(last));
        let last = KEY_GROUPS.last().unwrap().0;
        assert!(
            !first.contains(&format!(" {last} ")) && second.contains(last),
            "{second}"
        );
    }

    /// The keybind list is taller than an 80x24 window. It is clipped to fit, not skipped:
    /// skipped, the overlay painted nothing and still took the next key.
    #[test]
    fn the_keybinds_overlay_paints_on_an_80_by_24_window() {
        let rows = [row(1, "zsh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: Some(crate::run::Reading::Keybinds),
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("keys, after"), "no keys box on 80x24");
        assert!(
            !painted.contains("\x1b[25;"),
            "the box ran past the last row"
        );
    }

    #[test]
    fn the_terminals_output_the_tabs_and_both_panels_are_in_the_frame() {
        let rows = [row(1, "zsh", "idle"), row(2, "claude", "working")];
        let snapshot = snapshot(&["hello from the shell"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 2,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("hello from the shell"));
        // Once on the tab and once in the column: the bar says what is open in this
        // space and the panel says what it is doing.
        assert!(painted.matches("claude").count() >= 2, "{painted:?}");
        assert!(strip(&painted).contains("[d\u{2192}detach]"));
        assert!(painted.contains("agents"), "no agents panel: {painted:?}");
        assert!(
            painted.contains("app"),
            "the space is not named: {painted:?}"
        );
    }

    #[test]
    fn a_split_pane_is_not_a_top_tab_but_stays_in_the_sidebar() {
        let rows = [row(1, "zsh", "idle"), row(2, "claude", "working")];
        let panes = std::collections::BTreeMap::from([(2, 1)]);
        let snapshot = snapshot(&["hello from the shell"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes,
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 28,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // The tab bar is the first row: between the cursor address and the reset.
        let bar_start = painted.find("\x1b[1;").expect("no tab bar row");
        let bar_end = painted[bar_start..].find("\x1b[0m").expect("no bar reset");
        let bar = &painted[bar_start..bar_start + bar_end];
        assert!(bar.contains("zsh"), "tab missing from bar: {bar:?}");
        assert!(!bar.contains("claude"), "split pane leaked as tab: {bar:?}");
        assert!(
            painted.contains("claude"),
            "pane agent left sidebar: {painted:?}"
        );
    }

    #[test]
    fn unfocused_tabs_wear_the_focused_space_while_focus_keeps_the_pill() {
        // The bar shows one space's terminals: every unfocused tab wears that
        // space's ink, the one picked for it rather than the one its id gives, and only
        // the focused tab wears the pink pill.
        let rows = [row(1, "zsh", "idle"), row(3, "sh", "idle")];
        let mut picked = spaces();
        picked[0].ink = Some(4);
        let snapshot = snapshot(&["hello from the shell"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &picked,
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let bar_start = painted.find("\x1b[1;").expect("no tab bar row");
        let bar_end = painted[bar_start..].find("\x1b[0m").expect("no bar reset");
        let bar = &painted[bar_start..bar_start + bar_end];
        assert!(
            bar.contains(&crate::theme::tab_in(crate::theme::Role::Space(4))),
            "unfocused tab lost its space colour: {bar:?}"
        );
        assert!(
            bar.contains(&crate::theme::tab_on()),
            "focused tab lost its pink name: {bar:?}"
        );
    }

    #[test]
    fn a_focused_pane_marks_the_tab_it_sits_in() {
        // Panes are sub-terminals, never tabs: with the keyboard in one, the tab it is a
        // split of reads focused, so the bar still says where the keyboard is.
        let rows = [row(1, "zsh", "idle"), row(2, "claude", "working")];
        let panes = std::collections::BTreeMap::from([(2, 1)]);
        let snapshot = snapshot(&["hello from the shell"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: panes.clone(),
            space: Some(1),
            focused: 2,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let bar_start = painted.find("\x1b[1;").expect("no tab bar row");
        let bar_end = painted[bar_start..].find("\x1b[0m").expect("no bar reset");
        let addr_end = painted[bar_start..].find('H').expect("no bar address") + 1;
        let bar = &painted[bar_start + addr_end..bar_start + bar_end];
        assert!(bar.contains("zsh"), "tab missing from bar: {bar:?}");
        assert!(
            bar.contains(&format!("{} 1 zsh", crate::theme::tab_on())),
            "the tab holding the focused pane does not read focused: {bar:?}"
        );
        assert!(
            bar.contains('\u{00d7}'),
            "the holding tab has no close: {bar:?}"
        );
    }

    #[test]
    fn the_menu_teaches_the_key_each_row_replaces() {
        let rows = [row(1, "zsh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: Some((0, &crate::run::MenuKind::Main)),
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("new tab"), "menu missing row: {painted:?}");
        assert!(
            painted.contains("ctrl-a c"),
            "menu hides its key: {painted:?}"
        );
        assert!(painted.contains("split side by side"), "{painted:?}");
        assert!(painted.contains("space settings"), "{painted:?}");
        assert!(painted.contains("close tab"), "{painted:?}");
        assert!(
            painted.contains("ctrl-a x"),
            "close tab hides its key: {painted:?}"
        );
        assert!(painted.contains(" menu"), "menu missing title: {painted:?}");
        assert!(
            strip(&painted).contains("enter choose"),
            "menu missing hint: {painted:?}"
        );
    }

    /// The row with the keyboard in the menu and the find palette leads with `▸` and is bold, in
    /// colour and without it: the raised ground alone is 1.25 to 1 on a dark terminal, and
    /// without colour a bold row read like the palette's bold headings.
    #[test]
    fn the_keyboards_row_in_the_menu_and_the_palette_is_marked_without_colour_too() {
        use crate::colorlevel::{Level, TEST_LEVEL};
        let rows = [row(1, "zsh", "idle"), row(2, "claude", "working")];
        let palette = Palette::open();
        let paint_with = |menu, palette| {
            paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: None,
                cols: 120,
                lines: 40,
                message: None,
                hint: None,
                palette,
                prompt: None,
                menu,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind {
                    terminal: 0,
                    from: 0,
                    lines: Vec::new(),
                    total: 0,
                },
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            })
        };
        for level in [None, Some(Level::Mono)] {
            TEST_LEVEL.with(|c| c.set(level));
            let menu = paint_with(Some((1, &crate::run::MenuKind::Main)), None);
            let found = paint_with(None, Some(&palette));
            for (what, painted) in [("menu", menu), ("palette", found)] {
                // Bold on top of the raised ground, then the marker.
                let marked = format!("{}\x1b[1m\u{25b8}", theme::selected());
                assert!(
                    painted.contains(&marked),
                    "{what} at {level:?}: {painted:?}"
                );
                assert_eq!(
                    strip(&painted).matches('\u{25b8}').count(),
                    1,
                    "{what} at {level:?}: one row has the keyboard"
                );
                // The marker has its own column: the picked name stands where the others do.
                if what == "menu" {
                    let rows = strip(&painted);
                    assert!(
                        rows.contains("\u{25b8} new space") && rows.contains("\u{2502}  new tab"),
                        "{rows}"
                    );
                }
            }
        }
        TEST_LEVEL.with(|c| c.set(None));
    }

    /// A notice that ends on its key keeps the key when the row is short: the words go first.
    #[test]
    fn a_short_notice_row_keeps_the_key() {
        let said = fit_notice("the questions are on qass's screen: ctrl-a Q", 40);
        assert!(said.trim_end().ends_with("\u{2026}: ctrl-a Q"), "{said:?}");
        assert!(width::width(&said) <= 40);
        assert_eq!(
            fit_notice("short: ctrl-a Q", 40).trim_end(),
            "short: ctrl-a Q"
        );
    }

    /// A plugin's title comes from its manifest: on the notice row it is cut to the row and
    /// carries nothing a terminal would act on, at the widths the interface is checked at.
    #[test]
    fn a_plugin_actions_notice_fits_and_is_clean() {
        let title = format!("\x1b[2J{}\r", "a very long plugin action title ".repeat(5));
        let named = crate::plugins::named(&title, "someone.long-plugin-id");
        for notice in [
            format!("starting {named}"),
            crate::plugins::ran_notice(&named, &Ok(())),
            crate::plugins::ran_notice(
                &named,
                &Err(crate::plugins::Failed::Said(
                    "plugin action not found".into(),
                )),
            ),
        ] {
            for cols in [60, 80] {
                let said = fit_notice(&notice, cols);
                assert_eq!(width::width(&said), cols, "{said:?}");
                assert!(said.chars().all(width::drawn), "{said:?}");
            }
        }
        let failed = crate::plugins::ran_notice(
            &named,
            &Err(crate::plugins::Failed::Said(
                "plugin action not found".into(),
            )),
        );
        assert!(
            fit_notice(&failed, 60).contains("see qoop plugin ls"),
            "what to do survives the cut"
        );
        assert_eq!(
            fit_notice(crate::plugins::HOST_DOWN_NOTICE, 60).trim_end(),
            crate::plugins::HOST_DOWN_NOTICE
        );
    }

    #[test]
    fn the_menu_is_centred_not_hugging_the_column() {
        let rows = crate::run::menu_rows(&crate::run::MenuKind::Main);
        let Some((left, top, w, height)) = menu_rect(80, 24, &rows, " menu") else {
            panic!("no menu rect on 80x24");
        };
        // At 24 rows the blanks between the groups give way to the choices.
        let choices = rows.iter().filter(|(name, _)| !name.is_empty()).count();
        assert_eq!(height, choices + 3);
        assert_eq!(left, (80 - w) / 2, "menu not centred across");
        assert_eq!(top, (24 - height) / 2, "menu not centred down");
        assert!(left > 0, "menu still hugs the left edge");
        // With the room, every row and blank: a click on a row past a blank takes that row.
        let Some((left, top, _, height)) = menu_rect(80, 40, &rows, " menu") else {
            panic!("no menu rect on 80x40");
        };
        assert_eq!(height, rows.len() + 3);
        let gap = rows.iter().position(|(name, _)| name.is_empty()).unwrap();
        let at = |line: usize| (top + BOX_FIRST_ROW + line + 1) as u16;
        let col = (left + 3 + 1) as u16;
        assert_eq!(
            menu_row_at(80, 40, &rows, " menu", 0, (at(gap + 1), col)),
            Some(gap + 1)
        );
        assert_eq!(
            menu_row_at(80, 40, &rows, " menu", 0, (at(gap), col)),
            Some(gap)
        );
    }

    #[test]
    fn the_palette_names_its_filters_and_keeps_the_one_in_force_when_narrow() {
        assert_eq!(palette_chips(Filter::All, "", 58), Filter::ORDER.to_vec());
        let long = "x".repeat(40);
        assert_eq!(
            palette_chips(Filter::Spaces, &long, 58),
            vec![Filter::Spaces],
            "a long query hid the filter in force"
        );
        assert!(palette_chips(Filter::All, &long, 58).is_empty());
        // The row the chips share is still exactly the box: query room plus chips.
        let chips = palette_chips(Filter::All, "", 58);
        assert_eq!(chips_width(&chips), 31);
    }

    /// A list longer than the window scrolls with the pick instead of running off the screen or
    /// not drawing at all, and a click lands on the row drawn where it lands.
    #[test]
    fn a_long_menu_scrolls_with_the_pick_and_a_click_takes_what_is_drawn() {
        let rows: Vec<(String, String)> = (0..40)
            .map(|i| (format!("row {i}"), String::new()))
            .collect();
        let Some((left, top, _, height)) = menu_rect(80, 24, &rows, " list") else {
            panic!("a long list still draws");
        };
        let shown = height - 3;
        assert_eq!(shown, 19);
        assert!(top + height <= 24);
        assert_eq!(menu_first(40, shown, 0), 0);
        assert_eq!(
            menu_first(40, shown, 18),
            0,
            "no scroll while the pick is in view"
        );
        assert_eq!(menu_first(40, shown, 30), 30 + 1 - shown);
        assert_eq!(menu_first(40, shown, 39), 40 - shown);
        let first_line = (top + BOX_FIRST_ROW + 1) as u16;
        let col = (left + 3 + 1) as u16;
        assert_eq!(
            menu_row_at(80, 24, &rows, " list", 30, (first_line, col)),
            Some(30 + 1 - shown)
        );
        assert_eq!(
            menu_row_at(80, 24, &rows, " list", 0, (first_line, col)),
            Some(0)
        );
    }

    #[test]
    fn a_title_wider_than_the_pane_still_shows_the_menu() {
        let rows = vec![("claude".to_string(), String::new())];
        let title = format!(" new agent in {}, nothing earlier here", "x".repeat(60));
        assert!(menu_rect(40, 24, &rows, &title).is_some());
    }

    #[test]
    fn a_menu_click_address_matches_the_painted_rows() {
        // Row 0 sits right under the top edge, which carries the title.
        let rows = crate::run::menu_rows(&crate::run::MenuKind::Main);
        let Some((left, top, _, _)) = menu_rect(80, 24, &rows, " menu") else {
            panic!("no menu rect on 80x24");
        };
        let row = (top + BOX_FIRST_ROW + 4 + 1) as u16;
        let col = (left + 3 + 1) as u16;
        assert_eq!(
            menu_row_at(80, 24, &rows, " menu", 0, (row, col)),
            Some(5),
            "split side by side, the blank before it left out at 24 rows"
        );
        assert_eq!(
            menu_row_at(80, 24, &rows, " menu", 0, (1, 1)),
            None,
            "outside reads as a row"
        );
    }

    #[test]
    fn a_terminal_line_cannot_overwrite_the_rule_or_run_past_the_window() {
        let rows = [row(1, "zsh", "idle")];
        let long = "x".repeat(500);
        let snapshot = snapshot(&[&long]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 40,
            lines: 5,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let (pane_cols, _) = pane_size(40, 5);
        // Exactly the pane's width of it, and not one column more.
        assert!(painted.contains(&"x".repeat(pane_cols as usize)));
        assert!(!painted.contains(&"x".repeat(pane_cols as usize + 1)));
    }

    #[test]
    fn a_frame_with_no_snapshot_yet_still_paints() {
        let rows = [row(1, "zsh", "starting")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 40,
            lines: 5,
            message: Some("starting a terminal"),
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("starting a terminal"));
    }

    #[test]
    fn a_coloured_run_reaches_the_screen_and_is_closed_after_it() {
        let mut snapshot = snapshot(&["red then plain"]);
        snapshot.styles = vec![vec![SpanWire {
            at: 0,
            len: 3,
            fg: Some(ColourWire::Indexed { i: 1 }),
            bg: None,
            attrs: attrs::BOLD,
            link: None,
        }]];
        let rows = [row(1, "sh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            // Wide enough that the whole run fits beside the column, since what is being
            // read is where the colour stops and not where the pane does, and tall enough
            // for a pane under the tab bar and over the two status rows.
            cols: 60,
            lines: 5,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // Bold and red on, the text, and then off again: a run that is not closed leaks its
        // colour into the rest of the screen, which is the whole pane and then the status
        // line.
        assert!(painted.contains("\x1b[1;31mred"), "{painted:?}");
        assert!(painted.contains("\x1b[0m"), "{painted:?}");
        assert!(painted.contains("then plain"));
    }

    #[test]
    fn an_unstyled_row_carries_no_escape_of_its_own() {
        // The common case, and the one that must not pay for the feature: a plain row is
        // the same bytes it was before colour existed.
        let snapshot = snapshot(&["plain"]);
        let rows = [row(1, "sh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 50,
            lines: 5,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // The row the shell printed, found by what it printed and then read as bytes. The
        // chrome around it resets after every piece it paints, so the pane's own run
        // starts at one of those resets; which rule glyph precedes it depends on whether
        // the panel drew a separator on that row, and that is not what is being tested.
        let (pane_cols, _) = pane_size(50, 5);
        let pane = painted
            .split(theme::RESET)
            .map(|after| after.split('\x1b').next().unwrap_or_default())
            .find(|piece| piece.starts_with("plain"))
            .unwrap_or_else(|| panic!("the pane never drew its row: {painted:?}"));
        // The whole row and nothing else in it, and not one escape of its own.
        assert_eq!(width::width(pane), pane_cols as usize, "{pane:?}");
        assert!(!pane.contains('\x1b'), "{pane:?}");
    }

    #[test]
    fn a_colour_run_lines_up_with_a_wide_character() {
        // The run is in cells and the paint is in columns. A style that started on the
        // spacer of a wide character would colour the wrong glyph.
        let mut snapshot = snapshot(&["中 X"]);
        snapshot.styles = vec![vec![SpanWire {
            at: 2,
            len: 1,
            fg: Some(ColourWire::Indexed { i: 2 }),
            bg: None,
            attrs: 0,
            link: None,
        }]];
        let rows = [row(1, "sh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 30,
            lines: 5,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // `X` is at cell 2, so it is the green one, and the character before it is not.
        assert!(painted.contains("\x1b[32mX"), "{painted:?}");
    }

    /// Where the cursor goes is where the person is looking, and both conversions it needs
    /// were wrong in opposite directions.
    #[test]
    fn the_cursor_column_counts_columns_and_not_cells() {
        // A right trimmed row: the shell printed `"$ "` and the snapshot carries `"$"`, so
        // the cursor is in a cell the string does not have. It is one column past the `$`.
        assert_eq!(cursor_column("$", 2), 2);
        assert_eq!(cursor_column("", 0), 0);
        assert_eq!(cursor_column("", 7), 7);
        // Plain text, where cells and columns are the same number.
        assert_eq!(cursor_column("abc", 3), 3);
        assert_eq!(cursor_column("abc", 1), 1);
        // A wide character is two columns in one cell, and the grid's spacer after it is a
        // cell that is no columns at all.
        assert_eq!(cursor_column("\u{4e2d} X", 3), 3);
        assert_eq!(cursor_column("\u{4e2d} X", 1), 2);
        assert_eq!(cursor_column("\u{4e2d} \u{4e2d} ", 4), 4);
    }

    #[test]
    fn the_cursor_lands_on_the_column_the_shell_is_typing_at() {
        let mut snapshot = snapshot(&["$"]);
        snapshot.cursor = (0, 2);
        let rows = [row(1, "sh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // One row down for the tab bar, and the pane starts after the column and its rule.
        let want = format!("\x1b[{};{}H", 1 + TABS, 2 + sidebar::WIDTH + 2);
        assert!(
            painted.ends_with(&format!("{want}\x1b[?25h")),
            "{painted:?}"
        );
    }

    /// A cursor the program hid stays hidden: no placement, no show. A shown
    /// cursor painted over a child that hid its own is the flicker.
    #[test]
    fn a_hidden_snapshot_cursor_is_neither_placed_nor_shown() {
        let mut snapshot = snapshot(&["$"]);
        snapshot.cursor = (0, 2);
        snapshot.modes.cursor_visible = false;
        let rows = [row(1, "sh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let placed = format!("\x1b[{};{}H", 1 + TABS, 2 + sidebar::WIDTH + 2);
        assert!(!painted.contains(&placed), "hid cursor placed: {painted:?}");
        assert!(!painted.contains("?25h"), "hid cursor shown: {painted:?}");
    }

    /// The menu, the close box and the questions hold the keyboard: the child's caret behind
    /// them is not where typing goes, so it is neither placed nor shown.
    #[test]
    fn a_box_holding_the_keyboard_hides_the_childs_cursor() {
        let mut snapshot = snapshot(&["$"]);
        snapshot.cursor = (0, 2);
        let rows = [row(1, "claude", "working")];
        let (spaces, seen, unseen) = (spaces(), sidebar::Seen::new(), sidebar::Unseen::new());
        let behind = crate::run::Behind::default();
        let mut questions = crate::asks::Pane::new();
        questions.focus = true;
        let frame = |menu, closing, asks| Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 100,
            lines: 30,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Chrome {
                closing,
                asks,
                ..Default::default()
            },
        };
        assert!(paint(&frame(None, None, None)).ends_with("\x1b[?25h"));
        let menu = Some((0, &crate::run::MenuKind::Main));
        let keys = Frame {
            reading: Some(crate::run::Reading::Keybinds),
            ..frame(None, None, None)
        };
        for (what, painted) in [
            ("menu", paint(&frame(menu, None, None))),
            ("close box", paint(&frame(None, Some(1), None))),
            ("questions", paint(&frame(None, None, Some(&questions)))),
            ("keys", paint(&keys)),
        ] {
            assert!(!painted.contains("?25h"), "{what}: {painted:?}");
        }
    }

    /// Under the floor the screen says how big it must be and how big it is, wrapped on words,
    /// no row wider than the window and none below it.
    #[test]
    fn under_the_floor_the_screen_says_how_big_it_must_be() {
        for (cols, lines) in [(39u16, 12u16), (20, 6), (8, 3)] {
            let said = too_small(cols, lines);
            let rows: Vec<&str> = said.split("\x1b[").filter(|r| r.contains(";1H")).collect();
            assert!(!rows.is_empty() && rows.len() <= lines as usize, "{said:?}");
            for row in &rows {
                let text = row.split_once('H').unwrap().1.split('\x1b').next().unwrap();
                assert!(width::width(text) <= cols as usize, "{cols}: {text:?}");
            }
            let plain = strip(&said);
            if lines >= 6 {
                assert!(plain.contains("40 x 12"), "{plain:?}");
            }
        }
    }

    /// A window too narrow for the left column is a real one: two panes side by side in a
    /// tmux split. Painting the column anyway made every row wider than the terminal, so
    /// every row wrapped, the screen slid, and every position written after that addressed
    /// the wrong row.
    #[test]
    fn a_window_too_narrow_for_the_left_column_paints_no_wider_than_it_is() {
        let rows = [row(1, "sh", "idle")];
        let snapshot = snapshot(&["x".repeat(200).as_str()]);
        for cols in [1u16, 5, 10, 20, 23, 24, 25, 40] {
            let painted = paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: Some(&snapshot),
                cols,
                lines: 6,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            });
            // Every positioned run, measured as a terminal measures it.
            for run in painted.split("\x1b[").skip(1) {
                let Some(text) = run.strip_suffix("").and_then(|r| r.split_once('H')) else {
                    continue;
                };
                let drawn = text.1.split('\x1b').next().unwrap_or_default();
                assert!(
                    width::width(drawn) <= cols as usize,
                    "{cols} columns, painted {} of them: {drawn:?}",
                    width::width(drawn)
                );
            }
        }
    }

    /// A terminal that has produced nothing yet is every terminal for its first moments,
    /// and it still has to have a cursor: the frame turns the cursor off before painting.
    #[test]
    fn the_cursor_comes_back_on_even_before_the_first_snapshot() {
        let rows = [row(1, "sh", "starting")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 40,
            lines: 5,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("\x1b[?25l"));
        assert!(painted.ends_with("\x1b[?25h"), "{painted:?}");
    }

    /// A carried row paints its chip beside the pointer, the rectangle it would take over
    /// the pane, and its own row dimmed in place.
    #[test]
    fn a_carried_row_shows_its_chip_its_outline_and_its_faded_row() {
        let rows = [row(1, "claude", "idle"), row(2, "codex", "working")];
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let behind = crate::run::Behind::default();
        let panes = std::collections::BTreeMap::new();
        let spaces = spaces();
        let drag = DragPaint {
            carried: vec![2],
            space: None,
            chip: (
                "..".to_string(),
                theme::Role::Working,
                "carried".to_string(),
            ),
            pointer: (6, 50),
            rule: None,
            outline: Some((3, 60, 5, 10)),
        };
        let frame = Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes,
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 80,
            lines: 28,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Chrome {
                drag: Some(&drag),
                ..Default::default()
            },
        };
        let out = paint(&frame);
        let chip = format!(
            "{}{} ..",
            at(6, 52),
            theme::selected_in(theme::Role::Working)
        );
        assert!(
            out.contains(&chip),
            "the chip two columns right of the pointer"
        );
        assert!(out.contains("carried "), "{:?}", strip(&out));
        assert!(
            out.contains(&format!("{}\u{256d}", at(3, 60))),
            "top left corner"
        );
        let bottom = format!("{}\u{2570}{}\u{256f}", at(7, 60), "\u{2500}".repeat(8));
        assert!(out.contains(&bottom), "bottom edge, both corners");
        assert!(
            out.contains(&format!("{}\u{2502}", at(4, 69))),
            "right edge"
        );
        // The carried row is written in one faint ink, nothing else on it.
        let faint = theme::fg(theme::Role::Faint);
        let column = frame.column();
        let panel = sidebar::rows_folded(&column, column_rows(28), None);
        let carried = panel
            .iter()
            .find(|(_, hit)| *hit == Some(sidebar::Hit::Terminal(2)))
            .map(|(line, _)| line.text.clone())
            .expect("drawn");
        assert!(out.contains(&format!("{faint}{carried}{}", theme::RESET)));
        // And without the drag none of it is there.
        let still = paint(&Frame {
            chrome: Chrome::default(),
            ..frame
        });
        assert!(!still.contains("carried"));
    }

    /// The last answer covers every row of the pane: its title on the first, the page
    /// under it, blank rows past its end, and the key row says how to read it.
    #[test]
    fn an_open_answer_covers_the_pane_and_the_key_row_says_how_to_read_it() {
        let rows = [row(1, "claude", "idle")];
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let behind = crate::run::Behind::default();
        let panes = std::collections::BTreeMap::new();
        let spaces = spaces();
        let frame = Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes,
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Chrome {
                answer: true,
                ..Default::default()
            },
        };
        let answer = crate::answer::Answer::new(
            "claude".into(),
            "# Done\n\nThe key row follows the keyboard.".into(),
        );
        let mut out = String::new();
        paint_answer(&frame, &answer, &mut out);
        let (pane_cols, pane_rows) = pane_size_for(80, 24, false, 0, sidebar::WIDTH);
        let moves = |out: &str| {
            (0..pane_rows as usize)
                .filter(|i| out.contains(&at(TABS + 1 + i, sidebar::WIDTH + 2)))
                .count()
        };
        assert_eq!(
            moves(&out),
            pane_rows as usize,
            "a pane row was left showing through"
        );
        // The focus view too, with one event or none: a short list covers the pane.
        for events in [vec![], vec![focus_event("tool", "Read foo.rs")]] {
            let mut out = String::new();
            paint_focus(&frame, &events, 0, &mut out);
            assert_eq!(moves(&out), pane_rows as usize, "{out:?}");
            assert_eq!(
                strip(&out).chars().filter(|c| *c != '\n').count(),
                pane_cols as usize * pane_rows as usize,
                "{out:?}"
            );
        }
        let shown = strip(&out);
        assert!(shown.contains("last answer: claude"), "{shown:?}");
        assert!(
            shown.contains("Done") && shown.contains("follows the keyboard"),
            "{shown:?}"
        );
        let painted = paint(&frame);
        assert!(
            strip(&painted).contains("j/k scroll"),
            "the key row did not say how to read"
        );
    }
    /// An agent tab's questions pane with the keyboard: the row names its own keys, and on a
    /// short row the way back to the agent stays.
    #[test]
    fn the_key_row_names_the_questions_panes_keys() {
        let row = |cols| strip(&key_row(KeyContext::Questions, Place::default(), cols));
        assert_eq!(
            row(200).trim_end(),
            " questions: [1-9\u{2192}answer] [enter\u{2192}open] [r\u{2192}reply] \
             [q\u{2192}hand to qass] [s\u{2192}task] [j k\u{2192}move] [esc\u{2192}back to the agent]"
        );
        let short = row(60);
        assert_eq!(width::width(&short), 60);
        assert!(
            short.contains("[esc\u{2192}back to the agent]") && short.contains("[1-9"),
            "{short:?}"
        );
    }

    /// The key row follows the keyboard: the prefix commands in the pane, what the column
    /// answers to after a click in it, every command while `ctrl-a` waits. Each drops its
    /// least used entries on a short row and keeps the way out on every one.
    #[test]
    fn the_key_row_follows_the_keyboard_and_keeps_the_way_out() {
        let open = Place {
            fold: true,
            panes: true,
            spaces: true,
            ..Place::default()
        };
        let plain = |context, cols| strip(&key_row(context, open, cols));
        let pane = plain(KeyContext::Pane, 200);
        assert!(pane.starts_with(" ctrl-a: [space\u{2192}find]"), "{pane:?}");
        let column = plain(KeyContext::Sidebar, 200);
        assert!(column.contains("[click\u{2192}open]"), "{column:?}");
        assert!(column.contains("[g\u{2192}tree/priority]"), "{column:?}");
        let prefix = plain(KeyContext::Prefix, 200);
        assert!(
            !prefix.contains("ctrl-a:"),
            "the prefix is already down: {prefix:?}"
        );
        assert!(prefix.contains("[z\u{2192}zoom]"), "{prefix:?}");
        for context in [KeyContext::Pane, KeyContext::Sidebar, KeyContext::Prefix] {
            for cols in [5usize, 10, 11, 18, 20, 40, 80, 120, 200] {
                let row = plain(context, cols);
                assert_eq!(width::width(&row), cols, "{context:?} at {cols}: {row:?}");
                // Under one bracketed entry the way out is said plainly, cut to fit.
                // The narrowest entry is `[d→detach]`, eleven columns with its gap.
                assert!(
                    row.contains("[d\u{2192}detach]") || (cols < 11 && row.starts_with(" d")),
                    "{context:?} at {cols}: {row:?}"
                );
            }
        }
        // The cut takes the highest rank first, the latest of a rank first: at eighty
        // columns fold, focus and split go and the rest stay in order.
        assert_eq!(
            plain(KeyContext::Pane, 80).trim_end(),
            " ctrl-a: [space\u{2192}find] [c\u{2192}new tab] [n\u{2192}next] [m\u{2192}menu] [?\u{2192}keys] [d\u{2192}detach]"
        );
        // Where nothing folds the row offers no fold, and the strip has no edge to drag.
        let strip_place = Place {
            collapsed: true,
            ..Place::default()
        };
        let strip_row = strip(&key_row(KeyContext::Sidebar, strip_place, 200));
        assert!(!strip_row.contains("fold"), "{strip_row:?}");
        assert!(!strip_row.contains("drag edge"), "{strip_row:?}");
        assert!(
            strip_row.contains("[b\u{2192}show column]"),
            "{strip_row:?}"
        );
    }

    /// The key names on the status rows are words a person reads: in the light palette they
    /// take the brand's text ink (94, 4.9 to 1 on the status ground), never the mark's 202.
    #[test]
    fn the_status_rows_key_names_read_on_the_light_ground() {
        crate::theme::TEST_LIGHT.with(|c| c.set(Some(true)));
        let row = key_row(KeyContext::Prefix, Place::default(), 200);
        let mode = mode_row("resize", &[("h j k l", "move")], "", 80);
        crate::theme::TEST_LIGHT.with(|c| c.set(None));
        for painted in [row, mode] {
            assert!(!painted.contains("38;5;202m"), "{painted:?}");
            assert!(painted.contains("38;5;94m"), "{painted:?}");
        }
    }

    /// While `ctrl-a` waits the row reads in the keys box's groups, offers no key that
    /// would do nothing here, and a group whose keys all went takes its name with it.
    #[test]
    fn the_prefix_row_is_grouped_and_offers_only_what_works_here() {
        let row = |place, cols| strip(&key_row(KeyContext::Prefix, place, cols));
        let one = row(Place::default(), 400);
        let tab = one.find("  tab [c\u{2192}new]").expect(&one);
        let pane = one.find("  pane [v/-\u{2192}split]").expect(&one);
        let space = one.find("  space [w\u{2192}new]").expect(&one);
        let general = one.find("  general [space\u{2192}find]").expect(&one);
        assert!(tab < pane && pane < space && space < general, "{one:?}");
        // One pane, one space, off qass's tab, priority view: nothing that would be refused.
        for gone in ["[T", "[i", "[z", "[o", "[e", "[=", "[s/S", "[f\u{2192}"] {
            assert!(
                !one.contains(gone),
                "{gone} offered where it does nothing: {one:?}"
            );
        }
        let all = row(
            Place {
                fold: true,
                panes: true,
                qass: true,
                qass_split: true,
                spaces: true,
                ..Place::default()
            },
            400,
        );
        for there in [
            "[T\u{2192}fold pane]",
            "[z\u{2192}zoom]",
            "[s/S\u{2192}next/prev]",
            "[f\u{2192}fold]",
        ] {
            assert!(all.contains(there), "{there} missing: {all:?}");
        }
        // qass's tab with the right column: no title folds, and `T` is the column's key.
        let qass = |column| {
            let place = Place {
                qass: true,
                qass_split: true,
                column,
                ..Place::default()
            };
            strip(&key_row(KeyContext::Qass, place, 400))
        };
        assert!(qass(false).contains("[click title\u{2192}fold or open]"));
        let column = qass(true);
        assert!(!column.contains("click title"), "{column:?}");
        assert!(column.contains("[T\u{2192}column]"), "{column:?}");
        // Short rows drop keys, never leave a name with nothing after it.
        let names = ["tab", "pane", "space", "general"];
        for cols in [40usize, 60, 80, 100, 120, 160] {
            let short = row(Place::default(), cols);
            let words: Vec<&str> = short.split_whitespace().collect();
            for (at, word) in words.iter().enumerate() {
                if names.contains(word) {
                    let next = words.get(at + 1).copied().unwrap_or("");
                    assert!(
                        next.starts_with('['),
                        "{word} with no key at {cols}: {short:?}"
                    );
                }
            }
        }
    }
    /// The way out is the one key a person stuck in here has to be able to read, so it is
    /// never the one the cut takes.
    #[test]
    fn the_key_list_always_keeps_the_way_out() {
        let rows = [row(1, "sh", "idle")];
        for cols in [40u16, 60, 80, 100, 200] {
            let painted = paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: None,
                cols,
                lines: 24,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            });
            let keys = strip(painted.rsplit(&at(24, 1)).next().unwrap_or_default());
            assert!(
                keys.contains("[d\u{2192}detach]"),
                "{cols} columns: no way out on the key row: {keys:?}"
            );
            assert!(
                width::width(&keys) <= cols as usize,
                "{cols} columns: the key row is wider than the window: {keys:?}"
            );
        }
    }

    /// `t` is offered where it does something: on an agent's tab, never on a shell's.
    #[test]
    fn the_chat_key_is_on_the_key_row_of_an_agent_tab_only() {
        let mut shell = row(2, "zsh", "idle");
        shell.agent = false;
        let rows = [row(1, "claude", "idle"), shell];
        let keys = |focused: u32, cols: u16| {
            let painted = paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused,
                snapshot: None,
                cols,
                lines: 24,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            });
            strip(painted.rsplit(&at(24, 1)).next().unwrap_or_default())
        };
        assert!(
            keys(1, 120).contains("[t\u{2192}chat]"),
            "{:?}",
            keys(1, 120)
        );
        assert!(
            !keys(2, 120).contains("[t\u{2192}chat]"),
            "{:?}",
            keys(2, 120)
        );
        // Short rows drop it before the way out.
        assert!(keys(1, 60).contains("[d\u{2192}detach]"));
    }

    /// How many commands there are, the one number the list below and the match share.
    const COMMANDS: usize = 48;

    /// A command's place in the list, checked against [`COMMANDS`] when this compiles.
    const fn place(at: usize) -> usize {
        assert!(at < COMMANDS, "a command numbered past COMMANDS");
        at
    }

    /// Where the keys overlay teaches a command: the start of its line, and the command's
    /// place in the list below.
    ///
    /// A new command fails to compile three times over until it is taught: the match here
    /// wants an arm, its number has to be under [`COMMANDS`] (checked at compile time), and
    /// raising [`COMMANDS`] makes the list below, an array of exactly that many, one short.
    /// A key nobody can find from inside is a key most people never press.
    fn taught_as(action: &crate::keys::Action) -> (usize, Option<&'static str>) {
        use crate::keys::Action;
        match action {
            // Typing is not a command: it goes to the terminal.
            Action::Input(_) => (const { place(0) }, None),
            Action::Next => (const { place(1) }, Some("ctrl-a n/p")),
            Action::Previous => (const { place(2) }, Some("ctrl-a n/p")),
            Action::Create => (const { place(3) }, Some("ctrl-a c")),
            Action::Close => (const { place(4) }, Some("ctrl-a x/P")),
            Action::Detach => (const { place(5) }, Some("ctrl-a d")),
            Action::Click { .. } => (const { place(6) }, Some("click")),
            Action::Drag { .. } => (const { place(7) }, Some("drag")),
            Action::Release { .. } => (const { place(8) }, Some("drag")),
            Action::Wheel { .. } => (const { place(9) }, Some("wheel")),
            Action::Redraw => (const { place(10) }, Some("ctrl-a l")),
            Action::NextSpace => (const { place(11) }, Some("ctrl-a s/S")),
            Action::PreviousSpace => (const { place(12) }, Some("ctrl-a s/S")),
            Action::CreateSpace => (const { place(13) }, Some("ctrl-a w")),
            Action::CloseSpace => (const { place(14) }, Some("ctrl-a W")),
            Action::Rename => (const { place(15) }, Some("ctrl-a r")),
            Action::SpaceSettings => (const { place(16) }, Some("ctrl-a R")),
            Action::Collapse => (const { place(17) }, Some("ctrl-a b")),
            Action::Update => (const { place(18) }, Some("ctrl-a U")),
            Action::Menu => (const { place(19) }, Some("ctrl-a m")),
            Action::Keybinds => (const { place(20) }, Some("ctrl-a ?")),
            Action::Tab(_) => (const { place(21) }, Some("ctrl-a 1..9")),
            Action::Palette => (const { place(22) }, Some("ctrl-a space")),
            Action::ToggleView => (const { place(23) }, Some("ctrl-a g")),
            Action::Focus => (const { place(24) }, Some("ctrl-a F")),
            Action::SplitV => (const { place(25) }, Some("ctrl-a v/-")),
            Action::SplitH => (const { place(26) }, Some("ctrl-a v/-")),
            Action::PaneMove(_) => (const { place(27) }, Some("ctrl-a H/J/K/L")),
            Action::PaneNext => (const { place(28) }, Some("ctrl-a o")),
            Action::Zoom => (const { place(29) }, Some("ctrl-a z/t")),
            Action::DetachPane => (const { place(30) }, Some("ctrl-a X")),
            Action::Resize => (const { place(31) }, Some("ctrl-a e =")),
            Action::Equalize => (const { place(32) }, Some("ctrl-a e =")),
            Action::CopyMode => (const { place(33) }, Some("ctrl-a [")),
            Action::FoldSpace => (const { place(34) }, Some("ctrl-a f")),
            Action::Answer => (const { place(35) }, Some("ctrl-a M")),
            Action::Sleep => (const { place(36) }, Some("ctrl-a Z")),
            Action::UpNext => (const { place(37) }, Some("ctrl-a tab")),
            Action::Qass => (const { place(38) }, Some("ctrl-a Q/C")),
            Action::Agents => (const { place(39) }, Some("ctrl-a a")),
            Action::Asks => (const { place(40) }, Some("ctrl-a i/T")),
            Action::Fold => (const { place(41) }, Some("ctrl-a i/T")),
            Action::Chat => (const { place(42) }, Some("ctrl-a z/t")),
            Action::ChatRow => (const { place(43) }, Some("ctrl-a enter")),
            Action::Park => (const { place(44) }, Some("ctrl-a x/P")),
            Action::Clock => (const { place(45) }, Some("ctrl-a Q/C")),
            // A right press on a row of the column: the menu says what it offers.
            Action::Context { .. } => (const { place(46) }, None),
            // Copies a held mouse selection when `copy_on_select` is off: a setting's key, not
            // a line of the overlay, which has no room left at 80 by 24.
            Action::CopySelection => (const { place(47) }, None),
        }
    }

    #[test]
    fn every_command_has_a_line_in_the_keys_overlay() {
        use crate::keys::Action;
        let every: [Action; COMMANDS] = [
            Action::Input(Vec::new()),
            Action::Next,
            Action::Previous,
            Action::Create,
            Action::Close,
            Action::Detach,
            Action::Click {
                row: 1,
                col: 1,
                shift: false,
                ctrl: false,
            },
            Action::Drag {
                row: 1,
                col: 1,
                shift: false,
            },
            Action::Release {
                row: 1,
                col: 1,
                shift: false,
            },
            Action::Wheel {
                row: 1,
                col: 1,
                up: true,
                shift: false,
            },
            Action::Redraw,
            Action::NextSpace,
            Action::PreviousSpace,
            Action::CreateSpace,
            Action::CloseSpace,
            Action::Rename,
            Action::SpaceSettings,
            Action::Qass,
            Action::Collapse,
            Action::Update,
            Action::Menu,
            Action::Keybinds,
            Action::Tab(1),
            Action::Palette,
            Action::ToggleView,
            Action::Focus,
            Action::SplitV,
            Action::SplitH,
            Action::PaneMove(crate::layout::Move::Left),
            Action::PaneNext,
            Action::Zoom,
            Action::DetachPane,
            Action::Resize,
            Action::Equalize,
            Action::CopyMode,
            Action::FoldSpace,
            Action::Answer,
            Action::Sleep,
            Action::UpNext,
            Action::Agents,
            Action::Asks,
            Action::Fold,
            Action::Chat,
            Action::ChatRow,
            Action::Park,
            Action::Clock,
            Action::Context { row: 1, col: 1 },
            Action::CopySelection,
        ];
        // Every place has exactly one sample: no command listed twice, none left out.
        let mut numbers: Vec<usize> = every.iter().map(|a| taught_as(a).0).collect();
        numbers.sort();
        numbers.dedup();
        assert_eq!(numbers, (0..COMMANDS).collect::<Vec<_>>());
        for action in &every {
            let Some(taught) = taught_as(action).1 else {
                continue;
            };
            // The overlay writes a command without its prefix, which its title says.
            let key = taught.strip_prefix("ctrl-a ").unwrap_or(taught);
            assert!(
                KEY_GROUPS
                    .iter()
                    .flat_map(|(_, _, keys)| keys.iter())
                    .any(|(k, _)| *k == key),
                "{action:?} has no line in the keys overlay under {taught:?}"
            );
        }
    }

    /// Found in review: at 80 by 24 the keys drew nothing, and at 120 by 40 the second
    /// column ran off the box. Asserted on what is painted, not on what is listed.
    #[test]
    fn every_key_is_on_screen_at_80_by_24_and_at_120_by_40() {
        let rows = [row(1, "sh", "idle")];
        for (cols, lines) in [(80u16, 24u16), (120, 40), (160, 50)] {
            let painted = paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: None,
                cols,
                lines,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: Some(crate::run::Reading::Keybinds),
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            });
            let shown = strip(&painted);
            assert!(
                !shown.contains("more: / search"),
                "{cols}x{lines}: the keys were cut"
            );
            for (name, _, keys) in KEY_GROUPS {
                assert!(shown.contains(name), "{cols}x{lines}: no {name} group");
                for (key, word) in *keys {
                    // The key, its padding and what it does, as one run of the screen.
                    let run = shown
                        .lines()
                        .any(|l| l.contains(&format!(" {key} ")) && l.contains(word));
                    assert!(run, "{cols}x{lines}: {key} {word} is not on screen");
                }
            }
        }
    }

    #[test]
    fn a_pane_row_is_never_painted_over_the_status_line() {
        let rows = [row(1, "sh", "idle")];
        let snapshot = snapshot(&["PANE_CONTENT"]);
        for lines in [3u16, 4, 5] {
            let painted = paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: Some(&snapshot),
                cols: 60,
                lines,
                message: Some("STATUS_LINE"),
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            });
            // The two status rows own the bottom of the screen, so nothing else may
            // address either of them: the notice is the row above the keys.
            let notice_row = at(lines as usize - 1, 1);
            let keys_row = at(lines as usize, 1);
            let after = painted
                .split(&notice_row)
                .nth(1)
                .unwrap_or_default()
                .split(&keys_row)
                .next()
                .unwrap_or_default();
            assert!(after.contains("STATUS_LINE"), "{lines} lines: {painted:?}");
            assert!(
                painted
                    .rsplit(&keys_row)
                    .next()
                    .unwrap_or_default()
                    .contains("ctrl-a:"),
                "{lines} lines: the keys are not on the last row: {painted:?}"
            );
            for row in [&notice_row, &keys_row] {
                assert_eq!(
                    painted.matches(row).count(),
                    1,
                    "{lines} lines: something else drew on a status row: {painted:?}"
                );
            }
        }
    }

    /// A space wears its own colour on its rule, and the agent under it keeps the colour of
    /// its state: a person reads where from the rule and what from the dot.
    #[test]
    fn a_space_wears_its_colour_on_its_rule_and_the_agent_its_state() {
        let rows = [row(1, "claude", "working")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let ink = theme::fg(theme::space_of(1));
        let raised = theme::selected_in(theme::space_of(1));
        // On the rule of the space. Either form, because the row may also have the keyboard.
        let worn = painted.matches(ink.as_str()).count() + painted.matches(raised.as_str()).count();
        assert!(
            worn >= 1,
            "the space colour appears {worn} times: {painted:?}"
        );
        // And the state the agent is in is still its own colour, not the space's.
        assert!(
            painted.contains(&theme::fg(theme::Role::Working))
                || painted.contains(&theme::selected_in(theme::Role::Working)),
            "the state lost its colour to the space: {painted:?}"
        );
    }

    /// Frame zero is still; past it the working row turns the spinner, and only that
    /// row changes. The status sentence keeps the word either way.
    #[test]
    fn the_working_row_turns_the_spinner_past_frame_zero() {
        let rows = [row(1, "claude", "working")];
        let paint_at = |tick: u64| {
            paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: None,
                cols: 80,
                lines: 24,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind {
                    terminal: 0,
                    from: 0,
                    lines: Vec::new(),
                    total: 0,
                },
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            })
        };
        // The still, two-cell mark a working row wears at frame zero, and the frame it
        // turns to at tick one: `cell_mark(Role::Working, true, tick)` in sidebar.rs is
        // the source of truth these are copied from.
        let still = "\u{2818}\u{2802}";
        let frame_one = "\u{2818}\u{2800}";
        let first = paint_at(0);
        assert!(
            strip(&first).contains(still),
            "frame zero is not the still mark: {first:?}"
        );
        assert!(
            !strip(&first).contains(frame_one),
            "frame zero moved: {first:?}"
        );
        let second = paint_at(1);
        assert!(
            strip(&second).contains(frame_one),
            "the working row did not turn the spinner: {second:?}"
        );
        // The status sentence keeps the word on purpose: it says what the focused
        // terminal is doing in prose, which is a different surface from the panel.
        // Only the panel trades the word for the spinner.
        assert!(
            strip(&first).contains("app / claude, working"),
            "the status line lost its sentence: {first:?}"
        );
    }

    /// The run is measured in columns, so a name with a wide character in it must not be
    /// cut in half or leave the rest of the row shifted.
    #[test]
    fn an_accented_row_is_still_exactly_the_column_wide() {
        let wide = vec![WorkspaceRow {
            connections: Vec::new(),
            keeps_connections: false,
            dir: None,
            keep_awake: false,
            qass_skip: false,
            id: 1,
            name: "\u{4e2d}\u{6587}".to_string(),
            terminals: 1,
            asleep: false,
            sleeping: Vec::new(),
            closable: true,
            ink: None,
            link: None,
            link_reason: None,
            goal: None,
        }];
        let rows = [row(1, "claude", "working")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &wide,
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(!painted.contains('\u{fffd}'), "a name was cut in half");
        // Every panel row still ends where the rule begins.
        for row in 1..22 {
            let at = at(row, 1);
            let Some(start) = painted.find(&at) else {
                continue;
            };
            // Cut in columns, which is what the column is measured in: taking that many
            // characters overshoots the moment one of them is two columns wide, which is
            // the case under test.
            let painted_row = strip(&painted[start + at.len()..]);
            let line = width::fit(&painted_row, sidebar::WIDTH);
            assert_eq!(width::width(&line), sidebar::WIDTH, "row {row}: {line:?}");
            // The rule sits in the very next column, so the row ended exactly there.
            assert!(
                painted_row
                    .chars()
                    .scan(0usize, |col, c| {
                        let start = *col;
                        *col += width::columns(c);
                        Some((start, c))
                    })
                    .any(|(at, c)| at == sidebar::WIDTH
                        && "\u{2502}\u{2524}\u{256e}\u{256f}".contains(c)),
                "row {row} does not end at the rule: {painted_row:?}"
            );
        }
    }

    /// The keyboard's agent is marked by an ember line in the first column of each of its
    /// rows and nothing else; a first cell that holds something is left as it is.
    #[test]
    fn the_keyboards_agent_wears_an_ember_line() {
        use crate::theme::Role;
        let sub = sidebar::Line {
            text: "   \u{2514} claude   ".to_string(),
            runs: vec![(3, 1, Role::Rule)],
            ..Default::default()
        };
        let marked = with_bar(&sub);
        assert_eq!(marked.text, "\u{2502}  \u{2514} claude   ");
        assert!(marked.runs.contains(&(0, 1, Role::Brand)), "{marked:?}");
        assert!(
            marked.runs.contains(&(3, 1, Role::Rule)),
            "the connector stays quiet"
        );
        assert_eq!(width::width(&marked.text), width::width(&sub.text));
        let full = sidebar::Line {
            text: "claude".to_string(),
            ..Default::default()
        };
        assert_eq!(with_bar(&full), full);
    }

    /// Escapes out, so a test can measure what a terminal would show.
    fn strip(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c != '\x1b' {
                out.push(c);
                continue;
            }
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn a_line_is_cut_on_a_character_boundary() {
        // The pane is 19 columns here, and the string is Turkish, so a byte cut would put
        // a replacement character on the screen.
        let snapshot = snapshot(&["şğüöçİĞÜÖÇşğüöçİĞÜÖÇşğüöçİĞÜÖÇ"]);
        let rows = [row(1, "zsh", "idle")];
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 40,
            lines: 3,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(!painted.contains('\u{fffd}'));
    }

    fn blocked_row(terminal: u32, program: &str) -> AgentRow {
        AgentRow {
            space: None,
            command: None,
            clients: Vec::new(),
            menu: None,
            typed_by: None,
            parked: false,
            keep_awake: false,
            qass_skip: false,
            background: 0,
            subagents: 0,
            lost_background: 0,
            exited: None,
            task: None,
            news: false,
            terminal,
            name: None,
            workspace: 1,
            agent: true,
            program: Some(program.to_string()),
            behind: None,
            state: "blocked".to_string(),
            generation: Some(1),
            readiness: "ready".to_string(),
            source: None,
            rule: None,
            manifest: None,
            agent_session: None,
            agent_title: None,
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
        }
    }

    /// The status line's words and colour read one queue, so they name one agent: with
    /// the keyboard on a blocked agent and another failed, both say failed.
    #[test]
    fn the_status_line_words_and_colour_name_the_same_agent() {
        let mut failed = blocked_row(2, "claude");
        failed.state = "failed".to_string();
        let rows = [blocked_row(1, "codex"), failed];
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let words = triage(&rows, &spaces(), 1, &seen, &unseen, 80).expect("one waits");
        assert!(words.contains("claude is failed"), "{words}");
        assert_eq!(waiting(&rows, 1, &seen, &unseen), Some(theme::Role::Failed));
        // Nothing but the focused agent waits: nothing is next.
        assert_eq!(triage(&rows[..1], &spaces(), 1, &seen, &unseen, 80), None);
        assert_eq!(waiting(&rows[..1], 1, &seen, &unseen), None);
    }

    /// Two agents of one space both run `claude`, the one on screen at work and the other done:
    /// the line names the done one by its conversation, as the inbox does, never `app/claude`.
    /// A long title gives way to the state and the key.
    #[test]
    fn the_next_line_names_the_agent_by_its_conversation() {
        let mut here = blocked_row(1, "claude");
        here.state = "working".to_string();
        let mut done = blocked_row(2, "claude");
        done.state = "idle".to_string();
        done.status = Some("done".to_string());
        done.agent_title = Some("Meeting notes".to_string());
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let said = |rows: &[AgentRow], cols| {
            triage(rows, &spaces(), 1, &seen, &unseen, cols).expect("one waits")
        };
        let mut rows = [here, done];
        assert_eq!(
            said(&rows, 80),
            crate::keys::named("next: app/Meeting notes is done  ctrl-a tab")
        );

        rows[1].agent_title = Some("a very long conversation title ".repeat(4));
        let line = said(&rows, 60);
        assert_eq!(width::width(&line), 60, "{line}");
        assert!(
            line.ends_with(&crate::keys::named("\u{2026} is done  ctrl-a tab")),
            "{line}"
        );
    }

    /// Triage: one line saying what to do next, while something waits and the keyboard
    /// is elsewhere: the agent it is on is already in front of the person.
    #[test]
    fn a_blocked_agent_puts_the_next_action_on_the_status_line() {
        let rows = [blocked_row(1, "codex")];
        let snapshot = snapshot(&["waiting"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 2,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(
            painted.contains("next: app/codex is blocked"),
            "{painted:?}"
        );
        assert!(painted.contains("ctrl-a tab"), "{painted:?}");
    }

    #[test]
    fn with_nothing_waiting_the_status_line_carries_the_keys() {
        let rows = [row(1, "zsh", "idle")];
        let snapshot = snapshot(&["quiet"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(strip(&painted).contains("[d\u{2192}detach]"), "{painted:?}");
        assert!(!painted.contains("next:"), "{painted:?}");
    }

    #[test]
    fn a_transient_message_wins_over_the_next_action() {
        let rows = [blocked_row(1, "codex")];
        let snapshot = snapshot(&["waiting"]);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: Some("starting a terminal"),
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("starting a terminal"), "{painted:?}");
    }

    /// A space named in wide characters keeps its whole name and the row keeps its border:
    /// the colour split used to count characters where the name was measured in columns.
    /// A name too long for the row gives way behind a `…` to the tab's name after it, so two
    /// tabs of that space still read apart.
    #[test]
    fn a_wide_space_name_in_the_palette_loses_nothing() {
        let named = |terminal, name: &str| AgentRow {
            name: Some(name.to_string()),
            ..row(terminal, "bash", "idle")
        };
        let space = |name: &str| {
            vec![WorkspaceRow {
                connections: Vec::new(),
                keeps_connections: false,
                dir: None,
                keep_awake: false,
                qass_skip: false,
                id: 1,
                name: name.to_string(),
                terminals: 1,
                asleep: false,
                sleeping: Vec::new(),
                closable: true,
                ink: None,
                link: None,
                link_reason: None,
                goal: None,
            }]
        };
        let palette = Palette::open();
        let painted = |rows: &[AgentRow], spaces: &[WorkspaceRow]| {
            strip(&paint(&Frame {
                armed: None,
                drawer: None,
                rows,
                spaces,
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 0,
                snapshot: None,
                cols: 80,
                lines: 24,
                message: None,
                hint: None,
                palette: Some(&palette),
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind {
                    terminal: 0,
                    from: 0,
                    lines: Vec::new(),
                    total: 0,
                },
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            }))
        };
        let shown = painted(&[blocked_row(1, "codex")], &space("中文ab"));
        assert!(shown.contains("中文ab codex"), "{shown:?}");
        let long = space("mobile app with a long space name that will not fit");
        let shown = painted(&[named(1, "expo"), named(2, "metro")], &long);
        for tab in ["expo", "metro"] {
            assert!(
                shown.contains(&format!("\u{2026} {tab} ")),
                "{tab}: {shown}"
            );
        }
    }

    /// The palette floats over the terminal with what needs a person first.
    #[test]
    fn an_open_palette_lists_what_needs_you_over_the_pane() {
        let rows = [blocked_row(1, "codex"), row(2, "claude", "working")];
        let snapshot = snapshot(&["terminal output"]);
        let palette = Palette::open();
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 2,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: Some(&palette),
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // Read as a terminal shows it: the row is painted in pieces now, since the space
        // wears its own colour and the state wears its own.
        let shown = strip(&painted);
        assert!(shown.contains("> "), "{shown:?}");
        assert!(shown.contains("needs you"), "{shown:?}");
        assert!(shown.contains("app codex"), "{shown:?}");
        assert!(shown.contains("enter go"), "{shown:?}");
        // A box with edges, drawn in the middle of the window rather than in a corner of
        // it, which is what an unopened thing looks like.
        assert!(
            shown.contains('\u{256d}') && shown.contains('\u{256f}'),
            "{shown:?}"
        );
        let w = palette_width(80);
        let left = (80usize.saturating_sub(w)) / 2;
        let rows = palette
            .items(
                &rows,
                &spaces(),
                0,
                &sidebar::Seen::new(),
                &sidebar::Unseen::new(),
            )
            .len();
        let top = palette_query_row(24, rows + 4);
        assert!(top > 1, "the box is pinned to the top: {shown:?}");
        // The cursor sits at the end of the query, inside the box, where typing goes.
        assert!(painted.contains(&at(top + 1, left + 4 + 1)), "{painted:?}");
    }

    /// The palette is painted over a pane whose program left the terminal in some
    /// colour and some attribute. Every line of the box has to say what it is
    /// rather than inherit that, and cover the full width of the box, or it is a
    /// box only in the sense that its text lands in the right cells.
    #[test]
    fn every_palette_line_resets_the_style_and_covers_the_box() {
        let rows = [blocked_row(1, "codex"), row(2, "claude", "working")];
        let mut snapshot = snapshot(&["output in a colour the program chose"]);
        snapshot.styles = vec![vec![SpanWire {
            at: 0,
            len: 36,
            fg: Some(ColourWire::Indexed { i: 5 }),
            bg: None,
            attrs: attrs::BOLD,
            link: None,
        }]];
        let palette = Palette::open();
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 2,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: Some(&palette),
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let w = palette_width(80);
        let left = (80usize.saturating_sub(w)) / 2;
        // Every row the box drew, found by the position it was drawn at.
        let mut found = 0;
        for row in TABS + 1..24 {
            let Some(cut) = painted.find(&at(row, left + 1)) else {
                continue;
            };
            found += 1;
            let rest = &painted[cut + at(row, left + 1).len()..];
            assert!(
                rest.starts_with("\x1b[0;") || rest.starts_with("\x1b[0m"),
                "row {row} of the palette inherits the pane's style: {:?}",
                &rest[..rest.len().min(40)]
            );
            // Every row covers the whole box. Measured across the row's pieces, because a
            // row is painted in several now: the border, the space in its own colour, the
            // state in its own, and the rest.
            let painted_row = strip(rest);
            let text = width::fit(&painted_row, w);
            assert_eq!(
                width::width(&text),
                w,
                "row {row} of the palette does not cover the box: {text:?}"
            );
            assert!(
                text.starts_with('\u{2502}')
                    || text.starts_with('\u{256d}')
                    || text.starts_with('\u{2570}'),
                "row {row} of the palette has no edge: {text:?}"
            );
        }
        assert!(found >= 3, "the palette drew {found} rows");
    }

    /// On a window a few columns wider than the smallest palette, a long state word
    /// is cut to the box. Uncut, the row ran past the right border and off the screen.
    #[test]
    fn a_palette_row_never_runs_past_its_box_on_a_narrow_window() {
        let rows = [blocked_row(1, "codex"), row(2, "claude", "sleeping")];
        let palette = Palette::open();
        let behind = crate::run::Behind::default();
        for cols in 10..=13u16 {
            let painted = paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 2,
                snapshot: None,
                cols,
                lines: 24,
                message: None,
                hint: None,
                palette: Some(&palette),
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &behind,
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            });
            let w = palette_width(cols);
            let left = (cols as usize - w) / 2;
            let mut found = 0;
            for row in TABS + 1..24 {
                // The last move to the box's edge: the overlay paints after the pane,
                // which on a window this narrow starts at the same column.
                let Some(cut) = painted.rfind(&at(row, left + 1)) else {
                    continue;
                };
                found += 1;
                let rest = &painted[cut + at(row, left + 1).len()..];
                // This row alone: up to the next cursor move.
                let end = rest
                    .match_indices("\x1b[")
                    .find(|(i, _)| {
                        rest[i + 2..].chars().find(|c| c.is_ascii_alphabetic()) == Some('H')
                    })
                    .map_or(rest.len(), |(i, _)| i);
                let text = strip(&rest[..end]);
                assert_eq!(
                    width::width(&text),
                    w,
                    "{cols} columns, row {row} is not the box width: {text:?}"
                );
            }
            assert!(found >= 4, "{cols} columns: the palette drew {found} rows");
        }
    }

    /// A real picture draws downward from its anchor, so the anchor is the
    /// focused pane's first row. Anchored on the last row, it covered the
    /// status rows and ran past the bottom of the screen.
    #[test]
    fn a_picture_is_anchored_at_the_focused_pane_first_row() {
        let rows = [row(1, "zsh", "idle"), row(2, "zsh", "idle")];
        let spaces = spaces();
        let behind = crate::run::Behind::default();
        let seen = sidebar::Seen::new();
        let unseen = sidebar::Unseen::new();
        let rect = |x, y| crate::layout::Rect {
            x,
            y,
            cols: 20,
            rows: 8,
        };
        let frame_of = |tiles: Vec<Tile<'static>>| Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 2,
            snapshot: None,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            anchor: 0,
            rows_back: 0,
            tiles,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        };
        let left = left_for(80, false, sidebar::WIDTH);
        assert_eq!(
            picture_cell(&frame_of(Vec::new())),
            Some((TABS + 1, left + 1))
        );
        let tiles = vec![
            Tile {
                terminal: 1,
                rect: rect(0, 0),
                snapshot: None,
                focused: false,
            },
            Tile {
                terminal: 2,
                rect: rect(21, 9),
                snapshot: None,
                focused: true,
            },
        ];
        assert_eq!(
            picture_cell(&frame_of(tiles)),
            Some((TABS + 1 + 9, left + 1 + 21))
        );
    }

    #[test]
    fn a_palette_query_filters_what_is_on_screen() {
        let rows = [blocked_row(1, "codex"), row(2, "claude", "working")];
        let snapshot = snapshot(&["terminal output"]);
        let mut palette = Palette::open();
        for c in "working".chars() {
            palette.push(c);
        }
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 2,
            snapshot: Some(&snapshot),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: Some(&palette),
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind {
                terminal: 0,
                from: 0,
                lines: Vec::new(),
                total: 0,
            },
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        let shown = strip(&painted);
        assert!(shown.contains("> working"), "{shown:?}");
        assert!(!shown.contains("app codex"), "{shown:?}");
    }

    #[test]
    fn a_tree_fits_nine_agents_without_scrolling() {
        let spaces = vec![WorkspaceRow {
            connections: Vec::new(),
            keeps_connections: false,
            dir: None,
            keep_awake: false,
            qass_skip: false,
            id: 1,
            name: "app".to_string(),
            terminals: 9,
            asleep: false,
            sleeping: Vec::new(),
            closable: true,
            ink: None,
            link: None,
            link_reason: None,
            goal: None,
        }];
        let states = [
            "blocked", "failed", "working", "working", "done", "idle", "idle", "idle", "idle",
        ];
        let rows: Vec<AgentRow> = states
            .iter()
            .enumerate()
            .map(|(i, state)| AgentRow {
                space: None,
                command: None,
                clients: Vec::new(),
                menu: None,
                typed_by: None,
                parked: false,
                keep_awake: false,
                qass_skip: false,
                background: 0,
                subagents: 0,
                lost_background: 0,
                exited: None,
                task: None,
                news: false,
                terminal: i as u32 + 1,
                name: None,
                workspace: 1,
                agent: true,
                program: Some("claude".to_string()),
                behind: None,
                state: state.to_string(),
                generation: Some(1),
                readiness: "ready".to_string(),
                source: None,
                rule: None,
                manifest: None,
                agent_session: None,
                agent_title: None,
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
            })
            .collect();
        // Nothing scrolls: all nine agents draw their row under the space's rule, and
        // the title names the order.
        let shut = sidebar::Shut::new();
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let lines = sidebar::render_folded(
            &sidebar::Column {
                inbox: sidebar::Inbox::default(),
                armed: None,
                drawer: None,
                spaces: &spaces,
                agents: &rows,
                focused_space: 1,
                focused_terminal: 1,
                tick: 0,
                view: sidebar::View::Tree,
                seen: &seen,
                unseen: &unseen,
                now_unix: 0,
                width: sidebar::WIDTH,
                shut: &shut,
                doze_open: &shut,
                between: &sidebar::Betweens::new(),
                usage: None,
                scroll: None,
                icons: false,
                nav: None,
                order: None,
                cards: &[],
            },
            44,
        );
        let texts: Vec<String> = lines
            .iter()
            .map(|l| l.text.trim_end().to_string())
            .collect();
        // Under the title: the next row above it names one of the same agents. Each
        // agent's row opens with a blank, then its two-cell state mark
        // (braille U+2800..=U+28FF), whatever state it is in, straight into the name
        // with no space.
        assert_eq!(
            texts
                .iter()
                .skip_while(|t| !t.starts_with(" agents"))
                .filter(|t| {
                    t.strip_prefix(' ').is_some_and(|rest| {
                        rest.chars()
                            .next()
                            .is_some_and(|c| ('\u{2800}'..='\u{28ff}').contains(&c))
                            && rest
                                .trim_start_matches(|c: char| {
                                    ('\u{2800}'..='\u{28ff}').contains(&c)
                                })
                                .starts_with("claude")
                    })
                })
                .count(),
            9,
            "agents lost rows: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains('\u{25b8}')), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with(" agents") && t.ends_with("tree +")),
            "{texts:?}"
        );
    }

    /// A selection is drawn as selected, and only where it is.
    #[test]
    fn the_selected_part_of_a_row_is_marked_and_the_rest_is_not() {
        let snapshot = snapshot(&["the quick brown fox", "another line"]);
        let rows = [row(1, "sh", "idle")];
        let mut selection = crate::selection::Selection::start(0, 4);
        selection.extend(0, 8);
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 60,
            lines: 6,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: Some(selection),
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &crate::run::Behind::default(),
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        // The five columns under the drag are reversed, and the escape is written once at
        // each edge of them rather than around every character.
        assert!(
            painted.contains("\x1b[7mquick"),
            "the selected word is not marked: {painted:?}"
        );
        assert_eq!(
            painted.matches("\x1b[7m").count(),
            1,
            "the reverse was written more than once: {painted:?}"
        );
        let after = painted
            .split("\x1b[7mquick")
            .nth(1)
            .expect("the rest of the screen");
        assert!(
            after.starts_with("\x1b[0m"),
            "the reverse was never turned off, so the rest of the screen wears it: \
             {after:?}"
        );
        assert!(
            !after.contains(" brown fox\x1b[7m"),
            "the row after the selection is marked too: {after:?}"
        );
    }

    /// Without a selection nothing changes about how a row is painted.
    #[test]
    fn a_click_that_selected_nothing_leaves_the_screen_exactly_as_it_was() {
        let snapshot = snapshot(&["plain text"]);
        let rows = [row(1, "sh", "idle")];
        let build = |selection| {
            paint(&Frame {
                armed: None,
                drawer: None,
                rows: &rows,
                spaces: &spaces(),
                panes: std::collections::BTreeMap::new(),
                space: Some(1),
                focused: 1,
                snapshot: Some(&snapshot),
                cols: 60,
                lines: 6,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &sidebar::Seen::new(),
                unseen: &sidebar::Unseen::new(),
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &crate::run::Behind::default(),
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            })
        };
        assert_eq!(
            build(None),
            build(Some(crate::selection::Selection::start(0, 3))),
            "a click that selected nothing changed the screen"
        );
    }

    /// Scrolled back, the window is one continuous terminal: what went past above, what is
    /// on the screen below, with no seam and nothing repeated.
    #[test]
    fn a_scrolled_window_joins_what_went_past_to_what_is_on_the_screen() {
        let snapshot = snapshot(&["live 0", "live 1", "live 2", "live 3"]);
        let rows = [row(1, "sh", "idle")];
        // A hundred rows written, of which this client holds the newest ten.
        let behind = crate::run::Behind {
            terminal: 1,
            from: 90,
            lines: (90..100).map(|i| format!("gone {i}")).collect(),
            total: 100,
        };
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 60,
            // Four pane rows.
            lines: (4 + TABS + STATUS) as u16,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 2,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            // Pinned to the second to last row written, so the pane shows the last two
            // rows that went past and then the screen from its top.
            anchor: 98,
            rows_back: 2,
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Default::default(),
            tiles: Vec::new(),
        });
        // Two rows back: the last two rows written, then the screen from its top.
        assert!(painted.contains("gone 98"), "{painted:?}");
        assert!(painted.contains("gone 99"), "{painted:?}");
        assert!(painted.contains("live 0"), "{painted:?}");
        assert!(painted.contains("live 1"), "{painted:?}");
        // And the bottom of the screen has gone off the window, which is what being
        // scrolled back means.
        assert!(
            !painted.contains("live 3"),
            "the window kept the newest row while claiming to be above it: {painted:?}"
        );
        // The row above what it holds is blank rather than wrong, and never another row.
        assert!(!painted.contains("gone 89"), "{painted:?}");
        // A person is told where they are, on the row that says what just happened.
        assert!(painted.contains("2 rows back"), "{painted:?}");
    }

    /// At the bottom, nothing about the history is read at all.
    #[test]
    fn a_window_at_the_bottom_is_the_live_screen_and_says_nothing_about_scrolling() {
        let snapshot = snapshot(&["live 0", "live 1"]);
        let rows = [row(1, "sh", "idle")];
        let behind = crate::run::Behind {
            terminal: 1,
            from: 0,
            lines: vec!["gone".to_string()],
            total: 1,
        };
        let painted = paint(&Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces(),
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snapshot),
            cols: 60,
            lines: 6,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        });
        assert!(painted.contains("live 0") && painted.contains("live 1"));
        assert!(!painted.contains("gone"), "{painted:?}");
        assert!(!painted.contains("rows back"), "{painted:?}");
    }

    /// The row a copy reads is the row that was drawn, scrolled back or not.
    ///
    /// The two used to be separate: the painter drew the window and the copier read the
    /// live screen, so a selection made over rows that had gone past put whatever happened
    /// to be at the same position on the screen onto the clipboard.
    #[test]
    fn the_row_a_copy_reads_is_the_row_that_was_drawn() {
        let snapshot = snapshot(&["live 0", "live 1", "live 2"]);
        let behind = crate::run::Behind {
            terminal: 1,
            from: 50,
            lines: (50..60).map(|i| format!("gone {i}")).collect(),
            total: 60,
        };
        // At the bottom, every row is the live screen.
        for row in 0..3 {
            assert_eq!(
                window_row(Some(&snapshot), &behind, 0, 0, row).0,
                format!("live {row}")
            );
        }
        // Pinned to row 58 with two of the pane's rows behind the screen: the top two are
        // rows 58 and 59, and the rest is the screen from its top.
        assert_eq!(window_row(Some(&snapshot), &behind, 2, 58, 0).0, "gone 58");
        assert_eq!(window_row(Some(&snapshot), &behind, 2, 58, 1).0, "gone 59");
        assert_eq!(window_row(Some(&snapshot), &behind, 2, 58, 2).0, "live 0");
        // A row older than what was fetched is blank rather than another row.
        assert_eq!(window_row(Some(&snapshot), &behind, 2, 10, 0).0, "");
        // And rows behind the screen carry no colour, because none was written down.
        assert!(window_row(Some(&snapshot), &behind, 2, 58, 0).1.is_empty());
    }

    fn focus_event(kind: &str, label: &str) -> FocusEvent {
        FocusEvent {
            kind: kind.to_string(),
            label: label.to_string(),
            at_unix: 0,
        }
    }

    #[test]
    fn an_empty_focus_log_says_why_and_how_to_fill_it() {
        let rows = paint_focus_list(&[], 40, 0, 20);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, theme::Role::FaintText);
        assert!(rows[0].0.contains("no hook reports yet"), "{rows:?}");
        assert!(rows[0].0.contains("qoop hooks install"), "{rows:?}");
    }

    #[test]
    fn every_focus_kind_has_its_mark_and_its_colour() {
        let events = vec![
            focus_event("user", "why is this slow"),
            focus_event("tool", "Read foo.rs"),
            focus_event("blocked", "Allow command?"),
            focus_event("done", ""),
            focus_event("failed", "login failed"),
        ];
        let rows = paint_focus_list(&events, 40, 0, 20);
        assert_eq!(rows.len(), 5);
        assert!(rows[4].0.starts_with("! login failed"), "{rows:?}");
        assert_eq!(rows[4].1, theme::Role::Failed);
        assert!(rows[0].0.starts_with("› "), "{rows:?}");
        assert_eq!(rows[0].1, theme::Role::Text);
        assert!(rows[1].0.starts_with("▸ "), "{rows:?}");
        assert_eq!(rows[1].1, theme::Role::FaintText);
        assert!(rows[2].0.starts_with("! "), "{rows:?}");
        assert_eq!(rows[2].1, theme::Role::Blocked);
        assert!(rows[3].0.starts_with("· "), "{rows:?}");
        assert_eq!(rows[3].1, theme::Role::FaintText);
        let rows = paint_focus_list(&[focus_event("user", "")], 40, 0, 20);
        assert!(rows[0].0.starts_with("› answered"), "{rows:?}");
        // A kind a newer daemon stored that this build does not name is one
        // collapsed row, never a failure.
        let rows = paint_focus_list(&[focus_event("note", "hi")], 40, 0, 20);
        assert!(rows[0].0.starts_with("▸ "), "{rows:?}");
    }

    #[test]
    fn the_focus_window_is_bottom_pinned_and_moves_with_the_offset() {
        let events: Vec<FocusEvent> = (0..5)
            .map(|i| focus_event("tool", &format!("tool {i}")))
            .collect();
        // Offset zero shows the tail: the list follows new events by itself.
        let rows = paint_focus_list(&events, 40, 0, 3);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].0.contains("tool 2"), "{rows:?}");
        assert!(rows[2].0.contains("tool 4"), "{rows:?}");
        // Scrolled up by two: the two newest rows hide below the window.
        let rows = paint_focus_list(&events, 40, 2, 3);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].0.contains("tool 0"), "{rows:?}");
        assert!(rows[2].0.contains("tool 2"), "{rows:?}");
        // Past the oldest row clamps to the oldest row.
        let rows = paint_focus_list(&events, 40, 100, 3);
        assert!(rows[0].0.contains("tool 0"), "{rows:?}");
    }

    fn paint_two_panes(
        rows: &[AgentRow],
        spaces: &[WorkspaceRow],
        focused_snap: Option<&SnapshotWire>,
        other_snap: Option<&SnapshotWire>,
        focused: u32,
        rects: Vec<(u32, crate::layout::Rect)>,
    ) -> String {
        let behind = crate::run::Behind::default();
        let tiles = rects
            .into_iter()
            .map(|(terminal, rect)| Tile {
                terminal,
                rect,
                snapshot: if terminal == focused {
                    focused_snap
                } else {
                    other_snap
                },
                focused: terminal == focused,
            })
            .collect();
        paint(&Frame {
            armed: None,
            drawer: None,
            rows,
            spaces,
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused,
            snapshot: focused_snap,
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            anchor: 0,
            rows_back: 0,
            tiles,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        })
    }

    /// One pane alone is a tile in the split panes' margin, with no line drawn round it: a line
    /// with nothing beside it to part from is noise. It is not named on its top edge (the tab
    /// bar names it), and its text is painted one cell in.
    #[test]
    fn a_lone_pane_stands_in_a_blank_margin_with_no_frame() {
        let rows = [row(1, "zsh", "idle")];
        let spaces = spaces();
        let snap = snapshot(&["hello from the shell"]);
        let behind = crate::run::Behind::default();
        let (pane_cols, pane_rows) = pane_size(80, 24);
        let area = crate::layout::Rect {
            x: 0,
            y: 0,
            cols: pane_cols as usize,
            rows: pane_rows as usize,
        };
        let frame = Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snap),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            anchor: 0,
            rows_back: 0,
            tiles: vec![Tile {
                terminal: 1,
                rect: crate::layout::framed(area),
                snapshot: Some(&snap),
                focused: true,
            }],
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &sidebar::Seen::new(),
            unseen: &sidebar::Unseen::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        };
        let edges = edge_grid(&frame, area.cols, area.rows);
        assert!(
            edges.iter().flatten().all(Option::is_none),
            "no line and no name round a lone pane"
        );
        let left = left_for(80, false, sidebar::WIDTH);
        let painted = paint(&frame);
        // The text's row starts one cell in: the margin's column, then the shell's first letter.
        assert!(
            painted.contains(&at(TABS + 2, left + 2)) && painted.contains("hello"),
            "{painted:?}"
        );
    }

    /// A picture the outer terminal cannot draw is named on the pane's last row,
    /// dimmed, and nowhere else. Without a notice the same frame paints no such
    /// line: the overlay is the notice, not a standing row.
    #[test]
    fn an_undrawable_picture_is_named_on_the_pane_last_row() {
        let rows = [row(1, "zsh", "idle")];
        let spaces = spaces();
        let snap = snapshot(&["hello from the shell"]);
        let behind = crate::run::Behind::default();
        let panes = std::collections::BTreeMap::new();
        let seen = sidebar::Seen::new();
        let unseen = sidebar::Unseen::new();
        let frame_of = |notice: Option<&'static str>| Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes: panes.clone(),
            space: Some(1),
            focused: 1,
            snapshot: Some(&snap),
            cols: 80,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            behind: &behind,
            image_notice: notice,
            toast: None,
            chrome: Default::default(),
        };
        let plain = paint(&frame_of(None));
        assert!(!plain.contains("[image"), "{plain:?}");
        let named = paint(&frame_of(Some("[image 800x600, 123KB]")));
        assert!(named.contains("[image 800x600, 123KB]"), "{named:?}");
        // On the pane's last row, not floating somewhere above the status lines.
        let (_, pane_rows) = pane_size(80, 24);
        let left = left_for(80, false, sidebar::WIDTH);
        let last_cell = format!("\x1b[{};{}H", TABS + pane_rows as usize, left + 1);
        let at = named.find("[image 800x600, 123KB]").expect("notice drawn");
        let placed = named.rfind(&last_cell).expect("a placement opens the row");
        assert!(
            placed < at,
            "notice is not on the last pane row: {:?}",
            &named[placed..at + 30]
        );
    }

    /// A split tab is framed the way the column's boxes are: rounded outer corners, one
    /// shared line between the panes joined into the frame, and the focused pane's box in its
    /// space's ink and its name lit while the other's stay grey. Each name is the one its row in
    /// the column shows.
    #[test]
    fn every_split_is_framed_and_the_focused_one_in_its_space_ink() {
        let mut named = row(2, "claude", "working");
        // The name the column shows for it, the conversation's title, not the program.
        named.agent_title = Some("fix scroll".to_string());
        let rows = [row(1, "zsh", "idle"), named];
        let area = crate::layout::Rect {
            x: 0,
            y: 0,
            cols: 40,
            rows: 10,
        };
        let mut layout = crate::layout::Layout::single(1);
        assert!(layout.split_placeholder(1, crate::layout::Dir::V, area));
        assert!(layout.bind_placeholder(2));
        let tiles: Vec<Tile> = layout
            .tile_rects(area)
            .into_iter()
            .map(|(terminal, rect)| Tile {
                terminal,
                rect,
                snapshot: None,
                focused: terminal == 2,
            })
            .collect();
        let ink = theme::Role::Space(2);
        let grid = pane_edges(&tiles, &[], &rows, ink, 40, 10);
        let text =
            |y: usize| -> String { grid[y].iter().map(|c| c.map_or(' ', |(c, _)| c)).collect() };
        let left = tiles[0].rect;
        let divider = left.x + left.cols;
        let lit = EdgeInk::Frame(ink);
        // The focused pane, on the right: its whole frame in its space's ink, the shared
        // divider joined to the outer frame at both ends.
        assert_eq!(grid[0][divider], Some(('\u{252c}', lit)));
        assert_eq!(grid[9][divider], Some(('\u{2534}', lit)));
        assert_eq!(grid[4][divider], Some(('\u{2502}', lit)));
        assert_eq!(grid[0][39], Some(('\u{256e}', lit)));
        assert_eq!(grid[9][39], Some(('\u{256f}', lit)));
        assert_eq!(grid[4][39], Some(('\u{2502}', lit)));
        assert_eq!(grid[9][divider + 3], Some(('\u{2500}', lit)));
        // The other pane: a quiet frame all round.
        assert_eq!(
            grid[0][0],
            Some(('\u{256d}', EdgeInk::Line)),
            "{:?}",
            text(0)
        );
        assert_eq!(grid[9][0], Some(('\u{2570}', EdgeInk::Line)));
        assert_eq!(grid[4][0], Some(('\u{2502}', EdgeInk::Line)));
        assert_eq!(
            grid[9][3],
            Some(('\u{2500}', EdgeInk::Line)),
            "{:?}",
            text(9)
        );
        // Each pane's name on its top edge, the focused one lit.
        assert!(
            text(0).contains(" zsh ") && text(0).contains(" fix scroll "),
            "{:?}",
            text(0)
        );
        let top = text(0);
        let at = top[..top.find(" fix scroll ").expect("its name")]
            .chars()
            .count();
        assert_eq!(grid[0][at + 1].map(|(_, ink)| ink), Some(EdgeInk::TitleLit));
        let top = text(0);
        let at = top[..top.find(" zsh ").expect("its name")].chars().count();
        assert_eq!(grid[0][at + 1].map(|(_, ink)| ink), Some(EdgeInk::Title));
        // Nothing drawn inside a pane.
        assert!(grid[4][left.x + 2].is_none());
    }

    /// Every pane of a split wears a close on the right of its top edge, the tab bar's `\u{d7}`,
    /// the focused one in the ember and the other quiet; the name gives way to it and the span
    /// is the four cells a click reads. qass's two panes have none, and a pane alone has no edge.
    #[test]
    fn every_split_pane_wears_a_close_on_its_top_edge() {
        let mut named = row(2, "claude", "working");
        named.agent_title = Some("a very long conversation title".to_string());
        let rows = [row(1, "zsh", "idle"), named];
        let area = crate::layout::Rect {
            x: 0,
            y: 0,
            cols: 40,
            rows: 10,
        };
        let mut layout = crate::layout::Layout::single(1);
        assert!(layout.split_placeholder(1, crate::layout::Dir::V, area));
        assert!(layout.bind_placeholder(2));
        let tiles: Vec<Tile> = layout
            .tile_rects(area)
            .into_iter()
            .map(|(terminal, rect)| Tile {
                terminal,
                rect,
                snapshot: None,
                focused: terminal == 2,
            })
            .collect();
        let mut grid = pane_edges(&tiles, &[], &rows, theme::Role::Space(2), 40, 10);
        put_close_marks(&mut grid, &tiles, None);
        let at = |x: usize| grid[0][x];
        for tile in &tiles {
            let (from, to) = close_span(tile.rect).expect("room for the close");
            assert_eq!(to - from, CLOSE_CELLS);
            assert_eq!(to, tile.rect.x + tile.rect.cols, "ends at the pane's edge");
            let ink = if tile.focused {
                EdgeInk::Lit
            } else {
                EdgeInk::Title
            };
            assert_eq!(at(from + 1), Some((CLOSE_MARK, ink)), "{:?}", tile.rect);
            // The name stops before the close: no cell of it is the close's.
            assert_eq!(at(from), Some((' ', ink)));
        }
        // The long name is cut short for it, not drawn over it.
        let top: String = grid[0].iter().map(|c| c.map_or(' ', |(c, _)| c)).collect();
        assert_eq!(top.matches(CLOSE_MARK).count(), 2, "{top:?}");
        assert!(!top.contains("conversation title"), "{top:?}");
        // One pane alone has no edge to wear it on; qass's panes are fixed.
        let mut alone = pane_edges(&tiles[..1], &[], &rows, theme::Role::Space(2), 40, 10);
        put_close_marks(&mut alone, &tiles[..1], None);
        assert!(
            alone[0]
                .iter()
                .all(|c| c.is_none_or(|(c, _)| c != CLOSE_MARK))
        );
        let fold = FoldPaint {
            board: 1,
            qass: 2,
            folded: None,
            path: false,
            caret: true,
        };
        let mut fixed = pane_edges(&tiles, &[], &rows, theme::Role::Space(2), 40, 10);
        put_close_marks(&mut fixed, &tiles, Some(fold));
        assert!(
            fixed[0]
                .iter()
                .all(|c| c.is_none_or(|(c, _)| c != CLOSE_MARK))
        );
    }

    /// Two agents split, each with its rail inside its tile: the focused agent's lit frame runs
    /// round its whole tile, its rail included, and the other agent's tile stays quiet.
    #[test]
    fn the_focused_agents_lit_frame_runs_round_its_rail() {
        let rows = [row(1, "claude", "working"), row(2, "claude", "working")];
        let area = crate::layout::Rect {
            x: 0,
            y: 0,
            cols: 100,
            rows: 12,
        };
        let mut layout = crate::layout::Layout::single(1);
        assert!(layout.split_placeholder(1, crate::layout::Dir::V, area));
        assert!(layout.bind_placeholder(2));
        let mut tiles = Vec::new();
        let mut rails = Vec::new();
        for (terminal, tile) in layout.tile_rects(area) {
            let rail = crate::tabq::Rail { terminal, w: 4 };
            let (term, cells) = crate::tabq::split(tile, rail);
            tiles.push(Tile {
                terminal,
                rect: term,
                snapshot: None,
                focused: terminal == 2,
            });
            rails.push((cells, terminal == 2));
        }
        let ink = theme::Role::Space(2);
        let grid = pane_edges(&tiles, &rails, &rows, ink, 100, 12);
        let lit = Some(EdgeInk::Frame(ink));
        let ink_at = |y: usize, x: usize| grid[y][x].map(|(_, ink)| ink);
        let (first, second) = (rails[0].0, rails[1].0);
        // The focused tile: over its rail, its right edge and its rule, all lit.
        assert_eq!(ink_at(0, second.x + 1), lit, "the top over its rail");
        assert_eq!(ink_at(11, second.x + 1), lit, "the bottom under it");
        assert_eq!(ink_at(5, second.x + second.cols), lit, "its right edge");
        assert_eq!(ink_at(5, second.x - 1), lit, "the rule");
        // The other agent's rail is quiet.
        assert_eq!(ink_at(0, first.x + 1), Some(EdgeInk::Line));
        assert_eq!(ink_at(5, first.x - 1), Some(EdgeInk::Line));
    }

    #[test]
    fn two_side_by_side_panes_both_paint_and_share_the_width() {
        let rows = [row(1, "zsh", "idle"), row(2, "claude", "working")];
        let spaces = spaces();
        let left = snapshot(&["left side"]);
        let right = snapshot(&["right side"]);
        let (pane_cols, pane_rows) = pane_size(80, 24);
        let half = (pane_cols as usize - 1) / 2;
        let painted = paint_two_panes(
            &rows,
            &spaces,
            Some(&left),
            Some(&right),
            1,
            vec![
                (
                    1,
                    crate::layout::Rect {
                        x: 0,
                        y: 0,
                        cols: half,
                        rows: pane_rows as usize,
                    },
                ),
                (
                    2,
                    crate::layout::Rect {
                        x: half + 1,
                        y: 0,
                        cols: pane_cols as usize - half - 1,
                        rows: pane_rows as usize,
                    },
                ),
            ],
        );
        assert!(painted.contains("left side"), "{painted:?}");
        assert!(painted.contains("right side"), "{painted:?}");
        assert!(painted.contains('\u{2502}'), "no divider: {painted:?}");
    }

    #[test]
    fn a_pane_without_a_snapshot_yet_paints_blank_but_keeps_its_place() {
        let rows = [row(1, "zsh", "idle"), row(2, "zsh", "starting")];
        let spaces = spaces();
        let left = snapshot(&["left side"]);
        let (pane_cols, pane_rows) = pane_size(80, 24);
        let half = (pane_cols as usize - 1) / 2;
        let painted = paint_two_panes(
            &rows,
            &spaces,
            Some(&left),
            None,
            1,
            vec![
                (
                    1,
                    crate::layout::Rect {
                        x: 0,
                        y: 0,
                        cols: half,
                        rows: pane_rows as usize,
                    },
                ),
                (
                    2,
                    crate::layout::Rect {
                        x: half + 1,
                        y: 0,
                        cols: pane_cols as usize - half - 1,
                        rows: pane_rows as usize,
                    },
                ),
            ],
        );
        assert!(painted.contains("left side"), "{painted:?}");
        assert!(painted.contains('\u{2502}'), "no divider: {painted:?}");
    }

    #[test]
    fn stacked_panes_show_both_and_mark_the_focused_one() {
        let rows = [row(1, "zsh", "idle"), row(2, "zsh", "idle")];
        let spaces = spaces();
        let top = snapshot(&["top row"]);
        let bottom = snapshot(&["bottom row"]);
        let (pane_cols, pane_rows) = pane_size(80, 24);
        let area = crate::layout::Rect {
            x: 0,
            y: 0,
            cols: pane_cols as usize,
            rows: pane_rows as usize,
        };
        // Real tiles, split the way the tree splits them: the gap round each and the
        // focused one's corners are `Layout::inner`'s and `pane_edges`' job, not something a
        // test builds by hand.
        let mut layout = crate::layout::Layout::single(1);
        assert!(layout.split_placeholder(1, crate::layout::Dir::H, area));
        assert!(layout.bind_placeholder(2));
        let painted = paint_two_panes(
            &rows,
            &spaces,
            Some(&top),
            Some(&bottom),
            1,
            layout.tile_rects(area),
        );
        assert!(painted.contains("top row"), "{painted:?}");
        assert!(painted.contains("bottom row"), "{painted:?}");
        // A frame round both, one line between them joined into it at each end.
        assert!(
            painted.contains('\u{256d}') && painted.contains('\u{256f}'),
            "the frame has no corners: {painted:?}"
        );
        assert!(
            painted.contains('\u{251c}') && painted.contains('\u{2524}'),
            "no line runs between the panes: {painted:?}"
        );
    }
    #[test]
    fn the_pane_shrinks_from_the_right_exactly_as_it_shrinks_from_the_left() {
        assert_eq!(
            pane_size_for(120, 24, false, 39, sidebar::WIDTH),
            (
                120 - sidebar::WIDTH as u16 - 1 - 39,
                (24 - TABS - STATUS) as u16
            )
        );
        assert_eq!(
            pane_size_for(120, 24, false, 0, sidebar::WIDTH),
            pane_size(120, 24)
        );
        // Pulled widths move both the rule and the pane with it.
        assert_eq!(left_for(120, false, 18), 19);
        assert_eq!(left_for(120, false, 36), 37);
        assert_eq!(
            pane_size_for(120, 24, false, 0, 18),
            (120 - 18 - 1, (24 - TABS - STATUS) as u16)
        );
    }

    /// The close box and the keys box on windows that cannot hold them, and a name that
    /// carries a control sequence. Found in the last review: the keys box underflowed at
    /// two columns, and the close box wrote a program's name to the terminal raw.
    #[test]
    fn the_close_box_cleans_what_it_names_and_tiny_windows_paint_nothing_wrong() {
        // Named after the tab, as the bar names it: the chosen name, not the program.
        let rows = [AgentRow {
            name: Some("release\x1b]52;c;aGk=\x07".to_string()),
            ..row(1, "claude", "working")
        }];
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let behind = crate::run::Behind::default();
        let frame = |cols, lines, closing, reading| Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &[],
            panes: std::collections::BTreeMap::new(),
            space: Some(1),
            focused: 1,
            snapshot: None,
            cols,
            lines,
            message: Some("close claude (working)? Y closes it, any other key keeps it"),
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Chrome {
                closing,
                ..Default::default()
            },
        };
        let painted = paint(&frame(100, 30, Some(1), None));
        assert!(strip(&painted).contains("close release"), "{painted:?}");
        assert!(
            !painted.contains("\x1b]52"),
            "a name wrote a sequence: {painted:?}"
        );
        // Too small for the box: the question stays on the notice row.
        let small = strip(&paint(&frame(100, 6, Some(1), None)));
        assert!(small.contains("Y closes it"), "{small:?}");
        // The keys box at one and two columns paints nothing and does not panic.
        for cols in [1u16, 2, 3] {
            let _ = paint(&frame(cols, 24, None, Some(crate::run::Reading::Keybinds)));
        }
    }

    /// A focused slept tab has a blank pane that takes no keys: the notice
    /// row names the way out instead of leaving it to read as a hang.
    #[test]
    fn a_focused_sleeping_tab_names_how_to_dismiss_it() {
        let rows = [row(1, "claude", "working"), row(2, "claude", "sleeping")];
        let (spaces, panes) = (spaces(), std::collections::BTreeMap::new());
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let behind = crate::run::Behind {
            terminal: 0,
            from: 0,
            lines: Vec::new(),
            total: 0,
        };
        let frame = |focused| Frame {
            armed: None,
            drawer: None,
            rows: &rows,
            spaces: &spaces,
            panes: panes.clone(),
            space: Some(1),
            focused,
            snapshot: None,
            cols: 100,
            lines: 24,
            message: None,
            hint: None,
            palette: None,
            prompt: None,
            menu: None,
            collapsed: false,
            reading: None,
            selection: None,
            scroll: 0,
            tick: 0,
            now_unix: TEST_NOW,
            sidebar_width: sidebar::WIDTH,
            view: sidebar::View::Tree,
            seen: &seen,
            unseen: &unseen,
            anchor: 0,
            rows_back: 0,
            tiles: Vec::new(),
            behind: &behind,
            image_notice: None,
            toast: None,
            chrome: Default::default(),
        };
        let slept = here(&frame(2));
        assert!(slept.ends_with(", sleeping  ctrl-a x dismiss"), "{slept:?}");
        let live = here(&frame(1));
        assert!(live.ends_with(", working"), "{live:?}");
    }

    /// While no agent runs, the calm row says how to start one; an agent on the list, a
    /// sleeping focus, qass's own tab and an agent only in qass's space each decide it as they
    /// should, and the painted row carries it.
    #[test]
    fn the_calm_row_says_how_to_start_an_agent_until_one_runs() {
        let shell = AgentRow {
            agent: false,
            ..row(1, "zsh", "idle")
        };
        let mut qass_spaces = spaces();
        qass_spaces.push(WorkspaceRow {
            id: 2,
            name: sidebar::QASS_SPACE.to_string(),
            ..spaces()[0].clone()
        });
        let in_qass = AgentRow {
            workspace: 2,
            ..row(3, "claude", "idle")
        };
        let panes = std::collections::BTreeMap::new();
        let (seen, unseen) = (sidebar::Seen::new(), sidebar::Unseen::new());
        let behind = crate::run::Behind {
            terminal: 0,
            from: 0,
            lines: Vec::new(),
            total: 0,
        };
        let say = |rows: &[AgentRow], spaces: &[WorkspaceRow], focused| {
            let frame = Frame {
                armed: None,
                drawer: None,
                rows,
                spaces,
                panes: panes.clone(),
                space: Some(1),
                focused,
                snapshot: None,
                cols: 100,
                lines: 24,
                message: None,
                hint: None,
                palette: None,
                prompt: None,
                menu: None,
                collapsed: false,
                reading: None,
                selection: None,
                scroll: 0,
                tick: 0,
                now_unix: TEST_NOW,
                sidebar_width: sidebar::WIDTH,
                view: sidebar::View::Tree,
                seen: &seen,
                unseen: &unseen,
                anchor: 0,
                rows_back: 0,
                tiles: Vec::new(),
                behind: &behind,
                image_notice: None,
                toast: None,
                chrome: Default::default(),
            };
            let (_, watched) = sidebar::shown(frame.spaces, frame.rows);
            (calm(&frame, watched), strip(&paint(&frame)))
        };
        let base = spaces();
        let (said, painted) = say(std::slice::from_ref(&shell), &base, 1);
        assert_eq!(said, START_AGENT);
        assert!(painted.contains(START_AGENT), "{painted:?}");
        let with_agent = [shell.clone(), row(2, "claude", "working")];
        let (said, painted) = say(&with_agent, &base, 1);
        assert_ne!(said, START_AGENT);
        assert!(!painted.contains(START_AGENT), "{painted:?}");
        let slept = [AgentRow {
            state: "sleeping".into(),
            ..shell.clone()
        }];
        assert!(say(&slept, &base, 1).0.ends_with("ctrl-a x dismiss"));
        assert!(
            say(std::slice::from_ref(&shell), &base, 9)
                .0
                .ends_with("nothing open")
        );
        assert_eq!(
            say(&[shell.clone(), in_qass.clone()], &qass_spaces, 1).0,
            START_AGENT
        );
        // The keyboard in qass's own tab: that is an agent already.
        assert_ne!(say(&[shell, in_qass], &qass_spaces, 3).0, START_AGENT);
        assert!(START_AGENT.len() < 50);
    }
    /// The park label stands only on a straight run of a frame: never on a joint, which
    /// would leave a divider hanging, nor on a name.
    #[test]
    fn the_park_label_stands_only_on_a_straight_line() {
        assert!(bare_line(None));
        assert!(bare_line(Some(('\u{2500}', EdgeInk::Line))));
        assert!(bare_line(Some((
            '\u{2500}',
            EdgeInk::Frame(theme::Role::Brand)
        ))));
        assert!(!bare_line(Some(('\u{2534}', EdgeInk::Line))));
        assert!(!bare_line(Some(('x', EdgeInk::Title))));
    }

    /// The handle's cells are ember edge cells over the divider only: a cell that holds a name or
    /// a joint keeps it, a straight line of the frame is lit, and nothing outside it is touched.
    #[test]
    fn the_handle_fills_only_free_cells_of_its_line() {
        use crate::qass_screen::Handle;
        let mut grid: Vec<Vec<Option<(char, EdgeInk)>>> = vec![vec![None; 10]; 10];
        grid[4][3] = Some(('x', EdgeInk::Title));
        grid[5][3] = Some(('\u{2502}', EdgeInk::Line));
        grid[6][3] = Some(('\u{251c}', EdgeInk::Line));
        put_handle(
            &mut grid,
            Handle {
                x: 3,
                y: 2,
                len: 5,
                vertical: true,
            },
        );
        let column: Vec<_> = (0..10).map(|y| grid[y][3]).collect();
        assert_eq!(column[2], Some(('\u{2502}', EdgeInk::Lit)));
        assert_eq!(column[3], Some(('\u{2502}', EdgeInk::Lit)));
        assert_eq!(column[4], Some(('x', EdgeInk::Title)), "a name is kept");
        assert_eq!(column[5], Some(('\u{2502}', EdgeInk::Lit)), "a line is lit");
        assert_eq!(
            column[6],
            Some(('\u{251c}', EdgeInk::Line)),
            "a joint is kept"
        );
        assert_eq!((column[1], column[7]), (None, None), "only its own cells");
        assert!(grid.iter().flatten().filter(|c| c.is_some()).count() == 5);
        // A row of it, off the edge of the grid: clipped, no panic.
        put_handle(
            &mut grid,
            Handle {
                x: 8,
                y: 9,
                len: 6,
                vertical: false,
            },
        );
        assert_eq!(grid[9][9], Some(('\u{2500}', EdgeInk::Lit)));
    }
}
