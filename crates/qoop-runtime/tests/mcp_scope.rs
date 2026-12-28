//! A space's connections, and the space a process asking the daemon is placed in, driven
//! through the socket against real shells. The process inside a tab is this test binary,
//! started from the tab's shell to run the ignored helper below.

use std::path::Path;
use std::time::{Duration, Instant};

use qoop_runtime::control::{
    ConnectionChange, ControlRequest, ControlResponse, Health, SpaceConnection,
};
use qoop_testkit::{PATIENCE, TestClient, TestDaemon};

async fn ask(c: &mut TestClient, request: ControlRequest) -> ControlResponse {
    c.control(&request, PATIENCE)
        .await
        .expect("an answer to the request")
}

fn set(space: i64, connection: &str, label: &str, change: ConnectionChange) -> ControlRequest {
    ControlRequest::SetSpaceConnection {
        id: format!("set-{connection}-{change:?}"),
        workspace: space,
        connection: connection.into(),
        label: label.into(),
        provider: "github".into(),
        account: None,
        change,
    }
}

fn health(space: i64, connection: &str, health: Health) -> ControlRequest {
    ControlRequest::ConnectionHealth {
        id: format!("health-{connection}-{health:?}"),
        workspace: space,
        connection: connection.into(),
        health,
    }
}

async fn scope(c: &mut TestClient) -> (Option<i64>, Vec<SpaceConnection>) {
    match ask(c, ControlRequest::McpScope { id: "scope".into() }).await {
        ControlResponse::McpScope {
            workspace,
            connections,
            ..
        } => (workspace, connections),
        other => panic!("expected a scope, got {other:?}"),
    }
}

async fn listed(c: &mut TestClient, space: i64) -> Vec<SpaceConnection> {
    match ask(c, ControlRequest::ListWorkspaces { id: "list".into() }).await {
        ControlResponse::Workspaces { workspaces, .. } => {
            workspaces
                .into_iter()
                .find(|w| w.id == space)
                .expect("the space")
                .connections
        }
        other => panic!("expected the spaces, got {other:?}"),
    }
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
        other => panic!("expected a space, got {other:?}"),
    }
}

async fn new_tab(c: &mut TestClient, space: i64) -> u32 {
    match ask(
        c,
        ControlRequest::CreateTerminal {
            id: format!("tab-{space}"),
            cwd: None,
            workspace: Some(space),
            name: None,
        },
    )
    .await
    {
        ControlResponse::TerminalCreated { terminal, .. } => terminal,
        other => panic!("expected a tab, got {other:?}"),
    }
}

fn refused(answer: &ControlResponse, hint: &str) -> bool {
    matches!(answer, ControlResponse::Failed { reason, .. } if reason.contains(hint))
}

fn applied(answer: &ControlResponse) -> bool {
    matches!(answer, ControlResponse::Renamed { .. })
}

/// A process started from a tab's shell gets that tab's space and cannot widen it; the same
/// requests from outside every tab get no space and widen it. Narrowing works from both. The
/// tab moved to another space, its next ask names that space.
#[test]
fn a_tab_gets_its_space_and_cannot_widen_it() {
    // One scenario, one future, and in a debug build that future and the daemon's it drives
    // on the same thread are bigger than a test thread's default stack: it runs on a thread
    // with room for it.
    let ran = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(a_tab_scenario())
        })
        .expect("thread")
        .join();
    if let Err(panic) = ran {
        std::panic::resume_unwind(panic);
    }
}

