# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.0.2] - 2026-12-18

### Fixed
- **An entry with a PR number written as a number is kept.** When the mod's
  analysis gave a pull request as a whole number, `504` and not `"504"`, the whole
  entry was dropped as "a field has the wrong type". The number is now kept as its
  text, `"504"`, and the entry is written.
- **A session's tail is captured again.** A session that ended before the mod read
  it is captured later from its transcript. That capture asked the model at its own
  effort level for a reply of at most 4096 tokens: a model that thinks either way
  spent them on thinking, the JSON was cut before it closed, and after three tries
  the tail was dropped. The tail's capture now asks at low effort, for up to 16384
  tokens within ten minutes, and a reply that still runs into the limit says so in
  `task-journal captures`.
- **The mod works where an organization's plugin holds the system prompt and the
  compaction.** A plugin seated ahead of the mod, such as an organization's security
  default, can skip the mod's `prompt.compose` and `session.compact` hooks. The
  model then never read the journal's rules and wrote to it by hand, and a
  compaction replaced the conversation before the mod captured it. Now, once a turn
  was answered and the mod's `prompt.compose` hook never ran, the rules go with the
  next prompt, once a session and again after a compaction, and each capture reads
  its segment from the transcript, which keeps what a compaction summarised.
  `task-journal excerpt` names the last compaction it read past (`compacted`), and
  the brief and the rules go again after it.

## [1.0.1] - 2026-12-15

### Fixed
- **A piped run of Node's own test runner counts as a check.** The mod now reads
  its totals, `ℹ fail 1` and `ℹ pass 4` (`# fail 1` and `# pass 4` in TAP), so a
  piped `npm test` on it counts as failed or passed when its output keeps those
  lines, and a check that failed and later passed starts a capture. A failed run
  prints its failures after the totals, so a `| tail` may cut them off; then it
  counts as neither, as before.
- **The crate descriptions on crates.io are up to date:** the CLI's no longer
  mentions hypotheses, and the MCP server's names all six tools.

## [1.0.0] - 2026-12-14

Task Journal now keeps the journal by itself. Inside Claude Code the mod reads the
session at the moments that matter and writes the decisions, rejections and
findings with their reasons; the agent is no longer asked to write while it works.
Tasks can be grouped into lines, every decision carries a passport, and an agent
that attaches to a task gets a brief of where the work stopped. Classic hooks, the
classifier and everything that only served them are gone.

### Upgrading
- **Remove the old hooks.** If an older `install-hooks` wrote hooks into
  `~/.claude/settings.json` or `~/.codex/hooks.json`, run `task-journal doctor
  --fix`. It copies each changed file to `<file>.bak-<YYYYMMDDHHMMSS>` and leaves
  other entries alone.
- **The journal from before 1.0 stays readable.** Nothing is deleted or moved.
  `task_search` with `archive=true` and `task-journal search --archive` search it,
  the old logs of the project's git worktrees included; with no hit there, every
  old log, so a worktree removed before 1.0 is found too; such a hit says it may
  be another project's (`--archive --all-projects` searches every old log at
  once). A hit's title is its task's, on one line.
  `task_pack` reads an old task id from it, whichever old log holds it. `task-journal archive` packs it
  into `<data dir>/archive-<date>.tar.gz` and checks the archive. Add `--delete`
  only after you close the Claude Code and Codex sessions that still run an older
  version; it removes the old files only if the check passed.
- **The plugin's mod needs Claude Code 2.1.346 or newer.** On an older one, add the
  server by hand and the agent keeps the journal by hand.

### Added
- **Lines.** A line groups the tasks of one ongoing piece of work, such as a template
  factory with one task per template. A line is a task opened with `kind: "line"`
  (`create --kind line`). A task joins one with `line=<id>` (`create --line`) or
  later with `task_move` or `task-journal move --line` (`--no-line` takes it out).
  A decision on a line shows in the brief of every task in it. A session works in
  a task, never in the line itself. A line belongs to the project it was opened
  in: naming it from another folder fails with the journal that was searched.
- **Capture at key moments.** The mod asks the session's own model to read the
  conversation after a successful `git commit`, `gh pr create` or `gh pr merge`, a
  check that failed and later passed, every third prompt of yours, and a
  compaction. A check run in a pipe or a chain (`cargo test 2>&1 | tail`) counts
  too, by what it printed: with neither a failure nor a pass in its output (cut
  off by `| head`), it counts as neither. The answer goes through the new `task-journal capture`, which drops
  entries without a passport and ones already recorded; an entry with a field of
  the wrong type is dropped alone, its reason masked like its text, and a new task
  of which nothing is kept is not opened, nor the new line it named. A close the
  capture writes gets the branch, commit and PR of the checkout only within 15
  minutes of its segment's end. A rewind drops the files, commits and PRs gathered
  since the last capture from the next one's facts; the capture still reads the
  turns kept. A compaction that finds a capture under way waits for it, and starts
  no second one at once if it failed. A session can move between
  tasks, and each entry goes to its own task; new tasks of one capture that name
  the same new line share it. The model is asked for a checkpoint on every task
  whose work moved in the segment (an entry, a change, a commit), with entries or
  without, and to write a decision as the call itself, with what was done for it
  in the checkpoint. The model also gets the facts of the segment: the files read or
  changed, the commits made (from `git commit` output) and the pull requests opened
  (from `gh` output); it links each entry to the ones it is about, and gives each
  decision and rejection, and each new task in a line, a topic in the user's
  language. The mod shows no message about a write. The switch is
  `userConfig.capture`, on by default.
- **`task-journal captures`** lists the latest captures of the project: when, which
  session, how many entries went to which tasks, each dropped entry with its
  reason, and the captures that failed and why (`--all-projects`, `--json`). Every
  run of `capture` is noted in `v2/captures/<hash>.jsonl`; the mod notes a capture
  that failed before the write with `capture --failed`, and logs each dropped
  entry. A reply with no capture JSON is noted with its start: up to 200
  characters, cut at a space. A rule of a line that came without a mark is
  listed as a `rule without a mark`.
- **The tail of a session.** When a session ends or `/clear` runs before the last
  capture, the mod keeps the tail and captures it later: at once after `/clear`, at
  the next start in the same project after a session end. A tail older than 7
  days is dropped, and so is one whose capture failed 3 times (each try is a
  model call).
- **Attaching a session to its task.** On a session's first prompt (typed, sent
  from a phone, or handed over by an Agent SDK host to a session an app draws),
  `task-journal candidates` lists up to 8 open tasks and lines by branch name,
  words in the prompt and recency, and a small model (`haiku`, 3 seconds at most)
  picks one or none. With none, the first capture opens a task. A task the agent
  opens with `task_create` becomes the session's task by the id the server
  answered, after a `/clear` too.
- **A session nobody sees stays out of the journal.** In a session no terminal,
  app or phone draws (a plain `claude -p` run, a script on the Agent SDK) the mod
  picks no task, sends no brief, captures nothing and keeps no tail of it; the
  rules of a file still come with it. It leaves the stored tails of other
  sessions alone too: a run that short may end before their capture. Once an
  app attaches to such a session, the mod works there as in any other.
- **The brief.** `task-journal brief` (`pack` stays as an alias) and `task_pack`
  print where the work stopped and what is next, the rules of the line, the
  decisions and rejections of the line's other tasks, and the task's history with
  the latest 15 entries in full; of its checkpoints, the history keeps the
  latest only (`full` keeps them all), and each line of an entry's passport is cut
  at 500 characters (`full` keeps it whole). Its first line gives the task's title, id
  and status. The line's rules about the task's topic or files
  come in full with their why and their mark, as many as fit, and the rest of them
  by their first sentence with their mark; the rules with no mark come by their
  first sentence, and the rules of other topics are counted by topic on one line
  (`task_pack` on the line gives them all). A task with no topic yet gets every
  other rule by its first sentence, after those, in the room they leave. Marking
  a rule never pushes another out of the brief. "From other tasks" lists the decisions and rejections of the
  line's other tasks, open or closed, of the same topic or about the same files,
  newest first. The brief of a line groups its tasks by topic. The brief is at most
  12,000 characters; `full` is at most 32 KiB. The mod puts it in the prompt's
  context on the first prompt, after a capture moves the session to another task,
  and after a compaction. It stays out of the system prompt, so the prompt cache is
  not broken. A session that comes back to a task whose brief it read gets only
  the entries written since (`brief --since`), the other tasks' new decisions
  among them, or one line when there are none;
  after a compaction or on resume it gets the whole brief again, and so it does
  from a program too old for `--since`. A brief cached by
  another version of the program, or on another day, is rendered again.
- **A passport on decisions.** A `decision` or a `rejection` carries what was
  decided, why (`why`), who decided (`decided_by`: `user`, `agent` or `together`),
  and when. It can carry the options weighed (`alternatives`), what it grew out of
  (`grew_from`), files, commits, pull requests (`prs`) and the decision it replaces
  (`supersedes`), which it retires as a `supersede` entry does. On a call the user
  made it can keep the user's own words (`quote`, cut at 300 characters). A
  capture also stores the place in the conversation. `event_add` takes all of
  these fields; `task-journal event` takes the same ones except `files` and
  `commits`.
- **Marks and topics.** A decision or a rejection carries a mark: the files and
  folders it governs (from the project root; a folder ends with `/`; a full path
  in the project, through a symbolic link too, is kept from the root of its
  working copy, a git worktree's own root for a file in one; a path never points
  inside a worktree's folder, since a worktree can be deleted: a path into a
  worktree inside the project is kept from that worktree's root, and so is one
  in a tail captured after its worktree was removed) and a topic of one or two lowercase
  words. A task in a line has a topic too; the capture gives one to a task in a
  line that has none yet. The capture sets them; `event_add` takes `topic`, `task-journal event` takes `--topic`, and
  `task-journal mark <id> --files a,b/ --topic t` marks an entry already written
  (an `amend` entry; the newest mark wins) or gives a task its topic.
- **A line's rule at the moment of work.** A decision or a rejection of a line is a
  rule for its tasks. When the agent reads or changes a file a marked rule governs
  (Read, Edit, Write or NotebookEdit), the mod adds the rule after the tool's
  result: its line, the whole text, the why and the id, at most 5 rules and 4,000
  characters per call. Each rule comes once per conversation and again after a
  compaction; a subagent has its own count. The user does not see the note, and a
  rule never blocks a call. The mod reads the rules from the new `task-journal
  rules` once, and again after the journal is written: by a capture, a journal
  tool or a `task-journal` command the agent runs with its Bash tool (a command
  you run in your own terminal is not seen). A file reached through a symbolic
  link to the project's root (or above it) that the session's folder was opened
  by, or on Windows with its drive letter in another case, gets its rules too, and
  so does a file in another worktree of the project: `rules` lists the root of
  every working copy, a worktree inside the project in each spelling of its root
  too, and the mod reads a file from the deepest root it is under.
- **A `checkpoint` entry.** It records where the work stopped and the next step.
  The brief says on which day the latest one was recorded, how many days ago, and
  how many entries the task got after it.
- **`task-journal why <file, commit, PR or tracker id>`** lists the tasks about it,
  each with its goal and line, then the decisions and rejections about it, newest
  first, each with its why: the ones that have it in their refs or their mark (a
  path from the project root; a full path in the project, or a path from the
  folder you are in, is asked from the root; a file inside a folder they name; a
  bare file name wherever it is; a commit by 7 digits or more; a PR by number or
  URL) or name it in their text (a PR as `#71` or `PR 71`, a commit by its hash,
  a file by its name or path as a whole word, or by its end there). The
  agent gets the same from `task_search` with `about`, each task with its line.
- **`task-journal decisions`** lists decisions and rejections, newest first;
  `--by agent` shows the calls the agent made without the user, to review them;
  `--rules` lists only the lines' own, and `--unmarked` every one with no mark,
  past the default limit of 20.
  `--since` takes a day or a time, `--all-projects` reads every project.
- **Secrets stay out of the journal.** Before an entry is written, keys and
  tokens of known formats (AWS, GitHub, GitLab, Slack, Anthropic, OpenAI, Stripe,
  Google, npm, JWT), private keys, the password in `scheme://user:password@`, a
  Bearer or Basic authorization, and the value after names such as `password=`,
  `api_key:`, `SECRET_KEY=` or `--token` become `[redacted]`. A value after such a
  name stays only when it is clearly no secret: a keyword (`undefined`,
  `required`), a lowercase word of up to 16 letters, a reference
  (`process.env.SESSION_SECRET`, `$GITHUB_TOKEN`, `accessToken`), a number of up
  to 4 digits or a longer one after a name that counts (`max_tokens`), or a path
  or URL after a name that holds one (`SECRET_FILE=/run/secrets/db`), whose own
  secrets are still masked.
  `export` in `md`, `json` and `html` masks entries written before this, and
  writes the home folder as `~`; `export --format sqlite` stays a full copy.
- **A band above the prompt** shows the session's task and its line.
- **`task-journal archive`** packs the pre-1.0 journal and checks the archive;
  `--delete` removes the old files only after the check passed. A data folder
  with only empty old folders has nothing to archive.
- **`task-journal doctor --fix`** removes the `task-journal` hooks older versions
  left in `~/.claude/settings.json` and `~/.codex/hooks.json`. `doctor` also says
  whether an old journal folder exists.
- **`list --tree`** shows lines with their tasks.
- **For the mod:** `task-journal state`, `candidates`, `capture`, `excerpt` and
  `rules`, with one-line JSON output.

### Changed
- **A new store, `<data dir>/v2/`.** New entries go to `v2/events/<hash>.jsonl`, with
  `v2/state/<hash>.sqlite` derived from it. The schema starts again from one base
  migration, events carry `schema_version` `2.0`, and `state` prints `tj-state/2`.
  History in the new store starts fresh.
- **A linked git worktree uses its main checkout's journal,** so one task is not
  split in two when the work moves to a worktree.
- **The server's instructions depend on the client.** The server the plugin starts
  (the plugin sets `TASK_JOURNAL_MOD=1` on it), on Claude Code 2.1.346 and newer,
  tells the agent the journal keeps itself: read it when you ask why, write only on
  request. A server added by hand, and every other client, gets the manual flow:
  open a task, record as you go, close with an outcome.
- **Six MCP tools:** `task_search`, `task_pack`, `task_create`, `event_add`,
  `task_close`, and the new `task_move`, which puts a task in a line or takes it
  out. `task_search` gets `archive` and `about` and loses `module`;
  `task_create` gets `kind`, loses `modules`, and `parent` is now `line`; `event_add` gets the
  passport fields (`quote` among them), `files` and `commits`; `task_close` loses
  `module_notes`.
- **A parent can only be a line,** and a line has no parent.
- **`state` and `event` lose options.** `state` has no `archive` or `modules`;
  `event` has no `--suggested` or `--origin`.
- **`migrate-project` moves only `events/` and `state/`.**
- **`ingest-hook` is kept as a hidden command that does nothing,** so hooks left by
  an older `install-hooks` do not fail before `doctor --fix` removes them.
- **Rust 1.89 or newer** is needed to build (it was 1.88).

### Removed
- **The classic hooks and what ran on them:** `install-hooks`, the classifier,
  nudges and reminders, push-recall, the toast about a write, the status line, and
  the `TJ_PLUGIN_HOOKS`, `TJ_MOD_ACTIVE` and `TJ_IN_CLASSIFIER` variables. The mod
  settings `nudge_after_turns` and `distill_on_compact` are gone too. `hooks.json`
  only registers the mod.
- **Modules, the project chronicle, global memory and embeddings:** the `module`
  command, `memory_note`, the `module_*` tools, `embed`, `ask`, `recall`,
  `remember`, `preferences`, `consolidate`, `dream` and the LLM helpers.
- **Commands for reading by a person:** `ui` and the terminal interface, `stats`,
  `rejected`, `export-pr`, `check`, `gaps`, `export-memory`, `statusline`.
