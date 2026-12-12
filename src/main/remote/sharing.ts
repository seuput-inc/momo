/**
 * Computer sharing's devices instance in the core (`crates/remote/src/remote/devices/`), as main holds it: the device
 * and host records, Tailscale's side, the host's listener and gate, and each known host's reconnecting client run
 * there. Main mirrors what the core tells (`remote.devices.state`) for its synchronous readers and answers what only
 * it can say. Only an injected rig supplies its own `policy`, `admit` and `tailnet`. A device's limits and counts are the core's `quota` hub instance's (`peer-quota.ts`).
 */
import { IPC_ERROR_CODES } from "../../shared/ipc-error-codes";
import type { HostView, PeerView, RemoteHostState, RemoteTailnetPhase, TailnetComputer } from "../../shared/ipc-types";
import { CORE_EXITED, CoreError, core } from "../core/process";
import { openAgain } from "../core/reopen";
import type { TailscaleStatus } from "../tailscale/status";
import type { TailnetPeer } from "../tailscale/whois";
import type { ClientWindow } from "../web/client-window";
import { onCoreAsk } from "./core-asks";
import type { TailnetVisitor } from "./host-server";
import type { PairedHost } from "./hosts-store";
import { type Identity, loadIdentity } from "./identity";
import type { PeerInfo } from "./peers-store";
import type { Liveness } from "./wire";

/** The parts of the Tailscale side computer sharing reads; `coreId` hands the core its own cached reads (tailnet.ts). */
export interface TailnetAccess {
	status(): Promise<TailscaleStatus | null>;
	phase(): Promise<RemoteTailnetPhase>;
	whois(ip: string): Promise<TailnetPeer | null>;
	coreId?(): Promise<number>;
}

export interface SharingOptions {
	identity: Identity;
	userData: string;
	appVersion: string;
	/**
	 * Main's `prefs.json`: the core keeps this computer's name, the forgotten hosts and when code-paired hosts were
	 * matched there (`devices/naming.rs`), and imports an older release's sidebar device order from it once
	 * (`devices/section_order.rs`, which keeps the order in `sidebar-device-order.json`).
	 */
	prefsFile?: string;
	/** The computer's host name without `.local`: its name while it has neither a stored nor a tailnet one. */
	hostName: string;
	tailnet: TailnetAccess;
	/** Only a test rig overrides Mobile web's policy and approval. */
	nativeAccess?: boolean;
	policy?: (who: { nodeId: string; login: string }) => { allowedUsers: readonly string[]; blocked: boolean };
	/** Whether a new device may be recorded (the person's approval when they asked to be asked). */
	admit?: (visitor: TailnetVisitor, name: string) => Promise<boolean>;
	/** Tests only: loopback counts as a tailnet address (`MOMO_TEST_REMOTE_LOOPBACK`). */
	loopback?: boolean;
	/** First port tried; `MOMO_REMOTE_PORT` or 47821 otherwise (address.rs). */
	port?: number;
	/** Tests: ports the system refuses, with its code (`EACCES`). */
	refusePorts?: Record<number, string>;
	/** Tests: the links' ping and dead timers, and how often the traffic line is written. */
	liveness?: Liveness;
	trafficMs?: number;
	/** Count each device link's traffic for the `remote-link` log. */
	traffic?: boolean;
	/** The host's keep-awake policy (keep-awake.ts), driven by the core; asked again for each instance opened. */
	keepAwake?: () => Promise<number>;
	keepAwakeEnabled?: boolean;
	/** A line in the runtime log (`source: "remote"`). */
	log?: (event: string, details: Record<string, unknown>) => void;
	/** What changed, each time the core tells it. */
	onState?: (snapshot: SharingSnapshot) => void;
	onHostClient?: (host: PairedHost, client: number, generation: number) => void;
	onHostRemoved?: (device: string) => void;
	onPeerRevoked?: (device: string) => void;
	onPeerLimitsSet?: (device: string) => void;
	onComputers?: (computers: TailnetComputer[]) => void;
	onAdoptLogin?: (login: string) => void;
	/** Code-paired hosts were matched (or forgotten, `removed`) once. */
	onMigrated?: (migration: { at: number; forgotten: string[]; removed: string[] }) => void;
}

