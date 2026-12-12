import { describe, expect, test } from 'claude-code/testing'

import {
  compactInstruction,
  journalTool,
  parseState,
  sectionText,
  statusText,
  REFRESH_TOOLS,
  WRITE_TOOLS,
  type JournalState,
} from './journal'

const ACTIVE = JSON.stringify({
  schema: 'tj-state/1',
  open_tasks: 2,
  active: {
    task_id: 'tj-abc',
    title: 'Fix refresh',
    goal: 'Stop dropping the token',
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
  })

  test('no active task is a state, not a failure', () => {
    const s = parseState(JSON.stringify({ schema: 'tj-state/1', open_tasks: 0, active: null }))
    expect(s).toEqual({ active: null, open_tasks: 0 })
  })

  test('rejects garbage and other schemas', () => {
    expect(parseState('error: unrecognized subcommand')).toBe(null)
    expect(parseState(JSON.stringify({ schema: 'tj-state/9', active: null }))).toBe(null)
  })

  test('an empty goal reads as not set', () => {
    const s = parseState(JSON.stringify({ schema: 'tj-state/1', open_tasks: 1, active: { task_id: 'tj-x', goal: ' ' } }))
    expect(s?.active?.goal).toBe(null)
    expect(s?.active?.title).toBe('tj-x')
  })
})

describe('texts', () => {
  const s = parseState(ACTIVE) as JournalState
  const none: JournalState = { active: null, open_tasks: 3 }

  test('status line names the task and its counts', () => {
    expect(statusText(s)).toBe('📓 tj-abc · 3 decisions · 1 rejected · 0 evidence')
  })

  test('no task in the session, no status line', () => {
    expect(statusText(none)).toBe(null)
    expect(statusText({ active: null, open_tasks: 0 })).toBe(null)
  })

  test('the prompt section holds nothing that changes per entry', () => {
    const text = sectionText(s, 'sess-1')
    expect(text).toContain('tj-abc')
    expect(text).toContain('Stop dropping the token')
    expect(text).not.toContain('3 decisions')
    expect(text).not.toContain('Use <= on expiry')
  })

  test('the prompt section names the session id, with a task or without one', () => {
    expect(sectionText(s, 'sess-1')).toContain('session_id="sess-1"')
    expect(sectionText(none, 'sess-1')).toContain('session_id="sess-1"')
  })

  test('the compaction instruction keeps the task id', () => {
    expect(compactInstruction(s.active as NonNullable<JournalState['active']>)).toContain('tj-abc')
  })
})

describe('modules', () => {
  const withModules = (modules: string[]) =>
    parseState(
      JSON.stringify({
        schema: 'tj-state/1',
        open_tasks: 1,
        active: { task_id: 'tj-a', title: 'T', goal: null, counts: {}, recent: [], modules },
      }),
    ) as JournalState

  test('status line names the task modules', () => {
    expect(statusText(withModules(['Stars', 'Auth']))).toBe('📓 tj-a [Stars, Auth] · 0 decisions · 0 rejected · 0 evidence')
  })

  test('an older CLI without modules parses as none', () => {
    const s = parseState(ACTIVE) as JournalState
    expect(s.active?.modules).toEqual([])
  })
})

describe('REFRESH_TOOLS', () => {
  test('linking or saving a module refreshes the status line; only journal writes count as entries', () => {
    for (const t of ['module_link', 'module_save', 'task_create', 'task_close']) expect(REFRESH_TOOLS.has(t)).toBe(true)
    expect(WRITE_TOOLS.has('module_link')).toBe(false)
    expect(REFRESH_TOOLS.has('module_page')).toBe(false)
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
