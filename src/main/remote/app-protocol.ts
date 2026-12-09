/**
 * Application protocol between a client device (A) and the host it runs tabs
 * on (B), carried by RemoteClient/RemoteHost requests and events. `rtab` is
 * A's tabId; the host scopes it to the calling peer.
 *
 * Requests (A → B), served by host-services.ts:
 * - `tab.open {rtab, cwd?, kind?, fresh, sessionPath?}` → TabOpenResult
 * - `tab.start {rtab}`, `tab.restart {rtab, cwd?, sessionPath?}`, `tab.adoptCwd {rtab}`
 * - `tab.close {rtab, expectedTurn?}` → null for an unconditional close (also an old host), boolean for a fenced close
 * - `tab.closeIfIdle {rtab}` → boolean: closes only while no turn, compaction, or in-flight prompt is active
 *   (and for a host-window view, while the viewed host session is idle); an older host answers `unsupported`
 * - `tab.command {rtab, command, timeoutMs?}` → RpcResponse
 * - `tabs.kept {}` → `{tabs: KeptTab[]}`: the tabs the host keeps for the asking device that no live connection holds
 *   and that are running a turn, settling, waiting on an ask or held for the host's connection (a relaunched device
 *   opens the ones its layout lost, `readopt.ts`); an older host answers `unsupported`
 * - `tab.sideChannel {rtab, frame}`, `tab.syncImageGeneration {rtab}`
 * - `tab.cancelWait {rtab}`: Cancel on the tab's connection wait or scheduled retry
 * - `tab.continueCut {rtab}`, `tab.dismissCut {rtab}`: Continue or Dismiss on the cut-off row of the window's tab a view
 *   shows; an older host answers `unsupported`
 * - `tab.shown {rtab, shown}`: whether a window of the device shows the tab, sent after every open and on each change;
 *   the host's omp makes prompt suggestions only while someone shows it (an older host answers `unsupported`)
 * - `sessions.list|search|kindFor|delete|rename|move`, `fs.list|read|readImage|listDirs`,
 *   `workspace.default`, `launchProfile.get|update`; `kindFor` takes what `tab.open` does: a stock file, or a native
 *   session id, answered with the kind of the tab that holds it here (a v0.7.4 host refuses an id, so a device's own
 *   open leaves one to `tab.open`)
 * - `sidebar.deviceOrder.exchange` → the merged device ranks, keyed only by hashes of Momo device identities.
 *   `sidebar.deviceOrder.changed` carries no data: the device exchanges again, as it does on every link-up.
 * - `sessions.targets {sessions: SessionTargetQuery[]}` → SessionTargets, `sessions.artwork {roots}` → SessionArtworks
 *   (`shared/session-target.ts`, answered by session-targets.ts); an older host answers `unsupported`
 * - `sessions.pullRequest {root, branch}` → GithubBranchPr | null: a row's branch PR, read on the host (session-targets.ts)
 * - `sessions.links {command: SessionLinksCommand}` → the host's answer (`answerSessionLinks`): read, add or remove the
 *   links attached to the host's sessions (local/session-links.ts); every change, from anywhere, comes as the
 *   `host.sessionLinks.changed` event; an older host answers `unsupported`
 * - `host.fs.readBinary {rtab?, cwd?, path, maxBytes?}` → HostFsReadBinaryReply: the file
 *   viewer's bytes, base64 on the link, capped at FS_BINARY_REMOTE_MAX_BYTES by the host
 * - `host.fs.readRange {rtab?, cwd?, path, offset, length}` → HostFsReadBinaryReply: one slice of a file for a
 *   download in parts (`HostFsReadRangeParams`: `length` at most HOST_DOWNLOAD_PART_BYTES), `size` the whole file's,
 *   `truncated` while bytes remain past the slice; an older host answers `unsupported`
 * - `host.files.upload {name, dataBase64}` → `{path}`: a file attached to a prompt of a tab the host runs (a .docx,
 *   a PDF: anything not inlined as text), stored in the host's upload folder (`UploadStore.store`, 24 h); an older
 *   host answers `unsupported`
 * - `host.files.uploadPart {upload, index, last, name, dataBase64}` → `{received}`, the last `{path}`: the same for
 *   a file past one frame (`HOST_UPLOAD_FRAME_BYTES`), in parts sent in order; a host from before 0.69.0 answers
 *   `unsupported`
 * - `host.item.artifact {itemTab, path, offset, length}` → `{item, generation, effectKey, size, sha256, offset,
 *   dataBase64}`: part of a file of the item peer's managed worker, read inside its worktree by the host's core
 *   (`sha256` on the read from offset 0 only; `artifact_denied`, `artifact_missing` otherwise; `item-work.ts`)
 * - `host.artifacts.read {id}` → `{artifact, dataBase64}`: an artifact the host shared with this device
 *   (`artifact_denied` when not shared, `artifact_revoked` once revoked); an older host answers `unsupported`
 * - `host.accounts {channel, args}` → account or orchestration reply from this host’s core; sign-in sessions are scoped to the authenticated requesting device.
 * - Settings, Usage and Stats of a remote tab read the host's own machine
 *   (machine-services.ts): `host.models.list {}` → CustomProvidersConfig (providers + stock options),
 *   `host.models.upsert {input: CustomProviderInput}`, `host.models.delete {id}`,
 *   `host.models.override {provider, modelId, override: ModelOverrideInput | null}`,
 *   `host.stats.fetch {path, params?}` → the stats reply,
 *   `host.bench.run {rtab?, cwd?, options}` → IpcBenchmarkRunResult, `host.bench.abort {}` → boolean,
 *   `host.modelSetup.run {request: ModelSetupRequest}` → IpcModelSetupRunResult,
 *   `host.modelSetup.status {}` → ModelSetupStatus, `host.modelSetup.abort {}` → boolean,
 *   `host.modelSetup.pick.get {}` / `host.modelSetup.pick.set {pick: string | null}` → ModelSetupResearchPick
 *   (the host's own pref: the model its "Find more evidence" runs on, one value for every view of the host)
 *   `host.accountRotation.get {}` / `host.accountRotation.set {mode}` → AccountRotationState
 *   (the host's own pref; its sessions follow it)
 *   `host.creditSpend.get {}` / `host.creditSpend.set {enabled}` → CreditSpendState
 *   (the host's own pref; its sessions follow it from their next request)
 * - Momo on the host: `host.desktop.get {}` → HostDesktopState (version, updater state,
 *   theme and language), `host.desktop.update {action: "check"|"download"|"install"|"restart-now"|"postpone"}` →
 *   HostDesktopState (install restarts the host; refused with `host_busy` while anything runs there, except
 *   `restart-now` while the host's automatic-install notice shows; `postpone` is that notice's "Later")
 * - omp on the host updates itself (the core's tools/omp): `host.ompUpdate.get {}` → OmpUpdateState,
 *   `host.ompUpdate.now {}` → OmpUpdateState (starts the host's own check and update in the
 *   background and answers at once); the host pushes every state change as the `host.ompUpdate.changed` event
 * - The host's scheduled runs (schedules.ts): `host.schedules.command {request: SchedulesRequest}` →
 *   SchedulesState (the host's own ScheduleService validates every draft and runs them there),
 *   `host.schedules.log {runId}` → string, `host.schedules.create {draft}` → ScheduleCreated (the new
 *   schedule's id from the save that made it, so concurrent creates never swap ids); the host pushes every
 *   change as the `host.schedules.changed` event
 * - The host's sidebar project list (sidebar-projects.ts): `host.projects.command {request: SidebarProjectsRequest}`
 *   → SidebarProjectsState (get, add/remove a folder, or change the host's pins, order or archive).
 *   Changes made here or on a paired device push the host's current arrangement as `host.projects.changed`.
 * - The host's bots (the core's `bots_share.rs`; a bot lives and runs on the computer that made it): `host.bots.list {}`
 *   → SharedBots (its bots and items at one version). `host.bots.command {request: BotsCall}` answers SharedBots after
 *   a change, BotFile for `file`, or the counts for `deletePreview`. The host's core refuses making, importing,
 *   handing over and the host's groups; an item answer counts one of the device's model requests. Each change comes
 *   as the `host.bots.changed` event (a SharedBotsDelta on the version the device holds). The device's own group asks a
 *   host's bot with `host.bots.command` `roomAsk {id, room, roomName, mailId, text}` (one model request; `roomAskStop
 *   {id}` stops its turn), and the bot's post to that group comes back as the `host.bots.roomPost` event (BotsRoomPost),
 *   to that device only. `host.bots.home {name}` → the home chat of a bot a device's agent may reach. An older host
 *   answers `unsupported`, and its bots are not listed.
 * - The host's bridge self-check (bridge-health.ts): `host.bridgeHealth.get {}` → BridgeHealthReport, the latest
 *   result per omp version the host ran in its launch, for `momo_app` `omp.bridge_health` on a session there
 * - The host's resources (resource-usage.ts, `shared/machine-resources.ts`): `host.resources.get {detail?}` →
 *   MachineResources | null, Momo's processor use, the machine's memory and what Momo holds there, with `detail` the
 *   whole ResourceUsage (the Resources popover's row per computer, read only; an older host answers `unsupported`
 *   and its row shows no figures)
 * - Presence (presence.ts): `presence.report {away}` → null, every `PRESENCE_REPORT_MS` while connected; a device
 *   whose person is at it keeps the host's phone pushes back (an older host answers `unsupported`, ignored)
 * - Agent control on a session the host runs (agent-control/branches.ts and local/git/worktree.ts on the host's
 *   own checkout; `worktree` = `{path, branch, baseCwd}` of the tab's binding): `host.git.facts {worktree}` →
 *   BranchFacts, `host.git.evidence {worktree, diffChars}` → BranchEvidence (the child's diff cut to `diffChars`
 *   and a `merge-tree` prediction of its merge), `host.git.landing {worktree}` → LandingFacts, `host.git.merge
 *   {worktree, label}` → MergeOutcome (never pushed; `remote` says what became of the branch's copy on origin),
 *   `host.git.removeWorktree {worktree, withRemote?}` → `{removal, remote?}` (RpcSafeRemoval) with `withRemote`,
 *   else the bare WorktreeRemoval a desktop older than the remote copy's cleanup reads,
 *   `host.git.discardWorktree {worktree}` → WorktreeRemoval (a failed open's unused worktree and branch),
 *   `host.git.worktreeCreate {baseCwd, name, branchPrefix?, baseRef}` → RpcWorktreeCreateResult. Free: no model
 *   call, no quota.
 * - Memory shared between the person's computers (ai-memory/sync.ts; durable pages only, `isDurablePath`):
 *   `host.memory.pull {since}` → MemoryPullReply (the host's pages changed after the cursor, none the asking
 *   device itself sent), `host.memory.push {pages}` → MemoryPushReply (written through the host's own server, each
 *   only while the host still holds the version the device last saw). A host with memory off answers
 *   `{memory: false}` and reads or writes nothing; a device no longer allowed here is refused `remote_blocked`.
 * - Session conclusions (a turn's final-answer excerpt, `MEMORY_CONCLUSION_MAX_BYTES`, redacted; same sync, same
 *   gate): `host.memory.conclusions.pull {since: {native, synced}}` → MemoryConclusionPullReply (the host's own
 *   conclusions then those it holds from other computers, none the asking device itself sent),
 *   `host.memory.conclusions.push {conclusions}` → MemoryConclusionPushReply (insert-if-absent on the host's
 *   server: `written`, `same`, `skipped`, or `failed`). A host with memory off answers `{memory: false}`.
 * - Agent browsing on a device's own Preview page (preview/host.ts, agent-relay.ts): the host's omp starts stock's browser
 *   relay on ITS loopback (`browser_relay_start`), so the device cannot dial it; the host remembers what its bridge
 *   answered per tab and tunnels the relay's socket over the link. `host.previewRelay.open {rtab}` → null (the host dials
 *   only the relay it remembered for that tab, never an address the device names; refused `relay_unavailable` without
 *   one), `host.previewRelay.send {rtab, data}` → null (one text frame to the relay), `host.previewRelay.close {rtab}` →
 *   null; the host pushes each frame the relay sends and the socket's end as the `host.previewRelay` event. Free: no
 *   model call, no quota. An older host answers `unsupported`.
 * - A browser sign-in on a device's browser (sign-in-relay.ts): stock's flow on the host redirects the provider to ITS
 *   loopback callback, which the device's browser reaches on the device's own loopback, where the device listens on that
 *   port while the host's `login` runs. `host.signIn.callback {rtab, path, query}` → SignInCallbackReply: the host
 *   replays `query` only to the callback of the open_url its tab's running sign-in raised, and only on that path with
 *   that flow's `state`, once; refused `sign_in_unavailable` otherwise. Free. An older host answers `unsupported`.
 * - A host tab's dev server in a device's Preview (port-tunnels.ts; Orca's paired server forwards): the server runs
 *   on the host's loopback, so the device stands in for it on its own and carries each connection the Preview makes.
 *   `host.portTunnel.connect {rtab, port, conn}` → null (the host connects only to a port the tab's own processes listen
 *   on, `get_session_ports`; refused `port_unavailable` otherwise), `host.portTunnel.send {rtab, conn, data}` → null
 *   (bytes, base64), `host.portTunnel.close {rtab, conn}` → null; the host pushes the server's bytes and the
 *   connection's end as the `host.portTunnel` event. `conn` is the device's own number for the connection. Free. An
 *   older host answers `unsupported`.
 *
 * - What every session row shows of the host's sessions, as the host built it (`shared/session-summary.ts`):
 *   `sessions.summaries {}` → VersionedSummaries; each change comes as the `host.summaries` event (a SummaryDelta on
 *   the version the device holds; a device on another version reads again). An older host answers `unsupported`, and
 *   its section shows no live state; an older device asks `sessions.live`, which this host no longer serves.
 * - The tabs the host's windows hold on a paired device that a session of the host opened: `sessions.remoteOpened {}`
 *   → RemoteOpenedReply; every change comes as the `host.remoteOpened` event. An older host answers `unsupported`.
 * - Sessions the host deleted: `sessions.deleted {paths}` → SessionsDeletedReply (which of the paths a device's tabs
 *   hold are deleted); each delete is pushed as the `host.sessionsDeleted` event. An older host answers `unsupported`.
 * - `sessions.stopBotWorker` and `sessions.deleteBotWorker` take `{sessionPath}`. The host checks its own bot
 *   chats and recorded folder before each operation. Never fall back to unguarded stop or delete on an older host.
 *
 * Events (B → A): `tab.event` (TabEventMessage), `sessions.changed` (no data), `host.ompUpdate.changed`,
 * `host.schedules.changed`, `host.projects.changed`, `host.models.changed`, `host.previewRelay`, `host.portTunnel`,
 * `host.summaries`, `host.sessionsDeleted`, `host.remoteOpened`, `host.sessionLinks.changed`, `host.bots.changed` and
 * `host.bots.roomPost`.
 * Both sides parse what crosses the link with the schemas below.
 */
