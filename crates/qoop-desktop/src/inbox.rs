//! The Inbox page, as mail: on the left, everything that needs the owner as one list, one row
//! per open loop, oldest first, from the shared rules (`qoop_tui::inbox`), then the quiet
//! sections (With qass, Finished, Answered today); on the right, the picked
//! item's card whole. Digits answer the card in the reader, `u` undoes, a pick waits its 3 s in
//! the hold bar at the foot of the page. The list holds still under the pointer or the keys.
//!
//! The page is a page like any other: the session open before it keeps its terminal alive
//! behind it, and `ctrl-a i` or Escape goes back to it.

use std::collections::HashMap;

use gpui::{AnyElement, Context, FontWeight, Role, Window, div, prelude::*, px};
use qoop_domain::status::Status;
use qoop_runtime::control::{
    AgentRow, AskInfo, ControlRequest, ControlResponse, TerminalStream, WorkspaceRow,
};
use qoop_tui::inbox::{Context as Around, Inbox, Item, ItemKind};

use crate::app::{Desk, Page};
use crate::link::{self, Up};
use crate::question::Said;
use crate::state::{self, Kind, Pick, Slot};
use crate::theme::{MONO_FONT, Theme, c, ca};
use crate::ui::{self, Icon};

/// The most lines of Finished and Answered today drawn.
const QUIET_MOST: usize = 20;

/// How many seconds an answered agent is kept out of the list while it has not moved: past
/// them, what it still asks is listed again rather than hidden for good.
pub(crate) const SETTLE: i64 = 15;

/// One answer the list keeps out: the slot answered, its agent, and (once sent) when it went.
pub(crate) struct Answered {
    slot: Slot,
    terminal: Option<u32>,
    sent_at: Option<i64>,
}

impl Answered {
    #[cfg(test)]
    pub(crate) fn new(slot: Slot, terminal: Option<u32>, sent_at: Option<i64>) -> Self {
        Answered {
            slot,
            terminal,
            sent_at,
        }
    }

    /// Whether `item` is what was answered: that slot, or the agent's own row once the card
    /// answered closed (`open` is every slot listed). Never another card of the same agent. A
    /// sent answer hides only what was waiting before it went: an item that began at that
    /// second or later is a new question and is listed.
    ///
    /// ponytail: a remote machine's row is stamped by its own clock, so one running ahead of
    /// this Mac lists its still-blocked row again a moment early. Upgrade path: the daemon
    /// stamps what each answer closed.
    pub(crate) fn hides(&self, item: &Item, open: &[Slot]) -> bool {
        let older = self
            .sent_at
            .is_none_or(|at| item.since.is_none_or(|since| since < at));
        let own_row = matches!(self.slot, Slot::Card(_))
            && !open.contains(&self.slot)
            && self.terminal.is_some_and(|t| item.slot == Slot::Agent(t));
        older && (item.slot == self.slot || own_row)
    }
}

/// The ready answers an agent that ended its turn gets, before words of one's own: what a
/// person most often types back to "shall I go on?".
const REPLIES: [&str; 2] = ["Yes, go ahead", "Continue"];

/// The chips over the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    FromQass,
    Failed,
}

impl Filter {
    fn holds(self, item: &Item) -> bool {
        match self {
            Filter::All => true,
            Filter::FromQass => item.kind.from_qass(),
            Filter::Failed => item.kind == ItemKind::Failed,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::FromQass => "From qass",
            Filter::Failed => "Failed",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Filter::All => "chip-all",
            Filter::FromQass => "chip-qass",
            Filter::Failed => "chip-failed",
        }
    }
}

/// What the Inbox list draws: its items (the chip's); the agents that wait on nothing are in the
/// column, not here (the owner, 2026-12-01). Worked out
/// from the live lists, or kept whole while the list is held (as the column's rows are).
/// ponytail: what is drawn while held can be up to one hover old; a dimmed row does nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListDrawn {
    pub items: Vec<Slot>,
    /// Each row's agent as drawn ("space title"): a row that left keeps it, dimmed.
    pub names: HashMap<Slot, String>,
}

impl ListDrawn {
    /// Every agent the list draws.
    fn terminals(&self) -> Vec<u32> {
        self.items
            .iter()
            .filter_map(|s| match s {
                Slot::Agent(t) => Some(*t),
                Slot::Card(_) => None,
            })
            .collect()
    }
}

impl Desk {
    /// What the list draws now from the live lists.
    pub(crate) fn live_list(&self, list: &Inbox) -> ListDrawn {
        let items = self.shown(list);
        let names = items
            .iter()
            .map(|i| (i.slot.clone(), self.item_who(i)))
            .collect();
        ListDrawn {
            items: items.iter().map(|i| i.slot.clone()).collect(),
            names,
        }
    }

    /// Whose an item is, as a row names it: its agent's space and title, or qass.
    pub(crate) fn item_who(&self, item: &Item) -> String {
        item.terminal.map_or_else(
            || "qass".to_string(),
            |t| {
                self.model
                    .row(t)
                    .map_or_else(|| format!("tab {t}"), |r| self.who_text(r))
            },
        )
    }

    /// A held item row that left: its agent as the list drew it, and the word it says now (the
    /// agent's state, "Closed" once it is gone; a card about no agent, "Answered").
    pub(crate) fn left_item(&self, drawn: &ListDrawn, slot: &Slot) -> (String, String) {
        let name = drawn
            .names
            .get(slot)
            .cloned()
            .unwrap_or_else(|| slot_name(slot));
        let word = match slot {
            Slot::Agent(t) => {
                let agents = self.model.agents();
                self.left_word(agents.iter().find(|e| e.terminal() == *t).copied())
            }
            Slot::Card(_) => "Answered".to_string(),
        };
        (name, word)
    }

    /// What the list draws: its held rows while held, else the live ones.
    pub(crate) fn drawn_list(&self, list: &Inbox) -> ListDrawn {
        self.inbox_held
            .clone()
            .unwrap_or_else(|| self.live_list(list))
    }

    /// Before each frame on the Inbox: hold the list while the pointer is on it or the keys
    /// drive inside it (as the column holds), let it go otherwise.
    pub(crate) fn update_inbox_hold(&mut self, list: &Inbox, window: &Window, cx: &gpui::App) {
        if self.page != Page::Inbox {
            // Left with the pointer on the list (a click on a row that opens an agent): its
            // hover ends with the page, which says nothing when it is drawn again.
            self.inbox_hovered = false;
            self.inbox_held = None;
            return;
        }
        let keys =
            window.last_input_was_keyboard() && self.inbox_list_focus.contains_focused(window, cx);
        if !self.listed || !(self.inbox_hovered || keys) {
            self.inbox_held = None;
            return;
        }
        if self.inbox_held.is_none() {
            self.inbox_held = Some(self.live_list(list));
        }
    }

    /// Before each frame: when the item the reader showed has left (answered here after its
    /// hold, or elsewhere), the next one by the order the list drew (the first later row still
    /// waiting, else the one before) takes the reader and the keys; none left, the list takes
    /// the keys. The keys move only when they were on the card that left, in the list (a row
    /// clicked), or fell to the window.
    pub(crate) fn follow_reader(
        &mut self,
        list: &Inbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Inbox {
            self.reader_shown = None;
            self.reader_order.clear();
            return;
        }
        let items = self.shown(list);
        // An Undo gave a card back: the ring and the keys return to it.
        if let Some(back) = self.keys_back.take()
            && let Some(at) = items.iter().position(|i| i.slot == back)
        {
            self.set_cursor(back.clone(), at);
            let to = self.card_handle(&back, cx);
            if self.inbox_list_focus.contains_focused(window, cx)
                || self.focus.is_focused(window)
                || self
                    .card_focus
                    .borrow()
                    .values()
                    .any(|h| h.contains_focused(window, cx))
            {
                window.focus(&to, cx);
            }
        }
        // The pick's place in the live list, kept in step as items above it leave.
        if let Some(at) = self
            .inbox_cursor
            .as_ref()
            .and_then(|s| items.iter().position(|i| &i.slot == s))
        {
            self.cursor_at = at;
        }
        if let Some(was) = self.reader_shown.clone()
            && !items.iter().any(|i| i.slot == was)
        {
            let order = &self.reader_order;
            let next = order.iter().position(|s| *s == was).and_then(|p| {
                order[p + 1..]
                    .iter()
                    .chain(order[..p].iter().rev())
                    .find_map(|s| {
                        items
                            .iter()
                            .position(|i| &i.slot == s)
                            .map(|at| (s.clone(), at))
                    })
            });
            match next {
                Some((slot, at)) => self.set_cursor(slot, at),
                None => self.inbox_cursor = None,
            }
            let on_it = self
                .card_focus
                .borrow()
                .get(&was)
                .is_some_and(|h| h.contains_focused(window, cx))
                || self.inbox_list_focus.contains_focused(window, cx);
            if on_it || self.focus.is_focused(window) {
                let to = match self.cursor_slot(&items) {
                    Some(slot) => self.card_handle(&slot, cx),
                    None => self.inbox_list_focus.clone(),
                };
                window.focus(&to, cx);
            }
        }
        self.reader_shown = self.cursor_slot(&items);
        self.reader_order = self.drawn_list(list).items;
    }

