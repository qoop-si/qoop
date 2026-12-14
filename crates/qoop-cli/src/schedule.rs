//! `qoop schedule`: start an agent at a time, once or on a repeat, or when a command's output
//! has lines its last check did not (a watch: a new issue, an error in a server's log).
//!
//! The daemon keeps the schedules and fires them (`qoop-runtime`'s `schedules.rs`); this is the
//! owner's way in, and qass's through its skill. `fire` is the other half of a run: the daemon
//! starts it as a child at a slot it has claimed, and it opens the terminal, types the agent
//! line and reports how that went. It is not for people and is not in `qoop help`.

use std::time::Duration;

use qoop_runtime::control::{
    ControlRequest, ControlResponse, RUNS_MOST, ScheduleInfo, ScheduleOp, ScheduleRun, too_old_for,
};
use qoop_runtime::schedule::{Cron, Zone, parse_at, run_words, system_zone};
use qoop_tui::config;

use crate::qass::{first_message_args, not_typed, own_server, program_of};
use crate::route::Sent;
use crate::supervise::{NewOpts, open_terminal};
use crate::usage;

const USAGE: &str = "usage:
  qoop schedule add <name> (--cron \"<m h dom mon dow>\" | --at <HH:MM|YYYY-MM-DD HH:MM|+30s|+10m|+2h>
                    | --watch \"<command>\" [--every 1m..24h] [--quiet HH:MM-HH:MM]) [--to TAB]
                    [--agent NAME] [--cwd DIR] [--space NAME] [--json] -- <prompt>
  qoop schedule ls [--json]
  qoop schedule runs <id|name> [--limit N] [--json]   its runs, newest first, with their reports
  qoop schedule edit <id|name> [--name NAME] [--cron \"...\" | --at ... | --watch \"...\"] [--every ...]
                    [--quiet ...] [--to TAB] [--agent NAME] [--cwd DIR] [--space NAME] [-- <prompt>]
  qoop schedule pause|resume|rm|run <id|name>
  an edit keeps the id and the runs; a new timing starts from now
  times are the computer's local time; a bare HH:MM that has passed today means tomorrow
  a watch runs its command in the folder every 5 minutes (--every); lines its last check did not
  see start the agent, with them under the prompt; the first check only notes what is there
  --to sends every run to the agent of the tab with that name, woken or started when it has to
  be; an empty --to or --quiet in an edit clears it
  a run done with nothing waiting on you closes the tab it opened a minute later; `runs` keeps
  its report";

/// How long the daemon has to answer.
const PATIENCE: Duration = Duration::from_secs(10);

pub fn run(args: &[String]) -> std::io::Result<()> {
    let rest = &args[args.len().min(2)..];
    match rest.first().map(String::as_str) {
        Some("add") => add(&rest[1..]),
        Some("ls") => list(&rest[1..]),
        Some("runs") => runs(&rest[1..]),
        Some("edit") => edit(&rest[1..]),
        Some(verb @ ("pause" | "resume" | "rm" | "run")) => change(verb, &rest[1..]),
        Some("fire") => fire(&rest[1..]),
        Some("--help" | "-h") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(usage(USAGE)),
    }
}

/// One round trip, the daemon started when there is none: a schedule is set from a window
/// that may have closed the daemon behind it.
fn send(request: ControlRequest) -> std::io::Result<ControlResponse> {
    let dir = qoop_runtime::paths::runtime_dir().map_err(std::io::Error::other)?;
    crate::ensure_daemon(&qoop_runtime::paths::socket_path(&dir))?;
    answered(crate::task::ask(request, PATIENCE)?)
}

/// A refusal as the error it is, an old daemon said so.
fn answered(response: ControlResponse) -> std::io::Result<ControlResponse> {
    match response {
        ControlResponse::Failed { reason, .. }
            if too_old_for(&reason, Some("ScheduleWrite"))
                || too_old_for(&reason, Some("ScheduleRead")) =>
        {
            Err(std::io::Error::other(
                "the running qoop daemon is older; run `qoop restart`",
            ))
        }
        ControlResponse::Failed { reason, .. } if reason == "still_running" => Err(
            std::io::Error::other("its last run is still working; run it again once that ends"),
        ),
        ControlResponse::Failed { reason, .. } => Err(std::io::Error::other(reason)),
        other => Ok(other),
    }
}

fn read_all() -> std::io::Result<Vec<ScheduleInfo>> {
    match send(ControlRequest::ScheduleRead {
        id: crate::request_id("schedule"),
    })? {
        ControlResponse::Schedules { schedules, .. } => Ok(schedules),
        other => Err(std::io::Error::other(format!(
            "unexpected answer: {other:?}"
        ))),
    }
}

/// A write, with this terminal's token when it runs inside one: a worker's is refused by the
/// daemon, which is the point, and qass's is let through.
fn write(action: ScheduleOp) -> std::io::Result<i64> {
    let (terminal, token) = crate::task::here();
    match send(ControlRequest::ScheduleWrite {
        id: crate::request_id("schedule"),
        terminal,
        token,
        action: Box::new(action),
    })? {
        ControlResponse::ScheduleWritten { schedule, .. } => Ok(schedule),
        other => Err(std::io::Error::other(format!(
            "unexpected answer: {other:?}"
        ))),
    }
}

/// The agent names a schedule or a race may use: every program that takes a first message, and
/// the person's own `[agents]` lines that run one.
pub(crate) fn agent_ok(agent: &str, launchers: &[config::Launcher]) -> Result<(), String> {
    let program = launchers
        .iter()
        .find(|l| l.name == agent)
        .map_or(agent, |l| program_of(&l.command));
    if first_message_args(program, "x").is_some() {
        return Ok(());
    }
    Err(format!(
        "{agent} cannot be started with a message; use {} or a name from [agents] that runs \
         one of them",
        qoop_tui::answers::first_message_programs()
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

fn add(args: &[String]) -> std::io::Result<()> {
    let (mut name, mut cron, mut at, mut watch, mut agent, mut cwd, mut space) =
        (None, None, None, None, None, None, None);
    let (mut to, mut every, mut quiet) = (None, None, None);
    let mut json = false;
    let mut prompt = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let mut value = || words_next(&mut words);
        match word.as_str() {
            "--cron" => cron = Some(value()?),
            "--at" => at = Some(value()?),
            "--watch" => watch = Some(value()?),
            "--agent" => agent = Some(value()?),
            "--cwd" => cwd = Some(value()?),
            "--space" => space = Some(value()?),
            "--to" => to = Some(value()?),
            "--every" => every = Some(parse_every(&value()?)?),
            "--quiet" => quiet = Some(value()?),
            "--json" => json = true,
            "--" => {
                prompt = words.by_ref().cloned().collect();
                break;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other if other.starts_with("--") => return Err(usage(USAGE)),
            _ if name.is_none() => name = Some(word.clone()),
            _ => return Err(usage(USAGE)),
        }
    }
    let name = name.ok_or_else(|| usage(USAGE))?;
    let prompt = crate::task::text(&prompt)?.trim().to_string();
    if prompt.is_empty() {
        return Err(usage(USAGE));
    }
    let (cron, at) = match (cron, at, &watch) {
        (Some(cron), None, None) => {
            Cron::parse(&cron).map_err(|e| std::io::Error::other(format!("{cron:?}: {e}")))?;
            (Some(cron), None)
        }
        (None, Some(text), None) => {
            let at = parse_at(&text, qoop_runtime::store::now(), system_zone())
                .map_err(std::io::Error::other)?;
            (None, Some(at))
        }
        (None, None, Some(_)) => (None, None),
        _ => return Err(usage(USAGE)),
    };
    if to.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(usage(USAGE));
    }
    let read = config::read();
    if let Some(to) = &to {
        to_ok(to, &read.agents)?;
    }
    let agent = agent.unwrap_or(read.qass_agent);
    agent_ok(&agent, &read.agents).map_err(std::io::Error::other)?;
    let cwd = match cwd {
        Some(dir) => std::path::absolute(dir)?,
        None => std::env::current_dir()?,
    };
    let schedule = write(ScheduleOp::Add {
        name,
        cron,
        at,
        watch,
        agent: Some(agent),
        cwd: cwd.to_string_lossy().into_owned(),
        space: space.clone(),
        prompt,
        to: to.clone(),
        every,
        quiet: quiet.clone(),
    })?;
    let made = written(schedule)?;
    // An older daemon drops what it does not know: a watch that would start a fresh agent each
    // time is not what was asked, so it goes again.
    if dropped(&made, &to, every, &quiet) {
        write(ScheduleOp::Remove { schedule })?;
        return Err(std::io::Error::other(
            "the running qoop daemon is older; run `qoop restart`",
        ));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string(&made).map_err(std::io::Error::other)?
        );
    } else {
        println!("{}", said("added", &made));
        if let Some(to) = &made.to {
            println!("{}", crate::route::describe(to, made.space.as_deref())?);
        }
    }
    Ok(())
}

/// The schedule a write just answered, read back.
fn written(schedule: i64) -> std::io::Result<ScheduleInfo> {
    read_all()?
        .into_iter()
        .find(|s| s.id == schedule)
        .ok_or_else(|| std::io::Error::other("the schedule was written and is not there"))
}

/// What `add` and `edit` print of the schedule they wrote.
fn said(verb: &str, made: &ScheduleInfo) -> String {
    let next = if made.watch.is_some() {
        " (the first check notes what is there)".to_string()
    } else {
        made.next_at.map_or_else(String::new, |at| {
            format!(", next {}", clock_of(at, system_zone()))
        })
    };
    format!("{verb} {} {}: {}{next}", made.id, made.name, made.when)
}

/// `qoop schedule edit <id|name> ...`: what is given replaces what the schedule has; its id and
/// its runs stay.
fn edit(args: &[String]) -> std::io::Result<()> {
    let (mut wanted, mut name, mut cron, mut at, mut watch) = (None, None, None, None, None);
    let (mut agent, mut cwd, mut space, mut prompt) = (None, None, None, None);
    let (mut to, mut every, mut quiet) = (None, None, None);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let mut value = || words_next(&mut words);
        match word.as_str() {
            "--name" => name = Some(value()?),
            "--cron" => cron = Some(value()?),
            "--at" => at = Some(value()?),
            "--watch" => watch = Some(value()?),
            "--agent" => agent = Some(value()?),
            "--cwd" => cwd = Some(value()?),
            "--space" => space = Some(value()?),
            "--to" => to = Some(value()?),
            "--every" => every = Some(parse_every(&value()?)?),
            "--quiet" => quiet = Some(value()?),
            "--" => {
                let rest: Vec<String> = words.by_ref().cloned().collect();
                prompt = Some(crate::task::text(&rest)?.trim().to_string());
                break;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other if other.starts_with("--") => return Err(usage(USAGE)),
            _ if wanted.is_none() => wanted = Some(word.clone()),
            _ => return Err(usage(USAGE)),
        }
    }
    let wanted = wanted.ok_or_else(|| usage(USAGE))?;
    let timings = [cron.is_some(), at.is_some(), watch.is_some()];
    let others = [
        name.is_some(),
        agent.is_some(),
        cwd.is_some(),
        space.is_some(),
        prompt.is_some(),
        to.is_some(),
        every.is_some(),
        quiet.is_some(),
    ];
    // One timing at most, something to change, and a prompt given is not empty.
    if timings.iter().filter(|given| **given).count() > 1
        || !timings.iter().chain(&others).any(|given| *given)
        || prompt.as_ref().is_some_and(String::is_empty)
    {
        return Err(usage(USAGE));
    }
    if let Some(cron) = &cron {
        Cron::parse(cron).map_err(|e| std::io::Error::other(format!("{cron:?}: {e}")))?;
    }
    let at = match at {
        Some(text) => Some(
            parse_at(&text, qoop_runtime::store::now(), system_zone())
                .map_err(std::io::Error::other)?,
        ),
        None => None,
    };
    let launchers = config::read().agents;
    if let Some(agent) = &agent {
        agent_ok(agent, &launchers).map_err(std::io::Error::other)?;
    }
    if let Some(to) = to.as_deref().filter(|t| !t.trim().is_empty()) {
        to_ok(to, &launchers)?;
    }
    let cwd = match cwd {
        Some(dir) => Some(std::path::absolute(dir)?.to_string_lossy().into_owned()),
        None => None,
    };
    let change = ScheduleOp::Change {
        schedule: resolve(&wanted)?,
        name,
        cron,
        at,
        watch,
        agent,
        cwd,
        space,
        prompt,
        to: to.clone(),
        every,
        quiet: quiet.clone(),
    };
    let made = written(write(change)?)?;
    if dropped(&made, &to, every, &quiet) {
        return Err(std::io::Error::other(
            "the running qoop daemon is older: the other changes were made, --to, --every and \
             --quiet were not; run `qoop restart` and edit again",
        ));
    }
    println!("{}", said("changed", &made));
    if let Some(to) = &made.to {
        println!("{}", crate::route::describe(to, made.space.as_deref())?);
    }
    Ok(())
}

/// An interval as typed: `90s`, `5m`, `2h`, or bare seconds.
fn parse_every(text: &str) -> std::io::Result<i64> {
    let text = text.trim();
    let (number, unit) = match text.char_indices().last() {
        Some((i, 's')) => (&text[..i], 1),
        Some((i, 'm')) => (&text[..i], 60),
        Some((i, 'h')) => (&text[..i], 3600),
        _ => (text, 1),
    };
    number
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .map(|n| n * unit)
        .ok_or_else(|| {
            std::io::Error::other(format!("{text:?}: an interval is like 90s, 5m or 2h"))
        })
}

/// A `--to` that is one of the person's `[agents]` names: the tab bar shows an unnamed tab
/// running it by that name, so it would read as a tab that is never matched.
fn to_ok(to: &str, launchers: &[config::Launcher]) -> std::io::Result<()> {
    if launchers.iter().any(|l| l.name == to) {
        return Err(std::io::Error::other(format!(
            "{to:?} is an agent name from [agents], which an unnamed tab shows; name the tab \
             (`qoop rename`), or pick a new name the first run starts a tab by"
        )));
    }
    Ok(())
}

/// What an older daemon dropped of the trigger it was given: none when it kept all of it.
fn dropped(
    made: &ScheduleInfo,
    to: &Option<String>,
    every: Option<i64>,
    quiet: &Option<String>,
) -> bool {
    let given = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
    (given(to) && made.to.is_none())
        || (every.is_some() && made.every.is_none())
        || (given(quiet) && made.quiet.is_none())
}

fn words_next(words: &mut std::slice::Iter<'_, String>) -> std::io::Result<String> {
    words.next().cloned().ok_or_else(|| usage(USAGE))
}

/// A moment as the list shows it: the time today, else the date and the time.
fn clock_of(at: i64, zone: Zone) -> String {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let (wall, today) = ((zone.local)(at), (zone.local)(qoop_runtime::store::now()));
    if (wall.year, wall.month, wall.day) == (today.year, today.month, today.day) {
        wall.clock()
    } else {
        format!(
            "{} {} {}",
            MONTHS[(wall.month - 1) as usize],
            wall.day,
            wall.clock()
        )
    }
}

fn list(args: &[String]) -> std::io::Result<()> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return Err(usage(USAGE)),
    };
    let all = read_all()?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&all).map_err(std::io::Error::other)?
        );
        return Ok(());
    }
    if all.is_empty() {
        println!("no schedules");
        return Ok(());
    }
    let zone = system_zone();
    for s in all {
        let next = match (s.paused, s.next_at) {
            (true, _) => "paused".to_string(),
            (false, Some(at)) => format!("next {}", clock_of(at, zone)),
            (false, None) => "done".to_string(),
        };
        let last = s
            .last_result
            .as_deref()
            .map_or_else(String::new, |r| match s.last_terminal {
                Some(t) => format!("  last {r}, tab {t}"),
                None => format!("  last {r}"),
            });
        let to =
            s.to.as_deref()
                .map_or_else(String::new, |t| format!("  → {t}"));
        println!("{:>3}  {}  {}{to}  {next}{last}", s.id, s.name, s.when);
    }
    Ok(())
}