import { z } from "zod";
import { ACCOUNT_ROTATION_MODES, type AccountRotationState } from "../../shared/account-rotation";
import type { CreditSpendState } from "../../shared/credit-spend";
import { codedError, isIpcErrorCode } from "../../shared/ipc-error-codes";
import type {
	BridgeHealthReport,
	CustomModelEffort,
	CustomModelThinkingMode,
	CustomProviderApi,
	CustomProviderDiscoveryType,
	CustomProviderInput,
	HostDesktopState,
	IpcBenchmarkRunOptions,
	IpcFsReadBinaryResult,
	MachineResources,
	ModelOverrideInput,
	ResourceUsage,
	UpdateStatus,
} from "../../shared/ipc-types";
import {
	HOST_DOWNLOAD_MAX_BYTES,
	HOST_DOWNLOAD_PART_BYTES,
	HOST_UPLOAD_FRAME_BYTES,
	HOST_UPLOAD_PART_BYTES,
} from "../../shared/ipc-types";
import type { LocalEngineDetectState } from "../../shared/local-engines";
import type { ModelSetupStatus } from "../../shared/model-setup";
import { OMP_UPDATE_FAILURE_REASONS, OMP_UPDATE_HOLD_REASONS, type OmpUpdateState } from "../../shared/omp-update";
import { BLOCKING_UI_METHODS, type ExtensionUIRequest, type WorktreeWaitFrame } from "../../shared/rpc-types";
import {
	type ScheduleCreated,
	type SchedulesRequest,
	type SchedulesState,
	WEBHOOK_SENDERS,
} from "../../shared/schedules";
import {
	ScheduleFrequencySchema,
	ScheduleRunSchema,
	ScheduleThinkingSchema,
	WebhookCallSchema,
} from "../../shared/schedules-schema";
import { SIDEBAR_ENTRY_FIELDS } from "../../shared/sidebar-prefs";
import type { SidebarLayoutChange, SidebarProjectsRequest, SidebarProjectsState } from "../../shared/sidebar-projects";
import { SIGN_IN_PAGE_MAX_CHARS } from "../sign-in-callback";

/**
 * Events a host sends for a remote tab: the SidecarManager events it forwards (everything else
 * stays on the host), plus the ones the host derives, re-sent on every `tab.open` of a tab it
 * still holds: `awaitingConnection` (boolean): the host holds the tab's turn until its own
 * internet connection is back (turn-resume.ts; for a tab that views a window, that window's tab's
 * wait); `scheduledRetry` (below); `openAsks` (TabOpenAsksArg): every ask and approval the tab's
 * omp still waits on, the whole list, so the device replaces its own; `signIn` (TabSignInArg): the
 * provider sign-ins the tab is running.
 */
