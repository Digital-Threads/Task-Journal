import { describe, expect, test } from 'claude-code/testing'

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
  type ActiveTask,
  type Candidate,
  type JournalState,
} from './journal'

const ACTIVE = JSON.stringify({
  schema: 'tj-state/2',
  project: 'shop',
  session_id: 'sess-1',
  open_tasks: 2,
  active: {
    task_id: 'tj-abc',
    title: 'Fix refresh',
    goal: 'Stop dropping the token',
    line: { task_id: 'tj-line', title: 'Template factory' },
    counts: { decision: 3, rejection: 1, evidence: 0 },
    recent: [{ type: 'decision', text: 'Use <= on expiry' }],
  },
})

describe('parseState', () => {
  test('reads the active task', () => {
    const s = parseState(ACTIVE)
    expect(s?.active?.task_id).toBe('tj-abc')
    expect(s?.active?.recent.length).toBe(1)
    expect(s?.open_tasks).toBe(2)
    expect(s?.project).toBe('shop')
  })

  test('reads the line of the task', () => {
    expect(parseState(ACTIVE)?.active?.line).toEqual({ task_id: 'tj-line', title: 'Template factory' })
  })

  test('a task outside any line has none', () => {
    const s = parseState(JSON.stringify({ schema: 'tj-state/2', open_tasks: 1, active: { task_id: 'tj-x', line: null } }))
    expect(s?.active?.line).toBe(null)
  })

  test('no active task is a state, not a failure', () => {
    const s = parseState(JSON.stringify({ schema: 'tj-state/2', project: 'shop', open_tasks: 0, active: null }))
    expect(s).toEqual({ project: 'shop', active: null, open_tasks: 0 })
  })

  test('rejects garbage and other schemas', () => {
    expect(parseState('error: unrecognized subcommand')).toBe(null)
    expect(parseState(JSON.stringify({ schema: 'tj-state/9', active: null }))).toBe(null)
  })

  test('refuses the first version of the state', () => {
    expect(parseState(JSON.stringify({ schema: 'tj-state/1', open_tasks: 1, active: null }))).toBe(null)
  })

  test('an empty goal reads as not set', () => {
    const s = parseState(JSON.stringify({ schema: 'tj-state/2', open_tasks: 1, active: { task_id: 'tj-x', goal: ' ' } }))
    expect(s?.active?.goal).toBe(null)
    expect(s?.active?.title).toBe('tj-x')
  })
})

describe('texts', () => {
  const s = parseState(ACTIVE) as JournalState
  const none: JournalState = { project: 'shop', active: null, open_tasks: 3 }

  test('status line names the task and its line', () => {
    expect(statusText(s)).toBe('📓 tj-abc · Fix refresh · ↳ Template factory')
  })

  test('a task outside a line has no arrow', () => {
    const solo = { ...s, active: { ...(s.active as ActiveTask), line: null } }
    expect(statusText(solo)).toBe('📓 tj-abc · Fix refresh')
  })

  test('no task in the session, no status line', () => {
    expect(statusText(none)).toBe(null)
    expect(statusText({ project: '', active: null, open_tasks: 0 })).toBe(null)
  })

  test('the prompt section is the fixed text with the session id', () => {
    expect(sectionText('sess-1')).toBe(
      [
        "Task Journal records this project's decisions by itself: do not write to it while you work.",
        'When the user asks why something is the way it is, where a decision came from, or what happened before, read it with task_pack or task_search.',
        'Write only when the user asks you to. Pass session_id="sess-1" to task_create, event_add and task_close.',
      ].join('\n'),
    )
  })

  test('the compaction instruction keeps the task id', () => {
    expect(compactInstruction(s.active as ActiveTask)).toContain('tj-abc')
  })
})

describe('WRITE_TOOLS', () => {
  test('only the three journal writes count as entries', () => {
    expect([...WRITE_TOOLS].sort()).toEqual(['event_add', 'task_close', 'task_create'])
  })
})

describe('a newer CLI', () => {
  test('fields the mod does not know are ignored', () => {
    const s = parseState(
      JSON.stringify({
        schema: 'tj-state/2',
        open_tasks: 1,
        active: { task_id: 'tj-a', title: 'T', goal: null, line: null, counts: {}, recent: [], modules: ['Stars'] },
        archive: [],
      }),
    ) as JournalState

    expect(statusText(s)).toBe('📓 tj-a · T')
  })
})

