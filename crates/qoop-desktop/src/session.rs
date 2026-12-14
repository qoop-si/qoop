//! The session page: the space's tabs, the tab's panes as the daemon keeps them (read only)
//! with this agent's question under them, and the panel ("Other agents waiting" over "This
//! agent") or d-review as drawers beside them, closed until asked for (their width is dragged,
//! see `shell.rs`).
//!
//! The terminal keeps the keys: the panel and the review are driven by clicks and by the
//! prefix; inside the review, which takes the focus while open, `x` marks the finish read and
//! `n` opens the next file. Escape inside the panel closes it.

use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, ClipboardItem, Context, FocusHandle, FontFeatures, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollDelta,
    ScrollEvent, Window, div, prelude::*, px, relative,
};
use qoop_runtime::control::{ControlRequest, Pane, SplitDir, TerminalStream};
use qoop_runtime::daemon::{MAX_SCROLLBACK_ROWS, ModesWire, SnapshotWire};
use qoop_tui::inbox::{Inbox, Item};

use crate::app::{Desk, Page, Term};
use crate::element::TerminalElement;
use crate::link::{self, Up};
use crate::review::{self, Mark, Review};
use crate::shell::Edge;
use crate::state::{self, Kind, Slot};
use crate::theme::{DARK, MONO_FONT, TERMINAL_BG, Theme, c, ca};
use crate::ui::{self, Icon};

/// The Panel toggle's least width: its icon, "Panel" and a "99+" count (118 px in the tests'
/// font), with room to spare for the system font.
const PANEL_TOGGLE_W: f32 = 128.;

/// The most diff rows the open file draws; the rest are in the editor.
const DIFF_ROWS: usize = 600;

/// What the wheel moves per notch, in rows.
const WHEEL_ROWS: f32 = 3.;

impl Desk {
    /// Hold `focus` and the other panes of its tab (the daemon's tree, on a session page),
    /// keeping what each pane already had, showing the new ones and hiding the ones gone.
    pub(crate) fn set_panes(&mut self, focus: Option<TerminalStream>) {
        let leaves = match (focus, self.page) {
            (Some(t), Page::Session(_)) => self.model.tree_of(t).leaves(),
            (Some(t), _) => vec![t],
            (None, _) => Vec::new(),
        };
        let mut old: Vec<Term> = self.term.take().into_iter().collect();
        old.append(&mut self.others);
        let before: BTreeSet<TerminalStream> = old.iter().map(|t| t.terminal).collect();
        let mut take = |t: TerminalStream| match old.iter().position(|o| o.terminal == t) {
            Some(i) => old.swap_remove(i),
            None => Term::new(t),
        };
        self.term = focus.map(&mut take);
        self.others = leaves
            .iter()
            .filter(|&&t| Some(t) != focus)
            .map(|&t| take(t))
            .collect();
        let gone: Vec<TerminalStream> = old.iter().map(|t| t.terminal).collect();
        let new: Vec<TerminalStream> = leaves
            .iter()
            .copied()
            .chain(focus)
            .filter(|t| !before.contains(t))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !gone.is_empty() {
            let _ = self.up.send(Up::Hide(gone));
        }
        if !new.is_empty() {
            let _ = self.up.send(Up::Show(new));
        }
    }

    /// Machines whose link just came up: the mux let go of their subscriptions when the link
    /// dropped (or never took one made while it was down), so their panes on screen are shown
    /// again, which brings a fresh screen, told their size again, and the strip is read again
    /// when the tab on screen is theirs. Right after this Mac's daemon reconnects the first
    /// list counts every up link as back, so a remote pane already shown gets a second Show
    /// and one extra full screen: harmless, both ends keep sets.
    pub(crate) fn machines_back(&mut self, back: &[usize]) {
        let theirs = |t: TerminalStream| back.contains(&qoop_tui::mux::machine_of_terminal(t));
        let mut again = Vec::new();
        for term in self.term.iter().chain(&self.others) {
            if theirs(term.terminal) {
                term.sent.set((0, 0));
                again.push(term.terminal);
            }
        }
        if again.is_empty() {
            return;
        }
        let _ = self.up.send(Up::Show(again));
        if self.term.as_ref().is_some_and(|t| theirs(t.terminal)) {
            self.ask_strip();
        }
    }

    /// After a new agent list: the panes follow a split made or undone.
    pub(crate) fn rows_changed(&mut self) {
        let Page::Session(_) = self.page else {
            return;
        };
        let shown = self.term.as_ref().map(|t| t.terminal);
        if let Some(focus) = shown {
            let held: Vec<TerminalStream> = self
                .term
                .iter()
                .chain(&self.others)
                .map(|t| t.terminal)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mut wanted = self.model.tree_of(focus).leaves();
            wanted.sort_unstable();
            if wanted != held {
                self.set_panes(Some(focus));
            }
        }
    }

    /// Read the open task of the tab on screen, by the tab's number (routed to its machine).
    pub(crate) fn ask_strip(&mut self) {
        let Page::Session(terminal) = self.page else {
            return;
        };
        let id = link::fresh_id("task");
        self.strip_ask = Some(id.clone());
        self.ask(ControlRequest::TaskRead {
            id,
            board: false,
            task: None,
            terminal: Some(terminal),
            token: None,
            before: None,
            lost: false,
        });
    }

    pub(crate) fn panes_mut(&mut self) -> impl Iterator<Item = &mut Term> {
        self.term.iter_mut().chain(self.others.iter_mut())
    }

    fn pane_mut(&mut self, terminal: TerminalStream) -> Option<&mut Term> {
        self.panes_mut().find(|t| t.terminal == terminal)
    }

    /// Rows of scrollback came: held by the pane whose ask they answer; any other answer is
    /// stale and dropped.
    pub(crate) fn scrolled_back(&mut self, id: &str, from: u64, total: u64, lines: Vec<String>) {
        let next = self
            .panes_mut()
            .find(|t| t.asked_is(id))
            .and_then(|t| t.came(id, from, total, lines));
        if let Some(next) = next {
            self.ask(next);
        }
    }

    /// The wheel over a pane: `rows` up (positive) or down, at `cell` of the program's screen,
    /// as a terminal does it (the TUI's own wheel): a program that asked for the mouse gets wheel
    /// reports there, one a notch of `WHEEL_ROWS` rows (a trackpad's rows add up to one), and
    /// scrolls its own view; a full screen program that did not gets the arrow keys; anything
    /// else moves this pane back through its scrollback. Shift, or a view already scrolled back,
    /// keeps the scrollback whatever the program asked.
    fn wheel(&mut self, terminal: TerminalStream, rows: i64, cell: (usize, usize), shift: bool) {
        let Some(term) = self.pane_mut(terminal) else {
            return;
        };
        let modes = term.screen.as_ref().map(|s| s.modes);
        if !shift && term.scroll == 0 {
            let mut whole = rows;
            if modes.as_ref().is_some_and(|m| m.mouse_reporting) {
                term.report_rows += rows;
                let notch = WHEEL_ROWS as i64;
                whole = term.report_rows / notch * notch;
                term.report_rows -= whole;
            }
            if let Some(bytes) = modes.as_ref().and_then(|m| wheel_bytes(m, whole, cell)) {
                let _ = self.up.send(Up::Input(terminal, bytes));
            }
            // A full screen program has no scrollback of its own here.
            if modes.is_some_and(|m| m.mouse_reporting || m.alt_screen) {
                return;
            }
        }
        if let Some(ask) = self.pane_mut(terminal).and_then(|term| term.wheel(rows)) {
            self.ask(ask);
        }
    }

    /// Whether the program in `terminal` gets the mouse: it asked for it, and shift (the way
    /// every terminal lets a person select anyway) is not held.
    fn program_mouse(&self, terminal: TerminalStream, shift: bool) -> bool {
        !shift
            && self.term.as_ref().is_some_and(|t| {
                t.terminal == terminal
                    && t.scroll == 0
                    && t.screen.as_ref().is_some_and(|s| s.modes.mouse_reporting)
            })
    }

    /// Back to the live screen, as typing does.
    pub(crate) fn back_to_live(&mut self) {
        if let Some(term) = self.term.as_mut() {
            term.live();
        }
    }

    fn cell_at(&self, term: &Term, at: Point<Pixels>) -> (usize, usize) {
        cell_in(term.area.get(), self.cells.width, self.cells.height, at)
    }

    /// The cell of the program's own screen under `at`: the pane's cell plus where its view of
    /// that screen starts (a screen held larger elsewhere is drawn from `viewport`), as Cmd+C
    /// reads it.
    fn program_cell(&self, term: &Term, at: Point<Pixels>) -> (usize, usize) {
        let (row, col) = self.cell_at(term, at);
        let (top, left) = term
            .viewport
            .get()
            .map_or((0, 0), |v| (usize::from(v.row), usize::from(v.col)));
        (row + top, col + left)
    }

    /// The tab a link under `at` names, when the cell is one a program linked (`OSC 8`) to an
    /// agent's tab (`qoop://tab?t=N`, `agentref`): read from what the pane shows, scrolled
    /// back or live, as Cmd+C reads it.
    fn tab_link_at(
        &self,
        terminal: TerminalStream,
        at: Point<Pixels>,
    ) -> Option<qoop_runtime::agentref::Target> {
        let term = self.term.as_ref().filter(|t| t.terminal == terminal)?;
        let shown = term.shown()?;
        let (row, col) = self.program_cell(term, at);
        let uri = qoop_tui::hyperlink::link_at(
            shown.lines.get(row)?,
            shown.styles.get(row)?,
            &shown.links,
            col,
        )?;
        qoop_runtime::agentref::parse(&uri)
    }

    /// Open the tab a link names: an awake agent's page; a sleeping tab woken, then its page; and
    /// for a tab that no longer holds the agent the link named (its session id), or a number no
    /// tab of this machine has, nothing but the line "that agent is closed".
    fn open_tab_link(
        &mut self,
        to: qoop_runtime::agentref::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = to.terminal;
        let awake = self
            .model
            .row(terminal)
            .filter(|r| state::machine_of(r.workspace) == 0)
            .is_some_and(|r| to.names(r.agent_session.as_deref()));
        if awake {
            self.open(Page::Session(terminal), window, cx);
            return;
        }
        let asleep = self
            .model
            .spaces
            .iter()
            .filter(|w| state::machine_of(w.id) == 0)
            .find_map(|w| {
                w.sleeping
                    .iter()
                    .find(|t| t.terminal == terminal)
                    .map(|t| (w.id, t.session.clone()))
            })
            .filter(|(_, session)| to.names(session.as_deref()));
        if let Some((space, _)) = asleep {
            self.ask(ControlRequest::WakeWorkspace {
                id: link::fresh_id("wake"),
                workspace: Some(space),
                terminal: Some(terminal),
            });
            self.open(Page::Session(terminal), window, cx);
            return;
        }
        self.tab_said = Some("That agent is closed".to_string());
        cx.notify();
    }

