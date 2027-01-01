//! A dialog on the screen keeps its tab blocked until it is gone. Claude Code shows the
//! permission dialog of a sub-agent while the lead goes on: the lead's hooks say `working` and
//! `idle` over a dialog that still waits, and a quiet screen gives no other reason to look.

use std::path::{Path, PathBuf};
use std::time::Duration;

use qoop_runtime::control::{AgentRow, ControlRequest, ControlResponse};
use qoop_testkit::{PATIENCE, TestClient, TestDaemon};

/// A stand-in the daemon knows as Claude Code: it draws a permission dialog as Claude Code does
/// and then says nothing. `M` asks again, `t` shows the transcript over it, `w` leaves words no
/// rule reads, any other key the empty composer.
fn stand_in(dir: &Path) -> PathBuf {
    let source = dir.join("claude.rs");
    let program = r#"use std::io::{Read, Write};
const RULE: &str = "────────────────────────────────────────";
fn draw(text: &str) {
    let mut out = std::io::stdout();
    write!(out, "\x1b[2J\x1b[H{text}").unwrap();
    out.flush().unwrap();
}
fn dialog() {
    draw(&format!("● The lead goes on\r\n\r\n{RULE}\r\n Bash command\r\n\r\n   rm -rf build\r\n\r\n Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. No\r\n\r\n Esc to cancel\r\n"));
}
fn main() {
    let _ = std::process::Command::new("stty").args(["-icanon", "-echo", "min", "1"]).status();
    dialog();
    for byte in std::io::stdin().lock().bytes() {
        match byte.unwrap() {
            b'M' => dialog(),
            b't' => draw("● Earlier words\r\n\r\n  Showing detailed transcript · ctrl+o to toggle\r\n"),
            b'w' => draw("● Running it\r\n"),
            _ => draw(&format!("● Answered\r\n\r\n{RULE}\r\n❯ \r\n{RULE}\r\n  ? for shortcuts\r\n")),
        }
    }
}
"#;
    std::fs::write(&source, program).expect("write");
    let built = std::process::Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(dir.join("claude"))
        .output()
        .expect("run rustc");
    assert!(
        built.status.success(),
        "the stand in did not build: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    dir.join("claude")
}

async fn row(client: &mut TestClient, terminal: u32) -> AgentRow {
    match Box::pin(client.control(&ControlRequest::ListAgents { id: "l".into() }, PATIENCE)).await {
        Some(ControlResponse::Agents { agents, .. }) => agents
            .into_iter()
            .find(|row| row.terminal == terminal)
            .expect("the terminal is listed"),
        other => panic!("no listing: {other:?}"),
    }
}

async fn until(client: &mut TestClient, terminal: u32, state: &str) -> AgentRow {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let row = row(client, terminal).await;
        if row.state == state {
            return row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "never {state}: {row:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// What the lead's own hook says, accepted by the daemon.
async fn report(hook: &mut TestClient, terminal: u32, token: &str, state: &str, event: &str) {
    let reported = Box::pin(hook.control(
        &ControlRequest::ReportAgentState {
            from: None,
            id: "r".into(),
            terminal,
            token: token.to_string(),
            state: state.into(),
            visible_blocker: state == "blocked",
            visible_idle: false,
            visible_working: false,
            clock: 0,
            session: None,
            event: Some(event.into()),
            label: None,
            said: None,
        },
        PATIENCE,
    ))
    .await;
    assert!(
        matches!(reported, Some(ControlResponse::AgentStateReported { .. })),
        "the hook report was refused: {reported:?}"
    );
}

#[tokio::test]
async fn a_dialog_that_stands_outlives_what_the_leads_hooks_say() {
    let dir = tempfile::tempdir().expect("tempdir");
    let agent = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = d.terminals().streams()[0];
    let token = d
        .terminals()
        .get(terminal)
        .expect("the terminal")
        .token
        .as_str()
        .to_string();
    let mut owner = d.attach("owner").await;
    let mut index = d.attach("qoop-watch").await;
    owner
        .input_to(terminal, format!("'{}'\n", agent.display()).as_bytes())
        .await;
    let asked = until(&mut index, terminal, "blocked").await;
    assert_eq!(asked.rule.as_deref(), Some("permission_dialog"));
    let seal = asked.menu_seal.expect("a seal to answer with");

    // The agent's own hook says so too, as Claude Code's notification does some seconds in. The
    // lead runs a tool and then ends its turn. Nothing is drawn, so the dialog waits on,
    // and it is the same wait: no moment without it, no second alert, the same seal.
    report(&mut owner, terminal, &token, "blocked", "blocked").await;
    report(&mut owner, terminal, &token, "working", "tool").await;
    assert_eq!(row(&mut index, terminal).await.state, "blocked");
    report(&mut owner, terminal, &token, "idle", "done").await;
    for _ in 0..10 {
        let now = row(&mut index, terminal).await;
        assert_eq!(now.state, "blocked", "{now:?}");
        assert_eq!(now.menu_seal, Some(seal), "the same question");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Answered: the dialog goes, and the lead's turn is over.
    owner.input_to(terminal, b"1").await;
    until(&mut index, terminal, "idle").await;

    // The next one blocks again, and a tool reported while it stands is believed once it is
    // gone: the screen then shows nothing any rule reads.
    owner.input_to(terminal, b"M").await;
    let again = until(&mut index, terminal, "blocked").await;
    assert_ne!(again.menu_seal, Some(seal), "another turn of it");
    report(&mut owner, terminal, &token, "working", "tool").await;
    assert_eq!(row(&mut index, terminal).await.state, "blocked");
    // The transcript over it hides the dialog and ends nothing.
    owner.input_to(terminal, b"t").await;
    for _ in 0..10 {
        assert_eq!(row(&mut index, terminal).await.state, "blocked");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    owner.input_to(terminal, b"w").await;
    until(&mut index, terminal, "working").await;
}
