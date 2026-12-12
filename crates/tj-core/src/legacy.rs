//! The journal of versions before 0.33: read-only history, and the archive
//! that replaces it on disk.
//!
//! Old versions kept their journal directly in the data dir (`events/`,
//! `state/`, `memory.sqlite`, …). The current version writes only under
//! `v2/`. This module reads the old JSONL without parsing its old schema
//! (every line is a `serde_json::Value`: `task_id`, `timestamp`, `type`,
//! `text`), and packs the old data into a verified `tar.gz` that may then
//! replace it.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;

/// The directory the current version writes; never part of the old data.
const V2_DIR: &str = "v2";
const ARCHIVE_PREFIX: &str = "archive-";
const ARCHIVE_SUFFIX: &str = ".tar.gz";
/// An archive is written under this name and renamed once complete.
const TEMP_PREFIX: &str = ".archive-";
const TEMP_SUFFIX: &str = ".tmp";
const TRUNC_MARKER: &str = "\n_(truncated)_\n";

/// One line of an old `events/<hash>.jsonl`, reduced to what is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyHit {
    pub task_id: String,
    pub timestamp: String,
    /// The old line's `type` (`decision`, `hypothesis`, `module`, …).
    pub kind: String,
    pub text: String,
}

/// What an archive holds: every regular file, as a path relative to the
/// legacy root plus its size in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveReport {
    pub files: Vec<(PathBuf, u64)>,
}

impl ArchiveReport {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|(_, size)| size).sum()
    }
}

/// What [`archive`] did.
#[derive(Debug)]
pub struct ArchiveOutcome {
    pub path: PathBuf,
    pub report: ArchiveReport,
    pub deleted: bool,
}

// ---------------------------------------------------------------- reading

/// Case-insensitive substring search over the `text` of this project's old
/// `events/<hash>.jsonl`, newest first, at most `limit` hits. When the file is
/// gone it reads the same file from inside the newest archive. No file and no
/// archive is an empty result; an empty query is an error.
pub fn search(project_hash: &str, query: &str, limit: usize) -> anyhow::Result<Vec<LegacyHit>> {
    search_in(&crate::paths::legacy_dir()?, project_hash, query, limit)
}

fn search_in(
    root: &Path,
    project_hash: &str,
    query: &str,
    limit: usize,
) -> anyhow::Result<Vec<LegacyHit>> {
    if query.trim().is_empty() {
        bail!("empty query: the archive search needs a word to look for");
    }
    let needle = query.to_lowercase();

    let found = with_events(root, project_hash, |reader| {
        let mut hits = Vec::new();
        for_each_hit(reader, |hit| {
            if hit.text.to_lowercase().contains(&needle) {
                hits.push(hit);
            }
        })?;

        Ok(hits)
    })?;

    // The log is chronological, so reversing first keeps the order of lines
    // that share a timestamp newest first through the stable sort.
    let mut hits = found.unwrap_or_default();
    hits.reverse();
    hits.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    hits.truncate(limit);

    Ok(hits)
}

/// Every old line of one task, oldest first. `None` when no line of it is
/// found in the old log (or in the newest archive).
pub fn task_history(project_hash: &str, task_id: &str) -> anyhow::Result<Option<Vec<LegacyHit>>> {
    task_history_in(&crate::paths::legacy_dir()?, project_hash, task_id)
}

fn task_history_in(
    root: &Path,
    project_hash: &str,
    task_id: &str,
) -> anyhow::Result<Option<Vec<LegacyHit>>> {
    let found = with_events(root, project_hash, |reader| {
        let mut hits = Vec::new();
        for_each_hit(reader, |hit| {
            if hit.task_id == task_id {
                hits.push(hit);
            }
        })?;

        Ok(hits)
    })?;

    let mut hits = found.unwrap_or_default();
    if hits.is_empty() {
        return Ok(None);
    }
    hits.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));

    Ok(Some(hits))
}

