# Momo Rust-First Multi-Agent Runtime Architecture

> **Status**: Stage 1 + Stage 2A/2B/2C + Stage 3A isolated completeness (`orca/rust-multi-agent-s1`)
> **Scope**: `native/momo/crates/agent/src/agent/`, `src/shared/agent-backends.ts`, `src/renderer/components/agent-backends/`
> **Related tracks**: `#12` (`sidecar::lane`, `memory`, `pool`, `procs`), `#11` (`hub`, `owner`), `#9` (`tools/setup`, `tauri-shell/src/ipc_router`), `#10`/`#76` (UI)

## 1. Purpose

Momo (`momo-core`) was originally built around a single execution engine: spawning stock `omp --mode rpc-ui -e resources/gui-bridge/index.ts` over stdio and coordinating live session state over the gui-bridge socket.

This architecture introduces an **agent-neutral Rust runtime boundary** (`crates/agent/src/agent/`) so three first-class execution backend families run behind one normalized event stream, one session lifecycle, and one capability-negotiated registry:

1. **Provider CLI** — external vendor agent CLIs managed directly from Rust over `tokio::process` pipes (no Node SDK wrapper):
   - **Claude Code** (`claude --print --input-format stream-json --output-format stream-json --verbose --include-partial-messages`, session continuity via `--resume <session_id>`)
   - **Codex CLI** (`codex app-server` JSON-RPC 2.0 over NDJSON and `codex exec --json` JSONL)
   - **Antigravity** (`agy --output-format stream-json --input-format stream-json -p=`, one print-mode run per turn, conversation continuity via `--resume <conversation_id>`)
   - **Generic PTY** (universal fallback for arbitrary terminal-first CLIs)
2. **OMP** — existing stock `omp` refactored behind `AgentAdapter` as an **optional adapter** rather than a hard core dependency, preserving full `gui-bridge` fidelity when `omp` is chosen while allowing Momo to boot and run without `omp` installed.
3. **Direct LLM API** — native Rust HTTP/1.1 + TLS streaming built on the core's existing `crates/base/src/http.rs` stack (`hyper` + `tokio-rustls` + `rustls-platform-verifier`), speaking:
   - **Anthropic Messages API** (`/v1/messages`, SSE)
   - **OpenAI Responses API** (`/v1/responses`, SSE)
   - **OpenRouter** (`/api/v1/chat/completions`, SSE)
   - **OpenAI-compatible endpoints** (local Ollama / vLLM / LiteLLM / enterprise gateways)
   - Paired with a lightweight built-in Rust tool execution loop (file read/write/edit, shell exec, MCP tool dispatch, approval gating) requiring **zero external CLI**.

---

## 2. Three-Stage Migration Plan

The migration follows the repo's strangler discipline: Stage 1 lands completely isolated with zero file overlap against active branches, Stage 2 wires the core orchestrators onto `agent::AgentAdapter` behind a dual-path seam, and Stage 3 ships the concrete Provider CLI and Direct API adapters and removes the hard `omp` boot requirement.

```mermaid
flowchart TD
    subgraph S1["Stage 1: Isolated Rust Contract (this branch)"]
        Types["agent::types\nBackendKind, SessionSpec, AgentEvent"]
        Trait["agent::adapter\nAgentAdapter, AgentSession"]
        Reg["agent::registry\nAdapterRegistry & fallback rules"]
        Parsers["agent::parsers\nclaude_stream, codex_stream, direct_sse"]
        Contract["agent::omp_contract\nsidecar::frames -> AgentEvent mapping"]
    end

    subgraph S2["Stage 2: Core Orchestrator Wiring"]
        Lane["sidecar::Lane\nholds Box<dyn AgentSession> / OmpAdapter"]
        Pool["pool & Session Lifecycle\nBackendId + opaque ResumeHandle per tab"]
        Bots["agentctl Bots\nper-bot BackendSelection + neutral turn dispatch"]
        Mem["memory::idle Hibernation\ncapability-driven hibernate() & resume()"]
    end

    subgraph S3["Stage 3: Concrete Backends & Setup Decoupling"]
        Cli["Provider CLI Adapters\nClaudeCliAdapter, CodexCliAdapter, Agy, Pty"]
        Direct["DirectApiAdapter\nhttp.rs SSE client + Rust tool loop"]
        Setup["tools::setup\nmulti-backend discovery, omp optional"]
    end

    S1 --> S2 --> S3
```

### Stage 1 — Isolated Contract, Registry & Parsers (`orca/rust-multi-agent-s1`)

