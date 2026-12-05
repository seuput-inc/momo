# Orca chat port — inventory and plan (#69, phase 1)

Phase 1 of bringing every Orca native-chat component into Momo. This document is the inventory and the plan; no
component is ported in this phase and no Orca code is copied into Momo yet.

- **Orca source, pinned for every later wave:** `stablyai/orca` commit `d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f`
  (2026-11-30, "fix(runtime): resolve identity selectors for folder-project workspaces (#53252)"). MIT,
  Copyright (c) 2026 Lovecast Inc. Read from a scratch clone outside this repository.
- **Momo base:** `origin/momo/58-integrated` at `182f6da` (the v0.2.0 line, new composer and single model selector).
- **Audited scope:** `src/renderer/src/components/native-chat/**` (1065 files: 895 source files, 103 876 lines;
  93 `*.fixture.tsx`; 77 tests) and `src/shared/native-chat/**` (242 files: 219 source files, 24 673 lines; 23 tests),
  plus what they import from the rest of Orca's renderer (below). `mobile/` is excluded.
- **Supersedes** the gap matrix in `docs/design/orca-chat-components-roadmap.md` (§2) as the list of what is left; that
  document stays as the record of Waves A–C already shipped.

## 1. How to read the inventory

Paths: `nc/` is Orca's `src/renderer/src/components/native-chat/`, `sh/` is Orca's `src/shared/native-chat/`. On the
Momo side `chat/`, `tools/`, `composer/` (`layout/composer/`), `dialogs/`, `common/`, `panels/`, `bots/`, `lib/` and
`stores/` are under `src/renderer/`; `core` is `native/momo/crates/core/src/`. A `*.fixture.tsx` beside a component is
part of its row.

**Classes.**

- **A** — presentation or client-only logic. It renders from data Momo's renderer stores already hold and calls only
  handlers the Momo component it replaces already has. Portable with Momo's tokens; no new IPC from the page.
- **B** — the component needs data or an action that Momo's Rust core already provides, through a channel the
  component (or its adapter) must now call. The row names the channel (`rpc:command` types are written `rpc <type>`;
  other names are entries of `core/ipc/channels.json`). Rows marked **glue** are Orca's own client data layer (session
  reads, sends, status projection, pane routing): Momo's core and stores already do that work, so the row is **not
  ported**; the ported components get a thin adapter to Momo's stores instead. This follows the architecture rule:
  behaviour stays in the Rust core, the page stays a thin bridge.
- **C** — needs a capability Momo does not have. The row names the missing capability (C1–C5, §3.4) and the smallest
  Rust-side addition.

**Momo status:** *exists* (Momo has a component doing the same job; the port replaces it), *partial* (Momo covers part of
it), *missing*.

**Size** (Orca non-test lines in the row): S < 300, M 300–1200, L > 1200.

