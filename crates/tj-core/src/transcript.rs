//! A text excerpt of a Claude Code transcript: the conversation's real words
//! after a mark, labelled `user:` / `assistant:`. When a session ends before
//! its last part was analysed, a later session feeds this excerpt to a model
//! and writes the answer with `capture`.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use chrono::{DateTime, FixedOffset};
use serde_json::Value;

/// What `excerpt` found.
#[derive(Debug, PartialEq, Eq)]
pub struct Excerpt {
    /// Replies separated by a blank line, `user: …` / `assistant: …`.
    pub text: String,
    /// Timestamp of the last reply taken, verbatim; `None` when none was.
    pub to: Option<String>,
    /// Timestamp of the last compaction after `from`, verbatim; `None` when
    /// the conversation was not compacted since.
    pub compacted: Option<String>,
}

/// The conversation's words after `from` (an RFC 3339 time; empty means from
/// the start), at most `max_chars` chars. When there is more, whole replies
/// are dropped from the front; one reply longer than the limit keeps its label
/// and its last chars. The file is read line by line, so a transcript of tens
/// of MB costs only the tail.
pub fn excerpt(path: &Path, from: &str, max_chars: usize) -> anyhow::Result<Excerpt> {
    let from = match from.trim() {
        "" => None,
        mark => Some(
            DateTime::parse_from_rfc3339(mark)
                .map_err(|e| anyhow::anyhow!("--from is not an RFC 3339 time: {e}"))?,
        ),
    };
    let file = File::open(path)
        .map_err(|e| anyhow::anyhow!("cannot open transcript {}: {e}", path.display()))?;

    let mut tail: VecDeque<Reply> = VecDeque::new();
    let mut total = 0usize;
    let mut compacted = None;

    // `split` over bytes: a line that is not UTF-8 is skipped, not fatal.
    for raw in BufReader::new(file).split(b'\n') {
        let Ok(value) = serde_json::from_slice::<Value>(&raw?) else {
            continue;
        };
        if let Some(at) = compaction_of(&value, from) {
            compacted = Some(at);
            continue;
        }
        let Some(reply) = reply_of(&value, from) else {
            continue;
        };

        let reply = reply.fit(max_chars);
        total += reply.chars + if tail.is_empty() { 0 } else { SEPARATOR };
        tail.push_back(reply);

        // The last reply always stays, even when it alone fills the limit.
        while total > max_chars && tail.len() > 1 {
            let dropped = tail.pop_front().expect("more than one reply");
            total -= dropped.chars + SEPARATOR;
        }
    }

    let to = tail.back().map(|r| r.timestamp.clone());
    let text = tail
        .into_iter()
        .map(|r| r.text)
        .collect::<Vec<_>>()
        .join("\n\n");

    Ok(Excerpt {
        text,
        to,
        compacted,
    })
}

/// A blank line between replies.
const SEPARATOR: usize = 2;

struct Reply {
    /// `user: …` or `assistant: …`.
    text: String,
    chars: usize,
    /// As written in the transcript.
    timestamp: String,
}

impl Reply {
    /// Keeps the label and as many of the last chars as fit in `max_chars`.
    fn fit(mut self, max_chars: usize) -> Self {
        if self.chars <= max_chars {
            return self;
        }

        // Every reply is built as `<role>: <body>`.
        let label = self.text.find(": ").map_or(0, |i| i + 2);
        self.text = if max_chars > label {
            format!(
                "{}{}",
                &self.text[..label],
                tail_chars(&self.text[label..], max_chars - label)
            )
        } else {
            // No room even for the label.
            tail_chars(&self.text, max_chars)
        };
        self.chars = max_chars;

        self
    }
}

fn tail_chars(text: &str, n: usize) -> String {
    let skip = text.chars().count().saturating_sub(n);

    text.chars().skip(skip).collect()
}

/// The timestamp of a compaction's boundary line after `from`.
fn compaction_of(line: &Value, from: Option<DateTime<FixedOffset>>) -> Option<String> {
    if line.get("type")?.as_str()? != "system"
        || line.get("subtype")?.as_str()? != "compact_boundary"
        || line.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }

    let timestamp = line.get("timestamp")?.as_str()?;
    let at = DateTime::parse_from_rfc3339(timestamp).ok()?;
    if from.is_some_and(|mark| at <= mark) {
        return None;
    }

    Some(timestamp.to_string())
}