describe('journalTool', () => {
  test('matches the plugin server and a hand-wired one', () => {
    expect(journalTool('mcp__plugin_task-journal_task-journal__event_add')).toBe('event_add')
    expect(journalTool('mcp__task-journal__task_close')).toBe('task_close')
    expect(journalTool('mcp__other__event_add')).toBe(undefined)
    expect(journalTool('Bash')).toBe(undefined)
  })
})

const CANDIDATES = JSON.stringify({
  schema: 'tj-candidates/1',
  current: {
    task_id: 'tj-now',
    title: 'Current work',
    goal: null,
    line: null,
    recent: [{ event_id: 'ev-1', type: 'decision', text: 'Keep the pin' }],
  },
  candidates: [
    { task_id: 'tj-abc', title: 'Fix refresh', goal: 'Stop dropping the token', kind: 'task', line: 'tj-line', last_event_at: '2026-12-01T00:00:00Z' },
    { task_id: 'tj-line', title: 'Template factory', goal: null, kind: 'line', line: null, last_event_at: '2026-12-02T00:00:00Z' },
  ],
})

const LIST: Candidate[] = [
  { task_id: 'tj-abc', title: 'Fix refresh', goal: 'Stop dropping the token', kind: 'task', line: null },
  { task_id: 'tj-line', title: 'Template factory', goal: null, kind: 'line', line: null },
]

describe('parseCandidates', () => {
  test('reads the candidates and the current task', () => {
    const c = parseCandidates(CANDIDATES)

    expect(c?.candidates.map((x) => [x.task_id, x.kind])).toEqual([
      ['tj-abc', 'task'],
      ['tj-line', 'line'],
    ])
    expect(c?.candidates[0]?.goal).toBe('Stop dropping the token')
    expect(c?.current?.task_id).toBe('tj-now')
    expect(c?.current?.recent).toEqual([{ event_id: 'ev-1', type: 'decision', text: 'Keep the pin' }])
  })

  test('no current task is not a failure', () => {
    expect(parseCandidates(JSON.stringify({ schema: 'tj-candidates/1', current: null, candidates: [] }))).toEqual({
      current: null,
      candidates: [],
    })
  })

  test('rejects garbage, other schemas and entries without an id', () => {
    expect(parseCandidates('not json')).toBe(null)
    expect(parseCandidates(JSON.stringify({ schema: 'tj-candidates/2', candidates: [] }))).toBe(null)

    const c = parseCandidates(JSON.stringify({ schema: 'tj-candidates/1', candidates: [{ title: 'No id' }, { task_id: 'tj-a' }] }))
    expect(c?.candidates.map((x) => x.task_id)).toEqual(['tj-a'])
  })
})

describe('pickPrompt', () => {
  test('names the request, every candidate and the way to answer', () => {
    const text = pickPrompt('Fix the refresh bug', LIST)

    expect(text).toContain('Fix the refresh bug')
    expect(text).toContain('tj-abc')
    expect(text).toContain('Stop dropping the token')
    expect(text).toContain('tj-line')
    expect(text).toContain('none')
  })

  test('a long request is cut', () => {
    expect(pickPrompt('x'.repeat(10_000), LIST).length).toBeLessThan(3_000)
  })
})

describe('parsePick', () => {
  test('takes the first id of the list the reply names', () => {
    expect(parsePick('tj-abc', LIST)).toBe('tj-abc')
    expect(parsePick('  tj-line.\n', LIST)).toBe('tj-line')
    expect(parsePick('It is tj-line, not tj-abc', LIST)).toBe('tj-line')
  })

  test('none, an id outside the list and a longer id are no pick', () => {
    expect(parsePick('none', LIST)).toBe(null)
    expect(parsePick('tj-zzz', LIST)).toBe(null)
    expect(parsePick('tj-abcd', LIST)).toBe(null)
    expect(parsePick('', LIST)).toBe(null)
  })
})

describe('isOwnPrompt', () => {
  test('the user typing, a phone, or no origin at all', () => {
    expect(isOwnPrompt(undefined)).toBe(true)
    expect(isOwnPrompt('composer')).toBe(true)
    expect(isOwnPrompt('bridge')).toBe(true)
  })

  test('a notification, a peer, a schedule or a plugin is not the user', () => {
    for (const kind of ['task-notification', 'scheduled-trigger', 'peer', 'sdk', 'plugin']) {
      expect(isOwnPrompt(kind)).toBe(false)
    }
  })
})
