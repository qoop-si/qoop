//! The daemon's side of scheduled agents: the writes and the loop that fires them.
//!
//! The rows are in `qoop.db` (`qoop-store`'s `schedule.rs`) and the timing is in `schedule.rs`
//! beside this file. What is here is what needs the daemon:
//!
//! - the writes (`qoop schedule`, the app), refused from a worker's terminal as a card is, since
//!   a worker that follows a prompt to schedule something would otherwise start agents in the
//!   owner's name on its own;
//! - the loop, which looks at every row, claims the slots that are due (one compare and set in
//!   the store, so a slot is fired once whatever restarts or handovers happen around it) and
//!   starts `qoop schedule fire` for each, a child of its own that opens the terminal and
//!   reports back over the socket;
//! - the two numbers the rest of the daemon reads: whether a schedule is active, which keeps the
//!   daemon from leaving, and how many runs are starting, which keeps it from moving onto a new
//!   binary in the middle of one.
//!
//! The loop costs nothing while no schedule is active: it parks on the schedules broadcast.
//! While one is, it sleeps until the nearest slot, and never longer than a minute, because the
//! tokio clock does not count the time a Mac spends asleep: a wake or a clock change is seen
//! within a minute whatever the sleep was meant to be.
//!
//! Each look also ends the runs whose agent's turn ended (`done`, or `failed` when the agent
//! reads failed, with its newest message as the summary) or whose tab closed (`gone`). While a
//! run is going the loop looks at least once a minute, and at once when that tab's row says a
//! turn ended or the tab is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use qoop_store::schedule::Fired;
use qoop_store::{ScheduleRow, ScheduleRunRow, Trigger};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

use crate::agents::AgentRegistry;
use crate::asks::{Caller, QASS_SPACE, failed};
use crate::control::{
    ControlResponse, RUN_SUMMARY_MOST, RUNS_MOST, SCHEDULE_PROMPT_MAX, SCHEDULES_MOST, SEEN_MOST,
    ScheduleInfo, ScheduleOp, ScheduleRun, TaskRef,
};
use crate::daemon::{Bookkeeping, ConnectionRegistry, PROBE_DEADLINE, TerminalRegistry};
use crate::schedule::{
    CANCELLED, Cron, Decision, WATCH_EVERY_LEAST, WATCH_EVERY_MOST, Zone, decide, next_at,
    parse_quiet, system_zone, when_words,
};
use crate::store::{HandleError, now};

/// The longest the loop sleeps without looking, so a wake from sleep or a clock set to another
/// time is seen within this.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// How long a due slot waits for a restart's gate to come down, or a store that did not answer
/// to answer, before the loop looks again.
const RETRY: Duration = Duration::from_secs(2);

/// How long a run has to open its terminal and report: the shell it types into gets ten
/// seconds to draw (`open_terminal`), and the rest is the daemon being slow.
const RUN_PATIENCE: Duration = Duration::from_secs(60);

/// The longest agent name a schedule may carry.
const AGENT_MOST: usize = 40;

/// The longest space name.
const SPACE_MOST: usize = 60;

/// The longest command a watch runs.
const WATCH_MOST: usize = 2000;

/// What the rest of the daemon reads of the schedules.
#[derive(Default)]
pub struct Schedules {
    /// How many schedules are active: not paused and not done. The daemon does not leave
    /// while one is, since nothing else would start the agent at its time.
    active: AtomicUsize,
    /// How many runs have been claimed or asked for and have not ended: a move onto a new
    /// binary waits for them, since its child would find the daemon gone half way.
    in_flight: AtomicUsize,
    /// Fired when `in_flight` changes, for the keep-awake task, which also hears every agent
    /// row on its own.
    pub(crate) moved: tokio::sync::Notify,
    /// How many runs are open: started, not ended. Read to keep the Mac awake for a run whose
    /// agent is not working this moment (blocked on a prompt, or not seen yet).
    going: AtomicUsize,
    /// The schedules whose child is running now (see [`Starting::hold`]): one at a time each,
    /// so a timed check and a Run now never read the same baseline and send the same lines.
    held: std::sync::Mutex<BTreeSet<i64>>,
}

impl Schedules {
    /// Whether a schedule is waiting for its time, or a run is starting.
    pub fn busy(&self) -> bool {
        self.active.load(Ordering::SeqCst) > 0 || self.in_flight() > 0
    }

    /// How many runs are open.
    pub fn going(&self) -> usize {
        self.going.load(Ordering::SeqCst)
    }

    /// Say how many runs are open after a look.
    pub(crate) fn set_going(&self, open: usize) {
        if self.going.swap(open, Ordering::SeqCst) != open {
            self.moved.notify_one();
        }
    }

    /// How many runs are starting.
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }
}

/// One run starting, counted for as long as it is held.
///
/// Taken before the check that no restart is arming, so that either the loop sees the gate and
/// lets go, or the restart sees the run and waits: neither can look past the other.
pub(crate) struct Starting(Arc<Schedules>, Option<i64>);

impl Starting {
    pub(crate) fn new(schedules: &Arc<Schedules>) -> Self {
        schedules.in_flight.fetch_add(1, Ordering::SeqCst);
        schedules.moved.notify_one();
        Self(schedules.clone(), None)
    }

    /// Hold `schedule` for this run until it is dropped: false, holding nothing, when another
    /// run of it holds it now.
    pub(crate) fn hold(&mut self, schedule: i64) -> bool {
        let taken = self.0.held.lock().unwrap().insert(schedule);
        if taken {
            self.1 = Some(schedule);
        }
        taken
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(schedule) = self.1 {
            self.0.held.lock().unwrap().remove(&schedule);
        }
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.0.moved.notify_one();
    }
}

/// A store refusal as a sentence: a schedule refusal already is one.
fn why(error: HandleError) -> String {
    match error {
        HandleError::Timeout => "qoop did not confirm in time; check qoop schedule ls".to_string(),
        HandleError::Store(e) => e.to_string(),
    }
}

/// Whether a run may be claimed or started now: not while the daemon is going, and not while a
/// move onto a new binary is ending things.
fn closed(books: &Bookkeeping) -> bool {
    books.stopping.load(Ordering::SeqCst) || books.restart.gated()
}

/// Tell what the daemon's leaving waits on that the count changed.
fn set_active(books: &Bookkeeping, connections: &ConnectionRegistry, active: usize) {
    if books.schedules.active.swap(active, Ordering::SeqCst) != active {
        connections.wake_leaving();
    }
}

/// Count the active schedules again, after a write: so an add during the countdown to leaving
/// keeps the daemon, and the last remove lets it go, without waiting for the loop's next look.
async fn recount(books: &Bookkeeping, connections: &ConnectionRegistry) {
    let zone = system_zone();
    let at = now();
    if let Ok(rows) = books.store.run(|s| s.schedules()).await {
        let active = rows
            .iter()
            .filter(|row| decide(row, at, zone) != Decision::Idle)
            .count();
        set_active(books, connections, active);
    }
}

fn info(row: ScheduleRow, at: i64, zone: Zone) -> ScheduleInfo {
    ScheduleInfo {
        next_at: next_at(&row, at, zone),
        when: when_words(&row, zone),
        id: row.id,
        name: row.name,
        cron: row.cron,
        at: row.at,
        watch: row.watch,
        agent: row.agent,
        cwd: row.cwd,
        space: row.space,
        prompt: row.prompt,
        paused: row.paused,
        created_at: row.created_at,
        last_slot: row.last_slot,
        last_at: row.last_at,
        last_result: row.last_result,
        last_terminal: row.last_terminal,
        done_at: row.done_at,
        // Only while it is still ahead of what was claimed: a covered one says nothing.
        skip_until: row
            .skip_until
            .filter(|skip| row.last_slot.is_none_or(|last| *skip > last)),
        to: row.trigger.target,
        every: row.trigger.every,
        quiet: row.trigger.quiet,
    }
}

pub(crate) async fn read(id: String, books: &Bookkeeping) -> ControlResponse {
    match books.store.run(|s| s.schedules()).await {
        Ok(rows) => {
            let (at, zone) = (now(), system_zone());
            ControlResponse::Schedules {
                id,
                schedules: rows.into_iter().map(|row| info(row, at, zone)).collect(),
            }
        }
        Err(e) => failed(id, why(e)),
    }
}

fn run_info(run: ScheduleRunRow) -> ScheduleRun {
    ScheduleRun {
        id: run.id,
        schedule: run.schedule,
        slot: run.slot,
        started_at: run.started_at,
        terminal: run.terminal,
        task: run.task,
        result: run.result,
        ended_at: run.ended_at,
        outcome: run.outcome,
        summary: run.summary,
    }
}

/// The runs of `schedule`, newest first (`ScheduleRuns`).
pub(crate) async fn runs(
    id: String,
    schedule: i64,
    before: Option<i64>,
    limit: u32,
    books: &Bookkeeping,
) -> ControlResponse {
    let limit = limit.min(RUNS_MOST);
    match books
        .store
        .run(move |s| s.schedule_runs(schedule, before, limit))
        .await
    {
        Ok(rows) => ControlResponse::ScheduleRuns {
            id,
            runs: rows.into_iter().map(run_info).collect(),
        },
        Err(e) => failed(id, why(e)),
    }
}