    /// A card's focus handle, made before it is drawn: the keys can go to a card the reader
    /// is about to show.
    fn card_handle(&self, slot: &Slot, cx: &mut Context<Self>) -> gpui::FocusHandle {
        self.card_focus
            .borrow_mut()
            .entry(slot.clone())
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Up and Down on the list: the pick moves to the drawn row above or below, over the rows
    /// that left (dimmed while held); the reader follows. The keys stay on the list.
    fn move_pick(&mut self, down: bool, cx: &mut Context<Self>) {
        let list = self.inbox();
        let items = self.shown(&list);
        let drawn = self.drawn_list(&list).items;
        let live = |slot: &Slot| items.iter().position(|i| &i.slot == slot);
        let here = self
            .cursor_slot(&items)
            .and_then(|s| drawn.iter().position(|d| *d == s));
        let order: Vec<usize> = if down {
            (here.map_or(0, |h| h + 1)..drawn.len()).collect()
        } else {
            (0..here.unwrap_or(0)).rev().collect()
        };
        if let Some((slot, at)) = order
            .into_iter()
            .find_map(|n| live(&drawn[n]).map(|at| (drawn[n].clone(), at)))
        {
            self.set_cursor(slot, at);
            cx.notify();
        }
    }

    /// Everything the Inbox lists now: one list, one count, from the rows and every card read,
    /// less what the person has answered and the agent has not yet moved on from: the answered
    /// item leaves at once, on every page, so the list, the counts and "other agents waiting"
    /// agree.
    pub(crate) fn inbox(&self) -> Inbox {
        let mut list = self.inbox_all();
        let answered = self.answered();
        if !answered.is_empty() {
            let open: Vec<Slot> = list.items.iter().map(|i| i.slot.clone()).collect();
            list.items
                .retain(|item| !answered.iter().any(|a| a.hides(item, &open)));
            list.count = list.items.len();
        }
        list
    }

    /// The Inbox with the answered items still in it: what the Answer panel under an agent's
    /// terminal reads, as its question stays there with its hold line and Undo.
    pub(crate) fn inbox_all(&self) -> Inbox {
        Inbox::build(
            &self.model.rows,
            &self.cards(),
            &self.model.hand,
            &self.inbox_around(),
            &self.own_answers,
        )
    }

    /// The agent a pick is for: the menu's own, or the one a card is about.
    pub(crate) fn agent_of(&self, slot: &Slot) -> Option<u32> {
        let id = match slot {
            Slot::Agent(t) => return Some(*t),
            Slot::Card(id) => id,
        };
        let cards = self.cards();
        let card = cards.iter().find(|c| &c.card == id)?;
        let rows: Vec<&AgentRow> = self.model.rows.iter().collect();
        qoop_tui::inbox::card_row(card, &rows, &self.model.hand)
            .map(|r| r.terminal)
            .or(card.terminal.filter(|t| *t != 0))
    }

    /// What the person answered and the list keeps out: a pick on hold or on its way, and an
    /// answer that went while its agent has not moved since (`settling`).
    fn answered(&self) -> Vec<Answered> {
        let sending = self.said.values().filter_map(|s| match s {
            Said::Sending { hold, .. } => Some(&hold.slot),
            _ => None,
        });
        let pending = self
            .holds
            .held
            .iter()
            .map(|h| &h.slot)
            .chain(sending)
            .map(|slot| Answered {
                slot: slot.clone(),
                terminal: self.agent_of(slot),
                sent_at: None,
            });
        let sent = self.settling.iter().map(|(t, (at, slot))| Answered {
            slot: slot.clone(),
            terminal: Some(*t),
            sent_at: Some(*at),
        });
        pending.chain(sent).collect()
    }

    /// What the Inbox needs around the rows: when the day began, the machines not reached (by
    /// their link, or by not answering for a while), the machines whose qoop sends no menu.
    fn inbox_around(&self) -> Around {
        let mut around = qoop_tui::inbox_pane::context(
            &self.model.spaces,
            self.day_start,
            qoop_tui::mux::machines_without_menus(),
        );
        for (m, _, _) in state::machines(&self.model.spaces) {
            if m != 0 && state::unreached(self.machine_state(m)) {
                around.lost.insert(m);
            }
        }
        around
    }

    /// The slot of the card with the ring.
    pub(crate) fn cursor_slot(&self, items: &[&Item]) -> Option<Slot> {
        self.cursor_in(items).map(|at| items[at].slot.clone())
    }

    /// The items the chip shows.
    fn shown<'a>(&self, list: &'a Inbox) -> Vec<&'a Item> {
        list.items
            .iter()
            .filter(|i| self.inbox_filter.holds(i))
            .collect()
    }

    /// The ring follows the keyboard: when focus is on a card or inside one (Tab into its
    /// options), that card has the ring, so a digit answers the card the person is on.
    pub(crate) fn follow_card_focus(&mut self, list: &Inbox, window: &Window, cx: &gpui::App) {
        if self.page != Page::Inbox {
            return;
        }
        let items = self.shown(list);
        // An Undo gave a card back: the ring is on it before the focus (still on the card the
        // keys moved to) is read; `follow_reader` then moves the focus.
        if let Some(back) = self.keys_back.clone()
            && let Some(at) = items.iter().position(|i| i.slot == back)
        {
            self.set_cursor(back, at);
            return;
        }
        let on = self
            .card_focus
            .borrow()
            .iter()
            .find(|(_, handle)| handle.contains_focused(window, cx))
            .map(|(slot, _)| slot.clone());
        let Some(slot) = on.filter(|slot| self.inbox_cursor.as_ref() != Some(slot)) else {
            return;
        };
        let at = items.iter().position(|i| i.slot == slot);
        if let Some(at) = at {
            self.set_cursor(slot, at);
        }
    }

    /// The card the keys answer: on the Inbox the one with the ring; none on any other page.
    pub(crate) fn keyed_item(&self, list: &Inbox) -> Option<Item> {
        if self.page != Page::Inbox {
            return None;
        }
        let items = self.shown(list);
        self.cursor_in(&items).map(|at| items[at].clone())
    }

    /// The position of the card with the focus ring: the one picked, else the same place in the
    /// list when it left, never past the end. While the list is held, never an item it has not
    /// drawn: the reader never shows a card whose row is missing.
    fn cursor_in(&self, items: &[&Item]) -> Option<usize> {
        let by_slot = self
            .inbox_cursor
            .as_ref()
            .and_then(|slot| items.iter().position(|i| &i.slot == slot));
        let at =
            by_slot.or_else(|| (!items.is_empty()).then(|| self.cursor_at.min(items.len() - 1)))?;
        let undrawn = self
            .inbox_held
            .as_ref()
            .is_some_and(|held| !held.items.contains(&items[at].slot));
        (!undrawn).then_some(at)
    }

    pub(crate) fn set_cursor(&mut self, slot: Slot, at: usize) {
        self.inbox_cursor = Some(slot);
        self.cursor_at = at;
    }

    /// The Inbox with every item shown (no chip, nothing held) and the ring on `slot`: where an
    /// item that opens there is answered, so a digit then answers that one and no other.
    pub(crate) fn open_on_item(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        self.inbox_filter = Filter::All;
        self.inbox_held = None;
        let at = self.inbox().items.iter().position(|i| i.slot == slot);
        self.open(Page::Inbox, window, cx);
        self.set_cursor(slot, at.unwrap_or(0));
    }

    /// `ctrl-a tab` and Cmd-J: on the Inbox the ring moves to the next card; anywhere else the
    /// agent that has waited longest opens (the Inbox, for a card that names none).
    pub(crate) fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.inbox();
        if self.page == Page::Inbox {
            let items = self.shown(&list);
            let next = match self.cursor_in(&items) {
                Some(at) => Some((at + 1) % items.len()),
                None => (!items.is_empty()).then_some(0),
            };
            if let Some(at) = next {
                let slot = items[at].slot.clone();
                // He asked for it: an item the held list has not drawn ends the hold, so the
                // reader never shows a card whose row is missing.
                if self
                    .inbox_held
                    .as_ref()
                    .is_some_and(|held| !held.items.contains(&slot))
                {
                    self.inbox_held = None;
                }
                // The card takes the keys too. It is not drawn yet (only the reader's card
                // is): its handle is made now, so the focus is never left on the card before,
                // which would take the pick back on the next frame.
                let handle = self.card_handle(&slot, cx);
                self.set_cursor(slot, at);
                window.focus(&handle, cx);
                cx.notify();
            }
            return;
        }
        let here = match self.page {
            Page::Session(terminal) => terminal,
            _ => 0,
        };
        match list.next_after(here) {
            // The one rule the terminal interface goes by too (`Item::opens_inbox`).
            Some(item) => match item.terminal.filter(|_| !item.opens_inbox()) {
                Some(terminal) => self.open(Page::Session(terminal), window, cx),
                None => self.open_on_item(item.slot.clone(), window, cx),
            },
            None => self.open(Page::Inbox, window, cx),
        }
    }

    /// Mark read: the finish of `terminal` counts as seen, for its stop.
    pub(crate) fn mark_seen(&self, terminal: TerminalStream) {
        if let Some(stop) = self.model.row(terminal).and_then(|r| r.stop.clone()) {
            self.ask(ControlRequest::Seen {
                id: link::fresh_id("seen"),
                terminal,
                stop: Some(stop),
            });
        }
    }

    /// A key on the Inbox, for the card the keys answer ([`Self::keyed_item`]), or on an agent's
    /// page for its Answer panel: a digit is the agent's own answer of that number (once its menu
    /// is armed), `q` hands it to qass where the hand rule allows, `e` asks the agent to explain,
    /// `w` opens the field for words of one's own, `x` is Not now. Whether the key was taken.
    pub(crate) fn card_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let list = self.inbox();
        let Some(item) = self.key_item(&list) else {
            return false;
        };
        if key == "x" {
            // Gated as a digit is, and on the card having had the keys a moment: a second `x`
            // never puts away the card that has just moved up unseen.
            if self.x_armed(&item) {
                self.not_now(&item.slot, window, cx);
            }
            return true;
        }
        if item.lost {
            return false;
        }
        let digit = key
            .parse::<u8>()
            .ok()
            .filter(|d| (1..=9).contains(d) && key.len() == 1);
        match (&item.slot, item.kind) {
            (Slot::Agent(terminal), ItemKind::Menu) => {
                let terminal = *terminal;
                let Some(row) = self.model.row(terminal) else {
                    return false;
                };
                let Some(menu) = row.menu.as_ref() else {
                    return false;
                };
                // A menu that has only just appeared takes no key: one meant for the screen
                // before it. Taken, and dropped.
                if !self.holds.armed(
                    terminal,
                    menu.seal,
                    row.menu_seal,
                    std::time::Instant::now(),
                ) {
                    return true;
                }
                if key == "w" {
                    if state::text_key(menu).is_some() && self.takes_words(row) {
                        self.open_own(terminal, None, window, cx);
                    }
                    return true;
                }
                // Digits are the agent's own; qoop's offers answer to their letters only.
                let offer = state::offers(menu)
                    .into_iter()
                    .find(|o| match (&o.pick, digit) {
                        (Pick::Key(_), Some(d)) => o.digit == Some(d),
                        (Pick::Text { .. }, None) => key == "e",
                        (Pick::Qass, None) => key == "q" && item.hand_to_qass,
                        _ => false,
                    });
                if let Some(offer) = offer {
                    self.pick(terminal, &offer, window, cx);
                }
                true
            }
            // An agent that ended its turn: the digit is its ready answer's.
            (Slot::Agent(terminal), ItemKind::Reply) => {
                let terminal = *terminal;
                match digit {
                    Some(d) => {
                        if let Some(words) = REPLIES.get(usize::from(d) - 1) {
                            self.reply(terminal, (*words).to_string(), window, cx);
                        }
                    }
                    None if key == "w" => self.open_own(terminal, None, window, cx),
                    None => {}
                }
                true
            }
            (Slot::Card(id), ItemKind::Agent | ItemKind::Qass | ItemKind::Plan) => {
                let Some(card) = self.asks.iter().find(|a| &a.card == id).cloned() else {
                    return true;
                };
                match digit {
                    Some(d) => {
                        if let Some(option) = card.body.options.get(usize::from(d) - 1) {
                            let key = option.key.clone();
                            self.pick_card(&card, &key, window, cx);
                        }
                    }
                    None if key == "q" && item.hand_to_qass => {
                        self.card_to_qass(&card.card, window, cx)
                    }
                    None if key == "w" => self.open_own(
                        card.terminal.unwrap_or_default(),
                        Some(card.card.clone()),
                        window,
                        cx,
                    ),
                    None => {}
                }
                true
            }
            _ => false,
        }
    }

    /// Not now on a card: a qass card is put away (held, so it can be undone); an agent's wait
    /// leaves every Inbox until the agent acts again.
    pub(crate) fn not_now(&mut self, slot: &Slot, window: &mut Window, cx: &mut Context<Self>) {
        match slot {
            // Its put away takes the place of any pick held on it.
            Slot::Card(id) => self.put_away(id, window, cx),
            // A pick held on it is dropped first: never sent after the card was put away.
            Slot::Agent(terminal) => {
                self.undo(Some(slot), cx);
                self.done_waiting(*terminal, cx)
            }
        }
    }

    /// The card a key on this page acts on: on an agent's page its Answer panel's (the agent's
    /// own menu), else the card the keys answer ([`Self::keyed_item`]).
    fn key_item(&self, list: &Inbox) -> Option<Item> {
        match self.page {
            Page::Session(_) => self
                .card_offers()
                .and_then(|(terminal, ..)| self.model.row(terminal))
                .map(|row| self.page_item(row)),
            _ => self.keyed_item(list),
        }
    }

    /// Before each frame: since when the card a key acts on has had the keys.
    pub(crate) fn note_keyed(&mut self, list: &Inbox) {
        let slot = self.key_item(list).map(|i| i.slot);
        if self.keyed_at.as_ref().map(|(s, _)| s) != slot.as_ref() {
            self.keyed_at = slot.map(|s| (s, std::time::Instant::now()));
        }
    }

    /// Whether `x` may put `item` away: it has had the keys for the arming time, and a menu's
    /// question is armed as for a digit.
    fn x_armed(&self, item: &Item) -> bool {
        let now = std::time::Instant::now();
        let held = self.keyed_at.as_ref().is_some_and(|(slot, at)| {
            *slot == item.slot && now.duration_since(*at) >= qoop_tui::answers::ARMING
        });
        let menu = match &item.slot {
            Slot::Agent(terminal) if item.kind == ItemKind::Menu => {
                self.model.row(*terminal).and_then(|r| {
                    r.menu
                        .as_ref()
                        .map(|m| self.holds.armed(*terminal, m.seal, r.menu_seal, now))
                })
            }
            _ => None,
        };
        held && menu.unwrap_or(true)
    }

    /// The agent or card a pick is for, as the hold bar names it.
    pub(crate) fn who_of(&self, slot: &Slot) -> String {
        match slot {
            Slot::Agent(terminal) => self
                .model
                .row(*terminal)
                .map_or_else(|| format!("tab {terminal}"), |r| self.model.agent_name(r)),
            Slot::Card(id) => self
                .asks
                .iter()
                .find(|a| &a.card == id)
                .and_then(|a| {
                    a.terminal
                        .and_then(|t| self.model.row(t))
                        .map(|r| self.model.agent_name(r))
                        .or_else(|| a.agent.clone())
                })
                .unwrap_or_else(|| "qass".to_string()),
        }
    }

    /// What an Inbox item asks, as one line: the agent's question on its menu, the card's ask,
    /// else the agent's title (an agent that waits for words asks nothing in particular).
    pub(crate) fn item_question(&self, item: &Item) -> String {
        let row = item.terminal.and_then(|t| self.model.row(t));
        let asked = match &item.slot {
            Slot::Agent(t) => self
                .model
                .row(*t)
                .and_then(|r| r.menu.as_ref())
                .map(|m| m.question.trim().to_string()),
            Slot::Card(id) => self
                .asks
                .iter()
                .find(|a| &a.card == id)
                .map(|a| a.body.asks.trim().to_string()),
        };
        asked
            .filter(|q| !q.is_empty())
            .or_else(|| row.map(state::title_of))
            .unwrap_or_else(|| "qass asks".to_string())
    }

    /// An agent as the cards say it: its space and its title, as words.
    fn who_text(&self, row: &AgentRow) -> String {
        match self.model.space(row.workspace) {
            Some(w) => format!("{} {}", state::short_space(w), state::title_of(row)),
            None => state::title_of(row),
        }
    }

    /// The chips: All, From qass, Failed, with a clear control on the one that filters, and the
    /// keys that answer. The title is the band's.
    fn inbox_chips(&self, list: &Inbox, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |f: Filter| list.items.iter().filter(|i| f.holds(i)).count();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .px(px(26.))
            .pt(px(4.))
            .pb(px(8.))
            .children([Filter::All, Filter::FromQass, Filter::Failed].map(|f| {
                let on = self.inbox_filter == f;
                let clear = on && f != Filter::All;
                ui::chip(f.id(), f.label(), Some(count(f)), None, on, t)
                    .debug_selector(move || f.id().to_string())
                    .aria_label(if clear {
                        format!("Clear filter: {}, {}", f.label(), count(f))
                    } else {
                        format!("{}, {}", f.label(), count(f))
                    })
                    .when(clear, |d| d.child(ui::icon(Icon::Close, 11., c(t.t2))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The chip that filters is the clear control: pressed again, All.
                        this.inbox_filter = if on { Filter::All } else { f };
                        // A new list: drawn again from the live one.
                        this.inbox_held = None;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .when(list.count > 0, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .id("inbox-keys")
                        .aria_label("Command J next, 1 to 9 answer, u undo")
                        .child("\u{2318}J next, 1-9 answer, u undo"),
                )
            })
    }

    /// The Inbox page as mail: on the left the list (the items oldest first, then the quiet
    /// sections), on the right the picked item's card whole with what
    /// `⌘J` goes to next. The list widens by its divider; a main column too narrow for both
    /// puts the reader under the item rows, above the rest. The hold bar stays at the foot.
    pub fn inbox_page(&self, list: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let items = self.shown(list);
        // Only the reader's card is drawn; every listed item keeps its focus handle, so `⌘J`
        // and a leaving item can give the keys to one not drawn yet.
        let cursor = self.cursor_in(&items);
        let reading = cursor.map(|at| items[at].slot.clone());
        self.card_focus
            .borrow_mut()
            .retain(|slot, _| items.iter().any(|i| &i.slot == slot));
        let first_run = self.listed && self.model.agents().is_empty();
        let stacked = self.inbox_stacked();
        let (rows, rest) = self.inbox_list(list, &items, reading.as_ref(), first_run, t, cx);
        let reader = (!first_run).then(|| self.reader(&items, cursor, t, cx));
        let content = if stacked {
            // One column scrolled as one: the item rows, the reader right under them, then the
            // rest, so a pick is always in sight.
            ui::scroll(
                div()
                    .id("inbox-body")
                    .debug_selector(|| "inbox-body".to_string())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .pb(px(20.))
                            .child(self.list_part("inbox-list", cx).child(rows))
                            .children(reader)
                            .child(self.list_part("inbox-list-rest", cx).child(rest)),
                    ),
            )
            .into_any_element()
        } else {
            div()
                .id("inbox-body")
                .debug_selector(|| "inbox-body".to_string())
                .flex_1()
                .min_h_0()
                .flex()
                .child(ui::scroll(
                    div()
                        .id("inbox-list-scroll")
                        .debug_selector(|| "inbox-list-scroll".to_string())
                        .flex_none()
                        .w(px(self.list_px()))
                        .h_full()
                        .overflow_y_scroll()
                        .child(self.list_part("inbox-list", cx).child(rows).child(rest)),
                ))
                .child(self.divider(crate::shell::Edge::InboxList, "Inbox list width", t, cx))
                .children(reader.map(|reader| {
                    ui::scroll(
                        div()
                            .id("inbox-reader-scroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .child(reader),
                    )
                }))
                .into_any_element()
        };
        div()
            .id("inbox-page")
            .debug_selector(|| "inbox-page".to_string())
            .size_full()
            .flex()
            .flex_col()
            .when(list.count > 0 || self.inbox_filter != Filter::All, |d| {
                d.child(self.inbox_chips(list, t, cx))
            })
            .when_some(self.qass_stopped(t, cx), |d, line| d.child(line))
            .child(content)
            .when(!self.holds.held.is_empty(), |d| {
                d.child(self.hold_bar(t, cx))
            })
            .into_any_element()
    }

    /// A part of the list (all of it side by side; stacked, the item rows or the rest): the
    /// pointer on it holds the list.
    fn list_part(&self, id: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.inbox_hovered != *hovered {
                    this.inbox_hovered = *hovered;
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            .px(px(14.))
    }

    /// The list in two parts. First "N waiting, oldest first" and the item rows, one list box
    /// whose picked row is its active descendant; then the quiet sections. Held, the rows
    /// stay where they are: a row that left
    /// stays dimmed with its new state word, not a link, and the quiet sections leave out an
    /// agent the held rows draw, so none is on the page twice. New ones are counted.
    fn inbox_list(
        &self,
        list: &Inbox,
        items: &[&Item],
        reading: Option<&Slot>,
        first_run: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let drawn = self.drawn_list(list);
        let live = self.live_list(list);
        // New is what the held list does not draw.
        let fresh = self.inbox_held.as_ref().map_or(0, |held| {
            let shown = held.terminals();
            live.items
                .iter()
                .filter(|s| match s {
                    Slot::Agent(t) => !shown.contains(t),
                    Slot::Card(_) => !held.items.contains(s),
                })
                .count()
        });
        let quiet = match &self.inbox_held {
            Some(held) => {
                let shown = held.terminals();
                let mut quiet = list.clone();
                quiet.with_qass.retain(|t| !shown.contains(t));
                quiet.finished.retain(|t| !shown.contains(t));
                std::borrow::Cow::Owned(quiet)
            }
            None => std::borrow::Cow::Borrowed(list),
        };
        // No count before the Inbox is read, nor on the first run.
        let count =
            (self.listed && !first_run).then(|| format!("{} waiting, oldest first", items.len()));
        let listbox = div()
            .id("inbox-listbox")
            .debug_selector(|| "inbox-listbox".to_string())
            .role(Role::ListBox)
            .aria_label(
                count
                    .as_ref()
                    .map_or_else(|| "Inbox".to_string(), |n| format!("Inbox, {n}")),
            )
            .track_focus(&self.inbox_list_focus)
            // Up and Down move the pick while the list has the keys; the reader follows.
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| {
                match e.keystroke.key.as_str() {
                    "up" => this.move_pick(false, cx),
                    "down" => this.move_pick(true, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(drawn.items.iter().map(|slot| {
                if let Some(at) = items.iter().position(|i| &i.slot == slot) {
                    return self.list_row(items[at], at, reading == Some(slot), t, cx);
                }
                let (name, word) = self.left_item(&drawn, slot);
                crate::column::left_row(format!("inbox-row-{}", slot_name(slot)), name, word, t)
            }));
        let rows = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(count.map(|n| {
                div()
                    .id("inbox-count")
                    .debug_selector(|| "inbox-count".to_string())
                    .px(px(8.))
                    .pb(px(6.))
                    .text_size(px(12.5))
                    .text_color(c(t.t2))
                    .child(n)
            }))
            .when(!self.listed, |d| d.children((0..3).map(|n| skeleton(n, t))))
            .when_some(
                state::loading_line(&self.model.spaces, &self.model.rows),
                |d, line| {
                    d.child(
                        div()
                            .id("loading-line")
                            .role(Role::Status)
                            .aria_label(line.clone())
                            .px(px(8.))
                            .text_size(px(12.5))
                            .text_color(c(t.t2))
                            .child(line),
                    )
                },
            )
            .when(self.listed && items.is_empty(), |d| {
                if first_run || self.inbox_filter != Filter::All {
                    d.child(self.inbox_empty(first_run, t, cx))
                } else {
                    d.child(
                        div()
                            .id("inbox-none")
                            .debug_selector(|| "inbox-none".to_string())
                            .role(Role::Status)
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(13.))
                            .text_color(c(t.t2))
                            .child("Nothing waits on you."),
                    )
                }
            })
            .child(listbox)
            .when(fresh > 0, |d| {
                d.child(
                    div()
                        .id("inbox-new")
                        .debug_selector(|| "inbox-new".to_string())
                        .role(Role::Status)
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .child(format!("{fresh} new, shown when you move away")),
                )
            });
        let rest = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb(px(20.))
            // The quiet lists belong to the whole Inbox: a filter hides them.
            .when(self.inbox_filter == Filter::All && !first_run, |d| {
                d.child(div().px(px(8.)).child(self.quiet_sections(&quiet, t, cx)))
            });
        (rows.into_any_element(), rest.into_any_element())
    }

    /// One item of the list: its agent's logo and mark, the question, its space and title,
    /// whose it is ("Needs you", "From qass", "Failed") and how long it has waited. A click
    /// puts its card in the reader.
    fn list_row(
        &self,
        item: &Item,
        at: usize,
        picked: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = item.terminal.and_then(|t| self.model.row(t));
        let question = self.item_question(item);
        let space = row.and_then(|r| self.model.space(r.workspace));
        let title = row.map_or_else(|| "qass".to_string(), state::title_of);
        let (whose, ink, kind) = match item.kind {
            ItemKind::Failed => (
                "Failed",
                t.fail_text,
                Kind::Status(qoop_domain::status::Status::Failed),
            ),
            kind if kind.from_qass() => (
                "From qass",
                t.needs_text,
                Kind::Status(qoop_domain::status::Status::Blocked),
            ),
            _ => (
                "Needs you",
                t.needs_text,
                Kind::Status(qoop_domain::status::Status::Blocked),
            ),
        };
        let ago = item.since.map(|at| self.now.saturating_sub(at).max(0));
        let who = match space {
            Some(w) => format!("{} {title}", state::short_space(w)),
            None => title.clone(),
        };
        let label = match ago {
            Some(secs) => format!(
                "{who} asks: {question}, {}, {}",
                whose.to_lowercase(),
                state::spoken_span(secs)
            ),
            None => format!("{who} asks: {question}, {}", whose.to_lowercase()),
        };
        let slot = item.slot.clone();
        let key = slot_name(&slot);
        let selector = format!("inbox-row-{key}");
        ui::control(
            gpui::ElementId::from(selector.clone()),
            Role::ListBoxOption,
            label,
            t,
        )
        .debug_selector(move || selector)
        // One stop for the list; Up and Down walk its rows.
        .tab_stop(false)
        .aria_selected(picked)
        // The list box has the keys, its picked row is what a screen reader says.
        .when(picked, |d| d.aria_active_descendant())
        .flex()
        .items_start()
        .gap(px(10.))
        .px(px(8.))
        .py(px(8.))
        .rounded(px(10.))
        .when(picked, |d| ui::current(d, t))
        .hover(|s| ui::paint(s, t.hover()))
        .child(div().pt(px(2.)).child(ui::avatar(
            row.and_then(|r| r.program.as_deref()).or(Some("qass")),
            kind,
            24.,
            false,
            t,
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.ink))
                        .child(question),
                )
                .child({
                    let text = match space {
                        Some(w) => {
                            let tag = state::short_space(w);
                            gpui::StyledText::new(format!("{tag} {title}")).with_highlights([(
                                0..tag.len(),
                                gpui::HighlightStyle {
                                    color: Some(t.space(state::space_slot(w))),
                                    font_weight: Some(FontWeight::SEMIBOLD),
                                    ..Default::default()
                                },
                            )])
                        }
                        None => gpui::StyledText::new(title),
                    };
                    div()
                        .whitespace_normal()
                        .text_size(px(12.5))
                        .text_color(c(t.t1))
                        .child(text)
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .child(div().text_color(c(ink)).child(whose))
                        .children(
                            ago.map(|secs| {
                                div().text_color(c(t.t2)).child(state::short_span(secs))
                            }),
                        ),
                ),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.set_cursor(slot.clone(), at);
            cx.notify();
        }))
        .into_any_element()
    }

    /// The reader: the picked item's card whole, and what `⌘J` goes to next; while loading,
    /// a line saying so; with nothing to answer, that.
    fn reader(
        &self,
        items: &[&Item],
        cursor: Option<usize>,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let quiet = |id: &'static str, text: &str| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .role(Role::Status)
                .aria_label(text.to_string())
                .py(px(10.))
                .text_size(px(13.5))
                .text_color(c(t.t2))
                .child(text.to_string())
                .into_any_element()
        };
        let body = match cursor {
            _ if !self.listed => quiet("inbox-reader-loading", "Loading"),
            None => quiet("inbox-reader-empty", "Nothing to answer."),
            Some(at) => {
                let next = (items.len() > 1).then(|| items[(at + 1) % items.len()]);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(self.item_card(items[at], at, true, t, cx))
                    .when_some(next, |d, next| {
                        let who = next
                            .terminal
                            .and_then(|t| self.model.row(t))
                            .map_or_else(|| "qass".to_string(), |r| self.who_text(r));
                        d.child(
                            div()
                                .id("inbox-next")
                                .debug_selector(|| "inbox-next".to_string())
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12.5))
                                .text_color(c(t.t2))
                                .child(ui::kbd("\u{2318}J", t))
                                .child(format!("next: {who}")),
                        )
                    })
                    .into_any_element()
            }
        };
        div()
            .id("inbox-reader")
            .debug_selector(|| "inbox-reader".to_string())
            .px(px(14.))
            .pb(px(20.))
            .max_w(px(900.))
            .child(body)
            .into_any_element()
    }

    /// qass cannot take a question now (not running, or not watching): said on the page with the
    /// step, since "Hand to qass" is then left out of every card.
    fn qass_stopped(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let why = self.model.qass_off().filter(|_| self.listed)?;
        let running = self.model.qass_row().is_some();
        let asleep = self
            .model
            .spaces
            .iter()
            .any(|w| w.name == state::QASS_SPACE && w.asleep);
        let (button, label) = if running {
            ("qass-watch", "Start watching")
        } else {
            ("qass-start", "Start qass")
        };
        let busy = !running && self.qass_starting();
        Some(
            div()
                .id("qass-stopped")
                .debug_selector(|| "qass-stopped".to_string())
                .role(Role::Status)
                .aria_label(format!("{why}, so Hand to qass is not offered"))
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .mx(px(26.))
                .mb(px(8.))
                .max_w(px(888.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(200.))
                        .text_size(px(13.))
                        .text_color(c(t.t1))
                        .whitespace_normal()
                        .child(format!("{why}, so Hand to qass is not offered.")),
                )
                .child(if busy {
                    ui::pill_off(button, label, t)
                        .child(label)
                        .into_any_element()
                } else {
                    ui::pill(button, label, t)
                        .debug_selector(move || button.to_string())
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if running {
                                this.set_watch(true, cx)
                            } else if asleep {
                                this.wake_qass(cx)
                            } else {
                                this.start_qass(cx)
                            }
                        }))
                        .into_any_element()
                })
                .into_any_element(),
        )
    }

    /// Nothing waits (or nothing has started yet): said, with the step.
    fn inbox_empty(&self, first_run: bool, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (title, line) = if first_run {
            ("No agents yet", "\u{2318}N starts one.")
        } else if self.inbox_filter != Filter::All {
            (
                "Nothing here",
                "Nothing in this filter needs you. All shows the rest.",
            )
        } else {
            (
                "Nothing needs you",
                "Questions from your agents and from qass land here: one list, one count.",
            )
        };
        div()
            .id("inbox-empty")
            .role(Role::Group)
            .aria_label(title)
            .py(px(24.))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().text_size(px(13.)).text_color(c(t.t2)).child(line))
            .child(
                ui::pill("empty-new", "New agent", t)
                    .debug_selector(|| "empty-new".to_string())
                    .child(ui::icon(Icon::Plus, 14., c(t.t1)))
                    .child("New agent")
                    .on_click(cx.listener(|this, _, window, cx| this.new_work(None, window, cx))),
            )
            .into_any_element()
    }

    /// The pick that waits its 3 s: "Sent.", named by its target, and Undo, pinned under the
    /// list. No Send now: the item already left as sent, and a second send key would say it
    /// was not.
    fn hold_bar(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(hold) = self.holds.held.last() else {
            return div().into_any_element();
        };
        let left = hold
            .until
            .saturating_duration_since(std::time::Instant::now())
            .as_secs_f32()
            .ceil()
            .max(1.);
        let who = self.who_of(&hold.slot);
        let others = self.holds.held.len() - 1;
        let slot = hold.slot.clone();
        let again = slot.clone();
        div()
            .id("hold-bar")
            .debug_selector(|| "hold-bar".to_string())
            .role(Role::Status)
            .aria_label(format!(
                "Sent {} to {who}. Undo within {}",
                hold.label,
                state::count(left as usize, "second")
            ))
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .mx(px(26.))
            .mb(px(14.))
            .p(px(12.))
            .max_w(px(888.))
            .rounded(px(12.))
            .bg(c(t.pop))
            .border_1()
            .border_color(ca(t.line))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_normal()
                            .child("Sent."),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(c(t.t2))
                            .whitespace_normal()
                            .child(bar_detail(&hold.label, &who, others, left as usize)),
                    ),
            )
            .child(
                ui::pill("undo-bar", "Undo", t)
                    .debug_selector(|| "undo-bar".to_string())
                    .h(px(30.))
                    .child("Undo")
                    .child(ui::kbd("u", t))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.undo(Some(&again), cx);
                    })),
            )
            .into_any_element()
    }

    /// One card: its head (the state, how long it has waited, the space, the computer, and Not
    /// now), the agent's title, what it asks and its answers. The card with the ring takes the
    /// keys, and says so under its answers.
    pub(crate) fn item_card(
        &self,
        item: &Item,
        index: usize,
        focused: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = item.terminal.and_then(|terminal| self.model.row(terminal));
        let card = match &item.slot {
            Slot::Card(id) => self.asks.iter().find(|a| &a.card == id),
            Slot::Agent(_) => None,
        };
        let slot = item.slot.clone();
        let handle = self
            .card_focus
            .borrow_mut()
            .entry(item.slot.clone())
            .or_insert_with(|| cx.focus_handle())
            .clone();
        // The keys line only where keys answer: a question, a wait for words, a card.
        let answers = !item.lost
            && matches!(
                (&item.slot, item.kind),
                (Slot::Agent(_), ItemKind::Menu | ItemKind::Reply)
                    | (
                        Slot::Card(_),
                        ItemKind::Agent | ItemKind::Qass | ItemKind::Plan
                    )
            );
        ui::control(
            gpui::SharedString::from(format!("inbox-card-{}", slot_name(&slot))),
            Role::Group,
            self.card_label(item, row, card),
            t,
        )
        .track_focus(&handle)
        .tab_stop(false)
        .cursor_default()
        .aria_selected(focused)
        .debug_selector(move || format!("inbox-card-{}", slot_name(&slot)))
        .relative()
        // A pick just held on this card: the hold bar takes the list's bottom, and the list
        // scrolls the card back into view above it.
        .when(self.reveal_once(&item.slot), |d| {
            d.child(ui::bring_into_view())
        })
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(14.))
        .rounded(px(14.))
        .bg(c(t.card))
        .border_2()
        .border_color(if focused { c(t.focus) } else { ca(t.hair) })
        // A click takes the keys there once it is done: on the press, the keys line moving to this
        // card would shift the cards under the pointer before its release.
        .on_click({
            let slot = item.slot.clone();
            cx.listener(move |this, _, _, cx| {
                this.set_cursor(slot.clone(), index);
                cx.notify();
            })
        })
        .child(self.card_head(item, row, card, index, focused, t, cx))
        .child(self.card_title(item, row, card, t, cx))
        .child(if item.lost {
            self.lost_line(row, t)
        } else {
            self.card_answers(
                item,
                row,
                card,
                index,
                AnswersIn::Card { keys: focused },
                t,
                cx,
            )
        })
        .when_some(
            item.terminal
                .filter(|_| matches!(item.slot, Slot::Agent(_)))
                .and_then(|terminal| self.done_note(terminal, t)),
            |d, note| d.child(note),
        )
        // Drawn on every card that answers keys, seen on the one that has them: the cards never
        // move when the keys go to another (a click on a card below would miss its target).
        .when(answers, |d| {
            d.child(
                div()
                    .when(focused, |d| d.debug_selector(|| "card-keys".to_string()))
                    .when(!focused, |d| d.invisible())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .text_color(c(t.t2))
                    .child("A key or a click picks; it sends in 3 s, Undo")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(ui::kbd("u", t))
                            .child("."),
                    ),
            )
        })
        .into_any_element()
    }

    /// The card's head: its mark and state word, how long it has waited, the space in its ink,
    /// the computer, "via qass" for a card qass passed on; Not now at its right (`x` on the card
    /// with the keys), which takes it off the Inbox as the owner asked (2026-12-01): a qass card
    /// is put away, an agent's wait until the agent acts again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn card_head(
        &self,
        item: &Item,
        row: Option<&AgentRow>,
        card: Option<&AskInfo>,
        index: usize,
        focused: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let said = match &item.slot {
            Slot::Card(_) => "Not now, put this card away",
            // Every agent's wait takes it (`PutAway`): a question, a reply, a dialog, a failure.
            Slot::Agent(_) => "Not now, take it off the Inbox until the agent acts again",
        };
        let slot = item.slot.clone();
        let target = item.slot.clone();
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .child(self.card_meta(item, row, card, t).flex_1())
            .child(
                ui::control(("card-x", index as u64), Role::Button, said, t)
                    .debug_selector(move || format!("card-x-{}", slot_name(&slot)))
                    .tooltip(ui::tip_text(said.to_string(), *t))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(px(7.))
                    .text_size(px(12.5))
                    .text_color(c(t.t1))
                    .hover(|s| ui::paint(s, t.hover()))
                    .child("Not now")
                    .child(ui::kbd("x", t).when(!focused, |d| d.invisible()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.not_now(&target, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// A card's head line: its mark and state word, how long it has waited (as of when its
    /// computer was last reached), the space in its ink, the computer, "via qass" for a card
    /// qass passed on. Wraps whole.
    pub(crate) fn card_meta(
        &self,
        item: &Item,
        row: Option<&AgentRow>,
        card: Option<&AskInfo>,
        t: &Theme,
    ) -> gpui::Div {
        let from_qass = item.kind.from_qass();
        let kind = match row {
            Some(_) if item.lost => Kind::Status(qoop_domain::status::Status::Unknown),
            _ if item.kind == ItemKind::Failed => Kind::Status(qoop_domain::status::Status::Failed),
            _ => Kind::Status(qoop_domain::status::Status::Blocked),
        };
        let word = if item.kind == ItemKind::Failed {
            "Failed"
        } else {
            "Needs you"
        };
        let age = match (item.lost, row, item.since) {
            (true, Some(r), _) => self.as_of(r.workspace),
            (_, _, Some(at)) => Some(state::short_span(self.now.saturating_sub(at).max(0))),
            _ => None,
        };
        let space = row.and_then(|r| self.model.space(r.workspace));
        // qass's cards live on This Mac's daemon; the machine is where their agent is.
        let machine = card_machine(space, card);
        div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(7.))
            .text_size(px(12.5))
            .child(if from_qass {
                ui::icon(Icon::Eye, 13., c(t.t1)).into_any_element()
            } else {
                ui::mark(kind, t, 12.).into_any_element()
            })
            .child(div().text_color(c(ui::word_ink(kind, t))).child(word))
            .when_some(age, |d, age| d.child(div().text_color(c(t.t2)).child(age)))
            .when_some(space, |d, w| {
                d.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.space(state::space_slot(w)))
                        .child(state::short_space(w)),
                )
            })
            .child(div().text_color(c(t.t2)).child(machine))
            .when(from_qass, |d| {
                d.child(div().text_color(c(t.t2)).child("via qass"))
            })
    }

    /// The agent's title in bold, a link to it; a card about no agent names who asked.
    fn card_title(
        &self,
        item: &Item,
        row: Option<&AgentRow>,
        card: Option<&AskInfo>,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = |text: String| {
            div()
                .text_size(px(14.5))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_normal()
                .child(text)
        };
        match (row, item.terminal) {
            (Some(r), Some(terminal)) => ui::control(
                ("inbox-open", u64::from(terminal)),
                Role::Link,
                format!("Open {}", self.model.agent_name(r)),
                t,
            )
            .debug_selector(move || format!("inbox-open-{terminal}"))
            .self_start()
            .px(px(2.))
            .mx(px(-2.))
            .rounded(px(5.))
            .hover(|s| ui::paint(s, t.hover()))
            .child(title(state::title_of(r)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Page::Session(terminal), window, cx)
            }))
            .into_any_element(),
            _ => title(unresolved_title(card)).into_any_element(),
        }
    }

    /// What a screen reader says of a card: its kind and who it is from.
    fn card_label(&self, item: &Item, row: Option<&AgentRow>, card: Option<&AskInfo>) -> String {
        let who = row.map_or_else(
            || {
                let from = card_machine(None, card);
                match card
                    .and_then(|c| c.agent.as_deref())
                    .and_then(qoop_runtime::asks::remote_of)
                {
                    Some(_) => format!("{} on {from}", unresolved_title(card)),
                    None => unresolved_title(card),
                }
            },
            |r| self.model.agent_name(r),
        );
        let said = match item.kind {
            ItemKind::Qass | ItemKind::Plan => "Question from qass",
            ItemKind::Failed => "Failed",
            ItemKind::Reply => "Waiting for your words",
            _ => "Question",
        };
        format!("{said}, {who}")
    }

    /// A card whose machine is not reached: it is as of its last answer, and waits for it.
    fn lost_line(&self, row: Option<&AgentRow>, t: &Theme) -> AnyElement {
        let machine = row
            .and_then(|r| self.model.space(r.workspace))
            .map_or_else(|| "its computer".to_string(), state::machine_name);
        div()
            .text_size(px(13.))
            .text_color(c(t.t2))
            .whitespace_normal()
            .child(format!(
                "Waits on {machine}; answering opens again when it is back."
            ))
            .into_any_element()
    }

    /// What the card asks and the answers it offers, by its kind. On a card (`AnswersIn::Card`)
    /// its head has Not now; in the agent page's panel, Done sits under the answers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn card_answers(
        &self,
        item: &Item,
        row: Option<&AgentRow>,
        card: Option<&AskInfo>,
        index: usize,
        place: AnswersIn,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let said = |slot: &Slot, cx: &mut Context<Self>| self.said_line_in(slot, false, t, cx);
        let keys = place == AnswersIn::Card { keys: true };
        let done = |terminal: TerminalStream, cx: &mut Context<Self>| {
            (place == AnswersIn::Panel).then(|| self.done_block(terminal, t, cx))
        };
        match (item.kind, row, card) {
            (ItemKind::Menu, Some(row), _) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(self.menu_answers(item, row, keys, false, t, cx))
                .children(done(row.terminal, cx))
                .into_any_element(),
            (ItemKind::Reply, Some(row), _) => {
                let terminal = row.terminal;
                let own_open = self
                    .own
                    .as_ref()
                    .filter(|o| o.terminal == terminal && o.card.is_none());
                // What it said last, whole, when its newest message is read (this stop's); else
                // only that it waits.
                let words = self
                    .last_words
                    .get(&terminal)
                    .filter(|(stop, text)| *stop == row.stop && !text.is_empty())
                    .map(|(_, text)| text.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(match words {
                        Some(text) => div()
                            .debug_selector(move || format!("last-words-{terminal}"))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(c(t.t2))
                                    .child("It ended its turn and waits for your words. It said:"),
                            )
                            .child(self.note_line(text, t)),
                        None => self.note_line(
                            "It ended its turn and waits for your words.".to_string(),
                            t,
                        ),
                    })
                    // Ready answers, as a question with options has: each is typed into the
                    // agent with Enter (held 3 s first, as every answer is).
                    .children(REPLIES.iter().enumerate().map(|(n, words)| {
                        ui::control(
                            ("reply-ready", (u64::from(terminal) << 4) | n as u64),
                            Role::Button,
                            format!("{}, {words}", n + 1),
                            t,
                        )
                        .debug_selector(move || format!("reply-ready-{terminal}-{n}"))
                        .map(|d| answer_row(d, t))
                        .child(ui::digit_key(Some(n as u8 + 1), t))
                        .child(*words)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.reply(terminal, (*words).to_string(), window, cx)
                            },
                        ))
                    }))
                    .child(match own_open {
                        Some(own) => div().id("own-answer").child(own.field.clone()),
                        None => div().id("own-answer").child(
                            extra_button(
                                ("reply-open", u64::from(terminal)),
                                if self.drafts.contains_key(&item.slot) {
                                    "Write my own (your draft is kept)"
                                } else {
                                    "Write my own"
                                },
                                Some(("w", keys)),
                                t,
                            )
                            .debug_selector(move || format!("reply-open-{terminal}"))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_own(terminal, None, window, cx)
                                },
                            )),
                        ),
                    })
                    .children(done(terminal, cx))
                    .when_some(said(&item.slot, cx), |d, line| d.child(line))
                    .into_any_element()
            }
            (ItemKind::Dialog, Some(row), _) => self.open_only(
                row,
                "It shows a dialog that qoop cannot read here. Open the agent to answer it.",
                place,
                t,
                cx,
            ),
            (ItemKind::Open, Some(row), _) => {
                let machine = self
                    .model
                    .space(row.workspace)
                    .map_or_else(|| "that computer".to_string(), state::machine_name);
                self.open_only(
                    row,
                    &format!(
                        "It asks something on its screen. qoop on {machine} cannot show it \
                         here, so open the agent to answer it."
                    ),
                    place,
                    t,
                    cx,
                )
            }
            // A failed agent still takes a prompt: what it failed on and its last rows, Try again
            // (`continue`), words of one's own, and Open.
            (ItemKind::Failed, Some(row), _) => {
                let terminal = row.terminal;
                let again = self.again(terminal);
                let rows = self
                    .failed_rows
                    .get(&terminal)
                    .map(|(_, rows)| rows)
                    .filter(|rows| !rows.is_empty());
                let line = rows.and_then(|rows| failure_line(rows));
                let own_open = self
                    .own
                    .as_ref()
                    .filter(|o| o.terminal == terminal && o.card.is_none());
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        self.note_line(
                            line.unwrap_or_else(|| {
                                "It failed. Its screen shows no reason yet.".into()
                            }),
                            t,
                        )
                        .debug_selector(move || format!("failed-line-{terminal}")),
                    )
                    // Its last rows, whole, under the line read from them.
                    .when_some(rows, |d, rows| {
                        d.child(
                            screen_box(rows)
                                .w_full()
                                .debug_selector(move || format!("failed-rows-{terminal}")),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(4.))
                            .map(|d| match &again {
                                Again::Ready => d.child(
                                    ui::pill(
                                        ("failed-again", u64::from(terminal)),
                                        "Try again: type continue and Enter",
                                        t,
                                    )
                                    .debug_selector(move || format!("failed-again-{terminal}"))
                                    .child("Try again")
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.try_again(terminal);
                                            cx.notify();
                                        },
                                    )),
                                ),
                                Again::Off(why) => d.child(
                                    ui::pill_off(
                                        ("failed-again", u64::from(terminal)),
                                        &format!("Try again, unavailable: {why}"),
                                        t,
                                    )
                                    .debug_selector(move || format!("failed-again-off-{terminal}"))
                                    .child("Try again"),
                                ),
                                Again::Sent => d,
                            })
                            .child(
                                ui::pill(("open-agent", u64::from(terminal)), "Open the agent", t)
                                    .debug_selector(move || format!("open-agent-{terminal}"))
                                    .child("Open the agent")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open(Page::Session(terminal), window, cx)
                                    })),
                            ),
                    )
                    // Why Try again is off, in words under it: its label is not on screen.
                    .when_some(
                        match &again {
                            Again::Off(why) => Some(why.clone()),
                            _ => None,
                        },
                        |d, why| {
                            d.child(
                                div()
                                    .debug_selector(move || format!("failed-again-why-{terminal}"))
                                    .text_size(px(12.5))
                                    .text_color(c(t.t2))
                                    .whitespace_normal()
                                    .child(why),
                            )
                        },
                    )
                    .child(match own_open {
                        Some(own) => div().id("own-answer").child(own.field.clone()),
                        None => div().id("own-answer").child(
                            extra_button(
                                ("reply-open", u64::from(terminal)),
                                if self.drafts.contains_key(&item.slot) {
                                    "Write my own (your draft is kept)"
                                } else {
                                    "Write my own"
                                },
                                None,
                                t,
                            )
                            .debug_selector(move || format!("reply-open-{terminal}"))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_own(terminal, None, window, cx)
                                },
                            )),
                        ),
                    })
                    .children(done(terminal, cx))
                    .when_some(said(&item.slot, cx), |d, line| d.child(line))
                    .into_any_element()
            }
            (
                ItemKind::Agent | ItemKind::Qass | ItemKind::Plan | ItemKind::Dialog,
                _,
                Some(card),
            ) => {
                let hand = item.hand_to_qass && self.model.qass_off().is_none();
                let body = self.card_body(index, card, true, hand, t, cx);
                match place {
                    AnswersIn::Card { .. } => body,
                    AnswersIn::Panel => div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(body)
                        .child(self.put_away_link(index, &card.card, t, cx))
                        .into_any_element(),
                }
            }
            _ => self
                .note_line("This one has gone from the list.".into(), t)
                .into_any_element(),
        }
    }

    fn note_line(&self, text: String, t: &Theme) -> gpui::Div {
        div()
            .text_size(px(13.))
            .text_color(c(t.t1))
            .whitespace_normal()
            .child(text)
    }

    /// A card with only Open the agent (a dialog, an old machine's question, a failure).
    fn open_only(
        &self,
        row: &AgentRow,
        words: &str,
        place: AnswersIn,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let terminal = row.terminal;
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .child(self.note_line(words.to_string(), t))
            .child(
                ui::pill(("open-agent", u64::from(terminal)), "Open the agent", t)
                    .debug_selector(move || format!("open-agent-{terminal}"))
                    .child("Open the agent")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open(Page::Session(terminal), window, cx)
                    })),
            )
            .when(place == AnswersIn::Panel, |d| {
                d.child(self.done_block(terminal, t, cx))
            })
            .into_any_element()
    }

    /// Done on an agent's item in the agent page's panel, and why it did not take when it did
    /// not: the person lets the wait, the dialog or the failure be, and the item leaves every
    /// Inbox until the agent acts again (a turn end, a new dialog or failure, an open question).
    /// A card has Not now in its head instead.
    fn done_block(&self, terminal: TerminalStream, t: &Theme, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(4.))
            .child(
                ui::pill(
                    ("put-away-done", u64::from(terminal)),
                    "Done, take it off the Inbox",
                    t,
                )
                .debug_selector(move || format!("put-away-done-{terminal}"))
                .child("Done")
                .on_click(cx.listener(move |this, _, _, cx| this.done_waiting(terminal, cx))),
            )
            .children(self.done_note(terminal, t))
    }

    /// Why Not now or Done did not take for `terminal`, while it says so.
    pub(crate) fn done_note(&self, terminal: TerminalStream, t: &Theme) -> Option<AnyElement> {
        let why = self.done_said.get(&terminal)?.clone();
        Some(
            div()
                .id(("done-said", u64::from(terminal)))
                .role(Role::Status)
                .text_size(px(12.5))
                .text_color(c(t.t2))
                .whitespace_normal()
                .child(why)
                .into_any_element(),
        )
    }

    /// One answer sent today: its time, its words, and whom it went to.
    pub(crate) fn answered_row(
        &self,
        (place, n): (&'static str, u64),
        a: &qoop_tui::inbox::Answered,
        t: &Theme,
    ) -> AnyElement {
        div()
            .id((place, n))
            .debug_selector(move || format!("{place}-{n}"))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(6.))
            .py(px(4.))
            .text_size(px(13.))
            .child(
                div()
                    .flex_none()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(c(t.t2))
                    .child(state::clock(a.at, self.zone)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .child(div().font_weight(FontWeight::MEDIUM).child(a.label.clone()))
                    .child(div().text_color(c(t.t2)).child(format!("to {}", a.to))),
            )
            .into_any_element()
    }

    /// Put away under a card in the agent page's panel and its own page.
    fn put_away_link(
        &self,
        index: usize,
        card: &str,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let card = card.to_string();
        ui::link_button(("card-dismiss", index as u64), "Put away", t).on_click(cx.listener(
            move |this, _, window, cx| {
                this.put_away(&card, window, cx);
            },
        ))
    }

    /// An agent's own menu: its question and what it is about, its answers with the agent's own
    /// digits, then qoop's own offers with their letters (`keys`: on the card the keys answer):
    /// Hand to qass (only where the hand rule allows it), Explain this in more detail and Write
    /// my own (only where the menu takes words). `docked`: the agent page's Answer panel under
    /// the terminal, which shows the question itself: no question or context here, and the hold
    /// bar right under the answers.
    pub(crate) fn menu_answers(
        &self,
        item: &Item,
        row: &AgentRow,
        keys: bool,
        docked: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let terminal = row.terminal;
        let Some(menu) = row.menu.as_ref() else {
            return div().into_any_element();
        };
        let (own_offers, ours): (Vec<state::Offer>, Vec<state::Offer>) = state::offers(menu)
            .into_iter()
            .partition(|o| matches!(o.pick, Pick::Key(_)));
        // A computer not reached: the last question seen, nothing to type into it.
        let words = state::text_key(menu).is_some() && self.takes_words(row) && !item.lost;
        let hand = ours
            .iter()
            .find(|o| o.pick == Pick::Qass)
            .filter(|_| item.hand_to_qass && self.qass_reason(row).is_none())
            .cloned();
        let explain = ours
            .iter()
            .find(|o| matches!(o.pick, Pick::Text { .. }))
            .filter(|_| words)
            .cloned();
        let own_open = self
            .own
            .as_ref()
            .filter(|o| o.terminal == terminal && o.card.is_none());
        let letter = |l: &'static str| Some((l, keys));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(!docked && !menu.question.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_normal()
                        .child(menu.question.clone()),
                )
            })
            .when(!docked && !menu.context.is_empty(), |d| {
                d.child(screen_box(&menu.context))
            })
            // On the agent's own page the terminal is right above: no way to open it again.
            .when(docked && own_offers.is_empty(), |d| {
                d.child(
                    self.note_line("Answer it in the terminal above.".into(), t)
                        .debug_selector(move || format!("answer-in-terminal-{terminal}")),
                )
            })
            .when(!docked && own_offers.is_empty(), |d| {
                d.child(self.note_line(
                    "Several boxes to tick: open the agent and answer it there.".into(),
                    t,
                ))
                .child(
                    ui::pill(("open-agent", u64::from(terminal)), "Open the agent", t)
                        .debug_selector(move || format!("open-agent-{terminal}"))
                        .child("Open the agent")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open(Page::Session(terminal), window, cx)
                        })),
                )
            })
            .children(own_offers.iter().enumerate().map(|(n, o)| {
                let place = if docked { "card" } else { "inbox" };
                self.offer_button(terminal, o, (place, n), t, cx)
            }))
            .when(docked, |d| {
                d.children(self.docked_hold(&item.slot, menu, t, cx))
            })
            .when(!own_offers.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .when_some(hand, |d, offer| {
                            d.child(
                                extra_button(
                                    ("inbox-qass", u64::from(terminal)),
                                    "Hand to qass",
                                    letter("q"),
                                    t,
                                )
                                .debug_selector(move || format!("inbox-qass-{terminal}"))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.pick(terminal, &offer, window, cx)
                                    },
                                )),
                            )
                        })
                        .when_some(explain, |d, offer| {
                            d.child(
                                extra_button(
                                    ("inbox-explain", u64::from(terminal)),
                                    "Explain this in more detail",
                                    letter("e"),
                                    t,
                                )
                                .debug_selector(move || format!("inbox-explain-{terminal}"))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.pick(terminal, &offer, window, cx)
                                    },
                                )),
                            )
                        })
                        .when(words && own_open.is_none(), |d| {
                            d.child(
                                extra_button(
                                    ("own-open", u64::from(terminal)),
                                    if self.drafts.contains_key(&item.slot) {
                                        "Write my own (your draft is kept)"
                                    } else {
                                        "Write my own"
                                    },
                                    letter("w"),
                                    t,
                                )
                                .debug_selector(move || format!("own-open-{terminal}"))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_own(terminal, None, window, cx)
                                    },
                                )),
                            )
                        }),
                )
            })
            .when_some(own_open.filter(|_| words), |d, own| {
                d.child(
                    div()
                        .id("own-answer")
                        .debug_selector(|| "own-field".to_string())
                        .child(own.field.clone()),
                )
            })
            .when_some(
                (!docked || self.holds.of(&item.slot).is_none())
                    .then(|| self.said_line_in(&item.slot, false, t, cx))
                    .flatten(),
                |d, line| d.child(line),
            )
            .into_any_element()
    }

    /// The quiet lists under the cards: questions qass holds, finished work nobody has read,
    /// and what was answered today.
    fn quiet_sections(&self, list: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let head = |title: &str, n: usize| {
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .pt(px(14.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(c(t.t2))
                        .child(n.to_string()),
                )
                .child(div().flex_1())
        };
        let line = |terminal: u32,
                    words: String,
                    extra: Option<AnyElement>,
                    cx: &mut Context<Self>| {
            let row = self.model.row(terminal);
            let kind = row.map_or(Kind::Status(qoop_domain::status::Status::Unknown), |r| {
                self.shown_kind(state::Entry::Live(r))
            });
            div()
                .flex()
                .items_start()
                .gap(px(4.))
                .child(
                    ui::control(
                        ("quiet-row", u64::from(terminal)),
                        Role::Link,
                        row.map_or_else(
                            || format!("tab {terminal}"),
                            |r| self.model.row_label(state::Entry::Live(r), self.now),
                        ),
                        t,
                    )
                    .debug_selector(move || format!("quiet-row-{terminal}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(5.))
                    .rounded(px(10.))
                    .hover(|s| ui::paint(s, t.hover()))
                    .child(div().pt(px(3.)).child(ui::mark(kind, t, 12.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .whitespace_normal()
                                    .child(row.map_or_else(String::new, |r| self.who_text(r))),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(c(t.t2))
                                    .whitespace_normal()
                                    .child(words),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open(Page::Session(terminal), window, cx)
                    })),
                )
                .when_some(extra, |d, extra| d.child(extra))
                .into_any_element()
        };
        let handed: Vec<AnyElement> = list
            .with_qass
            .iter()
            .map(|&terminal| {
                let words = self
                    .model
                    .row(terminal)
                    .and_then(|r| self.model.qass_words(r))
                    .unwrap_or_else(|| "With qass".into());
                line(terminal, words, None, cx)
            })
            .collect();
        // Every row is listed, or the rest are one "N more" away: never dropped silently.
        let cap = if self.quiet_all {
            usize::MAX
        } else {
            QUIET_MOST
        };
        let hidden =
            list.finished.len().saturating_sub(cap) + list.answered.len().saturating_sub(cap);
        let long = list.finished.len().max(list.answered.len()) > QUIET_MOST;
        let finished: Vec<AnyElement> = list
            .finished
            .iter()
            .take(cap)
            .map(|&terminal| {
                let age = self
                    .model
                    .row(terminal)
                    .and_then(|r| state::age_of(r, self.now))
                    .map_or_else(|| "Done".to_string(), |age| format!("Done {age} ago"));
                let read = self
                    .model
                    .row(terminal)
                    .is_some_and(|r| r.stop.is_some())
                    .then(|| {
                        ui::link_button(("mark-read", u64::from(terminal)), "Mark read", t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mark_seen(terminal);
                                cx.notify();
                            }))
                            .into_any_element()
                    });
                line(terminal, age, read, cx)
            })
            .collect();
        let unread = list.finished.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .when(!handed.is_empty(), |d| {
                d.child(head("With qass", handed.len())).children(handed)
            })
            .when(!finished.is_empty(), |d| {
                d.child(head("Finished", unread.len()).child(
                    ui::link_button("mark-all-read", "Mark all read", t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            for &terminal in &unread {
                                this.mark_seen(terminal);
                            }
                            cx.notify();
                        },
                    )),
                ))
                .children(finished)
            })
            .when(!list.answered.is_empty(), |d| {
                d.child(head("Answered today", list.answered.len()))
                    .children(
                        list.answered
                            .iter()
                            .take(cap)
                            .enumerate()
                            .map(|(i, a)| self.answered_row(("answered", i as u64), a, t)),
                    )
            })
            .when(long, |d| {
                d.child(
                    ui::link_button(
                        "quiet-more",
                        &if self.quiet_all {
                            "Show fewer".to_string()
                        } else {
                            format!("{hidden} more")
                        },
                        t,
                    )
                    .debug_selector(|| "quiet-more".to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.quiet_all = !this.quiet_all;
                        cx.notify();
                    })),
                )
            })
            .into_any_element()
    }

    /// A card qass or an agent wrote: what the agent does, why it asks, the options with their
    /// reasons and which qass would pick, as text: nothing is picked for the owner. `own`: the
    /// field for words of one's own; `hand`: Hand to qass beside the options.
    pub(crate) fn card_body(
        &self,
        index: usize,
        card: &AskInfo,
        own: bool,
        hand: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = card.card.clone();
        let body = &card.body;
        let pick = body.pick.as_ref().map(|p| {
            let n = body
                .options
                .iter()
                .position(|o| o.key == p.key)
                .map_or_else(|| p.key.clone(), |i| (i + 1).to_string());
            format!("qass would pick {n}: {}", p.reason)
        });
        let own_field = self
            .own
            .as_ref()
            .filter(|o| o.card.as_deref() == Some(id.as_str()))
            .map(|o| o.field.clone());
        let terminal = card.terminal.unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(13.5))
                    .whitespace_normal()
                    .child(body.asks.clone()),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(c(t.t1))
                    .whitespace_normal()
                    .child(format!("Doing: {}", body.doing)),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(c(t.t1))
                    .whitespace_normal()
                    .child(format!("Why: {}", body.why)),
            )
            .children(body.options.iter().enumerate().map(|(n, o)| {
                let info = card.clone();
                let key = o.key.clone();
                ui::control(
                    ("card-option", ((index as u64) << 8) | n as u64),
                    Role::Button,
                    format!("{}, {}", n + 1, o.label),
                    t,
                )
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .map(|d| ui::paint(d, t.rest()))
                .hover(|s| ui::paint(s, t.pressed()))
                .text_size(px(12.5))
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .text_color(c(t.t2))
                        .child((n + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().whitespace_normal().child(o.label.clone()))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(c(t.t2))
                                .whitespace_normal()
                                .child(o.reason.clone()),
                        ),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.pick_card(&info, &key, window, cx)),
                )
            }))
            .when(own, |d| {
                let words = id.clone();
                d.child(match own_field {
                    Some(field) => div().id(("card-own", index as u64)).child(field),
                    None => div().id(("card-own", index as u64)).child(
                        ui::link_button(
                            ("card-own-open", index as u64),
                            "Something else? Type your own answer",
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_own(terminal, Some(words.clone()), window, cx)
                            },
                        )),
                    ),
                })
            })
            // The one qass rule: a card an agent asked goes to This Mac's qass only while it
            // runs and watches. A card qass asked has no such button.
            .when(hand, |d| {
                let qass = id.clone();
                d.child(
                    ui::pill(("card-qass", index as u64), "Hand to qass", t)
                        .self_start()
                        .debug_selector(move || format!("card-qass-{qass}"))
                        .child(ui::icon(Icon::Eye, 14., c(t.t1)))
                        .child("Hand to qass")
                        .on_click({
                            let card = id.clone();
                            cx.listener(move |this, _, window, cx| {
                                this.card_to_qass(&card, window, cx)
                            })
                        }),
                )
            })
            .when_some(
                self.said_line_in(&Slot::Card(id.clone()), false, t, cx),
                |d, line| d.child(line),
            )
            .when_some(pick, |d, p| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .whitespace_normal()
                        .child(p),
                )
            })
            .into_any_element()
    }

    /// A card on an agent's own page (`in_tab`), framed and titled by its id, with words of
    /// one's own and Hand to qass beside the options.
    pub(crate) fn card_block(
        &self,
        index: usize,
        card: &AskInfo,
        hand: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = card.card.clone();
        let by = state::short_span(self.now.saturating_sub(card.opened_at).max(0));
        div()
            .debug_selector({
                let id = id.clone();
                move || format!("card-{id}")
            })
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(12.))
            .bg(c(t.card))
            .border_1()
            .border_color(ca(t.needs_line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .child(div().text_color(c(t.needs_text)).child(id))
                    .child(div().text_color(c(t.t2)).child(by)),
            )
            .child(self.card_body(index, card, true, hand, t, cx))
            .child(self.put_away_link(index, &card.card, t, cx))
            .into_any_element()
    }
}

