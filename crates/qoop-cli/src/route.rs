//! Where a schedule's run goes when it names a tab (`qoop schedule add --to <name>`): into the
//! agent of that tab, which keeps its conversation, rather than a new agent each time.
//!
//! The daemon's loop decides when a run is due and starts `qoop schedule fire`; this is the part
//! of that child that finds the tab and gets the run's text to its agent. An agent at rest is
//! typed into, a sleeping one is woken first, a busy one is left for the next run (its lines
//! stay new), and with no such tab the run starts one by that name. Anything that could put the
//! text where nobody meant it (a shell, qass, a tab qass leaves alone, two tabs of one name) is
//! refused, and so is a tab whose agent moved on or where a person is typing.

use std::time::{Duration, Instant};

use qoop_runtime::control::{AgentRow, ControlRequest, ControlResponse, SleepingTab, WorkspaceRow};

/// How long the child may still be waking an agent or typing: the daemon kills it at 60 s, and
/// the taken check and the report come after.
pub(crate) const LAST_PASTE: Duration = Duration::from_secs(35);

/// How long a prompt has to show it was taken.
const TAKEN_WITHIN: Duration = Duration::from_secs(10);

/// How often the tab is looked at while waiting.
const POLL: Duration = Duration::from_millis(500);

/// How long a listing may take.
const PATIENCE: Duration = Duration::from_secs(10);

/// What to do with a run for the tab `name`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// No tab of that name: start one.
    Start,
    /// It sleeps: wake it, then type.
    Wake(u32),
    /// Its agent is at rest: type into it, while it is still this generation.
    Prompt(u32, Option<u64>),
    /// Not now (working, asking, starting, failed): the lines stay new for the next run.
    Busy(u32, String),
    /// Never into this tab.
    Refuse(String),
}

/// Whether `row` is an agent that typed text reaches as a prompt now.
pub(crate) fn ready(row: &AgentRow) -> bool {
    // Not one behind a wrapper (docker, ssh into a box): qoop cannot see it leave.
    row.agent
        && row.behind.is_none()
        && row.readiness == "ready"
        && matches!(row.state.as_str(), "idle" | "done")
}

/// Where a run for the tab `name` goes, matched by the tab's own name only (never by number or
/// program, as `qoop prompt` also does: `claude` would then be any tab). `space` keeps it to the
/// space of that name; `is_qass` tells qass's own tab by its folder.
pub(crate) fn route(
    awake: &[AgentRow],
    spaces: &[WorkspaceRow],
    name: &str,
    space: Option<&str>,
    is_qass: impl Fn(&str) -> bool,
) -> Route {
    let in_space =
        |id: i64| space.is_none_or(|wanted| spaces.iter().any(|s| s.id == id && s.name == wanted));
    let named: Vec<&AgentRow> = awake
        .iter()
        .filter(|r| r.name.as_deref() == Some(name) && in_space(r.workspace))
        .collect();
    let asleep: Vec<(&WorkspaceRow, &SleepingTab)> = spaces
        .iter()
        .filter(|s| in_space(s.id))
        .flat_map(|s| s.sleeping.iter().map(move |t| (s, t)))
        .filter(|(_, t)| t.title.as_deref() == Some(name) && t.lead.is_none_or(|l| l == t.terminal))
        .filter(|(_, t)| !awake.iter().any(|r| r.terminal == t.terminal))
        .collect();
    match (named.as_slice(), asleep.as_slice()) {
        ([], []) => Route::Start,
        ([], [(space, tab)]) => {
            if is_qass(&tab.cwd) {
                Route::Refuse(format!("tab {name} is qass"))
            } else if space.qass_skip {
                Route::Refuse(format!("qass leaves tab {name} alone"))
            } else {
                Route::Wake(tab.terminal)
            }
        }
        ([row], []) => {
            let tab = row.terminal;
            if is_qass(row.cwd.as_deref().unwrap_or_default()) {
                Route::Refuse(format!("tab {name} is qass"))
            } else if row.qass_skip {
                Route::Refuse(format!("qass leaves tab {name} alone"))
            } else if !row.agent {
                Route::Refuse(format!("tab {name} has no agent running"))
            } else if ready(row) {
                Route::Prompt(tab, row.generation)
            } else {
                Route::Busy(tab, format!("{name} is {}", row.state))
            }
        }
        (awake, asleep) => Route::Refuse(format!(
            "{} tabs are named {name}",
            awake.len() + asleep.len()
        )),
    }
}