- **Owned files**: `native/momo/crates/agent/src/agent/*`, a single `pub mod agent;` declaration in `crates/core/src/lib.rs`, and this document.
- **Zero Cargo.lock delta**: Uses only existing `momo-core` workspace dependencies (`serde`, `serde_json`, `tokio`). Object-safe async traits use `Pin<Box<dyn Future<Output = T> + Send + 'a>>` (`BoxFuture`) instead of adding `async-trait`.
- **Deliverables**:
  - Normalized types (`types.rs`): `BackendKind`, `ProviderCliKind`, `DirectApiProvider`, `BackendId`, `AgentCapabilities`, `CapabilityRequirements`, `SessionSpec`, `ResumeHandle`, `AgentEvent`, `AgentError`, and discovery records.
  - Dyn-compatible `AgentAdapter` trait + `AgentSession` handle (`adapter.rs`).
  - `AdapterRegistry` with deterministic backend resolution, user-install-first discovery precedence, and capability fallback rules (`registry.rs`).
  - Pure-Rust, unit-tested streaming parsers (`parsers/claude_stream.rs`, `parsers/codex_stream.rs`, `parsers/direct_sse.rs`).
  - Executable OMP frame translation contract (`omp_contract.rs`) mapping stock `sidecar::frames` JSON payloads to `AgentEvent` and classifying OMP-only passthrough frames.

### Stage 2A / 2B / 2C — Isolated Core Completeness (`orca/rust-multi-agent-s1`)

Still strictly isolated inside `native/momo/crates/agent/src/agent/*` (zero overlap with `#12`, `#11`, `#9`, or `Cargo.lock`):

- **Stage 2A (Concrete Backends & Discovery)**: `backends/detect.rs`, `backends/claude_cli.rs` (`ClaudeCliAdapter`), `backends/codex_cli.rs` (`CodexCliAdapter` for `exec --json` and `app-server`), and `backends/direct_api.rs` (`DirectApiAdapter` over `hyper` + `tokio-rustls`).
- **Stage 2B (Direct API Local Tool Loop)**: `tools/local_executor.rs` (`LocalToolExecutor` with workspace-confined `read_file`, `write_file`, `list_dir`, `run_command`) closing the bounded multi-round tool loop in `DirectApiAdapter`.
- **Stage 2C (Antigravity CLI, Direct API Journal & Backend Service)**:
  - `backends/antigravity.rs`: `AntigravityCliAdapter` (`agy` stream-json parser, approval-mode flags with a per-mode minimum agy version checked at session start, process lifecycle, cancellation, hibernate/resume) registered in `AdapterRegistry::with_default_backends*` (8 default backends).
  - `journal.rs`: atomic JSONL `JournalStore` (`direct:<journal_id>`) persisting conversation messages, tool calls/results, token usage, and metadata with crash-safe corrupt-tail recovery and round-trip `DirectApiAdapter::resume`.
  - `service.rs`: self-contained `AgentBackendService` exposing JSON-serializable `list_backends()`, `detect_backends()`, `resolve_backend(request)`, and secret-redacted `health_check(backend_id)` models ready for direct `Route::Core` and UI wiring.

### Stage 3A — Isolated Shared Contract & Renderer UI (`orca/rust-multi-agent-s1`)

Still strictly isolated with zero edits to `ipc.ts`, `ipc-policy.ts`, `Composer.tsx`, `sidecar/`, `pool/`, or `tools/setup/`:

- **Shared contract (`src/shared/agent-backends.ts`)**: Lean `zod/mini` schemas mirroring the exact Rust serde JSON wire representation of `agent/{types,service,registry}.rs` (including adjacent-tagged `BackendId`, snake-cased `DirectApiProvider` wire values, flattened `SkippedBackendReport`, `ListBackendsResponse`, `DetectBackendsResponse`, `ResolveBackendRequest`/`Response`, `HealthCheckResponse`, and `AgentError`), plus capability negotiation helpers, tier grouping, and client-side defensive secret redaction.
- **Renderer components (`src/renderer/components/agent-backends/`)**:
  - `AgentBackendsPanel.tsx`: Settings panel for all 3 backend tiers (**Provider CLI**, **OMP (Optional Adapter)**, **Direct LLM API**) with live availability/version/auth readiness badges, capability pills & filters, re-detect, per-backend health checks, and default backend selection.
  - `AgentBackendSelector.tsx`: Compact composer/session pill + `Popover` listbox switcher displaying active backend state, fallback reasons and skipped candidates, required-capability gating, and accessible keyboard navigation.
  - Pure injectable props/callbacks and bilingual en/ko (`ko-glossary` / 해요체) copy, ready for 1-line IPC wiring in Stage 3B once `#9`/`#12` land.

