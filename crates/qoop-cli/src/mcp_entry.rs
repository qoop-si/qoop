//! The `qoop` MCP server in each agent's configuration: one static entry, `qoop mcp`, through
//! which the agents of a space get the connections the space chose. What the entry serves
//! changes at run time (`McpScope`); the entry itself never does, so it is written once and
//! kept like a hook: by `qoop hooks install`, by the daemon's look for agents that arrived
//! later, and taken out by `qoop hooks uninstall`, whose off-list it shares.
//!
//! Only a binary with the phone part writes it, since `qoop mcp` lives there. Each agent's
//! own way: Claude Code and OpenCode own their files and are asked through their CLIs; Codex's
//! TOML and Gemini's JSON are edited here, with the copy and the atomic write the hooks get.
//! Only an entry qoop wrote is ever taken out: a person's own server named `qoop` is left.

use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The server's name in every agent, and so the prefix of its tools (`mcp__qoop__...`).
const NAME: &str = "qoop";

/// The agents that get the entry.
pub(crate) const AGENTS: [&str; 4] = ["claude", "codex", "gemini", "opencode"];

/// How long an agent's CLI may take to answer. Claude Code starts node, which takes a second
/// or two on a busy machine; one that hangs must not hold the daemon's look for good.
const CLI_PATIENCE: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(30)
};

/// How much of a CLI's stderr is kept for the error it explains; the rest is read and dropped,
/// so a chatty CLI never blocks on a full pipe.
const SAID_AT_MOST: usize = 4096;

