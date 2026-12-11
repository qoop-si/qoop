//! An agent that was killed in a live tab is remembered as exited, and `wake` on that tab
//! resumes it.
//!
//! The row of a tab whose agent is gone reads as a plain shell, so a client could not tell a
//! person's `/exit` from a kill. The daemon tells them apart by what it saw at the moment the
//! agent left: a shell that reported a nonzero status, and nobody typing for a minute.
//!
//! A stand in named `claude`, compiled, is the agent (the daemon reads the program off the
//! process name). The shell is zsh, because only zsh and bash report a command's status.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use qoop_domain::ClientId;
use qoop_runtime::control::{ControlRequest, ControlResponse};
use qoop_runtime::daemon::ClientCommand;
use qoop_testkit::{PATIENCE, TestClient, TestDaemon};

const SESSION: &str = "5a1e0b2c-7d3f-4e8a-9b6c-0d1e2f3a4b5c";
const ZSH: &str = "/bin/zsh";

struct Env {
    /// Holds the stand in, the recording `claude` and the config; lives as long as the binary.
    dir: tempfile::TempDir,
}

impl Env {
    fn stand_in(&self) -> PathBuf {
        self.dir.path().join("stand/claude")
    }

    /// The file the `claude` on `PATH` writes its arguments to.
    fn seen(&self) -> PathBuf {
        self.dir.path().join("seen")
    }

    /// The `CLAUDE_CONFIG_DIR` and the `ANTHROPIC_API_KEY` that run of `claude` was given.
    fn seen_env(&self) -> PathBuf {
        self.dir.path().join("seen-env")
    }
}

/// The environment every daemon of this binary inherits, written once: the tests run side by
/// side in one process.
fn env() -> &'static Env {
    static ENV: OnceLock<Env> = OnceLock::new();
    ENV.get_or_init(|| {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let stand = root.join("stand");
        std::fs::create_dir_all(&stand).expect("stand");
        // Writes its pid, then lives for the given seconds.
        let source = stand.join("claude.rs");
        std::fs::write(
            &source,
            r#"fn main() {
    // Flags are the launch's, not this program's: only the positionals are read.
    let mut args = std::env::args().skip(1).filter(|a| !a.starts_with("--"));
    std::fs::write(args.next().unwrap(), std::process::id().to_string()).unwrap();
    println!("> ready");
    let secs: u64 = args.next().unwrap().parse().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(secs));
}
"#,
        )
        .expect("write");
        let built = std::process::Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(stand.join("claude"))
            .output()
            .expect("run rustc");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        // The `claude` a resume runs: it only records its arguments.
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let script = bin.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$CLAUDE_CONFIG_DIR\" \"${{ANTHROPIC_API_KEY-unset}}\" > '{}'\nprintf '%s\\n' \"$@\" > '{}'\n",
                root.join("seen-env").display(),
                root.join("seen").display()
            ),
        )
        .expect("script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("mode");
        // The conversation's transcript, where the daemon looks for it.
        let config = root.join("config");
        let project = config.join("projects/-w");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(
            project.join(format!("{SESSION}.jsonl")),
            "{\"type\":\"user\"}\n",
        )
        .expect("transcript");
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::write(home.join(".zshrc"), "PROMPT='t> '\n").expect("zshrc");
        // SAFETY: runs once, before the first daemon of this binary starts; nothing else here
        // writes the environment.
        unsafe {
            std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
            std::env::set_var("CLAUDE_CONFIG_DIR", &config);
            std::env::set_var("HOME", &home);
            std::env::remove_var("ZDOTDIR");
            std::env::remove_var("QOOP_ZDOTDIR");
            // Debian's and Ubuntu's /etc/zsh/zshrc run compinit, which stops at a question.
            std::env::set_var("skip_global_compinit", "1");
        }
        Env { dir }
    })
}

/// A daemon whose zsh starts in the environment above: it is set before the daemon exists,
/// since a shell reads its startup files as it starts.
async fn daemon() -> TestDaemon {
    env();
    TestDaemon::start_with_shell(Path::new(ZSH)).await
}

fn is_claude(d: &TestDaemon, tab: u32) -> bool {
    d.agent(tab).is_some_and(|a| {
        matches!(&a.identity, qoop_domain::AgentIdentity::Known { program, .. } if program == "claude")
    })
}

