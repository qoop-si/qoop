//! The daemon's side of the question inbox: who may write a card, and where an answer goes.
//!
//! qass writes a card (`Add`) and ends one it has handled (`Close`), each with the token of a
//! terminal in its own space. The owner answers or dismisses from a client that speaks for no
//! terminal: any terminal's token is refused there, so a worker can neither forge a card nor
//! answer one. An answer is claimed once (`open` to `queued`) and is never refused: one
//! flusher types it as soon as its target takes input, then the card is `answered` or `passed`:
//!
//! 1. straight to the worker, when it is the same conversation the card was written about and
//!    said which conversation that is (at its next rest when it is working);
//! 2. otherwise typed to qass as `<handle> <letter>` (the form qass already reads in the
//!    chat), once qass is idle and nobody is typing in its terminal.
//!
//! The route is read again at every send, so a conversation that changed while the answer
//! waited is not typed into. A send that fails, or an answer that waits too long, gives the
//! card back to `open` with the reason, so an answer is never lost silently.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use qoop_domain::ClientId;
use qoop_store::{Added, AskError, AskRow};

use crate::agents::AgentRegistry;
use crate::control::{AskCard, AskInfo, AskOp, AskOption, AskResult, ControlResponse};
use crate::daemon::{ClientCommand, ConnectionRegistry, TerminalRegistry};
use crate::store::{HandleError, StoreHandle, now};

/// The sender name of the inbox's own typing: never counted as a person typing.
pub(crate) const SENDER: &str = "qoop-ask";

/// The space qass works in.
pub const QASS_SPACE: &str = "qass";

/// How long after a person typed into qass's terminal the inbox leaves it alone: a draft
/// still reads `idle`, and typing over it would send half a sentence.
pub const TYPED_QUIET_SECS: i64 = 30;

/// The pause between the words and the Enter that sends them, the one `qoop prompt` leaves so
/// a bracketed paste lands before the newline submits it.
const BEFORE_ENTER: Duration = Duration::from_millis(300);

/// How often the flusher looks at the answers waiting for a target to take input.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// After words are typed to a target it is left alone this long: it still reads idle until its
/// turn starts, and the next answer must not land in a turn that has not begun.
const SETTLE: Duration = Duration::from_secs(3);

/// How long an answer may wait for its target before it is given back.
const GIVE_UP_SECS: i64 = 30 * 60;

/// The most characters of his own words one answer carries.
pub(crate) const TEXT_MAX: usize = 400;

/// How many ended cards a read carries: the last few for the pane, or all of the keep window.
const ENDED_SHOWN: usize = 5;
const ENDED_ALL: usize = 200;

/// Who is asking, as the request said it.
pub(crate) struct Caller {
    pub terminal: Option<u32>,
    pub token: Option<String>,
    /// The name of the space that terminal is in, when it could be read.
    pub space: Option<String>,
}

/// What the daemon knows of a terminal's agent, for deciding whether text may be sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub state: String,
    pub readiness: String,
    pub session: Option<String>,
}

/// Why text must not be sent to this agent, if it must not be: what `qoop prompt` refuses
/// (a trust prompt, a blocked agent, a sleeping tab) and, besides, a working one, because
/// Claude would queue the words behind its turn and the owner would see no answer.
pub fn refusal(state: &str, readiness: &str) -> Option<&'static str> {
    if readiness == "trust_required" {
        return Some("trust");
    }
    match state {
        "blocked" => Some("blocked"),
        "sleeping" => Some("sleeping"),
        "working" => Some("working"),
        _ => None,
    }
}

impl Standing {
    /// Will be at rest by itself: idle, done or mid-turn, and not at a trust prompt. A blocked
    /// agent waits on the owner, so words for it go through qass.
    fn coming_to_rest(&self) -> bool {
        matches!(self.state.as_str(), "idle" | "done" | "working")
            && self.readiness != "trust_required"
    }

    /// At rest and open to words.
    fn at_rest(&self) -> bool {
        matches!(self.state.as_str(), "idle" | "done")
            && refusal(&self.state, &self.readiness).is_none()
    }
}

pub(crate) fn standing(
    agents: &AgentRegistry,
    terminals: &TerminalRegistry,
    terminal: u32,
) -> Option<Standing> {
    let agent = agents.agent(terminal)?;
    let state = crate::control::state_name(agent.belief.state);
    let readiness = crate::control::readiness_of(
        match &agent.identity {
            qoop_domain::AgentIdentity::Known { program, .. } => Some(program.as_str()),
            _ => None,
        },
        None,
        state,
        agent.setup_gate,
    );
    Some(Standing {
        state: state.to_string(),
        readiness: readiness.to_string(),
        session: terminals.session_of(terminal),
    })
}

pub(crate) fn failed(id: String, reason: impl Into<String>) -> ControlResponse {
    ControlResponse::Failed {
        id,
        reason: reason.into(),
    }
}

/// A store refusal as a sentence: an ask refusal is already one.
fn why(error: HandleError) -> String {
    match error {
        // The deadline does not cancel the write, so it may still land.
        HandleError::Timeout => "qoop did not confirm in time; check qoop ask ls".to_string(),
        HandleError::Store(e) => e.to_string(),
    }
}

/// `T52` as terminal 52, `ubox/T2` and the like as a remote's (no terminal here), and the
/// spelling without the `T` too. `None` for what is neither.
pub fn agent_key(agent: &str) -> Option<(String, Option<u32>)> {
    let number = |s: &str| {
        let digits = s.strip_prefix('T').unwrap_or(s);
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.parse::<u32>().ok())
            .flatten()
    };
    match agent.split_once('/') {
        Some((machine, tail)) if !machine.is_empty() && number(tail).is_some() => {
            Some((format!("{machine}/T{}", number(tail)?), None))
        }
        Some(_) => None,
        None => number(agent).map(|n| (format!("T{n}"), Some(n))),
    }
}

/// The machine a card's agent is on, when it is another one: `cdev` for `cdev/T46`. `None` for
/// an agent on this machine and for what is no agent key. Every screen that names where a card
/// is from reads it here, so a card never wears the name of the machine that merely stores it.
pub fn remote_of(agent: &str) -> Option<&str> {
    match agent_key(agent)? {
        (_, None) => agent.split_once('/').map(|(machine, _)| machine),
        (_, Some(_)) => None,
    }
}

/// Whether the caller holds a terminal's token that is in qass's own space: the only one
/// that may write a card.
fn qass_speaks(agents: &AgentRegistry, caller: &Caller) -> Result<(), String> {
    qass_writes(agents, caller, "a card")
}

/// [`qass_speaks`], naming what is written (`a card`, `a message`) in its refusals.
fn qass_writes(agents: &AgentRegistry, caller: &Caller, what: &str) -> Result<(), String> {
    let (Some(terminal), Some(token)) = (caller.terminal, caller.token.as_deref()) else {
        return Err(format!("{what} is written from qass's own terminal"));
    };
    if !crate::tasks::admitted(agents, terminal, token) {
        return Err(format!(
            "the ask request for terminal {terminal} was refused"
        ));
    }
    if caller.space.as_deref() != Some(QASS_SPACE) {
        return Err(format!("{what} is written from qass's own space"));
    }
    Ok(())
}

fn info(
    (row, item, space): (AskRow, Option<crate::control::AskItem>, Option<String>),
) -> Option<AskInfo> {
    let body: AskCard = serde_json::from_str(&row.body).ok()?;
    Some(AskInfo {
        card: row.card,
        agent: row.agent,
        terminal: row.terminal.and_then(|t| u32::try_from(t).ok()),
        status: row.status,
        note: row.note,
        opened_at: row.opened_at,
        closed_at: row.closed_at,
        answer: row.answer,
        option: row.option,
        task: row.task,
        item,
        space,
        body,
    })
}

pub(crate) async fn read(
    id: String,
    all: bool,
    _terminals: &Arc<TerminalRegistry>,
    store: &StoreHandle,
) -> ControlResponse {
    match store
        .run(move |s| {
            // Each card with the board item it is about, when it is about one here: its plan
            // state and phase ride along, so no screen needs the board to read the card. Cards
            // share a few items: each is read once. A failed lookup leaves the card without its
            // item, never the inbox unread.
            let at = now();
            let mut known: HashMap<i64, Option<crate::control::AskItem>> = HashMap::new();
            let mut with_item = |rows: Vec<AskRow>, live: bool| -> Vec<_> {
                rows.into_iter()
                    .map(|r| {
                        let remote = r.agent.as_deref().is_some_and(|a| a.contains('/'));
                        let found = if remote {
                            None
                        } else {
                            s.item_of_card(r.task, r.terminal.filter(|_| live))
                                .ok()
                                .flatten()
                        };
                        let item = found.and_then(|(id, key)| {
                            known
                                .entry(id)
                                .or_insert_with(|| {
                                    let row = s.item_row(id, at).ok()?;
                                    Some(crate::control::AskItem {
                                        id,
                                        key,
                                        plan: match row.plan {
                                            qoop_store::plan::PlanState::None => String::new(),
                                            state => state.as_str().to_string(),
                                        },
                                        phase: row.phase.map(|(n, of, name)| {
                                            crate::control::PhaseInfo { n, of, name }
                                        }),
                                    })
                                })
                                .clone()
                        });
                        // The tab's space by its row, kept for a tab asleep or closed: a failed
                        // read leaves the card without it, never the inbox unread.
                        // A card with no terminal names its local agent by key (`T52`).
                        let space = r
                            .terminal
                            .or_else(|| {
                                let (_, t) = agent_key(r.agent.as_deref()?)?;
                                t.map(i64::from)
                            })
                            .filter(|_| !remote)
                            .and_then(|t| s.terminal_space(t, r.opened_at).ok().flatten());
                        (r, item, space)
                    })
                    .collect()
            };
            let live = with_item(s.live_asks()?, true);
            let ended = with_item(
                s.ended_asks(if all { ENDED_ALL } else { ENDED_SHOWN })?,
                false,
            );
            Ok((live, ended))
        })
        .await
    {
        Ok((live, ended)) => ControlResponse::Asks {
            id,
            live: live.into_iter().filter_map(info).collect(),
            ended: ended.into_iter().filter_map(info).collect(),
        },
        Err(e) => failed(id, why(e)),
    }
}

/// Why a draft card asks him: the daemon saw the agent stop on its own `waiting-human` stage.
const DRAFT_WHY: &str = "it stopped and waits for your answer";

/// Why a dialog draft asks him: a question dialog stayed up on the agent's screen.
const DIALOG_WHY: &str = "a question waits on its screen; qass answers it with your words";

/// How long a question dialog stays up before it gets a draft: qass wakes on the block at once
/// and often answers it first.
const DIALOG_DRAFT_SECS: u64 = 120;

/// Sets [`DIALOG_DRAFT_SECS`] instead, for a test that cannot wait two minutes.
const DIALOG_DRAFT_ENV: &str = "QOOP_DIALOG_DRAFT_SECS";

/// How long a question dialog stays up before it gets a draft, read once.
pub(crate) fn dialog_wait() -> Duration {
    static WAIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *WAIT.get_or_init(|| {
        Duration::from_secs(
            crate::legacy::var(DIALOG_DRAFT_ENV)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(DIALOG_DRAFT_SECS),
        )
    })
}

/// Whether a `blocked` label is a question dialog: the hook passes the notification type of
/// those two, and of nothing else it reports as blocked.
pub(crate) fn is_dialog(label: &str) -> bool {
    matches!(label, "elicitation_dialog" | "elicitation_url_dialog")
}

/// Words that offer the owner an action and wait for his go, in the forms agents end a turn
/// with: "istersen ... yaparım", "shall I". Cut boilerplate stays out ("let me know if", "if you
/// want"): those close nearly every report. Lowercase, ASCII spellings too, since agents often
/// write Turkish without its letters, and the dotted capital I lowercased.
const OFFERS: &[&str] = &[
    "istersen",
    "i̇stersen",
    "istiyorsan söyle",
    "i̇stiyorsan söyle",
    "istiyorsan soyle",
    "numarayla cevapla",
    "ister misin",
    "shall i ",
    "want me to ",
    "would you like",
];

/// Words that tell him what to say for his go ("'tamam' dersen ...", "demen yeter"); the quoted
/// answer closed by "de" or "deyin" is [`quoted`].
const SAY: &[&str] = &["dersen", "demen yeter"];

/// Words that leave an offer to a time he picks: "devam etmek istediğinde ... demen yeterli",
/// "ne zaman istersen oradan devam ederiz". Such a sentence tells him how to resume; it asks
/// nothing now. Lowercase, whole words, ASCII spellings and the dotted capital I lowercased too.
const LATER: &[&str] = &[
    "istediğinde",
    "i̇stediğinde",
    "istediginde",
    "istediğin zaman",
    "istedigin zaman",
    "ne zaman istersen",
    "hazır olduğunda",
    "hazir oldugunda",
    "when you want",
    "whenever",
    "when you're ready",
    "when you are ready",
];

/// A day that leaves what he is told to say to later (`yarın "devam et" demen yeterli`),
/// though not an offer to act then ("istersen yarın sabah deploy ederim").
const TOMORROW: &[&str] = &["yarın", "yarin", "tomorrow"];

/// Whether one of `words` stands in `lower` as whole words: no letter or digit right before or
/// after.
fn has_words(lower: &str, words: &[&str]) -> bool {
    words.iter().any(|word| {
        lower.match_indices(word).any(|(at, _)| {
            !lower[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
                && !lower[at + word.len()..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric)
        })
    })
}

/// The sentences of a paragraph: cut after a ".", "!" or "?" that a space follows, so a "2.6"
/// or a link's "?q=" stays inside its sentence.
fn sentences(text: &str) -> Vec<&str> {
    let (mut out, mut from) = (Vec::new(), 0);
    for (at, c) in text.char_indices() {
        if matches!(c, '.' | '!' | '?') && text[at + 1..].starts_with(char::is_whitespace) {
            out.push(&text[from..=at]);
            from = at + 1;
        }
    }
    out.push(&text[from..]);
    out.retain(|s| !s.trim().is_empty());
    out
}

/// The words a line asks him to say: a quote (`"`, `“ ”` or code ticks) closed right before
/// ` de` or ` deyin` and then a mark or the end ("`sil` de."), or, when `loose`, before ` dersen`
/// or ` demen` (`"prod'a al" demen yeterli`). "deyince", a report's "de çıkıyor" and a quote
/// followed by more words do not count. The last one in the line.
fn quoted(text: &str, loose: bool) -> Option<&str> {
    let text = text.trim_end();
    let follows = |rest: &str, words: &[&str], ends: fn(char) -> bool| {
        words.iter().any(|w| {
            rest.strip_prefix(w)
                .is_some_and(|after| after.chars().next().is_none_or(ends))
        })
    };
    text.rmatch_indices(['"', '”', '`'])
        .find_map(|(at, quote)| {
            let rest = text[at + quote.len()..].strip_prefix(' ')?.to_lowercase();
            let said = follows(&rest, &["deyin", "de"], |c| ".,;:)!".contains(c))
                || (loose && follows(&rest, &["dersen", "demen"], |c| !c.is_alphanumeric()));
            if !said {
                return None;
            }
            let open = if quote == "”" {
                '“'
            } else {
                quote.chars().next()?
            };
            let start = text[..at].rfind(open)? + open.len_utf8();
            Some(text[start..at].trim()).filter(|w| !w.is_empty())
        })
}

/// Whether a sentence of the paragraph offers him an action and asks for his go ([`OFFERS`],
/// [`SAY`], [`quoted`]) with nothing in it that leaves it to later ([`LATER`], [`TOMORROW`]).
fn offers(line: &str) -> bool {
    sentences(line).into_iter().any(|sentence| {
        let lower = format!(" {} ", sentence.trim().to_lowercase());
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(&format!(" {w}")));
        let say = has(SAY) || quoted(&lower, false).is_some();
        !has_words(&lower, LATER) && (has(OFFERS) || (say && !has_words(&lower, TOMORROW)))
    })
}

/// Whether a paragraph asks by a question's mark: a sentence in it ends in "?", or it closes on
/// the Turkish question word without its mark ("hazırlayayım mı").
fn asks_by_mark(line: &str) -> bool {
    let line = line
        .trim()
        .trim_end_matches(['.', '!', ' ', '*', '_', '`', '"', ')']);
    if line.ends_with('?') {
        return true;
    }
    // A question near its end: a "?" ending a word (not one in a link, `?q=`, or a ternary,
    // ` ? `), with at most one sentence after it ("Merge now or deploy first? Say which.").
    // Two or more after it is a write up that asked itself ("Why? Because ... Fixed.").
    if let Some(at) = line.rfind("? ").or_else(|| line.rfind("?*"))
        && line[..at].ends_with(|c: char| !c.is_whitespace())
        && line[at + 1..]
            .split_terminator(['.', '!', '?'])
            .filter(|s| !s.trim().trim_matches(['*', '_', '`', ')']).is_empty())
            .count()
            <= 1
    {
        return true;
    }
    matches!(
        line.rsplit(char::is_whitespace).next(),
        Some("mı" | "mi" | "mu" | "mü")
    )
}

/// The nouns for his answer an agent names when it waits on him, with his possessive ending
/// ("onayını": your approval). ASCII spellings too.
const HIS_WORD: &[&str] = &[
    "onayını",
    "onayini",
    "onayınızı",
    "cevabını",
    "cevabini",
    "cevabınızı",
    "yanıtını",
    "yanitini",
    "kararını",
    "kararini",
    "seçimini",
    "secimini",
    "iznini",
];

/// The Turkish words for waiting: "bekliyorum", "bekliyor", not "beklemiyorum" or "beklerken".
const WAITS: &[&str] = &["bekliyorum", "bekliyor"];

/// Turkish for "I need your approval", with no noun in front of it to read.
const NEEDS_HIM: &[&str] = &["onayın lazım", "onayın gerekiyor", "onayına ihtiyacım var"];

/// The English words for waiting on him ("waiting for your approval") and, after them, what the
/// wait is for.
const WAIT_ON: &[&str] = &[
    "waiting for your",
    "waiting on your",
    "awaiting your",
    "need your",
    "needs your",
];
const WAIT_FOR: &[&str] = &[
    "approval",
    "answer",
    "decision",
    "word",
    "ok",
    "go",
    "go-ahead",
    "reply",
    "permission",
    "confirmation",
    "pick",
    "choice",
];

