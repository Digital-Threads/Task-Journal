# Task Journal 0.33 — план реализации

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** журнал сам записывает важное (решения, проблемы, повороты) по задачам и линиям, агент получает сводку при привязке к задаче; внутри Claude Code всё делает мод, всё лишнее убрано.

**Architecture:** существующий Rust-код переделывается на месте. Мод (`plugin/hooks/*.ts(x)`) замечает моменты, запускает разбор (`$.model.fork`) и выбор задачи, вызывает CLI. Ядро (`tj-core`) проверяет и пишет разбор, подбирает кандидатов, собирает сводку. Новые записи — в `<data_dir>/v2/`, старые — архив.

**Tech Stack:** Rust 2021 (rusqlite + FTS5, clap, rmcp, serde_json), TypeScript-мод Claude Code 2.1.346 (`claude plugin test`, `claude plugin validate`).

**Spec:** `docs/superpowers/specs/2026-12-12-task-journal-lines-design.md` — читать целиком перед любой задачей. Карта кода на момент начала: `/tmp/claude-1000/s/109892356338/scratchpad/code-map.md` (если файла нет — искать по коду; номера строк из карты сдвигаются по мере удалений).

## Global Constraints

- Коммиты: обычный `git commit -m "<одна строка по-английски>"` с локальной личностью репозитория. Без трейлеров (`Co-authored-by`, `Claude-Session` и любых других), без `-c user.*`. Никакого `git push`, PR, тегов.
- Ветка `feat/0.33-lines-mod-only`. Не трогать `main`.
- Каждая задача заканчивается зелёными: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`; если задача трогает `plugin/` — ещё `claude plugin test plugin` и `claude plugin validate plugin`.
- Мод не меняет вызовы инструментов (`tool.call` передаёт `e` как есть).
- Системный промпт от мода одинаков на всю сессию; всё меняющееся — в `context` запроса (`prompt.submit`).
- Никаких сообщений пользователю от мода о записи (ни тостов, ни напоминаний). Ошибки — только `$.ui.log`.
- Новые записи: `<data_dir>/v2/events/<hash>.jsonl` и `<data_dir>/v2/state/<hash>.sqlite`. Старое `<data_dir>/events|state|…` новая версия только читает (архив).
- `schema_version` событий `"2.0"`; вывод `state` — `tj-state/2`; `candidates` — `tj-candidates/1`; `capture` — `tj-capture/1`.
- Сводка: режим `brief` — не больше 12 000 символов; `full` — не больше 32 KiB.
- Разбор: не чаще раза в 3 собственных запроса пользователя, кроме коммита/PR/починки и сжатия; без параметра `effort`.
- Выбор задачи на первом запросе: `haiku`, ожидание не больше 3 секунд.
- Хвост сессии: отрывок не больше 60 000 символов; хвост старше 7 дней забывается.
- Кандидатов не больше 8; последних записей текущей задачи — 20; в сводке целиком — последние 15.
- Минимальная версия Claude Code для мода — 2.1.346 (`engines["claude-code"]: ">=2.1.346"`).
- Упоминаний Loom в коде и документации (кроме истории в CHANGELOG) не остаётся.

## Review Focus

1. Две сессии одного проекта пишут разбор одновременно — все записи доходят до JSONL и индекса, ни одна строка не теряется и не рвётся (тест в задаче 12).
2. Модель отвечает на разбор JSON, обёрнутым в текст или в ```json, или обрезанным — мод берёт первый целый объект; если объекта нет, ничего не пишет и отметку не двигает (тест в задаче 19).
3. Одна запись длиннее всего предела сводки — сводка всё равно не длиннее 12 000 символов, запись обрезана с пометкой (тест в задаче 10).
4. Worktree, у которого основной checkout удалён или перемещён (`commondir` ведёт в пустоту), — хеш проекта берётся от самого worktree, без ошибки (тест в задаче 7).
5. Русский текст: повтор с другими пробелами и регистром (`"Решили  взять X"` и `"решили взять x"`) отбрасывается; `search` и `search --archive` находят русское слово (тесты в задачах 12 и 14).

---

## Фаза A. Зависимости и вырезание

### Task 1: Обновить уязвимые зависимости

**Files:**
- Modify: `Cargo.toml`, `crates/*/Cargo.toml`, `Cargo.lock`
- Modify: `crates/tj-mcp/src/main.rs` (под новый API rmcp), `crates/tj-mcp/tests/*.rs`

**Interfaces:**
- Produces: rmcp 3.x в рабочем состоянии — все последующие задачи пишут MCP-код уже под него.

- [ ] **Step 1:** `cargo audit` — записать список предупреждений (ожидаются `libsqlite3-sys` RUSTSEC-2026-0459, `rmcp` RUSTSEC-2026-0462, `serde_json` RUSTSEC-2026-0659/0649/0650, `url` RUSTSEC-2026-0592).
- [ ] **Step 2:** Поднять: `rusqlite` до версии, которая тянет `libsqlite3-sys` ≥ 0.39; `rmcp` до последней 3.x (3.13 на 2026-12-12) с теми же возможностями (`server`, `transport-io`, `macros`, `schemars`; у tj-mcp dev — ещё `client`); `serde_json` ≥ 1.0.157; `url` ≥ 2.5.9 (`cargo update -p url`).
- [ ] **Step 3:** Перевести `tj-mcp` на новый API rmcp без изменения поведения: те же 13 инструментов, те же параметры и ответы. Существующие тесты (`crates/tj-mcp/src/main.rs` `mod tests`, `tests/rmcp_roundtrip.rs`, `tests/smoke.rs`) правятся только там, где изменился API, не ожидания.
- [ ] **Step 4:** `cargo audit` — 0 уязвимостей; плюс общие проверки из Global Constraints.
- [ ] **Step 5:** Commit `chore: update rusqlite, rmcp, serde_json and url past published advisories`

### Task 2: Убрать привязку к Loom

**Files:**
- Modify: `crates/tj-mcp/src/main.rs` (блок `LOOM_TASK_ID` в `task_create`, тест `task_create_goal_and_loom_ref_survive_a_state_rebuild`)
- Modify: `crates/tj-cli/src/main.rs` (команда `External`, флаг `pack --external`, тексты «for the Loom host»/«Loom board»)
- Modify: `crates/tj-core/src/db.rs` (`task_id_by_external`, `add_task_external`, их тесты), `crates/tj-core/src/pack.rs` (строки `**External**`/`**Linked**`), комментарии в `artifacts.rs`, `project_hash.rs`, `crates/tj-cli/tests/cli.rs`

