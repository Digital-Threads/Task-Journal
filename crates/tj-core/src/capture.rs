//! Capture: the mod's analysis of a conversation segment, turned into journal
//! events. [`plan`] checks the analysis against the journal and returns the
//! events to write, plus every entry it dropped and why; the CLI writes them.
//! The input is the JSON the mod's model returns.

use std::collections::{hash_map, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize};

use crate::db::TaskKind;
use crate::event::{Author, Event, EventType, Source};
use crate::passport::{self, DecidedBy, Passport, SourcePlace};

/// Bumped when a field of the printed result changes meaning.
pub const SCHEMA: &str = "tj-capture/1";

/// The entry types a capture writes, by their journal names. `checkpoint`
/// and `close` have fields of their own; lifecycle types and `correction`
/// are not entries.
const ACCEPTED: &[(&str, EventType)] = &[
    ("decision", EventType::Decision),
    ("rejection", EventType::Rejection),
    ("finding", EventType::Finding),
    ("evidence", EventType::Evidence),
    ("constraint", EventType::Constraint),
];

/// The analysis: one group per task the segment worked on, in time order.
#[derive(Debug, Deserialize)]
pub struct CaptureInput {
    pub tasks: Vec<Group>,
}

#[derive(Debug, Deserialize)]
pub struct Group {
    pub task: TaskRef,
    #[serde(default, deserialize_with = "one_by_one")]
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub checkpoint: Option<Checkpoint>,
    #[serde(default)]
    pub close: Option<Close>,
}

/// `{"id": "tj-…", "topic"}`, or `{"new": {"title", "goal", "line", "topic"}}`.
/// A topic is kept for a task in a line only, and for an existing task only
/// while it has none.
#[derive(Debug, Deserialize)]
#[serde(try_from = "RefShape<NewTask>")]
pub enum TaskRef {
    Existing {
        id: String,
        topic: Option<String>,
    },
    New {
        title: String,
        goal: Option<String>,
        line: Option<LineRef>,
        topic: Option<String>,
    },
}

/// `{"id": "tj-…"}`, or `{"new": {"title", "goal"}}`.
#[derive(Debug, Deserialize)]
#[serde(try_from = "RefShape<NewLine>")]
pub enum LineRef {
    Existing { id: String },
    New { title: String, goal: Option<String> },
}

/// One entry. `type` and `text` are what it needs; every other field defaults.
#[derive(Debug, Default, Deserialize)]
pub struct Entry {
    #[serde(default, deserialize_with = "nullable")]
    pub r#type: String,
    #[serde(default, deserialize_with = "nullable")]
    pub text: String,
    pub why: Option<String>,
    /// `user`, `agent` or `together`; anything else drops the entry.
    pub decided_by: Option<String>,
    /// `[{option, chosen, rationale}]`; a malformed list drops the entry.
    pub alternatives: Option<serde_json::Value>,
    pub grew_from: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub files: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub commits: Vec<String>,
    /// A PR given as a number is kept as its text.
    #[serde(default, deserialize_with = "pr_refs")]
    pub prs: Vec<String>,
    pub supersedes: Option<String>,
    /// The user's own words, on a call the user made.
    pub quote: Option<String>,
    /// What a decision or rejection is about; ignored on other entries.
    pub topic: Option<String>,
    /// The entry is about the whole line: it goes to the task's line.
    #[serde(default, deserialize_with = "nullable")]
    pub for_line: bool,
    /// Why the entry could not be read (a field of the wrong type): it is
    /// dropped with this reason, and the rest of the input stands.
    #[serde(skip)]
    pub invalid: Option<String>,
}

/// Where the work stopped (`now`) and the next step.
#[derive(Debug, Deserialize)]
pub struct Checkpoint {
    #[serde(default, deserialize_with = "nullable")]
    pub now: String,
    pub next: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Close {
    #[serde(default, deserialize_with = "nullable")]
    pub outcome: String,
}

#[derive(Deserialize)]
struct RefShape<N> {
    id: Option<String>,
    new: Option<N>,
    #[serde(default)]
    topic: Option<String>,
}

#[derive(Deserialize)]
struct NewTask {
    title: String,
    goal: Option<String>,
    line: Option<LineRef>,
    #[serde(default)]
    topic: Option<String>,
}

#[derive(Deserialize)]
struct NewLine {
    title: String,
    goal: Option<String>,
}

impl TryFrom<RefShape<NewTask>> for TaskRef {
    type Error = String;

    fn try_from(shape: RefShape<NewTask>) -> Result<Self, String> {
        match (shape.id, shape.new) {
            (Some(id), None) => Ok(Self::Existing {
                id,
                topic: shape.topic,
            }),
            (None, Some(new)) => Ok(Self::New {
                title: new.title,
                goal: new.goal,
                line: new.line,
                topic: new.topic,
            }),
            _ => Err("a group's `task` needs either `id` or `new`".into()),
        }
    }
}

impl TryFrom<RefShape<NewLine>> for LineRef {
    type Error = String;

    fn try_from(shape: RefShape<NewLine>) -> Result<Self, String> {
        match (shape.id, shape.new) {
            (Some(id), None) => Ok(Self::Existing { id }),
            (None, Some(new)) => Ok(Self::New {
                title: new.title,
                goal: new.goal,
            }),
            _ => Err("a task's `line` needs either `id` or `new`".into()),
        }
    }
}

/// `null` reads as the field's default, like a missing key.
/// The entries one by one: one that cannot be read is kept as `invalid`,
/// with its `type` and its `text` (or, when that is no string, the entry as
/// JSON) to name it, so it alone is dropped.
fn one_by_one<'de, D>(deserializer: D) -> Result<Vec<Entry>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Vec<serde_json::Value> = nullable(deserializer)?;

    Ok(raw
        .into_iter()
        .map(|value| {
            serde_json::from_value::<Entry>(value.clone()).unwrap_or_else(|e| Entry {
                r#type: value["type"].as_str().unwrap_or_default().to_string(),
                text: value["text"]
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_string),
                // The error quotes the value: masked like the text.
                invalid: Some(
                    crate::redact::text(&format!("a field has the wrong type ({e})")).into_owned(),
                ),
                ..Entry::default()
            })
        })
        .collect())
}

fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// `prs`, where a model may write a PR number as a number, not as text.
fn pr_refs<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Pr {
        Text(String),
        Number(u64),
    }

    let prs: Vec<Pr> = nullable(deserializer)?;

    Ok(prs
        .into_iter()
        .map(|pr| match pr {
            Pr::Text(text) => text,
            Pr::Number(number) => number.to_string(),
        })
        .collect())
}

/// Where the analysis came from; it rides on every event as `meta.source`.
#[derive(Debug, Clone)]
pub struct CaptureContext {
    pub project_hash: String,
    pub session_id: String,
    pub transcript: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Default)]
pub struct CapturePlan {
    /// In write order.
    pub events: Vec<Event>,
    pub dropped: Vec<Dropped>,
    /// The session's task after the capture: the task of the last group that
    /// carried anything and was not dropped.
    pub current_task: Option<String>,
    /// The first characters of each line rule written with neither files nor
    /// a topic: it reaches no file, and the person can mark it.
    pub unmarked: Vec<String>,
}

/// An unmarked rule is noted by this many of its first characters.
const UNMARKED_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dropped {
    pub text: String,
    pub reason: String,
}

