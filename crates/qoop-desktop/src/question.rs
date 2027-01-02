//! Answering: the question card docked under an agent that needs the owner, the 3 s hold with
//! Undo, typed answers and the hand-off to qass. The card, the sidebar line and the Inbox all
//! answer through `pick`, and a qass card's option through `pick_card`: one hold, one Undo, one
//! way of saying what became of it.
//!
//! A pick is never sent at once: it waits `state::HOLD` ("Sends in 3 s, Undo `u`"), then goes
//! as `AnswerMenu`, `AnswerMenuText` or `HandToQass`, and the card says "Sending" until the
//! daemon says it typed it.

use std::collections::BTreeMap;
use std::time::Instant;

use gpui::{AnyElement, Context, Entity, FontWeight, Role, Window, div, prelude::*, px};
use qoop_runtime::control::{
    AgentRow, AskCard, AskInfo, AskOp, ControlRequest, ControlResponse, Hand, TerminalStream,
};

use crate::app::{Desk, Page};
use crate::field::Field;
use crate::link::{self, Up};
use crate::state::{self, Hold, Kind, Offer, Pick, Slot};
use crate::theme::{MONO_FONT, Theme, c, ca};
use crate::ui::{self, Icon};

/// The label of a hand qass took: its card then reads "With qass, handed 17:59".
const HANDED: &str = "Handed to qass";

/// What a card says when words held for an agent could not go because it moved on.
pub(crate) const MOVED_ON: &str = "It moved on before your reply went; your words are kept.";

/// What became of a pick after its hold, as the card says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// Asked under `id`; `busy` is asked again once.
    Sending {
        id: String,
        hold: Hold,
        retried: bool,
    },
    Sent {
        label: String,
        at: i64,
    },
    Refused(String),
    /// Undone at this moment: "Undone, nothing was sent" for [`UNDONE_FOR`].
    Undone(Instant),
}

/// How long the word for an undone pick stays where its hold line was.
pub(crate) const UNDONE_FOR: std::time::Duration = std::time::Duration::from_secs(4);

/// The room a pick's line takes in the Answer panel: the hold bar's 44 px and the 6 px gap. The
/// room under the terminal grows by it, so a card that fit whole still does with the bar.
pub(crate) const SAID_ROOM: f32 = 50.;

/// The owner's own words for an agent's answer field, while its card is open: for the agent's
/// menu, or for one of its question cards (`card`).
pub struct OwnAnswer {
    pub terminal: TerminalStream,
    pub card: Option<String>,
    pub field: Entity<Field>,
}

impl Desk {
    /// The machine a row runs on, as its tile names it.
    fn machine_of_row(&self, row: &AgentRow) -> String {
        self.model
            .space(row.workspace)
            .map_or_else(|| "This Mac".to_string(), state::machine_name)
    }

    /// Why `row`'s answers are closed while its machine is not reached, by the cause: this Mac's
    /// daemon when it is lost (every machine is reached through it), else the link to the
    /// machine the row runs on.
    pub(crate) fn stale_reason(&self, row: &AgentRow) -> String {
        if self.lost_at.is_some() || state::machine_of(row.workspace) == 0 {
            state::stale_reason(None)
        } else {
            state::stale_reason(Some(&self.machine_of_row(row)))
        }
    }

    /// Why "Hand to qass" cannot be pressed for `row`, or `None` when it can: the one rule
    /// (`Model::qass_reason`), This Mac's qass taking remote agents' questions too.
    pub fn qass_reason(&self, row: &AgentRow) -> Option<String> {
        self.model.qass_reason(row)
    }

    /// This Mac's hand id: read when the window opens, and made (as the terminal interface does)
    /// the first time a remote row or a hand needs it.
    fn hand_id(&mut self) -> Option<String> {
        if self.model.hand.hand_id.is_none() {
            self.model.hand.hand_id = self
                .model
                .hand
                .dir
                .as_deref()
                .and_then(|dir| qoop_runtime::paths::hand_id_in(dir).ok());
        }
        self.model.hand.hand_id.clone()
    }

    /// Whether `row` takes typed answers: its machine has not refused them as too old.
    pub(crate) fn takes_words(&self, row: &AgentRow) -> bool {
        !self.too_old.contains(&state::machine_of(row.workspace))
    }

    /// Pick `offer` for `terminal`'s menu: held for 3 s, then sent.
    pub(crate) fn pick(
        &mut self,
        terminal: TerminalStream,
        offer: &Offer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.model.row(terminal) else {
            return;
        };
        let Some(menu) = row.menu.as_ref() else {
            return;
        };
        if self.as_of(row.workspace).is_some() {
            return;
        }
        if offer.pick == Pick::Qass && self.qass_reason(row).is_some() {
            return;
        }
        if matches!(offer.pick, Pick::Text { .. }) && !self.takes_words(row) {
            return;
        }
        let hold = Hold {
            slot: Slot::Agent(terminal),
            generation: row.generation,
            menu_seal: row.menu_seal,
            seal: menu.seal,
            pick: offer.pick.clone(),
            label: offer.label.clone(),
            until: Instant::now() + state::HOLD,
        };
        self.hold(hold, window, cx);
        // Picked on the session's card: the keys go back to its terminal, as after a typed
        // answer, so the next question's digit works and `u` still undoes. Picked in the
        // panel for another agent: they stay in the panel, never in this agent's terminal.
        if self.term_drawn() && self.page == Page::Session(terminal) {
            window.focus(&self.term_focus, cx);
        }
    }

