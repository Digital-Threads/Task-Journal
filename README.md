# Task Journal

[![Crates.io](https://img.shields.io/crates/v/task-journal-cli.svg)](https://crates.io/crates/task-journal-cli)
[![CI](https://github.com/Digital-Threads/Task-Journal/workflows/CI/badge.svg)](https://github.com/Digital-Threads/Task-Journal/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/Digital-Threads/Task-Journal/branch/main/graph/badge.svg)](https://codecov.io/gh/Digital-Threads/Task-Journal)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

**The "why" memory for Claude Code.**

Days after a coding session, the code shows *what* changed. It does not show *why*:
who decided it, what was ruled out, what the failing test proved.

Task Journal keeps that. Inside Claude Code it records itself: the decisions,
rejections and findings of a session go into a journal, each with its reasons. When
a new session starts on the same work, the agent gets a short brief and carries on
as if it had done the earlier work itself. When you ask "where did this decision
come from?", the agent finds the answer in the journal.

## Demo

A new session opens on the Lace template. Before you type anything else, the mod has
found the task and put its brief in the agent's context:

```
# Lace template  [tj-4m8r2xk7qa, status: open]

**Goal**: Ship the Lace invitation template
**Line**: tj-qpdkkzkq6a — Invitation templates

## Where we are
Recorded 2026-12-13, today.
The border renders; the name block overflows on narrow cards.
Next: Wrap the name block and re-run the preview tests.

## Line decisions
In full: the rules about this task's topic or files, as many as fit; by their first sentence: the rest of them and the rules with no mark; the rules of other topics are only counted. All in full: task_pack("tj-qpdkkzkq6a")
- 01M9RFN3DH0EHKC6NN6YQSNPBH Every template lives in factory/blocks/<slug>/ and is built from the same block list. [templates · factory/blocks/] (together)
  Why: One block list keeps every template in step when a block changes.
- 01M9RFN9AGJ9YD3F1XD6975X2W Names are set in each template's own font. (user)
Other topics: fonts (1), preview (1); task_pack("tj-qpdkkzkq6a") gives them all.

## From other tasks
- 01M9RFN9BFA0YB1MJ0YQCCPVT0 Garden keeps its leaf border as its own block, factory/blocks/garden/border. — task tj-h5jjzk8f67: Garden template

## History

### 2026-12-13T19:56:52.138Z decision 01M9RFNH1AAFRJPNQJT4WT5Y7B
Lace draws its border as an SVG path, not a background image.
Why: A path scales to every card size without blurring.
Decided by: agent
Rejected: Background image — Blurs on large cards
Chose: SVG path — Scales without blurring
Grew from: The border looked soft in the 2x preview.
Refs: 412

### 2026-12-13T19:56:52.149Z rejection 01M9RFNH1NEPNJA8VZX1ZRSTQK
Do not reuse the Garden template's font stack for Lace.
Why: Its serif has no italic cut, and Lace needs one for names.
Decided by: user

### 2026-12-13T19:56:52.160Z finding 01M9RFNH200BH5BK0C1XN3QKA1
The preview renderer drops SVG masks wider than 4096 px.

### 2026-12-13T19:56:52.173Z checkpoint 01M9RFNH2DQ11H0KYGAWRXZ1ZF
The border renders; the name block overflows on narrow cards.

## More
task_pack(task_id, mode="full") for everything; task_search(query) to find other tasks.
```

The agent knows where the work stopped, the line's rules about templates in full,
what the finished Garden task decided about the same blocks, and why the border is
an SVG path. Nobody had to write any of it by hand.

## Install

You need the Rust binaries and, for Claude Code, the plugin.

```bash
cargo install task-journal-cli task-journal-mcp
claude plugin install task-journal --marketplace Digital-Threads/Task-Journal
```

Restart Claude Code. The plugin, with its mod, needs Claude Code 2.1.346 or newer. On
an older one, add the server by hand (`claude mcp add task-journal -- task-journal-mcp`)
and the agent keeps the journal by hand; see [INSTALL.md](INSTALL.md).

Pre-built binaries are on the [releases page](https://github.com/Digital-Threads/Task-Journal/releases).
Codex and other MCP clients get the tools only, with no mod: see
[INSTALL.md](INSTALL.md).

## Why not just use the agent's own memory?

Claude Code has auto-memory (`MEMORY.md`, `/memory`) and Codex has its own memory
store. They keep **facts**: "the deploy script lives in `ops/`", "the user prefers
short answers". Task Journal does not replace them.

They do not keep the **reasoning**: which approaches were ruled out and why, who made
each call, what a failing test proved. That is what the journal records. It is
typed, append-only, and kept per task.

## How it works

**The mod (Claude Code 2.1.346+).** The plugin ships a mod that runs inside Claude
Code and calls the `task-journal` CLI. It records the journal by itself, so the agent
is not asked to write while it works. The mod never shows a message about a write.

**Moments.** The mod looks at the session at these moments:

- a successful `git commit`, `gh pr create` or `gh pr merge`;
- a check or build command that failed and later passed;
- every third prompt of your own;
- a compaction of the conversation.

At the end of the agent's turn, if a commit, a PR or a fixed check happened, or three
prompts of your own passed, the mod asks the model to read the conversation since the
last capture. A compaction always starts one, and the mod waits for it (60 seconds at
most; a longer one finishes after the compaction). If a capture is already under
way, the compaction waits for it first, and starts no second one when it failed.
The other captures run in the
background and do not hold the turn. Only one
runs at a time, and work by subagents does not count as a moment.

**Capture.** The model answers with the entries worth keeping: decisions, rejections,
findings, evidence, constraints, where the work stopped, and which task they belong
to. The mod gives the model the facts of the segment too: the files read or changed,
the commits made and the pull requests opened. The model links each entry to the
files, commits and pull requests it is about, and gives each decision and rejection a
topic of one or two words, reusing the line's topics. `task-journal capture` checks
the answer, drops entries that lack the passport and entries already recorded, and
writes the rest. A session can move between tasks;
each entry goes to the task it is about. If a session ends before its last capture,
the mod keeps the tail and captures it later: after `/clear` at once, after the end of
a session when the next one starts in the same project. A tail older than 7 days is
dropped. The switch is `userConfig.capture` (on by default); there are no other
settings.

**Cost.** Each capture is one more request to the session's model, billed like the
session's own: a fork that reads the conversation since the last capture and reuses
the session's prompt cache, or, for a stored tail, a separate request with that part
of the transcript. Captures run only at the moments above, never when nothing
happened since the last one, and show in `/cost`. With `userConfig.capture` off there
are none; the brief and the file rules stay.

Every capture is noted, the ones that failed too. `task-journal captures` lists the
latest of the project: when, which session, how many entries went to which tasks,
each dropped entry with its reason, and why a capture failed (`--all-projects` for
every project, `--json` for a script). The mod also logs each dropped entry; a
transcript shows that line only for a mod loaded from a folder.

**Brief.** On a new session's first prompt (typed, or handed over by an Agent SDK
host to a session an app draws), the mod attaches the session to its task. A session nobody
sees (a plain `claude -p` run or a script, with no terminal, app or phone drawing it)
gets no task, no brief and no capture; only the rules of the files it touches.
`task-journal candidates` lists up to 8 open tasks and lines by branch name, words in
your prompt, and recency. A small model (`haiku`, 3 seconds at most) picks the one this
work is, or none. If there is none, the first capture opens a task. The mod then puts
the task's brief in the prompt's context. It does the same after the capture moves
the session to another task, and after a compaction. A session that comes back to a
task whose brief it read gets only the entries written since; after a compaction or
on resume it gets the whole brief again. The brief says on which day the latest
checkpoint was recorded and how many entries came after it; of the checkpoints, its
history keeps the latest only. The line's rules about
the task's topic or files come in full with their why, as many as fit, and the rest
of them by their first sentence with their mark; the rules with no mark come by
their first sentence, and the rules of other topics are counted by topic on one
line; a task with no topic yet gets every other rule by its first sentence, after
those, in the room they leave. Marking a rule never pushes another out of the brief. "From other
tasks" lists the decisions and rejections of the line's other tasks, open or
closed, of the same topic or about the same files. It is not in the system
prompt, so the prompt cache stays intact.

**Band.** The band above the prompt shows the session's task and its line.

**Lines.** A line groups the tasks of one ongoing piece of work, such as a template
factory with one task per template. A line is a task opened with `kind: "line"`. A
task joins a line when it is created with `line=<id>` (CLI: `create --line`, or
`move --line` later). A decision recorded on a line applies to all its tasks, and
the brief of each task shows it. A session always works in a task, never in the line
itself. A task in a line has a topic, one or two lowercase words; the brief of a line
groups its tasks by topic.

**A line's rule at the moment of work.** A decision or a rejection of a line is a rule
for its tasks. Its mark says what it governs: files and folders from the project root
(a folder ends with `/`) and a topic. When the agent reads or changes a file a rule
governs (Read, Edit, Write, NotebookEdit), the mod adds the rule after the tool's
result: the line, the whole text, the why and the id, at most 5 rules and 4,000
characters per call; the rest come with the next call on such a file. Each rule
comes once per conversation, and again after a compaction; a subagent has its own
count. You do not see the note. The mod reads the rules from `task-journal rules`
once, and again after the journal is written, a `task-journal` command the agent
runs with its Bash tool included. A rule advises; it never blocks a call.

**Marking older rules.** A rule recorded before marks existed has none: the brief
shows it by its first sentence, and it reaches no file. Ask the agent to mark a
line's rules. It lists them with `task-journal decisions --rules --unmarked`,
proposes files and a topic for each, and a topic for each task, as one table, and
writes them with `task-journal mark` only after your yes. A full path in the
project, through a symbolic link too, is kept from the root of its working copy.

**Passport.** A decision or a rejection carries its passport: what was decided
(`text`), why (`why`), who decided (`decided_by`: `user`, `agent` or `together`).
It can also carry the options weighed (`alternatives`), what it grew out of
(`grew_from`), and the files, commits and pull requests it touches. On a call you made
it can keep your own words (`quote`, up to 300 characters). A capture also stores the
place in the conversation it came from. An entry is written to be read without the
conversation.

**Secrets stay out.** Before an entry is written, keys and tokens of known formats,
private keys, the password in a URL, a Bearer or Basic authorization and the value
after names such as `password=` or `SECRET_KEY=` become `[redacted]`. A value after
such a name stays only when it is clearly no secret: a keyword, a lowercase word, a
reference such as `process.env.SESSION_SECRET` or `$GITHUB_TOKEN`, a short number, or
a path after a name like `SECRET_FILE`. The journal is append-only, so this happens before the write.
`export` masks entries written before this rule too, and writes your home folder as
`~`.

**The agent reads, and writes on request.** The agent is told not to write while it
works. When you ask why something is the way it is, it reads the journal
(`task_pack`, `task_search`; `task_search` with `about` lists the tasks and the
decisions about a file, commit, PR or tracker id). It writes only if you ask it to.

**Worktrees.** A linked git worktree uses the journal of its main checkout, so one
task is not split in two. A path in the journal never points inside a worktree's
folder, since a worktree can be deleted: a file in a worktree is kept from the
worktree's own root, as it is in the main checkout, and so is one in a tail
captured after its worktree was removed.

**Without the mod.** Codex and other MCP clients get the six tools and no mod. Their
agent keeps the journal by hand: open a task, record as it goes, close it with an
outcome.

The source of truth is an append-only JSONL log per project. SQLite holds derived
state and can be rebuilt from the log. Nothing leaves your machine except what the mod
sends to the model you already use in the session.

## MCP tools

The server `task-journal-mcp` has six tools.

| Tool | What it does | Parameters |
|------|--------------|------------|
| `task_search` | Find tasks. An empty query lists the project's tasks, newest first. With `about`, the tasks and the decisions and rejections about a file, commit, PR or tracker id instead. | `query`, `status` (`open`, `closed`, `any`), `project`, `event_type`, `archive`, `about` |
| `task_pack` | The brief of a task or a line. Also reads a task id from before 1.0. | `task_id`, `mode` (`brief` or `full`) |
| `task_create` | Open a task, or a line with `kind: "line"`. | `title`, `goal`, `initial_context`, `line`, `kind`, `session_id` |
| `event_add` | Add an entry to a task or a line. | `task_id`, `event_type`, `text`, `why`, `decided_by`, `alternatives`, `grew_from`, `quote`, `files`, `topic`, `commits`, `prs`, `supersedes`, `corrects`, `next`, `session_id` |
| `task_close` | Close a task. | `task_id`, `reason`, `outcome`, `outcome_tag` (`done`, `abandoned`, `superseded`), `session_id` |
| `task_move` | Move a task into an open line, or out of its line. | `task_id`, and `line` or `no_line` |

`task_pack` brief mode is at most 12,000 characters; full mode is at most 32 KiB.
`task_search` with `archive=true` searches the journal from before 1.0; it takes
no `status` or `event_type`. Neither does `about`, which reads the new journal only.

The server the plugin starts, on Claude Code 2.1.346 and newer, gives read-only
instructions: read when asked, write only on request. A server added by hand, and
every other client, gets the manual flow: open a task, record as you go with the
passport, close with an outcome.

## Event types

| Type | Meaning |
|------|---------|
| `open` | A task or a line was created, with a title and a goal |
| `decision` | A choice, with `why`, `decided_by` and the options weighed |
| `rejection` | An approach ruled out, with `why` and `decided_by` |
| `finding` | A problem or a fact checked in code, logs or docs |
| `evidence` | What a test or a run showed |
| `constraint` | An outside limit |
| `checkpoint` | Where the work stopped, and the next step |
| `correction` | Fixes an earlier entry (`corrects`) |
| `supersede` | Replaces an earlier decision |
| `reopen` | Reopens a closed task |
| `close` | The task is done, with an outcome and an outcome tag |
| `redirect` | The task moved to another task |
| `rename` | The title changed |
| `amend` | The task's line or topic changed, or a decision's mark (`task-journal mark`) |

## CLI

Run `task-journal --help`, or `task-journal <command> --help`.

| Command | What it does |
|---------|--------------|
| `create` | Open a task (`--goal`, `--line`, `--kind task\|line`) |
| `move` | Move a task into a line, or out of it (`--line`, `--no-line`) |
| `list` | List the project's tasks (`--tree` shows lines with their tasks) |
| `brief` | Print the brief of a task (`--mode brief\|full`, or `--since <time>` for only what is new); `pack` is the old name |
| `event` | Add an entry (`--type`, `--text`, `--why`, `--decided-by`, `--quote`, `--alternatives`, `--topic`, ...) |
| `mark` | Mark what a decision or rejection governs (`--files`, `--topic`), or give a task in a line its topic (`--topic`) |
| `event-correct` | Add a correction to an earlier entry |
| `close`, `reopen` | Close a task with an outcome, or reopen it |
| `search` | Full-text search (`--type`, `--all-projects`, `--archive`) |
| `why` | The tasks about a file, commit, PR or tracker id, then the decisions and rejections about it, newest first, with their why |
| `decisions` | Decisions and rejections, newest first, the latest 20 (`--limit`) (`--by agent\|user\|together`, `--since`, `--all-projects`; `--rules` for the lines' own, `--unmarked` for every one with no mark) |
| `events list` | Show the latest events |
| `export` | Export tasks as Markdown, JSON or HTML, secrets masked and the home folder as `~` (`--format sqlite` is a full copy) |
| `rebuild-state` | Rebuild the SQLite state from the log |
| `captures` | The latest captures: when, what they wrote, what they dropped and why, and the failed ones (`--all-projects`, `--json`) |
| `doctor` | Check the install (`--fix` removes hooks that versions before 1.0 left behind) |
| `archive` | Pack the journal from before 1.0 (`--delete` removes the old files) |
| `migrate-project` | Move a project's data when the project moved on disk |

Five more are for the mod, and need no manual use: `state`, `candidates`, `capture`,
`excerpt`, `rules`.

A short session by hand:

```bash
task-journal create "Lace template" --goal "Ship the Lace invitation template"
# => tj-a5eccj3wn6
task-journal event tj-a5eccj3wn6 --type decision \
  --text "Lace draws its border as an SVG path, not a background image." \
  --why "A path scales to every card size without blurring." --decided-by agent
task-journal close tj-a5eccj3wn6 --reason done --outcome "Lace shipped" --outcome-tag done
task-journal brief tj-a5eccj3wn6
```

## Upgrading from 0.32 or older

1.0 changes how the journal works. It is a new journal; the old one is kept and
stays readable.

- **The classic hooks, the classifier, nudges, the status line, modules and the
  project chronicle, memory notes, embeddings, dream, the terminal UI, completeness
  reports and `export-pr` are removed.** So are the tools `task_check`,
  `artifact_add`, `memory_note` and the `module_*` tools.
- **Hooks left behind.** If an older `install-hooks` wrote hooks into
  `~/.claude/settings.json` or `~/.codex/hooks.json`, run `task-journal doctor` to
  find them and `task-journal doctor --fix` to remove them. Each changed file is
  copied to `<file>.bak-<YYYYMMDDHHMMSS>` first, and other entries stay.
- **Old data.** New entries go to `<data dir>/v2/`. The old files in `<data dir>`
  are read, never written. `task_search` with `archive=true` and `task-journal search
  --archive` search them, the old logs of the project's worktrees first; with no
  hit there, every old log, and such a hit says it may be another project's.
  `task_pack` reads an old task id from them.
- **Packing the old data.** `task-journal archive` packs the old files into
  `<data dir>/archive-<date>.tar.gz` and checks the archive against the files. It
  deletes nothing. After you close the Claude Code and Codex sessions that still run
  an older version, `task-journal archive --delete` removes the old files, only if
  the check passed. On Linux it refuses while a process still holds one of them open.
- **Your global instructions.** If your own `CLAUDE.md` tells the agent to write to
  the journal while it works, remove that line. The mod does it, and the agent would
  write everything twice.

## Data location

| OS | Path |
|----|------|
| Linux / WSL | `$XDG_DATA_HOME/task-journal` (default `~/.local/share/task-journal`) |
| macOS | `~/Library/Application Support/task-journal` |
| Windows | `%LOCALAPPDATA%\task-journal` |

`TASK_JOURNAL_DATA_DIR` overrides it.

```
task-journal/
  v2/
    events/<project_hash>.jsonl      # source of truth (append-only)
    state/<project_hash>.sqlite      # derived state (rebuildable)
  events/, state/, ...               # the journal from before 1.0 (archive)
  archive-<date>.tar.gz              # made by `task-journal archive`
```

Each project is identified by a hash of its path, so projects share the data
directory without collision. A linked git worktree uses the hash of its main
checkout.

## Architecture

A Rust workspace with three crates:

| Crate | Package | What it is |
|-------|---------|------------|
| `tj-core` | `task-journal-core` | Event schema, JSONL storage, SQLite state, lines, candidates, capture, brief |
| `tj-cli` | `task-journal-cli` | The `task-journal` command |
| `tj-mcp` | `task-journal-mcp` | The MCP server (built on `rmcp`) |

The Claude Code mod lives in `plugin/hooks/`. It reaches the core only through the
`task-journal` CLI.

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
claude plugin validate --strict plugin
claude plugin test plugin
```

Smoke test scripts live in `.beads/hooks/` (used by phased dev work; see
[CONTRIBUTING.md](CONTRIBUTING.md)).

## Changelog

See [CHANGELOG.md](CHANGELOG.md) for release notes.

## Contributing

Pull requests welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first. File bugs and
feature requests through the [issue templates](.github/ISSUE_TEMPLATE/). All
participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

MIT