/// Plans the events for `input`. Reads the journal through `conn` and writes
/// nothing.
///
/// Within a group the order is: the new line's open, the new task's open,
/// the line's entries, the task's entries, the checkpoint, the close. A
/// group naming a task that is unknown or closed is dropped whole; a group
/// naming a line writes its entries to the line, and drops its checkpoint
/// and close. An entry is dropped when its type is not an entry type, its
/// passport fails the strict check, it supersedes an unknown event, it is
/// `for_line` on a task outside any line, or it repeats an entry of the same
/// type in the same task (journal or input; case and spacing ignored).
///
/// Only a group that writes a session-bound event (a task's open, a task
/// entry, a checkpoint or a close) moves `current_task`, as
/// `db::active_task_for_session` reads the session.
pub fn plan(
    conn: &Connection,
    ctx: &CaptureContext,
    input: &CaptureInput,
) -> anyhow::Result<CapturePlan> {
    let mut planner = Planner {
        conn,
        ctx,
        seen: HashMap::new(),
        new_lines: HashMap::new(),
        topics_given: HashSet::new(),
        plan: CapturePlan::default(),
    };
    for group in &input.tasks {
        planner.group(group)?;
    }

    Ok(planner.plan)
}

struct Planner<'a> {
    conn: &'a Connection,
    ctx: &'a CaptureContext,
    /// Normalized entry texts per (task, type): the journal's, loaded on
    /// first use, plus every entry accepted so far.
    seen: HashMap<(String, &'static str), HashSet<String>>,
    /// The lines this capture opens, by normalized title: a new line has no
    /// id yet, so groups that name the same new line repeat its title.
    new_lines: HashMap<String, String>,
    /// The tasks this capture gives a topic, so a second group gives none.
    topics_given: HashSet<String>,
    plan: CapturePlan,
}

/// The task a group writes to, its line, and the opens of whichever is new.
/// `on_line`: the group names a line itself, so every entry is a line entry.
/// `is_new`: the task is new; `new_line`: the normalized title of the line
/// this group opens.
struct Target {
    task_id: String,
    line_id: Option<String>,
    opens: Vec<Event>,
    on_line: bool,
    is_new: bool,
    new_line: Option<String>,
}