export interface SharingSnapshot {
	phase: RemoteTailnetPhase;
	tailnetName: string | null;
	host: Omit<RemoteHostState, "peers"> & { peers: Omit<PeerView, "limits" | "usage">[] };
	peers: PeerInfo[];
	hosts: PairedHost[];
	deviceSectionOrder: string[];
	/** This computer's one device name. */
	name: string;
	/** Code-paired hosts the migration did not find, until the person read it. */
	forgotten: string[];
	/** Pref `remote.hostEnabled`: sharing is on (stored by `setHost`). */
	hostEnabled: boolean;
}

export const EMPTY_SHARING: SharingSnapshot = {
	phase: "not-running",
	tailnetName: null,
	host: {
		enabled: false,
		name: "",
		port: null,
		addresses: [],
		listenError: null,
		keepAwake: true,
		keepingAwake: false,
		peers: [],
		usedBy: [],
	},
	peers: [],
	hosts: [],
	deviceSectionOrder: [],
	name: "",
	forgotten: [],
	hostEnabled: false,
};

const instances = new Map<number, SharingCore>();
let routed = false;

function route(): void {
	if (routed) return;
	routed = true;
	const process = core();
	process.on("remote.devices.state", data => {
		const { devices, ...snapshot } = data as { devices: number } & SharingSnapshot;
		instances.get(devices)?.told(snapshot);
	});
	process.on("remote.devices.watchChanged", data => {
		const { devices, watcher, on } = data as { devices: number; watcher: number; on: boolean };
		instances.get(devices)?.watchChanged(watcher, on);
	});
	process.on("remote.devices.hostClient", (data, _bin, generation) => {
		const { devices, host, client } = data as { devices: number; host: PairedHost; client: number };
		instances.get(devices)?.options.onHostClient?.(host, client, generation);
	});
	for (const [event, listener] of [
		["remote.devices.hostRemoved", "onHostRemoved"],
		["remote.devices.peerRevoked", "onPeerRevoked"],
		["remote.devices.peerLimitsSet", "onPeerLimitsSet"],
	] as const) {
		process.on(event, data => {
			const { devices, device } = data as { devices: number; device: string };
			instances.get(devices)?.options[listener]?.(device);
		});
	}
	process.on("remote.devices.computers", data => {
		const { devices, computers } = data as { devices: number; computers: TailnetComputer[] };
		instances.get(devices)?.options.onComputers?.(computers);
	});
	process.on("remote.devices.adoptLogin", data => {
		const { devices, login } = data as { devices: number; login: string };
		instances.get(devices)?.options.onAdoptLogin?.(login);
	});
	process.on("remote.devices.migrated", data => {
		const { devices, ...migration } = data as { devices: number; at: number; forgotten: string[]; removed: string[] };
		instances.get(devices)?.migrated(migration);
	});
	// The instances' numbers died with the core: each opens again in the next one, under a new number.
	process.on(CORE_EXITED, () => {
		const lost = [...instances.values()];
		instances.clear();
		for (const sharing of lost) sharing.lost();
	});
	process.on("remote.log", data => {
		const { host, event, details } = data as { host: number; event: string; details: Record<string, unknown> };
		instances.get(host)?.options.log?.(event, details);
	});
}

let injected = false;

function routeInjectedAccess(): void {
	if (injected) return;
	injected = true;
	onCoreAsk("tailnet", async ask => {
		const sharing = instances.get(ask.devices as number);
		if (!sharing) return null;
		const { tailnet } = sharing.options;
		if (ask.op === "whois") return tailnet.whois(String(ask.ip ?? ""));
		if (ask.op === "phase") return tailnet.phase().catch((): RemoteTailnetPhase => "not-running");
		return tailnet.status();
	});
	// No answer (an instance gone, a policy that threw) is refused at the gate (`protocol`), never read as an unset list.
	onCoreAsk(
		"policy",
		ask => {
			const sharing = instances.get(ask.devices as number);
			return sharing?.options.policy?.({ nodeId: String(ask.nodeId), login: String(ask.login) }) ?? null;
		},
		null,
	);
	onCoreAsk(
		"admit",
		async ask => {
			const sharing = instances.get(ask.devices as number);
			if (!sharing?.options.admit) return false;
			return sharing.options.admit(ask.visitor as TailnetVisitor, String(ask.name ?? "")).catch(() => false);
		},
		false,
	);
}