/// `qoop schedule runs <id|name> [--limit N] [--json]`: its runs, newest first, each with its
/// report, which stays here once a finished run's tab has closed.
fn runs(args: &[String]) -> std::io::Result<()> {
    let (mut wanted, mut limit, mut json) = (None, 10, false);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" => json = true,
            "--limit" => {
                limit = words
                    .next()
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| (1..=RUNS_MOST).contains(n))
                    .ok_or_else(|| {
                        usage(format!("--limit takes a number from 1 to {RUNS_MOST}"))
                    })?;
            }
            _ if wanted.is_none() => wanted = Some(word.as_str()),
            _ => return Err(usage(USAGE)),
        }
    }
    let wanted = wanted.ok_or_else(|| usage(USAGE))?;
    let schedule = resolve(wanted)?;
    let ControlResponse::ScheduleRuns { runs, .. } = send(ControlRequest::ScheduleRuns {
        id: crate::request_id("schedule"),
        schedule,
        before: None,
        limit,
    })?
    else {
        return Err(std::io::Error::other("unexpected answer to a runs read"));
    };
    if json {
        println!(
            "{}",
            serde_json::to_string(&runs).map_err(std::io::Error::other)?
        );
    } else if runs.is_empty() {
        println!("{wanted} has not run yet");
    } else {
        print!(
            "{}",
            runs_text(&runs, system_zone(), qoop_runtime::store::now())
        );
    }
    Ok(())
}