- [ ] **Step 1: Failing test** в `crates/tj-mcp/src/main.rs` `mod tests`: `task_create_ignores_loom_task_id` — при `LOOM_TASK_ID=42` в окружении `task_create` создаёт новую задачу, в событии открытия нет `meta.external`, второй вызов с тем же окружением создаёт ещё одну задачу (не возвращает первую).
- [ ] **Step 2:** Запустить — FAIL (сейчас возвращается та же задача).
- [ ] **Step 3:** Удалить перечисленное. `tasks.external` в схеме пока остаётся (уйдёт в задаче 6); писать в него больше некому.
- [ ] **Step 4:** `grep -rni loom crates plugin README.md INSTALL.md` — пусто (история в `CHANGELOG.md` не трогается); тест проходит; общие проверки.
- [ ] **Step 5:** Commit `refactor: drop the Loom binding`

### Task 3: Убрать обычные хуки, классификатор, напоминания и подсовывание решений

**Files:**
- Modify: `plugin/hooks/hooks.json` → ровно `{ "modules": ["./register.tsx"] }`
- Delete: `crates/tj-core/src/{classifier/,noise.rs,reminder.rs,recall.rs,title.rs}`
- Modify: `crates/tj-core/src/{lib.rs,db.rs,pack.rs,paths.rs}` (`is_bookkeeping` и его вызовы, `NOISE_CLEANUP`, `is_noise`, `metrics_dir`), `crates/tj-core/Cargo.toml` (`ureq`, `mockito`)
- Modify: `crates/tj-cli/src/main.rs`: удалить `ClassifyWorker`, `Pending`, `PendingGc`, `CleanupNoise`, `Statusline`, `Nudge`, `RecallHook`, `Recall`, `InstallHooks`, `Stats`, `event --suggested`, `event --origin` и все их помощники; `IngestHook` — оставить скрытым (`#[command(hide = true)]`), принимает любые аргументы (`trailing_var_arg`, `allow_hyphen_values`), читает и выбрасывает stdin, ничего не пишет, код выхода 0. Функцию `remove_task_journal_hooks` перенести в модуль, где её возьмёт задача 15 (не удалять). `crates/tj-cli/Cargo.toml` (`fd-lock`, `mockito`)
- Modify: `crates/tj-cli/tests/cli.rs` — удалить тесты удалённого; `crates/tj-cli/tests/plugin_metadata.rs`
- Modify: `plugin/hooks/register.tsx`, `plugin/hooks/journal.ts` и их тесты: убрать `nudgeText`, счётчики ходов и работы, тост, проверку `TJ_IN_CLASSIFIER`, установку `TJ_PLUGIN_HOOKS`/`TJ_MOD_ACTIVE`, `distill` и всё, что пишет `--suggested` (`distillPrompt`, `parseDistill`, `DISTILL_TYPES`; `transcriptExcerpt` удалить — замена будет в Rust, задача 20); `plugin/.claude-plugin/plugin.json` — убрать `nudge_after_turns`, `distill_on_compact`

- [ ] **Step 1: Failing tests:** в `crates/tj-cli/tests/cli.rs` — `ingest_hook_is_a_silent_no_op`: `task-journal ingest-hook --from-plugin` со stdin `{"hook_event_name":"SessionStart","session_id":"s"}` → код 0, stdout пуст, файлов в `<data_dir>` не появилось. В `crates/tj-cli/tests/plugin_metadata.rs` — `plugin_hooks_register_only_the_mod`: `hooks.json` разбирается в объект с единственным ключом `modules` == `["./register.tsx"]`.
- [ ] **Step 2:** Запустить — оба FAIL.
- [ ] **Step 3:** Удалить перечисленное, чинить сборку до зелёной. `Author::Classifier|Hook`, `Source::Hook|Dream`, `EventStatus::Suggested` пока остаются (уйдут в задаче 6).
- [ ] **Step 4:** Тесты проходят; общие проверки + `claude plugin test plugin`.
- [ ] **Step 5:** Commit `refactor: drop classic hooks, the classifier, nudges and push-recall`

### Task 4: Убрать модули, карту модулей, общую память, эмбеддинги, dream и всё на LLM

**Files:**
- Delete: `crates/tj-core/src/{modules.rs,chronicle.rs,archive.rs,memory.rs,consolidate.rs,frontmatter.rs,embed.rs,dream/,finalize.rs,llm.rs,session/}`
- Modify: `crates/tj-core/src/{lib.rs,db.rs,pack.rs,session_state.rs,paths.rs}` (вызовы `modules::project`/`modules::clear`, функции эмбеддингов `db.rs` ~1520-1740, `**Modules**`, поля `archive`/`modules` в `SessionState`/`ActiveTask`, `memory_db`), `project_hash.rs` (`chronicle_home` переименовать в `pub fn main_checkout(dir: &Path) -> Option<PathBuf>`, не удалять — нужна задаче 7)
- Modify: `crates/tj-core/Cargo.toml`, `crates/tj-cli/Cargo.toml` (признак `embed`, `model2vec-rs`), `.github/workflows/ci.yml` (задания `--no-default-features`)
- Modify: `crates/tj-cli/src/main.rs`: удалить `Module`, `Embed`, `Ask`, `Remember`, `Preferences`, `Capture`, `Consolidate`, `ExportMemory`, `Dream`, `Complete`, `Backfill`, `Gaps`, `create --modules`, `close --module-note`
- Modify: `crates/tj-mcp/src/main.rs`: удалить `module_list`, `module_page`, `module_save`, `module_link`, `module_backfill_candidates`, `memory_note`, параметры `modules`/`module_notes`/`module` у `task_create`/`task_close`/`task_search`, строку про модули в `MCP_INSTRUCTIONS`
- Delete: `crates/tj-cli/tests/dream.rs`; тесты удалённого в `cli.rs`, `tj-mcp`, модулях ядра; `plugin/commands/map.md`; `REFRESH_TOOLS` в `journal.ts` сводится к `WRITE_TOOLS`; поле `modules` в `ActiveTask` мода и `[mods]` в полосе

- [ ] **Step 1: Failing test** в `crates/tj-core/src/session_state.rs`: `state_json_has_no_chronicle_fields` — сериализованное состояние сессии не содержит ключей `archive` и `modules`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Удалить, чинить сборку. `EventType::Module` пока остаётся (задача 6).
- [ ] **Step 4:** Общие проверки + `claude plugin test plugin`.
- [ ] **Step 5:** Commit `refactor: drop modules, global memory, embeddings, dream and LLM helpers`

### Task 5: Убрать оценки полноты и команды для чтения человеком