/// Whether the prompt typed at `at` (unix seconds) was taken: the agent left rest, or did
/// something, or ended a turn, at or after it and since `before` (read just before typing), so a
/// turn that ended in the same second as the paste is not taken for it. A turn that ended
/// between two looks counts.
pub(crate) fn taken(before: &AgentRow, now: &AgentRow, at: i64) -> bool {
    let stop_at = |r: &AgentRow| {
        r.stop
            .as_deref()
            .and_then(|s| s.split_once('.'))
            .and_then(|(t, _)| t.parse::<i64>().ok())
    };
    // A shell now, or another agent, took nothing for this one.
    if !now.agent || now.generation != before.generation {
        return false;
    }
    !matches!(now.state.as_str(), "idle" | "done")
        || (now.last_active_at_unix > before.last_active_at_unix
            && now.last_active_at_unix.is_some_and(|t| t >= at))
        || (now.stop != before.stop && stop_at(now).is_some_and(|t| t >= at))
}

/// What is read right before typing into `tab`.
pub(crate) struct Now<'a> {
    /// The listing just read.
    pub rows: &'a [AgentRow],
    /// Until when (unix seconds) a person is typing there, when one is.
    pub typing_until: Option<i64>,
    /// Unix seconds now.
    pub at: i64,
    /// Whether the child's time to type ([`LAST_PASTE`]) has run out.
    pub late: bool,
}

/// Why the text must not be typed into `tab` now: it is gone, not this agent any more, not at
/// rest, qass's or left alone since the route was read, a person is typing there, or the
/// child's time to type is up.
pub(crate) fn not_now(
    now: &Now,
    tab: u32,
    generation: Option<u64>,
    is_qass: impl Fn(&str) -> bool,
) -> Option<String> {
    let Some(row) = now.rows.iter().find(|r| r.terminal == tab) else {
        return Some(format!("tab {tab} closed"));
    };
    if is_qass(row.cwd.as_deref().unwrap_or_default()) || row.qass_skip {
        return Some(format!("qass leaves tab {tab} alone"));
    }
    if generation.is_some() && row.generation != generation {
        return Some(format!("the agent in tab {tab} was started again"));
    }
    if !ready(row) {
        return Some(format!("tab {tab} is {}", row.state));
    }
    if now.typing_until.is_some_and(|until| until > now.at) {
        return Some(format!("a person is typing in tab {tab}"));
    }
    if now.late {
        return Some(format!("tab {tab} took too long to be ready"));
    }
    None
}

/// The text a routed run types: where it comes from, then the prompt and its lines. No mark in
/// front of a `/` or `!` command, which the agent must still read as one.
pub(crate) fn text(schedule: &str, prompt: &str) -> String {
    if prompt.trim_start().starts_with(['/', '!']) {
        prompt.to_string()
    } else {
        format!("[from schedule {schedule}] {prompt}")
    }
}

/// How a run sent to a tab went.
#[derive(Debug)]
pub(crate) enum Sent {
    /// Typed into the agent of `terminal` at `at` (unix seconds), and taken.
    Typed { terminal: u32, at: i64 },
    /// No tab of that name: the run starts one.
    Start,
    /// Left for the next run: the reason, and the tab.
    Busy(String, u32),
    /// Refused or failed: the reason, and the tab when there is one.
    Failed(String, Option<u32>),
}

fn agents() -> std::io::Result<Vec<AgentRow>> {
    match crate::task::ask(
        ControlRequest::ListAgents {
            id: crate::request_id("route"),
        },
        PATIENCE,
    )? {
        ControlResponse::Agents { agents, .. } => Ok(agents),
        ControlResponse::Failed { reason, .. } => Err(std::io::Error::other(reason)),
        other => Err(std::io::Error::other(format!(
            "unexpected answer: {other:?}"
        ))),
    }
}

fn list_spaces() -> std::io::Result<Vec<WorkspaceRow>> {
    match crate::task::ask(
        ControlRequest::ListWorkspaces {
            id: crate::request_id("route"),
        },
        PATIENCE,
    )? {
        ControlResponse::Workspaces { workspaces, .. } => Ok(workspaces),
        ControlResponse::Failed { reason, .. } => Err(std::io::Error::other(reason)),
        other => Err(std::io::Error::other(format!(
            "unexpected answer: {other:?}"
        ))),
    }
}

/// Whether a tab in `cwd` is qass's own: its folder is qass's.
fn is_qass(cwd: &str) -> bool {
    !cwd.is_empty()
        && qoop_runtime::paths::qass_data_dir()
            .is_some_and(|folder| crate::qass::in_folder(cwd, &folder))
}

