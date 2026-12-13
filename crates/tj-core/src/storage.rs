use crate::event::Event;
use anyhow::Context;
use fd_lock::RwLock as FdLock;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Append-only writer for the events JSONL log. Holds an advisory
/// cross-platform file lock around each append + fsync, so that
/// concurrent producers (auto-capture hook + manual `task-journal
/// event` + MCP server) cannot interleave bytes — `O_APPEND` alone
/// is not atomic on Windows.
///
/// The trade-off: every append takes one syscall to acquire the
/// lock and one more to release it. For a journal — which sees a
/// handful of events per minute — this overhead is negligible and
/// far cheaper than recovery from a corrupt JSONL line.
pub struct JsonlWriter {
    path: PathBuf,
    lock: FdLock<File>,
}

impl JsonlWriter {
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("create dir {parent:?}"))?;
        }
        // `read(true)` is required on Windows: `fd_lock` calls
        // `LockFileEx` on the underlying handle, which fails with
        // `os error 5 (Access is denied)` if the file was opened
        // append-only — the API needs GENERIC_READ access on the
        // handle. Linux's flock() doesn't care, so the omission was
        // silent on POSIX. See windows-rs / fd_lock notes.
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("open {path:?} for append"))?;
        Ok(Self {
            path,
            lock: FdLock::new(file),
        })
    }

    pub fn append(&mut self, event: &Event) -> anyhow::Result<()> {
        let mut line = line_of(event)?;
        line.push('\n');
        let mut guard = self.lock.write().context("acquire exclusive file lock")?;

        // A crash mid-append leaves a torn last line without its newline.
        // Terminate it first, so only that line is lost and not this event,
        // which would otherwise glue onto it and be skipped as malformed too.
        if ends_without_newline(&mut guard).context("check the log's last byte")? {
            guard
                .write_all(b"\n")
                .context("terminate a torn last line")?;
        }

        guard
            .write_all(line.as_bytes())
            .context("write event line")?;
        Ok(())
    }

    /// Appends `events` as one block under a single exclusive lock and
    /// fsyncs it before the lock is released, so no concurrent writer can put
    /// its lines inside the block.
    pub fn append_all(&mut self, events: &[Event]) -> anyhow::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut block = String::new();
        for event in events {
            block.push_str(&line_of(event)?);
            block.push('\n');
        }
        let mut guard = self.lock.write().context("acquire exclusive file lock")?;

        if ends_without_newline(&mut guard).context("check the log's last byte")? {
            guard
                .write_all(b"\n")
                .context("terminate a torn last line")?;
        }
        guard
            .write_all(block.as_bytes())
            .context("write event lines")?;
        guard.sync_all().context("fsync events file")?;

        Ok(())
    }

    /// Appends `event` unless `seen` finds it in the log's last 16 KiB, read
    /// under the same exclusive lock as the write — two hooks firing for one
    /// event cannot both miss each other. Returns whether it appended.
    pub fn append_unless(
        &mut self,
        event: &Event,
        seen: impl FnOnce(&str) -> bool,
    ) -> anyhow::Result<bool> {
        const TAIL: u64 = 16 * 1024;

        let mut line = line_of(event)?;
        line.push('\n');
        let mut guard = self.lock.write().context("acquire exclusive file lock")?;

        let len = guard.seek(SeekFrom::End(0)).context("seek the log's end")?;
        guard
            .seek(SeekFrom::Start(len.saturating_sub(TAIL)))
            .context("seek the log's tail")?;
        let mut tail = Vec::new();
        guard
            .read_to_end(&mut tail)
            .context("read the log's tail")?;
        if seen(&String::from_utf8_lossy(&tail)) {
            return Ok(false);
        }

        if ends_without_newline(&mut guard).context("check the log's last byte")? {
            guard
                .write_all(b"\n")
                .context("terminate a torn last line")?;
        }
        guard
            .write_all(line.as_bytes())
            .context("write event line")?;

        Ok(true)
    }

    /// Force the file's bytes through to durable storage. Holds the
    /// exclusive lock so no concurrent writer can sneak an append
    /// between us and the fsync.
    pub fn flush_durable(&mut self) -> anyhow::Result<()> {
        let guard = self.lock.write().context("acquire exclusive file lock")?;
        guard.sync_all().context("fsync events file")?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// True when the file is non-empty and its last byte is not `\n`. Writes
/// still go to the end afterwards: the file is opened in append mode.
fn ends_without_newline(file: &mut File) -> std::io::Result<bool> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(false);
    }

    file.seek(SeekFrom::Start(len - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;

    Ok(last[0] != b'\n')
}

/// The log line of `event`, its secrets masked: every write goes through
/// here, so nothing reaches the journal unmasked (see [`crate::redact`]).
fn line_of(event: &Event) -> anyhow::Result<String> {
    serde_json::to_string(&crate::redact::event(event)).context("serialize event")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::*;
    use tempfile::TempDir;

    fn sample_event(text: &str) -> Event {
        Event::new(
            "tj-1",
            EventType::Open,
            Author::User,
            Source::Cli,
            text.into(),
        )
    }

    #[test]
    fn every_way_of_writing_masks_secrets() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");
        let key = "AKIAIOSFODNN7EXAMPLE";

        let mut w = JsonlWriter::open(&path).unwrap();
        w.append(&sample_event(&format!("one {key}"))).unwrap();
        w.append_all(&[sample_event(&format!("two {key}"))])
            .unwrap();
        w.append_unless(&sample_event(&format!("three {key}")), |_| false)
            .unwrap();
        drop(w);

        let body = std::fs::read_to_string(&path).unwrap();
        assert!(!body.contains(key), "{body}");
        assert_eq!(body.matches(crate::redact::MASK).count(), 3, "{body}");
    }

    #[test]
    fn append_three_events_yields_three_lines() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");

        let mut w = JsonlWriter::open(&path).unwrap();
        w.append(&sample_event("a")).unwrap();
        w.append(&sample_event("b")).unwrap();
        w.append(&sample_event("c")).unwrap();
        w.flush_durable().unwrap();
        drop(w);

        let body = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 3);
        for line in &lines {
            let _: Event = serde_json::from_str(line).unwrap();
        }
    }

    #[test]
    fn reopen_appends_not_truncates() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");

        {
            let mut w = JsonlWriter::open(&path).unwrap();
            w.append(&sample_event("a")).unwrap();
            w.flush_durable().unwrap();
        }
        {
            let mut w = JsonlWriter::open(&path).unwrap();
            w.append(&sample_event("b")).unwrap();
            w.flush_durable().unwrap();
        }

        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(body.lines().count(), 2);
    }

    #[test]
    fn append_after_a_torn_last_line_loses_only_that_line() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");

        // A crash mid-append left a whole event and then half of the next one.
        let whole = serde_json::to_string(&sample_event("whole")).unwrap();
        std::fs::write(&path, format!("{whole}\n{{\"event_id\":\"01TORN")).unwrap();

        let mut w = JsonlWriter::open(&path).unwrap();
        w.append(&sample_event("after crash")).unwrap();
        w.flush_durable().unwrap();
        drop(w);

        let body = std::fs::read_to_string(&path).unwrap();
        let parsed: Vec<Event> = body
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let texts: Vec<&str> = parsed.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["whole", "after crash"], "file:\n{body}");
        assert!(body.ends_with('\n'));
    }

    #[test]
    fn append_all_keeps_a_batch_together() {
        // Two writers append a batch of 50 each at once: the log holds two
        // unbroken runs, never one batch's lines inside the other's.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");

        let writers: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|batch| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let events: Vec<Event> = (0..50)
                        .map(|i| sample_event(&format!("{batch} {i}")))
                        .collect();
                    JsonlWriter::open(&path)
                        .unwrap()
                        .append_all(&events)
                        .unwrap();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }

        let body = std::fs::read_to_string(&path).unwrap();
        let batches: Vec<String> = body
            .lines()
            .map(|l| serde_json::from_str::<Event>(l).unwrap().text[..1].to_string())
            .collect();
        assert_eq!(batches.len(), 100);
        let switches = batches.windows(2).filter(|w| w[0] != w[1]).count();
        assert_eq!(switches, 1, "{batches:?}");
    }

    #[test]
    fn concurrent_appends_do_not_interleave_bytes() {
        // Eight threads, each owning its own JsonlWriter (own File handle
        // + own fd_lock::RwLock instance) on the same path, race to write
        // 100 events apiece. The exclusive advisory lock must serialize
        // them so every line is a parseable Event with no torn writes.
        use std::sync::Arc;

        let dir = TempDir::new().unwrap();
        let path = Arc::new(dir.path().join("events.jsonl"));

        let mut handles = Vec::with_capacity(8);
        for thread_idx in 0..8 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let mut w = JsonlWriter::open(&*path).unwrap();
                for i in 0..100 {
                    let mut e = Event::new(
                        format!("tj-t{thread_idx}"),
                        EventType::Open,
                        Author::User,
                        Source::Cli,
                        format!("thread {thread_idx} event {i}"),
                    );
                    e.meta = serde_json::json!({"thread": thread_idx, "i": i});
                    w.append(&e).unwrap();
                }
                w.flush_durable().unwrap();
            }));
        }
        for h in handles {
            h.join().expect("writer thread panicked");
        }

        let body = std::fs::read_to_string(&*path).unwrap();
        let lines: Vec<&str> = body.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 800, "expected 800 lines, got {}", lines.len());
        for (idx, line) in lines.iter().enumerate() {
            serde_json::from_str::<Event>(line)
                .unwrap_or_else(|e| panic!("line {idx} not a valid Event: {e}\n  line: {line}"));
        }
    }
}