    fn pane_down(
        &mut self,
        terminal: TerminalStream,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.term.as_ref().map(|t| t.terminal) != Some(terminal) {
            self.open(Page::Session(terminal), window, cx);
            return;
        }
        window.focus(&self.term_focus, cx);
        // Cmd+click on a link to an agent's tab opens it, before the program or a selection
        // takes the click (Ctrl+click is the context menu on a Mac).
        if event.modifiers.platform
            && let Some(to) = self.tab_link_at(terminal, event.position)
        {
            self.open_tab_link(to, window, cx);
            return;
        }
        if self.program_mouse(terminal, event.modifiers.shift) {
            // The click is the program's: its own menus and buttons take it, and its release
            // goes wherever the pointer is let go (`pane_up`).
            if let Some(term) = self.term.as_mut() {
                term.selection = None;
            }
            if let Some(cell) = self
                .term
                .as_ref()
                .map(|term| self.program_cell(term, event.position))
            {
                let _ = self
                    .up
                    .send(Up::Input(terminal, mouse_report(0, cell, true)));
                self.forwarded = Some((terminal, cell));
            }
            cx.notify();
            return;
        }
        let cell = self
            .term
            .as_ref()
            .map(|term| self.cell_at(term, event.position));
        if let (Some(term), Some(cell)) = (self.term.as_mut(), cell) {
            term.selection = Some((cell, cell));
        }
        cx.notify();
    }

