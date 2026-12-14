//! The column's lists under its head: the Agents strip (Spaces or Priority, and a new space),
//! the state filter, and the spaces with their agents, newest first. Each agent is one line:
//! its title, then its state's mark (and a waiting one's age); the rest is in its name.
//!
//! The hold: while the pointer is over the column, or the keyboard drives inside it, the rows
//! drawn stay where they are. Only the person's own changes (a fold, a rename, a new space, an
//! agent they started) go into the held rows at once; everything else waits for the hold to
//! end, and new rows are counted at the foot instead of drawn.
//!
//! A space's heading folds it, renames it in place (a click on its name), starts an agent in
//! it (`+`) and opens its menu (`...`). New space opens a field under the strip; an empty name
//! takes the numbered name `ctrl-a w` would give (`qoop_tui::run::space_name_after`).

use std::collections::{BTreeSet, HashMap};

use gpui::{
    AnyElement, Context, ElementId, Entity, FocusHandle, FontWeight, Role, Transformation, Window,
    deferred, div, percentage, prelude::*, px,
};
use qoop_runtime::control::{ControlRequest, ControlResponse};
use qoop_tui::inbox::Inbox;

use crate::app::{Desk, Page};
use crate::field::Field;
use crate::link;
use crate::state::{self, Entry, Kind, SideView, StateTab};
use crate::theme::{Theme, c, ca};
use crate::ui::{self, Icon};

/// The gap between two words of an agent row: one space of DM Sans at 13 px (3.46 px,
/// measured with the shot harness's text system).
pub(crate) const WORD_GAP: f32 = 3.5;

/// A write to the spaces nobody answered is given up after this many seconds (the Board's).
const SPACE_WAIT: i64 = 30;

/// One block of the agent list: a space and its agents (Spaces), or every agent (Priority).
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub space: Option<i64>,
    /// The computer it is on: its blocks are drawn under that computer's heading.
    pub machine: usize,
    /// The space's name as its heading draws it.
    pub name: String,
    pub open: bool,
    /// Its agents on the filter's list, in the order drawn.
    pub rows: Vec<u32>,
}

/// What the column's lists draw: worked out from the live lists, or kept whole while held.
/// ponytail: what is drawn while held can be up to one hover old, and a click on a dimmed row
/// does nothing; a row's own state (its mark, age and word) is always the live one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawn {
    pub blocks: Vec<Block>,
    /// Each agent row's title as drawn: one renamed elsewhere keeps it while held.
    pub titles: HashMap<u32, String>,
}

impl Drawn {
    fn has_row(&self, terminal: u32) -> bool {
        self.blocks.iter().any(|b| b.rows.contains(&terminal))
    }
}

/// What each space holds, counted once per draw of the column: its agents' states, each with
/// whether it is on the filter's list, and its shells, and each agent by its terminal. A
/// computer holds what its spaces do.
#[derive(Default)]
pub(crate) struct Tally<'a> {
    by_terminal: HashMap<u32, Entry<'a>>,
    agents: HashMap<i64, Vec<(Kind, bool)>>,
    shells: HashMap<i64, usize>,
}

impl Tally<'_> {
    fn of_space(&self, space: i64) -> &[(Kind, bool)] {
        self.agents.get(&space).map_or(&[], Vec::as_slice)
    }

    fn shells_of(&self, space: i64) -> usize {
        self.shells.get(&space).copied().unwrap_or(0)
    }

    /// Computer `m`'s agents and shells.
    fn machine(&self, m: usize) -> (usize, usize) {
        let on = |space: &&i64| state::machine_of(**space) == m;
        let agents = self
            .agents
            .iter()
            .filter(|(s, _)| on(s))
            .map(|(_, a)| a.len());
        let shells = self.shells.iter().filter(|(s, _)| on(s)).map(|(_, n)| *n);
        (agents.sum(), shells.sum())
    }
}

/// What a space field writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditFor {
    Rename(i64),
    New,
    /// The name of the conversation in this terminal, in the agent page.
    Agent(u32),
}

/// The rename field in a space's heading, the new-space field under the strip, or the agent
/// page's rename field.
pub struct SpaceEdit {
    pub target: EditFor,
    pub field: Entity<Field>,
    /// "Renaming", a refusal's reason, no answer: one line under the field.
    pub said: Option<String>,
    /// A write of it was answered: it closes once the spaces are read again.
    pub done: bool,
    /// A click anywhere else ends the field (`Desk::space_edit_left`).
    pub _blur: gpui::Subscription,
}

/// A space heading's menu, open, and the item the keys are on.
pub struct SpaceMenu {
    pub space: i64,
    pub at: usize,
}

/// The menu's items, in order.
const MENU: [&str; 4] = ["New agent in", "Rename", "New space", "Fold"];

impl Desk {
    /// The new spaces asked for and not yet listed: the writes out, and the ones made whose
    /// space the list does not show yet (between `WorkspaceCreated` and the spaces' answer).
    pub(crate) fn creating(&self) -> usize {
        let out = self
            .space_writes
            .values()
            .filter(|(target, _)| *target == EditFor::New)
            .count();
        let unlisted = self
            .made
            .iter()
            .filter(|id| !self.model.spaces.iter().any(|w| w.id == **id))
            .count();
        out + unlisted
    }

    /// The numbered name an empty new space takes: what `ctrl-a w` makes, the new spaces
    /// already asked for counted.
    pub(crate) fn next_space_name(&self) -> String {
        qoop_tui::run::space_name_after(&self.model.spaces, None, self.creating())
    }

    /// The kind an agent of the list sorts by in the Priority view.
    fn rank_of(&self, terminal: u32) -> u8 {
        self.model
            .agents()
            .into_iter()
            .find(|e| e.terminal() == terminal)
            .map_or(Kind::Sleeping.rank(), |e| e.kind().rank())
    }

    /// `terminal` at the top of `block`: of its space, or of its state's group in Priority.
    fn place_own(&self, block: &mut Block, terminal: u32) {
        block.rows.retain(|t| *t != terminal);
        let at = match block.space {
            Some(_) => 0,
            None => {
                let rank = self.rank_of(terminal);
                block
                    .rows
                    .iter()
                    .position(|t| self.rank_of(*t) >= rank)
                    .unwrap_or(block.rows.len())
            }
        };
        block.rows.insert(at, terminal);
    }

