// The tail of a session: what it left uncaptured when it ended. A fork of the
// main thread reads the conversation only while the session lives, so the mod
// keeps the tail in `$.store` and captures it later from the transcript with
// `$.model.complete`, in the background, one tail at a time.

import type { EngineInterface, ModelCompleteResult } from 'claude-code'

import type { Tail } from '../types'
import {
  capturePrompt,
  isStale,
  isTail,
  parseCandidates,
  parseCapture,
  parseCaptured,
  parseExcerpt,
  droppedLines,
  noCapture,
  type CliResult,
} from './journal'

// The list of tails, under one key of the plugin's store.
const KEY = 'task-journal.tails'

// A tail is captured from its transcript after its session ended: the files,
// commits and pull requests the mod saw went with that session.
const NO_FACTS = { files: [], commits: [], prs: [] }

// How long the model has to read an excerpt and answer: a provider ends a
// reply that comes back whole at ten minutes.
const COMPLETE_TIMEOUT_MS = 600_000

// The longest reply to an excerpt. A tail can hold a whole session, and its
// capture names every task in it.
const EXCERPT_MAX_TOKENS = 16_384

// A model that thinks either way spends the reply's tokens on thinking at its
// own level, and a tail's JSON was cut before it closed. The level is the
// call's own: an excerpt is read on its own, not over the session's cache.
const EXCERPT_EFFORT = 'low'

// A compare-and-set that keeps losing means something else writes the list
// without pause: give up and let the next moment try again.
const CHANGE_TRIES = 5

// How the module reaches the CLI and its log: the mod's own helpers, which a
// tail uses with the directory its session ran in (none: the current session's).
export type Cli = {
  run: (argv: string[], stdin: string | undefined, cwd: string | undefined) => Promise<CliResult>
  logFailure: (what: string, result: CliResult) => void
  // A capture that failed before the CLI wrote it: a log line and a note.
  noteFailed: (segment: { session: string; from: string; to: string }, why: string, cwd: string | undefined) => Promise<void>
}

// How a tail ended: written or forgotten (it leaves the list), or failed (it
// goes back, one log line says why).
type Outcome = 'done' | 'failed'

// Changes the list in one compare-and-set step, the way `update` does for
// `$.state`: `change` may run more than once, and the write lands only while
// no other session wrote in between.
async function changeTails($: EngineInterface, change: (tails: Tail[]) => Tail[]): Promise<void> {
  for (let attempt = 0; attempt < CHANGE_TRIES; attempt++) {
    const { value, version } = await $.store.get(KEY, { isVersioned: true })
    const tails = Array.isArray(value) ? value.filter(isTail) : []

    const { isSet } = await $.store.set(KEY, change(tails), { ifVersion: version })
    if (isSet) return
  }

  throw new Error('the list of tails kept changing')
}

/** Keeps a tail of an ended session in the list. */
export function keep($: EngineInterface, tail: Tail): Promise<void> {
  return changeTails($, tails => [...tails, tail])
}

// Takes the tails of `project` out of the list, so no other session captures
// them too (a capture cannot tell a task it made already from a new one), and
// forgets, on the way, those older than a week and a session's own (one
// resumed continues from its own memory). Resolves the ones taken.
async function claim($: EngineInterface, project: string, session: string): Promise<Tail[]> {
  // Most starts find no tail: they only read.
  const stored = await $.store.get(KEY)
  if (!Array.isArray(stored) || stored.length === 0) return []

  const now = await $.clock.now()
  let taken: Tail[] = []

  await changeTails($, tails => {
    const fresh = tails.filter(t => !isStale(t, now) && t.session !== session)
    taken = fresh.filter(t => t.project === project)

    return fresh.filter(t => t.project !== project)
  })

  return taken
}

/**
 * The model's reading of an excerpt of a transcript, `prompt` after it: one
 * completion at the session's model, which `signal` stops too.
 */
export async function readExcerpt($: EngineInterface, text: string, prompt: string, signal?: AbortSignal): Promise<ModelCompleteResult> {
  const stop = new AbortController()
  const timer = $.clock.after(COMPLETE_TIMEOUT_MS, () => stop.abort())
  const abort = () => stop.abort()
  signal?.addEventListener('abort', abort)

  try {
    return await $.model.complete(
      {
        model: await $.session.model(),
        prompt: `<conversation>\n${text}\n</conversation>\n\n${prompt}`,
        maxTokens: EXCERPT_MAX_TOKENS,
        effort: EXCERPT_EFFORT,
      },
      { signal: stop.signal },
    )
  } finally {
    timer.cancel()
    signal?.removeEventListener('abort', abort)
  }
}

/** The token limit an answered reply to an excerpt ran into, if it did. */
export function cutAt(reply: { usage: { output_tokens: number } }): number | undefined {
  return reply.usage.output_tokens >= EXCERPT_MAX_TOKENS ? EXCERPT_MAX_TOKENS : undefined
}

