//! Carries a conversation's new name into the agent that owns the conversation.
//!
//! qoop keeps its own title per conversation (`RenameSession`), but a conversation renamed in the
//! sidebar was still called by its old name in the agent's own list (`claude --resume`,
//! `codex resume`). Each agent has a way to be told from outside, and it is the agent's own:
//!
//! - Claude Code: `claude -p "/rename <name>" --resume <transcript>`, the documented
//!   non-interactive `/rename`. It makes no model call and appends the same `custom-title` and
//!   `agent-name` lines the in-session `/rename` does. A live session does not write its old
//!   name back over it (checked over several turns and an exit).
//! - Codex: `thread/name/set` on `codex app-server`, the request the TUI's `/rename` sends. It
//!   sets the thread's `name` and its `session_index.jsonl` line.
//! - Every other agent (opencode, gemini, ...) has no such door: its conversation keeps the
//!   qoop label only, and no file of theirs is written to.
//!
//! No terminal is typed into, so a draft, a permission prompt or a working turn is never
//! touched, and a sleeping tab is named the same way.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The longest either agent's own program may take: a stuck one is stopped, the qoop label stands.
const LIMIT: Duration = Duration::from_secs(20);
/// Claude Code caps a session name at this many characters.
const MOST: usize = 200;

/// Tell `program`'s conversation `session` its new `title`. `cwd`: where the tab is, so the agent
/// finds its own project the way it would from the tab. An agent with no way to be told is
/// `Ok`: there is nothing to do.
pub fn rename(
    program: &str,
    session: &str,
    title: &str,
    cwd: Option<&str>,
    transcript: Option<PathBuf>,
) -> Result<(), String> {
    match program {
        "claude" => {
            let transcript = transcript.ok_or("it has no transcript yet")?;
            let bin = tool("claude").ok_or("claude is not on this PATH")?;
            claude(&bin, &transcript, title, cwd)
        }
        "codex" => {
            let bin = tool("codex").ok_or("codex is not on this PATH")?;
            codex(&bin, session, title)
        }
        _ => Ok(()),
    }
}

/// A program on the PATH, else where installs put it: a daemon started by a service has a PATH
/// without `~/.local/bin` or bun's.
fn tool(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    crate::changes::tool(name).or_else(|| {
        [".local/bin", ".bun/bin", ".claude/local"]
            .iter()
            .map(|d| home.join(d).join(name))
            .find(|p| p.is_file())
    })
}

/// A name on one line, as Claude Code takes one: whitespace runs collapsed, at most [`MOST`].
fn one_line(title: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(MOST).collect()
}

fn claude(bin: &Path, transcript: &Path, title: &str, cwd: Option<&str>) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    cmd.arg("-p")
        .arg(format!("/rename {}", one_line(title)))
        .arg("--resume")
        .arg(transcript)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The tab's own directory when it is there: from `/` Claude makes a project folder for it.
    if let Some(cwd) = cwd.filter(|c| Path::new(c).is_dir()) {
        cmd.current_dir(cwd);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("claude did not start: {e}"))?;
    let until = std::time::Instant::now() + LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("claude ended with {status}")),
            Ok(None) if std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("claude took over {LIMIT:?}; stopped"));
            }
            Err(e) => return Err(format!("claude could not be waited on: {e}")),
        }
    }
}

