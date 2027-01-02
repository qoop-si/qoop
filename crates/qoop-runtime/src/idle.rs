//! Idle sleep: a space whose tabs have all been idle past a time goes to sleep by itself.
//!
//! On by default (30 minutes), and set by `[sleep] idle_minutes` (or `qass_idle_minutes`, for the tabs of
//! qass's space) in `config.toml`, which the loop reads again as it goes. Off means the task stays parked on
//! agent changes and never sets a timer: an idle daemon then pays zero wakeups for this feature,
//! which is what keeps ADR-009's macOS literal-zero-idle claim and the latency gate intact.
//!
//! Eligibility is fail closed throughout: an unknown program, a boundary identity, a setup
//! gate, a watched terminal, or a wait between tabs all veto, and a space sleeps only when
//! every one of its tabs is ready. The sleep itself is the one a person asks for, which
//! vets each tab again, process tree included, and keeps every row so the space comes
//! back as it was.

use std::collections::{BTreeMap, BTreeSet};

/// What armed the old idle reaper. No longer read; a daemon that finds it set says where
/// the setting moved.
pub const IDLE_TIMEOUT_ENV: &str = "QOOP_IDLE_TIMEOUT_MINUTES";

/// How often idle sleep looks while on: a quarter of the timeout,
/// floored at a minute and capped at five, so a 30 minute timeout wakes
/// every 5 minutes and a 1 minute trial timeout every minute.
pub fn reap_tick(timeout: std::time::Duration) -> std::time::Duration {
    let quarter = timeout.as_secs().div_ceil(4).max(1);
    std::time::Duration::from_secs(quarter.clamp(60, 300))
}

/// Minutes a tab waits before it sleeps by itself: qass's own number for the tab in qass's
/// space (`None` follows the general one), the general one for every other. `0` is never.
pub fn minutes_for(in_qass: bool, idle: u64, qass: Option<u64>) -> u64 {
    if in_qass { qass.unwrap_or(idle) } else { idle }
}

/// Shells a person sits in, by basename, lowercase.
///
/// Compared against what `identify()` returns, which is already the name a
/// person would say rather than the runtime underneath it. Anything not on
/// this list and not a known agent is a task holding the tab.
pub const SHELL_PROGRAMS: &[&str] = &[
    "sh",
    "dash",
    "bash",
    "zsh",
    "fish",
    "nu",
    "powershell",
    "pwsh",
    "cmd",
];

/// Whether a program name is a plain interactive shell.
pub fn is_shell_program(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    SHELL_PROGRAMS.contains(&base.as_str())
}

/// What the foreground of a terminal holds, for the reap decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundKind {
    /// No process: exited, settled to idle.
    Absent,
    /// A plain shell at its prompt.
    Shell,
    /// A known agent binary.
    Agent,
    /// Anything else: a build, a sleep, an unreadable wrapper. Vetoes.
    Other,
}

/// Whether a foreground process is qoop's own board page, `qoop task board --page`: the pane
/// above qass in its tab. It keeps nothing a sleep would lose (the board is in the daemon's
/// own record), so it sleeps like a shell at its prompt; the wake types it again (`restore_rows`).
pub fn board_page(argv: &[String]) -> bool {
    match argv {
        [program, rest @ ..] => {
            std::path::Path::new(program).file_name() == Some(std::ffi::OsStr::new("qoop"))
                && rest == ["task", "board", "--page"]
        }
        [] => false,
    }
}

/// The name of the pane `qoop qass` shows the board in, above qass in its tab.
pub const BOARD_PANE: &str = "board";

/// Whether qass's terminal `qass` has the board in its tab: a pane named [`BOARD_PANE`] among
/// `tree`, the rows of the panes of the tab it is in, whatever runs in that pane now. qass is
/// found by its folder, never by a pane's place, and another pane is left alone. A board pane
/// that came back as a shell gets its page from the wake that brought it back (`restore_rows`),
/// the one place that types it, so it is never typed twice.
pub fn has_board<'a>(
    tree: impl IntoIterator<Item = &'a crate::control::AgentRow>,
    qass: u32,
) -> bool {
    tree.into_iter()
        .any(|r| r.terminal != qass && r.name.as_deref() == Some(BOARD_PANE))
}

/// A board pane in qass's space left behind in another tab: qass's tab closed and the board
/// stayed, or qass's agent ended and its pane stayed beside the board as a shell. The next
/// start puts that one beside the new qass rather than opening a second board. A board in a
/// tab with a live agent is left alone.
pub fn left_board(
    rows: &[crate::control::AgentRow],
    trees: &[crate::control::Pane],
    qass: u32,
) -> Option<u32> {
    let space = rows.iter().find(|r| r.terminal == qass)?.workspace;
    rows.iter()
        .filter(|r| {
            r.terminal != qass && r.workspace == space && r.name.as_deref() == Some(BOARD_PANE)
        })
        .map(|r| r.terminal)
        .find(|t| {
            let tab = trees
                .iter()
                .map(|tree| tree.leaves())
                .find(|leaves| leaves.contains(t))
                .unwrap_or_else(|| vec![*t]);
            !tab.contains(&qass) && !rows.iter().any(|r| r.agent && tab.contains(&r.terminal))
        })
}

/// [`board_page`], for the process in front of the terminal `master`, run by this very
/// binary: a script that only calls itself `qoop` is no page of ours, and keeps its tab awake.
pub fn shows_board(master: std::os::fd::RawFd) -> bool {
    let Some(leader) = qoop_pty::sys::foreground_leader(master) else {
        return false;
    };
    let ours = std::env::current_exe()
        .ok()
        .zip(qoop_pty::sys::program_of(leader));
    ours.is_some_and(|(me, program)| same_file(&me, std::path::Path::new(&program)))
        && board_page(&qoop_pty::sys::argv_of(leader))
}

/// Whether two paths name one file, links followed.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Classify a foreground program for the reap decision.
///
/// `agent` is the bit carried on the identity, decided where the argv was read: the name
/// alone cannot say, because `pi` is an agent under node and a stranger's tool as its own
/// executable, and a tool read as an agent is a terminal the reaper may close.
pub fn classify_program(program: Option<&str>, agent: bool) -> ForegroundKind {
    match program {
        None => ForegroundKind::Absent,
        Some(name) if is_shell_program(name) => ForegroundKind::Shell,
        Some(_) if agent => ForegroundKind::Agent,
        Some(_) => ForegroundKind::Other,
    }
}

/// How long after its last activity a finished agent nobody has looked at yet (news to an
/// interface) is kept from idle sleep.
pub const NEWS_HOLD_SECS: i64 = 24 * 3600;

/// Whether a terminal may be reaped. Pure, table-tested.
///
/// Fail closed: only `Idle`/`Done` with an absent, shell or agent foreground
/// (plus `Unknown` with an absent or shell foreground: a shell that never
/// produced an accepted observation sits at `Unknown` forever, and excluding
/// it would make every plain shell tab immortal) may close. `Failed` is
/// excluded: closing it destroys the error text a person needs to read, and
/// `forget()` drops the focus log with it. A setup gate, a boundary
/// identity, a live watcher, or idleness below the timeout all veto;
/// idleness exactly at the timeout is eligible.
pub fn eligible_for_reap(
    state: qoop_domain::AgentRuntimeState,
    foreground: ForegroundKind,
    boundary: bool,
    setup_gate: bool,
    watched: bool,
    idle_secs: i64,
    timeout_secs: i64,
) -> bool {
    use qoop_domain::AgentRuntimeState as S;
    if boundary || setup_gate || watched {
        return false;
    }
    if idle_secs < timeout_secs {
        return false;
    }
    match state {
        S::Idle | S::Done => matches!(
            foreground,
            ForegroundKind::Absent | ForegroundKind::Shell | ForegroundKind::Agent
        ),
        // A shell at its prompt that nothing ever observed: the only
        // `Unknown` that may close. An unknown agent-shaped or
        // task-shaped foreground stays.
        S::Unknown => matches!(foreground, ForegroundKind::Absent | ForegroundKind::Shell),
        S::Starting | S::Working | S::Blocked | S::Failed | S::Uncertain => false,
    }
}

/// Whether the terminal's foreground group holds a task the snapshot cannot
/// see: a `cargo`, `sleep` or `python` in front, which a snapshot taken before
/// it started, or one a silent command never refreshed, still reports as the
/// shell.
///
/// Every process of the group is judged the same way, its leader included. A
/// shell with job control (every tab's, started `-i`) gives each command it
/// runs a group of its own, so `sleep 75` typed at the prompt is that group's
/// leader and its only member: skipping the leader read it as nothing.
/// Measured on a Linux remote, where the snapshot stayed `bash, idle` and a
/// move went ahead under a running `sleep`. A shell at its prompt leads the
/// foreground group itself and reads as no task, and so does a known agent.
///
/// Runs only on reap candidates once per reap tick, never on the hot path.
/// `true` means veto. Fail closed: an unreadable process vetoes (it only
/// skips one round; the next tick retries), while no foreground group at
/// all means nothing to protect. Backgrounded (`&`) jobs outside the
/// foreground group are NOT seen here, which is a stated residual of v1.
pub fn group_holds_task(master: std::os::fd::RawFd) -> bool {
    let Some(leader) = qoop_pty::sys::foreground_leader(master) else {
        return false;
    };
    let members = qoop_pty::sys::group_members(qoop_pty::Pgid(leader.0));
    for member in members {
        let program_path: Option<String> = qoop_pty::sys::program_of(member);
        let Some(path) = program_path else {
            return true;
        };
        let argv = qoop_pty::sys::argv_of(member);
        let program = qoop_domain::program::identify(&path, &argv);
        if program.agent {
            continue;
        }
        if is_shell_program(&program.name) {
            continue;
        }
        return true;
    }
    false
}

/// The server opencode 2 starts under a client run with `--standalone` (`opencode serve
/// --stdio`): it talks to its client over a pipe, is off the terminal, and ends with the client
/// (measured: killing the client ends it), so a sleep that ends the client loses nothing.
pub fn is_stdio_server(argv: &[String]) -> bool {
    let opencode = argv
        .first()
        .is_some_and(|a| a.rsplit('/').next() == Some("opencode"));
    opencode && argv.get(1).is_some_and(|a| a == "serve") && argv.iter().any(|a| a == "--stdio")
}