export const TAB_EVENT_NAMES = [
	"status",
	"events",
	"extensionUi",
	"hostToolCall",
	"hostUriRequest",
	"subagentFrame",
	"liveFrame",
	"btwFrame",
	"modelCatalogUpdate",
	"commandsUpdate",
	"configUpdate",
	"promptResult",
	"sessionSettled",
	"commandOutput",
	"sessionInfoUpdate",
	"worktreeWait",
	"extensionError",
	"session",
	"bridge",
	"awaitingConnection",
	"openAsks",
	"signIn",
	// The tab views a window of the host (`TabOpenResult.viewing`) and that window closed it: the device's tab goes quietly.
	"viewEnded",
	// The host's own person deleted the tab's session (arg: its path): the device drops the tab and remembers the delete.
	// An older device does not know the name and drops it; the "exited" status sent after it still ends its tab.
	"sessionDeleted",
	// The turn the tab's omp runs (TabRunArg), sent just before the status on every re-attach: a device that lost the
	// link meanwhile saw none of the turn's start or end. An older device drops the name and keeps its old reading.
	"run",
	// The review list of the window's session the tab views (AgentReviewResult): the sessions its agent opened are the
	// host's tabs, which the device's work board lists from this. An older device drops the name.
	"agentReview",
	// The retry this computer scheduled for the turn of the window's tab the device views (TabScheduledRetryArg, null when
	// none), sent as it changes and on every `tab.open`. An older device drops the name; an older host never sends it.
	"scheduledRetry",
	// The cut-off row of the window's tab the device views (TabCutOffArg: why its cut-off turn waits for the person, null
	// when it does not), sent as it changes and on every `tab.open`; its Continue and Dismiss come back as
	// `tab.continueCut`/`tab.dismissCut`. An older device drops the name; an older host never sends it.
	"cutOff",
	// A non-OMP tab's resume handle (TabResumeHandleArg; null when ⌘N cleared it), sent as the lane reports it (first
	// id, a rename's title on it) and on every `tab.open`, so a device's closed tab reopens with the latest one. An older
	// device drops the name; an older host never sends it.
	"resumeHandle",
] as const;

export type TabEventName = (typeof TAB_EVENT_NAMES)[number];

/** The tab event with the review list of a window's session a device views (`agentReview`, AgentReviewResult). */
export const AGENT_REVIEW_EVENT = "agentReview" satisfies TabEventName;

export const TAB_EVENT = "tab.event";
export const SESSIONS_CHANGED_EVENT = "sessions.changed";
export const DEVICE_ORDER_EXCHANGE = "sidebar.deviceOrder.exchange";
export const DEVICE_ORDER_CHANGED = "sidebar.deviceOrder.changed";
/** The host's omp update changed (data: OmpUpdateState); sent to every connected device. */
export const OMP_UPDATE_EVENT = "host.ompUpdate.changed";
/**
 * The sessions waiting on each provider on the host changed (data: `{ counts: { [provider]: number } }`); sent to every
 * connected device. A tab a device views says "n sessions wait together" from it: it is the host's account. An older
 * host never sends it and an older device drops the name.
 */
export const MODEL_WAIT_EVENT = "host.modelWait.changed";
/** The host's scheduled runs changed (data: SchedulesState); sent to every connected device. */
export const SCHEDULES_EVENT = "host.schedules.changed";
/**
 * The host's models.yml was changed by the host itself (a local inference engine came or went; no data); sent to every
 * connected device, whose open provider list and model picker of that host read again. An older device drops it.
 */
export const MODELS_CHANGED_EVENT = "host.models.changed";
/** The host's sidebar project list changed (data: SidebarProjectsState); sent to every connected device. */
export const PROJECTS_EVENT = "host.projects.changed";
/**
 * What paired devices list of the host's bots changed (data: SharedBotsDelta on the version the device holds; a device
 * on another version reads `host.bots.list` again); sent to every connected device. An older device drops it.
 */
export const BOTS_EVENT = "host.bots.changed";
export const ITEMS_V2_METHOD = "host.bots.itemsV2";
export const ITEMS_CHANGE_METHOD = "host.bots.itemsChange";
export const ITEMS_V2_CHANGED = "host.bots.itemsV2Changed";
export const ItemsV2Changed = z.strictObject({ protocol: z.literal(2) });
/**
 * One of the host's bots posted in a group of the device it is sent to (data: BotsRoomPost): the device asked it
 * (`host.bots.command` `roomAsk`) and holds the room. Sent to that device only; an older device drops it.
 */
export const BOTS_ROOM_EVENT = "host.bots.roomPost";
/** A session's links on the host changed (no data); sent to every connected device, whose rows read them again. */
export const SESSION_LINKS_EVENT = "host.sessionLinks.changed";
/**
 * Agent browsing's tunnel (`host.previewRelay.*` above). The params are strict: nothing a device sends names an address,
 * the host dials the relay it remembered for the tab. The event carries each frame the relay sent (`message`) and the
 * socket's end (`close`), to the connection that opened it.
 */
export const PREVIEW_RELAY_METHODS = {
	open: "host.previewRelay.open",
	send: "host.previewRelay.send",
	close: "host.previewRelay.close",
} as const;
export const PREVIEW_RELAY_EVENT = "host.previewRelay";
const PreviewRelayRtab = z.string().min(1).max(128);
export const PreviewRelayOpenParams = z.object({ rtab: PreviewRelayRtab }).strict();
export const PreviewRelaySendParams = z.object({ rtab: PreviewRelayRtab, data: z.string() }).strict();
export const PreviewRelayEvent = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("message"), rtab: PreviewRelayRtab, data: z.string() }),
	z.object({ kind: z.literal("close"), rtab: PreviewRelayRtab }),
]);
export type PreviewRelayEvent = z.infer<typeof PreviewRelayEvent>;
/**
 * A device's browser came back with a host tab's sign-in callback (`host.signIn.callback` above). The params are strict:
 * the host replays only to the callback its own tab's sign-in named. The reply is the page stock's server answered.
 */
export const SIGN_IN_CALLBACK_METHOD = "host.signIn.callback";
export const SignInCallbackParams = z
	.object({ rtab: PreviewRelayRtab, path: z.string().startsWith("/").max(2048), query: z.string().max(16_384) })
	.strict();
export const SignInCallbackReply = z.object({
	status: z.number().int().min(100).max(599),
	contentType: z.string().max(200),
	body: z.string().max(SIGN_IN_PAGE_MAX_CHARS),
});
/**
 * A host tab's dev server through the device's stand-in (`host.portTunnel.*` above). The params are strict: the device
 * names the tab and a port the host checks against the tab's own listening processes, never an address.
 */
export const PORT_TUNNEL_METHODS = {
	connect: "host.portTunnel.connect",
	send: "host.portTunnel.send",
	close: "host.portTunnel.close",
} as const;
export const PORT_TUNNEL_EVENT = "host.portTunnel";
const TunnelConn = z.number().int().positive().max(Number.MAX_SAFE_INTEGER);
export const PortTunnelConnectParams = z
	.object({ rtab: PreviewRelayRtab, port: z.number().int().min(1).max(65_535), conn: TunnelConn })
	.strict();
export const PortTunnelSendParams = z.object({ rtab: PreviewRelayRtab, conn: TunnelConn, data: z.string() }).strict();
export const PortTunnelCloseParams = z.object({ rtab: PreviewRelayRtab, conn: TunnelConn }).strict();
export const PortTunnelEvent = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("data"), conn: TunnelConn, data: z.string() }),
	z.object({ kind: z.literal("close"), conn: TunnelConn }),
]);
export type PortTunnelEvent = z.infer<typeof PortTunnelEvent>;
/**
 * This computer's session summaries changed (data: a `SummaryDelta`), sent to every connected device; `sessions.summaries
 * {}` answers the whole set (a device reads it as its link comes up and whenever a change does not apply on its copy).
 */
export const SUMMARIES_EVENT = "host.summaries";
export const SUMMARIES_METHOD = "sessions.summaries";
const SummaryAgentSchema = z
	.object({ id: z.string().min(1), index: z.number(), agent: z.string(), status: z.string(), startedAt: z.number() })
	.passthrough();
const SessionSummarySchema = z
	.object({
		sessionPath: z.string().min(1),
		tabId: z.string().min(1),
		cwd: z.string(),
		kind: z.enum(["agent", "chat"]),
		status: z.enum(["asleep", "starting", "ready", "running", "exited", "error", "restarting", "waiting"]),
		title: z.string().optional(),
		autoTitle: z.string().optional(),
		ask: z.enum(["input", "approval"]).optional(),
		requests: z
			.array(
				z.object({
					id: z.string().min(1).max(512),
					kind: z.enum(["input", "approval"]),
					label: z.string().max(240),
					askedAt: z.number().int().nonnegative(),
				}),
			)
			.optional(),
		agents: z.array(SummaryAgentSchema),
	})
	.passthrough();
export const VersionedSummariesSchema = z.object({ version: z.string(), sessions: z.array(SessionSummarySchema) });
export const SummaryDeltaSchema = z.object({
	base: z.string(),
	version: z.string(),
	set: z.array(SessionSummarySchema),
	remove: z.array(z.string()),
});
/**
 * The tabs this computer's windows hold on a paired device that a session of this computer opened changed (data:
 * {@link RemoteOpenedReply}), sent to every connected device, so its section of this computer nests each under its
 * opener as this computer's own window does. `sessions.remoteOpened {}` answers the same list. An older device drops
 * the name; an older host answers `unsupported`.
 */
export const REMOTE_OPENED_EVENT = "host.remoteOpened";
export const REMOTE_OPENED_METHOD = "sessions.remoteOpened";
/** One `RemoteOpenedTab` as it crosses the link: the fields a family row needs, the rest kept as sent. */
export const RemoteOpenedTabSchema = z
	.object({
		tabId: z.string().min(1),
		device: z.string().min(1),
		sessionPath: z.string().min(1),
		cwd: z.string(),
		kind: z.enum(["agent", "chat"]),
		openedBySession: z.string().min(1),
		status: z.string(),
	})
	.passthrough();