/** The core's instance as the core that runs it numbers it: a request to it names both, so a later core never hears it. */
interface Opened {
	devices: number;
	generation: number;
}

interface OpenedAnswer {
	devices: number;
	state: { devices: number } & SharingSnapshot;
}

/** What a devices instance was told since it opened: a core that opens it again is brought to the same. */
interface Settings {
	loopback: boolean;
	keepAwakeEnabled: boolean;
	runningPeers?: string[];
}

export class SharingCore {
	readonly options: SharingOptions;
	#id = 0;
	#snapshot: SharingSnapshot = EMPTY_SHARING;
	/** The open instance; while the core that held it is replaced, the one the next core is giving. */
	#opened: Promise<Opened>;
	/** The instance as the core running now holds it; null while it is not open (before the first answer, or after a loss). */
	#ready: Opened | null = null;
	/** Bumped by every loss, so an attempt to open again that a later loss superseded gives up. */
	#epoch = 0;
	#disposed = false;
	/** An attempt to open again is running (the next core may take a while to start). */
	#reopening = false;
	readonly #settings: Settings;
	#started = false;
	/** Watches to restore, with each live window's close-listener cleanup when the shell supplied one. */
	readonly #watchers = new Map<number, (() => void) | undefined>();
	#watchWindow?: (id: number) => ClientWindow | undefined;