    fn pane_drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // A divider being dragged across the terminal selects nothing in it.
        if event.pressed_button != Some(MouseButton::Left) || self.drag.is_some() {
            return;
        }
        // A press the program took: it hears the drag (button 0 held, motion 32), once a cell.
        if let Some((terminal, last)) = self.forwarded {
            let cell = self
                .term
                .as_ref()
                .filter(|t| t.terminal == terminal)
                .map(|term| self.program_cell(term, event.position));
            if let Some(cell) = cell.filter(|c| *c != last) {
                let _ = self
                    .up
                    .send(Up::Input(terminal, mouse_report(32, cell, true)));
                self.forwarded = Some((terminal, cell));
            }
            return;
        }
        let Some(cell) = self
            .term
            .as_ref()
            .filter(|t| t.selection.is_some())
            .map(|term| self.cell_at(term, event.position))
        else {
            return;
        };
        if let Some((_, end)) = self.term.as_mut().and_then(|t| t.selection.as_mut())
            && *end != cell
        {
            *end = cell;
            cx.notify();
        }
    }

    /// The button let go, over a pane or anywhere else: a press the program took gets its
    /// release (whatever shift does meanwhile); a click that selected nothing clears.
    fn pane_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((terminal, last)) = self.forwarded.take() {
            let cell = self
                .term
                .as_ref()
                .filter(|t| t.terminal == terminal)
                .map_or(last, |term| self.program_cell(term, event.position));
            let _ = self
                .up
                .send(Up::Input(terminal, mouse_report(0, cell, false)));
            return;
        }
        if let Some(term) = self.term.as_mut()
            && term.selection.is_some_and(|(a, b)| a == b)
        {
            term.selection = None;
            cx.notify();
        }
    }

    /// Cmd+C: the selected cells of what the pane shows, as text.
    pub(crate) fn copy(&self, cx: &mut Context<Self>) -> bool {
        let Some(term) = self.term.as_ref() else {
            return false;
        };
        let (Some((a, b)), Some(shown)) = (term.selection, term.shown()) else {
            return false;
        };
        let (top, left) = term
            .viewport
            .get()
            .map_or((0, 0), |v| (usize::from(v.row), usize::from(v.col)));
        let text = state::selected_text(
            &shown.lines,
            (a.0 + top, a.1 + left),
            (b.0 + top, b.1 + left),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// Cmd+V: the clipboard's text as a paste; the daemon brackets it when the program asked.
    pub(crate) fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if let Some(term) = self.term.as_ref().filter(|_| self.connected)
            && !text.is_empty()
        {
            let terminal = term.terminal;
            let _ = self.up.send(Up::Paste(terminal, text.into_bytes()));
            self.typed_at.insert(terminal, std::time::Instant::now());
        }
        self.back_to_live();
    }

    /// The tab on screen runs on this machine: its checkout can be read and opened here.
    pub(crate) fn here(&self, terminal: TerminalStream) -> Option<String> {
        let row = self.model.row(terminal)?;
        (state::machine_of(row.workspace) == 0)
            .then(|| row.cwd.clone())
            .flatten()
    }

    /// Changes: the review of the tab on screen, read now in this process; again closes it.
    pub(crate) fn toggle_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.take().is_some() {
            window.focus(&self.term_focus, cx);
            cx.notify();
            return;
        }
        let Page::Session(terminal) = self.page else {
            return;
        };
        let Some(cwd) = self.here(terminal) else {
            return;
        };
        // The review takes the panel's room: a field open in a block goes with it.
        self.park_block_field(cx);
        let id = link::fresh_id("changes");
        self.review = Some(Review {
            terminal,
            id: id.clone(),
            read: None,
            open: 0,
            said: None,
        });
        let _ = self.up.send(Up::Changes { id, terminal, cwd });
        window.focus(&self.review_focus, cx);
        cx.notify();
    }

    /// The panel: open or closed, only ever by the person. The review takes the same room, so
    /// opening the panel closes it. The terminal has the keys after.
    pub(crate) fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.take().is_some() {
            self.panel_open = true;
        } else if self.panel_open {
            self.close_panel(cx);
        } else {
            self.panel_open = true;
        }
        window.focus(&self.term_focus, cx);
        cx.notify();
    }

    /// The panel closes. A block's own-answer field closes with it, its words kept as that
    /// question's draft (as when a question goes): left open behind the terminal it would turn
    /// off the card's digits, and a digit would reach the agent raw.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) {
        self.panel_open = false;
        self.park_block_field(cx);
    }

    /// A block's own-answer field leaves the screen: closed, its words kept as the draft.
    fn park_block_field(&mut self, cx: &mut Context<Self>) {
        let in_block = self.own.as_ref().is_some_and(|own| {
            let slot = match &own.card {
                Some(card) => Slot::Card(card.clone()),
                None => Slot::Agent(own.terminal),
            };
            self.others_shown.contains(&slot)
        });
        if in_block && let Some(own) = self.own.take() {
            let words = own.field.read(cx).text.trim().to_string();
            if !words.is_empty() {
                let slot = match own.card {
                    Some(card) => Slot::Card(card),
                    None => Slot::Agent(own.terminal),
                };
                self.drafts.insert(slot, words);
            }
        }
    }

    /// Whether the panel is drawn: open, on an agent page, the review not in its room.
    pub(crate) fn panel_drawn(&self) -> bool {
        self.panel_open && self.review.is_none() && self.term_drawn()
    }

    /// Escape with the keys in the panel: out of a block's own-answer field first (its words
    /// kept, the keys on that block's head), else the panel closes and the terminal has the
    /// keys.
    pub(crate) fn panel_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self
            .own
            .as_ref()
            .filter(|o| o.field.read(cx).focus.is_focused(window))
            .map(|o| match &o.card {
                Some(card) => Slot::Card(card.clone()),
                None => Slot::Agent(o.terminal),
            });
        if let Some(head) = field.and_then(|slot| self.block_head(&slot)) {
            window.focus(&head, cx);
        } else {
            self.close_panel(cx);
            window.focus(&self.term_focus, cx);
        }
        cx.notify();
    }

    /// The head of the panel's block for `slot`, while it is drawn.
    pub(crate) fn block_head(&self, slot: &Slot) -> Option<FocusHandle> {
        if !self.panel_drawn() || !self.others_shown.contains(slot) {
            return None;
        }
        self.blocks.borrow().get(slot).map(|(_, head)| head.clone())
    }

    /// The Inbox items the panel lists: every one but this agent's own (its menu and its
    /// cards stay under the terminal), so none is drawn twice.
    pub(crate) fn others_of<'a>(&self, list: &'a Inbox) -> Vec<&'a Item> {
        let here = self.term.as_ref().map(|t| t.terminal);
        list.items
            .iter()
            .filter(|i| i.terminal.is_none() || i.terminal != here)
            .collect()
    }

    /// Before each frame: hold "Other agents waiting" while the pointer is on it or the keys
    /// drive inside the panel (as the Inbox list holds), and when a block whose item left had
    /// the keys, give them to the next block's head, or the pane's head when none is left.
    pub(crate) fn update_others(
        &mut self,
        list: &Inbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.panel_drawn() {
            self.others_hovered = false;
            self.others_held = None;
            self.others_shown.clear();
            self.blocks.borrow_mut().clear();
            return;
        }
        // Another agent's page (`⌘J`, a click in the column): what the pane held was drawn
        // for the page before, and a hover there says nothing until the pointer moves.
        let on = self.term.as_ref().map(|t| t.terminal);
        if on != self.others_on {
            self.others_on = on;
            self.others_hovered = false;
            self.others_held = None;
        }
        let live: Vec<Slot> = self
            .others_of(list)
            .iter()
            .map(|i| i.slot.clone())
            .collect();
        let keys =
            window.last_input_was_keyboard() && self.others_focus.contains_focused(window, cx);
        if self.others_hovered || keys {
            if self.others_held.is_none() {
                self.others_held = Some(
                    self.others_of(list)
                        .iter()
                        .map(|i| (i.slot.clone(), self.item_who(i)))
                        .collect(),
                );
            }
        } else {
            self.others_held = None;
        }
        let gone: Vec<Slot> = self
            .others_shown
            .iter()
            .filter(|s| !live.contains(s))
            .cloned()
            .collect();
        for slot in gone {
            let had_keys = self
                .blocks
                .borrow()
                .get(&slot)
                .is_some_and(|(block, _)| block.contains_focused(window, cx));
            if !had_keys {
                continue;
            }
            let shown = &self.others_shown;
            let at = shown.iter().position(|s| *s == slot).unwrap_or(0);
            let next = shown[at + 1..]
                .iter()
                .chain(shown[..at].iter().rev())
                .find(|s| live.contains(s))
                .cloned();
            let to = match next {
                Some(next) => self.block_handles(&next, cx).1,
                None => self.others_head.clone(),
            };
            window.focus(&to, cx);
        }
        self.blocks
            .borrow_mut()
            .retain(|slot, _| live.contains(slot));
        self.others_shown = live;
    }

    /// A block's two handles (the block, its head), made before it is drawn.
    fn block_handles(&self, slot: &Slot, cx: &mut Context<Self>) -> (FocusHandle, FocusHandle) {
        self.blocks
            .borrow_mut()
            .entry(slot.clone())
            .or_insert_with(|| (cx.focus_handle(), cx.focus_handle()))
            .clone()
    }

    /// Mark read: the finish on screen counts as seen, for that stop only.
    fn mark_read(&mut self) {
        let Some(terminal) = self.review.as_ref().map(|r| r.terminal) else {
            return;
        };
        let Some(stop) = self.model.row(terminal).and_then(|r| r.stop.clone()) else {
            return;
        };
        self.ask(ControlRequest::Seen {
            id: link::fresh_id("seen"),
            terminal,
            stop: Some(stop),
        });
    }

    fn review_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if k.modifiers.control || k.modifiers.platform || k.modifiers.alt {
            return;
        }
        match crate::keys::typed(k) {
            "x" => self.mark_read(),
            "n" => {
                if let Some(review) = self.review.as_mut() {
                    review.next_file();
                }
            }
            "escape" => {
                self.review = None;
                window.focus(&self.term_focus, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A file of the review in the person's editor, at `line` when given.
    fn open_file(&mut self, path: &str, line: Option<u32>) {
        let Some(review) = self.review.as_mut() else {
            return;
        };
        let Some(Ok(changes)) = &review.read else {
            return;
        };
        match review::editor_for(
            Path::new(&changes.root),
            path,
            line,
            qoop_runtime::changes::tool,
        ) {
            Ok((program, args)) => {
                review.said = None;
                review::launch(&program, &args);
            }
            Err(why) => review.said = Some(why),
        }
    }

    /// The centre of a session page: the agent's header, its tabs, the terminal with the
    /// question card under it, and the task strip or the review as a drawer once asked for.
    pub fn session(
        &self,
        inbox: &qoop_tui::inbox::Inbox,
        t: &Theme,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(term) = self.term.as_ref() else {
            return div().into_any_element();
        };
        let tree = self.model.tree_of(term.terminal);
        // The panes' tree, for the terminals to be sized from (`element::Gauge`).
        *self.gauge.tree.borrow_mut() = Some(tree.clone());
        // The agent on screen asks something: its card under its screen.
        let asking = self
            .model
            .row(term.terminal)
            .filter(|r| r.menu.is_some() && Kind::of(r).needs_you());
        let drawer = match (&self.review, self.panel_open) {
            (Some(review), _) => Some(self.review_panel(review, t, cx).into_any_element()),
            // The panel keeps an answered agent's block in place with its hold line.
            (None, true) => Some(self.panel(&self.inbox_all(), t, cx)),
            (None, false) => None,
        };
        // qass's cards about this agent stay under its terminal, under its own question when
        // it asks one too: the panel lists only the other agents'.
        let cards = self.questions(term.terminal, asking.is_some(), inbox, t, cx);
        // A pick's line in the card takes its own room: the room under the terminal grows by it.
        let slot = state::Slot::Agent(term.terminal);
        let said_room = match asking {
            Some(_) if self.holds.of(&slot).is_some() || self.said.contains_key(&slot) => {
                crate::question::SAID_ROOM
            }
            _ => 0.,
        };
        let below = asking.is_some()
            || cards.is_some()
            || self
                .closed_card
                .as_ref()
                .is_some_and(|(on, _, _)| *on == term.terminal);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.tab_row(term.terminal, inbox, t, cx))
            // The conversation's rename field, under the row of the Rename button that opened it.
            .when_some(
                self.space_edit
                    .as_ref()
                    .filter(|e| e.target == crate::column::EditFor::Agent(term.terminal)),
                |d, edit| d.child(div().max_w(px(480.)).child(self.edit_box(edit, t, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(12.))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            // The whole column's height, whatever sits under the terminal: what
                            // the terminal is sized from, so a card coming or going sends no
                            // new size (written first, so it is known when the terminal is).
                            .child({
                                let gauge = self.gauge.clone();
                                gpui::canvas(
                                    move |bounds, _, _| gauge.column.set(bounds.size.height),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_full()
                            })
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    // The room the terminals have, less any card under them.
                                    .child({
                                        let gauge = self.gauge.clone();
                                        gpui::canvas(
                                            move |bounds, _, _| gauge.slot.set(bounds.size.height),
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full()
                                    })
                                    .child(self.layout(&tree, focused, cx)),
                            )
                            // Whatever waits on the person sits under the terminal, wrapped
                            // whole; a tall card scrolls inside its own room, never over the
                            // terminal.
                            .when(below, |d| {
                                d.child(ui::scroll(
                                    div()
                                        .id("agent-below")
                                        .debug_selector(|| "agent-below".to_string())
                                        .flex_none()
                                        .max_h(px(self.win_h * 0.6 + said_room))
                                        .overflow_y_scroll()
                                        .flex()
                                        .flex_col()
                                        .gap(px(10.))
                                        .when_some(asking, |d, row| {
                                            d.child(self.question_card(row, t, cx))
                                        })
                                        .when_some(
                                            self.closed_card.as_ref().filter(|(on, _, _)| {
                                                *on == term.terminal && asking.is_none()
                                            }),
                                            |d, (_, menu, line)| {
                                                d.child(self.closed_card_view(menu, line, t, cx))
                                            },
                                        )
                                        .when_some(cards, |d, cards| d.child(cards)),
                                ))
                            }),
                    )
                    .when_some(drawer, |d, drawer| {
                        d.child(self.divider(Edge::Drawer, "Panel width", t, cx))
                            .child(
                                div()
                                    .flex_none()
                                    .h_full()
                                    .w(px(self.drawer_px()))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div().flex_1().min_h_0().flex().flex_col().child(drawer),
                                    ),
                            )
                    }),
            )
            .into_any_element()
    }

    /// The space's tabs, then Changes and Open in editor for a tab on this machine.
    fn tab_row(
        &self,
        shown: TerminalStream,
        inbox: &Inbox,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row = self.model.row(shown);
        let space = row.and_then(|r| self.model.space(r.workspace));
        let tabs = row.map_or_else(Vec::new, |r| self.model.tabs_of(r.workspace));
        let tree = self.model.tree_of(shown).leaves();
        let here = self.here(shown);
        let open = self.panel_open && self.review.is_none();
        // Closed, the panel's toggle carries how many other items wait.
        let waiting = (!open)
            .then(|| self.others_of(inbox).len())
            .filter(|n| *n > 0);
        let totals = self.review.as_ref().and_then(|r| match &r.read {
            Some(Ok(changes)) => Some(changes.totals()),
            _ => None,
        });
        div()
            .flex_none()
            .min_h(px(36.))
            .flex()
            .items_center()
            .gap(px(4.))
            .when_some(space, |d, w| {
                d.child(
                    div()
                        .px(px(8.))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.space(state::space_slot(w)))
                        .whitespace_nowrap()
                        .child(w.name.clone()),
                )
            })
            // One line: each tab shrinks to the room there is, its title cut with an ellipsis
            // and whole in its tooltip (the owner asked for this row to stay one line).
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .aria_label("Tabs")
                    .flex_1()
                    .min_w_0()
                    // Past the shortest titles, the row scrolls sideways: no tab is ever out of reach.
                    .overflow_x_scroll()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .children(tabs.into_iter().map(|tab| {
                        let terminal = tab.terminal;
                        let on = tree.contains(&terminal);
                        let title = state::title_of(tab);
                        ui::control(("tab", terminal as u64), Role::Tab, title.clone(), t)
                            .aria_selected(on)
                            .debug_selector(move || format!("tab-title-{terminal}"))
                            .tooltip(ui::tip_text(title.clone(), *t))
                            .flex()
                            .flex_shrink_1()
                            .min_w(px(64.))
                            .items_center()
                            .gap(px(7.))
                            .h(px(30.))
                            .max_w(px(220.))
                            .px(px(10.))
                            .rounded(px(9.))
                            .text_size(px(12.5))
                            .text_color(c(t.t1))
                            .when(on, |d| ui::current(d, t).flex_shrink_0().max_w(px(320.)))
                            .hover(|s| ui::paint(s, t.hover()))
                            .child(ui::mark(self.shown_kind(state::Entry::Live(tab)), t, 10.))
                            .child(div().min_w_0().truncate().child(title))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open(Page::Session(terminal), window, cx)
                            }))
                    })),
            )
            .when_some(space.filter(|w| state::machine_of(w.id) != 0), |d, w| {
                d.child(quiet(
                    &format!("on {}: open it there", state::machine_name(w)),
                    t,
                ))
            })
            .when(row.is_some_and(|r| r.agent), |d| {
                d.child(
                    ui::control("rename-agent", Role::Button, "Rename agent", t)
                        .track_focus(&self.rename_focus)
                        .debug_selector(|| "rename-agent".to_string())
                        .flex()
                        .items_center()
                        .h(px(30.))
                        .px(px(10.))
                        .rounded(px(9.))
                        .text_size(px(12.5))
                        .text_color(c(t.t1))
                        .hover(|s| ui::paint(s, t.hover()))
                        .child("Rename")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_agent_rename(shown, window, cx)
                        })),
                )
            })
            .child(
                ui::control(
                    "panel-toggle",
                    Role::Button,
                    match (open, waiting) {
                        (true, _) => "Hide the panel".to_string(),
                        (false, Some(1)) => "Show the panel, 1 other waiting".to_string(),
                        (false, Some(n)) => format!("Show the panel, {n} others waiting"),
                        (false, None) => "Show the panel".to_string(),
                    },
                    t,
                )
                .debug_selector(|| "panel-toggle".to_string())
                .aria_expanded(open)
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(30.))
                // Room for "99+": a count coming or going never moves the row.
                .min_w(px(PANEL_TOGGLE_W))
                .px(px(10.))
                .rounded(px(9.))
                .text_size(px(12.5))
                .text_color(c(t.t1))
                .when(open, |d| ui::current(d, t))
                .hover(|s| ui::paint(s, t.hover()))
                .child(ui::icon(Icon::Panel, 16., c(t.t1)))
                .child("Panel")
                .when_some(waiting, |d, n| {
                    d.child(
                        ui::badge(if n > 99 { "99+".into() } else { n.to_string() }, t)
                            .debug_selector(|| "panel-toggle-count".to_string()),
                    )
                })
                .on_click(cx.listener(|this, _, window, cx| this.toggle_panel(window, cx))),
            )
            .when(here.is_some(), |d| {
                d.child(
                    ui::control(
                        "changes",
                        Role::Button,
                        match totals {
                            Some((a, r)) => format!("Changes, {a} added, {r} removed"),
                            None => "Changes".to_string(),
                        },
                        t,
                    )
                    .aria_expanded(self.review.is_some())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(9.))
                    .text_size(px(12.5))
                    .text_color(c(t.t1))
                    .when(self.review.is_some(), |d| ui::current(d, t))
                    .hover(|s| ui::paint(s, t.hover()))
                    .child("Changes")
                    .when_some(totals, |d, (a, r)| {
                        d.child(div().text_color(c(t.done_text)).child(format!("+{a}")))
                            .child(div().text_color(c(t.fail_text)).child(format!("-{r}")))
                    })
                    .child(ui::kbd(&format!("{} D", self.prefix_name()), t))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_review(window, cx))),
                )
                .child(
                    ui::control("open-editor", Role::Button, "Open in editor", t)
                        .flex()
                        .items_center()
                        .h(px(30.))
                        .px(px(10.))
                        .rounded(px(9.))
                        .text_size(px(12.5))
                        .text_color(c(t.t1))
                        .hover(|s| ui::paint(s, t.hover()))
                        .child("Open in editor")
                        .on_click(cx.listener(move |this, _, _, _| {
                            if let Some(cwd) = this.here(shown) {
                                review::open_folder(cwd);
                            }
                        })),
                )
            })
    }

    /// The tab's panes, laid out as the daemon's tree has them.
    fn layout(&self, tree: &Pane, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        match tree {
            Pane::Leaf { terminal } => self.pane(*terminal, focused, cx),
            Pane::Split {
                dir,
                permille,
                first,
                second,
                ..
            } => {
                let share = crate::element::share(*permille);
                let across = *dir == SplitDir::V;
                div()
                    .size_full()
                    .flex()
                    .when(across, |d| d.flex_row())
                    .when(!across, |d| d.flex_col())
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .min_w_0()
                            .min_h_0()
                            .when(across, |d| d.w(relative(share)).h_full())
                            .when(!across, |d| d.h(relative(share)).w_full())
                            .child(self.layout(first, focused, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.layout(second, focused, cx)),
                    )
                    .into_any_element()
            }
        }
    }

    /// One pane: its header (state, agent, mode, tab number) over its terminal.
    fn pane(&self, terminal: TerminalStream, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some((index, term)) = self
            .term
            .iter()
            .chain(&self.others)
            .enumerate()
            .find(|(_, t)| t.terminal == terminal)
        else {
            return div().into_any_element();
        };
        // The terminal ground is dark in both themes, and so is what is drawn on it.
        let d = DARK;
        let is_focus = index == 0;
        let row = self.model.row(terminal);
        // Neutral, with its time, while its machine is not reached: as the card under it.
        let shown = row.map(|r| (self.shown_kind(state::Entry::Live(r)), self.shown_word(r)));
        let mode = row
            .filter(|r| r.program.as_deref() == Some("claude"))
            .and(term.screen.as_ref())
            .and_then(|s| qoop_runtime::menu::mode_of(&s.lines));
        let up = self.up.clone();
        let label = row.map_or_else(|| format!("tab {terminal}"), state::title_of);
        div()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(c(TERMINAL_BG))
            .border_1()
            .border_color(ca(if is_focus && !self.others.is_empty() {
                d.line
            } else {
                d.hair
            }))
            .child(
                div()
                    .flex_none()
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(12.))
                    .text_color(c(d.t2))
                    .when_some(shown, |h, (kind, word)| {
                        h.child(ui::mark(kind, &d, 10.))
                            .child(div().text_color(c(ui::word_ink(kind, &d))).child(word))
                    })
                    .when_some(row.and_then(|r| state::age_of(r, self.now)), |h, age| {
                        h.child(age)
                    })
                    .when_some(row.and_then(|r| r.program.clone()), |h, program| {
                        h.child(div().text_color(c(d.t1)).child(program))
                    })
                    .when_some(mode, |h, mode| {
                        h.child(
                            div()
                                .id(("mode", terminal as u64))
                                .role(Role::Status)
                                .aria_label(format!("Mode: {mode}"))
                                .px(px(7.))
                                .rounded_full()
                                .border_1()
                                .border_color(ca(d.line))
                                .text_size(px(11.))
                                .text_color(c(d.t1))
                                .child(mode),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(
                        self.close_said.as_ref().filter(|(t, _)| *t == terminal),
                        |h, (_, why)| {
                            h.child(
                                div()
                                    .id(("pane-close-said", terminal as u64))
                                    .role(Role::Status)
                                    .text_color(c(d.fail_text))
                                    .child(format!("Not closed: {why}")),
                            )
                        },
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .child(format!("tab {}", qoop_tui::mux::daemon_terminal(terminal))),
                    )
                    // A split tab: every pane closes by its own mark, which asks first when an
                    // agent in it is busy (`closepane.rs`). A tab of one pane has the tab's.
                    .when(!self.others.is_empty(), |h| {
                        h.child(
                            ui::control(
                                ("pane-close", terminal as u64),
                                Role::Button,
                                format!("Close pane, {label}"),
                                &d,
                            )
                            .debug_selector(move || format!("pane-close-{terminal}"))
                            .flex_none()
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| ui::paint(s, d.hover()))
                            .child(ui::icon(Icon::Close, 14., c(d.t2)))
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.close_pane(terminal, window, cx),
                            )),
                        )
                    }),
            )
            .child(
                div()
                    .id(("pane", terminal as u64))
                    .debug_selector(move || format!("pane-{terminal}"))
                    .role(Role::Terminal)
                    .aria_label(format!("Terminal, {label}"))
                    .key_context("Terminal")
                    .when(is_focus, |d| {
                        d.track_focus(&self.term_focus)
                            .on_key_down(cx.listener(Self::term_key))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event, window, cx| {
                            this.pane_down(terminal, event, window, cx)
                        }),
                    )
                    .on_mouse_move(cx.listener(Self::pane_drag))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::pane_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::pane_up))
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                        let (width, height) = (this.cells.width, this.cells.height);
                        let Some(term) = this.pane_mut(terminal) else {
                            return;
                        };
                        let rows = wheel_rows(event.delta, height, &mut term.wheel_left);
                        let (row, col) = cell_in(term.area.get(), width, height, event.position);
                        let (top, left) = term
                            .viewport
                            .get()
                            .map_or((0, 0), |v| (usize::from(v.row), usize::from(v.col)));
                        let cell = (row + top, col + left);
                        // Scrolled back, part of a row moves the page too.
                        if rows != 0 || term.scroll > 0 {
                            this.wheel(terminal, rows, cell, event.modifiers.shift);
                            cx.notify();
                        }
                    }))
                    .flex_1()
                    .min_h_0()
                    .p(px(8.))
                    .child(TerminalElement {
                        pane: index,
                        terminal: Some(terminal),
                        screen: term.shown(),
                        cells: self.cells.clone(),
                        focused: focused && is_focus,
                        stale: self.term_stale(terminal),
                        sent: term.sent.clone(),
                        viewport: term.viewport.clone(),
                        resize: Rc::new(move |t, cols, rows| {
                            let _ = up.send(Up::Resize(t, cols, rows));
                        }),
                        input: is_focus.then(|| (self.term_focus.clone(), cx.entity())),
                        selection: term.selection,
                        area: Some(term.area.clone()),
                        lift: self.cells.height * term.lift,
                        gauge: Some(self.gauge.clone()),
                    }),
            )
            .into_any_element()
    }

    /// The agent's open question cards over its task: each folded to a row, one opened in place
    /// (the oldest until another is clicked). A waiting agent with no card and no question of
    /// its own (`asking`) says so. `None` when there is nothing to say.
    fn questions(
        &self,
        terminal: TerminalStream,
        asking: bool,
        inbox: &qoop_tui::inbox::Inbox,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let row = self.model.row(terminal)?;
        let cards = self.cards_of(terminal, row.workspace);
        let frame = || {
            div()
                .id("tab-questions")
                .debug_selector(|| "tab-questions".to_string())
                .role(Role::Region)
                .aria_label("Questions")
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(6.))
        };
        if cards.is_empty() {
            // Its task waits on the person, unless they put the wait away (the row's status, the
            // daemon's word, no longer needs them then).
            let waits = !asking
                && row.status.as_deref().is_none_or(|s| s == "blocked")
                && row
                    .task
                    .as_ref()
                    .is_some_and(|k| k.stage == "waiting-human");
            return waits.then(|| {
                frame()
                    .p(px(14.))
                    .rounded(px(14.))
                    .bg(c(t.card))
                    .border_1()
                    .border_color(ca(t.needs_line))
                    .child(quiet(
                        "Waiting on you, no question card: its last message says what.",
                        t,
                    ))
                    .into_any_element()
            });
        }
        let open = self
            .card_open
            .as_ref()
            .filter(|id| cards.iter().any(|c| c.card == **id))
            .cloned()
            .unwrap_or_else(|| cards[0].card.clone());
        let body = frame()
            .child(section("Questions", Some(cards.len().to_string()), t))
            .children(cards.iter().enumerate().map(|(i, card)| {
                if card.card == open {
                    // Hand to qass only where the shared Inbox rules offer it for this card.
                    let hand = inbox.items.iter().any(|item| {
                        item.slot == state::Slot::Card(card.card.clone()) && item.hand_to_qass
                    });
                    return self.card_block(i, card, hand, t, cx);
                }
                let id = card.card.clone();
                ui::control(
                    ("card-row", i as u64),
                    Role::Button,
                    format!("{}: {}", card.card, card.body.asks),
                    t,
                )
                .debug_selector({
                    let id = id.clone();
                    move || format!("card-row-{id}")
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(28.))
                .px(px(8.))
                .rounded(px(8.))
                .text_size(px(12.5))
                .map(|d| ui::paint(d, t.rest()))
                .hover(|s| ui::paint(s, t.pressed()))
                .child(div().text_color(c(t.needs_text)).child(card.card.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(card.body.asks.clone()),
                )
                .child(div().text_color(c(t.t2)).child(state::short_span(
                    self.now.saturating_sub(card.opened_at).max(0),
                )))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.card_open = Some(id.clone());
                    cx.notify();
                }))
                .into_any_element()
            }));
        Some(body.into_any_element())
    }

    /// The task strip: the tab's open task, its plan steps with their times (or the vertical
    /// timeline), and the evidence as recorded.
    fn task_column(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self
            .term
            .as_ref()
            .and_then(|term| self.model.row(term.terminal));
        let needs = row.is_some_and(|r| Kind::of(r).needs_you());
        let body = div().flex().flex_col().gap(px(10.));
        let body = match &self.strip {
            // Not read yet: what the agent row already says, its task and how far it is.
            None => match row.and_then(|r| r.task.as_ref()) {
                Some(task) => body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .child(format!("Task #{}", task.id)),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "task-progress".to_string())
                                    .text_size(px(12.))
                                    .text_color(c(t.t2))
                                    .child(if task.steps_total > 0 {
                                        format!("{} of {} done", task.steps_done, task.steps_total)
                                    } else {
                                        task.stage.clone()
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(t.t1))
                            .child(task.goal.clone()),
                    )
                    .child(quiet("Reading the task.", t)),
                None => body.child(quiet("Reading the task.", t)),
            },
            Some(strip) => match strip.heading() {
                None => body.child(quiet("No task for this terminal.", t)),
                Some((title, progress)) => {
                    let goal = strip
                        .task
                        .as_ref()
                        .map(|k| k.goal.clone())
                        .unwrap_or_default();
                    let current = strip.current();
                    let evidence = strip.evidence();
                    body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .child(title),
                            )
                            .child(div().text_size(px(12.)).text_color(c(t.t2)).child(progress))
                            .child(div().flex_1())
                            .when(!strip.steps.is_empty(), |d| {
                                d.child(
                                    ui::link_button("timeline", "Timeline", t)
                                        .aria_toggled(ui::toggled(self.timeline))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.timeline = !this.timeline;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(div().text_size(px(13.)).text_color(c(t.t1)).child(goal))
                    .when(!strip.steps.is_empty(), |d| {
                        d.child(section(
                            "Plan",
                            Some(format!("{} of {}", strip.done(), strip.steps.len())),
                            t,
                        ))
                        .children(strip.steps.iter().enumerate().map(|(i, step)| {
                            let now = current == Some(i);
                            let time = match step.done_at {
                                Some(at) => state::clock(at, self.zone),
                                None if now => "now".to_string(),
                                None => String::new(),
                            };
                            step_row(
                                &step.text,
                                time,
                                step.done_at.is_some(),
                                now && needs,
                                self.timeline,
                                t,
                            )
                        }))
                    })
                    .when(!evidence.is_empty(), |d| {
                        d.child(section("Evidence", None, t))
                            .children(evidence.into_iter().map(|e| {
                                let time = state::clock(e.at, self.zone);
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .text_size(px(12.5))
                                    .child(
                                        div()
                                            .mt(px(5.))
                                            .size(px(7.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(c(if e.failed { t.fail } else { t.done })),
                                    )
                                    .child(div().flex_1().min_w_0().text_color(c(t.t1)).child(
                                        format!(
                                            "{}{}",
                                            if e.failed { "failed: " } else { "" },
                                            e.text
                                        ),
                                    ))
                                    .child(div().text_color(c(t.t3)).child(time))
                            }))
                    })
                }
            },
        };
        div()
            .id("task-strip")
            .debug_selector(|| "task-strip".to_string())
            .role(Role::Group)
            .aria_label("Task")
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section("Task", None, t))
            .child(body)
    }

    /// The panel: "Other agents waiting" over "This agent", each its own pane. Opened and
    /// closed only by the person; what is in it never changes its width.
    fn panel(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("panel")
            .debug_selector(|| "panel".to_string())
            .role(Role::Complementary)
            .aria_label("Panel")
            .track_focus(&self.panel_focus)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.others_pane(inbox, t, cx))
            .child(self.this_agent_pane(t, cx))
            .into_any_element()
    }

    /// "Other agents waiting": its head folds the pane; each other Inbox item a block that
    /// opens and closes, one open at a time. Held, its blocks stay put: one whose item left
    /// stays dimmed, not a link, and new ones are counted at its foot.
    fn others_pane(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let items = self.others_of(inbox);
        let drawn: Vec<(Slot, String)> = self.others_held.clone().unwrap_or_else(|| {
            items
                .iter()
                .map(|i| (i.slot.clone(), self.item_who(i)))
                .collect()
        });
        let fresh = items
            .iter()
            .filter(|i| !drawn.iter().any(|(s, _)| *s == i.slot))
            .count();
        // The block he opened, none if he closed it, else (and once his has left) the first.
        // Held, the first is the first drawn and his stays his even once it left: no block
        // opens or closes under the pointer.
        let held = self.others_held.is_some();
        let open = match &self.block_open {
            Some(None) => None,
            Some(Some(slot)) if held || items.iter().any(|i| &i.slot == slot) => Some(slot.clone()),
            _ if held => drawn.first().map(|(slot, _)| slot.clone()),
            _ => items.first().map(|i| i.slot.clone()),
        };
        let folded = self.others_folded;
        let head = ui::control(
            "others-head",
            Role::Button,
            format!("Other agents waiting, {}", items.len()),
            t,
        )
        .track_focus(&self.others_head)
        .debug_selector(|| "others-head".to_string())
        .aria_expanded(!folded)
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(36.))
        .px(px(12.))
        .text_size(px(13.))
        // The mock's tint: the other agents' questions apart from this agent's.
        .bg(ca(t.needs_bg))
        .hover(|s| ui::paint(s, t.hover()))
        .child(ui::mark(WAITS, t, 10.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(t.ink))
                .child("Other agents waiting"),
        )
        .when(!items.is_empty(), |d| {
            d.child(ui::badge(items.len().to_string(), t))
        })
        .child(div().flex_1())
        .child(chevron(!folded, t))
        .on_click(cx.listener(|this, _, _, cx| {
            this.others_folded = !this.others_folded;
            cx.notify();
        }));
        let body = ui::scroll(
            div()
                .id("others-body")
                .role(Role::List)
                .aria_label("Other agents waiting")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(10.))
                .pb(px(10.))
                .when(items.is_empty() && drawn.is_empty(), |d| {
                    d.child(
                        div()
                            .id("others-none")
                            .debug_selector(|| "others-none".to_string())
                            .role(Role::Status)
                            .px(px(4.))
                            .text_size(px(13.))
                            .text_color(c(t.t2))
                            .child("Nothing else needs you"),
                    )
                })
                .children(drawn.iter().map(|(slot, who)| {
                    match items.iter().find(|i| &i.slot == slot) {
                        Some(item) => self.other_block(item, open.as_ref() == Some(slot), t, cx),
                        None => {
                            let word = match slot {
                                Slot::Agent(t) => {
                                    let agents = self.model.agents();
                                    self.left_word(
                                        agents.iter().find(|e| e.terminal() == *t).copied(),
                                    )
                                }
                                Slot::Card(_) => "Answered".to_string(),
                            };
                            crate::column::left_row(
                                format!("block-{}", slot_key(slot)),
                                who.clone(),
                                word,
                                t,
                            )
                        }
                    }
                }))
                .when(fresh > 0, |d| {
                    d.child(
                        div()
                            .id("others-new")
                            .debug_selector(|| "others-new".to_string())
                            .role(Role::Status)
                            .px(px(4.))
                            .text_size(px(12.))
                            .text_color(c(t.t2))
                            .child(format!("{fresh} new, shown when you move away")),
                    )
                }),
        );
        div()
            .id("others-pane")
            .debug_selector(|| "others-pane".to_string())
            .role(Role::Region)
            .aria_label("Other agents waiting")
            .track_focus(&self.others_focus)
            .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.others_hovered != *hovered {
                    this.others_hovered = *hovered;
                    cx.notify();
                }
            }))
            .when(!folded, |d| d.flex_1())
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(c(t.panel))
            .border_1()
            .border_color(ca(t.needs_line))
            .child(head)
            .when(!folded, |d| d.child(body))
            .into_any_element()
    }

    /// One other agent's item: a head that opens and closes it (its agent, what it asks folded,
    /// how long it waited), and open, its whole card with an Undo line while a pick holds.
    fn other_block(
        &self,
        item: &Item,
        open: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (block, head) = self.block_handles(&item.slot, cx);
        let row = item.terminal.and_then(|t| self.model.row(t));
        let card = match &item.slot {
            Slot::Card(id) => self.asks.iter().find(|a| &a.card == id),
            Slot::Agent(_) => None,
        };
        let who = self.item_who(item);
        let question = self.item_question(item);
        let ago = item.since.map(|at| self.now.saturating_sub(at).max(0));
        let key = slot_key(&item.slot);
        let slot = item.slot.clone();
        let from_qass = item.kind.from_qass();
        div()
            .id(gpui::SharedString::from(format!("block-{key}")))
            .debug_selector({
                let key = key.clone();
                move || format!("block-{key}")
            })
            .role(Role::ListItem)
            .aria_label(who.clone())
            .track_focus(&block)
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(10.))
            .bg(c(t.card))
            .border_1()
            .border_color(ca(if open { t.needs_line } else { t.hair }))
            .child(
                ui::control(
                    gpui::SharedString::from(format!("block-head-{key}")),
                    Role::Button,
                    match ago {
                        Some(secs) => {
                            format!("{who} asks: {question}, {}", state::spoken_span(secs))
                        }
                        None => format!("{who} asks: {question}"),
                    },
                    t,
                )
                .track_focus(&head)
                .debug_selector({
                    let key = key.clone();
                    move || format!("block-head-{key}")
                })
                .aria_expanded(open)
                .flex()
                .items_start()
                .gap(px(8.))
                .min_h(px(28.))
                .px(px(4.))
                .rounded(px(8.))
                .text_size(px(13.))
                .hover(|s| ui::paint(s, t.hover()))
                .child(div().pt(px(3.)).child(chevron(open, t)))
                .child(div().pt(px(1.)).child(ui::avatar(
                    row.and_then(|r| r.program.as_deref()).or(Some("qass")),
                    WAITS,
                    16.,
                    false,
                    t,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().whitespace_normal().child(who))
                        .when(!open, |d| {
                            d.child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .text_color(c(t.t2))
                                    .child(question.clone()),
                            )
                        }),
                )
                .children(ago.map(|secs| {
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .child(state::short_span(secs))
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.block_open = Some((!open).then(|| slot.clone()));
                    cx.notify();
                })),
            )
            .when(open && from_qass, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .text_size(px(12.))
                        .text_color(c(t.needs_text))
                        .child(ui::icon(Icon::Eye, 12., c(t.needs_text)))
                        .child("From qass"),
                )
            })
            .when(open, |d| {
                d.child(div().px(px(4.)).child(self.card_answers(
                    item,
                    row,
                    card,
                    0,
                    crate::inbox::AnswersIn::Panel,
                    t,
                    cx,
                )))
            })
            .into_any_element()
    }

    /// "This agent": its head with `esc` and the close button, then its Task (not on qass's
    /// page, where there is none) and Agent.
    fn this_agent_pane(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = self
            .term
            .as_ref()
            .and_then(|term| self.model.row(term.terminal));
        let qass = row.is_some_and(|r| Some(r.terminal) == self.qass_terminal());
        div()
            .id("this-agent")
            .debug_selector(|| "this-agent".to_string())
            .role(Role::Region)
            .aria_label("This agent")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(c(t.panel))
            .border_1()
            .border_color(ca(t.hair))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(36.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .text_size(px(13.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.ink))
                            .child("This agent"),
                    )
                    .child(div().flex_1())
                    .child(ui::kbd("esc", t))
                    .child(
                        ui::control("panel-close", Role::Button, "Close the panel", t)
                            .debug_selector(|| "panel-close".to_string())
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(26.))
                            .rounded(px(7.))
                            .hover(|s| ui::paint(s, t.hover()))
                            .child(ui::icon(Icon::Close, 12., c(t.t1)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_panel(cx);
                                window.focus(&this.term_focus, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(ui::scroll(
                div()
                    .id("this-agent-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .px(px(12.))
                    .pb(px(12.))
                    .when(!qass, |d| d.child(self.task_column(t, cx)))
                    .children(row.map(|r| self.agent_section(r, t))),
            ))
            .into_any_element()
    }

    /// The agent's own facts: its state, its program, its computer and its tab.
    fn agent_section(&self, row: &qoop_runtime::control::AgentRow, t: &Theme) -> AnyElement {
        let computer = self
            .model
            .space(row.workspace)
            .map_or_else(|| "This Mac".to_string(), state::machine_name);
        let line = |name: &str, value: String| {
            div()
                .flex()
                .gap(px(10.))
                .text_size(px(12.5))
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .text_color(c(t.t2))
                        .child(name.to_string()),
                )
                .child(div().flex_1().min_w_0().whitespace_normal().child(value))
        };
        div()
            .id("agent-facts")
            .debug_selector(|| "agent-facts".to_string())
            .role(Role::Group)
            .aria_label("Agent")
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(section("Agent", None, t))
            .child(line("state", self.shown_word(row)))
            .when_some(row.program.clone(), |d, p| d.child(line("program", p)))
            .child(line("computer", computer))
            .child(line("tab", row.terminal.to_string()))
            .into_any_element()
    }

    /// d-review: the files the tab's checkout changed against its base, one open.
    fn review_panel(&self, review: &Review, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let ring = *t;

        let row = self.model.row(review.terminal);
        let agent = row
            .and_then(|r| r.program.clone())
            .unwrap_or_else(|| "the agent".into());
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.map_or_else(String::new, state::title_of)),
            )
            .child(ui::kbd("esc", t))
            .child(
                ui::control("review-close", Role::Button, "Close the review", t)
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .child(ui::icon(Icon::Close, 14., c(t.t2)))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_review(window, cx))),
            );
        let body = div().flex().flex_col().gap(px(8.));
        let body = match &review.read {
            None => body.child(quiet("Reading the changes.", t)),
            Some(Err(why)) => body.child(quiet(why, t)),
            Some(Ok(changes)) => {
                let (added, removed) = changes.totals();
                let steps = self
                    .strip
                    .as_ref()
                    .map(|s| s.steps.clone())
                    .unwrap_or_default();
                body.when(!steps.is_empty(), |d| {
                    let done = steps.iter().filter(|s| s.done_at.is_some()).count();
                    d.child(section(
                        "Timeline",
                        Some(format!("{done} of {}", steps.len())),
                        t,
                    ))
                    .children(steps.iter().map(|s| {
                        let time = s
                            .done_at
                            .map(|at| state::clock(at, self.zone))
                            .unwrap_or_default();
                        step_row(&s.text, time, s.done_at.is_some(), false, true, t)
                    }))
                })
                .child(section(
                    "Changes",
                    Some(format!(
                        "{}, +{added} -{removed}, against {}",
                        state::count(changes.files.len(), "file"),
                        changes.base
                    )),
                    t,
                ))
                .when(changes.files.is_empty(), |d| {
                    d.child(quiet(&format!("No changes against {}.", changes.base), t))
                })
                .children(changes.files.iter().enumerate().map(|(i, file)| {
                    let open = review.open == i;
                    let path = file.path.clone();
                    let opened = path.clone();
                    let diff = changes.diff_of(&file.path);
                    div()
                        .flex()
                        .flex_col()
                        // The file's button and its Open in editor side by side: a link
                        // inside a button is flattened away for a screen reader.
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    ui::control(
                                        ("file", i as u64),
                                        Role::Button,
                                        file.path.clone(),
                                        t,
                                    )
                                    .aria_expanded(open)
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .min_h(px(30.))
                                    .px(px(6.))
                                    .rounded(px(8.))
                                    .hover(|s| ui::paint(s, t.hover()))
                                    .child(ui::icon(Icon::Chevron, 13., c(t.t2)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(MONO_FONT)
                                            .text_size(px(12.))
                                            .child(file.path.clone()),
                                    )
                                    .when_some(review::counts(file), |d, n| {
                                        d.child(
                                            div().text_size(px(12.)).text_color(c(t.t2)).child(n),
                                        )
                                    })
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(r) = this.review.as_mut() {
                                                r.open = i;
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    ui::link_button(("file-editor", i as u64), "Open in editor", t)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_file(&opened, None);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .when(open, |d| {
                            d.child(self.file_body(file.status.as_str(), &path, diff, t, cx))
                        })
                }))
                .when(changes.cut, |d| {
                    d.child(quiet(
                        "The diff was cut short: the rest is in your editor.",
                        t,
                    ))
                })
            }
        };
        div()
            .id("review")
            .role(Role::Region)
            .aria_label("Changes")
            .focus_visible(move |s| ui::focus_ring(s, &ring))
            .track_focus(&self.review_focus)
            .on_key_down(cx.listener(Self::review_key))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(14.))
            .bg(c(t.card))
            .border_1()
            .border_color(ca(t.hair))
            .child(head)
            .child(ui::scroll(
                div()
                    .id("review-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            ))
            .when_some(review.said.clone(), |d, said| d.child(quiet(&said, t)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .text_color(c(t.t2))
                    .child(
                        div()
                            .flex_1()
                            .child(format!("{agent} does git when you ask it.")),
                    )
                    .child(
                        ui::pill("mark-read", "Mark read", t)
                            .h(px(28.))
                            .child("Mark read")
                            .child(ui::kbd("x", t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mark_read();
                                cx.notify();
                            })),
                    )
                    .child(
                        ui::pill("next-file", "Next file", t)
                            .h(px(28.))
                            .child("Next file")
                            .child(ui::kbd("n", t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(r) = this.review.as_mut() {
                                    r.next_file();
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    /// The open file: its diff rows with their line numbers, a click opening the editor at a
    /// row; ligatures off, so code reads as typed.
    fn file_body(
        &self,
        status: &str,
        path: &str,
        diff: Option<&review::FileDiff>,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = match diff {
            _ if status == "?" => Some("New, not in the diff yet: open it in your editor."),
            Some(d) if d.binary => Some("Binary, open in your editor."),
            None => Some("No rows to show: open it in your editor."),
            Some(_) => None,
        };
        if let Some(note) = note {
            return div()
                .px(px(28.))
                .py(px(4.))
                .child(quiet(note, t))
                .into_any_element();
        }
        let lines = diff.map_or(&[][..], |d| d.lines.as_slice());
        let more = lines.len().saturating_sub(DIFF_ROWS);
        div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(c(TERMINAL_BG))
            .font_family(MONO_FONT)
            .font_features(FontFeatures::disable_ligatures())
            .text_size(px(12.))
            .text_color(c(DARK.t1))
            .children(lines.iter().take(DIFF_ROWS).enumerate().map(|(k, l)| {
                let file = path.to_string();
                let line = l.line;
                // An added or removed row keeps its tint under the pointer, only stronger,
                // and every row keeps its ink.
                let tint = |alpha: u32| match l.mark {
                    Mark::Added => Some(ca((DARK.done << 8) | alpha)),
                    Mark::Removed => Some(ca((DARK.fail << 8) | alpha)),
                    _ => None,
                };
                let ground = tint(0x26);
                let hovered = tint(0x3d).unwrap_or(ca(DARK.fill));
                let sign = match l.mark {
                    Mark::Added => "+",
                    Mark::Removed => "-",
                    _ => " ",
                };
                div()
                    .id(("diff-row", k as u64))
                    .flex()
                    .px(px(6.))
                    .cursor_pointer()
                    .when_some(ground, |d, g| d.bg(g))
                    .hover(move |s| s.bg(hovered))
                    .when(l.mark == Mark::Hunk, |d| d.text_color(c(DARK.t3)))
                    .child(div().w(px(40.)).flex_none().text_color(c(DARK.t3)).child(
                        if l.mark == Mark::Hunk {
                            String::new()
                        } else {
                            line.to_string()
                        },
                    ))
                    .child(div().w(px(14.)).flex_none().child(sign))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .child(l.text.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_file(&file, Some(line));
                        cx.notify();
                    }))
            }))
            .when(more > 0, |d| {
                d.child(
                    div()
                        .px(px(6.))
                        .py(px(4.))
                        .text_color(c(DARK.t2))
                        .child(format!("{more} more rows in your editor.")),
                )
            })
            .into_any_element()
    }
}

/// A quiet line of text.
fn quiet(text: &str, t: &Theme) -> impl IntoElement {
    div()
        .text_size(px(12.5))
        .text_color(c(t.t2))
        .child(text.to_string())
}

/// What an item in the panel waits for: the person.
const WAITS: Kind = Kind::Status(qoop_domain::status::Status::Blocked);

/// A block's name for its element id and debug selector: `t3` for an agent, a card's id.
fn slot_key(slot: &Slot) -> String {
    match slot {
        Slot::Agent(terminal) => format!("t{terminal}"),
        Slot::Card(card) => card.clone(),
    }
}

/// A fold's chevron: pointing right folded, down open.
fn chevron(open: bool, t: &Theme) -> impl IntoElement {
    let chevron = ui::icon(Icon::Chevron, 12., c(t.t3));
    if open {
        chevron.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.25)))
    } else {
        chevron
    }
}

/// A section heading with its count on the right: "Plan  2 of 4".
fn section(title: &str, count: Option<String>, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .pt(px(4.))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(t.t2))
        .child(div().flex_1().child(title.to_string()))
        .when_some(count, |d, n| d.child(n))
}

/// A plan step: its done mark, its words (wrapping) and its time; "asks you" under the current
/// step of an agent that needs the owner. As a timeline row the time comes first.
fn step_row(
    text: &str,
    time: String,
    done: bool,
    asks: bool,
    timeline: bool,
    t: &Theme,
) -> impl IntoElement {
    let mark = div()
        .mt(px(3.))
        .size(px(11.))
        .flex_none()
        .rounded(px(if timeline { 6. } else { 3. }))
        .border_1()
        .border_color(c(if done { t.done } else { t.t3 }))
        .when(done, |d| d.bg(c(t.done)));
    let time = div()
        .flex_none()
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .text_color(c(t.t3))
        .child(time);
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .text_color(c(if done { t.t2 } else { t.t1 }))
                .child(text.to_string()),
        )
        .when(asks, |d| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(c(t.needs_text))
                    .child("asks you"),
            )
        });
    let row = div().flex().gap(px(8.)).text_size(px(12.5));
    if timeline {
        row.child(time.w(px(40.))).child(mark).child(words)
    } else {
        row.child(mark).child(words).child(time)
    }
}