/// The runs as `runs` prints them: a line each, `dec 5 03:00  done in 12m, tab 41`, and its
/// report under it, indented, with a blank line between runs.
fn runs_text(runs: &[ScheduleRun], zone: Zone, now: i64) -> String {
    let mut out = String::new();
    for (i, run) in runs.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut line = format!(
            "{}  {}",
            clock_of(run.started_at, zone),
            run_words(run, now)
        );
        if let Some(tab) = run.terminal {
            line.push_str(&format!(", tab {tab}"));
        }
        out.push_str(&line);
        out.push('\n');
        for said in run.summary.as_deref().unwrap_or_default().lines() {
            out.push_str("  ");
            out.push_str(said);
            out.push('\n');
        }
    }
    out
}

/// A schedule named by its id, or by its name (a name is never only digits).
fn resolve(wanted: &str) -> std::io::Result<i64> {
    let all = read_all()?;
    let found = match wanted.parse::<i64>() {
        Ok(id) => all.iter().find(|s| s.id == id),
        Err(_) => all.iter().find(|s| s.name == wanted),
    };
    found
        .map(|s| s.id)
        .ok_or_else(|| std::io::Error::other(format!("no schedule {wanted}")))
}

fn change(verb: &str, args: &[String]) -> std::io::Result<()> {
    let [wanted] = args else {
        return Err(usage(USAGE));
    };
    let schedule = resolve(wanted)?;
    let (action, done) = match verb {
        "pause" => (ScheduleOp::Pause { schedule }, "paused"),
        "resume" => (ScheduleOp::Resume { schedule }, "resumed"),
        "rm" => (ScheduleOp::Remove { schedule }, "removed"),
        _ => (ScheduleOp::Run { schedule }, "started"),
    };
    write(action)?;
    println!("{done} {schedule}");
    Ok(())
}