/// Starts the stand in, typed as a person would (`person`), or sent the way a restore types a
/// resume line, which the daemon does not count as typing (every wire client's input does).
/// Answers its pid. `assign` is shell assignments before the command (its environment) and
/// `flags` the flags after it, which is how a launch gets what a resume has to repeat.
async fn start_agent(
    d: &TestDaemon,
    person: bool,
    secs: u64,
    assign: &str,
    flags: &str,
) -> (TestClient, u32, i32) {
    let env = env();
    let mut c = d.attach("exited").await;
    let tab = d.terminals().streams()[0];
    assert!(c.wait_for_text("t>", PATIENCE).await, "no prompt");
    let pid_file = env.dir.path().join(format!("pid-{tab}-{person}-{secs}"));
    let line = format!(
        "{assign} '{}' {flags} '{}' {secs}\n",
        env.stand_in().display(),
        pid_file.display()
    );
    if person {
        c.input_to(tab, line.as_bytes()).await;
    } else {
        let handle = d.terminals().get(tab).expect("the tab");
        handle
            .commands
            .send(ClientCommand::Input {
                from: ClientId::new("qoop-restore"),
                bytes: bytes::Bytes::from(line),
            })
            .await
            .expect("sent");
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !(is_claude(d, tab) && pid_file.exists()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(is_claude(d, tab), "the stand in was never read as claude");
    let pid = std::fs::read_to_string(&pid_file)
        .expect("pid")
        .parse()
        .expect("a pid");
    (c, tab, pid)
}

async fn report_session(d: &TestDaemon, c: &mut TestClient, tab: u32) {
    let token = d
        .terminals()
        .get(tab)
        .expect("the tab")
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
            PATIENCE,
        )
        .await;
    assert!(
        matches!(reported, Some(ControlResponse::AgentStateReported { .. })),
        "{reported:?}"
    );
}

/// The `exited` key of the tab's row, as a client reads it.
async fn exited(c: &mut TestClient, tab: u32) -> serde_json::Value {
    let Some(ControlResponse::Agents { agents, .. }) = c
        .control(&ControlRequest::ListAgents { id: "rows".into() }, PATIENCE)
        .await
    else {
        panic!("an agents listing was expected");
    };
    let row = agents.into_iter().find(|r| r.terminal == tab).expect("row");
    serde_json::to_value(row).expect("json")["exited"].clone()
}

async fn wait_exited(c: &mut TestClient, tab: u32, within: Duration) -> serde_json::Value {
    let deadline = Instant::now() + within;
    loop {
        let now = exited(c, tab).await;
        if !now.is_null() || Instant::now() > deadline {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// More than the daemon's grace for an agent that is gone (ten seconds).
const PAST_GRACE: Duration = Duration::from_secs(13);

fn kill(pid: i32) {
    // SAFETY: a pid this test started and a valid signal.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
}

/// A kill with nobody typing is an exit that was not chosen: the row says so, and `wake` on
/// the awake tab types the agent's own resume line.
#[tokio::test(flavor = "multi_thread")]
async fn a_killed_agent_is_marked_exited_and_wake_resumes_it() {
    let _seen = SEEN.lock().await;
    let _ = std::fs::remove_file(env().seen());
    let d = daemon().await;
    let env = env();
    // Started with a permission flag, a config folder of its own, a secret in its environment
    // and a flag a resume must not repeat: the line that resumes it repeats the first two only.
    let account = env.dir.path().join("account-2");
    // It has to exist at the resume: a folder that was deleted since is not typed.
    std::fs::create_dir_all(&account).expect("the account's folder");
    let assign = format!(
        "CLAUDE_CONFIG_DIR='{}' ANTHROPIC_API_KEY=sk-secret",
        account.display()
    );
    let flags = "--dangerously-skip-permissions --chrome --dangerously-skip-permissions";
    let (mut c, tab, pid) = start_agent(&d, false, 60, &assign, flags).await;
    report_session(&d, &mut c, tab).await;
    assert!(exited(&mut c, tab).await.is_null(), "exited while it ran");

    kill(pid);
    let row = wait_exited(&mut c, tab, Duration::from_secs(25)).await;
    assert_eq!(row["program"], "claude", "{row}");
    assert!(row["at"].as_i64().is_some_and(|at| at > 0), "{row}");

    let woken = c
        .control(
            &ControlRequest::WakeWorkspace {
                id: "wake".into(),
                workspace: None,
                terminal: Some(tab),
            },
            PATIENCE,
        )
        .await;
    let Some(ControlResponse::WorkspaceAwake { resumed, .. }) = woken else {
        panic!("wake answered {woken:?}");
    };
    assert_eq!(resumed, 1, "the exited agent was not resumed");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !env.seen().exists() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let args = std::fs::read_to_string(env.seen()).expect("claude was never run");
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        ["--resume", SESSION, "--dangerously-skip-permissions"]
    );
    let given = std::fs::read_to_string(env.seen_env()).expect("the environment it ran in");
    assert_eq!(
        given.lines().collect::<Vec<_>>(),
        [account.display().to_string().as_str(), "unset"],
        "the account's folder is repeated and the secret is not"
    );
    // A second wake does not type the line again: refused while the agent is still starting,
    // and nothing to do once it is back (the stand in is seen as the agent by then).
    let again = c
        .control(
            &ControlRequest::WakeWorkspace {
                id: "wake2".into(),
                workspace: None,
                terminal: Some(tab),
            },
            PATIENCE,
        )
        .await;
    assert!(
        match &again {
            Some(ControlResponse::Failed { reason, .. }) => reason.contains("a moment ago"),
            Some(ControlResponse::WorkspaceAwake { resumed, .. }) => *resumed == 0,
            _ => false,
        },
        "a second wake answered {again:?}"
    );
}

/// Held by the tests that read what the `claude` a resume runs recorded: one file for all.
static SEEN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A tab put to sleep and woken inside one daemon starts its agent as it was started: the
/// registry still holds the launch when the wake types the line.
#[tokio::test(flavor = "multi_thread")]
async fn a_sleep_and_wake_start_the_agent_with_its_permission_flag() {
    let _seen = SEEN.lock().await;
    let d = daemon().await;
    let env = env();
    let (mut c, tab, _pid) =
        start_agent(&d, false, 60, "", "--dangerously-skip-permissions --chrome").await;
    report_session(&d, &mut c, tab).await;
    let token = d
        .terminals()
        .get(tab)
        .expect("the tab")
        .token
        .as_str()
        .to_string();
    let idle = c
        .control(
            &ControlRequest::ReportAgentState {
                from: None,
                id: "idle".into(),
                terminal: tab,
                token,
                state: "idle".into(),
                visible_blocker: false,
                visible_idle: true,
                visible_working: false,
                clock: 0,
                session: None,
                event: None,
                label: None,
                said: None,
            },
            PATIENCE,
        )
        .await;
    assert!(
        matches!(idle, Some(ControlResponse::AgentStateReported { .. })),
        "{idle:?}"
    );
    let space = d.workspace();
    let deadline = Instant::now() + PATIENCE;
    let asleep = loop {
        let answer = c
            .control(
                &ControlRequest::SleepWorkspace {
                    id: "sleep".into(),
                    workspace: space,
                    terminal: Some(tab),
                },
                PATIENCE,
            )
            .await;
        let starting = matches!(&answer, Some(ControlResponse::Failed { reason, .. })
            if reason.contains("starting") || reason.contains("not been read"));
        if !starting || Instant::now() > deadline {
            break answer;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert!(
        matches!(asleep, Some(ControlResponse::WorkspaceAsleep { .. })),
        "the tab did not sleep: {asleep:?}"
    );
    let _ = std::fs::remove_file(env.seen());
    let woken = c
        .control(
            &ControlRequest::WakeWorkspace {
                id: "wake".into(),
                workspace: Some(space),
                terminal: Some(tab),
            },
            PATIENCE,
        )
        .await;
    assert!(
        matches!(
            woken,
            Some(ControlResponse::WorkspaceAwake { resumed: 1, .. })
        ),
        "the wake answered {woken:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !env.seen().exists() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let args = std::fs::read_to_string(env.seen()).expect("claude was never run");
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        ["--resume", SESSION, "--dangerously-skip-permissions"]
    );
}

/// An agent that ends by itself with status 0 (`/exit`) is not a death.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_ended_cleanly_is_not_marked() {
    let d = daemon().await;
    let (mut c, tab, _pid) = start_agent(&d, false, 1, "", "").await;
    tokio::time::sleep(PAST_GRACE).await;
    assert!(exited(&mut c, tab).await.is_null());
}

/// A kill moments after a person typed is not told from a person quitting: nothing is marked.
#[tokio::test(flavor = "multi_thread")]
async fn a_kill_just_after_typing_is_not_marked() {
    let d = daemon().await;
    let (mut c, tab, pid) = start_agent(&d, true, 60, "", "").await;
    kill(pid);
    tokio::time::sleep(PAST_GRACE).await;
    assert!(exited(&mut c, tab).await.is_null());
}
