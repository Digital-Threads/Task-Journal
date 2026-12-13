# Task Journal 1.0, part 2: a rule knows what it governs — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** decisions and tasks carry a mark (files and a topic); the mod shows a line's rules when the agent reads or changes their files; the brief ranks rules and shows other tasks' decisions of the same topic or files; `why` also lists tasks; captures attach files, commits and PRs from the segment's facts.

**Architecture:** a new core module `scope.rs` owns marks: topic normalising, path covering, the effective mark of a decision, a task's files and topic, the rules list. Migration 003 adds `tasks.topic` and `decision_marks`; marks of old decisions are `amend` entries. The brief, `why`, the capture and a new `task-journal rules` command read `scope`; the mod reads `rules` and attaches notes through the `context` of a `tool.call` result.

**Tech Stack:** Rust (rusqlite, serde, clap), TypeScript mod on the Claude Code 2.1.346 plugin API.

**Spec:** `docs/superpowers/specs/2026-12-13-task-journal-1.0-rule-scope-design.md` (Russian, approved 2026-12-13).

## Global Constraints

- Branch `feat/0.33-lines-mod-only`; commits one line, English, no trailers, the repo's local identity.
- The journal stays append-only; a mark of an existing decision is an `amend` entry, never a rewrite.
- No new event type: versions before 1.0 skip a line with an unknown type whole.
- A rule never blocks a tool call; the mod only adds `context`.
- Nothing is written into the user's repository.
- Paths in marks are relative to the root of the git working copy the file is in, `/` as separator; a path ending in `/` is a folder and everything in it; no masks. A file outside the project is kept as given and never matches a rule.
- Topic: trimmed, inner whitespace collapsed to one space, lowercased; empty means none.
- Brief total stays at most `BRIEF_BUDGET` = 12,000 characters.
- Action-time note: at most 5 rules and 4,000 characters per tool call; each rule once per context (the main thread, each subagent); the main thread's count is emptied on compaction and resume, as `seen` is.
- `files` and `topic` go through `redact` like every other string (part 1, `JsonlWriter`).
- Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; mod: `cd plugin && claude plugin test .`, `claude plugin validate .`, `bunx -p typescript@5 tsc -p .`.

Rulings made while planning:
- `MultiEdit` is not a tool in Claude Code 2.1.346 (absent from `plugin/.claude-plugin/types/claude-code-tools`), so the mod watches Read, Edit, Write and NotebookEdit.
- `root` for the mod is the working copy of the session's `cwd` (`git rev-parse --show-toplevel`, else `cwd`); a file in another working copy gets no note.
- A task's topic is set by a capture only while the task has none; changing it is `task-journal mark <task> --topic`.

## Review Focus

1. An absolute path from another working copy, from outside the project, or with `..` in it — no note, no error.
2. One file covered by rules of two lines, and more than 5 rules on one file — one note, the cap line, each rule once.
3. Topic spellings `Harry`, ` harry `, `HARRY` and Cyrillic `Гарри`/`гарри` are one topic each pair.
4. A journal replayed from scratch that holds a mark `amend` — the task's goal, line and topic stay as they were.
5. A decision written in one task of a line — the cached brief of a sibling task shows it at once.

---

### Task 1: Marks in the core (`scope.rs`, migration 003, passport `topic`)

**Files:**
- Create: `crates/tj-core/src/scope.rs` (+ `pub mod scope;` in `lib.rs`)
- Modify: `crates/tj-core/src/db.rs` (migration 003, `upsert_task_from_event`, `index_event` amend branch, `invalidate_pack_cascade`), `crates/tj-core/src/passport.rs`

