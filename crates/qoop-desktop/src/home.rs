//! Home, where the window opens: on the left what needs the person (the first Inbox items,
//! answerable in place, the oldest with the keys); on the right what failed (its last rows and
//! Try again), what was answered today, the agents working now, the computers, and the
//! schedules coming up. Each part opens its own page; nothing here is kept but what the other
//! pages keep. No word on Home is ever cut: every line wraps whole.

use gpui::{AnyElement, Context, FontWeight, Role, div, prelude::*, px};
use qoop_domain::status::Status;
use qoop_runtime::control::{ControlRequest, ControlResponse, TerminalStream};
use qoop_tui::inbox::{Inbox, Item, ItemKind};

use crate::app::{Desk, Page};
use crate::link::Up;
use crate::question::Said;
use crate::state::{self, Kind, Slot};
use crate::theme::{Theme, c, ca};
use crate::ui::{self, Icon};

/// How many cards Home shows whole under Needs you; the rest are a link to the Inbox.
const WAITING_SHOWN: usize = 3;

/// How many of a failed agent's last rows its card shows.
const FAILED_ROWS: usize = 6;

/// The id of a failed agent's `Scrollback`, followed by the terminal.
const FAILED: &str = "failed-rows-";

/// The cards Home shows under Needs you, oldest first: what waits on the person, the failures
/// aside (they have their own part on the right).
pub(crate) fn needs(list: &Inbox) -> Vec<&Item> {
    list.items
        .iter()
        .filter(|i| i.kind != ItemKind::Failed)
        .take(WAITING_SHOWN)
        .collect()
}

impl Desk {
    pub(crate) fn home_page(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("home")
            .debug_selector(|| "home".to_string())
            .size_full()
            .flex()
            .gap(px(24.))
            .child(ui::scroll(
                div()
                    .id("home-waiting")
                    .debug_selector(|| "home-waiting".to_string())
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
                    .debug_selector(|| "home-side".to_string())
                    .flex_none()
                    .w(px(340.))
                    .h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .children(self.home_failed(inbox, t, cx))
                    .children(self.home_today(inbox, t))
                    .child(self.home_working(t, cx))
                    .child(self.home_computers(t, cx))
                    .child(self.home_coming(t, cx)),
            ))
            .into_any_element()
    }