export const RemoteOpenedReply = z.object({ tabs: z.array(z.unknown()) });
/**
 * This computer's Mobile web address (data: {@link MobileWebLinkReply}): `https://<MagicDNS name>:<port>` while it serves
 * phones, else null. A paired device shows it to its own phone page, so a phone can go to this computer's page directly
 * (the address holds no secret: serve adds its path itself, and Tailscale identity still decides who gets in).
 * `host.mobileWeb.link {}` answers it as the link comes up; the event tells every connected device of a change.
 */
export const MOBILE_WEB_LINK_EVENT = "host.mobileWeb.changed";
export const MOBILE_WEB_LINK_METHOD = "host.mobileWeb.link";
export const MobileWebLinkReply = z.object({ url: z.string().url().startsWith("https://").nullable() });
/** This computer's device name changed (data: `{name}`); sent to every connected device. */
export const HOST_NAME_EVENT = "host.name";
/**
 * An Autopilot run of the host stopped, ended or released (data: {@link AutopilotNoticeEvent}): sent to the device that
 * started it and to every device with a tab on the run's session, so its person hears of it like of the host's own.
 */
export const AUTOPILOT_NOTICE_EVENT = "host.autopilotNotice";
export const AutopilotNoticeEvent = z.object({
	kind: z.enum(["completion", "error"]),
	title: z.string().max(200),
	body: z.string().max(2000),
	/** The run's session on the host, so the device can name the tab that shows it. */
	sessionPath: z.string().max(4096).optional(),
});
export type AutopilotNoticeEvent = z.infer<typeof AutopilotNoticeEvent>;
/** The host asks this connected device to rename itself (data: `{name}`). */
export const DEVICE_RENAME_EVENT = "device.rename";
/** Device-name requests the host serves itself: the device names itself, or renames the host. */
export const NAME_METHODS = { peerName: "peer.name", hostRename: "host.rename" } as const;
export const MAX_DEVICE_NAME = 64;
/** Git the host runs for an agent of the device on the host's own checkouts (`host.git.*` above). */
export const GIT_METHODS = {
	facts: "host.git.facts",
	evidence: "host.git.evidence",
	landing: "host.git.landing",
	merge: "host.git.merge",
	removeWorktree: "host.git.removeWorktree",
	discardWorktree: "host.git.discardWorktree",
	worktreeCreate: "host.git.worktreeCreate",
} as const;
/** A merge or a removal runs git for up to two minutes a step on the host: more than the link's default 30 s. */
export const GIT_REQUEST_TIMEOUT_MS = 300_000;
/** `host.git.worktreeCreate` reply: the checkout the device's tab opens in (the rest is the seed and setup report). */
export const WorktreeCreateReply = z
	.object({ path: z.string().min(1), branch: z.string().min(1), baseCwd: z.string().min(1) })
	.passthrough();
/** A device name on the link: trimmed, 1–64 characters. */
export const DeviceNameSchema = z.string().trim().min(1).max(MAX_DEVICE_NAME);
export const NameParams = z.object({ name: DeviceNameSchema });

/** Memory sync (the core's `memsync`, ai-memory/sync.ts): the device drives both directions over its link to the host. */
export const MEMORY_METHODS = {
	pull: "host.memory.pull",
	push: "host.memory.push",
	conclusionsPull: "host.memory.conclusions.pull",
	conclusionsPush: "host.memory.conclusions.push",
} as const;
/** A pull or push batch reads and writes pages on both servers: more than the link's default 30 s. */
export const MEMORY_REQUEST_TIMEOUT_MS = 120_000;
/**
 * The page folders that cross between computers: decisions, rules, gotchas, procedures, preferences and the
 * profile, of any project (`_global` included). Never `sessions/`, never raw observations: those stay on the
 * computer that captured them.
 */
export const DURABLE_MEMORY_FOLDERS = [
	"decisions",
	"_rules",
	"gotchas",
	"procedures",
	"preferences",
	"profile",
] as const;
/** A page body larger than this stays on its computer (a durable page is a few KB). */
export const MEMORY_PAGE_MAX_BYTES = 256 * 1024;
/** A session conclusion's body: the Stop excerpt cap (`conclusionExcerpt`), UTF-8 bytes. */
export const MEMORY_CONCLUSION_MAX_BYTES = 2000;

export function isDurablePath(path: string): boolean {
	const parts = path.split("/");
	return (
		parts.length >= 2 &&
		(DURABLE_MEMORY_FOLDERS as readonly string[]).includes(parts[0] ?? "") &&
		path.endsWith(".md") &&
		!parts.some(part => part === "" || part === "." || part === "..") &&
		!path.includes("\\")
	);
}

const MemoryName = z.string().min(1).max(200);
const MemoryHash = z.string().regex(/^[0-9a-f]{64}$/);
const MemoryTime = z.string().max(64);
/** Where a pull goes on: the last page it examined, by the host's `updated_at` then key. */
export const MemoryCursor = z.object({ at: MemoryTime, key: z.string().max(1200) });
export type MemoryCursor = z.infer<typeof MemoryCursor>;
/**
 * The repository identity of the sender's project (`github.com/owner/repo`): two computers may name one repository's
 * project differently, and the receiver files the item under its own project for it. Absent: the name alone. A peer
 * that predates it drops the field and keeps the name rule.
 */
const MemoryIdentity = z.string().min(1).max(512);
/** One durable page on the link, whole, with its content hash (the core's `memsync/wire.rs` `page_hash`) and the computer it came from. */
export const MemoryPageWire = z.object({
	workspace: MemoryName,
	project: MemoryName,
	identity: MemoryIdentity.optional(),
	/** Which rung produced `identity` (`git_remote`, `explicit`); with it the receiver's write path files the item by identity. */
	identitySource: z.string().min(1).max(32).optional(),
	path: z.string().min(1).max(512).refine(isDurablePath, "not a durable page"),
	title: z.string().max(1000),
	kind: z.string().max(64).optional(),
	tier: z.string().min(1).max(32),
	body: z.string().max(MEMORY_PAGE_MAX_BYTES),
	tags: z.array(z.string().max(200)).max(64),
	pinned: z.boolean(),
	metadata: z.object({
		entities: z.array(z.string().max(200)).max(32).optional(),
		abstract: z.string().max(4000).optional(),
		relations: z.record(z.string(), z.array(z.string().max(1024)).max(64)).optional(),
		applies_to: z.array(z.string().max(64)).max(32).optional(),
		enforced_by: z.string().max(1000).optional(),
	}),
	/** Frontmatter `expires_at`: a retired (superseded) page carries the moment it left recall. */
	expiresAt: MemoryTime.optional(),
	/** The Momo device id of the computer the page was made or last edited on. */
	origin: MemoryName,
	updatedAt: MemoryTime,
	hash: MemoryHash,
});
export type MemoryPageWire = z.infer<typeof MemoryPageWire>;
export const MemoryPullParams = z.object({ since: MemoryCursor.nullable() });
export type MemoryPullParams = z.infer<typeof MemoryPullParams>;
export const MemoryPullReply = z.object({
	memory: z.boolean(),
	pages: z.array(MemoryPageWire),
	/** Pull again from here; null when nothing was examined. */
	next: MemoryCursor.nullable(),
	more: z.boolean(),
});
export type MemoryPullReply = z.infer<typeof MemoryPullReply>;
export const MemoryPushParams = z.object({
	pages: z
		.array(
			z.object({
				page: MemoryPageWire,
				/** The host's hash of this page as the device last saw it; null when it saw none. */
				expect: MemoryHash.nullable(),
			}),
		)
		.max(100),
});
export type MemoryPushParams = z.infer<typeof MemoryPushParams>;
export const MemoryPushResult = z.object({
	/** `written`: saved here; `same`: already held; `conflict`: changed here since the device looked; `failed`. */
	status: z.enum(["written", "same", "conflict", "failed"]),
	/** The host's hash of the page after the call; null when it holds none. */
	hash: MemoryHash.nullable(),
	/** With `conflict`: the host's version, so the device settles it at once (the later change wins). */
	page: MemoryPageWire.optional(),
});
export const MemoryPushReply = z.object({ memory: z.boolean(), results: z.array(MemoryPushResult) });
export type MemoryPushReply = z.infer<typeof MemoryPushReply>;

/** One session conclusion on the link; `origin` is the Momo device id of the computer that captured it. */
export const MemoryConclusionWire = z.object({
	workspace: MemoryName,
	project: MemoryName,
	identity: MemoryIdentity.optional(),
	/** Which rung produced `identity` (`git_remote`, `explicit`); with it the receiver's write path files the item by identity. */
	identitySource: z.string().min(1).max(32).optional(),
	id: z.string().min(1).max(128),
	sessionId: z.string().min(1).max(64),
	title: z.string().max(1000),
	body: z.string().refine(body => Buffer.byteLength(body) <= MEMORY_CONCLUSION_MAX_BYTES, "conclusion too long"),
	at: MemoryTime,
	origin: z.string().min(1).max(128),
});
export type MemoryConclusionWire = z.infer<typeof MemoryConclusionWire>;
/**
 * Where a conclusion pull goes on: the host's own stream, then the stream it holds from other computers. `store` is the
 * id of the database the two positions were read from; they mean nothing in another (delete all memory and a restored
 * backup renumber the streams), so a cursor naming another store, or past the end of its stream, restarts from 0.
 */
