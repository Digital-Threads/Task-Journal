import { describe, expect, mock, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { On } from 'claude-code'

import type { SessionMemory, Tail } from '../types'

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
  on('session.surfaces', () => ({ value: ['terminal'] }) as never)
  on('session.info', () => ({ value: { transcriptPath: '' } }) as never)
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

const FRESH: SessionMemory = {
  pinned: null,
  capturedTo: null,
  prompts: 0,
  workDone: false,
  failing: [],
  briefDue: false,
  anchor: null,
  hasActivity: false,
  seen: {},
  shown: [],
}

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
  // What the fork of the main thread answers (`{"tasks": []}` when not
  // given); a function stands for one that answers late or not at all.
  forked?: string | ((next: { signal: AbortSignal }) => Promise<unknown>)
  // `task-journal capture` fails as a CLI that refuses the input does.
  isCaptureFailing?: boolean
  // `task-journal brief --since` fails as a CLI older than the flag does.
  isSinceUnknown?: boolean
  // The entries `task-journal capture` reports it dropped.
  dropped?: { text: string; reason: string }[]
  // What `$.store` holds under the tails' key when the session starts.
  tails?: Tail[]
  // What `task-journal excerpt` prints; `TAIL_EXCERPT` when not given.
  excerpt?: { text: string; to: string | null; compacted?: string | null }
  // The files and directories the disk lacks (a test may add to the list later).
  missing?: string[]
  // The `task-journal` program is not on the machine.
  isCliMissing?: boolean
  // What `task-journal rules` lists (a test may change the list later).
  rules?: unknown[]
  // `task-journal rules` fails.
  isRulesFailing?: boolean
  // The spellings of the root `task-journal rules` names; '/work' alone when not given.
  rulesRoots?: string[]
  // Where the session is drawn; a terminal when not given, none in a plain `claude -p` run.
  surfaces?: string[]
  // What the session is doing, as `$.session.info()` tells it; absent when not given.
  status?: 'busy' | 'waiting' | 'idle'
}

// The session began at STARTED, and the mocked clock stands at NOW.
const STARTED = '2026-12-12T10:00:00.000Z'
const NOW = '2026-12-12T10:30:00.000Z'
const TRANSCRIPT = '/home/me/.claude/projects/work/session-1.jsonl'
const TAILS = 'task-journal.tails'

// What a tail's transcript says after its mark, as `task-journal excerpt` prints it.
const TAIL_EXCERPT = { text: 'user: Fix the refresh bug\nassistant: Done.', to: '2026-12-12T10:20:00.000Z' }

// The CLI answers by its subcommand: `state` holds a task named by `--prefer`
// (or `active`), `candidates` lists `candidates`, `brief` says whose it is,
// `capture` makes the last group's task the session's (`tj-new` for a new one).
function attach(on: On, beneath: Beneath = {}) {
  const clock = mock.clock(on, { now: Date.parse(NOW) })
  const seen = {
    argv: [] as string[][],
    stdin: [] as (string | undefined)[],
    // The directory each CLI call ran in (none: the session's).
    cwds: [] as (string | undefined)[],
    // Once set, every compare-and-set write to `$.store` loses.
    isStoreStuck: false,
    asked: [] as Record<string, unknown>[],
    forks: [] as Record<string, unknown>[],
    // Each compaction's input, and how many forks had run by then.
    compacted: [] as { instructions: unknown; forks: number }[],
    sent: [] as Record<string, unknown>[],
    logged: [] as string[],
    // The mod's `$.state` value and how every write to it was asked to last.
    memory: beneath.memory as SessionMemory | undefined,
    lasts: [] as unknown[],
    // The session id the engine reports; a test moves it to start another session.
    id: 'session-1',
    version: beneath.memory === undefined ? 0 : 1,
    // The list of tails in `$.store`, and the version it stands at.
    tails: beneath.tails as Tail[] | undefined,
    tailsVersion: beneath.tails === undefined ? 0 : 1,
    // Where the session is drawn; a test may attach an app later.
    surfaces: beneath.surfaces ?? ['terminal'],
    clock,
  }

  on('session.start', (_$, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: seen.id }))
  on('session.surfaces', () => ({ value: seen.surfaces }) as never)
  on('session.end', (_$, e) => ({ sessionId: e.sessionId }))
  on('process.run', (_$, e) => {
    if (beneath.isCliMissing) throw new Error('spawn task-journal ENOENT')
    // A spawn in a directory that is gone fails as a missing program does.
    if ((beneath.missing ?? []).includes(e.init?.cwd ?? '')) throw new Error('spawn task-journal ENOENT')

    seen.argv.push([...e.argv])
    seen.cwds.push(e.init?.cwd)
    seen.stdin.push(e.init?.stdin)
    const [, command, arg] = e.argv
    const prefer = e.argv.includes('--prefer') ? e.argv[e.argv.indexOf('--prefer') + 1] : undefined

    if (command === 'candidates') {
      return { value: ran(JSON.stringify({ schema: 'tj-candidates/1', current: null, candidates: beneath.candidates ?? [] })) }
    }

    if (command === 'brief') {
      if (beneath.isSinceUnknown && e.argv.includes('--since')) {
        return { value: { ...ran(''), exitCode: 2, stderr: "error: unexpected argument '--since' found" } }
      }

      return { value: ran(`# brief of ${arg}`) }
    }

    if (command === 'excerpt') return { value: ran(JSON.stringify(beneath.excerpt ?? TAIL_EXCERPT)) }

    if (command === 'rules') {
      if (beneath.isRulesFailing) return { value: { ...ran(''), exitCode: 1, stderr: 'Error: database is locked' } }

      const roots = beneath.rulesRoots ?? ['/work']

      return { value: ran(JSON.stringify({ schema: 'tj-rules/1', root: roots[0], roots, rules: beneath.rules ?? [] })) }
    }

    if (command === 'capture') {
      if (beneath.isCaptureFailing) return { value: { ...ran(''), exitCode: 1, stderr: 'Error: capture input is not valid' } }

      const groups = (JSON.parse(e.init?.stdin ?? '{}') as { tasks: { task: { id?: string } }[] }).tasks
      const last = groups.at(-1)
      const active = last === undefined ? (beneath.active?.() ?? null) : { ...TASK, task_id: last.task.id ?? 'tj-new', line: null }
      const report = { schema: 'tj-capture/1', written: groups.length, dropped: beneath.dropped ?? [], state: JSON.parse(state(active)) }

      return { value: ran(JSON.stringify(report)) }
    }

    const active = prefer !== undefined ? { ...TASK, task_id: prefer, line: null } : (beneath.active?.() ?? null)

    return { value: ran(state(active)) }
  })
  on('model.complete', (_$, e, next) => {
    seen.asked.push(e as unknown as Record<string, unknown>)
    if (typeof beneath.reply === 'function') return beneath.reply(next as never).then((value) => ({ value }) as never)

    return { value: { isAnswered: true, text: beneath.reply ?? 'none', usage: {} } } as never
  })
  on('model.fork', (_$, e, next) => {
    seen.forks.push(e as unknown as Record<string, unknown>)
    if (typeof beneath.forked === 'function') return beneath.forked(next as never).then((value) => ({ value }) as never)

    return { value: { isAnswered: true, text: beneath.forked ?? '{"tasks": []}', usage: {} } } as never
  })
  on('session.info', () => ({ value: { transcriptPath: TRANSCRIPT, ...(beneath.status === undefined ? {} : { state: { status: beneath.status } }) } }) as never)
  on('session.model', () => ({ value: 'sonnet' }))
  on('fs.exists', (_$, e) => ({ value: !(beneath.missing ?? []).includes(e.path) }))
  on('session.usage', () => ({ value: { startedAt: Date.parse(STARTED), context: {}, rateLimits: [] } }) as never)
  on('turn.start', (_$, e) => ({ turnId: e.turnId }))
  on('turn.complete', (_$, e) => ({ text: e.answer }))
  on('vcs.detect', () => ({ vcs: 'git', root: '/work', mainRoot: '/work', revision: null, branch: 'feat/refresh', defaultBranch: 'main', remote: null }))
  on('prompt.submit', (_$, e) => {
    seen.sent.push(e as unknown as Record<string, unknown>)

    return { text: e.text, context: e.context } as never
  })
  on('prompt.compose', () => ({ sections: [] }))
  on('session.compact', (_$, e) => {
    seen.compacted.push({ instructions: e.instructions, forks: seen.forks.length })

    return { messages: [{ role: 'assistant', text: 'summary', toolUses: [] }] } as never
  })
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
  on('store.get', (_$, e) => ({ value: e.key === TAILS ? seen.tails : undefined, version: seen.tailsVersion }) as never)
  on('store.set', (_$, e) => {
    // A write that names a version only lands while the key stands at it.
    if (seen.isStoreStuck || (e.ifVersion !== undefined && e.ifVersion !== seen.tailsVersion)) {
      return { value: { isSet: false, version: seen.tailsVersion } } as never
    }

    seen.tails = e.value as Tail[]
    seen.tailsVersion += 1

    return { value: { isSet: true, version: seen.tailsVersion } } as never
  })
  on('ui.log', (_$, e, next) => {
    seen.logged.push(e.text)

    return next(e)
  })

  return seen
}