    /// Needs you: the first cards whole, each with its answers, the one the keys answer ringed;
    /// then the rest by count.
    fn home_waiting(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let items = needs(inbox);
        let all = inbox
            .items
            .iter()
            .filter(|i| i.kind != ItemKind::Failed)
            .count();
        let more = all.saturating_sub(items.len());
        let keyed = self.keyed_item(inbox).map(|i| i.slot);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(head(
                Some(Kind::Status(Status::Blocked)),
                "Needs you",
                Some(all.to_string()),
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
                        .child("Nothing needs you."),
                )
            })
            .children(items.iter().enumerate().map(|(n, item)| {
                self.item_card(item, n, keyed.as_ref() == Some(&item.slot), t, cx)
            }))
            .when(more > 0 || !items.is_empty(), |d| {
                d.child(
                    ui::link_button(
                        "home-inbox",
                        &match more {
                            0 => "Open the Inbox".to_string(),
                            n => format!("{n} more in the Inbox"),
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

    /// Failed: each failed agent's card with its last rows, Try again and Open. None when
    /// nothing failed.
    fn home_failed(&self, inbox: &Inbox, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let failed: Vec<&Item> = inbox
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Failed)
            .collect();
        if failed.is_empty() {
            return None;
        }
        let kind = Kind::Status(Status::Failed);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(head(
                    Some(kind),
                    "Failed",
                    Some(failed.len().to_string()),
                    t,
                ))
                .children(failed.into_iter().map(|item| self.failed_card(item, t, cx)))
                .into_any_element(),
        )
    }

    fn failed_card(&self, item: &Item, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(terminal) = item.terminal else {
            return div().into_any_element();
        };
        let row = self.model.row(terminal);
        let rows = self
            .failed_rows
            .get(&terminal)
            .map(|(_, rows)| rows.clone())
            .filter(|rows| !rows.is_empty());
        let again = self.again(terminal);
        div()
            .id(("home-failed", u64::from(terminal)))
            .debug_selector(move || format!("home-failed-{terminal}"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(12.))
            .bg(c(t.card))
            .border_1()
            .border_color(ca(t.hair))
            // Not now, as the Inbox's card for a failure has: off every Inbox until it acts again.
            .child(self.card_head(item, row, None, terminal as usize, false, t, cx))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_normal()
                    .child(row.map_or_else(|| format!("tab {terminal}"), state::title_of)),
            )
            .when_some(rows, |d, rows| {
                d.child(
                    crate::inbox::screen_box(&rows)
                        .debug_selector(move || format!("home-failed-rows-{terminal}")),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    // Sent for this failure: its Sent line says so, and there is no second.
                    .map(|d| match &again {
                        Again::Ready => d.child(
                            ui::pill(
                                ("home-again", u64::from(terminal)),
                                "Try again: type continue and Enter",
                                t,
                            )
                            .debug_selector(move || format!("home-again-{terminal}"))
                            .h(px(30.))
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
                                ("home-again", u64::from(terminal)),
                                &format!("Try again, unavailable: {why}"),
                                t,
                            )
                            .debug_selector(move || format!("home-again-off-{terminal}"))
                            .h(px(30.))
                            .child("Try again"),
                        ),
                        Again::Sent => d,
                    })
                    .child(
                        crate::inbox::extra_button(
                            ("home-failed-open", u64::from(terminal)),
                            "Open",
                            None,
                            t,
                        )
                        .debug_selector(move || format!("home-failed-open-{terminal}"))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open(Page::Session(terminal), window, cx)
                            },
                        )),
                    ),
            )
            .when_some(
                match again {
                    Again::Off(why) => Some(why),
                    _ => None,
                },
                |d, why| {
                    d.child(
                        div()
                            .debug_selector(move || format!("home-again-why-{terminal}"))
                            .text_size(px(12.5))
                            .text_color(c(t.t2))
                            .whitespace_normal()
                            .child(why),
                    )
                },
            )
            .when_some(self.said_line_in(&item.slot, true, t, cx), |d, line| {
                d.child(line)
            })
            .children(self.done_note(terminal, t))
            .into_any_element()
    }

    /// Answered today: what this window sent and the cards closed today, newest first. None
    /// when nothing was.
    fn home_today(&self, inbox: &Inbox, t: &Theme) -> Option<AnyElement> {
        if inbox.answered.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(head(
                    None,
                    "Answered today",
                    Some(inbox.answered.len().to_string()),
                    t,
                ))
                .children(
                    inbox
                        .answered
                        .iter()
                        .enumerate()
                        .map(|(i, a)| self.answered_row(("home-answered", i as u64), a, t)),
                )
                .into_any_element(),
        )
    }

