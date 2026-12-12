//! Pack assembler: turns the events and derived state of one task into the
//! brief an agent reads when it attaches to the task.
//!
//! The brief has six sections, in this order: the task, where we are (its
//! latest checkpoint), the decisions of its line, its history, the tasks of
//! the line (for a line) and a pointer to more.

use crate::db::TaskKind;
use crate::event::Refs;
use crate::passport::{self, DecidedBy};
use anyhow::Context;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PackMode {
    Brief,
    Full,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskPack {
    pub task_id: String,
    pub mode: PackMode,
    pub schema_version: String,
    pub text: String,
    pub metadata: PackMetadata,
}

#[derive(Debug, Clone, Serialize)]
pub struct PackMetadata {
    pub generated_at: String,
    pub source_event_count: usize,
    pub cache_hit: bool,
    pub truncated: bool,
}

/// Size limit of a brief, in characters.
pub const BRIEF_BUDGET: usize = 12_000;
/// Size limit of a full pack, in bytes.
pub const FULL_BUDGET: usize = 32 * 1024;

/// History entries a brief keeps in full; older ones shrink to one line.
const FULL_ENTRIES: usize = 15;
/// Characters of an entry's text on its one-line form.
const ONE_LINE_CHARS: usize = 120;
const TRUNC_MARKER: &str = "\n_(truncated)_";
const MORE: &str =
    "task_pack(task_id, mode=\"full\") for everything; task_search(query) to find other tasks.";

impl std::str::FromStr for PackMode {
    type Err = String;

    /// `compact` is the old name of `brief`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "brief" | "compact" => Ok(Self::Brief),
            "full" => Ok(Self::Full),
            other => Err(format!("unknown mode `{other}` (expected: brief | full)")),
        }
    }
}

impl PackMode {
    fn name(self) -> &'static str {
        match self {
            PackMode::Brief => "brief",
            PackMode::Full => "full",
        }
    }

    /// The unit the budget counts in: characters for a brief, bytes for full.
    fn size(self, text: &str) -> usize {
        match self {
            PackMode::Brief => text.chars().count(),
            PackMode::Full => text.len(),
        }
    }

    fn budget(self) -> usize {
        match self {
            PackMode::Brief => BRIEF_BUDGET,
            PackMode::Full => FULL_BUDGET,
        }
    }

    /// Cut `text` so that, with `TRUNC_MARKER` appended, it is at most `limit`
    /// in this mode's unit.
    fn cut(self, text: &mut String, limit: usize) {
        let keep = limit.saturating_sub(self.size(TRUNC_MARKER));
        let byte_limit = match self {
            PackMode::Brief => text.char_indices().nth(keep).map_or(text.len(), |(i, _)| i),
            PackMode::Full => keep,
        };
        truncate_to_budget(text, byte_limit, TRUNC_MARKER);
    }
}

/// What the index does not hold in columns: the event's `meta`, `refs` and
/// `supersedes`, stored as one JSON object in `events_index.detail`.
#[derive(Default, Deserialize)]
struct Detail {
    #[serde(default)]
    meta: serde_json::Value,
    #[serde(default)]
    refs: Refs,
    #[serde(default)]
    supersedes: Option<String>,
}

fn parse_detail(raw: Option<String>) -> Detail {
    raw.and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default()
}

/// One History entry, rendered both ways; the budget picks which one is used.
struct Entry {
    full: String,
    line: String,
}

/// The passport lines of an event, the ones it has.
fn passport_lines(detail: &Detail) -> String {
    let p = passport::read(&detail.meta);
    let mut out = String::new();

    if let Some(why) = &p.why {
        out.push_str(&format!("Why: {why}\n"));
    }
    if let Some(by) = p.decided_by {
        out.push_str(&format!("Decided by: {}\n", decided_by_name(by)));
    }
    for alt in p.alternatives.iter().filter(|a| !a.chosen) {
        out.push_str(&format!("Rejected: {}{}\n", alt.option, rationale(alt)));
    }
    for alt in p
        .alternatives
        .iter()
        .filter(|a| a.chosen && !a.rationale.trim().is_empty())
    {
        out.push_str(&format!("Chose: {}{}\n", alt.option, rationale(alt)));
    }
    if let Some(from) = &p.grew_from {
        out.push_str(&format!("Grew from: {from}\n"));
    }

    let refs = detail
        .refs
        .commits
        .iter()
        .chain(&detail.refs.prs)
        .chain(&detail.refs.files)
        .cloned()
        .collect::<Vec<_>>();
    if !refs.is_empty() {
        out.push_str(&format!("Refs: {}\n", refs.join(", ")));
    }
    if let Some(id) = &detail.supersedes {
        out.push_str(&format!("Replaces: {id}\n"));
    }
    if let Some(src) = &p.source {
        out.push_str(&format!(
            "Source: {} {}–{}\n",
            src.session_id, src.from, src.to
        ));
    }

    out
}

