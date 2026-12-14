//! Reading a session into a [`Digest`]: stat, parse, project, page.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use agentparse::{Agent, Session};

use crate::item::{Digest, Item, Status};
use crate::locate::Source;
use crate::project;
use crate::subagent;

/// A session of a format that is parsed whole (Gemini) and is bigger than this is not read:
/// the view says to use the terminal. Line streams (Claude, Codex, Antigravity, Grok Build, Kiro,
/// Pi) are read by their tail, so their size does not matter, and real ones run to 200 MB.
pub const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

/// The widest tail window a page may read.
pub const MAX_TAIL_BYTES: u64 = 64 * 1024 * 1024;

/// The deepest `skip` a page honours. A client that holds this many items has the chat as far
/// back as it will show; asking for more is clamped, so a hostile `u32::MAX` cannot widen the
/// parse to the whole file.
pub const MAX_SKIP: usize = 5000;

#[derive(Debug, Clone)]
pub struct Options {
    /// How much of the end of a Claude or Codex file is parsed first (default 1 MiB). The
    /// window widens by 4x per step, up to [`MAX_TAIL_BYTES`] or the whole file, until it
    /// holds `skip + limit` items.
    pub max_tail_bytes: u64,
    /// Most items returned (default 60).
    pub limit: usize,
    /// How many items, counted from the newest, the caller already holds (at most
    /// [`MAX_SKIP`]). The page is the next `limit` items older than those. The cursor is this count plus the `revision` the
    /// caller got: when the revision differs the file changed and the caller starts again at 0.
    pub skip: usize,
    /// Response budget in bytes (default 256 KiB); the oldest items of the page go first.
    /// The newest item of the page is always kept, even when it alone is over the budget, so
    /// a page is never empty because of it. A reply or a prompt is clamped to 64 KiB and any other
    /// text to 4 KiB, so that item stays bounded.
    pub max_total_bytes: usize,
    /// The directory Codex keeps its rollouts under, where the caller found the session. A
    /// subagent's rollout is looked for there. Without it the root is read off a
    /// `YYYY/MM/DD` layout, and a file outside one finds no children.
    pub codex_root: Option<std::path::PathBuf>,
    /// When the agent process that now runs the session started, in unix ms. A call that
    /// still has no result and began before it was started by an agent that is gone, so it
    /// reads `interrupted`, not `running`; so does the "agents still running" count of a turn
    /// that ended before it. `None` when the caller does not know: nothing is changed.
    pub alive_since: Option<i64>,
    /// For a subagent's page, when its spawn in the parent stopped running ([`spawn_ended`]).
    /// Claude writes the end of a background call a subagent launched to the parent file only,
    /// so in the subagent's own file it never ends: a call still running that started at or
    /// before this time reads `ok` when it has a result (its launch text) and `interrupted`
    /// when it has none. A later call belongs to a run Claude resumed and is left as it is.
    pub spawn_ended: Option<i64>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            max_tail_bytes: 1024 * 1024,
            limit: 60,
            skip: 0,
            max_total_bytes: 256 * 1024,
            codex_root: None,
            alive_since: None,
            spawn_ended: None,
        }
    }
}

/// Failures, all printable. No path appears in a message.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("session is larger than the chat view reads")]
    TooLarge,
    #[error("session not found")]
    NotFound,
    #[error("cannot read session: {0}")]
    Io(String),
    #[error("cannot parse session: {0}")]
    Parse(String),
}

impl From<agentparse::Error> for Error {
    fn from(e: agentparse::Error) -> Self {
        match e {
            agentparse::Error::NotFound(_) => Error::NotFound,
            agentparse::Error::Io(e) => Error::Io(e.kind().to_string()),
            agentparse::Error::NotASession(_) => Error::Parse("not a session".into()),
            agentparse::Error::Sqlite(_) => Error::Parse("database unreadable".into()),
        }
    }
}

