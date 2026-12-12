// What the mod keeps in `$.state`, with the conversation: always written with
// `{ lasts: 'transcript' }`, so a resume or a compaction brings it back and
// /clear starts without it.
export type SessionMemory = {
  // The task the session is on.
  pinned: string | null
  // The task the last capture was written to.
  capturedTo: string | null
  // User prompts seen so far in the session.
  prompts: number
  // Whether work (an edit or a command) happened since the last capture.
  workDone: boolean
  // Commands that failed since the last capture, for the next one to look at.
  failing: string[]
  // Whether a fresh brief of the task is due for the model.
  briefDue: boolean
}

declare module 'claude-code' {
  interface PluginState {
    'task-journal': { session: SessionMemory }
  }
}