/// The tab of a schedule's runs is named `<name> HH:MM`: the time the run was due, so a run
/// stays addressable by the clock on its tab.
fn tab_name(name: &str, at: i64, zone: Zone) -> String {
    format!("{name} {}", (zone.local)(at).clock())
}

/// Whether `tab` is a run of the schedule `name`: its name and a clock time, nothing else.
fn is_run_of(tab: &str, name: &str) -> bool {
    tab.strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(' '))
        .is_some_and(|clock| {
            let digits = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
            clock
                .split_once(':')
                .is_some_and(|(h, m)| digits(h) && digits(m))
        })
}

/// Whether an earlier run of `name` is still working in a tab: the next one would pile on it.
fn still_working(name: &str) -> std::io::Result<bool> {
    let ControlResponse::Agents { agents, .. } = answered(crate::task::ask(
        ControlRequest::ListAgents {
            id: crate::request_id("schedule"),
        },
        PATIENCE,
    )?)?
    else {
        return Ok(false);
    };
    Ok(agents.iter().any(|row| {
        row.agent
            && row.state == "working"
            && row.name.as_deref().is_some_and(|tab| is_run_of(tab, name))
    }))
}

/// What the line typed into the new terminal is: a person's `[agents]` line as written, or the
/// program's name; then what it runs its own server with (see [`own_server`]) unless the line
/// says it already, and the prompt as that program takes a first message.
pub(crate) fn launch(
    agent: &str,
    prompt: &str,
    launchers: &[config::Launcher],
) -> Result<(Option<String>, Vec<String>), String> {
    let line = launchers
        .iter()
        .find(|l| l.name == agent)
        .map(|l| l.command.clone());
    let program = line.as_deref().map_or(agent, program_of).to_string();
    // A prompt read as a flag or a file gets its leading space in the table; a word the line
    // already says (`kiro-cli chat ...`) is not said twice.
    let said = match line.as_deref() {
        Some(line) => qoop_tui::answers::first_message_after(line, prompt),
        None => first_message_args(&program, prompt),
    };
    let Some(said) = said else {
        return Err(format!(
            "{agent} runs {program}, which cannot be started with a message"
        ));
    };
    // Only qoop's own words are checked against the line, never the prompt.
    let own = not_typed(
        line.as_deref(),
        own_server(&program).iter().map(|w| w.to_string()),
    );
    let by_name = line.is_none().then(|| agent.to_string());
    let command = by_name.into_iter().chain(own).chain(said).collect();
    Ok((line, command))
}

