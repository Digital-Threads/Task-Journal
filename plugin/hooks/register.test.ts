import { describe, expect, mock, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { On } from 'claude-code'

import type { SessionMemory } from '../types'

const ran = (stdout: string) => ({ exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false })

const state = (active: unknown, schema = 'tj-state/2') =>
  JSON.stringify({ schema, project: 'shop', session_id: 'session-1', open_tasks: 1, active })

const TASK = {
  task_id: 'tj-abc',
  title: 'Fix refresh',
  goal: null,
  line: { task_id: 'tj-line', title: 'Template factory' },
  counts: { decision: 2 },
  recent: [],
}

// The engine beneath the mod: `task-journal state` answers what `stdout`
// returns now, another plugin's band sits under the mod's line, and the
// lines the mod logs are kept in `logged`.
function session(on: On, stdout: () => string, logged: string[] = [], id: () => string = () => 'session-1') {
  on('session.start', (_$, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: id() }))
  on('process.run', () => ({ value: ran(stdout()) }))
  on('ui.log', (_$, e, next) => {
    logged.push(e.text)

    return next(e)
  })
  on('ui.render', { component: 'AbovePrompt' }, ($, e) => $.ui.resolve(e).Text({ children: 'other band' }))
}

const COMPOSE = { model: 'm', promptModel: 'm', surfaces: ['terminal'], tools: [], outputStyle: null, traits: [] } as never

// The text of the mod's system-prompt section.
async function sectionOf($: Engine): Promise<string | undefined> {
  const { sections } = await $.prompt.compose(COMPOSE)

  return sections.find((s) => s.id === 'task-journal:session')?.text
}

// The band above the prompt as the terminal draws it, read as plain text.
async function band($: Engine): Promise<string> {
  const props = { hasSurvey: false, isWorking: false } as never
  const ui = await $.ui.mount({ plugin: 'task-journal', surface: 'terminal', component: 'AbovePrompt', props })
  const textOf = (node: unknown): string => {
    if (typeof node === 'string') return node
    const children = (node as { children?: unknown[] } | null)?.children ?? []

    return children.map(textOf).join('')
  }

  return textOf(await ui.drawn())
}

const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

describe('band above the prompt', () => {
  test('band names the task and its line', async ($, on) => {
    session(on, () => state(TASK))
    await $.session.start(START)

    expect(await band($)).toBe('📓 tj-abc · Fix refresh · ↳ Template factory' + 'other band')
  })

  test('band is empty without a task', async ($, on) => {
    session(on, () => state(null))
    await $.session.start(START)

    expect(await band($)).toBe('other band')
  })
})

const EVENT_ADD = 'mcp__plugin_task-journal_task-journal__event_add'

describe('journal writes', () => {
  // Auto mode checks a call before the mod's hook runs and refuses one the
  // hook changed, so the mod never adds the session id to the call itself.
  test('reach the server as the model wrote them', async ($, on) => {
    session(on, () => state(TASK))
    let seen: Record<string, unknown> | undefined
    on('tool.call', (_$, e) => {
      seen = e as unknown as Record<string, unknown>

      return { result: 'ok' } as never
    })
    await $.session.start(START)

    await $.tool.call({ tool: EVENT_ADD, task_id: 'tj-abc', event_type: 'decision', text: 'Keep the call' } as never)

    expect(seen?.task_id).toBe('tj-abc')
    expect(seen?.session_id).toBe(undefined)
  })

  test('the system prompt names the session id to pass', async ($, on) => {
    session(on, () => state(TASK))
    on('prompt.compose', () => ({ sections: [] }))
    await $.session.start(START)

    expect(await sectionOf($)).toContain('session_id="session-1"')
  })

  test('system prompt is the same before and after the task changes', async ($, on) => {
    let answer = state(null)
    session(on, () => answer)
    on('prompt.compose', () => ({ sections: [] }))
    on('tool.call', () => ({ result: 'ok' }) as never)
    await $.session.start(START)
    const before = await sectionOf($)

    answer = state(TASK)
    await $.tool.call({ tool: 'mcp__plugin_task-journal_task-journal__task_create', goal: 'Fix refresh' } as never)
    expect(await band($)).toContain('tj-abc')
    const after = await sectionOf($)

    expect(before).toBeDefined()
    expect(after).toBe(before)
  })
})