    /// Pick option `option` of qass's card: held for 3 s like any answer, then written.
    pub(crate) fn pick_card(
        &mut self,
        card: &AskInfo,
        option: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // qass's cards live on this Mac's daemon: nothing to answer while it is gone.
        if self.lost_at.is_some() {
            return;
        }
        let label = card
            .body
            .options
            .iter()
            .find(|o| o.key == option)
            .map_or_else(|| option.to_string(), |o| o.label.clone());
        let pick = Pick::Card {
            card: card.card.clone(),
            option: option.to_string(),
        };
        self.hold_card(&card.card, pick, label, window, cx);
    }

    /// Hand card `card` to qass to decide: held for 3 s like any answer, then written.
    pub(crate) fn card_to_qass(&mut self, card: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.lost_at.is_some() || self.model.qass_off().is_some() {
            return;
        }
        let pick = Pick::CardQass {
            card: card.to_string(),
        };
        self.hold_card(card, pick, "Hand to qass".into(), window, cx);
    }

    /// A pick on card `card`, held under the card.
    pub(crate) fn hold_card(
        &mut self,
        card: &str,
        pick: Pick,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hold = Hold {
            slot: Slot::Card(card.to_string()),
            generation: None,
            menu_seal: None,
            seal: 0,
            pick,
            label,
            until: Instant::now() + state::HOLD,
        };
        self.hold(hold, window, cx);
    }

    /// The open question cards of the agent in `terminal`, oldest first. None for a remote
    /// agent: a card names this Mac's terminal, and the mux numbers a remote's terminals its
    /// own way, so a number that matches is not the same agent.
    pub(crate) fn cards_of(&self, terminal: TerminalStream, workspace: i64) -> Vec<&AskInfo> {
        if state::machine_of(workspace) != 0 {
            return Vec::new();
        }
        qoop_tui::tabq::open_cards(&self.asks, terminal)
    }

    fn hold(&mut self, hold: Hold, _: &mut Window, cx: &mut Context<Self>) {
        self.said.remove(&hold.slot);
        *self.reveal.borrow_mut() = Some(hold.slot.clone());
        self.holds.start(hold);
        self.after_hold(cx);
        cx.notify();
    }

    /// Wake once a second while anything is on hold: its count goes down, and what is due is
    /// sent. One timer for every hold, which keeps waking until nothing is held, so a timer that
    /// runs a moment early only delays a send by a tick.
    fn after_hold(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        self.tick_holds(cx);
    }

