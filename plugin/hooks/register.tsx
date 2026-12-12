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
//   compaction. The brief never goes into the system prompt.
//
// It never speaks to the user about a write: no toast, no reminder.

import { update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { SessionMemory } from '../types'
import {
  compactInstruction,
  isOwnPrompt,
  journalTool,
  parseCandidates,
  parsePick,
  parseState,
  pickPrompt,
  sectionText,
  statusText,
  WRITE_TOOLS,
  type Candidate,
  type JournalState,
} from './journal'

// After a failed read (not a missing or old CLI), wait this long before
// trying again, so a broken journal costs one spawn a minute, not one a request.
const RETRY_AFTER_MS = 60_000

// How long the small model has to pick the session's task.
const PICK_TIMEOUT_MS = 3_000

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
  session: '',
  retryAt: 0,
}

// The session's memory in `$.state`, kept with the conversation. A session
// with none (a new one, or one a /clear started) is fresh, and a fresh session
// is due a brief.
const MEMORY = { plugin: 'task-journal', key: 'session' } as const

const FRESH: SessionMemory = { pinned: null, capturedTo: null, prompts: 0, workDone: false, failing: [], briefDue: true }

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

type CliResult =
  | { kind: 'ok'; stdout: string }
  | { kind: 'missing' }
  | { kind: 'old' }
  | { kind: 'failed'; detail: string }

async function cli($: EngineInterface, argv: string[], stdin?: string): Promise<CliResult> {
  let run
  try {
    run = await $.process.run(['task-journal', ...argv], {
      cwd: await workdir($),
      timeoutMs: 30_000,
      ...(stdin === undefined ? {} : { stdin }),
    })
  } catch (err) {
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
      ? 'task-journal: the `task-journal` CLI is not on PATH, so the journal mod is off. Install it with `cargo install task-journal-cli task-journal-mcp`.'
      : result.kind === 'old'
        ? 'task-journal: the installed `task-journal` CLI is older than this plugin (0.33+ needed), so the journal mod is off. Update it with `cargo install task-journal-cli task-journal-mcp --force`.'
        : `task-journal: reading the journal failed (${result.detail}); the mod will retry in a minute.`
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

  mod.session = session
  mod.state = state

  // The pin follows the task the CLI reports: it moves when the agent starts
  // a task, and is let go once the pinned one is closed.
  const pinned = state.active?.task_id ?? null
  if (memory.pinned !== pinned) await remember($, () => ({ pinned }))
  $.ui.invalidate('ui.render')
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

  return mod.state
}

// A failed call is logged, once for a missing or old CLI; never shown to the user.
function logFailure($: EngineInterface, what: string, result: CliResult): void {
  if (result.kind === 'ok') return

  if (result.kind === 'failed') $.ui.log(`task-journal: ${what} failed (${result.detail})`)
  else warnOnce($, result)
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

// The task or line a new session's first request is about, if the CLI lists
// candidates and the small model names one of them.
async function pickTask($: EngineInterface, prompt: string, session: string): Promise<Candidate | null> {
  const cwd = await workdir($)

  let branch: string | null = null
  try {
    branch = (await $.vcs.detect({ path: cwd }))?.branch ?? null
  } catch {
    // No repository, or none the engine can read: the branch is no sign then.
  }

  const result = await cli($, ['candidates', '--session', session], JSON.stringify({ prompt, cwd, branch, files: [] }))
  logFailure($, 'listing the candidate tasks', result)
  if (result.kind !== 'ok') return null

  const found = parseCandidates(result.stdout)
  if (found === null || found.candidates.length === 0) return null

  const id = parsePick(await ask($, pickPrompt(prompt, found.candidates)), found.candidates)

  return found.candidates.find(c => c.task_id === id) ?? null
}

async function briefOf($: EngineInterface, taskId: string): Promise<string | null> {
  const result = await cli($, ['brief', taskId])
  logFailure($, 'reading the brief', result)

  const text = result.kind === 'ok' ? result.stdout.trim() : ''

  return text === '' ? null : text
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    mod.cwd = e.cwd
    await refresh($)

    return next(e)
  })

  on('session.end', async ($, e, next) => {
    mod.hasWarned = false
    mod.state = null
    mod.session = ''
    mod.retryAt = 0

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
    if (!isOwnPrompt(e.origin?.kind)) return next(e)

    const state = await current($)
    if (state === null) return next(e)

    // Take this prompt's place in the count before anything slow runs: only the
    // prompt that finds `prompts` at 0 is the session's first, so two prompts
    // sent together cannot both pick a task and attach a brief.
    let isFirst = false
    let memory = await remember($, m => {
      isFirst = m.prompts === 0

      return { prompts: m.prompts + 1 }
    })

    // Only the first request of a session with no task is matched to one; from
    // then on the task changes through the capture.
    let picked: Candidate | null = null
    if (isFirst && state.active === null && memory.pinned === null) {
      try {
        picked = await pickTask($, e.text, await $.session.id())
      } catch (err) {
        $.ui.log(`task-journal: choosing the session's task failed (${String(err)})`)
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

    const text = target === null ? null : await briefOf($, target)

    // The brief is spent once it went with a task. A picked line's brief goes
    // once too (the pick runs on the first prompt only), but briefDue stays
    // true: the line is no task of the session, so the first real task the
    // capture creates still gets its brief. With no task at all it stays due too.
    const isSpent = picked === null ? target !== null : picked.kind === 'task'
    if (isSpent) await remember($, () => ({ briefDue: false }))

    return next(text === null ? e : { ...e, context: [...(e.context ?? []), text] })
  })

  on('tool.call', async ($, e, next) => {
    const name = journalTool(String(e.tool))
    if (name === undefined) return next(e)

    // An MCP tool's arguments ride on `e` itself, untyped. The call goes on
    // as the model wrote it: auto mode refuses one a hook changed.
    const args = e as unknown as Record<string, unknown>
    const ran = await next(e)
    if (ran.deny !== undefined || ran.isError === true || !WRITE_TOOLS.has(name)) return ran

    // A new task, or closing the named one, moves the pin; logging to
    // another task does not.
    if (name === 'task_create' || (name === 'task_close' && args.task_id === (await recall($)).pinned)) {
      await remember($, () => ({ pinned: null }))
    }

    await refresh($)

    return ran
  })

  on('session.compact', async ($, e, next) => {
    if (e.agentId !== undefined) return next(e)

    const active = (await current($))?.active ?? null
    const keep = active === null ? null : compactInstruction(active)
    const compacted = await next(keep === null ? e : { ...e, instructions: e.instructions ? `${e.instructions}\n\n${keep}` : keep })

    // The summary replaces what the model read, the brief with it: it is due again.
    if (e.trigger !== 'precompute' && compacted.skip === undefined) await remember($, () => ({ briefDue: true }))

    return compacted
  })
}