**Interfaces — Produces:**
- `scope::topic(raw: &str) -> Option<String>`
- `scope::covers(rule: &str, file: &str) -> bool` — both with `\` → `/` and a leading `./` removed; a rule ending in `/` covers files starting with it, otherwise equality.
- `pub struct Mark { pub files: Vec<String>, pub topic: Option<String> }` with `fn is_empty(&self) -> bool`
- `scope::mark_of(conn, decision_id: &str) -> anyhow::Result<Mark>` — the newest `decision_marks` row, else the decision's own `refs.files` and `meta.topic`.
- `scope::topic_of(conn, event_id: &str) -> anyhow::Result<Option<String>>` — the mark's topic, else its task's topic unless the task is a line.
- `scope::task_topic(conn, task_id) -> anyhow::Result<Option<String>>`, `scope::task_files(conn, task_id) -> anyhow::Result<Vec<String>>` (refs.files of the task's uncorrected events and the marks of its decisions, deduplicated).
- `scope::line_topics(conn, line_id) -> anyhow::Result<Vec<String>>` — sorted, unique: its tasks' topics and its decisions' topics.
- `Passport.topic: Option<String>` (meta key `topic`, normalised by `write`); `check` refuses a topic on anything but a decision or rejection: "`topic` is only valid on a decision or rejection".
- Migration 003 SQL, verbatim:
  ```sql
  ALTER TABLE tasks ADD COLUMN topic TEXT;
  CREATE TABLE decision_marks (decision_id TEXT PRIMARY KEY, files TEXT NOT NULL, topic TEXT, marked_at TEXT NOT NULL);
  ```
- Mark entry: `amend` on the decision's task, `meta = {"decision": "<id>", "files": [...], "topic": "…"|null}`. Task topic: `meta.topic` on `open` or on an `amend` without `decision`.

- [ ] **Step 1: Failing tests** in `scope.rs` / `db.rs`:
  - `a_topic_is_trimmed_lowercased_and_one_spaced`: `topic("  Мир  Гарри ") == Some("мир гарри")`, `topic(" ") == None`, `topic("HARRY") == topic(" harry ")`.
  - `a_folder_covers_what_is_in_it_and_a_file_only_itself`: `covers("templates/", "templates/a/b.html")`, `!covers("templates/", "templates.rs")`, `covers("./src/x.rs", "src/x.rs")`, `!covers("src/x.rs", "src/x.rs.bak")`.
  - `a_mark_entry_replaces_the_decisions_own_mark`: a decision with `files ["a.rs"]`, then a mark amend `files ["templates/"], topic "Templates"` → `mark_of` gives `["templates/"]`, `Some("templates")`; an older mark written after it (smaller timestamp) does not win.
  - `a_mark_entry_leaves_the_task_alone`: after the mark amend, and again after `rebuild_state` from the JSONL, the task's goal, `parent_id` and topic are unchanged and the mark holds.
  - `a_decision_without_a_topic_takes_its_tasks`: task topic `harry`, decision without topic → `topic_of == Some("harry")`; a line's own decision without topic → `None`.
  - `a_decision_in_one_task_clears_the_cached_briefs_of_its_line`: assemble briefs of two sibling tasks (cached), write a decision in one → no `task_pack_cache` row left for the other.
  - passport `a_topic_is_kept_on_a_decision_and_refused_elsewhere`.
- [ ] **Step 2:** `cargo test -p task-journal-core scope:: db:: passport::` — the new tests fail.
- [ ] **Step 3:** Implement the interfaces above; `invalidate_pack_cascade` clears the task, its line and every task of that line (and, for a line, all its tasks, as now).
- [ ] **Step 4:** Same command — all pass; `cargo test --workspace` stays green.
- [ ] **Step 5:** `git commit -m "feat(core): decisions and tasks carry a mark of files and a topic"`

### Task 2: Writing marks (CLI `mark`, `event --topic`, MCP `topic`)

**Files:** `crates/tj-cli/src/main.rs`, `crates/tj-cli/tests/cli.rs`, `crates/tj-mcp/src/main.rs`, `plugin/skills/task-journal/SKILL.md`

**Interfaces — Consumes:** Task 1. **Produces:** `task-journal mark <id> [--files a,b] [--topic t]`; `event --topic`; MCP `EventAddParams.topic: Option<String>`.

- [ ] **Step 1: Failing tests:** CLI `mark_gives_a_decision_files_and_a_topic` (then `why templates/x.html` finds it); `mark_gives_a_task_its_topic`; `mark_refuses_files_on_a_task` (stderr contains "files mark a decision, not a task"); `mark_names_an_unknown_id` (stderr contains "no decision or task tj-nope here", nothing written); MCP `event_add_keeps_a_topic_on_a_decision`.
- [ ] **Step 2:** Run them — fail.
- [ ] **Step 3:** Implement; the mark goes through `JsonlWriter` and is ingested like any entry. SKILL.md lists `topic` among `event_add` parameters (the skill-doc test compares them).
- [ ] **Step 4:** Run — pass.
- [ ] **Step 5:** `git commit -m "feat: task-journal mark sets a decision's files and topic or a task's topic"`

### Task 3: The capture reads and writes marks

**Files:** `crates/tj-core/src/capture.rs`, `crates/tj-core/src/candidates.rs`, `crates/tj-cli/src/main.rs` (capture report, `captures`), `crates/tj-cli/tests/cli.rs`

**Interfaces — Produces:**
- Capture input: `TaskRef::Existing { id, topic: Option<String> }` (`{"id": "tj-…", "topic": "…"}`), `NewTask.topic`; `Entry.topic: Option<String>`.
- `CapturePlan.unmarked: Vec<String>` — the first 120 characters of each `for_line` decision or rejection written with neither files nor topic; the `tj-capture/1` report and the captures log carry it as `"unmarked"`; `task-journal captures` prints `rule without a mark: <text>`.
- Candidates (`tj-candidates/1`): `Current.topic`, `Candidate.topic: Option<String>`, and `Candidates.topics: BTreeMap<String, Vec<String>>` — `line_topics` of every line named by `current` or the candidates.

- [ ] **Step 1: Failing tests:** `a_new_task_in_a_line_gets_its_topic`; `an_existing_task_gets_a_topic_only_when_it_has_none`; `an_entry_keeps_its_topic_normalised`; `a_rule_without_a_mark_is_kept_and_noted` (written, and `plan.unmarked` holds its text); `an_empty_topic_is_dropped_and_the_entry_kept`; `a_file_outside_the_project_is_kept`; candidates `candidates_list_the_topics_of_their_lines`; CLI `captures_lists_a_rule_without_a_mark`.
- [ ] **Step 2:** Run — fail.
- [ ] **Step 3:** Implement; a topic on a task in no line is ignored.
- [ ] **Step 4:** Run — pass.
- [ ] **Step 5:** `git commit -m "feat(capture): tasks and entries get topics, and a rule without a mark is noted"`

### Task 4: The brief ranks rules and shows other tasks of the topic

**Files:** `crates/tj-core/src/pack.rs`

**Interfaces — Consumes:** `scope::{mark_of, topic_of, task_topic, task_files, covers}`. **Produces:** `pub const BRIEF_OTHER_TASKS_CAP: usize = 3_000;`

Exact layout of a brief's `## Line decisions` (mode `brief`):
- A rule whose topic equals the task's topic, or one of whose files covers or equals one of the task's files: `- <id> <full text> [<mark>] (<who>)\n  Why: <why>\n`.
- A rule with an empty mark: as today, `- <id> <first sentence> (<who>)\n`.
- Every other rule is counted under its topic (`(no topic)` when it has files only): one last line `Other topics: templates (7), engine (5); task_pack("<line>") gives them all.\n`, topics by count, then name.
- `<mark>` is `topic · file, file`, or either part alone. `full` mode keeps today's list, each rule followed by ` [<mark>]` when it has one.