/// The revision [`load`] would report now, from a stat alone: no parse. `Error::TooLarge`
/// for a session [`load`] would refuse, `Error::NotFound` when the file is gone.
pub fn revision_of(source: &Source) -> Result<u64, Error> {
    let base = stamp(source)?.revision;
    Ok(subagent::with_children(source, base))
}

/// Read one page of a session's items: the `limit` before the newest `skip`.
pub fn load(source: &Source, opts: &Options) -> Result<Digest, Error> {
    let opts = &Options {
        skip: opts.skip.min(MAX_SKIP),
        ..opts.clone()
    };
    // Stat once: the revision, the cut decision and the parse window all use this length. A
    // file that grows while it is parsed then shows a revision older than what was read, so
    // the next poll refetches rather than misses.
    let stamp = stamp(source)?;
    let want = opts.skip.saturating_add(opts.limit);
    let mut window = opts.max_tail_bytes;
    loop {
        let (session, cut) = read(source, stamp.len, window)?;
        let (all, spawns) = project::project(&session, opts.alive_since, opts.spawn_ended);
        let items = if cut { drop_leading_orphans(all) } else { all };
        // The newest `WATCH_ITEMS` are always in the window, so the spawn rows the revision
        // watches are the same whatever the page asked for.
        let enough = want.max(subagent::WATCH_ITEMS as usize);
        if !cut || items.len() >= enough || window >= MAX_TAIL_BYTES {
            let warnings = u32::try_from(session.warnings.len()).unwrap_or(u32::MAX);
            let (first_seq, has_older, mut items) = page(items, cut, opts);
            let revision = subagent::annotate(
                source,
                &session,
                &spawns,
                opts.codex_root.as_deref(),
                &mut items,
                stamp.revision,
            );
            return Ok(Digest {
                revision,
                first_seq,
                has_older,
                items,
                warnings,
            });
        }
        window = window.saturating_mul(4).min(MAX_TAIL_BYTES);
    }
}

/// Parse the session with a tail window of `window` bytes, for a file of `len` bytes.
/// Returns the session and whether the window starts inside the file. Only Claude and Codex
/// are read by tail; every other source is read whole.
pub(crate) fn read(source: &Source, len: u64, window: u64) -> Result<(Session, bool), Error> {
    match source {
        Source::Opencode { db, id } => Ok((agentparse::opencode::parse_db(db, id)?, false)),
        // ponytail: a Crush session is read whole, as an OpenCode one is: `crush::parse_db` takes no
        // limit, so the ceiling is one session's rows in memory. A newest-N query in agentparse
        // when a real session grows past what a page can afford.
        Source::Crush { db, id } => Ok((agentparse::crush::parse_db(db, id)?, false)),
        Source::File(path) => read_file(path, len, window),
    }
}

fn read_file(path: &Path, len: u64, window: u64) -> Result<(Session, bool), Error> {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
    let (Format::Lines(agent), true) = (format_of(path), len > window.saturating_add(1)) else {
        return Ok((agentparse::parse_file(path)?, false));
    };
    let mut file = std::fs::File::open(path).map_err(io_error)?;
    file.seek(SeekFrom::Start(len - window - 1))
        .map_err(io_error)?;
    // One byte early, as `parse_file_tail` reads: if it ends a line the window starts on a
    // whole record. `take` keeps what the file gained since the stat out of the window.
    let mut reader = BufReader::new(file.take(window + 1));
    reader.skip_until(b'\n').map_err(io_error)?;
    // Pi's session id is in its header, the first line: a window that starts past it keeps it.
    let head = match agent {
        Agent::Pi => qoop_history::locate::first_line_json(path)
            .ok()
            .flatten()
            .map_or_else(Vec::new, |h| format!("{h}\n").into_bytes()),
        _ => Vec::new(),
    };
    let reader = std::io::Cursor::new(head).chain(reader);
    let source = agentparse::Source::File {
        path: path.to_path_buf(),
    };
    Ok((agentparse::parse_reader(agent, reader, source)?, true))
}

fn io_error(e: std::io::Error) -> Error {
    Error::Io(e.kind().to_string())
}

