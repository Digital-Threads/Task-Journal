# Task Journal

[![Crates.io](https://img.shields.io/crates/v/task-journal-cli.svg)](https://crates.io/crates/task-journal-cli)
[![CI](https://github.com/Digital-Threads/Task-Journal/workflows/CI/badge.svg)](https://github.com/Digital-Threads/Task-Journal/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/Digital-Threads/Task-Journal/branch/main/graph/badge.svg)](https://codecov.io/gh/Digital-Threads/Task-Journal)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

**The "why" memory for Claude Code.**

Two weeks after a coding session, the code remembers *what* you did. You don't remember *why*. Why did you reject the simpler approach? What did the failing test prove? What did you decide before the meeting interrupted you?

Task Journal records every hypothesis, decision, rejection, and piece of evidence as you (and Claude) work, then plays it back as a compact briefing the next time you open the task — so a fresh Claude session picks up with full context, not a blank slate.

## Demo

You ask Claude to fix a bug. While you work, Task Journal silently records the reasoning chain:

```
You:    "the auth middleware drops the token on refresh"

Claude: <investigates, finds the bug>
        ↓ recorded automatically:
        finding   — "src/auth/refresh.rs:42 — uses < instead of <=, off-by-one on expiry"
        decision  — "fix with <= and a regression test (issue #1284)"
        evidence  — "added test_token_refresh_boundary; previously failing, now green"
        artifacts — commit a3f81c2, file src/auth/refresh.rs, issue #1284
```

Two weeks later, in a fresh session, you ask:

```
You:    "remind me about the auth refresh fix"

Claude: <calls task_pack(tj-9k2x4z)>

# tj-9k2x4z — Fix auth middleware token refresh

**Goal**: Stop dropping the token on refresh boundary
**Outcome [done]**: Off-by-one fixed in src/auth/refresh.rs; regression test added.

## Decisions
- fix with `<=` and a regression test (issue #1284)

## Findings
- src/auth/refresh.rs:42 — uses `<` instead of `<=`, off-by-one on expiry

## Evidence
- added test_token_refresh_boundary; previously failing, now green

## Artifacts
- commits: a3f81c2
- files:   src/auth/refresh.rs
- issues:  #1284
```

No re-reading the diff. No re-explaining what you tried. The reasoning is right there.

## Install

**Claude Code plugin (recommended).** One command, no manual setup:

```bash
claude plugin install github:Digital-Threads/Task-Journal
```

Then install the Rust binaries that the plugin calls into:

```bash
cargo install task-journal-cli task-journal-mcp
```

That's it. Restart Claude Code, start working, and the journal fills itself. On
Claude Code 2.1.287+ the plugin also brings the **Task Journal mod** (see
[How it works](#how-it-works)).

**Alternative installs:** [pre-built binaries](https://github.com/Digital-Threads/Task-Journal/releases), `cargo install` only (manual MCP wiring), or build from source — see [Manual Setup](#manual-setup).

**Codex.** The same journal works in Codex — it speaks the same hook protocol:

```bash
codex mcp add task-journal -- task-journal-mcp
task-journal install-hooks --scope user --client codex
```

Codex asks before every MCP tool call; add `default_tools_approval_mode = "approve"`
under `[mcp_servers.task-journal]` in `~/.codex/config.toml` so the agent can journal
without a prompt each time (in `codex exec` it is required). Any other MCP client
works with the server alone — see [INSTALL.md](INSTALL.md) for every client.

## Why not just use the agent's own memory?

Claude Code has auto-memory (`MEMORY.md`, `/memory`) and Codex has its own memory
store. They remember **facts**: "the deploy script lives in `ops/`", "the user
prefers short answers". Useful, and Task Journal doesn't replace them.

What neither keeps is the **reasoning chain**: which approaches you ruled out and
why, what a failing test proved, which constraint was in force when the decision was
made. That's what you actually need two weeks later, and it is what this journal
records — typed, append-only, per task, with the artifacts (commits, files, issues)
that tie it back to the code.

## How it works

- **The mod (Claude Code 2.1.287+).** A plugin of function hooks that runs inside Claude Code and calls the `task-journal` CLI. It keeps the session's active task in the system prompt (a compaction can't drop it), gives each session its own active task, shows the session's task in a band above the prompt (nothing while it has none), reminds the agent to log only after several prompts without an entry, and — right before a compaction — asks the model what was never logged and records it as `suggested` events. It needs no setup. The plugin also ships three hooks of its own: a one-line note at session start naming the open task the session most likely continues, push-recall after tool calls, and the model-switch record. Codex keeps using `install-hooks --client codex`; on Claude Code older than 2.1.287 the mod doesn't load and the plugin's hooks still run.
- **Self-tagging is the primary path (recommended).** You — the agent in the live session — record reasoning directly via the five MCP tools: open a task with a `goal`, append a typed `decision` / `finding` / `rejection` / `evidence` event at the moment of commitment, and `task_close` with a written `outcome`. This is free (it rides the interactive session), language-agnostic, and higher-fidelity than any after-the-fact classifier. The bundled `task-journal` skill drives this automatically. See [MCP tools](#mcp-tools).
- **Auto-capture is an opt-in backstop — OFF by default (v0.14.0).** A fresh `install-hooks --client codex` wires only a cheap, read-only SessionStart hook: no per-message classifier runs, no `claude -p` is ever spawned, nothing is charged. Self-tagging is the capture mechanism; on Claude Code the mod adds its catch-up before compaction. Opt in with `install-hooks --client codex --auto-capture` and Codex hooks also run every prompt, tool call, and reply through a two-stage classifier that lands typed events on its own: Stage 1 is a fast in-process heuristic (obvious EN+RU phrasing, zero cost); Stage 2 falls back to an LLM only when the heuristic is uncertain (and only if you pick `--backend agent-sdk` / `api`). Even opted in it is a safety net under your explicit self-tagging, not the main mechanism, and it misses real reasoning — especially non-English prose.
- **Project chronicle (0.31).** The journal is also a map of the system: the project splits into **modules** — parts of the system by meaning, not folders or tickets — and every task belongs to one or more. Each module has a page: how it works now, the decisions, rejections and constraints of all its tasks, and its history, one line per task. A new task can start from that page; closing it adds its line. The journal suggests a module for a new task (from its words and files, no model call) and names what the chronicle is missing — no map yet, tasks without a module, a module whose state lags behind its tasks — when asked: `module_list` and `task-journal state`. `/task-journal:map` (or the skill's steps in any client) maps a project and sorts its past tasks, with the user confirming both. A repository has one map: git worktrees share their main checkout's, and a module's history gathers tasks from every worktree, while each task stays in its own worktree's journal.
- **Artifact extraction.** Each event scans its text for commit hashes, PR URLs, file paths, issue IDs, and branch names. Aggregated artifacts are how Task Journal links related tasks: when you start a new task touching the same issue or file, the prior task is surfaced automatically.
- **Resume packs.** `task_pack` (MCP tool or CLI) renders a task into a compact Markdown briefing — Goal, Outcome, decisions, rejections, evidence, artifacts — that fits in a fresh agent's context window without dumping the raw event log.
- **Auto-capture boundaries.** Beyond per-event capture, two extra hooks mark *reasoning boundaries* automatically. On `PreCompact`, Task Journal reads the transcript JSONL tail (entries newer than the active task's last event) and enqueues anything the synchronous hooks missed before the compact — then drops a marker decision so the post-compact agent sees a clear cut. A `/rewind`-prefixed prompt appends a single correction event so pack readers see where the user rolled back. No mass-rejection of prior events — the boundary is a sentinel, not a rewrite.

Source of truth is an append-only JSONL log per project. SQLite holds derived state and is fully rebuildable. Nothing is sent off-machine except the classifier prompt — and only when auto-capture's local heuristic is uncertain. With no LLM backend configured, Task Journal still works fully: explicit self-tagging is unaffected (it never needs a backend), the heuristic backstop handles the obvious cases, and anything it can't classify sits in the local pending queue for later retry.

### Statusline integration

Show `[tj-x9rz · open: 3 · pending: 2 · stale: 1]` at the bottom of every Claude Code render. The most-recently-touched open task in the current project, plus open / queued-classifier-failure / 7-day-idle counts. Sub-100ms by design — safe to wire into the per-keystroke statusline.

Add to `~/.claude/settings.json`:

```json
{
  "statusLine": {
    "type": "command",
    "command": "task-journal statusline"
  }
}
```

### PR description from a task

When the work is done, render the task as a PR-ready Markdown block: Summary (goal), Changes (decisions), Why-this-approach (rejections), Verification (evidence), Affected (files / commits / issues / branches / PRs).

```bash
task-journal export-pr tj-x9rz1f | gh pr create --body-file -
```

## Daily use (no manual commands needed)

With the plugin installed, the typical flow is:

1. Just work. Hooks fire on every prompt and tool use.
2. When you want context back: ask Claude *"remind me about the X work"* — it calls `task_search` + `task_pack` and you get the full reasoning chain.
3. When you finish a task, tell Claude *"close this task — outcome: …"* — it calls `task_close`.

The MCP server ships with built-in instructions that nudge Claude through this workflow.

## Manual CLI (power users)

For scripted use, CI, or when you want explicit control:

```bash
# Open a task with an explicit goal
task-journal create "Add OAuth login" \
  --goal "Users sign in via Google/GitHub with PKCE; refresh tokens persisted server-side"
# => tj-x9rz1f

# Record events manually
task-journal event tj-x9rz1f --type decision --text "Adopt PKCE flow"

# Close with outcome
task-journal close tj-x9rz1f \
  --outcome "PKCE shipped behind feature flag oauth_v2" \
  --outcome-tag done

# Resume later
task-journal pack tj-x9rz1f --mode full
```

### All commands

| Command | What it does |
|---------|--------------|
| `create <title> [--goal "..."] [--modules a,b]` | Open a task with optional goal and modules |
| `module list [--json] \| show <id> \| save <id> [--name] [--description] [--path P] [--term T] [--state] [--status] [--merged-into] \| link <task> [--add M] [--remove M] \| candidates [--limit N] [--offset N]` | The project chronicle: module map, module pages, creating and linking modules, tasks without a module |
| `goal <id> "..."` | Set or replace a task's goal |
| `event <id> --type X --text Y [--suggested] [--session S] [--origin O]` | Append a typed event |
| `state [--session S]` | The session's active task, counts and latest entries as JSON (what the mod reads) |
| `event-correct --corrects <eid> --task <id> --text "..."` | Correct an earlier event |
| `external <id> "..."` | Append an external reference (URL, ticket, linked task) |
| `close <id> --outcome "..." --outcome-tag done\|abandoned\|superseded [--module-note module=text]` | Close with outcome (and a line of each module's history) |
| `reopen <id> --reason "..."` | Reopen a closed task |
| `pack <id> --mode compact\|full` | Render a resume pack |
| `events list [--limit N]` | List recent events |
| `search <query> [--all-projects]` | Full-text search (FTS5); an empty query lists tasks |
| `rejected <topic> [--all-projects] [--limit N] [--since DAYS]` | Cross-task rejection lookup — surfaces approaches already turned down |
| `export-pr <id>` | Render a task as PR-description Markdown |
| `statusline` | One-liner for `~/.claude/settings.json` `statusLine` (sub-100ms) |
| `stale [--days N]` | List open tasks idle >N days |
| `reclassify <id>` | Re-extract artifacts from a task's events |
| `pending list \| retry` | Inspect or retry queued classifier failures |
| `pending-gc [--days N]` | GC stale pending entries |
| `export [--format md\|json] [--task <id>]` | Export to stdout |
| `backfill` | Import events from existing Claude Code session history |
| `ui` / `tui` | Interactive terminal UI |
| `stats` | Classifier accuracy + event counts |
| `doctor` | Self-check the install |
| `rebuild-state` | Rebuild SQLite from JSONL |
| `migrate-project` | Re-key data when a project moves on disk |
| `install-hooks [--client claude\|codex] [--scope user\|project] [--auto-capture] [--backend hybrid\|agent-sdk\|api\|heuristic]` | Codex: wire its hooks (default: the read-only SessionStart hook; `--auto-capture` adds the per-message classifier). Claude Code: its hooks come with the plugin, so this takes the ones earlier versions wrote out of `settings.json`, after a backup. |
| `cleanup-noise [--dry-run] [--all] [--yes]` | Retire what the classifier once filed as reasoning but is not — raw tool calls, compaction summaries, notifications, "rejections" that are whole answers — with one correction each (the journal stays append-only, and a correction cannot be taken back). `--dry-run` lists every entry in a file; `--all` writes only with `--yes`. |

## MCP tools

The MCP server exposes these tools to Claude Code, Codex and any MCP client:

| Tool | Purpose |
|------|---------|
| `task_create` | Open a task with a goal (and optional parent) |
| `event_add` | Append a typed reasoning event |
| `artifact_add` | Attach a typed link (doc, deploy, dashboard, …) |
| `task_close` | Close with outcome and outcome tag |
| `task_pack` | Render a resume pack |
| `task_search` | Search tasks: full text, or `status="open"` with no query to list them |
| `task_check` | Score a task's completeness and list its gaps |
| `module_list` | The module map and what the chronicle is missing |
| `module_page` | A module's page: state, decisions, rejections, constraints, history |
| `module_save` | Create or update a module (partial) |
| `module_link` | Link tasks to modules, many at once |
| `module_backfill_candidates` | Tasks without a module, with suggestions, for sorting old work |

`task_create` takes optional `modules` and suggests some when they're missing;
`task_close` takes optional `module_notes`; `task_search` takes an optional `module`.

The write tools take an optional `session_id`, so every session keeps its own
active task. In Claude Code the mod names it in the system prompt and the agent
passes it; Codex fills it in from each call's metadata. Left out, the server
takes the id from its environment.

## Configuration

### Classifier backends

The auto-capture classifier (a best-effort backstop — explicit self-tagging via the
MCP tools is the primary path) has a heuristic stage plus an optional LLM stage. The
LLM stage has **two** ways to reach a model, pick via `--backend` on `install-hooks`
or `ingest-hook`:

- **`agent-sdk`** — classify via the local, already-logged-in `claude` binary. **No
  `ANTHROPIC_API_KEY` needed** — it rides your Claude subscription. Pinned to Haiku.
  ⚠️ Since **2026-06-15** a headless `claude -p` run draws from the separate **Agent
  SDK** monthly credit pool (~$20 Pro / $100 Max 5x / $200 Max 20x, at API rates),
  not the interactive pool. Classification is Haiku-class and tiny (a few hundred
  tokens per chunk), so the credit lasts a long time — but it is not strictly free.
- **`api`** — call the Anthropic API directly. Requires `ANTHROPIC_API_KEY`.
- **`codex`** — classify via the local, already-logged-in `codex` binary
  (`codex exec`), on your Codex subscription and with no API key. Pick the model
  with `TJ_CODEX_MODEL`, bound the call with `TJ_CODEX_TIMEOUT_SECS` (default 90s).
  Up to 0.28.x this name meant "the OpenAI API"; that backend is now `openai`.

`--backend=hybrid` (the default) runs the heuristic first, then falls through the LLM
chain `agent-sdk → api`, using whichever backends are available. Reorder the chain
with `TJ_HYBRID_LLM_ORDER` (e.g. `api,agent-sdk` to prefer the API key). With no LLM
backend available, the heuristic still runs and ambiguous chunks queue in `pending/`.

The offline **`dream`** backfill (re-mining old transcripts for missed reasoning) does
not use this chain. It runs on one LLM backend picked with `--backend` or `TJ_BACKEND`:
`claude-p` (the default — the local `claude` CLI pinned to Haiku, no API key), `codex`
(local `codex exec`, model via `TJ_CODEX_MODEL` as above), `anthropic` (needs
`ANTHROPIC_API_KEY`), `openai` (needs `OPENAI_API_KEY`) or `ollama` (free, local).
There is no fallback: when the chosen backend is unavailable (say, no `claude` on
PATH), `dream` says so and stops. Model overrides per backend are in the table below.

| Env var | Effect | Default |
|---------|--------|---------|
| `ANTHROPIC_API_KEY` | Enables the `api` LLM backend (and the `api` link of the hybrid chain). Optional — the `agent-sdk` backend needs no key. | _unset_ |
| `TJ_AGENT_SDK_MODEL` | Override the model the `agent-sdk` backend passes to `claude --model`. | `claude-haiku-4-5` |
| `TJ_HYBRID_LLM_ORDER` | Comma-separated fallback order for `--backend=hybrid`. | `agent-sdk,api` |
| `TJ_CLASSIFIER_MODEL` | Override the Anthropic model used by the `api` backend. | `claude-haiku-4-5-20251001` |
| `TJ_BACKEND` | LLM backend for `dream` (and `complete`, `consolidate`): `claude-p`, `codex`, `anthropic`, `openai` or `ollama`. `--backend` overrides it. | `claude-p` |
| `TJ_CONSOLIDATE_MODEL` | Model for `dream` on the `claude-p` and `anthropic` backends. | `claude-haiku-4-5` (claude-p), `claude-haiku-4-5-20251001` (anthropic) |
| `TJ_OPENAI_MODEL` / `TJ_OPENAI_BASE_URL` | Model and endpoint for `dream` on the `openai` backend (any OpenAI-compatible API). | `gpt-4o-mini` / `https://api.openai.com` |
| `TJ_OLLAMA_MODEL` / `TJ_OLLAMA_URL` | Model and endpoint for `dream` on the `ollama` backend. | `llama3.1` / `http://localhost:11434` |
| `TJ_AUTO_OPEN_TASKS` | Set to `0` / `false` to disable auto-opening a task from `UserPromptSubmit` when no open task exists. | `1` |

## Event types

| Type | Meaning |
|------|---------|
| `open` | Task created with a title and optional goal |
| `hypothesis` | Unverified theory ("I think X might cause Y") |
| `finding` | Verified observation from reading code, logs, or docs |
| `evidence` | Test/experiment result that proves something |
| `decision` | Committed choice with rationale |
| `rejection` | Explicitly rejected approach with reason |
| `constraint` | External limitation discovered |
| `correction` | Corrects an earlier event (references its event ID) |
| `reopen` | Reopens a previously closed task |
| `supersede` | Replaces an earlier event |
| `close` | Task completed with outcome and outcome tag |
| `redirect` | Task re-routed to a different task |
| `rename` | Task title changed |
| `amend` | Goal or external references changed (bookkeeping, kept out of packs and search) |

## Manual Setup

### Without the plugin

Install the binaries:

```bash
cargo install task-journal-cli task-journal-mcp
```

Wire the MCP server into Claude Code (`~/.claude/settings.json`):

```json
{
  "mcpServers": {
    "task-journal": { "command": "task-journal-mcp" }
  }
}
```

Claude Code's hooks come with the plugin. Without the plugin the MCP tools work
on their own; there is no hook to wire. If an earlier version's `install-hooks`
left hooks in `settings.json`, take them out (a backup is made first):

```bash
task-journal install-hooks --scope user
```

### Updating

Plugin install:

```
/plugin marketplace update task-journal
/plugin update task-journal@task-journal
```

Then refresh the binaries (the plugin doesn't bundle them) and restart every
open Claude Code and Codex session:

```bash
cargo install task-journal-cli task-journal-mcp --force
```

The first command after an upgrade may re-index the project once.

Restart Claude Code and verify:

```bash
task-journal --version       # both print the same version as the plugin
task-journal-mcp --version
```

If you installed from source:

```bash
git pull && cargo install --path crates/tj-cli --path crates/tj-mcp --force
```

## Architecture

Rust workspace with three crates:

| Crate | Package | Description |
|-------|---------|-------------|
| `tj-core` | `task-journal-core` | Event schema, JSONL storage, SQLite derived state, pack assembler, classifier client, artifact extractor |
| `tj-cli` | `task-journal-cli` | `task-journal` CLI binary |
| `tj-mcp` | `task-journal-mcp` | `task-journal-mcp` MCP server (built on `rmcp`) |

**Source of truth = JSONL event log.** SQLite is derived and rebuildable via `rebuild-state`. Pack output is Markdown wrapped in JSON metadata.

### Data Location

| OS | Path |
|----|------|
| Linux / WSL | `$XDG_DATA_HOME/task-journal` (default `~/.local/share/task-journal`) |
| macOS | `~/Library/Application Support/task-journal` |
| Windows | `%LOCALAPPDATA%\task-journal` |

```
task-journal/
  events/<project_hash>.jsonl              # source of truth (append-only)
  state/<project_hash>.sqlite              # derived state (rebuildable)
  state/classifier-<project_hash>.lock     # in-flight classify-worker lock
  metrics/<project_hash>.jsonl             # classifier telemetry
  pending/<id>.json                        # queued events awaiting classification
```

Each project is identified by a hash of its canonical path, so multiple projects share the same data directory without collision.

## Development

```bash
cargo test --workspace
```

Smoke test scripts live in `.beads/hooks/` (used by phased dev work — see [CONTRIBUTING.md](CONTRIBUTING.md)).

## Changelog

See [CHANGELOG.md](CHANGELOG.md) for release notes.

## Contributing

Pull requests welcome — read [CONTRIBUTING.md](CONTRIBUTING.md) first. File bugs and feature requests via the [issue templates](.github/ISSUE_TEMPLATE/). All participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

MIT