/// Whether the caller may write schedules: a client that speaks for no terminal (the app, the
/// CLI outside qoop, the run reporting), or a terminal of qass's own space with its token. A
/// worker's terminal is refused, as is a half of a pair. Like `shows.rs` says of its token,
/// this stops accidents and not a local program that drops its environment: that program can
/// already type into any terminal over this socket.
fn allowed(agents: &AgentRegistry, caller: &Caller) -> Result<(), String> {
    match (caller.terminal, caller.token.as_deref()) {
        (None, None) => Ok(()),
        (Some(terminal), Some(token)) => {
            if !crate::tasks::admitted(agents, terminal, token) {
                return Err(format!(
                    "the schedule request for terminal {terminal} was refused"
                ));
            }
            if caller.space.as_deref() == Some(QASS_SPACE) {
                Ok(())
            } else {
                Err(
                    "schedules are set by the owner or from qass's own space, not from a \
                     worker's terminal"
                        .into(),
                )
            }
        }
        _ => Err("a schedule request names its terminal and its token together".into()),
    }
}

/// A word an agent or a name may be made of.
fn plain(word: &str, most: usize) -> bool {
    !word.is_empty()
        && word.chars().count() <= most
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// A schedule to add, checked: the row, or what is wrong with it. The cron or the moment is
/// the timing's own check, and the folder is looked at as a probe somebody waits on, since it
/// is a path they typed: stuck probes on another path must not refuse it.
#[allow(clippy::too_many_arguments)]
async fn made(
    name: String,
    cron: Option<String>,
    at: Option<i64>,
    watch: Option<String>,
    agent: Option<String>,
    cwd: String,
    space: Option<String>,
    prompt: String,
    trigger: Trigger,
    created_at: i64,
) -> Result<ScheduleRow, String> {
    let trigger = checked_trigger(trigger, watch.is_some())?;
    match (&cron, at, &watch) {
        (Some(text), None, None) => {
            Cron::parse(text).map_err(|e| format!("{text:?}: {e}"))?;
        }
        // A client's clock is a little behind this one's: a few seconds are forgiven.
        (None, Some(at), None) if at + 30 < created_at => {
            return Err("that moment has already passed".into());
        }
        (None, Some(_), None) => {}
        // Run by `sh -c` in the folder, as the owner: the same text they could type there.
        (None, None, Some(command)) => {
            if command.trim().is_empty()
                || command.len() > WATCH_MOST
                || command.chars().any(char::is_control)
            {
                return Err(format!(
                    "a watch is a command of one to {WATCH_MOST} bytes on one line"
                ));
            }
            // Its new lines go under the prompt: under a `!` (a shell line in Claude Code) or a
            // `/` command they would be that command's text, written by whoever reached the
            // source.
            if prompt.trim_start().starts_with(['!', '/']) {
                return Err(
                    "a watch's prompt cannot start with `!` or `/`: its new lines would be part \
                     of that command"
                        .into(),
                );
            }
        }
        _ => {
            return Err(
                "give the timing as a cron line, one moment or a command to watch, one of them"
                    .into(),
            );
        }
    }
    // The default agent is the one the person set for qass; a client that does not say is
    // started as `claude`, which the CLI replaces with that setting before it sends.
    let agent = agent.unwrap_or_else(|| "claude".into());
    if !plain(&agent, AGENT_MOST) {
        return Err(format!("{agent:?} is not an agent name"));
    }
    let space = space
        .map(|s| qoop_store::task::one_line(&s))
        .filter(|s| !s.is_empty());
    if space
        .as_ref()
        .is_some_and(|s| s.chars().count() > SPACE_MOST)
    {
        return Err(format!("a space name is at most {SPACE_MOST} characters"));
    }
    // The prompt is typed into a shell's line editor, where a tab completes, ctrl-c or ctrl-u
    // throw the line away and escape changes mode: only a newline, which ends nothing inside
    // the quotes, passes.
    if prompt.trim().is_empty()
        || prompt.len() > SCHEDULE_PROMPT_MAX
        || prompt.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(format!(
            "the prompt is one to {SCHEDULE_PROMPT_MAX} bytes of text, with no tabs or control keys"
        ));
    }
    // A phone or a person types `~/repo`; it is this Mac's home, here, for every client.
    let cwd = match (cwd.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.to_string_lossy())
        }
        _ => cwd,
    };
    if !cwd.starts_with('/') {
        return Err(format!("{cwd} is not an absolute folder"));
    }
    let key = cwd.clone();
    let probe = cwd.clone();
    match crate::blocking::probe_asked(&key, PROBE_DEADLINE, move || {
        std::path::Path::new(&probe).is_dir()
    })
    .await
    {
        Ok(true) => {}
        Ok(false) => return Err(format!("no folder {cwd}")),
        Err(_) => return Err(format!("{cwd} did not answer in time")),
    }
    Ok(ScheduleRow {
        id: 0,
        name,
        cron,
        at,
        agent,
        cwd,
        space,
        prompt,
        watch,
        paused: false,
        created_at,
        last_slot: None,
        last_at: None,
        last_result: None,
        last_terminal: None,
        skip_until: None,
        done_at: None,
        deferred: None,
        trigger,
    })
}

/// The longest tab name a schedule sends its runs to.
const TARGET_MOST: usize = 60;

/// A trigger to keep, checked: an empty target or quiet is none, an interval or quiet hours
/// only on a watch.
fn checked_trigger(trigger: Trigger, watch: bool) -> Result<Trigger, String> {
    let target = trigger
        .target
        .map(|t| qoop_store::task::one_line(&t))
        .filter(|t| !t.is_empty());
    if let Some(target) = &target {
        if target.chars().count() > TARGET_MOST {
            return Err(format!("a tab name is at most {TARGET_MOST} characters"));
        }
        // What the tab bar shows for a tab nobody named is its agent's program: a target by
        // such a name would read as a tab that is never matched.
        if qoop_domain::program::agent_names().contains(&target.as_str())
            || target.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(format!(
                "{target:?} is what the tab bar shows for a tab nobody named; send it to a tab \
                 you name (`qoop rename`), or one the first run starts by that name"
            ));
        }
    }
    let quiet = trigger.quiet.filter(|q| !q.trim().is_empty());
    if (trigger.every.is_some() || quiet.is_some()) && !watch {
        return Err("an interval and quiet hours are for a watch (--watch)".into());
    }
    if let Some(every) = trigger.every
        && !(WATCH_EVERY_LEAST..=WATCH_EVERY_MOST).contains(&every)
    {
        return Err("a watch is checked every 1 minute to 24 hours".into());
    }
    let quiet = match quiet {
        Some(q) => {
            let q = q.trim().to_string();
            parse_quiet(&q)?;
            Some(q)
        }
        None => None,
    };
    Ok(Trigger {
        target,
        every: trigger.every,
        quiet,
    })
}

/// What a skip of a slot that is not the next run any more is refused with: a code, which the
/// phone reads to look again, as it reads [`STILL_RUNNING`].
const NOT_NEXT: &str = "stale_slot";

/// Whether `slot` is a run of `row` that may be cancelled: its next one, with nothing due
/// before it. A watch's next time is a check, not a run.
fn skippable(row: &ScheduleRow, slot: i64) -> Result<(), &'static str> {
    if row.watch.is_some() {
        return Err("a watch has no planned run to cancel");
    }
    if row.paused {
        return Err("nothing is planned while it is off");
    }
    if decide(row, now(), system_zone()) != Decision::Wait(slot) {
        return Err(NOT_NEXT);
    }
    Ok(())
}

/// What a report may say: how the run went, never `claimed`, which is the daemon's word.
/// `checked` is a watch's check that found nothing new.
fn reportable(result: &str) -> bool {
    matches!(result, "started" | "checked")
        || result.starts_with("failed: ")
        || result.starts_with("skipped: ")
}

