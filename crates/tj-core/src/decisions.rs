//! Reading decisions back: the ones about a file, a commit or a PR
//! (`task-journal why`, `task_search about=`) with the tasks where it
//! appears, and the ones a given party made (`task-journal decisions`). A decision here is a `decision` or a
//! `rejection` that no correction retired; one a later decision replaced is
//! still listed, with what replaced it.

use crate::event::Refs;
use crate::passport::{self, DecidedBy, Passport};
use crate::scope::Mark;
use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

/// One decision as it is read back.
#[derive(Debug, Clone)]
pub struct Found {
    pub event_id: String,
    pub task_id: String,
    pub task_title: String,
    /// The task's status: `open` or `closed`.
    pub task_status: String,
    /// The task is a line: the decision is a rule of the line.
    pub in_line_itself: bool,
    pub timestamp: String,
    /// `decision` or `rejection`.
    pub kind: String,
    pub text: String,
    pub passport: Passport,
    pub refs: Refs,
    /// What it governs; see [`crate::scope::mark_of`].
    pub mark: Mark,
    /// The decision that replaced this one, if one did.
    pub superseded_by: Option<String>,
}

/// A task in which something appears, for `task-journal why`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskHit {
    pub task_id: String,
    pub title: String,
    pub goal: Option<String>,
    /// `open` or `closed`.
    pub status: String,
    /// The line the task is in, as `(id, title)`.
    pub line: Option<(String, String)>,
    /// The task's latest entry.
    pub last_at: String,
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
        "SELECT e.event_id, e.task_id, t.title, t.status, e.timestamp, e.type, e.detail, d.superseded_by, t.kind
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
                r.get::<_, String>(8)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut found = Vec::with_capacity(rows.len());
    for (
        event_id,
        task_id,
        task_title,
        task_status,
        timestamp,
        kind,
        detail,
        superseded_by,
        task_kind,
    ) in rows
    {
        let detail: Detail = detail
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or_default();
        let text = text_of(conn, &event_id);
        let mark = crate::scope::mark_of(conn, &event_id)?;

        found.push(Found {
            event_id,
            task_id,
            task_title,
            task_status,
            in_line_itself: task_kind == "line",
            timestamp,
            kind,
            text,
            passport: passport::read(&detail.meta),
            refs: detail.refs,
            mark,
            superseded_by,
        });
    }

    Ok(found)
}

