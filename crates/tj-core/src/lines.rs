//! Lines: a line is a task opened with `meta.kind = "line"`. Ordinary tasks
//! join it through `tasks.parent_id`. Only a line can be a parent, and a line
//! has no parent itself, so the tree is never deeper than two levels.

use rusqlite::{Connection, OptionalExtension};

use crate::db::{task_kind, TaskKind};

/// Check that `line_id` can take a task: it exists, it is a line, and it is
/// still open. Called where a task joins a line (`create --line`, `move`,
/// `task_create`), never during a replay. `project` is the folder whose
/// journal `conn` holds: a line of another project is the usual miss.
pub fn check_line(
    conn: &Connection,
    line_id: &str,
    project: &std::path::Path,
) -> anyhow::Result<()> {
    match task_kind(conn, line_id)? {
        None => anyhow::bail!(
            "line {line_id} is not in the journal of {}: a line belongs to the project \
             it was opened in, so work from that project's folder",
            project.display()
        ),
        Some(TaskKind::Task) => anyhow::bail!("{line_id} is a task, not a line"),
        Some(TaskKind::Line) => {}
    }

    if crate::db::task_status(conn, line_id)?.as_deref() == Some("closed") {
        anyhow::bail!("line {line_id} is closed");
    }
    Ok(())
}

/// The `amend` event that moves `task_id` into `line`, or out of its line
/// when `line` is `None`, once the move is checked: the task exists and is no
/// line, and the line can take it (`check_line`). `task-journal move` and the
/// MCP `task_move` both write it.
pub fn move_event(
    conn: &Connection,
    task_id: &str,
    line: Option<&str>,
    project: &std::path::Path,
    author: crate::event::Author,
    source: crate::event::Source,
) -> anyhow::Result<crate::event::Event> {
    match task_kind(conn, task_id)? {
        None => anyhow::bail!("task not found: {task_id}"),
        Some(TaskKind::Line) => {
            anyhow::bail!("{task_id} is a line and cannot be moved: a line has no parent")
        }
        Some(TaskKind::Task) => {}
    }
    if let Some(line_id) = line {
        check_line(conn, line_id, project)?;
    }

    // `parent_id` is the line id, or an explicit null to leave the line.
    let mut event = crate::event::Event::new(
        task_id,
        crate::event::EventType::Amend,
        author,
        source,
        "move".to_string(),
    );
    event.meta = serde_json::json!({ "parent_id": line });

    Ok(event)
}