/// The scrollback of a pane: a block of about three screens is asked for once and the view is
/// cut from it on every wheel step, so a step inside it paints in the next frame. The next
/// block is asked for while half a screen is still held past the view.
impl Term {
    fn height(&self) -> usize {
        usize::from(self.sent.get().1.max(1))
    }

    /// The number of the first row on screen while scrolled back.
    fn top(&self) -> u64 {
        let back = (self.scroll + self.height()) as u64;
        self.total.saturating_sub(back).max(self.floor)
    }

    /// Move the view `rows` up (positive) or down, and draw the part of a row in `wheel_left`;
    /// the `Scrollback` to send when the rows held run short. 0 is the live screen.
    pub(crate) fn wheel(&mut self, rows: i64) -> Option<ControlRequest> {
        let most = match self.total {
            0 => i64::MAX,
            total => {
                (total.saturating_sub(self.floor) as usize).saturating_sub(self.height()) as i64
            }
        };
        let want = self.scroll as i64 + rows;
        let scroll = want.clamp(0, most.max(0)) as usize;
        if scroll as i64 != want {
            // Past an end: what was left over of a row moves nothing.
            self.wheel_left = 0.;
        }
        let was = (self.scroll, self.lift);
        self.scroll = scroll;
        if scroll == 0 {
            if was.0 > 0 {
                self.live();
            }
            return None;
        }
        self.show();
        if (self.scroll, self.lift) != was {
            self.selection = None;
        }
        self.fetch()
    }