### Stage 2 — Decoupling Core Orchestrators onto `agent::AgentAdapter`

Once active branches `#12` (`sidecar/lane`, `memory`, `pool`, `procs`), `#11` (`hub`, `owner`), and `#9` (`tools/setup`, `tauri-shell/ipc_router`) land on `dev`:

1. **`sidecar::Lane` (`crates/agentctl/src/sidecar/lane.rs`)**
   - Extract the OMP-specific process spawn, `frames::Decoder`, `bridge::Bridge`, and `stream::Stream` slimmer into `agent::omp::OmpAdapter` implementing `AgentAdapter`.
   - Update `Lane` so a tab's active runtime is a backend-neutral `AgentSession` (with an optional `OmpBridgeChannel` escape hatch only when `session.kind() == BackendKind::Omp` for OMP-exclusive GUI commands like `/copy` targets, model-role catalog, and `gui-bridge` extensions).
   - Pump `AgentSession::take_events()` on the lane loop: emit normalized `agent.event` frames to `sidecar::tap` subscribers, remote link encoders, and the IPC bridge, while translating `OmpAdapter` outbound frames through `omp_contract::translate_omp_frame` so legacy renderer consumers keep working during cutover.
2. **`pool` & Session Lifecycle (`crates/core/src/pool/*`, `src/main/sidecar-pool.ts`, `src/main/sidecar-factory.ts`)**
   - Replace OMP-only `resume_session_path: Option<String>` in tab state and persistence with `ResumeHandle { backend, native_id, cwd, checkpoint_cursor, metadata }`.
   - The tab status (`IpcTabInfo.resumeHandle`) carries the handle the core holds; a closed tab's entry keeps it with `backend`, and Reopen Closed Tab passes both back through `tabs.spawn` → `acquire` like a layout restore, so a non-OMP session (an Antigravity tab known only by its `momo-pending-<hex>` journal id included) reopens on its own backend, never on omp. Main (`spawnTabForWindow`, `localCliResume`) opens such a tab only when the handle's backend and id match the payload's non-OMP `backend` and `sessionPath`, an id that is no path: it skips the stock session index (whose `sessions.list_directory` refuses a conversation id), keeps the ownership check, and opens in the handle's `cwd` or refuses `folder-missing`. Anything else, an OMP or omitted backend included, is looked up as a stock file as before.
   - Generalize session ownership claims (`pool::claims`) so non-file-backed handles (`claude:<uuid>`, `codex:<thread_id>`, `direct:<journal_id>`) participate in the same single-owner fence as OMP JSONL files.
   - Map `SessionLifecycleState` cleanly to the UI's existing `SidecarStatus` surface via `omp_contract::map_sidecar_status` (and its inverse) so the renderer experiences zero regressions while migrating.
3. **Bots (`crates/agentctl/src/agentctl/journal/bots.rs`, `service/work/bots.rs`, `src/main/bots.ts`)**
   - Extend `BotRecord` with an optional `backend: Option<BackendId>` (defaulting to `None` -> registry default / `Omp` for backward compatibility with existing `bots.json`).
   - Route bot kickoffs, scheduled `look_around` runs, and peer mail wakeups through `AgentAdapter::start` / `send_turn` / `steer` instead of constructing OMP-specific CLI launch flags (`omp_launch`) and relying exclusively on `gui-bridge`'s `agent_control.bot` RPC.
   - Preserve bot folder isolation (`cwd = bot.folder`), approval policy (`BotRecord.chat_approval` -> `SessionSpec.approval_mode`), and quiet notification rules uniformly across all backends.
4. **Idle Hibernation (`crates/agent/src/memory/idle.rs`, `src/main/memory-watch.ts`, `src/main/idle-release.ts`)**
   - Today `memory::idle::WatchProcesses` identifies quiet tabs via OS process trees (assuming a Windows `omp.exe -> bun.exe` launcher shape) and releases them via `sidecar.sleep`.
   - Under `AgentAdapter`:
     - Each live `AgentSession` exposes `pid() -> Option<u32>` and `capabilities().idle_hibernation`.
     - Process-backed backends (`Omp`, `ClaudeCode`, `Codex`) register their root PID with `memory::idle` using backend-agnostic subtree accounting (any quiet process tree with no non-console active tool descendants, not hard-coded to `omp.exe`).
     - Releasing an idle tab calls `adapter.hibernate(&mut session)`, which flushes any pending state, persists the returned `ResumeHandle` on the tab record, and cleanly terminates the child process tree.
     - `DirectApi` sessions carry `pid() == None` (zero OS child process footprint); `hibernate()` flushes the local conversation journal and drops in-memory buffers immediately, making them virtually free when idle.
     - Waking a hibernated tab calls `adapter.resume(handle, spec)` transparently on the next user prompt or focus event.

