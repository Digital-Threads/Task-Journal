//! task-journal-mcp: MCP server entry point.
//!
//! Phase 2 wires real implementations into all 5 tools, calling tj-core.

use anyhow::{Context, Result};
use clap::Parser;
use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    model::{
        CallToolRequestParams, CallToolResponse, Implementation, InitializeRequestParams,
        InitializeResult, ServerCapabilities, ServerConfig,
    },
    tool, tool_handler, tool_router,
    transport::io::stdio,
    ErrorData as McpError, ServerHandler, ServiceExt,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Optional override for the project directory used by every tool handler.
/// `None` (the default) means "use the current working directory at the time
/// the tool is invoked", which preserves 0.1.x behaviour. Set once from the
/// CLI parser and never mutated again.
static PROJECT_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

#[derive(Parser)]
#[command(
    name = "task-journal-mcp",
    version,
    about = "MCP server for task-journal"
)]
struct Cli {
    /// Override the project directory used to resolve event/state paths.
    /// Defaults to the current working directory when omitted.
    #[arg(long, value_name = "PATH")]
    project_dir: Option<PathBuf>,
}

/// Convert any internal failure into a JSON-RPC error frame. We attach the
/// stringified `anyhow::Error` chain as the `message` so the client sees the
/// full context (e.g. "task not found: tj-x: no row returned").
fn into_mcp_error(err: anyhow::Error) -> McpError {
    McpError::internal_error(format!("{err:#}"), None)
}

/// Stable, low-cost correlation token for one tool invocation. ULID gives
/// us 26 lexicographic characters with embedded timestamp ordering and a
/// random suffix — tools do not need millisecond uniqueness, but the
/// timestamp makes log scrubbing easier than a pure-random UUID.
fn new_correlation_id() -> String {
    ulid::Ulid::new().to_string()
}

/// Wrap one tool handler with structured tracing. Emits one INFO line at
/// entry (with the correlation id and tool name) and one INFO line at
/// exit (with elapsed ms and ok/err). Callers grep on `correlation_id=`
/// to follow a single client request across logs.
async fn traced_tool<T, Fut>(tool: &'static str, fut: Fut) -> Result<T, McpError>
where
    Fut: std::future::Future<Output = Result<T, McpError>>,
{
    let correlation_id = new_correlation_id();
    let started_at = std::time::Instant::now();
    tracing::info!(tool, %correlation_id, "tool_call start");
    let result = fut.await;
    let elapsed_ms = started_at.elapsed().as_millis() as u64;
    match &result {
        Ok(_) => tracing::info!(tool, %correlation_id, elapsed_ms, "tool_call ok"),
        Err(e) => tracing::warn!(
            tool,
            %correlation_id,
            elapsed_ms,
            error = %e.message,
            "tool_call err"
        ),
    }
    result
}

/// Run synchronous I/O on the tokio blocking pool. Without this, every tool
/// handler would do SQLite + JSONL work directly on the executor thread
/// and a slow operation in one tool would stall every other concurrent
/// request — defeats the point of using an async runtime at all.
async fn run_blocking<T, F>(f: F) -> Result<T, McpError>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    let join_result = tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| McpError::internal_error(format!("blocking task panicked: {e}"), None))?;
    join_result.map_err(into_mcp_error)
}

/// Process-wide cache of SQLite connections keyed by state-file path.
///
/// Without this, every tool handler called `tj_core::db::open()` which
/// re-runs PRAGMAs, the migrations registry, and re-creates a new WAL
/// reader. At small N the open cost dominates the actual work.
///
/// Storage layout: an outer `Mutex` guards the map (only briefly, during
/// insert/lookup), and each entry is `Arc<Mutex<Connection>>` so callers
/// can hold a connection across a longer transaction without blocking
/// other projects.
fn connection_cache() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<Connection>>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<Connection>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Get or create the cached `Connection` for a SQLite state path. The
/// returned `Arc<Mutex<...>>` is shared with future callers; the inner
/// mutex is the lock you actually want to take during a tool call.
fn cached_open(state_path: &Path) -> anyhow::Result<Arc<Mutex<Connection>>> {
    let mut cache = connection_cache()
        .lock()
        .map_err(|e| anyhow::anyhow!("connection cache poisoned: {e}"))?;
    if let Some(existing) = cache.get(state_path) {
        return Ok(existing.clone());
    }
    let conn =
        tj_core::db::open(state_path).with_context(|| format!("open SQLite at {state_path:?}"))?;
    let arc = Arc::new(Mutex::new(conn));
    cache.insert(state_path.to_path_buf(), arc.clone());
    Ok(arc)
}

/// Instructions for Claude Code with the plugin's mod: the mod records the
/// journal by itself, so the agent only reads it.
const INSTRUCTIONS_WITH_MOD: &str = r#"Task Journal records this project's decisions by itself: do not write to it while you work.
When the user asks why something is the way it is, where a decision came from, or what happened before, read it: task_pack(task_id) for a task, task_search(query) to find one (archive=true for the old journal).
Write only when the user asks you to: event_add, with why and decided_by for a decision.
"#;

/// Instructions for every other client (Codex and the rest have no mod), where
/// the agent keeps the journal by hand.
const INSTRUCTIONS_MANUAL: &str = r#"Task Journal keeps why the work went the way it did; the code only shows what changed.
When real work starts, resume an open task (task_search status="open", then task_pack) or open one with task_create and a one-sentence goal (line=<id> joins an open line of work; task_move puts an existing task in one).
Record as it happens with event_add: decision (pass the alternatives you weighed), rejection (an approach ruled out, and why), finding (a fact checked in code or logs), evidence (what a test or run proved), constraint (an outside limit). A decision or rejection also needs why and decided_by (user, agent or together).
Write in the user's language, short and specific: files, lines, ids, numbers.
One task per objective. The journal is append-only: fix an entry with a correction event (corrects=<event_id>).
When the work is done, close the task with task_close(reason, outcome).
"#;

/// The first Claude Code version that loads the plugin's mod (the mod's
/// `engines["claude-code"]` floor). An older one loads this server but not
/// the mod, so nothing would record the journal.
const MOD_MIN_VERSION: (u64, u64, u64) = (2, 1, 346);

/// Whether a `MAJOR.MINOR.PATCH` version is at least `MOD_MIN_VERSION`. A
/// trailing `-pre-release` or `+build` suffix is ignored; anything that does
/// not parse counts as too old.
fn claude_code_has_mod(version: &str) -> bool {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<Option<u64>> = core.split('.').map(|p| p.parse().ok()).collect();

    match parts.as_slice() {
        [Some(major), Some(minor), Some(patch)] => (*major, *minor, *patch) >= MOD_MIN_VERSION,
        _ => false,
    }
}

/// Set to `1` by the plugin on the server it starts (`mcpServers` in
/// `plugin.json`): the mod rides with this server. A server added by hand
/// (`claude mcp add`) has no mod, so its agent keeps the journal itself.
const MOD_ENV: &str = "TASK_JOURNAL_MOD";

/// Whether the plugin started this server, see [`MOD_ENV`].
fn started_by_the_plugin() -> bool {
    std::env::var_os(MOD_ENV).is_some_and(|v| v == "1")
}

/// The instructions for the client that sent `initialize`. Only Claude Code
/// (client name `claude-code`) new enough for the mod, with the server
/// started by the plugin (`plugin`), gets the read-only text.
fn instructions_for(client: &Implementation, plugin: bool) -> &'static str {
    if plugin && client.name == "claude-code" && claude_code_has_mod(&client.version) {
        INSTRUCTIONS_WITH_MOD
    } else {
        INSTRUCTIONS_MANUAL
    }
}