**Files:**
- Delete: `crates/tj-core/src/completeness.rs`, `crates/tj-cli/src/tui/`
- Modify: `crates/tj-core/src/{lib.rs,pack.rs,db.rs}` (раздел полноты, строка «honesty score», `pending_count`, `stale_tasks`, `reclassify_task_artifacts`), `Cargo.toml`-ы (`ratatui`, `crossterm`)
- Modify: `crates/tj-cli/src/main.rs`: удалить `Check`, `Stale`, `Ui`, `Rejected`, `ExportPr`, `Reclassify`, `Goal`, `ArtifactAdd`; предупреждение о полноте в `close`
- Modify: `crates/tj-mcp/src/main.rs`: удалить `task_check`, `artifact_add`, `completeness_gaps` в ответе `task_close`
- Modify: `plugin/commands/` — удалить папку целиком; `plugin/agents/task-journal-distiller.md` — удалить; `plugin/skills/rejected/` — удалить; `journal.ts` `WRITE_TOOLS` = `task_create`, `event_add`, `task_close`
- Modify: тесты удалённого; `crates/tj-core/tests/golden_pack.rs` — ожидания без раздела полноты

- [ ] **Step 1: Failing test** в `crates/tj-core/src/pack.rs`: `pack_has_no_completeness_tail` — у задачи с решением без подтверждения сводка не содержит `Completeness` и `honesty score`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Удалить, чинить сборку.
- [ ] **Step 4:** Общие проверки + `claude plugin test plugin` + `claude plugin validate plugin`.
- [ ] **Step 5:** Commit `refactor: drop completeness scores and human-facing commands`

## Фаза B. Новое ядро

### Task 6: Хранилище v2, новая схема базы и модель записей

**Files:**
- Modify: `crates/tj-core/src/paths.rs`, `crates/tj-core/src/db.rs` (миграции, `upsert_task_from_event`, `index_event`, `replay`, отметки), `crates/tj-core/src/event.rs`, `crates/tj-core/src/lib.rs`, вызывающие места в `tj-cli`, `tj-mcp`
- Test: `crates/tj-core/src/{paths.rs,db.rs,event.rs}` (`#[cfg(test)]`), `crates/tj-core/tests/round_trip.rs`

**Interfaces:**
- Produces:
  - `paths::store_dir() -> anyhow::Result<PathBuf>` = `data_dir()/v2`; `paths::events_dir()`/`state_dir()` — внутри `store_dir()`; `paths::legacy_dir() -> anyhow::Result<PathBuf>` = `data_dir()` (там лежат старые `events/`, `state/`, …).
  - `EventType`: `Open, Finding, Evidence, Decision, Rejection, Constraint, Correction, Checkpoint, Reopen, Supersede, Close, Redirect, Rename, Amend` (без `Hypothesis`, `Module`); `Author`: `User, Agent`; `Source`: `Chat, Cli, Capture`; `EventStatus` и поле `Event.status` удалены; `Refs { commits, files, events, prs: Vec<String> }` (`#[serde(default)]`); `SCHEMA_VERSION = "2.0"`.
  - Схема: одна миграция `v001` — `tasks(task_id PK, title, status, project_hash, opened_at, closed_at, last_event_at, goal, outcome, outcome_tag, parent_id, kind TEXT NOT NULL DEFAULT 'task')` + индексы по проекту и родителю; `events_index(event_id PK, task_id, type, timestamp, confidence, artifacts, session_id, corrected_by, author)` + индексы (задача+время, сессия+время); `decisions(decision_id PK, task_id, text, status, superseded_by, alternatives)`; `evidence(...)` как сейчас; `task_pack_cache` как сейчас; `search_fts` как сейчас; `index_state(project_hash PK, last_indexed_event_id, updated_at)` — единственная отметка прогресса. Таблиц `dream_state`, `embeddings`, `modules`, `task_modules`, `module_notes`, `projection_state*` нет; колонок `external`, `memory_tier`, `bookkeeping`, `status` в `events_index` нет.

- [ ] **Step 1: Failing tests:** `store_dir_is_v2_under_data_dir` (при `TASK_JOURNAL_DATA_DIR=/x` → `/x/v2`, `events_dir` → `/x/v2/events`); `fresh_db_has_only_the_new_tables` (список `sqlite_master` после `db::open` на пустом файле равен ожидаемому набору); `event_round_trips_with_prs_and_checkpoint` (событие `Checkpoint` с `refs.prs = ["https://github.com/o/r/pull/1"]` и `schema_version "2.0"` сериализуется и читается обратно); `old_schema_line_is_skipped` (строка JSONL с `"type":"module"` пропускается при `replay` с предупреждением, остальные индексируются).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать. Старые миграции v001–v014 удалить из кода. `upsert_task_from_event` читает `meta.kind` (`"line"` → `kind='line'`, иначе `'task'`).
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: v2 store with a fresh schema and the 2.0 event model`

### Task 7: Worktree пишет в журнал основного checkout

**Files:**
- Modify: `crates/tj-core/src/project_hash.rs`

**Interfaces:**
- Consumes: `project_hash::main_checkout(dir: &Path) -> Option<PathBuf>` (задача 4).
- Produces: `project_root(start)` возвращает корень основного checkout для связанного worktree; `from_path` — его хеш.

- [ ] **Step 1: Failing tests:** `linked_worktree_hashes_like_its_main_checkout` (в tempdir: `git init main`, коммит, `git worktree add ../wt` → `from_path(wt) == from_path(main)`); `worktree_with_missing_main_checkout_keeps_its_own_hash` (после переименования папки `main` → `from_path(wt)` не ошибка и равен хешу от `wt`); `nested_repo_is_its_own_project` (`git init outer`, внутри `git init outer/inner` → хеши разные); `task_journal_marker_still_splits` (папка `.task-journal/` внутри → свой хеш).
- [ ] **Step 2:** FAIL (первый).
- [ ] **Step 3:** Реализовать в `project_root`.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: a worktree shares its main checkout's journal`

### Task 8: Линии и состояние сессии tj-state/2

**Files:**
- Create: `crates/tj-core/src/lines.rs`
- Modify: `crates/tj-core/src/{db.rs,session_state.rs,lib.rs}`, `crates/tj-cli/src/main.rs` (`create`, `list --tree`, `state`), `crates/tj-mcp/src/main.rs` (`task_create`)

