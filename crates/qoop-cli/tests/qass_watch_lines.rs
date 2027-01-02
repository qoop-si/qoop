//! qass's watcher (`skills/qass/watch.sh`) as it runs: a copy with its data folder filled in, a
//! stand-in `qoop` first on `PATH` (snapshots, briefs, remotes) and a stand-in `on.sh` beside it.
//! What each line says before it wakes qass: the brief's verdict (A1), a tab the owner is at held
//! (A2), and a stop qass already handled riding (A3).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const QOOP: &str = r#"#!/bin/bash
# A stand-in for qoop: snapshots, briefs and remotes from $STUB.
case "$1 ${2:-}" in
    "agents --watch")
        while IFS= read -r l; do
            case "$l" in "sleep "*) sleep "${l#sleep }" ;; *) printf '%s\n' "$l" ;; esac
        done < "$STUB/snaps"
        sleep "${STUB_HOLD:-1}" ;;
    "qass brief")
        t="$3"; echo "$t" >> "$STUB/calls"
        [ ! -f "$STUB/brief-$t.sleep" ] || sleep "$(cat "$STUB/brief-$t.sleep")"
        [ ! -f "$STUB/brief-$t.exit" ] || exit "$(cat "$STUB/brief-$t.exit")"
        if [ -x "$STUB/brief-$t.sh" ]; then "$STUB/brief-$t.sh"
        elif [ -f "$STUB/brief-$t.json" ]; then cat "$STUB/brief-$t.json"
        else cat "$STUB/brief.json"; fi ;;
    "remote ls") cat "$STUB/remotes" 2>/dev/null || true ;;
    "read "*) cat "$STUB/screen" 2>/dev/null || true ;;
    "ls --json") echo '[]' ;;
    "ask ls") cat "$STUB/asks.json" 2>/dev/null || echo '{"live":[],"ended":[]}' ;;
    *) exit 0 ;;
esac
"#;

const ON: &str = r#"#!/bin/bash
# A stand-in for on.sh: the remote's snapshots from $STUB/remote-snaps; a `put <file> <word>`
# line writes that file between two of them.
[ "$1" != --master ] || shift
shift
case "$*" in
    "agents --watch --json")
        while IFS= read -r l; do
            case "$l" in
                "sleep "*) sleep "${l#sleep }" ;;
                "put "*) read -r _ f v <<< "$l"; printf '%s\n' "$v" > "$f" ;;
                *) printf '%s\n' "$l" ;;
            esac
        done < "$STUB/remote-snaps"
        sleep "${REMOTE_HOLD:-1}" ;;
    --version) echo "qoop 1" ;;
    "ask ls --json") cat "$STUB/remote-asks.json" 2>/dev/null || echo '{"live":[],"ended":[]}' ;;
    *) echo '[]' ;;
esac
"#;

/// The brief's answer for a plain local agent: write allowed, ending none, nobody at the tab.
const ALLOWED: &str = r#"{"allowed":"write (ending none)","ending":"none","not_now":[],"at":1000,"person_known":true,"person_until":null,"last_typed_by":"owner"}"#;

/// qass's own terminal in every test.
const QASS: u32 = 9;

struct Watch {
    root: tempfile::TempDir,
}