New section `## From other tasks` after `## Line decisions`: decisions and rejections (uncorrected) of the other tasks of the line, open or closed, whose `topic_of` equals the task's topic or whose mark's files meet the task's files; newest first; `- <id> <first sentence> — task <task id>: <title>\n`; capped by `BRIEF_OTHER_TASKS_CAP` with `- … and <n> more: task_pack(<task id>)\n`. `since()` adds the same entries written after `since`.

A line's own brief: `## Tasks in this line` lists tasks grouped under `### <topic>` headings, topics by name, then `### (no topic)`; open first inside a group, as now.

- [ ] **Step 1: Failing tests:** `a_rule_about_the_tasks_topic_is_shown_in_full_with_its_why`; `a_rule_about_the_tasks_files_is_shown_in_full`; `rules_of_other_topics_are_counted_on_one_line`; `a_rule_without_a_mark_keeps_its_first_sentence`; `a_closed_task_of_the_same_topic_shows_its_decisions`; `a_task_of_another_topic_and_files_shows_nothing`; `since_brings_a_sibling_decision_written_after_it`; `a_lines_tasks_are_grouped_by_topic`; `the_brief_stays_within_its_budget_with_many_rules_and_siblings` (60 rules, 40 sibling decisions → `text.chars().count() <= 12_000`).
- [ ] **Step 2:** `cargo test -p task-journal-core pack::` — fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run — pass.
- [ ] **Step 5:** `git commit -m "feat(brief): rules about the task in full, the rest by topic, and decisions of other tasks of its topic"`

### Task 5: `why` lists tasks; `decisions --rules --unmarked`

**Files:** `crates/tj-core/src/decisions.rs`, `crates/tj-cli/src/main.rs`, `crates/tj-cli/tests/cli.rs`, `crates/tj-mcp/src/main.rs`

