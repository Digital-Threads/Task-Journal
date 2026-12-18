use predicates::prelude::*;
use predicates::str::contains;

/// Every `Command::cargo_bin` in this file goes through this wrapper, not
/// `assert_cmd`'s, so a test can't reach the developer's live session or
/// settings by accident: PATH loses every directory holding a `claude`
/// binary, the Claude Code session marker of the shell running `cargo test`
/// is dropped, and HOME points at an empty directory (a test that needs its
/// own sets `HOME` after calling `cargo_bin`).
struct Command;

impl Command {
    fn cargo_bin(name: &str) -> Result<assert_cmd::Command, assert_cmd::cargo::CargoError> {
        let mut cmd = assert_cmd::Command::cargo_bin(name)?;
        cmd.env("PATH", path_without_claude());
        for var in [
            "TASK_JOURNAL_DATA_DIR",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
        ] {
            cmd.env_remove(var);
        }
        cmd.env("HOME", empty_home())
            .env("USERPROFILE", empty_home());
        Ok(cmd)
    }
}

/// An empty directory standing in for the home of every test command, so
/// `doctor` never reads the developer's real settings files. Computed once.
fn empty_home() -> &'static std::path::Path {
    static HOME: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let home = std::env::temp_dir().join(format!("tj-cli-test-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        home
    })
}

/// The test process's PATH minus any directory that holds `claude`,
/// led by a directory whose `gh` always fails, so `close`'s artifact harvest
/// never asks GitHub about this repository. Computed once: on WSL the PATH
/// carries dozens of slow `/mnt/c` directories.
fn path_without_claude() -> &'static std::ffi::OsStr {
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
            ["", ".exe", ".cmd"]
                .iter()
                .all(|ext| !dir.join(format!("claude{ext}")).exists())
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
fn brief_command_prints_the_brief_and_pack_is_its_alias() {
    let dir = assert_fs::TempDir::new().unwrap();
    let task_id = String::from_utf8(
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(["create", "Brief me"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();
    let tj = |args: &[&str]| {
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .args(args)
            .assert()
    };

    tj(&["brief", &task_id])
        .success()
        .stdout(contains("# Brief me").and(contains("## More")));
    tj(&["pack", &task_id])
        .success()
        .stdout(contains("# Brief me"));
    tj(&["brief", &task_id, "--mode", "compact"]).success();
    tj(&["brief", &task_id, "--mode", "full"]).success();
    tj(&["brief", &task_id, "--mode", "huge"]).failure();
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
fn close_prints_no_completeness_warning() {
    let dir = assert_fs::TempDir::new().unwrap();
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

    // Close WITHOUT an outcome: the old close printed a completeness gap to
    // stderr here. Now it says nothing about completeness.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .args(["close", &task_id, "--reason", "done"])
        .assert()
        .success()
        .stderr(contains("completeness").not());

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

/// A test command sees no `claude` unless the test installs its own fake on
/// PATH.
#[test]
fn test_commands_see_no_real_claude() {
    let path = path_without_claude();

    for dir in std::env::split_paths(path) {
        for ext in ["", ".exe", ".cmd"] {
            assert!(!dir.join(format!("claude{ext}")).exists(), "{dir:?}");
        }
    }
}

/// A temp home (`HOME`, and `USERPROFILE` on Windows), a temp data dir and
/// the files `doctor` looks at.
struct DoctorSandbox {
    home: assert_fs::TempDir,
    xdg: assert_fs::TempDir,
}

const OUR_HOOK: &str = "task-journal ingest-hook || true";
const OTHER_HOOK: &str = "other-tool start";

impl DoctorSandbox {
    fn new() -> Self {
        Self {
            home: assert_fs::TempDir::new().unwrap(),
            xdg: assert_fs::TempDir::new().unwrap(),
        }
    }

    fn command(&self) -> assert_cmd::Command {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("XDG_DATA_HOME", self.xdg.path());
        cmd
    }

    fn write(&self, rel: &str, body: &str) -> std::path::PathBuf {
        // Part by part, so the path has the platform's separators.
        let path = rel
            .split('/')
            .fold(self.home.path().to_path_buf(), |p, part| p.join(part));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn json_report(&self, args: &[&str]) -> (i32, serde_json::Value) {
        let out = self
            .command()
            .arg("doctor")
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let v = serde_json::from_slice(&out.stdout).expect("doctor --json prints JSON");
        (out.status.code().unwrap(), v)
    }
}

/// A settings file with unsorted keys, our hook next to another tool's.
fn settings_with_our_hook() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "zeta": 1,
        "hooks": {
            "SessionStart": [{
                "matcher": "",
                "hooks": [
                    {"type": "command", "command": OUR_HOOK},
                    {"type": "command", "command": OTHER_HOOK}
                ]
            }],
            "Stop": [{
                "matcher": "",
                "hooks": [{"type": "command", "command": "task-journal nudge"}]
            }]
        },
        "alpha": {"b": 2, "a": 1}
    }))
    .unwrap()
}

fn backups_of(dir: &std::path::Path, name: &str) -> Vec<std::path::PathBuf> {
    let prefix = format!("{name}.bak-");
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&prefix)
        })
        .collect()
}

#[test]
fn doctor_reports_leftover_hooks() {
    let sb = DoctorSandbox::new();
    let file = sb.write(".claude/settings.json", &settings_with_our_hook());
    let before = std::fs::read_to_string(&file).unwrap();

    sb.command()
        .arg("doctor")
        .assert()
        .code(1)
        .stdout(contains("doctor --fix"))
        .stdout(contains(file.to_str().unwrap()));

    let (code, v) = sb.json_report(&[]);
    assert_eq!(code, 1);
    assert_eq!(v["issues"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert!(backups_of(file.parent().unwrap(), "settings.json").is_empty());
}

#[test]
fn doctor_reports_leftover_hooks_in_codex_hooks_json() {
    let sb = DoctorSandbox::new();
    sb.write(".codex/hooks.json", &settings_with_our_hook());

    let (code, v) = sb.json_report(&[]);

    assert_eq!(code, 1);
    assert!(
        v["issues"][0].as_str().unwrap().contains("hooks.json"),
        "{v}"
    );
}

#[test]
fn doctor_fix_removes_only_journal_hooks() {
    let sb = DoctorSandbox::new();
    let file = sb.write(".claude/settings.json", &settings_with_our_hook());
    let original = std::fs::read_to_string(&file).unwrap();

    let (code, v) = sb.json_report(&["--fix"]);

    assert_eq!(code, 0, "{v}");
    assert_eq!(v["issues"].as_array().unwrap().len(), 0, "{v}");

    let fixed = std::fs::read_to_string(&file).unwrap();
    assert!(fixed.ends_with("}\n"), "{fixed:?}");
    assert!(!fixed.contains("task-journal"), "{fixed}");
    assert!(fixed.contains(OTHER_HOOK), "{fixed}");

    let parsed: serde_json::Value = serde_json::from_str(&fixed).unwrap();
    let keys: Vec<&String> = parsed.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["zeta", "hooks", "alpha"], "{fixed}");
    let alpha: Vec<&String> = parsed["alpha"].as_object().unwrap().keys().collect();
    assert_eq!(alpha, ["b", "a"], "{fixed}");
    assert!(parsed["hooks"].get("Stop").is_none(), "{fixed}");

    let backups = backups_of(file.parent().unwrap(), "settings.json");
    assert_eq!(backups.len(), 1, "{backups:?}");
    let stamp = backups[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .rsplit("bak-")
        .next()
        .unwrap()
        .to_string();
    assert_eq!(stamp.len(), 14, "{stamp}");
    assert!(stamp.bytes().all(|b| b.is_ascii_digit()), "{stamp}");
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), original);

    // A second run finds nothing: no new backup, no rewrite.
    let (code, _) = sb.json_report(&["--fix"]);
    assert_eq!(code, 0);
    assert_eq!(backups_of(file.parent().unwrap(), "settings.json").len(), 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), fixed);
}

#[cfg(unix)]
#[test]
fn doctor_fix_keeps_the_settings_file_mode() {
    use std::os::unix::fs::PermissionsExt;

    let sb = DoctorSandbox::new();
    let file = sb.write(".claude/settings.json", &settings_with_our_hook());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();

    let (code, v) = sb.json_report(&["--fix"]);

    assert_eq!(code, 0, "{v}");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let backups = backups_of(file.parent().unwrap(), "settings.json");
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(mode(&backups[0]), 0o600);
    assert_eq!(mode(&file), 0o600);
}

