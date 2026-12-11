//! The notice row's word about a machine running out of disk or memory, and the interface's
//! side of asking the daemon whether it is (`PressureRead`, told by `PressureChanged`).

use qoop_runtime::control::{AgentRow, Pressure};

/// What the interface knows of the machine's pressure: the daemon's last answer, and whether it
/// has to ask again. A new one asks at once, so a daemon already in trouble is heard on start.
#[derive(Default)]
pub struct Ask {
    /// What the daemon last said is wrong, if anything.
    pub now: Option<Pressure>,
    /// A read is out, or was answered and nothing has moved since.
    asked: bool,
    /// The daemon predates the question and said so: not asked again on this connection.
    refused: bool,
}

impl Ask {
    /// Whether to send the read now.
    pub fn due(&mut self) -> bool {
        let due = !self.refused && !self.asked;
        self.asked |= due;
        due
    }

    /// The daemon said it moved, or this client missed some news: ask again.
    pub fn stale(&mut self) {
        self.asked = false;
    }

    /// The daemon's answer. True when what is shown changed.
    pub fn answered(&mut self, said: Pressure) -> bool {
        let now = (said != Pressure::default()).then_some(said);
        std::mem::replace(&mut self.now, now.clone()) != now
    }

    /// The daemon does not know the question.
    pub fn refuse(&mut self) {
        self.refused = true;
    }
}

/// Bytes as a person reads them on this row: whole megabytes under a gigabyte, then tenths of
/// a gigabyte, in the decimal units the operating system's own tools use.
fn size(bytes: u64) -> String {
    if bytes < 1_000_000_000 {
        format!("{} MB", bytes / 1_000_000)
    } else {
        format!("{:.1} GB", bytes as f64 / 1e9)
    }
}

/// The agent named as everywhere else, `<space> / <name>`, or none when its tab is not listed.
fn who(terminal: u32, rows: &[AgentRow]) -> Option<String> {
    let row = rows.iter().find(|r| r.terminal == terminal)?;
    let name = qoop_runtime::agentref::name_of(
        row.agent_title.as_deref(),
        row.name.as_deref(),
        row.program.as_deref(),
    );
    Some(qoop_runtime::agentref::reference(
        row.space.as_deref(),
        &name,
    ))
}

/// The one line for the notice row, or none when the machine is fine. A full disk is the one
/// that loses work, so it comes first when both are low.
pub fn line(pressure: &Pressure, rows: &[AgentRow]) -> Option<String> {
    if let Some(free) = pressure.disk_free {
        return Some(format!("Disk almost full: {} free", size(free)));
    }
    if !pressure.memory {
        return None;
    }
    Some(
        match pressure
            .heaviest
            .and_then(|h| Some((who(h.terminal, rows)?, h.bytes)))
        {
            Some((name, bytes)) => format!(
                "Memory pressure is high; the heaviest agent is {name} ({})",
                size(bytes)
            ),
            None => "Memory pressure is high".to_string(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use qoop_runtime::control::Heaviest;

    /// A row as the daemon sends it: the fields a row cannot do without, and what is named.
    fn row(terminal: u32, space: Option<&str>, name: Option<&str>) -> AgentRow {
        serde_json::from_value(serde_json::json!({
            "terminal": terminal,
            "workspace": 1,
            "state": "working",
            "program": "claude",
            "agent": true,
            "space": space,
            "name": name,
        }))
        .expect("a row")
    }

    fn memory(terminal: u32, bytes: u64) -> Pressure {
        Pressure {
            memory: true,
            heaviest: Some(Heaviest { terminal, bytes }),
            ..Pressure::default()
        }
    }

    #[test]
    fn a_calm_machine_says_nothing() {
        assert_eq!(line(&Pressure::default(), &[]), None);
    }

    #[test]
    fn a_nearly_full_disk_says_how_much_is_free_and_names_nobody() {
        let said = |free| {
            line(
                &Pressure {
                    disk_free: Some(free),
                    ..Pressure::default()
                },
                &[row(1, Some("app"), Some("fix login"))],
            )
        };
        assert_eq!(
            said(3_100_000_000).as_deref(),
            Some("Disk almost full: 3.1 GB free")
        );
        assert_eq!(
            said(800_000_000).as_deref(),
            Some("Disk almost full: 800 MB free")
        );
        assert_eq!(said(0).as_deref(), Some("Disk almost full: 0 MB free"));
    }

    #[test]
    fn high_memory_names_the_heaviest_agent_the_way_the_rest_of_qoop_does() {
        let rows = [row(1, Some("app"), Some("fix login")), row(2, None, None)];
        assert_eq!(
            line(&memory(1, 4_200_000_000), &rows).as_deref(),
            Some("Memory pressure is high; the heaviest agent is app / fix login (4.2 GB)")
        );
        assert_eq!(
            line(&memory(2, 1_500_000_000), &rows).as_deref(),
            Some("Memory pressure is high; the heaviest agent is claude (1.5 GB)"),
            "no tab name and no space: the program"
        );
    }

    #[test]
    fn high_memory_without_a_nameable_agent_still_says_so() {
        assert_eq!(
            line(&memory(9, 4_200_000_000), &[row(1, None, None)]).as_deref(),
            Some("Memory pressure is high"),
            "its tab is not listed"
        );
        assert_eq!(
            line(
                &Pressure {
                    memory: true,
                    ..Pressure::default()
                },
                &[]
            )
            .as_deref(),
            Some("Memory pressure is high")
        );
    }

    #[test]
    fn a_full_disk_comes_before_high_memory() {
        let both = Pressure {
            disk_free: Some(2_000_000_000),
            ..memory(1, 4_200_000_000)
        };
        assert_eq!(
            line(&both, &[row(1, None, None)]).as_deref(),
            Some("Disk almost full: 2.0 GB free")
        );
    }

    #[test]
    fn the_read_goes_out_once_then_again_only_after_news() {
        let mut ask = Ask::default();
        assert!(ask.due(), "asked as the interface starts");
        assert!(!ask.due(), "and not again while nothing moved");
        ask.stale();
        assert!(ask.due(), "after the daemon said it moved");
    }

    #[test]
    fn an_answer_changes_what_is_shown_only_when_it_differs() {
        let mut ask = Ask::default();
        assert!(!ask.answered(Pressure::default()), "calm to calm");
        let low = Pressure {
            disk_free: Some(1_000_000_000),
            ..Pressure::default()
        };
        assert!(ask.answered(low.clone()));
        assert!(!ask.answered(low.clone()), "the same again");
        assert_eq!(ask.now, Some(low));
        assert!(
            ask.answered(Pressure::default()),
            "and it is gone when it clears"
        );
        assert_eq!(ask.now, None);
    }

    #[test]
    fn a_daemon_that_does_not_know_the_question_is_not_asked_again() {
        let mut ask = Ask::default();
        assert!(ask.due());
        ask.refuse();
        ask.stale();
        assert!(!ask.due());
    }
}
