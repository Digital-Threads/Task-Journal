# Task Journal 1.0, part 1: small fixes — implementation plan

> For agentic workers: executed natively in the session that wrote it; steps use checkboxes.

**Goal:** the seven changes of the spec, in branch `feat/0.33-lines-mod-only`, each started from a failing test.

**Spec:** `docs/superpowers/specs/2026-12-13-task-journal-1.0-small-fixes-design.md`

## Global constraints

- Commits: one line, English, no trailers, the repo's local identity.
- The journal stays append-only; no existing line is rewritten.
- Rust: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Mod: `cd plugin && claude plugin test .`, `claude plugin validate .`, `bunx -p typescript@5 tsc -p .`.

## Review focus

- A secret pattern that eats ordinary text (ids, hashes, Russian words after `password:`).
- `brief --since` with a time in another format than the journal's (`…Z`, millis).
- `why` with a bare file name, a short commit hash, `#71` and a PR URL.
- A brief cached yesterday shown today with yesterday's age.
- A capture reply with no JSON that holds a secret: the failure reason must not store it.

## Tasks

### 1. Secrets (`crates/tj-core/src/redact.rs`)
- [ ] Tests: `known_tokens_are_redacted`, `a_password_in_a_url_keeps_the_user`, `named_values_are_redacted_and_ordinary_text_is_not`, `a_pem_private_key_is_redacted`, `storage_writes_redacted_lines`, CLI `export_redacts_and_hides_the_home_dir`, CLI `a_failed_capture_reason_is_redacted`.
- [ ] `pub fn text(s: &str) -> Cow<str>`, `pub fn event(e: &Event) -> Event` (every string, refs untouched by the patterns), `pub fn for_export(e: &mut Event, home: Option<&str>)`.
- [ ] `JsonlWriter::{append, append_all, append_unless}` serialize `redact::event(e)`.
- [ ] Export md/json/html maps events through `for_export`; capture `--failed` stores `redact::text`.

### 2. Quote
- [ ] Tests: passport `quote_needs_decided_by_user`, `a_long_quote_is_cut_to_300_chars`, `quote_round_trips_through_meta`; capture `a_capture_keeps_the_users_quote`; brief `brief_shows_the_users_quote`; MCP `event_add_takes_a_quote`.
- [ ] `Passport.quote: Option<String>`; `write` cuts at 300 chars with `…`; `check` refuses a quote unless decided_by is user.
- [ ] Capture `Entry.quote`; MCP `EventAddParams.quote`; CLI `event --quote`; prompt line in `plugin/hooks/journal.ts`.

### 3. Decisions read back (`crates/tj-core/src/decisions.rs`)
- [ ] Tests: `about_matches_paths_hashes_and_prs`, `about_matches_text_of_four_chars_or_more`, `made_filters_by_who_and_since`, `superseded_ones_say_what_replaced_them`; CLI `why_lists_decisions_about_a_file`, `decisions_by_agent_since_a_date`; MCP `task_search_about_lists_decisions`.
- [ ] `pub struct Found`, `pub fn about(conn, what, limit)`, `pub fn made(conn, by, since, limit)`, `pub fn render(&Found) -> String`, `pub fn refers(refs, text, what) -> bool`.
- [ ] CLI `why <what> [--limit]`, `decisions [--by] [--since] [--all-projects] [--limit]`; MCP `TaskSearchParams.about`.

### 4. Checkpoint with its date
- [ ] Tests: `age_reads_today_yesterday_and_days`, `where_we_are_says_when_it_was_recorded`, `a_brief_cached_on_another_day_is_rendered_again`.
- [ ] `render_where_we_are` adds `Recorded <date>, <age>.`; cache `format` = `<version>+<local date>`.
- [ ] Capture prompt: a checkpoint for every task with entries.

### 5. Brief since
- [ ] Tests: core `since_lists_only_newer_entries`, `since_with_nothing_new_is_one_line`; CLI `brief_since`; mod `a_task_seen_this_session_gets_only_what_is_new`, `compaction_and_resume_bring_the_full_brief_back`.
- [ ] `pack::since(conn, task_id, since) -> String`; CLI `brief --since`; mod `SessionMemory.seen`.

### 6. Failure reason with the reply's start
- [ ] Mod tests updated: the reason ends with `: "<first 200 chars>"`.

### 7. Docs and release
- [ ] CHANGELOG [1.0.0], README commands, INSTALL, skill (`about`, `quote`); reinstall CLI and MCP; live check; whole-branch review by a fresh reviewer.