#[test]
fn doctor_fix_leaves_a_file_without_our_hooks_alone() {
    let sb = DoctorSandbox::new();
    let body = "{\"hooks\": {\"Stop\": [{\"hooks\": [{\"command\": \"other-tool stop\"}]}]}}";
    let file = sb.write(".claude/settings.json", body);

    let (code, v) = sb.json_report(&["--fix"]);

    assert_eq!(code, 0, "{v}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), body);
    assert!(backups_of(file.parent().unwrap(), "settings.json").is_empty());
}

#[test]
fn doctor_reports_a_settings_file_it_cannot_parse_and_fix_leaves_it() {
    let sb = DoctorSandbox::new();
    let file = sb.write(".claude/settings.json", "{ not json");

    let (code, v) = sb.json_report(&["--fix"]);

    assert_eq!(code, 1, "{v}");
    let issue = v["issues"][0].as_str().unwrap();
    assert!(issue.contains("settings.json"), "{issue}");
    assert!(issue.contains("key must be a string"), "{issue}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
    assert!(backups_of(file.parent().unwrap(), "settings.json").is_empty());
}

#[test]
fn doctor_ignores_missing_settings_files() {
    let sb = DoctorSandbox::new();

    let (code, v) = sb.json_report(&[]);

    assert_eq!(code, 0, "{v}");
    assert_eq!(v["issues"].as_array().unwrap().len(), 0, "{v}");
}

#[test]
fn doctor_checks_the_profile_settings_dir() {
    let sb = DoctorSandbox::new();
    let profile = assert_fs::TempDir::new().unwrap();
    let file = profile.path().join("settings.json");
    std::fs::write(&file, settings_with_our_hook()).unwrap();

    let out = sb
        .command()
        .env("CLAUDE_CONFIG_DIR", profile.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{v}");
    assert!(
        v["issues"][0]
            .as_str()
            .unwrap()
            .contains(file.to_str().unwrap()),
        "{v}"
    );

    sb.command()
        .env("CLAUDE_CONFIG_DIR", profile.path())
        .args(["doctor", "--fix"])
        .assert()
        .success();

    let fixed = std::fs::read_to_string(&file).unwrap();
    assert!(!fixed.contains("task-journal"), "{fixed}");
    assert!(fixed.contains(OTHER_HOOK), "{fixed}");
    assert_eq!(backups_of(profile.path(), "settings.json").len(), 1);
}

#[test]
fn doctor_checks_one_file_once_when_the_profile_dir_is_the_home_dir() {
    let sb = DoctorSandbox::new();
    let file = sb.write(".claude/settings.json", &settings_with_our_hook());

    let out = sb
        .command()
        .env("CLAUDE_CONFIG_DIR", file.parent().unwrap())
        .args(["doctor", "--json"])
        .output()
        .unwrap();

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["issues"].as_array().unwrap().len(), 1, "{v}");
}

#[test]
fn doctor_codex_home_replaces_the_default_codex_dir() {
    let sb = DoctorSandbox::new();
    let codex = assert_fs::TempDir::new().unwrap();
    std::fs::write(codex.path().join("hooks.json"), settings_with_our_hook()).unwrap();
    sb.write(".codex/hooks.json", &settings_with_our_hook());

    let out = sb
        .command()
        .env("CODEX_HOME", codex.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let issues = v["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 1, "{v}");
    assert!(
        issues[0]
            .as_str()
            .unwrap()
            .contains(codex.path().to_str().unwrap()),
        "{v}"
    );
}

#[test]
fn doctor_notes_the_old_journal() {
    let sb = DoctorSandbox::new();
    let events = sb.xdg.path().join("task-journal/events");
    std::fs::create_dir_all(&events).unwrap();
    std::fs::write(events.join("0123456789abcdef.jsonl"), "{}").unwrap();

    let (code, v) = sb.json_report(&[]);

    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["notes"][0],
        "old journal kept as archive; pack it with `task-journal archive`"
    );
}

#[test]
fn doctor_has_no_note_without_an_old_journal() {
    let sb = DoctorSandbox::new();

    let (code, v) = sb.json_report(&[]);

    assert_eq!(code, 0, "{v}");
    assert!(v.get("notes").is_none(), "{v}");
}

/// A dir laid out like `~/.local`: other programs' `state/`, `bin/` and
/// `share/`, and empty `events/` and `state/` dirs, but no journal file.
fn local_like_dir(root: &std::path::Path) {
    for (rel, body) in [
        ("state/nvim/shada/main.shada", "nvim"),
        ("bin/tool", "#!/bin/sh"),
        ("share/app/data.json", "{}"),
    ] {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    std::fs::create_dir_all(root.join("events")).unwrap();
}

#[test]
fn doctor_does_not_take_a_local_like_dir_for_an_old_journal() {
    let sb = DoctorSandbox::new();
    local_like_dir(&sb.xdg.path().join("task-journal"));

    let (code, v) = sb.json_report(&[]);

    assert_eq!(code, 0, "{v}");
    assert!(v.get("notes").is_none(), "{v}");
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
    let dest_state_dir = xdg_b.path().join("task-journal").join("v2").join("state");
    std::fs::create_dir_all(&dest_state_dir).unwrap();
    // Pull the source filename (first .sqlite under xdg_a/task-journal/state).
    let src_state_dir = xdg_a.path().join("task-journal").join("v2").join("state");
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
            "--why",
            "because",
            "--decided-by",
            "user",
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

    let events = xdg.join("task-journal").join("v2").join("events");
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
fn migrate_project_moves_v2_files() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj_a = assert_fs::TempDir::new().unwrap();
    let proj_b = assert_fs::TempDir::new().unwrap();
    std::fs::create_dir(proj_a.path().join(".git")).unwrap();
    std::fs::create_dir(proj_b.path().join(".git")).unwrap();
    let from = tj_core::project_hash::from_path(proj_a.path()).unwrap();
    let to = tj_core::project_hash::from_path(proj_b.path()).unwrap();
    assert_ne!(from, to);

    let root = xdg.path().join("task-journal");
    let v2_events = root.join("v2/events");
    let v2_state = root.join("v2/state");
    let old_events = root.join("events");
    let old_state = root.join("state");
    for dir in [&v2_events, &v2_state, &old_events, &old_state] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(v2_events.join(format!("{from}.jsonl")), "new events").unwrap();
    drop(tj_core::db::open(v2_state.join(format!("{from}.sqlite"))).unwrap());
    // The pre-1.0 journal under the same hash is archive material: untouched.
    std::fs::write(old_events.join(format!("{from}.jsonl")), "old events").unwrap();
    std::fs::write(old_state.join(format!("{from}.sqlite")), "old state").unwrap();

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

    assert_eq!(
        std::fs::read_to_string(v2_events.join(format!("{to}.jsonl"))).unwrap(),
        "new events"
    );
    assert!(!v2_events.join(format!("{from}.jsonl")).exists());
    assert!(v2_state.join(format!("{to}.sqlite")).exists());
    assert!(!v2_state.join(format!("{from}.sqlite")).exists());
    assert_eq!(
        std::fs::read_to_string(old_events.join(format!("{from}.jsonl"))).unwrap(),
        "old events"
    );
    assert!(old_state.join(format!("{from}.sqlite")).exists());
    assert!(!old_events.join(format!("{to}.jsonl")).exists());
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

/// A write still sitting in `<hash>.sqlite-wal` (another process holds the
/// DB open, so nothing checkpointed it) must reach the new project, and no
/// sidecar may stay behind under the old hash. Unix-only: Windows refuses to
/// rename a file another handle keeps open.
#[cfg(unix)]
#[test]
fn migrate_project_carries_uncheckpointed_wal_writes() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (proj_a, proj_b, from_hash, to_hash) = two_projects();
    let state = xdg.path().join("task-journal").join("v2").join("state");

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
            "INSERT INTO index_state(project_hash, last_indexed_event_id, updated_at) VALUES (?1, 't', 't')",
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
            "SELECT COUNT(*) FROM index_state WHERE project_hash = ?1",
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
    let events = xdg.path().join("task-journal").join("v2").join("events");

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

    let events = xdg.path().join("task-journal").join("v2").join("events");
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
    let state = xdg.path().join("task-journal").join("v2").join("state");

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
            "INSERT INTO index_state(project_hash, last_indexed_event_id, updated_at) VALUES ('stale-wal', 't', 't')",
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
            "SELECT COUNT(*) FROM index_state WHERE project_hash = 'stale-wal'",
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

    let state = dir.path().join("task-journal").join("v2").join("state");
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
fn all_projects_search_warns_about_unreadable_projects() {
    let dir = assert_fs::TempDir::new().unwrap();
    let state = dir.path().join("task-journal").join("v2").join("state");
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
            "finding",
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
        .stdout(contains("Migration was NOT done").and(contains(" correction ")));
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
    let journal = std::fs::read_dir(dir.path().join("task-journal").join("v2").join("events"))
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

    let state = std::fs::read_dir(dir.path().join("task-journal").join("v2").join("state"))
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
    std::fs::remove_dir_all(dir.path().join("task-journal").join("v2").join("state")).unwrap();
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
fn create_goal_survives_deleting_the_state_db() {
    let dir = assert_fs::TempDir::new().unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("XDG_DATA_HOME", dir.path());
        cmd
    };
    let out = tj()
        .args(["create", "Rebuildable", "--goal", "first goal"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let task_id = String::from_utf8(out).unwrap().trim().to_string();

    let _ = std::fs::remove_dir_all(dir.path().join("task-journal").join("v2").join("state"));
    tj().args(["pack", &task_id])
        .assert()
        .success()
        .stdout(contains("**Goal**: first goal"));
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

    let events_glob = dir.path().join("task-journal").join("v2").join("events");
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

    let state_dir = dir.path().join("task-journal").join("v2").join("state");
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
        .stdout(contains("status: closed]"));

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
        .stdout(contains("status: open]"));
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

    tj().args([
        "event",
        &older,
        "--type",
        "decision",
        "--why",
        "because",
        "--decided-by",
        "user",
        "--text",
        "Pick X",
    ])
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

    let state = dir.path().join("task-journal").join("v2").join("state");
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
            "--why",
            "because",
            "--decided-by",
            "user",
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
    // The newest decision is the one an agent needs most. Over the budget the
    // old entries shrink to one line first, so the final one stays whole.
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

    // Twelve 4000-byte decisions overflow the 32 KiB full pack; the last one
    // carries the marker.
    for i in 0..12 {
        let text = if i == 11 {
            "FINAL_SUMMARY_MARKER_v0_10_3".to_string()
        } else {
            format!("decision number {i} {}", "lorem ".repeat(650))
        };
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", dir.path())
            .current_dir(&workdir)
            .args([
                "event",
                &task_id,
                "--type",
                "decision",
                "--why",
                "because",
                "--decided-by",
                "user",
                "--text",
                &text,
            ])
            .assert()
            .success();
    }

    let pack = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&workdir)
        .args(["pack", &task_id, "--mode", "full"])
        .output()
        .unwrap();
    assert!(pack.status.success(), "pack must succeed");
    let body = String::from_utf8_lossy(&pack.stdout);

    assert!(body.contains("FINAL_SUMMARY_MARKER_v0_10_3"), "{body}");
    assert!(body.len() <= 32 * 1024, "{} bytes", body.len());
    assert!(
        body.lines()
            .any(|l| l.starts_with("- ") && l.contains("decision number 0")),
        "the oldest entry shrinks to a line"
    );
}

/// Read the single events JSONL file under <xdg>/task-journal/events.
fn read_events_jsonl(xdg: &std::path::Path) -> String {
    let events_dir = xdg.join("task-journal").join("v2").join("events");
    let entry = std::fs::read_dir(&events_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .find(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .expect("an events jsonl file");
    std::fs::read_to_string(entry.path()).unwrap()
}

/// Run `task-journal <args>` in a fresh-project sandbox and return trimmed stdout.
fn tj_out(xdg: &std::path::Path, proj: &std::path::Path, args: &[&str]) -> String {
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .current_dir(proj)
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).unwrap().trim().to_string()
}

/// The open event of `task_id` from the single events JSONL.
fn open_event_of(xdg: &std::path::Path, task_id: &str) -> serde_json::Value {
    read_events_jsonl(xdg)
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v.get("task_id").and_then(|x| x.as_str()) == Some(task_id))
        .expect("open event")
}

#[test]
fn task_joins_a_line_at_open() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let line_id = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task_id = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Fix refresh", "--line", &line_id],
    );

    // The task's open event carries the line as meta.parent_id; the line's
    // carries meta.kind, so a replay rebuilds both.
    assert_eq!(
        open_event_of(xdg.path(), &task_id)["meta"]["parent_id"].as_str(),
        Some(line_id.as_str())
    );
    assert_eq!(
        open_event_of(xdg.path(), &line_id)["meta"]["kind"].as_str(),
        Some("line")
    );
}

#[test]
fn create_with_a_missing_line_is_rejected() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Child", "--line", "tj-nope"])
        .assert()
        .failure();
}

#[test]
fn only_a_line_can_be_a_parent() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let plain = tj_out(xdg.path(), proj.path(), &["create", "Plain task"]);
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Child", "--line", &plain])
        .assert()
        .failure()
        .stderr(contains("not a line"));
}

#[test]
fn a_line_has_no_parent() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "Inner", "--kind", "line", "--line", &line])
        .assert()
        .failure()
        .stderr(contains("has no parent"));
}