fn rationale(alt: &passport::Alternative) -> String {
    if alt.rationale.trim().is_empty() {
        String::new()
    } else {
        format!(" — {}", alt.rationale)
    }
}

fn decided_by_name(by: DecidedBy) -> &'static str {
    match by {
        DecidedBy::User => "user",
        DecidedBy::Agent => "agent",
        DecidedBy::Together => "together",
    }
}

/// The task's own events by time, without `open`, and without the ones a
/// correction retired.
fn history(conn: &Connection, task_id: &str) -> anyhow::Result<Vec<Entry>> {
    let mut stmt = conn.prepare(
        "SELECT event_id, timestamp, type, detail FROM events_index
         WHERE task_id=?1 AND type NOT IN ('open','amend') AND corrected_by IS NULL
         ORDER BY timestamp ASC, event_id ASC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![task_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut entries = Vec::with_capacity(rows.len());
    for (id, ts, ty, detail) in rows {
        let text = event_text(conn, &id)?;
        let one_line = text
            .replace('\n', " ")
            .chars()
            .take(ONE_LINE_CHARS)
            .collect::<String>();

        entries.push(Entry {
            full: format!(
                "\n### {ts} {ty} {id}\n{text}\n{}",
                passport_lines(&parse_detail(detail))
            ),
            line: format!("- {ts} {ty} {id}: {one_line}\n"),
        });
    }

    Ok(entries)
}

fn event_text(conn: &Connection, event_id: &str) -> anyhow::Result<String> {
    let text: Option<String> = conn
        .query_row(
            "SELECT text FROM search_fts WHERE rowid=?1",
            rusqlite::params![crate::db::fts_rowid(event_id)],
            |r| r.get(0),
        )
        .ok();

    Ok(text.unwrap_or_default())
}

/// Section 2: where the task's own latest checkpoint stopped, and the next step.
fn render_where_we_are(conn: &Connection, task_id: &str) -> anyhow::Result<String> {
    let latest: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT event_id, detail FROM events_index
             WHERE task_id=?1 AND type='checkpoint' AND corrected_by IS NULL
             ORDER BY timestamp DESC, event_id DESC LIMIT 1",
            rusqlite::params![task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((id, detail)) = latest else {
        return Ok(String::new());
    };

    let mut out = format!("\n## Where we are\n{}\n", event_text(conn, &id)?);
    let next = parse_detail(detail)
        .meta
        .get("next")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(next) = next {
        out.push_str(&format!("Next: {next}\n"));
    }

    Ok(out)
}

/// Section 3: the decisions of the task's line that still stand.
fn render_line_decisions(conn: &Connection, task_id: &str) -> anyhow::Result<String> {
    let Some((line_id, _)) = crate::lines::line_of(conn, task_id)? else {
        return Ok(String::new());
    };

    let mut stmt = conn.prepare(
        "SELECT d.decision_id, d.text, ei.detail FROM decisions d
         JOIN events_index ei ON ei.event_id = d.decision_id
         WHERE d.task_id=?1 AND d.status='active' AND ei.corrected_by IS NULL
         ORDER BY d.decision_id ASC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![line_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Ok(String::new());
    }

    let mut out = String::from("\n## Line decisions\n");
    for (id, text, detail) in rows {
        let by = passport::read(&parse_detail(detail).meta)
            .decided_by
            .map(|by| format!(" ({})", decided_by_name(by)))
            .unwrap_or_default();
        out.push_str(&format!("- {id} {text}{by}\n"));
    }

    Ok(out)
}

/// Section 5: the tasks of a line.
fn render_line_tasks(conn: &Connection, task_id: &str) -> anyhow::Result<String> {
    if crate::db::task_kind(conn, task_id)? != Some(TaskKind::Line) {
        return Ok(String::new());
    }
    let kids = crate::db::children_of(conn, task_id)?;
    if kids.is_empty() {
        return Ok(String::new());
    }

    let mut out = String::from("\n## Tasks in this line\n");
    for k in &kids {
        out.push_str(&format!("- [{}] {} — {}\n", k.status, k.task_id, k.title));
    }

    Ok(out)
}

/// Section 1: the task, its goal, its line and, when closed, its outcome.
fn render_header(conn: &Connection, task_id: &str) -> anyhow::Result<String> {
    let (title, status, goal, outcome, outcome_tag): (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = conn
        .query_row(
            "SELECT title, status, goal, outcome, outcome_tag FROM tasks WHERE task_id=?1",
            rusqlite::params![task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .with_context(|| format!("task not found: {task_id}"))?;

    let mut out = format!("# {title}  [status: {status}]\n\n");
    out.push_str(&format!(
        "**Goal**: {}\n",
        goal.as_deref().unwrap_or("(not set)")
    ));
    if let Some((line_id, line_title)) = crate::lines::line_of(conn, task_id)? {
        out.push_str(&format!("**Line**: {line_id} — {line_title}\n"));
    }
    if status == "closed" {
        let tag = outcome_tag
            .as_deref()
            .map(|t| format!(" [{t}]"))
            .unwrap_or_default();
        out.push_str(&format!(
            "**Outcome**{tag}: {}\n",
            outcome.as_deref().unwrap_or("(not recorded)")
        ));
    }

    Ok(out)
}

/// Truncate `text` to at most `budget` bytes, cutting at a UTF-8 char
/// boundary and preferring the last newline within the kept prefix, then
/// append `marker`. Char-boundary-safe: a raw `text[..budget]` byte slice
/// panics when `budget` lands inside a multibyte char (Cyrillic/CJK/emoji).
fn truncate_to_budget(text: &mut String, budget: usize, marker: &str) {
    if text.len() <= budget {
        return;
    }
    let mut end = budget;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let cutoff = text[..end].rfind('\n').unwrap_or(end);
    text.truncate(cutoff);
    text.push_str(marker);
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Full,
    Line,
    Dropped,
}

/// Put the sections together within the mode's budget. Over it, full History
/// entries shrink to one line, oldest first; then the oldest one-liners go;
/// then the newest entry is cut. The newest entry is the last to shrink: it
/// is where the work stands. Returns the text and whether anything shrank.
fn fit(mode: PackMode, head: &str, entries: &[Entry], tail: &str) -> (String, bool) {
    let budget = mode.budget();
    let history_head = if entries.is_empty() {
        ""
    } else {
        "\n## History\n"
    };
    let first_full = match mode {
        PackMode::Brief => entries.len().saturating_sub(FULL_ENTRIES),
        PackMode::Full => 0,
    };
    let mut shapes = (0..entries.len())
        .map(|i| {
            if i < first_full {
                Shape::Line
            } else {
                Shape::Full
            }
        })
        .collect::<Vec<_>>();

    // Sizes add up, so the steps below adjust a running total instead of
    // rendering again.
    let size_of = |i: usize, shape: Shape| match shape {
        Shape::Full => mode.size(&entries[i].full),
        Shape::Line => mode.size(&entries[i].line),
        Shape::Dropped => 0,
    };
    let mut total = mode.size(head) + mode.size(history_head) + mode.size(tail);
    for (i, shape) in shapes.iter().enumerate() {
        total += size_of(i, *shape);
    }
    let mut shrank = total > budget;
    let spare = entries.len().saturating_sub(1);

    for (from, to) in [(Shape::Full, Shape::Line), (Shape::Line, Shape::Dropped)] {
        for (i, shape) in shapes.iter_mut().enumerate().take(spare) {
            if total <= budget {
                break;
            }
            if *shape == from {
                total = total - size_of(i, from) + size_of(i, to);
                *shape = to;
            }
        }
    }

    // Still over: only the newest entry is left to give. It is cut here and
    // swapped in below.
    let mut newest = entries.last().map(|e| e.full.clone());
    if total > budget {
        if let Some(cut) = newest.as_mut() {
            let limit = mode.size(cut).saturating_sub(total - budget);
            mode.cut(cut, limit);
        }
    }

    let mut text = String::from(head);
    text.push_str(history_head);
    for (i, shape) in shapes.iter().enumerate() {
        match shape {
            Shape::Full if i + 1 == entries.len() => {
                text.push_str(newest.as_deref().unwrap_or(""));
            }
            Shape::Full => text.push_str(&entries[i].full),
            Shape::Line => text.push_str(&entries[i].line),
            Shape::Dropped => {}
        }
    }
    text.push_str(tail);

    // The head or the tail alone can be over the budget (a huge goal, a line
    // with thousands of tasks): the cap holds regardless.
    if mode.size(&text) > budget {
        mode.cut(&mut text, budget);
        shrank = true;
    }

    (text, shrank)
}

pub fn assemble(conn: &Connection, task_id: &str, mode: PackMode) -> anyhow::Result<TaskPack> {
    let generated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // Read-through cache. A brief changes with the task's own events, a
    // child's (the line's task list) and, for a task in a line, the line's;
    // `db::invalidate_pack_cascade` clears it in each case.
    let cached: Option<(String, i64, bool)> = conn
        .query_row(
            "SELECT text, source_event_count, truncated FROM task_pack_cache
             WHERE task_id=?1 AND mode=?2",
            rusqlite::params![task_id, mode.name()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let cache_hit = cached.is_some();

    let (text, event_count, truncated) = match cached {
        Some((text, count, truncated)) => (text, count as usize, truncated),
        None => {
            let mut head = render_header(conn, task_id)?;
            head.push_str(&render_where_we_are(conn, task_id)?);
            head.push_str(&render_line_decisions(conn, task_id)?);
            let mut tail = render_line_tasks(conn, task_id)?;
            tail.push_str(&format!("\n## More\n{MORE}\n"));

            let (text, truncated) = fit(mode, &head, &history(conn, task_id)?, &tail);
            let event_count: usize = conn.query_row(
                "SELECT COUNT(*) FROM events_index WHERE task_id=?1",
                rusqlite::params![task_id],
                |r| r.get::<_, i64>(0).map(|n| n as usize),
            )?;
            conn.execute(
                "INSERT OR REPLACE INTO task_pack_cache(task_id, mode, text, generated_at, source_event_count, truncated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    task_id,
                    mode.name(),
                    text,
                    generated_at,
                    event_count as i64,
                    truncated
                ],
            )?;
            (text, event_count, truncated)
        }
    };

    Ok(TaskPack {
        task_id: task_id.to_string(),
        mode,
        schema_version: crate::SCHEMA_VERSION.into(),
        text,
        metadata: PackMetadata {
            generated_at,
            source_event_count: event_count,
            cache_hit,
            truncated,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventType;

    #[test]
    fn pack_mode_round_trips_via_serde() {
        let s = serde_json::to_string(&PackMode::Brief).unwrap();
        assert_eq!(s, "\"Brief\"");
    }

    #[test]
    fn pack_mode_parses_brief_full_and_the_old_compact() {
        assert_eq!("brief".parse::<PackMode>(), Ok(PackMode::Brief));
        assert_eq!("compact".parse::<PackMode>(), Ok(PackMode::Brief));
        assert_eq!("full".parse::<PackMode>(), Ok(PackMode::Full));
        assert!("short".parse::<PackMode>().is_err());
    }

    /// Upsert + index one event, the way the tests do inline.
    fn put(conn: &Connection, e: &crate::event::Event) {
        crate::db::upsert_task_from_event(conn, e, "feedface").unwrap();
        crate::db::index_event(conn, e).unwrap();
    }

    fn ev(task: &str, ty: EventType, text: &str) -> crate::event::Event {
        crate::event::Event::new(
            task,
            ty,
            crate::event::Author::Agent,
            crate::event::Source::Chat,
            text.into(),
        )
    }

    /// An event `minute` minutes into 2026, so entries sort in the order the
    /// test writes them.
    fn ev_at(task: &str, ty: EventType, text: &str, minute: usize) -> crate::event::Event {
        let mut e = ev(task, ty, text);
        e.timestamp = format!("2026-01-01T{:02}:{:02}:00.000Z", minute / 60, minute % 60);
        e
    }

    fn open_task(conn: &Connection, task: &str, title: &str) {
        let mut e = ev(task, EventType::Open, "x");
        e.meta = serde_json::json!({ "title": title });
        put(conn, &e);
    }

    fn open_line(conn: &Connection, line: &str, title: &str) {
        let mut e = ev(line, EventType::Open, "x");
        e.meta = serde_json::json!({ "title": title, "kind": "line" });
        put(conn, &e);
    }

    fn open_in_line(conn: &Connection, task: &str, title: &str, line: &str) {
        let mut e = ev(task, EventType::Open, "x");
        e.meta = serde_json::json!({ "title": title, "parent_id": line });
        put(conn, &e);
    }

    fn db() -> (tempfile::TempDir, Connection) {
        let d = tempfile::TempDir::new().unwrap();
        let conn = crate::db::open(d.path().join("s.sqlite")).unwrap();
        (d, conn)
    }

    /// The body of the `## {heading}` section, up to the next `## ` heading.
    fn section<'a>(text: &'a str, heading: &str) -> &'a str {
        let start = text
            .find(&format!("## {heading}"))
            .unwrap_or_else(|| panic!("no {heading} section in:\n{text}"));
        let end = text[start + 3..]
            .find("\n## ")
            .map_or(text.len(), |i| start + 3 + i);
        &text[start..end]
    }

    fn headings(text: &str) -> Vec<&str> {
        text.lines().filter_map(|l| l.strip_prefix("## ")).collect()
    }

    #[test]
    fn brief_sections_come_in_order() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        let mut dec = ev("tj-line", EventType::Decision, "Tokens live 15 minutes");
        dec.meta = serde_json::json!({"decided_by": "user"});
        put(&conn, &dec);
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        for (i, text) in ["one", "two", "three"].iter().enumerate() {
            put(&conn, &ev_at("tj-t", EventType::Finding, text, i));
        }
        let mut cp = ev_at("tj-t", EventType::Checkpoint, "Refresh is half done", 10);
        cp.meta = serde_json::json!({"next": "wire the retry"});
        put(&conn, &cp);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(
            pack.text.starts_with(
                "# Refresh  [status: open]\n\n**Goal**: (not set)\n**Line**: tj-line — Auth\n"
            ),
            "{}",
            pack.text
        );
        assert_eq!(
            headings(&pack.text),
            ["Where we are", "Line decisions", "History", "More"],
            "{}",
            pack.text
        );
        assert!(section(&pack.text, "Where we are")
            .contains("Refresh is half done\nNext: wire the retry\n"));
        assert!(section(&pack.text, "Line decisions").contains(&format!(
            "- {} Tokens live 15 minutes (user)\n",
            dec.event_id
        )));
        assert!(section(&pack.text, "More").contains(
            "task_pack(task_id, mode=\"full\") for everything; task_search(query) to find other tasks."
        ));
        assert!(!pack.metadata.truncated);
    }

    #[test]
    fn brief_shows_the_latest_checkpoint_only() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        put(
            &conn,
            &ev_at(
                "tj-line",
                EventType::Checkpoint,
                "The line stopped here",
                30,
            ),
        );
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        let mut old = ev_at("tj-t", EventType::Checkpoint, "Stopped at step one", 1);
        old.meta = serde_json::json!({"next": "step two"});
        put(&conn, &old);
        let mut new = ev_at("tj-t", EventType::Checkpoint, "Stopped at step two", 2);
        new.meta = serde_json::json!({"next": "step three"});
        put(&conn, &new);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let here = section(&pack.text, "Where we are");

        assert!(here.contains("Stopped at step two"), "{here}");
        assert!(here.contains("Next: step three"), "{here}");
        assert!(!here.contains("step one"), "{here}");
        assert!(!here.contains("Next: step two"), "{here}");
        assert!(!here.contains("The line stopped here"), "{here}");
    }

    #[test]
    fn brief_has_no_where_we_are_without_a_checkpoint() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev("tj-t", EventType::Finding, "something"));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert_eq!(headings(&pack.text), ["History", "More"], "{}", pack.text);
    }

    #[test]
    fn brief_shows_live_line_decisions_only() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        let replaced = ev_at("tj-line", EventType::Decision, "Use sessions", 1);
        let wrong = ev_at("tj-line", EventType::Decision, "Use cookies", 2);
        let live = ev_at("tj-line", EventType::Decision, "Use JWT", 3);
        for e in [&replaced, &wrong, &live] {
            put(&conn, e);
        }
        let mut sup = ev_at("tj-line", EventType::Supersede, "sessions replaced", 4);
        sup.supersedes = Some(replaced.event_id.clone());
        put(&conn, &sup);
        let mut fix = ev_at("tj-line", EventType::Correction, "cookies was a mistake", 5);
        fix.corrects = Some(wrong.event_id.clone());
        put(&conn, &fix);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&pack.text, "Line decisions");

        assert!(decisions.contains("Use JWT"), "{decisions}");
        assert!(!decisions.contains("Use sessions"), "{decisions}");
        assert!(!decisions.contains("Use cookies"), "{decisions}");
    }

    #[test]
    fn brief_keeps_the_last_15_in_full() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        for i in 0..20 {
            put(
                &conn,
                &ev_at("tj-t", EventType::Finding, &format!("entry {i:02}"), i),
            );
        }

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let history = section(&pack.text, "History");

        assert_eq!(history.matches("\n### ").count(), 15, "{history}");
        assert_eq!(
            history.lines().filter(|l| l.starts_with("- ")).count(),
            5,
            "{history}"
        );
        assert!(history.contains("finding"), "{history}");
        assert!(
            history.contains("2026-01-01T00:00:00.000Z finding"),
            "{history}"
        );
        // The five oldest are the one-liners, in time order, before the blocks.
        let first_block = history.find("\n### ").unwrap();
        assert!(history[..first_block].contains(": entry 00\n"), "{history}");
        assert!(history[..first_block].contains(": entry 04\n"), "{history}");
        assert!(history[first_block..].contains("\nentry 05\n"), "{history}");
        assert!(!pack.metadata.truncated);
    }

    #[test]
    fn history_entries_show_their_passport() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let old = ev_at("tj-t", EventType::Decision, "Use A", 1);
        put(&conn, &old);
        let mut dec = ev_at("tj-t", EventType::Decision, "Use SQLite", 2);
        dec.meta = serde_json::json!({
            "why": "one file, no server",
            "decided_by": "together",
            "alternatives": [
                {"option": "SQLite", "chosen": true, "rationale": "ships with the binary"},
                {"option": "Postgres", "chosen": false, "rationale": "needs a server"},
                {"option": "Sled", "chosen": false, "rationale": ""}
            ],
            "grew_from": "the offline requirement",
            "source": {"session_id": "s-1", "transcript": "/t.jsonl", "from": "u12", "to": "u19"}
        });
        dec.refs.commits = vec!["abc123".into()];
        dec.refs.prs = vec!["#42".into()];
        dec.refs.files = vec!["src/db.rs".into()];
        dec.supersedes = Some(old.event_id.clone());
        put(&conn, &dec);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let history = section(&pack.text, "History");
        let expected = format!(
            "### {} decision {}\nUse SQLite\n\
             Why: one file, no server\n\
             Decided by: together\n\
             Rejected: Postgres — needs a server\n\
             Rejected: Sled\n\
             Chose: SQLite — ships with the binary\n\
             Grew from: the offline requirement\n\
             Refs: abc123, #42, src/db.rs\n\
             Replaces: {}\n\
             Source: s-1 u12–u19\n",
            dec.timestamp, dec.event_id, old.event_id
        );

        assert!(history.contains(&expected), "{history}");
    }

    #[test]
    fn brief_never_exceeds_the_budget_even_with_one_huge_entry() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev("tj-t", EventType::Finding, &"x".repeat(50_000)));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(
            pack.text.chars().count() <= BRIEF_BUDGET,
            "{} chars",
            pack.text.chars().count()
        );
        assert!(pack.text.contains("_(truncated)_"));
        assert!(pack.metadata.truncated);
        assert!(pack.text.contains("## More"), "the tail survives");
    }

    #[test]
    fn brief_budget_counts_characters_not_bytes() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev("tj-t", EventType::Finding, &"я".repeat(10_000)));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(pack.text.len() > BRIEF_BUDGET, "more bytes than the budget");
        assert!(!pack.metadata.truncated);
        assert!(!pack.text.contains("_(truncated)_"));
    }

    #[test]
    fn over_budget_old_entries_shrink_before_the_newest_is_cut() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        for i in 0..14 {
            let text = format!("entry {i:02} {}", "lorem ipsum ".repeat(100));
            put(&conn, &ev_at("tj-t", EventType::Finding, &text, i));
        }
        let newest = format!("newest {}", "dolor sit ".repeat(100));
        put(&conn, &ev_at("tj-t", EventType::Finding, &newest, 20));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let history = section(&pack.text, "History");

        assert!(pack.metadata.truncated);
        assert!(pack.text.chars().count() <= BRIEF_BUDGET);
        assert!(history.contains(&newest), "the newest entry stays whole");
        assert!(!pack.text.contains("_(truncated)_"), "{}", pack.text);
        assert!(
            history
                .lines()
                .any(|l| l.starts_with("- ") && l.contains(": entry 00")),
            "{history}"
        );
        assert!(
            history.matches("\n### ").count() < 15,
            "some full entries became lines"
        );
    }

    #[test]
    fn full_mode_lists_everything_in_full() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        for i in 0..20 {
            put(
                &conn,
                &ev_at("tj-t", EventType::Finding, &format!("entry {i:02}"), i),
            );
        }

        let pack = assemble(&conn, "tj-t", PackMode::Full).unwrap();
        let history = section(&pack.text, "History");

        assert_eq!(history.matches("\n### ").count(), 20, "{history}");
        assert_eq!(history.lines().filter(|l| l.starts_with("- ")).count(), 0);
        assert!(!pack.metadata.truncated);
    }

    #[test]
    fn full_mode_stays_within_its_byte_budget() {
        let (_d, conn) = db();
        open_task(&conn, "tj-big", "Big");
        for i in 0..100 {
            let text = format!("Evidence #{i}: {}", "lorem ipsum ".repeat(50));
            put(&conn, &ev_at("tj-big", EventType::Evidence, &text, i));
        }

        let pack = assemble(&conn, "tj-big", PackMode::Full).unwrap();

        assert!(pack.text.len() <= FULL_BUDGET, "{} bytes", pack.text.len());
        assert!(pack.metadata.truncated);
        assert!(pack.text.contains("Evidence #99"), "the newest survives");
    }

    #[test]
    fn line_brief_lists_its_tasks() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_in_line(&conn, "tj-a", "Refresh", "tj-line");
        open_in_line(&conn, "tj-b", "Logout", "tj-line");
        put(&conn, &ev("tj-b", EventType::Close, "done"));

        let line = assemble(&conn, "tj-line", PackMode::Brief).unwrap();
        let tasks = section(&line.text, "Tasks in this line");

        assert!(tasks.contains("- [open] tj-a — Refresh\n"), "{tasks}");
        assert!(tasks.contains("- [closed] tj-b — Logout\n"), "{tasks}");
        assert!(
            line.text.find("## Tasks in this line").unwrap() < line.text.find("## More").unwrap()
        );

        let task = assemble(&conn, "tj-a", PackMode::Brief).unwrap();
        assert!(!task.text.contains("Tasks in this line"), "{}", task.text);
    }

    #[test]
    fn a_closed_task_shows_its_outcome() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        crate::db::set_task_outcome(&conn, "tj-t", "shipped", Some("done")).unwrap();
        let mut close = ev("tj-t", EventType::Close, "done");
        close.meta = serde_json::json!({"outcome": "shipped"});
        put(&conn, &close);
        crate::db::set_task_outcome(&conn, "tj-t", "shipped", Some("done")).unwrap();

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(
            pack.text.starts_with("# T  [status: closed]\n"),
            "{}",
            pack.text
        );
        assert!(
            pack.text.contains("**Outcome** [done]: shipped\n"),
            "{}",
            pack.text
        );
    }

    #[test]
    fn a_line_decision_refreshes_its_tasks_briefs() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        let first = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(!first.text.contains("Use JWT"));
        assert!(
            assemble(&conn, "tj-t", PackMode::Brief)
                .unwrap()
                .metadata
                .cache_hit
        );

        put(&conn, &ev("tj-line", EventType::Decision, "Use JWT"));

        let second = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(!second.metadata.cache_hit);
        assert!(
            section(&second.text, "Line decisions").contains("Use JWT"),
            "{}",
            second.text
        );
    }

    #[test]
    fn superseding_a_line_decision_from_a_task_refreshes_the_brief() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        let old = ev("tj-line", EventType::Decision, "Use sessions");
        put(&conn, &old);
        assert!(assemble(&conn, "tj-t", PackMode::Brief)
            .unwrap()
            .text
            .contains("Use sessions"));

        let mut sup = ev("tj-t", EventType::Supersede, "sessions replaced");
        sup.supersedes = Some(old.event_id.clone());
        put(&conn, &sup);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(!pack.text.contains("## Line decisions"), "{}", pack.text);
    }

    #[test]
    fn moving_a_task_refreshes_its_own_brief() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_task(&conn, "tj-t", "Refresh");
        assert!(!assemble(&conn, "tj-t", PackMode::Brief)
            .unwrap()
            .text
            .contains("**Line**"));

        crate::db::set_task_parent(&conn, "tj-t", Some("tj-line")).unwrap();

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(
            pack.text.contains("**Line**: tj-line — Auth\n"),
            "{}",
            pack.text
        );
    }

    #[test]
    fn cache_is_invalidated_on_new_event() {
        let (_d, conn) = db();
        open_task(&conn, "tj-inv", "Inv");

        let _ = assemble(&conn, "tj-inv", PackMode::Brief).unwrap();
        let p2 = assemble(&conn, "tj-inv", PackMode::Brief).unwrap();
        assert!(p2.metadata.cache_hit);

        put(&conn, &ev("tj-inv", EventType::Decision, "D"));

        let p3 = assemble(&conn, "tj-inv", PackMode::Brief).unwrap();
        assert!(
            !p3.metadata.cache_hit,
            "new event must invalidate the cache"
        );
        assert!(p3.text.contains("\nD\n"));
    }

    #[test]
    fn a_cache_hit_keeps_the_truncated_flag() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev("tj-t", EventType::Finding, &"x".repeat(50_000)));

        let first = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let second = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(second.metadata.cache_hit);
        assert!(second.metadata.truncated);
        assert_eq!(first.text, second.text);
    }

    #[test]
    fn pack_cache_hits_after_incremental_ingest_with_no_new_events() {
        // Reproduces the MCP hot loop: client calls task_pack(X), the server
        // runs ingest_new_events (which now reads only the JSONL tail), then
        // calls assemble(X). After B2 the second call must hit the cache —
        // before B2, full rebuild_state replayed every event through index_
        // event() which DELETEd the cache row, so we always missed.
        use crate::db;
        use crate::event::*;
        use std::io::Write;
        use tempfile::TempDir;

        let d = TempDir::new().unwrap();
        let jsonl = d.path().join("events.jsonl");
        let project = "cafef00dcafef00d";

        let mut open_e = Event::new(
            "tj-cmcp",
            EventType::Open,
            Author::User,
            Source::Cli,
            "x".into(),
        );
        open_e.meta = serde_json::json!({"title": "Cached"});
        let dec = Event::new(
            "tj-cmcp",
            EventType::Decision,
            Author::Agent,
            Source::Chat,
            "Adopt Rust".into(),
        );

        let mut f = std::fs::File::create(&jsonl).unwrap();
        writeln!(f, "{}", serde_json::to_string(&open_e).unwrap()).unwrap();
        writeln!(f, "{}", serde_json::to_string(&dec).unwrap()).unwrap();
        drop(f);

        let conn = db::open(d.path().join("s.sqlite")).unwrap();

        // First MCP call: ingest, then pack.
        db::ingest_new_events(&conn, &jsonl, project).unwrap();
        let first = assemble(&conn, "tj-cmcp", PackMode::Brief).unwrap();
        assert!(
            !first.metadata.cache_hit,
            "first assemble must populate cache"
        );

        // Second MCP call: ingest again (zero new events in JSONL), then pack.
        let n_new = db::ingest_new_events(&conn, &jsonl, project).unwrap();
        assert_eq!(n_new, 0, "no new events should be ingested");
        let second = assemble(&conn, "tj-cmcp", PackMode::Brief).unwrap();
        assert!(
            second.metadata.cache_hit,
            "repeat assemble after a no-op ingest must hit the cache"
        );
        assert_eq!(first.text, second.text);
    }

    #[test]
    fn truncate_to_budget_handles_multibyte_boundary() {
        // 1 ASCII byte shifts every 'я' (2 bytes) start to an ODD offset, so an
        // EVEN budget lands INSIDE a char — a raw text[..budget] slice would panic.
        let marker = "\n[cut]";
        let mut s = String::from("x");
        s.push_str(&"я".repeat(2000)); // total = 1 + 4000 = 4001 bytes
        let budget = 100usize; // even → mid-char given the odd char starts
        assert!(
            !s.is_char_boundary(budget),
            "precondition: budget must be mid-char"
        );
        truncate_to_budget(&mut s, budget, marker); // must NOT panic
        assert!(s.ends_with(marker));
        assert!(s.len() <= budget + marker.len());
        assert!(
            std::str::from_utf8(s.as_bytes()).is_ok(),
            "result must be valid UTF-8"
        );
    }

    #[test]
    fn truncate_to_budget_noop_under_budget() {
        let mut s = String::from("маленький текст");
        let before = s.clone();
        truncate_to_budget(&mut s, 10_000, "\n[cut]");
        assert_eq!(s, before);
    }

    #[test]
    fn corrected_events_drop_out_of_every_pack_section() {
        let (_d, conn) = db();
        open_task(&conn, "tj-cx", "Corrected");

        let wrong = [
            ev("tj-cx", EventType::Decision, "Wrong decision: use Mongo"),
            ev(
                "tj-cx",
                EventType::Rejection,
                "Wrong rejection: SQLite too slow",
            ),
            ev("tj-cx", EventType::Evidence, "Wrong evidence: bench 5ms"),
            ev("tj-cx", EventType::Finding, "Wrong finding: migration done"),
        ];
        for w in &wrong {
            put(&conn, w);
            let mut c = ev("tj-cx", EventType::Correction, "That was a mistake");
            c.corrects = Some(w.event_id.clone());
            put(&conn, &c);
        }
        put(&conn, &ev("tj-cx", EventType::Decision, "Use SQLite"));

        for mode in [PackMode::Brief, PackMode::Full] {
            let pack = assemble(&conn, "tj-cx", mode).unwrap();
            assert!(!pack.text.contains("Wrong "), "{}", pack.text);
            assert!(pack.text.contains("Use SQLite"), "{}", pack.text);
            assert_eq!(
                pack.text.matches("That was a mistake").count(),
                4,
                "{}",
                pack.text
            );
        }
    }

    #[test]
    fn correcting_another_tasks_event_refreshes_that_tasks_cached_pack() {
        let (_d, conn) = db();
        open_task(&conn, "tj-a", "A");
        open_task(&conn, "tj-b", "B");
        let wrong = ev("tj-a", EventType::Decision, "Wrong decision in A");
        put(&conn, &wrong);
        assert!(assemble(&conn, "tj-a", PackMode::Full)
            .unwrap()
            .text
            .contains("Wrong decision in A"));

        let mut c = ev("tj-b", EventType::Correction, "A's decision was wrong");
        c.corrects = Some(wrong.event_id.clone());
        put(&conn, &c);

        let pack = assemble(&conn, "tj-a", PackMode::Full).unwrap();
        assert!(!pack.text.contains("Wrong decision in A"), "{}", pack.text);
    }
}
