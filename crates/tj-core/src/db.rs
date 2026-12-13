use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;

/// One forward-only schema migration. Migrations are applied in `version`
/// order; each is recorded in `schema_migrations` so re-running `open()`
/// is idempotent.
struct Migration {
    version: i64,
    sql: &'static str,
}

/// The baseline schema of the v2 store. Every database 1.0 opens lives under
/// `<data_dir>/v2` and was created by it, so the chain starts here; the older
/// chain (v001–v014) built the pre-1.0 databases, which 1.0 never opens.
///
/// `index_state` is the one progress mark: how far the JSONL log of a
/// project is indexed (`last_indexed_event_id`), so `ingest_new_events` reads
/// only the tail.
///
/// `events_index.detail` keeps each event's `meta`, `refs` and `supersedes`
/// as JSON, which the brief reads; `task_pack_cache.truncated` keeps whether
/// a cached pack was cut to fit its budget.
const MIGRATION_001: &str = r#"
CREATE TABLE tasks (
  task_id        TEXT PRIMARY KEY,
  title          TEXT NOT NULL,
  status         TEXT NOT NULL,
  project_hash   TEXT NOT NULL,
  opened_at      TEXT NOT NULL,
  closed_at      TEXT,
  last_event_at  TEXT NOT NULL,
  goal           TEXT,
  outcome        TEXT,
  outcome_tag    TEXT,
  parent_id      TEXT,
  kind           TEXT NOT NULL DEFAULT 'task'
);
CREATE INDEX idx_tasks_project ON tasks(project_hash, last_event_at DESC);
CREATE INDEX idx_tasks_parent ON tasks(parent_id);

CREATE TABLE events_index (
  event_id      TEXT PRIMARY KEY,
  task_id       TEXT NOT NULL,
  type          TEXT NOT NULL,
  timestamp     TEXT NOT NULL,
  confidence    REAL,
  artifacts     TEXT,
  session_id    TEXT,
  corrected_by  TEXT,
  author        TEXT,
  detail        TEXT
);
CREATE INDEX idx_events_task_time ON events_index(task_id, timestamp DESC);
CREATE INDEX idx_events_session_time ON events_index(session_id, timestamp);

CREATE TABLE decisions (
  decision_id    TEXT PRIMARY KEY,
  task_id        TEXT NOT NULL,
  text           TEXT NOT NULL,
  status         TEXT NOT NULL,
  superseded_by  TEXT,
  alternatives   TEXT
);

CREATE TABLE evidence (
  evidence_id           TEXT PRIMARY KEY,
  task_id               TEXT NOT NULL,
  text                  TEXT NOT NULL,
  strength              TEXT NOT NULL,
  refers_to_decision_id TEXT
);

CREATE TABLE task_pack_cache (
  task_id             TEXT NOT NULL,
  mode                TEXT NOT NULL,
  text                TEXT NOT NULL,
  generated_at        TEXT NOT NULL,
  source_event_count  INTEGER NOT NULL,
  truncated           INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (task_id, mode)
);

CREATE VIRTUAL TABLE search_fts USING fts5(
  task_id UNINDEXED,
  event_id UNINDEXED,
  text,
  type
);

CREATE TABLE index_state (
  project_hash          TEXT PRIMARY KEY,
  last_indexed_event_id TEXT NOT NULL,
  updated_at            TEXT NOT NULL
);
"#;

/// The version of the program that rendered a cached brief: a brief cached
/// by another version is rendered again, so an upgrade never serves the old
/// layout.
const MIGRATION_002: &str = r#"
ALTER TABLE task_pack_cache ADD COLUMN format TEXT NOT NULL DEFAULT '';
"#;

/// A task's topic, and the marks given to decisions and rejections after they
/// were written (`amend` entries with `meta.decision`): the newest per
/// decision, by its timestamp.
const MIGRATION_003: &str = r#"
ALTER TABLE tasks ADD COLUMN topic TEXT;
CREATE TABLE decision_marks (decision_id TEXT PRIMARY KEY, files TEXT NOT NULL, topic TEXT, marked_at TEXT NOT NULL);
"#;

/// All schema migrations in version order. Append new entries here; never
/// edit a published migration's `sql` — write a new one instead.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: MIGRATION_001,
    },
    Migration {
        version: 2,
        sql: MIGRATION_002,
    },
    Migration {
        version: 3,
        sql: MIGRATION_003,
    },
];

fn apply_migrations(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version    INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        )",
    )
    .context("create schema_migrations table")?;

    let applied: HashSet<i64> = {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_migrations")
            .context("select applied versions")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, i64>(0))
            .context("iterate schema_migrations")?;
        rows.collect::<rusqlite::Result<HashSet<_>>>()
            .context("collect applied versions")?
    };

    for migration in MIGRATIONS {
        if applied.contains(&migration.version) {
            continue;
        }

        // One IMMEDIATE transaction per migration: it takes the write lock up
        // front, so a second process opening the same fresh DB waits here and
        // then sees the version as applied instead of re-running its ALTERs.
        // The migration and its row commit together — a failure halfway rolls
        // the whole migration back instead of leaving a partial schema.
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
                .with_context(|| format!("begin schema migration v{:03}", migration.version))?;
        let already_applied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
            rusqlite::params![migration.version],
            |r| r.get(0),
        )?;
        if already_applied {
            continue;
        }

        tx.execute_batch(migration.sql)
            .with_context(|| format!("apply schema migration v{:03}", migration.version))?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![
                migration.version,
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ],
        )
        .with_context(|| {
            format!(
                "record schema migration v{:03} as applied",
                migration.version
            )
        })?;
        tx.commit()
            .with_context(|| format!("commit schema migration v{:03}", migration.version))?;
    }
    Ok(())
}

use crate::event::{Event, EventType};

pub fn upsert_task_from_event(
    conn: &Connection,
    event: &Event,
    project_hash: &str,
) -> anyhow::Result<()> {
    match event.event_type {
        EventType::Open => {
            let title = event
                .meta
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(&event.text)
                .to_string();
            let parent_id = event
                .meta
                .get("parent_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            // A line is a task opened with `meta.kind = "line"`; anything
            // else is a plain task.
            let kind = match event.meta.get("kind").and_then(|v| v.as_str()) {
                Some("line") => "line",
                _ => "task",
            };
            // ON CONFLICT intentionally does not overwrite parent_id — parent
            // is set once at creation; re-parenting is a separate future path.
            conn.execute(
                "INSERT INTO tasks(task_id, title, status, project_hash, opened_at, last_event_at, parent_id, kind)
                 VALUES (?1, ?2, 'open', ?3, ?4, ?4, ?5, ?6)
                 ON CONFLICT(task_id) DO UPDATE SET last_event_at = ?4",
                rusqlite::params![event.task_id, title, project_hash, event.timestamp, parent_id, kind],
            )?;

            // A goal given at creation rides in the open event's meta so a
            // rebuild from the JSONL restores it. A replay over an existing row
            // keeps a goal changed since.
            if let Some(goal) = event.meta.get("goal").and_then(|v| v.as_str()) {
                conn.execute(
                    "UPDATE tasks SET goal = COALESCE(goal, ?2) WHERE task_id = ?1",
                    rusqlite::params![event.task_id, goal],
                )?;
            }
            // So does a topic.
            let topic = event.meta.get("topic").and_then(|v| v.as_str());
            if let Some(topic) = topic.and_then(crate::scope::topic) {
                conn.execute(
                    "UPDATE tasks SET topic = COALESCE(topic, ?2) WHERE task_id = ?1",
                    rusqlite::params![event.task_id, topic],
                )?;
            }
        }
        // The mark of a decision (`meta.decision`) changes nothing of the
        // task it is written in: index_event keeps it.
        EventType::Amend if event.meta.get("decision").is_some() => {}
        EventType::Amend => {
            if let Some(goal) = event.meta.get("goal").and_then(|v| v.as_str()) {
                set_task_goal(conn, &event.task_id, goal)?;
            }
            // `parent_id` set to a line id moves the task into that line,
            // `null` takes it out of its line; an absent key changes nothing.
            // Replays never validate the line: an old event must not fail one.
            match event.meta.get("parent_id") {
                Some(serde_json::Value::String(line)) => {
                    set_task_parent(conn, &event.task_id, Some(line))?
                }
                Some(serde_json::Value::Null) => set_task_parent(conn, &event.task_id, None)?,
                _ => {}
            }
            // A topic, normalised; `null` or an empty one takes it away.
            if let Some(topic) = event.meta.get("topic") {
                let topic = topic.as_str().and_then(crate::scope::topic);
                conn.execute(
                    "UPDATE tasks SET topic = ?2 WHERE task_id = ?1",
                    rusqlite::params![event.task_id, topic],
                )?;
            }
        }
        EventType::Close => {
            conn.execute(
                "UPDATE tasks SET status='closed', closed_at=?2, last_event_at=?2 WHERE task_id=?1",
                rusqlite::params![event.task_id, event.timestamp],
            )?;
            // Restore closure metadata from the event so the recorded outcome
            // survives a full rebuild_state replay — the tasks row is rebuilt
            // from events, and set_task_outcome's direct DB write would be lost.
            if let Some(outcome) = event.meta.get("outcome").and_then(|v| v.as_str()) {
                let tag = event.meta.get("outcome_tag").and_then(|v| v.as_str());
                conn.execute(
                    "UPDATE tasks SET outcome=?2, outcome_tag=?3 WHERE task_id=?1",
                    rusqlite::params![event.task_id, outcome, tag],
                )?;
            }
        }
        EventType::Reopen => {
            conn.execute(
                "UPDATE tasks SET status='open', closed_at=NULL, last_event_at=?2 WHERE task_id=?1",
                rusqlite::params![event.task_id, event.timestamp],
            )?;
        }
        EventType::Rename => {
            // The new human-readable title is the event text. Replaying the
            // JSONL in order means the last Rename wins — exactly what we want.
            let title = event
                .meta
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(&event.text);
            conn.execute(
                "UPDATE tasks SET title=?2, last_event_at=?3 WHERE task_id=?1",
                rusqlite::params![event.task_id, title, event.timestamp],
            )?;
        }
        _ => {
            conn.execute(
                "UPDATE tasks SET last_event_at=?2 WHERE task_id=?1",
                rusqlite::params![event.task_id, event.timestamp],
            )?;
        }
    }
    Ok(())
}

use std::io::BufRead;

pub fn list_all_projects(state_dir: impl AsRef<Path>) -> anyhow::Result<Vec<String>> {
    let dir = state_dir.as_ref();
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("sqlite") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                out.push(stem.to_string());
            }
        }
    }
    Ok(out)
}

/// Replay the whole log from scratch: `search_fts` is cleared once, then every
/// event is indexed again. Commits in chunks like [`ingest_new_events`].
pub fn rebuild_state(
    conn: &Connection,
    jsonl_path: impl AsRef<Path>,
    project_hash: &str,
) -> anyhow::Result<usize> {
    replay(conn, jsonl_path.as_ref(), project_hash, true)
}