/// The history as a brief: a header, then one line per entry, never longer
/// than [`crate::pack::BRIEF_BUDGET`] characters. A cut ends with
/// `_(truncated)_` on its own line.
pub fn render_history(task_id: &str, hits: &[LegacyHit]) -> String {
    let header = format!("# {task_id} (archive, read-only)\n\n");
    let mut text = header.clone();
    for hit in hits {
        let one_line = hit.text.split_whitespace().collect::<Vec<_>>().join(" ");
        text.push_str(&format!("- {} {}: {one_line}\n", hit.timestamp, hit.kind));
    }

    let budget = crate::pack::BRIEF_BUDGET;
    if text.chars().count() <= budget {
        return text;
    }

    // Cut at the last whole line that leaves room for the marker; a single
    // oversized line is cut mid-line rather than dropped.
    let keep = budget - TRUNC_MARKER.chars().count();
    let cut: String = text.chars().take(keep).collect();
    let whole = match cut.rfind('\n') {
        Some(i) if i + 1 > header.len() => &cut[..i],
        _ => cut.as_str(),
    };

    format!("{}{TRUNC_MARKER}", whole.trim_end_matches('\n'))
}

/// [`render_history`] in the envelope a pack has, for callers that return
/// the history where they would return a brief.
pub fn history_pack(task_id: &str, hits: &[LegacyHit]) -> crate::pack::TaskPack {
    let text = render_history(task_id, hits);
    let truncated = text.ends_with(TRUNC_MARKER);

    crate::pack::TaskPack {
        task_id: task_id.to_string(),
        mode: crate::pack::PackMode::Brief,
        schema_version: crate::SCHEMA_VERSION.to_string(),
        metadata: crate::pack::PackMetadata {
            generated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            source_event_count: hits.len(),
            cache_hit: false,
            truncated,
        },
        text,
    }
}

/// Parse one old line; anything that is not JSON, or lacks one of the four
/// fields as a string, is skipped.
fn parse_hit(line: &[u8]) -> Option<LegacyHit> {
    let value: serde_json::Value = serde_json::from_slice(line).ok()?;
    let field = |name: &str| value.get(name)?.as_str().map(str::to_string);

    Some(LegacyHit {
        task_id: field("task_id")?,
        timestamp: field("timestamp")?,
        kind: field("type")?,
        text: field("text")?,
    })
}

fn for_each_hit(reader: &mut dyn BufRead, mut f: impl FnMut(LegacyHit)) -> anyhow::Result<()> {
    for line in reader.split(b'\n') {
        if let Some(hit) = parse_hit(&line?) {
            f(hit);
        }
    }

    Ok(())
}

/// Run `f` over the old `events/<hash>.jsonl`: the live file when it exists,
/// else the same file streamed out of the newest archive without extracting
/// it. `None` when neither is there.
fn with_events<T>(
    root: &Path,
    project_hash: &str,
    f: impl FnOnce(&mut dyn BufRead) -> anyhow::Result<T>,
) -> anyhow::Result<Option<T>> {
    let rel = Path::new("events").join(format!("{project_hash}.jsonl"));

    match File::open(root.join(&rel)) {
        Ok(file) => return f(&mut BufReader::new(file)).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("open {rel:?}")),
    }

    let Some(archive) = newest_archive(root)? else {
        return Ok(None);
    };
    let file = File::open(&archive).with_context(|| format!("open {archive:?}"))?;
    let mut decoder = GzDecoder::new(BufReader::new(file));
    let mut tar = tar::Archive::new(&mut decoder);
    for entry in tar.entries().with_context(|| format!("read {archive:?}"))? {
        let entry = entry.with_context(|| format!("read {archive:?}"))?;
        let is_it = entry.path()?.as_ref() == rel.as_path();
        if is_it {
            return f(&mut BufReader::new(entry)).map(Some);
        }
    }

    Ok(None)
}

fn is_archive_name(name: &str) -> bool {
    name.starts_with(ARCHIVE_PREFIX) && name.ends_with(ARCHIVE_SUFFIX)
}

/// The newest `archive-*.tar.gz` directly in the root, by file name. The
/// suffix is left out of the comparison so `archive-2026-12-12-101500` (a
/// second archive of that day) sorts after `archive-2026-12-12`.
fn newest_archive(root: &Path) -> anyhow::Result<Option<PathBuf>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {root:?}")),
    };

    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_archive_name(&name) && entry.file_type()?.is_file() {
            names.push(name);
        }
    }
    names.sort_by(|a, b| {
        a.trim_end_matches(ARCHIVE_SUFFIX)
            .cmp(b.trim_end_matches(ARCHIVE_SUFFIX))
    });

    Ok(names.pop().map(|name| root.join(name)))
}

// ---------------------------------------------------------------- archive

