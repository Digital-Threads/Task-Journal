use predicates::prelude::*;
use predicates::str::contains;

/// Every `Command::cargo_bin` in this file goes through this wrapper, not
/// `assert_cmd`'s, so a test can't reach a real model or the developer's live
/// session by accident: PATH loses every directory holding a `claude` or
/// `codex` binary, API keys and backend overrides are cleared, and the Claude
/// Code session / mod markers of the shell running `cargo test` are dropped.
/// A test that needs a model installs its own fake and sets PATH itself.
struct Command;

impl Command {
    fn cargo_bin(name: &str) -> Result<assert_cmd::Command, assert_cmd::cargo::CargoError> {
        let mut cmd = assert_cmd::Command::cargo_bin(name)?;
        cmd.env("PATH", path_without_llm_clis());
        for var in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "TJ_BACKEND",
            "TJ_HYBRID_LLM_ORDER",
            "TASK_JOURNAL_DATA_DIR",
            "CLAUDE_CODE_SESSION_ID",
            "TJ_IN_CLASSIFIER",
            "TJ_MOD_ACTIVE",
            "TJ_PLUGIN_HOOKS",
            "TJ_RECALL_EVERY",
            "TJ_NUDGE_EVERY",
            "CLAUDE_CONFIG_DIR",
        ] {
            cmd.env_remove(var);
        }
        Ok(cmd)
    }
}

/// The test process's PATH minus any directory that holds `claude` or `codex`,
/// led by a directory whose `gh` always fails, so `close`'s artifact harvest
/// never asks GitHub about this repository. Computed once: on WSL the PATH
/// carries dozens of slow `/mnt/c` directories.
fn path_without_llm_clis() -> &'static std::ffi::OsStr {
    static PATH: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let shims = std::env::temp_dir().join(format!("tj-cli-test-shims-{}", std::process::id()));
        std::fs::create_dir_all(&shims).unwrap();
        std::fs::write(shims.join("gh.cmd"), "@exit /b 1\r\n").unwrap();
        std::fs::write(shims.join("gh"), "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(shims.join("gh"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }

        let path = std::env::var_os("PATH").unwrap_or_default();
        let keep = std::iter::once(shims).chain(std::env::split_paths(&path).filter(|dir| {
            ["claude", "codex"].iter().all(|bin| {
                ["", ".exe", ".cmd"]
                    .iter()
                    .all(|ext| !dir.join(format!("{bin}{ext}")).exists())
            })
        }));
        std::env::join_paths(keep).unwrap()
    })
}

#[test]
fn pack_command_prints_markdown_for_existing_task() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Pack me"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "compact"])
        .assert()
        .success()
        .stdout(contains("# Pack me"));
}

#[test]
fn event_command_appends_decision_visible_in_pack() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "T"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Adopt Rust",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("Adopt Rust"));
}

#[test]
fn close_command_marks_task_closed_in_pack() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "T"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["close", &task_id, "--reason", "shipped"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("status: closed"));
}

#[test]
fn close_warns_on_completeness_gap() {
    let dir = assert_fs::TempDir::new().unwrap();
    // Create a task WITH a goal so the NoGoal gap won't fire.
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Gap me", "--goal", "ship it"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Close WITHOUT an outcome → ClosedNoOutcome gap. The close still succeeds
    // and prints the gap to stderr.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["close", &task_id, "--reason", "done"])
        .assert()
        .success()
        .stderr(contains("closed without a recorded outcome"));

    // And the task is actually closed.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("status: closed"));
}

#[test]
fn check_reports_honesty_score_and_gaps() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Check me", "--goal", "ship it"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // A decision with no evidence → DecisionNoEvidence (warn, −3) → 97/100.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["event", &task_id, "--type", "decision", "--text", "Adopt X"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["check", &task_id])
        .assert()
        .success()
        .stdout(contains("honesty score: 97/100"))
        .stdout(contains("decisions unverified"));

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["check", &task_id, "--json"])
        .assert()
        .success()
        .stdout(contains("\"score\": 97"))
        .stdout(contains("\"severity\": \"warn\""));
}

#[test]
fn gaps_fill_emits_targeted_prompt() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Fill me", "--goal", "ship it"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["event", &task_id, "--type", "decision", "--text", "Adopt X"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["gaps", &task_id, "--fill"])
        .assert()
        .success()
        .stdout(contains("Close ONLY these"))
        .stdout(contains("Add an evidence event"))
        .stdout(contains("```markdown"));
}

#[test]
fn doctor_exits_zero_on_fresh_install() {
    let dir = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["doctor"])
        .assert()
        .success();
}

#[test]
fn doctor_json_output_is_parseable_and_lists_paths() {
    let dir = assert_fs::TempDir::new().unwrap();
    let output = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&stdout).expect("doctor --json must be valid JSON");

    assert!(v.get("data_dir").is_some());
    assert!(v.get("events_dir").is_some());
    assert!(v.get("state_dir").is_some());
    assert!(v.get("known_projects").unwrap().is_array());
    assert!(v.get("issues").unwrap().is_array());
}

/// `doctor` with PATH limited to `bin`, so only what the test puts there
/// resolves.
fn doctor_with_path(xdg: &std::path::Path, bin: &std::path::Path, json: bool) -> String {
    let mut args = vec!["doctor"];
    if json {
        args.push("--json");
    }
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .env("PATH", bin)
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).unwrap()
}

#[test]
fn doctor_reports_missing_codex_and_claude_as_information_only() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let empty_bin = assert_fs::TempDir::new().unwrap();

    let v: serde_json::Value =
        serde_json::from_str(&doctor_with_path(xdg.path(), empty_bin.path(), true)).unwrap();
    assert_eq!(v["codex_in_path"], false);
    assert_eq!(v["claude_in_path"], false);
    assert_eq!(v["issues"].as_array().unwrap().len(), 0, "{v}");

    let human = doctor_with_path(xdg.path(), empty_bin.path(), false);
    assert!(human.contains("codex binary"), "{human}");
}

/// The suite must never reach a real model: a test command sees no `claude`
/// or `codex` unless the test installs its own fake on PATH.
#[test]
fn test_commands_see_no_real_claude_or_codex() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["claude_in_path"], false, "{v}");
    assert_eq!(v["codex_in_path"], false, "{v}");
}

#[cfg(unix)]
#[test]
fn doctor_detects_codex_on_path() {
    use std::os::unix::fs::PermissionsExt;

    let xdg = assert_fs::TempDir::new().unwrap();
    let bin = assert_fs::TempDir::new().unwrap();
    let codex = bin.path().join("codex");
    std::fs::write(&codex, "#!/bin/sh\necho codex-cli 9.9.9\n").unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    let v: serde_json::Value =
        serde_json::from_str(&doctor_with_path(xdg.path(), bin.path(), true)).unwrap();
    assert_eq!(v["codex_in_path"], true);
}

#[test]
fn export_sqlite_round_trips_through_pack() {
    // Setup A: write a project + task in xdg_a/proj_a.
    let xdg_a = assert_fs::TempDir::new().unwrap();
    let proj_a = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg_a.path())
            .current_dir(proj_a.path())
            .args(["create", "Round-trip via sqlite export"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg_a.path())
        .current_dir(proj_a.path())
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Adopt sqlite export",
        ])
        .assert()
        .success();

    // Export the SQLite snapshot to a buffer.
    let snapshot = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg_a.path())
        .current_dir(proj_a.path())
        .args(["export", "--format", "sqlite"])
        .output()
        .unwrap()
        .stdout;
    assert!(
        snapshot.starts_with(b"SQLite format 3\0"),
        "magic bytes missing"
    );

    // Setup B: a fresh xdg, no JSONL — only the snapshot in state/.
    let xdg_b = assert_fs::TempDir::new().unwrap();
    // Project hash derives from the proj path; we keep the same path so
    // the hash matches what the snapshot was keyed under.
    let project_hash = {
        let out = Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg_a.path())
            .current_dir(proj_a.path())
            .args(["doctor", "--json"])
            .output()
            .unwrap()
            .stdout;
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        v["state_dir"].as_str().unwrap().to_owned()
    };
    // We can't read the project_hash directly, but state_dir/<hash>.sqlite
    // is the file we're after. Re-derive the destination for xdg_b by
    // running doctor against xdg_b too — same proj path = same hash.
    let _ = project_hash;
    let dest_state_dir = xdg_b.path().join("task-journal").join("state");
    std::fs::create_dir_all(&dest_state_dir).unwrap();
    // Pull the source filename (first .sqlite under xdg_a/task-journal/state).
    let src_state_dir = xdg_a.path().join("task-journal").join("state");
    let src_file = std::fs::read_dir(&src_state_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("sqlite"))
        .expect("source sqlite present");
    let dest_file = dest_state_dir.join(src_file.file_name().unwrap());
    std::fs::write(&dest_file, &snapshot).unwrap();

    // Pack from the new XDG without a JSONL — assemble must read from the
    // snapshot SQLite alone.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg_b.path())
        .current_dir(proj_a.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("Adopt sqlite export"));
}

#[test]
fn export_html_emits_self_contained_document() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "HTML export test"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Adopt Rust",
        ])
        .assert()
        .success();

    let output = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["export", "--format", "html", "--task", &task_id])
        .output()
        .unwrap();
    let html = String::from_utf8(output.stdout).unwrap();

    // Self-contained shape.
    let lower = html.to_lowercase();
    assert!(
        lower.starts_with("<!doctype html>"),
        "html missing doctype: {html}"
    );
    assert!(html.contains("HTML export test"), "task title missing");
    assert!(html.contains("Adopt Rust"), "decision event missing");
    // No external assets — no http/https URL anywhere.
    assert!(!html.contains("http://"), "external http url leaked");
    assert!(!html.contains("https://"), "external https url leaked");
}

