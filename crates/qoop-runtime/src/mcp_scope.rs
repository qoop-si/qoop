//! Which tab a process asking the daemon runs in, from the kernel: its parent chain up to
//! the shell of a live tab. What `McpScope` answers a space from and what refuses widening a
//! space's connections from inside a tab.
//!
//! Never from anything the process says or carries: Codex hands an MCP server only the
//! environment it lists, Gemini strips anything named like a token, and a caller cannot
//! forge the peer pid the kernel gives the daemon.

use std::collections::HashMap;
use std::path::Path;

use qoop_pty::sys::ProcRow;
use qoop_pty::teardown::Pid;

/// The most parents a walk climbs. An agent's MCP server sits a few levels under its tab's
/// shell (shell, agent, maybe a runtime, the server); a chain longer than this is not one a
/// tab started.
const MAX_STEPS: usize = 32;

/// The most askers remembered. Each `qoop mcp` asks every few seconds for its whole life,
/// so the map holds one entry per server that ever ran.
///
/// ponytail: emptied whole when full, which costs one process table read per asker after;
/// evict by age if a machine ever runs this many servers at once.
const MAX_REMEMBERED: usize = 512;

/// A live tab's shell, as the walk matches it: the pid and its start time, so a pid the
/// kernel handed to another process since is never taken for the shell. `start` is `None`
/// when it could not be read at spawn: such a shell never gives a space, and still counts
/// as a tab for a widening, so a missed read never opens the guardrail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shell {
    pub terminal: u32,
    pub pid: u32,
    pub start: Option<u64>,
}

/// What a walk found above a process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    /// The tab whose shell the walk reached.
    pub tab: Option<Shell>,
    /// The walk passed OpenCode's shared service (`opencode serve --service`) on the way. It
    /// spawns the MCP servers of every OpenCode TUI, so the tab above it is the one that
    /// started the service, not the one asking: such a process gets no space. Still inside a
    /// tab for widening, which is why the tab is kept as well.
    pub shared: bool,
}

impl Found {
    /// The tab whose space the process gets, if any.
    pub fn space_tab(&self) -> Option<u32> {
        self.tab.filter(|_| !self.shared).map(|t| t.terminal)
    }
}

/// Tabs found, remembered by the asker's pid and start time. A process never moves into a
/// tab after it started (a parent that dies hands it to init, which is in none), so a hit
/// only has to check that the tab it found still runs the same shell. Only tabs found: a
/// walk that found none may have read a parent mid exit, and remembered, that one bad read
/// would leave a process in a tab without tools for its whole life.
#[derive(Default)]
pub(crate) struct Cache(std::sync::Mutex<HashMap<(u32, u64), Found>>);

/// The tab whose space `pid` gets, for `McpScope`, given the live tabs' shells. Blocking: it
/// reads the process table unless the cache already found the tab.
pub(crate) fn scope_of(pid: u32, shells: &[Shell], cache: &Cache) -> Result<Found, String> {
    locate(pid, shells, Some(cache), qoop_pty::sys::process_table)
}

/// Whether `pid` runs inside a tab, for refusing a widening. Always a fresh walk (widening is
/// rare), and a shell whose start time was never read counts.
pub(crate) fn widening_place(pid: u32, shells: &[Shell]) -> Result<Found, String> {
    locate(pid, shells, None, qoop_pty::sys::process_table)
}

/// Where `pid` runs: with a cache for a scope, without one for a widening (see the two
/// above). An error when the process cannot be placed at all (gone, or the table
/// unreadable), which a widening reads as inside a tab.
fn locate(
    pid: u32,
    shells: &[Shell],
    cache: Option<&Cache>,
    table: impl FnOnce() -> Vec<ProcRow>,
) -> Result<Found, String> {
    let start = start_of(pid).ok_or("the asking process is gone")?;
    if let Some(found) = cache.and_then(|c| c.0.lock().unwrap().get(&(pid, start)).copied()) {
        return Ok(Found {
            tab: found.tab.filter(|tab| shells.contains(tab)),
            ..found
        });
    }
    let table = table();
    if table.is_empty() {
        return Err("the process table could not be read".into());
    }
    let found = walk(pid, &table, shells, start_of, argv_of, cache.is_none());
    if let Some(cache) = cache
        && found.tab.is_some()
    {
        let mut remembered = cache.0.lock().unwrap();
        if remembered.len() >= MAX_REMEMBERED {
            remembered.clear();
        }
        remembered.insert((pid, start), found);
    }
    Ok(found)
}