- **Bookkeeping commands:** `capture` in its old form, `artifact-add`, `stale`,
  `pending`, `pending-gc`, `cleanup-noise`, `goal`, `external`, `reclassify`,
  `backfill`, `complete`, `classify-worker`, `nudge`, `recall-hook`, and the
  `pack --external` flag. A goal is set when a task is created; a change of course
  is a decision.
- **MCP tools:** `task_check`, `artifact_add`, `memory_note`, `module_list`,
  `module_page`, `module_save`, `module_link` and `module_backfill_candidates`.
- **From the plugin:** the slash commands, the `task-journal-distiller` agent and
  the `rejected` skill. The `task-journal` skill is rewritten for the new model.
- **Completeness scores and honesty scores,** and the `[?]` and `unconfirmed`
  marks in the brief.
- **The entry type `hypothesis`** (record such a thing as a `finding`), the status
  `suggested`, the authors `classifier` and `hook`, and the sources `hook`, `dream`
  and `manual`.
- **The Loom binding.**
- **Dependencies** `ureq`, `model2vec-rs` (and the `embed` feature), `mockito`,
  `ratatui` and `crossterm`, `fd-lock` from the CLI, and the CI jobs for
  `--no-default-features`.

### Fixed
- **The MCP server exits when Claude Code stops it,** even while the client keeps
  its input open; it used to stay behind.
- **`task-journal candidates` run in a terminal answers at once** instead of
  waiting for input that never comes.
- **Auto mode no longer refuses the journal's writes.** The mod used to add
  `session_id` to a journal call after auto mode had checked it, and auto mode
  refuses a call a hook changed. The mod now leaves every call as the agent wrote
  it and names the session id in the system prompt, so the agent passes it as
  `session_id` to `task_create`, `event_add` and `task_close`; left out, the server
  takes it from its environment, as before.
- **On Windows, reading the journal no longer fails while another process writes
  to it.** A write locks the log file, and Windows refuses to read a locked file,
  so a session could fail with os error 33 while another one recorded. A read now
  waits for the write to finish, for 5 seconds at most.
- **Dependencies with published security advisories are updated:** `rusqlite` 0.41
  (`libsqlite3-sys` 0.39), `rmcp` 3.13 and `serde_json` 1.0.157. `url` left the
  tree together with `ureq`. `cargo audit` finds no vulnerabilities.
- **A full file path in an entry keeps its leading `/`** in the index; it was cut
  off, so `why` could miss the entry by its refs.

## [0.32.0] - 2026-11-06

Less noise in the agent's context. Measured on 300 sessions: push-recall was
added to tool results 13,696 times, almost never about the work at hand.

### Changed
- **Push-recall only on a strong match with the session's task.** A hit must be a
  rejection or decision the agent or the user recorded (classifier output is not
  trusted) on the session's active task or a task of the same module, sharing a
  file, issue or commit with the tool call, or at least three meaningful words
  (more for a long call) — one shared word used to be enough. Paths count as
  files, not words; what an edit writes (`content`, `old_string`, `new_string`)
  doesn't count at all; `UTF-8` or `SHA-256` is not an issue key. No session
  task, no recall. At most one hit, at most once per ten tool calls of a session
  (`TJ_RECALL_EVERY`), never for the journal's own tools. It arrives as
  `additionalContext` for every tool: the async hook's `updatedMCPToolOutput`
  never reached the model and rewrote other servers' output.
- **The session start is one line.** It names the open task the session most
  likely continues — its own after a resume or compaction, else the one the git
  branch names (the branch, or an issue key in it), else the folder's latest — and
  how to resume it. Resume packs, honesty scores and chronicle gaps are on request
  (`task_pack`, `task-journal check`, `module_list`).
- **No chronicle line in replies or prompts.** `task_create` no longer carries a
  `chronicle` field, and the mod no longer adds a chronicle reminder to prompts.
- **Short MCP instructions.** Seven plain lines on what to record and why, without
  capitals or "NON-NEGOTIABLE".
- **Hooks ship with the plugin.** `plugin/hooks/hooks.json` wires the session start,
  push-recall and model switches (`ingest-hook --from-plugin`, never the classifier
  queue). `install-hooks` for Claude Code now only takes the hooks earlier versions
  wrote out of `settings.json`, after copying it to
  `settings.json.task-journal-backup-<time>`, and only once it finds an installed
  plugin that ships the hooks; Codex is unchanged. Beside the plugin's hooks (the mod
  sets `TJ_PLUGIN_HOOKS`), a hook, `nudge` or `recall-hook` still left in
  `settings.json` stands down, and a model switch is recorded once even where both
  run (Claude Code without the mod). `--auto-capture` and `--proactive-recall` no
  longer apply to Claude Code, and `/rewind` typed in a prompt is no longer recorded
  there.
- **The classic nudge runs on a session's first prompt and then every sixth**
  (`TJ_NUDGE_EVERY`), not on every prompt, and no longer shouts.
- **Rejections.** The keyword heuristic and `backfill` file a rejection only for an
  approach ruled out in so many words ("decided against", "ruled out",
  "Rejected: …", "отказались от", "tried X … didn't work"), not for a bug report, a
  log line or a test report. Whatever its words, a classified rejection must read
  like one: at most 600 characters, no paragraphs, headings, tables or code, not a
  question. The classifier drops compaction summaries and notifications, and a raw
  tool call unless it is evidence.

### Added
- `task-journal cleanup-noise [--dry-run] [--all] [--yes]` retires what the
  classifier once filed as reasoning but is not: raw tool calls (except as
  evidence), compaction summaries, harness notifications, and "rejections" that are
  whole answers or questions. Each gets a correction stamped with the entry's own
  time (the journal stays append-only), which keeps it out of packs and recall
  without moving anything in the "newest first" views. A correction cannot be taken
  back: `--dry-run` lists every entry in a file, and `--all` writes only with
  `--yes`. Only classifier entries and old `backfill` keyword rejections are
  touched.

## [0.31.2] - 2026-10-05

### Changed
- The mod shows the session's task in a band above the prompt instead of the
  status line under it. Claude Code draws a plugin's status line as one of its
  pinned warnings, yellow with a `⚠`, so `⚠ task-journal: 📓 no task` read as an
  error. The band shows only while the session has a task; without one the mod
  draws nothing. It sits on top of another plugin's band rather than replacing it.

## [0.31.1] - 2026-10-04

### Fixed
- The session start now names the chronicle's most important gap (for
  example "no module map yet") also when the project has no open task. Before,
  the hook returned before reaching that line, so a project whose tasks were
  all closed never got the invitation to map it.

## [0.31.0] - 2026-10-04

The journal becomes a map of the system. A project splits into modules — parts
of the system by meaning, not folders or tickets — every task belongs to one or
more, and each module keeps its history. The agent keeps this chronicle up by
itself: the journal says what is missing and what to do about it.

### Added
- **Modules.** `module_save` creates or updates a module: name, description,
  `hints` (code path prefixes and terms), `state` — a short living text of how
  it works now — and status (`active`, `retired`, `merged`). Modules live in
  the journal as a new `module` event, so a rebuild restores them.
- **Links.** `task_create(modules=[...])`, `module_link` for many tasks at once,
  and `task_close(module_notes=[...])`: one line per module on what the task
  changed there. Links ride in the `open` / `amend` / `close` events 0.30
  already reads. An unknown module fails the call before anything is written;
  a merged module links to the one that took it over.
- **Module page.** `module_page` (CLI `module show`): the module's state, the
  active decisions, rejections and constraints of all its tasks, open tasks,
  and history. A task's pack names its modules.
- **Suggestions without a model.** A new task without modules gets
  `suggested_modules` from its words (English and Russian forms) and, for old
  tasks, its files.
- **The chronicle keeps itself up.** The journal names what is missing — no
  module map, tasks without a module, a module whose state lags behind its
  tasks, an active task without a module — at session start (every client,
  Codex included), in `task_create` / `task_close` / `module_list` replies, in
  `task-journal state` (`archive`), and in the Claude Code mod when a gap opens
  mid-session. The mod's status line shows the task's modules.
- **Mapping and sorting old work.** `/task-journal:map` and the skill's steps:
  propose modules, confirm with the user, save them, sort past tasks with
  `module_backfill_candidates` (paged with `limit` / `offset`), confirm, link —
  leftovers to a catch-all module — and write each module's first state.
- **One map per repository, worktrees included.** A git worktree reads and
  writes the module map of its main checkout, while its tasks stay in its own
  journal. A module's page, task counts and staleness gather the tasks of the
  main checkout and of every worktree, removed ones too. Worktrees register
  next to the journals, and their module links carry the main checkout's id,
  so the registry can be rebuilt from the journals.
- CLI: `module list|show|save|link|candidates`, `create --modules`,
  `close --module-note module=text`; `task_search` / MCP gain a `module` filter.

### Changed
- `migrate-project` re-keys the module tables too.
- Task views (`events list`, every `export` format, backfill) skip `module`
  lines, so hosts that group an export by task id see no phantom tasks. The
  JSONL log itself remains the full record.

### Upgrading
- Restart open Claude Code and Codex sessions after `cargo install --force`.
  The first command re-indexes the project once.
- A 0.30 binary next to 0.31 skips `module` lines with a warning and keeps all
  tasks; 0.31 re-indexes once afterwards, so no module is lost.
- Existing tools, commands and packs work as before. What is new before you
  create a module: the session start shows a `📚 Chronicle:` line inviting you
  to map the project, `task_create` replies may carry
  `chronicle` and `suggested_modules`, and `task-journal state` gains
  `archive` and `active.modules`.

## [0.30.0] - 2026-10-04

Claude Code 2.1.287 added mods: plugins that run inside Claude Code and can
shape the system prompt, the compaction and the status line. This release ships
a Task Journal mod, makes every session (Claude Code and Codex alike) keep its
own active task, and fixes what a full audit of the journal turned up.

### Added
- **Task Journal mod for Claude Code 2.1.287+**, bundled with the plugin
  (`plugin/hooks/`). It keeps the session's active task in the system prompt, so
  a compaction can no longer lose it, and asks the compaction summary to keep
  the task id. Right before a compaction it asks the model what was decided but
  never logged and records those as `suggested` events. It shows the task in
  the status line, toasts each entry, and reminds the agent to log only after
  several prompts without an entry. Options: `nudge_after_turns`,
  `distill_on_compact`. While it runs, the classic hooks skip what it replaces
  (the reminder, per-message classification, the transcript catch-ups) and keep
  the rest (resume packs, push-recall, `/rewind`). On Claude Code older than
  2.1.287 the mod doesn't load and everything else works as before.
- **Per-session active task.** Events carry their session id and the index
  keeps it, so two sessions in one project each resume their own task instead
  of whichever task was touched last. Codex sessions bind the same way: the MCP
  server reads the session id Codex sends with each tool call. Only deliberate
  writes bind a session — a hook's model-switch note or a classifier's guess
  landing on another task no longer pulls a fresh session onto it.
- `task-journal state [--session] [--prefer]`: the session's active task,
  counts and latest entries as JSON (schema `tj-state/1`).
- `task-journal event --suggested --session --origin` for integrations, and an
  optional `session_id` on the MCP write tools.
- `task_search` honours `status` and `project`; with an empty query it lists the
  project's tasks, and its result gains a `tasks` field (title, status, goal).
- `doctor` reports whether `codex` is on PATH.

### Fixed
- **Re-indexing is linear and resumable.** Rebuilding the index cost time
  quadratic in the journal's size (a 7,000-event journal: ~30 s); it is now
  linear (~1.5 s for the same journal), commits in chunks, and a run that is
  cut off picks up where it stopped instead of starting over.
- **An older binary next to this one can't corrupt the index.** A 0.29 server
  still running in an open session would rebuild the index without the new
  columns; the next 0.30 call now notices and repairs it.
- **Goals and external links survive a rebuild.** They lived only in SQLite; a
  rebuild from the log dropped them, Loom links included. They are now in the
  journal (on the open event, or an `amend` event for later changes).
- **Corrections take effect.** A `correction` now hides the event it corrects
  from every pack section and from `export-pr`.
- **Packs say what is unconfirmed.** Suggested decisions and rejections are
  marked; compaction markers and model-switch records no longer appear as
  decisions, in `export-pr`, in recall or in global memory; a compact pack keeps
  its gap summary; a cached pack no longer shows stale linked-task status.
- **Auto-capture stays in its project.** The shared `pending/` queue was
  processed by whichever project's worker ran first, so one project's chunks
  could land in another's journal. Entries are now scoped to their project,
  processed oldest first, and the classify worker holds an OS file lock, so two
  workers can no longer pick up the same chunk.
- A crash mid-write no longer costs the next event too; schema migrations are
  atomic and safe when two processes open a fresh database.
- `PostToolUse` chunks are capped and no longer turn tool output into bogus
  `constraint` events; push-recall shows each hit once per session.
- `pending retry` really retries, and `ingest-hook` no longer deletes failed
  chunks before they can be retried.
- The `codex` backend no longer triggers your own Codex hooks from inside a
  `dream` or `complete` run.
- `dream` no longer skips sessions forever after a scoped or partly failed run,
  drops events for task ids the model made up, and survives an unreadable
  transcript. `backfill` detects imported sessions reliably and indexes them.
