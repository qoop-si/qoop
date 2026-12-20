//! Antigravity CLI (`agy`), screens from a real 1.5.30 session (2026-12-13), its words and
//! layout kept and the prompts, paths and account left out.

use super::*;
use AgentRuntimeState::{Blocked, Idle, Working};

const RULE: &str =
    "────────────────────────────────────────────────────────────────────────────────";

/// The editor at rest, with the status line under it.
const IDLE: &[&str] = &[
    RULE,
    "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
    RULE,
    "? for shortcuts                                                       auto · Gemini 4 Hydrogen · high",
];

/// A turn running: the spinner over the editor and the status line's cancel hint.
const WORKING: &[&str] = &[
    "> Do the thing.",
    "⣟  Generating...",
    RULE,
    ">",
    RULE,
    "esc to cancel                                                         Gemini 4 Hydrogen · high",
];

/// A command waiting for permission.
const APPROVAL: &[&str] = &[
    "● Ran (sh test.sh) (ctrl+o to expand)",
    "Command",
    RULE,
    "Requesting permission for:",
    "   sh test.sh",
    "Run this command?",
    "> 1. Yes, run command",
    "  2. Yes, and always allow in this conversation for commands that start with 'sh test.sh'",
    "  3. Yes, and always allow for commands that start with 'sh test.sh' (Persist to settings.json)",
    "  4. No, cancel",
    "  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command",
    "esc to cancel                                                         Gemini 4 Hydrogen · high",
];

#[test]
fn a_tool_approval_is_a_blocker() {
    assert_rule("antigravity", APPROVAL, "approval", Blocked);
    let edit = [
        "  Accept this file edit?",
        "  ❯ Yes, accept this change",
        "    No, reject this change",
    ];
    assert_rule("antigravity", &edit, "approval", Blocked);
    // The same rows quoted in an answer, with the editor at rest under them.
    let mut quoted: Vec<&str> = APPROVAL[3..10].to_vec();
    quoted.extend(IDLE);
    assert_not_rule("antigravity", &quoted, "approval");
    assert_no_blocker("antigravity", &quoted);
}

#[test]
fn the_trust_question_is_a_setup_gate() {
    let screen = [
        "Accessing workspace:",
        "~/project",
        "Do you trust the contents of this project?",
        "Antigravity CLI requires permission to read, edit, and execute files here.",
        "> Yes, I trust this folder",
        "  No, exit",
        "  ↑/↓ Navigate · enter Confirm",
        "                                                                      auto · Gemini 4 Hydrogen · high",
    ];
    assert_rule("antigravity", &screen, "trust_project", Blocked);
    assert!(verdict("antigravity", &screen).is_some_and(|v| v.setup_gate));
    let mut quoted = vec![
        "  Do you trust the contents of this project?",
        "  Yes, I trust this folder",
    ];
    quoted.extend(IDLE);
    assert_not_rule("antigravity", &quoted, "trust_project");
    assert_no_blocker("antigravity", &quoted);
}

#[test]
fn the_cancel_hint_is_working() {
    assert_rule("antigravity", WORKING, "esc_to_cancel", Working);
    let running = [
        "● Ran (sh test.sh) failed (ctrl+o to expand)",
        "⣾  Running command...",
        RULE,
        ">",
        RULE,
        "esc to cancel                                                         Gemini 4 Hydrogen",
    ];
    assert_rule("antigravity", &running, "esc_to_cancel", Working);
    assert_rule(
        "antigravity",
        &["  ⠋ Thinking... (Enter/Esc to cancel)", "> "],
        "esc_to_cancel",
        Working,
    );
    // Quoted in an answer, alone on its line or at its end, over the status line at rest.
    for line in ["esc to cancel", "The dialog says: Press esc to cancel"] {
        let mut quoted = vec![line];
        quoted.extend(IDLE);
        assert_not_rule("antigravity", &quoted, "esc_to_cancel");
    }
}

#[test]
fn the_shortcuts_hint_is_idle() {
    assert_rule("antigravity", IDLE, "shortcuts_hint", Idle);
    let after_answer = [
        "  The script exited with code 3.",
        RULE,
        ">",
        RULE,
        "? for shortcuts                                                       Gemini 4 Hydrogen",
    ];
    assert_rule("antigravity", &after_answer, "shortcuts_hint", Idle);
    assert_not_rule(
        "antigravity",
        &["Type ? for shortcuts to see them all, it said.", "> "],
        "shortcuts_hint",
    );
}

/// A background sub-agent waiting on the person after the main turn ended (1.6.1, 2026-12-20):
/// its card above the editor, its panel row `Blocked`, and the status line's counter.
const NEEDS_YOU: &[&str] = &[
    "  Started the background subagent File Creator (37a9f981) to run touch b.txt.",
    " ┃ self: File Creator needs approval for Bash",
    " ┃ ──────────────────────────────────────────────────────────────────────────",
    " ┃",
    " ┃ ● Bash(touch b.txt)",
    " ┃",
    " ┃ ctrl+k approve · alt+j manage",
    RULE,
    ">",
    RULE,
    "  ● Agent(self: File Creator)  Blocked · Bash · 3s",
    RULE,
    "? for shortcuts              Gemini Helium · high · ⚑ 1 needs you · alt+[ agents",
];

#[test]
fn a_sub_agent_waiting_on_the_person_is_a_blocker() {
    assert_rule("antigravity", NEEDS_YOU, "needs_you", Blocked);
    // The binary's plural, `⚑ %d need you`.
    let two = [
        RULE,
        "? for shortcuts              Gemini Helium · high · ⚑ 2 need you · alt+[ agents",
    ];
    assert_rule("antigravity", &two, "needs_you", Blocked);
    // A turn that runs is work: the counter waits until it ends.
    let working = [
        RULE,
        "esc to cancel                Gemini Helium · high · ⚑ 1 needs you · alt+[ agents",
    ];
    assert_rule("antigravity", &working, "esc_to_cancel", Working);
    // The counter quoted in an answer, over the status line at rest.
    let mut quoted = vec!["  The status line read: ? for shortcuts  high · ⚑ 1 needs you"];
    quoted.extend(IDLE);
    assert_not_rule("antigravity", &quoted, "needs_you");
    assert_no_blocker("antigravity", &quoted);
}

#[test]
fn it_resumes_only_a_reported_conversation() {
    assert_eq!(
        qoop_detect::resume_argv("antigravity", Some("abc")),
        Some(vec!["agy".into(), "--conversation".into(), "abc".into()])
    );
    assert_eq!(
        qoop_detect::resume_argv("antigravity", None),
        None,
        "no latest line: only a reported conversation is resumed"
    );
}