async fn a_tab_scenario() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("owner").await;
    let space = new_space(&mut c, "conn").await;
    let other = new_space(&mut c, "other").await;
    let tab = new_tab(&mut c, space).await;

    assert_eq!(scope(&mut c).await, (None, Vec::new()), "outside every tab");
    let answer = ask(&mut c, set(space, "c1", "gh", ConnectionChange::Read)).await;
    assert!(applied(&answer), "{answer:?}");
    let answer = ask(&mut c, set(space, "c1", "Gh!", ConnectionChange::Read)).await;
    assert!(refused(&answer, "lowercase"), "{answer:?}");

    let go = d.dir().join("go");
    let exe = std::env::current_exe().expect("this test binary");
    let line = format!(
        "QOOP_SCOPE_SOCKET='{}' QOOP_SCOPE_SPACE={space} QOOP_SCOPE_THEN={other} \
         QOOP_SCOPE_GO='{}' '{}' helper_asks_from_inside_a_tab --exact --ignored --nocapture\n",
        d.socket().display(),
        go.display(),
        exe.display()
    );
    c.input_to(tab, line.as_bytes()).await;
    let screen = |c: &TestClient| {
        c.screen(tab)
            .map(|s| s.lines.join("\n"))
            .unwrap_or_default()
    };
    let seen = c
        .wait_for_text_on(
            tab,
            "SCOPE-OK WRITE-NO ADD-NO HEALTH-OK OTHER-NO DROP-OK",
            PATIENCE * 3,
        )
        .await;
    assert!(
        seen,
        "the helper in the tab said otherwise:\n{}",
        screen(&c)
    );

    let moved = ask(
        &mut c,
        ControlRequest::MoveTerminal {
            id: "move".into(),
            terminal: tab,
            workspace: other,
            place: None,
            leave_split: false,
        },
    )
    .await;
    assert!(
        matches!(moved, ControlResponse::TerminalMoved { .. }),
        "{moved:?}"
    );
    std::fs::write(&go, b"").expect("go");
    let seen = c.wait_for_text_on(tab, "MOVED-OK", PATIENCE * 3).await;
    assert!(seen, "the moved tab's next ask:\n{}", screen(&c));

    assert!(
        listed(&mut c, space).await.is_empty(),
        "the drop from inside the tab applied"
    );
    for change in [ConnectionChange::Read, ConnectionChange::Write] {
        let answer = ask(&mut c, set(space, "c1", "gh", change)).await;
        assert!(applied(&answer), "{answer:?}");
    }
    assert_eq!(
        listed(&mut c, space).await,
        vec![SpaceConnection {
            connection: "c1".into(),
            label: "gh".into(),
            provider: "github".into(),
            write: true,
            account: None,
            health: None,
        }],
        "widened from outside every tab, and the problem said from the tab went with the drop"
    );
    let answer = ask(&mut c, set(space, "c1", "gh", ConnectionChange::Read)).await;
    assert!(applied(&answer), "{answer:?}");
    assert!(
        !listed(&mut c, space).await[0].write,
        "narrowed from outside"
    );
}

/// Run from inside the tab by the test above; prints what it was answered, one line before
/// the tab moves and one after.
#[tokio::test]
#[ignore = "run by a_tab_gets_its_space_and_cannot_widen_it, from inside a tab's shell"]
async fn helper_asks_from_inside_a_tab() {
    let var = |name| std::env::var(name).ok();
    let (Some(socket), Some(space), Some(then), Some(go)) = (
        var("QOOP_SCOPE_SOCKET"),
        var("QOOP_SCOPE_SPACE"),
        var("QOOP_SCOPE_THEN"),
        var("QOOP_SCOPE_GO"),
    ) else {
        return;
    };
    let space: i64 = space.parse().expect("a space id");
    let then: i64 = then.parse().expect("a space id");
    let (stream, inbuf) = qoop_runtime::client::connect(Path::new(&socket), "in-a-tab")
        .await
        .expect("connect");
    let mut c = TestClient::from_parts(stream, inbuf, 0);
    let (workspace, connections) = scope(&mut c).await;
    let scoped =
        workspace == Some(space) && connections.iter().map(|k| k.label.as_str()).eq(["gh"]);
    let to_write = ask(&mut c, set(space, "c1", "gh", ConnectionChange::Write)).await;
    let added = ask(&mut c, set(space, "c2", "slack", ConnectionChange::Read)).await;
    let own = ask(&mut c, health(space, "c1", Health::Unreachable)).await;
    let other = ask(&mut c, health(then, "c1", Health::Expired)).await;
    let dropped = ask(&mut c, set(space, "c1", "gh", ConnectionChange::Remove)).await;
    let mark = |ok: bool, yes: &'static str, no: &'static str| if ok { yes } else { no };
    println!(
        "{} {} {} {} {} {}",
        mark(scoped, "SCOPE-OK", "SCOPE-BAD"),
        mark(
            refused(&to_write, "switch it in the TUI or on the phone"),
            "WRITE-NO",
            "WRITE-YES"
        ),
        mark(refused(&added, "add it on the phone"), "ADD-NO", "ADD-YES"),
        mark(applied(&own), "HEALTH-OK", "HEALTH-BAD"),
        mark(
            refused(&other, "only from its own space"),
            "OTHER-NO",
            "OTHER-YES"
        ),
        mark(applied(&dropped), "DROP-OK", "DROP-BAD"),
    );
    let deadline = Instant::now() + PATIENCE * 2;
    while !Path::new(&go).exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (moved, _) = scope(&mut c).await;
    println!(
        "{}",
        if moved == Some(then) {
            "MOVED-OK".to_string()
        } else {
            format!("MOVED-BAD {moved:?}")
        }
    );
}