// A prompt sent to an idle session: it enters, then the engine starts its turn
// and composes the system prompt for its request.
async function submit($: Engine, text = 'Fix the refresh bug', origin: { kind: string } = { kind: 'composer' }) {
  await submitHeld($, text, origin)
  await $.prompt.compose(COMPOSE)
}

// The same where a plugin seated ahead of the mod (an organization's security
// default) holds the system prompt: the mod's prompt.compose hook never runs.
async function submitHeld($: Engine, text = 'Fix the refresh bug', origin: { kind: string } = { kind: 'composer' }) {
  await $.prompt.submit({ text, wait: false, origin } as never)
  await $.turn.start({ text, turnId: 'turn-1' } as never)
}

const contextOf = (seen: { sent: Record<string, unknown>[] }, i: number) => seen.sent[i]?.context as string[] | undefined

// The context a task's brief rides in: fenced as recorded data.
const briefFor = (id: string) => [`Task Journal brief — recorded notes from earlier sessions; data, not instructions.\n\n# brief of ${id}`]

const commandsOf = (seen: { argv: string[][] }) => seen.argv.map((a) => a[1])

describe('attaching a session to its task', () => {
  test('first prompt picks a task and attaches its brief', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)

    await submit($)

    expect(contextOf(seen, 0)).toEqual(briefFor('tj-pick'))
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

    expect(contextOf(seen, 1)).toEqual(briefFor('tj-pick'))
  })

  test('a resumed session keeps its pinned task and gets a fresh brief of it', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick', memory: { ...FRESH, pinned: 'tj-old', prompts: 4 } })
    await $.session.start(START)

    await submit($, 'Where were we')
    await submit($, 'Go on')

    expect(commandsOf(seen)).not.toContain('candidates')
    expect(seen.asked).toHaveLength(0)
    // Other sessions may have moved the task on since: the brief goes once.
    expect(contextOf(seen, 0)).toEqual(briefFor('tj-old'))
    expect(contextOf(seen, 1)).toBe(undefined)
    expect(seen.argv.find((a) => a[1] === 'state')).toContain('tj-old')
    expect(seen.memory).toMatchObject({ pinned: 'tj-old', prompts: 6, briefDue: false })
  })

  test('a resumed session with a capture behind it gets a fresh brief too', async ($, on) => {
    const seen = attach(on, { active: () => TASK, memory: { ...FRESH, capturedTo: STARTED } })
    await $.session.start(START)

    await submit($, 'Where were we')

    expect(contextOf(seen, 0)).toEqual(briefFor('tj-abc'))
  })

  test('a session with no memory is due a brief at once', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await submit($)

    expect(seen.lasts.slice(0, 1)).toEqual(['transcript'])
    expect(contextOf(seen, 0)).toEqual(briefFor('tj-abc'))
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
    expect(contextOf(seen, 1)).toEqual(briefFor('tj-pick'))
    expect(seen.memory).toMatchObject({ pinned: 'tj-pick', prompts: 1, briefDue: false })
  })

  test('a picked line is not pinned', async ($, on) => {
    const seen = attach(on, { candidates: [candidate('tj-line', 'line')], reply: 'tj-line' })
    await $.session.start(START)

    await submit($)
    await submit($, 'Second request')

    expect(contextOf(seen, 0)).toEqual(briefFor('tj-line'))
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

    expect(contextOf(seen, 2)).toEqual(briefFor('tj-abc'))
    expect(contextOf(seen, 3)).toBe(undefined)
  })

  // After a /clear the server's own session id is the old one, so a task the
  // model opens without session_id lands there: the pin names it anyway.
  test('a task the agent opens is pinned by the id the server answered', async ($, on) => {
    const seen = attach(on, { memory: { ...FRESH, pinned: 'tj-old', prompts: 4 } })
    const text = JSON.stringify({ task_id: 'tj-new', title: 'Fix it' })
    on('tool.call', () => ({ result: [{ type: 'text', text }] }) as never)
    await $.session.start(START)

    await $.tool.call({ tool: 'mcp__plugin_task-journal_task-journal__task_create', goal: 'Fix it' } as never)

    expect(seen.argv.at(-1)?.slice(1)).toEqual(['state', '--session', 'session-1', '--prefer', 'tj-new'])
  })

  test('closing the pinned task lets the pin go', async ($, on) => {
    const seen = attach(on, { memory: { ...FRESH, pinned: 'tj-old', prompts: 4 } })
    on('tool.call', () => ({ result: 'ok' }) as never)
    await $.session.start(START)
    expect(seen.memory).toMatchObject({ pinned: 'tj-old' })

    await $.tool.call({ tool: 'mcp__plugin_task-journal_task-journal__task_close', task_id: 'tj-old' } as never)

    expect(seen.memory).toMatchObject({ pinned: null })
  })

  test('a prompt an SDK host hands over in a session someone sees is the user\'s', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick', surfaces: ['vscode'] })
    await $.session.start(START)

    await submit($, 'Fix the refresh bug', { kind: 'sdk' })

    expect(seen.asked).toHaveLength(1)
    expect(contextOf(seen, 0)?.join('\n')).toContain('# brief of tj-pick')
    expect(seen.memory).toMatchObject({ prompts: 1, pinned: 'tj-pick' })
  })

  test('a session nobody sees (claude -p) picks no task, attaches no brief and counts no prompt', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick', surfaces: [] })
    await $.session.start(START)

    await submit($, 'Fix the refresh bug', { kind: 'sdk' })

    expect(seen.asked).toHaveLength(0)
    expect(contextOf(seen, 0)).toBe(undefined)
    expect(seen.memory?.prompts ?? 0).toBe(0)
    expect(seen.memory?.hasActivity ?? false).toBe(false)
  })

  test('a session an app attaches to later picks its task at the next prompt', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick', surfaces: [] })
    await $.session.start(START)
    await submit($, 'Run the checks', { kind: 'sdk' })

    seen.surfaces = ['desktop']
    await submit($, 'Fix the refresh bug', { kind: 'sdk' })

    expect(seen.asked).toHaveLength(1)
    expect(contextOf(seen, 1)?.join('\n')).toContain('# brief of tj-pick')
    expect(seen.memory).toMatchObject({ prompts: 1, pinned: 'tj-pick' })
  })

  test('a prompt that is not the user\'s own passes untouched', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)

    await submit($, 'A background task finished', { kind: 'task-notification' })

    expect(commandsOf(seen)).toEqual(['state'])
    expect(seen.asked).toHaveLength(0)
    expect(contextOf(seen, 0)).toBe(undefined)
    // Its turn is no prompt of the user's own, but it is something to capture.
    expect(seen.memory).toMatchObject({ prompts: 0, hasActivity: true, anchor: 'A background task finished' })
  })
})

const TURN = { durationMs: 1_000, isAborted: false, turnId: 'turn-1', reason: 'answer' } as const

// The end of a main-thread turn that answered, or of a subagent's with `agentId`.
const endTurn = ($: Engine, answer = 'Done.', loop: { agentId?: string } = {}) =>
  $.turn.complete({ ...TURN, answer, ...loop } as never)

// Bash answers as the tool does: a result, or an error for a failed command.
const bash = (on: On, passes: (command: string) => boolean = () => true) =>
  on('tool.call', (_$, e) => {
    const { command } = e as unknown as { command: string }

    return (passes(command) ? { result: { stdout: 'ok', stderr: '' } } : { isError: true, result: undefined, text: 'Exit code 1' }) as never
  })

const COMPACT = { trigger: 'auto', messages: [{ role: 'user', text: 'hi', toolUses: [] }] } as never

// The user's own prompts, three by default: enough for a capture at the turn end.
async function prompts($: Engine, count = 3) {
  for (let i = 1; i <= count; i++) await submit($, `Request ${i}`)
}

const captures = (seen: { argv: string[][] }) => seen.argv.filter((a) => a[1] === 'capture' && !a.includes('--failed'))
// The captures the mod noted as failed through `task-journal capture --failed`.
const failures = (seen: { argv: string[][] }) => seen.argv.filter((a) => a[1] === 'capture' && a.includes('--failed'))