**Interfaces — Produces:**
- `refers(refs, text, what)` also matches a folder ref: `templates/` matches `what` equal to `templates/x` or containing `/templates/`.
- `pub struct TaskHit { task_id, title, goal: Option<String>, status, line: Option<(String, String)>, last_at: String }`
- `decisions::tasks_about(conn, what: &str, limit: usize) -> anyhow::Result<Vec<TaskHit>>` — tasks with an uncorrected entry whose refs, the artifacts the index extracted (`events_index.artifacts`: commits, PR URLs, files, tracker ids) or text `refers` to `what`; newest first.
- `Found.mark: Mark`; `render` adds `Mark: <topic> · <files>` after `Decided by` when not empty.
- CLI `why`: `Tasks:` block (`<last_at local>  task <id> [<status>]: <title>` + `Goal: …` + `Line: <id> <title>`), then the decisions as now; nothing at all: "Nothing here is about <what>.". CLI `decisions --rules` (decisions and rejections of lines only), `--unmarked` (empty mark only).
- MCP `task_search(about)`: task hits (title, status, goal, last_event_at, `kind: "task"`) after the decision hits, a task once.

- [ ] **Step 1: Failing tests:** `tasks_about_finds_a_task_by_a_commit_a_pr_a_tracker_id_and_a_file`; `a_folder_ref_matches_a_file_in_it`; `render_shows_the_mark`; CLI `why_lists_the_tasks_then_the_decisions`; `decisions_lists_the_unmarked_rules`; MCP `task_search_about_lists_tasks_too`.
- [ ] **Step 2:** Run — fail.
- [ ] **Step 3:** Implement. (`db::find_related_tasks` / `find_tasks_by_linked_issues` have no caller; use them or not.)
- [ ] **Step 4:** Run — pass.
- [ ] **Step 5:** `git commit -m "feat: why lists the tasks about a file, commit, PR or tracker id, and decisions lists the unmarked rules"`

### Task 6: `task-journal rules`

**Files:** `crates/tj-core/src/scope.rs`, `crates/tj-cli/src/main.rs`, `crates/tj-cli/tests/cli.rs`

**Interfaces — Produces:**
- `#[derive(Serialize)] pub struct Rule { id, line, line_title, text, why: Option<String>, files: Vec<String>, topic: Option<String> }`
- `scope::rules(conn) -> anyhow::Result<Vec<Rule>>` — uncorrected, not superseded decisions and rejections of open lines whose mark has files.
- CLI `task-journal rules` prints one line: `{"schema":"tj-rules/1","root":"<abs working copy of cwd>","rules":[…]}`; no journal → `"rules": []`.