describe('an older CLI', () => {
  test('state v1 is refused: no band, one line about the old CLI', async ($, on) => {
    const logged: string[] = []
    session(on, () => state(TASK, 'tj-state/1'), logged)
    on('prompt.compose', () => ({ sections: [] }))
    await $.session.start(START)
    await sectionOf($)
    await sectionOf($)

    expect(await band($)).toBe('other band')
    expect(logged.filter((l) => l.includes('older'))).toHaveLength(1)
    expect(logged[0]).toContain('cargo install task-journal-cli task-journal-mcp --force')
  })

  test('a /clear is a new session: the old CLI is logged once more', async ($, on) => {
    const logged: string[] = []
    let id = 'session-1'
    session(on, () => state(TASK, 'tj-state/1'), logged, () => id)
    on('prompt.compose', () => ({ sections: [] }))
    on('session.end', (_$, e) => ({ sessionId: e.sessionId }))
    await $.session.start(START)
    expect(logged.filter((l) => l.includes('older'))).toHaveLength(1)

    await $.session.end({ reason: 'clear', sessionId: id } as never)
    id = 'session-2'
    await sectionOf($)

    expect(logged.filter((l) => l.includes('older'))).toHaveLength(2)
  })
})

const FRESH: SessionMemory = { pinned: null, capturedTo: null, prompts: 0, workDone: false, failing: [], briefDue: false }

const candidate = (task_id: string, kind: 'task' | 'line' = 'task') => ({
  task_id,
  title: `Title of ${task_id}`,
  goal: `Goal of ${task_id}`,
  kind,
  line: null,
  last_event_at: '2026-12-01T00:00:00Z',
})

const PICKED = candidate('tj-pick')

// What a test hands the CLI beneath the mod and reads back from the engine.
type Beneath = {
  // `task-journal candidates` lists these.
  candidates?: unknown[]
  // What the small model answers; a function stands for one that never does.
  reply?: string | ((next: { signal: AbortSignal }) => Promise<unknown>)
  // The task `task-journal state` reports without a `--prefer`.
  active?: () => unknown
  // What `$.state` holds for the mod when the session starts (a resume).
  memory?: SessionMemory
}

// The CLI answers by its subcommand: `state` holds a task named by `--prefer`
// (or `active`), `candidates` lists `candidates`, `brief` says whose it is.
function attach(on: On, beneath: Beneath = {}) {
  const clock = mock.clock(on)
  const seen = {
    argv: [] as string[][],
    stdin: [] as (string | undefined)[],
    asked: [] as Record<string, unknown>[],
    sent: [] as Record<string, unknown>[],
    logged: [] as string[],
    // The mod's `$.state` value and how every write to it was asked to last.
    memory: beneath.memory as SessionMemory | undefined,
    lasts: [] as unknown[],
    // The session id the engine reports; a test moves it to start another session.
    id: 'session-1',
    version: beneath.memory === undefined ? 0 : 1,
    clock,
  }

  on('session.start', (_$, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: seen.id }))
  on('session.end', (_$, e) => ({ sessionId: e.sessionId }))
  on('process.run', (_$, e) => {
    seen.argv.push([...e.argv])
    seen.stdin.push(e.init?.stdin)
    const [, command, arg] = e.argv
    const prefer = e.argv.includes('--prefer') ? e.argv[e.argv.indexOf('--prefer') + 1] : undefined

    if (command === 'candidates') {
      return { value: ran(JSON.stringify({ schema: 'tj-candidates/1', current: null, candidates: beneath.candidates ?? [] })) }
    }

    if (command === 'brief') return { value: ran(`# brief of ${arg}`) }

    const active = prefer !== undefined ? { ...TASK, task_id: prefer, line: null } : (beneath.active?.() ?? null)

    return { value: ran(state(active)) }
  })
  on('model.complete', (_$, e, next) => {
    seen.asked.push(e as unknown as Record<string, unknown>)
    if (typeof beneath.reply === 'function') return beneath.reply(next as never).then((value) => ({ value }) as never)

    return { value: { isAnswered: true, text: beneath.reply ?? 'none', usage: {} } } as never
  })
  on('vcs.detect', () => ({ vcs: 'git', root: '/work', mainRoot: '/work', revision: null, branch: 'feat/refresh', defaultBranch: 'main', remote: null }))
  on('prompt.submit', (_$, e) => {
    seen.sent.push(e as unknown as Record<string, unknown>)

    return { text: e.text, context: e.context } as never
  })
  on('prompt.compose', () => ({ sections: [] }))
  on('session.compact', () => ({ messages: [{ role: 'assistant', text: 'summary', toolUses: [] }] }) as never)
  on('state.get', () => ({ value: { value: seen.memory, version: seen.version } }) as never)
  on('state.set', (_$, e) => {
    // A write that names a version only lands while the value stands at it.
    if (e.ifVersion !== undefined && e.ifVersion !== seen.version) {
      return { value: { isSet: false, version: seen.version } } as never
    }

    seen.memory = e.value as SessionMemory
    seen.lasts.push(e.lasts)
    seen.version += 1

    return { value: { isSet: true, version: seen.version } } as never
  })
  on('ui.log', (_$, e, next) => {
    seen.logged.push(e.text)

    return next(e)
  })

  return seen
}