#[test]
fn create_rejects_an_unknown_kind() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["create", "X", "--kind", "epic"])
        .assert()
        .failure();
}

#[test]
fn list_tree_shows_lines_with_their_tasks_then_the_rest() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let line_id = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "LineAuth", "--kind", "line"],
    );
    tj_out(xdg.path(), proj.path(), &["create", "LooseTask"]);
    tj_out(
        xdg.path(),
        proj.path(),
        &["create", "ChildTask", "--line", &line_id],
    );

    let out = tj_out(xdg.path(), proj.path(), &["list", "--tree"]);
    let pos = |needle: &str| {
        out.lines()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing in {out}"))
    };

    assert!(pos("ChildTask") == pos("LineAuth") + 1, "{out}");
    assert!(pos("LooseTask") > pos("ChildTask"), "{out}");
    let child_line = out.lines().nth(pos("ChildTask")).unwrap();
    assert!(
        child_line.starts_with(char::is_whitespace),
        "{child_line:?}"
    );
    let loose_line = out.lines().nth(pos("LooseTask")).unwrap();
    assert!(
        !loose_line.starts_with(char::is_whitespace),
        "{loose_line:?}"
    );
}

#[test]
fn close_harvests_git_commit_and_branch_into_the_brief() {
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

    // The close event carries the branch (deterministic git harvest).
    // gh may be absent/unauthed in CI, so we don't assert the PR url.
    assert!(
        read_events_jsonl(dir.path()).contains("feat/harvest-me"),
        "close must record the branch"
    );
    let commit = String::from_utf8(
        PCommand::new("git")
            .current_dir(&proj)
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    // The brief's close entry shows the commit and the branch.
    let brief = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", dir.path())
        .current_dir(&proj)
        .args(["brief", &task_id])
        .output()
        .unwrap();
    let brief = String::from_utf8_lossy(&brief.stdout).to_string();
    let refs = brief
        .lines()
        .find(|l| l.starts_with("Refs: "))
        .unwrap_or_else(|| panic!("no Refs line in:\n{brief}"));
    assert!(refs.contains(&commit), "{refs}");
    assert!(refs.contains("branch feat/harvest-me"), "{refs}");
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
    assert_eq!(empty["schema"], "tj-state/2");
    assert!(empty["project"].is_string());
    assert!(empty["active"].is_null());
    assert!(
        !dir.path()
            .join("task-journal")
            .join("v2")
            .join("state")
            .exists(),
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
        "--why",
        "because",
        "--decided-by",
        "user",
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

/// `task-journal <args>` that must fail; returns stderr.
fn tj_fail(xdg: &std::path::Path, proj: &std::path::Path, args: &[&str]) -> String {
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .current_dir(proj)
        .args(args)
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    String::from_utf8(out).unwrap()
}

/// Whether `list --tree` prints `title` indented (under a line) or not.
fn is_indented_in_tree(xdg: &std::path::Path, proj: &std::path::Path, title: &str) -> bool {
    let out = tj_out(xdg, proj, &["list", "--tree"]);
    let line = out
        .lines()
        .find(|l| l.contains(title))
        .unwrap_or_else(|| panic!("{title} missing in {out}"));
    line.starts_with(char::is_whitespace)
}

fn journal_line_count(xdg: &std::path::Path) -> usize {
    read_events_jsonl(xdg).lines().count()
}

#[test]
fn move_puts_a_task_into_a_line() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task = tj_out(xdg.path(), proj.path(), &["create", "LooseTask"]);
    assert!(!is_indented_in_tree(xdg.path(), proj.path(), "LooseTask"));

    tj_out(xdg.path(), proj.path(), &["move", &task, "--line", &line]);

    assert!(is_indented_in_tree(xdg.path(), proj.path(), "LooseTask"));
    let amend = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["type"] == "amend" && v["task_id"] == task.as_str())
        .expect("an amend event on the task");
    assert_eq!(amend["meta"]["parent_id"].as_str(), Some(line.as_str()));
}

#[test]
fn move_no_line_takes_it_out() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "InLine", "--line", &line],
    );
    assert!(is_indented_in_tree(xdg.path(), proj.path(), "InLine"));

    tj_out(xdg.path(), proj.path(), &["move", &task, "--no-line"]);

    assert!(!is_indented_in_tree(xdg.path(), proj.path(), "InLine"));
    let amend = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["type"] == "amend")
        .expect("an amend event");
    assert!(
        amend["meta"].get("parent_id").is_some_and(|v| v.is_null()),
        "parent_id must be an explicit null: {amend}"
    );
}

#[test]
fn move_refuses_a_line() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let a = tj_out(xdg.path(), proj.path(), &["create", "A", "--kind", "line"]);
    let b = tj_out(xdg.path(), proj.path(), &["create", "B", "--kind", "line"]);
    let before = journal_line_count(xdg.path());

    let err = tj_fail(xdg.path(), proj.path(), &["move", &a, "--line", &b]);

    assert!(err.contains("cannot be moved"), "{err}");
    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn move_refuses_a_plain_task_as_target() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let a = tj_out(xdg.path(), proj.path(), &["create", "A"]);
    let b = tj_out(xdg.path(), proj.path(), &["create", "B"]);
    let before = journal_line_count(xdg.path());

    let err = tj_fail(xdg.path(), proj.path(), &["move", &a, "--line", &b]);

    assert!(err.contains("not a line"), "{err}");
    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn move_refuses_a_closed_line() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Old", "--kind", "line"],
    );
    let task = tj_out(xdg.path(), proj.path(), &["create", "T"]);
    tj_out(
        xdg.path(),
        proj.path(),
        &["close", &line, "--reason", "done"],
    );
    let before = journal_line_count(xdg.path());

    let err = tj_fail(xdg.path(), proj.path(), &["move", &task, "--line", &line]);

    assert!(err.contains("closed"), "{err}");
    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn move_refuses_an_unknown_task_and_needs_exactly_one_flag() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task = tj_out(xdg.path(), proj.path(), &["create", "T"]);
    let before = journal_line_count(xdg.path());

    let err = tj_fail(
        xdg.path(),
        proj.path(),
        &["move", "tj-nope", "--line", &line],
    );
    assert!(err.contains("task not found"), "{err}");
    tj_fail(xdg.path(), proj.path(), &["move", &task]);
    tj_fail(
        xdg.path(),
        proj.path(),
        &["move", &task, "--line", &line, "--no-line"],
    );

    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn move_survives_a_replay() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task = tj_out(xdg.path(), proj.path(), &["create", "Moved"]);

    tj_out(xdg.path(), proj.path(), &["move", &task, "--line", &line]);
    tj_out(xdg.path(), proj.path(), &["rebuild-state"]);
    assert!(
        is_indented_in_tree(xdg.path(), proj.path(), "Moved"),
        "the line must come back from the log"
    );

    tj_out(xdg.path(), proj.path(), &["move", &task, "--no-line"]);
    tj_out(xdg.path(), proj.path(), &["rebuild-state"]);
    assert!(
        !is_indented_in_tree(xdg.path(), proj.path(), "Moved"),
        "the null parent must come back from the log"
    );
}

#[test]
fn state_v2_names_the_line() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let line_id = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task_id = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Fix refresh", "--line", &line_id],
    );
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task_id,
            "--type",
            "finding",
            "--text",
            "f",
            "--session",
            "s1",
        ],
    );
    // The session's newest write is on the line; the line is still not active.
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &line_id,
            "--type",
            "finding",
            "--text",
            "l",
            "--session",
            "s1",
        ],
    );

    let raw = tj_out(xdg.path(), proj.path(), &["state", "--session", "s1"]);
    let state: serde_json::Value = serde_json::from_str(&raw).unwrap();

    assert_eq!(state["schema"], "tj-state/2");
    assert!(state["project"].as_str().is_some_and(|p| !p.is_empty()));
    assert_eq!(state["active"]["task_id"], task_id.as_str());
    assert_eq!(state["active"]["line"]["task_id"], line_id.as_str());
    assert_eq!(state["active"]["line"]["title"], "Auth");
}

/// Run by hand at a terminal, `candidates` answers at once with no signs
/// instead of waiting for input that never ends. `script` gives it the
/// terminal; script's own stdin stays open, so nothing ends the terminal's
/// input. `script -c` is util-linux's, hence Linux only.
#[cfg(target_os = "linux")]
#[test]
fn candidates_at_a_terminal_does_not_wait_for_stdin() {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let candidates = format!("'{}' candidates", env!("CARGO_BIN_EXE_task-journal"));
    let mut cmd = std::process::Command::new("script");
    cmd.args(["-qec", &candidates, "/dev/null"])
        .env("PATH", path_without_claude())
        .env("HOME", empty_home())
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for var in [
        "TASK_JOURNAL_DATA_DIR",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
    ] {
        cmd.env_remove(var);
    }
    let mut child = cmd.spawn().expect("run script");

    let started = Instant::now();
    let mut status = None;
    while started.elapsed() < Duration::from_secs(10) {
        if let Some(done) = child.try_wait().expect("poll script") {
            status = Some(done);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        status.is_some_and(|s| s.success()),
        "candidates at a terminal was still waiting 10 s later, or failed: {status:?}"
    );
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("script stdout")
        .read_to_string(&mut out)
        .expect("read script output");
    assert!(out.contains("\"schema\":\"tj-candidates/1\""), "{out}");
}

/// `task-journal candidates` with `stdin` as input; returns the output
/// when it succeeds.
fn candidates_out(
    xdg: &std::path::Path,
    proj: &std::path::Path,
    args: &[&str],
    stdin: &str,
) -> String {
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .current_dir(proj)
        .arg("candidates")
        .args(args)
        .write_stdin(stdin)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).unwrap()
}