/// Seeds a real daemon's space with the three connections of the approved settings drawing,
/// for a person to look at the TUI with no hub: run by hand from a shell outside every tab, with
/// `QOOP_SEED_SOCKET` the daemon's socket and `QOOP_SEED_SPACE` the space's name.
#[tokio::test]
#[ignore = "run by hand against an isolated stack, to see the settings box with connections"]
async fn helper_seeds_connections() {
    let var = |name| std::env::var(name).ok();
    let (Some(socket), Some(name)) = (var("QOOP_SEED_SOCKET"), var("QOOP_SEED_SPACE")) else {
        return;
    };
    let (stream, inbuf) = qoop_runtime::client::connect(Path::new(&socket), "seed")
        .await
        .expect("connect");
    let mut c = TestClient::from_parts(stream, inbuf, 0);
    let space = match ask(&mut c, ControlRequest::ListWorkspaces { id: "list".into() }).await {
        ControlResponse::Workspaces { workspaces, .. } => {
            workspaces
                .into_iter()
                .find(|w| w.name == name)
                .expect("the space")
                .id
        }
        other => panic!("expected the spaces, got {other:?}"),
    };
    for (id, label, provider, account, change) in [
        ("c1", "gh", "github", "qoopsy", ConnectionChange::Read),
        (
            "c2",
            "work",
            "slack",
            "qoop.slack.com",
            ConnectionChange::Write,
        ),
        ("c3", "linear", "linear", "qoop", ConnectionChange::Read),
    ] {
        let mut asked = set(space, id, label, change);
        if let ControlRequest::SetSpaceConnection {
            account: a,
            provider: p,
            ..
        } = &mut asked
        {
            *a = Some(account.into());
            *p = provider.into();
        }
        let answer = ask(&mut c, asked).await;
        assert!(applied(&answer), "{answer:?}");
    }
    for (id, state) in [("c2", Health::Unreachable), ("c3", Health::Expired)] {
        let answer = ask(&mut c, health(space, id, state)).await;
        assert!(applied(&answer), "{answer:?}");
    }
    println!("SEEDED {space}");
}