/// Append a raw line to the only JSONL event log under `xdg`.
fn append_jsonl_line(xdg: &std::path::Path, line: &str) {
    use std::io::Write;

    let events = xdg.join("task-journal").join("events");
    let log = std::fs::read_dir(&events)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .expect("events log present");
    let mut f = std::fs::OpenOptions::new().append(true).open(log).unwrap();
    writeln!(f, "{line}").unwrap();
}

#[test]
fn export_md_and_html_follow_close_reopen_and_rename_like_the_projection() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Original title"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Closed, then renamed: the projection says closed + new title, while the
    // last event alone (a rename) would read as open with the old title.
    for (etype, text) in [
        (tj_core::event::EventType::Close, "done"),
        (tj_core::event::EventType::Reopen, "one more fix"),
        (tj_core::event::EventType::Close, "done again"),
        (tj_core::event::EventType::Rename, "Renamed title"),
    ] {
        let e = tj_core::event::Event::new(
            task_id.clone(),
            etype,
            tj_core::event::Author::User,
            tj_core::event::Source::Cli,
            text.to_string(),
        );
        append_jsonl_line(xdg.path(), &serde_json::to_string(&e).unwrap());
    }

    let export = |format: &str| {
        let out = Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["export", "--format", format])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };

    let md = export("md");
    assert!(
        md.contains(&format!("## [{task_id}] Renamed title")),
        "md title must follow the rename: {md}"
    );
    assert!(md.contains("**Status**: closed"), "md status: {md}");

    let html = export("html");
    assert!(
        html.contains(&format!("{task_id}</span>Renamed title</h2>")),
        "html title must follow the rename: {html}"
    );
    assert!(html.contains("status: closed"), "html status: {html}");
}

#[test]
fn export_skips_malformed_jsonl_lines_with_a_warning() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Survives a bad line"])
        .assert()
        .success();
    append_jsonl_line(xdg.path(), "{not json");

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["export", "--format", "json"])
        .assert()
        .success()
        .stdout(contains("Survives a bad line"))
        .stderr(contains("skipping malformed JSONL line 2"));
}

#[test]
fn migrate_project_round_trips_data_to_new_path() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj_a = assert_fs::TempDir::new().unwrap();
    let proj_b = assert_fs::TempDir::new().unwrap();
    // Distinct project roots so each hashes to itself, not to a shared ancestor
    // carrying a `.git` (which collapses both to one hash on some hosts, WSL).
    std::fs::create_dir(proj_a.path().join(".git")).unwrap();
    std::fs::create_dir(proj_b.path().join(".git")).unwrap();

    // Create a task with the cwd = proj_a.
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj_a.path())
            .args(["create", "Migration round-trip"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Migrate the data to proj_b.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .args([
            "migrate-project",
            "--from",
            proj_a.path().to_str().unwrap(),
            "--to",
            proj_b.path().to_str().unwrap(),
        ])
        .assert()
        .success();

    // Pack from proj_b finds the same task.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj_b.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("Migration round-trip"));
}

#[test]
fn migrate_project_refuses_overwrite_without_force() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj_a = assert_fs::TempDir::new().unwrap();
    let proj_b = assert_fs::TempDir::new().unwrap();
    // Distinct project roots so each hashes to itself, not a shared `.git`
    // ancestor (which collapses both to one hash on some hosts, e.g. WSL).
    std::fs::create_dir(proj_a.path().join(".git")).unwrap();
    std::fs::create_dir(proj_b.path().join(".git")).unwrap();

    // Both projects have data: create a task in each.
    for proj in [&proj_a, &proj_b] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Conflicting"])
            .assert()
            .success();
    }

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .args([
            "migrate-project",
            "--from",
            proj_a.path().to_str().unwrap(),
            "--to",
            proj_b.path().to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(contains("destination already exists"));
}

/// Two project dirs that each hash to themselves, plus their hashes.
fn two_projects() -> (assert_fs::TempDir, assert_fs::TempDir, String, String) {
    let proj_a = assert_fs::TempDir::new().unwrap();
    let proj_b = assert_fs::TempDir::new().unwrap();
    std::fs::create_dir(proj_a.path().join(".git")).unwrap();
    std::fs::create_dir(proj_b.path().join(".git")).unwrap();
    let from_hash = tj_core::project_hash::from_path(proj_a.path()).unwrap();
    let to_hash = tj_core::project_hash::from_path(proj_b.path()).unwrap();

    (proj_a, proj_b, from_hash, to_hash)
}

fn migrate(xdg: &std::path::Path, from: &std::path::Path, to: &std::path::Path, force: bool) {
    let mut args = vec![
        "migrate-project",
        "--from",
        from.to_str().unwrap(),
        "--to",
        to.to_str().unwrap(),
    ];
    if force {
        args.push("--force");
    }
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .args(args)
        .assert()
        .success();
}

#[test]
fn migrate_project_rekeys_embeddings_and_dream_state() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();
    let state = xdg.path().join("task-journal").join("state");

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj_a.path())
        .args(["create", "Re-key everything"])
        .assert()
        .success();
    {
        let conn = tj_core::db::open(state.join(format!("{from_hash}.sqlite"))).unwrap();
        conn.execute(
            "INSERT INTO dream_state(project_hash, last_dream_at, updated_at) VALUES (?1, 't', 't')",
            [&from_hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO embeddings(event_id, task_id, project_hash, model, dim, vec, created_at)
             VALUES ('e1', 'tj-1', ?1, 'hash', 1, x'00000000', 't')",
            [&from_hash],
        )
        .unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO modules(project_hash, module_id, name, created_at, updated_at)
               VALUES ('{from_hash}', 'stars', 'Stars', 't', 't');
             INSERT INTO task_modules(project_hash, task_id, module_id)
               VALUES ('{from_hash}', 'tj-1', 'stars');
             INSERT INTO module_notes(project_hash, event_id, module_id, task_id, text, at)
               VALUES ('{from_hash}', 'e1', 'stars', 'tj-1', 'x', 't');"
        ))
        .unwrap();
    }

    migrate(xdg.path(), proj_a.path(), proj_b.path(), false);

    let conn = rusqlite::Connection::open(state.join(format!("{to_hash}.sqlite"))).unwrap();
    for table in [
        "dream_state",
        "embeddings",
        "modules",
        "task_modules",
        "module_notes",
    ] {
        let rekeyed: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE project_hash = ?1"),
                [&to_hash],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            rekeyed, 1,
            "{table} row not re-keyed to the new project_hash"
        );
    }
}

#[test]
fn migrate_project_carries_the_chronicle_registry() {
    // The registry lists the worktree journals a home's module history comes
    // from; a moved home must keep it, and a moved member must stay listed.
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();
    let chronicle = xdg.path().join("task-journal").join("chronicle");
    std::fs::create_dir_all(&chronicle).unwrap();
    std::fs::write(
        chronicle.join(format!("{from_hash}.members")),
        "aaaaaaaaaaaaaaaa\n",
    )
    .unwrap();
    std::fs::write(
        chronicle.join("bbbbbbbbbbbbbbbb.members"),
        format!("{from_hash}\n"),
    )
    .unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj_a.path())
        .args(["create", "Move me"])
        .assert()
        .success();

    migrate(xdg.path(), proj_a.path(), proj_b.path(), false);

    assert!(!chronicle.join(format!("{from_hash}.members")).exists());
    assert_eq!(
        std::fs::read_to_string(chronicle.join(format!("{to_hash}.members"))).unwrap(),
        "aaaaaaaaaaaaaaaa\n"
    );
    assert_eq!(
        std::fs::read_to_string(chronicle.join("bbbbbbbbbbbbbbbb.members")).unwrap(),
        format!("{to_hash}\n")
    );
}

#[test]
fn migrate_project_rekeys_only_its_rows_in_global_memory() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj_a.path())
        .args(["create", "Re-key global memory"])
        .assert()
        .success();
    let memory_path = xdg.path().join("task-journal").join("memory.sqlite");
    {
        let global = tj_core::memory::open(&memory_path).unwrap();
        for (event_id, hash) in [("e-mine", from_hash.as_str()), ("e-other", "otherhash")] {
            global
                .execute(
                    "INSERT INTO global_memory(event_id, project_hash, task_id, type, text, model, dim, vec, created_at)
                     VALUES (?1, ?2, 'tj-1', 'decision', 't', 'hash', 1, x'00000000', 't')",
                    [event_id, hash],
                )
                .unwrap();
        }
    }

    migrate(xdg.path(), proj_a.path(), proj_b.path(), false);

    let global = rusqlite::Connection::open(&memory_path).unwrap();
    let hash_of = |event_id: &str| -> String {
        global
            .query_row(
                "SELECT project_hash FROM global_memory WHERE event_id = ?1",
                [event_id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(hash_of("e-mine"), to_hash);
    assert_eq!(hash_of("e-other"), "otherhash");
}

/// A write still sitting in `<hash>.sqlite-wal` (another process holds the
/// DB open, so nothing checkpointed it) must reach the new project, and no
/// sidecar may stay behind under the old hash. Unix-only: Windows refuses to
/// rename a file another handle keeps open.
#[cfg(unix)]
#[test]
fn migrate_project_carries_uncheckpointed_wal_writes() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();
    let state = xdg.path().join("task-journal").join("state");

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj_a.path())
        .args(["create", "WAL survives migration"])
        .assert()
        .success();

    let src = state.join(format!("{from_hash}.sqlite"));
    let holder = tj_core::db::open(&src).unwrap();
    holder
        .execute_batch("PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    holder
        .execute(
            "INSERT INTO dream_state(project_hash, last_dream_at, updated_at) VALUES (?1, 't', 't')",
            [&from_hash],
        )
        .unwrap();
    // Keep the connection open for the rest of the test so its WAL is never
    // checkpointed or deleted on close.
    std::mem::forget(holder);
    let wal = |hash: &str| state.join(format!("{hash}.sqlite-wal"));
    assert!(wal(&from_hash).exists(), "precondition: source WAL present");

    migrate(xdg.path(), proj_a.path(), proj_b.path(), false);

    for suffix in ["-wal", "-shm"] {
        let left = state.join(format!("{from_hash}.sqlite{suffix}"));
        assert!(!left.exists(), "sidecar left behind: {left:?}");
    }
    let conn = rusqlite::Connection::open(state.join(format!("{to_hash}.sqlite"))).unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM dream_state WHERE project_hash = ?1",
            [&to_hash],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 1, "the WAL-only write was lost in migration");
}