    /// What the column draws now from the live lists.
    pub(crate) fn live_column(&self, inbox: &Inbox) -> Drawn {
        let on_screen = match self.page {
            Page::Session(t) => Some(t),
            _ => None,
        };
        let waiting = inbox.terminals();
        let tab = self.side_filter;
        let mut titles = HashMap::new();
        let mut keep = |rows: Vec<Entry<'_>>| -> Vec<u32> {
            rows.into_iter()
                .filter(|e| state::in_filter(e, tab))
                .map(|e| {
                    titles.insert(e.terminal(), e.title());
                    e.terminal()
                })
                .collect()
        };
        let mut blocks: Vec<Block> = match self.side_view {
            SideView::Spaces => self
                .model
                .groups()
                .into_iter()
                .map(|g| {
                    let id = g.space.id;
                    let default = match tab {
                        StateTab::All => state::opens_by_default(&g, &waiting, on_screen),
                        _ => true,
                    };
                    let name = space_name(g.space);
                    let rows = keep(g.rows);
                    Block {
                        space: Some(id),
                        machine: state::machine_of(id),
                        name,
                        // A space with nothing on the list is folded, whatever was asked.
                        open: !rows.is_empty() && self.folds.get(&id).copied().unwrap_or(default),
                        rows,
                    }
                })
                .collect(),
            SideView::Priority => vec![Block {
                space: None,
                machine: 0,
                name: String::new(),
                open: true,
                rows: keep(self.model.priority()),
            }],
        };
        // This Mac first, then each other computer, each keeping its newest-first order.
        blocks.sort_by_key(|b| b.machine);
        // The agent the person just started is the newest, before the daemon stamps a time.
        if let Some(own) = self.own_new {
            let fresh = self
                .model
                .agents()
                .into_iter()
                .find(|e| e.terminal() == own)
                .is_some_and(|e| state::active_at(e).is_none());
            if fresh {
                for block in blocks.iter_mut().filter(|b| b.rows.contains(&own)) {
                    self.place_own(block, own);
                }
            }
        }
        Drawn { blocks, titles }
    }

    /// What the column draws: the held rows while held, else the live ones.
    pub(crate) fn drawn_column(&self, inbox: &Inbox) -> Drawn {
        self.held.clone().unwrap_or_else(|| self.live_column(inbox))
    }

    /// Before each frame: hold the column while the pointer is on it or the keyboard drives in
    /// it (a focus left there by a click holds nothing once the pointer leaves), let it go
    /// otherwise, and put the agent the person started into the held rows.
    pub(crate) fn update_hold(&mut self, inbox: &Inbox, window: &Window, cx: &gpui::App) {
        // The menu without the keys (⌘J, Tab, a click elsewhere took them) is closed.
        if self.space_menu.is_some() && !self.menu_has_keys(window) {
            self.drop_menu();
        }
        let keys = window.last_input_was_keyboard() && self.side_focus.contains_focused(window, cx);
        // The menu covers the column and blocks its hover: the pointer on it is on the column.
        let pointer = self.side_hovered || self.menu_hovered;
        // Nothing listed yet (the skeletons): nothing to hold.
        if !(pointer || keys) || !self.listed {
            self.held = None;
            return;
        }
        let mut held = self.held.take().unwrap_or_else(|| self.live_column(inbox));
        if let Some(own) = self.own_new.filter(|t| !held.has_row(*t))
            && let Some(entry) = self
                .model
                .agents()
                .into_iter()
                .find(|e| e.terminal() == own)
            && state::in_filter(&entry, self.side_filter)
        {
            let space = entry.workspace();
            let title = entry.title();
            if let Some(block) = held
                .blocks
                .iter_mut()
                .find(|b| b.space.is_none_or(|s| s == space))
            {
                self.place_own(block, own);
                block.open = true;
                held.titles.insert(own, title);
            }
        }
        self.held = Some(held);
    }

    /// The person's fold of a space: at once, in the held rows too. A space with nothing on
    /// the list (empty, or filtered out) has nothing to open: no choice is kept for it.
    pub(crate) fn toggle_fold(&mut self, space: i64, cx: &mut Context<Self>) {
        let inbox = self.inbox();
        let live = self.live_column(&inbox);
        let drawn = self.held.as_ref().unwrap_or(&live);
        let Some(block) = drawn.blocks.iter().find(|b| b.space == Some(space)) else {
            return;
        };
        let has_rows = |d: &Drawn| {
            d.blocks
                .iter()
                .any(|b| b.space == Some(space) && !b.rows.is_empty())
        };
        if !has_rows(drawn) && !has_rows(&live) {
            return;
        }
        let open = block.open;
        self.folds.insert(space, !open);
        if let Some(held) = self.held.as_mut()
            && let Some(block) = held.blocks.iter_mut().find(|b| b.space == Some(space))
        {
            block.open = !open;
            if block.open
                && let Some(now) = live.blocks.iter().find(|b| b.space == Some(space))
            {
                block.rows = now.rows.clone();
                for t in &now.rows {
                    if let Some(title) = live.titles.get(t) {
                        held.titles.insert(*t, title.clone());
                    }
                }
            }
        }
        cx.notify();
    }

    /// A filter tab or the order switched: the whole list is drawn again from the live lists.
    fn set_list(&mut self, view: SideView, tab: StateTab, cx: &mut Context<Self>) {
        self.side_view = view;
        self.side_filter = tab;
        // The frame takes a fresh hold of what it now shows.
        self.held = None;
        cx.notify();
    }

    /// The spaces came again: the person's renames and new spaces go into the held rows, and a
    /// field whose write was answered closes now that the list shows it.
    pub(crate) fn spaces_came(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut held) = self.held.take() {
            let inbox = self.inbox();
            let live = self.live_column(&inbox);
            for block in &mut held.blocks {
                if let Some(id) = block.space.filter(|id| self.renamed.contains(id))
                    && let Some(now) = live.blocks.iter().find(|b| b.space == Some(id))
                {
                    block.name = now.name.clone();
                }
            }
            for id in &self.made {
                let shown = held.blocks.iter().any(|b| b.space == Some(*id));
                if let (false, Some(now)) =
                    (shown, live.blocks.iter().find(|b| b.space == Some(*id)))
                {
                    // An empty space has no activity: last, folded.
                    held.blocks.push(Block {
                        open: false,
                        ..now.clone()
                    });
                }
            }
            // Kept under its computer's heading, as the live column sorts.
            held.blocks.sort_by_key(|b| b.machine);
            self.held = Some(held);
        }
        self.renamed.clear();
        // A space made counts toward the next number until the list has it.
        let spaces = &self.model.spaces;
        self.made.retain(|id| !spaces.iter().any(|w| w.id == *id));
        let finished = self.space_edit.as_ref().is_some_and(|e| {
            e.done
                && !self
                    .space_writes
                    .values()
                    .any(|(target, _)| *target == e.target)
        });
        if finished {
            self.close_space_edit(window, cx);
        }
        self.refresh_placeholder(cx);
    }

    /// An answer to a space write. True when it was one.
    pub(crate) fn space_answered(
        &mut self,
        answer: &ControlResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((target, _)) = self.space_writes.remove(answer.request_id()) else {
            return false;
        };
        let ours = self.space_edit.as_ref().is_some_and(|e| e.target == target);
        match answer {
            ControlResponse::Failed { reason, .. } => {
                if ours && let Some(edit) = self.space_edit.as_mut() {
                    edit.said = Some(match target {
                        // A conversation's refusal read as a sentence.
                        EditFor::Agent(_) => capital_first(reason),
                        _ => reason.clone(),
                    });
                }
            }
            other => {
                // A conversation's name is in the agent rows, which the daemon announces: the field
                // closes on the answer, and a held row shows the live title again.
                if let EditFor::Agent(terminal) = target {
                    if let Some(held) = self.held.as_mut() {
                        held.titles.remove(&terminal);
                    }
                    if ours {
                        self.close_space_edit(window, cx);
                    }
                    cx.notify();
                    return true;
                }
                match (other, target) {
                    (ControlResponse::WorkspaceCreated { workspace, .. }, _) => {
                        self.made.push(*workspace)
                    }
                    (_, EditFor::Rename(space)) => {
                        self.renamed.insert(space);
                    }
                    _ => {}
                }
                if ours && let Some(edit) = self.space_edit.as_mut() {
                    edit.done = true;
                }
                self.ask(ControlRequest::ListWorkspaces {
                    id: link::fresh_id("spaces"),
                });
            }
        }
        self.refresh_placeholder(cx);
        cx.notify();
        true
    }

    /// Space writes nobody answered for [`SPACE_WAIT`] seconds are given up, and the field
    /// says so; `now` `None` is the link gone, which takes every write with it. True when the
    /// column changed.
    pub(crate) fn space_writes_lost(&mut self, now: Option<i64>, cx: &mut Context<Self>) -> bool {
        let before = self.space_writes.len();
        let mut lost = Vec::new();
        self.space_writes.retain(|_, (target, at)| {
            let keep = now.is_some_and(|now| now - *at < SPACE_WAIT);
            if !keep {
                lost.push(*target);
            }
            keep
        });
        if let Some(edit) = self.space_edit.as_mut()
            && lost.contains(&edit.target)
        {
            let machine = match edit.target {
                EditFor::Rename(id) => self
                    .model
                    .space(id)
                    .map_or_else(|| "This Mac".to_string(), state::machine_name),
                EditFor::New => "This Mac".to_string(),
                EditFor::Agent(terminal) => self
                    .model
                    .row(terminal)
                    .and_then(|r| self.model.space(r.workspace))
                    .map_or_else(|| "This Mac".to_string(), state::machine_name),
            };
            edit.said = Some(format!("No answer from {machine}. Try again."));
        }
        let changed = self.space_writes.len() != before;
        if changed {
            self.refresh_placeholder(cx);
        }
        changed
    }

    /// The new-space field shows the numbered name an empty Enter makes.
    fn refresh_placeholder(&self, cx: &mut Context<Self>) {
        if let Some(edit) = self
            .space_edit
            .as_ref()
            .filter(|e| e.target == EditFor::New)
        {
            let name = self.next_space_name();
            edit.field.update(cx, |f, cx| {
                f.placeholder = name.into();
                cx.notify();
            });
        }
    }

    /// Open the rename field in `space`'s heading, its name selected.
    pub(crate) fn open_rename(&mut self, space: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.model.space(space) else {
            return;
        };
        let name = state::short_space(row);
        let field = cx.new(|cx| {
            let mut f = Field::new(&name, cx);
            f.label = Some(format!("New name for {name}").into());
            f.set_text(&name);
            f.select_all();
            f
        });
        self.open_space_edit(EditFor::Rename(space), field, window, cx);
    }

    /// Open the rename field of the agent page for the conversation in `terminal`, its name
    /// selected. Empty gives the conversation its agent's own title back.
    pub(crate) fn open_agent_rename(
        &mut self,
        terminal: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.model.row(terminal) else {
            return;
        };
        let name = state::title_of(row);
        let field = cx.new(|cx| {
            let mut f = Field::new("Empty gives it its own title back", cx);
            f.label = Some(format!("New name for {name}").into());
            f.set_text(&name);
            f.select_all();
            f
        });
        self.open_space_edit(EditFor::Agent(terminal), field, window, cx);
    }

    /// Open the new-space field under the strip, its placeholder the name an empty Enter makes.
    pub(crate) fn open_new_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.next_space_name();
        let field = cx.new(|cx| {
            let mut f = Field::new(&name, cx);
            f.label = Some("Name of the new space".into());
            f
        });
        self.open_space_edit(EditFor::New, field, window, cx);
    }

    fn open_space_edit(
        &mut self,
        target: EditFor,
        field: Entity<Field>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        let focus = field.read(cx).focus.clone();
        let blur = cx.on_blur(&focus, window, |this, window, cx| {
            this.space_edit_left(window, cx)
        });
        self.space_menu = None;
        self.space_edit = Some(SpaceEdit {
            target,
            field,
            said: None,
            done: false,
            _blur: blur,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    /// A space's name control's focus handle, kept from frame to frame.
    pub(crate) fn name_handle(&self, space: i64, cx: &mut Context<Self>) -> FocusHandle {
        self.name_focus
            .borrow_mut()
            .entry(space)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Close the space field, the keys on the space's name (a rename) or the strip's `+` (a
    /// new space), drawn again in place of the field from the next frame.
    pub(crate) fn close_space_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.space_edit.take()
            // Left by a click elsewhere meanwhile: the keys stay where that click put them.
            && edit.field.read(cx).focus.is_focused(window)
        {
            let to = match edit.target {
                EditFor::Rename(space) => self.name_handle(space, cx),
                EditFor::New => self.new_space_focus.clone(),
                EditFor::Agent(_) => self.rename_focus.clone(),
            };
            window.focus(&to, cx);
        }
        cx.notify();
    }

    /// The keys left a space field (a click elsewhere): a new name typed is written, as Enter
    /// would; nothing typed, or the same name, closes it, as Escape would. A write already out
    /// keeps the field until it is answered.
    fn space_edit_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The window going to the back is no click elsewhere: the field waits for the person.
        if !window.is_window_active() {
            return;
        }
        let Some(edit) = self.space_edit.as_ref() else {
            return;
        };
        // Written already: kept while the write is out, then closed (never written twice).
        if edit.said.is_some() {
            let out = self.space_writes.values().any(|(t, _)| *t == edit.target);
            if !out {
                self.space_edit = None;
                cx.notify();
            }
            return;
        }
        let typed = edit.field.read(cx).text.trim().to_string();
        let same = match edit.target {
            EditFor::Rename(space) => self
                .model
                .space(space)
                .is_some_and(|w| state::short_space(w) == typed),
            EditFor::New => false,
            EditFor::Agent(terminal) => self
                .model
                .row(terminal)
                .is_some_and(|r| state::title_of(r) == typed),
        };
        if typed.is_empty() || same {
            // The keys stay where the click put them.
            self.space_edit = None;
            cx.notify();
        } else {
            self.submit_space_edit(cx);
        }
    }

    /// Enter in a space field: the name trimmed, written. An empty rename is not sent; an
    /// empty new space takes the numbered name the field shows.
    fn submit_space_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.space_edit.as_ref() else {
            return;
        };
        let target = edit.target;
        let typed = edit.field.read(cx).text.trim().to_string();
        let out = self.space_writes.values().any(|(t, _)| *t == target);
        let (request, said) = match target {
            EditFor::Rename(space) => {
                if typed.is_empty() {
                    self.space_said("A space needs a name.");
                    cx.notify();
                    return;
                }
                if out {
                    return;
                }
                (
                    ControlRequest::RenameWorkspace {
                        id: link::fresh_id("rename"),
                        workspace: space,
                        name: typed,
                    },
                    "Renaming",
                )
            }
            EditFor::Agent(terminal) => {
                if out {
                    return;
                }
                // The name it has: sent as it is, it would only pin the agent's own title.
                let same = self
                    .model
                    .row(terminal)
                    .is_some_and(|r| state::title_of(r) == typed);
                if same {
                    self.space_edit = None;
                    cx.notify();
                    return;
                }
                (
                    ControlRequest::RenameSession {
                        id: link::fresh_id("rename"),
                        terminal,
                        // Empty gives the conversation its agent's own title back.
                        title: Some(typed).filter(|t| !t.is_empty()),
                    },
                    "Renaming",
                )
            }
            EditFor::New => {
                // A typed name goes once; empty Enters each make the next number.
                if out && !typed.is_empty() {
                    return;
                }
                let name = if typed.is_empty() {
                    self.next_space_name()
                } else {
                    typed
                };
                (
                    ControlRequest::CreateWorkspace {
                        id: link::fresh_id("space"),
                        name,
                    },
                    "Making the space",
                )
            }
        };
        self.space_writes.insert(
            request.request_id().to_string(),
            (target, crate::app::unix_now()),
        );
        self.ask(request);
        self.space_said(said);
        self.refresh_placeholder(cx);
        cx.notify();
    }

    fn space_said(&mut self, said: &str) {
        if let Some(edit) = self.space_edit.as_mut() {
            edit.said = Some(said.to_string());
        }
    }

    /// Open `space`'s menu, the keys on its first item.
    fn open_menu(&mut self, space: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.space_menu = Some(SpaceMenu { space, at: 0 });
        window.focus(&self.menu_items[0], cx);
        cx.notify();
    }

    /// Whether the open menu has the keys: one of its items is focused. Anywhere else (the
    /// terminal after ⌘J, the next control after Tab) the keys are not the menu's.
    pub(crate) fn menu_has_keys(&self, window: &Window) -> bool {
        self.space_menu.is_some() && self.menu_items.iter().any(|h| h.is_focused(window))
    }

    /// The menu went out of the person's hands: closed with nothing more said.
    fn drop_menu(&mut self) {
        self.space_menu = None;
        // The pointer on the menu was on the column: it still is until it moves.
        if std::mem::take(&mut self.menu_hovered) {
            self.side_hovered = true;
        }
    }

    /// Close the menu, the keys back on its `...`.
    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.space_menu.as_ref() {
            let back = self.more_focus.borrow().get(&menu.space).cloned();
            self.drop_menu();
            if let Some(back) = back {
                window.focus(&back, cx);
            }
        }
        cx.notify();
    }

    /// Run the menu's item `at` for its space.
    fn run_menu(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(space) = self.space_menu.as_ref().map(|m| m.space) else {
            return;
        };
        self.drop_menu();
        match at {
            0 => self.new_work(Some(space), window, cx),
            1 => self.open_rename(space, window, cx),
            2 => self.open_new_space(window, cx),
            _ => {
                self.toggle_fold(space, cx);
                let back = self.more_focus.borrow().get(&space).cloned();
                if let Some(back) = back {
                    window.focus(&back, cx);
                }
            }
        }
        cx.notify();
    }

    /// Enter, Escape and the arrows in a space field and the open menu, before the window's
    /// own keys (an Escape there leaves the field, never the Inbox; a digit is typed, never an
    /// answer). True when taken.
    pub(crate) fn column_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.menu_has_keys(window)
            && let Some(menu) = self.space_menu.as_mut()
        {
            let at = menu.at;
            match key {
                // The item takes the focus, so a screen reader says it.
                "up" | "down" => {
                    let n = MENU.len();
                    menu.at = if key == "up" {
                        (at + n - 1) % n
                    } else {
                        (at + 1) % n
                    };
                    let to = self.menu_items[menu.at].clone();
                    window.focus(&to, cx);
                }
                "enter" | "space" => self.run_menu(at, window, cx),
                "escape" => self.close_menu(window, cx),
                _ => return false,
            }
            cx.notify();
            return true;
        }
        let in_field = self
            .space_edit
            .as_ref()
            .is_some_and(|e| e.field.read(cx).focus.is_focused(window));
        if !in_field {
            return false;
        }
        match key {
            "enter" => self.submit_space_edit(cx),
            "escape" => self.close_space_edit(window, cx),
            _ => return false,
        }
        true
    }

    /// New rows the hold keeps back: counted at the foot, not drawn. Only what will show once
    /// let go: not the rows of a space that stays folded.
    pub(crate) fn held_back(&self, drawn: &Drawn, inbox: &Inbox) -> usize {
        if self.held.is_none() {
            return 0;
        }
        self.live_column(inbox)
            .blocks
            .iter()
            .filter(|b| b.open)
            .flat_map(|b| b.rows.iter())
            .filter(|t| !drawn.has_row(**t))
            .count()
    }

    /// The Agents strip, the filter, the new-space field, the list and its foot.
    pub(crate) fn agent_list(
        &self,
        drawn: &Drawn,
        inbox: &Inbox,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let agents = self.model.agents();
        let tally = self.tally_of(&agents);
        let tab = self.side_filter;
        let shown = agents.iter().filter(|e| state::in_filter(e, tab)).count();
        let fresh = self.held_back(drawn, inbox);
        let nothing = self.listed && agents.is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(self.strip(t, cx))
            .child(self.filter_row(&agents, t, cx))
            .when_some(
                self.space_edit
                    .as_ref()
                    .filter(|e| e.target == EditFor::New),
                |d, edit| d.child(self.edit_box(edit, t, cx)),
            )
            .when(!self.listed, |d| {
                d.children((0..4).map(|n| crate::inbox::skeleton(n, t)))
            })
            .when(nothing, |d| {
                d.child(
                    div()
                        .id("side-empty")
                        .px(px(10.))
                        .py(px(8.))
                        .text_size(px(12.5))
                        .text_color(c(t.t2))
                        .child("No agents yet. \u{2318}N starts one."),
                )
            })
            .children({
                // Spaces of other computers sit under their computer's heading, which folds them;
                // This Mac gets a heading too once another computer is listed. Every computer
                // listed gets its heading, one with no space drawn too (a computer not reached).
                let mut machines: BTreeSet<usize> = drawn
                    .blocks
                    .iter()
                    .filter(|b| b.space.is_some())
                    .map(|b| b.machine)
                    .collect();
                if self.side_view == SideView::Spaces {
                    machines.extend(
                        state::machines(&self.model.spaces)
                            .into_iter()
                            .map(|(m, _, _)| m),
                    );
                }
                let headed = machines.len() > 1;
                let mut out: Vec<AnyElement> = drawn
                    .blocks
                    .iter()
                    .filter(|b| b.space.is_none())
                    .map(|b| self.block(b, drawn, &tally, inbox, t, cx))
                    .collect();
                for m in machines {
                    if headed {
                        out.push(self.machine_heading(m, &tally, t, cx));
                    }
                    // Only a heading drawn can fold, or open again, its computer. A computer not
                    // reached keeps what the window last listed of it, greyed; one the window
                    // never reached has nothing listed to keep.
                    if headed && self.machine_folds.contains(&m)
                        || self.machine_state(m) == state::MachineState::NeverReached
                    {
                        continue;
                    }
                    for b in drawn
                        .blocks
                        .iter()
                        .filter(|b| b.space.is_some() && b.machine == m)
                    {
                        out.push(self.block(b, drawn, &tally, inbox, t, cx));
                    }
                }
                out
            })
            .when(self.listed && !nothing && tab != StateTab::All, |d| {
                d.child(self.filter_note(tab, shown, agents.len() - shown, t, cx))
            })
            .when(fresh > 0, |d| {
                d.child(
                    div()
                        .id("side-new")
                        .debug_selector(|| "side-new".to_string())
                        .role(Role::Status)
                        .px(px(10.))
                        .py(px(6.))
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .child(format!("{fresh} new, shown when you move away")),
                )
            })
            .into_any_element()
    }

    /// "Agents", the Spaces or Priority switch, and `+` for a new space.
    fn strip(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.side_view;
        let (word, other) = match view {
            SideView::Spaces => ("Spaces", SideView::Priority),
            SideView::Priority => ("Priority", SideView::Spaces),
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(10.))
            .pr(px(2.))
            .pt(px(12.))
            .pb(px(2.))
            .child(
                div()
                    .flex_1()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(t.t2))
                    .child("Agents"),
            )
            // One quiet switch: it names the order shown, a click shows the other.
            .child(
                ui::control(
                    "side-view",
                    Role::Button,
                    format!(
                        "Ordered by {}, show by {}",
                        word.to_lowercase(),
                        match other {
                            SideView::Spaces => "space",
                            SideView::Priority => "priority",
                        }
                    ),
                    t,
                )
                .debug_selector(|| "side-view".to_string())
                .h(px(22.))
                .px(px(7.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(px(11.5))
                .text_color(c(t.t2))
                .hover(|s| ui::paint(s, t.hover()))
                .child(word)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let tab = this.side_filter;
                    this.set_list(other, tab, cx);
                })),
            )
            .child(
                icon_button("side-new-space", "New space", Icon::Plus, t)
                    .track_focus(&self.new_space_focus)
                    .debug_selector(|| "side-new-space".to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.open_new_space(window, cx))),
            )
    }

    /// The state tabs: each its mark and count, the chosen one spelled out in its ink; the
    /// chosen one again goes back to all.
    fn filter_row(
        &self,
        agents: &[Entry<'_>],
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let chosen = self.side_filter;
        div()
            .id("side-filter")
            .role(Role::RadioGroup)
            .aria_label("Show agents")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(1.))
            .px(px(8.))
            .pb(px(4.))
            // Only the states some agent is in (and All, and the one chosen): no row of zeros.
            .children(StateTab::ORDER.into_iter().filter_map(|tab| {
                let n = agents.iter().filter(|e| state::in_filter(e, tab)).count();
                let on = tab == chosen;
                if n == 0 && !on && tab != StateTab::All {
                    return None;
                }
                let ink = match (tab, tab.kind()) {
                    (StateTab::All, _) => t.ink,
                    (StateTab::Saved, _) => t.saved_text,
                    (_, Some(kind)) => ui::word_ink(kind, t),
                    (_, None) => t.t1,
                };
                let mark = match (tab, tab.kind()) {
                    (StateTab::Saved, _) => Some(ui::dots_mark(&state::SAVED_DOTS, t.saved, 10.)),
                    (_, Some(kind)) => Some(ui::dots_mark(
                        &state::mark_dots(kind, None),
                        ui::mark_ink(kind, t),
                        10.,
                    )),
                    _ => None,
                };
                let id = tab.word();
                Some(
                    ui::control(
                        ("side-tab", tab as u64),
                        Role::RadioButton,
                        format!("{}, {}", tab.word(), state::count(n, "agent")),
                        t,
                    )
                    .debug_selector(move || format!("side-tab-{id}"))
                    .aria_toggled(ui::toggled(on))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(24.))
                    .px(px(4.))
                    .rounded(px(7.))
                    .text_size(px(12.))
                    .text_color(c(t.t1))
                    .when(on, |d| ui::picked(d, t))
                    .hover(|s| ui::paint(s, t.hover()))
                    .when_some(mark, |d, m| d.child(m))
                    .when(tab == StateTab::All || on, |d| {
                        d.child(div().text_color(c(ink)).child(tab.word()))
                    })
                    .child(
                        div()
                            .text_color(c(if n == 0 { t.t3 } else { t.t2 }))
                            .child(n.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = if on { StateTab::All } else { tab };
                        let view = this.side_view;
                        this.set_list(view, next, cx);
                    }))
                    .on_key_down(cx.listener(|_, e: &gpui::KeyDownEvent, window, cx| {
                        match e.keystroke.key.as_str() {
                            "left" => window.focus_prev(cx),
                            "right" => window.focus_next(cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .into_any_element(),
                )
            }))
    }

    /// Under a filtered list: what it shows and how many all shows besides.
    fn filter_note(
        &self,
        tab: StateTab,
        shown: usize,
        others: usize,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (head, tail) = filter_words(tab, shown, others);
        div()
            .id("side-filter-note")
            .debug_selector(|| "side-filter-note".to_string())
            .role(Role::Status)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(4.))
            .px(px(10.))
            .pt(px(8.))
            .text_size(px(12.))
            .text_color(c(t.t2))
            .child(head)
            .child(
                ui::link_button("side-filter-all", "all", t)
                    .debug_selector(|| "side-filter-all".to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let view = this.side_view;
                        this.set_list(view, StateTab::All, cx);
                    })),
            )
            .child(tail)
    }

    /// What computer `m`'s heading says after its name, and the line under it: "7 agents,
    /// 2 shells"; "not reached" and "since 15:16, ssh: ..." while it is not reached.
    pub(crate) fn machine_words(&self, m: usize, tally: &Tally) -> (String, Option<String>) {
        let (agents, shells) = tally.machine(m);
        let holds = state::holds(agents, shells);
        let reach = self.machine_state(m);
        let words = match reach {
            _ if state::unreached(reach) => "not reached".to_string(),
            state::MachineState::Parked => format!("{holds}, parked"),
            state::MachineState::Retrying => format!("{holds}, retrying"),
            _ => holds,
        };
        let below = state::down_line(
            reach,
            self.link_reasons.get(&m).map(String::as_str),
            self.zone,
        );
        (words, below)
    }

    /// Whether computer `m` offers Retry: not reached, and not This Mac (retried by starting
    /// qoop, the banner's) nor one behind it (it waits on This Mac): a retry of either reaches
    /// nothing.
    pub(crate) fn retry_offered(&self, m: usize) -> bool {
        let reach = self.machine_state(m);
        state::unreached(reach) && m != 0 && !matches!(reach, state::MachineState::Behind { .. })
    }

    /// A computer's heading over its spaces: its chevron, name, and what it holds ("7 agents,
    /// 2 shells"), a click folds or opens its spaces. One not reached reads "not reached",
    /// greyed, with Retry beside it and, under it, since when and why.
    fn machine_heading(
        &self,
        m: usize,
        tally: &Tally,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = state::machines(&self.model.spaces)
            .into_iter()
            .find(|(n, _, _)| *n == m)
            .map_or_else(|| format!("computer {m}"), |(_, name, _)| name);
        let (words, below) = self.machine_words(m, tally);
        let away = state::unreached(self.machine_state(m));
        let retry = self.retry_offered(m);
        let open = !self.machine_folds.contains(&m);
        let ink = if away { t.t3 } else { t.t1 };
        div()
            .id(("side-machine-box", m as u64))
            .flex()
            .flex_col()
            .mt(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        ui::control(
                            ("side-machine", m as u64),
                            Role::Button,
                            format!(
                                "{} {name}, {words}{}",
                                if open { "Fold" } else { "Open" },
                                below
                                    .as_ref()
                                    .map_or_else(String::new, |line| format!(" {line}"))
                            ),
                            t,
                        )
                        .debug_selector(move || format!("side-machine-{m}"))
                        .aria_expanded(open)
                        .flex_1()
                        .min_w_0()
                        .min_h(px(26.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(6.))
                        .rounded(px(6.))
                        .hover(|s| ui::paint(s, t.hover()))
                        .child({
                            let chevron = ui::icon(Icon::Chevron, 12., c(t.t3));
                            if open {
                                chevron
                                    .with_transformation(Transformation::rotate(percentage(0.25)))
                            } else {
                                chevron
                            }
                        })
                        .child(ui::icon(
                            Icon::Server,
                            13.,
                            c(if away { t.t3 } else { t.t2 }),
                        ))
                        .child(
                            div()
                                .debug_selector(move || format!("side-machine-name-{m}"))
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(ink))
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("side-holds-{m}"))
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(11.5))
                                .text_color(c(t.t3))
                                .child(words),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.machine_folds.remove(&m) {
                                this.machine_folds.insert(m);
                            }
                            cx.notify();
                        })),
                    )
                    .when(retry, |d| {
                        d.child(
                            ui::pill(("side-retry", m as u64), &format!("Retry {name}"), t)
                                .debug_selector(move || format!("side-retry-{m}"))
                                .flex_none()
                                .h(px(24.))
                                .px(px(10.))
                                .text_size(px(12.5))
                                .child("Retry")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.retry_machine(m);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            // Whole, wrapping: the error is never cut.
            .when_some(below, |d, line| {
                d.child(
                    div()
                        .debug_selector(move || format!("side-down-{m}"))
                        .pl(px(43.))
                        .pr(px(6.))
                        .whitespace_normal()
                        .text_size(px(11.5))
                        .text_color(c(t.t3))
                        .child(line),
                )
            })
            .into_any_element()
    }

    /// One block: a space's heading and, open, its agents; or the Priority list.
    fn block(
        &self,
        block: &Block,
        drawn: &Drawn,
        tally: &Tally,
        inbox: &Inbox,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = div().flex().flex_col().gap(px(1.)).when(block.open, |d| {
            d.children(block.rows.iter().map(|terminal| {
                let title = drawn.titles.get(terminal).cloned();
                match tally
                    .by_terminal
                    .get(terminal)
                    .filter(|e| state::in_filter(e, self.side_filter))
                {
                    Some(entry) => {
                        self.agent_row(*entry, title, block.space.is_none(), inbox, t, cx)
                    }
                    None => left_row(
                        format!("tree-row-{terminal}"),
                        title.unwrap_or_else(|| format!("tab {terminal}")),
                        self.left_word(tally.by_terminal.get(terminal).copied()),
                        t,
                    ),
                }
            }))
        });
        let Some(space) = block.space else {
            return rows.into_any_element();
        };
        div()
            .id(("side-group", space as u64))
            .flex()
            .flex_col()
            .child(self.heading(space, block, tally, t, cx))
            .child(rows)
            .into_any_element()
    }

    /// A space's heading: its fold, its name (renamed in place), its count, `+` and `...`.
    fn heading(
        &self,
        space: i64,
        block: &Block,
        tally: &Tally,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row = self.model.space(space);
        let of_space = tally.of_space(space);
        let matches = of_space.iter().filter(|(_, on)| *on).count();
        let as_of = self.as_of(space);
        // Off the filter, or of a computer not reached: greyed.
        let quiet = self.side_filter != StateTab::All && matches == 0 || as_of.is_some();
        let counted = self.heading_words(space, block.open, quiet, tally, t);
        let holds = state::holds(of_space.len(), tally.shells_of(space));
        let said = match &as_of {
            Some(when) => format!("{holds}, {when}"),
            None => holds,
        };
        let name = block.name.clone();
        let slot = row.map_or(0, state::space_slot);
        let open = block.open;
        let editing = self
            .space_edit
            .as_ref()
            .filter(|e| e.target == EditFor::Rename(space));
        let menu_open = self.space_menu.as_ref().is_some_and(|m| m.space == space);
        let more_focus = self
            .more_focus
            .borrow_mut()
            .entry(space)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let name_focus = self.name_handle(space, cx);
        div()
            .id(("side-space", space as u64))
            .debug_selector(move || format!("side-space-{space}"))
            .relative()
            .flex()
            .items_center()
            .gap_x(px(4.))
            .pt(px(8.))
            .pb(px(2.))
            .pl(px(2.))
            // The chevron, the name and the count are one control: a click anywhere on them folds
            // or opens the space. Renaming is in the `...` menu.
            .map(|d| match editing {
                Some(edit) => d.child(
                    div()
                        .flex_1()
                        .min_w(px(80.))
                        .child(self.edit_box(edit, t, cx)),
                ),
                None => d.child(
                    ui::control(
                        ("side-fold", space as u64),
                        Role::Button,
                        format!("{} {name}, {said}", if open { "Fold" } else { "Open" }),
                        t,
                    )
                    .track_focus(&name_focus)
                    .debug_selector(move || format!("side-fold-{space}"))
                    .aria_expanded(open)
                    .flex_1()
                    .min_w_0()
                    .min_h(px(26.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .rounded(px(6.))
                    .hover(|s| ui::paint(s, t.hover()))
                    .child({
                        let chevron = ui::icon(Icon::Chevron, 12., c(t.t3));
                        if open {
                            chevron.with_transformation(Transformation::rotate(percentage(0.25)))
                        } else {
                            chevron
                        }
                    })
                    .child(
                        div()
                            .debug_selector(move || format!("side-name-{space}"))
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if as_of.is_some() {
                                c(t.t3).into()
                            } else {
                                t.space(slot)
                            })
                            .child(name.clone()),
                    )
                    // What it holds wraps whole in the column's width.
                    .child(
                        div()
                            .debug_selector(move || format!("side-count-{space}"))
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.))
                            .text_color(c(if quiet { t.t3 } else { t.t2 }))
                            .child(counted),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(space, cx))),
                ),
            })
            // `+` and `...` stay together at the right of the last line.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(2.))
                    .child(
                        icon_button(
                            ("side-plus", space as u64),
                            &format!("New agent in {name}"),
                            Icon::Plus,
                            t,
                        )
                        .debug_selector(move || format!("side-plus-{space}"))
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.new_work(Some(space), window, cx),
                        )),
                    )
                    .child(
                        icon_button(
                            ("side-more", space as u64),
                            &format!("{name} actions"),
                            Icon::More,
                            t,
                        )
                        .track_focus(&more_focus)
                        .debug_selector(move || format!("side-more-{space}"))
                        .aria_expanded(menu_open)
                        .when(menu_open, |d| ui::current(d, t))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                // The press closed this menu already (`Desk::menu`).
                                if this.menu_closed_by_press.take() == Some(space) {
                                    cx.notify();
                                } else if this.space_menu.as_ref().is_some_and(|m| m.space == space)
                                {
                                    this.close_menu(window, cx);
                                } else {
                                    this.open_menu(space, window, cx);
                                }
                            },
                        )),
                    ),
            )
            .when(menu_open, |d| d.child(self.menu(space, &name, open, t, cx)))
    }

    /// The heading's menu, over the column: New agent in it, Rename, New space, Fold.
    fn menu(
        &self,
        space: i64,
        name: &str,
        open: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let at = self.space_menu.as_ref().map_or(0, |m| m.at);
        let labels = [
            format!("{} {name}", MENU[0]),
            MENU[1].to_string(),
            MENU[2].to_string(),
            if open { MENU[3] } else { "Open" }.to_string(),
        ];
        // Over the heading's agents, inside the column's width, drawn last. It takes every
        // press on it (`occlude`): a click on an item never also clicks the row under it. Its
        // own hover stands for the column's, which it blocks, so the hold stays.
        deferred(
            div()
                .id("side-menu")
                .debug_selector(|| "side-menu".to_string())
                .role(Role::Menu)
                .aria_label(format!("{name} actions"))
                .occlude()
                .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.menu_hovered != *hovered {
                        this.menu_hovered = *hovered;
                        cx.notify();
                    }
                }))
                .absolute()
                .top(px(30.))
                .left(px(24.))
                .right_0()
                .p(px(4.))
                .flex()
                .flex_col()
                .gap(px(1.))
                .rounded(px(10.))
                .bg(c(t.pop))
                .border_1()
                .border_color(ca(t.line))
                .on_mouse_down_out(cx.listener(move |this, _, window, cx| {
                    if this.space_menu.as_ref().is_some_and(|m| m.space == space) {
                        // A press on this menu's own `...` closes it and nothing more.
                        this.menu_closed_by_press = Some(space);
                        this.drop_menu();
                        window.refresh();
                        cx.notify();
                    }
                }))
                .children(labels.into_iter().enumerate().map(|(n, label)| {
                    ui::control(
                        ("side-menu-item", n as u64),
                        Role::MenuItem,
                        label.clone(),
                        t,
                    )
                    .track_focus(&self.menu_items[n])
                    .debug_selector(move || format!("side-menu-{n}"))
                    .aria_selected(n == at)
                    .px(px(10.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .text_color(c(t.t1))
                    .when(n == at, |d| ui::current(d, t))
                    .hover(|s| ui::paint(s, t.hover()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| this.run_menu(n, window, cx)))
                })),
        )
        .with_priority(1)
    }

    /// What a space's heading says beside its name, `open` or folded as drawn, each part with
    /// the state whose ink it wears: open, its count ("4"); folded, what it holds by state and
    /// shells ("1 failed", "1 working"; "2 shells"; "no agents"); filtered, its count on the
    /// filter's list ("1 of 3", "none working"). A space of a computer not reached ends "as of
    /// 15:16" (open, only that), and wears no state's ink.
    pub(crate) fn heading_parts(
        &self,
        space: i64,
        open: bool,
        tally: &Tally,
    ) -> Vec<(String, Option<Kind>)> {
        let of_space = tally.of_space(space);
        let total = of_space.len();
        let matches = of_space.iter().filter(|(_, on)| *on).count();
        let as_of = self.as_of(space);
        // The computer is the heading above: not repeated here.
        let mut parts = match (self.side_filter, open) {
            (StateTab::All, true) if as_of.is_some() => Vec::new(),
            (StateTab::All, false) => {
                let mut parts = state_words(of_space.iter().map(|(kind, _)| *kind));
                let shells = tally.shells_of(space);
                if shells > 0 {
                    parts.push((state::count(shells, "shell"), None));
                }
                if parts.is_empty() {
                    parts.push(("no agents".to_string(), None));
                }
                parts
            }
            (tab, _) => vec![(count_words(tab, matches, total), None)],
        };
        if let Some(when) = as_of {
            parts.iter_mut().for_each(|p| p.1 = None);
            parts.push((when, None));
        }
        parts
    }

    /// What each space holds, from `agents` ([`state::Model::agents`]), for one draw.
    pub(crate) fn tally_of<'a>(&'a self, agents: &[Entry<'a>]) -> Tally<'a> {
        let mut tally = Tally {
            by_terminal: agents.iter().map(|e| (e.terminal(), *e)).collect(),
            agents: HashMap::new(),
            shells: self.model.shells(agents),
        };
        for e in agents {
            tally
                .agents
                .entry(e.workspace())
                .or_default()
                .push((e.kind(), state::in_filter(e, self.side_filter)));
        }
        tally
    }

    /// [`Self::tally_of`] the agents listed now.
    #[cfg(test)]
    pub(crate) fn tally(&self) -> Tally<'_> {
        self.tally_of(&self.model.agents())
    }

    /// [`Self::heading_parts`] as one line: "1 failed, 1 working".
    #[cfg(test)]
    pub(crate) fn heading_count(&self, space: i64, open: bool) -> String {
        self.heading_parts(space, open, &self.tally())
            .into_iter()
            .map(|(words, _)| words)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// [`Self::heading_parts`] drawn: each state's words in its ink, the rest in the heading's
    /// own (greyed when `quiet`).
    fn heading_words(
        &self,
        space: i64,
        open: bool,
        quiet: bool,
        tally: &Tally,
        t: &Theme,
    ) -> gpui::StyledText {
        let mut text = String::new();
        let mut inks = Vec::new();
        for (words, kind) in self.heading_parts(space, open, tally) {
            if !text.is_empty() {
                text.push_str(", ");
            }
            if let Some(kind) = kind.filter(|_| !quiet) {
                let style = gpui::HighlightStyle {
                    color: Some(c(ui::word_ink(kind, t)).into()),
                    ..Default::default()
                };
                inks.push((text.len()..text.len() + words.len(), style));
            }
            text.push_str(&words);
        }
        gpui::StyledText::new(text).with_highlights(inks)
    }

    /// A space field and the line under it.
    pub(crate) fn edit_box(
        &self,
        edit: &SpaceEdit,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("side-edit")
            .debug_selector(|| "side-edit".to_string())
            // A press anywhere else ends the field, as leaving it with Tab does.
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.space_edit_left(window, cx)))
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(4.))
            .py(px(2.))
            .child(edit.field.clone())
            .when_some(edit.said.clone(), |d, said| {
                d.child(
                    div()
                        .id("side-edit-said")
                        .debug_selector(|| "side-edit-said".to_string())
                        .role(Role::Status)
                        .aria_label(said.clone())
                        .whitespace_normal()
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .child(said),
                )
            })
    }

    /// One agent of the list, on one line: its title's words flowing and wrapping (in Priority
    /// after its space), the state's mark right after the last word, never alone on a line, and
    /// a Needs you row's age beside the mark. A word longer than the row breaks inside itself,
    /// never cut. A computer not reached greys the row and says "as of 15:16" after the mark.
    /// The state word, the age of any other row, "Sent 15:30" and qass's cards are in the
    /// label, said by a screen reader and shown as the tooltip.
    fn agent_row(
        &self,
        entry: Entry<'_>,
        title: Option<String>,
        tagged: bool,
        inbox: &Inbox,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = entry.kind();
        let terminal = entry.terminal();
        let on = self.page == Page::Session(terminal);
        let as_of = self.as_of(entry.workspace());
        let stale = as_of.is_some();
        let space = self.model.space(entry.workspace());
        let label = self.row_name(entry, inbox);
        let title = title.unwrap_or_else(|| entry.title());
        let title_ink = match (stale, kind.needs_you()) {
            (true, _) => t.t3,
            (false, true) => t.ink,
            (false, false) => t.t1,
        };
        let word = |w: &str| {
            div()
                .min_w_0()
                .whitespace_normal()
                .line_height(px(18.))
                .text_color(c(title_ink))
                .child(w.to_string())
        };
        // In Priority each row says its space, in its ink, before its title; another
        // computer's agent says which computer it is on, too.
        let tag = space.filter(|_| tagged).map(|w| {
            let tag = match state::machine_of(w.id) {
                0 => state::short_space(w),
                _ => format!("{}/{}", state::machine_name(w), state::short_space(w)),
            };
            word(&tag)
                .text_color(t.space(state::space_slot(w)))
                .font_weight(FontWeight::SEMIBOLD)
        });
        let mut words: Vec<&str> = title.split_whitespace().collect();
        let last = words.pop();
        let mark = match &as_of {
            Some(_) => ui::dots_mark(&state::mark_dots(kind, None), t.t3, 10.),
            None => ui::mark(kind, t, 10.),
        };
        let age = (kind.needs_you() && !stale)
            .then(|| self.side_age(entry, inbox))
            .flatten();
        ui::control(
            ("tree-row", u64::from(terminal)),
            Role::Link,
            label.clone(),
            t,
        )
        .debug_selector(move || format!("tree-row-{terminal}"))
        .tooltip(ui::tip_text(label, *t))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        // A gap falls only between two words on one line, so no line ends on a space.
        .gap_x(px(WORD_GAP))
        .py(px(3.))
        .pr(px(8.))
        // Under a space the title lines up with the space's name; in Priority, flush.
        .pl(px(if tagged { 8. } else { 24. }))
        .rounded(px(10.))
        .text_size(px(13.))
        .when(on, |d| ui::current(d, t))
        .hover(|s| ui::paint(s, t.hover()))
        .children(tag)
        .children(
            words
                .into_iter()
                .enumerate()
                .map(|(n, w)| word(w).debug_selector(move || format!("tree-word-{terminal}-{n}"))),
        )
        // The last word, the mark and the age never part: the mark stays on the last
        // word's line, and the word can still break inside itself (the mark then sits at the
        // foot of it, on its last line).
        .child(
            div()
                .debug_selector(move || format!("tree-tail-{terminal}"))
                .flex()
                .items_end()
                .min_w_0()
                .children(
                    last.map(|w| word(w).debug_selector(move || format!("tree-last-{terminal}"))),
                )
                .child(
                    div()
                        .debug_selector(move || format!("tree-mark-{terminal}"))
                        .flex_none()
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .when(last.is_some(), |d| d.ml(px(5.)))
                        .child(mark),
                )
                .children(age.map(|age| {
                    div()
                        .debug_selector(move || format!("tree-age-{terminal}"))
                        .flex_none()
                        .ml(px(5.))
                        .line_height(px(18.))
                        .text_size(px(11.5))
                        .text_color(c(t.needs_text))
                        .child(age)
                })),
        )
        // Grey alone is not enough to say a row is stale, and Priority has no computer
        // heading to say it.
        .children(as_of.map(|when| {
            div()
                .debug_selector(move || format!("tree-asof-{terminal}"))
                .min_w_0()
                .whitespace_normal()
                .text_size(px(11.5))
                .text_color(c(t.t3))
                .child(when)
        }))
        .on_click(
            cx.listener(move |this, _, window, cx| this.open(Page::Session(terminal), window, cx)),
        )
        .into_any_element()
    }

    /// The word a held row that left says now: the agent's own state, or "Closed" once it is
    /// gone.
    pub(crate) fn left_word(&self, now: Option<Entry<'_>>) -> String {
        now.map_or_else(
            || "Closed".to_string(),
            |e| self.shown_kind(e).word().to_string(),
        )
    }
}