#[test]
fn candidates_reads_signs_from_stdin() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    // No journal yet: an empty answer, one line, and no state DB.
    let empty = candidates_out(xdg.path(), proj.path(), &[], "");
    assert_eq!(
        empty,
        "{\"schema\":\"tj-candidates/1\",\"current\":null,\"candidates\":[],\"recorded\":[],\"topics\":{}}\n"
    );
    assert!(!xdg
        .path()
        .join("task-journal")
        .join("v2")
        .join("state")
        .exists());

    let billing = tj_out(xdg.path(), proj.path(), &["create", "Billing export"]);
    let token = tj_out(xdg.path(), proj.path(), &["create", "Token refresh"]);
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &billing,
            "--type",
            "finding",
            "--text",
            "f",
            "--session",
            "s1",
        ],
    );

    // The prompt names the older task; the session's own task is current.
    let raw = candidates_out(
        xdg.path(),
        proj.path(),
        &["--session", "s1"],
        r#"{"prompt":"fix the token refresh","branch":"main","files":[]}"#,
    );
    assert_eq!(raw.lines().count(), 1, "exactly one line: {raw:?}");
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["schema"], "tj-candidates/1");
    assert_eq!(v["current"]["task_id"], billing.as_str());
    assert_eq!(v["candidates"][0]["task_id"], token.as_str());
    assert_eq!(v["candidates"][0]["kind"], "task");

    // --prefer pins the other task as current.
    let raw = candidates_out(
        xdg.path(),
        proj.path(),
        &["--session", "s1", "--prefer", &token],
        "   \n",
    );
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["current"]["task_id"], token.as_str());
    assert_eq!(v["candidates"][0]["task_id"], billing.as_str());
}

#[test]
fn candidates_rejects_invalid_signs() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    tj_out(xdg.path(), proj.path(), &["create", "Something"]);

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .arg("candidates")
        .write_stdin("not json")
        .assert()
        .failure()
        .stderr(contains("signs"));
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
    let events_dir = dir.path().join("task-journal").join("v2").join("events");
    let journal = std::fs::read_dir(&events_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before = std::fs::read_to_string(&journal).unwrap();

    tj().args([
        "event",
        "tj-typo",
        "--type",
        "decision",
        "--why",
        "because",
        "--decided-by",
        "user",
        "--text",
        "x",
    ])
    .assert()
    .failure()
    .stderr(contains("task not found: tj-typo"));

    assert_eq!(std::fs::read_to_string(&journal).unwrap(), before);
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

#[test]
fn event_command_stores_the_passport() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Passport"]);

    let id = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Use SQLite",
            "--why",
            "embedded",
            "--decided-by",
            "together",
            "--grew-from",
            "a request for local storage",
            "--alternatives",
            r#"[{"option":"SQLite","chosen":true,"rationale":"embedded"}]"#,
            "--prs",
            "42,43",
        ],
    );

    let ev = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["event_id"] == id.as_str())
        .expect("the decision in the journal");
    assert_eq!(ev["meta"]["why"], "embedded");
    assert_eq!(ev["meta"]["decided_by"], "together");
    assert_eq!(ev["meta"]["grew_from"], "a request for local storage");
    assert_eq!(ev["meta"]["alternatives"][0]["option"], "SQLite");
    assert_eq!(ev["refs"]["prs"], serde_json::json!(["42", "43"]));
}

#[test]
fn event_command_refuses_a_decision_without_a_passport_and_writes_nothing() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "No passport"]);
    let before = journal_line_count(xdg.path());

    let err = tj_fail(
        xdg.path(),
        proj.path(),
        &["event", &task, "--type", "decision", "--text", "x"],
    );
    assert!(err.contains("why"), "{err}");

    let err = tj_fail(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "rejection",
            "--text",
            "x",
            "--why",
            "y",
        ],
    );
    assert!(err.contains("decided_by"), "{err}");

    let err = tj_fail(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "x",
            "--why",
            "y",
            "--decided-by",
            "robot",
        ],
    );
    assert!(err.contains("user | agent | together"), "{err}");

    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn checkpoint_event_stores_next() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Checkpoint"]);

    let id = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "checkpoint",
            "--text",
            "Parser done",
            "--next",
            "wire it into capture",
        ],
    );
    let ev = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["event_id"] == id.as_str())
        .expect("the checkpoint in the journal");
    assert_eq!(ev["type"], "checkpoint");
    assert_eq!(ev["meta"]["next"], "wire it into capture");

    let err = tj_fail(
        xdg.path(),
        proj.path(),
        &[
            "event", &task, "--type", "finding", "--text", "x", "--next", "y",
        ],
    );
    assert!(err.contains("next") && err.contains("checkpoint"), "{err}");
}

/// `task-journal capture` for session `session` with `input` on stdin.
fn capture_cmd(
    xdg: &std::path::Path,
    proj: &std::path::Path,
    session: &str,
    input: &str,
) -> assert_cmd::assert::Assert {
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg)
        .current_dir(proj)
        .args([
            "capture",
            "--session",
            session,
            "--transcript",
            "/t/session.jsonl",
            "--from",
            "2026-12-12T10:00:00Z",
            "--to",
            "2026-12-12T10:05:00Z",
        ])
        .write_stdin(input)
        .assert()
}

/// The single line `capture` printed, parsed.
fn capture_out(
    xdg: &std::path::Path,
    proj: &std::path::Path,
    session: &str,
    input: &str,
) -> serde_json::Value {
    let out = capture_cmd(xdg, proj, session, input)
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), 1, "{out}");

    serde_json::from_str(&out).unwrap()
}

/// `task-journal captures --json` for `proj`: one run per line.
fn captures_json(
    xdg: &std::path::Path,
    proj: &std::path::Path,
    args: &[&str],
) -> Vec<serde_json::Value> {
    let mut all = vec!["captures", "--json"];
    all.extend_from_slice(args);
    tj_out(xdg, proj, &all)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn every_capture_run_is_noted_with_what_it_wrote_and_dropped() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let input = serde_json::json!({"tasks": [{
        "task": {"new": {"title": "Refresh", "goal": null, "line": null}},
        "entries": [
            {"type": "finding", "text": "Tokens expire after 5 minutes"},
            {"type": "decision", "text": "Refresh one minute early"}
        ],
        "checkpoint": null, "close": null
    }]});
    let out = capture_out(xdg.path(), proj.path(), "s1", &input.to_string());
    let task = out["state"]["active"]["task_id"]
        .as_str()
        .unwrap()
        .to_string();

    let runs = captures_json(xdg.path(), proj.path(), &[]);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = &runs[0];
    assert_eq!(run["session"], "s1");
    assert_eq!(run["from"], "2026-12-12T10:00:00Z");
    assert_eq!(run["to"], "2026-12-12T10:05:00Z");
    assert_eq!(run["written"], out["written"]);
    assert_eq!(run["tasks"], serde_json::json!([task]));
    assert_eq!(run["dropped"][0]["text"], "Refresh one minute early");
    assert!(run.get("failed").is_none(), "{run}");

    let text = tj_out(xdg.path(), proj.path(), &["captures"]);
    assert!(
        text.contains(&format!("written {}", out["written"])),
        "{text}"
    );
    assert!(text.contains(&task), "{text}");
    assert!(text.contains("dropped:"), "{text}");
}

#[test]
fn a_failed_capture_is_noted_and_writes_nothing_to_the_journal() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    // What the mod reports when the model gave no capture.
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "capture",
            "--session",
            "s1",
            "--from",
            "2026-12-12T10:00:00Z",
            "--to",
            "2026-12-12T10:05:00Z",
            "--failed",
            "the capture got no reply (aborted)",
        ],
    );
    // A capture the CLI itself cannot read.
    capture_cmd(xdg.path(), proj.path(), "s1", "not json").failure();

    let events = xdg.path().join("task-journal").join("v2").join("events");
    assert!(!events.exists(), "nothing is written to the journal");
    let runs = captures_json(xdg.path(), proj.path(), &[]);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(
        runs[0]["failed"]
            .as_str()
            .unwrap()
            .contains("capture input is not valid"),
        "{runs:?}"
    );
    assert_eq!(runs[1]["failed"], "the capture got no reply (aborted)");
    assert_eq!(runs[1]["written"], 0);

    let text = tj_out(xdg.path(), proj.path(), &["captures"]);
    assert!(
        text.contains("failed: the capture got no reply (aborted)"),
        "{text}"
    );
}

#[test]
fn captures_of_every_project_name_their_folder() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let (a, b) = (
        assert_fs::TempDir::new().unwrap(),
        assert_fs::TempDir::new().unwrap(),
    );
    for proj in [&a, &b] {
        tj_out(
            xdg.path(),
            proj.path(),
            &[
                "capture",
                "--session",
                "s1",
                "--from",
                "f",
                "--to",
                "t",
                "--failed",
                "x",
            ],
        );
    }

    assert_eq!(captures_json(xdg.path(), a.path(), &[]).len(), 1);
    let all = tj_out(xdg.path(), a.path(), &["captures", "--all-projects"]);
    for proj in [&a, &b] {
        let folder = dunce::canonicalize(proj.path()).unwrap();
        assert!(all.contains(&folder.display().to_string()), "{all}");
    }
}

#[test]
fn capture_prints_state_v2() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    let input = serde_json::json!({"tasks": [{
        "task": {"new": {"title": "Fix refresh", "goal": "Tokens refresh in time", "line": null}},
        "entries": [
            {"type": "finding", "text": "The token expires after 5 minutes"},
            {"type": "decision", "text": "Refresh one minute early"}
        ],
        "checkpoint": {"now": "Timer written", "next": "Test it"},
        "close": null
    }]});
    let out = capture_out(xdg.path(), proj.path(), "s1", &input.to_string());

    assert_eq!(out["schema"], "tj-capture/1");
    assert_eq!(out["written"], 3, "{out}");
    assert_eq!(out["dropped"][0]["text"], "Refresh one minute early");
    assert!(out["dropped"][0]["reason"]
        .as_str()
        .is_some_and(|r| r.contains("why")));
    assert_eq!(out["state"]["schema"], "tj-state/2");
    assert_eq!(out["state"]["session_id"], "s1");
    assert_eq!(out["state"]["active"]["title"], "Fix refresh");
    assert_eq!(out["state"]["active"]["counts"]["finding"], 1);
    let task_id = out["state"]["active"]["task_id"]
        .as_str()
        .unwrap()
        .to_string();
    let journal = read_events_jsonl(xdg.path());

    // Nothing worth keeping: nothing written, the session keeps its task.
    let empty = capture_out(xdg.path(), proj.path(), "s1", r#"{"tasks": []}"#);
    assert_eq!(empty["written"], 0);
    assert_eq!(empty["dropped"], serde_json::json!([]));
    assert_eq!(empty["state"]["active"]["task_id"], task_id.as_str());

    // Not JSON, or not the shape: exit 1, a clear message, nothing written.
    for bad in [
        "not json",
        r#"{"task": []}"#,
        r#"{"tasks": [{"task": {}}]}"#,
    ] {
        let err = capture_cmd(xdg.path(), proj.path(), "s1", bad)
            .failure()
            .get_output()
            .stderr
            .clone();
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("capture input"), "{bad}: {err}");
    }
    assert_eq!(read_events_jsonl(xdg.path()), journal);
}

