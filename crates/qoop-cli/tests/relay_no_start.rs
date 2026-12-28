//! `qoop relay --no-start`: what an update nobody asked for opens on another machine. With no
//! daemon there it starts none (that would wake tabs and resume agents a `qoop stop` ended)
//! and says so, in the sentence `qoop update` matches. With `--wait` it waits there for one
//! instead, and `--deflate` sends what the daemon says compressed.

use std::io::Write;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Every file under `dir`, at any depth.
fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn relay_no_start_with_no_daemon_starts_none_and_says_so() {
    let runtime = tempfile::tempdir().expect("runtime");
    std::fs::set_permissions(
        runtime.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .expect("chmod");
    let out = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .env("QOOP_RUNTIME_DIR", runtime.path())
        .args(["relay", "--no-start"])
        .stdin(Stdio::null())
        .output()
        .expect("qoop relay");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "relayed with no daemon: {said}");
    assert!(said.contains("qoop is not running there"), "{said}");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let sockets: Vec<_> = files(runtime.path())
        .into_iter()
        .filter(|p| p.ends_with("qoopd.sock"))
        .collect();
    assert!(sockets.is_empty(), "a daemon was started: {sockets:?}");
}

fn relay(runtime: &std::path::Path, words: &[&str]) -> Child {
    qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .env("QOOP_RUNTIME_DIR", runtime)
        .env("XDG_CONFIG_HOME", runtime.join("config"))
        .arg("relay")
        .args(words)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("qoop relay")
}

/// The far side hanging up is all that ends a wait for a daemon nobody starts.
#[test]
fn a_waiting_relay_starts_no_daemon_and_ends_with_its_input() {
    let runtime = tempfile::tempdir().expect("runtime");
    std::fs::set_permissions(
        runtime.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .expect("chmod");
    let mut relay = relay(runtime.path(), &["--no-start", "--wait"]);
    let mut input = relay.stdin.take().expect("stdin");
    input.write_all(b"a hello, held until then").expect("write");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(matches!(relay.try_wait(), Ok(None)), "it did not wait");
    let sockets = files(runtime.path())
        .into_iter()
        .filter(|p| p.ends_with("qoopd.sock"))
        .count();
    assert_eq!(sockets, 0, "a daemon was started");
    drop(input);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && matches!(relay.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let ended = !matches!(relay.try_wait(), Ok(None));
    let _ = relay.kill();
    let _ = relay.wait();
    assert!(ended, "it outlived its input");
}
