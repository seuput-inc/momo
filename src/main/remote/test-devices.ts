/**
 * Test-only rig: RemoteDevices on 127.0.0.1 with a fake Tailscale per computer (what `status --json` and `whois`
 * would say), each with its own userData and prefs (a `prefs.json` there, the core's as the app's). Loopback counts as the tailnet (`loopback: true`, as the e2e
 * harness's `MOMO_TEST_REMOTE_LOOPBACK`), so a host and a device in one process share through real sockets.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { vi } from "vitest";
import type { RemoteState, RemoteTailnetPhase, TailnetComputer } from "../../shared/ipc-types";
import { hub } from "../core/hub";
import { core } from "../core/process";
import { PrefsStore } from "../prefs-store";
import type { TailnetNode, TailscaleStatus } from "../tailscale/status";
import type { TailnetPeer } from "../tailscale/whois";
import { WebBlocks } from "../web/blocks-store";
import { IPC_POLICY } from "../web/ipc-policy";
import { RemoteDevices, type RemoteDevicesDeps } from "./devices";
import type { LocalHostServices } from "./host-services";
import { loadIdentity } from "./identity";
import { freePortRun } from "./test-ports";

export const LOGIN = "me@example.com";
export const LOOPBACK = "127.0.0.1";

/** What this computer's Tailscale says: its own login and addresses, the other nodes, and who each address is. */
export interface FakeTailnet {
	phase: RemoteTailnetPhase;
	login: string;
	selfIps: string[];
	peers: TailnetNode[];
	whois: Map<string, TailnetPeer>;
	/** Each `whois` answer comes this much later (a host's gate on a slow runner). */
	whoisDelayMs?: number;
}

export function fakeTailnet(patch: Partial<FakeTailnet> = {}): FakeTailnet {
	return { phase: "ready", login: LOGIN, selfIps: [LOOPBACK], peers: [], whois: new Map(), ...patch };
}

function statusOf(tailnet: FakeTailnet): TailscaleStatus | null {
	if (tailnet.phase !== "ready") return null;
	return {
		backendState: "Running",
		backend: "running",
		version: "1.104.1",
		authUrl: null,
		dnsName: null,
		userId: 1,
		login: tailnet.login,
		certDomains: [],
		magicDns: true,
		capabilities: [],
		keyExpiry: null,
		updateAvailable: false,
		phones: [],
		selfIps: tailnet.selfIps,
		selfNodeId: null,
		selfName: null,
		peers: tailnet.peers,
	};
}

/** What the host computer of a rig runs: its own services (default: fakes) and where its `remote-link` lines go. */
export interface HostOptions {
	services?: LocalHostServices;
	bots?: RemoteDevicesDeps["bots"];
	heldSessions?: RemoteDevicesDeps["heldSessions"];
	logLink?: (event: string, details: Record<string, unknown>) => void;
}

export interface Computer {
	devices: RemoteDevices;
	/** Called on every `remote:state` broadcast. */
	listeners: Set<() => void>;
	/** The last `remote:tailnet` push. */
	tailnet: { pushed: TailnetComputer[] };
	/** Every other push to this computer's windows (the host events a device broadcasts), in order. */
	broadcasts: { channel: string; data: unknown }[];
	prefs: PrefsStore;
	/** `sidebar-device-order.json`, where the core keeps the sidebar's device order (`devices/section_order.rs`). */
	order: PrefsStore;
	userData: string;
	/** The window's sidebar device order, set on this computer's devices instance (`remote.devices.setOrder`). */
	setOrder: (order: unknown) => Promise<void>;
	/** A change the core makes on this computer's devices instance (`remote.devices.<method>`, `devices/naming.rs`). */
	naming: (method: "setName" | "renameHost" | "renamePeer" | "dismissForgotten", arg?: unknown) => Promise<void>;
	fake: FakeTailnet;
	blocks: WebBlocks;
	/** The person's answer to "approve new devices", and who was asked about. */
	confirm: { answer: boolean; asked: string[] };
	allowed: string[];
	/** The fake host services: `call`'s 4th argument is the connection a device's request came on. */
	services: {
		call: ReturnType<typeof vi.fn>;
		disposeAll: ReturnType<typeof vi.fn>;
		dropPeer: ReturnType<typeof vi.fn>;
		observeBotHomes: ReturnType<typeof vi.fn>;
		modelsChanged: ReturnType<typeof vi.fn>;
	};
}

