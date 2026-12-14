//! `qoop config`: the listing names the default agent view, in the plain form and in `--json`,
//! run as the binary in a home of its own.

use std::process::{Command, Output, Stdio};

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("cl")
            .tempdir_in("/tmp")
            .expect("temp dir");
        Home { dir }
    }

    fn qoop(&self, args: &[&str]) -> Output {
        let mut cmd: Command = qoop_testkit::sandboxed(env!("CARGO_BIN_EXE_qoop"));
        let at = |rel: &str| self.dir.path().join(rel);
        cmd.env("HOME", at("home"))
            .env("XDG_CONFIG_HOME", at("c"))
            .env("XDG_DATA_HOME", at("d"))
            .env("QOOP_RUNTIME_DIR", at("rt"));
        cmd.args(args).stdin(Stdio::null()).output().expect("run")
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn the_listing_names_the_default_agent_view_next_to_the_theme() {
    let home = Home::new();
    let o = home.qoop(&["config"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let plain = out(&o);
    let lines: Vec<&str> = plain.lines().collect();
    let theme = lines
        .iter()
        .position(|l| l.starts_with("theme = "))
        .expect("theme");
    assert_eq!(lines[theme + 1], "agent_view = \"chat\"", "{plain}");

    assert!(
        home.qoop(&["config", "set", "agent_view", "terminal"])
            .status
            .success()
    );
    assert!(out(&home.qoop(&["config"])).contains("agent_view = \"terminal\"\n"));

    let json: serde_json::Value =
        serde_json::from_str(&out(&home.qoop(&["config", "--json"]))).expect("json");
    assert_eq!(json["settings"]["agent_view"], "terminal");
    assert_eq!(
        json["choices"]["agent_view"],
        serde_json::json!(["chat", "terminal"])
    );
}
