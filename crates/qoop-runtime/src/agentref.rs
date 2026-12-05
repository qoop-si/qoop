//! How one agent is named to a person or to another agent: `<space> / <name>`, and the link
//! that opens its tab, `qoop://tab?t=<terminal>`.
//!
//! The one place both are made and the one place the link is read. A branch name such as
//! `crw-83` is not a name a person knows; the space and the conversation's title are what the
//! sidebar shows. The phone reads the same link with the same rule (`chat/markdown.ts`),
//! checked against `tests/agentref-vectors.json`.

/// What every link to an agent's tab starts with. The terminal number follows.
const PREFIX: &str = "qoop://tab?t=";

/// The longest a space's name is shown, in characters.
const SPACE_MOST: usize = 20;

/// The longest an agent's name is shown, in characters. With the space and the rest of a
/// `[from .. , tab N]` head this stays under 90 characters, inside the 120 the daemon reads
/// of a prompt (`MAX_FOCUS_LABEL_CHARS`), so the head is never cut apart.
const NAME_MOST: usize = 40;

/// Whose tab a link means: the terminal, and, when the link says so, the first eight
/// characters of the agent's session id. A number can come back for another tab (a space
/// deleted, the daemon restarted) and a terminal can start another agent, so a link that names
/// a session opens only the tab that still holds it (`names`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub terminal: u32,
    session: Option<[u8; 8]>,
}

/// The first eight characters of a session id, when they are plain (letters, digits, `_`, `-`).
fn short(session: &str) -> Option<[u8; 8]> {
    let head: Vec<u8> = session.bytes().take(8).collect();
    let plain = head.len() == 8
        && head
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    plain.then(|| head.try_into().ok()).flatten()
}

impl Target {
    /// The address of this target: `qoop://tab?t=83`, then `&s=` and the session's head.
    pub fn uri(&self) -> String {
        match self.session {
            Some(s) => format!(
                "{PREFIX}{}&s={}",
                self.terminal,
                String::from_utf8_lossy(&s)
            ),
            None => format!("{PREFIX}{}", self.terminal),
        }
    }

    /// Whether the agent now in the terminal, by its session id as the daemon lists it, is the one
    /// the link meant. A link that names no session means the number alone.
    pub fn names(&self, session: Option<&str>) -> bool {
        self.session
            .is_none_or(|want| session.and_then(short) == Some(want))
    }
}

/// The link to terminal `terminal`'s tab, naming the agent in it by its session id when that
/// is known.
pub fn link(terminal: u32, session: Option<&str>) -> String {
    Target {
        terminal,
        session: session.and_then(short),
    }
    .uri()
}

/// The tab a link names. Strict, so an agent cannot dress another address as one:
/// `qoop://tab?t=` and 1 to 9 ASCII digits (no leading zero), then at most `&s=` and eight plain
/// characters, nothing after them (no further parameter, fragment or slash), in exactly this case.
pub fn parse(uri: &str) -> Option<Target> {
    let rest = uri.strip_prefix(PREFIX)?;
    let (digits, session) = match rest.split_once('&') {
        Some((digits, tail)) => (
            digits,
            Some(short(tail.strip_prefix("s=")?).filter(|_| tail.len() == 10)?),
        ),
        None => (rest, None),
    };
    let plain = (1..=9).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    let terminal = plain.then(|| digits.parse().ok()).flatten()?;
    Some(Target { terminal, session })
}

/// An agent's name: its title, else its tab's name unless that is only its program's, else its
/// program, else `an agent`. Empty and blank fields count as missing.
pub fn name_of(title: Option<&str>, tab: Option<&str>, program: Option<&str>) -> String {
    // A field the cleaning of `reference` would empty (`()`, `***`) is as good as missing.
    fn field(v: Option<&str>) -> Option<&str> {
        v.map(str::trim)
            .filter(|s| !plain(s, usize::MAX).is_empty())
    }
    field(title)
        .or_else(|| field(tab).filter(|t| Some(*t) != field(program)))
        .or_else(|| field(program))
        .unwrap_or("an agent")
        .to_string()
}

/// `<space> / <name>`, or the name alone without a space. Both are the agent's and the
/// person's own words, so they are made plain: no control characters, none of `[ ] ( )`
/// backtick or `*` (they would end or bend a markdown link), runs of blanks as one space, and
/// cut to [`SPACE_MOST`] and [`NAME_MOST`] characters.
pub fn reference(space: Option<&str>, name: &str) -> String {
    let name = plain(name, NAME_MOST);
    match space
        .map(|s| plain(s, SPACE_MOST))
        .filter(|s| !s.is_empty())
    {
        Some(space) => format!("{space} / {name}"),
        None => name,
    }
}

/// The reference as a markdown link to the terminal's tab, as an agent writes it.
pub fn markdown(space: Option<&str>, name: &str, terminal: u32, session: Option<&str>) -> String {
    format!("[{}]({})", reference(space, name), link(terminal, session))
}

/// Characters that draw nothing or reorder what is around them: zero-width and direction marks
/// (`U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060..=U+2064`, `U+2066..=U+2069`, `U+FEFF`).
fn hidden(c: char) -> bool {
    matches!(
        u32::from(c),
        0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2064 | 0x2066..=0x2069 | 0xfeff
    )
}