**Interfaces:**
- Produces:
  - `pub enum TaskKind { Task, Line }` (`db.rs`), `db::task_kind(conn, task_id) -> anyhow::Result<Option<TaskKind>>`.
  - `lines::check_line(conn, line_id: &str) -> anyhow::Result<()>` — ошибка, если задачи нет, она не `Line` или закрыта.
  - `lines::line_of(conn, task_id) -> anyhow::Result<Option<(String, String)>>` — id и название линии задачи.
  - `db::set_task_parent(conn, task_id, parent_id: Option<&str>) -> anyhow::Result<()>` — пишет `tasks.parent_id` и сбрасывает кэш сводки старой и новой линии; вызывается из `index_event` для `amend` с `meta.parent_id` (`null` — вывести из линии).
  - `db::active_task_for_session` пропускает `kind='line'` и больше не фильтрует по автору.
  - `state` печатает `{"schema":"tj-state/2","project":"<hash>","session_id":S|null,"open_tasks":N,"active":{"task_id","title","goal"|null,"line":{"task_id","title"}|null,"counts":{type:n},"recent":[{"type","text"}]}|null}`.
  - CLI: `create --kind task|line` (по умолчанию `task`), `create --line <id>` вместо `--parent`. MCP `task_create`: параметр `line` вместо `parent`, новый `kind` (`"task"`/`"line"`).

- [ ] **Step 1: Failing tests** (`lines.rs`, `db.rs`, `cli.rs`, tj-mcp): `task_joins_a_line_at_open`; `only_a_line_can_be_a_parent` (`create --line <обычная задача>` → ошибка); `a_line_has_no_parent` (`create --kind line --line X` → ошибка); `amend_moves_a_task_to_another_line_and_clears_both_caches` (сводка старой и новой линии пересобирается: `task_pack_cache` пуст для обеих); `amend_with_null_parent_leaves_the_line`; `a_line_is_never_the_session_task` (последняя запись сессии — в линии → `active` указывает на задачу, где была предыдущая запись сессии); `state_v2_names_the_line` (вывод `state` разбирается, `schema == "tj-state/2"`, `active.line.task_id` — id линии, есть `project`).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать. `list --tree` показывает линии, под ними их задачи, затем отдельные задачи.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: lines above tasks`

### Task 9: Паспорт решения

**Files:**
- Create: `crates/tj-core/src/passport.rs`
- Modify: `crates/tj-core/src/{lib.rs,db.rs}` (`decisions.alternatives` из паспорта), `crates/tj-mcp/src/main.rs` (`event_add`)

**Interfaces:**
- Produces:
  - `pub enum DecidedBy { User, Agent, Together }` (serde `lowercase`).
  - `pub struct Alternative { option: String, chosen: bool, rationale: String }`.
  - `pub struct SourcePlace { session_id: String, transcript: String, from: String, to: String }`.
  - `pub struct Passport { why: Option<String>, decided_by: Option<DecidedBy>, alternatives: Vec<Alternative>, grew_from: Option<String>, source: Option<SourcePlace> }`.
  - `passport::write(meta: &mut serde_json::Value, p: &Passport)` — ключи `meta.why`, `meta.decided_by`, `meta.alternatives`, `meta.grew_from`, `meta.source`; `passport::read(meta: &serde_json::Value) -> Passport`.
  - `passport::check(kind: EventType, p: &Passport, strict: bool) -> Result<(), String>` — для `Decision`/`Rejection`: `why` и `decided_by` обязательны всегда; при `strict` (разбор) ещё `grew_from` и `source`; `alternatives` допустимы только у `Decision`. Для прочих типов — `Ok`.
  - MCP `event_add`: новые параметры `why`, `decided_by`, `grew_from`, `files`, `commits`, `prs`, `supersedes`; `alternatives` в формате `{option, chosen, rationale}`; вызывает `check(..., strict=false)` и при ошибке возвращает её текст без записи.

- [ ] **Step 1: Failing tests:** `decision_without_why_is_refused`; `rejection_with_alternatives_is_refused`; `strict_check_needs_grew_from_and_source`; `passport_round_trips_through_meta`; в tj-mcp `event_add_stores_the_passport` (после вызова в JSONL у события есть `meta.why`, `meta.decided_by`, `refs.prs`, `supersedes`).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: provenance passport on decisions`

### Task 10: Сводка для агента

**Files:**
- Modify: `crates/tj-core/src/pack.rs`, `crates/tj-core/tests/golden_pack.rs`, `crates/tj-cli/src/main.rs` (`brief`, `pack` — синоним), `crates/tj-mcp/src/main.rs` (`task_pack`: `mode` = `"brief"` по умолчанию или `"full"`; старое значение `"compact"` принимается как `"brief"`)

**Interfaces:**
- Consumes: `lines::line_of`, `passport::read`, `db::children_of`.
- Produces: `PackMode::{Brief, Full}`; `pack::BRIEF_BUDGET: usize = 12_000` (символы), `pack::FULL_BUDGET: usize = 32 * 1024` (байты); `pack::assemble(conn, task_id, mode) -> anyhow::Result<TaskPack>` с разделами строго в таком порядке и с такими заголовками:
  1. `# <title>  [status: <status>]`, затем `**Goal**: <goal|(not set)>`, `**Line**: <id> — <title>` (если есть), `**Outcome** [<tag>]: <outcome>` (если закрыта)
  2. `## Where we are` — текст последнего `checkpoint` и строка `Next: <meta.next>`; раздела нет, если `checkpoint` не было
  3. `## Line decisions` — действующие решения линии (не заменённые, не исправленные): `- <id> <text> (<decided_by>)`; раздела нет без линии или решений
  4. `## History` — записи задачи по времени, кроме `open`/`amend`; последние 15 — целиком: `### <timestamp> <type> <id>`, текст, затем строки паспорта, какие есть: `Why:`, `Decided by:`, `Rejected:` (по одной на альтернативу), `Grew from:`, `Refs:` (коммиты, PR, файлы), `Replaces:`, `Source:` (`<session_id> <from>–<to>`); более старые — `- <timestamp> <type> <id>: <первые 120 символов>`
  5. `## Tasks in this line` — только у линии: `- [<status>] <id> — <title>`
  6. `## More` — одна строка: `task_pack(task_id, mode="full") for everything; task_search(query) to find other tasks.`
- Превышение предела: сначала полные записи History переводятся в однострочные, начиная со старых; затем удаляются самые старые однострочные; если всё ещё больше — запись обрезается с `_(truncated)_`. `metadata.truncated` = было ли сжатие.