/// The welcome says the daemon keeps a space's connections, in exactly the words a phone
/// looks for.
#[tokio::test]
async fn the_welcome_says_it_keeps_connections() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    assert_eq!(
        qoop_runtime::control::SPACE_CONNECTIONS,
        "space-connections"
    );
    let d = TestDaemon::start().await;
    let mut stream = tokio::net::UnixStream::connect(d.socket())
        .await
        .expect("connect");
    let codec = |name: &str| serde_json::json!([name]);
    let hello = serde_json::json!({
        "codec_generation_min": qoop_proto::CODEC_GENERATION,
        "codec_generation_max": qoop_proto::CODEC_GENERATION,
        "client_id": "caps",
        "client_name": "test",
        "client_version": "0",
        "codecs": {
            "control": codec("control.json.v1"),
            "event": codec("event.json.v1"),
            "terminal": codec("terminal.frame.v1"),
            "blob": codec("blob.raw.v1"),
        },
    });
    let body = bytes::Bytes::from(serde_json::to_vec(&hello).expect("hello"));
    let mut out = bytes::BytesMut::new();
    qoop_proto::Frame::new(qoop_proto::Channel::Handshake, 0, body)
        .encode(&mut out)
        .expect("encode");
    stream.write_all(&out).await.expect("hello");
    let mut inbuf = bytes::BytesMut::new();
    let mut read = [0u8; 16 * 1024];
    let welcome = loop {
        if let Some(frame) = qoop_proto::Frame::decode(&mut inbuf).expect("decode") {
            break frame;
        }
        let n = stream.read(&mut read).await.expect("welcome");
        assert!(n > 0, "closed before the welcome");
        inbuf.extend_from_slice(&read[..n]);
    };
    let said: serde_json::Value = serde_json::from_slice(&welcome.body).expect("json");
    let caps = said["capabilities"].as_array().expect("capabilities");
    assert!(caps.iter().any(|c| c == "space-connections"), "{said}");
}

/// A space closed takes what was said about its connections with it: the next space given
/// its id starts with none of its problems.
#[tokio::test]
async fn a_closed_spaces_problems_do_not_pass_to_the_next() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("owner").await;
    let space = new_space(&mut c, "gone").await;
    assert!(applied(
        &ask(&mut c, set(space, "c1", "gh", ConnectionChange::Read)).await
    ));
    assert!(applied(
        &ask(&mut c, health(space, "c1", Health::Expired)).await
    ));
    let closed = ask(
        &mut c,
        ControlRequest::CloseWorkspace {
            id: "close".into(),
            workspace: space,
        },
    )
    .await;
    assert!(
        matches!(closed, ControlResponse::WorkspaceClosed { .. }),
        "{closed:?}"
    );
    let again = new_space(&mut c, "again").await;
    assert_eq!(again, space, "ids are given out again");
    assert!(applied(
        &ask(&mut c, set(again, "c1", "gh", ConnectionChange::Read)).await
    ));
    assert_eq!(listed(&mut c, again).await[0].health, None);
}

/// What `qoop mcp` says about a connection shows with the space: a problem with the moment
/// the daemon first heard it, kept while it repeats, replaced by another, cleared by `ready`.
/// A connection the space does not get is refused, and the account a client named shows too.
#[tokio::test]
async fn a_connection_health_is_kept_and_cleared() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("owner").await;
    let space = new_space(&mut c, "conn").await;
    let mut named = set(space, "c1", "gh", ConnectionChange::Read);
    if let ControlRequest::SetSpaceConnection { account, .. } = &mut named {
        *account = Some("qoopsy".into());
    }
    assert!(applied(&ask(&mut c, named).await));
    let answer = ask(&mut c, health(space, "c1", Health::Unreachable)).await;
    assert!(applied(&answer), "{answer:?}");
    let first = listed(&mut c, space).await[0].clone();
    assert_eq!(first.account.as_deref(), Some("qoopsy"));
    let note = first.health.expect("a problem");
    assert_eq!(note.state, Health::Unreachable);
    assert!(
        note.since > 1_700_000_000,
        "the daemon's clock: {}",
        note.since
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(applied(
        &ask(&mut c, health(space, "c1", Health::Unreachable)).await
    ));
    assert_eq!(
        listed(&mut c, space).await[0].health,
        Some(note),
        "the same problem again keeps its start"
    );
    assert!(applied(
        &ask(&mut c, health(space, "c1", Health::Expired)).await
    ));
    let expired = listed(&mut c, space).await[0].health.expect("a problem");
    assert_eq!(expired.state, Health::Expired);
    assert!(expired.since > note.since, "a new problem starts again");
    assert!(applied(
        &ask(&mut c, health(space, "c1", Health::Ready)).await
    ));
    assert_eq!(listed(&mut c, space).await[0].health, None, "cleared");
    let answer = ask(&mut c, health(space, "c9", Health::Expired)).await;
    assert!(
        refused(&answer, "does not get that connection"),
        "{answer:?}"
    );
}

