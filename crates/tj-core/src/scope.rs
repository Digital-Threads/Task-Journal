//! What a decision governs and what a task is about.
//!
//! A decision or rejection carries a mark: the files it governs (`refs.files`,
//! a path ending in `/` is a folder and everything in it) and a topic
//! (`meta.topic`). A mark given later is an `amend` entry with
//! `meta.decision`, kept in `decision_marks`; the newest one wins. A task in a
//! line has a topic too (`tasks.topic`).

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::collections::BTreeSet;

/// A topic as it is compared: trimmed, inner whitespace one space, lowercase.
/// Empty is none.
pub fn topic(raw: &str) -> Option<String> {
    let topic = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();

    (!topic.is_empty()).then_some(topic)
}

/// `p` with `/` as separator and without a leading `./`.
fn path(p: &str) -> String {
    let p = p.replace('\\', "/");
    match p.strip_prefix("./") {
        Some(rest) => rest.to_string(),
        None => p,
    }
}

/// Whether the path `rule` governs `file`: a rule ending in `/` covers what
/// is in that folder, any other only the file itself.
pub fn covers(rule: &str, file: &str) -> bool {
    let (rule, file) = (path(rule), path(file));
    if rule.is_empty() {
        return false;
    }

    if rule.ends_with('/') {
        file.starts_with(&rule)
    } else {
        rule == file
    }
}

/// What a decision or rejection governs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Mark {
    pub files: Vec<String>,
    pub topic: Option<String>,
}

impl Mark {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.topic.is_none()
    }

    /// `topic · file, file`, or either part alone.
    pub fn label(&self) -> String {
        let files = self.files.join(", ");
        match &self.topic {
            Some(topic) if files.is_empty() => topic.clone(),
            Some(topic) => format!("{topic} · {files}"),
            None => files,
        }
    }
}

/// The `refs.files` of an `events_index.detail`.
fn detail_files(detail: &serde_json::Value) -> Vec<String> {
    detail["refs"]["files"]
        .as_array()
        .map(|files| files.iter().filter_map(|f| f.as_str()).map(path).collect())
        .unwrap_or_default()
}

fn detail_of(conn: &Connection, event_id: &str) -> anyhow::Result<Option<serde_json::Value>> {
    let detail: Option<Option<String>> = conn
        .query_row(
            "SELECT detail FROM events_index WHERE event_id = ?1",
            [event_id],
            |r| r.get(0),
        )
        .optional()?;

    Ok(detail.flatten().and_then(|d| serde_json::from_str(&d).ok()))
}

