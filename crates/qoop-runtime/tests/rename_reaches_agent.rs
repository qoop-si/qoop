//! A conversation renamed in the sidebar is renamed in the agent too: the daemon runs Claude
//! Code's own non-interactive `/rename` over the conversation's transcript.
//!
//! A stand in named `claude`, compiled, is the tab's agent (the daemon reads the program off the
//! process name); a script named `claude` first on the daemon's `PATH` records how it was run.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use qoop_runtime::control::{ControlRequest, ControlResponse};
use qoop_testkit::TestDaemon;

const SESSION: &str = "5a1e0b2c-7d3f-4e8a-9b6c-0d1e2f3a4b5c";

fn stand_in(dir: &Path) -> std::path::PathBuf {
    let source = dir.join("agent.rs");
    std::fs::write(
        &source,
        "fn main() { println!(\"> ready\"); std::thread::sleep(std::time::Duration::from_secs(60)); }",
    )
    .expect("write");
    let out = dir.join("claude");
    let built = std::process::Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&out)
        .output()
        .expect("run rustc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    out
}

#[tokio::test]
async fn a_renamed_conversation_is_renamed_inside_claude() {
    let dir = tempfile::tempdir().expect("tempdir");
    let agent = stand_in(dir.path());
    // The `claude` the daemon runs to rename: it only records its arguments.
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let seen = dir.path().join("seen");
    let script = bin.join("claude");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", seen.display()),
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("mode");
    // The conversation's transcript, in the config directory the daemon reads.
    let config = dir.path().join("config");
    let project = config.join("projects/-w");
    std::fs::create_dir_all(&project).expect("project");
    let transcript = project.join(format!("{SESSION}.jsonl"));
    std::fs::write(&transcript, "{\"type\":\"user\"}\n").expect("transcript");
    // SAFETY: the only test in this binary, before its daemon exists; nothing else writes the
    // environment.
    unsafe {
        std::env::set_var("PATH", &bin);
        std::env::set_var("CLAUDE_CONFIG_DIR", &config);
    }

    let d = TestDaemon::start().await;
    let mut c = d.attach("renamer").await;
    let tab = d.terminals().streams()[0];
    c.input_to(tab, format!("'{}'\n", agent.display()).as_bytes())
        .await;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until
        && !d.agent(tab).is_some_and(|a| {
            matches!(&a.identity, qoop_domain::AgentIdentity::Known { program, .. } if program == "claude")
        })
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let token = d
        .terminals()
        .get(tab)
        .expect("tab")
        .token
        .as_str()
        .to_string();
    let reported = c
        .control(
            &ControlRequest::ReportAgentSession {
                from: None,
                id: "session".into(),
                terminal: tab,
                token,
                session: SESSION.into(),
            },
            qoop_testkit::PATIENCE,
        )
        .await;
    assert!(
        matches!(reported, Some(ControlResponse::AgentStateReported { .. })),
        "{reported:?}"
    );
    let named = c
        .control(
            &ControlRequest::RenameSession {
                id: "name".into(),
                terminal: tab,
                title: Some("  sidebar   name ".into()),
            },
            qoop_testkit::PATIENCE,
        )
        .await;
    assert!(
        matches!(named, Some(ControlResponse::Renamed { .. })),
        "{named:?}"
    );

    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until && !seen.exists() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let args = std::fs::read_to_string(&seen).expect("claude was never run");
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(lines[..3], ["-p", "/rename sidebar name", "--resume"]);
    // The daemon names the file as the disk does (`/private/var` for `/var` on macOS).
    assert_eq!(
        std::fs::canonicalize(lines[3]).expect("transcript"),
        std::fs::canonicalize(&transcript).expect("transcript")
    );
}