/// A sentence without its parenthesised parts, nested ones too: "Ek eval için (~$0,55) onayını
/// bekliyorum" reads as "Ek eval için  onayını bekliyorum".
fn without_parens(text: &str) -> String {
    let mut depth = 0usize;
    text.chars()
        .filter(|&c| match c {
            '(' => {
                depth += 1;
                false
            }
            ')' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

/// Whether a lowercase sentence waits for his answer in Turkish: one of [`HIS_WORD`] then one of
/// [`WAITS`], or [`NEEDS_HIM`]. The noun counts only when it starts the sentence or follows
/// "senin", "sizin" or "için": a word of any other kind before it (a genitive "reviewer'ının",
/// a noun "Review kararını") makes the wait one on someone else.
fn waits_in_turkish(lower: &str) -> bool {
    if has_words(lower, NEEDS_HIM) {
        return true;
    }
    let words: Vec<&str> = lower
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    words.iter().enumerate().any(|(at, word)| {
        HIS_WORD.contains(word)
            && (at == 0 || matches!(words[at - 1], "senin" | "sizin" | "için"))
            && words.get(at + 1).is_some_and(|w| WAITS.contains(w))
    })
}

/// Whether a lowercase sentence waits for his answer in English: one of [`WAIT_ON`] and right
/// after it one of [`WAIT_FOR`], unless the sentence says the wait is not on him.
fn waits_in_english(lower: &str) -> bool {
    if has_words(lower, &["not", "nothing", "no longer"]) || lower.contains("n't") {
        return false;
    }
    let padded = format!(" {lower} ");
    WAIT_ON.iter().any(|on| {
        let on = format!(" {on} ");
        padded.match_indices(&on).any(|(at, _)| {
            padded[at + on.len()..]
                .split_whitespace()
                .next()
                .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
                .is_some_and(|w| WAIT_FOR.contains(&w))
        })
    })
}

/// Whether a sentence of the paragraph says the agent waits for HIS word ("senin onayını
/// bekliyorum", "waiting for your approval"): it asks him with no "?" and no offer, and a turn
/// that ends so is a question left to him. Read per sentence ([`waits_in_turkish`],
/// [`waits_in_english`]), narrow on purpose since a wrong one files a card in his inbox, and
/// never for a sentence that leaves it to later ([`LATER`], [`TOMORROW`]).
fn waits_on_him(line: &str) -> bool {
    sentences(line).into_iter().any(|sentence| {
        let lower = sentence.to_lowercase().replace("i\u{307}", "i");
        !has_words(&lower, LATER) && !has_words(&lower, TOMORROW) && {
            let lower = without_parens(&lower);
            waits_in_turkish(&lower) || waits_in_english(&lower)
        }
    })
}

/// Whether the end of a turn waits on the owner: its last paragraph asks him something, by its
/// mark ([`asks_by_mark`]), by an offer ([`offers`]) or by saying it waits for his word
/// ([`waits_on_him`]), and none of the agent's sub-agents still
/// runs. The one rule the daemon reads a turn's end by. One that ends with its sub-agents at
/// work is woken by them, so a question there was put to them (a reviewer it briefed), not to
/// him; a question for him is still there at the turn that ends once they are done. Shells do
/// not count: a dev server never ends, and would keep him from ever being asked.
///
/// The paragraph is read whole from `said` (the hook's closing words) when it came: the label
/// keeps only both ends of a long one, and a "?" or a "yarın" in its middle counts. The label
/// still offers when the whole paragraph leaves nothing to later, since it keeps the code ticks
/// of a quoted answer that `said` drops; with an older hook, or a paragraph past the hook's own
/// cap (it ends in "…"), the label alone decides.
pub(crate) fn turn_asks_him(
    label: Option<&str>,
    said: Option<&str>,
    subagents_running: usize,
) -> bool {
    let Some(label) = label else {
        return false;
    };
    let text = said
        .map(|s| s.rsplit_once("\n\n").map_or(s, |(_, last)| last).trim())
        .filter(|w| !w.is_empty() && !w.ends_with('\u{2026}'))
        .unwrap_or(label);
    let later = |text: &str| {
        let lower = text.to_lowercase();
        has_words(&lower, LATER) || has_words(&lower, TOMORROW)
    };
    subagents_running == 0
        && (asks_by_mark(text)
            || offers(text)
            || waits_on_him(text)
            || (offers(label) && !later(text)))
}

/// Whether a prompt is one nobody typed: the harness's notice that the agent's own background
/// work ended, or another agent's message, or the one it types for an agent team's teammate
/// (`Another Claude session sent a message:` and its `<teammate-message ..>` block). None of
/// these answers a question the agent left him, nor does qass's `While E7 waits on the owner:
/// ...`, which sets it to the work the question does not hold up and keeps the question open for
/// his answer.
pub(crate) fn not_his(prompt: &str) -> bool {
    let prompt = untagged(unwrapped(prompt)).trim_start();
    prompt.starts_with("<task-notification")
        || prompt.starts_with("<agent-message")
        || prompt.starts_with("Another Claude session sent a message")
        || prompt.starts_with("<teammate-message")
        || card_after(prompt, "While ").is_some_and(|card| {
            prompt["While ".len() + card.len()..].starts_with(" waits on the owner")
        })
}

/// Whether a prompt is the owner's own, typed to this agent: none of [`not_his`], no
/// [`sender_tag`] of another tab in front of it, and not the line that carries his inbox
/// answer (`The owner answered Q12`). What brings back a question he left.
pub fn his_own(prompt: &str) -> bool {
    let head = unwrapped(prompt);
    !head.is_empty()
        && !not_his(head)
        && untagged(head).len() == head.len()
        && card_in_prompt(head).is_none()
}

/// A handle for a draft: the first word of the agent's name in lowercase ASCII letters and
/// digits, then `tail`: its task id, so no two drafts share one ("api52"), or for an agent
/// with no task `-t` and its terminal, which no task's handle can be ("api-t3").
fn draft_handle(name: &str, tail: impl std::fmt::Display) -> String {
    let word: String = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("agent")
        .to_ascii_lowercase()
        .chars()
        .take(20)
        .collect();
    format!("{word}{tail}")
}

/// One line of at most [`crate::control::ASK_FIELD_MAX`] characters, as a card value must be.
fn card_value(text: &str) -> String {
    qoop_store::task::one_line(text)
        .chars()
        .take(crate::control::ASK_FIELD_MAX)
        .collect()
}

/// A card's question: one line of at most [`crate::control::ASK_QUESTION_MAX`] characters, cut
/// at a word with an ellipsis when longer.
fn question_value(text: &str) -> String {
    let line = qoop_store::task::one_line(text);
    let max = crate::control::ASK_QUESTION_MAX;
    if line.chars().count() <= max {
        return line;
    }
    let head: String = line.chars().take(max - 1).collect();
    let cut = head
        .rfind(' ')
        .filter(|&at| at > max / 2)
        .unwrap_or(head.len());
    format!("{}\u{2026}", head[..cut].trim_end())
}

/// One option the daemon writes: its label, why it is offered, and the words the pick sends.
type Fixed<'a> = (&'a str, &'a str, &'a str);

/// Yes to a question that waits on yes or no.
const YES: Fixed<'static> = ("Yes", "yes to its question", "Yes, go ahead.");

/// No to it.
const NO: Fixed<'static> = ("No", "no to its question", "No, leave it.");

/// For an open question the daemon cannot read choices from: the agent decides by its own
/// recommendation, or leaves it.
const OPEN_OPTIONS: [Fixed<'static>; 2] = [
    (
        "Go with your recommendation",
        "it decides by what it recommends",
        "Go with what you recommend. If you have no recommendation, or it needs something only I can do, say so.",
    ),
    (
        "Leave it for now",
        "nothing more on it for now",
        "Leave this for now and do nothing more on it.",
    ),
];

/// A plan that waits for qass: qass's own two, approve it or drop the item
/// (`skills/qass/plans.md`).
const PLAN_OPTIONS: [Fixed<'static>; 2] = [
    (
        "Approve the plan",
        "the plan as written",
        "Approve the plan as written.",
    ),
    (
        "Drop the plan",
        "the item closes unbuilt",
        "Drop this item: close it unbuilt.",
    ),
];

/// A question dialog on an agent's screen, which qass answers.
const DIALOG_OPTIONS: [Fixed<'static>; 2] = [
    (
        "Answer it as you judge best",
        "qass answers it by your rules",
        "Answer the question on its screen as you judge best by my rules; if it needs my decision, ask me.",
    ),
    (
        "Close it without answering",
        "the question goes unanswered",
        "Close the question on its screen without answering it.",
    ),
];

/// qass not watching: start its watcher again, or leave it off.
const UNWATCHED_OPTIONS: [Fixed<'static>; 2] = [
    (
        "Start watching again",
        "qass watches your agents again",
        "Start your watcher again.",
    ),
    (
        "Leave it off",
        "nobody watches until you say",
        "Leave your watcher off for now.",
    ),
];

/// Options keyed `a` on, each value one card line.
fn keyed(options: &[Fixed]) -> Vec<AskOption> {
    options
        .iter()
        .zip(["a", "b", "c", "d"])
        .map(|(&(label, reason, words), key)| AskOption {
            key: key.to_string(),
            label: card_value(label),
            reason: card_value(reason),
            words: card_value(words),
        })
        .collect()
}

/// A card as its body is filed, or none when it breaks the card format (two to four options
/// among the rules): the one door every draft goes through, so none reaches his inbox without
/// options again. A refusal is a bug, said in the log.
fn draft_body(card: &AskCard) -> Option<String> {
    let problems = card.problems();
    if !problems.is_empty() {
        crate::say!("qoopd: a draft card was not filed: {}", problems.join("; "));
        return None;
    }
    serde_json::to_string(card).ok()
}

/// Two to four options for the question a turn ended on, from its own words where it names
/// them: the ways an either-or question offers ([`either_or`]), the words it asked him to say
/// ([`quoted`], read from `label` too, which keeps code ticks the whole question lost), else
/// its recommendation or leaving it for an open question ([`open_question`]), else yes or no.
fn draft_options(question: &str, label: &str) -> Vec<AskOption> {
    let ways = either_or(question);
    if !ways.is_empty() {
        let named: Vec<Fixed> = ways
            .iter()
            .map(|w| (w.as_str(), "one of the ways it named", w.as_str()))
            .collect();
        return keyed(&named);
    }
    if let Some(word) = quoted(question, true).or_else(|| quoted(label, true)) {
        return keyed(&[(word, "the answer it asked for", word), NO]);
    }
    if open_question(question) {
        return keyed(&OPEN_OPTIONS);
    }
    keyed(&[YES, NO])
}

/// The question of a paragraph: its last sentence that ends in "?", without the mark, when at
/// most one sentence follows it (as [`asks_by_mark`] reads a question near the end).
fn last_question(text: &str) -> Option<&str> {
    let all = sentences(text);
    fn bare(s: &str) -> &str {
        s.trim().trim_end_matches(['*', '_', '`', '"', ')'])
    }
    let at = all.iter().rposition(|s| bare(s).ends_with('?'))?;
    (all.len() - at <= 2).then(|| {
        bare(all[at])
            .trim_end_matches('?')
            .trim_start_matches(['*', '_'])
            .trim()
    })
}

/// `text` cut at `sep` where it stands outside parentheses, quotes and code.
fn split_top<'a>(text: &'a str, sep: &str) -> Vec<&'a str> {
    let (mut depth, mut quoted, mut pieces, mut from) = (0i32, false, Vec::new(), 0);
    for (at, c) in text.char_indices() {
        match c {
            '(' | '“' => depth += 1,
            ')' | '”' => depth -= 1,
            '"' | '`' => quoted = !quoted,
            _ => {}
        }
        if at >= from && depth == 0 && !quoted && text[at..].starts_with(sep) {
            pieces.push(&text[from..at]);
            from = at + sep.len();
        }
    }
    pieces.push(&text[from..]);
    pieces
}

/// The Turkish question word a piece of an either-or question ends on ("şimdi mi").
const PARTICLES: [&str; 4] = [" mı", " mi", " mu", " mü"];

/// The ways an either-or question names ([`last_question`]), split once on " yoksa ", or on
/// " or " when both sides are short ("Merge now or deploy first?"), outside parentheses, quotes
/// and code. The left side loses an intro up to its last ": ", and splits on ", " when every
/// piece ends on the question word ("A mı, B mi, yoksa C mi?"); each way loses that word. None
/// unless there are two to four ways, none empty and none a bare "no".
fn either_or(question: &str) -> Vec<String> {
    let Some(sentence) = last_question(question) else {
        return Vec::new();
    };
    let short = |s: &str| s.split_whitespace().count() <= 6;
    let (left, right) = match (
        split_top(sentence, " yoksa ").as_slice(),
        split_top(sentence, " or ").as_slice(),
    ) {
        ([left, right], [_]) => (*left, *right),
        ([_], [left, right]) if short(left) && short(right) => (*left, *right),
        _ => return Vec::new(),
    };
    let left = split_top(left, ": ").pop().unwrap_or(left);
    let left = left.trim().trim_end_matches(',').trim();
    let commas = split_top(left, ", ");
    let asking = |p: &&str| PARTICLES.iter().any(|q| p.trim_end().ends_with(q));
    let lefts = if commas.len() > 1 && commas.iter().all(asking) {
        commas
    } else {
        vec![left]
    };
    let ways: Vec<String> = lefts
        .into_iter()
        .chain([right])
        .map(|p| {
            let p = p.trim().trim_matches(['*', '_']).trim();
            let p = PARTICLES
                .iter()
                .find_map(|q| p.strip_suffix(q))
                .unwrap_or(p);
            p.trim().to_string()
        })
        .collect();
    let bare = |w: &String| {
        matches!(
            w.to_lowercase().as_str(),
            "" | "no" | "not" | "değil" | "degil"
        )
    };
    if (2..=4).contains(&ways.len()) && !ways.iter().any(bare) {
        ways
    } else {
        Vec::new()
    }
}

/// Words that open a question with no yes or no answer ("ne gösterilsin?", "which one?").
/// Whole words; "hangi" also as the start of one ("hangisi").
const OPEN_WORDS: &[&str] = &[
    "ne", "neyi", "neye", "neden", "niye", "nerede", "nereye", "nasıl", "nasil", "kaç", "kac",
    "kim", "what", "which", "how", "where", "who", "why",
];

/// Whether a question is open: its question ([`last_question`]) holds an open word
/// ([`OPEN_WORDS`]), or, with no "?" at all, one of its sentences starts with one ("Hangi
/// numarayı istediğini yaz").
fn open_question(question: &str) -> bool {
    let open = |word: &str| {
        let word = word.to_lowercase();
        OPEN_WORDS.contains(&word.as_str()) || word.starts_with("hangi")
    };
    fn words(s: &str) -> impl Iterator<Item = &str> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
    }
    match last_question(question) {
        Some(sentence) => words(sentence).any(open),
        // A "?" far from the end is a write-up that asked itself ("Why? Because ..."), no
        // question to him.
        None if question.contains('?') => false,
        None => question
            .split(['.', '!', ':'])
            .any(|s| words(s).next().is_some_and(open)),
    }
}

/// How often the daemon looks for a plan that waited too long for qass.
const STALE_LOOK: Duration = Duration::from_secs(60);

/// Plans that waited [`qoop_store::plan::STALE_SECS`] for qass, with no card open on their
/// item: the owner is told once per version of the plan, with a draft card on the agent that
/// linked it. The card keeps no conversation, so his answer reaches qass, which records it.
/// Its own clock: the schedules loop sleeps while none is due.
pub(crate) fn watch_stale_plans(
    agents: Arc<AgentRegistry>,
    connections: Arc<ConnectionRegistry>,
    store: StoreHandle,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(STALE_LOOK);
        loop {
            tick.tick().await;
            stale_plans_once(&agents, &connections, &store).await;
            leave_once(&agents, &connections, &store).await;
        }
    });
}

/// How long an open card waits for him before it is set aside as left: 96% of his answers
/// come within a day.
const LEAVE_SECS: u64 = 24 * 3600;

/// Overrides [`LEAVE_SECS`], read once: for a test or a real run that cannot wait a day.
const LEAVE_ENV: &str = "QOOP_LEAVE_SECS";

fn leave_after() -> i64 {
    static AFTER: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *AFTER.get_or_init(|| {
        let secs = crate::legacy::var(LEAVE_ENV)
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(LEAVE_SECS);
        i64::try_from(secs).unwrap_or(i64::MAX)
    })
}

/// Set aside every card he left unanswered for [`leave_after`] ([`qoop_store::Store::leave_asks`]),
/// on the same look as stale plans. A failure waits for the next look.
pub(crate) async fn leave_once(
    agents: &AgentRegistry,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let after = leave_after();
    if let Ok(left) = store.run(move |s| s.leave_asks(now(), after)).await
        && left > 0
    {
        crate::say!("qoopd: {left} question(s) unanswered for {after} s set aside as left");
        connections.asks_changed();
        // A task that waited on him may have gone back to its stage before the wait.
        agents.tasks_changed();
    }
}

pub(crate) async fn stale_plans_once(
    agents: &AgentRegistry,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let at = now();
    // No qass on this Mac: nobody approves here, and the inbox the card would go to is qass's.
    // A tab or a space the owner keeps from qass is his: no card, no stage moved.
    let Ok(stale) = store
        .run(move |s| {
            if !s.workspaces()?.iter().any(|w| w.name == QASS_SPACE) {
                return Ok(Vec::new());
            }
            let (spaces, tabs) = s.qass_skips()?;
            let mut out = Vec::new();
            for plan in s.stale_plans(at)? {
                let space = s.task(plan.item)?.and_then(|t| t.workspace);
                if !tabs.contains(&plan.terminal) && space.is_none_or(|w| !spaces.contains(&w)) {
                    out.push(plan);
                }
            }
            Ok(out)
        })
        .await
    else {
        return;
    };
    for plan in stale {
        let mut told = false;
        if let Ok(terminal) = u32::try_from(plan.terminal) {
            // Waiting first, so the draft and every reader of the stage agree.
            let t = plan.terminal;
            if matches!(
                store.run(move |s| s.wait_on_owner(t, at)).await,
                Ok(Some(_))
            ) {
                agents.tasks_changed();
            }
            told = file_waiting(
                terminal,
                None,
                // The first 8 characters of its hash: what qass approves it by.
                Some(format!(
                    "{} plan waits for qass: approve it, or say what to change (hash {})",
                    plan.key,
                    plan.hash.chars().take(8).collect::<String>()
                )),
                None,
                true,
                (agents, connections, store),
            )
            .await;
        }
        // Marked only once he was told, so a plan whose card could not be made is tried again
        // on the next look.
        if !told {
            continue;
        }
        let (item, hash) = (plan.item, plan.hash);
        if let Err(e) = store
            .run(move |s| s.mark_stale_carded(item, &hash, at))
            .await
        {
            crate::say!("qoopd: a stale plan's mark: {}", why(e));
        }
    }
}

/// The agent in `terminal` ended its turn asking the owner, its task in `waiting-human`: a
/// draft card, so his inbox shows it even when qass wrote nothing. Only on a Mac with qass's
/// space (the inbox lives there), never over a live card, once a waiting spell. Its options
/// come from the question ([`draft_options`]); his own words still go to the agent by the
/// worker route. No question, no card: a turn that only says where it stands asks him nothing,
/// whatever stage it set. Never in the way of the report that called it: a failure is dropped.
///
/// The card carries the agent's own words, never the owner's: a task qoop opened when the
/// agent changed files has his cut prompt for a goal, so that goal is neither the question nor
/// the "doing" line.
pub(crate) async fn draft_waiting(
    terminal: u32,
    name: Option<String>,
    question: Option<String>,
    session: Option<String>,
    hands: (&AgentRegistry, &Arc<ConnectionRegistry>, &StoreHandle),
) -> bool {
    file_waiting(terminal, name, question, session, false, hands).await
}

/// [`draft_waiting`], for a plan that waits for qass when `plan`: the agent goes on with its
/// item, so its work does not end the card, and the options are qass's two for a plan.
async fn file_waiting(
    terminal: u32,
    name: Option<String>,
    question: Option<String>,
    session: Option<String>,
    plan: bool,
    (agents, connections, store): (&AgentRegistry, &Arc<ConnectionRegistry>, &StoreHandle),
) -> bool {
    let Some(question) = question.filter(|q| !q.trim().is_empty()) else {
        return false;
    };
    // The turn's own words belong to the card of the turn that ended: a plan's card says its
    // own line, never whatever the agent last asked.
    let said = (!plan).then(|| agents.said(terminal)).flatten();
    let made = store
        .run(move |s| {
            let Some(task) = s.open_task_of(i64::from(terminal))? else {
                return Ok(None);
            };
            if task.stage != "waiting-human"
                || !s.workspaces()?.iter().any(|w| w.name == QASS_SPACE)
            {
                return Ok(None);
            }
            let name = name.unwrap_or_else(|| format!("terminal {terminal}"));
            let owner_words = s.goal_is_prompt(task.id)?;
            // The turn's own words when the hook sent them: the whole question, and what it
            // did just before. The cut label stands in when it did not (an older hook).
            let (before, whole) = match &said {
                Some((before, last)) => (before.clone(), Some(last.clone())),
                None => (None, None),
            };
            let asks = whole
                .filter(|w| !w.trim().is_empty())
                .unwrap_or_else(|| question.clone());
            // With no paragraph before the question, the goal is already "what he asked" (or
            // his own words, never shown): the task's number names the work.
            let doing = match before.filter(|b| !b.trim().is_empty()) {
                Some(before) => before,
                None if owner_words || said.is_some() => format!("task #{}", task.id),
                None => task.goal.clone(),
            };
            let card = AskCard {
                handle: draft_handle(&name, task.id),
                urgency: "now".to_string(),
                // What he asked, in the agent's words once it rewrote the goal: never his own
                // cut prompt shown back to him.
                asked: (!owner_words)
                    .then(|| card_value(&task.goal))
                    .filter(|a| !a.trim().is_empty()),
                doing: card_value(&doing),
                why: DRAFT_WHY.to_string(),
                asks: question_value(&asks),
                options: if plan {
                    keyed(&PLAN_OPTIONS)
                } else {
                    draft_options(&asks, &question)
                },
                pick: None,
            };
            let Some(body) = draft_body(&card) else {
                return Ok(None);
            };
            let file = if plan {
                qoop_store::Store::add_plan_draft
            } else {
                qoop_store::Store::add_draft
            };
            file(
                s,
                &format!("T{terminal}"),
                i64::from(terminal),
                session.as_deref(),
                &body,
                now(),
            )
        })
        .await;
    let drafted = matches!(made, Ok(Some(_)));
    if drafted {
        crate::telemetry::count(crate::telemetry::Event::DraftAsked);
        connections.asks_changed();
    }
    drafted
}

/// The agent in `terminal` still shows the question dialog its blocked report of `since`
/// opened: a draft card, "a question on its screen", task or not. Never for qass's own tab,
/// only on a Mac with qass's space, and once a spell. His answer goes to qass, since a blocked
/// agent takes no words, and qass answers the dialog. A failure is dropped.
pub(crate) async fn draft_dialog(
    terminal: u32,
    since: i64,
    name: Option<String>,
    (terminals, agents, connections, store): Hands<'_>,
) {
    // Still blocked: an answer given at the desk can leave a long tool running with no event.
    if !standing(agents, terminals, terminal).is_some_and(|s| s.state == "blocked")
        || qass_terminal(terminals, agents, store).await == Some(terminal)
    {
        return;
    }
    let session = terminals.session_of(terminal);
    let made = store
        .run(move |s| {
            if !s.workspaces()?.iter().any(|w| w.name == QASS_SPACE) {
                return Ok(None);
            }
            let task = s.open_task_of(i64::from(terminal))?;
            let name = name.unwrap_or_else(|| format!("terminal {terminal}"));
            let handle = match &task {
                Some(task) => draft_handle(&name, task.id),
                None => draft_handle(&name, format!("-t{terminal}")),
            };
            let card = AskCard {
                handle,
                urgency: "now".to_string(),
                asked: None,
                doing: card_value(task.as_ref().map_or("no open task", |t| t.goal.as_str())),
                why: DIALOG_WHY.to_string(),
                asks: card_value(&format!(
                    "{name} (T{terminal}) has a question on its screen"
                )),
                options: keyed(&DIALOG_OPTIONS),
                pick: None,
            };
            let Some(body) = draft_body(&card) else {
                return Ok(None);
            };
            s.add_dialog_draft(
                &format!("T{terminal}"),
                i64::from(terminal),
                session.as_deref(),
                &body,
                since,
                now(),
            )
        })
        .await;
    if matches!(made, Ok(Some(_))) {
        crate::telemetry::count(crate::telemetry::Event::DialogAsked);
        connections.asks_changed();
    }
}