/// `qoop schedule fire <id> --slot <s> [--run <r>] [--now] [--seen]`: what the daemon starts at
/// a claimed slot. A watch's run is given the lines of its last check on stdin (`--seen`); a
/// watch with none was never checked. `--run` is the run's own row, which its report names.
fn fire(args: &[String]) -> std::io::Result<()> {
    let bad = || usage("usage: qoop schedule fire <id> --slot <s> [--run <r>] [--now] [--seen]");
    let (mut id, mut slot, mut run, mut now, mut seen) = (None, None, None, false, false);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--slot" => slot = words.next().and_then(|s| s.parse::<i64>().ok()),
            "--run" => {
                run = Some(
                    words
                        .next()
                        .and_then(|r| r.parse::<i64>().ok())
                        .ok_or_else(bad)?,
                );
            }
            "--now" => now = true,
            "--seen" => seen = true,
            _ if id.is_none() => id = word.parse::<i64>().ok(),
            _ => return Err(bad()),
        }
    }
    let (Some(id), Some(slot)) = (id, slot) else {
        return Err(bad());
    };
    // The daemon kills this at 60 s: a run sent to a tab counts its time from here.
    let start = std::time::Instant::now();
    // First, before anything can fail: the daemon is writing it and waits for it to be read.
    let seen = if seen {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
        Some(text)
    } else {
        None
    };
    // The daemon starts this with no terminal's identity. One that has it is a worker running
    // it by hand, which is the write the daemon refuses it everywhere else.
    if crate::task::here().0.is_some() {
        return Err(std::io::Error::other("a run is started by the daemon"));
    }
    let Some(row) = read_all()?.into_iter().find(|s| s.id == id) else {
        return Ok(());
    };
    let report_at =
        |result: String, terminal: Option<i64>, seen: Option<String>, prompted_at: Option<i64>| {
            write(ScheduleOp::Report {
                schedule: id,
                slot,
                result,
                terminal,
                seen,
                run,
                prompted_at,
            })
            .map(|_| ())
        };
    let report = |result: String, terminal: Option<i64>, seen: Option<String>| {
        report_at(result, terminal, seen, None)
    };
    // Claimed again since, or edited to a new timing: this run is not the slot's any more. Its
    // own row, when it has one, says so rather than waiting for ever.
    if row.last_slot.unwrap_or(0) != slot {
        if run.is_some() {
            return report("skipped: the schedule changed first".into(), None, None);
        }
        return Ok(());
    }
    // `--now` is the owner asking, which is not held back by a run that is still going. A
    // watch says nothing: its lines stay new until the run is done, and its row keeps showing
    // the run that is going. A run sent to a tab asks that tab instead (see `route.rs`).
    if !now && row.to.is_none() && still_working(&row.name)? {
        if row.watch.is_some() {
            return Ok(());
        }
        return report("skipped: last run still working".into(), None, None);
    }
    let mut prompt = row.prompt.clone();
    let mut baseline = None;
    if row.watch.is_some() && prompt.trim_start().starts_with(['!', '/']) {
        return report(
            "failed: a watch's prompt cannot start with `!` or `/`; edit it".into(),
            None,
            None,
        );
    }
    if let Some(command) = &row.watch {
        let output = match crate::watch::check(command, &row.cwd) {
            Ok(output) => output,
            Err(why) => return report(format!("failed: {why}"), row.last_terminal, None),
        };
        let before: Vec<String> = seen
            .as_deref()
            .map(|s| s.split('\n').map(String::from).collect())
            .unwrap_or_default();
        let new = crate::watch::news(&before, &output);
        // The first check notes what is there; a check with nothing new starts nothing.
        if !now && (seen.is_none() || new.is_empty()) {
            return report(
                "checked".into(),
                None,
                Some(crate::watch::baseline(&output, &[])),
            );
        }
        let (shown, left) = crate::watch::shown(&new);
        if !shown.is_empty() {
            prompt.push_str(&crate::watch::block(command, &shown, left.len()));
        }
        baseline = Some(crate::watch::baseline(&output, &left));
    }
    let mut tab = None;
    if let Some(to) = &row.to {
        let text = crate::route::text(&row.name, &prompt);
        match crate::route::send(to, row.space.as_deref(), &row.name, &text, start) {
            Sent::Typed { terminal, at } => {
                return report_at("started".into(), Some(terminal.into()), baseline, Some(at));
            }
            // Its lines stay new for the next run.
            Sent::Busy(why, terminal) => {
                return report(format!("skipped: {why}"), Some(terminal.into()), None);
            }
            Sent::Failed(why, terminal) => {
                return report(format!("failed: {why}"), terminal.map(i64::from), None);
            }
            Sent::Start => tab = Some(to.clone()),
        }
    }
    let read = config::read();
    let zone = system_zone();
    let due = if now || slot == 0 {
        qoop_runtime::store::now()
    } else {
        slot
    };
    let (typed, command) = match launch(&row.agent, &prompt, &read.agents) {
        Ok(line) => line,
        Err(why) => return report(format!("failed: {why}"), None, None),
    };
    let opts = NewOpts {
        name: Some(tab.unwrap_or_else(|| tab_name(&row.name, due, zone))),
        cwd: Some(row.cwd.clone().into()),
        space: row.space.clone(),
        command,
        typed,
        spawned: false,
    };
    let mut opened = None;
    // The baseline moves only with an agent that started: lines that reached nobody stay new.
    match open_terminal(&opts, |terminal| opened = Some(terminal)) {
        Ok(()) => report("started".into(), opened.map(i64::from), baseline),
        // Said in the report: the run ending in an error as well would have the daemon write
        // its own, vaguer words over it.
        Err(e) => report(format!("failed: {e}"), opened.map(i64::from), None),
    }
}