export const MemoryConclusionCursor = z.object({
	native: z.number().int().min(0),
	synced: z.number().int().min(0),
	store: z.string().max(64).optional(),
});
export type MemoryConclusionCursor = z.infer<typeof MemoryConclusionCursor>;
export const MemoryConclusionPullParams = z.object({ since: MemoryConclusionCursor });
export type MemoryConclusionPullParams = z.infer<typeof MemoryConclusionPullParams>;
export const MemoryConclusionPullReply = z.object({
	memory: z.boolean(),
	conclusions: z.array(MemoryConclusionWire).max(200),
	next: MemoryConclusionCursor,
	more: z.boolean(),
});
export type MemoryConclusionPullReply = z.infer<typeof MemoryConclusionPullReply>;
export const MemoryConclusionPushParams = z.object({
	conclusions: z.array(MemoryConclusionWire).min(1).max(200),
});
export type MemoryConclusionPushParams = z.infer<typeof MemoryConclusionPushParams>;
export const MemoryConclusionPushReply = z.object({
	memory: z.boolean(),
	results: z.array(z.object({ status: z.enum(["written", "same", "skipped", "failed"]) })),
});
export type MemoryConclusionPushReply = z.infer<typeof MemoryConclusionPushReply>;

const SessionKind = z.enum(["agent", "chat"]);

export const TabEventMessage = z
	.object({
		rtab: z.string().min(1),
		name: z.enum(TAB_EVENT_NAMES),
		arg: z.unknown().optional(),
	})
	.refine(event => event.name === "viewEnded" || event.arg !== undefined);
export type TabEventMessage = z.infer<typeof TabEventMessage>;

export const TabWorktreeWaitArg: z.ZodType<WorktreeWaitFrame> = z.object({
	requestId: z.string().min(1).max(100),
	step: z.enum(["create", "prepare"]),
	wait: z
		.union([
			z.object({
				reason: z.enum([
					"criticalMemory",
					"growingSwap",
					"hostLoad",
					"unknownReservation",
					"reservedVolume",
					"slots",
				]),
			}),
			z.object({ reason: z.literal("disk"), free: z.number().nonnegative(), need: z.number().nonnegative() }),
			z.object({ reason: z.literal("queue"), ahead: z.number().int().nonnegative() }),
		])
		.nullable(),
});

export const HostCloseTurnSchema = z
	.object({ omp: z.string().min(1), turn: z.number().int().nonnegative().safe() })
	.strict();

/** The longest saved title `tab.open` carries (a typed name; automatic ones are a few words). */
export const MAX_OPEN_TITLE_CHARS = 500;

/** A saved title as `tab.open` carries it: trimmed and cut to `MAX_OPEN_TITLE_CHARS` without splitting a character. */
export function openTitleText(text: string): string {
	const trimmed = text.trim();
	if (trimmed.length <= MAX_OPEN_TITLE_CHARS) return trimmed;
	let cut = "";
	for (const char of trimmed) {
		if (cut.length + char.length > MAX_OPEN_TITLE_CHARS) break;
		cut += char;
	}
	return cut.trimEnd();
}

/** `status` event argument: the payload plus what A cannot observe itself. */
export const TabStatusArg = z.object({
	status: z.enum(["asleep", "starting", "ready", "exited", "error", "restarting"]),
	statusPayload: z.object({
		message: z.string().optional(),
		restart: z.object({ attempt: z.number(), maxAttempts: z.number() }).optional(),
		modelFallback: z.string().optional(),
		/** The host's tab waits for another omp there to let go of its session, and opens it by itself then. */
		sessionHeld: z.literal(true).optional(),
		/** The host's tab omp has not answered yet and is still waited for; `message` is its stderr tail. */
		slow: z.literal(true).optional(),
		/** The host's tab waits its turn in the host's start queue. */
		queued: z.literal(true).optional(),
		/**
		 * The host's tab waits for an account to be picked for it (`waiting`, sent as `error` so an older device still
		 * shows it stopped); a newer device shows it waiting again.
		 */
		needsAccount: z.literal(true).optional(),
	}),
	processAlive: z.boolean(),
	cwd: z.string(),
	kind: SessionKind,
	/**
	 * The omp process this status comes from, new with each one the host's tab starts. A device re-attaching after a
	 * lost link keeps what it shows when this is the one it last saw; absent (an older host): treated as new.
	 */
	omp: z.string().optional(),
	hostTurn: HostCloseTurnSchema.optional(),
});
export type TabStatusArg = z.infer<typeof TabStatusArg>;

/** `run` event argument: the host's reading of the tab's turn (sidecar-run-state.ts), re-sent on every re-attach. */
export const TabRunArg = z.object({
	hostTurn: HostCloseTurnSchema.optional(),
	lastRun: z
		.object({ stopReason: z.string(), errorMessage: z.string().optional(), reply: z.string().optional() })
		.optional(),
	/** A run is on: a turn in front, or background work (subagents, async jobs) that keeps the session unsettled. */
	running: z.boolean(),
	/** A turn runs in front (`running` without it is background work). */
	turn: z.boolean(),
	compacting: z.boolean().optional(),
	/** How long ago the run started, by the host's clock (no clock between the two computers is shared). */
	elapsedMs: z.number().nonnegative().optional(),
	/**
	 * Stock's auto-retry saga the turn is in (sidecar-run-state.ts `RunReading.saga`): a device that joins mid-saga heard
	 * none of its `auto_retry_start`. An older device drops it.
	 */
	saga: z
		.object({
			attempt: z.number(),
			maxAttempts: z.number(),
			delayMs: z.number(),
			errorMessage: z.string(),
			elapsedMs: z.number().nonnegative(),
			ended: z.boolean(),
		})
		.optional(),
});
export type TabRunArg = z.infer<typeof TabRunArg>;

/** `resumeHandle` event argument: a non-OMP lane's `ResumeHandle` as the core wrote it, or null for none. */
export const TabResumeHandleArg = z
	.object({ backend: z.object({ kind: z.string() }).passthrough(), nativeId: z.string().min(1) })
	.passthrough()
	.nullable();

/** `session` event argument (SidecarSessionIdentity). */
export const TabSessionArg = z.object({
	sessionId: z.string().optional(),
	sessionFile: z.string().optional(),
	sessionName: z.string().optional(),
});

/**
 * `bridge` event argument. The live bridge client never crosses: the host
 * runs the `capabilities` probe itself and sends its `unavailable` list.
 */
export const TabBridgeArg = z.discriminatedUnion("connected", [
	z.object({ connected: z.literal(true), ompVersion: z.string(), unavailable: z.unknown().optional() }),
	z.object({ connected: z.literal(false), ompVersion: z.string(), error: z.string() }),
]);
export type TabBridgeArg = z.infer<typeof TabBridgeArg>;

/**
 * `openAsks` event argument: the blocking extension-UI requests (`BLOCKING_UI_METHODS`) the
 * host tab's omp has open, whole, as it raised them. The body stays unchecked like a forwarded
 * `extensionUi` frame's; only what the device keys its open set on is.
 */
export const TabOpenAsksArg = z.array(
	z.custom<ExtensionUIRequest>(value => {
		if (typeof value !== "object" || value === null) return false;
		const { type, id, method } = value as Record<string, unknown>;
		return (
			type === "extension_ui_request" &&
			typeof id === "string" &&
			typeof method === "string" &&
			BLOCKING_UI_METHODS[method] === true
		);
	}),
);

/**
 * `signIn` event argument: the provider sign-ins (`login` commands) the host's tab is running now, by
 * provider id. Sent when one starts, when one answers (`ended`, with its error or null when it
 * connected) and on every `tab.open` of a held tab: a device that lost the link mid-`login` learns from
 * it whether that sign-in still runs, which decides if its re-sent code paste is the login panel's or a
 * leftover.
 */
export const TabSignInArg = z.object({
	active: z.array(z.string()),
	ended: z.object({ providerId: z.string(), error: z.string().nullable() }).optional(),
});
export type TabSignInArg = z.infer<typeof TabSignInArg>;

/**
 * `scheduledRetry` event argument: the retry the host's TurnResume armed for a failed turn of the tab (the device's own
 * tab there: its wait for a provider's limit; a view: the window's tab it shows), or null when none holds. Time left,
 * not the host's clock (no clock between the two computers is shared): the device puts it on its own (`at` = its now +
 * `remainingMs`). `limit`: the wait is for a provider's limit (an older device reads it as a plain countdown).
 */
export const TabScheduledRetryArg = z
	.object({
		remainingMs: z.number().nonnegative(),
		attempt: z.number().int().positive(),
		limit: z.literal(true).optional(),
	})
	.nullable();
export type TabScheduledRetryArg = z.infer<typeof TabScheduledRetryArg>;

/** `cutOff` event argument: why the viewed window tab's cut-off turn waits for the person (IpcCutOff), or null. */
export const TabCutOffArg = z.enum(["off", "crash-loop", "failed"]).nullable();

