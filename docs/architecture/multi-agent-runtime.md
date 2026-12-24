# Momo Rust-first multi-agent runtime

This is the runtime shipped in **v0.18.30**. The [original staged proposal and comparison](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/architecture/multi-agent-runtime.md) predate the crate split and live session wiring. Its checklist and research checkout paths are historical.

## 1. From a window to a turn

1. The renderer uses [the shared API](../../src/shared/omp-api.ts). Local calls cross the [Tauri preload](../../src/preload/tauri.ts) and [shell router](../../native/momo/crates/tauri-shell/src/ipc_router.rs). A paired viewer reaches the [web router](../../native/momo/crates/remote/src/web/router.rs) over WebSocket. The host validates the channel and caller before dispatch.
2. [Core IPC](../../native/momo/crates/core/src/ipc/) and the [desktop pool](../../native/momo/crates/core/src/pool/) own tab state, live holders, shared views, device routing and persistence. A second viewer can attach to the same running conversation.
3. A [session lane](../../native/momo/crates/agentctl/src/sidecar/lane.rs) owns launch, command delivery and lifecycle. The [adapter path](../../native/momo/crates/agentctl/src/sidecar/agent_lane.rs) opens provider CLIs and Direct API sessions, folds events into chat state and tracks pending approvals. Stock sessions use the lane's RPC and [GUI bridge](../../resources/gui-bridge/). A registered adapter alone does not describe the transport a tab uses.
4. [AgentAdapter](../../native/momo/crates/agent/src/agent/adapter.rs) defines discovery, start, turn delivery, interruption, approvals, hibernation, resume and stop. A tagged event carries the generation captured when its turn was dispatched. Keep this association across asynchronous work so late output cannot settle another turn.

See [native process ownership](../rust-node-removal.md) for packaging boundaries and [WSL session hosting](../design/wsl-session-host.md) for the Windows guest path.

## 2. Discovery, accounts and orchestration

The [shared schema](../../src/shared/agent-backends.ts) mirrors [Rust wire types](../../native/momo/crates/agent/src/agent/types.rs). The [channel constants](../../src/shared/agent-backend-channels.ts) keep validation code out of the startup path. The [backend service](../../native/momo/crates/agent/src/agent/service.rs) exposes listing, detection, resolution and health checks. Detecting a binary or a credential never registers a user's account.

- **New sessions.** [Default selection](../../native/momo/crates/agent/src/agent/default_backend.rs) returns no backend with zero enabled accounts. Otherwise it prefers the enabled default coordinator's backend, then a saved backend with an enabled account, then the first enabled account's backend.
- **Adapter lookup.** The [registry](../../native/momo/crates/agent/src/agent/registry.rs) can resolve a preferred ID or family against required capabilities and installation status. A strict request disables fallback. Inspect the skipped candidates when diagnosing a resolution failure. The registry's preference order serves that query only.
- **Delegation.** [OrchestrationConfig](../../native/momo/crates/agent/src/accounts/types.rs) holds account/model references for coordinator, worker, review, fast helper, design and image generation. A role's primary and alternates form its selection pool. Failure routing has separate chains. [Account rotation](../../native/momo/crates/agent/src/accounts/rotation.rs) stays enabled and follows the quota or drain strategy.
- **Switches.** [Pool selection](../../native/momo/crates/core/src/pool/selection.rs) reserves the live entry while changing its account or backend. A replacement must attach before the lane acknowledges success. A saved handle has to match the backend and account. Preserve the previous conversation when changing the active binding.

## 3. Backend capability matrix

These are the baseline declarations in `AgentCapabilities`. Read the live adapter's capabilities and approval policy for the selected transport. A provider or a specific model may support a narrower set.

