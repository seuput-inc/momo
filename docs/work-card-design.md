# Work card — timeline, findings and checks

A live card (#995) starts with a thinking header. The first tool replaces that header with
up to three rows aligned with the finished timeline. Each tool keeps its own time, status
and trailing disclosure. Running calls and approvals take priority. Recent results fill
the remaining places and the rows stay in chronological order. Between calls the same
limit includes one wait or thinking row. Only the finished summary opens the full list.
If the reader opened the thinking header, that choice takes effect again on completion.
See [ChatStream.live-work.test.tsx](../src/renderer/components/chat/ChatStream.live-work.test.tsx).

A folded finished group shows activity, findings and recorded [usage](../src/renderer/lib/turn-meter.ts)
(tokens and known cost). It mounts the timeline only when opened. The folded verdict keeps its cause
accessible. Opening reveals the cause and exit detail. Copy is available for every settled group.

> **Version history** — v0.18.30 kept four tool rows in the folded result. After that release,
> `cd5a2ee7b` removed the outer frame. The sections below describe the v0.18.30 release tag.

## One list, live and finished

[ChatStream](../src/renderer/components/chat/ChatStream.tsx) renders compact transcript work through
`ProcessGroup`. [ExecutionGroup](../src/renderer/components/chat/ExecutionGroup.tsx) owns the summary,
findings and frame. [StepGroups](../src/renderer/components/chat/work/StepGroups.tsx) draws both the
preview and the open list. Full transcript detail retains separate messages and its own read grouping.

- **#921** brought reasoning, tools, skills, MCP and edits into a single expandable timeline. A new
  streaming reply and its committed work share the same card. Text for the person, including narration,
  stays in the conversation. A steer or an intervening reply can divide one turn into multiple cards.
  A finalized A2UI view gets its own message row and stays out of the step count. Bot cards for a run
  follow the run, or its mail row when embedded. See [history rows](../src/renderer/components/chat/chat-stream-utils.ts)
  and [bot cards](../src/renderer/components/chat/bots/BotCards.tsx).
- **#935** gives the Manus-style timeline a vertical line and a separate status mark per step. The
  tool action is a single-line pill. The head toggles the card across its width, including its title.
  Copy has a separate hit target. Touch uses the 44 px minimum target.
- **#937** replaced the summary-only folded result with the same **3.5-row preview** during and after
  work. Up to three rows fit naturally. For four or more, the list keeps the latest four grouped rows.
  The oldest of those tucks under the head and fades in from the top. The name describes the visual
  effect. [The CSS](../src/renderer/styles/components.css) crops 40% of one standard row height
  (`--sc-control-lg`, or `--sc-touch-target` on touch) and fades over the remaining 60%. Focusing a
  control by keyboard or expanding a disclosure in that first row removes both effects. Open details
  grow in the flow of the transcript. There is no separate preview scrollbar.

The preview reserves places for streaming thought and tool rows before taking the tail of saved steps.
Pending individual calls in a hydrated live batch wait for their turn so the active call stays visible.
A thought still arriving can supply a live cue before the reply text even with saved thinking hidden.
The list uses stable keys and `useListMotion` for arrivals while the live preview advances. Expanding
restores the full list in rendering slices and includes routed skills. Folding returns to the latest rows.

A running list closes a grouping batch at each previous message boundary it has already shown.
New arrivals cannot regroup those rows. Batching survives completion for that mounted list. A fresh
mount can combine same-intent calls and reads that arrived in separate batches. See
[StepGroups tests](../src/renderer/components/chat/work/StepGroups.test.tsx).

## Rows by intent

[Grouping](../src/renderer/components/chat/work/work-steps.ts) combines consecutive calls with the
same meaningful intent, ignoring case. Only thinking can intervene. A generic intent adds no label.
Skill and memory activity keeps its own identity. Two or more collapsible reads can share a read group.
A failed step or a request to reveal a finding opens its containing group. Every call keeps its details.

In the main timeline, with thinking visible, consecutive reasoning blocks merge into a thought row
before the next step. Inside an intent group thoughts can fold into the next call. The hidden-thinking
preference suppresses saved thoughts and their counts. A thought with no following call can stand alone.

A [ToolCard](../src/renderer/components/tools/ToolCard.tsx) row is one disclosure all the way to the chevron.

- The timeline mark shows progress, success, interruption or error. Inside the action pill come the
  tool icon, MCP badge when applicable, intent or tool label and target. An intent group already gives
  its calls their shared intent. An MCP tool or device retains its name. Learning activity uses the
  skill or memory label. A path starts with the file name. A target that repeats the intent drops out.
- Diff figures, diagnostics, state, exit code, thought count and duration sit outside the pill as
  applicable. The target gives up space before the intent. A clipped sliver under 32 px disappears.
  The open body can omit an already visible target only while the measured row shows it in full.
- A replacement edit offers the path, Copy and a collapsible diff. In the timeline a body containing
  a diff scrolls at `min(10rem, 25vh)`. A command retains a multi-line command and its exit, timeout
  and elapsed details as applicable. The call's elapsed time can include model time.

## Live output

The folded live card shows the current activity, detail and clock without mounting the full output
stage. Opening it lets [LiveStepPeek](../src/renderer/components/chat/LiveStepPeek.tsx) show the
current tool or agent in a shared stage. Its height is 10rem, reduced to 6rem in short split panes
([work-card.css](../src/renderer/styles/work-card.css)). It follows new output until the reader moves
away. A silent command keeps its prompt. Coordination calls get a description in words. A todo or
coordination call can leave the last real output dimmed. The editable plan stays outside the card.
A finished run can retain its own read-only todo snapshot.

When the stage already shows the last running call, the list omits that call until it ends, except
when the list would be empty. A group keeps its count and omits the call inside. The reader can follow
overlapping calls or open an agent lane with its own step strip. A parent waiting for workers can show
their activity, subject to the [work board](work-board-design.md) rules for avoiding duplicate rows.

## Head and findings

The head condenses repeated information. A run with skill or memory activity, or several live tools,
uses counts. Otherwise the toggle can describe what ran. A visible reasoning step can add Thinking.
Routed skills, reads and named skill operations count once per name. Skill management alone does not
create a Skills used finding. On narrow screens the clock and disclosure remain available, with counts
in the accessible name. A settled head fits one line. A goal or todo phase can name a clean run.
An error, interruption or unfinished todo list takes precedence over a success title.

[ExecutionGroup](../src/renderer/components/chat/ExecutionGroup.tsx) builds finished findings from the
recorded outcomes. [WorkMetrics](../src/renderer/components/chat/work/WorkFacts.tsx) renders verdicts
before the short action chips. Findings remain available while folded. A compact head already counts
skills, so the compact view hides that chip. A single main-agent skill read can also speak for itself
on the open timeline.

| Finding | What selecting it does |
| --- | --- |
| Failed check, command or other call | Opens the steps at the cause when a call ID is available. A verdict includes the nonzero exit code when known and up to two lines of cause. |
| Passing check, interrupted or unknown result | Shows the corresponding step. The test count comes from the runner. |
| Files and line totals | Opens Changes, or shows the recorded steps in a read-only journal. |
| Shared files | Goes to the first overlapping peer when available. The tooltip distinguishes other worktrees. |
| Protected steps | Reveals a shared-checkout refusal. The guard prevented an operation, so this carries no failure verdict. |
| Preview or a pull request | Opens the detected development server in Preview, or the PR in the appropriate repository view or browser. Read-only journals omit Preview. |
| Skills | Opens the steps and reveals the first identifiable read. Prompts and subagent reads can also supply names. |
| Errors along the way | Shows the first intermediate error. The tooltip distinguishes retries that succeeded from errors the turn went past. |

When findings or recorded skills make Copy available, it copies a plain-text summary with the facts,
time, cause, files, checks, intermediate errors and preview address that exist. A step link can wait
for a long list to mount in slices. See [reveal-step](../src/renderer/components/chat/work/reveal-step.ts)
and the [chip tests](../src/renderer/components/chat/ExecutionGroup.chips.test.tsx).

## Red only when the work ended in an error

The card and the board's check row use the same evidence. One failed call in the middle of a turn
can remain visible as a failed step after its card has recovered.

1. [Command status](../resources/gui-bridge/command-verdict-core.ts) separates passed, failed, refused,
   interrupted and unknown results. An exit code of zero cannot override printed test failures or type
   errors. A filtered type check's silence cannot prove a pass. A refused shell call never ran. A
   recognized negative probe, such as a simple search with no matches, answers a question.
2. [Job deliveries](../src/renderer/components/chat/completion-events.ts) match an asynchronous result
   or a wait result to the call that started the job. Job IDs can repeat across restarts. An outstanding
   job has no pass, and a lost one is interrupted.
3. [Work checks](../src/renderer/components/chat/work/work-checks.ts) settle failures against later
   successes that started after the failure ended. The main agent can resolve a subagent's failure.
   A subagent can resolve its own. Commands match by normalized text and folder, including a leading
   directory change. Edits must cover every affected file, ignoring hashline tags. Desktop actions
   match by command and target. Other calls match by tool and arguments apart from intent.
   A wider passing check can cover an earlier failure under `coveredBy`. A corrected command chain
   can qualify under `retriesChain`. A separate failure reported by the transcript remains separate.
4. [Turn scope](../src/renderer/components/chat/work/work-findings.ts) carries evidence across cards.
   While the turn runs its failures are provisional. At the end, a standing failure matters if it was
   the final step with no subsequent answer or stop, its check kind's last run, or on the card right
   before an error ending. A later main-agent success can repair an earlier card. Other failures
   appear as neutral intermediate errors. Copy lists recovered and passed-over calls separately.

The [verdict replay](../src/renderer/components/chat/work/work-verdict-replay.test.tsx),
[property tests](../src/renderer/components/chat/work/work-verdict.property.test.ts) and
[turn scenarios](../e2e/work-card-turn.e2e.ts) exercise this distinction.

## Design history

The October 2026 prototypes compared actions squeezed into the head, a separate row of chips and a
permanent list of steps. Labeled findings won because a failure needed room for its cause. A later
comparison of a stat strip with a receipt led to the verdict block and compact chips. The separate
Outcome disclosure and the main replay strip repeated the steps. The November turn-wide verdict
addressed a second problem, where one card could appear to finish in error while a later card in the
same turn had already fixed it. The December timeline keeps those findings and adds recent context
without requiring the reader to open every card.
