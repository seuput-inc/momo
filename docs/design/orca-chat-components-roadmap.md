# Chat component map

**Reviewed against v0.18.30.** The first Orca comparison on `orca/chat-ui-orca-parity` is archived.
Its [original matrix and delivery phases](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/design/orca-chat-components-roadmap.md)
predate the [#69 inventory](orca-chat-port-plan.md). This page maps those features to the current renderer.

## Conversation content

| Surface | Owner and behavior |
| --- | --- |
| Prompt and reply | [MessageBubble](../../src/renderer/components/chat/MessageBubble.tsx) renders text through [MarkdownRenderer](../../src/renderer/lib/markdown.tsx). [PromptFiles](../../src/renderer/components/chat/PromptFiles.tsx) displays attached files below the prompt. |
| HTML visual | [InlineVisualCard](../../src/renderer/components/chat/InlineVisualCard.tsx) uses a sandboxed iframe. The [shell](../../src/renderer/components/chat/inline-visual-shell.ts) builds separate policies for interactive visuals and inert HTML fence previews. The inert preview disables scripts. |
| Structured output | The [28-component catalog](../../resources/gui-bridge/modes/a2ui-catalog.json) includes Diagram, Media, File and Diff. [A2uiRenderer](../../src/renderer/components/tools/renderers/A2uiRenderer.tsx) displays the tool's surface. See [A2UI](a2ui.md) for validation and answers. |
| Work and reasoning | [StepGroups](../../src/renderer/components/chat/work/StepGroups.tsx) renders the Manus-style timeline. Status stays on the timeline and tool actions occupy a single line. A folded preview shows up to four recent rows, fading the oldest when full for roughly 3.5 visible rows. Focus or expansion can reveal that row. See [work cards](../work-card-design.md). |
| Subagent runs | [SubagentRunCard](../../src/renderer/components/chat/work/SubagentRunCard.tsx) presents a run. The [transcript cache](../../src/renderer/stores/subagent-transcripts.ts) resumes from byte offsets when reading more. |
| Reading aids | [Selection quote](../../src/renderer/components/chat/SelectionQuotePopover.tsx), [link preview](../../src/renderer/components/chat/LinkPeek.tsx) and the [turn navigator](../../src/renderer/components/chat/viewport/ConversationNavigator.tsx) now have renderer implementations. |

## Questions and bot actions

[PromptCard](../../src/renderer/components/dialogs/prompt/PromptCard.tsx) supplies the frame. The host builds
[local A2UI controls](../../src/renderer/lib/a2ui/prompt-surfaces.ts) under a Column for ordinary choices,
questions and fields. The request supplies literal text. Prompt values stay out of the transcript.
Tool approvals use [ApprovalCard](../../src/renderer/components/dialogs/prompt/ApprovalCard.tsx), with
their own approval semantics. [BotCards](../../src/renderer/components/chat/bots/BotCards.tsx) uses
[local bot surfaces](../../src/renderer/lib/a2ui/bot-card-surfaces.ts) for actions such as creating a bot
or signing in to a tool. The [confirmation design](bot-confirmation-cards.md) covers how these actions are resolved.

## Composer and attached files

[ComposerAttachments](../../src/renderer/components/layout/composer/ComposerAttachments.tsx) groups pictures,
uploads, folded pastes and files above the field. [DraftFileCards](../../src/renderer/components/layout/composer/DraftFileCards.tsx)
shows attached files immediately and waits briefly before resolving typed mentions. Uploaded paths stay in chips
until submission. [File intake](../../src/renderer/components/layout/composer/composer-files.ts) formats file
mentions for the message. The [composer scenarios](../../e2e/composer-files.e2e.ts) cover the draft and send flow.