| Runtime | Execution and transport | Mid-turn steering baseline | Conversation identity |
| --- | --- | --- | --- |
| Claude Code | [Claude CLI](../../native/momo/crates/agent/src/agent/backends/claude_cli.rs) with stream JSON | Yes | CLI session ID |
| Codex | [Codex CLI](../../native/momo/crates/agent/src/agent/backends/codex_cli.rs) with app-server or JSON execution | Yes, transport dependent | Thread ID |
| Antigravity | [Antigravity CLI](../../native/momo/crates/agent/src/agent/backends/antigravity.rs) with ACP or stream parser | No | Provider conversation handle |
| OMP | [Stock RPC contract](../../native/momo/crates/agent/src/agent/omp_contract.rs) and GUI bridge | Yes | Stock session file or a registered WSL reference |
| Direct API | [Rust HTTP and SSE client](../../native/momo/crates/agent/src/agent/backends/direct_api.rs) and [tool loop](../../native/momo/crates/agent/src/agent/backends/direct_api/toolset.rs) | Yes | Local journal with a `direct:` resume ID |

All five rows declare streaming text and thinking, structured calls, approvals, interruption, resume, idle hibernation and MCP support. Direct API owns its tool loop and needs no agent executable. Its provider IDs are `anthropic`, `open_ai`, `google`, `open_router` and `open_ai_compatible`. The `generic_pty` wire value and fallback position are reserved. The default registry installs no generic PTY adapter.

### Context use and compaction

Three figures are easy to confuse. *Occupancy* is what one model call held (`TokenUsage.context_tokens`), the only one the context ring shows. *Billing* adds up every call, each of which resends the conversation. The *point* is the occupancy at which the backend compacts by itself (`TokenUsage.compact_at`, `0` when it does not). [ContextReading](../../native/momo/crates/agent/src/agent/journal.rs) keeps occupancy, window and point in the journal, so a reopened tab says the same.