/// The agent in `terminal` ended its turn of `since` asking the owner, and the wait is over:
/// when that end is still its newest event (no prompt, tool or turn came after) and it is not
/// qass, its open task waits on him and his inbox gets the draft. No task, no card: an edit
/// opens one. A failure is dropped.
pub(crate) async fn wait_on_question(
    terminal: u32,
    since: i64,
    name: Option<String>,
    question: String,
    (terminals, agents, connections, store): Hands<'_>,
) {
    // Its label too: two turn ends can share a second.
    let still = agents
        .focus_events(terminal)
        .last()
        .is_some_and(|e| e.kind == "done" && e.at_unix == since && e.label == question);
    if !still || qass_terminal(terminals, agents, store).await == Some(terminal) {
        return;
    }
    let now = now();
    let waits = store
        .run(move |s| s.wait_on_owner(i64::from(terminal), now))
        .await;
    if !matches!(waits, Ok(Some(_))) {
        return;
    }
    agents.tasks_changed();
    draft_waiting(
        terminal,
        name,
        Some(question),
        terminals.session_of(terminal),
        (agents, connections, store),
    )
    .await;
}

/// The agent in `terminal` reported a tool or a prompt: the dialog it showed is gone, and so is
/// its draft.
pub(crate) async fn dialog_ended(
    terminal: u32,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let closed = store
        .run(move |s| s.close_dialog_drafts(i64::from(terminal), now()))
        .await;
    if matches!(closed, Ok(true)) {
        connections.asks_changed();
    }
}

/// The agent in `terminal` ran a tool, or took a prompt somebody typed: it works again, so the
/// waiting draft its last turn left is stale. A stage that lagged behind (his input came
/// before the wait began) cannot keep it open.
pub(crate) async fn working_again(
    terminal: u32,
    at: i64,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let closed = store
        .run(move |s| s.close_waiting_drafts(i64::from(terminal), at))
        .await;
    if matches!(closed, Ok(true)) {
        connections.asks_changed();
    }
}

/// A card closed because its answer was told in the chat: the head names the card, and the tab
/// it was typed in is no matter (qass relays to the lead as often as to the worker the card is
/// about). An `open` card, or a `passed` one (his inbox answer reached qass, and this is qass
/// passing it on); never a `queued` one, which the daemon still has to type. The card's agent
/// stops waiting too when it still waits on that question ([`qoop_store::Store::relay_answered`]),
/// so no board says it waits on him after he answered.
pub(crate) async fn relayed(
    label: Option<&str>,
    typed_in: u32,
    agents: &AgentRegistry,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let Some(card) = label.and_then(card_in_prompt) else {
        return;
    };
    let ended = store
        .run(move |s| {
            let moved = s.relay_answered(&card, i64::from(typed_in), now())?;
            let closed = match s.ask(&card)? {
                Some(row) if matches!(row.status.as_str(), "open" | "passed") => {
                    s.close_ask(&card, "answered in chat", now())?
                }
                _ => false,
            };
            Ok::<_, qoop_store::StoreError>((moved, closed))
        })
        .await;
    let Ok((moved, closed)) = ended else {
        return;
    };
    if let Some(terminal) = moved.and_then(|t| u32::try_from(t).ok()) {
        agents.tasks_changed();
        agents.announce(terminal);
    }
    if moved.is_some() || closed {
        connections.asks_changed();
    }
}

/// `E7` (qass's card), `W12` (the daemon's draft) or `Q3` (the agent's own) from a prompt head that starts `The owner
/// answered E7`, matched whole so it never reads E70 as E7.
fn card_in_prompt(head: &str) -> Option<String> {
    card_after(
        untagged(unwrapped(head)).trim_start(),
        "The owner answered ",
    )
}

/// The words `qoop prompt` put before what another tab wrote: `[from <name>, tab <n>]`, so the
/// agent reading it knows who wrote and where to answer. `name` comes in already plain.
pub fn sender_tag(name: &str, tab: u32) -> String {
    format!("[from {name}, tab {tab}]")
}

/// A prompt head without the `<pasted_content ..>` tag a long typed text comes wrapped in: the
/// agent's program adds it, whoever typed.
fn unwrapped(head: &str) -> &str {
    let head = head.trim_start();
    head.strip_prefix("<pasted_content")
        .and_then(|rest| rest.split_once('>'))
        .map_or(head, |(_, body)| body.trim_start())
}

/// A prompt head without the [`sender_tag`] in front of it, if one is there: what follows is
/// matched as the sender wrote it.
fn untagged(head: &str) -> &str {
    let Some(rest) = head.strip_prefix("[from ") else {
        return head;
    };
    rest.split_once("] ")
        .filter(|(inside, _)| {
            inside
                .rsplit_once(", tab ")
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map_or(head, |(_, after)| after)
}

/// The card a head names right after `prefix`, matched whole.
fn card_after(head: &str, prefix: &str) -> Option<String> {
    let rest = head.strip_prefix(prefix)?;
    let kind = rest
        .chars()
        .next()
        .filter(|c| matches!(c, 'E' | 'W' | 'Q'))?;
    let rest = &rest[1..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = rest[digits.len()..].chars().next();
    (!digits.is_empty() && after.is_none_or(|c| !c.is_alphanumeric()))
        .then(|| format!("{kind}{digits}"))
}

/// `name` is the asking agent's name, read for an `Ask` only: its card's handle.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write(
    id: String,
    caller: Caller,
    name: Option<String>,
    action: AskOp,
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) -> ControlResponse {
    let named = match &action {
        AskOp::Add { card, .. }
        | AskOp::Close { card, .. }
        | AskOp::Dismiss { card }
        | AskOp::Answer { card, .. } => card.clone(),
        AskOp::Ask { .. } | AskOp::Say { .. } => String::new(),
    };
    let result = match action {
        AskOp::Add {
            card,
            agent,
            body,
            via_qass,
            replaces,
        } => {
            if let Err(reason) = qass_speaks(agents, &caller) {
                return failed(id, reason);
            }
            match add(&card, agent, *body, (via_qass, &replaces), terminals, store).await {
                Ok(AskResult::Added) => {
                    crate::telemetry::count(crate::telemetry::Event::QassAsked);
                    AskResult::Added
                }
                Ok(result) => result,
                Err(reason) => return failed(id, reason),
            }
        }
        AskOp::Close { card, note } => {
            if let Err(reason) = qass_speaks(agents, &caller) {
                return failed(id, reason);
            }
            match close(&card, &note, store).await {
                Ok(AskResult::Closed) => {
                    crate::telemetry::count(crate::telemetry::Event::ClosedByQass);
                    AskResult::Closed
                }
                Ok(result) => result,
                Err(reason) => return failed(id, reason),
            }
        }
        AskOp::Dismiss { card } => {
            if caller.terminal.is_some() {
                return failed(id, "a card is put away by the owner, not from a terminal");
            }
            // Read before it closes: the agent may end a turn while the card closes.
            let waits = wait_of(&card, store).await;
            match close(&card, "dismissed", store).await {
                Ok(AskResult::Closed) => {
                    crate::telemetry::count(crate::telemetry::Event::Dismissed);
                    if let Some(terminal) = waits {
                        agents.put_away(terminal, None);
                    }
                    AskResult::Closed
                }
                Ok(result) => result,
                Err(reason) => return failed(id, reason),
            }
        }
        AskOp::Say { items, text } => {
            if let Err(reason) = qass_writes(agents, &caller, "a message") {
                return failed(id, reason);
            }
            if items.is_empty() {
                return failed(id, "name the board items it is about: --item <KEY>");
            }
            let at = now();
            let (terminal, space) = (caller.terminal.unwrap_or_default(), caller.space.clone());
            let tell = connections.clone();
            // Sent from inside the write, once it is committed: a write that outlives the store's
            // deadline still reaches the phone, and nothing is said that was not kept.
            let said = store
                .run(move |s| {
                    let said = s.say_items(&items, &text, at)?;
                    if let Ok(said) = &said {
                        tell.qass_said(crate::control::EventMessage::QassSaid {
                            id: said.id,
                            at,
                            text: said.text.clone(),
                            items: said
                                .items
                                .iter()
                                .map(|t| crate::control::SaidItem {
                                    key: t.key.clone(),
                                    title: t.title.clone(),
                                    space: t.space.clone(),
                                })
                                .collect(),
                            terminal,
                            space,
                        });
                    }
                    Ok(said)
                })
                .await;
            return match said {
                Ok(Ok(_)) => {
                    agents.tasks_changed();
                    ControlResponse::AskWritten {
                        id,
                        card: named,
                        result: AskResult::Said,
                    }
                }
                Ok(Err(reason)) => failed(id, reason),
                // The write may still land, and its message with it.
                Err(HandleError::Timeout) => failed(
                    id,
                    "qoop did not confirm in time; the message may still go out",
                ),
                Err(e) => failed(id, why(e)),
            };
        }
        AskOp::Ask {
            asks,
            options,
            pick,
        } => {
            match agent_ask(
                asks,
                options,
                pick,
                (&caller, name),
                (terminals, agents, store),
            )
            .await
            {
                Ok(card) => {
                    connections.asks_changed();
                    return ControlResponse::AskWritten {
                        id,
                        card,
                        result: AskResult::Added,
                    };
                }
                Err(reason) => return failed(id, reason),
            }
        }
        AskOp::Answer {
            card,
            option,
            text,
            seen,
            to_qass,
        } => {
            if caller.terminal.is_some() {
                return failed(id, "a card is answered by the owner, not from a terminal");
            }
            // Handed to qass: his answer is the line qass decides on, no option of his.
            let (option, text) = match to_qass {
                true => (None, Some(HANDED_WORDS.to_string())),
                false => (option, text),
            };
            match answer(
                &card,
                option,
                text,
                seen,
                to_qass,
                (terminals, agents, connections, store),
            )
            .await
            {
                Ok(result) => result,
                Err(reason) => return failed(id, reason),
            }
        }
    };
    connections.asks_changed();
    ControlResponse::AskWritten {
        id,
        card: named,
        result,
    }
}

async fn add(
    card: &str,
    agent: Option<String>,
    body: AskCard,
    (via_qass, replaces): (bool, &[String]),
    terminals: &Arc<TerminalRegistry>,
    store: &StoreHandle,
) -> Result<AskResult, String> {
    let problems = body.problems();
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    if !card.starts_with('E') || card.len() < 2 || !card[1..].bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "{card} is not a card number: E<n> from escalate.sh new"
        ));
    }
    let (agent, terminal) = match agent.as_deref().map(agent_key) {
        None => (None, None),
        Some(Some((key, terminal))) => (Some(key), terminal),
        Some(None) => {
            return Err("the agent is T<n>, <machine>/T<n>, or - for none".to_string());
        }
    };
    // With no conversation on the card, his answer routes to qass (`route`), not the agent.
    let session = terminal
        .filter(|_| !via_qass)
        .and_then(|t| terminals.session_of(t));
    let json = serde_json::to_string(&body).map_err(|e| e.to_string())?;
    let (card, replaces) = (card.to_string(), replaces.to_vec());
    store
        .run(move |s| {
            let at = now();
            let added = s.add_ask(
                &card,
                agent.as_deref(),
                terminal.map(i64::from),
                session.as_deref(),
                &json,
                at,
            )?;
            // After the add succeeded, so a refused card ends nothing.
            s.supersede_asks(&card, &replaces, at)?;
            Ok(added)
        })
        .await
        .map(|added| match added {
            Added::New => AskResult::Added,
            Added::Same => AskResult::Unchanged,
            Added::Replaced => AskResult::Replaced,
        })
        .map_err(why)
}

/// The why of the agent's own card: what makes it his.
const AGENT_WHY: &str = "only you can decide this";

/// A refusal of the card check that an agent's card does not get: an option may come without
/// a reason, which the clients then draw as no line.
fn reason_missing(problem: &str) -> bool {
    problem.starts_with("option ") && problem.ends_with(" reason is empty")
}

/// File the agent's own question (`AskOp::Ask`) as card `Q<n>` on its open task, with the
/// conversation it was asked in, so his answer is typed to it at its next rest. Only from the
/// agent's terminal with its token, never from qass's space (qass writes `E` cards). Answers
/// the card's number.
async fn agent_ask(
    asks: String,
    options: Vec<crate::control::AskOption>,
    pick: Option<crate::control::AskPick>,
    (caller, name): (&Caller, Option<String>),
    (terminals, agents, store): (&TerminalRegistry, &AgentRegistry, &StoreHandle),
) -> Result<String, String> {
    let (Some(terminal), Some(token)) = (caller.terminal, caller.token.as_deref()) else {
        return Err("a question is asked from the agent's own terminal: qoop task ask".into());
    };
    if !crate::tasks::admitted(agents, terminal, token) {
        return Err(format!(
            "the ask request for terminal {terminal} was refused"
        ));
    }
    if caller.space.as_deref() == Some(QASS_SPACE) {
        return Err("qass writes its cards with escalate.sh, not qoop task ask".into());
    }
    let session = terminals.session_of(terminal);
    let name = name.unwrap_or_else(|| format!("terminal {terminal}"));
    store
        .run(move |s| {
            let Some(task) = s.open_task_of(i64::from(terminal))? else {
                return Err(qoop_store::AskError::NoTask.into());
            };
            let owner_words = s.goal_is_prompt(task.id)?;
            let card = AskCard {
                handle: draft_handle(&name, task.id),
                urgency: "now".to_string(),
                asked: (!owner_words).then(|| card_value(&task.goal)),
                doing: format!("task #{}", task.id),
                why: AGENT_WHY.to_string(),
                asks: qoop_store::task::one_line(&asks),
                options,
                pick,
            };
            let problems: Vec<String> = card
                .problems()
                .into_iter()
                .filter(|p| !reason_missing(p))
                .collect();
            if !problems.is_empty() {
                return Ok(Err(problems.join("; ")));
            }
            let body = serde_json::to_string(&card).unwrap_or_default();
            s.add_agent_ask(
                &format!("T{terminal}"),
                i64::from(terminal),
                session.as_deref(),
                &body,
                now(),
            )
            .map(Ok)
        })
        .await
        .map_err(why)?
}

/// What the conversation in `terminal` left him (`AskLeft`): its own questions set aside,
/// raised once ([`qoop_store::Store::raise_left`]), as `Asks` with them in `ended`. Nothing
/// for a refused token or in qass's own space.
pub(crate) async fn left(
    id: String,
    terminal: u32,
    token: &str,
    space: Option<String>,
    (terminals, agents, store): (&TerminalRegistry, &AgentRegistry, &StoreHandle),
) -> ControlResponse {
    if !crate::tasks::admitted(agents, terminal, token) {
        return failed(
            id,
            format!("the ask request for terminal {terminal} was refused"),
        );
    }
    let mut ended = Vec::new();
    if space.as_deref() != Some(QASS_SPACE) {
        let session = terminals.session_of(terminal);
        let rows = store
            .run(move |s| {
                let task = s.open_task_of(i64::from(terminal))?.map(|t| t.id);
                s.raise_left(session.as_deref(), task)
            })
            .await;
        match rows {
            Ok(rows) => {
                ended = rows
                    .into_iter()
                    .filter_map(|r| info((r, None, None)))
                    .collect()
            }
            Err(e) => return failed(id, why(e)),
        }
    }
    ControlResponse::Asks {
        id,
        live: Vec::new(),
        ended,
    }
}

async fn close(card: &str, note: &str, store: &StoreHandle) -> Result<AskResult, String> {
    let (card, note) = (card.to_string(), qoop_store::task::one_line(note));
    if note.is_empty() || note.chars().count() > 60 {
        return Err("the note is one to 60 characters".to_string());
    }
    store
        .run(move |s| s.close_ask(&card, &note, now()))
        .await
        .map(|closed| {
            if closed {
                AskResult::Closed
            } else {
                AskResult::Ended
            }
        })
        .map_err(why)
}

/// The agent whose own wait a card is about (the daemon's draft for it, or the agent's own
/// question): when the owner puts that card away, its wait goes too, as Done on the row does, so
/// the agent does not stand in every Inbox again with nothing to answer. Its next turn end brings
/// a new wait. qass's cards are about an agent, not its wait, and leave it be.
async fn wait_of(card: &str, store: &StoreHandle) -> Option<u32> {
    if !(card.starts_with('W') || card.starts_with('Q')) {
        return None;
    }
    let card = card.to_string();
    let row = match store.run(move |s| s.ask(&card)).await {
        Ok(row) => row,
        Err(e) => {
            crate::say!("qoopd: the card put away was not read: {}", why(e));
            None
        }
    };
    row.and_then(|r| r.terminal)
        .and_then(|t| u32::try_from(t).ok())
        .filter(|&t| t != 0)
}

/// His own words as they are sent: one line, no control characters (what qass and the
/// worker read must be what he typed), `None` when nothing is left.
pub(crate) fn clean_text(text: &str) -> Option<String> {
    Some(qoop_store::task::one_line(text)).filter(|t| !t.is_empty())
}

/// What the daemon's ask code works with: terminals, agents, connections and the store.
type Hands<'a> = (
    &'a Arc<TerminalRegistry>,
    &'a Arc<AgentRegistry>,
    &'a Arc<ConnectionRegistry>,
    &'a StoreHandle,
);

/// What is sent to the worker for an answer: the line qass sends today.
fn line_for_worker(card: &str, said: &str, chose: Option<(&str, &str)>) -> String {
    let chose = chose
        .map(|(key, words)| {
            format!(
                " He chose {}: {}.",
                key.to_uppercase(),
                words.trim_end_matches(['.', ' '])
            )
        })
        .unwrap_or_default();
    format!(
        "The owner answered {card}: \"{said}\".{chose} Those are the words of the owner: do only what they allow, and ask before anything more."
    )
}

/// What is typed to qass: the form it already reads in the chat.
fn line_for_qass(handle: &str, option: Option<&str>, text: Option<&str>) -> String {
    match (option, text) {
        (Some(key), _) => format!("{handle} {}", key.to_uppercase()),
        (None, Some(text)) => format!("{handle} {text}"),
        (None, None) => handle.to_string(),
    }
}

/// The id of the space named `qass`, when it exists.
pub(crate) async fn qass_space(store: &StoreHandle) -> Option<i64> {
    let spaces = tokio::time::timeout(Duration::from_secs(2), store.workspaces())
        .await
        .ok()?
        .ok()?;
    spaces
        .into_iter()
        .find(|w| w.name == QASS_SPACE)
        .map(|w| w.id)
}

/// qass's own terminal: the first agent in the space named `qass`, other than the nightly
/// learning run, which runs there too and is never qass.
pub(crate) async fn qass_terminal(
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    store: &StoreHandle,
) -> Option<u32> {
    let qass = qass_space(store).await?;
    let learn = crate::paths::learn_dir();
    let mut mine: Vec<u32> = terminals
        .streams()
        .into_iter()
        .filter(|t| terminals.workspace_of(*t) == Some(qass))
        .filter(|t| {
            !learn.as_ref().is_some_and(|dir| {
                terminals
                    .cwd_of(*t)
                    .is_some_and(|cwd| std::path::Path::new(&cwd).starts_with(dir))
            })
        })
        .filter(|t| {
            agents.agent(*t).is_some_and(|a| {
                matches!(
                    a.identity,
                    qoop_domain::AgentIdentity::Known { agent: true, .. }
                )
            })
        })
        .collect();
    mine.sort_unstable();
    mine.first().copied()
}

/// The sleeping tab that is qass: the lowest-numbered one of the `qass` space that held an
/// agent, the order [`qass_terminal`] picks a running one in. Its space with it.
pub(crate) async fn sleeping_qass(store: &StoreHandle) -> Option<(i64, u32)> {
    let space = qass_space(store).await?;
    let asleep = store.asleep().await.ok()?;
    let rows = store.open_terminals(space).await.ok()?;
    asleep
        .into_iter()
        .filter(|(_, workspace, _)| *workspace == space)
        .filter(|(tab, _, _)| rows.iter().any(|r| r.id == *tab && r.agent.is_some()))
        .filter_map(|(tab, _, _)| u32::try_from(tab).ok())
        .min()
        .map(|tab| (space, tab))
}

/// What qass is told when the owner turns its watching back on.
const WATCHING_ON: &str = "watching on: start your watcher again (qass skill, Start step 3) and give the owner one summary of the fleet now; the watcher says only what changes from here.";

/// How long the flusher keeps trying to tell qass its watching is on again, from the switch or
/// from the last time qass was seen working.
const WATCH_TELL_FOR: Duration = Duration::from_secs(30 * 60);

