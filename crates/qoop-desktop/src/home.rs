//! Home, where the window opens: what waits on the person (the first Inbox items, answerable in
//! place), the agents working now, the computers, and the schedules coming up. Each part opens
//! its own page; nothing here is kept but what the other pages keep.

use gpui::{AnyElement, Context, FontWeight, Role, div, prelude::*, px};
use qoop_domain::status::Status;
use qoop_tui::inbox::Inbox;

use crate::app::{Desk, Page};
use crate::state::{self, Kind};
use crate::theme::{Theme, c, ca};
use crate::ui;

/// How many waiting items Home shows whole; the rest are a link to the Inbox.
const WAITING_SHOWN: usize = 3;

impl Desk {
    pub(crate) fn home_page(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("home")
            .debug_selector(|| "home".to_string())
            .size_full()
            .flex()
            .gap(px(16.))
            .child(ui::scroll(
                div()
                    .id("home-waiting")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(self.home_waiting(inbox, t, cx)),
            ))
            .child(ui::scroll(
                div()
                    .id("home-side")
                    .flex_none()
                    .w(px(340.))
                    .h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(self.home_working(t, cx))
                    .child(self.home_computers(t, cx))
                    .child(self.home_coming(t, cx)),
            ))
            .into_any_element()
    }

    /// The first items waiting, each its whole card with its answers; then the rest by count.
    fn home_waiting(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let items: Vec<_> = inbox.items.iter().take(WAITING_SHOWN).collect();
        let more = inbox.items.len().saturating_sub(WAITING_SHOWN);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(head(
                "Waiting on you",
                Some(inbox.items.len().to_string()),
                t,
            ))
            .when(!self.listed, |d| {
                d.children((0..2).map(|n| crate::inbox::skeleton(n, t)))
            })
            .when(self.listed && items.is_empty(), |d| {
                d.child(
                    div()
                        .id("home-nothing")
                        .role(Role::Status)
                        .py(px(8.))
                        .text_size(px(13.5))
                        .text_color(c(t.t2))
                        .child("Nothing waits on you."),
                )
            })
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(n, item)| self.item_card(item, n, false, t, cx)),
            )
            .when(more > 0 || !items.is_empty(), |d| {
                d.child(
                    ui::link_button(
                        "home-inbox",
                        &match more {
                            0 => "Open the Inbox".to_string(),
                            n => format!("{} more in the Inbox", n),
                        },
                        t,
                    )
                    .debug_selector(|| "home-inbox".to_string())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open(Page::Inbox, window, cx)),
                    ),
                )
            })
            .into_any_element()
    }

    /// The agents whose turn runs now, newest first; each opens its page.
    fn home_working(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let working: Vec<_> = self
            .model
            .priority()
            .into_iter()
            .filter(|e| {
                matches!(
                    self.shown_kind(*e),
                    Kind::Status(Status::Working | Status::Background)
                )
            })
            .collect();
        let rows = working.iter().map(|entry| {
            let terminal = entry.terminal();
            let kind = self.shown_kind(*entry);
            let space = self.model.space(entry.workspace());
            let name = match space {
                Some(w) => format!("{} {}", state::short_space(w), entry.title()),
                None => entry.title(),
            };
            let machine = space
                .filter(|w| state::machine_of(w.id) != 0)
                .map(state::machine_name);
            ui::control(
                ("home-agent", u64::from(terminal)),
                Role::Link,
                self.model.row_label(*entry, self.now),
                t,
            )
            .debug_selector(move || format!("home-agent-{terminal}"))
            .tooltip(ui::tip_text(name.clone(), *t))
            .group(ui::AVATAR_ROW)
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px(px(8.))
            .rounded(px(9.))
            .hover(|s| ui::paint(s, t.hover()))
            .child(ui::avatar(entry.program(), kind, 20., true, t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .child(name),
            )
            .when_some(machine, |d, m| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(c(t.t2))
                        .child(m),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Page::Session(terminal), window, cx)
            }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(head("Working now", Some(working.len().to_string()), t))
            .when(working.is_empty(), |d| {
                d.child(quiet("No agent is working.", t))
            })
            .children(rows)
            .into_any_element()
    }

    /// Every computer with whether it answers and its agents; each opens its page.
    fn home_computers(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.model.agents();
        let machines = state::machines(&self.model.spaces);
        let online = machines
            .iter()
            .filter(|(m, _, _)| self.machine_up(*m))
            .count();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(head(
                "Computers",
                Some(format!("{online} of {} online", machines.len())),
                t,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(machines.into_iter().map(|(m, name, _)| {
                        let up = self.machine_up(m);
                        let n = agents
                            .iter()
                            .filter(|e| state::machine_of(e.workspace()) == m)
                            .count();
                        ui::control(
                            ("home-computer", m as u64),
                            Role::Link,
                            format!(
                                "{name}, {}, {}",
                                if up { "online" } else { "not answering" },
                                state::count(n, "agent")
                            ),
                            t,
                        )
                        .debug_selector(move || format!("home-computer-{m}"))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(ca(t.hair))
                        .hover(|s| ui::paint(s, t.hover()))
                        .text_size(px(12.5))
                        .child(div().size(px(6.)).rounded_full().bg(c(if up {
                            t.done
                        } else {
                            t.t3
                        })))
                        .child(name)
                        .child(div().text_color(c(t.t2)).child(n.to_string()))
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.open(Page::Computer(m), window, cx),
                        ))
                    })),
            )
            .into_any_element()
    }

    /// The next runs of This Mac's schedules, soonest first.
    fn home_coming(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut next: Vec<_> = self
            .model
            .schedules
            .iter()
            .filter(|s| !s.paused)
            .filter_map(|s| s.next_at.map(|at| (at, s)))
            .collect();
        next.sort_by_key(|(at, _)| *at);
        next.truncate(4);
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(head("Coming up", None, t))
            .when(next.is_empty(), |d| {
                d.child(quiet("No schedule runs soon.", t))
            })
            .children(next.into_iter().map(|(at, s)| {
                let id = s.id;
                ui::control(
                    ("home-schedule", id as u64),
                    Role::Link,
                    format!(
                        "{}, {}",
                        s.name,
                        qoop_tui::schedules::moment(at, self.now, self.zone)
                    ),
                    t,
                )
                .debug_selector(move || format!("home-schedule-{id}"))
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(8.))
                .rounded(px(9.))
                .hover(|s| ui::paint(s, t.hover()))
                .text_size(px(13.))
                .child(div().flex_1().min_w_0().truncate().child(s.name.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .child(qoop_tui::schedules::moment(at, self.now, self.zone)),
                )
                .on_click(cx.listener(|this, _, window, cx| this.open(Page::Schedules, window, cx)))
            }))
            .into_any_element()
    }

    /// Whether computer `m` answers now.
    pub(crate) fn machine_up(&self, m: usize) -> bool {
        match m {
            0 => self.lost_at.is_none() && self.connected,
            _ => self.machine_state(m) == state::MachineState::Live,
        }
    }
}

/// A part's heading and its count.
fn head(title: &str, count: Option<String>, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_baseline()
        .gap(px(8.))
        .pt(px(4.))
        .pb(px(2.))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        )
        .children(count.map(|n| div().text_size(px(12.5)).text_color(c(t.t2)).child(n)))
}

fn quiet(text: &str, t: &Theme) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(4.))
        .text_size(px(12.5))
        .text_color(c(t.t2))
        .child(text.to_string())
}