    /// An answer to a `Scrollback`: held when it answers the one out, else dropped, so a late
    /// answer for an older place never jumps the view back.
    pub(crate) fn came(
        &mut self,
        id: &str,
        from: u64,
        total: u64,
        lines: Vec<String>,
    ) -> Option<ControlRequest> {
        if !self.asked_is(id) {
            return None;
        }
        let (_, up) = self.asked.take()?;
        // Rows written since the last answer: the view keeps the rows it shows.
        if self.block.is_some() {
            self.scroll += total.saturating_sub(self.total) as usize;
        }
        self.total = total;
        // Answered from below the row asked for: the older rows are gone.
        if from > total.saturating_sub(up as u64) {
            self.floor = from;
        }
        let most = (total.saturating_sub(self.floor) as usize).saturating_sub(self.height());
        let anchored = self.scroll;
        self.scroll = self.scroll.min(most.max(1));
        if self.scroll != anchored {
            // Rows trimmed under the view moved it: a selection would name other text.
            self.selection = None;
        }
        // `up` was counted from the total the last answer had, so with output coming in the
        // block can land off the view. Rows are numbered for good, so the held block stays
        // right then, and the next ask is counted from the total just learnt.
        if self.block.is_none() || self.holds(from, lines.len()) {
            self.block = Some((from, lines));
        }
        self.show();
        self.fetch()
    }