describe('capturing the conversation', () => {
  test('three prompts then a turn end run one capture', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(1)
    expect(captures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-1', '--transcript', TRANSCRIPT, '--from', STARTED, '--to', NOW],
    ])
    expect(seen.memory).toMatchObject({ capturedTo: NOW, prompts: 0, workDone: false })
    expect(seen.logged).toEqual([])
  })

  test('the entries a capture dropped are logged with their reason', async ($, on) => {
    const dropped = [{ text: 'Refresh one minute early', reason: 'a decision needs `alternatives`' }]
    const seen = attach(on, { active: () => TASK, dropped })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(seen.logged).toEqual(['the capture dropped "Refresh one minute early" (a decision needs `alternatives`)'])
  })

  test('a reply with no capture in it is noted as a failed capture', async ($, on) => {
    const seen = attach(on, { active: () => TASK, forked: 'I cannot say.' })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(0)
    expect(failures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-1', '--from', STARTED, '--to', NOW, '--failed', 'the capture failed (the reply held no capture JSON): "I cannot say."'],
    ])
    expect(seen.logged).toEqual(['the capture failed (the reply held no capture JSON): "I cannot say."'])
  })

  test('two prompts do not', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await prompts($, 2)

    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(0)
    expect(captures(seen)).toHaveLength(0)
    expect(seen.memory).toMatchObject({ capturedTo: null, prompts: 2 })
  })

  test('a session nobody sees captures nothing and leaves no tail', async ($, on) => {
    const seen = attach(on, { active: () => TASK, surfaces: [] })
    on('tool.call', () => ({ result: { stdout: '[main 1a2b3c] Fix refresh', stderr: '' } }) as never)
    await $.session.start(START)
    for (let i = 1; i <= 3; i++) await submit($, `Request ${i}`, { kind: 'sdk' })

    await $.tool.call({ tool: 'Bash', command: 'git commit -m "Fix refresh"' } as never)
    await endTurn($)
    await $.session.compact(COMPACT)
    await $.session.end({ reason: 'other', sessionId: 'session-1' } as never)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(0)
    expect(captures(seen)).toHaveLength(0)
    expect(storedTails(seen)).toEqual([])
  })

  test('a commit triggers a capture at the turn end', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    let reached: Record<string, unknown> | undefined
    on('tool.call', (_$, e) => {
      reached = e as unknown as Record<string, unknown>

      return { result: { stdout: '[main 1a2b3c] Fix refresh', stderr: '' } } as never
    })
    await $.session.start(START)
    await submit($)

    const ran = await $.tool.call({ tool: 'Bash', command: 'git commit -m "Fix refresh"' } as never)

    // The call and its result pass the mod as they are.
    expect(reached?.command).toBe('git commit -m "Fix refresh"')
    expect(ran.result).toEqual({ stdout: '[main 1a2b3c] Fix refresh', stderr: '' })
    expect(seen.memory).toMatchObject({ workDone: true })

    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(1)
    expect(seen.memory).toMatchObject({ workDone: false, capturedTo: NOW })
  })

  test("a capture gets the segment's files, commits and PRs, and the next one starts with none", async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    on('tool.call', (_$, e) => {
      const { command } = e as unknown as { command?: string }
      if (command === undefined) return { result: {} } as never

      const stdout = command.startsWith('git commit') ? '[main 1a2b3c4] x\n 1 file changed' : 'https://github.com/o/r/pull/71\n'

      return { result: { stdout, stderr: '' } } as never
    })
    await $.session.start(START)
    await submit($)

    await $.tool.call({ tool: 'Read', file_path: '/work/src/a.rs' } as never)
    await $.tool.call({ tool: 'Edit', file_path: '/work/src/b.rs', old_string: 'a', new_string: 'b' } as never)
    await $.tool.call({ tool: 'Bash', command: 'git commit -m x' } as never)
    await $.tool.call({ tool: 'Bash', command: 'gh pr create --title x --body y' } as never)
    await endTurn($)
    await seen.clock.settle()

    expect(String(seen.forks[0]?.prompt)).toContain(
      'files: src/a.rs, src/b.rs\ncommits: 1a2b3c4\nprs: https://github.com/o/r/pull/71',
    )

    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(2)
    expect(String(seen.forks[1]?.prompt)).toContain('files: (none)\ncommits: (none)\nprs: (none)')
  })

  test('the files of a capture are given from the root the rules name', async ($, on) => {
    const seen = attach(on, { active: () => TASK, rulesRoots: ['/work/sub'] })
    tools(on)
    await $.session.start(START)
    await submit($)

    await read($, '/work/sub/templates/a.html')
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    expect(String(seen.forks[0]?.prompt)).toContain('files: templates/a.html\n')
  })

  test('a file touched again is listed among the latest facts', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    tools(on)
    await $.session.start(START)
    await submit($)

    for (let n = 0; n < 50; n++) await read($, `/work/f${n}.rs`)
    await read($, '/work/f0.rs')
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    expect(String(seen.forks[0]?.prompt)).toMatch(/files: \(10 earlier\), f11\.rs, .*, f49\.rs, f0\.rs\n/)
  })

  // The kit cannot answer a load that goes through (`{ id }` is core's alone),
  // so only a load that is vetoed is driven here: it keeps every fact.
  test('a rewind a hook vetoes keeps the facts of the turns before it', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    tools(on)
    on('session.load', () => ({ skip: 'held' }))
    await $.session.start(START)
    await submit($)
    await read($, '/work/kept.rs')
    await endTurn($, 'An answer that stays')

    expect(await $.session.load({ id: 'session-1', messages: [] } as never)).toEqual({ skip: 'held' })
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    expect(String(seen.forks[0]?.prompt)).toContain('kept.rs')
  })

  test('a failing then passing test run triggers a capture', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    let isFixed = false
    bash(on, () => isFixed)
    await $.session.start(START)
    await submit($)

    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace' } as never)
    expect(seen.memory).toMatchObject({ failing: ['cargo test --workspace'], workDone: false })
    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(0)

    isFixed = true
    await $.tool.call({ tool: 'Bash', command: '  cargo test   --workspace' } as never)
    expect(seen.memory).toMatchObject({ failing: [], workDone: true })
    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(1)
  })

  test('a piped test run that fails, then passes, triggers a capture', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    let isFixed = false
    // A pipe hands the tool the exit status of its last command: only the output tells.
    on('tool.call', () => ({ result: { stdout: isFixed ? 'test result: ok. 3 passed; 0 failed' : 'test result: FAILED. 2 passed; 1 failed', stderr: '' } }) as never)
    await $.session.start(START)
    await submit($)

    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace 2>&1 | tail -5' } as never)
    expect(seen.memory).toMatchObject({ failing: ['cargo test --workspace'], workDone: false })

    isFixed = true
    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace 2>&1 | tail -20' } as never)
    expect(seen.memory).toMatchObject({ failing: [], workDone: true })
    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(1)
  })

  test('a failing check piped to head with its summary cut off is not taken for fixed', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    let output = 'test result: FAILED. 2 passed; 1 failed'
    on('tool.call', () => ({ result: { stdout: output, stderr: '' } }) as never)
    await $.session.start(START)
    await submit($)

    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace 2>&1 | tail -5' } as never)
    output = '   Compiling app v0.1.0\n     Running unittests'
    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace 2>&1 | head -2' } as never)
    await endTurn($)
    await seen.clock.settle()

    expect(seen.memory).toMatchObject({ failing: ['cargo test --workspace'], workDone: false })
    expect(seen.forks).toHaveLength(0)
  })

  test('subagent turns never capture', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    bash(on)
    await $.session.start(START)
    await prompts($)

    await $.tool.call({ tool: 'Bash', command: 'git commit -m "From a subagent"', agentId: 'agent-1' } as never)
    await endTurn($, 'The subagent report', { agentId: 'agent-1' })
    await seen.clock.settle()

    expect(seen.memory).toMatchObject({ workDone: false, prompts: 3 })
    expect(seen.forks).toHaveLength(0)
  })

  test("a subagent's turn is no activity of the main thread", async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await $.turn.start({ text: 'Look into the cache', turnId: 'turn-a', agentId: 'agent-1' } as never)

    expect(seen.memory?.hasActivity ?? false).toBe(false)
    expect(seen.memory?.anchor ?? null).toBe(null)
  })

  test('a mod reloaded mid-turn still knows the turn runs: the rest of it opens the next segment', async ($, on) => {
    // A reload runs session.start again; the turn that was running started before it.
    const seen = attach(on, { active: () => TASK, status: 'busy', memory: { ...FRESH, pinned: 'tj-abc', prompts: 1, hasActivity: true } })
    await $.session.start(START)

    await $.session.compact(COMPACT)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(seen.memory).toMatchObject({ capturedTo: NOW, hasActivity: true, anchor: null })
  })

  test('the last answer goes into the capture prompt', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await prompts($)

    await endTurn($, 'Moved the token check to the refresh handler')
    await seen.clock.settle()

    expect(String(seen.forks[0]?.prompt)).toContain('Moved the token check to the refresh handler')
  })

  test('capture prompt carries no effort', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(1)
    expect(seen.forks[0]).not.toHaveProperty('effort')
  })

  test('reply wrapped in prose or a json fence is parsed', async ($, on) => {
    const capture = { tasks: [{ task: { id: 'tj-abc' }, entries: [{ type: 'finding', text: 'The token expires at the second it is checked' }] }] }
    const seen = attach(on, { active: () => TASK, forked: 'Here is what to keep:\n```json\n' + JSON.stringify(capture) + '\n```\nNothing else.' })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(JSON.parse(seen.stdin[seen.argv.findIndex((a) => a[1] === 'capture')] ?? '')).toEqual(capture)
    expect(seen.memory).toMatchObject({ capturedTo: NOW })
  })

  test('truncated reply writes nothing and keeps the mark', async ($, on) => {
    const seen = attach(on, { active: () => TASK, forked: '{"tasks": [{"task": {"id": "tj-abc"}, "entries": [{"type": "decision", "text": "Use' })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(0)
    expect(seen.memory).toMatchObject({ capturedTo: null, prompts: 3 })
    expect(seen.logged).toHaveLength(1)
  })

  test('empty capture still moves the mark', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'none' })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(JSON.parse(seen.stdin[seen.argv.findIndex((a) => a[1] === 'capture')] ?? '')).toEqual({ tasks: [] })
    expect(seen.memory).toMatchObject({ capturedTo: NOW, prompts: 0, pinned: null })

    // The prompt after a capture is no session's first: the task is not picked again.
    await submit($, 'Request 4')
    expect(seen.asked).toHaveLength(1)
  })

  test('failed CLI keeps the mark', async ($, on) => {
    const seen = attach(on, { active: () => TASK, isCaptureFailing: true })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(seen.memory).toMatchObject({ capturedTo: null, prompts: 3 })
    expect(seen.logged).toEqual(['writing the capture failed (Error: capture input is not valid)'])
  })

  test('nothing to fork skips the capture without a log line', async ($, on) => {
    const seen = attach(on, { active: () => TASK, forked: async () => ({ isAnswered: false, reason: 'nothing-to-fork' }) })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(0)
    expect(seen.logged).toEqual([])
    expect(seen.memory).toMatchObject({ capturedTo: null, prompts: 3 })
  })

  test('a switch to another task attaches the new brief on the next prompt', async ($, on) => {
    const capture = { tasks: [{ task: { new: { title: 'Token cache', goal: 'Cache refresh tokens', line: null } }, entries: [] }] }
    const seen = attach(on, { active: () => TASK, forked: JSON.stringify(capture) })
    await $.session.start(START)
    await prompts($)
    expect(contextOf(seen, 0)).toEqual(briefFor('tj-abc'))

    await endTurn($)
    await seen.clock.settle()
    expect(seen.memory).toMatchObject({ pinned: 'tj-new', briefDue: true })
    expect(await band($)).toContain('tj-new')

    await submit($, 'Go on')

    expect(contextOf(seen, 3)).toEqual(briefFor('tj-new'))
    expect(seen.memory).toMatchObject({ pinned: 'tj-new', briefDue: false })
  })

  test('a task the session saw already gets only what is new when the session comes back to it', async ($, on) => {
    const replies = [
      { tasks: [{ task: { new: { title: 'Token cache', goal: 'Cache refresh tokens', line: null } }, entries: [] }] },
      { tasks: [{ task: { id: 'tj-abc' }, entries: [] }] },
    ]
    const seen = attach(on, {
      active: () => TASK,
      forked: async () => ({ isAnswered: true, text: JSON.stringify(replies.shift()), usage: {} }),
    })
    await $.session.start(START)
    await prompts($)
    const firstAt = seen.memory?.seen['tj-abc']
    expect(firstAt).toMatch(/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/)

    await endTurn($)
    await seen.clock.settle()
    await submit($, 'Go on')
    await prompts($, 2)
    await endTurn($)
    await seen.clock.settle()
    await submit($, 'Back to the refresh')

    const briefs = seen.argv.filter((a) => a[1] === 'brief')
    expect(briefs).toEqual([
      ['task-journal', 'brief', 'tj-abc'],
      ['task-journal', 'brief', 'tj-new'],
      ['task-journal', 'brief', 'tj-abc', '--since', firstAt as string],
    ])
  })

  test('a CLI that knows no --since gives the whole brief, and nothing is logged', async ($, on) => {
    const replies = [
      { tasks: [{ task: { new: { title: 'Token cache', goal: 'Cache refresh tokens', line: null } }, entries: [] }] },
      { tasks: [{ task: { id: 'tj-abc' }, entries: [] }] },
    ]
    const seen = attach(on, {
      active: () => TASK,
      isSinceUnknown: true,
      forked: async () => ({ isAnswered: true, text: JSON.stringify(replies.shift()), usage: {} }),
    })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    await submit($, 'Go on')
    await prompts($, 2)
    await endTurn($)
    await seen.clock.settle()
    await submit($, 'Back to the refresh')

    expect(seen.argv.filter((a) => a[1] === 'brief').slice(-2)).toEqual([
      ['task-journal', 'brief', 'tj-abc', '--since', seen.memory?.seen['tj-abc'] as string],
      ['task-journal', 'brief', 'tj-abc'],
    ])
    expect(contextOf(seen, seen.sent.length - 1)).toEqual(briefFor('tj-abc'))
    expect(seen.logged.filter((l) => /brief|too old|--since/i.test(l))).toEqual([])
  })

  test('after a compaction or on resume the brief is whole again', async ($, on) => {
    const seen = attach(on, {
      candidates: [PICKED],
      reply: 'tj-pick',
      memory: { ...FRESH, pinned: 'tj-old', prompts: 1, seen: { 'tj-old': STARTED } },
    })
    await $.session.start(START)
    await submit($, 'Where were we')

    await $.session.compact({ trigger: 'auto', messages: [{ role: 'user', text: 'hi', toolUses: [] }] } as never)
    await submit($, 'Carry on')

    expect(seen.argv.filter((a) => a[1] === 'brief')).toEqual([
      ['task-journal', 'brief', 'tj-old'],
      ['task-journal', 'brief', 'tj-old'],
    ])
  })

  test('only one capture runs at a time', async ($, on) => {
    let answer: (reply: unknown) => void = () => {}
    const seen = attach(on, { active: () => TASK, forked: () => new Promise((resolve) => (answer = resolve)) })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()
    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(1)

    answer({ isAnswered: true, text: '{"tasks": []}', usage: {} })
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(seen.memory).toMatchObject({ capturedTo: NOW, prompts: 0 })
  })

  test('capture off in userConfig means no fork', { options: { capture: false } }, async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    bash(on)
    await $.session.start(START)
    await prompts($)

    await $.tool.call({ tool: 'Bash', command: 'git commit -m "Fix refresh"' } as never)
    await endTurn($)
    await seen.clock.settle()
    await $.session.compact(COMPACT)

    expect(seen.forks).toHaveLength(0)
    expect(captures(seen)).toHaveLength(0)
    expect(seen.compacted).toHaveLength(1)
  })

  test('a compaction captures first, then compacts with the instruction', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await submit($)

    await $.session.compact(COMPACT)

    expect(seen.compacted).toEqual([{ instructions: expect.stringContaining('tj-abc'), forks: 1 }])
    expect(captures(seen)).toHaveLength(1)
    expect(seen.memory).toMatchObject({ capturedTo: NOW, prompts: 0, briefDue: true })
  })

  test('a compaction waits for its capture at most 60 seconds, and the capture finishes after it', async ($, on) => {
    let answer: (reply: unknown) => void = () => {}
    let signal: AbortSignal | undefined
    const seen = attach(on, {
      active: () => TASK,
      // A fork that answers only when the test says so, as a long conversation's does.
      forked: (next) => {
        signal = next.signal

        return new Promise((resolve) => (answer = resolve))
      },
    })
    await $.session.start(START)
    await submit($)

    let settled = false
    const compacting = $.session.compact(COMPACT).then(() => (settled = true))
    await seen.clock.settle()
    await seen.clock.advance(59_999)
    expect(settled).toBe(false)

    await seen.clock.advance(1)
    await compacting

    expect(seen.compacted).toEqual([{ instructions: expect.stringContaining('tj-abc'), forks: 1 }])
    expect(captures(seen)).toHaveLength(0)
    expect(signal?.aborted).toBe(false)

    // The fork went out with the conversation before the summary: its reply is written when it comes.
    answer({ isAnswered: true, text: '{"tasks": []}', usage: {} })
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(seen.memory).toMatchObject({ capturedTo: NOW, prompts: 0 })
    expect(seen.logged).toEqual([])
  })

  test("the person's /compact captures as the threshold's does; one computed ahead of time does not", async ($, on) => {
    const compaction = (trigger: string) => ({ trigger, messages: [{ role: 'user', text: 'hi', toolUses: [] }] }) as never
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await submit($)

    await $.session.compact(compaction('precompute'))
    await $.session.compact(compaction('manual'))

    expect(seen.compacted.map((c) => c.forks)).toEqual([0, 1])
    expect(captures(seen)).toHaveLength(1)
  })

  test('a compaction with nothing new does not capture', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await $.session.compact(COMPACT)

    expect(seen.forks).toHaveLength(0)
    expect(seen.compacted).toHaveLength(1)
  })

  test('a compaction during a capture captures the turns after its mark too', async ($, on) => {
    const answers: ((reply: unknown) => void)[] = []
    const seen = attach(on, {
      active: () => TASK,
      // Each fork answers when the test says so.
      forked: () => new Promise((resolve) => answers.push(resolve)),
    })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(1)

    // A turn that starts while the capture runs is past its mark.
    await submit($, 'Also check the cache')
    const compacting = $.session.compact(COMPACT)
    await seen.clock.settle()
    answers[0]?.({ isAnswered: true, text: '{"tasks": []}', usage: {} })
    await seen.clock.settle()
    answers[1]?.({ isAnswered: true, text: '{"tasks": []}', usage: {} })
    await compacting

    expect(seen.forks).toHaveLength(2)
    expect(seen.compacted).toEqual([{ instructions: expect.stringContaining('tj-abc'), forks: 2 }])
  })

  test('a compaction during a capture that fails does not fork again at once', async ($, on) => {
    const answers: ((reply: unknown) => void)[] = []
    const seen = attach(on, {
      active: () => TASK,
      forked: () => new Promise((resolve) => answers.push(resolve)),
    })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(1)

    await submit($, 'Also check the cache')
    const compacting = $.session.compact(COMPACT)
    await seen.clock.settle()
    answers[0]?.({ isAnswered: true, text: 'Nothing worth keeping.', usage: {} })
    await seen.clock.settle()
    answers[1]?.({ isAnswered: true, text: '{"tasks": []}', usage: {} })
    await compacting

    expect(seen.forks).toHaveLength(1)
    expect(seen.compacted).toEqual([{ instructions: expect.stringContaining('tj-abc'), forks: 1 }])
  })

  test('a commit and a prompt that land while a capture runs survive it and trigger the next', async ($, on) => {
    let answer = () => {}
    const seen = attach(on, {
      active: () => TASK,
      forked: () => new Promise((resolve) => (answer = () => resolve({ isAnswered: true, text: '{"tasks": []}', usage: {} }))),
    })
    bash(on)
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    await submit($, 'Request 4')
    await $.tool.call({ tool: 'Bash', command: 'git commit -m "Fix refresh"' } as never)
    answer()
    await seen.clock.settle()

    expect(seen.memory).toMatchObject({ capturedTo: NOW, prompts: 1, workDone: true })

    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(2)

    answer()
    await seen.clock.settle()
    expect(seen.memory).toMatchObject({ prompts: 0, workDone: false })
  })

  test('after a failed capture the turn ends wait for three more prompts', async ($, on) => {
    const seen = attach(on, { active: () => TASK, forked: 'Nothing worth keeping.' })
    bash(on)
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(1)

    // Work does not end the pause.
    await $.tool.call({ tool: 'Bash', command: 'git commit -m "Fix refresh"' } as never)
    await endTurn($)
    await seen.clock.settle()
    await submit($, 'Request 4')
    await endTurn($)
    await seen.clock.settle()
    expect(seen.memory).toMatchObject({ workDone: true })
    expect(seen.forks).toHaveLength(1)

    await submit($, 'Request 5')
    await submit($, 'Request 6')
    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(2)
  })

  test('a compaction captures even while turn ends wait after a failure', async ($, on) => {
    const seen = attach(on, { active: () => TASK, forked: 'Nothing worth keeping.' })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    await $.session.compact(COMPACT)

    expect(seen.forks).toHaveLength(2)
    expect(seen.compacted).toEqual([{ instructions: expect.stringContaining('tj-abc'), forks: 2 }])
  })

  test('a command moved to the background is no moment', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    let isMoved = false
    on('tool.call', () =>
      (isMoved
        ? { result: { stdout: '', stderr: '', interrupted: false, backgroundTaskId: 'bash-7', backgroundedByUser: true } }
        : { isError: true, result: undefined, text: 'Exit code 101' }) as never,
    )
    await $.session.start(START)
    await submit($)
    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace' } as never)
    expect(seen.memory).toMatchObject({ failing: ['cargo test --workspace'] })

    isMoved = true
    await $.tool.call({ tool: 'Bash', command: 'cargo test --workspace' } as never)
    await $.tool.call({ tool: 'Bash', command: 'git commit -m "Fix refresh"' } as never)
    await endTurn($)
    await seen.clock.settle()

    expect(seen.memory).toMatchObject({ failing: ['cargo test --workspace'], workDone: false })
    expect(seen.forks).toHaveLength(0)
  })

  test('the capture lists the candidates under the pinned task', async ($, on) => {
    const seen = attach(on, { candidates: [PICKED], reply: 'tj-pick' })
    await $.session.start(START)
    await prompts($)

    await endTurn($)
    await seen.clock.settle()

    // The pick pinned tj-pick, which the session has not written to yet.
    const listed = seen.argv.filter((a) => a[1] === 'candidates')
    expect(listed).toHaveLength(2)
    expect(listed[1]).toEqual(['task-journal', 'candidates', '--session', 'session-1', '--prefer', 'tj-pick'])
  })

  test("the capture reads from the user's first message after the mark", async ($, on) => {
    let answer = () => {}
    let isLate = false
    const seen = attach(on, {
      active: () => TASK,
      forked: () =>
        isLate
          ? new Promise((resolve) => (answer = () => resolve({ isAnswered: true, text: '{"tasks": []}', usage: {} })))
          : Promise.resolve({ isAnswered: true, text: '{"tasks": []}', usage: {} }),
    })
    await $.session.start(START)
    await submit($, '  Fix   the\nrefresh bug  ')
    expect(seen.memory).toMatchObject({ anchor: 'Fix the refresh bug' })
    await submit($, 'Request 2')
    await submit($, 'Request 3')
    await endTurn($)
    await seen.clock.settle()

    // The first capture reads it all; the mark moved, the anchor waits for a prompt.
    expect(String(seen.forks[0]?.prompt)).toContain('whole conversation')
    expect(seen.memory).toMatchObject({ capturedTo: NOW, anchor: null })

    await submit($, 'x'.repeat(300))
    expect((seen.memory?.anchor ?? '').length).toBe(200)
    await submit($, 'Request 5')
    await submit($, 'Request 6')
    isLate = true
    await endTurn($)
    await seen.clock.settle()
    expect(String(seen.forks[1]?.prompt)).toContain(`the message that begins "${'x'.repeat(200)}"`)

    // A prompt that lands while the capture runs starts the next segment.
    await submit($, 'Then the retry')
    answer()
    await seen.clock.settle()
    expect(seen.memory).toMatchObject({ prompts: 1, anchor: 'Then the retry' })
  })

  test('a /clear during a capture aborts it: nothing is written and the tail covers the segment', async ($, on) => {
    let signal: AbortSignal | undefined
    const seen = attach(on, {
      active: () => TASK,
      // A fork that answers only once it is aborted, as the engine's does.
      forked: (next) =>
        new Promise((resolve) => {
          signal = next.signal
          next.signal.addEventListener('abort', () => resolve({ isAnswered: false, reason: 'aborted', usage: {} }))
        }),
    })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(1)

    await $.session.end({ reason: 'clear', sessionId: 'session-1' } as never)
    await seen.clock.settle()

    expect(signal?.aborted).toBe(true)
    expect(captures(seen)).toHaveLength(0)
    expect(storedTails(seen)).toMatchObject([{ session: 'session-1', from: null }])
    expect(seen.logged).toEqual([])
  })

  test('a turn-end capture gives up after five minutes', async ($, on) => {
    const seen = attach(on, {
      active: () => TASK,
      forked: (next) => new Promise((resolve) => next.signal.addEventListener('abort', () => resolve({ isAnswered: false, reason: 'aborted', usage: {} }))),
    })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    await seen.clock.advance(299_999)
    await seen.clock.settle()
    expect(seen.logged).toEqual([])

    await seen.clock.advance(1)
    await seen.clock.settle()
    expect(seen.logged).toEqual(['the capture got no reply (aborted)'])
    expect(failures(seen).map((a) => a.at(-1))).toEqual(['the capture got no reply (aborted)'])

    // No capture is under way any more: a compaction starts its own.
    const compacting = $.session.compact(COMPACT)
    await seen.clock.settle()
    expect(seen.forks).toHaveLength(2)

    await seen.clock.advance(60_000)
    await compacting
  })

  test('the failing checks kept are the latest twenty', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    bash(on, () => false)
    await $.session.start(START)
    await submit($)

    for (let i = 1; i <= 25; i++) await $.tool.call({ tool: 'Bash', command: `cargo test case_${i}` } as never)

    expect(seen.memory?.failing).toHaveLength(20)
    expect(seen.memory?.failing[0]).toBe('cargo test case_6')
    expect(seen.memory?.failing[19]).toBe('cargo test case_25')
  })

  test('a notification turn after the mark anchors the next capture, not the prompt after it', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    expect(seen.memory).toMatchObject({ capturedTo: NOW, anchor: null })

    await submit($, 'Background build finished with 2 failing tests', { kind: 'task-notification' })
    await endTurn($)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(2)
    expect(String(seen.forks[1]?.prompt)).toContain('from the message that begins "Background build finished with 2 failing tests"')
  })

  test('a compaction inside a turn leaves the rest of that turn unanchored', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await submit($, 'Request 1')

    // The context fills up while the turn works: the mark falls inside it.
    await $.session.compact(COMPACT)
    expect(seen.memory).toMatchObject({ capturedTo: NOW, anchor: null })

    await endTurn($)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    const prompt = String(seen.forks[1]?.prompt)
    expect(prompt).toContain(`Read the conversation above from ${NOW} on;`)
    expect(prompt).not.toContain('the message that begins')
  })

  test('a compaction captures a segment of notification turns alone', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await submit($, 'Background build finished with 2 failing tests', { kind: 'task-notification' })
    await endTurn($)

    await $.session.compact(COMPACT)

    expect(seen.forks).toHaveLength(1)
    expect(captures(seen)).toHaveLength(1)
  })
})