/// Codex's shared app-server daemon (`codex app-server --managed-daemon` and its
/// `app-server daemon pid-update-loop`): the first TUI starts it off the terminal and it
/// outlives that TUI, serving every codex tab (measured, 0.167). No job of the tab that
/// started it, so it holds no sleep, and a sleep by hand must not end it with the other tabs'
/// background terminals under it.
pub fn is_codex_daemon(argv: &[String]) -> bool {
    let codex = argv
        .first()
        .is_some_and(|a| a.rsplit('/').next() == Some("codex"));
    // A person's own `codex app-server --listen ...` is a job like any other.
    codex
        && argv.get(1).is_some_and(|a| a == "app-server")
        && (argv.iter().any(|a| a == "--managed-daemon")
            || argv.get(2).is_some_and(|a| a == "daemon"))
}

/// What only an agent's screen shows running that putting its tab to sleep would lose, as the
/// reason it stays awake. A sub-agent is no process and ends with the tab, so a sleep a person
/// asked for (`end_jobs`) may end it. Codex's background terminals run under its shared daemon,
/// outside the tab's tree: ending the tab leaves them running (measured, 0.167: a `sleep 900`
/// outlived its TUI) and no sleep can reach them, so they hold a person's sleep too. Other
/// agents' shells are in the tab's tree, where [`sleep_blockers`] judges them.
pub fn screen_holds_sleep(
    program: &str,
    agents: usize,
    tasks: usize,
    end_jobs: bool,
) -> Option<String> {
    if program == "codex" && tasks > 0 {
        let (s, it) = if tasks == 1 {
            ("", "it")
        } else {
            ("s", "them")
        };
        return Some(format!(
            "codex has {tasks} background terminal{s} running (`/stop` in codex ends {it})"
        ));
    }
    (agents > 0 && !end_jobs).then(|| format!("{program} has {agents} background agents running"))
}

/// What in a terminal's process tree would outlive, or be lost to, putting it to sleep.
///
/// Walked from the terminal's leader by parent. Two kinds block, named by program:
/// a descendant that is no longer on the terminal (`setsid`, the way Claude Code starts a
/// background shell), which teardown cannot reach, so the space would be called asleep
/// while it still ran; and a group the shell started that is neither its own nor the
/// foreground's (`postgres &`), a job that would end without coming back. Everything under
/// the foreground that is still on the terminal is the program's own, MCP servers in groups
/// of their own included (measured under codex): teardown ends them and the program starts
/// them again when it resumes. A process that says it may be lost (`sleep_safe`: the
/// `QOOP_SLEEP_SAFE=1` mark on its command line, which a watcher that ends with its agent
/// carries) blocks nothing, nor does anything under it. Pure, so the measured trees are its
/// tests.
pub fn sleep_blockers(
    table: &[qoop_pty::sys::ProcRow],
    leader: i32,
    foreground: Option<i32>,
    tty: u64,
    sleep_safe: &dyn Fn(i32) -> bool,
) -> Vec<String> {
    let mut names: Vec<String> = blocker_rows(table, leader, foreground, tty, sleep_safe)
        .into_iter()
        .map(|row| row.name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The processes [`sleep_blockers`] names, one row each, before anything under them.
pub fn blocker_rows<'a>(
    table: &'a [qoop_pty::sys::ProcRow],
    leader: i32,
    foreground: Option<i32>,
    tty: u64,
    sleep_safe: &dyn Fn(i32) -> bool,
) -> Vec<&'a qoop_pty::sys::ProcRow> {
    let mut children: BTreeMap<i32, Vec<&qoop_pty::sys::ProcRow>> = BTreeMap::new();
    for row in table {
        children.entry(row.ppid).or_default().push(row);
    }
    let shell_group = table
        .iter()
        .find(|r| r.pid == leader)
        .map_or(leader, |r| r.pgid);
    let mut blockers = Vec::new();
    // (pid, whether it is under the foreground program)
    let mut stack = vec![(leader, false)];
    while let Some((pid, under_foreground)) = stack.pop() {
        for child in children.get(&pid).map(Vec::as_slice).unwrap_or_default() {
            let foreground_here =
                under_foreground || (Some(child.pgid) == foreground && child.pgid != shell_group);
            if child.tty != Some(tty) || (!foreground_here && child.pgid != shell_group) {
                if !sleep_safe(child.pid) {
                    blockers.push(*child);
                }
                continue;
            }
            stack.push((child.pid, foreground_here));
        }
    }
    blockers
}

/// `roots` and everything under them by parent, each once: the processes a manual sleep ends
/// when it ends a tab's background jobs. Walks parents only, so nothing that is not a
/// descendant of a root is ever named. Pure.
pub fn with_descendants(
    table: &[qoop_pty::sys::ProcRow],
    roots: &[&qoop_pty::sys::ProcRow],
) -> Vec<qoop_pty::sys::ProcRow> {
    let mut out: Vec<qoop_pty::sys::ProcRow> = Vec::new();
    let mut stack: Vec<i32> = roots.iter().map(|r| r.pid).collect();
    while let Some(pid) = stack.pop() {
        if out.iter().any(|r| r.pid == pid) {
            continue;
        }
        if let Some(row) = table.iter().find(|r| r.pid == pid) {
            out.push(row.clone());
            stack.extend(table.iter().filter(|r| r.ppid == pid).map(|r| r.pid));
        }
    }
    out
}

/// How many background agents Claude Code is running inside this screen's tab.
///
/// A subagent lives in Claude's own process, so `sleep_blockers` never sees it, and with the
/// main turn over the tab reads idle: a sleep would end the agent's work with it. Claude
/// draws a panel below the prompt box while any exist: a footer line that ends
/// `↓ to manage` (`↓ to resume subagent` once one is stopped, `enter to view tasks` while the
/// person is in the panel, `↑/↓ to select` or `enter to view · x to stop` from 2.1.351 with the
/// selected row starting `❯ `, cut to `…` in a narrow tab), then the lead's own row
/// (`⏺ main`), then one `◯` row per agent. With only a workflow running the lead row is
/// left out. A running agent's row has its counter (`4s · ↓ 35.8k tokens`), last or
/// followed by a note (`· ⚠ Large workflow`); a finished
/// teammate that stays listed says `idle` instead and holds nothing. A workflow row may have
/// no counter at all: the hook counts that one (see `TerminalAgent::subagents`). The shell
/// and monitor counts in the footer are left out on purpose: they are processes, judged by
/// `sleep_blockers`, which lets a `QOOP_SLEEP_SAFE` watcher go. The footer and the glyph are
/// required, and the lead row unless every row below the footer is a `◯` row, so a panel
/// quoted in an answer (a `qoop read` of another tab, with the real prompt and footer below
/// it) is not mistaken for one; a cut footer is only taken with the lead row under it.
/// Measured on Claude Code 2.1.284, 2.1.346 and 2.1.351. Pure, so the measured screens are its tests.
pub fn running_background_agents(screen: &[String]) -> usize {
    background_agent_rows(screen)
        .into_iter()
        .filter(|row| {
            !agent_row_stopped(row)
                && row.split(" · ").any(|segment| segment.ends_with(" tokens"))
                && (row.contains(" · ↑ ") || row.contains(" · ↓ "))
        })
        .count()
}

/// How many background agents Claude Code's panel lists as stopped. From 2.1.349 Ctrl+C at an
/// idle prompt stops them but keeps their rows so they can be resumed (`↓ to resume subagent`,
/// a row `◯ general-purpose  <desc> stopped · 42s · ↓ 31.9k tokens`), and fires no hook: no
/// `SubagentStop`, no `Stop`. So their ids would stay in the hook set until the next turn
/// ends; this count is what ends them (see `AgentRegistry::note_background`). Measured on
/// 2.1.351.
pub fn stopped_background_agents(screen: &[String]) -> usize {
    background_agent_rows(screen)
        .into_iter()
        .filter(|row| agent_row_stopped(row))
        .count()
}

/// A panel row whose state, the end of its first part, is `stopped`; a running row's first
/// part ends with its counter's time instead.
fn agent_row_stopped(row: &str) -> bool {
    let mut parts = row.split(" · ");
    let head = parts.next().unwrap_or_default();
    // The time is a part of its own after `stopped` (`42s`, `1m 5s`), so a description that
    // says `stopped ·` before a running row's own time is no stopped row.
    let time = parts.next().unwrap_or_default().trim();
    head.trim_end().ends_with(" stopped")
        && !time.is_empty()
        && time.split(' ').all(|word| {
            // `42s`, `1m 5s`, or a workflow's `6m53s`.
            word.starts_with(|c: char| c.is_ascii_digit())
                && word.ends_with(['s', 'm', 'h', 'd'])
                && word
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b's' | b'm' | b'h' | b'd'))
        })
}

/// The `◯` rows of Claude Code's background panel, none when the screen has no panel (see
/// `running_background_agents`).
fn background_agent_rows(screen: &[String]) -> Vec<&str> {
    let whole = |row: &String| {
        let row = row.trim_end();
        row.ends_with("↓ to manage")
            || row.ends_with("↓ to resume subagent")
            || row.ends_with("enter to view tasks")
            // A row selected (2.1.351): the whole footer is `↑/↓ to select` on the lead row,
            // `enter to view · x to stop` on an agent's.
            || row.trim_start() == "↑/↓ to select"
            || row.ends_with("enter to view · x to stop")
    };
    // A footer cut in a narrow tab, which a panel row cut the same way is not.
    let cut = |row: &String| {
        let row = row.trim().trim_start_matches("❯ ");
        row.ends_with('…') && row.contains(" · ") && !row.starts_with(['◯', '⏺', '●'])
    };
    let (footer, was_cut) = match screen.iter().rposition(whole) {
        Some(at) => (at, false),
        None => match screen.iter().rposition(cut) {
            Some(at) => (at, true),
            None => return Vec::new(),
        },
    };
    let rows: Vec<&str> = screen[footer + 1..]
        .iter()
        // The selected row starts `❯ ` (2.1.351).
        .map(|row| row.trim().trim_start_matches("❯ "))
        .filter(|row| !row.is_empty())
        .collect();
    // Claude Code draws its record mark `⏺` on macOS and `●` elsewhere (seen on Linux).
    let lead = rows
        .first()
        .is_some_and(|lead| lead.starts_with(['⏺', '●']));
    if !lead && (was_cut || !rows.iter().all(|row| row.starts_with('◯'))) {
        return Vec::new();
    }
    rows.into_iter()
        .filter(|row| row.starts_with('◯'))
        .collect()
}