#[test]
fn concurrent_captures_lose_nothing() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Shared"]);

    let captures: Vec<_> = ["s-a", "s-b"]
        .into_iter()
        .map(|session| {
            let entries: Vec<serde_json::Value> = (0..50)
                .map(|i| serde_json::json!({"type": "finding", "text": format!("{session} finding {i}")}))
                .collect();
            let input = serde_json::json!({"tasks": [{"task": {"id": task}, "entries": entries}]});
            let (xdg, proj) = (xdg.path().to_path_buf(), proj.path().to_path_buf());

            std::thread::spawn(move || capture_out(&xdg, &proj, session, &input.to_string()))
        })
        .collect();
    for capture in captures {
        assert_eq!(capture.join().unwrap()["written"], 50);
    }

    let rebuilt = tj_out(xdg.path(), proj.path(), &["rebuild-state"]);
    assert!(rebuilt.starts_with("rebuilt 101 events"), "{rebuilt}");

    // Every line parses, and each capture's lines form one unbroken run.
    let journal = read_events_jsonl(xdg.path());
    let sessions: Vec<String> = journal
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["type"] == "finding")
        .map(|v| v["meta"]["session_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(sessions.len(), 100);
    assert_eq!(sessions.windows(2).filter(|w| w[0] != w[1]).count(), 1);

    let state = tj_out(
        xdg.path(),
        proj.path(),
        &["state", "--session", "s-a", "--prefer", &task],
    );
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["active"]["counts"]["finding"], 100);
}

/// The active task id of a plain `state --session` run.
fn plain_active(xdg: &std::path::Path, proj: &std::path::Path, session: &str) -> serde_json::Value {
    let raw = tj_out(xdg, proj, &["state", "--session", session]);
    serde_json::from_str::<serde_json::Value>(&raw).unwrap()["active"]["task_id"].clone()
}

#[test]
fn a_wholly_dropped_last_group_keeps_the_previous_task() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let a = tj_out(xdg.path(), proj.path(), &["create", "A"]);
    let b = tj_out(xdg.path(), proj.path(), &["create", "B"]);

    let input = serde_json::json!({"tasks": [
        {"task": {"id": a}, "entries": [{"type": "finding", "text": "A works"}]},
        {"task": {"id": b}, "entries": [
            {"type": "decision", "text": "B without why", "decided_by": "user", "grew_from": "g"}]}
    ]});
    let out = capture_out(xdg.path(), proj.path(), "s1", &input.to_string());

    assert_eq!(out["written"], 1, "{out}");
    assert_eq!(out["state"]["active"]["task_id"], a.as_str());
    assert_eq!(
        plain_active(xdg.path(), proj.path(), "s1"),
        out["state"]["active"]["task_id"]
    );
}

#[test]
fn a_line_only_last_group_keeps_the_previous_task() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let b = tj_out(xdg.path(), proj.path(), &["create", "B", "--line", &line]);
    let a = tj_out(xdg.path(), proj.path(), &["create", "A"]);

    let input = serde_json::json!({"tasks": [
        {"task": {"id": a}, "entries": [{"type": "finding", "text": "A works"}]},
        {"task": {"id": b}, "entries": [
            {"type": "decision", "text": "One auth client", "why": "w", "decided_by": "user",
             "grew_from": "g", "for_line": true}]}
    ]});
    let out = capture_out(xdg.path(), proj.path(), "s1", &input.to_string());

    assert_eq!(out["written"], 2, "{out}");
    assert_eq!(out["state"]["active"]["task_id"], a.as_str());
    assert_eq!(
        plain_active(xdg.path(), proj.path(), "s1"),
        out["state"]["active"]["task_id"]
    );
}

/// The `## Line decisions` section of a brief, up to the next section.
fn line_decisions(brief: &str) -> &str {
    let start = brief.find("## Line decisions").expect(brief);
    let rest = &brief[start..];
    let end = rest[1..].find("\n## ").map_or(rest.len(), |i| i + 1);

    &rest[..end]
}

#[test]
fn a_captured_decision_that_supersedes_a_line_decision_retires_it() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let line = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Auth", "--kind", "line"],
    );
    let task = tj_out(xdg.path(), proj.path(), &["create", "B", "--line", &line]);
    let old = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &line,
            "--type",
            "decision",
            "--text",
            "Keep sessions in cookies",
            "--why",
            "w",
            "--decided-by",
            "user",
        ],
    );

    let input = serde_json::json!({"tasks": [
        {"task": {"id": task}, "entries": [
            {"type": "decision", "text": "Keep sessions in JWT", "why": "w", "decided_by": "user",
             "grew_from": "g", "for_line": true, "supersedes": old}]}
    ]});
    let out = capture_out(xdg.path(), proj.path(), "s1", &input.to_string());
    assert_eq!(out["written"], 1, "{out}");

    let brief = tj_out(xdg.path(), proj.path(), &["brief", &task]);
    let decisions = line_decisions(&brief);
    assert!(decisions.contains("Keep sessions in JWT"), "{brief}");
    assert!(!decisions.contains("Keep sessions in cookies"), "{brief}");

    // A replay from the journal reaches the same state.
    tj_out(xdg.path(), proj.path(), &["rebuild-state"]);
    let brief = tj_out(xdg.path(), proj.path(), &["brief", &task]);
    assert!(
        !line_decisions(&brief).contains("Keep sessions in cookies"),
        "{brief}"
    );
}

#[test]
fn excerpt_prints_one_line_of_json() {
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("session.jsonl");
    let lines = [
        r#"{"type":"user","timestamp":"2026-12-12T10:00:00.000Z","isSidechain":false,"origin":{"kind":"human"},"message":{"role":"user","content":"old words"}}"#,
        r#"{"type":"user","timestamp":"2026-12-12T10:01:00.000Z","isSidechain":false,"origin":{"kind":"human"},"message":{"role":"user","content":"keep the index in sqlite"}}"#,
        r#"{"type":"user","timestamp":"2026-12-12T10:01:10.000Z","isSidechain":false,"isMeta":true,"origin":{"kind":"peer"},"message":{"role":"user","content":"PEER REPORT"}}"#,
        r#"{"type":"assistant","timestamp":"2026-12-12T10:02:00.000Z","isSidechain":false,"message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Решено: sqlite."}]}}"#,
    ];
    std::fs::write(&transcript, lines.join("\n")).unwrap();

    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .args(["excerpt", "--transcript"])
        .arg(&transcript)
        .args(["--from", "2026-12-12T10:00:30Z"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), 1, "{out}");

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["text"],
        "user: keep the index in sqlite\n\nassistant: Решено: sqlite."
    );
    assert_eq!(v["to"], "2026-12-12T10:02:00.000Z");
    assert_eq!(v["compacted"], serde_json::Value::Null);

    // --max-chars cuts from the front, on a reply boundary.
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .args(["excerpt", "--transcript"])
        .arg(&transcript)
        .args(["--from", "", "--max-chars", "30"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["text"], "assistant: Решено: sqlite.");
}

#[test]
fn excerpt_reports_a_missing_transcript() {
    Command::cargo_bin("task-journal")
        .unwrap()
        .args([
            "excerpt",
            "--transcript",
            "/no/such/session.jsonl",
            "--from",
            "",
        ])
        .assert()
        .failure()
        .stderr(contains("cannot open transcript"));
}

/// An old data dir (what versions before 1.0 left) plus the project dir
/// whose hash names its `events/<hash>.jsonl`. Only temp dirs: these tests
/// never see the real data dir.
fn old_data_dir() -> (assert_fs::TempDir, assert_fs::TempDir) {
    let data = assert_fs::TempDir::new().unwrap();
    let project = assert_fs::TempDir::new().unwrap();
    let hash = tj_core::project_hash::from_path(project.path()).unwrap();
    let line = |task: &str, ts: &str, kind: &str, text: &str| {
        serde_json::json!({"task_id": task, "timestamp": ts, "type": kind, "text": text})
            .to_string()
    };
    let events = [
        line(
            "tj-old1",
            "2026-01-01T10:00:00Z",
            "open",
            "Фабрика шаблонов",
        ),
        line(
            "tj-old1",
            "2026-01-02T10:00:00Z",
            "decision",
            "Use the Factory",
        ),
        line(
            "tj-old2",
            "2026-01-03T10:00:00Z",
            "finding",
            "Cache is stale",
        ),
    ]
    .join("\n");
    let write = |rel: &str, bytes: &[u8]| {
        let path = data.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    write(&format!("events/{hash}.jsonl"), events.as_bytes());
    write(&format!("state/{hash}.sqlite"), b"state");
    write("chronicle/day.md", b"chronicle");
    write("memory.sqlite", b"memory");
    write("memory.sqlite-wal", b"wal");
    write("v2/events/new.jsonl", b"new");

    (data, project)
}

fn archives_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("archive-") && n.ends_with(".tar.gz"))
        })
        .collect()
}

#[test]
fn archive_then_verify_then_delete() {
    let (data, project) = old_data_dir();

    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .arg("archive")
        .arg("--delete")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();

    let archives = archives_in(data.path());
    assert_eq!(archives.len(), 1, "{archives:?}");
    assert!(out.contains("5 files"), "{out}");
    assert!(out.contains(archives[0].to_str().unwrap()), "{out}");
    assert!(out.contains("deleted"), "{out}");
    for gone in [
        "events",
        "state",
        "chronicle",
        "memory.sqlite",
        "memory.sqlite-wal",
    ] {
        assert!(!data.path().join(gone).exists(), "{gone} should be gone");
    }
    assert_eq!(
        std::fs::read(data.path().join("v2/events/new.jsonl")).unwrap(),
        b"new"
    );

    // The old journal is still searchable, from inside the archive.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(project.path())
        .args(["search", "--archive", "фабрика"])
        .assert()
        .success()
        .stdout(contains("tj-old1").and(contains("Фабрика шаблонов")));
}

