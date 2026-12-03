//! `qoop relay --no-start`: what an update nobody asked for opens on another machine. With no
//! daemon there it starts none (that would wake tabs and resume agents a `qoop stop` ended)
//! and says so, in the sentence `qoop update` matches.

use std::process::Stdio;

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