- [ ] **Step 1: Failing tests:** `brief_sections_come_in_order` (задача с линией, решением линии, тремя записями и `checkpoint` → заголовки в порядке 1–6 без пятого); `brief_shows_the_latest_checkpoint_only`; `brief_shows_live_line_decisions_only` (заменённое `supersede` решение линии не показано); `brief_keeps_the_last_15_in_full` (20 записей → 15 блоков `###`, 5 однострочных); `brief_never_exceeds_the_budget_even_with_one_huge_entry` (одна запись 50 000 символов → `text.chars().count() <= 12_000`, есть `_(truncated)_`); `full_mode_lists_everything_in_full`; `line_brief_lists_its_tasks`; golden-тесты обновить под новый формат.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Переписать `assemble`. Кэш `task_pack_cache` остаётся; сброс — как сейчас плюс задача 8.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: the brief agents get when they attach to a task`

### Task 11: Кандидаты для привязки

**Files:**
- Create: `crates/tj-core/src/candidates.rs`
- Modify: `crates/tj-core/src/lib.rs`, `crates/tj-cli/src/main.rs` (команда `candidates`), `crates/tj-cli/tests/cli.rs`

**Interfaces:**
- Produces:
  - `pub struct Signs { prompt: Option<String>, cwd: Option<String>, branch: Option<String>, files: Vec<String> }` (serde, все поля необязательны).
  - `pub struct Candidate { task_id, title, goal: Option<String>, kind: TaskKind, line: Option<String>, last_event_at: String }`.
  - `pub struct Current { task_id, title, goal: Option<String>, line: Option<String>, recent: Vec<RecentEntry> }` (`RecentEntry { event_id, type, text }`, последние 20 по времени).
  - `pub fn candidates(conn, project_hash: &str, session_id: Option<&str>, prefer: Option<&str>, signs: &Signs) -> anyhow::Result<Candidates>`; `Candidates { schema: "tj-candidates/1", current: Option<Current>, candidates: Vec<Candidate> }` — до 8 открытых задач и линий, кроме текущей, по убыванию совпадения: ветка называет id задачи или содержит слова её названия; слова `prompt` в названии и цели; пересечение `files` с файлами из `events_index.artifacts` задачи; недавность. Веса — на выбор исполнителя.
  - CLI: `task-journal candidates [--session S] [--prefer T]`, `Signs` — JSON на stdin (пустой stdin = пустые признаки), вывод — одна строка JSON.

- [ ] **Step 1: Failing tests:** `branch_naming_a_task_ranks_it_first`; `prompt_words_rank_by_title_and_goal` (в т.ч. русские слова); `shared_files_rank_a_task_up`; `at_most_eight_candidates`; `closed_tasks_are_not_candidates`; `current_is_the_session_task_with_its_recent_entries`; `prefer_overrides_the_session_task`; `empty_signs_still_answer` (без git и без признаков — список по недавности); CLI `candidates_reads_signs_from_stdin`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: candidates for attaching a session to a task`

### Task 12: Запись разбора

**Files:**
- Create: `crates/tj-core/src/capture.rs`
- Modify: `crates/tj-core/src/lib.rs`, `crates/tj-cli/src/main.rs` (команда `capture`), `crates/tj-cli/tests/cli.rs`

**Interfaces:**
- Consumes: `passport::{Passport, check, write}`, `lines::check_line`, `session_state` (tj-state/2).
- Produces:
  - Входной JSON — ровно формат из спеки («Что делает разбор», шаг 2): `CaptureInput { tasks: Vec<Group> }`, `Group { task: TaskRef, entries: Vec<Entry>, checkpoint: Option<Checkpoint>, close: Option<Close> }`, `TaskRef = Existing { id } | New { title, goal, line: Option<LineRef> }`, `LineRef = Existing { id } | New { title, goal }`, `Entry { type, text, why, decided_by, alternatives, grew_from, files, commits, prs, supersedes, for_line }`, `Checkpoint { now, next }`, `Close { outcome }`.
  - `pub struct CaptureContext { project_hash, session_id, transcript, from, to }`.
  - `pub fn plan(conn, ctx: &CaptureContext, input: &CaptureInput) -> anyhow::Result<CapturePlan>`; `CapturePlan { events: Vec<Event>, dropped: Vec<Dropped { text: String, reason: String }>, current_task: Option<String> }`. Чистая функция: читает базу, ничего не пишет. Порядок событий в группе: открытие новой линии, открытие новой задачи, записи линии (`for_line`), записи задачи, `checkpoint`, `close`. Все события: `author = Agent`, `source = Capture`; паспорт с `source = {session_id, transcript, from, to}`; `meta.session_id` — у всех, кроме записей линии и открытия линии. `checkpoint`: `text = now`, `meta.next = next`. Отбрасывается с причиной: запись, не прошедшая `passport::check(.., strict=true)`; повтор (тот же тип и тот же текст в той же задаче после нормализации: нижний регистр, схлопнутые пробелы, обрезанные края); `for_line` у задачи без линии; ссылка на несуществующую или закрытую задачу — вся группа. `current_task` — задача последней непустой группы.
  - CLI: `task-journal capture --session S --transcript P --from T1 --to T2`, вход — stdin; пишет события через `JsonlWriter` одним заходом под блокировкой, затем `ingest_new_events`; печатает одну строку `{"schema":"tj-capture/1","written":N,"dropped":[{"text","reason"}],"state":<tj-state/2 с --prefer current_task>}`. Пустой `tasks` → `written: 0`, код 0.

- [ ] **Step 1: Failing tests:** `capture_opens_a_task_inside_a_new_line`; `capture_writes_line_decisions_to_the_line`; `line_entries_do_not_bind_the_session` (после разбора `active` — задача, не линия); `incomplete_passport_is_dropped_with_a_reason`; `duplicates_are_dropped_ignoring_case_and_spacing` (`"Решили  взять X"` уже есть → `"решили взять x"` отброшено); `two_groups_switch_the_session_task` (вторая группа — другая задача → `state.active` = вторая); `unknown_task_drops_the_group`; `close_closes_with_the_outcome`; `checkpoint_is_written_last`; CLI `capture_prints_state_v2`; `concurrent_captures_lose_nothing` (два процесса `capture` одновременно на один проект, по 50 записей → после `rebuild-state` 100 записей, все строки JSONL разбираются).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: write a capture from the mod's analysis`

### Task 13: Отрывок переписки для хвоста сессии

**Files:**
- Create: `crates/tj-core/src/transcript.rs`
- Modify: `crates/tj-core/src/lib.rs`, `crates/tj-cli/src/main.rs` (команда `excerpt`)

**Interfaces:**
- Produces: `transcript::excerpt(path: &Path, from: &str, max_chars: usize) -> anyhow::Result<Excerpt>`; `Excerpt { text: String, to: Option<String> }` — строки JSONL переписки Claude Code с `timestamp > from` и `type` `user`/`assistant`, из `message.content` (строка или массив, берутся только части `type: "text"`), в виде `user: …` / `assistant: …` через пустую строку; при превышении — хвост, обрезанный по границе реплики; `to` — время последней взятой реплики. CLI: `task-journal excerpt --transcript P --from T [--max-chars 60000]` → одна строка JSON `{"text","to"}`.

- [ ] **Step 1: Failing tests** (на маленьком JSONL-образце в тесте): `excerpt_takes_only_text_after_from`; `excerpt_skips_tool_results_and_thinking`; `excerpt_keeps_the_tail_within_max_chars`; `missing_transcript_is_an_error`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: transcript excerpt for capturing a session's tail`