#[test]
fn archive_without_delete_keeps_sources() {
    let (data, _project) = old_data_dir();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .arg("archive")
        .assert()
        .success()
        .stdout(contains("5 files").and(contains("deleted").not()));

    assert_eq!(archives_in(data.path()).len(), 1);
    assert!(data.path().join("events").is_dir());
    assert!(data.path().join("memory.sqlite-wal").is_file());
}

#[test]
fn archive_of_a_data_dir_with_nothing_old_says_so() {
    let data = assert_fs::TempDir::new().unwrap();
    std::fs::create_dir_all(data.path().join("v2/events")).unwrap();
    std::fs::write(data.path().join("v2/events/new.jsonl"), b"new").unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .args(["archive", "--delete"])
        .assert()
        .success()
        .stdout(contains("nothing to archive"));

    assert!(archives_in(data.path()).is_empty());
    assert!(data.path().join("v2/events/new.jsonl").is_file());
}

#[test]
fn search_archive_reads_the_old_log_and_needs_a_query() {
    let (data, project) = old_data_dir();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(project.path())
        .args(["search", "--archive", "FACTORY"])
        .assert()
        .success()
        .stdout(contains(
            "tj-old1\t2026-01-02T10:00:00Z\tdecision\tUse the Factory",
        ));

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(project.path())
        .args(["search", "--archive", ""])
        .assert()
        .failure()
        .stderr(contains("empty query"));
}

#[test]
fn brief_of_an_old_id_prints_its_archive_history() {
    let (data, project) = old_data_dir();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(project.path())
        .args(["brief", "tj-old1"])
        .assert()
        .success()
        .stdout(
            contains("# tj-old1 (archive, read-only)")
                .and(contains("- 2026-01-01T10:00:00Z open: Фабрика шаблонов"))
                .and(contains("- 2026-01-02T10:00:00Z decision: Use the Factory")),
        );

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(project.path())
        .args(["brief", "tj-never-existed"])
        .assert()
        .failure()
        .stderr(contains("task not found: tj-never-existed"));
}

/// A git repo `repo` with one commit and a linked worktree `wt` beside it.
fn repo_with_worktree(base: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let main = base.join("repo");
    let wt = base.join("wt");
    std::fs::create_dir_all(&main).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&main)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    git(&["worktree", "add", "-q", wt.to_str().unwrap()]);

    (main, wt)
}

#[test]
fn an_old_worktree_journal_is_read_from_the_main_checkout() {
    let data = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let (main, wt) = repo_with_worktree(base.path());
    // Before 1.0 a worktree had a journal of its own, named by its own path.
    // Hashed as 0.32 did: `dunce` drops the `\\?\` prefix on Windows.
    let wt_hash = tj_core::project_hash::hash_of(&dunce::canonicalize(&wt).unwrap());
    let other = data.path().join("events/0123456789abcdef.jsonl");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    let line = |task: &str, text: &str| {
        serde_json::json!({"task_id": task, "timestamp": "2026-01-01T10:00:00Z",
                           "type": "open", "text": text})
        .to_string()
    };
    std::fs::write(
        data.path().join(format!("events/{wt_hash}.jsonl")),
        line("tj-oldlace", "Shoe lace template"),
    )
    .unwrap();
    std::fs::write(&other, line("tj-elsewhere", "Lace of another project")).unwrap();
    let tj = || {
        let mut cmd = Command::cargo_bin("task-journal").unwrap();
        cmd.env("TASK_JOURNAL_DATA_DIR", data.path())
            .current_dir(&main);
        cmd
    };

    tj().args(["search", "--archive", "lace"])
        .assert()
        .success()
        .stdout(contains("tj-oldlace").and(contains("tj-elsewhere").not()))
        .stderr("");
    // With no hit in its own old logs, every old log, and it says whose they may be.
    tj().args(["search", "--archive", "another"])
        .assert()
        .success()
        .stdout(contains("tj-elsewhere"))
        .stderr(contains("other old logs").and(contains("another project")));
    tj().args(["search", "--archive", "--all-projects", "lace"])
        .assert()
        .success()
        .stdout(contains("tj-oldlace").and(contains("tj-elsewhere")));
    tj().args(["brief", "tj-oldlace"])
        .assert()
        .success()
        .stdout(contains("# tj-oldlace (archive, read-only)"));

    // Packed into the archive and deleted, the old lines still read.
    tj().args(["archive", "--delete"]).assert().success();
    assert!(!data.path().join("events").exists());
    tj().args(["brief", "tj-elsewhere"])
        .assert()
        .success()
        .stdout(contains("Lace of another project"));
    tj().args(["search", "--archive", "lace"])
        .assert()
        .success()
        .stdout(contains("tj-oldlace"));
}

#[test]
fn archive_refuses_a_data_dir_that_is_not_an_old_journal() {
    let data = assert_fs::TempDir::new().unwrap();
    std::fs::create_dir_all(data.path().join("Documents")).unwrap();
    std::fs::write(data.path().join("Documents/thesis.txt"), b"my thesis").unwrap();
    std::fs::write(data.path().join(".bashrc"), b"export X=1").unwrap();

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .args(["archive", "--delete"])
        .assert()
        .failure()
        .stderr(contains("does not look like a journal"));

    assert!(archives_in(data.path()).is_empty());
    assert!(data.path().join("Documents/thesis.txt").is_file());
    assert!(data.path().join(".bashrc").is_file());
}

#[test]
fn archive_refuses_a_local_like_dir() {
    let data = assert_fs::TempDir::new().unwrap();
    local_like_dir(data.path());

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .args(["archive", "--delete"])
        .assert()
        .failure()
        .stderr(contains("does not look like a journal"));

    assert!(archives_in(data.path()).is_empty());
    assert!(data.path().join("bin/tool").is_file());
    assert!(data.path().join("state/nvim/shada/main.shada").is_file());
}

#[test]
fn export_masks_secrets_of_old_entries_and_hides_the_home_dir() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task_id = tj_out(xdg.path(), proj.path(), &["create", "Export masking"]);

    // An entry written before the journal masked secrets: straight into the log.
    let mut old = tj_core::event::Event::new(
        task_id.clone(),
        tj_core::event::EventType::Finding,
        tj_core::event::Author::Agent,
        tj_core::event::Source::Cli,
        "the key AKIAIOSFODNN7EXAMPLE sits in /home/tester/www/app/.env".into(),
    );
    old.refs.files = vec!["/home/tester/www/app/.env".into()];
    append_jsonl_line(xdg.path(), &serde_json::to_string(&old).unwrap());

    for format in ["md", "json", "html"] {
        let out = Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .env("HOME", "/home/tester")
            .current_dir(proj.path())
            .args(["export", "--format", format])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let out = String::from_utf8(out).unwrap();

        assert!(!out.contains("AKIAIOSFODNN7EXAMPLE"), "{format}: {out}");
        assert!(out.contains("[redacted]"), "{format}: {out}");
        if cfg!(unix) {
            assert!(!out.contains("/home/tester"), "{format}: {out}");
            assert!(out.contains("~/www/app/.env"), "{format}: {out}");
        }
    }
}

#[test]
fn a_failed_capture_keeps_no_secret_in_its_reason() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();

    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "capture",
            "--session",
            "s1",
            "--from",
            "2026-12-13T10:00:00Z",
            "--to",
            "2026-12-13T10:05:00Z",
            "--failed",
            "the capture failed (the reply held no capture JSON): \"export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789\"",
        ],
    );

    let runs = captures_json(xdg.path(), proj.path(), &[]);
    let failed = runs[0]["failed"].as_str().unwrap();
    assert!(!failed.contains("ghp_"), "{failed}");
    assert!(failed.contains("GITHUB_TOKEN=[redacted]"), "{failed}");
}

fn decide(
    xdg: &std::path::Path,
    proj: &std::path::Path,
    task: &str,
    text: &str,
    by: &str,
    prs: &str,
) {
    let mut args = vec![
        "event",
        task,
        "--type",
        "decision",
        "--text",
        text,
        "--why",
        "it fits",
        "--decided-by",
        by,
    ];
    if !prs.is_empty() {
        args.extend(["--prs", prs]);
    }
    tj_out(xdg, proj, &args);
}

#[test]
fn why_lists_the_decisions_about_a_pr_or_a_file() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Why task"]);
    decide(
        xdg.path(),
        proj.path(),
        &task,
        "Send the brief once",
        "agent",
        "#71",
    );
    decide(
        xdg.path(),
        proj.path(),
        &task,
        "Keep register.tsx small",
        "user",
        "",
    );

    let by_pr = tj_out(xdg.path(), proj.path(), &["why", "71"]);
    assert!(by_pr.contains("Send the brief once"), "{by_pr}");
    assert!(by_pr.contains("Why: it fits"), "{by_pr}");
    assert!(!by_pr.contains("register.tsx"), "{by_pr}");

    let by_file = tj_out(xdg.path(), proj.path(), &["why", "register.tsx"]);
    assert!(by_file.contains("Keep register.tsx small"), "{by_file}");

    let none = tj_out(xdg.path(), proj.path(), &["why", "nothing.rs"]);
    assert_eq!(none, "Nothing here is about nothing.rs.");

    // A folder with no journal gets an answer and no empty state DB.
    let elsewhere = assert_fs::TempDir::new().unwrap();
    let state = xdg.path().join("task-journal").join("v2").join("state");
    let before = std::fs::read_dir(&state).unwrap().count();
    tj_out(xdg.path(), elsewhere.path(), &["why", "x.rs"]);
    tj_out(xdg.path(), elsewhere.path(), &["decisions"]);
    assert_eq!(std::fs::read_dir(&state).unwrap().count(), before);
}

#[test]
fn decisions_lists_the_agents_calls_since_a_day() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Decisions task"]);
    decide(xdg.path(), proj.path(), &task, "Agent call", "agent", "");
    decide(xdg.path(), proj.path(), &task, "User call", "user", "");

    let by_agent = tj_out(xdg.path(), proj.path(), &["decisions", "--by", "agent"]);
    assert!(by_agent.contains("Agent call"), "{by_agent}");
    assert!(!by_agent.contains("User call"), "{by_agent}");

    let all = tj_out(
        xdg.path(),
        proj.path(),
        &["decisions", "--since", "2000-01-01"],
    );
    assert!(
        all.contains("Agent call") && all.contains("User call"),
        "{all}"
    );

    let later = tj_out(
        xdg.path(),
        proj.path(),
        &["decisions", "--since", "2999-01-01"],
    );
    assert_eq!(later, "No decisions here.");

    let everywhere = tj_out(
        xdg.path(),
        proj.path(),
        &["decisions", "--all-projects", "--by", "user"],
    );
    assert!(everywhere.contains("User call"), "{everywhere}");

    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(proj.path())
        .args(["decisions", "--since", "yesterday"])
        .assert()
        .failure();
}