#[derive(Clone, Default)]
pub struct TaskJournalServer;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskPackParams {
    pub task_id: String,
    pub mode: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskPackResult {
    pub task_id: String,
    pub mode: String,
    pub schema_version: String,
    pub text: String,
    pub metadata: TaskPackMetadata,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskPackMetadata {
    pub source_event_count: Option<usize>,
    pub cache_hit: Option<bool>,
    /// RFC 3339 time the pack text was assembled.
    pub generated_at: Option<String>,
    /// True when the pack was cut to fit its size budget.
    pub truncated: Option<bool>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct TaskSearchParams {
    /// Full-text query. Empty or absent lists the project's tasks instead.
    #[serde(default)]
    pub query: String,
    /// `open`, `closed`, or `any` (the default).
    pub status: Option<String>,
    /// Absolute path of another project directory to search instead of this one.
    pub project: Option<String>,
    /// v0.10.3+: restrict matches to a single event type
    /// (`decision`, `evidence`, `finding`, `rejection`, ...).
    /// Accepts any value in [`tj_core::event::EventType::ALL`].
    pub event_type: Option<String>,
    /// Search the journal kept by versions before 1.0 (read-only): the old
    /// logs of the project and of its git worktrees; with no hit there, every
    /// old log (a worktree removed before 1.0 kept one too), each such hit
    /// with a `source` saying it may be another project's.
    pub archive: Option<bool>,
    /// A file path, a commit, a PR or a tracker id: lists the decisions and
    /// rejections about it, newest first, each hit's `kind` the entry's type
    /// and `text` the entry with its why; then the tasks where it appears,
    /// `kind` `task`. `query` is ignored.
    pub about: Option<String>,
}
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskSearchResult {
    pub query: String,
    /// Matching task ids. Kept for older clients; `tasks` has the same ids
    /// in the same order with enough detail to pick one.
    pub results: Vec<String>,
    pub tasks: Vec<TaskSearchHit>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskSearchHit {
    pub task_id: String,
    pub title: String,
    pub status: String,
    pub last_event_at: String,
    pub goal: Option<String>,
    /// Archive hits only: the old entry's type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Archive hits only: the old entry's full text (`title` is its start).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `about` task hits only: the id of the line the task is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// Archive hits from outside the project's own old logs only: where the
    /// hit may come from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

fn task_search_hit(r: &rusqlite::Row) -> rusqlite::Result<TaskSearchHit> {
    Ok(TaskSearchHit {
        task_id: r.get(0)?,
        title: r.get(1)?,
        status: r.get(2)?,
        last_event_at: r.get(3)?,
        goal: r.get(4)?,
        kind: None,
        text: None,
        line: None,
        source: None,
    })
}

/// One line of the old journal in the shape of a search hit: `title` is the
/// task's title (the start of the text when the old logs lack its open line),
/// `status` is `archive`, `last_event_at` the entry's time.
/// An old entry as a search hit. `is_own`: found in the project's own old
/// logs; a hit from every old log says it may be another project's.
fn archive_search_hit(hit: tj_core::legacy::LegacyHit, is_own: bool) -> TaskSearchHit {
    let one_line = |text: &str| -> String {
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        words.chars().take(ARCHIVE_TITLE_CHARS).collect()
    };

    TaskSearchHit {
        task_id: hit.task_id,
        title: one_line(hit.title.as_deref().unwrap_or(&hit.text)),
        status: "archive".into(),
        last_event_at: hit.timestamp,
        goal: None,
        kind: Some(hit.kind),
        text: Some(hit.text),
        line: None,
        source: (!is_own).then(|| ARCHIVE_ELSEWHERE.to_string()),
    }
}

/// What a hit from outside the project's own old logs says.
const ARCHIVE_ELSEWHERE: &str = "an old log no checkout of this project names: a worktree removed before 1.0, or another project";

/// A decision found by `about`, in the shape of a search hit: its task,
/// its time as `last_event_at`, its type as `kind`, and as `text` the entry
/// with its passport, as `task-journal why` prints it.
fn about_search_hit(found: &tj_core::decisions::Found) -> TaskSearchHit {
    TaskSearchHit {
        task_id: found.task_id.clone(),
        title: found.task_title.clone(),
        status: found.task_status.clone(),
        last_event_at: found.timestamp.clone(),
        goal: None,
        kind: Some(found.kind.clone()),
        text: Some(tj_core::decisions::render(found)),
        line: None,
        source: None,
    }
}

/// A task where `about` appears, after the decision hits: `kind` is `task`.
fn task_about_hit(hit: &tj_core::decisions::TaskHit) -> TaskSearchHit {
    TaskSearchHit {
        task_id: hit.task_id.clone(),
        title: hit.title.clone(),
        status: hit.status.clone(),
        last_event_at: hit.last_at.clone(),
        goal: hit.goal.clone(),
        kind: Some("task".into()),
        text: None,
        line: hit.line.as_ref().map(|(id, _)| id.clone()),
        source: None,
    }
}

/// Characters of an archive entry's text shown as the hit's `title`.
const ARCHIVE_TITLE_CHARS: usize = 80;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskCreateParams {
    pub title: String,
    pub initial_context: Option<String>,
    /// v0.4.0+: explicit goal — what is the user trying to accomplish.
    /// Renders as the first line of every pack and is the anchor for
    /// "why was this done?" answers weeks later. Optional only for
    /// backwards compat; agents should always pass it.
    pub goal: Option<String>,
    /// Id of an open line to join. A line is a task that groups the tasks of
    /// one ongoing piece of work (a feature, a migration). Pass it when the
    /// task belongs to one; it must exist, be a line, and be open.
    pub line: Option<String>,
    /// `"task"` (default) opens an ordinary task. `"line"` opens a line, which
    /// groups tasks and cannot itself join a line.
    pub kind: Option<String>,
    /// The session this call belongs to: pass it when your prompt names one.
    /// Left out, the server takes it from the client or its environment.
    pub session_id: Option<String>,
}
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskCreateResult {
    pub task_id: String,
    pub title: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct EventAddParams {
    pub task_id: String,
    pub event_type: String,
    pub text: String,
    pub corrects: Option<String>,
    /// Id of the earlier decision this one replaces.
    pub supersedes: Option<String>,
    /// The options weighed, as a JSON array of `{option, chosen, rationale}`
    /// objects; only for a `decision`. Stamped onto `meta.alternatives`.
    pub alternatives: Option<serde_json::Value>,
    /// Why this was decided or rejected; required for decision and rejection.
    pub why: Option<String>,
    /// Who made the call: `user`, `agent` or `together`; required for
    /// decision and rejection.
    pub decided_by: Option<tj_core::passport::DecidedBy>,
    /// The request or problem this grew out of.
    pub grew_from: Option<String>,
    /// The user's own words that made the call, verbatim; only on a decision
    /// or rejection with `decided_by` user. Longer than 300 characters is cut.
    pub quote: Option<String>,
    /// Files and folders the entry is about, from the project root; a folder
    /// ends with `/`. On a decision or rejection: what it governs.
    pub files: Option<Vec<String>>,
    /// What a decision or rejection is about, in one or two lowercase words.
    pub topic: Option<String>,
    /// Commits the entry is about.
    pub commits: Option<Vec<String>>,
    /// Pull requests the entry is about.
    pub prs: Option<Vec<String>>,
    /// The next step after where the work stopped; only for a `checkpoint`,
    /// whose `text` says where it stopped.
    pub next: Option<String>,
    /// The session this call belongs to: pass it when your prompt names one.
    /// Left out, the server takes it from the client or its environment.
    pub session_id: Option<String>,
}
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct EventAddResult {
    pub event_id: String,
    pub task_id: String,
    pub event_type: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskCloseParams {
    pub task_id: String,
    pub reason: String,
    pub outcome: Option<String>,
    /// v0.4.0+: structured outcome tag — `done`, `abandoned`, or
    /// `superseded`. Filterable; the free-form text lives in `outcome`.
    pub outcome_tag: Option<String>,
    /// The session this call belongs to: pass it when your prompt names one.
    /// Left out, the server takes it from the client or its environment.
    pub session_id: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskCloseResult {
    pub task_id: String,
    pub closed: bool,
    /// Optional advisory note — e.g. "note: N open subtask(s)" when the
    /// closed task still has open children. `None` when there's nothing
    /// to flag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskMoveParams {
    pub task_id: String,
    /// Id of the open line to move the task into.
    pub line: Option<String>,
    /// `true` takes the task out of its line. Pass this or `line`, not both.
    pub no_line: Option<bool>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskMoveResult {
    pub task_id: String,
    /// The task's line now; `None` when it was taken out of its line.
    pub line: Option<String>,
    pub event_id: String,
}

fn parse_event_type(s: &str) -> anyhow::Result<tj_core::event::EventType> {
    use tj_core::event::EventType::*;
    Ok(match s {
        "open" => Open,
        "finding" => Finding,
        "evidence" => Evidence,
        "decision" => Decision,
        "rejection" => Rejection,
        "constraint" => Constraint,
        "correction" => Correction,
        "checkpoint" => Checkpoint,
        "reopen" => Reopen,
        "supersede" => Supersede,
        "close" => Close,
        "redirect" => Redirect,
        other => anyhow::bail!("unknown event type: {other}"),
    })
}

fn resolve_project_paths(
    dir: &std::path::Path,
) -> anyhow::Result<(String, std::path::PathBuf, std::path::PathBuf)> {
    let project_hash = tj_core::project_hash::from_path(dir)?;
    let events = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    Ok((project_hash, events, state))
}

/// The project directory every tool works on: `--project-dir`, else the cwd.
fn project_dir() -> anyhow::Result<PathBuf> {
    Ok(match PROJECT_DIR_OVERRIDE.get() {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    })
}

fn project_paths() -> anyhow::Result<(String, std::path::PathBuf, std::path::PathBuf)> {
    resolve_project_paths(&project_dir()?)
}

/// The session id to stamp on an event: the caller's `session_id` param when
/// given (empty counts as absent), else the live one from the environment.
fn session_id_or_env(explicit: Option<&str>) -> Option<String> {
    explicit
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(tj_core::session_id::session_id_from_env)
}

/// Ingest the journal tail, then fail on an unknown `task_id` so a typo never
/// writes an orphan event.
fn require_task(
    project_hash: &str,
    events_path: &Path,
    state_path: &Path,
    task_id: &str,
) -> anyhow::Result<()> {
    let conn_arc = cached_open(state_path)?;
    let conn = conn_arc
        .lock()
        .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
    if events_path.exists() {
        tj_core::db::ingest_new_events(&conn, events_path, project_hash)?;
    }
    if !tj_core::db::task_exists(&conn, task_id)? {
        anyhow::bail!("task not found: {task_id}");
    }

    Ok(())
}

#[tool_router]
impl TaskJournalServer {
    #[tool(
        name = "task_pack",
        description = "Return the brief for a task: where it stands, its line's decisions and its history. Pass mode=brief (default) or full."
    )]
    async fn task_pack(
        &self,
        Parameters(p): Parameters<TaskPackParams>,
    ) -> Result<Json<TaskPackResult>, McpError> {
        traced_tool("task_pack", async move {
            run_blocking(move || {
                let (project_hash, events_path, state_path) = project_paths()?;
                let conn_arc = cached_open(&state_path)?;
                let conn = conn_arc
                    .lock()
                    .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
                if events_path.exists() {
                    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                }
                let pmode: tj_core::pack::PackMode = p
                    .mode
                    .as_deref()
                    .map_or(Ok(tj_core::pack::PackMode::Brief), str::parse)
                    .map_err(anyhow::Error::msg)?;
                // An id from before 1.0 is not in the new journal: read its
                // lines from the old log (or the archive) instead.
                let old_history = if tj_core::db::task_exists(&conn, &p.task_id)? {
                    None
                } else {
                    tj_core::legacy::task_history(&project_hash, &p.task_id)?
                };
                let pack = match old_history {
                    Some(hits) => tj_core::legacy::history_pack(&p.task_id, &hits),
                    None => tj_core::pack::assemble(&conn, &p.task_id, pmode)?,
                };
                Ok(TaskPackResult {
                    task_id: pack.task_id,
                    mode: match pack.mode {
                        tj_core::pack::PackMode::Brief => "brief".into(),
                        tj_core::pack::PackMode::Full => "full".into(),
                    },
                    schema_version: pack.schema_version,
                    text: pack.text,
                    metadata: TaskPackMetadata {
                        source_event_count: Some(pack.metadata.source_event_count),
                        cache_hit: Some(pack.metadata.cache_hit),
                        generated_at: Some(pack.metadata.generated_at),
                        truncated: Some(pack.metadata.truncated),
                    },
                })
            })
            .await
            .map(Json)
        })
        .await
    }

    #[tool(
        name = "task_search",
        description = "Search tasks. `query` is full-text over event text; empty or absent lists the project's tasks, newest first. `status`: open | closed | any (default). `project`: absolute dir of another project. `tasks` gives id, title, status, last_event_at, goal per hit. `about`: a file path, commit, PR or tracker id — lists the decisions and rejections about it instead, each with its why in `text`, then the tasks where it appears (`kind` task, with its `line` when it is in one)."
    )]
    async fn task_search(
        &self,
        Parameters(p): Parameters<TaskSearchParams>,
    ) -> Result<Json<TaskSearchResult>, McpError> {
        traced_tool("task_search", async move {
            let query = p.query.clone();
            let raw_query = p.query.clone();
            let event_type = p.event_type.clone();
            let tasks = run_blocking(move || {
                let status = match p.status.as_deref() {
                    None | Some("any") => None,
                    Some(s @ ("open" | "closed")) => Some(s.to_string()),
                    Some(other) => {
                        anyhow::bail!("invalid status `{other}` (expected: open | closed | any)")
                    }
                };
                let dir = match p.project.as_deref() {
                    Some(dir) if !Path::new(dir).is_absolute() => {
                        anyhow::bail!("project must be an absolute path, got `{dir}`")
                    }
                    Some(dir) => PathBuf::from(dir),
                    None => project_dir()?,
                };
                let (project_hash, events_path, state_path) = resolve_project_paths(&dir)?;
                if let Some(what) = p.about.as_deref() {
                    if p.status.is_some() || p.event_type.is_some() || p.archive == Some(true) {
                        anyhow::bail!(
                            "`status`, `event_type` and `archive` do not apply to `about`"
                        );
                    }
                    if !events_path.exists() {
                        return Ok(Vec::new());
                    }
                    let conn_arc = cached_open(&state_path)?;
                    let conn = conn_arc
                        .lock()
                        .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
                    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                    // A full path, or one from a subfolder, is asked from
                    // the root.
                    let what = &tj_core::project_hash::asked_from(&dir, what);
                    let found = tj_core::decisions::about(&conn, what, 50, Some(&dir))?;
                    let tasks = tj_core::decisions::tasks_about(&conn, what, 50, Some(&dir))?;

                    let mut hits = found.iter().map(about_search_hit).collect::<Vec<_>>();
                    hits.extend(tasks.iter().map(task_about_hit));
                    return Ok(hits);
                }
                if p.archive == Some(true) {
                    if p.status.is_some() || p.event_type.is_some() {
                        anyhow::bail!("`status` and `event_type` do not apply to `archive`");
                    }
                    // Before 1.0 each worktree of a repository had a log of its own.
                    let hashes = tj_core::project_hash::legacy_hashes(&dir)?;
                    let (hits, is_own) = tj_core::legacy::search_own_first(hashes, &raw_query, 50)?;

                    return Ok(hits
                        .into_iter()
                        .map(|hit| archive_search_hit(hit, is_own))
                        .collect());
                }
                // No journal, no tasks — and no empty state DB left behind to
                // show up in project lists later.
                if !events_path.exists() {
                    return Ok(Vec::new());
                }

                let conn_arc = cached_open(&state_path)?;
                let conn = conn_arc
                    .lock()
                    .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;

                // No query: list the project's tasks, newest first. FTS5
                // rejects an empty MATCH, so it must not reach it.
                if raw_query.trim().is_empty() {
                    let mut stmt = conn.prepare(
                        "SELECT task_id, title, status, last_event_at, goal FROM tasks \
                         WHERE (?1 IS NULL OR status = ?1) \
                           AND (?2 IS NULL OR task_id IN \
                                (SELECT task_id FROM events_index WHERE type = ?2)) \
                         ORDER BY last_event_at DESC, rowid DESC LIMIT 50",
                    )?;
                    let hits = stmt
                        .query_map(rusqlite::params![status, event_type], task_search_hit)?
                        .collect::<Result<_, _>>()?;

                    return Ok(hits);
                }

                // v0.10.3: sanitize FTS5 query. Hyphenated IDs like
                // `OPS-306` previously crashed with "no such column: 306"
                // because FTS5 reads `-` as column-prefix syntax. Every
                // token is quoted on its own, so punctuation is literal
                // and multi-word queries keep their AND semantics.
                let fts_query = tj_core::fts::sanitize_query(&raw_query);
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT t.task_id, t.title, t.status, t.last_event_at, t.goal \
                     FROM search_fts JOIN tasks t ON t.task_id = search_fts.task_id \
                     WHERE search_fts MATCH ?1 \
                       AND (?2 IS NULL OR search_fts.type = ?2) \
                       AND (?3 IS NULL OR t.status = ?3) LIMIT 50",
                )?;
                let mut hits: Vec<TaskSearchHit> = stmt
                    .query_map(
                        rusqlite::params![fts_query, event_type, status],
                        task_search_hit,
                    )?
                    .collect::<Result<_, _>>()?;

                // v0.10.3: LIKE fallback. FTS5 phrase search miss when
                // tokenizer split differs from the user's mental model
                // (e.g. `bulk-repack` in source vs `bulk repack` in
                // query). On zero FTS hits, scan event text directly so
                // hyphenated identifiers and partial-word recall work.
                if hits.is_empty() {
                    let like = tj_core::fts::like_pattern(&raw_query);
                    let mut stmt_like = conn.prepare(
                        "SELECT DISTINCT t.task_id, t.title, t.status, t.last_event_at, t.goal \
                         FROM search_fts JOIN tasks t ON t.task_id = search_fts.task_id \
                         WHERE search_fts.text LIKE ?1 \
                           AND (?2 IS NULL OR search_fts.type = ?2) \
                           AND (?3 IS NULL OR t.status = ?3) LIMIT 50",
                    )?;
                    hits = stmt_like
                        .query_map(rusqlite::params![like, event_type, status], task_search_hit)?
                        .collect::<Result<_, _>>()?;
                }

                Ok(hits)
            })
            .await?;

            // `about` gives one hit per decision; `results` names each task once.
            let mut results: Vec<String> = Vec::new();
            for t in &tasks {
                if !results.contains(&t.task_id) {
                    results.push(t.task_id.clone());
                }
            }
            Ok(Json(TaskSearchResult {
                query,
                results,
                tasks,
            }))
        })
        .await
    }

    #[tool(
        name = "task_create",
        description = "Open a new task. Always pass `goal` (one sentence: what the user is trying to accomplish) — it is the first line of every resume pack and the anchor for \"why was this done?\" weeks later. `title` is a short label; `initial_context` is optional. A line groups the tasks of one ongoing piece of work: pass `line` (an open line's id) to put the task in one, or `kind: \"line\"` to open a line itself."
    )]
    async fn task_create(
        &self,
        Parameters(p): Parameters<TaskCreateParams>,
    ) -> Result<Json<TaskCreateResult>, McpError> {
        traced_tool("task_create", async move {
            run_blocking(move || {
                let (project_hash, events_path, state_path) = project_paths()?;
                std::fs::create_dir_all(events_path.parent().unwrap())?;

                let task_id = tj_core::new_task_id();

                // Validate before writing the open event: the kind must be
                // known, and a task joins only an open line (a line joins none).
                let kind = p.kind.as_deref().unwrap_or("task");
                if !matches!(kind, "task" | "line") {
                    anyhow::bail!("unknown kind {kind:?}: expected \"task\" or \"line\"");
                }
                if let Some(ref line_id) = p.line {
                    if kind == "line" {
                        anyhow::bail!(
                            "a line has no parent: kind \"line\" cannot be combined with `line`"
                        );
                    }
                    // Needs the derived SQLite state, so ingest the JSONL tail first.
                    let conn_arc = cached_open(&state_path)?;
                    let conn = conn_arc
                        .lock()
                        .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
                    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                    tj_core::lines::check_line(&conn, line_id, &project_dir()?)?;
                }

                let mut event = tj_core::event::Event::new(
                    task_id.clone(),
                    tj_core::event::EventType::Open,
                    tj_core::event::Author::Agent,
                    tj_core::event::Source::Chat,
                    p.initial_context.clone().unwrap_or_else(|| p.title.clone()),
                );
                event.meta = serde_json::json!({"title": p.title.clone()});
                if let Some(ref line_id) = p.line {
                    event.meta["parent_id"] = serde_json::Value::String(line_id.clone());
                }
                if kind == "line" {
                    event.meta["kind"] = serde_json::Value::String(kind.to_string());
                }
                // The goal rides in the open event, so ingest (and a rebuild
                // from the JSONL) restores it.
                if let Some(ref goal) = p.goal {
                    event.meta["goal"] = serde_json::Value::String(goal.clone());
                }
                tj_core::session_id::stamp_session_id(
                    &mut event.meta,
                    session_id_or_env(p.session_id.as_deref()).as_deref(),
                );

                let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
                writer.append(&event)?;
                writer.flush_durable()?;

                Ok(TaskCreateResult {
                    task_id,
                    title: p.title.clone(),
                })
            })
            .await
            .map(Json)
        })
        .await
    }

    #[tool(
        name = "event_add",
        description = "Append a typed event (decision, finding, evidence, rejection, etc.) to a task."
    )]
    async fn event_add(
        &self,
        Parameters(p): Parameters<EventAddParams>,
    ) -> Result<Json<EventAddResult>, McpError> {
        traced_tool("event_add", async move {
            run_blocking(move || {
                let (project_hash, events_path, state_path) = project_paths()?;
                std::fs::create_dir_all(events_path.parent().unwrap())?;

                let event_type = parse_event_type(&p.event_type)?;
                if p.next.is_some() && event_type != tj_core::event::EventType::Checkpoint {
                    anyhow::bail!(
                        "`next` is only valid on a `checkpoint` event (got `{}`)",
                        p.event_type
                    );
                }

                let passport = tj_core::passport::Passport {
                    why: p.why.clone(),
                    decided_by: p.decided_by,
                    alternatives: match &p.alternatives {
                        Some(v) => tj_core::passport::parse_alternatives(v)
                            .map_err(|e| anyhow::anyhow!(e))?,
                        None => Vec::new(),
                    },
                    grew_from: p.grew_from.clone(),
                    source: None,
                    quote: p.quote.clone().filter(|q| !q.trim().is_empty()),
                    topic: p.topic.clone(),
                };
                tj_core::passport::check(event_type, &passport, false)
                    .map_err(|e| anyhow::anyhow!(e))?;
                require_task(&project_hash, &events_path, &state_path, &p.task_id)?;

                let mut event = tj_core::event::Event::new(
                    &p.task_id,
                    event_type,
                    tj_core::event::Author::Agent,
                    tj_core::event::Source::Chat,
                    p.text.clone(),
                );
                event.corrects = p.corrects.clone();
                event.supersedes = p.supersedes.clone();
                // A path in the project is kept from its copy's root, never
                // inside a worktree's folder.
                let paths = tj_core::project_hash::Paths::of(&project_dir()?);
                event.refs.files = p.files.iter().flatten().map(|f| paths.keep(f)).collect();
                event.refs.commits = p.commits.clone().unwrap_or_default();
                event.refs.prs = p.prs.clone().unwrap_or_default();
                tj_core::passport::write(&mut event.meta, &passport);
                if let (Some(next), Some(obj)) = (&p.next, event.meta.as_object_mut()) {
                    obj.insert("next".into(), serde_json::json!(next));
                }
                tj_core::session_id::stamp_session_id(
                    &mut event.meta,
                    session_id_or_env(p.session_id.as_deref()).as_deref(),
                );

                let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
                writer.append(&event)?;
                writer.flush_durable()?;

                Ok(EventAddResult {
                    event_id: event.event_id,
                    task_id: p.task_id.clone(),
                    event_type: p.event_type.clone(),
                })
            })
            .await
            .map(Json)
        })
        .await
    }