fn codex(bin: &Path, session: &str, title: &str) -> Result<(), String> {
    let mut child = Command::new(bin)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("codex did not start: {e}"))?;
    let result = ask_codex(&mut child, session, title);
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// The three lines the app server needs, and the answer to the last. Its stdin stays open until
/// the answer: a server that reads end of input first ends without handling the request.
fn ask_codex(child: &mut std::process::Child, session: &str, title: &str) -> Result<(), String> {
    let lines = [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"clientInfo":{"name":"qoop","version":env!("CARGO_PKG_VERSION")}}}),
        serde_json::json!({"jsonrpc":"2.0","method":"initialized"}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"thread/name/set",
            "params":{"threadId":session,"name":one_line(title)}}),
    ];
    let mut stdin = child.stdin.take().ok_or("codex took no input")?;
    let stdout = child.stdout.take().ok_or("codex gave no output")?;
    for line in lines {
        writeln!(stdin, "{line}").map_err(|e| format!("codex did not take the name: {e}"))?;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if v["id"] == 2 {
                let _ = tx.send(v);
                return;
            }
        }
    });
    let answer = rx
        .recv_timeout(LIMIT)
        .map_err(|_| format!("codex gave no answer in {LIMIT:?}"))?;
    drop(stdin);
    match answer.get("error") {
        Some(e) => Err(format!("codex refused the name: {e}")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A program that is a shell script: `body` is its text.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        path
    }

    #[test]
    fn a_name_is_one_line_of_at_most_two_hundred_characters() {
        assert_eq!(one_line("  fix\n  the\tlogin "), "fix the login");
        assert_eq!(one_line(&"a".repeat(300)).chars().count(), MOST);
    }

    /// Claude is run as its own `/rename` over the transcript, in the tab's directory, and a
    /// failing run says so.
    #[test]
    fn claude_is_asked_for_its_own_rename_over_the_transcript() {
        let dir = tempfile::tempdir().expect("dir");
        let seen = dir.path().join("seen");
        let bin = script(
            dir.path(),
            "claude",
            &format!("printf '%s\\n' \"$PWD\" \"$@\" > '{}'", seen.display()),
        );
        let transcript = dir.path().join("t.jsonl");
        let cwd = dir.path().display().to_string();
        claude(&bin, &transcript, "fix\nthe login", Some(&cwd)).expect("renamed");
        let seen = std::fs::read_to_string(&seen).expect("seen");
        let lines: Vec<&str> = seen.lines().collect();
        assert_eq!(
            &lines[1..],
            [
                "-p",
                "/rename fix the login",
                "--resume",
                &transcript.display().to_string()
            ]
        );
        assert!(lines[0].ends_with(dir.path().file_name().unwrap().to_str().unwrap()));
        let broken = script(dir.path(), "broken", "exit 3");
        assert!(claude(&broken, &transcript, "x", None).is_err());
    }

    /// Codex is sent `thread/name/set` after its handshake, held open until it answers, and a
    /// refusal is an error.
    #[test]
    fn codex_is_sent_the_thread_name_and_waited_on() {
        let dir = tempfile::tempdir().expect("dir");
        let seen = dir.path().join("seen");
        let bin = script(
            dir.path(),
            "codex",
            &format!(
                "read a; read b; read c; printf '%s\\n%s\\n%s\\n' \"$a\" \"$b\" \"$c\" > '{}'; \
                 echo '{{\"id\":2,\"result\":{{}}}}'; sleep 5",
                seen.display()
            ),
        );
        let start = std::time::Instant::now();
        codex(&bin, "thread-1", "  my  name ").expect("renamed");
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "did not wait out the server"
        );
        let seen = std::fs::read_to_string(&seen).expect("seen");
        let last: serde_json::Value =
            serde_json::from_str(seen.lines().nth(2).expect("third line")).expect("json");
        assert_eq!(last["method"], "thread/name/set");
        assert_eq!(last["params"]["threadId"], "thread-1");
        assert_eq!(last["params"]["name"], "my name");
        let refusing = script(
            dir.path(),
            "refusing",
            "read a; read b; read c; echo '{\"id\":2,\"error\":{\"message\":\"no\"}}'; sleep 5",
        );
        assert!(codex(&refusing, "t", "x").unwrap_err().contains("refused"));
    }

    /// An agent with no door is left alone, not failed.
    #[test]
    fn an_agent_with_no_way_to_be_told_is_left_alone() {
        assert_eq!(rename("opencode", "ses_x", "name", None, None), Ok(()));
        assert!(rename("claude", "id", "name", None, None).is_err());
    }
}