/// Climb from `pid` through its parents in `table` to the first live tab's shell: a pid that
/// is a shell's and started when that shell did. The process itself counts, so a shell that
/// `exec`ed into the asker is its own tab. `unread_counts`: a shell whose start time was
/// never read is taken on its pid alone (the widening check, which fails closed).
pub(crate) fn walk(
    pid: u32,
    table: &[ProcRow],
    shells: &[Shell],
    start_of: impl Fn(u32) -> Option<u64>,
    argv_of: impl Fn(u32) -> Vec<String>,
    unread_counts: bool,
) -> Found {
    let mut found = Found::default();
    let mut at = pid;
    for _ in 0..MAX_STEPS {
        if let Some(shell) = shells.iter().find(|s| s.pid == at)
            && match shell.start {
                Some(start) => start_of(at) == Some(start),
                None => unread_counts,
            }
        {
            found.tab = Some(*shell);
            return found;
        }
        if shared_service(&argv_of(at)) {
            found.shared = true;
        }
        match table.iter().find(|row| row.pid as u32 == at) {
            Some(row) if row.ppid > 1 => at = row.ppid as u32,
            _ => break,
        }
    }
    found
}

/// Whether OpenCode's shared service runs on this machine now, for `qoop doctor`: the agents
/// it serves get no qoop tools. One read of the process table and of argvs.
pub fn shared_service_runs() -> bool {
    qoop_pty::sys::process_table()
        .iter()
        .filter_map(|row| u32::try_from(row.pid).ok())
        .any(|pid| shared_service(&argv_of(pid)))
}

/// Whether an argv is OpenCode's shared service: `opencode serve --service`. By argv, since
/// the table holds only the short name, and the program may run under another name than
/// `opencode` (a platform binary, a runtime).
fn shared_service(argv: &[String]) -> bool {
    let opencode = argv.iter().take(2).any(|a| {
        Path::new(a)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().contains("opencode"))
    });
    opencode
        && argv.iter().any(|a| a == "serve")
        && argv
            .iter()
            .any(|a| a == "--service" || a.starts_with("--service="))
}

fn start_of(pid: u32) -> Option<u64> {
    qoop_pty::sys::start_time_of(Pid(i32::try_from(pid).ok()?))
}

fn argv_of(pid: u32) -> Vec<String> {
    i32::try_from(pid)
        .map(|pid| qoop_pty::sys::argv_of(Pid(pid)))
        .unwrap_or_default()
}