#[test]
fn brief_since_shows_only_what_is_new() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Since task"]);
    tj_out(
        xdg.path(),
        proj.path(),
        &["event", &task, "--type", "finding", "--text", "A new fact"],
    );

    let all = tj_out(
        xdg.path(),
        proj.path(),
        &["brief", &task, "--since", "2000-01-01T00:00:00Z"],
    );
    assert!(
        all.contains("Back to this task: what is new since"),
        "{all}"
    );
    assert!(all.contains("A new fact"), "{all}");

    let none = tj_out(
        xdg.path(),
        proj.path(),
        &["brief", &task, "--since", "2999-01-01T00:00:00Z"],
    );
    assert!(none.contains("nothing new since"), "{none}");
    assert!(!none.contains("A new fact"), "{none}");
}

/// The `amend` entries of the journal that mark `id`, oldest first.
fn marks_of(xdg: &std::path::Path, id: &str) -> Vec<serde_json::Value> {
    read_events_jsonl(xdg)
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["type"] == "amend" && v["meta"]["decision"] == id)
        .collect()
}

/// A line and a task in it.
fn line_and_task(xdg: &std::path::Path, proj: &std::path::Path) -> (String, String) {
    let line = tj_out(xdg, proj, &["create", "World", "--kind", "line"]);
    let task = tj_out(xdg, proj, &["create", "Fonts", "--line", &line]);
    (line, task)
}

#[test]
fn mark_gives_a_decision_files_and_a_topic() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());
    let decision = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Templates are en, ru, hy only",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );

    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "mark",
            &decision,
            "--files",
            "templates/,./packages/fonts/",
            "--topic",
            " Templates ",
        ],
    );
    let first = marks_of(xdg.path(), &decision);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["task_id"], task.as_str());
    assert_eq!(
        first[0]["meta"]["files"],
        serde_json::json!(["templates/", "packages/fonts/"])
    );
    assert_eq!(first[0]["meta"]["topic"], "templates");

    // Only a topic: the files stay.
    tj_out(
        xdg.path(),
        proj.path(),
        &["mark", &decision, "--topic", "fonts"],
    );
    let second = &marks_of(xdg.path(), &decision)[1];
    assert_eq!(
        second["meta"]["files"],
        serde_json::json!(["templates/", "packages/fonts/"])
    );
    assert_eq!(second["meta"]["topic"], "fonts");
}

#[test]
fn mark_gives_a_task_its_topic() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());

    tj_out(
        xdg.path(),
        proj.path(),
        &["mark", &task, "--topic", "Harry"],
    );

    let amend = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["type"] == "amend" && v["task_id"] == task.as_str())
        .expect("an amend on the task");
    assert_eq!(amend["meta"]["topic"], "harry");
    assert!(amend["meta"].get("decision").is_none(), "{amend}");
}

#[test]
fn mark_refuses_files_on_a_task() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());
    let before = journal_line_count(xdg.path());

    let err = tj_fail(xdg.path(), proj.path(), &["mark", &task, "--files", "a.rs"]);
    assert!(err.contains("files mark a decision, not a task"), "{err}");
    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn mark_refuses_a_topic_on_a_task_in_no_line() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Loose"]);
    let before = journal_line_count(xdg.path());

    let err = tj_fail(xdg.path(), proj.path(), &["mark", &task, "--topic", "x"]);
    assert!(err.contains("a topic groups the tasks of a line"), "{err}");
    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn mark_names_an_unknown_id() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    line_and_task(xdg.path(), proj.path());
    let before = journal_line_count(xdg.path());

    let err = tj_fail(
        xdg.path(),
        proj.path(),
        &["mark", "tj-nope", "--topic", "x"],
    );
    assert!(err.contains("no decision or task tj-nope here"), "{err}");
    assert_eq!(journal_line_count(xdg.path()), before);
}

#[test]
fn event_keeps_a_topic_on_a_decision() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());

    let id = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "One font",
            "--why",
            "size",
            "--decided-by",
            "agent",
            "--topic",
            " Fonts ",
        ],
    );

    let entry = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["event_id"] == id.as_str())
        .unwrap();
    assert_eq!(entry["meta"]["topic"], "fonts");
}

#[test]
fn captures_lists_a_rule_without_a_mark() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());

    let input = serde_json::json!({"tasks": [{
        "task": {"id": task},
        "entries": [{
            "type": "decision", "text": "Templates are en, ru and hy only",
            "why": "the owner said so", "decided_by": "user", "grew_from": "fonts",
            "for_line": true
        }]
    }]});
    let out = capture_out(xdg.path(), proj.path(), "s1", &input.to_string());
    assert_eq!(
        out["unmarked"],
        serde_json::json!(["Templates are en, ru and hy only"])
    );

    let runs = captures_json(xdg.path(), proj.path(), &[]);
    assert_eq!(
        runs[0]["unmarked"],
        serde_json::json!(["Templates are en, ru and hy only"])
    );
    let text = tj_out(xdg.path(), proj.path(), &["captures"]);
    assert!(
        text.contains("rule without a mark: Templates are en, ru and hy only"),
        "{text}"
    );
}

#[test]
fn why_lists_the_tasks_then_the_decisions() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (line, task) = line_and_task(xdg.path(), proj.path());
    tj_out(
        xdg.path(),
        proj.path(),
        &["event", &line, "--type", "finding", "--text", "x"],
    );
    decide(
        xdg.path(),
        proj.path(),
        &task,
        "Send the brief once",
        "agent",
        "#71",
    );
    let other = tj_out(
        xdg.path(),
        proj.path(),
        &["create", "Review", "--goal", "Read PR 71"],
    );
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &other,
            "--type",
            "finding",
            "--text",
            "PR #71 needs a test",
        ],
    );

    let out = tj_out(xdg.path(), proj.path(), &["why", "71"]);
    let (tasks, decisions) = out.split_once("\n\n").expect(&out);
    assert!(tasks.starts_with("Tasks:\n"), "{out}");
    assert!(
        tasks.contains(&format!("task {task} [open]: Fonts")),
        "{out}"
    );
    assert!(tasks.contains(&format!("Line: {line} World")), "{out}");
    assert!(
        tasks.contains(&format!("task {other} [open]: Review")),
        "{out}"
    );
    assert!(tasks.contains("Goal: Read PR 71"), "{out}");
    assert!(decisions.contains("Send the brief once"), "{out}");
}

#[test]
fn why_finds_a_decision_by_its_marks_folder() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());
    let decision = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Templates are en, ru, hy only",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );
    tj_out(
        xdg.path(),
        proj.path(),
        &["mark", &decision, "--files", "templates/"],
    );

    let out = tj_out(xdg.path(), proj.path(), &["why", "templates/hy/index.html"]);
    assert!(out.contains("Templates are en, ru, hy only"), "{out}");
    assert!(out.contains("Mark: templates/"), "{out}");
}

#[test]
fn decisions_lists_the_unmarked_rules() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (line, task) = line_and_task(xdg.path(), proj.path());
    decide(xdg.path(), proj.path(), &line, "Bare line rule", "user", "");
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &line,
            "--type",
            "decision",
            "--text",
            "Marked line rule",
            "--why",
            "w",
            "--decided-by",
            "user",
            "--topic",
            "fonts",
        ],
    );
    decide(xdg.path(), proj.path(), &task, "A task call", "agent", "");

    let unmarked = tj_out(
        xdg.path(),
        proj.path(),
        &["decisions", "--rules", "--unmarked"],
    );
    assert!(unmarked.contains("Bare line rule"), "{unmarked}");
    assert!(!unmarked.contains("Marked line rule"), "{unmarked}");
    assert!(!unmarked.contains("A task call"), "{unmarked}");

    let rules = tj_out(xdg.path(), proj.path(), &["decisions", "--rules"]);
    assert!(
        rules.contains("Bare line rule") && rules.contains("Marked line rule"),
        "{rules}"
    );
    assert!(!rules.contains("A task call"), "{rules}");
}

#[test]
fn decisions_lists_every_unmarked_rule() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let (line, _task) = line_and_task(xdg.path(), proj.path());
    for i in 0..25 {
        decide(
            xdg.path(),
            proj.path(),
            &line,
            &format!("Rule {i:02}"),
            "user",
            "",
        );
    }

    let unmarked = tj_out(
        xdg.path(),
        proj.path(),
        &["decisions", "--rules", "--unmarked"],
    );
    for i in 0..25 {
        assert!(unmarked.contains(&format!("Rule {i:02}")), "{unmarked}");
    }

    let latest = tj_out(xdg.path(), proj.path(), &["decisions", "--rules"]);
    assert!(!latest.contains("Rule 00"), "{latest}");
}

#[test]
fn rules_prints_the_root_and_the_rules() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    std::fs::create_dir_all(proj.path().join(".git")).unwrap();
    std::fs::write(
        proj.path().join(".git").join("HEAD"),
        "ref: refs/heads/main\n",
    )
    .unwrap();
    std::fs::create_dir_all(proj.path().join("src")).unwrap();
    let root = dunce::canonicalize(proj.path()).unwrap();

    // No journal yet: no rules, and the root all the same.
    let empty: serde_json::Value =
        serde_json::from_str(&tj_out(xdg.path(), &proj.path().join("src"), &["rules"])).unwrap();
    assert_eq!(empty["schema"], "tj-rules/1");
    assert_eq!(empty["root"], root.display().to_string());
    assert_eq!(empty["rules"], serde_json::json!([]));

    let (line, _task) = line_and_task(xdg.path(), proj.path());
    let rule = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &line,
            "--type",
            "decision",
            "--text",
            "Templates are en, ru, hy only",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
            "--topic",
            "templates",
        ],
    );
    let full = root.join("templates").join("");
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "mark",
            &rule,
            "--files",
            &format!("{},packages/fonts/", full.display()),
        ],
    );

    let out = tj_out(xdg.path(), &proj.path().join("src"), &["rules"]);
    assert_eq!(out.lines().count(), 1, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["root"], root.display().to_string());
    let r = &v["rules"][0];
    assert_eq!(r["id"], rule.as_str());
    assert_eq!(r["line"], line.as_str());
    assert_eq!(r["line_title"], "World");
    assert_eq!(r["text"], "Templates are en, ru, hy only");
    assert_eq!(r["why"], "the owner said so");
    assert_eq!(
        r["files"],
        serde_json::json!(["templates/", "packages/fonts/"])
    );
    assert_eq!(r["topic"], "templates");
}