#[cfg(test)]
mod tests {
    use qoop_runtime::schedule::Naive;

    use super::*;

    fn launchers() -> Vec<config::Launcher> {
        vec![config::Launcher {
            name: "sonnet".into(),
            command: "FOO=1 claude --model sonnet".into(),
        }]
    }

    #[test]
    fn a_run_starts_the_agent_by_name_or_by_the_line_as_written() {
        let (typed, command) = launch("claude", "do the thing", &launchers()).unwrap();
        assert_eq!(typed, None);
        assert_eq!(command, ["claude", "do the thing"]);
        let (typed, command) = launch("gemini", "x", &[]).unwrap();
        assert_eq!(
            (typed, command),
            (None, vec!["gemini".into(), "-i".into(), "x".into()])
        );
        let (typed, command) = launch("sonnet", "do the thing", &launchers()).unwrap();
        assert_eq!(typed.as_deref(), Some("FOO=1 claude --model sonnet"));
        assert_eq!(
            command,
            ["do the thing"],
            "the line is typed as written, then the prompt"
        );
        let (_, command) = launch("claude", "--dangerously-skip-permissions", &[]).unwrap();
        assert_eq!(
            command,
            ["claude", " --dangerously-skip-permissions"],
            "a prompt that starts with a dash is never a flag"
        );
        assert!(launch("aider", "x", &[]).is_err());
        assert!(agent_ok("opencode", &[]).is_ok());
        assert!(agent_ok("sonnet", &launchers()).is_ok());
        assert!(agent_ok("aider", &launchers()).is_err());
        // The refusal names every program a run can start, the new ones too.
        let why = agent_ok("aider", &[]).unwrap_err();
        assert!(why.contains("agy, pi, grok, kiro-cli"), "{why}");
        assert!(agent_ok("kiro-cli", &[]).is_ok());
        // A line that already says `chat` is not told it twice; by name it is told once.
        let kiro = [config::Launcher {
            name: "k".into(),
            command: "kiro-cli chat --trust-all-tools".into(),
        }];
        assert_eq!(launch("k", "go", &kiro).unwrap().1, ["go"]);
        assert_eq!(
            launch("kiro-cli", "go", &[]).unwrap().1,
            ["kiro-cli", "chat", "go"]
        );
    }

