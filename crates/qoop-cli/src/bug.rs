//! `qoop bug`: a bug report drafted by the person's own agent.
//!
//! The command's name is a working pick that the owner decides. [`NAME`] is the dispatch arm in
//! `lib.rs`, and every message and the playbook take it from there; the help block in `lib.rs`,
//! `docs/cli-surface.md` and the tests spell it out and name any miss when it is renamed.
//!
//! `qoop bug [words]` opens one new tab running an agent the person already has (the one in the
//! tab it runs from, else Claude Code, else Codex) and gives it the bundled playbook, with the
//! person's words, as its first message. The agent gathers the facts in the open and writes a
//! draft to a file; filing it is the person's own step. This module talks to the local daemon
//! only: it runs no `gh`, opens no browser and makes no network call.
//!
//! `qoop bug --logs` is what the playbook reads the daemon log with: its last lines, home paths,
//! the login name, emails and tokens taken out here, so the log, the largest thing the draft
//! quotes, does not depend on an agent noticing them. The rest of what the agent pastes it
//! strips itself.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use qoop_runtime::paths;
use regex::{Captures, Regex};

use crate::supervise::{NewOpts, open_terminal};

/// The instructions the agent gets, compiled in so the binary needs nothing beside it.
const PLAYBOOK: &str = include_str!("../../../skills/report/playbook.md");

/// The longest description taken: it rides in the agent's first message beside the playbook.
const MAX_WORDS: usize = 1500;
const DEFAULT_LINES: usize = 100;
const MAX_LINES: usize = 500;
/// How much of the log's end is read: lines older than this are never wanted.
const TAIL_BYTES: u64 = 256 * 1024;

/// What the command is called: the first word after `qoop`.
pub(crate) const NAME: &str = "bug";

/// What `qoop bug --help` and a wrong call print.
fn usage_text() -> String {
    format!(
        "usage: qoop {NAME} [what is wrong...]\n\
         \x20      qoop {NAME} --logs [--lines N]\n\
         \n\
         Opens a tab where your agent drafts a bug report with you. It posts nothing and\n\
         sends nothing: you file the draft yourself.\n\
         --logs prints the end of the daemon log ({DEFAULT_LINES} lines, at most {MAX_LINES}) with paths,\n\
         your name, emails and tokens removed."
    )
}

/// `qoop bug ...`: the words, or `--logs`, or `--help`.
pub(crate) fn run(args: &[String]) -> std::io::Result<()> {
    let rest: Vec<&str> = args[2..].iter().map(String::as_str).collect();
    match rest.as_slice() {
        ["-h" | "--help"] => {
            println!("{}", usage_text());
            Ok(())
        }
        ["--logs", more @ ..] => run_logs(more),
        words => run_bug(words),
    }
}

/// `qoop bug [--] [words...]`.
fn run_bug(words: &[&str]) -> std::io::Result<()> {
    let words = match words {
        ["--", rest @ ..] => rest,
        [first, ..] if first.starts_with('-') => {
            return Err(crate::usage(format!(
                "unknown flag {first}; write the problem as words, after `--` when it starts \
                 with a dash\n{}",
                usage_text()
            )));
        }
        all => all,
    };
    let problem = words.join(" ");
    if problem.len() > MAX_WORDS {
        return Err(crate::usage(format!(
            "that is {} bytes and {MAX_WORDS} is the most; say it in a few words, the agent \
             asks for the rest",
            problem.len()
        )));
    }
    crate::worktree::awake()?;
    let rows = crate::worktree::session_rows()?;
    let current = crate::supervise::own_terminal()
        .and_then(|tab| rows.iter().find(|row| row.terminal == tab))
        .filter(|row| row.agent)
        .and_then(|row| row.program.as_deref());
    let agent = pick_agent(current, crate::hooks::on_path).ok_or_else(|| {
        std::io::Error::other(
            "no agent to draft the report: run this from a tab with an agent in it, or \
             install Claude Code or Codex",
        )
    })?;
    let draft = draft_path()?;
    let read = qoop_tui::config::read();
    // The playbook is kept in a file and the tab is typed one short line that reads it: a 2 KB
    // message typed into a shell outruns the tty's input queue when the shell is slow to start.
    let prompt_file = draft.with_extension("prompt.md");
    std::fs::write(&prompt_file, prompt(&problem, &draft))?;
    let (typed, command) = crate::schedule::launch(&agent, PROMPT_WORD, &read.agents)
        .map_err(std::io::Error::other)?;
    let opts = NewOpts {
        name: Some("bug report".into()),
        typed: Some(typed_line(typed, &command, &prompt_file)),
        ..NewOpts::default()
    };
    open_terminal(&opts, |tab| {
        println!("opened tab {tab}: {agent} drafts the bug report with you");
    })?;
    println!("draft file: {}", draft.display());
    println!("nothing is posted or sent; you file the draft yourself, after reading it");
    Ok(())
}

