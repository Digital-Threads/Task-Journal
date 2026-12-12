// Task Journal mod (Claude Code 2.1.346+). A thin layer over the
// `task-journal` CLI: the Rust core stays the only writer of the journal.
//
// - adds one fixed section to the system prompt: the journal records by
//   itself, the agent reads it on a question and writes only when asked,
//   and passes the session id on the journal's writes. The section is the
//   same for the whole session, so it never costs the prompt cache;
// - asks the compaction summary to keep the active task's id;
// - shows the task and its line in a band above the prompt.
//
// It never speaks to the user about a write: no toast, no reminder.

import type { EngineInterface, Register } from 'claude-code'

import {
  compactInstruction,
  journalTool,
  parseState,
  sectionText,
  statusText,
  WRITE_TOOLS,
  type JournalState,
} from './journal'

// After a failed read (not a missing or old CLI), wait this long before
// trying again, so a broken journal costs one spawn a minute, not one a request.
const RETRY_AFTER_MS = 60_000

// What the mod knows about the session it runs in. A module variable: it
// lives as long as the process, which can outlast the session (a /clear
// ends it with session.end and goes on), so session.end resets it.
const mod = {
  hasWarned: false,
  // The directory the session started in. The journal's MCP server keeps
  // the directory it was started in too, so both resolve the same project
  // even after /cd or a worktree move.
  cwd: '',
  state: null as JournalState | null,
  session: '',
  retryAt: 0,
  // The task the session is on. It changes on task_create, on closing it, or
  // with the session — never because the agent logged to another task.
  pinned: null as string | null,
}

type CliResult =
  | { kind: 'ok'; stdout: string }
  | { kind: 'missing' }
  | { kind: 'old' }
  | { kind: 'failed'; detail: string }

async function cli($: EngineInterface, argv: string[]): Promise<CliResult> {
  let run
  try {
    run = await $.process.run(['task-journal', ...argv], {
      cwd: mod.cwd || (await $.session.cwd()),
      timeoutMs: 30_000,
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
  const prefer = mod.session === session && mod.pinned !== null ? ['--prefer', mod.pinned] : []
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

  if (mod.session !== session) mod.pinned = null
  mod.session = session
  mod.state = state
  mod.pinned = state.active?.task_id ?? null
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
    mod.pinned = null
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
    if (name === 'task_create' || (name === 'task_close' && args.task_id === mod.pinned)) mod.pinned = null

    await refresh($)

    return ran
  })

  on('session.compact', async ($, e, next) => {
    if (e.agentId !== undefined) return next(e)

    const state = await current($)
    if (state === null || state.active === null) return next(e)

    const keep = compactInstruction(state.active)

    return next({ ...e, instructions: e.instructions ? `${e.instructions}\n\n${keep}` : keep })
  })
}
