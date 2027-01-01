//! One remote daemon, reached through the system `ssh` running `qoop relay` over there.
//!
//! The relay speaks the same protocol as a local socket, so what this returns is a byte
//! stream that has already done its handshake. Everything above it treats the remote as a
//! daemon like any other.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::BytesMut;
use qoop_remote::SshTransport;
use qoop_remote::saved::{
    MARKER_LIMIT, RELAY_MARKER, Remote, remote_command, remote_command_words, shell_quote,
};
use qoop_runtime::client;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

use crate::squeeze::{DEFLATE, Unsqueeze};

/// The stream to a remote daemon: ssh's stdout to read, its stdin to write.
pub type Upstream = tokio::io::Join<Unsqueeze<BufReader<ChildStdout>>, ChildStdin>;

/// How long a connection may take from spawning ssh to the daemon's welcome. A host that
/// answers nothing in that time is shown as offline and tried again later, rather than
/// holding a space in "connecting" forever.
const OPEN_DEADLINE: Duration = Duration::from_secs(20);

pub struct Link {
    pub stream: Upstream,
    pub leftover: BytesMut,
    /// Held so the connection lives exactly as long as this does: dropping it kills ssh.
    pub child: Child,
    /// The last line ssh wrote to stderr, which is the best account there is of why a
    /// connection ended. Empty when stderr goes to the terminal instead.
    pub said: Arc<Mutex<String>>,
    /// The version the daemon over there is running, from its welcome. Not the qoop on its
    /// disk, which a push can have replaced while this daemon keeps running the old file.
    pub server_version: String,
}

/// A private directory for ssh's control sockets, and the path pattern inside it.
///
/// `%C` is a fixed-length hash of the connection, so the path has a known length: a unix
/// socket path is capped near 104 bytes and ssh appends a random suffix while it creates
/// the master. A home deep enough to break that gets no connection sharing rather than a
/// connection that fails.
pub fn control_path() -> Option<String> {
    let base = std::env::var("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .ok()
        .or_else(|| {
            std::env::var("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".cache"))
                .ok()
        })?
        .join("qoop");
    let dir = base.to_str()?.to_string();
    // cm-, 40 hex characters, and the 17 byte suffix ssh adds while binding.
    if dir.len() + 1 + 3 + 40 + 17 > 100 {
        return None;
    }
    std::fs::create_dir_all(&base).ok()?;
    std::fs::set_permissions(&base, std::os::unix::fs::PermissionsExt::from_mode(0o700)).ok()?;
    Some(format!("{dir}/cm-%C"))
}

/// Spawn ssh to `remote`, skip whatever its shell printed, and do the handshake.
///
/// `batch` is for a connection nobody is watching: it never prompts, and ssh's complaint
/// is kept for the offline row instead of being written over the interface.
/// `key` is the link's own, the same on every reconnect, so the far daemon ends the
/// connection this one replaces. `start` is whether a daemon that is not running there is
/// started for it, as a window wants; an update nobody asked for does not start one (a qoop
/// there from before `--no-start` starts it anyway).
/// The link asks for a render window and row deltas, so it is read through
/// `Connection::raw().paced().deltas()`, which acknowledges every second screen and gives back
/// whole screens.
pub async fn open(remote: &Remote, batch: bool, key: &str, start: bool) -> io::Result<Link> {
    // A qoop there that does not know a word after `relay` ignores it.
    let words: &[&str] = if start {
        &["relay", DEFLATE]
    } else {
        &["relay", "--no-start", DEFLATE]
    };
    connect(remote, batch, words, Some(key)).await
}

/// Only watch the daemon at `remote`: that neither starts it nor keeps it from leaving. With
/// none there the relay waits over there for one, so this takes as long as that takes; a qoop
/// from before `--wait` fails at once instead.
pub async fn watch(remote: &Remote) -> io::Result<Link> {
    connect(
        remote,
        true,
        &["relay", "--no-start", "--wait", DEFLATE],
        None,
    )
    .await
}

/// `key` is an interface's; without one the connection only watches.
async fn connect(
    remote: &Remote,
    batch: bool,
    words: &[&str],
    key: Option<&str>,
) -> io::Result<Link> {
    let mut transport = SshTransport::new(&remote.target);
    if let Some(path) = control_path() {
        transport = transport.with_control_path(path);
    }
    if batch {
        transport = transport.batch();
    }
    let argv = transport.argv(&remote_command_words(words));
    let started = tokio::time::Instant::now();
    let late = || io::Error::new(io::ErrorKind::TimedOut, "the remote did not answer in time");
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(if batch {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::inherit()
        })
        .kill_on_drop(true)
        .spawn()?;
    let said = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let said = said.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = plain(line.trim());
                if !line.is_empty()
                    && let Ok(mut said) = said.lock()
                {
                    *said = line;
                }
            }
        });
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("ssh has no stdout"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("ssh has no stdin"))?;
    let connected = async {
        let mut out = BufReader::new(stdout);
        let reached = tokio::time::timeout(OPEN_DEADLINE, skip_to_marker(&mut out));
        reached.await.map_err(|_| late())??;
        let stream = tokio::io::join(Unsqueeze::new(out), stdin);
        match key {
            Some(key) => tokio::time::timeout_at(
                started + OPEN_DEADLINE,
                client::handshake_link(stream, qoop_proto::INTERFACE_ID, key),
            )
            .await
            .map_err(|_| late())?,
            None => client::handshake_observer(stream, "qoop-parked").await,
        }
    }
    .await;
    let failure = |e: io::Error| {
        // Give ssh's own words a moment to arrive: they are the reason, and the error from
        // the pipe is only that the pipe closed.
        let said = said.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let said = said.lock().map(|s| s.clone()).unwrap_or_default();
            if said.is_empty() {
                e
            } else {
                io::Error::new(e.kind(), said)
            }
        }
    };
    match connected {
        Ok((stream, leftover, welcome)) => Ok(Link {
            stream,
            leftover,
            child,
            said,
            server_version: welcome.server_version,
        }),
        Err(e) => Err(failure(e).await),
    }
}

/// What a machine said when asked whether qoop is there.
#[derive(Debug)]
pub enum Probe {
    /// A qoop this build can talk to, and the version the binary on its disk says it is.
    Ready { version: String },
    /// No qoop there, on a machine qoop is built for.
    Missing(Platform),
}

/// A machine qoop can be installed on, as its own `uname` and `id` describe it. Only the
/// fixed names come back: nothing the remote printed is ever shown as it was printed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
    pub root: bool,
}

impl Platform {
    pub fn describe(&self) -> String {
        format!("{} {}", self.os, self.arch)
    }
}

/// Whether the machine at `target` has a qoop this build can talk to, and which version
/// that binary says it is; or which machine it is when it has none.
///
/// Asked from inside the interface, where nobody can answer a prompt: it never asks, and
/// it takes a host key it has not seen before, since the person just typed that address.
/// What ssh says when it cannot get in is the error, word for word.
pub async fn probe(target: &str) -> io::Result<Probe> {
    ask(target, true).await
}

/// `probe`, and whether this is the first contact a person asked for. An update is not: it
/// may run with nobody there, and a machine whose key is not known then is not reached.
async fn ask(target: &str, first: bool) -> io::Result<Probe> {
    let transport = transport(target, first);
    let hello = run_over(transport, &remote_command("--hello"), None).await?;
    // Told apart by what happened, not by what was said: the remote command prints the
    // marker and exits 127 when it finds no qoop, and nothing else does both.
    if hello.marked.is_some() && hello.status == Some(127) {
        return Ok(Probe::Missing(platform_of(target).await?));
    }
    // Its codec first: a machine this build cannot talk to is said so now, rather than
    // added and then shown offline for good.
    let hello: qoop_remote::RemoteHello = serde_json::from_str(&hello.answer()?)
        .map_err(|_| io::Error::other(format!("{target} answered something that is not qoop")))?;
    qoop_remote::compatibility(&hello).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(Probe::Ready {
        version: hello.version,
    })
}