/// A request that leaves out what to do with the connection is refused, never read as a
/// removal. Sent as raw JSON, since the typed request cannot leave the field out.
#[tokio::test]
async fn a_connection_change_left_out_is_refused() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("owner").await;
    let space = new_space(&mut c, "conn").await;
    let answer = ask(&mut c, set(space, "c1", "gh", ConnectionChange::Read)).await;
    assert!(applied(&answer), "{answer:?}");
    let answer = ask_raw(
        d.socket(),
        serde_json::json!({
            "op": "SetSpaceConnection", "id": "raw", "workspace": space,
            "connection": "c1", "label": "gh", "provider": "github",
        }),
    )
    .await;
    assert!(refused(&answer, "change"), "{answer:?}");
    assert_eq!(listed(&mut c, space).await.len(), 1, "the connection stays");
}

/// A tab woken from sleep runs a new shell, and the daemon knows that shell, with its start
/// time, as it knows a tab's first one.
#[tokio::test]
async fn a_woken_tab_knows_its_new_shell() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("owner").await;
    let space = new_space(&mut c, "sleepy").await;
    let tab = new_tab(&mut c, space).await;
    let shell_of = |d: &TestDaemon| d.terminals().get(tab).and_then(|h| h.shell);
    let check = |shell: Option<(u32, Option<u64>)>| {
        let (pid, start) = shell.expect("a shell");
        let read = qoop_pty::sys::start_time_of(qoop_pty::teardown::Pid(pid as i32));
        assert!(
            start.is_some() && start == read,
            "{pid}: {start:?} vs {read:?}"
        );
        pid
    };
    let first = check(shell_of(&d));

    let slept = ask(
        &mut c,
        ControlRequest::SleepWorkspace {
            id: "sleep".into(),
            workspace: space,
            terminal: None,
        },
    )
    .await;
    assert!(
        matches!(slept, ControlResponse::WorkspaceAsleep { .. }),
        "{slept:?}"
    );
    let deadline = Instant::now() + PATIENCE;
    while d.terminals().get(tab).is_some() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let woken = ask(
        &mut c,
        ControlRequest::WakeWorkspace {
            id: "wake".into(),
            workspace: Some(space),
            terminal: None,
        },
    )
    .await;
    assert!(
        matches!(woken, ControlResponse::WorkspaceAwake { .. }),
        "{woken:?}"
    );
    let deadline = Instant::now() + PATIENCE;
    while shell_of(&d).is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let second = check(shell_of(&d));
    assert_ne!(first, second, "a woken tab runs a new shell");
}

/// One request written as raw JSON, and the answer that names its id.
async fn ask_raw(socket: &Path, body: serde_json::Value) -> ControlResponse {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let want = body["id"].as_str().expect("an id").to_string();
    let (mut stream, mut inbuf) = qoop_runtime::client::connect(socket, "raw")
        .await
        .expect("connect");
    let mut out = bytes::BytesMut::new();
    for frame in qoop_proto::chunk(
        qoop_proto::Channel::Control,
        0,
        0,
        None,
        bytes::Bytes::from(body.to_string()),
    ) {
        frame.encode(&mut out).expect("encode");
    }
    stream.write_all(&out).await.expect("write");
    let mut control = qoop_proto::Reassembler::new();
    let deadline = Instant::now() + PATIENCE;
    let mut read = [0u8; 64 * 1024];
    loop {
        while let Some(frame) = qoop_proto::Frame::decode(&mut inbuf).expect("decode") {
            if matches!(frame.channel, qoop_proto::Channel::Control)
                && let Ok(Some(message)) = control.push(frame, Instant::now())
                && let Ok(answer) = serde_json::from_slice::<ControlResponse>(&message.body)
                && answer.request_id() == want
            {
                return answer;
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let n = tokio::time::timeout(left, stream.read(&mut read))
            .await
            .expect("an answer in time")
            .expect("read");
        assert!(n > 0, "the daemon hung up");
        inbuf.extend_from_slice(&read[..n]);
    }
}