### Task 14: Старые данные: архив и поиск по нему

**Files:**
- Create: `crates/tj-core/src/legacy.rs`
- Modify: `crates/tj-core/Cargo.toml` (`tar`, `flate2`), `crates/tj-core/src/lib.rs`, `crates/tj-cli/src/main.rs` (`archive`, `search --archive`), `crates/tj-mcp/src/main.rs` (`task_search.archive`, запасной путь `task_pack`), `crates/tj-core/src/pack.rs` или вызывающие места

**Interfaces:**
- Consumes: `paths::legacy_dir()`.
- Produces:
  - `pub struct LegacyHit { task_id, timestamp, kind: String, text }`.
  - `legacy::search(project_hash, query: &str, limit: usize) -> anyhow::Result<Vec<LegacyHit>>` — подстрока без учёта регистра в тексте строк старого `events/<hash>.jsonl`; если файла нет, но есть архив — внутри последнего `archive-*.tar.gz`.
  - `legacy::task_history(project_hash, task_id) -> anyhow::Result<Option<Vec<LegacyHit>>>` — все строки задачи по времени.
  - `legacy::render_history(task_id, hits) -> String` — `# <task_id> (archive, read-only)` и строки `- <timestamp> <type>: <text>`, не длиннее `BRIEF_BUDGET`.
  - `legacy::create_archive(legacy_root: &Path, out: &Path) -> anyhow::Result<ArchiveReport>` (`ArchiveReport { files: Vec<(PathBuf, u64)> }` — пути относительно корня и размеры), упаковывает `events/`, `state/`, `chronicle/`, `metrics/`, `pending/`, `memory.sqlite` (что есть); `legacy::verify_archive(out, &ArchiveReport) -> anyhow::Result<()>` — открывает архив заново и сверяет список и размеры; `legacy::delete_sources(legacy_root, &ArchiveReport) -> anyhow::Result<()>`.
  - CLI `task-journal archive [--delete]`: пишет `<data_dir>/archive-<YYYY-MM-DD>.tar.gz`, проверяет, печатает число файлов и байт; удаляет исходные только при `--delete` и только после успешной проверки; `v2/` никогда не трогает.
  - MCP `task_search(archive: true)` и CLI `search --archive` → `legacy::search`. `task_pack`/`brief` по id, которого нет в `v2`, → `legacy::task_history` → `render_history`; если и там нет — прежняя ошибка «unknown task».

- [ ] **Step 1: Failing tests:** `archive_then_verify_then_delete` (после `--delete` старых папок нет, архив есть, `v2/` цел); `delete_is_refused_when_verification_fails` (испорченный архив → исходники на месте, ошибка); `archive_without_delete_keeps_sources`; `legacy_search_finds_russian_text` (`"фабрика"` находит `"Фабрика шаблонов"`); `legacy_search_reads_inside_the_archive_after_delete`; tj-mcp `task_pack_of_an_old_id_returns_its_archive_history`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: archive the old journal and keep it searchable`

### Task 15: doctor и migrate-project

**Files:**
- Modify: `crates/tj-cli/src/main.rs` (`doctor`, `migrate-project`), `crates/tj-cli/tests/cli.rs`

**Interfaces:**
- Consumes: `remove_task_journal_hooks` (перенесена в задаче 3), `paths::{store_dir, legacy_dir}`.
- Produces: `doctor` без проверок `claude`/`codex`/`metrics`/классификатора; новые пункты: (а) хуки `task-journal` в `~/.claude/settings.json` и `~/.codex/hooks.json` — `issue` с подсказкой `task-journal doctor --fix`; (б) есть старая папка — `note` «old journal kept as archive; pack it with `task-journal archive`». `doctor --fix` удаляет только такие хуки, сохраняет остальной файл как был (порядок ключей и прочие хуки), перед записью кладёт копию `<file>.bak-<YYYYMMDDHHMMSS>`. `migrate-project` переносит только `v2/events/<old>.jsonl` и `v2/state/<old>.sqlite*`.

- [ ] **Step 1: Failing tests:** `doctor_reports_leftover_hooks` (временный `HOME` с `settings.json`, где есть хук `task-journal ingest-hook` и чужой хук → код 1, в выводе есть `doctor --fix`); `doctor_fix_removes_only_journal_hooks` (чужой хук на месте, `.bak-*` создан); `doctor_notes_the_old_journal`; `migrate_project_moves_v2_files`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: doctor finds and removes hooks left by older versions`

### Task 16: MCP — указания по клиенту и итоговый набор инструментов

**Files:**
- Modify: `crates/tj-mcp/src/main.rs`, `crates/tj-mcp/tests/skill_doc.rs` (если проверяет текст указаний)

**Interfaces:**
- Produces: две константы — `INSTRUCTIONS_WITH_MOD` (Claude Code) и `INSTRUCTIONS_MANUAL` (прочие клиенты); выбор в обработчике `initialize` по `client_info.name` (`"claude-code"` — проверить точное имя на живом Claude Code 2.1.346 и записать в тест). Инструментов ровно пять: `task_search`, `task_pack`, `task_create`, `event_add`, `task_close`. Текст `INSTRUCTIONS_WITH_MOD` (не больше 7 строк):

  ```
  Task Journal records this project's decisions by itself: do not write to it while you work.
  When the user asks why something is the way it is, where a decision came from, or what happened before, read it: task_pack(task_id) for a task, task_search(query) to find one (archive=true for the old journal).
  Write only when the user asks you to: event_add, with why and decided_by for a decision.
  ```

  `INSTRUCTIONS_MANUAL` — нынешний текст `MCP_INSTRUCTIONS` без модулей, с упоминанием `why`/`decided_by` у решений и `line` у `task_create`.

- [ ] **Step 1: Failing tests:** `claude_code_gets_read_only_instructions` (клиент `claude-code` → в указаниях нет `Record as it happens`, есть `do not write to it while you work`); `other_clients_get_manual_instructions` (клиент `codex` → есть `event_add` и `task_create`); `exactly_five_tools` (список инструментов сервера == пять имён).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** Общие проверки.
- [ ] **Step 5:** Commit `feat: the server tells Claude Code to read the journal, not write it`

## Фаза C. Мод

### Task 17: Мод — состояние v2, полоса и неизменный системный промпт

**Files:**
- Modify: `plugin/hooks/journal.ts`, `plugin/hooks/register.tsx`, `plugin/hooks/journal.test.ts`, `plugin/hooks/register.test.ts`
- Create: `plugin/types/index.d.ts`; Modify: `plugin/.claude-plugin/plugin.json` (`"types": "./types/index.d.ts"`, `engines`, `userConfig.capture`)

