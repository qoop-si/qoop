//! `SetParked`: an agent sets itself aside from inside its own turn (`qoop park`) and reads
//! parked once the turn ends; a terminal that is no agent is refused; a park never hides
//! what waits on a person.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qoop_runtime::control::{AgentRow, ControlRequest, ControlResponse, ParkUntil, TaskOp};
use qoop_testkit::{TestClient, TestDaemon};

const PATIENCE: Duration = Duration::from_secs(5);

async fn row(asker: &mut TestClient, terminal: u32) -> AgentRow {
    // Boxed: a control call holds a 64 KiB read buffer, see news.rs.
    match Box::pin(asker.control(&ControlRequest::ListAgents { id: "rows".into() }, PATIENCE)).await
    {
        Some(ControlResponse::Agents { agents, .. }) => agents
            .into_iter()
            .find(|row| row.terminal == terminal)
            .expect("a row for the terminal"),
        other => panic!("no index: {other:?}"),
    }
}

async fn status(asker: &mut TestClient, terminal: u32) -> String {
    row(asker, terminal).await.status.unwrap_or_default()
}

async fn report(hook: &mut TestClient, terminal: u32, token: &str, state: &str, event: &str) {
    let answer = Box::pin(hook.control(
        &ControlRequest::ReportAgentState {
            from: None,
            id: format!("{state}-{event}"),
            terminal,
            token: token.into(),
            state: state.into(),
            visible_blocker: false,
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
        !matches!(answer, Some(ControlResponse::Failed { .. }) | None),
        "the report was refused: {answer:?}"
    );
}

async fn park(c: &mut TestClient, terminal: u32, on: bool) -> ControlResponse {
    park_until(c, terminal, on, None).await
}

async fn park_until(
    c: &mut TestClient,
    terminal: u32,
    on: bool,
    until: Option<ParkUntil>,
) -> ControlResponse {
    Box::pin(c.control(
        &ControlRequest::SetParked {
            id: format!("park-{on}"),
            terminal,
            on,
            until,
            by: None,
            token: None,
        },
        PATIENCE,
    ))
    .await
    .expect("an answer")
}

/// A hook's failed report with its label, as the Claude hook sends a StopFailure.
async fn report_failed(hook: &mut TestClient, terminal: u32, token: &str, label: &str) {
    let answer = Box::pin(hook.control(
        &ControlRequest::ReportAgentState {
            from: None,
            id: "failed".into(),
            terminal,
            token: token.into(),
            state: "failed".into(),
            visible_blocker: false,
            visible_idle: false,
            visible_working: false,
            clock: 0,
            session: None,
            event: Some("failed".into()),
            label: Some(label.into()),
            said: None,
        },
        PATIENCE,
    ))
    .await;
    assert!(
        !matches!(answer, Some(ControlResponse::Failed { .. }) | None),
        "the report was refused: {answer:?}"
    );
}

/// A program named `claude` that draws nothing and waits: the daemon reads the terminal as an
/// agent from the process alone, and no screen evidence disagrees with what a hook says.
fn stand_in(dir: &Path) -> PathBuf {
    let source = dir.join("stand_in.rs");
    std::fs::write(
        &source,
        "fn main() { std::thread::sleep(std::time::Duration::from_secs(120)); }",
    )
    .expect("write");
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

/// Run the stand in in the daemon's first tab and wait until it reads as an agent.
async fn become_agent(d: &TestDaemon, claude: &Path) -> u32 {
    become_agent_in(d, d.terminals().streams()[0], claude).await
}

/// Run the stand in in `tab` and wait until it reads as an agent.
async fn become_agent_in(d: &TestDaemon, tab: u32, claude: &Path) -> u32 {
    let mut c = d.attach("park-agent").await;
    c.input_to(tab, format!("'{}'\n", claude.display()).as_bytes())
        .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if d.agent(tab).is_some_and(|a| {
            matches!(
                &a.identity,
                qoop_domain::AgentIdentity::Known { agent: true, .. }
            )
        }) {
            return tab;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "the stand in was never read as an agent: {:?}",
        d.agent(tab)
    );
}

fn token_of(d: &TestDaemon, terminal: u32) -> String {
    d.terminals()
        .get(terminal)
        .expect("the terminal")
        .token
        .as_str()
        .to_string()
}

#[tokio::test]
async fn a_terminal_that_is_no_agent_is_not_parked_and_can_always_be_taken_back() {
    let d = TestDaemon::start().await;
    let terminal = d.terminals().streams()[0];
    let mut asker = d.attach("qoop-agents").await;

    match park(&mut asker, terminal, true).await {
        ControlResponse::Failed { reason, .. } => {
            assert!(reason.contains("only an agent"), "{reason}");
        }
        other => panic!("a shell was parked: {other:?}"),
    }
    assert!(!row(&mut asker, terminal).await.parked);
    // Taking a park back is never refused: it clears one a gone agent left behind.
    assert!(matches!(
        park(&mut asker, terminal, false).await,
        ControlResponse::Renamed { .. }
    ));
}

#[tokio::test]
async fn an_agent_parks_itself_mid_turn_and_reads_parked_once_the_turn_ends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let claude = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = become_agent(&d, &claude).await;
    let token = token_of(&d, terminal);
    let mut hook = d.attach("hook").await;
    let mut asker = d.attach("qoop-agents").await;

    report(&mut hook, terminal, &token, "working", "user").await;
    // The agent runs `qoop park` inside its own turn: accepted, and still work to look at.
    assert!(matches!(
        park(&mut asker, terminal, true).await,
        ControlResponse::Renamed { .. }
    ));
    assert_eq!(status(&mut asker, terminal).await, "working");
    report(&mut hook, terminal, &token, "idle", "done").await;
    assert_eq!(status(&mut asker, terminal).await, "parked");

    // Taken back, the finish nobody looked at is news again.
    assert!(matches!(
        park(&mut asker, terminal, false).await,
        ControlResponse::Renamed { .. }
    ));
    assert_eq!(status(&mut asker, terminal).await, "done");
}

#[tokio::test]
async fn a_park_never_hides_a_task_waiting_on_the_owner() {
    let dir = tempfile::tempdir().expect("tempdir");
    let claude = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = become_agent(&d, &claude).await;
    let token = token_of(&d, terminal);
    let mut hook = d.attach("hook").await;
    let mut asker = d.attach("qoop-agents").await;
    report(&mut hook, terminal, &token, "working", "user").await;
    report(&mut hook, terminal, &token, "idle", "done").await;
    let write = |id: &str, action| ControlRequest::TaskWrite {
        id: id.into(),
        terminal: Some(terminal),
        token: Some(token.clone()),
        task: None,
        action,
    };
    let began = hook.control(&write("new", TaskOp::Begin), PATIENCE).await;
    assert!(matches!(began, Some(ControlResponse::TaskWritten { .. })));
    let stage = TaskOp::Stage {
        stage: "waiting-human".into(),
    };
    let wrote = hook.control(&write("wait", stage), PATIENCE).await;
    assert!(matches!(wrote, Some(ControlResponse::TaskWritten { .. })));

    assert!(matches!(
        park(&mut asker, terminal, true).await,
        ControlResponse::Renamed { .. }
    ));
    assert_eq!(status(&mut asker, terminal).await, "blocked");
}

/// A clock time on this machine's zone `ahead` seconds from now, as Claude writes a reset:
/// `3pm`, `3:40pm`.
fn reset_words(ahead: i64) -> String {
    let wall = (qoop_runtime::schedule::system_zone().local)(qoop_runtime::store::now() + ahead);
    let (hour, half) = match wall.hour {
        0 => (12, "am"),
        h @ 1..=11 => (h, "am"),
        12 => (12, "pm"),
        h => (h - 12, "pm"),
    };
    format!("{hour}:{:02}{half}", wall.minute)
}

#[tokio::test]
async fn a_park_until_a_moment_ends_by_itself() {
    let dir = tempfile::tempdir().expect("tempdir");
    let claude = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = become_agent(&d, &claude).await;
    let token = token_of(&d, terminal);
    let mut hook = d.attach("hook").await;
    let mut asker = d.attach("qoop-agents").await;
    report(&mut hook, terminal, &token, "working", "user").await;
    report(&mut hook, terminal, &token, "idle", "done").await;

    let now = qoop_runtime::store::now();
    match park_until(&mut asker, terminal, true, Some(ParkUntil::At(now - 1))).await {
        ControlResponse::Failed { reason, .. } => assert!(reason.contains("passed"), "{reason}"),
        other => panic!("a moment gone was taken: {other:?}"),
    }
    assert!(!row(&mut asker, terminal).await.parked);
    let until = now + 2;
    match park_until(&mut asker, terminal, true, Some(ParkUntil::At(until))).await {
        ControlResponse::Parked { until: said, .. } => assert_eq!(said, until),
        other => panic!("not parked until a moment: {other:?}"),
    }
    assert_eq!(status(&mut asker, terminal).await, "parked");
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && row(&mut asker, terminal).await.parked {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !row(&mut asker, terminal).await.parked,
        "the park never ended"
    );
    assert_eq!(status(&mut asker, terminal).await, "done");
}

#[tokio::test]
async fn a_park_until_the_limit_resets_reads_the_reset_off_the_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let claude = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = become_agent(&d, &claude).await;
    let token = token_of(&d, terminal);
    let mut hook = d.attach("hook").await;
    let mut asker = d.attach("qoop-agents").await;
    report(&mut hook, terminal, &token, "working", "user").await;

    // A failure that is no usage limit has no reset to wait for.
    report_failed(&mut hook, terminal, &token, "authentication_failed").await;
    match park_until(&mut asker, terminal, true, Some(ParkUntil::Reset)).await {
        ControlResponse::Failed { reason, .. } => {
            assert!(reason.contains("usage limit"), "{reason}");
        }
        other => panic!("parked until no reset: {other:?}"),
    }
    assert!(!row(&mut asker, terminal).await.parked);

    report(&mut hook, terminal, &token, "working", "user").await;
    let words = reset_words(2 * 3600);
    report_failed(
        &mut hook,
        terminal,
        &token,
        &format!("rate_limit resets {words}"),
    )
    .await;
    let now = qoop_runtime::store::now();
    match park_until(&mut asker, terminal, true, Some(ParkUntil::Reset)).await {
        ControlResponse::Parked { until, .. } => {
            // The minute it names, a minute on: within two of two hours from now.
            assert!(
                (now + 2 * 3600 - 120..=now + 2 * 3600 + 120).contains(&until),
                "{words}: {until} is not about two hours from {now}"
            );
        }
        other => panic!("not parked until the reset: {other:?}"),
    }
    assert!(row(&mut asker, terminal).await.parked);
}

#[tokio::test]
async fn a_person_in_a_shell_parks_another_terminals_agent_and_a_worker_does_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    let claude = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = become_agent(&d, &claude).await;
    let mut asker = d.attach("qoop-agents").await;
    let created = Box::pin(asker.control(
        &ControlRequest::CreateTerminal {
            id: "shell".into(),
            cwd: None,
            workspace: None,
            name: None,
        },
        PATIENCE,
    ))
    .await;
    let Some(ControlResponse::TerminalCreated {
        terminal: shell, ..
    }) = created
    else {
        panic!("no second terminal: {created:?}");
    };
    let token = token_of(&d, shell);
    let park_from = |id: &str, on: bool| ControlRequest::SetParked {
        id: id.into(),
        terminal,
        on,
        until: None,
        by: Some(shell),
        token: Some(token.clone()),
    };

    // A person typing `qoop park --tab` in a shell of their own.
    let answer = Box::pin(asker.control(&park_from("person", true), PATIENCE)).await;
    assert!(
        matches!(answer, Some(ControlResponse::Renamed { .. })),
        "{answer:?}"
    );
    assert!(row(&mut asker, terminal).await.parked);
    let answer = Box::pin(asker.control(&park_from("back", false), PATIENCE)).await;
    assert!(
        matches!(answer, Some(ControlResponse::Renamed { .. })),
        "{answer:?}"
    );

    // An agent in that shell now: a worker, outside qass's space.
    become_agent_in(&d, shell, &claude).await;
    match Box::pin(asker.control(&park_from("worker", true), PATIENCE)).await {
        Some(ControlResponse::Failed { reason, .. }) => {
            assert!(reason.contains("another terminal's agent"), "{reason}");
        }
        other => panic!("a worker parked another agent: {other:?}"),
    }
    assert!(!row(&mut asker, terminal).await.parked);
}