/// A window that starts inside the file begins with results whose calls lie before it. Those
/// rows change shape when the window widens, so they are not served.
fn drop_leading_orphans(mut items: Vec<Item>) -> Vec<Item> {
    let n = items.iter().take_while(|i| i.is_orphan()).count();
    items.drain(..n);
    items
}

pub(crate) struct Stamp {
    pub revision: u64,
    pub len: u64,
}

/// Size and change stamp of the source, refusing a whole-parsed file over [`MAX_SOURCE_BYTES`].
pub(crate) fn stamp(source: &Source) -> Result<Stamp, Error> {
    match source {
        Source::File(path) => {
            let (len, mtime) = len_and_mtime(path)?;
            if len > MAX_SOURCE_BYTES && format_of(path) == Format::Whole {
                return Err(Error::TooLarge);
            }
            if is_store(path) {
                return Ok(db_stamp(path, len, mtime));
            }
            Ok(Stamp {
                revision: fnv(&[len, mtime]),
                len,
            })
        }
        Source::Opencode { db, .. } | Source::Crush { db, .. } => {
            let (len, mtime) = len_and_mtime(db)?;
            Ok(db_stamp(db, len, mtime))
        }
    }
}

/// A database in WAL mode takes its writes in `<db>-wal` until a checkpoint, with the main
/// file untouched: the log's stat is part of the revision.
fn db_stamp(db: &Path, len: u64, mtime: u64) -> Stamp {
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let (wal_len, wal_mtime) = len_and_mtime(Path::new(&wal)).unwrap_or((0, 0));
    Stamp {
        revision: fnv(&[len, mtime, wal_len, wal_mtime]),
        len,
    }
}

/// A session that is one SQLite store (Grok Build 2.x `session.sqlite`): read whole, never cut.
// ponytail: whole up to [`MAX_SOURCE_BYTES`] of main file, the WAL not counted; a newest-N read in
// agentparse when a real store outgrows it.
fn is_store(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "sqlite")
}

/// How a file is read: a line stream whose parser copes with a window cut at a line (Claude,
/// Codex, Antigravity, Grok Build, Kiro, and Pi with its header line put back in front) is read
/// by its tail; everything else (Gemini, a JSON document, a compressed rollout, a file that is
/// none of them, a Grok Build 2.x store) is parsed whole by the reader its product has, up to
/// [`MAX_SOURCE_BYTES`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    Lines(Agent),
    Whole,
}

/// The format `agentparse::detect` names: the path's layout first, then a bounded head's first
/// record. So a Pi session (whose header looks like a Codex record) or a Grok Build or Kiro one
/// (which look like Claude) is never cut and read by the wrong reader. A JSON document, a
/// compressed rollout or a SQLite store is whole without a read.
fn format_of(path: &Path) -> Format {
    if is_store(path) || path.extension().is_some_and(|e| e == "json" || e == "zst") {
        return Format::Whole;
    }
    match agentparse::detect(path) {
        Some(
            agent @ (Agent::Claude
            | Agent::Codex
            | Agent::Antigravity
            | Agent::Pi
            | Agent::Grok
            | Agent::Kiro),
        ) => Format::Lines(agent),
        _ => Format::Whole,
    }
}

pub(crate) fn len_and_mtime(path: &Path) -> Result<(u64, u64), Error> {
    let meta = std::fs::metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound,
        kind => Error::Io(kind.to_string()),
    })?;
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok((meta.len(), nanos as u64))
}

/// The widest revision there is: 53 bits, the integers a JavaScript number (the phone) holds
/// exactly. A wider one would come back from the phone rounded, differ from the current one,
/// and make every older-page request a reset.
pub const REVISION_MASK: u64 = (1 << 53) - 1;

/// `revision` as a client holding a page must see it when the page was made for an agent that
/// started at `alive_since` (see [`Options::alive_since`]), or for a subagent whose spawn has
/// ended ([`Options::spawn_ended`]): the same file read for another agent, or once the spawn
/// ended, has other status words, so it is another revision. `None` leaves it alone.
pub fn revision_with(revision: u64, alive_since: Option<i64>, spawn_ended: Option<i64>) -> u64 {
    let revision = match alive_since {
        Some(at) => fnv(&[revision, at as u64]),
        None => revision,
    };
    match spawn_ended {
        Some(end) => fnv(&[revision, 1, end as u64]),
        None => revision,
    }
}