pub(crate) async fn write(
    id: String,
    caller: Caller,
    action: Box<ScheduleOp>,
    agents: &Arc<AgentRegistry>,
    connections: &Arc<ConnectionRegistry>,
    books: &Bookkeeping,
) -> ControlResponse {
    if let Err(reason) = allowed(agents, &caller) {
        return failed(id, reason);
    }
    let (store, action) = (&books.store, *action);
    let schedule = match action {
        ScheduleOp::Add {
            name,
            cron,
            at,
            watch,
            agent,
            cwd,
            space,
            prompt,
            to,
            every,
            quiet,
        } => {
            let trigger = Trigger {
                target: to,
                every,
                quiet,
            };
            let row = match made(
                name,
                cron,
                at,
                watch,
                agent,
                cwd,
                space,
                prompt,
                trigger,
                now(),
            )
            .await
            {
                Ok(row) => row,
                Err(reason) => return failed(id, reason),
            };
            let added = store
                .run(move |s| {
                    if s.schedules()?.len() >= SCHEDULES_MOST {
                        return Ok(None);
                    }
                    s.add_schedule(&row).map(Some)
                })
                .await;
            match added {
                Ok(Some(schedule)) => schedule,
                Ok(None) => {
                    return failed(id, format!("there are {SCHEDULES_MOST} schedules already"));
                }
                Err(e) => return failed(id, why(e)),
            }
        }
        ScheduleOp::Change {
            schedule,
            name,
            cron,
            at,
            watch,
            agent,
            cwd,
            space,
            prompt,
            to,
            every,
            quiet,
        } => {
            let row = match store.run(move |s| s.schedule(schedule)).await {
                Ok(Some(row)) => row,
                Ok(None) => return failed(id, format!("no schedule {schedule}")),
                Err(e) => return failed(id, why(e)),
            };
            // A timing given is the whole timing; none keeps the one it has, and an unchanged
            // moment is checked against when it was made, since it may have passed by now.
            let timing = cron.is_some() || at.is_some() || watch.is_some();
            if timing && row.done_at.is_some() {
                return failed(id, "it is complete, and a complete schedule stays off");
            }
            let (cron, at, watch, checked) = if timing {
                (cron, at, watch, now())
            } else {
                (row.cron, row.at, row.watch, row.created_at)
            };
            let watch_now = watch.is_some();
            let changed = match made(
                name.unwrap_or(row.name),
                cron,
                at,
                watch,
                Some(agent.unwrap_or(row.agent)),
                cwd.unwrap_or(row.cwd),
                space.or(row.space),
                prompt.unwrap_or(row.prompt),
                // What is given replaces, an empty one clears; an interval left on a schedule
                // that is no longer a watch goes with the watch.
                Trigger {
                    target: to.or(row.trigger.target),
                    every: every.or(row.trigger.every.filter(|_| watch_now)),
                    quiet: quiet.or(row.trigger.quiet.filter(|_| watch_now)),
                },
                checked,
            )
            .await
            {
                Ok(changed) => ScheduleRow {
                    id: schedule,
                    ..changed
                },
                Err(reason) => return failed(id, reason),
            };
            let moved = timing.then(now);
            match store.run(move |s| s.change_schedule(&changed, moved)).await {
                Ok(true) => schedule,
                Ok(false) => return failed(id, format!("no schedule {schedule}")),
                Err(e) => return failed(id, why(e)),
            }
        }
        ScheduleOp::Pause { schedule }
        | ScheduleOp::Resume { schedule }
        | ScheduleOp::Remove { schedule }
        | ScheduleOp::Run { schedule }
        | ScheduleOp::Report { schedule, .. }
        | ScheduleOp::Skip { schedule, .. }
        | ScheduleOp::Complete { schedule } => {
            let row = match store.run(move |s| s.schedule(schedule)).await {
                Ok(Some(row)) => row,
                Ok(None) => return failed(id, format!("no schedule {schedule}")),
                Err(e) => return failed(id, why(e)),
            };
            let applied = match action {
                ScheduleOp::Pause { .. } => store.run(move |s| s.pause_schedule(schedule)).await,
                ScheduleOp::Resume { .. } if row.done_at.is_some() => {
                    return failed(id, "it is complete, and a complete schedule stays off");
                }
                ScheduleOp::Complete { .. } => {
                    let at = now();
                    store.run(move |s| s.complete_schedule(schedule, at)).await
                }
                ScheduleOp::Skip { slot, .. } => {
                    if let Err(reason) = skippable(&row, slot) {
                        return failed(id, reason);
                    }
                    let (expected, once, at) = (row.last_slot, row.at.is_some(), now());
                    let said = format!("skipped: {CANCELLED}");
                    match store
                        .run(move |s| {
                            // A one-off's only run cancelled: it is done now.
                            if once {
                                s.skip_once(schedule, expected, slot, at, &said)
                            } else {
                                s.skip_schedule(schedule, expected, slot)
                            }
                        })
                        .await
                    {
                        Ok(false) => return failed(id, NOT_NEXT),
                        skipped => skipped,
                    }
                }
                ScheduleOp::Resume { .. } => {
                    let at = now();
                    store.run(move |s| s.resume_schedule(schedule, at)).await
                }
                ScheduleOp::Remove { .. } => store.run(move |s| s.remove_schedule(schedule)).await,
                ScheduleOp::Run { .. } => {
                    let mut starting = Starting::new(&books.schedules);
                    if closed(books) {
                        return failed(id, "qoop is restarting; run it again in a moment");
                    }
                    // Its check or run is going this moment: the same lines would go twice.
                    if !starting.hold(schedule) {
                        return failed(id, STILL_RUNNING);
                    }
                    // One run at a time from Run now: while any run of the schedule is open,
                    // a second would start the same prompt in the same folder beside it. The
                    // tabs of the open runs are checked first: one that closed no longer
                    // holds it back. Check and new row are one transaction in the store.
                    let tabs = match store.run(move |s| s.open_run_tabs(schedule)).await {
                        Ok(tabs) => tabs,
                        Err(e) => return failed(id, why(e)),
                    };
                    let closed = closed_tabs(agents, tabs);
                    // Its own run: the slot the row holds is the key the run reports under,
                    // and nothing is claimed or moved. Its row is its own.
                    let slot = row.last_slot.unwrap_or(0);
                    let at = now();
                    let asked = store
                        .run(move |s| s.run_now(schedule, slot, at, &closed))
                        .await;
                    // A slot put off is covered by this run, which moves the slot: the run
                    // reports under the one the row holds now.
                    let (run, slot) = match asked {
                        Ok(qoop_store::schedule::RunNow::Started(run, slot)) => (run, slot),
                        Ok(qoop_store::schedule::RunNow::Open) => return failed(id, STILL_RUNNING),
                        Ok(qoop_store::schedule::RunNow::NoSchedule) => {
                            return failed(id, format!("no schedule {schedule}"));
                        }
                        Err(e) => return failed(id, why(e)),
                    };
                    spawn_run(books, connections, row, slot, Some(run), starting, true);
                    Ok(true)
                }
                ScheduleOp::Report {
                    slot,
                    result,
                    terminal,
                    seen,
                    run,
                    prompted_at,
                    ..
                } => {
                    let result = qoop_store::task::one_line(&result);
                    if !reportable(&result) || result.chars().count() > 300 {
                        return failed(id, "a run reports started, skipped: why or failed: why");
                    }
                    if seen.as_ref().is_some_and(|s| s.len() > SEEN_MOST) {
                        return failed(
                            id,
                            format!("a watch's lines are at most {SEEN_MOST} bytes"),
                        );
                    }
                    let started = result == "started";
                    let applied = store
                        .run(move |s| {
                            s.report_schedule(
                                schedule,
                                slot,
                                &result,
                                terminal,
                                seen.as_deref(),
                                run,
                                prompted_at,
                            )
                        })
                        .await;
                    // A run that opened an agent, once: a watch's check that found nothing new
                    // reports something else, and a late report for an old slot is not applied.
                    if started && matches!(applied, Ok(true)) {
                        crate::telemetry::count(crate::telemetry::Event::ScheduleRan);
                    }
                    applied
                }
                ScheduleOp::Add { .. } | ScheduleOp::Change { .. } => {
                    unreachable!("an add and a change are handled above")
                }
            };
            if let Err(e) = applied {
                return failed(id, why(e));
            }
            schedule
        }
    };
    recount(books, connections).await;
    connections.schedules_changed();
    ControlResponse::ScheduleWritten { id, schedule }
}

/// Count the schedules, fail what a dead daemon left claimed, look once so a client that
/// connects knows the catch-up was decided, and keep looking on a task of its own.
///
/// The first look runs here, before the accept loop: a slot missed while qoop was down is
/// claimed, or skipped, before any client can connect and ask what became of it.
pub(crate) async fn start(
    books: Bookkeeping,
    connections: Arc<ConnectionRegistry>,
    terminals: Arc<TerminalRegistry>,
    agents: Arc<AgentRegistry>,
) {
    // Before anything looks: what was claimed before this daemon started is a run whose child
    // never reported.
    match books.store.run(|s| s.fail_stale_claims()).await {
        Ok(0) => {}
        Ok(lost) => crate::say!("qoopd: {lost} scheduled runs were lost at the restart"),
        Err(e) => crate::say!("qoopd: schedules: {}", why(e)),
    }
    // Subscribed before the look, so a write that lands during it is not missed.
    let mut news = connections.subscribe_schedules();
    let mut rows = agents.subscribe();
    // The runs that look finished: carried from look to look.
    let mut finished = BTreeMap::new();
    let (mut wait, mut going) =
        look(&books, &connections, &terminals, &agents, &mut finished).await;
    books.schedules.set_going(going.len());
    tokio::spawn(async move {
        loop {
            // One timer for this wait, not one started again: the rows of a working agent change
            // many times a second and would put the look off for ever. It counts the time the
            // Mac sleeps, so a slot that came due in the night is looked at the moment it wakes.
            let timer = until(wait);
            tokio::pin!(timer);
            loop {
                tokio::select! {
                    () = &mut timer => break,
                    heard = news.recv() => {
                        if matches!(heard, Err(RecvError::Closed)) {
                            return;
                        }
                        break;
                    }
                    changed = rows.recv() => match changed {
                        // A run's tab whose turn ended, that failed or that closed: its run
                        // ends now.
                        Ok(tab) if going.contains(&tab) && (agents.stop_of(tab).is_some()
                            || reads_failed(&agents, tab)
                            || terminals.workspace_of(tab).is_none()) => break,
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => return,
                    },
                }
            }
            // Whatever piled up before this look is read by it, so it is one look. Drained here
            // and not after it: a write that lands during the look (a run reported just after
            // it read the open runs) is not in what it read and stays queued for the next look.
            while matches!(news.try_recv(), Ok(()) | Err(TryRecvError::Lagged(_))) {}
            (wait, going) = look(&books, &connections, &terminals, &agents, &mut finished).await;
            books.schedules.set_going(going.len());
        }
    });
}

/// Wait for `wait`, asleep or not, or for ever when there is none.
async fn until(wait: Option<Duration>) {
    match wait {
        Some(wait) => crate::wakeup::sleep(wait).await,
        None => std::future::pending().await,
    }
}