/// What sits directly in the root and is not old data: the current version's
/// `v2/`, earlier archives, and an archive being written.
fn is_not_old_data(name: &OsStr) -> bool {
    let name = name.to_string_lossy();

    name == V2_DIR
        || is_archive_name(&name)
        || (name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX))
}

enum Kind {
    Dir,
    File(u64),
    Link,
}

/// Everything old in the root, parents before children, in name order.
/// Links are listed, never followed.
fn collect(root: &Path) -> anyhow::Result<Vec<(PathBuf, Kind)>> {
    fn walk(root: &Path, rel: &Path, out: &mut Vec<(PathBuf, Kind)>) -> anyhow::Result<()> {
        let mut names = Vec::new();
        for entry in fs::read_dir(root.join(rel)).with_context(|| format!("read {rel:?}"))? {
            names.push(entry?.file_name());
        }
        names.sort();

        for name in names {
            if rel.as_os_str().is_empty() && is_not_old_data(&name) {
                continue;
            }
            let child = rel.join(&name);
            let meta = fs::symlink_metadata(root.join(&child))
                .with_context(|| format!("stat {child:?}"))?;
            if meta.is_dir() {
                out.push((child.clone(), Kind::Dir));
                walk(root, &child, out)?;
            } else if meta.is_file() {
                out.push((child, Kind::File(meta.len())));
            } else if meta.file_type().is_symlink() {
                out.push((child, Kind::Link));
            }
        }

        Ok(())
    }

    let mut out = Vec::new();
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() => walk(root, Path::new(""), &mut out)?,
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("stat {root:?}")),
    }

    Ok(out)
}

/// `archive-<YYYY-MM-DD>.tar.gz` in the root; when it exists, with the time
/// (`archive-<YYYY-MM-DD>-<HHMMSS>.tar.gz`); when that exists too, an error.
pub fn archive_path(root: &Path, now: chrono::NaiveDateTime) -> anyhow::Result<PathBuf> {
    let by_day = root.join(format!("archive-{}.tar.gz", now.format("%Y-%m-%d")));
    if !by_day.exists() {
        return Ok(by_day);
    }

    let by_time = root.join(format!("archive-{}.tar.gz", now.format("%Y-%m-%d-%H%M%S")));
    if !by_time.exists() {
        return Ok(by_time);
    }

    bail!("{by_time:?} already exists: refusing to overwrite an archive")
}

/// Pack everything old in `legacy_root` into the gzipped tar `out`, and say
/// what went in. The archive is written under a temporary name and renamed
/// to `out` once it is complete and synced; an existing `out` is an error.
pub fn create_archive(legacy_root: &Path, out: &Path) -> anyhow::Result<ArchiveReport> {
    if out.exists() {
        bail!("{out:?} already exists: refusing to overwrite an archive");
    }
    let entries = collect(legacy_root)?;

    let file_name = out
        .file_name()
        .and_then(OsStr::to_str)
        .with_context(|| format!("bad archive path {out:?}"))?;
    let temp = out.with_file_name(format!("{TEMP_PREFIX}{file_name}{TEMP_SUFFIX}"));

    if let Err(e) = write_tar(legacy_root, &entries, &temp) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&temp, out) {
        let _ = fs::remove_file(&temp);
        return Err(e).with_context(|| format!("move the finished archive to {out:?}"));
    }

    let files = entries
        .into_iter()
        .filter_map(|(rel, kind)| match kind {
            Kind::File(size) => Some((rel, size)),
            Kind::Dir | Kind::Link => None,
        })
        .collect();

    Ok(ArchiveReport { files })
}

fn write_tar(root: &Path, entries: &[(PathBuf, Kind)], temp: &Path) -> anyhow::Result<()> {
    let file = File::create(temp).with_context(|| format!("create {temp:?}"))?;
    let mut builder = tar::Builder::new(GzEncoder::new(file, Compression::default()));
    builder.follow_symlinks(false);

    for (rel, kind) in entries {
        let src = root.join(rel);
        match kind {
            Kind::Dir => builder.append_dir(rel, &src),
            Kind::File(_) | Kind::Link => builder.append_path_with_name(&src, rel),
        }
        .with_context(|| format!("add {rel:?} to the archive"))?;
    }

    let file = builder.into_inner()?.finish()?;
    file.sync_all().context("sync the archive to disk")?;

    Ok(())
}

