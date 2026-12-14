//! Antigravity, Pi, Grok Build, Crush and Kiro: read through `agentparse`, which parses each
//! of them once for every qoop reader. Only what a person typed and what the model said
//! become messages.

use std::path::Path;

use agentparse::{Agent, EntryKind, Origin, Session};

use crate::Error;
use crate::model::{Message, Role};
use crate::read::read_tail_lines;

/// A file transcript's tail window, parsed by its product's reader. Returns
/// `(messages, unreadable records, file extends past window)`.
pub fn read_file(agent: Agent, path: &Path) -> Result<(Vec<Message>, usize, bool), Error> {
    // A Grok Build 2.x store is a database, not lines: read whole.
    // ponytail: no limit, as for Crush: the ceiling is one session's rows in memory; a newest-N
    // read in agentparse when a real store outgrows it.
    if path.extension().is_some_and(|e| e == "sqlite") {
        let session = agentparse::parse_file(path).map_err(|e| error(agent, e))?;
        let (msgs, skipped) = messages(&session);
        return Ok((msgs, skipped, false));
    }
    let (mut lines, clipped) = read_tail_lines(path)?;
    // Pi's session id is in its header, the first line: a window that starts past it keeps it.
    if clipped && agent == Agent::Pi {
        let header = crate::locate::first_line_json(path)?;
        lines.splice(0..0, header.map(|h| h.to_string()));
    }
    let text = lines.join("\n");
    let source = agentparse::Source::File {
        path: path.to_path_buf(),
    };
    let session =
        agentparse::parse_reader(agent, text.as_bytes(), source).map_err(|e| error(agent, e))?;
    let (msgs, skipped) = messages(&session);
    Ok((msgs, skipped, clipped))
}

/// One session of a Crush project database, read whole.
// ponytail: `crush::parse_db` takes no limit, so the ceiling is one session's rows in memory, as
// for opencode here; a newest-N query in agentparse when a real session outgrows it.
pub fn read_crush(db: &Path, id: &str) -> Result<(Vec<Message>, usize, bool), Error> {
    let session = agentparse::crush::parse_db(db, id).map_err(|e| error(Agent::Crush, e))?;
    let (msgs, skipped) = messages(&session);
    Ok((msgs, skipped, false))
}

fn messages(session: &Session) -> (Vec<Message>, usize) {
    let msgs = session
        .entries
        .iter()
        .filter_map(|e| {
            let EntryKind::Message(m) = &e.kind else {
                return None;
            };
            let role = match (m.role, m.origin) {
                (agentparse::Role::User, Origin::Human) => Role::User,
                (agentparse::Role::Assistant, Origin::Model) => Role::Assistant,
                _ => return None,
            };
            let text = m.text();
            (!text.trim().is_empty()).then_some(Message {
                role,
                text,
                ts: e.ts,
            })
        })
        .collect();
    (msgs, session.warnings.len())
}

/// No path in a message: `agentparse` names files in some of its errors.
fn error(agent: Agent, e: agentparse::Error) -> Error {
    match e {
        agentparse::Error::Io(e) => Error::Io(e.to_string()),
        agentparse::Error::Sqlite(_) => Error::Store("database unreadable".into()),
        agentparse::Error::NotASession(_) => Error::Store("not a session".into()),
        agentparse::Error::NotFound(id) => Error::NotFound {
            product: agent.as_str(),
            id,
        },
    }
}