/// One look at every schedule: claim what is due and start its run, and end the runs that
/// ended. Answers how long to sleep before the next look, or none to park until a write, and
/// the tabs of the runs still going. `finished` is carried from look to look ([`end_runs`]).
async fn look(
    books: &Bookkeeping,
    connections: &Arc<ConnectionRegistry>,
    terminals: &TerminalRegistry,
    agents: &Arc<AgentRegistry>,
    finished: &mut BTreeMap<u32, Finished>,
) -> (Option<Duration>, BTreeSet<u32>) {
    let going = end_runs(books, connections, terminals, agents, finished).await;
    let wait = claim_due(books, connections, agents, crate::awake::cannot_hold()).await;
    // A run going is looked at again within a minute, whatever the schedules wait for, and one
    // that looks finished once it has stayed so long enough.
    if going.is_empty() || books.stopping.load(Ordering::SeqCst) {
        return (wait, going);
    }
    let most = if finished.is_empty() {
        LOOK_EVERY
    } else {
        settle()
    };
    (Some(wait.map_or(most, |w| w.min(most))), going)
}

/// How long a run must look finished (its turn ended, nothing in the background) before it is
/// `done`: a sub-agent or shell that ends wakes its agent into a new turn a moment later, and
/// a run ended in between would keep a message from the middle as its report. A test sets its
/// own in [`SETTLE_ENV`].
const SETTLE: Duration = Duration::from_secs(15);

/// The environment variable a test shortens [`SETTLE`] with, in seconds.
const SETTLE_ENV: &str = "QOOP_RUN_SETTLE_SECS";

/// [`SETTLE`], or what [`SETTLE_ENV`] says.
fn settle() -> Duration {
    static WAIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *WAIT.get_or_init(|| {
        crate::legacy::var(SETTLE_ENV)
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .map_or(SETTLE, Duration::from_secs)
    })
}

/// How long after its turn ended a run whose background work never ends is `done` anyway, so
/// a server it left running does not hold back every later slot. Its tab stays open.
const BACKGROUND_MOST: i64 = 2 * 3600;

/// A run's tab that looks finished: its turn ended (`stop`, as [`AgentRegistry::stop_of`] says
/// it) and nothing runs in the background, since `since`; `said` is its newest message then,
/// the report of a run whose agent quits before it settles, when it can no longer be read.
#[derive(Clone, Debug, PartialEq)]
struct Finished {
    stop: String,
    since: i64,
    said: Option<String>,
}

/// How long `tab` has looked finished on the turn end `stop`, kept in `finished`: a new turn end
/// starts the count again (and its message is read again).
fn finished_for(finished: &mut BTreeMap<u32, Finished>, tab: u32, stop: String, now: i64) -> i64 {
    let seen = finished.entry(tab).or_insert_with(|| Finished {
        stop: stop.clone(),
        since: now,
        said: None,
    });
    if seen.stop != stop {
        *seen = Finished {
            stop,
            since: now,
            said: None,
        };
    }
    now - seen.since
}

/// When the turn of the agent in `tab` last ended, in unix seconds, while no work came after.
fn turn_end(agents: &AgentRegistry, tab: u32) -> Option<i64> {
    agents.stop_of(tab)?.split_once('.')?.0.parse().ok()
}

/// Whether the agent in `tab` reads failed now. A turn that ends on an error (Claude's
/// `StopFailure`: an API error, a usage limit) reports no turn end, so this alone ends a run.
fn reads_failed(agents: &AgentRegistry, tab: u32) -> bool {
    agents
        .agent(tab)
        .is_some_and(|a| a.belief.state == qoop_domain::AgentRuntimeState::Failed)
}

/// How long a run's tab may hold no agent before the run counts as gone: a new run's tab is a
/// shell until its agent starts.
const QUIT_GRACE: i64 = 60;

/// Whether the agent of `tab` quit: what runs in front is known and is not an agent, and
/// nothing says work is going. Only a positive reading: a terminal the daemon has not read yet
/// (just after a restart) is not one.
fn agent_quit(agents: &AgentRegistry, tab: u32) -> bool {
    use qoop_domain::{AgentIdentity, AgentRuntimeState as S};
    agents.agent(tab).is_some_and(|a| {
        matches!(a.identity, AgentIdentity::Known { agent: false, .. })
            && !matches!(a.belief.state, S::Working | S::Starting | S::Blocked)
    })
}

/// How a run whose tab is still open ends now, if it does: it reads failed; its turn ended
/// `ended_for` seconds ago (none: not since it started) with no `background` work left
/// (sub-agents, shells, monitors: an agent idle while they run is not finished, and its newest
/// message is not its report yet) and it has looked so for `looked` seconds, [`SETTLE`]; its
/// turn ended past [`BACKGROUND_MOST`] ago whatever still runs; its agent quit after it looked
/// finished (`quit` and `was_finished`: an agent that exits once it is done); or else its agent
/// quit `age` seconds into it, past [`QUIT_GRACE`].
fn run_end(
    failed: bool,
    ended_for: Option<i64>,
    background: usize,
    looked: i64,
    (quit, was_finished): (bool, bool),
    age: i64,
) -> Option<&'static str> {
    let settled = background == 0 && looked >= settle().as_secs() as i64;
    if failed {
        Some("failed")
    } else if ended_for.is_some_and(|f| settled || f > BACKGROUND_MOST) || (quit && was_finished) {
        Some("done")
    } else if quit && age > QUIT_GRACE {
        Some("gone")
    } else {
        None
    }
}

/// End each run whose agent's turn ended after it started (`done`), or that reads failed now
/// (`failed`), with its newest message, or whose tab is gone or whose agent quit in it a while
/// after it started (`gone`). A failed run left open would skip every later slot of its
/// schedule until someone closed its tab; so would a run whose agent the owner quit in a tab
/// that stays open, as a long-lived agent a schedule sends its runs to does. Answers the tabs
/// of the runs still going. `finished` holds each run's tab that looks finished
/// ([`Finished`]); it keeps only the tabs that still do.
async fn end_runs(
    books: &Bookkeeping,
    connections: &Arc<ConnectionRegistry>,
    terminals: &TerminalRegistry,
    agents: &Arc<AgentRegistry>,
    finished: &mut BTreeMap<u32, Finished>,
) -> BTreeSet<u32> {
    let mut going = BTreeSet::new();
    let mut still = BTreeMap::new();
    // The turn end each run that ended now ended on, for its close.
    let mut stops = BTreeMap::new();
    let read = books.store.run(|s| {
        let tasks = crate::tasks::refs(s.open_tasks()?, &s.linked_steps()?);
        Ok((s.open_runs()?, tasks, s.open_ask_terminals()?))
    });
    let (open, tasks, asking) = match read.await {
        Ok(read) => read,
        Err(e) => {
            crate::say!("qoopd: schedules: {}", why(e));
            return going;
        }
    };
    let mut ended = false;
    for run in open {
        let tab = run
            .terminal
            .and_then(|t| u32::try_from(t).ok())
            .filter(|t| terminals.workspace_of(*t).is_some());
        let (outcome, summary) = match tab {
            None => ("gone", None),
            Some(tab) => {
                let failed = reads_failed(agents, tab);
                let at = now();
                let ended_for = turn_end(agents, tab)
                    .filter(|end| *end >= run.started_at)
                    .map(|end| at - end);
                let quit = agent_quit(agents, tab);
                let mut background = agents.background_of(tab).0;
                // An agent that says it goes on is not finished either: held as background work.
                if ended_for.is_some()
                    && background == 0
                    && goes_on(
                        tasks.get(&tab),
                        asking.contains(&i64::from(tab)) || agents.said(tab).is_some(),
                        || crate::messages::wakes_later(terminals, agents, tab),
                    )
                    .await
                {
                    background = 1;
                }
                // What it looked like at the last look: an agent that quit since has no turn end.
                let before = finished.get(&tab).cloned();
                let looked = match agents.stop_of(tab) {
                    Some(stop) if ended_for.is_some() && background == 0 => {
                        let since = finished_for(finished, tab, stop, at);
                        if let Some(seen) = finished.get_mut(&tab)
                            && seen.said.is_none()
                        {
                            seen.said = crate::messages::last_said(terminals, agents, tab).await;
                        }
                        still.insert(tab, finished[&tab].clone());
                        since
                    }
                    _ => 0,
                };
                let age = at - run.started_at;
                let quit = (quit, before.is_some());
                let Some(outcome) = run_end(failed, ended_for, background, looked, quit, age)
                else {
                    going.insert(tab);
                    continue;
                };
                stops.insert(tab, still.remove(&tab).map(|seen| seen.stop));
                let said = if outcome == "gone" {
                    None
                } else {
                    crate::messages::last_said(terminals, agents, tab)
                        .await
                        .or(before.and_then(|seen| seen.said))
                        .map(|text| cut(text, RUN_SUMMARY_MOST))
                };
                (outcome, said)
            }
        };
        let (id, at) = (run.id, now());
        match books
            .store
            .run(move |s| s.end_run(id, at, outcome, summary.as_deref()))
            .await
        {
            Ok(true) => {
                ended = true;
                if let (Some(tab), "done") = (tab, outcome)
                    && let Some(Some(stop)) = stops.remove(&tab)
                {
                    close_later(books, agents, run.schedule, tab, stop);
                }
            }
            Ok(false) => {}
            Err(e) => crate::say!("qoopd: schedules: {}", why(e)),
        }
    }
    if ended {
        connections.schedules_changed();
    }
    *finished = still;
    going
}