    #[test]
    fn opencode_runs_its_own_server_said_once_and_never_in_the_prompt() {
        let (_, command) = launch("opencode", "x", &[]).unwrap();
        assert_eq!(command, ["opencode", "--standalone", "--prompt", "x"]);
        let own = [config::Launcher {
            name: "oc".into(),
            command: "opencode --standalone --model m".into(),
        }];
        let (typed, command) = launch("oc", "use --standalone", &own).unwrap();
        assert_eq!(typed.as_deref(), Some("opencode --standalone --model m"));
        assert_eq!(
            command,
            ["--prompt", "use --standalone"],
            "the line says it already, and the prompt is kept whole"
        );
        let (_, command) = launch("claude", "x", &[]).unwrap();
        assert_eq!(command, ["claude", "x"]);
    }

    /// An older daemon drops what it does not know: a given `to`, `every` or `quiet` missing
    /// from the read-back is caught; one cleared with `""` is not missing.
    #[test]
    fn what_an_older_daemon_dropped_is_caught() {
        let info = |to: Option<&str>, every: Option<i64>, quiet: Option<&str>| {
            let mut made: ScheduleInfo = serde_json::from_value(serde_json::json!({
                "id": 1, "name": "events", "when": "on change, every 5m", "agent": "claude",
                "cwd": "/w", "prompt": "go", "paused": false, "created_at": 0,
            }))
            .expect("info");
            made.to = to.map(String::from);
            made.every = every;
            made.quiet = quiet.map(String::from);
            made
        };
        let some = |s: &str| Some(s.to_string());
        assert!(dropped(
            &info(None, None, None),
            &some("triage"),
            None,
            &None
        ));
        assert!(dropped(&info(None, None, None), &None, Some(60), &None));
        assert!(dropped(
            &info(None, None, None),
            &None,
            None,
            &some("23:00-08:00")
        ));
        assert!(!dropped(
            &info(Some("triage"), Some(60), None),
            &some("triage"),
            Some(60),
            &None
        ));
        assert!(
            !dropped(&info(None, None, None), &some(""), None, &some("")),
            "cleared"
        );
    }