**Orca dependencies outside native-chat** that recur below: shadcn `new-york-v4` primitives (`@/components/ui/*`:
button, tooltip, dropdown-menu, popover, dialog, collapsible, badge, switch, progress, sheet, ShortcutKeyCombo,
LoadingSpinner), `@/lib/class-names` (`cn`), `@/i18n/use-translate` and `@/i18n/i18n` (227 and 109 imports), zustand
`@/store` slices (worktrees, tabs, runtime status, agent status), the runtime RPC client (`@/runtime/rpc/*`,
`@/runtime/native-chat/*`: structured-agent-session calls, host capabilities, session ownership, journal reads), Electron
IPC through `@/runtime/*`, `@tiptap/*` (composer editor), `@tanstack/react-virtual`, `sonner` (toasts), `lucide-react`,
`@/components/comment-markdown/*` (Orca's markdown pipeline: react-markdown, remark/rehype plugins, KaTeX, Mermaid) and
`@/lib/syntax-highlighting/*` (Shiki TextMate core with Oniguruma WASM), `@/components/bots/*`, `@/lib/bot-*`,
`@/components/automations/*`, `@/components/provider-accounts/*`, `@/lib/workspace/*`.

## 2. Inventory

### 2.1 Renderer — `nc/`

| # | Orca path | Renders / does | Depends on in Orca | Momo equivalent | Class | Size |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | `NativeChatView.tsx`, `NativeChatResolvedView.tsx`, `NativeChatStructuredSession.tsx`, `NativeChatSurface.tsx`, `use-native-chat-surface.ts`, `NativeChatTranscriptViewport.tsx`, `NativeChatTranscriptColumn.tsx`, `native-chat-transcript-scope.tsx`, `native-chat-view-types.ts` | The chat pane shell: resolves a tab's session, mounts transcript, dock and Find | store (tabs, worktrees), runtime RPC session resolution, pane routing, bots | exists: `chat/ChatStream.tsx`, the tab views in `layout/` | B glue (tab:get-all, tab:set-view) | L |
| 2 | `NativeChatMessageList.tsx` | The transcript list over slots, virtualized | store, IPC, virtualization hooks | exists: `chat/ChatStream.tsx`, `chat/chat-stream-utils.ts`, `chat/transcript-row-estimate.ts` | A | M |
| 3 | `NativeChatCardFrame.tsx` (+fixture) | Card frame: avatar, heading, state pill, title, body, action slots | ui/button | exists: `chat/ChatCardFrame.tsx` (Wave B1) | A | S |
| 4 | `NativeChatDividerRow.tsx` | Centered labelled rule across the transcript | — | exists: `chat/ChatDividerRow.tsx` | A | S |
| 5 | `NativeChatPickerGroupHeading.tsx`, `NativeChatMentionOption.tsx` (+fixture) | `/` and `@` list group heading; one mention option (bot, agent, chat, file) | bots presentation | partial: `composer/CompletionList.tsx` | A | S |
| 6 | `NativeChatBotCreateOfferCard.tsx`, `NativeChatBotCreatedRow.tsx` (+took-over row), `NativeChatBotRequestCard.tsx`, `NativeChatBotCardSurface.tsx`, `native-chat-bot-cards.tsx`, `bot-request-folded-mail.ts`, `NativeChatOfferActions.tsx` (+fixtures) | Bot offer, created, took-over and request cards with their action bar | bots catalog, bot workspace, store, runtime RPC | partial: `chat/bots/BotCards.tsx`, `chat/bots/bot-card-kind.tsx` | B (bots:command, tab:open-bot-chat) | M |
| 7 | `NativeChatConnectorOfferCard.tsx`, `NativeChatConnectorAskerTag.tsx`, `NativeChatConnectorNoAccessNote.tsx`, `NativeChatToolAddedCard.tsx`, `NativeChatSignInOffer.tsx`, `NativeChatGoogleOfferCard.tsx`, `google-offer-face.ts` (+fixtures) | Connector offers (Slack, GitHub, Linear, Google), "asked by" tag, no-access note, tool-added card, sign-in offer | connectors, Slack, Google setup, bots, provider accounts | partial: `chat/bots/BotCards.tsx` (added tools/connectors), `bots/BotConnectors.tsx` | B (bot-connectors:command, rpc mcp_action / mcp_reauth, accounts:add-cli-start) | M |
| 8 | `NativeChatWebhookCard.tsx` | A webhook-triggered run's card | automations, bots, worktrees | partial: `tools/renderers/ScheduleRenderer.tsx` | B (schedules:command) | S |
| 9 | `NativeChatImportPlanCard.tsx`, `NativeChatImportDoneCard.tsx` (+fixtures) | Offer to import another tool's setup; import finished | imports, bots, store | partial: `bots/ImportBotDialog.tsx`, `dialogs/ImportForeignDialog.tsx` (dialogs, no transcript card) | B (bots:command, rpc import_foreign_session) | S |
| 10 | `NativeChatMemoryUpdatedRow.tsx` (+fixture) | "Memory updated" row with the changed lines | bots memory | partial: `bots/memory-lines.ts` | B (ai-memory:recent, ai-memory:read-page) | S |
| 11 | `NativeChatAutomationCardDetails.tsx`, `use-automation-card-details.ts` | An automation's facts and recent runs inside a card | automations, runtime RPC | partial: `tools/renderers/ScheduleRenderer.tsx` | B (schedules:command, schedules:log) | S |
| 12 | `NativeChatClientAskRequestCard.tsx` | A client's request to a bot, answered inline | bots, runtime RPC | partial: `bots/QuestionInbox.tsx`, `bots/LegacyPeerRequests.tsx` | B (bots:command, extension-ui:respond) | S |
| 13 | `NativeChatComposerRoomProvider.tsx`, `native-chat-composer-room.ts`, `native-chat-room-context.ts`, `native-chat-room-send.ts`, `native-chat-mention-chats.ts`, `native-chat-recent-mentions.ts`, `native-chat-markdown-mentions.tsx`, `NativeChatBotHomeScope.tsx`, `native-chat-bot-kickoff-view.ts`, `native-chat-session-history-scope.ts`, `native-chat-workers-context.tsx` | Bot rooms: `@` members, a bot's chats, recent mentions, bound mentions in replies, bot home scope | bots, store | partial: `bots/rooms/BotRoom.tsx`, `composer/mention-sessions.ts` | B (bots:command, sessions:list, tab:open-bot-chat) | M |
| 14 | `NativeChatTypedByTag.tsx` (+`NativeChatTypedBy.fixture.tsx`) | "Name · device" over a message another person typed on a paired computer | — | missing | B (the prompt origin the bridge records, `rpc prompt_origin_set`; carried on the message) | S |
| 15 | `native-chat-composer-field-props.ts`, `native-chat-composer-glow.ts`, `native-chat-prompt-editor-handle.ts` | Composer field props, the glow after an insert, editor handle | tiptap | exists: `composer/ComposerField.tsx` | A | S |
| 16 | `native-chat-timeline-fixture-data.ts` | Shared fixture data | bots | test-only: `src/renderer/dev-harness/` | A | S |
| 17 | `antigravity-auth/**` (7) | Antigravity sign-in chip, recovery, method choices, strip | Antigravity sign-in IPC, provider accounts | partial: `settings/accounts/AddAccountModal.tsx` (agy accounts) | B (accounts:add-cli-start, accounts:cli-login-status) | M |
| 18 | `appearance/**` (10) | Chat appearance root class and CSS, text-size steps and ⌘+/⌘− actions, backdrop, settings button | settings store, terminal font prefs | partial: `styles/components.css` (`--sc-*`), Settings | B (desktop prefs: a chat text size key) | M |
| 19 | `attachments/chips/**` (10) | Image attachment chips and preview, pending-attachment cache, reattach rules | runtime RPC | exists: `composer/ComposerAttachments.tsx`, `ComposerThumbnail.tsx`, `composer-files.ts` | B (draft-pictures:put/read/remove) | M |
| 20 | `attachments/intake/**` (10) | Drop surfaces (pane, workspace files, OS files), resolved-path attachments, notices | store, worktrees, imports, IPC | partial: `composer/use-composer-attach.ts`, `DraftFileCards.tsx` | B (fs:stat, fs:upload-to-host) | L |
| 21 | `attachments/uploads/**` (3) | Attachment owner, staging, upload to the host | IPC, runtime RPC | exists: core staging behind fs:upload-to-host, draft-pictures | B glue | M |
| 22 | `automation-run/NativeChatAutomation{Mark,ResultRow,RowFrame,RunBody,RunInstructions,RunRow,SavedRow}.tsx`, `NativeChatWaitRow.tsx`, `automation-run-wording.ts`, `automation-run-link-button.ts` (+fixtures) | Automation run, saved, result and wait rows and their wording | automations, bots, worktrees, runtime RPC | partial: `tools/renderers/ScheduleRenderer.tsx`, `src/shared/schedule-result-note.ts` | B (schedules:command, schedules:log) | L |
| 23 | `automation-run/NativeChatWebhookSetupCard.tsx` (+fixture) | Webhook setup card: URL, key and secret | automations, Google | partial: `bots/BotConnectors.tsx` (webhook source) | B (schedules:command, webhook source) | S |
| 24 | `bot-items/**` (4) | Bot item note rows, item chips and their preview, clusters | items, bots, store | partial: `chat/bots/BotCards.tsx` (`itemNotes`), `bots/items/*` | B (bots:itemsV2, bots:itemsChange) | M |
| 25 | `composer/NativeChatComposer.tsx`, `NativeChatComposerPane.tsx`, `native-chat-composer-types.ts`, `ComposerSurroundings.fixture.tsx`, `composer/AGENTS.md` | Composer pane: field, toolbar, strips and cards around it | — | exists: `composer/InputArea.tsx`, `ComposerLive.tsx` | A | M |
| 26 | `composer/controls/NativeChat{ActionButton,AttachButton,ComposerActions,ComposerPrimaryButton,ComposerToolbar,ComposerTabStrip,ComposerNotices,DictationButton}.tsx`, `native-chat-composer-{placeholder,notice,error-detail}.ts`, `use-native-chat-composer-notice.ts`, `use-native-chat-steer-chord-preview.ts` (+fixtures) | Toolbar with priority give-way, round Send/Stop/Steer, attach and mic buttons, notices, placeholder | ui/button, tooltip | exists: `composer/ComposerToolbar.tsx`, `send-slot.ts`, `ComposerUnderField.tsx`, `RunChip.tsx` | A | M |
| 27 | `composer/controls/NativeChatComposer{ModeChip,PlanChip,GoalChip,Details}.tsx`, `use-native-chat-composer-session-options.ts`, `NativeChatComposerPermissions.fixture.tsx` | Mode, plan and goal chips; per-session details | store | exists: `composer/ComposerModes.tsx`, `ApprovalControl.tsx` | B (rpc set_plan_mode, rpc set_goal) | S |
| 28 | `composer/controls/NativeChatComposerBranchPicker.tsx`, `NativeChatComposerWorkspace.tsx`, `native-chat-composer-workspace.ts` (+fixture) | Branch and workspace chip in the composer | git, worktrees, terminals, store | partial: `dialogs/BranchPickerDialog.tsx`, `dialogs/WorkspaceDialog.tsx` | B (sidecar:select-project, rpc git_branches, rpc worktree_create) | M |
| 29 | `composer/editor/**` except row 30 (32) | The Tiptap prompt editor: file, image, skill, side-chat pills; prompt document; hard breaks; unkerned runs; caret edges; keydown; typed insertion; dictation field props | `@tiptap/*`, store | exists (as a textarea): `composer/ComposerField.tsx`, `InputArea.tsx`, `paste-marker-edit.ts`, `use-composer-keys.ts` | A (decision D2) | L |
| 30 | `composer/editor/NativeChatBotChatChooser.tsx`, `NativeChatBotMentionPill.tsx` (+fixture) | Choose which bot chat a mention goes to; the bot pill | bots, tiptap | partial: `bots/rooms/BotRoom.tsx` | B (bots:command) | S |
| 31 | `composer/focus/**` (9) | Composer destination registry, focus intent, typing redirect, root key routing, reveal focus | terminals | exists: `composer/keep-focus.ts`, `use-composer-field.ts` | A | M |
| 32 | `composer/pickers/NativeChat{AutocompleteMenus,ComposerMenus,MentionChatList,PickerParts}.tsx`, `use-native-chat-{picker-state,picker-dismissal,picker-context,picker-command-dispatch,preferred-suggestion,mention-chat-drill,composer-command-picker,composer-catalog}.ts`, `native-chat-picker-empty-text.ts` (+fixtures) | `/` and `@` menus: listbox, status, empty text, keyboard, drill into a bot's chats | — | exists: `composer/CompletionList.tsx`, `use-completion-menu.ts`, `ComposerPickers.tsx`, `SkillPickerOverlay.tsx` | A | L |
| 33 | `composer/pickers/native-chat-{codex,omp,opencode}-slash-command-descriptions.ts`, `native-chat-slash-command-descriptions.ts`, `structured-agent-session-command-refresh.ts`, `native-chat-skill-discovery-context.ts`, `use-native-chat-skills.ts`, `use-native-chat-resume-command.ts`, `use-native-chat-side-chat-command.ts`, `use-native-chat-mention-files.ts`, `native-chat-file-mention-token.ts`, `native-chat-agent-reference-send.ts` | Command catalogs and descriptions, skill discovery, `/resume`, `/side`, file mentions | runtime RPC, IPC, store, worktrees | exists: `lib/command-registry.ts`, `composer/use-composer-commands.ts` | B (rpc get_available_commands, rpc get_skills, sessions:list, fs:search, rpc btw) | L |
| 34 | `composer/submit/**` except `use-native-chat-pty-composer-send.ts` (11) | Structured send: submit, transport, dispatch, interrupt, goal-mode submit, send state, outcome text | IPC, terminals, store | exists: `composer/use-composer-submit.ts`, `lib/composer-submit.ts`, `stores/outbox.ts` | B glue (rpc prompt / steer / follow_up / abort) | L |
| 35 | `composer/submit/use-native-chat-pty-composer-send.ts` | Send into a terminal agent's input line | PTY | missing | C1 | S |
| 36 | `conversation/projection/**` (12) | Message-list projection, unit reuse, turns, `/clear` fade and floor | — | exists: `stores/messages.ts`, `chat/chat-stream-utils.ts` | A | M |
| 37 | `conversation/slots/**` (17) | Transcript slots, streamed slots, quiet-turn rows, activity joins, hanging response actions, timed rows, tail row | store | partial: `chat/chat-stream-utils.ts`, `chat/bots/quiet-turns.ts` | A | L |
| 38 | `conversation/turns/**` (8) | Working status bar, quiet-turn leave animation, shared elapsed clock, turn status and timing | IPC (terminal turn timing only) | exists: `chat/TurnOutputMeter.tsx`, `common/WorkingArc.tsx`, `common/LiveShimmer.tsx` | A | M |
| 39 | `drafts/native-chat-composer-draft-*.ts`, `native-chat-draft-{owner,reset,scope,startup,views,attachment-staging}.ts`, `native-chat-selection-quote-draft.ts`, `native-chat-sent-prompt-history.ts`, `use-native-chat-composer-recall.ts`, `use-native-chat-draft*.ts`, `NativeChatComposerDraftNotSavedIcon.tsx` | Draft store, memory, journal, IndexedDB persistence, image recheck, sent-prompt recall | tiptap, store | exists: `composer/draft-persistence.ts`, `use-composer-draft.ts`, `use-composer-history.ts`, `stores/input-history.ts` | B (draft-pictures:*, rpc history_record, rpc history_search) | L |
| 40 | `drafts/native-chat-launch-*.ts`, `use-native-chat-launch-draft-adoption.ts`, `use-native-chat-terminal-draft-pickup.ts` | A terminal agent's launch prefill adopted as a chat draft | PTY | missing | C1 | M |
| 41 | `fork/**` (2) | "Fork · name" in the locale's order | — | missing | A | S |
| 42 | `host-access/NativeChat{EmptyPane,EmptyState,HistoryPlaceholder,LoadingCue,SessionGate}.tsx`, `native-chat-empty-state.css` (+fixture) | Empty chat, history placeholder, delayed loading cue, session gate | — | exists: `common/EmptyState.tsx`, `common/Skeleton.tsx` | A | M |
| 43 | `host-access/NativeChatInstall{Hero,Slot,Strip,Tile}.tsx`, `NativeChatSetupButton.tsx`, `native-chat-cli-update.ts`, `native-chat-host-setup.ts`, `native-chat-host-command-terminal.ts`, `use-native-chat-unresolved-failure-rows.ts` | Agent CLI install hero and strip, setup failure rows, CLI update | IPC, terminals, store | partial: `onboarding/`, `stores/cli-update.ts`, `stores/machine-setup.ts` | B (setup:get-state, setup:retry, cli-update:now, agent:detect-backends, terminal:request) | M |
| 44 | `host-access/NativeChatSignIn{Row,Strip}.tsx`, `native-chat-sign-in-{account,notice}.ts`, `native-chat-managed-claude-sign-in.ts`, `native-chat-agy-sign-in.ts`, `claude-account-sign-in-pending.ts` (+fixture) | Not-signed-in row and strip with the sign-in action | provider accounts, Antigravity, IPC | partial: `settings/accounts/*`, `stores/accounts.ts` | B (accounts:add-cli-start, accounts:cli-login-status, accounts:list) | M |
| 45 | `host-access/native-chat-host-outage-{latch,owner}.ts(x)`, `use-native-chat-host-outage{,-notice}.ts`, `use-native-chat-mobile-hold-notice.ts`, `use-native-chat-provisional-launch.ts`, `native-chat-send-eligibility.ts`, `use-native-chat-can-send.ts` | Host reconnecting / WSL stopped notice, phone-holds-this-chat notice, provisional launch | IPC, store, runtime RPC | partial: `chat/TurnErrorNotice.tsx`, connectivity, `wsl-host:*` | B (sidecar:status-get, wsl-host:project-get, remote:get-state) | M |
| 46 | `host-access/use-native-chat-host-{permission,send}-gate.ts` | Hold Send until the host's permission check (folder trust) passes | IPC, store | missing | C4 | S |
| 47 | `links/actions/**` (13) | File and web link clicks, routing, file-link existence and its toasts | IPC, runtime RPC, terminals, worktrees | exists: `lib/markdown-path-link.tsx`, `lib/link-menu.tsx`, `tools/media/PathLink.tsx` | B (fs:stat, editor:open-external, preview:open-file) | M |
| 48 | `links/previews/**` (14) | Link peek card; GitHub and web peeks; hover preview cache; repo route stores | git, store, worktrees, runtime RPC | exists: `chat/LinkPeek.tsx`, `chat/LinkPeekCard.tsx`, `lib/link-peek.ts` (wired to `rpc web_peek`, `rpc pr_get`) | A | L |
| 49 | `markdown/NativeChatMarkdown.tsx`, `native-chat-markdown.css`, `native-chat-markdown-{file-destinations,list-item-numbers,image-sources,code-block-context}.ts`, `use-kept-math-selection.ts` | Reply markdown: remark plugins, file destinations, list numbers, math selection | comment-markdown pipeline | exists: `chat/ChatMarkdown.tsx`, `lib/markdown.tsx`, `lib/markdown-paths.ts`, `lib/markdown-katex.ts` | A | M |
| 50 | `markdown/NativeChatPacedMarkdown.tsx`, `use-native-chat-paced-text.ts`, `native-chat-reply-reveals.ts`, `native-chat-unpaced-text-fixture.ts` | Paced reveal of streaming replies | — | exists: `chat/StreamingText.tsx`, `lib/streaming-markdown.ts` | A | M |
| 51 | `markdown/code/**` (5) | Code block, highlighted code, inert HTML preview, fence language label | Shiki TextMate highlighter | exists: `chat/CodeBlock.tsx`, `chat/FigureHeader.tsx` (highlight.js) | A | M |
| 52 | `mcp/**` (7) | MCP tray above the composer: servers, status, sign-in, problems | connectors, IPC, runtime RPC | partial: `panels/mcp/`, Settings › MCP | B (rpc get_mcp_servers, rpc mcp_action, rpc mcp_reauth, rpc mcp_reload) | M |
| 53 | `media/images/**` (11) | Markdown images, deferred images, attachment tiles and viewer, image actions, copy image, visibility | IPC, runtime RPC, store, worktrees | partial: `tools/media/ToolImage.tsx`, `tools/media/ResultImages.tsx`, `common/ZoomableImage.tsx` | B (fs:media-stream, fs:read-image, rpc read_image_blob) | L |
| 54 | `media/images/gallery/**` (5) | Image gallery dialog with keyboard and focus return | store | partial: `common/ZoomableImage.tsx`, `common/PinchZoomArea.tsx` | A | M |
| 55 | `media/text/**` (5) | Text attachment preview and scroll view | IPC, runtime RPC | partial: `composer/PastedTextDialog.tsx` | B (fs:read) | M |
| 56 | `media/visuals/**` (9) | Inline sandboxed visual, frame, guest theme, markdown syntax, read client | runtime RPC, store | exists: `chat/InlineVisualCard.tsx`, `chat/inline-visual-shell.ts`, `chat/inline-visual-directive.ts`, `stores/preview-visuals.ts` (preview:visuals) | A | M |
| 57 | `messages/actions/NativeChat{AgentControls,CopyButton}.tsx`, `NativeChatRowActionsProvider.tsx`, `native-chat-message-copy-text.ts`, `use-native-chat-row-navigation.ts`, `use-native-chat-reveal-latest.ts` | Row action bar, copy, row navigation, reveal latest | store | exists: actions in `chat/MessageBubble.tsx`, `common/CopyButton.tsx` | A | M |
| 58 | `messages/actions/NativeChatForkAction.tsx`, `native-chat-fork-{context,launch,source-openable}.ts`, `native-chat-side-chat-{fork-point,placement}.ts`, `use-native-chat-fork.ts`, `use-native-chat-side-chat.ts` | Fork from a response; `/btw` side chat beside the chat | IPC, store, worktrees | partial: `stores/fork-handoff.ts`, `dialogs/BtwDialog.tsx` | B (rpc fork, rpc fork_from, rpc btw) | M |
| 59 | `messages/actions/NativeChatRewindAction.tsx`, `native-chat-rewind-{context,copy}.ts`, `use-native-chat-rewind{,-host}.ts`, `use-structured-agent-session-rewind.ts` | Rewind to a prompt: drop what follows and put it back in the composer | IPC | partial: `dialogs/BranchPickerDialog.tsx`, `panels/SessionTreeSheet.tsx` | B (rpc switch_leaf, rpc branch) | S |
| 60 | `messages/agent-senders/**` (6) | Sender chips on messages other agents sent, and where they open | IPC, store, worktrees, bots | partial: `chat/work/CoordinationSub.tsx` | B (rpc agent_control_mail, tab:get-all, sessions:targets) | M |
| 61 | `messages/diagnostics/NativeChatProviderDetails.tsx` | Provider frame details disclosure | — | partial: `tools/renderers/DebugRenderer.tsx` | A | S |
| 62 | `messages/disclosure/**` (6) | Card hide button, expandable, disclosure store, kept expanded turns, "kind hidden" toast | virtual, store | exists: `chat/bots/hidden-cards.ts`, `common/Collapse.tsx` | A | S |
| 63 | `messages/events/**` (4) | One-line event rows with badge, icon and open button | — | partial: `chat/CustomMessageCard.tsx`, `RestartNote.tsx`, `TodoReminderNote.tsx`, `ComputerUseNote.tsx` | A | M |
| 64 | `messages/notices/NativeChat{NoticeRow,CompactionRow,ForkedFromRow,GoalCheckNotice,PullRequestEventLine}.tsx` (+fixtures) | Notice row, compaction rule, forked-from rule, goal check, PR CI event line | bots | partial: `chat/ChatDividerRow.tsx`, `chat/CiNote.tsx`, `chat/TurnErrorNotice.tsx` | A | M |
| 65 | `messages/notices/*-text.ts` (13), `native-chat-structured-session-notices.ts`, `structured-agent-session-read-failure-notice.ts`, `native-chat-orca-stop-context.ts`, `use-native-chat-{availability-notice,structured-pane-notices}.ts`, `use-structured-agent-session-start-failure-facts.ts` | Failure, availability, usage-limit, write, retry and stop wording; which notices a pane shows | IPC, store, Antigravity | partial: `chat/TurnErrorNotice.tsx`, `lib/format.ts`, locales | B (sidecar:status-get, accounts:list) | L |
| 66 | `messages/notices/NativeChatAutoReviewDenialRow.tsx` | An automatic reviewer's denial of a tool call | runtime RPC | partial: tool approval judge (`src/shared/tool-approval.ts`) | B (rpc judge_available, extension-ui:state) | S |
| 67 | `messages/reasoning/**` (3) | Reasoning row and bounded disclosure, turn activity line | — | exists: `chat/ThinkingBlock.tsx`, `chat/LiveStepPeek.tsx` | A | S |
| 68 | `messages/rows/NativeChat{TranscriptRow,AssistantMessageRow,MessageRow,MessageTimestamp,UserBubble,UserMessageBody,UserMessageFold,UserMessageRow}.tsx`, `native-chat-{message-row-words,own-bubble-meta,stopped-before-start-row}.ts` (+fixtures) | Transcript row, assistant and user rows, bubble, fold, timestamp, delivery notice | IPC (delivery) | exists: `chat/MessageBubble.tsx`, `chat/ReplyFiles.tsx`, `chat/repeated-answer.ts` | A | L |
| 69 | `messages/rows/NativeChatAgentMessage{Card,Row}.tsx`, `agent-message-row-lead.ts`, `native-chat-bot-answer-context.ts` (+fixtures) | Messages between agents and bots as cards and rows | bots, IPC | partial: mail rows in `chat/MessageBubble.tsx`, `chat/work/WorkNotes.tsx` | B (rpc agent_control_mail) | M |
| 70 | `messages/rows/NativeChatSlackMessageRow.fixture.tsx` | Slack-markup message rows (fixture of the row in 68) | connectors | partial: `bots/SlackThreadBar.tsx` | B (bot-connectors:command) | S |
| 71 | `paired-server-asks/**` (3) | Asks from a paired server, stacked, and decisions in flight | bots, runtime RPC | partial: `bots/QuestionInbox.tsx`, `components/remote/` | B (extension-ui:respond, remote:get-state) | S |
| 72 | `pane/actions/NativeChat{PaneHeader,ContextMenuItems,PaneMenuItems,StructuredPaneMenuItems,CopyOrcaSessionIdMenuItem,ProviderSessionIdMenuItem}.tsx`, `native-chat-context-menu-target.ts`, `use-native-chat-{context-menu,quick-commands-menu,session-context-actions,standalone-menu}.tsx` (+fixture) | Pane header, transcript context menu, copy session ids, quick commands | store, terminals, bots, worktrees | partial: title bar in `layout/`, `common/ContextMenu.tsx`, `panels/TerminalCommandsDialog.tsx` | B (tab:*, terminal:request, `src/shared/terminal-commands.ts`) | L |
| 73 | `pane/actions/NativeChatResumeInCliButton.tsx`, `NativeChatStructuredComposerTabStrips.tsx`, `use-native-chat-hand-off.tsx`, `use-structured-chat-pane-actions.ts`, `use-structured-native-chat-{pane-commands,submit-reveal}.ts(x)` | Hand off, resume in a terminal, pane commands, reveal after submit | IPC, runtime RPC, store | partial: `dialogs/HandoffDialog.tsx` | B (rpc handoff, terminal:request) | M |
| 74 | `pane/dock/**` (3) | Fit the dock (strips, queue, cards, composer) into a short pane | terminals | partial: `dialogs/prompt/ask-dock.tsx` (kept, §3.2.5) | A | M |
| 75 | `pane/ownership/**` (7) | Pane lifetime, runtime and tab owners, view memory, host label | store, worktrees, IPC | exists: `stores/tabs.ts`, `stores/tab-runtime.ts`, `stores/session-runtime-context.tsx` | B glue | M |
| 76 | `pane/routing/**` (12) | Split routing, leaf routing, closed-tab release, toggle shortcut, view retention, overlay layer | store, terminals, worktrees, IPC | exists: `stores/tabs.ts`, `src/shared/split-layout.ts` | B glue | L |
| 77 | `paste/**` (15) | Clipboard payloads, image paste, pasted-text references, long paste as a file, pasted links, paste bridge | IPC | exists: `composer/use-composer-paste.ts`, `PasteMenu.tsx`, `PastedTextDialog.tsx`, `pasted-links.ts` (already adapted), `lib/paste-blobs.ts` | B (rpc write_local_paste, draft-pictures:put) | L |
| 78 | `prompts/NativeChatApproval{Card,Detail,Option,Record}.tsx`, `native-chat-approval-{card-frame,record}.ts`, `use-native-chat-approval-quiet-detail.ts` (+fixture) | Approval card: default answer, detail, record line after the answer | — | done in 1e: `dialogs/prompt/PromptCard.tsx`, `ApprovalCard.tsx` (§3.2.5) | A | M |
| 79 | `prompts/NativeChatQuestion{Card,CardHeader,CardParts,Option,AnswerField,ConfirmButton,Text}.tsx`, `NativeChatPromptCollapse.tsx`, `use-native-chat-question-{auto-advance,form,keys,step-height}.ts`, `use-native-chat-prompt-card-focus.ts`, `native-chat-prompt-dismissals.ts` (+fixtures) | Stepped question card: options, typed answer, Skip/Next/Submit, keys, step height, collapse | — | done in 1e: `dialogs/prompt/QuestionCard.tsx`, `PromptCard.tsx`, `common/ChoiceList.tsx` (§3.2.5) | A | L |
| 80 | `prompts/NativeChat{ResolutionReceipt,AwaitingInputRow,StructuredPromptCard,StructuredQuestionCard}.tsx`, `native-chat-interactive-prompt.ts`, `structured-agent-session-prompt-response.ts`, `use-native-chat-{interactive-prompt-card,prompt-card-presentation}.ts`, `use-structured-prompt-response-hold.ts` (+fixture) | Receipt after an answer, awaiting-input row, structured prompt cards and the response hold | IPC | partial: `tools/renderers/AskRenderer.tsx` (settled history), `stores/extension-ui.ts` (`awaitedInput`) | B (extension-ui:respond, extension-ui:state) | M |
| 81 | `prompts/NativeChatUrlRequest.tsx` (+fixture) | The agent asks to open a URL in the system browser | — | partial: host URI handling | B (rpc host_uri_request, rpc host_uri_cancel) | S |
| 82 | `prompts/NativeChatStructuredAsyncQuestion.tsx`, `use-native-chat-async-questions.ts`, `use-structured-agent-session-async-question-skip.ts` (+fixture) | Non-blocking questions answered later in the conversation | IPC, runtime RPC | missing | C3 | S |
| 83 | `prompts/NativeChat{TerminalQuestionCard,InteractiveCard}.tsx`, `native-chat-prompt-card-draft-handoff.ts` (+fixture) | Question and interactive cards for a terminal agent's on-screen prompt | PTY | missing | C1 | S |
| 84 | `queue/NativeChat{QueueHeader,QueuedMessageCard,QueuedMessageImageCount,QueuedMessageList,QueuedMessageRowTools,QueuedMessageRows,PendingIcon}.tsx`, `native-chat-queue-refocus.ts`, `use-native-chat-{clipped-line,queue-room}.ts`, `structured-agent-session-{queue-request,sending-queued-cards}.ts`, `use-structured-agent-session-queued-{messages,reorder}.ts` (+fixtures) | Queue list over the composer: rows, send now, drag reorder, room, header | IPC, dnd-kit | exists: `composer/ComposerQueue.tsx`, `queue-lane.tsx`, `ComposerRestoredQueue.tsx`, `stores/queue.ts` | B (rpc queue_move, rpc queue_remove, rpc promote_queued_message, rpc dequeue) | L |
| 85 | `queue/NativeChatWaitingAgentMail{Actions,Rows}.tsx`, `native-chat-waiting-row-visibility.ts`, `use-structured-agent-session-waiting-agent-mail.ts` (+fixture) | Agent mail waiting to be delivered, with its actions | — | partial: mail in `stores/mail-reentry.ts` | B (rpc agent_control_mail) | M |
| 86 | `queue/editing/**` (11) | Edit a queued message in place; edit session, outcome, lease | IPC, runtime RPC | exists: `composer/ComposerQueueEdit.tsx`; core `sidecar/held_queue.rs` (edit lease, Orca's 120 s) | B (rpc queue_edit, rpc queue_hold, rpc queue_take_held) | L |
| 87 | `selection-quotes/**` (7) | Selection "Add to chat" popover and point menu, quote into a workspace chat | store, terminals, worktrees | exists: `chat/SelectionQuotePopover.tsx`, `panels/notes/AddToChat.tsx`, `panels/notes/TranscriptQuote.tsx` | A | M |
| 88 | `session/native-chat-removed-tab-{releaser,retirement}.ts` | Retire a closed chat tab's views | IPC, worktrees | exists: tab close in `stores/tabs.ts` | B glue (tab:close) | S |
| 89 | `session/attention/**` (4) | Turn-complete and prompt attention, read observation | IPC, store, bots | exists: batched notifications, tab:seen-since-run | B glue | M |
| 90 | `session/goals/**` (5) | Thread goal banner with its status | — | exists: `chat/dock/GoalDockBar.tsx`, `tools/renderers/GoalRenderer.tsx` | B (rpc get_goal, rpc set_goal) | M |
| 91 | `session/options/controls/**` (19), `session/options/native-chat-session-option-settings-write.ts` | Model combobox, effort order, model fallback, CLI-too-old row, option pickers and rows, speed button, permission-mode picker | runtime RPC | exists: `dialogs/ModelPicker.tsx` (single selector), `composer/ThinkingControl.tsx`, `ApprovalControl.tsx`, `ComposerModes.tsx` | B (rpc set_model, rpc set_thinking_level, rpc set_fast_mode, rpc get_available_models, cli-update:now) | L |
| 92 | `session/options/catalog/**` (4), `session/options/structured/**` (8) | Model discovery and enrichment, option snapshot, option state, remembered picks | git, IPC, runtime RPC, store | exists: `stores/model.ts`, core `models/` | B glue | L |
| 93 | `session/options/terminal/**` (4) | Options of a terminal agent: model-switch confirmation, local command answers | PTY | missing | C1 | M |
| 94 | `session/status/**` (12) | Status bridge, projection, membership, bursts, hidden-preview coalescing, chat tabs | IPC, store | exists: `stores/session.ts`, `stores/tab-runtime.ts` (core pushes) | B glue | L |
| 95 | `session/structured/**` (6), `session/structured/delivery/**` (14), `session/structured/read/**` (13), `session/structured/writes/**` (7) | The structured session client: read owners, hydrate, older pages, transport, sends, fences, delivery notices, mutate, stop | IPC, runtime RPC, store | exists: `stores/messages.ts`, `stores/outbox.ts`, core `sidecar/` | B glue | L |
| 96 | `session/terminal/**` (27) | Terminal-backed chats: assemble a transcript from a TUI agent's files and scrollback, send into its input line | IPC, PTY, terminals | missing | C1 | L |
| 97 | `slack-mirror/**` (4) | Slack mirror tag, post line, item badges | bots, store | exists: `bots/SlackThreadBar.tsx` (core `routines/slack_mirror.rs`) | B (bot-connectors:command) | M |
| 98 | `subagents/NativeChatSubagent{Run,Head,Prompt,EndingRow,StatusIcon}.tsx`, `native-chat-subagent-ending.ts` (+fixtures) | Subagent run row, head, prompt, result or failure ending | — | exists: `chat/work/SubagentRunCard.tsx`, `tools/renderers/TaskRenderer.tsx` | A | M |
| 99 | `subagents/NativeChatSubagent{Sheet,SheetHeader,SheetLayer,Transcripts,ViewBar}.tsx`, `NativeChatStructured{Dock,SubagentStop}.tsx`, `native-chat-{open-subagent,subagent-handoff,subagent-history,subagent-scope,subagent-sheet-context,subagent-sheet-tab,subagent-switcher-items,subagent-group-words-text}.ts`, `use-native-chat-subagent-scope.tsx`, `use-structured-native-chat-subagents.tsx` (+fixtures) | Subagent sheet over the chat: header, switcher, nested transcripts, stop | — | exists: `panels/SubagentPanel.tsx`, `panels/SubagentTranscriptSheet.tsx`, `stores/subagents.ts`, `stores/subagent-transcripts.ts` | B (rpc get_subagent_transcript, rpc steer_subagent, rpc abort_subagent, rpc set_subagent_subscription) | L |
| 100 | `surfaces/integration/**` (3) | Test harness and mocks for the structured session | — | test-only | A | M |
| 101 | `telemetry/native-chat-telemetry.ts` | Product telemetry events (toggled, message sent) | telemetry sink | missing | C2 | S |
| 102 | `tools/use-native-chat-task-list-predecessors.ts`, `tools/tasks/NativeChat{TaskList,DockedTaskList}.tsx` | Task list in the transcript and docked | — | exists: `chat/dock/TodoDockCard.tsx`, `tools/renderers/TodoRenderer.tsx` | A | S |
| 103 | `tools/diffs/NativeChatDiffCard.tsx`, `NativeChatDiffView.tsx` | File-change card with its diff | — | exists: `tools/renderers/EditRenderer.tsx`, `lib/diff.tsx`, `tools/renderers/live-diff.ts` | A | S |
| 104 | `tools/diffs/NativeChatTurnDiffRollup.tsx`, `use-native-chat-turn-diffs.ts` (+fixture) | One rollup of the turn's file changes, subagents' included | — | partial: current-work list in the side panel | B (rpc get_turn_edits) | S |
| 105 | `tools/lines/**` (6) | One-line tool row: icon, verb, file target, annotations, output well | IPC (output detail read) | exists: `tools/ToolCard.tsx`, `tools/renderers/output-meta.tsx`, `ToolTextPreview.tsx`, `GenericRenderer.tsx` | A | M |
| 106 | `tools/pull-requests/**` (3) | Opened pull request card and the turn's opened PRs | git, IPC, store | partial: `tools/renderers/GithubRenderer.tsx`, `chat/CiNote.tsx` | B (sessions:pull-request, rpc pr_get) | M |
| 107 | `tools/runs/NativeChatToolRun{,CallCounts,MemberList,Members}.tsx`, `native-chat-tool-run-{label,rows,window-context}.ts(x)`, `native-chat-transcript-work-runs.ts`, `observe-native-chat-tool-run-offset.ts`, `use-native-chat-tool-run-{pins,window}.ts`, `use-native-chat-work-run.tsx` | A run of tool calls as one row; its members, counts and own window | virtual | exists: `chat/ExecutionGroup.tsx`, `chat/work/StepGroups.tsx`, `tools/renderers/ReadGroupCard.tsx` | A | L |
| 108 | `tools/runs/NativeChatBrowserPageButton.tsx` | Open the page an agent's browser run is on | IPC, store | partial: `tools/renderers/BrowserRenderer.tsx` | B (preview:page) | S |
| 109 | `tools/tasks/NativeChat{BackgroundTaskRun,BackgroundTasksStatus,CrewBackgroundTasksStatus,CrewStripGroups,CrewStripHeader,CrewSubagentRow,StructuredSessionStatus}.tsx`, `background-task-*.ts`, `use-structured-session-{child-row-context,task-stop}.ts` (+fixture) | Background tasks and crew strip: groups, header, child rows, stop | IPC, runtime RPC, worktrees | exists: `chat/work/ChildrenAtWork.tsx`, `ChildrenAtWorkList.tsx`, `WorkMap.tsx`, `panels/JobsPanel.tsx` | B (rpc get_jobs, rpc cancel_job, rpc abort_bash, rpc get_subagents) | L |
| 110 | `tools/tasks/dock/**` (45) | Worker dock: pill, roster, rows, groups, morph, command block and dialog, failure strip, chats elsewhere, provider details, feeds | runtime RPC, store, virtual | partial: `chat/work/*`, `layout/work-board/*`, `panels/JobsPanel.tsx` | B (orchestration:get, rpc get_jobs, rpc cancel_job, sessions:targets, tab:get-all) | L |
| 111 | `usage/NativeChatContextUsageRing.tsx`, `native-chat-context-usage-answer.ts`, `use-native-chat-context-usage-summary.ts`, `use-structured-agent-session-context-usage.ts` (+fixture) | Context ring and its readout | — | exists: `composer/ContextUsagePopover.tsx`, `ContextUsageDetails.tsx` | A | S |
| 112 | `usage/NativeChatAccountUsage{Card,Dialog}.tsx`, `native-chat-account-usage-modal.ts`, `use-native-chat-account-usage.ts` | `/usage`: the chat account's usage | runtime RPC, store | partial: `common/UsageGauges.tsx`, `insights/UsageQuotas.tsx` | B (rpc get_usage, accounts:list) | M |
| 113 | `usage/NativeChat{UsageLimitRow,UsageLimitRowControls,UsageLimitActions,InterruptedContinue}.tsx`, `native-chat-usage-limit-*.ts`, `use-native-chat-usage-{limit-auto-continue,reset-authority}.ts`, `use-usage-limit-continue-clock.ts` (+fixtures) | Usage-limit row: wait, switch account, continue at reset; interrupted-turn continue | IPC, runtime RPC, store | partial: `chat/TurnErrorNotice.tsx`, `settings/providers/ResetPasses.tsx`, `common/UsageGauges.tsx` | B (resume:continue, resume:cancel-wait, resume:dismiss, account-rotation:get/set, rpc redeem_reset_pass, rpc restore_interrupted) | L |
| 114 | `viewport/find/**` (7) | Find in chat: bar, matches, kept match, CSS highlights, scroll into view | — | exists: `chat/TranscriptFind.tsx`, `TranscriptFindBar.tsx`, `transcript-find.ts` (`findScrollDelta` already adapted) | A | M |
| 115 | `viewport/history/**` (7) | Older history row, pagination, autoload, retention | — | exists: older pages in `chat/ChatStream.tsx` (`rpc get_transcript_page`), `panels/use-stored-transcript.ts` | A | M |
| 116 | `viewport/navigation/**` (4) | History jump, rail jump landing, reading position, navigation requests | bots | partial: `chat/ConversationNavigator.tsx`, `chat/content-anchor.ts` | A | M |
| 117 | `viewport/new-rows/**` (2) | New-rows marker and its announcement | store | exists: `chat/ChatJumpPill.tsx` | A | M |
| 118 | `viewport/rail/**` except the outline (9) | Message rail, rail panel, items, filter, active item, label | — | exists: `chat/ConversationNavigatorRail.tsx`, `ConversationNavigator.tsx` | A | L |
| 119 | `viewport/rail/{structured-agent-session-rail-outline,use-structured-agent-session-rail-outline}.ts` | The rail's outline of the whole conversation, beyond loaded pages | IPC | missing | B (sessions:messages) | S |
| 120 | `viewport/scroll/**` (9) | Jump to latest, autoscroll, reader scroll input, scroll context, reader return, resize | — | exists: tail anchoring in `chat/chat-stream-utils.ts`, `common/JumpToLatest.tsx`, `panels/use-stick-to-bottom.ts` | A | M |
| 121 | `viewport/virtualization/**` (11) | Transcript window, row stack, row height estimate, retired measurements, viewport align, scroll margin | virtual | exists: TanStack virtualizer in `chat/ChatStream.tsx`, `chat/transcript-row-estimate.ts` | A | L |
| 122 | `worker-approvals/**` (4) | Approvals from workers, stacked in the opener's dock, with receipts | runtime RPC | exists: `dialogs/ChildAsks.tsx`, `ForeignPrompt` in `dialogs/prompt/ask-dock.tsx` | B (extension-ui:state, extension-ui:respond, orchestration:get) | M |
| 123 | `worker-lifetime/NativeChatWorkerAutoCloseBanner.tsx` | A temporary worker chat's auto-close banner | IPC | missing | B (orchestration:get) | S |

### 2.2 Shared — `sh/`

| # | Orca path | Does | Depends on in Orca | Momo equivalent | Class | Size |
| --- | --- | --- | --- | --- | --- | --- |
| 124 | `native-chat-types.ts`, `native-chat-agent-support.ts`, `native-chat-availability.ts`, `native-chat-orca-card.ts`, `every-agent-chat.test-fixture.ts` | Chat message and source types; which agents a chat supports | — | exists: `src/shared/rpc-types.ts` (`AgentMessage`) | B glue | M |
| 125 | `native-chat-context-usage{,-summary}.ts` | Context usage and the ring's rows | — | exists: `composer/ContextUsageDetails.tsx` | A | S |
| 126 | `native-chat-empty-state.ts`, `took-over-notice.ts` | Empty-state copy; took-over divider and goal | — | partial: `common/EmptyState.tsx` | A | S |
| 127 | `attachments/**` (4) | Image labels and reference tokens, inline data URLs, text attachment references | — | partial: `composer/composer-files.ts`, `paste-marker-edit.ts` | A | S |
| 128 | `bot-cards/**` (3) | Bot card kinds and fields | — | exists: `chat/bots/bot-card-kind.tsx` | B (bots:command) | S |
| 129 | `file-access/**` (6) | File-link existence watcher, file-link tree, href routing, path base | — | partial: `lib/markdown-path-link.tsx`, `lib/markdown-paths.ts` | B (fs:stat) | M |
| 130 | `input/native-chat-ask.ts`, `input/questions/**` except `codex-async-question-input.ts` (16) | Ask parsing, card rules, answers, receipts, option labels, OMP ask form markup and sections, OMP plan review | — | exists: `resources/gui-bridge/ask-form.ts`, `stores/extension-ui.ts`, `tools/renderers/AskRenderer.tsx` | A | L |
| 131 | `input/questions/codex-async-question-input.ts` | Codex's non-blocking question tool | — | missing | C3 | S |
| 132 | `input/native-chat-interactive-prompt.ts`, `input/approvals/**` (2), `input/prompt-dismissal-store.ts` | Approval envelope, folder-trust prompt, prompt dismiss keys | — | partial: `src/shared/tool-approval.ts` | A | M |
| 133 | `input/native-chat-room-mentions.ts` | Mention matching and tiers | — | partial: `src/shared/file-mentions.ts`, `composer/mention-sessions.ts` | A | M |
| 134 | `input/native-chat-session-options.ts`, `input/session-options/**` except the PTY file (14) | Session option snapshot, state, apply, defaults, commands, labels, model search, speed tiers, cache | — | exists: `stores/model.ts`, core `models/` | B glue (model search and labels portable as A) | L |
| 135 | `input/session-options/native-chat-pty-session-options.ts`, `input/composer/{native-chat-paste-bytes,native-chat-launch-draft-mirrorability,agent-image-paste,agent-image-paste-path}.ts` | Terminal agents' options, bracketed paste, launch-draft mirroring, image paste paths | — | missing | C1 | M |
| 136 | `input/commands/**` (6) | Agent profiles (skill sources), command overrides, `/side`, skill visibility, slash commands, conversation command hold | — | partial: `lib/command-registry.ts`, `lib/composer-submit.ts` | B (rpc get_available_commands, rpc get_skills, rpc btw) | M |
| 137 | `input/composer/**` except row 135 (13) | Autocomplete derivation, picker items and triggers, skill selection, follow-up behaviour, long paste, mention folder, clipboard event, steer-chord preview, reported skill, scope cache | — | partial: `composer/use-completion-menu.ts`, `use-composer-paste.ts`, `composer-extras.ts` | A | L |
| 138 | `input/drafts/**` (2) | Returned and submitted draft text | — | partial: `composer/use-composer-draft.ts` | A | S |
| 139 | `input/queued-messages/**` (6) | Queued edit model, lease, publication key, edit command | — | exists: core `sidecar/held_queue.rs`, `composer/ComposerQueueEdit.tsx` | B (rpc queue_edit, rpc queue_hold) | M |
| 140 | `input/quotes/native-chat-quote-selection.ts` | Which reply prose may be quoted; secret marking | — | partial: `chat/SelectionQuotePopover.tsx` | A | S |
| 141 | `input/task-lists/**` (5) | Task list model, frames, history, docked state, background task row | — | exists: `stores/todo.ts` | A | M |
| 142 | `settings/native-chat-{appearance-settings,providers,usage-limit-auto-continue,idle-stop}.ts` | Chat appearance, provider choices, auto-continue default, idle stop | — | partial: Settings, `src/shared/desktop-prefs.ts` | B (desktop prefs) | M |
| 143 | `settings/native-chat-{shared-codex-servers,shell-environment}.ts` | Codex shared app-servers; which login-shell variables a chat inherits | — | missing | C5 | S |
| 144 | `tools/native-chat-{begin-patch,diff,edit-cards,edit-lcs,edit-model,edit-normalize,edit-patch-files,unified-patch,turn-diffs}.ts` | Diff and edit models: patches, LCS, unified patch, per-turn diffs | — | exists: `lib/diff.tsx`, `tools/edit-args.ts`, `tools/diff-stats.ts`, core `turn_edits.rs` | A | L |
| 145 | `tools/**` other (22) | Tool identity, summaries, verbs, icons, folds, pairing, run header/outcome/sentence, preview prefix, command language/output, PowerShell script, viewed images | — | exists: `tools/index.tsx`, `tools/renderers/result.ts`, `task-render-utils.ts` | A | L |
| 146 | `tools/native-chat-opened-pull-requests.ts` | PRs a shell command opened or pushed to | — | partial: core gh, sessions:pull-request | B (sessions:pull-request) | M |
| 147 | `transcript/{agent-session-handoff-context,native-chat-timed-row-anchors,native-chat-transcript-projection,structured-chat-naming-eligibility,worker-transcript-text}.ts` | Handoff context, timed-row anchors, transcript ordering, first naming prompt, worker transcript text | — | partial: core handoff and `sessions/title.rs`, `lib/transcript-format.ts` | B (rpc handoff, rpc regenerate_session_title) | M |
| 148 | `transcript/continuation/**` (5) | Interrupted continue, stop cuts, usage-limit cuts and auto-continue | — | exists: core `resume/`, `src/shared/restart-cuts.ts` | B (resume:*) | M |
| 149 | `transcript/events/**` (2) | Activity row edges, event plan | — | partial: `chat/chat-stream-utils.ts` | A | S |
| 150 | `transcript/folding/**` (5) | Fold units, turn fold, trailing run, user message fold, work run | — | exists: `chat/chat-stream-utils.ts`, `chat/work/work-turn.ts` | A | M |
| 151 | `transcript/images/**` (4) | Generated-image answers, image markers in transcripts and sent prompts | — | partial: `lib/history-images.ts`, `tools/media/chat-media.ts` | A | M |
| 152 | `transcript/messages/**` (11) | Command envelopes, copy text, order, preparation, time, noise, retention, question and start projections | — | partial: `lib/transcript-format.ts`, `lib/transcript-copy.ts`, `stores/messages.ts` | A | M |
| 153 | `transcript/notices/**` (6) | Account switch, Claude model fallback, notice copy, provider frames, retry runs, PR events | — | partial: `chat/TurnErrorNotice.tsx`, the fallback chip | A | M |
| 154 | `transcript/pending-sends/**` (6) | Pending sends and occurrences, send order, stopped before start | — | exists: `stores/outbox.ts`, core `sidecar/queue.rs` | B glue | M |
| 155 | `transcript/row-content/**` (7) | Live line, prose, reasoning selection, reply reveals, reveal scheduler, text reveal | — | partial: `chat/StreamingText.tsx`, `lib/streaming-markdown.ts` | A | M |
| 156 | `transcript/streaming/**` (6) | Live status merge, message merge, stream unsubscribe, streaming text, frames, working suppression | — | exists: `stores/messages.ts`, core `sidecar/stream.rs` | B glue | M |
| 157 | `transcript/subagents/**` (4) | Subagent entry detail, group header, items, summary | — | exists: `stores/subagents.ts`, `tools/renderers/task-render-utils.ts` | A | M |
| 158 | `transcript/turns/**` except `native-chat-terminal-turn.ts` (17) | Turn grouping and membership, acting and quiet turns, cut-turn notices, fork offer, rewind eligibility, goal rows, turn activity and status, clock anchor | — | partial: `chat/work/work-turn.ts`, `chat/bots/quiet-turns.ts` | A | L |
| 159 | `transcript/turns/native-chat-terminal-turn.ts` | A terminal agent's turn and awaiting-input state | — | missing | C1 | S |
| 160 | `visuals/**` (3) | Visual directive grammar, height governor, sandbox shell and CSP | — | exists: `chat/inline-visual-directive.ts`, `chat/inline-visual-shell.ts` | A | M |

## 3. Totals and wave plan

### 3.1 Totals

| Class | Rows | Of which S / M / L | Note |
| --- | --- | --- | --- |
| A | 68 | 18 / 36 / 14 | Wave 1 |
| B | 80 | 20 / 38 / 22 | Wave 2: 66 ported and bound to the core; 14 are **glue** and are not ported (rows 1, 21, 34, 75, 76, 88, 89, 92, 94, 95, 124, 134, 154, 156) |
| C | 12 | 8 / 3 / 1 | Waves 3+: C3 2 rows, C4 1, C5 1; C1 (7 rows) and C2 (1 row) recommended not to port |
| **All** | **160** | | 1 114 Orca source files (895 renderer + 219 shared) |

### 3.2 Wave 1 — class A

Pure presentation and client logic, swapped in place of Momo's own component, which keeps its data wiring. Ordered so
each step replaces whole Momo surfaces and leaves no second implementation behind.

| Step | Ports (rows) | Creates / replaces in Momo | Supersedes (deleted in the same change) |
| --- | --- | --- | --- |
| ~~1a Shared transcript logic~~ | — | **Dropped as a step of its own (coordinator, R1).** The shared rows now move with the step whose components need them | — |
| 1b Transcript rows and cards | 2–4, 36–38, 41, 42, 57, 61–64, 67, 68, 98, 102, 103, 105, 107 | `chat/rows/` (TranscriptRow, AssistantRow, UserRow, UserBubble, UserFold, Timestamp), `chat/cards/` (CardFrame, DividerRow, EventRow, NoticeRow, CompactionRow, ForkedFromRow), `chat/reasoning/`, `tools/lines/` (ToolLine, ToolIcon, FileTarget, ToolOutput), `tools/runs/ToolRun*`, `tools/diffs/DiffCard`, `chat/work/SubagentRun*` | `chat/MessageBubble.tsx`, `chat/ThinkingBlock.tsx`, `chat/LiveStepPeek.tsx`, `chat/ExecutionGroup.tsx`, `chat/work/StepGroups.tsx`, `chat/work/SubagentRunCard.tsx`, `tools/ToolCard.tsx`, `tools/renderers/{EditRenderer,ReadGroupCard,GenericRenderer,ToolTextPreview}.tsx`, `chat/CustomMessageCard.tsx`, `chat/RestartNote.tsx`, `chat/TodoReminderNote.tsx`, `chat/ComputerUseNote.tsx`, `chat/ChatCardFrame.tsx`, `chat/ChatDividerRow.tsx`, `common/EmptyState.tsx` use in chat. Per-tool renderers in `tools/renderers/` stay as the expanded bodies of a ToolLine. |
| 1c Markdown, code, visuals, media | 49–51, 54, 56, 48 | `chat/markdown/` (ChatMarkdown, PacedMarkdown, CodeBlock, HtmlPreview), `chat/visuals/` (InlineVisual, VisualFrame), `chat/links/LinkPeek*`, `chat/media/ImageGallery` | `chat/ChatMarkdown.tsx`, `chat/StreamingText.tsx`, `chat/CodeBlock.tsx`, `chat/FigureHeader.tsx` (code path), `chat/InlineVisualCard.tsx`, `chat/LinkPeek.tsx`, `chat/LinkPeekCard.tsx`, gallery use of `common/ZoomableImage.tsx`. `lib/markdown.tsx` stays the one pipeline (Orca's comment-markdown is not ported, §4.1). |
| 1d Viewport | 114–118, 120, 121 | `chat/viewport/` (find, rail, scroll, virtualization, new-rows, history row, navigation) | `chat/TranscriptFind.tsx`, `chat/TranscriptFindBar.tsx`, `chat/transcript-find.ts`, `chat/ConversationNavigator.tsx`, `chat/ConversationNavigatorRail.tsx`, `chat/ChatJumpPill.tsx`, `chat/transcript-row-estimate.ts`, the virtualizer and tail anchoring inside `chat/ChatStream.tsx` (ChatStream becomes the MessageList of row 2) |
| 1e Prompt cards | 78, 79, 74 | `dialogs/prompt/` (ApprovalCard, QuestionCard and parts, PromptCollapse, DockFit) | `dialogs/PromptCard.tsx`, the card body of `dialogs/ApprovalDialog.tsx` and `dialogs/ExtensionDialog.tsx`, `common/ChoiceList.tsx` (chat use) |
| 1f Composer chrome | 5, 15, 25, 26, 31, 32, 87, 111 | `composer/` (Toolbar, PrimaryButton, ActionButtons, Notices, Placeholder, PickerMenus, PickerParts, focus/), `chat/SelectionQuote*` | `composer/ComposerToolbar.tsx`, `send-slot.ts`, `ComposerUnderField.tsx`, `CompletionList.tsx`, `use-completion-menu.ts`, `ComposerPickers.tsx`, `keep-focus.ts`, `chat/SelectionQuotePopover.tsx`, `panels/notes/TranscriptQuote.tsx`, the ring in `ContextUsagePopover.tsx` |
| 1g Editor (decision D2) | 29 | `composer/editor/` (Tiptap PromptEditor, pills, document) | `composer/ComposerField.tsx`, `InputArea.tsx` field, `paste-marker-edit.ts`, `use-composer-keys.ts` (editor part), `draft-persistence.ts` format (migration) |
| Test-only | 16, 100 | `src/renderer/dev-harness/` scenarios | — |

**Why 1a is not a step of its own.** Measured at `d75eb51c`, only 39 of the 141 shared files of rows 125–160 stand
alone. The other 102 import Orca's agent-session journal model, most of them through `sh/native-chat-types.ts`: their
runtime-import closure outside native-chat is 288 files and 31k lines, and with type imports 670 files and 68k lines
(xterm, tweetnacl and smol-toml among them). Ported verbatim, they would bring Orca's journal model into Momo, which D1
rules out. Nothing in Momo would consume them before 1b either, and the Momo files they would replace are what today's
components use, so swapping them early would change the screen with no component change behind it. Each step from 1b on
therefore ports the shared helpers its components need, together with them. A standalone helper is ported as written,
with its Orca test. A journal-bound helper is rewritten against Momo's `AgentMessage` through `chat/adapters/`. A Momo
helper that already does the same job is kept and extended, not duplicated: Orca's message-time formatter became the
"Yesterday" form of `formatClock`, for example.

**Step 1b as done (branch `momo/69-orca-chat-port`).** Momo's step rows, cards and messages carry rules pinned by tests:
intent-first rows, the sliver guard, the desktop-slot wait, diagnostics and diff-stat chips, ⌃O expand-all, folded
thoughts, the work card's checks and findings, the hidden-reasoning pulse and the reasoning display preferences. So
1b brings Orca's structure and look into the Momo component that owns the job, keeping these behaviours, and deletes a
Momo file wherever Orca's component replaces it whole.

| Sub-step | Rows | Done | Deleted / replaced |
| --- | --- | --- | --- |
| 1b-1 | 3, 4 | `chat/cards/CardFrame.tsx` (CardFrame, CardStatus, CardActions, CardAvatar), `chat/cards/DividerRow.tsx`; the card takes the user bubble's fill; D4's token table is in `styles/tokens.css` | `chat/ChatCardFrame.tsx`, `chat/ChatDividerRow.tsx` (+ test), the `.omp-divider-*` CSS |
| 1b-2 | 67 (in part) | `chat/reasoning/ReasoningRow.tsx` (Orca's reasoning row and disclosure), `src/shared/chat/reasoning-headline.ts`, `src/shared/chat/duration.ts`. Not yet: `NativeChatTurnActivityLine` (the live line under a working turn; Momo's is `chat/LiveStepPeek.tsx`, under the work-board rules). "Thought for …" is reachable but no caller passes a block's start and end yet, so finished rows read "Thought" | `chat/ThinkingBlock.tsx` |
| 1b-3 | 103, 105 (in part: row, output well) | Orca tool-line look on `tools/ToolCard.tsx`, `ReadGroupCard.tsx` and the step-group row (`chat/work/StepGroups.tsx`); `ToolTextPreview.tsx` as Orca's output well; `DiffView variant="chat"` as Orca's diff card rows (long lines wrap, muted gutter numbers at 4.5:1) | the hairline-ruled step bodies |
| 1b-4 | 68 (in part: user row meta, timestamp) | the user turn's meta line under the bubble, its time shown on hover or focus where a pointer can hover (always on touch); `chat/rows/MessageTimestamp.tsx`, moving on at midnight (`useToday`); `formatClock`'s "Yesterday" form and `formatClockFull`; edit and write bodies (with `lib/diff`) in their own chunk, loaded in the first idle moment, with a placeholder of the body's own shape meanwhile | the transcript row hover wash (Orca has none) |
| 1b-5 | 62 | `chat/disclosure-store.ts`: tool and reasoning rows keep the reader's open state by key per tab (512 newest) across the virtual list's remounts; a ⌃O or each change of the reasoning preference (`thinkingExpandedSeq`) starts a new generation they follow. A live reasoning row shares its key with its saved row (`reasoningDisclosureKey`: the streaming message's time and the block's place), so a block opened while it streams stays open | each row's own `useState` and the expand-all effect |
| 1b-6 | 63, 64 (in part) | `chat/cards/EventRow.tsx` (Orca's event row: badged mark, one-line words, action and time shown on hover, and its details: the whole row opens them, cut at about four lines with Show more); the CI result line (Orca's PR event line) and the computer-use notice (its reason and settings path in the details) use it. The compaction and forked-from rules draw with `DividerRow` | the CI and computer-use notes' own rows |

| 1b-7 | 38, 107, 67 (activity line) | The work card's head speaks Orca's turn status and run header (`NativeChatWorkingStatus`, `NativeChatToolRun`): "Worked for 1m 3s" / "Failed after …" / "Interrupted after …" in Orca's duration words with the page's unit words, the live clock "Working for 12s", and the step toggle reads what the calls did ("Read 2 files, edited 1 file, and ran 1 command", `src/shared/chat/tool-run-sentence.ts`). The owner's verdict, todos-remaining and goal headlines keep their place. The live line's words already were Orca's status words ("Working…", "Thinking…"); its reasoning opens in the turn's live `ReasoningRow`. `.momo/rules/work-board.md` (head, live card) and its pinning tests changed in the same commit | the "N steps" toggle, `formatDuration` in the head |
| 1b-8 | 105 (annotations), 64 (rest) | The tool row's exit code beside its time, red when non-zero, and an MCP tool named "server / tool" (`NativeChatToolAnnotations`); the restart note as an event row (`NativeChatNoticeRow`) | the restart note's divider |

| 1b-9 | 61, 105 (results), 42, 68 (assistant row) | Turn-error details as Orca's details disclosure (`chat/cards/DetailsDisclosure.tsx`: native `<details>`, mono summary with a turning ›, a bounded `pre` and its copy button); the web search's results as Orca's list (title, muted URL and a focusable link each, the snippet and age kept); the empty chat's head in Orca's empty-state shape with Momo's own mark and words (`BrandMark` in a circle, a title, a subtitle, Momo's starters under it); the newest reply keeps its actions in view (Orca's latest-response row), earlier ones show theirs on hover | the error detail's own disclosure and well, the empty head's old layout |

The Codex re-review of 823b07c (REQUEST_CHANGES, P1 1 / P2 12) was fixed before 1c went on, each with a failing-first
test: the card frame scrolls its body alone and keeps its action bar (P1, `e2e/question-card-phone.e2e.ts`); a phone keeps
a repeated minute's prompt clock; a finished write reserves only its line while its chunk loads; live reasoning rows
share their key and follow each setting change; a finished card keeps its own turn's goal; the run sentence reads the
calls (a lone command as itself, an `xd://` device call never as an edit, reads and searches in Orca's sentence,
Orca's copy for one browser use, one plan update and directories), the toggle's name starts with its words, durations
floor from 0; a lone eval shell cell's exit code is the row's; the computer-use notice opens to its whole reason
(`e2e/chat-port-review.e2e.ts`, `ExecutionGroup.review.test.tsx`).

Left in 1b, with why:

- 2, 36, 37 (message list, projection, slots): Momo's `chat/ChatStream.tsx` and `chat-stream-utils.ts` already do this
  job; Orca's versions read its journal model (D1), and the virtual window they draw into is step 1d's. Folded into 1d.
- 102 (task list): Momo's list is stock's todo model (phases, blocked and abandoned states, roman phase numerals,
  pinned to stock by `todo-stock.test.ts`); kept as it is (coordinator).
- 98 (subagent run row): `chat/work/SubagentRunCard.tsx` is already adapted from `NativeChatSubagentRun` (credited).
- 41 (fork name): **kept Momo's, by decision** (coordinator, 1 Dec 2026: absorb what Orca does better, keep what Momo
  does at least as well). Momo shows a fork's parent visibly, as `.momo/rules/interrupted-work.md:163` pins (⑂
  `data-sidebar-fork` and a muted "← parent" line, `layout/ForkParent.tsx`, the title bar's `data-titlebar-fork`;
  `Sidebar.test.tsx` "marks a fork", `SessionChrome.test.tsx`); Orca's "Fork · name" with the parent in a tooltip is
  not better than a parent always in view. Capture `13-fork-sidebar-*` shows it.
- 61 (provider details): Orca's `NativeChatProviderDetails` opens a text block's `providerFrame.payload`; Momo's
  transcript carries no provider frame (stock's raw frames reach only the debug renderer), so there is no data for that
  instance. Its disclosure is ported and used where Momo has details (the turn error, 1b-9).
- 63: the work card's note lines (`chat/work/WorkNotes.tsx`, the todo reminder) keep their own control under the
  work-board rules.
- 105: the file target inside a row stays out on purpose: Orca makes it a `role="link"` inside the row's button, one
  interactive control nested in another, which the axe audit (`e2e/axe-surfaces.e2e.ts`) refuses.

### 3.2.1 Step 1c — markdown, code, visuals, media

| Row | Done | Not ported, with why |
| --- | --- | --- |
| 49 | Typed list numbers kept as `li[value]` (`lib/remark-list-item-numbers.ts`, Orca's `native-chat-markdown-list-item-numbers`); a list repeating one number counts up | Linked-image previews (`native-chat-markdown-file-destinations`): Momo shows the files a reply links under it (`chat/ReplyFiles.tsx`, `.momo/rules/panels-sidebar.md:258`), so an inline copy would draw each twice; `file:` destinations already pass Momo's sanitize and URL transform. Kept math selection: Momo's closed streaming blocks parse once and keep their elements (`StreamingText`, keyed by block end), so the redraw it guards does not happen. Image sources and the code-block context serve Orca's gallery and paced rows, covered by rows 54 and 50 |
| 50 | New words of the streaming tail fade in where they land (`lib/markdown-word-fade.tsx`, Orca's word fade and `CommentMarkdownWords`): words from the last 320 ms are keyed spans that fade their colour; reduced motion and software compositing show them at once | Orca's paced reveal clock and save fallback step a reply's saved journal revisions (`rowRevision`, `NativeChatSaveFallbackContext`); Momo's stream has no saved revisions, and `useThrottledText` already aligns it to frames. The partial-word hold was tried and left out: it hid a reply's last word and link until the next character |
| 51 | The code block as Orca's (`NativeChatCodeBlock`): no band, rule or line count in its head, a muted language and its actions, the body right under it, radius lg (`FigureHeader variant="code"`); tool bodies and figures keep their framed head. The HTML preview was ported in Wave A | — |
| 54 | `common/ZoomableImage.tsx` as Orca's chat gallery: a transcript picture opens every picture the transcript has drawn, in order; the viewer stops at its ends, moves focus to the other arrow when one turns off and says each step ("Image 2 of 5: name") | — |
| 56 | Ported in Wave A (`chat/InlineVisualCard.tsx`, `inline-visual-shell.ts`, `inline-visual-directive.ts`: Orca's inline visual, frame, guest theme and directive syntax, credited) | — |
| 48 | Ported in Wave A (`chat/LinkPeek.tsx`, `LinkPeekCard.tsx`, `lib/link-peek.ts`: GitHub and web peeks, the 10-minute cache, credited) | Orca's retry key acts on a failed GitHub lookup from inside the card; Momo's card falls back to the page's own peek instead of failing, and `common/HoverCard.tsx` holds no controls by its rule (WCAG 1.4.13, header). Orca's side choice is `HoverCard`'s own placement |

### 3.2.2 Step 1d — what the transcript guarantees before it changes

`chat/ChatStream.tsx` (`SessionTranscript`) is the message list (row 2): it projects the store's messages into rows
(rows 36, 37: `buildHistoryRows`, `liveWorkTail`, `reuseTranscriptRows` in `chat-stream-utils.ts`) and draws them
through one TanStack virtualizer. Each behaviour below is kept, or replaced by Orca's equivalent in the same change.

| Behaviour | Where | Pinned by |
| --- | --- | --- |
| Tail following while streaming: a pinned view rides every append and every measured growth in the same frame; only a reader gesture up (wheel, touch, scrollbar press, Up/PageUp/Home, a selection drag) releases it; a gesture toward the tail that reaches the edge re-arms it; layout slack never strands a following view | `followsTail`, `handleVirtualizerChange`, the follow effect, the canvas/viewport `ResizeObserver`, `handleWheel` / `handleScroll` / `endScrollGesture`; `shouldRePinTranscript`, `isTranscriptAtLiveEdge` | `ChatStream.test.tsx` ("keeps tail following across layout slack…", "hands the tail back only to a gesture…", "never drags a reader who scrolled up back…"), `e2e/auto-follow.e2e.ts` (native) |
| The virtualizer never anchors on its own (`anchorTo: "start"`, `followOnAppend: false`); rows above the view that re-measure are compensated in either direction (`compensateRowsAbove`); every scroll write updates its offset (`transcriptScrollTo`); a fling is never pulled back; iOS keeps stock's deferred rule | `chat-stream-utils.ts` | `chat-stream-utils.scroll-write.test.ts`, `.momo/rules/multi-viewer-web.md` › A fling through the transcript |
| A send reclaims the live edge (`transcriptPinNonce`) and clears the New line | pin-nonce effect | `ChatStream.test.tsx`, `e2e/auto-follow.e2e.ts` |
| Scroll position on tab switch and remount: the view, its anchor row and offset, the measurement cache, open cards, the pre-compaction fold and the last seen row are saved on unmount and restored on the next mount of the same session; a pinned view opens at the tail without laying out the top first | `saveTranscriptView` / `restoreView`, `tailStartPendingRef` | `e2e/session-views.e2e.ts`, `e2e/no-loading.e2e.ts` (tab switch), `ChatStream.test.tsx` ("keeps the transcript while a tab learns its first session id…") |
| On wake or a re-attach (a resnapshot that replaces rows under a reader away from the edge): the topmost unchanged row in view holds until the changed rows are measured; a reader gesture lets go | `content-anchor.ts`, the content-hold loop | `content-anchor.test.ts`, `.momo/rules/remote-devices.md:173`, `e2e/remote-resume.e2e.ts`, `e2e/phone-reconnect.e2e.ts` (native) |
| Older pages: asked for within 240 px of the top on any scroll of an unpinned view (a fling after the finger lifts too), never by a following view; the prepend keeps the reader's row in place (prepend anchor, read before the range); retried by itself when a failed page's session is ready again; the status note waits 0.7 s | `requestOlder`, `capturePrependAnchor`, `TranscriptHistoryStatus` | `ChatStream.older-history.test.tsx`, `e2e/lazy-transcript.e2e.ts`, `e2e/phone-older-history.e2e.ts` (native), `.momo/rules/no-loading-screens.md:31` |
| Jump to unread: the floating pill appears off the edge with "+N New" for finalized rows that arrived since the reader left; the "New" line marks the first row that arrived while another session was shown, and goes on send | `ChatJumpPill`, `countUnseenRowsSince`, `firstUnseenRowKey` | `ChatJumpPill.test.tsx`, `chat-stream-utils.unseen.test.ts`, `.momo/rules/composer.md:82` |
| Find across virtualized rows: every loaded prompt and reply is counted mounted or not (their text blocks as the rows show them; never reasoning, tool output, times or buttons, `.momo/rules/composer.md:85`); a step centres its row, then brings the match mid-view below the bar; mounted text is marked by CSS highlights, never by rewriting React's DOM | `transcript-find.ts`, `TranscriptFind*.tsx` | `transcript-find.test.ts`, `.momo/rules/composer.md:84`, parity `transcript-find` |
| The turn rail: ticks from three turns, the newest 20 with an earlier item, the list and its filter, wheel over the rail scrolls the transcript | `ConversationNavigator*.tsx` | `ConversationNavigator.test.tsx`, `.momo/rules/composer.md:85`, parity `transcript-turn-rail*` |
| Very long transcripts: rows build once per history change (not per token), unchanged rows keep their objects, overscan mounts at most 4 new rows a frame, estimates sit just under real sizes (a phone guesses from text and learns per kind), rows a selection covers stay mounted (up to 400, `MAX_PINNED_ROWS`; past that only its two ends), the live rows stay mounted, mounted rows are placed before paint | `reuseTranscriptRows`, `progressiveRange`, `transcript-row-estimate.ts`, `selection-drag.ts`, the placement microtask | `chat-stream-utils.row-reuse.test.ts`, `chat-stream-utils.progressive-range.test.ts`, `transcript-row-estimate.test.ts`, `selection-drag.test.ts`, `e2e/load-performance.e2e.ts`, `e2e/web-perf.e2e.ts` (native) |
| The phone: the same `ChatStream` with touch gestures, the estimate learner, iOS's compensation rule and PageUp/PageDown from the composer | as above, `installPaneKeys` | `e2e/mobile-*.e2e.ts`, `e2e/phone-*.e2e.ts` (native) |

The native e2e files above launch the app and cannot attach on this Mac (WKWebView has no CDP), so step 1d adds
harness e2e for tail following, release and return, tab switch, a resnapshot under a reader, older pages, find and
the phone (`e2e/transcript-viewport.e2e.ts`), and runs them before and after.

### 3.2.3 Step 1d — what changed

`chat/ChatStream.tsx` is the message list (rows 2, 36, 37: it projects rows with `chat-stream-utils.ts` and draws them),
and it still owns the viewport's wiring: the TanStack virtualizer, its `ResizeObserver`s and the reader's wheel, touch
and key handlers. The viewport's rules and parts (rows 114–121) live in `chat/viewport/`: `scroll.ts` (live edge, gesture rule, scroll writes,
compensation, progressive overscan), `rail-anchors.ts`, `new-rows.ts`, `row-measurements.ts`, `reader-scroll-input.ts`,
`find-query.ts`, `find-reveal.ts`, and the moved `TranscriptFind*.tsx`, `transcript-find.ts`, `ConversationNavigator*.tsx`,
`PromptListPanel.tsx`, `ChatJumpPill.tsx`, `transcript-row-estimate.ts`, `content-anchor.ts`, `selection-drag.ts`.

| Row | Done | Kept Momo's, with why |
| --- | --- | --- |
| 114 find | A folded prompt opens while the bar finds a match in it, and a step scrolls the boxes around its match (a code block's lines) before the transcript centres it (Orca's find query and visibility) | Counting over unmounted rows, CSS highlights and the bar were ported earlier; Orca's kept match by row key is what Momo's row-indexed hits already do |
| 115 history | — | Older pages load within 240 px of the top on any scroll of an unpinned view and the prepend holds the reader's row (`e2e/transcript-viewport.e2e.ts`), the note waits 0.7 s, a failed page retries by itself once the session is ready: Orca's sentinel autoload, quiet fast pages and manual retry are the same behaviours |
| 116 navigation | A remount restores every row's size by key, so a tab switch reopens a long transcript on the reader's row (it reopened 8,700 px off: TanStack read the measured rows alone as a prefix) | Rail jumps already land and stay while rows above are measured (one offset write, `compensateRowsAbove`; pinned now); Orca's history jump pages toward an outline item the loaded rows lack, which needs the rail outline (row 119, class B) |
| 117 new rows | A reader who was following comes back to the first new row with the New line at the top, once; "New messages arrived while you were away" is announced | The line itself, its place and its end on send stay as `.momo/rules/composer.md:82` has them |
| 118 rail | — | Momo's rail already has Orca's list, filter, previews and keyboard; its ticks and active turn read the virtualizer's own geometry |
| 120 scroll | Only input that can move the transcript leaves the tail: nested scroll areas own gestures they can take, a zoom and keys typed in a field or with a modifier do not count; Jump to latest stays hidden while the latest output is within 48 px | The gesture-only following, the fling rules and iOS's deferred compensation stay (`.momo/rules/multi-viewer-web.md`) |
| 121 virtualization | A row's estimate holds until it is measured, so a re-layout on a new message no longer moves the reader's row (a phone's learned estimate shifted it a pixel per unmeasured row above) | TanStack stays the virtualizer, as in Orca; Momo's desktop estimates stay just under real sizes (`transcript-row-estimate.test.ts`) and its live, selection and progressive-overscan pins stay |

**Measured.** First paint (web.html, built per group): 9fa53b9 2,254,772 B → restore, reader input and Jump to latest
2,256,660 (+1,888) → new rows and find 2,257,405 (+745) → the move into `chat/viewport/` 2,257,411 (+6); 1d +2,639 B,
2,923 B under the 2,260,334 budget. A 5,000-row transcript set into the dev harness (headless Chromium, the medians of
three interleaved runs on a loaded machine, `scratchpad/tools/bench-5000.mjs`): first render 127 → 151 ms; a scroll from
the end to the top one screen a frame, frame mean 17.1 → 20.5 ms, p95 23.5 → 31 ms, worst 176 → 63 ms, long tasks 0 → 2
(106 ms); JS heap added 21.2 → 20.9 MB; DOM nodes 1,234 both. The harness is a web page, whose unmeasured rows took
a learned mean that kept moving (the scroll took 2,302 screens before, about 650 after with each row's first guess
kept); the extra frame cost is the corrections as those guesses meet measured rows.

**Round 4 review (2026-12-01, P0 0 / P1 1 / P2 9), each fixed with a failing-first test, before the next push.**
- P1 a19e70b: find matched case-folded text by offsets of the folded string, so a query whose fold changes length
  ("İX") threw and took the screen down. Matching folds each code point and maps every hit back to the original text
  (length-changing folds, combining marks, surrogate pairs, right-to-left text, long queries), and `FindBoundary`
  closes the bar and drops its highlights if find ever throws, never the transcript.
- P2-1 08aef70: a selection in a streaming paragraph survives its move into a block (`chat/kept-selection.ts`, text
  offsets restored once the nodes are replaced; Orca's kept selection for any text, not only math).
- P2-2 482ebe5: a split re-parents the pane and the new transcript rendered before the old one saved its view; the new
  one now reads the live view of the same tab and session (`chat/viewport/live-view.ts`), so the reader's row holds
  when another tab splits in and when the split ends.
- P2-3 ea3ed8a: coming back to nothing new ends the return, so a row that arrives later is not "missed".
- P2-4 98b8c87: Shift+Space pages up and releases the tail, as a reader's gesture up does; Space still pages down.
- P2-5 47e06be: each find bar keeps its own query (per tab) and its own marks (`find-marks.ts` paints the union), so
  two split panes no longer clear each other's search.
- P2-6 4b9f1db: a long prompt find opened says it is open (`aria-expanded`, "Show less").
- P2-7 66d503d: find keeps the match it is on by row key and order when older rows arrive, and takes the first match
  that arrives into an empty result.
- P2-8 12ae37a: find counts what a row shows (Markdown reduced to its visible text), so the count and the marks agree.
- P2-9 e3bec08: the note for an earlier page waits 0.7 s like the other history notes.
- Follow-ups on the branch before its push: 69f6922 (P2-5) gives the find bar's cleanup its bar id; 668e063 (P1, P2-8)
  puts the fold and the matching in one module (`chat/viewport/find-match.ts`) that the bar's count and a folded
  prompt's opening both use, so a prompt opens exactly where the bar counts a match (it compared the raw Markdown with
  a whole-string lower case: "**mixed** phrase" or a final sigma counted 1/1 and stayed folded), folding with
  `toLowerCase` so the OS locale changes nothing; cc94126 loads the word fade through `loadChunk` and asks again after
  a failed load instead of leaving an unhandled rejection.
- Measured by the reviewer on b928ec6 against 8b839b5 (headless Chromium, three interleaved runs): 5,000 rows first
  render 138 → 148 ms, frames 19.2/28.8/37 → 19.1/30.1/35 ms (mean/p95/worst); 50,000 rows 515 → 569 ms, frames
  22.7/34.5/38 → 19.1/29.4/32 ms, retained heap 33.4 → 39.0 MiB.

**Round 5 review (2026-12-01, 05f0194: 2 blockers, 5 follow-ups).**
- Blocker 1: find read every line through the preview's Markdown stripper, code included, so "# build_marker" in a
  code block (and `__init__`, `**kwargs` in inline code) counted nothing while its characters were marked. Fenced,
  indented and inline code and escaped punctuation now keep what they show (`find-match.ts`), and a code block's head
  (its language) is chrome the marks skip.
- Blocker 2: folding one character at a time made a capital sigma "σ" where the word ends, so "φως" missed "ΦΩΣ". The
  fold treats "ς" as "σ" and folds in the page's locale, as the whole-text fold before it did.
- Checked against b928ec6 over code, five scripts and case folds (48 queries): every count that differs either is
  b928ec6's again or is Markdown syntax a reader never sees (`**mixed**`, `## Heading`, a link's address, the code
  language). `transcript-find.rendered.test.tsx` renders the rows and asserts the count equals the marks for each.
- F1 taken: a folded prompt's matching runs in the row's render; a failure there leaves it folded and logs.
- Left as follow-ups, unchanged: F2 a folded question card is not kept across a reload; F3 the Windows split-drop
  spec never reaches the split on this line (start stall, see the report); F4 an Escape that cancels the ring's
  pending hover also reaches the composer's Stop; F5 software compositing shows the earlier-page note at once.

**Find's rule (round 5 delta check, 00cdea9: three searches that found 1/1 at 05f0194 found nothing).** Three rounds
in a row a find fix broke another find case, because the count read the message's Markdown source through rules of
its own while the marks read the page. The method changed instead of the cases:

> Find matches against the text the reader sees in each prompt and reply: the row's drawn text, in reading order,
> with a line break at each block's edge (`chat/viewport/find-text.ts`). A row's chrome (buttons, a code block's head,
> line numbers, anything hidden) and its reasoning and tool rows are not its text. A row the virtualizer has not
> mounted is drawn off screen with the same component and read the same way (`transcript-find.ts`,
> `messageFindTexts`, once per message). The query and the text go through ONE normalisation (`find-match.ts`
> `foldForFind`: NFKD, case folded without the page's locale, ς as σ, dotted and dotless i as one letter, any run of
> white space as one space), a match covers whole characters (grapheme clusters), and every match maps back to the
> text nodes it marks. Nothing else decides what is findable. Where a locale rule would make text on screen unfindable,
> the lenient fold wins: a reader never gets "No results" for text in front of them.

Enforced by `transcript-find.rendered.test.tsx`: 86 conversations (40 prompts and 40 replies generated from a seed,
plus fixed cases), every block kind the chat draws (paragraphs, nested lists, code blocks inside lists, fenced code,
inline code and inline code that wraps, tables, quotes, headings, links, a folded prompt, a reply with reasoning and a
tool row) in Korean, Latin with case folds and composed and decomposed diacritics, Greek, Turkish and emoji; 5,481
queries (every visible word, its upper case, NFC and NFD forms, and each pair and triple of neighbouring words, so
every inline and block boundary is crossed). For each, the count over the row drawn off screen and the marks in the
mounted row must equal the occurrences an independent reference finds in the visible text, each mark must cover
exactly the query, and the off-screen text must equal the mounted row's. The three delta cases and a tr-TR case
mapping are in it; the corpus fails 84 of 87 tests on 00cdea9.

**Index and budget (delta check on 9b1b25d).** The first query drew every unread row in one keystroke (5,000 rows
2.4 s, 50,000 rows 22 s with input blocked). Now the Find bar builds the index in slices of at most 8 ms
(`SLICE_MS`, TranscriptFindBar.tsx) between which input, scrolling and painting run, nearest rows first; a new query
or row list drops the work in flight, a drawn row stays indexed while its message object lives (a changed message is
drawn again, an unchanged one never), and the count grows every 0.1 s with "Searching…" / "n/m…" until every row was
read ("No results" only then). The budget held: no main-thread task of 50 ms or more while typing and reading (only
one message's own drawing can pass a slice's 8 ms). `e2e/transcript-find-budget.e2e.ts` on 5,000 and 50,000
messages: no long task, longest key event 16 / 24 ms, Escape 11 / 13 ms (9b1b25d: one 2,893 ms task on 5,000).
A row is drawn only once React's server renderer and every lazy Markdown step (raw HTML, math) are loaded
(`prepareFind`), so a reply's HTML is never read empty. A closed `<details>` is counted and opens when a step takes
the reader to a match in it, as a folded prompt does: every counted match can be shown.

Cost (before slicing): each message is drawn off screen once (React's server renderer, in the Find bar's own chunk; a vendor rule in
`electron.vite.config.ts` keeps it off the first screen) and its parts folded once; the bar draws them in idle moments
while it is open. Measured on the harness (200 messages, headless Chromium): the first query right after opening
about 0.5 s, every later one 23–38 ms. First screen 2,231,066 B (+481 over 00cdea9).

### 3.2.4 First-screen budget (before 1e)

Step 1d left 2,923 B under the 2,260,334 B budget; every step from here ends with at least 8 KB under it.

| Change | First screen | Change |
| --- | --- | --- |
| b928ec6 (1d) | 2,257,411 | |
| 4fd73ef: the bodies of tools that draw only when opened (vibe, hub, LSP, debug) are idle chunks with a sized placeholder | 2,224,491 | −32,920 |
| d7dc0fa: the streaming word fade loads with the first streaming reply (`loadWordFade`); a reply drawn before it lands shows plain words | 2,222,823 | −1,668 |
| 1e and 1f (cards moved to `dialogs/prompt/`, the question card's keys, fold and step, the approval card's default and Details, the `/` and `@` menus, the context ring, the selection offer) and the round-4 fixes, at 46c928b | 2,229,190 | +6,367 |

The gallery viewer was left in place: the two changes leave 37,511 B, past the 10 KB asked for; after 1e and 1f
31,144 B are left.

### 3.2.5 Step 1e — prompt cards (rows 74, 78, 79)

The cards and their parts now live in `dialogs/prompt/`: `PromptCard.tsx` (frame, keys, fold), `ApprovalCard.tsx`
(was `ApprovalDialog.tsx`), `QuestionCard.tsx` (was `AskDialog` inside `ExtensionDialog.tsx`), `ask-dock.tsx` (the
dock fit) and `split-title.ts`; `ExtensionDialog.tsx` routes requests to them.

| Pinned behaviour | Kept or replaced |
| --- | --- |
| 1–9 pick a row from anywhere in the card but a text field | kept (`PromptCard` `onDigit`) |
| Escape cancels; an approval answers Deny | kept (Orca's Escape folds a card; Momo's pinned rule wins, the fold has its own button) |
| Focus lands on the card, never on an approval, and returns where it was | kept; Orca's first Tab now reaches the default answer |
| The dock fit above the composer: the transcript keeps 240 px, a short card never scrolls, only the body scrolls | kept (`ask-dock.tsx`, `CardFrame` body) |
| The phone layout at 390 px: each choice and the field take their own tap above the composer, Next fully on screen | kept (`e2e/question-card-phone.e2e.ts`) |
| The question inbox link | kept (`e2e/question-inbox.e2e.ts`) |

| Row | Done | Not ported, with why |
| --- | --- | --- |
| 79 question card | 0b49480: the header's chevron folds the card to a strip above the composer and Expand brings it back (Orca's prompt collapse); a single-select pick shows for 200 ms before the next question (auto-advance); each step opens at its top (step height). 3a660a0: ↑/↓ walk the options and then the answer field, wrapping, leaving the field only from its first or last character; ←/→ on an option step between questions (Orca's question keys). 04230c9: a card of several questions says its step in its name ("Question 2 of 3: …", D7) and in words at the header's end ("2 of 3", after a ✓ once the step on screen is answered; Orca's question header) in place of the "2 / 3" pill | Orca's own option and answer-field components: Momo's `ChoiceList` already draws numbered rows, the Recommended badge and the free answer. Remembered dismissals: a fold is not kept across a reload |
| 78 approval card | b1c511b: this call's approval is the default answer (filled number, `data-prompt-default`) that the first Tab from the card reaches; the arguments read three lines with Details to open the rest (Orca's quiet detail) | The record line after an answer: Momo's transcript carries no approval resolution (stock writes none), so there is no data to draw it from |
| 74 dock fit | — | Momo's `ask-dock.tsx` room rule is pinned by `.momo/rules/composer.md` › Transcript floor and its tests; Orca's dock fit serves its worker dock, which Momo does not have yet (row 122, class B) |

### 3.2.6 Step 1f — composer chrome (rows 5, 15, 25, 26, 31, 32, 87, 111)

Decision D2 stands: the textarea stays, the single model selector stays the one model list, and the rules of
`.momo/rules/composer.md` (Stop, Esc, queue, IME, touch Enter, dictation, the phone composer) are untouched.

| Row | Done | Kept Momo's, with why |
| --- | --- | --- |
| 5, 32 `/` and `@` menus | 8418989: no header band; Orca's group headings (Commands, Skills, Files, Sessions, Bots, Models, Emoji, Issues and pull requests), the first one counting the rows; a row is the name in code type with its description under it, the match bold in the text colour; the menu spans the composer | Keys, footer hints and notes, the live count and the room above the field were already Orca's |
| 111 context ring | 64fa804: Orca's track (the arc's colour at a quarter, stroke 2), the control's own colour below a warning; a hover opens after 150 ms and closes 100 ms after leaving, an Escape before the open drops it; a press keeps focus in the composer | The tones, the compaction point and the breakdown's contents stay as pinned |
| 87 selection quote | 6813e1c: the offer opens where the pointer was released, its left edge there and 6 px above it (a keyboard or touch selection: at its last line's end) | The rest (settle rules, follow and hide on scroll, one-click quote, other sessions) was ported earlier |
| 15 field | — | The hand-off glow was ported earlier (`.momo/rules/composer.md` › The composer's hand-off glow); field props and the editor handle belong to the Tiptap editor (1g, D2) |
| 25 pane | — | `InputArea.tsx` keeps the field, toolbar, strips and cards around it as `.momo/rules/composer.md` pins them |
| 26 toolbar | — | The round Send/Stop in one slot, the ghost + and mic, the notices and placeholder already match Orca's; Orca's tab strip and steer-chord preview have no Momo surface (one lane: a message during a turn is a steer) |
| 31 focus | — | Root key routing was ported earlier; Momo's tab-focus hand-off, region cycle and keep-focus are pinned rules |

### 3.3 Wave 2 — class B (existing core APIs)

The component is ported and bound to Momo's stores; any new page call goes through the named channel. Glue rows are not
ported. Grouped by surface; each group replaces Momo's component of the same job.

| Step | Ports (rows) | Core API it binds to | Supersedes |
| --- | --- | --- | --- |
| 2a Composer data | 19, 20, 27, 28, 33, 39, 77, 84, 86, 91, 136, 139 | draft-pictures:*, fs:stat, fs:upload-to-host, fs:search, rpc write_local_paste, rpc history_*, rpc queue_*, rpc set_model / set_thinking_level / set_fast_mode / set_plan_mode / set_goal, rpc get_available_commands, rpc get_skills, sidecar:select-project, rpc git_branches | `composer/ComposerAttachments.tsx`, `ComposerThumbnail.tsx`, `DraftFileCards.tsx`, `use-composer-attach.ts`, `use-composer-paste.ts`, `PasteMenu.tsx`, `PastedTextDialog.tsx`, `ComposerQueue.tsx`, `queue-lane.tsx`, `ComposerRestoredQueue.tsx`, `ComposerQueueEdit.tsx`, `ComposerModes.tsx`, `ThinkingControl.tsx`, `ApprovalControl.tsx`, the model chip of `dialogs/ModelPicker.tsx` (the single selector stays the one model list; Orca's combobox becomes its trigger and rows), `use-composer-commands.ts` |
| 2b Prompts and asks | 80, 81, 122, 66, 71, 12 | extension-ui:respond / state, rpc host_uri_request, orchestration:get | `tools/renderers/AskRenderer.tsx` (settled history), `dialogs/ChildAsks.tsx`, `bots/QuestionInbox.tsx` cards in chat |
| 2c Work, subagents, tasks | 99, 104, 106, 108, 109, 110, 123, 60, 69, 85 | rpc get_subagent_transcript / steer_subagent / abort_subagent, rpc get_turn_edits, sessions:pull-request, rpc pr_get, preview:page, rpc get_jobs / cancel_job, orchestration:get, rpc agent_control_mail | `panels/SubagentPanel.tsx`, `panels/SubagentTranscriptSheet.tsx`, `chat/work/ChildrenAtWork*.tsx`, `chat/work/WorkMap.tsx`, `chat/work/CoordinationSub.tsx`, `tools/renderers/TaskRenderer.tsx`, `tools/renderers/GithubRenderer.tsx` (PR card), `chat/CiNote.tsx` |
| 2d Session, usage, notices | 43–45, 65, 90, 112, 113, 147, 148, 17 | setup:*, cli-update:now, accounts:*, sidecar:status-get, wsl-host:*, resume:*, account-rotation:*, rpc get_usage, rpc redeem_reset_pass, rpc restore_interrupted, rpc get_goal | `chat/TurnErrorNotice.tsx`, `chat/dock/GoalDockBar.tsx`, `tools/renderers/GoalRenderer.tsx`, usage-limit parts of `settings/providers/ResetPasses.tsx` used in chat |
| 2e Actions, links, media | 47, 53, 55, 58, 59, 72, 73, 52, 129, 119 | fs:stat, fs:read, fs:media-stream, fs:read-image, editor:open-external, preview:open-file, rpc fork / fork_from / btw / switch_leaf / branch / handoff, rpc get_mcp_servers / mcp_action / mcp_reauth, terminal:request, sessions:messages | `lib/markdown-path-link.tsx`, `lib/link-menu.tsx`, `tools/media/{PathLink,ToolImage,ResultImages}.tsx`, `dialogs/BtwDialog.tsx`, `dialogs/HandoffDialog.tsx`, `dialogs/BranchPickerDialog.tsx` (rewind entry), `common/ContextMenu.tsx` use in chat, `panels/mcp/` tray part |
| 2f Bots, rooms, connectors, automations | 6–11, 13, 14, 22–24, 30, 70, 97, 128, 18, 142, 146 | bots:command, bots:itemsV2 / itemsChange, bot-connectors:command, schedules:command / log, ai-memory:recent / read-page, rpc import_foreign_session, tab:open-bot-chat, prompt origin, desktop prefs | `chat/bots/BotCards.tsx`, `chat/bots/bot-card-kind.tsx`, `chat/bots/hidden-cards.ts` (into the disclosure store of row 62), `tools/renderers/ScheduleRenderer.tsx` (transcript row), `bots/SlackThreadBar.tsx`, `composer/mention-sessions.ts` |

### 3.4 Waves 3+ — class C, by missing capability (ordered by user value)

| Wave | Capability (rows) | Why Momo lacks it | Smallest Rust addition | Recommendation |
| --- | --- | --- | --- | --- |
| 3 | **C3 non-blocking questions** (82, 131) | omp's `ask` blocks the turn; Momo has no record of an open question the agent moved past | In `core/sidecar`: keep an open-question record per tab from the tool call (id, questions, asked-at), expose `rpc async_questions` and `async_question_skip`, and turn an answer into the next user message through the existing queue | Port when an agent Momo runs sends such questions (Codex app-server); until then nothing produces them |
| 4 | **C4 host send gate** (46, the folder-trust part of 132) | Momo has no per-host check that must pass before a send (Orca: OS permission or folder trust on the agent's host) | `sidecar:status-get` gains `sendBlock: {reason, action}`, set by the lane that launches the agent; the composer reads it | Port with the agent backends that ask for folder trust |
| 5 | **C5 chat process settings** (143) | No pooled Codex app-servers; no per-chat login-shell environment policy | `core/sidecar/launch.rs`: an allow-list of shell variables applied at spawn, stored in desktop prefs | Low value; port the shell-environment policy only if asked |
| — | **C1 terminal-backed chats** (35, 40, 83, 93, 96, 135, 159) | Momo's chats are omp RPC sessions; it never reads a TUI agent's transcript files or scrollback as a chat or types into its input line | A core reader over a terminal's history (`termhistory.rs`) plus the provider's JSONL, and a PTY send path with paste confirmation | **Do not port.** It duplicates Momo's structured chat for agents Momo already runs structured |
| — | **C2 telemetry** (101) | Momo sends no product telemetry | A telemetry sink | **Do not port** |

## 4. Risks and decisions for the coordinator

Most important first.

### D1. Data layer: adapt, do not port (affects every B row)

Orca's chat is driven by a client data layer (`session/structured/**`, `session/status/**`, `pane/**`, `transcript/
streaming`, `pending-sends`, option state): read owners, fences, projections, retries. In Momo the same work belongs to the
Rust core and the stores it pushes to. Porting those files would put behaviour back into TypeScript against the
architecture rule and create a second message pipeline beside `stores/messages.ts`. **Decision asked:** confirm that
glue rows are replaced by adapters (a `chat/adapters/` layer mapping `AgentMessage` and the tab stores to the props the
ported components take), and that a component that cannot be fed from Momo's stores is reported, not fed by a ported
Orca client.

### D2. The composer editor: Tiptap or the textarea (row 29, 1g)

Orca's composer is a Tiptap document with pills (file, image, skill, bot, side chat). Momo's is a textarea with paste
markers. Porting it means `@tiptap/react` + ProseMirror (roughly 120–150 KB min+gz with the extensions Orca uses), a
draft format change (`composer/draft-persistence.ts`, a stored-draft migration under `docs/store-migrations.md`), and
re-proving every composer rule (`.momo/rules/composer.md`: Stop/Esc/queue, IME, touch Enter, dictation, phone composer).
**Options:** (a) port Tiptap, lazy-loaded behind the textarea on first focus on phone; (b) keep the textarea and port
only the pills' look as decorations over it. Recommended: (b) for v0.2.0, (a) as its own wave after measuring.

### D3. Bundle budget (`scripts/check-main-bundle.ts`, `WEB_FIRST_SCREEN_JS_BYTES = 2_260_334`)

The phone first screen's headroom is tracked per step (§3.2.4; 37,511 B after the budget work before 1e, and every step ends with at least 8 KB). The rows on the first paint are MessageBubble/rows, ToolCard/
ToolLine, ChatStream/MessageList, the composer field and toolbar. Rules for every wave:

- A replacement on the first paint must be the same size or smaller than what it deletes; the wave's report gives the
  measured delta.
- Everything else is `lazyChunk` with a sized `Skeleton` fallback (never a spinner, `.momo/rules/no-loading-screens.md`):
  all cards (bot, connector, automation, webhook, PR, usage limit, approval and question cards), pickers' menus, the
  gallery, Find, the rail panel, the subagent sheet, the worker dock, the MCP tray, link peeks, inline visuals, HTML
  preview, the selection quote popover, the Tiptap editor if D2 (a).
- Orca's own stack is not imported: no Shiki/Oniguruma WASM (Momo keeps highlight.js), no `sonner` (Momo's `stores/toast`),
  no `radix-ui`/shadcn (Momo's `common/*`), no `@dnd-kit` beyond what Momo already ships.

### D4. Design tokens (shadcn `new-york-v4` / Tailwind → Momo `--sc-*`)

Orca's classes use shadcn tokens (`bg-background`, `text-muted-foreground`, `border-border`, `bg-accent`, `ring-ring`,
`--chart-1..5`) and its own chat appearance variables (`native-chat-appearance.css`: text steps as ratios of the chat
text size). Momo uses `--sc-*` (`styles/tokens.css`) with contract tests (`tokens.test.ts`, `class-usage.test.ts`,
`motion-system.test.ts`, `touch-targets.test.ts`, `colorblind.test.ts`) and `scripts/lint-surfaces.mjs`. Plan: one mapping
table in the first wave's change (`styles/tokens.css` comment block, shadcn token → `--sc-*`), Orca primitives replaced by
Momo's (`ui/button` → `common/Button`, `tooltip` → `common/Tooltip`, `dropdown-menu`/`popover` → `common/Popover`,
`dialog` → `common/Modal`, `collapsible` → `common/Collapse`, `badge` → `common/Badge`, `switch` → `common/Switch`,
`progress` → `common/ProgressBar`, `LoadingSpinner` → `Skeleton`). Text steps follow Momo's 14 px chat type scale; the
chat text-size setting (row 18) is a new desktop pref. **Decision asked:** whether the chat text-size setting is wanted
(the minimal-settings rule in `.momo/rules/settings-layout-look.md`).

### D5. Credits already owed (notices)

Waves A–C (`orca-chat-components-roadmap.md`) built `chat/ChatCardFrame.tsx`, `chat/InlineVisualCard.tsx`,
`chat/inline-visual-shell.ts`, `chat/inline-visual-directive.ts`, `chat/SelectionQuotePopover.tsx`,
`chat/work/SubagentRunCard.tsx`, `chat/ConversationNavigatorRail.tsx`, `chat/ChatJumpPill.tsx`, `chat/ChatDividerRow.tsx`,
`chat/LinkPeekCard.tsx`, `chat/FileLineChip.tsx` and the CSP and height-governor values of the visual shell "on Orca's
reference"; `THIRD_PARTY_NOTICES.txt` credits only the 02cecc98 files. Wave 1 replaces most of these with credited ports,
which settles it; until then, **decision asked:** add them now as "adapted from Orca" (safe) or have the Wave 1 worker
check each against Orca and credit only what was taken.

### D6. i18n

Orca writes `t('key', 'English fallback')` through `@/i18n/use-translate`, keeps word tables in `*-words-text.ts`
files, and ships many languages. Momo has typed `src/renderer/locales/en.ts` and `ko.ts`, the Korean glossary
(`ko-glossary.ts`, `ko-glossary.test.ts`) and `locales.test.ts`. Each port moves its strings into Momo's keys with
Korean written to the glossary, drops Orca's other languages, and keeps Orca's locale-order helpers where Korean needs
them (fork names, agent-message leads, subagent group headings). "Orca" in any string becomes the product-neutral word
or "Momo" (e.g. `CopyOrcaSessionIdMenuItem`, `native-chat-orca-stop-*`, "Error text Orca did not write").

### D7. Accessibility and tests to carry

- Orca's components carry roles, names and live regions the ports keep: question card names with step ("Question 2 of
  3"), Find match count, new-rows announcement, rail list as a dialog only in keyboard mode, focus return after pickers,
  the subagent sheet's Tab trap, 24 px icon tools with matching tooltip and accessible name. Momo checks them with
  `e2e/axe-surfaces.e2e.ts`, `e2e/a11y-audit.e2e.ts` and `styles/touch-targets.test.ts`.
- Tests: Orca's 77 renderer tests and 23 shared tests move with their code as vitest files; pure `sh/` logic ported as written keeps
  its cases verbatim. The 93 `*.fixture.tsx` files are Orca's fixture runner, which is not ported: each fixture becomes a
  dev-harness scenario (`src/renderer/dev-harness/fixture-chat-wave.ts`, `?chatwave=` flags) so the wave's after-shots
  and `e2e/responsive-audit.ts` cover its widths (Orca fixtures test 260/320/360/390/520/640/720 px and large text).
- Momo's own pinning tests for the replaced components (`ToolCard.test.tsx`, `ChatStream` tests, composer tests, the
  `.momo/rules/*` pinning lists) stay green or are rewritten in the same change with the rule they pin.

### D8. Data model changes

- **None for Waves 1 and 2** except: the chat text-size desktop pref (row 18, if D4 says yes); the draft format if D2 (a)
  (migration of stored drafts); the per-tab disclosure state (open cards, expanded turns) kept in the tab store as Orca
  keeps it with the chat tab.
- **Typed-by** (row 14) needs the prompt origin on each user message in the transcript a page reads; the bridge records it
  (`prompt_origin_set`), the Wave 2 worker must check that it reaches `AgentMessage` and add the field if not.
- **Rail outline** (row 119) reads the whole conversation's prompts; `sessions:messages` must return a light outline
  (entry id, role, first line) without bodies, or a new `sessions:outline` read is needed.
- **C3** adds a stored open-question record per session.

### D9. Branding and third-party assets

The Orca name and logo are excluded: component and file names drop `NativeChat`/`Orca`, strings say Momo, the
`orca-visual` directive stays readable for old transcripts while `momo-visual` is written (already so). Orca's bundled
brand marks (`CONNECTOR_SOURCE_ICONS` in `NativeChatConnectorAskerTag.tsx`, agent type icons from
`@/components/agent/icons/agent-type-icon`, Slack and Google marks) are not copied; Momo uses its own provider marks
(`settings/providers/provider-marks.ts`, Lobe Icons, already credited) or lucide. Orca's chat code itself carries no
separately licensed parts; the separately licensed parts are outside it (Shiki themes and TextMate grammars, Nerd Font
symbols) and are not ported (D3).

## 5. Notice plan (`scripts/generate-third-party-notices.ts`)

One new section, beside the existing Orca 02cecc98 section, extended by each wave:

```
Chat components adapted from Orca (https://github.com/stablyai/orca, commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f),
Copyright (c) 2026 Lovecast Inc., with changes (Momo's tokens and components, Momo's stores in place of Orca's
session client, English and Korean strings):

- <Momo file>, from <Orca file>[, <Orca file>…]
…
<MIT_TEXT>
```

| Wave | Entries added |
| --- | --- |
| 1a | none: the shared rows are credited with the step that ports them |
| 1b | `ORCA_CHAT_PORT_FILES` in the generator, one entry per Momo file and its Orca sources; every file the table above names is there |
| 1c | `chat/markdown/*`, `chat/visuals/*`, `chat/links/*`, `chat/media/ImageGallery*` ← rows 48–51, 54, 56; the existing `inline-visual-*` and `LinkPeekCard` credits (D5) fold into these |
| 1d | `chat/viewport/**` ← rows 114–118, 120, 121; the 02cecc98 entry for `transcript-find.ts` moves here with the new commit |
| 1e | `dialogs/prompt/*` ← rows 74, 78, 79 |
| 1f | `composer/*` chrome and `chat/SelectionQuote*` ← rows 5, 15, 25, 26, 31, 32, 87, 111; `composer/pasted-links.ts` stays under 02cecc98 unless re-ported |
| 1g | `composer/editor/**` ← row 29 (only if D2 (a)); Tiptap and ProseMirror are npm dependencies and land in section 3 automatically |
| 2a–2f | each ported component ← its rows; glue rows add nothing (nothing is copied) |
| 3+ | C3–C5 ports ← rows 82, 131, 46, 132, 143; Rust code written for Momo is not an adaptation unless it translates an Orca file, which is then listed with its `.rs` path, as `git/sparse.rs` is today |

Rules for every wave: the commit pinned above, unless a wave re-reads Orca at a newer commit (then its entries name that
commit and the plan says why); regenerate `THIRD_PARTY_NOTICES.txt` in the same commit; no Orca file enters Momo without
its entry. No other third-party notice is needed while D3's exclusions hold (Shiki themes, TextMate grammars, radix-ui,
sonner, Nerd Font symbols stay out); if a wave takes any of them, it adds that package's or asset's own notice (VS Code
and GitHub Primer themes are MIT, grammars carry their own licenses such as `nim-LICENSE.txt`).

## 6. Before screenshots

Taken on the dev harness (`vite.harness.config.ts`, the fixture transport) in headless Chromium, 1440 × 900 at 2×, dark and
light, the same way `e2e/chat-wave-c-captures.e2e.ts` does; no app or browser window opened. The script and the shots stay
outside the repository (the worker's report lists them). States: a normal exchange with tool rows and an expanded edit
diff (`?card=pass`), an approval card and a question card (`extension-ui:request` pushed through `window.__harness`), an
inline visual (`?chatwave=visual`), the composer with the `/` and `@` pickers and the model picker open, and Find in the
transcript.