/// Which platform the machine at `target` is, refusing one no build of qoop runs on.
async fn platform_of(target: &str) -> io::Result<Platform> {
    let script = format!(
        "printf '%s\\n' {RELAY_MARKER}; uname -s; uname -m; id -u; \
         if ldd --version 2>&1 | grep -qi musl; then echo musl; else echo other; fi"
    );
    let answer = run(target, &format!("sh -c {}", shell_quote(&script)), None)
        .await?
        .answer()?;
    let lines: Vec<&str> = answer.lines().map(str::trim).collect();
    let [system, machine, uid, libc] = lines.as_slice() else {
        return Err(io::Error::other("the machine did not say what it is"));
    };
    let Some((os, arch)) = qoop_runtime::release::platform(system, machine) else {
        return Err(io::Error::other(
            "the machine is not one qoop is built for; build it from source there",
        ));
    };
    if *libc == "musl" {
        return Err(io::Error::other(
            "the machine uses musl, which the qoop builds do not run on; build it from source there",
        ));
    }
    Ok(Platform {
        os,
        arch,
        root: *uid == "0",
    })
}

/// Put this version of qoop into `~/.local/bin` on the machine at `target`, and say which
/// version is there now.
///
/// In two steps over the same connection. The first writes the binary under a temporary
/// name, checks every byte arrived, and runs it; only an answer this build calls
/// compatible gets the second step, which links it into place. Anything short of that
/// leaves no `qoop` behind, because a broken or foreign one there would be found by every
/// later connection and never replaced: an existing qoop is never overwritten.
pub async fn install(target: &str) -> io::Result<String> {
    let platform = platform_of(target).await?;
    let binary = binary_for(platform).await?;
    let staged = run(
        target,
        &format!(
            "sh -c {} qoop {}",
            shell_quote(&STAGE.replace("MARKER", RELAY_MARKER)),
            shell_quote(&binary.len().to_string())
        ),
        Some(binary),
    )
    .await?
    .answer()?;
    let (path, hello) = staged
        .split_once('\n')
        .ok_or_else(|| io::Error::other("the machine did not confirm the copy"))?;
    let path = path.trim().to_string();
    let hello: Option<qoop_remote::RemoteHello> = serde_json::from_str(hello.trim()).ok();
    let fits = hello
        .as_ref()
        .map(qoop_remote::compatibility)
        .is_some_and(|c| c == Ok(qoop_remote::Compatibility::AsIs));
    if !fits {
        let _ = run(target, &guarded(ABORT, &path), None).await;
        return Err(io::Error::other(
            "the copied qoop does not speak this one's codec; nothing was installed",
        ));
    }
    run(target, &guarded(COMMIT, &path), None).await?.answer()?;
    let version: String = hello
        .map(|h| h.version)
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        .take(32)
        .collect();
    Ok(version)
}

/// Stage: write stdin to a fresh temporary name in `~/.local/bin`, check its size against
/// `$1`, run it, and print the name and its `--hello`. A stale temporary from an interface
/// that died between the two steps is swept first.
const STAGE: &str = r#"set -eu
trap 'exit 1' HUP INT TERM PIPE
umask 022
d="$HOME/.local/bin"
mkdir -p "$d"
[ -O "$d" ] || { echo "$d belongs to another user" >&2; exit 3; }
find "$d" -maxdepth 1 -name '.qoop-install.*' -mmin +30 -exec rm -f {} + 2>/dev/null || true
if [ -L "$d/qoop" ] && [ ! -e "$d/qoop" ]; then echo "$d/qoop is a link to nothing; remove it" >&2; exit 4; fi
if [ -e "$d/qoop" ] || [ -e "$d/qoro" ]; then echo "there is already a qoop in $d" >&2; exit 4; fi
t=$(mktemp "$d/.qoop-install.XXXXXX")
trap 'rm -f "$t"' EXIT
cat > "$t"
[ "$(wc -c < "$t" | tr -d ' ')" = "$1" ] || { echo "the copy arrived incomplete" >&2; exit 5; }
chmod 755 "$t"
printf '%s\n' MARKER "$t"
"$t" --hello
trap - EXIT
"#;

/// Commit: link the staged file into place, unless a qoop appeared there meanwhile, which
/// counts as done and is left alone. A qoop just put there installs its hooks, skills and
/// icon font, as one that was swapped in does; best effort, since `qoop update` there does the
/// same later and a refusal is no reason to undo the install. Each gets `HOOKS_WAIT` seconds, kept by a watcher since not every machine has `timeout`: a slow machine must not
/// run the connection out of its deadline for an install that has already happened.
const COMMIT: &str = r#"fresh=
if ln "$1" "$d/qoop" 2>/dev/null; then fresh=1; else [ -e "$d/qoop" ]; fi
[ -e "$d/qoro" ] || [ -L "$d/qoro" ] || ln -s qoop "$d/qoro"
rm -f "$1"
printf '%s\n' MARKER
if [ -n "$fresh" ]; then
  for w in hooks skills icons; do
    "$d/qoop" "$w" install </dev/null >/dev/null 2>&1 &
    b=$!
    ( sleep HOOKS_WAIT; kill "$b" ) >/dev/null 2>&1 &
    k=$!
    wait "$b" || true
    kill "$k" 2>/dev/null || true
  done
fi
"#;

/// How long each of the three steps at the end of `COMMIT` may take. A second in tests, so one
/// that hangs can be seen to be cut off.
const HOOKS_WAIT: u32 = if cfg!(test) { 1 } else { 5 };

/// Abort: take the staged file away.
const ABORT: &str = r#"rm -f "$1"
"#;

/// A step on a staged file, refusing any path that is not one of the stage's own names.
fn guarded(step: &str, path: &str) -> String {
    let step = step
        .replace("MARKER", RELAY_MARKER)
        .replace("HOOKS_WAIT", &HOOKS_WAIT.to_string());
    let script = format!(
        "set -eu\nd=\"$HOME/.local/bin\"\n\
         case $1 in \"$d\"/.qoop-install.*) ;; *) echo 'not a staged install' >&2; exit 2;; esac\n\
         case ${{1#\"$d\"/.qoop-install.}} in ''|*/*) echo 'not a staged install' >&2; exit 2;; esac\n{step}"
    );
    format!("sh -c {} qoop {}", shell_quote(&script), shell_quote(path))
}

/// What putting this version of qoop on a machine came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    /// The version the qoop on its disk says it is now, which its daemon is asked to move
    /// to: this one after a swap, or whatever was there when it was already as new. The
    /// second is what went wrong refreshing its hooks and skills there, when anything did.
    OnDisk(String, Option<String>),
    /// No release of this version could be read, which a build from source between
    /// releases is: nothing was sent, and there is nothing to tell anybody.
    NoRelease,
}