    #[test]
    fn an_interval_is_read_in_seconds_minutes_or_hours() {
        assert_eq!(parse_every("90s").unwrap(), 90);
        assert_eq!(parse_every("5m").unwrap(), 300);
        assert_eq!(parse_every("2h").unwrap(), 7200);
        assert_eq!(parse_every("120").unwrap(), 120);
        for bad in ["", "m", "0m", "-5m", "5d", "1.5h"] {
            assert!(parse_every(bad).is_err(), "{bad}");
        }
    }

    /// A `--to` that is an `[agents]` name is refused: an unnamed tab shows that name.
    #[test]
    fn a_tab_named_like_an_agent_line_is_refused() {
        assert!(to_ok("sonnet", &launchers()).is_err());
        assert!(to_ok("triage", &launchers()).is_ok());
    }

    #[test]
    fn a_tab_of_a_run_is_named_for_the_schedule_and_the_time_it_was_due() {
        let zone = Zone {
            local: |at| Naive::from_secs(at + 3 * 3600),
            unix: |wall| wall.secs() - 3 * 3600,
        };
        let at = Naive::new(2026, 10, 22, 6, 5).secs();
        assert_eq!(tab_name("morning", at, zone), "morning 09:05");
        assert!(is_run_of("morning 09:05", "morning"));
        assert!(!is_run_of("morning", "morning"));
        assert!(!is_run_of("morning-2 09:05", "morning"));
        assert!(!is_run_of("morning 9:05", "morning"));
        assert!(!is_run_of("morning review", "morning"));
    }

    /// `runs` prints each run with what became of it and its report under it, so a run whose
    /// tab closed still reads in full.
    #[test]
    fn runs_print_what_became_of_each_and_its_report() {
        let zone = Zone {
            local: Naive::from_secs,
            unix: |wall| wall.secs(),
        };
        let at = Naive::new(2026, 10, 22, 3, 0).secs();
        let run = |id, result: &str, outcome: Option<&str>, ended: Option<i64>| ScheduleRun {
            id,
            schedule: 1,
            slot: at,
            started_at: at,
            terminal: Some(41),
            task: None,
            result: result.into(),
            ended_at: ended,
            outcome: outcome.map(String::from),
            summary: None,
        };
        let mut done = run(3, "started", Some("done"), Some(at + 12 * 60 + 5));
        done.summary = Some("Merged #12.\nNothing waits on you.".into());
        let mut skipped = run(
            2,
            "skipped: last run still working",
            Some("skipped"),
            Some(at),
        );
        skipped.terminal = None;
        let going = run(1, "started", None, None);
        assert_eq!(
            runs_text(&[done, skipped, going], zone, at + 3900),
            "oct 22 03:00  done in 12m, tab 41\n  Merged #12.\n  Nothing waits on you.\n\
             \noct 22 03:00  skipped: last run still working\n\
             \noct 22 03:00  running for 1h 5m, tab 41\n"
        );
    }
}
