---
name: task-journal
description: |
  Use when the user asks why something is the way it is, where a decision came from,
  or what happened before on this work; when you pick up a task someone else started;
  or when the user asks you to record something in the journal. In Claude Code the
  journal writes itself: you read it, and write only when asked. In other clients
  (Codex and the rest) you keep it by hand: open a task, record as you go, close it.
---

# Task Journal

The journal keeps why the work went the way it did. The code shows what changed; the
journal shows who decided what, why, and what was ruled out.

Six tools: `task_search`, `task_pack`, `task_create`, `event_add`, `task_close`,
`task_move`.

## Which mode are you in

Read the instructions the Task Journal server gave you.

- They say the journal records itself: you are in Claude Code with the plugin's mod.
  Follow "In Claude Code" below.
- They tell you to open a task and record as you go: there is no mod. Follow
  "Without the mod" below.

## In Claude Code

Do not write to the journal while you work. The mod records decisions, rejections,
findings, evidence and constraints by itself, with their passport, at the moments that
matter. A note from you would only repeat it.

When a session starts, the mod attaches it to its task and puts the task's brief in
your prompt. You do not need to read it again.

When you read or change a file that a rule of a line governs, the mod adds the rule
after the tool's result, once per conversation. A rule is a decision or rejection
recorded for the whole line. Weigh it as an earlier call on this work: follow it, or
tell the user where the work goes against it and why.

Read when the user asks:

- "Why is it like this?", "where did this decision come from?", "what did we try
  before?": `task_pack(task_id)` for the task, or `task_search(query)` to find it.
- "Why is this file (commit, PR, tracker ticket) like this?":
  `task_search(about="<path, commit, PR or tracker id>")` lists the tasks about it,
  which show what question was being solved, and the decisions and rejections about
  it, newest first, each with its why. From a task, `task_pack` leads to its line and
  the line's rules.
- Work from before 1.0 is in the old journal: `task_search(query, archive=true)`.
  `task_pack` also reads an old task id.
- Work that belongs to a line: the brief of the task shows the line's decisions;
  `task_pack(line_id)` shows the line and its tasks.

Write only when the user asks you to ("note this decision", "log why we dropped X"):

- `event_add` with `task_id`, `event_type`, `text`.
- For a `decision` or a `rejection`, also `why` and `decided_by` (`user`, `agent` or
  `together`). For a `decision`, add `alternatives` when you weighed other options.
  When the user made the call, add `quote` with their own words.
- If the user asked for a new task, `task_create` with `title` and `goal`.

## Marking the rules of a line

A rule of a line reaches the files it governs only through its mark: `files` (what
it governs, from the project root; a folder ends with `/`) and `topic` (one or two
lowercase words). New rules get their mark from the capture. Rules recorded before
marks existed have none. When the user asks to mark them:

1. Run `task-journal decisions --rules --unmarked` for the rules with no mark, and
   `task-journal list --tree` for the lines and their tasks.
2. Propose, as one table: for each rule, the files or folders it governs and a
   topic; for each task in a line, a topic. Reuse a topic rather than make a near
   copy of it.
3. Wait for the user's yes. Change what they change. Without a yes, write nothing.
4. Then mark each: `task-journal mark <rule id> --files <a,b/> --topic <topic>`, and
   `task-journal mark <task id> --topic <topic>` for a task.

## Without the mod

Codex and other clients get the tools only. Keep the journal yourself.

1. Start: `task_search(status="open")`, then `task_pack(task_id)` on the one that is
   this work. If none is, `task_create` with a short `title` and a one-sentence
   `goal`. Pass `line=<id>` to put the task in an open line.
2. As you work, `event_add` the moment something is settled. Choose `event_type`:
   `decision` (a choice), `rejection` (an approach ruled out), `finding` (a fact you
   checked in code or logs), `evidence` (what a test or run proved), `constraint` (an
   outside limit), `checkpoint` (where you stopped; `text` says where, `next` says the
   next step).
3. A `decision` or a `rejection` needs `why` and `decided_by`. A `decision` also takes
   `alternatives`.
4. Done: `task_close` with `reason`, `outcome` and `outcome_tag` (`done`, `abandoned`
   or `superseded`).

## Lines and tasks

A line groups the tasks of one ongoing piece of work (for example, a template
factory). A line is a task with `kind: "line"`. A task joins a line when it is created
with `line=<id>`; `task_move` with `task_id` and `line=<id>` puts an existing task in a
line, and with `no_line: true` takes it out. A line and its tasks are in one project's
journal. A decision on a line applies to all its tasks, and a task's brief
shows it. A session always works in a task, never in the line itself. Work on the line
itself is its own task inside that line. A task in a line has a topic, and a task's
brief shows in full the line's rules about its topic or files.

## Writing an entry

Write so that it reads without the conversation. Use full file names, ids and numbers.
No "this", "as above", "that option". Write in the user's language. Be short and
specific.

The journal is append-only. To fix an entry, add an `event_add` with
`event_type="correction"` and `corrects=<event_id>`. To replace an earlier decision,
pass `supersedes=<event_id>`.

## event_add parameters

- `task_id`: the task or line to write to.
- `event_type`: `decision`, `rejection`, `finding`, `evidence`, `constraint`,
  `correction`, `checkpoint`, `reopen`, `supersede`, `close` or `redirect`.
- `text`: the entry, readable on its own.
- `why`: why it was decided or rejected. Required for `decision` and `rejection`.
- `decided_by`: `user`, `agent` or `together`. Required for `decision` and `rejection`.
- `alternatives`: the options weighed, a JSON array of
  `{option, chosen, rationale}`. Only for a `decision`.
- `grew_from`: the request or problem it grew out of.
- `quote`: the user's own words that made the call, verbatim, up to 300 characters.
  Only on a `decision` or `rejection` with `decided_by` `user`.
- `files`: files and folders it is about, from the project root; a folder ends with `/`.
  On a `decision` or `rejection`: what it governs.
- `topic`: what a `decision` or `rejection` is about, in one or two lowercase words.
- `commits`: commits it is about.
- `prs`: pull requests it is about.
- `supersedes`: id of the earlier decision this one replaces.
- `corrects`: id of the entry a `correction` fixes.
- `next`: the next step. Only for a `checkpoint`.
- `session_id`: the session this call belongs to. Pass it when your prompt names one;
  left out, the server takes it from the client or its environment.
