//! Candidates for attaching a session to a task. On a session's first prompt
//! the Claude Code mod asks a small model which open task or line the session
//! continues; this is the list it chooses from, plus the session's current
//! task with its recent entries. It is fast and deterministic: no git, no
//! model, the caller passes the signs in.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db::TaskKind;

/// Bumped when a field changes meaning; readers refuse other schemas.
pub const SCHEMA: &str = "tj-candidates/1";

/// At most this many candidates come back.
const LIMIT: usize = 8;

/// How many of the current task's latest entries ride along.
const RECENT: i64 = 20;

/// How many of the entries the session itself wrote ride along, the latest kept.
const RECORDED: i64 = 50;

/// What the caller knows about the work at hand. Every field is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Signs {
    pub prompt: Option<String>,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub task_id: String,
    pub title: String,
    pub goal: Option<String>,
    pub kind: TaskKind,
    /// The line this task belongs to; `None` for a task outside any line and
    /// for a line.
    pub line: Option<String>,
    /// What the task is about within its line.
    pub topic: Option<String>,
    pub last_event_at: String,
}

#[derive(Debug, Serialize)]
pub struct Current {
    pub task_id: String,
    pub title: String,
    pub goal: Option<String>,
    pub line: Option<String>,
    pub topic: Option<String>,
    /// The latest entries by time, oldest first. No `open` / `amend`
    /// bookkeeping and no corrected entries.
    pub recent: Vec<RecentEntry>,
}

#[derive(Debug, Serialize)]
pub struct RecentEntry {
    pub event_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

/// An entry the session wrote, in any task or line.
#[derive(Debug, Serialize)]
pub struct RecordedEntry {
    pub event_id: String,
    pub task_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Candidates {
    pub schema: &'static str,
    pub current: Option<Current>,
    pub candidates: Vec<Candidate>,
    /// What the session has written already, in any task or line, oldest
    /// first (the latest 50): a capture must not write it again. No `open` /
    /// `amend` bookkeeping and no corrected entries.
    pub recorded: Vec<RecordedEntry>,
    /// The topics in use in each line `current` or a candidate names (or
    /// is): a capture reuses them.
    pub topics: BTreeMap<String, Vec<String>>,
}

// Weights. The tiers cannot overlap: one branch-named id beats any number of
// shared files, and shared files beat any number of matching words, because
// the word score is capped below one file. Recency is not a weight; it only
// orders equal scores.
const BRANCH_NAMES_ID: u32 = 100_000;
const SHARED_FILE: u32 = 1_000;
const MAX_SHARED_FILES: u32 = 5;
const BRANCH_WORD: u32 = 20;
const TITLE_WORD: u32 = 10;
const GOAL_WORD: u32 = 4;
const WORDS_CAP: u32 = SHARED_FILE - 1;

/// Words shorter than this carry no meaning ("fix", "the" still pass at 3, "a"
/// and "of" do not).
const MIN_WORD_CHARS: usize = 3;

struct Row {
    task_id: String,
    title: String,
    goal: Option<String>,
    kind: TaskKind,
    last_event_at: String,
}

/// The session's current task and up to 8 other open tasks and lines of the
/// project, best match first. The caller has ingested the journal already.
pub fn candidates(
    conn: &Connection,
    project_hash: &str,
    session_id: Option<&str>,
    prefer: Option<&str>,
    signs: &Signs,
) -> anyhow::Result<Candidates> {
    let current_id = crate::session_state::current_task_id(conn, project_hash, session_id, prefer)?;
    let current = current_id
        .as_deref()
        .map(|id| current_task(conn, id))
        .transpose()?;

    let probe = Probe::new(signs);
    let mut scored = Vec::new();
    for row in open_rows(conn, project_hash)? {
        if current_id.as_deref() == Some(row.task_id.as_str()) {
            continue;
        }
        let score = probe.score(conn, &row)?;
        scored.push((score, row));
    }

    // Best score first; equal scores by newest activity, then by id.
    scored.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then_with(|| b.last_event_at.cmp(&a.last_event_at))
            .then_with(|| a.task_id.cmp(&b.task_id))
    });
    scored.truncate(LIMIT);