	private constructor(options: SharingOptions) {
		this.options = options;
		this.#settings = {
			loopback: options.loopback === true,
			keepAwakeEnabled: options.keepAwakeEnabled === true,
		};
		this.#opened = this.#openInCore().then(opened => this.#adopt(opened));
	}

	static async open(options: SharingOptions): Promise<SharingCore> {
		route();
		if (!options.nativeAccess) routeInjectedAccess();
		const sharing = new SharingCore(options);
		await sharing.#opened;
		return sharing;
	}

	/** The instance's number in the core running now; changes when the core ends and it opens again. */
	get id(): number {
		return this.#id;
	}

	/** Resolves with the instance's number once it is open in the core that runs now (again after a core ended). */
	async opened(): Promise<number> {
		return (await this.#opened).devices;
	}

	/** What the core told last. */
	get snapshot(): SharingSnapshot {
		return this.#snapshot;
	}

	/** A state event from the core. */
	told(snapshot: SharingSnapshot): void {
		this.#snapshot = snapshot;
		this.options.onState?.(snapshot);
	}

	/** Code-paired hosts were matched once (the core stored when, so a core that opens this again does not again). */
	migrated(migration: { at: number; forgotten: string[]; removed: string[] }): void {
		this.options.onMigrated?.(migration);
	}

	async #openInCore(): Promise<OpenedAnswer & { generation: number }> {
		const { options } = this;
		// Asked now, not at construction: the Tailscale and keep-awake instances this one uses open again by themselves.
		const [tailnet, keepAwake] = await Promise.all([options.tailnet.coreId?.(), options.keepAwake?.()]);
		const params = {
			identity: options.identity.deviceId,
			userData: options.userData,
			appVersion: options.appVersion,
			nativeAccess: options.nativeAccess === true,
			...(options.prefsFile ? { prefsFile: options.prefsFile } : {}),
			hostName: options.hostName,
			loopback: this.#settings.loopback,
			portSetting: process.env.MOMO_REMOTE_PORT,
			traffic: options.traffic === true,
			keepAwakeEnabled: this.#settings.keepAwakeEnabled,
			// A paired host's failure with one of these reaches a window with its code (`remote:list-dirs`, `remote:accounts`).
			knownCodes: IPC_ERROR_CODES,
			...(options.port !== undefined ? { port: options.port } : {}),
			...(options.refusePorts ? { refuse: options.refusePorts } : {}),
			...(options.liveness ? { liveness: options.liveness } : {}),
			...(options.trafficMs !== undefined ? { trafficMs: options.trafficMs } : {}),
			...(tailnet !== undefined ? { tailnet } : {}),
			...(keepAwake !== undefined ? { keepAwake } : {}),
		};
		const { result, generation } = await core().call<OpenedAnswer>("remote.devices.open", params);
		return { ...result, generation };
	}

	/** The core's instance is this one from now on: its events and questions reach it by that number. */
	#adopt(answer: OpenedAnswer & { generation: number }): Opened {
		const { devices: _id, ...snapshot } = answer.state;
		this.#id = answer.devices;
		this.#snapshot = snapshot;
		instances.set(this.#id, this);
		this.#ready = { devices: answer.devices, generation: answer.generation };
		return this.#ready;
	}

	/**
	 * The core ended and took the instance with it: its listener, its poll and every client's loop are gone, and the
	 * records on disk are what the next core reads. Opens it again there and tells it what this one had been told.
	 */
	lost(): void {
		if (this.#disposed) return;
		const epoch = ++this.#epoch;
		// Nothing listens while there is no core, and the number it had names no instance in the next one.
		this.#id = 0;
		this.#ready = null;
		const { host } = this.#snapshot;
		this.#snapshot = {
			...this.#snapshot,
			host: {
				...host,
				port: null,
				addresses: [],
				listenError: null,
				keepingAwake: false,
				peers: host.peers.map(peer => ({ ...peer, online: false, appVersion: null })),
				usedBy: [],
			},
		};
		this.options.onState?.(this.#snapshot);
		this.#reopening = true;
		this.#opened = this.#reopen(epoch);
		this.#opened.catch(() => undefined);
	}

	async #reopen(epoch: number): Promise<Opened> {
		try {
			// The same exit has other listeners (the Tailscale and keep-awake instances forget their numbers): they have
			// run by the next turn.
			await Promise.resolve();
			const wanted = () => !this.#disposed && epoch === this.#epoch;
			const answer = await openAgain(async () => {
				// The core held this computer's private key; the next one reads it from its file.
				await loadIdentity(this.options.userData);
				return this.#openInCore();
			}, wanted);
			if (!answer) throw new CoreError("core_exited", "the devices instance was closed before it opened again");
			const opened = { devices: answer.devices, generation: answer.generation };
			if (!wanted()) {
				// A later loss or a dispose took over: this one belongs to a core that may still be running.
				void this.#callIn(opened, "remote.devices.dispose").catch(() => undefined);
				throw new CoreError("core_exited", "the devices instance opened again for nothing");
			}
			this.#adopt(answer);
			this.options.onState?.(this.#snapshot);
			this.#restore(opened);
			return opened;
		} finally {
			if (epoch === this.#epoch) this.#reopening = false;
		}
	}

	/** What was told the instance before, again: its settings, its poll, its listener, the views watching the tailnet. */
	#restore(opened: Opened): void {
		const failed = (what: string) => (error: unknown) =>
			this.options.log?.("restore-failed", { what, error: error instanceof Error ? error.message : String(error) });
		if (this.#settings.runningPeers !== undefined)
			this.#pushIn(opened, "remote.devices.configure", { runningPeers: this.#settings.runningPeers });
		void this.#callIn(opened, "remote.devices.start", { restoreOnly: !this.#started }, 60_000).catch(failed("start"));
		for (const watcher of this.#watchers.keys()) {
			void this.#callIn<TailnetComputer[]>(opened, "remote.devices.watch", { watcher, on: true }, 120_000).then(
				computers => this.options.onComputers?.(computers),
				failed("watch"),
			);
		}
	}

	#callIn<T = unknown>(opened: Opened, method: string, params: object = {}, timeoutMs?: number): Promise<T> {
		return core()
			.call<T>(
				method,
				{ devices: opened.devices, ...params },
				{ generation: opened.generation, ...(timeoutMs === undefined ? {} : { timeoutMs }) },
			)
			.then(answer => answer.result);
	}

	#pushIn(opened: Opened, method: string, params: object): void {
		if (core().generation === opened.generation) core().push(method, { devices: opened.devices, ...params });
	}

	/** At once while the instance is open, so a push or call keeps its place beside the caller's other calls to the core. */
	#call<T = unknown>(method: string, params: object = {}, timeoutMs?: number): Promise<T> {
		const ready = this.#ready;
		if (ready) return this.#callIn<T>(ready, method, params, timeoutMs);
		return this.#opened.then(opened => this.#callIn<T>(opened, method, params, timeoutMs));
	}

	#push(method: string, params: object): void {
		const ready = this.#ready;
		if (ready) this.#pushIn(ready, method, params);
		else
			void this.#opened.then(
				opened => this.#pushIn(opened, method, params),
				() => undefined,
			);
	}

	/** The core restores the host from its saved switch and starts the Tailscale poll. */
	start(): Promise<void> {
		this.#started = true;
		return this.#call("remote.devices.start", {}, 60_000);
	}

	/** One poll now; resolves once it ran. */
	poll(): Promise<void> {
		return this.#call("remote.devices.poll", {}, 60_000);
	}

	/** Sharing on or off, stored by the core (pref `remote.hostEnabled`); resolves once it listens (or tried) or stopped. */
	setHost(enabled: boolean): Promise<void> {
		return this.#call("remote.devices.setHost", { enabled }, 60_000);
	}

	rebind(): Promise<void> {
		return this.#call("remote.devices.rebind", {}, 60_000);
	}

	watch(watcher: number, on: boolean): Promise<TailnetComputer[]> {
		// A window may close while its devices instance is reopening. Remove it before restore can replay it.
		if (!on) this.watchChanged(watcher, false);
		return this.#call("remote.devices.watch", { watcher, on }, 120_000);
	}

	trackTailnetWindows(find: (id: number) => ClientWindow | undefined): void {
		this.#watchWindow = find;
		for (const watcher of this.#watchers.keys()) this.#trackWindow(watcher);
	}

	/** The core published an actual membership change, before waiting for the scan. */
	watchChanged(watcher: number, on: boolean): void {
		if (on) {
			if (this.#disposed || this.#watchers.has(watcher)) return;
			this.#watchers.set(watcher, undefined);
			this.#trackWindow(watcher);
		} else {
			this.#watchers.get(watcher)?.();
			this.#watchers.delete(watcher);
		}
	}

	#trackWindow(watcher: number): void {
		if (!this.#watchWindow || watcher === 0 || this.#watchers.get(watcher)) return;
		const win = this.#watchWindow(watcher);
		const closed = () => void this.watch(watcher, false).catch(() => {});
		if (!win) {
			// The close may have beaten the core's notification.
			closed();
			return;
		}
		win.once("closed", closed);
		this.#watchers.set(watcher, () => win.removeListener("closed", closed));
	}

	/**
	 * `{host}` once paired with `capabilities` in the hello (a window's `remote:connect` uses the core's own copy of
	 * `HELLO_CAPABILITIES`), or the window's code for the failure (`remote_tailscale_off`, `remote_<refusal>`,
	 * `remote_unreachable`, `remote_protocol`: `devices/commands.rs`).
	 */
	connect(
		nodeId: string,
		capabilities: object,
	): Promise<{ host: HostView } | { failed: { code: string; message: string } }> {
		return this.#call("remote.devices.connect", { nodeId, capabilities }, 120_000);
	}

	revoke(deviceId: string): Promise<boolean> {
		return this.#call("remote.devices.revoke", { deviceId });
	}

	/** Block a device in Mobile web's book and forget it (`Devices::block`, `devices/commands.rs`). */
	block(deviceId: string): Promise<void> {
		return this.#call("remote.devices.block", { deviceId });
	}

	configure(patch: Partial<Settings>): void {
		Object.assign(this.#settings, patch);
		this.#push("remote.devices.configure", patch);
	}

	wake(trigger: string): void {
		this.#push("remote.devices.wake", { trigger });
	}

	async dispose(): Promise<void> {
		// A core that ends from here on is not given another instance.
		this.#disposed = true;
		for (const remove of this.#watchers.values()) remove?.();
		this.#watchers.clear();
		// One still opening again gives its instance back itself (`#reopen`), however long the next core takes.
		const opened = this.#reopening ? null : await this.#opened.catch(() => null);
		if (opened) await this.#callIn(opened, "remote.devices.dispose").catch(() => undefined);
		if (instances.get(this.#id) === this) instances.delete(this.#id);
		this.#id = 0;
		this.#ready = null;
	}
}