/// The oldest switch a daemon start or a working qass still tells qass of: a qass on an agent
/// with no watcher never marks the stamp seen, and must not hear of it days later.
const WATCH_TELL_MAX_AGE: Duration = Duration::from_secs(6 * 3600);

/// Since when qass is to be told its watching is on again, while it has not been.
static WATCH_TELL: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Tell qass its watching was turned back on: the inbox's flusher types the line once qass
/// has a tab and takes words, between the answers it types, for 30 minutes, longer while qass
/// works. The caller wakes a qass that sleeps; one gone or stuck longer starts its watcher at
/// its next start or message instead (the skill). `again`: asked again while it waits, so the
/// told stamp is forgotten and qass told again, under the same lock the flusher keeps it under.
pub(crate) fn tell_qass_watching(
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
    again: bool,
) {
    {
        let mut tell = WATCH_TELL.lock().unwrap_or_else(|e| e.into_inner());
        if again {
            let _ = crate::paths::set_qass_watch_told(None);
        }
        *tell = Some(Instant::now());
    }
    kick(terminals, agents, connections, store);
}

/// At a daemon start, a line the last process did not type (it moved onto a new binary or
/// died before qass came to rest) is told after all. Only 30 seconds in: who typed in qass is
/// not carried over a move, and his draft there must not be typed over.
pub(crate) fn tell_qass_watching_after_start(
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    if !untold_recent() {
        return;
    }
    let (terminals, agents, connections, store) = (
        terminals.clone(),
        agents.clone(),
        connections.clone(),
        store.clone(),
    );
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(TYPED_QUIET_SECS.unsigned_abs())).await;
        if untold_recent() {
            tell_qass_watching(&terminals, &agents, &connections, &store, false);
        }
    });
}

/// How often the daemon looks whether qass's watcher still runs.
const HEAL_EVERY: Duration = Duration::from_secs(60);
/// Looks in a row that found no watcher before qass is told: a watcher starting or between two
/// runs (it ends itself every 29 minutes and qass starts the next) is not taken for gone.
const HEAL_AFTER: u32 = 2;
/// The least time between two tells: a qass that does not start its watcher is not typed to
/// every two minutes.
const HEAL_GAP: Duration = Duration::from_secs(30 * 60);
/// How long qass may be away from rest before it counts as stuck, on the heal's own clock of
/// when it last saw qass at rest. Plain working does not count, or every claim would flip
/// between checked and waiting on each qass turn. Apart from [`HEAL_GAP`], which only spaces
/// tells.
const STUCK_AFTER_SECS: i64 = 30 * 60;
/// A tell after which no watcher came within this long, in seconds, failed.
const TELL_FAILS_AFTER: i64 = 10 * 60;
/// Failed tells in a row that raise the owner's card: about 90 minutes of tells.
const CARD_AFTER: u32 = 3;

/// qass's watcher alive and qass not stuck, as the heal's last look found them. With the
/// switch, whether a claim can be checked ([`qass_checks`]).
static CHECKER_UP: AtomicBool = AtomicBool::new(false);
/// What [`announce_checks`] last told the board.
static CHECKS_TOLD: AtomicBool = AtomicBool::new(false);

/// Whether qass can check a done claim on this Mac now: watching on, its watcher alive, and
/// qass not stuck. The daemon's one snapshot; each tab adds its own skip and liveness.
pub(crate) fn qass_checks() -> bool {
    crate::paths::qass_watching() && CHECKER_UP.load(Ordering::SeqCst)
}

/// A change in [`qass_checks`] changes the status of every claim with no task written, so the
/// board is told as a task write would tell it.
pub(crate) fn announce_checks(agents: &AgentRegistry) {
    announce_change(&CHECKS_TOLD, qass_checks(), agents);
}

/// Tells the board when `now` is not what `told` holds, and keeps `now` there.
fn announce_change(told: &AtomicBool, now: bool, agents: &AgentRegistry) {
    if told.swap(now, Ordering::SeqCst) != now {
        agents.tasks_changed();
    }
}

/// qass's watcher lives in the Monitor of its Claude session. A session that restarts or
/// resumes takes it down, and with no watcher no event comes to wake qass to start one again
/// (2026-10-24: 16 hours with none). So every minute: watching on, a qass on Claude here at
/// rest or stuck, and no watcher on [`HEAL_AFTER`] looks in a row: the switch is renewed and
/// qass told, as `qoop qass watch off` then `on` would. An agent of another kind has no
/// Monitor, so it is never told: it watches when the owner writes to it (the skill).
///
/// The same look keeps the check snapshot ([`qass_checks`]) and counts tries that brought no
/// working checker: [`CARD_AFTER`] in a row give the owner one card, since a heal that fails
/// quietly is as silent as no heal. The card closes once qass can check again or the switch
/// is off.
pub(crate) fn heal_qass_watcher(
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let (terminals, agents, connections, store) = (
        terminals.clone(),
        agents.clone(),
        connections.clone(),
        store.clone(),
    );
    tokio::spawn(async move {
        let mut heal = Heal {
            rested: crate::agents::now_unix(),
            // A card a past daemon raised is closed at the first look that finds qass fine.
            unwatched: Unwatched {
                raised: true,
                ..Unwatched::default()
            },
            ..Heal::default()
        };
        loop {
            // The snapshot is read from the first look, so a daemon start does not show every
            // claim waiting for a minute.
            let look = look_at_qass(&terminals, &agents, &store).await;
            let step = heal.step(look, crate::agents::now_unix(), || {
                crate::paths::renew_qass_watch().unwrap_or(false)
            });
            CHECKER_UP.store(step.checker_up, Ordering::SeqCst);
            announce_checks(&agents);
            if step.told {
                crate::say!("qoopd: qass has no watcher; told it to start one");
                tell_qass_watching(&terminals, &agents, &connections, &store, false);
            } else if step.tried {
                crate::say!("qoopd: qass is stuck mid-turn with its watcher running");
            }
            if step.failed {
                crate::say!(
                    "qoopd: qass could not check 10 minutes after the try ({} in a row)",
                    heal.unwatched.failed
                );
            }
            // The old card is closed before a new one is raised, so a new run never lands on
            // it; each is tried again at the next look until the store takes it.
            if step.cleared && close_unwatched(&connections, &store).await {
                heal.close_due = false;
            }
            if heal.raise_due
                && !heal.close_due
                && let Some(since) = heal.unwatched.since
                && raise_unwatched(since, &connections, &store).await
            {
                heal.raise_due = false;
            }
            tokio::time::sleep(HEAL_EVERY).await;
        }
    });
}

/// What the heal keeps between looks, on the unix clock.
#[derive(Clone, Copy, Debug, Default)]
struct Heal {
    /// Looks in a row that found qass not watching, for the tell; a tell starts it over.
    gone: u32,
    /// Looks in a row that found no watcher, for the snapshot; a tell never starts it over.
    no_watcher: u32,
    /// The last try: a tell, or the look a stuck qass with a watcher would have been told.
    tried: Option<i64>,
    /// When qass was last seen at rest, or not there at all: the clock that says stuck.
    rested: i64,
    unwatched: Unwatched,
    /// A run with a card ended and the card is not closed yet: a store that failed the close
    /// is tried again at every look until it does.
    close_due: bool,
    /// This run's card is due and not written yet; it waits for [`Heal::close_due`], so it
    /// never lands on the old card, and goes with the run.
    raise_due: bool,
}

/// What one look decided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Step {
    /// A watcher alive, or gone for no more than [`HEAL_AFTER`] looks (it ends every 29
    /// minutes and qass starts the next), and qass not stuck: what [`CHECKER_UP`] keeps.
    checker_up: bool,
    /// qass is told to start its watcher.
    told: bool,
    /// A try: a tell, or a stuck qass with its watcher running, which no line reaches.
    tried: bool,
    /// A try before this look left qass unable to check.
    failed: bool,
    /// The owner's card is due and no old card is left to close first.
    raise: bool,
    /// A run with a card ended (qass can check again, or the switch is off) and its card is
    /// not closed yet: close it.
    cleared: bool,
}

impl Heal {
    /// One look at `now`. `renew` renews the switch for a tell and says whether it did: a
    /// switch turned off since is not told.
    fn step(&mut self, look: Look, now: i64, renew: impl FnOnce() -> bool) -> Step {
        if look.rested {
            self.rested = now;
        }
        let stuck = now - self.rested >= STUCK_AFTER_SECS;
        self.no_watcher = if look.alive { 0 } else { self.no_watcher + 1 };
        let since_tried = self
            .tried
            .map(|at| Duration::from_secs(u64::try_from(now - at).unwrap_or(0)));
        let due;
        (self.gone, due) = heal_step(self.gone, not_watching(&look, stuck), since_tried);
        // A running watcher is not told to start: the try is only counted.
        let told = due && !look.alive && renew();
        let tried = told || (due && look.alive);
        if tried {
            self.tried = Some(now);
        }
        let settled = (look.alive && !stuck) || !look.watching;
        let was = self.unwatched;
        let raise;
        (self.unwatched, raise) = unwatched_step(self.unwatched, settled, tried, now);
        self.close_due |= settled && was.raised;
        self.raise_due = (self.raise_due || raise) && self.unwatched.raised;
        Step {
            checker_up: (look.alive || self.no_watcher <= HEAL_AFTER) && !stuck,
            told,
            tried,
            failed: self.unwatched.failed > was.failed,
            raise: self.raise_due && !self.close_due,
            cleared: self.close_due,
        }
    }
}

/// One look: the looks in a row that found no watcher, and whether qass is to be told now.
fn heal_step(gone: u32, missing: bool, since_told: Option<Duration>) -> (u32, bool) {
    if !missing {
        return (0, false);
    }
    let gone = gone + 1;
    let tell = gone >= HEAL_AFTER && since_told.is_none_or(|ago| ago >= HEAL_GAP);
    (if tell { 0 } else { gone }, tell)
}

/// What one heal look finds of qass.
#[derive(Clone, Copy, Debug, Default)]
struct Look {
    /// The owner's switch is on.
    watching: bool,
    /// Its watcher runs. Only looked at while watching.
    alive: bool,
    /// qass is a Claude agent here: the kind with a Monitor to run a watcher in.
    claude: bool,
    /// qass is at rest, or there is no qass here to be stuck.
    rested: bool,
}

async fn look_at_qass(
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    store: &StoreHandle,
) -> Look {
    let watching = crate::paths::qass_watching();
    let alive = watching && crate::paths::qass_watcher_alive();
    let qass = qass_terminal(terminals, agents, store).await;
    let claude = qass.and_then(|q| agents.agent(q)).is_some_and(|a| {
        matches!(&a.identity, qoop_domain::AgentIdentity::Known { program, .. } if program == "claude")
    });
    let rested = qass.is_none_or(|q| standing(agents, terminals, q).is_some_and(|s| s.at_rest()));
    Look {
        watching,
        alive,
        claude,
        rested,
    }
}

/// Watching on and qass a Claude agent here that cannot watch: at rest with no watcher, or
/// stuck, watcher or not. A stuck qass takes no line until it rests, but nothing else would
/// start its watcher or end its turn either.
// ponytail: at rest is sampled once a minute, so a qass that only rests between looks reads
// stuck after 30 minutes; read the agent's own state changes if that shows up.
fn not_watching(look: &Look, stuck: bool) -> bool {
    look.watching && look.claude && (stuck || (!look.alive && look.rested))
}

/// The heal's count of tries that left qass unable to check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Unwatched {
    /// The last try not judged yet, at its unix time.
    tried: Option<i64>,
    /// Tries in a row after which qass still could not check [`TELL_FAILS_AFTER`] later.
    failed: u32,
    /// The first try since qass could last check: the time the card names.
    since: Option<i64>,
    /// The card was raised for this run, so the end of the run closes it.
    raised: bool,
}

/// One look: `settled` (qass can check, or the switch is off) ends the run; a try
/// [`TELL_FAILS_AFTER`] old with qass still unable failed; `tried` is the next to judge.
/// True on the [`CARD_AFTER`]th failure in a row, the one that raises the card: later ones
/// add none.
fn unwatched_step(u: Unwatched, settled: bool, tried: bool, now: i64) -> (Unwatched, bool) {
    if settled {
        return (Unwatched::default(), false);
    }
    let mut u = u;
    let mut raise = false;
    if u.tried.is_some_and(|at| now - at >= TELL_FAILS_AFTER) {
        u.tried = None;
        u.failed += 1;
        raise = u.failed == CARD_AFTER;
        u.raised |= raise;
    }
    if tried {
        u.tried = Some(now);
        u.since.get_or_insert(now);
    }
    (u, raise)
}

/// The owner's card for a qass that could not check after [`CARD_AFTER`] tries. None over one
/// still live. False when the store failed, so the caller tries again.
async fn raise_unwatched(
    since: i64,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) -> bool {
    let Some(body) = draft_body(&unwatched_card(since, crate::schedule::system_zone())) else {
        return false;
    };
    match store.run(move |s| s.add_notice(&body, now())).await {
        Ok(card) => {
            if let Some(card) = card {
                crate::say!("qoopd: qass is not watching; the owner has card {card}");
                connections.asks_changed();
            }
            true
        }
        Err(e) => {
            crate::say!(
                "qoopd: the card for qass not watching was not written: {}",
                why(e)
            );
            false
        }
    }
}

/// The handle of the card [`unwatched_card`] writes.
const UNWATCHED_HANDLE: &str = "qass";

/// qass can check again, or the switch is off: its open card says nothing true any more.
/// False when the store failed, so the caller tries again.
pub(crate) async fn close_unwatched(
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) -> bool {
    match store
        .run(|s| {
            s.close_notice(
                UNWATCHED_HANDLE,
                "qass checks again, or watching is off",
                now(),
            )
        })
        .await
    {
        Ok(closed) => {
            if closed {
                crate::say!("qoopd: qass can check again; its card is closed");
                connections.asks_changed();
            }
            true
        }
        Err(e) => {
            crate::say!(
                "qoopd: the card for qass not watching was not closed: {}",
                why(e)
            );
            false
        }
    }
}

/// "qass is not watching since 09:05", on the wall clock of `zone`. His answer goes to qass,
/// which is what can start its watcher.
fn unwatched_card(since: i64, zone: crate::schedule::Zone) -> AskCard {
    AskCard {
        handle: UNWATCHED_HANDLE.to_string(),
        urgency: "now".to_string(),
        asked: None,
        doing: "watching your agents".to_string(),
        why: format!(
            "{CARD_AFTER} tries in a row, 30 minutes apart, found no watcher or qass stuck mid-turn"
        ),
        asks: format!("qass is not watching since {}", (zone.local)(since).clock()),
        options: keyed(&UNWATCHED_OPTIONS),
        pick: None,
    }
}

/// Scheduled runs that ran late: nothing to decide, and what they did is one ask away.
const LATE_OPTIONS: [Fixed<'static>; 2] = [
    ("OK", "nothing to do", "OK, noted."),
    (
        "Show what they did",
        "qass reads their runs to you",
        "Show me what those late scheduled runs did.",
    ),
];

/// One scheduled run put off while the Mac could not stay awake: its name, the slot it was due,
/// and why it waited.
pub(crate) type Late = (String, i64, String);

/// Tell the owner which scheduled runs were put off and that they ran now, at `at`: one
/// card, `later` (his phone does not ring for it), one a day, so a second night is not lost
/// behind a first card he has not read. A card of the day already live: the log says it.
pub(crate) async fn tell_late(
    late: Vec<Late>,
    at: i64,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    let Some(body) = draft_body(&late_card(&late, at, crate::schedule::system_zone())) else {
        return;
    };
    match store.run(move |s| s.add_notice(&body, at)).await {
        Ok(Some(card)) => {
            crate::say!("qoopd: scheduled runs ran late; the owner has card {card}");
            connections.asks_changed();
        }
        Ok(None) => crate::say!("qoopd: scheduled runs ran late; today's card already says so"),
        Err(e) => crate::say!("qoopd: the card for late runs was not written: {}", why(e)),
    }
}

/// "Started late: nightly (due 01:00, started 07:12)", on the wall clock of `zone`.
fn late_card(late: &[Late], at: i64, zone: crate::schedule::Zone) -> AskCard {
    let now = (zone.local)(at);
    let runs: Vec<String> = late
        .iter()
        .map(|(name, due, _)| {
            let due = (zone.local)(*due);
            format!("{name} (due {}, started {})", due.clock(), now.clock())
        })
        .collect();
    let why = late.first().map_or("", |(_, _, why)| why.as_str());
    AskCard {
        handle: format!("schedules-{:02}{:02}", now.month, now.day),
        urgency: "later".to_string(),
        asked: None,
        doing: "your scheduled runs".to_string(),
        why: format!("{why} when they were due, so they waited for it to wake"),
        asks: format!("Started late: {}", runs.join("; ")),
        options: keyed(&LATE_OPTIONS),
        pick: None,
    }
}

/// Whether a switch under [`WATCH_TELL_MAX_AGE`] old is still untold.
fn untold_recent() -> bool {
    crate::paths::qass_watch_untold()
        .and_then(|stamp| crate::paths::qass_watch_age(&stamp))
        .is_some_and(|age| age < WATCH_TELL_MAX_AGE)
}

/// Whether the line is still to be typed: asked for, or qass last seen working, under 30
/// minutes ago, and the switch still waits for it (not off again, no watcher started since, not told yet).
fn watch_tell_due() -> bool {
    let mut tell = WATCH_TELL.lock().unwrap_or_else(|e| e.into_inner());
    if tell.is_some_and(|at| {
        at.elapsed() >= WATCH_TELL_FOR || crate::paths::qass_watch_untold().is_none()
    }) {
        *tell = None;
    }
    tell.is_some()
}

/// One look at the watch line, in the flusher's turn: typed when qass takes words and was not
/// typed to this round or just before.
async fn flush_watch(seen: &HashSet<u32>, sent: &mut HashMap<u32, Instant>, hands: Hands<'_>) {
    let (terminals, agents, _, store) = hands;
    if !watch_tell_due() {
        return;
    }
    // No tab yet, or the store slow to answer: looked at again next round, within the 30 minutes.
    let Some(qass) = qass_terminal(terminals, agents, store).await else {
        return;
    };
    let now = standing(agents, terminals, qass)
        .map(|s| (qass, s, agents.typed_ago(qass, crate::agents::now_unix())));
    if !takes_words(Route::Qass(qass), None, now.as_ref()) {
        // A turn ends by itself: the 30 minutes start again while qass works, an answer queued
        // for it or not. Blocked or starting may never end, and are left to run out.
        if now.as_ref().is_some_and(|(_, s, _)| s.state == "working") && untold_recent() {
            let mut tell = WATCH_TELL.lock().unwrap_or_else(|e| e.into_inner());
            if tell.is_some() {
                *tell = Some(Instant::now());
            }
        }
        return;
    }
    if seen.contains(&qass) || sent.get(&qass).is_some_and(|at| at.elapsed() < SETTLE) {
        return;
    }
    // Looked at again after the wait for the store: an off since then is not typed over. Kept
    // as told before it is typed, as a card is flipped before its answer goes, so a move onto a
    // new binary mid-type cannot tell it twice; and taken off the flusher either way, so a write
    // that fails does not type it every round.
    let (kept, was) = {
        let mut tell = WATCH_TELL.lock().unwrap_or_else(|e| e.into_inner());
        let stamp = tell
            .filter(|at| at.elapsed() < WATCH_TELL_FOR)
            .and_then(|_| crate::paths::qass_watch_untold());
        let Some(stamp) = stamp else {
            *tell = None;
            return;
        };
        (
            crate::paths::set_qass_watch_told(Some(&stamp)).is_ok(),
            tell.take(),
        )
    };
    if type_into(terminals, qass, WATCHING_ON).await.is_ok() {
        sent.insert(qass, Instant::now());
        return;
    }
    // Not typed: forgotten again with the time it had left, unless an on since then asked anew.
    let mut tell = WATCH_TELL.lock().unwrap_or_else(|e| e.into_inner());
    if kept && tell.is_none() && crate::paths::qass_watch_untold().is_none() {
        let _ = crate::paths::set_qass_watch_told(None);
        *tell = was;
    }
}

/// `HandToQass`'s refusals, besides `not_a_person` and `already_answered` (every hand's question
/// moved on): qass has no tab here; its watching is off; every hand is on a tab qass leaves alone.
pub const QASS_NOT_RUNNING: &str = "qass_not_running";
pub const NOT_WATCHING: &str = "not_watching";
pub const SKIPPED: &str = "skipped";

/// How long a hand waits for qass before it runs out.
const HAND_SECS: u64 = 30 * 60;
/// Sets [`HAND_SECS`] instead, for a test that cannot wait half an hour.
const HAND_ENV: &str = "QOOP_HAND_SECS";
/// How long a row says a hand ran out untold.
const MISSED_SECS: u64 = 10;

/// How long a hand waits for qass, read once.
fn hand_life() -> Duration {
    static LIFE: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *LIFE.get_or_init(|| {
        Duration::from_secs(
            crate::legacy::var(HAND_ENV)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(HAND_SECS),
        )
    })
}

