//! `qoop doctor --report`: the facts a bug report needs, as one text to paste.
//!
//! A fixed list, each fact checked before it is printed: versions are version numbers, the
//! agent, the state and the rule are words qoop itself ships. So no path, tab name, host or
//! screen text can be in it. It is printed and never sent.

use std::io::{Read as _, Seek as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use qoop_runtime::control::{AgentRow, ControlRequest, ControlResponse};

/// How long one program may take to say its version.
const PATIENCE: Duration = Duration::from_secs(5);

/// An agent on this computer: its version when it said one, and what its hooks are.
struct Agent {
    name: &'static str,
    version: Option<String>,
    hooks: &'static str,
}

pub(crate) fn print(tab: Option<&str>) -> std::io::Result<()> {
    let row = tab.map(read);
    let text = text(
        &system(),
        &agents(),
        row.as_ref().and_then(|r| r.as_ref().ok()),
    );
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()?;
    if let Some(Err(why)) = row {
        eprintln!("qoop doctor: the tab is not in the report: {why}");
        std::process::exit(3);
    }
    Ok(())
}

fn text(system: &str, agents: &[Agent], row: Option<&AgentRow>) -> String {
    let mut text = format!("qoop {}\nsystem: {system}\n", env!("CARGO_PKG_VERSION"));
    for a in agents {
        let version = a.version.as_deref().unwrap_or("(version not read)");
        text.push_str(&format!("{} {version}, hooks: {}\n", a.name, a.hooks));
    }
    if agents.is_empty() {
        text.push_str("no agent found\n");
    }
    let Some(row) = row else { return text };
    let program = crate::hooks::agents()
        .into_iter()
        .find(|name| row.program.as_deref() == Some(name))
        .unwrap_or(if row.agent {
            "another agent"
        } else {
            "no agent"
        });
    let rule = match row.rule.as_deref() {
        None => "none",
        Some(rule) if rule == "known_agent_idle_fallback" || qoop_detect::is_shipped_rule(rule) => {
            rule
        }
        Some(_) => "one of your own",
    };
    text.push_str(&format!(
        "tab: {program}\n  state: {}\n  source: {}\n  rule: {rule}\n",
        word(&row.state),
        row.source.as_deref().map_or("none", word),
    ));
    text
}

/// One of the daemon's own words (`working`, `ScreenHeuristic`), and nothing that is not one.
fn word(said: &str) -> &str {
    if !said.is_empty() && said.chars().all(|c| c.is_ascii_alphabetic() || c == '_') {
        said
    } else {
        "unknown"
    }
}

/// The first version number in what a program said.
fn version_in(said: &str) -> Option<String> {
    said.split(|c: char| c.is_whitespace() || "(),".contains(c))
        .map(|w| w.strip_prefix('v').unwrap_or(w))
        .find(|w| {
            w.len() <= 40
                && w.starts_with(|c: char| c.is_ascii_digit())
                && w.contains('.')
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
        })
        .map(str::to_string)
}

/// The agents this computer has, each asked its version at the same time as the others.
fn agents() -> Vec<Agent> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = crate::hooks::states()
            .into_iter()
            .filter_map(|(name, hooks)| {
                let file = crate::hooks::binary_of(name)?;
                let version = scope.spawn(move || version_in(&said(&file, "--version")?));
                Some((name, hooks.split(':').next().unwrap_or(hooks), version))
            })
            .collect();
        asked
            .into_iter()
            .map(|(name, hooks, version)| Agent {
                name,
                version: version.join().ok().flatten(),
                hooks,
            })
            .collect()
    })
}

/// What a program prints for one argument, or nothing if it does not end in time. Into a file
/// and not a pipe: a child of it that stays would keep a pipe open.
fn said(program: &Path, arg: &str) -> Option<String> {
    let mut out = tempfile::tempfile().ok()?;
    let mut child = Command::new(program)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(out.try_clone().ok()?)
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > PATIENCE {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut text = Vec::new();
    out.rewind().ok()?;
    out.take(64 * 1024).read_to_end(&mut text).ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// The system, its version and the processor.
fn system() -> String {
    let (name, version) = if cfg!(target_os = "macos") {
        (
            "macOS".to_string(),
            said(Path::new("/usr/bin/sw_vers"), "-productVersion"),
        )
    } else {
        let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let field = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .map(|v| v.trim_matches('"').to_string())
        };
        // The short id (`ubuntu`): the long names are free text.
        (
            field("ID").unwrap_or_else(|| std::env::consts::OS.to_string()),
            field("VERSION_ID"),
        )
    };
    let version = version.as_deref().map(str::trim).unwrap_or_default();
    format!("{name} {version}, {}", std::env::consts::ARCH).replace(" ,", ",")
}

fn read(tab: &str) -> Result<AgentRow, String> {
    match crate::task::ask(
        ControlRequest::ListAgents {
            id: crate::request_id("doctor"),
        },
        Duration::from_secs(10),
    ) {
        Ok(ControlResponse::Agents { agents, .. }) => crate::resolve_target(&agents, tab).cloned(),
        Ok(ControlResponse::Failed { reason, .. }) => Err(reason),
        Ok(_) => Err("unexpected answer".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field of a row that can carry a path, a name or screen text is filled, and none
    /// of it is printed.
    #[test]
    fn a_report_holds_only_the_listed_facts() {
        let row = |program: &str, rule: &str, state: &str| -> AgentRow {
            serde_json::from_value(serde_json::json!({
                "terminal": 7, "workspace": 3, "generation": 1, "agent": true,
                "name": "SECRET tab", "space": "SECRET space", "behind": "SECRET",
                "agent_title": "SECRET title", "agent_session": "SECRET",
                "program": program, "state": state, "source": "Hook", "rule": rule,
                "manifest": "SECRET",
            }))
            .expect("a row")
        };
        let claude = [Agent {
            name: "claude",
            version: version_in("2.1.358 (Claude Code)"),
            hooks: "installed",
        }];
        let shipped = text(
            "macOS 15.3, aarch64",
            &claude,
            Some(&row("claude", "known_agent_idle_fallback", "idle")),
        );
        assert_eq!(
            shipped,
            format!(
                "qoop {}\nsystem: macOS 15.3, aarch64\nclaude 2.1.358, hooks: installed\n\
                 tab: claude\n  state: idle\n  source: Hook\n  rule: known_agent_idle_fallback\n",
                env!("CARGO_PKG_VERSION")
            )
        );
        let own = text(
            "x",
            &[],
            Some(&row("/home/SECRET/run", "SECRET_rule", "SECRET /a")),
        );
        assert!(!own.contains("SECRET"), "{own}");
        assert!(
            own.contains("tab: another agent\n  state: unknown"),
            "{own}"
        );
        assert!(own.contains("rule: one of your own"), "{own}");
    }

    #[test]
    fn only_a_version_number_is_taken_from_what_a_program_says() {
        let found = |said| version_in(said);
        assert_eq!(found("codex-cli 0.44.0\n").as_deref(), Some("0.44.0"));
        assert_eq!(found("v1.2.3-beta.1").as_deref(), Some("1.2.3-beta.1"));
        assert_eq!(found("error at /home/me/1.2/x on my.host"), None);
    }
}
