//! Pack assembler: turns the events and derived state of one task into the
//! brief an agent reads when it attaches to the task.
//!
//! The brief has six sections, in this order: the task, where we are (its
//! latest checkpoint), the decisions of its line, its history, the tasks of
//! the line (for a line) and a pointer to more.

use crate::db::TaskKind;
use crate::event::Refs;
use crate::passport::{self, DecidedBy};
use crate::scope;
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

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

/// What a cached brief was rendered by: a brief cached by another version of
/// the program is rendered again.
const PACK_FORMAT: &str = env!("CARGO_PKG_VERSION");

/// Size limit of a brief, in characters.
pub const BRIEF_BUDGET: usize = 12_000;
/// Size limit of a full pack, in bytes.
pub const FULL_BUDGET: usize = 32 * 1024;

// Caps on the parts of a brief, in characters. A full pack has none. They
// keep one oversized part from crowding the others out of the budget.
pub const BRIEF_TITLE_CAP: usize = 200;
pub const BRIEF_GOAL_CAP: usize = 1_000;
pub const BRIEF_OUTCOME_CAP: usize = 1_000;
pub const BRIEF_CHECKPOINT_CAP: usize = 1_000;
pub const BRIEF_NEXT_CAP: usize = 500;
/// The text of one full History entry.
pub const BRIEF_ENTRY_CAP: usize = 2_000;
/// One passport line of a full History entry (Why, Rejected, Refs…).
pub const BRIEF_PASSPORT_LINE_CAP: usize = 500;
/// The whole `## Line decisions` section body: about 35 rules at one line
/// each, as a long-lived line gathers.
pub const BRIEF_LINE_DECISIONS_CAP: usize = 4_000;
/// The whole `## From other tasks` section body.
pub const BRIEF_OTHER_TASKS_CAP: usize = 3_000;
/// The whole `## Tasks in this line` section body.
pub const BRIEF_LINE_TASKS_CAP: usize = 3_000;

/// History entries a brief keeps in full; older ones shrink to one line.
const FULL_ENTRIES: usize = 15;
/// Characters of an entry's text on its one-line form.
const ONE_LINE_CHARS: usize = 120;
/// What stands where text was cut; always on a line of its own.
const TRUNC_MARKER: &str = "\n_(truncated)_\n";
const MORE: &str =
    "\n## More\ntask_pack(task_id, mode=\"full\") for everything; task_search(query) to find other tasks.\n";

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

    /// A part cap: only a brief has them.
    fn cap(self, brief_cap: usize) -> usize {
        match self {
            PackMode::Brief => brief_cap,
            PackMode::Full => usize::MAX,
        }
    }

    /// Cut `text` inside a line, on a char boundary, so that with the marker
    /// appended it is at most `limit` in this mode's unit.
    fn cut(self, text: &mut String, limit: usize) {
        let keep = limit.saturating_sub(self.size(TRUNC_MARKER));
        let mut at = match self {
            PackMode::Brief => text.char_indices().nth(keep).map_or(text.len(), |(i, _)| i),
            PackMode::Full => keep.min(text.len()),
        };
        while !text.is_char_boundary(at) {
            at -= 1;
        }

        text.truncate(at);
        text.truncate(text.trim_end().len());
        text.push_str(TRUNC_MARKER);
    }
}

/// The first `n` chars of `text`.
fn prefix(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or(text, |(i, _)| &text[..i])
}

/// `text`, cut to `cap` chars with the marker on its own line after it. The
/// cut sets `clipped`.
fn clip_text(text: &str, cap: usize, clipped: &mut bool) -> String {
    if text.chars().count() <= cap {
        return text.to_string();
    }

    *clipped = true;
    format!(
        "{}{}",
        prefix(text, cap).trim_end(),
        TRUNC_MARKER.trim_end()
    )
}

/// `text`, cut to `cap` chars and ended with `…`, for a part that must stay
/// on one line. The cut sets `clipped`.
fn clip_inline(text: &str, cap: usize, clipped: &mut bool) -> String {
    if text.chars().count() <= cap {
        return text.to_string();
    }

    *clipped = true;
    format!("{}…", prefix(text, cap.saturating_sub(1)).trim_end())
}

/// The first sentence of `text`, on one line and cut to `ONE_LINE_CHARS`
/// with `…`. A sentence ends at `.`, `!`, `?` or `…` followed by a space.
fn headline(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = flat
        .char_indices()
        .find(|&(i, c)| {
            matches!(c, '.' | '!' | '?' | '…') && flat[i + c.len_utf8()..].starts_with(' ')
        })
        .map_or(flat.len(), |(i, c)| i + c.len_utf8());
    let sentence = &flat[..end];
    if sentence.chars().count() <= ONE_LINE_CHARS {
        return sentence.to_string();
    }

    format!("{}…", prefix(sentence, ONE_LINE_CHARS - 1).trim_end())
}

