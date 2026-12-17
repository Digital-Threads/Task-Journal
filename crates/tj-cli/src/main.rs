use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::path::PathBuf;

/// Diagnostic snapshot returned by `task-journal doctor`. Fields are
/// stable enough for scripting against `--json`. `issues` is the empty
/// list when everything looks healthy.
#[derive(Serialize)]
struct DoctorReport {
    task_journal_version: &'static str,
    data_dir: PathBuf,
    events_dir: PathBuf,
    state_dir: PathBuf,
    events_dir_writable: bool,
    state_dir_writable: bool,
    known_projects: Vec<String>,
    schema_versions_applied: Vec<i64>,
    /// Hard problems that block normal use (non-writable dirs, broken
    /// schema, missing files, etc.). A non-empty `issues` list causes
    /// `task-journal doctor` to exit with code 1.
    issues: Vec<String>,
    /// Soft observations: install hints, optional dependencies missing,
    /// configuration suggestions. Always exits 0 even if non-empty —
    /// these are informational, not errors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
}

/// What `task-journal rules` prints: schema `tj-rules/1`.
#[derive(Serialize)]
struct RulesReport {
    schema: &'static str,
    /// The working copy the rules' paths start from.
    root: String,
    /// Every spelling of `root`: itself, then the one through the symbolic
    /// link the session's folder was opened by, if any; then the root of
    /// every other working copy of the project (its main checkout and its
    /// worktrees).
    roots: Vec<String>,
    rules: Vec<tj_core::scope::Rule>,
}

/// What `task-journal capture` prints: schema `tj-capture/1`.
#[derive(Serialize)]
struct CaptureReport {
    schema: &'static str,
    written: usize,
    dropped: Vec<tj_core::capture::Dropped>,
    /// Line rules written with neither files nor a topic.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unmarked: Vec<String>,
    state: tj_core::session_state::SessionState,
}

impl DoctorReport {
    fn print_human(&self) {
        println!("task-journal doctor");
        println!("  version          {}", self.task_journal_version);
        println!("  data dir         {}", self.data_dir.display());
        println!(
            "  events dir       {} ({})",
            self.events_dir.display(),
            if self.events_dir_writable {
                "writable"
            } else {
                "NOT writable"
            }
        );
        println!(
            "  state dir        {} ({})",
            self.state_dir.display(),
            if self.state_dir_writable {
                "writable"
            } else {
                "NOT writable"
            }
        );
        println!("  known projects   {}", self.known_projects.len());
        if !self.schema_versions_applied.is_empty() {
            let v: Vec<String> = self
                .schema_versions_applied
                .iter()
                .map(|n| format!("v{n:03}"))
                .collect();
            println!("  schema (current) {}", v.join(", "));
        }
        if !self.notes.is_empty() {
            println!("\nℹ {} note(s):", self.notes.len());
            for n in &self.notes {
                println!("  - {n}");
            }
        }
        if self.issues.is_empty() {
            println!("\n✓ all checks passed");
        } else {
            println!("\n✗ {} issue(s):", self.issues.len());
            for i in &self.issues {
                println!("  - {i}");
            }
        }
    }
}

fn dir_writable(dir: &std::path::Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".tj-doctor-write-probe");
    let r = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(&probe);
    r
}

/// Read a project's JSONL event log. Malformed lines are skipped with a
/// warning on stderr, the same policy as `rebuild_state`, so one bad line
/// cannot abort a read-only command.
fn read_events_lenient(
    path: &std::path::Path,
    command: &str,
) -> Result<Vec<tj_core::event::Event>> {
    let body = std::fs::read_to_string(path)?;
    let mut events = Vec::new();

    for (i, line) in body.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(line) {
            Ok(e) => events.push(e),
            Err(err) => eprintln!(
                "warning: skipping malformed JSONL line {} in {command}: {err}",
                i + 1
            ),
        }
    }

    Ok(events)
}

/// Move all on-disk data for one project_hash to another. Used by the
/// `migrate-project` subcommand when a project's directory has been
/// moved on disk and the canonical-path hash no longer matches.
fn run_migrate_project(from: &std::path::Path, to: &std::path::Path, force: bool) -> Result<()> {
    let from_hash = tj_core::project_hash::from_path(from)
        .with_context(|| format!("compute project_hash for --from {from:?}"))?;
    let to_hash = tj_core::project_hash::from_path(to)
        .with_context(|| format!("compute project_hash for --to {to:?}"))?;

    if from_hash == to_hash {
        anyhow::bail!(
            "--from and --to resolve to the same project_hash ({from_hash}) — nothing to migrate"
        );
    }

    let events_dir = tj_core::paths::events_dir()?;
    let state_dir = tj_core::paths::state_dir()?;
    // (source, destination) tuples to attempt to rename. The SQLite runs in
    // WAL mode, so its `-wal` / `-shm` sidecars travel with it.
    let pairs = [
        (
            events_dir.join(format!("{from_hash}.jsonl")),
            events_dir.join(format!("{to_hash}.jsonl")),
        ),
        (
            state_dir.join(format!("{from_hash}.sqlite")),
            state_dir.join(format!("{to_hash}.sqlite")),
        ),
        (
            state_dir.join(format!("{from_hash}.sqlite-wal")),
            state_dir.join(format!("{to_hash}.sqlite-wal")),
        ),
        (
            state_dir.join(format!("{from_hash}.sqlite-shm")),
            state_dir.join(format!("{to_hash}.sqlite-shm")),
        ),
    ];

    // Pre-flight: refuse overwrite of any destination unless --force.
    if !force {
        for (_src, dst) in &pairs {
            if dst.exists() {
                anyhow::bail!(
                    "destination already exists: {} — pass --force to overwrite",
                    dst.display()
                );
            }
        }
    }

    // Fold uncheckpointed writes into the main file before it moves. When
    // no one else holds the DB, closing this connection also deletes the
    // sidecars; any that survive are moved with it below.
    let src_state_path = state_dir.join(format!("{from_hash}.sqlite"));
    if src_state_path.exists() {
        let conn = rusqlite::Connection::open(&src_state_path)?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .with_context(|| format!("checkpoint WAL of {src_state_path:?}"))?;
    }

    // --force: the JSONL is the source of truth, so keep the journal being
    // replaced. A copy, so a failed move still leaves the destination intact.
    let (src_jsonl, dst_jsonl) = &pairs[0];
    let mut backup = None;
    if src_jsonl.exists() && dst_jsonl.metadata().is_ok_and(|m| m.len() > 0) {
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        let bak = dst_jsonl.with_file_name(format!("{to_hash}.jsonl.bak-{stamp}"));
        std::fs::copy(dst_jsonl, &bak).with_context(|| format!("back up {dst_jsonl:?}"))?;
        backup = Some(bak);
    }

    // --force: a destination `-wal` / `-shm` belongs to the database being
    // replaced. Left next to the one moving in, SQLite would replay it into
    // it; the source's own sidecars, if any, are moved in below.
    if src_state_path.exists() {
        for suffix in ["-wal", "-shm"] {
            let stale = state_dir.join(format!("{to_hash}.sqlite{suffix}"));
            if stale.exists() {
                std::fs::remove_file(&stale).with_context(|| format!("remove {stale:?}"))?;
            }
        }
    }

    let mut moved: Vec<String> = Vec::new();
    for (src, dst) in &pairs {
        if !src.exists() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // No remove-then-rename: rename replaces an existing destination
        // atomically (POSIX rename, MOVEFILE_REPLACE_EXISTING on Windows), so
        // a failed move under --force leaves the destination intact.
        std::fs::rename(src, dst).with_context(|| format!("rename {src:?} -> {dst:?}"))?;
        moved.push(dst.display().to_string());
    }

    // Re-key the project_hash columns inside the (now renamed) SQLite.
    let new_state_path = state_dir.join(format!("{to_hash}.sqlite"));
    if new_state_path.exists() {
        let conn = tj_core::db::open(&new_state_path)?;
        for table in ["tasks", "index_state"] {
            conn.execute(
                &format!("UPDATE {table} SET project_hash = ?1 WHERE project_hash = ?2"),
                rusqlite::params![to_hash, from_hash],
            )?;
        }
    }

    if moved.is_empty() {
        println!("no on-disk data found for project_hash {from_hash} — nothing to migrate");
    } else {
        println!("migrated {} file(s):", moved.len());
        for path in moved {
            println!("  {path}");
        }
        println!("  project_hash {from_hash} -> {to_hash}");
    }
    if let Some(bak) = backup {
        println!("kept the replaced journal as {}", bak.display());
    }
    Ok(())
}

/// Minimal HTML attribute/text escape. Five characters cover the body of
/// `text/html` for our use case (no script context, no URL emission).
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