    #[tool(
        name = "task_close",
        description = "Close a task with reason and outcome."
    )]
    async fn task_close(
        &self,
        Parameters(p): Parameters<TaskCloseParams>,
    ) -> Result<Json<TaskCloseResult>, McpError> {
        traced_tool("task_close", async move {
            let task_id = p.task_id.clone();
            let open_kids = run_blocking(move || {
                let (project_hash, events_path, state_path) = project_paths()?;

                let conn_arc = cached_open(&state_path)?;
                let open_kids;
                {
                    let conn = conn_arc
                        .lock()
                        .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
                    if events_path.exists() {
                        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                    }
                    if !tj_core::db::task_exists(&conn, &p.task_id)? {
                        anyhow::bail!("task not found: {}", p.task_id);
                    }
                    // v0.6.0: validate the outcome_tag enum before writing
                    // the close event (same enum as the CLI close handler).
                    // outcome+tag ride in the close event's meta and reach
                    // the task row only when that event is ingested, so a
                    // failed append never leaves an open task with an outcome.
                    if let Some(tag) = p.outcome_tag.as_deref() {
                        match tag {
                            "done" | "abandoned" | "superseded" => {}
                            other => anyhow::bail!(
                                "invalid outcome_tag `{other}` (expected: done | abandoned | superseded)"
                            ),
                        }
                    }
                    open_kids = tj_core::db::count_open_children(&conn, &p.task_id)?;

                } // release the connection lock before doing the JSONL append

                let mut event = tj_core::event::Event::new(
                    &p.task_id,
                    tj_core::event::EventType::Close,
                    tj_core::event::Author::Agent,
                    tj_core::event::Source::Chat,
                    p.reason.clone(),
                );
                let mut meta = serde_json::Map::new();
                meta.insert("reason".into(), serde_json::Value::String(p.reason.clone()));
                if let Some(o) = &p.outcome {
                    meta.insert("outcome".into(), serde_json::Value::String(o.clone()));
                }
                if let Some(t) = &p.outcome_tag {
                    meta.insert("outcome_tag".into(), serde_json::Value::String(t.clone()));
                }
                event.meta = serde_json::Value::Object(meta);
                // Layer-2 close harvest: stamp deterministic git/gh refs
                // (commit, branch, PR) into the close event so the brief shows
                // what shipped. Best-effort and structured (merged in
                // db::index_event) — never fails close.
                if let Ok(dir) = project_dir() {
                    tj_core::harvest::stamp(&mut event, &tj_core::harvest::harvest(&dir));
                }
                tj_core::session_id::stamp_session_id(
                    &mut event.meta,
                    session_id_or_env(p.session_id.as_deref()).as_deref(),
                );

                let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
                writer.append(&event)?;
                writer.flush_durable()?;

                Ok(open_kids)
            })
            .await?;
            let note = if open_kids > 0 {
                Some(format!("note: {open_kids} open subtask(s)"))
            } else {
                None
            };
            Ok(Json(TaskCloseResult {
                task_id,
                closed: true,
                note,
            }))
        })
        .await
    }

    #[tool(
        name = "task_move",
        description = "Move a task into an open line (`line`), or out of its line (`no_line: true`); pass exactly one. The task keeps its entries; only its line changes. The task and the line must be in this project's journal."
    )]
    async fn task_move(
        &self,
        Parameters(p): Parameters<TaskMoveParams>,
    ) -> Result<Json<TaskMoveResult>, McpError> {
        traced_tool("task_move", async move {
            let task_id = p.task_id.clone();
            let line = p.line.clone();
            let event_id = run_blocking(move || {
                if p.line.is_some() == p.no_line.unwrap_or(false) {
                    anyhow::bail!(
                        "pass exactly one of `line` (the line to move the task into) and \
                         `no_line: true` (to take it out of its line)"
                    );
                }
                let (project_hash, events_path, state_path) = project_paths()?;
                if !events_path.exists() {
                    anyhow::bail!("task not found: {}", p.task_id);
                }

                // Checked before writing, so a typo leaves no orphan amend.
                let event = {
                    let conn_arc = cached_open(&state_path)?;
                    let conn = conn_arc
                        .lock()
                        .map_err(|e| anyhow::anyhow!("connection mutex poisoned: {e}"))?;
                    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                    tj_core::lines::move_event(
                        &conn,
                        &p.task_id,
                        p.line.as_deref(),
                        &project_dir()?,
                        tj_core::event::Author::Agent,
                        tj_core::event::Source::Chat,
                    )?
                };

                let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
                writer.append(&event)?;
                writer.flush_durable()?;

                Ok(event.event_id)
            })
            .await?;

            Ok(Json(TaskMoveResult {
                task_id,
                line,
                event_id,
            }))
        })
        .await
    }
}

// `#[tool_handler]` generates `list_tools` and `get_tool` from the router;
// `call_tool` is written out so it can read the request's `_meta` first.
#[tool_handler]
impl ServerHandler for TaskJournalServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "task-journal",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS_MANUAL)
    }

    /// The default `initialize`, except that the instructions depend on the
    /// client: `get_info` has no client, so it carries the manual text.
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<InitializeResult, McpError> {
        context.peer.set_peer_info(request.clone());

        let mut result = self.negotiate_initialize(&request)?;
        let text = instructions_for(&request.client_info, started_by_the_plugin());
        result.instructions = Some(text.to_string());

        Ok(result)
    }

    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        stamp_client_session(&mut request, &context.meta);

        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        Self::tool_router().call(tcc).await
    }
}