/// Where each agent keeps its configuration on this machine, and where its CLI is. Read from
/// the environment once (`here`), or given whole by a test, so no test reads or writes a
/// person's real files.
pub(crate) struct Env {
    pub home: PathBuf,
    /// The search path, and the folders agents install into (`hooks::agent_dirs`).
    pub path: String,
    pub dirs: Vec<PathBuf>,
    /// `$CODEX_HOME`, or `~/.codex`.
    pub codex_home: PathBuf,
    /// `$CLAUDE_CONFIG_DIR`, when set: Claude Code keeps its `.claude.json` there instead.
    pub claude_dir: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`, or `~/.config`: OpenCode's global configuration is under it.
    pub xdg_config: PathBuf,
    /// The program the entry runs, by its absolute path: an agent started from the Dock or a
    /// launcher has a `PATH` without `~/.local/bin`, where a bare `qoop` is not found.
    pub qoop: String,
}

impl Env {
    /// From this process's environment. The daemon's is its own, set when it started (by
    /// launchd, systemd or the first `qoop`), not the person's current shell: a `CODEX_HOME`
    /// exported in a shell afterwards is not seen by its look, only by a command run there.
    /// `exe` is this binary as the daemon read it when it started; `None` reads it now.
    pub fn here(home: &Path, path: &str, dirs: &[PathBuf], exe: Option<&Path>) -> Self {
        let var = |name| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: home.to_path_buf(),
            path: path.to_string(),
            dirs: dirs.to_vec(),
            codex_home: var("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            claude_dir: var("CLAUDE_CONFIG_DIR"),
            xdg_config: var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            qoop: installed(home, exe),
        }
    }

    fn codex_config(&self) -> PathBuf {
        self.codex_home.join("config.toml")
    }

    fn gemini_settings(&self) -> PathBuf {
        self.home.join(".gemini/settings.json")
    }

    fn claude_json(&self) -> PathBuf {
        self.claude_dir
            .as_deref()
            .unwrap_or(&self.home)
            .join(".claude.json")
    }

    /// OpenCode's global configuration files, in the order it reads them.
    fn opencode_files(&self) -> Vec<PathBuf> {
        let dir = self.xdg_config.join("opencode");
        ["opencode.jsonc", "opencode.json", "config.json"]
            .iter()
            .map(|name| dir.join(name))
            .collect()
    }

    /// Every folder a program is looked for in: the search path, then the install folders.
    fn folders(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.path
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .chain(self.dirs.iter().cloned())
    }

    /// The `PATH` a CLI runs with: the folders above, then the system's own, which a
    /// launchd or systemd daemon may start without.
    fn search_path(&self) -> std::io::Result<std::ffi::OsString> {
        std::env::join_paths(
            self.folders()
                .chain(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from)),
        )
        .map_err(std::io::Error::other)
    }

    /// The agent's CLI, wherever it is installed.
    fn program(&self, agent: &str) -> Option<PathBuf> {
        self.folders()
            .map(|dir| dir.join(agent))
            .find(|file| crate::hooks::runnable(file))
    }

    /// Run the agent's CLI with these arguments as a change that has to succeed: in the home,
    /// with the install folders on its `PATH` (Claude Code installed by npm runs on a `node`
    /// beside it, which a daemon's bare `PATH` misses), nothing on stdin, so a prompt it asks
    /// ends instead of waiting, and its own process group, so whatever it started goes with it
    /// when it runs past [`CLI_PATIENCE`].
    fn change(&self, agent: &str, args: &[&str]) -> std::io::Result<()> {
        let program = self.program(agent).ok_or_else(|| {
            std::io::Error::other(format!("{agent} is not on this machine's PATH"))
        })?;
        let shown = format!("`{agent} {}`", args.join(" "));
        let mut child = Command::new(&program)
            .args(args)
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("PATH", self.search_path()?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        // Read on its own thread, which a child that left something holding the pipe open
        // keeps, never this one: what came before the child ended is what is said.
        let said = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (ended, read_all) = std::sync::mpsc::channel::<()>();
        if let Some(mut stderr) = child.stderr.take() {
            let said = said.clone();
            std::thread::spawn(move || {
                let _ended = ended;
                let mut chunk = [0u8; 1024];
                while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                    let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
                    let room = SAID_AT_MOST.saturating_sub(said.len());
                    said.extend_from_slice(&chunk[..n.min(room)]);
                }
            });
        }
        let deadline = Instant::now() + CLI_PATIENCE;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                // SAFETY: killpg on the group this child leads; it was spawned with
                // `process_group(0)`, so the group id is its pid.
                unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
                let _ = child.wait();
                return Err(std::io::Error::other(format!(
                    "{shown} did not answer within {}s",
                    CLI_PATIENCE.as_secs()
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if status.success() {
            return Ok(());
        }
        // The last of it, unless something the child started still holds the pipe.
        let _ = read_all.recv_timeout(Duration::from_millis(200));
        let said = said.lock().unwrap_or_else(|e| e.into_inner());
        let said = String::from_utf8_lossy(&said);
        Err(std::io::Error::other(format!(
            "{shown} failed: {}",
            said.trim().lines().last().unwrap_or("no reason given")
        )))
    }
}

/// The `qoop` an entry runs: `~/.local/bin/qoop` when this binary is that one, as an install
/// and an update put it there, else this binary's own path. When that path is gone (an update
/// replaced the file, which Linux then names `<path> (deleted)`), `~/.local/bin/qoop` if it is
/// there, and a bare `qoop` when nothing is.
fn installed(home: &Path, exe: Option<&Path>) -> String {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let usual = home.join(".local/bin/qoop");
    let exe = exe
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_exe().ok())
        .and_then(|exe| real(&without_deleted(&exe)));
    let chosen = match exe {
        Some(exe) if real(&usual).as_ref() == Some(&exe) => usual,
        Some(exe) => exe,
        None if real(&usual).is_some() => usual,
        None => return NAME.to_string(),
    };
    chosen.display().to_string()
}

/// A path from `current_exe` without the ` (deleted)` Linux puts after a file that was
/// replaced while it ran.
fn without_deleted(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(|p| p.strip_suffix(" (deleted)"))
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// Whether an entry is one qoop wrote: a program named `qoop` (bare, or by any path, since the
/// binary may have moved since) run as `qoop mcp`. Claude, Codex and Gemini write the program
/// and its arguments apart; OpenCode writes them as one list.
fn ours(entry: &serde_json::Value) -> bool {
    fn strings(value: Option<&serde_json::Value>) -> Option<Vec<&str>> {
        value?.as_array()?.iter().map(|v| v.as_str()).collect()
    }
    let (program, args) = match entry.get("command") {
        Some(serde_json::Value::String(program)) => (
            program.as_str(),
            strings(entry.get("args")).unwrap_or_default(),
        ),
        Some(list @ serde_json::Value::Array(_)) => match strings(Some(list)).as_deref() {
            Some([program, args @ ..]) => (*program, args.to_vec()),
            _ => return false,
        },
        _ => return false,
    };
    Path::new(program).file_name() == Some(std::ffi::OsStr::new(NAME)) && args == ["mcp"]
}

/// Whether a server of the person's own holds the name `qoop` in the agent's configuration,
/// so qoop's is not added.
pub(crate) fn taken(agent: &str, env: &Env) -> bool {
    matches!(found(agent, env), Ok(Found::Theirs))
}

/// What the agent's configuration holds under the name `qoop`.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    Absent,
    Ours,
    /// A server of the person's own that happens to be called `qoop`: never replaced, never
    /// removed.
    Theirs,
}

/// The agent's `qoop` entry, and the file it is in.
fn entry(agent: &str, env: &Env) -> std::io::Result<Option<(PathBuf, serde_json::Value)>> {
    let at = |file: PathBuf, value: Option<serde_json::Value>| value.map(|v| (file, v));
    match agent {
        // Read from Claude's file, never asked of its CLI (`claude mcp get`): the daemon looks
        // every few seconds and must not start node each time, and an uninstall in a test home
        // must not start a real `claude` it finds on PATH. Only changes go through the CLI.
        // Strict JSON: the file is Claude's, and can run to megabytes.
        "claude" => {
            let file = env.claude_json();
            let value = json_at(&file, &["mcpServers", NAME], false)?;
            Ok(at(file, value))
        }
        "codex" => {
            let file = env.codex_config();
            let table: toml::Table = codex_text(&file)?.parse().map_err(|e| {
                std::io::Error::other(format!("{} is not valid TOML: {e}", file.display()))
            })?;
            let value = table
                .get("mcp_servers")
                .and_then(|servers| servers.get(NAME))
                .map(|entry| serde_json::to_value(entry).unwrap_or_default());
            Ok(at(file, value))
        }
        "gemini" => {
            let file = env.gemini_settings();
            let value = crate::hooks::read(&file)?
                .pointer(&format!("/mcpServers/{NAME}"))
                .cloned();
            Ok(at(file, value))
        }
        "opencode" => {
            for file in env.opencode_files() {
                if let Some(value) = json_at(&file, &["mcp", "servers", NAME], true)? {
                    return Ok(Some((file, value)));
                }
            }
            Ok(None)
        }
        other => Err(std::io::Error::other(format!("no qoop tools for {other}"))),
    }
}

fn found(agent: &str, env: &Env) -> std::io::Result<Found> {
    Ok(match entry(agent, env)? {
        None => Found::Absent,
        Some((_, value)) if ours(&value) => Found::Ours,
        Some(_) => Found::Theirs,
    })
}

/// Put the entry in the agent's configuration, unless a `qoop` one is there, qoop's or the
/// person's. True when it was added and is there to read afterwards.
pub(crate) fn add(agent: &str, env: &Env) -> std::io::Result<bool> {
    if found(agent, env)? != Found::Absent {
        return Ok(false);
    }
    let qoop = env.qoop.as_str();
    match agent {
        "claude" => env.change(
            "claude",
            &["mcp", "add", "--scope", "user", NAME, "--", qoop, "mcp"],
        )?,
        "opencode" => env.change(
            "opencode",
            &["mcp", "add", NAME, "--global", "--", qoop, "mcp"],
        )?,
        "codex" => {
            let file = env.codex_config();
            let entry = [
                ("command", qoop.into()),
                ("args", toml::Value::Array(vec!["mcp".into()])),
            ];
            let text = qoop_runtime::config::set_table(
                &codex_text(&file)?,
                &["mcp_servers", NAME],
                &entry,
            )
            .map_err(|e| std::io::Error::other(format!("{}: {e}", file.display())))?;
            crate::hooks::write_text(&file, &text)?;
        }
        "gemini" => {
            let file = env.gemini_settings();
            let mut root = crate::hooks::read(&file)?;
            let servers = root
                .as_object_mut()
                .ok_or_else(|| std::io::Error::other("it is not a JSON object"))?
                .entry("mcpServers")
                .or_insert_with(|| serde_json::json!({}));
            servers
                .as_object_mut()
                .ok_or_else(|| std::io::Error::other("mcpServers in it is not an object"))?
                .insert(
                    NAME.into(),
                    serde_json::json!({ "command": qoop, "args": ["mcp"] }),
                );
            crate::hooks::write(&file, &root)?;
        }
        other => return Err(std::io::Error::other(format!("no qoop tools for {other}"))),
    }
    // A CLI that says yes and writes elsewhere (another configuration directory, a version
    // that keeps it somewhere new) is a failure, which the daemon's look then waits on.
    match found(agent, env)? {
        Found::Ours => Ok(true),
        _ => Err(std::io::Error::other(
            "added, but not visible in its configuration afterwards",
        )),
    }
}

/// What taking the entry out did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    Done,
    NotThere,
    /// A `qoop` server that qoop did not write, in this file: left as it is.
    NotOurs(PathBuf),
    /// The agent's own file, which qoop does not edit and whose CLI cannot remove it: the line
    /// a person deletes by hand.
    ByHand(String),
}

/// Take qoop's entry out of the agent's configuration, and nothing else.
pub(crate) fn remove(agent: &str, env: &Env) -> std::io::Result<Removal> {
    let Some((file, value)) = entry(agent, env)? else {
        return Ok(Removal::NotThere);
    };
    if !ours(&value) {
        return Ok(Removal::NotOurs(file));
    }
    match agent {
        "claude" => env.change("claude", &["mcp", "remove", "--scope", "user", NAME])?,
        // OpenCode has no `mcp remove`, and its file is JSONC a person writes comments in:
        // said, never edited.
        "opencode" => {
            return Ok(Removal::ByHand(format!(
                "delete `mcp.servers.{NAME}` from {}",
                file.display()
            )));
        }
        "codex" => {
            let text =
                qoop_runtime::config::remove_table(&codex_text(&file)?, &["mcp_servers", NAME])
                    .map_err(|e| std::io::Error::other(format!("{}: {e}", file.display())))?;
            crate::hooks::write_text(&file, &text)?;
        }
        "gemini" => {
            let mut root = crate::hooks::read(&file)?;
            if let Some(object) = root.as_object_mut() {
                let empty = match object.get_mut("mcpServers").and_then(|s| s.as_object_mut()) {
                    Some(servers) => {
                        servers.remove(NAME);
                        servers.is_empty()
                    }
                    None => false,
                };
                if empty {
                    object.remove("mcpServers");
                }
            }
            // Back to the person's own bytes when nothing else changed since the install.
            crate::hooks::write(&file, &root)?;
        }
        other => return Err(std::io::Error::other(format!("no qoop tools for {other}"))),
    }
    Ok(Removal::Done)
}

/// Where the entry stands for one agent, as `qoop doctor` says it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum State {
    Present,
    Missing,
    /// A server of the person's own holds the name, so qoop's cannot be added.
    Taken,
    /// Its hooks were removed on purpose, and the entry with them.
    Off,
    /// The agent is not on this machine.
    NotHere,
    Unreadable(String),
}

/// Where the entry stands for every agent.
pub(crate) fn states(config: &Path, env: &Env) -> Vec<(&'static str, State)> {
    AGENTS
        .iter()
        .map(|&agent| {
            let state = if crate::hooks::is_off(config, "hooks", agent) {
                State::Off
            } else if !crate::hooks::present_with(agent, &env.home, &env.path, &env.dirs) {
                State::NotHere
            } else {
                match found(agent, env) {
                    Ok(Found::Ours) => State::Present,
                    Ok(Found::Absent) => State::Missing,
                    Ok(Found::Theirs) => State::Taken,
                    Err(e) => State::Unreadable(e.to_string()),
                }
            };
            (agent, state)
        })
        .collect()
}

/// How long the daemon's look leaves an agent whose entry could not be added: for Claude and
/// OpenCode each try starts their CLI, which must not happen every few seconds.
pub(crate) const RETRY: Duration = Duration::from_secs(60 * 60);

/// When each agent's add last failed, kept by the daemon for its life.
pub(crate) type Failed = std::collections::HashMap<&'static str, Instant>;

/// Add the entry for every agent on this machine that lacks it, for the daemon's look. Each
/// agent it tried, with whether it added. One whose hooks were removed on purpose is left, and
/// one whose add failed within the last [`RETRY`].
pub(crate) fn keep(
    config: &Path,
    env: &Env,
    failed: &mut Failed,
) -> Vec<(&'static str, std::io::Result<bool>)> {
    let mut done = Vec::new();
    for &agent in &AGENTS {
        // Before anything is read: an agent left off must not start its CLI every look.
        if !crate::hooks::present_with(agent, &env.home, &env.path, &env.dirs)
            || crate::hooks::is_off(config, "hooks", agent)
            || failed.get(agent).is_some_and(|at| at.elapsed() < RETRY)
        {
            continue;
        }
        match add(agent, env) {
            Ok(false) => {
                failed.remove(agent);
            }
            Ok(true) => {
                failed.remove(agent);
                done.push((agent, Ok(true)));
            }
            Err(e) => {
                failed.insert(agent, Instant::now());
                done.push((agent, Err(e)));
            }
        }
    }
    done
}

/// A JSON file's value at `keys`, read only: a missing file holds nothing. `jsonc` for a file
/// with comments and trailing commas (OpenCode's).
fn json_at(file: &Path, keys: &[&str], jsonc: bool) -> std::io::Result<Option<serde_json::Value>> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let parsed = if jsonc {
        serde_json::from_str::<serde_json::Value>(&without_comments(&text))
    } else {
        serde_json::from_str(&text)
    };
    let mut value = parsed
        .map_err(|e| std::io::Error::other(format!("{} is not valid JSON: {e}", file.display())))?;
    for key in keys {
        let Some(next) = value.get_mut(key).map(serde_json::Value::take) else {
            return Ok(None);
        };
        value = next;
    }
    Ok(Some(value))
}

/// Codex's configuration, or an empty one when there is none yet.
fn codex_text(file: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        read => read,
    }
}

/// JSONC read as JSON: `//` and `/* */` comments and trailing commas out, strings untouched.
/// Only to read, never to write back: what it drops is the person's. One pass over the bytes;
/// every delimiter is ASCII, so each cut falls between characters.
fn without_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut in_string = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_string {
            out.push(c);
            if c == b'\\' {
                out.extend(b.get(i + 1));
                i += 1;
            } else if c == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match (c, b.get(i + 1)) {
            (b'"', _) => {
                in_string = true;
                out.push(c);
                i += 1;
            }
            // To the end of the line, whose newline is kept.
            (b'/', Some(b'/')) => i = text[i..].find('\n').map_or(b.len(), |n| i + n),
            (b'/', Some(b'*')) => {
                i = text[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
                out.push(b' ');
            }
            // A comma whose next token closes a list or an object is a trailing one.
            (b',', _) => {
                if !matches!(next_token(&text[i + 1..]), Some('}' | ']')) {
                    out.push(c);
                }
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// The first character of `text` that is neither space nor inside a comment. Reads only as
/// far as that character, so a file's commas cost no more than the file.
fn next_token(mut text: &str) -> Option<char> {
    loop {
        text = text.trim_start();
        if let Some(rest) = text.strip_prefix("//") {
            text = rest.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(rest) = text.strip_prefix("/*") {
            text = rest.split_once("*/").map_or("", |(_, r)| r);
        } else {
            return text.chars().next();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the agent's configuration has qoop's entry.
    fn present(agent: &str, env: &Env) -> std::io::Result<bool> {
        Ok(found(agent, env)? == Found::Ours)
    }

    /// A home of its own, with every agent's files under it and their CLIs in `bin`.
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Self {
            let home = Self {
                dir: tempfile::tempdir().expect("home"),
            };
            std::fs::create_dir_all(home.bin()).expect("bin");
            home
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn bin(&self) -> PathBuf {
            self.path().join("bin")
        }

        fn config(&self) -> PathBuf {
            self.path().join(".config/qoop")
        }

        fn env(&self) -> Env {
            Env {
                home: self.path().to_path_buf(),
                path: String::new(),
                dirs: vec![self.bin()],
                codex_home: self.path().join(".codex"),
                claude_dir: None,
                xdg_config: self.path().join(".config"),
                qoop: "qoop".into(),
            }
        }

        /// A program in `bin` with this shell body.
        fn program(&self, name: &str, body: &str) {
            qoop_testkit::write_program(&self.bin().join(name), format!("#!/bin/sh\n{body}"));
        }

        /// What the fake CLIs were asked, one call a line.
        fn calls(&self) -> String {
            std::fs::read_to_string(self.path().join("calls")).unwrap_or_default()
        }
    }

    /// Claude Code's CLI as far as qoop uses it: `mcp get|add|remove` against its own file.
    const FAKE_CLAUDE: &str = r#"echo "claude $*" >> "$HOME/calls"
case "$1 $2" in
  "mcp get") grep -q '"qoop"' "$HOME/.claude.json" 2>/dev/null ;;
  "mcp add") printf '{"mcpServers":{"qoop":{"command":"qoop","args":["mcp"]}}}' > "$HOME/.claude.json" ;;
  "mcp remove") printf '{"mcpServers":{}}' > "$HOME/.claude.json" ;;
esac
"#;

    /// OpenCode's: `mcp add` writes into the person's JSONC, comments and trailing commas
    /// kept, the entry in the shape OpenCode 2.3 writes it (read off the real CLI in a
    /// throwaway home): `mcp.servers`, `type: local`, program and arguments as one list.
    const FAKE_OPENCODE: &str = r#"echo "opencode $*" >> "$HOME/calls"
mkdir -p "$HOME/.config/opencode"
cat > "$HOME/.config/opencode/opencode.jsonc" <<'EOF'
// the person's global settings
{
  "theme": "x", /* kept */
  "mcp": {
    "servers": {
      "qoop": {
        "type": "local",
        "command": [
          "qoop",
          "mcp"
        ]
      }
    }
  },
}
EOF
"#;

    #[test]
    fn claude_is_added_and_removed_through_its_cli() {
        let home = Home::new();
        home.program("claude", FAKE_CLAUDE);
        let env = home.env();
        assert!(!present("claude", &env).expect("read"));
        assert!(add("claude", &env).expect("added"));
        assert!(
            home.calls()
                .contains("claude mcp add --scope user qoop -- qoop mcp"),
            "{}",
            home.calls()
        );
        assert!(!add("claude", &env).expect("there"), "added once");
        assert_eq!(remove("claude", &env).expect("removed"), Removal::Done);
        assert!(
            home.calls().contains("claude mcp remove --scope user qoop"),
            "{}",
            home.calls()
        );
        assert_eq!(remove("claude", &env).expect("gone"), Removal::NotThere);
    }

    /// The file says it, so the CLI is never started: the daemon looks every few seconds.
    #[test]
    fn claude_shown_by_its_file_starts_no_cli() {
        let home = Home::new();
        home.program("claude", FAKE_CLAUDE);
        std::fs::write(
            home.path().join(".claude.json"),
            r#"{"mcpServers":{"qoop":{"command":"/somewhere/qoop","args":["mcp"]}}}"#,
        )
        .expect("claude.json");
        assert!(present("claude", &home.env()).expect("read"));
        assert_eq!(home.calls(), "", "no CLI started");
    }

    #[test]
    fn opencode_is_added_by_its_cli_read_as_jsonc_and_never_edited() {
        let home = Home::new();
        home.program("opencode", FAKE_OPENCODE);
        let env = home.env();
        assert!(add("opencode", &env).expect("added"));
        assert!(
            home.calls()
                .contains("opencode mcp add qoop --global -- qoop mcp"),
            "{}",
            home.calls()
        );
        assert!(present("opencode", &env).expect("read as JSONC"));
        let file = home.path().join(".config/opencode/opencode.jsonc");
        let before = std::fs::read(&file).expect("file");
        let Removal::ByHand(line) = remove("opencode", &env).expect("said") else {
            panic!("expected a line to delete");
        };
        assert!(line.contains("mcp.servers.qoop"), "{line}");
        assert!(line.contains(&file.display().to_string()), "{line}");
        assert_eq!(
            std::fs::read(&file).expect("file"),
            before,
            "left untouched"
        );
    }

    #[test]
    fn codex_keeps_the_persons_toml_and_gets_it_back() {
        let home = Home::new();
        let env = home.env();
        let file = home.path().join(".codex/config.toml");
        let mine = "# my codex\nmodel = \"o3\"\n\n[mcp_servers.github]\ncommand = \"gh-mcp\" # mine\nargs = [\"--x\"]\n";
        std::fs::create_dir_all(file.parent().expect("dir")).expect("dir");
        std::fs::write(&file, mine).expect("config");
        assert!(add("codex", &env).expect("added"));
        let text = std::fs::read_to_string(&file).expect("read");
        assert!(
            text.starts_with(mine),
            "the person's part kept as written:\n{text}"
        );
        let doc: toml::Table = text.parse().expect("toml");
        assert_eq!(doc["mcp_servers"]["qoop"]["command"].as_str(), Some("qoop"));
        assert_eq!(
            doc["mcp_servers"]["qoop"]["args"][0].as_str(),
            Some("mcp"),
            "{text}"
        );
        assert!(!add("codex", &env).expect("there"), "added once");
        assert_eq!(remove("codex", &env).expect("removed"), Removal::Done);
        assert_eq!(std::fs::read_to_string(&file).expect("read"), mine);
        let kept = std::fs::read_dir(file.parent().expect("dir"))
            .expect("dir")
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("qoop-backup-"));
        assert!(kept, "a copy is kept before every write");
    }

    #[test]
    fn codex_fresh_gets_one_table_and_loses_it_whole() {
        let home = Home::new();
        let env = home.env();
        assert!(add("codex", &env).expect("added"));
        let file = home.path().join(".codex/config.toml");
        let text = std::fs::read_to_string(&file).expect("read");
        assert_eq!(
            text,
            "[mcp_servers.qoop]\ncommand = \"qoop\"\nargs = [\"mcp\"]\n"
        );
        assert_eq!(remove("codex", &env).expect("removed"), Removal::Done);
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "");
    }

    #[test]
    fn gemini_keeps_the_persons_settings_and_gets_them_back() {
        let home = Home::new();
        let env = home.env();
        let file = home.path().join(".gemini/settings.json");
        let mine =
            "{\n    \"theme\": \"x\",\n    \"mcpServers\": {\"mine\": {\"command\": \"m\"}}\n}\n";
        std::fs::create_dir_all(file.parent().expect("dir")).expect("dir");
        std::fs::write(&file, mine).expect("settings");
        assert!(add("gemini", &env).expect("added"));
        let value = crate::hooks::read(&file).expect("json");
        assert_eq!(value["mcpServers"]["qoop"]["command"], "qoop");
        assert_eq!(value["mcpServers"]["mine"]["command"], "m", "kept");
        assert_eq!(remove("gemini", &env).expect("removed"), Removal::Done);
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            mine,
            "byte for byte"
        );
    }

    #[test]
    fn gemini_fresh_loses_the_whole_block() {
        let home = Home::new();
        let env = home.env();
        assert!(add("gemini", &env).expect("added"));
        assert_eq!(remove("gemini", &env).expect("removed"), Removal::Done);
        let value = crate::hooks::read(&home.path().join(".gemini/settings.json")).expect("json");
        assert_eq!(value, serde_json::json!({}));
    }

    /// The look adds what is missing for the agents here, leaves one removed on purpose, and
    /// a second look starts nothing.
    #[test]
    fn a_look_adds_what_is_missing_and_respects_the_off_list() {
        let home = Home::new();
        home.program("claude", FAKE_CLAUDE);
        home.program("gemini", "exit 0\n");
        home.program("codex", "exit 0\n");
        crate::hooks::set_off(&home.config(), "hooks", &["codex"], true).expect("off");
        let env = home.env();
        let mut failed = Failed::new();
        let first = keep(&home.config(), &env, &mut failed);
        let added: Vec<_> = first
            .iter()
            .filter(|(_, done)| matches!(done, Ok(true)))
            .map(|(agent, _)| *agent)
            .collect();
        assert_eq!(added, ["claude", "gemini"], "{first:?}");
        assert!(!home.path().join(".codex/config.toml").exists(), "off");
        let calls = home.calls();
        assert!(
            keep(&home.config(), &env, &mut failed).is_empty(),
            "nothing left to do"
        );
        assert_eq!(home.calls(), calls, "a second look starts no CLI");
        let states = states(&home.config(), &env);
        assert_eq!(
            states,
            [
                ("claude", State::Present),
                ("codex", State::Off),
                ("gemini", State::Present),
                ("opencode", State::NotHere),
            ]
        );
    }

    #[test]
    fn an_agent_without_its_cli_is_an_error_not_a_hang() {
        let home = Home::new();
        std::fs::create_dir_all(home.path().join(".claude")).expect("a claude folder");
        let done = keep(&home.config(), &home.env(), &mut Failed::new());
        assert!(matches!(done.as_slice(), [("claude", Err(_))]), "{done:?}");
    }

    /// An add that failed is not tried again on the next look, which would start the CLI
    /// every few seconds, but is once [`RETRY`] has passed.
    #[test]
    fn a_failed_add_waits_before_it_is_tried_again() {
        let home = Home::new();
        home.program("claude", "echo \"claude $*\" >> \"$HOME/calls\"\nexit 1\n");
        let env = home.env();
        let mut failed = Failed::new();
        let first = keep(&home.config(), &env, &mut failed);
        assert!(
            matches!(first.as_slice(), [("claude", Err(_))]),
            "{first:?}"
        );
        assert_eq!(home.calls().lines().count(), 1);
        assert!(keep(&home.config(), &env, &mut failed).is_empty());
        assert_eq!(home.calls().lines().count(), 1, "no CLI within the hour");
        let long_ago = Instant::now()
            .checked_sub(RETRY + Duration::from_secs(1))
            .expect("an hour ago");
        failed.insert("claude", long_ago);
        let again = keep(&home.config(), &env, &mut failed);
        assert!(
            matches!(again.as_slice(), [("claude", Err(_))]),
            "{again:?}"
        );
        assert_eq!(
            home.calls().lines().count(),
            2,
            "tried again after the hour"
        );
    }

    /// A person's own server called `qoop` is neither replaced nor removed, in a file qoop
    /// edits (Codex) or one it reads before asking the CLI (Claude).
    #[test]
    fn a_persons_own_qoop_server_is_left() {
        let home = Home::new();
        home.program("claude", FAKE_CLAUDE);
        home.program("codex", "exit 0\n");
        let env = home.env();
        let claude = home.path().join(".claude.json");
        let theirs = r#"{"mcpServers":{"qoop":{"command":"npx","args":["qoop-server"]}}}"#;
        std::fs::write(&claude, theirs).expect("claude.json");
        let codex = home.path().join(".codex/config.toml");
        std::fs::create_dir_all(codex.parent().expect("dir")).expect("dir");
        let mine = "[mcp_servers.qoop]\ncommand = \"/opt/qoop\"\nargs = [\"serve\"]\n";
        std::fs::write(&codex, mine).expect("config.toml");
        for agent in ["claude", "codex"] {
            assert!(!add(agent, &env).expect("left"), "{agent}");
            assert!(
                matches!(remove(agent, &env), Ok(Removal::NotOurs(_))),
                "{agent}"
            );
        }
        assert_eq!(std::fs::read_to_string(&claude).expect("read"), theirs);
        assert_eq!(std::fs::read_to_string(&codex).expect("read"), mine);
        assert_eq!(home.calls(), "", "the CLI was never asked");
        let states = states(&home.config(), &env);
        assert_eq!(states[0], ("claude", State::Taken));
        assert_eq!(states[1], ("codex", State::Taken));
    }

    #[test]
    fn ours_is_qoop_mcp_by_any_path() {
        let entry = |v: serde_json::Value| ours(&v);
        assert!(entry(
            serde_json::json!({"command": "qoop", "args": ["mcp"]})
        ));
        assert!(entry(
            serde_json::json!({"type": "stdio", "command": "/Users/x/.local/bin/qoop", "args": ["mcp"]})
        ));
        assert!(entry(
            serde_json::json!({"type": "local", "command": ["/a/qoop", "mcp"]})
        ));
        assert!(!entry(
            serde_json::json!({"command": "qoop", "args": ["serve"]})
        ));
        assert!(!entry(
            serde_json::json!({"command": "/a/qoop-server", "args": ["mcp"]})
        ));
        assert!(!entry(
            serde_json::json!({"url": "https://example.com/mcp"})
        ));
    }

    /// A CLI that exits 0 and writes nothing has not added it, and the look waits on it.
    #[test]
    fn an_add_that_cannot_be_seen_afterwards_failed() {
        let home = Home::new();
        home.program("claude", "exit 0\n");
        let mut failed = Failed::new();
        let done = keep(&home.config(), &home.env(), &mut failed);
        let [("claude", Err(e))] = done.as_slice() else {
            panic!("{done:?}");
        };
        assert!(e.to_string().contains("not visible"), "{e}");
        assert!(failed.contains_key("claude"), "waited on");
    }

    /// Something the CLI left running with its stderr does not hold the add: the CLI's own
    /// exit is what counts, and what it said before is the reason.
    #[test]
    fn a_cli_that_leaves_a_child_behind_is_not_waited_for() {
        let home = Home::new();
        let env = home.env();
        let started = Instant::now();
        // Each CLI leads its own group, which its `sleep` is in: written down to end it after.
        let group = "echo $$ >> \"$HOME/groups\"\nsleep 30 &\n";
        home.program("claude", &format!("{group}{FAKE_CLAUDE}"));
        let added = add("claude", &env);
        home.program("opencode", &format!("{group}echo boom >&2\nexit 1\n"));
        let failed = add("opencode", &env);
        let took = started.elapsed();
        let groups = std::fs::read_to_string(home.path().join("groups")).expect("groups");
        for group in groups.lines().filter_map(|g| g.trim().parse::<i32>().ok()) {
            // SAFETY: killpg on a group a fake CLI of this test led; it has exited.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
        assert!(added.expect("added"));
        let e = failed.expect_err("failed");
        assert!(e.to_string().ends_with("failed: boom"), "{e}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    /// The path written is never one an update left behind: Linux's `(deleted)` is taken off,
    /// and a path that is gone gives way to `~/.local/bin/qoop`.
    #[test]
    fn the_entry_runs_a_qoop_that_is_there() {
        let home = Home::new();
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let usual = bin.join("qoop");
        qoop_testkit::write_program(&usual, "#!/bin/sh\n");
        let usual_real = std::fs::canonicalize(&usual).expect("real");
        let shown = |p: &Path| p.display().to_string();
        let replaced = PathBuf::from(format!("{} (deleted)", usual.display()));
        assert_eq!(installed(home.path(), Some(&replaced)), shown(&usual));
        let gone = home.path().join("old/qoop (deleted)");
        assert_eq!(installed(home.path(), Some(&gone)), shown(&usual));
        let elsewhere = home.bin().join("qoop");
        qoop_testkit::write_program(&elsewhere, "#!/bin/sh\n");
        let elsewhere_real = std::fs::canonicalize(&elsewhere).expect("real");
        assert_eq!(
            installed(home.path(), Some(&elsewhere)),
            shown(&elsewhere_real)
        );
        assert_ne!(shown(&elsewhere_real), shown(&usual_real));
        std::fs::remove_file(&usual).expect("remove");
        assert_eq!(installed(home.path(), Some(&gone)), "qoop");
        assert_eq!(without_deleted(Path::new("/a/qoop")), Path::new("/a/qoop"));
    }

    /// A CLI that hangs is killed at the deadline with everything it started.
    #[test]
    fn a_hanging_cli_is_killed_with_its_children() {
        let home = Home::new();
        home.program(
            "claude",
            "sleep 60 &\necho $! > \"$HOME/child\"\nsleep 60\n",
        );
        let started = Instant::now();
        let e = add("claude", &home.env()).expect_err("timed out");
        assert!(e.to_string().contains("did not answer"), "{e}");
        assert!(started.elapsed() < CLI_PATIENCE + Duration::from_secs(3));
        let child = std::fs::read_to_string(home.path().join("child")).expect("child pid");
        let gone = (0..40).any(|_| {
            let alive = Command::new("kill")
                .args(["-0", child.trim()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if alive {
                std::thread::sleep(Duration::from_millis(50));
            }
            !alive
        });
        assert!(gone, "the CLI's child {} outlived it", child.trim());
    }

    /// Claude's file can run to megabytes and the daemon reads it every few seconds: one
    /// pass, for it and for a JSONC file of the same size.
    #[test]
    fn a_large_file_is_read_in_one_pass() {
        let home = Home::new();
        let projects: Vec<String> = (0..40_000)
            .map(|n| format!(r#""/p/{n}": {{"history": [1, 2, 3], "note": "a, b // c"}}"#))
            .collect();
        let big = format!(
            r#"{{"projects": {{{}}}, "mcpServers": {{"qoop": {{"command": "qoop", "args": ["mcp"]}}}}}}"#,
            projects.join(",\n")
        );
        assert!(big.len() > 2_000_000, "{}", big.len());
        std::fs::write(home.path().join(".claude.json"), &big).expect("claude.json");
        let started = Instant::now();
        assert!(present("claude", &home.env()).expect("read"));
        let jsonc = big.replace(",\n", ", // a comment\n");
        let value: serde_json::Value =
            serde_json::from_str(&without_comments(&jsonc)).expect("jsonc");
        assert_eq!(value["mcpServers"]["qoop"]["command"], "qoop");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn jsonc_reads_as_json() {
        let text = r#"// head
{
  "a": "x // not a comment", /* gone */
  "b": [1, 2,],
  "c": { "d": "/* kept */", },
}
"#;
        let value: serde_json::Value = serde_json::from_str(&without_comments(text)).expect("json");
        assert_eq!(
            value,
            serde_json::json!({
                "a": "x // not a comment",
                "b": [1, 2],
                "c": { "d": "/* kept */" },
            })
        );
        assert_eq!(
            without_comments(r#"{"e": "a \" quote, }",}"#),
            r#"{"e": "a \" quote, }"}"#
        );
    }
}
