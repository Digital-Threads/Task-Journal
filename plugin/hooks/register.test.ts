import { describe, expect, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { On } from 'claude-code'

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
