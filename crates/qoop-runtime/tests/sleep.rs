//! A space that sleeps ends everything in it, keeps its tabs, and comes back as it was.
//!
//! Driven through the socket against real shells: the refusals that keep a sleep from
//! losing work, the round trip that has to bring the same tabs back, and the paths that
//! must not leave a space half awake.

use std::path::Path;
use std::time::{Duration, Instant};

use qoop_runtime::control::{
    ControlRequest, ControlResponse, EventMessage, Pane, SplitDir, WorkspaceRow,
};
use qoop_testkit::{PATIENCE, TestClient, TestDaemon};

async fn ask(c: &mut TestClient, request: ControlRequest) -> ControlResponse {
    c.control(&request, PATIENCE)
        .await
        .expect("an answer to the request")
}

async fn new_space(c: &mut TestClient, name: &str) -> i64 {
    match ask(
        c,
        ControlRequest::CreateWorkspace {
            id: format!("space-{name}"),
            name: name.into(),
        },
    )
    .await
    {
        ControlResponse::WorkspaceCreated { workspace, .. } => workspace,
        other => panic!("expected a created workspace, got {other:?}"),
    }
}

async fn new_tab(c: &mut TestClient, workspace: i64, id: &str) -> u32 {
    new_tab_in(c, workspace, id, None).await
}

async fn new_tab_in(c: &mut TestClient, workspace: i64, id: &str, cwd: Option<&Path>) -> u32 {
    match ask(
        c,
        ControlRequest::CreateTerminal {
            id: id.into(),
            cwd: cwd.map(|p| p.display().to_string()),
            workspace: Some(workspace),
            name: None,
        },
    )
    .await
    {
        ControlResponse::TerminalCreated { terminal, .. } => terminal,
        other => panic!("expected a created terminal, got {other:?}"),
    }
}

async fn spaces(c: &mut TestClient) -> Vec<WorkspaceRow> {
    match ask(c, ControlRequest::ListWorkspaces { id: "list".into() }).await {
        ControlResponse::Workspaces { workspaces, .. } => workspaces,
        other => panic!("expected the spaces, got {other:?}"),
    }
}

/// Ask for a sleep until the shells have settled past starting, and answer what the last
/// ask said. A fresh shell is refused while it starts, which is right and is not what these
/// tests are about.
async fn sleep(c: &mut TestClient, workspace: i64) -> ControlResponse {
    Box::pin(sleep_tab(c, workspace, None)).await
}

