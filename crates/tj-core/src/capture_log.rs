//! The record of capture runs. `task-journal capture` notes every run, one
//! that wrote and one that failed, as one JSON line in
//! `<store>/captures/<project_hash>.jsonl`; `task-journal captures` reads it
//! back, so a person can see when the journal was last written, what went in,
//! and what was dropped or lost.

use crate::capture::Dropped;
use anyhow::Context;
use fd_lock::RwLock as FdLock;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

/// One run of `task-journal capture`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRun {
    /// When the run ended, RFC 3339 in UTC.
    pub at: String,
    /// The project folder the run was for.
    pub project: String,
    pub session: String,
    /// The analysed segment of the session.
    pub from: String,
    pub to: String,
    /// Events written to the journal.
    pub written: usize,
    /// The tasks and lines the events went to, in the order first written.
    #[serde(default)]
    pub tasks: Vec<String>,
    /// Entries not written, each with its reason.
    #[serde(default)]
    pub dropped: Vec<Dropped>,
    /// Line rules written with neither files nor a topic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmarked: Vec<String>,
    /// Why the run wrote nothing: the mod got no capture, or the CLI refused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

/// The time to stamp a run with now.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Appends `run` as one line to the log at `path`, under an exclusive lock:
/// `O_APPEND` alone is not atomic on Windows.
pub fn append(path: &Path, run: &CaptureRun) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create dir {parent:?}"))?;
    }
    let mut line = serde_json::to_string(run).context("serialize capture run")?;
    line.push('\n');

    // `read(true)`: `fd_lock` needs read access to lock a handle on Windows.
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open {path:?} for append"))?;
    let mut lock = FdLock::new(file);
    let mut guard = lock.write().context("acquire exclusive file lock")?;
    guard
        .write_all(line.as_bytes())
        .context("write capture run")?;

    Ok(())
}

/// The newest `limit` runs in the logs of `dir`, newest first: of the project
/// `project_hash` when given, else of every project. A missing log is no runs;
/// a line that does not parse (torn by a crash) is skipped.
pub fn recent(
    dir: &Path,
    project_hash: Option<&str>,
    limit: usize,
) -> anyhow::Result<Vec<CaptureRun>> {
    let paths: Vec<_> = match project_hash {
        Some(hash) => vec![dir.join(format!("{hash}.jsonl"))],
        None => match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("jsonl"))
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("read dir {dir:?}")),
        },
    };

    let mut runs = Vec::new();
    for path in paths {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("read {path:?}")),
        };
        runs.extend(
            text.lines()
                .filter_map(|l| serde_json::from_str::<CaptureRun>(l).ok()),
        );
    }

    // Later lines first, then a stable sort by time: runs stamped in the same
    // millisecond keep the order they were written in, newest first.
    runs.reverse();
    runs.sort_by(|a, b| b.at.cmp(&a.at));
    runs.truncate(limit);

    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(at: &str, project: &str, failed: Option<&str>) -> CaptureRun {
        CaptureRun {
            at: at.into(),
            project: project.into(),
            session: "s1".into(),
            from: "f".into(),
            to: "t".into(),
            written: 0,
            tasks: vec![],
            dropped: vec![],
            unmarked: vec![],
            failed: failed.map(Into::into),
        }
    }

    #[test]
    fn runs_come_back_newest_first_and_a_torn_line_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("p1.jsonl");
        append(&log, &run("2026-12-13T10:00:00.000Z", "/a", None)).unwrap();
        append(
            &log,
            &run("2026-12-13T11:00:00.000Z", "/a", Some("no reply")),
        )
        .unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&log)
            .unwrap()
            .write_all(b"{\"at\":\"2026-12-13T12")
            .unwrap();

        let runs = recent(dir.path(), Some("p1"), 10).unwrap();

        let at: Vec<&str> = runs.iter().map(|r| r.at.as_str()).collect();
        assert_eq!(at, ["2026-12-13T11:00:00.000Z", "2026-12-13T10:00:00.000Z"]);
        assert_eq!(runs[0].failed.as_deref(), Some("no reply"));
    }

    #[test]
    fn runs_of_every_project_are_merged_by_time_and_cut_to_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        append(
            &dir.path().join("p1.jsonl"),
            &run("2026-12-13T10:00:00.000Z", "/a", None),
        )
        .unwrap();
        append(
            &dir.path().join("p2.jsonl"),
            &run("2026-12-13T11:00:00.000Z", "/b", None),
        )
        .unwrap();
        append(
            &dir.path().join("p1.jsonl"),
            &run("2026-12-13T12:00:00.000Z", "/a", None),
        )
        .unwrap();

        let runs = recent(dir.path(), None, 2).unwrap();

        let projects: Vec<&str> = runs.iter().map(|r| r.project.as_str()).collect();
        assert_eq!(projects, ["/a", "/b"]);
    }

    #[test]
    fn runs_of_the_same_millisecond_keep_the_order_they_were_written() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("p1.jsonl");
        append(&log, &run("2026-12-13T10:00:00.000Z", "/first", None)).unwrap();
        append(&log, &run("2026-12-13T10:00:00.000Z", "/second", None)).unwrap();

        let runs = recent(dir.path(), Some("p1"), 10).unwrap();

        assert_eq!(runs[0].project, "/second");
    }

    #[test]
    fn no_log_is_no_runs() {
        let dir = tempfile::tempdir().unwrap();

        assert!(recent(dir.path(), Some("p1"), 10).unwrap().is_empty());
        assert!(recent(&dir.path().join("missing"), None, 10)
            .unwrap()
            .is_empty());
    }
}