- FTS search no longer fails on punctuation or words like `AND`.
- An empty `.git` directory (as Codex's sandbox briefly mounts in `/tmp`) is no
  longer taken for a repository root; like git, a `.git` directory needs `HEAD`.
- `task_close` harvests artifacts from the project dir; `event_add` and
  `artifact_add` reject unknown task ids instead of writing orphan events.
- `migrate-project` carries the WAL, the pending queue and the push-recall log
  along, and keeps a backup of a destination journal it replaces.
- `export`, `events list`, `rejected`, the TUI and the extractor got smaller
  fixes (malformed lines, char-safe ids, key repeats, char counts).

### Changed
- The removed `ClaudeBinaryRunner`, the unused dream backends and the
  `FileChanged` / `watchPaths` / `TJ_ASYNC_REWAKE` paths are gone; they were never
  reachable.
- `task-journal-core` is pinned once in the workspace; publishing waits for fmt,
  clippy and tests to pass.
- An `amend` line is skipped (with a warning) by binaries older than 0.30.0.
- After upgrading, restart open Claude Code and Codex sessions; the first
  command re-indexes the project once.

## [0.29.0] - 2026-09-25

Three months of Claude Code releases (2.1.196 → 2.1.281) changed how hooks are
timed and what they receive; Codex grew a hook system of its own. This release
catches up with both.

### Added
- **Codex support.** `install-hooks --client codex` wires the journal into
  `~/.codex/hooks.json` (or `.codex/hooks.json` for `--scope project`). Codex
  sends the same stdin payload and reads back the same
  `hookSpecificOutput.additionalContext`, so the resume pack, the nudge and the
  background capture all work unchanged. The wiring is trimmed to what Codex
  supports: `SessionEnd` gets the 3-second timeout that is its documented
  maximum, and `PostModelSwitch` is left out (Codex has no such event). With
  `codex mcp add task-journal -- task-journal-mcp` the MCP tools are available
  there too.
- **`codex` LLM backend.** `--backend codex` / `TJ_BACKEND=codex` now runs the
  local `codex exec` on your Codex subscription — no API key, like `claude-p`.
  `TJ_CODEX_MODEL` picks the model, `TJ_CODEX_TIMEOUT_SECS` bounds the call.
- **Model switches are recorded.** With `--auto-capture`, a `PostModelSwitch`
  hook (Claude Code 2.1.251+) lands a `constraint` on the active task: "Model
  switched (auto): claude-opus-5 → claude-haiku-4-5". Which model did the work
  is a fact about the task that neither the diff nor the transcript keeps.
- **Stale resumes re-inject the active task.** Claude Code 2.1.251+ reports
  `seconds_since_last_response` on `resume` and `fork`. A conversation picked up
  after eight hours or more now gets the active-task reminder it used to get
  only after a compaction, labelled with the gap ("Active task, idle for 14h").
  A fresh resume still gets nothing — its context is intact.

### Fixed
- **The SessionEnd catch-up no longer gets cancelled.** Claude Code 2.1.268
  gives `SessionEnd` hooks a shared 1.5-second budget unless a per-hook
  `timeout` raises it. `install-hooks` wrote no timeout, so the last-chance
  ingest — the one that closes the gap at the end of a session — was killed
  mid-run. It now declares 30 seconds (3 on Codex, its documented cap).
- **The capture hooks no longer make the chat wait.** `PostToolUse`, `Stop`,
  `PreCompact` and `PostModelSwitch` are installed with `"async": true`, so the
  classifier runs in the background with no timeout against it.
- **One MCP declaration, not two.** `plugin/.mcp.json` duplicated the
  `mcpServers` entry in `plugin.json`, which could connect the same stdio server
  twice. Removed, with a test that keeps it removed.
- **The manifests agree on the version.** `marketplace.json` (0.14.2),
  `plugin.json` (0.28.4) and `plugin/package.json` (0.10.3) had drifted apart —
  the marketplace advertised a three-month-old release. All three now track the
  crate version, enforced by a test.
- **INSTALL.md no longer points at `$CLAUDE_HOOK_NAME` / `$CLAUDE_HOOK_TEXT`.**
  Claude Code never set those variables; the hook reads its payload from stdin.

### Changed
- **`codex` is no longer an alias for the OpenAI API backend.** It used to mean
  "OpenAI-compatible API with `OPENAI_API_KEY`"; that is now `openai` (and
  `codex` means the Codex CLI). Set `TJ_BACKEND=openai` if you relied on the old
  name.
- The distiller subagent runs with `omitClaudeMd: true` (Claude Code 2.1.271),
  so a background gap-fill no longer loads every CLAUDE.md into its context.
- A guard test keeps the MCP server instructions under the 2,048-character cap
  clients truncate at (`CLAUDE_CODE_MAX_MCP_DESCRIPTION_LENGTH`, 2.1.280).

## [0.28.4] - 2026-06-29

### Fixed
- **`SQLITE_BUSY` on concurrent first open of the global memory DB.** The
  cross-project memory database (`memory.sqlite`) is opened concurrently by
  sessions from different projects. The one-time WAL conversion on the first
  open of a fresh/rollback-mode DB takes a brief exclusive lock; with no
  `busy_timeout` in effect, a second process opening at the same instant hit
  `SQLITE_BUSY` on the conversion itself. `memory::open` now sets
  `PRAGMA busy_timeout=5000` *before* `PRAGMA journal_mode=WAL`, so concurrent
  first-opens wait instead of erroring.

## [0.28.3] - 2026-06-18

### Fixed
- **`task_create` ENOENT on a missing events log.** `rebuild_state` /
  `ingest_new_events` opened the project's events JSONL with no guard, so the
  first journal touch in a brand-new project (e.g. a fresh git worktree)
  crashed with "No such file or directory". A missing log now reads as zero
  events (`Ok(0)` on `NotFound`). This completes the fresh-worktree fix started
  in 0.28.2 (`project_hash::from_path`).

## [0.28.2] - 2026-06-18

### Fixed
- **`task_create` ENOENT on first use in a Loom session.** Project-path
  resolution (`project_hash::from_path`) canonicalized the project directory,
  and `canonicalize` returns "No such file or directory" when the path does
  not exist yet — so a task session whose worktree wasn't checked out failed
  before writing anything, even though the data directory existed. When the
  path is merely absent, resolution now falls back to a lexical absolutisation
  that touches no filesystem; other canonicalize errors still propagate.

## [0.28.1] - 2026-06-18

### Fixed
- **Artifact drift false positives.** Two issues surfaced dogfooding 0.28.0:
  - The file-path extractor captured semver version directories (e.g.
    `…/superpowers/5.1.0`, `…/template-bridge/1.0.0`) as files because the
    trailing `.0` looked like an extension. A numeric-only "extension" is now
    rejected — real file extensions contain at least one letter.
  - Artifact drift resolved file paths and commits against the current working
    directory. It now anchors to the **project root** (git / `.task-journal`
    boundary), so relative paths and commits resolve correctly even when
    `check` is invoked from a nested subdirectory of a monorepo
    (`project_hash::project_root` is now public).

## [0.28.0] - 2026-06-18

### Added
- **Pack honesty score + artifact drift detection** (inspired by
  [mex](https://github.com/theDakshJaitly/mex)). Deterministic, zero-LLM
  checks that a task's recorded artifacts still match reality:
  - New `GapKind`s in `completeness`: `MissingFile` (a referenced file is gone
    from disk), `DeadCommit` (a referenced commit hash is unknown to git),
    `BrokenLink` (a local-file link is missing). A pure
    `check_artifacts(arts, file_exists, commit_alive)` core plus a git/FS
    wrapper `assess_artifacts`; wired into the pack via `artifact_gaps_for_cwd`
    (silent outside the project's git repo, so no false drift).
  - **Honesty score 0–100** — `CompletenessReport::score()` deducts each gap's
    weight (error −10, warn −3, info −1). Rendered in the pack's Completeness
    section as `honesty score: N/100`.
- **`task-journal check <id> [--json]`** — print a task's honesty score and
  gaps (like `mex check`).
- **`task-journal gaps <id> [--fill]`** — list gaps, or with `--fill` emit a
  targeted, deterministic gap-fill prompt embedding the current pack (like
  `mex sync --dry-run`) for the in-session agent to close — no LLM call in the
  binary.
- **`task_check` MCP tool** — returns `{score, gaps:[{kind, severity, detail}]}`
  so an in-session agent can self-assess a task before closing.

## [0.27.0] - 2026-06-17

### Added
- **Clickable, typed artifact links on the task card.** `Artifacts` gains a
  `links: [{kind, url, label}]` field rendered in the pack as
  `[label](url) (kind)`. Two sources feed it:
  - **Auto at close** — the harvest now resolves the repo's web URL (`gh repo
    view`) and emits ready-to-click links for the PR (labelled `PR #N`), the
    commit (`…/commit/<sha>`), and the branch (`…/tree/<branch>`), so a bare
    commit hash becomes a real link.
  - **`artifact_add`** — a new MCP tool (and `task-journal artifact-add` CLI
    command) lets the agent attach arbitrary references — a design doc, a
    deploy/preview URL, a dashboard — as `artifact_add(task_id, kind, url,
    label)`. Stored as a `finding` event whose `meta.artifacts` is merged by
    `index_event`, so it surfaces on the card without new storage.

  The flat token vectors (commit_hashes, pr_urls, …) are unchanged and still
  power artifact search / task relatedness.

## [0.26.6] - 2026-06-17

### Added
- **Short PR references are captured too.** The artifact extractor now reads
  `PR #51` / `PR#51` / `pull request #51` from event text (normalised to
  `PR #51`), not just full `/pull/N` URLs — anchored to the PR keyword so a
  bare `#3` in prose is not mistaken for a PR.
- **Close harvest finds the merged PR even after the branch is gone.** When a
  task is closed on `main` (the branch already deleted, so `gh pr view` finds
  nothing), the harvest falls back to GitHub commit search
  (`gh pr list --search <HEAD-sha> --state merged`) to recover the PR that
  introduced the current commit. Still best-effort — no `gh`/match just yields
  no PR.

## [0.26.5] - 2026-06-17

### Added
- **Closed tasks become a clickable ledger.** When a task is closed,
  `task_close` / `close` now harvests the real refs of what shipped — the
  current commit, branch, and (when `gh` is available) the PR URL — straight
  from `git`/`gh` and stamps them onto the close event as structured
  artifacts. The resume pack renders them under **Artifacts** (`commits:`,
  `branches:`, `PRs:`), so a month later the task shows *where it landed*
  without relying on the agent having typed the refs into prose. Deterministic
  and best-effort: no repo, no `gh`, or a detached HEAD just yields fewer
  artifacts and never fails the close. Structured artifacts ride in
  `event.meta["artifacts"]` and are merged with the existing text-scrape in
  `db::index_event`.

## [0.26.4] - 2026-06-17

### Fixed
- **Auto-classifier no longer fails every chunk.** The `claude -p` classifier
  passed the prompt as a positional arg right after `--disallowed-tools`, which
  the current `claude` CLI parses greedily — it swallowed the prompt words as
  bogus deny-rules (`Permission deny rule "You" matches no known tool`) and
  failed every classification, silently piling chunks into the pending queue.
  The classifier now feeds the prompt on **stdin** (like the `complete`/enrich
  and dream backends already did), so chunks classify instead of dead-lettering.
  The backlog drains on its own as the capture hook re-spawns the classify
  worker — no operator action needed.

## [0.26.3] - 2026-06-16

### Added
- **Loom spine — one journal per board task.** When the MCP runs inside a Loom
  task session (`LOOM_TASK_ID` set), `task_create` resolves or creates a single
  journal keyed by an `loom:<id>` external reference, so every `task_create`
  call in the pipeline shares the same journal and the agent's reasoning lands
  on the board task's history. Env-gated: without `LOOM_TASK_ID` behavior is
  unchanged. Adds `db::task_id_by_external` for idempotent resolution.
- **`pack --external`** — `task-journal pack --external loom:t-abc` renders a
  task's resume pack by its external reference instead of its `tj` id, so a
  consumer that only knows the board task id can fetch its journal. The
  positional task id still works unchanged.

## [0.26.2] - 2026-06-16

### Added
- **`ask --json`** — `task-journal ask "<query>" --json` emits the semantic
  search hits as a JSON array (task_id, project_hash, event_type, text, score)
  for machine consumers like the Loom host; no matches yields `[]`. Mirrors the
  existing `recall --json`.

### Changed
- **Resume packs read clean.** Auto-recorded compaction / session-continuation
  markers (e.g. "This session is being continued…", "Conversation compacted
  at…") are machine noise the classifier sometimes files as decisions. The pack
  now drops them from the recent-events, rejected and active-decisions sections
  and de-duplicates exact repeats, so the dossier reads as crisp reasoning. The
  append-only journal still records every marker — only the rendered pack hides
  them.

## [0.26.1] - 2026-06-14

### Fixed
- **No more Windows stack overflows from the CLI dispatch.** The command
  dispatch sits near Windows' 1 MiB main-thread stack limit (a single added
  branch overflowed it). `main` now runs the real work on a 16 MiB worker
  thread, so the dispatch can grow safely and a `STATUS_STACK_OVERFLOW` at
  startup can't recur. Exit codes and panics still propagate.

### Added
- **`/clear` no longer drops the last segment.** A new `SessionEnd` hook (wired
  by `install-hooks --auto-capture`) runs the same transcript catch-up as `Stop`
  when the session ends with reason `clear` — the last chance to capture the
  final segment before `/clear` orphans the transcript. Gated to `clear` so it
  doesn't re-process what `Stop` already handled on other exits.
- **`recall --json`** — `task-journal recall "<context>" --json` emits the
  cross-project memory hits as a JSON array (task_id, project_hash, event_type,
  text, score) for machine consumers like the Loom host; empty/missing memory
  yields `[]`.

## [0.25.1] - 2026-06-14

### Fixed
- **Distiller subagent no longer pins fragile MCP tool names.** The
  `task-journal-distiller` agent dropped its explicit `tools:` list (which named
  the journal MCP tools under one marketplace-specific prefix and would have left
  the agent unable to write events on any install with a different prefix). It
  now inherits the session's tools, so it can always reach the journal MCP.

### Added
- **`task-journal capture status`** — reports whether realtime capture is ON or
  OFF (the `.capture-disabled` marker) without changing it.

### Added
- **In-session compaction distiller.** A new `task-journal-distiller` subagent
  (Haiku, `background: true`) reads a just-compacted conversation segment from
  the transcript file and backfills the decisions / rejections / findings that
  weren't logged yet for the active task — via the journal MCP, never closing a
  task. Because it runs as an in-session subagent it costs no separate `claude
  -p` call (~5k token overhead vs ~46k) and doesn't block the main chat. After a
  compaction, the `SessionStart` hook now adds a short advisory suggesting the
  main agent delegate the segment to it (the platform doesn't let a hook spawn a
  subagent, so this is advisory; the existing deterministic catch-up remains the
  guaranteed safety net). Disable the hint with `TJ_DISTILLER_HINT=0`.

### Changed
- **Cheaper, honest `complete` stats.** One-shot `claude -p` calls now pass
  `--disallowed-tools` (we never use tools), keeping the built-in tool schemas
  out of the prompt and roughly halving the harness overhead. The stats line now
  leads with the real dollar cost for `claude -p` (whose token counts are muddy —
  a big prompt lands in `cache_creation`, not `input_tokens`) and shows clean
  token counts only for API backends; token sizes scale to `M`. When a
  cost-reporting backend is used, a one-line tip points at `--backend anthropic`
  (direct Haiku API, ~50× cheaper per task by skipping Claude Code's overhead)
  or `--backend ollama` (free, local).

## [0.24.0] - 2026-06-13

### Added
- **`complete` reports tokens spent and saved.** Each finalize now prints what
  it cost and what it compresses: `complete tj-x: … | spent 1.5k tok ($0.0012) ·
  saved ~88k→1.5k tok (59×)`. **Spent** is exact, pulled from the backend's own
  usage report (the `claude -p` JSON envelope's `usage`/`total_cost_usd`,
  Anthropic/OpenAI `usage`), summed across the judge call and any `--enrich`
  calls. **Saved** is an estimate of memory compression — the raw transcript
  size of the task's sessions vs its compact pack (≈ chars/4). A batch run ends
  with a `Totals across N task(s):` line. Backends expose usage via a new
  `LlmBackend::complete_usage` method (default: no usage), so custom backends
  keep working unchanged.

Finalize, retuned after running `complete` on real 12-session tasks: the fast,
reliable judge-only path is now the default, and the slow session-enrich pass is
opt-in.

### Changed
- **`complete` is judge-only by default; enrich is opt-in via `--enrich`.**
  Finalizing through the model's judgment (retitle + close + outcome) takes
  seconds and is what gives ~90% of the value. The session-backfill pass — one
  `claude -p` call per session, minutes on a big multi-session task — proved too
  slow to be the default, so it now runs only with `--enrich`. (The old `--quick`
  flag is gone: its behaviour is the default. Replace `complete <id> --quick`
  with `complete <id>`, and `complete <id>` with `complete <id> --enrich` if you
  want the old full behaviour.)

### Fixed
- **`complete` survives a non-JSON enrich reply.** When the backfill model
  answered with prose instead of the requested JSON array — e.g. continuing the
  transcript's own dialogue ("Контекст в норме… Что дальше?") — the parse error
  aborted the whole `complete`, losing the retitle and close. Backfill now skips
  an unparseable chunk reply (with a warning), the parser extracts a JSON array
  even when wrapped in prose, and the prompt re-asserts "output ONLY the JSON
  array, do not continue the transcript" after the transcript.
- **Enrich chunks are sized for `claude -p`'s overhead.** `claude -p` is a full
  Claude Code instance whose system prompt + tool definitions cost ~113k tokens
  before our content, so the earlier 360k-char chunk still 400'd at ~204k total.
  The per-call transcript budget drops to 150k chars (~37k tokens), and **any**
  per-chunk failure (over-budget 400, transient error, non-JSON) is skipped
  rather than aborting — a genuinely broken backend still surfaces at the judge
  step.
- **No more apparent hang.** A big task makes many sequential `claude -p` calls;
  without a timeout one wedged call hung the whole command with no output. Each
  call now has a wall-clock timeout (90s, `TJ_CLAUDE_TIMEOUT_SECS`) that kills a
  stuck `claude` (pipes drained in threads to avoid buffer deadlock), and enrich
  prints an "enriching N session(s)…" progress line pointing at `--quick`.
- **Legible `claude -p` errors** (carried from the same investigation): a
  non-zero exit now surfaces the JSON error claude prints on stdout, so failures
  read as "Prompt is too long · ~204261 tokens" instead of a bare "exit 1".

## [0.22.1] - 2026-06-13

### Fixed
- **`complete` no longer fails on large sessions.** The enrich pass fed a whole
  session transcript to the model in one call; a big multi-session task blew the
  ~200k-token context limit and `claude -p` returned HTTP 400 ("Prompt is too
  long"). The transcript is now split into line-aligned chunks under a safe
  budget and the recovered events are merged (and deduped), so finalize works on
  any session size. (`--quick` was unaffected — it skips enrich.)
- **Legible `claude -p` errors.** A non-zero `claude -p` exit now surfaces the
  JSON error it prints on **stdout** (with `--output-format json` the real cause
  — invalid model, usage limit, context overflow — goes there, not stderr), so a
  failure reads as "Prompt is too long · ~220310 tokens" instead of a bare
  "exit status 1".

## [0.22.0] - 2026-06-13

### Added
- **`complete` finalizes a task.** `task-journal complete <id>` now brings a
  legacy task to the shape a live-journaled one would have had: it enriches the
  task's memory from the sessions it touched (task-scoped — no dream watermark,
  so tasks finalize independently), asks the model to judge a human-readable
  title, a one-sentence outcome, and whether the events clearly show the task is
  done, then writes a `Rename` event when the auto-title is junk and a `Close`
  event **only when done** — the model decides from content; unclear tasks stay
  open. Artifacts are picked up automatically as enriched events are indexed.
- **Batch finalize.** `task-journal complete` with no id finalizes every open
  task: it prints a numbered list (id · event/session counts · title), lets you
  exclude tasks by number, shows the count and asks to confirm, then finalizes
  the rest; tasks judged not-done are left open and listed at the end. `--quick`
  skips the heavy enrich pass, `--dry-run` reports scope without calling the
  model, and `--yes` is required to run the batch without an interactive
  terminal (so a hook can't mass-close tasks unattended).
- **`Rename` event type** — updates a task's title on replay (latest wins),
  letting `complete` fix junk auto-titles without mutating the append-only log.

### Fixed
- **Close outcome survives a rebuild.** `Close` events now carry their
  `outcome`/`outcome_tag` in metadata and `rebuild_state` restores them, so a
  recorded outcome is no longer lost the next time the SQLite state is rebuilt
  from the JSONL log.

## [0.21.0] - 2026-06-13

### Added
- **Reliable, free, non-blocking capture.** The UserPromptSubmit nudge is now
  adaptive: it always reminds you to record, and escalates when a session has
  done substantial work (large transcript) but logged few journal entries —
  same constant-context-injection trick that keeps caveman mode reliable, never
  a blocking gate. No model, no cost.
- **Capture kill-switch.** `task-journal capture off` writes a marker that
  no-ops the realtime capture path of `ingest-hook` (the read-only SessionStart
  resume still runs) — even in an already-running session, because the hook
  re-invokes the on-disk binary each event. `capture on` clears it. Silences a
  stale auto-capture hook without a restart.
- **Pluggable LLM backend.** A small `LlmBackend` trait + adapters so this
  public package grows new providers without touching callers. Default
  **`claude-p`** (your Claude subscription, no API key); pick others with
  `TJ_BACKEND` or a per-command `--backend`:
  - `anthropic` (`ANTHROPIC_API_KEY`),
  - `openai` — any OpenAI-compatible API, covering OpenAI and Codex
    (`OPENAI_API_KEY`, `TJ_OPENAI_BASE_URL`, `TJ_OPENAI_MODEL`),
  - `ollama` — a **free** local model via Ollama's OpenAI-compatible endpoint
    (`TJ_OLLAMA_URL`, `TJ_OLLAMA_MODEL`).
  `consolidate` and `dream` both route through it; the heuristic fallback is
  gone (AI-only — when no backend is available the command skips, never
  fabricates).
- **`task-journal complete <task>`** — "make this task complete from its
  transcripts": re-reads the sessions tied to a task and appends the
  decisions/findings the live capture missed. A friendly alias for
  `dream --task`; one LLM call per session via the chosen backend (free with
  `--backend ollama`).
- **Conventions → always-on.** `consolidate --write-claude-md` writes the
  distilled project conventions into `./CLAUDE.md` as a managed, regenerable
  block (`<!-- task-journal:conventions:start/end -->`), so every session sees
  them on the same guaranteed path as your hand-written rules. Re-running
  regenerates the block in place without touching anything else.

### Internal
- `tj-core::llm` (trait + claude-p/anthropic/openai/ollama adapters +
  `backend_from_env`); `dream::llm_backend::LlmDreamBackend`; consolidate
  conventions-block writer; adaptive-nudge escalation + capture marker.

## [0.20.0] - 2026-06-13

### Added
- **`consolidate` now works without an API key.** It picks a backend
  automatically: the direct Haiku API when `ANTHROPIC_API_KEY` is set
  (~1c/run), otherwise the local **`claude -p`** binary — your existing Claude
  subscription login, **no API key needed** (post-2026-06-15 it bills as extra
  usage and boots the environment per call, so it's pricier, but it requires no
  key). With neither available it still skips cleanly, writing nothing.
  `TJ_CONSOLIDATE_BACKEND=none` force-disables it.

### Internal
- `consolidate::summarize` (backend selection) + `consolidate_via_cli` reusing
  the classifier's `run_claude_json` / `ClaudeBinaryStdinRunner` (recursion
  guard intact).

## [0.19.0] - 2026-06-13

### Added
- **Consolidation — Pillar C complete.** `task-journal consolidate` distils a
  project's recurring decisions and constraints into a handful of durable
  **semantic** / **procedural** facts ("refunds always go through the ledger",
  "PR into main, squash-merge"), stored as events in a per-project
  *"Project conventions (consolidated)"* task with provenance
  (`derived_from`), and surfaced in `ask`/`recall`.
  - **Manual and opt-in.** It makes exactly **one direct Anthropic Haiku API
    call per run, only when you run it** — never wired to a hook, so it can
    never spend automatically. Roughly 1¢ per run.
  - The **direct API** (not `claude -p`) is used on purpose: post-2026-06-15
    both bill as extra usage, but `claude -p` also boots the whole environment
    (~tens of k tokens) per call; the direct API sends only the ~7k-token
    prompt.
  - **No `ANTHROPIC_API_KEY` → it skips cleanly** with a message and writes
    nothing. There is no heuristic fallback (it would manufacture low-trust
    facts). Re-running de-duplicates.
  - `--max-facts N` caps output; `TJ_CONSOLIDATE_MODEL` overrides the model.

### Internal
- `tj-core::consolidate` (prompt, parse, direct-API call, mockito-tested) +
  `db::high_signal_events` / `find_task_by_title` / `task_event_texts`. CLI
  `consolidate`.

## [0.18.0] - 2026-06-12

### Added
- **MCP `memory_note` tool** — the agent can now record a durable user
  preference or standing fact itself (not just the user via the CLI), so it
  learns how you work over time. De-duplicated; injected into every future
  session like CLI-added preferences.
- **`stats` now reports memory metrics** — the global cross-project recall
  index size and the number of stored preferences, so the memory platform's
  state is visible at a glance.

### Notes
- Consolidation (clustering episodic events into durable semantic/procedural
  facts) is intentionally deferred: a good version needs the offline LLM
  backend for quality, and a pure heuristic would manufacture noise. Tracked
  separately. claude-mem/mem0 *import* likewise awaits their on-disk format +
  sample data rather than being guessed at.

## [0.17.0] - 2026-06-12

### Added
- **User preferences — Pillar C (part 1).** The journal now has user-level
  memory: durable preferences that persist across every project and session —
  the "remember me" parity with mem0/claude-mem.
  - `task-journal remember "<text>"` — store a preference ("respond in Russian,
    terse", "run the full test suite before tagging"). De-duplicated.
  - `task-journal preferences` — list them.
  - Preferences are injected into **every session** via the SessionStart hook —
    even in a fresh project with no events of its own — so the agent works the
    way you want without being re-told. Capped so it never floods the prompt.
  - Stored in the global `memory.sqlite` (`preferences` table), so they're
    shared across all your projects.

### Internal
- `tj-core::memory`: `add_preference` / `list_preferences`. CLI
  `remember` / `preferences`; SessionStart preference injection.

## [0.16.0] - 2026-06-12

### Added
- **Cross-project memory — Pillar B.** The journal now recalls relevant prior
  reasoning across your *entire* history, not just the current repo — something
  single-project memory tools can't do.
  - `task-journal recall "<query>"` — semantic search over **every** project's
    decisions, rejections and constraints. Surfaces prior choices and
    dead-ends from anywhere you've worked.
  - A global index (`data_dir/memory.sqlite`) mirrors high-signal events +
    embeddings from all projects; `ask`/`embed` keep it current automatically
    (best-effort, never failing the command). Contradicted (superseded)
    decisions are down-ranked.
  - **Opt-in proactive recall** (`install-hooks --proactive-recall`): a
    UserPromptSubmit hook that injects a budgeted block of relevant prior
    decisions/rejections/constraints **before you act** — a guardrail against
    re-deciding or repeating a dead-end. Off by default; uses a fast keyword
    path (no model load on the prompt path); gated by `TJ_PROACTIVE_RECALL=0`,
    budgeted by `TJ_RECALL_BUDGET_CHARS` / `TJ_RECALL_K`.

### Internal
- `tj-core::memory` — global index schema (+ FTS5), `sync_from_project`,
  semantic `search`, fast `keyword_search`. `paths::memory_db()`. CLI
  `recall` / `recall-hook`; `install-hooks --proactive-recall` wiring.

## [0.15.0] - 2026-06-12

### Added
- **Semantic memory — Pillar A** (epic to make the journal a drop-in
  replacement for claude-mem/mem0). The journal can now retrieve events by
  *meaning*, not just keyword.
  - `task-journal ask "<query>" [--k N]` — semantic search over the project's
    journal. Embeds the query, embeds any new events on the fly (so the index
    self-maintains), and returns the most relevant events by score.
  - `task-journal embed [--backfill]` — vectorise new events, or the whole
    project history.
  - **model2vec backend, on by default.** A pure-Rust static embedding model
    (`minishlab/potion-multilingual-128M`, multilingual so RU/EN both work, no
    onnxruntime) gives true paraphrase/morphology-robust recall. The model is
    downloaded once from HuggingFace and cached. Override the model with
    `TJ_EMBED_MODEL`.
  - **Always-works fallback.** If the model can't load — offline first run,
    download failure, or `TJ_EMBED=hash` — the journal falls back to a
    dependency-free lexical embedder, so retrieval never breaks. Build with
    `--no-default-features` for the lean, lexical-only configuration.
  - Schema **v008**: an additive `embeddings` table (one little-endian f32 BLOB
    per event, tagged with model + dim so a model change re-embeds cleanly) and
    an `events_index.memory_tier` column for the tiers landing in a later phase.

### Internal
- `tj-core::embed` — `Embedder` trait, cosine, f32↔BLOB codec, `HashEmbedder`
  (lexical default/fallback), `Model2VecEmbedder` (behind the default `embed`
  feature), and `db::semantic_search` / `embed_pending`.
- The MSRV (1.88) guarantee now covers the lean build; the `embed` feature
  tracks a newer toolchain and is exercised by the stable CI jobs.

## [0.14.4] - 2026-06-12

### Fixed
- **The bundled plugin no longer auto-captures on every tool call.** The 0.14.0
  redesign made realtime auto-capture opt-in — but only in the `settings.json`
  hooks written by `install-hooks`. The plugin's *own* bundled
  `plugin/hooks/hooks.json` still wired `PostToolUse → task-journal ingest-hook`
  (with `asyncRewake` + `rewakeSummary: "Task Journal backlog forming"`), plus
  `PreCompact` and `Stop` capture. So merely **enabling** the plugin re-armed the
  exact behaviour the redesign removed: every tool call enqueued a `pending/`
  chunk, nothing drained it (the `claude -p` backend is gone by design), the queue
  grew unbounded, and once it crossed the overflow threshold the asyncRewake signal
  fired on *every* PostToolUse — surfacing "Task Journal backlog forming" dozens of
  times in a row. The bundled hooks file is now empty; the enabled plugin is quiet
  by default (resume + nudge + MCP tools come from `install-hooks`). Realtime
  capture remains available, explicitly, via `install-hooks --auto-capture`. If you
  already have a backed-up queue, drain it with `task-journal pending-gc --days 0`.

### Fixed
- **SessionStart no longer hijacks the Claude Code session name.** The v0.10.1
  "X2" experiment emitted a `sessionTitle` field (`TJ — <task_id> (<n> open)`)
  that overrode Claude Code's native, prompt-derived session name with our
  internal task id — users saw `TJ — tj-qqay98cpc2` instead of a readable
  name. It also emitted `initialUserMessage` (`[Task Journal resumed: …]`),
  which the auto-open path then captured as a *new* garbage task title. Both
  fields are removed; the resume context still rides in `additionalContext`,
  and the tab label belongs to Claude Code again. (`TJ_INITIAL_USER_MESSAGE`
  is gone with the feature.)
- **Auto-opened tasks get human-readable titles.** `auto_open_task_from_prompt`
  used to take the prompt's first non-empty line verbatim, so a session that
  began with terminal scrollback was titled `685] INFO: Mapped {/rest-api/…}`.
  Titles now run through `humanize_title`, which skips log lines, timestamps,
  shell prompts, JSON/paths and the resume banner, and picks the first line
  that reads like human intent. When the prompt is *only* machine noise the
  journal declines to auto-open at all rather than create a junk-titled task.

## [0.14.2] - 2026-06-12

### Fixed
- **`install-hooks` no longer clobbers other plugins' hooks.** It used to
  replace the entire `hooks` block in settings.json, wiping any co-located
  third-party hooks (token-pilot, context-mode, …). It now **merges**: for each
  event it touches, it strips only prior task-journal entries (idempotent
  re-install) and appends its own, leaving foreign hooks and untouched events
  intact. Makes re-running `install-hooks` safe on a multi-plugin setup —
  needed to wire the 0.14.1 nudge without nuking everything else.

## [0.14.1] - 2026-06-12

### Added (reliability — no model, no cost)
- **Hardened MCP server instructions.** `task-journal-mcp` delivers a sharper,
  non-negotiable "you are the recorder" ritual to the agent every session
  (open/resume a task → log decisions/rejections/findings at the moment →
  self-check before finishing → close with an outcome). Strongest always-on
  lever for "every session records" — it rides the MCP connection, so it works
  regardless of hooks.
- **`task-journal nudge`** — a tiny read-only hook that prints a UserPromptSubmit
  `additionalContext` reminder to keep recording via the MCP tools. **No model,
  never spawns `claude -p`, zero cost.** `install-hooks` now wires it on
  `UserPromptSubmit` by **default** (alongside the SessionStart resume) so the
  reminder stays fresh deep into a session.
- `install-hooks --uninstall` now also removes the `nudge` hook.

Default install stays model-free: SessionStart resume + UserPromptSubmit nudge,
both no-`claude -p`. The per-message classifier remains opt-in via
`--auto-capture`.

## [0.14.0] - 2026-06-12

### Changed (breaking default)
- **Self-tagging-first: realtime auto-capture is now OFF by default.** A fresh
  `install-hooks` wires only the cheap, read-only SessionStart resume hook — no
  per-message classifier, no `claude -p` spawned, nothing charged. The agent
  records reasoning directly via the MCP tools (the bundled skill drives this);
  that is the capture mechanism. This removes the whole class of failures the
  per-chunk `claude -p` design caused: each classification booted a full Claude
  Code instance (CLAUDE.md + every plugin + hooks + MCP + plugin-marketplace
  `git pull`) just to label one line — a recursion fork bomb (fixed 0.13.1), a
  `git pull origin HEAD` storm, a runaway pending backlog, and burned Agent SDK
  credit.
- **Per-message auto-capture is opt-in** via `install-hooks --auto-capture`,
  which wires the `UserPromptSubmit` / `PostToolUse` / `Stop` / `PreCompact`
  ingest hooks (honoring `--backend`). The classifier backends
  (`heuristic` / `agent-sdk` / `api` / `hybrid`) and the recursion guard remain
  in the codebase, unchanged, for users who explicitly want them.
- `dream` offline backfill is unchanged — a manual, batched LLM pass you run on
  demand.

## [0.13.1] - 2026-06-12

### Fixed
- **Classifier `claude -p` recursion fork bomb.** The `ingest-hook` recursion
  guard checked `TJ_IN_CLASSIFIER`, but no spawn site ever set it — so every
  classifier `claude -p` (a full Claude Code instance) re-ran the user's
  SessionStart hooks, including `ingest-hook`, which spawned another classifier
  `claude -p`, unbounded. On machines with git-touching SessionStart hooks (or
  an agent multiplexer like aimux) this also hammered git with dozens of
  concurrent `git pull origin HEAD` and stray commits to `main`. Both runners
  now stamp the marker via a shared `base_claude_command`; the guard and the
  worker's `env_remove` reference one `tj_core` constant so the setter and
  checker can't drift again; a regression test asserts the spawned command
  carries the marker.

### Added
- **`dream` backfill runs on the subscription via agent-sdk (Haiku).** The
  offline dream Pass A backend can now reach an LLM through the local `claude`
  CLI pinned to Haiku — no `ANTHROPIC_API_KEY` required — so subscription-only
  users can re-mine old transcripts for the reasoning the realtime classifier
  missed. `tj_core::dream::agent_sdk::ClaudeCliDreamBackend` reuses the shared
  `classifier::agent_sdk` plumbing; `dream` prefers it and falls back to the
  API backend only when no `claude` is on PATH. Model overridable with
  `TJ_DREAM_MODEL`. Large transcripts are passed on stdin (new
  `ClaudeBinaryStdinRunner`) to avoid the argv size limit. Same Agent SDK
  credit caveat as the classifier agent-sdk backend applies (post-2026-06-15).

## [0.13.0] - 2026-06-11

### Added
- **`agent-sdk` classifier backend** — subscription-native LLM classification
  via the local, already-authenticated `claude` binary, no `ANTHROPIC_API_KEY`
  required. `tj_core::classifier::agent_sdk::ClaudeCliClassifier` invokes
  `claude -p <prompt> --model claude-haiku-4-5 --output-format json
  --strict-mcp-config`, parses the JSON envelope's `result`, and reuses the
  shared verdict parser. Command execution is injected via a `CommandRunner`
  trait so the path is unit-testable without shelling out. `from_env()` returns
  `None` unless `claude` is on PATH; model overridable with `TJ_AGENT_SDK_MODEL`.
  - Wired into `--backend` selection (`ingest-hook`, `classify-worker`) and
    added to `install-hooks --backend`, alongside `hybrid` | `api` | `heuristic`.
  - **Hybrid fallback is now an ordered chain**: heuristic (≥ 0.7) → `agent-sdk`
    (if `claude` on PATH) → `api` (if key) → `pending/`. Reorder via
    `TJ_HYBRID_LLM_ORDER` (default `agent-sdk,api`) to prefer the API key.
  - **Honest cost note**: since **2026-06-15** a headless `claude -p` run draws
    from the separate Agent SDK monthly credit pool (~$20 Pro / $100 Max 5x /
    $200 Max 20x at API rates), not the interactive pool. Documented in the
    README, `--backend` help, and `doctor`.

### Changed
- **Self-tagging is now the primary capture path.** Rewrote the bundled
  `task-journal` skill (`plugin/skills/task-journal/SKILL.md`) around explicit
  agent self-tagging: open a task with a `goal`, append typed events at the
  moment of commitment (with `alternatives` on decisions), and `task_close`
  with a written `outcome` + `outcome_tag` so packs render Goal → Decisions →
  Outcome without relying on the classifier. Auto-capture is reframed as a
  best-effort backstop that degrades to heuristic-only without an LLM backend.
  Removed the stale `evidence_strength` reference (no such param) and added the
  real `goal` / `alternatives` / `outcome_tag` params. README "How it works"
  updated to match.
- `task_create` MCP tool description now nudges passing `goal` (expected-always)
  instead of only mentioning title + initial context. No behavior change.
- Version bump to **0.13.0** across the workspace crates, plugin.json, and
  marketplace.json.

## [0.12.0]

### Added
- `export-memory` command: distills a task's goal, outcome, and key
  decisions/constraints into a Claude-memory frontmatter file under
  `~/.claude/projects/<encoded>/memory/tj-<id>-<slug>.md`, feeding Claude's
  native long-term memory + dream. Scope: `--task <id>`, `--all-closed`
  (default = all closed tasks); `--dry-run` prints without writing.
  One-directional and idempotent; never reads Claude's memory or mutates the
  append-only JSONL.
- Active-task reminder after compaction: when Claude Code reconstructs context
  via a SessionStart with `source="compact"`, the journal now prepends the
  most-recent open task's title + goal + up to 3 in-force `constraint` texts to
  `additionalContext` — so the post-compaction agent doesn't lose what it was
  doing or its hard constraints. Pure, read-only, best-effort (never breaks the
  hook). New `tj_core::reminder::active_task_reminder`. Copies the mechanic of
  the experimental `criticalSystemReminder` without depending on that unstable
  field.
- Constraint-as-context: the event classifier now sees each active task's most
  recent `constraint` events (≤ 5) in its prompt, under a "Known constraints for
  <task>" block, with an instruction to prefer `rejection`/`correction` when a
  chunk violates a constraint. Additive — tasks without constraints get the exact
  prior prompt.
- Push-recall: after a tool call, the PostToolUse hook surfaces a relevant prior
  `rejection`/`decision` via `additionalContext` ("⚠ recall: in task X you
  previously rejected …"), so the agent doesn't re-walk a ruled-out path.
  Conservative (≤2 hits above a relevance threshold), read-only, best-effort
  (errors never break the hook). New `tj_core::recall::relevant_recall` engine.
  Disable with `TJ_PUSH_RECALL=0`.
- Push-recall via `updatedMCPToolOutput`: when Claude calls an **MCP** tool whose
  input echoes a prior rejection/decision (same `recall::relevant_recall` engine),
  the PostToolUse hook prepends a `⚠` recall banner to what Claude sees of that
  tool's output. MCP tools only — complements the `additionalContext` path above,
  which skips `mcp__` tools, so a recall is never double-surfaced. The real output
  is preserved below the banner; any miss or error passes it through unchanged.
  Read-only, best-effort; also gated by `TJ_PUSH_RECALL=0`.
- Close gate: closing a task now surfaces its completeness gaps (from
  `completeness::assess`) — CLI prints them to stderr, MCP `task_close` returns
  them in a new `completeness_gaps` field. Non-blocking: the close always
  succeeds.
- Capture-completeness flagging: a task's resume-pack now shows a `Completeness`
  section listing structural gaps (closed without outcome, decisions without
  evidence, unconfirmed suggested events, missing goal, unclassified pending
  entries) — shown only when gaps exist. Read-only; reusable
  `completeness::assess` API for the upcoming close-gate.
- `task-journal dream` — offline memory backfill (Pass A). Re-reads session
  transcripts and appends significant typed events the realtime classifier
  missed, stamped `source=dream`, `status=suggested` (visible, prunable).
  Manual trigger; `--dry-run`, `--since`, `--task`, `--limit`. Reuses the
  Anthropic HTTP backend via `TJ_DREAM_MODEL` / `TJ_DREAM_MAX_TOKENS`.
  Additive — the JSONL source of truth is never mutated.
- Subtask hierarchy: tasks can have a `parent_id`. Set at creation via
  `task-journal create --parent <id>` or the MCP `task_create` `parent` param
  (validated: parent must exist, no cycles). A parent's resume-pack rolls up its
  direct children (status, id, title). `list --tree` renders the hierarchy.
  Closing a parent with open children warns but proceeds. Additive — existing
  flat tasks are unaffected (`parent_id` NULL).
- Structured decision alternatives: a `decision` event can now carry
  `meta.alternatives` — a JSON array of `{option, chosen, rationale}` making the
  options considered and the final choice explicit instead of implicit in the
  hypothesis+rejection chain. Set via the MCP `event_add` `alternatives` param
  (decision-only — rejected with an error on any other event type). Projected to
  a new `decisions.alternatives` column (migration v7) and rendered under each
  entry in the resume-pack's Active decisions section. MCP-only for v1; additive
  — the JSONL source of truth is untouched and existing decisions stay NULL.

## [0.11.1] - 2026-06-08

**Fix: `pack` panicked on multibyte UTF-8.** Pack truncation sliced the
rendered text at a raw byte index, panicking ("byte index N is not a char
boundary") whenever the budget cutoff landed inside a multibyte character —
i.e. on Cyrillic/CJK/emoji-heavy journals that exceed the pack budget.
ASCII-only content was unaffected, so it stayed latent. Truncation now cuts
at a UTF-8 char boundary.

### Fixed
- `tj_core::pack` truncation is now char-boundary-safe (`truncate_to_budget`);
  packs with non-ASCII text exceeding the budget no longer panic.

## [0.11.0] - 2026-06-08

**Live `session_id` on emitted events (additive, opt-in).** The journal now
stamps the active Claude Code session id onto the events it emits itself —
hook-driven events (synchronous FileChanged/PreCompact and the async
classify-worker path) and the MCP tools (`task_create`, `event_add`,
`task_close`). This lets external consumers correlate journal events with
the originating session without time-window heuristics.

Fully backward-compatible: the id is read from the hook payload's
`session_id` field, falling back to the `CLAUDE_CODE_SESSION_ID` env var.
When neither is present (standalone use), nothing is added and behavior is
byte-identical to before. This is distinct from the existing transcript
`session_id` *parsing* — that passive read-only lookup is unchanged.

### Added
- `tj_core::session_id` — helpers to resolve the live session id
  (`live_session_id`, `session_id_from_payload`, `session_id_from_env`) and
  additively stamp it into an event's free-form `meta` (`stamp_session_id`).
- `meta.session_id` on live hook events and MCP events when a source is
  available. The pending-v2 chunk now carries `session_id` so async
  classify-worker events inherit it.

## [0.10.3] - 2026-06-06

**Search & pack quality fixes from real user feedback.** Five bugs hit
during a month-long session: FTS5 query crashes on hyphenated
identifiers (`OPS-306` → `no such column: 306`), event-body search
missing hits the tokenizer split differently than the query, pack
truncation cutting the **newest** decision (most important) instead
of the oldest, no way to filter search by event type, and duplicate
"Conversation compacted" markers when PreCompact fires twice within
the same second.

### Added
- `tj_core::fts::sanitize_query` — phrase-quotes FTS5 metacharacters
  (`-` `:` `*` `(` `)` `"` `/`) so identifiers like `OPS-306`, paths
  like `src/main.rs`, and tokens like `ttl:30s` stop crashing the
  `search_fts MATCH` planner. Multi-word queries pass through
  unchanged so default AND semantics are preserved.
- `tj_core::fts::like_pattern` — wraps a query as `%query%` for the
  LIKE-fallback path described below.
- `--type <event_type>` flag on `task-journal search` and matching
  `event_type` field on the MCP `task_search` tool. Restricts hits
  to a single event class (`decision`, `evidence`, `finding`, ...).
- LIKE fallback in both CLI `search` and MCP `task_search`: when the
  sanitized FTS5 phrase returns zero hits, the same query is rerun
  against `search_fts.text LIKE %query%`. Recovers cases where the
  unicode61 tokenizer split the source text differently from the
  query string.

### Changed
- `render_active_decisions`, `render_evidence`, `render_rejected`
  now `ORDER BY ... DESC` (newest-first). The summary/final decision
  the agent records just before close lives at the *top* of its
  section so end-of-pack truncation drops the **oldest** rows, not
  the newest.
- `FULL_BUDGET` bumped 10 KiB → 24 KiB. Real long-running tasks
  (50–100 events with detailed decision text) blew past 10 KiB after
  a couple of weeks and the budget was the binding constraint on
  what survived. 24 KiB still fits comfortably inside any modern
  LLM context window.

### Fixed
- B1 (CRITICAL): `task_search "OPS-306"` no longer crashes with
  `MCP error -32603: no such column: 306`. Same fix covers all
  paths/colon-prefixed tokens/glob-shaped queries.
- B2 (HIGH): event-body terms now reach the user via the LIKE
  fallback when an FTS5 token-split mismatch otherwise hides them.
- B3 (HIGH): the **newest** decision is now the first line of the
  Active decisions section and survives truncation; the user's
  "final summary" pattern no longer gets clipped.
- B5 (LOW): two `PreCompact` hook firings within 60 s no longer
  double-write the boundary marker. The dedup check inspects the
  most-recent decision event for the active task and skips the
  append if it already looks like a recent compaction marker.

### Migration
- No schema changes. Existing tasks pick up the new ordering on the
  next pack render (cache is keyed by mode, not order, so callers
  may need to clear `task_pack_cache` once for visible effect — or
  wait for the next event to invalidate it organically).

### CLI / MCP API
- CLI: `task-journal search <query> [--type TYPE]` is additive.
- MCP `task_search`: new optional `event_type: Option<String>`
  parameter. Existing callers that omit it see no behavior change
  besides the FTS5 crash fix.

## [0.10.2] - 2026-06-02

**`watchPaths` + FileChanged → auto-evidence on marker file edits.** X4
of the v0.10.x undocumented-hooks adoption. SessionStart envelope now
emits `watchPaths` — Claude Code starts monitoring the project's
marker files (CLAUDE.md, README.md, .docs/plans/), and whenever one
of them changes (write, create, delete), Claude Code fires the
`FileChanged` hook event. Our `ingest-hook` handler translates that
into an `evidence` event on the active task. Captures
"instructions / plans were edited mid-session" without anyone manually
typing it. Schema verified in Claude Code 2.1.160:
`literal("FileChanged"), file_path: y.string(), event:
y.enum(["change","add","unlink"])`.

### Added
- SessionStart envelope emits `watchPaths` containing the absolute
  paths of `CLAUDE.md`, `README.md`, and `.docs/plans` when they
  exist under the current cwd. Missing files are skipped — Claude
  Code's watcher logs an error on non-existent paths, so we don't
  ask it to watch them.
- `FileChanged` branch in the `ingest-hook` handler: appends an
  `evidence` event (`FileChanged (change|add|unlink): <relative path>`)
  to the most-recent open task. No active task → silently no-op.
- 4 new integration tests:
  - `session_start_emits_watch_paths_for_existing_marker_files`
  - `session_start_omits_watch_paths_when_disabled_via_env`
  - `file_changed_hook_appends_evidence_to_active_task`
  - `file_changed_hook_with_no_open_task_is_no_op`

### Changed
- Path display in FileChanged evidence trims the project cwd prefix
  so the journal stays project-relative and doesn't waste tokens on
  the absolute home path.

### Configuration
- `TJ_WATCH_PATHS=0` suppresses watchPaths emission for users who
  don't want their marker-file edits auto-logged.

### Migration
- None — additive on SessionStart envelope + new hook branch.
  Claude Code 2.1.x+ required for FileChanged event firing; older
  versions ignore unknown envelope keys and never emit FileChanged,
  so the handler simply never fires for them.

## [0.10.1] - 2026-06-02

**SessionStart envelope: `sessionTitle` + `initialUserMessage`.**
X2 of the v0.10.x undocumented-hooks adoption. Extends the existing
`hookSpecificOutput` envelope emitted by `task-journal ingest-hook`
on SessionStart with the two extra fields verified in Claude Code
2.1.160's K45 Zod schema. `additionalContext` already injected the
full task pack into the system prompt; the new fields give the model
a sharper "where were we" signal:

- `sessionTitle` — shown as the terminal tab / window label. Format:
  `TJ — <task-id> (<n> open)`. Always emitted when there is at least
  one open task.
- `initialUserMessage` — prepended to the user's first real prompt
  this session. Format: `[Task Journal resumed: <id> — <title>]`.
  Emitted only when the primary task has at least one non-`open`
  event (i.e. real activity, not just creation marker), so fresh
  tasks don't get an unsolicited "resuming" preamble. Gated by
  `TJ_INITIAL_USER_MESSAGE=0` for users who'd rather opt out.

### Added
- `sessionTitle` field on SessionStart envelope.
- `initialUserMessage` field on SessionStart envelope, with hollow-
  task and env-var-opt-out guards.
- 2 new integration tests:
  `session_start_emits_no_initial_user_message_for_hollow_task`,
  `session_start_initial_user_message_disabled_via_env`.
- Existing `ingest_hook_session_start_emits_resume_pack_json` test
  now asserts both new fields.

### Migration
- None — additive on the SessionStart envelope. Older Claude Code
  versions ignore unknown keys. The feature is invisible until the
  primary task accumulates a non-`open` event.

## [0.10.0] - 2026-06-02

**`asyncRewake` on PostToolUse — zero-latency happy path, wake on backlog.**
Adopts the undocumented `asyncRewake: true` Claude Code hook field (verified
present in 2.1.160's Zod schema as `asyncRewake` + `rewakeMessage` +
`rewakeSummary`). The PostToolUse hook now runs entirely in the background:
the model never blocks on `task-journal ingest-hook` on the success path,
even though the binary still does its full persist-to-`pending/` + spawn-
classify-worker work. When the pending queue grows past 25 entries, the
hook exits with code 2, which Claude Code interprets as "wake the model
with a system reminder." The model sees `rewakeSummary` ("Task Journal
backlog forming") plus the hook's stdout — a one-liner pointing at
`task-journal pending-gc --days 0`. The classifier-can't-keep-up state
becomes visible BEFORE it grows into the hundreds (the v0.6.2 fork-bomb
era saw 515 entries before a user noticed).

PreCompact and Stop hooks stay synchronous — they do transcript catch-up
that must finish before compaction/exit, and exit code 2 from a sync
hook BLOCKS the operation in Claude Code's contract. The wake-signal is
gated on `TJ_ASYNC_REWAKE=1`, which only the PostToolUse hook command
sets; CLI invocations and sync hooks never exit 2 even on overflow.

### Added
- `PENDING_OVERFLOW_THRESHOLD = 25` const and `count_pending_entries`
  helper in `tj-cli` — best-effort directory count, IO errors return 0
  so a borked filesystem never wakes the model with noise.
- 3 new integration tests: `asyncrewake_below_threshold_exits_zero`,
  `asyncrewake_overflow_exits_two_with_drain_hint`,
  `asyncrewake_overflow_without_env_does_not_exit_two` — the last one
  is the sync-hook safety guarantee.

### Changed
- `plugin/hooks/hooks.json` PostToolUse entry now declares
  `"asyncRewake": true` + `"rewakeSummary": "Task Journal backlog forming"`
  and the command sets `TJ_ASYNC_REWAKE=1`. Dropped the trailing
  `|| true` from the PostToolUse command — asyncRewake hooks treat
  exit codes themselves; other exit codes are ignored, only code 2
  wakes. PreCompact and Stop entries are unchanged.

### Migration
- `task-journal install-hooks --uninstall && task-journal install-hooks`
  to pick up the new hook contract. Claude Code 2.1.x or later required
  for the `asyncRewake` field to be recognized (silently ignored on
  older versions — they will run the PostToolUse hook synchronously
  as a fallback). The 25-entry threshold is hard-coded for v0.10.0;
  later releases may make it configurable.

## [0.9.4] - 2026-05-17

### Fixed
- Clippy `doc_lazy_continuation` lint on v0.9.3 release commit
  failed CI (rustc 1.95 promoted the lint to a hard error under
  `-D warnings`). The docstring on
  `enqueue_transcript_chunks_since_last_event` started a line with
  `+`, which the new lint reads as a list item whose continuation
  lines must be indented. Replaced with prose ("user and assistant
  text entries"). No behavior change.

## [0.9.3] - 2026-05-17

**Stop hook learns to catch up.** Previously the `Stop` hook fired
with a hardcoded `--text="Session ended"` — a sentinel string that
carried no semantic signal and just littered the pending queue with
unclassifiable noise (the heuristic skipped it, the API would have
spent a haiku call to say "this is nothing"). v0.9.3 replaces it with
the same transcript-tail catch-up that PreCompact already does:
parse the JSONL session log, enqueue user + assistant entries newer
than the active task's last event timestamp, spawn the
classify-worker. No boundary marker — a session end isn't a
reasoning boundary, just a pause.

### Added
- Stop-hook transcript catch-up. Mirrors the PreCompact catch-up
  introduced in v0.7.1. Reads `transcript_path` from the hook stdin
  payload; chunks land as `UserPromptSubmit` (user) or `StopChunk`
  (assistant) pending v2 entries. Distinct `StopChunk` kind lets ops
  grep the pending dir by source hook.
- `enqueue_transcript_chunks_since_last_event` helper — extracted
  from the PreCompact branch so both hooks share the same code path.
  Old `precompact_enqueue_transcript_chunks` was renamed; same body,
  one new parameter (`assistant_chunk_kind`).

### Changed
- Plugin `hooks.json` Stop entry no longer pins
  `--kind=Stop --text="Session ended"`. Reads hook stdin payload
  like PostToolUse and PreCompact already do.

### Compatibility
- Mock test path (`--mock-event-type` + `--mock-task-id`) bypasses
  the new Stop branch so existing test fixtures invoking
  `--kind=Stop` with mock args still hit the mock-classifier
  dispatch instead of being intercepted by transcript catch-up.

## [0.9.2] - 2026-05-17

### Fixed
- Windows CI flake in `session::discovery::tests::*` — four tests
  mutated `CLAUDE_CONFIG_DIR` in parallel and observed each other's
  writes. Now serialized through a module-level `Mutex<()>`; the
  Windows runner sees the expected override path. Linux/macOS were
  asymptomatically affected by the same race.
- `claude_config_dir_respects_env_var` no longer hardcodes
  `/tmp/custom-claude-config` (invalid on Windows). Uses
  `std::env::temp_dir()` for a portable path.

## [0.9.1] - 2026-05-17

### Fixed
- `cargo fmt --all --check` on the v0.9.0 release commit failed and
  blocked the release pipeline. v0.9.1 carries only the formatting
  fixes — no behavior change.

## [0.9.0] - 2026-05-17

**Breaking — `cli` backend removed.** v0.8.0 left it as a deprecated
alias for `hybrid`; v0.9.0 deletes the implementation. With it goes
the `--classifier-command` flag, the `TJ_CLASSIFIER_CLI` env var
(only the back-compat strip on uninstall stays), and the
`ClaudeCliClassifier` struct.

If you upgraded to v0.8.0 you saw a one-line deprecation warning on
every hook; that's the whole migration story. On v0.9.0 the value
`--backend=cli` errors with `unknown backend: cli (expected hybrid,
api, or heuristic)`.

### Removed
- `tj_core::classifier::cli::ClaudeCliClassifier` and the entire
  `tj_core::classifier::cli` module.
- `crates/tj-core/tests/classifier_eval.rs` and its fixtures — the
  eval harness depended on `ClaudeCliClassifier`.
- `task-journal install-hooks --classifier-command <CMD>` flag.
- `TJ_CLASSIFIER_CLI` env var write on install. The variable is
  still **stripped** on `--uninstall` to clean up settings.json from
  pre-0.9 installs (back-compat).
- Default value handling for `--backend=cli`. It now hits the
  generic `unknown backend` error path.

### Documentation
- README rewritten around the hybrid model — heuristic stage
  characterized, API stage as the optional fallback, no `claude -p`
  references anywhere.
- Plugin skill description (`SKILL.md`) drops the Pro/Max
  subscription claim that was no longer true.
- Configuration table trimmed to the two env vars that still matter:
  `ANTHROPIC_API_KEY` and `TJ_CLASSIFIER_MODEL`.

### Migration
- Re-run `task-journal install-hooks --scope user` to refresh
  `~/.claude/settings.json` without the legacy `--backend=cli` flag
  and without `TJ_CLASSIFIER_CLI` in `env`.
- If you want the API stage (recommended for full coverage), set
  `ANTHROPIC_API_KEY` in your shell or in the same `settings.json`
  `env` block.

## [0.8.0] - 2026-05-17

**Breaking — classifier backend reshaped.** Anthropic changed `claude -p`
to bill against a separate token budget instead of riding the Pro/Max
subscription, so the v0.7.x `--backend=cli` path silently charged users
who had explicitly opted into "free background". v0.8.0 removes it from
the default path and replaces it with a heuristic-first hybrid.

### Added
- New `--backend=hybrid` (now the default). Keyword heuristic runs
  first — handles obvious decisions, rejections, evidence, findings,
  constraints, hypotheses, corrections in EN+RU at zero cost. If the
  heuristic is uncertain (or no rule fires), falls back to the
  Anthropic API backend when `ANTHROPIC_API_KEY` is set; otherwise
  the chunk stays in `pending/` for later retry. No `claude -p`
  subprocess.
- New `--backend=heuristic` — heuristic only, no LLM. For users who
  want strict zero-cost / offline operation and accept lower coverage.
- `tj_core::classifier::heuristic::try_heuristic` — public helper for
  pattern-matched classification, returning `Option<ClassifyOutput>`.
- `tj_core::classifier::hybrid::HybridClassifier` — production
  default. Exposes `from_env()` (picks up `ANTHROPIC_API_KEY`) and
  `has_llm_fallback()` for callers that want to surface state to the
  user.

### Changed
- Default backend in `task-journal ingest-hook` and
  `task-journal classify-worker` changed from `cli` to `hybrid`.
- `install-hooks` settings.json template no longer pins
  `--backend=cli`; the binary default wins.
- Plugin `hooks.json` (PostToolUse / PreCompact / Stop) no longer
  passes `--backend=cli`. Same default-wins reasoning.

### Deprecated
- `--backend=cli` now routes to `hybrid` and prints a one-line
  deprecation warning on stderr. The `ClaudeCliClassifier` struct
  stays in `tj_core::classifier::cli` for the v0.7.x eval harness
  but is no longer reachable from production code. Will be removed
  in v0.9.0.

### Migration
- **Users with Pro/Max only and no API key** — keep working: the
  heuristic catches the most common cases; chunks it can't classify
  land in `pending/` and you can drain them later when you set an
  API key (or just leave them — they don't block anything).
- **Users with `ANTHROPIC_API_KEY` set** — best experience. Heuristic
  saves API calls on obvious cases; the API handles the rest.
- **No action required.** Old `~/.claude/settings.json` with
  `--backend=cli` still works (alias). Re-run `install-hooks` to
  remove the deprecation warning.

## [0.7.1] - 2026-05-17

PreCompact closes the gap before compaction — the synchronous hook only
fires on `PostToolUse`, so any reasoning between the final tool call and
the compact event used to vanish. v0.7.1 reads the transcript JSONL on
`PreCompact`, enqueues entries newer than the active task's last event
timestamp as pending v2 chunks, and spawns the classify-worker. The
boundary marker still lands as before; the catch-up is additive.

### Added
- PreCompact transcript catch-up — `ingest-hook --kind=PreCompact` now
  reads `transcript_path` from the hook stdin payload, walks the
  session JSONL, and enqueues user/assistant entries newer than the
  task's last event timestamp as pending v2 chunks (`UserPromptSubmit`
  / `PreCompactChunk`). The classify-worker picks them up after the
  hook returns. Best-effort: missing or unreadable transcript falls
  through to the marker-only path.
- Plugin `hooks.json` now wires `PreCompact` (was previously only
  installed via `install-hooks`). Plugin users get the catch-up
  without re-running the installer.
- `TJ_DISABLE_CLASSIFY_SPAWN=1` env var — skips the classify-worker
  spawn after enqueueing. Test-only; not documented as public.

### Fixed
- Plugin `hooks.json` PostToolUse template — was passing
  `--text="$TOOL_OUTPUT"` (an env var Claude Code never sets), feeding
  the classifier empty text and dropping every PostToolUse event in
  the plugin install path. Now reads the hook payload from stdin like
  `install-hooks` already does. Plugin users may see a sudden
  uplift in captured events — by design.

## [0.7.0] - 2026-05-10

Reasoning-chain ergonomics: surface the journal in the Claude Code
statusline, capture compaction + rewind boundaries automatically, and
make rejection lookup + PR-description rendering first-class CLI
commands. All additive — no schema breaking changes from 0.6.x.

### Added
- `task-journal statusline` — sub-100ms one-liner for the Claude Code
  statusline. Renders `[tj-x9rz · open: N · pending: N · stale: N]`
  using only the small `tasks` table, no FTS5 hits, no classifier
  calls. Hidden from `--help` (it's tooling, not a human command).
  Wire it via `~/.claude/settings.json` `"statusLine"`.
- `task-journal rejected <topic>` — cross-task rejection lookup.
  FTS5 by default, LIKE fallback for FTS-unfriendly topics (e.g.
  `oauth-pkce`). Supports `--all-projects`, `--limit`, `--since`.
  Surfaces approaches that were already turned down so the agent
  doesn't repeat them.
- `task-journal export-pr <id>` — render a task as PR-description
  Markdown: Summary, Changes (decisions), Why-this-approach
  (rejections), Verification (evidence), Affected (artifacts).
  Reuses existing event log + artifacts; no new tables.
- PreCompact hook handler — Claude Code emits `PreCompact` before
  compaction; ingest-hook now drops a marker `decision` event on the
  most-recent open task so the post-compact agent sees a clear
  boundary in the journal.
- `/rewind` UserPromptSubmit marker — when the user prepends `/rewind`
  to a prompt, ingest-hook appends a single `correction` event
  instead of running the classifier. Conservative — does NOT mass-mark
  prior events as rejected; just leaves a sentinel for pack readers.
- Plugin skill `rejected.md` wrapping the new CLI command.

### Changed
- `install-hooks` now wires a `PreCompact` event entry alongside the
  existing `UserPromptSubmit` / `PostToolUse` / `Stop` / `SessionStart`
  hooks. Re-run `task-journal install-hooks` to pick this up.

## [0.6.3] - 2026-05-09

Drop empty-text events at the hook boundary. PostToolUse for tools
with no `tool_response` (SlashCommand, background ops, etc.) used to
queue text="" entries that always failed classification and littered
`pending/` with v1 dead entries.

### Fixed
- `ingest-hook` now early-returns when `text.trim().is_empty()` for
  the real-classifier path. Mock path (test-only) keeps the event.
  Saves a haiku call per empty event and prevents pending-queue
  pollution from silent tools.

## [0.6.2] - 2026-05-09

Fork-bomb fix. Synchronous classifier in `ingest-hook` was blocking
each Claude Code hook for 5-30s while spawning a nested
`claude -p` that loaded all installed plugins (including
task-journal-mcp itself), so within minutes ~19 stale
`task-journal ingest-hook` and `task-journal-mcp` processes piled up
and WSL2 died on `EAGAIN: pthread_create`.

### Fixed
- `ingest-hook` no longer blocks on the classifier. Real-classifier
  events are queued to `pending/<id>.json` (schema "v2") and a
  detached `task-journal classify-worker` child drains them in the
  background. Hook returns in <100ms instead of 5-30s. Mock-classifier
  path stays synchronous (tests rely on it); set `TJ_INGEST_SYNC=1`
  to force sync mode for the real path too.
- `tj_core::classifier::cli::ClaudeCliClassifier` injects
  `--strict-mcp-config --mcp-config '{"mcpServers":{}}'` automatically
  when the configured command is bare `claude` (no wrapper). Wrappers
  like `aimux run dt claude` are detected by non-empty base args and
  left alone — wrappers may not pass through unknown flags. Stops the
  inner haiku-claude from spawning task-journal-mcp (and ~24 other MCP
  servers) per classification. `--bare` not used because it breaks
  subscription auth (claude-memory-0kk); `--no-plugins` does not exist
  in claude 2.1.x CLI.
- New project-scoped worker lockfile at
  `state_dir/classifier-<project_hash>.lock` caps in-flight
  classifier workers at 1 per project. PID is written to the lockfile
  on acquire; stale lockfiles (dead PID) are reclaimed automatically.

### Added
- Hidden `task-journal classify-worker --backend <cli|api>`
  subcommand. Internal — spawned by `ingest-hook`. Not stable API.

### Changed (internal)
- `pending/<id>.json` gained a `"schema"` field. v2 entries carry
  `kind`, `text`, `project_hash`, `events_path`, `backend` and route
  through `classify-worker`. v1 entries (legacy `text`+`error` shape)
  still parse and route through the existing `pending retry` path.

## [0.6.1] - 2026-05-08

Branch-name regex was too greedy and captured the next word after any
prose mention of "branch". After running `reclassify` against a
real-session task we saw `branches: names` appear in pack output
because the meta-text discussed regex categories ("commits, PRs,
issues, files, branches"). Fix: anchor the pattern to an explicit
`git ` prefix.

### Fixed
- `tj_core::artifacts::extract` — the branch capture now requires
  `\bgit\s+(?:checkout\s+-b|switch\s+-c|branch)\s+...` so bare-prose
  `branch X` no longer matches.

### Added
- New unit test `does_not_capture_branch_from_prose` to lock the
  regression.

## [0.6.0] - 2026-05-08

Backlog cleanup: MCP brought in line with CLI, score-based linking,
TUI/pack split out a Linked block, hygiene commands for stale tasks
and pending GC, and the classifier protocol got an artifacts field
ready for richer model output.

### Added — MCP parity
- `task_create` MCP tool now accepts `goal: Option<String>` and
  persists it via `set_task_goal` after writing the open event.
- `task_close` MCP tool now accepts `outcome_tag: Option<String>`
  validated against `done|abandoned|superseded`. Outcome + tag
  both go into the tasks table and the close event meta.

### Added — Hygiene CLI commands
- `task-journal stale [--days 7]` lists open tasks whose last event
  crossed the inactivity threshold. Sorted by idle time descending.
  Hint at the bottom suggests close-with-abandoned for the obvious
  cases.
- `task-journal pending-gc [--days 7]` deletes pending classifier
  payloads older than the threshold. Useful after a long classifier
  outage when the queue stops being recoverable.

### Added — Smarter linking
- `db::find_related_tasks` scores tasks by overlap on
  `linked_issue` (1.0), `commit_hash` (0.8), and `file path` (0.3).
  Replaces the linked-issue-only scan inside auto-open.
- Pack render splits `linked:tj-xxx` entries into a dedicated
  `**Linked**:` block with the live status of each pointer (`open`
  / `closed` / `unknown`). Other external references stay in
  `**External**`.
- Artifact extractor now captures dot-prefixed directories
  (`.docs/specs/auth.md`, `.github/workflows/ci.yml`).

### Added — Classifier protocol
- `ClassifyOutput.artifacts: Option<Artifacts>` (with `#[serde(default)]`
  for backwards compat). Field is ready for the next prompt
  iteration that will instruct the model to return structured
  artifacts; current behaviour unchanged (regex extraction still
  the source of truth).

### Tests
- 1 new unit test for dot-prefixed directory extraction.
- All previous tests updated for the new External/Linked split.

## [0.5.0] - 2026-05-08

Auto-everything release. Phase B + C of the v0.5.0 plan land
together: artifacts get scraped out of every event automatically,
and prompts that mention a known ticket id auto-link back to the
prior task that handled it.

### Added — Phase B (artifacts auto-extract)
- New `tj_core::artifacts` module with `Artifacts` struct +
  regex-based `extract(text)`. Pulls commit hashes (7-40 hex), GitHub
  / GitLab PR URLs, ticket IDs (FIN-868 etc), file paths, and branch
  names from any free-form text.
- `events_index.artifacts` (added in v0.4.0 schema v003) is now
  populated on every `ingest_new_events` call. Per-event JSON keeps
  reclassify cheap.
- `db::task_artifacts(conn, task_id)` aggregates and dedupes across
  every event of a task.
- Pack output gets a new `**Artifacts**:` block listing commits, PRs,
  issues, files, branches when any are present.
- New CLI `task-journal reclassify <task_id>` walks existing events
  and backfills `artifacts` for journals upgraded from v0.4.x.

### Added — Phase C (linked_issue / reopen)
- `db::find_tasks_by_linked_issues(conn, issues)` searches every
  task whose events reference a given ticket id.
- `auto_open_task_from_prompt` now extracts artifacts from the
  prompt; if any ticket id matches a prior task, the new task gets
  `linked:tj-old-id` appended to its External column. When the prior
  task is closed, a hint goes to stderr suggesting
  `task-journal reopen <id>` instead of fresh scope.
- New CLI `task-journal reopen <task_id> [--reason "..."]` flips a
  closed task back to open (writes a `[reopen]` event whose lifecycle
  hook handles the status flip).

### Schema
- Migration v004 wipes the pack cache so existing tasks pick up the
  new Artifacts block on next render. Events still need `reclassify`
  to backfill the `artifacts` column for old data.

### Tests
- 9 new unit tests for `tj_core::artifacts` (commit / PR / issue /
  file / branch extraction + dedup + JSON round-trip).
- 4 new integration tests in tj-cli covering pack rendering with
  artifacts, reclassify backfill, reopen lifecycle, and Phase C
  auto-link to closed task.

## [0.4.1] - 2026-05-08

v0.5.0 Phase A — auto-create tasks. Removes the manual
`task-journal create --goal "..."` step. The journal now opens a
task on demand the first time a UserPromptSubmit fires into an
empty project, taking the prompt itself as the goal. No prompt is
ever lost again.

### Added
- `auto_open_task_from_prompt()` helper in `tj-cli`. Synthesizes a
  task with `title = first line trimmed to 80 chars`,
  `goal = prompt trimmed to 200 chars`, then continues the normal
  classifier pipeline so the same prompt becomes the first event on
  the task it just opened.
- `meta.auto_opened: true` flag on synthesized open events so
  reclassify / analytics can distinguish auto-opened tasks from
  user-created ones.

### Changed
- `ingest-hook` previously dropped UserPromptSubmit events when no
  open task existed. Now it auto-opens unless the assistant tool
  call is the trigger (PostToolUse / Stop never conjure tasks).

### Configuration
- `TJ_AUTO_OPEN_TASKS=0` (or `false`) restores the v0.4.0 silent-
  drop behaviour. Default is ON.

### Phase B/C still pending
- B (artifacts auto-extract: commit_hash, pr_url, files, linked_issue)
- C (linked_issue / reopen suggestion when prompt matches a recently
  closed task)

## [0.4.0] - 2026-05-08

Task model redesign — Phase 1. A task is now an explicit
**goal → outcome** record, not a free-form bag of events. Lets the pack
answer "what was I trying to do, did it work, and what did it
produce?" without re-reading the whole chain.

### Added
- `tasks.goal` column — the intent ("why am I touching this code").
  Set via `task-journal create --goal "<text>"` at creation, or later
  via `task-journal goal <task_id> "<text>"`.
- `tasks.outcome` + `tasks.outcome_tag` columns — what actually
  happened on close. Set via
  `task-journal close <id> --reason "..." --outcome "..." --outcome-tag done|abandoned|superseded`.
  Tag is validated against the enum.
- `tasks.external` column — comma-separated free-form references
  (commit hashes, PR URLs, file paths). Append via
  `task-journal external <task_id> --add "<ref>"`.
- `events_index.artifacts` column — reserved for Phase 2 classifier
  artifact extraction (commit_hash, files, linked_issue).
- `tj_core::db::set_task_goal`, `set_task_outcome`, `add_task_external`,
  `task_metadata` (returns `TaskMetadata` struct) helpers.

### Changed
- Pack output now renders a **Goal** line (or `(not set)`), an
  **Outcome [tag]** line for closed tasks (or `(not recorded)`), and
  an **External** line when references exist. Resume packs and `pack`
  command both updated.
- Schema migrated to v003. `task_pack_cache` is wiped on migration so
  existing tasks re-render with the new fields visible.

### Migration notes
Existing tasks keep their events but get `(not set)` / `(not
recorded)` placeholders until the new flags are used. Phase 2 will
add a `task-journal reclassify <id>` to backfill goals/outcomes from
event history.

## [0.3.1] - 2026-05-08

Three correctness fixes for the auto-capture pipeline. The journal
was technically working but producing confusing output: events
attached to the wrong tasks, sessions auto-closed tasks they had no
business closing, and TUI's compact summary hid the reasoning chain
the user actually wanted to see.

### Fixed
- TUI task detail now renders the **Full** pack instead of Compact —
  every event, decisions, rejections, evidence (including commit
  hashes), and close lines, in chronological order. Compact's three-
  line "Active decisions / Recent events" summary made the detail
  view look empty.
- Stop hook no longer auto-closes tasks. The Stop hook fires every
  time a Claude Code session ends, and the classifier was happily
  emitting `Close` events from those endings. Sessions ending !=
  task done. Closes are now reserved for explicit
  `task-journal close <id>` calls.
- Closed and missing tasks are no longer silently appended to. When
  the classifier's `task_id_guess` points at a task that doesn't
  exist or is already closed, the event is routed to `pending/`
  instead of being attached. Old tasks ("Demo task", "Тест plugin"
  in our case) stop accumulating events from unrelated work.

### Added
- `tj_core::db::task_status(&conn, task_id)` helper for the closed-
  task safeguard above.

## [0.3.0] - 2026-05-08

### Changed
- **`task-journal ui` now opens the task-journal browser by default,
  not the chat-session browser.** Surfaces what the journal is *for*
  — tasks of the current project (open first by recency, then closed)
  with event count and last-activity timestamps. Enter on a task
  renders its compact resume-pack inline. The old chat-session
  browser is still available behind `task-journal ui --chats`. This
  is a breaking change to UX — bumping minor version (0.3.x) to
  flag it.

### Added
- New `tj_core::db::list_tasks_by_project` query and `TaskRow` type
  feeding the new TUI list view. The query is denormalised (joins
  `events_index` for `event_count` in a single round-trip) so the
  TUI doesn't pay per-row overhead on large journals.
- New TUI screens: `task_list` (the new default) and `task_detail`
  (renders `pack::assemble(.., Compact)` text scrollably). Both have
  the same key bindings as the legacy session browser (j/k arrow
  navigation, Esc back, q quit).
- `--chats` flag on `task-journal ui` to open the legacy chat-session
  browser. Same behavior as v0.2.11's default.

## [0.2.11] - 2026-05-08

### Fixed
- TUI session list (`task-journal ui`) now hides classifier sessions.
  Each `claude -p` invocation we make for classification creates its
  own JSONL in `~/.claude/projects/`; without filtering, the TUI was
  buried under hundreds of one-message ghost sessions all starting
  with "You classify chat chunks for an AI-coding-agent task journal."
  We now skip any session whose first user message begins with that
  marker so only real conversations show up.

## [0.2.10] - 2026-05-07

### Fixed
- Classifier now strips wrapper prelude lines from claude's stdout
  before parsing the JSON envelope. `aimux run` (and similar
  orchestrators) prepend "Auto-sync: 0 created, 0 repaired, …"-style
  status lines, which made `serde_json::from_str` choke on the first
  character. We now anchor the parse at the first `{`. One unit test
  (`classifier_strips_wrapper_prelude_before_envelope`) covers the
  shape end-to-end with a fake script that emits a prelude before
  the envelope.

## [0.2.9] - 2026-05-07

Critical fix: classifier path now works for users on Claude Pro/Max
subscription (the majority of Claude Code users). v0.2.8 still
shipped `--bare` to the inner `claude -p` invocation; that flag
silently bypasses `~/.claude/.credentials.json` and demands
`ANTHROPIC_API_KEY`. With only a subscription, every classification
returned "Not logged in".

### Fixed
- `ClaudeCliClassifier` no longer passes `--bare`. Hook recursion
  (the original reason for `--bare`) is now broken via an explicit
  env-var sentinel: the classifier sets `TJ_IN_CLASSIFIER=1` on the
  child process, and `ingest-hook` returns immediately when it sees
  that env. One regression test (`ingest_hook_short_circuits_when_in_
  classifier_env_set`) covers the guard. Closes claude-memory-0kk.

### Notes
- Without `--bare`, the inner `claude -p` loads the user's
  `CLAUDE.md`, skills, and hooks. That increases the prompt-cache
  cost the first time per 5-minute window. The classifier prompt is
  explicit about the JSON-only output contract, so model compliance
  is preserved; subsequent calls within the cache TTL hit the
  prompt cache and stay cheap.

## [0.2.8] - 2026-05-07

Critical fix: hooks now actually carry content end-to-end. Without
this release, every captured event reached the classifier with empty
text, queued in `pending/`, and never got classified.

### Fixed
- `ingest-hook` now reads the Claude Code hook payload as JSON from
  stdin (the documented wiring) instead of relying on `$CLAUDE_HOOK_NAME`
  / `$CLAUDE_HOOK_TEXT` env vars that Claude Code never set. Per
  hook kind:
  - `UserPromptSubmit` → `prompt`
  - `PreToolUse` / `PostToolUse` → synthesized from `tool_name`,
    `tool_input`, and (when present) `tool_response`
  - `Stop` / `SessionStart` → empty (SessionStart already short-
    circuits to its resume-pack path).
  `--kind` / `--text` remain accepted as CLI overrides for tests and
  ad-hoc use; they take precedence when both are passed.
- `install-hooks` now writes `task-journal ingest-hook --backend=cli
  || true` — the bogus env-var interpolation is gone. Closes
  claude-memory-rsw.

## [0.2.7] - 2026-05-07

### Fixed
- `install-hooks --uninstall` previously called `hooks_obj.remove("hooks")`,
  which erased every plugin's hook entries — token-pilot, custom user
  hooks, anything else co-located in `~/.claude/settings.json`. Now
  the uninstall walks each event kind, filters out only commands
  containing `task-journal ingest-hook`, and drops empty matchers /
  empty kinds / the empty hooks block in that order. Third-party
  hooks survive even when they share a `UserPromptSubmit` matcher
  with task-journal. Closes claude-memory-bxl.

## [0.2.6] - 2026-05-07

Three additive features that close the "auto-memory" loop end-to-end:
the journal can now (1) surface itself at session start, (2) seed
itself from existing Claude Code history at install time, and (3)
recognize a project regardless of which subdir you launch from.

### Added
- **SessionStart resume-pack injection**. `task-journal ingest-hook
  --kind=SessionStart` now opens the project's journal, renders the
  three most-recent open tasks in compact mode, and writes a
  `hookSpecificOutput.additionalContext` envelope to stdout. Claude
  Code merges that into the system prompt so a new session starts
  with the journal's state already in context — no manual
  `task_pack` call needed. Empty stdout when there are no open
  tasks, so fresh projects don't get noise.
  `install-hooks` automatically wires the `SessionStart` event
  alongside the existing three.
- **`install-hooks --backfill`**. After writing the hook entries,
  re-execs `task-journal backfill` against the current directory so
  first-time users get an auto-populated journal from their existing
  Claude Code history. Onboarding becomes one command.
- **Project-root normalization in `project_hash`**. `repo/`,
  `repo/src/`, and `repo/src/foo/bar/` now hash to the same project
  by walking up to the first `.git` (file or directory, so worktrees
  work) or `.task-journal/` marker. Without this, opening Claude
  Code in a subdir gave an empty journal and silently broke
  continuity. `.task-journal/` is the explicit override for
  intentional sub-projects.

DX improvement: ship classifier-wrapper config through `install-hooks` —
no more manual `bashrc` / `settings.json` edits to use `aimux`, `direnv`,
`nix run`, etc.

### Added
- `task-journal install-hooks --classifier-command "<CMD>"` flag.
  Writes `env.TJ_CLASSIFIER_CLI=<CMD>` into the same `settings.json`
  that already gets the hook entries. Claude Code reads the `env` block
  at startup and propagates the variable to hook subprocesses.
  Example:
  ```bash
  task-journal install-hooks --classifier-command "aimux run dt"
  ```
  When the flag is omitted, no `env` block is touched — default
  classifier remains the bare `claude` binary.
- `--uninstall` now also strips `TJ_CLASSIFIER_CLI` from `env`,
  preserving any unrelated env keys and dropping the `env` block
  if it becomes empty.

### Fixed
- 0.2.4's instructions told users to set `TJ_CLASSIFIER_CLI` via
  `~/.bashrc`, but Claude Code starts hook subprocesses outside an
  interactive bash, so the env var was invisible to the classifier
  and 401s kept piling up in `pending/`. The `--classifier-command`
  flag closes that loop end-to-end.
- CI: bumped MSRV from Rust 1.83 to **1.88** (workspace
  `rust-version` + GitHub Actions toolchain). The ecosystem post-
  2025-02 widely depends on edition2024 (`rmcp`, `clap_lex`) and
  `darling 0.23` which itself requires 1.88. Pinning each transitive
  dep was a losing race; one MSRV bump unblocks them all.
- CI: marked the three `fake_claude`-driven classifier unit tests
  with `#[cfg_attr(windows, ignore)]`. The shim is a `.cmd` script,
  and Rust 1.77.2+ refuses to forward argv with quote characters to
  `.cmd`/`.bat` files because of the BatBadBut CVE
  (CVE-2024-24576). Real `claude` is a native binary, so the
  classifier path is exercised in production; this is purely a
  test-fake limitation on Windows.
- CI: opened the JSONL append handle with `read(true)` in addition
  to `append(true)`. `fd_lock`'s `LockFileEx` on Windows requires
  GENERIC_READ access on the handle; without it tests panicked with
  `acquire exclusive file lock — Access is denied (os error 5)`.
  Linux's `flock` was unaffected, so the issue was Windows-only.

## [0.2.4] - 2026-05-07

Hotfix: support workspace-orchestrator wrappers (aimux, nix-shell, etc).

### Added
- `TJ_CLASSIFIER_CLI` env var. The CLI classifier (`--backend=cli`)
  now splits this on whitespace and uses it as the program + base
  arguments before appending the classifier-specific flags. Lets users
  with `aimux`, `direnv`, `nix run` and similar wrappers pass through
  to their actual `claude` binary without symlinks or PATH gymnastics:
  ```bash
  export TJ_CLASSIFIER_CLI="aimux run dt claude"
  ```
  When unset, defaults to the bare `claude` (previous behavior).

### Fixed
- Auto-capture hooks were silently failing for users on managed Claude
  Code installations where the `claude` binary is not directly on PATH
  but accessed via a wrapper. The `TJ_CLASSIFIER_CLI` override resolves
  this without requiring binary changes to install-hooks.

## [0.2.3] - 2026-05-07

Hotfix release. Re-release of the 0.2.2 fixes plus CI repair —
0.2.2 publish was incomplete (only `task-journal-core` reached
crates.io before MSRV/test failures; `cli`/`mcp` never published).
0.2.3 is the canonical replacement; `task-journal-core@0.2.2` will be
yanked.

### Fixed
- TUI session browser (`task-journal ui`) panicked with `byte index is
  not a char boundary` when a session's first user message was longer
  than 80 bytes and contained non-ASCII characters (Cyrillic, CJK,
  emoji, etc.). Title truncation now slices by Unicode scalars instead
  of bytes. Same fix applied to the fallback `Session <id>` path for
  consistency.
- `task-journal doctor` exited with code 1 when the `claude` CLI was
  not on PATH. Missing `claude` is normal for users on the API
  backend (`ANTHROPIC_API_KEY`) — it should be informational, not an
  error. Doctor now distinguishes hard `issues` (non-zero exit) from
  soft `notes` (zero exit), and `claude` absence is a note.
- MSRV CI job failed because `assert_cmd@2.2.1` requires Rust edition
  2024 (stable in Rust 1.85+) while our MSRV is 1.83. Pinned the dev
  dependency to `>=2, <2.2.1` to keep MSRV builds green.
- Lingering `clippy::doc_lazy_continuation` warning in
  `classifier_eval.rs` test header.

### Added
- Regression tests for `truncate_with_ellipsis`: ASCII under/over
  limit, Cyrillic boundary, emoji char-counting, exact-length no-op.

## [0.2.1] - 2026-05-07

Operational maturity release. No breaking changes — additive features
plus internal perf and observability work.

### Added
- `task-journal export --format sqlite` — VACUUM-based clean snapshot
  of the derived state, streamed to stdout for redirection to a backup
  file.
- `task-journal pending list` and `task-journal pending retry` —
  inspect the auto-capture-hook failure queue and re-feed entries
  through the classifier (mock path wired; real classifier path
  reuses the existing hook drain). `attempts` counter persisted in
  each pending JSON; entries rename to `<id>.dead.json` after 3
  failures.
- MCP server: structured tracing with `correlation_id` per tool call.
  Two INFO log lines wrap each invocation (start + ok / err) so a
  single client request can be greppped across logs.
- MCP server: graceful Ctrl-C and SIGTERM (Unix only) shutdown via
  `tokio::select!` between the rmcp serve loop and a new
  `wait_for_shutdown_signal()` future. Logs which signal arrived.
- New regression tests:
  `cached_open_returns_same_arc_for_same_path`,
  `cached_open_returns_distinct_arcs_for_distinct_paths`,
  `export_sqlite_round_trips_through_pack`,
  `pending_list_shows_queued_entries`,
  `pending_retry_drains_with_mock_classifier`,
  `pending_retry_marks_dead_after_max_attempts`,
  `dummy_client_handler_compiles_and_provides_default_info`,
  `rmcp_call_tool_request_param_round_trips_via_serde`,
  `new_correlation_id_is_unique_across_thousand_calls`,
  `traced_tool_transparently_returns_inner_result`,
  `shutdown_signal_does_not_fire_spuriously`.

### Changed
- MCP server caches one `Arc<Mutex<rusqlite::Connection>>` per state
  path for the process lifetime. Eliminates per-call PRAGMA +
  migration registry replays; small-N tool calls become noticeably
  cheaper.

### Performance
- Tool-call overhead at small event counts dropped (Connection cache,
  D1). Run `cargo bench --workspace` to see the local before/after.

### Internal
- Added `criterion` benches compile in CI (no behaviour change).
- Added rmcp `client` feature in dev-deps to enable the future
  end-to-end MCP roundtrip test once `TaskJournalServer` is
  extracted to a lib target (tracked in claude-memory-yj1.8).
- tokio `signal` feature added to workspace deps.

## [0.2.0-rc.1] - 2026-05-06

> **Release candidate.** Major version bump because the MCP error
> contract changed shape (see _BREAKING_ below). After dogfooding
> for a week the matching `0.2.0` will be cut without further code
> changes.

### BREAKING

- **MCP error contract.** Tool handlers (`task_pack`, `task_search`,
  `task_create`, `event_add`, `task_close`) no longer mask failures
  as success-typed JSON with `task_id = "[error] msg"`. They now
  return JSON-RPC error frames (rmcp `ErrorData`) carrying the full
  `anyhow` chain in the `message` field. Any client that was parsing
  `"[error]"` out of the result must switch to detecting the rpc
  error envelope first.

### Added
- `tj_core::db::ingest_new_events` — incremental indexing that reads
  only the JSONL tail since the last marker. Two safe fallbacks to
  full `rebuild_state`: no marker yet, or marker missing in file.
- `tj_core::db::task_exists` — O(1) lookup against `tasks` PK.
- Migration v002: `index_state(project_hash, last_indexed_event_id,
  updated_at)` table, plus a forward-only migrations registry tracked
  in `schema_migrations(version, applied_at)`.
- MCP `--project-dir <PATH>` argument — overrides the cwd-derived
  project hash. Path is canonicalized at startup.
- `criterion` benchmarks for `rebuild_state`, `pack_assemble_cold`,
  and FTS `search` at 1k and 10k events. CI `benches-compile` job
  guards the harness.
- New regression tests:
  `fresh_db_runs_all_migrations`, `apply_migrations_is_idempotent_
  across_reopens`, `task_exists_returns_true_for_known_id_false_
  otherwise`, `ingest_new_events_picks_up_only_new_lines`,
  `ingest_new_events_falls_back_to_full_rebuild_when_marker_vanishes`,
  `rebuild_state_and_ingest_new_events_produce_same_state`,
  `pack_cache_hits_after_incremental_ingest_with_no_new_events`,
  `into_mcp_error_carries_full_anyhow_chain`,
  `resolve_project_paths_uses_provided_dir_for_hash`,
  `cli_parses_project_dir_argument`,
  `run_blocking_executes_two_tasks_concurrently`,
  `close_unknown_task_id_returns_error` (CLI integration).

### Changed
- Every MCP tool handler now offloads its synchronous I/O to the
  tokio blocking pool via `tokio::task::spawn_blocking`. Concurrent
  client requests no longer serialise behind one slow operation.
- `rebuild_state` writes the `last_indexed_event_id` marker on
  completion so subsequent `ingest_new_events` calls can pick up
  from the tail.
- CLI `Close` and MCP `task_close` validate that `task_id` exists
  in the `tasks` table before appending a close event. Closing an
  unknown id used to silently succeed; now it returns an error
  (CLI: non-zero exit + stderr; MCP: rpc error frame).
- Workspace version `0.1.3` → `0.2.0-rc.1`.

### Performance
- `task_pack`, `task_search`, and the auto-capture hook used to
  re-read the entire JSONL log on every invocation through
  `rebuild_state`. They now use `ingest_new_events` and only
  process events newer than the last marker. The pack-cache, which
  was wiped on every `index_event` call during full rebuild, is now
  reused naturally — a no-op ingest yields `cache_hit: true` on the
  next `assemble`.

## [0.1.4] - 2026-05-06

Backwards-compatible hardening release. No breaking changes to the CLI flags
or MCP tool schema; the only on-wire shape change is the removal of an
internal `stub: false` field that was never read by any client.

### Added
- `tj_core::SCHEMA_VERSION` const — single source of truth, replacing four
  inlined `"1.0"` literals across `event.rs`, `pack.rs`, and the MCP server.
- `tj_core::new_task_id()` helper — generates `tj-` plus 10 lowercase
  base32 characters (~50 bits of entropy, ≈33M-task collision threshold).
  Replaces three slightly-different inline copies.
- `TJ_CLASSIFIER_MODEL` env var — overrides the hardcoded model alias for
  both the subscription (`claude -p`) and Anthropic API classifiers.
  Defaults unchanged: `haiku` for CLI, `claude-haiku-4-5-20251001` for API.
- `AnthropicClassifier::DEFAULT_TIMEOUT` — public const for the 15-second
  HTTP request timeout (read by `from_env()`; overridable via the struct's
  `timeout` field).
- `.editorconfig` at the repo root — LF, UTF-8, 4-space Rust, 2-space YAML
  / TOML / JSON / Markdown, tab Makefile.
- CI: `msrv` job pinning Rust 1.83 to catch accidental new-feature usage.
- CI: `cargo-audit` job (`rustsec/audit-check@v2`) for security advisories.
  Marked `continue-on-error` initially; will be flipped to blocking once
  the baseline is clean.
- New regression tests: `rebuild_state_skips_malformed_jsonl_lines`,
  `classifier_times_out_on_unresponsive_server`, `new_task_id_*` (×2),
  `pack_assembler_does_not_inline_schema_version_literal`,
  `schema_version_matches_event_default`,
  `tj_classifier_model_env_var_overrides_defaults_for_both_backends`,
  `no_response_serializes_a_stub_field`,
  `concurrent_appends_do_not_interleave_bytes`.

### Changed
- `JsonlWriter` now wraps the file in `fd_lock::RwLock` and acquires an
  exclusive advisory lock around every append + `flush_durable`. Cross-
  platform: `flock` on Linux/macOS, `LockFileEx` on Windows. The internal
  `BufWriter` was removed — for the journal's traffic profile (a handful
  of events per minute) buffering offered no measurable benefit.
- `rebuild_state` now logs malformed JSONL lines via `tracing::warn!`
  with line number and parse error, then skips and continues. SQL errors
  still propagate. The returned count reflects only successfully-indexed
  events.
- `AnthropicClassifier::from_env` now reads `TJ_CLASSIFIER_MODEL` and
  applies a 15-second request timeout (`Duration::from_secs(15)`).
- `ClaudeCliClassifier::default()` now reads `TJ_CLASSIFIER_MODEL`.
- New task IDs are 10 characters of base32 instead of 6. Existing
  6-character IDs continue to work — storage is keyed by opaque string.

### Removed
- `stub: bool` field from `TaskPackResult`, `TaskPackMetadata`,
  `TaskSearchResult`, `TaskCreateResult`, `EventAddResult`, and
  `TaskCloseResult`. The field was a Phase-1 stub indicator that has
  always been `false` in production and was never documented as part of
  the public schema. A regression test (`no_response_serializes_a_stub
  _field`) guards against re-introduction.

### Fixed
- HTTP classifier no longer hangs indefinitely on a stalled connection
  (default 15-second timeout).
- `rebuild_state` no longer aborts the entire transaction on a single
  malformed JSONL line, preventing a permanently-empty SQLite mirror.
- Concurrent producers (auto-capture hook + manual `task-journal event`
  + MCP server) can no longer interleave bytes mid-line on Windows;
  POSIX append-atomicity is not enforced by NTFS.
- Six-character task IDs had a birthday-collision threshold of only
  ~4096 tasks per project; extended to 10 characters (~33M).

### Internal
- `chore(lint)`: cleared `clippy::useless_vec` and `clippy::unnecessary_
  sort_by` flags introduced in rustc 1.95, plus a small batch of
  rustfmt style adjustments — no semantic changes.
- `docs(plan)`: implementation plan landed in
  `.docs/plans/2026-05-06-v0.1.4-hardening.md`.

## [0.1.3] - 2026-05-06

### Added
- `export` subcommand: dump tasks to stdout as Markdown or JSON.
- `task-journal ui` / `tui`: interactive terminal UI for browsing
  Claude Code sessions and the conversation history of the current
  project.
- 71 new tests covering session parsing, extraction, and TUI logic.

### Changed
- README expanded with TUI walkthrough and clearer install/configuration
  guidance.

## [0.1.2] - 2026-05-05

### Added
- `task-journal backfill`: import historical tasks from existing
  Claude Code session JSONL files.
- Self-contained Claude Code plugin with built-in MCP instructions and
  npm-wrapped distribution (`claude plugin install ...`).
- Subscription-based classifier (`ClaudeCliClassifier`) — uses
  `claude -p --output-format json` with the user's Pro/Max subscription
  instead of an API key.
- Auto-capture hook integration via `install-hooks`.

### Fixed
- `data_dir()` now respects `XDG_DATA_HOME` on all platforms; CI green
  on Linux, macOS, and Windows runners.

## [0.1.1] - 2026-04-30

### Changed
- Tightened publish workflow (no `continue-on-error`).
- Dependabot configured to ignore major-version bumps for manual review.

## [0.1.0] - 2026-04-29

Initial release on crates.io.

### Added
- `task-journal-core`: append-only JSONL event log + SQLite derived
  state, with FTS5 full-text search and pack assembler.
- `task-journal-cli`: `create`, `event`, `close`, `pack`, `search`,
  `stats`, `rebuild-state`, `events list` commands.
- `task-journal-mcp`: MCP server exposing `task_create`, `event_add`,
  `task_pack`, `task_search`, `task_close`.

[Unreleased]: https://github.com/Digital-Threads/Task-Journal/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/Digital-Threads/Task-Journal/compare/v0.2.0-rc.1...v0.2.1
[0.2.0-rc.1]: https://github.com/Digital-Threads/Task-Journal/compare/v0.1.4...v0.2.0-rc.1
[0.1.4]: https://github.com/Digital-Threads/Task-Journal/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/Digital-Threads/Task-Journal/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/Digital-Threads/Task-Journal/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/Digital-Threads/Task-Journal/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Digital-Threads/Task-Journal/releases/tag/v0.1.0
