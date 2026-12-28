//! `qoop qass move` between two isolated stacks, each with its own daemon, home and stand-in
//! agent named `claude` (`qoop_testkit::STUB_AGENT`); `ssh` is a stand-in that runs the command
//! against the other stack. A move carries what qass knows, never its run state, leaves one qass
//! in total and deletes nothing; one that fails leaves the qass here as it was.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// One computer.
struct Stack {
    child: Option<Child>,
    dir: tempfile::TempDir,
}

impl Stack {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
        let mut stack = Self { child: None, dir };
        let bin = stack.path("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(stack.path("home")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_qoop"), bin.join("qoop")).unwrap();
        stack.agent_is(qoop_testkit::STUB_AGENT);
        stack.child = Some(
            stack
                .command()
                .arg("daemon")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn the daemon"),
        );
        let socket = qoop_testkit::socket_in(stack.dir.path());
        assert!(
            wait(|| socket.exists()),
            "the daemon never bound its socket"
        );
        qoop_testkit::open_first_terminal(&socket);
        // Set up as `qoop skills install` leaves it: the skill in qass's own folder.
        stack.write("data", ".claude/skills/qass/SKILL.md", "stand-in\n");
        stack
    }

    fn agent_is(&self, script: &str) {
        qoop_testkit::write_program(&self.path("bin/claude"), script);
    }

    /// What makes a command this computer's.
    fn env(&self) -> Vec<(&'static str, String)> {
        let at = |name: &str| self.path(name).display().to_string();
        vec![
            ("QOOP_RUNTIME_DIR", self.dir.path().display().to_string()),
            ("HOME", at("home")),
            ("XDG_CONFIG_HOME", at("config")),
            ("XDG_DATA_HOME", at("share")),
            ("STUB_LOG", at("agent.log")),
            ("STUB_TURN", "1".into()),
            ("SHELL", "/bin/sh".into()),
            (
                "PATH",
                format!("{}:/usr/local/bin:/usr/bin:/bin", at("bin")),
            ),
        ]
    }

    fn command(&self) -> std::process::Command {
        let mut cmd = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"));
        cmd.envs(self.env());
        for var in ["QOOP_TERMINAL", "QOOP_TOKEN", "QORO_TERMINAL", "QORO_TOKEN"] {
            cmd.env_remove(var);
        }
        cmd
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let out = self.command().args(args).output().expect("run qoop");
        let said = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&said).into_owned(),
        )
    }

    fn json(&self, args: &[&str]) -> Vec<serde_json::Value> {
        let out = self.command().args(args).output().expect("run qoop");
        serde_json::from_slice(&out.stdout).unwrap_or_default()
    }

    /// qass's folder: `data` its notes, `config` its lessons.
    fn qass(&self, place: &str) -> PathBuf {
        let (_, said) = self.run(&["paths", &format!("qass-{place}")]);
        PathBuf::from(said.trim())
    }

    fn write(&self, place: &str, name: &str, text: &str) {
        let path = self.qass(place).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, place: &str, name: &str) -> Option<String> {
        std::fs::read_to_string(self.qass(place).join(name)).ok()
    }

    /// What a move set aside under `name`, whichever move it was.
    fn set_aside(&self, place: &str, name: &str) -> Vec<String> {
        std::fs::read_dir(self.qass(place))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("before-move-"))
            .filter_map(|e| std::fs::read_to_string(e.path().join(name)).ok())
            .collect()
    }

    /// The qass running here: its terminal, generation and state.
    fn qass_rows(&self) -> Vec<(u64, u64, String)> {
        let folder = self.qass("data").canonicalize().unwrap();
        self.json(&["agents", "--json"])
            .iter()
            .filter(|r| r["agent"] == true)
            .filter(|r| {
                r["cwd"]
                    .as_str()
                    .and_then(|c| Path::new(c).canonicalize().ok())
                    .is_some_and(|c| c == folder)
            })
            .map(|r| {
                (
                    r["terminal"].as_u64().unwrap_or(0),
                    r["generation"].as_u64().unwrap_or(0),
                    r["state"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    fn has_qass_space(&self) -> bool {
        self.json(&["ls", "--json"])
            .iter()
            .any(|s| s["name"] == "qass")
    }

    fn start_qass(&self) {
        let (ok, said) = self.run(&["qass"]);
        assert!(ok, "{said}");
        assert!(
            wait(|| matches!(self.qass_rows().as_slice(), [(_, _, s)] if s == "idle")),
            "qass never came to rest: {:?}",
            self.qass_rows()
        );
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.path("config/qoop/config.toml")).unwrap_or_default()
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        let _ = self.command().arg("stop").output();
        if let Some(mut child) = self.child.take() {
            let left = wait(|| child.try_wait().ok().flatten().is_some());
            if !left {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn wait(mut until: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if until() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Two computers, and what `ssh` from the first one reaches: `far` is the second, `old` the
/// second with an older qoop's version, `down` nothing.
fn two_computers() -> (Stack, Stack) {
    let (here, far) = (Stack::start(), Stack::start());
    let exports: String = far
        .env()
        .iter()
        .map(|(k, v)| format!("export {k}='{v}'\n"))
        .collect();
    qoop_testkit::write_program(
        &here.path("bin/ssh"),
        format!(
            "#!/bin/sh\n\
             for a; do host=$last; last=$a; done\n\
             [ \"$host\" = down.example ] && {{ echo 'no route to host' >&2; exit 255; }}\n\
             case \"$host $last\" in\n\
             cut.example*--close*) echo 'connection lost' >&2; exit 255;;\n\
             late.example*--start*) echo 'said meanwhile' >> '{goals}';;\n\
             esac\n\
             export QOOP_TEST_SANDBOX=1\n{exports}\
             [ \"$host\" = old.example ] && {{ /bin/sh -c \"$last\" | \
             sed 's/\"version\":\"[^\"]*\"/\"version\":\"0.1.0\"/'; exit 0; }}\n\
             /bin/sh -c \"$last\"; code=$?\n\
             case \"$host $last\" in\n\
             cut.example*--start*) echo 'connection lost' >&2; exit 255;;\n\
             esac\n\
             exit $code\n",
            goals = here.qass("data").join("goals.md").display(),
        ),
    );
    let remotes = serde_json::json!([
        {"name": "far", "target": "far.example"},
        {"name": "old", "target": "old.example"},
        {"name": "down", "target": "down.example"},
        {"name": "cut", "target": "cut.example"},
        {"name": "late", "target": "late.example"},
    ]);
    let list = here.path("config/qoop/remotes.json");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(list, remotes.to_string()).unwrap();
    (here, far)
}

#[test]
fn qass_moves_there_and_back_with_its_notes_and_leaves_nothing_behind_lost() {
    let (here, far) = two_computers();
    here.write("data", "goals.md", "T5 the login fix\n");
    here.write("data", "notes/api.md", "its tests are slow\n");
    here.write("data", "prompted.log", "1 2 T3 run state\n");
    here.write("config", "lessons.md", "ask before a release\n");
    here.write("config", "policy", "own repos\n");
    far.write("data", "goals.md", "what far knew\n");
    far.write("config", "owner.md", "what far was told\n");
    here.start_qass();

    let (ok, said) = here.run(&["qass", "move", "far"]);
    assert!(ok, "{said}");
    assert!(said.contains("qass runs on far"), "{said}");
    // One in total, on the other computer, and the old one's space is gone with it.
    assert_eq!(here.qass_rows(), [], "{said}");
    assert!(!here.has_qass_space(), "{said}");
    assert_eq!(far.qass_rows().len(), 1, "{said}");
    // What it knows went along, as it was.
    for (place, name) in [
        ("data", "goals.md"),
        ("data", "notes/api.md"),
        ("data", "hand-id"),
        ("config", "lessons.md"),
        ("config", "policy"),
    ] {
        assert!(here.read(place, name).is_some(), "{name} left its computer");
        assert_eq!(far.read(place, name), here.read(place, name), "{name}");
    }
    assert_eq!(
        far.read("data", "prompted.log"),
        None,
        "run state went along"
    );
    // What the other computer had is set aside, not gone, and not mixed into what came.
    assert_eq!(far.set_aside("data", "goals.md"), ["what far knew\n"]);
    assert_eq!(far.set_aside("config", "owner.md"), ["what far was told\n"]);
    assert_eq!(far.read("config", "owner.md"), None);
    let moved = far.read("data", "moved").expect("the note of the move");
    assert!(moved.contains("\nto far\n"), "{moved}");
    assert!(here.config().contains("on = \"far\""), "{}", here.config());

    // From here on `qoop qass` is that one, and none starts here.
    let (ok, said) = here.run(&["qass"]);
    assert!(ok && said.contains("qass runs on far"), "{said}");
    assert_eq!((here.qass_rows().len(), far.qass_rows().len()), (0, 1));
    // Its switch is turned where it runs, from here too.
    let (ok, said) = here.run(&["qass", "watch", "off"]);
    assert!(ok && said.contains("watching off"), "{said}");
    let (_, said) = far.run(&["qass", "watch"]);
    assert!(said.contains("watching off"), "{said}");
    let (ok, said) = here.run(&["qass", "watch", "on"]);
    assert!(ok, "{said}");
    // Its voice is set there too, but never from a worker's terminal.
    let (ok, said) = here.run(&["new", "--name", "w", "--", "claude"]);
    assert!(ok, "{said}");
    let worker = said.trim().to_string();
    assert!(
        wait(|| here
            .json(&["agents", "--json"])
            .iter()
            .any(|r| r["terminal"].as_u64() == worker.parse().ok() && r["agent"] == true)),
        "the worker never showed as an agent"
    );
    let mut voice = here.command();
    voice.args(["qass", "persona", "custom", "-"]);
    let words = here.path("words");
    std::fs::write(&words, "short and dry\n").unwrap();
    voice.stdin(std::fs::File::open(&words).unwrap());
    let out = voice
        .env("QOOP_TERMINAL", &worker)
        .env("QOOP_TOKEN", "any")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success() && said.contains("not from an agent's terminal"),
        "{said}"
    );
    assert_eq!(far.read("config", "persona.md"), None);
    let out = voice
        .env_remove("QOOP_TERMINAL")
        .env_remove("QOOP_TOKEN")
        .stdin(std::fs::File::open(&words).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        far.read("config", "persona.md")
            .is_some_and(|w| w.contains("short and dry"))
    );
    let (ok, said) = here.run(&["remote", "rm", "far"]);
    assert!(!ok && said.contains("qoop qass move here"), "{said}");
    let (ok, said) = here.run(&["qass", "move", "old"]);
    assert!(!ok && said.contains("qass runs on far"), "{said}");

    // Its start there read the note and rewrote its goals; then it comes back.
    std::fs::remove_file(far.qass("data").join("moved")).unwrap();
    far.write("data", "goals.md", "T3 the work on far\n");
    let (ok, said) = here.run(&["qass", "move", "here"]);
    assert!(ok, "{said}");
    assert_eq!((here.qass_rows().len(), far.qass_rows().len()), (1, 0));
    assert!(!far.has_qass_space(), "{said}");
    assert_eq!(
        here.read("data", "goals.md").as_deref(),
        Some("T3 the work on far\n")
    );
    assert_eq!(here.set_aside("data", "goals.md"), ["T5 the login fix\n"]);
    let moved = here.read("data", "moved").expect("the note of the move");
    assert!(moved.starts_with("from far\n"), "{moved}");
    assert!(!here.config().contains("on = "), "{}", here.config());
    let (ok, said) = here.run(&["qass", "move", "here"]);
    assert!(!ok && said.contains("already here"), "{said}");
}

/// The connection goes while the new one starts: it may be up over there, and the person is told
/// so instead of being left with two of them unknowingly.
#[test]
fn a_start_nobody_heard_back_from_is_said_to_maybe_run() {
    let (here, _far) = two_computers();
    here.write("data", "goals.md", "T5 the login fix\n");
    here.start_qass();
    let was = here.qass_rows();
    let (ok, said) = here.run(&["qass", "move", "cut"]);
    assert!(!ok && said.contains("one may still run on cut"), "{said}");
    assert_eq!(here.qass_rows(), was);
    assert!(!here.config().contains("on = "), "{}", here.config());
}

/// What the old qass wrote after its notes were read stays on the old computer, and is named.
#[test]
fn what_the_old_qass_wrote_while_it_moved_is_named() {
    let (here, far) = two_computers();
    here.write("data", "goals.md", "T5 the login fix\n");
    here.start_qass();
    let (ok, said) = here.run(&["qass", "move", "late"]);
    assert!(ok, "{said}");
    assert!(
        said.contains("only on this computer: data/goals.md"),
        "{said}"
    );
    assert_eq!(
        far.read("data", "goals.md").as_deref(),
        Some("T5 the login fix\n")
    );
}

/// One move at a time: the second would undo half of the first.
#[test]
fn a_second_move_waits_for_no_one_and_is_refused() {
    let (here, far) = two_computers();
    here.write("data", "goals.md", "T5 the login fix\n");
    here.start_qass();
    let first = std::fs::File::create(here.qass("data").join("move.lock")).unwrap();
    first.lock().unwrap();
    let (ok, said) = here.run(&["qass", "move", "far"]);
    assert!(!ok && said.contains("being moved already"), "{said}");
    assert_eq!((here.qass_rows().len(), far.qass_rows().len()), (1, 0));
    first.unlock().unwrap();
    let (ok, said) = here.run(&["qass", "move", "far"]);
    assert!(ok, "{said}");
}

/// A move back before qass read of the last one leaves no note: its notes never spoke of the
/// other computer.
#[test]
fn a_move_back_before_qass_read_of_it_needs_no_rewriting() {
    let (here, far) = two_computers();
    here.write("data", "goals.md", "T5 the login fix\n");
    here.start_qass();
    let (ok, said) = here.run(&["qass", "move", "far"]);
    assert!(ok, "{said}");
    assert!(far.read("data", "moved").is_some());
    let (ok, said) = here.run(&["qass", "move", "here"]);
    assert!(ok, "{said}");
    assert_eq!(here.read("data", "moved"), None);
    assert_eq!(
        here.read("data", "goals.md").as_deref(),
        Some("T5 the login fix\n")
    );
}

#[test]
fn a_move_that_fails_leaves_the_qass_here_as_it_was() {
    let (here, far) = two_computers();
    here.write("data", "goals.md", "T5 the login fix\n");
    here.start_qass();
    let was = here.qass_rows();
    let as_it_was = |why: &str| {
        assert_eq!(here.qass_rows(), was, "after: {why}");
        assert_eq!(
            here.read("data", "goals.md").as_deref(),
            Some("T5 the login fix\n")
        );
        assert!(!here.config().contains("on = "), "after: {why}");
    };
    let refused = |to: &str, want: &str| {
        let (ok, said) = here.run(&["qass", "move", to]);
        assert!(!ok && said.contains(want), "{to}: {said}");
        as_it_was(&said);
    };

    refused("nowhere", "there is no remote called nowhere");
    refused("down", "could not reach qoop on down.example");
    refused("old", "older than");

    // qass itself never moves qass.
    let out = here
        .command()
        .args(["qass", "move", "far"])
        .env("QOOP_FROM_QASS", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    as_it_was("asked by qass");

    // While it works.
    let terminal = was[0].0.to_string();
    let state_is = |want: &str| wait(|| here.qass_rows().iter().any(|(_, _, s)| s == want));
    here.run(&["send", &terminal, "--enter", "BUSY"]);
    assert!(state_is("working"), "{:?}", here.qass_rows());
    let (ok, said) = here.run(&["qass", "move", "far"]);
    assert!(!ok && said.contains("qass is working"), "{said}");
    here.run(&["send", &terminal, "--enter", "FREE"]);
    assert!(state_is("idle"), "{:?}", here.qass_rows());
    as_it_was("it was working");

    // The other computer has a qass of its own: neither is touched.
    far.write("data", "goals.md", "what far knew\n");
    far.start_qass();
    let theirs = far.qass_rows();
    refused("far", "already has a qass");
    assert_eq!(far.qass_rows(), theirs);
    assert_eq!(
        far.read("data", "goals.md").as_deref(),
        Some("what far knew\n")
    );
    far.run(&["close", &theirs[0].0.to_string()]);
    assert!(wait(|| far.qass_rows().is_empty()));
    std::fs::remove_file(far.qass("data").join("starting")).unwrap();

    // Its agent does not come up there: no half-started tab stays, and what far knew is kept.
    far.agent_is("#!/bin/sh\nexit 1\n");
    refused("far", "qass did not start on far");
    assert_eq!(far.qass_rows(), []);
    assert!(!far.has_qass_space());
    assert_eq!(far.set_aside("data", "goals.md"), ["what far knew\n"]);
}
