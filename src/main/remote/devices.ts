/**
 * Remote devices in the main process: both roles of this computer, over Tailscale only. The records, Tailscale's
 * side, the host's listener, rebind and gate, each known host's reconnecting client and the host's keep-awake run in
 * the core's devices instance (`crates/remote/src/remote/devices/`, `sharing.ts` is its client); main mirrors its state
 * for the synchronous readers here and keeps what only it can say or do.
 *
 * Host (B): when pref `remote.hostEnabled` (stored by the core) is on, the core listens on this computer's tailnet
 * addresses and lets in the devices Tailscale vouches for (an allowed login, a node Mobile web's blocks do not hold,
 * approved first when "approve new devices" is on); `RemoteHost` here serves each device link's requests through `LocalHostServices`.
 *
 * Client (A): the computers of the tailnet are probed while a view watches them; Connect pins one and keeps a
 * RemoteClient to it, which the core reconnects at its node's current tailnet address. Tabs on a host are the core's
 * (`crates/remote/src/remote/devices/tabs.rs`), opened through `createSidecar` (the pool's factory calls it for a tab
 * with a `device`) with main's client `CoreRemoteTab`: the core routes each client's `tab.event`s to its tabs, makes
 * its link state their status, defers the closes it could not carry and feeds the pool. A host's `sessions.changed`,
 * and every link coming online, make the renderer refetch the session lists.
 *
 * The whole picture goes to every window as `remote:state` on each change.
 */