/// A held row that left (answered or slept elsewhere, closed, off the filter), the column's
/// and the Inbox list's alike: in place, dimmed, its title with its new state word, not a
/// link. `selector` names it (as its live row was) for the tests and as its element id.
pub(crate) fn left_row(selector: String, title: String, word: String, t: &Theme) -> AnyElement {
    div()
        .id(ElementId::from(selector.clone()))
        .debug_selector(move || selector)
        .role(Role::ListItem)
        .aria_label(format!("{title}, {word}"))
        .flex()
        .items_start()
        .gap(px(8.))
        .min_h(px(28.))
        .px(px(8.))
        .py(px(4.))
        .text_size(px(13.))
        .text_color(c(t.t2))
        .child(div().w(px(20.)).flex_none())
        .child(div().flex_1().min_w_0().whitespace_normal().child(title))
        .child(div().flex_none().text_size(px(11.5)).child(word))
        .into_any_element()
}

/// The line under a filtered list: what it shows (or that nothing is), then the words after
/// the "all" link.
pub(crate) fn filter_words(tab: StateTab, shown: usize, others: usize) -> (String, String) {
    let head = match (shown, tab) {
        (0, StateTab::Wants) => "No agent wants you.".to_string(),
        (0, tab) => format!("No {} agents.", tab.word()),
        (_, StateTab::Wants) => "Showing agents that want you.".to_string(),
        (_, tab) => format!("Showing {} agents.", tab.word()),
    };
    (head, format!("shows the other {others}."))
}