/// The events of a JSONL log in order. Malformed lines are skipped with a
/// warning so that one bad event cannot abort an otherwise-recoverable replay;
/// read errors still propagate.
fn log_events(f: std::fs::File) -> impl Iterator<Item = anyhow::Result<Event>> {
    std::io::BufReader::new(WaitForWriter(f))
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let line = match line.with_context(|| format!("read line {i}")) {
                Ok(line) => line,
                Err(e) => return Some(Err(e)),
            };
            if line.trim().is_empty() {
                return None;
            }

            match serde_json::from_str(&line) {
                Ok(event) => Some(Ok(event)),
                Err(err) => {
                    tracing::warn!(
                        line_number = i + 1,
                        error = %err,
                        "skipping malformed JSONL line"
                    );
                    None
                }
            }
        })
}

/// A log read that waits out a writer. On Windows a byte-range lock is
/// mandatory: while another process appends under its exclusive lock (see
/// `JsonlWriter`), a read of the file fails with `ERROR_LOCK_VIOLATION`. The
/// writer holds the lock for one append, so the read waits and tries again,
/// for 5 seconds at most.
struct WaitForWriter<R>(R);

impl<R: std::io::Read> std::io::Read for WaitForWriter<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        const ERROR_LOCK_VIOLATION: i32 = 33;
        const STEP: std::time::Duration = std::time::Duration::from_millis(10);
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

        let mut waited = std::time::Duration::ZERO;
        loop {
            match self.0.read(buf) {
                Err(e)
                    if cfg!(windows)
                        && e.raw_os_error() == Some(ERROR_LOCK_VIOLATION)
                        && waited < LIMIT =>
                {
                    std::thread::sleep(STEP);
                    waited += STEP;
                }
                result => return result,
            }
        }
    }
}

/// Returns whether a task with this id has been recorded in the derived
/// state. Cheap O(1) lookup against the `tasks` primary key. Callers
/// should run [`ingest_new_events`] first if they want to see the latest
/// JSONL state.
pub fn task_exists(conn: &Connection, task_id: &str) -> anyhow::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tasks WHERE task_id = ?1",
        rusqlite::params![task_id],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

/// Status string for an existing task (e.g. "open", "closed"). Returns
/// `None` when the task is unknown — caller decides whether that's a
/// hard error or a route-to-pending case.
pub fn task_status(conn: &Connection, task_id: &str) -> anyhow::Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT status FROM tasks WHERE task_id = ?1")?;
    let mut rows = stmt.query(rusqlite::params![task_id])?;
    Ok(rows.next()?.map(|r| r.get::<_, String>(0)).transpose()?)
}

/// Set or replace `tasks.goal` for an existing task. Caller is
/// expected to have validated the task exists (via `task_exists`); we
/// don't error on no-op rows so the upsert pattern is uniform.
pub fn set_task_goal(conn: &Connection, task_id: &str, goal: &str) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE tasks SET goal = ?1 WHERE task_id = ?2",
        rusqlite::params![goal, task_id],
    )
    .with_context(|| format!("set goal for {task_id}"))?;
    // Pack cache is now stale for this task — drop the entry so the
    // next render picks up the new goal.
    conn.execute(
        "DELETE FROM task_pack_cache WHERE task_id = ?1",
        rusqlite::params![task_id],
    )?;
    Ok(())
}

/// Set or replace the closure metadata. Pass `None` for `outcome_tag`
/// to leave it unset; pass `Some("done"|"abandoned"|"superseded")`
/// for a structured tag. Free-text `outcome` is the primary field.
pub fn set_task_outcome(
    conn: &Connection,
    task_id: &str,
    outcome: &str,
    outcome_tag: Option<&str>,
) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE tasks SET outcome = ?1, outcome_tag = ?2 WHERE task_id = ?3",
        rusqlite::params![outcome, outcome_tag, task_id],
    )
    .with_context(|| format!("set outcome for {task_id}"))?;
    conn.execute(
        "DELETE FROM task_pack_cache WHERE task_id = ?1",
        rusqlite::params![task_id],
    )?;
    Ok(())
}

/// What a task row is: an ordinary task, or a line that groups tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Task,
    Line,
}

/// The kind of an existing task; `None` when the task is unknown.
pub fn task_kind(conn: &Connection, task_id: &str) -> anyhow::Result<Option<TaskKind>> {
    let kind: Option<String> = conn
        .query_row(
            "SELECT kind FROM tasks WHERE task_id = ?1",
            rusqlite::params![task_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(kind.map(|k| {
        if k == "line" {
            TaskKind::Line
        } else {
            TaskKind::Task
        }
    }))
}

/// Move a task into the line `parent_id`, or out of its line with `None`.
/// Writes only `tasks.parent_id`; the caller validates the line. The pack
/// cache of the old and the new line is dropped, because their task list
/// changed, and so is the task's own: its brief names its line and shows the
/// line's decisions.
pub fn set_task_parent(
    conn: &Connection,
    task_id: &str,
    parent_id: Option<&str>,
) -> anyhow::Result<()> {
    let old_parent = parent_of(conn, task_id)?;
    conn.execute(
        "UPDATE tasks SET parent_id = ?1 WHERE task_id = ?2",
        rusqlite::params![parent_id, task_id],
    )
    .with_context(|| format!("set parent for {task_id}"))?;

    for id in old_parent
        .as_deref()
        .into_iter()
        .chain(parent_id)
        .chain(Some(task_id))
    {
        conn.execute(
            "DELETE FROM task_pack_cache WHERE task_id = ?1",
            rusqlite::params![id],
        )?;
    }
    Ok(())
}

/// The open task of `project_hash` whose most recent event carries
/// `meta.session_id == session_id` — the task a live agent session is
/// working on. `None` when the session has no event on an open task. A line
/// is never that task: it groups tasks, the session works inside them.
pub fn active_task_for_session(
    conn: &Connection,
    project_hash: &str,
    session_id: &str,
) -> anyhow::Result<Option<String>> {
    let id: Option<String> = conn
        .query_row(
            "SELECT ei.task_id FROM events_index ei
             JOIN tasks t ON t.task_id = ei.task_id
             WHERE ei.session_id = ?2 AND t.project_hash = ?1 AND t.status = 'open'
               AND t.kind != 'line'
             ORDER BY ei.timestamp DESC, ei.rowid DESC LIMIT 1",
            rusqlite::params![project_hash, session_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(id)
}

/// Read-only metadata bundle used by pack rendering. Returns `None` for
/// unknown tasks.
#[derive(Debug, Clone, Default)]
pub struct TaskMetadata {
    pub goal: Option<String>,
    pub outcome: Option<String>,
    pub outcome_tag: Option<String>,
}

pub fn task_metadata(conn: &Connection, task_id: &str) -> anyhow::Result<Option<TaskMetadata>> {
    let mut stmt =
        conn.prepare("SELECT goal, outcome, outcome_tag FROM tasks WHERE task_id = ?1")?;
    let mut rows = stmt.query(rusqlite::params![task_id])?;
    Ok(match rows.next()? {
        Some(r) => Some(TaskMetadata {
            goal: r.get::<_, Option<String>>(0)?,
            outcome: r.get::<_, Option<String>>(1)?,
            outcome_tag: r.get::<_, Option<String>>(2)?,
        }),
        None => None,
    })
}

/// Score-weighted relationship between a fresh prompt's artifacts and
/// every prior task's artifacts. Higher score = stronger continuation
/// signal. Threshold tuning is the caller's job; v0.6.0 auto-link
/// keeps anything with score > 0.0.
#[derive(Debug, Clone)]
pub struct RelatedTask {
    pub task_id: String,
    pub status: String,
    pub score: f64,
}

/// Find tasks whose events overlap the given artifacts on any
/// dimension we have a signal for. Weights:
///   shared linked_issue → +1.0   (strongest, ticket id is unique)
///   shared commit_hash  → +0.8   (commits are nearly unique)
///   shared file path    → +0.3   (files churn across tasks)
///
/// The scan reads `events_index.artifacts` (JSON) directly with LIKE
/// substring matches — JSON1 would be cleaner but keeps the codepath
/// dependency-free. Returns top hits sorted by score desc; ties keep
/// the most-recent task first.
pub fn find_related_tasks(
    conn: &Connection,
    arts: &crate::artifacts::Artifacts,
) -> anyhow::Result<Vec<RelatedTask>> {
    use std::collections::HashMap;
    if arts.is_empty() {
        return Ok(Vec::new());
    }
    let mut scores: HashMap<String, f64> = HashMap::new();
    let mut last_seen: HashMap<String, String> = HashMap::new();

    let needles: Vec<(String, f64)> = arts
        .linked_issues
        .iter()
        .map(|s| (s.clone(), 1.0))
        .chain(arts.commit_hashes.iter().map(|s| (s.clone(), 0.8)))
        .chain(arts.files.iter().map(|s| (s.clone(), 0.3)))
        .collect();

    for (needle, weight) in needles {
        let pattern = format!("%\"{}\"%", needle.replace('%', "\\%"));
        let mut stmt = conn.prepare(
            "SELECT DISTINCT task_id, MAX(timestamp) as ts FROM events_index
             WHERE artifacts LIKE ?1
             GROUP BY task_id
             ORDER BY ts DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![pattern], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, ts) = row?;
            *scores.entry(id.clone()).or_insert(0.0) += weight;
            last_seen.insert(id, ts);
        }
    }

    let mut out: Vec<RelatedTask> = Vec::with_capacity(scores.len());
    for (id, score) in scores {
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM tasks WHERE task_id = ?1",
                rusqlite::params![&id],
                |r| r.get(0),
            )
            .ok();
        if let Some(status) = status {
            out.push(RelatedTask {
                task_id: id,
                status,
                score,
            });
        }
    }
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let ts_a = last_seen.get(&a.task_id).cloned().unwrap_or_default();
                let ts_b = last_seen.get(&b.task_id).cloned().unwrap_or_default();
                ts_b.cmp(&ts_a)
            })
    });
    Ok(out)
}

/// Find tasks (open or closed) whose events reference any of the given
/// issue identifiers (FIN-868, JIRA-123, INC-7…). Looks at the
/// per-event `artifacts.linked_issues` column populated on ingest.
/// Returns `(task_id, status)` deduplicated, most-recent first. Used
/// by the v0.5.0 Phase C auto-link flow to recognise that a fresh
/// prompt is a continuation of a prior task.
pub fn find_tasks_by_linked_issues(
    conn: &Connection,
    issues: &[String],
) -> anyhow::Result<Vec<(String, String)>> {
    if issues.is_empty() {
        return Ok(Vec::new());
    }
    // Stage A: collect candidate task_ids whose events_index.artifacts
    // contains any of the requested issue strings. JSON1 is overkill
    // here — a substring LIKE on the raw JSON is correct given the
    // ticket id format ("FIN-868") never appears outside its own
    // linked_issues array.
    let mut candidate_ids: Vec<String> = Vec::new();
    for issue in issues {
        let pattern = format!("%\"{}\"%", issue.replace('%', "\\%"));
        let mut stmt = conn.prepare(
            "SELECT DISTINCT task_id FROM events_index
             WHERE artifacts LIKE ?1
             ORDER BY timestamp DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![pattern], |r| r.get::<_, String>(0))?;
        for r in rows {
            let id = r?;
            if !candidate_ids.contains(&id) {
                candidate_ids.push(id);
            }
        }
    }
    // Stage B: hydrate status for each candidate.
    let mut out = Vec::with_capacity(candidate_ids.len());
    for id in candidate_ids {
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM tasks WHERE task_id = ?1",
                rusqlite::params![&id],
                |r| r.get(0),
            )
            .ok();
        if let Some(s) = status {
            out.push((id, s));
        }
    }
    Ok(out)
}