/// Stands for the first message in the launch words until [`typed_line`] swaps in the file.
const PROMPT_WORD: &str = "@PROMPT@";

/// The line typed into the new tab: the agent's launch words, with the first message read from
/// `file` by the shell (`"$(cat 'file')"`) instead of spelled out.
fn typed_line(typed: Option<String>, command: &[String], file: &Path) -> String {
    let words = command.iter().map(|word| {
        if word == PROMPT_WORD {
            format!(
                "\"$(cat {})\"",
                crate::supervise::shell_quote(&file.display().to_string())
            )
        } else {
            crate::supervise::shell_quote(word)
        }
    });
    typed.into_iter().chain(words).collect::<Vec<_>>().join(" ")
}

/// The agent that drafts: the one running in the tab the command came from when it can take a
/// first message, else Claude Code, else Codex, each only when it is on `PATH`.
fn pick_agent(current: Option<&str>, on_path: impl Fn(&str) -> bool) -> Option<String> {
    current
        .filter(|program| crate::qass::first_message_args(program, "x").is_some())
        .or_else(|| ["claude", "codex"].into_iter().find(|agent| on_path(agent)))
        .map(str::to_string)
}

/// The first message: the playbook with its draft path and its log command filled in, then the
/// person's words.
fn prompt(problem: &str, draft: &Path) -> String {
    let playbook = PLAYBOOK
        .replace("@DRAFT@", &draft.display().to_string())
        .replace("@LOGS@", &format!("qoop {NAME} --logs"));
    let problem = problem.trim();
    if problem.is_empty() {
        format!("{playbook}\nTheir words: none yet, ask first.\n")
    } else {
        format!("{playbook}\nTheir words: {problem}\n")
    }
}

/// A new file name in qoop's data folder, whose directory is made here (private, like the
/// rest of it). The agent writes the file; this only names it.
fn draft_path() -> std::io::Result<PathBuf> {
    let dir = paths::data_dir()
        .ok_or_else(|| std::io::Error::other("no HOME to keep the draft under"))?
        .join("bug-reports");
    paths::ensure_private_dir(&dir).map_err(std::io::Error::other)?;
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    Ok(dir.join(format!("bug-{millis}.md")))
}

/// `qoop bug --logs [--lines N]`.
fn run_logs(args: &[&str]) -> std::io::Result<()> {
    let lines = match args {
        [] => DEFAULT_LINES,
        ["--lines", n] => n
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=MAX_LINES).contains(n))
            .ok_or_else(|| crate::usage(format!("--lines takes a number from 1 to {MAX_LINES}")))?,
        _ => {
            return Err(crate::usage(format!(
                "usage: qoop {NAME} --logs [--lines N]"
            )));
        }
    };
    let path = log_path()?;
    let tail = tail(&path, lines).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            std::io::Error::other("no daemon log to show: qoop writes one when its daemon runs")
        }
        _ => e,
    })?;
    let redactor = Redactor::here();
    for line in tail {
        println!("{}", redactor.redact(&line));
    }
    Ok(())
}

