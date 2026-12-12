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
  // The start (at most 200 characters) of the user's first own prompt after
  // the last capture's mark: where the next capture's fork starts to read.
  // Null until such a prompt came.
  anchor: string | null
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
}

declare module 'claude-code' {
  interface PluginState {
    'task-journal': { session: SessionMemory }
  }
}
