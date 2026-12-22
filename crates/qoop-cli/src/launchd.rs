//! Putting a launchd service back on a program file that was replaced.

use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

/// Take the service down, wait until launchd has forgotten it, and load `plist` again.
///
/// Not `kickstart -k`, and not a crash restart: macOS pins a registered agent to the hash of
/// the file it ran, so once that file is replaced launchd refuses to start the agent again
/// (exit 78, `EX_CONFIG`, every ten seconds, for good). A fresh bootstrap pins the file that
/// is there now. `bootout` can return before the service is gone, and a bootstrap into that
/// gap fails with an I/O error, so the label is watched until launchd no longer knows it.
///
/// The bootstrap only registers it: launchd may put a `RunAtLoad` start off ("pended
/// nondemand spawn = speculative", seen on macOS 27.2 with nobody at the Mac). So it is asked
/// to start now; an agent that already runs is left as it is, and a refusal leaves the
/// registered agent to launchd.
pub fn reload(label: &str, plist: &Path) -> std::io::Result<()> {
    reload_with(label, plist, &mut |args| {
        Command::new("launchctl").args(args).output()
    })
}

fn reload_with(
    label: &str,
    plist: &Path,
    launchctl: &mut dyn FnMut(&[&str]) -> std::io::Result<Output>,
) -> std::io::Result<()> {
    let domain = format!("gui/{}", qoop_runtime::paths::current_uid());
    let service = format!("{domain}/{label}");
    let _ = launchctl(&["bootout", &service]);
    for _ in 0..20 {
        let known = launchctl(&["print", &service]).is_ok_and(|o| o.status.success());
        if !known {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = launchctl(&["bootstrap", &domain, &plist.display().to_string()])?;
    if out.status.success() {
        let _ = launchctl(&["kickstart", &service]);
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "launchctl bootstrap: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    /// The first word of every `launchctl` call; `print` says the service is not known.
    fn calls(bootstrap_fails: bool) -> (bool, Vec<String>) {
        let mut calls = Vec::new();
        let done = reload_with("si.qoop.test", Path::new("/p.plist"), &mut |args| {
            calls.push(args[0].to_owned());
            let bad = args[0] == "print" || (bootstrap_fails && args[0] == "bootstrap");
            Ok(Output {
                status: std::process::ExitStatus::from_raw(if bad { 256 } else { 0 }),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        });
        (done.is_ok(), calls)
    }

    /// Registered is not running: launchd can put the start of a loaded agent off for hours.
    #[test]
    fn a_reloaded_agent_is_started_at_once() {
        let (ok, calls) = calls(false);
        assert!(ok);
        assert_eq!(calls, ["bootout", "print", "bootstrap", "kickstart"]);
    }

    #[test]
    fn an_agent_that_did_not_load_is_an_error_and_not_started() {
        let (ok, calls) = calls(true);
        assert!(!ok);
        assert_eq!(calls, ["bootout", "print", "bootstrap"]);
    }
}