/// Where a card's answers are drawn: on a card (the Inbox's reader), whose head has Not
/// now, `keys` on the one the keys answer; or in the agent page's panel, with Done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnswersIn {
    Card { keys: bool },
    Panel,
}

/// A row of an answer: whole width, its words wrapping, a hairline round it.
pub(crate) fn answer_row<E: Styled>(d: E, t: &Theme) -> E {
    d.flex()
        .items_start()
        .gap(px(8.))
        .min_h(px(34.))
        .px(px(8.))
        .py(px(7.))
        .rounded(px(8.))
        .border_color(ca(t.line))
        .text_size(px(13.))
        .text_color(c(t.ink))
}

/// One of qoop's own offers under the agent's answers: its words, quiet, and its letter in a
/// key cap, laid out on every card and seen on the one the keys answer.
pub(crate) fn extra_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    key: Option<(&'static str, bool)>,
    t: &Theme,
) -> ui::Control {
    ui::control(id, Role::Button, label, t)
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(28.))
        .px(px(8.))
        .rounded(px(7.))
        .text_size(px(13.))
        .text_color(c(t.t1))
        .hover(|s| ui::paint(s, t.hover()))
        .children(key.map(|(k, shown)| ui::kbd(k, t).when(!shown, |d| d.invisible())))
        .child(label)
}