// Unix only: the stand-in for a failing move (renaming a directory over a
// file) is refused on Unix but allowed on Windows, where the real failure is a
// sharing violation that a test can't stage portably.
#[cfg(unix)]
#[test]
fn migrate_project_force_keeps_destination_when_the_move_fails() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();
    let events = xdg.path().join("task-journal").join("events");

    // A directory cannot be renamed over a file, so the move must fail.
    std::fs::create_dir_all(events.join(format!("{from_hash}.jsonl"))).unwrap();
    let dst = events.join(format!("{to_hash}.jsonl"));
    std::fs::write(&dst, "destination data\n").unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .args([
            "migrate-project",
            "--from",
            proj_a.path().to_str().unwrap(),
            "--to",
            proj_b.path().to_str().unwrap(),
            "--force",
        ])
        .assert()
        .failure();

    assert_eq!(
        std::fs::read_to_string(&dst).unwrap(),
        "destination data\n",
        "a failed --force move must leave the destination intact"
    );
}

/// The JSONL is the source of truth: `--force` keeps the journal it replaces
/// as `<dst>.jsonl.bak-<timestamp>` and says where it went.
#[test]
fn migrate_project_force_replaces_existing_destination() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, _, to_hash) = two_projects();

    for (proj, title) in [(&proj_a, "Source task"), (&proj_b, "Overwritten task")] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", title])
            .assert()
            .success();
    }

    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .args([
            "migrate-project",
            "--from",
            proj_a.path().to_str().unwrap(),
            "--to",
            proj_b.path().to_str().unwrap(),
            "--force",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj_b.path())
        .args(["events", "list"])
        .assert()
        .success()
        .stdout(contains("Source task").and(contains("Overwritten task").not()));

    let events = xdg.path().join("task-journal").join("events");
    let backup = std::fs::read_dir(&events)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("{to_hash}.jsonl.bak-"))
        })
        .unwrap_or_else(|| panic!("no backup of the replaced journal; stdout: {out}"));
    assert!(std::fs::read_to_string(&backup)
        .unwrap()
        .contains("Overwritten task"));
    assert!(out.contains(&backup.display().to_string()), "{out}");
}

/// A destination WAL left behind by the database `--force` replaces must not
/// be replayed into the one moving in.
#[test]
fn migrate_project_force_drops_the_replaced_databases_wal() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();
    let state = xdg.path().join("task-journal").join("state");

    for (proj, title) in [(&proj_a, "Source task"), (&proj_b, "Overwritten task")] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", title])
            .assert()
            .success();
    }
    drop(tj_core::db::open(state.join(format!("{from_hash}.sqlite"))).unwrap());

    // A crash leftover: the destination's WAL with a write never folded in.
    let dst_db = state.join(format!("{to_hash}.sqlite"));
    let dst_wal = state.join(format!("{to_hash}.sqlite-wal"));
    {
        let conn = tj_core::db::open(&dst_db).unwrap();
        conn.execute_batch("PRAGMA wal_autocheckpoint=0;").unwrap();
        conn.execute(
            "INSERT INTO dream_state(project_hash, last_dream_at, updated_at) VALUES ('stale-wal', 't', 't')",
            [],
        )
        .unwrap();
        let wal = std::fs::read(&dst_wal).unwrap();
        drop(conn);
        std::fs::write(&dst_wal, wal).unwrap();
    }

    migrate(xdg.path(), proj_a.path(), proj_b.path(), true);

    let conn = rusqlite::Connection::open(&dst_db).unwrap();
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(check, "ok");
    let stale: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM dream_state WHERE project_hash = 'stale-wal'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stale, 0, "the replaced database's WAL was replayed");
}

#[test]
fn close_unknown_task_id_returns_error() {
    let dir = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["close", "tj-doesnotexist", "--reason", "shipped"])
        .assert()
        .failure()
        .stderr(contains("task not found: tj-doesnotexist"));
}

#[test]
fn search_all_projects_finds_match_in_other_project_hash() {
    let dir = assert_fs::TempDir::new().unwrap();

    let state = dir.path().join("task-journal").join("state");
    std::fs::create_dir_all(&state).unwrap();

    for hash in ["aaaa1111aaaa1111", "bbbb2222bbbb2222"] {
        let db_path = state.join(format!("{hash}.sqlite"));
        let conn = tj_core::db::open(&db_path).unwrap();
        let mut e = tj_core::event::Event::new(
            format!("tj-{}", &hash[..6]),
            tj_core::event::EventType::Open,
            tj_core::event::Author::User,
            tj_core::event::Source::Cli,
            format!("Marker {hash}"),
        );
        e.meta = serde_json::json!({"title": format!("Title {hash}")});
        tj_core::db::upsert_task_from_event(&conn, &e, hash).unwrap();
        tj_core::db::index_event(&conn, &e).unwrap();
    }

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["search", "Marker", "--all-projects"])
        .assert()
        .success()
        .stdout(contains("aaaa1111").and(contains("bbbb2222")));
}

#[test]
fn all_projects_search_and_rejected_warn_about_unreadable_projects() {
    let dir = assert_fs::TempDir::new().unwrap();
    let state = dir.path().join("task-journal").join("state");
    std::fs::create_dir_all(&state).unwrap();

    let good = "aaaa1111aaaa1111";
    let conn = tj_core::db::open(state.join(format!("{good}.sqlite"))).unwrap();
    let mut e = tj_core::event::Event::new(
        "tj-good1".to_string(),
        tj_core::event::EventType::Open,
        tj_core::event::Author::User,
        tj_core::event::Source::Cli,
        "Marker in a healthy project".to_string(),
    );
    e.meta = serde_json::json!({"title": "Healthy"});
    tj_core::db::upsert_task_from_event(&conn, &e, good).unwrap();
    tj_core::db::index_event(&conn, &e).unwrap();
    drop(conn);
    std::fs::write(state.join("cccc3333cccc3333.sqlite"), b"not a database").unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["search", "Marker", "--all-projects"])
        .assert()
        .success()
        .stdout(contains(good))
        .stderr(contains("warning: skipping project cccc3333cccc3333"));

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["rejected", "Marker", "--all-projects"])
        .assert()
        .success()
        .stderr(contains("warning: skipping project cccc3333cccc3333"));
}

#[test]
fn rejected_warns_about_a_row_it_cannot_read_and_keeps_the_rest() {
    use tj_core::event::{Author, Event, EventType, Source};
    let dir = assert_fs::TempDir::new().unwrap();
    let state = dir.path().join("task-journal").join("state");
    std::fs::create_dir_all(&state).unwrap();
    let hash = "aaaa1111aaaa1111";
    let conn = tj_core::db::open(state.join(format!("{hash}.sqlite"))).unwrap();

    for task_id in ["tj-good1", "tj-bad1"] {
        let mut open = Event::new(
            task_id,
            EventType::Open,
            Author::User,
            Source::Cli,
            "t".into(),
        );
        open.meta = serde_json::json!({"title": task_id});
        let rejection = Event::new(
            task_id,
            EventType::Rejection,
            Author::User,
            Source::Cli,
            format!("Marker rejected in {task_id}"),
        );
        for e in [&open, &rejection] {
            tj_core::db::upsert_task_from_event(&conn, e, hash).unwrap();
            tj_core::db::index_event(&conn, e).unwrap();
        }
    }
    // A BLOB title cannot be read as text, so this task's row fails to map.
    conn.execute(
        "UPDATE tasks SET title = x'00' WHERE task_id = 'tj-bad1'",
        [],
    )
    .unwrap();
    drop(conn);

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["rejected", "Marker", "--all-projects"])
        .assert()
        .success()
        .stdout(contains("tj-good1"))
        .stderr(contains("warning:").and(contains(hash)));
}

#[test]
fn search_command_finds_task_by_event_text() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "OAuth thing"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Adopt Rust + rmcp",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["search", "rmcp"])
        .assert()
        .success()
        .stdout(contains(&task_id));
}

#[test]
fn e2e_create_event_close_pack_search() {
    let dir = assert_fs::TempDir::new().unwrap();
    let env = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path());
        cmd
    };

    let task_id = String::from_utf8(
        env()
            .args(["create", "Build pack assembler"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    env()
        .args([
            "event",
            &task_id,
            "--type",
            "hypothesis",
            "--text",
            "Use SQLite views",
        ])
        .assert()
        .success();
    env()
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Rust + rmcp",
        ])
        .assert()
        .success();
    env()
        .args([
            "event",
            &task_id,
            "--type",
            "rejection",
            "--text",
            "Node loses binary",
        ])
        .assert()
        .success();
    env()
        .args(["close", &task_id, "--reason", "shipped"])
        .assert()
        .success();

    env()
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(
            contains("Build pack assembler")
                .and(contains("Rust + rmcp"))
                .and(contains("Node loses binary"))
                .and(contains("status: closed")),
        );

    env()
        .args(["search", "rmcp"])
        .assert()
        .success()
        .stdout(contains(&task_id));
}