/// Reopen the archive from disk and check it against the report: every
/// listed file is there with the listed size, no other regular file is, and
/// the whole gzip stream reads cleanly to its checksum.
pub fn verify_archive(out: &Path, report: &ArchiveReport) -> anyhow::Result<()> {
    let mut expected: HashMap<&Path, u64> = HashMap::new();
    for (path, size) in &report.files {
        if expected.insert(path.as_path(), *size).is_some() {
            bail!("{path:?} is listed twice in the report");
        }
    }

    let file = File::open(out).with_context(|| format!("open {out:?}"))?;
    let mut decoder = GzDecoder::new(BufReader::new(file));
    {
        let mut tar = tar::Archive::new(&mut decoder);
        for entry in tar.entries().context("read the archive")? {
            let mut entry = entry.context("read an archive entry (corrupt or truncated?)")?;
            if !entry.header().entry_type().is_file() {
                continue;
            }

            let path = entry.path()?.into_owned();
            let declared = entry.header().size()?;
            let read = io::copy(&mut entry, &mut io::sink())
                .with_context(|| format!("read {path:?} from the archive"))?;
            match expected.remove(path.as_path()) {
                None => bail!("{path:?} is in the archive but not in the report"),
                Some(size) if size != read || size != declared => {
                    bail!("{path:?} is {read} bytes in the archive, {size} in the report")
                }
                Some(_) => {}
            }
        }
    }
    // The tar stream ends before the gzip trailer; read on so its checksum
    // is checked too.
    io::copy(&mut decoder, &mut io::sink()).context("the archive does not end cleanly")?;

    if let Some(missing) = expected.keys().min() {
        bail!(
            "{} listed file(s) are not in the archive, e.g. {missing:?}",
            expected.len()
        );
    }

    Ok(())
}

/// Remove the archived sources: exactly the files in the report, then the
/// directories they sat in once those are empty. Call it only after
/// [`verify_archive`] passed.
///
/// Nothing is removed unless every file is still as archived: a file whose
/// size changed, or one that is no longer a regular file, refuses the whole
/// delete and is named in the error. Links are never followed, `v2/`, the
/// archives and the root itself are never removed.
pub fn delete_sources(legacy_root: &Path, report: &ArchiveReport) -> anyhow::Result<()> {
    let mut present = Vec::new();
    let mut changed = Vec::new();
    for (rel, size) in &report.files {
        check_deletable_path(legacy_root, rel)?;
        match fs::symlink_metadata(legacy_root.join(rel)) {
            Ok(meta) if meta.is_file() && meta.len() == *size => present.push(rel),
            Ok(_) => changed.push(rel.display().to_string()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("stat {rel:?}")),
        }
    }
    if !changed.is_empty() {
        bail!(
            "refusing to delete: changed since it was archived: {}",
            changed.join(", ")
        );
    }

    let mut dirs = BTreeSet::new();
    for rel in present {
        fs::remove_file(legacy_root.join(rel)).with_context(|| format!("delete {rel:?}"))?;
        let mut parent = rel.parent();
        while let Some(dir) = parent.filter(|d| !d.as_os_str().is_empty()) {
            dirs.insert(dir.to_path_buf());
            parent = dir.parent();
        }
    }

    // A child sorts after its parent, so the reverse order is bottom-up.
    for dir in dirs.iter().rev() {
        // Fails while the directory holds something the report does not
        // list; that stays.
        let _ = fs::remove_dir(legacy_root.join(dir));
    }

    Ok(())
}

/// A report path must be a plain relative path inside old data, and none of
/// the directories on the way may be a link (that would lead out of the
/// root).
fn check_deletable_path(root: &Path, rel: &Path) -> anyhow::Result<()> {
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part),
            _ => bail!("{rel:?} is not a plain path inside the old data"),
        }
    }
    let Some(first) = parts.first() else {
        bail!("an empty path in the report");
    };
    if is_not_old_data(first) {
        bail!("{rel:?} is not old data (v2/ and archives are never deleted)");
    }

    let mut dir = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        dir.push(part);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => bail!("{dir:?} is not a plain directory: refusing to delete through it"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e).with_context(|| format!("stat {dir:?}")),
        }
    }

    Ok(())
}

/// Archive the old data in `root`, verify the archive, and only when asked
/// (`delete`) and only after it verified, delete the originals. `None` when
/// there is nothing old to archive.
pub fn archive(root: &Path, delete: bool) -> anyhow::Result<Option<ArchiveOutcome>> {
    archive_with(root, delete, |_| Ok(()))
}