/// What a failed agent failed on, from the last rows of its screen: the newest row that reads as
/// an error (an API drop, a timeout), else the newest row with words; none for a blank screen.
/// Terminal frame rows (box edges, the prompt) are never words.
pub(crate) fn failure_line(rows: &[String]) -> Option<String> {
    const ERROR: [&str; 9] = [
        "error",
        "failed",
        "failure",
        "overloaded",
        "timed out",
        "timeout",
        "disconnect",
        "connection",
        "refused",
    ];
    // A frame row (box edges, the prompt) has no letter or digit: it is never words.
    let words: Vec<String> = rows
        .iter()
        .filter(|r| r.chars().any(char::is_alphanumeric))
        .map(|r| {
            r.trim_start_matches(|ch: char| !ch.is_alphanumeric())
                .trim_end_matches(|ch: char| {
                    ch.is_whitespace() || (!ch.is_alphanumeric() && !ch.is_ascii_punctuation())
                })
                .to_string()
        })
        .collect();
    let tail = &words[words.len().saturating_sub(30)..];
    tail.iter()
        .rev()
        .find(|r| {
            let low = r.to_lowercase();
            ERROR.iter().any(|w| low.contains(w))
        })
        .or_else(|| tail.last())
        .cloned()
}

/// A screen's rows as the agent drew them, light on the terminal's dark: a question's context,
/// a failed agent's last rows. Every row whole, wrapping.
pub(crate) fn screen_box(lines: &[String]) -> gpui::Div {
    div()
        .p(px(10.))
        .rounded(px(8.))
        .bg(c(crate::theme::TERMINAL_BG))
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .text_color(c(crate::theme::DARK.t1))
        .children(
            lines
                .iter()
                .map(|l| div().whitespace_normal().min_h(px(15.)).child(l.clone())),
        )
}

