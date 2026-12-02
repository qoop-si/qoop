//! Go to (Cmd-K): a panel near the top of the window over a scrim, a field, and what it can go
//! to in groups: Needs you (oldest first), Agents, Spaces, Pages, Actions. Typing keeps the
//! rows whose words hold every typed word, in any order; Up and Down move the selection, Enter
//! or a click goes there, Escape or a click on the scrim closes it and gives the focus back.
//!
//! The field has the keys while it is open: nothing typed in it reaches a terminal.

use gpui::{
    AnyElement, App, Context, ElementId, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, Role, Subscription, Window, div, prelude::*, px,
};
use qoop_domain::status::Status;
use qoop_tui::inbox::ItemKind;

use crate::app::{Desk, Page};
use crate::field::Field;
use crate::state::{self, Kind, Slot};
use crate::theme::{Theme, c, ca};
use crate::ui::{self, Icon};

pub struct Palette {
    pub field: Entity<Field>,
    /// The selected row, in the rows the typed words keep.
    pub at: usize,
    /// The words the selection was made under: new words select the first row again.
    query: String,
    /// The selection moved by a key: the list scrolls it into view once.
    reveal: bool,
    /// What had the focus when it opened: it gets it back on close.
    pub(crate) back: Option<FocusHandle>,
    _typed: Subscription,
}

/// Where a row goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Go {
    /// What waits on the person: its agent's page, or the Inbox for a card about none.
    Waiting(Slot),
    Agent(u32),
    /// A space by its id: its first agent's page, else New agent in it.
    Space(i64, Option<u32>),
    Page(Page),
    NewAgent,
    NextWaiting,
}

enum Lead {
    Mark(Kind),
    Icon(Icon),
    Space(usize),
}

enum Ink {
    Plain,
    Word(Kind),
    Space(usize),
}

/// One row of the palette.
pub(crate) struct Row {
    pub group: &'static str,
    pub go: Go,
    /// The row's element id and test selector.
    pub id: String,
    lead: Lead,
    pub title: String,
    meta: Vec<(String, Ink)>,
    key: Option<&'static str>,
}

impl Row {
    /// Whether every typed word is in the row's words (its title and its line under it), any
    /// order, any case.
    fn holds(&self, query: &str) -> bool {
        let words = std::iter::once(self.title.as_str())
            .chain(self.meta.iter().map(|(text, _)| text.as_str()))
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        query
            .split_whitespace()
            .all(|w| words.contains(&w.to_lowercase()))
    }
}

const PAGES: [(&str, Icon, Page); 6] = [
    ("Home", Icon::Home, Page::Home),
    ("Inbox", Icon::Inbox, Page::Inbox),
    ("Board", Icon::Board, Page::Board),
    ("Schedules", Icon::Clock, Page::Schedules),
    ("Settings", Icon::Gear, Page::Settings),
    ("qass", Icon::Eye, Page::Qass),
];