/// Where the daemon writes, as `log_to_file` decides: its runtime directory when
/// `QOOP_RUNTIME_DIR` names one, else the logs directory.
fn log_path() -> std::io::Result<PathBuf> {
    let explicit = qoop_runtime::legacy::var_os(paths::RUNTIME_DIR_ENV).is_some();
    let dir = if explicit {
        paths::runtime_dir().ok()
    } else {
        paths::logs_dir()
    };
    dir.map(|d| d.join("qoopd.log"))
        .ok_or_else(|| std::io::Error::other("no HOME to find the daemon log under"))
}

/// The last `n` lines of the file, reading only its end.
fn tail(path: &Path, n: usize) -> std::io::Result<Vec<String>> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    // A read that began mid-file starts mid-line.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let from = lines.len().saturating_sub(n);
    Ok(lines[from..].iter().map(|l| l.to_string()).collect())
}

static OTHER_HOME: LazyLock<Regex> = LazyLock::new(|| re(r#"/(?:Users|home)/[^/\s:'"]+"#));
static URL_LOGIN: LazyLock<Regex> = LazyLock::new(|| re(r"\b([a-z][a-z0-9+.-]*://)[^/\s@]+@"));
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| re(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+"));
static BEARER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]+"));
/// A key that names a secret, plain or quoted as in JSON, and its value, with the scheme word
/// (`Basic`, `Bearer`) a header puts in front of it.
const KEYWORD: &str =
    r"token|secret|passw(?:or)?d|api[_-]?key|authorization|cookie|credential|private[_-]?key";
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"(?i)(\b[a-z0-9_.-]*(?:{KEYWORD})[a-z0-9_.-]*["']?\s*[=:]\s*)(?:(?:basic|bearer|digest|token)\s+)?("[^"]*"|'[^']*'|[^\s,;&}}]+)"#
    ))
});
static SECRET_FLAG: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r"(?i)(--[a-z-]*(?:{KEYWORD})[a-z-]*\s+)\S+")));
static PREFIXED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"\b(?:sk|ghp|gho|ghs|ghu|github_pat|glpat|xox[abprs])[-_][A-Za-z0-9_-]{8,}|\bAKIA[0-9A-Z]{16}\b",
    )
});
/// A private key block's first line, an ssh public key, and a line that is only base64.
static KEY_MATERIAL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----|\b(?:ssh-(?:rsa|ed25519|dss)|ecdsa-sha2-\S+)\s+\S+|^[A-Za-z0-9+/]{40,}={0,2}\s*$",
    )
});
static LONG_RUN: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9_-]{24,}"));

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

/// Takes out of a log line what names the person or opens something for them.
struct Redactor {
    /// The home folder, up to the end of a path part: `/home/bob` is not `/home/bobby`.
    home: Option<Regex>,
    user: Option<Regex>,
}

impl Redactor {
    fn here() -> Self {
        Self::new(
            std::env::var("HOME").ok().as_deref(),
            paths::current_user_name().as_deref(),
        )
    }