/// A card's name for its debug selector.
/// The hold bar's second line under "Sent.": what went, to whom, and how long Undo has, kept
/// quiet beside the rest.
fn bar_detail(label: &str, who: &str, others: usize, left: usize) -> String {
    match others {
        0 => format!("\"{label}\" to {who}, {left} s to undo"),
        n => format!("\"{label}\" to {who}, and {n} more, {left} s to undo"),
    }
}

fn slot_name(slot: &Slot) -> String {
    match slot {
        Slot::Agent(terminal) => format!("t{terminal}"),
        Slot::Card(card) => card.clone(),
    }
}

/// A row's shape while the list is still to come: no words, no spinner.
pub(crate) fn skeleton(n: usize, t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("skeleton", n as u64))
        .role(Role::Status)
        .aria_label("Loading agents")
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(46.))
        .px(px(8.))
        .child(div().size(px(12.)).rounded_full().bg(ca(t.fill2)))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().h(px(10.)).w(px(220.)).rounded(px(5.)).bg(ca(t.fill2)))
                .child(div().h(px(8.)).w(px(140.)).rounded(px(4.)).bg(ca(t.fill))),
        )
}

/// Put a card away unanswered: held like an answer, so it can be undone.
impl Desk {
    pub(crate) fn put_away(&mut self, card: &str, window: &mut Window, cx: &mut Context<Self>) {
        let pick = Pick::PutAway {
            card: card.to_string(),
        };
        self.hold_card(card, pick, "Put away".into(), window, cx);
    }

