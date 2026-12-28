//! A machine whose link was let go because nothing was awake there, and what somebody else then
//! starts on it: an interface that stayed open hears of it by itself.
//!
//! `ssh` is a script, as in `remote_spaces.rs`: everything after the transport is real.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bytes::BytesMut;
use qoop_remote::Remote;
use qoop_runtime::client::{self, Connection, Incoming};
use qoop_runtime::control::{
    ControlRequest, ControlResponse, EventMessage, LinkState, WorkspaceRow,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
    dir
}

fn socket_of(runtime: &Path) -> PathBuf {
    runtime.join("sessions/default/qoopd.sock")
}

/// A fake `ssh`: its last argument, run by the local `sh` as the other machine.
fn fake_ssh(home: &Path, remote: &Path) -> PathBuf {
    let bin = home.join("bin");
    let far = home.join("far");
    std::fs::create_dir_all(&bin).expect("bin");
    std::fs::create_dir_all(&far).expect("far");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_qoop"), bin.join("qoop")).expect("link qoop");
    let ssh = bin.join("ssh");
    qoop_testkit::write_program(
        &ssh,
        format!(
            "#!/bin/sh\nfor a; do last=$a; done\nunset QOOP_SESSION\n\
             QOOP_TEST_SANDBOX=1 HOME='{}' QOOP_RUNTIME_DIR='{}' exec /bin/sh -c \"$last\"\n",
            far.display(),
            remote.display()
        ),
    );
    ssh
}

/// Run a qoop command on the other machine, as somebody else there would.
fn there(ssh: &Path, command: &str) {
    let status = Command::new(ssh)
        .args(["devbox.example", command])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("ssh");
    assert!(status.success(), "{command}: {status}");
}

/// The daemons, ended whatever the test did.
struct Stop(Vec<PathBuf>);

impl Drop for Stop {
    fn drop(&mut self) {
        for runtime in &self.0 {
            let _ = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
                .arg("stop")
                .env("QOOP_RUNTIME_DIR", runtime)
                .env("XDG_CONFIG_HOME", runtime.join("config"))
                .env_remove("QOOP_SESSION")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

struct Tui {
    stream: tokio::io::DuplexStream,
    connection: Connection,
    inbuf: BytesMut,
    unread: std::collections::VecDeque<Incoming>,
    seq: u32,
    spaces: Vec<WorkspaceRow>,
}

impl Tui {
    async fn ask_spaces(&mut self) {
        let request = ControlRequest::ListWorkspaces {
            id: "spaces".into(),
        };
        let bytes = client::encode_control_seq(&request, &mut self.seq).expect("encode");
        self.stream.write_all(&bytes).await.expect("write");
    }

    async fn until(&mut self, what: &str, within: u64, want: impl Fn(&Incoming) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(within);
        loop {
            let fresh = self.connection.drain(&mut self.inbuf).expect("decode");
            self.unread.extend(fresh);
            while let Some(incoming) = self.unread.pop_front() {
                if let Incoming::Control(ControlResponse::Workspaces { workspaces, .. }) = &incoming
                {
                    self.spaces.clone_from(workspaces);
                }
                if want(&incoming) {
                    return;
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let read = self.stream.read_buf(&mut self.inbuf);
            match tokio::time::timeout(left, read).await {
                Ok(Ok(n)) if n > 0 => {}
                other => panic!("waiting for {what}: {other:?}; spaces {:?}", self.spaces),
            }
        }
    }

    async fn until_space(&mut self, what: &str, within: u64, want: fn(&WorkspaceRow) -> bool) {
        self.until(what, within, |incoming| {
            matches!(incoming, Incoming::Control(ControlResponse::Workspaces { workspaces, .. })
                if workspaces.iter().any(|w| w.name.starts_with("devbox:") && want(w)))
        })
        .await;
    }
}

#[test]
fn a_first_tab_somebody_else_starts_on_a_machine_let_go_is_listed_by_itself() {
    let (local, remote, home) = (private_dir(), private_dir(), private_dir());
    let ssh = fake_ssh(home.path(), remote.path());
    // SAFETY: the only test of this binary, before the runtime or any other thread exists. The
    // mux spawns `ssh` by name, and must read neither the real cache nor the real list.
    unsafe {
        std::env::set_var(
            "PATH",
            format!("{}:/usr/bin:/bin", home.path().join("bin").display()),
        );
        std::env::set_var("XDG_CACHE_HOME", home.path().join("cache"));
        std::env::set_var("QOOP_REMOTES", home.path().join("remotes.json"));
        std::env::remove_var("QOOP_SESSION");
    }
    let _stop = Stop(vec![
        local.path().to_path_buf(),
        remote.path().to_path_buf(),
    ]);
    let mut daemon = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .arg("daemon")
        .env("QOOP_RUNTIME_DIR", local.path())
        .env("XDG_CONFIG_HOME", local.path().join("config"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("local daemon");
    let far = socket_of(remote.path());
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::os::unix::net::UnixStream::connect(socket_of(local.path())).is_err() {
        assert!(Instant::now() < deadline, "the local daemon never listened");
        std::thread::sleep(Duration::from_millis(50));
    }

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(Box::pin(async {
        let here = client::connect(&socket_of(local.path()), "test")
            .await
            .expect("connect");
        let (stream, mux) = tokio::io::duplex(1 << 20);
        let devbox = Remote {
            name: "devbox".into(),
            target: "devbox.example".into(),
        };
        tokio::spawn(qoop_tui::mux::serve(mux, Some(here), vec![devbox], None));
        let mut tui = Tui {
            stream,
            connection: Connection::new(),
            inbuf: BytesMut::new(),
            unread: Default::default(),
            seq: 0,
            spaces: Vec::new(),
        };

        // Nothing is awake there, so the link is let go; watched as it is, the daemon leaves
        // all the same, and watching starts no other.
        tui.until_space("the link to be let go", 40, |w| {
            w.link == Some(LinkState::Parked)
        })
        .await;
        let deadline = Instant::now() + Duration::from_secs(30);
        while far.exists() {
            assert!(Instant::now() < deadline, "the watch held the daemon there");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!far.exists(), "the watch started a daemon there");

        // Somebody else's first tab, which starts the next daemon. Nothing is asked from here.
        there(&ssh, "qoop ensure-awake");
        tui.until_space("the first tab somebody else started", 15, |w| {
            w.link == Some(LinkState::Up) && w.terminals > 0
        })
        .await;

        // A space somebody else makes there, with no tab in it, is said too.
        let (mut other, _) = client::connect(&far, "somebody").await.expect("connect");
        let made = ControlRequest::CreateWorkspace {
            id: "made".into(),
            name: "elsewhere".into(),
        };
        let bytes = client::encode_control_seq(&made, &mut 0).expect("encode");
        other.write_all(&bytes).await.expect("write");
        tui.until("the news of a space", 10, |incoming| {
            matches!(incoming, Incoming::Event(EventMessage::SpacesChanged))
        })
        .await;
        tui.ask_spaces().await;
        tui.until_space("the space somebody else made", 10, |w| {
            w.name == "devbox:elsewhere"
        })
        .await;
    }));
    drop(rt);
    let _ = daemon.kill();
    let _ = daemon.wait();
}