const HTML_TIMELINE_CSS: &str = r#"
:root { color-scheme: light dark; --fg:#222; --bg:#fafafa; --muted:#666; --accent:#0366d6; }
@media (prefers-color-scheme: dark) { :root { --fg:#eee; --bg:#1a1a1a; --muted:#999; --accent:#58a6ff; } }
* { box-sizing: border-box; }
body { font: 14px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
       color: var(--fg); background: var(--bg); margin: 0; padding: 1.5rem; }
header h1 { margin: 0 0 1.5rem; font-size: 1.4rem; }
article { margin-bottom: 2rem; padding: 1rem 1.25rem; background: rgba(127,127,127,0.07);
          border-radius: 6px; }
article h2 { margin: 0; font-size: 1.05rem; font-weight: 600; }
.tid { font-family: ui-monospace, "SF Mono", Menlo, Consolas, monospace;
       color: var(--accent); margin-right: 0.4em; }
.meta { color: var(--muted); font-size: 0.85rem; margin: 0.25rem 0 0.75rem; }
ol.timeline { list-style: none; margin: 0; padding-left: 0; }
ol.timeline li { padding: 0.4rem 0; border-top: 1px solid rgba(127,127,127,0.15); }
ol.timeline li:first-child { border-top: none; }
time { font-family: ui-monospace, monospace; color: var(--muted); margin-right: 0.6em; }
.type { display: inline-block; padding: 0 0.35em; margin-right: 0.4em; border-radius: 3px;
        font-size: 0.75rem; text-transform: uppercase; letter-spacing: 0.05em;
        background: rgba(127,127,127,0.15); }
.type-decision { background: rgba(3,102,214,0.18); color: var(--accent); }
.type-rejection { background: rgba(214,3,3,0.18); }
.type-evidence { background: rgba(40,167,69,0.18); }
.type-finding { background: rgba(255,166,0,0.20); }
"#;

/// Title and status of one task for the md/html export, folded over its
/// events with the same rules as the SQLite projection
/// (`tj_core::db::upsert_task_from_event`): the first `open` sets the title,
/// a later `rename` replaces it, and the last `close`/`reopen` decides status.
fn export_title_and_status(task_events: &[&tj_core::event::Event]) -> (String, &'static str) {
    use tj_core::event::EventType;

    let mut title: Option<String> = None;
    let mut status = "open";

    for e in task_events {
        let named = || {
            e.meta
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(&e.text)
                .to_string()
        };
        match e.event_type {
            EventType::Open if title.is_none() => title = Some(named()),
            EventType::Rename if title.is_some() => title = Some(named()),
            EventType::Close => status = "closed",
            EventType::Reopen => status = "open",
            _ => {}
        }
    }

    (title.unwrap_or_else(|| "(untitled)".into()), status)
}

fn render_html_timeline(events: &[&tj_core::event::Event]) -> String {
    use std::collections::BTreeMap;

    let mut tasks: BTreeMap<String, Vec<&tj_core::event::Event>> = BTreeMap::new();
    for e in events {
        tasks.entry(e.task_id.clone()).or_default().push(e);
    }

    let mut out = String::new();
    out.push_str("<!doctype html>\n");
    out.push_str("<html lang=\"en\"><head>");
    out.push_str("<meta charset=\"utf-8\">");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    out.push_str("<title>Task Journal — Export</title>");
    out.push_str("<style>");
    out.push_str(HTML_TIMELINE_CSS);
    out.push_str("</style>");
    out.push_str("</head><body>");
    out.push_str("<header><h1>Task Journal — Export</h1></header>");
    out.push_str("<main>");

    for (task_id, task_events) in &tasks {
        let (title, status) = export_title_and_status(task_events);

        let created = task_events
            .first()
            .map(|e| e.timestamp.as_str())
            .unwrap_or("?");

        out.push_str("<article>");
        out.push_str(&format!(
            "<h2><span class=\"tid\">{}</span>{}</h2>",
            html_escape(task_id),
            html_escape(&title)
        ));
        out.push_str(&format!(
            "<p class=\"meta\">status: {} · created: {}</p>",
            status,
            html_escape(created)
        ));
        out.push_str("<ol class=\"timeline\">");
        for e in task_events {
            let etype = serde_json::to_value(e.event_type)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "unknown".into());
            out.push_str(&format!(
                "<li class=\"event\"><time>{}</time>\
                 <span class=\"type type-{}\">{}</span>{}</li>",
                html_escape(&e.timestamp),
                html_escape(&etype),
                html_escape(&etype),
                html_escape(&e.text)
            ));
        }
        out.push_str("</ol>");
        out.push_str("</article>");
    }

    out.push_str("</main></body></html>\n");
    out
}

/// The files older versions wrote hook entries into. A profile's own Claude
/// Code settings (`CLAUDE_CONFIG_DIR`) come first, then the default
/// `~/.claude/settings.json`, each file once; Codex has `CODEX_HOME` or
/// `~/.codex`. Home is found as Claude Code finds it: `HOME` on Unix,
/// `USERPROFILE` on Windows.
fn hook_config_files() -> Vec<PathBuf> {
    let env_dir = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = std::env::home_dir();

    let mut claude: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env_dir("CLAUDE_CONFIG_DIR") {
        claude.push(PathBuf::from(dir).join("settings.json"));
    }
    if let Some(home) = &home {
        claude.push(home.join(".claude").join("settings.json"));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    for path in claude {
        let same = |other: &PathBuf| match (path.canonicalize(), other.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => *other == path,
        };
        if !files.iter().any(same) {
            files.push(path);
        }
    }

    match (env_dir("CODEX_HOME"), &home) {
        (Some(dir), _) => files.push(PathBuf::from(dir).join("hooks.json")),
        (None, Some(home)) => files.push(home.join(".codex").join("hooks.json")),
        (None, None) => {}
    }

    files
}

/// A settings / hooks file as `doctor` sees it.
enum HookFile {
    Missing,
    /// Does not parse as a JSON object; the message names the problem.
    Unreadable(String),
    /// Parsed; `cleaned` is the object without task-journal's entries.
    Parsed {
        original: serde_json::Map<String, serde_json::Value>,
        cleaned: serde_json::Map<String, serde_json::Value>,
    },
}

fn read_hook_file(path: &std::path::Path) -> HookFile {
    let body = match std::fs::read_to_string(path) {
        Ok(body) => body,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return HookFile::Missing,
        Err(e) => return HookFile::Unreadable(e.to_string()),
    };

    match serde_json::from_str::<serde_json::Value>(&body) {
        Ok(serde_json::Value::Object(original)) => {
            let mut cleaned = original.clone();
            remove_task_journal_hooks(&mut cleaned);
            HookFile::Parsed { original, cleaned }
        }
        Ok(_) => HookFile::Unreadable("not a JSON object".into()),
        Err(e) => HookFile::Unreadable(e.to_string()),
    }
}

/// Writes the cleaned object over `path`, keeping what was there as
/// `<path>.bak-<YYYYMMDDHHMMSS>` (local time). The copy is created new, so an
/// existing file of that name stops the fix before the original is touched;
/// the original is replaced only by a rename of a finished temp file, so a
/// crash never leaves half a file.
fn fix_hook_file(
    path: &std::path::Path,
    cleaned: &serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    use std::io::Write;

    // A linked settings file (dotfiles managers do this) is fixed where it
    // really lives; renaming over the link would replace it with a plain file.
    let target = path
        .canonicalize()
        .with_context(|| format!("resolve {}", path.display()))?;
    let dir = target
        .parent()
        .with_context(|| format!("{} has no parent directory", target.display()))?;

    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S");
    let mut backup_name = target.file_name().unwrap_or_default().to_os_string();
    backup_name.push(format!(".bak-{stamp}"));
    let backup = dir.join(backup_name);

    let mut source =
        std::fs::File::open(&target).with_context(|| format!("open {}", target.display()))?;
    let original = source.metadata()?;
    let original_len = original.len();

    // The copy and the new file are created with the original's permission
    // bits, before any content is written: settings can hold tokens and may be
    // owner-only. `set_permissions` then makes the mode exact, as the umask
    // can mask bits off at creation.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(
        &mut options,
        std::os::unix::fs::PermissionsExt::mode(&original.permissions()) & 0o777,
    );
    let mut copy = options
        .open(&backup)
        .with_context(|| format!("create the backup {}", backup.display()))?;
    copy.set_permissions(original.permissions())
        .with_context(|| format!("set the mode of the backup {}", backup.display()))?;
    std::io::copy(&mut source, &mut copy)
        .with_context(|| format!("copy {} to {}", target.display(), backup.display()))?;
    copy.sync_all()?;
    drop(copy);
    // Windows cannot replace a file that is still open.
    drop(source);
    let backup_len = std::fs::metadata(&backup)
        .with_context(|| format!("check the backup {}", backup.display()))?
        .len();
    if backup_len != original_len {
        anyhow::bail!(
            "the backup {} is {backup_len} bytes, the original {original_len}: \
             {} left untouched",
            backup.display(),
            target.display()
        );
    }

    let mut body = serde_json::to_string_pretty(cleaned)?;
    body.push('\n');
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("create a temp file in {}", dir.display()))?;
    tmp.as_file()
        .set_permissions(original.permissions())
        .with_context(|| format!("set the mode of {}", tmp.path().display()))?;
    tmp.write_all(body.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target)
        .map_err(|e| e.error)
        .with_context(|| format!("replace {}", target.display()))?;

    eprintln!("removed task-journal hooks from {}", target.display());
    eprintln!("  copy of the old file: {}", backup.display());

    Ok(())
}

fn run_doctor(fix: bool) -> Result<DoctorReport> {
    let mut issues: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    // 1. hooks that versions before 1.0 left in Claude Code / Codex config.
    // With --fix they are removed first, then checked again like any other.
    let hook_files = hook_config_files();
    if fix {
        for path in &hook_files {
            if let HookFile::Parsed { original, cleaned } = read_hook_file(path) {
                if original != cleaned {
                    fix_hook_file(path, &cleaned)?;
                }
            }
        }
    }
    for path in &hook_files {
        match read_hook_file(path) {
            HookFile::Missing => {}
            HookFile::Unreadable(why) => {
                issues.push(format!("cannot read {}: {why}", path.display()));
            }
            HookFile::Parsed { original, cleaned } => {
                if original != cleaned {
                    issues.push(format!(
                        "hook entries or settings left by an older task-journal in {} \
                         — remove them with `task-journal doctor --fix`",
                        path.display()
                    ));
                }
            }
        }
    }

    // 2. data dir + sub-dir writability
    let data_dir = tj_core::paths::data_dir()?;
    let events_dir = tj_core::paths::events_dir()?;
    let state_dir = tj_core::paths::state_dir()?;
    let events_dir_writable = dir_writable(&events_dir);
    let state_dir_writable = dir_writable(&state_dir);
    if !events_dir_writable {
        issues.push(format!("events dir not writable: {}", events_dir.display()));
    }
    if !state_dir_writable {
        issues.push(format!("state dir not writable: {}", state_dir.display()));
    }

    // 3. known projects (from state dir SQLite stems)
    let known_projects = tj_core::db::list_all_projects(&state_dir).unwrap_or_default();

    // 4. schema versions for the current cwd's project (if any).
    let schema_versions_applied = (|| -> Result<Vec<i64>> {
        let cwd = std::env::current_dir()?;
        let project_hash = tj_core::project_hash::from_path(&cwd)?;
        let state_path = state_dir.join(format!("{project_hash}.sqlite"));
        if !state_path.exists() {
            return Ok(Vec::new());
        }
        let conn = tj_core::db::open(&state_path)?;
        let mut stmt = conn.prepare("SELECT version FROM schema_migrations ORDER BY version")?;
        let v: Vec<i64> = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    })()
    .unwrap_or_default();

    // 5. a journal kept by an earlier version sits next to the new one
    if tj_core::legacy::looks_like_old_journal(&tj_core::paths::legacy_dir()?) {
        notes.push("old journal kept as archive; pack it with `task-journal archive`".into());
    }

    Ok(DoctorReport {
        task_journal_version: env!("CARGO_PKG_VERSION"),
        data_dir,
        events_dir,
        state_dir,
        events_dir_writable,
        state_dir_writable,
        known_projects,
        schema_versions_applied,
        issues,
        notes,
    })
}

#[derive(Parser)]
#[command(name = "task-journal", version, about = "Task Journal CLI", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new task (writes an `open` event).
    Create {
        /// Task title (one line).
        title: String,
        /// Optional initial context paragraph.
        #[arg(long)]
        context: Option<String>,
        /// Optional one-line goal: what is this task trying to achieve?
        /// Renders prominently in `pack`.
        #[arg(long)]
        goal: Option<String>,
        /// Line id: the task joins that line. A line is a task that groups
        /// the tasks of one ongoing piece of work; it must be open.
        #[arg(long)]
        line: Option<String>,
        /// What to open: an ordinary `task`, or a `line` that groups tasks.
        #[arg(long, default_value = "task", value_parser = ["task", "line"])]
        kind: String,
    },
    /// Move a task into another line, or out of its line (writes an `amend`
    /// event).
    Move {
        task_id: String,
        /// The open line to move the task into.
        #[arg(long, conflicts_with = "no_line", required_unless_present = "no_line")]
        line: Option<String>,
        /// Take the task out of its line.
        #[arg(long)]
        no_line: bool,
    },
    /// Mark what a decision or rejection governs (its files and topic), or
    /// give a task in a line its topic. Writes an `amend` entry; the newest
    /// mark of a decision wins, and a part not given stays as it is.
    Mark {
        /// The event id of a decision or rejection, or a task id.
        id: String,
        /// Files and folders the decision governs, comma-separated, from the
        /// project root; a folder ends with `/`.
        #[arg(long, value_delimiter = ',')]
        files: Option<Vec<String>>,
        /// What it is about, in one or two words.
        #[arg(long)]
        topic: Option<String>,
    },
    /// The marked rules of the project's open lines, for the Claude Code
    /// mod: one line of JSON, schema `tj-rules/1`, with the root of the
    /// working copy their paths start from.
    Rules,
    /// List tasks for the current project.
    List {
        /// Render lines with their tasks indented under them, then the tasks
        /// that belong to no line.
        #[arg(long)]
        tree: bool,
    },
    /// Inspect events for a project.
    Events {
        #[command(subcommand)]
        action: EventsCmd,
    },
    /// Rebuild SQLite state from the JSONL log.
    RebuildState,
    /// Print the brief an agent reads when it attaches to a task.
    #[command(alias = "pack")]
    Brief {
        /// Task id (e.g. tj-7f3a).
        task_id: String,
        /// Output mode: brief|full (`compact` is the old name of `brief`).
        #[arg(long, default_value = "brief")]
        mode: String,
        /// Only what is new since this time (RFC 3339): for a session that
        /// read the brief already and comes back to the task.
        #[arg(long, conflicts_with = "mode")]
        since: Option<String>,
    },
    /// Append a typed event to a task.
    Event {
        task_id: String,
        /// Event type: finding, evidence, decision, rejection, constraint,
        /// correction, checkpoint, reopen, supersede, close, redirect.
        #[arg(long, name = "type")]
        r#type: String,
        /// Event text body.
        #[arg(long)]
        text: String,
        /// Optional event id this corrects (for type=correction).
        #[arg(long)]
        corrects: Option<String>,
        /// Optional id of the decision this replaces (for type=decision,
        /// rejection or supersede); the replaced decision is retired.
        #[arg(long)]
        supersedes: Option<String>,
        /// Why it was decided or rejected; required for decision and rejection.
        #[arg(long)]
        why: Option<String>,
        /// Who made the call: user, agent or together; required for decision
        /// and rejection.
        #[arg(long)]
        decided_by: Option<tj_core::passport::DecidedBy>,
        /// The request or problem this grew out of.
        #[arg(long)]
        grew_from: Option<String>,
        /// The user's own words that made the call, verbatim; only with
        /// `--decided-by user`. Longer than 300 characters is cut.
        #[arg(long)]
        quote: Option<String>,
        /// The options weighed, as a JSON array of {option, chosen, rationale}
        /// objects; only for a decision.
        #[arg(long)]
        alternatives: Option<String>,
        /// What a decision or rejection is about, in one or two words.
        #[arg(long)]
        topic: Option<String>,
        /// Pull requests the event is about, comma-separated.
        #[arg(long, value_delimiter = ',')]
        prs: Vec<String>,
        /// The next step; only for a checkpoint, whose text says where the
        /// work stopped.
        #[arg(long)]
        next: Option<String>,
        /// Session the event belongs to; defaults to the live session id
        /// (CLAUDE_CODE_SESSION_ID, then Codex's CODEX_THREAD_ID).
        #[arg(long)]
        session: Option<String>,
    },
    /// Print a session's journal state as JSON: its active task (the open
    /// task it last wrote to), that task's counts and latest entries, and
    /// how many tasks are open. Read by the Claude Code mod; schema
    /// `tj-state/2`.
    State {
        /// Session id; defaults to the live session id.
        #[arg(long)]
        session: Option<String>,
        /// Keep this task as the active one while it is open (the task the
        /// caller already shows), instead of the session's latest write.
        #[arg(long)]
        prefer: Option<String>,
    },
    /// Print the open tasks and lines a session could attach to, as one line
    /// of JSON: the session's current task with its recent entries, then up to
    /// 8 candidates, best match first. Reads the signs (`prompt`, `cwd`,
    /// `branch`, `files`) as JSON on stdin; empty stdin, or a terminal, means
    /// no signs. Read by the Claude Code mod; schema `tj-candidates/1`.
    Candidates {
        /// Session id; defaults to the live session id.
        #[arg(long)]
        session: Option<String>,
        /// Treat this task as the session's current one while it is open.
        #[arg(long)]
        prefer: Option<String>,
    },
    /// Write the mod's analysis of a conversation segment: the JSON on stdin
    /// (`{"tasks": [...]}`) becomes journal events. Prints one line of JSON:
    /// how many events were written, the entries dropped and why, and the
    /// session's state after it. Schema `tj-capture/1`.
    Capture {
        /// The session the segment belongs to.
        #[arg(long)]
        session: String,
        /// Path of the session's transcript file.
        #[arg(long, required_unless_present = "failed")]
        transcript: Option<String>,
        /// Start of the analysed segment.
        #[arg(long)]
        from: String,
        /// End of the analysed segment.
        #[arg(long)]
        to: String,
        /// Note a capture that failed before it reached the CLI (the mod got
        /// no reply, or no capture in it), and why. Reads no stdin and
        /// writes nothing to the journal.
        #[arg(long)]
        failed: Option<String>,
        /// The folder the session ran in, when it is gone (a worktree removed
        /// since): a full path under it is kept from it.
        #[arg(long)]
        gone: Option<String>,
    },
    /// The latest capture runs of this project, newest first: when, which
    /// session, how many entries went to which tasks, what was dropped and
    /// why, and the runs that failed. Every run of `capture` is noted.
    Captures {
        /// The runs of every project, each with its folder.
        #[arg(long)]
        all_projects: bool,
        /// How many runs to show.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// One JSON object per run, one per line.
        #[arg(long)]
        json: bool,
    },
    /// Print the conversation's words from a transcript after a time, as one
    /// line of JSON `{"text","to","compacted"}`: `user: …` / `assistant: …`
    /// replies, the tail when there is more than `--max-chars`. `to` is the
    /// time of the last reply taken (null when none), `compacted` the time of
    /// the last compaction after `--from` (null when none). Read by the Claude
    /// Code mod to capture a session from its transcript.
    Excerpt {
        /// Path of the session's transcript file.
        #[arg(long)]
        transcript: String,
        /// Take replies after this RFC 3339 time; empty means from the start.
        #[arg(long)]
        from: String,
        /// The most characters of text to return.
        #[arg(long, default_value_t = 60000)]
        max_chars: usize,
    },
    /// Close a task (writes a `close` event).
    Close {
        task_id: String,
        #[arg(long)]
        reason: Option<String>,
        /// One-line outcome: what shipped / why we stopped.
        #[arg(long)]
        outcome: Option<String>,
        /// Structured tag for the outcome: `done`, `abandoned`, or
        /// `superseded`. Free-form text via `--outcome` is the
        /// primary field; the tag is for filtering / aggregation.
        #[arg(long)]
        outcome_tag: Option<String>,
    },
    /// Reopen a previously closed task (writes a `reopen` event and
    /// flips status back to `open`). Use when the same scope comes
    /// back, e.g. a regression on a shipped fix or a follow-up bug
    /// that belongs in the original chain rather than a new task.
    Reopen {
        task_id: String,
        /// One-line reason for reopening (regression, follow-up, etc).
        #[arg(long)]
        reason: Option<String>,
    },
    /// Full-text search across events (FTS5).
    Search {
        /// Query string. Empty lists the tasks instead, newest first.
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Search across all projects on this machine, not just the cwd one.
        #[arg(long)]
        all_projects: bool,
        /// v0.10.3+: restrict matches to a single event type
        /// (`decision`, `evidence`, `finding`, `rejection`, ...).
        #[arg(long = "type", value_name = "TYPE")]
        event_type: Option<String>,
        /// Search the journal kept by versions before 1.0 (read-only):
        /// a case-insensitive substring of an entry's text, newest first.
        /// It reads the old logs of this project and of its git worktrees;
        /// with `--all-projects`, every old log.
        #[arg(long, conflicts_with = "event_type")]
        archive: bool,
    },
    /// The tasks where a file, a commit, a PR or a tracker id appears, then
    /// the decisions and rejections about it, newest first: the ones that
    /// have it in their refs or their mark or name it in their text.
    Why {
        /// A file path (relative or full), a commit hash (7 digits or more)
        /// or a PR (its number, `#number` or URL).
        what: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Decisions and rejections, newest first. `--by agent` lists the calls
    /// the agent made without the user, to review them.
    Decisions {
        /// Only the calls this party made: user, agent or together.
        #[arg(long)]
        by: Option<tj_core::passport::DecidedBy>,
        /// Only the calls from this day (YYYY-MM-DD, local time) or this time
        /// (RFC 3339) on.
        #[arg(long)]
        since: Option<String>,
        /// The calls of every project on this machine, not just this one.
        #[arg(long)]
        all_projects: bool,
        /// Only the rules: the decisions and rejections of lines themselves.
        #[arg(long)]
        rules: bool,
        /// Only the ones with no mark: no files and no topic.
        #[arg(long)]
        unmarked: bool,
        /// How many, newest first: 20 by default, every one with `--unmarked`.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Pack the journal kept by versions before 1.0 into
    /// `<data_dir>/archive-<date>.tar.gz` and verify it. The old files are
    /// removed only with `--delete`, and only after the check passed.
    Archive {
        /// Delete the old files once the archive has been verified.
        #[arg(long)]
        delete: bool,
    },
    /// Append a correction event referencing an earlier event_id.
    EventCorrect {
        #[arg(long)]
        corrects: String,
        #[arg(long)]
        task: String,
        #[arg(long)]
        text: String,
    },
    /// Export tasks as Markdown or JSON to stdout.
    Export {
        /// Output format: md, json.
        #[arg(long, default_value = "md")]
        format: String,
        /// Export specific task by ID (default: all open tasks).
        #[arg(long)]
        task: Option<String>,
        /// Project path override.
        #[arg(long)]
        project: Option<String>,
    },
    /// Self-check the install: data dirs, known projects, schema migrations,
    /// and hooks that versions before 1.0 left in Claude Code or Codex
    /// config. Exits 0 when all checks pass; 1 otherwise.
    Doctor {
        /// Emit a machine-readable JSON report instead of human text.
        #[arg(long)]
        json: bool,
        /// Remove the task-journal hooks older versions left in the Claude
        /// Code settings and Codex hooks files; other entries stay. Each
        /// changed file is copied to `<file>.bak-<YYYYMMDDHHMMSS>` first.
        #[arg(long)]
        fix: bool,
    },
    /// Re-key on-disk data when a project moved on disk. The project_hash
    /// is derived from the canonical path, so a moved project orphans its
    /// own data; this command renames the JSONL + SQLite files.
    MigrateProject {
        /// Old project path (the data we want to keep).
        #[arg(long, value_name = "PATH")]
        from: PathBuf,
        /// New project path (where the project lives now).
        #[arg(long, value_name = "PATH")]
        to: PathBuf,
        /// Overwrite the destination if data already exists for it.
        #[arg(long)]
        force: bool,
    },
    /// Hidden leftover of the classic hooks. Installs from before 1.0 still
    /// call it from `~/.claude/settings.json`, so it stays: it takes any
    /// arguments, reads and drops stdin, and writes nothing.
    #[command(hide = true, trailing_var_arg = true)]
    IngestHook {
        #[arg(allow_hyphen_values = true, num_args = 0..)]
        _args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum EventsCmd {
    /// List events (most recent first).
    List {
        /// Limit to N events.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

/// Windows' default main-thread stack is 1 MiB and our command dispatch in
/// [`real_main`] sits near that limit — a single added branch overflowed it
/// (STATUS_STACK_OVERFLOW on every command).
/// Run the real work on a thread with a generous stack so the dispatch can
/// grow safely and this can't recur. Errors and the panic case propagate so
/// the process still exits non-zero on failure.
fn main() -> Result<()> {
    let handle = std::thread::Builder::new()
        .name("tj-main".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(real_main)
        .context("spawn main worker thread")?;
    match handle.join() {
        Ok(result) => result,
        Err(_) => anyhow::bail!("main worker thread panicked"),
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Create {
            title,
            context,
            goal,
            line,
            kind,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_dir = tj_core::paths::events_dir()?;
            let events_path = events_dir.join(format!("{project_hash}.jsonl"));
            std::fs::create_dir_all(&events_dir)?;

            let task_id = tj_core::new_task_id();

            // Validate --line before writing the open event: it must be an open
            // line, and a line has no line of its own. Needs the derived SQLite
            // state, so ingest the JSONL tail first.
            if let Some(ref line_id) = line {
                if kind == "line" {
                    anyhow::bail!(
                        "a line has no parent: --kind line cannot be combined with --line"
                    );
                }
                let state_path =
                    tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
                let conn = tj_core::db::open(&state_path)?;
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                tj_core::lines::check_line(&conn, line_id, &cwd)?;
            }

            let mut event = tj_core::event::Event::new(
                task_id.clone(),
                tj_core::event::EventType::Open,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                context.clone().unwrap_or_else(|| title.clone()),
            );
            let mut meta = serde_json::json!({ "title": title });
            if let Some(ref line_id) = line {
                meta["parent_id"] = serde_json::Value::String(line_id.clone());
            }
            if kind == "line" {
                meta["kind"] = serde_json::Value::String(kind);
            }
            // The goal rides in the open event, so ingest (and a rebuild
            // from the JSONL) restores it.
            if let Some(g) = goal {
                meta["goal"] = serde_json::Value::String(g);
            }
            event.meta = meta;

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;

            println!("{}", task_id);
        }
        Commands::Move {
            task_id,
            line,
            no_line: _,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            // Validate before writing: a mistyped id must not leave an orphan
            // amend behind, and a replay never validates, so the log has to
            // stay clean.
            if !events_path.exists() {
                anyhow::bail!("task not found: {task_id}");
            }
            let conn = tj_core::db::open(&state_path)?;
            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            let event = tj_core::lines::move_event(
                &conn,
                &task_id,
                line.as_deref(),
                &cwd,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
            )?;

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            println!("{}", event.event_id);
        }
        Commands::Mark { id, files, topic } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            // Checked before writing: a replay never validates a mark.
            if !events_path.exists() {
                anyhow::bail!("no decision or task {id} here");
            }
            let conn = tj_core::db::open(&state_path)?;
            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            // A path in this project is kept from its copy's root, never
            // inside a worktree's folder.
            let paths = tj_core::project_hash::Paths::of(&cwd);
            let files = files.map(|files| files.iter().map(|f| paths.keep(f)).collect());
            let event = tj_core::scope::mark_event(
                &conn,
                &id,
                files,
                topic.as_deref(),
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
            )?;

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            println!("{}", event.event_id);
        }
        Commands::Rules => {
            let cwd = std::env::current_dir()?;
            let spellings = tj_core::project_hash::working_copy_spellings(&cwd);
            let root = spellings[0].clone();
            let mut roots = spellings.clone();
            // A file read in another worktree of the project is matched from
            // that worktree's root; one inside this copy, in each spelling of
            // its root too.
            for copy in tj_core::project_hash::copies(&cwd) {
                let inside = copy
                    .strip_prefix(&root)
                    .ok()
                    .filter(|rest| !rest.as_os_str().is_empty());
                let spelled = inside.into_iter().flat_map(|rest| {
                    spellings[1..]
                        .iter()
                        .map(move |s| std::path::Path::new(s).join(rest))
                });
                for copy in std::iter::once(copy.clone()).chain(spelled) {
                    let copy = copy.display().to_string();
                    if !roots.contains(&copy) {
                        roots.push(copy);
                    }
                }
            }
            let mut rules = match project_journal()? {
                Some(conn) => tj_core::scope::rules(&conn)?,
                None => Vec::new(),
            };
            // A rule marked with a full path in this project, in any
            // spelling or worktree, compares like one marked from its root.
            let paths = tj_core::project_hash::Paths::of(&cwd);
            for rule in &mut rules {
                for file in &mut rule.files {
                    *file = paths.keep(file);
                }
            }

            let report = RulesReport {
                schema: "tj-rules/1",
                root,
                roots,
                rules,
            };
            println!("{}", serde_json::to_string(&report)?);
        }
        Commands::List { tree } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            let conn = tj_core::db::open(&state_path)?;
            if events_path.exists() {
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            }
            if tree {
                let (lines, loose): (Vec<_>, Vec<_>) =
                    tj_core::db::top_level_tasks(&conn, &project_hash)?
                        .into_iter()
                        .partition(|t| {
                            matches!(
                                tj_core::db::task_kind(&conn, &t.task_id),
                                Ok(Some(tj_core::db::TaskKind::Line))
                            )
                        });
                for line in lines {
                    println!("{} [{}] {}", line.task_id, line.status, line.title);
                    for c in tj_core::db::children_of(&conn, &line.task_id)? {
                        println!("  {} [{}] {}", c.task_id, c.status, c.title);
                    }
                }
                for t in loose {
                    println!("{} [{}] {}", t.task_id, t.status, t.title);
                }
            } else {
                for t in tj_core::db::list_tasks_by_project(&conn, &project_hash)? {
                    println!("{} [{}] {}", t.task_id, t.status, t.title);
                }
            }
        }
        Commands::Events { action } => match action {
            EventsCmd::List { limit } => {
                let cwd = std::env::current_dir()?;
                let project_hash = tj_core::project_hash::from_path(&cwd)?;
                let events_path =
                    tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
                if !events_path.exists() {
                    println!("(no events yet)");
                    return Ok(());
                }
                let mut events = read_events_lenient(&events_path, "events list")?;
                events.reverse();
                for e in events.into_iter().take(limit) {
                    let title = e
                        .meta
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| e.text.clone());
                    let etype = serde_json::to_value(e.event_type)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_else(|| "?".into());
                    println!("{}  [{etype}]  {}", e.timestamp, title);
                }
            }
        },
        Commands::Brief {
            task_id,
            mode,
            since,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            let conn = tj_core::db::open(&state_path)?;
            if events_path.exists() {
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            }
            let pmode: tj_core::pack::PackMode = mode.parse().map_err(anyhow::Error::msg)?;
            // An id from before 1.0 is not in the new journal: read its
            // lines from the old log (or the archive) instead.
            if !tj_core::db::task_exists(&conn, &task_id)? {
                if let Some(hits) = tj_core::legacy::task_history(&project_hash, &task_id)? {
                    print!("{}", tj_core::legacy::render_history(&task_id, &hits));
                    return Ok(());
                }
            }
            if let Some(since) = since {
                print!("{}", tj_core::pack::since(&conn, &task_id, &since)?);
                return Ok(());
            }
            let pack = tj_core::pack::assemble(&conn, &task_id, pmode)?;
            print!("{}", pack.text);
        }
        Commands::RebuildState => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            if !events_path.exists() {
                anyhow::bail!("no events file at {events_path:?}");
            }

            let conn = tj_core::db::open(&state_path)?;
            let n = tj_core::db::rebuild_state(&conn, &events_path, &project_hash)?;
            println!("rebuilt {n} events into {state_path:?}");
        }
        Commands::Event {
            task_id,
            r#type,
            text,
            corrects,
            supersedes,
            why,
            decided_by,
            grew_from,
            quote,
            alternatives,
            topic,
            prs,
            next,
            session,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            // Same guards as the MCP tool: nothing is written for a bad
            // passport, and a mistyped id must not leave an orphan event.
            let event_type = parse_event_type(&r#type)?;
            if next.is_some() && event_type != tj_core::event::EventType::Checkpoint {
                anyhow::bail!(
                    "`--next` is only valid on a `checkpoint` event (got `{}`)",
                    r#type
                );
            }
            let passport = tj_core::passport::Passport {
                why,
                decided_by,
                alternatives: match alternatives.as_deref() {
                    Some(json) => tj_core::passport::parse_alternatives(
                        &serde_json::from_str(json)
                            .map_err(|e| anyhow::anyhow!("`--alternatives` is not JSON: {e}"))?,
                    )
                    .map_err(|e| anyhow::anyhow!(e))?,
                    None => Vec::new(),
                },
                grew_from,
                source: None,
                quote: quote.filter(|q| !q.trim().is_empty()),
                topic,
            };
            tj_core::passport::check(event_type, &passport, false)
                .map_err(|e| anyhow::anyhow!(e))?;
            if !events_path.exists() {
                anyhow::bail!("task not found: {task_id}");
            }
            let conn = tj_core::db::open(&state_path)?;
            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            if !tj_core::db::task_exists(&conn, &task_id)? {
                anyhow::bail!("task not found: {task_id}");
            }

            let mut event = tj_core::event::Event::new(
                &task_id,
                event_type,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                text,
            );
            event.corrects = corrects;
            event.supersedes = supersedes;
            event.refs.prs = prs;
            tj_core::passport::write(&mut event.meta, &passport);
            if let (Some(next), Some(obj)) = (next, event.meta.as_object_mut()) {
                obj.insert("next".into(), serde_json::json!(next));
            }
            let session = session.or_else(tj_core::session_id::session_id_from_env);
            tj_core::session_id::stamp_session_id(&mut event.meta, session.as_deref());

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            println!("{}", event.event_id);
        }
        Commands::State { session, prefer } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            let session = session.or_else(tj_core::session_id::session_id_from_env);

            // No journal yet: an empty state, and no state DB created for it.
            let state = if events_path.exists() {
                let conn = tj_core::db::open(&state_path)?;
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                tj_core::session_state::session_state(
                    &conn,
                    &project_hash,
                    session.as_deref(),
                    prefer.as_deref(),
                )?
            } else {
                tj_core::session_state::SessionState {
                    schema: tj_core::session_state::SCHEMA,
                    project: project_hash,
                    session_id: session,
                    open_tasks: 0,
                    active: None,
                }
            };

            println!("{}", serde_json::to_string(&state)?);
        }
        Commands::Candidates { session, prefer } => {
            // A terminal is not read: run by hand, nobody is piping signs,
            // and reading it would wait until the person types Ctrl-D.
            let mut input = String::new();
            if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
            }
            let signs: tj_core::candidates::Signs = if input.trim().is_empty() {
                tj_core::candidates::Signs::default()
            } else {
                serde_json::from_str(&input)
                    .map_err(|e| anyhow::anyhow!("signs on stdin are not valid JSON: {e}"))?
            };

            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            let session = session.or_else(tj_core::session_id::session_id_from_env);

            // No journal yet: an empty answer, and no state DB created for it.
            let answer = if events_path.exists() {
                let conn = tj_core::db::open(&state_path)?;
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                tj_core::candidates::candidates(
                    &conn,
                    &project_hash,
                    session.as_deref(),
                    prefer.as_deref(),
                    &signs,
                )?
            } else {
                tj_core::candidates::Candidates {
                    schema: tj_core::candidates::SCHEMA,
                    current: None,
                    candidates: Vec::new(),
                    recorded: Vec::new(),
                    topics: Default::default(),
                }
            };

            println!("{}", serde_json::to_string(&answer)?);
        }
        Commands::Capture {
            session,
            transcript,
            from,
            to,
            failed,
            gone,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let mut run = tj_core::capture_log::CaptureRun {
                at: String::new(),
                // The folder by its full name: on Windows the working
                // directory may come in its short 8.3 form.
                project: dunce::canonicalize(&cwd)
                    .unwrap_or_else(|_| cwd.clone())
                    .display()
                    .to_string(),
                session: session.clone(),
                from: from.clone(),
                to: to.clone(),
                written: 0,
                tasks: Vec::new(),
                dropped: Vec::new(),
                unmarked: Vec::new(),
                // The reason can quote the model's reply, and so the conversation.
                failed: failed.map(|why| tj_core::redact::text(&why).into_owned()),
            };

            // A failure the mod reports: noted, and nothing else happens.
            let result = match (&run.failed, transcript) {
                (Some(_), _) => Ok(None),
                (None, Some(transcript)) => {
                    capture(&cwd, &project_hash, session, transcript, from, to, gone).map(Some)
                }
                (None, None) => Err(anyhow::anyhow!("--transcript is required")),
            };
            match &result {
                Ok(Some((report, tasks))) => {
                    run.written = report.written;
                    run.tasks = tasks.clone();
                    run.dropped = report.dropped.clone();
                    run.unmarked = report.unmarked.clone();
                }
                Ok(None) => {}
                Err(e) => run.failed = Some(format!("{e:#}")),
            }

            // The note is a record for a person to read: a run whose note
            // cannot be written still counts.
            run.at = tj_core::capture_log::now();
            let log = tj_core::paths::captures_dir()?.join(format!("{project_hash}.jsonl"));
            if let Err(e) = tj_core::capture_log::append(&log, &run) {
                eprintln!("task-journal: could not note the capture run: {e:#}");
            }

            if let Some((report, _)) = result? {
                println!("{}", serde_json::to_string(&report)?);
            }
        }
        Commands::Captures {
            all_projects,
            limit,
            json,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let only = (!all_projects).then_some(project_hash.as_str());
            let runs = tj_core::capture_log::recent(&tj_core::paths::captures_dir()?, only, limit)?;

            if json {
                for run in &runs {
                    println!("{}", serde_json::to_string(run)?);
                }
            } else if runs.is_empty() {
                let place = if all_projects { "" } else { " here" };
                println!("No capture has run{place} yet.");
            } else {
                for run in &runs {
                    print_capture_run(run, all_projects);
                }
            }
        }
        Commands::Excerpt {
            transcript,
            from,
            max_chars,
        } => {
            let excerpt =
                tj_core::transcript::excerpt(std::path::Path::new(&transcript), &from, max_chars)?;

            println!(
                "{}",
                serde_json::json!({ "text": excerpt.text, "to": excerpt.to, "compacted": excerpt.compacted })
            );
        }
        Commands::Close {
            task_id,
            reason,
            outcome,
            outcome_tag,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            // Validate the outcome_tag enum so users don't accumulate
            // arbitrary values in the column. Free-text lives in
            // `outcome`; the tag is for filter/aggregate.
            if let Some(tag) = outcome_tag.as_deref() {
                match tag {
                    "done" | "abandoned" | "superseded" => {}
                    other => anyhow::bail!(
                        "invalid --outcome-tag `{other}` (expected: done | abandoned | superseded)"
                    ),
                }
            }

            // Catch up the index then assert the task is real before we
            // append a close event for an id that never existed.
            let conn = tj_core::db::open(&state_path)?;
            if events_path.exists() {
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            }
            if !tj_core::db::task_exists(&conn, &task_id)? {
                anyhow::bail!("task not found: {task_id}");
            }
            let open_kids = tj_core::db::count_open_children(&conn, &task_id)?;
            drop(conn);

            let mut event = tj_core::event::Event::new(
                &task_id,
                tj_core::event::EventType::Close,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                reason.clone().unwrap_or_else(|| "(closed)".into()),
            );
            let mut meta = serde_json::Map::new();
            if let Some(r) = reason {
                meta.insert("reason".into(), serde_json::Value::String(r));
            }
            // outcome + tag ride in the close event's meta and reach the task
            // row only when that event is ingested, so a failed append never
            // leaves an open task with an outcome and a rebuild keeps it.
            if let Some(o) = outcome {
                meta.insert("outcome".into(), serde_json::Value::String(o));
            }
            if let Some(t) = outcome_tag {
                meta.insert("outcome_tag".into(), serde_json::Value::String(t));
            }
            if !meta.is_empty() {
                event.meta = serde_json::Value::Object(meta);
            }
            // Layer-2 close harvest: stamp deterministic git/gh refs (commit,
            // branch, PR) so the closed brief shows what shipped. Best-effort;
            // structured artifacts are merged in db::index_event — never
            // fails the close.
            tj_core::harvest::stamp(&mut event, &tj_core::harvest::harvest(&cwd));

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            if open_kids > 0 {
                eprintln!("note: {open_kids} open subtask(s) under {task_id}");
            }

            println!("{}", event.event_id);
        }
        Commands::Reopen { task_id, reason } => {
            // The Reopen event itself flips tasks.status back to open
            // when ingested (db::apply_lifecycle handles this). The CLI
            // job is just to assert the task exists and write the event.
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            let conn = tj_core::db::open(&state_path)?;
            if events_path.exists() {
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            }
            if !tj_core::db::task_exists(&conn, &task_id)? {
                anyhow::bail!("task not found: {task_id}");
            }
            drop(conn);

            let mut event = tj_core::event::Event::new(
                &task_id,
                tj_core::event::EventType::Reopen,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                reason.clone().unwrap_or_else(|| "(reopened)".into()),
            );
            if let Some(r) = reason {
                event.meta = serde_json::json!({"reason": r});
            }
            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            println!("{}", event.event_id);
        }
        Commands::EventCorrect {
            corrects,
            task,
            text,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            std::fs::create_dir_all(events_path.parent().unwrap())?;

            let mut event = tj_core::event::Event::new(
                &task,
                tj_core::event::EventType::Correction,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                text,
            );
            event.corrects = Some(corrects);
            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            println!("{}", event.event_id);
        }
        Commands::Doctor { json, fix } => {
            let report = run_doctor(fix)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                report.print_human();
            }
            if !report.issues.is_empty() {
                std::process::exit(1);
            }
        }
        Commands::MigrateProject { from, to, force } => {
            run_migrate_project(&from, &to, force)?;
        }
        Commands::IngestHook { _args } => {
            // Drain stdin so the caller's pipe never breaks; a terminal is
            // left alone, nobody is piping anything.
            if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            }
        }
        Commands::Export {
            format,
            task,
            project,
        } => {
            let cwd = match project {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_dir()?,
            };
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));

            if !events_path.exists() {
                anyhow::bail!("no events file at {events_path:?}");
            }

            // Filter to specific task if requested.
            let mut all_events = read_events_lenient(&events_path, "export")?;
            if let Some(ref tid) = task {
                all_events.retain(|e| e.task_id == *tid);
            }

            // An export leaves the machine: secrets that older versions
            // let into the journal are masked, and the home dir reads `~`.
            let home = std::env::home_dir().map(|h| h.display().to_string());
            for event in &mut all_events {
                tj_core::redact::for_export(event, home.as_deref());
            }
            let events: Vec<&tj_core::event::Event> = all_events.iter().collect();

            if events.is_empty() {
                if let Some(tid) = task {
                    anyhow::bail!("no events found for task {tid}");
                } else {
                    anyhow::bail!("no events in project");
                }
            }

            match format.as_str() {
                "json" => {
                    let json = serde_json::to_string_pretty(&events)?;
                    println!("{json}");
                }
                "md" => {
                    println!("# Task Journal Export\n");

                    // Group events by task_id.
                    let mut tasks: std::collections::BTreeMap<String, Vec<&tj_core::event::Event>> =
                        std::collections::BTreeMap::new();
                    for e in &events {
                        tasks.entry(e.task_id.clone()).or_default().push(e);
                    }

                    for (task_id, task_events) in &tasks {
                        let (title, status) = export_title_and_status(task_events);

                        // Created timestamp from first event.
                        let created = task_events
                            .first()
                            .map(|e| e.timestamp.as_str())
                            .unwrap_or("?");

                        println!("## [{task_id}] {title}");
                        println!("**Status**: {status}  ");
                        println!("**Created**: {created}\n");
                        println!("### Timeline");
                        for e in task_events {
                            let etype = serde_json::to_value(e.event_type)
                                .ok()
                                .and_then(|v| v.as_str().map(String::from))
                                .unwrap_or_else(|| "?".into());
                            println!("- **[{}] {}**: {}", e.timestamp, etype, e.text);
                        }
                        println!();
                    }
                }
                "html" => {
                    print!("{}", render_html_timeline(&events));
                }
                "sqlite" => {
                    // Snapshot the derived SQLite state. VACUUM INTO
                    // produces a clean, defragmented copy at the target
                    // path; we then shovel its bytes to stdout so the
                    // user can `> backup.sqlite`.
                    //
                    // Always rebuild from JSONL first so the snapshot
                    // reflects every event ever appended, not just what
                    // the latest ingest happened to capture.
                    let state_path =
                        tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
                    let conn = tj_core::db::open(&state_path)?;
                    tj_core::db::rebuild_state(&conn, &events_path, &project_hash)?;

                    let tmp = tempfile::TempDir::new()?;
                    let out_path = tmp.path().join("export.sqlite");
                    conn.execute(
                        "VACUUM INTO ?1",
                        rusqlite::params![out_path.to_string_lossy().into_owned()],
                    )?;
                    drop(conn);

                    let bytes = std::fs::read(&out_path)?;
                    use std::io::Write;
                    std::io::stdout()
                        .lock()
                        .write_all(&bytes)
                        .context("write sqlite snapshot to stdout")?;
                }
                other => anyhow::bail!(
                    "unknown format: {other} (expected `md`, `json`, `html`, or `sqlite`)"
                ),
            }
        }
        Commands::Archive { delete } => {
            let root = tj_core::paths::legacy_dir()?;
            match tj_core::legacy::archive(&root, delete)? {
                None => println!("nothing to archive"),
                Some(done) => {
                    println!(
                        "archived {} files, {} bytes: {}",
                        done.report.files.len(),
                        done.report.total_bytes(),
                        done.path.display()
                    );
                    if done.deleted {
                        println!("deleted {} files", done.report.files.len());
                    }
                }
            }
        }
        Commands::Why { what, limit } => {
            // A full path, or one from a subfolder, is asked from the root.
            let cwd = std::env::current_dir()?;
            let what = tj_core::project_hash::asked_from(&cwd, &what);
            let (tasks, found) = match project_journal()? {
                Some(conn) => (
                    tj_core::decisions::tasks_about(&conn, &what, limit, Some(&cwd))?,
                    tj_core::decisions::about(&conn, &what, limit, Some(&cwd))?,
                ),
                None => (Vec::new(), Vec::new()),
            };
            if tasks.is_empty() && found.is_empty() {
                println!("Nothing here is about {what}.");
            }

            if !tasks.is_empty() {
                println!("Tasks:");
                for t in &tasks {
                    print!("{}", tj_core::decisions::render_task(t));
                }
                if !found.is_empty() {
                    println!();
                }
            }
            print_decisions(&found);
        }
        Commands::Decisions {
            by,
            since,
            all_projects,
            rules,
            unmarked,
            limit,
        } => {
            let since = since.as_deref().map(since_time).transpose()?;
            // The ones still to mark are listed whole: marking stops at none of them.
            let limit = limit.unwrap_or(if unmarked { usize::MAX } else { 20 });
            let pick = tj_core::decisions::Pick {
                by,
                since: since.as_deref(),
                rules,
                unmarked,
            };
            let mut found = Vec::new();
            if all_projects {
                let state_dir = tj_core::paths::state_dir()?;
                for hash in tj_core::db::list_all_projects(&state_dir)? {
                    let made = journal_of(&hash).and_then(|conn| match conn {
                        Some(conn) => tj_core::decisions::made(&conn, pick, limit),
                        None => Ok(Vec::new()),
                    });
                    match made {
                        Ok(made) => found.extend(made),
                        Err(e) => warn_skipped_project(&hash, e),
                    }
                }
                found.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
                found.truncate(limit);
            } else if let Some(conn) = project_journal()? {
                found = tj_core::decisions::made(&conn, pick, limit)?;
            }

            if found.is_empty() {
                let place = if all_projects { "" } else { " here" };
                println!("No decisions{place}.");
            }
            print_decisions(&found);
        }
        Commands::Search {
            query,
            limit,
            all_projects,
            event_type,
            archive,
        } => {
            if archive {
                // Before 1.0 each worktree of a repository had a log of its
                // own; with no hit in them, every old log is read.
                let hits = if all_projects {
                    tj_core::legacy::search(tj_core::legacy::Logs::All, &query, limit)?
                } else {
                    let cwd = std::env::current_dir()?;
                    let hashes = tj_core::project_hash::legacy_hashes(&cwd)?;
                    let (hits, is_own) = tj_core::legacy::search_own_first(hashes, &query, limit)?;
                    if !is_own && !hits.is_empty() {
                        eprintln!(
                            "no hit in this project's old logs; these come from other old logs: \
                             a worktree removed before 1.0, or another project"
                        );
                    }
                    hits
                };
                for hit in hits {
                    let text = hit.text.split_whitespace().collect::<Vec<_>>().join(" ");
                    println!("{}\t{}\t{}\t{text}", hit.task_id, hit.timestamp, hit.kind);
                }
                return Ok(());
            }
            // v0.10.3: sanitize FTS5 query so hyphenated IDs / paths /
            // colons no longer crash with "no such column" mid-search.
            let fts_query = tj_core::fts::sanitize_query(&query);
            let like_query = tj_core::fts::like_pattern(&query);
            if all_projects {
                let state_dir = tj_core::paths::state_dir()?;
                let hashes = tj_core::db::list_all_projects(&state_dir)?;
                for hash in hashes {
                    let path = state_dir.join(format!("{hash}.sqlite"));
                    let conn = match rusqlite::Connection::open(&path) {
                        Ok(c) => c,
                        Err(e) => {
                            warn_skipped_project(&hash, e);
                            continue;
                        }
                    };
                    let ids = match run_search(
                        &conn,
                        &fts_query,
                        &like_query,
                        event_type.as_deref(),
                        limit,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            warn_skipped_project(&hash, e);
                            continue;
                        }
                    };
                    for id in ids {
                        println!("{hash}\t{id}");
                    }
                }
            } else {
                let cwd = std::env::current_dir()?;
                let project_hash = tj_core::project_hash::from_path(&cwd)?;
                let events_path =
                    tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
                let state_path =
                    tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
                // No journal, no tasks — and no empty state DB left behind to
                // show up in `--all-projects` and project lists later.
                if !events_path.exists() {
                    return Ok(());
                }

                let conn = tj_core::db::open(&state_path)?;
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                let ids = run_search(&conn, &fts_query, &like_query, event_type.as_deref(), limit)?;
                for id in ids {
                    println!("{id}");
                }
            }
        }
    }
    Ok(())
}