/// Ends of spawns already looked up: by parent, child and `alive_since`, the parent's stamp
/// and the end.
type Ends = Vec<((Source, String, Option<i64>), (u64, Option<i64>))>;
static ENDS: Mutex<Ends> = Mutex::new(Vec::new());

/// When the spawn of subagent `child` in the session `parent` stopped running, in unix ms:
/// its row is there and no longer running. The spawn call's end, else `alive_since` (the
/// agent that ran it is gone), else `i64::MAX` (every call of the child is before it). `None`
/// while it runs, and when it cannot tell. The 1 MiB, 8 MiB and 64 MiB tail windows are
/// tried in turn until the row is found. The answer is kept for the parent's stamp: a resume
/// rewrites nothing, but a spawn that runs again may end again.
// ponytail: a child with no spawn row in the terminal's file (a workflow lane, a grandchild)
// parses the parent up to 64 MiB once per parent change. A resumed run's own background calls
// are not ended by its later notification (it lands on the SendMessage), as before this rule.
pub fn spawn_ended(parent: &Source, child: &str, alive_since: Option<i64>) -> Option<i64> {
    let stamp = stamp(parent).ok()?;
    let key = (parent.clone(), child.to_string(), alive_since);
    let ends = || ENDS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, (_, end))) = ends()
        .iter()
        .find(|(k, (revision, _))| *k == key && *revision == stamp.revision)
    {
        return *end;
    }
    let end = find_spawn_end(parent, stamp.len, child, alive_since);
    crate::subagent::remember(&mut ends(), 64, key, (stamp.revision, end));
    end
}

fn find_spawn_end(parent: &Source, len: u64, child: &str, alive_since: Option<i64>) -> Option<i64> {
    for window in crate::detail::WINDOWS {
        let (session, cut) = read(parent, len, window).ok()?;
        let (items, _) = project::project(&session, alive_since, None);
        let spawn = items.iter().rev().find_map(|i| match i {
            Item::Subagent {
                act,
                child: Some(c),
                status,
                id,
                ..
            } if act.as_deref() == Some("spawn") && c == child => Some((*status, id.clone())),
            _ => None,
        });
        if let Some((status, id)) = spawn {
            // An idle teammate waits for its next message: it has not ended.
            if matches!(status, Status::Running | Status::Idle) {
                return None;
            }
            let ended_at = session
                .messages()
                .flat_map(|m| &m.parts)
                .filter_map(|p| match p {
                    agentparse::Part::ToolCall(call) => Some(call),
                    _ => None,
                })
                .find(|call| Some(project::item_id(&call.id)) == id)
                .and_then(|call| call.ended_at);
            return Some(ended_at.or(alive_since).unwrap_or(i64::MAX));
        }
        if !cut {
            break;
        }
    }
    None
}

/// FNV-1a over the little-endian bytes: stable across runs and Rust versions, unlike `Hasher`.
/// Masked to [`REVISION_MASK`] by the last step, so every revision is exact in an `f64`.
pub(crate) fn fnv(values: &[u64]) -> u64 {
    values
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
        & REVISION_MASK
}