import { hostname } from "node:os";
import path from "node:path";
import type { z } from "zod";
import { parseIpcAgentBackendId } from "../../shared/agent-backend-channels";
import { botRowOwners, orphanBotRow } from "../../shared/bot-row-owners";
import type { ItemChangeRequest, ItemChangeResult, SharedBotsDelta } from "../../shared/bots";
import { KEEP_AWAKE_WORKING_PREF } from "../../shared/desktop-prefs";
import { codedError, isIpcErrorCode } from "../../shared/ipc-error-codes";
import {
	type HostView,
	IPC_EVENTS,
	type IpcAgentBackendId,
	type IpcHostOmpUpdate,
	type IpcHostSchedules,
	type IpcSessionLinksChanged,
	type IpcSessionsChanged,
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
import { applySummaryChange, type SummariesChanged, type VersionedSummaries } from "../../shared/session-summary";
import {
	type IpcSidebarProjects,
	SIDEBAR_PROJECTS_STATE,
	type SidebarProjectsState,
} from "../../shared/sidebar-projects";
import type { HostBots, HostBotsUpdate } from "../bots";
import { CoreError, core } from "../core/process";
import type { RelaySocket } from "../preview/relay-socket";
import type { ResumeMarker } from "../turn-resume";
import type { Visitor, WebBlocks } from "../web/blocks-store";
import {
	type AutopilotNoticeEvent,
	ITEMS_CHANGE_METHOD,
	ITEMS_V2_METHOD,
	type KeptTab,
	SharedBotsSchema,
	SidebarProjectsStateSchema,
} from "./app-protocol";
import { HELLO_CAPABILITIES, RemoteClient, RemoteError, type WakeTrigger } from "./client";
import { CoreRemoteTab, type RemoteTabLogStep } from "./core-remote-tab";
import { type HostMachineInfo, RemoteHost } from "./host-server";
import type { LocalHostServices } from "./host-services";
import { HostSessionList } from "./host-session-list";
import type { PairedHost } from "./hosts-store";
import type { Identity } from "./identity";
import type { PeerItemAsk, SharedArtifactAnswer } from "./item-work";
import { type KeepAwakeBlocker, KeepAwakePolicy } from "./keep-awake";
import { LinkRelaySocket } from "./link-relay-socket";
import { PeerQuota, type QuotaReservation } from "./peer-quota";
import type { PeerInfo } from "./peers-store";
import { DevicePortTunnels } from "./port-tunnels";
import { SharingCore, type SharingSnapshot, type TailnetAccess } from "./sharing";

/** What a device keeps of its hosts' subagent pictures: a few hundred captures, a day of heavy browser work. */
export const IMAGE_BLOB_CACHE_BYTES = 256 * 1024 * 1024;
/** What it keeps of their transcripts: a few weeks of a heavy user's subagents without their pictures. */
export const TRANSCRIPT_CACHE_BYTES = 128 * 1024 * 1024;

/** Usage counters reach the Settings view at most this often. */
const QUOTA_BROADCAST_MS = 1_000;
/** A shared artifact's record as the host keeps it. */
type SharedArtifact = z.infer<typeof SharedArtifactAnswer>["artifact"];

/** The one "approve new devices" switch, shared with Mobile web (`MOBILE_WEB_PREFS.confirmNewDevices`, written there). */
const CONFIRM_KEY = "mobileWeb.confirmNewDevices";

export interface RemoteDevicesDeps {
	userData: string;
	/** This computer's remote identity, loaded by the core before the devices start (`loadIdentity`). */
	identity: Identity;
	appVersion: string;
	prefs: { get(key: string): unknown; set(key: string, value: unknown): void };
	/** Send to every window. */
	broadcast: (channel: string, data: unknown) => void;
	/** Host role services (this machine's sidecars, sessions, files). */
	services: LocalHostServices;
	/** Receives a paired host's own count of the sessions waiting on each provider (the pool's `modelWaitHostCounts`). */
	modelWaitHostCounts?: (deviceId: string, counts: Record<string, number> | undefined) => void;
	/** Machine part of the host hello. */
	machineInfo: () => HostMachineInfo;
	/** Status message of a tab whose host is unreachable, in the UI language. */
	offlineMessage: () => string;
	/** Status message of a host tab whose host leaves its start unanswered for now, naming the host, in the UI language. */
	unansweredMessage: (device: string) => string;
	/** A host tab's bring-up step, for the runtime log (`remote-tab`). */
	logTab?: (step: RemoteTabLogStep, details: Record<string, string | number | boolean>) => void;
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
	/**
	 * The session paths this computer's tabs on paired host `device` hold (`SidecarPool.deviceSessionFiles`): the
	 * host's link client in the core asks which of them it deleted as the link comes up (`sessions.deleted`).
	 */
	heldSessions?: (device: string) => readonly string[];
}

/** A failed read of a host's item feed is tried again while its link stays up: after 1, 2 and 4 seconds. */
const BOTS_RETRY_MS = 1_000;
const BOTS_RETRIES = 3;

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
	/** The next try of a failed feed read (`#readBots`) and how many were made since the last one that read. */
	mirrorRetry?: ReturnType<typeof setTimeout>;
	mirrorRetries?: number;
	legacyReady?: boolean;
	legacyPull?: Promise<z.infer<typeof SharedBotsSchema>>;
	/** rtab → tab on this host (the core's tab; the core defers what the link could not carry). */
	tabs: Map<string, CoreRemoteTab>;
	/** The host's session list, one copy for every window here that shows it. */
	sessions: HostSessionList;
	/** What the host built of its sessions' live state (`host.summaries`); unset while offline or from an older host. */
	summaries?: VersionedSummaries;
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
	readonly #hostOnline = new Set<(deviceId: string) => void>();
	readonly #autopilotNotices = new Set<(hostId: string, notice: AutopilotNoticeEvent) => void>();
	readonly #hostProjects = new Set<(hostId: string, state: SidebarProjectsState) => void>();
	readonly #hostSessionsDeleted = new Set<(hostId: string, paths: string[], backend?: IpcAgentBackendId) => void>();

	constructor(deps: RemoteDevicesDeps) {
		this.#deps = deps;
		this.#identity = deps.identity;
		this.#keepAwake = new KeepAwakePolicy({
			blocker: deps.powerSaveBlocker,
			onChange: () => this.#broadcastState(),
		});
		this.#sharing = SharingCore.open({
			identity: deps.identity,
			userData: deps.userData,
			appVersion: deps.appVersion,
			prefsFile: path.join(deps.userData, "prefs.json"),
			hostName: localHostName(),
			tailnet: deps.tailnet,
			policy: who => this.#policy(who),
			admit: (visitor, name) =>
				deps.prefs.get(CONFIRM_KEY) !== true
					? Promise.resolve(true)
					: deps.confirm({ name, login: visitor.login, ip: visitor.ip, nodeName: visitor.nodeName }),
			loopback: deps.loopback === true,
			traffic: deps.logLink !== undefined,
			keepAwake: () => this.#keepAwake.policyId(),
			keepAwakeEnabled: this.#keepAwakeEnabled(),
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
		if (sharing.snapshot.hostEnabled) void this.#startHost();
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

	/** The core told what changed: the windows are told. */
	#told(): void {
		this.#broadcastState();
	}

	/** Code-paired hosts were matched to nodes once: remembered (the core keeps the ones not found, named once). */
	#migrated(migration: { at: number; forgotten: string[]; removed: string[] }): void {
		for (const deviceId of migration.removed) this.#unlink(deviceId);
		if (migration.forgotten.length > 0) this.#deps.log?.("migration", { forgotten: migration.forgotten.length });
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

	/** Sharing is on: pref `remote.hostEnabled`, kept by the core (`remote.devices.setHost`) and told in its state. */
	#hostEnabled(): boolean {
		return this.#snapshot()?.hostEnabled === true;
	}

	state(): RemoteState {
		const host = this.#host;
		const versions = new Map((host?.connections() ?? []).map(peer => [peer.deviceId, peer.appVersion]));
		const online = new Set(versions.keys());
		const using = new Set([...online, ...this.#deps.services.runningPeers()]);
		const peers = this.#peerList();
		const hosts = this.#snapshot()?.hosts ?? [];
		return {
			tailnet: this.#snapshot()?.phase ?? "not-running",
			host: {
				enabled: this.#hostEnabled(),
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
			forgotten: this.#snapshot()?.forgotten ?? [],
			appVersion: this.#deps.appVersion,
		};
	}

	/** This computer's one device name, as the core keeps it (`devices/naming.rs`); its host name until the core opens. */
	deviceName(): string {
		return this.#snapshot()?.name || localHostName();
	}

	/** The core's devices instance once open (`remote.devices.*` takes it as `devices`). */
	async coreInstance(): Promise<number> {
		return (await this.#sharing).opened();
	}

	/** This computer's Momo device id (what the computers it shares with know it by). */
	get deviceId(): string {
		return this.#identity.deviceId;
	}

	/**
	 * Mobile web's allowed accounts and whether `who`'s node (or login) is blocked: what the core asks its gate and a
	 * device's order exchange against (`remote.ask` `policy`), and what the synchronous checks below read.
	 */
	#policy(who: Visitor): { allowedUsers: readonly string[]; blocked: boolean } {
		return { allowedUsers: this.#deps.allowedUsers(), blocked: Boolean(this.#deps.blocks()?.check(who)) };
	}

	/** A device may still use this computer: paired here and its Tailscale node (or login) not blocked. */
	allowsPeer(deviceId: string): boolean {
		const peer = this.#peer(deviceId);
		return !!peer && !this.#policy(peer).blocked;
	}

	/**
	 * A device's connection may run managed items here: sharing is on, the blocks are read, the connection is the
	 * pinned record's own (key, node and login), its login is allowed and it is not blocked.
	 */
	allowsItemPeer(peer: PeerInfo): boolean {
		const pinned = this.#peer(peer.deviceId);
		if (!pinned || !this.#hostEnabled() || this.#deps.blocks() === null || !peer.nodeId || !peer.login) return false;
		if (pinned.staticPub !== peer.staticPub || pinned.nodeId !== peer.nodeId || pinned.login !== peer.login)
			return false;
		const { allowedUsers, blocked } = this.#policy(peer);
		return allowedLogin(allowedUsers, peer.login) && !blocked;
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

	/** The core stores pref `remote.hostEnabled` as its host starts or stops (`remote.devices.setHost`). */
	async setHostEnabled(enabled: boolean): Promise<RemoteState> {
		if (enabled === true) await this.#startHost();
		else await this.#stopHost();
		return this.#broadcastState();
	}

	/** General's keep-awake switch changed: the host's blocker follows it at once. */
	keepAwakeChanged(): void {
		this.#core?.configure({ keepAwakeEnabled: this.#keepAwakeEnabled() });
		this.#broadcastState();
	}

	/**
	 * The core forgot a device and dropped its links (`remote:revoke-peer`, `Devices::revoke` in
	 * `crates/remote/src/remote/devices/mod.rs`): what this computer ran for it ends. It may come back while its login
	 * is allowed (a block keeps it out).
	 */
	peerRevoked(deviceId: unknown): RemoteState {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		this.#deps.services.dropPeer(deviceId);
		return this.#broadcastState();
	}

	/**
	 * Keep a device out: the core blocks its node (its login when it never bound one) and forgets it
	 * (`Devices::block`, `crates/remote/src/remote/devices/commands.rs`; a window's `remote:block-peer` runs it there
	 * and asks only `peerRevoked`).
	 */
	async blockPeer(deviceId: unknown): Promise<RemoteState> {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		try {
			await (await this.#sharing).block(deviceId);
		} catch (error) {
			if (error instanceof CoreError && isIpcErrorCode(error.code)) throw codedError(error.code, error.message);
			throw error;
		}
		return this.peerRevoked(deviceId);
	}

	/**
	 * The core stored a device's daily model-use limits (D65; `remote:set-peer-limits`, `quota::set_peer_limits` in
	 * `crates/remote/src/remote/quota.rs`): its tabs' bot homes are looked at again.
	 */
	peerLimitsSet(deviceId: unknown): RemoteState {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		this.#deps.services.observeBotHomes(deviceId);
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

	/** A window's watch the core ran itself (`remote:watch-tailnet`): asked again should the core's instance reopen. */
	tailnetWatched(watcher: number, on: boolean): void {
		this.#core?.watched(watcher, on);
	}

	/**
	 * Connect to a computer of the tailnet by its Tailscale node; pins its key (`remote_key_mismatch` for another
	 * one). The core connects and names the failure's code (`Devices::connect_host`, `devices/commands.rs`); a window's
	 * `remote:connect` runs it there and asks only `hostConnected`.
	 */
	async connect(nodeId: unknown): Promise<HostView> {
		if (typeof nodeId !== "string" || !nodeId) throw codedError("remote_unreachable", "Missing computer");
		const answer = await (await this.#sharing).connect(nodeId, HELLO_CAPABILITIES);
		if ("failed" in answer) {
			const { code, message } = answer.failed;
			throw codedError(isIpcErrorCode(code) ? code : "remote_protocol", message);
		}
		return this.hostConnected(answer.host);
	}

	/** The core paired a host (`paired`: its record as Connect just wrote it): this computer's link to it is made anew. */
	hostConnected(record: unknown): HostView {
		const paired = record as PairedHost;
		if (typeof paired?.deviceId !== "string" || !paired.deviceId)
			throw codedError("remote_unknown_device", "Unknown device");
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

	/** Install or open Tailscale, then read it again (a window's `remote:tailscale-action` asks `tailscaleStep`). */
	async tailscaleAction(action: unknown): Promise<RemoteState> {
		await this.tailscaleStep(action);
		await (await this.#sharing).poll();
		return this.state();
	}

	/** Mobile web's Tailscale step: the core reads Tailscale again after it (`remote:tailscale-action`). */
	async tailscaleStep(action: unknown): Promise<void> {
		if (action !== "install" && action !== "start-app") throw new Error("Unknown Tailscale action");
		await this.#deps.tailscaleAction(action);
	}

	/** A known host forgotten here: its link and bots go, the core ends its own link and drops the record. */
	async removeHost(deviceId: unknown): Promise<RemoteState> {
		await this.hostUnlinking(deviceId);
		await (await this.#sharing).removeHost(deviceId as string);
		return this.hostRemoved(deviceId);
	}

	/** Before the core removes a host (`remote:remove-host`): this computer's link to it and its bots go. */
	async hostUnlinking(deviceId: unknown): Promise<void> {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		this.#unlink(deviceId);
		await this.#tellBots(deviceId, { forget: true });
	}

	/** The core removed a host (`Devices::remove_host`): the windows read its sessions and the state again. */
	hostRemoved(deviceId: unknown): RemoteState {
		if (typeof deviceId !== "string") throw codedError("remote_unknown_device", "Unknown device");
		this.#deps.broadcast(IPC_EVENTS.SESSIONS_CHANGED, { device: deviceId } satisfies IpcSessionsChanged);
		return this.#broadcastState();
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
		if (!this.#hostEnabled()) return null;
		const peer = this.#peer(deviceId);
		return peer ? this.#deps.services.reviveTab(peer, marker) : null;
	}

	/**
	 * The tabs a paired host keeps running for this computer that no connection holds (`tabs.kept`), the ones that
	 * still have work, checked by the core (`devices/host_call.rs`): null from a host that does not know the method (an
	 * older Momo); an entry it cannot read is left out.
	 */
	async keptTabs(deviceId: string): Promise<KeptTab[] | null> {
		return (await this.#coreRead<{ tabs: KeptTab[] | null }>(deviceId, "remote.client.keptTabs")).tabs;
	}

	/** One of the core's checked reads on host `deviceId`'s link, failing as `request` does. */
	async #coreRead<T>(deviceId: string, method: string, params: object = {}): Promise<T> {
		const link = this.#links.get(deviceId);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		try {
			return await link.client.call<T>(method, params);
		} catch (error) {
			if (!(error instanceof RemoteError)) throw error;
			// The core already read a link's failure as `request` does (`fault_of`): an uncoded one is its message alone.
			if (error.code !== "port_error" && isIpcErrorCode(error.code) && !/\[[a-z_]+\] /.test(error.message))
				throw codedError(error.code, error.message);
			throw new Error(error.message);
		}
	}

	/**
	 * The sessions a paired host deleted (`host.sessionsDeleted`), as its person deletes them, and the ones this
	 * computer's tabs on it hold that it deleted while the link was down (read by the core as the link comes up).
	 */
	onHostSessionsDeleted(listener: (hostId: string, paths: string[], backend?: IpcAgentBackendId) => void): () => void {
		this.#hostSessionsDeleted.add(listener);
		return () => this.#hostSessionsDeleted.delete(listener);
	}

	/** `paths`: the session paths the host deleted, at least one (the core checked them, `notices.rs`). */
	#sessionsDeleted(hostId: string, paths: string[], rawBackend?: unknown): void {
		// An unreadable or omp backend records the path's tombstone, as an older host's push does.
		const parsed = parseIpcAgentBackendId(rawBackend);
		const backend = parsed?.kind === "omp" ? undefined : parsed;
		for (const listener of this.#hostSessionsDeleted) listener(hostId, paths, backend);
	}

	/**
	 * A tab on a known host, the core's (`tabs.rs`); throws `remote_unknown_device` when the host is not known. `pool`:
	 * the pool instance and tab the core's tab feeds, and the events a shown tab forwards (`FORWARDED_TAB_EVENTS`).
	 */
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
		pool?: { instance: () => number; tab: string; forward: Record<string, string> },
	): CoreRemoteTab {
		const link = this.#links.get(deviceId);
		if (!link) throw codedError("remote_unknown_device", "The device is not paired");
		const relay = this.#deps.signInRelay;
		const hostName = () => (this.#links.get(deviceId) ?? link).client.host.name;
		const sidecar = new CoreRemoteTab({
			client: link.client,
			rtab,
			cwd,
			kind,
			fresh,
			...(backend ? { backend } : {}),
			...(backend && backend.kind !== "omp" && resumeHandle !== undefined ? { resumeHandle } : {}),
			...(sessionTitle ? { sessionTitle } : {}),
			...(workerRoute ? { workerRoute } : {}),
			pool: () => ({ instance: pool?.instance() ?? 0, tab: pool?.tab ?? rtab }),
			forward: pool?.forward ?? {},
			words: () => ({
				offline: this.#deps.offlineMessage(),
				unanswered: this.#deps.unansweredMessage(hostName()),
				...(relay ? { signInFailure: relay.failure(hostName()) } : {}),
			}),
			bytes: {
				transcripts: path.join(this.#deps.userData, "remote-transcripts"),
				transcriptsLimit: TRANSCRIPT_CACHE_BYTES,
				blobs: path.join(this.#deps.userData, "remote-image-blobs"),
				blobsLimit: IMAGE_BLOB_CACHE_BYTES,
			},
			...(relay ? { signIn: relay.port === undefined ? {} : { port: relay.port } } : {}),
			...(this.#deps.keepHostTabsOnQuit ? { keepOnHost: this.#deps.keepHostTabsOnQuit } : {}),
			...(this.#deps.logTab ? { log: this.#deps.logTab } : {}),
			// Through the device's current link: Connect pressed again makes a new one and moves the tab onto it.
			onDispose: () => {
				const current = this.#links.get(deviceId) ?? link;
				if (current.tabs.get(rtab) === sidecar) current.tabs.delete(rtab);
				this.#ports.closeTab(deviceId, rtab);
			},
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
	 * revoked or did not share with this computer). The core checks the bytes hash to the SHA-256 the host recorded
	 * (`artifact_corrupt` otherwise, `devices/host_call.rs`), so both computers hold the same artifact or this one holds none.
	 */
	async readSharedArtifact(device: string, id: string): Promise<{ artifact: SharedArtifact; bytes: Buffer }> {
		const answer = await this.#coreRead<{ artifact: SharedArtifact; dataBase64: string }>(
			device,
			"remote.client.sharedArtifact",
			{ id },
		);
		return { artifact: answer.artifact, bytes: Buffer.from(answer.dataBase64, "base64") };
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
		// Quitting is not turning sharing off: pref `remote.hostEnabled` stays as the user set it, and the core's
		// dispose stops the listener.
		this.#host?.close();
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
		// Stopped through the core either way, which stores that sharing is off.
		if (host) await host.stop();
		else await (await this.#sharing).setHost(false);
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
			held: () => this.#deps.heldSessions?.(deviceId) ?? [],
		});
		const link: HostLink = {
			client,
			itemsEpoch: 0,
			tabs: new Map(),
			sessions: new HostSessionList(deviceId, {
				read: params => this.request(deviceId, "sessions.list", params),
				broadcast: change => this.#deps.broadcast(IPC_EVENTS.SESSIONS_CHANGED, change),
				// The core's tabs read whether the host lists a session they reopen (`tab.open`'s `sessionRef`).
				listed: refs => core().push("remote.tab.listed", { device: deviceId, refs }),
			}),
			relays: new Map(),
		};
		client.on("state", state => {
			if (this.#links.get(deviceId) !== link) return;
			// The agent's tunnel to a host tab's relay ends with the link (the host closes its end as the connection ends).
			if (state !== "online") for (const relay of [...link.relays.values()]) relay.linkLost();
			// So does a host tab's dev server here: the host ends its side with the connection.
			if (state !== "online") this.#ports.linkLost(deviceId);
			// What the host worked on is unknown while the link is down: its rows go quiet rather than stay lit.
			if (state !== "online") {
				link.sessions.disconnected();
				link.itemsEpoch++;
				clearTimeout(link.mirrorRetry);
				link.mirrorRetry = undefined;
				link.mirrorRetries = 0;
				link.itemsMode = undefined;
				link.mirrorVersion = undefined;
				link.mirrorReading = false;
				link.mirrorDirty = false;
				link.legacyReady = false;
				link.legacyPull = undefined;
				this.#deps.modelWaitHostCounts?.(deviceId, undefined);
				if (link.summaries) {
					link.summaries = undefined;
					this.#deps.broadcast(IPC_EVENTS.SESSION_SUMMARIES_CHANGED, {
						device: deviceId,
						change: OFFLINE_SUMMARIES,
					} satisfies SummariesChanged);
				}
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
			// Its session list went stale while it was away (or never loaded).
			link.sessions.stale();
			for (const listener of this.#hostOnline) listener(deviceId);
		});
		client.on("view", () => {
			if (this.#links.get(deviceId) === link) this.#broadcastState();
		});
		// What the core checked of the host's notices (`devices/notices.rs`), each passed on here.
		client.on("notice", notice => {
			if (this.#links.get(deviceId) !== link) return;
			switch (notice.kind) {
				case "modelWait":
					// The host's own count (its account); none from an older host leaves this computer's view.
					this.#deps.modelWaitHostCounts?.(deviceId, notice.data.counts);
					return;
				case "models":
					// The windows read the focused tab's catalog and the open list again, which is that host's when a tab of it is focused.
					this.#deps.broadcast(IPC_EVENTS.MODELS_CONFIG_CHANGED, undefined);
					return;
				case "sessionLinks":
					this.#deps.broadcast(IPC_EVENTS.SESSION_LINKS_CHANGED, {
						device: deviceId,
					} satisfies IpcSessionLinksChanged);
					return;
				case "summaries": {
					// The core tells only a change that applies here: the whole set, or a delta on the version held.
					const next = applySummaryChange(link.summaries ?? null, notice.data);
					if (!next || client.state !== "online") return;
					link.summaries = next;
					this.#deps.broadcast(IPC_EVENTS.SESSION_SUMMARIES_CHANGED, {
						device: deviceId,
						change: notice.data,
					} satisfies SummariesChanged);
					return;
				}
				case "projects": {
					// Checked here with the schema main's own reads of `host.projects.command` share.
					const state = SidebarProjectsStateSchema.safeParse(notice.data);
					if (!state.success) return;
					const update: IpcSidebarProjects = { device: deviceId, state: state.data };
					this.#deps.broadcast(SIDEBAR_PROJECTS_STATE, update);
					for (const listener of this.#hostProjects) listener(deviceId, state.data);
					return;
				}
				case "sessionsDeleted":
					this.#sessionsDeleted(deviceId, notice.data.paths, notice.data.backend);
					return;
				case "autopilot":
					for (const listener of this.#autopilotNotices) listener(deviceId, notice.data);
					return;
				case "itemCheck": {
					// The host asks whether this computer still grants its managed worker the item; answered while this
					// link and the pairing it was made under stand.
					const current = () =>
						this.#links.get(deviceId) === link &&
						client.state === "online" &&
						this.#snapshot()?.hosts.some(h => h.deviceId === deviceId && h.staticPub === paired.staticPub);
					if (!current()) return;
					const { request, tab, check } = notice.data;
					void this.#deps
						.bots?.()
						?.ownerGrantsPeerItem?.(deviceId, tab, check)
						.then(verdict =>
							current() ? client.request("host.item.verdict", { request, ...verdict }) : undefined,
						)
						.catch(() => {});
					return;
				}
				case "botsRoom":
					// The host's bot answered this computer's group (it asked the bot with `roomAsk`).
					void this.#deps
						.bots?.()
						?.roomPost({ device: deviceId, ...notice.data })
						.catch(() => {});
					return;
				case "itemsV2":
					if (link.itemsFeedRequested && client.state === "online") {
						void this.#readBots(deviceId, link);
						for (const listener of this.#itemsListeners) listener(deviceId, false);
					}
					return;
				case "bots": {
					if (link.itemsMode !== "legacy" && !this.#legacyBotsDemand) return;
					if (client.state !== "online") return;
					if (link.itemsMode === "legacy" && link.itemsFeedRequested)
						for (const listener of this.#itemsListeners) listener(deviceId, true);
					const epoch = link.itemsEpoch;
					void this.#tellBots(deviceId, { online: true, change: notice.data })
						.then(async applied => {
							if (applied !== false) return;
							await link.legacyPull;
							this.#connected(deviceId, link, epoch);
							if (link.itemsMode === "legacy" || this.#legacyBotsDemand) await this.#readLegacy(deviceId, link);
						})
						.catch(() => {});
					return;
				}
				case "sessionsChanged":
					if (client.state === "online") link.sessions.hostChanged(notice.data);
					return;
				case "ompUpdate": {
					const update: IpcHostOmpUpdate = { device: deviceId, state: notice.data };
					this.#deps.broadcast(IPC_EVENTS.HOST_OMP_UPDATE_STATE, update);
					return;
				}
				case "schedules": {
					// The link checks this notice with the same decoder as a schedule command reply.
					const update: IpcHostSchedules = { device: deviceId, state: notice.data as SchedulesState };
					this.#deps.broadcast(IPC_EVENTS.HOST_SCHEDULES_STATE, update);
					return;
				}
				case "previewRelay":
					link.relays.get(notice.data.rtab)?.receive(notice.data);
					return;
				case "portTunnel":
					this.#ports.receive(notice.data);
					return;
			}
		});
		this.#links.set(deviceId, link);
		client.connect();
	}

	#unlink(deviceId: string): void {
		const link = this.#links.get(deviceId);
		if (!link) return;
		// close() reports offline to the tabs first; they stay, showing the host as unreachable.
		link.client.close();
		clearTimeout(link.mirrorRetry);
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

	/**
	 * A second invalidation while the mirror reads requests the next delta, never a concurrent older seed. A read that
	 * fails while the link stays up is tried again (`#retryBots`).
	 */
	async #readBots(device: string, link: HostLink): Promise<void> {
		if (!this.#deps.bots?.()) return;
		if (link.mirrorReading) {
			link.mirrorDirty = true;
			return;
		}
		clearTimeout(link.mirrorRetry);
		link.mirrorRetry = undefined;
		link.mirrorReading = true;
		const epoch = link.itemsEpoch;
		let failed = false;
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
								tab.sessionGone();
						}
					}
				} else if (applied === false && feed.kind === "delta") {
					link.mirrorVersion = undefined;
					link.mirrorDirty = true;
				}
			} while (link.mirrorDirty);
		} catch {
			// A broken v2 reply is not an old host: the last copy stays, and the feed is read again shortly.
			failed = true;
		} finally {
			if (epoch === link.itemsEpoch) link.mirrorReading = false;
		}
		if (!failed) link.mirrorRetries = 0;
		else this.#retryBots(device, link, epoch);
	}

	/**
	 * A failed feed read on a link that is still up (a lost reply, a busy host) is tried again after `BOTS_RETRY_MS`,
	 * doubling, `BOTS_RETRIES` times; after that the last copy stays until the host's next notice or the link's return.
	 */
	#retryBots(device: string, link: HostLink, epoch: number): void {
		const tries = link.mirrorRetries ?? 0;
		const current = () =>
			!this.#disposed &&
			this.#links.get(device) === link &&
			epoch === link.itemsEpoch &&
			link.client.state === "online";
		if (tries >= BOTS_RETRIES || link.mirrorRetry || !current()) return;
		link.mirrorRetries = tries + 1;
		link.mirrorRetry = setTimeout(
			() => {
				link.mirrorRetry = undefined;
				if (current()) void this.#readBots(device, link);
			},
			BOTS_RETRY_MS * 2 ** tries,
		);
		link.mirrorRetry.unref?.();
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

	/** A paired host's session summaries as this computer holds them; null while offline or from an older host. */
	summaries(deviceId: string): VersionedSummaries | null {
		const link = this.#links.get(deviceId);
		return link?.client.state === "online" ? (link.summaries ?? null) : null;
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
		// What the host told of itself on the link that is up, as the core's client holds it (`devices/host_view.rs`).
		if (client.remoteOpened) view.remoteOpened = client.remoteOpened;
		if (client.webUrl) view.webUrl = client.webUrl;
		return view;
	}

	#broadcastState(): RemoteState {
		const state = this.state();
		this.#deps.broadcast(IPC_EVENTS.REMOTE_STATE, state);
		return state;
	}
}

/** The computer's host name without `.local`: its device name while it has neither a stored nor a tailnet one. */
function localHostName(): string {
	return hostname().replace(/\.local$/i, "");
}

function toHostView(deviceId: string, name: string, state: HostView["state"] = "offline"): HostView {
	return { deviceId, name, state };
}