/// The leading `items` that fit `cap` together, then the line `rest(n)` for
/// the `n` left out. Everything when it already fits; a first item too big
/// for the room is cut instead of being left out.
fn capped_list(
    mode: PackMode,
    items: &[String],
    cap: usize,
    rest: impl Fn(usize) -> String,
    clipped: &mut bool,
) -> String {
    if items.iter().map(|i| mode.size(i)).sum::<usize>() <= cap {
        return items.concat();
    }

    *clipped = true;
    let room = cap.saturating_sub(mode.size(&rest(items.len())));
    let mut out = String::new();
    let mut used = 0;
    let mut kept = 0;
    for item in items {
        let size = mode.size(item);
        if used + size > room {
            break;
        }
        out.push_str(item);
        used += size;
        kept += 1;
    }
    if kept == 0 && room > 2 {
        out.push_str(prefix(&items[0], room - 2).trim_end());
        out.push_str("…\n");
        kept = 1;
    }
    out.push_str(&rest(items.len() - kept));

    out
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

/// One History entry in the forms the budget chooses between.
struct Entry {
    /// `\n### <timestamp> <type> <id>\n`
    head: String,
    text: String,
    /// The passport lines, each ending in a newline.
    passport: String,
    /// The one-line form.
    line: String,
}

impl Entry {
    fn full(&self) -> String {
        self.full_with(&self.text)
    }

    fn full_with(&self, text: &str) -> String {
        format!("{}{text}\n{}", self.head, self.passport)
    }
}

/// The passport lines of an event, the ones it has, each cut to `cap`
/// characters.
fn passport_lines(detail: &Detail, cap: usize, clipped: &mut bool) -> String {
    let p = passport::read(&detail.meta);
    let mut lines = String::new();
    let out = &mut lines;

    if let Some(why) = &p.why {
        out.push_str(&format!("Why: {why}\n"));
    }
    if let Some(by) = p.decided_by {
        out.push_str(&format!("Decided by: {}\n", decided_by_name(by)));
    }
    if let Some(quote) = &p.quote {
        out.push_str(&format!("Quote: \"{quote}\"\n"));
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

    // The close harvest keeps its branch in `meta.artifacts`.
    let branches = detail
        .meta
        .pointer("/artifacts/branch_names")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|b| b.as_str())
        .map(|b| format!("branch {b}"));
    let refs = detail
        .refs
        .commits
        .iter()
        .chain(&detail.refs.prs)
        .chain(&detail.refs.files)
        .cloned()
        .chain(branches)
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

    lines
        .lines()
        .map(|line| format!("{}\n", clip_inline(line, cap, clipped)))
        .collect()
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
/// correction retired; with `after`, only the ones written after it.
fn history(
    conn: &Connection,
    task_id: &str,
    after: Option<&str>,
    mode: PackMode,
    clipped: &mut bool,
) -> anyhow::Result<Vec<Entry>> {
    let mut stmt = conn.prepare(
        "SELECT event_id, timestamp, type, detail FROM events_index
         WHERE task_id=?1 AND type NOT IN ('open','amend') AND corrected_by IS NULL
           AND (?2 IS NULL OR timestamp > ?2)
         ORDER BY timestamp ASC, event_id ASC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![task_id, after], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    // A brief keeps the latest checkpoint only: each one says where the work
    // stopped, and the latest says it now.
    let latest = rows
        .iter()
        .rev()
        .find(|(_, _, ty, _)| ty == "checkpoint")
        .map(|(id, ..)| id.clone());

    let mut entries = Vec::with_capacity(rows.len());
    for (id, ts, ty, detail) in rows {
        if mode == PackMode::Brief && ty == "checkpoint" && Some(&id) != latest.as_ref() {
            continue;
        }
        let text = event_text(conn, &id)?;
        let one_line = text
            .replace('\n', " ")
            .chars()
            .take(ONE_LINE_CHARS)
            .collect::<String>();

        entries.push(Entry {
            head: format!("\n### {ts} {ty} {id}\n"),
            text: clip_text(&text, mode.cap(BRIEF_ENTRY_CAP), clipped),
            passport: passport_lines(
                &parse_detail(detail),
                mode.cap(BRIEF_PASSPORT_LINE_CAP),
                clipped,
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
fn render_where_we_are(
    conn: &Connection,
    task_id: &str,
    mode: PackMode,
    clipped: &mut bool,
) -> anyhow::Result<String> {
    let latest: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT event_id, timestamp, detail FROM events_index
             WHERE task_id=?1 AND type='checkpoint' AND corrected_by IS NULL
             ORDER BY timestamp DESC, event_id DESC LIMIT 1",
            rusqlite::params![task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((id, at, detail)) = latest else {
        return Ok(String::new());
    };

    let text = clip_text(
        &event_text(conn, &id)?,
        mode.cap(BRIEF_CHECKPOINT_CAP),
        clipped,
    );
    let mut out = String::from("\n## Where we are\n");
    if let Ok(when) = chrono::DateTime::parse_from_rfc3339(&at) {
        let day = when.with_timezone(&chrono::Local).date_naive();
        let since: i64 = conn.query_row(
            "SELECT COUNT(*) FROM events_index
             WHERE task_id=?1 AND corrected_by IS NULL AND timestamp > ?2",
            rusqlite::params![task_id, at],
            |r| r.get(0),
        )?;
        out.push_str(&format!("{}\n", recorded(day, today(), since)));
    }
    out.push_str(&format!("{text}\n"));
    let next = parse_detail(detail)
        .meta
        .get("next")
        .and_then(|v| v.as_str())
        .map(|n| clip_inline(n, mode.cap(BRIEF_NEXT_CAP), clipped));
    if let Some(next) = next {
        out.push_str(&format!("Next: {next}\n"));
    }

    Ok(out)
}

/// The local date now. A brief says how old its checkpoint is, so the cache
/// keeps a brief for the day it was rendered on.
fn today() -> chrono::NaiveDate {
    chrono::Local::now().date_naive()
}

/// When a checkpoint was written, how long ago, and how many entries the
/// task got after it: `Recorded 2026-12-13, 3 days ago; 5 entries since.`
/// A day after `today` (a clock set back) reads as today.
fn recorded(day: chrono::NaiveDate, today: chrono::NaiveDate, since: i64) -> String {
    let age = match (today - day).num_days() {
        ..=0 => "today".to_string(),
        1 => "yesterday".to_string(),
        n => format!("{n} days ago"),
    };
    let after = match since {
        ..=0 => String::new(),
        1 => "; 1 entry since".to_string(),
        n => format!("; {n} entries since"),
    };

    format!("Recorded {day}, {age}{after}.")
}

/// The cache's `format`: the program's version and the day of rendering.
fn cache_format() -> String {
    format!("{PACK_FORMAT}+{}", today())
}

/// Whether some path of `a` and some path of `b` are the same file, or one
/// is a folder holding the other.
fn files_meet(a: &[String], b: &[String]) -> bool {
    a.iter()
        .any(|x| b.iter().any(|y| scope::covers(x, y) || scope::covers(y, x)))
}

/// Section 3: the decisions of the task's line that still stand, newest
/// first. A brief gives in full, with why, the rules about the task's topic
/// or files; by first sentence the rules with no mark; and counts the rules
/// of other topics on one line, or, for a task with no topic yet, gives them
/// by first sentence after the others, in the room the others leave. Full
/// gives every rule in full with its mark.
fn render_line_decisions(
    conn: &Connection,
    task_id: &str,
    mode: PackMode,
    clipped: &mut bool,
) -> anyhow::Result<String> {
    let Some((line_id, _)) = crate::lines::line_of(conn, task_id)? else {
        return Ok(String::new());
    };

    // The line's rules: its decisions and rejections in force, the same ones
    // `scope::rules` lists for the mod.
    let mut stmt = conn.prepare(&format!(
        "SELECT e.event_id, e.detail FROM events_index e
         LEFT JOIN decisions d ON d.decision_id = e.event_id
         WHERE e.task_id = ?1 AND e.type IN ('decision', 'rejection') AND {}
         ORDER BY e.event_id DESC",
        scope::IN_FORCE
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![line_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let rows = rows
        .into_iter()
        .map(|(id, detail)| -> anyhow::Result<_> {
            let text: String = conn
                .query_row(
                    "SELECT text FROM search_fts WHERE rowid = ?1",
                    [crate::db::fts_rowid(&id)],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_default();

            Ok((id, text, detail))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(String::new());
    }

    let topic = scope::task_topic(conn, task_id)?;
    let files = scope::task_files(conn, task_id)?;
    // A rule about the task, in full and by its first sentence with its mark:
    // the full one where there is room for it.
    let mut about: Vec<(String, String)> = Vec::new();
    let mut unmarked = Vec::new();
    // A task with no topic yet: the rules of the line's topics, last.
    let mut rest = Vec::new();
    let mut others: HashMap<String, usize> = HashMap::new();
    for (id, text, detail) in rows {
        let p = passport::read(&parse_detail(detail).meta);
        let by = p
            .decided_by
            .map(|by| format!(" ({})", decided_by_name(by)))
            .unwrap_or_default();
        let mark = scope::mark_of(conn, &id)?;
        let label = if mark.is_empty() {
            String::new()
        } else {
            format!(" [{}]", mark.label())
        };

        if mode == PackMode::Full {
            let line = format!("- {id} {text}{label}{by}\n");
            about.push((line.clone(), line));
        } else if mark.is_empty() {
            unmarked.push(format!("- {id} {}{by}\n", headline(&text)));
        } else if (mark.topic.is_some() && mark.topic == topic) || files_meet(&mark.files, &files) {
            let short = format!("- {id} {}{label}{by}\n", headline(&text));
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let text = clip_inline(&flat, BRIEF_ENTRY_CAP, clipped);
            let why = p.why.map(|w| format!("  Why: {w}\n")).unwrap_or_default();
            about.push((format!("- {id} {text}{label}{by}\n{why}"), short));
        } else if topic.is_some() {
            let key = mark.topic.unwrap_or_else(|| "(no topic)".into());
            *others.entry(key).or_default() += 1;
        } else {
            // A task with no topic yet has no other topics: every rule
            // reaches it, by its first sentence.
            rest.push(format!("- {id} {}{label}{by}\n", headline(&text)));
        }
    }

    let mut counted = others.into_iter().collect::<Vec<_>>();
    counted.sort_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
    let other_topics = if counted.is_empty() {
        String::new()
    } else {
        let list = counted
            .iter()
            .map(|(topic, n)| format!("{topic} ({n})"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("Other topics: {list}; task_pack(\"{line_id}\") gives them all.\n")
    };

    let note = match (mode, &topic) {
        (PackMode::Brief, Some(_)) => format!(
            "In full: the rules about this task's topic or files, as many as fit; by \
             their first sentence: the rest of them and the rules with no mark; the rules \
             of other topics are only counted. All in full: task_pack(\"{line_id}\")\n"
        ),
        (PackMode::Brief, None) => format!(
            "In full: the rules about this task's files, as many as fit; by their first \
             sentence: every other rule. All in full: task_pack(\"{line_id}\")\n"
        ),
        (PackMode::Full, _) => String::new(),
    };

    // Every rule first gets its short line; what room is left turns the rules
    // about the task into full ones, newest first. Marking a rule so never
    // pushes another out of the brief. The rules of the line's topics for a
    // task with no topic come last, in the room left after that.
    let room = mode
        .cap(BRIEF_LINE_DECISIONS_CAP)
        .saturating_sub(mode.size(&note) + mode.size(&other_topics));
    let short = about.iter().map(|(_, s)| mode.size(s)).sum::<usize>()
        + unmarked.iter().map(|u| mode.size(u)).sum::<usize>();
    let mut spare = room.saturating_sub(short);
    let mut items = Vec::new();
    for (full, short) in about {
        let extra = mode.size(&full).saturating_sub(mode.size(&short));
        if extra <= spare {
            spare -= extra;
            items.push(full);
        } else {
            *clipped = true;
            items.push(short);
        }
    }
    items.extend(unmarked);
    items.extend(rest);

    let list = if items.is_empty() {
        String::new()
    } else {
        capped_list(
            mode,
            &items,
            room,
            |n| format!("- … {n} more line rules: task_pack(\"{line_id}\")\n"),
            clipped,
        )
    };

    Ok(format!("\n## Line decisions\n{note}{list}{other_topics}"))
}

/// Section 4: the decisions and rejections of the line's other tasks, open
/// or closed, of the task's topic or about its files, newest first; with
/// `after`, only the ones written after it.
fn render_other_tasks(
    conn: &Connection,
    task_id: &str,
    mode: PackMode,
    after: Option<&str>,
    clipped: &mut bool,
) -> anyhow::Result<String> {
    let Some((line_id, _)) = crate::lines::line_of(conn, task_id)? else {
        return Ok(String::new());
    };
    let topic = scope::task_topic(conn, task_id)?;
    let files = scope::task_files(conn, task_id)?;
    if topic.is_none() && files.is_empty() {
        return Ok(String::new());
    }

    let mut stmt = conn.prepare(&format!(
        "SELECT e.event_id, e.task_id, t.title FROM events_index e
         JOIN tasks t ON t.task_id = e.task_id
         LEFT JOIN decisions d ON d.decision_id = e.event_id
         WHERE t.parent_id = ?1 AND e.task_id != ?2
           AND e.type IN ('decision', 'rejection') AND {}
           AND (?3 IS NULL OR e.timestamp > ?3)
         ORDER BY e.timestamp DESC, e.event_id DESC",
        scope::IN_FORCE
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![line_id, task_id, after], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut items = Vec::new();
    for (id, task, title) in rows {
        let same_topic = topic.is_some() && scope::topic_of(conn, &id)? == topic;
        if same_topic || files_meet(&scope::mark_of(conn, &id)?.files, &files) {
            let text = headline(&event_text(conn, &id)?);
            items.push(format!("- {id} {text} — task {task}: {title}\n"));
        }
    }
    if items.is_empty() {
        return Ok(String::new());
    }

    let list = capped_list(
        mode,
        &items,
        mode.cap(BRIEF_OTHER_TASKS_CAP),
        |n| format!("- … and {n} more: task_pack(\"{line_id}\") lists the tasks of the line\n"),
        clipped,
    );

    Ok(format!("\n## From other tasks\n{list}"))
}

/// Section 5: the tasks of a line, open first.
fn render_line_tasks(
    conn: &Connection,
    task_id: &str,
    mode: PackMode,
    clipped: &mut bool,
) -> anyhow::Result<String> {
    if crate::db::task_kind(conn, task_id)? != Some(TaskKind::Line) {
        return Ok(String::new());
    }
    let children = crate::db::children_of(conn, task_id)?;
    if children.is_empty() {
        return Ok(String::new());
    }

    // Grouped under their topics by name, then the ones with none; a line
    // whose tasks have no topic at all lists them as before.
    let mut groups: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    for k in &children {
        let topic = scope::task_topic(conn, &k.task_id)?;
        let item = format!("- [{}] {} — {}\n", k.status, k.task_id, k.title);
        groups.entry(topic).or_default().push(item);
    }
    let items = if groups.keys().all(Option::is_none) {
        groups.into_values().flatten().collect::<Vec<_>>()
    } else {
        let none = groups.remove(&None);
        let named = groups
            .into_iter()
            .map(|(t, items)| (t.unwrap_or_default(), items));
        named
            .chain(none.map(|items| ("(no topic)".to_string(), items)))
            .flat_map(|(topic, items)| {
                items.into_iter().enumerate().map(move |(i, item)| match i {
                    0 => format!("### {topic}\n{item}"),
                    _ => item,
                })
            })
            .collect::<Vec<_>>()
    };

    let list = capped_list(
        mode,
        &items,
        mode.cap(BRIEF_LINE_TASKS_CAP),
        |n| format!("- … and {n} more tasks\n"),
        clipped,
    );

    Ok(format!("\n## Tasks in this line\n{list}"))
}

/// Section 1: the task, its goal, its line and, when closed, its outcome.
fn render_header(
    conn: &Connection,
    task_id: &str,
    mode: PackMode,
    clipped: &mut bool,
) -> anyhow::Result<String> {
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

    let title_cap = mode.cap(BRIEF_TITLE_CAP);
    let mut out = format!(
        "# {}  [{task_id}, status: {status}]\n\n",
        clip_inline(&title, title_cap, clipped)
    );
    let goal = goal.as_deref().unwrap_or("(not set)");
    out.push_str(&format!(
        "**Goal**: {}\n",
        clip_text(goal, mode.cap(BRIEF_GOAL_CAP), clipped)
    ));
    if let Some((line_id, line_title)) = crate::lines::line_of(conn, task_id)? {
        out.push_str(&format!(
            "**Line**: {line_id} — {}\n",
            clip_inline(&line_title, title_cap, clipped)
        ));
    }
    if status == "closed" {
        let tag = outcome_tag
            .as_deref()
            .map(|t| format!(" [{t}]"))
            .unwrap_or_default();
        let outcome = outcome.as_deref().unwrap_or("(not recorded)");
        out.push_str(&format!(
            "**Outcome**{tag}: {}\n",
            clip_text(outcome, mode.cap(BRIEF_OUTCOME_CAP), clipped)
        ));
    }

    Ok(out)
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Full,
    Line,
    Dropped,
}

/// Put the sections together within the mode's budget. `More` is reserved
/// first. Over the budget, full History entries shrink to one line, oldest
/// first; then the oldest one-liners go; then the newest entry's text is cut
/// inside a line. The newest entry is the last to shrink: it is where the
/// work stands. `clipped` says a part cap already fired; the result says
/// whether anything was cut.
fn fit(
    mode: PackMode,
    head: &str,
    entries: &[Entry],
    tasks: &str,
    mut clipped: bool,
) -> (String, bool) {
    let budget = mode.budget();
    let history_head = if entries.is_empty() {
        ""
    } else {
        "\n## History\n"
    };
    let fulls = entries.iter().map(Entry::full).collect::<Vec<_>>();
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
        Shape::Full => mode.size(&fulls[i]),
        Shape::Line => mode.size(&entries[i].line),
        Shape::Dropped => 0,
    };
    let mut total = mode.size(head) + mode.size(history_head) + mode.size(tasks) + mode.size(MORE);
    for (i, shape) in shapes.iter().enumerate() {
        total += size_of(i, *shape);
    }
    let spare = entries.len().saturating_sub(1);

    for (from, to) in [(Shape::Full, Shape::Line), (Shape::Line, Shape::Dropped)] {
        for (i, shape) in shapes.iter_mut().enumerate().take(spare) {
            if total <= budget {
                break;
            }
            if *shape == from {
                total = total - size_of(i, from) + size_of(i, to);
                *shape = to;
                clipped = true;
            }
        }
    }

    // Still over: cut the newest entry's text, if it can absorb the excess
    // and still keep some of itself.
    let mut newest = fulls.last().cloned();
    if let (true, Some(last)) = (total > budget, entries.last()) {
        let over = total - budget;
        let text_size = mode.size(&last.text);
        if text_size > over + mode.size(TRUNC_MARKER) {
            let mut text = last.text.clone();
            mode.cut(&mut text, text_size - over);
            newest = Some(last.full_with(&text));
            clipped = true;
        }
    }

    let mut body = String::from(head);
    body.push_str(history_head);
    for (i, shape) in shapes.iter().enumerate() {
        match shape {
            Shape::Full if i + 1 == entries.len() => {
                body.push_str(newest.as_deref().unwrap_or(""));
            }
            Shape::Full => body.push_str(&fulls[i]),
            Shape::Line => body.push_str(&entries[i].line),
            Shape::Dropped => {}
        }
    }
    body.push_str(tasks);

    // The parts alone can still be over the budget (a long passport, say):
    // the cap holds, and `More` stays.
    let room = budget.saturating_sub(mode.size(MORE));
    if mode.size(&body) > room {
        mode.cut(&mut body, room);
        clipped = true;
    }
    body.push_str(MORE);

    (body, clipped)
}

pub fn assemble(conn: &Connection, task_id: &str, mode: PackMode) -> anyhow::Result<TaskPack> {
    let generated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // Read-through cache. A brief changes with the task's own events, a
    // child's (the line's task list) and, for a task in a line, the line's;
    // `db::invalidate_pack_cascade` clears it in each case.
    let cached: Option<(String, i64, bool)> = conn
        .query_row(
            "SELECT text, source_event_count, truncated FROM task_pack_cache
             WHERE task_id=?1 AND mode=?2 AND format=?3",
            rusqlite::params![task_id, mode.name(), cache_format()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let cache_hit = cached.is_some();

    let (text, event_count, truncated) = match cached {
        Some((text, count, truncated)) => (text, count as usize, truncated),
        None => {
            let mut clipped = false;
            let mut head = render_header(conn, task_id, mode, &mut clipped)?;
            head.push_str(&render_where_we_are(conn, task_id, mode, &mut clipped)?);
            head.push_str(&render_line_decisions(conn, task_id, mode, &mut clipped)?);
            head.push_str(&render_other_tasks(
                conn,
                task_id,
                mode,
                None,
                &mut clipped,
            )?);
            let tasks = render_line_tasks(conn, task_id, mode, &mut clipped)?;
            let entries = history(conn, task_id, None, mode, &mut clipped)?;

            let (text, truncated) = fit(mode, &head, &entries, &tasks, clipped);
            let event_count: usize = conn.query_row(
                "SELECT COUNT(*) FROM events_index WHERE task_id=?1",
                rusqlite::params![task_id],
                |r| r.get::<_, i64>(0).map(|n| n as usize),
            )?;
            conn.execute(
                "INSERT OR REPLACE INTO task_pack_cache(task_id, mode, text, generated_at, source_event_count, truncated, format)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    task_id,
                    mode.name(),
                    text,
                    generated_at,
                    event_count as i64,
                    truncated,
                    cache_format()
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

/// What a session that already read the task's brief gets when it comes
/// back to the task: the task's entries written after `since` (an RFC 3339
/// time), within the brief's budget, or one line when there are none.
pub fn since(conn: &Connection, task_id: &str, since: &str) -> anyhow::Result<String> {
    let at = chrono::DateTime::parse_from_rfc3339(since)
        .map_err(|e| anyhow::anyhow!("`since` must be an RFC 3339 time, got `{since}`: {e}"))?;
    let after = at
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let when = at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M");
    let (title, status): (String, String) = conn
        .query_row(
            "SELECT title, status FROM tasks WHERE task_id=?1",
            rusqlite::params![task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .with_context(|| format!("task not found: {task_id}"))?;

    let mut clipped = false;
    let title = clip_inline(&title, BRIEF_TITLE_CAP, &mut clipped);
    let entries = history(conn, task_id, Some(&after), PackMode::Brief, &mut clipped)?;
    let others = render_other_tasks(conn, task_id, PackMode::Brief, Some(&after), &mut clipped)?;
    if entries.is_empty() && others.is_empty() {
        return Ok(format!(
            "# {title}  [{task_id}, status: {status}]\n\nBack to this task: nothing new since {when}.\n"
        ));
    }

    let head = format!(
        "# {title}  [{task_id}, status: {status}]\n\nBack to this task: what is new since {when}.\n{others}"
    );
    let (text, _) = fit(PackMode::Brief, &head, &entries, "", clipped);

    Ok(text)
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
                "# Refresh  [tj-t, status: open]\n\n**Goal**: (not set)\n**Line**: tj-line — Auth\n"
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
    fn a_brief_cuts_each_long_passport_line() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let long = "x".repeat(3_000);
        let mut dec = ev_at("tj-t", EventType::Decision, "Use SQLite", 1);
        dec.meta = serde_json::json!({
            "why": long,
            "decided_by": "agent",
            "alternatives": [{"option": "Postgres", "chosen": false, "rationale": long}],
            "grew_from": "the offline requirement"
        });
        put(&conn, &dec);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let history = section(&brief.text, "History");
        for label in ["Why: ", "Rejected: "] {
            let line = history.lines().find(|l| l.starts_with(label)).unwrap();
            assert_eq!(line.chars().count(), BRIEF_PASSPORT_LINE_CAP, "{label}");
            assert!(line.ends_with('…'), "{line}");
        }
        assert!(
            history.contains("Grew from: the offline requirement\n"),
            "{history}"
        );
        assert!(brief.metadata.truncated);

        let full = assemble(&conn, "tj-t", PackMode::Full).unwrap();
        assert!(full.text.contains(&format!("Why: {long}\n")));
    }

    #[test]
    fn history_shows_the_users_quote_after_who_decided() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let mut dec = ev_at("tj-t", EventType::Decision, "One release", 1);
        dec.meta = serde_json::json!({
            "why": "the core changed",
            "decided_by": "user",
            "quote": "all in one version"
        });
        put(&conn, &dec);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let history = section(&pack.text, "History");

        assert!(
            history.contains("Decided by: user\nQuote: \"all in one version\"\n"),
            "{history}"
        );
    }

    #[test]
    fn brief_never_exceeds_the_budget_even_with_one_huge_entry() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(
            &conn,
            &ev_at("tj-t", EventType::Finding, "small earlier entry", 0),
        );
        put(
            &conn,
            &ev_at("tj-t", EventType::Finding, &"x".repeat(50_000), 1),
        );

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(
            pack.text.chars().count() <= BRIEF_BUDGET,
            "{} chars",
            pack.text.chars().count()
        );
        assert!(pack.text.contains("_(truncated)_"));
        assert!(pack.metadata.truncated);
        assert!(pack.text.contains("small earlier entry"));
        assert!(
            longest_run(&pack.text, 'x') >= 1_000,
            "the huge entry keeps its own text"
        );
        assert!(pack.text.contains("\n## More\n"), "the tail survives");
        assert!(
            !pack.text.contains("_(truncated)_\n##"),
            "marker on its own line"
        );
    }

    /// The longest run of `c` in `text`.
    fn longest_run(text: &str, c: char) -> usize {
        text.split(|x| x != c).map(str::len).max().unwrap_or(0)
    }

    #[test]
    fn a_huge_cyrillic_entry_keeps_its_body_in_both_modes() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev("tj-t", EventType::Finding, &"я".repeat(50_000)));

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let full = assemble(&conn, "tj-t", PackMode::Full).unwrap();

        assert!(brief.text.chars().count() <= BRIEF_BUDGET);
        assert!(longest_run(&brief.text, 'я') >= 1_000);
        assert!(full.text.len() <= FULL_BUDGET, "{} bytes", full.text.len());
        // `longest_run` counts bytes: most of the 32 KiB is the entry's own text.
        assert!(
            longest_run(&full.text, 'я') >= 30_000,
            "full keeps the body"
        );
        for pack in [&brief, &full] {
            assert!(pack.metadata.truncated);
            assert!(pack.text.contains("\n_(truncated)_\n"));
            assert!(pack.text.contains("\n## More\n"));
        }
    }

    #[test]
    fn a_huge_goal_leaves_room_for_history() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        crate::db::set_task_goal(&conn, "tj-t", &"g".repeat(40_000)).unwrap();
        put(&conn, &ev("tj-t", EventType::Finding, "still here"));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert_eq!(headings(&pack.text), ["History", "More"], "{}", pack.text);
        assert!(section(&pack.text, "History").contains("still here"));
        assert!(longest_run(&pack.text, 'g') <= BRIEF_GOAL_CAP);
        assert!(longest_run(&pack.text, 'g') >= BRIEF_GOAL_CAP - 1);
        assert!(pack.text.contains("_(truncated)_"));
        assert!(pack.metadata.truncated);
    }

    #[test]
    fn long_titles_are_cut_to_one_line() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", &"t".repeat(5_000));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let first = pack.text.lines().next().unwrap();

        assert!(first.chars().count() < 200 + 30, "{first}");
        assert!(first.contains('…'), "{first}");
        assert!(first.ends_with("[tj-t, status: open]"), "{first}");
        assert!(pack.metadata.truncated);
    }

    #[test]
    fn a_line_with_many_tasks_keeps_its_history() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        put(
            &conn,
            &ev("tj-line", EventType::Decision, "Tokens live 15 minutes"),
        );
        for i in 0..300 {
            open_in_line(
                &conn,
                &format!("tj-task-{i:03}"),
                &format!("Task {i}"),
                "tj-line",
            );
        }

        let pack = assemble(&conn, "tj-line", PackMode::Brief).unwrap();
        let tasks = section(&pack.text, "Tasks in this line");
        let shown = tasks.lines().filter(|l| l.starts_with("- [")).count();

        assert!(shown > 0 && shown < 300, "{shown}");
        assert!(
            tasks.contains(&format!("- … and {} more tasks\n", 300 - shown)),
            "{tasks}"
        );
        assert!(tasks.chars().count() <= BRIEF_LINE_TASKS_CAP + 30);
        assert!(section(&pack.text, "History").contains("Tokens live 15 minutes"));
        assert!(pack.text.contains("\n## More\n"));
        assert!(pack.text.chars().count() <= BRIEF_BUDGET);
        assert!(pack.metadata.truncated);
    }

    #[test]
    fn a_brief_cached_by_another_version_is_rendered_again() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let first = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        // An older version left its own rendering in the cache.
        conn.execute(
            "UPDATE task_pack_cache SET text = 'stale', format = '0.0.1' WHERE task_id = 'tj-t'",
            [],
        )
        .unwrap();

        assert_eq!(
            assemble(&conn, "tj-t", PackMode::Brief).unwrap().text,
            first.text
        );
    }

    #[test]
    fn a_brief_keeps_only_the_latest_checkpoint_in_its_history() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let mut ids = Vec::new();
        for i in 0..4 {
            let cp = ev_at(
                "tj-t",
                EventType::Checkpoint,
                &format!("Step {i} done"),
                1 + i,
            );
            ids.push(cp.event_id.clone());
            put(&conn, &cp);
        }
        put(&conn, &ev_at("tj-t", EventType::Decision, "A call", 2));

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap().text;
        let brief = section(&brief, "History");
        assert!(brief.contains("A call"), "{brief}");
        assert!(brief.contains(&ids[3]), "{brief}");
        for id in &ids[..3] {
            assert!(!brief.contains(id.as_str()), "{brief}");
        }

        let full = assemble(&conn, "tj-t", PackMode::Full).unwrap().text;
        let full = section(&full, "History");
        for id in &ids {
            assert!(full.contains(id.as_str()), "{full}");
        }
    }

    #[test]
    fn the_header_names_the_task_by_its_id() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev_at("tj-t", EventType::Decision, "Old call", 1));
        put(&conn, &ev_at("tj-t", EventType::Finding, "New fact", 5));

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap().text;
        let full = assemble(&conn, "tj-t", PackMode::Full).unwrap().text;
        let newer = since(&conn, "tj-t", "2026-01-01T00:03:00.000Z").unwrap();
        let nothing = since(&conn, "tj-t", "2026-01-01T00:09:00.000Z").unwrap();

        for text in [&brief, &full, &newer, &nothing] {
            assert!(text.starts_with("# T  [tj-t, status: open]\n"), "{text}");
        }
    }

    #[test]
    fn since_lists_only_the_entries_written_after_it() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev_at("tj-t", EventType::Decision, "Old call", 1));
        put(&conn, &ev_at("tj-t", EventType::Finding, "New fact", 5));

        let text = since(&conn, "tj-t", "2026-01-01T00:03:00.000Z").unwrap();

        assert!(text.starts_with("# T  [tj-t, status: open]\n"), "{text}");
        assert!(
            text.contains("Back to this task: what is new since "),
            "{text}"
        );
        assert!(section(&text, "History").contains("New fact"), "{text}");
        assert!(!text.contains("Old call"), "{text}");
        assert!(!text.contains("## Where we are"), "{text}");
    }

    #[test]
    fn since_with_nothing_new_is_one_line() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        put(&conn, &ev_at("tj-t", EventType::Decision, "Old call", 1));

        let text = since(&conn, "tj-t", "2026-01-01T00:03:00+00:00").unwrap();

        assert!(
            text.starts_with("# T  [tj-t, status: open]\n\nBack to this task: nothing new since "),
            "{text}"
        );
        assert_eq!(text.lines().count(), 3, "{text}");
        assert!(since(&conn, "tj-t", "yesterday").is_err());
    }

    #[test]
    fn a_brief_cached_on_another_day_is_rendered_again() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let first = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        // The same version cached it yesterday: its ages are a day old.
        conn.execute(
            "UPDATE task_pack_cache SET text = 'stale', format = ?1 WHERE task_id = 'tj-t'",
            [format!("{PACK_FORMAT}+2000-01-01")],
        )
        .unwrap();

        assert_eq!(
            assemble(&conn, "tj-t", PackMode::Brief).unwrap().text,
            first.text
        );
    }

    #[test]
    fn recorded_reads_today_yesterday_and_days_ago() {
        let day = |d: u32| chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap();

        assert_eq!(recorded(day(13), day(13), 0), "Recorded 2026-12-13, today.");
        assert_eq!(
            recorded(day(13), day(13), 1),
            "Recorded 2026-12-13, today; 1 entry since."
        );
        assert_eq!(
            recorded(day(12), day(13), 0),
            "Recorded 2026-12-12, yesterday."
        );
        assert_eq!(
            recorded(day(10), day(13), 0),
            "Recorded 2026-12-10, 3 days ago."
        );
        assert_eq!(recorded(day(14), day(13), 0), "Recorded 2026-12-14, today.");
    }

    #[test]
    fn where_we_are_says_when_it_was_recorded() {
        let (_d, conn) = db();
        // Opened before the checkpoint, as a task always is.
        let mut open = ev_at("tj-t", EventType::Open, "x", 0);
        open.meta = serde_json::json!({ "title": "T" });
        put(&conn, &open);
        let mut cp = ev("tj-t", EventType::Checkpoint, "Stopped at step two");
        cp.timestamp = "2026-01-01T12:00:00.000Z".into();
        put(&conn, &cp);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let here = section(&pack.text, "Where we are");

        assert!(
            here.starts_with("## Where we are\nRecorded 2026-01-01, "),
            "{here}"
        );
        assert!(here.contains(" days ago.\nStopped at step two"), "{here}");

        // Work written after the checkpoint is counted: the checkpoint may be stale.
        for text in ["Found the cause", "Fixed it"] {
            let mut later = ev("tj-t", EventType::Finding, text);
            later.timestamp = "2026-01-02T09:00:00.000Z".into();
            put(&conn, &later);
        }
        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let here = section(&pack.text, "Where we are");
        assert!(
            here.contains(" days ago; 2 entries since.\nStopped at step two"),
            "{here}"
        );
    }

    #[test]
    fn a_brief_shows_every_line_decision_by_its_first_sentence() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        for i in 0..27 {
            let text = format!(
                "Rule {i:02} holds for every task. {}",
                "Its long reasoning goes on. ".repeat(12)
            );
            put(&conn, &ev("tj-line", EventType::Decision, &text));
        }

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        for i in 0..27 {
            assert!(
                decisions.contains(&format!("Rule {i:02} holds for every task.\n")),
                "rule {i} missing:\n{decisions}"
            );
        }
        assert!(!decisions.contains("long reasoning"), "{decisions}");
        assert!(decisions.contains("task_pack(\"tj-line\")"), "{decisions}");

        let full = assemble(&conn, "tj-t", PackMode::Full).unwrap();
        assert!(section(&full.text, "Line decisions").contains("Its long reasoning goes on."));
    }

    /// A line `tj-line` with task `tj-t` in it; `topic` is the task's.
    fn line_with_task(conn: &Connection, topic: Option<&str>) {
        open_line(conn, "tj-line", "World");
        sibling(conn, "tj-t", "Fonts", topic, 0);
    }

    /// A task of `tj-line` opened at `minute`, with `topic`.
    fn sibling(conn: &Connection, task: &str, title: &str, topic: Option<&str>, minute: usize) {
        let mut e = ev_at(task, EventType::Open, "x", minute);
        e.meta = serde_json::json!({ "title": title, "parent_id": "tj-line", "topic": topic });
        put(conn, &e);
    }

    /// A decision in `task` at `minute`, governing `files` with `topic`.
    fn rule(
        conn: &Connection,
        task: &str,
        text: &str,
        files: &[&str],
        topic: Option<&str>,
        minute: usize,
    ) -> crate::event::Event {
        let mut e = ev_at(task, EventType::Decision, text, minute);
        e.refs.files = files.iter().map(|f| f.to_string()).collect();
        e.meta = serde_json::json!({ "why": "the owner said so", "decided_by": "user" });
        if let Some(topic) = topic {
            e.meta["topic"] = serde_json::json!(topic);
        }
        put(conn, &e);
        e
    }

    fn touched(conn: &Connection, task: &str, file: &str, minute: usize) {
        let mut e = ev_at(task, EventType::Finding, &format!("read {file}"), minute);
        e.refs.files = vec![file.into()];
        put(conn, &e);
    }

    fn rejection(conn: &Connection, text: &str, topic: Option<&str>, minute: usize) -> String {
        let mut e = ev_at("tj-line", EventType::Rejection, text, minute);
        e.meta = serde_json::json!({ "why": "the owner said so", "decided_by": "user" });
        if let Some(topic) = topic {
            e.meta["topic"] = serde_json::json!(topic);
        }
        put(conn, &e);
        e.event_id
    }

    #[test]
    fn a_rejection_of_the_line_is_a_rule_too() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("templates"));
        let about = rejection(
            &conn,
            "No web fonts at render time. The renderer runs offline.",
            Some("templates"),
            1,
        );
        rejection(&conn, "No inline styles. Ever.", None, 2);
        rejection(&conn, "No CJK fonts. Too large.", Some("fonts"), 3);
        let old = rejection(&conn, "No SVG borders. They blur.", Some("templates"), 4);
        let mut newer = ev_at("tj-line", EventType::Decision, "SVG borders are fine.", 5);
        newer.meta = serde_json::json!({ "why": "w", "decided_by": "user", "topic": "borders" });
        newer.supersedes = Some(old);
        put(&conn, &newer);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        assert!(
            decisions.contains(&format!(
                "- {about} No web fonts at render time. The renderer runs offline. [templates] (user)\n  Why: the owner said so\n"
            )),
            "{decisions}"
        );
        assert!(
            decisions.contains("No inline styles. (user)\n"),
            "{decisions}"
        );
        assert!(
            decisions.contains("Other topics: borders (1), fonts (1);"),
            "{decisions}"
        );
        assert!(!decisions.contains("No SVG borders"), "{decisions}");
    }

    #[test]
    fn a_rule_about_the_tasks_topic_is_shown_in_full_with_its_why() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("templates"));
        let text = "Templates are en, ru and hy only. Georgian and CJK fonts stay out.";
        let r = rule(&conn, "tj-line", text, &[], Some("Templates"), 1);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        assert!(
            decisions.contains(&format!(
                "- {} {text} [templates] (user)\n  Why: the owner said so\n",
                r.event_id
            )),
            "{decisions}"
        );

        let full = assemble(&conn, "tj-t", PackMode::Full).unwrap();
        assert!(
            section(&full.text, "Line decisions").contains(&format!("{text} [templates] (user)")),
            "{}",
            full.text
        );
    }

    #[test]
    fn a_rule_about_the_tasks_files_is_shown_in_full() {
        let (_d, conn) = db();
        line_with_task(&conn, None);
        touched(&conn, "tj-t", "templates/hy/index.html", 1);
        let text = "Fonts live in packages. Each world loads its own.";
        let r = rule(
            &conn,
            "tj-line",
            text,
            &["templates/", "packages/fonts/"],
            Some("fonts"),
            2,
        );

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(
            section(&brief.text, "Line decisions").contains(&format!(
                "- {} {text} [fonts · templates/, packages/fonts/] (user)\n",
                r.event_id
            )),
            "{}",
            brief.text
        );
    }

    #[test]
    fn rules_of_other_topics_are_counted_on_one_line() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        rule(
            &conn,
            "tj-line",
            "Templates one. More.",
            &[],
            Some("templates"),
            1,
        );
        rule(
            &conn,
            "tj-line",
            "Templates two. More.",
            &[],
            Some("templates"),
            2,
        );
        rule(
            &conn,
            "tj-line",
            "Engine one. More.",
            &[],
            Some("engine"),
            3,
        );
        rule(
            &conn,
            "tj-line",
            "A file rule. More.",
            &["src/x.rs"],
            None,
            4,
        );

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        assert!(
            decisions.ends_with(
                "Other topics: templates (2), (no topic) (1), engine (1); task_pack(\"tj-line\") gives them all.\n"
            ),
            "{decisions}"
        );
        for gone in ["Templates one", "Engine one", "A file rule"] {
            assert!(!decisions.contains(gone), "{decisions}");
        }
    }

    #[test]
    fn a_task_without_a_topic_gets_every_marked_rule_by_its_first_sentence() {
        let (_d, conn) = db();
        line_with_task(&conn, None);
        let templates = rule(
            &conn,
            "tj-line",
            "Templates one. More.",
            &[],
            Some("templates"),
            1,
        );
        let file = rule(
            &conn,
            "tj-line",
            "A file rule. More.",
            &["src/x.rs"],
            None,
            2,
        );

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        assert!(!decisions.contains("Other topics"), "{decisions}");
        for (e, headline) in [
            (&file, "A file rule. [src/x.rs] (user)"),
            (&templates, "Templates one. [templates] (user)"),
        ] {
            assert!(
                decisions.contains(&format!("- {} {headline}\n", e.event_id)),
                "{decisions}"
            );
        }
        assert!(!decisions.contains("More."), "{decisions}");
    }

    #[test]
    fn a_task_without_a_topic_keeps_the_rule_of_its_files_in_full() {
        let (_d, conn) = db();
        line_with_task(&conn, None);
        touched(&conn, "tj-t", "src/a.rs", 1);
        let file = rule(
            &conn,
            "tj-line",
            "The file rule. More.",
            &["src/a.rs"],
            None,
            2,
        );
        let long = "word ".repeat(40);
        for i in 0..60 {
            let topic = format!("deploy{}", i % 5);
            let text = format!("Deploy rule {i} {long}.");
            rule(&conn, "tj-line", &text, &[], Some(&topic), 3 + i);
        }

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");

        assert!(
            decisions.contains(&format!(
                "- {} The file rule. More. [src/a.rs] (user)\n  Why: the owner said so\n",
                file.event_id
            )),
            "{decisions}"
        );
        assert!(decisions.contains("more line rules"), "{decisions}");
        assert!(
            decisions.contains("by their first sentence: every other rule."),
            "{decisions}"
        );
    }

    #[test]
    fn the_note_of_a_task_with_a_topic_says_other_topics_are_counted() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("fonts"));
        rule(&conn, "tj-line", "Fonts rule.", &[], Some("fonts"), 1);
        rule(&conn, "tj-line", "Deploy rule.", &[], Some("deploy"), 2);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");

        assert!(
            decisions.contains(
                "by their first sentence: the rest of them and the rules with no mark; \
                 the rules of other topics are only counted."
            ),
            "{decisions}"
        );
        assert!(
            decisions.contains("Other topics: deploy (1)"),
            "{decisions}"
        );
    }

    #[test]
    fn a_rule_without_a_mark_keeps_its_first_sentence() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        let r = rule(&conn, "tj-line", "Rule one. More text here.", &[], None, 1);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        assert!(
            decisions.contains(&format!("- {} Rule one. (user)\n", r.event_id)),
            "{decisions}"
        );
        assert!(!decisions.contains("Other topics"), "{decisions}");
    }

    #[test]
    fn a_replaced_rejection_of_another_task_is_not_shown() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        sibling(&conn, "tj-u", "Castle", Some("harry"), 1);
        let mut refused = ev_at("tj-u", EventType::Rejection, "No castle map. Too big.", 2);
        refused.meta = serde_json::json!({ "why": "w", "decided_by": "user" });
        put(&conn, &refused);
        let mut newer = ev_at(
            "tj-u",
            EventType::Decision,
            "Use the castle map. It fits now.",
            3,
        );
        newer.meta = serde_json::json!({ "why": "w", "decided_by": "user" });
        newer.supersedes = Some(refused.event_id.clone());
        put(&conn, &newer);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let others = section(&brief.text, "From other tasks");
        assert!(others.contains("Use the castle map."), "{others}");
        assert!(!others.contains("No castle map."), "{others}");
    }

    #[test]
    fn a_closed_task_of_the_same_topic_shows_its_decisions() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        touched(&conn, "tj-t", "templates/x.html", 1);
        sibling(&conn, "tj-u", "Castle", Some("Harry"), 2);
        let castle = rule(
            &conn,
            "tj-u",
            "Use the castle map. Details follow.",
            &[],
            None,
            3,
        );
        put(&conn, &ev_at("tj-u", EventType::Close, "done", 4));
        sibling(&conn, "tj-v", "Shared", None, 5);
        let shared = rule(
            &conn,
            "tj-v",
            "Templates load once.",
            &["templates/"],
            None,
            6,
        );
        sibling(&conn, "tj-w", "Engine", Some("engine"), 7);
        rule(&conn, "tj-w", "Engine rule.", &["engine/"], None, 8);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let others = section(&brief.text, "From other tasks");
        assert!(
            others.contains(&format!(
                "- {} Use the castle map. — task tj-u: Castle\n",
                castle.event_id
            )),
            "{others}"
        );
        assert!(
            others.contains(&format!(
                "- {} Templates load once. — task tj-v: Shared\n",
                shared.event_id
            )),
            "{others}"
        );
        assert!(
            others.find("tj-v").unwrap() < others.find("tj-u").unwrap(),
            "newest first: {others}"
        );
        assert!(!others.contains("Engine rule"), "{others}");
        assert_eq!(
            headings(&brief.text),
            ["From other tasks", "History", "More"]
        );
    }

    #[test]
    fn a_task_of_another_topic_and_files_shows_nothing() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        touched(&conn, "tj-t", "templates/x.html", 1);
        sibling(&conn, "tj-w", "Engine", Some("engine"), 2);
        rule(&conn, "tj-w", "Engine rule.", &["engine/"], None, 3);

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(!brief.text.contains("From other tasks"), "{}", brief.text);
    }

    #[test]
    fn a_sibling_decision_reaches_a_cached_brief_at_once() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        sibling(&conn, "tj-u", "Castle", Some("harry"), 1);
        let first = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(!first.text.contains("castle map"), "{}", first.text);

        rule(&conn, "tj-u", "Use the castle map.", &[], None, 2);

        let second = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(!second.metadata.cache_hit);
        assert!(
            second.text.contains("Use the castle map."),
            "{}",
            second.text
        );
    }

    #[test]
    fn since_brings_a_sibling_decision_written_after_it() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        sibling(&conn, "tj-u", "Castle", Some("harry"), 1);
        rule(&conn, "tj-u", "Old castle rule.", &[], None, 2);
        rule(&conn, "tj-u", "Use the castle map.", &[], None, 5);

        let text = since(&conn, "tj-t", "2026-01-01T00:03:00Z").unwrap();
        let others = section(&text, "From other tasks");
        assert!(
            others.contains("Use the castle map. — task tj-u: Castle"),
            "{text}"
        );
        assert!(!others.contains("Old castle rule"), "{text}");

        let later = since(&conn, "tj-t", "2026-01-01T00:06:00Z").unwrap();
        assert!(later.contains("nothing new since"), "{later}");
    }

    #[test]
    fn a_lines_tasks_are_grouped_by_topic() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "World");
        sibling(&conn, "tj-a", "A", Some("templates"), 1);
        sibling(&conn, "tj-b", "B", Some("engine"), 2);
        sibling(&conn, "tj-c", "C", None, 3);
        sibling(&conn, "tj-d", "D", Some("templates"), 4);
        put(&conn, &ev_at("tj-d", EventType::Close, "done", 5));

        let brief = assemble(&conn, "tj-line", PackMode::Brief).unwrap();
        let tasks = section(&brief.text, "Tasks in this line");
        assert_eq!(
            tasks.lines().skip(1).collect::<Vec<_>>(),
            [
                "### engine",
                "- [open] tj-b — B",
                "### templates",
                "- [open] tj-a — A",
                "- [closed] tj-d — D",
                "### (no topic)",
                "- [open] tj-c — C",
            ]
        );
    }

    #[test]
    fn the_brief_stays_within_its_budget_with_many_rules_and_siblings() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("harry"));
        for i in 0..60 {
            let text = format!(
                "Rule {i:02} about Harry. {}",
                "Reasoning goes on. ".repeat(15)
            );
            rule(&conn, "tj-line", &text, &[], Some("harry"), i + 1);
        }
        sibling(&conn, "tj-u", "Castle", Some("harry"), 100);
        for i in 0..40 {
            let text = format!("Castle call {i:02}. {}", "More words. ".repeat(10));
            rule(&conn, "tj-u", &text, &[], None, 101 + i);
        }

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        assert!(
            brief.text.chars().count() <= BRIEF_BUDGET,
            "{}",
            brief.text.chars().count()
        );
        assert!(brief.text.contains("## From other tasks"), "{}", brief.text);
        assert!(brief.text.contains("## More"));
    }

    #[test]
    fn a_headline_is_the_first_sentence_on_one_line() {
        assert_eq!(headline("Fix it. Then ship."), "Fix it.");
        assert_eq!(
            headline("Edit main.rs\nand  lib.rs! Then more."),
            "Edit main.rs and lib.rs!"
        );
        assert_eq!(headline("No end mark"), "No end mark");

        let long = headline(&"word ".repeat(60));
        assert_eq!(long.chars().count(), ONE_LINE_CHARS);
        assert!(long.ends_with('…'), "{long}");
    }

    #[test]
    fn marking_rules_never_hides_the_others_from_the_brief() {
        let (_d, conn) = db();
        line_with_task(&conn, Some("templates"));
        let mut ids = Vec::new();
        for i in 0..10 {
            let text = format!(
                "Template rule {i:02}. {}",
                "Long reasoning here. ".repeat(38)
            );
            ids.push(rule(&conn, "tj-line", &text, &[], Some("templates"), i + 1).event_id);
        }
        for i in 0..20 {
            let text = format!("Plain rule {i:02}. More.");
            ids.push(rule(&conn, "tj-line", &text, &[], None, i + 20).event_id);
        }

        let brief = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&brief.text, "Line decisions");
        for id in &ids {
            assert!(decisions.contains(id.as_str()), "{id}:\n{decisions}");
        }
        assert!(decisions.chars().count() <= BRIEF_LINE_DECISIONS_CAP + 30);
        // A rule about the task with no room left to show it in full keeps
        // its first sentence and its mark.
        assert!(
            decisions.contains("Template rule 00. [templates] (user)\n"),
            "{decisions}"
        );
        assert!(brief.metadata.truncated);
    }

    #[test]
    fn many_line_decisions_are_capped() {
        let (_d, conn) = db();
        open_line(&conn, "tj-line", "Auth");
        open_in_line(&conn, "tj-t", "Refresh", "tj-line");
        for i in 0..120 {
            let text = format!("Decision {i:03}: {}", "lorem ".repeat(44));
            put(&conn, &ev("tj-line", EventType::Decision, &text));
        }
        put(&conn, &ev("tj-t", EventType::Finding, "my own history"));

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();
        let decisions = section(&pack.text, "Line decisions");
        let shown = decisions.lines().filter(|l| l.starts_with("- 0")).count();

        assert!(shown > 0 && shown < 120, "{shown}");
        assert!(
            decisions.contains(&format!(
                "- … {} more line rules: task_pack(\"tj-line\")\n",
                120 - shown
            )),
            "{decisions}"
        );
        assert!(decisions.chars().count() <= BRIEF_LINE_DECISIONS_CAP + 30);
        assert!(section(&pack.text, "History").contains("my own history"));
        assert!(pack.metadata.truncated);
    }

    #[test]
    fn cut_stays_on_char_boundaries_and_inside_the_line() {
        // One line, no newline anywhere: the cut must still keep text.
        for mode in [PackMode::Brief, PackMode::Full] {
            for limit in [100usize, 101, 1_001] {
                let mut s = format!("x{}", "я".repeat(5_000));
                mode.cut(&mut s, limit);

                assert!(s.ends_with(TRUNC_MARKER), "{mode:?} {limit}");
                assert!(
                    mode.size(&s) <= limit,
                    "{mode:?} {limit}: {}",
                    mode.size(&s)
                );
                assert!(
                    mode.size(&s) + 4 > limit,
                    "{mode:?} {limit}: keeps as much as fits ({})",
                    mode.size(&s)
                );
            }
        }
    }

    #[test]
    fn a_short_newest_entry_is_not_replaced_by_the_marker() {
        // The head is nearly the whole budget; the newest entry is short and
        // cannot absorb the excess. It stays as it is; the guard trims the rest.
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let long_why = "w".repeat(20_000);
        let mut e = ev("tj-t", EventType::Finding, "short newest text");
        e.meta = serde_json::json!({ "why": long_why });
        put(&conn, &e);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(pack.text.chars().count() <= BRIEF_BUDGET);
        assert!(pack.text.contains("short newest text"), "{}", pack.text);
        assert!(pack.text.contains("\n## More\n"));
    }

    #[test]
    fn history_shows_harvested_branches_and_refs() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        let mut close = ev("tj-t", EventType::Close, "done");
        close.refs.commits = vec!["abc1234".into()];
        close.refs.prs = vec!["https://example.test/pull/7".into()];
        close.meta = serde_json::json!({"artifacts": {"branch_names": ["feat/x"]}});
        put(&conn, &close);

        let pack = assemble(&conn, "tj-t", PackMode::Brief).unwrap();

        assert!(
            pack.text
                .contains("Refs: abc1234, https://example.test/pull/7, branch feat/x\n"),
            "{}",
            pack.text
        );
    }

    #[test]
    fn brief_budget_counts_characters_not_bytes() {
        let (_d, conn) = db();
        open_task(&conn, "tj-t", "T");
        for i in 0..6 {
            put(
                &conn,
                &ev_at("tj-t", EventType::Finding, &"я".repeat(1_500), i),
            );
        }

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
            pack.text.starts_with("# T  [tj-t, status: closed]\n"),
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