#[test]
fn event_correct_links_to_corrected_event() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Correct me"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    let bad = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args([
                "event",
                &task_id,
                "--type",
                "finding",
                "--text",
                "Migration done (wrong)",
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "event-correct",
            "--corrects",
            &bad,
            "--task",
            &task_id,
            "--text",
            "Migration was NOT done; finding was wrong",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("Migration was NOT done").and(contains("[correction]")));
}
#[test]
fn create_with_goal_renders_in_pack() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Add OAuth", "--goal", "Implement PKCE flow"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "compact"])
        .assert()
        .success()
        .stdout(contains("**Goal**: Implement PKCE flow"));
}

#[test]
fn create_without_goal_renders_not_set_placeholder() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "No goal"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Force goal to populate via the post-hoc command path so the row
    // exists in SQLite (create without --goal skips the SQLite write,
    // and pack needs the row to render). Without setting goal here we
    // still exercise the `(not set)` placeholder path because pack
    // reads via ingest_new_events first.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "compact"])
        .assert()
        .success()
        .stdout(contains("**Goal**: (not set)"));
}

#[test]
fn close_with_outcome_renders_outcome_block() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Ship feature X", "--goal", "deliver X"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "close",
            &task_id,
            "--outcome",
            "Shipped in v0.4.0",
            "--outcome-tag",
            "done",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "compact"])
        .assert()
        .success()
        .stdout(contains("**Outcome** [done]: Shipped in v0.4.0"));
}

#[test]
fn close_records_the_outcome_only_through_the_close_event() {
    let dir = assert_fs::TempDir::new().unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path());
        cmd
    };
    let out = tj()
        .args(["create", "Close me", "--goal", "g"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let task_id = String::from_utf8(out).unwrap().trim().to_string();
    let close = |outcome: &str| {
        let mut cmd = tj();
        cmd.args([
            "close",
            &task_id,
            "--outcome",
            outcome,
            "--outcome-tag",
            "done",
        ]);
        cmd
    };

    // The close append fails: the journal is read-only.
    let journal = std::fs::read_dir(dir.path().join("task-journal").join("events"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let writable = std::fs::metadata(&journal).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&journal, read_only).unwrap();
    close("must not stick").assert().failure();
    std::fs::set_permissions(&journal, writable).unwrap();

    let state = std::fs::read_dir(dir.path().join("task-journal").join("state"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "sqlite"))
        .unwrap();
    let conn = tj_core::db::open(&state).unwrap();
    let meta = tj_core::db::task_metadata(&conn, &task_id)
        .unwrap()
        .unwrap();
    assert_eq!(meta.outcome, None, "failed close left an outcome behind");
    drop(conn);

    // A real close keeps its outcome through a rebuild from the journal.
    close("shipped").assert().success();
    std::fs::remove_dir_all(dir.path().join("task-journal").join("state")).unwrap();
    tj().args(["pack", &task_id])
        .assert()
        .success()
        .stdout(contains("**Outcome** [done]: shipped"));
}

#[test]
fn close_rejects_invalid_outcome_tag() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "T"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["close", &task_id, "--outcome", "ok", "--outcome-tag", "wat"])
        .assert()
        .failure()
        .stderr(contains("invalid --outcome-tag"));
}

#[test]
fn goal_command_updates_existing_task() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Initial title"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["goal", &task_id, "Set after the fact"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "compact"])
        .assert()
        .success()
        .stdout(contains("**Goal**: Set after the fact"));
}

#[test]
fn goal_survives_deleting_the_state_db() {
    let dir = assert_fs::TempDir::new().unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path());
        cmd
    };
    let wipe_state = || {
        let _ = std::fs::remove_dir_all(dir.path().join("task-journal").join("state"));
    };
    let out = tj()
        .args(["create", "Rebuildable", "--goal", "first goal"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let task_id = String::from_utf8(out).unwrap().trim().to_string();

    wipe_state();
    tj().args(["pack", &task_id])
        .assert()
        .success()
        .stdout(contains("**Goal**: first goal"));

    tj().args(["goal", &task_id, "second goal"])
        .assert()
        .success();
    wipe_state();

    tj().args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("**Goal**: second goal"))
        .stdout(contains("amend").not());
    tj().args(["events", "list"])
        .assert()
        .success()
        .stdout(contains("goal: second goal"));
}

#[test]
fn create_back_to_back_yields_distinct_task_ids() {
    let dir = assert_fs::TempDir::new().unwrap();

    let ids: Vec<String> = (0..5)
        .map(|_| {
            let out = Command::cargo_bin("task-journal")
                .unwrap()
                .env("XDG_DATA_HOME", dir.path())
                .args(["create", "Same title"])
                .assert()
                .success()
                .get_output()
                .stdout
                .clone();
            String::from_utf8(out).unwrap().trim().to_string()
        })
        .collect();

    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), 5, "task ids must be unique, got: {ids:?}");
}

#[test]
fn create_writes_open_event_to_jsonl() {
    let dir = assert_fs::TempDir::new().unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "Add OAuth login"])
        .assert()
        .success();

    let events_glob = dir.path().join("task-journal").join("events");
    let mut found_lines = 0;
    for entry in std::fs::read_dir(&events_glob).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            let body = std::fs::read_to_string(&p).unwrap();
            for line in body.lines() {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                if v["type"] == "open" && v["text"].as_str().unwrap_or("").contains("OAuth") {
                    found_lines += 1;
                }
            }
        }
    }
    assert_eq!(found_lines, 1);
}

#[test]
fn events_list_shows_recent_events() {
    let dir = assert_fs::TempDir::new().unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "First task"])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "Second task"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["events", "list", "--limit", "10"])
        .assert()
        .success()
        .stdout(contains("First task").and(contains("Second task")));
}

#[test]
fn events_list_skips_malformed_jsonl_lines_with_a_warning() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Listed despite a bad line"])
        .assert()
        .success();
    append_jsonl_line(xdg.path(), "{not json");

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["events", "list"])
        .assert()
        .success()
        .stdout(contains("Listed despite a bad line"))
        .stderr(contains("skipping malformed JSONL line 2"));
}

#[test]
fn events_list_prints_snake_case_event_types() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Typed listing"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["events", "list"])
        .assert()
        .success()
        .stdout(contains("[open]").and(contains("[Open]").not()));
}

#[test]
fn rebuild_state_creates_sqlite_with_one_task() {
    let dir = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "Build it"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["rebuild-state"])
        .assert()
        .success()
        .stdout(contains("rebuilt"));

    let state_dir = dir.path().join("task-journal").join("state");
    let mut found = 0;
    for entry in std::fs::read_dir(&state_dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) == Some("sqlite") {
            let conn = rusqlite::Connection::open(&p).unwrap();
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1);
            found += 1;
        }
    }
    assert_eq!(found, 1);
}

#[test]
fn help_lists_subcommands() {
    Command::cargo_bin("task-journal")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(contains("create"))
        .stdout(contains("events"))
        .stdout(contains("rebuild-state"));
}

#[test]
fn reopen_command_flips_status_back_to_open() {
    // v0.5.0 Phase C: a closed task can be revived via `reopen`. The
    // [reopen] event itself triggers the status flip (db lifecycle).
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Reopen target"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["close", &task_id, "--reason", "first close"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("[status: closed]"));

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["reopen", &task_id, "--reason", "regression came back"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("[status: open]"));
}

#[test]
fn pack_renders_artifacts_block_from_event_text() {
    // v0.5.0 Phase B: artifacts (commits, PRs, issues) auto-extracted
    // from event text appear in pack as **Artifacts** block.
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "FIN-868 host"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "fixed in abc1234 — see https://github.com/Digital-Threads/Task-Journal/pull/42 — references FIN-868",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("**Artifacts**:"))
        .stdout(contains("commits: abc1234"))
        .stdout(contains(
            "PRs: https://github.com/Digital-Threads/Task-Journal/pull/42",
        ))
        .stdout(contains("issues: FIN-868"));
}

#[test]
fn reclassify_backfills_artifacts_for_existing_events() {
    // After upgrade from v0.4.x, old events have NULL artifacts. The
    // `reclassify` command must walk the event_index and re-extract.
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Backfill host"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "event",
            &task_id,
            "--type",
            "evidence",
            "--text",
            "verified at commit deadbeef99",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["reclassify", &task_id])
        .assert()
        .success()
        .stdout(contains("reclassified"));

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("commits: deadbeef99"));
}

// ---------------- v0.6.2 async classifier tests ----------------

// ---------------- pending/ is global: every consumer is project-scoped ----------------

// =====================================================================
// =====================================================================

#[test]
fn rejected_command_finds_rejection_events_by_topic() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["create", "Add OAuth login"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Two rejections + one decision → topic search must surface only
    // the matching rejection.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "rejection",
            "--text",
            "Implicit grant deprecated by RFC 9700",
        ])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "rejection",
            "--text",
            "Symmetric session keys leak across browser tabs",
        ])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Use authorization code with PKCE per RFC 9700",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["rejected", "implicit"])
        .assert()
        .success()
        .stdout(
            contains(&task_id)
                .and(contains("Implicit grant"))
                .and(contains("Add OAuth login"))
                .and(contains("Symmetric session keys").not()),
        );
}

#[test]
fn export_pr_renders_summary_changes_rejections_verification_affected() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["create", "Export PR test", "--goal", "Wire OAuth via PKCE"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Adopt PKCE flow in src/auth/oauth.rs",
        ])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "rejection",
            "--text",
            "Implicit grant deprecated",
        ])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "evidence",
            "--text",
            "Test suite green: 142 passed",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["export-pr", &task_id])
        .assert()
        .success()
        .stdout(
            contains("## Summary")
                .and(contains("Wire OAuth via PKCE"))
                .and(contains("## Changes"))
                .and(contains("Adopt PKCE flow"))
                .and(contains("## Why this approach (vs alternatives)"))
                .and(contains("Implicit grant deprecated"))
                .and(contains("## Verification"))
                .and(contains("Test suite green"))
                .and(contains("## Affected"))
                .and(contains("src/auth/oauth.rs")),
        );
}