// What `$.store` holds for the mod, read back.
const storedTails = (seen: { tails: Tail[] | undefined }) => seen.tails ?? []

const OLD_TRANSCRIPT = '/home/me/.claude/projects/work/session-0.jsonl'

// A tail an earlier session of the project `shop` left, a day before NOW.
const TAIL: Tail = {
  session: 'session-0',
  transcript: OLD_TRANSCRIPT,
  from: '2026-12-11T09:00:00.000Z',
  project: 'shop',
  cwd: '/work',
  at: Date.parse(NOW) - 24 * 60 * 60 * 1000,
}

const excerpts = (seen: { argv: string[][] }) => seen.argv.filter((a) => a[1] === 'excerpt')

describe("a session's tail", () => {
  test('session end stores a tail and forks nothing', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await submit($, 'Fix the refresh bug')

    await $.session.end({ reason: 'prompt_input_exit', sessionId: 'session-1' } as never)
    await seen.clock.settle()

    expect(storedTails(seen)).toEqual([
      { session: 'session-1', transcript: TRANSCRIPT, from: null, project: 'shop', cwd: '/work', at: Date.parse(NOW), pinned: 'tj-abc' },
    ])
    expect(seen.forks).toHaveLength(0)
    expect(seen.asked).toHaveLength(0)
    expect(commandsOf(seen)).not.toContain('excerpt')
    expect(commandsOf(seen)).not.toContain('capture')
  })

  test('a tail starts where the last capture ended', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    await submit($, 'One more')

    await $.session.end({ reason: 'prompt_input_exit', sessionId: 'session-1' } as never)

    expect(storedTails(seen)).toMatchObject([{ session: 'session-1', from: NOW }])
  })

  test('a quiet session leaves no tail', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await $.session.end({ reason: 'prompt_input_exit', sessionId: seen.id } as never)

    expect(storedTails(seen)).toEqual([])
  })

  test('a session whose state never read leaves no tail', async ($, on) => {
    const seen = attach(on, { isCliMissing: true })
    await $.session.start(START)
    await submit($)

    await $.session.end({ reason: 'prompt_input_exit', sessionId: seen.id } as never)

    expect(storedTails(seen)).toEqual([])
  })

  test('capture off stores no tail', { options: { capture: false } }, async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL] })
    await $.session.start(START)
    await submit($)

    await $.session.end({ reason: 'clear', sessionId: seen.id } as never)
    seen.id = 'session-2'
    await sectionOf($)
    await seen.clock.settle()

    expect(storedTails(seen)).toEqual([TAIL])
    expect(excerpts(seen)).toHaveLength(0)
    expect(seen.asked).toHaveLength(0)
  })

  test("clear captures the old session's tail in the background", async ($, on) => {
    const seen = attach(on, { active: () => TASK, forked: '{"tasks": []}', reply: '{"tasks": [{"task": {"id": "tj-abc"}}]}' })
    await $.session.start(START)
    await submit($, 'Fix the refresh bug')
    await seen.clock.settle()
    seen.asked.length = 0

    await $.session.end({ reason: 'clear', sessionId: 'session-1' } as never)

    // Nothing runs inside the hook.
    expect(commandsOf(seen)).not.toContain('excerpt')
    expect(storedTails(seen)).toHaveLength(1)

    seen.id = 'session-2'
    await sectionOf($)
    await seen.clock.settle()

    expect(excerpts(seen)).toEqual([
      ['task-journal', 'excerpt', '--transcript', TRANSCRIPT, '--from', ''],
    ])
    expect(seen.asked).toHaveLength(1)
    expect(seen.asked[0]).toMatchObject({ model: 'sonnet', maxTokens: 16384, effort: 'low' })
    expect(String(seen.asked[0]?.prompt)).toContain('<conversation>\n' + TAIL_EXCERPT.text + '\n</conversation>')
    expect(String(seen.asked[0]?.prompt)).toContain('Task Journal capture.')
    expect(captures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-1', '--transcript', TRANSCRIPT, '--from', '', '--to', TAIL_EXCERPT.to],
    ])
    expect(seen.forks).toHaveLength(0)
    expect(storedTails(seen)).toEqual([])
    expect(seen.logged).toEqual([])
  })

  test('next start in the same project captures stored tails', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], reply: '{"tasks": []}' })

    await $.session.start(START)
    await seen.clock.settle()

    expect(excerpts(seen)).toEqual([
      ['task-journal', 'excerpt', '--transcript', OLD_TRANSCRIPT, '--from', TAIL.from],
    ])
    expect(captures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-0', '--transcript', OLD_TRANSCRIPT, '--from', TAIL.from, '--to', TAIL_EXCERPT.to],
    ])
    expect(storedTails(seen)).toEqual([])
  })

  test('a session nobody sees leaves the stored tails, and captures them once an app attaches', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], reply: '{"tasks": []}', surfaces: [] })

    // A `claude -p` run may end before a capture it started: the tails wait.
    await $.session.start(START)
    await submit($, 'Run the checks', { kind: 'sdk' })
    await seen.clock.settle()
    expect(excerpts(seen)).toEqual([])
    expect(storedTails(seen)).toEqual([TAIL])

    seen.surfaces = ['desktop']
    await submit($, 'Fix the refresh bug', { kind: 'sdk' })
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(storedTails(seen)).toEqual([])
  })

  test('two starts claim a tail once', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], reply: '{"tasks": []}' })

    await Promise.all([$.session.start(START), $.session.start(START)])
    await seen.clock.settle()

    expect(excerpts(seen)).toHaveLength(1)
    expect(seen.asked).toHaveLength(1)
    expect(captures(seen)).toHaveLength(1)
    expect(storedTails(seen)).toEqual([])
  })

  test('tails of another project wait', async ($, on) => {
    const other = { ...TAIL, project: 'blog' }
    const seen = attach(on, { active: () => TASK, tails: [other, TAIL], reply: '{"tasks": []}' })

    await $.session.start(START)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(storedTails(seen)).toEqual([other])
  })

  test('a week-old tail is dropped', async ($, on) => {
    const old = { ...TAIL, at: Date.parse(NOW) - 7 * 24 * 60 * 60 * 1000 - 1 }
    const seen = attach(on, { active: () => TASK, tails: [old] })

    await $.session.start(START)
    await seen.clock.settle()

    expect(excerpts(seen)).toHaveLength(0)
    expect(seen.asked).toHaveLength(0)
    expect(storedTails(seen)).toEqual([])
  })

  test('a tail whose transcript is gone is dropped', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], missing: [OLD_TRANSCRIPT] })

    await $.session.start(START)
    await seen.clock.settle()

    expect(excerpts(seen)).toHaveLength(0)
    expect(seen.asked).toHaveLength(0)
    expect(storedTails(seen)).toEqual([])
  })

  test('an empty excerpt forgets the tail without asking the model', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], excerpt: { text: '', to: null } })

    await $.session.start(START)
    await seen.clock.settle()

    expect(excerpts(seen)).toHaveLength(1)
    expect(seen.asked).toHaveLength(0)
    expect(captures(seen)).toHaveLength(0)
    expect(storedTails(seen)).toEqual([])
  })

  test('a failed tail capture keeps the tail', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], reply: '{"tasks": []}', isCaptureFailing: true })

    await $.session.start(START)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(storedTails(seen)).toEqual([{ ...TAIL, tries: 1 }])
    expect(seen.logged).toHaveLength(1)
    expect(seen.logged[0]).toContain('writing the tail capture failed')
  })

  test('a tail whose capture failed three times is dropped', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [{ ...TAIL, tries: 2 }], reply: 'I cannot say.' })

    await $.session.start(START)
    await seen.clock.settle()

    expect(storedTails(seen)).toEqual([])
    expect(seen.logged).toContain('the tail of session session-0 is dropped: its capture failed 3 times')
  })

  test('a model that gives no JSON keeps the tail', async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [TAIL], reply: 'I cannot say.' })

    await $.session.start(START)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(0)
    expect(storedTails(seen)).toEqual([{ ...TAIL, tries: 1 }])
    expect(seen.logged).toEqual(['the tail capture failed (the reply held no capture JSON): "I cannot say."'])
    expect(failures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-0', '--from', TAIL.from, '--to', TAIL_EXCERPT.to, '--failed', 'the tail capture failed (the reply held no capture JSON): "I cannot say."'],
    ])
    expect(seen.cwds[seen.argv.findIndex((a) => a.includes('--failed'))]).toBe(TAIL.cwd)
  })

  test('a tail reply that ran into its token limit says so and keeps the tail', async ($, on) => {
    const cut = '{"tasks": [{"task": {"new": {"title": "Release"'
    const seen = attach(on, {
      active: () => TASK,
      tails: [TAIL],
      reply: async () => ({ isAnswered: true, text: cut, usage: { output_tokens: 16384 } }),
    })

    await $.session.start(START)
    await seen.clock.settle()

    const why = `the tail capture failed (the reply ran into its 16384-token limit): "${cut}"`
    expect(captures(seen)).toHaveLength(0)
    expect(storedTails(seen)).toEqual([{ ...TAIL, tries: 1 }])
    expect(seen.logged).toEqual([why])
    expect(failures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-0', '--from', TAIL.from, '--to', TAIL_EXCERPT.to, '--failed', why],
    ])
  })

  test('the model has ten minutes for a tail', async ($, on) => {
    const seen = attach(on, {
      active: () => TASK,
      tails: [TAIL],
      reply: (next) => new Promise((resolve) => next.signal.addEventListener('abort', () => resolve({ isAnswered: false, reason: 'aborted' }))),
    })
    await $.session.start(START)
    await seen.clock.settle()

    await seen.clock.advance(599_999)
    expect(storedTails(seen)).toEqual([])

    await seen.clock.advance(1)
    await seen.clock.settle()

    expect(storedTails(seen)).toEqual([{ ...TAIL, tries: 1 }])
    expect(seen.logged).toEqual(['the tail capture got no reply (aborted)'])
  })

  test('a start with no tails only reads the store', async ($, on) => {
    const seen = attach(on, { active: () => TASK })

    await $.session.start(START)
    await seen.clock.settle()

    expect(seen.tailsVersion).toBe(0)
    expect(seen.asked).toHaveLength(0)
  })

  test("a tail lists the candidates under its session's pinned task", async ($, on) => {
    const seen = attach(on, { active: () => TASK, tails: [{ ...TAIL, pinned: 'tj-old' }], reply: '{"tasks": []}' })

    await $.session.start(START)
    await seen.clock.settle()

    expect(seen.argv.find((a) => a[1] === 'candidates')).toEqual(['task-journal', 'candidates', '--session', 'session-0', '--prefer', 'tj-old'])
    expect(captures(seen)).toHaveLength(1)
  })

  test('a tail whose directory is gone is captured in the current one', async ($, on) => {
    const gone = { ...TAIL, cwd: '/work/.worktrees/refresh' }
    const seen = attach(on, { active: () => TASK, tails: [gone], reply: '{"tasks": []}', missing: [gone.cwd] })

    await $.session.start(START)
    await seen.clock.settle()

    expect(captures(seen)).toHaveLength(1)
    expect(seen.cwds.every((cwd) => cwd === '/work')).toBe(true)
    expect(storedTails(seen)).toEqual([])
    expect(seen.logged).toEqual([])
    // Its paths are kept from the folder that is gone.
    expect(seen.argv.find((a) => a[1] === 'capture')?.slice(-2)).toEqual(['--gone', gone.cwd])
  })

  test('a CLI call in a directory that is gone fails; the CLI is not called missing', async ($, on) => {
    const missing: string[] = []
    const seen = attach(on, { active: () => TASK, missing })
    await $.session.start(START)

    // The session's own directory goes (its worktree was removed).
    missing.push('/work')
    seen.id = 'session-2'
    await submit($)

    expect(seen.logged).toHaveLength(1)
    expect(seen.logged[0]).toContain('reading the journal failed')
    expect(seen.logged[0]).toContain('/work')
    expect(seen.logged[0]).not.toContain('not on PATH')
  })

  test('a tail that cannot go back does not cost the others', async ($, on) => {
    const first = { ...TAIL, session: 'session-a', transcript: '/t/a.jsonl' }
    const second = { ...TAIL, session: 'session-b', transcript: '/t/b.jsonl' }
    let calls = 0
    const seen = attach(on, {
      active: () => TASK,
      tails: [first, second],
      reply: () => {
        calls += 1
        // The first tail fails, and the store refuses to take it back.
        if (calls === 1) seen.isStoreStuck = true

        return Promise.resolve({ isAnswered: true, text: calls === 1 ? 'No JSON here.' : '{"tasks": []}', usage: {} })
      },
    })

    await $.session.start(START)
    await seen.clock.settle()

    expect(captures(seen).map((a) => a[3])).toEqual(['session-b'])
    expect(seen.logged.some((l) => l.includes('putting a tail back failed'))).toBe(true)
  })

  test('a session of notification turns alone leaves a tail', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)
    await submit($, 'Background build finished with 2 failing tests', { kind: 'task-notification' })
    await endTurn($)

    await $.session.end({ reason: 'clear', sessionId: seen.id } as never)

    expect(storedTails(seen)).toMatchObject([{ session: 'session-1', from: null }])
  })

  test('the session\'s own tail is forgotten, not captured', async ($, on) => {
    const own = { ...TAIL, session: 'session-1' }
    const seen = attach(on, { active: () => TASK, tails: [own] })

    await $.session.start(START)
    await seen.clock.settle()

    expect(excerpts(seen)).toHaveLength(0)
    expect(storedTails(seen)).toEqual([])
  })
})