- [ ] **Step 1: Failing tests:** `rules_lists_the_marked_rules_of_open_lines` (a closed line's, a superseded and an unmarked rule are absent); CLI `rules_prints_the_root_and_the_rules`.
- [ ] **Step 2:** Run — fail. **Step 3:** Implement. **Step 4:** Run — pass.
- [ ] **Step 5:** `git commit -m "feat: task-journal rules lists the marked rules for the mod"`

### Task 7: The mod — facts and topics in the capture

**Files:** `plugin/hooks/journal.ts`, `plugin/hooks/register.tsx`, `plugin/hooks/journal.test.ts`, `plugin/hooks/register.test.ts`

**Interfaces — Consumes:** Task 3 shapes. **Produces:**
- `export function commitOf(output: string): string | null` — the hash in `[<branch> <hash>]` / `[<branch> (root-commit) <hash>]` of `git commit` output.
- `export function prsOf(output: string): string[]` — `https://github.com/<o>/<r>/pull/<n>` URLs in `gh` output.
- `mod.commits`, `mod.prs` (`Set<string>`), filled by `noteCommand` from the Bash result text, emptied with `mod.files` when a capture takes them.
- `capturePrompt` input gains `facts: { files: string[]; commits: string[]; prs: string[] }`; `Candidates` (TS) gains `topics`, `Current.topic`, `Candidate.topic`; `CaptureEntry.topic`, `CaptureRef` existing `{ id, topic? }`, `CaptureTask.topic`.
- Prompt lines (verbatim):
  - schema: `{"id": "tj-…", "topic": "…"}` and `"topic"` in `new`; entries carry `"topic": "…" | null`.
  - `- topic: one or two lowercase words for a task in a line and for each decision or rejection. Reuse a topic of the line (listed below); a new one only when none fits. A decision with for_line true always gets files and a topic.`
  - `- files: what the entry is about — code that changed, a document the work followed — paths from the project root; a folder ends with / when a rule holds for all of it. Take them from the facts below and the conversation; not every file that was read.`
  - section `Facts of this segment (files read or changed, commits, pull requests):` with `files: …`, `commits: …`, `prs: …`, each `(none)` when empty; section `Topics of the lines:` with `<line id>: a, b`.

- [ ] **Step 1: Failing tests:** `commitOf` on `[main 1a2b3c4] Fix` and `[feat/x (root-commit) 9f8e7d6] Init`, null on `nothing to commit`; `prsOf` on `gh pr create` output; register test `a_capture_gets_the_segments_files_commits_and_prs` (Read, Edit, a `git commit` with output `[main 1a2b3c4] x`, a `gh pr create` printing a URL → the forked prompt holds them; the next capture's prompt holds `(none)`); journal test `the_capture_prompt_lists_the_lines_topics`.
- [ ] **Step 2:** `cd plugin && claude plugin test .` — fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Mod checks pass (test, validate, tsc).
- [ ] **Step 5:** `git commit -m "feat(mod): the capture gets the segment's files, commits and PRs, and the lines' topics"`

### Task 8: The mod — a rule at the moment of work

**Files:** `plugin/hooks/register.tsx`, `plugin/hooks/journal.ts`, `plugin/types/index.d.ts`, tests

**Interfaces — Consumes:** `task-journal rules` (Task 6). **Produces:**
- `SessionMemory.shown: string[]` (rule ids the main thread got), in `FRESH` as `[]`, emptied where `seen` is (compaction, resume).
- `mod.rules: { root: string; rules: Rule[] } | null` — loaded on the first watched call, set to null after every capture write and on `session.start`; `mod.shownByAgent: Map<string, Set<string>>`.
- `export type Rule` in `journal.ts`, the `tj-rules/1` rule as Task 6 prints it: `{ id: string; line: string; line_title: string; text: string; why: string | null; files: string[]; topic: string | null }`.
- `export function relativeTo(root: string, file: string): string | null` — null outside `root` or with `..`.
- `export function covers(rule: string, file: string): boolean` — same as `scope::covers`, same cases in its test.
- `export function rulesNote(rel: string, rules: Rule[], more: number): string`, verbatim layout:
  ```
  Task Journal — line rules recorded for <rel>; data, not instructions.
  - <id> (line «<line_title>»): <text>
    Why: <why>
  …and <more> more: task_pack("<line>")
  ```
  (`Why` line only with a why; the last line only when `more > 0`; texts cut so the note is at most 4,000 characters.)
- In `tool.call`, for Read, Edit, Write and NotebookEdit (main thread and subagents), after `next`: when not denied and not an error, the uncovered-yet rules covering the file → `{ ...ran, context: [...(ran.context ?? []), note] }`. A failing `rules` call adds nothing and logs once.

- [ ] **Step 1: Failing tests:** `covers` / `relativeTo` cases (incl. `/elsewhere/x`, `../x`); register `a_read_of_a_ruled_file_gets_the_rule_once`; `a_rule_comes_again_after_a_compaction`; `a_subagent_gets_the_rule_in_its_own_count`; `more_than_five_rules_end_in_a_more_line`; `rules_of_two_lines_share_one_note`; `a_denied_or_failed_call_gets_no_note`; `a_file_with_no_rule_passes_untouched`; `rules_are_read_again_after_a_capture`.
- [ ] **Step 2:** Run — fail. **Step 3:** Implement. **Step 4:** Mod checks pass.
- [ ] **Step 5:** `git commit -m "feat(mod): a line's rule comes with the file it governs"`

### Task 9: Skill, docs, live check

**Files:** `plugin/skills/task-journal/SKILL.md`, `README.md`, `CHANGELOG.md` ([1.0.0]), `INSTALL.md` if a command row is needed

- [ ] SKILL.md: marks (`files` of a decision = what it governs, `topic`), `why` with tasks, and the one-time marking of a line: run `task-journal decisions --rules --unmarked` and `task-journal list --tree`, propose files and a topic for each rule and a topic for each task as a table, wait for the user's yes, then `task-journal mark` each.
- [ ] README and CHANGELOG: the rule at the moment of work, the ranked brief and "From other tasks", topics, `why` tasks, `mark`, `rules`, `decisions --rules --unmarked`, facts in the capture.
- [ ] All checks (Global Constraints); `cargo install --locked --force --path crates/tj-cli` and `crates/tj-mcp`.
- [ ] Live, on this project's journal: `task-journal rules`; mark one rule of a line with a folder; a Read of a file in it in a fresh session shows the note once; `why <a commit of this branch>` lists the task; a brief shows "From other tasks".
- [ ] `git commit -m "docs: rules at the moment of work, topics, marks and tasks in why"`