### Stage 3 — Concrete Backends, Direct API Tool Loop & Setup Decoupling

1. **Provider CLI Adapters** (`crates/agent/src/agent/providers/`):
   - `ClaudeCliAdapter`: Spawns user-installed `claude` with `--print --input-format stream-json --output-format stream-json --verbose --include-partial-messages` (+ `--resume <native_id>` on resume, `--mcp-config <temp_json>` for `mcp_hub`), feeds stdout lines into `parsers::claude_stream::ClaudeStreamParser`, and writes NDJSON user envelopes & `control_response` approval replies to stdin.
   - `CodexCliAdapter`: the tab's approval mode picks the transport, because `codex exec` can never ask a person (its recorded policy is always `never`). **Ask** runs on `codex app-server`: `thread/start` and `thread/resume` both carry `approvalPolicy: "untrusted"`, `approvalsReviewer: "user"`, `sandbox: "workspace-write"` and `config.sandbox_workspace_write` = `{exclude_tmpdir_env_var: true, exclude_slash_tmp: true, network_access: false}` (`WORKSPACE_LIMITS`). Measured on 0.172.0: `untrusted` asks before every shell command (even `ls`), every patch and every temp-folder write, and runs each only once approved; `on-request` ran workspace writes, patches and `$TMPDIR`/`/tmp` writes with no request, and `on-request` + `read-only` neither asked for nor ran an ordinary write. The adapter reads the whole sandbox back (`sandbox_fit`: type, writable roots, network, both temp exclusions) and refuses the tab when the policy, the reviewer or the sandbox is wider than asked. Each of the five approval requests of 0.172.0 (`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, `item/permissions/requestApproval`, the v1 `execCommandApproval`, `applyPatchApproval`) is held until the person answers; every other server request (`item/tool/requestUserInput`, `mcpServer/elicitation/request`, `item/tool/call`, `account/chatgptAuthTokens/refresh`, `attestation/generate`) is refused at once. **AutoApprove** is `codex exec --sandbox workspace-write -c sandbox_workspace_write.exclude_tmpdir_env_var=true -c sandbox_workspace_write.exclude_slash_tmp=true -c sandbox_workspace_write.network_access=false [resume] --json …` (runs inside the project folder without asking; the temp folders, everything else and network are refused), **ReadOnly** `codex exec --sandbox read-only [resume] --json …`, **FullAccess** `codex exec [resume] --json … --dangerously-bypass-approvals-and-sandbox`; `--sandbox` sits on the parent `exec`, the only place `exec resume` accepts it. Every turn and resume states its mode, so a thread never keeps the mode it ran in before. A CLI that rejects the arguments (status 2 with a parser `error:`) is reported with its version (`codex --version`, read at start) and the versions Momo was verified with (`CODEX_VERIFIED_VERSIONS`: 0.171.0-alpha.13.2 and 0.172.0). Lines go through `parsers::codex_stream::CodexStreamParser`.
   - Codex on Windows (0.172.0, measured on windows-latest and a Windows 11 desktop) runs `workspace-write` as `readOnly` while Codex's own Windows sandbox is not set up (`windowsSandbox/readiness`: `notConfigured`), with no warning. AutoApprove checks the effective policy on start, cold resume and mode change with an ephemeral `thread/start` under `never` / `workspace-write` (no model call or rollout). For `readOnly` plus `notConfigured` on Windows, it retries with `windows.sandbox = "unelevated"` and verifies the same workspace limits. Only a successful retry applies that override to this session's AutoApprove execs and app-server threads. It leaves the user's configuration and other modes alone. A policy that still fails verification stops the launch. Ask keeps running there and shows a notice: every change, also inside the project folder, is blocked unless Codex asks and the person approves. Codex lists no `decline` and, on 0.172.0, no `acceptForSession` in a command request's `availableDecisions` (macOS and Windows); a decline is sent anyway and Codex honours it, and "for this session" is sent as a one-time `accept` when the request does not offer the session form. Proven by effect (a file written inside and outside the project, every mode, new thread and cold resume of a FullAccess thread) by the ignored `real_codex_*` tests of `codex_cli.rs` against a loopback model, on macOS and Windows runners.
   - Approvals are backend-neutral in the lane: an adapter whose `answers_approvals()` is true emits `ApprovalRequested { request_id }` and holds the action; `sidecar/agent_lane.rs` shows it as stock's approval `select` (the card omp's own tool approvals use, so the pool routes it to every window and paired device), maps the `extension_ui_response` back to an `ApprovalDecision` and calls `respond_approval` under the original id. The card offers "for this session" only when the backend offers it for that request (`offers_session_approval`; Codex 0.172.0's command requests list no `acceptForSession`). Stop declines what the turn holds and interrupts the turn by its id (`turn/interrupt` without `turnId` is refused with -32600). A new Codex thread becomes a resume target only once its first turn starts (a thread without a turn has no rollout, and `thread/resume` answers "no rollout found"); a tab that sleeps before its first message sleeps by stopping and wakes into a new thread. When the decision can no longer reach the backend (the turn ends, the tab stops, restarts, sleeps or the app quits, a request of a superseded turn) the lane closes the card and declines the action; the Codex adapter also declines whatever it still holds when its session stops or hibernates. An adapter that answers `false` (the backend decided already) is shown as a notice.
   - The transcript bridge (`AgentTranscriptBridge` in `sidecar/agent_lane.rs`) sends a non-omp turn in stock omp's shape, because the renderer builds the running turn's work card from it (the owner's report, 4 Dec 2026: the card was gone while a CLI tab worked): the prompt, then one assistant message per model step (thinking, text, the calls it makes; a later timestamp each), ended before its calls run; each call's `tool_execution_start`/`_update`/`_end` and a `toolResult` message; one `agent_end` committing them in that order. A backend that announces a call before its arguments stream (Claude Code's `tool_use` block, a direct API) streams it as `toolcall_delta` and runs it when it reports the call again whole (`ClaudeStreamParser` on the CLI's `assistant` message, the direct API adapter right before it executes); Codex and Antigravity report a call as it runs. A step's calls start one at a time, each when its backend runs it (the direct API runs a response's calls in order): the step's `message_end` never starts the calls after the one running. Each ended step and tool result goes into the lane's transcript as it ends, as stock appends to its session, so `get_transcript_page` serves a window that opens the tab mid-turn (another window, a paired device, a return to the tab) the steps so far and the call running now, and `get_state.runningToolCallIds` names the calls running (a step's later calls without a result read as waiting, also past a prompt sent while they run, and while the window's read races the turn's live events, which keep the calls they reached); `agent_end` commits the same entries in the transcript's order (a prompt sent mid-turn sits where it came). A turn stopped or failed after its calls and before the model's next step ends with an empty assistant step of its own (`aborted` with stock's "Request was aborted", or `error` with the turn's last error, else a generic one: a direct API reply its provider's content filter stopped reports that), never by rewriting the step whose calls succeeded; the transcript then reads its card as interrupted or failed. Pinned by `sidecar/tests/agent_live_work.rs` (each backend's wire lines through its parser and the bridge) and `ChatStream.live-work.test.tsx`, which replays the bridge's frames (`sidecar/tests/agent-live-work*.json`).
   - `AntigravityCliAdapter` & `GenericPtyAdapter`: `agy` print mode (`stream-json` in and out, one process per turn) and PTY-backed fallback for unmodeled CLIs.
2. **Direct LLM API Adapter** (`crates/agent/src/agent/direct/`):
   - Extends `crates/base/src/http.rs` with a streaming response body path (`hyper::body::Incoming` chunk iterator) reusing the core's existing TLS (`rustls-platform-verifier` + `NODE_EXTRA_CA_CERTS`) and proxy resolution (`crates/base/src/proxy.rs`).
   - Feeds HTTP response chunks directly into `parsers::direct_sse::DirectSseParser`.
   - Runs a bounded, cancellation-safe Rust agent loop: model stream -> `ToolCallStarted`/`ToolCallDelta` -> optional `ApprovalRequested` wait -> local tool execution (workspace fs, bounded shell via `run.rs`, loopback `mcp_hub` HTTP calls) -> `ToolCallFinished` -> next model turn until `TurnFinished`.
   - Persists turns to an append-only local JSONL journal under `<userData>/sessions/direct/` so `ResumeHandle` and idle hibernation work identically to CLI sessions.
3. **Setup & Onboarding Decoupling (`crates/core/src/tools/setup/*`)**:
   - Replace the single-backend `omp` readiness gate with `AdapterRegistry::detect_all()`.
   - A machine with any installed Provider CLI **or** a configured Direct API key boots straight into a ready composer; `omp` becomes an opt-in installable backend rather than a prerequisite.

---

## 3. Backend Capability Matrix

| Capability | Provider CLI: Claude Code (`stream-json`) | Provider CLI: Codex (`app-server` / `exec --json`) | Provider CLI: Antigravity (`agy -p=` stream-json) | Provider CLI: Generic PTY | OMP (`omp --mode rpc-ui`) | Direct LLM API (Anthropic / OpenAI / OpenRouter / Compat) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Streaming text deltas** | Yes (`stream_event` `text_delta` w/ `--include-partial-messages`) | Yes (`item/agentMessage/delta` in `app-server`; `item.updated` in `exec`) | Yes (`step_update` `agent_response` `text_delta`) | Partial (raw VT-stripped text chunks) | Yes (`message_update` `text_delta`, slimmed by `sidecar::stream`) | Yes (native SSE: `text_delta`, `output_text.delta`, `choices[].delta.content`) |
| **Streaming thinking deltas** | Yes (`thinking_delta`) | Yes (`item/reasoning/textDelta` & `summaryTextDelta`) | Yes (provider-dependent) | No | Yes (`message_update` `thinking_delta`) | Yes (Anthropic `thinking_delta`, OpenAI `reasoning_*`, OpenRouter `reasoning_content`) |
| **Structured tool calls** | Yes (`tool_use` / `input_json_delta` / `tool_result`) | Yes (`commandExecution`, `fileChange`, `mcpToolCall`, `webSearch`) | Yes (`step_update` `step_type: tool`, call id `<conversation_id>:<step_index>`) | No (opaque terminal output) | Yes (`tool_execution_start` / `update` / `end`, `host_tool_call`) | Yes (built-in Rust tool loop + SSE tool argument deltas) |
| **Approvals & prompts** | Yes (`control_request` `can_use_tool` over stdio) | Yes for Ask (`app-server` approval requests on the approval card); `exec` modes never ask (sandbox flags) | No: print mode cannot ask, and Momo does not drive `agy acp` (the only agy channel that forwards permission requests). Ask and Read only run under agy's strict tool permission, so agy denies every action that needs approval (workspace reads included) and Momo shows the denied actions; the session's first turn tells the user that Antigravity can answer but cannot read or change files there; Momo writes the user's message to agy only after its `init` reports `permission_mode: strict`, and a run that reports another policy or none is stopped without it | No (inline terminal prompt only) | Yes (`extension_ui_request`: `confirm`, `select`, `ask`, `form`, `input`) | Yes (native pre-execution gate in Rust tool loop) |
| **Mid-turn steer** | Yes (queued user envelope on stdin; cut-off step awareness) | Yes (`app-server` turn steer; No in `exec --json`) | Yes (ACP cancel/steer) | Limited (stdin write) | Yes (stock `steer` & `follow_up` lanes + `held_queue`) | Yes (inject user steering message at next tool-loop boundary) |
| **Interrupt / Stop** | Yes (`control_request` interrupt + process signal fallback) | Yes (`turn/interrupt` RPC or SIGINT) | Yes (process-tree stop) | Yes (Ctrl-C / SIGINT) | Yes (`abort`, `abort_and_restore_queue`, `sidecar::stop`) | Yes (drop `hyper` response stream + cancel active tool future) |
| **Resume IDs** | Yes (`session_id` UUID via `--resume <id>`) | Yes (`threadId` via `thread/resume` or `codex exec resume`) | Yes (`conversation_id` via `--resume <id>`, bound before the turn's end reaches the session; a new tab's conversation is first named `momo-pending-<hex>`, never passed to agy, so its first message is in the journal before agy runs and stays there with a not-sent notice if agy is refused or stopped before receiving it) | No (ephemeral PTY only) | Yes (OMP session JSONL path + leaf entry ID) | Yes (local JSONL journal ID + message cursor) |
| **Idle hibernation** | Yes (persist `session_id`, terminate child, respawn w/ `--resume`) | Yes (persist `threadId`, close `app-server`, reopen w/ `thread/resume`) | Yes (persist `conversation_id`, respawn with `--resume`) | No (killing PTY loses shell state) | Yes (`sidecar.sleep` -> terminate `omp`, respawn on session file) | Yes (zero child process; flush journal & drop memory buffers) |
| **MCP bridge (`mcp_hub`)** | Yes (`--mcp-config` pointing at loopback `mcp_hub`) | Yes (`-c mcp_servers.*` / `app-server` MCP config) | Yes (ACP MCP servers) | No | Yes (native `gui-bridge` + stock MCP extensions) | Yes (Rust tool loop translates `mcp_hub` tools into native tool schemas) |
| **Installed-CLI detection** | `PATH` + login-shell + known install paths (`claude --version`) | `PATH` + login-shell + WSL guest-native filter (`codex --version`) | `PATH` (`agy --version`; per-mode minimum checked at session start: Ask and Read only 1.5.8, Auto approve 1.3.5 or 1.4.4 on Windows, Full access 1.1.15) | Configured command path check | `omp-runtime` package check + `MIN_OMP_VERSION` + Bun floor | Zero CLI needed (detects configured API key / local base URL reachability) |
| **Spawn `PATH`** | Main's login-shell `PATH` (`tools::ipc::spawn_path`, put on the session's `env` by the lane and on the sign-in child by `accounts.addCliStart`) with the CLI's own folder first (`build_tokio_command`): a Finder-launched core inherits launchd's bare `PATH`, under which an npm-installed `codex` (`#!/usr/bin/env node`) exits 127 | same | same | same | Main's own (`ompPathEnv`) | n/a |
| **Speed tiers (Fast / Ultrafast)** | Fast on Opus 4.8 / Opus 5 ids only (Claude Code's own gate), `--fast-mode on\|off`; no Ultrafast | Fast (`priority`) unless the reported tiers omit it, Ultrafast only when reported; `serviceTier` on `thread/start`/`thread/resume`/`turn/start`, `-c service_tier=` for `exec` | None (`agy` has no flag) | None | Stock decides live (`/fast`, bridge `composer.state.fastModeSupported`/`ultrafastSupported`); Rust offers none itself | Anthropic: Fast on the same Claude ids (`speed:"fast"` + `anthropic-beta: fast-mode-2026-02-01`); OpenAI: `service_tier` priority, Ultrafast when reported; OpenRouter: priority for OpenAI/Google upstreams; Compat: reported tiers only; Google: none |
| **Child process footprint** | 1 CLI process (+ tool children) | 1 `app-server` process (shareable) or 1 `exec` process | 1 `agy` process | 1 PTY + shell | 1 Bun/`omp` process + `gui-bridge` socket | **0 child processes** (in-core Rust task; ephemeral tool children only) |

Speed tiers have one owner, `crates/agent/src/agent/speed.rs` (`SpeedMode`, `speed_support`): the agent lane answers
`fastModeSupported`/`ultrafastSupported` in `get_state` from it, refuses `set_fast_mode`/`set_ultrafast_mode` where the
model has no such tier, clamps the chat back to Standard when a model or account switch lands on one without it, and
keeps the chat's tier on its resume handle (`metadata.speed`, saved by the pool like any handle). Orchestration roles keep
theirs on `AccountModelRef.speed`, clamped on save (`accounts::store`), and reach a new lane as `sidecar.open {speed}`
only while it has no handle of its own. Accounts report the tiers per model as `AccountModelDescriptor.speedModes`.

---

## 4. Reference Comparison: `/tmp/orca-src-research` vs. Momo Rust Design

Reviewing Orca's production TypeScript multi-agent implementation in `/tmp/orca-src-research` surfaced key lessons and architectural trade-offs that directly shaped `crates/agent/src/agent/`:

### How `/tmp/orca-src-research` Is Structured

1. **`src/main/claude/` and `src/main/claude/structured/`**
   - `claude-stream-json-connection.ts` lazily imports `@anthropic-ai/claude-agent-sdk` (`query()`), wraps it with a custom process spawner (`createClaudeCodeProcessSpawn`), scrubs inherited `CLAUDE_CONFIG_DIR` and rejected API keys, and tracks physical process exit via a two-tier `root` + `tree` descendant reaper (`createClaudeChildTreeReaper`).
   - `claude/structured/claude-structured-session-adapter.ts` implements `StructuredAgentSessionAdapter` (~380 lines in `src/main/native-chat/agent-session-wire/providers/structured-agent-session-adapter.ts`), orchestrating 30+ helper modules under `structured/{journal,turns,lifecycle,launch,dispatch,permissions,startup}` to map Claude frames into Orca's journal rows, provisional subagent attributions, steer echo holds, rewind forks, and account-home moves.
2. **`src/main/codex-cli/` and `src/main/codex/app-server/`**
   - `codex-cli/command.ts` resolves the user's `codex` binary (skipping Windows-only shims inside WSL guests) before falling back to Orca's managed copy.
   - `codex/app-server/` speaks JSON-RPC 2.0 over bounded-line NDJSON (`codex-app-server-record-dispatch.ts`), distinguishes server requests (`id` + `method`) from notifications (`method` only) and replies (`id` only), handles oversized-frame rejection without wedging waiters, and enumerates 88 notification discriminators (`codex-app-server-notification-schema.ts`).
3. **`src/main/managed-agent-cli/managed-agent-cli-registry.ts`**
   - Centralizes 10 managed CLI runtimes (`claude`, `codex`, `opencode`, `opencode2`, `cursor`, `copilot`, `grok`, `kimi`, `omp`, `antigravity`).
   - Enforces a clear precedence rule: **the user's own installed CLI always wins**; managed copies serve hosts without one and are appended last on `PATH` so they never shadow user binaries.

### How Momo's Rust Trait Design Simplifies and Improves on It

| Dimension | `/tmp/orca-src-research` (TypeScript / Electron) | Momo `crates/agent/src/agent/` (Rust) |
| :--- | :--- | :--- |
| **Protocol transport** | Depends on `@anthropic-ai/claude-agent-sdk` (Node) for Claude and separate TS transports for Codex/ACP/OMP | Pure-Rust NDJSON & SSE parsers (`parsers/*`) over `tokio::process` and `http.rs` — zero Node SDK, zero V8 memory tax |
| **Adapter contract width** | Wide `StructuredAgentSessionAdapter` (~30 optional methods mixing journal identities, rewind forks, account homes, prompt suggestions, and MCP ops) | Narrow, dyn-compatible `AgentAdapter` (10 cohesive lifecycle/discovery methods) + `AgentSession` handle streaming typed `AgentEvent`s |
| **Capability discovery** | Optional method presence checks (`adapter.manageMcp?.(...)`, `adapter.rewind?.(...)`) scattered across callers | Explicit, serializable `AgentCapabilities` struct + `CapabilityRequirements` evaluated once inside `AdapterRegistry::resolve` |
| **Direct LLM API** | Separate `src/main/text-generation/` subsystem, distinct from interactive session adapters | First-class `BackendKind::DirectApi` behind the exact same `AgentAdapter` trait, sharing UI, bots, hibernation, and MCP tooling |
| **OMP relationship** | One CLI among many in `managed-agent-cli-registry.ts`, while Momo had `omp` baked into `sidecar::Lane` | `OmpAdapter` implements `AgentAdapter` with an explicit `omp_contract.rs` frame mapping + passthrough classification for OMP-only GUI extensions |
| **Binary precedence** | User install always beats managed copy (`orUseManagedCopy`) | Preserved directly as `DiscoverySource` precedence (`UserInstall > ManagedCopy > EnvironmentCredentials > Builtin`) in `registry::select_preferred_install` |
| **Process & stream hygiene** | Descendant exit proof, scrubbed auth env, bounded NDJSON lines, steer-vs-result edge cases | Carried into Stage 2/3 specs: pure parser deduplication (streamed vs. finalized blocks), explicit `AgentError` taxonomy, and core-owned `supervise` process trees |

---

## 5. Stage 2 Wiring Checklist

When `#12`, `#11`, and `#9` have merged into `dev`, wire Stage 1 cleanly in this order:

- [ ] **Expose `sidecar::frames::Frame` as `pub(crate)`** in `crates/agentctl/src/sidecar/mod.rs` and instantiate `OmpAdapter` backed by `sidecar::process` + `sidecar::bridge`, delegating frame translation to `agent::omp_contract::translate_omp_frame`.
- [ ] **Generalize `sidecar::Lane`** (`crates/agentctl/src/sidecar/lane.rs`) to accept `BackendId` + `SessionSpec` in `sidecar.open` (defaulting to `BackendId::Omp` for legacy callers) and forward `AgentEvent` on the lane event channel.
- [ ] **Persist `ResumeHandle` in `pool::state` and `pool::persist`** alongside legacy `sessionFile` so tabs survive restart and idle hibernation across all three backend families.
- [ ] **Wire `memory::idle` / `idle-release`** to query `AgentSession::capabilities().idle_hibernation` and invoke `AgentAdapter::hibernate` instead of calling OMP-only `sidecar.sleep`.
- [ ] **Add `backend: Option<BackendId>` to `agentctl::journal::bots::BotRecord`** and route bot chat launches through `AdapterRegistry::resolve`.
- [ ] **Expose `agent.backends` and `agent.capabilities` core RPC methods** in `crates/core/src/server.rs` so Settings and the composer backend picker read live discovery results from `AdapterRegistry::detect_all()`.
- [ ] **Run full workspace validation** on the desktop/CI runner: `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `bun scripts/rust-runtime-scope.ts --check-inventory`.