/// Aggregate artifacts (commit hashes, PR URLs, ticket IDs, files,
/// branches) across every event of a task, deduplicated. Reads the
/// per-event JSON payload that `ingest_new_events` populated. Skips
/// events whose `artifacts` column is NULL or unparseable rather than
/// failing the pack render, and corrected events, so a wrong hash or path
/// drops out once a correction retires it.
pub fn task_artifacts(
    conn: &Connection,
    task_id: &str,
) -> anyhow::Result<crate::artifacts::Artifacts> {
    let mut stmt = conn.prepare(
        "SELECT artifacts FROM events_index
         WHERE task_id = ?1 AND artifacts IS NOT NULL AND corrected_by IS NULL
         ORDER BY timestamp ASC",
    )?;
    let rows = stmt.query_map(rusqlite::params![task_id], |r| r.get::<_, String>(0))?;
    let mut acc = crate::artifacts::Artifacts::default();
    for row in rows {
        let json = row?;
        if let Ok(parsed) = serde_json::from_str::<crate::artifacts::Artifacts>(&json) {
            acc.merge(parsed);
        }
    }
    Ok(acc)
}

/// How far the log is indexed for a project: the `index_state` row as
/// `(last_indexed_event_id, updated_at)`. `None` when the project has never
/// been indexed.
type IndexMark = (String, String);