/// v0.10.3: shared search helper used by `Commands::Search` for both
/// the cwd and `--all-projects` paths. Runs the sanitized FTS5 MATCH
/// first; on zero hits, scans `search_fts.text` via `LIKE` so
/// hyphenated identifiers (e.g. `OPS-306`) and substrings missed by
/// the unicode61 tokenizer still surface.
fn run_search(
    conn: &rusqlite::Connection,
    fts_query: &str,
    like_query: &str,
    event_type: Option<&str>,
    limit: usize,
) -> Result<Vec<String>> {
    // No query: list the tasks, newest first, like MCP task_search. FTS5
    // rejects an empty MATCH, so it must not reach it.
    if fts_query.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT task_id FROM tasks \
             WHERE ?1 IS NULL OR task_id IN (SELECT task_id FROM events_index WHERE type = ?1) \
             ORDER BY last_event_at DESC, rowid DESC LIMIT ?2",
        )?;
        let ids = stmt
            .query_map(rusqlite::params![event_type, limit as i64], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<_>>()?;

        return Ok(ids);
    }

    let (fts_sql, fts_uses_type) = match event_type {
        Some(_) => (
            "SELECT DISTINCT task_id FROM search_fts \
             WHERE search_fts MATCH ?1 AND type = ?2 LIMIT ?3",
            true,
        ),
        None => (
            "SELECT DISTINCT task_id FROM search_fts \
             WHERE search_fts MATCH ?1 LIMIT ?2",
            false,
        ),
    };
    let mut stmt = conn.prepare(fts_sql)?;
    let ids: Vec<String> = if fts_uses_type {
        let ty = event_type.unwrap();
        stmt.query_map(rusqlite::params![fts_query, ty, limit as i64], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<_>>()?
    } else {
        stmt.query_map(rusqlite::params![fts_query, limit as i64], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    if !ids.is_empty() {
        return Ok(ids);
    }

    let (like_sql, like_uses_type) = match event_type {
        Some(_) => (
            "SELECT DISTINCT task_id FROM search_fts \
             WHERE text LIKE ?1 AND type = ?2 LIMIT ?3",
            true,
        ),
        None => (
            "SELECT DISTINCT task_id FROM search_fts \
             WHERE text LIKE ?1 LIMIT ?2",
            false,
        ),
    };
    let mut stmt_like = conn.prepare(like_sql)?;
    let ids_like: Vec<String> = if like_uses_type {
        let ty = event_type.unwrap();
        stmt_like
            .query_map(rusqlite::params![like_query, ty, limit as i64], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<_>>()?
    } else {
        stmt_like
            .query_map(rusqlite::params![like_query, limit as i64], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    Ok(ids_like)
}

/// Cross-project reads keep going past a project they cannot read, but say
/// so on stderr instead of dropping it silently.
/// The journal of the project in the current dir, brought up to date; none
/// when the project has no journal.
fn project_journal() -> Result<Option<rusqlite::Connection>> {
    let cwd = std::env::current_dir()?;
    journal_of(&tj_core::project_hash::from_path(&cwd)?)
}

/// The journal of the project `hash`, brought up to date. A project with no
/// log has none, and no empty state DB is left behind for it.
fn journal_of(hash: &str) -> Result<Option<rusqlite::Connection>> {
    let events_path = tj_core::paths::events_dir()?.join(format!("{hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{hash}.sqlite"));
    if !events_path.exists() {
        return Ok(None);
    }

    let conn = tj_core::db::open(&state_path)?;
    tj_core::db::ingest_new_events(&conn, &events_path, hash)?;

    Ok(Some(conn))
}

/// `--since` as the journal writes times: a day starts at local midnight.
fn since_time(raw: &str) -> Result<String> {
    use chrono::TimeZone;

    let utc = if let Ok(day) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        let midnight = day.and_hms_opt(0, 0, 0).expect("midnight exists");
        match chrono::Local.from_local_datetime(&midnight).earliest() {
            Some(local) => local.with_timezone(&chrono::Utc),
            None => chrono::Utc.from_utc_datetime(&midnight),
        }
    } else if let Ok(time) = chrono::DateTime::parse_from_rfc3339(raw) {
        time.with_timezone(&chrono::Utc)
    } else {
        anyhow::bail!("`--since` takes a day (YYYY-MM-DD) or a time (RFC 3339), got `{raw}`");
    };

    Ok(utc.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn print_decisions(found: &[tj_core::decisions::Found]) {
    for (i, f) in found.iter().enumerate() {
        if i > 0 {
            println!();
        }
        print!("{}", tj_core::decisions::render(f));
    }
}

fn warn_skipped_project(hash: &str, err: impl std::fmt::Display) {
    eprintln!("warning: skipping project {hash}: {err}");
}

/// Takes task-journal's hooks (`ingest-hook`, `nudge`, `recall-hook`) and its
/// legacy env key out of a settings.json / hooks.json object. Surgical: other
/// tools' hooks and env entries stay (the old `remove("hooks")` nuked
/// everyone's — the bxl bug); a matcher, event, `hooks` or `env` block this
/// leaves empty goes too.
///
/// `doctor` uses it to find and, with `--fix`, clean the hook entries old
/// installs left behind.
fn remove_task_journal_hooks(settings: &mut serde_json::Map<String, serde_json::Value>) {
    let is_ours = |c: &str| {
        c.contains("task-journal ingest-hook")
            || c.contains("task-journal nudge")
            || c.contains("task-journal recall-hook")
    };

    if let Some(hooks_block) = settings.get_mut("hooks").and_then(|v| v.as_object_mut()) {
        let kinds: Vec<String> = hooks_block.keys().cloned().collect();
        for kind in kinds {
            let Some(arr) = hooks_block.get_mut(&kind).and_then(|v| v.as_array_mut()) else {
                continue;
            };
            // Each entry is { matcher, hooks: [{type, command}, ...] }.
            for entry in arr.iter_mut() {
                if let Some(inner) = entry.get_mut("hooks").and_then(|v| v.as_array_mut()) {
                    inner.retain(|h| {
                        h.get("command")
                            .and_then(|c| c.as_str())
                            .map(|c| !is_ours(c))
                            .unwrap_or(true)
                    });
                }
            }
            arr.retain(|entry| {
                entry
                    .get("hooks")
                    .and_then(|v| v.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(true)
            });
            if arr.is_empty() {
                hooks_block.remove(&kind);
            }
        }
        if hooks_block.is_empty() {
            settings.remove("hooks");
        }
    }

    if let Some(env) = settings.get_mut("env").and_then(|v| v.as_object_mut()) {
        env.remove("TJ_CLASSIFIER_CLI");
        if env.is_empty() {
            settings.remove("env");
        }
    }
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

/// Writes one capture read from stdin to the journal of `cwd`, and answers
/// the report and the tasks written to, in the order first written.
fn capture(
    cwd: &std::path::Path,
    project_hash: &str,
    session: String,
    transcript: String,
    from: String,
    to: String,
    gone: Option<String>,
) -> anyhow::Result<(CaptureReport, Vec<String>)> {
    // Parsed before the journal is touched: a bad answer writes nothing.
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let mut input: tj_core::capture::CaptureInput = serde_json::from_str(&input)
        .map_err(|e| anyhow::anyhow!("capture input is not valid: {e}"))?;
    // A path in this project is kept from its copy's root, never inside a
    // worktree's folder; one under the folder the session ran in, when that
    // is gone, from that folder.
    let mut paths = tj_core::project_hash::Paths::of(cwd);
    if let Some(gone) = &gone {
        paths = paths.with_gone(gone);
    }
    for entry in input.tasks.iter_mut().flat_map(|g| g.entries.iter_mut()) {
        for file in &mut entry.files {
            *file = paths.keep(file);
        }
    }

    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    tj_core::db::ingest_new_events(&conn, &events_path, project_hash)?;

    let is_fresh = tj_core::harvest::is_fresh(&to, chrono::Utc::now());
    let ctx = tj_core::capture::CaptureContext {
        project_hash: project_hash.to_string(),
        session_id: session.clone(),
        transcript,
        from,
        to,
    };
    let mut plan = tj_core::capture::plan(&conn, &ctx, &input)?;

    // The same close harvest as `close`: the commit, branch and PR of
    // this checkout, so the closed brief shows what shipped. Not for a
    // segment that ended long ago (a session's tail): the checkout may have
    // moved on since.
    let close = tj_core::event::EventType::Close;
    if is_fresh && plan.events.iter().any(|e| e.event_type == close) {
        let artifacts = tj_core::harvest::harvest(cwd);
        for event in plan.events.iter_mut().filter(|e| e.event_type == close) {
            tj_core::harvest::stamp(event, &artifacts);
        }
    }

    // One block under one lock: a concurrent capture can't interleave.
    if !plan.events.is_empty() {
        tj_core::capture::stamp_now(&mut plan.events);
        tj_core::storage::JsonlWriter::open(&events_path)?.append_all(&plan.events)?;
        tj_core::db::ingest_new_events(&conn, &events_path, project_hash)?;
    }

    let state = tj_core::session_state::session_state(
        &conn,
        project_hash,
        Some(&session),
        plan.current_task.as_deref(),
    )?;
    let mut tasks: Vec<String> = Vec::new();
    for event in &plan.events {
        if !tasks.contains(&event.task_id) {
            tasks.push(event.task_id.clone());
        }
    }
    let report = CaptureReport {
        schema: tj_core::capture::SCHEMA,
        written: plan.events.len(),
        dropped: plan.dropped,
        unmarked: plan.unmarked,
        state,
    };

    Ok((report, tasks))
}

/// One capture run for `task-journal captures`: the time, the session and
/// what was written, then a line for each dropped entry.
fn print_capture_run(run: &tj_core::capture_log::CaptureRun, with_project: bool) {
    let at = chrono::DateTime::parse_from_rfc3339(&run.at)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| run.at.clone());
    let session: String = run.session.chars().take(8).collect();
    let what = match &run.failed {
        Some(reason) => format!("failed: {reason}"),
        None if run.tasks.is_empty() => format!("written {}", run.written),
        None => format!("written {} → {}", run.written, run.tasks.join(", ")),
    };

    if with_project {
        println!("{at}  {}  session {session}  {what}", run.project);
    } else {
        println!("{at}  session {session}  {what}");
    }
    for dropped in &run.dropped {
        println!(
            "  dropped: {} — {}",
            one_line(&dropped.text, 100),
            dropped.reason
        );
    }
    for rule in &run.unmarked {
        println!("  rule without a mark: {}", one_line(rule, 120));
    }
}

/// `text` on one line, cut to `max` characters with `…`.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }

    flat.chars().take(max - 1).collect::<String>() + "…"
}

#[cfg(test)]
mod inline_tests {
    // Sits at the bottom of the file to satisfy
    // `clippy::items_after_test_module` — every other free fn must be
    // declared before this module begins.
    use super::*;

    #[test]
    fn removing_our_hooks_leaves_other_tools_hooks_alone() {
        let mut settings = serde_json::json!({
            "hooks": {
                "SessionStart": [{
                    "matcher": "",
                    "hooks": [
                        {"type": "command", "command": "task-journal ingest-hook || true"},
                        {"type": "command", "command": "other-tool start"}
                    ]
                }],
                "Stop": [{
                    "matcher": "",
                    "hooks": [{"type": "command", "command": "task-journal ingest-hook"}]
                }]
            }
        });
        let map = settings.as_object_mut().unwrap();

        remove_task_journal_hooks(map);

        let commands = settings.to_string();
        assert!(!commands.contains("task-journal"), "{commands}");
        assert!(commands.contains("other-tool start"), "{commands}");
        assert!(settings["hooks"].get("Stop").is_none(), "{commands}");
    }
}