impl Planner<'_> {
    fn group(&mut self, group: &Group) -> anyhow::Result<()> {
        let target = match self.target(&group.task)? {
            Ok(target) => target,
            Err(dropped) => {
                self.plan.dropped.push(dropped);
                return Ok(());
            }
        };

        let mut line_entries = Vec::new();
        let mut task_entries = Vec::new();
        for entry in &group.entries {
            let on_line = entry.for_line || target.on_line;
            match self.entry(entry, &target, on_line)? {
                Ok(event) if on_line => line_entries.push(event),
                Ok(event) => task_entries.push(event),
                Err(reason) => self.discard(&entry.text, reason),
            }
        }

        let (checkpoint, close) = if target.on_line {
            const NO_LIFECYCLE: &str = "a line takes no checkpoint or close through capture";
            if let Some(c) = &group.checkpoint {
                self.discard(&c.now, NO_LIFECYCLE.into());
            }
            if let Some(c) = &group.close {
                self.discard(&c.outcome, NO_LIFECYCLE.into());
            }
            (None, None)
        } else {
            let checkpoint = group
                .checkpoint
                .as_ref()
                .and_then(|c| self.checkpoint(c, &target.task_id));
            let close = group
                .close
                .as_ref()
                .and_then(|c| self.close(c, &target.task_id));
            (checkpoint, close)
        };

        // A new task of which nothing is kept would be a title alone, so
        // neither it nor the new line it named is opened.
        let is_empty = line_entries.is_empty()
            && task_entries.is_empty()
            && checkpoint.is_none()
            && close.is_none();
        if target.is_new && is_empty {
            if let TaskRef::New { title, .. } = &group.task {
                self.discard(title, "a new task with nothing kept is not opened".into());
            }
            if let Some(key) = &target.new_line {
                self.new_lines.remove(key);
            }

            return Ok(());
        }

        let mut events = target.opens;
        events.extend(line_entries);
        events.extend(task_entries);
        events.extend(checkpoint);
        events.extend(close);

        // Only a session-bound event moves the session's task, as
        // `db::active_task_for_session` reads it; a line's events carry none.
        if events.iter().any(|e| e.meta.get("session_id").is_some()) {
            self.plan.current_task = Some(target.task_id);
        }
        self.plan.events.extend(events);

        Ok(())
    }

    /// `(kind, status)` of a task of this project; `None` when there is none.
    fn task_row(&self, id: &str) -> anyhow::Result<Option<(String, String)>> {
        let row = self
            .conn
            .query_row(
                "SELECT kind, status FROM tasks WHERE task_id = ?1 AND project_hash = ?2",
                [id, &self.ctx.project_hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        Ok(row)
    }

    /// Resolves a group's task; `Err` drops the whole group. A database error
    /// is the outer `Err`: it fails the plan rather than dropping the group.
    fn target(&mut self, task: &TaskRef) -> anyhow::Result<Result<Target, Dropped>> {
        let dropped = |text: &str, reason: String| Dropped {
            text: crate::redact::text(text).into_owned(),
            reason: format!("{reason}; the group is dropped"),
        };

        match task {
            TaskRef::Existing { id, topic } => {
                let row = self.task_row(id)?;
                let kind = match row.as_ref().map(|(k, s)| (k.as_str(), s.as_str())) {
                    None => return Ok(Err(dropped(id, format!("task {id} does not exist")))),
                    Some((_, "closed")) => {
                        return Ok(Err(dropped(id, format!("task {id} is closed"))))
                    }
                    Some((kind, _)) => kind,
                };

                // A group on a line writes its entries to the line itself.
                let on_line = kind == "line";
                let line_id = if on_line {
                    Some(id.clone())
                } else {
                    crate::lines::line_of(self.conn, id)?.map(|(line, _)| line)
                };

                let mut opens = Vec::new();
                if !on_line && line_id.is_some() {
                    opens.extend(self.first_topic(id, topic.as_deref())?);
                }

                Ok(Ok(Target {
                    task_id: id.clone(),
                    line_id,
                    opens,
                    on_line,
                    is_new: false,
                    new_line: None,
                }))
            }
            TaskRef::New {
                title,
                goal,
                line,
                topic,
            } => {
                let mut opens = Vec::new();
                let mut new_line = None;
                let line_id = match line {
                    None => None,
                    Some(LineRef::Existing { id }) => {
                        let row = self.task_row(id)?;
                        let reason = match row.as_ref().map(|(k, s)| (k.as_str(), s.as_str())) {
                            None => Some(format!("line {id} does not exist")),
                            Some(("line", "closed")) => Some(format!("line {id} is closed")),
                            Some(("line", _)) => None,
                            Some(_) => Some(format!("{id} is a task, not a line")),
                        };
                        if let Some(reason) = reason {
                            return Ok(Err(dropped(title, reason)));
                        }
                        Some(id.clone())
                    }
                    Some(LineRef::New { title, goal }) => {
                        let key = normalize(title);
                        if let Some(id) = self.new_lines.get(&key) {
                            Some(id.clone())
                        } else {
                            let open = self.open(TaskKind::Line, title, goal.as_deref(), None);
                            let id = open.task_id.clone();
                            opens.push(open);
                            self.new_lines.insert(key.clone(), id.clone());
                            new_line = Some(key);

                            Some(id)
                        }
                    }
                };
                let mut open =
                    self.open(TaskKind::Task, title, goal.as_deref(), line_id.as_deref());
                if let Some(topic) = topic.as_deref().and_then(crate::scope::topic) {
                    if line_id.is_some() {
                        open.meta["topic"] = serde_json::json!(topic);
                    }
                }
                let task_id = open.task_id.clone();
                opens.push(open);

                Ok(Ok(Target {
                    task_id,
                    line_id,
                    opens,
                    on_line: false,
                    is_new: true,
                    new_line,
                }))
            }
        }
    }

    /// Checks one entry and builds its event; `Err` is why it is dropped.
    /// `on_line`: the entry goes to the target's line, with no session.
    fn entry(
        &mut self,
        entry: &Entry,
        target: &Target,
        on_line: bool,
    ) -> anyhow::Result<Result<Event, String>> {
        if let Some(reason) = &entry.invalid {
            return Ok(Err(reason.clone()));
        }
        let Some(&(type_name, kind)) = ACCEPTED.iter().find(|(name, _)| *name == entry.r#type)
        else {
            return Ok(Err(format!(
                "entry type `{}` is not accepted (expected decision, rejection, finding, \
                 evidence or constraint)",
                entry.r#type
            )));
        };
        if entry.text.trim().is_empty() {
            return Ok(Err("an entry needs `text`".into()));
        }
        let task_id = match (on_line, &target.line_id) {
            (false, _) => &target.task_id,
            (true, Some(line)) => line,
            (true, None) => {
                return Ok(Err(format!(
                    "`for_line` on {}, which is in no line",
                    target.task_id
                )))
            }
        };

        let mut passport = match self.passport(entry) {
            Ok(p) => p,
            Err(reason) => return Ok(Err(reason)),
        };
        let is_call = matches!(kind, EventType::Decision | EventType::Rejection);
        if !is_call {
            passport.topic = None;
        }
        if let Err(reason) = passport::check(kind, &passport, true) {
            return Ok(Err(reason));
        }
        if let Some(id) = &entry.supersedes {
            if !event_exists(self.conn, id)? {
                return Ok(Err(format!("supersedes {id}, which does not exist")));
            }
        }
        if self.repeats(task_id, type_name, &entry.text)? {
            return Ok(Err(format!("repeats a {type_name} already in {task_id}")));
        }

        let mut event = self.event(task_id, kind, entry.text.clone(), &passport, !on_line);
        event.refs.files = entry.files.clone();
        event.refs.commits = entry.commits.clone();
        event.refs.prs = entry.prs.clone();
        event.supersedes = entry.supersedes.clone();

        let has_topic = passport
            .topic
            .as_deref()
            .and_then(crate::scope::topic)
            .is_some();
        if on_line && is_call && entry.files.is_empty() && !has_topic {
            // Masked before the cut: a secret cut in two no longer matches.
            let masked = crate::redact::text(&entry.text);
            self.plan
                .unmarked
                .push(masked.chars().take(UNMARKED_CHARS).collect());
        }

        Ok(Ok(event))
    }

    /// The `amend` giving `task_id` its topic, when one is given and the task
    /// has none yet.
    fn first_topic(&mut self, task_id: &str, topic: Option<&str>) -> anyhow::Result<Option<Event>> {
        let Some(topic) = topic.and_then(crate::scope::topic) else {
            return Ok(None);
        };
        if crate::scope::task_topic(self.conn, task_id)?.is_some()
            || !self.topics_given.insert(task_id.to_string())
        {
            return Ok(None);
        }

        let mut amend = Event::new(
            task_id,
            EventType::Amend,
            Author::Agent,
            Source::Capture,
            "topic".to_string(),
        );
        amend.meta = serde_json::json!({ "topic": topic });

        Ok(Some(amend))
    }

    fn checkpoint(&mut self, checkpoint: &Checkpoint, task_id: &str) -> Option<Event> {
        if checkpoint.now.trim().is_empty() {
            self.discard(&checkpoint.now, "a checkpoint needs `now`".into());
            return None;
        }

        let mut event = self.event(
            task_id,
            EventType::Checkpoint,
            checkpoint.now.clone(),
            &self.source_only(),
            true,
        );
        if let Some(next) = checkpoint.next.as_deref().filter(|n| !n.trim().is_empty()) {
            event.meta["next"] = serde_json::json!(next);
        }

        Some(event)
    }

    fn close(&mut self, close: &Close, task_id: &str) -> Option<Event> {
        if close.outcome.trim().is_empty() {
            self.discard(&close.outcome, "a close needs `outcome`".into());
            return None;
        }

        let mut event = self.event(
            task_id,
            EventType::Close,
            close.outcome.clone(),
            &self.source_only(),
            true,
        );
        event.meta["outcome"] = serde_json::json!(close.outcome);

        Some(event)
    }

    /// The open event of a new task or line. A line's carries no session: a
    /// line never becomes the session's task.
    fn open(&self, kind: TaskKind, title: &str, goal: Option<&str>, line: Option<&str>) -> Event {
        let is_line = kind == TaskKind::Line;
        let mut event = self.event(
            &crate::new_task_id(),
            EventType::Open,
            title.to_string(),
            &self.source_only(),
            !is_line,
        );

        event.meta["title"] = serde_json::json!(title);
        if let Some(goal) = goal {
            event.meta["goal"] = serde_json::json!(goal);
        }
        if let Some(line) = line {
            event.meta["parent_id"] = serde_json::json!(line);
        }
        if is_line {
            event.meta["kind"] = serde_json::json!("line");
        }

        event
    }

    /// A capture event with `passport`; `bind` stamps the session.
    fn event(
        &self,
        task_id: &str,
        kind: EventType,
        text: String,
        passport: &Passport,
        bind: bool,
    ) -> Event {
        let mut event = Event::new(task_id, kind, Author::Agent, Source::Capture, text);
        passport::write(&mut event.meta, passport);
        if bind {
            crate::session_id::stamp_session_id(&mut event.meta, Some(&self.ctx.session_id));
        }

        event
    }

    fn passport(&self, entry: &Entry) -> Result<Passport, String> {
        let decided_by = entry
            .decided_by
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::parse::<DecidedBy>)
            .transpose()?;
        let alternatives = match &entry.alternatives {
            Some(value) => passport::parse_alternatives(value)?,
            None => Vec::new(),
        };

        Ok(Passport {
            why: entry.why.clone(),
            decided_by,
            alternatives,
            grew_from: entry.grew_from.clone(),
            // The model can quote on a call the user did not make: the quote
            // goes, the call stays (an explicit `event_add` is refused instead).
            quote: entry
                .quote
                .clone()
                .filter(|q| !q.trim().is_empty() && decided_by == Some(DecidedBy::User)),
            topic: entry.topic.clone(),
            ..self.source_only()
        })
    }

    fn source_only(&self) -> Passport {
        Passport {
            source: Some(SourcePlace {
                session_id: self.ctx.session_id.clone(),
                transcript: self.ctx.transcript.clone(),
                from: self.ctx.from.clone(),
                to: self.ctx.to.clone(),
            }),
            ..Passport::default()
        }
    }

    /// Whether `text` repeats an entry of `type_name` in `task_id`; when it
    /// does not, it is remembered, so a later repeat in the input is caught.
    fn repeats(
        &mut self,
        task_id: &str,
        type_name: &'static str,
        text: &str,
    ) -> anyhow::Result<bool> {
        let seen = match self.seen.entry((task_id.to_string(), type_name)) {
            hash_map::Entry::Occupied(slot) => slot.into_mut(),
            hash_map::Entry::Vacant(slot) => slot.insert(recorded(self.conn, task_id, type_name)?),
        };

        Ok(!seen.insert(normalize(text)))
    }

    /// Notes a dropped entry; its text goes to the captures log and out of
    /// the CLI, so it is masked as the journal's are.
    fn discard(&mut self, text: &str, reason: String) {
        self.plan.dropped.push(Dropped {
            text: crate::redact::text(text).into_owned(),
            reason,
        });
    }
}

/// The normalized texts of `task_id`'s entries of `type_name` that no
/// correction retired. Each text is read from the search index by rowid:
/// `search_fts.event_id` is unindexed, so a join on it scans the table.
fn recorded(conn: &Connection, task_id: &str, type_name: &str) -> anyhow::Result<HashSet<String>> {
    let mut ids = conn.prepare(
        "SELECT event_id FROM events_index
         WHERE task_id = ?1 AND type = ?2 AND corrected_by IS NULL",
    )?;
    let mut text = conn.prepare("SELECT text FROM search_fts WHERE rowid = ?1")?;

    let mut texts = HashSet::new();
    for id in ids.query_map([task_id, type_name], |r| r.get::<_, String>(0))? {
        let found: Option<String> = text
            .query_row([crate::db::fts_rowid(&id?)], |r| r.get(0))
            .optional()?;
        texts.extend(found.as_deref().map(normalize));
    }

    Ok(texts)
}

fn event_exists(conn: &Connection, event_id: &str) -> anyhow::Result<bool> {
    let found = conn
        .query_row(
            "SELECT 1 FROM events_index WHERE event_id = ?1",
            [event_id],
            |_| Ok(()),
        )
        .optional()?;

    Ok(found.is_some())
}

/// Lowercase, whitespace runs collapsed to one space, edges trimmed.
fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Moves the times of a plan's events to now, keeping the gaps between
/// them, right before the plan is written. A plan is stamped when it is
/// made, and a close's harvest (git, gh) can take seconds before the write;
/// a brief read in between would take an entry stamped before it for one it
/// had seen. Stamped at the write, an entry is in the log by its time.
pub fn stamp_now(events: &mut [Event]) {
    let parse = |e: &Event| chrono::DateTime::parse_from_rfc3339(&e.timestamp).ok();
    let Some(earliest) = events.iter().filter_map(parse).min() else {
        return;
    };
    let shift = chrono::Utc::now().signed_duration_since(earliest);
    if shift <= chrono::Duration::zero() {
        return;
    }

    for event in events.iter_mut() {
        if let Some(at) = parse(event) {
            event.timestamp = (at + shift)
                .with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Author, EventType, Source};
    use serde_json::json;

    // The TempDir rides along so the database outlives the test body.
    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(dir.path().join("s.sqlite")).unwrap();
        (dir, conn)
    }

    fn ctx() -> CaptureContext {
        CaptureContext {
            project_hash: "p".into(),
            session_id: "s1".into(),
            transcript: "/t/s1.jsonl".into(),
            from: "2026-12-12T10:00:00Z".into(),
            to: "2026-12-12T10:05:00Z".into(),
        }
    }

    fn run(conn: &Connection, input: serde_json::Value) -> CapturePlan {
        let input: CaptureInput = serde_json::from_value(input).unwrap();
        plan(conn, &ctx(), &input).unwrap()
    }

    /// Index `events` the way ingest does.
    fn apply(conn: &Connection, events: &[Event]) {
        for event in events {
            crate::db::upsert_task_from_event(conn, event, "p").unwrap();
            crate::db::index_event(conn, event).unwrap();
        }
    }

    fn write(conn: &Connection, task: &str, kind: EventType, text: &str, meta: serde_json::Value) {
        let mut event = Event::new(task, kind, Author::User, Source::Cli, text.into());
        event.meta = meta;
        apply(conn, &[event]);
    }

    fn open(conn: &Connection, task: &str, meta: serde_json::Value) {
        write(conn, task, EventType::Open, task, meta);
    }

    /// A decision entry with a full capture passport.
    fn decision(text: &str, for_line: bool) -> serde_json::Value {
        json!({
            "type": "decision", "text": text, "why": "it is simpler", "decided_by": "user",
            "alternatives": [{"option": "this", "chosen": true, "rationale": "simple"}],
            "grew_from": "the user asked for it", "files": [], "commits": [], "prs": [],
            "supersedes": null, "for_line": for_line
        })
    }

    fn finding(text: &str) -> serde_json::Value {
        json!({"type": "finding", "text": text})
    }

    fn types(plan: &CapturePlan) -> Vec<EventType> {
        plan.events.iter().map(|e| e.event_type).collect()
    }

    fn event<'a>(plan: &'a CapturePlan, text: &str) -> &'a Event {
        plan.events
            .iter()
            .find(|e| e.text == text)
            .unwrap_or_else(|| panic!("no event `{text}` in {:?}", plan.events))
    }

    fn amends(plan: &CapturePlan) -> Vec<&Event> {
        plan.events
            .iter()
            .filter(|e| e.event_type == EventType::Amend)
            .collect()
    }

    #[test]
    fn a_new_task_in_a_line_gets_its_topic() {
        let (_dir, conn) = conn();
        open(&conn, "tj-l", json!({"title": "World", "kind": "line"}));

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"new": {"title": "Fonts", "goal": "G", "line": {"id": "tj-l"}, "topic": " Harry "}},
                 "entries": [finding("in the line")]},
                {"task": {"new": {"title": "Loose", "goal": "G", "line": null, "topic": "harry"}},
                 "entries": [finding("in no line")]}
            ]}),
        );

        let opens: Vec<&Event> = plan
            .events
            .iter()
            .filter(|e| e.event_type == EventType::Open)
            .collect();
        assert_eq!(opens[0].meta["topic"], "harry");
        assert!(opens[1].meta.get("topic").is_none(), "{:?}", opens[1].meta);
    }

    #[test]
    fn an_existing_task_gets_a_topic_only_when_it_has_none() {
        let (_dir, conn) = conn();
        open(&conn, "tj-l", json!({"title": "World", "kind": "line"}));
        open(
            &conn,
            "tj-t",
            json!({"title": "Fonts", "parent_id": "tj-l"}),
        );
        open(&conn, "tj-x", json!({"title": "Loose"}));

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"id": "tj-t", "topic": "Engine"}, "entries": [finding("first")]},
                {"task": {"id": "tj-x", "topic": "engine"}, "entries": [finding("loose")]}
            ]}),
        );
        let set = amends(&plan);
        assert_eq!(set.len(), 1, "{set:?}");
        assert_eq!(set[0].task_id, "tj-t");
        assert_eq!(set[0].meta["topic"], "engine");
        assert!(set[0].meta.get("session_id").is_none());
        apply(&conn, &plan.events);
        assert_eq!(
            crate::scope::task_topic(&conn, "tj-t").unwrap().as_deref(),
            Some("engine")
        );

        let again = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t", "topic": "other"}, "entries": [finding("second")]}]}),
        );
        assert!(amends(&again).is_empty(), "{:?}", again.events);
    }

    #[test]
    fn an_entry_keeps_its_topic_normalised() {
        let (_dir, conn) = conn();
        open(&conn, "tj-t", json!({"title": "Fonts"}));
        let mut call = decision("One font", false);
        call["topic"] = json!(" Fonts ");
        let mut seen = finding("Two fonts load");
        seen["topic"] = json!("fonts");

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t"}, "entries": [call, seen]}]}),
        );

        assert!(plan.dropped.is_empty(), "{:?}", plan.dropped);
        assert_eq!(event(&plan, "One font").meta["topic"], "fonts");
        assert!(event(&plan, "Two fonts load").meta.get("topic").is_none());
    }

    #[test]
    fn an_empty_topic_is_dropped_and_the_entry_kept() {
        let (_dir, conn) = conn();
        open(&conn, "tj-t", json!({"title": "Fonts"}));
        let mut call = decision("One font", false);
        call["topic"] = json!("  ");

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t"}, "entries": [call]}]}),
        );

        assert!(plan.dropped.is_empty(), "{:?}", plan.dropped);
        assert!(event(&plan, "One font").meta.get("topic").is_none());
    }

    #[test]
    fn a_rule_without_a_mark_is_kept_and_noted() {
        let (_dir, conn) = conn();
        open(&conn, "tj-l", json!({"title": "World", "kind": "line"}));
        open(
            &conn,
            "tj-t",
            json!({"title": "Fonts", "parent_id": "tj-l"}),
        );
        let long = "Templates are en, ru and hy only. ".repeat(6);
        let bare = decision(&long, true);
        let mut with_files = decision("Fonts live in packages/fonts", true);
        with_files["files"] = json!(["packages/fonts/"]);
        let mut with_topic = decision("One engine per world", true);
        with_topic["topic"] = json!("engine");

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t"}, "entries": [bare, with_files, with_topic]}]}),
        );

        assert_eq!(event(&plan, &long).task_id, "tj-l");
        assert_eq!(plan.unmarked.len(), 1, "{:?}", plan.unmarked);
        assert_eq!(plan.unmarked[0].chars().count(), 120);
        assert!(long.starts_with(&plan.unmarked[0]));
    }

    #[test]
    fn a_dropped_or_unmarked_text_is_masked_before_it_is_cut() {
        let (_dir, conn) = conn();
        open(&conn, "tj-l", json!({"title": "World", "kind": "line"}));
        open(
            &conn,
            "tj-t",
            json!({"title": "Fonts", "parent_id": "tj-l"}),
        );
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        // The secret straddles the 120th character.
        let rule = format!("{} {secret} stays out", "x".repeat(100));
        let bogus = json!({"type": "guess", "text": format!("token {secret}")});

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t"}, "entries": [decision(&rule, true), bogus]}]}),
        );

        assert!(!plan.unmarked[0].contains("ghp_"), "{:?}", plan.unmarked);
        assert!(
            !plan.unmarked[0].contains("a1B2a1B2"),
            "{:?}",
            plan.unmarked
        );
        assert!(!plan.dropped[0].text.contains("ghp_"), "{:?}", plan.dropped);
    }

    #[test]
    fn a_file_outside_the_project_is_kept() {
        let (_dir, conn) = conn();
        open(&conn, "tj-t", json!({"title": "Fonts"}));
        let mut seen = finding("The hosts file maps the API");
        seen["files"] = json!(["/etc/hosts", "src/a.rs"]);

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t"}, "entries": [seen]}]}),
        );

        assert_eq!(
            event(&plan, "The hosts file maps the API").refs.files,
            ["/etc/hosts", "src/a.rs"]
        );
    }

    #[test]
    fn a_pr_number_given_as_a_number_is_kept_as_text() {
        let (_dir, conn) = conn();
        open(&conn, "tj-t", json!({"title": "Release"}));
        let mut merged = finding("PR 504 is merged");
        merged["prs"] = json!([504, "#71"]);

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-t"}, "entries": [merged]}]}),
        );

        assert!(plan.dropped.is_empty(), "{:?}", plan.dropped);
        assert_eq!(event(&plan, "PR 504 is merged").refs.prs, ["504", "#71"]);
    }

    #[test]
    fn input_takes_the_spec_shape() {
        let input: CaptureInput = serde_json::from_value(json!({"tasks": [
            {"task": {"id": "tj-1", "title": "echoed back"},
             "entries": [{"type": "decision", "text": "t", "why": "w", "decided_by": "user",
                          "alternatives": [{"option": "o", "chosen": false, "rationale": "r"}],
                          "grew_from": "g", "files": null, "commits": [], "prs": [],
                          "supersedes": null, "for_line": false, "extra": 1}],
             "checkpoint": {"now": "n", "next": "x"}, "close": null},
            {"task": {"new": {"title": "T", "goal": "G",
                              "line": {"new": {"title": "L", "goal": "LG"}}}}},
            {"task": {"new": {"title": "T", "goal": "G", "line": {"id": "tj-l"}}},
             "entries": null},
            {"task": {"new": {"title": "T", "goal": "G", "line": null}}}
        ]}))
        .unwrap();

        assert_eq!(input.tasks.len(), 4);
        assert!(matches!(&input.tasks[0].task, TaskRef::Existing { id, .. } if id == "tj-1"));
        assert_eq!(input.tasks[0].entries[0].r#type, "decision");
        assert!(input.tasks[0].entries[0].files.is_empty());
        assert!(input.tasks[0].close.is_none());
        assert!(matches!(
            &input.tasks[1].task,
            TaskRef::New { line: Some(LineRef::New { title, .. }), .. } if title == "L"
        ));
        assert!(input.tasks[1].checkpoint.is_none());
        assert!(matches!(
            &input.tasks[2].task,
            TaskRef::New { line: Some(LineRef::Existing { id }), .. } if id == "tj-l"
        ));
        assert!(matches!(
            &input.tasks[3].task,
            TaskRef::New { line: None, .. }
        ));

        let bad = serde_json::from_value::<CaptureInput>(json!({"tasks": [{"task": {}}]}));
        assert!(bad.unwrap_err().to_string().contains("`id` or `new`"));
    }

    #[test]
    fn capture_opens_a_task_inside_a_new_line() {
        let (_dir, conn) = conn();
        let plan = run(
            &conn,
            json!({"tasks": [{
                "task": {"new": {"title": "Fix refresh", "goal": "Tokens refresh in time",
                                 "line": {"new": {"title": "Auth", "goal": "Login works"}}}},
                "entries": [finding("The refresh token expires after 5 minutes")],
                "checkpoint": null, "close": null
            }]}),
        );

        assert!(plan.dropped.is_empty(), "{:?}", plan.dropped);
        assert_eq!(
            types(&plan),
            [EventType::Open, EventType::Open, EventType::Finding]
        );
        let (line, task) = (&plan.events[0], &plan.events[1]);
        assert_eq!(line.meta["kind"], "line");
        assert_eq!(line.meta["title"], "Auth");
        assert_eq!(line.meta["goal"], "Login works");
        assert_eq!(task.meta["title"], "Fix refresh");
        assert_eq!(task.meta["goal"], "Tokens refresh in time");
        assert_eq!(task.meta["parent_id"], line.task_id.as_str());
        assert_eq!(task.meta["session_id"], "s1");
        assert_eq!(plan.events[2].task_id, task.task_id);
        assert_eq!(plan.current_task.as_deref(), Some(task.task_id.as_str()));
        for e in &plan.events {
            assert_eq!(e.author, Author::Agent);
            assert_eq!(e.source, Source::Capture);
            assert_eq!(e.meta["source"]["session_id"], "s1");
            assert_eq!(e.meta["source"]["transcript"], "/t/s1.jsonl");
            assert_eq!(e.meta["source"]["to"], "2026-12-12T10:05:00Z");
        }

        apply(&conn, &plan.events);
        assert_eq!(
            crate::lines::line_of(&conn, &task.task_id).unwrap(),
            Some((line.task_id.clone(), "Auth".to_string()))
        );
    }

    #[test]
    fn two_new_tasks_naming_the_same_new_line_share_one_line() {
        let (_dir, conn) = conn();
        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"new": {"title": "Fix refresh", "goal": null,
                                  "line": {"new": {"title": "Auth", "goal": "Login works"}}}},
                 "entries": [finding("The token expires early")], "checkpoint": null, "close": null},
                {"task": {"new": {"title": "Fix logout", "goal": null,
                                  "line": {"new": {"title": " auth ", "goal": "Other goal"}}}},
                 "entries": [finding("Logout keeps the cookie")], "checkpoint": null, "close": null}
            ]}),
        );

        let lines: Vec<_> = plan
            .events
            .iter()
            .filter(|e| e.meta["kind"] == "line")
            .collect();
        assert_eq!(lines.len(), 1, "{:?}", plan.events);
        assert_eq!(lines[0].meta["goal"], "Login works");
        let tasks: Vec<_> = plan
            .events
            .iter()
            .filter(|e| e.event_type == EventType::Open && e.meta["kind"] != "line")
            .collect();
        assert_eq!(tasks.len(), 2);
        for task in tasks {
            assert_eq!(task.meta["parent_id"], lines[0].task_id.as_str());
        }
    }

    #[test]
    fn a_new_task_with_nothing_kept_is_not_opened_nor_its_new_line() {
        let (_dir, conn) = conn();
        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"new": {"title": "Fix refresh", "goal": null,
                                  "line": {"new": {"title": "Auth", "goal": null}}}},
                 "entries": [{"type": "decision", "text": "Use SQLite", "decided_by": "user"}],
                 "checkpoint": null, "close": null},
                {"task": {"new": {"title": "Fix logout", "goal": null,
                                  "line": {"new": {"title": "Auth", "goal": null}}}},
                 "entries": [finding("Logout keeps the cookie")], "checkpoint": null, "close": null}
            ]}),
        );

        // Nothing of the first task is kept: neither it nor its new line is
        // opened; the second task opens the line itself.
        assert_eq!(
            types(&plan),
            [EventType::Open, EventType::Open, EventType::Finding]
        );
        let (line, task) = (&plan.events[0], &plan.events[1]);
        assert_eq!(line.meta["kind"], "line");
        assert_eq!(task.meta["title"], "Fix logout");
        assert_eq!(task.meta["parent_id"], line.task_id.as_str());
        let dropped: Vec<&str> = plan.dropped.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(dropped, ["Use SQLite", "Fix refresh"]);
        assert!(
            plan.dropped[1].reason.contains("not opened"),
            "{:?}",
            plan.dropped
        );
    }

    #[test]
    fn capture_writes_line_decisions_to_the_line() {
        let (_dir, conn) = conn();
        open(&conn, "tj-line", json!({"title": "Auth", "kind": "line"}));
        open(
            &conn,
            "tj-task",
            json!({"title": "Fix refresh", "parent_id": "tj-line"}),
        );
        open(&conn, "tj-loose", json!({"title": "Loose"}));

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"id": "tj-task"}, "entries": [
                    decision("Keep tokens in memory", false),
                    decision("Every service uses one auth client", true)]},
                {"task": {"id": "tj-loose"}, "entries": [decision("Drop the cache", true)]}
            ]}),
        );

        assert_eq!(
            event(&plan, "Every service uses one auth client").task_id,
            "tj-line"
        );
        assert_eq!(event(&plan, "Keep tokens in memory").task_id, "tj-task");
        // Line entries come first, though the input listed the task's first.
        assert_eq!(plan.events[0].task_id, "tj-line");

        // A task outside any line has no line to write to.
        assert_eq!(plan.dropped.len(), 1, "{:?}", plan.dropped);
        assert_eq!(plan.dropped[0].text, "Drop the cache");
        assert!(
            plan.dropped[0].reason.contains("no line"),
            "{:?}",
            plan.dropped
        );
    }

    #[test]
    fn line_entries_do_not_bind_the_session() {
        let (_dir, conn) = conn();
        let plan = run(
            &conn,
            json!({"tasks": [{
                "task": {"new": {"title": "Fix refresh", "goal": "g",
                                 "line": {"new": {"title": "Auth", "goal": "lg"}}}},
                "entries": [decision("Every service uses one auth client", true)]
            }]}),
        );
        let line_id = plan.events[0].task_id.clone();
        let task_id = plan.events[1].task_id.clone();

        let on_line: Vec<&Event> = plan
            .events
            .iter()
            .filter(|e| e.task_id == line_id)
            .collect();
        assert_eq!(on_line.len(), 2, "the line's open and its decision");
        for e in on_line {
            assert!(e.meta.get("session_id").is_none(), "{}", e.meta);
        }

        apply(&conn, &plan.events);
        let state = crate::session_state::session_state(&conn, "p", Some("s1"), None).unwrap();
        assert_eq!(state.active.expect("an active task").task_id, task_id);
    }

    #[test]
    fn a_capture_keeps_the_users_quote_and_drops_only_a_quote_on_another_call() {
        let (_dir, conn) = conn();
        open(&conn, "tj-task", json!({"title": "T"}));
        let mut quoted = decision("One release for everything", false);
        quoted["quote"] = json!("all in one version");
        let mut agents = decision("Masks go in the writer", false);
        agents["decided_by"] = json!("agent");
        agents["quote"] = json!("put it in the writer");

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"}, "entries": [quoted, agents]}]}),
        );

        let kept = event(&plan, "One release for everything");
        assert_eq!(kept.meta["quote"], "all in one version");
        // A quote on the agent's call is no reason to lose the call.
        assert!(plan.dropped.is_empty(), "{:?}", plan.dropped);
        let agents = event(&plan, "Masks go in the writer");
        assert!(agents.meta.get("quote").is_none(), "{}", agents.meta);
    }

    #[test]
    fn stamping_a_plan_now_moves_it_to_the_write_and_keeps_its_order() {
        let at = |ts: &str| {
            let mut e = Event::new(
                "tj-t",
                EventType::Finding,
                Author::Agent,
                Source::Capture,
                "x".into(),
            );
            e.timestamp = ts.into();
            e
        };
        let mut events = [
            at("2026-01-01T00:00:00.000Z"),
            at("2026-01-01T00:00:00.005Z"),
        ];
        let before = chrono::Utc::now();

        stamp_now(&mut events);

        let parsed = events
            .iter()
            .map(|e| chrono::DateTime::parse_from_rfc3339(&e.timestamp).unwrap())
            .collect::<Vec<_>>();
        assert!(
            parsed[0] >= before - chrono::Duration::milliseconds(1),
            "{parsed:?}"
        );
        assert_eq!((parsed[1] - parsed[0]).num_milliseconds(), 5);
        assert!(
            events[1].timestamp.ends_with('Z'),
            "{}",
            events[1].timestamp
        );
    }

    #[test]
    fn incomplete_passport_is_dropped_with_a_reason() {
        let (_dir, conn) = conn();
        open(&conn, "tj-task", json!({"title": "T"}));

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"}, "entries": [
                {"type": "decision", "text": "Use SQLite", "why": "embedded", "decided_by": "user"},
                {"type": "rejection", "text": "No Postgres", "decided_by": "user", "grew_from": "g"},
                finding("WAL is on")
            ]}]}),
        );

        assert_eq!(types(&plan), [EventType::Finding]);
        let reasons: Vec<(&str, &str)> = plan
            .dropped
            .iter()
            .map(|d| (d.text.as_str(), d.reason.as_str()))
            .collect();
        assert_eq!(reasons.len(), 2, "{reasons:?}");
        assert_eq!(reasons[0].0, "Use SQLite");
        assert!(reasons[0].1.contains("grew_from"), "{reasons:?}");
        assert_eq!(reasons[1].0, "No Postgres");
        assert!(reasons[1].1.contains("why"), "{reasons:?}");
    }

    #[test]
    fn duplicates_are_dropped_ignoring_case_and_spacing() {
        let (_dir, conn) = conn();
        open(&conn, "tj-task", json!({"title": "T"}));
        write(
            &conn,
            "tj-task",
            EventType::Decision,
            "Решили  взять X",
            json!({}),
        );
        // A corrected entry is no longer part of the task: repeating it is new.
        write(&conn, "tj-task", EventType::Finding, "Old port", json!({}));
        let old = Event::new(
            "tj-task",
            EventType::Correction,
            Author::User,
            Source::Cli,
            "wrong".into(),
        );
        let old_id = conn
            .query_row(
                "SELECT event_id FROM events_index WHERE type = 'finding'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        apply(
            &conn,
            &[Event {
                corrects: Some(old_id),
                ..old
            }],
        );

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"}, "entries": [
                decision("решили взять x", false),
                finding(" Порт  8080 "),
                finding("порт 8080"),
                finding("Решили взять X"),
                finding("old port")
            ]}]}),
        );

        let texts: Vec<&str> = plan.events.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, [" Порт  8080 ", "Решили взять X", "old port"]);
        let dropped: Vec<&str> = plan.dropped.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(dropped, ["решили взять x", "порт 8080"]);
        assert!(
            plan.dropped.iter().all(|d| d.reason.contains("repeats")),
            "{:?}",
            plan.dropped
        );
    }

    #[test]
    fn two_groups_switch_the_session_task() {
        let (_dir, conn) = conn();
        open(&conn, "tj-a", json!({"title": "A"}));
        open(&conn, "tj-b", json!({"title": "B"}));

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"id": "tj-a"}, "entries": [finding("a found")]},
                {"task": {"id": "tj-b"}, "entries": [finding("b found")]},
                {"task": {"id": "tj-a"}, "entries": [], "checkpoint": null, "close": null}
            ]}),
        );
        assert_eq!(
            plan.current_task.as_deref(),
            Some("tj-b"),
            "an empty group does not switch"
        );

        apply(&conn, &plan.events);
        let state = crate::session_state::session_state(
            &conn,
            "p",
            Some("s1"),
            plan.current_task.as_deref(),
        )
        .unwrap();
        assert_eq!(state.active.unwrap().task_id, "tj-b");

        let unpinned = crate::session_state::session_state(&conn, "p", Some("s1"), None).unwrap();
        assert_eq!(unpinned.active.unwrap().task_id, "tj-b");
    }

    #[test]
    fn unknown_task_drops_the_group() {
        let (_dir, conn) = conn();
        open(&conn, "tj-real", json!({"title": "Real"}));
        open(&conn, "tj-done", json!({"title": "Done"}));
        write(&conn, "tj-done", EventType::Close, "shipped", json!({}));
        open(&conn, "tj-gone", json!({"title": "Gone", "kind": "line"}));
        write(&conn, "tj-gone", EventType::Close, "over", json!({}));

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"id": "tj-nope"}, "entries": [finding("lost 1")],
                 "checkpoint": {"now": "n", "next": "x"}},
                {"task": {"id": "tj-done"}, "entries": [finding("lost 2")]},
                {"task": {"id": "tj-real"}, "entries": [finding("kept")]},
                {"task": {"new": {"title": "Inside", "goal": "g", "line": {"id": "tj-real"}}},
                 "entries": [finding("lost 3")]},
                {"task": {"new": {"title": "Late", "goal": "g", "line": {"id": "tj-gone"}}},
                 "entries": [finding("lost 4")]},
                {"task": {"new": {"title": "Nowhere", "goal": "g", "line": {"id": "tj-x"}}},
                 "entries": [finding("lost 5")]}
            ]}),
        );

        assert_eq!(types(&plan), [EventType::Finding]);
        assert_eq!(plan.events[0].text, "kept");
        assert_eq!(plan.current_task.as_deref(), Some("tj-real"));

        let dropped: Vec<(&str, &str)> = plan
            .dropped
            .iter()
            .map(|d| (d.text.as_str(), d.reason.as_str()))
            .collect();
        assert_eq!(dropped.len(), 5, "{dropped:?}");
        assert_eq!(dropped[0].0, "tj-nope");
        assert!(dropped[0].1.contains("does not exist"), "{dropped:?}");
        assert!(dropped[1].1.contains("closed"), "{dropped:?}");
        assert_eq!(dropped[2].0, "Inside");
        assert!(dropped[2].1.contains("not a line"), "{dropped:?}");
        assert!(
            dropped[3].1.contains("line tj-gone is closed"),
            "{dropped:?}"
        );
        assert!(
            dropped[4].1.contains("line tj-x does not exist"),
            "{dropped:?}"
        );
    }

    #[test]
    fn a_group_on_a_line_writes_line_entries() {
        let (_dir, conn) = conn();
        open(&conn, "tj-line", json!({"title": "Auth", "kind": "line"}));
        open(
            &conn,
            "tj-task",
            json!({"title": "Fix refresh", "parent_id": "tj-line"}),
        );
        write(
            &conn,
            "tj-line",
            EventType::Finding,
            "Known  fact",
            json!({}),
        );

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"id": "tj-task"}, "entries": [finding("task work")]},
                {"task": {"id": "tj-line"},
                 "entries": [decision("One auth client", false), finding("known fact"),
                             {"type": "decision", "text": "No why", "decided_by": "user",
                              "grew_from": "g"}],
                 "checkpoint": {"now": "Line stopped", "next": "x"},
                 "close": {"outcome": "Line done"}}
            ]}),
        );

        assert_eq!(
            types(&plan),
            [EventType::Finding, EventType::Decision],
            "{:?}",
            plan.dropped
        );
        let on_line = event(&plan, "One auth client");
        assert_eq!(on_line.task_id, "tj-line");
        assert!(on_line.meta.get("session_id").is_none(), "{}", on_line.meta);
        assert_eq!(on_line.meta["source"]["session_id"], "s1");
        assert_eq!(
            plan.current_task.as_deref(),
            Some("tj-task"),
            "line entries do not move the session"
        );

        let dropped: Vec<(&str, &str)> = plan
            .dropped
            .iter()
            .map(|d| (d.text.as_str(), d.reason.as_str()))
            .collect();
        assert_eq!(dropped.len(), 4, "{dropped:?}");
        assert!(dropped[0].1.contains("repeats"), "{dropped:?}");
        assert!(dropped[1].1.contains("why"), "{dropped:?}");
        assert_eq!(dropped[2].0, "Line stopped");
        assert!(dropped[2].1.contains("checkpoint or close"), "{dropped:?}");
        assert_eq!(dropped[3].0, "Line done");
        assert!(dropped[3].1.contains("checkpoint or close"), "{dropped:?}");

        apply(&conn, &plan.events);
        assert_eq!(
            crate::db::task_status(&conn, "tj-line").unwrap().as_deref(),
            Some("open")
        );
    }

    #[test]
    fn a_group_that_writes_nothing_for_the_session_keeps_its_task() {
        let (_dir, conn) = conn();
        open(&conn, "tj-line", json!({"title": "Auth", "kind": "line"}));
        open(&conn, "tj-a", json!({"title": "A"}));
        open(&conn, "tj-b", json!({"title": "B", "parent_id": "tj-line"}));

        let plan = run(
            &conn,
            json!({"tasks": [
                {"task": {"id": "tj-a"}, "entries": [finding("A works")]},
                {"task": {"id": "tj-b"}, "entries": [decision("Line-wide call", true)]},
                {"task": {"id": "tj-b"}, "entries": [
                    {"type": "decision", "text": "No why", "decided_by": "user", "grew_from": "g"}]}
            ]}),
        );

        assert_eq!(types(&plan), [EventType::Finding, EventType::Decision]);
        assert_eq!(plan.current_task.as_deref(), Some("tj-a"));

        apply(&conn, &plan.events);
        let plain = crate::session_state::session_state(&conn, "p", Some("s1"), None).unwrap();
        assert_eq!(plain.active.unwrap().task_id, "tj-a");
    }

    #[test]
    fn a_database_error_on_the_line_lookup_fails_the_plan() {
        let (_dir, conn) = conn();
        conn.execute_batch("ALTER TABLE tasks RENAME TO tasks_gone")
            .unwrap();

        let input: CaptureInput = serde_json::from_value(json!({"tasks": [
            {"task": {"new": {"title": "T", "goal": "g", "line": {"id": "tj-line"}}}}
        ]}))
        .unwrap();

        assert!(plan(&conn, &ctx(), &input).is_err());
    }

    #[test]
    fn an_entry_with_a_field_of_the_wrong_type_is_dropped_alone() {
        let (_dir, conn) = conn();
        open(&conn, "tj-task", json!({"title": "T"}));

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"},
            "entries": [
                {"type": "finding", "text": "Files as one string", "files": "src/a.rs"},
                {"type": "finding", "text": 42},
                finding("all green")
            ]}]}),
        );

        assert_eq!(types(&plan), [EventType::Finding]);
        assert_eq!(plan.events[0].text, "all green");
        assert_eq!(plan.dropped.len(), 2, "{:?}", plan.dropped);
        assert_eq!(plan.dropped[0].text, "Files as one string");
        assert!(
            plan.dropped[0].reason.contains("wrong type"),
            "{:?}",
            plan.dropped
        );
        assert!(plan.dropped[1].text.contains("42"), "{:?}", plan.dropped);

        // The reason quotes the value: a secret in it is masked as in the text.
        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"},
                "entries": [{"type": "finding", "text": "Key", "files": "ghp_abcdefghijklmnopqrstuvwxyz0123456789"}]}]}),
        );
        assert!(
            !plan.dropped[0].reason.contains("ghp_"),
            "{:?}",
            plan.dropped
        );
    }

    #[test]
    fn close_closes_with_the_outcome() {
        let (_dir, conn) = conn();
        open(&conn, "tj-task", json!({"title": "T"}));

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"},
                "entries": [finding("all green")],
                "checkpoint": {"now": "Released", "next": "nothing"},
                "close": {"outcome": "Shipped in v0.33"}}]}),
        );

        assert_eq!(
            types(&plan),
            [EventType::Finding, EventType::Checkpoint, EventType::Close]
        );
        let close = &plan.events[2];
        assert_eq!(close.text, "Shipped in v0.33");
        assert_eq!(close.meta["outcome"], "Shipped in v0.33");
        assert_eq!(close.meta["session_id"], "s1");

        apply(&conn, &plan.events);
        assert_eq!(
            crate::db::task_status(&conn, "tj-task").unwrap().as_deref(),
            Some("closed")
        );
        let outcome: String = conn
            .query_row(
                "SELECT outcome FROM tasks WHERE task_id = 'tj-task'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outcome, "Shipped in v0.33");
    }

    #[test]
    fn checkpoint_is_written_last() {
        let (_dir, conn) = conn();
        let plan = run(
            &conn,
            json!({"tasks": [{
                "task": {"new": {"title": "Parser", "goal": "g",
                                 "line": {"new": {"title": "Capture", "goal": "lg"}}}},
                "checkpoint": {"now": "Parser done", "next": "Wire the CLI"},
                "entries": [finding("The input is one JSON object"),
                            decision("Captures write through one lock", true)]
            }]}),
        );

        assert_eq!(
            types(&plan),
            [
                EventType::Open,
                EventType::Open,
                EventType::Decision,
                EventType::Finding,
                EventType::Checkpoint
            ]
        );
        let task_id = &plan.events[1].task_id;
        let last = plan.events.last().unwrap();
        assert_eq!(&last.task_id, task_id);
        assert_eq!(last.text, "Parser done");
        assert_eq!(last.meta["next"], "Wire the CLI");
        assert_eq!(last.meta["session_id"], "s1");
    }

    #[test]
    fn entries_capture_does_not_accept_are_dropped_with_a_reason() {
        let (_dir, conn) = conn();
        open(&conn, "tj-task", json!({"title": "T"}));
        write(&conn, "tj-task", EventType::Decision, "Old call", json!({}));
        let old_id = conn
            .query_row(
                "SELECT event_id FROM events_index WHERE type = 'decision'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap();

        let mut replaces = decision("New call", false);
        replaces["supersedes"] = json!(old_id);
        let mut dangling = decision("Dangling call", false);
        dangling["supersedes"] = json!("01NOPE");

        let plan = run(
            &conn,
            json!({"tasks": [{"task": {"id": "tj-task"}, "entries": [
                {"type": "hypothesis", "text": "maybe"},
                {"type": "correction", "text": "fix"},
                {"type": "checkpoint", "text": "here"},
                {"type": "finding", "text": "  "},
                {"type": "finding", "text": "with options",
                 "alternatives": [{"option": "a", "chosen": true, "rationale": "r"}]},
                {"type": "finding", "text": "by a robot", "decided_by": "robot"},
                dangling,
                replaces
            ]}]}),
        );

        assert_eq!(types(&plan), [EventType::Decision]);
        assert_eq!(plan.events[0].supersedes.as_deref(), Some(old_id.as_str()));
        let reasons: Vec<&str> = plan.dropped.iter().map(|d| d.reason.as_str()).collect();
        assert_eq!(reasons.len(), 7, "{reasons:?}");
        assert!(reasons[0].contains("`hypothesis`"), "{reasons:?}");
        assert!(reasons[1].contains("`correction`"), "{reasons:?}");
        assert!(reasons[2].contains("`checkpoint`"), "{reasons:?}");
        assert!(reasons[3].contains("text"), "{reasons:?}");
        assert!(
            reasons[4].contains("alternatives") && reasons[4].contains("decision"),
            "{reasons:?}"
        );
        assert!(reasons[5].contains("decided_by"), "{reasons:?}");
        assert!(reasons[6].contains("01NOPE"), "{reasons:?}");
    }
}