fn read_mark(conn: &Connection, project_hash: &str) -> anyhow::Result<Option<IndexMark>> {
    Ok(conn
        .query_row(
            "SELECT last_indexed_event_id, updated_at FROM index_state WHERE project_hash = ?1",
            rusqlite::params![project_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

fn record_last_indexed(
    conn: &Connection,
    project_hash: &str,
    event_id: &str,
) -> anyhow::Result<IndexMark> {
    let mark = (
        event_id.to_string(),
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    );
    conn.execute(
        "INSERT INTO index_state(project_hash, last_indexed_event_id, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(project_hash) DO UPDATE SET
             last_indexed_event_id = excluded.last_indexed_event_id,
             updated_at = excluded.updated_at",
        rusqlite::params![project_hash, mark.0, mark.1],
    )?;

    Ok(mark)
}

/// Events a replay indexes per transaction. Each commit moves the marker, so
/// a replay killed partway (a hook timeout) resumes after its last chunk
/// instead of starting over, and other writers wait one chunk at most.
const REPLAY_CHUNK: usize = 500;

/// Read only the tail of the JSONL log since the last call. The cheap path
/// for hot loops (every MCP tool invocation): scan to the marker, ingest
/// the rest, update the marker.
///
/// Falls back to a full replay (see [`rebuild_state`]) in two cases:
/// - No marker yet for this project (nothing indexed yet).
/// - The stored marker is not present in the JSONL (corrupted / truncated
///   file). A `tracing::warn!` is emitted so the operator notices.
pub fn ingest_new_events(
    conn: &Connection,
    jsonl_path: impl AsRef<Path>,
    project_hash: &str,
) -> anyhow::Result<usize> {
    replay(conn, jsonl_path.as_ref(), project_hash, false)
}

/// Index the log after the marker — or all of it when `from_scratch` or there
/// is no usable marker, clearing `search_fts` first — in chunks of
/// [`REPLAY_CHUNK`] events. Returns how many events it indexed.
fn replay(
    conn: &Connection,
    jsonl_path: &Path,
    project_hash: &str,
    mut from_scratch: bool,
) -> anyhow::Result<usize> {
    let mut count = 0;

    'pass: loop {
        let f = match std::fs::File::open(jsonl_path) {
            Ok(f) => f,
            // A fresh project has no events log on disk yet — there is simply nothing
            // to read, which is not an error (this is what crashed task_create the
            // first time the journal was touched in a new worktree).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(count),
            Err(e) => return Err(anyhow::Error::new(e).context(format!("open {jsonl_path:?}"))),
        };
        let mut events = log_events(f);
        let mut committed: Option<IndexMark> = None;

        loop {
            // IMMEDIATE: the marker is read under the write lock, so two
            // processes never index the same chunk.
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let mark = read_mark(&tx, project_hash)?;

            if committed.is_none() {
                match mark.filter(|_| !from_scratch) {
                    None => {
                        clear_search_fts(&tx, project_hash)?;
                    }
                    Some((marker, _)) => {
                        let mut found = false;
                        for event in events.by_ref() {
                            if event?.event_id == marker {
                                found = true;
                                break;
                            }
                        }
                        if !found {
                            tracing::warn!(
                                project_hash = project_hash,
                                marker = marker.as_str(),
                                "last_indexed_event_id not found in JSONL — falling back to full rebuild"
                            );
                            from_scratch = true;
                            continue 'pass;
                        }
                    }
                }
            } else if mark != committed {
                // Another process indexed past our last chunk: go on from its marker.
                from_scratch = false;
                continue 'pass;
            }

            let mut in_chunk = 0;
            let mut last_event_id = None;
            for event in events.by_ref().take(REPLAY_CHUNK) {
                let event = event?;
                upsert_task_from_event(&tx, &event, project_hash)?;
                index_event(&tx, &event)?;
                last_event_id = Some(event.event_id);
                in_chunk += 1;
            }

            if let Some(eid) = last_event_id {
                committed = Some(record_last_indexed(&tx, project_hash, &eid)?);
            }
            tx.commit()?;
            count += in_chunk;

            if in_chunk < REPLAY_CHUNK {
                return Ok(count);
            }
        }
    }
}

/// Drop this project's rows from `search_fts` before a replay re-inserts
/// them: one scan, where deleting per event scanned the table every time.
fn clear_search_fts(conn: &Connection, project_hash: &str) -> anyhow::Result<()> {
    conn.execute(
        "DELETE FROM search_fts
         WHERE task_id NOT IN (SELECT task_id FROM tasks WHERE project_hash <> ?1)",
        rusqlite::params![project_hash],
    )?;

    Ok(())
}

/// The `search_fts` rowid of an event: a stable FNV-1a hash of its id.
/// `event_id` is UNINDEXED, so finding an event's row by it scans the whole
/// table; by rowid, re-indexing an event replaces its row in O(log n).
// ponytail: two ids hashing alike (odds ~n²/2^64) would share one search row;
// a mapping table removes that if it ever matters.
pub(crate) fn fts_rowid(event_id: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in event_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }

    (hash >> 1) as i64
}

pub fn index_event(conn: &Connection, event: &Event) -> anyhow::Result<()> {
    // An amend only changes task metadata, which upsert_task_from_event
    // applies. It is not reasoning: keeping it out of events_index and
    // search_fts keeps it out of packs and search.
    if event.event_type == EventType::Amend {
        if let Some(decision) = event.meta.get("decision").and_then(|v| v.as_str()) {
            index_mark(conn, event, decision)?;
        }
        return invalidate_pack_cascade(conn, &event.task_id);
    }

    let type_str = serde_json::to_value(event.event_type)?
        .as_str()
        .unwrap()
        .to_string();
    // v0.5.0 Phase B: scrape artifacts (commit hashes, PR URLs, ticket
    // IDs, file paths, branch names) out of the event text. Storing
    // per-event so it can be recomputed without touching foreign
    // events; pack aggregates and dedupes across events at render time.
    let mut artifacts = crate::artifacts::extract(&event.text);
    // v0.26.5: structured artifacts harvested deterministically at close
    // (git/gh: PR url, commit, branch) ride in `event.meta["artifacts"]`.
    // Merge them so reliable refs land without depending on the lossy text
    // regex — this is what puts clickable links on a closed task.
    if let Some(meta_arts) = event
        .meta
        .get("artifacts")
        .cloned()
        .and_then(|v| serde_json::from_value::<crate::artifacts::Artifacts>(v).ok())
    {
        artifacts.merge(meta_arts);
    }
    let artifacts_json = if artifacts.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&artifacts)?)
    };
    let session_id = event.meta.get("session_id").and_then(|v| v.as_str());
    let author_str = serde_json::to_value(event.author)?
        .as_str()
        .unwrap()
        .to_string();
    let detail = serde_json::json!({
        "meta": event.meta,
        "refs": event.refs,
        "supersedes": event.supersedes,
    })
    .to_string();
    conn.execute(
        "INSERT OR REPLACE INTO events_index(event_id, task_id, type, timestamp, confidence, artifacts, session_id, author, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            event.event_id, event.task_id, type_str,
            event.timestamp, event.confidence, artifacts_json, session_id,
            author_str, detail
        ],
    )?;
    // search_fts has no PK; replacing by the event's own rowid keeps it
    // idempotent across replays.
    conn.execute(
        "INSERT OR REPLACE INTO search_fts(rowid, task_id, event_id, text, type)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            fts_rowid(&event.event_id),
            event.task_id,
            event.event_id,
            event.text,
            type_str
        ],
    )?;

    if event.event_type == EventType::Decision {
        // v0.12.0: project structured alternatives (meta.alternatives) into
        // a dedicated column so pack can render "considered A/B/C, chose X".
        // Stored as the verbatim JSON of the meta value; NULL when absent.
        let alternatives_json = match event.meta.get("alternatives") {
            Some(v) if !v.is_null() => Some(serde_json::to_string(v)?),
            _ => None,
        };
        conn.execute(
            "INSERT OR REPLACE INTO decisions(decision_id, task_id, text, status, alternatives)
             VALUES (?1, ?2, ?3, 'active', ?4)",
            rusqlite::params![event.event_id, event.task_id, event.text, alternatives_json],
        )?;
    }

    // A decision or rejection that names the decision it replaces retires it
    // just as a supersede event does.
    if matches!(
        event.event_type,
        EventType::Supersede | EventType::Decision | EventType::Rejection
    ) {
        if let Some(target) = &event.supersedes {
            conn.execute(
                "UPDATE decisions SET status='superseded', superseded_by=?1 WHERE decision_id=?2",
                rusqlite::params![event.event_id, target],
            )?;
            // The target may be a line's decision, shown in its tasks' briefs.
            let target_task: Option<String> = conn
                .query_row(
                    "SELECT task_id FROM decisions WHERE decision_id=?1",
                    rusqlite::params![target],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(t) = target_task.filter(|t| *t != event.task_id) {
                invalidate_pack_cascade(conn, &t)?;
            }
        }
    }

    // A correction retires the event it corrects from packs and export-pr.
    // The target may sit in another task, whose cached pack is now stale too.
    if event.event_type == EventType::Correction {
        if let Some(target) = &event.corrects {
            conn.execute(
                "UPDATE events_index SET corrected_by=?1 WHERE event_id=?2",
                rusqlite::params![event.event_id, target],
            )?;
            let target_task: Option<String> = conn
                .query_row(
                    "SELECT task_id FROM events_index WHERE event_id=?1",
                    rusqlite::params![target],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(t) = target_task.filter(|t| *t != event.task_id) {
                invalidate_pack_cascade(conn, &t)?;
            }
        }
    }

    if event.event_type == EventType::Evidence {
        let strength_str = event
            .evidence_strength
            .map(|s| {
                serde_json::to_value(s)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .unwrap_or_else(|| "medium".into());
        conn.execute(
            "INSERT OR REPLACE INTO evidence(evidence_id, task_id, text, strength)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![event.event_id, event.task_id, event.text, strength_str],
        )?;
    }

    // Invalidate any cached pack for this task — and its parent, whose
    // Subtasks roll-up depends on this child.
    invalidate_pack_cascade(conn, &event.task_id)?;

    Ok(())
}

/// Keeps the mark `event` gives `decision` unless a newer one is kept.
fn index_mark(conn: &Connection, event: &Event, decision: &str) -> anyhow::Result<()> {
    let files: Vec<String> = event
        .meta
        .get("files")
        .and_then(|v| v.as_array())
        .map(|files| {
            files
                .iter()
                .filter_map(|f| f.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let topic = event
        .meta
        .get("topic")
        .and_then(|v| v.as_str())
        .and_then(crate::scope::topic);

    conn.execute(
        "INSERT INTO decision_marks(decision_id, files, topic, marked_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(decision_id) DO UPDATE
           SET files = excluded.files, topic = excluded.topic, marked_at = excluded.marked_at
           WHERE excluded.marked_at >= decision_marks.marked_at",
        rusqlite::params![
            decision,
            serde_json::to_string(&files)?,
            topic,
            event.timestamp
        ],
    )?;

    // The decision may sit in another task, whose briefs show its mark.
    let owner: Option<String> = conn
        .query_row(
            "SELECT task_id FROM events_index WHERE event_id = ?1",
            [decision],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(owner) = owner.filter(|t| *t != event.task_id) {
        invalidate_pack_cascade(conn, &owner)?;
    }

    Ok(())
}

/// Switch the DB to WAL. On a fresh file that needs an exclusive lock, and
/// SQLite answers SQLITE_BUSY at once — no busy handler, to avoid a deadlock —
/// when another connection is switching the same file: two processes opening
/// a fresh DB together. Retry briefly; once the file is in WAL it is a no-op.
fn enable_wal(conn: &Connection) -> anyhow::Result<()> {
    let mut attempts = 0;
    loop {
        match conn.execute_batch("PRAGMA journal_mode=WAL;") {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::DatabaseBusy && attempts < 100 =>
            {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            res => return res.context("set WAL journal mode"),
        }
    }
}

pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Connection> {
    if let Some(parent) = path.as_ref().parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create dir {parent:?}"))?;
    }
    let conn =
        Connection::open(&path).with_context(|| format!("open SQLite at {:?}", path.as_ref()))?;
    enable_wal(&conn)?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    apply_migrations(&conn).context("apply schema migrations")?;
    Ok(conn)
}

/// One row of the task list printed by `task-journal list`: enough to render
/// it without round-tripping for each task. `event_count` joins
/// `events_index` so we don't need a second query per row.
#[derive(Debug, Clone)]
pub struct TaskRow {
    pub task_id: String,
    pub title: String,
    pub status: String,
    pub last_event_at: String,
    pub event_count: usize,
}

/// All tasks for a project, ordered with open ones first (by recency)
/// then closed ones. Used by the CLI `list` command.
pub fn list_tasks_by_project(
    conn: &Connection,
    project_hash: &str,
) -> anyhow::Result<Vec<TaskRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.task_id, t.title, t.status, t.last_event_at,
                COALESCE(c.cnt, 0) AS event_count
         FROM tasks t
         LEFT JOIN (
             SELECT task_id, COUNT(*) AS cnt FROM events_index GROUP BY task_id
         ) c ON c.task_id = t.task_id
         WHERE t.project_hash = ?1
         ORDER BY (t.status = 'open') DESC, t.last_event_at DESC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![project_hash], |r| {
            Ok(TaskRow {
                task_id: r.get::<_, String>(0)?,
                title: r.get::<_, String>(1)?,
                status: r.get::<_, String>(2)?,
                last_event_at: r.get::<_, String>(3)?,
                event_count: r.get::<_, i64>(4)? as usize,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Top-level tasks for a project (those with no parent), ordered like
/// `list_tasks_by_project` — open first, then by recency. The roots of
/// the `list --tree` view.
pub fn top_level_tasks(conn: &Connection, project_hash: &str) -> anyhow::Result<Vec<TaskRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.task_id, t.title, t.status, t.last_event_at,
                COALESCE(c.cnt, 0) AS event_count
         FROM tasks t
         LEFT JOIN (
             SELECT task_id, COUNT(*) AS cnt FROM events_index GROUP BY task_id
         ) c ON c.task_id = t.task_id
         WHERE t.project_hash = ?1 AND t.parent_id IS NULL
         ORDER BY (t.status = 'open') DESC, t.last_event_at DESC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![project_hash], |r| {
            Ok(TaskRow {
                task_id: r.get::<_, String>(0)?,
                title: r.get::<_, String>(1)?,
                status: r.get::<_, String>(2)?,
                last_event_at: r.get::<_, String>(3)?,
                event_count: r.get::<_, i64>(4)? as usize,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Direct children of a task (one level), newest activity first.
pub fn children_of(conn: &Connection, task_id: &str) -> anyhow::Result<Vec<TaskRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.task_id, t.title, t.status, t.last_event_at,
                COALESCE(c.cnt, 0) AS event_count
         FROM tasks t
         LEFT JOIN (
             SELECT task_id, COUNT(*) AS cnt FROM events_index GROUP BY task_id
         ) c ON c.task_id = t.task_id
         WHERE t.parent_id = ?1
         ORDER BY (t.status = 'open') DESC, t.last_event_at DESC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![task_id], |r| {
            Ok(TaskRow {
                task_id: r.get::<_, String>(0)?,
                title: r.get::<_, String>(1)?,
                status: r.get::<_, String>(2)?,
                last_event_at: r.get::<_, String>(3)?,
                event_count: r.get::<_, i64>(4)? as usize,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The stored parent of a task, if any.
pub fn parent_of(conn: &Connection, task_id: &str) -> anyhow::Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT parent_id FROM tasks WHERE task_id = ?1")?;
    let mut rows = stmt.query(rusqlite::params![task_id])?;
    Ok(match rows.next()? {
        Some(r) => r.get::<_, Option<String>>(0)?,
        None => None,
    })
}

/// True if setting `new_parent` as the parent of `task_id` would create a
/// cycle (i.e. `new_parent` is `task_id` itself or a descendant of it).
/// Walks ancestors of `new_parent`; a depth cap guards against pre-existing
/// corrupt cycles.
pub fn would_create_cycle(
    conn: &Connection,
    task_id: &str,
    new_parent: &str,
) -> anyhow::Result<bool> {
    if task_id == new_parent {
        return Ok(true);
    }
    let mut cursor = Some(new_parent.to_string());
    for _ in 0..64 {
        let Some(cur) = cursor else {
            return Ok(false);
        };
        if cur == task_id {
            return Ok(true);
        }
        cursor = parent_of(conn, &cur)?;
    }
    // Depth cap exceeded — treat as a cycle to be safe.
    Ok(true)
}

/// Number of direct children of `task_id` whose status is still open.
pub fn count_open_children(conn: &Connection, task_id: &str) -> anyhow::Result<usize> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tasks WHERE parent_id = ?1 AND status = 'open'",
        rusqlite::params![task_id],
        |r| r.get(0),
    )?;
    Ok(n as usize)
}

/// Clear the pack cache for a task, its parent (the line's task list depends
/// on it), the other tasks of that line (their briefs show this task's
/// decisions of their topic) and, when the task is a line, every task in it
/// (their briefs show the line's decisions and title).
pub fn invalidate_pack_cascade(conn: &Connection, task_id: &str) -> anyhow::Result<()> {
    let clear = |id: &str| {
        conn.execute(
            "DELETE FROM task_pack_cache WHERE task_id = ?1
             OR task_id IN (SELECT task_id FROM tasks WHERE parent_id = ?1)",
            rusqlite::params![id],
        )
    };

    clear(task_id)?;
    if let Some(parent) = parent_of(conn, task_id)? {
        clear(&parent)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn task_exists_returns_true_for_known_id_false_otherwise() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        assert!(!task_exists(&conn, "tj-nope").unwrap());

        let e = make_open_event("tj-yes", "Hello");
        upsert_task_from_event(&conn, &e, "feedfacefeedface").unwrap();
        index_event(&conn, &e).unwrap();

        assert!(task_exists(&conn, "tj-yes").unwrap());
        assert!(!task_exists(&conn, "tj-nope").unwrap());
    }

    #[test]
    fn rename_event_updates_task_title() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let ph = "feedfacefeedface";

        let open_ev = make_open_event("tj-rn", "#: 5");
        upsert_task_from_event(&conn, &open_ev, ph).unwrap();
        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE task_id='tj-rn'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(title, "#: 5");

        let mut rename = crate::event::Event::new(
            "tj-rn",
            crate::event::EventType::Rename,
            crate::event::Author::Agent,
            crate::event::Source::Cli,
            "Support BID 29683996 — voucher refund 50% vs promised 100%".into(),
        );
        rename.timestamp = "2099-01-01T00:00:00.000Z".into();
        upsert_task_from_event(&conn, &rename, ph).unwrap();

        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE task_id='tj-rn'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            title,
            "Support BID 29683996 — voucher refund 50% vs promised 100%"
        );
    }

    #[test]
    fn close_event_restores_outcome_from_meta() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let ph = "feedfacefeedface";

        let open_ev = make_open_event("tj-cl", "T");
        upsert_task_from_event(&conn, &open_ev, ph).unwrap();

        let mut close = crate::event::Event::new(
            "tj-cl",
            crate::event::EventType::Close,
            crate::event::Author::Agent,
            crate::event::Source::Cli,
            "done".into(),
        );
        close.meta = serde_json::json!({"outcome": "Shipped the fix.", "outcome_tag": "done"});
        upsert_task_from_event(&conn, &close, ph).unwrap();

        let (status, outcome, tag): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT status, outcome, outcome_tag FROM tasks WHERE task_id='tj-cl'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "closed");
        assert_eq!(outcome.as_deref(), Some("Shipped the fix."));
        assert_eq!(tag.as_deref(), Some("done"));
    }

    #[test]
    fn fresh_db_runs_all_migrations() {
        let d = TempDir::new().unwrap();
        let p = d.path().join("state.sqlite");
        let conn = open(&p).unwrap();

        let applied: Vec<i64> = conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version")
            .unwrap()
            .query_map([], |r| r.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            applied,
            (1..=MIGRATIONS.len() as i64).collect::<Vec<_>>(),
            "every declared migration must be recorded"
        );
    }

    #[test]
    fn apply_migrations_is_idempotent_across_reopens() {
        let d = TempDir::new().unwrap();
        let p = d.path().join("state.sqlite");
        let _ = open(&p).unwrap();
        let _ = open(&p).unwrap();

        let count: i64 = open(&p)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            count,
            MIGRATIONS.len() as i64,
            "schema_migrations must contain exactly one row per declared migration after repeated opens"
        );
    }

    #[test]
    fn a_migration_failing_halfway_leaves_no_partial_schema() {
        let d = TempDir::new().unwrap();
        let conn = Connection::open(d.path().join("state.sqlite")).unwrap();
        // v001 creates `tasks` first, then `evidence`: make the latter fail.
        conn.execute_batch("CREATE TABLE evidence (x TEXT);")
            .unwrap();

        assert!(apply_migrations(&conn).is_err());

        let tasks: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'tasks'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tasks, 0, "v001's first CREATE must roll back");
        let v1: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v1, 0);
    }

    #[test]
    fn concurrent_opens_of_a_fresh_db_both_succeed() {
        let d = TempDir::new().unwrap();

        for round in 0..20 {
            let path = d.path().join(format!("state-{round}.sqlite"));
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let (path, barrier) = (path.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        open(&path).map(|_| ())
                    })
                })
                .collect();

            for h in handles {
                let res = h.join().unwrap();
                assert!(res.is_ok(), "round {round}: {:#}", res.unwrap_err());
            }
        }
    }

    fn make_text_event(text: &str) -> crate::event::Event {
        crate::event::Event::new(
            "tj-x",
            crate::event::EventType::Finding,
            crate::event::Author::User,
            crate::event::Source::Cli,
            text.into(),
        )
    }

    #[test]
    fn index_event_merges_structured_meta_artifacts() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        // Close-time harvest writes deterministic refs into meta.artifacts;
        // the event text itself has no scrapeable tokens.
        let mut ev = make_text_event("closed: shipped the pack cleanup");
        ev.meta = serde_json::json!({
            "artifacts": {
                "pr_urls": ["https://github.com/o/r/pull/51"],
                "commit_hashes": ["75f65e2"],
                "branch_names": ["feat/clean-pack"],
            }
        });
        index_event(&conn, &ev).unwrap();

        let arts = task_artifacts(&conn, "tj-x").unwrap();
        assert!(
            arts.pr_urls.iter().any(|p| p.contains("/pull/51")),
            "pr merged"
        );
        assert!(
            arts.commit_hashes.iter().any(|c| c == "75f65e2"),
            "commit merged"
        );
        assert!(
            arts.branch_names.iter().any(|b| b == "feat/clean-pack"),
            "branch merged"
        );
    }

    #[test]
    fn task_artifacts_leave_out_corrected_events() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let wrong = make_text_event("fixed in commit dead00beef, see src/gone.rs");
        let kept = make_text_event("also touched src/kept.rs");
        let mut corr = make_text_event("the hash and path above were wrong");
        corr.event_type = crate::event::EventType::Correction;
        corr.corrects = Some(wrong.event_id.clone());
        for e in [&wrong, &kept, &corr] {
            index_event(&conn, e).unwrap();
        }

        let arts = task_artifacts(&conn, "tj-x").unwrap();
        assert!(arts.commit_hashes.is_empty(), "{:?}", arts.commit_hashes);
        assert_eq!(arts.files, vec!["src/kept.rs".to_string()]);
    }

    #[test]
    fn fresh_db_has_only_the_new_tables() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("state.sqlite")).unwrap();
        let names = |sql: &str| -> Vec<String> {
            conn.prepare(sql)
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };

        // FTS5 keeps its rows in shadow tables named after the virtual table.
        let tables: Vec<String> =
            names("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .into_iter()
                .filter(|n| !n.starts_with("search_fts_"))
                .collect();
        assert_eq!(
            tables,
            [
                "decision_marks",
                "decisions",
                "events_index",
                "evidence",
                "index_state",
                "schema_migrations",
                "search_fts",
                "task_pack_cache",
                "tasks",
            ]
        );

        assert_eq!(
            names(
                "SELECT name FROM sqlite_master
                 WHERE type = 'index' AND name NOT LIKE 'sqlite_%' ORDER BY name"
            ),
            [
                "idx_events_session_time",
                "idx_events_task_time",
                "idx_tasks_parent",
                "idx_tasks_project",
            ]
        );

        let columns =
            |table: &str| names(&format!("SELECT name FROM pragma_table_info('{table}')"));
        assert_eq!(
            columns("tasks"),
            [
                "task_id",
                "title",
                "status",
                "project_hash",
                "opened_at",
                "closed_at",
                "last_event_at",
                "goal",
                "outcome",
                "outcome_tag",
                "parent_id",
                "kind",
                "topic",
            ]
        );
        assert_eq!(
            columns("events_index"),
            [
                "event_id",
                "task_id",
                "type",
                "timestamp",
                "confidence",
                "artifacts",
                "session_id",
                "corrected_by",
                "author",
                "detail",
            ]
        );
        assert_eq!(
            columns("task_pack_cache"),
            [
                "task_id",
                "mode",
                "text",
                "generated_at",
                "source_event_count",
                "truncated",
                "format",
            ]
        );
        assert_eq!(
            columns("decisions"),
            [
                "decision_id",
                "task_id",
                "text",
                "status",
                "superseded_by",
                "alternatives",
            ]
        );
    }

    #[test]
    fn open_event_meta_kind_sets_the_task_kind() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        let mut line = make_open_event("tj-line", "Factory");
        line.meta = serde_json::json!({"title": "Factory", "kind": "line"});
        let task = make_open_event("tj-task", "Template");
        let mut other = make_open_event("tj-other", "Other");
        other.meta = serde_json::json!({"title": "Other", "kind": "epic"});
        for e in [&line, &task, &other] {
            upsert_task_from_event(&conn, e, "ph").unwrap();
        }

        let kind = |id: &str| -> String {
            conn.query_row("SELECT kind FROM tasks WHERE task_id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(kind("tj-line"), "line");
        assert_eq!(kind("tj-task"), "task");
        assert_eq!(kind("tj-other"), "task");
    }

    #[test]
    fn open_is_idempotent() {
        let d = TempDir::new().unwrap();
        let p = d.path().join("state.sqlite");
        let _ = open(&p).unwrap();
        let _ = open(&p).unwrap();
    }

    #[test]
    fn index_event_projects_evidence() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let mut open_e = crate::event::Event::new(
            "tj-e",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        open_e.meta = serde_json::json!({"title": "T"});
        upsert_task_from_event(&conn, &open_e, "feedface").unwrap();
        index_event(&conn, &open_e).unwrap();

        let mut ev = crate::event::Event::new(
            "tj-e",
            crate::event::EventType::Evidence,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Hook startup measured at 12ms".into(),
        );
        ev.evidence_strength = Some(crate::event::EvidenceStrength::Strong);
        upsert_task_from_event(&conn, &ev, "feedface").unwrap();
        index_event(&conn, &ev).unwrap();

        let (text, strength): (String, String) = conn
            .query_row(
                "SELECT text, strength FROM evidence WHERE task_id=?1",
                rusqlite::params!["tj-e"],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(text.contains("12ms"));
        assert_eq!(strength, "strong");
    }

    #[test]
    fn supersede_event_marks_decision_superseded() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let mut open_e = crate::event::Event::new(
            "tj-s",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        open_e.meta = serde_json::json!({"title": "T"});
        upsert_task_from_event(&conn, &open_e, "feedface").unwrap();
        index_event(&conn, &open_e).unwrap();

        let dec = crate::event::Event::new(
            "tj-s",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Use TS".into(),
        );
        upsert_task_from_event(&conn, &dec, "feedface").unwrap();
        index_event(&conn, &dec).unwrap();

        let mut sup = crate::event::Event::new(
            "tj-s",
            crate::event::EventType::Supersede,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Replaced by Rust decision".into(),
        );
        sup.supersedes = Some(dec.event_id.clone());
        upsert_task_from_event(&conn, &sup, "feedface").unwrap();
        index_event(&conn, &sup).unwrap();

        let (status, by): (String, Option<String>) = conn
            .query_row(
                "SELECT status, superseded_by FROM decisions WHERE decision_id=?1",
                rusqlite::params![dec.event_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "superseded");
        assert_eq!(by.as_deref(), Some(sup.event_id.as_str()));
    }

    #[test]
    fn a_decision_or_rejection_with_supersedes_retires_the_old_decision() {
        use crate::event::{Author, Event, EventType, Source};

        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let put = |e: &Event| {
            upsert_task_from_event(&conn, e, "feedface").unwrap();
            index_event(&conn, e).unwrap();
        };
        let status = |id: &str| -> (String, Option<String>) {
            conn.query_row(
                "SELECT status, superseded_by FROM decisions WHERE decision_id=?1",
                rusqlite::params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        let mut open_e = Event::new(
            "tj-s",
            EventType::Open,
            Author::User,
            Source::Cli,
            "x".into(),
        );
        open_e.meta = serde_json::json!({"title": "T"});
        put(&open_e);

        let first = Event::new(
            "tj-s",
            EventType::Decision,
            Author::Agent,
            Source::Chat,
            "Use TS".into(),
        );
        put(&first);
        let mut second = Event::new(
            "tj-s",
            EventType::Decision,
            Author::Agent,
            Source::Chat,
            "Use Rust".into(),
        );
        second.supersedes = Some(first.event_id.clone());
        put(&second);

        assert_eq!(
            status(&first.event_id),
            ("superseded".into(), Some(second.event_id.clone()))
        );
        assert_eq!(status(&second.event_id).0, "active");

        let mut drop = Event::new(
            "tj-s",
            EventType::Rejection,
            Author::Agent,
            Source::Chat,
            "No Rust".into(),
        );
        drop.supersedes = Some(second.event_id.clone());
        put(&drop);

        assert_eq!(
            status(&second.event_id),
            ("superseded".into(), Some(drop.event_id.clone()))
        );
    }

    #[test]
    fn index_event_projects_decision_to_decisions_table() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        let mut open_e = crate::event::Event::new(
            "tj-d",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        open_e.meta = serde_json::json!({"title": "T"});
        upsert_task_from_event(&conn, &open_e, "feedface").unwrap();
        index_event(&conn, &open_e).unwrap();

        let dec = crate::event::Event::new(
            "tj-d",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Adopt Rust".into(),
        );
        upsert_task_from_event(&conn, &dec, "feedface").unwrap();
        index_event(&conn, &dec).unwrap();

        let (id, text, status): (String, String, String) = conn
            .query_row(
                "SELECT decision_id, text, status FROM decisions WHERE task_id=?1",
                rusqlite::params!["tj-d"],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(id, dec.event_id);
        assert_eq!(text, "Adopt Rust");
        assert_eq!(status, "active");
    }

    #[test]
    fn index_event_projects_decision_alternatives_into_column() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        let mut dec = crate::event::Event::new(
            "tj-alt",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Use SQLite".into(),
        );
        dec.meta = serde_json::json!({
            "alternatives": [
                {"option": "SQLite", "chosen": true, "rationale": "embedded, zero-ops"},
                {"option": "Postgres", "chosen": false, "rationale": "too heavy for local tool"}
            ]
        });
        upsert_task_from_event(&conn, &dec, "feedface").unwrap();
        index_event(&conn, &dec).unwrap();

        let alts: Option<String> = conn
            .query_row(
                "SELECT alternatives FROM decisions WHERE decision_id=?1",
                rusqlite::params![dec.event_id],
                |r| r.get(0),
            )
            .unwrap();
        let alts = alts.expect("alternatives column should be populated");
        let parsed: serde_json::Value = serde_json::from_str(&alts).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 2);
        assert_eq!(parsed[0]["option"], "SQLite");
        assert_eq!(parsed[0]["chosen"], true);
    }

    #[test]
    fn index_event_decision_without_alternatives_leaves_column_null() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        let dec = crate::event::Event::new(
            "tj-noalt",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Plain decision".into(),
        );
        upsert_task_from_event(&conn, &dec, "feedface").unwrap();
        index_event(&conn, &dec).unwrap();

        let alts: Option<String> = conn
            .query_row(
                "SELECT alternatives FROM decisions WHERE decision_id=?1",
                rusqlite::params![dec.event_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(alts.is_none());
    }

    #[test]
    fn index_event_is_idempotent_no_search_fts_duplicates() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let mut open_e = crate::event::Event::new(
            "tj-id",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        open_e.meta = serde_json::json!({"title": "Idempotent"});
        upsert_task_from_event(&conn, &open_e, "feedface").unwrap();

        // Index three times — simulates rebuild_state replays.
        index_event(&conn, &open_e).unwrap();
        index_event(&conn, &open_e).unwrap();
        index_event(&conn, &open_e).unwrap();

        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM search_fts WHERE event_id=?1",
                rusqlite::params![open_e.event_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "search_fts must hold exactly one row per event_id");
    }

    #[test]
    fn list_all_projects_returns_hashes_from_state_dir() {
        use std::fs::File;
        let d = TempDir::new().unwrap();
        let state_dir = d.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        File::create(state_dir.join("aaaa1111aaaa1111.sqlite")).unwrap();
        File::create(state_dir.join("bbbb2222bbbb2222.sqlite")).unwrap();
        File::create(state_dir.join("not-a-project.txt")).unwrap();

        let mut hashes = list_all_projects(&state_dir).unwrap();
        hashes.sort();
        assert_eq!(hashes, vec!["aaaa1111aaaa1111", "bbbb2222bbbb2222"]);
    }

    fn write_event_line(f: &mut std::fs::File, e: &crate::event::Event) {
        use std::io::Write;
        writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
    }

    fn make_open_event(task_id: &str, title: &str) -> crate::event::Event {
        let mut e = crate::event::Event::new(
            task_id,
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        e.meta = serde_json::json!({"title": title});
        e
    }

    #[cfg(windows)]
    #[test]
    fn a_log_read_waits_out_a_writers_lock() {
        // Fails twice the way Windows fails a read of a locked range.
        struct LockedTwice {
            left: u32,
            data: &'static [u8],
        }
        impl std::io::Read for LockedTwice {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.left > 0 {
                    self.left -= 1;
                    return Err(std::io::Error::from_raw_os_error(33));
                }
                std::io::Read::read(&mut self.data, buf)
            }
        }

        let mut reader = WaitForWriter(LockedTwice {
            left: 2,
            data: b"line\n",
        });
        let mut out = String::new();
        std::io::Read::read_to_string(&mut reader, &mut out).unwrap();

        assert_eq!(out, "line\n");
    }

    #[test]
    fn ingest_new_events_picks_up_only_new_lines() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let db = d.path().join("s.sqlite");
        let project = "deadbeefdeadbeef";

        let e1 = make_open_event("tj-i1", "first");
        let e2 = make_open_event("tj-i2", "second");
        let e3 = make_open_event("tj-i3", "third");

        let mut f = std::fs::File::create(&jsonl).unwrap();
        write_event_line(&mut f, &e1);
        write_event_line(&mut f, &e2);
        write_event_line(&mut f, &e3);
        drop(f);

        // First pass — no marker yet, falls back to a full rebuild.
        let conn = open(&db).unwrap();
        let n_first = ingest_new_events(&conn, &jsonl, project).unwrap();
        assert_eq!(n_first, 3);

        // Append two more events.
        let e4 = make_open_event("tj-i4", "fourth");
        let e5 = make_open_event("tj-i5", "fifth");
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&jsonl)
            .unwrap();
        write_event_line(&mut f, &e4);
        write_event_line(&mut f, &e5);
        drop(f);

        // Second pass — marker = e3, only e4 + e5 must be processed.
        let n_second = ingest_new_events(&conn, &jsonl, project).unwrap();
        assert_eq!(n_second, 2, "incremental ingest must read only the tail");

        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM events_index", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 5);

        let marker: String = conn
            .query_row(
                "SELECT last_indexed_event_id FROM index_state WHERE project_hash=?1",
                rusqlite::params![project],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(marker, e5.event_id);
    }

    #[test]
    fn ingest_new_events_falls_back_to_full_rebuild_when_marker_vanishes() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let db = d.path().join("s.sqlite");
        let project = "feedfacefeedface";

        let e1 = make_open_event("tj-r1", "first");
        let mut f = std::fs::File::create(&jsonl).unwrap();
        write_event_line(&mut f, &e1);
        drop(f);

        let conn = open(&db).unwrap();
        ingest_new_events(&conn, &jsonl, project).unwrap();

        // Replace the file entirely so the marker (e1.event_id) no longer
        // appears anywhere — simulates corruption / hand-edit.
        let e2 = make_open_event("tj-r2", "after-corruption");
        let e3 = make_open_event("tj-r3", "after-corruption-2");
        let mut f = std::fs::File::create(&jsonl).unwrap();
        write_event_line(&mut f, &e2);
        write_event_line(&mut f, &e3);
        drop(f);

        let n = ingest_new_events(&conn, &jsonl, project).unwrap();
        assert_eq!(n, 2, "missing marker must trigger full rebuild");
    }

    #[test]
    fn rebuild_state_and_ingest_new_events_produce_same_state() {
        let d = TempDir::new().unwrap();
        let jsonl_a = d.path().join("a.jsonl");
        let jsonl_b = d.path().join("b.jsonl");
        let db_a = d.path().join("a.sqlite");
        let db_b = d.path().join("b.sqlite");

        let events: Vec<_> = (0..5)
            .map(|i| make_open_event(&format!("tj-eq{i}"), &format!("title {i}")))
            .collect();
        for path in [&jsonl_a, &jsonl_b] {
            let mut f = std::fs::File::create(path).unwrap();
            for e in &events {
                write_event_line(&mut f, e);
            }
        }

        let conn_a = open(&db_a).unwrap();
        let n_a = rebuild_state(&conn_a, &jsonl_a, "abcd1234abcd1234").unwrap();

        let conn_b = open(&db_b).unwrap();
        let n_b = ingest_new_events(&conn_b, &jsonl_b, "abcd1234abcd1234").unwrap();

        assert_eq!(n_a, n_b);
        assert_eq!(n_a, 5);

        for table in ["tasks", "events_index"] {
            let q = format!("SELECT COUNT(*) FROM {table}");
            let cnt_a: i64 = conn_a.query_row(&q, [], |r| r.get(0)).unwrap();
            let cnt_b: i64 = conn_b.query_row(&q, [], |r| r.get(0)).unwrap();
            assert_eq!(cnt_a, cnt_b, "row count mismatch in {table}");
        }
    }

    /// A log of `n` events: an open every 30 events, findings in between.
    fn write_synthetic_log(path: &Path, n: usize) -> Vec<crate::event::Event> {
        let mut events = Vec::with_capacity(n);
        let mut task = String::new();
        for i in 0..n {
            if i % 30 == 0 {
                task = format!("tj-syn{i}");
                events.push(make_open_event(&task, &task));
            } else {
                let mut e = make_text_event(&format!(
                    "step {i}: replay chunk marker in crates/tj-core/src/db.rs, commit {i:07x}ab"
                ));
                e.task_id = task.clone();
                events.push(e);
            }
        }

        let mut f = std::fs::File::create(path).unwrap();
        for e in &events {
            write_event_line(&mut f, e);
        }

        events
    }

    fn count_rows(conn: &Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    /// Seconds a replay of an already indexed `n`-event log takes once
    /// `index_state` is cleared.
    fn upgrade_replay_seconds(n: usize) -> f64 {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let ph = "feedfacefeedface";
        write_synthetic_log(&jsonl, n);
        let conn = open(d.path().join("s.sqlite")).unwrap();
        ingest_new_events(&conn, &jsonl, ph).unwrap();
        conn.execute_batch("DELETE FROM index_state").unwrap();

        let started = std::time::Instant::now();
        assert_eq!(ingest_new_events(&conn, &jsonl, ph).unwrap(), n);
        let secs = started.elapsed().as_secs_f64();

        assert_eq!(count_rows(&conn, "search_fts"), n as i64);
        secs
    }

    #[test]
    fn a_full_replay_grows_linearly_with_the_log() {
        // Best of two runs each, to keep scheduler noise out of the ratio.
        let small = upgrade_replay_seconds(1500).min(upgrade_replay_seconds(1500));
        let large = upgrade_replay_seconds(3000).min(upgrade_replay_seconds(3000));

        // Linear work doubles; the old per-event FTS scan quadrupled it.
        assert!(
            large < small * 3.0,
            "replay of 2x events took {:.2}x as long ({small:.3}s -> {large:.3}s)",
            large / small
        );
    }

    #[test]
    fn a_replay_killed_partway_resumes_after_its_last_committed_chunk() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let ph = "feedfacefeedface";
        let events = write_synthetic_log(&jsonl, 1200);
        let conn = open(d.path().join("s.sqlite")).unwrap();

        // The process dies while indexing an event of the second chunk.
        conn.execute_batch(&format!(
            "CREATE TRIGGER kill BEFORE INSERT ON events_index WHEN NEW.event_id = '{}'
             BEGIN SELECT RAISE(ABORT, 'killed'); END;",
            events[700].event_id
        ))
        .unwrap();
        assert!(ingest_new_events(&conn, &jsonl, ph).is_err());
        conn.execute_batch("DROP TRIGGER kill").unwrap();

        let committed = count_rows(&conn, "events_index");
        assert!(
            committed > 0 && committed <= 700,
            "the chunks before the kill stay committed, got {committed}"
        );

        let resumed = ingest_new_events(&conn, &jsonl, ph).unwrap();
        assert_eq!(
            resumed as i64,
            1200 - committed,
            "the resumed replay must not redo committed chunks"
        );
        assert_eq!(count_rows(&conn, "events_index"), 1200);
        assert_eq!(count_rows(&conn, "search_fts"), 1200);
    }

    #[test]
    fn concurrent_replays_share_the_work_without_locking_errors_or_duplicates() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let db = d.path().join("s.sqlite");
        write_synthetic_log(&jsonl, 2000);
        drop(open(&db).unwrap());

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (jsonl, db, barrier) = (jsonl.clone(), db.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let conn = open(&db).unwrap();
                    barrier.wait();
                    ingest_new_events(&conn, &jsonl, "feedfacefeedface").map(|_| ())
                })
            })
            .collect();
        for h in handles {
            let res = h.join().unwrap();
            assert!(res.is_ok(), "{:#}", res.unwrap_err());
        }

        let conn = open(&db).unwrap();
        assert_eq!(count_rows(&conn, "events_index"), 2000);
        assert_eq!(count_rows(&conn, "search_fts"), 2000);
    }

    #[test]
    fn rebuild_state_skips_malformed_jsonl_lines() {
        use std::io::Write;
        let d = TempDir::new().unwrap();
        let events_path = d.path().join("events.jsonl");
        let db_path = d.path().join("s.sqlite");

        let mut f = std::fs::File::create(&events_path).unwrap();

        let mut e1 = crate::event::Event::new(
            "tj-skip",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        e1.meta = serde_json::json!({"title": "Skip test"});
        writeln!(f, "{}", serde_json::to_string(&e1).unwrap()).unwrap();

        // Garbage that is not even JSON.
        writeln!(f, "this is not a json event line").unwrap();

        // Valid JSON but not a valid Event (missing required fields).
        writeln!(f, "{{\"foo\": 1}}").unwrap();

        let e3 = crate::event::Event::new(
            "tj-skip",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Adopt Rust".into(),
        );
        writeln!(f, "{}", serde_json::to_string(&e3).unwrap()).unwrap();
        drop(f);

        let conn = open(&db_path).unwrap();
        let n = rebuild_state(&conn, &events_path, "deadbeefdeadbeef")
            .expect("rebuild_state must succeed despite malformed lines");
        assert_eq!(
            n, 2,
            "expected 2 valid events indexed (2 malformed skipped)"
        );

        let indexed: i64 = conn
            .query_row("SELECT COUNT(*) FROM events_index", [], |r| r.get(0))
            .unwrap();
        assert_eq!(indexed, 2);
    }

    /// What `tracing` writes while a subscriber built on it is the default.
    #[derive(Clone, Default)]
    struct LogCapture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn old_schema_line_is_skipped() {
        use std::io::Write;
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");

        let open_ev = make_open_event("tj-new", "New");
        let mut finding = make_text_event("kept");
        finding.task_id = "tj-new".into();
        // A 0.31 chronicle line: the `module` type is gone from the 2.0 model.
        let module_line = r#"{"event_id":"01JMODULE0000000000000000AA","schema_version":"1.0","task_id":"mod:stars","type":"module","timestamp":"2026-01-01T00:00:00.000Z","author":"agent","source":"chat","text":"Stars","status":"confirmed","meta":{"module_id":"stars"}}"#;
        let mut f = std::fs::File::create(&jsonl).unwrap();
        write_event_line(&mut f, &open_ev);
        writeln!(f, "{module_line}").unwrap();
        write_event_line(&mut f, &finding);
        drop(f);

        let conn = open(d.path().join("s.sqlite")).unwrap();
        let logs = LogCapture::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let n = tracing::subscriber::with_default(subscriber, || {
            ingest_new_events(&conn, &jsonl, "feedfacefeedface")
        })
        .unwrap();

        assert_eq!(n, 2, "the module line is skipped, the others indexed");
        assert_eq!(count_rows(&conn, "events_index"), 2);
        assert!(!task_exists(&conn, "mod:stars").unwrap());
        let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        assert!(logs.contains("skipping malformed JSONL line"), "{logs}");
        assert!(logs.contains("line_number=2"), "{logs}");
    }

    #[test]
    fn rebuild_state_reads_jsonl_and_populates_db() {
        use std::io::Write;
        let d = TempDir::new().unwrap();
        let events_path = d.path().join("events.jsonl");
        let db_path = d.path().join("s.sqlite");

        let mut f = std::fs::File::create(&events_path).unwrap();
        let mut e1 = crate::event::Event::new(
            "tj-9",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "x".into(),
        );
        e1.meta = serde_json::json!({"title": "Nine"});
        let e2 = crate::event::Event::new(
            "tj-9",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Adopt Rust".into(),
        );
        writeln!(f, "{}", serde_json::to_string(&e1).unwrap()).unwrap();
        writeln!(f, "{}", serde_json::to_string(&e2).unwrap()).unwrap();
        drop(f);

        let conn = open(&db_path).unwrap();
        let n = rebuild_state(&conn, &events_path, "deadbeefdeadbeef").unwrap();
        assert_eq!(n, 2);

        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM events_index", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn rebuild_state_treats_a_missing_jsonl_as_empty() {
        // A brand-new project has no events log on disk yet — rebuild/ingest must
        // report zero events, not error. This is the crash that made task_create
        // fail the first time the journal was touched in a fresh worktree.
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let missing = d.path().join("does-not-exist.jsonl");
        assert_eq!(
            rebuild_state(&conn, &missing, "deadbeefdeadbeef").unwrap(),
            0
        );
        assert_eq!(
            ingest_new_events(&conn, &missing, "deadbeefdeadbeef").unwrap(),
            0
        );
    }

    #[test]
    fn index_event_writes_index_and_fts() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let mut open_e = crate::event::Event::new(
            "tj-1",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "Title".into(),
        );
        open_e.meta = serde_json::json!({"title": "Title"});
        upsert_task_from_event(&conn, &open_e, "deadbeefdeadbeef").unwrap();
        index_event(&conn, &open_e).unwrap();

        let mut decision = crate::event::Event::new(
            "tj-1",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            "Adopt Rust".into(),
        );
        decision.confidence = Some(0.92);
        upsert_task_from_event(&conn, &decision, "deadbeefdeadbeef").unwrap();
        index_event(&conn, &decision).unwrap();

        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events_index WHERE task_id=?1",
                rusqlite::params!["tj-1"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);

        let mut stmt = conn
            .prepare("SELECT event_id FROM search_fts WHERE search_fts MATCH ?1")
            .unwrap();
        let hits: Vec<String> = stmt
            .query_map(rusqlite::params!["Rust"], |r| {
                let s: String = r.get(0)?;
                Ok(s)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0], decision.event_id);
    }

    #[test]
    fn upsert_task_from_open_event_inserts_row() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        let mut e = crate::event::Event::new(
            "tj-7f3a",
            crate::event::EventType::Open,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "Add OAuth".into(),
        );
        e.meta = serde_json::json!({ "title": "Add OAuth login" });

        upsert_task_from_event(&conn, &e, "abcd1234abcd1234").unwrap();

        let (id, title, status): (String, String, String) = conn
            .query_row(
                "SELECT task_id, title, status FROM tasks WHERE task_id = ?1",
                ["tj-7f3a"],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();

        assert_eq!(id, "tj-7f3a");
        assert_eq!(title, "Add OAuth login");
        assert_eq!(status, "open");
    }

    #[test]
    fn migration_adds_parent_id_column_nullable() {
        let d = tempfile::TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        // Seed a task via an open event (no parent).
        let e = make_open_event("tj-a", "Top");
        upsert_task_from_event(&conn, &e, "ph").unwrap();

        let parent: Option<String> = conn
            .query_row(
                "SELECT parent_id FROM tasks WHERE task_id = ?1",
                rusqlite::params!["tj-a"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent, None);
    }

    /// An event of `task_id` stamped with `session` at a fixed `timestamp`.
    fn session_event(task_id: &str, session: &str, timestamp: &str) -> crate::event::Event {
        let mut e = make_text_event("work");
        e.task_id = task_id.into();
        e.timestamp = timestamp.into();
        e.meta = serde_json::json!({"session_id": session});
        e
    }

    fn indexed_session_id(conn: &Connection, event_id: &str) -> Option<String> {
        conn.query_row(
            "SELECT session_id FROM events_index WHERE event_id = ?1",
            rusqlite::params![event_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn index_event_stores_the_session_id_from_meta() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        let stamped = session_event("tj-s", "sess-1", "2026-01-01T00:00:00.000Z");
        let plain = make_text_event("no session");
        index_event(&conn, &stamped).unwrap();
        index_event(&conn, &plain).unwrap();

        assert_eq!(
            indexed_session_id(&conn, &stamped.event_id).as_deref(),
            Some("sess-1")
        );
        assert_eq!(indexed_session_id(&conn, &plain.event_id), None);
    }

    #[test]
    fn active_task_for_session_picks_the_open_task_with_its_latest_event() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        let ph = "feedfacefeedface";

        for id in ["tj-a", "tj-b", "tj-c"] {
            upsert_task_from_event(&conn, &make_open_event(id, id), ph).unwrap();
        }
        upsert_task_from_event(&conn, &make_open_event("tj-other", "o"), "otherproject0000")
            .unwrap();
        let events = [
            session_event("tj-a", "s1", "2026-01-01T00:00:01.000Z"),
            session_event("tj-b", "s1", "2026-01-01T00:00:02.000Z"),
            session_event("tj-a", "s2", "2026-01-01T00:00:03.000Z"),
            session_event("tj-c", "s1", "2026-01-01T00:00:04.000Z"),
            session_event("tj-other", "s1", "2026-01-01T00:00:05.000Z"),
        ];
        for e in &events {
            upsert_task_from_event(&conn, e, ph).unwrap();
            index_event(&conn, e).unwrap();
        }
        let mut close = make_text_event("done");
        close.task_id = "tj-c".into();
        close.event_type = crate::event::EventType::Close;
        upsert_task_from_event(&conn, &close, ph).unwrap();

        // tj-c has s1's latest event but is closed; tj-other is another project.
        assert_eq!(
            active_task_for_session(&conn, ph, "s1").unwrap().as_deref(),
            Some("tj-b")
        );
        assert_eq!(
            active_task_for_session(&conn, ph, "s2").unwrap().as_deref(),
            Some("tj-a")
        );
        assert_eq!(active_task_for_session(&conn, ph, "s3").unwrap(), None);
    }

    #[test]
    fn open_meta_goal_is_restored_by_a_rebuild() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let ph = "feedfacefeedface";

        let mut open_ev = make_open_event("tj-g", "Goal task");
        open_ev.meta = serde_json::json!({
            "title": "Goal task",
            "goal": "Ship PKCE",
        });
        let mut f = std::fs::File::create(&jsonl).unwrap();
        write_event_line(&mut f, &open_ev);
        drop(f);

        let conn = open(d.path().join("fresh.sqlite")).unwrap();
        rebuild_state(&conn, &jsonl, ph).unwrap();

        let meta = task_metadata(&conn, "tj-g").unwrap().unwrap();
        assert_eq!(meta.goal.as_deref(), Some("Ship PKCE"));
    }

    fn amend_event(task_id: &str, meta: serde_json::Value) -> crate::event::Event {
        let mut e = crate::event::Event::new(
            task_id,
            crate::event::EventType::Amend,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "amend".into(),
        );
        e.meta = meta;
        e
    }

    #[test]
    fn amend_events_are_replayed_idempotently_and_stay_out_of_the_index() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let ph = "feedfacefeedface";

        let mut open_ev = make_open_event("tj-am", "Amended");
        open_ev.meta = serde_json::json!({"title": "Amended", "goal": "first goal"});
        let mut f = std::fs::File::create(&jsonl).unwrap();
        write_event_line(&mut f, &open_ev);
        write_event_line(
            &mut f,
            &amend_event("tj-am", serde_json::json!({"goal": "second goal"})),
        );
        // The same amend twice, and one for a task that does not exist: neither may break ingest.
        for _ in 0..2 {
            write_event_line(
                &mut f,
                &amend_event("tj-am", serde_json::json!({"goal": "second goal"})),
            );
        }
        write_event_line(
            &mut f,
            &amend_event("tj-ghost", serde_json::json!({"goal": "orphan goal"})),
        );
        drop(f);

        let conn = open(d.path().join("fresh.sqlite")).unwrap();
        rebuild_state(&conn, &jsonl, ph).unwrap();
        // Replaying over an existing DB (e.g. after a migration) changes nothing.
        rebuild_state(&conn, &jsonl, ph).unwrap();

        let meta = task_metadata(&conn, "tj-am").unwrap().unwrap();
        assert_eq!(meta.goal.as_deref(), Some("second goal"));

        let indexed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events_index WHERE type = 'amend'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexed, 0, "amend is metadata, not a pack/search event");
        let pack = crate::pack::assemble(&conn, "tj-am", crate::pack::PackMode::Full).unwrap();
        assert!(pack.text.contains("**Goal**: second goal"), "{}", pack.text);
        assert!(!pack.text.contains("[amend]"), "{}", pack.text);
    }

    #[test]
    fn open_event_meta_parent_id_is_persisted() {
        let d = tempfile::TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        // Parent first.
        upsert_task_from_event(&conn, &make_open_event("tj-parent", "Parent"), "ph").unwrap();

        // Child carries meta.parent_id.
        let mut child = make_open_event("tj-child", "Child");
        child.meta = serde_json::json!({"title": "Child", "parent_id": "tj-parent"});
        upsert_task_from_event(&conn, &child, "ph").unwrap();

        let parent: Option<String> = conn
            .query_row(
                "SELECT parent_id FROM tasks WHERE task_id = ?1",
                rusqlite::params!["tj-child"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent.as_deref(), Some("tj-parent"));
    }

    #[test]
    fn children_of_and_parent_of_work() {
        let d = tempfile::TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        upsert_task_from_event(&conn, &make_open_event("p", "Parent"), "ph").unwrap();

        let mut c1 = make_open_event("c1", "Child1");
        c1.meta = serde_json::json!({"title": "Child1", "parent_id": "p"});
        upsert_task_from_event(&conn, &c1, "ph").unwrap();
        let mut c2 = make_open_event("c2", "Child2");
        c2.meta = serde_json::json!({"title": "Child2", "parent_id": "p"});
        upsert_task_from_event(&conn, &c2, "ph").unwrap();

        let kids = children_of(&conn, "p").unwrap();
        let ids: Vec<&str> = kids.iter().map(|t| t.task_id.as_str()).collect();
        assert!(ids.contains(&"c1") && ids.contains(&"c2"));
        assert_eq!(kids.len(), 2);

        assert_eq!(parent_of(&conn, "c1").unwrap().as_deref(), Some("p"));
        assert_eq!(parent_of(&conn, "p").unwrap(), None);
    }

    #[test]
    fn cycle_guard_rejects_self_and_ancestor() {
        let d = tempfile::TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        upsert_task_from_event(&conn, &make_open_event("a", "A"), "ph").unwrap();
        let mut b = make_open_event("b", "B");
        b.meta = serde_json::json!({"title": "B", "parent_id": "a"});
        upsert_task_from_event(&conn, &b, "ph").unwrap();

        // a is b's ancestor → making a a child of b is a cycle.
        assert!(would_create_cycle(&conn, "a", "b").unwrap());
        // self-parent is a cycle.
        assert!(would_create_cycle(&conn, "a", "a").unwrap());
        // unrelated parent is fine.
        upsert_task_from_event(&conn, &make_open_event("x", "X"), "ph").unwrap();
        assert!(!would_create_cycle(&conn, "x", "a").unwrap());
    }

    #[test]
    fn invalidate_cascade_clears_parent_pack() {
        let d = tempfile::TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        upsert_task_from_event(&conn, &make_open_event("p", "P"), "ph").unwrap();
        let mut c = make_open_event("c", "C");
        c.meta = serde_json::json!({"title": "C", "parent_id": "p"});
        upsert_task_from_event(&conn, &c, "ph").unwrap();

        // Seed pack cache rows for both.
        for id in ["p", "c"] {
            conn.execute(
                "INSERT INTO task_pack_cache(task_id, mode, text, generated_at, source_event_count)
                 VALUES (?1, 'compact', 'x', '2026-01-01T00:00:00Z', 1)",
                rusqlite::params![id],
            )
            .unwrap();
        }

        invalidate_pack_cascade(&conn, "c").unwrap();

        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_pack_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "both child and parent pack caches cleared");
    }

    #[test]
    fn count_open_children_counts_only_open() {
        let d = tempfile::TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        upsert_task_from_event(&conn, &make_open_event("p", "P"), "ph").unwrap();
        let mut c1 = make_open_event("c1", "C1");
        c1.meta = serde_json::json!({"title": "C1", "parent_id": "p"});
        upsert_task_from_event(&conn, &c1, "ph").unwrap();
        // Close c1.
        let mut close = crate::event::Event::new(
            "c1",
            crate::event::EventType::Close,
            crate::event::Author::User,
            crate::event::Source::Cli,
            "done".into(),
        );
        close.timestamp = "2026-01-02T00:00:00Z".into();
        upsert_task_from_event(&conn, &close, "ph").unwrap();
        let mut c2 = make_open_event("c2", "C2");
        c2.meta = serde_json::json!({"title": "C2", "parent_id": "p"});
        upsert_task_from_event(&conn, &c2, "ph").unwrap();

        assert_eq!(count_open_children(&conn, "p").unwrap(), 1); // only c2
    }

    fn seed_pack_cache(conn: &Connection, ids: &[&str]) {
        for id in ids {
            conn.execute(
                "INSERT INTO task_pack_cache(task_id, mode, text, generated_at, source_event_count)
                 VALUES (?1, 'compact', 'x', '2026-01-01T00:00:00Z', 1)",
                rusqlite::params![id],
            )
            .unwrap();
        }
    }

    fn cached_packs(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM task_pack_cache", [], |r| r.get(0))
            .unwrap()
    }

    fn open_in_line(conn: &Connection, id: &str, line: Option<&str>, kind: &str) {
        let mut e = make_open_event(id, id);
        e.meta = serde_json::json!({"title": id, "kind": kind, "parent_id": line});
        upsert_task_from_event(conn, &e, "ph").unwrap();
    }

    #[test]
    fn a_decision_in_one_task_clears_the_cached_briefs_of_its_line() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        open_in_line(&conn, "line", None, "line");
        open_in_line(&conn, "a", Some("line"), "task");
        open_in_line(&conn, "b", Some("line"), "task");
        open_in_line(&conn, "elsewhere", None, "task");
        seed_pack_cache(&conn, &["a", "b", "line", "elsewhere"]);

        let decision = crate::event::Event::new(
            "a",
            crate::event::EventType::Decision,
            crate::event::Author::Agent,
            crate::event::Source::Cli,
            "Use one font".into(),
        );
        index_event(&conn, &decision).unwrap();

        let left: Vec<String> = conn
            .prepare("SELECT task_id FROM task_pack_cache")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(left, ["elsewhere"]);
    }

    #[test]
    fn amend_moves_a_task_to_another_line_and_clears_both_caches() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        open_in_line(&conn, "line-a", None, "line");
        open_in_line(&conn, "line-b", None, "line");
        open_in_line(&conn, "t", Some("line-a"), "task");
        seed_pack_cache(&conn, &["line-a", "line-b"]);

        let amend = amend_event("t", serde_json::json!({"parent_id": "line-b"}));
        upsert_task_from_event(&conn, &amend, "ph").unwrap();

        assert_eq!(parent_of(&conn, "t").unwrap().as_deref(), Some("line-b"));
        assert_eq!(cached_packs(&conn), 0, "old and new line packs are rebuilt");
    }

    #[test]
    fn amend_with_null_parent_leaves_the_line() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();
        open_in_line(&conn, "line-a", None, "line");
        open_in_line(&conn, "t", Some("line-a"), "task");
        seed_pack_cache(&conn, &["line-a"]);

        // No `parent_id` key: the line stays.
        let goal_only = amend_event("t", serde_json::json!({"goal": "g"}));
        upsert_task_from_event(&conn, &goal_only, "ph").unwrap();
        assert_eq!(parent_of(&conn, "t").unwrap().as_deref(), Some("line-a"));

        let leave = amend_event("t", serde_json::json!({"parent_id": null}));
        upsert_task_from_event(&conn, &leave, "ph").unwrap();
        assert_eq!(parent_of(&conn, "t").unwrap(), None);
        assert_eq!(cached_packs(&conn), 0, "the line it left is rebuilt");
    }

    #[test]
    fn amend_parent_is_rebuilt_from_the_log() {
        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let mut f = std::fs::File::create(&jsonl).unwrap();
        for (id, meta) in [
            ("line-a", serde_json::json!({"title": "A", "kind": "line"})),
            ("line-b", serde_json::json!({"title": "B", "kind": "line"})),
            (
                "t",
                serde_json::json!({"title": "T", "parent_id": "line-a"}),
            ),
        ] {
            let mut e = make_open_event(id, id);
            e.meta = meta;
            write_event_line(&mut f, &e);
        }
        write_event_line(
            &mut f,
            &amend_event("t", serde_json::json!({"parent_id": "line-b"})),
        );
        drop(f);

        let conn = open(d.path().join("fresh.sqlite")).unwrap();
        rebuild_state(&conn, &jsonl, "ph").unwrap();

        assert_eq!(parent_of(&conn, "t").unwrap().as_deref(), Some("line-b"));
    }

    #[test]
    fn same_millisecond_tie_picks_the_later_write() {
        let d = TempDir::new().unwrap();
        let conn = open(d.path().join("s.sqlite")).unwrap();

        // Two open tasks, one session, one identical timestamp string.
        for id in ["tj-first", "tj-second"] {
            let mut e = make_open_event(id, id);
            e.timestamp = "2026-01-01T00:00:00.000Z".into();
            crate::session_id::stamp_session_id(&mut e.meta, Some("s1"));
            upsert_task_from_event(&conn, &e, "ph").unwrap();
            index_event(&conn, &e).unwrap();
        }

        let active = active_task_for_session(&conn, "ph", "s1").unwrap();
        assert_eq!(active.as_deref(), Some("tj-second"));
    }
}
