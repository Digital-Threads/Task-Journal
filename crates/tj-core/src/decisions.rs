//! Reading decisions back: the ones about a file, a commit or a PR
//! (`task-journal why`, `task_search about=`), and the ones a given party
//! made (`task-journal decisions`). A decision here is a `decision` or a
//! `rejection` that no correction retired; one a later decision replaced is
//! still listed, with what replaced it.

use crate::event::Refs;
use crate::passport::{self, DecidedBy, Passport};
use rusqlite::Connection;
use serde::Deserialize;

/// One decision as it is read back.
#[derive(Debug, Clone)]
pub struct Found {
    pub event_id: String,
    pub task_id: String,
    pub task_title: String,
    /// The task's status: `open` or `closed`.
    pub task_status: String,
    pub timestamp: String,
    /// `decision` or `rejection`.
    pub kind: String,
    pub text: String,
    pub passport: Passport,
    pub refs: Refs,
    /// The decision that replaced this one, if one did.
    pub superseded_by: Option<String>,
}

#[derive(Default, Deserialize)]
struct Detail {
    #[serde(default)]
    meta: serde_json::Value,
    #[serde(default)]
    refs: Refs,
}

/// Every decision of the journal, newest first.
fn all(conn: &Connection) -> anyhow::Result<Vec<Found>> {
    let mut stmt = conn.prepare(
        "SELECT e.event_id, e.task_id, t.title, t.status, e.timestamp, e.type, e.detail, d.superseded_by
         FROM events_index e
         JOIN tasks t ON t.task_id = e.task_id
         LEFT JOIN decisions d ON d.decision_id = e.event_id
         WHERE e.type IN ('decision', 'rejection') AND e.corrected_by IS NULL
         ORDER BY e.timestamp DESC, e.event_id DESC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut found = Vec::with_capacity(rows.len());
    for (event_id, task_id, task_title, task_status, timestamp, kind, detail, superseded_by) in rows
    {
        let detail: Detail = detail
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or_default();
        let text = conn
            .query_row(
                "SELECT text FROM search_fts WHERE rowid=?1",
                rusqlite::params![crate::db::fts_rowid(&event_id)],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_default();

        found.push(Found {
            event_id,
            task_id,
            task_title,
            task_status,
            timestamp,
            kind,
            text,
            passport: passport::read(&detail.meta),
            refs: detail.refs,
            superseded_by,
        });
    }

    Ok(found)
}

/// The decisions about `what` (a file path, a commit or a PR), newest first,
/// at most `limit`. See [`refers`] for what counts as about.
pub fn about(conn: &Connection, what: &str, limit: usize) -> anyhow::Result<Vec<Found>> {
    Ok(all(conn)?
        .into_iter()
        .filter(|f| refers(&f.refs, &f.text, what))
        .take(limit)
        .collect())
}

/// The decisions `by` made (anyone's when `None`) at or after `since` (an
/// RFC 3339 UTC time as the journal writes it), newest first, at most `limit`.
pub fn made(
    conn: &Connection,
    by: Option<DecidedBy>,
    since: Option<&str>,
    limit: usize,
) -> anyhow::Result<Vec<Found>> {
    Ok(all(conn)?
        .into_iter()
        .filter(|f| by.is_none() || f.passport.decided_by == by)
        .filter(|f| since.is_none_or(|s| f.timestamp.as_str() >= s))
        .take(limit)
        .collect())
}

/// Whether an entry with `refs` and `text` is about `what`. A ref matches
/// when the two are equal, when one ends with `/` and the other (a path
/// given relative or in full; a PR given by number or by its URL), or when
/// both are hex hashes of at least 7 digits and one starts with the other.
/// A leading `#` is ignored. The text matches when it holds `what` and
/// `what` has at least 4 characters.
pub fn refers(refs: &Refs, text: &str, what: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_start_matches('#')
            .trim_end_matches('/')
            .to_string()
    };
    let is_hash = |s: &str| s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit());
    let wanted = norm(what);
    if wanted.is_empty() {
        return false;
    }

    let by_ref = refs
        .files
        .iter()
        .chain(&refs.commits)
        .chain(&refs.prs)
        .map(|r| norm(r))
        .any(|r| {
            r == wanted
                || r.ends_with(&format!("/{wanted}"))
                || wanted.ends_with(&format!("/{r}"))
                || (is_hash(&r)
                    && is_hash(&wanted)
                    && (r.starts_with(&wanted) || wanted.starts_with(&r)))
        });
    let by_text = what.trim().chars().count() >= 4 && text.contains(what.trim());

    by_ref || by_text
}

