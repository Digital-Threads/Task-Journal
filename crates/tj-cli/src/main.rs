use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::path::PathBuf;
use std::process::Command as PCommand;

mod tui;

/// Diagnostic snapshot returned by `task-journal doctor`. Fields are
/// stable enough for scripting against `--json`. `issues` is the empty
/// list when everything looks healthy.
#[derive(Serialize)]
struct DoctorReport {
    task_journal_version: &'static str,
    claude_in_path: bool,
    claude_version: Option<String>,
    /// Informational only: needed just for `--backend codex`.
    codex_in_path: bool,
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

impl DoctorReport {
    fn print_human(&self) {
        println!("task-journal doctor");
        println!("  version          {}", self.task_journal_version);
        println!(
            "  claude binary    {}",
            if self.claude_in_path {
                self.claude_version
                    .clone()
                    .unwrap_or_else(|| "found (version unknown)".into())
            } else {
                "NOT FOUND in PATH".into()
            }
        );
        println!(
            "  codex binary     {}",
            if self.codex_in_path {
                "found"
            } else {
                "not found in PATH (only needed for the codex backend)"
            }
        );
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

/// Run `f` on the project's chronicle (the module map of its repository, a
/// worktree sharing the main checkout's) and on the current project's state.
fn with_chronicle<T>(
    f: impl FnOnce(&tj_core::chronicle::Chronicle, &rusqlite::Connection, &str) -> Result<T>,
) -> Result<T> {
    let cwd = std::env::current_dir()?;
    let chr = tj_core::chronicle::Chronicle::open(&cwd)?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;

    f(&chr, &conn, &project_hash)
}

/// Append `events` to the current project's journal, durably.
fn append_to_journal(events: &[tj_core::event::Event]) -> Result<()> {
    let project_hash = tj_core::project_hash::from_path(&std::env::current_dir()?)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    append_to(&events_path, events)
}

/// Append `events` to the journal at `path`, durably.
fn append_to(path: &std::path::Path, events: &[tj_core::event::Event]) -> Result<()> {
    let mut writer = tj_core::storage::JsonlWriter::open(path)?;
    for event in events {
        writer.append(event)?;
    }
    writer.flush_durable()?;

    Ok(())
}

/// The CLI writes as the user, from the command line.
fn by_user(mut event: tj_core::event::Event) -> tj_core::event::Event {
    event.author = tj_core::event::Author::User;
    event.source = tj_core::event::Source::Cli;

    event
}

fn run_module(action: ModuleCmd) -> Result<()> {
    match action {
        ModuleCmd::List { json } => {
            let (modules, gaps) = with_chronicle(|chr, conn, hash| {
                Ok((
                    tj_core::modules::map(chr)?,
                    tj_core::archive::gaps(chr, conn, hash, None)?,
                ))
            })?;
            if json {
                let out = serde_json::json!({ "modules": modules, "gaps": gaps });
                println!("{}", serde_json::to_string(&out)?);
                return Ok(());
            }

            if modules.is_empty() {
                println!("(no modules yet)");
            }
            for m in &modules {
                let last = m.last_activity.as_deref().map(|t| t.get(..10).unwrap_or(t));
                let status = if m.status == "active" {
                    String::new()
                } else {
                    format!(" [{}]", m.status)
                };
                println!(
                    "{:<20} {}{status} — {} task(s){}{}",
                    m.module_id,
                    m.name,
                    m.task_count,
                    last.map(|d| format!(", last {d}")).unwrap_or_default(),
                    m.description
                        .as_deref()
                        .map(|d| format!(" — {d}"))
                        .unwrap_or_default(),
                );
            }
            if let Some(line) = tj_core::archive::headline(&gaps) {
                println!("\n{line}");
            }
        }
        ModuleCmd::Show { module_id } => {
            let page = with_chronicle(|chr, _, _| tj_core::modules::page(chr, &module_id))?;
            println!("{page}");
        }
        ModuleCmd::Save {
            module_id,
            name,
            description,
            paths,
            terms,
            state,
            status,
            merged_into,
        } => {
            let hints = (!paths.is_empty() || !terms.is_empty())
                .then_some(tj_core::modules::Hints { paths, terms });
            let fields = tj_core::modules::ModuleFields {
                name,
                description,
                hints,
                state,
                status,
                merged_into,
            };
            let event = tj_core::modules::module_event(&module_id, &fields)?;

            // Modules live in the repository's home journal, also when saved
            // from a worktree.
            let (created, home_events) = with_chronicle(|chr, _, _| {
                let (conn, hash) = (&chr.home, chr.home_hash.as_str());
                let exists = tj_core::modules::get(conn, hash, &module_id)?.is_some();
                if !exists && fields.name.is_none() {
                    anyhow::bail!("module {module_id} is new: pass --name too");
                }
                if let Some(into) = &fields.merged_into {
                    if into == &module_id {
                        anyhow::bail!("a module cannot be merged into itself");
                    }
                    if tj_core::modules::get(conn, hash, into)?.is_none() {
                        anyhow::bail!("--merged-into: module {into:?} does not exist");
                    }
                }

                Ok((!exists, chr.home_events()))
            })?;
            append_to(&home_events, &[by_user(event)])?;
            println!(
                "{} {module_id}",
                if created { "created" } else { "updated" }
            );
        }
        ModuleCmd::Link {
            task_id,
            add,
            remove,
        } => {
            let event = with_chronicle(|chr, conn, _| {
                if !tj_core::db::task_exists(conn, &task_id)? {
                    anyhow::bail!("task not found: {task_id}");
                }
                for id in &remove {
                    tj_core::modules::validate_id(id)?;
                }

                let resolved = tj_core::modules::resolve(&chr.home, &chr.home_hash, &add)?;
                for w in &resolved.warnings {
                    eprintln!("warning: {w}");
                }
                if resolved.ids.is_empty() && remove.is_empty() {
                    anyhow::bail!("nothing to do: pass --add or --remove");
                }
                let mut event = tj_core::modules::link_event(&task_id, &resolved.ids, &remove);
                chr.stamp(&mut event.meta);

                Ok(event)
            })?;
            append_to_journal(&[by_user(event)])?;
            println!("linked {task_id}");
        }
        ModuleCmd::Candidates { limit, offset } => {
            let (total, candidates) = with_chronicle(|chr, conn, hash| {
                tj_core::modules::backfill_candidates(chr, conn, hash, limit, offset)
            })?;
            let out = serde_json::json!({ "total_unlinked": total, "candidates": candidates });
            println!("{}", serde_json::to_string(&out)?);
        }
    }

    Ok(())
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
        for table in [
            "tasks",
            "index_state",
            "projection_state",
            "projection_state_014",
            "embeddings",
            "dream_state",
            "modules",
            "task_modules",
            "module_notes",
        ] {
            conn.execute(
                &format!("UPDATE {table} SET project_hash = ?1 WHERE project_hash = ?2"),
                rusqlite::params![to_hash, from_hash],
            )?;
        }
    }

    // The chronicle registry: a moved home keeps the worktree journals its
    // module history comes from, and a moved member stays listed under its home.
    let chronicle_dir = tj_core::paths::data_dir()?.join("chronicle");
    if chronicle_dir.is_dir() {
        let from_registry = chronicle_dir.join(format!("{from_hash}.members"));
        if from_registry.exists() {
            let to_registry = chronicle_dir.join(format!("{to_hash}.members"));
            let mut members = std::fs::read_to_string(&to_registry).unwrap_or_default();
            members.push_str(&std::fs::read_to_string(&from_registry)?);
            std::fs::write(&to_registry, members)?;
            std::fs::remove_file(&from_registry)?;
            moved.push(to_registry.display().to_string());
        }
        for entry in std::fs::read_dir(&chronicle_dir)? {
            let path = entry?.path();
            let text = std::fs::read_to_string(&path)?;
            if text.lines().any(|l| l.trim() == from_hash) {
                let renamed: String = text
                    .lines()
                    .map(|l| {
                        if l.trim() == from_hash {
                            to_hash.as_str()
                        } else {
                            l
                        }
                    })
                    .map(|l| format!("{l}\n"))
                    .collect();
                std::fs::write(&path, renamed)?;
            }
        }
    }

    // The global cross-project index keys its rows by project_hash too.
    let memory_path = tj_core::paths::memory_db()?;
    if memory_path.exists() {
        tj_core::memory::open(&memory_path)?.execute(
            "UPDATE global_memory SET project_hash = ?1 WHERE project_hash = ?2",
            rusqlite::params![to_hash, from_hash],
        )?;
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
.suggested::after { content: " ?"; color: var(--muted); }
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
            let suggested_class = if matches!(e.status, tj_core::event::EventStatus::Suggested) {
                " suggested"
            } else {
                ""
            };
            out.push_str(&format!(
                "<li class=\"event{}\"><time>{}</time>\
                 <span class=\"type type-{}\">{}</span>{}</li>",
                suggested_class,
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

fn run_doctor() -> Result<DoctorReport> {
    let mut issues: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    // 1. claude binary in PATH (note, not issue — API backend works without it)
    let claude_check = PCommand::new("claude").arg("--version").output();
    let (claude_in_path, claude_version) = match claude_check {
        Ok(out) if out.status.success() => {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (true, Some(v))
        }
        Ok(_) | Err(_) => {
            notes.push(
                "claude CLI not on PATH — that's fine if you use the `api` backend \
                 (set ANTHROPIC_API_KEY). For the `agent-sdk` backend (no API key; \
                 uses your Claude login, drawing the Agent SDK credit pool since \
                 2026-06-15), install Claude Code from https://claude.com/claude-code"
                    .into(),
            );
            (false, None)
        }
    };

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

    Ok(DoctorReport {
        task_journal_version: env!("CARGO_PKG_VERSION"),
        claude_in_path,
        claude_version,
        codex_in_path: tj_core::llm::codex_on_path(),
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
        /// Renders prominently in `pack`/TUI; can be filled in later
        /// with `task-journal goal <id> "<text>"`.
        #[arg(long)]
        goal: Option<String>,
        /// Parent task id — makes this a subtask of the given id.
        #[arg(long)]
        parent: Option<String>,
        /// Modules the task belongs to, comma-separated (see `module list`).
        #[arg(long, value_delimiter = ',')]
        modules: Vec<String>,
    },
    /// List tasks for the current project.
    List {
        /// Render tasks as a tree, children indented under parents.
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
    /// Embed events for semantic search (Pillar A). Computes a vector per event
    /// and stores it in the v008 `embeddings` table. `--backfill` drains the
    /// whole project; without it, only newly-unembedded events are processed.
    /// Uses the dependency-free hash embedder by default — fully offline.
    Embed {
        /// Vectorise the entire project history, not just new events.
        #[arg(long)]
        backfill: bool,
    },
    /// Semantic search over this project's journal (Pillar A). Embeds the query
    /// and returns the most relevant events by meaning, not keyword. New events
    /// are embedded on the fly, so the index stays current with zero setup.
    Ask {
        /// The question or topic to search for.
        query: String,
        /// Maximum number of results.
        #[arg(long, default_value_t = 5)]
        k: usize,
        /// Emit a JSON array instead of human lines (for tooling).
        #[arg(long)]
        json: bool,
    },
    /// Record a durable user preference (Pillar C) — e.g. "prefer terse output",
    /// "respond in Russian", "always run the full test suite before tagging".
    /// Stored user-level (across all projects) and injected into every session
    /// so the agent remembers how you work without being re-told.
    Remember {
        /// The preference text to remember.
        text: String,
    },
    /// List your stored user preferences.
    Preferences,
    /// Turn realtime hook capture on or off via a `.capture-disabled` marker.
    /// `off` no-ops the capture path of `ingest-hook` immediately — even in an
    /// already-running session — without touching the read-only SessionStart
    /// resume. Use it to silence a stale auto-capture hook.
    Capture {
        /// "on" (remove the marker), "off" (write it), or "status" (report it).
        state: String,
    },
    /// Distil this project's recurring decisions and constraints into durable
    /// semantic/procedural facts (Pillar C). MANUAL and opt-in — it makes ONE
    /// LLM call per run and is never wired to a hook, so it can't spend
    /// automatically. Facts are stored as events in a per-project "conventions"
    /// task and surface in ask/recall.
    Consolidate {
        /// Maximum number of facts to produce.
        #[arg(long, default_value_t = 8)]
        max_facts: usize,
        /// LLM backend override: claude-p (default) | anthropic | openai | ollama.
        /// Defaults to TJ_BACKEND, then claude-p (subscription, no API key).
        #[arg(long)]
        backend: Option<String>,
        /// Also write the conventions into ./CLAUDE.md as a managed block, so
        /// they're always-on for every session (regenerated on each run).
        #[arg(long)]
        write_claude_md: bool,
    },
    /// Render and print the resume pack for a task.
    Pack {
        /// Task id (e.g. tj-7f3a).
        task_id: String,
        /// Output mode: compact|full.
        #[arg(long, default_value = "compact")]
        mode: String,
    },
    /// Append a typed event to a task.
    Event {
        task_id: String,
        /// Event type: hypothesis, finding, evidence, decision, rejection,
        /// constraint, correction, reopen, supersede, close, redirect.
        #[arg(long, name = "type")]
        r#type: String,
        /// Event text body.
        #[arg(long)]
        text: String,
        /// Optional event id this corrects (for type=correction).
        #[arg(long)]
        corrects: Option<String>,
        /// Optional event id this supersedes (for type=supersede).
        #[arg(long)]
        supersedes: Option<String>,
        /// Session the event belongs to; defaults to the live session id
        /// (CLAUDE_CODE_SESSION_ID, then Codex's CODEX_THREAD_ID).
        #[arg(long)]
        session: Option<String>,
    },
    /// Print a session's journal state as JSON: its active task (the open
    /// task it last wrote to), that task's counts and latest entries, and
    /// how many tasks are open. Read by the Claude Code mod; schema
    /// `tj-state/1`.
    State {
        /// Session id; defaults to the live session id.
        #[arg(long)]
        session: Option<String>,
        /// Keep this task as the active one while it is open (the task the
        /// caller already shows), instead of the session's latest write.
        #[arg(long)]
        prefer: Option<String>,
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
        /// A line of a module's history: `module=what this task changed there`.
        /// Repeat for several modules.
        #[arg(long = "module-note")]
        module_notes: Vec<String>,
    },
    /// Attach a clickable, typed link to a task (doc, deploy, dashboard,
    /// design, …). Renders under the pack's Artifacts as `[label](url)`.
    /// Writes a `finding` event carrying the link in `meta.artifacts`.
    ArtifactAdd {
        task_id: String,
        /// Short tag: `doc`, `deploy`, `dashboard`, `design`, `pr`, …
        #[arg(long)]
        kind: String,
        /// The link target (URL or path).
        #[arg(long)]
        url: String,
        /// Human label shown on the card.
        #[arg(long)]
        label: String,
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
    /// List open tasks with no activity for N+ days. Use to clean up
    /// tasks that auto-opened, got a few events, then went silent —
    /// candidates for `task-journal close --outcome-tag abandoned`.
    Stale {
        /// Inactivity threshold in days. Default 7.
        #[arg(long, default_value_t = 7)]
        days: i64,
    },
    /// Set or update the goal of an existing task.
    Goal {
        task_id: String,
        /// New goal text (one line). Pass an empty string to clear.
        text: String,
    },
    /// The project chronicle: modules (parts of the system by meaning) and
    /// their history.
    Module {
        #[command(subcommand)]
        action: ModuleCmd,
    },
    /// Re-run artifact extraction over every event of a task and
    /// refresh the pack cache. Use after upgrading from v0.4.x — older
    /// events were ingested before the artifact column was populated,
    /// so they have empty `artifacts` JSON until reclassify backfills.
    Reclassify { task_id: String },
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
    /// Interactive TUI: browse the journal's tasks (default) or, with
    /// `--chats`, the underlying Claude Code chat-session JSONLs.
    #[command(alias = "tui")]
    Ui {
        /// Project path override (default: current directory).
        #[arg(long)]
        project: Option<String>,
        /// Legacy mode: open the chat-session browser instead of the
        /// task list. Lets you read raw Claude Code session history
        /// when the task journal alone isn't enough.
        #[arg(long)]
        chats: bool,
    },
    /// Import task-journal events from existing Claude Code session history.
    /// Parses JSONL session files and creates tasks retroactively.
    Backfill {
        /// Dry run: show what would be imported without writing.
        #[arg(long)]
        dry_run: bool,
        /// Limit to N most recent sessions (default: all).
        #[arg(long)]
        limit: Option<usize>,
        /// Project path override (default: current directory).
        #[arg(long)]
        project: Option<String>,
    },
    /// Offline memory backfill: re-read session transcripts and append
    /// significant events the realtime classifier missed (dream Pass A).
    Dream {
        /// Only sessions in the last N days (overrides the watermark).
        #[arg(long)]
        since: Option<i64>,
        /// Only this task's sessions.
        #[arg(long)]
        task: Option<String>,
        /// Show scope without calling the API or writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Cap sessions processed this run.
        #[arg(long)]
        limit: Option<usize>,
        /// LLM backend override: claude-p (default) | anthropic | openai | ollama.
        #[arg(long)]
        backend: Option<String>,
    },
    /// Finalize a task: fix a junk auto-title and close it IF the events
    /// clearly show it is done — the model decides from the content, in
    /// seconds. Omit the id to finalize every open task (batch, with a
    /// reviewable list). Add `--enrich` to also re-read the task's sessions and
    /// backfill missed events first — thorough but slow (one `claude -p` call
    /// per session; minutes on a big multi-session task).
    Complete {
        /// The task id to finalize. Omit to finalize all open tasks (batch).
        task: Option<String>,
        /// Show scope and planned actions without calling the model or writing.
        #[arg(long)]
        dry_run: bool,
        /// Also backfill missed events from the task's sessions before judging.
        /// Thorough but slow (one `claude -p` call per session).
        #[arg(long)]
        enrich: bool,
        /// Required for batch finalize when stdin is not an interactive terminal.
        #[arg(long)]
        yes: bool,
        /// LLM backend override: claude-p (default) | anthropic | openai | ollama.
        #[arg(long)]
        backend: Option<String>,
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
    /// Self-check the install: claude binary, data dirs, known projects,
    /// schema migrations. Exits 0 when all checks pass; 1 otherwise.
    Doctor {
        /// Emit a machine-readable JSON report instead of human text.
        #[arg(long)]
        json: bool,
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
    /// Hidden leftover of the classic hooks. Installs from before 0.33 still
    /// call it from `~/.claude/settings.json`, so it stays: it takes any
    /// arguments, reads and drops stdin, and writes nothing.
    #[command(hide = true, trailing_var_arg = true)]
    IngestHook {
        #[arg(allow_hyphen_values = true, num_args = 0..)]
        _args: Vec<String>,
    },
    /// Cross-task search for `rejection` events matching a topic. Helpful
    /// when the agent is about to repeat a path that was already turned
    /// down — query the topic, see the prior rejection.
    Rejected {
        /// Search topic (FTS5 when possible, LIKE fallback for tokens
        /// containing FTS-unfriendly chars like `-`).
        topic: String,
        /// Search across all projects on this machine.
        #[arg(long)]
        all_projects: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Restrict to events newer than N days.
        #[arg(long)]
        since: Option<i64>,
    },
    /// Render a task as PR-description Markdown (Summary, Changes,
    /// Why-this-approach, Verification, Affected). Reuses event log +
    /// artifacts; introduces no new tables.
    ExportPr { task_id: String },
    /// Print a task's honesty score (0–100) and completeness gaps —
    /// deterministic, zero-LLM (like `mex check`). `--json` for machines.
    Check {
        task_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Print a targeted gap-fill prompt for a task (deterministic, zero-LLM,
    /// like `mex sync --dry-run`); the in-session agent runs it to close gaps.
    Gaps {
        task_id: String,
        /// Emit the full fix prompt (default: just list gaps + score).
        #[arg(long)]
        fill: bool,
    },
    /// Export task knowledge as Claude-memory frontmatter files (feeds native dream).
    ExportMemory {
        /// Export a single task by id.
        #[arg(long, conflicts_with = "all_closed")]
        task: Option<String>,
        /// Export all closed tasks (default scope when no flag is given).
        #[arg(long)]
        all_closed: bool,
        /// Print target paths + content without writing.
        #[arg(long)]
        dry_run: bool,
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

#[derive(Subcommand)]
enum ModuleCmd {
    /// The module map and what the chronicle is missing.
    List {
        #[arg(long)]
        json: bool,
    },
    /// A module's page: state, decisions, rejections, constraints, history.
    Show { module_id: String },
    /// Create or update a module; only the fields given change.
    Save {
        module_id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// A code path prefix that marks the module (repeatable).
        #[arg(long = "path")]
        paths: Vec<String>,
        /// A term of the module (repeatable).
        #[arg(long = "term")]
        terms: Vec<String>,
        /// How the module works now.
        #[arg(long)]
        state: Option<String>,
        /// `active`, `retired` or `merged` (with `--merged-into`).
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        merged_into: Option<String>,
    },
    /// Link a task to modules, or unlink it.
    Link {
        task_id: String,
        #[arg(long = "add")]
        add: Vec<String>,
        #[arg(long = "remove")]
        remove: Vec<String>,
    },
    /// Tasks that belong to no module, with suggestions (JSON).
    Candidates {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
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
            parent,
            modules,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_dir = tj_core::paths::events_dir()?;
            let events_path = events_dir.join(format!("{project_hash}.jsonl"));
            std::fs::create_dir_all(&events_dir)?;

            let task_id = tj_core::new_task_id();

            // Validate --parent before writing the open event: the parent must
            // already exist and the link must not introduce a cycle. Needs the
            // derived SQLite state, so ingest the JSONL tail first.
            if let Some(ref parent_id) = parent {
                let state_path =
                    tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
                let conn = tj_core::db::open(&state_path)?;
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                if !tj_core::db::task_exists(&conn, parent_id)? {
                    anyhow::bail!("parent task {parent_id} does not exist");
                }
                if tj_core::db::would_create_cycle(&conn, &task_id, parent_id)? {
                    anyhow::bail!("setting parent {parent_id} would create a cycle");
                }
            }

            let mut event = tj_core::event::Event::new(
                task_id.clone(),
                tj_core::event::EventType::Open,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                context.clone().unwrap_or_else(|| title.clone()),
            );
            let mut meta = serde_json::json!({ "title": title });
            if let Some(ref parent_id) = parent {
                meta["parent_id"] = serde_json::Value::String(parent_id.clone());
            }
            // The goal rides in the open event, so ingest (and a rebuild
            // from the JSONL) restores it.
            if let Some(g) = goal {
                meta["goal"] = serde_json::Value::String(g);
            }
            if !modules.is_empty() {
                let chr = tj_core::chronicle::Chronicle::open(&cwd)?;
                let resolved = tj_core::modules::resolve(&chr.home, &chr.home_hash, &modules)?;
                for w in &resolved.warnings {
                    eprintln!("warning: {w}");
                }
                meta["modules"] = serde_json::json!(resolved.ids);
                chr.stamp(&mut meta);
            }
            event.meta = meta;

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;

            println!("{}", task_id);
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
                for t in tj_core::db::top_level_tasks(&conn, &project_hash)? {
                    println!("{} [{}] {}", t.task_id, t.status, t.title);
                    for c in tj_core::db::children_of(&conn, &t.task_id)? {
                        println!("  {} [{}] {}", c.task_id, c.status, c.title);
                    }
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
                events.retain(|e| !e.is_module());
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
        Commands::Pack { task_id, mode } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            let conn = tj_core::db::open(&state_path)?;
            if events_path.exists() {
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            }
            let pmode = match mode.as_str() {
                "compact" => tj_core::pack::PackMode::Compact,
                "full" => tj_core::pack::PackMode::Full,
                other => anyhow::bail!("unknown mode: {other}"),
            };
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
        Commands::Embed { backfill } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            if !events_path.exists() {
                anyhow::bail!("no events file at {events_path:?}");
            }
            let conn = tj_core::db::open(&state_path)?;
            // search_fts must be current before we embed from it.
            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;

            let embedder = tj_core::embed::default_embedder();
            let now = chrono::Utc::now().to_rfc3339();
            let batch = if backfill { 256 } else { 64 };
            let mut total = 0usize;
            loop {
                let n = tj_core::db::embed_pending(
                    &conn,
                    &project_hash,
                    embedder.as_ref(),
                    &now,
                    batch,
                )?;
                total += n;
                // Without --backfill, one batch of newly-unembedded events is enough.
                if n == 0 || !backfill {
                    break;
                }
            }
            sync_global_memory(&conn, &project_hash);
            println!(
                "embedded {total} event(s) with model {} ({} dim)",
                embedder.model_id(),
                embedder.dim()
            );
        }
        Commands::Ask { query, k, json } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            if !events_path.exists() {
                anyhow::bail!("no events file at {events_path:?}");
            }
            let conn = tj_core::db::open(&state_path)?;
            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;

            let embedder = tj_core::embed::default_embedder();
            // Embed-on-ask: vectorise anything new so the answer reflects the
            // latest events without the user running `embed` first.
            let now = chrono::Utc::now().to_rfc3339();
            tj_core::db::embed_pending(&conn, &project_hash, embedder.as_ref(), &now, 512)?;
            sync_global_memory(&conn, &project_hash);

            let qv = embedder.embed_one(&query)?;
            let hits =
                tj_core::db::semantic_search(&conn, &project_hash, &qv, embedder.model_id(), k)?;
            if json {
                let arr: Vec<serde_json::Value> = hits
                    .iter()
                    .map(|h| {
                        serde_json::json!({
                            "task_id": h.task_id,
                            "project_hash": project_hash,
                            "event_type": h.event_type,
                            "text": h.text,
                            "score": h.score,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string(&arr)?);
            } else if hits.is_empty() {
                println!("no matches");
            } else {
                for h in hits {
                    let snippet: String = h.text.chars().take(100).collect();
                    println!(
                        "{:.3}  [{}] {}  ({})",
                        h.score, h.event_type, snippet, h.task_id
                    );
                }
            }
        }
        Commands::Remember { text } => {
            let global = tj_core::memory::open(tj_core::paths::memory_db()?)?;
            let now = chrono::Utc::now().to_rfc3339();
            if tj_core::memory::add_preference(&global, &text, &now)? {
                println!("remembered: {}", text.trim());
            } else {
                println!("already remembered");
            }
        }
        Commands::Preferences => {
            let path = tj_core::paths::memory_db()?;
            let prefs = if path.exists() {
                tj_core::memory::list_preferences(&tj_core::memory::open(&path)?)?
            } else {
                Vec::new()
            };
            if prefs.is_empty() {
                println!("no preferences yet — add one with `task-journal remember \"...\"`");
            } else {
                for p in prefs {
                    println!("- {p}");
                }
            }
        }
        Commands::Capture { state } => {
            let marker = tj_core::paths::data_dir()?.join(".capture-disabled");
            match state.trim().to_lowercase().as_str() {
                "off" | "false" | "0" => {
                    std::fs::create_dir_all(marker.parent().unwrap())?;
                    std::fs::write(&marker, "")?;
                    println!("realtime capture OFF — the marker no-ops ingest-hook capture now (resume still works).");
                }
                "on" | "true" | "1" => {
                    let _ = std::fs::remove_file(&marker);
                    println!("realtime capture ON.");
                }
                "status" => {
                    if marker.exists() {
                        println!("realtime capture OFF (.capture-disabled present).");
                    } else {
                        println!("realtime capture ON.");
                    }
                }
                other => anyhow::bail!("expected `on`, `off`, or `status`, got `{other}`"),
            }
        }
        Commands::Consolidate {
            max_facts,
            backend,
            write_claude_md,
        } => {
            run_consolidate(max_facts, backend.as_deref(), write_claude_md)?;
        }
        Commands::Event {
            task_id,
            r#type,
            text,
            corrects,
            supersedes,
            session,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));

            // Same guard as the MCP tool: a mistyped id must not leave an
            // orphan event behind.
            let event_type = parse_event_type(&r#type)?;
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
                    tj_core::chronicle::Chronicle::open(&cwd).ok().as_ref(),
                )?
            } else {
                tj_core::session_state::SessionState {
                    schema: tj_core::session_state::SCHEMA,
                    session_id: session,
                    open_tasks: 0,
                    active: None,
                    archive: Vec::new(),
                }
            };

            println!("{}", serde_json::to_string(&state)?);
        }
        Commands::ArtifactAdd {
            task_id,
            kind,
            url,
            label,
        } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            std::fs::create_dir_all(events_path.parent().unwrap())?;

            // A `finding` event carries the link in meta.artifacts; index_event
            // merges it so it renders under the pack's Artifacts.
            let mut event = tj_core::event::Event::new(
                &task_id,
                tj_core::event::EventType::Finding,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                format!("📎 {kind}: {label} — {url}"),
            );
            event.meta = tj_core::artifacts::link_event_meta(&kind, &url, &label);

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            println!("{}", event.event_id);
        }
        Commands::Close {
            task_id,
            reason,
            outcome,
            outcome_tag,
            module_notes,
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
            let mut notes = Vec::new();
            for note in &module_notes {
                let Some((module, text)) = note.split_once('=') else {
                    anyhow::bail!("--module-note expects module=text, got {note:?}");
                };
                notes.push((module.trim().to_string(), text.trim().to_string()));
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
            // A note to an unknown module fails the close before it is written.
            let chr = if notes.is_empty() {
                None
            } else {
                Some(tj_core::chronicle::Chronicle::open(&cwd)?)
            };
            for (module, _) in notes.iter_mut() {
                let chr = chr.as_ref().expect("opened when notes are given");
                let resolved = tj_core::modules::resolve(
                    &chr.home,
                    &chr.home_hash,
                    std::slice::from_ref(module),
                )?;
                for w in &resolved.warnings {
                    eprintln!("warning: {w}");
                }
                *module = resolved.ids[0].clone();
            }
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
            if !notes.is_empty() {
                meta.insert("module_notes".into(), tj_core::modules::notes_meta(&notes));
                if let Some(chr) = &chr {
                    if chr.member_hash.is_some() {
                        meta.insert(
                            tj_core::chronicle::HOME_KEY.into(),
                            chr.home_hash.clone().into(),
                        );
                    }
                }
            }
            // Layer-2 close harvest: stamp deterministic git/gh refs (commit,
            // branch, PR) so the closed pack reads as a clickable ledger of
            // what shipped. Best-effort; structured artifacts are merged in
            // db::index_event — never fails the close.
            let arts = tj_core::harvest::harvest(&cwd);
            if !arts.is_empty() {
                if let Ok(v) = serde_json::to_value(&arts) {
                    meta.insert("artifacts".into(), v);
                }
            }
            if !meta.is_empty() {
                event.meta = serde_json::Value::Object(meta);
            }

            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;
            if open_kids > 0 {
                eprintln!("note: {open_kids} open subtask(s) under {task_id}");
            }

            // Non-blocking completeness warning. The close above already
            // succeeded; re-open, apply the close event to the index, then
            // assess. Any error here must NOT fail the close — handle
            // locally, never `?`-propagate.
            if let Ok(conn) = tj_core::db::open(&state_path) {
                let _ = tj_core::db::ingest_new_events(&conn, &events_path, &project_hash);
                if let Ok(report) = tj_core::completeness::assess(
                    &conn,
                    &task_id,
                    tj_core::completeness::pending_count(),
                ) {
                    if !report.is_complete() {
                        eprintln!(
                            "note: task {task_id} closed with {} completeness gap(s):",
                            report.gaps.len()
                        );
                        for g in &report.gaps {
                            eprintln!("  ⚠ {}", g.detail);
                        }
                    }
                }
            }

            println!("{}", event.event_id);
        }
        Commands::Stale { days } => {
            let cwd = std::env::current_dir()?;
            let project_hash = tj_core::project_hash::from_path(&cwd)?;
            let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
            let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
            let conn = tj_core::db::open(&state_path)?;
            if events_path.exists() {
                tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            }
            let stale = tj_core::db::stale_tasks(&conn, days)?;
            if stale.is_empty() {
                println!("(no stale tasks — all open tasks active within {days} days)");
            } else {
                println!("# Stale tasks (idle ≥ {days} days)\n");
                for t in stale {
                    println!(
                        "{}  {} days idle  {}  {}",
                        t.task_id, t.days_idle, t.last_event_at, t.title
                    );
                }
                println!(
                    "\nClose abandoned ones with: task-journal close <id> --outcome-tag abandoned --reason <why>"
                );
            }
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
        Commands::Goal { task_id, text } => {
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

            // An amend event carries the change, so a rebuild from the
            // JSONL restores it; ingest applies it to the task row.
            let mut event = tj_core::event::Event::new(
                &task_id,
                tj_core::event::EventType::Amend,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                format!("goal: {text}"),
            );
            event.meta = serde_json::json!({ "goal": text });
            let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
            writer.append(&event)?;
            writer.flush_durable()?;

            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            println!("ok");
        }
        Commands::Module { action } => run_module(action)?,
        Commands::Reclassify { task_id } => {
            // Walk events_index for this task, re-run artifact extraction
            // over each event's text (looked up via search_fts), and
            // overwrite the artifacts column. Pack cache is wiped after
            // so the next render picks up the new artifacts block. Used
            // primarily to backfill v0.4.x events that were ingested
            // before extraction existed.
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
            let count = tj_core::db::reclassify_task_artifacts(&conn, &task_id)?;
            println!("reclassified {} events", count);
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
        Commands::Doctor { json } => {
            let report = run_doctor()?;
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
        Commands::Dream {
            since,
            task,
            dry_run,
            limit,
            backend,
        } => {
            run_dream_op(since, task, dry_run, limit, backend.as_deref())?;
        }
        Commands::Complete {
            task,
            dry_run,
            enrich,
            yes,
            backend,
        } => match task {
            Some(id) => run_complete_single(&id, dry_run, enrich, backend.as_deref())?,
            None => run_complete_batch(dry_run, enrich, yes, backend.as_deref())?,
        },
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

            let mut all_events = read_events_lenient(&events_path, "export")?;
            // Module lines are the project's map, not a task: hosts group an
            // export by task id, so they stay out of every format.
            all_events.retain(|e| !e.is_module());

            // Filter to specific task if requested.
            let events: Vec<&tj_core::event::Event> = if let Some(ref tid) = task {
                all_events.iter().filter(|e| e.task_id == *tid).collect()
            } else {
                all_events.iter().collect()
            };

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
        Commands::Search {
            query,
            limit,
            all_projects,
            event_type,
        } => {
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
        Commands::Ui { project, chats } => {
            let project_path = match project {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_dir()?,
            };
            if chats {
                // Legacy chat-session browser. Bail early when there's
                // nothing to show — the old behavior — so users running
                // `--chats` outside a Claude Code project don't get a
                // confusing empty TUI.
                let mut app = tui::app::App::new_chats(&project_path)?;
                let empty = app
                    .session_list
                    .as_ref()
                    .map(|sl| sl.sessions.is_empty())
                    .unwrap_or(true);
                if empty {
                    eprintln!(
                        "No Claude Code sessions found for: {}",
                        project_path.display()
                    );
                    return Ok(());
                }
                app.run()?;
            } else {
                // Default: task journal browser. Empty list is fine —
                // TaskList renders a helpful "no tasks yet" placeholder
                // pointing at create / install-hooks --backfill.
                let mut app = tui::app::App::new(&project_path)?;
                app.run()?;
            }
        }
        Commands::Backfill {
            dry_run,
            limit,
            project,
        } => {
            use tj_core::session::{discovery, extractor, parser};

            let project_path = match project {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_dir()?,
            };

            let project_hash = tj_core::project_hash::from_path(&project_path)?;
            let events_dir = tj_core::paths::events_dir()?;
            let events_path = events_dir.join(format!("{project_hash}.jsonl"));

            // Find the Claude Code project directory for this path.
            let proj_dir = discovery::find_project_dir(&project_path)?;
            let proj_dir = match proj_dir {
                Some(d) => d,
                None => {
                    eprintln!(
                        "No Claude Code sessions found for: {} — backfill reads Claude Code \
transcripts only (Codex sessions are not read yet)",
                        project_path.display()
                    );
                    eprintln!(
                        "Looked in: {}",
                        discovery::projects_dir()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|_| "?".into())
                    );
                    return Ok(());
                }
            };

            // Check which sessions are already imported (idempotent): a session
            // counts once some event is tagged with it in `meta.session_id` —
            // not merely mentioned in some unrelated event's text.
            let already_imported: std::collections::HashSet<String> =
                std::fs::read_to_string(&events_path)
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| serde_json::from_str::<tj_core::event::Event>(l).ok())
                    .filter_map(|e| {
                        e.meta
                            .get("session_id")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                    })
                    .collect();

            // List available sessions. --limit counts only sessions not yet
            // imported, so a rerun reaches older ones; imported ones stay in
            // the list and are reported as skipped below.
            let mut sessions = discovery::list_sessions(&proj_dir)?;
            if let Some(max) = limit {
                let mut fresh = 0;
                sessions.retain(|p| {
                    let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or("?");
                    if already_imported.contains(id) {
                        return true;
                    }

                    fresh += 1;
                    fresh <= max
                });
            }

            if sessions.is_empty() {
                eprintln!("No session JSONL files found in: {}", proj_dir.display());
                return Ok(());
            }

            eprintln!(
                "Found {} session(s) for {}",
                sessions.len(),
                project_path.display()
            );

            let mut total_tasks = 0;
            let mut total_events = 0;

            for session_path in &sessions {
                let session_id = session_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("?")
                    .to_string();

                if already_imported.contains(&session_id) {
                    eprintln!(
                        "  ⊘ {} — already imported, skipping",
                        &session_id[..8.min(session_id.len())]
                    );
                    continue;
                }

                // Parse the session JSONL.
                let parsed = match parser::parse_session(session_path) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!(
                            "  ✗ {} — parse error: {}",
                            &session_id[..8.min(session_id.len())],
                            e
                        );
                        continue;
                    }
                };

                // Extract events.
                let task = match extractor::extract_from_session(&parsed) {
                    Some(t) => t,
                    None => {
                        eprintln!(
                            "  ⊘ {} — too small ({} msgs), skipping",
                            &session_id[..8.min(session_id.len())],
                            parsed.user_message_count()
                        );
                        continue;
                    }
                };

                if dry_run {
                    eprintln!(
                        "  ▸ {} → task {} \"{}\" ({} events)",
                        &session_id[..8.min(session_id.len())],
                        task.task_id,
                        task.title.chars().take(60).collect::<String>(),
                        task.events.len()
                    );
                    for ev in &task.events {
                        let etype = serde_json::to_value(ev.event_type)
                            .ok()
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_else(|| "?".into());
                        eprintln!(
                            "      {:12} {}",
                            etype,
                            ev.text.chars().take(80).collect::<String>()
                        );
                    }
                } else {
                    // Write events to JSONL.
                    std::fs::create_dir_all(&events_dir)?;
                    let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
                    for event in &task.events {
                        writer.append(event)?;
                    }
                    writer.flush_durable()?;

                    eprintln!(
                        "  ✓ {} → {} \"{}\" ({} events)",
                        &session_id[..8.min(session_id.len())],
                        task.task_id,
                        task.title.chars().take(60).collect::<String>(),
                        task.events.len()
                    );
                }

                total_tasks += 1;
                total_events += task.events.len();
            }

            if dry_run {
                eprintln!(
                    "\nDry run: would create {total_tasks} task(s) with {total_events} event(s)."
                );
                eprintln!("Run without --dry-run to import.");
            } else {
                // Index the appended events so search / pack see them now.
                if total_tasks > 0 {
                    let state_path =
                        tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
                    let conn = tj_core::db::open(&state_path)?;
                    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
                }
                eprintln!("\nImported {total_tasks} task(s) with {total_events} event(s).");
            }
        }
        Commands::Rejected {
            topic,
            all_projects,
            limit,
            since,
        } => {
            run_rejected(&topic, all_projects, limit, since)?;
        }
        Commands::ExportPr { task_id } => {
            run_export_pr(&task_id)?;
        }
        Commands::Check { task_id, json } => {
            run_check(&task_id, json)?;
        }
        Commands::Gaps { task_id, fill } => {
            run_gaps(&task_id, fill)?;
        }
        Commands::ExportMemory {
            task,
            all_closed,
            dry_run,
        } => {
            run_export_memory(task.as_deref(), all_closed, dry_run)?;
        }
    }
    Ok(())
}

/// Tokens FTS5 considers special — fall back to LIKE when the topic
/// contains one of these. Mirrors the heuristic in `task_search`.
fn topic_is_fts_safe(topic: &str) -> bool {
    !topic
        .chars()
        .any(|c| matches!(c, '-' | '"' | '*' | ':' | '(' | ')'))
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
fn warn_skipped_project(hash: &str, err: impl std::fmt::Display) {
    eprintln!("warning: skipping project {hash}: {err}");
}

fn run_rejected(topic: &str, all_projects: bool, limit: usize, since: Option<i64>) -> Result<()> {
    let cutoff: Option<String> = since.map(|d| {
        (chrono::Utc::now() - chrono::Duration::days(d))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    });

    let state_dir = tj_core::paths::state_dir()?;
    let project_filter: Option<String> = if all_projects {
        None
    } else {
        let cwd = std::env::current_dir()?;
        Some(tj_core::project_hash::from_path(&cwd)?)
    };

    let hashes: Vec<String> = if let Some(h) = &project_filter {
        // Lazy-create the SQLite for the current project so the cwd
        // case still works on a fresh clone (no events_dir yet).
        let events_path = tj_core::paths::events_dir()?.join(format!("{h}.jsonl"));
        if events_path.exists() {
            let state_path = state_dir.join(format!("{h}.sqlite"));
            let conn = tj_core::db::open(&state_path)?;
            tj_core::db::ingest_new_events(&conn, &events_path, h)?;
        }
        vec![h.clone()]
    } else {
        tj_core::db::list_all_projects(&state_dir)?
    };

    // Collect → sort by ts desc → take limit. A single UNION ALL across
    // attached DBs would be faster but rusqlite's bundled build doesn't
    // ship ATTACH-friendly ergonomics; per-project loop is fine here.
    let mut hits: Vec<(String, String, String, String, String)> = Vec::new();
    // Only the --all-projects sweep reports a skipped project: the current
    // project of a fresh clone legitimately has no tables yet.
    let skip = |hash: &str, e: rusqlite::Error| {
        if all_projects {
            warn_skipped_project(hash, e);
        }
    };
    for hash in hashes {
        let path = state_dir.join(format!("{hash}.sqlite"));
        let conn = match rusqlite::Connection::open(&path) {
            Ok(c) => c,
            Err(e) => {
                skip(&hash, e);
                continue;
            }
        };

        let use_fts = topic_is_fts_safe(topic);
        let sql = if use_fts {
            "SELECT ei.event_id, ei.task_id, ei.timestamp, sf.text, t.title
             FROM events_index ei
             JOIN search_fts sf ON sf.event_id = ei.event_id
             JOIN tasks t ON t.task_id = ei.task_id
             WHERE ei.type = 'rejection'
               AND search_fts MATCH ?1
               AND (?2 IS NULL OR ei.timestamp >= ?2)
             ORDER BY ei.timestamp DESC LIMIT ?3"
        } else {
            "SELECT ei.event_id, ei.task_id, ei.timestamp, sf.text, t.title
             FROM events_index ei
             JOIN search_fts sf ON sf.event_id = ei.event_id
             JOIN tasks t ON t.task_id = ei.task_id
             WHERE ei.type = 'rejection'
               AND sf.text LIKE ?1
               AND (?2 IS NULL OR ei.timestamp >= ?2)
             ORDER BY ei.timestamp DESC LIMIT ?3"
        };

        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(e) => {
                skip(&hash, e);
                continue;
            }
        };
        let bind_q = if use_fts {
            topic.to_string()
        } else {
            format!("%{topic}%")
        };
        let rows = match stmt.query_map(rusqlite::params![bind_q, cutoff, limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                r.get::<_, String>(4)?,
            ))
        }) {
            Ok(r) => r,
            Err(e) => {
                skip(&hash, e);
                continue;
            }
        };
        // Keep going past a row that fails to map, but say so once.
        let mut first_err = None;
        for row in rows {
            match row {
                Ok(row) => hits.push(row),
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        if let Some(e) = first_err {
            eprintln!("warning: skipped unreadable rejection row(s) in project {hash}: {e}");
        }
    }

    // Cross-project re-sort. Within one project the SQL ORDER BY
    // already did this, but UNION-ALL semantics need a second pass.
    hits.sort_by(|a, b| b.2.cmp(&a.2));
    hits.truncate(limit);

    for (_eid, task_id, ts, text, title) in hits {
        // YYYY-MM-DD slice of an RFC3339 timestamp; cheap and stable.
        let date = ts.get(..10).unwrap_or(&ts);
        // Squash newlines so multi-line rejections still render as
        // one block per hit.
        let one_line: String = text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        println!("{task_id}\t{date}\t\"{one_line}\"");
        println!("\t\t(in task: {title})");
    }
    Ok(())
}

fn run_export_pr(task_id: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    if events_path.exists() {
        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
    }

    // Fetch task title up-front; bail with a typed exit code so callers
    // can distinguish "not found" from a generic IO error.
    let title: String = match conn.query_row(
        "SELECT title FROM tasks WHERE task_id = ?1",
        rusqlite::params![task_id],
        |r| r.get::<_, String>(0),
    ) {
        Ok(t) => t,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            eprintln!("Error: task not found: {task_id}");
            std::process::exit(1);
        }
        Err(e) => return Err(e.into()),
    };

    let meta = tj_core::db::task_metadata(&conn, task_id)?.unwrap_or_default();
    let summary = meta.goal.unwrap_or_else(|| title.clone());

    // Changes / Why list exactly the pack's Active decisions / Rejected,
    // reversed so the PR description reads like a narrative (oldest first).
    let one_lines = |choices: Vec<tj_core::pack::Choice>| -> Vec<String> {
        choices
            .iter()
            .rev()
            .filter_map(|c| {
                let one_line = c.text.lines().next().unwrap_or("").trim();
                (!one_line.is_empty()).then(|| format!("{one_line}{}", c.marker()))
            })
            .collect()
    };
    let decisions = one_lines(tj_core::pack::active_decisions(&conn, task_id)?);
    let rejections = one_lines(tj_core::pack::rejections(&conn, task_id)?);

    let mut stmt = conn.prepare(
        "SELECT sf.text FROM events_index ei
         LEFT JOIN search_fts sf ON sf.event_id = ei.event_id
         WHERE ei.task_id = ?1 AND ei.type = 'evidence' AND ei.corrected_by IS NULL
         ORDER BY ei.timestamp ASC",
    )?;
    let rows = stmt.query_map(rusqlite::params![task_id], |r| {
        let txt: Option<String> = r.get(0)?;
        Ok(txt.unwrap_or_default())
    })?;
    let mut evidence: Vec<String> = Vec::new();
    for row in rows {
        let text = row?;
        let one_line: String = text.lines().next().unwrap_or("").trim().to_string();
        if !one_line.is_empty() {
            evidence.push(one_line);
        }
    }

    let arts = tj_core::db::task_artifacts(&conn, task_id)?;

    let mut out = String::new();
    out.push_str("## Summary\n");
    out.push_str(&summary);
    out.push_str("\n\n");

    out.push_str("## Changes\n");
    if decisions.is_empty() {
        out.push_str("- (no decision events recorded)\n");
    } else {
        for d in &decisions {
            out.push_str(&format!("- {d}\n"));
        }
    }
    out.push('\n');

    if !rejections.is_empty() {
        out.push_str("## Why this approach (vs alternatives)\n");
        for r in &rejections {
            out.push_str(&format!("- {r}\n"));
        }
        out.push('\n');
    }

    if !evidence.is_empty() {
        out.push_str("## Verification\n");
        for e in &evidence {
            out.push_str(&format!("- {e}\n"));
        }
        out.push('\n');
    }

    let any_arts = !arts.files.is_empty()
        || !arts.commit_hashes.is_empty()
        || !arts.linked_issues.is_empty()
        || !arts.branch_names.is_empty()
        || !arts.pr_urls.is_empty();
    if any_arts {
        out.push_str("## Affected\n");
        if !arts.files.is_empty() {
            out.push_str(&format!("- Files: {}\n", arts.files.join(", ")));
        }
        if !arts.commit_hashes.is_empty() {
            out.push_str(&format!("- Commits: {}\n", arts.commit_hashes.join(", ")));
        }
        if !arts.linked_issues.is_empty() {
            out.push_str(&format!("- Issues: {}\n", arts.linked_issues.join(", ")));
        }
        if !arts.branch_names.is_empty() {
            out.push_str(&format!("- Branches: {}\n", arts.branch_names.join(", ")));
        }
        if !arts.pr_urls.is_empty() {
            out.push_str(&format!("- PRs: {}\n", arts.pr_urls.join(", ")));
        }
        out.push('\n');
    }

    print!("{}", out);
    Ok(())
}

/// Severity label for a gap weight (10/3/1 → error/warn/info).
fn severity_for(weight: u32) -> &'static str {
    match weight {
        10 => "error",
        3 => "warn",
        _ => "info",
    }
}

/// Open the project DB, ingest new events, and build the full completeness
/// report — structural gaps plus artifact honesty drift — for `task_id`.
/// Exits(1) when the task is unknown.
fn assess_task(
    task_id: &str,
) -> Result<(
    rusqlite::Connection,
    tj_core::completeness::CompletenessReport,
)> {
    let cwd = std::env::current_dir()?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    if events_path.exists() {
        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
    }

    // Typed not-found exit, mirroring run_export_pr.
    if let Err(rusqlite::Error::QueryReturnedNoRows) = conn.query_row(
        "SELECT 1 FROM tasks WHERE task_id = ?1",
        rusqlite::params![task_id],
        |r| r.get::<_, i64>(0),
    ) {
        eprintln!("Error: task not found: {task_id}");
        std::process::exit(1);
    }

    let mut report =
        tj_core::completeness::assess(&conn, task_id, tj_core::completeness::pending_count())?;
    let arts = tj_core::db::task_artifacts(&conn, task_id)?;
    report
        .gaps
        .extend(tj_core::completeness::artifact_gaps_for_cwd(&arts));
    Ok((conn, report))
}

/// `task-journal check <id> [--json]` — print honesty score + gaps.
fn run_check(task_id: &str, json: bool) -> Result<()> {
    let (_conn, report) = assess_task(task_id)?;
    if json {
        let gaps: Vec<_> = report
            .gaps
            .iter()
            .map(|g| {
                serde_json::json!({
                    "kind": format!("{:?}", g.kind),
                    "severity": severity_for(g.kind.weight()),
                    "detail": g.detail,
                })
            })
            .collect();
        let out = serde_json::json!({
            "task_id": task_id,
            "score": report.score(),
            "gaps": gaps,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!(
            "honesty score: {}/100 ({} gap(s))",
            report.score(),
            report.gaps.len()
        );
        for g in &report.gaps {
            println!("- [{}] {}", severity_for(g.kind.weight()), g.detail);
        }
    }
    Ok(())
}

/// `task-journal gaps <id> [--fill]` — list gaps, or with `--fill` print the
/// deterministic gap-fill prompt (embedding the current pack) for the agent.
fn run_gaps(task_id: &str, fill: bool) -> Result<()> {
    let (conn, report) = assess_task(task_id)?;
    if !fill {
        println!(
            "honesty score: {}/100 ({} gap(s))",
            report.score(),
            report.gaps.len()
        );
        for g in &report.gaps {
            println!("- [{}] {}", severity_for(g.kind.weight()), g.detail);
        }
        return Ok(());
    }
    let pack = tj_core::pack::assemble(&conn, task_id, tj_core::pack::PackMode::Full)?;
    match tj_core::completeness::build_gap_fill_prompt(task_id, &report, &pack.text) {
        Some(prompt) => print!("{prompt}"),
        None => println!("honesty score: 100/100 — no gaps to fill"),
    }
    Ok(())
}

fn run_export_memory(task: Option<&str>, _all_closed: bool, dry_run: bool) -> Result<()> {
    const MAX_ITEMS: usize = 10;

    let cwd = std::env::current_dir()?;
    let cwd_str = cwd.to_string_lossy().to_string();
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    if events_path.exists() {
        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
    }

    // Resolve scope.
    let task_ids: Vec<String> = match task {
        Some(id) => {
            let exists: bool = conn
                .query_row(
                    "SELECT 1 FROM tasks WHERE task_id = ?1",
                    rusqlite::params![id],
                    |_| Ok(true),
                )
                .unwrap_or(false);
            if !exists {
                eprintln!("Error: task not found: {id}");
                std::process::exit(1);
            }
            vec![id.to_string()]
        }
        None => {
            // default + --all-closed → all closed tasks
            let mut stmt =
                conn.prepare("SELECT task_id FROM tasks WHERE status='closed' ORDER BY task_id")?;
            let ids = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            ids
        }
    };

    if task_ids.is_empty() {
        eprintln!("note: no closed tasks to export");
        return Ok(());
    }

    // Memory dir: ~/.claude/projects/<encoded-cwd>/memory/
    let memory_dir = tj_core::session::discovery::projects_dir()?
        .join(tj_core::session::discovery::encode_project_path(&cwd_str))
        .join("memory");

    for id in &task_ids {
        let title: String = conn.query_row(
            "SELECT title FROM tasks WHERE task_id = ?1",
            rusqlite::params![id],
            |r| r.get(0),
        )?;
        let meta = tj_core::db::task_metadata(&conn, id)?.unwrap_or_default();

        // One-liners, oldest-first (== run_export_pr style). Decisions are the
        // pack's Active decisions; constraints skip bookkeeping (model
        // switches) and corrected ones by the same rules.
        let decisions: Vec<String> = tj_core::pack::active_decisions(&conn, id)?
            .iter()
            .rev()
            .filter_map(|c| {
                let line = c.text.lines().next().unwrap_or("").trim();
                (!line.is_empty()).then(|| format!("{line}{}", c.marker()))
            })
            .take(MAX_ITEMS)
            .collect();

        let mut stmt = conn.prepare(
            "SELECT sf.text FROM events_index ei
             LEFT JOIN search_fts sf ON sf.event_id = ei.event_id
             WHERE ei.task_id = ?1 AND ei.type = 'constraint'
               AND ei.bookkeeping = 0 AND ei.corrected_by IS NULL
             ORDER BY ei.timestamp ASC",
        )?;
        let rows = stmt.query_map(rusqlite::params![id], |r| {
            Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())
        })?;
        let mut constraints = Vec::new();
        for row in rows {
            let text = row?;
            let line = text.lines().next().unwrap_or("").trim().to_string();
            if !line.is_empty() && constraints.len() < MAX_ITEMS {
                constraints.push(line);
            }
        }

        let slug = tj_core::frontmatter::slugify(&title);
        let content = tj_core::frontmatter::render_memory(&tj_core::frontmatter::MemoryInput {
            title: &title,
            meta: &meta,
            decisions: &decisions,
            constraints: &constraints,
        });
        let file_path = memory_dir.join(format!("tj-{id}-{slug}.md"));

        if dry_run {
            println!("# would write: {}", file_path.display());
            println!("{content}");
        } else {
            std::fs::create_dir_all(&memory_dir)?;
            std::fs::write(&file_path, content)?;
            println!("wrote {}", file_path.display());
        }
    }
    Ok(())
}

/// Best-effort sync of a project's high-signal events into the global
/// cross-project memory index. Never fails the caller — a slightly stale recall
/// index is fine; a broken `ask`/`embed` is not.
fn sync_global_memory(project_conn: &rusqlite::Connection, project_hash: &str) {
    let result = tj_core::paths::memory_db()
        .and_then(tj_core::memory::open)
        .and_then(|g| tj_core::memory::sync_from_project(&g, project_conn, project_hash));
    if let Err(e) = result {
        tracing::debug!("global memory sync skipped: {e:#}");
    }
}

/// Takes task-journal's hooks (`ingest-hook`, `nudge`, `recall-hook`) and its
/// legacy env key out of a settings.json / hooks.json object. Surgical: other
/// tools' hooks and env entries stay (the old `remove("hooks")` nuked
/// everyone's — the bxl bug); a matcher, event, `hooks` or `env` block this
/// leaves empty goes too.
///
/// Nothing calls it yet: `install-hooks` is gone, and `doctor --fix` (a later
/// task) will use it to clean the hook entries old installs left behind.
#[allow(dead_code)]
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

const CONSOLIDATE_TASK_TITLE: &str = "Project conventions (consolidated)";

/// Dream backfill, shared by `dream` and `complete`: re-read the in-scope
/// session transcripts and append the events the live capture missed, via the
/// chosen pluggable LLM backend. Skips cleanly when no backend is available.
fn run_dream_op(
    since: Option<i64>,
    task: Option<String>,
    dry_run: bool,
    limit: Option<usize>,
    backend: Option<&str>,
) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;

    // 1. Resolve session files in scope.
    let project_dir = tj_core::session::discovery::find_project_dir(&cwd)?;
    let Some(project_dir) = project_dir else {
        println!(
            "dream: no Claude Code session directory for this project — dream mines \
Claude Code transcripts only (Codex sessions are not read yet)"
        );
        return Ok(());
    };
    let session_paths = tj_core::session::discovery::list_sessions(&project_dir)?;

    let since_time = if let Some(days) = since {
        Some(
            std::time::SystemTime::now()
                - std::time::Duration::from_secs((days.max(0) as u64) * 86_400),
        )
    } else {
        match tj_core::dream::state::last_dream_at(&conn, &project_hash)? {
            Some(ts) => chrono::DateTime::parse_from_rfc3339(&ts)
                .ok()
                .map(std::time::SystemTime::from),
            None => None,
        }
    };

    let scoped: Vec<tj_core::dream::scope::SessionFile> = session_paths
        .into_iter()
        .filter_map(|p| {
            let mtime = std::fs::metadata(&p).ok()?.modified().ok()?;
            Some(tj_core::dream::scope::SessionFile { path: p, mtime })
        })
        .collect();
    let mtimes: std::collections::HashMap<std::path::PathBuf, std::time::SystemTime> =
        scoped.iter().map(|s| (s.path.clone(), s.mtime)).collect();
    let in_scope = tj_core::dream::scope::in_scope(scoped, since_time, limit);

    // 2. Assemble (session_id, BackfillInput) per session.
    let run_id = ulid::Ulid::new().to_string();
    let (sessions, unreadable) = build_dream_inputs(&events_path, &in_scope, task.as_deref())?;

    let opts = tj_core::dream::DreamOptions {
        project_hash: project_hash.clone(),
        dry_run,
    };
    if dry_run {
        println!("dream (dry-run): {} session(s) in scope", sessions.len());
        return Ok(());
    }

    // 3. Backend via the unified pluggable selector (default claude-p).
    let llm = match tj_core::llm::backend_from_env(backend)? {
        Some(l) => l,
        None => {
            println!(
                "dream: no usable LLM backend. Default `claude-p` needs Claude Code on \
PATH; or pick one via --backend / TJ_BACKEND: anthropic, openai, ollama (free, local)."
            );
            return Ok(());
        }
    };
    let dream_backend = tj_core::dream::llm_backend::LlmDreamBackend::new(llm);
    eprintln!("dream: backend={}", dream_backend.backend_name());
    let report = tj_core::dream::run_dream(
        &conn,
        &events_path,
        &opts,
        &dream_backend,
        sessions,
        &run_id,
    )?;

    // 4. Advance the watermark — only on an unscoped run (--task / --limit /
    // --since skip sessions they never looked at), and only to the newest
    // session such that it and every older in-scope one were mined cleanly.
    if since.is_none() && task.is_none() && limit.is_none() {
        let mined: Vec<(std::time::SystemTime, bool)> = in_scope
            .iter()
            .map(|p| {
                let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let clean = !unreadable.iter().any(|u| u == id)
                    && !report.failed_sessions.iter().any(|f| f == id);
                (mtimes[p], clean)
            })
            .collect();
        if let Some(t) = tj_core::dream::scope::next_watermark(&mined) {
            let at = chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339();
            tj_core::dream::state::set_last_dream_at(&conn, &project_hash, &at)?;
        }
    }

    let mut summary = format!(
        "dream: {} session(s) processed, {} event(s) backfilled",
        report.sessions_processed, report.events_backfilled
    );
    if report.events_dropped_unknown_task > 0 {
        summary.push_str(&format!(
            ", {} dropped (unknown task id)",
            report.events_dropped_unknown_task
        ));
    }
    if !report.failed_sessions.is_empty() {
        summary.push_str(&format!(
            ", {} only partly mined (retried next run)",
            report.failed_sessions.len()
        ));
    }
    println!("{summary}");
    Ok(())
}

// ---------------------------------------------------------------------------
// complete / finalize: enrich a task's memory, fix a junk title, and close it
// if the events clearly show it is done. The model judges from content.
// ---------------------------------------------------------------------------

/// What `finalize_one_task` did, for the caller to report.
#[derive(Default)]
struct FinalizeOutcome {
    enriched: usize,
    retitled: Option<(String, String)>,
    closed: bool,
    done: bool,
    reason: String,
    /// True when no LLM backend was available — nothing was judged or written.
    skipped_no_backend: bool,
    /// Exact token usage spent on this task (judge + any enrich calls).
    spent: tj_core::llm::LlmUsage,
    /// Estimated memory compression: raw session tokens → compact pack tokens.
    saved: Option<Savings>,
}

/// Rough memory-compression estimate for a finalized task (≈ chars / 4).
#[derive(Default, Clone, Copy)]
struct Savings {
    raw_tokens: u64,
    pack_tokens: u64,
}

/// ~tokens from a char count (a rough 4-chars-per-token estimate — enough for
/// an order-of-magnitude "how much memory this compresses" signal).
fn est_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}

/// Estimate how much raw session material a task's compact pack stands in for:
/// the summed transcript size of the sessions it touched vs the pack size.
/// `None` when sessions aren't reachable (no project dir).
fn compute_savings(
    conn: &rusqlite::Connection,
    events_path: &std::path::Path,
    project_dir: Option<&std::path::Path>,
    task_id: &str,
) -> Option<Savings> {
    let dir = project_dir?;
    let sessions = task_sessions(events_path, dir, task_id).ok()?;
    if sessions.is_empty() {
        return None;
    }
    let raw_chars: usize = sessions.iter().map(|(_, inp)| inp.transcript.len()).sum();
    let pack = tj_core::pack::assemble(conn, task_id, tj_core::pack::PackMode::Compact).ok()?;
    Some(Savings {
        raw_tokens: est_tokens(raw_chars),
        pack_tokens: est_tokens(pack.text.len()),
    })
}

/// Format a token count compactly: 980 → "980", 3_240 → "3.2k", 88_000 → "88k",
/// 2_760_000 → "2.8M".
fn fmt_tokens(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 100_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else if n < 1_000_000 {
        format!("{}k", n / 1_000)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

/// Human spent/saved suffix for a finalize line, e.g.
/// " | spent 3.2k tok ($0.0012) · saved ~88k→1.5k tok (59×)".
fn stats_suffix(spent: &tj_core::llm::LlmUsage, saved: &Option<Savings>) -> String {
    let mut parts = Vec::new();
    // claude -p reports a (notional) dollar cost but muddy token counts — its
    // big prompt lands in `cache_creation`, not `input_tokens` — so lead with
    // the cost there. API backends report no cost but clean tokens, so show
    // those instead.
    match spent.cost_usd {
        Some(c) if c > 0.0 => parts.push(format!("cost ${c:.4}")),
        _ if spent.total_tokens() > 0 => {
            parts.push(format!("spent {} tok", fmt_tokens(spent.total_tokens())))
        }
        _ => {}
    }
    if let Some(s) = saved {
        if s.pack_tokens > 0 && s.raw_tokens > s.pack_tokens {
            let factor = s.raw_tokens as f64 / s.pack_tokens as f64;
            parts.push(format!(
                "saved ~{}→{} tok ({:.0}×)",
                fmt_tokens(s.raw_tokens),
                fmt_tokens(s.pack_tokens),
                factor
            ));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" | {}", parts.join(" · "))
    }
}

/// Per-project handles threaded through the finalize helpers.
struct ProjectCtx<'a> {
    conn: &'a rusqlite::Connection,
    events_path: &'a std::path::Path,
    project_hash: &'a str,
    project_dir: Option<&'a std::path::Path>,
}

/// The (session_id, BackfillInput) pairs for every session that touched
/// `task_id`. No watermark: finalize scopes to the task, not to "since the
/// last dream", so tasks can be finalized independently and repeatedly.
fn task_sessions(
    events_path: &std::path::Path,
    project_dir: &std::path::Path,
    task_id: &str,
) -> anyhow::Result<Vec<(String, tj_core::dream::backend::BackfillInput)>> {
    let session_paths = tj_core::session::discovery::list_sessions(project_dir)?;
    let scoped: Vec<tj_core::dream::scope::SessionFile> = session_paths
        .into_iter()
        .filter_map(|p| {
            let mtime = std::fs::metadata(&p).ok()?.modified().ok()?;
            Some(tj_core::dream::scope::SessionFile { path: p, mtime })
        })
        .collect();
    let in_scope = tj_core::dream::scope::in_scope(scoped, None, None);
    Ok(build_dream_inputs(events_path, &in_scope, Some(task_id))?.0)
}

/// Enrich a single task from every session that touched it. Unlike `dream`,
/// this is task-scoped and does NOT read or advance the project-global dream
/// watermark. `dedup_guard` inside `run_dream` keeps re-runs from duplicating
/// events. Returns the number of events appended.
fn enrich_task(
    conn: &rusqlite::Connection,
    events_path: &std::path::Path,
    project_hash: &str,
    project_dir: &std::path::Path,
    task_id: &str,
    llm: Box<dyn tj_core::llm::LlmBackend>,
) -> anyhow::Result<(usize, tj_core::llm::LlmUsage)> {
    let sessions = task_sessions(events_path, project_dir, task_id)?;
    if sessions.is_empty() {
        return Ok((0, tj_core::llm::LlmUsage::default()));
    }
    // Enrich is the slow part — one (or more, for big transcripts) `claude -p`
    // call per session. Announce it so a multi-minute run doesn't look hung;
    // `--quick` skips this entirely.
    eprintln!(
        "complete: enriching {} session(s) via {} — can take a few minutes (or use --quick to skip)…",
        sessions.len(),
        llm.name()
    );
    let run_id = ulid::Ulid::new().to_string();
    let dream_backend = tj_core::dream::llm_backend::LlmDreamBackend::new(llm);
    let opts = tj_core::dream::DreamOptions {
        project_hash: project_hash.to_string(),
        dry_run: false,
    };
    let report =
        tj_core::dream::run_dream(conn, events_path, &opts, &dream_backend, sessions, &run_id)?;
    Ok((report.events_backfilled, dream_backend.usage()))
}

/// Current title for a task ("" if somehow unset).
fn task_title(conn: &rusqlite::Connection, task_id: &str) -> anyhow::Result<String> {
    let mut stmt = conn.prepare("SELECT title FROM tasks WHERE task_id=?1")?;
    let mut rows = stmt.query(rusqlite::params![task_id])?;
    Ok(match rows.next()? {
        Some(r) => r.get::<_, String>(0)?,
        None => String::new(),
    })
}

/// A task's events as `[type] text` lines, oldest first, capped so the judge
/// prompt stays bounded on very long tasks.
fn task_event_lines(conn: &rusqlite::Connection, task_id: &str) -> anyhow::Result<Vec<String>> {
    const MAX_LINES: usize = 150;
    let mut stmt = conn.prepare(
        "SELECT ei.type, sf.text FROM events_index ei
         LEFT JOIN search_fts sf ON sf.event_id = ei.event_id
         WHERE ei.task_id=?1 ORDER BY ei.timestamp ASC",
    )?;
    let all: Vec<String> = stmt
        .query_map(rusqlite::params![task_id], |r| {
            let ty: String = r.get(0)?;
            let txt: Option<String> = r.get(1)?;
            let one = txt
                .unwrap_or_default()
                .replace('\n', " ")
                .chars()
                .take(200)
                .collect::<String>();
            Ok(format!("[{ty}] {one}"))
        })?
        .collect::<Result<_, _>>()?;
    let start = all.len().saturating_sub(MAX_LINES);
    Ok(all[start..].to_vec())
}

/// Finalize one task: enrich → judge → retitle-if-junk → close-if-done.
/// Writes Rename/Close events (which carry their metadata so a rebuild keeps
/// them) and refreshes the index. Reports what happened via `FinalizeOutcome`.
fn finalize_one_task(
    ctx: &ProjectCtx<'_>,
    task_id: &str,
    enrich: bool,
    dry_run: bool,
    backend: Option<&str>,
) -> anyhow::Result<FinalizeOutcome> {
    let mut out = FinalizeOutcome::default();
    let conn = ctx.conn;
    let events_path = ctx.events_path;
    let project_hash = ctx.project_hash;

    // 1. Enrich (only when asked, and not on a dry-run) — needs sessions and a
    // backend. Off by default because it is slow (one claude -p per session).
    if enrich && !dry_run {
        if let Some(dir) = ctx.project_dir {
            if let Some(llm) = tj_core::llm::backend_from_env(backend)? {
                let (n, enrich_usage) =
                    enrich_task(conn, events_path, project_hash, dir, task_id, llm)?;
                out.enriched = n;
                out.spent.add(enrich_usage);
                tj_core::db::ingest_new_events(conn, events_path, project_hash)?;
            }
        }
    }

    // 2. Gather the (now enriched) title + history.
    let title = task_title(conn, task_id)?;
    let lines = task_event_lines(conn, task_id)?;

    if dry_run {
        let sessions = match ctx.project_dir {
            Some(dir) => task_sessions(events_path, dir, task_id)?.len(),
            None => 0,
        };
        println!(
            "complete (dry-run) {task_id}: {} event(s), {sessions} session(s) to enrich, title={title:?}",
            lines.len()
        );
        return Ok(out);
    }

    // 3. Judge — essential, so a missing backend stops here.
    let Some(judge_backend) = tj_core::llm::backend_from_env(backend)? else {
        out.skipped_no_backend = true;
        return Ok(out);
    };
    let (j, judge_usage) = tj_core::finalize::judge(&title, &lines, judge_backend.as_ref())?;
    out.spent.add(judge_usage);
    out.done = j.done;
    out.reason = j.reason.clone();

    let mut writer = tj_core::storage::JsonlWriter::open(events_path)?;

    // 4. Retitle only when the model flagged the current title as junk.
    if j.should_apply_title(&title) {
        let mut ev = tj_core::event::Event::new(
            task_id,
            tj_core::event::EventType::Rename,
            tj_core::event::Author::Agent,
            tj_core::event::Source::Cli,
            j.title.clone(),
        );
        ev.meta = serde_json::json!({ "title": j.title, "was": title });
        writer.append(&ev)?;
        out.retitled = Some((title.clone(), j.title.clone()));
    }

    // 5. Close only when the events clearly show the task is done. The
    // outcome rides on the event meta so it survives a rebuild_state replay.
    if j.done {
        let reason = if j.reason.is_empty() {
            "(finalized)".to_string()
        } else {
            j.reason.clone()
        };
        let mut ev = tj_core::event::Event::new(
            task_id,
            tj_core::event::EventType::Close,
            tj_core::event::Author::Agent,
            tj_core::event::Source::Cli,
            reason,
        );
        ev.meta = serde_json::json!({
            "outcome": j.outcome,
            "outcome_tag": j.normalized_tag(),
            "reason": j.reason,
        });
        writer.append(&ev)?;
        out.closed = true;
    }

    writer.flush_durable()?;
    tj_core::db::ingest_new_events(conn, events_path, project_hash)?;

    // 6. Estimate the memory compression this finalize represents.
    out.saved = compute_savings(conn, events_path, ctx.project_dir, task_id);
    Ok(out)
}

/// A one-line nudge shown when a cost-reporting backend (claude -p) was used:
/// the same Haiku via a direct API skips Claude Code's harness overhead. Only
/// claude -p reports a non-zero `cost_usd`, so this fires for it alone.
fn backend_cost_tip(cost: Option<f64>) -> Option<String> {
    match cost {
        Some(c) if c > 0.0 => Some(
            "tip: that cost is claude -p's Claude Code overhead (notional under a \
subscription). For ~50× cheaper per task, use --backend anthropic (direct Haiku API, \
needs ANTHROPIC_API_KEY) — or --backend ollama for free, local."
                .to_string(),
        ),
        _ => None,
    }
}

/// Human-readable one-liner for a finalize result.
fn print_finalize_outcome(task_id: &str, out: &FinalizeOutcome) {
    if out.skipped_no_backend {
        println!(
            "complete {task_id}: no usable LLM backend. Default `claude-p` needs Claude Code on \
PATH; or pick one via --backend / TJ_BACKEND: anthropic, openai, ollama (free, local)."
        );
        return;
    }
    let mut parts = Vec::new();
    if out.enriched > 0 {
        parts.push(format!("{} event(s) backfilled", out.enriched));
    }
    if let Some((old, new)) = &out.retitled {
        parts.push(format!("retitled {old:?} → {new:?}"));
    }
    if out.closed {
        parts.push("closed".to_string());
    } else {
        let why = if out.reason.is_empty() {
            "not clearly done".to_string()
        } else {
            out.reason.clone()
        };
        parts.push(format!("left open ({why})"));
    }
    if parts.is_empty() {
        parts.push("no change".to_string());
    }
    println!(
        "complete {task_id}: {}{}",
        parts.join("; "),
        stats_suffix(&out.spent, &out.saved)
    );
}

/// The Claude Code session dir that `--enrich` reads. With `--enrich` and no
/// such dir, say why nothing gets enriched instead of staying silent.
fn complete_project_dir(
    cwd: &std::path::Path,
    enrich: bool,
) -> anyhow::Result<Option<std::path::PathBuf>> {
    let dir = tj_core::session::discovery::find_project_dir(cwd)?;
    if enrich && dir.is_none() {
        eprintln!(
            "complete: no Claude Code session directory for this project — --enrich reads \
Claude Code transcripts only (Codex sessions are not read yet)"
        );
    }

    Ok(dir)
}

/// `complete <id>` — finalize a single task.
fn run_complete_single(
    task_id: &str,
    dry_run: bool,
    enrich: bool,
    backend: Option<&str>,
) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    if events_path.exists() {
        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
    }
    if !tj_core::db::task_exists(&conn, task_id)? {
        anyhow::bail!("task not found: {task_id}");
    }
    let project_dir = complete_project_dir(&cwd, enrich)?;
    let ctx = ProjectCtx {
        conn: &conn,
        events_path: &events_path,
        project_hash: &project_hash,
        project_dir: project_dir.as_deref(),
    };
    let out = finalize_one_task(&ctx, task_id, enrich, dry_run, backend)?;
    print_finalize_outcome(task_id, &out);
    if let Some(tip) = backend_cost_tip(out.spent.cost_usd) {
        eprintln!("{tip}");
    }
    Ok(())
}

/// `complete` (no id) — finalize every open task, with a reviewable list the
/// user can prune before confirming. Refuses without a TTY unless `--yes`.
fn run_complete_batch(
    dry_run: bool,
    enrich: bool,
    yes: bool,
    backend: Option<&str>,
) -> anyhow::Result<()> {
    use std::io::IsTerminal;

    let cwd = std::env::current_dir()?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    let conn = tj_core::db::open(&state_path)?;
    if events_path.exists() {
        tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
    }

    let mut stmt = conn.prepare(
        "SELECT task_id, title FROM tasks WHERE status='open' ORDER BY last_event_at DESC",
    )?;
    let open: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    if open.is_empty() {
        println!("complete: no open tasks in this project.");
        return Ok(());
    }

    let project_dir = complete_project_dir(&cwd, enrich)?;

    // Show the numbered list with event/session counts so the user can judge
    // what to keep before anything is touched.
    println!("Open tasks ({}):", open.len());
    for (i, (id, title)) in open.iter().enumerate() {
        let events: i64 = conn.query_row(
            "SELECT COUNT(*) FROM events_index WHERE task_id=?1",
            rusqlite::params![id],
            |r| r.get(0),
        )?;
        let sessions = match project_dir.as_deref() {
            Some(dir) => task_sessions(&events_path, dir, id)?.len(),
            None => 0,
        };
        println!("  {}. {id}  [{events} ev, {sessions} sess]  {title}", i + 1);
    }

    let ctx = ProjectCtx {
        conn: &conn,
        events_path: &events_path,
        project_hash: &project_hash,
        project_dir: project_dir.as_deref(),
    };

    // Dry-run: report planned scope per task and stop — no prompts, no writes.
    if dry_run {
        println!();
        for (id, _) in &open {
            finalize_one_task(&ctx, id, enrich, true, backend)?;
        }
        return Ok(());
    }

    let interactive = std::io::stdin().is_terminal();
    if !interactive && !yes {
        anyhow::bail!(
            "batch complete needs an interactive terminal to confirm; pass --yes to run it non-interactively"
        );
    }

    // Let the user exclude tasks, then confirm.
    let mut excluded: std::collections::HashSet<usize> = std::collections::HashSet::new();
    if interactive && !yes {
        println!("\nNumbers to EXCLUDE (space/comma separated), or Enter to finalize all:");
        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf)?;
        for tok in buf.split(|c: char| c.is_whitespace() || c == ',') {
            if let Ok(n) = tok.trim().parse::<usize>() {
                if n >= 1 && n <= open.len() {
                    excluded.insert(n - 1);
                }
            }
        }
    }
    let targets: Vec<&(String, String)> = open
        .iter()
        .enumerate()
        .filter(|(i, _)| !excluded.contains(i))
        .map(|(_, r)| r)
        .collect();
    if targets.is_empty() {
        println!("complete: nothing selected.");
        return Ok(());
    }
    if interactive && !yes {
        println!(
            "\nWill finalize {} task(s){}. Proceed? [y/N]",
            targets.len(),
            if enrich {
                " (with --enrich: slow, reads sessions)"
            } else {
                ""
            }
        );
        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf)?;
        if !matches!(buf.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("aborted.");
            return Ok(());
        }
    }

    let mut left_open: Vec<(String, String)> = Vec::new();
    let mut total_spent = tj_core::llm::LlmUsage::default();
    let mut total_saved = Savings::default();
    let mut done_count = 0usize;
    for (id, _) in &targets {
        let out = finalize_one_task(&ctx, id, enrich, false, backend)?;
        print_finalize_outcome(id, &out);
        if out.skipped_no_backend {
            println!("complete: stopping batch — no LLM backend available.");
            return Ok(());
        }
        total_spent.add(out.spent);
        if let Some(s) = out.saved {
            total_saved.raw_tokens += s.raw_tokens;
            total_saved.pack_tokens += s.pack_tokens;
        }
        done_count += 1;
        if !out.closed {
            left_open.push((id.clone(), out.reason.clone()));
        }
    }

    let totals = stats_suffix(&total_spent, &Some(total_saved));
    if !totals.is_empty() {
        println!(
            "\nTotals across {done_count} task(s): {}",
            totals.trim_start_matches(" | ")
        );
    }
    if let Some(tip) = backend_cost_tip(total_spent.cost_usd) {
        eprintln!("{tip}");
    }

    if !left_open.is_empty() {
        println!("\nLeft open ({}):", left_open.len());
        for (id, reason) in &left_open {
            let why = if reason.is_empty() {
                "not clearly done"
            } else {
                reason
            };
            println!("  {id} — {why}");
        }
    }
    Ok(())
}

/// Manual consolidation: read this project's recurring decisions/constraints,
/// distil them into durable facts via one LLM call through the chosen backend,
/// and store the facts as events in a per-project conventions task. Skips
/// cleanly (no spend) when no backend is available.
fn run_consolidate(
    max_facts: usize,
    backend: Option<&str>,
    write_claude_md: bool,
) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    let project_hash = tj_core::project_hash::from_path(&cwd)?;
    let events_path = tj_core::paths::events_dir()?.join(format!("{project_hash}.jsonl"));
    let state_path = tj_core::paths::state_dir()?.join(format!("{project_hash}.sqlite"));
    if !events_path.exists() {
        anyhow::bail!("no events file at {events_path:?}");
    }
    let conn = tj_core::db::open(&state_path)?;
    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;

    let sources = tj_core::db::high_signal_events(&conn, 200)?;
    if sources.is_empty() {
        println!("nothing to consolidate — no decisions/constraints/rejections recorded yet");
        return Ok(());
    }
    let texts: Vec<String> = sources.iter().map(|(_, t)| t.clone()).collect();
    let source_ids: Vec<String> = sources.iter().map(|(id, _)| id.clone()).collect();

    let (backend_used, facts) = match tj_core::consolidate::summarize(&texts, max_facts, backend)? {
        Some(x) => x,
        None => {
            println!(
                "skipped: no usable LLM backend. Default is `claude-p` (install Claude \
Code so `claude` is on PATH — uses your subscription, no API key). Or pick \
another via --backend / TJ_BACKEND: anthropic (ANTHROPIC_API_KEY), openai \
(OPENAI_API_KEY), ollama (free, local)."
            );
            return Ok(());
        }
    };
    eprintln!(
        "consolidating {} high-signal event(s) via {backend_used} …",
        texts.len()
    );
    if facts.is_empty() {
        println!("no durable facts found");
        return Ok(());
    }

    // Reuse the per-project conventions task, or create it.
    let task_id = match tj_core::db::find_task_by_title(&conn, CONSOLIDATE_TASK_TITLE)? {
        Some(id) => id,
        None => {
            let id = tj_core::new_task_id();
            let mut ev = tj_core::event::Event::new(
                id.clone(),
                tj_core::event::EventType::Open,
                tj_core::event::Author::User,
                tj_core::event::Source::Cli,
                CONSOLIDATE_TASK_TITLE.to_string(),
            );
            ev.meta = serde_json::json!({ "title": CONSOLIDATE_TASK_TITLE });
            let mut w = tj_core::storage::JsonlWriter::open(&events_path)?;
            w.append(&ev)?;
            w.flush_durable()?;
            tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
            id
        }
    };

    // De-dup against facts already stored in the conventions task.
    let existing: std::collections::HashSet<String> =
        tj_core::db::task_event_texts(&conn, &task_id)?
            .into_iter()
            .collect();

    let mut writer = tj_core::storage::JsonlWriter::open(&events_path)?;
    let mut written = 0usize;
    for f in &facts {
        if existing.contains(&f.text) {
            continue;
        }
        let mut ev = tj_core::event::Event::new(
            task_id.clone(),
            tj_core::event::EventType::Finding,
            tj_core::event::Author::Agent,
            tj_core::event::Source::Cli,
            f.text.clone(),
        );
        ev.meta = serde_json::json!({
            "memory_tier": f.tier,
            "consolidated": true,
            "derived_from": source_ids,
        });
        writer.append(&ev)?;
        written += 1;
    }
    writer.flush_durable()?;

    // Index the new facts and push them to the global recall index.
    tj_core::db::ingest_new_events(&conn, &events_path, &project_hash)?;
    let embedder = tj_core::embed::default_embedder();
    let now = chrono::Utc::now().to_rfc3339();
    tj_core::db::embed_pending(&conn, &project_hash, embedder.as_ref(), &now, 512)?;
    sync_global_memory(&conn, &project_hash);

    println!(
        "consolidated {written} new fact(s) into task {task_id} (\"{CONSOLIDATE_TASK_TITLE}\")"
    );

    // Promote to always-on: regenerate the managed conventions block in
    // ./CLAUDE.md from this run's full set of facts.
    if write_claude_md {
        let path = cwd.join("CLAUDE.md");
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        let updated = tj_core::consolidate::upsert_conventions_block(&existing, &facts);
        std::fs::write(&path, updated)?;
        println!(
            "wrote {} convention(s) into the managed block in {}",
            facts.len(),
            path.display()
        );
    }
    Ok(())
}

fn parse_event_type(s: &str) -> anyhow::Result<tj_core::event::EventType> {
    use tj_core::event::EventType::*;
    Ok(match s {
        "open" => Open,
        "hypothesis" => Hypothesis,
        "finding" => Finding,
        "evidence" => Evidence,
        "decision" => Decision,
        "rejection" => Rejection,
        "constraint" => Constraint,
        "correction" => Correction,
        "reopen" => Reopen,
        "supersede" => Supersede,
        "close" => Close,
        "redirect" => Redirect,
        other => anyhow::bail!("unknown event type: {other}"),
    })
}

/// Flatten a parsed session transcript into role-tagged turns, in order.
fn flatten_transcript(parsed: &tj_core::session::parser::ParsedSession) -> String {
    use tj_core::session::parser::{extract_assistant_texts, extract_user_text, SessionEntry};
    let mut s = String::new();
    for entry in &parsed.entries {
        match entry {
            SessionEntry::User(u) => {
                if let Some(text) = extract_user_text(u) {
                    s.push_str("user: ");
                    s.push_str(&text);
                    s.push('\n');
                }
            }
            SessionEntry::Assistant(a) => {
                for text in extract_assistant_texts(a) {
                    s.push_str("assistant: ");
                    s.push_str(&text);
                    s.push('\n');
                }
            }
            _ => {}
        }
    }
    s
}

/// True when any of `events` ties this task to the session: precise match
/// on `meta.session_id`, or (for legacy events with no session_id) a
/// timestamp falling inside the session's `[first_ts, last_ts]` window.
fn task_matches_session(
    events: &[tj_core::event::Event],
    session_id: &str,
    first_ts: Option<&str>,
    last_ts: Option<&str>,
) -> bool {
    events.iter().any(|e| {
        // Precise: event tagged with this session.
        if e.meta.get("session_id").and_then(|v| v.as_str()) == Some(session_id) {
            return true;
        }
        // Legacy fallback: timestamp inside the session window.
        if e.meta.get("session_id").is_none() {
            if let (Some(f), Some(l)) = (first_ts, last_ts) {
                return e.timestamp.as_str() >= f && e.timestamp.as_str() <= l;
            }
        }
        false
    })
}

/// Read the project's events from `events_path`, grouped by `task_id`.
/// Read once per run and shared by every session's candidate lookup.
fn events_by_task(
    events_path: &std::path::Path,
) -> anyhow::Result<std::collections::BTreeMap<String, Vec<tj_core::event::Event>>> {
    use tj_core::event::Event;

    let mut by_task = std::collections::BTreeMap::new();
    if !events_path.exists() {
        return Ok(by_task);
    }
    let body = std::fs::read_to_string(events_path)?;
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(e) = serde_json::from_str::<Event>(line) {
            if e.is_module() {
                continue;
            }
            by_task.entry(e.task_id.clone()).or_default().push(e);
        }
    }
    Ok(by_task)
}

/// Candidate task contexts for the tasks whose events match this session
/// (precise session_id, or legacy time-window). Each context carries the
/// task title and up to the last ~20 event texts (dedup context for the
/// backend).
fn candidate_tasks_for_session(
    by_task: &std::collections::BTreeMap<String, Vec<tj_core::event::Event>>,
    session_id: &str,
    first_ts: Option<&str>,
    last_ts: Option<&str>,
) -> Vec<tj_core::dream::backend::BackfillTaskContext> {
    use tj_core::dream::backend::BackfillTaskContext;
    use tj_core::event::EventType;

    let mut out = Vec::new();
    for (task_id, events) in by_task {
        if !task_matches_session(events, session_id, first_ts, last_ts) {
            continue;
        }
        // Title from the Open event when present, else the first event's text.
        let title = events
            .iter()
            .find(|e| e.event_type == EventType::Open)
            .or_else(|| events.first())
            .map(|e| e.text.clone())
            .unwrap_or_default();
        let existing_events: Vec<String> = events
            .iter()
            .rev()
            .take(20)
            .rev()
            .map(|e| e.text.clone())
            .collect();
        out.push(BackfillTaskContext {
            task_id: task_id.clone(),
            title,
            existing_events,
        });
    }
    out
}

/// Per-session `(session_id, BackfillInput)` pairs fed to `run_dream`.
type DreamInputs = Vec<(String, tj_core::dream::backend::BackfillInput)>;

/// Assemble per-session `(session_id, BackfillInput)` from the in-scope
/// session transcripts and the project's existing events. Also returns the
/// ids of sessions skipped as unreadable.
fn build_dream_inputs(
    events_path: &std::path::Path,
    sessions: &[std::path::PathBuf],
    task_filter: Option<&str>,
) -> anyhow::Result<(DreamInputs, Vec<String>)> {
    use tj_core::dream::backend::BackfillInput;
    use tj_core::session::parser::parse_session;

    let by_task = events_by_task(events_path)?;
    let mut out = Vec::new();
    let mut unreadable = Vec::new();
    for path in sessions {
        let session_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        // One unreadable transcript must not abort mining the rest.
        let parsed = match parse_session(path) {
            Ok(p) => p,
            Err(e) => {
                eprintln!(
                    "dream: skipping unreadable session {}: {e:#}",
                    path.display()
                );
                unreadable.push(session_id);
                continue;
            }
        };

        let candidates = candidate_tasks_for_session(
            &by_task,
            &session_id,
            parsed.first_timestamp.as_deref(),
            parsed.last_timestamp.as_deref(),
        );
        let tasks: Vec<_> = candidates
            .into_iter()
            .filter(|t| task_filter.is_none_or(|f| f == t.task_id))
            .collect();
        if tasks.is_empty() {
            continue;
        }

        let transcript = flatten_transcript(&parsed);
        out.push((session_id, BackfillInput { tasks, transcript }));
    }
    Ok((out, unreadable))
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

    #[test]
    fn fmt_tokens_scales_units() {
        assert_eq!(fmt_tokens(980), "980");
        assert_eq!(fmt_tokens(1_500), "1.5k");
        assert_eq!(fmt_tokens(88_000), "88.0k");
        assert_eq!(fmt_tokens(204_000), "204k");
    }

    #[test]
    fn stats_suffix_shows_spent_and_saved() {
        let spent = tj_core::llm::LlmUsage {
            input_tokens: 1200,
            output_tokens: 300,
            cost_usd: Some(0.0012),
        };
        let saved = Some(Savings {
            raw_tokens: 90_000,
            pack_tokens: 1_500,
        });
        let s = stats_suffix(&spent, &saved);
        // Cost-reporting backend (claude -p) → lead with cost, not muddy tokens.
        assert!(s.contains("cost $0.0012"), "{s}");
        assert!(s.contains("saved ~90.0k→1.5k tok (60×)"), "{s}");
    }

    #[test]
    fn stats_suffix_shows_tokens_for_costless_backend() {
        // API backend reports clean tokens, no cost → show the token count.
        let spent = tj_core::llm::LlmUsage {
            input_tokens: 1800,
            output_tokens: 200,
            cost_usd: None,
        };
        assert_eq!(
            stats_suffix(&spent, &None),
            " | spent 2.0k tok",
            "API backend should show tokens"
        );
    }

    #[test]
    fn stats_suffix_empty_when_nothing_to_report() {
        let spent = tj_core::llm::LlmUsage::default();
        assert_eq!(stats_suffix(&spent, &None), "");
        // Cost omitted when zero/None; tokens still shown.
        let spent = tj_core::llm::LlmUsage {
            input_tokens: 500,
            output_tokens: 0,
            cost_usd: None,
        };
        assert_eq!(stats_suffix(&spent, &None), " | spent 500 tok");
    }

    #[test]
    fn flatten_transcript_tags_roles_in_order() {
        use tj_core::session::parser::parse_session;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sess-1.jsonl");
        std::fs::write(&p,
            "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"content\":\"why?\"}}\n\
             {\"type\":\"assistant\",\"uuid\":\"a1\",\"timestamp\":\"2026-01-01T00:00:01Z\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"because X\"}]}}\n").unwrap();
        let parsed = parse_session(&p).unwrap();
        let t = flatten_transcript(&parsed);
        let u = t.find("why?").unwrap();
        let a = t.find("because X").unwrap();
        assert!(u < a, "user turn should precede assistant turn");
    }

    #[test]
    fn task_matches_by_session_id_or_time_window() {
        use tj_core::event::{Author, Event, EventType, Source};
        let mut tagged = Event::new(
            "tj-1",
            EventType::Finding,
            Author::Agent,
            Source::Hook,
            "x".into(),
        );
        tagged.meta = serde_json::json!({"session_id": "sess-1"});
        assert!(task_matches_session(&[tagged], "sess-1", None, None));

        let mut legacy = Event::new(
            "tj-2",
            EventType::Finding,
            Author::Agent,
            Source::Hook,
            "y".into(),
        );
        legacy.timestamp = "2026-01-01T00:00:30Z".into();
        legacy.meta = serde_json::json!({}); // no session_id
        assert!(task_matches_session(
            &[legacy.clone()],
            "sess-1",
            Some("2026-01-01T00:00:00Z"),
            Some("2026-01-01T00:01:00Z"),
        ));
        // Outside the window and no session id → no match.
        assert!(!task_matches_session(
            &[legacy],
            "sess-1",
            Some("2026-02-01T00:00:00Z"),
            Some("2026-02-01T00:01:00Z"),
        ));
    }

    #[test]
    fn candidate_tasks_come_from_events_loaded_once() {
        // The events log is grouped once per run and reused for every
        // session, so candidate lookup takes the grouped map, not a path.
        use tj_core::event::{Author, Event, EventType, Source};
        let mut tagged = Event::new(
            "tj-1",
            EventType::Open,
            Author::User,
            Source::Cli,
            "Task one".into(),
        );
        tagged.meta = serde_json::json!({"session_id": "sess-1"});
        let by_task = std::collections::BTreeMap::from([("tj-1".to_string(), vec![tagged])]);

        let hit = candidate_tasks_for_session(&by_task, "sess-1", None, None);
        let miss = candidate_tasks_for_session(&by_task, "sess-2", None, None);

        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].task_id, "tj-1");
        assert_eq!(hit[0].title, "Task one");
        assert!(miss.is_empty());
    }

    #[test]
    fn events_by_task_skips_module_lines() {
        // A module line has no session id: by the legacy time window it would
        // pass for a task of every session it falls into.
        use tj_core::event::{Author, Event, EventType, Source};
        let dir = tempfile::TempDir::new().unwrap();
        let log = dir.path().join("e.jsonl");
        let mut writer = tj_core::storage::JsonlWriter::open(&log).unwrap();
        for e in [
            Event::new(
                "tj-1",
                EventType::Open,
                Author::User,
                Source::Cli,
                "T".into(),
            ),
            Event::new(
                "mod:stars",
                EventType::Module,
                Author::Agent,
                Source::Chat,
                "Stars".into(),
            ),
        ] {
            writer.append(&e).unwrap();
        }

        let by_task = events_by_task(&log).unwrap();

        assert_eq!(by_task.keys().collect::<Vec<_>>(), vec!["tj-1"]);
    }

    #[test]
    fn build_dream_inputs_skips_an_unreadable_session() {
        use tj_core::event::{Author, Event, EventType, Source};
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("h.jsonl");
        let mut ev = Event::new(
            "tj-1",
            EventType::Open,
            Author::User,
            Source::Cli,
            "task".into(),
        );
        ev.meta = serde_json::json!({"session_id": "good"});
        let mut writer = tj_core::storage::JsonlWriter::open(&events_path).unwrap();
        writer.append(&ev).unwrap();
        writer.flush_durable().unwrap();

        // Invalid UTF-8 makes parse_session fail for this one file.
        let bad = dir.path().join("bad.jsonl");
        std::fs::write(&bad, [0xff, 0xfe, b'\n']).unwrap();
        let good = dir.path().join("good.jsonl");
        std::fs::write(&good,
            "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"content\":\"hi\"}}\n").unwrap();

        let (inputs, unreadable) = build_dream_inputs(&events_path, &[bad, good], None).unwrap();

        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].0, "good");
        assert_eq!(unreadable, vec!["bad".to_string()]);
    }

    #[test]
    fn topic_is_fts_safe_basic() {
        assert!(topic_is_fts_safe("oauth"));
        assert!(topic_is_fts_safe("foo bar"));
        assert!(!topic_is_fts_safe("foo-bar"));
        assert!(!topic_is_fts_safe("\"quote\""));
        assert!(!topic_is_fts_safe("col:name"));
    }
}