/// How long a row says a hand ran out: [`MISSED_SECS`], or a test's shorter hand life.
fn missed_for() -> Duration {
    Duration::from_secs(MISSED_SECS).min(hand_life())
}

/// How long qass may have no running agent before its hands go back: long enough for its
/// agent to restart, or a test's shorter hand life.
const QASS_GONE_SECS: u64 = 15;

fn qass_gone_for() -> Duration {
    Duration::from_secs(QASS_GONE_SECS).min(hand_life())
}

/// One question handed to qass: the menu it was (`None` for one qoop cannot read), when it was
/// handed (on both clocks: the store's cards are stamped in unix seconds), and whether qass was
/// told of it yet. `away`: the hand id of the machine whose qass takes it (`Hand::away`); such a
/// hand is never typed here and is booked as told.
pub(crate) struct Handed {
    generation: Option<u64>,
    seal: Option<u64>,
    at: Instant,
    at_unix: i64,
    told: bool,
    away: Option<String>,
    /// The turn of the menu handed (`TerminalHandle::answer_seal`): the same question asked
    /// again is a turn nobody handed, so the hand ends; and the seal qass is told to answer with.
    turn: Option<u64>,
}

/// The hands that live, and the terminals whose hand ran out untold, said for a while.
#[derive(Default)]
pub(crate) struct HandBook {
    live: HashMap<u32, Handed>,
    missed: HashSet<u32>,
    /// Since when qass has had no running agent, while it has none.
    qass_gone_since: Option<Instant>,
}

impl HandBook {
    /// What a row says of `terminal`: handed to qass, a hand that ran out untold, and the
    /// hand for another machine's qass.
    pub(crate) fn of(&self, terminal: u32) -> (bool, bool, Option<crate::control::AwayHand>) {
        let live = self.live.get(&terminal);
        let away = live.and_then(|h| {
            h.away.as_ref().map(|by| crate::control::AwayHand {
                at: h.at_unix,
                by: by.clone(),
            })
        });
        (live.is_some(), self.missed.contains(&terminal), away)
    }
}

/// The seal of the menu on `terminal` while its agent, in `generation`, is still blocked on the
/// question a hand names (`seal`, when it names one): `Some(None)` for a question with no menu
/// qoop reads. `None` when it moved on.
fn still_asking(
    terminals: &TerminalRegistry,
    agents: &AgentRegistry,
    hand: &crate::control::Hand,
) -> Option<Option<u64>> {
    let blocked = agents.agent(hand.terminal).is_some_and(|a| {
        a.belief.state == qoop_domain::AgentRuntimeState::Blocked
            && a.identity.generation().map(|g| g.0) == hand.generation
    });
    let menu = terminals
        .get(hand.terminal)
        .filter(|_| blocked)?
        .menu
        .lock()
        .unwrap()
        .as_ref()
        .map(|m| m.seal);
    hand.seal
        .is_none_or(|seal| menu == Some(seal))
        .then_some(menu)
}

/// Hand questions to qass (`HandToQass`, from a person): each one still asked, on a tab qass
/// does not leave alone, is kept and its row says so; the flusher types one line for all of
/// them once qass takes words. `skipped`: the terminals qass leaves alone.
///
/// A hand with `away` is for the qass of the machine whose window handed it: kept with no qass
/// here and never typed to one, booked as told (only that machine's watcher says it), and a
/// new one for the same tab replaces the old, so its row's `qass_away.at` is new and said again.
pub(crate) async fn hand(
    id: String,
    mut hands: Vec<crate::control::Hand>,
    skipped: &[u32],
    (terminals, agents, connections, store): Hands<'_>,
) -> ControlResponse {
    // A hand id is a name from a person's client, said on every row: plain and short or none.
    for h in &mut hands {
        h.away = h.away.take().filter(|a| hand_id_ok(a));
    }
    let qass = qass_terminal(terminals, agents, store).await;
    if hands.iter().any(|h| h.away.is_none()) {
        if qass.is_none() {
            return failed(id, QASS_NOT_RUNNING);
        }
        if !crate::paths::qass_watching() {
            return failed(id, NOT_WATCHING);
        }
    }
    // The menu each hand is about, as it is now: a hand that named none takes the one there.
    let asked: Vec<(crate::control::Hand, Option<u64>)> = hands
        .into_iter()
        .filter_map(|h| {
            let seal = still_asking(terminals, agents, &h)?;
            Some((h, seal))
        })
        .collect();
    if asked.is_empty() {
        return failed(id, crate::menu::ALREADY_ANSWERED);
    }
    let taken: Vec<(crate::control::Hand, Option<u64>)> = asked
        .into_iter()
        .filter(|(h, _)| !skipped.contains(&h.terminal) && Some(h.terminal) != qass)
        .collect();
    if taken.is_empty() {
        return failed(id, SKIPPED);
    }
    {
        let mut book = agents.hands.lock().unwrap();
        // qass is here now: an absence seen long ago is no head start on ending these.
        if qass.is_some() {
            book.qass_gone_since = None;
        }
        for (hand, seal) in &taken {
            book.missed.remove(&hand.terminal);
            let handed = Handed {
                generation: hand.generation,
                seal: *seal,
                at: Instant::now(),
                at_unix: now(),
                told: hand.away.is_some(),
                away: hand.away.clone(),
                turn: terminals.get(hand.terminal).and_then(|h| h.answer_seal()),
            };
            // A new hand for another machine's qass replaces any; so does a hand for the qass
            // here over one for another machine's, which nobody here would ever type.
            let away_held = book
                .live
                .get(&hand.terminal)
                .is_some_and(|h| h.away.is_some());
            if hand.away.is_some() || away_held {
                book.live.insert(hand.terminal, handed);
            } else {
                book.live.entry(hand.terminal).or_insert(handed);
            }
        }
    }
    for (hand, _) in &taken {
        agents.announce(hand.terminal);
    }
    kick(terminals, agents, connections, store);
    ControlResponse::Handed {
        id,
        taken: taken.into_iter().map(|(h, _)| h.terminal).collect(),
    }
}

/// Whether `id` can be a hand id (`paths::hand_id`): 1 to 64 letters and digits.
fn hand_id_ok(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Whether any hand still lives: the flusher keeps looking while one does.
fn hands_live(agents: &AgentRegistry) -> bool {
    !agents.hands.lock().unwrap().live.is_empty()
}

/// The line qass is told for hands: tab numbers, menu seals and fixed words only, since a tab's
/// name is written by any connection. A tab's seal (`T2 seal:812`) goes on its `qoop send
/// --seal`, so a key meant for this question never lands on the next one.
fn hand_line(terminals: &[(u32, Option<u64>)]) -> String {
    let tabs: Vec<String> = terminals
        .iter()
        .map(|(t, seal)| match seal {
            Some(seal) => format!("T{t} seal:{seal}"),
            None => format!("T{t}"),
        })
        .collect();
    format!(
        "hand-off {}: the owner handed you these tabs' questions. Answer each if your rules \
         allow; otherwise write a card for it now.",
        tabs.join(", ")
    )
}

/// Ends the hands whose question is over: the agent is no longer blocked on it, its menu
/// changed, a card was written for its tab since, or it waited [`hand_life`]. Ends them too
/// when nobody is left to take them: watching is off, or qass has had no running agent for
/// [`qass_gone_for`]. One that ran out untold, or that qass left that way, says so on its row
/// for [`missed_for`], so every client offers it again. Each end is a change of its row.
async fn sweep_hands((terminals, agents, _, store): Hands<'_>) {
    if !hands_live(agents) {
        return;
    }
    let qass_here = qass_terminal(terminals, agents, store).await.is_some();
    let watching = crate::paths::qass_watching();
    let qass_gone = {
        let mut book = agents.hands.lock().unwrap();
        if qass_here {
            book.qass_gone_since = None;
        } else if book.qass_gone_since.is_none() {
            book.qass_gone_since = Some(Instant::now());
        }
        !watching
            || book
                .qass_gone_since
                .is_some_and(|at| at.elapsed() >= qass_gone_for())
    };
    let carded: Vec<(i64, i64)> = match store.run(|s| s.live_asks()).await {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|r| Some((r.terminal?, r.opened_at)))
            .collect(),
        Err(_) => Vec::new(),
    };
    // Read under the book's lock alone and judged outside it, so the book is never held while
    // the registries are locked.
    type Held = (crate::control::Hand, Instant, i64, bool, Option<u64>);
    let held: Vec<Held> = {
        let book = agents.hands.lock().unwrap();
        book.live
            .iter()
            .map(|(terminal, h)| {
                let hand = crate::control::Hand {
                    terminal: *terminal,
                    generation: h.generation,
                    seal: h.seal,
                    away: h.away.clone(),
                };
                (hand, h.at, h.at_unix, h.told, h.turn)
            })
            .collect()
    };
    let mut ended = Vec::new();
    let mut missed = Vec::new();
    for (hand, at, at_unix, told, turn) in held {
        // The same question asked again is another turn: the one handed is over.
        let same_turn = turn.is_none_or(|turn| {
            terminals.get(hand.terminal).and_then(|h| h.answer_seal()) == Some(turn)
        });
        let asking = same_turn && still_asking(terminals, agents, &hand).is_some();
        let carded = carded
            .iter()
            .any(|(t, opened)| *t == i64::from(hand.terminal) && *opened >= at_unix);
        let out = at.elapsed() >= hand_life();
        // A hand for another machine's qass does not depend on the qass here.
        let gone = qass_gone && hand.away.is_none();
        if asking && !carded && !out && !gone {
            continue;
        }
        ended.push(hand.terminal);
        if asking && !carded && (gone || (out && !told)) {
            missed.push(hand.terminal);
        }
    }
    {
        let mut book = agents.hands.lock().unwrap();
        for terminal in &ended {
            book.live.remove(terminal);
        }
        book.missed.extend(missed.iter().copied());
    }
    for terminal in ended {
        agents.announce(terminal);
    }
    for terminal in missed {
        let agents = agents.clone();
        tokio::spawn(async move {
            tokio::time::sleep(missed_for()).await;
            let gone = agents.hands.lock().unwrap().missed.remove(&terminal);
            if gone {
                agents.announce(terminal);
            }
        });
    }
}

/// One look at the hands, in the flusher's turn: the ones over are ended, and the untold ones
/// are typed to qass as one line when it takes words and was not typed to just before. Kept as
/// told before the line is typed, as a card is flipped before its answer goes; told again next
/// round when the typing failed.
async fn flush_hands(seen: &HashSet<u32>, sent: &mut HashMap<u32, Instant>, hands: Hands<'_>) {
    sweep_hands(hands).await;
    let (terminals, agents, _, store) = hands;
    if !agents.hands.lock().unwrap().live.values().any(|h| !h.told) {
        return;
    }
    let Some(qass) = qass_terminal(terminals, agents, store).await else {
        return;
    };
    let now = standing(agents, terminals, qass)
        .map(|s| (qass, s, agents.typed_ago(qass, crate::agents::now_unix())));
    if !takes_words(Route::Qass(qass), None, now.as_ref())
        || seen.contains(&qass)
        || sent.get(&qass).is_some_and(|at| at.elapsed() < SETTLE)
    {
        return;
    }
    let told: Vec<(u32, Option<u64>)> = {
        let mut book = agents.hands.lock().unwrap();
        let mut told: Vec<(u32, Option<u64>)> = book
            .live
            .iter_mut()
            .filter(|(_, h)| !h.told)
            .map(|(t, h)| {
                h.told = true;
                // The turn handed, as `qoop send --seal` checks it: never a later one.
                (*t, h.turn)
            })
            .collect();
        told.sort_unstable();
        told
    };
    sent.insert(qass, Instant::now());
    if type_into(terminals, qass, &hand_line(&told)).await.is_err() {
        let mut book = agents.hands.lock().unwrap();
        for (t, _) in &told {
            if let Some(h) = book.live.get_mut(t) {
                h.told = false;
            }
        }
    }
}

/// Type `text`, a pause, then Enter, into a terminal.
pub(crate) async fn type_into(
    terminals: &Arc<TerminalRegistry>,
    terminal: u32,
    text: &str,
) -> Result<(), String> {
    let handle = terminals
        .get(terminal)
        .ok_or_else(|| format!("terminal {terminal} is gone"))?;
    let send = |bytes: Vec<u8>| {
        handle.commands.send(ClientCommand::Input {
            from: ClientId::new(SENDER),
            bytes: Bytes::from(bytes),
        })
    };
    send(text.as_bytes().to_vec())
        .await
        .map_err(|_| format!("terminal {terminal} did not take the words"))?;
    crate::paths::note_typed(terminal, "daemon", text);
    tokio::time::sleep(BEFORE_ENTER).await;
    if send(vec![b'\r']).await.is_err() {
        // The words may sit in the composer: clear the line so a second try does not double them.
        let _ = send(vec![0x15]).await;
        return Err(format!("terminal {terminal} did not take the Enter"));
    }
    Ok(())
}

/// The claim note of a card the owner handed to qass: kept while it is queued, so the route
/// recomputed when it is typed still goes to qass. A reopen clears it.
const HANDED_NOTE: &str = "to qass";
/// What qass reads after the card's handle for a hand-off: `<card> <handle> you decide`. The card
/// leads, since one agent's cards share a handle and qass relays by the card's id.
const HANDED_WORDS: &str = "you decide";

/// Where an answer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Straight to the worker's own terminal.
    Worker(u32),
    /// Typed to qass, which relays it.
    Qass(u32),
    /// qass has no tab.
    NoQass,
}

/// Route 1 when the worker is provably the conversation the card was written about and is at
/// rest or on its way to it: the card has a session, the live row reports the same one, and
/// the agent is idle, done or working. A card without a session (an agent that reports none, or
/// a remote one) never takes it, nor does a dialog's draft. Otherwise route 2.
pub(crate) fn route(row: &AskRow, worker: Option<&(u32, Standing)>, qass: Option<u32>) -> Route {
    // A dialog's draft (a `W` card with no task): only qass answers a dialog, and once it is
    // gone his words would be a prompt about nothing.
    let dialog = row.card.starts_with('W') && row.task.is_none();
    // Handed to qass by the owner: qass decides, never the worker.
    let handed = row.note.as_deref() == Some(HANDED_NOTE);
    if let Some((terminal, s)) = worker.filter(|_| !dialog && !handed)
        && row.session.is_some()
        && s.session == row.session
        && s.coming_to_rest()
    {
        return Route::Worker(*terminal);
    }
    qass.map_or(Route::NoQass, Route::Qass)
}

/// Whether the target of a route takes words now: at rest, and for qass nobody typed into it
/// lately (a draft still reads `idle`, and typing over it would send half a sentence).
pub(crate) fn takes_words(
    route: Route,
    worker: Option<&(u32, Standing)>,
    qass: Option<&(u32, Standing, Option<i64>)>,
) -> bool {
    match route {
        Route::Worker(_) => worker.is_some_and(|(_, s)| s.at_rest()),
        Route::Qass(_) => qass.is_some_and(|(_, s, typed_ago)| {
            s.at_rest() && typed_ago.is_none_or(|ago| ago >= TYPED_QUIET_SECS)
        }),
        Route::NoQass => false,
    }
}

async fn answer(
    card: &str,
    option: Option<String>,
    text: Option<String>,
    seen: Option<String>,
    to_qass: bool,
    hands: Hands<'_>,
) -> Result<AskResult, String> {
    let (terminals, agents, connections, store) = hands;
    let wanted = card.to_string();
    let row = store
        .run(move |s| s.ask(&wanted))
        .await
        .map_err(why)?
        .ok_or_else(|| AskError::NoCard(card.to_string()).to_string())?;
    if row.status != "open" {
        return Err(AskError::NotOpen(card.to_string(), row.status).to_string());
    }
    let body: AskCard = serde_json::from_str(&row.body).map_err(|e| e.to_string())?;
    let text = text.as_deref().and_then(clean_text);
    if let Some(t) = &text
        && t.chars().count() > TEXT_MAX
    {
        return Err(format!(
            "the answer is over {TEXT_MAX} characters; shorten it"
        ));
    }
    let chosen = match option.as_deref() {
        Some(key) => Some(
            body.options
                .iter()
                .find(|o| o.key == key)
                .ok_or_else(|| format!("{card} has no option {key}"))?,
        ),
        None => None,
    };
    if let (Some(o), Some(seen)) = (chosen, &seen)
        && o.words != *seen
    {
        return Err(format!("{card} changed since you read it; look again"));
    }
    if chosen.is_none() && text.is_none() {
        return Err("an answer is an option or his own words".to_string());
    }
    // An option's words are the card's own, and a typed answer wins when both come: his
    // words are the answer, the option only says which he looked at.
    let key = chosen.filter(|_| text.is_none()).map(|o| o.key.clone());

    // A hand-off never goes to the worker (the claim's note keeps it so when it is typed).
    let worker = worker_of(&row, agents, terminals).filter(|_| !to_qass);
    let qass = qass_terminal(terminals, agents, store).await;
    let result = match route(&row, worker.as_ref(), qass) {
        Route::Worker(_) => AskResult::Answered,
        Route::Qass(_) => AskResult::Passed,
        Route::NoQass => return Err("qass has no tab to hand this to".to_string()),
    };
    let said = text.clone().or_else(|| key.clone()).unwrap_or_default();
    let (wanted, option_key) = (card.to_string(), key);
    let note = if to_qass { HANDED_NOTE } else { "queued" };
    let claimed = store
        .run(move |s| s.claim_ask(&wanted, "queued", option_key.as_deref(), &said, note, now()))
        .await
        .map_err(why)?;
    // Rewritten between the read and the claim: the words he read are not the ones in the
    // card now, so nothing is sent.
    if claimed.body != row.body {
        let back = card.to_string();
        let _ = store.run(move |s| s.reopen_ask(&back, None)).await;
        return Err(format!("{card} changed since you read it; look again"));
    }
    kick(terminals, agents, connections, store);
    Ok(result)
}

/// The worker a card is about, as it stands: its terminal, when that still holds an agent.
fn worker_of(
    row: &AskRow,
    agents: &Arc<AgentRegistry>,
    terminals: &Arc<TerminalRegistry>,
) -> Option<(u32, Standing)> {
    let terminal = u32::try_from(row.terminal?).ok()?;
    standing(agents, terminals, terminal).map(|s| (terminal, s))
}

/// What is typed for a queued answer on a route, rebuilt from the card and the stored answer.
fn line_for(row: &AskRow, route: Route) -> Option<String> {
    let body: AskCard = serde_json::from_str(&row.body).ok()?;
    let option = row.option.as_deref();
    let text = row.answer.as_deref().filter(|_| option.is_none());
    match route {
        Route::Worker(_) => {
            let said = match (option, text) {
                (Some(k), _) => format!("{} {}", body.handle, k.to_uppercase()),
                (None, Some(t)) => t.to_string(),
                (None, None) => return None,
            };
            let chose = option
                .and_then(|k| body.options.iter().find(|o| o.key == k))
                .map(|o| (o.key.as_str(), o.words.as_str()));
            Some(line_for_worker(&row.card, &said, chose))
        }
        // A hand-off names its card: the relay that closes it says which.
        Route::Qass(_) if row.note.as_deref() == Some(HANDED_NOTE) => Some(format!(
            "{} {}",
            row.card,
            line_for_qass(&body.handle, option, text)
        )),
        Route::Qass(_) => Some(line_for_qass(&body.handle, option, text)),
        Route::NoQass => None,
    }
}

/// Whether a flusher is running: one types every queued answer, so they go in order.
static FLUSHING: AtomicBool = AtomicBool::new(false);

/// Start the flusher unless one runs.
fn kick(
    terminals: &Arc<TerminalRegistry>,
    agents: &Arc<AgentRegistry>,
    connections: &Arc<ConnectionRegistry>,
    store: &StoreHandle,
) {
    if FLUSHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (terminals, agents, connections, store) = (
        terminals.clone(),
        agents.clone(),
        connections.clone(),
        store.clone(),
    );
    tokio::spawn(async move {
        loop {
            // A panic ends this look, not the flag: the queue is looked at again below.
            let look = tokio::spawn(flush(
                terminals.clone(),
                agents.clone(),
                connections.clone(),
                store.clone(),
            ));
            if look.await.is_err() {
                tokio::time::sleep(FLUSH_EVERY).await;
            }
            FLUSHING.store(false, Ordering::SeqCst);
            // An answer queued after the last look and before the flag went down.
            let waiting = store.run(|s| s.queued_asks()).await;
            let waiting = waiting.is_ok_and(|rows| !rows.is_empty())
                || watch_tell_due()
                || hands_live(&agents);
            if !waiting || FLUSHING.swap(true, Ordering::SeqCst) {
                break;
            }
        }
    });
}