/// The reply a transcript line holds, if it is a real one after `from`.
fn reply_of(line: &Value, from: Option<DateTime<FixedOffset>>) -> Option<Reply> {
    let timestamp = line.get("timestamp")?.as_str()?;
    let at = DateTime::parse_from_rfc3339(timestamp).ok()?;
    if from.is_some_and(|mark| at <= mark) {
        return None;
    }

    let flag = |name: &str| line.get(name).and_then(Value::as_bool) == Some(true);
    if flag("isSidechain") {
        return None;
    }

    let role = match line.get("type")?.as_str()? {
        "assistant" => "assistant",
        "user" => {
            // Only the human's own words: subagent reports, task notices,
            // injected skill bodies and compaction summaries are not, and
            // neither is an origin this code does not recognise.
            let human = match line.get("origin") {
                None | Some(Value::Null) => true,
                Some(origin) => origin.get("kind").and_then(Value::as_str) == Some("human"),
            };
            if !human || flag("isMeta") || flag("isCompactSummary") {
                return None;
            }

            // A turn carrying a tool result is the machine's, text or not.
            let content = line.get("message")?.get("content")?;
            if has_part(content, "tool_result") {
                return None;
            }

            "user"
        }
        _ => return None,
    };

    let text = text_of(line.get("message")?.get("content")?);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if role == "user" && (text.starts_with("<command-") || text.starts_with("<local-command-")) {
        return None;
    }

    let text = format!("{role}: {text}");

    Some(Reply {
        chars: text.chars().count(),
        text,
        timestamp: timestamp.to_string(),
    })
}

/// Whether message content is a list with a part of this `type`.
fn has_part(content: &Value, kind: &str) -> bool {
    content.as_array().is_some_and(|parts| {
        parts
            .iter()
            .any(|p| p.get("type").and_then(Value::as_str) == Some(kind))
    })
}