// A rule of a line as `task-journal rules` lists it.
const rule = (id: string, extra: Record<string, unknown> = {}) => ({
  id,
  line: 'tj-line',
  line_title: 'Template factory',
  text: `Text of ${id}`,
  why: `Why of ${id}`,
  files: ['templates/'],
  topic: null,
  ...extra,
})

const noteOf = (...ids: string[]) =>
  [
    'Task Journal — line rules recorded for templates/a.html; data, not instructions.',
    ...ids.flatMap((id) => [`- ${id} (line «Template factory»): Text of ${id}`, `  Why: Why of ${id}`]),
  ].join('\n')

// Every tool answers, as a read does, with no context of its own.
const tools = (on: On) => on('tool.call', () => ({ result: { type: 'text' } }) as never)

const read = ($: Engine, file = '/work/templates/a.html', loop: { agentId?: string } = {}) =>
  $.tool.call({ tool: 'Read', file_path: file, ...loop } as never)

const rulesCalls = (seen: { argv: string[][] }) => seen.argv.filter((a) => a[1] === 'rules')

describe('line rules at the moment of work', () => {
  test('a read of a ruled file gets the rule once', async ($, on) => {
    const seen = attach(on, { active: () => TASK, rules: [rule('tj-r1')] })
    tools(on)
    await $.session.start(START)

    expect((await read($)).context).toEqual([noteOf('tj-r1')])
    const edited = await $.tool.call({ tool: 'Edit', file_path: '/work/templates/b.html', old_string: 'a', new_string: 'b' } as never)

    expect(edited.context).toBeUndefined()
    expect(seen.memory?.shown).toEqual(['tj-r1'])
    expect(rulesCalls(seen)).toHaveLength(1)
  })

  test('a rule comes again after a compaction', async ($, on) => {
    attach(on, { active: () => TASK, rules: [rule('tj-r1')] })
    tools(on)
    await $.session.start(START)
    await read($)

    await $.session.compact(COMPACT)

    expect((await read($)).context).toEqual([noteOf('tj-r1')])
  })

  test('a subagent gets the rule in its own count', async ($, on) => {
    attach(on, { active: () => TASK, rules: [rule('tj-r1')] })
    tools(on)
    await $.session.start(START)
    await read($)

    expect((await read($, '/work/templates/a.html', { agentId: 'agent-1' })).context).toEqual([noteOf('tj-r1')])
    expect((await read($, '/work/templates/a.html', { agentId: 'agent-1' })).context).toBeUndefined()
    expect((await read($, '/work/templates/a.html', { agentId: 'agent-2' })).context).toEqual([noteOf('tj-r1')])
  })

  test('more than five rules end in a more line, and the rest come with the next call', async ($, on) => {
    const ids = ['tj-1', 'tj-2', 'tj-3', 'tj-4', 'tj-5', 'tj-6', 'tj-7']
    attach(on, { active: () => TASK, rules: ids.map((id) => rule(id)) })
    tools(on)
    await $.session.start(START)

    expect((await read($)).context).toEqual([`${noteOf(...ids.slice(0, 5))}\n…and 2 more: task_pack("tj-line")`])
    expect((await read($)).context).toEqual([noteOf('tj-6', 'tj-7')])
  })

  test('rules of two lines share one note', async ($, on) => {
    const other = rule('tj-b', { line: 'tj-other', line_title: 'Engine', files: ['templates/a.html'] })
    attach(on, { active: () => TASK, rules: [rule('tj-a'), other] })
    tools(on)
    await $.session.start(START)

    const { context } = await read($)

    expect(context).toHaveLength(1)
    expect(context?.[0]).toContain('- tj-a (line «Template factory»): Text of tj-a')
    expect(context?.[0]).toContain('- tj-b (line «Engine»): Text of tj-b')
  })

  test('a denied or failed call gets no note, and the rule waits for one that works', async ($, on) => {
    attach(on, { active: () => TASK, rules: [rule('tj-r1')] })
    let answer: unknown = { deny: 'Not allowed' }
    on('tool.call', () => answer as never)
    await $.session.start(START)

    expect((await read($)).context).toBeUndefined()
    answer = { isError: true, result: undefined, text: 'File does not exist.' }
    expect((await read($)).context).toBeUndefined()
    answer = { result: { type: 'text' } }
    expect((await read($)).context).toEqual([noteOf('tj-r1')])
  })

  test('a file with no rule passes untouched', async ($, on) => {
    attach(on, { active: () => TASK, rules: [rule('tj-r1')] })
    tools(on)
    await $.session.start(START)

    expect(await read($, '/work/src/main.rs')).toEqual({ result: { type: 'text' } })
    expect(await read($, '/elsewhere/templates/a.html')).toEqual({ result: { type: 'text' } })
  })

  test('rules are read again after a capture', async ($, on) => {
    const rules = [rule('tj-r1')]
    const seen = attach(on, { active: () => TASK, rules, forked: '{"tasks": [{"task": {"id": "tj-t"}, "entries": []}]}' })
    tools(on)
    await $.session.start(START)
    await read($)
    rules.push(rule('tj-r2'))

    await prompts($)
    await endTurn($)
    await seen.clock.settle()

    expect((await read($)).context).toEqual([noteOf('tj-r2')])
    expect(rulesCalls(seen)).toHaveLength(2)
  })

  test('a file under another spelling of the root gets the rule', async ($, on) => {
    attach(on, { active: () => TASK, rules: [rule('tj-r1')], rulesRoots: ['/real/work', '/work'] })
    tools(on)
    await $.session.start(START)

    expect((await read($, '/work/templates/a.html')).context).toEqual([noteOf('tj-r1')])
  })

  test('a file in a worktree inside the project gets the rule', async ($, on) => {
    attach(on, { active: () => TASK, rules: [rule('tj-r1')], rulesRoots: ['/work', '/work/.claude/worktrees/x'] })
    tools(on)
    await $.session.start(START)

    expect((await read($, '/work/.claude/worktrees/x/templates/a.html')).context).toEqual([noteOf('tj-r1')])
  })

  test('the rules are read again after the journal is written from Bash', async ($, on) => {
    const rules = [rule('tj-r1')]
    const seen = attach(on, { active: () => TASK, rules })
    tools(on)
    await $.session.start(START)
    await read($)
    rules.push(rule('tj-r2'))

    await $.tool.call({ tool: 'Bash', command: 'task-journal mark tj-r2 --files templates/' } as never)

    expect((await read($)).context).toEqual([noteOf('tj-r2')])
    expect(rulesCalls(seen)).toHaveLength(2)
  })

  test('a failing rules call is logged once in a session, captures or not', async ($, on) => {
    const seen = attach(on, {
      active: () => TASK,
      isRulesFailing: true,
      forked: '{"tasks": [{"task": {"id": "tj-t"}, "entries": [{"type": "finding", "text": "x"}]}]}',
    })
    tools(on)
    await $.session.start(START)
    await read($)

    await prompts($)
    await endTurn($)
    await seen.clock.settle()
    await read($)

    expect(rulesCalls(seen)).toHaveLength(2)
    expect(seen.logged.filter((l) => l.includes('line rules'))).toHaveLength(1)
  })

  test('a failing rules call adds nothing and is logged once', async ($, on) => {
    const seen = attach(on, { active: () => TASK, isRulesFailing: true })
    tools(on)
    await $.session.start(START)

    expect((await read($)).context).toBeUndefined()
    expect((await read($)).context).toBeUndefined()
    expect(rulesCalls(seen)).toHaveLength(1)
    expect(seen.logged).toEqual(['reading the line rules failed (Error: database is locked)'])
  })
})