/// A decision as the CLI prints it and `task_search about=` returns it:
/// when, what and where, then its passport.
pub fn render(f: &Found) -> String {
    let when = chrono::DateTime::parse_from_rfc3339(&f.timestamp)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| f.timestamp.clone());
    let mut out = format!(
        "{when}  {} {}  task {}: {}\n{}\n",
        f.kind, f.event_id, f.task_id, f.task_title, f.text
    );

    if let Some(why) = &f.passport.why {
        out.push_str(&format!("Why: {why}\n"));
    }
    if let Some(by) = f.passport.decided_by {
        let by = match by {
            DecidedBy::User => "user",
            DecidedBy::Agent => "agent",
            DecidedBy::Together => "together",
        };
        out.push_str(&format!("Decided by: {by}\n"));
    }
    if let Some(quote) = &f.passport.quote {
        out.push_str(&format!("Quote: \"{quote}\"\n"));
    }
    let refs = f
        .refs
        .commits
        .iter()
        .chain(&f.refs.prs)
        .chain(&f.refs.files)
        .cloned()
        .collect::<Vec<_>>();
    if !refs.is_empty() {
        out.push_str(&format!("Refs: {}\n", refs.join(", ")));
    }
    if let Some(id) = &f.superseded_by {
        out.push_str(&format!("Replaced by: {id}\n"));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Author, Event, EventType, Source};

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(dir.path().join("s.sqlite")).unwrap();
        (dir, conn)
    }

    fn put(conn: &Connection, e: &Event) {
        crate::db::upsert_task_from_event(conn, e, "p").unwrap();
        crate::db::index_event(conn, e).unwrap();
    }

    fn open(conn: &Connection, task: &str, title: &str) {
        let mut e = Event::new(task, EventType::Open, Author::User, Source::Cli, "x".into());
        e.meta = serde_json::json!({ "title": title });
        put(conn, &e);
    }

    fn call(task: &str, kind: EventType, text: &str, by: &str, day: u32) -> Event {
        let mut e = Event::new(task, kind, Author::Agent, Source::Capture, text.into());
        e.timestamp = format!("2026-12-{day:02}T10:00:00.000Z");
        e.meta = serde_json::json!({ "why": "because", "decided_by": by });
        e
    }

    fn refs(files: &[&str], commits: &[&str], prs: &[&str]) -> Refs {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Refs {
            files: own(files),
            commits: own(commits),
            prs: own(prs),
            events: Vec::new(),
        }
    }

    #[test]
    fn about_matches_paths_hashes_and_prs() {
        let r = refs(
            &["/home/u/www/app/crates/tj-core/src/pack.rs"],
            &["6223417a9c1b"],
            &["https://github.com/o/r/pull/71"],
        );

        for what in [
            "crates/tj-core/src/pack.rs",
            "pack.rs",
            "/home/u/www/app/crates/tj-core/src/pack.rs",
            "6223417",
            "6223417a9c1b2d3e4f5a",
            "#71",
            "71",
        ] {
            assert!(refers(&r, "", what), "{what}");
        }
        for what in ["ack.rs", "622341", "7", "#72", "src/pack", ""] {
            assert!(!refers(&r, "", what), "{what}");
        }
    }

    #[test]
    fn about_matches_text_of_four_chars_or_more() {
        let none = Refs::default();
        let text = "the brief in register.tsx is sent once (PR #71)";

        assert!(refers(&none, text, "register.tsx"));
        assert!(refers(&none, text, "#71)"));
        assert!(
            !refers(&none, text, "#71"),
            "three characters match refs only"
        );
    }

    #[test]
    fn about_lists_matching_decisions_newest_first() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        let mut old = call("tj-a", EventType::Decision, "Old", "user", 1);
        old.refs.files = vec!["src/a.rs".into()];
        let mut new = call("tj-a", EventType::Rejection, "New", "agent", 2);
        new.refs.files = vec!["src/a.rs".into()];
        let other = call("tj-a", EventType::Decision, "Other", "agent", 3);
        let mut finding = call("tj-a", EventType::Finding, "src/a.rs is slow", "agent", 4);
        finding.meta = serde_json::json!({});
        for e in [&old, &new, &other, &finding] {
            put(&conn, e);
        }

        let found = about(&conn, "src/a.rs", 10).unwrap();
        let texts = found.iter().map(|f| f.text.as_str()).collect::<Vec<_>>();
        assert_eq!(texts, ["New", "Old"]);
        assert_eq!(found[0].task_title, "Task A");
        assert_eq!(about(&conn, "src/a.rs", 1).unwrap().len(), 1);
    }

    #[test]
    fn made_filters_by_who_and_since() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        for e in [
            call("tj-a", EventType::Decision, "Agent early", "agent", 1),
            call("tj-a", EventType::Decision, "User late", "user", 5),
            call("tj-a", EventType::Rejection, "Agent late", "agent", 6),
        ] {
            put(&conn, &e);
        }

        let texts = |found: Vec<Found>| found.into_iter().map(|f| f.text).collect::<Vec<_>>();
        assert_eq!(
            texts(made(&conn, Some(DecidedBy::Agent), None, 10).unwrap()),
            ["Agent late", "Agent early"]
        );
        assert_eq!(
            texts(made(&conn, None, Some("2026-12-05T00:00:00.000Z"), 10).unwrap()),
            ["Agent late", "User late"]
        );
    }

    #[test]
    fn a_replaced_decision_says_what_replaced_it() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        let old = call("tj-a", EventType::Decision, "Use A", "user", 1);
        let mut new = call("tj-a", EventType::Decision, "Use B", "user", 2);
        new.supersedes = Some(old.event_id.clone());
        put(&conn, &old);
        put(&conn, &new);

        let found = made(&conn, None, None, 10).unwrap();
        let replaced = found.iter().find(|f| f.text == "Use A").unwrap();
        assert_eq!(
            replaced.superseded_by.as_deref(),
            Some(new.event_id.as_str())
        );
        assert!(render(replaced).contains(&format!("Replaced by: {}", new.event_id)));
    }

    #[test]
    fn render_shows_the_passport() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        let mut e = call("tj-a", EventType::Decision, "Ship as 1.0", "user", 1);
        e.meta["quote"] = serde_json::json!("all in one version");
        e.refs.prs = vec!["#71".into()];
        put(&conn, &e);

        let text = render(&made(&conn, None, None, 1).unwrap()[0]);
        assert!(
            text.contains(&format!(
                "decision {}  task tj-a: Task A\nShip as 1.0\n",
                e.event_id
            )),
            "{text}"
        );
        assert!(
            text.contains(
                "Why: because\nDecided by: user\nQuote: \"all in one version\"\nRefs: #71\n"
            ),
            "{text}"
        );
    }
}
