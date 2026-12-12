//! The plugin ships three JSON manifests that each carry a version, and
//! Claude Code uses them for different things: the marketplace entry decides
//! what `claude plugin update` offers, `plugin.json` names the installed
//! version, and `package.json` is what an npm install would report. They drifted
//! apart once (0.14.2 / 0.28.4 / 0.10.3) and the marketplace advertised a
//! three-month-old release. These tests pin them to the crate version.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("resolve repo root")
}

fn json_at(rel: &str) -> serde_json::Value {
    let path = repo_root().join(rel);
    let body = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("parse {rel}: {e}"))
}

#[test]
fn plugin_manifests_carry_the_crate_version() {
    let want = env!("CARGO_PKG_VERSION");

    let plugin = json_at("plugin/.claude-plugin/plugin.json");
    assert_eq!(plugin["version"], want, "plugin.json version is stale");

    let package = json_at("plugin/package.json");
    assert_eq!(package["version"], want, "plugin/package.json is stale");

    let market = json_at(".claude-plugin/marketplace.json");
    assert_eq!(
        market["metadata"]["version"], want,
        "marketplace metadata version is stale"
    );
    assert_eq!(
        market["plugins"][0]["version"], want,
        "marketplace plugin entry version is stale"
    );
}

/// `cargo publish` uploads tj-cli and tj-mcp with their `task-journal-core`
/// requirement taken from the version literal, which Cargo cannot inherit
/// from `workspace.package.version`. A stale literal ships binaries built
/// against the previous core release.
#[test]
fn internal_dependency_pins_carry_the_crate_version() {
    let want = format!("version = \"{}\"", env!("CARGO_PKG_VERSION"));

    for rel in [
        "Cargo.toml",
        "crates/tj-cli/Cargo.toml",
        "crates/tj-mcp/Cargo.toml",
    ] {
        let body = std::fs::read_to_string(repo_root().join(rel))
            .unwrap_or_else(|e| panic!("read {rel}: {e}"));

        let pins = body.lines().filter(|l| {
            l.contains("package = \"task-journal-") || l.trim_start().starts_with("task-journal-")
        });

        for line in pins {
            if line.contains("workspace = true") {
                continue;
            }
            assert!(
                line.contains(&want),
                "{rel}: internal dependency pin is stale: {line}"
            );
        }
    }
}

/// The MCP server is declared once, in `plugin.json`. A second declaration in
/// `plugin/.mcp.json` made Claude Code see the same stdio server twice.
#[test]
fn the_mcp_server_is_declared_exactly_once() {
    let plugin = json_at("plugin/.claude-plugin/plugin.json");
    assert!(
        plugin["mcpServers"]["task-journal"]["command"].is_string(),
        "plugin.json must declare the MCP server"
    );
    assert!(
        !repo_root().join("plugin/.mcp.json").exists(),
        "plugin/.mcp.json duplicates the plugin.json declaration"
    );
}

/// The server the plugin starts is told that the mod rides with it: only
/// then does it tell the agent not to write. A server added by hand gets no
/// such variable, and the agent keeps the journal itself.
#[test]
fn the_plugin_server_says_the_mod_is_on() {
    for rel in ["plugin/.claude-plugin/plugin.json", "plugin/package.json"] {
        let server = &json_at(rel)["mcpServers"]["task-journal"];

        assert_eq!(server["command"], "task-journal-mcp", "{rel}");
        assert_eq!(
            server["env"],
            serde_json::json!({"TASK_JOURNAL_MOD": "1"}),
            "{rel}"
        );
    }
}

/// Hooks are gone: the mod does the work. `hooks.json` only registers it, so
/// an install never runs `task-journal` from a classic hook entry.
#[test]
fn plugin_hooks_register_only_the_mod() {
    let hooks = json_at("plugin/hooks/hooks.json");
    let object = hooks.as_object().expect("hooks.json is an object");

    assert_eq!(object.len(), 1, "hooks.json has keys besides `modules`");
    assert_eq!(hooks["modules"], serde_json::json!(["./register.tsx"]));
}
