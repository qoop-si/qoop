//! `crush`: Charm Crush (charmbracelet/crush), screens built from `internal/ui`.

use super::*;
use AgentRuntimeState::{Blocked, Idle, Working};

/// The editor at rest and the help row under it.
const READY: &[&str] = &[
    "  > Ready!",
    "",
    " / or ctrl+p commands • tab focus chat • ctrl+c quit",
];

/// The permission dialog, drawn over the chat inside its rounded border.
const DIALOG: &[&str] = &[
    "  I will list the files.     ╭──────────────────────────────────────────────╮",
    "                             │ Permission Required ╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱ │",
    "                             │                                              │",
    "                             │ Tool  bash                                   │",
    "                             │ Path  ~/project                              │",
    "                             │ Desc  List files                             │",
    "                             │        Allow  Allow ls for Session  Deny     │",
    "                             │ ←/→ choose • enter confirm • esc close       │",
    "                             ╰──────────────────────────────────────────────╯",
    "  > Thinking...",
    "",
    " esc cancel • tab focus chat • ctrl+c quit",
];

#[test]
fn the_permission_dialog_is_a_blocker() {
    assert_rule("crush", DIALOG, "permission_dialog", Blocked);
    let mut plain = DIALOG.to_vec();
    plain[6] = "                             │           Allow  Allow for Session  Deny     │";
    assert_rule("crush", &plain, "permission_dialog", Blocked);
    // The same words in an answer, with the idle editor under them.
    let mut quoted = vec![
        "  It showed Permission Required ╱╱╱ with the buttons",
        "  Allow  Allow for Session  Deny",
    ];
    quoted.extend(READY);
    assert_not_rule("crush", &quoted, "permission_dialog");
    assert_no_blocker("crush", &quoted);
}

#[test]
fn the_cancel_hint_is_working() {
    let screen = [
        "  > Hello",
        "",
        " esc cancel • tab focus chat • ctrl+c quit",
    ];
    assert_rule("crush", &screen, "esc_cancel", Working);
    let again = [
        "  > Hello",
        "",
        " esc press again to cancel • tab focus chat",
    ];
    assert_rule("crush", &again, "esc_cancel", Working);
    // A dialog's own hint is inside its border, and the row under the editor is the
    // ordinary one.
    let dialog = [
        "│ ↑↓ choose • enter select • esc cancel │",
        "  > Ready!",
        " / or ctrl+p commands • tab focus chat",
    ];
    assert_not_rule("crush", &dialog, "esc_cancel");
}

#[test]
fn a_busy_placeholder_is_working() {
    for word in [
        "Working!",
        "Working...",
        "Brrrrr...",
        "Prrrrrrrr...",
        "Processing...",
        "Thinking...",
    ] {
        let line = format!("  > {word}");
        let screen = [line.as_str(), "", " / or ctrl+p commands"];
        assert_rule("crush", &screen, "working_placeholder", Working);
    }
    assert_not_rule(
        "crush",
        &["  > Thinking... about it", "", " ctrl+c quit"],
        "working_placeholder",
    );
}

#[test]
fn a_ready_placeholder_is_idle() {
    for word in [
        "Ready!",
        "Ready...",
        "Ready?",
        "Ready for instructions",
        "Let's plan",
    ] {
        let line = format!("  > {word}");
        let screen = [line.as_str(), "", " / or ctrl+p commands"];
        assert_rule("crush", &screen, "ready_placeholder", Idle);
    }
    assert_rule(
        "crush",
        &["::: Ready?", "", " ctrl+c quit"],
        "ready_placeholder",
        Idle,
    );
    assert_not_rule(
        "crush",
        &["  > Ready! Set, go", "", " ctrl+c quit"],
        "ready_placeholder",
    );
}

#[test]
fn it_resumes_by_session_or_the_last_one() {
    assert_eq!(
        qoop_detect::resume_argv("crush", Some("abc")),
        Some(vec!["crush".into(), "--session".into(), "abc".into()])
    );
    assert_eq!(
        qoop_detect::resume_argv("crush", None),
        Some(vec!["crush".into(), "--continue".into()])
    );
}

/// The bottom of a real 1.0.0 screen (2026-12-13) with the sidebar open: every editor row
/// carries the sidebar's text at its right, and the help row starts with the mode.
fn real(placeholder: &'static str, help: &'static str) -> Vec<&'static str> {
    vec![
        "                                                               Skills ──────────────",
        placeholder,
        " :::                                                           ● blog",
        " :::                                                           ● brand-tokens",
        "                                                               ● built-in-browser",
        help,
    ]
}

const HELP_BUSY: &str = "  ▼ NORMAL   esc cancel • tab focus chat • shift+tab mode • / or ctrl+p commands • ctrl+l models …      ● chrome-browser";
const HELP_IDLE: &str = "  ▼ NORMAL   tab focus chat • shift+tab mode • / or ctrl+p commands • ctrl+l models • ctrl+j newline •  ● chrome-browser";

#[test]
fn real_screens_read_working_idle_and_blocked() {
    for placeholder in [
        "   > Processing...                                             ● autopilot",
        "   > Working...                                                ● autopilot",
    ] {
        let screen = real(placeholder, HELP_BUSY);
        assert_eq!(verdict("crush", &screen).map(|v| v.state), Some(Working));
        assert_rule("crush", &screen[..5], "working_placeholder", Working);
    }
    for placeholder in [
        "   > Ready!                                                    ● autopilot",
        "   > Ready...                                                  ● autopilot",
        "   > Ready for instructions                                    ● autopilot",
    ] {
        assert_rule(
            "crush",
            &real(placeholder, HELP_IDLE),
            "ready_placeholder",
            Idle,
        );
    }
    let mut blocked = vec![
        "            ╭──────────────────────────────────────────────────╮",
        "            │ Permission Required ╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱╱ │rush",
        "            │ Tool bash                                        │",
        "            │ Desc Run requested test script                   │",
        "            │   sh test.sh                                     │",
        "            │         Allow      Allow for Session      Deny   │LSPs ─────",
        "            │ ←/→ choose • enter confirm • esc deny            │None",
        "            ╰──────────────────────────────────────────────────╯",
    ];
    blocked.extend(real(
        "   > Processing...                                             ● autopilot",
        HELP_BUSY,
    ));
    assert_rule("crush", &blocked, "permission_dialog", Blocked);
}

#[test]
fn the_first_start_asks_to_initialize_the_project() {
    let screen = [
        "  Would you like to initialize this project?",
        "    ~/project",
        "  When I initialize your codebase I examine the project and",
        "  put the result into an AGENTS.md file which serves as",
        "  general context.",
        "  You can also initialize anytime via ctrl+p.",
        "  Would you like to initialize now?",
        "    Yep!     Nope  ",
        " ctrl+c quit • ctrl+g more",
    ];
    assert_rule("crush", &screen, "initialize_project", Blocked);
    assert!(verdict("crush", &screen).is_some_and(|v| v.setup_gate));
    // Quoted in an answer, with the editor under it.
    let mut quoted = vec!["  Would you like to initialize now?", "    Yep!     Nope"];
    quoted.extend(READY);
    assert_no_blocker("crush", &quoted);
}