/// The same, for one tab (`Some`) or every tab of the space (`None`).
async fn sleep_tab(c: &mut TestClient, workspace: i64, terminal: Option<u32>) -> ControlResponse {
    let deadline = Instant::now() + PATIENCE;
    let mut n = 0;
    loop {
        n += 1;
        let answer = ask(
            c,
            ControlRequest::SleepWorkspace {
                id: format!("sleep-{workspace}-{n}"),
                workspace,
                terminal,
            },
        )
        .await;
        let starting = matches!(&answer, ControlResponse::Failed { reason, .. } if reason.contains("starting") || reason.contains("not been read"));
        if !starting || Instant::now() > deadline {
            return answer;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wake(c: &mut TestClient, workspace: i64) -> ControlResponse {
    Box::pin(wake_tab(c, workspace, None)).await
}

async fn wake_tab(c: &mut TestClient, workspace: i64, terminal: Option<u32>) -> ControlResponse {
    ask(
        c,
        ControlRequest::WakeWorkspace {
            id: format!("wake-{workspace}-{terminal:?}"),
            workspace: Some(workspace),
            terminal,
        },
    )
    .await
}

/// Held for the whole of a test that installs an agent override: the table is process wide.
static OVERRIDES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A wake is a restore, and a tab whose agent's folder is gone while it slept must not have
/// the agent resumed anywhere else. The one ordering that fails silently is the row's agent
/// being cleared before the sleep mark comes off: the store drops a write into a sleeping
/// tab, so the asserts on the row are what catches it.
#[tokio::test]
async fn a_woken_agent_tab_whose_folder_is_gone_is_not_resumed() {
    let _overrides = OVERRIDES.lock().await;
    let held = tempfile::tempdir().expect("a directory");
    let base = std::fs::canonicalize(held.path()).expect("a real path");
    let marker = base.join("resumed");
    let overrides = base.join("overrides");
    std::fs::create_dir(&overrides).expect("mkdir");
    std::fs::write(
        overrides.join("wake-gone-xyz.toml"),
        format!(
            "id = \"wake-gone-xyz\"\nversion = \"test\"\n[resume]\nlatest = [\"/usr/bin/touch\", \"{}\"]\n",
            marker.display()
        ),
    )
    .expect("an override");
    let outcome = qoop_detect::reload_overrides(&overrides);
    assert!(outcome.errors.is_empty(), "{outcome:?}");

    let work = base.join("work");
    std::fs::create_dir(&work).expect("mkdir");
    let d = TestDaemon::start().await;
    let mut c = d.attach("waker").await;
    let space = new_space(&mut c, "gone").await;
    let tab = new_tab_in(&mut c, space, "t1", Some(&work)).await;
    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(
            asleep,
            ControlResponse::WorkspaceAsleep { terminals: 1, .. }
        ),
        "the space did not sleep: {asleep:?}"
    );
    // What a sleep of an agent tab writes down, and the folder going while it sleeps.
    d.store()
        .checkpoint(vec![qoop_store::Checkpoint {
            terminal: tab as i64,
            agent: Some("wake-gone-xyz".into()),
            agent_session: Some("session-w".into()),
        }])
        .await
        .expect("a checkpoint");
    std::fs::remove_dir(&work).expect("remove the folder");

    let woke = wake(&mut c, space).await;
    assert!(
        matches!(woke, ControlResponse::WorkspaceAwake { terminals: 1, .. }),
        "the space did not wake: {woke:?}"
    );
    // A resume typed into the woken shell would touch the marker within moments; the
    // restore test beside the daemon covers what the tab is told.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!marker.exists(), "the agent was resumed without its folder");
    let rows = d.store().open_terminals(space).await.expect("rows");
    let row = rows.iter().find(|r| r.id == tab as i64).expect("the row");
    assert_eq!(row.agent, None, "the row still names the agent");
    assert_eq!(row.agent_session.as_deref(), Some("session-w"));
}

#[tokio::test]
async fn a_space_sleeps_and_wakes_with_the_same_tab_and_its_last_screen() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("sleeper").await;
    let space = new_space(&mut c, "resting").await;
    let tab = new_tab(&mut c, space, "t1").await;
    c.input_to(tab, b"echo SLEEPMARK-$((6*7))\n").await;
    assert!(
        c.wait_for_text_on(tab, "SLEEPMARK-42", PATIENCE).await,
        "the marker never reached the screen"
    );

    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(
            asleep,
            ControlResponse::WorkspaceAsleep { terminals: 1, .. }
        ),
        "the space did not sleep: {asleep:?}"
    );
    assert!(
        d.terminals().get(tab).is_none(),
        "a tab of a sleeping space is still running"
    );
    let listed = spaces(&mut c).await;
    let row = listed.iter().find(|s| s.id == space).expect("the space");
    assert!(row.asleep, "the list says the space is awake: {row:?}");
    assert_eq!(
        row.sleeping.iter().map(|t| t.terminal).collect::<Vec<_>>(),
        vec![tab],
        "the list does not name the sleeping tab"
    );

    // Asleep, its screen can still be read, so a client can show it before waking it.
    let peeked = ask(
        &mut c,
        ControlRequest::Scrollback {
            id: "peek".into(),
            terminal: tab,
            up: 50,
            rows: 50,
        },
    )
    .await;
    let ControlResponse::Scrollback { lines, .. } = peeked else {
        panic!("a sleeping tab's screen was not readable: {peeked:?}");
    };
    assert!(
        lines.iter().any(|l| l.trim() == "SLEEPMARK-42"),
        "the sleeping tab's last screen is not readable: {lines:?}"
    );
    // A number no sleeping space holds is still refused, and leaves no directory behind.
    let stranger = ask(
        &mut c,
        ControlRequest::Scrollback {
            id: "stranger".into(),
            terminal: tab + 500,
            up: 50,
            rows: 50,
        },
    )
    .await;
    assert!(
        matches!(stranger, ControlResponse::Failed { .. }),
        "{stranger:?}"
    );

    let woke = wake(&mut c, space).await;
    assert!(
        matches!(woke, ControlResponse::WorkspaceAwake { terminals: 1, .. }),
        "the space did not wake: {woke:?}"
    );
    assert!(
        d.terminals().get(tab).is_some(),
        "the tab came back under another number"
    );
    let back = ask(
        &mut c,
        ControlRequest::Scrollback {
            id: "back".into(),
            terminal: tab,
            up: 200,
            rows: 200,
        },
    )
    .await;
    let ControlResponse::Scrollback { lines, .. } = back else {
        panic!("no scrollback: {back:?}");
    };
    assert!(
        lines.iter().any(|l| l.trim() == "SLEEPMARK-42"),
        "the last screen before the sleep is not in the history: {lines:?}"
    );
    // The woken tab renders for the same connection that watched it before the sleep: the
    // number is the same, and the subscription made for its earlier life must not stand in
    // for one to the new.
    let subscribed = ask(
        &mut c,
        ControlRequest::Subscribe {
            id: "again".into(),
            terminals: vec![tab],
        },
    )
    .await;
    assert!(
        matches!(&subscribed, ControlResponse::Subscribed { terminals, .. } if terminals == &vec![tab]),
        "{subscribed:?}"
    );
    c.input_to(tab, b"echo AWAKE-$((2+2))\n").await;
    assert!(
        c.wait_for_text_on(tab, "AWAKE-4", PATIENCE).await,
        "the woken tab does not render to a connection that watched it before"
    );
    let row = spaces(&mut c).await.into_iter().find(|s| s.id == space);
    assert!(
        row.is_some_and(|r| !r.asleep),
        "the space still reads as asleep"
    );
}

