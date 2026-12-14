# Releasing

A checklist for every release of `task-journal` v0.X.Y.

## Pre-release (once per project)

1. **The GitHub repo exists**, with origin set.
2. **A crates.io account** exists → Settings → API Tokens → create a token `task-journal-publish` with the scopes `publish-new` and `publish-update` (without `publish-update`, new versions of crates that already exist are not published).
3. **GitHub Secrets** (Settings → Secrets and variables → Actions → New repository secret):
   - `CRATES_IO_TOKEN` = the token from step 2. `publish.yml` reads exactly this secret and passes it to cargo as the env `CARGO_REGISTRY_TOKEN`, so the error "`CARGO_REGISTRY_TOKEN is empty`" means `CRATES_IO_TOKEN` is not set.
4. **Crate names are checked**: `cargo search task-journal-core task-journal-cli task-journal-mcp` shows they are free. If one is taken, change it in that crate's Cargo.toml (`name = "..."`).

## Per-release flow

### 1. Preparation

```bash
# Make sure main is green
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check

# Bump the version in the workspace Cargo.toml (once: every crate inherits it through version.workspace = true)
# Edit Cargo.toml: version = "0.1.1" (or 0.2.0, 1.0.0, etc.)
#
# IMPORTANT: the plugin's version is NOT inherited from Cargo.toml. Sync it by hand,
# or `/plugin update` keeps showing the old version (see the history: 0.10.3 vs 0.12.0).
# Update to the same version:
#   - Cargo.toml [workspace.dependencies]      → tj-core version (cargo publish
#                                                 uploads it as the requirement on core)
#   - plugin/.claude-plugin/plugin.json        → "version"
#   - plugin/package.json                      → "version"
#   - .claude-plugin/marketplace.json          → metadata.version AND plugins[0].version
#
# Check (fails if any manifest or pin is behind):
cargo test -p task-journal-cli --test plugin_metadata

# The whole plugin: manifest, MCP declarations, frontmatter of skills and commands:
claude plugin validate plugin --json

git add Cargo.toml Cargo.lock plugin/.claude-plugin/plugin.json plugin/package.json .claude-plugin/marketplace.json
git commit -m "chore: bump version to v0.1.1"
git push
```

> **Do not forget the tag.** The version in `Cargo.toml` publishes nothing by itself.
> crates.io and the GitHub Release are triggered only by pushing the tag `vX.Y.Z`
> (step 2). If you bumped the version in a feature PR and merged it without a tag,
> the release did NOT go out, and crates.io falls behind.

### 2. Tag + push

```bash
git tag v0.1.1
git push origin v0.1.1
```

This triggers:
- **`.github/workflows/release.yml`**: builds pre-built binaries for Linux/macOS-x86_64/macOS-arm64/Windows and publishes a GitHub Release with the `tar.gz`/`.zip` files and `checksums.txt` attached.
- **`.github/workflows/publish.yml`**: publishes all 3 crates to crates.io (needs the `CRATES_IO_TOKEN` secret).

Both workflows first run their own `test` job (fmt, clippy `-D warnings`, `cargo test --workspace --all-targets`); if it is red, neither the binaries nor the crates are published.

### 3. Without the automatic publishing: by hand

```bash
cargo login   # paste crates.io token
cargo publish -p task-journal-core
sleep 60   # as in publish.yml: crates.io must index core first
cargo publish -p task-journal-cli
sleep 30
cargo publish -p task-journal-mcp
```

### 4. Check what went out

- The GitHub Releases page: https://github.com/Digital-Threads/Task-Journal/releases should have `v0.1.1` with 4 artifacts.
- crates.io: https://crates.io/crates/task-journal-core (and cli, mcp) should show version v0.1.1.

### 5. Update the README

On the first publication, add the badges:

```markdown
[![CI](https://github.com/Digital-Threads/Task-Journal/workflows/CI/badge.svg)](https://github.com/Digital-Threads/Task-Journal/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/task-journal-cli.svg)](https://crates.io/crates/task-journal-cli)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
```

## Post-release

For each next version:
- Go through step 1 in full: `Cargo.toml` (the workspace `version` and the `tj-core` pin) **and** the three plugin manifests, with `plugin_metadata` green
- `git tag vX.Y.Z && git push origin vX.Y.Z`
- CI does the rest

## Troubleshooting

| Symptom | What to check |
|---------|---------------|
| `cargo publish` fails with "name already taken" | The crate name is taken on crates.io. Change `name = "..."` in Cargo.toml to another one. |
| The release workflow did not start | The tag must start with `v` (for example `v0.1.0`, not `0.1.0` or `release-0.1.0`). |
| `cargo publish -p task-journal-cli` fails with "task-journal-core not found" | You did not wait `sleep 60` after publishing `task-journal-core`: retry in a minute. |
| A pre-built binary does not run on macOS ("killed") | Apple Silicon vs Intel: download the right target (`aarch64-apple-darwin` for M1/M2/M3, `x86_64-apple-darwin` for Intel). |