/// Put the release of `version` in place of the older qoop at `target`, for its daemon
/// to move onto. The interface asks for the version it is;
/// `qoop update` for the one it has just installed.
///
/// Only a tagged release goes, never the running binary: a same-platform Mac would
/// otherwise be handed whatever was built here last. The qoop replaced is the one
/// `remote_command` runs, swapped atomically beside itself, and only while it still says it
/// is the version this asked about; one that changed meanwhile (another window or another
/// Mac swapped first) counts as done. `reload` is whether the bridge service there is put back
/// on the new file at once: only for an update a person asked for. A qoop there as new as this one, or newer, is left
/// alone: nothing is ever moved backwards.
pub async fn update(target: &str, version: &str, reload: bool) -> io::Result<Update> {
    let Probe::Ready { version: disk } = ask(target, false).await? else {
        return Err(io::Error::other("no qoop is there any more"));
    };
    if !qoop_runtime::paths::is_newer_version(version, &disk) {
        return Ok(Update::OnDisk(disk, None));
    }
    let platform = platform_of(target).await?;
    let asset = qoop_runtime::release::asset_for(platform.os, platform.arch)
        .ok_or_else(|| io::Error::other("no qoop is built for that machine"))?;
    let tag = version.to_string();
    let release =
        tokio::task::spawn_blocking(move || qoop_runtime::release::fetch_tagged(&tag, asset))
            .await
            .map_err(io::Error::other)?;
    let release = match release {
        Ok(release) => release,
        Err(e) => {
            let anonymous = qoop_runtime::release::reads_github()
                && tokio::task::spawn_blocking(qoop_runtime::release::github_token)
                    .await
                    .map_err(io::Error::other)?
                    .is_none();
            return no_release(e, anonymous);
        }
    };
    // That machine fetches the release itself, so neither the download nor the copy crosses
    // this one's link, and a refusal there costs nothing. GitHub's API is left out: its files
    // may need this person's token, which never leaves here.
    let asked = release.clone();
    let sum = tokio::task::spawn_blocking(move || qoop_runtime::release::checksum(&asked))
        .await
        .map_err(io::Error::other)?;
    let pulled = match sum {
        Ok(sum) if !qoop_runtime::release::reads_github() => {
            let from = Source::Url(&release.asset_url, &sum);
            let command = swap_command(&disk, version, from, reload);
            Some(
                run_within(
                    transport(target, false),
                    &command,
                    None,
                    OPEN_DEADLINE + FETCH_THERE + SET_UP_THERE,
                )
                .await?,
            )
        }
        _ => None,
    };
    let swapped = match pulled {
        Some(answer) if answer.status != Some(CANNOT_FETCH) => answer,
        // It could not (no curl, no way out, the wrong bytes): sent from here instead. A
        // release that is there but fails its checksum, or has none, is said: it is not the
        // quiet case of a build that has no release at all.
        _ => {
            let fetch = move || qoop_runtime::release::fetch_binary(&release);
            let binary = tokio::task::spawn_blocking(fetch)
                .await
                .map_err(io::Error::other)?
                .map_err(io::Error::other)?;
            let command = swap_command(&disk, version, Source::Stdin(binary.len()), reload);
            run(target, &command, Some(binary)).await?
        }
    };
    // Another window or another Mac swapped first, maybe to another version than this one:
    // what is on disk now is asked again, and that is what its daemon moves to.
    if swapped.status == Some(SWAPPED_MEANWHILE) {
        let Probe::Ready { version } = ask(target, false).await? else {
            return Err(io::Error::other("no qoop is there any more"));
        };
        return Ok(Update::OnDisk(version, None));
    }
    // Lines the remote printed after the marker: plain, and as one line each of its own.
    let warning = swapped
        .answer()?
        .lines()
        .map(plain)
        .collect::<Vec<_>>()
        .join("; ");
    Ok(Update::OnDisk(
        version.to_string(),
        (!warning.is_empty()).then_some(warning),
    ))
}

/// What a release of this version that could not be read comes to. Only a release that
/// is not there is the quiet case: the tag answers 404, or the release has no binary for
/// that machine. Anything else (no network, a limit reached, an answer that is not the
/// API's) is said, and so is a 404 asked of GitHub without a token, since that repository is
/// private and without one nothing is found at all.
fn no_release(error: String, anonymous: bool) -> io::Result<Update> {
    if error.contains("the release carries no") {
        return Ok(Update::NoRelease);
    }
    if error.contains("returned error: 404") {
        if anonymous {
            return Err(io::Error::other(format!(
                "{error}; the releases are private, so this Mac needs a GitHub token: run \
                 `gh auth login` or set GH_TOKEN"
            )));
        }
        return Ok(Update::NoRelease);
    }
    Err(io::Error::other(error))
}

/// What an automatic swap says when that machine turned automatic updates off: a choice made
/// there, which the interface does not show as a failure.
pub const TURNED_OFF_THERE: &str = "automatic updates are turned off there";

/// The exit status `SWAP` gives when the qoop there is no longer the one asked about.
const SWAPPED_MEANWHILE: i32 = 6;

/// The exit status `SWAP` gives when that machine could not fetch the release itself.
const CANNOT_FETCH: i32 = 9;

/// How long that machine's own download may take.
const FETCH_THERE: Duration = Duration::from_secs(60);

/// What is left on top of it for the rest of `SWAP`: unpacking, the hooks, skills and icons and
/// the bridge's reload. Cut off there, the file is swapped and none of those has run.
const SET_UP_THERE: Duration = Duration::from_secs(120);

/// Where `SWAP` takes the new qoop from.
enum Source<'a> {
    /// The binary on stdin, this many bytes.
    Stdin(usize),
    /// The release's tarball, fetched by that machine, and the SHA-256 it must have.
    Url(&'a str, &'a str),
}

/// Swap: find the qoop `remote_command` runs, as the real file behind any link; stage the new
/// one beside it, so the rename is on one filesystem: the tarball at `$5` when there is one,
/// fetched over https and checked against the SHA-256 in `$6`, else stdin, checked against the
/// size in `$3`; check that the copy says it is `$2`; then rename it over the original, but only while the original
/// still says it is `$1`. The check and the rename hold a lock beside the file, made only
/// when it is not there by the shell itself (`set -C`, one exclusive create), so two swaps
/// never both pass the check: Ubuntu's Rust `mkdir` let two racers both through. Exits 3
/// when the place is not this user's to write, 4 when the file there is not qoop at all,
/// 5 when the copy is wrong, 6 only when another version of qoop is there now, 7 when
/// another swap holds the lock (said, not quiet: a lock left by a swap that was killed
/// would otherwise hide every update), 9 when the tarball could not be fetched there or is
/// not the one asked for (the caller then sends the binary), and leaves nothing staged and no lock of its own
/// behind. A lock older than half an hour is from a swap that was killed, and is swept: the
/// file says when it was taken, and an older qoop's lock, a directory, goes by its age.
/// Once swapped, the new qoop refreshes its hooks, skills and icon font there (it skips an
/// agent that is not on that machine); what fails is said after the marker and never fails
/// the swap.
/// It also puts the bridge service there back on the new file: launchd refuses to start a
/// service whose program file was replaced, so a macOS machine's bridge would otherwise die
/// at its next start. That reload is for a swap a person asked for (`$4` is 1): an automatic
/// one would cut a phone's live stream, so it only leaves a mark (`qoop update --mark-reload`)
/// for the daemon's own check over there to act on once nothing is connected, written right
/// after the rename so a push cut off later never loses it. An automatic swap also asks that
/// machine's own switch first and exits 8 when it is off: its `no-auto-update` file, or a
/// `config.toml` that is not plainly on (`auto = true` under `[update]`, or no `update` at
/// all); any other spelling of the key, or a file it cannot read, counts as off. The reload gets
/// `BRIDGE_WAIT` seconds, kept by a watcher since not
/// every machine has `timeout`, and a reload that fails or runs out is said like the others.
/// `qoop update` waits out exit 7 by matching its sentence ("update of qoop is in progress"),
/// so the two are reworded together.
const SWAP: &str = r#"set -eu
trap 'exit 1' HUP INT TERM PIPE
umask 022
if [ "$4" != 1 ]; then
  c=${XDG_CONFIG_HOME:-}
  case $c in /*) ;; *) c="$HOME/.config" ;; esac
  c="$c/qoop"
  off=
  if [ -e "$c/no-auto-update" ]; then off=1
  elif [ -e "$c/config.toml" ]; then
    [ -r "$c/config.toml" ] && awk '{ sub(/#.*/, ""); gsub(/[ \t\r]/, "") }