/// A git working copy in `proj`: its root for the marks.
fn git_root(proj: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::create_dir_all(proj.join("src")).unwrap();

    dunce::canonicalize(proj).unwrap()
}

#[test]
fn a_full_path_is_kept_from_the_root() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let root = git_root(proj.path());
    let (_line, task) = line_and_task(xdg.path(), proj.path());
    let decision = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Templates are en, ru, hy only",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );

    // A mark given with a full path, from a folder inside the copy.
    let full = format!("{}/", root.join("templates").display());
    tj_out(
        xdg.path(),
        &proj.path().join("src"),
        &["mark", &decision, "--files", &format!("{full},src/a.rs")],
    );
    assert_eq!(
        marks_of(xdg.path(), &decision)[0]["meta"]["files"],
        serde_json::json!(["templates/", "src/a.rs"])
    );

    // An entry of a capture.
    let input = serde_json::json!({"tasks": [{
        "task": {"id": task},
        "entries": [{"type": "finding", "text": "Fonts load late",
                     "files": [root.join("src").join("b.rs").display().to_string()]}],
        "checkpoint": null, "close": null
    }]});
    capture_out(xdg.path(), proj.path(), "s1", &input.to_string());
    let finding = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["type"] == "finding")
        .unwrap();
    assert_eq!(finding["refs"]["files"], serde_json::json!(["src/b.rs"]));
}

#[test]
fn why_takes_a_full_path_from_the_root() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let root = git_root(proj.path());
    let (_line, task) = line_and_task(xdg.path(), proj.path());
    let decision = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Sources stay small",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );
    tj_out(
        xdg.path(),
        proj.path(),
        &["mark", &decision, "--files", "src/"],
    );

    let inside = root.join("src").join("a.rs").display().to_string();
    let out = tj_out(xdg.path(), proj.path(), &["why", &inside]);
    assert!(out.contains("Sources stay small"), "{out}");

    let deeper = root.join("crates").join("x").join("src").join("a.rs");
    let out = tj_out(
        xdg.path(),
        proj.path(),
        &["why", &deeper.display().to_string()],
    );
    assert!(out.starts_with("Nothing here is about"), "{out}");
}

#[cfg(unix)]
#[test]
fn rules_names_the_root_as_the_folder_was_opened_too() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let real = base.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let root = git_root(&real);
    let link = base.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("PWD", link.join("src"))
        .current_dir(link.join("src"))
        .arg("rules")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["root"], root.display().to_string());
    assert_eq!(
        v["roots"],
        serde_json::json!([root.display().to_string(), link.display().to_string()])
    );

    // Opened by its real path, the root is named once.
    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("PWD", root.join("src"))
        .current_dir(root.join("src"))
        .arg("rules")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["roots"], serde_json::json!([root.display().to_string()]));
}

#[cfg(unix)]
#[test]
fn rules_name_a_worktree_inside_the_project_as_the_folder_was_opened_too() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let (main, _beside) = repo_with_worktree(base.path());
    let main = dunce::canonicalize(&main).unwrap();
    let ok = std::process::Command::new("git")
        .args(["worktree", "add", "-q", ".claude/worktrees/x"])
        .current_dir(&main)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git worktree add");
    let link = base.path().join("link");
    std::os::unix::fs::symlink(&main, &link).unwrap();

    let out = Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("PWD", &link)
        .current_dir(&link)
        .arg("rules")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let roots: Vec<String> = serde_json::from_value(v["roots"].clone()).unwrap();
    let through = link.join(".claude/worktrees/x").display().to_string();
    assert!(roots.contains(&through), "{roots:?}");
}

#[cfg(unix)]
#[test]
fn a_full_path_through_a_link_is_kept_from_the_root() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let real = base.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let root = git_root(&real);
    let link = base.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let (_line, task) = line_and_task(xdg.path(), &root);
    let decision = tj_out(
        xdg.path(),
        &root,
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Templates are en, ru, hy only",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );

    // Marked from the folder opened through the link, in its spelling.
    let through = format!("{}/templates/", link.display());
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .env("PWD", &link)
        .current_dir(&link)
        .args(["mark", &decision, "--files", &through])
        .assert()
        .success();
    assert_eq!(
        marks_of(xdg.path(), &decision)[0]["meta"]["files"],
        serde_json::json!(["templates/"])
    );

    let out = tj_out(xdg.path(), &root, &["why", "templates/x.html"]);
    assert!(out.contains("Templates are en, ru, hy only"), "{out}");
}

#[test]
fn why_asks_a_path_from_a_subfolder_from_the_root() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let root = git_root(proj.path());
    std::fs::create_dir_all(root.join("crates/core")).unwrap();
    std::fs::write(root.join("crates/core/x.rs"), "").unwrap();
    let (_line, task) = line_and_task(xdg.path(), proj.path());
    let decision = tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Core stays pure",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );
    tj_out(
        xdg.path(),
        proj.path(),
        &["mark", &decision, "--files", "crates/core/x.rs"],
    );

    let out = tj_out(xdg.path(), &root.join("crates"), &["why", "core/x.rs"]);
    assert!(out.contains("Core stays pure"), "{out}");
}

#[test]
fn a_path_into_a_worktree_inside_the_project_is_kept_from_its_root() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let (main, _beside) = repo_with_worktree(base.path());
    let main = dunce::canonicalize(&main).unwrap();
    let nested = main.join(".claude").join("worktrees").join("x");
    let ok = std::process::Command::new("git")
        .args(["worktree", "add", "-q", nested.to_str().unwrap()])
        .current_dir(&main)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git worktree add");
    let (_line, task) = line_and_task(xdg.path(), &main);
    let decision = tj_out(
        xdg.path(),
        &main,
        &[
            "event",
            &task,
            "--type",
            "decision",
            "--text",
            "Templates are en, ru, hy only",
            "--why",
            "the owner said so",
            "--decided-by",
            "user",
        ],
    );

    tj_out(
        xdg.path(),
        &main,
        &[
            "mark",
            &decision,
            "--files",
            ".claude/worktrees/x/templates/",
        ],
    );
    assert_eq!(
        marks_of(xdg.path(), &decision)[0]["meta"]["files"],
        serde_json::json!(["templates/"])
    );

    // The mod matches a file read in the worktree from the worktree's root.
    let rules: serde_json::Value =
        serde_json::from_str(&tj_out(xdg.path(), &main, &["rules"])).unwrap();
    let roots: Vec<String> = serde_json::from_value(rules["roots"].clone()).unwrap();
    assert!(roots.contains(&nested.display().to_string()), "{roots:?}");
}

#[test]
fn a_capture_from_a_removed_worktree_keeps_its_paths_from_that_worktree() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let (main, _beside) = repo_with_worktree(base.path());
    let main = dunce::canonicalize(&main).unwrap();
    let gone = main.join(".claude/worktrees/x");
    let input = serde_json::json!({"tasks": [{
        "task": {"new": {"title": "Fix refresh", "goal": null, "line": null}},
        "entries": [{"type": "finding", "text": "The token expires early",
                     "files": [format!("{}/src/b.rs", gone.display())]}]
    }]});

    // The session ran in a worktree that is gone: the mod names its folder.
    Command::cargo_bin("task-journal")
        .unwrap()
        .env("XDG_DATA_HOME", xdg.path())
        .current_dir(&main)
        .args(["capture", "--session", "s", "--transcript", "/t/s.jsonl"])
        .args([
            "--from",
            "2026-12-12T10:00:00Z",
            "--to",
            "2026-12-12T10:05:00Z",
        ])
        .args(["--gone", gone.to_str().unwrap()])
        .write_stdin(input.to_string())
        .assert()
        .success();

    let finding = read_events_jsonl(xdg.path())
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|e| e["type"] == "finding")
        .expect("the finding");
    assert_eq!(finding["refs"]["files"], serde_json::json!(["src/b.rs"]));
}

#[test]
fn search_finds_cyrillic_words_in_any_case() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let proj = assert_fs::TempDir::new().unwrap();
    let task = tj_out(xdg.path(), proj.path(), &["create", "Шаблоны писем"]);
    let task = task.trim();
    tj_out(
        xdg.path(),
        proj.path(),
        &[
            "event",
            task,
            "--type",
            "decision",
            "--why",
            "так сказал владелец",
            "--decided-by",
            "user",
            "--text",
            "Шаблоны только на трёх языках",
        ],
    );

    for query in ["языках", "ЯЗЫКАХ", "шаблоны", "трёх"] {
        let out = tj_out(xdg.path(), proj.path(), &["search", query]);
        assert!(out.contains(task), "{query}: {out}");
    }
    let none = tj_out(xdg.path(), proj.path(), &["search", "собака"]);
    assert!(!none.contains(task), "{none}");
}

#[test]
fn a_close_captured_long_after_its_segment_is_not_stamped_with_the_checkout_now() {
    let xdg = assert_fs::TempDir::new().unwrap();
    let base = assert_fs::TempDir::new().unwrap();
    let proj = dunce::canonicalize(base.path()).unwrap();
    for args in [
        &["init", "-q"][..],
        &["checkout", "-q", "-b", "feat/later"],
        &["commit", "-q", "--allow-empty", "-m", "x"],
    ] {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&proj)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
    let close = |to: &str| {
        let task = tj_out(xdg.path(), &proj, &["create", "T"]);
        let input = serde_json::json!({"tasks": [{"task": {"id": task.trim()},
            "close": {"outcome": "Shipped"}}]})
        .to_string();
        Command::cargo_bin("task-journal")
            .unwrap()
            .env("XDG_DATA_HOME", xdg.path())
            .env("PATH", path_without_claude())
            .current_dir(&proj)
            .args(["capture", "--session", "s", "--transcript", "/t/s.jsonl"])
            .args(["--from", "2026-12-12T10:00:00Z", "--to", to])
            .write_stdin(input)
            .assert()
            .success();
        let events = read_events_jsonl(xdg.path());
        let last = events.lines().last().unwrap().to_string();
        assert!(last.contains("\"close\""), "{last}");
        last
    };

    // A session's tail, captured an hour after it ended: the checkout may have moved.
    let hour_ago = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    assert!(!close(&hour_ago).contains("feat/later"));

    // A live capture: the checkout is the one the work ended in.
    let now = chrono::Utc::now().to_rfc3339();
    assert!(close(&now).contains("feat/later"));
}