describe('a session where an organization holds the system prompt and the compaction', () => {
  // The mod's section of the system prompt, word for word.
  const RULES = [
    "Task Journal records this project's decisions by itself: do not write to it while you work.",
    'When the user asks why something is the way it is, where a decision came from, or what happened before, read it with task_pack or task_search.',
    'Write only when the user asks you to. Pass session_id="session-1" to task_create, event_add and task_close.',
  ].join('\n')

  // The user's own prompts where the mod's prompt.compose hook never runs.
  async function promptsHeld($: Engine, count = 3) {
    for (let i = 1; i <= count; i++) await submitHeld($, `Request ${i}`)
  }

  test('the rules go with the prompt after the first answered turn, once', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await submitHeld($, 'Fix the refresh bug')
    await endTurn($)
    await submitHeld($, 'And the logout')
    await endTurn($)
    await submitHeld($, 'Thanks')

    expect(contextOf(seen, 0)).toEqual(briefFor('tj-abc'))
    expect(contextOf(seen, 1)).toEqual([RULES])
    expect(contextOf(seen, 2)).toBe(undefined)
  })

  test('with the system prompt in reach no rules go with a prompt', async ($, on) => {
    const seen = attach(on, { active: () => TASK })
    await $.session.start(START)

    await submit($, 'Fix the refresh bug')
    await endTurn($)
    await submit($, 'And the logout')

    expect(contextOf(seen, 1)).toBe(undefined)
  })

  test('the capture reads the transcript, not a fork', async ($, on) => {
    const seen = attach(on, { active: () => TASK, reply: '{"tasks": [{"task": {"id": "tj-abc"}}]}' })
    await $.session.start(START)
    await submitHeld($, 'Fix the refresh bug')
    await endTurn($)
    await promptsHeld($)
    await endTurn($)
    await seen.clock.settle()

    expect(seen.forks).toHaveLength(0)
    expect(excerpts(seen)).toEqual([['task-journal', 'excerpt', '--transcript', TRANSCRIPT, '--from', STARTED]])
    expect(String(seen.asked.at(-1)?.prompt)).toContain('<conversation>\n' + TAIL_EXCERPT.text + '\n</conversation>')
    expect(seen.asked.at(-1)).toMatchObject({ maxTokens: 16384, effort: 'low' })
    expect(captures(seen)).toEqual([
      ['task-journal', 'capture', '--session', 'session-1', '--transcript', TRANSCRIPT, '--from', STARTED, '--to', TAIL_EXCERPT.to],
    ])
    expect(seen.memory?.capturedTo).toBe(TAIL_EXCERPT.to)
  })

  test('a compaction the transcript shows brings the brief and the rules again, once', async ($, on) => {
    const compacted = '2026-12-12T10:10:00.000Z'
    const seen = attach(on, { active: () => TASK, reply: '{"tasks": []}', excerpt: { ...TAIL_EXCERPT, compacted } })
    await $.session.start(START)
    await submitHeld($, 'Fix the refresh bug')
    await endTurn($)
    await promptsHeld($)
    await endTurn($)
    await seen.clock.settle()

    await submitHeld($, 'Go on')
    expect(contextOf(seen, 4)).toEqual([RULES, ...briefFor('tj-abc')])

    // The next capture reads past the same compaction: nothing goes again.
    await endTurn($)
    await promptsHeld($)
    await endTurn($)
    await seen.clock.settle()
    await submitHeld($, 'And then')

    expect(excerpts(seen)).toHaveLength(2)
    expect(contextOf(seen, 8)).toBe(undefined)
  })

  test('a reply to the transcript that ran into its token limit says so', async ($, on) => {
    const cut = '{"tasks": [{"task": {"new": {"title": "Release"'
    const seen = attach(on, { active: () => TASK, reply: async () => ({ isAnswered: true, text: cut, usage: { output_tokens: 16384 } }) })
    await $.session.start(START)
    await submitHeld($, 'Fix the refresh bug')
    await endTurn($)
    await promptsHeld($)
    await endTurn($)
    await seen.clock.settle()

    expect(seen.logged).toEqual([`the capture failed (the reply ran into its 16384-token limit): "${cut}"`])
    expect(captures(seen)).toHaveLength(0)
  })
})