/// The page asked for: skip the newest `skip` items, take the `limit` before them, keep the
/// newest of those that fit the byte budget. `more_before_window` is true when the window
/// starts inside the file. Returns `(first_seq, has_older, items)`.
fn page(mut items: Vec<Item>, more_before_window: bool, opts: &Options) -> (u32, bool, Vec<Item>) {
    // Past the oldest item there is no page, and nothing older to point at.
    if opts.skip >= items.len() {
        return (0, false, Vec::new());
    }
    items.truncate(items.len() - opts.skip);
    let mut start = items.len().saturating_sub(opts.limit);
    let mut bytes = 0;
    for (i, item) in items.iter().enumerate().skip(start).rev() {
        bytes += item.weight();
        if bytes > opts.max_total_bytes && i + 1 < items.len() {
            start = i + 1;
            break;
        }
    }
    let has_older = start > 0 || more_before_window;
    let page = items.split_off(start);
    (page.first().map_or(0, Item::seq), has_older, page)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    fn cut(name: &str, window: u64) -> bool {
        let path = fixture(name);
        let len = std::fs::metadata(&path).unwrap().len();
        read(&Source::File(path), len, window).unwrap().1
    }

    /// `detail` stops after the first parse when this is false: a whole-parsed source gains
    /// nothing from a wider window.
    #[test]
    fn a_page_made_for_another_agent_is_another_revision() {
        let file = 123_456_789;
        assert_eq!(revision_with(file, None, None), file);
        let first = revision_with(file, Some(1_000), None);
        assert_ne!(first, file);
        assert_ne!(first, revision_with(file, Some(2_000), None));
        assert_eq!(first, revision_with(file, Some(1_000), None));
        assert!(first <= REVISION_MASK);
        // A subagent's page once its spawn ended reads other status words, and so does one
        // whose spawn ended again after a resume.
        let ended = revision_with(file, Some(1_000), Some(5_000));
        assert_ne!(ended, first);
        assert_ne!(ended, revision_with(file, Some(1_000), Some(9_000)));
        assert_ne!(revision_with(file, None, Some(1_000)), first);
        assert_ne!(revision_with(file, None, Some(5_000)), file);
        assert!(ended <= REVISION_MASK);
    }

    #[test]
    fn only_a_claude_or_codex_file_longer_than_the_window_is_cut() {
        assert!(cut("claude.jsonl", 1024));
        assert!(cut("codex/real-exit3.jsonl", 1024));
        assert!(!cut("claude.jsonl", 1024 * 1024));
        assert!(!cut("gemini/gemini-new-session.jsonl", 1024));
        assert!(!cut("gemini/gemini-old-session.json", 1024));
    }

    /// A revision travels as a JSON number and the phone reads it as an `f64`: it must come
    /// back the same, or the phone's cursor is never the current revision.
    #[test]
    fn a_revision_is_below_two_to_the_53_and_survives_an_f64() {
        let mut seen = std::collections::HashSet::new();
        let stamps = (0..2000u64).flat_map(|n| {
            [
                vec![n * 7919, 1_700_000_000_000_000_000 + n * 1_000_003],
                vec![u64::MAX - n, u64::MAX / 3 + n, n, u64::MAX - 2 * n],
            ]
        });
        for stamp in stamps {
            let revision = fnv(&stamp);
            assert!(revision <= REVISION_MASK, "{revision}");
            let json = serde_json::to_string(&revision).unwrap();
            let back = json.parse::<f64>().unwrap();
            assert_eq!(back as u64, revision, "{json}");
            assert_eq!(back, revision as f64);
            seen.insert(revision);
        }
        // Masking keeps the hash useful: stamps that differ still mostly differ.
        assert!(seen.len() > 3990, "{}", seen.len());
        // The ones a real file and an OpenCode database give.
        let path = fixture("claude.jsonl");
        let revision = stamp(&Source::File(path)).unwrap().revision;
        assert!(revision <= REVISION_MASK);
    }

    #[test]
    fn the_format_comes_from_the_first_record() {
        for (name, want) in [
            ("claude.jsonl", Format::Lines(Agent::Claude)),
            ("codex/real-exit3.jsonl", Format::Lines(Agent::Codex)),
            ("gemini/gemini-new-session.jsonl", Format::Whole),
            ("gemini/gemini-old-session.json", Format::Whole),
        ] {
            assert!(format_of(&fixture(name)) == want, "{name}");
        }
    }

    /// The line streams `agentparse` tells by their layout are read by their own reader, never
    /// by a guess from the first record (a Pi header has the keys a Codex record has, Grok Build
    /// and Kiro records look like Claude ones), and by their tail like Claude's: a cut window is
    /// still the same session, Pi's with its header put back.
    #[test]
    fn the_new_line_streams_are_read_by_their_tail_with_their_own_reader() {
        let five = Path::new(env!("CARGO_MANIFEST_DIR")).join("../qoop-history/tests/fixtures");
        for (name, agent) in [
            (
                "pi/sessions/--work-demo--/2026-12-13T10-00-00-000Z_0199e0a0-0000-7000-8000-000000000101.jsonl",
                Agent::Pi,
            ),
            (
                "grok/sessions/%2Fwork%2Fdemo/019b2c3d-0000-7000-8000-000000000301/updates.jsonl",
                Agent::Grok,
            ),
            (
                "kiro/sessions/111b1182b4b056ca/sess_0b1c2d3e-0000-4000-8000-000000000401/messages.jsonl",
                Agent::Kiro,
            ),
            (
                "antigravity/brain/7a1c0d2e-0000-4000-8000-000000000201/.system_generated/logs/transcript_full.jsonl",
                Agent::Antigravity,
            ),
        ] {
            let path = five.join(name);
            assert_eq!(format_of(&path), Format::Lines(agent), "{name}");
            let source = Source::File(path.clone());
            let len = std::fs::metadata(&path).unwrap().len();
            let (whole, cut) = read(&source, len, len).unwrap();
            assert!(!cut, "{name}");
            assert_eq!(whole.agent, agent, "{name}");
            assert!(whole.messages().next().is_some(), "{name}");
            let (tail, cut) = read(&source, len, 1024).unwrap();
            assert!(cut, "{name}");
            assert_eq!((tail.agent, &tail.id), (agent, &whole.id), "{name}");
        }
    }

    /// A Grok Build 2.x store is read whole whatever the window, and a write that so far sits
    /// in its WAL, the main file untouched, is a new revision.
    #[test]
    fn a_grok_store_is_read_whole_and_its_wal_moves_the_revision() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../qoop-history/tests/fixtures/grok/agent-host");
        let home = tempfile::tempdir().unwrap();
        let dir = home
            .path()
            .join("agent-host/sessions/0b5e0000-0000-4000-8000-000000000601");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(fixture.join("meta.json"), dir.join("meta.json")).unwrap();
        let store = dir.join("session.sqlite");
        rusqlite::Connection::open(&store)
            .unwrap()
            .execute_batch(&std::fs::read_to_string(fixture.join("session.sql")).unwrap())
            .unwrap();
        assert_eq!(format_of(&store), Format::Whole);
        let source = Source::File(store.clone());
        let before = stamp(&source).unwrap();
        let (session, cut) = read(&source, before.len, 64).unwrap();
        assert!(!cut);
        assert_eq!(session.agent, Agent::Grok);
        assert!(session.messages().next().is_some());
        std::fs::write(dir.join("session.sqlite-wal"), [0u8; 64]).unwrap();
        assert_ne!(stamp(&source).unwrap().revision, before.revision);
    }

    #[test]
    fn a_crush_session_is_read_from_its_database_whole() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("crush.db");
        let sql = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../qoop-history/tests/fixtures/crush/crush.sql");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(&std::fs::read_to_string(sql).unwrap())
            .unwrap();
        let source = Source::Crush {
            db,
            id: "c0ffee00-0000-4000-8000-000000000501".into(),
        };
        assert!(stamp(&source).is_ok());
        let (session, cut) = read(&source, 1 << 30, 1).unwrap();
        assert!(!cut);
        assert_eq!(session.agent, Agent::Crush);
        let digest = load(&source, &Options::default()).unwrap();
        assert!(!digest.items.is_empty());
    }

    #[test]
    fn an_opencode_session_is_never_cut() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("opencode.db");
        let sql = std::fs::read_to_string(fixture("opencode/v2.sql")).unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(&sql)
            .unwrap();
        let source = Source::Opencode {
            db,
            id: "ses_ecd6ad17ff80AEbRxnOg8B21Mn".into(),
        };
        assert!(!read(&source, 1 << 30, 1).unwrap().1);
    }
}