export const TabOpenResult = z.object({
	/** Canonical cwd on the host. */
	cwd: z.string(),
	kind: SessionKind,
	/**
	 * The host still held this tab (a reconnect inside the grace period): it
	 * re-sent `status` and `openAsks`, and the sidecar keeps running — no `tab.start` needed.
	 */
	attached: z.boolean(),
	/** The device views a tab a window of the host owns (one omp, shared): closing it only leaves. */
	viewing: z.boolean().optional(),
});
export type TabOpenResult = z.infer<typeof TabOpenResult>;

/** Request: the tabs this host keeps for the asking device that no live connection holds and that still have work (`KeptTab`). */
export const KEPT_TABS_METHOD = "tabs.kept";

/**
 * A host tab that outlived its device's connection, still running a turn, settling (background work), waiting on an
 * ask, or held for the host's own connection. `rtab` is the id the device last gave it; `formerRtabs` the ones before
 * (a relaunched device's adoption re-keys it), newest first: the ids an agent of the device may still name it by.
 */
export const KeptTab = z.object({
	rtab: z.string().min(1).max(128),
	formerRtabs: z.array(z.string().min(1).max(128)),
	sessionPath: z.string().min(1),
	cwd: z.string(),
	kind: SessionKind,
	state: z.enum(["running", "settling", "asking", "waiting"]),
	title: z.string().optional(),
});
export type KeptTab = z.infer<typeof KeptTab>;

export const KeptTabsReply = z.object({ tabs: z.array(z.unknown()) });

/** RpcClient's default command timeout; the client waits this plus slack for `tab.command`. */
export const HOST_COMMAND_TIMEOUT_MS = 8_000;
/** Extra wait on top of a command's own timeout, covering the link round trip. */
export const LINK_SLACK_MS = 5_000;

const StringRecord = z.record(z.string(), z.string());
// Transport shape only: host ModelsConfigSchema is the authority for option values.
const ProviderApi = z.custom<CustomProviderApi>(value => typeof value === "string");
const Effort = z.custom<CustomModelEffort>(value => typeof value === "string");
const OptionalNumber = z.number().finite().optional();

const CustomProviderModelInputSchema = z.object({
	id: z.string().min(1),
	name: z.string().optional(),
	api: ProviderApi.optional(),
	baseUrl: z.string().optional(),
	reasoning: z.boolean().optional(),
	thinking: z
		.object({
			mode: z.custom<CustomModelThinkingMode>(value => typeof value === "string"),
			efforts: z.array(Effort),
			defaultLevel: Effort.optional(),
			supportsDisplay: z.boolean().optional(),
		})
		.optional(),
	input: z.array(z.enum(["text", "image"])).optional(),
	supportsTools: z.boolean().optional(),
	cost: z
		.object({ input: OptionalNumber, output: OptionalNumber, cacheRead: OptionalNumber, cacheWrite: OptionalNumber })
		.optional(),
	premiumMultiplier: OptionalNumber,
	contextWindow: OptionalNumber,
	maxTokens: OptionalNumber,
	omitMaxOutputTokens: z.boolean().optional(),
	headers: StringRecord.optional(),
});

/** `host.models.upsert` input: the Settings form's provider, checked before it touches the host's models.yml. */
export const CustomProviderInputSchema: z.ZodType<CustomProviderInput> = z.object({
	id: z.string().min(1).max(200),
	onlyIfAbsent: z.literal(true).optional(),
	api: ProviderApi,
	baseUrl: z.string(),
	apiKey: z.string().optional(),
	clearApiKey: z.boolean().optional(),
	auth: z.custom<NonNullable<CustomProviderInput["auth"]>>(value => typeof value === "string").optional(),
	authHeader: z.boolean().optional(),
	headers: StringRecord.optional(),
	discovery: z
		.object({
			type: z.custom<CustomProviderDiscoveryType>(value => typeof value === "string"),
			timeoutMs: OptionalNumber,
		})
		.optional(),
	disableStrictTools: z.boolean().optional(),
	transport: z.literal("pi-native").optional(),
	extraBody: z.record(z.string(), z.unknown()).optional(),
	models: z.array(CustomProviderModelInputSchema),
});

/** `host.models.override` entry: one model's overrides, checked before it touches the host's models.yml. */
export const ModelOverrideInputSchema: z.ZodType<ModelOverrideInput> = z.object({
	name: z.string().optional(),
	api: ProviderApi.optional(),
	reasoning: z.boolean().optional(),
	thinking: z
		.object({
			mode: z.custom<CustomModelThinkingMode>(value => typeof value === "string"),
			efforts: z.array(Effort).min(1),
			effortMap: z.record(z.string(), z.string()).optional(),
		})
		.optional(),
	contextWindow: OptionalNumber,
	maxTokens: OptionalNumber,
	replayReasoning: z.boolean().optional(),
});

/** `host.bench.run` options; benchmarkArgs bounds the numbers and selectors. */
export const BenchmarkOptionsSchema: z.ZodType<IpcBenchmarkRunOptions> = z.object({
	models: z.array(z.string()).max(8),
	profile: z.enum(["mix", "chat", "prefill", "generation"]),
	runs: z.number().int(),
	parallel: z.number().int(),
	maxTokens: z.number().int().optional(),
});

/** `host.accountRotation.*` reply: the host's pref and whether its omp can rotate evenly. */
export const AccountRotationStateSchema: z.ZodType<AccountRotationState> = z.object({
	mode: z.enum(ACCOUNT_ROTATION_MODES),
	evenSupported: z.boolean().nullable(),
});

/** `host.localEngines.*` reply: whether the host looks for local inference engines. */
export const LocalEngineDetectStateSchema: z.ZodType<LocalEngineDetectState> = z.object({ enabled: z.boolean() });

/** `host.creditSpend.*` reply: whether a spent plan on the host may run on credits and extra usage. */
export const CreditSpendStateSchema: z.ZodType<CreditSpendState> = z.object({ enabled: z.boolean() });

/** `host.modelSetup.status` reply: whether this device's research runs on the host, and its last tool call. */
export const ModelSetupStatusSchema: z.ZodType<ModelSetupStatus> = z.object({
	running: z.boolean(),
	startedAt: z.number().optional(),
	activity: z.object({ tool: z.string(), detail: z.string().optional() }).optional(),
});

const Mode = z.enum(["automatic", "relaunch", "manual"]);
const UpdateRelease = {
	version: z.string(),
	mode: Mode,
	summary: z.object({ en: z.string(), ko: z.string() }).optional(),
};
const UpdateStatusSchema: z.ZodType<UpdateStatus> = z.discriminatedUnion("state", [
	z.object({ state: z.literal("idle") }),
	z.object({ state: z.literal("checking") }),
	z.object({ state: z.literal("available"), ...UpdateRelease }),
	z.object({ state: z.literal("downloading"), ...UpdateRelease, percent: z.number() }),
	z.object({
		state: z.literal("downloaded"),
		...UpdateRelease,
		// The automatic install's countdown, so a paired computer shows the host's as the host does.
		restartAt: z.number().optional(),
		installing: z.literal(true).optional(),
	}),
	z.object({
		state: z.literal("not-available"),
		version: z.string(),
		// The host's Mac cannot run the newer release; its Settings row says so on a paired computer too.
		unsupportedSystem: z.object({ version: z.string(), minimumMacOS: z.string() }).optional(),
	}),
	z.object({
		state: z.literal("error"),
		message: z.string(),
		detail: z.string().optional(),
		showInBanner: z.boolean().optional(),
	}),
	z.object({ state: z.literal("auth-required"), reason: z.enum(["missing", "invalid", "denied"]) }),
]);

/** `host.desktop.*` reply: the host's Momo version, updater state and appearance prefs. */
export const HostDesktopStateSchema: z.ZodType<HostDesktopState> = z.object({
	version: z.string(),
	update: UpdateStatusSchema,
	appearance: z.object({ themeName: z.string().nullable(), language: z.string().nullable() }),
});

/** `host.ompUpdate.*` reply and `host.ompUpdate.changed` event: the host's own OmpUpdater state. */
export const OmpUpdateStateSchema: z.ZodType<OmpUpdateState> = z.object({
	enabled: z.boolean(),
	scheduled: z.boolean(),
	phase: z.enum(["idle", "checking", "updating"]),
	installed: z.string().nullable(),
	latest: z.string().nullable(),
	checkedAt: z.number().nullable(),
	updatedTo: z.string().nullable(),
	failure: z.object({ reason: z.enum(OMP_UPDATE_FAILURE_REASONS), detail: z.string().optional() }).nullable(),
	tested: z.string().optional(),
	verified: z.array(z.string()).optional(),
	held: z
		.object({
			version: z.string(),
			reason: z.enum(OMP_UPDATE_HOLD_REASONS),
			since: z.string().optional(),
		})
		.nullable()
		.optional(),
	stockAutoTaken: z.boolean().optional(),
});

const ScheduleDraftSchema = z.object({
	name: z.string().max(200),
	prompt: z.string().max(200_000),
	cwd: z.string().max(4096),
	frequency: ScheduleFrequencySchema,
	model: z.string().max(200).nullable(),
	autoApprove: z.boolean(),
	enabled: z.boolean(),
	thinking: ScheduleThinkingSchema.nullable().optional(),
	worktree: z.boolean().optional(),
});