#[tokio::test]
async fn a_command_running_in_front_keeps_the_space_awake() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("busy").await;
    let space = new_space(&mut c, "busy").await;
    let tab = new_tab(&mut c, space, "t1").await;
    c.input_to(tab, b"sleep 30\n").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let answer = sleep(&mut c, space).await;
    assert!(
        matches!(&answer, ControlResponse::Failed { reason, .. } if reason.contains("is running in it")),
        "a running command was put to sleep: {answer:?}"
    );
    assert!(d.terminals().get(tab).is_some(), "the refused tab ended");
}

/// Whether a process still runs: signal 0 only asks.
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 delivers nothing; it only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Start `sleep 9999` as a job of its own in the shell of `tab` and answer its pid, which the
/// shell writes to a file: the process to look for afterwards, never one found by name.
async fn background_job(c: &mut TestClient, tab: u32, dir: &Path) -> i32 {
    let file = dir.join(format!("job-{tab}"));
    // `sh` has no job control when not interactive in every build; `set -m` asks for it,
    // so the job gets a group of its own as it would at a person's prompt.
    c.input_to(
        tab,
        format!(
            "set -m; sleep 9999 & echo $! > '{}'; echo JOB-$((1+1))\n",
            file.display()
        )
        .as_bytes(),
    )
    .await;
    assert!(c.wait_for_text_on(tab, "JOB-2", PATIENCE).await);
    let pid: i32 = std::fs::read_to_string(&file)
        .expect("the job's pid")
        .trim()
        .parse()
        .expect("a pid");
    // The forked shell is the job until it runs `sleep`: a slow machine read `bash` there.
    let deadline = Instant::now() + PATIENCE;
    while !qoop_pty::sys::process_table()
        .iter()
        .any(|row| row.pid == pid && row.name == "sleep")
    {
        assert!(Instant::now() < deadline, "the job never became `sleep`");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    pid
}

/// A person who presses sleep gets a sleep: the job in the tab's background ends with the
/// tab, the answer says so, and the count is written down for the agent that wakes.
#[tokio::test]
async fn a_manual_sleep_ends_a_job_in_the_background_and_says_so() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = TestDaemon::start().await;
    let mut c = d.attach("jobs").await;
    let space = new_space(&mut c, "jobs").await;
    let tab = new_tab(&mut c, space, "t1").await;
    let job = background_job(&mut c, tab, dir.path()).await;
    assert!(alive(job));
    let answer = sleep_tab(&mut c, space, Some(tab)).await;
    let ControlResponse::WorkspaceAsleep {
        changed,
        stayed,
        ended_jobs,
        ..
    } = &answer
    else {
        panic!("a manual sleep was refused for a background job: {answer:?}");
    };
    assert_eq!(changed.clone().unwrap_or_default(), vec![tab], "{answer:?}");
    assert!(stayed.is_empty(), "{answer:?}");
    assert_eq!(ended_jobs.len(), 1, "{answer:?}");
    assert_eq!(ended_jobs[0].terminal, tab);
    assert_eq!(ended_jobs[0].jobs, 1);
    assert_eq!(ended_jobs[0].programs, vec!["sleep".to_string()]);
    assert!(d.terminals().get(tab).is_none(), "the tab did not end");
    // Ended by its pid, within the sleep's own time.
    let deadline = Instant::now() + PATIENCE;
    while alive(job) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!alive(job), "the job outlived the sleep");
    // Owed to the agent that wakes, once: the path a restart's end takes.
    assert_eq!(
        d.store().background_of(tab as i64).await.expect("row"),
        (0, 1)
    );
}

/// A tab's job is that tab's own: the tab beside it, and a tab with a job under a space that
/// sleeps as a whole, are neither held by it nor touched by what it ends.
#[tokio::test]
async fn one_tabs_job_never_keeps_another_tab_awake_or_is_ended_with_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = TestDaemon::start().await;
    let mut c = d.attach("beside").await;
    let space = new_space(&mut c, "beside").await;
    let with_job = new_tab(&mut c, space, "t1").await;
    let plain = new_tab(&mut c, space, "t2").await;
    let other = new_space(&mut c, "other").await;
    let elsewhere = new_tab(&mut c, other, "t3").await;
    let job = background_job(&mut c, with_job, dir.path()).await;
    let neighbour = background_job(&mut c, elsewhere, dir.path()).await;
    // The tab without a job is asked for alone, and sleeps.
    let answer = sleep_tab(&mut c, space, Some(plain)).await;
    assert!(
        matches!(&answer, ControlResponse::WorkspaceAsleep { ended_jobs, .. } if ended_jobs.is_empty()),
        "a tab with no job was held by the tab beside it: {answer:?}"
    );
    // The whole space: the tab with the job sleeps too.
    let answer = sleep(&mut c, space).await;
    assert!(
        matches!(&answer, ControlResponse::WorkspaceAsleep { stayed, .. } if stayed.is_empty()),
        "{answer:?}"
    );
    let deadline = Instant::now() + PATIENCE;
    while alive(job) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!alive(job));
    // Another space's tab, and its job, are not part of it.
    assert!(d.terminals().get(elsewhere).is_some());
    assert!(alive(neighbour), "a job of another space was ended");
    c.input_to(elsewhere, b"kill %1\n").await;
}