impl Desk {
    /// Cmd-K and the column's Go to field: open Go to with the focus in its field; Cmd-K again
    /// closes it.
    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        // A prefix pressed before it opened is let go: its next key would act after Go to.
        self.prefix_pending = false;
        let back = window.focused(cx);
        let field = cx.new(|cx| {
            let mut field = Field::new("Go to an agent, space, page or action", cx);
            field.label = Some("Go to".into());
            field
        });
        let typed = cx.observe(&field, |this: &mut Desk, field, cx| {
            let text = field.read(cx).text.clone();
            if let Some(p) = this.palette.as_mut().filter(|p| p.query != text) {
                p.query = text;
                p.at = 0;
            }
            cx.notify();
        });
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.palette = Some(Palette {
            field,
            at: 0,
            query: String::new(),
            reveal: false,
            back,
            _typed: typed,
        });
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.palette.take() {
            self.focus_back(p.back, window, cx);
            cx.notify();
        }
    }

    /// Every row, in its groups' order.
    fn palette_all(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let inbox = self.inbox();
        for item in &inbox.items {
            let row = item.terminal.and_then(|t| self.model.row(t));
            let (word, kind) = match item.kind {
                ItemKind::Failed => ("Failed", Kind::Status(Status::Failed)),
                k if k.from_qass() => ("From qass", Kind::Status(Status::Blocked)),
                _ => ("Needs you", Kind::Status(Status::Blocked)),
            };
            let question = self.item_question(item);
            let question = question.lines().next().unwrap_or_default().to_string();
            let title = row.map_or_else(|| question.clone(), state::title_of);
            let age = item
                .since
                .map(|at| format!(" {}", state::short_span(self.now.saturating_sub(at).max(0))))
                .unwrap_or_default();
            let mut meta = vec![(format!("{word}{age}"), Ink::Word(kind))];
            if let Some(w) = row.and_then(|r| self.model.space(r.workspace)) {
                meta.extend(self.where_parts(w));
            }
            if question != title {
                meta.push((question, Ink::Plain));
            }
            rows.push(Row {
                group: "Needs you",
                go: Go::Waiting(item.slot.clone()),
                id: format!("palette-need-{}", item.key()),
                lead: Lead::Mark(kind),
                title,
                meta,
                key: None,
            });
        }
        let groups = self.model.groups();
        for entry in groups.iter().flat_map(|g| g.rows.iter().copied()) {
            let kind = self.shown_kind(entry);
            let terminal = entry.terminal();
            let mut meta = vec![(kind.word().to_string(), Ink::Word(kind))];
            if let Some(w) = self.model.space(entry.workspace()) {
                meta.extend(self.where_parts(w));
            }
            rows.push(Row {
                group: "Agents",
                go: Go::Agent(terminal),
                id: format!("palette-agent-{terminal}"),
                lead: Lead::Mark(kind),
                title: entry.title(),
                meta,
                key: None,
            });
        }
        for g in &groups {
            let slot = state::space_slot(g.space);
            let mut meta = vec![(state::count(g.rows.len(), "agent"), Ink::Plain)];
            if state::machine_of(g.space.id) != 0 {
                meta.push((format!("on {}", state::machine_name(g.space)), Ink::Plain));
            }
            rows.push(Row {
                group: "Spaces",
                go: Go::Space(g.space.id, g.rows.first().map(|e| e.terminal())),
                id: format!("palette-space-{}", g.space.id),
                lead: Lead::Space(slot),
                title: state::short_space(g.space),
                meta,
                key: None,
            });
        }
        for (name, icon, page) in PAGES {
            rows.push(Row {
                group: "Pages",
                go: Go::Page(page),
                id: format!("palette-page-{}", name.to_lowercase()),
                lead: Lead::Icon(icon),
                title: name.to_string(),
                meta: Vec::new(),
                key: (page == Page::Settings).then_some("\u{2318},"),
            });
        }
        let actions = [
            ("new", "New agent", Icon::Plus, Go::NewAgent, "\u{2318}N"),
            (
                "next",
                "Next that needs you",
                Icon::Chevron,
                Go::NextWaiting,
                "\u{2318}J",
            ),
            (
                "settings",
                "Settings",
                Icon::Gear,
                Go::Page(Page::Settings),
                "\u{2318},",
            ),
        ];
        for (id, title, icon, go, key) in actions {
            rows.push(Row {
                group: "Actions",
                go,
                id: format!("palette-action-{id}"),
                lead: Lead::Icon(icon),
                title: title.to_string(),
                meta: Vec::new(),
                key: Some(key),
            });
        }
        rows
    }

    /// A space as a row's line says it: its name in its ink, and its computer when it is not
    /// this Mac.
    fn where_parts(&self, w: &qoop_runtime::control::WorkspaceRow) -> Vec<(String, Ink)> {
        let mut parts = vec![(state::short_space(w), Ink::Space(state::space_slot(w)))];
        if state::machine_of(w.id) != 0 {
            parts.push((format!("on {}", state::machine_name(w)), Ink::Plain));
        }
        parts
    }

    /// The rows the typed words keep.
    pub(crate) fn palette_rows(&self, cx: &App) -> Vec<Row> {
        let Some(p) = self.palette.as_ref() else {
            return Vec::new();
        };
        let query = p.field.read(cx).text.clone();
        self.palette_all()
            .into_iter()
            .filter(|r| r.holds(&query))
            .collect()
    }

    /// Keys while Go to is open, heard before anything else of the window: Escape, the arrows,
    /// Enter and Tab are its own; every other key is its field's and nobody else's. Returns
    /// whether it is open.
    pub(crate) fn palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.palette.is_none() {
            return false;
        }
        let k = &event.keystroke;
        let m = &k.modifiers;
        // The app's chords (Cmd-K closes it, Cmd-J, Cmd-N, Cmd-,) are the window's own.
        if m.platform
            && !m.control
            && !m.alt
            && !m.shift
            && matches!(k.key.as_str(), "k" | "j" | "n" | ",")
        {
            return false;
        }
        let plain = !m.control && !m.platform && !m.alt && !m.shift;
        let field = self
            .palette
            .as_ref()
            .map(|p| p.field.read(cx).focus.clone());
        match k.key.as_str() {
            "escape" => self.close_palette(window, cx),
            "up" | "down" if plain => {
                let n = self.palette_clamp(cx);
                if let Some(p) = self.palette.as_mut()
                    && n > 0
                {
                    p.at = match k.key.as_str() {
                        "down" => (p.at + 1).min(n - 1),
                        _ => p.at.saturating_sub(1),
                    };
                    p.reveal = true;
                }
            }
            "enter" if plain => {
                self.palette_clamp(cx);
                let at = self.palette.as_ref().map_or(0, |p| p.at);
                if let Some(row) = self.palette_rows(cx).into_iter().nth(at) {
                    self.palette_go(row.go, window, cx);
                }
            }
            // The focus stays in the field: nothing under the scrim is a stop.
            "tab" => {}
            // Every other key is the field's, and nobody else's: the prefix too.
            _ if field.as_ref().is_some_and(|f| f.is_focused(window)) => return true,
            // The focus left the field (a click on the panel): this key goes nowhere and the
            // field has the keys again.
            _ => {
                if let Some(f) = field {
                    window.focus(&f, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    /// The selection held to the rows there are now (an agent left, a card was answered
    /// elsewhere), as they are drawn. Returns how many there are.
    fn palette_clamp(&mut self, cx: &App) -> usize {
        let n = self.palette_rows(cx).len();
        if let Some(p) = self.palette.as_mut() {
            p.at = p.at.min(n.saturating_sub(1));
        }
        n
    }

    /// Go where a row goes.
    pub(crate) fn palette_go(&mut self, go: Go, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        match go {
            Go::Waiting(slot) => {
                let inbox = self.inbox();
                let Some(item) = inbox.items.iter().find(|i| i.slot == slot) else {
                    return;
                };
                match item.terminal.filter(|_| !item.opens_inbox()) {
                    Some(t) => self.open(Page::Session(t), window, cx),
                    None => self.open_on_item(slot, window, cx),
                }
            }
            Go::Agent(t) | Go::Space(_, Some(t)) => self.open(Page::Session(t), window, cx),
            // As the column's `+`: New agent in that space.
            Go::Space(id, None) => self.new_work(Some(id), window, cx),
            Go::Page(page) => self.open(page, window, cx),
            Go::NewAgent => self.new_work(None, window, cx),
            Go::NextWaiting => self.next_waiting(window, cx),
        }
    }

    /// The panel over its scrim.
    pub(crate) fn palette_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.palette_rows(cx);
        let Some(p) = self.palette.as_mut() else {
            return div().into_any_element();
        };
        let at = p.at.min(rows.len().saturating_sub(1));
        let reveal = std::mem::take(&mut p.reveal);
        let field = p.field.clone();
        let mut list: Vec<AnyElement> = Vec::new();
        let mut group = "";
        for (i, row) in rows.into_iter().enumerate() {
            if row.group != group {
                group = row.group;
                list.push(
                    div()
                        .px(px(10.))
                        .pt(px(if i == 0 { 4. } else { 12. }))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(t.t2))
                        .child(group)
                        .into_any_element(),
                );
            }
            list.push(self.palette_row(row, i == at, i == at && reveal, t, cx));
        }
        if list.is_empty() {
            list.push(
                div()
                    .debug_selector(|| "palette-none".to_string())
                    .px(px(10.))
                    .py(px(14.))
                    .text_color(c(t.t2))
                    .child("Nothing matches")
                    .into_any_element(),
            );
        }
        let foot = |keys: &[&str], what: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .children(keys.iter().map(|k| ui::kbd(k, t)))
                .child(div().pl(px(2.)).child(what))
        };
        div()
            .id("palette-scrim")
            .debug_selector(|| "palette-scrim".to_string())
            .absolute()
            .inset_0()
            // Every click and hover stops here; a click on it closes Go to.
            .occlude()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(72.))
            .px(px(12.))
            .pb(px(12.))
            .bg(ca(if t.dark { 0x000000a0 } else { 0x26262640 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
            )
            .child(
                div()
                    .id("palette")
                    .debug_selector(|| "palette".to_string())
                    .role(Role::Dialog)
                    .aria_label("Go to")
                    .w(px(640.))
                    .max_w_full()
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded(px(14.))
                    .bg(c(t.pop))
                    .border_1()
                    .border_color(ca(t.line))
                    .overflow_hidden()
                    // A click inside is the panel's, never the scrim's.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(14.))
                            .py(px(10.))
                            .border_b_1()
                            .border_color(ca(t.line))
                            .text_size(px(15.))
                            .child(ui::icon(Icon::Search, 18., c(t.t2)))
                            .child(div().flex_1().min_w_0().child(field))
                            .child(ui::kbd("esc", t)),
                    )
                    .child(ui::scroll(
                        div()
                            .id("palette-list")
                            .role(Role::ListBox)
                            .aria_label("Go to")
                            .flex_shrink(1.)
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(6.))
                            .py(px(6.))
                            .children(list),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_wrap()
                            .gap(px(14.))
                            .px(px(14.))
                            .py(px(8.))
                            .border_t_1()
                            .border_color(ca(t.line))
                            .text_size(px(12.))
                            .text_color(c(t.t2))
                            .child(foot(&["\u{2191}", "\u{2193}"], "move"))
                            .child(foot(&["\u{21b5}"], "open"))
                            .child(foot(&["esc"], "close")),
                    ),
            )
            .into_any_element()
    }

    fn palette_row(
        &self,
        row: Row,
        on: bool,
        reveal: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = std::iter::once(row.title.clone())
            .chain(row.meta.iter().map(|(text, _)| text.clone()))
            .collect::<Vec<_>>()
            .join(", ");
        let lead = match row.lead {
            Lead::Mark(kind) => ui::mark(kind, t, 12.).into_any_element(),
            Lead::Icon(icon) => ui::icon(icon, 16., c(t.t2)).into_any_element(),
            Lead::Space(slot) => div()
                .size(px(10.))
                .rounded(px(3.))
                .bg(t.space(slot))
                .into_any_element(),
        };
        let selector = row.id.clone();
        let go = row.go;
        ui::control(ElementId::from(row.id), Role::ListBoxOption, label, t)
            .debug_selector(move || selector)
            .tab_stop(false)
            .aria_selected(on)
            .relative()
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(10.))
            .when(on, |d| ui::current(d, t))
            .hover(|s| ui::paint(s, t.hover()))
            .child(
                div()
                    .flex_none()
                    .w(px(16.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(lead),
            )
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
                            .text_size(px(14.))
                            .text_color(c(t.ink))
                            .child(row.title),
                    )
                    .when(!row.meta.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_x(px(6.))
                                .text_size(px(12.5))
                                .children(row.meta.into_iter().map(|(text, ink)| {
                                    let part = div().whitespace_normal().child(text);
                                    match ink {
                                        Ink::Plain => part.text_color(c(t.t2)),
                                        Ink::Word(kind) => {
                                            part.text_color(c(ui::word_ink(kind, t)))
                                        }
                                        Ink::Space(slot) => part
                                            .text_color(t.space(slot))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    }
                                })),
                        )
                    }),
            )
            .when_some(row.key, |d, key| d.child(ui::kbd(key, t)))
            .when(reveal, |d| d.child(ui::bring_into_view()))
            .on_click(
                cx.listener(move |this, _, window, cx| this.palette_go(go.clone(), window, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every typed word must be in the row's words, in any order and any case.
    #[test]
    fn typed_words_match_in_any_order_and_case() {
        let row = Row {
            group: "Agents",
            go: Go::Agent(2),
            id: String::new(),
            lead: Lead::Icon(Icon::Home),
            title: "Fix checkout tax rounding".into(),
            meta: vec![("shop".into(), Ink::Space(0))],
            key: None,
        };
        assert!(row.holds(""));
        assert!(row.holds("TAX shop"));
        assert!(row.holds("shop  rounding tax"));
        assert!(!row.holds("tax billing"));
    }
}
