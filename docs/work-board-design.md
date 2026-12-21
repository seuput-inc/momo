# Work board — design record

In v0.18.30 the board describes the current session. The desktop opens it from a chevron on the
composer's work rail. A phone includes it in the rail's single bottom sheet. The right margin of the
transcript stays free. The side panel has a separate [Work summary](../src/renderer/components/panels/WorkSummaryPanel.tsx)
for project sessions and [Home](../src/renderer/components/bots/BotInspectorHome.tsx) for bot chats.

## Where to find work

[WorkRail](../src/renderer/components/layout/work-rail/WorkRail.tsx) follows its pane. When the
desktop side panel holds the work, the rail takes no space. With the panel closed, the
[rail model](../src/renderer/components/layout/work-rail/work-rail-model.ts) decides whether anything
needs watching. A quiet session can have no rail at all.

| Session | What brings up the rail | What it offers |
| --- | --- | --- |
| Project | Open todos, local changes, a branch ahead or behind, running or failed checks, a development server or active agents | Branch and todo progress, change totals, checks and port when available. Desktop actions lead to the corresponding panel views. |
| Bot | An item needing the owner, active workers or items in progress, or an idle worker with a branch to merge | Status counts and, when available, the mean token rate of distinct working sessions with a valid sample. Waiting items and routines alone leave the rail hidden. |

On desktop **Reply** opens the first item needing attention without a question. **Merge** appends a
request to the chat. The bot's questions have their own [question dock](../src/renderer/components/bots/BotQuestionsDock.tsx).
A displayed count never authorizes an answer or a merge.

- On desktop [WorkBoardChip](../src/renderer/components/layout/work-board/WorkBoardChip.tsx) provides
  a chevron when it has a status label. It opens an inline panel over the transcript, usually upward.
  The available space and a 50dvh ceiling bound the scrollable body. Needs you is listed first. Now,
  the plan and Current work open from their summaries. Reopening starts a new set of disclosure
  choices. A second tap, outside press, back action, upward dismissal gesture or navigation closes it.
  An in-place expansion keeps the panel open.
- On a phone a tap or an upward swipe of at least 24 px on the line opens
  [WorkRailSheet](../src/renderer/components/layout/work-rail/WorkRailSheet.tsx). A project session
  shows meters, the board's attention and activity, then Work with the plan and current work. A bot's
  Home puts meters above its sections and the board below Workers. Home already lists the items and
  workers, so its embedded board omits item questions and opened sessions.
- The [transcript](work-card-design.md) can show children while the parent waits or between turns.
  [Shared visibility rules](../src/renderer/hooks/use-panel-holds-work.ts) avoid repeating workers
  already covered by the panel or the phone rail.

## Four zones today

[WorkBoard](../src/renderer/components/layout/work-board/WorkBoard.tsx) reads per-tab state and
[boardCounts](../src/renderer/components/layout/work-board/work-board.ts). Empty zones take no space.
The desktop head holds the pulse, project when applicable and account meters. The board name is
available to screen readers. The phone sheet uses the sidebar's usage line for accounts. Metered
provider charges stay separate from estimated subscription costs.

1. **Needs you** counts questions, approvals and waiting children. A request reported both locally
   and by its host appears once. A blocking prompt can receive focus from its row. A bot item opens
   through the bot's item controls. Sign-in prompts stay out of this list.
2. **Now** shows the turn's latest step, subagents, jobs and opened sessions. A model wait can replace
   the activity label. Child rows can add the step, question or report on a second line. A finished
   child with unmerged work gets an informational merge state. The section listing children has the
   Work tree button. Delegation depth and live descendants describe the tree.
3. **Goal & todos** uses the title appropriate to the available data. The goal shows its status and
   the greater share of budget or time used. The list leads with the active task. Finished tasks fold
   into a count. Abandoned tasks stay out of the completion denominator. Instructions received since
   the last list change appear above the list. Their arrival alone says nothing about coverage.
