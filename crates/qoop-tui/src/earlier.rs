//! Earlier conversations of a space, as the terminal interface's agents list and the desktop's
//! New agent sheet both find them: which folders to ask for, which answers can be carried on,
//! and what a typed search leaves. Pure functions over the daemon's own rows.

use qoop_runtime::control::{AgentRow, SessionRow, WorkspaceRow};

/// The most earlier conversations one ask for a space brings back: the list scrolls with the pick
/// and is narrowed by typing, so none is left out for the list being long.
pub const MOST: u32 = 2000;

/// The earlier conversations a typed `query` leaves: every word in the title, the first message,
/// the branch, the agent or the place it ran, in any case; all of them for an empty query.
pub fn shown<'a>(earlier: &'a [SessionRow], query: &str) -> Vec<&'a SessionRow> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    earlier
        .iter()
        .filter(|row| {
            let hay = format!(
                "{} {} {} {} {}",
                row.title.as_deref().unwrap_or_default(),
                row.agent,
                row.cwd.as_deref().unwrap_or_default(),
                row.first.as_deref().unwrap_or_default(),
                row.branch.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// Earlier conversations that can be carried on and are not open in a tab already, in the
/// order the daemon sent them (newest first).
pub fn resumable(rows: &[AgentRow], sessions: Vec<SessionRow>) -> Vec<SessionRow> {
    let open: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.agent_session.as_deref())
        .collect();
    sessions
        .into_iter()
        .filter(|row| row.resume.is_some() && !row.gone && !open.contains(&row.id.as_str()))
        .collect()
}

/// Whether a directory is the home or the root, which hold every conversation there is.
pub fn is_wide(dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    dir.is_empty() || std::env::var("HOME").is_ok_and(|h| h.trim_end_matches('/') == dir)
}

/// A row's last reported directory, when a new tab can start there.
pub fn usable_cwd(row: &AgentRow) -> Option<String> {
    let cwd = row.cwd.clone()?;
    // A remote terminal's directory is on its own machine, so this one cannot check it;
    // the mux carries it only to that same machine.
    let here = crate::mux::is_remote_terminal(row.terminal) || std::path::Path::new(&cwd).is_dir();
    (!cwd.is_empty() && std::path::Path::new(&cwd).is_absolute() && here).then_some(cwd)
}

/// The directories `space`'s tabs are in, each once: where its earlier conversations were.
pub fn dirs(rows: &[AgentRow], spaces: &[WorkspaceRow], space: i64) -> Vec<String> {
    let mut dirs: Vec<String> = rows
        .iter()
        .filter(|row| row.workspace == space)
        .filter_map(usable_cwd)
        .collect();
    // The space's own folder: where a new tab starts, and where its conversations are first
    // looked for.
    dirs.extend(
        spaces
            .iter()
            .filter(|w| w.id == space)
            .filter_map(|w| w.dir.clone())
            // Home and the root are around everything: a space homed there lists nothing of its own.
            .filter(|dir| std::path::Path::new(dir).is_absolute() && !is_wide(dir)),
    );
    // And where its sleeping tabs were: a space asleep but one tab worked in every one of them.
    dirs.extend(
        spaces
            .iter()
            .filter(|w| w.id == space)
            .flat_map(|w| w.sleeping.iter())
            .map(|tab| tab.cwd.clone())
            // No look at the disk here: a gone directory comes back marked gone.
            .filter(|cwd| std::path::Path::new(cwd).is_absolute()),
    );
    dirs.sort();
    dirs.dedup();
    dirs
}
