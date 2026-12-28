//! The scripts of the `qoop-move` skill, run as installed, against a home of their own. No
//! host is contacted: `ssh` is a stand-in that runs the far side on this computer.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("qmv")
            .tempdir()
            .expect("temp dir");
        let home = Home { dir };
        for d in ["home", "bin", "rt", "far"] {
            std::fs::create_dir_all(home.at(d)).expect("dir");
        }
        let mut install = home.command(env!("CARGO_BIN_EXE_qoop"));
        install.args(["skills", "install", "claude"]);
        let (ok, said) = run(install);
        assert!(ok, "{said}");
        home
    }

    /// Real paths: a Mac's temp folder is reached through a link.
    fn at(&self, rel: &str) -> PathBuf {
        self.dir.path().canonicalize().expect("real path").join(rel)
    }

    fn write(&self, rel: &str, body: &str) {
        let path = self.at(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(path, body).expect("write");
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.at(rel)).unwrap_or_default()
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = qoop_testkit::sandboxed(program);
        cmd.env("HOME", self.at("home"))
            .env("XDG_CONFIG_HOME", self.at("home/.config"))
            .env("XDG_DATA_HOME", self.at("home/.local/share"))
            .env("QOOP_RUNTIME_DIR", self.at("rt"))
            .env("FAR", self.at("far"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.at("bin").display()),
            )
            .current_dir(self.at(""));
        cmd
    }

    /// An installed script, with its exit and everything it said.
    fn script(&self, name: &str, args: &[&str]) -> (bool, String) {
        let path = self.at("home/.claude/skills/qoop-move").join(name);
        let mut cmd = self.command(path);
        cmd.args(args);
        run(cmd)
    }

    fn git(&self, dir: &str, args: &[&str]) -> String {
        let mut cmd = self.command("git");
        cmd.arg("-C").arg(self.at(dir)).args(args);
        let (ok, said) = run(cmd);
        assert!(ok, "git {args:?} in {dir}: {said}");
        said.trim().to_string()
    }

    fn commit(&self, dir: &str, file: &str, body: &str) {
        self.write(&format!("{dir}/{file}"), body);
        self.git(dir, &["add", file]);
        self.git(dir, &["commit", "-qm", file]);
    }

    /// An origin with one commit, cloned as `proj/app`.
    fn project(&self) {
        self.git("", &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        self.git("", &["clone", "-q", "origin.git", "proj/app"]);
        self.commit("proj/app", "tracked.txt", "one\n");
        self.git("proj/app", &["push", "-q", "origin", "HEAD:main"]);
    }

    fn pack(&self, out: &str) -> (bool, String) {
        let (project, out) = (self.at("proj"), self.at(out));
        self.script("work.sh", &["pack", s(&project), s(&out)])
    }

    fn restore(&self, there: &str, out: &str) -> (bool, String) {
        let app = format!("{there}/app");
        self.git("", &["clone", "-q", "origin.git", &app]);
        let (there, out) = (self.at(there), self.at(out));
        self.script("work.sh", &["restore", s(&there), s(&out)])
    }
}

fn s(path: &Path) -> &str {
    path.to_str().expect("utf8")
}

fn run(mut cmd: Command) -> (bool, String) {
    let out = cmd.output().expect("run");
    let mut said = String::from_utf8_lossy(&out.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), said)
}

#[test]
fn work_no_remote_has_arrives_and_secrets_stay() {
    let home = Home::new();
    home.project();
    // A branch whose remote branch is gone, though a tracking ref still names it.
    home.git("proj/app", &["checkout", "-qb", "gone"]);
    home.commit("proj/app", "gone.txt", "gone\n");
    home.git("proj/app", &["push", "-q", "origin", "gone"]);
    home.git("origin.git", &["branch", "-q", "-D", "gone"]);
    let gone = home.git("proj/app", &["rev-parse", "gone"]);
    home.git("proj/app", &["checkout", "-q", "main"]);
    // A commit on main that no remote has, and nothing loose beside it.
    home.commit("proj/app", "unpushed.txt", "mine\n");
    let main = home.git("proj/app", &["rev-parse", "main"]);
    home.write("proj/app/.git/info/exclude", ".claude/\n");
    // A worktree deeper than a shallow search reaches.
    home.git(
        "proj/app",
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "deep",
            ".claude/worktrees/deep",
        ],
    );
    home.write("proj/app/.claude/worktrees/deep/tracked.txt", "deep\n");
    // A worktree with new files, a secret and a repository of its own inside.
    home.git(
        "proj/app",
        &["worktree", "add", "-q", "-b", "side", "../side"],
    );
    home.write("proj/side/tracked.txt", "changed\n");
    home.write("proj/side/new dir/a.txt", "a\n");
    home.write("proj/side/.env", "KEY=SECRETVAL\n");
    home.git("proj/side", &["init", "-q", "nested"]);
    home.write("proj/side/nested/.env", "KEY=SECRETVAL\n");

    let (ok, said) = home.pack("pack");
    assert!(ok, "{said}");
    assert!(said.contains("LEFT OUT side/.env"), "{said}");
    assert!(said.contains("LEFT OUT side/nested/"), "{said}");

    let (ok, said) = home.restore("there", "pack");
    assert!(!ok, "main differs there, so restore cannot pass: {said}");
    assert!(said.contains("DIFFERS app branch main"), "{said}");
    assert_eq!(
        home.git("there/app", &["rev-parse", "refs/moved/main"]),
        main
    );
    assert_eq!(home.git("there/app", &["rev-parse", "gone"]), gone);
    assert_eq!(
        home.read("there/app/.claude/worktrees/deep/tracked.txt"),
        "deep\n",
        "{said}"
    );
    assert_eq!(home.read("there/side/new dir/a.txt"), "a\n", "{said}");
    assert!(said.contains("OK side"), "{said}");
    assert!(!home.at("there/side/.env").exists());
    assert!(!home.at("there/side/nested").exists());
}

