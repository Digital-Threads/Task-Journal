# Installation

Task Journal is one Rust core (the `task-journal` CLI and the `task-journal-mcp`
server) plus a Claude Code plugin.

| Client | What you install | What it gets |
|--------|------------------|--------------|
| Claude Code 2.1.346+ | the binaries and the plugin (MCP server, skill, mod) | the journal records itself, the new session gets its task's brief, the task shows above the prompt |
| Claude Code older than 2.1.346 | the binaries and the MCP server added by hand (the 1.0 plugin needs 2.1.346+) | the six tools; the agent keeps the journal by hand |
| Codex | the binaries and `codex mcp add` | the six tools; the agent keeps the journal by hand |
| Any other MCP client | the binaries and the MCP server | the six tools; the agent keeps the journal by hand |

## Prerequisites

- **Rust 1.89+**: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
- No API key. The mod uses the model of your Claude Code session.

## Install the binaries

```bash
cargo install task-journal-cli task-journal-mcp
```

or from a clone:

```bash
git clone https://github.com/Digital-Threads/Task-Journal
cd Task-Journal
cargo install --path crates/tj-cli
cargo install --path crates/tj-mcp
```

This installs `task-journal` (CLI) and `task-journal-mcp` (MCP server) into
`~/.cargo/bin/`. Check with `task-journal --version`. Pre-built binaries are on the
[releases page](https://github.com/Digital-Threads/Task-Journal/releases).

## Claude Code

```bash
claude plugin install task-journal --marketplace Digital-Threads/Task-Journal
```

The marketplace is added first if it is not there yet. The plugin brings the MCP
server, the `task-journal` skill and the **Task Journal mod**. It needs Claude Code
2.1.346 or newer. Restart Claude Code after installing.

### The mod (Claude Code 2.1.346+)

The mod runs inside Claude Code and needs no setup. It:

- records decisions, rejections, findings, evidence and constraints by itself, with
  their reasons, at a commit or a PR, a failing check that then passes, every third
  prompt of your own, and a compaction, and later from the part of a session it
  could not capture before the session ended;
- on a new session's first prompt, attaches the session to its task and puts the
  task's brief in the prompt's context (a small model, `haiku`, chooses among the
  open tasks and lines; it gets 3 seconds);
- when the agent reads or changes a file a line's rule governs, adds the rule after
  the tool's result, once per conversation and again after a compaction; you do not
  see it, and it works with capture off too;
- shows the task and its line in a band above the prompt;
- tells the agent, in the system prompt, to read the journal when you ask and not to
  write while it works.

It never shows a message about a write. Every capture is noted, the failed ones
with the reason: `task-journal captures` lists the latest. The reason also goes to
the mod's debug log.

The one setting is `userConfig.capture` (on by default). Turn it off in `/config`
and the mod stops writing; the brief and the band stay. A script can set it with
`claude plugin configure task-journal --values-stdin`, which reads the values as a
JSON object of strings on stdin. Each capture is one extra model call on your plan, mostly
served from the prompt cache.

The mod calls the `task-journal` CLI, so the binaries must be installed and
current (1.0+). If the CLI is older, the mod says so once and stays off.

The plugin declares `engines["claude-code"]: ">=2.1.346"`. On an older Claude Code
it is not installed, or it is off whole: no tools, no skill, no mod. Update Claude
Code, or add the MCP server by hand (next section).

### Without the plugin, or on an older Claude Code

Add the MCP server by hand, like any other MCP client:

```bash
claude mcp add task-journal -- task-journal-mcp
```

This is for the current project only. Add `--scope user` to use it in every project.

There is no mod this way: the agent gets the six tools and keeps the journal by
hand, and the server tells it to. Only the server the plugin starts tells the agent
to leave the writing to the mod.

## Codex and other MCP clients

Codex and other clients run no mod, so they get the six tools only:
`task_search`, `task_pack`, `task_create`, `event_add`, `task_close`. The server
tells their agent to keep the journal by hand: open a task, record decisions as it
goes with their reasons, close it with an outcome.

Codex:

```bash
codex mcp add task-journal -- task-journal-mcp
```

Codex asks before each MCP tool call. To let the agent journal without a prompt
every time, approve the server's tools in `~/.codex/config.toml`:

```toml
[mcp_servers.task-journal]
command = "task-journal-mcp"
default_tools_approval_mode = "approve"
```

In `codex exec` (non-interactive) an unapproved MCP call is refused outright, so
this setting is required there.

Codex sends its session id with every tool call, so each Codex session keeps its
own active task.

Any other client: point it at the `task-journal-mcp` command (stdio). The project is
the server's working directory; start it with `--project-dir <path>` if the client
launches it elsewhere. A client that knows its session id can pass `session_id` to
the write tools.

## Upgrading

```bash
cargo install task-journal-cli task-journal-mcp --force
```

Then restart every open Claude Code and Codex session, so no old MCP server keeps
running next to the new one.

### From 0.32 or older

1.0 starts a new journal and leaves the old one alone. Nothing is deleted unless
you ask for it with `--delete`.

1. **Remove old hooks.** Versions before 1.0 could write task-journal hooks into
   `~/.claude/settings.json` and `~/.codex/hooks.json`. `task-journal doctor` finds
   them, and `task-journal doctor --fix` removes them. Each changed file is copied
   to `<file>.bak-<YYYYMMDDHHMMSS>` first, and other entries stay. Until you remove
   them they do nothing: the old hook command is now empty.
2. **Read the old journal.** It stays readable. `task_search` with `archive=true` and
   `task-journal search --archive` search it, and `task_pack` reads an old task id.
3. **Pack it.** `task-journal archive` packs the old files into
   `<data dir>/archive-<date>.tar.gz` and checks the archive against them. It deletes
   nothing.
4. **Delete it, if you want.** Close the Claude Code and Codex sessions that still run
   an older version, then run `task-journal archive --delete`. It removes the old files
   only after the check passed, and on Linux it refuses while a process still holds one
   of them open. After that, `search --archive` searches inside the archive.
5. **Check your own `CLAUDE.md`.** If it tells the agent to write to the journal while
   it works, remove that line. The mod records, and the agent would write twice.

What 1.0 removes: the classic hooks and `install-hooks`, the classifier and its
backends, nudges, the status line, modules and the project chronicle, memory notes,
embeddings, dream, the terminal UI, completeness reports and `export-pr`. The tools
`task_check`, `artifact_add`, `memory_note` and `module_*` are gone.

## Verify

```bash
task-journal create "Test task" --goal "Check the install"
# -> tj-xxxxxxxxxx
task-journal event tj-xxxxxxxxxx --type decision --text "Adopt my plan" \
  --why "It is the smallest change" --decided-by user
task-journal brief tj-xxxxxxxxxx
task-journal doctor
```

`doctor` exits 0 when all checks pass. It also tells you about hooks left by an older
version and about an old journal that can be packed.

## Where data lives

| OS | Path |
|----|------|
| Linux/WSL | `$XDG_DATA_HOME/task-journal` (default `~/.local/share/task-journal`) |
| macOS | `~/Library/Application Support/task-journal` |
| Windows | `%LOCALAPPDATA%\task-journal` |

`TASK_JOURNAL_DATA_DIR` overrides it. Inside:

```
task-journal/
├── v2/
│   ├── events/<project_hash>.jsonl      # append-only event log (source of truth)
│   ├── state/<project_hash>.sqlite      # derived state (rebuildable from the log)
│   └── captures/<project_hash>.jsonl    # one line per capture run, read by `captures`
├── events/, state/, ...                 # the journal from before 1.0 (read-only archive)
└── archive-<date>.tar.gz                # made by `task-journal archive`
```

A linked git worktree uses the journal of its main checkout. A nested git repository
is its own project; a `.task-journal/` folder marks a sub-project explicitly.

To reset one project's state, delete `v2/state/<hash>.sqlite`; it is rebuilt from the
log on the next read. To wipe the whole journal, delete the data directory.

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| `task-journal-mcp: command not found` | `cargo install` did not run, or `~/.cargo/bin` is not on PATH (`which task-journal-mcp`). |
| The plugin is listed but the tools are missing | Restart Claude Code completely. |
| The plugin does not install or is off | Check `claude --version`: the 1.0 plugin needs 2.1.346 or newer. Update Claude Code, or use `claude mcp add task-journal -- task-journal-mcp`. |
| The journal does not fill by itself | The mod needs Claude Code 2.1.346+ (`claude --version`), the plugin, `userConfig.capture` on, and `task-journal` 1.0+ on PATH. |
| A decision you expected is missing | `task-journal captures` shows each capture: what it wrote, each dropped entry with its reason, and the ones that failed; a reply with no capture JSON is shown by its first 200 characters. `task-journal why <file>` shows what the journal holds about a file. |
| "the installed `task-journal` CLI is older than this plugin" | `cargo install task-journal-cli task-journal-mcp --force`. |
| Codex says an MCP call "requires approval" | Add `default_tools_approval_mode = "approve"` to the server's block in `~/.codex/config.toml`. |
| A pack says "task not found" | The id is wrong or from another project; `task-journal search ""` lists this project's tasks. |
| An old task is missing | It is in the old journal: `task-journal search --archive "<words>"`. |
| `archive --delete` refuses | A process still holds an old file open. Close the Claude Code and Codex sessions that run an older version and try again. |
| A brief looks cut | A brief is capped at 12,000 characters and a full pack at 32 KiB; `task_pack` reports `truncated`. |
| Hooks from an older version still run | `task-journal doctor --fix`. |