    let mut list = Vec::with_capacity(scored.len());
    for (_, row) in scored {
        let line = crate::lines::line_of(conn, &row.task_id)?.map(|(id, _)| id);
        let topic = crate::scope::task_topic(conn, &row.task_id)?;
        list.push(Candidate {
            task_id: row.task_id,
            title: row.title,
            goal: row.goal.filter(|g| !g.trim().is_empty()),
            kind: row.kind,
            line,
            topic,
            last_event_at: row.last_event_at,
        });
    }

    let lines = current
        .iter()
        .filter_map(|c| c.line.clone())
        .chain(list.iter().filter_map(|c| match c.kind {
            TaskKind::Line => Some(c.task_id.clone()),
            TaskKind::Task => c.line.clone(),
        }))
        .collect::<BTreeSet<_>>();
    let mut topics = BTreeMap::new();
    for line in lines {
        let in_use = crate::scope::line_topics(conn, &line)?;
        topics.insert(line, in_use);
    }

    let recorded = match session_id {
        Some(session) => recorded_by(conn, session)?,
        None => Vec::new(),
    };

    Ok(Candidates {
        schema: SCHEMA,
        current,
        candidates: list,
        recorded,
        topics,
    })
}

/// The latest entries `session` wrote, oldest first. A capture writes a
/// line's entry with no session of its own; its passport's source names the
/// session instead.
fn recorded_by(conn: &Connection, session: &str) -> anyhow::Result<Vec<RecordedEntry>> {
    let mut stmt = conn.prepare(
        "SELECT e.event_id, e.task_id, e.type, f.text FROM events_index e
         JOIN search_fts f ON f.event_id = e.event_id
         WHERE (e.session_id = ?1 OR json_extract(e.detail, '$.meta.source.session_id') = ?1)
           AND e.type NOT IN ('open', 'amend') AND e.corrected_by IS NULL
         ORDER BY e.timestamp DESC, e.event_id DESC LIMIT ?2",
    )?;
    let mut recorded = stmt
        .query_map(rusqlite::params![session, RECORDED], |r| {
            Ok(RecordedEntry {
                event_id: r.get(0)?,
                task_id: r.get(1)?,
                kind: r.get(2)?,
                text: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    recorded.reverse();

    Ok(recorded)
}

fn open_rows(conn: &Connection, project_hash: &str) -> anyhow::Result<Vec<Row>> {
    let mut stmt = conn.prepare(
        "SELECT task_id, title, goal, kind, last_event_at FROM tasks
         WHERE project_hash = ?1 AND status = 'open'",
    )?;
    let rows = stmt
        .query_map([project_hash], |r| {
            let kind: String = r.get(3)?;
            Ok(Row {
                task_id: r.get(0)?,
                title: r.get(1)?,
                goal: r.get(2)?,
                kind: if kind == "line" {
                    TaskKind::Line
                } else {
                    TaskKind::Task
                },
                last_event_at: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn current_task(conn: &Connection, task_id: &str) -> anyhow::Result<Current> {
    let (title, goal) = conn.query_row(
        "SELECT title, goal FROM tasks WHERE task_id = ?1",
        [task_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
    )?;

    let mut stmt = conn.prepare(
        "SELECT e.event_id, e.type, f.text FROM events_index e
         JOIN search_fts f ON f.event_id = e.event_id
         WHERE e.task_id = ?1 AND e.type NOT IN ('open', 'amend')
           AND e.corrected_by IS NULL
         ORDER BY e.timestamp DESC, e.event_id DESC LIMIT ?2",
    )?;
    let mut recent = stmt
        .query_map(rusqlite::params![task_id, RECENT], |r| {
            Ok(RecentEntry {
                event_id: r.get(0)?,
                kind: r.get(1)?,
                text: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    recent.reverse();

    let line = crate::lines::line_of(conn, task_id)?.map(|(id, _)| id);

    Ok(Current {
        task_id: task_id.to_string(),
        title,
        goal: goal.filter(|g| !g.trim().is_empty()),
        line,
        topic: crate::scope::task_topic(conn, task_id)?,
        recent,
    })
}

/// The signs, split into what scoring compares against once.
struct Probe {
    branch: Option<String>,
    branch_words: HashSet<String>,
    prompt_words: HashSet<String>,
    files: Vec<String>,
}

impl Probe {
    fn new(signs: &Signs) -> Self {
        let branch = signs
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_lowercase);

        Probe {
            branch_words: branch.as_deref().map(words).unwrap_or_default(),
            branch,
            prompt_words: signs.prompt.as_deref().map(words).unwrap_or_default(),
            files: signs.files.iter().map(|f| normalize_path(f)).collect(),
        }
    }

    fn score(&self, conn: &Connection, row: &Row) -> anyhow::Result<u32> {
        let title_words = words(&row.title);
        let goal_words = row.goal.as_deref().map(words).unwrap_or_default();
        let mut score = 0;

        // The branch names the task by id, or else by words of its title.
        let names_id = self
            .branch
            .as_deref()
            .is_some_and(|b| names_id(b, &row.task_id));
        if names_id {
            score += BRANCH_NAMES_ID;
        }

        if !self.files.is_empty() {
            // Each distinct file of the task counts once, however many of the
            // signs point at it.
            let theirs: HashSet<String> = crate::db::task_artifacts(conn, &row.task_id)?
                .files
                .iter()
                .map(|f| normalize_path(f))
                .collect();
            let shared = theirs
                .iter()
                .filter(|t| self.files.iter().any(|mine| same_file(mine, t)))
                .count() as u32;
            score += shared.min(MAX_SHARED_FILES) * SHARED_FILE;
        }

        let mut word_score = 0;
        if !names_id {
            word_score += count(&self.branch_words, &title_words) * BRANCH_WORD;
        }
        word_score += count(&self.prompt_words, &title_words) * TITLE_WORD;
        word_score += count(&self.prompt_words, &goal_words) * GOAL_WORD;
        score += word_score.min(WORDS_CAP);

        Ok(score)
    }
}

fn count(a: &HashSet<String>, b: &HashSet<String>) -> u32 {
    a.intersection(b).count() as u32
}

/// Lowercased words of `text`: runs of alphanumeric characters (any script),
/// at least `MIN_WORD_CHARS` long. Whole-word equality is the only matching.
fn words(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= MIN_WORD_CHARS)
        .map(str::to_string)
        .collect()
}

/// Does `branch` (lowercased) contain `task_id` as a whole token, so `tj-ab`
/// is not found inside `tj-abc`?
fn names_id(branch: &str, task_id: &str) -> bool {
    let id = task_id.to_lowercase();
    branch.match_indices(&id).any(|(at, _)| {
        let before = branch[..at].chars().next_back();
        let after = branch[at + id.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Forward slashes, no leading `./`.
fn normalize_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let mut p = path.as_str();
    while let Some(rest) = p.strip_prefix("./") {
        p = rest;
    }
    p.to_string()
}

/// Two normalized paths name the same file when they are equal, or when one
/// ends with `/` plus the other (an absolute path against a relative or a
/// partial one). A bare name, with no `/`, meets only an equal bare name: the
/// same name in another folder is another file.
fn same_file(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if !a.contains('/') || !b.contains('/') {
        return false;
    }
    a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Author, Event, EventType, Source};

    // The TempDir rides along so the database outlives the test body.
    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(dir.path().join("s.sqlite")).unwrap();
        (dir, conn)
    }

    fn put(conn: &Connection, mut e: Event, ts: &str) -> Event {
        e.timestamp = format!("2026-01-01T00:00:{ts}.000Z");
        crate::db::upsert_task_from_event(conn, &e, "p").unwrap();
        crate::db::index_event(conn, &e).unwrap();
        e
    }

    fn event(task: &str, kind: EventType, text: &str) -> Event {
        Event::new(task, kind, Author::Agent, Source::Chat, text.into())
    }

    /// Open a task or a line; `ts` is the seconds of its timestamp.
    fn open(conn: &Connection, id: &str, title: &str, goal: Option<&str>, ts: &str) {
        let mut e = event(id, EventType::Open, title);
        e.meta = serde_json::json!({ "title": title });
        if let Some(g) = goal {
            e.meta["goal"] = g.into();
        }
        put(conn, e, ts);
    }

    fn open_line(conn: &Connection, id: &str, title: &str, ts: &str) {
        let mut e = event(id, EventType::Open, title);
        e.meta = serde_json::json!({ "title": title, "kind": "line" });
        put(conn, e, ts);
    }

    fn open_in_line(conn: &Connection, id: &str, title: &str, line: &str, ts: &str) {
        let mut e = event(id, EventType::Open, title);
        e.meta = serde_json::json!({ "title": title, "parent_id": line });
        put(conn, e, ts);
    }

    fn note(conn: &Connection, id: &str, text: &str, session: Option<&str>, ts: &str) -> Event {
        let mut e = event(id, EventType::Finding, text);
        crate::session_id::stamp_session_id(&mut e.meta, session);
        put(conn, e, ts)
    }

    fn note_with_files(conn: &Connection, id: &str, files: &[&str], ts: &str) {
        let mut e = event(id, EventType::Finding, "touched files");
        e.meta = serde_json::json!({ "artifacts": { "files": files } });
        put(conn, e, ts);
    }

    #[test]
    fn candidates_list_the_topics_of_their_lines() {
        let (_dir, conn) = conn();
        open_line(&conn, "tj-l", "World", "01");
        let mut t = event("tj-t", EventType::Open, "Fonts");
        t.meta = serde_json::json!({ "title": "Fonts", "parent_id": "tj-l", "topic": "Harry" });
        put(&conn, t, "02");
        let mut rule = event("tj-l", EventType::Decision, "Templates are en, ru, hy");
        rule.meta = serde_json::json!({ "topic": "templates" });
        put(&conn, rule, "03");
        open(&conn, "tj-x", "Loose", None, "04");
        note(&conn, "tj-x", "here", Some("s1"), "05");

        let c = candidates(&conn, "p", Some("s1"), None, &Signs::default()).unwrap();

        let fonts = c.candidates.iter().find(|c| c.task_id == "tj-t").unwrap();
        assert_eq!(fonts.topic.as_deref(), Some("harry"));
        assert_eq!(c.current.as_ref().unwrap().topic, None);
        assert_eq!(
            c.topics,
            BTreeMap::from([(
                "tj-l".to_string(),
                vec!["harry".to_string(), "templates".to_string()]
            )])
        );
    }

    fn ids(c: &Candidates) -> Vec<&str> {
        c.candidates.iter().map(|c| c.task_id.as_str()).collect()
    }

    fn signs(prompt: Option<&str>, branch: Option<&str>, files: &[&str]) -> Signs {
        Signs {
            prompt: prompt.map(str::to_string),
            cwd: None,
            branch: branch.map(str::to_string),
            files: files.iter().map(|f| f.to_string()).collect(),
        }
    }

    #[test]
    fn branch_naming_a_task_ranks_it_first() {
        let (_dir, conn) = conn();
        open(&conn, "tj-old1", "Old work", None, "01");
        open(&conn, "tj-named", "Something else", None, "02");
        open(&conn, "tj-new1", "Newest work", None, "03");

        let s = signs(Some("hello"), Some("feat/tj-named-refresh"), &[]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();

        assert_eq!(ids(&c)[0], "tj-named");
    }

    #[test]
    fn branch_words_in_the_title_rank_a_task_up() {
        let (_dir, conn) = conn();
        open(&conn, "tj-a", "Billing export", None, "01");
        open(&conn, "tj-b", "Token refresh", None, "02");

        let s = signs(None, Some("fix/token_refresh"), &[]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();

        assert_eq!(ids(&c)[0], "tj-b");
    }

    #[test]
    fn prompt_words_rank_by_title_and_goal() {
        let (_dir, conn) = conn();
        open(&conn, "tj-a", "Billing export", None, "01");
        open(
            &conn,
            "tj-b",
            "Token refresh",
            Some("Stop dropping it"),
            "02",
        );
        open(&conn, "tj-c", "Unrelated", Some("Fix the export bug"), "03");

        let s = signs(Some("fix the billing export"), None, &[]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        // Title words outweigh goal words.
        assert_eq!(ids(&c)[0], "tj-a");
        assert_eq!(ids(&c)[1], "tj-c");

        // Russian: lowercase and whole-word equality work beyond ASCII.
        open(
            &conn,
            "tj-r1",
            "Привязка сессии к задаче",
            Some("Выбор кандидатов"),
            "04",
        );
        open(&conn, "tj-r2", "Сводка по задаче", None, "05");
        let s = signs(Some("Нужна Привязка сессии"), None, &[]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c)[0], "tj-r1");
    }

    #[test]
    fn shared_files_rank_a_task_up() {
        let (_dir, conn) = conn();
        open(&conn, "tj-a", "Alpha", None, "01");
        open(&conn, "tj-b", "Beta", None, "02");
        note_with_files(&conn, "tj-a", &["crates/tj-core/src/db.rs"], "03");
        note_with_files(&conn, "tj-b", &["docs/readme.md"], "04");

        // A leading "./" and an absolute path still meet at a folder boundary.
        let s = signs(None, None, &["./crates/tj-core/src/db.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c)[0], "tj-a");

        let s = signs(None, None, &["/home/me/proj/docs/readme.md"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c)[0], "tj-b");
    }

    #[test]
    fn common_file_names_in_other_folders_do_not_match() {
        let (_dir, conn) = conn();
        open(&conn, "tj-a", "Alpha", None, "01");
        open(&conn, "tj-b", "Beta", None, "02");
        note_with_files(&conn, "tj-a", &["crates/a/src/mod.rs"], "03");
        note(&conn, "tj-b", "later", None, "04");

        // A different folder is not the same file; with no file score the
        // newer task stays first.
        let s = signs(None, None, &["crates/b/src/mod.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c), ["tj-b", "tj-a"]);

        // A bare name never matches a path with directories.
        let s = signs(None, None, &["mod.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c), ["tj-b", "tj-a"]);

        // The same path matches.
        let s = signs(None, None, &["crates/a/src/mod.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c), ["tj-a", "tj-b"]);

        // Two bare names meet when equal, and not a path with directories.
        note_with_files(&conn, "tj-b", &["mod.rs"], "05");
        note(&conn, "tj-a", "latest", None, "06");
        let s = signs(None, None, &["./mod.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c), ["tj-b", "tj-a"]);
    }

    #[test]
    fn a_relative_path_matches_its_absolute_form() {
        let (_dir, conn) = conn();
        open(&conn, "tj-c", "Gamma", None, "00");
        open(&conn, "tj-a", "Alpha", None, "01");
        open(&conn, "tj-b", "Beta", None, "02");
        note_with_files(&conn, "tj-a", &["src/lib.rs"], "03");
        note_with_files(&conn, "tj-c", &["/home/x/repo/cache/foo/main.rs"], "00");

        let s = signs(None, None, &["/home/x/repo/src/lib.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c)[0], "tj-a");

        // A partial path against an absolute task file meets at a folder
        // boundary; mid-name it does not.
        let s = signs(None, None, &["foo/main.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(
            ids(&c)[0],
            "tj-c",
            "tj-c is the oldest, so only a match lifts it"
        );
        let s = signs(None, None, &["oo/main.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();
        assert_eq!(ids(&c), ["tj-a", "tj-b", "tj-c"]);
    }

    #[test]
    fn repeated_sign_files_count_once() {
        let (_dir, conn) = conn();
        open(&conn, "tj-one", "Alpha", None, "01");
        open(&conn, "tj-two", "Beta", None, "02");
        note_with_files(&conn, "tj-one", &["src/lib.rs"], "03");
        note_with_files(&conn, "tj-two", &["x/a.rs", "x/b.rs"], "04");

        // Three signs hit the one file of tj-one: that is 1, not 3, so the
        // task sharing two distinct files wins.
        let s = signs(
            None,
            None,
            &[
                "src/lib.rs",
                "./src/lib.rs",
                "/r/src/lib.rs",
                "x/a.rs",
                "x/b.rs",
            ],
        );
        let c = candidates(&conn, "p", None, None, &s).unwrap();

        assert_eq!(ids(&c), ["tj-two", "tj-one"]);
    }

    #[test]
    fn a_title_match_beats_a_shared_common_file_name() {
        let (_dir, conn) = conn();
        open(&conn, "tj-title", "Billing export", None, "01");
        open(&conn, "tj-log", "Unrelated", None, "02");
        note_with_files(&conn, "tj-log", &["docs/CHANGELOG.md"], "03");

        let s = signs(
            Some("fix the billing export"),
            None,
            &["crates/x/CHANGELOG.md"],
        );
        let c = candidates(&conn, "p", None, None, &s).unwrap();

        assert_eq!(ids(&c)[0], "tj-title");
    }

    #[test]
    fn signs_outrank_each_other_in_a_fixed_order() {
        let (_dir, conn) = conn();
        open(&conn, "tj-words", "Billing export", None, "01");
        open(&conn, "tj-files", "Other", None, "02");
        open(&conn, "tj-named", "Third", None, "03");
        open(&conn, "tj-fresh", "Fresh", None, "09");
        note_with_files(&conn, "tj-files", &["a/b.rs"], "04");

        let s = signs(Some("billing export"), Some("tj-named"), &["a/b.rs"]);
        let c = candidates(&conn, "p", None, None, &s).unwrap();

        assert_eq!(ids(&c), ["tj-named", "tj-files", "tj-words", "tj-fresh"]);
    }

    #[test]
    fn at_most_eight_candidates() {
        let (_dir, conn) = conn();
        for i in 0..12 {
            open(
                &conn,
                &format!("tj-t{i:02}"),
                "Work",
                None,
                &format!("{i:02}"),
            );
        }

        let c = candidates(&conn, "p", None, None, &Signs::default()).unwrap();

        assert_eq!(c.candidates.len(), 8);
    }

    #[test]
    fn closed_tasks_are_not_candidates() {
        let (_dir, conn) = conn();
        open(&conn, "tj-open", "Open one", None, "01");
        open(&conn, "tj-done", "Done one", None, "02");
        open_line(&conn, "tj-lclosed", "Closed line", "03");
        put(&conn, event("tj-done", EventType::Close, "done"), "04");
        put(&conn, event("tj-lclosed", EventType::Close, "done"), "05");

        let c = candidates(&conn, "p", None, None, &Signs::default()).unwrap();

        assert_eq!(ids(&c), ["tj-open"]);
    }

    #[test]
    fn current_is_the_session_task_with_its_recent_entries() {
        let (_dir, conn) = conn();
        open_line(&conn, "tj-line", "Auth", "01");
        open_in_line(&conn, "tj-cur", "Fix refresh", "tj-line", "02");
        open(&conn, "tj-other", "Other", None, "03");
        note(&conn, "tj-cur", "first", Some("s1"), "04");
        let wrong = note(&conn, "tj-cur", "wrong", Some("s1"), "05");
        note(&conn, "tj-cur", "second", Some("s1"), "06");
        let mut fix = event("tj-cur", EventType::Correction, "right");
        fix.corrects = Some(wrong.event_id.clone());
        put(&conn, fix, "07");

        let c = candidates(&conn, "p", Some("s1"), None, &Signs::default()).unwrap();

        let cur = c.current.as_ref().expect("s1 has a task");
        assert_eq!(cur.task_id, "tj-cur");
        assert_eq!(cur.title, "Fix refresh");
        assert_eq!(cur.line.as_deref(), Some("tj-line"));
        let texts: Vec<_> = cur.recent.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            ["first", "second", "right"],
            "oldest first, no open, no corrected"
        );
        assert!(!cur.recent[0].event_id.is_empty());
        // The current task is not its own candidate; the line and the other task are.
        assert_eq!(ids(&c), ["tj-other", "tj-line"]);
        assert_eq!(c.candidates[1].kind, TaskKind::Line);
        assert_eq!(c.candidates[0].line, None);
    }

    #[test]
    fn recent_holds_the_last_twenty() {
        let (_dir, conn) = conn();
        open(&conn, "tj-cur", "Work", None, "00");
        for i in 1..=25 {
            note(
                &conn,
                "tj-cur",
                &format!("n{i}"),
                Some("s1"),
                &format!("{i:02}"),
            );
        }

        let c = candidates(&conn, "p", Some("s1"), None, &Signs::default()).unwrap();

        let recent = c.current.unwrap().recent;
        assert_eq!(recent.len(), 20);
        assert_eq!(recent[0].text, "n6");
        assert_eq!(recent[19].text, "n25");
    }

    #[test]
    fn recorded_holds_what_the_session_wrote_in_any_task_or_line() {
        let (_dir, conn) = conn();
        open_line(&conn, "tj-line", "Auth", "01");
        open_in_line(&conn, "tj-a", "Alpha", "tj-line", "02");
        open(&conn, "tj-b", "Beta", None, "03");
        note(&conn, "tj-a", "mine in a", Some("s1"), "04");
        note(&conn, "tj-b", "mine in b", Some("s1"), "05");
        note(&conn, "tj-a", "another session's", Some("s2"), "06");
        // A capture writes a line's entry with no session, its source names it.
        let mut on_line = event("tj-line", EventType::Decision, "mine on the line");
        on_line.meta = serde_json::json!({"source": {"session_id": "s1", "transcript": "/t",
                                                      "from": "a", "to": "b"}});
        put(&conn, on_line, "07");
        let wrong = note(&conn, "tj-b", "mine, corrected", Some("s1"), "08");
        let mut fix = event("tj-b", EventType::Correction, "fixed");
        fix.corrects = Some(wrong.event_id.clone());
        put(&conn, fix, "09");

        let c = candidates(&conn, "p", Some("s1"), Some("tj-a"), &Signs::default()).unwrap();

        let recorded: Vec<_> = c
            .recorded
            .iter()
            .map(|r| (r.task_id.as_str(), r.text.as_str()))
            .collect();
        assert_eq!(
            recorded,
            [
                ("tj-a", "mine in a"),
                ("tj-b", "mine in b"),
                ("tj-line", "mine on the line")
            ],
            "oldest first, this session only, no corrected"
        );
        assert_eq!(c.recorded[2].kind, "decision");
        assert!(candidates(&conn, "p", None, None, &Signs::default())
            .unwrap()
            .recorded
            .is_empty());
    }

    #[test]
    fn recorded_holds_the_last_fifty() {
        let (_dir, conn) = conn();
        open(&conn, "tj-cur", "Work", None, "00");
        for i in 1..=55 {
            note(
                &conn,
                "tj-cur",
                &format!("n{i}"),
                Some("s1"),
                &format!("{i:02}"),
            );
        }

        let recorded = candidates(&conn, "p", Some("s1"), None, &Signs::default())
            .unwrap()
            .recorded;

        assert_eq!(recorded.len(), 50);
        assert_eq!(recorded[0].text, "n6");
        assert_eq!(recorded[49].text, "n55");
    }

    #[test]
    fn prefer_overrides_the_session_task() {
        let (_dir, conn) = conn();
        open(&conn, "tj-a", "Alpha", None, "01");
        open(&conn, "tj-b", "Beta", None, "02");
        note(&conn, "tj-a", "mine", Some("s1"), "03");

        let plain = candidates(&conn, "p", Some("s1"), None, &Signs::default()).unwrap();
        assert_eq!(plain.current.unwrap().task_id, "tj-a");

        let pinned = candidates(&conn, "p", Some("s1"), Some("tj-b"), &Signs::default()).unwrap();
        assert_eq!(pinned.current.as_ref().unwrap().task_id, "tj-b");
        assert_eq!(ids(&pinned), ["tj-a"]);
    }

    #[test]
    fn empty_signs_still_answer() {
        let (_dir, conn) = conn();
        open(&conn, "tj-b", "Beta", None, "02");
        open(&conn, "tj-a", "Alpha", None, "01");
        open(&conn, "tj-c", "Gamma", None, "03");

        let c = candidates(&conn, "p", None, None, &Signs::default()).unwrap();

        assert!(c.current.is_none());
        assert_eq!(ids(&c), ["tj-c", "tj-b", "tj-a"], "newest first");
        assert_eq!(c.schema, "tj-candidates/1");
    }

    #[test]
    fn equal_scores_break_by_time_then_id() {
        let (_dir, conn) = conn();
        open(&conn, "tj-b", "Same", None, "05");
        open(&conn, "tj-a", "Same", None, "05");

        let c = candidates(&conn, "p", None, None, &Signs::default()).unwrap();

        assert_eq!(ids(&c), ["tj-a", "tj-b"]);
    }

    #[test]
    fn signs_json_fields_are_all_optional() {
        let s: Signs = serde_json::from_str("{}").unwrap();
        assert!(s.prompt.is_none() && s.files.is_empty());
        let s: Signs = serde_json::from_str(r#"{"branch":"main","files":["a"]}"#).unwrap();
        assert_eq!(s.branch.as_deref(), Some("main"));
    }

    #[test]
    fn json_shape_is_the_contract() {
        let (_dir, conn) = conn();
        open_line(&conn, "tj-line", "Auth", "01");
        open(&conn, "tj-a", "Alpha", None, "02");

        let c = candidates(&conn, "p", None, None, &Signs::default()).unwrap();
        let v = serde_json::to_value(&c).unwrap();

        assert_eq!(v["schema"], "tj-candidates/1");
        assert!(v["current"].is_null());
        assert_eq!(v["recorded"], serde_json::json!([]));
        assert_eq!(v["candidates"][0]["kind"], "task");
        assert_eq!(v["candidates"][1]["kind"], "line");
        assert!(v["candidates"][0]["line"].is_null());
        assert!(v["candidates"][0]["last_event_at"].is_string());
    }
}
