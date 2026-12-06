/**
 * Remote devices in the main process: both roles of this computer, over Tailscale only. The records, Tailscale's
 * side, the host's listener, rebind and gate, each known host's reconnecting client and the host's keep-awake run in
 * the core's devices instance (`crates/core/src/remote/devices/`, `sharing.ts` is its client); main mirrors its state
 * for the synchronous readers here and keeps what only it can say or do.
 *
 * Host (B): when prefs `remote.hostEnabled` is on, the core listens on this computer's tailnet addresses and lets in
 * the devices Tailscale vouches for (an allowed login, a node Mobile web's blocks do not hold, approved first when
 * "approve new devices" is on); `RemoteHost` here serves each device link's requests through `LocalHostServices`.
 *
 * Client (A): the computers of the tailnet are probed while a view watches them; Connect pins one and keeps a
 * RemoteClient to it, which the core reconnects at its node's current tailnet address. Tabs on a host are
 * RemoteSidecars created through `createSidecar` (the pool's factory calls it for a tab with a `device`); each
 * client's `tab.event`s are routed to its tabs by rtab, and its link state becomes their status. A host's
 * `sessions.changed`, and every link coming online, make the renderer refetch the session lists.
 *
 * The whole picture goes to every window as `remote:state` on each change.
 */

import { createHash } from "node:crypto";
import { hostname } from "node:os";
import path from "node:path";
import { z } from "zod";
import { pairedAccountRequest } from "../../shared/account-channels";
import { parseIpcAgentBackendId } from "../../shared/agent-backend-channels";
import { botRowOwners, orphanBotRow } from "../../shared/bot-row-owners";
import type { ItemChangeRequest, ItemChangeResult, SharedBotsDelta } from "../../shared/bots";
import { KEEP_AWAKE_WORKING_PREF } from "../../shared/desktop-prefs";
import { codedError, type IpcErrorCode, ipcErrorCode, isIpcErrorCode } from "../../shared/ipc-error-codes";
import {
	type HostView,
	IPC_EVENTS,
	type IpcAgentBackendId,
	type IpcHostOmpUpdate,
	type IpcHostSchedules,
	type IpcSessionLinksChanged,
	type IpcSessionsChanged,
	type RemoteDirListing,
	type RemoteOpenedTab,
	type RemoteState,
	type SessionInfo,
	type TailnetComputer,
} from "../../shared/ipc-types";
import {
	ItemChangeRequestSchema,
	ItemChangeResultSchema,
	type ItemsV2Reply,
	type ItemsV2Request,
	ItemsV2RequestSchema,
	parseItemsV2Reply,
	projectLegacyItemsV2,
} from "../../shared/items-v2";
import { allowedLogin } from "../../shared/mobile-web";
import type { OmpUpdateState } from "../../shared/omp-update";
import type { WorkerRoute } from "../../shared/orchestration";
import type { SchedulesState } from "../../shared/schedules";
import type { VersionedSessionList } from "../../shared/session-list-delta";
import { sessionPathOptionsForPlatform } from "../../shared/session-path-match";
import {
	applySummaryChange,
	type SummariesChanged,
	type SummaryDelta,
	type VersionedSummaries,
} from "../../shared/session-summary";
import {
	type IpcSidebarProjects,
	SIDEBAR_PROJECTS_STATE,
	type SidebarProjectsState,
} from "../../shared/sidebar-projects";
import type { HostBots, HostBotsUpdate } from "../bots";
import type { ModelWaitTracker } from "../model-wait-count";
import type { RelaySocket } from "../preview/relay-socket";
import type { ResumeMarker } from "../turn-resume";
import type { WebBlocks } from "../web/blocks-store";
import {
	AUTOPILOT_NOTICE_EVENT,
	AutopilotNoticeEvent,
	BOTS_EVENT,
	BOTS_ROOM_EVENT,
	BotsRoomPostSchema,
	DEVICE_ORDER_CHANGED,
	DEVICE_ORDER_EXCHANGE,
	DEVICE_RENAME_EVENT,
	DeviceNameSchema,
	HOST_NAME_EVENT,
	ITEMS_CHANGE_METHOD,
	ITEMS_V2_CHANGED,
	ITEMS_V2_METHOD,
	ItemsV2Changed,
	KEPT_TABS_METHOD,
	KeptTab,
	KeptTabsReply,
	MOBILE_WEB_LINK_EVENT,
	MOBILE_WEB_LINK_METHOD,
	MODEL_WAIT_EVENT,
	MODELS_CHANGED_EVENT,
	MobileWebLinkReply,
	NAME_METHODS,
	NameParams,
	OMP_UPDATE_EVENT,
	OmpUpdateStateSchema,
	PORT_TUNNEL_EVENT,
	PortTunnelEvent,
	PREVIEW_RELAY_EVENT,
	PROJECTS_EVENT,
	PreviewRelayEvent,
	REMOTE_OPENED_EVENT,
	REMOTE_OPENED_METHOD,
	RemoteOpenedReply,
	RemoteOpenedTabSchema,
	SCHEDULES_EVENT,
	SchedulesStateSchema,
	SESSION_LINKS_EVENT,
	SESSIONS_CHANGED_EVENT,
	SESSIONS_DELETED_EVENT,
	SESSIONS_DELETED_MAX_PATHS,
	SESSIONS_DELETED_METHOD,
	SessionsDeletedReply,
	SharedBotsDeltaSchema,
	SharedBotsSchema,
	SidebarProjectsStateSchema,
	SUMMARIES_EVENT,
	SUMMARIES_METHOD,
	SummaryDeltaSchema,
	TAB_EVENT,
	TabEventMessage,
	VersionedSummariesSchema,
} from "./app-protocol";
import { HELLO_CAPABILITIES, RemoteClient, RemoteError, type WakeTrigger } from "./client";
import { type HostMachineInfo, RemoteHost } from "./host-server";
import type { LocalHostServices } from "./host-services";
import { HostSessionList } from "./host-session-list";
import type { Identity } from "./identity";
import { ImageBlobCache } from "./image-blob-cache";
import { ItemChallenge, type PeerItemAsk, SharedArtifactAnswer, SharedArtifactRead } from "./item-work";
import { type KeepAwakeBlocker, KeepAwakePolicy } from "./keep-awake";
import { LinkRelaySocket } from "./link-relay-socket";
import { PeerQuota, type QuotaReservation } from "./peer-quota";
import type { PeerInfo } from "./peers-store";
import { DevicePortTunnels } from "./port-tunnels";
import { REFUSAL_CODES } from "./protocol";
import { PendingTabCloses, RemoteSidecar, type RemoteSidecarOptions } from "./remote-sidecar";
import { SharingCore, type SharingSnapshot, type TailnetAccess } from "./sharing";
import { TranscriptCache } from "./transcript-cache";

const ModelWaitCountsSchema = z.object({ counts: z.record(z.string(), z.number().int().nonnegative()) });
const RenamePayload = z.object({ deviceId: z.string().min(1), name: z.string() });
/** Usage counters reach the Settings view at most this often. */
const QUOTA_BROADCAST_MS = 1_000;
const Limit = z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER).optional();
const PeerLimitsPayload = z.object({
	deviceId: z.string().min(1),
	limits: z.object({ requestsPerDay: Limit, tokensPerDay: Limit }),
});

const HOST_ENABLED_KEY = "remote.hostEnabled";
const DEVICE_NAME_KEY = "remote.deviceName";
/** The one "approve new devices" switch, shared with Mobile web (`MOBILE_WEB_PREFS.confirmNewDevices`, written there). */
const CONFIRM_KEY = "mobileWeb.confirmNewDevices";
/** When code-paired hosts were matched to tailnet nodes (epoch ms); unset = not yet. */
const MIGRATED_KEY = "remote.tailnetMigratedAt";
/** Names of code-paired hosts that were not found on the tailnet and were forgotten (until the user read it). */
const FORGOTTEN_KEY = "remote.forgottenHosts";

/** A refusal (or this side's verdict) as the error code the renderer localizes. */
function remoteErrorCode(code: string): IpcErrorCode {
	const mapped = `remote_${code}`;
	if ((REFUSAL_CODES as readonly string[]).includes(code) && isIpcErrorCode(mapped)) return mapped;
	return code === "unreachable" ? "remote_unreachable" : "remote_protocol";
}