    /// The agents whose turn runs now, newest first: each its mark, its whole title, its space
    /// and its computer; each opens its page.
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
            .flex()
            .items_start()
            .gap(px(8.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(9.))
            .hover(|s| ui::paint(s, t.hover()))
            .child(div().pt(px(4.)).child(ui::mark(kind, t, 11.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .debug_selector(move || format!("home-agent-title-{terminal}"))
                            .text_size(px(13.5))
                            .whitespace_normal()
                            .child(entry.title()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(6.))
                            .text_size(px(12.))
                            .when_some(space, |d, w| {
                                d.child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.space(state::space_slot(w)))
                                        .child(state::short_space(w)),
                                )
                            })
                            .when_some(machine, |d, m| d.child(div().text_color(c(t.t2)).child(m))),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Page::Session(terminal), window, cx)
            }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(head(
                None,
                "Working now",
                Some(working.len().to_string()),
                t,
            ))
            .when(working.is_empty(), |d| {
                d.child(quiet("No agent is working.", t))
            })
            .children(rows)
            .into_any_element()
    }

    /// Every computer with what it holds; one not reached says since when and why, with Retry,
    /// as its heading in the column does. Each opens its page.
    fn home_computers(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.model.agents();
        let tally = self.tally_of(&agents);
        let machines = state::machines(&self.model.spaces);
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(head(None, "Computers", None, t))
            .children(machines.into_iter().map(|(m, name, _)| {
                let (words, below) = self.machine_words(m, &tally);
                let away = state::unreached(self.machine_state(m));
                let ink = if away { t.t3 } else { t.t1 };
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        ui::control(
                            ("home-computer", m as u64),
                            Role::Link,
                            format!(
                                "{name}, {words}{}",
                                below
                                    .as_ref()
                                    .map_or_else(String::new, |line| format!(" {line}"))
                            ),
                            t,
                        )
                        .debug_selector(move || format!("home-computer-{m}"))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(9.))
                        .hover(|s| ui::paint(s, t.hover()))
                        .child(div().pt(px(2.)).child(ui::icon(
                            Icon::Server,
                            14.,
                            c(if away { t.t3 } else { t.t2 }),
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_baseline()
                                        .gap_x(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .text_color(c(ink))
                                                .whitespace_normal()
                                                .child(name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(c(t.t2))
                                                .child(words),
                                        ),
                                )
                                .when_some(below, |d, line| {
                                    d.child(
                                        div()
                                            .debug_selector(move || format!("home-down-{m}"))
                                            .text_size(px(12.))
                                            .text_color(c(t.t2))
                                            .whitespace_normal()
                                            .child(line),
                                    )
                                }),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.open(Page::Computer(m), window, cx),
                        )),
                    )
                    .when(self.retry_offered(m), |d| {
                        d.child(
                            ui::pill(("home-retry", m as u64), &format!("Retry {name}"), t)
                                .debug_selector(move || format!("home-retry-{m}"))
                                .flex_none()
                                .mt(px(2.))
                                .h(px(28.))
                                .child("Retry")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.retry_machine(m);
                                    cx.notify();
                                })),
                        )
                    })
            }))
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
            .child(head(None, "Coming up", None, t))
            .when(next.is_empty(), |d| {
                d.child(quiet("No schedule runs soon.", t))
            })
            .children(next.into_iter().map(|(at, s)| {
                let id = s.id;
                let when = qoop_tui::schedules::moment(at, self.now, self.zone);
                ui::control(
                    ("home-schedule", id as u64),
                    Role::Link,
                    format!("{}, {when}", s.name),
                    t,
                )
                .debug_selector(move || format!("home-schedule-{id}"))
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(9.))
                .hover(|s| ui::paint(s, t.hover()))
                .child(div().pt(px(2.)).child(ui::icon(Icon::Clock, 14., c(t.t2))))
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
                                .child(s.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(c(t.t2))
                                .whitespace_normal()
                                .child(when),
                        ),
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

    /// Ask each failed agent for its last rows, once per thing it did: Home's Failed card shows
    /// them. One asked and not answered is not asked again until a new connection or a refusal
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

/// A part's heading: its state's mark and word in that state's ink, or a plain title; and its
/// count.
fn head(kind: Option<Kind>, title: &str, count: Option<String>, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .pt(px(4.))
        .pb(px(2.))
        .children(kind.map(|k| ui::mark(k, t, 13.)))
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(kind.map_or(t.t1, |k| ui::word_ink(k, t))))
                .child(title.to_string()),
        )
        .children(count.map(|n| div().text_size(px(13.)).text_color(c(t.t2)).child(n)))
}

fn quiet(text: &str, t: &Theme) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(4.))
        .text_size(px(12.5))
        .text_color(c(t.t2))
        .child(text.to_string())
}