/^\[/ { s = $0; if (s != "[update]" && s ~ /update/) off = 1; next }
s == "" && /^[^=]*update[^=]*=/ { off = 1 }
s == "[update]" && /=/ && $0 != "auto=true" { off = 1 }
END { exit off }' "$c/config.toml" || off=1
  fi
  [ -z "$off" ] || { echo "TURNED_OFF" >&2; exit 8; }
fi
r=
for q in qoop "$HOME/.local/bin/qoop" "$HOME/.cargo/bin/qoop" qoro "$HOME/.local/bin/qoro" "$HOME/.cargo/bin/qoro"; do
  p=$(command -v "$q") && { r=$(readlink -f "$p") || { echo "cannot resolve $p" >&2; exit 3; }; break; }
done
[ -n "$r" ] && [ -f "$r" ] || { echo "no qoop file to replace" >&2; exit 3; }
d=$(dirname "$r")
[ -O "$d" ] && [ -w "$d" ] || { echo "$d is not this user's to write" >&2; exit 3; }
l="$d/.qoop-swap.lock"
find "$d" -maxdepth 1 -name .qoop-swap.lock -type d -mmin +30 -exec rmdir {} + 2>/dev/null || true
now=$(date +%s)
if [ -f "$l" ]; then
  at=
  read -r at < "$l" 2>/dev/null || true
  case $at in ''|*[!0-9]*) at=$now ;; esac
  [ $((now - at)) -le 1800 ] || rm -f "$l"
fi
t=
g=
h=
trap '[ -z "$t" ] || rm -f "$t"; [ -z "$g" ] || rm -f "$g"; [ -z "$h" ] || rm -f "$l"' EXIT
( set -C; echo "$now" > "$l" ) 2>/dev/null || { echo "another update of qoop is in progress there; try again later" >&2; exit 7; }
h=1
v=$("$r" --version 2>/dev/null) || v=
case $v in "qoop $1"|"qoro $1") ;; "qoop "*|"qoro "*) echo "qoop changed meanwhile" >&2; exit 6;; *) echo "$r is not qoop" >&2; exit 4;; esac
t=$(mktemp "$d/.qoop-install.XXXXXX")
if [ -n "$5" ]; then
  g=$(mktemp "$d/.qoop-install.XXXXXX")
  case $5 in file://*) only=file ;; *) only=https ;; esac
  curl -fsSL --proto "=$only" --connect-timeout 10 --max-time FETCH_THERE -o "$g" "$5" 2>/dev/null &&
    sum=$( { sha256sum "$g" 2>/dev/null || shasum -a 256 "$g" 2>/dev/null; } | cut -d' ' -f1) &&
    [ "$sum" = "$6" ] && tar -xzOf "$g" qoop > "$t" 2>/dev/null ||
    { echo "the release could not be fetched there" >&2; exit 9; }
  rm -f "$g"
  g=
else
  cat > "$t"
  [ "$(wc -c < "$t" | tr -d ' ')" = "$3" ] || { echo "the copy arrived incomplete" >&2; exit 5; }
fi
chmod 755 "$t"
[ "$("$t" --version 2>/dev/null)" = "qoop $2" ] || { echo "the copy is not qoop $2" >&2; exit 5; }
mv -f "$t" "$r"
t=
h=
rm -f "$l" || true
[ "$4" = 1 ] || "$r" update --mark-reload </dev/null >/dev/null 2>&1 || true
printf '%s\n' MARKER
for w in hooks skills icons; do
  "$r" "$w" install </dev/null >/dev/null 2>&1 || echo "the $w there were not refreshed: run qoop $w install on it"
done
[ "$4" = 1 ] || exit 0
"$r" bridge reload </dev/null >/dev/null 2>&1 &
b=$!
( sleep BRIDGE_WAIT; kill "$b" ) >/dev/null 2>&1 &
k=$!
wait "$b" || echo "the bridge there was not reloaded: run qoop bridge reload on it"
kill "$k" 2>/dev/null || true
"#;

/// How long the bridge reload at the end of `SWAP` may take. A second in tests, so one that
/// hangs can be seen to be cut off.
const BRIDGE_WAIT: u32 = if cfg!(test) { 1 } else { 15 };

/// The ssh command for `SWAP`, from the version on disk to `new`, taken from `from`.
/// `reload` (`$4`) is both "reload the bridge now" and "a person asked for this"; every
/// automatic push sends false, so the two are kept as one.
// ponytail: the switch is read from the ssh shell's `XDG_CONFIG_HOME`, which may differ from
// the daemon's there; that daemon's own Rust reader still calls off a move a miss lets through.
fn swap_command(disk: &str, new: &str, from: Source, reload: bool) -> String {
    let (size, url, sum) = match from {
        Source::Stdin(size) => (size.to_string(), "", ""),
        Source::Url(url, sum) => (String::new(), url, sum),
    };
    format!(
        "sh -c {} qoop {} {} {} {} {} {}",
        shell_quote(
            &SWAP
                .replace("TURNED_OFF", TURNED_OFF_THERE)
                .replace("MARKER", RELAY_MARKER)
                .replace("BRIDGE_WAIT", &BRIDGE_WAIT.to_string())
                .replace("FETCH_THERE", &FETCH_THERE.as_secs().to_string())
        ),
        shell_quote(disk),
        shell_quote(new),
        shell_quote(&size),
        if reload { "1" } else { "0" },
        shell_quote(url),
        shell_quote(sum)
    )
}

/// The binary to send: this one when it is the same platform and it is macOS, where one
/// build runs on every machine of that arch; otherwise the release of this version for that
/// platform, and this one only when no such release exists and the platforms match.
async fn binary_for(p: Platform) -> io::Result<Vec<u8>> {
    let same = (p.os, p.arch) == (std::env::consts::OS, std::env::consts::ARCH);
    if same && p.os == "macos" {
        return running_binary();
    }
    let asset = qoop_runtime::release::asset_for(p.os, p.arch)
        .ok_or_else(|| io::Error::other("no qoop is built for that machine"))?;
    let version = env!("CARGO_PKG_VERSION");
    let release =
        tokio::task::spawn_blocking(move || qoop_runtime::release::fetch_tagged(version, asset))
            .await
            .map_err(io::Error::other)?;
    let release = match release {
        Ok(release) => release,
        // No release of this version for it, which a build from source is: this binary is
        // the only one that fits, and the platform matches.
        Err(_) if same => return running_binary(),
        Err(e) => return Err(io::Error::other(e)),
    };
    // A release that exists but fails its checksum never falls back to anything.
    tokio::task::spawn_blocking(move || qoop_runtime::release::fetch_binary(&release))
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)
}

/// This binary's own bytes. On Linux through `/proc/self/exe`, which still reads the
/// running file after it was replaced on disk; elsewhere the file the path resolves to.
fn running_binary() -> io::Result<Vec<u8>> {
    if cfg!(target_os = "linux") {
        std::fs::read("/proc/self/exe")
    } else {
        std::fs::read(std::fs::canonicalize(std::env::current_exe()?)?)
    }
}

/// Something a remote said, as one plain line of at most 200 characters.
///
/// Control characters go, and so do the invisible ones that reorder or hide text, which
/// could make a refusal read as something else: what a remote prints reaches a terminal
/// as a command otherwise. Everything of a remote's that is shown goes through this.
pub fn plain(text: &str) -> String {
    whole(text).chars().take(200).collect()
}