/// The sleep the daemon asks for by itself (the idle pass) keeps the old safe rule: a job in
/// the background keeps the tab awake, and nothing is ended. Fails if that path ever ends jobs.
#[tokio::test]
async fn the_idle_sleep_keeps_a_tab_with_a_background_job_awake() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = TestDaemon::start().await;
    let mut c = d.attach("idle").await;
    let space = new_space(&mut c, "idle").await;
    let tab = new_tab(&mut c, space, "t1").await;
    let job = background_job(&mut c, tab, dir.path()).await;
    // A fresh shell is refused while it starts, which is not what this is about: asked until
    // the answer is the job's.
    let deadline = Instant::now() + PATIENCE;
    let why = loop {
        match d.idle_sleep(space, tab).await {
            Ok(slept) => panic!("the idle sleep put a tab with a job to sleep: {slept:?}"),
            Err(why) if why.contains("starting") || why.contains("not been read") => {
                assert!(Instant::now() < deadline, "never settled: {why}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(why) => break why,
        }
    };
    assert!(why.contains("running in the background"), "{why}");
    assert!(d.terminals().get(tab).is_some(), "the refused tab ended");
    assert!(alive(job), "the idle sleep ended a job");
    // The same tab with the job gone is the idle sleep's to put down. The job is ended by its
    // pid, and the shell is asked to look at its jobs on every try: a shell that is not at a
    // prompt keeps the ended job as a zombie, which the process table still lists.
    // SAFETY: SIGKILL to the pid of the job this test started.
    unsafe { libc::kill(job, libc::SIGKILL) };
    let deadline = Instant::now() + PATIENCE;
    let slept = loop {
        c.input_to(tab, b"jobs\n").await;
        match d.idle_sleep(space, tab).await {
            Ok(slept) => break slept,
            Err(why) => {
                assert!(Instant::now() < deadline, "still refused: {why}");
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    };
    assert_eq!(slept, vec![tab]);
}

#[tokio::test]
async fn a_sleeping_tab_closes_for_good_without_waking_its_space() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("closer").await;
    let space = new_space(&mut c, "closing").await;
    let first = new_tab(&mut c, space, "t1").await;
    let second = new_tab(&mut c, space, "t2").await;
    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(asleep, ControlResponse::WorkspaceAsleep { .. }),
        "{asleep:?}"
    );

    // Not while it holds tabs.
    let refused = ask(
        &mut c,
        ControlRequest::CloseWorkspace {
            id: "cw1".into(),
            workspace: space,
        },
    )
    .await;
    assert!(
        matches!(refused, ControlResponse::Failed { .. }),
        "a sleeping space with tabs was deleted: {refused:?}"
    );

    let closed = ask(
        &mut c,
        ControlRequest::CloseTerminal {
            id: "ct1".into(),
            terminal: first,
        },
    )
    .await;
    assert!(
        matches!(closed, ControlResponse::TerminalClosed { .. }),
        "{closed:?}"
    );
    assert!(d.terminals().get(first).is_none(), "the close woke the tab");
    let row = spaces(&mut c)
        .await
        .into_iter()
        .find(|s| s.id == space)
        .expect("the space");
    assert!(row.asleep, "closing a sleeping tab woke its space");
    assert_eq!(
        row.sleeping.iter().map(|t| t.terminal).collect::<Vec<_>>(),
        vec![second],
        "the closed tab is still listed, or the other one is gone"
    );

    let woke = wake(&mut c, space).await;
    assert!(
        matches!(woke, ControlResponse::WorkspaceAwake { terminals: 1, .. }),
        "{woke:?}"
    );
    assert!(d.terminals().get(first).is_none(), "a closed tab came back");
    assert!(d.terminals().get(second).is_some());
}

#[tokio::test]
async fn a_tab_made_in_a_sleeping_space_leaves_the_others_asleep() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("maker").await;
    let space = new_space(&mut c, "made").await;
    let old = new_tab(&mut c, space, "t1").await;
    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(asleep, ControlResponse::WorkspaceAsleep { .. }),
        "{asleep:?}"
    );
    let fresh = new_tab(&mut c, space, "t2").await;
    assert!(
        d.terminals().get(old).is_none(),
        "a tab made beside a sleeping one woke it"
    );
    assert!(d.terminals().get(fresh).is_some());
    let row = spaces(&mut c)
        .await
        .into_iter()
        .find(|s| s.id == space)
        .expect("the space");
    assert!(
        !row.asleep,
        "a space with an awake tab reads as asleep: {row:?}"
    );
    assert_eq!(
        row.sleeping.iter().map(|t| t.terminal).collect::<Vec<_>>(),
        vec![old],
        "{row:?}"
    );
}

/// The terminals an answer says changed.
fn changed(answer: &ControlResponse) -> Vec<u32> {
    match answer {
        ControlResponse::WorkspaceAsleep { changed, .. }
        | ControlResponse::WorkspaceAwake { changed, .. } => {
            changed.clone().expect("this daemon says what changed")
        }
        other => panic!("not a sleep or a wake: {other:?}"),
    }
}