// One tail: the excerpt of the transcript, the model's reading of it through
// `$.model.complete` and the write through `task-journal capture`, all in the
// directory the session ran in, or in the current session's once that one is
// gone (a removed worktree maps to its main checkout's journal anyway).
async function captureTail($: EngineInterface, cli: Cli, tail: Tail): Promise<Outcome> {
  const from = tail.from ?? ''
  const cwd = (await $.fs.exists(tail.cwd)) ? tail.cwd : undefined

  const cut = await cli.run(['excerpt', '--transcript', tail.transcript, '--from', from], undefined, cwd)
  cli.logFailure('reading the transcript', cut)
  if (cut.kind !== 'ok') return 'failed'

  const excerpt = parseExcerpt(cut.stdout)
  if (excerpt === null) {
    $.ui.log('the tail capture failed (the excerpt came in another shape)')

    return 'failed'
  }

  // Nothing said since the mark: there is nothing to keep, and no reason to ask the model.
  if (excerpt.text.trim() === '' || excerpt.to === null) return 'done'

  // Listed under the task the session was pinned to, as its own capture would.
  const signs = { prompt: null, cwd: tail.cwd, branch: null, files: [] }
  const prefer = typeof tail.pinned === 'string' ? ['--prefer', tail.pinned] : []
  const listed = await cli.run(['candidates', '--session', tail.session, ...prefer], JSON.stringify(signs), cwd)
  const segment = { session: tail.session, from, to: excerpt.to }
  if (listed.kind === 'failed') {
    await cli.noteFailed(segment, `listing the candidate tasks failed (${listed.detail})`, cwd)

    return 'failed'
  }
  cli.logFailure('listing the candidate tasks', listed)
  if (listed.kind !== 'ok') return 'failed'

  const candidates = parseCandidates(listed.stdout)
  if (candidates === null) {
    await cli.noteFailed(segment, 'the tail capture failed (the candidate tasks came in another schema)', cwd)

    return 'failed'
  }

  const prompt = capturePrompt({ candidates, lastAnswer: '', from: tail.from, anchor: null, facts: NO_FACTS })
  const reply = await readExcerpt($, excerpt.text, prompt)
  if (!reply.isAnswered) {
    await cli.noteFailed(segment, `the tail capture got no reply (${reply.reason})`, cwd)

    return 'failed'
  }

  const input = parseCapture(reply.text)
  if (input === null) {
    await cli.noteFailed(segment, noCapture('the tail capture', reply.text, cutAt(reply)), cwd)

    return 'failed'
  }

  // A session folder that is gone (a worktree removed since) is named, so a
  // path into it is kept from it.
  const gone = cwd === undefined ? ['--gone', tail.cwd] : []
  const argv = ['capture', '--session', tail.session, '--transcript', tail.transcript, '--from', from, '--to', excerpt.to, ...gone]
  const written = await cli.run(argv, JSON.stringify(input), cwd)
  cli.logFailure('writing the tail capture', written)
  if (written.kind !== 'ok') return 'failed'

  const report = parseCaptured(written.stdout)
  if (report === null) {
    $.ui.log('the tail capture failed (its report came in another schema)')

    return 'failed'
  }
  for (const line of droppedLines('the tail capture', report.dropped)) $.ui.log(line)

  return 'done'
}

// The failed captures a tail gets: each costs a model call, at a session start.
const TAIL_TRIES = 3

// The tails of `project`: claimed, then captured one by one. A tail whose
// transcript is gone is forgotten; one that failed goes back to the list,
// until its capture failed TAIL_TRIES times.
async function sweep($: EngineInterface, cli: Cli, project: string): Promise<void> {
  const taken = await claim($, project, await $.session.id())

  for (const tail of taken) {
    let outcome: Outcome = 'failed'
    try {
      outcome = (await $.fs.exists(tail.transcript)) ? await captureTail($, cli, tail) : 'done'
    } catch (err) {
      $.ui.log(`the tail capture failed (${String(err)})`)
    }

    // A tail that cannot go back is lost, but not the ones after it.
    const tries = (tail.tries ?? 0) + 1
    if (outcome === 'failed' && tries >= TAIL_TRIES) {
      $.ui.log(`the tail of session ${tail.session} is dropped: its capture failed ${tries} times`)
    } else if (outcome === 'failed') {
      try {
        await keep($, { ...tail, tries })
      } catch (err) {
        $.ui.log(`putting a tail back failed (${String(err)})`)
      }
    }
  }
}

// One sweep at a time, whatever hook started it.
let running: Promise<void> = Promise.resolve()

/**
 * Starts capturing the stored tails of `project` in the background, after any
 * sweep under way. Never rejects: a failure is one log line.
 */
export function startTails($: EngineInterface, cli: Cli, project: string): void {
  running = running
    .then(() => sweep($, cli, project))
    .catch((err: unknown) => {
      $.ui.log(`capturing the stored tails failed (${String(err)})`)
    })
}