**Interfaces:**
- Produces (в `journal.ts`):
  - `STATE_SCHEMA = 'tj-state/2'`; `type JournalState = { project: string; open_tasks: number; active: ActiveTask | null }`; `type ActiveTask = { task_id: string; title: string; goal: string | null; line: { task_id: string; title: string } | null; counts: Record<string, number>; recent: JournalEvent[] }`; `parseState(stdout): JournalState | null` (иная схема → `null`).
  - `statusText(state): string | null` → `📓 <task_id> · <title>` и, если есть линия, ` · ↳ <line title>`; без задачи — `null`.
  - `sectionText(session: string): string` — ровно:
    ```
    Task Journal records this project's decisions by itself: do not write to it while you work.
    When the user asks why something is the way it is, where a decision came from, or what happened before, read it with task_pack or task_search.
    Write only when the user asks you to. Pass session_id="<session>" to task_create, event_add and task_close.
    ```
  - Контракт `$.state` в `plugin/types/index.d.ts`: `interface PluginState { 'task-journal': { session: SessionMemory } }`, `SessionMemory = { pinned: string | null; capturedTo: string | null; prompts: number; workDone: boolean; failing: string[]; briefDue: boolean }`; запись всегда с `{ lasts: 'transcript' }`.
  - `userConfig.capture` (boolean, по умолчанию `true`); `engines: { "claude-code": ">=2.1.346" }`.
- `prompt.compose` добавляет раздел `{ id: 'task-journal:session', text: sectionText(id), scope: 'session' }` — от задачи не зависит.

- [ ] **Step 1: Failing tests:** `band names the task and its line` (`📓 tj-abc · Fix refresh · ↳ Template factory` + полоса ниже); `band is empty without a task`; `system prompt is the same before and after the task changes` (два `prompt.compose` до и после смены `active` в ответе `state` → одинаковый текст раздела); `state v1 is refused` (вывод `tj-state/1` → полосы нет, в `$.ui.log` строка о старом CLI); исправить ошибку типов в `register.test.ts` (обработчик `env.set` — удалить вместе с переменными окружения).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** `claude plugin test plugin`; `claude plugin validate --strict plugin` без ошибок и предупреждений.
- [ ] **Step 5:** Commit `feat(mod): state v2, a band with the line, a fixed system prompt`

### Task 18: Мод — привязка на первом запросе и сводка в контексте

**Files:**
- Modify: `plugin/hooks/journal.ts`, `plugin/hooks/register.tsx`, тесты

**Interfaces:**
- Consumes: CLI `candidates`, `state --prefer`, `brief <id>` (задачи 8, 10, 11).
- Produces (в `journal.ts`): типы `Candidate`, `Current`, `Candidates` — зеркало вывода `tj-candidates/1` (задача 11) и `parseCandidates(stdout): Candidates | null`; `pickPrompt(prompt: string, candidates: Candidate[]): string` (просит ответить одним id из списка или `none`); `parsePick(reply: string, candidates: Candidate[]): string | null` (первый id из ответа, который есть в списке; иначе `null`).
- Вызов агентом `task_create` или `task_close` закреплённой задачи снимает `pinned`, как сейчас.
- Поведение в `prompt.submit` (только собственные запросы пользователя: `origin` пуст, `composer`, `bridge`):
  1. Нет `active` и нет `pinned` → `candidates` с `{prompt, cwd, branch}`; пусто → ничего; иначе `$.model.complete({ model: 'haiku', prompt: pickPrompt(...), maxTokens: 50, timeoutMs: 3000 })`; выбран id → `pinned = id`, `briefDue = true`.
  2. `briefDue` (первый запрос сессии с задачей, после смены задачи, после сжатия) → `brief <pinned|active>` и `next({ ...e, context: [...(e.context ?? []), <текст сводки>] })`, `briefDue = false`.
  3. `prompts += 1`.
- `session.start`: если в `$.state` нет памяти сессии — `briefDue = true`. `session.compact`: `briefDue = true`.
- Ветка: `$.vcs` (имя текущей ветки); нет репозитория — без ветки.

- [ ] **Step 1: Failing tests:** `first prompt picks a task and attaches its brief`; `pick waits at most 3 seconds` (модель не отвечает → запрос уходит без сводки за ≤ 3 с по часам `$.clock`); `no candidates means no model call`; `brief rides in the prompt context, not the system prompt`; `brief goes once per task` (второй запрос — без сводки); `brief goes again after a compaction`; `a resumed session keeps its pinned task` (память из `$.state` → без вызова `candidates`).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** `claude plugin test plugin`; `claude plugin validate --strict plugin`.
- [ ] **Step 5:** Commit `feat(mod): attach a new session to its task and hand the agent the brief`

### Task 19: Мод — моменты и разбор

**Files:**
- Modify: `plugin/hooks/journal.ts`, `plugin/hooks/register.tsx`, тесты

