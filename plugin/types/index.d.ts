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
}

declare module 'claude-code' {
  interface PluginState {
    'task-journal': { session: SessionMemory }
  }
}
