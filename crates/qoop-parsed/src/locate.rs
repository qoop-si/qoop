//! Finding the session of a terminal, through the one resolver `qoop-history` has.

use std::path::PathBuf;

use qoop_history::locate::{locate, locate_claude};
use qoop_history::{Located, detect_product};

/// Where the agents keep their history (`CLAUDE_CONFIG_DIR` honoured by `Dirs::from_home`).
pub use qoop_history::BaseDirs as Dirs;

/// The Claude `projects` directories this process's environment names.
pub use qoop_history::locate::claude_roots_from_env;

/// Where one session lives. Kept as `{"file":"<path>"}`, `{"opencode":{"db":..,"id":..}}` or
/// `{"crush":{"db":..,"id":..}}` in a done claim's record, for the reader's information: the
/// record is read as JSON and the session found again by program and id, so a variant a reader
/// does not know never fails the record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A transcript file (Claude, Codex, Gemini, Antigravity, Pi, Grok Build, Kiro).
    File(PathBuf),
    /// One session inside the OpenCode database.
    Opencode { db: PathBuf, id: String },
    /// One session inside a Crush project database.
    Crush { db: PathBuf, id: String },
}

/// The session of an agent row: its `program` name and the id its hook reported. The id is
/// untrusted: anything that is not a plain id, or whose file resolves outside the agent's own
/// directory, finds nothing. `None` also covers a program with no reader and a session whose
/// file does not exist (yet).
pub fn locate_session(program: &str, session_id: &str, dirs: &Dirs) -> Option<Source> {
    let product = detect_product(program).ok()?;
    match locate(product, session_id, dirs).ok()? {
        Located::File(path) => Some(Source::File(path)),
        Located::OpencodeDb(db) => Some(Source::Opencode {
            db,
            id: session_id.to_string(),
        }),
        Located::CrushDb(db) => Some(Source::Crush {
            db,
            id: session_id.to_string(),
        }),
    }
}

/// The transcript of Claude session `id` under these `projects` directories: the same lookup
/// [`locate_session`] does for a Claude row, for a caller that has the directories and no
/// program (the daemon's check that a conversation was written down). The id is checked, and a symlinked
/// project directory or transcript is followed.
pub fn claude_transcript(roots: &[PathBuf], id: &str) -> Option<PathBuf> {
    match locate_claude(id, roots).ok()? {
        Located::File(path) => Some(path),
        Located::OpencodeDb(_) | Located::CrushDb(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::Source;

    /// The `source` a done claim kept before Crush still reads as it was written, and the new
    /// variant writes under its own `crush` tag beside the kept `file` and `opencode` ones.
    #[test]
    fn kept_sources_load_and_crush_has_its_own_tag() {
        let file: Source = serde_json::from_str(r#"{"file":"/p/s.jsonl"}"#).unwrap();
        assert_eq!(file, Source::File("/p/s.jsonl".into()));
        let opencode: Source =
            serde_json::from_str(r#"{"opencode":{"db":"/d/opencode.db","id":"ses_1"}}"#).unwrap();
        assert_eq!(
            opencode,
            Source::Opencode {
                db: "/d/opencode.db".into(),
                id: "ses_1".into()
            }
        );
        let crush = Source::Crush {
            db: "/w/.crush/crush.db".into(),
            id: "c1".into(),
        };
        let json = serde_json::to_value(&crush).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"crush": {"db": "/w/.crush/crush.db", "id": "c1"}})
        );
        assert_eq!(serde_json::from_value::<Source>(json).unwrap(), crush);
        // A variant this build does not know fails that one value, never more: the record
        // reader (`qoop messages --task`) reads the record as plain JSON and never asks for it.
        assert!(serde_json::from_str::<Source>(r#"{"later":{"db":"/x"}}"#).is_err());
    }
}
