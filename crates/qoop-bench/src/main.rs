//! `qoop-bench`: the milestone 1 performance harness named in the plan's section 7.
//!
//! Not a criterion-style microbenchmark suite. Every number this prints comes from driving
//! the real daemon: through `qoop-testkit` where an in-process daemon is enough, and through
//! the real `qoop` binary where a separate process is the thing being measured. A scenario
//! that cannot be measured says so and the run exits non-zero for it; it never prints a
//! plausible number in its place. A missed budget, by contrast, is reported and does not by
//! itself fail the run: those budgets stay targets.
//!
//! What does gate is the pull request job in `.github/workflows/perf.yml`, which runs the
//! scenarios named in `scripts/perf-gate.py` on the base and on the head of a pull request and
//! fails when one is slower than base by more than its measured noise floor. It starts the
//! harness with `--only quiet,noisy,memory`; no flag runs everything.
//!
//! Scenarios, in the plan's section 7 order:
//! 1. `qoop --version` wall time.
//! 2. attach latency: real client process start to first rendered frame.
//! 3. input latency, local and quiet.
//! 4. input latency while the terminal streams about 1 MiB/s to itself.
//! 5. resident memory per terminal, at two sizes.
//! 6. fan-out delivery: four clients on four terminals, slowest client wins.
//! 7. reconnect catch-up: a fresh client sees prior output with no retype.

mod proc;
mod report;
mod scenarios;
mod stats;
mod wire;

use report::ScenarioOutcome;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> std::process::ExitCode {
    let bin = proc::bin_path();
    println!("qoop binary under test: {}", bin.display());
    let git_rev = git_rev();
    match &git_rev {
        Some(rev) => println!("git rev: {rev}"),
        None => println!("git rev: unavailable (no commit checked out, or not a git checkout)"),
    }
    // Said plainly, because a latency figure means nothing without the path it measures.
    // The input latency scenarios drive a real daemon over a real unix socket, but that
    // daemon runs inside this process, so the numbers exclude one process boundary and the
    // client's own terminal handling. The version and attach scenarios do run the real
    // binary, and say so by being slower.
    println!(
        "input latency path: real socket, real pty, real shell echo; daemon in this process, \
         so one process boundary and the client's terminal handling are not included"
    );

    let only = match parse_only(std::env::args().skip(1)) {
        Ok(only) => only,
        Err(message) => {
            eprintln!("{message}");
            return std::process::ExitCode::from(2);
        }
    };
    let wanted = |id: &str| only.as_ref().is_none_or(|ids| ids.iter().any(|i| i == id));

    let mut outcomes: Vec<ScenarioOutcome> = Vec::new();
    if wanted("version") {
        outcomes.push(scenarios::version::run(&bin));
    }
    if wanted("attach") {
        outcomes.push(scenarios::attach::run(&bin));
    }
    if wanted("quiet") {
        outcomes.push(scenarios::input_latency::run_quiet().await);
    }
    if wanted("noisy") {
        outcomes.push(scenarios::input_latency::run_noisy().await);
    }
    if wanted("memory") {
        outcomes.extend(scenarios::memory::run(&bin).await);
    }
    if wanted("fanout") {
        outcomes.push(scenarios::fanout::run_fanout().await);
    }
    if wanted("reconnect") {
        outcomes.push(scenarios::fanout::run_reconnect().await);
    }

    println!();
    report::print_table(&outcomes);
    println!();
    report::print_jsonl(&outcomes, git_rev.as_deref());

    if outcomes.iter().all(ScenarioOutcome::measured_ok) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

const SCENARIO_IDS: [&str; 7] = [
    "version",
    "attach",
    "quiet",
    "noisy",
    "memory",
    "fanout",
    "reconnect",
];

/// The scenarios `--only a,b` names, or `None` for all of them. An id that does not exist is
/// an error rather than an empty run, so a typo cannot pass as a run that measured nothing.
fn parse_only(args: impl Iterator<Item = String>) -> Result<Option<Vec<String>>, String> {
    let mut args = args;
    let mut only = None;
    while let Some(arg) = args.next() {
        if arg != "--only" {
            return Err(format!(
                "unknown argument {arg:?}; usage: qoop-bench [--only id,id]"
            ));
        }
        let list = args.next().ok_or("--only needs a comma separated list")?;
        let ids: Vec<String> = list.split(',').map(str::to_string).collect();
        if let Some(bad) = ids.iter().find(|i| !SCENARIO_IDS.contains(&i.as_str())) {
            return Err(format!(
                "unknown scenario {bad:?}; the ids are {}",
                SCENARIO_IDS.join(", ")
            ));
        }
        only = Some(ids);
    }
    Ok(only)
}

/// The short commit hash of the working tree, when one exists. `None` rather than a fatal
/// error: a shallow checkout or an unborn HEAD is a normal state for a benchmark run, and
/// the JSONL schema's `git_rev` field is documented as "when available" for exactly this.
fn git_rev() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let rev = String::from_utf8(out.stdout).ok()?;
    let rev = rev.trim();
    if rev.is_empty() {
        None
    } else {
        Some(rev.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_only;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn no_flag_runs_everything() {
        assert_eq!(parse_only(args(&[])), Ok(None));
    }

    #[test]
    fn only_names_a_subset() {
        let only = parse_only(args(&["--only", "quiet,memory"]));
        assert_eq!(
            only,
            Ok(Some(vec!["quiet".to_string(), "memory".to_string()]))
        );
    }

    #[test]
    fn a_typo_is_an_error_not_an_empty_run() {
        assert!(parse_only(args(&["--only", "quiet,nosiy"])).is_err());
        assert!(parse_only(args(&["--only"])).is_err());
        assert!(parse_only(args(&["--nope"])).is_err());
    }
}