/// Where a run for `name` would go now, for `add` and `edit` to say.
pub(crate) fn describe(name: &str, space: Option<&str>) -> std::io::Result<String> {
    let (rows, spaces) = (agents()?, list_spaces()?);
    let of = |tab: u32| rows.iter().find(|r| r.terminal == tab);
    let at = |tab: u32| {
        of(tab).map_or_else(String::new, |r| {
            let program = r.program.clone().unwrap_or_else(|| "?".into());
            format!(", {program}, {}", r.cwd.clone().unwrap_or_default())
        })
    };
    Ok(match route(&rows, &spaces, name, space, is_qass) {
        Route::Start => format!("→ {name}: no tab yet, the first run starts it"),
        Route::Wake(tab) => format!("→ {name}: tab {tab}, asleep (a run wakes it)"),
        Route::Prompt(tab, _) | Route::Busy(tab, _) => format!("→ {name}: tab {tab}{}", at(tab)),
        Route::Refuse(why) => format!("→ {name}: a run is refused now: {why}"),
    })
}

/// Look at the tab every [`POLL`] until `done` holds of its row or `until` passes.
fn poll(tab: u32, until: Instant, mut done: impl FnMut(&AgentRow) -> bool) -> Option<AgentRow> {
    loop {
        if let Ok(rows) = agents()
            && let Some(row) = rows.into_iter().find(|r| r.terminal == tab)
            && done(&row)
        {
            return Some(row);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

/// Wake the sleeping `tab` and wait until its agent is at rest; its row then, or why not.
fn wake(name: &str, tab: u32, spaces: &[WorkspaceRow], last: Instant) -> Result<AgentRow, String> {
    let workspace = spaces
        .iter()
        .find(|s| s.sleeping.iter().any(|t| t.terminal == tab))
        .map(|s| s.id);
    let left = last.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(format!("{name} did not come back from sleep in time"));
    }
    let woke = crate::task::ask(
        ControlRequest::WakeWorkspace {
            id: crate::request_id("route"),
            workspace,
            terminal: Some(tab),
        },
        left,
    )
    .map_err(|e| format!("{name} could not be woken: {e}"))?;
    match woke {
        // Nothing brought back: woken by somebody else since the listing, or not at all.
        ControlResponse::WorkspaceAwake { resumed: 0, .. } => {
            let awake = agents()
                .map_err(|e| e.to_string())?
                .iter()
                .any(|r| r.terminal == tab);
            if !awake {
                return Err(format!("{name} did not come back from sleep"));
            }
        }
        ControlResponse::WorkspaceAwake { .. } => {}
        ControlResponse::Failed { reason, .. } => {
            return Err(format!("{name} could not be woken: {reason}"));
        }
        other => return Err(format!("unexpected answer to a wake: {other:?}")),
    }
    poll(tab, last, ready).ok_or_else(|| format!("{name} did not come back from sleep in time"))
}

/// Send a run's `text` to the agent in the tab `name`, within the child's time (`start` is
/// when the child began).
pub(crate) fn send(
    name: &str,
    space: Option<&str>,
    schedule: &str,
    text: &str,
    start: Instant,
) -> Sent {
    let last = start + LAST_PASTE;
    let (rows, spaces) = match (agents(), list_spaces()) {
        (Ok(rows), Ok(spaces)) => (rows, spaces),
        (Err(e), _) | (_, Err(e)) => return Sent::Failed(e.to_string(), None),
    };
    let (tab, generation) = match route(&rows, &spaces, name, space, is_qass) {
        Route::Start => return Sent::Start,
        Route::Refuse(why) => return Sent::Failed(why, None),
        Route::Busy(tab, why) => return Sent::Busy(why, tab),
        Route::Prompt(tab, generation) => (tab, generation),
        Route::Wake(tab) => match wake(name, tab, &spaces, last) {
            Ok(row) => (tab, row.generation),
            Err(why) => return Sent::Failed(why, Some(tab)),
        },
    };
    // Read again right before typing: the tab may have closed, its agent moved on, its
    // number gone to another tab, or a person sat down. The route must be the same one.
    let (rows, spaces) = match (agents(), list_spaces()) {
        (Ok(rows), Ok(spaces)) => (rows, spaces),
        (Err(e), _) | (_, Err(e)) => return Sent::Failed(e.to_string(), Some(tab)),
    };
    match route(&rows, &spaces, name, space, is_qass) {
        Route::Prompt(t, _) if t == tab => {}
        other => return Sent::Busy(format!("{name} moved on ({other:?})"), tab),
    }
    // Not knowing whether a person is typing there is a no: the text came from outside.
    let Some(typing_until) = crate::person_known_now(tab) else {
        return Sent::Busy(
            format!("could not tell whether a person is typing in {name}"),
            tab,
        );
    };
    let now = Now {
        rows: &rows,
        typing_until,
        at: qoop_runtime::store::now(),
        late: Instant::now() >= last,
    };
    if let Some(why) = not_now(&now, tab, generation, is_qass) {
        return Sent::Busy(why, tab);
    }
    let before = rows
        .into_iter()
        .find(|r| r.terminal == tab)
        .expect("read above");
    let at = qoop_runtime::store::now();
    // Read once more between the paste and its Enter: still this agent, at rest.
    let changed = std::cell::Cell::new(false);
    let still_ok = || {
        let ok = agents().is_ok_and(|rows| {
            rows.iter()
                .find(|r| r.terminal == tab)
                .is_some_and(|r| ready(r) && r.generation == before.generation)
        });
        changed.set(!ok);
        ok
    };
    if let Err(e) = crate::paste_enter_now(tab, text.to_string(), still_ok) {
        let why = if changed.get() {
            format!(
                "{name} changed before Enter: its line in tab {tab} still holds the run's text; \
                 clear it (Ctrl-U) before pressing Enter there"
            )
        } else {
            format!("could not type into {name}: {e}")
        };
        return Sent::Failed(why, Some(tab));
    }
    qoop_runtime::paths::note_typed(tab, &format!("schedule {schedule}"), text);
    match poll(tab, Instant::now() + TAKEN_WITHIN, |row| {
        taken(&before, row, at)
    }) {
        Some(_) => Sent::Typed { terminal: tab, at },
        None => Sent::Failed(format!("{name} did not take the prompt"), Some(tab)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(terminal: u32, name: &str, state: &str) -> AgentRow {
        serde_json::from_value(serde_json::json!({
            "terminal": terminal, "workspace": 1, "name": name, "agent": true,
            "program": "claude", "state": state, "readiness": "ready", "generation": 3,
            "cwd": "/src/app",
        }))
        .expect("a row")
    }

    fn space(id: i64, name: &str, sleeping: &[(u32, &str)]) -> WorkspaceRow {
        let sleeping: Vec<serde_json::Value> = sleeping
            .iter()
            .map(|(t, title)| {
                serde_json::json!({
                    "terminal": t, "title": title, "agent": "claude", "cwd": "/src/app",
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "terminals": 0, "sleeping": sleeping,
        }))
        .expect("a space")
    }

    fn never(_: &str) -> bool {
        false
    }

    fn now(rows: &[AgentRow]) -> Now<'_> {
        Now {
            rows,
            typing_until: None,
            at: 1000,
            late: false,
        }
    }

    #[test]
    fn a_run_goes_by_the_tab_name_only() {
        let spaces = [space(1, "app", &[]), space(2, "ops", &[(9, "triage")])];
        let idle = row(4, "triage", "idle");
        assert_eq!(
            route(&[idle], &spaces[..1], "triage", None, never),
            Route::Prompt(4, Some(3))
        );
        // Asleep in another space: woken.
        assert_eq!(route(&[], &spaces, "triage", None, never), Route::Wake(9));
        // Kept to the space named.
        assert_eq!(
            route(&[], &spaces, "triage", Some("app"), never),
            Route::Start
        );
        // By name only: a tab nobody named is never a match for its program.
        let unnamed: AgentRow = serde_json::from_value(serde_json::json!({
            "terminal": 5, "workspace": 1, "agent": true, "program": "claude",
            "state": "idle", "readiness": "ready",
        }))
        .unwrap();
        assert_eq!(
            route(&[unnamed], &spaces[..1], "claude", None, never),
            Route::Start
        );
        assert_eq!(route(&[], &spaces[..1], "5", None, never), Route::Start);
    }

    #[test]
    fn a_run_waits_for_a_busy_agent_and_never_goes_where_nobody_meant() {
        let spaces = [space(1, "app", &[(9, "triage")])];
        for state in [
            "working",
            "blocked",
            "starting",
            "failed",
            "uncertain",
            "unknown",
        ] {
            assert!(
                matches!(
                    route(&[row(4, "t", state)], &spaces, "t", None, never),
                    Route::Busy(4, _)
                ),
                "{state}"
            );
        }
        let mut trust = row(4, "t", "idle");
        trust.readiness = "trust_required".into();
        assert!(matches!(
            route(&[trust], &spaces, "t", None, never),
            Route::Busy(..)
        ));
        let mut shell = row(4, "t", "idle");
        shell.agent = false;
        assert_eq!(
            route(&[shell], &spaces, "t", None, never),
            Route::Refuse("tab t has no agent running".into())
        );
        let mut skipped = row(4, "t", "idle");
        skipped.qass_skip = true;
        assert!(matches!(
            route(&[skipped], &spaces, "t", None, never),
            Route::Refuse(_)
        ));
        assert!(matches!(
            route(&[row(4, "t", "idle")], &spaces, "t", None, |_| true),
            Route::Refuse(w) if w == "tab t is qass"
        ));
        // Two of one name, awake or asleep: refused.
        assert!(matches!(
            route(&[row(4, "triage", "idle")], &spaces, "triage", None, never),
            Route::Refuse(w) if w == "2 tabs are named triage"
        ));
        // Asleep is no way round: qass's own tab, or a space qass leaves alone, is not woken.
        assert!(matches!(
            route(&[], &spaces, "triage", None, |cwd| cwd == "/src/app"),
            Route::Refuse(w) if w == "tab triage is qass"
        ));
        let mut left_alone = space(1, "app", &[(9, "triage")]);
        left_alone.qass_skip = true;
        assert!(matches!(
            route(&[], &[left_alone], "triage", None, never),
            Route::Refuse(w) if w == "qass leaves tab triage alone"
        ));
    }

    #[test]
    fn nothing_is_typed_into_an_agent_that_moved_on() {
        let rows = [row(4, "t", "idle")];
        assert_eq!(not_now(&now(&rows), 4, Some(3), never), None);
        assert!(
            not_now(&now(&rows), 4, Some(2), never).is_some(),
            "started again"
        );
        let working = [row(4, "t", "working")];
        assert!(not_now(&now(&working), 4, Some(3), never).is_some());
        assert!(not_now(&now(&rows), 5, None, never).is_some(), "closed");
        // Left alone or found to be qass since the route was read (a woken tab too).
        let mut skipped = row(4, "t", "idle");
        skipped.qass_skip = true;
        assert!(not_now(&now(&[skipped]), 4, Some(3), never).is_some());
        assert!(not_now(&now(&rows), 4, Some(3), |_| true).is_some());
        // A person typing there, until a moment still to come.
        let typing = Now {
            typing_until: Some(1005),
            ..now(&rows)
        };
        assert!(not_now(&typing, 4, Some(3), never).is_some());
        let typed = Now {
            typing_until: Some(990),
            ..now(&rows)
        };
        assert_eq!(not_now(&typed, 4, Some(3), never), None);
        // Past the child's time to type: never typed, whatever else holds.
        let late = Now {
            late: true,
            ..now(&rows)
        };
        assert!(not_now(&late, 4, Some(3), never).is_some());
    }

    #[test]
    fn a_prompt_is_taken_when_the_agent_moved_after_it() {
        let before = row(4, "t", "idle");
        let at = 1000;
        assert!(!taken(&before, &before, at), "nothing happened");
        assert!(taken(&before, &row(4, "t", "working"), at));
        let mut active = before.clone();
        active.last_active_at_unix = Some(1001);
        assert!(taken(&before, &active, at));
        let mut stopped = before.clone();
        stopped.stop = Some("1002.7".into());
        assert!(
            taken(&before, &stopped, at),
            "a turn that ended between two looks"
        );
        let mut old = before.clone();
        old.last_active_at_unix = Some(999);
        assert!(!taken(&before, &old, at));
        // A turn that ended in the same second as the paste, before it: not the prompt's.
        let mut same = before.clone();
        same.last_active_at_unix = Some(at);
        assert!(!taken(&same, &same, at));
        // A shell now, or the agent started again: not taken, whatever it did.
        let mut shell = row(4, "t", "unknown");
        shell.agent = false;
        assert!(!taken(&before, &shell, at));
        let mut again = row(4, "t", "working");
        again.generation = Some(4);
        assert!(!taken(&before, &again, at));
    }

    #[test]
    fn an_agent_behind_a_wrapper_is_not_typed_into() {
        let mut wrapped = row(4, "t", "idle");
        wrapped.behind = Some("docker".into());
        assert!(!ready(&wrapped));
        assert!(matches!(
            route(&[wrapped], &[space(1, "app", &[])], "t", None, never),
            Route::Busy(4, _)
        ));
    }

    #[test]
    fn a_routed_run_says_where_it_came_from_unless_it_is_a_command() {
        assert_eq!(text("events", "look"), "[from schedule events] look");
        assert_eq!(text("events", " /review"), " /review");
        assert_eq!(text("events", "!ls"), "!ls");
    }
}