/// The line a task belongs to as `(id, title)`; `None` for a task outside any
/// line, an unknown task, or a line.
pub fn line_of(conn: &Connection, task_id: &str) -> anyhow::Result<Option<(String, String)>> {
    let line = conn
        .query_row(
            "SELECT l.task_id, l.title FROM tasks t
             JOIN tasks l ON l.task_id = t.parent_id
             WHERE t.task_id = ?1 AND l.kind = 'line'",
            rusqlite::params![task_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Author, Event, EventType, Source};

    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(dir.path().join("s.sqlite")).unwrap();
        (dir, conn)
    }

    fn event(task: &str, kind: EventType, meta: serde_json::Value) -> Event {
        let mut e = Event::new(task, kind, Author::User, Source::Cli, "x".into());
        e.meta = meta;
        e
    }

    fn open(conn: &Connection, task: &str, meta: serde_json::Value) {
        let e = event(task, EventType::Open, meta);
        crate::db::upsert_task_from_event(conn, &e, "p").unwrap();
        crate::db::index_event(conn, &e).unwrap();
    }

    #[test]
    fn task_joins_a_line_at_open() {
        let (_dir, conn) = conn();
        open(
            &conn,
            "tj-line",
            serde_json::json!({"title": "Auth", "kind": "line"}),
        );
        open(
            &conn,
            "tj-task",
            serde_json::json!({"title": "Fix refresh", "parent_id": "tj-line"}),
        );

        assert_eq!(task_kind(&conn, "tj-line").unwrap(), Some(TaskKind::Line));
        assert_eq!(task_kind(&conn, "tj-task").unwrap(), Some(TaskKind::Task));
        assert_eq!(task_kind(&conn, "tj-nope").unwrap(), None);
        assert_eq!(
            line_of(&conn, "tj-task").unwrap(),
            Some(("tj-line".to_string(), "Auth".to_string()))
        );
        assert_eq!(line_of(&conn, "tj-line").unwrap(), None);
        assert_eq!(line_of(&conn, "tj-nope").unwrap(), None);
    }

    #[test]
    fn line_and_parent_survive_a_replay_from_the_log() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let jsonl = dir.path().join("events.jsonl");
        let mut f = std::fs::File::create(&jsonl).unwrap();
        for e in [
            event(
                "tj-line",
                EventType::Open,
                serde_json::json!({"title": "Auth", "kind": "line"}),
            ),
            event(
                "tj-task",
                EventType::Open,
                serde_json::json!({"title": "Fix", "parent_id": "tj-line"}),
            ),
        ] {
            writeln!(f, "{}", serde_json::to_string(&e).unwrap()).unwrap();
        }
        drop(f);

        let conn = crate::db::open(dir.path().join("s.sqlite")).unwrap();
        crate::db::rebuild_state(&conn, &jsonl, "p").unwrap();

        assert_eq!(task_kind(&conn, "tj-line").unwrap(), Some(TaskKind::Line));
        assert_eq!(line_of(&conn, "tj-task").unwrap().unwrap().0, "tj-line");
    }

    #[test]
    fn check_line_accepts_only_an_open_line() {
        let (_dir, conn) = conn();
        open(
            &conn,
            "tj-line",
            serde_json::json!({"title": "Auth", "kind": "line"}),
        );
        open(
            &conn,
            "tj-old",
            serde_json::json!({"title": "Old", "kind": "line"}),
        );
        open(&conn, "tj-task", serde_json::json!({"title": "Plain"}));
        let close = event("tj-old", EventType::Close, serde_json::json!({}));
        crate::db::upsert_task_from_event(&conn, &close, "p").unwrap();

        let project = std::path::Path::new("/work/app");
        check_line(&conn, "tj-line", project).unwrap();
        // A line of another project is the usual cause: name the journal searched.
        let missing = check_line(&conn, "tj-nope", project)
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("line tj-nope is not in the journal of /work/app")
                && missing.contains("that project's folder"),
            "{missing}"
        );
        assert!(check_line(&conn, "tj-task", project)
            .unwrap_err()
            .to_string()
            .contains("not a line"));
        assert!(check_line(&conn, "tj-old", project)
            .unwrap_err()
            .to_string()
            .contains("closed"));
    }

    #[test]
    fn move_event_checks_the_task_and_the_line_then_builds_the_amend() {
        let (_dir, conn) = conn();
        open(
            &conn,
            "tj-line",
            serde_json::json!({"title": "Auth", "kind": "line"}),
        );
        open(&conn, "tj-task", serde_json::json!({"title": "Plain"}));
        let project = std::path::Path::new("/work/app");
        let moved = |task: &str, line: Option<&str>| {
            move_event(&conn, task, line, project, Author::Agent, Source::Chat)
        };

        let into = moved("tj-task", Some("tj-line")).unwrap();
        assert_eq!(into.task_id, "tj-task");
        assert_eq!(into.event_type, EventType::Amend);
        assert_eq!(into.meta, serde_json::json!({"parent_id": "tj-line"}));
        let out = moved("tj-task", None).unwrap();
        assert_eq!(out.meta, serde_json::json!({"parent_id": null}));

        let err = |task: &str, line: Option<&str>| moved(task, line).unwrap_err().to_string();
        assert!(err("tj-nope", None).contains("task not found: tj-nope"));
        assert!(err("tj-line", None).contains("is a line and cannot be moved"));
        assert!(err("tj-task", Some("tj-nope")).contains("not in the journal of /work/app"));
    }
}