    /// The rows one ask brings, about three screens, and how many of them lie on each side of
    /// the view.
    fn span(&self) -> (usize, usize) {
        let height = self.height();
        let rows = (3 * height).min(MAX_SCROLLBACK_ROWS);
        (rows, rows.saturating_sub(height) / 2)
    }

    /// A block of `len` rows from row `from` holds the view: all of it, or as much as one ask
    /// can bring, or every row up to the newest.
    fn holds(&self, from: u64, len: usize) -> bool {
        let (top, end) = (self.top(), from + len as u64);
        let seen = self.height().min(self.span().0) as u64;
        top >= from && (top + seen <= end || end >= self.total)
    }

    pub(crate) fn asked_is(&self, id: &str) -> bool {
        self.asked.as_ref().is_some_and(|(asked, _)| asked == id)
    }

    /// Back to the live screen: the rows held go, and an answer still out is dropped.
    pub(crate) fn live(&mut self) {
        self.scroll = 0;
        self.back = None;
        self.lift = 0.;
        self.wheel_left = 0.;
        self.block = None;
        self.asked = None;
        self.selection = None;
    }

    /// The view cut from the block, when the block holds all of it (or all there is).
    fn show(&mut self) {
        let Some((from, lines)) = &self.block else {
            return;
        };
        if !self.holds(*from, lines.len()) {
            return;
        }
        let (top, height) = (self.top(), self.height());
        // Part of a row moved: the row above comes in too, and the page is drawn up by the rest.
        let early = usize::from(top > *from && self.wheel_left > 0.);
        let start = ((top - from) as usize - early).min(lines.len());
        let rows = lines[start..(start + height + early).min(lines.len())].to_vec();
        let (cols, screen) = self.sent.get();
        self.back = Some(Rc::new(page_of(rows, cols, screen + early as u16)));
        self.lift = if early == 1 { 1. - self.wheel_left } else { 0. };
    }

