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
        // Writes its pid, then lives for the given seconds, or until `end` tells it to.
        let source = stand.join("claude.rs");
        std::fs::write(
            &source,
            r#"fn main() {
    // Flags are the launch's, not this program's: only the positionals are read.
    let mut args = std::env::args().skip(1).filter(|a| !a.starts_with("--"));
    let pid = args.next().unwrap();
    std::fs::write(&pid, std::process::id().to_string()).unwrap();
    let end = std::path::Path::new(&pid).with_file_name(format!("end-{}", std::process::id()));
    println!("> ready");
    let secs: u64 = args.next().unwrap().parse().unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < until && !end.exists() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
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
        // The `claude` a resume runs: it only records its arguments, moved into place whole since
        // a test reads the file as soon as it is there.
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let script = bin.join("claude");
        qoop_testkit::write_program(&script, format!(
                "#!/bin/sh\nprintf '%s\\n' \"$CLAUDE_CONFIG_DIR\" \"${{ANTHROPIC_API_KEY-unset}}\" > '{0}'\nprintf '%s\\n' \"$@\" > '{1}.new'\nmv '{1}.new' '{1}'\n",
                root.join("seen-env").display(),
                root.join("seen").display()
            ));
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

/// Whether the tab's row in the store names the agent.
async fn is_written(d: &TestDaemon, tab: u32) -> bool {
    let rows = d.store().open_terminals(d.workspace()).await.expect("rows");
    rows.iter()
        .any(|r| r.id == i64::from(tab) && r.agent.as_deref() == Some("claude"))
}

/// Starts the stand in, typed as a person would (`person`), or sent the way a restore types a
/// resume line, which the daemon does not count as typing (every wire client's input does).
/// Answers its pid, once the daemon has read both the agent and the start of its command, and
/// has written the agent down: these come by different ways, a kill between the first two is
/// one of a command with no agent in it, and one before the last of an agent never recorded.
/// `assign` is shell assignments before the command (its environment) and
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
    // One file per start: the tests run side by side, each daemon's first tab is tab 1, and a
    // name shared with another test's stand in would hand this test that one's pid.
    static STARTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = STARTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid_file = env.dir.path().join(format!("pid-{n}"));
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
    let agents = d.agents_arc();
    let in_command = || agents.export_command(tab).is_some_and(|c| c.agent);
    while Instant::now() < deadline && !(is_claude(d, tab) && in_command() && pid_file.exists()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(is_claude(d, tab), "the stand in was never read as claude");
    assert!(in_command(), "the start of its command was never read");
    while Instant::now() < deadline && !is_written(d, tab).await {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(is_written(d, tab).await, "its tab's row never named it");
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

/// Has a stand in end by itself, with status 0.
fn end(pid: i32) {
    std::fs::write(env().dir.path().join(format!("end-{pid}")), "").expect("the end file");
}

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
    // Its command line may be read a second after the agent is, when a look fell in the middle
    // of its exec. Kept, for a failure to say where the flag went.
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline && d.agents_arc().launch_of(tab).is_none() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let held_at_start = d.agents_arc().launch_of(tab);

    // Switched by hand while it ran: the resume must not put it back in bypass.
    let left = r#"{"type":"permission-mode","permissionMode":"auto"}"#;
    std::fs::create_dir_all(account.join("projects/-w")).expect("the account's project");
    std::fs::write(
        account.join(format!("projects/-w/{SESSION}.jsonl")),
        format!("{left}\n"),
    )
    .expect("the transcript");

    kill(pid);
    let row = wait_exited(&mut c, tab, Duration::from_secs(25)).await;
    assert_eq!(row["program"], "claude", "{row}");
    assert!(row["at"].as_i64().is_some_and(|at| at > 0), "{row}");
    let held_at_wake = d.agents_arc().launch_of(tab);
    let stored = d.store().agent_launch(tab as i64).await;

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
    let given = std::fs::read_to_string(env.seen_env()).expect("the environment it ran in");
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        ["--resume", SESSION, "--allow-dangerously-skip-permissions"],
        "held at the start {held_at_start:?}, at the wake {held_at_wake:?}, stored \
         {stored:?}, ran with {given:?}"
    );
    assert_eq!(
        given.lines().collect::<Vec<_>>(),
        [account.display().to_string().as_str(), "unset"],
        "the account's folder is repeated and the secret is not"
    );
    // A second wake does not type the line again: refused while the agent is still starting or
    // its command still runs in front of the shell, and nothing to do once it is back (the
    // stand in is seen as the agent by then).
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
            Some(ControlResponse::Failed { reason, .. }) => {
                reason.contains("a moment ago") || reason.contains("not at its shell prompt")
            }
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
    let (mut c, tab, pid) = start_agent(&d, false, 60, "", "").await;
    // Ended only now that the daemon has seen it: a busy machine can take longer to look than
    // an agent with a short life of its own lives.
    end(pid);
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

/// A daemon that starts over a data folder holding one agent tab (its row, its conversation
/// and the launch kept for it, if any), as a reboot or a crash leaves it: nothing is in
/// memory, there is no hand over. Answers the arguments and the config folder the `claude`
/// that the restore typed was run with.
async fn cold_restore(kept: Option<(&str, String)>) -> (Vec<String>, Vec<String>) {
    let env = env();
    let _ = std::fs::remove_file(env.seen());
    let _ = std::fs::remove_file(env.seen_env());
    let dir = tempfile::tempdir().expect("a directory");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
    qoop_runtime::paths::ensure_private_dir(dir.path()).expect("a private directory");
    let cwd = env.dir.path().display().to_string();
    {
        let daemon = qoop_runtime::Daemon::bind(dir.path(), Path::new("/bin/sh"))
            .await
            .expect("binds");
        let (store, workspace) = (daemon.store(), daemon.workspace());
        let id = daemon.terminals().mint() as i64;
        store
            .create_terminal(id, workspace, cwd, "/bin/sh".into())
            .await
            .expect("a row");
        store
            .set_agent(id, Some("claude".into()), Some(SESSION.into()))
            .await
            .expect("an agent");
        if let Some((program, json)) = kept {
            store
                .set_agent_launch(id, program.into(), json)
                .await
                .expect("a launch");
        }
    }
    qoop_testkit::wait_until_unlistened(&qoop_runtime::paths::socket_path(dir.path())).await;
    let _daemon = qoop_runtime::Daemon::bind(dir.path(), Path::new("/bin/sh"))
        .await
        .expect("binds again");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !env.seen().exists() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let args = std::fs::read_to_string(env.seen()).expect("claude was never run");
    // The environment file is written first; give the same script a moment to finish.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let given = std::fs::read_to_string(env.seen_env()).expect("the environment it ran in");
    let lines = |s: String| s.lines().map(str::to_string).collect::<Vec<_>>();
    (lines(args), lines(given))
}

/// What the recorder keeps for a running agent is what a cold restore, with nothing in
/// memory, types again: the permission flag and the account, not the other flag or the secret.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_restore_types_the_flags_and_account_the_recorder_kept() {
    let _seen = SEEN.lock().await;
    let d = daemon().await;
    let env = env();
    let account = env.dir.path().join("account-cold");
    std::fs::create_dir_all(&account).expect("the account's folder");
    let assign = format!(
        "CLAUDE_CONFIG_DIR='{}' ANTHROPIC_API_KEY=sk-secret",
        account.display()
    );
    let (mut c, tab, _pid) = start_agent(
        &d,
        false,
        60,
        &assign,
        "--dangerously-skip-permissions --chrome",
    )
    .await;
    report_session(&d, &mut c, tab).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    let kept = loop {
        let kept = d.store().agent_launch(tab as i64).await.expect("read");
        if kept.is_some() || Instant::now() > deadline {
            break kept;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let (program, json) = kept.expect("the recorder never kept the launch");
    assert_eq!(program, "claude");
    assert!(!json.contains("sk-secret"), "a secret was kept: {json}");

    let (args, given) = cold_restore(Some((&program, json))).await;
    assert_eq!(
        args,
        ["--resume", SESSION, "--dangerously-skip-permissions"]
    );
    assert_eq!(given, [account.display().to_string().as_str(), "unset"]);
}

/// A tab started in bypass and switched by hand comes back in the mode it was left in, which
/// Claude restores itself once the skip flag does not overrule it. The file only ever takes
/// the flag away: a tab that was never given it does not get it.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_does_not_put_a_switched_tab_back_in_bypass() {
    const SKIP: &str = "--dangerously-skip-permissions";
    const ALLOW: &str = "--allow-dangerously-skip-permissions";
    let _seen = SEEN.lock().await;
    let file = |root: &Path| root.join(format!("projects/-w/{SESSION}.jsonl"));
    let default = file(&env().dir.path().join("config"));
    let before = std::fs::read_to_string(&default).expect("the transcript");
    // An account of its own, whose copy of the conversation is the one Claude goes on with.
    let account = env().dir.path().join("account-mode");
    std::fs::create_dir_all(account.join("projects/-w")).expect("the account's folder");
    let row =
        |mode: &str| format!("{{\"type\":\"permission-mode\",\"permissionMode\":\"{mode}\"}}\n");
    let cases: [(&[&str], _, _, _); 7] = [
        (&[SKIP], Some("auto"), None, ALLOW),
        (&[SKIP], Some("bypassPermissions"), None, SKIP),
        (&[SKIP], None, None, SKIP),
        (&[ALLOW], Some("bypassPermissions"), None, ALLOW),
        (&[SKIP], Some("bypassPermissions"), Some("plan"), ALLOW),
        // Held once the tab was woken in a safer mode.
        (&[ALLOW, SKIP], Some("bypassPermissions"), None, SKIP),
        (&[ALLOW, SKIP], None, None, ALLOW),
    ];
    for (flags, mode, in_account, typed) in cases {
        std::fs::write(&default, mode.map_or(before.clone(), row)).expect("write");
        let mut vars = Vec::new();
        if let Some(mode) = in_account {
            std::fs::write(file(&account), row(mode)).expect("write");
            vars.push([
                "CLAUDE_CONFIG_DIR".to_string(),
                account.display().to_string(),
            ]);
        }
        let kept = serde_json::json!({"program": "claude", "flags": flags, "env": vars});
        let (args, _) = cold_restore(Some(("claude", kept.to_string()))).await;
        assert_eq!(
            args,
            ["--resume", SESSION, typed],
            "{flags:?}, left in {mode:?}, in the account {in_account:?}"
        );
    }
    std::fs::write(&default, before).expect("write");
}

/// A conversation only the tab's own account holds is still that tab's: resumed by its id, not
/// whichever one is newest in the folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_finds_the_conversation_in_the_tabs_own_account() {
    let _seen = SEEN.lock().await;
    let name = format!("projects/-w/{SESSION}.jsonl");
    let default = env().dir.path().join("config").join(&name);
    let account = env().dir.path().join("account-only");
    std::fs::create_dir_all(account.join("projects/-w")).expect("the account's folder");
    std::fs::rename(&default, account.join(&name)).expect("move");
    let kept = serde_json::json!({"program": "claude", "flags": [],
        "env": [["CLAUDE_CONFIG_DIR", account.display().to_string()]]});
    let (args, _) = cold_restore(Some(("claude", kept.to_string()))).await;
    std::fs::rename(account.join(&name), &default).expect("move back");
    assert_eq!(args, ["--resume", SESSION]);
}

/// A stored row is data on a disk: whatever it says, only what the manifest lists is typed,
/// and a row of another program is not applied at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_forged_launch_row_never_types_what_the_manifest_does_not_list() {
    let _seen = SEEN.lock().await;
    let forged = |program: &str| {
        serde_json::json!({
            "program": program,
            "flags": ["--dangerously-skip-permissions", "--evil-flag", "; touch /tmp/pwned"],
            "env": [["ANTHROPIC_API_KEY", "sk-forged"], ["CLAUDE_CONFIG_DIR", "relative/dir"]],
        })
        .to_string()
    };
    let (args, given) = cold_restore(Some(("claude", forged("claude")))).await;
    assert_eq!(
        args,
        ["--resume", SESSION, "--dangerously-skip-permissions"],
        "an unlisted flag reached the typed line"
    );
    assert_eq!(given[1], "unset", "an unlisted variable reached the agent");
    assert_ne!(
        given[0], "relative/dir",
        "a value that is not a folder was typed"
    );

    // A row naming another program, or whose launch says so: the plain line.
    for (kept, launch) in [("codex", forged("codex")), ("claude", forged("codex"))] {
        let (args, _) = cold_restore(Some((kept, launch))).await;
        assert_eq!(
            args,
            ["--resume", SESSION],
            "another program's launch was applied"
        );
    }
}

