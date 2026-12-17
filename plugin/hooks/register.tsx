// Task Journal mod (Claude Code 2.1.346+). A thin layer over the
// `task-journal` CLI: the Rust core stays the only writer of the journal.
//
// - adds one fixed section to the system prompt: the journal records by
//   itself, the agent reads it on a question and writes only when asked,
//   and passes the session id on the journal's writes. The section is the
//   same for the whole session, so it never costs the prompt cache;
// - asks the compaction summary to keep the active task's id;
// - shows the task and its line in a band above the prompt;
// - on a new session's first prompt, picks the task it is about (a small
//   model chooses among the candidates the CLI lists) and hands the agent the
//   task's brief in the prompt's context, once per task and again after a
//   compaction. The brief never goes into the system prompt;
// - captures the session's decisions by itself: at the end of an answered
//   turn once something happened (a commit or a PR, a fixed check, or three
//   prompts of the user's own), and before a compaction, a fork of the main
//   thread reads the conversation and `task-journal capture` writes what it
//   found. A capture that changes the session's task hands the agent the new
//   task's brief with the next prompt;
// - keeps what a session left uncaptured when it ends (its tail) and captures
//   it later from the transcript: right after a /clear, or when the next
//   session starts in the same project.
//
// It never speaks to the user about a write: no toast, no reminder.