/// The heart of `--until reset`: at the moment the limit lifts, the park ends and `continue` is
/// typed into the agent it stopped. The limit names the current minute, so the park ends at the
/// start of the next one (the reset's minute and the minute added): a wait of about a minute.
#[tokio::test]
async fn a_park_until_the_limit_resets_tells_the_agent_to_continue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let claude = stand_in(dir.path());
    let d = TestDaemon::start().await;
    let terminal = become_agent(&d, &claude).await;
    let token = token_of(&d, terminal);
    let mut hook = d.attach("hook").await;
    let mut asker = d.attach("qoop-agents").await;
    let mut screen = d.attach("screen").await;
    report(&mut hook, terminal, &token, "working", "user").await;
    // Not in the last seconds of a minute: the park must be made inside the minute it names.
    let second = qoop_runtime::store::now().rem_euclid(60);
    if second >= 45 {
        tokio::time::sleep(Duration::from_secs(61 - second as u64)).await;
    }
    let words = reset_words(0);
    report_failed(
        &mut hook,
        terminal,
        &token,
        &format!("rate_limit resets {words}"),
    )
    .await;
    let until = match park_until(&mut asker, terminal, true, Some(ParkUntil::Reset)).await {
        ControlResponse::Parked { until, .. } => until,
        other => panic!("not parked until the reset: {other:?}"),
    };
    let now = qoop_runtime::store::now();
    assert!(
        until > now && until <= now + 61,
        "{words}: {until} from {now}"
    );
    assert!(row(&mut asker, terminal).await.parked);
    let left = Duration::from_secs(u64::try_from(until - now).unwrap_or(0));
    assert!(
        screen
            .wait_for_text_on(terminal, "continue", left + Duration::from_secs(10))
            .await,
        "the agent was never told to continue"
    );
    // A new client: the one that asked read nothing while it waited, and may have been let go.
    let mut after = d.attach("after").await;
    assert!(
        !row(&mut after, terminal).await.parked,
        "the park did not end"
    );
}
