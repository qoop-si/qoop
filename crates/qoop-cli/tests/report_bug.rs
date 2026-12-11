//! `qoop bug` and `qoop bug --logs`, through the real binary and a real daemon.
//!
//! The agent is a stand-in `claude` script that writes down its first message; `gh`, `curl`,
//! `open` and friends are stand-ins that leave a marker when they run, so a command that
//! reached for any of them shows.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

const NOT_RUN: [&str; 5] = ["gh", "curl", "wget", "open", "xdg-open"];

struct Stack {
    child: Child,
    dir: tempfile::TempDir,
    bin: tempfile::TempDir,
}

impl Stack {
    /// A daemon whose tabs find the stand-ins first. With `agent`, a stand-in `claude` too.
    fn start(agent: bool) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
        let bin = tempfile::tempdir().expect("bin");
        if agent {
            let said = bin.path().join("claude.said");
            script(
                &bin.path().join("claude"),
                // Written beside and moved into place, so a reader never sees half of it.
                &format!(
                    "#!/bin/sh\nprintf '%s' \"$1\" > '{0}.part'\nmv '{0}.part' '{0}'\n",
                    said.display()
                ),
            );
        }
        for name in NOT_RUN {
            let marker = bin.path().join(format!("ran.{name}"));
            script(
                &bin.path().join(name),
                &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
            );
        }
        let path = format!("{}:/usr/bin:/bin", bin.path().display());
        let child = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
            .arg("daemon")
            .env("QOOP_RUNTIME_DIR", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("SHELL", "/bin/sh")
            .env("PATH", path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the daemon");
        let socket = qoop_testkit::socket_in(dir.path());
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !socket.exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(socket.exists(), "the daemon never bound its socket");
        qoop_testkit::open_first_terminal(&socket);
        std::thread::sleep(Duration::from_millis(500));
        Self { child, dir, bin }
    }

    fn qoop(&self, args: &[&str]) -> Output {
        qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
            .args(args)
            .env("QOOP_RUNTIME_DIR", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.bin.path().display()),
            )
            .output()
            .expect("run qoop")
    }

    fn marker(&self, name: &str) -> PathBuf {
        self.bin.path().join(name)
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // This test's daemon, by its own handle. Never `pkill qoop daemon`.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, body).expect("write a stand-in");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn wait_for(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(body) = std::fs::read_to_string(path)
            && !body.is_empty()
        {
            return body;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{} never appeared", path.display());
}

#[test]
fn help_lists_both_forms_and_a_stray_flag_is_refused() {
    for args in [&["bug", "--help"][..], &["bug", "-h"][..]] {
        let out = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
            .args(args)
            .output()
            .expect("run qoop");
        let said = text(&out.stdout);
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
        assert!(said.contains("qoop bug [what is wrong...]"), "{said}");
        assert!(said.contains("qoop bug --logs [--lines N]"), "{said}");
        assert!(said.contains("posts nothing"), "{said}");
    }
    // The main help lists it too, and qass's `qoop report` is left as it was.
    let main = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .arg("--help")
        .output()
        .expect("run qoop");
    assert!(text(&main.stdout).contains("qoop bug [what is wrong...]"));
    let old = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .args(["report", "--help"])
        .output()
        .expect("run qoop");
    assert!(!text(&old.stdout).contains("bug"));
    let out = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .args(["bug", "--nope"])
        .output()
        .expect("run qoop");
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("unknown flag --nope"),
        "{}",
        text(&out.stderr)
    );
    let out = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"))
        .args(["bug", "--logs", "--lines", "0"])
        .output()
        .expect("run qoop");
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("from 1 to 500"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_report_opens_a_tab_that_gets_the_playbook_and_the_words_and_nothing_is_sent() {
    let stack = Stack::start(true);
    let out = stack.qoop(&["bug", "the sidebar says done while", "it works"]);
    let said_out = text(&out.stdout);
    assert!(out.status.success(), "{said_out} {}", text(&out.stderr));
    assert!(said_out.contains("opened tab"), "{said_out}");
    assert!(
        said_out.contains("claude drafts the bug report"),
        "{said_out}"
    );
    assert!(said_out.contains("nothing is posted or sent"), "{said_out}");

    let first = wait_for(&stack.bin.path().join("claude.said"));
    assert!(first.contains("never send anything anywhere"), "{first}");
    assert!(first.contains("`qoop bug --logs`"), "{first}");
    assert!(first.contains("bug-reports"), "{first}");
    assert!(
        first
            .trim_end()
            .ends_with("Their words: the sidebar says done while it works"),
        "{first}"
    );
    // The agent's tab is the command's only side effect: no `gh`, no network tool, no browser.
    for name in NOT_RUN {
        assert!(
            !stack.marker(&format!("ran.{name}")).exists(),
            "{name} was run"
        );
    }
}

#[test]
fn with_no_agent_to_draft_with_it_says_what_to_install() {
    let stack = Stack::start(false);
    let out = stack.qoop(&["bug"]);
    assert!(!out.status.success());
    let err = text(&out.stderr);
    assert!(err.contains("Claude Code or Codex"), "{err}");
    assert!(!stack.marker("ran.gh").exists());
}

#[test]
fn the_daemon_log_is_shown_with_paths_names_emails_and_tokens_taken_out() {
    let stack = Stack::start(false);
    let log = stack.dir.path().join("sessions/default/qoopd.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    // Appended, as the daemon does: it may hold this file open and write a line of its own.
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    std::io::Write::write_all(
        &mut file,
        b"qoopd: tab 9 cwd /Users/zed/work/acme opened\n\
          qoopd: push failed for zed@example.com, token=9f8e7d6c5b4a39281706f5e4d3c2b1a0\n\
          qoopd: terminal 12 ended its turn\n",
    )
    .unwrap();
    let out = stack.qoop(&["bug", "--logs", "--lines", "50"]);
    let said = text(&out.stdout);
    assert!(out.status.success(), "{said} {}", text(&out.stderr));
    assert!(said.contains("cwd ~/work/acme opened"), "{said}");
    assert!(
        said.contains("push failed for <email>, token=<secret>"),
        "{said}"
    );
    assert!(said.contains("terminal 12 ended its turn"), "{said}");
    for private in ["zed", "example.com", "9f8e7d6c"] {
        assert!(!said.contains(private), "{private} leaked: {said}");
    }
}