impl Watch {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a directory");
        let w = Self { root };
        for d in ["bin", "skill", "data", "stub"] {
            std::fs::create_dir_all(w.path(d)).expect("mkdir");
        }
        w.exe("bin/qoop", QOOP);
        w.exe("skill/on.sh", ON);
        let script = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/qass/watch.sh"),
        )
        .expect("watch.sh");
        let data = w.path("data").display().to_string();
        w.exe("skill/watch.sh", &script.replace("@QASS_DATA@", &data));
        w.put("stub/brief.json", ALLOWED);
        w
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.path().join(rel)
    }

    fn put(&self, rel: &str, body: &str) {
        std::fs::write(self.path(rel), body).expect("write");
    }

    fn exe(&self, rel: &str, body: &str) {
        qoop_testkit::write_program(&self.path(rel), body);
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap_or_default()
    }

    /// The local stream: snapshots (rows arrays), each `sleep <s>` line a pause.
    fn snaps(&self, lines: &[String]) {
        self.put("stub/snaps", &(lines.join("\n") + "\n"));
    }

    /// The briefs asked for, by terminal.
    fn calls(&self) -> Vec<String> {
        self.read("stub/calls")
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Runs the watcher until the local stream ends `hold` seconds after its last snapshot:
    /// what it printed, and how long it took.
    fn run(&self, hold: u32, env: &[(&str, &str)]) -> (Vec<String>, Duration) {
        let path = format!(
            "{}:{}",
            self.path("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut command = Command::new("/bin/bash");
        command
            .arg(self.path("skill/watch.sh"))
            .current_dir(self.root.path())
            .env("PATH", path)
            .env("STUB", self.path("stub"))
            .env("STUB_HOLD", hold.to_string())
            .env("QOOP_TERMINAL", QASS.to_string())
            .env("QASS_SETTLE", "0")
            .env_remove("QASS_QUIET");
        for (key, value) in env {
            command.env(key, value);
        }
        let started = Instant::now();
        let out = command.output().expect("run watch.sh");
        let lines = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        (lines, started.elapsed())
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_secs() as i64
}

/// An agent row; `extra` is more JSON fields, each with its leading comma.
fn row(t: u32, state: &str, extra: &str) -> String {
    format!(
        r#"{{"terminal":{t},"generation":1,"agent":true,"program":"claude","state":"{state}","name":"w","cwd":"/tmp/x","task":{{"id":12,"stage":"implementing","claimed":false}}{extra}}}"#
    )
}

/// qass's own row: at rest since `active`, or working.
fn qass_row(state: &str, active: i64) -> String {
    format!(
        r#"{{"terminal":{QASS},"generation":1,"agent":true,"program":"claude","state":"{state}","last_active_at_unix":{active}}}"#
    )
}

fn rows(r: &[String]) -> String {
    format!("[{}]", r.join(","))
}

/// The lines about terminal `t` of this Mac.
fn of(lines: &[String], t: u32) -> Vec<&String> {
    let head = format!("T{t} ");
    lines.iter().filter(|l| l.starts_with(&head)).collect()
}

/// A plain stop gets the brief's verdict and its stop before the task, and leaves its said
/// record and a `print:` note.
#[test]
fn a_local_stop_carries_the_verdict_before_its_task() {
    let w = Watch::new();
    w.snaps(&[
        rows(&[row(5, "working", "")]),
        rows(&[row(5, "idle", r#","stop":"100.1""#)]),
    ]);
    let (lines, _) = w.run(1, &[]);
    assert_eq!(
        lines,
        [
            r#"T5 g1 claude working->idle "w" /tmp/x stop:100.1 allowed:write:none@1000 task:12:implementing"#
        ]
    );
    assert_eq!(w.calls(), ["5"]);
    let said = w.read("data/said");
    let f: Vec<&str> = said.split_whitespace().collect();
    assert_eq!(&f[..4], ["5", "1", "idle", "implementing"], "{said}");
    assert_eq!(f[5], "100.1", "{said}");
    assert!(
        w.read("data/quiet.log")
            .contains("print: T5 g1 100.1 repeat:no handled:no"),
        "{}",
        w.read("data/quiet.log")
    );
}

/// A brief that fails, outlives its 2 s, or gives no `allowed` reads `allowed:?`, even when it
/// wrote a whole verdict first, and the block does not wait for what a cut brief left running.
///
/// The cut is read from the verdict, not from a clock: terminal 6 would give a whole one after
/// 4 s. The whole run took up to 15 s on a machine with every core busy, so the clock only
/// tells it from the 30 s of terminal 10.
#[test]
fn a_brief_that_fails_or_is_slow_reads_unknown() {
    let w = Watch::new();
    w.put("stub/brief-5.exit", "1");
    w.put("stub/brief-6.sleep", "4");
    w.put("stub/brief-7.json", r#"{"lines":[]}"#);
    w.exe(
        "stub/brief-8.sh",
        "#!/bin/sh\ncat \"$STUB/brief.json\"\nexit 1\n",
    );
    w.exe(
        "stub/brief-10.sh",
        "#!/bin/sh\ncat \"$STUB/brief.json\"\nsleep 30\n",
    );
    let blocked = r#","stop":"1.1""#;
    let terminals = [5, 6, 7, 8, 10];
    let before: Vec<String> = terminals.iter().map(|t| row(*t, "working", "")).collect();
    let after: Vec<String> = terminals
        .iter()
        .map(|t| row(*t, "blocked", blocked))
        .collect();
    w.put("data/last.json", &rows(&before));
    w.snaps(&[rows(&after)]);
    let (lines, took) = w.run(0, &[]);
    for t in terminals {
        let l = of(&lines, t);
        assert!(
            l.len() == 1 && l[0].contains(" allowed:? task:12:"),
            "{lines:?}"
        );
    }
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// The verdict's words: a hands-off time, the review limit, and a tab another agent drives.
#[test]
fn the_tag_names_until_no_round_and_driven() {
    let w = Watch::new();
    let until = now() + 300;
    w.put(
        "stub/brief-5.json",
        &format!(
            r#"{{"allowed":null,"ending":"merge","not_now":["write (owner typed here 5 s ago)"],"at":1000,"hands_off_until":{until},"person_known":true,"person_until":null}}"#
        ),
    );
    w.put(
        "stub/brief-6.json",
        r#"{"allowed":"write (ending merge)","ending":"merge","not_now":["another review round (2 of 2)"],"at":1000,"last_typed_by":"agent"}"#,
    );
    w.put(
        "data/last.json",
        &rows(&[row(5, "working", ""), row(6, "working", "")]),
    );
    w.snaps(&[rows(&[row(5, "failed", ""), row(6, "failed", "")])]);
    let (lines, _) = w.run(0, &[]);
    assert!(
        of(&lines, 5)[0].contains(&format!(" allowed:nothing:until-{until}@1000 task:")),
        "{lines:?}"
    );
    assert!(
        of(&lines, 6)[0].contains(" allowed:write:merge:no-round:driven@1000 task:"),
        "{lines:?}"
    );
}

/// At most 12 briefs a block, the lines said at once first: a held line due with 12 urgent ones
/// is the 13th and reads `allowed:?`.
#[test]
fn twelve_briefs_a_block_the_urgent_first() {
    let w = Watch::new();
    let at = now() - 5;
    let held = r#"T7 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
    w.put("data/held", &format!("7 1 short {at} {at} {held}\n"));
    let mut before = vec![row(7, "idle", "")];
    let mut after = vec![row(7, "idle", "")];
    for t in 20..32 {
        before.push(row(t, "working", ""));
        after.push(row(t, "blocked", ""));
    }
    w.put("data/last.json", &rows(&before));
    w.snaps(&[rows(&after)]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(w.calls().len(), 12, "{:?}", w.calls());
    assert!(!w.calls().contains(&"7".to_string()));
    assert!(of(&lines, 7)[0].contains(" allowed:? task:"), "{lines:?}");
    assert!(of(&lines, 25)[0].contains(" allowed:write:none@1000 task:"));
}

/// A usage limit keeps ` resets:` after its task; the tag goes before the task.
#[test]
fn a_limited_line_keeps_its_reset_after_the_task() {
    let w = Watch::new();
    w.exe("bin/cswap", "#!/bin/sh\nexit 0\n");
    w.put(
        "stub/screen",
        "  ⚠ Usage limit reached · resets 7:20am\n  continuing automatically at 7:20am\n",
    );
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[row(5, "idle", "")])]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(
        lines,
        [
            r#"T5 g1 claude working->limited "w" /tmp/x stop:? allowed:write:none@1000 task:12:implementing resets:7:20am"#
        ]
    );
}

/// A remote's line reads `allowed:?` with no brief asked, and its stream running on does not
/// hold the local block (the briefs are waited on by name).
#[test]
fn a_remote_line_is_unknown_and_its_stream_never_holds_the_block() {
    let w = Watch::new();
    w.put("stub/remotes", "ubox\n");
    w.put(
        "stub/remote-snaps",
        &format!(
            "{}\n{}\n",
            rows(&[row(2, "working", "")]),
            rows(&[row(2, "idle", "")])
        ),
    );
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&["sleep 1".into(), rows(&[row(5, "blocked", "")])]);
    let (lines, took) = w.run(1, &[("REMOTE_HOLD", "20")]);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("ubox/T2 ") && l.contains(" allowed:? task:")),
        "{lines:?}"
    );
    assert!(
        of(&lines, 5)[0].contains(" allowed:write:none@1000 "),
        "{lines:?}"
    );
    assert_eq!(w.calls(), ["5"]);
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// A remote row blocked on menu 812, handed to the qass of the Mac with hand id `by` at `at`
/// (no hand with `at` 0).
fn away_row(t: u32, by: &str, at: i64) -> String {
    let hand = if at == 0 {
        String::new()
    } else {
        format!(r#","with_qass":true,"qass_away":{{"at":{at},"by":"{by}"}}"#)
    };
    row(t, "blocked", &format!(r#","menu_seal":812{hand}"#))
}

/// Runs the watcher on one remote, `ubox`, whose stream sends `remote` (snapshots, `sleep` and
/// `put` lines) after the saved `last` one (none: no file), with `id` as this Mac's hand id
/// (none: no file). The lines said about `ubox/T2`.
fn remote_lines(w: &Watch, last: Option<&str>, remote: &[String], id: Option<&str>) -> Vec<String> {
    w.put("stub/remotes", "ubox\n");
    if let Some(last) = last {
        w.put("data/last-ubox.json", last);
    }
    if let Some(id) = id {
        w.put("data/hand-id", &format!("{id}\n"));
    }
    w.put("stub/remote-snaps", &(remote.join("\n") + "\n"));
    w.snaps(&["sleep 2".into(), rows(&[qass_row("idle", now())])]);
    let (lines, _) = w.run(1, &[("REMOTE_HOLD", "20")]);
    lines
        .into_iter()
        .filter(|l| l.starts_with("ubox/T2 "))
        .collect()
}

/// A remote question handed from this Mac's window to this Mac's qass is said once, as
/// `handed`, with the seal its answer carries; a hand from another Mac, a hand seen before
/// (a watcher started again on the same snapshot) and a local row with a hand say nothing; a new
/// hand for the same tab (after a qass restart) is said again; a row first seen with a hand is
/// `handed`, not `new`.
#[test]
fn a_remote_hand_from_this_mac_is_said_once_as_handed() {
    let handed = |lines: &[String]| {
        lines
            .iter()
            .filter(|l| l.starts_with("ubox/T2 g1 claude handed->blocked "))
            .count()
    };
    let plain = rows(&[away_row(2, "", 0)]);

    let w = Watch::new();
    let lines = remote_lines(
        &w,
        Some(&plain),
        &[rows(&[away_row(2, "me1", 100)])],
        Some("me1"),
    );
    assert_eq!(handed(&lines), 1, "{lines:?}");
    assert!(lines[0].contains(" seal:812 "), "{lines:?}");

    let w = Watch::new();
    let lines = remote_lines(
        &w,
        Some(&plain),
        &[rows(&[away_row(2, "other", 100)])],
        Some("me1"),
    );
    assert!(lines.is_empty(), "another Mac's hand: {lines:?}");

    let w = Watch::new();
    let seen = rows(&[away_row(2, "me1", 100)]);
    let lines = remote_lines(&w, Some(&seen), std::slice::from_ref(&seen), Some("me1"));
    assert!(lines.is_empty(), "said before the restart: {lines:?}");

    let w = Watch::new();
    let lines = remote_lines(
        &w,
        Some(&seen),
        &[rows(&[away_row(2, "me1", 200)])],
        Some("me1"),
    );
    assert_eq!(handed(&lines), 1, "a new hand: {lines:?}");

    let w = Watch::new();
    let lines = remote_lines(&w, None, &[rows(&[away_row(2, "me1", 100)])], Some("me1"));
    assert_eq!(handed(&lines), 1, "first seen: {lines:?}");
    assert!(!lines.iter().any(|l| l.contains(" new->")), "{lines:?}");

    // On this Mac a hand is typed by the daemon: the watcher says nothing of it.
    let w = Watch::new();
    w.put("data/hand-id", "me1\n");
    w.put("data/last.json", &rows(&[away_row(5, "", 0)]));
    w.snaps(&["sleep 1".into(), rows(&[away_row(5, "me1", 100)])]);
    let (lines, _) = w.run(1, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
}

/// Watching off and on: the first snapshot is the base and says nothing (qass sums the fleet
/// up itself), except a hand made before this watcher started, which is still put to it (W5).
#[test]
fn a_hand_in_the_base_snapshot_is_still_said() {
    let w = Watch::new();
    w.put("data/base-ubox", "");
    let before = rows(&[away_row(2, "", 0), row(3, "working", "")]);
    let after = rows(&[away_row(2, "me1", 100), row(3, "idle", "")]);
    let lines = remote_lines(&w, Some(&before), &[after], Some("me1"));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("ubox/T2 g1 claude handed->blocked "),
        "{lines:?}"
    );
}

/// The hand id is read on every snapshot (W6): the first hand a window makes writes it, after
/// this watcher started, and that hand is said.
#[test]
fn the_first_hand_is_said_though_its_id_came_after_the_start() {
    let w = Watch::new();
    let plain = rows(&[away_row(2, "", 0)]);
    let id = w.path("data/hand-id").display().to_string();
    let remote = [
        plain.clone(),
        "sleep 1".into(),
        format!("put {id} me1"),
        rows(&[away_row(2, "me1", 100)]),
    ];
    let lines = remote_lines(&w, Some(&plain), &remote, None);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(" handed->blocked "), "{lines:?}");
}

/// A brief that says the owner is at the tab until `until` once, and nobody after.
fn at_the_tab_once(w: &Watch, t: u32, until: i64) {
    w.exe(
        &format!("stub/brief-{t}.sh"),
        &format!(
            r#"#!/bin/bash
if [ ! -e "$STUB/asked-{t}" ]; then
    touch "$STUB/asked-{t}"
    echo '{{"allowed":null,"ending":"none","not_now":["write (a person is at this tab)"],"at":1000,"person_known":true,"person_until":{until}}}'
else
    cat "$STUB/brief.json"
fi
"#
        ),
    );
}

/// A stop of a tab the owner is at is held, not said, and said once his clock runs out, at the
/// next tick; a blocked line the same way.
#[test]
fn a_tab_the_owner_is_at_holds_its_stop_until_he_leaves() {
    for state in ["idle", "blocked"] {
        let w = Watch::new();
        at_the_tab_once(&w, 5, now() + 2);
        w.put("data/last.json", &rows(&[row(5, "working", "")]));
        w.snaps(&[rows(&[row(5, state, "")])]);
        let (lines, took) = w.run(13, &[]);
        assert_eq!(of(&lines, 5).len(), 1, "{state}: {lines:?}");
        let quiet = w.read("data/quiet.log");
        assert!(quiet.contains(" person: T5 until "), "{quiet}");
        assert!(quiet.contains(" person: said T5 "), "{quiet}");
        assert!(took >= Duration::from_secs(10), "said after a tick");
    }
}

/// A person hold that comes due while he still types is held again with the new due, never
/// marked said; a brief that fails keeps a known due.
#[test]
fn a_person_hold_renews_and_survives_a_failed_brief() {
    let w = Watch::new();
    let past = now() - 1;
    let line = r#"T5 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
    w.put("data/held", &format!("5 1 person {past} {past} {line}\n"));
    let until = now() + 90;
    at_the_tab_once(&w, 5, until);
    w.put("data/last.json", &rows(&[row(5, "idle", "")]));
    w.snaps(&[rows(&[row(5, "idle", "")])]);
    let (lines, _) = w.run(12, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    let held = w.read("data/held");
    assert!(held.starts_with(&format!("5 1 person {until} ")), "{held}");
    assert!(!w.read("data/said").contains("5 1 "));

    // The owner still there, then the agent blocks and its brief fails: the known due stands.
    let w = Watch::new();
    let until = now() + 100;
    w.put("data/held", &format!("5 1 person {until} {past} {line}\n"));
    w.put("stub/brief-5.exit", "1");
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[row(5, "blocked", "")])]);
    let (lines, _) = w.run(0, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    let held = w.read("data/held");
    assert!(held.starts_with(&format!("5 1 person {until} ")), "{held}");
}

/// No other hold moves a person hold still ahead: a short line (a stop on its task) and a
/// routine one (a rest with no task) keep its class and due, only the text is new.
#[test]
fn no_other_hold_demotes_a_person_hold() {
    let until = now() + 100;
    let past = now() - 1;
    let line = r#"T5 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
    let no_task = r#"{"terminal":5,"generation":1,"agent":true,"program":"claude","state":"STATE","name":"w","cwd":"/tmp/x"}"#;
    for (before, after) in [
        (row(5, "working", ""), row(5, "idle", "")),
        (
            no_task.replace("STATE", "working"),
            no_task.replace("STATE", "idle"),
        ),
    ] {
        let w = Watch::new();
        w.put("data/held", &format!("5 1 person {until} {past} {line}\n"));
        w.put("data/last.json", &rows(&[before]));
        w.snaps(&[rows(&[after])]);
        let (lines, _) = w.run(0, &[("QASS_SETTLE", "20")]);
        assert!(of(&lines, 5).is_empty(), "{lines:?}");
        let held = w.read("data/held");
        assert!(
            held.starts_with(&format!("5 1 person {until} {past} ")),
            "{held}"
        );
    }
}

/// A held line whose agent went back to work goes stale, its note naming what it was held as.
#[test]
fn a_stale_note_names_its_hold() {
    let w = Watch::new();
    let past = now() - 1;
    let line = r#"T5 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
    w.put("data/held", &format!("5 1 short {past} {past} {line}\n"));
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[row(5, "working", "")])]);
    let (lines, _) = w.run(12, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    assert!(w.read("data/quiet.log").contains(" stale short T5 g1 "));
    assert!(w.read("data/held").is_empty());
}

/// A person hold whose agent went back to work goes stale.
#[test]
fn a_person_hold_of_an_agent_back_at_work_goes_stale() {
    let w = Watch::new();
    let past = now() - 1;
    let line = r#"T5 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
    w.put("data/held", &format!("5 1 person {past} {past} {line}\n"));
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[row(5, "working", "")])]);
    let (lines, _) = w.run(12, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    assert!(w.read("data/quiet.log").contains(" person: stale T5 "));
    assert!(w.read("data/held").is_empty());
}

/// The same stop flapping (a screen-read work and rest, no new Stop) after qass had its line and
/// finished a turn after it. Times are seconds ago: the watcher drops said records over a week old.
#[derive(Clone, Copy)]
struct Repeat {
    stage: &'static str,
    said_stop: &'static str,
    said_gen: u32,
    stop: &'static str,
    qass: (&'static str, i64),
    write_at: Option<i64>,
    printed: i64,
}

impl Default for Repeat {
    fn default() -> Self {
        Self {
            stage: "implementing",
            said_stop: "100.1",
            said_gen: 1,
            stop: "100.1",
            qass: ("idle", 500),
            write_at: None,
            printed: 1000,
        }
    }
}

/// What the watcher prints of the flap, and its quiet.log.
fn repeat(r: Repeat) -> (Vec<String>, String, String) {
    let w = Watch::new();
    let stage_row = |state: &str, stop: &str| {
        let stop = if stop == "?" {
            String::new()
        } else {
            format!(r#","stop":"{stop}""#)
        };
        format!(
            r#"{{"terminal":5,"generation":1,"agent":true,"program":"claude","state":"{state}","name":"w","cwd":"/tmp/x","task":{{"id":12,"stage":"{}","claimed":false}}{stop}}}"#,
            r.stage
        )
    };
    let now = now();
    w.put(
        "data/said",
        &format!(
            "5 {} idle {} {} {} {}\n",
            r.said_gen,
            r.stage,
            now - 2000,
            r.said_stop,
            now - r.printed
        ),
    );
    if let Some(ago) = r.write_at {
        w.put("data/prompted.log", &format!("{} {QASS} T5\n", now - ago));
    }
    let qass = qass_row(r.qass.0, now - r.qass.1);
    w.put(
        "data/last.json",
        &rows(&[stage_row("idle", r.stop), qass.clone()]),
    );
    w.snaps(&[
        rows(&[stage_row("working", r.stop), qass.clone()]),
        rows(&[stage_row("idle", r.stop), qass]),
    ]);
    let (lines, _) = w.run(0, &[]);
    (lines, w.read("data/quiet.log"), w.read("data/held"))
}

/// A handled stop's repeat rides, noted with its print and rest times; no other case does. A
/// write after the print and another generation are said; a qass turn that ended before the
/// print, qass still working, a new stop and no stop at all are the same rest again, held `again`.
#[test]
fn only_a_handled_stop_rides() {
    let (lines, quiet, held) = repeat(Repeat::default());
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    assert!(
        quiet.contains(" ride: stop handled T5 g1 100.1 printed ")
            && quiet.contains(" T5 g1 claude "),
        "{quiet}"
    );
    assert!(held.starts_with("5 1 ride "), "{held}");

    for (case, said, r) in [
        (
            "rested before the print",
            false,
            Repeat {
                printed: 100,
                ..Repeat::default()
            },
        ),
        (
            "written since",
            true,
            Repeat {
                write_at: Some(700),
                ..Repeat::default()
            },
        ),
        (
            "qass working",
            false,
            Repeat {
                qass: ("working", 500),
                ..Repeat::default()
            },
        ),
        (
            "another generation",
            true,
            Repeat {
                said_gen: 0,
                ..Repeat::default()
            },
        ),
        (
            "a new stop",
            false,
            Repeat {
                said_stop: "90.1",
                ..Repeat::default()
            },
        ),
        (
            "no stop",
            false,
            Repeat {
                stop: "?",
                said_stop: "?",
                ..Repeat::default()
            },
        ),
    ] {
        let (lines, quiet, held) = repeat(r);
        assert!(!quiet.contains("ride: stop handled"), "{case}: {quiet}");
        if said {
            assert_eq!(of(&lines, 5).len(), 1, "{case}: {lines:?}");
        } else {
            assert!(of(&lines, 5).is_empty(), "{case}: {lines:?}");
            assert!(held.starts_with("5 1 again "), "{case}: {held}");
        }
    }
}

/// A menu that stays up while the agent's state flickers to working and back is said once:
/// the same seal again is noted `menu: same seal`, a new seal is said (T1255, 2026-12-11: 22
/// lines in five minutes for a few sub-agent dialogs).
#[test]
fn a_menu_still_up_is_said_once_per_seal() {
    let w = Watch::new();
    let qass = qass_row("idle", now());
    let blocked = |seal: u32| row(5, "blocked", &format!(r#","menu_seal":{seal}"#));
    w.put(
        "data/last.json",
        &rows(&[row(5, "working", ""), qass.clone()]),
    );
    w.snaps(&[
        rows(&[blocked(812), qass.clone()]),
        rows(&[row(5, "working", ""), qass.clone()]),
        rows(&[blocked(812), qass.clone()]),
        rows(&[row(5, "working", ""), qass.clone()]),
        rows(&[blocked(812), qass.clone()]),
        rows(&[row(5, "working", ""), qass.clone()]),
        rows(&[blocked(813), qass]),
    ]);
    let (lines, _) = w.run(0, &[]);
    let said: Vec<_> = of(&lines, 5)
        .iter()
        .map(|l| {
            l.split(" seal:")
                .nth(1)
                .unwrap_or("")
                .split(' ')
                .next()
                .unwrap_or("")
        })
        .collect();
    assert_eq!(said, ["812", "813"], "{lines:?}");
    let quiet = w.read("data/quiet.log");
    assert_eq!(quiet.matches(" menu: same seal T5 ").count(), 2, "{quiet}");
}

/// The same seal again is said when qass wrote to the agent since that line went out (its
/// answer did not take), and when the line said last was no blocked one or had no seal (a
/// record from an older watcher).
#[test]
fn the_same_seal_is_said_after_a_write_or_another_state() {
    let cases = [
        ("handled", "blocked", " 812", None, false),
        ("written since", "blocked", " 812", Some(QASS), true),
        ("another agent wrote", "blocked", " 812", Some(8), false),
        ("said last idle", "idle", " -", None, true),
        ("an older record", "blocked", "", None, true),
        ("another seal", "blocked", " 811", None, true),
    ];
    std::thread::scope(|scope| {
        for (case, state, seal, writer, said) in cases {
            scope.spawn(move || {
                let w = Watch::new();
                let now = now();
                w.put(
                    "data/said",
                    &format!(
                        "5 1 {state} implementing {} ? {} 0{seal}\n",
                        now - 200,
                        now - 100
                    ),
                );
                if let Some(from) = writer {
                    w.put("data/prompted.log", &format!("{} {from} T5\n", now - 50));
                }
                let qass = qass_row("idle", now - 10);
                w.put(
                    "data/last.json",
                    &rows(&[row(5, "working", ""), qass.clone()]),
                );
                w.snaps(&[rows(&[row(5, "blocked", r#","menu_seal":812"#), qass])]);
                let (lines, _) = w.run(0, &[]);
                let quiet = w.read("data/quiet.log");
                if said {
                    assert_eq!(of(&lines, 5).len(), 1, "{case}: {lines:?}");
                    assert!(!quiet.contains(" menu: same seal "), "{case}: {quiet}");
                } else {
                    assert!(of(&lines, 5).is_empty(), "{case}: {lines:?}");
                    assert!(quiet.contains(" menu: same seal T5 g1 "), "{case}: {quiet}");
                }
            });
        }
    });
}

/// A blocked agent is said at once, its stop handled or not.
#[test]
fn a_blocked_line_is_said_whatever_its_stop() {
    let w = Watch::new();
    let now = now();
    w.put(
        "data/said",
        &format!("5 1 idle implementing {} 100.1 {}\n", now - 200, now - 100),
    );
    let qass = qass_row("idle", now - 50);
    w.put(
        "data/last.json",
        &rows(&[row(5, "idle", r#","stop":"100.1""#), qass.clone()]),
    );
    w.snaps(&[rows(&[row(5, "blocked", r#","stop":"100.1""#), qass])]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(of(&lines, 5).len(), 1, "{lines:?}");
}

/// Two Stops in a row with the agent at rest all along each make a line from `working`: on an open
/// task the first is short (said now) and the second, the same rest again, `again`; with none,
/// routine (held).
#[test]
fn a_new_stop_at_rest_is_a_line() {
    let w = Watch::new();
    w.put(
        "data/last.json",
        &rows(&[row(5, "idle", r#","stop":"1.1""#)]),
    );
    w.snaps(&[
        rows(&[row(5, "idle", r#","stop":"2.2""#)]),
        rows(&[row(5, "idle", r#","stop":"3.3""#)]),
    ]);
    let (lines, _) = w.run(0, &[]);
    let l = of(&lines, 5);
    assert_eq!(l.len(), 1, "{lines:?}");
    assert!(l[0].starts_with("T5 g1 claude working->idle ") && l[0].contains(" stop:2.2 "));
    let held = w.read("data/held");
    assert!(
        held.starts_with("5 1 again ")
            && held.contains(" working->idle ")
            && held.contains(" stop:3.3 "),
        "{held}"
    );

    let w = Watch::new();
    let no_task = |stop: &str| {
        format!(
            r#"{{"terminal":5,"generation":1,"agent":true,"program":"claude","state":"idle","name":"w","cwd":"/tmp/x","stop":"{stop}"}}"#
        )
    };
    w.put("data/last.json", &rows(&[no_task("1.1")]));
    w.snaps(&[rows(&[no_task("2.2")])]);
    let (lines, _) = w.run(0, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    assert!(w.read("data/held").starts_with("5 1 routine "));
    // A stop cleared by new work makes no line.
    let w = Watch::new();
    w.put(
        "data/last.json",
        &rows(&[row(5, "idle", r#","stop":"1.1""#)]),
    );
    w.snaps(&[rows(&[row(5, "idle", "")])]);
    let (lines, _) = w.run(0, &[]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
}

/// In waiting-human only a handled same stop rides; a new stop, no stop, qass still working and
/// a write since go on to the classes below it (long, or short after qass's write).
#[test]
fn a_waiting_human_repeat_rides_only_on_a_handled_stop() {
    let human = Repeat {
        stage: "waiting-human",
        ..Repeat::default()
    };
    let (_, quiet, held) = repeat(human);
    assert!(quiet.contains("ride: stop handled"), "{quiet}");
    assert!(held.starts_with("5 1 ride "), "{held}");
    for (case, r) in [
        (
            "a new stop",
            Repeat {
                said_stop: "90.1",
                ..human
            },
        ),
        (
            "no stop",
            Repeat {
                stop: "?",
                said_stop: "?",
                ..human
            },
        ),
        (
            "qass working",
            Repeat {
                qass: ("working", 500),
                ..human
            },
        ),
        (
            "written since",
            Repeat {
                write_at: Some(700),
                ..human
            },
        ),
    ] {
        let (_, quiet, held) = repeat(r);
        assert!(!quiet.contains("ride: stop handled"), "{case}: {quiet}");
        assert!(!held.starts_with("5 1 ride "), "{case}: {held}");
    }
}

/// With QASS_QUIET=0 nothing is held: a tab the owner is at goes out at once, its tag saying
/// until when.
#[test]
fn quiet_off_says_the_owner_at_the_tab_in_the_tag() {
    let w = Watch::new();
    let until = now() + 60;
    at_the_tab_once(&w, 5, until);
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[row(5, "idle", "")])]);
    let (lines, _) = w.run(0, &[("QASS_QUIET", "0")]);
    assert_eq!(
        lines,
        [format!(
            r#"T5 g1 claude working->idle "w" /tmp/x stop:? allowed:nothing:until-{until}@1000 task:12:implementing"#
        )]
    );
}

/// An agent row in task stage `stage` (or no task with "-"), with its stop when not "?".
fn staged(state: &str, stage: &str, stop: &str) -> String {
    let task = if stage == "-" {
        String::new()
    } else {
        format!(r#","task":{{"id":12,"stage":"{stage}","claimed":false}}"#)
    };
    let stop = if stop == "?" {
        String::new()
    } else {
        format!(r#","stop":"{stop}""#)
    };
    format!(
        r#"{{"terminal":5,"generation":1,"agent":true,"program":"claude","state":"{state}","name":"w","cwd":"/tmp/x"{task}{stop}}}"#
    )
}

/// A daemon that went away with an agent at work is said at once, as it was before the briefs.
#[test]
fn a_daemon_gone_is_said_in_quiet_mode() {
    let w = Watch::new();
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&["[]".into()]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(lines, ["daemon-gone"]);
    assert!(
        w.calls().is_empty(),
        "no brief for a line that is no agent's"
    );
}

/// A remote's link down and back up are said, with a held agent line riding along, which alone
/// gets a brief and a said record.
#[test]
fn a_link_down_and_up_are_said_with_held_agents() {
    let w = Watch::new();
    let line = r#"T7 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
    let (due, at) = (now() + 500, now() - 5);
    w.put("data/held", &format!("7 1 long {due} {at} {line}\n"));
    w.put("data/last.json", &rows(&[row(7, "idle", "")]));
    w.put("stub/remotes", "ubox\n");
    w.put(
        "stub/remote-snaps",
        &format!("{}\n", rows(&[row(2, "idle", "")])),
    );
    w.snaps(&[rows(&[row(7, "idle", "")])]);
    let (lines, _) = w.run(18, &[("REMOTE_HOLD", "0"), ("QASS_LINKDOWN", "1")]);
    let down = lines.iter().position(|l| l == "ubox/link-down");
    let up = lines.iter().position(|l| l == "ubox/link-up");
    assert!(down.is_some() && up > down, "{lines:?}");
    assert!(
        of(&lines, 7)[0].contains(" allowed:write:none@1000 "),
        "{lines:?}"
    );
    assert_eq!(w.calls(), ["7"]);
    let said = w.read("data/said");
    assert!(
        said.starts_with("7 1 idle ") && !said.contains("link"),
        "{said}"
    );
}

/// When every line that wakes is held again for a person at the tab, nothing goes out: a ride
/// and a long not yet due stay held, never a wake of their own.
#[test]
fn a_person_rehold_leaves_rides_and_longs_held() {
    let w = Watch::new();
    let (past, later) = (now() - 1, now() + 500);
    let until = now() + 100;
    let held =
        |t: u32| format!(r#"T{t} g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#);
    w.put(
        "data/held",
        &format!(
            "5 1 person {past} {past} {}\n7 1 ride {later} {past} {}\n8 1 long {later} {past} {}\n",
            held(5),
            held(7),
            held(8)
        ),
    );
    w.put(
        "stub/brief-5.json",
        &format!(
            r#"{{"allowed":null,"ending":"none","not_now":["write (a person is at this tab)"],"at":1000,"person_known":true,"person_until":{until}}}"#
        ),
    );
    let r = rows(&[row(5, "idle", ""), row(7, "idle", ""), row(8, "idle", "")]);
    w.put("data/last.json", &r);
    w.snaps(&[r]);
    let (lines, _) = w.run(12, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    let held = w.read("data/held");
    assert!(held.contains(&format!("5 1 person {until} ")), "{held}");
    assert!(
        held.contains("7 1 ride ") && held.contains("8 1 long "),
        "{held}"
    );
    assert!(w.read("data/said").is_empty());
}

/// A routine stop (no task) qass already handled rides as well, noted, rather than waking qass
/// at the end of the routine hold.
#[test]
fn a_handled_routine_stop_rides() {
    let w = Watch::new();
    let now = now();
    w.put(
        "data/said",
        &format!("5 1 idle - {} 100.1 {}\n", now - 2000, now - 1000),
    );
    let qass = qass_row("idle", now - 500);
    w.put(
        "data/last.json",
        &rows(&[staged("idle", "-", "100.1"), qass.clone()]),
    );
    w.snaps(&[
        rows(&[staged("working", "-", "100.1"), qass.clone()]),
        rows(&[staged("idle", "-", "100.1"), qass]),
    ]);
    let (lines, _) = w.run(0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(
        w.read("data/held").starts_with("5 1 ride "),
        "{}",
        w.read("data/held")
    );
    assert!(
        w.read("data/quiet.log")
            .contains(" ride: stop handled T5 g1 100.1 ")
    );
}

/// The said record keeps when a held line went out, not when it first came: a qass turn that
/// ended between the two does not make its repeat handled.
#[test]
fn a_held_delivery_records_its_print_time() {
    let w = Watch::new();
    let start = now();
    at_the_tab_once(&w, 5, start + 2);
    let qass = qass_row("idle", start + 1);
    w.put(
        "data/last.json",
        &rows(&[row(5, "working", r#","stop":"100.1""#), qass.clone()]),
    );
    w.snaps(&[
        rows(&[row(5, "idle", r#","stop":"100.1""#), qass.clone()]),
        "sleep 12".into(),
        rows(&[row(5, "working", r#","stop":"100.1""#), qass.clone()]),
        rows(&[row(5, "idle", r#","stop":"100.1""#), qass]),
    ]);
    // The repeat is the same rest again: held, and said on the tick once that hold is over.
    let (lines, _) = w.run(11, &[("QASS_QUIET_HOLD", "0")]);
    assert_eq!(of(&lines, 5).len(), 2, "{lines:?}");
    let quiet = w.read("data/quiet.log");
    assert!(!quiet.contains("ride: stop handled"), "{quiet}");
    // The repeat's note carries the first print's time: after qass's rest, not its arrival.
    let note = quiet
        .lines()
        .find(|l| l.contains(" print: T5 g1 100.1 repeat:yes "))
        .expect("the repeat's print note");
    assert!(note.contains(" handled:no "), "{note}");
    let printed: i64 = note
        .split_whitespace()
        .skip_while(|w| *w != "printed")
        .nth(1)
        .and_then(|w| w.parse().ok())
        .expect("a print time");
    assert!(printed > start + 5, "{note}");
}

/// A ride (a handled stop's repeat) and a long (a new stop waiting on the owner) put into a tab
/// the owner is at keep its person hold.
#[test]
fn a_ride_or_long_put_keeps_a_person_hold() {
    for (stage, said_stop) in [("implementing", "100.1"), ("waiting-human", "90.1")] {
        let w = Watch::new();
        let now = now();
        let until = now + 100;
        let line = r#"T5 g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#;
        w.put(
            "data/held",
            &format!("5 1 person {until} {} {line}\n", now - 50),
        );
        w.put(
            "data/said",
            &format!(
                "5 1 idle {stage} {} {said_stop} {}\n",
                now - 2000,
                now - 1000
            ),
        );
        let qass = qass_row("idle", now - 500);
        w.put(
            "data/last.json",
            &rows(&[staged("idle", stage, "100.1"), qass.clone()]),
        );
        w.snaps(&[
            rows(&[staged("working", stage, "100.1"), qass.clone()]),
            rows(&[staged("idle", stage, "100.1"), qass]),
        ]);
        let (lines, _) = w.run(0, &[]);
        assert!(of(&lines, 5).is_empty(), "{stage}: {lines:?}");
        let held = w.read("data/held");
        assert!(
            held.starts_with(&format!("5 1 person {until} {} ", now - 50)),
            "{stage}: {held}"
        );
    }
}

/// Terminal 5 at rest on stop `stop` with `n` things running in the background.
fn resting(stop: &str, n: u32) -> String {
    let bg = if n > 0 {
        format!(r#","background":{n}"#)
    } else {
        String::new()
    };
    row(5, "idle", &format!(r#","stop":"{stop}"{bg}"#))
}

/// Terminal 5's stop as said, `n` things still running in the background (`bg:<n>` above 0).
fn rest_line(stop: &str, n: u32) -> String {
    let bg = if n > 0 {
        format!(" bg:{n}")
    } else {
        String::new()
    };
    format!(
        r#"T5 g1 claude working->idle "w" /tmp/x stop:{stop}{bg} allowed:write:none@1000 task:12:implementing"#
    )
}

/// A worker at rest with work in the background wakes nobody; once none runs, the tick lets it
/// go and it is said once.
#[test]
fn a_rest_with_background_work_is_said_once_none_runs() {
    let w = Watch::new();
    w.snaps(&[rows(&[row(5, "working", "")]), rows(&[resting("1.1", 2)])]);
    let (lines, _) = w.run(0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(w.read("data/quiet.log").contains("bg: held 2"));
    w.snaps(&[rows(&[resting("1.1", 0)])]);
    let (lines, _) = w.run(11, &[]);
    assert_eq!(lines, [rest_line("1.1", 0)]);
    assert!(w.read("data/bghold").is_empty());
}

/// Fewer running than when the hold began is not news while some still run (2 to 1 woke qass
/// for nothing 80 times in two days); once none runs it is said, once.
#[test]
fn a_background_count_that_drops_is_said_once_none_runs() {
    let w = Watch::new();
    w.snaps(&[
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.1", 2)]),
        rows(&[resting("1.1", 1)]),
    ]);
    let (lines, _) = w.run(11, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(w.read("data/quiet.log").contains("bg: held 2"));
    assert!(w.read("data/bghold").starts_with("5 1 2 "));
    w.snaps(&[rows(&[resting("1.1", 0)])]);
    let (lines, _) = w.run(11, &[]);
    assert_eq!(lines, [rest_line("1.1", 0)]);
    assert!(w.read("data/bghold").is_empty());
}

/// A job that outlasts QASS_BG_LIMIT is said once on the tick, and not again on the next one.
#[test]
fn a_background_hold_past_its_limit_is_said_once() {
    let w = Watch::new();
    w.snaps(&[rows(&[row(5, "working", "")]), rows(&[resting("1.1", 2)])]);
    let (lines, _) = w.run(21, &[("QASS_BG_LIMIT", "2")]);
    assert_eq!(lines, [rest_line("1.1", 2)]);
    assert!(lines[0].contains(" bg:2 "), "{lines:?}");
    assert!(w.read("data/quiet.log").contains("bg: limit"));
    assert!(
        w.read("data/bghold").starts_with("5 1 2 ") && w.read("data/bghold").ends_with(" spent\n")
    );
}

/// A job that never ends (a dev server): past the limit the hold is spent, so each later stop
/// with as many running takes its usual class at once, with no second hold. qass wrote to the
/// agent, so that class is short for each.
#[test]
fn a_spent_hold_holds_no_later_stop() {
    let w = Watch::new();
    w.put(
        "data/prompted.log",
        &format!("{} {QASS} T5\n", now() + 3600),
    );
    w.snaps(&[
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.1", 1)]),
        "sleep 11".into(),
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.2", 1)]),
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.3", 1)]),
    ]);
    let (lines, _) = w.run(1, &[("QASS_BG_LIMIT", "2")]);
    assert_eq!(
        lines,
        [
            rest_line("1.1", 1),
            rest_line("1.2", 1),
            rest_line("1.3", 1)
        ]
    );
    assert_eq!(w.read("data/quiet.log").matches("bg: held").count(), 1);
    assert!(w.read("data/bghold").ends_with(" spent\n"));
}

/// A spent hold goes only once none run: a stop with one job left (a dev server and another job,
/// the other one ended) does not start a second 300 s hold at the stop after it.
#[test]
fn a_spent_hold_stays_while_some_job_runs() {
    let w = Watch::new();
    w.put(
        "data/prompted.log",
        &format!("{} {QASS} T5\n", now() + 3600),
    );
    w.snaps(&[
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.1", 2)]),
        "sleep 11".into(),
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.2", 1)]),
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.3", 1)]),
    ]);
    let (lines, _) = w.run(1, &[("QASS_BG_LIMIT", "2")]);
    assert_eq!(
        lines,
        [
            rest_line("1.1", 2),
            rest_line("1.2", 1),
            rest_line("1.3", 1)
        ]
    );
    assert_eq!(w.read("data/quiet.log").matches("bg: held").count(), 1);
    assert!(
        w.read("data/bghold").starts_with("5 1 2 ") && w.read("data/bghold").ends_with(" spent\n")
    );
}

/// A stop with no job left ends the hold and takes its usual class at once (not through the tick).
#[test]
fn a_stop_with_no_job_left_ends_the_hold() {
    let w = Watch::new();
    w.put(
        "data/prompted.log",
        &format!("{} {QASS} T5\n", now() + 3600),
    );
    w.snaps(&[
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.1", 2)]),
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.2", 0)]),
    ]);
    let (lines, _) = w.run(1, &[]);
    assert_eq!(lines, [rest_line("1.2", 0)]);
    assert!(w.read("data/bghold").is_empty());
}

/// A job that ends wakes the agent, which works and stops again: with the settle a real watcher
/// has, the drop the tick let go and that stop are one line, not two.
#[test]
fn one_job_end_is_one_line_with_the_settle() {
    let w = Watch::new();
    w.snaps(&[
        rows(&[row(5, "working", "")]),
        rows(&[resting("1.1", 2)]),
        rows(&[resting("1.1", 0)]),
        "sleep 11".into(),
        rows(&[row(5, "working", "")]),
        "sleep 1".into(),
        rows(&[resting("1.2", 0)]),
    ]);
    let (lines, _) = w.run(30, &[("QASS_SETTLE", "20")]);
    assert_eq!(lines, [rest_line("1.2", 0)]);
    assert!(w.read("data/quiet.log").contains("bg: let go"));
}

/// Terminal `t` at rest on a task in `stage`, claimed or not, with two jobs running.
fn task_row(t: u32, stage: &str, claimed: bool) -> String {
    format!(
        r#"{{"terminal":{t},"generation":1,"agent":true,"program":"claude","state":"idle","name":"w","cwd":"/tmp/x","task":{{"id":12,"stage":"{stage}","claimed":{claimed}}},"stop":"1.1","background":2}}"#
    )
}

/// What is said at once stays so with work in the background (a block, a failure), and a repeat
/// on a task waiting on the owner or claimed done is never held for it.
#[test]
fn urgent_waiting_and_claimed_rows_are_never_background_held() {
    let w = Watch::new();
    let bg = r#","stop":"1.1","background":2"#;
    let at = now() - 60;
    w.put(
        "data/said",
        &format!(
            "7 1 idle waiting-human {at} 1.0 {at}\n8 1 idle implementing:claimed {at} 1.0 {at}\n"
        ),
    );
    let working: Vec<String> = [5, 6, 7, 8]
        .iter()
        .map(|t| row(*t, "working", ""))
        .collect();
    w.put("data/last.json", &rows(&working));
    w.snaps(&[rows(&[
        row(5, "blocked", bg),
        row(6, "failed", bg),
        task_row(7, "waiting-human", false),
        task_row(8, "implementing", true),
    ])]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(of(&lines, 5).len(), 1, "{lines:?}");
    assert_eq!(of(&lines, 6).len(), 1, "{lines:?}");
    assert!(
        w.read("data/bghold").is_empty(),
        "{}",
        w.read("data/bghold")
    );
}

/// The hold and its start outlive a restart of the watcher, and a new stop keeps that start.
#[test]
fn a_background_hold_outlives_a_restart() {
    let w = Watch::new();
    w.snaps(&[rows(&[row(5, "working", "")]), rows(&[resting("1.1", 2)])]);
    let (lines, _) = w.run(0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    std::thread::sleep(Duration::from_secs(3));
    w.snaps(&[rows(&[resting("1.2", 2)])]);
    let (lines, _) = w.run(11, &[("QASS_BG_LIMIT", "3")]);
    assert_eq!(lines, [rest_line("1.2", 2)]);
}

/// A worker another agent drives (routine before this) is held too, and said when its job ends.
#[test]
fn a_driven_worker_with_background_work_is_held_and_said() {
    let w = Watch::new();
    w.put("data/prompted.log", &format!("{} 8 T5\n", now()));
    let other = row(8, "working", "");
    w.snaps(&[
        rows(&[row(5, "working", ""), other.clone()]),
        rows(&[resting("1.1", 2), other.clone()]),
        rows(&[resting("1.1", 0), other]),
    ]);
    let (lines, _) = w.run(11, &[]);
    assert_eq!(of(&lines, 5), [&rest_line("1.1", 0)]);
    assert!(w.read("data/quiet.log").contains("bg: held 2"));
}

/// A person hold that runs out while the job runs says nothing: the hold took its line, and its
/// release meets the brief again.
#[test]
fn a_person_hold_gives_way_to_the_background_hold() {
    let w = Watch::new();
    let line = r#"T5 g1 claude working->idle "w" /tmp/x stop:1.0 task:12:implementing"#;
    w.put(
        "data/held",
        &format!("5 1 person {} {} {line}\n", now() + 3, now() - 5),
    );
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[resting("1.1", 2)])]);
    let (lines, _) = w.run(11, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(
        !w.read("data/held").contains("5 1 "),
        "{}",
        w.read("data/held")
    );
    assert!(w.read("data/bghold").starts_with("5 1 2 "));
}

/// A remote worker is held in its own file and said with its machine's name; a resume (the
/// owner turned watching on again) drops every hold.
#[test]
fn a_remote_background_hold_and_a_resume() {
    let w = Watch::new();
    w.put("stub/remotes", "ubox\n");
    let remote = |state: &str, extra: &str| row(2, state, extra);
    w.put(
        "stub/remote-snaps",
        &format!(
            "{}\n{}\nsleep 1\n{}\n",
            rows(&[remote("working", "")]),
            rows(&[remote("idle", r#","stop":"1.1","background":2"#)]),
            rows(&[remote("idle", r#","stop":"1.1""#)])
        ),
    );
    let local = rows(&[row(5, "working", "")]);
    w.put("data/last.json", &local);
    w.snaps(std::slice::from_ref(&local));
    let (lines, _) = w.run(11, &[("REMOTE_HOLD", "20")]);
    let ubox: Vec<&String> = lines.iter().filter(|l| l.starts_with("ubox/T2 ")).collect();
    assert_eq!(ubox.len(), 1, "{lines:?}");
    assert!(w.read("data/quiet.log").contains("bg: held 2"));
    w.put("data/bghold", &format!("5 1 2 {} working\n", now()));
    w.put("data/bghold-ubox", &format!("2 1 2 {} working\n", now()));
    w.put("data/watch", "resume 77\n");
    w.put("stub/remotes", "");
    w.snaps(&[local]);
    let (lines, _) = w.run(0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(!w.path("data/bghold").exists() && !w.path("data/bghold-ubox").exists());
}

/// Terminal 5 said last at rest in `said_stage` (none: never said), qass's write to it `write_ago`
/// seconds ago (none: no record), then a stream of `snaps`. Its lines and its data folder.
fn rest_again(
    said_stage: Option<&str>,
    write_ago: Option<i64>,
    snaps: &[String],
    hold: u32,
    env: &[(&str, &str)],
) -> (Vec<String>, Watch) {
    let w = Watch::new();
    let now = now();
    if let Some(stage) = said_stage {
        w.put(
            "data/said",
            &format!("5 1 idle {stage} {} 90.1 {}\n", now - 2000, now - 1000),
        );
    }
    if let Some(ago) = write_ago {
        w.put("data/prompted.log", &format!("{} {QASS} T5\n", now - ago));
    }
    w.put(
        "data/last.json",
        &rows(&[staged("working", "implementing", "?")]),
    );
    w.snaps(snaps);
    let (lines, _) = w.run(hold, env);
    (lines, w)
}

/// The rest of terminal 5 on stop `stop`, task stage `stage`, as said.
fn staged_line(stage: &str, stop: &str) -> String {
    format!(
        r#"T5 g1 claude working->idle "w" /tmp/x stop:{stop} allowed:write:none@1000 task:12:{stage}"#
    )
}

/// A first stop on an open task, one in another stage than the line said last, and one after a
/// write from qass since that line, take the short hold: due with the settle, then one line.
#[test]
fn a_first_or_new_rest_on_a_task_is_short() {
    let idle = [staged("idle", "implementing", "100.1")];
    for (case, said, write) in [
        ("first", None, None),
        ("another stage", Some("investigating"), None),
        ("written since", Some("implementing"), Some(700)),
    ] {
        let snaps = [rows(&idle)];
        let (lines, w) = rest_again(said, write, &snaps, 0, &[("QASS_SETTLE", "20")]);
        assert!(lines.is_empty(), "{case}: {lines:?}");
        let held = w.read("data/held");
        assert!(held.starts_with("5 1 short "), "{case}: {held}");
        let quiet = w.read("data/quiet.log");
        assert!(
            !quiet.contains("long: ") && !quiet.contains("again: "),
            "{case}: {quiet}"
        );
        let (lines, _) = rest_again(said, write, &snaps, 11, &[("QASS_SETTLE", "1")]);
        assert_eq!(lines, [staged_line("implementing", "100.1")], "{case}");
    }
}

/// The same rest again (generation, state and stage of the line said last, nothing from qass
/// since) is held `again`, and dropped on the snapshot that shows the agent working, long before
/// its hold is over: no recheck, no stale note.
#[test]
fn the_same_rest_again_is_held_and_dropped_when_the_agent_works() {
    let snaps = [rows(&[staged("idle", "implementing", "100.1")])];
    let (lines, w) = rest_again(Some("implementing"), None, &snaps, 0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(w.read("data/held").starts_with("5 1 again "));
    assert!(w.read("data/quiet.log").contains(" again: held T5 g1 "));

    let snaps = [
        rows(&[staged("idle", "implementing", "100.1")]),
        rows(&[staged("working", "implementing", "?")]),
    ];
    let (lines, w) = rest_again(Some("implementing"), None, &snaps, 0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    let quiet = w.read("data/quiet.log");
    assert!(
        quiet.contains(" again: dropped at work T5 g1 claude working->idle "),
        "{quiet}"
    );
    assert!(!quiet.contains(" stale "), "{quiet}");
    assert!(w.read("data/held").is_empty());
}

/// An `again` line never rides along: another agent's line said at once (a block) or short (a
/// first stop on its task) goes out alone, and the rest stays held.
#[test]
fn a_same_rest_again_never_rides_along() {
    for (case, other) in [("blocked", "blocked"), ("short", "idle")] {
        let w = Watch::new();
        let now = now();
        w.put(
            "data/said",
            &format!("5 1 idle implementing {} 90.1 {}\n", now - 2000, now - 1000),
        );
        w.put(
            "data/last.json",
            &rows(&[
                staged("working", "implementing", "?"),
                row(6, "working", ""),
            ]),
        );
        w.snaps(&[
            rows(&[
                staged("idle", "implementing", "100.1"),
                row(6, "working", ""),
            ]),
            rows(&[staged("idle", "implementing", "100.1"), row(6, other, "")]),
        ]);
        let (lines, _) = w.run(0, &[]);
        assert_eq!(of(&lines, 6).len(), 1, "{case}: {lines:?}");
        assert!(of(&lines, 5).is_empty(), "{case}: {lines:?}");
        assert!(w.read("data/held").starts_with("5 1 again "), "{case}");
    }
}

/// The same rest again with the agent still at rest once the long hold is over: one line then.
#[test]
fn the_same_rest_again_is_said_once_the_long_hold_ends() {
    let snaps = [rows(&[staged("idle", "implementing", "100.1")])];
    let (lines, w) = rest_again(
        Some("implementing"),
        None,
        &snaps,
        11,
        &[("QASS_QUIET_HOLD", "5")],
    );
    assert_eq!(lines, [staged_line("implementing", "100.1")]);
    assert!(w.read("data/held").is_empty());
}

/// A rest qass already had and handled (the generation, state and stage of the line said last,
/// qass at rest since that line went out, no write to the agent since, no card of the agent's
/// opened or closed since) stays quiet when its hold ends, noted, and its said record stays: an
/// `again` hold and a waiting-human long hold alike, and after another agent's write (its driver
/// follows it). A card opened since (its question), one answered since (the owner's answer from
/// the inbox), a write from qass since and qass not yet at rest since each say it.
#[test]
fn a_handled_same_rest_stays_quiet_unless_something_changed() {
    let card = |opened: i64, closed: Option<i64>| {
        let (status, closed) = closed.map_or(("open", "null".into()), |ago| {
            ("answered", (now() - ago).to_string())
        });
        format!(
            r#"{{"live":[],"ended":[{{"card":"Q77","agent":"T5","terminal":5,"status":"{status}","opened_at":{},"closed_at":{closed}}}]}}"#,
            now() - opened
        )
    };
    let cases = [
        ("handled", "implementing", "idle", None, None, false),
        (
            "waiting-human handled",
            "waiting-human",
            "idle",
            None,
            None,
            false,
        ),
        (
            "a card done before the print",
            "implementing",
            "idle",
            Some(card(1500, Some(1200))),
            None,
            false,
        ),
        (
            "a card since the print",
            "implementing",
            "idle",
            Some(card(600, None)),
            None,
            true,
        ),
        (
            "a card answered since the print",
            "waiting-human",
            "idle",
            Some(card(1500, Some(600))),
            None,
            true,
        ),
        (
            "written since",
            "implementing",
            "idle",
            None,
            Some((QASS, 700)),
            true,
        ),
        (
            "another agent wrote since",
            "implementing",
            "idle",
            None,
            Some((8, 700)),
            false,
        ),
        (
            "qass still working",
            "implementing",
            "working",
            None,
            None,
            true,
        ),
    ];
    std::thread::scope(|scope| {
        for (case, stage, qass, asks, write, said) in cases {
            scope.spawn(move || {
                let w = Watch::new();
                let now = now();
                let record = format!("5 1 idle {stage} {} 90.1 {}\n", now - 2000, now - 1000);
                w.put("data/said", &record);
                if let Some(asks) = asks {
                    w.put("stub/asks.json", &asks);
                }
                if let Some((from, ago)) = write {
                    w.put("data/prompted.log", &format!("{} {from} T5\n", now - ago));
                }
                // qass rested after the line went out (1000 s ago), or works still.
                let qass = qass_row(qass, now - 500);
                w.put(
                    "data/last.json",
                    &rows(&[staged("working", stage, "?"), qass.clone()]),
                );
                w.snaps(&[rows(&[staged("idle", stage, "100.1"), qass])]);
                let (lines, _) = w.run(11, &[("QASS_QUIET_HOLD", "5")]);
                let quiet = w.read("data/quiet.log");
                if said {
                    assert_eq!(of(&lines, 5), [&staged_line(stage, "100.1")], "{case}");
                    assert!(!quiet.contains(" same: quiet "), "{case}: {quiet}");
                } else {
                    assert!(of(&lines, 5).is_empty(), "{case}: {lines:?}");
                    assert!(
                        quiet.contains(" same: quiet T5 g1 claude working->idle "),
                        "{case}: {quiet}"
                    );
                    assert!(w.read("data/held").is_empty(), "{case}");
                    assert_eq!(w.read("data/said"), record, "{case}");
                }
            });
        }
    });
}

/// A remote agent's rest qass already had and handled stays quiet when its `again` hold ends, as a
/// local one does: its said record in `said-ubox`, qass at rest since that print, nothing written
/// to `ubox/T2` since, no card of it on the remote's list or on this Mac's. A write from qass, a
/// card on the remote opened since, one of this Mac's about it answered since, a remote list that
/// cannot be read and qass not yet at rest each say it.
#[test]
fn a_handled_remote_rest_stays_quiet_unless_something_changed() {
    let asks = |card: &str, agent: &str, closed: bool| {
        let (status, at) = if closed {
            ("answered", (now() - 600).to_string())
        } else {
            ("open", "null".into())
        };
        format!(
            r#"{{"live":[],"ended":[{{"card":"{card}","agent":"{agent}","status":"{status}","opened_at":{},"closed_at":{at}}}]}}"#,
            now() - 700
        )
    };
    let cases = [
        ("handled", "idle", None, None, None, false),
        ("written since", "idle", Some(700), None, None, true),
        (
            "a card on the remote since",
            "idle",
            None,
            Some(asks("Q3", "T2", false)),
            None,
            true,
        ),
        (
            "a card here answered since",
            "idle",
            None,
            None,
            Some(asks("E4", "ubox/T2", true)),
            true,
        ),
        (
            "the remote list unreadable",
            "idle",
            None,
            Some("not json".into()),
            None,
            true,
        ),
        ("qass still working", "working", None, None, None, true),
    ];
    std::thread::scope(|scope| {
        for (case, qass, write, remote_asks, local_asks, said) in cases {
            scope.spawn(move || {
                let w = Watch::new();
                let now = now();
                let record = format!("2 1 idle implementing {} 90.1 {}\n", now - 2000, now - 1000);
                w.put("data/said-ubox", &record);
                if let Some(ago) = write {
                    w.put(
                        "data/prompted.log",
                        &format!("{} {QASS} ubox/T2\n", now - ago),
                    );
                }
                if let Some(a) = remote_asks {
                    w.put("stub/remote-asks.json", &a);
                }
                if let Some(a) = local_asks {
                    w.put("stub/asks.json", &a);
                }
                w.put("stub/remotes", "ubox\n");
                w.put("data/last-ubox.json", &rows(&[row(2, "working", "")]));
                w.put(
                    "stub/remote-snaps",
                    &format!("{}\n", rows(&[row(2, "idle", r#","stop":"100.1""#)])),
                );
                // qass rested after the line went out (1000 s ago), or works still.
                let qass = qass_row(qass, now - 500);
                w.put("data/last.json", &rows(std::slice::from_ref(&qass)));
                w.snaps(&[rows(&[qass])]);
                let (lines, _) = w.run(12, &[("QASS_QUIET_HOLD", "5"), ("REMOTE_HOLD", "20")]);
                let quiet = w.read("data/quiet.log");
                let out: Vec<_> = lines.iter().filter(|l| l.starts_with("ubox/T2 ")).collect();
                if said {
                    assert_eq!(out.len(), 1, "{case}: {lines:?}");
                    assert!(
                        out[0].starts_with("ubox/T2 g1 claude working->idle ")
                            && out[0].contains(" stop:100.1 "),
                        "{case}: {lines:?}"
                    );
                    assert!(!quiet.contains(" same: quiet "), "{case}: {quiet}");
                } else {
                    assert!(out.is_empty(), "{case}: {lines:?}");
                    assert!(
                        quiet.contains(" same: quiet ubox/T2 g1 claude working->idle "),
                        "{case}: {quiet}"
                    );
                    assert!(w.read("data/held-ubox").is_empty(), "{case}");
                    assert_eq!(w.read("data/said-ubox"), record, "{case}");
                }
            });
        }
    });
}

/// A handled same rest whose tab the owner is at now is held for him, never kept quiet: he may
/// type to it.
#[test]
fn a_handled_same_rest_with_the_owner_at_the_tab_is_held_for_him() {
    let w = Watch::new();
    let now = now();
    w.put(
        "data/said",
        &format!("5 1 idle implementing {} 90.1 {}\n", now - 2000, now - 1000),
    );
    w.put(
        "stub/brief-5.json",
        &format!(
            r#"{{"allowed":"write (ending none)","ending":"none","not_now":[],"at":1000,"person_known":true,"person_until":{},"last_typed_by":"owner"}}"#,
            now + 300
        ),
    );
    let qass = qass_row("idle", now - 500);
    w.put(
        "data/last.json",
        &rows(&[staged("working", "implementing", "?"), qass.clone()]),
    );
    w.snaps(&[rows(&[staged("idle", "implementing", "100.1"), qass])]);
    let (lines, _) = w.run(11, &[("QASS_QUIET_HOLD", "5")]);
    assert!(of(&lines, 5).is_empty(), "{lines:?}");
    let quiet = w.read("data/quiet.log");
    assert!(!quiet.contains(" same: quiet "), "{quiet}");
    assert!(quiet.contains(" person: T5 until "), "{quiet}");
    assert!(w.read("data/held").starts_with("5 1 person "));
}

/// The rest said last printed over an hour ago: a stop in the same stage is short again, so a
/// worker that keeps waking and stopping is said at least once an hour.
#[test]
fn the_same_rest_an_hour_on_is_short() {
    let w = Watch::new();
    let now = now();
    w.put(
        "data/said",
        &format!("5 1 idle implementing {} 90.1 {}\n", now - 5000, now - 4000),
    );
    w.put(
        "data/last.json",
        &rows(&[staged("working", "implementing", "?")]),
    );
    w.snaps(&[rows(&[staged("idle", "implementing", "100.1")])]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(lines, [staged_line("implementing", "100.1")]);
    assert!(!w.read("data/quiet.log").contains("again: "));
}

/// Terminal 5's `again` entry in the held file: "<due> <arrival> <line>".
fn again_entry(w: &Watch) -> (i64, i64, String) {
    let held = w.read("data/held");
    let mut f = held.trim_end().splitn(6, ' ');
    assert_eq!(
        (f.next(), f.next(), f.next()),
        (Some("5"), Some("1"), Some("again")),
        "{held}"
    );
    let due = f.next().and_then(|x| x.parse().ok()).expect("a due");
    let arr = f.next().and_then(|x| x.parse().ok()).expect("an arrival");
    (due, arr, f.next().unwrap_or_default().to_string())
}

/// A new stop of the same rest again, idle to idle with no working snapshot seen, starts its hold
/// over from now (the first arrival stands), within one run and across a restart of the watcher.
#[test]
fn a_new_stop_starts_the_again_hold_over() {
    let snaps = [
        rows(&[staged("idle", "implementing", "100.1")]),
        "sleep 3".into(),
        rows(&[staged("idle", "implementing", "100.2")]),
    ];
    let (lines, w) = rest_again(Some("implementing"), None, &snaps, 0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    let (due, arr, line) = again_entry(&w);
    assert!(line.contains(" stop:100.2 "), "{line}");
    assert!(due - arr >= 602, "due {due}, first arrival {arr}");

    // A watcher that starts on a held `again` line near its due, and a new stop.
    let w = Watch::new();
    let now = now();
    w.put(
        "data/said",
        &format!("5 1 idle implementing {} 90.1 {}\n", now - 2000, now - 1000),
    );
    let old = r#"T5 g1 claude working->idle "w" /tmp/x stop:100.1 task:12:implementing"#;
    w.put(
        "data/held",
        &format!("5 1 again {} {} {old}\n", now + 5, now - 595),
    );
    w.put(
        "data/last.json",
        &rows(&[staged("idle", "implementing", "100.1")]),
    );
    w.snaps(&[rows(&[staged("idle", "implementing", "100.2")])]);
    let (lines, _) = w.run(0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    let (due, arr, line) = again_entry(&w);
    assert!(line.contains(" stop:100.2 "), "{line}");
    assert_eq!(arr, now - 595);
    assert!(due >= now + 599, "due {due}, now {now}");
}

/// A background hold let go, on its job's end or at its limit, of the rest said last again is
/// held `again`, not said; with no said record it is said as before.
#[test]
fn a_background_hold_let_go_on_the_same_rest_is_held_again() {
    for (case, snaps, env) in [
        (
            "job end",
            vec![
                rows(&[row(5, "working", "")]),
                rows(&[resting("1.1", 2)]),
                rows(&[resting("1.1", 0)]),
            ],
            vec![],
        ),
        (
            "limit",
            vec![rows(&[row(5, "working", "")]), rows(&[resting("1.1", 2)])],
            vec![("QASS_BG_LIMIT", "2")],
        ),
    ] {
        for said in [true, false] {
            let w = Watch::new();
            let now = now();
            if said {
                w.put(
                    "data/said",
                    &format!("5 1 idle implementing {} 90.1 {}\n", now - 2000, now - 1000),
                );
            }
            w.snaps(&snaps);
            let (lines, _) = w.run(11, &env);
            let quiet = w.read("data/quiet.log");
            assert!(
                quiet.contains(if case == "limit" {
                    "bg: limit"
                } else {
                    "bg: let go"
                }),
                "{case}: {quiet}"
            );
            if said {
                assert!(lines.is_empty(), "{case}: {lines:?}");
                assert!(quiet.contains(" again: held T5 g1 "), "{case}: {quiet}");
                let (_, _, line) = again_entry(&w);
                assert!(line.contains(" stop:1.1"), "{case}: {line}");
            } else {
                assert_eq!(of(&lines, 5).len(), 1, "{case}: {lines:?}");
                assert!(!quiet.contains("again: "), "{case}: {quiet}");
            }
        }
    }
}

/// One block where the first held line is said and the second goes to a person hold: putting the
/// person hold leaves the said line as it was, so the said record names the first agent, its held
/// entry goes, and the second keeps its person entry.
#[test]
fn a_person_hold_in_a_block_keeps_the_line_said_before_it() {
    let w = Watch::new();
    let now = now();
    let until = now + 300;
    at_the_tab_once(&w, 6, until);
    let line =
        |t: u32| format!(r#"T{t} g1 claude working->idle "w" /tmp/x stop:? task:12:implementing"#);
    w.put(
        "data/held",
        &format!(
            "5 1 short {p} {p} {}\n6 1 short {p} {p} {}\n",
            line(5),
            line(6),
            p = now - 1
        ),
    );
    let idle = rows(&[row(5, "idle", ""), row(6, "idle", "")]);
    w.put("data/last.json", &idle);
    w.snaps(&[idle]);
    let (lines, _) = w.run(12, &[]);
    assert_eq!(of(&lines, 5).len(), 1, "{lines:?}");
    assert!(of(&lines, 6).is_empty(), "{lines:?}");
    let said = w.read("data/said");
    assert!(said.starts_with("5 1 idle implementing "), "{said}");
    assert!(!said.contains("\n6 ") && !said.starts_with("6 "), "{said}");
    let held = w.read("data/held");
    assert!(held.starts_with(&format!("6 1 person {until} ")), "{held}");
    assert!(!held.lines().any(|l| l.starts_with("5 ")), "{held}");
}

/// A remote worker's same rest again is held `again` in its machine's file, as on this Mac; one
/// after a write from qass to it (on.sh's `ubox/T5` record) is short.
#[test]
fn a_remote_same_rest_again_is_held_again() {
    for (case, write, class) in [
        ("same rest", false, "again"),
        ("written since", true, "short"),
    ] {
        let w = Watch::new();
        let now = now();
        w.put("stub/remotes", "ubox\n");
        w.put(
            "data/said-ubox",
            &format!("5 1 idle implementing {} 90.1 {}\n", now - 2000, now - 1000),
        );
        if write {
            w.put(
                "data/prompted.log",
                &format!("{} {QASS} ubox/T5\n", now - 700),
            );
        }
        w.put(
            "data/last-ubox.json",
            &rows(&[staged("working", "implementing", "?")]),
        );
        w.put(
            "stub/remote-snaps",
            &format!("{}\n", rows(&[staged("idle", "implementing", "100.1")])),
        );
        let local = rows(&[row(7, "working", "")]);
        w.put("data/last.json", &local);
        w.snaps(&[local]);
        let (lines, _) = w.run(3, &[("REMOTE_HOLD", "5"), ("QASS_SETTLE", "60")]);
        assert!(lines.is_empty(), "{case}: {lines:?}");
        let held = w.read("data/held-ubox");
        assert!(held.starts_with(&format!("5 1 {class} ")), "{case}: {held}");
        let quiet = w.read("data/quiet.log");
        assert_eq!(
            quiet.contains(" again: held ubox/T5 g1 "),
            class == "again",
            "{case}: {quiet}"
        );
    }
}

/// The `again` hold doubles for each time the rest was said in a row (the said line's run), at
/// most an hour: none or 0 gives 600 s, then 1200, 2400, 3600, and 3600 past that.
#[test]
fn the_again_hold_doubles_with_the_run_up_to_an_hour() {
    for (run, hold) in [
        ("", 600),
        (" 0", 600),
        (" 1", 1200),
        (" 2", 2400),
        (" 3", 3600),
        (" 7", 3600),
    ] {
        let w = Watch::new();
        let now = now();
        w.put(
            "data/said",
            &format!(
                "5 1 idle implementing {} 90.1 {}{run}\n",
                now - 2000,
                now - 1000
            ),
        );
        w.put(
            "data/last.json",
            &rows(&[staged("working", "implementing", "?")]),
        );
        w.snaps(&[rows(&[staged("idle", "implementing", "100.1")])]);
        let (lines, _) = w.run(0, &[]);
        assert!(lines.is_empty(), "run{run}: {lines:?}");
        let (due, arr, _) = again_entry(&w);
        assert!(
            (hold..hold + 3).contains(&(due - arr)),
            "run{run}: due {due}, arrival {arr}"
        );
    }
}

/// The run of a said record, its eighth field ("<t> <gen> <state> <stage> <arrival> <stop>
/// <printed> <run> <seal>").
fn run_of(said: &str) -> &str {
    said.split_whitespace().nth(7).unwrap_or("")
}

/// Saying the rest said last again counts one more in its run; after a write from qass, or for
/// another rest, the run is 0.
#[test]
fn saying_the_same_rest_again_counts_its_run() {
    let snaps = [rows(&[staged("idle", "implementing", "100.1")])];
    let env = [("QASS_QUIET_HOLD", "5")];
    let (lines, w) = rest_again(Some("implementing"), None, &snaps, 11, &env);
    assert_eq!(lines, [staged_line("implementing", "100.1")]);
    assert!(
        run_of(&w.read("data/said")) == "1",
        "{}",
        w.read("data/said")
    );

    let (lines, w) = rest_again(Some("implementing"), Some(1500), &snaps, 0, &[]);
    assert_eq!(lines, [staged_line("implementing", "100.1")]);
    assert!(
        run_of(&w.read("data/said")) == "0",
        "{}",
        w.read("data/said")
    );

    let (lines, w) = rest_again(Some("investigating"), None, &snaps, 0, &[]);
    assert_eq!(lines, [staged_line("implementing", "100.1")]);
    assert!(
        run_of(&w.read("data/said")) == "0",
        "{}",
        w.read("data/said")
    );
}

/// The backoff caps at an hour whatever QASS_QUIET_HOLD is under it, and at QASS_QUIET_HOLD over
/// it; an `again` line over a held ride keeps its own backoff, not the ride's earlier due.
#[test]
fn the_again_backoff_caps_and_outlasts_a_held_ride() {
    let w = Watch::new();
    let now = now();
    w.put(
        "data/said",
        &format!(
            "5 1 idle implementing {} 90.1 {} 3\n",
            now - 2000,
            now - 1000
        ),
    );
    w.put(
        "data/last.json",
        &rows(&[staged("working", "implementing", "?")]),
    );
    w.snaps(&[rows(&[staged("idle", "implementing", "100.1")])]);
    let (_, _) = w.run(0, &[("QASS_QUIET_HOLD", "4000")]);
    let (due, arr, _) = again_entry(&w);
    assert!(
        (4000..4003).contains(&(due - arr)),
        "due {due}, arrival {arr}"
    );

    let w = Watch::new();
    w.put(
        "data/said",
        &format!(
            "5 1 idle implementing {} 90.1 {} 3\n",
            now - 2000,
            now - 1000
        ),
    );
    let ride = r#"T5 g1 claude idle->sleeping "w" /tmp/x stop:? task:12:implementing"#;
    w.put(
        "data/held",
        &format!("5 1 ride {} {} {ride}\n", now + 500, now - 100),
    );
    w.put(
        "data/last.json",
        &rows(&[staged("working", "implementing", "?")]),
    );
    w.snaps(&[rows(&[staged("idle", "implementing", "100.1")])]);
    let (lines, _) = w.run(0, &[]);
    assert!(lines.is_empty(), "{lines:?}");
    let (due, _, _) = again_entry(&w);
    assert!(due >= now + 3600, "due {due}, now {now}");
}

/// An agent killed in its live tab leaves a shell whose row says `exited`: one line, said at
/// once (not `closed`, not held), and the same row in the next snapshot says nothing more.
#[test]
fn a_killed_agent_is_said_once_as_exited() {
    let w = Watch::new();
    let dead = r#"{"terminal":5,"generation":1,"agent":false,"program":"zsh","state":"unknown","name":"w","cwd":"/tmp/x","exited":{"program":"claude","at":1}}"#;
    w.put("data/last.json", &rows(&[row(5, "working", "")]));
    w.snaps(&[rows(&[dead.into()]), rows(&[dead.into()])]);
    let (lines, _) = w.run(0, &[]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with(r#"T5 g1 claude working->exited "w" /tmp/x "#),
        "{lines:?}"
    );
}

/// A row recorded on 2026-12-16 (names and folders left out), resting since `active`: nine
/// things in the background, three of them sub-agents.
fn t1363(active: i64) -> String {
    format!(
        r#"{{"terminal":1363,"name":"w","program":"claude","state":"idle","agent":true,"generation":4,"source":"Hook","last_active_at_unix":{active},"stop":"1797375097.462","status":"working","cwd":"/tmp/x","background":9,"subagents":3,"task":{{"id":1247,"stage":"implementing"}}}}"#
    )
}

/// Another row recorded that night, idle since `active` with nothing running.
fn t1243(active: i64) -> String {
    format!(
        r#"{{"terminal":1243,"name":null,"agent_title":"w","program":"claude","state":"idle","agent":true,"generation":5,"source":"ScreenHeuristic","last_active_at_unix":{active},"stop":"1797359594.173","status":"idle","cwd":"/tmp/x","task":{{"id":1191,"stage":"implementing"}}}}"#
    )
}

/// The brief of a stale look: `asks_him`, and shells as (pid, age, wait loop).
fn stale_brief(asks: bool, shells: &[(u32, i64, bool)]) -> String {
    let shells: Vec<String> = shells
        .iter()
        .map(|(pid, age, waits)| {
            format!(r#"{{"pid":{pid},"age":{age},"waits":{waits},"command":"x"}}"#)
        })
        .collect();
    format!(
        r#"{},"asks_him":{asks},"shells":[{}]}}"#,
        ALLOWED.trim_end_matches('}'),
        shells.join(",")
    )
}

/// A watcher whose rows are `now` already: no change to say, only what the stale look finds.
fn stale_watch(now: &[String]) -> Watch {
    let w = Watch::new();
    w.put("data/last.json", &rows(now));
    w.snaps(&[rows(now)]);
    w
}

/// A stale look on every 10 s tick.
const STALE: [(&str, &str); 1] = [("QASS_STALE_EVERY", "1")];

/// T1363's four `until gh run list ... grep -q "<sha> completed"` loops ran 26 to 43 hours for a
/// commit its branch had left behind (the ages measured that night; the pids are made up). The
/// look says them once, not on the next look, and again once the oldest is twice as old.
#[test]
fn old_wait_loops_are_said_then_again_at_twice_their_age() {
    let w = stale_watch(&[t1363(now() - 60)]);
    let loops = [
        (40001, 154_800, true),
        (40002, 140_400, true),
        (40003, 115_200, true),
        (40004, 93_600, true),
        (40005, 600, true),
    ];
    w.put("stub/brief-1363.json", &stale_brief(false, &loops));
    let (lines, _) = w.run(11, &STALE);
    assert_eq!(
        lines,
        [
            r#"T1363 g4 claude bgold->idle "w" /tmp/x stop:1797375097.462 bg:9 bgold:43h pids:40001,40002,40003,40004 allowed:write:none@1000 task:1247:implementing"#
        ]
    );
    let (lines, _) = w.run(21, &STALE);
    assert!(lines.is_empty(), "said twice: {lines:?}");
    let older = [(40001, 309_600, true), (40002, 150_000, true)];
    w.put("stub/brief-1363.json", &stale_brief(false, &older));
    let (lines, _) = w.run(11, &STALE);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(" bgold:86h pids:40001 "), "{lines:?}");
}

/// A shell that is no wait loop (a dev server, a log follower, a watch script) is said once,
/// however old it gets; one under the hour is never said.
#[test]
fn an_old_shell_that_is_no_wait_loop_is_said_once() {
    let w = stale_watch(&[t1363(now() - 60)]);
    w.put(
        "stub/brief-1363.json",
        &stale_brief(false, &[(28705, 160_000, false), (28706, 3000, false)]),
    );
    let (lines, _) = w.run(11, &STALE);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(" bgold:44h pids:28705 "), "{lines:?}");
    w.put(
        "stub/brief-1363.json",
        &stale_brief(false, &[(28705, 400_000, false), (28706, 3500, false)]),
    );
    let (lines, _) = w.run(11, &STALE);
    assert!(lines.is_empty(), "{lines:?}");
}

/// T1243 asked for money at the end of a turn, made no card, and sat idle 266 minutes: one
/// `asks` line, and none for that stop again (its brief is not asked again either).
#[test]
fn an_idle_question_with_no_card_is_said_once() {
    let w = stale_watch(&[t1243(now() - 266 * 60)]);
    w.put("stub/brief-1243.json", &stale_brief(true, &[]));
    let (lines, _) = w.run(11, &STALE);
    assert_eq!(
        lines,
        [
            r#"T1243 g5 claude asks->idle "w" /tmp/x stop:1797359594.173 asks:4h allowed:write:none@1000 task:1191:implementing"#
        ]
    );
    let asked = w.calls().len();
    let (lines, _) = w.run(21, &STALE);
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(w.calls().len(), asked, "the stop was looked at already");
}

/// No line for a question that has its card, nor for a turn that asked nothing, nor while the
/// owner is at the tab; that last one is looked at again, and said once he left.
#[test]
fn an_idle_question_waits_for_no_card_no_person_and_a_real_question() {
    let w = stale_watch(&[t1243(now() - 266 * 60)]);
    w.put("stub/brief-1243.json", &stale_brief(true, &[]));
    w.put(
        "stub/asks.json",
        r#"{"live":[{"card":"W2300","agent":"T1243","status":"open"}],"ended":[]}"#,
    );
    let (lines, _) = w.run(11, &STALE);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(w.calls().is_empty(), "{:?}", w.calls());

    let w = stale_watch(&[t1243(now() - 266 * 60)]);
    w.put("stub/brief-1243.json", &stale_brief(false, &[]));
    let (lines, _) = w.run(11, &STALE);
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(w.read("data/stale-asked"), "T1243 1797359594.173\n");

    let w = stale_watch(&[t1243(now() - 266 * 60)]);
    let here = stale_brief(true, &[]).replace(
        r#""person_until":null"#,
        &format!(r#""person_until":{}"#, now() + 600),
    );
    w.put("stub/brief-1243.json", &here);
    let (lines, _) = w.run(11, &STALE);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(
        w.read("data/quiet.log")
            .contains("stale: person here T1243")
    );
    w.put("stub/brief-1243.json", &stale_brief(true, &[]));
    let (lines, _) = w.run(11, &STALE);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("T1243 g5 claude asks->idle "),
        "{lines:?}"
    );
}