const ScheduleId = z.string().min(1).max(200);

/** `host.schedules.command` params: one Settings › Schedules action on the host's own service. */
export const SchedulesCommandParams: z.ZodType<{ request: SchedulesRequest; requestId?: string }> = z.object({
	requestId: z.string().min(1).max(100).optional(),
	request: z.discriminatedUnion("action", [
		z.object({ action: z.literal("get") }),
		z.object({ action: z.literal("save"), id: ScheduleId.optional(), draft: ScheduleDraftSchema }),
		z.object({ action: z.literal("delete"), id: ScheduleId }),
		z.object({ action: z.literal("setEnabled"), id: ScheduleId, enabled: z.boolean() }),
		z.object({ action: z.literal("setPaused"), paused: z.boolean() }),
		z.object({ action: z.literal("runNow"), id: ScheduleId }),
		z.object({ action: z.literal("stop"), runId: ScheduleId }),
		z.object({ action: z.literal("rotateKey"), id: ScheduleId, keepOld: z.boolean() }),
		z.object({
			action: z.literal("setSecret"),
			id: ScheduleId,
			sender: z.enum(WEBHOOK_SENDERS).nullable(),
			secret: z.string().min(1).max(500).optional(),
		}),
		z.object({ action: z.literal("sampleCall"), id: ScheduleId }),
	]),
});

export const SchedulesLogParams = z.object({ runId: ScheduleId });
export const SchedulesCreateParams = z.object({ draft: ScheduleDraftSchema });
/** `host.bots.home {name}` → `{path, name}`: one of the host's bots by name, refused unless the asking device is in its reach. */
export const BotsHomeParams = z.object({ name: z.string().trim().min(1).max(200), fromBot: z.boolean().optional() });
/**
 * `host.bots.command {request}` returns SharedBots, a requested file, deletion counts or a proposed creation folder.
 * The host chooses every creation path. Imports, handovers and owner-only settings stay local.
 */
export const BotsCommandParams = z.object({
	request: z.looseObject({ action: z.string().min(1).max(64), answer: z.unknown().optional() }),
});
/** `host.bots.list {}` reply and a `host.bots.command` one: the host's bots and items at one version. */
export const SharedBotsSchema = z.looseObject({
	version: z.string().min(1),
	state: z.looseObject({
		bots: z.array(z.looseObject({ id: z.string() })),
		items: z.array(z.looseObject({ id: z.string() })),
	}),
});
/** The `host.bots.changed` event: what changed from the version `base`. */
export const SharedBotsDeltaSchema = z.looseObject({
	base: z.string().min(1),
	version: z.string().min(1),
	set: z.looseObject({
		bots: z.array(z.looseObject({ id: z.string() })),
		items: z.array(z.looseObject({ id: z.string() })),
	}),
	remove: z.looseObject({ bots: z.array(z.string()), items: z.array(z.string()) }),
});
/** The `host.bots.roomPost` event: a post of the host's bot `bot` in the device's group `room`, kept once by `id`. */
export const BotsRoomPostSchema = z.object({
	room: z.string().min(1).max(200),
	bot: z.string().min(1).max(200),
	text: z.string().min(1).max(20_000),
	id: z.string().min(1).max(200),
});

/** `host.schedules.command` reply and `host.schedules.changed` event: the host's schedules, runs and next starts. */
export const SchedulesStateSchema: z.ZodType<SchedulesState> = z.object({
	paused: z.boolean(),
	schedules: z.array(
		ScheduleDraftSchema.extend({
			id: z.string(),
			createdAt: z.string(),
			device: z.string().optional(),
			needsHostActivation: z.boolean().optional(),
			fired: z
				.object({ run: z.string(), at: z.string(), outcome: z.enum(["event_matched", "deadline_expired"]) })
				.optional(),
		}),
	),
	runs: z.array(ScheduleRunSchema),
	nextRuns: z.record(z.string(), z.string().nullable()),
	calls: z.record(z.string(), z.array(WebhookCallSchema)).optional(),
});

/** `host.schedules.create` reply: the id this save made and the state after it. */
export const ScheduleCreatedSchema: z.ZodType<ScheduleCreated> = z.object({
	id: z.string(),
	state: SchedulesStateSchema,
});

const ProjectPath = z.string().min(1).max(4096);
const ProjectOrder = z.array(ProjectPath);

/** A layout change a device sends; the host's core checks it again as it applies it (`crates/agent/src/prefs/sidebar.rs`). */
const SidebarLayoutChangeSchema = z.discriminatedUnion("op", [
	z.object({ op: z.literal("set-group-pinned"), cwd: ProjectPath, pinned: z.boolean() }),
	z.object({ op: z.literal("set-session-pinned"), path: ProjectPath, pinned: z.boolean() }),
	z.object({ op: z.literal("set-group-order"), order: ProjectOrder }),
	z.object({
		op: z.literal("set-session-order"),
		list: ProjectPath,
		order: ProjectOrder,
		move: z.object({ path: ProjectPath, over: ProjectPath }).optional(),
	}),
	z.object({ op: z.literal("set-sessions-archived"), ids: ProjectOrder, archived: z.boolean() }),
	z.object({
		op: z.literal("set-entry"),
		field: z.enum(SIDEBAR_ENTRY_FIELDS),
		key: ProjectPath,
		value: z.string().max(4096).nullable(),
	}),
	z.object({ op: z.literal("rename-project-group"), from: ProjectPath, to: z.string().max(4096).nullable() }),
]) satisfies z.ZodType<SidebarLayoutChange>;

/** `host.projects.command` params: the device's sidebar reads or edits the host's project list. */
export const ProjectsCommandParams: z.ZodType<{ request: SidebarProjectsRequest }> = z.object({
	request: z.discriminatedUnion("action", [
		z.object({ action: z.literal("get"), registeredOnly: z.boolean().optional() }),
		z.object({ action: z.literal("add"), path: ProjectPath }),
		z.object({ action: z.literal("remove"), path: ProjectPath }),
		z.object({ action: z.literal("layout"), change: SidebarLayoutChangeSchema }),
	]),
});

/** `host.projects.command` reply and `host.projects.changed` event. */
export const SidebarProjectsStateSchema: z.ZodType<SidebarProjectsState> = z.object({
	botsRoot: ProjectPath.optional(),
	projects: z.array(z.object({ path: ProjectPath, addedAt: z.number(), missing: z.literal(true).optional() })),
	removed: z.array(ProjectPath),
	// An older host sends none: its sessions then group by their own folder, as before.
	worktrees: z.record(ProjectPath, ProjectPath).default({}),
	worktreeKinds: z.record(ProjectPath, z.enum(["autopilot", "agent", "other"])).optional(),
	autopilotRuns: z.record(ProjectPath, z.object({ run: z.string().min(1), child: z.boolean() })).optional(),
	gone: z.array(ProjectPath).optional(),
	// Projects another local profile of the host owns: hidden from its section, as in its own sidebar.
	foreign: z.array(ProjectPath).optional(),
	layout: z
		.object({
			pinnedGroups: z.array(ProjectPath),
			pinnedSessions: z.array(ProjectPath),
			archivedSessions: z.array(ProjectPath),
			groupOrder: z.array(ProjectPath),
			sessionOrder: z.record(ProjectPath, z.array(ProjectPath)),
			// An older host sends none of the keyed entries.
			projectGroups: z.record(ProjectPath, z.string().max(4096)).optional(),
			projectColors: z.record(ProjectPath, z.string().max(4096)).optional(),
			projectEmoji: z.record(ProjectPath, z.string().max(4096)).optional(),
			sessionEmoji: z.record(ProjectPath, z.string().max(4096)).optional(),
			sessionParents: z.record(ProjectPath, z.string().max(4096)).optional(),
		})
		.optional(),
});

/**
 * `host.bridgeHealth.get` reply: the host's bridge self-check per omp version (bridge-health.ts `report`), and the
 * omp update it holds back.
 */
export const BridgeHealthReportSchema: z.ZodType<BridgeHealthReport> = z.object({
	results: z.array(
		z.object({
			ompVersion: z.string(),
			at: z.number(),
			ok: z.boolean(),
			running: z.number().int().nonnegative(),
			unavailable: z.array(z.object({ feature: z.string(), missing: z.array(z.string()) })),
			unreachable: z.string().optional(),
		}),
	),
	held: z
		.object({
			version: z.string(),
			reason: z.string(),
			since: z.string().optional(),
			installed: z.string().nullable(),
		})
		.optional(),
});

