// Pure helpers of the Task Journal mod: everything here is plain data in,
// plain data out, so journal.test.ts covers it without an engine.

export type JournalEvent = { type: string; text: string }

export type ActiveTask = {
  task_id: string
  title: string
  goal: string | null
  line: { task_id: string; title: string } | null
  counts: Record<string, number>
  recent: JournalEvent[]
}

export type JournalState = {
  project: string
  open_tasks: number
  active: ActiveTask | null
}

export const STATE_SCHEMA = 'tj-state/2'
export const CANDIDATES_SCHEMA = 'tj-candidates/1'

// The `task-journal candidates` output: open tasks and lines that may be the
// work a new session is about, and the task the session is on already.
export type Candidate = {
  task_id: string
  title: string
  goal: string | null
  kind: 'task' | 'line'
  line: string | null
}

export type Current = {
  task_id: string
  title: string
  goal: string | null
  line: string | null
  recent: { event_id: string; type: string; text: string }[]
}

export type Candidates = { current: Current | null; candidates: Candidate[] }

// `mcp__plugin_task-journal_task-journal__event_add` when the server comes
// with the plugin, `mcp__task-journal__event_add` when it was wired by hand.
const JOURNAL_TOOL = /^mcp__(?:plugin_task-journal_)?task-journal__([a-z_]+)$/

export const WRITE_TOOLS = new Set(['task_create', 'event_add', 'task_close'])

export function journalTool(tool: string): string | undefined {
  return JOURNAL_TOOL.exec(tool)?.[1]
}

/** The `task-journal state` output, or null when it is not this schema (an older CLI's too). */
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

  const project = typeof v.project === 'string' ? v.project : ''
  const open = typeof v.open_tasks === 'number' ? v.open_tasks : 0
  const a = v.active as Record<string, unknown> | null | undefined
  if (a === null || a === undefined || typeof a.task_id !== 'string') {
    return { project, active: null, open_tasks: open }
  }

  const recent = Array.isArray(a.recent)
    ? a.recent.filter(
        (r): r is JournalEvent =>
          typeof r === 'object' && r !== null && typeof r.type === 'string' && typeof r.text === 'string',
      )
    : []

  const l = a.line as Record<string, unknown> | null | undefined
  const line =
    typeof l?.task_id === 'string' ? { task_id: l.task_id, title: typeof l.title === 'string' ? l.title : l.task_id } : null

  return {
    project,
    active: {
      task_id: a.task_id,
      title: typeof a.title === 'string' ? a.title : a.task_id,
      goal: typeof a.goal === 'string' && a.goal.trim() !== '' ? a.goal : null,
      line,
      counts: (a.counts as Record<string, number>) ?? {},
      recent,
    },
    open_tasks: open,
  }
}

// The band above the prompt: the session's task and the line it belongs to,
// or nothing while the session has no task.
export function statusText(state: JournalState): string | null {
  const a = state.active
  if (a === null) return null

  const line = a.line === null ? '' : ` · ↳ ${a.line.title}`

  return `📓 ${a.task_id} · ${a.title}${line}`
}

/**
 * The system-prompt section. It sits before the conversation, so every
 * change re-sends the whole conversation uncached: it is the same text for
 * the whole session and never names the task, which is shown in the band.
 *
 * The agent passes the session id itself: auto mode refuses a call a hook
 * changed after the check, and the MCP server's own id goes stale on /clear.
 */
export function sectionText(session: string): string {
  return [
    "Task Journal records this project's decisions by itself: do not write to it while you work.",
    'When the user asks why something is the way it is, where a decision came from, or what happened before, read it with task_pack or task_search.',
    `Write only when the user asks you to. Pass session_id="${session}" to task_create, event_add and task_close.`,
  ].join('\n')
}

export function compactInstruction(task: ActiveTask): string {
  return `Keep the Task Journal task id ${task.task_id} ("${task.title}") and its goal in the summary, so the work can go on logging to it.`
}

/** The `task-journal candidates` output, or null when it is not this schema. */
export function parseCandidates(stdout: string): Candidates | null {
  let raw: unknown
  try {
    raw = JSON.parse(stdout)
  } catch {
    return null
  }

  if (typeof raw !== 'object' || raw === null) return null
  const v = raw as Record<string, unknown>
  if (v.schema !== CANDIDATES_SCHEMA) return null

  const text = (x: unknown): string | null => (typeof x === 'string' && x.trim() !== '' ? x : null)

  const candidates: Candidate[] = []
  for (const c of Array.isArray(v.candidates) ? v.candidates : []) {
    const r = (c ?? {}) as Record<string, unknown>
    if (typeof r.task_id !== 'string') continue

    candidates.push({
      task_id: r.task_id,
      title: typeof r.title === 'string' ? r.title : r.task_id,
      goal: text(r.goal),
      kind: r.kind === 'line' ? 'line' : 'task',
      line: text(r.line),
    })
  }

  const cur = v.current as Record<string, unknown> | null | undefined
  if (cur === null || cur === undefined || typeof cur.task_id !== 'string') return { current: null, candidates }

  const recent = Array.isArray(cur.recent)
    ? cur.recent.filter(
        (r): r is Current['recent'][number] =>
          typeof r === 'object' &&
          r !== null &&
          typeof r.event_id === 'string' &&
          typeof r.type === 'string' &&
          typeof r.text === 'string',
      )
    : []

  return {
    current: {
      task_id: cur.task_id,
      title: typeof cur.title === 'string' ? cur.title : cur.task_id,
      goal: text(cur.goal),
      line: text(cur.line),
      recent,
    },
    candidates,
  }
}

// How much of the request and of a goal the small model is shown.
const PROMPT_CHARS = 1_000
const GOAL_CHARS = 200

/** What the small model is asked to choose the session's task: one id or `none`. */
export function pickPrompt(prompt: string, candidates: Candidate[]): string {
  const list = candidates.map((c) => {
    const goal = c.goal === null ? '' : ` - ${c.goal.slice(0, GOAL_CHARS)}`

    return `- ${c.task_id} (${c.kind}): ${c.title}${goal}`
  })

  return [
    'A coding session just started. Which of these open tasks or lines of work is the first request about?',
    '',
    'Request:',
    prompt.slice(0, PROMPT_CHARS),
    '',
    'Tasks and lines:',
    ...list,
    '',
    'Answer with exactly one id from the list, or none if no item fits. No other words.',
  ].join('\n')
}

/** The first id of `candidates` the reply names, or null (`none`, or an id not in the list). */
export function parsePick(reply: string, candidates: Candidate[]): string | null {
  const ids = new Set(candidates.map((c) => c.task_id))

  return reply.split(/[^\w-]+/).find((word) => ids.has(word)) ?? null
}

/** Whether a prompt is the user's own: typed, or sent from a phone. No origin counts as typed. */
export function isOwnPrompt(origin: string | undefined): boolean {
  return origin === undefined || origin === 'composer' || origin === 'bridge'
}