    /// Ask each agent that waits for words (a Reply item) for its newest message, once per stop:
    /// its card says what it said rather than only that it ended its turn.
    pub(crate) fn ask_last_words(&mut self) {
        let wanted: Vec<(TerminalStream, Option<String>)> = self
            .model
            .rows
            .iter()
            .filter(|r| waits_for_words(r))
            .filter(|r| {
                self.last_words
                    .get(&r.terminal)
                    .is_none_or(|(stop, _)| *stop != r.stop)
            })
            .map(|r| (r.terminal, r.stop.clone()))
            .collect();
        for (terminal, stop) in wanted {
            // Asked: nothing to show until it answers, and not asked again for this stop.
            self.last_words.insert(terminal, (stop, String::new()));
            self.ask(ControlRequest::Messages {
                id: format!("{WORDS}{terminal}"),
                terminal,
                skip: 0,
                limit: 40,
                revision: None,
            });
        }
    }

    /// Take in an answer to `ask_last_words` or to Done; false for any other.
    pub(crate) fn words_came(
        &mut self,
        answer: &qoop_runtime::control::ControlResponse,
        cx: &mut Context<Self>,
    ) -> bool {
        use qoop_runtime::control::ControlResponse;
        let id = answer.request_id();
        if let Some(terminal) = id.strip_prefix(WORDS).and_then(|t| t.parse::<u32>().ok()) {
            if let ControlResponse::Messages { items, .. } = answer {
                let newest = items.iter().rev().find_map(|i| match i {
                    qoop_parsed::Item::Agent { text, .. } if !text.trim().is_empty() => {
                        Some(text.trim().to_string())
                    }
                    _ => None,
                });
                if let (Some(text), Some(entry)) = (newest, self.last_words.get_mut(&terminal)) {
                    entry.1 = text;
                    cx.notify();
                }
            }
            // A refusal (no session file, an older daemon) leaves the card's own sentence.
            return true;
        }
        if let Some(terminal) = id.strip_prefix(DONE).and_then(|t| t.parse::<u32>().ok()) {
            if let ControlResponse::Failed { reason, .. } = answer {
                let machine = self
                    .model
                    .row(terminal)
                    .and_then(|r| self.model.space(r.workspace))
                    .map_or_else(|| "This Mac".to_string(), state::machine_name);
                let said = if qoop_runtime::control::too_old_for(reason, Some("PutAway")) {
                    format!("Update qoop on {machine} to use Done.")
                } else {
                    format!("Done did not reach {machine}: {reason}")
                };
                self.done_said.insert(terminal, said);
                cx.notify();
            }
            return true;
        }
        false
    }