fn split(first: u32, second: u32) -> Pane {
    Pane::Split {
        dir: SplitDir::V,
        permille: 500,
        questions: 0,
        first: Box::new(Pane::Leaf { terminal: first }),
        second: Box::new(Pane::Leaf { terminal: second }),
    }
}

#[tokio::test]
async fn one_tab_sleeps_and_wakes_alone_beside_an_awake_one() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("alone").await;
    let space = new_space(&mut c, "mixed").await;
    let resting = new_tab(&mut c, space, "t1").await;
    let busy = new_tab(&mut c, space, "t2").await;
    let slept = sleep_tab(&mut c, space, Some(resting)).await;
    assert_eq!(changed(&slept), vec![resting], "{slept:?}");
    assert!(d.terminals().get(resting).is_none());
    assert!(
        d.terminals().get(busy).is_some(),
        "the other tab went down too"
    );
    let row = spaces(&mut c)
        .await
        .into_iter()
        .find(|s| s.id == space)
        .expect("the space");
    assert!(!row.asleep, "{row:?}");
    assert_eq!(row.terminals, 1, "{row:?}");
    assert_eq!(
        row.sleeping
            .iter()
            .map(|t| (t.terminal, t.lead))
            .collect::<Vec<_>>(),
        vec![(resting, Some(resting))]
    );
    // Asking again is not an error and changes nothing.
    let again = sleep_tab(&mut c, space, Some(resting)).await;
    assert_eq!(changed(&again), Vec::<u32>::new(), "{again:?}");
    let woke = wake_tab(&mut c, space, Some(resting)).await;
    assert_eq!(changed(&woke), vec![resting], "{woke:?}");
    assert!(
        d.terminals().get(resting).is_some(),
        "the tab did not come back"
    );
    let woke = wake_tab(&mut c, space, Some(resting)).await;
    assert_eq!(
        changed(&woke),
        Vec::<u32>::new(),
        "a second wake opened it twice"
    );
}

#[tokio::test]
async fn a_split_tab_sleeps_and_wakes_whole_and_takes_no_new_pane_asleep() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("split").await;
    let space = new_space(&mut c, "panes").await;
    let first = new_tab(&mut c, space, "t1").await;
    let second = new_tab(&mut c, space, "t2").await;
    let other = new_tab(&mut c, space, "t3").await;
    let saved = ask(
        &mut c,
        ControlRequest::SetSplit {
            id: "split".into(),
            tree: split(first, second),
        },
    )
    .await;
    assert!(
        matches!(saved, ControlResponse::SplitSaved { .. }),
        "{saved:?}"
    );
    // Either pane names the tab.
    let slept = sleep_tab(&mut c, space, Some(second)).await;
    let mut ended = changed(&slept);
    ended.sort_unstable();
    assert_eq!(ended, vec![first, second], "{slept:?}");
    assert!(d.terminals().get(other).is_some());
    let row = spaces(&mut c)
        .await
        .into_iter()
        .find(|s| s.id == space)
        .expect("the space");
    assert!(
        row.sleeping.iter().all(|t| t.lead == Some(first)),
        "the panes of one tab do not share it: {row:?}"
    );
    // A live tab cannot be split onto a sleeping one.
    let joined = ask(
        &mut c,
        ControlRequest::SetSplit {
            id: "join".into(),
            tree: split(other, first),
        },
    )
    .await;
    assert!(
        matches!(joined, ControlResponse::Failed { .. }),
        "{joined:?}"
    );
    let woke = wake_tab(&mut c, space, Some(first)).await;
    let mut back = changed(&woke);
    back.sort_unstable();
    assert_eq!(back, vec![first, second], "{woke:?}");
    let listed = ask(
        &mut c,
        ControlRequest::ListAgents {
            id: "agents".into(),
        },
    )
    .await;
    let ControlResponse::Agents { splits, .. } = listed else {
        panic!("no index: {listed:?}");
    };
    assert!(
        splits
            .iter()
            .any(|tree| tree.leaves() == vec![first, second]),
        "the split did not come back with its panes: {splits:?}"
    );
}

#[tokio::test]
async fn a_space_sleeps_what_it_can_and_says_what_stayed_awake() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("best").await;
    let space = new_space(&mut c, "partly").await;
    let idle = new_tab(&mut c, space, "t1").await;
    let busy = new_tab(&mut c, space, "t2").await;
    c.input_to(busy, b"sleep 100\n").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let answer = sleep(&mut c, space).await;
    let ControlResponse::WorkspaceAsleep {
        changed, stayed, ..
    } = &answer
    else {
        panic!("nothing slept: {answer:?}");
    };
    assert_eq!(
        changed.clone().unwrap_or_default(),
        vec![idle],
        "{answer:?}"
    );
    assert_eq!(
        stayed.iter().map(|s| s.terminal).collect::<Vec<_>>(),
        vec![busy],
        "{answer:?}"
    );
    assert!(d.terminals().get(busy).is_some());
}

