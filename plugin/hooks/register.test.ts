import { describe, expect, mock, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { On } from 'claude-code'

const ran = (stdout: string) => ({ exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false })

const state = (active: unknown) => JSON.stringify({ schema: 'tj-state/1', open_tasks: 1, active })

const TASK = { task_id: 'tj-abc', title: 'Fix refresh', counts: { decision: 2 }, modules: ['auth'] }

// The engine beneath the mod: `task-journal state` answers `stdout`, and
// another plugin's band sits under the mod's line. `env` collects what the
// mod sets for the hooks.
function session(on: On, stdout: string, env: Record<string, string | undefined> = {}) {
  on('session.start', (_$, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: 'session-1' }))
  on('process.run', () => ({ value: ran(stdout) }))
  on('env.set', (_$, e) => {
    env[e.name] = e.value

    return { value: undefined }
  })
  on('ui.render', { component: 'AbovePrompt' }, ($, e) => $.ui.resolve(e).Text({ children: 'other band' }))
  mock.env(on, {})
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
  test('names the session task above the other band', async ($, on) => {
    session(on, state(TASK))
    await $.session.start(START)

    expect(await band($)).toBe('📓 tj-abc [auth] · 2 decisions · 0 rejected · 0 evidence' + 'other band')
  })

  test('without a task the mod draws nothing of its own', async ($, on) => {
    session(on, state(null))
    await $.session.start(START)

    expect(await band($)).toBe('other band')
  })
})

const EVENT_ADD = 'mcp__plugin_task-journal_task-journal__event_add'

describe('journal writes', () => {
  // Auto mode checks a call before the mod's hook runs and refuses one the
  // hook changed, so the mod never adds the session id to the call itself.
  test('reach the server as the model wrote them', async ($, on) => {
    session(on, state(TASK))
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
    session(on, state(TASK))
    on('prompt.compose', () => ({ sections: [] }))
    await $.session.start(START)

    const compose = { model: 'm', promptModel: 'm', surfaces: ['terminal'], tools: [], outputStyle: null, traits: [] }
    const { sections } = await $.prompt.compose(compose as never)
    const text = sections.find((s) => s.id === 'task-journal:active')?.text

    expect(text).toContain('session_id="session-1"')
  })
})

describe('hooks beside the mod', () => {
  test('tells the hooks the plugin ships its own, also before the journal answers', async ($, on) => {
    const set: Record<string, string | undefined> = {}
    session(on, 'error: journal unreadable', set)
    await $.session.start(START)

    expect(set.TJ_PLUGIN_HOOKS).toBe('1')
    expect(set.TJ_MOD_ACTIVE).toBe(undefined)
  })
})