#[test]
fn export_pr_omits_optional_sections_when_no_data() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["create", "Bare task"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["export-pr", &task_id])
        .assert()
        .success()
        .stdout(
            contains("## Summary")
                .and(contains("## Changes"))
                .and(contains("## Why this approach").not())
                .and(contains("## Verification").not())
                .and(contains("## Affected").not()),
        );
}

/// Run `task-journal <args>` in `workdir` under `xdg` and return trimmed stdout.
fn tj_stdout(xdg: &std::path::Path, workdir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .current_dir(workdir)
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).unwrap().trim().to_string()
}

#[test]
fn export_pr_leaves_out_corrected_events() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();
    let xdg = dir.path();

    let task = tj_stdout(xdg, &workdir, &["create", "Corrected PR", "--goal", "g"]);
    for (ty, text) in [
        ("decision", "Wrong decision: use Mongo"),
        ("rejection", "Wrong rejection: SQLite too slow"),
        ("evidence", "Wrong evidence: bench 5ms"),
    ] {
        let id = tj_stdout(
            xdg,
            &workdir,
            &["event", &task, "--type", ty, "--text", text],
        );
        tj_stdout(
            xdg,
            &workdir,
            &[
                "event-correct",
                "--corrects",
                &id,
                "--task",
                &task,
                "--text",
                "That was a mistake",
            ],
        );
    }
    tj_stdout(
        xdg,
        &workdir,
        &["event", &task, "--type", "decision", "--text", "Use SQLite"],
    );

    let pr = tj_stdout(xdg, &workdir, &["export-pr", &task]);
    assert!(!pr.contains("Wrong "), "{pr}");
    assert!(pr.contains("- Use SQLite"), "{pr}");
}

#[test]
fn export_pr_lists_the_same_decisions_and_rejections_as_the_pack() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();
    let xdg = dir.path();

    let task = tj_stdout(xdg, &workdir, &["create", "Same selection", "--goal", "g"]);
    let event = |ty: &str, text: &str| {
        tj_stdout(
            xdg,
            &workdir,
            &["event", &task, "--type", ty, "--text", text],
        )
    };
    let ts = event("decision", "Adopt TypeScript");
    tj_stdout(
        xdg,
        &workdir,
        &[
            "event",
            &task,
            "--type",
            "supersede",
            "--text",
            "TS replaced",
            "--supersedes",
            &ts,
        ],
    );
    event("decision", "Adopt Rust");
    event("decision", "Adopt Rust");
    // Classifier guesses, not yet confirmed.
    for (ty, text) in [
        (tj_core::event::EventType::Decision, "Maybe cache packs"),
        (tj_core::event::EventType::Rejection, "Maybe drop Postgres"),
    ] {
        let mut e = tj_core::event::Event::new(
            task.clone(),
            ty,
            tj_core::event::Author::Classifier,
            tj_core::event::Source::Hook,
            text.to_string(),
        );
        e.status = tj_core::event::EventStatus::Suggested;
        append_jsonl_line(xdg, &serde_json::to_string(&e).unwrap());
    }

    let pr = tj_stdout(xdg, &workdir, &["export-pr", &task]);
    let changes = pr.split("## ").find(|s| s.starts_with("Changes")).unwrap();
    assert!(!changes.contains("Adopt TypeScript"), "{pr}");
    assert_eq!(changes.matches("Adopt Rust").count(), 1, "{pr}");
    assert!(
        changes.contains("- Maybe cache packs _(unconfirmed)_\n"),
        "{pr}"
    );
    assert!(pr.contains("- Maybe drop Postgres _(unconfirmed)_"), "{pr}");
}

#[test]
fn export_pr_unknown_task_id_exits_one_with_stderr_message() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();
    // Pre-create a task so the project state exists at all (otherwise
    // task_artifacts can't even open the DB).
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["create", "Sentinel"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["export-pr", "tj-zzzz"])
        .assert()
        .failure()
        .stderr(contains("task not found: tj-zzzz"));
}

// ---------------------------------------------------------------------------
// v0.10.3 — search/pack quality fixes (user feedback)
// ---------------------------------------------------------------------------

#[test]
fn search_does_not_crash_on_hyphenated_identifier() {
    // B1 regression: `task_search "OPS-306"` used to crash with
    // `no such column: 306` because FTS5 parsed `-` as column-prefix.
    // sanitize_query wraps the query in phrase quotes so it now runs.
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "create",
            "Ticket OPS-306 fix",
            "--goal",
            "Resolve OPS-306 customer report",
        ])
        .assert()
        .success();

    // Bare FTS5 search would have raised "no such column: 306".
    // Verify the call exits 0 and prints at least one task_id line.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["search", "OPS-306"])
        .assert()
        .success()
        .stdout(contains("tj-"));
}

#[test]
fn search_with_an_empty_query_lists_tasks_newest_first() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path()).current_dir(&workdir);
        cmd
    };
    let create = |title: &str| {
        let out = tj().args(["create", title]).assert().success();
        String::from_utf8(out.get_output().stdout.clone())
            .unwrap()
            .trim()
            .to_string()
    };
    let search = |args: &[&str]| {
        let out = tj().arg("search").args(args).assert().success();
        String::from_utf8(out.get_output().stdout.clone())
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };

    let older = create("Older task");
    let newer = create("Newer task");
    assert_eq!(search(&[""]), [newer.clone(), older.clone()]);

    tj().args(["event", &older, "--type", "decision", "--text", "Pick X"])
        .assert()
        .success();
    assert_eq!(search(&["   "]), [older.clone(), newer.clone()]);
    assert_eq!(search(&["", "--type", "decision"]), [older.as_str()]);
    assert_eq!(search(&["", "--limit", "1"]), [older]);
}

#[test]
fn search_in_a_project_without_a_journal_creates_no_state_db() {
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    for query in ["", "anything"] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["search", query])
            .assert()
            .success()
            .stdout("");
    }

    let state = dir.path().join("task-journal").join("state");
    let created: Vec<_> = std::fs::read_dir(&state)
        .map(|rd| rd.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default();
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn search_does_not_crash_on_slash_or_colon() {
    // Same B1 family — paths and `ttl:30s`-style tokens used to crash.
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "create",
            "Touch src/main.rs and configure ttl:30s",
            "--goal",
            "src/main.rs hot path with ttl:30s cache",
        ])
        .assert()
        .success();

    for q in &["src/main.rs", "ttl:30s", "foo*bar", "func()"] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["search", q])
            .assert()
            .success();
    }
}

#[test]
fn search_falls_back_to_like_when_fts_token_split_misses() {
    // B2: `bulk-repack` ends up tokenized as `bulk` + `repack`.
    // A user query `bulk repack` SHOULD match via the default FTS5
    // AND-tokens semantics (passes through sanitize_query unchanged).
    // But a query `bulk-repack` (with hyphen) is phrase-quoted; if
    // the source text only has one of the variants and the FTS phrase
    // returns nothing, the LIKE fallback recovers the hit.
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["create", "task title"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "do the bulk-repack on next push",
        ])
        .assert()
        .success();

    // Phrase-quoted "bulk-repack" — FTS5 phrase will not match unless
    // tokenizer emits adjacent `bulk` + `repack`. LIKE fallback rescues.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["search", "bulk-repack"])
        .assert()
        .success()
        .stdout(contains(&task_id));
}

#[test]
fn search_filters_by_event_type() {
    // B4: --type lets the agent target one event class.
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["create", "feature work"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "switching to plan X",
        ])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "rejection",
            "--text",
            "switching off plan Y",
        ])
        .assert()
        .success();

    // --type=decision must hit
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["search", "switching", "--type", "decision"])
        .assert()
        .success()
        .stdout(contains(&task_id));
    // --type=evidence (no matching event) must succeed with no hits
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["search", "switching", "--type", "evidence"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains(&task_id),
        "evidence filter must not return decision/rejection rows"
    );
}

#[test]
fn pack_full_keeps_newest_decision_when_budget_tight() {
    // B3: the user's complaint was that the LATEST (most-important)
    // decision was the one cut by FULL_BUDGET. Render order is now
    // newest-first, so a small pack truncated at the end keeps the
    // newest decision on top.
    let dir = assert_fs::TempDir::new().unwrap();
    let workdir = dir.path().join("proj");
    std::fs::create_dir_all(&workdir).unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args(["create", "decision ordering test"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Append decisions oldest → newest. The LAST one must be the one
    // that survives truncation.
    for i in 0..3 {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args([
                "event",
                &task_id,
                "--type",
                "decision",
                "--text",
                &format!("decision number {i}"),
            ])
            .assert()
            .success();
    }
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "FINAL_SUMMARY_MARKER_v0_10_3",
        ])
        .assert()
        .success();

    let pack = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["pack", &task_id, "--mode", "full"])
        .output()
        .unwrap();
    assert!(pack.status.success(), "pack must succeed");
    let body = String::from_utf8_lossy(&pack.stdout);
    let idx_final = body.find("FINAL_SUMMARY_MARKER_v0_10_3");
    let idx_zero = body.find("decision number 0");
    assert!(
        idx_final.is_some(),
        "newest decision must appear in pack output"
    );
    if let (Some(a), Some(b)) = (idx_final, idx_zero) {
        assert!(
            a < b,
            "newest decision must render BEFORE the oldest one (newest-first ordering)"
        );
    }
}

