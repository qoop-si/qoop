//! `grok`: Grok Build (xai-org/grok-build) and grok-cli (superagent-ai/grok-cli), screens
//! built from each one's source.

use super::*;
use AgentRuntimeState::{Blocked, Idle, Working};

/// Grok Build's composer box at rest.
const BUILD_COMPOSER: &[&str] = &[
    "╭──────────────────────────────────────────╮",
    "│ ❯ Build anything                         │",
    "╰──────────────────────────────────────────╯",
];

/// grok-cli's composer at rest.
const CLI_COMPOSER: &[&str] = &["  Message Grok...", "  grok-4 · ~/project"];

#[test]
fn the_action_required_title_is_a_blocker() {
    assert_rule_titled(
        "grok",
        BUILD_COMPOSER,
        "⚠ Action Required - my session - grok",
        "title_action_required",
        Blocked,
    );
    // Grok Build 2.0.21's spelling.
    assert_rule_titled(
        "grok",
        BUILD_COMPOSER,
        "⚠ Action required - my session - grok",
        "title_action_required",
        Blocked,
    );
    assert_not_rule_titled(
        "grok",
        &[
            "  Allow `rm`?",
            "1 (●) Yes",
            "2 (○) No, reject (type to add feedback)",
        ],
        "my session - grok",
        "title_action_required",
    );
    // A session named with the words: the title shows the name, with no warning sign first.
    for title in [
        "Action required: fix the build - grok",
        "Action required - grok",
        "⠋ - Thinking - Action required - grok",
    ] {
        assert_not_rule_titled("grok", BUILD_COMPOSER, title, "title_action_required");
    }
}

#[test]
fn the_trust_question_is_a_setup_gate() {
    let screen = [
        "            GROK BUILD",
        "  Do you trust the contents of this directory?",
        "  ~/project",
        "  Grok Build may run or modify contents in this directory,",
        "  posing security risks.",
        "  y Yes, proceed",
        "  n No, quit",
    ];
    assert_rule("grok", &screen, "trust_directory", Blocked);
    assert!(verdict("grok", &screen).is_some_and(|v| v.setup_gate));
    let mut quoted = vec![
        "It asked:",
        "  Do you trust the contents of this directory?",
        "  Grok Build may run or modify contents in this directory,",
    ];
    quoted.extend(BUILD_COMPOSER);
    assert_not_rule("grok", &quoted, "trust_directory");
    assert_no_blocker("grok", &quoted);
}

#[test]
fn grok_cli_payment_approval_is_a_blocker() {
    let screen = [
        "┃ Payment required",
        "┃ https://api.example.com/data",
        "┃ Security: verified",
        "┃ Price: $0.01",
        "┃ > Approve payment",
        "┃   Reject",
        "┃ ↑↓ select   enter confirm   esc reject",
    ];
    assert_rule("grok", &screen, "payment_approval", Blocked);
    let mut quoted = vec![
        "It shows:",
        "Payment required",
        "↑↓ select   enter confirm   esc reject",
    ];
    quoted.extend(CLI_COMPOSER);
    assert_not_rule("grok", &quoted, "payment_approval");
    assert_no_blocker("grok", &quoted);
}

#[test]
fn grok_build_turn_status_is_working() {
    let mut screen = vec!["⠧ Run command 0.2s              1m20s ⇣12k [stop]"];
    screen.extend(BUILD_COMPOSER);
    assert_rule("grok", &screen, "turn_status", Working);
    assert_not_rule("grok", BUILD_COMPOSER, "turn_status");
}

#[test]
fn grok_build_spinner_title_is_working() {
    assert_rule_titled(
        "grok",
        &[""],
        "⠋ - Thinking - my session - grok",
        "title_spinner",
        Working,
    );
    assert_not_rule_titled("grok", &[""], "my session - grok", "title_spinner");
}

#[test]
fn grok_cli_working_prompt_is_working() {
    assert_rule(
        "grok",
        &["  Queue a follow-up... (esc to interrupt)", "  grok-4"],
        "grok_cli_working",
        Working,
    );
    assert_rule(
        "grok",
        &["  Planning next moves", "  Message Grok..."],
        "grok_cli_working",
        Working,
    );
    assert_not_rule("grok", CLI_COMPOSER, "grok_cli_working");
}