    fn new(home: Option<&str>, user: Option<&str>) -> Self {
        Self {
            home: home
                .map(|h| h.trim_end_matches('/'))
                .filter(|h| h.len() > 1)
                .map(|h| re(&format!(r#"{}([/\s:'"]|$)"#, regex::escape(h)))),
            // A shorter name would hit ordinary words.
            user: user
                .filter(|u| u.len() >= 3)
                .map(|u| re(&format!(r"(?i)\b{}\b", regex::escape(u)))),
        }
    }

    fn redact(&self, line: &str) -> String {
        let mut out = match &self.home {
            Some(home) => home.replace_all(line, "~${1}").into_owned(),
            None => line.to_string(),
        };
        out = OTHER_HOME.replace_all(&out, "~").into_owned();
        out = URL_LOGIN.replace_all(&out, "${1}<login>@").into_owned();
        out = EMAIL.replace_all(&out, "<email>").into_owned();
        out = BEARER.replace_all(&out, "Bearer <token>").into_owned();
        out = SECRET.replace_all(&out, "${1}<secret>").into_owned();
        out = SECRET_FLAG.replace_all(&out, "${1}<secret>").into_owned();
        out = KEY_MATERIAL.replace_all(&out, "<key>").into_owned();
        out = PREFIXED.replace_all(&out, "<token>").into_owned();
        // A long run that mixes letters and digits is a key or an id, never a word.
        out = LONG_RUN
            .replace_all(&out, |m: &Captures| {
                let run = &m[0];
                let mixed = run.bytes().any(|b| b.is_ascii_digit())
                    && run.bytes().any(|b| b.is_ascii_alphabetic());
                String::from(if mixed { "<token>" } else { run })
            })
            .into_owned();
        if let Some(user) = &self.user {
            out = user.replace_all(&out, "<user>").into_owned();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor() -> Redactor {
        Redactor::new(Some("/Users/alice"), Some("alice"))
    }

    #[test]
    fn the_agent_in_the_tab_wins_then_claude_then_codex() {
        let all = |_: &str| true;
        assert_eq!(pick_agent(Some("codex"), all).as_deref(), Some("codex"));
        assert_eq!(pick_agent(None, all).as_deref(), Some("claude"));
        assert_eq!(pick_agent(None, |a| a == "codex").as_deref(), Some("codex"));
        // A program that cannot take a first message is not the one to draft with.
        assert_eq!(
            pick_agent(Some("cursor-agent"), |a| a == "codex").as_deref(),
            Some("codex")
        );
        assert_eq!(pick_agent(None, |_| false), None);
    }

    #[test]
    fn the_prompt_is_the_playbook_with_the_draft_path_and_their_words() {
        let draft = Path::new("/tmp/qv/bug-1.md");
        let said = prompt("the sidebar shows done while it works", draft);
        assert!(said.contains("never send anything anywhere"), "{said}");
        assert!(said.contains("`qoop bug --logs`"), "{said}");
        assert!(!said.contains("@LOGS@"), "{said}");
        assert!(said.contains("/tmp/qv/bug-1.md"), "{said}");
        assert!(!said.contains("@DRAFT@"), "{said}");
        assert!(
            said.trim_end()
                .ends_with("Their words: the sidebar shows done while it works"),
            "{said}"
        );
        assert!(prompt("  ", draft).contains("none yet, ask first"));
        assert!(!said.starts_with('-'));
    }

    #[test]
    fn the_tab_is_typed_one_short_line_that_reads_the_prompt_from_its_file() {
        let file = Path::new("/home/a b/qoop/bug-1.prompt.md");
        let (typed, command) = crate::schedule::launch("claude", PROMPT_WORD, &[]).unwrap();
        let line = typed_line(typed, &command, file);
        assert_eq!(line, "claude \"$(cat '/home/a b/qoop/bug-1.prompt.md')\"");
        // A launcher line a person wrote stays as written, ahead of the words.
        let launchers = [qoop_tui::config::Launcher {
            name: "claude".into(),
            command: "claude --flag".into(),
        }];
        let (typed, command) = crate::schedule::launch("claude", PROMPT_WORD, &launchers).unwrap();
        let line = typed_line(typed, &command, file);
        assert!(line.starts_with("claude --flag \"$(cat '"), "{line}");
        assert!(line.len() < 200 && !line.contains('\n'), "{line}");
    }

    #[test]
    fn the_playbook_fields_are_the_bug_form_fields_in_order() {
        let form = include_str!("../../../.github/ISSUE_TEMPLATE/bug_report.yml");
        let labels: Vec<&str> = form
            .lines()
            .filter_map(|l| l.strip_prefix("      label: "))
            .collect();
        let headings: Vec<&str> = PLAYBOOK
            .lines()
            .filter_map(|l| l.strip_prefix("### "))
            .collect();
        assert!(labels.len() >= 9, "{labels:?}");
        assert_eq!(headings, labels);
    }

    #[test]
    fn paths_names_emails_and_tokens_are_taken_out_of_real_log_lines() {
        let r = redactor();
        let cases = [
            (
                "qoopd: tab 12 cwd /Users/alice/coding/acme-app/qoop-wt-x opened",
                "qoopd: tab 12 cwd ~/coding/acme-app/qoop-wt-x opened",
            ),
            (
                "hook refused: another /home/bob/src/x user",
                "hook refused: another ~/src/x user",
            ),
            (
                "git author alice <alice@example.com> pushed",
                "git author <user> <<email>> pushed",
            ),
            (
                "request failed: Authorization: Bearer eyJhbGciOi.J9abc-123_xyz",
                "request failed: Authorization: <secret>",
            ),
            (
                "sent Authorization: Basic dXNlcjpwdw== to proxy",
                "sent Authorization: <secret> to proxy",
            ),
            (
                r#"body {"user":"x","token":"abc123","password": "hunter2"} rejected"#,
                r#"body {"user":"x","token":<secret>,"password": <secret>} rejected"#,
            ),
            (
                "fetch https://deploy:s3cret@git.internal:8443/repo.git failed",
                "fetch https://<login>@git.internal:8443/repo.git failed",
            ),
            (
                "run with --password hunter2 --api-key AIzaSyD4kq8x again",
                "run with --password <secret> --api-key <secret> again",
            ),
            (
                "key AKIAIOSFODNN7EXAMPLE and ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMq user",
                "key <token> and <key> user",
            ),
            ("-----BEGIN OPENSSH PRIVATE KEY-----", "<key>"),
            (
                "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZWQyNTUxOQ==",
                "<key>",
            ),
            ("cwd /Users/alicia/x and /Users/alice/y", "cwd ~/x and ~/y"),
            (
                "env QOOP_TOKEN=9f8e7d6c5b4a39281706f5e4d3c2b1a0 set",
                "env QOOP_TOKEN=<secret> set",
            ),
            (
                "spawn hook-report --token q3Hh7Zk1VnR8 --state idle",
                "spawn hook-report --token <secret> --state idle",
            ),
            (
                "pasted ghp_aB3dE6gH9jK2mN5pQ8sT1vW4yZ7cF0 by mistake",
                "pasted <token> by mistake",
            ),
            (
                "session 3f2a1b9c-8d7e-4f60-a1b2-c3d4e5f60718 resumed",
                "session <token> resumed",
            ),
        ];
        for (line, want) in cases {
            assert_eq!(r.redact(line), want, "{line}");
        }
    }

    #[test]
    fn a_line_with_nothing_private_is_left_as_it_was() {
        let r = redactor();
        for line in [
            "qoopd: terminal 1243 ended its turn; its label asks him: false (sub-agents running: 1)",
            "qoopd 0.29.0 starting",
            "restart_when_idle_waiting_for_a_quiet_moment refused: 2 agents working",
        ] {
            assert_eq!(r.redact(line), line);
        }
    }

    #[test]
    fn a_short_login_name_is_not_hunted_through_ordinary_words() {
        let r = Redactor::new(None, Some("us"));
        assert_eq!(r.redact("tell us about it"), "tell us about it");
    }

    #[test]
    fn the_tail_is_the_last_lines_and_never_a_cut_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("qoopd.log");
        let body: String = (1..=1000).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&file, &body).unwrap();
        let last = tail(&file, 3).unwrap();
        assert_eq!(last, ["line 998", "line 999", "line 1000"]);
        // Shorter than asked: all of it.
        std::fs::write(&file, "one\ntwo\n").unwrap();
        assert_eq!(tail(&file, 50).unwrap(), ["one", "two"]);
        // Longer than the window read: it starts on a whole line.
        let big: String = (1..=60_000).map(|n| format!("row {n}\n")).collect();
        std::fs::write(&file, &big).unwrap();
        let wide = tail(&file, 500_000).unwrap();
        assert!(
            wide.first().is_some_and(|l| l.starts_with("row ")),
            "{wide:?}"
        );
        assert_eq!(wide.last().map(String::as_str), Some("row 60000"));
    }
}