#[tokio::test]
async fn a_wake_with_nothing_named_brings_back_the_tab_that_slept_last() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("last").await;
    let space = new_space(&mut c, "order").await;
    let early = new_tab(&mut c, space, "t1").await;
    let late = new_tab(&mut c, space, "t2").await;
    sleep_tab(&mut c, space, Some(early)).await;
    // A second apart, so the order is the clock's and not the numbers'.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    sleep_tab(&mut c, space, Some(late)).await;
    let woke = ask(
        &mut c,
        ControlRequest::WakeWorkspace {
            id: "last".into(),
            workspace: None,
            terminal: None,
        },
    )
    .await;
    assert_eq!(changed(&woke), vec![late], "{woke:?}");
    assert!(
        d.terminals().get(early).is_none(),
        "the earlier tab woke too"
    );
}

#[tokio::test]
async fn a_sleeping_tab_stays_asleep_across_a_restart_beside_an_awake_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::set_permissions(
        dir.path(),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .expect("chmod");
    qoop_runtime::paths::ensure_private_dir(dir.path()).expect("private dir");

    async fn serve(
        dir: &std::path::Path,
    ) -> (
        TestClient,
        tokio::task::JoinHandle<()>,
        std::sync::Arc<qoop_runtime::daemon::TerminalRegistry>,
    ) {
        let daemon = {
            let _binding = qoop_testkit::BINDING.lock().await;
            qoop_runtime::Daemon::bind(dir, std::path::Path::new("/bin/sh"))
                .await
                .expect("bind")
        };
        let terminals = daemon.terminals();
        let socket = daemon.socket().to_path_buf();
        let serving = tokio::spawn(async move {
            let _ = daemon.serve().await;
        });
        let (stream, inbuf) = qoop_runtime::client::connect(&socket, "restart")
            .await
            .expect("connect");
        (TestClient::from_parts(stream, inbuf, 1), serving, terminals)
    }

    let (space, tab) = {
        let (mut c, serving, _terminals) = serve(dir.path()).await;
        let space = new_space(&mut c, "overnight").await;
        let tab = new_tab(&mut c, space, "t1").await;
        let pane = new_tab(&mut c, space, "t2").await;
        // A third tab stays awake: the space is half asleep across the restart.
        new_tab(&mut c, space, "t3").await;
        let saved = ask(
            &mut c,
            ControlRequest::SetSplit {
                id: "split".into(),
                tree: Pane::Split {
                    dir: SplitDir::V,
                    permille: 500,
                    questions: 0,
                    first: Box::new(Pane::Leaf { terminal: tab }),
                    second: Box::new(Pane::Leaf { terminal: pane }),
                },
            },
        )
        .await;
        assert!(
            matches!(saved, ControlResponse::SplitSaved { .. }),
            "{saved:?}"
        );
        let asleep = sleep_tab(&mut c, space, Some(tab)).await;
        assert!(
            matches!(
                asleep,
                ControlResponse::WorkspaceAsleep { terminals: 2, .. }
            ),
            "{asleep:?}"
        );
        drop(c);
        serving.abort();
        // Gone for certain, listener and all, before the next daemon binds the socket: the
        // task is over when it has been awaited, and the listener a moment after.
        let _ = serving.await;
        qoop_testkit::wait_until_unlistened(&qoop_runtime::socket_path(dir.path())).await;
        (space, tab)
    };

    let (mut c, serving, terminals) = serve(dir.path()).await;
    assert!(
        terminals.get(tab).is_none(),
        "a sleeping tab was woken by a restart"
    );
    assert!(
        terminals.get(tab + 2).is_some(),
        "the awake tab beside it did not come back"
    );
    assert!(
        dir.path().join("history").join(tab.to_string()).exists(),
        "the restart swept a sleeping tab's history"
    );
    let row = spaces(&mut c)
        .await
        .into_iter()
        .find(|s| s.id == space)
        .expect("the space");
    assert!(!row.asleep, "{row:?}");
    assert_eq!(row.sleeping.len(), 2, "{row:?}");
    let woke = wake(&mut c, space).await;
    assert!(
        matches!(woke, ControlResponse::WorkspaceAwake { terminals: 2, .. }),
        "{woke:?}"
    );
    assert!(terminals.get(tab).is_some(), "the tab did not come back");
    // The split slept through the restart with its tabs, and is there when they are.
    let listed = ask(
        &mut c,
        ControlRequest::ListAgents {
            id: "agents".into(),
        },
    )
    .await;
    let ControlResponse::Agents { splits, .. } = listed else {
        panic!("no index: {listed:?}");
    };
    assert!(
        splits
            .iter()
            .any(|tree| tree.leaves() == vec![tab, tab + 1]),
        "the split did not survive the sleep and the restart: {splits:?}"
    );
    serving.abort();
}

#[tokio::test]
async fn two_wakes_at_once_bring_each_tab_back_once() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("one").await;
    let mut other = d.attach("two").await;
    let space = new_space(&mut c, "twice").await;
    let tab = new_tab(&mut c, space, "t1").await;
    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(asleep, ControlResponse::WorkspaceAsleep { .. }),
        "{asleep:?}"
    );
    let w1 = ControlRequest::WakeWorkspace {
        id: "w1".into(),
        workspace: Some(space),
        terminal: None,
    };
    let w2 = ControlRequest::WakeWorkspace {
        id: "w2".into(),
        workspace: Some(space),
        terminal: None,
    };
    let (first, second) = tokio::join!(c.control(&w1, PATIENCE), other.control(&w2, PATIENCE));
    let opened: usize = [first, second]
        .into_iter()
        .map(|answer| match answer {
            Some(ControlResponse::WorkspaceAwake { terminals, .. }) => terminals,
            other => panic!("a wake failed: {other:?}"),
        })
        .sum();
    assert_eq!(opened, 1, "the tab was opened by both wakes");
    assert!(d.terminals().get(tab).is_some());
}