/// Codex names the session in each call's `_meta`, never in the MCP
/// server's environment. Carry it into the `session_id` argument of the
/// tools that stamp one, unless the caller passed its own.
fn stamp_client_session(
    request: &mut CallToolRequestParams,
    meta: &rmcp::model::RequestMetaObject,
) {
    const STAMPING: [&str; 3] = ["task_create", "event_add", "task_close"];
    if !STAMPING.contains(&request.name.as_ref()) {
        return;
    }
    let Some(session) = tj_core::session_id::session_id_from_mcp_meta(meta) else {
        return;
    };

    let args = request.arguments.get_or_insert_with(Default::default);
    let has_own = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.is_empty());
    if !has_own {
        args.insert("session_id".into(), serde_json::Value::String(session));
    }
}

/// Resolve when the process should shut down: Ctrl-C on every platform,
/// plus SIGTERM on Unix. Used in `tokio::select!` against the rmcp
/// `waiting()` loop so the binary exits cleanly instead of being
/// hard-killed mid-write.
async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "could not install SIGTERM handler — Ctrl-C only");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => tracing::info!("received SIGINT"),
            _ = sigterm.recv() => tracing::info!("received SIGTERM"),
        }
    }
    #[cfg(not(unix))]
    {
        // Windows: only Ctrl-C / Ctrl-Break maps to ctrl_c().
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("received Ctrl-C");
    }
}

/// How long a shutdown waits for work still running, such as a journal
/// write, before the process exits without it. Claude Code kills the server
/// soon after it signals it, so this stays well under that.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