/// Type every queued answer as its target takes input; returns when none is queued and the
/// last target typed to has settled.
async fn flush(
    terminals: Arc<TerminalRegistry>,
    agents: Arc<AgentRegistry>,
    connections: Arc<ConnectionRegistry>,
    store: StoreHandle,
) {
    let mut sent: HashMap<u32, Instant> = HashMap::new();
    loop {
        // A store that fails ends the look, unless a hand lives: those are memory, and are
        // looked at again within this loop rather than from a restart with no pause.
        let rows = match store.run(|s| s.queued_asks()).await {
            Ok(rows) => rows,
            Err(_) if hands_live(&agents) => Vec::new(),
            Err(_) => return,
        };
        if rows.is_empty()
            && !watch_tell_due()
            && !hands_live(&agents)
            && sent.values().all(|at| at.elapsed() >= SETTLE)
        {
            return;
        }
        // The oldest answer of a target goes first: a target seen once is left to it.
        let mut seen = HashSet::new();
        for row in rows {
            flush_card(
                &row,
                &mut seen,
                &mut sent,
                (&terminals, &agents, &connections, &store),
            )
            .await;
        }
        flush_watch(
            &seen,
            &mut sent,
            (&terminals, &agents, &connections, &store),
        )
        .await;
        flush_hands(
            &seen,
            &mut sent,
            (&terminals, &agents, &connections, &store),
        )
        .await;
        tokio::time::sleep(FLUSH_EVERY).await;
    }
}

/// One queued answer: typed if its target takes words now, given back if it cannot be
/// delivered, left alone otherwise.
async fn flush_card(
    row: &AskRow,
    seen: &mut HashSet<u32>,
    sent: &mut HashMap<u32, Instant>,
    (terminals, agents, connections, store): Hands<'_>,
) {
    let give_back = |why: String| async move {
        let (card, note) = (row.card.clone(), format!("not delivered: {why}"));
        let _ = store.run(move |s| s.reopen_ask(&card, Some(&note))).await;
        connections.asks_changed();
    };
    if now() - row.closed_at.unwrap_or_else(now) > GIVE_UP_SECS {
        return give_back("it waited too long".to_string()).await;
    }
    let worker = worker_of(row, agents, terminals);
    let qass = qass_terminal(terminals, agents, store).await;
    let route = route(row, worker.as_ref(), qass);
    let (target, to, note) = match route {
        Route::Worker(t) => (t, "answered", "owner, inbox"),
        Route::Qass(t) => (t, "passed", "passed to qass"),
        Route::NoQass => return give_back("qass has no tab".to_string()).await,
    };
    if !seen.insert(target) || sent.get(&target).is_some_and(|at| at.elapsed() < SETTLE) {
        return;
    }
    let qass_now = qass.and_then(|t| {
        standing(agents, terminals, t)
            .map(|s| (t, s, agents.typed_ago(t, crate::agents::now_unix())))
    });
    if !takes_words(route, worker.as_ref(), qass_now.as_ref()) {
        return;
    }
    let Some(line) = line_for(row, route) else {
        return give_back("its card could not be read".to_string()).await;
    };
    let card = row.card.clone();
    // Flipped before it is typed, so a chat answer or a close that came first wins and a
    // card is never typed twice.
    match store
        .run(move |s| s.deliver_ask(&card, to, note, now()))
        .await
    {
        Ok(true) => {}
        _ => return,
    }
    sent.insert(target, Instant::now());
    connections.asks_changed();
    match type_into(terminals, target, &line).await {
        Err(reason) => give_back(reason).await,
        // The owner's answer reached the agent; one passed to qass has not yet.
        Ok(_) if matches!(route, Route::Worker(_)) => {
            crate::telemetry::count(crate::telemetry::Event::Answered {
                waited: now() - row.opened_at,
            });
        }
        Ok(_) => {}
    }
}

#[cfg(test)]
mod tests {

    /// qass is told only after two looks in a row found no watcher, then not again for 30
    /// minutes; a watcher seen in between starts the count over.
    #[test]
    fn a_gone_watcher_is_told_after_two_looks_and_not_again_soon() {
        assert_eq!(heal_step(0, false, None), (0, false));
        assert_eq!(heal_step(0, true, None), (1, false));
        assert_eq!(heal_step(1, true, None), (0, true));
        assert_eq!(heal_step(1, false, None), (0, false));
        let soon = Some(Duration::from_secs(60));
        assert_eq!(heal_step(1, true, soon), (2, false));
        assert_eq!(heal_step(5, true, soon), (6, false));
        assert_eq!(heal_step(5, true, Some(HEAL_GAP)), (0, true));
    }

    /// qass on Claude here, watching on, at rest or not, its watcher alive or not.
    fn qass(alive: bool, rested: bool) -> Look {
        Look {
            watching: true,
            alive,
            claude: true,
            rested,
        }
    }

    /// The heal over `minutes` looks a minute apart, every tell renewed: the minutes that
    /// raised the owner's card.
    fn cards(
        heal: &mut Heal,
        look: impl Fn(i64) -> Look,
        minutes: std::ops::Range<i64>,
    ) -> Vec<i64> {
        minutes
            .filter(|m| look_ok(heal, look(*m), m * 60).raise)
            .collect()
    }

    /// One look whose card writes go through, as the loop clears them.
    fn look_ok(heal: &mut Heal, look: Look, now: i64) -> Step {
        let step = heal.step(look, now, || true);
        if step.cleared {
            heal.close_due = false;
        }
        if step.raise {
            heal.raise_due = false;
        }
        step
    }

    /// The five ways a claim has nobody to check it each show `waits`, and each shows `checks`
    /// again once fixed: watching off, a dead watcher, qass stuck (30 minutes not at rest on
    /// the heal's clock), a tab qass leaves alone and an asleep tab. A claim with no tab at all
    /// shows `checks` whatever the watcher does: qass closes it at its Start.
    #[test]
    fn qass_checks_a_claim_only_while_a_check_can_happen() {
        use crate::control::{Live, Status, StatusInput, status, tab_of};
        // Looks a minute apart from a rest at 0, at least four, to `since_rest`.
        let up = |alive: bool, since_rest: i64| {
            let mut heal = Heal::default();
            (0..=(since_rest / 60).max(3))
                .map(|m| heal.step(qass(alive, m == 0), m * 60, || false))
                .last()
                .is_some_and(|step| step.checker_up)
        };
        let claim = |watching: bool, alive: bool, since_rest: i64, skipped: bool, tab: &str| {
            let live = (tab == "live").then_some(Live {
                state: "idle",
                last_active: Some(5),
                subagents: 0,
            });
            let asleep = std::collections::BTreeMap::from_iter((tab == "asleep").then_some((7, 3)));
            // `qass_checks` is the switch and the heal's snapshot; the daemon adds the skip.
            let checks = watching && up(alive, since_rest) && !skipped;
            status(StatusInput {
                claimed_at: Some(4),
                stage: "implementing",
                updated_at: 6,
                tab: tab_of(live, &asleep, 7, checks),
                ..StatusInput::default()
            })
        };
        let fine = (true, true, 60, false, "live");
        assert_eq!(
            claim(fine.0, fine.1, fine.2, fine.3, fine.4),
            (Status::Checks, 4)
        );
        let broken = [
            ("watch off", (false, true, 60, false, "live")),
            ("dead watcher", (true, false, 60, false, "live")),
            ("qass stuck", (true, true, STUCK_AFTER_SECS, false, "live")),
            ("skipped", (true, true, 60, true, "live")),
            ("asleep tab", (true, true, 60, false, "asleep")),
        ];
        for (why, (w, a, r, s, t)) in broken {
            assert_eq!(claim(w, a, r, s, t), (Status::Waits, 4), "{why}");
        }
        // No tab at all: qass closes it failed at its Start, watcher or not.
        assert_eq!(
            claim(false, false, 60, false, "gone"),
            (Status::Checks, 4),
            "no tab"
        );
        assert_eq!(
            claim(true, true, STUCK_AFTER_SECS - 1, false, "live").0,
            Status::Checks,
            "working, not stuck yet"
        );
        // Fixed again: a qass back at rest resets the stuck clock.
        let mut heal = Heal::default();
        assert!(
            !heal
                .step(qass(true, false), STUCK_AFTER_SECS, || false)
                .checker_up
        );
        assert!(
            heal.step(qass(true, true), STUCK_AFTER_SECS + 60, || false)
                .checker_up
        );
    }

    /// The watcher ends every 29 minutes and qass starts the next: a gap of a minute or two,
    /// seen by up to [`HEAL_AFTER`] looks, keeps every claim checked. A third look with no
    /// watcher does not.
    #[test]
    fn a_minute_or_two_between_watchers_changes_no_claim() {
        let mut heal = Heal::default();
        let mut up = |m: i64, alive: bool| heal.step(qass(alive, true), m * 60, || true).checker_up;
        assert!(up(0, true));
        assert!(up(1, false), "one look in the gap");
        assert!(up(2, true));
        assert!(up(3, false) && up(4, false), "two looks in the gap");
        assert!(up(5, true));
        assert!(up(6, false) && up(7, false));
        assert!(!up(8, false), "gone for three looks");
        assert!(up(9, true), "back with the next watcher");
    }

    /// A change in what qass can check tells every client the board changed, with no task
    /// written; the same snapshot again tells nobody.
    #[test]
    fn a_change_in_what_qass_can_check_reaches_clients_with_no_task_write() {
        let agents = AgentRegistry::new().expect("registry");
        let mut changed = agents.subscribe_tasks();
        let told = AtomicBool::new(false);
        for (now, says) in [(false, false), (true, true), (true, false), (false, true)] {
            announce_change(&told, now, &agents);
            assert_eq!(changed.try_recv().is_ok(), says, "{now}");
        }
    }

    /// A killed watcher with qass at rest: told every 30 minutes, each tell failed after 10
    /// with no watcher, and the third failure raises the card, once, in under 90 minutes.
    /// Failures after it raise none.
    #[test]
    fn a_dead_watcher_raises_one_card_after_three_failed_tells() {
        let mut heal = Heal::default();
        let raised = cards(&mut heal, |_| qass(false, true), 0..400);
        assert_eq!(
            raised,
            vec![71],
            "tells at 1, 31 and 61, each failed 10 later"
        );
        assert!(heal.unwatched.failed > CARD_AFTER, "it went on failing");
        assert_eq!(
            heal.unwatched.since,
            Some(60),
            "the card names the first tell"
        );
    }

    /// A qass stuck working (30 minutes not at rest) is told like one at rest, though the line
    /// waits for it to rest, and its failed tells raise the card the same way.
    #[test]
    fn a_qass_stuck_working_with_no_watcher_raises_the_card() {
        let mut heal = Heal::default();
        let raised = cards(&mut heal, |_| qass(false, false), 0..400);
        assert_eq!(raised, vec![101], "stuck at 30, tells at 31, 61 and 91");
        // Working, not stuck, is not missing.
        let mut heal = Heal::default();
        assert!(cards(&mut heal, |_| qass(false, false), 0..29).is_empty());
        assert_eq!(heal.tried, None);
    }

    /// A qass stuck working with its watcher running cannot check either: each try is
    /// counted without a tell (its watcher is fine, the line would wait for its rest), the
    /// third failure raises the card, and its rest closes it.
    #[test]
    fn a_qass_stuck_working_with_its_watcher_running_raises_the_card() {
        let mut heal = Heal::default();
        let mut told = false;
        let raised: Vec<i64> = (0..120)
            .filter(|m| {
                let step = heal.step(qass(true, false), m * 60, || {
                    told = true;
                    true
                });
                heal.raise_due &= !step.raise;
                step.raise
            })
            .collect();
        assert_eq!(raised, vec![101], "stuck at 30, tries at 31, 61 and 91");
        assert!(!told, "a running watcher is never told to start");
        let step = heal.step(qass(true, true), 120 * 60, || true);
        assert!(step.cleared && step.checker_up, "{step:?}");
        assert_eq!(heal.unwatched, Unwatched::default());
    }

    /// A watcher seen again starts the count over: two failures, a live watcher, and the card
    /// needs three more. The switch off starts it over too. A card raised is closed by
    /// either, and a later run raises a new one.
    #[test]
    fn a_watcher_seen_again_resets_the_failed_tells() {
        let mut heal = Heal::default();
        assert!(cards(&mut heal, |_| qass(false, true), 0..50).is_empty());
        assert_eq!(heal.unwatched.failed, 2);
        assert!(!heal.step(qass(true, true), 50 * 60, || true).raise);
        assert_eq!(heal.unwatched, Unwatched::default());
        let raised = cards(&mut heal, |_| qass(false, true), 51..400);
        assert_eq!(raised.len(), 1);
        assert!(raised[0] > 51 + 60, "three new failures: {raised:?}");
        let off = Look {
            watching: false,
            ..qass(false, true)
        };
        assert!(
            heal.step(off, 400 * 60, || true).cleared,
            "off closes the card"
        );
        heal.close_due = false;
        assert_eq!(heal.unwatched, Unwatched::default());
        assert!(!heal.step(off, 401 * 60, || true).cleared, "closed once");
        let raised = cards(&mut heal, |_| qass(false, true), 402..600);
        assert_eq!(raised.len(), 1, "a new run, a new card");
        assert!(heal.step(qass(true, true), 600 * 60, || true).cleared);
    }

    /// A close the store failed stays due at every look, through a new run of failures too.
    /// The new run's card waits for it, so it never lands on the old card, and once the close
    /// goes through it is raised at that same look. A raise the store failed is tried again.
    #[test]
    fn a_card_close_that_failed_is_tried_again() {
        let mut heal = Heal::default();
        assert_eq!(cards(&mut heal, |_| qass(false, true), 0..200).len(), 1);
        // From here every close fails: close_due stays as the step set it.
        assert!(heal.step(qass(true, true), 200 * 60, || true).cleared);
        assert!(
            heal.step(qass(true, true), 201 * 60, || true).cleared,
            "again"
        );
        for m in 202..400 {
            let step = heal.step(qass(false, true), m * 60, || true);
            assert!(step.cleared, "still due while a new run fails, minute {m}");
            assert!(!step.raise, "no card over the old one, minute {m}");
        }
        assert!(heal.raise_due, "the new run reached its card");
        // The close goes through; the card is raised at that look and, failed once, at the next.
        heal.close_due = false;
        assert!(heal.step(qass(false, true), 400 * 60, || true).raise);
        let step = look_ok(&mut heal, qass(false, true), 401 * 60);
        assert!(step.raise && !step.cleared, "{step:?}");
        assert!(
            !look_ok(&mut heal, qass(false, true), 402 * 60).raise,
            "raised once"
        );
        // The run ends: its own card is closed.
        assert!(look_ok(&mut heal, qass(true, true), 403 * 60).cleared);
        assert!(!heal.raise_due && !heal.close_due);
    }