#[tokio::test]
async fn a_retried_close_of_a_sleeping_tab_answers_as_the_first_did() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("retry").await;
    let space = new_space(&mut c, "retried").await;
    let first = new_tab(&mut c, space, "t1").await;
    let _second = new_tab(&mut c, space, "t2").await;
    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(asleep, ControlResponse::WorkspaceAsleep { .. }),
        "{asleep:?}"
    );
    for attempt in 0..2 {
        let closed = ask(
            &mut c,
            ControlRequest::CloseTerminal {
                id: "same-close".into(),
                terminal: first,
            },
        )
        .await;
        assert!(
            matches!(closed, ControlResponse::TerminalClosed { .. }),
            "attempt {attempt}: {closed:?}"
        );
    }
}

async fn named_tab(c: &mut TestClient, workspace: i64, name: &str) -> u32 {
    match ask(
        c,
        ControlRequest::CreateTerminal {
            id: format!("tab-{workspace}-{name}"),
            cwd: None,
            workspace: Some(workspace),
            name: Some(name.into()),
        },
    )
    .await
    {
        ControlResponse::TerminalCreated { terminal, .. } => terminal,
        other => panic!("expected a created terminal, got {other:?}"),
    }
}

/// Only qoop's own board page sleeps as a shell would: a program that calls itself `qoop`
/// and is handed the page's very words, but is not this daemon's binary, keeps its tab awake.
#[tokio::test]
async fn a_program_posing_as_the_board_page_keeps_its_tab_awake() {
    let scratch = tempfile::tempdir().expect("tempdir");
    // A real program under the name `qoop` that blocks: bash, running a script named `task`
    // that waits on its input. Not `yes`: Linux's coreutils are one binary that picks its
    // tool by its name, and as `qoop` it finds none and ends. Not sh: a dash tab exec'ing
    // into dash keeps its path and inode, which Linux's probe cannot tell from no change.
    let posing = scratch.path().join("qoop");
    std::os::unix::fs::symlink("/bin/bash", &posing).expect("bash as qoop");
    std::fs::write(scratch.path().join("task"), "while read -r l; do :; done\n").expect("task");
    let d = TestDaemon::start().await;
    let mut c = d.attach("posing").await;
    let space = new_space(&mut c, "qass").await;
    let tab = named_tab(&mut c, space, "board").await;
    c.input_to(
        tab,
        format!(
            "cd '{}' && exec ./qoop task board --page > /dev/null\n",
            scratch.path().display()
        )
        .as_bytes(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let answer = sleep(&mut c, space).await;
    assert!(
        matches!(&answer, ControlResponse::Failed { reason, .. } if reason.contains("is running in it")),
        "a program posing as the board page was put to sleep: {answer:?}"
    );
    assert!(d.terminals().get(tab).is_some(), "the refused tab ended");
}

/// A wake types the board page into the one row it belongs in: qass's space, the tab named
/// `board`, with no agent. A tab of that name in another space, and another tab beside it in
/// qass's space, come back as plain shells.
#[tokio::test]
async fn a_wake_types_the_board_page_only_into_qasss_board_tab() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let exe = scratch.path().join("qoop-page");
    qoop_testkit::write_program(
        &exe,
        "#!/bin/sh\necho \"PAGE-UP-$1-$2\"\nwhile read -r l; do :; done\n",
    );
    let d = TestDaemon::start_moving_onto(Path::new("/bin/sh"), Some(&exe)).await;
    let mut c = d.attach("page").await;
    let qass = new_space(&mut c, "qass").await;
    let dev = new_space(&mut c, "dev").await;
    let board = named_tab(&mut c, qass, "board").await;
    let notes = named_tab(&mut c, qass, "notes").await;
    let elsewhere = named_tab(&mut c, dev, "board").await;
    for space in [qass, dev] {
        let slept = sleep(&mut c, space).await;
        assert!(
            matches!(slept, ControlResponse::WorkspaceAsleep { .. }),
            "{slept:?}"
        );
        let woke = wake(&mut c, space).await;
        assert!(!changed(&woke).is_empty(), "{woke:?}");
    }
    let subscribed = ask(
        &mut c,
        ControlRequest::Subscribe {
            id: "again".into(),
            terminals: vec![board, notes, elsewhere],
        },
    )
    .await;
    assert!(
        matches!(subscribed, ControlResponse::Subscribed { .. }),
        "{subscribed:?}"
    );
    assert!(
        c.wait_for_text_on(board, "PAGE-UP-task-board", PATIENCE)
            .await,
        "the board page never came back in qass's board tab"
    );
    for tab in [notes, elsewhere] {
        c.input_to(tab, format!("echo PLAIN-{tab}-$((1+1))\n").as_bytes())
            .await;
        assert!(
            c.wait_for_text_on(tab, &format!("PLAIN-{tab}-2"), PATIENCE)
                .await
        );
        let screen: String = c
            .screen(tab)
            .map(|s| s.lines.join("\n"))
            .unwrap_or_default();
        assert!(
            !screen.contains("board --page") && !screen.contains("PAGE-UP"),
            "tab {tab} was typed the page: {screen}"
        );
    }
}

/// Board re-reads heard while `wait` passes.
async fn board_reads(heard: &mut tokio::sync::broadcast::Receiver<()>, wait: Duration) -> usize {
    tokio::time::sleep(wait).await;
    let mut n = 0;
    while heard.try_recv().is_ok() {
        n += 1;
    }
    n
}

/// A board words an agent asleep, so a tab with an open task going to sleep, and coming back,
/// each make a board read again, once: a task write says nothing about either.
///
/// The sleep needs no call of its own: the tab's end changes its token, and the read goes out at
/// the end of the window, after the sleep mark is written. A woken tab is a first sighting, which
/// changes no token, so the wake asks for the read itself; the test takes the tab out of the
/// registry's set of task terminals before the wake, so that its later changes cannot stand in
/// for that call.
#[tokio::test]
async fn a_task_tab_sleeping_and_waking_each_make_a_board_read_once() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("board").await;
    let space = new_space(&mut c, "board").await;
    let tab = new_tab(&mut c, space, "t1").await;
    let token = d
        .agents_arc()
        .token_of(tab)
        .expect("a token")
        .as_str()
        .to_string();
    let opened = ask(
        &mut c,
        ControlRequest::TaskWrite {
            id: "w".into(),
            terminal: Some(tab),
            token: Some(token),
            task: None,
            action: qoop_runtime::control::TaskOp::New {
                goal: "keep the board true".into(),
                replace: false,
            },
        },
    )
    .await;
    assert!(
        matches!(opened, ControlResponse::TaskWritten { .. }),
        "{opened:?}"
    );
    let mut heard = d.agents_arc().subscribe_tasks();
    // What the open and the tab's start said, said before the sleep is asked.
    // The window a board read waits out, and a margin for the daemon's own pace.
    let settled = qoop_runtime::agents::TASKS_WINDOW + Duration::from_millis(300);
    board_reads(&mut heard, settled).await;
    let slept = sleep_tab(&mut c, space, Some(tab)).await;
    assert_eq!(changed(&slept), vec![tab], "{slept:?}");
    assert_eq!(board_reads(&mut heard, settled).await, 1, "the sleep");
    d.agents_arc().set_task_terminals(Default::default());
    let woke = wake_tab(&mut c, space, Some(tab)).await;
    assert_eq!(changed(&woke), vec![tab], "{woke:?}");
    assert_eq!(board_reads(&mut heard, settled).await, 1, "the wake");
    // Read after it, the board no longer says the task's agent is asleep.
    let board = ask(
        &mut c,
        ControlRequest::TaskRead {
            id: "board".into(),
            board: true,
            task: None,
            terminal: None,
            token: None,
            before: None,
            lost: false,
        },
    )
    .await;
    let ControlResponse::Tasks { tasks, .. } = board else {
        panic!("not a board: {board:?}")
    };
    let task = tasks.iter().find(|t| t.terminal == Some(i64::from(tab)));
    assert!(
        task.is_some_and(|t| !t.status.is_empty() && t.status != "asleep"),
        "{tasks:?}"
    );
}