/// The mark of the decision or rejection `decision_id`: its newest mark
/// entry, else its own `files` and `topic`. Unknown ids have an empty mark.
pub fn mark_of(conn: &Connection, decision_id: &str) -> anyhow::Result<Mark> {
    let marked: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT files, topic FROM decision_marks WHERE decision_id = ?1",
            [decision_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((files, topic)) = marked {
        return Ok(Mark {
            files: serde_json::from_str(&files).unwrap_or_default(),
            topic,
        });
    }

    let Some(detail) = detail_of(conn, decision_id)? else {
        return Ok(Mark::default());
    };

    Ok(Mark {
        files: detail_files(&detail),
        topic: detail["meta"]["topic"].as_str().and_then(topic),
    })
}

/// The topic `event_id` is compared by: its mark's, else its task's unless
/// the task is a line (a line's own rule without a topic has none).
pub fn topic_of(conn: &Connection, event_id: &str) -> anyhow::Result<Option<String>> {
    if let Some(topic) = mark_of(conn, event_id)?.topic {
        return Ok(Some(topic));
    }

    let task: Option<(Option<String>, String)> = conn
        .query_row(
            "SELECT t.topic, t.kind FROM events_index e JOIN tasks t ON t.task_id = e.task_id
             WHERE e.event_id = ?1",
            [event_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    Ok(task.and_then(|(topic, kind)| topic.filter(|_| kind != "line")))
}

pub fn task_topic(conn: &Connection, task_id: &str) -> anyhow::Result<Option<String>> {
    let topic: Option<Option<String>> = conn
        .query_row(
            "SELECT topic FROM tasks WHERE task_id = ?1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?;

    Ok(topic.flatten())
}

/// The files `task_id` touched: the `refs.files` of its uncorrected entries
/// and the marks of its decisions and rejections; sorted, each once.
pub fn task_files(conn: &Connection, task_id: &str) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String, String, Option<String>)> = conn
        .prepare(
            "SELECT event_id, type, detail FROM events_index
             WHERE task_id = ?1 AND corrected_by IS NULL",
        )?
        .query_map([task_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;

    let mut files = BTreeSet::new();
    for (event_id, kind, detail) in rows {
        if let Some(detail) = detail.and_then(|d| serde_json::from_str(&d).ok()) {
            files.extend(detail_files(&detail));
        }
        if kind == "decision" || kind == "rejection" {
            files.extend(
                mark_of(conn, &event_id)?
                    .files
                    .into_iter()
                    .map(|f| path(&f)),
            );
        }
    }

    Ok(files.into_iter().collect())
}

/// The topics in use in `line_id`: its tasks' and the marks' of the
/// decisions and rejections of the line and its tasks; sorted, each once.
pub fn line_topics(conn: &Connection, line_id: &str) -> anyhow::Result<Vec<String>> {
    let mut topics: BTreeSet<String> = conn
        .prepare("SELECT topic FROM tasks WHERE parent_id = ?1 AND topic IS NOT NULL")?
        .query_map([line_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    let calls: Vec<String> = conn
        .prepare(
            "SELECT event_id FROM events_index
             WHERE (task_id = ?1 OR task_id IN (SELECT task_id FROM tasks WHERE parent_id = ?1))
               AND type IN ('decision', 'rejection') AND corrected_by IS NULL",
        )?
        .query_map([line_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in calls {
        topics.extend(mark_of(conn, &id)?.topic);
    }

    Ok(topics.into_iter().collect())
}

/// `file` from `root` when it is a full path inside it; as given otherwise,
/// the root itself and a way out of it (`..`) too.
pub fn from_root(root: &str, file: &str) -> String {
    let (root, file) = (path(root), path(file));
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return file;
    }

    // A Windows drive letter is the same drive in either case.
    let rest = match (drive(root), drive(&file)) {
        (Some(a), Some(b)) if a.eq_ignore_ascii_case(&b) => file[2..].strip_prefix(&root[2..]),
        _ => file.strip_prefix(root),
    };
    match rest.and_then(|rest| rest.strip_prefix('/')) {
        Some(rest) if !rest.is_empty() && !rest.split('/').any(|part| part == "..") => {
            rest.to_string()
        }
        _ => file,
    }
}

/// The drive letter of a Windows path such as `C:/x`.
fn drive(p: &str) -> Option<char> {
    let mut chars = p.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;

    (chars.next() == Some(':')).then_some(letter)
}

/// A rule of a line as the mod reads it (`task-journal rules`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rule {
    pub id: String,
    pub line: String,
    pub line_title: String,
    pub text: String,
    pub why: Option<String>,
    pub files: Vec<String>,
    pub topic: Option<String>,
}

/// The SQL condition that keeps a decision or rejection `e` (left-joined to
/// its `decisions` row as `d`) that still stands: not corrected, not retired,
/// and named in no `supersedes`. The replaced ids are listed once, not looked
/// up again for each row, so a journal of thousands of entries stays fast.
pub(crate) const IN_FORCE: &str = "e.corrected_by IS NULL
   AND (d.status IS NULL OR d.status = 'active')
   AND e.event_id NOT IN (
     SELECT json_extract(s.detail, '$.supersedes') FROM events_index s
     WHERE s.corrected_by IS NULL AND json_extract(s.detail, '$.supersedes') IS NOT NULL)";

/// The decisions and rejections of open lines that still stand (none
/// corrected or replaced them) and whose mark has files, newest first.
pub fn rules(conn: &Connection) -> anyhow::Result<Vec<Rule>> {
    let rows: Vec<(String, String, String, Option<String>)> = conn
        .prepare(&format!(
            "SELECT e.event_id, e.task_id, t.title, e.detail FROM events_index e
             JOIN tasks t ON t.task_id = e.task_id
             LEFT JOIN decisions d ON d.decision_id = e.event_id
             WHERE t.kind = 'line' AND t.status = 'open'
               AND e.type IN ('decision', 'rejection') AND {IN_FORCE}
             ORDER BY e.timestamp DESC, e.event_id DESC"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;

    let mut rules = Vec::new();
    for (id, line, line_title, detail) in rows {
        let mark = mark_of(conn, &id)?;
        if mark.files.is_empty() {
            continue;
        }
        let detail: serde_json::Value = detail
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or_default();
        let text: String = conn
            .query_row(
                "SELECT text FROM search_fts WHERE rowid = ?1",
                [crate::db::fts_rowid(&id)],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();

        rules.push(Rule {
            id,
            line,
            line_title,
            text,
            why: detail["meta"]["why"].as_str().map(str::to_string),
            files: mark.files,
            topic: mark.topic,
        });
    }

    Ok(rules)
}

/// The `amend` entry that marks `id`, once the mark is checked: a decision
/// or rejection gets `files` and `topic` (a part not given stays as it is), a
/// task in a line gets its topic. Nothing is written here.
pub fn mark_event(
    conn: &Connection,
    id: &str,
    files: Option<Vec<String>>,
    topic: Option<&str>,
    author: crate::event::Author,
    source: crate::event::Source,
) -> anyhow::Result<crate::event::Event> {
    if files.is_none() && topic.is_none() {
        anyhow::bail!("nothing to mark: give files, a topic or both");
    }

    let entry: Option<(String, String)> = conn
        .query_row(
            "SELECT task_id, type FROM events_index WHERE event_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (task_id, meta) = match entry {
        Some((task_id, kind)) if kind == "decision" || kind == "rejection" => {
            let current = mark_of(conn, id)?;
            let files = match files {
                Some(files) => files
                    .iter()
                    .map(|f| path(f.trim()))
                    .filter(|f| !f.is_empty())
                    .collect(),
                None => current.files,
            };
            let topic = match topic {
                Some(raw) => self::topic(raw),
                None => current.topic,
            };
            let meta = serde_json::json!({ "decision": id, "files": files, "topic": topic });
            (task_id, meta)
        }
        Some((_, kind)) => {
            anyhow::bail!("{id} is a {kind}: files and a topic mark a decision or rejection")
        }
        None => {
            if !crate::db::task_exists(conn, id)? {
                anyhow::bail!("no decision or task {id} here");
            }
            if files.is_some() {
                anyhow::bail!("files mark a decision, not a task");
            }
            if crate::lines::line_of(conn, id)?.is_none() {
                anyhow::bail!("{id} is in no line: a topic groups the tasks of a line");
            }
            let meta = serde_json::json!({ "topic": topic.and_then(self::topic) });
            (id.to_string(), meta)
        }
    };

    let mut event = crate::event::Event::new(
        &task_id,
        crate::event::EventType::Amend,
        author,
        source,
        "mark".to_string(),
    );
    event.meta = meta;

    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Author, Event, EventType, Source};
    use rusqlite::Connection;

    const PH: &str = "feedface";

    fn db() -> (tempfile::TempDir, Connection) {
        let d = tempfile::TempDir::new().unwrap();
        let conn = crate::db::open(d.path().join("s.sqlite")).unwrap();
        (d, conn)
    }

    fn put(conn: &Connection, e: &Event) {
        crate::db::upsert_task_from_event(conn, e, PH).unwrap();
        crate::db::index_event(conn, e).unwrap();
    }

    /// An event `minute` minutes into 2026.
    fn at(task: &str, ty: EventType, text: &str, minute: usize) -> Event {
        let mut e = Event::new(task, ty, Author::Agent, Source::Cli, text.into());
        e.timestamp = format!("2026-01-01T{:02}:{:02}:00.000Z", minute / 60, minute % 60);
        e
    }

    fn opened(task: &str, meta: serde_json::Value) -> Event {
        let mut e = at(task, EventType::Open, "x", 0);
        e.meta = meta;
        e
    }

    fn decided(
        task: &str,
        text: &str,
        files: &[&str],
        topic: Option<&str>,
        minute: usize,
    ) -> Event {
        let mut e = at(task, EventType::Decision, text, minute);
        e.refs.files = files.iter().map(|f| f.to_string()).collect();
        if let Some(topic) = topic {
            e.meta = serde_json::json!({ "topic": topic });
        }
        e
    }

    fn marked(
        task: &str,
        decision: &str,
        files: &[&str],
        topic: Option<&str>,
        minute: usize,
    ) -> Event {
        let mut e = at(task, EventType::Amend, "mark", minute);
        e.meta = serde_json::json!({ "decision": decision, "files": files, "topic": topic });
        e
    }

    fn mark(files: &[&str], topic: Option<&str>) -> Mark {
        Mark {
            files: files.iter().map(|f| f.to_string()).collect(),
            topic: topic.map(str::to_string),
        }
    }

    #[test]
    fn a_topic_is_trimmed_lowercased_and_one_spaced() {
        assert_eq!(topic("  Мир  Гарри ").as_deref(), Some("мир гарри"));
        assert_eq!(topic(" "), None);
        assert_eq!(topic(""), None);
        assert_eq!(topic("HARRY"), topic(" harry "));
        assert_eq!(topic("Гарри"), topic("гарри"));
    }

    #[test]
    fn a_folder_covers_what_is_in_it_and_a_file_only_itself() {
        assert!(covers("templates/", "templates/a/b.html"));
        assert!(!covers("templates/", "templates.rs"));
        assert!(covers("./src/x.rs", "src/x.rs"));
        assert!(covers("src\\x.rs", "src/x.rs"));
        assert!(!covers("src/x.rs", "src/x.rs.bak"));
        assert!(!covers("src/x.rs", "src/"));
        assert!(!covers("", "src/x.rs"));
    }

    #[test]
    fn a_mark_is_empty_without_files_and_topic() {
        assert!(Mark::default().is_empty());
        assert!(!mark(&["a.rs"], None).is_empty());
        assert!(!mark(&[], Some("t")).is_empty());
    }

    #[test]
    fn a_mark_entry_replaces_the_decisions_own_mark() {
        let (_d, conn) = db();
        put(&conn, &opened("t", serde_json::json!({ "title": "T" })));
        let d = decided("t", "Use one font", &["a.rs"], None, 1);
        put(&conn, &d);
        assert_eq!(mark_of(&conn, &d.event_id).unwrap(), mark(&["a.rs"], None));

        put(
            &conn,
            &marked("t", &d.event_id, &["templates/"], Some("Templates"), 3),
        );
        let expected = mark(&["templates/"], Some("templates"));
        assert_eq!(mark_of(&conn, &d.event_id).unwrap(), expected);

        // A mark written later but stamped earlier does not win.
        put(&conn, &marked("t", &d.event_id, &["old/"], Some("old"), 2));
        assert_eq!(mark_of(&conn, &d.event_id).unwrap(), expected);

        assert_eq!(mark_of(&conn, "no-such-id").unwrap(), Mark::default());
    }

    #[test]
    fn a_mark_entry_leaves_the_task_alone() {
        let dir = tempfile::TempDir::new().unwrap();
        let log = dir.path().join("events.jsonl");
        let d = decided("t", "Use one font", &[], None, 2);
        let events = [
            opened("line", serde_json::json!({ "title": "L", "kind": "line" })),
            opened(
                "t",
                serde_json::json!({ "title": "T", "goal": "G", "parent_id": "line", "topic": "Harry" }),
            ),
            d.clone(),
            marked("t", &d.event_id, &["templates/"], Some("templates"), 3),
        ];
        crate::storage::JsonlWriter::open(&log)
            .unwrap()
            .append_all(&events)
            .unwrap();

        let check = |conn: &Connection| {
            let row: (Option<String>, Option<String>, Option<String>) = conn
                .query_row(
                    "SELECT goal, parent_id, topic FROM tasks WHERE task_id = 't'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                row,
                (Some("G".into()), Some("line".into()), Some("harry".into()))
            );
            assert_eq!(
                mark_of(conn, &d.event_id).unwrap(),
                mark(&["templates/"], Some("templates"))
            );
        };

        let (_a, live) = db();
        for e in &events {
            put(&live, e);
        }
        check(&live);

        let (_b, rebuilt) = db();
        crate::db::rebuild_state(&rebuilt, &log, PH).unwrap();
        check(&rebuilt);
    }

    #[test]
    fn a_task_gets_its_topic_at_opening_and_by_an_amend() {
        let (_d, conn) = db();
        put(
            &conn,
            &opened(
                "t",
                serde_json::json!({ "title": "T", "topic": " Engine " }),
            ),
        );
        assert_eq!(task_topic(&conn, "t").unwrap().as_deref(), Some("engine"));

        let mut amend = at("t", EventType::Amend, "topic", 1);
        amend.meta = serde_json::json!({ "topic": "Templates" });
        put(&conn, &amend);
        assert_eq!(
            task_topic(&conn, "t").unwrap().as_deref(),
            Some("templates")
        );

        assert_eq!(task_topic(&conn, "nope").unwrap(), None);
    }

    #[test]
    fn a_decision_without_a_topic_takes_its_tasks() {
        let (_d, conn) = db();
        put(
            &conn,
            &opened("line", serde_json::json!({ "title": "L", "kind": "line" })),
        );
        put(
            &conn,
            &opened(
                "t",
                serde_json::json!({ "title": "T", "parent_id": "line", "topic": "Harry" }),
            ),
        );
        let plain = decided("t", "a", &["x.rs"], None, 1);
        let own = decided("t", "b", &[], Some("Engine"), 2);
        let rule = decided("line", "c", &[], None, 3);
        for e in [&plain, &own, &rule] {
            put(&conn, e);
        }

        assert_eq!(
            topic_of(&conn, &plain.event_id).unwrap().as_deref(),
            Some("harry")
        );
        assert_eq!(
            topic_of(&conn, &own.event_id).unwrap().as_deref(),
            Some("engine")
        );
        assert_eq!(topic_of(&conn, &rule.event_id).unwrap(), None);
    }

    #[test]
    fn a_tasks_files_are_its_refs_and_its_decisions_marks() {
        let (_d, conn) = db();
        put(&conn, &opened("t", serde_json::json!({ "title": "T" })));
        let mut finding = at("t", EventType::Finding, "seen", 1);
        finding.refs.files = vec!["./src/a.rs".into(), "src/b.rs".into()];
        let d = decided("t", "rule", &["src/a.rs"], None, 2);
        let mut wrong = at("t", EventType::Finding, "wrong", 3);
        wrong.refs.files = vec!["gone.rs".into()];
        let mut fix = at("t", EventType::Correction, "fixed", 4);
        fix.corrects = Some(wrong.event_id.clone());
        for e in [&finding, &d, &wrong, &fix] {
            put(&conn, e);
        }
        put(&conn, &marked("t", &d.event_id, &["templates/"], None, 5));

        assert_eq!(
            task_files(&conn, "t").unwrap(),
            ["src/a.rs", "src/b.rs", "templates/"]
        );
    }

    #[test]
    fn a_path_under_the_root_is_given_from_the_root() {
        assert_eq!(from_root("/r/app", "/r/app/src/a.rs"), "src/a.rs");
        assert_eq!(from_root("/r/app/", "/r/app/templates/"), "templates/");
        assert_eq!(from_root("/r/app", "src/a.rs"), "src/a.rs");
        assert_eq!(from_root("/r/app", "/r/app-old/x.rs"), "/r/app-old/x.rs");
        assert_eq!(from_root("/r/app", "/etc/hosts"), "/etc/hosts");
        // The root itself, or a way out of it, stays as given.
        assert_eq!(from_root("/r/app", "/r/app/"), "/r/app/");
        assert_eq!(from_root("/r/app", "/r/app"), "/r/app");
        assert_eq!(from_root("/r/app", "/r/app/../x.rs"), "/r/app/../x.rs");
    }

    #[test]
    fn a_windows_drive_letter_matches_in_either_case() {
        assert_eq!(from_root(r"C:\r\app", r"c:\r\app\src\a.rs"), "src/a.rs");
        assert_eq!(from_root("c:/r/app", "C:/r/app/templates/"), "templates/");
        assert_eq!(from_root("C:/r/app", "D:/r/app/x.rs"), "D:/r/app/x.rs");
    }

    #[test]
    fn rules_stay_fast_on_a_large_journal() {
        let (_d, conn) = db();
        put(
            &conn,
            &opened(
                "line",
                serde_json::json!({ "title": "World", "kind": "line" }),
            ),
        );
        put(
            &conn,
            &opened(
                "t",
                serde_json::json!({ "title": "T", "parent_id": "line" }),
            ),
        );
        for i in 0..30 {
            put(
                &conn,
                &decided("line", &format!("Rule {i}"), &["templates/"], None, i),
            );
        }
        // The entries of a project two months into its journal.
        conn.execute_batch("BEGIN").unwrap();
        for i in 0..8_000 {
            conn.execute(
                "INSERT INTO events_index(event_id, task_id, type, timestamp, detail)
                 VALUES (?1, 't', 'decision', '2026-01-02T00:00:00.000Z', '{\"why\":\"w\"}')",
                [format!("bulk-{i:05}")],
            )
            .unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();

        let started = std::time::Instant::now();
        let found = rules(&conn).unwrap();

        assert_eq!(found.len(), 30);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn rules_lists_the_marked_rules_of_open_lines() {
        let (_d, conn) = db();
        put(
            &conn,
            &opened(
                "line",
                serde_json::json!({ "title": "World", "kind": "line" }),
            ),
        );
        put(
            &conn,
            &opened(
                "done",
                serde_json::json!({ "title": "Old", "kind": "line" }),
            ),
        );
        put(&conn, &at("done", EventType::Close, "closed", 1));
        put(
            &conn,
            &opened(
                "t",
                serde_json::json!({ "title": "T", "parent_id": "line" }),
            ),
        );

        let mut kept = decided(
            "line",
            "Templates are en, ru, hy",
            &["templates/"],
            Some("Templates"),
            2,
        );
        kept.meta["why"] = serde_json::json!("the owner said so");
        put(&conn, &kept);
        put(&conn, &decided("line", "No mark", &[], None, 3));
        put(
            &conn,
            &decided("line", "Topic only", &[], Some("engine"), 4),
        );
        let old = decided("line", "Old fonts rule", &["fonts/"], None, 5);
        put(&conn, &old);
        let mut new = decided("line", "New fonts rule", &["fonts/"], None, 6);
        new.supersedes = Some(old.event_id.clone());
        put(&conn, &new);
        let mut refusal = at("line", EventType::Rejection, "No CJK fonts", 7);
        refusal.refs.files = vec!["packages/fonts/".into()];
        put(&conn, &refusal);
        let wrong = decided("line", "Wrong rule", &["x/"], None, 8);
        put(&conn, &wrong);
        let mut fix = at("line", EventType::Correction, "wrong", 9);
        fix.corrects = Some(wrong.event_id.clone());
        put(&conn, &fix);
        put(&conn, &decided("t", "A task call", &["src/a.rs"], None, 10));
        put(
            &conn,
            &decided("done", "Closed line rule", &["old/"], None, 11),
        );
        let later = decided("line", "Marked later", &[], None, 12);
        put(&conn, &later);
        put(
            &conn,
            &marked("line", &later.event_id, &["engine/"], None, 13),
        );

        let found = rules(&conn).unwrap();
        let texts = found.iter().map(|r| r.text.as_str()).collect::<Vec<_>>();
        assert_eq!(
            texts,
            [
                "Marked later",
                "No CJK fonts",
                "New fonts rule",
                "Templates are en, ru, hy"
            ]
        );
        let kept = found.last().unwrap();
        assert_eq!(kept.id, kept.id.trim());
        assert_eq!(kept.line, "line");
        assert_eq!(kept.line_title, "World");
        assert_eq!(kept.why.as_deref(), Some("the owner said so"));
        assert_eq!(kept.files, ["templates/"]);
        assert_eq!(kept.topic.as_deref(), Some("templates"));
        assert_eq!(found[0].files, ["engine/"]);
    }

    #[test]
    fn a_lines_topics_are_its_tasks_and_its_decisions() {
        let (_d, conn) = db();
        put(
            &conn,
            &opened("line", serde_json::json!({ "title": "L", "kind": "line" })),
        );
        put(
            &conn,
            &opened(
                "t",
                serde_json::json!({ "title": "T", "parent_id": "line", "topic": "Harry" }),
            ),
        );
        put(
            &conn,
            &opened(
                "u",
                serde_json::json!({ "title": "U", "parent_id": "line", "topic": "harry" }),
            ),
        );
        put(
            &conn,
            &opened(
                "v",
                serde_json::json!({ "title": "V", "topic": "elsewhere" }),
            ),
        );
        put(&conn, &decided("line", "rule", &[], Some("Templates"), 1));
        put(&conn, &decided("t", "call", &[], Some("engine"), 2));

        assert_eq!(
            line_topics(&conn, "line").unwrap(),
            ["engine", "harry", "templates"]
        );
    }
}