| Runtime | Compacts by itself | Point shown | On request | After a compaction |
| --- | --- | --- | --- | --- |
| Claude Code | Yes | Its own answer to `get_context_usage` (`detail: summary`, 2.1.358 or later, no API call) | `/compact` with the focus, in a process of its own | `post_tokens` plus its measured instructions and tools, until the next call |
| Codex | Yes | Config limit within 90 % of the window (`config/read`, app-server only) | `thread/compact/start`, app-server only. It takes no focus, so the words after `/compact` are not passed on | Codex's own estimate, until the next call |
| Antigravity | Yes, without saying so | None: agy names none | No | The next measurement. A drop below 60 % counts as a compaction |
| OMP | Yes, stock's | Stock's resolver | Stock's RPC | Stock's |
| Direct API | Yes, [Momo's](../../native/momo/crates/agent/src/agent/backends/direct_api/compaction.rs) | The point it runs at | The same pipeline, with the focus | Momo's estimate, until the next call |

- **Let a backend compact its own context.** Momo never summarizes a CLI's conversation for it. It shows the backend's point, passes the person's request on and keeps what the backend cannot know. After any compaction the lane sends the memory notes and a bot's digest again (`context_compacted`).
- **Direct API shortens only what a request carries.** The journal and transcript keep everything. Nothing changes below the point, since each change costs the provider's prompt cache once. Past it, old tool output is cut to its edges, all at once. If that frees too little, the model writes a structured summary that reuses the cached prefix. The latest 20k tokens or so stay as they are. The person's older messages ride beside the summary up to 10k tokens or a tenth of the point, whichever is less, newest first, each cut to its edges past 4 KiB except the one still being worked on. The files a finished write or edit changed are listed. Only a summary its provider ended as complete, without a tool call, is used, and one no smaller than what it replaces is not. Otherwise the conversation's own digest stands in and the call stays billed.
- **A request never asks for more than the window holds.** The point leaves room for the answer, at most half the window, and the output limit sent is never more than that. It shrinks to what the window has left by the estimate, but not under 1,024 tokens, since the estimate may be off. A request refused as too large is shortened and sent again at most twice, by leaving out old pictures or compacting. The latest message keeps its pictures, and older ones go even where a summary carries them. When that message alone does not fit, the turn ends with `input_too_large`, which says to shorten it.
- **A compaction is kept whole or not at all.** Working out the shorter context can be stopped. Once its journal write starts it runs to its end, and the memory view and the events follow only a write that succeeded. A window learned from a provider's refusal is kept with it, and forgotten there once the provider takes more.
- **A usage says what it covers** (`TokenUsage.scope`): one `request`, a whole `turn`, or a `subagent`, which is billed and never read as the conversation's occupancy or last request.
- **The logic is Rust.** Measuring, the point, trimming, the summary and the recovery live in `momo-agent`, and the lane in `momo-agentctl` reads `/compact` from any sender. The page formats the figures and asks for a compaction. For OMP the bridge asks stock's own resolver inside omp's process, and Momo keeps no copy of it.
- **A compaction the person asks for is a turn of its own** ([compact.rs](../../native/momo/crates/agentctl/src/sidecar/agent_lane/compact.rs)) that leaves no message. What is sent meanwhile waits in the queue, a new conversation is refused as `busy` and Stop ends it. Its command waits 17 minutes, longer than the 15 a compacting Claude Code may stay silent. One that outlives the wait still ends for every open chat.

## 4. Tools, workers and bots

- The [desktop tool catalog](../../native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json) describes the control surface. Use `momo_find` for discovery. Keep GUI tools such as [A2UI](../design/a2ui.md) available independently of optional session-control tools.
- [MCP projection](../../native/momo/crates/agent/src/agent/user_mcp.rs) uses host-owned configuration. Project entries shadow user entries, `momo` is reserved, and bot access follows the host's live grant. A missing allowlist and an empty list have different meanings. Secrets stay on the host and tokens are bound to their URL. Manage servers through Momo Settings, `momo_app` extension actions or the Momo CLI. The [memory MCP service](../../native/momo/crates/core/src/mcp_hub/) is a separate authenticated loopback service.
- [Skills Hub and momo_skill](../../native/momo/crates/agentctl/src/agentctl/service/work/skills/) share files and revision history. Momo selects project, global or bot scope. Provider discovery cannot choose a write destination.
- [Session opening](../../native/momo/crates/agentctl/src/agentctl/service/sessions/open.rs) and the [host queue](../../native/momo/crates/agentctl/src/agentctl/service/sessions/queue.rs) apply the execution host's [resource budget](../../native/momo/crates/agentctl/src/agentctl/resources.rs). Queued calls advance automatically across bots and independent chats as resources become available. Restoring a queued request must recheck authority.
- [Bot Home](../../native/momo/crates/agentctl/src/agentctl/service/work/bot_home.rs) keeps the owning host's conversation identity. [Item history](../../native/momo/crates/agentctl/src/agentctl/journal/items.rs) persists in SQLite. Use the immutable item ID and generation for a claim and the dispatch ID for progress, a blocker or a question. A worker's final verdict reaches its opener automatically. See [bot identity](../design/bot-runtime-identity.md) and [confirmation cards](../design/bot-confirmation-cards.md).

## 5. Persistence and verification

Follow the [journal](../../native/momo/crates/agent/src/agent/journal.rs), [pool persistence](../../native/momo/crates/core/src/pool/persist.rs) and [resume state machine](../../native/momo/crates/agent/src/resume/) together. A CLI's provisional ID can become a provider-issued handle. Reuse its tab on the owning device, preserve strip order and keep a hidden tab hidden. Restoring a view must respect [deletion tombstones](../../native/momo/crates/agentctl/src/sessions/deleted.rs). A never-written prompt has separate recovery semantics.

Check wire changes against [shared contract tests](../../src/shared/agent-backends.test.ts) and the Rust registry and adapter tests. For launch, switch, recovery or worker changes, exercise the [lane tests](../../native/momo/crates/agentctl/src/sidecar/tests.rs), [pool tests](../../native/momo/crates/core/src/pool/tests.rs) and [worker dispatch tests](../../native/momo/crates/agentctl/src/agentctl/service/work/tests/dispatch_queue.rs) on the relevant runners.