/// An agent that runs with nothing held in memory replaces or clears the row kept for its
/// tab, on purpose: a stale `--dangerously-skip-permissions` is never silently applied again
/// after a restart, when the agent that runs now was started without it. A failed first read
/// of an adopted agent ends the same way (nothing held, nothing kept); this drives the same
/// path with an agent started without the flag. It inherits the test's `CLAUDE_CONFIG_DIR`,
/// so what is left is that account and no flag.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_running_without_the_flag_drops_the_stale_flag_from_the_row() {
    let d = daemon().await;
    let tab = d.terminals().streams()[0];
    let stale = serde_json::json!({
        "program": "claude",
        "flags": ["--dangerously-skip-permissions"],
        "env": [],
    })
    .to_string();
    assert!(
        d.store()
            .set_agent_launch(tab as i64, "claude".into(), stale)
            .await
            .expect("kept"),
        "the stale row was not written"
    );
    let (_c, tab, _pid) = start_agent(&d, false, 60, "", "").await;
    let kept = |d: &TestDaemon| {
        let store = d.store();
        async move { store.agent_launch(tab as i64).await.unwrap() }
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline
        && kept(&d)
            .await
            .is_some_and(|(_, json)| json.contains("--dangerously-skip-permissions"))
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let row = kept(&d).await;
    assert!(
        row.as_ref()
            .is_none_or(|(_, json)| !json.contains("--dangerously-skip-permissions")),
        "the stale flag stayed for an agent started without it: {row:?}"
    );
}