fn plain(text: &str, most: usize) -> String {
    let kept: String = text
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '(' | ')' | '`' | '*') && !hidden(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let one_line = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line
        .chars()
        .take(most)
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same vectors the phone's parser is tested with.
    #[test]
    fn the_link_rule_matches_the_shared_vectors() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../tests/agentref-vectors.json")).unwrap();
        for v in vectors["accept"].as_array().unwrap() {
            let (uri, t, s) = (
                v[0].as_str().unwrap(),
                v[1].as_u64().unwrap(),
                v[2].as_str(),
            );
            let got = parse(uri).unwrap_or_else(|| panic!("{uri}"));
            assert_eq!(got.terminal, t as u32, "{uri}");
            assert_eq!(
                got.session
                    .map(|b| String::from_utf8(b.to_vec()).unwrap())
                    .as_deref(),
                s,
                "{uri}"
            );
            assert_eq!(got.uri(), uri, "it reads back as written");
        }
        for uri in vectors["reject"].as_array().unwrap() {
            let uri = uri.as_str().unwrap();
            assert_eq!(parse(uri), None, "{uri}");
        }
    }

    #[test]
    fn a_link_reads_back_as_its_terminal() {
        for t in [1, 83, 1153, 999_999_999] {
            assert_eq!(parse(&link(t, None)).map(|x| x.terminal), Some(t));
        }
    }

    /// A link that names a session opens only the tab that still holds it.
    #[test]
    fn a_link_with_a_session_names_only_that_agent() {
        let id = "0a1b2c3d-4e5f-6789-abcd-ef0123456789";
        let with = parse(&link(83, Some(id))).unwrap();
        assert_eq!(with.uri(), "qoop://tab?t=83&s=0a1b2c3d");
        assert!(with.names(Some(id)), "the agent that was there");
        assert!(with.names(Some("0a1b2c3d-other")), "the same head");
        assert!(
            !with.names(Some("ffffffff-4e5f")),
            "another agent in the tab"
        );
        assert!(
            !with.names(None),
            "an agent that has not said who it is is not known to be it"
        );
        let bare = parse(&link(83, None)).unwrap();
        assert!(
            bare.names(Some("ffffffff-4e5f")) && bare.names(None),
            "the number alone"
        );
        assert_eq!(
            link(83, Some("short")),
            "qoop://tab?t=83",
            "no session when it is not plain"
        );
        assert_eq!(link(83, Some("ab cd efg")), "qoop://tab?t=83");
    }

    #[test]
    fn a_name_is_the_title_then_the_tab_then_the_program() {
        assert_eq!(
            name_of(Some("Fix staging lock"), Some("crw-83"), Some("claude")),
            "Fix staging lock"
        );
        assert_eq!(name_of(None, Some("crw-83"), Some("claude")), "crw-83");
        assert_eq!(name_of(None, Some("claude"), Some("claude")), "claude");
        assert_eq!(name_of(None, None, Some("codex")), "codex");
        assert_eq!(name_of(Some("  "), None, None), "an agent");
        assert_eq!(
            name_of(Some("()"), Some("crw-83"), None),
            "crw-83",
            "a cleaned-away title"
        );
        assert_eq!(name_of(Some("\u{202e}**"), None, None), "an agent");
    }

    #[test]
    fn a_reference_is_plain_and_short() {
        assert_eq!(
            reference(Some("crw"), "Fix staging lock"),
            "crw / Fix staging lock"
        );
        assert_eq!(reference(None, "Fix"), "Fix");
        assert_eq!(reference(Some(" "), "Fix"), "Fix");
        assert_eq!(
            reference(Some("crw"), "a\u{202e}b\u{200b}c"),
            "crw / abc",
            "no reordering marks"
        );
        assert_eq!(
            reference(Some("a[b]"), "x](http://evil) `y` *z*\nw"),
            "ab / xhttp://evil y z w"
        );
        let long = reference(Some(&"s".repeat(100)), &"n".repeat(100));
        assert_eq!(long.chars().count(), SPACE_MOST + 3 + NAME_MOST);
    }

    /// The longest head still reads as another agent's after the daemon cuts a prompt to its
    /// first 120 characters, so it is never counted as the owner's own typing (`his_own`).
    #[test]
    fn the_longest_head_survives_the_cut_of_a_prompt() {
        let who = reference(Some(&"s".repeat(100)), &"n".repeat(100));
        let head = crate::asks::sender_tag(&who, 999_999_999);
        assert!(head.chars().count() < 90, "{head}");
        let cut: String = format!("{head} go on").chars().take(120).collect();
        assert!(!crate::asks::his_own(&cut), "{cut}");
    }

    #[test]
    fn a_markdown_link_holds_the_reference_and_the_link() {
        assert_eq!(
            markdown(Some("crw"), "Fix staging lock", 83, Some("0a1b2c3d-4e5f")),
            "[crw / Fix staging lock](qoop://tab?t=83&s=0a1b2c3d)"
        );
    }
}