/// What opencode says it runs in this tab: its sub-agents, then its background shells,
/// scripts and image and video jobs. Its prompt footer, the last row with anything on it,
/// holds a group like `↓ 2 subagents · 1 shell · 17.0K (8%)` while any child session or
/// shell runs, in its turn or in the background, and two spaces part the group from the rest
/// of the row. Only an item of that row that ends the count's way is read, so the same words
/// in an answer above the footer say nothing. Measured on opencode 2.0.27 and 2.3.0; 2.4.0
/// adds `N scripts` (from its source), 2.6.0 `N images` and `N videos` (measured). Pure, so
/// the measured screens are its tests.
pub fn running_opencode_work(screen: &[String]) -> (usize, usize) {
    let Some(footer) = screen.iter().rev().find(|row| !row.trim().is_empty()) else {
        return (0, 0);
    };
    let (mut agents, mut tasks) = (0, 0);
    for item in footer.split("  ").flat_map(|segment| segment.split(" · ")) {
        let mut words = item.split_whitespace().rev();
        let (Some(kind), Some(count)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(count) = count.parse::<usize>() else {
            continue;
        };
        match kind.trim_end_matches('s') {
            "subagent" => agents += count,
            "shell" | "script" | "image" | "video" => tasks += count,
            _ => {}
        }
    }
    (agents, tasks)
}

/// How many background terminals Codex says it is running in this tab: the row
/// `1 background terminal running · /ps to view · /stop to close`, its own above the composer
/// once the turn is over, the tail of the status row in a turn. Measured on codex 0.167.0.
/// Read only from that row: a row whose next non-empty row starts `›` (the composer; a
/// popup's rows come under it). A live turn always ends with its `Worked for` separator, so
/// the same words in a reply never sit on the composer, and in the person's draft they are
/// under it. Pure, so the measured screens are its tests.
// ponytail: a queued message's preview sits between the status row and the composer, so a
// turn with one queued reads no terminals until it ends (it reads working then anyway).
pub fn running_codex_terminals(screen: &[String]) -> usize {
    let rows: Vec<&String> = screen.iter().filter(|row| !row.trim().is_empty()).collect();
    rows.windows(2)
        .rev()
        .filter(|pair| pair[1].starts_with('›'))
        .map(|pair| {
            last_count(std::slice::from_ref(pair[0]), |kind| {
                matches!(
                    kind,
                    "background terminal running" | "background terminals running"
                )
            })
        })
        .find(|count| *count > 0)
        .unwrap_or(0)
}

/// How many background shells Gemini CLI says it is running in this tab: the context summary
/// row above the input box ends `· 2 Background processes`. From the source of 0.63.0 and
/// 0.73.0 (`ContextSummaryDisplay.tsx`), not yet measured on a screen.
pub fn running_gemini_processes(screen: &[String]) -> usize {
    last_count(screen, |kind| {
        matches!(kind, "Background process" | "Background processes")
    })
}

/// The count of the lowest row holding a ` · ` segment `N <kind>` that `kind` takes: the
/// agent's own line sits under any answer that quotes it.
fn last_count(screen: &[String], kind: impl Fn(&str) -> bool) -> usize {
    screen
        .iter()
        .rev()
        .find_map(|row| {
            row.split(" · ").find_map(|segment| {
                let (count, rest) = segment.trim().split_once(' ')?;
                kind(rest).then(|| count.parse::<usize>().ok()).flatten()
            })
        })
        .unwrap_or(0)
}

/// How many background shells, monitors, MCP tasks and generic background tasks (`3 background
/// tasks`) Claude Code says it is running in this tab, its sub-agents' own included, the
/// sub-agents themselves not.
///
/// The footer under the prompt box counts them while any exist, the kinds in one segment
/// joined by commas (`⏵⏵ bypass permissions on · 2 shells, 1 monitor · ← 5 agents`; up to
/// 2.1.284 each kind was a segment of its own), and that is Claude's own claim, which is why it is read
/// and the process tree is not: a background shell is a `setsid` process nobody can tell from
/// a stale one by name, and the tree walk is a sleep-time cost. Only the rows under the last
/// rule are read, so a footer quoted in an answer above the box says nothing. With a custom
/// status line those rows are the status line first and the footer after it, so the footer is
/// the row that starts with its mode mark, and without one the first row. The turn
/// summary (`done 4:20 AM · 1 shell still running`) is left out on purpose: it stays in the
/// transcript after the shell ends. `← N agents` is left out too, it counts teammates that
/// are listed and not only running (see `running_background_agents`), and so are workflows,
/// which their panel row and the hook count as sub-agents.
/// Measured on Claude Code 2.1.284 and 2.1.346. Antigravity CLI's status line, also the first
/// line under its last rule, counts its background work as `1 task(s)` (measured on 1.6.1 with
/// a command it moved there); it wakes itself when one ends, so the tab is not done meanwhile.
/// Pure, so the measured screens are its tests.
pub fn running_background_tasks(screen: &[String]) -> usize {
    // ponytail: with no rule on screen the region is the whole screen, so a plain shell
    // whose first line reads `2 shells, 1 monitor` would count; the count only ever
    // decorates an idle row.
    let region = qoop_detect::Region::AfterLastHorizontalRule.view(
        screen,
        &qoop_detect::OscContext { title: "" },
        false,
    );
    let mut rows = region.lines.iter().filter(|row| !row.trim().is_empty());
    let marked = rows
        .clone()
        .find(|row| row.trim_start().starts_with(['⏵', '⏸']));
    let Some(footer) = marked.or_else(|| rows.next()) else {
        return 0;
    };
    footer
        .split(" · ")
        .flat_map(|segment| segment.split(", "))
        .filter_map(|item| {
            let (count, kind) = item.trim().split_once(' ')?;
            let count = count.parse::<usize>().ok()?;
            match kind.trim_end_matches('s') {
                "shell" | "monitor" | "MCP task" | "Artifact comment monitor" | "task(s)" => {
                    Some(count)
                }
                // Claude's word for a mix with sub-agents in it: its number holds the running
                // ones, which the panel and the hooks count (measured on 2.1.354).
                "background task" => Some(count.saturating_sub(running_background_agents(screen))),
                _ => None,
            }
        })
        .sum()
}

/// Whether input from this sender counts as live traffic.
///
/// Restore replay arrives as `Input` from `qoop-restore`: transcript bytes
/// re-typed after a restart, not a person doing something. Stamping it
/// would hand every restored tab a fresh full timeout on every restart.
pub fn is_live_input(from: &str) -> bool {
    from != "qoop-restore"
}

/// Apply waiter→target edges to a snapshot eligibility map.
///
/// `eligible` is the pure per-stream verdict at pass start, before any
/// reap in the pass runs: evaluating against the snapshot keeps the
/// outcome independent of pass order. A waiter is vetoed while its target
/// is tracked and staying awake this pass, whether for its own reasons or
/// because it waits on someone busy in turn: vetoes run to a fixed point,
/// so the head of a chain `A -> B -> C` stays while `C` works. Both idle
/// together sleep together, cycles included; a target that is gone vetoes
/// nothing, because nothing is being waited on any more.
///
/// The waiter's own activity since asking does not end the wait: an agent
/// always renders after its `qoop send/prompt` returns, so that clock moves
/// past the ask in every real delegation. The edge ends when the target is
/// reaped or closed, when the waiter asks someone else (the edge moves), or
/// at the edge TTL.
///
/// ponytail: "staying awake" is any reason the target is not reapable,
/// including a person watching it, so a waiter on a tab someone keeps open
/// on screen stays up to the edge TTL. Split busy from watched if that
/// ever costs real memory.
pub fn apply_edge_vetoes(
    eligible: &BTreeMap<u32, bool>,
    edges: &[(u32, u32)],
) -> BTreeMap<u32, bool> {
    let mut out = eligible.clone();
    // Vetoes only ever turn true into false, so this ends within one round
    // per edge, and the fixed point does not depend on edge order.
    loop {
        let mut changed = false;
        for (waiter, target) in edges {
            // The target stays awake: the wait is alive, the waiter stays.
            // Reapable target: both sleep together. Absent target: gone,
            // and a wait on nothing is not a wait.
            if out.get(waiter).copied().unwrap_or(false) && out.get(target).is_some_and(|e| !e) {
                out.insert(*waiter, false);
                changed = true;
            }
        }
        if !changed {
            return out;
        }
    }
}

/// The wait that keeps a person's sleep of `sleeping` from going ahead, if any: a tab in
/// that set waiting on one that stays awake. The same rule as [`apply_edge_vetoes`]: only
/// the waiter is held, never the tab it waits on, which can be slept and woken again; and a
/// waiter sleeping together with its target, or after it, cuts nothing.
pub fn holding_wait(
    edges: &[(u32, u32)],
    sleeping: &[u32],
    asleep: impl Fn(u32) -> bool,
) -> Option<(u32, u32)> {
    edges.iter().copied().find(|(waiter, target)| {
        sleeping.contains(waiter) && !sleeping.contains(target) && !asleep(*target)
    })
}

/// Per-terminal watcher refcounts: how many live connections hold a render
/// subscription on each terminal.
///
/// The reaper skips watched terminals: closing a tab somebody is looking at
/// is the one outcome this feature must never produce. Counts, not flags,
/// because two connections may watch the same tab.
///
/// Entries for closed terminals are removed on unsubscribe and disconnect,
/// which always follow a close for a watched tab. A number does come back
/// within a run (a woken space keeps its tabs' numbers), so a subscription
/// made for an earlier life is dropped, count and all, when the same
/// connection subscribes to the new one.
#[derive(Clone, Default, Debug)]
pub struct WatchCounts {
    inner: std::sync::Arc<std::sync::Mutex<BTreeMap<u32, usize>>>,
    /// When each terminal's last watcher left, unix seconds: a tab read until a moment ago
    /// has been idle for that moment, not for as long as its agent has.
    left: std::sync::Arc<std::sync::Mutex<BTreeMap<u32, i64>>>,
}

impl WatchCounts {
    /// One more connection watches this terminal.
    pub fn watch(&self, stream: u32) {
        *self.inner.lock().unwrap().entry(stream).or_default() += 1;
    }

    /// One connection stopped watching. Counts saturate at zero rather than
    /// underflow: an unbalanced call must not poison every later decision.
    pub fn unwatch(&self, stream: u32) {
        let mut held = self.inner.lock().unwrap();
        match held.get_mut(&stream) {
            Some(count) if *count > 1 => *count -= 1,
            Some(_) => {
                held.remove(&stream);
                self.left
                    .lock()
                    .unwrap()
                    .insert(stream, crate::agents::now_unix());
            }
            None => {}
        }
    }

    /// When the last watcher of this terminal left, if one ever did.
    pub fn left_at(&self, stream: u32) -> Option<i64> {
        self.left.lock().unwrap().get(&stream).copied()
    }

    /// Forget every subscription one connection held, on disconnect.
    pub fn unwatch_all(&self, streams: &BTreeSet<u32>) {
        for stream in streams {
            self.unwatch(*stream);
        }
    }

    /// Whether anybody currently watches this terminal.
    pub fn watched(&self, stream: u32) -> bool {
        self.inner
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|count| *count > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qoop_domain::AgentRuntimeState as S;

    #[test]
    fn only_qoops_own_board_page_is_the_board() {
        let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert!(board_page(&argv(&[
            "/Users/me/.local/bin/qoop",
            "task",
            "board",
            "--page"
        ])));
        assert!(board_page(&argv(&["qoop", "task", "board", "--page"])));
        for not in [
            &["qoop", "task", "board"][..],
            &["qoop", "task", "board", "--page", "x"],
            &["notqoop", "task", "board", "--page"],
            &["sh", "-c", "qoop task board --page"],
            &[],
        ] {
            assert!(!board_page(&argv(not)), "{not:?}");
        }
    }

    /// The board is the pane named so beside qass, wherever it sits in the tab and whatever
    /// runs in it: a board pane at a shell is left for the wake to type into, never typed
    /// into here, and a pane already running the page is never typed into.
    #[test]
    fn qass_has_its_board_by_the_panes_name_alone() {
        let row = |terminal: u32, name: Option<&str>, program: Option<&str>| {
            serde_json::from_value::<crate::control::AgentRow>(serde_json::json!({
                "terminal": terminal, "workspace": 1, "name": name, "program": program,
                "behind": null, "state": "idle", "generation": null,
            }))
            .unwrap()
        };
        let qass = 7;
        let me = row(7, Some("qass"), Some("claude"));
        assert!(!has_board([], qass));
        assert!(!has_board([&me], qass), "qass alone in its tab");
        let notes = row(8, Some("notes"), Some("zsh"));
        assert!(!has_board([&notes, &me], qass), "another pane is no board");
        let named_qass = row(7, Some(BOARD_PANE), Some("claude"));
        assert!(
            !has_board([&named_qass], qass),
            "qass itself is never its board"
        );
        for program in [Some("qoop"), Some("zsh"), None] {
            let board = row(9, Some(BOARD_PANE), program);
            assert!(has_board([&board, &me], qass), "{program:?}");
            assert!(
                has_board([&notes, &me, &board], qass),
                "anywhere: {program:?}"
            );
        }
    }

    /// qass's tab closed and its board stayed, alone or beside a shell that was qass's agent:
    /// the next start takes that board back, never a second one; a board in a tab with a live
    /// agent, or in another space, is not it.
    #[test]
    fn a_board_left_behind_is_taken_back() {
        use crate::control::Pane;
        let agent_row = |terminal: u32, workspace: i64, name: &str, agent: bool| {
            serde_json::from_value::<crate::control::AgentRow>(serde_json::json!({
                "terminal": terminal, "workspace": workspace, "name": name,
                "program": "qoop", "agent": agent, "behind": null, "state": "idle", "generation": null,
            }))
            .unwrap()
        };
        let row =
            |terminal: u32, workspace: i64, name: &str| agent_row(terminal, workspace, name, false);
        let leaf = |terminal| Pane::Leaf { terminal };
        let pair = |a, b| Pane::Split {
            dir: crate::control::SplitDir::V,
            permille: 500,
            questions: 0,
            first: Box::new(leaf(a)),
            second: Box::new(leaf(b)),
        };
        let qass = row(20, 3, "qass");
        let left = row(9, 3, BOARD_PANE);
        assert_eq!(left_board(&[qass.clone(), left.clone()], &[], 20), Some(9));
        assert_eq!(
            left_board(&[qass.clone(), left.clone()], &[leaf(9)], 20),
            Some(9),
            "a tab of its own"
        );
        let shell = row(11, 3, "qass");
        assert_eq!(
            left_board(&[qass.clone(), left.clone(), shell], &[pair(9, 11)], 20),
            Some(9),
            "it shares a tab with qass's ended agent"
        );
        let live = agent_row(11, 3, "work", true);
        assert_eq!(
            left_board(&[qass.clone(), left.clone(), live], &[pair(9, 11)], 20),
            None,
            "it shares a tab with a live agent"
        );
        let elsewhere = row(9, 4, BOARD_PANE);
        assert_eq!(left_board(&[qass.clone(), elsewhere], &[], 20), None);
        assert_eq!(left_board(&[left], &[], 20), None, "no qass listed");
    }

    #[test]
    fn the_tick_is_a_quarter_of_the_timeout_within_a_minute_and_five() {
        // The trial timeout ticks every minute; the recommended one every five.
        assert_eq!(
            reap_tick(std::time::Duration::from_secs(60)),
            std::time::Duration::from_secs(60)
        );
        assert_eq!(
            reap_tick(std::time::Duration::from_secs(1800)),
            std::time::Duration::from_secs(300)
        );
        assert_eq!(
            reap_tick(std::time::Duration::from_secs(3600 * 4)),
            std::time::Duration::from_secs(300),
            "long timeouts cap at five minutes"
        );
    }

    #[test]
    fn shells_are_shells_and_tasks_are_not() {
        for shell in ["sh", "bash", "zsh", "fish", "/bin/zsh", "nu", "pwsh"] {
            assert!(is_shell_program(shell), "{shell}");
        }
        for task in [
            "claude", "cargo", "sleep", "python3", "node", "docker", "tail", "watch",
        ] {
            assert!(!is_shell_program(task), "{task}");
        }
        assert_eq!(classify_program(None, false), ForegroundKind::Absent);
        assert_eq!(classify_program(Some("zsh"), false), ForegroundKind::Shell);
        assert_eq!(
            classify_program(Some("claude"), true),
            ForegroundKind::Agent
        );
        assert_eq!(
            classify_program(Some("cargo"), false),
            ForegroundKind::Other
        );
        // The carried bit decides, not the name: `pi` as its own executable is somebody
        // else's tool and vetoes, `pi` under node is the agent.
        assert_eq!(classify_program(Some("pi"), false), ForegroundKind::Other);
        assert_eq!(classify_program(Some("pi"), true), ForegroundKind::Agent);
    }

    /// The eligibility table: every state against every foreground, plus
    /// every veto. `Failed` never closes; `Unknown` closes only for a shell
    /// or an exited tab; the timeout boundary is inclusive.
    #[test]
    fn only_idle_done_and_unknown_shells_past_the_timeout_close() {
        let t = 1800;
        // Idle and done close with an exited, shell or idle-agent foreground.
        for state in [S::Idle, S::Done] {
            for fg in [
                ForegroundKind::Absent,
                ForegroundKind::Shell,
                ForegroundKind::Agent,
            ] {
                assert!(
                    eligible_for_reap(state, fg, false, false, false, t, t),
                    "{state:?} + {fg:?} at the boundary closes"
                );
                assert!(
                    !eligible_for_reap(state, fg, false, false, false, t - 1, t),
                    "{state:?} + {fg:?} a second early stays"
                );
            }
            // A task in the foreground vetoes even a finished agent.
            assert!(!eligible_for_reap(
                state,
                ForegroundKind::Other,
                false,
                false,
                false,
                t * 10,
                t
            ));
        }
        // Unknown closes only for shells and exited tabs: otherwise plain
        // shell tabs, which nothing ever observes, would live forever.
        assert!(eligible_for_reap(
            S::Unknown,
            ForegroundKind::Shell,
            false,
            false,
            false,
            t,
            t
        ));
        assert!(eligible_for_reap(
            S::Unknown,
            ForegroundKind::Absent,
            false,
            false,
            false,
            t,
            t
        ));
        assert!(!eligible_for_reap(
            S::Unknown,
            ForegroundKind::Agent,
            false,
            false,
            false,
            t * 10,
            t
        ));
        assert!(!eligible_for_reap(
            S::Unknown,
            ForegroundKind::Other,
            false,
            false,
            false,
            t * 10,
            t
        ));
        // Every other state never closes, however idle.
        for state in [S::Starting, S::Working, S::Blocked, S::Failed, S::Uncertain] {
            assert!(
                !eligible_for_reap(state, ForegroundKind::Shell, false, false, false, t * 10, t),
                "{state:?} never closes"
            );
        }
        // Every veto holds even for a long-idle finished agent.
        assert!(
            !eligible_for_reap(
                S::Idle,
                ForegroundKind::Shell,
                true,
                false,
                false,
                t * 10,
                t
            ),
            "boundary"
        );
        assert!(
            !eligible_for_reap(
                S::Done,
                ForegroundKind::Agent,
                false,
                true,
                false,
                t * 10,
                t
            ),
            "setup gate"
        );
        assert!(
            !eligible_for_reap(
                S::Idle,
                ForegroundKind::Shell,
                false,
                false,
                true,
                t * 10,
                t
            ),
            "watched"
        );
    }

    #[test]
    fn only_restore_replay_is_not_live_input() {
        assert!(!is_live_input("qoop-restore"));
        for live in ["c1", "", "qoop-restore2", "QOOP-RESTORE"] {
            assert!(is_live_input(live), "{live:?} is live");
        }
    }

    #[test]
    fn a_sleep_is_held_only_by_a_waiter_whose_target_stays_awake() {
        // 1 waits on 2.
        let edges = [(1, 2)];
        let awake = |_| false;
        assert_eq!(
            holding_wait(&edges, &[2], awake),
            None,
            "the tab waited on sleeps"
        );
        assert_eq!(
            holding_wait(&edges, &[1], awake),
            Some((1, 2)),
            "the waiter is held"
        );
        assert_eq!(
            holding_wait(&edges, &[1, 2], awake),
            None,
            "both sleep together"
        );
        assert_eq!(
            holding_wait(&edges, &[1], |t| t == 2),
            None,
            "its target already sleeps"
        );
        assert_eq!(holding_wait(&edges, &[3], awake), None, "an unrelated tab");
    }

    #[test]
    fn waiter_edges_veto_only_while_the_target_is_busy() {
        // X waits on Y. Y busy: X stays. Y idle too: both sleep together.
        let live = BTreeMap::from([(1, true), (2, false)]);
        let out = apply_edge_vetoes(&live, &[(1, 2)]);
        assert!(!out[&1], "waiter vetoed while target busy");
        assert!(!out[&2]);
        let both_idle = BTreeMap::from([(1, true), (2, true)]);
        let out = apply_edge_vetoes(&both_idle, &[(1, 2)]);
        assert!(out[&1], "both idle sleep together");
        // A cycle idle on both ends sleeps together, never immortal.
        let out = apply_edge_vetoes(&both_idle, &[(1, 2), (2, 1)]);
        assert!(out[&1] && out[&2], "an idle cycle sleeps together");
        // A chain whose tail works keeps its head: A waits on B, B on C.
        let chain = BTreeMap::from([(1, true), (2, true), (3, false)]);
        for edges in [[(1, 2), (2, 3)], [(2, 3), (1, 2)]] {
            let out = apply_edge_vetoes(&chain, &edges);
            assert!(!out[&1] && !out[&2], "whole chain stays, any order");
        }
        // Target gone: nothing waited on, waiter eligible.
        let out = apply_edge_vetoes(&both_idle, &[(1, 9)]);
        assert!(out[&1]);
        // An ineligible waiter stays ineligible: edges only veto.
        let ineligible = BTreeMap::from([(1, false), (2, false)]);
        let out = apply_edge_vetoes(&ineligible, &[(1, 2)]);
        assert!(!out[&1]);
    }

    #[test]
    fn watcher_counts_track_two_connections_on_one_tab() {
        let counts = WatchCounts::default();
        assert!(!counts.watched(1));
        counts.watch(1);
        counts.watch(1);
        assert!(counts.watched(1));
        counts.unwatch(1);
        assert!(counts.watched(1), "one watcher left");
        counts.unwatch(1);
        assert!(!counts.watched(1));
        assert!(
            counts.left_at(1).is_some(),
            "the last watcher leaving is written down"
        );
        // Unbalanced calls saturate rather than poison.
        counts.unwatch(1);
        assert!(!counts.watched(1));
        counts.watch(2);
        counts.unwatch_all(&BTreeSet::from([1, 2]));
        assert!(!counts.watched(2));
    }

    fn row(pid: i32, ppid: i32, pgid: i32, tty: Option<u64>, name: &str) -> qoop_pty::sys::ProcRow {
        qoop_pty::sys::ProcRow {
            pid,
            ppid,
            pgid,
            tty,
            name: name.into(),
        }
    }

    #[test]
    fn a_shell_at_its_prompt_has_nothing_in_the_way() {
        let t = [row(10, 1, 10, Some(5), "zsh")];
        assert!(sleep_blockers(&t, 10, Some(10), 5, &|_| false).is_empty());
    }

    #[test]
    fn claude_idle_with_its_caffeinate_may_sleep() {
        // Measured: Claude Code 2.1.280, idle, one `caffeinate` in its own group.
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "claude"),
            row(21, 20, 20, Some(5), "caffeinate"),
        ];
        assert!(sleep_blockers(&t, 10, Some(20), 5, &|_| false).is_empty());
    }

    #[test]
    fn claudes_background_shell_left_the_terminal_and_blocks() {
        // Measured: `run_in_background` starts a setsid shell, tty `??`.
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "claude"),
            row(30, 20, 30, None, "zsh"),
            row(31, 30, 30, None, "sleep"),
        ];
        assert_eq!(
            sleep_blockers(&t, 10, Some(20), 5, &|_| false),
            vec!["zsh".to_string()]
        );
    }

    #[test]
    fn what_a_manual_sleep_ends_is_the_blockers_and_what_runs_under_them_only() {
        // Claude's detached background shell with a hung child, beside a stranger's process
        // that is nobody's descendant here (another tab's, a person's own).
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "claude"),
            row(30, 20, 30, None, "zsh"),
            row(31, 30, 30, None, "ssh"),
            row(32, 31, 32, None, "ssh-helper"),
            row(90, 1, 90, None, "zsh"),
            row(91, 90, 90, None, "sleep"),
        ];
        let roots = blocker_rows(&t, 10, Some(20), 5, &|_| false);
        assert_eq!(roots.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![30]);
        let mut ended: Vec<i32> = with_descendants(&t, &roots).iter().map(|r| r.pid).collect();
        ended.sort();
        assert_eq!(ended, vec![30, 31, 32], "the other tree is never named");
    }

    #[test]
    fn opencodes_own_stdio_server_does_not_block_a_sleep() {
        // `opencode --standalone`: the client holds the terminal, its server child is off it.
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "opencode"),
            row(30, 20, 30, None, "opencode"),
        ];
        let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let safe = |pid: i32| {
            pid == 30 && is_stdio_server(&argv(&["opencode", "serve", "--stdio", "--port", "0"]))
        };
        assert!(sleep_blockers(&t, 10, Some(20), 5, &safe).is_empty());
        assert_eq!(
            sleep_blockers(&t, 10, Some(20), 5, &|_| false),
            vec!["opencode".to_string()],
            "without the rule the server blocks"
        );
        assert!(!is_stdio_server(&argv(&["opencode", "serve", "--service"])));
        assert!(
            !is_stdio_server(&argv(&["/usr/bin/foo", "serve", "--stdio"])),
            "another program's stdio server still blocks"
        );
        assert!(is_stdio_server(&argv(&[
            "/Users/a/.opencode/bin/opencode",
            "serve",
            "--stdio",
            "--port",
            "0"
        ])));
        assert!(!is_stdio_server(&argv(&["opencode", "--standalone"])));
    }

    #[test]
    fn a_background_shell_marked_sleep_safe_lets_it_sleep() {
        // qass's watcher: a setsid shell that ends by itself once its agent is gone.
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "claude"),
            row(30, 20, 30, None, "zsh"),
            row(31, 30, 30, None, "bash"),
            row(40, 20, 40, None, "zsh"),
        ];
        assert_eq!(
            sleep_blockers(&t, 10, Some(20), 5, &|pid| pid == 30),
            vec!["zsh".to_string()],
            "only the unmarked one blocks"
        );
        assert!(sleep_blockers(&t, 10, Some(20), 5, &|pid| pid == 30 || pid == 40).is_empty());
    }

    #[test]
    fn qass_sleeps_on_its_own_number_and_follows_the_general_one_without() {
        assert_eq!(minutes_for(false, 30, Some(5)), 30);
        assert_eq!(minutes_for(true, 30, Some(5)), 5);
        assert_eq!(minutes_for(true, 30, None), 30);
        // 0 is never, for qass too, whatever the others do.
        assert_eq!(minutes_for(true, 30, Some(0)), 0);
        assert_eq!(minutes_for(false, 0, Some(5)), 0);
    }

    fn screen(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|r| (*r).to_string()).collect()
    }

    #[test]
    fn a_running_background_agent_row_is_counted() {
        // Measured: Claude Code 2.1.284 with one subagent in the background, main turn over.
        let s = screen(&[
            "❯",
            "────────────────────────────────────────",
            "  ⏵⏵ bypass permissions on · 1 shell · ← 5 agents · ↓ to manage",
            "",
            "  ⏺ main",
            "  ◯ sleep-agent  Run this shell command and report done          4s · ↓ 35.8k tokens",
            "  ◯ rs-reader    Find the 20 largest .rs files under /Users/u...  1m 5s · ↑ 50 tokens",
        ]);
        assert_eq!(running_background_agents(&s), 2);
        // Off macOS the lead row's mark is `●`: the same agents still count.
        let linux: Vec<String> = s.iter().map(|row| row.replace('⏺', "●")).collect();
        assert_eq!(running_background_agents(&linux), 2);
    }

    #[test]
    fn opencodes_footer_says_how_many_subagents_run() {
        // Measured: opencode 2.0.27 with three children running, in a 140 column tmux.
        let s = screen(&[
            "     ⠙ General Subagent \u{2014} sleep then pong 1",
            "  ┃  Build · Muse Spark 1.3 Free OpenCode",
            "  ╹▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀",
            "   ⬝⬝⬝⬝⬝⬝⬝⬝ esc interrupt                                         ↓ 3 subagents  ctrl+p commands    /…/scratchpad/oc-measure:main",
            "",
        ]);
        assert_eq!(running_opencode_work(&s), (3, 0));
        let one = screen(&["  ↓ 1 subagent  ctrl+p commands"]);
        assert_eq!(running_opencode_work(&one), (1, 0));
        // Nothing running: the footer has no count.
        let idle = screen(&["  /…/oc-measure:main  shift+tab agents  ctrl+p commands"]);
        assert_eq!(running_opencode_work(&idle), (0, 0));
        // The words in an answer above the footer, or mid-sentence in it, are no count.
        let quoted = screen(&[
            "  started 3 subagents  for you",
            "  /…/oc-measure:main  shift+tab agents  ctrl+p commands",
        ]);
        assert_eq!(running_opencode_work(&quoted), (0, 0));
        let prose = screen(&["  it said 3 subagents were done  ctrl+p commands"]);
        assert_eq!(running_opencode_work(&prose), (0, 0));
    }

    #[test]
    fn opencodes_footer_joins_subagents_shells_and_usage_with_dots() {
        // Measured: opencode 2.3.0 in tmux, children and a background shell running, the
        // context usage after them in the same group.
        let both = screen(&[
            "  /private/tmp/x/work   ↓ 2 subagents · 1 shell · 17.0K (8%)  ctrl+p commands    /…/ocx/work",
        ]);
        assert_eq!(running_opencode_work(&both), (2, 1));
        let busy = screen(&[
            "   ⬝⬝⬝⬝⬝■■■ esc interrupt     ↓ 1 subagent · 1 shell · 17.2K (9%)  ctrl+p commands    /…/ocx/work",
        ]);
        assert_eq!(running_opencode_work(&busy), (1, 1));
        let shell = screen(&[
            "  /private/tmp/x/work     ↓ 1 shell · 17.1K (9%)  ctrl+p commands    /…/ocx/work",
        ]);
        assert_eq!(running_opencode_work(&shell), (0, 1));
        // From 2.4.0 Code Mode scripts lead the group (source, not yet measured).
        let scripts =
            screen(&["  /p/work   ↓ 1 script · 2 subagents · 17.2K (9%)  ctrl+p commands"]);
        assert_eq!(running_opencode_work(&scripts), (2, 1));
        let idle = screen(&["  /p/work   17.2K (9%)  ctrl+p commands"]);
        assert_eq!(running_opencode_work(&idle), (0, 0));
    }

    #[test]
    fn opencodes_footer_counts_image_and_video_jobs() {
        // From 2.6.0 the group also counts image and video jobs, which keep running after the
        // script that started them returns. Measured: the 2.6.0 release binary drawing its own
        // footer in its `composer-jobs` story (`OPENCODE_STORY=composer-jobs`), 80 columns.
        let all = screen(&["  1 script · 1 image · 2 videos"]);
        assert_eq!(running_opencode_work(&all), (0, 4));
        let images = screen(&["  2 images"]);
        assert_eq!(running_opencode_work(&images), (0, 2));
        let media = screen(&["  /p/work   ↓ 1 image · 1 subagent · 17.2K (9%)  ctrl+p commands"]);
        assert_eq!(running_opencode_work(&media), (1, 1));
    }

    #[test]
    fn codexs_background_terminals_count() {
        // Measured: codex 0.167.0 in tmux, turn over, `sleep 600` in a background terminal.
        let idle = screen(&[
            "• started",
            "  Worked for 5s • 4:39 AM",
            "  1 background terminal running · /ps to view · /stop to close",
            "",
            "› Ask Codex to do anything",
            "",
            "  GPT-6.2-Sol default · /tmp/bgx-codex · Start background sleep",
            "  ← for agents · ? for shortcuts                       ⚠ 1 warning · f2 to view",
        ]);
        assert_eq!(running_codex_terminals(&idle), 1);
        // In a turn the same words ride the status row (source, `unified_exec_footer.rs`).
        let busy = screen(&[
            "• Working (0s • esc to interrupt) · 2 background terminals running · /ps to view · /stop to close",
            "› Ask Codex to do anything",
        ]);
        assert_eq!(running_codex_terminals(&busy), 2);
        let none = screen(&["  Worked for 5s • 4:39 AM", "› Ask Codex to do anything"]);
        assert_eq!(running_codex_terminals(&none), 0);
    }

    #[test]
    fn a_quoted_codex_footer_counts_nothing() {
        // Only the row right above the composer is codex's footer: the same words in a reply,
        // or in the person's draft, are no terminal.
        let reply = screen(&[
            "• The footer then reads:",
            "  1 background terminal running · /ps to view · /stop to close",
            "",
            "  Worked for 5s • 6:38 AM",
            "",
            "› Ask Codex to do anything",
            "",
            "  GPT-6.3-Astra default · /tmp/cx",
            "  ← for agents · ? for shortcuts",
        ]);
        assert_eq!(running_codex_terminals(&reply), 0);
        let draft = screen(&[
            "  Worked for 5s • 6:38 AM",
            "",
            "› why does it say",
            "  2 background terminals running · /ps to view",
            "",
            "  GPT-6.3-Astra default · /tmp/cx",
        ]);
        assert_eq!(running_codex_terminals(&draft), 0);
        // A quote above the real footer: the footer's count, not the quote's.
        let both = screen(&[
            "  3 background terminals running · /ps to view · /stop to close",
            "  Worked for 5s • 6:38 AM",
            "",
            "  1 background terminal running · /ps to view · /stop to close",
            "",
            "",
            "› Ask Codex to do anything",
        ]);
        assert_eq!(running_codex_terminals(&both), 1);
        // A popup under the composer starts its selected row `›` too.
        let popup = screen(&[
            "  Worked for 5s • 6:38 AM",
            "  1 background terminal running · /ps to view · /stop to close",
            "",
            "› /mo",
            "› /model  choose what model and reasoning effort to use",
            "  /mention  mention a file",
        ]);
        assert_eq!(running_codex_terminals(&popup), 1);
    }

    #[test]
    fn geminis_background_processes_count() {
        // From gemini-cli 0.63.0 and 0.73.0 `ContextSummaryDisplay.tsx`: the summary row
        // above the input box, its parts joined by ` · `.
        let two = screen(&[
            " 1 GEMINI.md file · 2 MCP servers · 2 Background processes",
            "╭──────────────────────────────╮",
            "│ >   Type your message or @path/to/file │",
            "╰──────────────────────────────╯",
        ]);
        assert_eq!(running_gemini_processes(&two), 2);
        let one = screen(&[" 1 Background process", "│ >   Type your message │"]);
        assert_eq!(running_gemini_processes(&one), 1);
        let none = screen(&[
            " 1 GEMINI.md file · 2 MCP servers",
            "│ >   Type your message │",
        ]);
        assert_eq!(running_gemini_processes(&none), 0);
    }

    #[test]
    fn a_cut_or_selected_footer_still_heads_the_panel() {
        // Measured: Claude Code 2.1.346 in a 70 column tab cuts the footer's end, and with the
        // panel selected (↓) the footer ends `enter to view tasks`.
        let cut = screen(&[
            "  ⏵⏵ bypass permissions on · 2 shells, 2 monitors · ← 5 agents · ↓ …",
            "  ⏺ main",
            "  ◯ general-purpose  Run the sleep task              37s · ↓ 32.5k tokens",
        ]);
        assert_eq!(running_background_agents(&cut), 1);
        let selected = screen(&[
            "  ⏵⏵ auto mode on · 2 shells, 2 monitors · enter to view tasks",
            "  ⏺ main",
            "  ◯ general-purpose  Run the sleep task              37s · ↓ 32.5k tokens",
        ]);
        assert_eq!(running_background_agents(&selected), 1);
        // A line of an answer cut like a footer, over a quoted row: no lead row follows it.
        let prose = screen(&["see a · b…", "  ◯ x  y    4s · ↓ 1k tokens"]);
        assert_eq!(running_background_agents(&prose), 0);
    }

    #[test]
    fn a_panel_with_a_selected_row_still_counts() {
        // Measured: Claude Code 2.1.351 in an 80 column qoop tab, a background sub-agent
        // running `sleep 240`. One `↓` selects the lead row and the whole footer becomes
        // `↑/↓ to select`; a second `↓` selects the agent's row and the footer reads
        // `enter to view · x to stop`. The selected row starts `❯ `. The task description is
        // put in other words of the same length.
        let lead = screen(&[
            "✻ Waiting for 1 background agent to finish",
            "",
            "────────────────────────────────────────────────────────────────────────────────",
            "❯\u{a0}is the agent done",
            "────────────────────────────────────────────────────────────────────────────────",
            "  ↑/↓ to select",
            "",
            "❯ ⏺ main",
            "  ◯ general-purpose  Running a shell command: sleep… 1m 8s · ↓ 30.0k tokens",
        ]);
        assert_eq!(running_background_agents(&lead), 1);
        let agent = screen(&[
            "✻ Waiting for 1 background agent to finish",
            "",
            "────────────────────────────────────────────────────────────────────────────────",
            "❯\u{a0}is the agent done",
            "────────────────────────────────────────────────────────────────────────────────",
            "  enter to view · x to stop",
            "",
            "  ⏺ main",
            "❯ ◯ general-purpose  Running a shell command: sleep… 1m 5s · ↓ 30.0k tokens",
        ]);
        assert_eq!(running_background_agents(&agent), 1);
        // In a narrow tab a selected row cut like the footer is still a row, not the footer
        // (not measured: built from the two screens above and the cut stopped one below).
        let narrow = screen(&[
            "  enter to view · x to…",
            "  ⏺ main",
            "❯ ◯ general-purpose  Running a she… stopped · 42s · ↓ 31.9k…",
        ]);
        assert_eq!(stopped_background_agents(&narrow), 1);
        // The same words in an answer, with the real prompt and footer below: no panel.
        let quoted = screen(&[
            "  ↑/↓ to select",
            "❯ ◯ general-purpose  Running a shell command: sleep… 1m 5s · ↓ 30.0k tokens",
            "❯",
            "  ⏵⏵ auto mode on (shift+tab to cycle)",
        ]);
        assert_eq!(running_background_agents(&quoted), 0);
    }

    #[test]
    fn a_subagent_stopped_by_ctrl_c_is_listed_but_does_not_run() {
        // Measured: Claude Code 2.1.351 in an 80 column qoop tab, a background sub-agent
        // running `sleep 240`, then Ctrl+C at the idle prompt. No hook fired. The task
        // descriptions are put in other words of the same length.
        let stopped = screen(&[
            "∷ Background agents stopped",
            "────────────────────────────────────────────────────────────────────────────────",
            "❯",
            "────────────────────────────────────────────────────────────────────────────────",
            "  ⏵⏵ bypass permissions on · 1 shell · ← 5 agents · ↓ to resume subagent",
            "",
            "  ⏺ main",
            "  ◯ general-purpose  Run sleep 240 in the fo… stopped · 42s · ↓ 31.9k tokens",
        ]);
        assert_eq!(running_background_agents(&stopped), 0);
        assert_eq!(stopped_background_agents(&stopped), 1);
        // The same with the footer cut to the tab.
        let cut = screen(&[
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 5 agents · ↓ to resume su…",
            "",
            "  ⏺ main",
            "  ◯ general-purpose  Wait on a long sleep 20… stopped · 33s · ↓ 31.8k tokens",
        ]);
        assert_eq!(stopped_background_agents(&cut), 1);
        // Before the Ctrl+C the same row runs.
        let running = screen(&[
            "  ⏵⏵ bypass permissions on · 2 background tasks · ← 5 agents · ↓ to manage",
            "",
            "  ⏺ main",
            "  ◯ general-purpose  Run sleep 240 in the foreground    38s · ↓ 31.9k tokens",
        ]);
        assert_eq!(running_background_agents(&running), 1);
        assert_eq!(stopped_background_agents(&running), 0);
        // A running row whose description says `stopped ·` is still a running row.
        let said = screen(&[
            "  ⏵⏵ bypass permissions on · ← 5 agents · ↓ to manage",
            "  ⏺ main",
            "  ◯ x  why jobs stopped · retry   38s · ↓ 1k tokens",
        ]);
        assert_eq!(running_background_agents(&said), 1);
        assert_eq!(stopped_background_agents(&said), 0);
        // A stopped row quoted in an answer, with the real footer and no panel below it.
        let quoted = screen(&[
            "  ◯ general-purpose  Run sleep 240 in the fo… stopped · 42s · ↓ 31.9k tokens",
            "❯",
            "  ⏵⏵ bypass permissions on · ← 5 agents",
        ]);
        assert_eq!(stopped_background_agents(&quoted), 0);
        let compact = screen(&[
            "  ⏵⏵ bypass permissions on · ← 5 agents · ↓ to resume subagent",
            "  ⏺ main",
            "  ◯ review  Read the diff… stopped · 6m53s · ↓ 1k tokens",
        ]);
        assert_eq!(running_background_agents(&compact), 0);
        assert_eq!(stopped_background_agents(&compact), 1);
    }

    #[test]
    fn a_finished_teammate_and_a_plain_footer_hold_nothing() {
        let finished = screen(&[
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 5 agents · ↓ to manage",
            "  ⏺ main",
            "  ◯ hi-agent-2  Answer with the word hi and nothing else.  idle",
        ]);
        assert_eq!(running_background_agents(&finished), 0);
        let none = screen(&[
            "❯",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 5 agents",
        ]);
        assert_eq!(running_background_agents(&none), 0);
    }

    #[test]
    fn a_whole_panel_quoted_in_an_answer_is_not_a_running_agent() {
        // A `qoop read` of another tab, pasted into an answer: the footer is quoted too,
        // but no lead row follows it, and the real footer below has no panel.
        let s = screen(&[
            "⏺ the other tab shows:",
            "  ⏵⏵ bypass permissions on · 1 shell · ← 5 agents · ↓ to manage",
            "  ◯ rs-reader  Find the largest files    4s · ↓ 35.8k tokens",
            "❯",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 5 agents",
        ]);
        assert_eq!(running_background_agents(&s), 0);
        // A footer quoted mid-line does not end the way the real one does.
        let mid = screen(&[
            "⏺ it says `↓ to manage` when something runs",
            "  ⏺ main",
            "  ◯ x  y    4s · ↓ 1k tokens",
        ]);
        assert_eq!(running_background_agents(&mid), 0);
    }

    #[test]
    fn a_workflow_row_with_no_lead_row_is_counted() {
        // Measured: Claude Code with only a workflow in the background, main turn over. The
        // panel has no `⏺ main` row and the counter is not the row's last segment.
        let s = screen(&[
            "───────────────────────────────────────",
            "❯",
            "───────────────────────────────────────",
            "  ⏵⏵ bypass permissions on · 2 shells · ← 5 agents · ↓ to manage",
            "",
            "  ◯ chat-audit  ▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱  0/15 · 6m53s · ↓ 1.4m tokens · ⚠ Large workflow",
        ]);
        assert_eq!(running_background_agents(&s), 1);
    }

    #[test]
    fn a_workflow_row_with_no_counter_is_not_counted_by_the_screen() {
        // Measured: the lead and four agents, then a workflow row with no token segment. The
        // hook counts that one for the sleep guard; the screen reads the four.
        let s = screen(&[
            "❯ ",
            "───────────────────────────────────────",
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt · ← 5 agents · ↓ to manage",
            "",
            "  ⏺ main",
            "  ◯ live-web-2   Live web chat audit, signed in              3m 26s · ↓ 69.1k tokens",
            "  ◯ sched-var-1  Schedules variants: dock changes           2m 37s · ↓ 107.9k tokens",
            "  ◯ sched-var-2  Schedules variants: inside existing tabs   2m 30s · ↓ 115.3k tokens",
            "  ◯ sched-var-3  Schedules variants: timeline and desk      2m 23s · ↓ 94.0k tokens",
            "  ◯ chat-audit   ▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▰▱▱  15/16 · 0s",
        ]);
        assert_eq!(running_background_agents(&s), 4);
    }

    #[test]
    fn a_counter_quoted_above_the_footer_is_not_a_running_agent() {
        let s = screen(&[
            "⏺ the row reads `◯ x  desc  4s · ↓ 1k tokens` while it runs",
            "  ◯ old  desc  4s · ↓ 1k tokens",
            "  ⏵⏵ bypass permissions on · ← 5 agents · ↓ to manage",
            "  ⏺ main",
        ]);
        assert_eq!(running_background_agents(&s), 0);
    }

    const BOX_RULE: &str = "────────────────────────────────────────";

    #[test]
    fn the_footer_counts_background_shells_and_monitors() {
        // Measured: the owner's live tabs, Claude Code 2.1.284, turn over, box visible.
        let one_shell = screen(&[
            "✻ Sautéed for 41m 31s · done 4:20 AM · 1 shell still running",
            "",
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on · 1 shell · ← 5 agents · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&one_shell), 1);
        let monitor = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on · 1 monitor · ← 5 agents · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&monitor), 1);
        let both = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on · 2 shells · 1 monitor · ← for agents",
        ]);
        assert_eq!(running_background_tasks(&both), 3);
    }

    #[test]
    fn the_footer_counts_kinds_joined_by_commas() {
        // Measured: Claude Code 2.1.346 joins the kinds with a comma in one segment, in its
        // footer and in the turn summary above the box.
        let mixed = screen(&[
            "✻ Cogitated for 14s · done 4:25 AM · 2 shells, 1 monitor still running",
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on · 2 shells, 1 monitor · ← 5 agents · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&mixed), 3);
        // A narrow tab cuts the footer's end; the counts still lead it.
        let cut = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on · 2 shells, 2 monitors · …",
        ]);
        assert_eq!(running_background_tasks(&cut), 4);
        // An MCP task and an Artifact comment monitor are work in the background too; a
        // workflow is not counted here: its panel row and its hook count it as a sub-agent.
        let other = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ auto mode on · 1 shell, 2 MCP tasks, 1 Artifact comment monitor, 1 background dynamic workflow · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&other), 4);
    }

    #[test]
    fn the_footer_counts_the_generic_background_tasks_kind() {
        // Measured: Claude Code 2.1.346, the owner's live tab T1343, turn over.
        let real = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on · PR #82 · 3 background tasks · ← 5 agents · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&real), 3);
        let one = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ auto mode on · 1 background task · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&one), 1);
        // Beside other kinds, in either separator style.
        let mixed = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ auto mode on · 2 shells, 3 background tasks · ↓ to manage",
        ]);
        assert_eq!(running_background_tasks(&mixed), 5);
        // A reply that quotes the line sits above the real box: count stays 0.
        let quoted = screen(&[
            "⏺ the other tab shows:",
            "  ⏵⏵ bypass permissions on · PR #82 · 3 background tasks · ← 5 agents · ↓ to manage",
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
        ]);
        assert_eq!(running_background_tasks(&quoted), 0);
    }

    #[test]
    fn a_mix_with_sub_agents_counts_each_job_once() {
        // Measured: Claude Code 2.1.354. One shell of its own, one of a sub-agent that waits on
        // it, one sub-agent running: the footer's 3 is the two shells and the running one.
        let mixed = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ auto mode on · 3 background tasks · ← 5 agents · ↓ to manage",
            "",
            "  ⏺ main",
            "  ◯ general-purpose  waiting on 1 shell · Start background sleep 50 · since …",
            "  ◯ general-purpose  Run foreground sleep 30              10s · ↓ 19.2k tokens",
        ]);
        assert_eq!(running_background_agents(&mixed), 1);
        assert_eq!(running_background_tasks(&mixed), 2);
        // The same in the turn, the footer cut to the tab: two shells, two sub-agents.
        let cut = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ auto mode on · 4 background tasks · esc to interrupt · ← 5 agents · ↓ to…",
            "",
            "  ⏺ main",
            "  ◯ general-purpose  Start background sleep 50             1s · ↓ 19.2k tokens",
            "  ◯ general-purpose  Run foreground sleep 30               1s · ↓ 19.2k tokens",
        ]);
        assert_eq!(running_background_agents(&cut), 2);
        assert_eq!(running_background_tasks(&cut), 2);
        // Once no sub-agent runs the footer names the kinds, which hold no sub-agent.
        let shells = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ auto mode on · 2 shells · /tasks to see subagents · ← 5 agents · ↓ to ma…",
            "",
            "  ⏺ main",
            "  ◯ general-purpose  waiting on 1 shell · Start background sleep 50 · since …",
        ]);
        assert_eq!(running_background_tasks(&shells), 2);
    }

    #[test]
    fn the_antigravity_status_line_counts_its_background_tasks() {
        // Measured: Antigravity CLI 1.6.1, a command it moved to the background after its
        // turn ended; it wakes itself with the output when the command exits.
        let one = screen(&[
            "  ● [05:05:26] sleep 20 && ls -la running",
            BOX_RULE,
            "? for shortcuts                        Gemini Helium · high · 1 task(s) · /tasks",
        ]);
        assert_eq!(running_background_tasks(&one), 1);
        let none = screen(&[
            BOX_RULE,
            ">",
            BOX_RULE,
            "? for shortcuts                                             Gemini Helium · high",
        ]);
        assert_eq!(running_background_tasks(&none), 0);
    }

    #[test]
    fn the_footer_under_a_custom_status_line_counts() {
        // Claude Code 2.1.358 draws the person's status line first and its footer after it.
        let lined = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ~/project · main",
            "  ctx 12%",
            "  ⏵⏵ auto mode on · 2 shells",
        ]);
        assert_eq!(running_background_tasks(&lined), 2);
        // A footer quoted above the box still counts nothing.
        let quoted = screen(&[
            "  ⏵⏵ auto mode on · 2 shells",
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ~/project · main",
            "  ⏵⏵ auto mode on (shift+tab to cycle)",
        ]);
        assert_eq!(running_background_tasks(&quoted), 0);
    }

    #[test]
    fn a_footer_with_no_counts_holds_nothing() {
        let plain = screen(&[
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 5 agents",
        ]);
        assert_eq!(running_background_tasks(&plain), 0);
        // `← N agents` is teammates listed, running or not: never counted here.
        let agents = screen(&[BOX_RULE, "❯", BOX_RULE, "  ⏵⏵ auto mode on · ← for agents"]);
        assert_eq!(running_background_tasks(&agents), 0);
    }

    #[test]
    fn a_stale_summary_or_a_quoted_footer_is_not_a_running_task() {
        // The shell ended: the summary above the box still says it ran, the footer says no.
        let ended = screen(&[
            "✻ Sautéed for 41m 31s · done 4:20 AM · 1 shell still running",
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
        ]);
        assert_eq!(running_background_tasks(&ended), 0);
        // A footer pasted into an answer sits above the real box.
        let quoted = screen(&[
            "⏺ the other tab shows:",
            "  ⏵⏵ bypass permissions on · 2 shells · ← 5 agents · ↓ to manage",
            BOX_RULE,
            "❯",
            BOX_RULE,
            "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
        ]);
        assert_eq!(running_background_tasks(&quoted), 0);
        // A dialog replaced the composer: what sits under the last rule is the dialog.
        let dialog = screen(&[
            BOX_RULE,
            " Do you want to proceed?",
            " ❯ 1. Yes",
            "   2. No",
        ]);
        assert_eq!(running_background_tasks(&dialog), 0);
    }

    #[test]
    fn codex_mcp_servers_in_their_own_groups_are_its_own() {
        // Measured: codex 0.154, every MCP server in a group of its own, all on the tty.
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "codex"),
            row(21, 20, 21, Some(5), "npm"),
            row(22, 21, 21, Some(5), "node"),
            row(23, 20, 23, Some(5), "shop-mcp"),
            row(24, 23, 24, Some(5), "Google Chrome"),
        ];
        assert!(sleep_blockers(&t, 10, Some(20), 5, &|_| false).is_empty());
    }

    #[test]
    fn codexs_shared_daemon_is_not_its_first_tabs_job() {
        // Measured, codex 0.167: the first TUI starts the shared app-server daemon as two
        // children off the tty, each in a group of its own; background terminals and MCP
        // servers hang under it and it outlives the TUI (re-parented to pid 1). It is no job
        // of that tab: it must not hold the tab awake, nor be ended with the tab's jobs.
        let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let daemon =
            "/h/.codex/packages/app-server-daemon/releases/0.167.0-aarch64-apple-darwin/bin/codex";
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "codex"),
            row(30, 20, 30, None, "codex"),
            row(31, 20, 31, None, "codex"),
            row(40, 30, 40, Some(6), "sleep"),
        ];
        let argv_of = |pid: i32| match pid {
            30 => argv(&[
                daemon,
                "app-server",
                "--listen",
                "unix://",
                "--analytics-default-enabled",
                "--managed-daemon",
            ]),
            31 => argv(&[daemon, "app-server", "daemon", "pid-update-loop"]),
            _ => argv(&["sleep", "900"]),
        };
        let safe = |pid: i32| is_codex_daemon(&argv_of(pid));
        assert!(sleep_blockers(&t, 10, Some(20), 5, &safe).is_empty());
        assert!(
            blocker_rows(&t, 10, Some(20), 5, &safe).is_empty(),
            "a sleep by hand leaves it be"
        );
        assert!(!is_codex_daemon(&argv(&["codex", "exec", "review"])));
        assert!(!is_codex_daemon(&argv(&["/usr/bin/foo", "app-server"])));
        assert!(!is_codex_daemon(&argv(&[
            "codex",
            "app-server",
            "--listen",
            "ws://127.0.0.1:4500"
        ])));
    }

    #[test]
    fn what_only_the_screen_shows_holds_a_sleep() {
        // A sub-agent is no process and ends with the tab: a sleep by hand may end it.
        assert_eq!(
            screen_holds_sleep("claude", 2, 0, false),
            Some("claude has 2 background agents running".to_string())
        );
        assert_eq!(screen_holds_sleep("claude", 2, 0, true), None);
        // Codex's background terminals run under its shared daemon: ending the tab leaves
        // them running (measured, 0.167: a `sleep 900` outlived its TUI), so they hold
        // even a sleep by hand.
        for end_jobs in [false, true] {
            assert_eq!(
                screen_holds_sleep("codex", 0, 1, end_jobs),
                Some(
                    "codex has 1 background terminal running (`/stop` in codex ends it)"
                        .to_string()
                )
            );
        }
        assert_eq!(
            screen_holds_sleep("codex", 0, 2, false),
            Some(
                "codex has 2 background terminals running (`/stop` in codex ends them)".to_string()
            )
        );
        // Claude's shells are in its own tree, judged there (a `QOOP_SLEEP_SAFE` watcher goes).
        assert_eq!(screen_holds_sleep("claude", 0, 3, false), None);
        assert_eq!(screen_holds_sleep("codex", 0, 0, false), None);
    }

    #[test]
    fn a_job_the_shell_put_in_the_background_blocks() {
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(40, 10, 40, Some(5), "postgres"),
        ];
        assert_eq!(
            sleep_blockers(&t, 10, Some(10), 5, &|_| false),
            vec!["postgres".to_string()]
        );
    }

    #[test]
    fn a_nested_multiplexer_server_blocks() {
        // A nested multiplexer's server, started from a shell, leaves the terminal.
        let t = [
            row(10, 1, 10, Some(5), "zsh"),
            row(20, 10, 20, Some(5), "muxd"),
            row(21, 20, 21, None, "muxd"),
        ];
        assert_eq!(
            sleep_blockers(&t, 10, Some(20), 5, &|_| false),
            vec!["muxd".to_string()]
        );
    }

    /// The foreground of a real job-control shell, step by step: at its prompt, running a
    /// silent `sleep` that leads a group of its own and is its only member, and running a
    /// known agent. Only the `sleep` is a task.
    #[test]
    fn a_command_leading_its_own_foreground_group_is_a_task() {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        use std::time::{Duration, Instant};

        let pty = qoop_pty::sys::open_pty(80, 24).expect("pty");
        let master = pty.master.as_raw_fd();
        let slave = pty.slave.as_raw_fd();
        let mut command = std::process::Command::new("/bin/sh");
        // Interactive, as every tab's shell is started, so it gives each command a group.
        command.arg("-i").env("PS1", "$ ").env_remove("ENV");
        // SAFETY: post-fork, only async-signal-safe calls and no allocation: the session
        // setup the daemon performs for a tab.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                for target in 0..3 {
                    if libc::dup2(slave, target) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut shell = command.spawn().expect("spawn");
        drop(pty.slave);
        qoop_pty::sys::set_nonblocking(master).expect("nonblocking");
        let shell_pid = shell.id() as i32;
        let agent_dir = tempfile::tempdir().expect("tempdir");
        let agent = agent_dir.path().join("droid");
        qoop_testkit::write_program(&agent, "#!/bin/sh\nread line\n");

        // Drains what the shell prints while waiting for the foreground to be `program`.
        let front_is = |program: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut sink = [0u8; 4096];
            loop {
                // SAFETY: master is open and sink is a writable buffer of its length.
                let _ = unsafe {
                    libc::read(master, sink.as_mut_ptr() as *mut libc::c_void, sink.len())
                };
                let leader = qoop_pty::sys::foreground_leader(master);
                let name = leader.and_then(qoop_pty::sys::program_of).map(|path| {
                    let argv = qoop_pty::sys::argv_of(leader.expect("leader"));
                    qoop_domain::program::identify(&path, &argv).name
                });
                let at_prompt = program == "shell" && leader.map(|p| p.0) == Some(shell_pid);
                if at_prompt || (program != "shell" && name.as_deref() == Some(program)) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "{program} never came to the front: {name:?}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let type_in = |line: &str| {
            // SAFETY: master is open and the buffer is the line's bytes.
            unsafe { libc::write(master, line.as_ptr() as *const libc::c_void, line.len()) };
        };

        front_is("shell");
        assert!(!group_holds_task(master), "a shell at its prompt is a task");

        type_in("sleep 30\n");
        front_is("sleep");
        let group = qoop_pty::sys::foreground_leader(master).expect("a foreground group");
        assert_ne!(
            group.0, shell_pid,
            "the shell ran the command without job control"
        );
        assert_eq!(
            qoop_pty::sys::group_members(qoop_pty::Pgid(group.0)),
            vec![group],
            "the command is not alone in its group, so this is not the case under test"
        );
        assert!(
            group_holds_task(master),
            "a lone sleep leading its group was missed"
        );

        // SAFETY: a signal to the group this test's shell started.
        unsafe { libc::kill(-group.0, libc::SIGKILL) };
        front_is("shell");
        type_in(&format!("{}\n", agent.display()));
        front_is("droid");
        assert!(!group_holds_task(master), "an agent in front is a task");

        if let Some(group) = qoop_pty::sys::foreground_leader(master) {
            // SAFETY: as above.
            unsafe { libc::kill(-group.0, libc::SIGKILL) };
        }
        let _ = shell.kill();
        let _ = shell.wait();
    }
}