/// Read the single events JSONL file under <xdg>/task-journal/events.
fn read_events_jsonl(xdg: &std::path::Path) -> String {
    let events_dir = xdg.join("task-journal").join("events");
    let entry = std::fs::read_dir(&events_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .find(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .expect("an events jsonl file");
    std::fs::read_to_string(entry.path()).unwrap()
}

#[test]
fn create_with_parent_sets_parent_id() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    // Parent task.
    let parent_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Parent"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Child with --parent.
    let child_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Child", "--parent", &parent_id])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // The child's open event in the JSONL carries meta.parent_id == parent.
    let jsonl = read_events_jsonl(xdg.path());
    let child_open = jsonl
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v.get("task_id").and_then(|x| x.as_str()) == Some(&child_id))
        .expect("child open event");
    assert_eq!(
        child_open["meta"]["parent_id"].as_str(),
        Some(parent_id.as_str())
    );
}

#[test]
fn create_with_missing_parent_is_rejected() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Child", "--parent", "tj-nope"])
        .assert()
        .failure();
}

#[test]
fn list_tree_indents_children_under_parents() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let parent_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "ParentTask"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "ChildTask", "--parent", &parent_id])
        .assert()
        .success();

    let out = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["list", "--tree"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();

    let parent_line = out
        .lines()
        .position(|l| l.contains("ParentTask"))
        .expect("parent line present");
    let child_idx = out
        .lines()
        .position(|l| l.contains("ChildTask"))
        .expect("child line present");
    // Child appears after the parent and is indented.
    assert!(child_idx > parent_line, "child must come after parent");
    let child_line = out.lines().nth(child_idx).unwrap();
    assert!(
        child_line.starts_with(char::is_whitespace),
        "child line must be indented, got: {child_line:?}"
    );
}

// --- Push-recall (claude-memory-60m / 7km) -----------------------------

/// Recursively collect file names under `dir` that match a predicate.
/// Used to locate the sandboxed Claude-memory file without reconstructing
/// the exact `encode_project_path` transform of the test's cwd.
fn find_files_recursive(
    dir: &std::path::Path,
    pred: &dyn Fn(&str) -> bool,
) -> Vec<std::path::PathBuf> {
    let mut hits = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                hits.extend(find_files_recursive(&path, pred));
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if pred(name) {
                    hits.push(path.clone());
                }
            }
        }
    }
    hits
}

#[test]
fn export_memory_dry_run_prints_path_and_content_no_write() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let claude = assert_fs::TempDir::new().unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Ship X", "--goal", "Ship X"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args([
            "close",
            &task_id,
            "--outcome",
            "done",
            "--outcome-tag",
            "done",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("CLAUDE_CONFIG_DIR", claude.path())
        .current_dir(proj.path())
        .args(["export-memory", "--task", &task_id, "--dry-run"])
        .assert()
        .success()
        // Separator-agnostic: Windows prints `memory\tj-...` not `memory/tj-...`.
        .stdout(contains(format!("tj-{task_id}-ship-x.md")))
        .stdout(contains("memory"))
        .stdout(contains("name: ship-x"));

    // Nothing written under the sandboxed Claude config dir.
    let written = find_files_recursive(claude.path(), &|n| {
        n.starts_with("tj-") && n.ends_with(".md")
    });
    assert!(written.is_empty(), "dry-run must not write: {written:?}");
}

#[test]
fn export_memory_writes_one_idempotent_file() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let claude = assert_fs::TempDir::new().unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Ship X", "--goal", "Ship X"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args([
            "close",
            &task_id,
            "--outcome",
            "done",
            "--outcome-tag",
            "done",
        ])
        .assert()
        .success();

    for _ in 0..2 {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .env("CLAUDE_CONFIG_DIR", claude.path())
            .current_dir(proj.path())
            .args(["export-memory", "--task", &task_id])
            .assert()
            .success();
    }

    let prefix = format!("tj-{task_id}-");
    let files = find_files_recursive(claude.path(), &|n| {
        n.starts_with(&prefix) && n.ends_with(".md")
    });
    assert_eq!(files.len(), 1, "exactly one idempotent file: {files:?}");

    let body = std::fs::read_to_string(&files[0]).unwrap();
    assert!(body.starts_with("---\n"), "frontmatter fence: {body}");
    assert!(body.contains("type: project"), "metadata type: {body}");
}

#[test]
fn export_memory_all_closed_skips_open() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let claude = assert_fs::TempDir::new().unwrap();

    let task_a = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Closed A", "--goal", "A"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args([
            "close",
            &task_a,
            "--outcome",
            "done",
            "--outcome-tag",
            "done",
        ])
        .assert()
        .success();

    let task_b = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .current_dir(proj.path())
            .args(["create", "Open B", "--goal", "B"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("CLAUDE_CONFIG_DIR", claude.path())
        .current_dir(proj.path())
        .args(["export-memory", "--all-closed"])
        .assert()
        .success();

    let for_a = find_files_recursive(claude.path(), &|n| n.starts_with(&format!("tj-{task_a}-")));
    let for_b = find_files_recursive(claude.path(), &|n| n.starts_with(&format!("tj-{task_b}-")));
    assert_eq!(for_a.len(), 1, "closed task A exported: {for_a:?}");
    assert!(for_b.is_empty(), "open task B must be skipped: {for_b:?}");
}

#[test]
fn export_memory_missing_task_exits_1() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let claude = assert_fs::TempDir::new().unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("CLAUDE_CONFIG_DIR", claude.path())
        .current_dir(proj.path())
        .args(["export-memory", "--task", "tj-nope"])
        .assert()
        .failure()
        .code(1)
        .stderr(contains("task not found"));
}

#[test]
fn embed_backfill_vectorises_events_then_idempotent() {
    // Pillar A / Phase 0: `embed --backfill` computes a vector per event using
    // the dependency-free hash embedder and stores it; a second run finds
    // nothing new. Fully offline — no model, no network.
    let dir = assert_fs::TempDir::new().unwrap();

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Implement semantic memory retrieval"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "event",
            &task_id,
            "--type",
            "decision",
            "--text",
            "Use model2vec static embeddings for offline semantic recall.",
        ])
        .assert()
        .success();

    // First backfill: embeds the open + decision events. TJ_EMBED=hash forces
    // the deterministic lexical embedder so the assertion is model-independent.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .env("TJ_EMBED", "hash")
        .args(["embed", "--backfill"])
        .assert()
        .success()
        .stdout(contains("hash-v1"))
        .stdout(contains("embedded 2"));

    // Second run without --backfill: nothing new to embed.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .env("TJ_EMBED", "hash")
        .args(["embed"])
        .assert()
        .success()
        .stdout(contains("embedded 0"));
}

#[test]
fn ask_ranks_semantically_relevant_event_first() {
    // Pillar A / Phase 1: `ask` embeds the query and returns events by meaning.
    // The query's terms overlap one event strongly and the others not at all,
    // so vector ranking must surface it first. (The hash embedder is lexical;
    // true paraphrase/morphology robustness is the model2vec backend's job.)
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Payments hardening"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    for (ty, text) in [
        (
            "decision",
            "Route refunds through the idempotent payment ledger to stop double writes.",
        ),
        (
            "finding",
            "The frontend button hover color is wrong in dark mode.",
        ),
        (
            "finding",
            "Added a composite index on users email and tenant for lookup speed.",
        ),
    ] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["event", &task_id, "--type", ty, "--text", text])
            .assert()
            .success();
    }

    let out = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .env("TJ_EMBED", "hash")
            .args(["ask", "idempotent refunds ledger double writes", "--k", "3"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();

    let first = out.lines().next().unwrap_or("");
    assert!(
        first.contains("refund") || first.contains("ledger"),
        "top hit must be the refund decision; got first line: {first:?}\nfull:\n{out}"
    );
}

#[test]
#[ignore = "downloads the model2vec model from HuggingFace; run manually with --ignored"]
fn ask_with_model2vec_handles_paraphrase() {
    // True semantic recall: a paraphrase that shares NO exact term with the
    // target event must still rank it first. The lexical hash embedder fails
    // this; the model2vec backend (default) passes. Needs network on first run.
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Payments hardening"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    for (ty, text) in [
        (
            "decision",
            "Route refunds through the idempotent payment ledger to stop double writes.",
        ),
        (
            "finding",
            "The frontend button hover color is wrong in dark mode.",
        ),
        (
            "finding",
            "Added a composite index on users email and tenant for lookup speed.",
        ),
    ] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["event", &task_id, "--type", ty, "--text", text])
            .assert()
            .success();
    }

    // "duplicate refund payments" shares no exact token with the ledger event.
    let out = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["ask", "duplicate refund payments", "--k", "3"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();
    let first = out.lines().next().unwrap_or("");
    assert!(
        first.contains("refund") || first.contains("ledger"),
        "model2vec must rank the refund decision first for a paraphrase; got: {first:?}"
    );
}