    /// Done on a Reply item: the daemon puts this wait away until the agent's next turn end or
    /// an open question; the task is untouched. The item leaves every Inbox on the next listing.
    pub(crate) fn done_waiting(&mut self, terminal: TerminalStream, cx: &mut Context<Self>) {
        let stop = self.model.row(terminal).and_then(|r| r.stop.clone());
        self.done_said.remove(&terminal);
        self.ask(ControlRequest::PutAway {
            id: format!("{DONE}{terminal}"),
            terminal,
            stop,
        });
        cx.notify();
    }
}

/// The ids of `ask_last_words`' and Done's requests, followed by the terminal.
const WORDS: &str = "last-words-";
const DONE: &str = "put-away-";

/// A row the Inbox lists as a Reply: it needs the person, with no dialog up (its task waits on
/// them, or a card), as `qoop_tui::inbox` decides it.
fn waits_for_words(row: &AgentRow) -> bool {
    row.agent
        && row.status.as_deref() == Some("blocked")
        && row.menu.is_none()
        && row.state != "blocked"
}

/// The computer a card is from: its agent's space's, else the one its agent key names (`cdev` for
/// `cdev/T46`), else This Mac, where a card about no remote agent is kept.
fn card_machine(space: Option<&WorkspaceRow>, card: Option<&AskInfo>) -> String {
    space.map(state::machine_name).unwrap_or_else(|| {
        card.and_then(|c| qoop_runtime::asks::remote_of(c.agent.as_deref()?))
            .unwrap_or("This Mac")
            .to_string()
    })
}