export class DevicesRig {
	readonly #dirs: string[] = [];
	readonly #running: RemoteDevices[] = [];
	readonly #savedPort = process.env.MOMO_REMOTE_PORT;

	/** A run of free ports (`freePortRun`); the host takes its first (or a successor) and the device probes the same list. */
	async pickPort(): Promise<number> {
		const port = await freePortRun();
		process.env.MOMO_REMOTE_PORT = String(port);
		return port;
	}

	async computer(
		name: string,
		fake: FakeTailnet,
		options: { userData?: string; seedPrefs?: Record<string, unknown> } & HostOptions = {},
	): Promise<Computer> {
		const dir = options.userData ?? (await fs.mkdtemp(path.join(os.tmpdir(), "momo-devices-")));
		if (!options.userData) this.#dirs.push(dir);
		const prefs = new PrefsStore(path.join(dir, "prefs.json"));
		for (const [key, value] of Object.entries(options.seedPrefs ?? {})) prefs.set(key, value);
		if (!prefs.has("remote.deviceName")) prefs.set("remote.deviceName", name);
		const listeners = new Set<() => void>();
		const tailnet = { pushed: [] as TailnetComputer[] };
		const broadcasts: { channel: string; data: unknown }[] = [];
		const blocks = new WebBlocks(dir);
		await blocks.ready();
		const confirm = { answer: true, asked: [] as string[] };
		const allowed = [LOGIN];
		const services = {
			onRunningChange: vi.fn(() => () => {}),
			attachQuota: vi.fn(),
			observeBotHomes: vi.fn(),
			disposeAll: vi.fn(),
			runningPeers: () => [],
			dropPeer: vi.fn(),
			call: vi.fn(async () => null),
			disconnected: vi.fn(),
			modelsChanged: vi.fn(),
		};
		const devices = new RemoteDevices({
			userData: dir,
			identity: await loadIdentity(dir),
			appVersion: "1.0.0",
			prefs: { get: key => prefs.get(key), set: (key, value) => prefs.set(key, value) },
			broadcast: (channel, data) => {
				if (channel === "remote:state") for (const listener of [...listeners]) listener();
				else if (channel === "remote:tailnet") tailnet.pushed = structuredClone(data as TailnetComputer[]);
				else broadcasts.push({ channel, data });
			},
			services: options.services ?? (services as unknown as LocalHostServices),
			bots: options.bots,
			heldSessions: options.heldSessions,
			logLink: options.logLink,
			machineInfo: () => ({ platform: "darwin", ompVersion: "18.8.0", home: "/home/u", sep: "/" }),
			offlineMessage: () => "offline",
			unansweredMessage: device => `${device} has not answered`,
			powerSaveBlocker: { start: () => 1, stop: () => {} },
			tailnet: {
				status: async () => statusOf(fake),
				phase: async () => fake.phase,
				whois: async ip => {
					if (fake.whoisDelayMs) await new Promise(resolve => setTimeout(resolve, fake.whoisDelayMs));
					return fake.whois.get(ip) ?? null;
				},
			},
			allowedUsers: () => allowed,
			adoptLogin: () => {},
			blocks: () => blocks,
			confirm: async details => {
				confirm.asked.push(details.name);
				return confirm.answer;
			},
			loopback: true,
		});
		this.#running.push(devices);
		// As the app's launch does: the core's records are mirrored before anything reads the state.
		await devices.ready();
		return {
			devices,
			listeners,
			tailnet,
			broadcasts,
			prefs,
			order: new PrefsStore(path.join(dir, "sidebar-device-order.json")),
			userData: dir,
			setOrder: async order => {
				await core().call("remote.devices.setOrder", { devices: await devices.coreInstance(), arg: order });
			},
			naming: async (method, arg) => {
				await core().call(`remote.devices.${method}`, { devices: await devices.coreInstance(), arg });
			},
			fake,
			blocks,
			confirm,
			allowed,
			services,
		};
	}