#[test]
fn consolidate_writes_facts_to_conventions_task_and_dedups() {
    // Pillar C: `consolidate` distils decisions into durable facts via one
    // (mocked) Haiku call and stores them in a per-project conventions task.
    // Re-running de-dups. TJ_CONSOLIDATE_BASE_URL points at the mock; TJ_EMBED
    // forces the deterministic embedder.
    let mut server = mockito::Server::new();
    let mock = server
        .mock("POST", "/v1/messages")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "id": "m", "type": "message", "role": "assistant",
                "content": [{"type": "text",
                    "text": "[semantic] Refunds always route through the idempotent ledger\n[procedural] PR into main, squash-merge"}]
            })
            .to_string(),
        )
        .expect_at_least(1)
        .create();

    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let tid = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", xdg.path())
            .args(["create", "Payments"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", xdg.path())
        .args([
            "event",
            &tid,
            "--type",
            "decision",
            "--text",
            "chose the idempotent ledger for refunds",
        ])
        .assert()
        .success();

    let run = || {
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", xdg.path())
            .env("TJ_BACKEND", "anthropic")
            .env("ANTHROPIC_API_KEY", "test-key")
            .env("TJ_CONSOLIDATE_BASE_URL", server.url())
            .env("TJ_EMBED", "hash")
            .args(["consolidate"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };

    let first = String::from_utf8(run()).unwrap();
    assert!(
        first.contains("consolidated 2 new fact(s)"),
        "first run must store 2 facts; got: {first:?}"
    );
    // Second run: same facts already present -> de-duped to 0.
    let second = String::from_utf8(run()).unwrap();
    assert!(
        second.contains("consolidated 0 new fact(s)"),
        "second run must de-dup; got: {second:?}"
    );
    mock.assert();

    // --write-claude-md promotes the conventions into a managed CLAUDE.md block.
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", xdg.path())
        .env("TJ_BACKEND", "anthropic")
        .env("ANTHROPIC_API_KEY", "test-key")
        .env("TJ_CONSOLIDATE_BASE_URL", server.url())
        .env("TJ_EMBED", "hash")
        .args(["consolidate", "--write-claude-md"])
        .assert()
        .success();
    let claude_md = std::fs::read_to_string(proj.path().join("CLAUDE.md")).unwrap();
    assert!(
        claude_md.contains("task-journal:conventions:start")
            && claude_md.contains("idempotent ledger"),
        "CLAUDE.md must hold the managed conventions block; got: {claude_md}"
    );
}

#[test]
fn consolidate_skips_without_api_key_and_spends_nothing() {
    // Safety: with no ANTHROPIC_API_KEY, consolidate makes no call and creates
    // no facts — it can never spend automatically.
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let tid = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", xdg.path())
            .args(["create", "Scheduler"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", xdg.path())
        .args([
            "event",
            &tid,
            "--type",
            "decision",
            "--text",
            "use postgres advisory locks for cron",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", xdg.path())
        .env_remove("ANTHROPIC_API_KEY")
        // Force the no-backend path so the test is deterministic even where
        // `claude` is on PATH (which would otherwise be tried).
        .env("TJ_CONSOLIDATE_BACKEND", "none")
        .args(["consolidate"])
        .assert()
        .success()
        .stdout(contains("skipped"));
}

#[test]
fn capture_status_reports_current_state() {
    // `capture status` reports ON/OFF without changing anything.
    let dir = assert_fs::TempDir::new().unwrap();

    // Fresh install → ON.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["capture", "status"])
        .assert()
        .success()
        .stdout(contains("ON"));

    // After `off` → OFF, and status must not flip it back.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["capture", "off"])
        .assert()
        .success();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["capture", "status"])
        .assert()
        .success()
        .stdout(contains("OFF"));
}

#[test]
fn complete_command_runs_and_skips_cleanly_without_sessions() {
    // `complete <id> --dry-run` reports scope without calling the model or
    // writing anything. With no Claude Code sessions it shows 0 to enrich.
    let dir = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Finalize me", "--goal", "ship it"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["complete", &task_id, "--dry-run"])
        .assert()
        .success()
        .stdout(contains("complete (dry-run)"))
        .stdout(contains("session(s) to enrich"));
}

#[test]
fn complete_enrich_without_claude_code_sessions_says_codex_is_not_read() {
    // A Codex-only project has no `~/.claude/projects/<path>` dir: --enrich
    // must say why it read nothing. `anthropic` without a key = no backend,
    // so no model is ever called.
    let dir = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let claude = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Enrich me", "--goal", "g"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    for args in [
        vec!["complete", task_id.as_str(), "--enrich"],
        vec!["complete", "--enrich", "--yes"],
    ] {
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", dir.path())
            .env("CLAUDE_CONFIG_DIR", claude.path())
            .env_remove("ANTHROPIC_API_KEY")
            .args(args)
            .args(["--backend", "anthropic"])
            .assert()
            .success()
            .stderr(contains("Claude Code").and(contains("Codex")));
    }
}

#[test]
fn complete_unknown_task_errors() {
    // A non-existent id is a hard error, not a silent no-op.
    let dir = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["complete", "tj-nope", "--dry-run"])
        .assert()
        .failure()
        .stderr(contains("task not found"));
}

#[test]
fn complete_batch_refuses_without_tty_or_yes() {
    // No id = batch. Non-interactive stdin (test harness) without --yes must
    // refuse rather than mass-close tasks unattended.
    let dir = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "Batch me", "--goal", "g"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["complete"])
        .assert()
        .failure()
        .stderr(contains("interactive terminal"));
}

#[test]
fn complete_batch_dry_run_lists_open_tasks() {
    // Batch dry-run lists open tasks and reports per-task scope, no prompts.
    let dir = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "Listed task", "--goal", "g"])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["complete", "--dry-run"])
        .assert()
        .success()
        .stdout(contains("Open tasks ("))
        .stdout(contains("Listed task"));
}

/// End-to-end finalize through the real claude-p backend path, with a fake
/// `claude` on PATH returning a canned judgment. Proves the wiring: junk
/// title → Rename, done verdict → Close with a persisted outcome. Unix-only
/// (shell-script stub); the logic itself is covered cross-platform by the
/// finalize.rs unit tests. Default mode (judge-only, no `--enrich`).
#[cfg(unix)]
#[test]
fn complete_retitles_and_closes_via_fake_backend() {
    use std::os::unix::fs::PermissionsExt;

    let dir = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let bindir = assert_fs::TempDir::new().unwrap();

    // The judgment the fake model "returns" — wrapped in claude's JSON envelope
    // whose `result` field is the finalize JSON string.
    let envelope = serde_json::json!({
        "is_error": false,
        "usage": {"input_tokens": 1200, "output_tokens": 300},
        "total_cost_usd": 0.0012,
        "result": serde_json::json!({
            "retitle": true,
            "title": "Voucher refund: paid 100% but got 50%",
            "done": true,
            "outcome_tag": "done",
            "outcome": "Refunded the missing half to the customer.",
            "reason": "Fix shipped and verified."
        }).to_string()
    })
    .to_string();
    let resp_path = bindir.path().join("resp.json");
    std::fs::write(&resp_path, &envelope).unwrap();

    // Fake `claude`: answer --version, drain stdin, print the envelope.
    let claude = bindir.path().join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo fake; exit 0; fi\ncat >/dev/null\ncat {}\n",
            resp_path.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!(
        "{}:{}",
        bindir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .current_dir(proj.path())
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "#: 5"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    // Default mode (judge-only): exercise judge → retitle → close.
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .env("PATH", &path_env)
        .env_remove("ANTHROPIC_API_KEY")
        .args(["complete", &task_id])
        .assert()
        .success()
        .stdout(contains("cost $0.0012"))
        .stdout(contains("retitled"))
        .stdout(contains("closed"));

    // The task now carries the human title, closed status, and the outcome.
    Command::cargo_bin("task-journal")
        .unwrap()
        .current_dir(proj.path())
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("Voucher refund: paid 100% but got 50%"))
        .stdout(contains("status: closed"))
        .stdout(contains("Refunded the missing half"));
}

#[test]
fn close_harvests_git_commit_and_branch_into_pack() {
    use std::process::Command as PCommand;
    let dir = assert_fs::TempDir::new().unwrap();
    let proj = dir.path().join("repo");
    std::fs::create_dir_all(&proj).unwrap();

    // Minimal git repo on a named branch with one commit.
    let git = |args: &[&str]| {
        PCommand::new("git")
            .current_dir(&proj)
            .args(args)
            .output()
            .unwrap();
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "t@t.io"]);
    git(&["config", "user.name", "T"]);
    git(&["checkout", "-q", "-b", "feat/harvest-me"]);
    std::fs::write(proj.join("f.txt"), "hi").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);

    // Create + close a task from inside the repo.
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&proj)
            .args(["create", "Harvest test"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&proj)
        .args(["close", &task_id, "--reason", "done"])
        .assert()
        .success();

    // The pack's Artifacts carries the branch (deterministic git harvest).
    // gh may be absent/unauthed in CI, so we don't assert the PR url.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&proj)
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("feat/harvest-me"));
}

#[test]
fn artifact_add_renders_clickable_link_in_pack() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Card test"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args([
            "artifact-add",
            &task_id,
            "--kind",
            "doc",
            "--url",
            "https://example.com/spec.md",
            "--label",
            "Design spec",
        ])
        .assert()
        .success();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["pack", &task_id, "--mode", "full"])
        .assert()
        .success()
        .stdout(contains("[Design spec](https://example.com/spec.md) (doc)"));
}

#[test]
fn state_reports_the_sessions_own_task_as_json() {
    let dir = assert_fs::TempDir::new().unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path());
        cmd
    };
    let state = |session: &str| -> serde_json::Value {
        let out = tj()
            .args(["state", "--session", session])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    };

    let empty = state("s1");
    assert_eq!(empty["schema"], "tj-state/1");
    assert!(empty["active"].is_null());
    assert!(
        !dir.path().join("task-journal").join("state").exists(),
        "no journal yet, so no state DB either"
    );

    let out = tj()
        .args(["create", "Fix refresh", "--goal", "Stop dropping the token"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let task_id = String::from_utf8(out).unwrap().trim().to_string();
    tj().args([
        "event",
        &task_id,
        "--type",
        "decision",
        "--text",
        "Use <= on expiry",
        "--session",
        "s1",
    ])
    .assert()
    .success();

    let mine = state("s1");
    assert_eq!(mine["active"]["task_id"], task_id.as_str());
    assert_eq!(mine["active"]["goal"], "Stop dropping the token");
    assert_eq!(mine["active"]["counts"]["decision"], 1);
    assert_eq!(mine["active"]["recent"][0]["text"], "Use <= on expiry");
    assert_eq!(mine["open_tasks"], 1);

    let other = state("s2");
    assert!(
        other["active"].is_null(),
        "another session must not inherit the task"
    );
    assert_eq!(other["open_tasks"], 1);
}

#[test]
fn event_on_an_unknown_task_fails_and_writes_nothing() {
    let dir = assert_fs::TempDir::new().unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path());
        cmd
    };
    tj().args(["create", "Real task"]).assert().success();
    let events_dir = dir.path().join("task-journal").join("events");
    let journal = std::fs::read_dir(&events_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before = std::fs::read_to_string(&journal).unwrap();

    tj().args(["event", "tj-typo", "--type", "decision", "--text", "x"])
        .assert()
        .failure()
        .stderr(contains("task not found: tj-typo"));

    assert_eq!(std::fs::read_to_string(&journal).unwrap(), before);
}