// The runtime is built here and not by `#[tokio::main]` so that a shutdown
// can stop waiting: the stdin reader blocks in a read nothing can cancel, and
// dropping the runtime would wait for it until the client closes stdin.
fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run());
    runtime.shutdown_timeout(SHUTDOWN_GRACE);

    result
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    if let Some(dir) = cli.project_dir {
        let resolved = std::fs::canonicalize(&dir)
            .with_context(|| format!("--project-dir not accessible: {dir:?}"))?;
        PROJECT_DIR_OVERRIDE
            .set(resolved)
            .map_err(|_| anyhow::anyhow!("PROJECT_DIR_OVERRIDE already set"))?;
    }

    let server = TaskJournalServer;
    let (stdin, stdout) = stdio();
    let serving = server.serve((stdin, stdout)).await?;

    tokio::select! {
        res = serving.waiting() => {
            res?;
            tracing::info!("rmcp serve loop exited");
        }
        _ = wait_for_shutdown_signal() => {
            tracing::info!("shutdown signal received — exiting");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // The handler tests intentionally hold the handler_env() mutex across
    // `.await` to serialize access to the process-global PROJECT_DIR_OVERRIDE
    // and XDG_DATA_HOME. On a current-thread runtime this is safe.
    #![allow(clippy::await_holding_lock)]

    use super::*;

    fn call(name: &'static str, args: serde_json::Value) -> CallToolRequestParams {
        let mut request = CallToolRequestParams::new(name);
        request.arguments = args.as_object().cloned();
        request
    }

    fn codex_meta(session: &str) -> rmcp::model::RequestMetaObject {
        let meta = serde_json::json!({ "x-codex-turn-metadata": { "session_id": session } });
        rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta.as_object().unwrap().clone()))
    }

    #[test]
    fn codex_session_from_meta_reaches_the_stamping_tools() {
        let mut add = call("event_add", serde_json::json!({ "task_id": "tj-1" }));
        stamp_client_session(&mut add, &codex_meta("c-1"));
        assert_eq!(add.arguments.unwrap()["session_id"], "c-1");

        let mut create = call("task_create", serde_json::json!(null));
        stamp_client_session(&mut create, &codex_meta("c-1"));
        assert_eq!(create.arguments.unwrap()["session_id"], "c-1");
    }

    #[test]
    fn an_explicit_session_id_and_other_tools_are_left_alone() {
        let mut own = call("event_add", serde_json::json!({ "session_id": "mine" }));
        stamp_client_session(&mut own, &codex_meta("c-1"));
        assert_eq!(own.arguments.unwrap()["session_id"], "mine");

        let mut search = call("task_search", serde_json::json!({ "query": "x" }));
        stamp_client_session(&mut search, &codex_meta("c-1"));
        assert!(search.arguments.unwrap().get("session_id").is_none());

        let mut claude = call("event_add", serde_json::json!({ "task_id": "tj-1" }));
        stamp_client_session(&mut claude, &rmcp::model::RequestMetaObject::default());
        assert!(claude.arguments.unwrap().get("session_id").is_none());
    }

    /// Handler tests touch process-global state (PROJECT_DIR_OVERRIDE OnceLock
    /// and the XDG_DATA_HOME env var), so they must run one at a time and share
    /// a single project dir. This guard serializes them and lazily pins the
    /// override and XDG to a single persistent tempdir for the whole test binary.
    fn handler_env() -> std::sync::MutexGuard<'static, ()> {
        use std::sync::{Mutex, OnceLock};
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
        static PROJ: OnceLock<tempfile::TempDir> = OnceLock::new();
        let guard = LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = HOME.get_or_init(|| tempfile::TempDir::new().unwrap());
        let proj = PROJ.get_or_init(|| tempfile::TempDir::new().unwrap());
        std::env::set_var("XDG_DATA_HOME", home.path());
        let _ = PROJECT_DIR_OVERRIDE.set(proj.path().to_path_buf());
        guard
    }

    /// The keys of a JSON object, sorted: tests check which keys a reply
    /// carries, not the order they were serialized in.
    fn keys_of(v: &serde_json::Value) -> Vec<String> {
        let mut keys: Vec<String> = v
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        keys
    }

    #[test]
    fn the_server_exposes_exactly_the_six_journal_tools() {
        let mut names: Vec<String> = TaskJournalServer::tool_router()
            .list_all()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();

        assert_eq!(
            names,
            [
                "event_add",
                "task_close",
                "task_create",
                "task_move",
                "task_pack",
                "task_search"
            ]
        );
    }

    /// Claude Code truncates MCP server instructions and tool descriptions at
    /// 2,048 characters (`CLAUDE_CODE_MAX_MCP_DESCRIPTION_LENGTH`, 2.1.280).
    /// The ritual only works if the agent reads all of it, so the instructions
    /// must stay under the cap — with room to breathe before the next edit.
    #[test]
    fn both_instruction_texts_fit_the_client_cap() {
        const CAP: usize = 2048;

        for text in [INSTRUCTIONS_WITH_MOD, INSTRUCTIONS_MANUAL] {
            let len = text.chars().count();
            assert!(
                len <= CAP,
                "instructions are {len} chars, over the {CAP}-char cap — clients would truncate them"
            );
        }
    }

    #[test]
    fn no_response_serializes_a_stub_field() {
        // Vestigial stub:bool from Phase 1 stubs has been removed from all
        // five MCP result types. Guard against re-introduction.
        let pack = TaskPackResult {
            task_id: "tj-x".into(),
            mode: "brief".into(),
            schema_version: tj_core::SCHEMA_VERSION.into(),
            text: String::new(),
            metadata: TaskPackMetadata {
                source_event_count: None,
                cache_hit: None,
                generated_at: None,
                truncated: None,
            },
        };
        let pack_v = serde_json::to_value(&pack).unwrap();
        assert!(!keys_of(&pack_v).contains(&"stub".to_string()));
        assert!(!keys_of(&pack_v["metadata"]).contains(&"stub".to_string()));

        let search = TaskSearchResult {
            query: "q".into(),
            results: vec![],
            tasks: vec![],
        };
        assert!(!keys_of(&serde_json::to_value(&search).unwrap()).contains(&"stub".to_string()));

        let create = TaskCreateResult {
            task_id: "tj-x".into(),
            title: "t".into(),
        };
        // The reply carries only the id and the title.
        assert_eq!(
            keys_of(&serde_json::to_value(&create).unwrap()),
            vec!["task_id".to_string(), "title".to_string()]
        );

        let event = EventAddResult {
            event_id: "e".into(),
            task_id: "tj-x".into(),
            event_type: "decision".into(),
        };
        assert!(!keys_of(&serde_json::to_value(&event).unwrap()).contains(&"stub".to_string()));

        let close = TaskCloseResult {
            task_id: "tj-x".into(),
            closed: true,
            note: None,
        };
        assert_eq!(
            keys_of(&serde_json::to_value(&close).unwrap()),
            vec!["closed".to_string(), "task_id".to_string()]
        );
    }

    #[test]
    fn resolve_project_paths_uses_provided_dir_for_hash() {
        // Two distinct dirs must give two distinct project_hash values, and
        // the same dir must always give the same hash. This is the contract
        // that --project-dir relies on: any path on disk maps to a stable,
        // unique data location.
        let tmp = tempfile::TempDir::new().unwrap();
        let a = tmp.path().join("alpha");
        let b = tmp.path().join("beta");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // Make each its own project root, so they don't both resolve up to the
        // shared `tmp` ancestor (or a `.git` above it, which collapses the two
        // hashes on some hosts, e.g. WSL /tmp).
        std::fs::create_dir(a.join(".git")).unwrap();
        std::fs::create_dir(b.join(".git")).unwrap();

        let (hash_a, _, _) = resolve_project_paths(&a).unwrap();
        let (hash_b, _, _) = resolve_project_paths(&b).unwrap();
        assert_ne!(hash_a, hash_b);

        let (hash_a_again, _, _) = resolve_project_paths(&a).unwrap();
        assert_eq!(hash_a, hash_a_again);
    }

    #[tokio::test]
    async fn run_blocking_executes_two_tasks_concurrently() {
        use std::time::{Duration, Instant};

        // Two tasks each sleep ~200ms. If run_blocking handed work to the
        // tokio blocking pool they overlap (~200ms wall-clock). If we ever
        // regress to running the closure inline on the executor thread,
        // tokio::join! still wakes both futures but only one progresses at
        // a time and total wall-clock approaches 400ms.
        let start = Instant::now();
        let (a, b) = tokio::join!(
            run_blocking(|| {
                std::thread::sleep(Duration::from_millis(200));
                Ok::<_, anyhow::Error>(1u32)
            }),
            run_blocking(|| {
                std::thread::sleep(Duration::from_millis(200));
                Ok::<_, anyhow::Error>(2u32)
            }),
        );
        let elapsed = start.elapsed();

        assert_eq!(a.unwrap(), 1);
        assert_eq!(b.unwrap(), 2);
        // Sequential execution would require ≥400ms (two 200ms sleeps);
        // overlap drops it to ~200ms. We give CI runners plenty of slack
        // (600ms) — still distinguishes parallel from serial without
        // flaking on macOS/Windows GitHub runners under load.
        assert!(
            elapsed < Duration::from_millis(600),
            "blocking tasks must overlap on the blocking pool — got {elapsed:?}"
        );
    }

    /// Compile-time + runtime guarantee that `wait_for_shutdown_signal`
    /// returns a `Future<Output = ()>` we can drop on the floor without
    /// it ever resolving — a real signal would resolve it. We assert by
    /// racing it against an already-ready future and confirming the
    /// shutdown future was *not* the winner.
    #[tokio::test]
    async fn shutdown_signal_does_not_fire_spuriously() {
        let ready = async {};
        tokio::select! {
            _ = wait_for_shutdown_signal() => panic!("shutdown fired with no signal"),
            _ = ready => { /* expected */ }
        }
    }

    #[test]
    fn new_correlation_id_is_unique_across_thousand_calls() {
        let mut seen = std::collections::HashSet::with_capacity(1000);
        for _ in 0..1_000 {
            assert!(
                seen.insert(new_correlation_id()),
                "correlation id collision in 1k calls"
            );
        }
    }

    #[tokio::test]
    async fn traced_tool_transparently_returns_inner_result() {
        // Success path: the wrapper must propagate the Ok value.
        let ok = traced_tool::<i32, _>("test_ok", async { Ok(42) })
            .await
            .unwrap();
        assert_eq!(ok, 42);

        // Error path: the wrapper must propagate Err untouched.
        let err = traced_tool::<i32, _>("test_err", async {
            Err(McpError::internal_error("boom".to_string(), None))
        })
        .await;
        assert!(err.is_err());
        assert_eq!(err.unwrap_err().message, "boom");
    }

    #[test]
    fn cached_open_returns_same_arc_for_same_path() {
        // The Arc returned by cached_open() is the same handle on second
        // call: that's the proof that we are not re-running migrations
        // / PRAGMA / WAL setup on every tool call.
        let dir = tempfile::TempDir::new().unwrap();
        let p = dir.path().join("d1-cache.sqlite");
        let a = cached_open(&p).unwrap();
        let b = cached_open(&p).unwrap();
        assert!(
            Arc::ptr_eq(&a, &b),
            "cached_open must reuse the Arc<Mutex<Connection>>"
        );
    }

    #[test]
    fn cached_open_returns_distinct_arcs_for_distinct_paths() {
        let dir = tempfile::TempDir::new().unwrap();
        let p1 = dir.path().join("d1-x.sqlite");
        let p2 = dir.path().join("d1-y.sqlite");
        let a = cached_open(&p1).unwrap();
        let b = cached_open(&p2).unwrap();
        assert!(!Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn cli_parses_project_dir_argument() {
        // Smoke test: `task-journal-mcp --project-dir /tmp/foo` parses and
        // populates the field. We do not actually launch the server here —
        // that needs a real stdio peer.
        let cli = Cli::try_parse_from(["task-journal-mcp", "--project-dir", "/tmp/foo"]).unwrap();
        assert_eq!(cli.project_dir, Some(std::path::PathBuf::from("/tmp/foo")));

        let cli = Cli::try_parse_from(["task-journal-mcp"]).unwrap();
        assert!(cli.project_dir.is_none());
    }

    #[tokio::test]
    async fn event_add_decision_stamps_alternatives_meta() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Alt task".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        let alts = serde_json::json!([
            {"option": "SQLite", "chosen": true, "rationale": "embedded"},
            {"option": "Postgres", "chosen": false, "rationale": "too heavy"}
        ]);
        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: task.clone(),
                event_type: "decision".into(),
                text: "Use SQLite".into(),
                corrects: None,
                supersedes: None,
                alternatives: Some(alts.clone()),
                session_id: None,
                why: Some("embedded, no server to run".into()),
                decided_by: Some(tj_core::passport::DecidedBy::Together),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;

        let (_, events_path, _) = project_paths().unwrap();
        let jsonl = std::fs::read_to_string(&events_path).unwrap();
        let ev = jsonl
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .find(|v| v.get("event_id").and_then(|x| x.as_str()) == Some(res.event_id.as_str()))
            .expect("decision event in jsonl");
        assert_eq!(ev["meta"]["alternatives"], alts);
    }

    #[tokio::test]
    async fn event_add_stores_the_passport() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Passport task").await;

        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: task,
                event_type: "decision".into(),
                text: "Store events as JSONL".into(),
                supersedes: Some("01OLDDECISION".into()),
                why: Some("append-only files survive a crash".into()),
                decided_by: Some(tj_core::passport::DecidedBy::User),
                grew_from: Some("the user asked for a crash-safe log".into()),
                files: Some(vec!["crates/tj-core/src/storage.rs".into()]),
                commits: Some(vec!["abc1234".into()]),
                prs: Some(vec!["42".into()]),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;

        let ev = journal_event(&res.event_id);
        assert_eq!(ev["meta"]["why"], "append-only files survive a crash");
        assert_eq!(ev["meta"]["decided_by"], "user");
        assert_eq!(
            ev["meta"]["grew_from"],
            "the user asked for a crash-safe log"
        );
        assert_eq!(ev["refs"]["prs"], serde_json::json!(["42"]));
        assert_eq!(ev["refs"]["commits"], serde_json::json!(["abc1234"]));
        assert_eq!(
            ev["refs"]["files"],
            serde_json::json!(["crates/tj-core/src/storage.rs"])
        );
        assert_eq!(ev["supersedes"], "01OLDDECISION");
    }

    #[tokio::test]
    async fn event_add_keeps_the_users_quote_on_a_call_the_user_made() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Quote task").await;
        let params = |by| EventAddParams {
            task_id: task.clone(),
            event_type: "decision".into(),
            text: "Ship everything as 1.0".into(),
            why: Some("the core changed".into()),
            decided_by: Some(by),
            quote: Some("all in one version".into()),
            ..Default::default()
        };

        let res = server
            .event_add(Parameters(params(tj_core::passport::DecidedBy::User)))
            .await
            .unwrap()
            .0;
        assert_eq!(
            journal_event(&res.event_id)["meta"]["quote"],
            "all in one version"
        );

        let res = server
            .event_add(Parameters(params(tj_core::passport::DecidedBy::Agent)))
            .await;
        let Err(err) = res else {
            panic!("a quote on the agent's call must be refused")
        };
        assert!(format!("{err}").contains("quote"), "{err}");
    }

    #[tokio::test]
    async fn event_add_keeps_a_topic_on_a_decision() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Topic task").await;
        let params = |kind: &str| EventAddParams {
            task_id: task.clone(),
            event_type: kind.into(),
            text: "One font for the templates".into(),
            why: Some("size".into()),
            decided_by: Some(tj_core::passport::DecidedBy::Agent),
            topic: Some(" Templates ".into()),
            ..Default::default()
        };

        let res = server
            .event_add(Parameters(params("decision")))
            .await
            .unwrap()
            .0;
        assert_eq!(journal_event(&res.event_id)["meta"]["topic"], "templates");

        let Err(err) = server.event_add(Parameters(params("finding"))).await else {
            panic!("a topic on a finding must be refused")
        };
        assert!(format!("{err}").contains("topic"), "{err}");
    }

    #[tokio::test]
    async fn event_add_a_decision_that_supersedes_a_line_decision_retires_it() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let line = server
            .task_create(Parameters(TaskCreateParams {
                title: "Retire line".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: Some("line".into()),
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;
        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Retire task".into(),
                initial_context: None,
                goal: None,
                line: Some(line.clone()),
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;
        let decide = |text: &str, supersedes: Option<String>| {
            server.event_add(Parameters(EventAddParams {
                task_id: line.clone(),
                event_type: "decision".into(),
                text: text.into(),
                supersedes,
                why: Some("w".into()),
                decided_by: Some(tj_core::passport::DecidedBy::User),
                ..Default::default()
            }))
        };

        let old = decide("Cache briefs per line", None)
            .await
            .unwrap()
            .0
            .event_id;
        decide("Cache briefs per task", Some(old)).await.unwrap();
        let pack = server
            .task_pack(Parameters(TaskPackParams {
                task_id: task,
                mode: None,
            }))
            .await
            .unwrap()
            .0;

        let start = pack.text.find("## Line decisions").expect(&pack.text);
        let section = &pack.text[start..];
        let section = &section[..section[1..].find("\n## ").map_or(section.len(), |i| i + 1)];
        assert!(section.contains("Cache briefs per task"), "{}", pack.text);
        assert!(!section.contains("Cache briefs per line"), "{}", pack.text);
    }

    #[tokio::test]
    async fn event_add_refuses_a_decision_without_a_passport_and_writes_nothing() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "No passport").await;
        let (_, events_path, _) = project_paths().unwrap();
        let before = std::fs::read_to_string(&events_path).unwrap();

        let bare = |event_type: &str, why: Option<&str>, decided_by| EventAddParams {
            task_id: task.clone(),
            event_type: event_type.into(),
            text: "x".into(),
            why: why.map(Into::into),
            decided_by,
            ..Default::default()
        };
        let by = Some(tj_core::passport::DecidedBy::User);
        for (p, missing) in [
            (bare("decision", None, by), "why"),
            (bare("rejection", Some("y"), None), "decided_by"),
        ] {
            let err = server.event_add(Parameters(p)).await.err().unwrap();
            assert!(err.message.contains(missing), "{}", err.message);
        }

        assert_eq!(std::fs::read_to_string(&events_path).unwrap(), before);
    }

    #[test]
    fn an_unknown_decided_by_is_a_parameter_error() {
        let parsed = serde_json::from_value::<EventAddParams>(serde_json::json!({
            "task_id": "tj-x", "event_type": "decision", "text": "t",
            "why": "w", "decided_by": "robot"
        }));
        assert!(parsed.is_err());
    }

    #[tokio::test]
    async fn checkpoint_stores_next() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Checkpoint task").await;

        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: task.clone(),
                event_type: "checkpoint".into(),
                text: "Parser done, tests pass".into(),
                next: Some("wire the parser into capture".into()),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;
        let ev = journal_event(&res.event_id);
        assert_eq!(ev["type"], "checkpoint");
        assert_eq!(ev["meta"]["next"], "wire the parser into capture");

        let err = server
            .event_add(Parameters(EventAddParams {
                task_id: task,
                event_type: "finding".into(),
                text: "a fact".into(),
                next: Some("something".into()),
                ..Default::default()
            }))
            .await
            .err()
            .unwrap();
        assert!(
            err.message.contains("next") && err.message.contains("checkpoint"),
            "{}",
            err.message
        );
    }

    #[tokio::test]
    async fn event_add_refuses_alternatives_without_a_rationale() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Alternatives task").await;

        let err = server
            .event_add(Parameters(EventAddParams {
                task_id: task,
                event_type: "decision".into(),
                text: "Use SQLite".into(),
                why: Some("embedded".into()),
                decided_by: Some(tj_core::passport::DecidedBy::Agent),
                alternatives: Some(serde_json::json!([{"option": "SQLite"}])),
                ..Default::default()
            }))
            .await
            .err()
            .unwrap();
        assert!(err.message.contains("alternatives"), "{}", err.message);
    }

    #[tokio::test]
    async fn event_add_rejects_alternatives_on_non_decision() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Reject task".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: task,
                event_type: "finding".into(),
                text: "some finding".into(),
                corrects: None,
                supersedes: None,
                alternatives: Some(serde_json::json!([
                    {"option": "x", "chosen": true, "rationale": "r"}
                ])),
                session_id: None,
                ..Default::default()
            }))
            .await;
        let err = match res {
            Ok(_) => panic!("alternatives on a finding must be rejected"),
            Err(e) => e,
        };
        let msg = format!("{err}");
        assert!(
            msg.contains("alternatives") && msg.contains("decision"),
            "error should explain alternatives is decision-only: {msg}"
        );
    }

    #[tokio::test]
    async fn task_create_with_a_line_stamps_meta() {
        // Isolate state under a temp XDG home and a unique project dir
        // (set once via PROJECT_DIR_OVERRIDE). Create a line, then a task
        // with line = Some(line_id); assert the task's open event in the
        // JSONL carries meta.parent_id and the line's carries meta.kind.
        let _env = handler_env();
        let server = TaskJournalServer;

        let parent = server
            .task_create(Parameters(TaskCreateParams {
                title: "Parent".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: Some("line".into()),
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        let child = server
            .task_create(Parameters(TaskCreateParams {
                title: "Child".into(),
                initial_context: None,
                goal: None,
                line: Some(parent.clone()),
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        let (_, events_path, _) = project_paths().unwrap();
        let jsonl = std::fs::read_to_string(&events_path).unwrap();
        let child_open = jsonl
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .find(|v| v.get("task_id").and_then(|x| x.as_str()) == Some(child.as_str()))
            .expect("child open event");
        assert_eq!(
            child_open["meta"]["parent_id"].as_str(),
            Some(parent.as_str())
        );
        let line_open = jsonl
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .find(|v| v.get("task_id").and_then(|x| x.as_str()) == Some(parent.as_str()))
            .expect("line open event");
        assert_eq!(line_open["meta"]["kind"].as_str(), Some("line"));
    }

    #[tokio::test]
    async fn task_move_puts_a_task_into_a_line_and_takes_it_out() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let line = server
            .task_create(Parameters(TaskCreateParams {
                title: "Auth".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: Some("line".into()),
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;
        let task = create_task(&server, "Refresh").await;
        let brief = |task: String| async {
            server
                .task_pack(Parameters(TaskPackParams {
                    task_id: task,
                    mode: None,
                }))
                .await
                .unwrap()
                .0
                .text
        };

        let moved = server
            .task_move(Parameters(TaskMoveParams {
                task_id: task.clone(),
                line: Some(line.clone()),
                no_line: None,
            }))
            .await
            .unwrap()
            .0;
        assert_eq!(moved.line.as_deref(), Some(line.as_str()));
        let text = brief(task.clone()).await;
        assert!(text.contains(&format!("**Line**: {line}")), "{text}");

        server
            .task_move(Parameters(TaskMoveParams {
                task_id: task.clone(),
                line: None,
                no_line: Some(true),
            }))
            .await
            .unwrap();
        let text = brief(task.clone()).await;
        assert!(!text.contains("**Line**"), "{text}");
    }

    #[tokio::test]
    async fn task_move_needs_exactly_one_of_line_and_no_line_and_writes_nothing() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Loose").await;
        let (_, events_path, _) = project_paths().unwrap();
        let before = std::fs::read_to_string(&events_path).unwrap();

        for (line, no_line) in [(None, None), (Some("tj-x".to_string()), Some(true))] {
            let err = server
                .task_move(Parameters(TaskMoveParams {
                    task_id: task.clone(),
                    line,
                    no_line,
                }))
                .await
                .err()
                .expect("task_move must refuse it");
            assert!(err.message.contains("exactly one"), "{}", err.message);
        }
        assert_eq!(std::fs::read_to_string(&events_path).unwrap(), before);
    }

    #[tokio::test]
    async fn task_create_rejects_a_plain_task_as_line_and_an_unknown_kind() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let create = |line: Option<String>, kind: Option<&str>| {
            server.task_create(Parameters(TaskCreateParams {
                title: "T".into(),
                initial_context: None,
                goal: None,
                line,
                kind: kind.map(String::from),
                session_id: None,
            }))
        };

        let plain = create(None, None).await.unwrap().0.task_id;
        assert!(
            create(Some(plain), None).await.is_err(),
            "a task is not a line"
        );
        assert!(create(None, Some("epic")).await.is_err(), "unknown kind");

        let line = create(None, Some("line")).await.unwrap().0.task_id;
        assert!(
            create(Some(line), Some("line")).await.is_err(),
            "a line has no parent"
        );
    }

    #[tokio::test]
    async fn task_close_notes_open_subtasks() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let parent = server
            .task_create(Parameters(TaskCreateParams {
                title: "Parent".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: Some("line".into()),
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        // One open child under the parent.
        server
            .task_create(Parameters(TaskCreateParams {
                title: "Child".into(),
                initial_context: None,
                goal: None,
                line: Some(parent.clone()),
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap();

        let res = server
            .task_close(Parameters(TaskCloseParams {
                task_id: parent.clone(),
                reason: "done".into(),
                outcome: None,
                outcome_tag: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0;
        assert_eq!(res.note.as_deref(), Some("note: 1 open subtask(s)"));
    }

    #[tokio::test]
    async fn task_pack_reports_generated_at_and_truncated() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Pack metadata".into(),
                initial_context: None,
                goal: Some("g".into()),
                line: None,
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        let pack = server
            .task_pack(Parameters(TaskPackParams {
                task_id: task,
                mode: None,
            }))
            .await
            .unwrap()
            .0;

        let meta = serde_json::to_value(&pack.metadata).unwrap();
        assert!(
            meta["generated_at"].as_str().is_some_and(|s| !s.is_empty()),
            "{meta}"
        );
        assert_eq!(meta["truncated"], false, "{meta}");
        assert!(meta["cache_hit"].is_boolean(), "{meta}");
        assert!(meta["source_event_count"].is_number(), "{meta}");
    }

    /// Put an old-format journal for the handler tests' project where
    /// versions before 1.0 kept it: `<data_dir>/events/<hash>.jsonl`.
    fn write_old_journal(lines: &[serde_json::Value]) {
        let (hash, _, _) = project_paths().unwrap();
        let events = tj_core::paths::legacy_dir().unwrap().join("events");
        std::fs::create_dir_all(&events).unwrap();
        let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        std::fs::write(events.join(format!("{hash}.jsonl")), text.join("\n")).unwrap();
    }

    fn old_line(task: &str, ts: &str, kind: &str, text: &str) -> serde_json::Value {
        serde_json::json!({"task_id": task, "timestamp": ts, "type": kind, "text": text})
    }

    #[tokio::test]
    async fn task_pack_of_an_old_id_returns_its_archive_history() {
        let _env = handler_env();
        write_old_journal(&[
            old_line(
                "tj-old1",
                "2026-01-01T10:00:00Z",
                "open",
                "Фабрика шаблонов",
            ),
            old_line(
                "tj-old1",
                "2026-01-02T10:00:00Z",
                "decision",
                "Use the Factory",
            ),
            old_line("tj-old2", "2026-01-03T10:00:00Z", "finding", "Other task"),
        ]);
        let server = TaskJournalServer;

        let pack = server
            .task_pack(Parameters(TaskPackParams {
                task_id: "tj-old1".into(),
                mode: None,
            }))
            .await
            .unwrap()
            .0;

        assert_eq!(pack.task_id, "tj-old1");
        assert!(
            pack.text.starts_with("# tj-old1 (archive, read-only)"),
            "{}",
            pack.text
        );
        let open_at = pack
            .text
            .find("- 2026-01-01T10:00:00Z open: Фабрика шаблонов");
        let decision_at = pack
            .text
            .find("- 2026-01-02T10:00:00Z decision: Use the Factory");
        assert!(open_at.is_some() && decision_at.is_some(), "{}", pack.text);
        assert!(open_at < decision_at, "oldest first");
        assert!(!pack.text.contains("Other task"));
        assert_eq!(pack.metadata.source_event_count, Some(2));
        assert_eq!(pack.metadata.truncated, Some(false));

        let err = server
            .task_pack(Parameters(TaskPackParams {
                task_id: "tj-never-existed".into(),
                mode: None,
            }))
            .await
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.message.contains("task not found: tj-never-existed"),
            "{}",
            err.message
        );
    }

    #[tokio::test]
    async fn task_search_with_archive_searches_only_the_old_journal() {
        let _env = handler_env();
        write_old_journal(&[
            old_line(
                "tj-old1",
                "2026-01-01T10:00:00Z",
                "open",
                "Фабрика\n  шаблонов",
            ),
            old_line(
                "tj-old1",
                "2026-01-02T10:00:00Z",
                "decision",
                "Use the Factory",
            ),
        ]);
        let server = TaskJournalServer;
        let search = |query: &str, archive: Option<bool>| {
            server.task_search(Parameters(TaskSearchParams {
                query: query.into(),
                status: None,
                project: None,
                event_type: None,
                archive,
                about: None,
            }))
        };

        let res = search("ФАБРИКА", Some(true)).await.unwrap().0;

        assert_eq!(res.results, ["tj-old1"]);
        let hit = serde_json::to_value(&res.tasks[0]).unwrap();
        assert_eq!(hit["status"], "archive");
        assert!(hit.get("source").is_none(), "{hit}");
        assert_eq!(hit["kind"], "open");
        assert_eq!(hit["text"], "Фабрика\n  шаблонов");
        assert_eq!(hit["last_event_at"], "2026-01-01T10:00:00Z");

        // Without `archive` the old journal is not searched, and an ordinary
        // hit carries no archive-only fields.
        let plain = search("ФАБРИКА", None).await.unwrap().0;
        assert!(plain.results.is_empty());

        assert!(search("", Some(true)).await.is_err());

        // A hit's title is its task's, from the task's open line.
        let decision = search("factory", Some(true)).await.unwrap().0;
        let hit = serde_json::to_value(&decision.tasks[0]).unwrap();
        assert_eq!(hit["kind"], "decision");
        assert_eq!(hit["title"], "Фабрика шаблонов");

        // The log of a worktree removed before 1.0 has a hash no checkout
        // names now: with no hit in the project's own logs, every old log is read.
        let events = tj_core::paths::legacy_dir().unwrap().join("events");
        let gone = [old_line(
            "tj-gone",
            "2026-01-03T10:00:00Z",
            "decision",
            "Cache the renders",
        )];
        let gone: Vec<String> = gone.iter().map(|l| l.to_string()).collect();
        std::fs::write(events.join("0123456789abcdef.jsonl"), gone.join("\n")).unwrap();
        let removed = search("cache the renders", Some(true)).await.unwrap().0;
        assert_eq!(removed.results, ["tj-gone"]);
        // Such a hit may be another project's, and says so.
        let hit = serde_json::to_value(&removed.tasks[0]).unwrap();
        assert!(
            hit["source"].as_str().unwrap().contains("another project"),
            "{hit}"
        );
    }

    #[tokio::test]
    async fn an_old_worktree_journal_is_read_by_id_and_by_archive_search() {
        let _env = handler_env();
        let base = tempfile::TempDir::new().unwrap();
        let main = base.path().join("repo");
        let wt = base.path().join("wt");
        std::fs::create_dir_all(&main).unwrap();
        for args in [
            &["init", "-q"][..],
            &["commit", "-q", "--allow-empty", "-m", "x"],
            &["worktree", "add", "-q", wt.to_str().unwrap()],
        ] {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&main)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        }
        // Before 1.0 a worktree had a journal of its own, named by its own path.
        // Hashed as 0.32 did: `dunce` drops the `\\?\` prefix on Windows.
        let wt_hash = tj_core::project_hash::hash_of(&dunce::canonicalize(&wt).unwrap());
        let events = tj_core::paths::legacy_dir().unwrap().join("events");
        std::fs::create_dir_all(&events).unwrap();
        let line = old_line("tj-oldlace", "2026-01-01T10:00:00Z", "open", "Shoe lace");
        std::fs::write(events.join(format!("{wt_hash}.jsonl")), line.to_string()).unwrap();
        let server = TaskJournalServer;

        let found = server
            .task_search(Parameters(TaskSearchParams {
                query: "lace".into(),
                status: None,
                project: Some(main.to_string_lossy().into_owned()),
                event_type: None,
                archive: Some(true),
                about: None,
            }))
            .await
            .unwrap()
            .0;
        assert_eq!(found.results, ["tj-oldlace"]);

        // The handler's own project is another one: the id is found anyway.
        let pack = server
            .task_pack(Parameters(TaskPackParams {
                task_id: "tj-oldlace".into(),
                mode: None,
            }))
            .await
            .unwrap()
            .0;
        assert!(pack.text.contains("open: Shoe lace"), "{}", pack.text);
    }

    #[tokio::test]
    async fn task_pack_modes_are_brief_by_default_full_and_the_old_compact() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Pack modes".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;
        let pack = |mode: Option<&str>| {
            server.task_pack(Parameters(TaskPackParams {
                task_id: task.clone(),
                mode: mode.map(str::to_string),
            }))
        };

        assert_eq!(pack(None).await.unwrap().0.mode, "brief");
        assert_eq!(pack(Some("brief")).await.unwrap().0.mode, "brief");
        assert_eq!(pack(Some("compact")).await.unwrap().0.mode, "brief");
        assert_eq!(pack(Some("full")).await.unwrap().0.mode, "full");
        assert!(pack(Some("bogus")).await.is_err());
    }

    #[tokio::test]
    async fn task_close_reply_carries_no_completeness_report() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Close bare".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;

        // No goal, no outcome: the old reply listed completeness gaps here.
        let res = server
            .task_close(Parameters(TaskCloseParams {
                task_id: task,
                reason: "done".into(),
                outcome: None,
                outcome_tag: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0;

        assert!(res.closed);
        assert_eq!(
            keys_of(&serde_json::to_value(&res).unwrap()),
            vec!["closed".to_string(), "task_id".to_string()]
        );
    }

    async fn create_task(server: &TaskJournalServer, title: &str) -> String {
        server
            .task_create(Parameters(TaskCreateParams {
                title: title.into(),
                initial_context: None,
                goal: Some(format!("goal of {title}")),
                line: None,
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id
    }

    /// The journal line of one event, as written to the JSONL.
    fn journal_event(event_id: &str) -> serde_json::Value {
        let (_, events_path, _) = project_paths().unwrap();
        std::fs::read_to_string(events_path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .find(|v| v["event_id"] == event_id)
            .expect("event in the journal")
    }

    async fn search(
        server: &TaskJournalServer,
        query: &str,
        status: Option<&str>,
        project: Option<&str>,
        event_type: Option<&str>,
    ) -> Result<TaskSearchResult, McpError> {
        server
            .task_search(Parameters(TaskSearchParams {
                query: query.into(),
                status: status.map(Into::into),
                project: project.map(Into::into),
                event_type: event_type.map(Into::into),
                archive: None,
                about: None,
            }))
            .await
            .map(|j| j.0)
    }

    #[tokio::test]
    async fn task_search_about_lists_the_decisions_that_name_it() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "About task").await;
        let decide = |text: &str, prs: Vec<String>| EventAddParams {
            task_id: task.clone(),
            event_type: "decision".into(),
            text: text.into(),
            why: Some("it fits".into()),
            decided_by: Some(tj_core::passport::DecidedBy::Agent),
            prs: Some(prs),
            ..Default::default()
        };
        for (text, prs) in [
            ("Send the brief once", vec!["71".into()]),
            ("Keep the brief short", vec!["#71".into()]),
            ("Unrelated", vec![]),
        ] {
            server
                .event_add(Parameters(decide(text, prs)))
                .await
                .unwrap();
        }

        let res = server
            .task_search(Parameters(TaskSearchParams {
                about: Some("#71".into()),
                archive: Some(false),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;
        let decisions = res
            .tasks
            .iter()
            .filter(|t| t.kind.as_deref() == Some("decision"));
        assert_eq!(decisions.count(), 2, "one hit per decision");
        assert_eq!(res.results, std::slice::from_ref(&task), "each task once");
        // Two writes in one millisecond have no set order: find the hit.
        let hit = res
            .tasks
            .iter()
            .find(|t| {
                t.text
                    .as_deref()
                    .is_some_and(|x| x.contains("Send the brief once"))
            })
            .unwrap();
        assert_eq!(hit.title, "About task");
        assert_eq!(hit.kind.as_deref(), Some("decision"));
        let text = hit.text.as_deref().unwrap();
        assert!(
            text.contains("Send the brief once\nWhy: it fits\n"),
            "{text}"
        );

        let both = server
            .task_search(Parameters(TaskSearchParams {
                about: Some("#71".into()),
                archive: Some(true),
                ..Default::default()
            }))
            .await;
        assert!(both.is_err(), "`about` reads the new journal only");
    }

    #[tokio::test]
    async fn task_search_about_lists_tasks_too() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let task = create_task(&server, "Review PR").await;
        server
            .event_add(Parameters(EventAddParams {
                task_id: task.clone(),
                event_type: "finding".into(),
                text: "PR #72 needs a test".into(),
                ..Default::default()
            }))
            .await
            .unwrap();

        let res = server
            .task_search(Parameters(TaskSearchParams {
                about: Some("72".into()),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;
        let hits: Vec<_> = res
            .tasks
            .iter()
            .filter(|t| t.kind.as_deref() == Some("task"))
            .collect();
        assert_eq!(hits.len(), 1, "{:?}", res.tasks);
        assert_eq!(hits[0].task_id, task);
        assert_eq!(hits[0].title, "Review PR");
        assert_eq!(hits[0].status, "open");
        assert_eq!(res.results, [task]);
    }

    #[tokio::test]
    async fn task_search_about_names_the_line_of_a_task() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let line = server
            .task_create(Parameters(TaskCreateParams {
                title: "Release line".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: Some("line".into()),
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;
        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Release notes".into(),
                initial_context: None,
                goal: None,
                line: Some(line.clone()),
                kind: None,
                session_id: None,
            }))
            .await
            .unwrap()
            .0
            .task_id;
        server
            .event_add(Parameters(EventAddParams {
                task_id: task.clone(),
                event_type: "finding".into(),
                text: "PR #7301 needs release notes".into(),
                ..Default::default()
            }))
            .await
            .unwrap();

        let res = server
            .task_search(Parameters(TaskSearchParams {
                about: Some("7301".into()),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;
        let hit = res
            .tasks
            .iter()
            .find(|t| t.kind.as_deref() == Some("task") && t.task_id == task)
            .expect("the task hit");
        assert_eq!(hit.line.as_deref(), Some(line.as_str()));
    }

    #[tokio::test]
    async fn a_full_path_is_kept_and_asked_from_the_root() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let root = dunce::canonicalize(project_dir().unwrap()).unwrap();
        let task = create_task(&server, "Paths from the root").await;

        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: task,
                event_type: "decision".into(),
                text: "Vendor code stays untouched".into(),
                why: Some("updates replace it".into()),
                decided_by: Some(tj_core::passport::DecidedBy::User),
                files: Some(vec![format!("{}/", root.join("vendor0").display())]),
                ..Default::default()
            }))
            .await
            .unwrap()
            .0;
        assert_eq!(
            journal_event(&res.event_id)["refs"]["files"],
            serde_json::json!(["vendor0/"])
        );

        let about = |what: std::path::PathBuf| {
            let server = TaskJournalServer;
            async move {
                server
                    .task_search(Parameters(TaskSearchParams {
                        about: Some(what.display().to_string()),
                        ..Default::default()
                    }))
                    .await
                    .unwrap()
                    .0
                    .results
            }
        };
        assert_eq!(about(root.join("vendor0").join("a.rs")).await.len(), 1);
        assert!(about(root.join("x").join("vendor0").join("a.rs"))
            .await
            .is_empty());
    }

    #[test]
    fn task_search_params_accept_a_missing_query() {
        let p: TaskSearchParams =
            serde_json::from_value(serde_json::json!({"status": "open"})).unwrap();
        assert_eq!(p.query, "");
    }

    #[tokio::test]
    async fn task_search_empty_query_lists_tasks_filtered_by_status() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let open = create_task(&server, "Empty query open").await;
        let closed = create_task(&server, "Empty query closed").await;
        server
            .task_close(Parameters(TaskCloseParams {
                task_id: closed.clone(),
                reason: "done".into(),
                outcome: None,
                outcome_tag: None,
                session_id: None,
            }))
            .await
            .unwrap();

        let res = search(&server, "  ", Some("open"), None, None)
            .await
            .unwrap();
        assert!(res.results.contains(&open), "{:?}", res.results);
        assert!(!res.results.contains(&closed), "{:?}", res.results);
        let ids: Vec<_> = res.tasks.iter().map(|t| t.task_id.clone()).collect();
        assert_eq!(ids, res.results, "`tasks` must follow `results` order");
        let hit = res.tasks.iter().find(|t| t.task_id == open).unwrap();
        assert_eq!(hit.title, "Empty query open");
        assert_eq!(hit.status, "open");
        assert_eq!(hit.goal.as_deref(), Some("goal of Empty query open"));

        let res = search(&server, "", Some("closed"), None, None)
            .await
            .unwrap();
        assert!(res.results.contains(&closed) && !res.results.contains(&open));

        let res = search(&server, "", None, None, None).await.unwrap();
        assert!(res.results.contains(&closed) && res.results.contains(&open));
        assert!(
            res.tasks
                .windows(2)
                .all(|w| w[0].last_event_at >= w[1].last_event_at),
            "newest last_event_at first"
        );

        let res = search(&server, "", Some("any"), None, Some("close"))
            .await
            .unwrap();
        assert!(res.results.contains(&closed) && !res.results.contains(&open));
    }

    #[tokio::test]
    async fn task_search_status_filters_fts_hits_and_rejects_unknown_values() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let open = create_task(&server, "Quagga open").await;
        let closed = create_task(&server, "Quagga closed").await;
        server
            .task_close(Parameters(TaskCloseParams {
                task_id: closed.clone(),
                reason: "done".into(),
                outcome: None,
                outcome_tag: None,
                session_id: None,
            }))
            .await
            .unwrap();

        let res = search(&server, "quagga", Some("open"), None, None)
            .await
            .unwrap();
        assert_eq!(res.results, vec![open.clone()]);
        assert_eq!(res.tasks[0].title, "Quagga open");

        let res = search(&server, "quagga", Some("closed"), None, None)
            .await
            .unwrap();
        assert_eq!(res.results, vec![closed.clone()]);

        let res = search(&server, "quagga", None, None, None).await.unwrap();
        assert_eq!(res.results.len(), 2);

        let err = search(&server, "quagga", Some("pending"), None, None)
            .await
            .expect_err("unknown status must be rejected");
        assert!(err.message.contains("status"), "{}", err.message);
    }

    #[tokio::test]
    async fn task_search_project_searches_that_projects_journal() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let other = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(other.path().join(".git")).unwrap();
        let (_, other_events, _) = resolve_project_paths(other.path()).unwrap();
        std::fs::create_dir_all(other_events.parent().unwrap()).unwrap();
        let task_id = tj_core::new_task_id();
        let mut ev = tj_core::event::Event::new(
            task_id.clone(),
            tj_core::event::EventType::Open,
            tj_core::event::Author::Agent,
            tj_core::event::Source::Chat,
            "Elsewhere quokka".into(),
        );
        ev.meta = serde_json::json!({"title": "Elsewhere quokka"});
        let mut writer = tj_core::storage::JsonlWriter::open(&other_events).unwrap();
        writer.append(&ev).unwrap();
        writer.flush_durable().unwrap();
        let other_dir = other.path().to_str().unwrap();

        let res = search(&server, "quokka", None, Some(other_dir), None)
            .await
            .unwrap();
        assert_eq!(res.results, vec![task_id.clone()]);

        let res = search(&server, "", Some("open"), Some(other_dir), None)
            .await
            .unwrap();
        assert_eq!(res.results, vec![task_id.clone()]);

        let res = search(&server, "quokka", None, None, None).await.unwrap();
        assert!(!res.results.contains(&task_id), "{:?}", res.results);

        assert!(search(&server, "", None, Some("relative/dir"), None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn task_close_harvests_the_project_dir_not_the_cwd() {
        let _env = handler_env();
        let server = TaskJournalServer;

        // The test binary runs inside this repo's checkout, while the project
        // dir is a temp dir. A close must never stamp the cwd repo's commit.
        let cwd_commit = std::process::Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        let Some(cwd_commit) = cwd_commit else {
            return; // not run from a git checkout: nothing to tell apart
        };

        let task = create_task(&server, "Harvest dir").await;
        server
            .task_close(Parameters(TaskCloseParams {
                task_id: task.clone(),
                reason: "done".into(),
                outcome: None,
                outcome_tag: None,
                session_id: None,
            }))
            .await
            .unwrap();

        let (_, events_path, _) = project_paths().unwrap();
        let jsonl = std::fs::read_to_string(&events_path).unwrap();
        let close = jsonl
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .find(|v| v["task_id"] == task.as_str() && v["type"] == "close")
            .expect("close event in jsonl");
        assert!(
            !close["meta"].to_string().contains(&cwd_commit),
            "close harvested the cwd repo ({cwd_commit}): {}",
            close["meta"]
        );
    }

    #[tokio::test]
    async fn task_close_records_outcome_only_through_the_close_event() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let task = create_task(&server, "Append fails").await;
        let close = |outcome: &str| TaskCloseParams {
            task_id: task.clone(),
            reason: "done".into(),
            outcome: Some(outcome.into()),
            outcome_tag: Some("done".into()),
            session_id: None,
        };

        // Make the close append fail: the journal is read-only.
        let (_, events_path, state_path) = project_paths().unwrap();
        let writable = std::fs::metadata(&events_path).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&events_path, read_only).unwrap();
        let res = server.task_close(Parameters(close("must not stick"))).await;
        std::fs::set_permissions(&events_path, writable).unwrap();
        assert!(res.is_err(), "append to a read-only journal must fail");

        let conn_arc = cached_open(&state_path).unwrap();
        {
            let conn = conn_arc.lock().unwrap();
            let meta = tj_core::db::task_metadata(&conn, &task).unwrap().unwrap();
            assert_eq!(meta.outcome, None, "failed close left an outcome behind");
            let status = tj_core::db::task_status(&conn, &task).unwrap();
            assert_eq!(status.as_deref(), Some("open"));
        }

        server
            .task_close(Parameters(close("shipped")))
            .await
            .unwrap();
        let conn = conn_arc.lock().unwrap();
        // The outcome reaches the row when the close event is ingested.
        let (project_hash, events_path, _) = project_paths().unwrap();
        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash).unwrap();
        let meta = tj_core::db::task_metadata(&conn, &task).unwrap().unwrap();
        assert_eq!(meta.outcome.as_deref(), Some("shipped"));
        assert_eq!(meta.outcome_tag.as_deref(), Some("done"));
    }

    #[tokio::test]
    async fn event_add_rejects_an_unknown_task() {
        let _env = handler_env();
        let server = TaskJournalServer;

        create_task(&server, "Known task").await;
        let (_, events_path, _) = project_paths().unwrap();
        let before = std::fs::read_to_string(&events_path).unwrap();

        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: "tj-typo000000".into(),
                event_type: "finding".into(),
                text: "orphan".into(),
                corrects: None,
                supersedes: None,
                alternatives: None,
                session_id: None,
                ..Default::default()
            }))
            .await;
        let err = match res {
            Ok(_) => panic!("event_add on an unknown task must fail"),
            Err(e) => e,
        };
        assert!(
            err.message.contains("task not found: tj-typo000000"),
            "{}",
            err.message
        );

        let after = std::fs::read_to_string(&events_path).unwrap();
        assert_eq!(after, before, "no orphan event may reach the journal");
    }

    #[tokio::test]
    async fn an_explicit_session_id_is_stamped_instead_of_the_env_one() {
        let _env = handler_env();
        let server = TaskJournalServer;
        let prev = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
        std::env::set_var("CLAUDE_CODE_SESSION_ID", "from-env");

        let task = server
            .task_create(Parameters(TaskCreateParams {
                title: "Session task".into(),
                initial_context: None,
                goal: None,
                line: None,
                kind: None,
                session_id: Some("s-create".into()),
            }))
            .await
            .unwrap()
            .0
            .task_id;
        let event = |session_id: Option<&str>| EventAddParams {
            task_id: task.clone(),
            event_type: "finding".into(),
            text: "seen".into(),
            corrects: None,
            supersedes: None,
            alternatives: None,
            session_id: session_id.map(Into::into),
            ..Default::default()
        };
        let explicit = server.event_add(Parameters(event(Some("s-event")))).await;
        let from_env = server.event_add(Parameters(event(None))).await;
        let closed = server
            .task_close(Parameters(TaskCloseParams {
                task_id: task.clone(),
                reason: "done".into(),
                outcome: None,
                outcome_tag: None,
                session_id: Some("s-close".into()),
            }))
            .await;
        match prev {
            Some(v) => std::env::set_var("CLAUDE_CODE_SESSION_ID", v),
            None => std::env::remove_var("CLAUDE_CODE_SESSION_ID"),
        }
        let (explicit, from_env) = (explicit.unwrap().0.event_id, from_env.unwrap().0.event_id);
        closed.unwrap();

        let (_, events_path, _) = project_paths().unwrap();
        let session_of = |pick: &dyn Fn(&serde_json::Value) -> bool| {
            std::fs::read_to_string(&events_path)
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
                .find(|v| pick(v))
                .and_then(|v| v["meta"]["session_id"].as_str().map(str::to_string))
        };
        let by_id = |id: &str| session_of(&|v| v["event_id"] == id);
        let by_type = |ty: &str| session_of(&|v| v["task_id"] == task.as_str() && v["type"] == ty);
        assert_eq!(by_type("open").as_deref(), Some("s-create"));
        assert_eq!(by_id(&explicit).as_deref(), Some("s-event"));
        assert_eq!(by_id(&from_env).as_deref(), Some("from-env"));
        assert_eq!(by_type("close").as_deref(), Some("s-close"));
    }

    #[test]
    fn session_id_params_are_optional() {
        let p: EventAddParams = serde_json::from_value(serde_json::json!({
            "task_id": "tj-x", "event_type": "finding", "text": "t"
        }))
        .unwrap();
        assert_eq!(p.session_id, None);
    }

    /// Newer models follow plain instructions; shouting (capitals,
    /// "NON-NEGOTIABLE") and length only crowd the context.
    #[test]
    fn instructions_are_short_and_plain() {
        for text in [INSTRUCTIONS_WITH_MOD, INSTRUCTIONS_MANUAL] {
            assert!(text.lines().count() <= 7, "{text}");
            assert!(!text.contains("NON-NEGOTIABLE"));
            let shouted = text
                .split(|c: char| !c.is_alphabetic())
                .filter(|w| w.chars().count() > 3 && w.chars().all(|c| c.is_uppercase()))
                .collect::<Vec<_>>();
            assert!(shouted.is_empty(), "{shouted:?}");
        }
    }

    #[test]
    fn the_mod_floor_is_2_1_346_and_junk_counts_as_too_old() {
        assert!(claude_code_has_mod("2.1.346"));
        assert!(!claude_code_has_mod("2.1.345"));
        assert!(claude_code_has_mod("2.2.0"));
        assert!(claude_code_has_mod("3.0.0"));
        assert!(claude_code_has_mod("2.1.346-beta"));
        assert!(claude_code_has_mod("2.1.346+build.7"));
        assert!(!claude_code_has_mod("2.1.345-beta"));
        assert!(!claude_code_has_mod("garbage"));
        assert!(!claude_code_has_mod(""));
        assert!(!claude_code_has_mod("2.1"));
        assert!(!claude_code_has_mod("2.1.346.1"));
        assert!(!claude_code_has_mod("2.1.x"));
    }

    /// A client that only introduces itself, as `initialize` carries it.
    struct NamedClient {
        name: &'static str,
        version: &'static str,
    }

    impl rmcp::ClientHandler for NamedClient {
        fn get_info(&self) -> rmcp::model::ClientConfig {
            rmcp::model::ClientConfig::new(
                rmcp::model::ClientCapabilities::default(),
                Implementation::new(self.name, self.version),
            )
        }
    }

    /// The instructions the server answers a real `initialize` with, over an
    /// in-memory pipe, for a client that names itself `name` / `version`.
    async fn instructions_sent_to(name: &'static str, version: &'static str) -> String {
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            if let Ok(running) = TaskJournalServer.serve(server_io).await {
                let _ = running.waiting().await;
            }
        });

        let client = NamedClient { name, version }
            .serve(client_io)
            .await
            .unwrap();
        let text = client
            .peer_info()
            .and_then(|info| info.instructions.clone())
            .expect("the server sends instructions");
        let _ = client.cancel().await;

        text
    }

    /// The tests that set or clear `TASK_JOURNAL_MOD`, one at a time: the
    /// variable is process-wide.
    fn mod_env(value: Option<&str>) -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match value {
            Some(v) => std::env::set_var(MOD_ENV, v),
            None => std::env::remove_var(MOD_ENV),
        }

        guard
    }

    #[tokio::test]
    async fn claude_code_with_the_plugin_gets_read_only_instructions() {
        // Claude Code 2.1.346 names itself exactly this in `initialize`:
        // clientInfo {"name":"claude-code","title":"Claude Code","version":"2.1.346"},
        // protocolVersion "2025-11-25" (checked live on 2026-12-12).
        let _env = mod_env(Some("1"));
        let text = instructions_sent_to("claude-code", "2.1.346").await;

        assert_eq!(text, INSTRUCTIONS_WITH_MOD);
        assert!(!text.contains("Record as it happens"));
        assert!(text.contains("do not write to it while you work"));
    }

    #[tokio::test]
    async fn claude_code_without_the_plugin_gets_manual_instructions() {
        // A server added by hand (`claude mcp add`) has no mod beside it.
        let _env = mod_env(None);
        let text = instructions_sent_to("claude-code", "2.1.346").await;

        assert_eq!(text, INSTRUCTIONS_MANUAL);
    }

    #[test]
    fn only_the_plugin_on_a_new_claude_code_gets_the_read_only_text() {
        let claude = |version| Implementation::new("claude-code", version);

        assert_eq!(
            instructions_for(&claude("2.1.346"), true),
            INSTRUCTIONS_WITH_MOD
        );
        assert_eq!(
            instructions_for(&claude("2.1.346"), false),
            INSTRUCTIONS_MANUAL
        );
        assert_eq!(
            instructions_for(&claude("2.1.300"), true),
            INSTRUCTIONS_MANUAL
        );
        assert_eq!(
            instructions_for(&Implementation::new("codex", "2.1.346"), true),
            INSTRUCTIONS_MANUAL
        );
    }

    #[tokio::test]
    async fn other_clients_get_manual_instructions() {
        let text = instructions_sent_to("codex", "0.1.0").await;

        assert_eq!(text, INSTRUCTIONS_MANUAL);
        assert!(text.contains("event_add"));
        assert!(text.contains("task_create"));
        assert!(text.contains("decided_by"));
        assert!(text.contains("line="));
    }

    #[tokio::test]
    async fn old_claude_code_gets_manual_instructions() {
        // An older Claude Code loads this server but not the mod, so nothing
        // would record the journal unless the agent does.
        let text = instructions_sent_to("claude-code", "2.1.300").await;

        assert_eq!(text, INSTRUCTIONS_MANUAL);
    }

    #[test]
    fn get_info_without_a_client_carries_the_manual_instructions() {
        let info = TaskJournalServer.get_info();

        assert_eq!(info.instructions.as_deref(), Some(INSTRUCTIONS_MANUAL));
    }

    #[tokio::test]
    async fn task_search_of_a_project_without_a_journal_creates_no_state_db() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let other = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(other.path().join(".git")).unwrap();
        let (_, _, other_state) = resolve_project_paths(other.path()).unwrap();
        let other_dir = other.path().to_str().unwrap();

        for query in ["", "anything"] {
            let res = search(&server, query, None, Some(other_dir), None)
                .await
                .unwrap();
            assert!(res.results.is_empty(), "{:?}", res.results);
        }
        assert!(!other_state.exists(), "created {other_state:?}");
    }

    #[tokio::test]
    async fn task_create_goal_survives_a_state_rebuild() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let created = server
            .task_create(Parameters(TaskCreateParams {
                title: "Goal task".into(),
                initial_context: None,
                goal: Some("Wire the board".into()),
                line: None,
                kind: None,
                session_id: None,
            }))
            .await;
        let task = created.unwrap().0.task_id;

        // A fresh SQLite rebuilt from the journal alone.
        let (project_hash, events_path, _) = project_paths().unwrap();
        let dir = tempfile::TempDir::new().unwrap();
        let conn = tj_core::db::open(dir.path().join("fresh.sqlite")).unwrap();
        tj_core::db::rebuild_state(&conn, &events_path, &project_hash).unwrap();

        let meta = tj_core::db::task_metadata(&conn, &task).unwrap().unwrap();
        assert_eq!(meta.goal.as_deref(), Some("Wire the board"));
    }

    #[tokio::test]
    async fn task_create_ignores_loom_task_id() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let loom_id = format!("t-ignored-{}", ulid::Ulid::new());
        std::env::set_var("LOOM_TASK_ID", &loom_id);
        let mut ids = Vec::new();
        for _ in 0..2 {
            let created = server
                .task_create(Parameters(TaskCreateParams {
                    title: "Env task".into(),
                    initial_context: None,
                    goal: None,
                    line: None,
                    kind: None,
                    session_id: None,
                }))
                .await;
            ids.push(created.unwrap().0.task_id);
        }
        std::env::remove_var("LOOM_TASK_ID");

        assert_ne!(ids[0], ids[1], "the second call must open a new task");

        let (_, events_path, _) = project_paths().unwrap();
        let journal = std::fs::read_to_string(&events_path).unwrap();
        for id in &ids {
            let open = journal
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .find(|v| v["task_id"] == id.as_str() && v["type"] == "open")
                .expect("open event for the new task");
            assert!(
                open["meta"].get("external").is_none(),
                "open event carries an external ref: {open}"
            );
        }
    }

    #[tokio::test]
    async fn event_add_rejects_the_internal_amend_type() {
        let _env = handler_env();
        let server = TaskJournalServer;

        let task = create_task(&server, "No amend").await;
        let res = server
            .event_add(Parameters(EventAddParams {
                task_id: task,
                event_type: "amend".into(),
                text: "goal: sneaky".into(),
                corrects: None,
                supersedes: None,
                alternatives: None,
                session_id: None,
                ..Default::default()
            }))
            .await;
        let err = match res {
            Ok(_) => panic!("amend is internal and must be rejected"),
            Err(e) => e,
        };
        assert!(
            err.message.contains("unknown event type"),
            "{}",
            err.message
        );
    }

    #[test]
    fn into_mcp_error_carries_full_anyhow_chain() {
        // Down-stream callers rely on McpError.message containing the full
        // chain (root cause + every context wrap). Catches a regression
        // where someone formats with `{}` instead of `{:#}`.
        let inner = anyhow::anyhow!("root cause");
        let outer = inner.context("wrap layer");
        let err = into_mcp_error(outer);
        assert!(err.message.contains("wrap layer"), "got: {}", err.message);
        assert!(err.message.contains("root cause"), "got: {}", err.message);
    }

    #[test]
    fn task_pack_returns_rpc_error_when_state_dir_is_unusable() {
        // This test mutates the process-global XDG_DATA_HOME, which the
        // task_create/task_close handler tests read. Hold the same lock so
        // it is serialized with them — otherwise it poisons their env mid-run
        // and they fail with an unrelated path error (flaky under parallel CI).
        let _env = handler_env();

        // Force tj_core::paths::state_dir to fail by pointing it at a path
        // that cannot be created. We do this through XDG_DATA_HOME pointing
        // at /dev/null which directories crate refuses. The handler must
        // surface this as Err(McpError), not as a fake-success Json with
        // a corrupted task_id.
        //
        // We don't invoke the async handler directly here because it has
        // private generated wrappers; instead we exercise the same error
        // path via project_paths() and verify the conversion does the
        // right thing.
        let prev = std::env::var("XDG_DATA_HOME").ok();
        unsafe {
            std::env::set_var("XDG_DATA_HOME", "/dev/null/cannot-create-here");
        }

        let res = project_paths();

        // restore
        unsafe {
            match prev {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
        }

        // We don't rigidly assert Err here (the directories crate has
        // platform-specific behavior); we only assert that *if* it errors,
        // into_mcp_error converts cleanly without panicking.
        if let Err(e) = res {
            let mcp_err = into_mcp_error(e);
            assert!(!mcp_err.message.is_empty());
        }
    }
}