export interface RemoteDevicesDeps {
	userData: string;
	/** This computer's remote identity, loaded by the core before the devices start (`loadIdentity`). */
	identity: Identity;
	appVersion: string;
	prefs: { get(key: string): unknown; set(key: string, value: unknown): void };
	deviceOrderStore: RemoteDevicesDeps["prefs"];
	/** Send to every window. */
	broadcast: (channel: string, data: unknown) => void;
	/** Host role services (this machine's sidecars, sessions, files). */
	services: LocalHostServices;
	/** Receives a paired host's own count of the sessions waiting on each provider (model-wait-count.ts). */
	modelWait?: Pick<ModelWaitTracker, "setHostCounts">;
	/** Machine part of the host hello. */
	machineInfo: () => HostMachineInfo;
	/** Status message of a tab whose host is unreachable, in the UI language. */
	offlineMessage: () => string;
	/** Status message of a host tab whose host leaves its start unanswered for now, naming the host, in the UI language. */
	unansweredMessage: (device: string) => string;
	/** A host tab's bring-up step, for the runtime log (`remote-tab`). */
	logTab?: RemoteSidecarOptions["log"];
	/**
	 * A host tab's browser sign-in comes back through this computer's loopback (sign-in-relay.ts): the browser page's
	 * words, naming the host, when the host could not take the callback. Absent: no stand-in.
	 */
	signInRelay?: { failure: (device: string) => { title: string; message: string }; port?: number };
	/** An approved quit leaves interrupted work to continue: host tabs are left running, not closed (`keepOnHost`). */
	keepHostTabsOnQuit?: () => boolean;
	/** Electron `powerSaveBlocker` held while devices use this computer. */
	powerSaveBlocker: KeepAwakeBlocker;
	tailnet: TailnetAccess;
	/** Tailscale logins allowed to use this computer: Mobile web's list (one list for both). */
	allowedUsers: () => readonly string[];
	/** This computer's own login, read from Tailscale: allowed by default (Mobile web keeps the list). */
	adoptLogin: (login: string) => void;
	/** Mobile web's blocks (by Tailscale node): a blocked node is refused here too. Null before they exist. */
	blocks: () => WebBlocks | null;
	/** Ask on this computer whether a new device may use it (only while "approve new devices" is on). */
	confirm: (details: { name: string; login: string; ip: string; nodeName: string | null }) => Promise<boolean>;
	/** Get Tailscale going: Mobile web's own install and start-the-app steps. */
	tailscaleAction: (action: "install" | "start-app") => Promise<void>;
	/**
	 * Tests only (an unpackaged build with `MOMO_TEST_REMOTE_LOOPBACK=1`): a loopback address counts as a tailnet
	 * address, so two apps on one machine can share through the fake Tailscale CLI.
	 */
	loopback?: boolean;
	/** A line in the runtime log (`source: "remote"`). */
	log?: (event: string, details: Record<string, unknown>) => void;
	/** A host link's transitions and the host role's connections (`remote-link`; no addresses or keys). */
	logLink?: (event: string, details: Record<string, unknown>) => void;
	/** The core's bots across paired computers: a host's copy is told to it. Null until the control tools exist. */
	bots?: () =>
		| (Pick<HostBots, "remote" | "roomPost" | "cached"> & Partial<Pick<HostBots, "ownerGrantsPeerItem">>)
		| null;
}

/** A host whose link is down: no summaries of it, so its rows show no live state rather than stale state. */
const OFFLINE_SUMMARIES: VersionedSummaries = { version: "offline", sessions: [] };

interface HostLink {
	client: RemoteClient;
	itemsEpoch: number;
	itemsMode?: "legacy" | "v2";
	itemsFeedRequested?: boolean;
	mirrorVersion?: string;
	mirrorReading?: boolean;
	mirrorDirty?: boolean;
	legacyReady?: boolean;
	legacyPull?: Promise<z.infer<typeof SharedBotsSchema>>;
	/** rtab → tab on this host. */
	tabs: Map<string, RemoteSidecar>;
	/** Tabs closed here while the host was unreachable; it is told when the link is back. */
	closes: PendingTabCloses;
	/** The host's session list, one copy for every window here that shows it. */
	sessions: HostSessionList;
	/** What the host built of its sessions' live state (`host.summaries`); unset while offline or from an older host. */
	summaries?: VersionedSummaries;
	/** The tabs the host's windows hold on a paired device that its sessions opened (`host.remoteOpened`). */
	remoteOpened?: RemoteOpenedTab[];
	/** The host's Mobile web address (`host.mobileWeb.link`); unset while offline, not serving, or from an older host. */
	webUrl?: string;
	/** Open agent-browsing tunnels to this host's tab relays, by rtab (`previewRelay`). */
	relays: Map<string, LinkRelaySocket>;
}

function unknownMethod(error: unknown, method: string): boolean {
	return (
		error instanceof RemoteError &&
		error.code === "unsupported" &&
		error.message === `[unsupported] Unknown method ${method}`
	);
}

