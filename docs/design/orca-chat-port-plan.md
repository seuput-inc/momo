# Orca chat port (#69)

**Implementation review for v0.18.30.** The 2026 port inventory is archived. Its baseline was Momo
`182f6da`, and its source was stablyai/orca at `d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f`
(MIT, copyright 2026 Lovecast Inc.). The
[original inventory and decisions](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/design/orca-chat-port-plan.md)
preserve the component comparisons, experiment results, and before screenshots inventory. The numbers below
retain the references used by the source and tests.

## 1. Scope and provenance

The inventory covered 1,065 renderer and 242 shared files in Orca. Class A meant presentation using existing
state, B required an existing host capability and C proposed a new capability. Those classifications describe
the planning baseline. They do not establish that a feature shipped. The
[notice generator](../../scripts/generate-third-party-notices.ts) records the upstream revision and source pairs
in `ORCA_CHAT_PORT_COMMIT` and `ORCA_CHAT_PORT_FILES`. See [third-party notices](../../THIRD_PARTY_NOTICES.txt)
for attribution.

## 2. How a turn reaches the screen

1. [RPC events](../../src/renderer/hooks/use-rpc-events.ts) update the tab's
   [session stores](../../src/renderer/stores/session-runtime-context.tsx).
2. [ChatStream](../../src/renderer/components/chat/ChatStream.tsx) projects history and the live turn into
   virtual rows. [Row helpers](../../src/renderer/components/chat/chat-stream-utils.ts) group work, identify the
   live tail and preserve unchanged rows. A reply can stream beside a persistent work card.
3. [MessageBubble](../../src/renderer/components/chat/MessageBubble.tsx) presents prompts and replies.
   [ExecutionGroup](../../src/renderer/components/chat/ExecutionGroup.tsx) owns the work summary and disclosure.
   The [work card design](../work-card-design.md) covers the timeline, compact actions and folded preview.
4. A tool that supplies an A2UI view gets a conversation row of its own. Local prompt and bot surfaces share
   the [A2UI catalog](a2ui.md). Their owners handle replies and actions. See the
   [component map](orca-chat-components-roadmap.md) for the renderer entry points.

## 3. Transcript behavior

### 3.2.2 Viewport guarantees

[Transcript viewport scenarios](../../e2e/transcript-viewport.e2e.ts) cover the interactions below, including
the phone layout. The virtualizer stays in ChatStream. The [viewport modules](../../src/renderer/components/chat/viewport)
keep scrolling, measurement, selection, navigation and search policies together.

| Situation | Behavior | Implementation |
| --- | --- | --- |
| A reply grows | A view following the tail stays there through appends and remeasurement. A reader scrolling away keeps control. Gestures consumed inside a nested scroller, zoom and editing keys leave follow state alone. | [Scroll](../../src/renderer/components/chat/viewport/scroll.ts), [reader input](../../src/renderer/components/chat/viewport/reader-scroll-input.ts) |
| Switch sessions or open a split | A reader away from the tail returns to the saved row and offset. A pinned tab tracks the latest message, including delayed growth. | [Live view](../../src/renderer/components/chat/viewport/live-view.ts), [row measurements](../../src/renderer/components/chat/viewport/row-measurements.ts) |
| Wake or receive a new snapshot | Hold a surviving visible row as changed content above it settles. A reader gesture releases the hold. | [Content anchor](../../src/renderer/components/chat/viewport/content-anchor.ts) |
| Reach older history | Prepending a page preserves the reader's position. A session becoming ready can retry an earlier page failure. | [Older-history tests](../../src/renderer/components/chat/ChatStream.older-history.test.tsx) |
| Navigate between turns | The rail lands on the chosen turn. The jump control accounts for unseen finalized rows and returns to the live edge. | [Navigator](../../src/renderer/components/chat/viewport/ConversationNavigator.tsx), [new rows](../../src/renderer/components/chat/viewport/new-rows.ts), [jump control](../../src/renderer/components/chat/viewport/ChatJumpPill.tsx) |

### Find

Search covers the visible text of every loaded prompt and reply. [The index](../../src/renderer/components/chat/viewport/transcript-find.ts)
renders unmounted messages off screen through the same components. [Text extraction](../../src/renderer/components/chat/viewport/find-text.ts)
preserves reading order and block boundaries. A phrase can cross inline emphasis. Reasoning, tool output,
hidden link destinations, buttons, line numbers and timestamps are excluded. The
[matcher](../../src/renderer/components/chat/viewport/find-match.ts) maps folded strings back to the original
text. A step can open a folded prompt, scroll a code block to the match and
[mark the text](../../src/renderer/components/chat/viewport/find-marks.ts) without replacing the row.

## 4. Design decisions still visible in the code

- **D1. Data ownership.** The renderer uses the [shared API](../../src/shared/omp-api.ts). Desktop transport
  enters through [Tauri preload](../../src/preload/tauri.ts). Session data remains scoped to its tab.
- **D2. Editor.** [InputArea](../../src/renderer/components/layout/composer/InputArea.tsx) keeps a textarea
  and separate attachment state. [Submission](../../src/renderer/components/layout/composer/use-composer-submit.ts)
  composes the outgoing prompt.
- **D3. Bundle budget.** [Tool renderers](../../src/renderer/components/tools/index.tsx) load specialized views
  on demand. The [first-screen check](../../scripts/check-main-bundle.ts) evaluates the built import graph
  against `WEB_FIRST_SCREEN_JS_BYTES` (2,334,000 for v0.18.30). The old plan's measurements belong to its builds.
- **D4. Design tokens.** [The token table](../../src/renderer/styles/tokens.css) maps surface, type, focus and
  color roles to Momo's `--sc-*` variables. Use [shared components](../../src/renderer/components/common/README.md)
  for controls. [The layout review](orca-parity-overhaul.md) traces how the desktop regions fit together.