/// What is wrong with a connection a space is asked to get, if anything. The label names its
/// tools (`<label>_<tool>`), so it is short and plain.
pub(crate) fn fault(connection: &str, label: &str, provider: &str) -> Option<String> {
    let plain = |s: &str, max: usize| {
        !s.is_empty()
            && s.len() <= max
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    if !plain(label, 12) {
        return Some(format!(
            "the label {label:?} is not 1 to 12 lowercase letters and digits"
        ));
    }
    if !plain(provider, 16) {
        return Some(format!("{provider:?} is not a provider name"));
    }
    if connection.is_empty()
        || connection.len() > 64
        || !connection
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Some(format!("{connection:?} is not a connection id"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: i32, ppid: i32, name: &str) -> ProcRow {
        ProcRow {
            pid,
            ppid,
            pgid: pid,
            tty: None,
            name: name.into(),
        }
    }

    /// launchd, a terminal app's shell outside qoop, the daemon, a tab's shell (40) with an
    /// agent and its MCP server under it, and OpenCode's shared service started from the tab
    /// with a server under it.
    fn table() -> Vec<ProcRow> {
        vec![
            row(1, 0, "launchd"),
            row(10, 1, "zsh"),
            row(11, 10, "qoop"),
            row(20, 1, "qoop"),
            row(40, 20, "zsh"),
            row(41, 40, "claude"),
            row(42, 41, "qoop"),
            row(50, 40, "opencode"),
            row(51, 50, "qoop"),
        ]
    }

    const TAB: Shell = Shell {
        terminal: 3,
        pid: 40,
        start: Some(1000),
    };

    fn starts(pid: u32) -> Option<u64> {
        Some(if pid == 40 { 1000 } else { 5 })
    }

    fn argv(pid: u32) -> Vec<String> {
        match pid {
            50 => ["/opt/bin/opencode", "serve", "--service"]
                .map(String::from)
                .to_vec(),
            _ => Vec::new(),
        }
    }

    /// A scope's walk: a shell must match on its start time.
    fn scope_walk(pid: u32, table: &[ProcRow], shells: &[Shell]) -> Found {
        walk(pid, table, shells, starts, argv, false)
    }

    #[test]
    fn a_process_under_a_tab_shell_gets_that_tab() {
        let found = scope_walk(42, &table(), &[TAB]);
        assert_eq!(found.tab, Some(TAB));
        assert_eq!(found.space_tab(), Some(3));
        let shell = scope_walk(40, &table(), &[TAB]);
        assert_eq!(shell.space_tab(), Some(3), "the shell itself is in its tab");
    }

    #[test]
    fn a_process_outside_every_tab_gets_none() {
        assert_eq!(scope_walk(11, &table(), &[TAB]), Found::default());
        assert_eq!(scope_walk(999, &table(), &[TAB]), Found::default());
    }

    #[test]
    fn a_recycled_shell_pid_is_no_tab() {
        let later = Shell {
            start: Some(1001),
            ..TAB
        };
        assert_eq!(scope_walk(42, &table(), &[later]).tab, None);
        assert_eq!(
            walk(42, &table(), &[later], starts, argv, true).tab,
            None,
            "nor for a widening: a start time read and not matching is another process"
        );
    }

    /// A shell whose start time was never read gives no space, and is a tab for a widening.
    #[test]
    fn an_unread_shell_start_fails_closed() {
        let unread = Shell { start: None, ..TAB };
        assert_eq!(scope_walk(42, &table(), &[unread]).tab, None);
        assert_eq!(
            walk(42, &table(), &[unread], starts, argv, true).tab,
            Some(unread)
        );
    }

    #[test]
    fn opencode_shared_service_gets_no_space_but_stays_in_the_tab() {
        let found = scope_walk(51, &table(), &[TAB]);
        assert!(found.shared);
        assert_eq!(found.tab, Some(TAB), "inside the tab for widening");
        assert_eq!(found.space_tab(), None, "no space for its servers");
        let standalone = |pid| match pid {
            50 => ["opencode", "--standalone"].map(String::from).to_vec(),
            _ => Vec::new(),
        };
        assert_eq!(
            walk(51, &table(), &[TAB], starts, standalone, false).space_tab(),
            Some(3)
        );
    }

    #[test]
    fn a_loop_in_the_table_ends() {
        let table = vec![row(60, 61, "a"), row(61, 60, "b")];
        assert_eq!(scope_walk(60, &table, &[TAB]), Found::default());
    }

    #[test]
    fn shared_service_reads_the_argv() {
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(shared_service(&argv(&["opencode", "serve", "--service"])));
        assert!(shared_service(&argv(&[
            "/x/opencode-darwin-arm64/bin/opencode",
            "serve",
            "--service=default"
        ])));
        assert!(!shared_service(&argv(&["opencode", "serve", "--stdio"])));
        assert!(!shared_service(&argv(&["opencode"])));
        assert!(!shared_service(&argv(&[
            "node",
            "x.js",
            "serve",
            "--service"
        ])));
    }

    /// Real processes: a child of this test process is placed in a tab whose shell is this
    /// process, and in none when the shell recorded started at another time. A tab found is
    /// remembered; no tab found is not, so the next ask walks again.
    #[test]
    fn real_processes_are_placed_through_the_kernel() {
        let me = std::process::id();
        let start = start_of(me);
        assert!(start.is_some(), "my start time");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let shell = Shell {
            terminal: 7,
            pid: me,
            start,
        };
        let cache = Cache::default();
        let found = scope_of(child.id(), &[shell], &cache).expect("placed");
        assert_eq!(found.space_tab(), Some(7));
        // From the cache now: the tab is gone, so the hit finds none.
        assert_eq!(scope_of(child.id(), &[], &cache).expect("placed").tab, None);
        let recycled = Shell {
            start: start.map(|s| s + 1),
            ..shell
        };
        let fresh = Cache::default();
        assert_eq!(
            scope_of(child.id(), &[recycled], &fresh)
                .expect("placed")
                .tab,
            None
        );
        assert!(
            fresh.0.lock().unwrap().is_empty(),
            "no tab found is never remembered"
        );
        assert_eq!(
            scope_of(child.id(), &[shell], &fresh)
                .expect("placed")
                .space_tab(),
            Some(7),
            "so a later ask finds the tab"
        );
        assert_eq!(
            widening_place(child.id(), &[shell]).expect("placed").tab,
            Some(shell)
        );
        child.kill().expect("kill");
        child.wait().expect("reap");
    }

    /// A process that is gone, or a process table that reads empty, cannot be placed: an
    /// error, never "outside every tab".
    #[test]
    fn a_process_that_cannot_be_placed_is_an_error() {
        let mut child = std::process::Command::new("true").spawn().expect("true");
        let gone = child.id();
        child.wait().expect("reap");
        assert!(scope_of(gone, &[], &Cache::default()).is_err());
        assert!(widening_place(gone, &[]).is_err());
        let me = std::process::id();
        assert!(locate(me, &[], None, Vec::new).is_err());
        assert!(locate(me, &[], Some(&Cache::default()), Vec::new).is_err());
    }

    #[test]
    fn a_connection_is_checked_before_it_is_kept() {
        assert_eq!(fault("c-1_x", "gh", "github"), None);
        assert!(fault("c1", "GH", "github").is_some());
        assert!(fault("c1", "thirteenchars", "github").is_some());
        assert!(fault("c1", "", "github").is_some());
        assert!(fault("c1", "gh", "").is_some());
        assert!(fault("", "gh", "github").is_some());
        assert!(fault("a b", "gh", "github").is_some());
    }
}