/// Whether the agent of a run whose turn ended goes on by its own word: its `task` is at work
/// and not claimed done while it asked the owner nothing (`asked`: an open question, a last
/// turn that asked him something; at that, or at `waiting-human`, it waits on him, which its
/// close reads), or it armed a wake-up (`wakes`, read only when the task does not already say so).
async fn goes_on<F: std::future::Future<Output = bool>>(
    task: Option<&TaskRef>,
    asked: bool,
    wakes: impl FnOnce() -> F,
) -> bool {
    let works = task.is_some_and(|t| !t.claimed && t.stage != "waiting-human");
    (works && !asked) || wakes().await
}

/// Whether closing its tab would close the open `task` in it abandoned: one not claimed done.
fn abandons(task: Option<&TaskRef>) -> bool {
    task.is_some_and(|t| !t.claimed)
}

/// How long a finished run's own tab stays open before it closes by itself: time to see it
/// end, and for a question its last turn asked to reach the inbox.
const CLOSE_GRACE: Duration = Duration::from_secs(60);

/// How long the close of a finished run's tab may take.
const CLOSE_PATIENCE: Duration = Duration::from_secs(30);

/// After [`CLOSE_GRACE`], close the tab `tab` a `done` run of `schedule` opened on the turn end
/// `stop`, if it is still as the run left it and nothing in it waits on the owner ([`closes`]). Its run keeps its
/// summary and task, so the Schedules report reads in full without it. A daemon that restarts
/// within the grace leaves the tab open.
fn close_later(
    books: &Bookkeeping,
    agents: &Arc<AgentRegistry>,
    schedule: i64,
    tab: u32,
    stop: String,
) {
    let Some(agent) = agents.agent(tab) else {
        return;
    };
    let generation = agent.belief.generation.0;
    let (books, agents) = (books.clone(), agents.clone());
    tokio::spawn(async move {
        tokio::time::sleep(CLOSE_GRACE).await;
        let read = books
            .store
            .run(move |s| {
                let target = s.schedule(schedule)?.map(|row| row.trigger.target);
                let asking = s.open_ask_terminals()?.contains(&i64::from(tab));
                let tasks = crate::tasks::refs(s.open_tasks()?, &s.linked_steps()?);
                Ok((target, asking, tasks.get(&tab).cloned()))
            })
            .await;
        let (target, asking, task) = match read {
            Ok(read) => read,
            Err(e) => return crate::say!("qoopd: schedules: {}", why(e)),
        };
        // A finish someone looked at is one he may be reading, or typing an answer to.
        let same = agents
            .agent(tab)
            .is_some_and(|a| a.belief.generation.0 == generation)
            && agents.stop_of(tab).as_ref() == Some(&stop)
            && agents.unseen_stop(tab)
            && !reads_failed(&agents, tab);
        // Its last turn asked him something (the turn end's own reading, kept only then): a
        // card is made for it only when the tab has a task, and the question waits either way.
        let asked = agents.said(tab).is_some();
        let waits = crate::tasks::waits_on_owner(
            asking || asked,
            task.as_ref().map(|t| t.stage.as_str()),
            agents.is_put_away(tab),
        );
        let held = waits || abandons(task.as_ref());
        let background = agents.background_of(tab).0;
        if !closes(target, same, background, held) || books.stopping.load(Ordering::SeqCst) {
            return;
        }
        if let Err(reason) = close_tab(&books, tab, generation).await {
            crate::say!("qoopd: schedules: could not close the finished run's tab {tab}: {reason}");
        }
    });
}

/// Whether a `done` run's own tab closes now: its schedule is still there and sends its runs to
/// no named tab (`target`, a long-lived agent's, is never closed), the agent is the one that
/// finished, has not worked or failed since and nobody looked at its finish (`same`), nothing
/// runs in the background, and
/// nothing holds it (`held`: an open question, a last turn that asked him something, a task
/// waiting on a human, a task not claimed done, which its close would abandon).
fn closes(target: Option<Option<String>>, same: bool, background: usize, held: bool) -> bool {
    matches!(target, Some(None)) && same && background == 0 && !held
}