const submit = ($: Engine, text = 'Fix the refresh bug', origin: { kind: string } = { kind: 'composer' }) =>
  $.prompt.submit({ text, wait: false, origin } as never)

const contextOf = (seen: { sent: Record<string, unknown>[] }, i: number) => seen.sent[i]?.context as string[] | undefined

const commandsOf = (seen: { argv: string[][] }) => seen.argv.map((a) => a[1])

describe('attaching a session to its task', () => {
  test('first prompt picks a task and attaches its brief', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)

    await submit($)

    expect(contextOf(seen, 0)).toEqual(['# brief of tj-pick'])
    expect(seen.asked).toHaveLength(1)
    expect(seen.asked[0]).toMatchObject({ model: 'haiku', maxTokens: 50 })
    expect(seen.asked[0]).not.toHaveProperty('effort')
    expect(String(seen.asked[0]?.prompt)).toContain('Fix the refresh bug')
    expect(String(seen.asked[0]?.prompt)).toContain('tj-pick')
    expect(seen.stdin[commandsOf(seen).indexOf('candidates')]).toBe(
      JSON.stringify({ prompt: 'Fix the refresh bug', cwd: '/work', branch: 'feat/refresh', files: [] }),
    )
    expect(seen.memory).toMatchObject({ pinned: 'tj-pick', prompts: 1, briefDue: false })
    expect(seen.lasts.length).toBeGreaterThan(0)
    expect(seen.lasts.every((l) => l === 'transcript')).toBe(true)
    expect(await band($)).toContain('tj-pick')
  })

  test('pick waits at most 3 seconds', async ($, on) => {
    const seen = attach(on, {
      candidates: [PICKED],
      // A model that never answers; it lets go when the mod gives up.
      reply: (next) => new Promise((resolve) => next.signal.addEventListener('abort', () => resolve({ isAnswered: false, reason: 'aborted' }))),
    })
    await $.session.start(START)

    let settled = false
    const sent = submit($).then(() => (settled = true))
    await seen.clock.advance(2_999)
    expect(settled).toBe(false)

    await seen.clock.advance(1)
    await sent

    expect(settled).toBe(true)
    expect(seen.sent).toHaveLength(1)
    expect(contextOf(seen, 0)).toBe(undefined)
    expect(seen.memory).toMatchObject({ pinned: null, prompts: 1 })
  })

  test('no candidates means no model call', async ($, on) => {
    const seen = attach(on, { candidates: [] })
    await $.session.start(START)

    await submit($)

    expect(seen.asked).toHaveLength(0)
    expect(commandsOf(seen)).not.toContain('brief')
    expect(contextOf(seen, 0)).toBe(undefined)
  })

  test('brief rides in the prompt context, not the system prompt', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)
    const before = await sectionOf($)

    await submit($)

    expect(contextOf(seen, 0)?.join('\n')).toContain('# brief of tj-pick')
    expect(await sectionOf($)).toBe(before)
    expect(await sectionOf($)).not.toContain('tj-pick')
  })

  test('brief goes once per task', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)

    await submit($)
    await submit($, 'And the second thing')

    expect(contextOf(seen, 0)).toHaveLength(1)
    expect(contextOf(seen, 1)).toBe(undefined)
    expect(commandsOf(seen).filter((c) => c === 'brief')).toHaveLength(1)
    expect(commandsOf(seen).filter((c) => c === 'candidates')).toHaveLength(1)
    expect(seen.memory).toMatchObject({ prompts: 2 })
  })

  test('brief goes again after a compaction', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)
    await submit($)

    await $.session.compact({ trigger: 'auto', messages: [{ role: 'user', text: 'hi', toolUses: [] }] } as never)
    await submit($, 'Carry on')

    expect(contextOf(seen, 1)).toEqual(['# brief of tj-pick'])
  })

  test('a resumed session keeps its pinned task', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick', memory: { ...FRESH, pinned: 'tj-old', prompts: 4 } })
    await $.session.start(START)

    await submit($, 'Where were we')

    expect(commandsOf(seen)).not.toContain('candidates')
    expect(seen.asked).toHaveLength(0)
    expect(contextOf(seen, 0)).toBe(undefined)
    expect(seen.argv.find((a) => a[1] === 'state')).toContain('tj-old')
    expect(seen.memory).toMatchObject({ pinned: 'tj-old', prompts: 5 })
  })

  test('a session with no memory is due a brief at once', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await submit($)

    expect(seen.lasts.slice(0, 1)).toEqual(['transcript'])
    expect(contextOf(seen, 0)).toEqual(['# brief of tj-abc'])
    expect(commandsOf(seen)).not.toContain('candidates')
  })

  test('two prompts sent together: one pick, one brief', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)

    await Promise.all([submit($, 'First'), submit($, 'Second')])

    expect(commandsOf(seen).filter((c) => c === 'candidates')).toHaveLength(1)
    expect(seen.asked).toHaveLength(1)
    expect(commandsOf(seen).filter((c) => c === 'brief').length).toBeLessThanOrEqual(1)
    expect(seen.sent.filter((m) => m.context !== undefined)).toHaveLength(1)
    expect(seen.memory).toMatchObject({ prompts: 2, pinned: 'tj-pick' })
  })

  test('a /clear starts a session with no memory: the pick runs again', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick', memory: { ...FRESH, pinned: 'tj-old', prompts: 6 } })
    await $.session.start(START)
    await submit($, 'Carry on')
    expect(commandsOf(seen)).not.toContain('candidates')

    // The engine keeps the memory with the old conversation: the new one starts without it.
    await $.session.end({ reason: 'clear', sessionId: seen.id } as never)
    seen.id = 'session-2'
    seen.memory = undefined
    await submit($, 'Something new')

    expect(commandsOf(seen)).toContain('candidates')
    expect(contextOf(seen, 1)).toEqual(['# brief of tj-pick'])
    expect(seen.memory).toMatchObject({ pinned: 'tj-pick', prompts: 1, briefDue: false })
  })

  test('a picked line is not pinned', async ($, on) => {
    const seen = attach(on, { candidates: [candidate('tj-line', 'line')], reply: 'tj-line' })
    await $.session.start(START)

    await submit($)
    await submit($, 'Second request')

    expect(contextOf(seen, 0)).toEqual(['# brief of tj-line'])
    expect(contextOf(seen, 1)).toBe(undefined)
    expect(seen.memory).toMatchObject({ pinned: null, prompts: 2 })
    expect(seen.argv.every((a) => !a.includes('--prefer'))).toBe(true)
  })

  test('no task means the brief stays due', async ($, on) => {
    let active: unknown = null
    const seen = attach(on, { candidates: [], active: () => active })
    on('tool.call', () => ({ result: 'ok' }) as never)
    await $.session.start(START)

    await submit($)
    await submit($, 'Still nothing')

    expect(commandsOf(seen)).not.toContain('brief')
    expect(seen.memory).toMatchObject({ briefDue: true, prompts: 2 })

    // A task appears (the capture made one): its brief goes with the next prompt, once.
    active = TASK
    await $.tool.call({ tool: 'mcp__plugin_task-journal_task-journal__task_create', goal: 'Fix refresh' } as never)
    await submit($, 'Now there is a task')
    await submit($, 'And again')

    expect(contextOf(seen, 2)).toEqual(['# brief of tj-abc'])
    expect(contextOf(seen, 3)).toBe(undefined)
  })

  test('closing the pinned task lets the pin go', async ($, on) => {
    const seen = attach(on, { memory: { ...FRESH, pinned: 'tj-old', prompts: 4 } })
    on('tool.call', () => ({ result: 'ok' }) as never)
    await $.session.start(START)
    expect(seen.memory).toMatchObject({ pinned: 'tj-old' })

    await $.tool.call({ tool: 'mcp__plugin_task-journal_task-journal__task_close', task_id: 'tj-old' } as never)

    expect(seen.memory).toMatchObject({ pinned: null })
  })

  test('a prompt that is not the user\'s own passes untouched', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)

    await submit($, 'A background task finished', { kind: 'task-notification' })

    expect(commandsOf(seen)).toEqual(['state'])
    expect(seen.asked).toHaveLength(0)
    expect(contextOf(seen, 0)).toBe(undefined)
    expect(seen.memory).toBe(undefined)
  })
})