#[test]
fn ok_means_the_same_content() {
    let home = Home::new();
    home.project();
    home.git(
        "proj/app",
        &["worktree", "add", "-q", "-b", "side", "../side"],
    );
    home.write("proj/side/new/a.txt", "a\n");
    let (ok, said) = home.pack("pack");
    assert!(ok, "{said}");
    // The same names and the same number of changes, other bytes.
    home.write("swap/new/a.txt", "b\n");
    let mut tar = home.command("tar");
    tar.arg("-czf").arg(home.at("pack/side.new.tgz")).args([
        "-C",
        s(&home.at("swap")),
        "new/a.txt",
    ]);
    assert!(run(tar).0);
    let (ok, said) = home.restore("there", "pack");
    assert!(!ok && said.contains("DIFFERS side"), "{said}");
}

#[test]
fn what_cannot_be_packed_fails_the_pack() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    home.project();
    home.git(
        "proj/app",
        &["worktree", "add", "-q", "-b", "far", "../../outside"],
    );
    let (ok, said) = home.pack("pack");
    assert!(!ok && said.contains("OUTSIDE"), "{said}");
    home.git("proj/app", &["worktree", "remove", "../../outside"]);
    home.write("proj/app/new/locked", "x");
    let locked = home.at("proj/app/new/locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let (ok, said) = home.pack("again");
    assert!(!ok && said.contains("FAILED"), "{said}");
}

#[test]
fn the_inventory_prints_no_key_and_no_neighbour() {
    let home = Home::new();
    home.project();
    home.write(
        "proj/.mcp.json",
        r#"{"mcpServers":{"a":{"url":"https://mcp.example.com/mcp?apiKey=SECRETVAL"},
            "b":{"url":"https://u:SECRETVAL@mcp.example.com/k/SECRETVAL/sse"}}}"#,
    );
    let proj = home.at("proj");
    let key: String = s(&proj)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    for (folder, cwd) in [
        (key.clone(), format!("{}", proj.display())),
        (format!("{key}-app"), format!("{}/app", proj.display())),
        (
            format!("{key}-client"),
            format!("{}-client", proj.display()),
        ),
    ] {
        home.write(
            &format!("home/.claude/projects/{folder}/1.jsonl"),
            &format!("{{\"cwd\":\"{cwd}\"}}\n"),
        );
    }
    let (ok, said) = home.script("inventory.sh", &[s(&proj)]);
    assert!(ok, "{said}");
    assert!(!said.contains("SECRETVAL"), "{said}");
    assert!(said.contains(&format!("{key}-app:")), "{said}");
    assert!(!said.contains(&format!("{key}-client")), "{said}");
}

#[test]
fn a_send_never_writes_over_a_file_there() {
    let home = Home::new();
    qoop_testkit::write_program(
        &home.at("bin/ssh"),
        "#!/bin/sh\necho call >> \"$FAR/../calls\"\n[ -e \"$FAR/../refuse\" ] && { echo 'Permission denied' >&2; exit 255; }\n\
         while [ $# -gt 0 ]; do case \"$1\" in -o|-l) shift 2 ;; -*) shift ;; *) break ;; esac; done\n\
         shift\ncd \"$FAR\" && exec sh -c \"$*\"\n",
    );
    home.write("files/new.txt", "new\n");
    home.write("files/rules.md", "from here\n");
    home.write("far/move/files/rules.md", "theirs\n");
    let mut old = home.command("touch");
    old.args(["-t", "200001010000"])
        .arg(home.at("far/move/files/rules.md"));
    assert!(run(old).0);
    let files = home.at("files");
    let send = |args: &[&str]| home.script("send.sh", args);

    let (ok, said) = send(&["0", "there", "move", s(&files)]);
    assert!(!ok && said.contains("rules.md"), "{said}");
    assert_eq!(home.read("far/move/files/rules.md"), "theirs\n");
    assert!(!home.at("far/move/files/new.txt").exists(), "{said}");

    let (ok, said) = send(&["0", "there", "clean", s(&files)]);
    assert!(ok && said.contains("SENT AND CHECKED"), "{said}");
    assert_eq!(home.read("far/clean/files/new.txt"), "new\n");

    for bad in [["100k", "there", "move"], ["0", "there", "my folder"]] {
        let (ok, said) = send(&[bad[0], bad[1], bad[2], s(&files)]);
        assert!(!ok, "{bad:?}: {said}");
    }
    assert!(!home.at("far/my folder").exists());

    home.write("refuse", "");
    home.write("calls", "");
    let (ok, said) = send(&["0", "there", "move", s(&files)]);
    assert!(!ok, "{said}");
    assert_eq!(home.read("calls").lines().count(), 1, "one refused sign-in");
}
