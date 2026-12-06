//! `qoop schedule add --to <tab>` against a live daemon, with stand-in agents named `claude`
//! (`qoop_testkit::STUB_AGENT`, in its turn mode): a run goes into the agent of that tab, which
//! keeps its conversation, rather than a new agent each time. The tab is started when there is
//! none, typed into when its agent is at rest, woken when it sleeps, and left alone (its lines
//! staying new) while it is busy, asking, or a person is typing in it; a shell, or two tabs of
//! one name, are refused.
//!
//! Runs are driven the way the daemon starts them, `qoop schedule fire <id> --slot <s> --seen`
//! with the last check's lines on stdin, so no test waits on a timer.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

struct Stack {
    child: Option<Child>,
    dir: tempfile::TempDir,
}

impl Stack {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_qoop"), bin.join("qoop")).unwrap();
        std::fs::write(bin.join("claude"), qoop_testkit::STUB_AGENT).unwrap();
        std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let mut stack = Self { child: None, dir };
        stack.spawn_daemon();
        qoop_testkit::open_first_terminal(&qoop_testkit::socket_in(stack.dir.path()));
        stack
    }

    fn command(&self) -> std::process::Command {
        let mut cmd = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"));
        cmd.env("QOOP_RUNTIME_DIR", self.dir.path())
            // A scheduled run is done 1 second after it looks finished, not 15.
            .env("QOOP_RUN_SETTLE_SECS", "1")
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .env("SHELL", "/bin/sh")
            // Every stand-in, the first message's and a woken one's (started bare), logs here
            // and takes any line as a prompt.
            .env("STUB_LOG", self.path("agent.log"))
            .env("STUB_TURN", "1")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.dir.path().join("bin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            );
        for var in ["QOOP_TERMINAL", "QOOP_TOKEN", "QORO_TERMINAL", "QORO_TOKEN"] {
            cmd.env_remove(var);
        }
        cmd
    }

    fn spawn_daemon(&mut self) {
        let child = self
            .command()
            .arg("daemon")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the daemon");
        let socket = qoop_testkit::socket_in(self.dir.path());
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !socket.exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(socket.exists(), "the daemon never bound its socket");
        self.child = Some(child);
    }

    fn stop_daemon(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = self.command().arg("stop").output();
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let out = self.command().args(args).output().expect("run qoop");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn wait(&self, mut until: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if until() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.path("agent.log")).unwrap_or_default()
    }

    /// The rows of `qoop agents --json`.
    fn agents(&self) -> Vec<serde_json::Value> {
        let (_, out, _) = self.run(&["agents", "--json"]);
        serde_json::from_str(&out).unwrap_or_default()
    }

    fn state_of(&self, terminal: &str) -> String {
        self.agents()
            .into_iter()
            .find(|r| r["terminal"] == terminal.parse::<u64>().unwrap_or(0))
            .and_then(|r| r["state"].as_str().map(String::from))
            .unwrap_or_default()
    }

    /// The terminals of the tabs named `name`.
    fn tabs_named(&self, name: &str) -> Vec<String> {
        self.agents()
            .into_iter()
            .filter(|r| r["name"] == name)
            .map(|r| r["terminal"].to_string())
            .collect()
    }

    /// A stand-in agent in a tab named `name`, at rest, with a session it can be resumed by.
    /// Its terminal.
    fn agent(&self, name: &str) -> String {
        let session = format!("STUB_SESSION=sess-{name}");
        let (ok, out, err) = self.run(&[
            "new", "--name", name, "--space", "app", "--", &session, "claude",
        ]);
        assert!(ok, "new failed: {err}");
        let terminal = out.trim().to_string();
        assert!(
            self.wait(|| self.state_of(&terminal) == "idle"),
            "{name} never read idle: {:?}",
            self.agents()
        );
        terminal
    }

    fn send(&self, terminal: &str, line: &str) {
        let (ok, _, err) = self.run(&["send", terminal, line, "--enter"]);
        assert!(ok, "send failed: {err}");
    }

    fn schedule(&self, name: &str) -> serde_json::Value {
        let (_, out, _) = self.run(&["schedule", "ls", "--json"]);
        let all: Vec<serde_json::Value> = serde_json::from_str(&out).expect("json");
        all.into_iter()
            .find(|s| s["name"] == name)
            .unwrap_or_else(|| panic!("no schedule {name}"))
    }

    /// One answer of the daemon's database (beside its socket), its rows one per line.
    fn sql(&self, query: &str) -> String {
        let db = qoop_testkit::socket_in(self.dir.path()).with_file_name("qoop.db");
        let out = std::process::Command::new("sqlite3")
            .arg(&db)
            .arg(query)
            .output()
            .expect("sqlite3");
        String::from_utf8_lossy(&out.stdout).trim_end().to_string()
    }

    /// The lines the watch's last check saw.
    fn seen(&self, name: &str) -> Option<String> {
        let text = self.sql(&format!(
            "SELECT w.seen FROM schedule_watch w JOIN schedule s ON s.id = w.schedule \
             WHERE s.name = '{name}' AND w.seen IS NOT NULL"
        ));
        (!text.is_empty()).then_some(text)
    }

    /// How the last run of `name` ended, empty while it is open.
    fn outcome(&self, name: &str) -> String {
        self.sql(&format!(
            "SELECT coalesce(r.outcome, '') FROM schedule_run r JOIN schedule s \
             ON s.id = r.schedule WHERE s.name = '{name}' ORDER BY r.id DESC LIMIT 1"
        ))
    }

    /// A watch of `events.log` sending its runs to `to`, its first check taken.
    fn watch(&self, name: &str, to: &str) {
        std::fs::write(self.path("events.log"), "evt-0 seeded\n").unwrap();
        let check = format!("cat '{}'", self.path("events.log").display());
        let work = self.path("work");
        let (ok, out, err) = self.run(&[
            "schedule",
            "add",
            name,
            "--watch",
            &check,
            "--to",
            to,
            "--space",
            "app",
            "--cwd",
            work.to_str().unwrap(),
            "--",
            "answer each event",
        ]);
        assert!(ok, "add failed: {err}");
        assert!(out.contains(&format!("→ {to}")), "{out}");
        assert!(
            self.wait(|| self.seen(name).is_some()),
            "the first check never reported"
        );
    }

    /// One run of `name` with the event `line` new, as the daemon starts it.
    fn fire(&self, name: &str, line: &str) {
        let seen = self.seen(name).unwrap_or_default();
        let log = self.path("events.log");
        let mut all = std::fs::read_to_string(&log).unwrap();
        all.push_str(&format!("{line}\n"));
        std::fs::write(&log, all).unwrap();
        let row = self.schedule(name);
        let (id, slot) = (row["id"].to_string(), row["last_slot"].to_string());
        let mut fire = self
            .command()
            .args(["schedule", "fire", &id, "--slot", &slot, "--seen"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            fire.stdin
                .take()
                .unwrap()
                .write_all(seen.as_bytes())
                .unwrap();
        }
        assert!(fire.wait().unwrap().success());
    }

    fn result(&self, name: &str) -> String {
        self.schedule(name)["last_result"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        self.stop_daemon();
    }
}

/// No tab of that name: the run starts one by that name, with the prompt and the new line;
/// the next run goes into it, typed once, no new tab, and its run ends done.
#[test]
fn a_run_starts_the_named_tab_then_goes_into_it() {
    let stack = Stack::start();
    stack.watch("events", "triage");
    stack.fire("events", "evt-1 deploy failed");
    assert!(
        stack.wait(|| stack.tabs_named("triage").len() == 1),
        "no tab named triage: {:?}",
        stack.agents()
    );
    assert!(stack.wait(|| stack.log().contains("> evt-1 deploy failed")));
    assert!(!stack.log().contains("evt-0"), "{}", stack.log());
    let tab = stack.tabs_named("triage")[0].clone();
    assert!(stack.wait(|| stack.state_of(&tab) == "idle"));

    stack.fire("events", "evt-2 disk full");
    assert_eq!(stack.result("events"), "started");
    assert_eq!(
        stack.tabs_named("triage"),
        vec![tab.clone()],
        "no second tab"
    );
    let log = stack.log();
    assert_eq!(log.matches("> evt-2 disk full").count(), 1, "{log}");
    assert!(
        log.contains("[from schedule events] answer each event"),
        "{log}"
    );
    assert!(
        !log.contains("> evt-1 deploy failed\n> evt-2"),
        "only the new line: {log}"
    );
    assert!(
        stack.wait(|| stack.outcome("events") == "done"),
        "the run never ended done: {:?}",
        stack.outcome("events")
    );
}

/// A sleeping tab is woken, under the same number, and the line reaches its agent.
#[test]
fn a_run_wakes_a_sleeping_tab_and_goes_into_it() {
    let stack = Stack::start();
    let tab = stack.agent("triage");
    assert!(
        stack.wait(|| stack.run(&["sleep", "--tab", &tab]).0),
        "tab {tab} never went to sleep"
    );
    stack.watch("events", "triage");
    stack.fire("events", "evt-3 woke me");
    assert_eq!(
        stack.result("events"),
        "started",
        "{:?}",
        stack.schedule("events")
    );
    assert_eq!(stack.schedule("events")["last_terminal"].to_string(), tab);
    assert!(
        stack.wait(|| stack.log().contains("> evt-3 woke me")),
        "{}",
        stack.log()
    );
}

/// A busy agent is left alone and its lines stay new; once it is free the next run delivers.
/// One asking a question is busy too, and so is one a person is typing in.
#[test]
fn a_busy_asking_or_attended_agent_is_left_alone_and_the_lines_wait() {
    let stack = Stack::start();
    let tab = stack.agent("triage");
    stack.watch("events", "triage");
    stack.send(&tab, "BUSY");
    assert!(stack.wait(|| stack.state_of(&tab) == "working"));
    let before = stack.seen("events");
    stack.fire("events", "evt-4 later");
    assert!(
        stack.result("events").starts_with("skipped: "),
        "{:?}",
        stack.schedule("events")
    );
    assert_eq!(stack.seen("events"), before, "the baseline did not move");
    assert!(!stack.log().contains("> evt-4"), "{}", stack.log());

    stack.send(&tab, "FREE");
    assert!(stack.wait(|| stack.state_of(&tab) == "idle"));
    stack.fire("events", "evt-5 now");
    assert_eq!(stack.result("events"), "started");
    let log = stack.log();
    assert!(
        log.contains("> evt-4 later") && log.contains("> evt-5 now"),
        "{log}"
    );

    stack.send(&tab, "ASK");
    assert!(stack.wait(|| stack.state_of(&tab) == "blocked"));
    stack.fire("events", "evt-6 asked");
    assert!(stack.result("events").starts_with("skipped: "));
    assert!(!stack.log().contains("> evt-6"));
    stack.send(&tab, "FREE");
    assert!(stack.wait(|| stack.state_of(&tab) == "idle"));

    // A person's draft, typed from the interface without Enter: nothing is typed over it.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let socket = qoop_testkit::socket_in(stack.dir.path());
    let mut person = rt.block_on(async {
        let (stream, inbuf) = qoop_runtime::client::connect(&socket, qoop_proto::INTERFACE_ID)
            .await
            .expect("connect");
        qoop_testkit::TestClient::from_parts(stream, inbuf, 1)
    });
    let number: u32 = tab.parse().unwrap();
    rt.block_on(person.input_to(number, b"half a thought"));
    std::thread::sleep(Duration::from_millis(500));
    stack.fire("events", "evt-7 typing");
    assert!(
        stack.result("events").starts_with("skipped: a person"),
        "{:?}",
        stack.schedule("events")
    );
    assert!(!stack.log().contains("> evt-7"));
}

/// A tab whose agent quit is a shell: refused, and a line that would be a command if typed
/// there is never run. Two tabs of one name are refused too.
#[test]
fn a_shell_or_two_tabs_of_one_name_are_refused() {
    let stack = Stack::start();
    let tab = stack.agent("triage");
    stack.watch("events", "triage");
    stack.send(&tab, "EXIT");
    assert!(
        stack.wait(|| stack
            .agents()
            .iter()
            .any(|r| r["terminal"] == tab.parse::<u64>().unwrap() && r["agent"] == false)),
        "the agent never quit: {:?}",
        stack.agents()
    );
    let pwned = stack.path("pwned");
    stack.fire("events", &format!("x $(touch '{}')", pwned.display()));
    assert_eq!(
        stack.result("events"),
        "failed: tab triage has no agent running"
    );
    std::thread::sleep(Duration::from_secs(1));
    assert!(!pwned.exists(), "a line was run in the shell");

    let other = stack.agent("triage");
    assert_ne!(other, tab);
    stack.fire("events", "evt-8 twice");
    assert_eq!(stack.result("events"), "failed: 2 tabs are named triage");
    assert!(!stack.log().contains("> evt-8"));
}

/// Where runs go, how often a watch looks and its quiet hours read back, clear, and stay
/// through a restart; a default tab name and an interval on a cron schedule are refused.
#[test]
fn the_trigger_reads_back_clears_and_survives_a_restart() {
    let mut stack = Stack::start();
    let work = stack.path("work");
    let (ok, out, err) = stack.run(&[
        "schedule",
        "add",
        "events",
        "--watch",
        "true",
        "--to",
        "triage",
        "--every",
        "2m",
        "--quiet",
        "23:00-08:00",
        "--cwd",
        work.to_str().unwrap(),
        "--",
        "go",
    ]);
    assert!(ok, "{err}");
    assert!(
        out.contains("on change, every 2m, quiet 23:00-08:00"),
        "{out}"
    );
    assert!(out.contains("→ triage: no tab yet"), "{out}");
    let row = stack.schedule("events");
    assert_eq!(
        (
            row["to"].as_str(),
            row["every"].as_i64(),
            row["quiet"].as_str()
        ),
        (Some("triage"), Some(120), Some("23:00-08:00"))
    );
    let (_, list, _) = stack.run(&["schedule", "ls"]);
    assert!(list.contains("→ triage"), "{list}");

    stack.stop_daemon();
    stack.spawn_daemon();
    assert_eq!(stack.schedule("events")["to"], "triage");

    let (ok, _, err) = stack.run(&["schedule", "edit", "events", "--to", "", "--quiet", ""]);
    assert!(ok, "{err}");
    let row = stack.schedule("events");
    assert!(
        row.get("to").is_none() && row.get("quiet").is_none(),
        "{row}"
    );
    assert_eq!(row["every"], 120, "what was not given stays");

    let (ok, _, err) = stack.run(&[
        "schedule",
        "add",
        "x",
        "--watch",
        "true",
        "--to",
        "claude",
        "--cwd",
        work.to_str().unwrap(),
        "--",
        "go",
    ]);
    assert!(!ok && err.contains("tab bar"), "{err}");
    let (ok, _, _) = stack.run(&[
        "schedule",
        "add",
        "y",
        "--cron",
        "0 9 * * *",
        "--every",
        "5m",
        "--cwd",
        work.to_str().unwrap(),
        "--",
        "go",
    ]);
    assert!(!ok, "an interval on a cron schedule");
}