/// What a card names as its agent when this window has no row for it: the handle qass wrote on a
/// remote's card (its key is a number on another machine), the agent's key on this Mac's, else qass.
fn unresolved_title(card: Option<&AskInfo>) -> String {
    let Some(card) = card else {
        return "qass".to_string();
    };
    match card.agent.as_deref() {
        Some(agent) if qoop_runtime::asks::remote_of(agent).is_some() => card.body.handle.clone(),
        Some(agent) => agent.to_string(),
        None => "qass".to_string(),
    }
}

/// How many of a failed agent's last rows its card shows.
const FAILED_ROWS: usize = 6;

/// The id of a failed agent's `Scrollback`, followed by the terminal.
const FAILED: &str = "failed-rows-";

impl Desk {
    /// Whether Try again can type into `terminal` now, as a held reply is typed: only into an
    /// agent still failed, over a fresh link to a computer reached, and once per failure.
    pub(crate) fn again(&self, terminal: TerminalStream) -> Again {
        let Some(row) = self.model.row(terminal) else {
            return Again::Off("It has gone.".into());
        };
        if Kind::of(row) != Kind::Status(Status::Failed) {
            return Again::Off("It is no longer failed.".into());
        }
        if !self.connected || !self.fresh {
            return Again::Off("qoop is connecting again, so nothing can be typed now.".into());
        }
        if self.as_of(row.workspace).is_some() {
            let machine = self
                .model
                .space(row.workspace)
                .map_or_else(|| "Its computer".to_string(), state::machine_name);
            return Again::Off(format!(
                "{machine} is not reached, so nothing can be typed."
            ));
        }
        // Sent for this failure: it has not acted since.
        let sent = matches!(
            self.said.get(&Slot::Agent(terminal)),
            Some(Said::Sent { label, at })
                if label == AGAIN && row.last_active_at_unix.is_none_or(|acted| acted <= *at)
        );
        if sent { Again::Sent } else { Again::Ready }
    }

    /// Try again on a failed agent: `continue` and Enter typed into it, as a reply is (no
    /// restart exists). Nothing unless [`Self::again`] says it is ready.
    pub(crate) fn try_again(&mut self, terminal: TerminalStream) {
        if self.again(terminal) != Again::Ready {
            return;
        }
        let _ = self.up.send(Up::Paste(terminal, AGAIN.as_bytes().to_vec()));
        let _ = self.up.send(Up::Input(terminal, b"\r".to_vec()));
        self.said.insert(
            Slot::Agent(terminal),
            Said::Sent {
                label: AGAIN.into(),
                at: crate::app::unix_now(),
            },
        );
    }

    /// Ask each failed agent for its last rows, once per thing it did: the Inbox's Failed card
    /// shows them. One asked and not answered is not asked again until a new connection or a refusal
    /// forgets it ([`Self::failed_rows_forget`], [`Self::failed_rows_came`]).
    pub(crate) fn ask_failed_rows(&mut self) {
        let wanted: Vec<(TerminalStream, Option<i64>)> = self
            .model
            .rows
            .iter()
            .filter(|r| Kind::of(r) == Kind::Status(Status::Failed))
            .filter(|r| {
                let asked = self.failed_asked.get(&r.terminal);
                let read = self.failed_rows.get(&r.terminal).map(|(at, _)| at);
                asked != Some(&r.last_active_at_unix) && read != Some(&r.last_active_at_unix)
            })
            .map(|r| (r.terminal, r.last_active_at_unix))
            .collect();
        for (terminal, at) in wanted {
            self.failed_asked.insert(terminal, at);
            self.ask(ControlRequest::Scrollback {
                id: format!("{FAILED}{terminal}"),
                terminal,
                up: FAILED_ROWS * 2,
                rows: FAILED_ROWS * 2,
            });
        }
    }

    /// A new connection: a `Scrollback` out went with the old one and is never answered, so
    /// what was asked is asked again.
    pub(crate) fn failed_rows_forget(&mut self) {
        self.failed_asked.clear();
    }

    /// Take in a failed agent's last rows, or its refusal (asked again on the next listing);
    /// false for any other answer.
    pub(crate) fn failed_rows_came(&mut self, answer: &ControlResponse) -> bool {
        let Some(terminal) = answer
            .request_id()
            .strip_prefix(FAILED)
            .and_then(|t| t.parse::<u32>().ok())
        else {
            return false;
        };
        let asked = self.failed_asked.remove(&terminal);
        let ControlResponse::Scrollback { lines, .. } = answer else {
            return true;
        };
        // The rows under the last one written are the prompt's blank screen, not its words.
        let end = lines
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .map_or(0, |at| at + 1);
        let rows = lines[end.saturating_sub(FAILED_ROWS)..end]
            .iter()
            .map(|l| l.trim_end().to_string())
            .collect();
        if let Some(at) = asked {
            self.failed_rows.insert(terminal, (at, rows));
        }
        true
    }
}

/// What Try again types into a failed agent.
const AGAIN: &str = "continue";

/// Whether Try again can go now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Again {
    Ready,
    /// Sent for this failure: the card's Sent line says so, and it is not sent twice.
    Sent,
    /// Not now, and why.
    Off(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bar says what went and that Undo is open, with the time left as a quiet tail.
    #[test]
    fn the_hold_bar_detail_names_what_went_to_whom_and_the_time_to_undo() {
        assert_eq!(
            bar_detail("Run it", "acme-web/Coupons", 0, 3),
            "\"Run it\" to acme-web/Coupons, 3 s to undo"
        );
        assert_eq!(
            bar_detail("Yes", "api/Orders", 2, 1),
            "\"Yes\" to api/Orders, and 2 more, 1 s to undo"
        );
    }

    #[test]
    fn failure_line_is_the_newest_error_row_else_the_last_words() {
        let rows = |v: &[&str]| v.iter().map(|r| (*r).to_string()).collect::<Vec<_>>();
        assert_eq!(
            failure_line(&rows(&[
                "⏺ Reading logs",
                "  ⎿  API Error: Connection error.",
                "",
                "Retrying",
                "╭────╮",
                "│ >  │",
                "╰────╯"
            ])),
            Some("API Error: Connection error.".into())
        );
        assert_eq!(
            failure_line(&rows(&["", "Done with the plan", "-----"])),
            Some("Done with the plan".into())
        );
        assert_eq!(failure_line(&rows(&["", "  ", "+--+"])), None);
    }

    fn card(agent: Option<&str>) -> AskInfo {
        serde_json::from_value(serde_json::json!({
            "card": "E7", "agent": agent, "status": "open", "opened_at": 1000,
            "body": {
                "handle": "runnercap", "urgency": "later", "doing": "checking the disk",
                "why": "it is nearly full", "asks": "Clear the cache?",
                "options": [{"key": "a", "label": "Clear", "reason": "safe", "words": "clear it"}],
            },
        }))
        .expect("card")
    }

    /// A card about `cdev/T46` that this window has no row for (the remote is down, or its
    /// spaces are not listed yet) is from `cdev`, never from the Mac that stores the card, and
    /// is named by what qass wrote, not by the raw key.
    #[test]
    fn a_remote_card_without_a_row_is_from_its_remote() {
        let remote = card(Some("cdev/T46"));
        assert_eq!(card_machine(None, Some(&remote)), "cdev");
        assert_eq!(unresolved_title(Some(&remote)), "runnercap");
        // The agent's space, when listed, names the machine.
        let space = state::tests::space((1 << 40) | 2, "devbox:main");
        assert_eq!(card_machine(Some(&space), Some(&remote)), "devbox");
        // A card of this Mac's keeps its words.
        let local = card(Some("T5"));
        assert_eq!(card_machine(None, Some(&local)), "This Mac");
        assert_eq!(unresolved_title(Some(&local)), "T5");
        assert_eq!(card_machine(None, None), "This Mac");
        assert_eq!(unresolved_title(None), "qass");
    }
}
