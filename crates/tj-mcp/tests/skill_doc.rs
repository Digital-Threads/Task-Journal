//! Doc-consistency guards for the bundled `task-journal` skill.
//!
//! The skill is the agent-facing contract for the six MCP tools. These tests
//! keep it honest against what the server really declares, so it can never
//! again document a parameter that does not exist, or drop one that does, and
//! never tell an agent in Claude Code to write while it works.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn skill_md() -> String {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugin/skills/task-journal/SKILL.md");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("bundled skill missing at {}: {e}", path.display()));
    // Normalize line endings: on a Windows checkout git may convert LF -> CRLF
    // (autocrlf), which would break the `\n`-anchored frontmatter assertions.
    raw.replace("\r\n", "\n")
}

/// What the real server answers to `tools/list`: tool name and the names of
/// the parameters in its input schema. The server runs as the plugin starts
/// it (`task-journal-mcp` over stdio), so nothing here is copied from the
/// source.
fn tools_from_server() -> Vec<(String, Vec<String>)> {
    let data = tempfile::tempdir().expect("temp data dir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_task-journal-mcp"))
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(data.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start task-journal-mcp");

    let mut stdin = child.stdin.take().expect("server stdin");
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"skill-doc-test","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    ];
    for line in requests {
        writeln!(stdin, "{line}").expect("write request");
    }
    stdin.flush().expect("flush requests");

    // A reader thread, so a silent server fails the test instead of hanging it.
    let stdout = child.stdout.take().expect("server stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if msg["id"] == 2 {
                let _ = tx.send(msg);
                return;
            }
        }
    });
    let reply = rx.recv_timeout(Duration::from_secs(30));

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();

    let reply = reply.expect("the server answered tools/list");
    reply["result"]["tools"]
        .as_array()
        .expect("tools/list result has a tools array")
        .iter()
        .map(|tool| {
            let name = tool["name"].as_str().expect("tool name").to_string();
            let params = tool["inputSchema"]["properties"]
                .as_object()
                .map(|props| props.keys().cloned().collect())
                .unwrap_or_default();
            (name, params)
        })
        .collect()
}

/// The names in the bullet list under `## <heading>` of the skill: every
/// line that starts with ``- `name` ``.
fn documented_params(skill: &str, heading: &str) -> Vec<String> {
    let marker = format!("\n## {heading}\n");
    let start = skill
        .find(&marker)
        .unwrap_or_else(|| panic!("skill needs a `## {heading}` section"))
        + marker.len();
    let section = skill[start..].split("\n## ").next().unwrap_or_default();

    section
        .lines()
        .filter_map(|line| line.strip_prefix("- `"))
        .filter_map(|rest| rest.split('`').next())
        .map(str::to_string)
        .collect()
}

#[test]
fn skill_is_present_with_valid_frontmatter() {
    let s = skill_md();
    assert!(
        s.starts_with("---\n"),
        "skill must open with YAML frontmatter"
    );
    assert!(
        s.contains("\nname: task-journal\n"),
        "frontmatter must declare name: task-journal"
    );
    // Frontmatter must be closed.
    assert!(
        s[4..].contains("\n---\n"),
        "frontmatter block must be closed with a --- line"
    );
}

#[test]
fn skill_teaches_reading_not_writing() {
    let s = skill_md();

    // The agent reads with these two.
    for needle in ["task_pack", "task_search"] {
        assert!(s.contains(needle), "skill must teach `{needle}`");
    }

    // Nothing of what 0.33 removed, and no old self-tagging model.
    for gone in [
        "module",
        "chronicle",
        "nudge",
        "artifact_add",
        "self-tagging",
    ] {
        assert!(
            !s.contains(gone),
            "skill must not mention `{gone}`: it is gone in 0.33"
        );
    }

    // In Claude Code the journal writes itself.
    let lower = s.to_lowercase();
    assert!(
        lower.contains("do not write") || lower.contains("don't write"),
        "skill must tell the agent in Claude Code not to write while it works"
    );
}

#[test]
fn skill_documents_real_event_add_params() {
    let s = skill_md();
    let tools = tools_from_server();

    // The server has exactly the six tools, and the skill names each.
    let mut names: Vec<&str> = tools.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "event_add",
            "task_close",
            "task_create",
            "task_move",
            "task_pack",
            "task_search"
        ],
        "the server must declare exactly the six journal tools"
    );
    for name in &names {
        assert!(s.contains(name), "skill must name the tool `{name}`");
    }

    // The parameters the skill lists for `event_add` are the ones the server
    // declares: none made up, none left out.
    let declared = tools
        .iter()
        .find(|(n, _)| n == "event_add")
        .map(|(_, p)| p.clone())
        .expect("event_add is declared");
    let mut documented = documented_params(&s, "event_add parameters");
    let mut declared = declared;
    documented.sort_unstable();
    declared.sort_unstable();
    assert_eq!(
        documented, declared,
        "the `## event_add parameters` list in the skill must match the server's event_add parameters"
    );
}
