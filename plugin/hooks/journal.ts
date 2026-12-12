// Pure helpers of the Task Journal mod: everything here is plain data in,
// plain data out, so journal.test.ts covers it without an engine.

export type JournalEvent = { type: string; text: string }

export type ActiveTask = {
  task_id: string
  title: string
  goal: string | null
  counts: Record<string, number>
  recent: JournalEvent[]
  /** Names of the modules the task belongs to. */
  modules: string[]
}

export type JournalState = {
  active: ActiveTask | null
  open_tasks: number
}

export const STATE_SCHEMA = 'tj-state/1'

// `mcp__plugin_task-journal_task-journal__event_add` when the server comes
// with the plugin, `mcp__task-journal__event_add` when it was wired by hand.
const JOURNAL_TOOL = /^mcp__(?:plugin_task-journal_)?task-journal__([a-z_]+)$/

export const WRITE_TOOLS = new Set(['task_create', 'event_add', 'artifact_add', 'task_close'])

// After these the status line is re-read: the journal writes, and the module
// tools that change which modules a task shows.
export const REFRESH_TOOLS = new Set([...WRITE_TOOLS, 'module_link', 'module_save'])

export function journalTool(tool: string): string | undefined {
  return JOURNAL_TOOL.exec(tool)?.[1]
}

/** The `task-journal state --json` output, or null when it is not one. */
export function parseState(stdout: string): JournalState | null {
  let raw: unknown
  try {
    raw = JSON.parse(stdout)
  } catch {
    return null
  }

  if (typeof raw !== 'object' || raw === null) return null
  const v = raw as Record<string, unknown>
  if (v.schema !== STATE_SCHEMA) return null

  const open = typeof v.open_tasks === 'number' ? v.open_tasks : 0
  const a = v.active as Record<string, unknown> | null | undefined
  if (a === null || a === undefined || typeof a.task_id !== 'string') {
    return { active: null, open_tasks: open }
  }

  const recent = Array.isArray(a.recent)
    ? a.recent.filter(
        (r): r is JournalEvent =>
          typeof r === 'object' && r !== null && typeof r.type === 'string' && typeof r.text === 'string',
      )
    : []

  return {
    active: {
      task_id: a.task_id,
      title: typeof a.title === 'string' ? a.title : a.task_id,
      goal: typeof a.goal === 'string' && a.goal.trim() !== '' ? a.goal : null,
      counts: (a.counts as Record<string, number>) ?? {},
      recent,
      modules: Array.isArray(a.modules) ? a.modules.filter((m): m is string => typeof m === 'string') : [],
    },
    open_tasks: open,
  }
}

// The band above the prompt: the session's task, or nothing while it has none.
export function statusText(state: JournalState): string | null {
  const a = state.active
  if (a === null) return null

  const n = (k: string) => a.counts[k] ?? 0
  const where = a.modules.length > 0 ? ` [${a.modules.join(', ')}]` : ''

  return `📓 ${a.task_id}${where} · ${n('decision')} decisions · ${n('rejection')} rejected · ${n('evidence')} evidence`
}

/**
 * The system-prompt section. It sits before the conversation, so every
 * change re-sends the whole conversation uncached: it names only what
 * changes rarely (the task, its title and goal, the session id), never
 * counts or times.
 *
 * The agent passes the session id itself: auto mode refuses a call a hook
 * changed after the check, and the MCP server's own id goes stale on /clear.
 */
export function sectionText(state: JournalState, session: string): string {
  const pass = `Pass session_id="${session}" to task_create, event_add, artifact_add and task_close.`
  const a = state.active
  if (a === null) {
    return [
      'Task Journal: no journal task is open in this session.',
      'When real work starts, resume one with task_search(status="open") or open one with task_create(goal=...).',
      pass,
    ].join('\n')
  }

  return [
    `Task Journal: the active task in this session is ${a.task_id} — "${a.title}".`,
    `Goal: ${a.goal ?? 'not set yet — pass it when you next call task_create, or ask the user.'}`,
    `Record each decision, rejection, finding and test result with event_add(task_id="${a.task_id}") the moment it happens; close it with task_close when the work is done.`,
    pass,
  ].join('\n')
}

export function compactInstruction(task: ActiveTask): string {
  return `Keep the Task Journal task id ${task.task_id} ("${task.title}") and its goal in the summary, so the work can go on logging to it.`
}