#[test]
fn both_composers_are_idle() {
    assert_rule("grok", BUILD_COMPOSER, "composer_placeholder", Idle);
    assert_rule("grok", CLI_COMPOSER, "composer_placeholder", Idle);
    assert_not_rule(
        "grok",
        &["│ ❯ Build anything you like, it said      │"],
        "composer_placeholder",
    );
}

/// A live trust question under a previous session's composer.
#[test]
fn a_live_gate_under_scrollback_is_still_a_gate() {
    let mut screen = BUILD_COMPOSER.to_vec();
    screen.extend([
        "$ cd ../other && grok",
        "  Do you trust the contents of this directory?",
        "  Grok Build may run or modify contents in this directory,",
        "  y Yes, proceed",
        "  n No, quit",
    ]);
    assert_rule("grok", &screen, "trust_directory", Blocked);
}

/// Grok Build 2.0.21's composer and footers, from a real session (2026-12-13).
const REAL_COMPOSER: &[&str] = &[
    "  ╭──────────────────────────────────────────────────────────────╮  ",
    "  │ ❯                                                            │  ",
    "  ╰──────────────────────────────────────────────── Grok 4.7 ─╯  ",
];
const FOOTER_IDLE: &str =
    "  Shift+Tab:mode  │  Ctrl+x:shortcuts                                      [unified]  ";
const FOOTER_BUSY: &str =
    "  Shift+Tab:mode  │  Ctrl+c:cancel  │  Ctrl+x:shortcuts                    [unified]  ";

fn real(above: &[&'static str], footer: &'static str) -> Vec<&'static str> {
    let mut screen = above.to_vec();
    screen.extend(REAL_COMPOSER);
    screen.push(footer);
    screen
}

#[test]
fn grok_build_real_footers_read_working_and_idle() {
    let busy = real(
        &["   ⠋ Waiting for response… 4.0s                                4.0s [stop]  "],
        FOOTER_BUSY,
    );
    assert_eq!(verdict("grok", &busy).map(|v| v.state), Some(Working));
    let idle = real(&["     Worked for 28s"], FOOTER_IDLE);
    assert_rule("grok", &idle, "footer_idle", Idle);
    // The footer's words in an answer are not the footer.
    let quoted = real(&["     Press Ctrl+c:cancel to stop it."], FOOTER_IDLE);
    assert_rule("grok", &quoted, "footer_idle", Idle);
}

#[test]
fn grok_build_real_permission_view_is_a_blocker() {
    let screen = [
        "   ◆ Run test.sh and print exit code… 1.0s                    16s ⇣38.8k [↓][stop]  ",
        "  ┃",
        "  ┃  ›  Run test.sh and print exit code",
        "  ┃  │ sh test.sh",
        "  ┃",
        "  ┃  2 (●) Yes, proceed",
        "  ┃  3 (○) No, reject (type to add feedback)",
        "  ┃    (○) Yes, and don't ask again for anything (always-approve mode)",
        "  ┃",
        "  2/3:select  │  Tab:next option  │  Ctrl+c:cancel  │  Esc:scrollback      [unified]  ",
    ];
    assert_rule("grok", &screen, "permission_view", Blocked);
    // The same rows quoted in an answer have the composer and its footer under them.
    let quoted = real(&screen[5..8], FOOTER_IDLE);
    assert_not_rule("grok", &quoted, "permission_view");
    assert_no_blocker("grok", &quoted);
}

#[test]
fn grok_build_welcome_card_is_idle() {
    let screen = [
        "  │  Welcome to the new Grok Build!                                  │",
        "  │  Resume session                                        ctrl+r  │",
        "  │  New worktree                                          ctrl+w  │",
        "  │  Quit                                                  ctrl+q  │",
        "  ╰────────────────────────────────────────────────────────────────╯",
        "   Tip: Use @ to attach files like @src/main.rs.",
        "  ╭──────────────────────────────────────────────────────────────╮  ",
        "  │ ❯                                                            │  ",
        "  ╰─────────────────────────────────── Grok 4.7 · auto-review ─╯  ",
        "                                                            [unified]  ",
    ];
    assert_rule("grok", &screen, "welcome_card", Idle);
}