    /// A `Scrollback` for three screens around the view, when none is out and the view is
    /// within half of what the block holds past it (half a screen), or outside it, so an
    /// answer never asks again by itself, a tall pane's neither.
    fn fetch(&mut self) -> Option<ControlRequest> {
        if self.asked.is_some() {
            return None;
        }
        let height = self.height();
        let (rows, spare) = self.span();
        if let Some((from, lines)) = &self.block {
            let top = self.top();
            let margin = (spare / 2) as u64;
            let seen = height.min(rows) as u64;
            let end = from + lines.len() as u64;
            let above = *from > self.floor && top < from + margin;
            let below = end < self.total && top + seen + margin > end;
            if !above && !below {
                return None;
            }
        }
        let up = self.scroll + height + spare;
        let id = link::fresh_id("back");
        self.asked = Some((id.clone(), up));
        Some(ControlRequest::Scrollback {
            id,
            terminal: self.terminal,
            up,
            rows,
        })
    }
}

/// The cell of a pane drawn at `area` under `at`, as (row, column).
fn cell_in(
    area: gpui::Bounds<Pixels>,
    width: Pixels,
    height: Pixels,
    at: Point<Pixels>,
) -> (usize, usize) {
    let col = ((at.x - area.origin.x) / width).floor().max(0.);
    let row = ((at.y - area.origin.y) / height).floor().max(0.);
    (row as usize, col as usize)
}

/// One SGR mouse report (`CSI < b ; col ; row M`), one based, as the TUI sends it: the form
/// every program that asks for the mouse reads.
fn mouse_report(button: u16, (row, col): (usize, usize), press: bool) -> Vec<u8> {
    let end = if press { 'M' } else { 'm' };
    format!("\x1b[<{button};{};{}{end}", col + 1, row + 1).into_bytes()
}

/// What a wheel of `rows` (positive up) types into a program that scrolls itself: wheel
/// reports (64 up, 65 down; one per notch) where it asked for the mouse, else the arrow keys
/// on the alternate screen (one per row, spelled as its cursor mode wants). `None` leaves the
/// wheel to the pane's own scrollback.
fn wheel_bytes(modes: &ModesWire, rows: i64, cell: (usize, usize)) -> Option<Vec<u8>> {
    if rows == 0 {
        return None;
    }
    let up = rows > 0;
    if modes.mouse_reporting {
        let notches = (rows.unsigned_abs() as f32 / WHEEL_ROWS).ceil() as usize;
        return Some(mouse_report(if up { 64 } else { 65 }, cell, true).repeat(notches));
    }
    if !modes.alt_screen {
        return None;
    }
    let key: &[u8] = match (modes.application_cursor, up) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1bOB",
        (false, true) => b"\x1b[A",
        (false, false) => b"\x1b[B",
    };
    Some(key.repeat(rows.unsigned_abs() as usize))
}