export class RemoteDevices {
	readonly #deps: RemoteDevicesDeps;
	readonly #identity: Identity;
	readonly #sharing: Promise<SharingCore>;
	/** The core's devices instance once open; its snapshot is what the synchronous readers here read. */
	#core: SharingCore | null = null;
	readonly #quota: PeerQuota;
	/** Every host's subagent pictures this device read, by content address: one folder for all tabs and hosts. */
	readonly #imageBlobs: ImageBlobCache;
	/** Every host's transcripts this device read (subagent journals, tail pages): one folder for all tabs and hosts. */
	readonly #transcripts: TranscriptCache;
	readonly #links = new Map<string, HostLink>();
	readonly #mirrorWrites = new Map<string, Promise<{ applied: boolean }>>();
	readonly #itemsListeners = new Set<(device: string, reseed: boolean) => void>();
	#legacyBotsDemand = false;
	/** Stand-ins here for the dev servers of host tabs (`hostPort`). */
	readonly #ports = new DevicePortTunnels(deviceId =>
		this.#links.has(deviceId) ? (method, params) => this.request(deviceId, method, params) : null,
	);
	#host: RemoteHost | null = null;
	#disposed = false;
	readonly #keepAwake: KeepAwakePolicy;
	readonly #unwatchRunning: () => void;
	#quotaTimer: NodeJS.Timeout | undefined;
	/** The device name the core was told last. */
	#toldName: string;
	readonly #hostOnline = new Set<(deviceId: string) => void>();
	readonly #autopilotNotices = new Set<(hostId: string, notice: AutopilotNoticeEvent) => void>();
	readonly #hostProjects = new Set<(hostId: string, state: SidebarProjectsState) => void>();
	readonly #hostSessionsDeleted = new Set<(hostId: string, paths: string[], backend?: IpcAgentBackendId) => void>();

	constructor(deps: RemoteDevicesDeps) {
		this.#deps = deps;
		this.#identity = deps.identity;
		const folds = deps.prefs.get("sidebarFolds");
		this.#imageBlobs = new ImageBlobCache(path.join(deps.userData, "remote-image-blobs"));
		this.#transcripts = new TranscriptCache(path.join(deps.userData, "remote-transcripts"));
		this.#keepAwake = new KeepAwakePolicy({
			blocker: deps.powerSaveBlocker,
			onChange: () => this.#broadcastState(),
		});
		this.#toldName = this.deviceName();
		this.#sharing = SharingCore.open({
			identity: deps.identity,
			userData: deps.userData,
			orderStore: deps.deviceOrderStore,
			legacyOrder: folds && typeof folds === "object" && "deviceOrder" in folds ? folds.deviceOrder : undefined,
			appVersion: deps.appVersion,
			name: this.#toldName,
			tailnet: deps.tailnet,
			policy: who => ({
				allowedUsers: deps.allowedUsers(),
				blocked: Boolean(deps.blocks()?.check(who)),
			}),
			admit: (visitor, name) =>
				deps.prefs.get(CONFIRM_KEY) !== true
					? Promise.resolve(true)
					: deps.confirm({ name, login: visitor.login, ip: visitor.ip, nodeName: visitor.nodeName }),
			loopback: deps.loopback === true,
			traffic: deps.logLink !== undefined,
			keepAwake: () => this.#keepAwake.policyId(),
			keepAwakeEnabled: this.#keepAwakeEnabled(),
			migratedAt: typeof deps.prefs.get(MIGRATED_KEY) === "number" ? (deps.prefs.get(MIGRATED_KEY) as number) : null,
			...(deps.log ? { log: deps.log } : {}),
			onState: () => this.#told(),
			onComputers: computers => this.#deps.broadcast(IPC_EVENTS.REMOTE_TAILNET, computers),
			onAdoptLogin: login => this.#deps.adoptLogin(login),
			onMigrated: migration => this.#migrated(migration),
		}).then(sharing => {
			this.#core = sharing;
			this.#told();
			return sharing;
		});
		this.#unwatchRunning = deps.services.onRunningChange(() => {
			this.#core?.configure({ running: this.#deps.services.runningPeers().length > 0 });
			this.#broadcastState();
		});
		// Usage is written per assistant message; the Settings view needs only a settled count.
		this.#quota = new PeerQuota("peers", deps.userData, () => this.#quotaChanged());
		deps.services.attachQuota(this.#quota);
	}

	/** Resolves once the core's devices instance is open and its records are mirrored here. */
	async ready(): Promise<void> {
		await this.#sharing;
	}

	/** Launch: the host role per prefs, a link to every known host, and the Tailscale poll. */
	start(): void {
		const sharing = this.#core;
		const failed = (error: unknown) =>
			console.warn(`[remote] devices failed to start: ${error instanceof Error ? error.message : String(error)}`);
		if (!sharing) {
			void this.#sharing.then(() => this.start(), failed);
			return;
		}
		if (this.#disposed) return;
		if (this.#deps.prefs.get(HOST_ENABLED_KEY) === true) void this.#startHost();
		for (const host of sharing.snapshot.hosts) this.#link(host.deviceId);
		sharing.start().catch(failed);
	}

	/**
	 * The computer or the network may have changed (wake from sleep, unlock, the network back, a window in front):
	 * every host link checks that it is alive, or retries now when it is not (`RemoteClient.wake`).
	 */
	wake(trigger: WakeTrigger): void {
		for (const link of this.#links.values()) link.client.wake(trigger);
	}

	#keepAwakeEnabled(): boolean {
		return this.#deps.prefs.get(KEEP_AWAKE_WORKING_PREF) !== false;
	}

	/** The core told what changed: the windows are told, a new tailnet name is passed on. */
	#told(): void {
		const name = this.deviceName();
		if (this.#core && name !== this.#toldName) {
			this.#toldName = name;
			this.#core?.configure({ name });
		}
		this.#broadcastState();
	}

	/** Code-paired hosts were matched to nodes once: remembered, and the ones not found named once. */
	#migrated(migration: { at: number; forgotten: string[]; removed: string[] }): void {
		for (const deviceId of migration.removed) this.#unlink(deviceId);
		this.#deps.prefs.set(MIGRATED_KEY, migration.at);
		if (migration.forgotten.length > 0) {
			this.#deps.prefs.set(FORGOTTEN_KEY, migration.forgotten);
			this.#deps.log?.("migration", { forgotten: migration.forgotten.length });
		}
	}

	#snapshot(): SharingSnapshot | null {
		return this.#core?.snapshot ?? null;
	}

	/** The devices that use this computer, as the core told them last. */
	#peerList(): PeerInfo[] {
		return this.#snapshot()?.peers ?? [];
	}

	#peer(deviceId: string): PeerInfo | undefined {
		return this.#peerList().find(peer => peer.deviceId === deviceId);
	}

	state(): RemoteState {
		const host = this.#host;
		const versions = new Map((host?.connections() ?? []).map(peer => [peer.deviceId, peer.appVersion]));
		const online = new Set(versions.keys());
		const using = new Set([...online, ...this.#deps.services.runningPeers()]);
		const peers = this.#peerList();
		const forgotten = this.#deps.prefs.get(FORGOTTEN_KEY);
		const hosts = this.#snapshot()?.hosts ?? [];
		return {
			tailnet: this.#snapshot()?.phase ?? "not-running",
			host: {
				enabled: this.#deps.prefs.get(HOST_ENABLED_KEY) === true,
				name: this.deviceName(),
				port: host?.port ?? null,
				addresses: host?.addresses() ?? [],
				listenError: host?.listenError ?? null,
				peers: peers.map(peer => {
					const quota = this.#quota.view(peer.deviceId);
					return {
						deviceId: peer.deviceId,
						name: peer.name,
						login: peer.login,
						online: online.has(peer.deviceId),
						appVersion: versions.get(peer.deviceId) ?? null,
						lastSeenAt: peer.lastSeenAt ?? null,
						limits: quota?.limits ?? {},
						usage: quota?.usage ?? { requests: 0, tokens: 0 },
					};
				}),
				keepAwake: this.#deps.prefs.get(KEEP_AWAKE_WORKING_PREF) !== false,
				keepingAwake: this.#keepAwake.held,
				usedBy: peers.filter(peer => using.has(peer.deviceId)).map(peer => peer.name),
			},
			...(this.#core ? { deviceSectionOrder: this.#core.snapshot.deviceSectionOrder } : {}),
			hosts: hosts.map(paired => this.#hostView(paired.deviceId) ?? toHostView(paired.deviceId, paired.name)),
			forgotten: Array.isArray(forgotten) ? forgotten.filter(name => typeof name === "string") : [],
			appVersion: this.#deps.appVersion,
		};
	}

	deviceName(): string {
		const stored = this.#deps.prefs.get(DEVICE_NAME_KEY);
		if (typeof stored === "string" && stored.trim()) return stored;
		return this.#snapshot()?.tailnetName ?? hostname().replace(/\.local$/i, "");
	}

	/** This computer's Momo device id (what the computers it shares with know it by). */
	get deviceId(): string {
		return this.#identity.deviceId;
	}

	/** A device may still use this computer: paired here and its Tailscale node (or login) not blocked. */
	allowsPeer(deviceId: string): boolean {
		const peer = this.#peer(deviceId);
		if (!peer) return false;
		return !this.#deps.blocks()?.check({ nodeId: peer.nodeId, login: peer.login });
	}

	allowsItemPeer(peer: PeerInfo): boolean {
		const pinned = this.#peer(peer.deviceId);
		const blocks = this.#deps.blocks();
		return (
			!!pinned &&
			this.#deps.prefs.get(HOST_ENABLED_KEY) === true &&
			blocks !== null &&
			!!peer.nodeId &&
			!!peer.login &&
			pinned.staticPub === peer.staticPub &&
			pinned.nodeId === peer.nodeId &&
			pinned.login === peer.login &&
			allowedLogin(this.#deps.allowedUsers(), peer.login) &&
			!blocks.check({ nodeId: peer.nodeId, login: peer.login })
		);
	}

	checkPeerItem(ask: PeerItemAsk): Promise<boolean> {
		return this.#deps.services.checkPeerItem(ask);
	}

	/** The hosts this computer is connected to now. */
	onlineHosts(): string[] {
		return [...this.#links].filter(([, link]) => link.client.state === "online").map(([deviceId]) => deviceId);
	}

	/** Called each time a link to a host comes up. */
	/** A paired host's Autopilot run this device started or shows stopped, ended or released. */
	onAutopilotNotice(listener: (hostId: string, notice: AutopilotNoticeEvent) => void): () => void {
		this.#autopilotNotices.add(listener);
		return () => this.#autopilotNotices.delete(listener);
	}

	onHostOnline(listener: (deviceId: string) => void): () => void {
		this.#hostOnline.add(listener);
		return () => this.#hostOnline.delete(listener);
	}

	/** A paired host's sidebar project list changed (`host.projects.changed`), after the windows were told. */
	onHostProjects(listener: (hostId: string, state: SidebarProjectsState) => void): () => void {
		this.#hostProjects.add(listener);
		return () => this.#hostProjects.delete(listener);
	}

	async setHostEnabled(enabled: boolean): Promise<RemoteState> {
		this.#deps.prefs.set(HOST_ENABLED_KEY, enabled === true);
		if (enabled === true) await this.#startHost();
		else await this.#stopHost();
		return this.#broadcastState();
	}

	async setDeviceSectionOrder(order: unknown): Promise<void> {
		const sharing = await this.#sharing;
		if (await sharing.editOrder("set", order)) this.#deviceOrderChanged();
	}

	#deviceOrderChanged(except?: string): void {
		this.#host?.deviceOrderChanged(except);
		for (const [id, link] of this.#links) {
			if (id !== except && link.client.state === "online") void this.#exchangeDeviceOrder(id, link);
		}
	}

	async #exchangeDeviceOrder(id: string, link: HostLink): Promise<void> {
		try {
			const sharing = await this.#sharing;
			const reply = await link.client.request(DEVICE_ORDER_EXCHANGE, sharing.orderRows);
			const current = () => this.#links.get(id) === link && link.client.state === "online";
			if (await sharing.editOrder("merge", reply, current)) this.#deviceOrderChanged(id);
		} catch (error) {
			// An older host does not exchange ranks; a dropped link exchanges on reconnect.
			if (!(error instanceof RemoteError)) console.warn("[remote] could not apply the sidebar device order", error);
		}
	}

	/**
	 * This computer's one device name: saved, announced to every device connected to it (`host.name`) and
	 * to every host it is connected to (`peer.name`). Offline ones learn it from the next hello.
	 */
	setDeviceName(name: unknown): RemoteState {
		const parsed = DeviceNameSchema.safeParse(name);
		if (!parsed.success) throw codedError("invalid_name", "Invalid device name");
		const next = parsed.data;
		if (next !== this.deviceName()) {
			this.#deps.prefs.set(DEVICE_NAME_KEY, next);
			this.#toldName = next;
			this.#core?.configure({ name: next });
			this.#host?.announceName();
			for (const link of this.#links.values()) {
				if (link.client.state === "online") {
					link.client.request(NAME_METHODS.peerName, { name: next }).catch(() => {});
				}
			}
		}
		return this.#broadcastState();
	}

	/** Rename a known host: it sets its own name (`host.rename`) and announces it back. */
	async renameHost(payload: unknown): Promise<RemoteState> {
		const { deviceId, name } = parseRename(payload);
		await this.request(deviceId, NAME_METHODS.hostRename, { name });
		this.#links.get(deviceId)?.client.hostRenamed(name);
		return this.#broadcastState();
	}

	/** Rename a device that uses this computer: it is asked to rename itself, so it must be connected. */
	renamePeer(payload: unknown): RemoteState {
		const { deviceId, name } = parseRename(payload);
		if (!this.#peer(deviceId)) throw codedError("remote_unknown_device", "Unknown device");
		if (!this.#host?.askPeerRename(deviceId, name)) {
			throw codedError("remote_offline", "The device must be connected to rename it");
		}
		return this.state();
	}

	/** General's keep-awake switch changed: the host's blocker follows it at once. */
	keepAwakeChanged(): void {
		this.#core?.configure({ keepAwakeEnabled: this.#keepAwakeEnabled() });
		this.#broadcastState();
	}

	/** Forget a device: it may come back while its login is allowed (a block keeps it out). */
	async revokePeer(deviceId: unknown): Promise<RemoteState> {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		if (this.#host) await this.#host.revoke(deviceId);
		else await (await this.#sharing).revoke(deviceId);
		this.#deps.services.dropPeer(deviceId);
		return this.#broadcastState();
	}

	/** Keep a device out: block its node (its login when it never bound one), then forget it. */
	async blockPeer(deviceId: unknown): Promise<RemoteState> {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		const peer = this.#peer(deviceId);
		if (!peer) throw codedError("remote_unknown_device", "Unknown device");
		const blocks = this.#deps.blocks();
		if (!blocks) throw codedError("remote_tailscale_off", "Blocks are not available yet");
		if (peer.nodeId) {
			blocks.add({ scope: "node", key: peer.nodeId, name: peer.name, tailscaleLogin: peer.login });
		} else if (peer.login) {
			blocks.add({ scope: "login", key: peer.login, name: peer.name, tailscaleLogin: peer.login });
		}
		return this.revokePeer(deviceId);
	}

	/** Daily model-use limits for a device (D65); `{}` removes them. */
	setPeerLimits(payload: unknown): RemoteState {
		const parsed = PeerLimitsPayload.safeParse(payload);
		if (!parsed.success) throw codedError("remote_unknown_device", "Invalid device limits");
		if (!this.#quota.setLimits(parsed.data.deviceId, parsed.data.limits)) {
			throw codedError("remote_unknown_device", "Unknown device");
		}
		this.#deps.services.observeBotHomes(parsed.data.deviceId);
		return this.#broadcastState();
	}

	/** Count one of a device's daily model requests on this computer outside a link call: a schedule it saved here starting. */
	reserveModelRequest(deviceId: string, reservationId: string): QuotaReservation {
		return this.#quota.reserve(deviceId, 1, reservationId);
	}

	remember(deviceId: string, reservationId: string): boolean {
		return this.#quota.remember(deviceId, reservationId);
	}

	/** A view shows (`true`) or stops showing the tailnet's computers; resolves with what is known now. */
	async watchTailnet(watcher: number, on: unknown): Promise<TailnetComputer[]> {
		return (await this.#sharing).watch(watcher, on === true);
	}

	/** Connect to a computer of the tailnet by its Tailscale node; pins its key (`key_mismatch` for another one). */
	async connect(nodeId: unknown): Promise<HostView> {
		if (typeof nodeId !== "string" || !nodeId) throw codedError("remote_unreachable", "Missing computer");
		const answer = await (await this.#sharing).connect(nodeId, HELLO_CAPABILITIES);
		if ("failed" in answer) {
			const { code, message } = answer.failed;
			throw codedError(code === "tailscale_off" ? "remote_tailscale_off" : remoteErrorCode(code), message);
		}
		const paired = answer.host;
		// Its open tabs go on over the new link: left on the closed one they read "offline" while the host is online.
		const old = this.#links.get(paired.deviceId)?.tabs;
		const tabs = old ? [...old] : [];
		// Taken off the old link first, so its close does not show them offline for the moment of the swap.
		old?.clear();
		this.#unlink(paired.deviceId);
		this.#link(paired.deviceId, paired);
		const link = this.#links.get(paired.deviceId);
		if (link)
			for (const [rtab, tab] of tabs) {
				link.tabs.set(rtab, tab);
				tab.relink(link.client);
			}
		this.#broadcastState();
		return this.#hostView(paired.deviceId) ?? toHostView(paired.deviceId, paired.name);
	}

	async tailscaleAction(action: unknown): Promise<RemoteState> {
		if (action !== "install" && action !== "start-app") throw new Error("Unknown Tailscale action");
		await this.#deps.tailscaleAction(action);
		await (await this.#sharing).poll();
		return this.state();
	}

	dismissForgotten(): RemoteState {
		this.#deps.prefs.set(FORGOTTEN_KEY, []);
		return this.#broadcastState();
	}

	async removeHost(deviceId: unknown): Promise<RemoteState> {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		this.#unlink(deviceId);
		await this.#tellBots(deviceId, { forget: true });
		await (await this.#sharing).removeHost(deviceId);
		this.#deps.broadcast(IPC_EVENTS.SESSIONS_CHANGED, { device: deviceId } satisfies IpcSessionsChanged);
		return this.#broadcastState();
	}

	listDirs(deviceId: unknown, path: unknown, query: unknown): Promise<RemoteDirListing> {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		return this.request<RemoteDirListing>(deviceId, "fs.listDirs", {
			...(typeof path === "string" && path ? { path } : {}),
			...(typeof query === "string" && query.trim() ? { query } : {}),
		});
	}

	pairedAccounts(raw: unknown): Promise<unknown> {
		if (!raw || typeof raw !== "object" || !("device" in raw) || typeof raw.device !== "string" || !raw.device)
			throw new Error("Missing target device");
		return this.request(raw.device, "host.accounts", pairedAccountRequest(raw), 120_000);
	}

	/**
	 * One host-level request on a known host. Failures surface as coded errors: `remote_offline` while the link
	 * is down, `remote_timeout` when the host did not answer in time (it may still have done it), `remote_unknown_device`
	 * for a host this device does not know, and the host's own code otherwise.
	 */

	async request<T>(deviceId: string, method: string, params: unknown, timeoutMs?: number): Promise<T> {
		const link = this.#links.get(deviceId);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		try {
			return await link.client.request<T>(method, params, timeoutMs);
		} catch (error) {
			if (!(error instanceof RemoteError)) throw error;
			if (error.code === "remote_offline") throw codedError("remote_offline", error.message);
			if (error.code === "timeout" && !/\[[a-z_]+\] /.test(error.message))
				throw codedError("remote_timeout", error.message);
			// The host's `[code] message` already carries its code; a bare known code gets the marker.
			if (!/\[[a-z_]+\] /.test(error.message) && isIpcErrorCode(error.code))
				throw codedError(error.code, error.message);
			throw new Error(error.message);
		}
	}

	/** A paired host's whole session list with this computer's version of it (the copy every window here shares). */
	hostSessions(deviceId: string): Promise<VersionedSessionList> {
		const link = this.#links.get(deviceId);
		if (!link) return Promise.reject(codedError("remote_unknown_device", "The device is not paired"));
		return link.sessions.current();
	}

	/** A paired host's sessions, tagged with it: the global list from the shared copy, a folder's from the host. */
	async listHostSessions(deviceId: string, scope: "local" | "global", cwd?: string): Promise<SessionInfo[]> {
		if (scope === "global") return (await this.hostSessions(deviceId)).sessions;
		const sessions = await this.request<SessionInfo[]>(deviceId, "sessions.list", { scope, cwd });
		return sessions.map(info => ({ ...info, device: deviceId }));
	}

	/** A request changed the host's sessions (a delete, a move, a rename): the next read asks the host, not the copy. */
	hostSessionsStale(deviceId: string): void {
		this.#links.get(deviceId)?.sessions.stale();
	}

	/**
	 * A turn this computer ran for a device when it last crashed or quit (turn-resume.ts): its tab again, waiting
	 * for the device to reconnect. Null while hosting is off or the device is no longer known.
	 */
	reviveHostTab(deviceId: string, marker: ResumeMarker): string | null {
		if (this.#deps.prefs.get(HOST_ENABLED_KEY) !== true) return null;
		const peer = this.#peer(deviceId);
		return peer ? this.#deps.services.reviveTab(peer, marker) : null;
	}

	/**
	 * The tabs a paired host keeps running for this computer that no connection holds (`tabs.kept`), the ones that
	 * still have work. Null from a host that does not know the method (an older Momo); an entry this side cannot
	 * read is left out.
	 */
	async keptTabs(deviceId: string): Promise<KeptTab[] | null> {
		let reply: unknown;
		try {
			reply = await this.request<unknown>(deviceId, KEPT_TABS_METHOD, {});
		} catch (error) {
			if (ipcErrorCode(error) === "unsupported") return null;
			throw error;
		}
		const parsed = KeptTabsReply.safeParse(reply);
		if (!parsed.success) return null;
		return parsed.data.tabs.flatMap(entry => {
			const tab = KeptTab.safeParse(entry);
			return tab.success ? [tab.data] : [];
		});
	}

	/**
	 * Which of `paths` (session paths on the host, the ones this computer's tabs on it hold) the host has deleted
	 * (`sessions.deleted`). Null from a host that does not know the method (an older Momo).
	 */
	async deletedOnHost(deviceId: string, paths: readonly string[]): Promise<string[] | null> {
		const deleted: string[] = [];
		for (let at = 0; at < paths.length; at += SESSIONS_DELETED_MAX_PATHS) {
			let reply: unknown;
			try {
				reply = await this.request<unknown>(deviceId, SESSIONS_DELETED_METHOD, {
					paths: paths.slice(at, at + SESSIONS_DELETED_MAX_PATHS),
				});
			} catch (error) {
				if (ipcErrorCode(error) === "unsupported") return null;
				throw error;
			}
			const parsed = SessionsDeletedReply.safeParse(reply);
			if (!parsed.success) return null;
			for (const path of parsed.data.paths) if (typeof path === "string") deleted.push(path);
		}
		return deleted;
	}

	/** The sessions a paired host deleted (`host.sessionsDeleted`), as its person deletes them. */
	onHostSessionsDeleted(listener: (hostId: string, paths: string[], backend?: IpcAgentBackendId) => void): () => void {
		this.#hostSessionsDeleted.add(listener);
		return () => this.#hostSessionsDeleted.delete(listener);
	}

	#sessionsDeleted(hostId: string, raw: readonly unknown[], rawBackend?: unknown): void {
		const paths = raw.filter((path): path is string => typeof path === "string" && path !== "");
		if (paths.length === 0) return;
		// An unreadable or omp backend records the path's tombstone, as an older host's push does.
		const parsed = parseIpcAgentBackendId(rawBackend);
		const backend = parsed?.kind === "omp" ? undefined : parsed;
		for (const listener of this.#hostSessionsDeleted) listener(hostId, paths, backend);
	}

	/** A tab on a known host; throws `remote_unknown_device` when the host is not known. */
	createSidecar(
		deviceId: string,
		rtab: string,
		cwd: string,
		kind: "agent" | "chat",
		fresh: boolean,
		backend?: IpcAgentBackendId,
		resumeHandle?: unknown,
		/** A title the saved layout kept for a tab of another backend before it had a handle (`tab.open` carries it). */
		sessionTitle?: { text: string; source: string },
		workerRoute?: WorkerRoute,
	): RemoteSidecar {
		const link = this.#links.get(deviceId);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		// Opened again under an id the host was still to be told to close: that tab is live.
		link.closes.cancel(rtab);
		const relay = this.#deps.signInRelay;
		const sidecar = new RemoteSidecar({
			link: link.client,
			rtab,
			cwd,
			kind,
			fresh,
			...(backend ? { backend } : {}),
			...(backend && backend.kind !== "omp" && resumeHandle !== undefined ? { resumeHandle } : {}),
			...(sessionTitle ? { sessionTitle } : {}),
			...(workerRoute ? { workerRoute } : {}),
			listsRef: ref => (this.#links.get(deviceId) ?? link).sessions.listsRef(ref),
			offlineMessage: this.#deps.offlineMessage,
			// Through the device's current link: Connect pressed again makes a new one and moves the tab onto it.
			onDispose: () => {
				const current = this.#links.get(deviceId) ?? link;
				if (current.tabs.get(rtab) === sidecar) current.tabs.delete(rtab);
				this.#ports.closeTab(deviceId, rtab);
			},
			deferClose: closing => (this.#links.get(deviceId) ?? link).closes.defer(closing),
			...(this.#deps.keepHostTabsOnQuit ? { keepOnHost: this.#deps.keepHostTabsOnQuit } : {}),
			unansweredMessage: () => this.#deps.unansweredMessage((this.#links.get(deviceId) ?? link).client.host.name),
			...(this.#deps.logTab ? { log: this.#deps.logTab } : {}),
			imageBlobs: this.#imageBlobs,
			transcripts: this.#transcripts,
			...(relay
				? {
						signInRelay: {
							failure: () => relay.failure((this.#links.get(deviceId) ?? link).client.host.name),
							...(relay.port === undefined ? {} : { port: relay.port }),
						},
					}
				: {}),
		});
		link.tabs.set(rtab, sidecar);
		return sidecar;
	}

	/**
	 * A tunnel to the browser relay the host's tab `rtab` started, for this computer's Preview page to be driven through
	 * (`host.previewRelay.*`). The host dials only the relay it remembered for that tab. One per tab: a new one closes the old.
	 */
	previewRelay(deviceId: string, rtab: string): RelaySocket {
		const link = this.#links.get(deviceId);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		link.relays.get(rtab)?.close();
		const socket = new LinkRelaySocket(
			{ request: (method, params) => this.request(deviceId, method, params) },
			rtab,
			() => {
				if (link.relays.get(rtab) === socket) link.relays.delete(rtab);
			},
		);
		link.relays.set(rtab, socket);
		return socket;
	}

	/**
	 * The address on this computer's loopback that shows the dev server the host's tab `rtab` runs on `port`
	 * (`host.portTunnel.*`): the host connects only to a port the tab's own processes listen on.
	 */
	async hostPort(deviceId: string, rtab: string, port: number): Promise<string> {
		if (!this.#links.has(deviceId)) throw codedError("remote_unknown_device", "The device is not paired");
		return this.#ports.open(deviceId, rtab, port);
	}

	/** This machine's omp updater changed state: devices using it as a host show it. */
	hostOmpUpdateChanged(state: OmpUpdateState): void {
		this.#deps.services.ompUpdateChanged(state);
	}

	/** The sessions waiting on each provider here changed: devices viewing a tab of this host say how many wait together. */
	hostModelWaitChanged(counts: Record<string, number>): void {
		this.#deps.services.modelWaitChanged(counts);
	}

	/** This machine's scheduled runs changed: devices showing them (Settings › Schedules on a tab here) follow. */
	hostSchedulesChanged(state: SchedulesState): void {
		this.#deps.services.schedulesChanged(state);
	}

	/** What devices list of this computer's bots changed (the core's `botsShared`): every connected device follows. */
	hostBotsChanged(change: SharedBotsDelta): void {
		this.#deps.services.botsChanged(change);
	}

	itemsV2Changed(botHomes = false): void {
		this.#deps.services.itemsV2Changed(botHomes);
	}

	onItemsV2Changed(listener: (device: string, reseed: boolean) => void): () => void {
		this.#itemsListeners.add(listener);
		return () => this.#itemsListeners.delete(listener);
	}

	onLegacyBotsAudience(listener: (active: boolean) => void | Promise<void>): () => void {
		return this.#deps.services.onLegacyBotsAudience(listener);
	}

	/** An aggregate v1 reader needs genuine histories before its first list, and deltas until its last reader leaves. */
	async setLegacyBotsDemand(active: boolean): Promise<void> {
		this.#legacyBotsDemand = active;
		await Promise.all(
			Array.from(this.#links, async ([device, link]) => {
				if (link.client.state !== "online") return;
				if (active) {
					if (!link.legacyReady) await this.#readLegacy(device, link);
				} else if ((link.legacyReady || link.legacyPull) && link.itemsMode !== "legacy") {
					link.legacyReady = false;
					link.legacyPull = undefined;
					await link.client.request("host.bots.unlist", {}).catch(() => {});
				}
			}),
		);
	}

	#connected(device: string, link: HostLink, epoch: number): void {
		if (link.itemsEpoch !== epoch || link.client.state !== "online" || this.#links.get(device) !== link)
			throw codedError("remote_offline", "The device connection changed");
	}

	/**
	 * An artifact paired host `device` shared with this computer (`host.artifacts.read`; the host's core refuses one it
	 * revoked or did not share with this computer). The bytes must hash to the SHA-256 the host recorded, so both
	 * computers hold the same artifact or this one holds none.
	 */
	async readSharedArtifact(
		device: string,
		id: string,
	): Promise<{ artifact: z.infer<typeof SharedArtifactAnswer>["artifact"]; bytes: Buffer }> {
		const link = this.#links.get(device);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		const answer = SharedArtifactAnswer.parse(
			await link.client.request("host.artifacts.read", SharedArtifactRead.parse({ id })),
		);
		const bytes = Buffer.from(answer.dataBase64, "base64");
		if (
			answer.artifact.id !== id ||
			bytes.length !== answer.artifact.size ||
			createHash("sha256").update(bytes).digest("hex") !== answer.artifact.sha256
		)
			throw codedError("artifact_corrupt", "The shared artifact arrived damaged");
		return { artifact: answer.artifact, bytes };
	}

	async itemsChange(device: string, request: ItemChangeRequest): Promise<ItemChangeResult> {
		const change = ItemChangeRequestSchema.parse(request);
		const link = this.#links.get(device);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		const epoch = link.itemsEpoch;
		this.#connected(device, link, epoch);
		let raw: unknown;
		try {
			raw = await link.client.request(ITEMS_CHANGE_METHOD, change);
		} catch (error) {
			if (!unknownMethod(error, ITEMS_CHANGE_METHOD)) throw error;
			this.#connected(device, link, epoch);
			const old = SharedBotsSchema.parse(await link.client.request("host.bots.command", { request: change }));
			if (change.action === "itemBatch" && !old.itemBatchResult)
				throw new Error("The host did not return the item batch outcome");
			return ItemChangeResultSchema.parse({
				...(old.refused !== undefined ? { refused: old.refused } : {}),
				...(old.itemBatchResult !== undefined ? { itemBatchResult: old.itemBatchResult } : {}),
			});
		}
		return ItemChangeResultSchema.parse(raw);
	}

	async itemsV2<R extends ItemsV2Request>(device: string, request: R): Promise<ItemsV2Reply<R>> {
		ItemsV2RequestSchema.parse(request);
		const link = this.#links.get(device);
		if (link && request.action === "itemsFeed") link.itemsFeedRequested = true;
		if (link?.client.state !== "online") {
			const cached = await this.#deps.bots?.()?.cached?.(device, request.action !== "itemsFeed");
			if (request.action === "itemsFeed" && cached?.feed) return parseItemsV2Reply(request, cached.feed);
			if (cached?.legacy) return projectLegacyItemsV2(request, cached.legacy);
			if (!link && !cached) throw codedError("remote_unknown_device", "The device is not paired");
			throw codedError("remote_offline", "This item data is not available offline");
		}
		const epoch = link.itemsEpoch;
		if (link.itemsMode !== "legacy") {
			try {
				const raw = await link.client.request<unknown>(ITEMS_V2_METHOD, request);
				this.#connected(device, link, epoch);
				const reply = parseItemsV2Reply(request, raw);
				link.itemsMode = "v2";
				return reply;
			} catch (error) {
				if (!unknownMethod(error, ITEMS_V2_METHOD)) throw error;
				this.#connected(device, link, epoch);
				link.itemsMode = "legacy";
			}
		}
		const raw = await this.#readLegacy(device, link);
		this.#connected(device, link, epoch);
		return projectLegacyItemsV2(request, raw);
	}

	/** One of this computer's bots posted in device `device`'s group: told to that device; false while it is not connected. */
	hostBotsRoomPost(device: string, post: unknown): boolean {
		return this.#deps.services.botsRoomPost(device, post);
	}

	/** The control tools came up: every connected host's bots are read now (a link that came up first told nobody). */
	botsReady(): void {
		this.#deps.services.observeBotHomes();
		for (const [deviceId, link] of this.#links)
			if (link.client.state === "online") void this.#readBots(deviceId, link);
	}

	/** This machine's models.yml changed by itself (a local engine): devices showing its providers read them again. */
	hostModelsChanged(): void {
		this.#deps.services.modelsChanged();
	}

	/** A session's links here changed: devices showing this computer's rows read them again. */
	hostSessionLinksChanged(): void {
		this.#deps.services.sessionLinksChanged();
	}

	/** This machine's sidebar project list changed: devices showing its section follow. */
	hostSidebarProjectsChanged(state: SidebarProjectsState): void {
		this.#deps.services.sidebarProjectsChanged(state);
	}

	/** This machine's session index changed: devices using it as a host refetch. */
	hostSessionsChanged(): void {
		this.#deps.services.sessionsChanged();
	}

	/** This machine's reply-language setting changed: tabs it hosts for devices follow it. */
	hostReplyLanguageChanged(): void {
		this.#deps.services.syncReplyLanguage();
	}

	/** This machine's default browser changed: tabs it hosts for devices follow it. */
	hostDefaultBrowserChanged(): void {
		this.#deps.services.syncDefaultBrowser();
	}

	/** This machine's profile setting changed: tabs it hosts for devices follow it. */
	hostUserProfileChanged(): void {
		this.#deps.services.syncUserProfile();
	}

	/** This machine's prompt-suggestion switches changed: tabs it hosts for devices follow them. */
	hostNextPromptChanged(): void {
		this.#deps.services.syncNextPrompt();
	}

	/** This machine's automatic-title switches changed: tabs it hosts for devices follow them. */
	hostAutoTitleChanged(): void {
		this.#deps.services.syncAutoTitle();
	}

	/** This machine's judge-assist switch changed: tabs it hosts for devices follow it. */
	hostJudgeAssistChanged(): void {
		this.#deps.services.syncJudgeAssist();
	}

	/** This machine's account-rotation setting changed: tabs it hosts for devices follow it. */
	hostAccountRotationChanged(): void {
		this.#deps.services.syncAccountRotation();
	}

	/** This machine's credit-use switch changed: tabs it hosts for devices follow it. */
	hostCreditSpendChanged(): void {
		this.#deps.services.syncCreditSpend();
	}

	#quotaChanged(): void {
		if (this.#quotaTimer || this.#disposed) return;
		this.#quotaTimer = setTimeout(() => {
			this.#quotaTimer = undefined;
			this.#broadcastState();
		}, QUOTA_BROADCAST_MS);
	}

	async dispose(): Promise<void> {
		this.#disposed = true;
		this.#unwatchRunning();
		clearTimeout(this.#quotaTimer);
		this.#quota.close();
		this.#keepAwake.dispose();
		for (const deviceId of [...this.#links.keys()]) this.#unlink(deviceId);
		this.#ports.dispose();
		this.#deps.services.disposeAll();
		await this.#host?.stop();
		this.#host = null;
		await (await this.#sharing.catch(() => null))?.dispose();
	}

	async #startHost(): Promise<void> {
		const sharing = await this.#sharing;
		if (this.#disposed) return;
		if (!this.#host) {
			const host = new RemoteHost({
				sharing,
				services: this.#deps.services,
				name: () => this.deviceName(),
				appVersion: this.#deps.appVersion,
				hello: this.#deps.machineInfo,
				logLink: this.#deps.logLink,
				exchangeDeviceOrder: async (peer, ranks) => {
					const authorized = () => {
						const allowed = this.#deps.allowedUsers();
						if (!this.allowsPeer(peer.deviceId) || (allowed.length && !allowedLogin(allowed, peer.login)))
							throw codedError("remote_blocked", "This device may not exchange sidebar order");
						return true;
					};
					if (await sharing.editOrder("merge", ranks, authorized)) this.#deviceOrderChanged(peer.deviceId);
					authorized();
					return sharing.orderRows;
				},
				renameSelf: (name, by) => {
					console.info(`[remote] ${by.name} (${by.deviceId}) renamed this computer to "${name}"`);
					this.setDeviceName(name);
				},
			});
			for (const event of ["peersChanged", "connectionsChanged"] as const) {
				host.on(event, () => this.#broadcastState());
			}
			this.#host = host;
		}
		try {
			await this.#host.start();
		} catch (error) {
			console.warn(`[remote] host failed to start: ${error instanceof Error ? error.message : String(error)}`);
		}
		this.#broadcastState();
	}

	async #stopHost(): Promise<void> {
		const host = this.#host;
		this.#host = null;
		this.#deps.services.disposeAll();
		await host?.stop();
	}

	/** A link to a known host (`paired`: its record as Connect just wrote it, else the core's last word). */
	#link(deviceId: string, paired = this.#snapshot()?.hosts.find(host => host.deviceId === deviceId)): void {
		const sharing = this.#core;
		if (!paired || !sharing || this.#links.has(deviceId) || this.#disposed) return;
		const client = new RemoteClient({
			identity: this.#identity,
			host: paired,
			appVersion: this.#deps.appVersion,
			name: () => this.deviceName(),
			sharing,
			log: this.#deps.logLink,
		});
		const link: HostLink = {
			client,
			itemsEpoch: 0,
			tabs: new Map(),
			closes: new PendingTabCloses(),
			sessions: new HostSessionList(deviceId, {
				read: params => this.request(deviceId, "sessions.list", params),
				broadcast: change => this.#deps.broadcast(IPC_EVENTS.SESSIONS_CHANGED, change),
			}),
			relays: new Map(),
		};
		client.on("state", state => {
			if (this.#links.get(deviceId) !== link) return;
			for (const tab of link.tabs.values()) tab.linkStateChanged(state);
			// The agent's tunnel to a host tab's relay ends with the link (the host closes its end as the connection ends).
			if (state !== "online") for (const relay of [...link.relays.values()]) relay.linkLost();
			// So does a host tab's dev server here: the host ends its side with the connection.
			if (state !== "online") this.#ports.linkLost(deviceId);
			// What the host worked on is unknown while the link is down: its rows go quiet rather than stay lit.
			if (state !== "online") {
				link.sessions.disconnected();
				link.itemsEpoch++;
				link.itemsMode = undefined;
				link.mirrorVersion = undefined;
				link.mirrorReading = false;
				link.mirrorDirty = false;
				link.legacyReady = false;
				link.legacyPull = undefined;
				this.#deps.modelWait?.setHostCounts(deviceId, undefined);
				if (link.summaries) {
					link.summaries = undefined;
					this.#broadcastSummaries(deviceId, OFFLINE_SUMMARIES);
				}
				link.remoteOpened = undefined;
				link.webUrl = undefined;
			}
			this.#broadcastState();
			// The host's bots stay listed from their last copy while it is away; the copy is read again as it comes back.
			if (state !== "online") {
				void this.#tellBots(deviceId, { online: false });
				return;
			}
			if (link.itemsFeedRequested) for (const listener of this.#itemsListeners) listener(deviceId, true);
			void this.#readBots(deviceId, link);
			if (this.#legacyBotsDemand) void this.#readLegacy(deviceId, link).catch(() => {});
			void this.#exchangeDeviceOrder(deviceId, link);
			link.closes.flush(rtab => client.request("tab.close", { rtab }));
			void this.#readSummaries(deviceId, link);
			void this.#readRemoteOpened(link);
			void this.#readWebLink(link);
			// Its session list went stale while it was away (or never loaded).
			link.sessions.stale();
			for (const listener of this.#hostOnline) listener(deviceId);
		});
		client.on("event", (event, data) => {
			if (event === "host.item.check") {
				const challenge = ItemChallenge.safeParse(data);
				const current = () =>
					this.#links.get(deviceId) === link &&
					client.state === "online" &&
					this.#snapshot()?.hosts.some(h => h.deviceId === deviceId && h.staticPub === paired.staticPub);
				if (challenge.success && current()) {
					const { request, tab, check } = challenge.data;
					void this.#deps
						.bots?.()
						?.ownerGrantsPeerItem?.(deviceId, tab, check)
						.then(verdict =>
							current() ? client.request("host.item.verdict", { request, ...verdict }) : undefined,
						)
						.catch(() => {});
				}
				return;
			}
			if (event === DEVICE_ORDER_CHANGED) {
				void this.#exchangeDeviceOrder(deviceId, link);
				return;
			}
			if (event === BOTS_ROOM_EVENT) {
				// The host's bot answered this computer's group (it asked the bot with `roomAsk`).
				const post = BotsRoomPostSchema.safeParse(data);
				if (post.success)
					void this.#deps
						.bots?.()
						?.roomPost({ device: deviceId, ...post.data })
						.catch(() => {});
				return;
			}
			if (event === ITEMS_V2_CHANGED) {
				if (link.itemsFeedRequested && client.state === "online" && ItemsV2Changed.safeParse(data).success) {
					void this.#readBots(deviceId, link);
					for (const listener of this.#itemsListeners) listener(deviceId, false);
				}
				return;
			}
			if (event === BOTS_EVENT) {
				if (link.itemsMode !== "legacy" && !this.#legacyBotsDemand) return;
				const change = SharedBotsDeltaSchema.safeParse(data);
				if (!change.success || link.client.state !== "online") return;
				if (link.itemsMode === "legacy" && link.itemsFeedRequested)
					for (const listener of this.#itemsListeners) listener(deviceId, true);
				const epoch = link.itemsEpoch;
				void this.#tellBots(deviceId, { online: true, change: change.data })
					.then(async applied => {
						if (applied !== false) return;
						await link.legacyPull;
						this.#connected(deviceId, link, epoch);
						if (link.itemsMode === "legacy" || this.#legacyBotsDemand) await this.#readLegacy(deviceId, link);
					})
					.catch(() => {});
				return;
			}
			if (event === SESSIONS_CHANGED_EVENT) {
				if (this.#links.get(deviceId) === link && client.state === "online") link.sessions.hostChanged(data);
				return;
			}
			if (event === MODEL_WAIT_EVENT) {
				// The host's own count (its account); a malformed one, or none from an older host, leaves this computer's view.
				const counts = ModelWaitCountsSchema.safeParse(data);
				if (counts.success) this.#deps.modelWait?.setHostCounts(deviceId, counts.data.counts);
				return;
			}
			if (event === OMP_UPDATE_EVENT) {
				const state = OmpUpdateStateSchema.safeParse(data);
				if (state.success) {
					const update: IpcHostOmpUpdate = { device: deviceId, state: state.data };
					this.#deps.broadcast(IPC_EVENTS.HOST_OMP_UPDATE_STATE, update);
				}
				return;
			}
			if (event === SCHEDULES_EVENT) {
				const state = SchedulesStateSchema.safeParse(data);
				if (state.success) {
					const update: IpcHostSchedules = { device: deviceId, state: state.data };
					this.#deps.broadcast(IPC_EVENTS.HOST_SCHEDULES_STATE, update);
				}
				return;
			}
			if (event === MODELS_CHANGED_EVENT) {
				// No data: the windows read the focused tab's catalog and the open list again, which is that host's when a tab of it is focused.
				this.#deps.broadcast(IPC_EVENTS.MODELS_CONFIG_CHANGED, undefined);
				return;
			}
			if (event === SESSION_LINKS_EVENT) {
				this.#deps.broadcast(IPC_EVENTS.SESSION_LINKS_CHANGED, {
					device: deviceId,
				} satisfies IpcSessionLinksChanged);
				return;
			}
			if (event === SUMMARIES_EVENT) {
				const delta = SummaryDeltaSchema.safeParse(data);
				if (!delta.success || link.client.state !== "online") return;
				const next = applySummaryChange(link.summaries ?? null, delta.data as SummaryDelta);
				// A change made on a version this computer does not hold: it missed one, so it reads the whole set.
				if (!next) {
					void this.#readSummaries(deviceId, link);
					return;
				}
				link.summaries = next;
				this.#broadcastSummaries(deviceId, delta.data as SummaryDelta);
				return;
			}
			if (event === SESSIONS_DELETED_EVENT) {
				const reply = SessionsDeletedReply.safeParse(data);
				if (reply.success) this.#sessionsDeleted(deviceId, reply.data.paths, reply.data.backend);
				return;
			}
			if (event === REMOTE_OPENED_EVENT) {
				this.#setRemoteOpened(link, data);
				return;
			}
			if (event === MOBILE_WEB_LINK_EVENT) {
				this.#setWebLink(link, data);
				return;
			}
			if (event === PROJECTS_EVENT) {
				const state = SidebarProjectsStateSchema.safeParse(data);
				if (state.success) {
					const update: IpcSidebarProjects = { device: deviceId, state: state.data };
					this.#deps.broadcast(SIDEBAR_PROJECTS_STATE, update);
					for (const listener of this.#hostProjects) listener(deviceId, state.data);
				}
				return;
			}
			if (event === AUTOPILOT_NOTICE_EVENT) {
				const notice = AutopilotNoticeEvent.safeParse(data);
				if (notice.success) for (const listener of this.#autopilotNotices) listener(deviceId, notice.data);
				return;
			}
			if (event === HOST_NAME_EVENT || event === DEVICE_RENAME_EVENT) {
				const named = NameParams.safeParse(data);
				if (!named.success) return;
				if (event === DEVICE_RENAME_EVENT) {
					console.info(`[remote] ${client.host.name} renamed this computer to "${named.data.name}"`);
					this.setDeviceName(named.data.name);
					return;
				}
				client.hostRenamed(named.data.name);
				this.#broadcastState();
				return;
			}
			if (event === PREVIEW_RELAY_EVENT) {
				const relay = PreviewRelayEvent.safeParse(data);
				if (relay.success) link.relays.get(relay.data.rtab)?.receive(relay.data);
				return;
			}
			if (event === PORT_TUNNEL_EVENT) {
				const port = PortTunnelEvent.safeParse(data);
				if (port.success) this.#ports.receive(port.data);
				return;
			}
			if (event !== TAB_EVENT) return;
			const message = TabEventMessage.safeParse(data);
			if (message.success) link.tabs.get(message.data.rtab)?.handleEvent(message.data);
		});
		this.#links.set(deviceId, link);
		client.connect();
	}

	#unlink(deviceId: string): void {
		const link = this.#links.get(deviceId);
		if (!link) return;
		// close() reports offline to the tabs first; they stay, showing the host as unreachable.
		link.client.close();
		this.#links.delete(deviceId);
	}

	async #readLegacy(device: string, link: HostLink): Promise<z.infer<typeof SharedBotsSchema>> {
		if (link.legacyPull) return link.legacyPull;
		const epoch = link.itemsEpoch;
		this.#connected(device, link, epoch);
		const pull: Promise<z.infer<typeof SharedBotsSchema>> = link.client
			.request<unknown>("host.bots.list", {})
			.then(async raw => {
				this.#connected(device, link, epoch);
				const read = SharedBotsSchema.parse(raw);
				if (this.#deps.bots?.()) {
					const applied = await this.#tellBots(device, {
						online: true,
						change: {
							version: read.version,
							state: read.state,
							...(link.itemsMode === "legacy" ? { legacyOnly: true } : {}),
						},
					});
					if (!applied) throw new Error("The host's full bot copy was not applied");
				}
				if (link.legacyPull === pull) link.legacyReady = true;
				return read;
			});
		link.legacyPull = pull;
		try {
			return await pull;
		} finally {
			if (link.legacyPull === pull) link.legacyPull = undefined;
		}
	}

	/** A second invalidation while the mirror reads requests the next delta, never a concurrent older seed. */
	async #readBots(device: string, link: HostLink): Promise<void> {
		if (!this.#deps.bots?.()) return;
		if (link.mirrorReading) {
			link.mirrorDirty = true;
			return;
		}
		link.mirrorReading = true;
		const epoch = link.itemsEpoch;
		try {
			do {
				link.mirrorDirty = false;
				const request = { protocol: 2, action: "itemsFeed", since: link.mirrorVersion } as const;
				const tabs = Array.from(link.tabs, ([id, tab]) => ({ id, tab, cwd: tab.cwd }));
				const feed = await this.itemsV2(device, request);
				this.#connected(device, link, epoch);
				if (link.itemsMode === "legacy") return; // The v1 read already installed the genuine histories.
				if (feed.kind === "delta" && feed.version === link.mirrorVersion) continue;
				const applied = await this.#tellBots(device, { online: true, feed });
				this.#connected(device, link, epoch);
				if (applied) {
					link.mirrorVersion = feed.version;
					if (feed.kind === "seed" && tabs.length) {
						const answer = await link.client.request<unknown>("host.projects.command", {
							request: { action: "get" },
						});
						this.#connected(device, link, epoch);
						if (link.mirrorDirty) continue;
						const root = SidebarProjectsStateSchema.parse(answer).botsRoot;
						const options = sessionPathOptionsForPlatform(link.client.hello?.platform);
						const owners = botRowOwners(feed.bots, options);
						for (const { id, tab, cwd } of tabs) {
							if (
								link.tabs.get(id) === tab &&
								tab.cwd === cwd &&
								orphanBotRow(owners, { cwd, path: tab.resumePath ?? "" }, root)
							)
								tab.handleEvent({ rtab: id, name: "sessionDeleted", arg: tab.resumePath });
						}
					}
				} else if (applied === false && feed.kind === "delta") {
					link.mirrorVersion = undefined;
					link.mirrorDirty = true;
				}
			} while (link.mirrorDirty);
		} catch {
			// A broken v2 reply is not an old host. Keep the last copy until another notification or reconnect.
		} finally {
			if (epoch === link.itemsEpoch) link.mirrorReading = false;
		}
	}

	/** Mirror updates for one host reach the core in link order, including offline and forget after the last read. */
	async #tellBots(deviceId: string, update: Omit<HostBotsUpdate, "device" | "name">): Promise<boolean | null> {
		const bots = this.#deps.bots?.();
		if (!bots) return null;
		const name = this.#links.get(deviceId)?.client.host.name ?? deviceId;
		const apply = () => bots.remote({ device: deviceId, name, ...update });
		const previous = this.#mirrorWrites.get(deviceId);
		const next = previous ? previous.then(apply, apply) : apply();
		this.#mirrorWrites.set(deviceId, next);
		try {
			return (await next).applied;
		} catch {
			return null;
		} finally {
			if (this.#mirrorWrites.get(deviceId) === next) this.#mirrorWrites.delete(deviceId);
		}
	}

	/**
	 * The host's session summaries, whole: as the link comes up and whenever a change did not apply on the copy here. A
	 * host that does not know the method (an older Momo) sends none, and its section shows no live state.
	 */
	async #readSummaries(deviceId: string, link: HostLink): Promise<void> {
		try {
			const read = VersionedSummariesSchema.safeParse(await link.client.request<unknown>(SUMMARIES_METHOD, {}));
			if (!read.success || link.client.state !== "online") return;
			const next = applySummaryChange(link.summaries ?? null, read.data as VersionedSummaries);
			if (!next || next === link.summaries) return;
			link.summaries = next;
			this.#broadcastSummaries(deviceId, next);
		} catch {
			// unsupported, or the link dropped again: the next push or link-up says it.
		}
	}

	#broadcastSummaries(device: string, change: SummaryDelta | VersionedSummaries): void {
		this.#deps.broadcast(IPC_EVENTS.SESSION_SUMMARIES_CHANGED, { device, change } satisfies SummariesChanged);
	}

	/** A paired host's session summaries as this computer holds them; null while offline or from an older host. */
	summaries(deviceId: string): VersionedSummaries | null {
		const link = this.#links.get(deviceId);
		return link?.client.state === "online" ? (link.summaries ?? null) : null;
	}

	/** The tabs the host's sessions opened on paired devices, as the link comes up; an older host does not know the method. */
	async #readRemoteOpened(link: HostLink): Promise<void> {
		try {
			this.#setRemoteOpened(link, await link.client.request<unknown>(REMOTE_OPENED_METHOD, {}));
		} catch {
			// unsupported, or the link dropped again: the next push or link-up says it.
		}
	}

	/** One the host opened on this computer is marked `here`: it is one of the sessions this computer runs for it. */
	#setRemoteOpened(link: HostLink, data: unknown): void {
		const reply = RemoteOpenedReply.safeParse(data);
		if (!reply.success || link.client.state !== "online") return;
		link.remoteOpened = reply.data.tabs.flatMap(entry => {
			const tab = RemoteOpenedTabSchema.safeParse(entry);
			if (!tab.success) return [];
			const { here: _here, ...facts } = tab.data as RemoteOpenedTab;
			return [facts.device === this.deviceId ? { ...facts, here: true as const } : facts];
		});
		this.#broadcastState();
	}

	/** The host's Mobile web address as the link comes up; an older host does not know the method. */
	async #readWebLink(link: HostLink): Promise<void> {
		try {
			this.#setWebLink(link, await link.client.request<unknown>(MOBILE_WEB_LINK_METHOD, {}));
		} catch {
			// unsupported, or the link dropped again: the next push or link-up says it.
		}
	}

	#setWebLink(link: HostLink, data: unknown): void {
		const reply = MobileWebLinkReply.safeParse(data);
		if (!reply.success || link.client.state !== "online") return;
		const url = reply.data.url ?? undefined;
		if (url === link.webUrl) return;
		link.webUrl = url;
		this.#broadcastState();
	}

	#hostView(deviceId: string): HostView | null {
		const link = this.#links.get(deviceId);
		const client = link?.client;
		if (!client) return null;
		const view = toHostView(deviceId, client.host.name, client.state);
		if (client.hello) {
			view.platform = client.hello.platform;
			view.home = client.hello.home;
			// Only while connected: the last hello says nothing of a host that may have updated since.
			if (client.state === "online") view.appVersion = client.hello.appVersion;
		}
		if (client.state === "online" && link.remoteOpened) view.remoteOpened = link.remoteOpened;
		if (client.state === "online" && link.webUrl) view.webUrl = link.webUrl;
		return view;
	}

	#broadcastState(): RemoteState {
		const state = this.state();
		this.#deps.broadcast(IPC_EVENTS.REMOTE_STATE, state);
		return state;
	}
}

function toHostView(deviceId: string, name: string, state: HostView["state"] = "offline"): HostView {
	return { deviceId, name, state };
}

function parseRename(payload: unknown): { deviceId: string; name: string } {
	const parsed = RenamePayload.safeParse(payload);
	if (!parsed.success) throw codedError("remote_unknown_device", "Invalid rename");
	const name = DeviceNameSchema.safeParse(parsed.data.name);
	if (!name.success) throw codedError("invalid_name", "Invalid device name");
	return { deviceId: parsed.data.deviceId, name: name.data };
}