**Interfaces:**
- Consumes: CLI `candidates`, `capture` (задачи 11, 12).
- Produces (в `journal.ts`): `isWorkDone(command: string): boolean` (`git commit`, `gh pr create`, `gh pr merge`); `isCheckCommand(command: string): boolean` (тесты и сборка; список — на выбор исполнителя, с `cargo test`, `npm test`, `pytest`, `claude plugin test` среди прочих); `capturePrompt(input: { candidates: Candidates; lastAnswer: string; from: string | null }): string` — просит JSON формата спеки, запись по смыслу, а не дословно, самодостаточный текст, паспорт, пустой `tasks`, если нечего хранить, и коротко; тип `CaptureInput` — зеркало входа `capture` (задача 12); `parseCapture(reply: string): CaptureInput | null` — первый целый JSON-объект из ответа (в т.ч. внутри ```json), с массивом `tasks`; иначе `null`.
- Поведение:
  - `tool.call` (только основной поток): Bash без ошибки и `isWorkDone` → `workDone = true`; `isCheckCommand` упала → нормализованная команда в `failing`; прошла и была в `failing` → убрать, `workDone = true`. Пути из Read/Edit/Write/NotebookEdit копятся в памяти модуля для `files`.
  - `turn.complete` (`agentId` нет, `reason: 'answer'`, `userConfig.capture` включён): если `workDone || prompts >= 3` и разбор не идёт → в фоне: `candidates` (признаки: файлы, ветка, cwd) → `$.model.fork({ prompt: capturePrompt(...) })` без `effort` → `parseCapture` → `capture --session --transcript ($.session.info().transcriptPath) --from (capturedTo ?? время начала сессии) --to (время запуска разбора)` → при успехе `capturedTo = to`, `prompts = 0`, `workDone = false`, файлы очищены; если `state.active` сменилась → `pinned`, `briefDue = true`, полоса обновлена. При любой неудаче — `$.ui.log`, память не меняется.
  - `session.compact` (не `precompute`, основной поток): если было хоть что-то — тот же разбор, ожидание не больше 60 с, затем инструкция сжатия как сейчас (`compactInstruction`).
  - `nothing-to-fork` → разбор пропускается без записи в лог.

- [ ] **Step 1: Failing tests:** `three prompts then a turn end run one capture`; `two prompts do not`; `a commit triggers a capture at the turn end`; `a failing then passing test run triggers a capture`; `subagent turns never capture`; `the last answer goes into the capture prompt`; `capture prompt carries no effort`; `reply wrapped in prose or a json fence is parsed`; `truncated reply writes nothing and keeps the mark`; `empty capture still moves the mark`; `failed CLI keeps the mark`; `a switch to another task attaches the new brief on the next prompt`; `only one capture runs at a time`; `capture off in userConfig means no fork`; `the tool call reaches the server unchanged` (оставить существующий).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** `claude plugin test plugin`; `claude plugin validate --strict plugin`.
- [ ] **Step 5:** Commit `feat(mod): capture decisions at the moments that matter`

### Task 20: Мод — хвост сессии

**Files:**
- Modify: `plugin/hooks/journal.ts`, `plugin/hooks/register.tsx`, `plugin/types/index.d.ts`, тесты

**Interfaces:**
- Consumes: CLI `excerpt` (задача 13), `capture`.
- Produces: `$.store` ключ `task-journal.tails`: `Tail[]`, `Tail = { session: string; transcript: string; from: string | null; project: string; cwd: string; at: number }` (контракт в `types/index.d.ts`).
- Поведение:
  - `session.end` и смена номера сессии (`/clear`, замечается в `current()`): если `prompts > 0 || workDone` → дописать хвост старой сессии (данные из памяти модуля, не из `$.state` новой сессии). Ничего не запускать на `session.end`.
  - После `/clear` — сразу в фоне разобрать этот хвост. На `session.start` — разобрать хвосты, у которых `project` равен `state.project`.
  - Разбор хвоста: `excerpt --transcript --from` → пустой текст → забыть; иначе `$.model.complete({ model: await $.session.model(), prompt: '<conversation>…</conversation>\n\n' + capturePrompt(...), maxTokens: 4096, timeoutMs: 120000 })` → `parseCapture` → `capture --session <хвоста> --transcript --from --to (excerpt.to)` в папке `tail.cwd` → при успехе удалить хвост.
  - Хвост старше 7 дней или с отсутствующим файлом переписки — удалить без разбора.

- [ ] **Step 1: Failing tests:** `session end stores a tail and forks nothing`; `a quiet session leaves no tail`; `clear captures the old session's tail in the background`; `next start in the same project captures stored tails`; `tails of another project wait`; `a week-old tail is dropped`; `a failed tail capture keeps the tail`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Реализовать.
- [ ] **Step 4:** `claude plugin test plugin`; `claude plugin validate --strict plugin`.
- [ ] **Step 5:** Commit `feat(mod): capture what a session left uncaptured`

### Task 21: Навык и документы плагина

**Files:**
- Modify: `plugin/skills/task-journal/SKILL.md`, `crates/tj-mcp/tests/skill_doc.rs`, `README.md`, `INSTALL.md`

- [ ] **Step 1: Failing tests** в `skill_doc.rs`: `skill_teaches_reading_not_writing` (в SKILL.md есть `task_pack` и `task_search`, нет `module`, `chronicle`, `nudge`, `artifact_add`); `skill_documents_real_event_add_params` (переписать: параметры из SKILL.md совпадают с параметрами `event_add` сервера).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Переписать SKILL.md под новую модель: журнал ведётся сам; линии и задачи; когда читать; как записать по просьбе с паспортом. README и INSTALL: убрать разделы про хуки, statusline, модули, память, Loom; добавить линии, разбор, сводку, `archive`, `doctor --fix`, что Codex получает только инструменты.
- [ ] **Step 4:** Общие проверки + `claude plugin validate --strict plugin`.
- [ ] **Step 5:** Commit `docs: the skill, README and INSTALL for 0.33`

## Фаза D. Выпуск

### Task 22: Версия 0.33.0 и CHANGELOG

**Files:**
- Modify: `Cargo.toml` (версия workspace и закрепление `tj-core`), `Cargo.lock`, `plugin/.claude-plugin/plugin.json`, `plugin/package.json`, `.claude-plugin/marketplace.json` (`metadata` и `plugins[0]`), `CHANGELOG.md` (раздел `## [0.33.0] - <дата>`, в него перенести запись 0.32.1 про авторежим; раздел 0.32.1 убрать)

- [ ] **Step 1:** `cargo test -p task-journal-cli --test plugin_metadata` после правки версий — PASS (версии совпадают везде).
- [ ] **Step 2:** CHANGELOG: Added (линии, разбор, сводка, паспорт, archive, doctor --fix), Changed (v2-хранилище, указания сервера, worktree → основной checkout, tj-state/2), Removed (всё из «Что удаляется» спеки), Fixed (авторежим, уязвимые зависимости).
- [ ] **Step 3:** Полный прогон: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`, `cargo audit`, `claude plugin test plugin`, `claude plugin validate --strict plugin`.
- [ ] **Step 4:** Commit `chore: bump version to 0.33.0`

### Task 23: Живая проверка (делает ведущий сессии, не исполнитель)

- [ ] **Step 1:** Собрать и поставить локально в отдельную папку данных: `TASK_JOURNAL_DATA_DIR=<scratchpad>/tj-live cargo install --path crates/tj-cli --root <scratchpad>/bin` и то же для `tj-mcp`; запустить `claude --plugin-dir plugin` с этим `PATH` в `~/www/yevent-app`.
- [ ] **Step 2:** Сессия 1: работа над одним шаблоном (несколько запросов, решение пользователя, коммит) → в журнале задача, линия, решения с паспортом, `checkpoint`.
- [ ] **Step 3:** Сессия 2 (новая): первый запрос про тот же шаблон → привязка к той же задаче без подсказки, сводка в контексте, решения сессии 1 в ней.
- [ ] **Step 4:** В сессии 2 переключиться на другой шаблон → записи идут во вторую задачу; решение линии видно в её сводке.
- [ ] **Step 5:** Выход из сессии посреди обсуждения → при следующем старте хвост разобран.
- [ ] **Step 6:** Записать результат в журнал задачи; при расхождениях — вернуть в соответствующую задачу плана.

Раскатка (установка во все профили, упаковка и удаление старых данных пользователя, правка его глобального `CLAUDE.md`, push, PR, тег) — только с явного согласия пользователя на каждое действие.