4. **Current work** draws [session rows](../src/renderer/components/layout/work-board/WorkBoardSession.tsx)
   for the turn's edits, applicable child contributions, branch and unlanded work, checks, servers,
   peers, recalled memory, skills and protected steps. A quiet board can use the last finished turn.
   Changes count the session's own edits and its family separately from unrelated checkout peers.
   The newest check uses the [work card verdict](work-card-design.md#red-only-when-the-work-ended-in-an-error).
   A failed check belongs here. Only requests for a person belong in Needs you.

Rows lead with a kind or state mark, a short label and a figure. When the row has more information
and no action, tapping can open the full label and tooltip text in place. Long sections fold their
remaining rows. [Row components](../src/renderer/components/layout/work-board/board-parts.tsx) and
[board styles](../src/renderer/styles/work-board.css) keep them inside the pane. Rows enter and leave
once. The head pulse carries ongoing activity and the shared clock pauses in a hidden window.

The [rail tests](../src/renderer/components/layout/work-rail/WorkRail.test.tsx),
[sheet tests](../src/renderer/components/layout/work-rail/WorkRailSheet.test.tsx),
[meter tests](../src/renderer/components/layout/work-board/BoardMeters.test.tsx) and
[board tests](../src/renderer/components/layout/work-board/WorkBoard.test.tsx) cover visibility,
composition and attention. [Work board E2E](../e2e/work-board.e2e.ts) exercises the session flow.

## Historical designs from October and November 2026

The following comparisons describe the former docked column and phone strip. Their measurements and
placement decisions belong to those experiments. The December work rail and sheet supersede them.

## References (patterns, not copies)

Written from working knowledge of these products; their docs are text and say little about layout, so nothing
below was measured from screenshots.

| Reference | Pattern worth taking | Fit for Momo |
| --- | --- | --- |
| Linear issue sidebar | Properties as quiet label/value rows; headers are small and muted; hover reveals affordances; collapsible groups remember their state. | Yes: small section headers with a fold chevron, persisted. |
| Vercel deployment status | One status line at the top ("Building · 2/5 steps"), a step list with per-step durations, the live step pulses. | Yes: the status line, the turn's last steps with durations. |
| Raycast | Dense rows, two-line items (title + muted subtitle), tabular numbers, everything keyboard-reachable with a hint chip. | Yes: two-line agent rows, `⌥B` chip on the waiting section. |
| Arc | Pinned/attention items rise to the top; calm, colourless chrome with colour only where something needs you. | Yes: waiting on you first, wearing the only wash. |
| Cursor / Zed agent panels | Plan as a checklist with the active step emphasised; a running tool shown as a muted second line; model badge per agent. | Yes: todos with the active row, the agent's current tool and its model's mark. |

Constraints from Momo's own language: no new colours (state colour only: info = working, success = done,
warning = needs you), no cards inside cards, `--sc-*` tokens, reduced motion respected, no layout shift of the
transcript (the board takes its width from the margin, and the columns move together only when it appears).

## Directions compared

All three share one markup and data model; they differ in how the head and the sections are drawn.

- **A — Quiet list.** Small muted head, a plain status sentence, sections divided by hairlines.
  Closest to the first version. Reads fine, but the whole session's state is a sentence: progress is not visible
  at a glance, and the sections blur into one column of rows.
- **B — Status first.** The head carries the session's state: a calm pulse, the status line in the primary text
  weight ("4 working · 1 waiting on you") and a segmented bar for the todo progress with "3/7 done" beside it.
  Sections are separated by space, not rules; only the waiting section wears a wash.
- **C — Rail.** Every section hangs off a thin vertical rail with a node at its header, like a timeline.
  It makes the turn's steps feel connected, but the nodes add a column of marks that compete with the state dots,
  the rail costs 16 px of a 264 px board, and the nodes are hollow rings that read as todo checkboxes.

Captures (1600 px, light/dark × en/ko, running and just-ended turn) were taken for each and compared.

## Pick: B

1. The one thing a margin board must do is answer "what is going on" without reading: B's status line plus bar
   does that in two lines; A needs the reader to scan, C spends the space on decoration.
2. The warning wash plus top position makes "waiting on you" the single loud element, which is the intended
   hierarchy; in C the rail nodes are as loud as the content.
3. Space instead of rules keeps the board quiet next to the transcript, so the colour of state dots and the
   segmented bar are the only colour on it — the same rule the rest of the app follows.
4. It survives Korean: the longest status line ("4개 작업 중 · 1개가 답변을 기다려요") fits the 264 px board at
   `--sc-font-md`; the "3/7 완료" caption sits on the bar's row, not in the sentence.

## Round 2: four zones (25 Oct 2026)