    /// The card says since when, on the wall clock, in values the card format takes.
    #[test]
    fn the_card_says_qass_is_not_watching_since_its_first_tell() {
        let utc = crate::schedule::Zone {
            local: crate::schedule::Naive::from_secs,
            unix: crate::schedule::Naive::secs,
        };
        let card = unwatched_card(9 * 3600 + 5 * 60, utc);
        assert_eq!(card.asks, "qass is not watching since 09:05");
        // Every rule of the format holds, two options among them.
        assert_eq!(card.problems(), Vec::<String>::new());
        let labels: Vec<_> = card.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["Start watching again", "Leave it off"]);
    }

    /// The late runs' card names each run, when it was due and when it ran, under a handle of
    /// the day, in values the card format takes.
    #[test]
    fn the_late_card_says_which_runs_waited_and_when_they_ran() {
        let utc = crate::schedule::Zone {
            local: crate::schedule::Naive::from_secs,
            unix: crate::schedule::Naive::secs,
        };
        let morning = 86_400 * 2 + 7 * 3600 + 12 * 60;
        let why = "the Mac was in a dark wake on battery".to_string();
        let card = late_card(
            &[
                ("x-replies".into(), 86_400 * 2 + 3600, why.clone()),
                ("nightly".into(), 86_400 * 2 + 5 * 3600, why),
            ],
            morning,
            utc,
        );
        assert_eq!(
            card.asks,
            "Started late: x-replies (due 01:00, started 07:12); nightly (due 05:00, started 07:12)"
        );
        assert_eq!(card.handle, "schedules-0103");
        assert_eq!(card.urgency, "later");
        assert!(
            card.why
                .starts_with("the Mac was in a dark wake on battery")
        );
        assert_eq!(card.problems(), Vec::<String>::new());
    }

    use super::*;

    /// The three turn ends an agent left him, two with no "?", ask him;
    /// a report, a cut courtesy and a word that only starts like an offer do not.
    #[test]
    fn a_turn_end_asks_him_by_its_mark_or_its_offer() {
        let asks = |line: &str| turn_asks_him(Some(line), None, 0);
        for line in [
            "Worktree acip PR olarak hazirlayayim mi?",
            "Logo PR'i icin \"commit et, PR ac, merge et\" dersen /commit ile commit atip push'layacagim.",
            "İstersen bunu ayrı bir iş olarak güncellerim.",
            "Istersen bunu ayri bir is olarak guncellerim.",
            "Worktree açıp PR olarak hazırlayayım mı",
            "Shall I merge it now.",
            "Do you want me to deploy it as well.",
            "**Merge PR #513 now or deploy first?**",
            "Built and tested. Merge PR #513 now or deploy first? Say which.",
            "Makineyi yeniden başlatayım mı (`sudo reboot`)? Açılınca kontrol ederim.",
            "Merge it now (\"yes\" or \"no\")?\"",
            "Hazır. Başka bir şey gerekmiyorsa demen yeter.",
            "Hazır, demen yeterli.",
            "Sıradaki işi başlatırım, istiyorsan söyle.",
            "Sıradaki işi başlatırım, İstiyorsan söyle.",
            "Siradaki isi baslatirim, istiyorsan soyle.",
            "Seçenekler yukarıda, numarayla cevapla.",
            "Silmemi istiyorsan \"sil\" de.",
            "Hepsini kapatmak için \"10'u da\" deyin.",
            "Devam için `evet` de, sonra açarım.",
            "Onay için “tamam” de",
            // Real drafts the owner answered (W1512, W1574).
            "Testin başlaması için senin bir şey yapman gerekmiyor. Pixel'i daha erken başlatmak istersen telefonun Wi-Fi'ının açık olduğuna bakman yeter.",
            "Bekleyen bir önerim de duruyor: main'de yeni push gelince eski, bitmemiş main koşusunun iptali. İstersen xheron-53'e ilk iş olarak bunu yaptırayım.",
            "Yarın devam edelim mi?",
            // An offer to act tomorrow still asks; only a word to say tomorrow waits.
            "İstersen yarın sabah ilk iş deploy ederim.",
            "Want me to schedule it for tomorrow.",
        ] {
            assert!(asks(line), "{line}");
        }
        for not in [
            "",
            "Merged and deployed, staging returns 200.",
            "Migration onaylandı, prod'a gitti.",
            "Let me know if you need anything else.",
            "If you want more detail, the log is in logs/run.txt.",
            "Bu dosyada midye yok.",
            "The report is at https://x.dev/r?id=4 now.",
            "Why did it fail? Because the cache was stale. Fixed in PR #3.",
            "let x = ok ? a : b; it is set.",
            "Bulundu: kaynağında \"zaten ücretsiz\" de çıkıyor.",
            "Ron \"tamam\" deyince test eder.",
            "Düzelttim, şöyle yaptım.",
            // Real drafts that only said how to resume later (W1578, W1545, W1471, W1472, W1509).
            "Devam etmek istediğinde \"seo bloglara devam\" demen yeterli.",
            "Bu oturum kapatılabilir. Ajanlar kapanınca kaybolur, ama handoff dosyaları kalır; yarın \"devam et\" demen yeterli.",
            "eval'in de boşta olduğu doğrulandı, artık bütün session'lar park etti. Yarın \"devam et\" demen yeterli.",
            "Yarın \"devam\" dersen sırayı şöyle öneriyorum: 1. Staging kurulumunu ve Stripe testini bitirmek. 2. Paralel olarak D3 konsol sayfasını yazmak: yerleşim B ve organizasyon bazlı grafikler, açık ve koyu tema. 3. Top-up'ta T3 incelemesi ve T4.",
            "1. adımı yapıp 2. ve 3. adımları Friedrich'e tek bir mesajla sormayı öneriyorum. Ama \"bu konuya sonra bakalım\" demiştin; ne zaman istersen oradan devam ederiz.",
            "Whenever you want to pick this up, \"go on\" de.",
        ] {
            assert!(!asks(not), "{not}");
        }
    }

    /// The label keeps 57 characters at each end of a long paragraph (the hook's `ends_kept`):
    /// the whole paragraph in `said` decides, so a "yarın" or a "?" in the cut middle counts. A
    /// paragraph the hook itself cut ("…") and an older hook leave the label to decide.
    #[test]
    fn a_turn_end_is_read_whole_not_by_its_cut_label() {
        let cut = |whole: &str| {
            let chars: Vec<char> = whole.chars().collect();
            let head: String = chars[..57].iter().collect();
            let tail: String = chars[chars.len() - 57..].iter().collect();
            format!("{head} ... {tail}")
        };
        let later = "Build is green and the three fixes are merged into main now. Yarın sabah kalan iki PR'ı açıp review'a gönderirim; \"devam et\" dersen başlarım.";
        let label = cut(later);
        assert!(!label.contains("Yarın"), "{label}");
        assert!(
            turn_asks_him(Some(&label), None, 0),
            "the label alone offers"
        );
        assert!(!turn_asks_him(
            Some(&label),
            Some(&format!("Done.\n\n{later}")),
            0
        ));
        let asks = "Two ways forward here, both of them tested on staging today. Merge PR #12 first or ship the hotfix alone? Either way I keep the rollback for it ready on the build box.";
        let label = cut(asks);
        assert!(!label.contains('?'), "{label}");
        assert!(!turn_asks_him(Some(&label), None, 0));
        assert!(turn_asks_him(Some(&label), Some(asks), 0));
        // Past the hook's own cap the label stands in; sub-agents at work still hold it back.
        assert!(!turn_asks_him(
            Some(&label),
            Some("Merge PR #12 first or…"),
            0
        ));
        assert!(!turn_asks_him(Some(&label), Some(asks), 1));
        // Code ticks the whole paragraph lost still make a quoted answer through the label.
        assert!(turn_asks_him(
            Some("Devam için `evet` de."),
            Some("Devam için evet de."),
            0
        ));
    }

    #[test]
    fn qass_setting_it_to_other_work_answers_nothing() {
        assert!(not_his(
            "While E7 waits on the owner: do the parts it does not hold up."
        ));
        assert!(not_his("While W12 waits on the owner: go on."));
        assert!(!not_his("While E2E tests run, fix the lint."));
        assert!(!not_his("While E7 runs, look at the logs."));
        assert!(!not_his("The owner answered E7: \"B\"."));
        assert!(not_his("<task-notification>done</task-notification>"));
        // What the harness types for an agent team's teammate is not him either.
        let teammate = "Another Claude session sent a message:\n<teammate-message teammate_id=\"eval-subset\" color=\"red\">\nbody\n</teammate-message>";
        assert!(not_his(teammate));
        assert!(not_his(
            "<teammate-message teammate_id=\"e3\">x</teammate-message>"
        ));
        assert!(not_his(&format!("[from qass, tab 3] {teammate}")));
        assert!(!his_own(teammate));
        assert!(!not_his("Another Claude session is slow, look at it."));
    }

    /// Terminal 1243, 2026-12-15: three turn ends said they wait for his money approval and made
    /// no card; they fail on the code before `waits_on_him`.
    #[test]
    fn a_turn_end_that_waits_for_his_word_asks_him() {
        let asks = |line: &str| turn_asks_him(Some(line), None, 0);
        let real = [
            "Ek koşu hazır, senin onayını bekliyor (~$0,55, toplam ~$2,15).",
            "Kod son haliyle hazır. Ek eval için (~$0,55, toplam ~$2,15) onayını bekliyorum. Onay gelirse ek koşu `bb14ef12` + sürüm değişikliği üzerinde yapılacak.",
            "Sürüm ajanının bu mesajı, az önceki raporunun Türkçe tekrarı; yeni bilgi yok. Kod `bb14ef12` üzerinde son haliyle hazır; ek eval (~$0,55, toplam ~$2,15) için onayını bekliyorum.",
        ];
        for line in real {
            assert!(asks(line), "{line}");
            let said = format!("Önceki paragraf, onaysız.\n\n{line}");
            assert!(turn_asks_him(Some(line), Some(&said), 0), "{line}");
            assert!(!turn_asks_him(Some(line), Some(&said), 1), "{line}");
        }
        for line in [
            "Onayını bekliyorum.",
            "Merge için onayini bekliyorum.",
            "Merge için onayın lazım.",
            "Silmeden önce onayına ihtiyacım var.",
            "Deploy is ready; waiting for your approval.",
            "I need your go-ahead to run the migration.",
        ] {
            assert!(asks(line), "{line}");
        }
        for not in [
            "Senkron reviewer'ının son onayını bekliyorum.",
            "Q1932'nin cevabını bekliyorum, telefona dokunmuyorum.",
            "Review kararını bekliyorum.",
            "Q1773'teki onayını bekliyorum.",
            "Tab 3'ün yanıtını bekliyorum.",
            "Nothing is waiting on you right now.",
            "The pass takes about 30 to 60 minutes. Nothing is waiting on you right now.",
            "Senden yeni bir karar beklemiyorum.",
            "Onayını beklerken testleri koşturuyorum.",
            "Yarın onayını bekliyorum.",
            "Arayüz reviewer'ının cevabı bekleniyor.",
            "I am not waiting for your approval.",
            "Waiting for your approval is no longer needed.",
            "Waiting on your reviewer's pick, nothing for you.",
            "We don't need your approval for this.",
            "Waiting for your approval tomorrow.",
            "Onayını aldım, merge CI'ı bekliyor.",
        ] {
            assert!(!turn_asks_him(Some(not), None, 0), "{not}");
        }
    }

    #[test]
    fn his_words_are_one_clean_line() {
        assert_eq!(
            clean_text("  run it\ntwice\u{1b}[31m\u{202e} ").as_deref(),
            Some("run it twice[31m")
        );
        assert_eq!(clean_text(" \n\t "), None);
    }

    #[test]
    fn agents_are_keyed_one_way_whatever_the_spelling() {
        assert_eq!(agent_key("T52"), Some(("T52".into(), Some(52))));
        assert_eq!(agent_key("52"), Some(("T52".into(), Some(52))));
        assert_eq!(agent_key("ubox/T2"), Some(("ubox/T2".into(), None)));
        assert_eq!(agent_key("ubox/2"), Some(("ubox/T2".into(), None)));
        for bad in ["", "T", "x52", "ubox/", "/T2", "ubox/x"] {
            assert_eq!(agent_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_machine_of_a_card_agent_is_the_key_prefix() {
        assert_eq!(remote_of("cdev/T46"), Some("cdev"));
        assert_eq!(remote_of("cdev/46"), Some("cdev"));
        for here in ["T52", "52", "", "cdev/", "cdev/x"] {
            assert_eq!(remote_of(here), None, "{here:?}");
        }
    }

    #[test]
    fn a_prompt_head_names_its_card_whole() {
        assert_eq!(
            card_in_prompt("The owner answered E7: \"billing B\"").as_deref(),
            Some("E7")
        );
        assert_eq!(
            card_in_prompt("The owner answered E70: x").as_deref(),
            Some("E70")
        );
        assert_eq!(card_in_prompt("The owner answered E7x"), None);
        assert_eq!(card_in_prompt("The owner answered E"), None);
        assert_eq!(card_in_prompt("run the tests for E7"), None);
        assert_eq!(
            card_in_prompt("The owner answered W12: \"merge it\"").as_deref(),
            Some("W12")
        );
        assert_eq!(card_in_prompt("The owner answered X12"), None);
        // The agent's own question, relayed by qass, is read the same way.
        assert_eq!(
            card_in_prompt("The owner answered Q31: \"wait\"").as_deref(),
            Some("Q31")
        );
        assert!(not_his("While Q31 waits on the owner: go on."));
        // Only his own words bring back a question he left: not qass's or another tab's.
        assert!(his_own("where were we"));
        assert!(!his_own(&format!(
            "{} where were we",
            sender_tag("qass", 473)
        )));
        assert!(!his_own("<task-notification>done</task-notification>"));
        assert!(!his_own("While E7 waits on the owner: do the rest"));
        assert!(!his_own("   "));
        assert!(!his_own(
            "The owner answered Q31: \"wait\". He chose B: Wait."
        ));
        // An agent's card may leave out an option's reason; every other problem stands.
        assert!(reason_missing("option b reason is empty"));
        assert!(!reason_missing("option b label is empty"));
        // Relayed by qass from its tab, the line carries `qoop prompt`'s sender tag first.
        let tagged = format!("{} The owner answered E7: \"go\"", sender_tag("qass", 473));
        assert_eq!(card_in_prompt(&tagged).as_deref(), Some("E7"));
        assert!(not_his(&format!(
            "{} While E7 waits on the owner: do the rest",
            sender_tag("qass", 473)
        )));
        // A long text typed into a tab reaches the hook wrapped as a paste, whoever wrote it.
        let wrapped = |text: &str| format!("\n\n<pasted_content id=\"9879\">\n{text}");
        assert_eq!(card_in_prompt(&wrapped(&tagged)).as_deref(), Some("E7"));
        assert!(not_his(&wrapped(
            "[from qass, tab 473] While E7 waits on the owner: go"
        )));
        assert!(!his_own(&wrapped("[from qass, tab 473] look at the logs")));
        assert!(his_own(&wrapped("here is the log, look at it")));
        assert_eq!(
            untagged("[from x] The owner answered E7"),
            "[from x] The owner answered E7"
        );
        assert!(not_his(
            "[from qass, tab 473]  While E7 waits on the owner: go"
        ));
        assert_eq!(draft_handle("Api-local PR 513", 52), "api52");
        assert_eq!(draft_handle("ödeme", 3), "deme3");
        assert_eq!(draft_handle("***", 4), "agent4");
        assert_eq!(draft_handle("Api-local PR 513", "-t3"), "api-t3");
    }

    #[test]
    fn the_worker_is_told_what_qass_tells_it_today() {
        assert_eq!(
            line_for_worker("E7", "billing B", Some(("b", "Do not run 0042 yet."))),
            "The owner answered E7: \"billing B\". He chose B: Do not run 0042 yet. Those are the words of the owner: do only what they allow, and ask before anything more."
        );
        assert_eq!(
            line_for_worker("E7", "use the old column", None),
            "The owner answered E7: \"use the old column\". Those are the words of the owner: do only what they allow, and ask before anything more."
        );
        assert_eq!(line_for_qass("billing", Some("b"), None), "billing B");
        assert_eq!(
            line_for_qass("billing", None, Some("run it twice")),
            "billing run it twice"
        );
    }

    fn card(session: Option<&str>) -> AskRow {
        AskRow {
            id: 1,
            card: "E7".into(),
            agent: Some("T5".into()),
            terminal: Some(5),
            session: session.map(String::from),
            task: None,
            status: "open".into(),
            note: None,
            body: String::new(),
            answer: None,
            option: None,
            opened_at: 0,
            closed_at: None,
        }
    }

    fn at(state: &str, session: Option<&str>) -> Standing {
        Standing {
            state: state.into(),
            readiness: "ready".into(),
            session: session.map(String::from),
        }
    }

    /// A dialog's draft goes to qass even when its agent is back at rest in the same
    /// conversation: the dialog is gone, and his words would be a prompt about nothing.
    #[test]
    fn a_dialog_draft_always_goes_to_qass() {
        let dialog = AskRow {
            card: "W7".into(),
            task: None,
            ..card(Some("s1"))
        };
        let waiting = AskRow {
            task: Some(3),
            ..dialog.clone()
        };
        let worker = Some((5, at("idle", Some("s1"))));
        assert_eq!(route(&dialog, worker.as_ref(), Some(9)), Route::Qass(9));
        assert_eq!(route(&waiting, worker.as_ref(), Some(9)), Route::Worker(5));
    }

    #[test]
    fn a_card_takes_the_direct_route_only_with_a_matching_session_and_an_agent_coming_to_rest() {
        let worker = |state, session| Some((5, at(state, session)));
        // The same conversation, at rest or mid-turn: straight to the worker, never refused.
        for state in ["idle", "done", "working"] {
            assert_eq!(
                route(
                    &card(Some("s1")),
                    worker(state, Some("s1")).as_ref(),
                    Some(9)
                ),
                Route::Worker(5),
                "{state}"
            );
        }
        // No session on the card, or none reported by the agent: through qass.
        assert_eq!(
            route(&card(None), worker("idle", Some("s1")).as_ref(), Some(9)),
            Route::Qass(9)
        );
        assert_eq!(
            route(&card(Some("s1")), worker("idle", None).as_ref(), Some(9)),
            Route::Qass(9)
        );
        // Neither says a session (opencode, amp, goose, cursor): two blanks are not a match.
        assert_eq!(
            route(&card(None), worker("idle", None).as_ref(), Some(9)),
            Route::Qass(9)
        );
        // Another conversation in the terminal (a /clear, a new session): through qass.
        assert_eq!(
            route(
                &card(Some("s1")),
                worker("idle", Some("s2")).as_ref(),
                Some(9)
            ),
            Route::Qass(9)
        );
        // The worker waits on him or is gone: through qass.
        for state in ["blocked", "sleeping", "failed"] {
            assert_eq!(
                route(
                    &card(Some("s1")),
                    worker(state, Some("s1")).as_ref(),
                    Some(9)
                ),
                Route::Qass(9),
                "{state}"
            );
        }
        assert_eq!(route(&card(Some("s1")), None, Some(9)), Route::Qass(9));
        // Nobody to take it: refused, never "busy".
        assert_eq!(route(&card(None), None, None), Route::NoQass);
    }

    /// A card the owner handed to qass is claimed as the answer does it: no longer open, and
    /// when it is typed (the route worked out again from the stored row, as `flush_card` does)
    /// it goes to qass even though its worker is the same conversation and at rest, typed as
    /// exactly `<card> <handle> you decide`; with no qass it is refused. Given back (`reopen_ask`
    /// clears the note), it routes as any card until he hands it again.
    #[test]
    fn a_card_handed_to_qass_goes_to_qass_until_it_is_reopened() {
        let s = qoop_store::Store::in_memory().expect("store");
        let body = r#"{"handle":"billing","urgency":"now","doing":"d","why":"w","asks":"a","options":[{"key":"a","label":"A","reason":"r","words":"go"}]}"#;
        s.add_ask("Q5", None, Some(5), Some("s1"), body, 1).unwrap();
        s.claim_ask("Q5", "queued", None, HANDED_WORDS, HANDED_NOTE, 2)
            .unwrap();
        let row = s.ask("Q5").unwrap().unwrap();
        assert_eq!(row.status, "queued", "no longer open");
        let worker = Some((5, at("idle", Some("s1"))));
        assert_eq!(route(&row, worker.as_ref(), Some(9)), Route::Qass(9));
        assert_eq!(
            line_for(&row, Route::Qass(9)).as_deref(),
            Some("Q5 billing you decide")
        );
        assert_eq!(route(&row, worker.as_ref(), None), Route::NoQass);
        s.reopen_ask("Q5", None).unwrap();
        let row = s.ask("Q5").unwrap().unwrap();
        assert_eq!(row.status, "open");
        assert_eq!(route(&row, worker.as_ref(), Some(9)), Route::Worker(5));
        // A reopen after a failed delivery leaves its reason as the note, not the hand-off.
        s.claim_ask("Q5", "queued", None, HANDED_WORDS, HANDED_NOTE, 3)
            .unwrap();
        s.reopen_ask("Q5", Some("not delivered: qass has no tab"))
            .unwrap();
        let row = s.ask("Q5").unwrap().unwrap();
        assert_eq!(route(&row, worker.as_ref(), Some(9)), Route::Worker(5));
    }

    /// qass's relay of a handed card closes that card by the id it was handed with, and leaves
    /// another open card alone.
    #[tokio::test]
    async fn the_relay_of_a_handed_card_closes_that_card_only() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let mut s = qoop_store::Store::in_memory().expect("store");
        let ws = s.create_workspace("work", 1).unwrap();
        s.create_workspace(QASS_SPACE, 2).unwrap();
        s.create_terminal(7, ws, "/tmp", "/bin/sh", 1).unwrap();
        s.create_terminal(8, ws, "/tmp", "/bin/sh", 1).unwrap();
        let body =
            r#"{"handle":"billing","urgency":"now","doing":"d","why":"w","asks":"a","options":[]}"#;
        s.add_ask("Q5", None, Some(7), None, body, 1).unwrap();
        s.add_ask("E1", None, Some(8), None, body, 1).unwrap();
        s.claim_ask("Q5", "queued", None, HANDED_WORDS, HANDED_NOTE, 2)
            .unwrap();
        assert!(s.deliver_ask("Q5", "passed", "passed to qass", 3).unwrap());
        let store = StoreHandle::new(s);
        let relay = "The owner answered Q5: \"billing you decide\", and qass decided: wait. \
                     Do only what that allows, and ask before anything more.";
        relayed(Some(relay), 7, &agents, &connections, &store).await;
        let status = |card: &'static str| {
            let store = store.clone();
            async move {
                store
                    .run(move |s| s.ask(card))
                    .await
                    .unwrap()
                    .unwrap()
                    .status
            }
        };
        assert_eq!(status("Q5").await, "closed");
        assert_eq!(status("E1").await, "open");
    }

    /// An answer frame from before the hand-off reads as no hand-off, and none is written
    /// when it is off.
    #[test]
    fn an_answer_frame_without_to_qass_reads_as_none() {
        let old = r#"{"kind":"answer","card":"Q3","option":"a"}"#;
        let op: AskOp = serde_json::from_str(old).unwrap();
        assert!(matches!(&op, AskOp::Answer { to_qass: false, .. }));
        assert!(!serde_json::to_string(&op).unwrap().contains("to_qass"));
    }

    #[test]
    fn words_are_typed_only_to_a_target_at_rest_and_qass_only_when_nobody_is_typing() {
        let worker = |state| Some((5, at(state, Some("s1"))));
        let qass = |state, typed: Option<i64>| Some((9, at(state, None), typed));
        assert!(takes_words(Route::Worker(5), worker("idle").as_ref(), None));
        assert!(!takes_words(
            Route::Worker(5),
            worker("working").as_ref(),
            None
        ));
        assert!(takes_words(
            Route::Qass(9),
            None,
            qass("idle", None).as_ref()
        ));
        assert!(takes_words(
            Route::Qass(9),
            None,
            qass("done", Some(31)).as_ref()
        ));
        for state in ["working", "blocked", "sleeping", "starting"] {
            assert!(
                !takes_words(Route::Qass(9), None, qass(state, None).as_ref()),
                "{state}"
            );
        }
        assert!(!takes_words(
            Route::Qass(9),
            None,
            qass("idle", Some(5)).as_ref()
        ));
        assert!(!takes_words(
            Route::Qass(9),
            None,
            qass("idle", Some(29)).as_ref()
        ));
        assert!(!takes_words(Route::NoQass, None, None));
    }

    #[test]
    fn a_queued_answer_is_typed_as_the_route_says_when_it_is_sent() {
        let body = r#"{"handle":"billing","urgency":"now","doing":"d","why":"w","asks":"a","options":[{"key":"b","label":"B","reason":"r","words":"Do not run 0042 yet."}]}"#;
        let mut row = card(None);
        row.body = body.into();
        row.card = "E7".into();
        row.option = Some("b".into());
        row.answer = Some("b".into());
        assert_eq!(line_for(&row, Route::Qass(9)).as_deref(), Some("billing B"));
        assert!(
            line_for(&row, Route::Worker(5))
                .unwrap()
                .contains("He chose B: Do not run 0042 yet")
        );
        row.option = None;
        row.answer = Some("run it twice".into());
        assert_eq!(
            line_for(&row, Route::Qass(9)).as_deref(),
            Some("billing run it twice")
        );
        assert_eq!(line_for(&row, Route::NoQass), None);
    }

    #[test]
    fn text_is_refused_to_a_blocked_trusting_sleeping_or_working_agent() {
        assert_eq!(refusal("idle", "ready"), None);
        assert_eq!(refusal("done", "ready"), None);
        assert_eq!(refusal("blocked", "ready"), Some("blocked"));
        assert_eq!(refusal("idle", "trust_required"), Some("trust"));
        assert_eq!(refusal("sleeping", "ready"), Some("sleeping"));
        assert_eq!(refusal("working", "ready"), Some("working"));
        let rest = |state: &str| Standing {
            state: state.into(),
            readiness: "ready".into(),
            session: None,
        };
        assert!(rest("idle").at_rest() && rest("done").at_rest());
        assert!(!rest("failed").at_rest() && !rest("starting").at_rest());
    }

    /// qass tells the owner an item is done: refused from any terminal but qass's own, refused
    /// for an item not closed verified, sent once whole (`QassSaid`) for one that is, and
    /// refused the second time for the same close.
    #[tokio::test]
    async fn qass_says_once_from_its_own_terminal() {
        let agents = Arc::new(AgentRegistry::new().expect("registry"));
        let connections = Arc::new(ConnectionRegistry::default());
        let terminals = Arc::new(TerminalRegistry::default());
        let s = qoop_store::Store::in_memory().expect("store");
        let ws = s.create_workspace("crw", 1).unwrap();
        s.create_workspace(QASS_SPACE, 2).unwrap();
        let (item, key) = s.add_item(ws, "crw alarms", "", None, 10).unwrap();
        let store = StoreHandle::new(s);
        let token = crate::agents::mint_token(9);
        agents.register(
            9,
            qoop_domain::TerminalId::new("9".to_string()),
            token.clone(),
        );
        let qass = |space: &str| Caller {
            terminal: Some(9),
            token: Some(token.as_str().to_string()),
            space: Some(space.to_string()),
        };
        let say = || AskOp::Say {
            items: vec![key.clone()],
            text: "Boss, crw alarms are done; try `crw --help`.".into(),
        };
        let mut heard = connections.subscribe_qass_said();
        let ask = |caller: Caller, op: AskOp| {
            let (terminals, agents, connections, store) = (
                terminals.clone(),
                agents.clone(),
                connections.clone(),
                store.clone(),
            );
            async move {
                write(
                    "1".into(),
                    caller,
                    None,
                    op,
                    &terminals,
                    &agents,
                    &connections,
                    &store,
                )
                .await
            }
        };
        let refused = |said: &ControlResponse, why: &str| matches!(said, ControlResponse::Failed { reason, .. } if reason.contains(why));
        let said = ask(qass("work"), say()).await;
        assert!(
            refused(&said, "a message is written from qass's own space"),
            "{said:?}"
        );
        let tokenless = Caller {
            terminal: Some(9),
            token: None,
            space: Some(QASS_SPACE.into()),
        };
        let said = ask(tokenless, say()).await;
        assert!(
            refused(&said, "a message is written from qass's own terminal"),
            "{said:?}"
        );
        let other = Caller {
            terminal: Some(4),
            token: Some(token.as_str().to_string()),
            space: Some(QASS_SPACE.into()),
        };
        assert!(refused(&ask(other, say()).await, "was refused"));
        let said = ask(qass(QASS_SPACE), say()).await;
        assert!(refused(&said, "is not closed verified"), "{said:?}");
        store
            .run(move |s| {
                s.start_item(item, 20)?;
                s.close_task(item, qoop_store::task::Outcome::Verified, "works", 30)
                    .map(|_| ())
            })
            .await
            .unwrap();
        let said = ask(qass(QASS_SPACE), say()).await;
        assert!(
            matches!(
                said,
                ControlResponse::AskWritten {
                    result: AskResult::Said,
                    ..
                }
            ),
            "{said:?}"
        );
        match heard.try_recv().expect("the message went out") {
            crate::control::EventMessage::QassSaid {
                text,
                items,
                terminal,
                space,
                ..
            } => {
                assert!(text.starts_with("Boss, crw alarms are done"));
                assert_eq!(items[0].title, "crw alarms");
                assert_eq!(items[0].space.as_deref(), Some("crw"));
                assert_eq!((terminal, space.as_deref()), (9, Some(QASS_SPACE)));
            }
            other => panic!("{other:?}"),
        }
        let said = ask(qass(QASS_SPACE), say()).await;
        assert!(refused(&said, "already told"), "{said:?}");
        assert!(heard.try_recv().is_err(), "nothing said twice");
    }

    /// A terminal 7 on a Mac with qass, its task opened as an edit opens one (the owner's cut
    /// prompt for a goal) and waiting on him since `waiting`.
    fn waiting_stack(goal: &str, waiting: i64) -> StoreHandle {
        let mut s = qoop_store::Store::in_memory().expect("store");
        let ws = s.create_workspace("work", 1).unwrap();
        s.create_workspace(QASS_SPACE, 2).unwrap();
        s.create_terminal(7, ws, "/tmp", "/bin/sh", 1).unwrap();
        s.begin_task(7, goal, None, waiting - 5).unwrap();
        assert!(s.wait_on_owner(7, waiting).unwrap().is_some());
        StoreHandle::new(s)
    }

    async fn live_cards(store: &StoreHandle) -> Vec<AskRow> {
        store.run(|s| s.live_asks()).await.unwrap()
    }

    /// The owner's own angry prompt is the goal of a task qoop opened when the agent changed
    /// files: the draft shows it neither as the question nor as what it does. With no question
    /// there is no draft at all, whatever stage the agent set: a turn that only says where it
    /// stands asks him nothing (the "gtm516 waits on you: <goal>" card the owner did not want).
    #[tokio::test]
    async fn a_draft_never_shows_the_owners_prompt_back_to_him() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let words = "this is not the average, you idiot, follow the real rate";
        let store = waiting_stack(words, 100);
        let question = "Which rate table do I use?".to_string();
        let hands = (&agents, &connections, &store);
        assert!(
            draft_waiting(
                7,
                Some("gtm516".into()),
                Some(question.clone()),
                None,
                hands
            )
            .await
        );
        let body = live_cards(&store).await.remove(0).body;
        assert!(!body.contains("idiot"), "{body}");
        let card: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(card["asks"].as_str().unwrap(), question);

        for goal in [words, "Use the live rate; done when tests pass"] {
            let store = waiting_stack(goal, 100);
            for question in [None, Some("  ".to_string())] {
                let hands = (&agents, &connections, &store);
                assert!(!draft_waiting(7, Some("gtm516".into()), question, None, hands).await);
            }
            assert!(live_cards(&store).await.is_empty(), "no question, no card");
        }
    }

    /// Every draft a turn's question makes carries two to four options from its own words, on
    /// the real questions agents left the owner: the ways an either-or question names (W1575,
    /// W1500, W1409), the words it asked him to say (W1570, W1492, code ticks only the label
    /// kept), its recommendation or leaving it for an open one (W1548), else yes or no (W1584,
    /// W1574, W1567). Each card passes the format a card of qass's must.
    #[tokio::test]
    async fn a_draft_offers_options_from_its_questions_own_words() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let yes_no = ["Yes", "No"];
        let cases: &[(&str, Option<&str>, &[&str])] = &[
            (
                "Karar senin: 102 taslağı şimdi mi commit edeyim (cron'un rastgele seçmemesi için yayın bekleme listesine, PROMOTION_HOLD, ekleyerek), yoksa haftaya editör incelemesinden sonra mı?",
                None,
                &[
                    "102 taslağı şimdi mi commit edeyim (cron'un rastgele seçmemesi için yayın bekleme listesine, PROMOTION_HOLD, ekleyerek)",
                    "haftaya editör incelemesinden sonra",
                ],
            ),
            (
                "Önerim: kalanlardan önce 2.6'yı yapayım, çünkü production'daki gerçek yanlış seçimleri ancak o gösterir. Başlayayım mı, yoksa ENG-3269'u burada kapatalım mı?",
                None,
                &["Başlayayım", "ENG-3269'u burada kapatalım"],
            ),
            (
                "Neyi netleştirmek istersin? Schedule sorusunu mu, DM taslaklarını mı, yoksa bugünkü 3 cevabın durumunu mu?",
                None,
                &[
                    "Schedule sorusunu",
                    "DM taslaklarını",
                    "bugünkü 3 cevabın durumunu",
                ],
            ),
            (
                "Merge PR #513 now or deploy first?",
                None,
                &["Merge PR #513 now", "deploy first"],
            ),
            (
                "Prod'a almak için \"prod'a al\" demen yeterli. Sırası şöyle olur: önce prod DB'ye migration, sonra Hetzner box'tan deploy-aws.sh deploy, ardından prod'da gerçek kullanıcı testi.",
                None,
                &["prod'a al", "No"],
            ),
            (
                "Senin kararın: Soulseek'te olmayan şarkılar için 12 saniye bekleme kabul edilebilir mi? Daha hızlısını istersen bir yolu var: YouTube hemen çalmaya başlar, Soulseek arkada aramayı sürdürür, kayıpsız kayıt çıkarsa çalan dosya ona geçer. Bu küçük bir iş değil, ayrı bir PR olur. \"Yap\" dersen planını yazarım.",
                None,
                &["Yap", "No"],
            ),
            (
                "Devam için evet de, sonra açarım.",
                Some("Devam için `evet` de, sonra açarım."),
                &["evet", "No"],
            ),
            (
                "Library sayfası için 5 tasarım tarayıcında açık. Hangi numarayı istediğini yaz: benim önerim 1, karakter kalsın istersen 3.",
                None,
                &["Go with your recommendation", "Leave it for now"],
            ),
            (
                "Q1412 (qoop): İlk açılışta ne gösterilsin?",
                None,
                &["Go with your recommendation", "Leave it for now"],
            ),
            (
                "Senden beklenen tek karar şu: dosya paylaşan bir telefon, başkalarının Soulseek aramalarını yalnızca şarjdayken ve Wi-Fi'dayken mi alsın? \"Evet\" ya da \"hayır\" yazman yeterli.",
                None,
                &yes_no,
            ),
            (
                "Bekleyen bir önerim de duruyor: main'de yeni push gelince eski, bitmemiş main koşusunun iptali. İstersen xheron-53'e ilk iş olarak bunu yaptırayım.",
                None,
                &yes_no,
            ),
            ("Yayınlayayım mı?", None, &yes_no),
            (
                "Should I keep the old cache (no open PR or review) for now?",
                None,
                &yes_no,
            ),
            ("Should I merge it or not?", None, &yes_no),
            (
                "A mı (not: hızlı), yoksa B mi?",
                None,
                &["A mı (not: hızlı)", "B"],
            ),
            (
                "Merge now or wait? Logs: https://ci/run?id=4",
                None,
                &["Merge now", "wait"],
            ),
            (
                "Why did it fail? Because the cache was stale. Fixed it. Want me to ship it.",
                None,
                &yes_no,
            ),
        ];
        for &(question, label, want) in cases {
            let store = waiting_stack("ship the login fix", 100);
            agents.set_said(7, Some(&format!("Done.\n\n{question}")));
            let label = label.unwrap_or(question).to_string();
            let hands = (&agents, &connections, &store);
            assert!(draft_waiting(7, Some("link".into()), Some(label), None, hands).await);
            let card: AskCard =
                serde_json::from_str(&live_cards(&store).await.remove(0).body).unwrap();
            assert_eq!(card.problems(), Vec::<String>::new(), "{question}");
            let labels: Vec<_> = card.options.iter().map(|o| o.label.as_str()).collect();
            assert_eq!(labels, want, "{question}");
            assert!(
                card.options
                    .iter()
                    .all(|o| !o.words.is_empty() && !o.reason.is_empty())
            );
            assert_eq!(card.doing, "Done.");
        }
    }

    /// The turn's closing words make the card: the whole question, what it did just before,
    /// and what he asked in the goal the agent wrote; his own prompt never.
    #[tokio::test]
    async fn a_draft_carries_the_turns_own_words() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let store = waiting_stack("you idiot, fix the rate", 100);
        let long = format!("Shall I {}use the live rate?", "really ".repeat(30));
        agents.set_said(
            7,
            Some(&format!("Built the table and ran 208 tests.\n\n{long}")),
        );
        assert!(
            draft_waiting(
                7,
                Some("gtm516".into()),
                Some("Shall I ... rate?".into()),
                None,
                (&agents, &connections, &store)
            )
            .await
        );
        let body = live_cards(&store).await.remove(0).body;
        let card: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(card["asks"].as_str().unwrap(), long, "whole, past 200");
        assert_eq!(
            card["doing"].as_str().unwrap(),
            "Built the table and ran 208 tests."
        );
        assert!(card.get("asked").is_none_or(|a| a.is_null()), "{body}");
        assert!(!body.contains("idiot"), "{body}");

        let store = waiting_stack("you idiot, fix the rate", 100);
        store
            .run(|s| {
                let task = s.open_task_of(7)?.unwrap().id;
                s.set_task_goal(task, "Use the live rate; done when tests pass", 101)
                    .map(drop)
            })
            .await
            .unwrap();
        assert!(
            draft_waiting(
                7,
                Some("gtm516".into()),
                Some("Merge?".into()),
                None,
                (&agents, &connections, &store)
            )
            .await
        );
        let card: serde_json::Value =
            serde_json::from_str(&live_cards(&store).await.remove(0).body).unwrap();
        assert_eq!(
            card["asked"].as_str().unwrap(),
            "Use the live rate; done when tests pass"
        );
        // A token in its words never reaches the card.
        agents.set_said(
            7,
            Some("Set ghp_0123456789abcdef0123456789abcdef0123 in env.\n\nOK?"),
        );
        assert!(!agents.said(7).unwrap().0.unwrap().contains("ghp_0123"));
    }

    /// The owner puts a wait's draft away: the wait goes with it, so the agent does not stand in
    /// the Inbox again with nothing to answer (T1133, 2026-12-04). qass's card leaves it be.
    #[tokio::test]
    async fn putting_a_waits_card_away_puts_the_wait_away() {
        let agents = Arc::new(AgentRegistry::new().expect("registry"));
        let connections = Arc::new(ConnectionRegistry::default());
        let terminals = Arc::new(TerminalRegistry::default());
        let store = waiting_stack("fix the rate", 100);
        assert!(
            draft_waiting(
                7,
                None,
                Some("Merge it?".into()),
                None,
                (&agents, &connections, &store)
            )
            .await
        );
        let card = live_cards(&store).await.remove(0).card;
        assert!(!agents.is_put_away(7));
        let owner = || Caller {
            terminal: None,
            token: None,
            space: None,
        };
        let dismiss = |card: String| AskOp::Dismiss { card };
        let said = write(
            "1".into(),
            owner(),
            None,
            dismiss(card),
            &terminals,
            &agents,
            &connections,
            &store,
        )
        .await;
        assert!(
            matches!(said, ControlResponse::AskWritten { .. }),
            "{said:?}"
        );
        assert!(agents.is_put_away(7), "the wait went with its card");

        let (agents, store) = (
            Arc::new(AgentRegistry::new().expect("registry")),
            waiting_stack("fix the rate", 100),
        );
        store
            .run(|s| {
                s.add_ask("E1", Some("T7"), Some(7), None, r#"{"handle":"qass"}"#, 100)
                    .map(|_| ())
            })
            .await
            .unwrap();
        write(
            "2".into(),
            owner(),
            None,
            dismiss("E1".into()),
            &terminals,
            &agents,
            &connections,
            &store,
        )
        .await;
        assert!(
            !agents.is_put_away(7),
            "qass's card is about the agent, not its wait"
        );
    }

    /// A turn that ended with no question files nothing; the question it ended its turn with
    /// files one, and a tool or a prompt then closes it.
    #[tokio::test]
    async fn an_agent_that_works_again_has_no_waiting_draft() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let store = waiting_stack("fix the rate", 100);
        let hands = (&agents, &connections, &store);
        assert!(!draft_waiting(7, None, None, None, hands).await);
        assert!(draft_waiting(7, None, Some("Merge it?".into()), None, hands).await);
        working_again(7, now() + 5, &connections, &store).await;
        assert!(live_cards(&store).await.is_empty(), "it works again");
    }

    /// A plan that waited half an hour for qass: one draft card on the agent working on its item
    /// now, with no conversation (his answer goes to qass), its task waiting on him; told once
    /// for that version; and nothing at all on a Mac with no qass.
    #[tokio::test]
    async fn a_stale_plan_tells_the_owner_once_and_only_where_qass_lives() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let at = now() - qoop_store::plan::STALE_SECS - 60;
        let setup = |with_qass: bool| {
            let mut s = qoop_store::Store::in_memory().expect("store");
            let ws = s.create_workspace("work", 1).unwrap();
            if with_qass {
                s.create_workspace(QASS_SPACE, 2).unwrap();
            }
            s.create_terminal(7, ws, "/tmp", "/bin/sh", 1).unwrap();
            let (item, _) = s.add_item(ws, "ship it", "", None, at).unwrap();
            let task = s.begin_task(7, "ship it", None, at).unwrap().0;
            s.link_task(task, item, at).unwrap();
            s.set_planfile(item, "/p/plan.md", b"v1", 7, at).unwrap();
            (StoreHandle::new(s), task)
        };

        let (store, task) = setup(true);
        // The agent's last turn asked something else: the plan's card keeps its own line.
        agents.set_said(7, Some("Tests pass.\n\nShall I also bump the lockfile?"));
        stale_plans_once(&agents, &connections, &store).await;
        let (cards, stage) = store
            .run(move |s| Ok((s.live_asks()?, s.task(task)?.unwrap().stage)))
            .await
            .unwrap();
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert_eq!(cards[0].terminal, Some(7));
        assert_eq!(cards[0].session, None, "his answer goes to qass");
        assert!(
            cards[0].body.contains("plan waits for qass") && !cards[0].body.contains("lockfile"),
            "{}",
            cards[0].body
        );
        // qass approves it by the first 8 characters of its hash, its options are qass's two.
        let body: AskCard = serde_json::from_str(&cards[0].body).unwrap();
        assert_eq!(body.problems(), Vec::<String>::new());
        let labels: Vec<_> = body.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["Approve the plan", "Drop the plan"]);
        let hash = qoop_store::plan::plan_hash(b"v1");
        assert!(
            body.asks.ends_with(&format!("(hash {})", &hash[..8])),
            "{}",
            body.asks
        );
        assert_eq!(stage, "waiting-human");
        // Answered and gone, the worker back at work: only the mark keeps a second card away.
        let card = cards[0].card.clone();
        store
            .run(move |s| {
                s.close_ask(&card, "answered", now())?;
                s.set_task_stage(task, "implementing", now()).map(drop)
            })
            .await
            .unwrap();
        stale_plans_once(&agents, &connections, &store).await;
        let live = store.run(|s| s.live_asks()).await.unwrap();
        assert!(live.is_empty(), "told again: {live:?}");

        let (store, task) = setup(false);
        stale_plans_once(&agents, &connections, &store).await;
        let (cards, stage) = store
            .run(move |s| Ok((s.live_asks()?, s.task(task)?.unwrap().stage)))
            .await
            .unwrap();
        assert!(cards.is_empty(), "no qass, no card: {cards:?}");
        assert_ne!(stage, "waiting-human", "no qass, no stage moved");
    }

    /// A card read with the board item it is about: its key, its plan state and its phase, so
    /// a screen reads a plan card without the board.
    #[tokio::test]
    async fn a_card_is_read_with_its_items_plan_and_phase() {
        let agents = AgentRegistry::new().expect("registry");
        let connections = Arc::new(ConnectionRegistry::default());
        let at = now() - qoop_store::plan::STALE_SECS - 60;
        let mut s = qoop_store::Store::in_memory().expect("store");
        let ws = s.create_workspace("work", 1).unwrap();
        s.create_workspace(QASS_SPACE, 2).unwrap();
        s.create_terminal(7, ws, "/tmp", "/bin/sh", 1).unwrap();
        let (item, key) = s.add_item(ws, "ship it", "", None, at).unwrap();
        let task = s.begin_task(7, "ship it", None, at).unwrap().0;
        s.link_task(task, item, at).unwrap();
        let steps: Vec<String> = ["## Plan", "write it", "## Build", "code it"]
            .iter()
            .map(|t| t.to_string())
            .collect();
        s.set_steps(item, &steps, at).unwrap();
        s.check_step(item, 2, true, at).unwrap();
        s.set_planfile(item, "/p/plan.md", b"v1", 7, at).unwrap();
        let store = StoreHandle::new(s);
        stale_plans_once(&agents, &connections, &store).await;
        let terminals = Arc::new(TerminalRegistry::default());
        let ControlResponse::Asks { live, .. } = read("r".into(), false, &terminals, &store).await
        else {
            panic!("no asks read");
        };
        assert_eq!(live.len(), 1, "{live:?}");
        assert_eq!(
            live[0].item,
            Some(crate::control::AskItem {
                id: item,
                key,
                // Its card is open now: written, no longer stale.
                plan: "written".into(),
                phase: Some(crate::control::PhaseInfo {
                    n: 2,
                    of: 2,
                    name: "Build".into(),
                }),
            })
        );
        // It names its tab's space, and still does once the tab closed: no live row stands
        // for it then, and a screen would name the Mac that holds the card instead.
        assert_eq!(live[0].space.as_deref(), Some("work"));
        store.run(|s| s.close_terminal(7, now())).await.unwrap();
        let ControlResponse::Asks { live, ended, .. } =
            read("r".into(), false, &terminals, &store).await
        else {
            panic!("no asks read");
        };
        let card = live.iter().chain(&ended).next().expect("the card is read");
        assert_eq!(card.space.as_deref(), Some("work"), "{card:?}");
    }

    /// An ended card goes by its task only, since a terminal number is given again to a new
    /// tab; a live one goes by its terminal too. A remote card is never matched to an item here.
    #[tokio::test]
    async fn an_ended_card_by_its_terminal_and_a_remote_card_carry_no_item() {
        let at = now();
        let mut s = qoop_store::Store::in_memory().expect("store");
        let ws = s.create_workspace("work", 1).unwrap();
        s.create_workspace(QASS_SPACE, 2).unwrap();
        s.create_terminal(7, ws, "/tmp", "/bin/sh", 1).unwrap();
        let (item, key) = s.add_item(ws, "ship it", "", None, at).unwrap();
        let body = |h: &str| {
            format!(
                r#"{{"handle":"{h}","urgency":"later","doing":"d","why":"w","asks":"a","options":[{{"key":"a","label":"A","reason":"r","words":"go"}}]}}"#
            )
        };
        // Filed in terminal 7 before any task there: no task, the terminal only.
        s.add_ask("E1", None, Some(7), None, &body("old"), at)
            .unwrap();
        s.add_ask("E2", None, Some(7), None, &body("live"), at)
            .unwrap();
        s.close_ask("E1", "done", at).unwrap();
        // Terminal 7 now holds an agent linked to the item.
        let task = s.begin_task(7, "ship it", None, at).unwrap().0;
        s.link_task(task, item, at).unwrap();
        // A remote card whose task row is this one's: still no item here.
        s.add_ask("E3", Some("a/T2"), Some(7), None, &body("far"), at)
            .unwrap();
        let store = StoreHandle::new(s);
        let terminals = Arc::new(TerminalRegistry::default());
        let ControlResponse::Asks { live, ended, .. } =
            read("r".into(), true, &terminals, &store).await
        else {
            panic!("no asks read");
        };
        let of = |cards: &[AskInfo], card: &str| {
            cards
                .iter()
                .find(|c| c.card == card)
                .unwrap_or_else(|| panic!("{card}: {cards:?}"))
                .item
                .clone()
        };
        assert_eq!(of(&live, "E2").map(|i| i.key), Some(key));
        assert_eq!(of(&ended, "E1"), None);
        assert_eq!(of(&live, "E3"), None);
    }
}