/// Whole rows to scroll for one wheel event: a notch (`Lines`) is `WHEEL_ROWS` rows, a
/// trackpad's pixels are counted by the row height. What does not make a whole row yet is
/// kept in `left` (0 up to 1: a move down borrows a row) for the next event, so a slow swipe
/// still scrolls.
fn wheel_rows(delta: ScrollDelta, row: Pixels, left: &mut f32) -> i64 {
    let rows = match delta {
        ScrollDelta::Lines(lines) => lines.y * WHEEL_ROWS,
        ScrollDelta::Pixels(pixels) => pixels.y / row,
    };
    let total = *left + rows;
    let whole = total.floor();
    *left = total - whole;
    whole as i64
}

/// A page of scrollback rows as a screen: no styles, no cursor.
pub(crate) fn page_of(lines: Vec<String>, cols: u16, rows: u16) -> SnapshotWire {
    let modes = ModesWire {
        cursor_visible: false,
        ..ModesWire::default()
    };
    SnapshotWire {
        cols: usize::from(cols),
        rows: usize::from(rows),
        cursor: (0, 0),
        lines,
        styles: Vec::new(),
        links: Vec::new(),
        modes,
        title: String::new(),
        behind: 0,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px};

    use super::*;

    /// The wheel over a program that scrolls itself: reports at the cell where it asked for
    /// the mouse (Claude Code's full screen, codex, opencode), arrows on the alternate screen
    /// without it (less), in the cursor mode's spelling; a plain screen keeps the scrollback.
    #[test]
    fn the_wheel_goes_to_a_program_that_scrolls_itself() {
        let modes = |alt: bool, mouse: bool, app: bool| ModesWire {
            alt_screen: alt,
            mouse_reporting: mouse,
            application_cursor: app,
            ..ModesWire::default()
        };
        assert_eq!(
            wheel_bytes(&modes(true, true, false), 3, (4, 9)),
            Some(b"\x1b[<64;10;5M".to_vec())
        );
        assert_eq!(
            wheel_bytes(&modes(true, true, false), -6, (0, 0)),
            Some(b"\x1b[<65;1;1M\x1b[<65;1;1M".to_vec())
        );
        assert_eq!(
            wheel_bytes(&modes(true, false, true), -3, (0, 0)),
            Some(b"\x1bOB\x1bOB\x1bOB".to_vec())
        );
        assert_eq!(
            wheel_bytes(&modes(true, false, false), 1, (0, 0)),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(wheel_bytes(&modes(false, false, false), 3, (0, 0)), None);
        assert_eq!(wheel_bytes(&modes(true, true, false), 0, (0, 0)), None);
    }

    /// A notch of a mouse wheel scrolls three rows; a slow trackpad swipe scrolls once its
    /// pixels make a whole row, and both directions keep what is left over.
    #[test]
    fn every_wheel_event_counts() {
        let mut left = 0.;
        assert_eq!(
            wheel_rows(ScrollDelta::Lines(point(0., 1.)), px(16.), &mut left),
            3
        );
        assert_eq!(
            wheel_rows(ScrollDelta::Lines(point(0., -1.)), px(16.), &mut left),
            -3
        );
        let slow = ScrollDelta::Pixels(point(px(0.), px(6.)));
        let rows: Vec<i64> = (0..6)
            .map(|_| wheel_rows(slow, px(16.), &mut left))
            .collect();
        assert_eq!(rows, [0, 0, 1, 0, 0, 1], "6 px at a time of 16 px rows");
        assert_eq!(rows.iter().sum::<i64>(), 2, "36 px is two rows and a bit");
    }

    /// Rows `from..to` of a history, each named by its number.
    fn rows(from: u64, to: u64) -> Vec<String> {
        (from..to).map(|n| format!("r{n}")).collect()
    }

    /// A pane of 10 rows over a history of `total` rows, scrolled back 3 with its block in.
    fn scrolled(total: u64) -> Term {
        let mut term = Term::new(1);
        term.sent.set((80, 10));
        let (id, up, asked) = ask(term.wheel(3));
        assert_eq!((up, asked), (23, 30), "three screens, one above the view");
        let from = total - up as u64;
        assert_eq!(term.came(&id, from, total, rows(from, total)), None);
        term
    }

    fn ask(request: Option<ControlRequest>) -> (String, usize, usize) {
        match request {
            Some(ControlRequest::Scrollback { id, up, rows, .. }) => (id, up, rows),
            other => panic!("not a Scrollback: {other:?}"),
        }
    }

    fn first(term: &Term) -> &str {
        &term.back.as_ref().expect("a page of scrollback").lines[0]
    }

    /// Steps inside the block are cut from it with no round trip; half a screen from its edge
    /// the next block is asked for, once, whatever the wheel does meanwhile.
    #[test]
    fn wheel_steps_inside_the_block_ask_nothing() {
        let mut term = scrolled(1000);
        assert_eq!(first(&term), "r987");
        for top in (982..987).rev() {
            assert_eq!(term.wheel(1), None, "row {top} is held");
            assert_eq!(first(&term), format!("r{top}"));
        }
        let (id, up, _) = ask(term.wheel(1));
        assert_eq!(up, 29);
        assert_eq!(first(&term), "r981", "still cut from the held rows");
        assert_eq!(term.wheel(3), None, "one ask out at a time");
        assert_eq!(term.came(&id, 971, 1000, rows(971, 1000)), None);
        assert_eq!(first(&term), "r978");
    }

    /// An answer that is not to the ask out (an older one, or one out when the view went back
    /// to the live screen) is dropped and never moves the view.
    #[test]
    fn a_stale_answer_is_dropped() {
        let mut term = scrolled(1000);
        for _ in 0..6 {
            term.wheel(1);
        }
        let (id, _) = term.asked.clone().expect("an ask out");
        assert_eq!(term.came("older", 500, 1000, rows(500, 530)), None);
        assert_eq!(first(&term), "r981");
        assert_eq!(term.wheel(-9), None);
        assert_eq!(term.scroll, 0, "back to the live screen");
        assert_eq!(term.came(&id, 971, 1000, rows(971, 1000)), None);
        assert!(term.back.is_none(), "the live screen stays");
        assert_eq!(term.scroll, 0);
    }

    /// Output that keeps coming while scrolled back does not move the rows on screen.
    #[test]
    fn new_output_keeps_the_view_still() {
        let mut term = scrolled(1000);
        for _ in 0..6 {
            term.wheel(1);
        }
        let (id, up) = term.asked.clone().expect("an ask out");
        assert_eq!(up, 29);
        // 4 rows were written before the daemon read: its block starts 4 rows later.
        assert_eq!(term.came(&id, 975, 1004, rows(975, 1004)), None);
        assert_eq!(term.scroll, 13);
        assert_eq!(first(&term), "r981");
    }

    /// Much output between two answers lands the new block off the view (`up` was counted from
    /// the older total): the held block stays, the view with it, and the ask goes again from
    /// the new total.
    #[test]
    fn a_block_that_misses_the_view_is_not_kept() {
        let mut term = scrolled(1000);
        for _ in 0..6 {
            term.wheel(1);
        }
        let (id, _) = term.asked.clone().expect("an ask out");
        let (_, up, _) = ask(term.came(&id, 1471, 1500, rows(1471, 1500)));
        assert_eq!(
            term.block.as_ref().map(|b| b.0),
            Some(977),
            "the held block stays"
        );
        assert_eq!((term.scroll, first(&term)), (509, "r981"));
        assert_eq!(up, 529, "asked from the total just learnt");
    }

    /// A pane taller than a third of what one ask brings: the answer holds the view and does
    /// not ask again by itself. Past one ask's rows the page shows what one ask brings, and
    /// only a step out of it asks.
    #[test]
    fn a_tall_pane_does_not_ask_again_and_again() {
        for (height, up, step_held) in [(300u16, 403usize, true), (600, 603, false)] {
            let mut term = Term::new(1);
            term.sent.set((80, height));
            let (id, asked_up, asked) = ask(term.wheel(3));
            assert_eq!((asked_up, asked), (up, MAX_SCROLLBACK_ROWS));
            let from = 10_000 - up as u64;
            let block = rows(from, (from + asked as u64).min(10_000));
            assert_eq!(term.came(&id, from, 10_000, block), None, "{height} rows");
            assert_eq!(first(&term), format!("r{}", 10_000 - 3 - u64::from(height)));
            assert_eq!(term.wheel(1).is_none(), step_held, "{height} rows");
        }
    }

    /// Part of a row moves the page by pixels: the row above comes in, the page is drawn up by
    /// the rest of a row, and a selection made on the old place goes.
    #[test]
    fn part_of_a_row_lifts_the_page() {
        let mut term = scrolled(1000);
        term.selection = Some(((1, 0), (2, 4)));
        term.wheel_left = 0.25;
        assert_eq!(term.wheel(0), None);
        assert_eq!(first(&term), "r986");
        assert_eq!(
            term.back.as_ref().map(|b| (b.rows, b.lines.len())),
            Some((11, 11))
        );
        assert_eq!(term.lift, 0.75);
        assert_eq!(term.selection, None);
        // Down past a row boundary: a whole row back and the leftover still drawn.
        let mut left = term.wheel_left;
        let rows = wheel_rows(
            ScrollDelta::Pixels(point(px(0.), px(-8.))),
            px(16.),
            &mut left,
        );
        term.wheel_left = left;
        assert_eq!((rows, left), (-1, 0.75));
        term.wheel(rows);
        assert_eq!((term.scroll, first(&term), term.lift), (2, "r987", 0.25));
        // Back on the live screen nothing is lifted.
        term.wheel(-2);
        assert_eq!((term.scroll, term.lift), (0, 0.));
        assert!(term.back.is_none());
    }

    /// Once the daemon answers from its oldest kept row, the wheel stops there.
    #[test]
    fn the_oldest_kept_row_is_the_top() {
        let mut term = Term::new(1);
        term.sent.set((80, 10));
        let (id, up, _) = ask(term.wheel(30));
        assert_eq!(up, 50);
        // A history of 30 rows that kept only its last 25.
        assert_eq!(term.came(&id, 5, 30, rows(5, 30)), None);
        assert_eq!((term.floor, term.scroll), (5, 15));
        assert_eq!(first(&term), "r5");
        assert_eq!(term.wheel(1), None, "nothing older to ask for");
        assert_eq!(term.scroll, 15);
        assert_eq!(term.wheel(-2), None);
        assert_eq!(first(&term), "r7");
    }
}