const ResourceProcessSchema = z.object({
	cpuPercent: z.number().nullable().optional(),
	pid: z.number(),
	ppid: z.number(),
	name: z.string(),
	bytes: z.number(),
	cpuMs: z.number().optional(),
	startedMs: z.number().optional(),
	omp: z.boolean(),
	stock: z.boolean().optional(),
});
const ResourceHistory = z.array(z.number()).catch([]);
const ResourceSessionSchema = z.object({
	rootOnly: z.boolean().optional(),
	cpuPercent: z.number().nullable().optional(),
	// A backend this release does not know draws no mark.
	backend: z
		.union([
			z.object({ kind: z.literal("omp") }),
			z.object({
				kind: z.literal("provider_cli"),
				provider: z.enum(["claude_code", "codex", "antigravity", "generic_pty"]),
			}),
			z.object({
				kind: z.literal("direct_api"),
				provider: z.enum(["anthropic", "open_ai", "google", "open_router", "open_ai_compatible"]),
			}),
		])
		.nullable()
		.optional()
		.catch(null),
	botId: z.string().nullable().optional(),
	tag: z.string(),
	tabId: z.string().optional(),
	sessionPath: z.string().optional(),
	cwd: z.string().optional(),
	label: z.string().optional(),
	ompPid: z.number().optional(),
	totalBytes: z.number(),
	ompBytes: z.number(),
	childrenBytes: z.number(),
	stockWorkerBytes: z.number(),
	totalCpuMs: z.number(),
	processCount: z.number(),
	childCount: z.number(),
	stockWorkerCount: z.number(),
	hasBlockingChildren: z.boolean(),
	overBudget: z.boolean(),
	topProcesses: z.array(ResourceProcessSchema),
	history: ResourceHistory,
});
const ResourceUsageSchema: z.ZodType<ResourceUsage> = z.object({
	systemBytes: z.number().nullable(),
	availableBytes: z.number().nullable().optional(),
	agentBytes: z.number(),
	terminalBytes: z.number(),
	ptys: z.array(
		z.object({
			id: z.string(),
			incarnation: z.string(),
			ownerLabel: z.string().nullable().optional(),
			workspace: z.string().nullable().optional(),
			owner: z.string(),
			session: z.string().nullable(),
			pid: z.number(),
			title: z.string(),
			shell: z.string(),
			cwd: z.string(),
			attached: z.boolean(),
			cpuPercent: z.number().nullable(),
			bytes: z.number(),
		}),
	),
	groups: z.array(
		z.object({
			key: z.string(),
			name: z.string(),
			bots: z.boolean(),
			cpuPercent: z.number().nullable(),
			bytes: z.number(),
			workspaces: z.array(z.number().int().nonnegative()),
		}),
	),
	sampledAtMs: z.number(),
	totalBytes: z.number(),
	workspaces: z.array(
		z.object({
			terminals: z.array(z.number().int().nonnegative()).optional(),
			cpuPercent: z.number().nullable().optional(),
			botId: z.string().nullable().optional(),
			path: z.string(),
			name: z.string(),
			repo: z.string().optional(),
			repoName: z.string().optional(),
			known: z.boolean(),
			bytes: z.number(),
			cpuMs: z.number(),
			processCount: z.number(),
			sessions: z.array(ResourceSessionSchema),
			history: ResourceHistory,
		}),
	),
	app: z.object({
		cpuPercent: z.number().nullable().optional(),
		pid: z.number().optional(),
		bytes: z.number(),
		processCount: z.number(),
		topProcesses: z.array(ResourceProcessSchema),
		history: ResourceHistory,
	}),
	closed: z.object({
		cpuPercent: z.number().nullable().optional(),
		bytes: z.number(),
		processCount: z.number(),
		groups: z.array(
			z.object({
				tag: z.string(),
				totalBytes: z.number(),
				totalCpuMs: z.number(),
				processCount: z.number(),
				topProcesses: z.array(ResourceProcessSchema),
			}),
		),
		history: ResourceHistory,
	}),
	history: ResourceHistory,
	ms: z.number(),
});

/** How long a device waits for `host.resources.get`: the host's own read (15 s) plus the link. */
export const HOST_RESOURCES_TIMEOUT_MS = 20_000;

/**
 * `host.resources.get` reply: the host's resources at a glance and, asked with `detail`, its whole reading. Null
 * when the host's core could not read its processes.
 */
export const MachineResourcesSchema: z.ZodType<MachineResources | null> = z
	.object({
		sampledAtMs: z.number(),
		cpuPercent: z.number().nullable(),
		momoBytes: z.number(),
		systemBytes: z.number().nullable(),
		availableBytes: z.number().nullable(),
		sessions: z.number().int().nonnegative(),
		usage: ResourceUsageSchema.optional(),
	})
	.nullable();

/** A host-level stats read waits for the host's own stats request (15 s) plus the link. */
export const HOST_STATS_TIMEOUT_MS = 20_000;

/** A file viewer read moves up to ~15 MB of base64 over the link; give it longer than a plain request. */
export const HOST_FS_READ_BINARY_TIMEOUT_MS = 60_000;

/** Standard base64 (what Buffer emits); a plain character class stays linear on a 15 MB string. */
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/;

/**
 * A file this device attaches to a prompt of a tab the host runs (`host.files.upload`): its bytes cross the link
 * once, base64 in one frame (`HOST_UPLOAD_FRAME_BYTES`), and land in the host's upload folder, where the agent reads it
 * by path. A larger file crosses in parts (`host.files.uploadPart`), in order, the last answering the path. Text files
 * go inline in the prompt instead and need none of this.
 */
export const HOST_UPLOAD_TIMEOUT_MS = 120_000;
export const HostUploadParams = z.object({
	name: z.string().min(1).max(1024),
	dataBase64: z
		.string()
		.max(Math.ceil(HOST_UPLOAD_FRAME_BYTES / 3) * 4)
		.regex(BASE64),
});
export const HostUploadReply = z.object({ path: z.string().min(1) });
export const HostUploadPartParams = z.object({
	/** Names the file the parts build, the sender's own random id. */
	upload: z.string().min(8).max(64),
	index: z.number().int().min(0),
	last: z.boolean(),
	name: z.string().min(1).max(1024),
	dataBase64: z
		.string()
		.max(Math.ceil(HOST_UPLOAD_PART_BYTES / 3) * 4)
		.regex(BASE64),
});
/** A part that is not the last answers how many bytes the host holds so far; the last one answers the path. */
export const HostUploadPartReply = z.union([HostUploadReply, z.object({ received: z.number().int() })]);

/** `host.fs.readRange` params beyond the fs root (`rtab?`, `cwd?`, which host-services adds): one bounded slice of a file. */
export const HostFsReadRangeParams = z.object({
	path: z.string().min(1),
	offset: z.number().int().min(0).max(HOST_DOWNLOAD_MAX_BYTES),
	length: z.number().int().min(0).max(HOST_DOWNLOAD_PART_BYTES),
});

/** `host.fs.readBinary` reply: IpcFsReadBinaryResult with `data` as base64, since the link carries JSON. */
export const HostFsReadBinaryReply = z.object({
	ok: z.boolean(),
	data: z
		.string()
		.regex(BASE64)
		.refine(data => data.length % 4 === 0, "base64 length"),
	mime: z.string().max(255),
	size: z.number().int().nonnegative(),
	truncated: z.boolean(),
	error: z.string().optional(),
	// A newer host may send a code this build does not know: keep the reply, drop the code.
	code: z.string().optional(),
});
export type HostFsReadBinaryReply = z.infer<typeof HostFsReadBinaryReply>;

/** Host side: the bytes go out as base64 without copying them first. */
export function encodeBinaryRead(result: IpcFsReadBinaryResult): HostFsReadBinaryReply {
	const { data, ...rest } = result;
	return { ...rest, data: Buffer.from(data.buffer, data.byteOffset, data.byteLength).toString("base64") };
}

/**
 * Client side: parse the host's reply and decode the base64 straight into an
 * exact-size Uint8Array (its own ArrayBuffer, so IPC clones only these bytes).
 * A malformed reply throws `remote_protocol` naming `method` (the readBinary shape serves `host.fs.readRange` too).
 */
export function decodeBinaryRead(raw: unknown, method = "host.fs.readBinary"): IpcFsReadBinaryResult {
	const parsed = HostFsReadBinaryReply.safeParse(raw);
	if (!parsed.success) throw codedError("remote_protocol", `Malformed ${method} reply`);
	const { data, code, ...rest } = parsed.data;
	const bytes = new Uint8Array(Buffer.byteLength(data, "base64"));
	Buffer.from(bytes.buffer).write(data, "base64");
	return { ...rest, data: bytes, ...(isIpcErrorCode(code) ? { code } : {}) };
}

/**
 * Sessions this computer's own person (or a device) deleted here (data: {@link SessionsDeletedReply}), sent to every
 * connected device as they are deleted: a device closes every tab it holds of them, asleep ones too, and records the
 * delete under this host. `sessions.deleted {paths}` answers, for the session paths a device's tabs on this host hold
 * (`SessionsDeletedParams`), which of them are deleted (the tombstones, `deleted-sessions.ts`), so a device that was
 * off the link at the delete learns it as its link comes up. An older host answers `unsupported` and sends no push;
 * an older device drops the event name.
 */
export const SESSIONS_DELETED_EVENT = "host.sessionsDeleted";
export const SESSIONS_DELETED_METHOD = "sessions.deleted";
export const SESSIONS_DELETED_MAX_PATHS = 2000;
export const SessionsDeletedParams = z
	.object({ paths: z.array(z.string().min(1).max(4096)).max(SESSIONS_DELETED_MAX_PATHS) })
	.strict();
/** `backend` (the push only): the backend whose native session id the paths are; the tombstones block only its session. */
export const SessionsDeletedReply = z.object({ paths: z.array(z.unknown()), backend: z.unknown().optional() });