    fn tick_holds(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let _ = this.update(cx, |d, cx| {
                d.fire();
                if d.holds.held.is_empty() {
                    d.ticking = false;
                } else {
                    d.tick_holds(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Send the picks whose hold is up.
    ///
    /// Looked at again first, and held while the rows are from before the connection dropped: a
    /// terminal number may be another agent's after a restart or a reconnect, and a pick is
    /// sent only against a list that has come since and been checked.
    pub(crate) fn fire(&mut self) {
        self.drop_stale_holds();
        if !self.fresh {
            return;
        }
        let due = self.holds.due(Instant::now());
        self.send(due);
    }

    /// Send what is on hold now, Undo or not: the window is closing.
    pub fn flush_holds(&mut self) {
        self.drop_stale_holds();
        let all = self.holds.flush();
        self.send(all);
    }

    /// Send now: `slot`'s pick (or the newest one, with every pick held with it) goes at once.
    pub(crate) fn send_now(&mut self, slot: Option<&Slot>, cx: &mut Context<Self>) {
        self.drop_stale_holds();
        if !self.fresh {
            return;
        }
        let taken = self.holds.send_now(slot);
        if !taken.is_empty() {
            self.send(taken);
            cx.notify();
        }
    }

    /// Undo `slot`'s pick, or the newest one (with every pick held together with it). Where its
    /// hold line was, "Undone, nothing was sent" stays a few seconds, as on the phone.
    pub(crate) fn undo(&mut self, slot: Option<&Slot>, cx: &mut Context<Self>) -> bool {
        // Taken out of the holds, never sent.
        let undone = self.holds.send_now(slot);
        if undone.is_empty() {
            return false;
        }
        let at = Instant::now();
        // The newest pick's card is back in the list: the keys return to it.
        self.keys_back = undone.last().map(|h| h.slot.clone());
        for hold in undone {
            self.said.insert(hold.slot, Said::Undone(at));
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDONE_FOR).await;
            let _ = this.update(cx, |d, cx| {
                d.said.retain(|_, s| *s != Said::Undone(at));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    /// Whether `slot`'s pick was just held: drawn now, the room around it scrolls it into view,
    /// and only this once, so the person can scroll away during the hold.
    pub(crate) fn reveal_once(&self, slot: &Slot) -> bool {
        let mut reveal = self.reveal.borrow_mut();
        let hit = reveal.as_ref() == Some(slot);
        if hit {
            *reveal = None;
        }
        hit
    }

    fn send(&mut self, holds: Vec<Hold>) {
        // Hand-offs go one request per machine, naming every agent there.
        let mut hands: BTreeMap<usize, Vec<Hold>> = BTreeMap::new();
        for hold in holds {
            match &hold.pick {
                Pick::Qass => {
                    let machine = hold
                        .terminal()
                        .and_then(|t| self.model.row(t))
                        .map_or(0, |r| state::machine_of(r.workspace));
                    hands.entry(machine).or_default().push(hold);
                }
                _ => self.send_one(hold, false),
            }
        }
        for (machine, held) in hands {
            let id = link::fresh_id("hand");
            // An agent on another machine than qass: named by this Mac's hand id, which qass
            // took along if it moved. With no id (no home folder) it goes as before and that
            // machine answers for itself.
            let away = if machine == self.model.qass_machine() {
                None
            } else {
                self.hand_id()
            };
            self.ask(ControlRequest::HandToQass {
                id: id.clone(),
                hands: held
                    .iter()
                    .filter_map(|h| {
                        Some(Hand {
                            terminal: h.terminal()?,
                            generation: h.generation,
                            seal: (h.seal != 0).then_some(h.seal),
                            away: away.clone(),
                        })
                    })
                    .collect(),
            });
            for hold in held {
                let slot = hold.slot.clone();
                let sending = Said::Sending {
                    id: id.clone(),
                    hold,
                    retried: true,
                };
                self.said.insert(slot, sending);
            }
        }
    }

    /// A held reply goes into the agent's terminal, unless the person typed in that terminal
    /// since it was held (their line is theirs) or the machine is not reached (nothing typed
    /// while it is away): the words are then kept as the card's draft, and the card says so.
    fn send_reply(&mut self, hold: &Hold, text: &str) {
        let Some(terminal) = hold.terminal() else {
            return;
        };
        let began = hold.until.checked_sub(state::HOLD);
        let typed = self
            .typed_at
            .get(&terminal)
            .is_some_and(|at| began.is_none_or(|b| *at > b))
            // Or by any other client: the daemon records the last person to type there.
            || hold.typed_since(self.model.row(terminal), Instant::now(), crate::app::unix_now());
        // Rows from before the connection dropped may name another agent by this number.
        let away = !self.connected
            || !self.fresh
            || self
                .model
                .row(terminal)
                .is_some_and(|r| self.as_of(r.workspace).is_some());
        if typed || away {
            self.drafts.insert(hold.slot.clone(), text.to_string());
            let why = if typed {
                "You typed in that terminal; your reply is kept here."
            } else {
                "That computer is not reached, so nothing was typed; your reply is kept here."
            };
            self.said
                .insert(hold.slot.clone(), Said::Refused(why.into()));
            return;
        }
        let _ = self.up.send(Up::Paste(terminal, text.as_bytes().to_vec()));
        let _ = self.up.send(Up::Input(terminal, b"\r".to_vec()));
        let at = crate::app::unix_now();
        self.record(hold, at);
        self.settling.insert(terminal, (at, hold.slot.clone()));
        self.said.insert(
            hold.slot.clone(),
            Said::Sent {
                label: hold.label.clone(),
                at,
            },
        );
    }

    /// Keep a sent hold for Answered today, by the one rule the terminal interface shares.
    fn record(&mut self, hold: &Hold, at: i64) {
        let to = self.who_of(&hold.slot);
        qoop_tui::inbox::record_own(&mut self.own_answers, hold, to, at);
    }

    fn send_one(&mut self, hold: Hold, retried: bool) {
        let id = link::fresh_id("answer");
        let terminal = hold.terminal().unwrap_or_default();
        let request = match &hold.pick {
            Pick::Key(key) => ControlRequest::AnswerMenu {
                id: id.clone(),
                terminal,
                generation: hold.generation,
                seal: hold.seal,
                key: key.clone(),
            },
            Pick::Text { key, text } => ControlRequest::AnswerMenuText {
                id: id.clone(),
                terminal,
                generation: hold.generation,
                seal: hold.seal,
                key: key.clone(),
                text: text.clone(),
            },
            // The owner's answer to qass's card; qass types it to the agent.
            Pick::Card { card, option } => ControlRequest::AskWrite {
                id: id.clone(),
                terminal: None,
                token: None,
                action: AskOp::Answer {
                    card: card.clone(),
                    option: Some(option.clone()),
                    text: None,
                    seen: None,
                    to_qass: false,
                },
            },
            Pick::CardText { card, text } => ControlRequest::AskWrite {
                id: id.clone(),
                terminal: None,
                token: None,
                action: AskOp::Answer {
                    card: card.clone(),
                    option: None,
                    text: Some(text.clone()),
                    seen: None,
                    to_qass: false,
                },
            },
            Pick::CardQass { card } => ControlRequest::AskWrite {
                id: id.clone(),
                terminal: None,
                token: None,
                action: AskOp::Answer {
                    card: card.clone(),
                    option: None,
                    text: None,
                    seen: None,
                    to_qass: true,
                },
            },
            Pick::PutAway { card } => ControlRequest::AskWrite {
                id: id.clone(),
                terminal: None,
                token: None,
                action: AskOp::Dismiss { card: card.clone() },
            },
            // Words for an agent that waits on them: pasted into its terminal and submitted with
            // a separate Enter, as the terminal interface does.
            Pick::Reply { text, .. } => {
                self.send_reply(&hold, text);
                return;
            }
            Pick::Qass => return,
        };
        self.ask(request);
        let slot = hold.slot.clone();
        self.said.insert(slot, Said::Sending { id, hold, retried });
    }

    /// The link dropped: an answer asked and not yet answered will not be, by this connection.
    /// Its card says so instead of "Sending" for good.
    pub(crate) fn sending_dropped(&mut self) {
        for said in self.said.values_mut() {
            if matches!(said, Said::Sending { .. }) {
                *said = Said::Refused(
                    "The connection dropped before this was confirmed. Look at the agent to \
                     see whether it arrived."
                        .into(),
                );
            }
        }
    }

    /// The picks a sending answer was asked under `id`, with their holds.
    fn sending(&self, id: &str) -> Vec<(Hold, bool)> {
        self.said
            .values()
            .filter_map(|s| match s {
                Said::Sending {
                    id: i,
                    hold,
                    retried,
                } if i == id => Some((hold.clone(), *retried)),
                _ => None,
            })
            .collect()
    }

    /// An answer to an answer: whether it was one of ours.
    pub(crate) fn answer_reply(&mut self, reply: &ControlResponse, cx: &mut Context<Self>) -> bool {
        let id = reply.request_id();
        let mine = self.sending(id);
        if mine.is_empty() {
            return false;
        }
        let now = crate::app::unix_now();
        for (hold, retried) in mine {
            let terminal = hold.terminal();
            // The agent put up its next question before this answer came back: what happened
            // to the old one is not said under the new card.
            let moved_on = hold.seal != 0
                && terminal.and_then(|t| self.model.row(t)).is_some_and(|r| {
                    r.menu.as_ref().is_some_and(|m| m.seal != hold.seal)
                        // The same question asked again is another turn of the menu.
                        || matches!((hold.menu_seal, r.menu_seal), (Some(a), Some(b)) if a != b)
                });
            if moved_on {
                self.said.remove(&hold.slot);
                continue;
            }
            let machine = terminal
                .and_then(|t| self.model.row(t))
                .map_or_else(|| "This Mac".to_string(), |r| self.machine_of_row(r));
            let said = match reply {
                ControlResponse::AskWritten { .. }
                    if matches!(hold.pick, Pick::CardQass { .. }) =>
                {
                    Said::Sent {
                        label: HANDED.into(),
                        at: now,
                    }
                }
                ControlResponse::MenuAnswered { .. } | ControlResponse::AskWritten { .. } => {
                    Said::Sent {
                        label: hold.label.clone(),
                        at: now,
                    }
                }
                ControlResponse::Handed { taken, .. }
                    if terminal.is_some_and(|t| taken.contains(&t)) =>
                {
                    Said::Sent {
                        label: HANDED.into(),
                        at: now,
                    }
                }
                ControlResponse::Handed { .. } => {
                    Said::Refused("qass did not take this one: the question had moved on.".into())
                }
                ControlResponse::Failed { reason, .. } if reason == "busy" && !retried => {
                    // Keys still queued for the terminal: asked once more, a moment later.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(300))
                            .await;
                        let _ = this.update(cx, |d, cx| {
                            d.send_one(hold, true);
                            cx.notify();
                        });
                    })
                    .detach();
                    continue;
                }
                ControlResponse::Failed { reason, .. } => {
                    let m = terminal
                        .and_then(|t| self.model.row(t))
                        .map_or(0, |r| state::machine_of(r.workspace));
                    if reason.contains("unknown variant") && matches!(hold.pick, Pick::Text { .. })
                    {
                        self.too_old.insert(m);
                    }
                    // A hand for qass elsewhere that the agent's machine answered as if it were
                    // for its own: its qoop predates such hands. Not offered there again.
                    let older = hold.pick == Pick::Qass
                        && m != self.model.qass_machine()
                        // Only a hand that went with this Mac's id (`away`) says the far qoop is older.
                        && self.model.hand.hand_id.is_some()
                        && (reason == "qass_not_running"
                            || reason == "not_watching"
                            || reason.contains("unknown variant"));
                    if older {
                        self.model.no_hands.insert(m);
                        self.note_hand();
                        Said::Refused(state::refusal_words(
                            "unknown variant",
                            &machine,
                            &hold.pick,
                        ))
                    } else {
                        Said::Refused(state::refusal_words(reason, &machine, &hold.pick))
                    }
                }
                _ => continue,
            };
            if let Said::Sent { at, label } = &said {
                self.record(&hold, *at);
                // A hand is said by qass's eye on the row, not as sent.
                if let (Slot::Agent(t), false) = (&hold.slot, label == HANDED) {
                    self.sent_rows.insert(*t, (*at, None));
                }
                // The agent, with its card closed or not, is held out of the Inbox until it moves.
                if label != HANDED
                    && let Some(t) = self.agent_of(&hold.slot)
                {
                    self.settling.insert(t, (*at, hold.slot.clone()));
                }
            }
            self.said.insert(hold.slot.clone(), said);
        }
        cx.notify();
        true
    }

    /// Drop the picks that no longer stand: a menu that changed or went, a card that is no
    /// longer open, a computer that is not reached. The card says why. Run on every list and
    /// card read, and again right before anything is sent.
    pub(crate) fn drop_stale_holds(&mut self) {
        let mut dropped = self.holds.menus(&self.model.rows, Instant::now());
        let lost = qoop_tui::inbox_pane::lost_machines(&self.model.spaces);
        dropped.extend(self.holds.stale(&self.cards(), &lost));
        for hold in dropped {
            // The person's own words are never lost to an agent that moved on: they wait as the
            // card's draft, and the card says so.
            if let Pick::Text { text: words, .. } | Pick::Reply { text: words, .. } = &hold.pick {
                self.drafts.insert(hold.slot.clone(), words.clone());
                self.said
                    .insert(hold.slot.clone(), Said::Refused(MOVED_ON.into()));
                continue;
            }
            let said = match &hold.slot {
                Slot::Card(_) => "This card is no longer open, so nothing was sent.".to_string(),
                Slot::Agent(t) if lost.contains(&qoop_tui::mux::machine_of_terminal(*t)) => {
                    "That computer is not reached, so nothing was sent.".to_string()
                }
                Slot::Agent(t) => self
                    .model
                    .row(*t)
                    .and_then(|r| r.answered.as_ref())
                    .map(|a| format!("Answered on the {}: {}.", by_word(&a.by), a.label))
                    .unwrap_or_else(|| {
                        state::refusal_words("already_answered", "This Mac", &hold.pick)
                    }),
            };
            self.said.insert(hold.slot.clone(), Said::Refused(said));
        }
    }

    /// After a new agent list: a pick whose menu changed or went is dropped, and the card says
    /// who answered; the digits of a new menu wait out their arming.
    pub(crate) fn menus_changed(&mut self, cx: &Context<Self>) {
        self.drop_stale_holds();
        // An answer field for an agent that no longer asks closes; for a card, once the card
        // is no longer open.
        let gone = self.own.as_ref().is_some_and(|own| match &own.card {
            Some(card) => !self
                .asks
                .iter()
                .any(|a| a.card == *card && a.status == "open"),
            None => !self
                .model
                .row(own.terminal)
                .is_some_and(|r| r.menu.is_some() || Kind::of(r).needs_you()),
        });
        if gone && let Some(own) = self.own.take() {
            // What was typed is never thrown away: it waits as the card's draft, and the card
            // says why its field closed.
            let words = own.field.read(cx).text.trim().to_string();
            if !words.is_empty() {
                let slot = match own.card {
                    Some(card) => Slot::Card(card),
                    None => Slot::Agent(own.terminal),
                };
                self.drafts.insert(slot.clone(), words);
                self.said.insert(
                    slot,
                    Said::Refused(
                        "That question is gone; your words are kept for the next one.".into(),
                    ),
                );
            }
        }
    }

    /// The question card's agent, its answers and its menu, when one is on screen.
    pub(crate) fn card_offers(&self) -> Option<(TerminalStream, Vec<Offer>, u64, Option<u64>)> {
        let Page::Session(terminal) = self.page else {
            return None;
        };
        let row = self.model.row(terminal)?;
        let menu = row.menu.as_ref().filter(|_| Kind::of(row).needs_you())?;
        Some((
            terminal,
            self.model.offers(row, menu),
            menu.seal,
            row.menu_seal,
        ))
    }

    /// Open the field for the owner's own answer to `terminal`'s menu, or to its card `card`.
    pub(crate) fn open_own(
        &mut self,
        terminal: TerminalStream,
        card: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slot = match &card {
            Some(card) => Slot::Card(card.clone()),
            None => Slot::Agent(terminal),
        };
        // Open for this one already: the keys go back to it, its words as they are. Open for
        // another: what was typed there waits as that one's draft.
        if let Some(open) = self.own.as_ref() {
            let on = match &open.card {
                Some(card) => Slot::Card(card.clone()),
                None => Slot::Agent(open.terminal),
            };
            if on == slot {
                window.focus(&open.field.read(cx).focus.clone(), cx);
                return;
            }
            let words = open.field.read(cx).text.trim().to_string();
            if !words.is_empty() {
                self.drafts.insert(on, words);
            }
        }
        let kept = self.drafts.remove(&slot);
        let field = cx.new(|cx| {
            let mut field = Field::new("Type your own answer, \u{2318}\u{21b5} sends", cx);
            field.multiline = true;
            if let Some(words) = &kept {
                field.set_text(words);
            }
            field
        });
        if kept.is_some() {
            self.said.remove(&slot);
        }
        let focus = field.read(cx).focus.clone();
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        window.focus(&focus, cx);
        self.own = Some(OwnAnswer {
            terminal,
            card,
            field,
        });
        cx.notify();
    }

    /// Cmd-Enter in the own-answer field (Enter there is a new line): the words, held like any
    /// pick.
    pub(crate) fn own_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(own) = self.own.as_ref() else {
            return false;
        };
        if !own.field.read(cx).focus.is_focused(window) {
            return false;
        }
        let terminal = own.terminal;
        let text = own.field.read(cx).text.trim().to_string();
        // A card's own words: held under the card; the daemon says when they are too long.
        if let Some(card) = own.card.clone() {
            if !text.is_empty() {
                let label = text.clone();
                self.own = None;
                self.hold_card(
                    &card,
                    Pick::CardText {
                        card: card.clone(),
                        text,
                    },
                    label,
                    window,
                    cx,
                );
                self.focus_after_own(&Slot::Card(card), window, cx);
            }
            return true;
        }
        // An agent that ended its turn waiting for words has no menu: its reply is held like
        // any answer, keyed by its turn, and typed into its terminal.
        if self.model.row(terminal).is_some_and(|r| r.menu.is_none()) {
            if !text.is_empty() {
                self.own = None;
                self.reply(terminal, text, window, cx);
                self.focus_after_own(&Slot::Agent(terminal), window, cx);
            }
            return true;
        }
        let key = self
            .model
            .row(terminal)
            .and_then(|r| r.menu.as_ref())
            .and_then(state::text_key);
        let (Some(key), false) = (key, text.is_empty()) else {
            return true;
        };
        if text.chars().count() > qoop_runtime::menu::TEXT_MAX {
            let pick = Pick::Text { key, text };
            let said = state::refusal_words("too_long", "This Mac", &pick);
            self.said.insert(Slot::Agent(terminal), Said::Refused(said));
            cx.notify();
            return true;
        }
        let offer = Offer {
            digit: None,
            label: text.clone(),
            detail: None,
            pick: Pick::Text { key, text },
        };
        self.own = None;
        self.pick(terminal, &offer, window, cx);
        self.focus_after_own(&Slot::Agent(terminal), window, cx);
        true
    }

    /// Words for an agent that ended its turn waiting for them: held like any answer (Undo for
    /// 3 s), keyed by its turn, then typed into its terminal with Enter. The Reply card's ready
    /// answers and the person's own words both go this way.
    pub(crate) fn reply(
        &mut self,
        terminal: TerminalStream,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.model.row(terminal) else {
            return;
        };
        let hold = Hold {
            slot: Slot::Agent(terminal),
            generation: row.generation,
            menu_seal: None,
            seal: 0,
            pick: Pick::Reply {
                text: text.clone(),
                turn: row.stop.clone(),
            },
            label: text,
            until: Instant::now() + state::HOLD,
        };
        self.hold(hold, window, cx);
    }

    /// The keys go back where they were once words are held: the head of the panel's block
    /// they were typed in, else the terminal when one is on screen, else the window (never a
    /// terminal that is not drawn).
    fn focus_after_own(&self, slot: &Slot, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(head) = self.block_head(slot) {
            window.focus(&head, cx);
        } else if self.term_drawn() {
            window.focus(&self.term_focus, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// One answer as a button: its digit, its words, and what it does when pressed.
    pub(crate) fn offer_button(
        &self,
        terminal: TerminalStream,
        offer: &Offer,
        (place, n): (&'static str, usize),
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = self.model.row(terminal);
        let stale = row
            .filter(|r| self.as_of(r.workspace).is_some())
            .map(|r| self.stale_reason(r));
        let reason = stale.or_else(|| match (&offer.pick, row) {
            (Pick::Qass, Some(r)) => self.qass_reason(r),
            (Pick::Text { .. }, Some(r)) if !self.takes_words(r) => Some(state::refusal_words(
                "unknown variant",
                &self.machine_of_row(r),
                &offer.pick,
            )),
            _ => None,
        });
        let label = match offer.digit {
            Some(d) => format!("{d}, {}", offer.label),
            None => offer.label.clone(),
        };
        let picked = offer.clone();
        // The answer on hold stands out among the others until it goes or is undone.
        let held = self
            .holds
            .of(&Slot::Agent(terminal))
            .is_some_and(|h| h.pick == offer.pick);
        ui::control(
            (place, (u64::from(terminal) << 8) | n as u64),
            Role::Button,
            match &reason {
                Some(why) => format!("{label}, unavailable: {why}"),
                None => label.clone(),
            },
            t,
        )
        .debug_selector(move || format!("{place}-{terminal}-{}", picked.digit.unwrap_or(0)))
        .map(|d| crate::inbox::answer_row(d, t))
        .when(reason.is_none(), |d| d.hover(|s| ui::paint(s, t.pressed())))
        .when(reason.is_some(), |d| ui::paint(d, t.off()))
        .when(held, |d| ui::picked(d, t).font_weight(FontWeight::SEMIBOLD))
        .child(ui::digit_key(offer.digit, t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(offer.label.clone())
                .when_some(offer.detail.clone(), |d, detail| {
                    d.child(div().text_size(px(12.)).text_color(c(t.t2)).child(detail))
                })
                .when_some(reason, |d, why| {
                    d.child(div().text_size(px(12.)).text_color(c(t.t2)).child(why))
                }),
        )
        .on_click({
            let offer = offer.clone();
            cx.listener(move |this, _, window, cx| this.pick(terminal, &offer, window, cx))
        })
        .into_any_element()
    }

    /// The agent page's hold bar: "Sends in 3 s: 2, Yes", Undo `u` and Send now Enter over a
    /// thin bar draining to the send. ponytail: the bar moves with the holds' one-second tick.
    pub(crate) fn docked_hold(
        &self,
        slot: &Slot,
        menu: &qoop_runtime::control::AgentMenu,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let hold = self.holds.of(slot)?;
        let number = slot_number(slot);
        let rest = hold.until.saturating_duration_since(Instant::now());
        let left = rest.as_secs_f32().ceil().max(1.);
        let share = (rest.as_secs_f32() / state::HOLD.as_secs_f32()).clamp(0., 1.);
        // The pick as its row says it: the agent's own number, then its words.
        let what = match state::offers(menu)
            .into_iter()
            .find(|o| o.pick == hold.pick)
            .and_then(|o| o.digit)
        {
            Some(d) => format!("{d}, {}", hold.label),
            None => hold.label.clone(),
        };
        let head = format!("Sends in {left} s: ");
        let bold = gpui::HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let text = gpui::StyledText::new(format!("{head}{what}"))
            .with_highlights([(head.len()..head.len() + what.len(), bold)]);
        let undo = slot.clone();
        let now = slot.clone();
        Some(
            div()
                .id(("held", number))
                .debug_selector(|| "held-line".to_string())
                .role(Role::Status)
                .aria_label(format!(
                    "Sends in {}: {what}",
                    state::count(left as usize, "second")
                ))
                .relative()
                .overflow_hidden()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .min_h(px(44.))
                .pl(px(12.))
                .pr(px(6.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(ca(t.fill))
                .text_size(px(13.))
                .text_color(c(t.ink))
                .when(self.reveal_once(slot), |d| d.child(ui::bring_into_view()))
                .child(div().flex_1().min_w(px(180.)).child(text))
                .child(
                    ui::pill(("undo", number), "Undo", t)
                        .debug_selector(|| "held-undo".to_string())
                        .h(px(30.))
                        .child("Undo")
                        .when(self.u_undoes(slot), |d| {
                            d.child(ui::kbd("u", t).debug_selector(|| "held-undo-key".to_string()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.undo(Some(&undo), cx);
                        })),
                )
                .child(
                    ui::control(("send-held", number), Role::Button, "Send now", t)
                        .debug_selector(|| "held-send".to_string())
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .h(px(30.))
                        .px(px(10.))
                        .rounded_full()
                        .text_color(c(t.t1))
                        .hover(|s| ui::paint(s, t.hover()))
                        .child("Send now")
                        .child(ui::kbd("\u{21b5}", t))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_now(Some(&now), cx);
                        })),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .h(px(3.))
                        .w(gpui::relative(share))
                        .bg(c(t.t2)),
                )
                .into_any_element(),
        )
    }

    /// Whether `u` undoes a pick on `slot` here: anywhere on the Inbox; on an agent's
    /// page, only that agent's own picks (its menu, its cards).
    fn u_undoes(&self, slot: &Slot) -> bool {
        match (self.page, slot) {
            (Page::Inbox, _) => true,
            (Page::Session(on), Slot::Agent(t)) => on == *t,
            (Page::Session(on), Slot::Card(id)) => self
                .asks
                .iter()
                .any(|a| a.card == *id && a.terminal == Some(on)),
            _ => false,
        }
    }

    /// [`Self::said_line`], with the hold drawn here (`held`) or left to the Inbox's hold bar,
    /// which names the pick and its target once for the whole page.
    pub(crate) fn said_line_in(
        &self,
        slot: &Slot,
        held: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let number = slot_number(slot);
        // The newest pick is the hold bar's (drawn on the Inbox only); another pick on hold
        // keeps its line on its card.
        if !held
            && self.page == Page::Inbox
            && self.holds.held.last().is_some_and(|h| &h.slot == slot)
        {
            return None;
        }
        if let Some(hold) = self.holds.of(slot) {
            let left = hold
                .until
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil()
                .max(1.);
            return Some(
                div()
                    .debug_selector(|| "held-line".to_string())
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .when(self.reveal_once(slot), |d| d.child(ui::bring_into_view()))
                    .child(
                        div()
                            .id(("held", number))
                            .role(Role::Status)
                            .aria_label(format!(
                                "{}: sends in {}",
                                hold.label,
                                state::count(left as usize, "second")
                            ))
                            .flex_1()
                            .text_color(c(t.t1))
                            .child(format!("{}: sends in {left} s", hold.label)),
                    )
                    .child({
                        let undo = slot.clone();
                        ui::pill(("undo", number), "Undo", t)
                            .debug_selector(|| "held-undo".to_string())
                            .h(px(26.))
                            .child("Undo")
                            // The key only where it undoes this pick: on an agent's page `u`
                            // is that agent's (a block's pick is undone by this pill).
                            .when(self.u_undoes(slot), |d| {
                                d.child(
                                    ui::kbd("u", t).debug_selector(|| "held-undo-key".to_string()),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.undo(Some(&undo), cx);
                            }))
                    })
                    .into_any_element(),
            );
        }
        let row = match slot {
            Slot::Agent(t) => self.model.row(*t),
            Slot::Card(_) => None,
        };
        // One name for a handed question, as the sidebar row says it.
        let qass = row.and_then(|r| self.model.qass_words(r));
        let text = match (self.said.get(slot), qass) {
            (Some(Said::Sending { .. }), _) => "Sending".to_string(),
            (Some(Said::Sent { label, at }), Some(qass)) if label == HANDED => {
                format!("{qass}, handed {}", state::clock(*at, self.zone))
            }
            // The hand is over (qass answered, left it, or stopped): no "Sent: Handed" left
            // standing over a question that waits on the owner again. A moment after the send
            // the row may not say it is with qass yet.
            (Some(Said::Sent { label, at }), None)
                if label == HANDED && row.is_some_and(|r| !r.with_qass) && self.now - *at > 5 =>
            {
                if row.is_some_and(|r| r.qass_missed) {
                    "qass did not take it".into()
                } else {
                    return None;
                }
            }
            (Some(Said::Sent { label, at }), _) => {
                format!("Sent: {label}, {}", state::clock(*at, self.zone))
            }
            (Some(Said::Refused(why)), _) => why.clone(),
            (Some(Said::Undone(_)), _) => "Undone, nothing was sent".into(),
            (None, Some(qass)) => qass,
            (None, None) if row.is_some_and(|r| r.qass_missed) => "qass did not take it".into(),
            (None, None) => return None,
        };
        Some(
            div()
                .id(("said", number))
                .debug_selector(|| "said-line".to_string())
                .role(Role::Status)
                .aria_label(text.clone())
                .text_size(px(12.5))
                .text_color(c(t.t1))
                .child(text)
                .into_any_element(),
        )
    }

    /// d-question: docked under the agent's screen while it needs the owner.
    /// A question another client answered: its options stay, closed and greyed, under who
    /// answered, with Dismiss.
    pub(crate) fn closed_card_view(
        &self,
        menu: &qoop_runtime::control::AgentMenu,
        line: &str,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("closed-card")
            .debug_selector(|| "closed-card".to_string())
            .role(Role::Group)
            .aria_label(format!("Question: {}. {line}", menu.question))
            .flex_none()
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(12.))
            .bg(c(t.card))
            .border_1()
            .border_color(ca(t.hair))
            .when(!menu.question.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(t.t2))
                        .child(menu.question.clone()),
                )
            })
            .children(state::offers(menu).into_iter().map(|o| {
                div()
                    .flex()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(8.))
                    .map(|d| ui::paint(d, t.off()))
                    .child(
                        div()
                            .w(px(14.))
                            .flex_none()
                            .font_family(MONO_FONT)
                            .child(o.digit.map(|d| d.to_string()).unwrap_or_default()),
                    )
                    .child(o.label)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .child(ui::icon(Icon::Phone, 14., c(t.t2)))
                    .child(div().flex_1().child(line.to_string()))
                    .child(
                        ui::pill("closed-dismiss", "Dismiss", t)
                            .h(px(26.))
                            .child("Dismiss")
                            .child(ui::kbd(&format!("{} x", self.prefix_name()), t))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.closed_card = None;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The item the agent page's Answer panel answers for `row`'s menu: the Inbox's own (its
    /// hand rule), else one like it, as a question put away still answers here.
    pub(crate) fn page_item(&self, row: &AgentRow) -> qoop_tui::inbox::Item {
        let slot = Slot::Agent(row.terminal);
        // The list with the answered items in it: this panel is where they stay, held or sent.
        let mut item = self
            .inbox_all()
            .items
            .iter()
            .find(|i| i.slot == slot)
            .cloned()
            .unwrap_or(qoop_tui::inbox::Item {
                slot,
                kind: qoop_tui::inbox::ItemKind::Menu,
                terminal: Some(row.terminal),
                since: row.last_active_at_unix,
                hand_to_qass: false,
                lost: false,
            });
        item.kind = qoop_tui::inbox::ItemKind::Menu;
        item.lost = self.as_of(row.workspace).is_some();
        item
    }

    /// D2, the Answer panel under the agent's terminal while it waits on a menu: "Answer" and
    /// one line saying the terminal shows the question, then the answers as the Inbox's card has
    /// them (the agent's own digits, the hold bar, Hand to qass `q`, Explain `e`, Write my own
    /// `w`), what qass made of it and where else it is open. A light frame in the Needs-you ink
    /// while it waits; none for a machine not reached, whose question is the last one seen.
    pub(crate) fn question_card(
        &self,
        row: &AgentRow,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(menu) = row.menu.as_ref() else {
            return div().into_any_element();
        };
        let as_of = self.as_of(row.workspace);
        let stale = as_of.is_some();
        let item = self.page_item(row);
        let who = program_word(row.program.as_deref());
        div()
            .id("question-card")
            .debug_selector(|| "question-card".to_string())
            .role(Role::Group)
            .aria_label(match &as_of {
                Some(when) => format!("Answer, {when}: {}", menu.question),
                None => format!("Answer: {}", menu.question),
            })
            .flex_none()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(12.))
            .bg(c(t.card))
            .border_1()
            .border_color(ca(if stale { 0 } else { t.needs_line }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap_x(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.ink))
                            .child("Answer"),
                    )
                    .when_some(as_of, |d, when| {
                        d.child(
                            div()
                                .debug_selector(|| "question-card-when".to_string())
                                .text_size(px(12.5))
                                .text_color(c(t.t2))
                                .child(when),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "question-card-line".to_string())
                            .text_size(px(12.5))
                            .text_color(c(t.t2))
                            .whitespace_normal()
                            .child(format!(
                                "The terminal above shows the question; these are its options, \
                                 numbered as {who} numbers them."
                            )),
                    ),
            )
            .child(self.menu_answers(&item, row, true, true, t, cx))
            // What qass made of this one, and where else it is open.
            .children(self.qass_lines(row).into_iter().map(|line| {
                div()
                    .text_size(px(12.))
                    .text_color(c(t.t2))
                    .whitespace_normal()
                    .child(line)
            }))
            .when(row.clients.iter().any(|c| c == "phone"), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(t.t2))
                        .whitespace_normal()
                        .child(
                            "Also open on your iPhone. The first answer wins; the other closes \
                             as Answered on the Mac.",
                        ),
                )
            })
            .into_any_element()
    }

    /// qass's own look at this question, when it wrote a card for it: why it asks, then, on a
    /// line of its own, which option it would pick. Two lines, never one run-on sentence: the
    /// why is the agent's or qass's text and is shown as it is.
    fn qass_lines(&self, row: &AgentRow) -> Vec<String> {
        self.asks
            .iter()
            .rfind(|a| a.terminal == Some(row.terminal) && a.status == "open")
            .map(|card| qass_lines_of(&card.body))
            .unwrap_or_default()
    }
}

/// The lines of qass's view of one card: its why, then its pick.
pub(crate) fn qass_lines_of(body: &AskCard) -> Vec<String> {
    let pick = body.pick.as_ref().map(|p| {
        let n = body
            .options
            .iter()
            .position(|o| o.key == p.key)
            .map_or_else(|| p.key.clone(), |i| (i + 1).to_string());
        format!("qass would pick {n}: {}", p.reason)
    });
    [Some(body.why.clone()), pick]
        .into_iter()
        .flatten()
        .collect()
}

/// A number for a pick's controls: the terminal for an agent, a hash of the card's id (above
/// every terminal number) for a card.
fn slot_number(slot: &Slot) -> u64 {
    use std::hash::{Hash, Hasher};
    match slot {
        Slot::Agent(t) => u64::from(*t),
        Slot::Card(card) => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            card.hash(&mut h);
            (1 << 40) | (h.finish() & 0xffff_ffff)
        }
    }
}

/// The agent's program as the Answer panel names it: "Claude" for `claude`.
fn program_word(program: Option<&str>) -> String {
    match program {
        Some("claude") => "Claude".into(),
        None => "the agent".into(),
        Some("codex") => "Codex".into(),
        Some("opencode") => "OpenCode".into(),
        Some("gemini") => "Gemini".into(),
        Some("antigravity") => "Antigravity".into(),
        Some("pi") => "Pi".into(),
        Some("grok") => "Grok Build".into(),
        Some("crush") => "Crush".into(),
        Some("kiro") => "Kiro".into(),
        Some(other) => other.into(),
    }
}

/// "phone" as the card says where an answer came from.
fn by_word(kind: &str) -> &str {
    match kind {
        "computer" => "Mac",
        "phone" => "iPhone",
        "browser" => "browser",
        "attach" => "terminal",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// qass's why and its pick are two lines, never one run-on sentence, and the why is the
    /// text as it came (no full stop added).
    #[test]
    fn qass_view_keeps_the_why_and_the_pick_on_their_own_lines() {
        let body: AskCard = serde_json::from_value(serde_json::json!({
            "handle": "billing", "urgency": "now", "doing": "wrote migration 0042",
            "why": "The migration drops a column, which cannot be undone",
            "asks": "Run it?",
            "options": [
                {"key": "a", "label": "Run it", "reason": "r", "words": "run it"},
                {"key": "b", "label": "Wait", "reason": "r", "words": "wait"},
            ],
            "pick": {"key": "b", "reason": "A snapshot first makes the drop reversible"},
        }))
        .expect("card");
        assert_eq!(
            qass_lines_of(&body),
            [
                "The migration drops a column, which cannot be undone",
                "qass would pick 2: A snapshot first makes the drop reversible",
            ]
        );
    }
}