/// [`plain`] at its whole length, for what a person asked to read.
pub fn whole(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

/// What one remote command did: its exit status, what it printed after the marker if it
/// got that far, and the last thing it said on stderr, as plain text.
struct Answer {
    status: Option<i32>,
    marked: Option<String>,
    said: String,
}

impl Answer {
    /// What came after the marker, when the command also succeeded.
    fn answer(self) -> io::Result<String> {
        let said = |otherwise: &str| {
            io::Error::other(if self.said.is_empty() {
                otherwise.to_string()
            } else {
                self.said.clone()
            })
        };
        match (&self.marked, self.status) {
            (None, _) => Err(said(&match self.status {
                Some(code) => format!("ssh failed (exit {code})"),
                None => "ssh failed".to_string(),
            })),
            (Some(_), Some(0)) => Ok(self.marked.clone().unwrap_or_default()),
            (Some(_), _) => Err(said("qoop there did not answer")),
        }
    }
}

/// Run `command` on the machine at `target`, with `input` on its stdin when given.
///
/// Output is read to a bound, not to the end: the other end is a machine the person only
/// just typed the address of, and a shell that prints forever would otherwise be held
/// here whole. The deadline grows with the input, at a floor of 32 KiB a second, and each
/// block of input must be taken within 30 seconds, so a stalled link fails without a slow
/// one being cut off.
async fn run(target: &str, command: &str, input: Option<Vec<u8>>) -> io::Result<Answer> {
    run_over(transport(target, false), command, input).await
}

/// How a command reaches `target`: never asking, and taking a host key not seen before only on
/// the `first` contact. Everything after it finds the key that one stored.
fn transport(target: &str, first: bool) -> SshTransport {
    let mut transport = SshTransport::new(target).batch();
    if first {
        transport = transport.accept_new_host();
    }
    match control_path() {
        Some(path) => transport.with_control_path(path),
        None => transport,
    }
}

async fn run_over(
    transport: SshTransport,
    command: &str,
    input: Option<Vec<u8>>,
) -> io::Result<Answer> {
    let size = input.as_ref().map_or(0, Vec::len) as u64;
    let deadline = OPEN_DEADLINE + Duration::from_secs(size / (32 * 1024));
    run_within(transport, command, input, deadline).await
}

/// `run_over`, with its deadline handed in: for a command that works for a while on its own.
async fn run_within(
    transport: SshTransport,
    command: &str,
    input: Option<Vec<u8>>,
    deadline: Duration,
) -> io::Result<Answer> {
    let argv = transport.argv(command);
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let out = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("ssh has no stdout"))?;
    let err = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("ssh has no stderr"))?;
    let stdin = child.stdin.take();
    let limit = MARKER_LIMIT as u64;
    let finished = tokio::time::timeout(deadline, async {
        let feed = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                for block in input.chunks(64 * 1024) {
                    tokio::time::timeout(Duration::from_secs(30), stdin.write_all(block))
                        .await
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::TimedOut, "the copy stalled")
                        })??;
                }
                // Dropped here: the end of input is what tells the remote the copy is whole.
            }
            Ok::<(), io::Error>(())
        };
        let (mut out, mut err) = (out.take(limit), err.take(limit));
        let (fed, a, b) = tokio::join!(
            feed,
            out.read_to_end(&mut stdout),
            err.read_to_end(&mut stderr)
        );
        // Closed before waiting: a remote still printing past the bound gets a broken pipe
        // now rather than a full one it would sit on until the deadline.
        drop((out, err));
        a?;
        b?;
        let status = child.wait().await?;
        // A copy cut short is reported by the remote's own words when it said any.
        if let Err(e) = fed
            && status.success()
        {
            return Err(e);
        }
        Ok(status)
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "the machine did not answer in time",
        )
    })??;
    // What ssh or the remote said, as one plain line: it is shown on the status line, and
    // an escape in it would reach this terminal as a command.
    let said = plain(
        String::from_utf8_lossy(&stderr)
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or_default(),
    );
    let text = String::from_utf8_lossy(&stdout);
    Ok(Answer {
        status: finished.code(),
        marked: text
            .split_once(RELAY_MARKER)
            .map(|(_, after)| after.trim().to_string()),
        said: said.trim().to_string(),
    })
}