/// Message content is a string or a list of parts; only `text` parts count.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    /// One transcript line of `kind` with the given `extra` fields merged in.
    fn line(kind: &str, ts: &str, content: serde_json::Value, extra: serde_json::Value) -> String {
        let mut v = json!({
            "type": kind,
            "timestamp": ts,
            "isSidechain": false,
            "cwd": "/work/app",
            "message": { "role": kind, "content": content },
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }

        v.to_string()
    }

    fn human(ts: &str, text: &str) -> String {
        line(
            "user",
            ts,
            json!(text),
            json!({"origin": {"kind": "human"}, "promptSource": "typed"}),
        )
    }

    fn assistant(ts: &str, text: &str) -> String {
        line(
            "assistant",
            ts,
            json!([{"type": "text", "text": text}]),
            json!({}),
        )
    }

    fn write(lines: &[String]) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }

        f
    }

    #[test]
    fn excerpt_takes_only_text_after_from() {
        let f = write(&[
            human("2026-12-12T10:00:00.000Z", "before the mark"),
            assistant("2026-12-12T10:00:05.000Z", "also before"),
            human("2026-12-12T10:01:00.000Z", "use sqlite for the index"),
            assistant("2026-12-12T10:01:30.500Z", "Done, sqlite it is."),
        ]);

        let got = excerpt(f.path(), "2026-12-12T10:00:30Z", 60_000).unwrap();

        assert_eq!(
            got.text,
            "user: use sqlite for the index\n\nassistant: Done, sqlite it is."
        );
        assert_eq!(got.to.as_deref(), Some("2026-12-12T10:01:30.500Z"));
    }

    /// A compaction's boundary, as Claude Code writes it to the transcript.
    fn boundary(ts: &str) -> String {
        json!({
            "type": "system",
            "subtype": "compact_boundary",
            "timestamp": ts,
            "isSidechain": false,
            "content": "Conversation compacted",
        })
        .to_string()
    }

    #[test]
    fn excerpt_reports_the_last_compaction_after_from() {
        let f = write(&[
            boundary("2026-12-12T09:00:00.000Z"),
            human("2026-12-12T10:01:00.000Z", "use sqlite for the index"),
            boundary("2026-12-12T10:02:00.000Z"),
            assistant("2026-12-12T10:03:00.000Z", "Done, sqlite it is."),
            boundary("2026-12-12T10:04:00.000Z"),
        ]);

        let got = excerpt(f.path(), "2026-12-12T10:00:00Z", 60_000).unwrap();

        assert_eq!(got.compacted.as_deref(), Some("2026-12-12T10:04:00.000Z"));
        assert_eq!(got.to.as_deref(), Some("2026-12-12T10:03:00.000Z"));
    }

    #[test]
    fn excerpt_with_no_compaction_after_from_reports_none() {
        let f = write(&[
            boundary("2026-12-12T09:00:00.000Z"),
            human("2026-12-12T10:01:00.000Z", "use sqlite for the index"),
        ]);

        let got = excerpt(f.path(), "2026-12-12T10:00:00Z", 60_000).unwrap();

        assert_eq!(got.compacted, None);
    }

    #[test]
    fn excerpt_compares_instants_not_strings() {
        // 12:00:00+02:00 is the mark's instant written with an offset: not
        // after it, although it sorts after "2026-12-12T10:00:00Z" as a string.
        let f = write(&[
            human("2026-12-12T12:00:00.000+02:00", "same instant as the mark"),
            human("2026-12-12T12:00:01.000+02:00", "one second later"),
        ]);

        let got = excerpt(f.path(), "2026-12-12T10:00:00Z", 60_000).unwrap();

        assert_eq!(got.text, "user: one second later");
    }

    #[test]
    fn excerpt_with_empty_from_starts_at_the_beginning() {
        let f = write(&[human("2026-12-12T10:00:00.000Z", "first")]);

        let got = excerpt(f.path(), "", 60_000).unwrap();

        assert_eq!(got.text, "user: first");
    }

    #[test]
    fn excerpt_rejects_a_from_that_is_not_a_time() {
        let f = write(&[human("2026-12-12T10:00:00.000Z", "first")]);

        assert!(excerpt(f.path(), "yesterday", 60_000).is_err());
    }

    #[test]
    fn excerpt_skips_tool_results_and_thinking() {
        let f = write(&[
            line(
                "assistant",
                "2026-12-12T10:00:01.000Z",
                json!([
                    {"type": "thinking", "thinking": "secret musings"},
                    {"type": "text", "text": "Reading the file."},
                    {"type": "tool_use", "id": "t1", "name": "Read", "input": {}}
                ]),
                json!({}),
            ),
            line(
                "user",
                "2026-12-12T10:00:02.000Z",
                json!([{"type": "tool_result", "tool_use_id": "t1", "content": "FILE BODY"}]),
                json!({}),
            ),
            assistant("2026-12-12T10:00:03.000Z", "Решили: берём SQLite."),
        ]);

        let got = excerpt(f.path(), "", 60_000).unwrap();

        assert_eq!(
            got.text,
            "assistant: Reading the file.\n\nassistant: Решили: берём SQLite."
        );
        assert!(!got.text.contains("secret"));
        assert!(!got.text.contains("FILE BODY"));
    }

    #[test]
    fn excerpt_keeps_only_the_humans_words_as_user() {
        let f = write(&[
            human("2026-12-12T10:00:01.000Z", "typed by a person"),
            // A subagent's hand-back report.
            line(
                "user",
                "2026-12-12T10:00:02.000Z",
                json!("PEER REPORT"),
                json!({"isMeta": true, "origin": {"kind": "peer", "from": "agent-1"}}),
            ),
            // A background-task notice, not marked meta.
            line(
                "user",
                "2026-12-12T10:00:03.000Z",
                json!("TASK NOTICE"),
                json!({"origin": {"kind": "task-notification", "task": "b1"}}),
            ),
            // A skill body injected by the harness.
            line(
                "user",
                "2026-12-12T10:00:04.000Z",
                json!("SKILL BODY"),
                json!({"isMeta": true}),
            ),
            // The summary of the compacted conversation.
            line(
                "user",
                "2026-12-12T10:00:05.000Z",
                json!("COMPACT SUMMARY"),
                json!({"isCompactSummary": true}),
            ),
            // A subagent's own turns.
            line(
                "user",
                "2026-12-12T10:00:06.000Z",
                json!("SIDECHAIN PROMPT"),
                json!({"isSidechain": true}),
            ),
            line(
                "assistant",
                "2026-12-12T10:00:07.000Z",
                json!([{"type": "text", "text": "SIDECHAIN ANSWER"}]),
                json!({"isSidechain": true}),
            ),
            // Slash commands.
            line(
                "user",
                "2026-12-12T10:00:08.000Z",
                json!("<command-name>/clear</command-name>"),
                json!({}),
            ),
            line(
                "user",
                "2026-12-12T10:00:09.000Z",
                json!("<local-command-stdout>ok</local-command-stdout>"),
                json!({}),
            ),
            // No origin at all still counts as the human.
            line(
                "user",
                "2026-12-12T10:00:10.000Z",
                json!([{"type": "text", "text": "an older line without origin"}]),
                json!({}),
            ),
            // Only whitespace.
            human("2026-12-12T10:00:11.000Z", "  \n "),
            // Other record types.
            line(
                "attachment",
                "2026-12-12T10:00:12.000Z",
                json!("ATTACH"),
                json!({}),
            ),
            assistant("2026-12-12T10:00:13.000Z", "answer"),
        ]);

        let got = excerpt(f.path(), "", 60_000).unwrap();

        assert_eq!(
            got.text,
            "user: typed by a person\n\nuser: an older line without origin\n\nassistant: answer"
        );
        assert_eq!(got.to.as_deref(), Some("2026-12-12T10:00:13.000Z"));
    }

    #[test]
    fn an_origin_of_unexpected_shape_is_not_the_user() {
        let odd = [
            json!("peer"),
            json!(["peer"]),
            json!({"from": "x"}),
            json!({"kind": null}),
            json!({"kind": ["human"]}),
        ];
        let mut lines: Vec<String> = odd
            .into_iter()
            .enumerate()
            .map(|(i, origin)| {
                line(
                    "user",
                    &format!("2026-12-12T10:00:0{i}.000Z"),
                    json!("NOT THE HUMAN"),
                    json!({ "origin": origin }),
                )
            })
            .collect();
        // A null origin is the same as none.
        lines.push(line(
            "user",
            "2026-12-12T10:00:09.000Z",
            json!("a null origin"),
            json!({"origin": null}),
        ));
        let f = write(&lines);

        let got = excerpt(f.path(), "", 60_000).unwrap();

        assert_eq!(got.text, "user: a null origin");
    }

    #[test]
    fn a_user_line_with_a_tool_result_is_skipped_whole() {
        let f = write(&[line(
            "user",
            "2026-12-12T10:00:01.000Z",
            json!([
                {"type": "tool_result", "tool_use_id": "t1", "content": "out"},
                {"type": "text", "text": "TEXT NEXT TO A RESULT"}
            ]),
            json!({"origin": {"kind": "human"}}),
        )]);

        let got = excerpt(f.path(), "", 60_000).unwrap();

        assert_eq!(
            got,
            Excerpt {
                text: String::new(),
                to: None,
                compacted: None
            }
        );
    }

    #[test]
    fn excerpt_skips_lines_it_cannot_read() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "{}", human("2026-12-12T10:00:01.000Z", "kept")).unwrap();
        writeln!(f, "not json at all").unwrap();
        // No timestamp.
        writeln!(
            f,
            "{}",
            json!({"type": "user", "message": {"content": "no time"}})
        )
        .unwrap();
        // Bad timestamp.
        writeln!(f, "{}", human("last tuesday", "bad time")).unwrap();
        // Bytes that are not UTF-8.
        f.write_all(b"\xff\xfe broken\n").unwrap();
        // A torn last line, no newline.
        write!(f, "{{\"type\":\"user\",\"mess").unwrap();

        let got = excerpt(f.path(), "", 60_000).unwrap();

        assert_eq!(got.text, "user: kept");
    }

    #[test]
    fn excerpt_keeps_the_tail_within_max_chars() {
        let f = write(&[
            human(
                "2026-12-12T10:00:01.000Z",
                "first reply is long enough to go",
            ),
            assistant("2026-12-12T10:00:02.000Z", "second"),
            human("2026-12-12T10:00:03.000Z", "third"),
        ]);

        // "assistant: second\n\nuser: third" is 17 + 2 + 11 = 30 chars.
        let got = excerpt(f.path(), "", 30).unwrap();

        assert_eq!(got.text, "assistant: second\n\nuser: third");
        assert_eq!(got.to.as_deref(), Some("2026-12-12T10:00:03.000Z"));

        let got = excerpt(f.path(), "", 29).unwrap();

        assert_eq!(got.text, "user: third");
    }

    #[test]
    fn excerpt_cuts_one_oversized_reply_on_a_char_boundary() {
        let body = "ж".repeat(50);
        let f = write(&[assistant("2026-12-12T10:00:01.000Z", &body)]);

        let got = excerpt(f.path(), "", 20).unwrap();

        assert_eq!(got.text.chars().count(), 20);
        assert!(got.text.starts_with("assistant: "));
        assert!(got.text.ends_with('ж'));
        assert_eq!(got.to.as_deref(), Some("2026-12-12T10:00:01.000Z"));
    }

    #[test]
    fn excerpt_of_nothing_has_no_end_mark() {
        let f = write(&[human("2026-12-12T10:00:01.000Z", "old")]);

        let got = excerpt(f.path(), "2026-12-12T11:00:00Z", 60_000).unwrap();

        assert_eq!(
            got,
            Excerpt {
                text: String::new(),
                to: None,
                compacted: None
            }
        );
    }

    #[test]
    fn missing_transcript_is_an_error() {
        let dir = tempfile::tempdir().unwrap();

        assert!(excerpt(&dir.path().join("nope.jsonl"), "", 60_000).is_err());
    }
}