/// [`archive`] with a hook between writing and verifying, so a test can
/// damage the archive and prove that nothing is deleted.
fn archive_with(
    root: &Path,
    delete: bool,
    between: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<Option<ArchiveOutcome>> {
    let has_files = collect(root)?
        .iter()
        .any(|(_, kind)| matches!(kind, Kind::File(_)));
    if !has_files {
        return Ok(None);
    }

    let path = archive_path(root, chrono::Local::now().naive_local())?;
    let report = create_archive(root, &path)?;
    between(&path)?;
    verify_archive(&path, &report)
        .with_context(|| format!("verification of {path:?} failed; the originals are untouched"))?;
    if delete {
        delete_sources(root, &report)?;
    }

    Ok(Some(ArchiveOutcome {
        path,
        report,
        deleted: delete,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn line(task: &str, ts: &str, kind: &str, text: &str) -> String {
        serde_json::json!({
            "task_id": task, "timestamp": ts, "type": kind, "text": text,
            "status": "x", "author": "agent"
        })
        .to_string()
    }

    /// An old data dir: every kind of top-level entry the real one has, plus
    /// a `v2/` that must never be touched.
    fn old_root() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let events = [
            line("tj-a", "2026-01-01T10:00:00Z", "open", "Фабрика шаблонов"),
            "not json at all".to_string(),
            line(
                "tj-b",
                "2026-01-02T10:00:00Z",
                "hypothesis",
                "Cache is stale",
            ),
            line(
                "tj-a",
                "2026-01-03T10:00:00Z",
                "decision",
                "Use the Factory",
            ),
            serde_json::json!({"task_id": "tj-a", "type": "note"}).to_string(),
        ]
        .join("\n");
        write(root, "events/h1.jsonl", events.as_bytes());
        write(root, "state/h1.sqlite", b"sqlite-bytes");
        write(root, "chronicle/2026/01/day.md", b"chronicle");
        write(root, "metrics/m.json", b"{}");
        write(root, "pending/p.json", b"pending");
        write(root, "memory.sqlite", b"memory");
        write(root, "memory.sqlite-wal", b"wal-not-checkpointed");
        write(root, "memory.sqlite-shm", b"shm");
        write(root, "cleanup-noise-20260101.tsv", b"a\tb");
        write(root, "v2/events/new.jsonl", b"new");
        write(root, "v2/state/new.sqlite", b"new-state");
        dir
    }

    fn archive_in(root: &Path) -> (PathBuf, ArchiveReport) {
        let out = root.join("archive-2026-12-12.tar.gz");
        let report = create_archive(root, &out).unwrap();
        (out, report)
    }

    fn names(report: &ArchiveReport) -> Vec<String> {
        report
            .files
            .iter()
            .map(|(p, _)| p.to_string_lossy().replace('\\', "/"))
            .collect()
    }

    #[test]
    fn legacy_search_finds_russian_text() {
        let dir = old_root();

        let hits = search_in(dir.path(), "h1", "фабрика", 10).unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].task_id, "tj-a");
        assert_eq!(hits[0].kind, "open");
        assert_eq!(hits[0].text, "Фабрика шаблонов");
        assert_eq!(hits[0].timestamp, "2026-01-01T10:00:00Z");
    }

    #[test]
    fn legacy_search_is_case_insensitive_newest_first_and_limited() {
        let dir = old_root();

        let hits = search_in(dir.path(), "h1", "FACTORY", 10).unwrap();
        assert_eq!(hits.len(), 1);

        write(
            dir.path(),
            "events/h2.jsonl",
            [
                line("tj-x", "2026-02-01T00:00:00Z", "finding", "needle one"),
                line("tj-y", "2026-03-01T00:00:00Z", "finding", "needle two"),
                line("tj-z", "2026-01-01T00:00:00Z", "finding", "needle three"),
            ]
            .join("\n")
            .as_bytes(),
        );
        let hits = search_in(dir.path(), "h2", "needle", 2).unwrap();
        let ids: Vec<_> = hits.iter().map(|h| h.task_id.as_str()).collect();
        assert_eq!(ids, ["tj-y", "tj-x"]);
    }

    #[test]
    fn legacy_search_rejects_an_empty_query_and_tolerates_no_source() {
        let dir = old_root();

        assert!(search_in(dir.path(), "h1", "", 5).is_err());
        assert!(search_in(dir.path(), "h1", "   ", 5).is_err());
        assert!(search_in(dir.path(), "no-such-hash", "x", 5)
            .unwrap()
            .is_empty());
        let empty = tempfile::tempdir().unwrap();
        assert!(search_in(empty.path(), "h1", "x", 5).unwrap().is_empty());
    }

    #[test]
    fn legacy_search_reads_inside_the_archive_after_delete() {
        let dir = old_root();
        let root = dir.path();
        let (out, report) = archive_in(root);
        verify_archive(&out, &report).unwrap();
        delete_sources(root, &report).unwrap();
        assert!(!root.join("events").exists());

        let hits = search_in(root, "h1", "фабрика", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "Фабрика шаблонов");

        let history = task_history_in(root, "h1", "tj-a").unwrap().unwrap();
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn the_newest_archive_by_name_is_the_one_searched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, text) in [
            ("archive-2026-12-12.tar.gz", "older"),
            ("archive-2026-12-12-101500.tar.gz", "newer"),
            ("archive-2026-11-30.tar.gz", "oldest"),
        ] {
            let src = tempfile::tempdir().unwrap();
            write(
                src.path(),
                "events/h.jsonl",
                line("tj-a", "2026-01-01T00:00:00Z", "open", text).as_bytes(),
            );
            create_archive(src.path(), &root.join(name)).unwrap();
        }

        let hits = search_in(root, "h", "er", 10).unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "newer");
    }

    #[test]
    fn task_history_is_oldest_first_and_none_for_an_unknown_task() {
        let dir = old_root();

        let hits = task_history_in(dir.path(), "h1", "tj-a").unwrap().unwrap();
        let kinds: Vec<_> = hits.iter().map(|h| h.kind.as_str()).collect();
        assert_eq!(kinds, ["open", "decision"]);

        assert!(task_history_in(dir.path(), "h1", "tj-nope")
            .unwrap()
            .is_none());
        assert!(task_history_in(dir.path(), "no-hash", "tj-a")
            .unwrap()
            .is_none());
    }

    #[test]
    fn render_history_has_the_archive_header_and_one_line_per_entry() {
        let hits = vec![
            LegacyHit {
                task_id: "tj-a".into(),
                timestamp: "2026-01-01T10:00:00Z".into(),
                kind: "open".into(),
                text: "first\nsecond".into(),
            },
            LegacyHit {
                task_id: "tj-a".into(),
                timestamp: "2026-01-03T10:00:00Z".into(),
                kind: "decision".into(),
                text: "Use the Factory".into(),
            },
        ];

        let text = render_history("tj-a", &hits);

        assert!(text.starts_with("# tj-a (archive, read-only)\n"), "{text}");
        assert!(text.contains("- 2026-01-01T10:00:00Z open: first second\n"));
        assert!(text.contains("- 2026-01-03T10:00:00Z decision: Use the Factory\n"));
        assert!(!text.contains("_(truncated)_"));
    }

    #[test]
    fn render_history_is_capped_at_the_brief_budget_with_a_marker_line() {
        let hits: Vec<LegacyHit> = (0..400)
            .map(|i| LegacyHit {
                task_id: "tj-a".into(),
                timestamp: format!("2026-01-01T10:00:{i:03}Z"),
                kind: "finding".into(),
                text: "x".repeat(100),
            })
            .collect();

        let text = render_history("tj-a", &hits);

        assert!(text.chars().count() <= crate::pack::BRIEF_BUDGET);
        assert!(text.contains("\n_(truncated)_\n"), "marker on its own line");
        assert!(text.starts_with("# tj-a (archive, read-only)"));
    }

    #[test]
    fn archive_keeps_wal_shm_and_stray_files_but_not_v2() {
        let dir = old_root();
        let root = dir.path();

        let (out, report) = archive_in(root);

        let files = names(&report);
        for expected in [
            "events/h1.jsonl",
            "state/h1.sqlite",
            "chronicle/2026/01/day.md",
            "metrics/m.json",
            "pending/p.json",
            "memory.sqlite",
            "memory.sqlite-wal",
            "memory.sqlite-shm",
            "cleanup-noise-20260101.tsv",
        ] {
            assert!(
                files.contains(&expected.to_string()),
                "{expected}: {files:?}"
            );
        }
        assert!(files.iter().all(|f| !f.starts_with("v2")), "{files:?}");
        assert!(
            files.iter().all(|f| !f.starts_with("archive-")),
            "{files:?}"
        );
        let wal = report
            .files
            .iter()
            .find(|(p, _)| p.ends_with("memory.sqlite-wal"))
            .unwrap();
        assert_eq!(wal.1, "wal-not-checkpointed".len() as u64);
        verify_archive(&out, &report).unwrap();
    }

    #[test]
    fn an_existing_archive_is_never_overwritten() {
        let dir = old_root();
        let root = dir.path();
        let out = root.join("archive-2026-12-12.tar.gz");
        fs::write(&out, b"precious earlier archive").unwrap();

        let err = create_archive(root, &out).unwrap_err();

        assert!(err.to_string().contains("exists"), "{err}");
        assert_eq!(fs::read(&out).unwrap(), b"precious earlier archive");
        let leftovers: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".archive-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn archive_path_uses_the_date_then_the_time_then_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 12)
            .unwrap()
            .and_hms_opt(10, 15, 30)
            .unwrap();

        let first = archive_path(root, now).unwrap();
        assert_eq!(first, root.join("archive-2026-12-12.tar.gz"));

        fs::write(&first, b"x").unwrap();
        let second = archive_path(root, now).unwrap();
        assert_eq!(second, root.join("archive-2026-12-12-101530.tar.gz"));

        fs::write(&second, b"x").unwrap();
        assert!(archive_path(root, now).is_err());
    }

    #[test]
    fn archive_then_verify_then_delete_removes_exactly_the_archived_files() {
        let dir = old_root();
        let root = dir.path();
        let (out, report) = archive_in(root);

        verify_archive(&out, &report).unwrap();
        delete_sources(root, &report).unwrap();

        for gone in [
            "events",
            "state",
            "chronicle",
            "metrics",
            "pending",
            "memory.sqlite",
            "memory.sqlite-wal",
            "memory.sqlite-shm",
            "cleanup-noise-20260101.tsv",
        ] {
            assert!(!root.join(gone).exists(), "{gone} should be gone");
        }
        assert!(out.exists());
        assert_eq!(fs::read(root.join("v2/events/new.jsonl")).unwrap(), b"new");
        assert_eq!(
            fs::read(root.join("v2/state/new.sqlite")).unwrap(),
            b"new-state"
        );
    }

    #[test]
    fn delete_leaves_a_directory_that_holds_something_unlisted() {
        let dir = old_root();
        let root = dir.path();
        let (_out, report) = archive_in(root);
        write(root, "pending/appeared-later.json", b"new");

        delete_sources(root, &report).unwrap();

        assert!(root.join("pending/appeared-later.json").exists());
        assert!(!root.join("pending/p.json").exists());
    }

    #[test]
    fn delete_is_refused_when_verification_fails() {
        let dir = old_root();
        let root = dir.path();

        let err = archive_with(root, true, |out| {
            let bytes = fs::read(out)?;
            fs::write(out, &bytes[..bytes.len() / 2])?;
            Ok(())
        })
        .unwrap_err();

        assert!(!err.to_string().is_empty());
        for kept in [
            "events/h1.jsonl",
            "state/h1.sqlite",
            "chronicle/2026/01/day.md",
            "metrics/m.json",
            "pending/p.json",
            "memory.sqlite",
            "memory.sqlite-wal",
            "memory.sqlite-shm",
            "cleanup-noise-20260101.tsv",
            "v2/events/new.jsonl",
        ] {
            assert!(root.join(kept).exists(), "{kept} must be intact");
        }
    }

    #[test]
    fn archive_without_delete_keeps_sources() {
        let dir = old_root();
        let root = dir.path();

        let outcome = archive(root, false).unwrap().unwrap();

        assert!(!outcome.deleted);
        assert!(outcome.path.exists());
        assert!(root.join("events/h1.jsonl").exists());
        assert!(root.join("memory.sqlite-wal").exists());
    }

    #[test]
    fn archive_of_a_root_with_nothing_old_in_it_is_none() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "v2/events/new.jsonl", b"new");
        write(dir.path(), "archive-2026-01-01.tar.gz", b"earlier");

        assert!(archive(dir.path(), true).unwrap().is_none());
        assert!(archive(&dir.path().join("missing"), true)
            .unwrap()
            .is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn delete_refuses_a_file_modified_after_archiving_and_deletes_nothing() {
        let dir = old_root();
        let root = dir.path();
        let (_out, report) = archive_in(root);
        write(
            root,
            "memory.sqlite-wal",
            b"wal grew after the archive was made",
        );

        let err = delete_sources(root, &report).unwrap_err().to_string();

        assert!(err.contains("memory.sqlite-wal"), "{err}");
        assert!(root.join("memory.sqlite-wal").exists());
        assert!(root.join("events/h1.jsonl").exists());
        assert!(root.join("memory.sqlite").exists());
    }

    #[test]
    fn delete_never_touches_v2_or_archives_even_if_the_report_lists_them() {
        let dir = old_root();
        let root = dir.path();
        let (out, report) = archive_in(root);

        for bad in [
            "v2/events/new.jsonl",
            "archive-2026-12-12.tar.gz",
            "../escape",
            "/abs/path",
        ] {
            let mut tampered = report.clone();
            tampered.files.push((PathBuf::from(bad), 3));
            assert!(delete_sources(root, &tampered).is_err(), "{bad}");
        }

        assert!(out.exists());
        assert!(root.join("v2/events/new.jsonl").exists());
        assert!(root.join("events/h1.jsonl").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_the_root_is_archived_as_a_link_and_never_followed() {
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.txt", b"outside the root");
        write(outside.path(), "tree/inner.txt", b"outside tree");
        let dir = old_root();
        let root = dir.path();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("events/link"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path().join("tree"), root.join("linked-dir")).unwrap();

        let (out, report) = archive_in(root);
        verify_archive(&out, &report).unwrap();
        delete_sources(root, &report).unwrap();

        let files = names(&report);
        assert!(files
            .iter()
            .all(|f| !f.contains("secret") && !f.contains("inner")));
        assert!(files
            .iter()
            .all(|f| f != "events/link" && !f.starts_with("linked-dir")));
        assert_eq!(
            fs::read(outside.path().join("secret.txt")).unwrap(),
            b"outside the root"
        );
        assert_eq!(
            fs::read(outside.path().join("tree/inner.txt")).unwrap(),
            b"outside tree"
        );
        let mut archive =
            tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(&out).unwrap()));
        let mut link_entries = 0;
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            if entry.header().entry_type().is_symlink() {
                link_entries += 1;
            }
            assert!(
                !entry.header().entry_type().is_file() || entry.header().size().unwrap() < 1000,
                "no outside content"
            );
        }
        assert_eq!(link_entries, 2);
    }

    #[test]
    fn delete_does_not_go_through_a_directory_swapped_for_a_symlink() {
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "h1.jsonl", b"outside target");
        let dir = old_root();
        let root = dir.path();
        let (_out, report) = archive_in(root);
        fs::remove_dir_all(root.join("events")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), root.join("events")).unwrap();

        #[cfg(unix)]
        {
            assert!(delete_sources(root, &report).is_err());
            assert_eq!(
                fs::read(outside.path().join("h1.jsonl")).unwrap(),
                b"outside target"
            );
        }
    }

    #[test]
    fn verify_rejects_a_missing_entry_a_size_mismatch_and_an_extra_file() {
        let dir = old_root();
        let root = dir.path();
        let (out, report) = archive_in(root);

        let mut missing = report.clone();
        missing.files.push((PathBuf::from("never/archived.txt"), 1));
        assert!(verify_archive(&out, &missing).is_err());

        let mut wrong_size = report.clone();
        wrong_size.files[0].1 += 1;
        assert!(verify_archive(&out, &wrong_size).is_err());

        let mut fewer = report.clone();
        fewer.files.pop();
        assert!(
            verify_archive(&out, &fewer).is_err(),
            "unexpected extra file"
        );
    }

    #[test]
    fn verify_rejects_a_truncated_and_a_corrupt_archive() {
        let dir = old_root();
        let root = dir.path();
        let (out, report) = archive_in(root);
        let bytes = fs::read(&out).unwrap();

        fs::write(&out, &bytes[..bytes.len() - 20]).unwrap();
        assert!(verify_archive(&out, &report).is_err(), "truncated");

        let mut corrupt = bytes.clone();
        let mid = corrupt.len() / 2;
        corrupt[mid] ^= 0xff;
        corrupt[mid + 1] ^= 0xff;
        fs::write(&out, &corrupt).unwrap();
        assert!(verify_archive(&out, &report).is_err(), "corrupt");

        fs::write(&out, &bytes).unwrap();
        verify_archive(&out, &report).unwrap();
    }
}