/// Read up to and including the marker line, keeping every byte after it buffered.
///
/// A line is compared whole after trimming, so a banner that happens to contain the marker
/// text inside a longer line is still a banner.
async fn skip_to_marker<R>(out: &mut BufReader<R>) -> io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut seen = 0usize;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut *out)
            .take((MARKER_LIMIT - seen) as u64 + 1)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the remote closed the connection before qoop started",
            ));
        }
        seen += n;
        if line.trim_ascii() == RELAY_MARKER.as_bytes() {
            return Ok(());
        }
        if seen > MARKER_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the remote shell printed too much before qoop started",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn skip(input: &'static [u8]) -> (io::Result<()>, Vec<u8>) {
        let mut out = BufReader::new(input);
        let result = skip_to_marker(&mut out).await;
        let mut rest = Vec::new();
        let _ = out.read_to_end(&mut rest).await;
        (result, rest)
    }

    /// What a remote says is shown as plain text: no escape, no hidden reordering, bounded.
    #[test]
    fn what_a_remote_says_is_plain() {
        assert_eq!(plain("a\u{1b}[31mb\u{202E}c\u{7}"), "a[31mbc");
        assert_eq!(plain(&"x".repeat(500)).len(), 200);
        assert_eq!(whole("a\u{1b}[31mb\u{202E}c\u{7}"), "a[31mbc");
        assert_eq!(whole(&"x".repeat(500)).len(), 500);
    }

    /// A login banner, then the marker, then binary protocol bytes: the banner goes, and
    /// every byte after the marker survives, including the ones already buffered.
    #[tokio::test]
    async fn a_banner_is_skipped_and_the_protocol_after_it_is_kept() {
        let (result, rest) =
            skip(b"Welcome to devbox\nlast login: never\n-----qoro-relay-----\n\x00\x01binary")
                .await;
        result.expect("marker found");
        assert_eq!(rest, b"\x00\x01binary");
    }

    #[tokio::test]
    async fn a_marker_inside_a_longer_line_is_not_the_marker() {
        let (result, _) = skip(b"echo -----qoro-relay----- later\n").await;
        assert_eq!(
            result.expect_err("eof").kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[tokio::test]
    async fn a_shell_that_never_starts_qoop_is_cut_off() {
        let flood: &'static [u8] = Box::leak(vec![b'x'; MARKER_LIMIT * 2].into_boxed_slice());
        let (result, _) = skip(flood).await;
        assert_eq!(
            result.expect_err("too much").kind(),
            io::ErrorKind::InvalidData
        );
    }

    /// Run one of the install steps the way ssh would, through a real `sh`, in a home of
    /// its own.
    fn step(home: &std::path::Path, command: &str, input: &[u8]) -> std::process::Output {
        use std::io::Write;
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(command)
            .env("HOME", home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input)
            .expect("write");
        child.wait_with_output().expect("output")
    }

    fn stage(home: &std::path::Path, binary: &[u8], claimed: usize) -> std::process::Output {
        let command = format!(
            "sh -c {} qoop {}",
            shell_quote(&STAGE.replace("MARKER", RELAY_MARKER)),
            shell_quote(&claimed.to_string())
        );
        step(home, &command, binary)
    }

    const FAKE: &[u8] =
        b"#!/bin/sh\necho '{\"version\":\"9.9.9\",\"codec_generation\":1,\"platform\":\"test\"}'\n";

    /// What is in `~/.local/bin`, without the `qoro` link an install leaves beside the
    /// binary for everything that still says the old name.
    fn leftovers(home: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(home.join(".local/bin"))
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|name| name != "qoro")
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The whole install on a real shell: stage writes and runs the copy under a temporary
    /// name and says where; commit links it into place and leaves nothing else behind.
    #[test]
    fn a_staged_copy_is_run_then_linked_into_place() {
        let home = tempfile::tempdir().expect("home");
        let out = stage(home.path(), FAKE, FAKE.len());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        let after = text.split_once(RELAY_MARKER).expect("marker").1.trim();
        let (path, hello) = after.split_once('\n').expect("path then hello");
        assert!(path.contains("/.local/bin/.qoop-install."), "{path}");
        assert!(hello.contains("\"version\":\"9.9.9\""), "{hello}");
        assert!(
            !home.path().join(".local/bin/qoop").exists(),
            "linked before commit"
        );

        let out = step(home.path(), &guarded(COMMIT, path), b"");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read(home.path().join(".local/bin/qoop")).expect("qoop"),
            FAKE
        );
        assert_eq!(leftovers(home.path()), vec!["qoop".to_string()]);
        let old = home.path().join(".local/bin/qoro");
        assert_eq!(
            std::fs::read_link(old).expect("the old name"),
            std::path::Path::new("qoop")
        );
    }

    /// The qoop just linked into place installs its hooks and skills; one that arrived meanwhile
    /// is not asked to.
    #[test]
    fn a_fresh_install_sets_up_its_hooks_and_skills() {
        let home = tempfile::tempdir().expect("home");
        let binary = noting("0.0.2");
        let out = stage(home.path(), &binary, binary.len());
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout);
        let after = text.split_once(RELAY_MARKER).expect("marker").1.trim();
        let (path, _) = after.split_once('\n').unwrap_or((after, ""));
        let out = step(home.path(), &guarded(COMMIT, path), b"");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join("ran")).expect("ran"),
            "hooks install\nskills install\nicons install\n"
        );

        let other = tempfile::tempdir().expect("home");
        let bin = other.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let staged = bin.join(".qoop-install.abc123");
        std::fs::write(&staged, &binary).expect("staged");
        std::fs::write(bin.join("qoop"), &binary).expect("theirs");
        let out = step(
            other.path(),
            &guarded(COMMIT, &staged.to_string_lossy()),
            b"",
        );
        assert!(out.status.success());
        assert!(
            !other.path().join("ran").exists(),
            "a qoop that was already there was run"
        );
    }

    /// A hooks step that hangs is cut off, and neither it nor the wait fails the install.
    #[test]
    fn a_hanging_hooks_step_does_not_fail_the_install() {
        let home = tempfile::tempdir().expect("home");
        let hangs = b"#!/bin/sh\ncase \"$1\" in\n--version) echo 'qoop 0.0.2';;\n\
             hooks|skills|icons) echo \"$*\" >> \"$HOME/ran\"; [ \"$1\" = hooks ] && exec sleep 30; exit 1;;\nesac\n";
        let out = stage(home.path(), hangs, hangs.len());
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout);
        let after = text.split_once(RELAY_MARKER).expect("marker").1.trim();
        let (path, _) = after.split_once('\n').unwrap_or((after, ""));
        let started = std::time::Instant::now();
        let out = step(home.path(), &guarded(COMMIT, path), b"");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert!(home.path().join(".local/bin/qoop").exists());
        // The skills step still ran after the hooks step was cut off, and its failure is quiet.
        assert_eq!(
            std::fs::read_to_string(home.path().join("ran")).expect("ran"),
            "hooks install\nskills install\nicons install\n"
        );
    }

    /// A copy that arrived short is never run and never left behind.
    #[test]
    fn a_copy_cut_short_leaves_nothing() {
        let home = tempfile::tempdir().expect("home");
        let out = stage(home.path(), &FAKE[..10], FAKE.len());
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("incomplete"));
        assert!(
            leftovers(home.path()).is_empty(),
            "{:?}",
            leftovers(home.path())
        );
    }

    /// A binary that does not run there is refused before anything is linked.
    #[test]
    fn a_copy_that_does_not_run_leaves_nothing() {
        let home = tempfile::tempdir().expect("home");
        let broken = b"#!/bin/sh\nexit 1\n";
        let out = stage(home.path(), broken, broken.len());
        assert!(!out.status.success());
        assert!(
            leftovers(home.path()).is_empty(),
            "{:?}",
            leftovers(home.path())
        );
    }

    /// An existing qoop is never replaced, and a link to nothing is named for what it is.
    #[test]
    fn an_existing_qoop_is_never_touched() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        std::fs::write(bin.join("qoop"), b"theirs").expect("theirs");
        let out = stage(home.path(), FAKE, FAKE.len());
        assert!(!out.status.success());
        assert_eq!(std::fs::read(bin.join("qoop")).expect("qoop"), b"theirs");

        std::fs::remove_file(bin.join("qoop")).expect("rm");
        std::os::unix::fs::symlink("/nonexistent/qoop", bin.join("qoop")).expect("link");
        let out = stage(home.path(), FAKE, FAKE.len());
        assert!(String::from_utf8_lossy(&out.stderr).contains("link to nothing"));

        // An install from before the rename is an install too.
        std::fs::remove_file(bin.join("qoop")).expect("rm");
        std::fs::write(bin.join("qoro"), b"theirs").expect("old");
        let out = stage(home.path(), FAKE, FAKE.len());
        assert!(!out.status.success());
        assert!(!bin.join("qoop").exists());
    }

    /// An unseen host key is taken on the first contact only: every later command, an update
    /// with nobody there among them, leaves the person's own ssh settings as they are.
    #[test]
    fn only_the_first_contact_takes_a_new_host_key() {
        let trusts = |first| {
            transport("host", first)
                .argv("true")
                .iter()
                .any(|a| a.starts_with("StrictHostKeyChecking"))
        };
        assert!(trusts(true));
        assert!(!trusts(false));
    }

    /// An ssh that cannot get in says why, and that is what is shown; with nothing said, the
    /// exit status is.
    #[test]
    fn a_failed_ssh_carries_its_own_reason_or_at_least_its_status() {
        let said = |status, said: &str| {
            Answer {
                status,
                marked: None,
                said: said.to_string(),
            }
            .answer()
            .expect_err("ssh did not get in")
            .to_string()
        };
        assert_eq!(
            said(
                Some(255),
                "ssh: connect to host a port 22: Connection refused"
            ),
            "ssh: connect to host a port 22: Connection refused"
        );
        assert_eq!(said(Some(255), ""), "ssh failed (exit 255)");
        assert_eq!(said(None, ""), "ssh failed");
    }

    /// A qoop that says it is `version`, as a script.
    fn says(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho 'qoop {version}'\n").into_bytes()
    }

    /// Run `SWAP` from `disk` to `new` with `binary` on stdin, in a home of its own and on a
    /// PATH with no qoop on it: the one found is the home's, never one of this machine's.
    fn swap(home: &std::path::Path, disk: &str, new: &str, binary: &[u8]) -> std::process::Output {
        swap_with(home, disk, new, binary, true)
    }

    fn swap_with(
        home: &std::path::Path,
        disk: &str,
        new: &str,
        binary: &[u8],
        reload: bool,
    ) -> std::process::Output {
        use std::io::Write;
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(swap_command(disk, new, Source::Stdin(binary.len()), reload))
            .env("HOME", home)
            .env_remove("XDG_CONFIG_HOME")
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        // A refusal before the copy closes stdin early: the broken pipe is expected.
        let _ = child.stdin.take().expect("stdin").write_all(binary);
        child.wait_with_output().expect("output")
    }

    fn installed(home: &std::path::Path, what: &[u8]) -> std::path::PathBuf {
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let qoop = bin.join("qoop");
        qoop_testkit::write_program(&qoop, what);
        qoop
    }

    /// An older qoop is replaced by the new one, in place, with nothing else left there.
    #[test]
    fn swap_replaces_an_older_qoop() {
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains(RELAY_MARKER));
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.2"));
        assert_eq!(leftovers(home.path()), vec!["qoop".to_string()]);
    }

    /// A machine that was never updated since the rename has its binary as `qoro`, saying
    /// `qoro <version>`: found, accepted as the one asked about, and replaced where it is.
    #[test]
    fn swap_replaces_a_qoro_from_before_the_rename() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let qoro = bin.join("qoro");
        qoop_testkit::write_program(&qoro, "#!/bin/sh\necho 'qoro 0.0.1'\n");
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&qoro).expect("qoro"), says("0.0.2"));
    }

    /// A qoop that says it is `version`, notes each `hooks`, `skills` or `bridge` call in
    /// `$HOME/ran`, fails `skills` when `$HOME/skills-fail` exists, and `bridge` when
    /// `$HOME/bridge-fail` does or hangs it when `$HOME/bridge-hang` does.
    fn noting(version: &str) -> Vec<u8> {
        format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'qoop {version}';;\n\
             hooks|skills|icons|bridge|update) echo \"$*\" >> \"$HOME/ran\"; \
             [ \"$1\" = skills ] && [ -e \"$HOME/skills-fail\" ] && exit 1; \
             [ \"$1\" = bridge ] && [ -e \"$HOME/bridge-hang\" ] && exec sleep 30; \
             [ \"$1\" = bridge ] && [ -e \"$HOME/bridge-fail\" ] && exit 1; exit 0;;\nesac\n"
        )
        .into_bytes()
    }

    /// An automatic swap never reloads the bridge there (a phone's live stream would be cut
    /// with nobody asked): it leaves the mark for that machine's own check, and the hooks
    /// and skills are refreshed as ever.
    #[test]
    fn an_automatic_swap_marks_the_bridge_for_later_instead_of_reloading_it() {
        let home = tempfile::tempdir().expect("home");
        installed(home.path(), &says("0.0.1"));
        let out = swap_with(home.path(), "0.0.1", "0.0.2", &noting("0.0.2"), false);
        assert!(out.status.success());
        assert_eq!(
            std::fs::read_to_string(home.path().join("ran")).expect("ran"),
            "update --mark-reload\nhooks install\nskills install\nicons install\n"
        );
    }

    /// An automatic swap asks that machine's own switch first: off, or anything that is not
    /// plainly on, swaps nothing and says so (exit 8); a swap a person asked for goes ahead.
    #[test]
    fn an_automatic_swap_leaves_a_machine_that_turned_updates_off() {
        let off = |config: Option<&str>, file: bool, reload: bool| {
            let home = tempfile::tempdir().expect("home");
            let qoop = installed(home.path(), &says("0.0.1"));
            let dir = home.path().join(".config/qoop");
            std::fs::create_dir_all(&dir).expect("config dir");
            if let Some(text) = config {
                std::fs::write(dir.join("config.toml"), text).expect("config");
            }
            if file {
                std::fs::write(dir.join("no-auto-update"), "").expect("opt out");
            }
            let out = swap_with(home.path(), "0.0.1", "0.0.2", &says("0.0.2"), reload);
            let kept = std::fs::read(&qoop).expect("qoop") == says("0.0.1");
            if kept {
                assert_eq!(out.status.code(), Some(8), "{config:?}");
                assert!(String::from_utf8_lossy(&out.stderr).contains("turned off there"));
            }
            kept
        };
        for text in [
            "[update]\nauto = false\n",
            "[ update ]\r\nauto=false\r\n",
            "update.auto = false\n",
            "update = { auto = false }\n",
            "[update]\n\"auto\" = false\n",
            "[update]\nauto = \"no\"\n",
            "[update]\n'auto' = false\n",
            "'update'.auto = false\n",
        ] {
            assert!(off(Some(text), false, false), "{text:?} read as on");
        }
        assert!(off(None, true, false), "the old file read as on");
        for text in [
            "",
            "theme = \"dark\"\n[agents]\nup = \"npm update\"\n",
            "[update]\nauto = true # yes\n",
            "[ update ]\r\nauto=true\r\n",
            "[agents]\nupdate = \"x\"\n",
        ] {
            assert!(!off(Some(text), false, false), "{text:?} read as off");
        }
        assert!(!off(None, false, false), "no file read as off");
        assert!(
            !off(Some("[update]\nauto = false\n"), true, true),
            "a hand update refused"
        );
    }

    /// That machine takes the release itself when it can: nothing on stdin, and only the bytes
    /// whose checksum it was given. Otherwise it says so and keeps what it has, for the caller
    /// to send the binary; and one that turned updates off says that before it fetches.
    #[test]
    fn swap_fetches_the_release_itself_and_only_the_one_asked_for() {
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let files = tempfile::tempdir().expect("files");
        qoop_testkit::write_program(&files.path().join("qoop"), says("0.0.2"));
        let sh = |script: &str| {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", script])
                .current_dir(files.path())
                .env("HOME", home.path())
                .env_remove("XDG_CONFIG_HOME")
                .env("PATH", "/usr/bin:/bin")
                .stdin(std::process::Stdio::null())
                .output()
                .expect("sh");
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        };
        let (_, sum) = sh(
            "tar -czf q.tar.gz qoop; { sha256sum q.tar.gz 2>/dev/null || shasum -a 256 q.tar.gz; } | cut -d' ' -f1",
        );
        let url = format!("file://{}/q.tar.gz", files.path().display());
        let pull = |url: &str, sum: &str, reload: bool| {
            sh(&swap_command(
                "0.0.1",
                "0.0.2",
                Source::Url(url, sum),
                reload,
            ))
            .0
        };
        let left = || {
            let bin = std::fs::read_dir(home.path().join(".local/bin")).expect("bin");
            bin.count()
        };
        let gone = format!("{url}.gone");
        for (url, sum) in [(url.as_str(), "0".repeat(64)), (&gone, sum.trim().into())] {
            assert_eq!(pull(url, &sum, true), Some(CANNOT_FETCH), "{url}");
            assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.1"));
            assert_eq!(left(), 1, "something staged was left behind");
        }
        let off = home.path().join(".config/qoop");
        std::fs::create_dir_all(&off).expect("config dir");
        std::fs::write(off.join("no-auto-update"), "").expect("opt out");
        assert_eq!(pull(&gone, sum.trim(), false), Some(8));

        assert_eq!(pull(&url, sum.trim(), true), Some(0));
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.2"));
        assert_eq!(left(), 1);
    }

    /// The qoop just put there refreshes its hooks and skills and reloads its bridge, and a
    /// failure of any is said after the marker without failing the swap.
    #[test]
    fn swap_refreshes_hooks_and_skills_and_says_what_failed() {
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let out = swap(home.path(), "0.0.1", "0.0.2", &noting("0.0.2"));
        assert!(out.status.success());
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(said.split_once(RELAY_MARKER).expect("marker").1.trim(), "");
        assert_eq!(
            std::fs::read_to_string(home.path().join("ran")).expect("ran"),
            "hooks install\nskills install\nicons install\nbridge reload\n"
        );
        assert_eq!(std::fs::read(&qoop).expect("qoop"), noting("0.0.2"));

        installed(home.path(), &says("0.0.1"));
        std::fs::write(home.path().join("skills-fail"), "").expect("flag");
        std::fs::write(home.path().join("bridge-fail"), "").expect("flag");
        let out = swap(home.path(), "0.0.1", "0.0.2", &noting("0.0.2"));
        assert!(out.status.success(), "a refresh must never fail the swap");
        let said = String::from_utf8_lossy(&out.stdout);
        let after = said.split_once(RELAY_MARKER).expect("marker").1.trim();
        assert!(after.contains("skills there were not refreshed"), "{after}");
        assert!(after.contains("bridge there was not reloaded"), "{after}");
        assert!(!after.contains("hooks"), "{after}");
        assert_eq!(std::fs::read(&qoop).expect("qoop"), noting("0.0.2"));
    }

    /// The swap lock is let go as soon as the file is replaced, not after the hooks, the skills
    /// and a bridge reload that may take its whole wait: another update meets no lock while
    /// they run.
    #[test]
    fn swap_lets_go_of_its_lock_before_it_refreshes_anything() {
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        // Notes, each time it is asked for hooks, skills, icons or the bridge, whether the lock
        // directory beside the file is still there.
        let probing = "#!/bin/sh\ncase \"$1\" in\n--version) echo 'qoop 0.0.2';;\n\
             hooks|skills|icons|bridge) [ -e \"$HOME/.local/bin/.qoop-swap.lock\" ] \
             && echo \"held during $1\" >> \"$HOME/held\"; exit 0;;\nesac\n";
        let out = swap(home.path(), "0.0.1", "0.0.2", probing.as_bytes());
        assert!(out.status.success());
        assert_eq!(std::fs::read(&qoop).expect("qoop"), probing.as_bytes());
        assert!(
            !home.path().join("held").exists(),
            "the lock was held while the new qoop refreshed things: {:?}",
            std::fs::read_to_string(home.path().join("held"))
        );
        assert!(
            !home.path().join(".local/bin/.qoop-swap.lock").exists(),
            "the lock was left behind"
        );
    }

    /// A reload that hangs is cut off, said, and does not fail the swap or hold it.
    #[test]
    fn swap_cuts_off_a_bridge_reload_that_hangs() {
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        std::fs::write(home.path().join("bridge-hang"), "").expect("flag");
        let started = std::time::Instant::now();
        let out = swap(home.path(), "0.0.1", "0.0.2", &noting("0.0.2"));
        assert!(out.status.success());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the reload was waited out"
        );
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(said.contains("bridge there was not reloaded"), "{said}");
        assert_eq!(std::fs::read(&qoop).expect("qoop"), noting("0.0.2"));
    }

    /// A qoop that is a link has the file behind it replaced, and stays a link.
    #[test]
    fn swap_follows_a_link_and_keeps_it_a_link() {
        let home = tempfile::tempdir().expect("home");
        let real = home.path().join("opt");
        std::fs::create_dir_all(&real).expect("opt");
        let target = real.join("qoop");
        qoop_testkit::write_program(&target, says("0.0.1"));
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        std::os::unix::fs::symlink(&target, bin.join("qoop")).expect("link");
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            std::fs::symlink_metadata(bin.join("qoop"))
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&target).expect("qoop"), says("0.0.2"));
        let left: Vec<_> = std::fs::read_dir(&real).expect("opt").flatten().collect();
        assert_eq!(left.len(), 1, "something was left staged beside the file");
    }

    /// Whatever it refuses, the file there is untouched and nothing is left staged: another
    /// program (an error, never read as a swap done elsewhere), a qoop of another version
    /// than asked about (which another swap put there meanwhile), a link to nothing, a place
    /// this user cannot write, and a copy that is not the version it claims.
    #[test]
    fn swap_refuses_and_leaves_nothing() {
        let check = |home: &std::path::Path, out: std::process::Output, code: i32| {
            assert_eq!(
                out.status.code(),
                Some(code),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!String::from_utf8_lossy(&out.stdout).contains(RELAY_MARKER));
            let left = leftovers(home);
            assert!(
                left.iter().all(|name| !name.starts_with(".qoop-")),
                "{left:?}"
            );
        };

        let home = tempfile::tempdir().expect("home");
        let other = b"#!/bin/sh\necho hello\n";
        let qoop = installed(home.path(), other);
        check(
            home.path(),
            swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2")),
            4,
        );
        assert_eq!(std::fs::read(&qoop).expect("qoop"), other);

        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        check(
            home.path(),
            swap(home.path(), "0.0.0", "0.0.2", &says("0.0.2")),
            SWAPPED_MEANWHILE,
        );
        check(
            home.path(),
            swap(home.path(), "0.0.1", "0.0.2", &says("0.0.3")),
            5,
        );
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.1"));

        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        std::os::unix::fs::symlink("/nonexistent/qoop", bin.join("qoop")).expect("link");
        check(
            home.path(),
            swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2")),
            3,
        );

        // Owned by another user cannot be made here without root; a directory this user
        // may not write is refused by the same line.
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let bin = home.path().join(".local/bin");
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o555))
            .expect("chmod");
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        check(home.path(), out, 3);
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.1"));

        // Another swap holds the lock: refused as one under way, and its lock is its own.
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let lock = home.path().join(".local/bin/.qoop-swap.lock");
        std::fs::create_dir(&lock).expect("lock");
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert_eq!(out.status.code(), Some(7));
        assert!(String::from_utf8_lossy(&out.stderr).contains("in progress"));
        assert!(lock.is_dir(), "another swap's lock was taken away");
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.1"));
        // One left by a swap killed long ago is swept, and the swap goes ahead.
        let touched = std::process::Command::new("touch")
            .args(["-t", "200001010000"])
            .arg(&lock)
            .status()
            .expect("touch");
        assert!(touched.success());
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.2"));
        assert_eq!(leftovers(home.path()), vec!["qoop".to_string()]);

        // The same with this qoop's own lock, a file that says when it was taken.
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let lock = home.path().join(".local/bin/.qoop-swap.lock");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        std::fs::write(&lock, format!("{now}\n")).expect("lock");
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert_eq!(out.status.code(), Some(7));
        assert!(lock.is_file(), "another swap's lock was taken away");
        std::fs::write(&lock, format!("{}\n", now - 3600)).expect("old lock");
        let out = swap(home.path(), "0.0.1", "0.0.2", &says("0.0.2"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.2"));
        assert_eq!(leftovers(home.path()), vec!["qoop".to_string()]);
    }

    /// Only a release that is not there is the quiet case; a 404 asked without a token says
    /// how to get one, and every other failure is said as it is.
    #[test]
    fn only_a_missing_release_is_quiet() {
        let missing = "no release of qoop 9.9.9 could be read: curl: (22) The requested URL \
                       returned error: 404";
        assert_eq!(
            no_release(missing.into(), false).expect("quiet"),
            Update::NoRelease
        );
        assert_eq!(
            no_release("the release carries no qoop-x.tar.gz".into(), true).expect("quiet"),
            Update::NoRelease
        );
        let said = no_release(missing.into(), true)
            .expect_err("said")
            .to_string();
        assert!(
            said.contains("gh auth login") && said.contains("GH_TOKEN"),
            "{said}"
        );
        for other in [
            "no release of qoop 9.9.9 could be read: curl: (6) Could not resolve host",
            "no release of qoop 9.9.9 could be read: curl: (22) The requested URL returned \
             error: 403",
            "the releases API answered what is not JSON: expected value",
        ] {
            for anonymous in [false, true] {
                let said = no_release(other.into(), anonymous).expect_err("said");
                assert!(said.to_string().starts_with(other), "{said}");
            }
        }
    }

    /// Two swaps racing at one qoop leave one valid new binary: exactly one swaps, the other
    /// is refused as another swap in progress (7) or done (6), and nothing is left staged
    /// or locked.
    #[test]
    fn two_swaps_at_once_leave_one_valid_qoop() {
        let home = tempfile::tempdir().expect("home");
        let qoop = installed(home.path(), &says("0.0.1"));
        let path = home.path().to_path_buf();
        let racers: Vec<_> = (0..2)
            .map(|_| {
                let home = path.clone();
                std::thread::spawn(move || swap(&home, "0.0.1", "0.0.2", &says("0.0.2")))
            })
            .collect();
        let outs: Vec<_> = racers
            .into_iter()
            .map(|racer| racer.join().expect("racer"))
            .collect();
        let mut codes: Vec<Option<i32>> = outs.iter().map(|out| out.status.code()).collect();
        codes.sort();
        // What each racer said, so a run that lets both through shows which way it went.
        let said: Vec<String> = outs
            .iter()
            .map(|out| {
                format!(
                    "{:?} out {:?} err {:?}",
                    out.status.code(),
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                )
            })
            .collect();
        assert!(
            matches!(codes.as_slice(), [Some(0), Some(SWAPPED_MEANWHILE | 7)]),
            "{codes:?}: {said:#?}"
        );
        assert_eq!(std::fs::read(&qoop).expect("qoop"), says("0.0.2"));
        assert_eq!(leftovers(home.path()), vec!["qoop".to_string()]);
    }

    /// Commit and abort act only on a stage's own names, and a qoop that appeared between
    /// the two steps is left alone and counted as done.
    #[test]
    fn commit_touches_only_its_own_staged_file() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let victim = home.path().join("keep");
        std::fs::write(&victim, b"keep").expect("keep");
        let sneaky = format!("{}/.qoop-install.x/../../keep", bin.display());
        // A bare name has no prefix to strip, and ssh runs in the home, where `keep` is.
        for path in [sneaky.as_str(), "keep"] {
            for script in [COMMIT, ABORT] {
                let out = step(home.path(), &guarded(script, path), b"");
                assert!(!out.status.success(), "{path}");
            }
        }
        assert!(
            victim.exists(),
            "a path outside the stage's names was removed"
        );

        let staged = bin.join(".qoop-install.abc123");
        std::fs::write(&staged, FAKE).expect("staged");
        std::fs::write(bin.join("qoop"), b"arrived meanwhile").expect("theirs");
        let out = step(
            home.path(),
            &guarded(COMMIT, &staged.to_string_lossy()),
            b"",
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read(bin.join("qoop")).expect("qoop"),
            b"arrived meanwhile"
        );
        assert!(!staged.exists());
    }
}