import { update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { SessionMemory } from '../types'
import {
  anchorOf,
  briefContext,
  capturePrompt,
  commitOf,
  compactInstruction,
  covers,
  checkOf,
  hasCheckFailed,
  isOwnPrompt,
  isWorkDone,
  createdTaskOf,
  journalTool,
  normalizeCommand,
  parseCandidates,
  parseCapture,
  parseCaptured,
  parseExcerpt,
  droppedLines,
  noCapture,
  parsePick,
  parseRules,
  parseState,
  pickPrompt,
  prsOf,
  fromRoots,
  isJournalWrite,
  rulesNote,
  sectionText,
  statusText,
  tailOf,
  WRITE_TOOLS,
  type Candidate,
  type CliResult,
  type JournalState,
  type Rule,
} from './journal'
import { cutAt, keep, readExcerpt, startTails, type Cli } from './tails'

// After a failed read (not a missing or old CLI), wait this long before
// trying again, so a broken journal costs one spawn a minute, not one a request.
const RETRY_AFTER_MS = 60_000

// How long the small model has to pick the session's task.
const PICK_TIMEOUT_MS = 3_000

// How many of the user's own prompts make a capture due at a turn end.
const CAPTURE_EVERY = 3

// How long a compaction waits for the capture before it goes on without it.
const COMPACT_WAIT_MS = 60_000

// How long a capture's fork may run: one that hangs would hold the one
// capture slot for the rest of the session.
const CAPTURE_TIMEOUT_MS = 5 * 60_000

// The reason a session end aborts the capture with: the tail it keeps covers
// the segment, so the capture writes nothing and logs nothing.
const SESSION_ENDED = 'session ended'

// How many failing checks the memory keeps, the latest.
const FAILING_KEPT = 20

// What a compaction keeps of its hook's budget for the compaction itself,
// when it waits for a capture another hook started.
const BUDGET_SPARE_MS = 1_000

// How many line rules one note carries; the rest come with the next call.
const NOTE_RULES = 5

// A capture under way, and how to abort its fork.
type Capture = { done: Promise<Outcome>; stop: AbortController }

// How a capture ended: it wrote (the mark moved), it failed (one log line, the
// memory as it was), or there was nothing to do (nothing to fork, or a /clear
// started another session meanwhile).
type Outcome = 'written' | 'failed' | 'none'

// What the mod knows about the session it runs in. A module variable: it
// lives as long as the process, which can outlast the session (a /clear
// ends it with session.end and goes on), so session.end resets it. What must
// outlive a reload or a /resume is kept in `$.state` (SessionMemory) instead.
const mod = {
  hasWarned: false,
  // The directory the session started in. The journal's MCP server keeps
  // the directory it was started in too, so both resolve the same project
  // even after /cd or a worktree move.
  cwd: '',
  state: null as JournalState | null,
  // The project the journal's state last named for this session, kept when a
  // later read fails: the session's tail is stored under it.
  project: null as string | null,
  // Set when a /clear ended a session, or a session nobody sees started: the
  // next read of the state of a session someone sees starts capturing the
  // stored tails.
  isSweepDue: false,
  session: '',
  retryAt: 0,
  // The files the main thread read or changed since the last capture: a sign
  // of which task the work is on.
  files: new Set<string>(),
  // The commits made and the pull requests opened or merged since the last
  // capture, from the output of the commands that made them: facts the
  // capture's model may link its entries to.
  commits: new Set<string>(),
  prs: new Set<string>(),
  // The main thread's last answer. A fork replays the request that produced
  // it, so the answer itself is not in what the fork reads.
  lastAnswer: '',
  // One capture at a time.
  capturing: null as Capture | null,
  // Whether a turn of the main thread is under way: a capture that starts
  // then puts its mark inside that turn.
  isTurnRunning: false,
  // The anchor of the first main-thread turn that started while a capture
  // ran (null when it had no text): it opens the segment after that
  // capture's mark, once the capture is written. Undefined while none started.
  nextAnchor: undefined as string | null | undefined,
  // The user's own prompts and the work moments (a commit, a PR, a fix) the
  // process has seen, as running counts.
  prompts: 0,
  moments: 0,
  // After a failed capture, turn ends wait until `prompts` reaches this, so
  // a failure that lasts costs a fork every few prompts, not every turn.
  pausedUntil: 0,
  // The rules of the project's open lines and every spelling of the root
  // their paths start from, read once from the CLI and again after the
  // journal is written.
  rules: null as Promise<{ roots: string[]; rules: Rule[] }> | null,
  // A failed read of the rules was logged in this session.
  hasRulesFailed: false,
  // The rule ids each subagent got (the main thread's are in SessionMemory).
  shownByAgent: new Map<string, Set<string>>(),
  // Whether the mod's prompt.compose hook ran in this process, and whether a
  // turn of the main thread was answered: an answered turn with no compose
  // means a plugin seated ahead of the mod (an organization's security
  // default) holds the system prompt, and the rules go with a prompt instead.
  hasComposed: false,
  hasAnswered: false,
  // The session the rules went with a prompt to, since the last compaction.
  rulesFor: '',
  // The last compaction a capture read past in the transcript, where the
  // plugin ahead of the mod holds the compaction too: its brief and rules go
  // again once, though a failed capture reads past it again.
  compactedAt: '',
}

// The session's memory in `$.state`, kept with the conversation. A session
// with none (a new one, or one a /clear started) is fresh, and a fresh session
// is due a brief.
const MEMORY = { plugin: 'task-journal', key: 'session' } as const

const FRESH: SessionMemory = {
  pinned: null,
  capturedTo: null,
  prompts: 0,
  workDone: false,
  failing: [],
  briefDue: true,
  anchor: null,
  hasActivity: false,
  seen: {},
  shown: [],
}

async function recall($: EngineInterface): Promise<SessionMemory> {
  const { value } = await $.state.get(MEMORY)

  return { ...FRESH, ...value }
}

// Changes the memory in one compare-and-set step (`update` tries again when
// another write came in between), so concurrent hooks never overwrite each
// other. `change` returns only the fields it means to change and may run more
// than once. Resolves the memory as written.
function remember($: EngineInterface, change: (memory: SessionMemory) => Partial<SessionMemory>): Promise<SessionMemory> {
  return update(
    $,
    MEMORY,
    stored => {
      const memory = { ...FRESH, ...stored }

      return { ...memory, ...change(memory) }
    },
    { lasts: 'transcript' },
  )
}

async function workdir($: EngineInterface): Promise<string> {
  return mod.cwd || (await $.session.cwd())
}

// Runs the CLI in the session's directory, or in `cwd` (a stored tail's).
async function cli($: EngineInterface, argv: string[], stdin?: string, cwd?: string): Promise<CliResult> {
  const dir = cwd ?? (await workdir($))

  let run
  try {
    run = await $.process.run(['task-journal', ...argv], {
      cwd: dir,
      timeoutMs: 30_000,
      ...(stdin === undefined ? {} : { stdin }),
    })
  } catch (err) {
    // A directory that is gone (a removed worktree) fails the spawn just as a
    // missing program does; the CLI is not missing then.
    if (!(await $.fs.exists(dir))) return { kind: 'failed', detail: `${dir} no longer exists` }

    const detail = String(err)

    return /ENOENT|not found|No such file/i.test(detail) ? { kind: 'missing' } : { kind: 'failed', detail }
  }

  if (run.exitCode === 0) return { kind: 'ok', stdout: run.stdout }
  if (/unrecognized subcommand|unexpected argument/i.test(run.stderr)) return { kind: 'old' }

  return { kind: 'failed', detail: run.stderr.trim().split('\n')[0] ?? `exit ${run.exitCode}` }
}

function warnOnce($: EngineInterface, result: CliResult): void {
  if (mod.hasWarned || result.kind === 'ok') return
  mod.hasWarned = true

  const text =
    result.kind === 'missing'
      ? 'the `task-journal` CLI is not on PATH, so the journal mod is off. Install it with `cargo install task-journal-cli task-journal-mcp`.'
      : result.kind === 'old'
        ? 'the installed `task-journal` CLI is older than this plugin (1.0+ needed), so the journal mod is off. Update it with `cargo install task-journal-cli task-journal-mcp --force`.'
        : `reading the journal failed (${result.detail}); the mod will retry in a minute.`
  $.ui.log(text)
}

// Reads the state of the session the engine names now. A missing or old CLI
// is final for the session; any other failure is retried after a pause.
async function refresh($: EngineInterface): Promise<void> {
  const session = await $.session.id()
  const memory = await recall($)
  const prefer = memory.pinned === null ? [] : ['--prefer', memory.pinned]
  const result = await cli($, ['state', '--session', session, ...prefer])
  const state = result.kind === 'ok' ? parseState(result.stdout) : null

  if (state === null) {
    // An answer in another schema (the first version of the state) means an
    // older CLI, so it is warned about like one.
    warnOnce($, result.kind === 'ok' ? { kind: 'old' } : result)
    mod.state = null
    $.ui.invalidate('ui.render')
    if (result.kind === 'failed') {
      mod.retryAt = (await $.clock.now()) + RETRY_AFTER_MS
    } else {
      mod.session = session
    }

    return
  }

  // A session this process has not seen yet but whose memory is not fresh
  // was resumed: other sessions may have moved its task on meanwhile, so the
  // agent gets a fresh brief with the next prompt.
  const isResumed = mod.session !== session && (memory.pinned !== null || memory.capturedTo !== null)
  const isSeenEmpty = Object.keys(memory.seen).length === 0 && memory.shown.length === 0
  if (isResumed && (!memory.briefDue || !isSeenEmpty)) await remember($, () => ({ briefDue: true, seen: {}, shown: [] }))

  mod.session = session
  mod.state = state
  mod.project = state.project

  // The pin follows the task the CLI reports: it moves when the agent starts
  // a task, and is let go once the pinned one is closed.
  const pinned = state.active?.task_id ?? null
  if (memory.pinned !== pinned) await remember($, () => ({ pinned }))
  $.ui.invalidate('ui.render')
}

// Starts capturing the stored tails of `project` in the background, with the
// CLI run in the directory each tail's session ran in.
function sweepTails($: EngineInterface, project: string): void {
  const tailsCli: Cli = {
    run: (argv, stdin, cwd) => cli($, argv, stdin, cwd),
    logFailure: (what, result) => logFailure($, what, result),
    noteFailed: (segment, why, cwd) => noteFailed($, segment, why, cwd),
  }

  startTails($, tailsCli, project)
}

// What the ending session left uncaptured goes to the store, for a later
// session to capture from the transcript. Nothing is kept when no state was
// read this session (the CLI is missing or broken, so the project is unknown).
async function keepTail($: EngineInterface, session: string): Promise<void> {
  if (mod.project === null) return

  const tail = tailOf({
    memory: await recall($),
    session,
    transcript: (await $.session.info()).transcriptPath,
    project: mod.project,
    cwd: await workdir($),
    at: await $.clock.now(),
  })
  if (tail !== null) await keep($, tail)
}

// Whether someone sees the session: a terminal, an app or a phone draws it.
// Nobody does in a plain `claude -p` run or under the Agent SDK, where a
// script talks to Claude: there the mod picks no task, sends no brief,
// captures nothing and leaves the stored tails alone (a run that short would
// end before their capture). Asked each time: an app may attach later.
async function isSeen($: EngineInterface): Promise<boolean> {
  return (await $.session.surfaces()).length > 0
}

// The session id can change under the mod: a /clear starts a new one with
// no session.start, and a resumed session may only take its id after
// session.start ran. Re-read whenever the id moved, or a retry is due.
async function current($: EngineInterface): Promise<JournalState | null> {
  const session = await $.session.id()
  const isRetryDue = mod.state === null && mod.retryAt > 0 && (await $.clock.now()) >= mod.retryAt
  if (mod.session !== session || isRetryDue) {
    mod.retryAt = 0
    await refresh($)
  }

  // The first read of the session a /clear started, or of one nobody saw at
  // its start, once someone does: its project is known now, and the tails
  // left are captured in the background.
  if (mod.isSweepDue && mod.state !== null && (await isSeen($))) {
    mod.isSweepDue = false
    sweepTails($, mod.state.project)
  }

  return mod.state
}

// A failed call is logged, once for a missing or old CLI; never shown to the user.
function logFailure($: EngineInterface, what: string, result: CliResult): void {
  if (result.kind === 'ok') return

  if (result.kind === 'failed') $.ui.log(`${what} failed (${result.detail})`)
  else warnOnce($, result)
}

// A capture that failed before `task-journal capture` could write it: one log
// line, and a note in the record `task-journal captures` lists, with no
// stdin. An older CLI that knows no `--failed` keeps only the log line.
async function noteFailed(
  $: EngineInterface,
  segment: { session: string; from: string; to: string },
  why: string,
  cwd?: string,
): Promise<void> {
  $.ui.log(`${why}`)
  await cli($, ['capture', '--session', segment.session, '--from', segment.from, '--to', segment.to, '--failed', why], undefined, cwd)
}

// Asks the small model for a reply, and gives up after PICK_TIMEOUT_MS: the
// request goes on without a pick rather than wait for the model.
async function ask($: EngineInterface, prompt: string): Promise<string> {
  const stop = new AbortController()
  const timer = $.clock.after(PICK_TIMEOUT_MS, () => stop.abort())

  try {
    const reply = await $.model.complete({ model: 'haiku', prompt, maxTokens: 50 }, { signal: stop.signal })

    return reply.isAnswered ? reply.text : ''
  } finally {
    timer.cancel()
  }
}

// The branch and the working copy's root of the repository `cwd` is in.
async function repoOf($: EngineInterface, cwd: string): Promise<{ branch: string | null; root: string | null }> {
  try {
    const found = await $.vcs.detect({ path: cwd })

    return { branch: found?.branch ?? null, root: found?.root ?? null }
  } catch {
    // No repository, or none the engine can read: the branch is no sign then.
    return { branch: null, root: null }
  }
}

// The task or line a new session's first request is about, if the CLI lists
// candidates and the small model names one of them.
async function pickTask($: EngineInterface, prompt: string, session: string): Promise<Candidate | null> {
  const cwd = await workdir($)
  const { branch } = await repoOf($, cwd)

  const result = await cli($, ['candidates', '--session', session], JSON.stringify({ prompt, cwd, branch, files: [] }))
  logFailure($, 'listing the candidate tasks', result)
  if (result.kind !== 'ok') return null

  const found = parseCandidates(result.stdout)
  if (found === null || found.candidates.length === 0) return null

  const id = parsePick(await ask($, pickPrompt(prompt, found.candidates)), found.candidates)

  return found.candidates.find(c => c.task_id === id) ?? null
}

// The task's brief, or with `since` only what is new in it since then. A CLI
// that cannot give what is new (one older than `--since`) gives the whole
// brief instead: the model gets more than it needs, never nothing.
async function briefOf($: EngineInterface, taskId: string, since?: string): Promise<string | null> {
  if (since !== undefined) {
    const delta = await cli($, ['brief', taskId, '--since', since])
    const text = delta.kind === 'ok' ? delta.stdout.trim() : ''
    if (text !== '') return text
  }

  const result = await cli($, ['brief', taskId])
  logFailure($, 'reading the brief', result)

  const text = result.kind === 'ok' ? result.stdout.trim() : ''

  return text === '' ? null : text
}

// A Bash command's moment: a commit or a PR, a check that failed, or that
// check passing later (a fix, which is work done too). Most commands are
// none of these, and the memory is written only on a change.
async function noteCommand($: EngineInterface, raw: string, isError: boolean, output: string): Promise<void> {
  const command = normalizeCommand(raw)

  // A commit or a pull request is a fact even when a later part of the
  // command failed; another command's output that looks like one is not.
  if (isWorkDone(command)) {
    const commit = commitOf(output)
    if (commit !== null) mod.commits.add(commit)
    for (const pr of prsOf(output)) mod.prs.add(pr)
  }

  // A check is known by its checking part: `cargo test | tail -5` and
  // `cargo test | tail -20` are one check.
  const isDone = !isError && isWorkDone(command)
  const check = checkOf(raw)
  if (!isDone && check === null) return

  // A check whose result is not known (piped to `head`, its summary cut off)
  // neither fails nor is fixed.
  const failed = check === null ? null : hasCheckFailed(raw, isError, output)
  const wasFailing = check !== null && (await recall($)).failing.includes(check)
  const isFixed = failed === false && wasFailing
  const hasFailed = failed === true && !wasFailing
  if (!isDone && !isFixed && !hasFailed) return
  if (!(await isSeen($))) return

  if (isDone || isFixed) mod.moments += 1
  await remember($, m => {
    const others = m.failing.filter(c => c !== check)

    return { failing: hasFailed && check !== null ? [...others, check].slice(-FAILING_KEPT) : others, workDone: m.workDone || isDone || isFixed }
  })
}

// Starts a capture unless one is under way, and answers the one running.
function startCapture($: EngineInterface): Capture {
  if (mod.capturing !== null) return mod.capturing

  const stop = new AbortController()
  const timer = $.clock.after(CAPTURE_TIMEOUT_MS, () => stop.abort())
  mod.nextAnchor = undefined
  const done = capture($, stop.signal)
    .catch((err: unknown): Outcome => {
      $.ui.log(`the capture failed (${String(err)})`)

      return 'failed'
    })
    .then(outcome => {
      // A work moment does not end the pause: only CAPTURE_EVERY more prompts do.
      if (outcome === 'failed') mod.pausedUntil = mod.prompts + CAPTURE_EVERY

      return outcome
    })
    .finally(() => {
      timer.cancel()
      mod.capturing = null
    })
  mod.capturing = { done, stop }

  return mod.capturing
}

// Waits for `work` at most `ms`; resolves whether it finished in time.
function within($: EngineInterface, work: Promise<unknown>, ms: number): Promise<boolean> {
  return new Promise(resolve => {
    const timer = $.clock.after(ms, () => resolve(false))
    void work.then(() => {
      timer.cancel()
      resolve(true)
    })
  })
}

// One capture: the candidate tasks, a fork of the main thread that reads the
// conversation, and the write through `task-journal capture`. The mark, the
// counts and the pin move only once the write went through; a failure leaves
// one log line and the memory as it was, so the next capture covers this
// segment too.
async function capture($: EngineInterface, signal: AbortSignal): Promise<Outcome> {
  // A mark inside a turn (a compaction's): the rest of that turn opens the
  // next segment, and no message marks where.
  const isMidTurn = mod.isTurnRunning
  let to = new Date(await $.clock.now()).toISOString()
  const moments = mod.moments
  const session = await $.session.id()
  const memory = await recall($)
  const from = memory.capturedTo ?? new Date((await $.session.usage()).startedAt).toISOString()

  // Where a plugin ahead of the mod holds the system prompt, it may hold the
  // compaction too, and a fork after one the mod did not see reads only its
  // summary. The segment is read from the transcript then, which keeps every
  // word, up to where it ends.
  let excerpt: { text: string; to: string | null; compacted: string | null } | null = null
  if (isPromptHeld()) {
    const { transcriptPath } = await $.session.info()
    const cut = await cli($, ['excerpt', '--transcript', transcriptPath, '--from', from])
    logFailure($, 'reading the transcript', cut)
    if (cut.kind !== 'ok') return 'failed'

    excerpt = parseExcerpt(cut.stdout)
    if (excerpt === null) {
      $.ui.log('the capture failed (the excerpt came in another shape)')

      return 'failed'
    }

    // The summary replaced what the model read, the brief and the rules with it.
    if (excerpt.compacted !== null && excerpt.compacted !== mod.compactedAt) {
      mod.compactedAt = excerpt.compacted
      mod.rulesFor = ''
      await remember($, () => ({ briefDue: true, seen: {}, shown: [] }))
    }

    if (excerpt.text.trim() === '' || excerpt.to === null) return 'none'
    to = excerpt.to
  }
  const cwd = await workdir($)
  const repo = await repoOf($, cwd)
  const signs = { prompt: null, cwd, branch: repo.branch, files: [...mod.files] }
  const commits = [...mod.commits]
  const prs = [...mod.prs]

  // The candidates are listed under the session's pinned task, as the band and
  // the brief name it.
  const prefer = memory.pinned === null ? [] : ['--prefer', memory.pinned]
  const listed = await cli($, ['candidates', '--session', session, ...prefer], JSON.stringify(signs))
  const segment = { session, from, to }
  if (listed.kind === 'failed') {
    await noteFailed($, segment, `listing the candidate tasks failed (${listed.detail})`)

    return 'failed'
  }
  logFailure($, 'listing the candidate tasks', listed)
  if (listed.kind !== 'ok') return 'failed'

  const candidates = parseCandidates(listed.stdout)
  if (candidates === null) {
    await noteFailed($, segment, 'the capture failed (the candidate tasks came in another schema)')

    return 'failed'
  }

  // Files inside the working copy are given from its root, as entries and the
  // rules name them: the root the CLI names, else the repository's.
  const { roots } = await rulesOf($)
  const bases = roots.length > 0 ? roots : repo.root === null ? [] : [repo.root]
  const files = signs.files.map((file) => fromRoots(bases, file) ?? file)
  const facts = { files, commits, prs }
  const lastAnswer = excerpt === null ? mod.lastAnswer : ''
  const anchor = excerpt === null ? memory.anchor : null
  const prompt = capturePrompt({ candidates, lastAnswer, from: memory.capturedTo, anchor, facts })
  const reply = excerpt === null ? await $.model.fork({ prompt }, { signal }) : await readExcerpt($, excerpt.text, prompt, signal)
  if (signal.reason === SESSION_ENDED) return 'none'
  if (!reply.isAnswered) {
    // Nothing to fork before the first turn and right after a /clear: there
    // is no conversation to read, which is no failure.
    if (reply.reason === 'nothing-to-fork') return 'none'

    await noteFailed($, segment, `the capture got no reply (${reply.reason})`)

    return 'failed'
  }

  const input = parseCapture(reply.text)
  if (input === null) {
    await noteFailed($, segment, noCapture('the capture', reply.text, excerpt === null ? undefined : cutAt(reply)))

    return 'failed'
  }

  const { transcriptPath } = await $.session.info()
  if (signal.reason === SESSION_ENDED) return 'none'
  const argv = ['capture', '--session', session, '--transcript', transcriptPath, '--from', from, '--to', to]
  const written = await cli($, argv, JSON.stringify(input))
  logFailure($, 'writing the capture', written)
  if (written.kind !== 'ok') return 'failed'

  const report = parseCaptured(written.stdout)
  if (report === null) {
    $.ui.log('the capture failed (its report came in another schema)')

    return 'failed'
  }
  // What it wrote may be a line's rule, or replace one.
  if (report.written > 0) mod.rules = null
  for (const line of droppedLines('the capture', report.dropped)) $.ui.log(line)

  // A /clear while the capture ran started another session, whose memory this is not.
  if ((await $.session.id()) !== session) return 'none'

  // The task the capture wrote to last is the session's now. Only a write
  // tells: with none, the CLI names the session's task by its other rules.
  // Only what the capture saw at its start is spent: prompts, work, turns and
  // files that came in while it ran count toward the next one, and the first
  // such turn anchors the next segment.
  const active = report.written > 0 ? report.state.active?.task_id : undefined
  await remember($, m => ({
    capturedTo: to,
    anchor: isMidTurn ? null : (mod.nextAnchor ?? null),
    hasActivity: isMidTurn || mod.nextAnchor !== undefined,
    prompts: Math.max(0, m.prompts - memory.prompts),
    workDone: m.workDone && mod.moments !== moments,
    ...(active !== undefined && active !== m.pinned ? { pinned: active, briefDue: true } : {}),
  }))
  for (const file of signs.files) mod.files.delete(file)
  for (const commit of commits) mod.commits.delete(commit)
  for (const pr of prs) mod.prs.delete(pr)

  // The band follows the task the CLI reads under the pin.
  if (report.written > 0) await refresh($)

  return 'written'
}

// The rules of the project's open lines, read from the CLI once and again only
// after the journal is written, so a file read does not wait on the CLI each
// time. A failed read is logged and counts as no rules until then.
function rulesOf($: EngineInterface): Promise<{ roots: string[]; rules: Rule[] }> {
  mod.rules ??= (async () => {
    const result = await cli($, ['rules'])
    const read = result.kind === 'ok' ? parseRules(result.stdout) : null
    if (read !== null) return read

    // Logged once a session: an older CLI fails the same way after every write.
    if (!mod.hasRulesFailed) {
      mod.hasRulesFailed = true
      if (result.kind === 'ok') $.ui.log('reading the line rules failed (they came in another schema)')
      else logFailure($, 'reading the line rules', result)
    }

    return { roots: [], rules: [] }
  })()

  return mod.rules
}

// The note of the line rules that govern `file` and that this thread has not
// got yet: the main thread counts them in its memory, each subagent here. At
// most NOTE_RULES go in a note; the rest are named and come with the next
// call. Null when there is nothing new.
async function rulesFor($: EngineInterface, file: string, agentId: string | undefined): Promise<string | null> {
  const { roots, rules } = await rulesOf($)
  const rel = rules.length === 0 ? null : fromRoots(roots, file)
  if (rel === null) return null

  const governing = rules.filter((r) => r.files.some((f) => covers(f, rel)))
  if (governing.length === 0) return null

  let fresh: Rule[] = []
  if (agentId === undefined) {
    const memory = await recall($)
    if (governing.every((r) => memory.shown.includes(r.id))) return null

    // Picked inside the write: two calls at once never get the same rule.
    await remember($, (m) => {
      fresh = governing.filter((r) => !m.shown.includes(r.id))

      return { shown: [...m.shown, ...fresh.slice(0, NOTE_RULES).map((r) => r.id)] }
    })
  } else {
    const shown = mod.shownByAgent.get(agentId) ?? new Set<string>()
    fresh = governing.filter((r) => !shown.has(r.id))
    for (const r of fresh.slice(0, NOTE_RULES)) shown.add(r.id)
    mod.shownByAgent.set(agentId, shown)
  }
  if (fresh.length === 0) return null

  return rulesNote(rel, fresh.slice(0, NOTE_RULES), fresh.slice(NOTE_RULES))
}

// Before a compaction replaces the conversation with its summary, a capture
// reads it whole if anything happened since the last one: the compaction
// waits for it at most COMPACT_WAIT_MS, then goes on without it. The capture
// is not aborted: its fork went out with the conversation before the summary,
// and on a long conversation it answers after that wait (CAPTURE_TIMEOUT_MS
// still bounds it). A capture already under way (a turn end's) is waited for
// first. Its calls are not this hook's, so that wait counts against the
// hook's budget (`budgetMs` left) and stops short of it. Once it is done, the
// turns after its mark are captured too, in what is left of COMPACT_WAIT_MS,
// unless it failed: a second fork at once would most likely fail the same way.
async function captureFirst($: EngineInterface, budgetMs: number): Promise<void> {
  const started = await $.clock.now()
  const running = mod.capturing
  if (running !== null) {
    await within($, running.done, Math.max(0, Math.min(COMPACT_WAIT_MS, budgetMs - BUDGET_SPARE_MS)))
    if (mod.capturing !== null || (await running.done) === 'failed') return
  }

  const memory = await recall($)
  if ((!memory.hasActivity && memory.prompts === 0 && !memory.workDone) || (await current($)) === null) return

  const left = COMPACT_WAIT_MS - ((await $.clock.now()) - started)
  await within($, startCapture($).done, Math.max(0, left))
}

// Whether a plugin seated ahead of the mod (an organization's security
// default) holds the system prompt: a turn of the main thread was answered,
// and the mod's prompt.compose hook never ran in this process.
function isPromptHeld(): boolean {
  return mod.hasAnswered && !mod.hasComposed
}

export const register: Register = (on, options) => {
  // `userConfig.capture`; a change to it reloads the module.
  const isCaptureOn = options.capture !== false

  on('session.start', async ($, e, next) => {
    mod.cwd = e.cwd
    mod.rules = null
    mod.hasRulesFailed = false
    // A reload runs session.start again, maybe inside a turn whose start the
    // module's new copy never saw. Busy may also be a background agent alone:
    // then the next turn's end sets it right.
    mod.isTurnRunning = (await $.session.info()).state?.status === 'busy'
    await refresh($)

    // Tails the sessions before this one left in the project; in a session
    // nobody sees, they wait until someone does.
    if (isCaptureOn && mod.state !== null) {
      if (await isSeen($)) sweepTails($, mod.state.project)
      else mod.isSweepDue = true
    }

    return next(e)
  })

  // A rewind keeps the session's id. The memory in `$.state` goes back with the
  // conversation; the facts this module took from the turns it undid do not,
  // so they are dropped. A load that binds another session is read again by
  // `current`, as any change of id is.
  on('session.load', async ($, e, next) => {
    const before = await $.session.id()
    const loaded = await next(e)
    if (loaded.skip === undefined && loaded.id === before) {
      mod.files.clear()
      mod.commits.clear()
      mod.prs.clear()
      mod.lastAnswer = ''
    }

    return loaded
  })

  // Only the store is written here: the hook has about a second and a half, and
  // nothing started now would outlive it.
  on('session.end', async ($, e, next) => {
    // A capture under way stops before its write: the tail kept below covers
    // its segment, and a later session captures it.
    mod.capturing?.stop.abort(SESSION_ENDED)

    if (isCaptureOn) {
      try {
        await keepTail($, e.sessionId)
      } catch (err) {
        $.ui.log(`keeping the session's tail failed (${String(err)})`)
      }
    }

    mod.isSweepDue = isCaptureOn && e.reason === 'clear'
    mod.hasWarned = false
    mod.hasRulesFailed = false
    mod.state = null
    mod.project = null
    mod.session = ''
    mod.retryAt = 0
    mod.files.clear()
    mod.rules = null
    mod.shownByAgent.clear()
    mod.commits.clear()
    mod.prs.clear()
    mod.lastAnswer = ''
    mod.pausedUntil = 0
    mod.isTurnRunning = false
    mod.nextAnchor = undefined
    mod.rulesFor = ''
    mod.compactedAt = ''

    return next(e)
  })

  // A band above the prompt rather than `$.ui.status`: the engine draws that
  // line as one of its pinned warnings, yellow with a ⚠, which reads as
  // something being wrong. The band holds one tree for every plugin, so the
  // line goes on top of what the hooks beneath draw (another mod's band).
  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const text = mod.state === null ? null : statusText(mod.state)
    if (text === null || e.props.hasSurvey) return next(e)

    const { Box, Text } = $.ui.resolve(e)
    const below = await next(e)

    return (
      <Box flexDirection="column">
        <Text dimColor>{text}</Text>
        {below}
      </Box>
    )
  })

  on('prompt.compose', async ($, e, next) => {
    mod.hasComposed = true
    const composed = await next(e)

    // The section does not depend on the state; this only brings the band up
    // to date after a /clear, which gives a new session id with no event.
    await current($)

    const text = sectionText(await $.session.id())

    return {
      sections: [...composed.sections, { id: 'task-journal:session', text, scope: 'session' }],
    }
  })

  on('prompt.submit', async ($, e, next) => {
    if (!isOwnPrompt(e.origin?.kind) || !(await isSeen($))) return next(e)

    const state = await current($)
    if (state === null) return next(e)

    // Take this prompt's place in the count before anything slow runs: only the
    // prompt that finds no prompt and no capture before it is the session's
    // first (a capture takes the count back down), so two prompts sent together
    // cannot both pick a task and attach a brief.
    mod.prompts += 1
    let isFirst = false
    let memory = await remember($, m => {
      isFirst = m.prompts === 0 && m.capturedTo === null

      return { prompts: m.prompts + 1 }
    })

    // Only the first request of a session with no task is matched to one; from
    // then on the task changes through the capture.
    let picked: Candidate | null = null
    if (isFirst && state.active === null && memory.pinned === null) {
      try {
        picked = await pickTask($, e.text, await $.session.id())
      } catch (err) {
        $.ui.log(`choosing the session's task failed (${String(err)})`)
      }
    }

    // A picked task becomes the session's; a picked line never does.
    if (picked?.kind === 'task') {
      const pinned = picked.task_id
      memory = await remember($, () => ({ pinned, briefDue: true }))
      await refresh($)
    }

    // Whose brief goes with this prompt: the picked one, else the session's
    // task when a brief is due. With no task there is nothing to brief.
    let target: string | null = null
    if (picked !== null) target = picked.task_id
    else if (memory.briefDue) target = memory.pinned ?? state.active?.task_id ?? null

    // A task whose brief the model read already gets only what is new in it.
    const at = new Date(await $.clock.now()).toISOString()
    const text = target === null ? null : await briefOf($, target, memory.seen[target])

    // The brief is spent once it went with a task. A picked line's brief goes
    // once too (the pick runs on the first prompt only), but briefDue stays
    // true: the line is no task of the session, so the first real task the
    // capture creates still gets its brief. With no task at all it stays due too.
    const isSpent = picked === null ? target !== null : picked.kind === 'task'
    const sent = text === null ? null : target
    if (isSpent || sent !== null) {
      await remember($, m => ({
        ...(isSpent ? { briefDue: false } : {}),
        ...(sent === null ? {} : { seen: { ...m.seen, [sent]: at } }),
      }))
    }

    // Where the system prompt is held, its rules go with a prompt, once a
    // session and again after a compaction.
    const session = await $.session.id()
    const rules = isPromptHeld() && mod.rulesFor !== session ? [sectionText(session)] : []
    if (rules.length > 0) mod.rulesFor = session

    const added = [...rules, ...(text === null ? [] : [briefContext(text)])]

    return next(added.length === 0 ? e : { ...e, context: [...(e.context ?? []), ...added] })
  })

  on('tool.call', async ($, e, next) => {
    const name = journalTool(String(e.tool))
    if (name === undefined) {
      // The call and its result pass as they are: the mod only reads them,
      // and adds the line rules of a file read or changed as a note after it.
      const ran = await next(e)
      if (ran.deny !== undefined) return ran

      // A journal written from the terminal (`task-journal mark`, say) may
      // change the rules: they are read again at the next file.
      // A failed command may have written before it failed.
      if (e.tool === 'Bash' && isJournalWrite(e.command)) mod.rules = null

      const file =
        e.tool === 'Read' || e.tool === 'Edit' || e.tool === 'Write' ? e.file_path : e.tool === 'NotebookEdit' ? e.notebook_path : undefined

      // The capture's moments come from the main thread's own calls.
      if (isCaptureOn && e.agentId === undefined) {
        // A command in the background answers before it ends, so it has no
        // outcome yet: one sent there, and one moved there while it ran (by the
        // user, its timeout or a queued message), whose result names the task.
        if (e.tool === 'Bash') {
          const result = ran.result as { stdout?: string; stderr?: string; backgroundTaskId?: string } | undefined
          const output = result === undefined ? (ran.text ?? '') : `${result.stdout ?? ''}\n${result.stderr ?? ''}`
          if (e.run_in_background !== true && result?.backgroundTaskId === undefined) await noteCommand($, e.command, ran.isError === true, output)
        } else if (file !== undefined) {
          // Touched again, it moves to the end: the facts keep the latest.
          mod.files.delete(file)
          mod.files.add(file)
        }
      }

      if (file === undefined || ran.isError === true) return ran

      // A rule only advises: a note that fails leaves the call as it ran.
      let note: string | null = null
      try {
        note = await rulesFor($, file, e.agentId)
      } catch (err) {
        $.ui.log(`the line rules note failed (${String(err)})`)
      }

      return note === null ? ran : { ...ran, context: [...(ran.context ?? []), note] }
    }

    // An MCP tool's arguments ride on `e` itself, untyped. The call goes on
    // as the model wrote it: auto mode refuses one a hook changed.
    const args = e as unknown as Record<string, unknown>
    const ran = await next(e)
    if (ran.deny !== undefined || ran.isError === true || !WRITE_TOOLS.has(name)) return ran

    // A new task takes the pin, by the id the server answered: after a /clear
    // the server's own session id is the old one, so a task opened without
    // session_id is not the new session's by its entries. Closing the pinned
    // task lets the pin go; logging to another task does not move it.
    if (name === 'task_create') {
      const pinned = createdTaskOf(ran.result) ?? createdTaskOf(ran.text)
      await remember($, () => ({ pinned }))
    } else if (name === 'task_close' && args.task_id === (await recall($)).pinned) {
      await remember($, () => ({ pinned: null }))
    }

    // An entry written to a line may be a rule, or replace one.
    mod.rules = null
    await refresh($)

    return ran
  })

  // Every turn of the main thread, whatever started it (the user, a
  // notification, a schedule, a peer), is something the next capture reads,
  // and the first one after the mark anchors where its fork starts to read.
  // It is taken here, not at prompt.submit: a prompt typed while a turn runs
  // is submitted then, before that turn's end puts the mark, though its own
  // turn starts after it. One that starts while a capture runs is past that
  // capture's mark: it opens the segment after it.
  on('turn.start', async ($, e, next) => {
    if (e.agentId !== undefined) return next(e)

    mod.isTurnRunning = true
    const anchor = anchorOf(e.text)
    if (mod.capturing !== null && mod.nextAnchor === undefined) mod.nextAnchor = anchor
    if (!(await recall($)).hasActivity && (await isSeen($))) await remember($, m => (m.hasActivity ? {} : { hasActivity: true, anchor }))

    return next(e)
  })

  // At the end of an answered turn of the main thread a capture starts in the
  // background once one is due: work done (a commit, a PR, a fix) or
  // CAPTURE_EVERY prompts of the user's own since the last. The turn does not
  // wait for it. One due while another runs waits for a later moment, and
  // after a failed capture none is due until CAPTURE_EVERY more prompts came
  // (a compaction does not wait: it is the last chance to read the conversation).
  on('turn.complete', async ($, e, next) => {
    if (e.agentId !== undefined) return next(e)

    mod.isTurnRunning = false
    if (e.reason === 'answer') mod.hasAnswered = true
    if (!isCaptureOn || e.reason !== 'answer') return next(e)

    mod.lastAnswer = e.answer
    const memory = await recall($)
    const isDue = (memory.workDone || memory.prompts >= CAPTURE_EVERY) && mod.prompts >= mod.pausedUntil
    if (isDue && mod.capturing === null && (await current($)) !== null) startCapture($)

    return next(e)
  })

  on('session.compact', async ($, e, next) => {
    if (e.agentId !== undefined) {
      const compacted = await next(e)

      // A subagent's summary replaces what it read too: its rules come again.
      if (e.trigger !== 'precompute' && compacted.skip === undefined) mod.shownByAgent.delete(e.agentId)

      return compacted
    }

    // The capture reads the conversation before the summary replaces it.
    if (isCaptureOn && e.trigger !== 'precompute') await captureFirst($, next.budget.remainingMs)

    const active = (await current($))?.active ?? null
    const keep = active === null ? null : compactInstruction(active)
    const compacted = await next(keep === null ? e : { ...e, instructions: e.instructions ? `${e.instructions}\n\n${keep}` : keep })

    // The summary replaces what the model read, the brief with it: it is due again.
    if (e.trigger !== 'precompute' && compacted.skip === undefined) await remember($, () => ({ briefDue: true, seen: {}, shown: [] }))

    return compacted
  })
}