The user's brief (verbatim, "토큰 아끼지말고 더 개선할래 리디자인급으로": go further, redesign level) after round 1 (v0.73: truthful head, callout blocks, kind icons, coarse clocks) polished the nine-section column without changing it. Defects still on screen: the head sentence wrapped at 320 px even at 1600 ("6개 실행 중 · 1개 답변 대기 · 하위 세션 1개 답변 대기 · 1개 실패", "1개 실패" alone on line two); what needs the person was split over three places (own questions and plan review, a failed check, a child waiting for an answer as a tinted row lower down); nine possible sections in one column, so at 1600×1000 the result (Current work) sat below the fold; "Tools used" repeated the live work card in the transcript beside it; the Goal section repeated the goal dock bar and the quota gauges repeated the sidebar's usage block, both on screen at once; "Open the work tree" was an action row among status rows; a finished board said "Idle" and nothing about what the turn had done.

Hard constraints kept: one line per row (only child rows have a muted second line), no row widens the board, long lists fold into "+N more", no close and no setting, docking by the existing fit rules, the strip expands in place, "Current work" keeps its name and content, the money rule, children at work stay visible in the transcript, nothing visible by default disappears unless it duplicates what is on the same screen, one running animation.

Since 25 Nov 2026 (the owner's decision, Orca's dashboard row) a row stays one line only until a tap opens it: a row with no tap of its own shows its whole label and its tooltip's lines in place ([row rules](../.momo/rules/work-board.md)).

Two structurally different directions were built over the same stores (throwaway prototypes behind the harness's `?design=x|y`), captured in ko dark and en light at 1600×1000, 1300×900 (the narrowest dock, 264 px), 390×844 and in the live "waiting on children" state, and compared:

- **X — four zones.** *Needs you* (every ask in one callout: a question, a plan review, a child waiting for an answer; each row says which in a fixed-width word and jumps to it), *Now* (the turn's current step, subagents, jobs and running children in one section), *Plan* (the goal as the lead line, the bar in the header, then the todos) and *Current work*. A one-clause head.
- **Y — glance + drill.** Today's sections, but each says one line in its header when folded ("실행 중 6 · 가장 오래 4분", "할 일 7/12 · Fold every finished step", "현재 작업 · 파일 7개 +112 −37"), and the least urgent open sections fold themselves until the board fits its room (a fold the person opens stays open).

| | Before | X | Y |
| --- | --- | --- | --- |
| Docked, busy, 1600×1000 (952 px of room): board height | 1013 px, Current work's last rows below the fold | **850 px**, every zone above the fold | 931 px, every section above the fold with 21 px to spare |
| Narrow dock, busy, 1300×900 (852 px of room) | 1013 px | 850 px (fits, 2 px spare) | 744 px, because todos and goal fold into summaries |
| Live, waiting on children, 1600×1000 | 991 px | 769 px | 909 px |
| Quiet after a turn | 302 px, head "Idle" | 278 px, head says the outcome | 302 px, head says the outcome |
| Phone strip open, panel capped at 404 px | 1313 px (3.3 panels) | 1078 px (2.7) | 493 px (1.2; only Needs you stays open) |
| Head | 93 px, two lines | 51 px, one | 76 px, one (a plan bar line) |
| Nothing hides behind a click | yes | **yes** | only when the room is short (folded sections show a summary, their rows need a tap) |
| Scannability | nine headers | four zones, one callout | nine headers with summaries |
| Risk | | section ids change (persisted folds are mapped once), tests of the removed sections | a layout measurement that re-folds sections as the room changes (flicker at the edge, hard to test in linkedom) |

### Pick: X

1. It is the shortest board in every state that matters: all of it is above the fold at 1600×1000 and in the narrowest dock, with no measurement, no auto-fold and no state the person did not choose. Y reaches its height by folding, which is the hiding the user ruled out, and it adds a feedback loop between content and room.
2. It answers the one question the board exists for. In X "what needs me" is one block with one count, said the same way by the head, the block, its live region and the strip's collapsed label (`boardCounts`); in Y the same things stay in separate sections and the figure is a chip.
3. It deletes duplication instead of summarising it: "Tools used" (the live work card beside the board lists the same calls; Now keeps the live step), the Goal section (its figure is the plan's lead line; the dock bar says the objective) and the head sentence's repeated figures.
4. Korean fits: the longest clause ("3개 확인이 필요해요") and "실행 6" share the 264 px line; row tags are two syllables in a 2.6 em column.

What replaced what X removed: the head's multi-clause sentence and its "1개 실패" / "하위 세션 … 대기" clauses → Needs you's count and rows; "Tools used" → Now's one live step (the finished calls are the work card's list); Running, Child sessions → Now; Todos, Goal → Plan; the plan bar from the head → the plan's own header; "Open the work tree" row → an icon button in the head of the section that lists the children.