/// Close `tab` as `qoop close <tab> --generation <g>` does, through the daemon's own binary as a
/// run is started: the close then goes the way every other close goes (the space's lock, the
/// ledger, the teardown), and is refused if another process took the tab since.
async fn close_tab(books: &Bookkeeping, tab: u32, generation: u64) -> Result<(), String> {
    let exe = own_exe(books).ok_or("this daemon does not know its own binary")?;
    let mut child = crate::blocking::run_on(crate::blocking::Pool::Lifecycle, move || {
        let mut command = std::process::Command::new(&exe);
        command
            .args([
                "close",
                &tab.to_string(),
                "--generation",
                &generation.to_string(),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        // Nothing of a terminal's or of qass's: the close is the owner's, as his run was.
        for name in [
            "QOOP_TERMINAL",
            "QOOP_TOKEN",
            "QORO_TERMINAL",
            "QORO_TOKEN",
            "QOOP_FROM_QASS",
        ] {
            command.env_remove(name);
        }
        command.spawn().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    let stderr = child.stderr.take();
    let Err(ended) = waited(child, CLOSE_PATIENCE).await else {
        return Ok(());
    };
    // Its last words say why (a refusal is one line): read once it has ended.
    let said = crate::blocking::run_on(crate::blocking::Pool::Lifecycle, move || {
        let mut said = String::new();
        if let Some(mut stderr) = stderr {
            let _ = std::io::Read::read_to_string(&mut stderr, &mut said);
        }
        said
    })
    .await
    .unwrap_or_default();
    Err(match said.trim() {
        "" => format!("qoop close {ended}"),
        said => format!("qoop close {ended}: {said}"),
    })
}

/// `text` cut to at most `most` bytes, on a character's edge.
fn cut(mut text: String, most: usize) -> String {
    if text.len() > most {
        let mut end = most;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

/// Claim what is due and start its run. Answers how long to sleep before the next look, or
/// none to park until a write.
///
/// `held_back` is why the Mac cannot stay awake for a run now ([`crate::awake::cannot_hold`]):
/// then a due run is not started into a sleep that would cut it. Its slot is left unclaimed and
/// put off with the reason, and the look comes again at the next wake (the timer counts sleep),
/// where it runs once; a watch's check just waits. A run that ran late is told on a card.
async fn claim_due(
    books: &Bookkeeping,
    connections: &Arc<ConnectionRegistry>,
    agents: &AgentRegistry,
    held_back: Option<&str>,
) -> Option<Duration> {
    let (at, zone) = (now(), system_zone());
    let rows = match books.store.run(|s| s.schedules()).await {
        Ok(rows) => rows,
        Err(e) => {
            crate::say!("qoopd: schedules: {}", why(e));
            return Some(RETRY);
        }
    };
    let mut sleep: Option<i64> = None;
    let mut active = 0;
    let mut waiting_on_gate = false;
    let mut claimed = false;
    let mut lost = false;
    let mut late = Vec::new();
    for row in rows {
        let decision = decide(&row, at, zone);
        if decision != Decision::Idle {
            active += 1;
        }
        match decision {
            Decision::Idle => {}
            Decision::Wait(due) => {
                let span = (due - at).clamp(1, LOOK_EVERY.as_secs() as i64);
                sleep = Some(sleep.map_or(span, |s| s.min(span)));
            }
            Decision::Fire(slot) if let Some(why) = held_back => {
                let span = LOOK_EVERY.as_secs() as i64;
                sleep = Some(sleep.map_or(span, |s| s.min(span)));
                if row.watch.is_none() {
                    defer(books, &row, slot, why).await;
                }
            }
            Decision::Fire(slot) => {
                let mut starting = Starting::new(&books.schedules);
                if closed(books) {
                    waiting_on_gate = true;
                    continue;
                }
                // A watch whose check or run is still going (a Run now, a check that has not
                // reported): not claimed, so its report still lands, and looked at again soon.
                if row.watch.is_some() && !starting.hold(row.id) {
                    let span = RETRY.as_secs() as i64;
                    sleep = Some(sleep.map_or(span, |s| s.min(span)));
                    continue;
                }
                // A watch's check keeps the last run shown: most checks start nothing. Both
                // go by Run now's rule: while one of the schedule's runs is open, the slot is
                // skipped rather than a second agent started beside it.
                if row.watch.is_some() {
                    match check(books, agents, &row, slot, at).await {
                        Some(true) => {
                            claimed = true;
                            spawn_run(books, connections, row, slot, None, starting, false);
                        }
                        Some(false) => claimed = true,
                        None => lost = true,
                    }
                    continue;
                }
                match fire(books, agents, &row, slot, at).await {
                    Some(Some(Fired::Skipped(_))) => {
                        crate::say!(
                            "qoopd: schedule {} skipped: its last run is still open",
                            row.name
                        );
                        claimed = true;
                    }
                    Some(run) => {
                        let run = run.map(|f| match f {
                            Fired::Run(r) | Fired::Skipped(r) => r,
                        });
                        claimed = true;
                        if let Some((due, why)) = row.deferred.clone() {
                            crate::say!("qoopd: schedule {} runs late: {why}", row.name);
                            late.push((row.name.clone(), due, why));
                        }
                        spawn_run(books, connections, row, slot, run, starting, false);
                    }
                    None => lost = true,
                }
            }
            Decision::Skip(slot, because) => {
                if closed(books) {
                    waiting_on_gate = true;
                    continue;
                }
                crate::say!("qoopd: schedule {} skipped: {because}", row.name);
                if claim(books, &row, slot, at, format!("skipped: {because}"))
                    .await
                    .is_some()
                {
                    claimed = true;
                } else {
                    lost = true;
                }
            }
        }
    }
    set_active(books, connections, active);
    if !late.is_empty() {
        crate::asks::tell_late(late, at, connections, &books.store).await;
    }
    if claimed {
        connections.schedules_changed();
        return Some(Duration::ZERO);
    }
    // Going: nothing is claimed any more, and nothing wakes a daemon that is not coming back.
    if books.stopping.load(Ordering::SeqCst) {
        return None;
    }
    // A slot another look took first, or a store that did not answer: looked at again soon, so
    // that a slot that is still due is not left until the next write.
    if waiting_on_gate || lost {
        return Some(RETRY);
    }
    sleep.map(|s| Duration::from_secs(s as u64))
}

/// Put off `slot` of `row`, unclaimed, for `why`: said once, when it is first put off.
async fn defer(books: &Bookkeeping, row: &ScheduleRow, slot: i64, reason: &str) {
    if row.deferred.is_some() {
        return;
    }
    crate::say!("qoopd: schedule {} put off: {reason}", row.name);
    let (id, reason) = (row.id, reason.to_string());
    if let Err(e) = books
        .store
        .run(move |s| s.defer_schedule(id, slot, &reason))
        .await
    {
        crate::say!("qoopd: schedules: {}", why(e));
    }
}

/// Take `slot` of `row` as skipped with `result`, and its run's row. None when somebody else
/// did (a second look, a pause, a remove), or the store did not answer.
async fn claim(
    books: &Bookkeeping,
    row: &ScheduleRow,
    slot: i64,
    at: i64,
    result: String,
) -> Option<i64> {
    let (id, expected) = (row.id, row.last_slot);
    match books
        .store
        .run(move |s| s.claim_run(id, expected, slot, at, &result))
        .await
    {
        Ok(won) => won,
        Err(e) => {
            crate::say!("qoopd: schedules: {}", why(e));
            None
        }
    }
}

/// Claim a due slot for its run by Run now's rule: the tabs of the schedule's open runs
/// checked first, then the store skips the slot while a run is still open. None when somebody
/// else took the slot, or the store did not answer.
async fn fire(
    books: &Bookkeeping,
    agents: &AgentRegistry,
    row: &ScheduleRow,
    slot: i64,
    at: i64,
) -> Option<Option<Fired>> {
    let (id, expected) = (row.id, row.last_slot);
    let closed = closed_runs(books, agents, id).await?;
    match books
        .store
        .run(move |s| s.claim_fire(id, expected, slot, at, &closed))
        .await
    {
        Ok(fired) => fired.map(Some),
        Err(e) => {
            crate::say!("qoopd: schedules: {}", why(e));
            None
        }
    }
}

/// Claim a watch's due check by the same rule as [`fire`]: true to run the check, false when
/// one of its runs is still open. None when somebody else took the slot, or the store did not
/// answer.
async fn check(
    books: &Bookkeeping,
    agents: &AgentRegistry,
    row: &ScheduleRow,
    slot: i64,
    at: i64,
) -> Option<bool> {
    let (id, expected) = (row.id, row.last_slot);
    let closed = closed_runs(books, agents, id).await?;
    match books
        .store
        .run(move |s| s.claim_check(id, expected, slot, at, &closed))
        .await
    {
        Ok(check) => check,
        Err(e) => {
            crate::say!("qoopd: schedules: {}", why(e));
            None
        }
    }
}

/// The tabs of schedule `id`'s open runs that are not open any more; none when the store did
/// not answer.
async fn closed_runs(books: &Bookkeeping, agents: &AgentRegistry, id: i64) -> Option<Vec<i64>> {
    match books.store.run(move |s| s.open_run_tabs(id)).await {
        Ok(tabs) => Some(closed_tabs(agents, tabs)),
        Err(e) => {
            crate::say!("qoopd: schedules: {}", why(e));
            None
        }
    }
}

/// The tabs among `tabs` that are not open any more.
fn closed_tabs(agents: &AgentRegistry, tabs: Vec<i64>) -> Vec<i64> {
    tabs.into_iter()
        .filter(|t| match u32::try_from(*t) {
            Ok(t) => agents.live(t).is_none(),
            Err(_) => true,
        })
        .collect()
}

/// What a Run now is refused with while a run of the schedule is still open.
pub(crate) const STILL_RUNNING: &str = "still_running";

/// The binary this daemon runs as, which is the one a handover moved onto.
fn own_exe(books: &Bookkeeping) -> Option<PathBuf> {
    books.restart.exe().or_else(|| std::env::current_exe().ok())
}

/// Start `qoop schedule fire` for the run of `slot` on a task of its own, never awaited by the
/// loop: opening a terminal takes seconds and the next schedule's time does not wait for it.
/// A run that ends without having reported is written down as failed, its row `run` too (a
/// watch's check has none). `manual` is the owner asking for it now, which a run still going
/// does not hold back.
fn spawn_run(
    books: &Bookkeeping,
    connections: &Arc<ConnectionRegistry>,
    row: ScheduleRow,
    slot: i64,
    run: Option<i64>,
    starting: Starting,
    manual: bool,
) {
    let (books, connections) = (books.clone(), connections.clone());
    tokio::spawn(async move {
        let (id, name) = (row.id, row.name.clone());
        let (watch, terminal) = (row.watch.is_some(), row.last_terminal);
        // A watch's run is handed the lines its last check saw: none is a watch never checked.
        let seen = if watch {
            match books.store.run(move |s| s.watch_seen(id)).await {
                Ok(seen) => seen,
                Err(e) => {
                    crate::say!("qoopd: schedule {name}: {}", why(e));
                    drop(starting);
                    connections.wake_leaving();
                    return;
                }
            }
        } else {
            None
        };
        let ran = match own_exe(&books) {
            Some(exe) => run_child(exe, row.cwd, id, slot, run, manual, seen).await,
            None => Err("this daemon does not know its own binary".to_string()),
        };
        if let Err(reason) = ran {
            crate::say!("qoopd: schedule {name}: {reason}");
            // A run the owner asked for, or a watch's check, claimed nothing that says
            // `claimed`, so it is written down as it ended; a watch keeps its last run's tab.
            let failed = books
                .store
                .run(move |s| {
                    if manual || watch {
                        let terminal = terminal.filter(|_| watch);
                        let said = format!("failed: {reason}");
                        let marked = match run {
                            Some(run) => s.fail_run(run, &reason)?,
                            None => false,
                        };
                        Ok(
                            s.report_schedule(id, slot, &said, terminal, None, None, None)?
                                || marked,
                        )
                    } else {
                        s.fail_claimed_schedule(id, slot, run, &reason)
                    }
                })
                .await;
            if matches!(failed, Ok(true)) {
                connections.schedules_changed();
            }
        }
        // A daemon that was kept from leaving by this run may go now.
        drop(starting);
        connections.wake_leaving();
    });
}

/// Run the child in the schedule's folder (the daemon's own may be a removed worktree) with
/// nothing of a terminal's identity, so what it does is the owner's and not a worker's, and
/// wait for it, polling, so that no thread is held while it opens a terminal. A child that
/// takes longer than [`RUN_PATIENCE`] is killed. A watch's child gets its last check's lines
/// on its stdin (`--seen`), and a run with a row its id (`--run`).
async fn run_child(
    exe: PathBuf,
    cwd: String,
    id: i64,
    slot: i64,
    run: Option<i64>,
    manual: bool,
    seen: Option<String>,
) -> Result<(), String> {
    let piped = seen.is_some();
    let mut child = crate::blocking::run_on(crate::blocking::Pool::Lifecycle, move || {
        let mut command = std::process::Command::new(&exe);
        command
            .args([
                "schedule",
                "fire",
                &id.to_string(),
                "--slot",
                &slot.to_string(),
            ])
            .current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if manual {
            command.arg("--now");
        }
        if let Some(run) = run {
            command.args(["--run", &run.to_string()]);
        }
        if piped {
            command.arg("--seen").stdin(std::process::Stdio::piped());
        }
        for name in ["QOOP_TERMINAL", "QOOP_TOKEN", "QORO_TERMINAL", "QORO_TOKEN"] {
            command.env_remove(name);
        }
        let child = command.spawn().map_err(|e| {
            if std::path::Path::new(&cwd).is_dir() {
                format!("could not start the run: {e}")
            } else {
                format!("the folder {cwd} is gone")
            }
        })?;
        Ok::<_, String>(child)
    })
    .await
    .map_err(|e| format!("could not start the run: {e}"))??;
    // The child reads its stdin before anything else. Written on a thread of its own, not the
    // pool's: a child stalled before reading is then only this run's, killed at the deadline
    // below, which breaks the pipe and ends the write.
    if let (Some(seen), Some(mut stdin)) = (seen, child.stdin.take()) {
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(seen.as_bytes());
        });
    }
    waited(child, RUN_PATIENCE)
        .await
        .map_err(|e| format!("the run {e}"))
}

/// Wait for `child`, polling, so that no thread is held; killed past `patience`. A failure
/// is said as what the child did: `ended with exit status: 1`.
async fn waited(mut child: std::process::Child, patience: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("ended with {status}")),
            Ok(None) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("did not finish in time".into());
            }
            Err(e) => return Err(format!("could not be waited for: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: &str = "the Mac was in a dark wake on battery";

    fn books() -> Bookkeeping {
        Bookkeeping::new(
            crate::store::StoreHandle::new(qoop_store::Store::in_memory().expect("store")),
            Arc::default(),
        )
    }

    /// A schedule due every minute, made two minutes ago: due now, on time.
    fn every_minute(name: &str, watch: Option<&str>) -> ScheduleRow {
        ScheduleRow {
            id: 0,
            name: name.into(),
            cron: Some("* * * * *".into()),
            at: None,
            agent: "claude".into(),
            cwd: "/tmp".into(),
            space: None,
            prompt: "p".into(),
            paused: false,
            created_at: now() - 120,
            last_slot: None,
            last_at: None,
            last_result: None,
            last_terminal: None,
            watch: watch.map(str::to_string),
            skip_until: None,
            done_at: None,
            deferred: None,
            trigger: Default::default(),
        }
    }

    async fn add(books: &Bookkeeping, row: ScheduleRow) -> i64 {
        books
            .store
            .run(move |s| s.add_schedule(&row))
            .await
            .unwrap()
    }

    async fn row(books: &Bookkeeping, id: i64) -> ScheduleRow {
        books
            .store
            .run(move |s| s.schedule(id))
            .await
            .unwrap()
            .unwrap()
    }

    /// A run due while the Mac cannot stay awake is not started into the sleep: its slot stays
    /// unclaimed, no run row, nothing in flight, put off with the reason, and the next look
    /// comes at the next wake. A watch's check just waits, and nothing is written of it.
    #[tokio::test]
    async fn a_run_due_when_the_mac_cannot_stay_awake_is_put_off_not_started() {
        let books = books();
        let connections = Arc::new(ConnectionRegistry::default());
        let agents = AgentRegistry::new().expect("registry");
        let cron = add(&books, every_minute("nightly", None)).await;
        let watch = add(&books, every_minute("inbox", Some("true"))).await;

        let wait = claim_due(&books, &connections, &agents, Some(DARK)).await;
        assert!(wait.is_some_and(|w| w <= LOOK_EVERY), "{wait:?}");
        assert_eq!(books.schedules.in_flight(), 0);

        let nightly = row(&books, cron).await;
        assert_eq!(nightly.last_slot, None, "not claimed");
        let (due, why) = nightly.deferred.expect("put off");
        assert!(
            due <= now() && due > now() - 120,
            "the slot that was due: {due}"
        );
        assert_eq!(why, DARK);
        let runs = books
            .store
            .run(move |s| s.schedule_runs(cron, None, 10))
            .await
            .unwrap();
        assert!(runs.is_empty(), "{runs:?}");

        let inbox = row(&books, watch).await;
        assert_eq!((inbox.last_slot, inbox.deferred), (None, None));

        // The next wake still cannot: the first slot and reason stand.
        claim_due(&books, &connections, &agents, Some("other")).await;
        assert_eq!(row(&books, cron).await.deferred, Some((due, why)));
    }

    /// A slot put off is started once the Mac can stay awake, the deferral ends with its claim,
    /// and the owner's card of the day says it started late; the look after starts nothing.
    #[tokio::test]
    async fn a_put_off_slot_starts_once_when_the_mac_can_stay_awake_and_is_told() {
        let books = books();
        // The run's child: one that ends at once without reporting, so nothing opens.
        books.restart.set_exe(PathBuf::from("/usr/bin/false"));
        let connections = Arc::new(ConnectionRegistry::default());
        let agents = AgentRegistry::new().expect("registry");
        let id = add(&books, every_minute("nightly", None)).await;
        claim_due(&books, &connections, &agents, Some(DARK)).await;
        assert!(row(&books, id).await.deferred.is_some());

        assert_eq!(
            claim_due(&books, &connections, &agents, None).await,
            Some(Duration::ZERO)
        );
        let nightly = row(&books, id).await;
        assert_eq!(nightly.deferred, None, "taken");
        assert!(nightly.last_slot.is_some());
        let cards = books.store.run(|s| s.live_asks()).await.unwrap();
        assert_eq!(cards.len(), 1, "{cards:?}");
        let card: crate::control::AskCard = serde_json::from_str(&cards[0].body).unwrap();
        assert!(card.handle.starts_with("schedules-"), "{}", card.handle);
        assert!(
            card.asks.starts_with("Started late: nightly (due "),
            "{}",
            card.asks
        );

        // Once: the next look has nothing due and files nothing more.
        claim_due(&books, &connections, &agents, None).await;
        let runs = books
            .store
            .run(move |s| s.schedule_runs(id, None, 10))
            .await
            .unwrap();
        assert_eq!(runs.len(), 1, "{runs:?}");
    }

    /// A slot put off whose last run is still open is taken as skipped when the Mac can run it,
    /// as any slot is, and no card says it ran.
    #[tokio::test]
    async fn a_put_off_slot_skipped_for_an_open_run_is_not_told_as_run() {
        let books = books();
        let connections = Arc::new(ConnectionRegistry::default());
        let agents = AgentRegistry::new().expect("registry");
        let id = add(&books, every_minute("nightly", None)).await;
        let at = now();
        books
            .store
            .run(move |s| {
                s.run_now(id, 0, at, &[])?;
                s.defer_schedule(id, at - 60, DARK)
            })
            .await
            .unwrap();

        assert_eq!(
            claim_due(&books, &connections, &agents, None).await,
            Some(Duration::ZERO)
        );
        let nightly = row(&books, id).await;
        assert_eq!(nightly.deferred, None, "taken");
        assert_eq!(
            nightly.last_result.as_deref(),
            Some(qoop_store::schedule::SKIPPED_OPEN)
        );
        let cards = books.store.run(|s| s.live_asks()).await.unwrap();
        assert!(cards.is_empty(), "{cards:?}");
    }

    /// A schedule is held by one run at a time, and let go when that run is dropped.
    #[test]
    fn a_schedule_is_held_by_one_run_at_a_time() {
        let schedules = Arc::new(Schedules::default());
        let mut first = Starting::new(&schedules);
        assert!(first.hold(4));
        let mut second = Starting::new(&schedules);
        assert!(!second.hold(4), "held by the first");
        assert!(second.hold(5), "another schedule is free");
        drop(first);
        let mut third = Starting::new(&schedules);
        assert!(third.hold(4), "let go with the first");
        drop((second, third));
        assert_eq!(schedules.in_flight(), 0);
    }

    /// A watch whose check is still going is not claimed again: its slot stays, so the going
    /// check's report lands, and it is looked at again soon.
    #[tokio::test]
    async fn a_watch_whose_check_is_going_waits_unclaimed() {
        let books = books();
        let connections = Arc::new(ConnectionRegistry::default());
        let agents = AgentRegistry::new().expect("registry");
        let watch = add(&books, every_minute("inbox", Some("true"))).await;
        let mut going = Starting::new(&books.schedules);
        assert!(going.hold(watch));
        let wait = claim_due(&books, &connections, &agents, None).await;
        assert_eq!(wait, Some(RETRY));
        assert_eq!(row(&books, watch).await.last_slot, None, "not claimed");
        drop(going);
    }

    /// An agent quit is only a positive reading: a program known not to be an agent with no
    /// work going. A terminal not read yet, or an agent, is not one.
    #[test]
    fn an_agent_quit_is_only_a_known_program_that_is_not_one() {
        use qoop_domain::{AgentIdentity, AgentRuntimeState, GenerationId, TerminalId};
        let agents = AgentRegistry::new().expect("registry");
        agents.register(7, TerminalId::new("7"), crate::agents::mint_token(7));
        assert!(!agent_quit(&agents, 7), "not read yet");
        assert!(!agent_quit(&agents, 8), "no such terminal");
        let reads = |program: &str, agent: bool, state: AgentRuntimeState| {
            let mut carry = agents.export(7).expect("a record");
            carry.identity = AgentIdentity::Known {
                program: program.into(),
                generation: GenerationId(2),
                agent,
            };
            carry.belief.state = state;
            agents.adopt(7, carry);
            agent_quit(&agents, 7)
        };
        assert!(
            reads("zsh", false, AgentRuntimeState::Unknown),
            "a shell in front"
        );
        assert!(
            !reads("claude", true, AgentRuntimeState::Idle),
            "an agent at rest"
        );
        assert!(
            !reads("zsh", false, AgentRuntimeState::Working),
            "work going"
        );
    }

    /// A trigger is checked: an empty target or quiet is none, a default tab name is refused,
    /// an interval and quiet hours only on a watch and in range.
    #[test]
    fn a_trigger_is_checked_before_it_is_kept() {
        let t = |target: Option<&str>, every: Option<i64>, quiet: Option<&str>| Trigger {
            target: target.map(String::from),
            every,
            quiet: quiet.map(String::from),
        };
        assert_eq!(
            checked_trigger(t(Some(" "), None, Some("")), true),
            Ok(Trigger::default())
        );
        assert_eq!(
            checked_trigger(t(Some("triage"), Some(60), Some("23:00-08:00")), true),
            Ok(t(Some("triage"), Some(60), Some("23:00-08:00")))
        );
        assert_eq!(
            checked_trigger(t(Some("triage"), None, None), false),
            Ok(t(Some("triage"), None, None)),
            "a cron run may go to a tab too"
        );
        for bad in [
            t(Some("claude"), None, None),
            t(Some("12"), None, None),
            t(None, Some(59), None),
            t(None, Some(86_401), None),
            t(None, None, Some("23:00")),
        ] {
            assert!(checked_trigger(bad.clone(), true).is_err(), "{bad:?}");
        }
        assert!(
            checked_trigger(t(None, Some(60), None), false).is_err(),
            "not a watch"
        );
        assert!(
            checked_trigger(t(Some("aider"), None, None), true).is_err(),
            "any agent's name"
        );
    }

    /// Probes stuck on a dead mount do not refuse a schedule in a healthy folder.
    #[tokio::test]
    async fn a_schedule_is_added_while_every_probe_thread_is_stuck() {
        let _stuck = crate::blocking::tests::full_probe_pool().await;
        let added = made(
            "c".into(),
            Some("0 9 * * *".into()),
            None,
            None,
            None,
            std::env::temp_dir().to_string_lossy().into_owned(),
            None,
            "look".into(),
            Trigger::default(),
            now(),
        )
        .await;
        assert!(added.is_ok(), "{added:?}");
    }

    /// A watch's prompt is never a `!` shell line or a `/` command, which its new lines would
    /// be the text of; a cron schedule's may be.
    #[tokio::test]
    async fn a_watch_prompt_that_is_a_command_is_refused() {
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let watch = |prompt: &str| {
            made(
                "w".into(),
                None,
                None,
                Some("true".into()),
                None,
                cwd.clone(),
                None,
                prompt.into(),
                Trigger::default(),
                now(),
            )
        };
        for prompt in ["!./triage.sh", " /review", "/loop"] {
            assert!(watch(prompt).await.is_err(), "{prompt}");
        }
        assert!(watch("answer each event").await.is_ok());
        let cron = made(
            "c".into(),
            Some("0 9 * * *".into()),
            None,
            None,
            None,
            cwd.clone(),
            None,
            "/review".into(),
            Trigger::default(),
            now(),
        );
        assert!(cron.await.is_ok());
    }

    /// An interval given to a schedule that is not a watch is refused, not dropped.
    #[tokio::test]
    async fn an_interval_given_to_a_cron_schedule_is_refused() {
        let books = books();
        let connections = Arc::new(ConnectionRegistry::default());
        let agents = Arc::new(AgentRegistry::new().expect("registry"));
        let cron = add(&books, every_minute("nightly", None)).await;
        let caller = Caller {
            terminal: None,
            token: None,
            space: None,
        };
        let answer = write(
            "w".into(),
            caller,
            Box::new(ScheduleOp::Change {
                schedule: cron,
                name: None,
                cron: None,
                at: None,
                watch: None,
                agent: None,
                cwd: None,
                space: None,
                prompt: None,
                to: None,
                every: Some(120),
                quiet: None,
            }),
            &agents,
            &connections,
            &books,
        )
        .await;
        assert!(
            matches!(answer, ControlResponse::Failed { .. }),
            "{answer:?}"
        );
        assert_eq!(row(&books, cron).await.trigger, Trigger::default());
    }

    /// A run ends on a failure or its turn's end first, with its words; a quit agent ends it
    /// only past the grace a new run's agent has to start.
    #[test]
    fn a_run_whose_agent_quit_ends_gone_only_past_the_grace() {
        let settled = settle().as_secs() as i64;
        assert_eq!(
            run_end(false, None, 0, 0, (true, false), QUIT_GRACE + 1),
            Some("gone")
        );
        assert_eq!(
            run_end(false, None, 0, 0, (true, false), 30),
            None,
            "its agent may be starting"
        );
        assert_eq!(
            run_end(false, None, 0, 0, (false, false), 600),
            None,
            "still working"
        );
        assert_eq!(
            run_end(false, Some(20), 0, settled, (true, false), 600),
            Some("done"),
            "a turn end wins"
        );
        assert_eq!(
            run_end(true, None, 0, 0, (true, false), 600),
            Some("failed")
        );
    }

    /// An agent idle while its sub-agents or shells still run has not finished, nor one that
    /// has looked finished for only a moment (a sub-agent's end wakes it into a new turn): its
    /// run ends once it stayed so, and its report is the message it ended on. Background work
    /// that never ends holds it only so long.
    #[test]
    fn a_run_is_done_once_its_turn_ended_and_nothing_runs_on_for_a_while() {
        let settled = settle().as_secs() as i64;
        assert_eq!(run_end(false, Some(600), 2, 0, (false, false), 900), None);
        assert_eq!(
            run_end(false, Some(20), 0, 3, (false, false), 900),
            None,
            "settling"
        );
        assert_eq!(
            run_end(false, Some(20), 0, settled, (false, false), 900),
            Some("done")
        );
        assert_eq!(
            run_end(false, Some(BACKGROUND_MOST + 1), 1, 0, (false, false), 9000),
            Some("done"),
            "a server left running holds the run back only so long"
        );
        assert_eq!(
            run_end(true, Some(20), 2, 0, (false, false), 900),
            Some("failed"),
            "a failure ends it whatever runs on"
        );
        assert_eq!(
            run_end(false, None, 0, 0, (true, true), 30),
            Some("done"),
            "an agent that exits once it looked finished is done, not gone"
        );
    }

    /// How long a tab has looked finished counts from the first look that saw its turn end, and
    /// again from a new turn end.
    #[test]
    fn looking_finished_counts_from_the_turn_end_first_seen() {
        let mut seen = BTreeMap::new();
        assert_eq!(finished_for(&mut seen, 7, "100.1".into(), 110), 0);
        seen.get_mut(&7).unwrap().said = Some("all green".into());
        assert_eq!(finished_for(&mut seen, 7, "100.1".into(), 130), 20);
        assert_eq!(
            seen[&7].said.as_deref(),
            Some("all green"),
            "kept while it holds"
        );
        assert_eq!(
            finished_for(&mut seen, 7, "140.1".into(), 150),
            0,
            "a new turn end"
        );
        assert_eq!(seen[&7].said, None, "read again for the new turn end");
        assert_eq!(finished_for(&mut seen, 7, "140.1".into(), 160), 10);
    }

    /// A finished run's own tab closes only when nothing keeps it: a tab its schedule names, a
    /// schedule gone, an agent that moved on or was looked at, work in the background, or
    /// anything waiting on the owner each keeps it open.
    #[test]
    fn a_finished_runs_tab_closes_only_when_nothing_keeps_it() {
        assert!(closes(Some(None), true, 0, false));
        assert!(
            !closes(Some(Some("triage".into())), true, 0, false),
            "a named tab"
        );
        assert!(
            !closes(None, true, 0, false),
            "its schedule is gone, and its report with it"
        );
        assert!(
            !closes(Some(None), false, 0, false),
            "it worked, failed or was looked at since"
        );
        assert!(
            !closes(Some(None), true, 1, false),
            "something runs in the background"
        );
        assert!(!closes(Some(None), true, 0, true), "it waits on the owner");
    }

    fn task(stage: &str, claimed: bool) -> TaskRef {
        TaskRef {
            id: 1,
            goal: "watch".into(),
            stage: stage.into(),
            claimed,
            item: None,
            steps_done: 0,
            steps_total: 0,
        }
    }

    /// The run that closed while it waited on its builds: its turn ended with its task at
    /// `verifying` and a wake-up armed. Either one says it goes on; a task claimed done, one
    /// waiting on the owner or asking him something (its close reads that) or none, with no
    /// wake-up, does not.
    #[tokio::test]
    async fn a_run_whose_task_works_or_that_armed_a_wakeup_goes_on() {
        let woken = || async { true };
        let asleep = || async { false };
        for stage in [
            "investigating",
            "planning",
            "implementing",
            "reviewing",
            "verifying",
        ] {
            assert!(
                goes_on(Some(&task(stage, false)), false, asleep).await,
                "{stage}"
            );
        }
        assert!(goes_on(None, false, woken).await, "a wake-up it armed");
        assert!(goes_on(Some(&task("verifying", true)), false, woken).await);
        assert!(
            !goes_on(Some(&task("verifying", true)), false, asleep).await,
            "claimed done"
        );
        assert!(!goes_on(Some(&task("waiting-human", false)), false, asleep).await);
        assert!(!goes_on(None, false, asleep).await, "no task, no wake-up");
        // A run that asked the owner something is done: its report reads, its tab waits.
        assert!(!goes_on(Some(&task("implementing", false)), true, asleep).await);
        assert!(goes_on(Some(&task("implementing", false)), true, woken).await);
    }

    /// qoop never closes a tab whose task is not claimed done: the close would abandon it.
    #[test]
    fn a_tab_whose_task_is_not_claimed_done_is_not_closed() {
        assert!(abandons(Some(&task("verifying", false))));
        assert!(abandons(Some(&task("waiting-human", false))));
        assert!(
            !abandons(Some(&task("verifying", true))),
            "its claim waits for its check"
        );
        assert!(!abandons(None));
    }

    /// A tab waits on the owner with a question open for it, or a task waiting on a human that he
    /// has not put away.
    #[test]
    fn a_tab_waits_on_the_owner_for_a_question_or_a_waiting_task() {
        use crate::tasks::waits_on_owner;
        assert!(waits_on_owner(true, None, false));
        assert!(waits_on_owner(false, Some("waiting-human"), false));
        assert!(
            !waits_on_owner(false, Some("waiting-human"), true),
            "put away"
        );
        assert!(
            waits_on_owner(true, Some("waiting-human"), true),
            "a question is never put away so"
        );
        assert!(!waits_on_owner(false, Some("verifying"), false));
        assert!(!waits_on_owner(false, None, false));
    }
}