/// A `module` line (the project chronicle) describes the project's map, not a
/// task: task views and every export format skip it.
#[test]
fn module_lines_stay_out_of_task_views_and_exports() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let tj = || {
        let mut c = Command::cargo_bin("task-journal").unwrap();
        c.env("XDG_DATA_HOME", xdg.path()).current_dir(proj.path());
        c
    };
    tj().args(["create", "T"]).assert().success();

    let log = std::fs::read_dir(xdg.path().join("task-journal/events"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .unwrap();
    let mut e = tj_core::event::Event::new(
        "mod:stars",
        tj_core::event::EventType::Module,
        tj_core::event::Author::Agent,
        tj_core::event::Source::Chat,
        "Stars".into(),
    );
    e.meta = serde_json::json!({"module_id": "stars", "name": "Stars"});
    tj_core::storage::JsonlWriter::open(&log)
        .unwrap()
        .append(&e)
        .unwrap();

    tj().args(["events", "list"])
        .assert()
        .success()
        .stdout(contains("[module]").not());
    for format in ["md", "html"] {
        tj().args(["export", "--format", format])
            .assert()
            .success()
            .stdout(contains("mod:stars").not());
    }
    // JSON export too: consumers group it by task id, and a module line
    // would turn into a phantom task. The JSONL is the full copy.
    tj().args(["export", "--format", "json"])
        .assert()
        .success()
        .stdout(contains("mod:stars").not());
}

/// A `task-journal` command run in its own data home and project dir.
fn chronicle_cli<'a>(
    xdg: &'a assert_fs::TempDir,
    proj: &'a assert_fs::TempDir,
) -> impl Fn() -> assert_cmd::Command + 'a {
    move || {
        let mut c = Command::cargo_bin("task-journal").unwrap();
        c.env("XDG_DATA_HOME", xdg.path()).current_dir(proj.path());
        c
    }
}

fn stdout_of(mut cmd: assert_cmd::Command) -> String {
    String::from_utf8(cmd.assert().success().get_output().stdout.clone())
        .unwrap()
        .trim()
        .to_string()
}

#[test]
fn module_lifecycle_through_the_cli() {
    let (xdg, proj) = (
        assert_fs::TempDir::new().unwrap(),
        assert_fs::TempDir::new().unwrap(),
    );
    let tj = chronicle_cli(&xdg, &proj);

    tj().args([
        "module",
        "save",
        "stars",
        "--name",
        "Stars",
        "--path",
        "src/stars/",
        "--term",
        "star feed",
    ])
    .assert()
    .success();
    let mut create = tj();
    create.args(["create", "Rank stars", "--modules", "stars"]);
    let id = stdout_of(create);
    tj().args([
        "close",
        &id,
        "--outcome",
        "Ranked",
        "--module-note",
        "stars=Ranking by Wilson score",
    ])
    .assert()
    .success();

    tj().args(["module", "show", "stars"])
        .assert()
        .success()
        .stdout(
            contains("# Stars (stars)")
                .and(contains("Ranking by Wilson score"))
                .and(contains(id.as_str())),
        );
    tj().args(["pack", &id])
        .assert()
        .success()
        .stdout(contains("**Modules**: Stars (stars)"));
    tj().args(["module", "list", "--json"])
        .assert()
        .success()
        .stdout(contains(r#""module_id":"stars""#));
    tj().args(["module", "list"])
        .assert()
        .success()
        .stdout(contains("stars").and(contains("Stars")));
}

#[test]
fn module_link_and_candidates_through_the_cli() {
    let (xdg, proj) = (
        assert_fs::TempDir::new().unwrap(),
        assert_fs::TempDir::new().unwrap(),
    );
    let tj = chronicle_cli(&xdg, &proj);
    tj().args([
        "module",
        "save",
        "auth",
        "--name",
        "Auth",
        "--term",
        "token refresh",
    ])
    .assert()
    .success();
    let mut create = tj();
    create.args(["create", "Fix token refresh race"]);
    let id = stdout_of(create);

    let mut candidates = tj();
    candidates.args(["module", "candidates"]);
    let json: serde_json::Value = serde_json::from_str(&stdout_of(candidates)).unwrap();
    assert_eq!(json["total_unlinked"], 1);
    assert_eq!(json["candidates"][0]["suggestions"][0]["module_id"], "auth");

    tj().args(["module", "link", &id, "--add", "auth"])
        .assert()
        .success();
    tj().args(["pack", &id])
        .assert()
        .success()
        .stdout(contains("**Modules**: Auth (auth)"));
    tj().args(["module", "link", "tj-missing", "--add", "auth"])
        .assert()
        .failure()
        .stderr(contains("tj-missing"));
}

#[test]
fn unknown_module_and_bad_slug_fail_before_writing() {
    let (xdg, proj) = (
        assert_fs::TempDir::new().unwrap(),
        assert_fs::TempDir::new().unwrap(),
    );
    let tj = chronicle_cli(&xdg, &proj);

    tj().args(["create", "Orphan", "--modules", "nope"])
        .assert()
        .failure()
        .stderr(contains("module_save"));
    tj().args(["module", "save", "Bad Slug", "--name", "x"])
        .assert()
        .failure()
        .stderr(contains("auth-refresh"));
    tj().args(["module", "save", "unnamed"])
        .assert()
        .failure()
        .stderr(contains("--name"));
    tj().args(["close", "tj-x", "--module-note", "no-equals-sign"])
        .assert()
        .failure()
        .stderr(contains("module=text"));

    assert!(
        !xdg.path().join("task-journal/events").exists()
            || std::fs::read_dir(xdg.path().join("task-journal/events"))
                .unwrap()
                .all(|e| std::fs::metadata(e.unwrap().path()).unwrap().len() == 0),
        "a failed command wrote to the journal"
    );
}

#[test]
fn state_carries_archive_gaps() {
    let (xdg, proj) = (
        assert_fs::TempDir::new().unwrap(),
        assert_fs::TempDir::new().unwrap(),
    );
    let tj = chronicle_cli(&xdg, &proj);
    tj().args(["create", "Some work"]).assert().success();

    tj().args(["state"])
        .assert()
        .success()
        .stdout(contains(r#""kind":"no_map""#));
}

/// A git repository with one linked worktree: their own journals, one map.
fn repo_with_worktree(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let main = root.join("repo");
    std::fs::create_dir_all(&main).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&main)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "x",
    ]);
    let worktree = root.join("wt");
    git(&["worktree", "add", "-q", worktree.to_str().unwrap()]);

    (main, worktree)
}

#[test]
fn a_worktree_shares_the_main_checkouts_module_map() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let root = assert_fs::TempDir::new().unwrap();
    let (main, worktree) = repo_with_worktree(root.path());
    let tj = |dir: &std::path::Path| {
        let mut c = Command::cargo_bin("task-journal").unwrap();
        c.env("XDG_DATA_HOME", xdg.path()).current_dir(dir);
        c
    };

    tj(&main)
        .args(["module", "save", "stars", "--name", "Stars"])
        .assert()
        .success();

    // In the worktree: the same map, a task of its own linked to it.
    tj(&worktree)
        .args(["module", "list"])
        .assert()
        .success()
        .stdout(contains("stars"));
    let mut create = tj(&worktree);
    create.args(["create", "Rank in the worktree", "--modules", "stars"]);
    let id = stdout_of(create);
    tj(&worktree)
        .args([
            "close",
            &id,
            "--outcome",
            "Ranked",
            "--module-note",
            "stars=Ranked from the worktree",
        ])
        .assert()
        .success();
    tj(&worktree)
        .args(["module", "save", "auth", "--name", "Auth"])
        .assert()
        .success();
    tj(&worktree)
        .args(["state"])
        .assert()
        .success()
        .stdout(contains("no_map").not());

    // In the main checkout: the worktree's task is in the module's history,
    // and the module saved from the worktree is on the map.
    tj(&main)
        .args(["module", "show", "stars"])
        .assert()
        .success()
        .stdout(contains(id.as_str()).and(contains("Ranked from the worktree")));
    tj(&main)
        .args(["module", "list"])
        .assert()
        .success()
        .stdout(contains("auth").and(contains("1 task(s)")));
    // The task itself stays in the worktree's journal.
    tj(&main)
        .args(["list"])
        .assert()
        .success()
        .stdout(contains(id.as_str()).not());
}

/// Every file under `root` with its length, sorted, so two snapshots compare.
fn file_sizes(root: &std::path::Path) -> Vec<(std::path::PathBuf, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let len = std::fs::metadata(&path).unwrap().len();
                out.push((path, len));
            }
        }
    }
    out.sort();
    out
}

/// `ingest-hook` is a leftover from the classic hooks. Old installs still
/// call it from `~/.claude/settings.json`, so it stays as a command that
/// takes any arguments and does nothing: no output, no files, exit 0.
#[test]
fn ingest_hook_is_a_silent_no_op() {
    let dir = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["create", "An open task the old hook would have announced"])
        .assert()
        .success();
    let before = file_sizes(dir.path());

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["ingest-hook", "--from-plugin"])
        .write_stdin(r#"{"hook_event_name":"SessionStart","session_id":"s"}"#)
        .assert()
        .success()
        .stdout("");

    assert_eq!(
        file_sizes(dir.path()),
        before,
        "the hook must write nothing"
    );
}
