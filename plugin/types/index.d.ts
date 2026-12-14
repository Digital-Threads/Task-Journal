// What the mod keeps in `$.state`, with the conversation: always written with
// `{ lasts: 'transcript' }`, so a resume or a compaction brings it back and
// /clear starts without it.
export type SessionMemory = {
  // The task the session is on.
  pinned: string | null
  // Where the last capture's segment ended (ISO-8601, UTC): the next one
  // starts there. Null before the first capture.
  capturedTo: string | null
  // The user's own prompts no capture has read yet (those that came while a
  // capture ran count toward the next).
  prompts: number
  // Whether work was done that no capture has read yet: a commit, a pull
  // request, or a check that failed and then passed.
  workDone: boolean
  // Check commands (tests, builds) that failed and have not passed since, as
  // normalized; one passing again is a fix.
  failing: string[]
  // Whether a fresh brief of the task is due for the model.
  briefDue: boolean
  // The start (at most 200 characters) of the message that began the first
  // main-thread turn after the last capture's mark, of any origin (the user,
  // a notification, a schedule, a peer): where the next capture's fork starts
  // to read. Null until such a turn started, when it had no text, or when the
  // mark fell inside a turn (the rest of that turn comes first).
  anchor: string | null
  // Whether the main thread ran a turn, of any origin, after the last
  // capture's mark, or the mark fell inside one: the segment holds something
  // to capture even with no prompt of the user's own and no work done.
  hasActivity: boolean
  // When each task's brief last went to the model (ISO-8601, UTC), by task
  // id: coming back to a task brings only what is new since. Emptied when
  // the model may have lost what it read (a compaction, a resume).
  seen: Record<string, string>
  // The ids of the line rules the main thread got with a file it read or
  // changed: each comes once. Emptied with `seen`.
  shown: string[]
}

// What a session left uncaptured, kept in `$.store` (key `task-journal.tails`,
// a list) when it ended: the next session in the same project captures it from
// the transcript, since a fork no longer works once the session is over.
export type Tail = {
  // The ended session's id and the path of its transcript.
  session: string
  transcript: string
  // Where its last capture's segment ended (ISO-8601, UTC); null when it had none.
  from: string | null
  // The project the journal's state named, and the directory the session ran in.
  project: string
  cwd: string
  // When the tail was kept (ms since the epoch): one older than a week is forgotten.
  at: number
  // The task the session was pinned to; absent on a tail kept by an earlier build.
  pinned?: string | null
  // How many of its captures failed; absent before the first. The third drops it.
  tries?: number
}

declare module 'claude-code' {
  interface PluginState {
    'task-journal': { session: SessionMemory }
  }
}