/// A tab closed while its space sleeps has no terminal to end, so nothing else says it is
/// gone: every other client has to be told, or its sidebar keeps listing the tab.
#[tokio::test]
async fn closing_a_sleeping_tab_tells_the_other_clients() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("closer").await;
    let mut watcher = d.attach("watcher").await;
    let space = new_space(&mut c, "told").await;
    let first = new_tab(&mut c, space, "t1").await;
    let _second = new_tab(&mut c, space, "t2").await;
    let asleep = sleep(&mut c, space).await;
    assert!(
        matches!(asleep, ControlResponse::WorkspaceAsleep { .. }),
        "{asleep:?}"
    );
    // The sleep's own news is in before it is forgotten. Short windows on purpose: ten
    // seconds after a tab leaves the agents the daemon announces it once more, and that
    // announce must not be taken for the close's.
    let _ = watcher
        .wait_for_event(|_| false, Duration::from_secs(1))
        .await;
    watcher.forget_events();
    let closed = ask(
        &mut c,
        ControlRequest::CloseTerminal {
            id: "told-close".into(),
            terminal: first,
        },
    )
    .await;
    assert!(
        matches!(closed, ControlResponse::TerminalClosed { .. }),
        "{closed:?}"
    );
    let news = watcher
        .wait_for_event(
            |e| matches!(e, EventMessage::AgentChanged { terminal } if *terminal == first),
            Duration::from_secs(4),
        )
        .await;
    assert!(
        news.is_some(),
        "no client heard that the sleeping tab closed"
    );
}