fn text_of(conn: &Connection, event_id: &str) -> String {
    conn.query_row(
        "SELECT text FROM search_fts WHERE rowid=?1",
        rusqlite::params![crate::db::fts_rowid(event_id)],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_default()
}

/// The decisions about `what` (a file path, a commit or a PR), newest first,
/// at most `limit`. See [`refers`] for what counts as about; the files of a
/// decision's mark count as its refs. With `cwd`, a file kept as a full path
/// in the project, or inside a worktree's folder, is compared from its copy's
/// root, as `what` is.
pub fn about(
    conn: &Connection,
    what: &str,
    limit: usize,
    cwd: Option<&Path>,
) -> anyhow::Result<Vec<Found>> {
    let paths = cwd.map(crate::project_hash::Paths::of);
    Ok(all(conn)?
        .into_iter()
        .filter(|f| {
            let mut refs = f.refs.clone();
            refs.files.extend(f.mark.files.iter().cloned());
            kept(&mut refs.files, paths.as_ref());
            refers(&refs, &f.text, what)
        })
        .take(limit)
        .collect())
}

/// The tasks with an entry about `what`, newest first, at most `limit`: by
/// the entry's refs, the artifacts the index took from it (commits, PR
/// links, files, tracker ids) or its text. A corrected entry does not count.
/// With `cwd`, a file kept as a full path in the project, or inside a
/// worktree's folder, is compared from its copy's root, as `what` is.
pub fn tasks_about(
    conn: &Connection,
    what: &str,
    limit: usize,
    cwd: Option<&Path>,
) -> anyhow::Result<Vec<TaskHit>> {
    let paths = cwd.map(crate::project_hash::Paths::of);
    let rows: Vec<(String, String, Option<String>, Option<String>)> = conn
        .prepare(
            "SELECT event_id, task_id, detail, artifacts FROM events_index
             WHERE corrected_by IS NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;

    let issue = what.trim().trim_start_matches('#');
    let mut hits = HashSet::new();
    for (event_id, task_id, detail, artifacts) in rows {
        if hits.contains(&task_id) {
            continue;
        }
        let mut refs = detail
            .and_then(|d| serde_json::from_str::<Detail>(&d).ok())
            .unwrap_or_default()
            .refs;
        let artifacts: crate::artifacts::Artifacts = artifacts
            .and_then(|a| serde_json::from_str(&a).ok())
            .unwrap_or_default();
        refs.commits.extend(artifacts.commit_hashes);
        refs.prs.extend(artifacts.pr_urls);
        refs.files.extend(artifacts.files);
        kept(&mut refs.files, paths.as_ref());
        let names_issue = artifacts
            .linked_issues
            .iter()
            .any(|i| i.eq_ignore_ascii_case(issue));

        if names_issue || refers(&refs, &text_of(conn, &event_id), what) {
            hits.insert(task_id);
        }
    }

    let mut tasks = Vec::with_capacity(hits.len());
    for task_id in hits {
        let (title, goal, status, last_at) = conn.query_row(
            "SELECT title, goal, status, last_event_at FROM tasks WHERE task_id = ?1",
            [&task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let line = crate::lines::line_of(conn, &task_id)?;
        tasks.push(TaskHit {
            task_id,
            title,
            goal,
            status,
            line,
            last_at,
        });
    }
    tasks.sort_by(|a, b| {
        b.last_at
            .cmp(&a.last_at)
            .then_with(|| a.task_id.cmp(&b.task_id))
    });
    tasks.truncate(limit);

    Ok(tasks)
}

/// Which decisions `made` lists.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pick<'a> {
    /// Only the calls this party made.
    pub by: Option<DecidedBy>,
    /// Only the calls at or after this RFC 3339 UTC time.
    pub since: Option<&'a str>,
    /// Only the decisions and rejections of lines themselves.
    pub rules: bool,
    /// Only the ones with an empty mark: no files and no topic.
    pub unmarked: bool,
}

/// The decisions `pick` selects, newest first, at most `limit`.
pub fn made(conn: &Connection, pick: Pick<'_>, limit: usize) -> anyhow::Result<Vec<Found>> {
    Ok(all(conn)?
        .into_iter()
        .filter(|f| pick.by.is_none() || f.passport.decided_by == pick.by)
        .filter(|f| pick.since.is_none_or(|s| at_or_after(&f.timestamp, s)))
        .filter(|f| !pick.rules || f.in_line_itself)
        .filter(|f| !pick.unmarked || f.mark.is_empty())
        .take(limit)
        .collect())
}

/// Whether time `at` is not before `since`. Both are RFC 3339; compared as
/// times, so an offset or missing milliseconds do not change the answer. A
/// time that does not parse is compared as text.
fn at_or_after(at: &str, since: &str) -> bool {
    let parse = chrono::DateTime::parse_from_rfc3339;
    match (parse(at), parse(since)) {
        (Ok(at), Ok(since)) => at >= since,
        _ => at >= since,
    }
}

/// Whether an entry with `refs` and `text` is about `what`, a file path, a
/// commit or a PR; a leading `#` is ignored.
///
/// A ref matches when the two are equal, when one ends with `/` and the
/// other (a path given relative or in full; a PR given by number or by its
/// URL), or when both are hex hashes of at least 7 digits and one starts
/// with the other. The text matches by kind: a hash by a hex word either
/// starts; a number as a PR (`#71`, `/pull/71`, `PR 71`); anything else as a
/// whole path or name, a full path also by its tail of two or more parts.
pub fn refers(refs: &Refs, text: &str, what: &str) -> bool {
    let wanted = norm(what);
    if wanted.is_empty() {
        return false;
    }

    let tail = |long: &str, short: &str| long.ends_with(&format!("/{short}"));

    // A file ref ending in `/` is a folder: it covers what is in it. A path
    // from the project root matches from the root only; a full path, or a
    // bare file name (not a folder), also by its tail.
    let bare = |raw: &str, p: &str| !p.contains('/') && !raw.trim().ends_with('/');
    let by_file = refs.files.iter().any(|f| {
        let folder = f.trim().ends_with('/');
        let r = norm(f);
        r == wanted
            || ((is_full(&r) || bare(what, &wanted)) && tail(&r, &wanted))
            || ((is_full(&wanted) || bare(f, &r)) && tail(&wanted, &r))
            || (folder
                && (wanted.starts_with(&format!("{r}/"))
                    || (is_full(&wanted) && wanted.contains(&format!("/{r}/")))))
    });
    let by_other = refs.commits.iter().chain(&refs.prs).any(|r| {
        let r = norm(r);
        r == wanted
            || tail(&r, &wanted)
            || tail(&wanted, &r)
            || (is_hash(&r) && is_hash(&wanted) && prefixes(&r, &wanted))
    });

    by_file || by_other || in_text(text, &wanted)
}

/// `files` as the journal keeps them, seen through `paths`.
fn kept(files: &mut [String], paths: Option<&crate::project_hash::Paths>) {
    let Some(paths) = paths else {
        return;
    };
    for file in files.iter_mut() {
        *file = paths.keep(file);
    }
}

/// A full path: from `/` or a Windows drive.
pub(crate) fn is_full(p: &str) -> bool {
    let b = p.as_bytes();

    p.starts_with('/') || (b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

fn norm(s: &str) -> String {
    s.trim()
        .trim_start_matches('#')
        .trim_end_matches('/')
        .to_string()
}

fn is_hash(s: &str) -> bool {
    s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// One starts with the other, case aside.
fn prefixes(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    a.starts_with(&b) || b.starts_with(&a)
}

fn in_text(text: &str, wanted: &str) -> bool {
    static HEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b[0-9a-fA-F]{7,40}\b").expect("hex pattern"));

    if is_hash(wanted) && HEX.find_iter(text).any(|m| prefixes(m.as_str(), wanted)) {
        return true;
    }
    if wanted.chars().all(|c| c.is_ascii_digit()) {
        let pr = format!(r"(?i)(?:#|/pulls?/|\bPR\s*#?){wanted}\b");
        return Regex::new(&pr).is_ok_and(|re| re.is_match(text));
    }

    // A full path is also named by its tail: `crates/x/main.rs` for
    // `/home/u/app/crates/x/main.rs`.
    let mut names = vec![wanted];
    let parts = wanted.match_indices('/').map(|(i, _)| i);
    names.extend(
        parts
            .map(|i| &wanted[i + 1..])
            .filter(|tail| tail.contains('/')),
    );

    names.iter().any(|name| as_whole(text, name))
}

/// Whether `name` stands in `text` as a whole path or name: nothing that
/// could go on a name before it (a `/` may: it is a longer path's tail),
/// and nothing that could go on its last part after it.
fn as_whole(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';

    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().last();
        let after = text[at + name.len()..].chars().next();

        !before.is_some_and(|c| word(c) || matches!(c, '.' | '-'))
            && !after.is_some_and(|c| word(c) || c == '-')
    })
}

/// `at` (RFC 3339) in local time to the minute; as given when it does not
/// parse.
fn local(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| at.to_string())
}

/// A task as `task-journal why` prints it: when it last moved, its id,
/// status and title, then its goal and its line.
pub fn render_task(t: &TaskHit) -> String {
    let mut out = format!(
        "{}  task {} [{}]: {}\n",
        local(&t.last_at),
        t.task_id,
        t.status,
        t.title
    );
    if let Some(goal) = t.goal.as_deref().filter(|g| !g.trim().is_empty()) {
        out.push_str(&format!("  Goal: {goal}\n"));
    }
    if let Some((id, title)) = &t.line {
        out.push_str(&format!("  Line: {id} {title}\n"));
    }

    out
}

/// A decision as the CLI prints it and `task_search about=` returns it:
/// when, what and where, then its passport.
pub fn render(f: &Found) -> String {
    let when = local(&f.timestamp);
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
    // A mark that only repeats the refs' files says nothing new.
    if f.mark.topic.is_some() || (!f.mark.is_empty() && f.mark.files != f.refs.files) {
        out.push_str(&format!("Mark: {}\n", f.mark.label()));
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
    fn about_finds_a_pr_a_hash_and_a_path_named_in_the_text() {
        let none = Refs::default();
        let says = |text: &str, what: &str| refers(&none, text, what);

        // A PR by number, with or without `#`, and not a longer number.
        assert!(says("fixed in PR #71.", "71"));
        assert!(says("fixed in PR #71.", "#71"));
        assert!(says("see https://github.com/o/r/pull/71", "#71"));
        assert!(!says("see #715 and #4716", "71"));
        assert!(!says("see #47160", "#4716"));
        // A hash by its prefix, either way round.
        assert!(says(
            "landed as 6223417.",
            "6223417a9c1b2d3e4f5a6b7c8d9e0f1a2b3c4d5e"
        ));
        assert!(says("landed as 6223417a9c1b.", "6223417"));
        assert!(!says("landed as 6223418.", "6223417"));
        // A path or a file name as a whole, and a full path by its tail.
        assert!(says(
            "the brief in plugin/hooks/register.tsx:684",
            "register.tsx"
        ));
        assert!(says(
            "see crates/tj-cli/src/main.rs",
            "/home/u/www/app/crates/tj-cli/src/main.rs"
        ));
        assert!(!says("see crates/tj-cli/src/domain.rs", "main.rs"));
        assert!(!says("see main.rsx", "main.rs"));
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

        let found = about(&conn, "src/a.rs", 10, None).unwrap();
        let texts = found.iter().map(|f| f.text.as_str()).collect::<Vec<_>>();
        assert_eq!(texts, ["New", "Old"]);
        assert_eq!(found[0].task_title, "Task A");
        assert_eq!(about(&conn, "src/a.rs", 1, None).unwrap().len(), 1);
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
            texts(
                made(
                    &conn,
                    Pick {
                        by: Some(DecidedBy::Agent),
                        since: None,
                        ..Pick::default()
                    },
                    10
                )
                .unwrap()
            ),
            ["Agent late", "Agent early"]
        );
        assert_eq!(
            texts(
                made(
                    &conn,
                    Pick {
                        by: None,
                        since: Some("2026-12-05T00:00:00.000Z"),
                        ..Pick::default()
                    },
                    10
                )
                .unwrap()
            ),
            ["Agent late", "User late"]
        );
        // The same moment with an offset, and without milliseconds.
        assert_eq!(
            texts(
                made(
                    &conn,
                    Pick {
                        by: None,
                        since: Some("2026-12-05T14:00:00+04:00"),
                        ..Pick::default()
                    },
                    10
                )
                .unwrap()
            ),
            ["Agent late", "User late"]
        );
        assert_eq!(
            texts(
                made(
                    &conn,
                    Pick {
                        by: None,
                        since: Some("2026-12-05T10:00:00Z"),
                        ..Pick::default()
                    },
                    10
                )
                .unwrap()
            ),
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

        let found = made(
            &conn,
            Pick {
                by: None,
                since: None,
                ..Pick::default()
            },
            10,
        )
        .unwrap();
        let replaced = found.iter().find(|f| f.text == "Use A").unwrap();
        assert_eq!(
            replaced.superseded_by.as_deref(),
            Some(new.event_id.as_str())
        );
        assert!(render(replaced).contains(&format!("Replaced by: {}", new.event_id)));
    }

    #[test]
    fn a_folder_ref_matches_a_file_in_it() {
        let r = refs(&["templates/"], &[], &[]);

        for what in [
            "templates/x.html",
            "templates/hy/index.html",
            "/home/u/app/templates/x.html",
            "templates",
        ] {
            assert!(refers(&r, "", what), "{what}");
        }
        for what in ["templates.rs", "templatesx/a.html", "other/x.html"] {
            assert!(!refers(&r, "", what), "{what}");
        }
    }

    #[test]
    fn a_path_from_the_root_matches_only_from_the_root() {
        let folder = refs(&["src/"], &[], &[]);
        let file = refs(&["src/main.rs"], &[], &[]);
        let name = refs(&["main.rs"], &[], &[]);

        assert!(refers(&folder, "", "src/scope.rs"));
        assert!(!refers(&folder, "", "crates/tj-core/src/scope.rs"));
        assert!(refers(&file, "", "src/main.rs"));
        assert!(!refers(&file, "", "crates/x/src/main.rs"));
        // A bare file name is that file wherever it is.
        assert!(refers(&name, "", "crates/x/src/main.rs"));
    }

    #[test]
    fn a_folder_is_not_a_bare_name() {
        let root = refs(&["src/"], &[], &[]);
        let deep = refs(&["crates/x/src/"], &[], &[]);

        for what in ["src/a.rs", "src", "src/"] {
            assert!(refers(&root, "", what), "{what}");
        }
        for what in ["crates/x/src", "crates/x/src/", "crates/x/src/a.rs"] {
            assert!(!refers(&root, "", what), "{what}");
        }
        assert!(!refers(&deep, "", "src/"));
    }

    #[test]
    fn a_full_folder_ref_answers_a_path_from_the_root() {
        let (d, conn) = db();
        let root = dunce::canonicalize(d.path()).unwrap();
        std::fs::create_dir_all(root.join("crates/core")).unwrap();
        open(&conn, "tj-a", "Task A");
        let mut e = call("tj-a", EventType::Decision, "Core rule", "user", 1);
        e.refs.files = vec![format!("{}/crates/core/", root.display())];
        put(&conn, &e);

        let asked = "crates/core/src/scope.rs";
        assert_eq!(about(&conn, asked, 10, Some(&root)).unwrap().len(), 1);
        assert_eq!(tasks_about(&conn, asked, 10, Some(&root)).unwrap().len(), 1);
        assert!(about(&conn, asked, 10, None).unwrap().is_empty());
    }

    #[test]
    fn about_finds_a_decision_by_its_marks_folder() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        let e = call(
            "tj-a",
            EventType::Decision,
            "Templates are en, ru, hy only",
            "user",
            1,
        );
        put(&conn, &e);
        let mut mark = Event::new(
            "tj-a",
            EventType::Amend,
            Author::User,
            Source::Cli,
            "mark".into(),
        );
        mark.meta = serde_json::json!({ "decision": e.event_id, "files": ["templates/"], "topic": "templates" });
        put(&conn, &mark);

        let found = about(&conn, "templates/hy/index.html", 10, None).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].event_id, e.event_id);
    }

    #[test]
    fn tasks_about_finds_a_task_by_a_commit_a_pr_a_tracker_id_and_a_file() {
        let (_d, conn) = db();
        let at = |task: &str, kind: EventType, text: &str, day: u32| {
            let mut e = Event::new(task, kind, Author::Agent, Source::Cli, text.into());
            e.timestamp = format!("2026-12-{day:02}T10:00:00.000Z");
            e
        };
        let mut line = at("tj-l", EventType::Open, "x", 1);
        line.meta = serde_json::json!({ "title": "World", "kind": "line" });
        put(&conn, &line);
        for (task, day) in [("tj-a", 2), ("tj-b", 3), ("tj-d", 5), ("tj-e", 6)] {
            let mut e = at(task, EventType::Open, "x", day);
            e.meta = serde_json::json!({ "title": format!("Task {task}"), "goal": "G" });
            put(&conn, &e);
        }
        let mut c = at("tj-c", EventType::Open, "x", 4);
        c.meta = serde_json::json!({ "title": "Task tj-c", "parent_id": "tj-l" });
        put(&conn, &c);

        let mut commit = at("tj-a", EventType::Finding, "fixed it", 7);
        commit.refs.commits = vec!["1a2b3c4d".into()];
        put(&conn, &commit);
        let mut close = at("tj-b", EventType::Close, "done", 8);
        close.meta =
            serde_json::json!({ "artifacts": { "pr_urls": ["https://github.com/o/r/pull/71"] } });
        put(&conn, &close);
        put(
            &conn,
            &at("tj-c", EventType::Finding, "Fixed DEV-4173 in the API", 9),
        );
        let mut file = at("tj-d", EventType::Finding, "read it", 10);
        file.refs.files = vec!["src/a.rs".into()];
        put(&conn, &file);
        let wrong = at("tj-e", EventType::Finding, "touches src/a.rs", 11);
        put(&conn, &wrong);
        let mut fix = at("tj-e", EventType::Correction, "no", 12);
        fix.corrects = Some(wrong.event_id.clone());
        put(&conn, &fix);

        let ids = |what: &str| {
            tasks_about(&conn, what, 10, None)
                .unwrap()
                .into_iter()
                .map(|h| h.task_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("1a2b3c4"), ["tj-a"]);
        assert_eq!(ids("71"), ["tj-b"]);
        assert_eq!(ids("DEV-4173"), ["tj-c"]);
        assert_eq!(ids("src/a.rs"), ["tj-d"]);
        assert!(ids("nothing.rs").is_empty());

        let c = &tasks_about(&conn, "DEV-4173", 10, None).unwrap()[0];
        assert_eq!(c.line, Some(("tj-l".to_string(), "World".to_string())));
        assert_eq!(c.status, "open");
        let a = &tasks_about(&conn, "1a2b3c4", 10, None).unwrap()[0];
        assert_eq!(a.goal.as_deref(), Some("G"));
        assert_eq!(a.title, "Task tj-a");
    }

    #[test]
    fn render_shows_the_mark() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        let mut e = call("tj-a", EventType::Decision, "One font", "user", 1);
        e.meta["topic"] = serde_json::json!("templates");
        e.refs.files = vec!["templates/".into()];
        put(&conn, &e);
        let mut plain = call("tj-a", EventType::Decision, "Read it", "agent", 2);
        plain.refs.files = vec!["src/a.rs".into()];
        put(&conn, &plain);

        let found = made(
            &conn,
            Pick {
                by: None,
                since: None,
                ..Pick::default()
            },
            2,
        )
        .unwrap();
        let marked = render(found.iter().find(|f| f.text == "One font").unwrap());
        assert!(
            marked.contains("Decided by: user\nMark: templates · templates/\n"),
            "{marked}"
        );
        let unmarked = render(found.iter().find(|f| f.text == "Read it").unwrap());
        assert!(!unmarked.contains("Mark:"), "{unmarked}");
    }

    #[test]
    fn render_shows_the_passport() {
        let (_d, conn) = db();
        open(&conn, "tj-a", "Task A");
        let mut e = call("tj-a", EventType::Decision, "Ship as 1.0", "user", 1);
        e.meta["quote"] = serde_json::json!("all in one version");
        e.refs.prs = vec!["#71".into()];
        put(&conn, &e);

        let text = render(
            &made(
                &conn,
                Pick {
                    by: None,
                    since: None,
                    ..Pick::default()
                },
                1,
            )
            .unwrap()[0],
        );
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
