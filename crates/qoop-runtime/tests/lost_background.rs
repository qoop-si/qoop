//! What an agent ran in the background is written down, owed to it after a cold restore, and
//! told once at its session start.
//!
//! A restart or a reboot ends the agent's shells, monitors and sub agents, and Claude Code does
//! not restart them on resume. The agent believes a CI watch is still armed, and nothing says
//! otherwise.
//!
//! A stand in named `claude`, compiled rather than a shell script, because the daemon reads the
//! program's name off the process.

use std::path::Path;
use std::time::{Duration, Instant};

use qoop_runtime::control::{ControlRequest, ControlResponse, SubagentChange};
use qoop_runtime::{Daemon, paths};
use qoop_testkit::{PATIENCE, TestDaemon};

fn stand_in(dir: &Path) -> std::path::PathBuf {
    let source = dir.join("claude.rs");
    let program = r#"fn main() {
    let at = std::env::args().nth(1).unwrap();
    std::fs::write(at, std::process::id().to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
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
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    dir.join("claude")
}

fn is_claude(d: &TestDaemon, tab: u32) -> bool {
    d.agent(tab).is_some_and(|a| {
        matches!(&a.identity, qoop_domain::AgentIdentity::Known { program, .. } if program == "claude")
    })
}

async fn start_agent(
    d: &TestDaemon,
    c: &mut qoop_testkit::TestClient,
    tab: u32,
    dir: &Path,
) -> i32 {
    let claude = stand_in(dir);
    let pid_file = dir.join("pid");
    c.input_to(
        tab,
        format!("'{}' '{}'\n", claude.display(), pid_file.display()).as_bytes(),
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !(is_claude(d, tab) && pid_file.exists()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(is_claude(d, tab), "the stand in was never read as claude");
    std::fs::read_to_string(&pid_file)
        .expect("pid")
        .parse()
        .expect("a pid")
}

async fn report(
    d: &TestDaemon,
    c: &mut qoop_testkit::TestClient,
    tab: u32,
    change: SubagentChange,
) {
    let token = d
        .terminals()
        .get(tab)
        .expect("the tab")
        .token
        .as_str()
        .to_string();
    let answer = c
        .control(
            &ControlRequest::ReportSubagents {
                id: "bg".into(),
                terminal: tab,
                token,
                change,
                from: None,
            },
            PATIENCE,
        )
        .await;
    assert!(answer.is_some(), "no answer to the sub agent report");
}

async fn live(d: &TestDaemon, tab: u32) -> i64 {
    d.store().background_of(tab as i64).await.expect("row").0
}

async fn wait_live(d: &TestDaemon, tab: u32, want: i64, within: Duration) -> i64 {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline && live(d, tab).await != want {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    live(d, tab).await
}

/// The count is written when it moves, kept while the agent is there, and dropped once it has
/// stayed at zero for the grace, or the agent is gone for good.
#[tokio::test]
async fn background_work_is_written_down_and_dropped_when_it_ends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = TestDaemon::start().await;
    let tab = d.terminals().streams()[0];
    let mut c = d.attach("bg").await;
    let pid = start_agent(&d, &mut c, tab, dir.path()).await;

    report(&d, &mut c, tab, SubagentChange::Started("w1".into())).await;
    report(&d, &mut c, tab, SubagentChange::Started("w2".into())).await;
    assert_eq!(
        wait_live(&d, tab, 2, Duration::from_secs(5)).await,
        2,
        "two sub agents running"
    );

    // Ended: not erased at once (a screen without its footer reads the same), only after the
    // zero has held for the grace.
    report(&d, &mut c, tab, SubagentChange::Ended("w1".into())).await;
    report(&d, &mut c, tab, SubagentChange::Ended("w2".into())).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        live(&d, tab).await > 0,
        "a zero erased the last count before the grace was over"
    );
    assert_eq!(
        wait_live(&d, tab, 0, Duration::from_secs(15)).await,
        0,
        "a zero that held was never written"
    );

    // The person quits the agent with a job running: nothing is owed after the grace.
    report(&d, &mut c, tab, SubagentChange::Started("w3".into())).await;
    assert_eq!(wait_live(&d, tab, 1, Duration::from_secs(5)).await, 1);
    // SAFETY: kill with a pid this test started and a valid signal.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    // Gone for a moment, as in a reboot: kept (a daemon dying now leaves it).
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        live(&d, tab).await,
        1,
        "the count was dropped inside the grace, so a reboot would forget it"
    );
    assert_eq!(
        wait_live(&d, tab, 0, Duration::from_secs(20)).await,
        0,
        "an agent that stayed gone past the grace still owes an announcement"
    );
}

/// A cold restore of a resumed agent moves `live` to `lost` and marks its row; any other
/// outcome owes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_restore_keeps_what_the_resumed_agent_lost_and_nothing_else() {
    let dir = tempfile::tempdir().expect("a directory");
    std::fs::set_permissions(
        dir.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .expect("chmod");
    paths::ensure_private_dir(dir.path()).expect("a private directory");
    let held = tempfile::tempdir().expect("a directory");
    let base = std::fs::canonicalize(held.path()).expect("a real path");
    let overrides = base.join("overrides");
    std::fs::create_dir(&overrides).expect("mkdir");
    std::fs::write(
        overrides.join("bgrestore-xyz.toml"),
        format!(
            "id = \"bgrestore-xyz\"\nversion = \"test\"\n[resume]\nlatest = [\"/usr/bin/touch\", \"{}\"]\n",
            base.join("resumed").display()
        ),
    )
    .expect("an override");
    assert!(qoop_detect::reload_overrides(&overrides).errors.is_empty());

    let (resumed, gone, plain) = {
        let daemon = Daemon::bind(dir.path(), Path::new("/bin/sh"))
            .await
            .expect("binds");
        let (terminals, store, workspace) =
            (daemon.terminals(), daemon.store(), daemon.workspace());
        let mut ids = Vec::new();
        for (cwd, agent) in [
            (base.display().to_string(), Some("bgrestore-xyz")),
            ("/qoop-test-nowhere/work".to_string(), Some("bgrestore-xyz")),
            (base.display().to_string(), None),
        ] {
            let id = terminals.mint();
            store
                .create_terminal(id as i64, workspace, cwd, "/bin/sh".into())
                .await
                .expect("a row");
            if let Some(agent) = agent {
                store
                    .set_agent(id as i64, Some(agent.into()), Some("session-x".into()))
                    .await
                    .expect("an agent");
            }
            store.set_background_live(id as i64, 3).await.expect("jobs");
            ids.push(id);
        }
        (ids[0], ids[1], ids[2])
    };
    // The tests beside this one fork shells and compilers in this process, and a child
    // forked before the drop holds the listener until it execs. A bind in that gap finds
    // the socket still answering.
    qoop_testkit::wait_until_unlistened(&paths::socket_path(dir.path())).await;

    let daemon = Daemon::bind(dir.path(), Path::new("/bin/sh"))
        .await
        .expect("binds");
    let (store, agents) = (daemon.store(), daemon.agents());
    assert_eq!(
        store.background_of(resumed as i64).await.unwrap(),
        (0, 3),
        "the resumed agent's jobs are lost, not live"
    );
    assert_eq!(agents.lost_background_of(resumed), 3, "its row says so");
    for (tab, why) in [
        (gone, "a folder that is gone is not resumed"),
        (plain, "a plain shell had no agent"),
    ] {
        assert_eq!(
            store.background_of(tab as i64).await.unwrap(),
            (0, 0),
            "{why}: nothing is owed"
        );
        assert_eq!(agents.lost_background_of(tab), 0, "{why}");
    }
}

async fn read(
    c: &mut qoop_testkit::TestClient,
    tab: u32,
    token: &str,
    lost: bool,
) -> ControlResponse {
    c.control(
        &ControlRequest::TaskRead {
            id: "r".into(),
            board: false,
            task: None,
            terminal: Some(tab),
            token: Some(token.to_string()),
            before: None,
            lost,
        },
        PATIENCE,
    )
    .await
    .expect("an answer")
}

fn told(answer: &ControlResponse) -> Option<usize> {
    match answer {
        ControlResponse::Tasks {
            lost_background, ..
        } => *lost_background,
        other => panic!("expected tasks, got {other:?}"),
    }
}

/// Told once, only to a read that asks and proves it is the terminal, and the row's marker
/// goes with the telling.
#[tokio::test]
async fn the_agent_is_told_once_and_only_when_it_asks() {
    let d = TestDaemon::start().await;
    let tab = d.terminals().streams()[0];
    let mut c = d.attach("told").await;
    let token = d
        .terminals()
        .get(tab)
        .expect("the tab")
        .token
        .as_str()
        .to_string();
    d.store()
        .set_background_live(tab as i64, 2)
        .await
        .expect("jobs");
    assert_eq!(
        d.store().lose_background(tab as i64).await.expect("lost"),
        2
    );
    d.agents_arc().set_lost_background(tab, 2);

    // A read that does not ask, and one with a token that is not the terminal's, take nothing.
    assert_eq!(told(&read(&mut c, tab, &token, false).await), None);
    let bad = read(&mut c, tab, "not-the-token", true).await;
    assert!(matches!(bad, ControlResponse::Failed { .. }), "{bad:?}");
    assert_eq!(d.store().background_of(tab as i64).await.unwrap(), (0, 2));
    assert_eq!(d.agents_arc().lost_background_of(tab), 2);

    assert_eq!(told(&read(&mut c, tab, &token, true).await), Some(2));
    assert_eq!(
        told(&read(&mut c, tab, &token, true).await),
        None,
        "told twice"
    );
    assert_eq!(d.store().background_of(tab as i64).await.unwrap(), (0, 0));
    assert_eq!(
        d.agents_arc().lost_background_of(tab),
        0,
        "the marker outlived the telling"
    );
}