	/** A host B sharing itself and a device A that sees it as node `nSTUDIO`; B sees A as node `nLAPTOP`. */
	async pair(host: HostOptions = {}, viewer: HostOptions = {}): Promise<{ a: Computer; b: Computer }> {
		await this.pickPort();
		const b = await this.computer(
			"Studio",
			fakeTailnet({ whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]) }),
			host,
		);
		b.devices.start();
		await b.devices.setHostEnabled(true);
		await until(b, state => state.host.port !== null);
		const a = await this.computer("Laptop", fakeTailnet({ peers: [studioNode()] }), viewer);
		a.devices.start();
		return { a, b };
	}

	/** Pair, then connect A to B; resolves once both sides see the link. */
	async connected(host: HostOptions = {}): Promise<{ a: Computer; b: Computer; hostId: string }> {
		const { a, b } = await this.pair(host);
		const view = await a.devices.connect("nSTUDIO");
		await until(a, state => state.hosts[0]?.state === "online");
		await until(b, state => state.host.peers[0]?.online === true);
		return { a, b, hostId: view.deviceId };
	}

	async dispose(): Promise<void> {
		for (const devices of this.#running.splice(0)) await devices.dispose();
		for (const dir of this.#dirs.splice(0)) await fs.rm(dir, { recursive: true, force: true });
		if (this.#savedPort === undefined) delete process.env.MOMO_REMOTE_PORT;
		else process.env.MOMO_REMOTE_PORT = this.#savedPort;
	}
}

export function studioNode(patch: Partial<TailnetNode> = {}): TailnetNode {
	return {
		nodeId: "nSTUDIO",
		name: "studio",
		ips: [LOOPBACK],
		os: "macOS",
		online: true,
		login: LOGIN,
		endpoints: [],
		...patch,
	};
}

/** Resolves once `done` holds for the computer's state, checked on every broadcast; the timer is only a failure deadline. */
export function until(c: Computer, done: (state: RemoteState) => boolean, deadlineMs = 5_000): Promise<RemoteState> {
	const { promise, resolve, reject } = Promise.withResolvers<RemoteState>();
	const check = () => {
		const state = c.devices.state();
		if (!done(state)) return;
		c.listeners.delete(check);
		clearTimeout(deadline);
		resolve(state);
	};
	const deadline = setTimeout(() => {
		c.listeners.delete(check);
		reject(new Error(`gave up: ${JSON.stringify(c.devices.state())}`));
	}, deadlineMs);
	c.listeners.add(check);
	check();
	return promise;
}

/** Show a paired tab in the core's desktop pool so a test uses the same Files path as a real window. */
export async function showPeerTab(userData: string, device: string, cwd: string, tab = "t1") {
	await core().call("ipc.start", { policy: IPC_POLICY, userData });
	const pool = hub().nextId();
	hub().open(
		pool,
		"pool",
		{},
		{
			ask: method => (method === "facts" ? { [tab]: { cwd } } : null),
			item: () => {},
			lost: () => {},
		},
	);
	hub().call(pool, "seed", { tabs: [{ win: 42, tab, cwd, device }] });
	return {
		changeFolder: (next: string) => {
			cwd = next;
		},
		invoke: async <T>(channel: string, path: string) => {
			const reply = await core().call<{ value: T }>("ipc.call", {
				caller: { key: "w42", window: 42 },
				dir: "invoke",
				channel,
				args: [{ path, tabId: tab }],
			});
			return { value: reply.result.value, bin: reply.bin };
		},
		close: () => hub().close(pool),
	};
}