/// An open space heading's count: "2"; filtered, "1 of 2", or "none working" when none of its
/// agents is on the list.
pub(crate) fn count_words(tab: StateTab, matches: usize, total: usize) -> String {
    match (tab, matches) {
        (StateTab::All, _) => total.to_string(),
        (tab, 0) => format!("none {}", tab.word()),
        _ => format!("{matches} of {total}"),
    }
}

/// A folded space's agents by state, the states that want a person first: "1 failed",
/// "1 working", each with its state for its ink.
fn state_words(kinds: impl Iterator<Item = Kind>) -> Vec<(String, Option<Kind>)> {
    let mut kinds: Vec<Kind> = kinds.collect();
    kinds.sort_by_key(|k| k.rank());
    let mut counted: Vec<(&str, Kind, usize)> = Vec::new();
    for kind in kinds {
        match counted.iter_mut().find(|(word, _, _)| *word == kind.word()) {
            Some(seen) => seen.2 += 1,
            None => counted.push((kind.word(), kind, 1)),
        }
    }
    counted
        .into_iter()
        .map(|(word, kind, n)| (format!("{n} {}", word.to_lowercase()), Some(kind)))
        .collect()
}

/// `text` with its first letter capital: a daemon's refusal ("its agent has not said which
/// conversation this is yet") read as a sentence.
fn capital_first(text: &str) -> String {
    let word = text.trim();
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// A space's name as its heading draws it: This Mac's whole, another machine's without its
/// machine (said beside it).
fn space_name(space: &qoop_runtime::control::WorkspaceRow) -> String {
    if state::machine_of(space.id) == 0 {
        space.name.clone()
    } else {
        state::short_space(space)
    }
}

/// A small square button with an icon: `+`, `...`.
fn icon_button(id: impl Into<ElementId>, label: &str, icon: Icon, t: &Theme) -> ui::Control {
    ui::control(id, Role::Button, label.to_string(), t)
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|s| ui::paint(s, t.hover()))
        .child(ui::icon(icon, 14., c(t.t1)))
}
