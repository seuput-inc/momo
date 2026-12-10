/**
 * The client side (A) of remote devices, as main holds it. `probeHost` asks an address whether an Momo host
 * answers there and lets this device in; `connectFirst` runs the handshake once with a host this device never
 * connected to and pins its key. A `RemoteClient` per known host mirrors the core's reconnecting client
 * (`crates/remote/src/remote/devices/client.rs`: the dial, the handshake, the 1 s → 30 s backoff, wake and the
 * refused-retry window). The core numbers every request on the link, keeps its deadline and matches its answer
 * (`remote.client.send`), telling it as `remote.client.answer` on the stream the link's events take: a reply's answer
 * before the frames behind it, a link's end after its `offline`. It hands each `tab.event` to the device's tab in the
 * core (`tabs.rs`), keeps what the host tells of itself (`host_view.rs`: its opened tabs and Mobile web address),
 * told here with the state, and checks the host's notices and session summaries (`notices.rs`), told here as `notice`.
 * The host's other events end in the core; main's own checked reads on the link are the core's too (`call`,
 * `host_call.rs`).
 */
import { EventEmitter } from "node:events";
import type { SharedBotsDelta } from "../../shared/bots";
import type { RemoteOpenedTab } from "../../shared/ipc-types";
import type { OmpUpdateState } from "../../shared/omp-update";
import type { SummaryDelta, VersionedSummaries } from "../../shared/session-summary";
import { CORE_EXITED, CoreError, core } from "../core/process";
import { openAgain } from "../core/reopen";
import type { AutopilotNoticeEvent, BotsRoomPost, PortTunnelEvent, PreviewRelayEvent } from "./app-protocol";
import { onCoreAsk } from "./core-asks";
import type { HostHello } from "./host-server";
import type { PairedHost } from "./hosts-store";
import type { Identity } from "./identity";
import type { PeerItemCheck } from "./item-work";
import { type TabHolder, tabHolderOf } from "./protocol";
import type { SharingCore } from "./sharing";
import { Link, type Liveness } from "./wire";

export type LinkState = "connecting" | "online" | "offline";

/** A line the core's client loop logs for its link (`remote-link` in gui-runtime.jsonl). */
export type LinkLogEvent = "down" | "attempt" | "up" | "gate-probe" | "deleted-read-failed";

/**
 * What may say the network or the computer changed: the client checks (online) or retries (offline) at once.
 * `peer`: the host's computer just connected to this one, so it is up now, even while a dial to it still hangs.
 */
export type WakeTrigger = "resume" | "unlock" | "online" | "tailnet" | "focus" | "peer";

export const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;
/** A core read on the link (`call`) waits for the request's own deadline and this much more. */
const CORE_CALL_SLACK_MS = 5_000;

/**
 * A remote failure with a stable code: the host's refusal (`REFUSAL_CODES` in protocol.ts), this side's
 * (`key_mismatch` for a host that answers with another key, `unreachable`, `protocol`), links (`remote_offline`,
 * `timeout`, `too_large`), or whatever code the host's handler failed with.
 */
export class RemoteError extends Error {
	readonly code: string;
	/** The dial was refused or reset: the computer answered and nothing listens (not a timeout or no route). */
	readonly refused: boolean;
	/** `session_open_in_tab`: the tab that holds the session, when the host named it (`TabHolder`). */
	readonly holder: TabHolder | undefined;

	constructor(code: string, message: string = code, refused = false, holder?: TabHolder) {
		super(message);
		this.name = "RemoteError";
		this.code = code;
		this.refused = refused;
		this.holder = holder;
	}
}

/**
 * What this device can read beyond whole frames, sent in its hello: every capability
 * this build has. An older host ignores the ones it does not know.
 */
export const HELLO_CAPABILITIES = {
	slimEvents: true,
	slimProgress: true,
	slimAutopilot: true,
	slimEnds: true,
	slimReadGroups: true,
	slimToolResults: true,
	slimEndFields: true,
	slimAutopilotReads: true,
	slimListReads: true,
	slimShiftedReads: true,
	slimSettingsReads: true,
	slimRosterReads: true,
	slimJobsReads: true,
	slimToolOutputs: true,
	slimToolArgs: true,
	deflate: true,
	deflateContext: true,
	slimSessionLists: true,
};

/** A failure the core answered for a dial, a probe or a handshake. */
interface Failed {
	failed: { code: string; message: string; refused: boolean };
}

function failure(answer: Failed): RemoteError {
	return new RemoteError(answer.failed.code, answer.failed.message, answer.failed.refused);
}

/** RemoteErrors pass through; anything else (the core gone, a timeout) means the host is out of reach. */
function asRemoteError(error: unknown): RemoteError {
	if (error instanceof RemoteError) return error;
	return new RemoteError("unreachable", error instanceof Error ? error.message : String(error));
}

/** What a probe found at an address: a host that lets this device in, or one that refuses it (and why). */
export type ProbeResult =
	| { ok: true; deviceId: string; name: string; appVersion: string }
	| { ok: false; code: string };

/**
 * Ask `address` whether an Momo host answers and would let this device in. Throws RemoteError `unreachable`
 * when nothing (or something else) answers there.
 */
export async function probeHost(address: string): Promise<ProbeResult> {
	const { result } = await core()
		.call<Failed | { probe: ProbeResult }>("remote.probeHost", { address })
		.catch(error => {
			throw asRemoteError(error);
		});
	if ("failed" in result) throw failure(result);
	return result.probe;
}

/**
 * Where a computer's host answers: the first of `addresses` that connects and answers a probe from another device
 * than `skip` (this computer itself, in a test's two apps on one address). `address` null: none did; `probe` then
 * holds the last refusal heard, else `unreachable`.
 */
export async function probeAny(
	addresses: readonly string[],
	skip?: string,
): Promise<{ address: string | null; probe: ProbeResult }> {
	const { result } = await core().call<{ address: string | null; probe: ProbeResult }>(
		"remote.probe",
		{ addresses, skip },
		{ timeoutMs: 60_000 + addresses.length * 6_000 },
	);
	return result;
}

export interface FirstContactOptions {
	identity: Identity;
	address: string;
	name: string;
	appVersion: string;
	/** The host's Tailscale node, recorded with it. */
	nodeId: string;
	/** Where `remote-hosts.json` is. */
	userData: string;
}

/**
 * Connect once to a host this device never connected to, pin its key and node, and record it. A host already
 * pinned to that node must answer with the same id and key (`key_mismatch` otherwise).
 */
export async function connectFirst(opts: FirstContactOptions): Promise<PairedHost> {
	const { result } = await core()
		.call<Failed | { host: PairedHost }>(
			"remote.connectFirst",
			{
				identity: opts.identity.deviceId,
				userData: opts.userData,
				address: opts.address,
				name: opts.name,
				appVersion: opts.appVersion,
				nodeId: opts.nodeId,
				capabilities: HELLO_CAPABILITIES,
			},
			{ timeoutMs: 60_000 },
		)
		.catch(error => {
			throw asRemoteError(error);
		});
	if ("failed" in result) throw failure(result);
	return result.host;
}

export interface RemoteClientOptions {
	identity: Identity;
	host: PairedHost;
	appVersion: string;
	/** This device's name for the hello; a devices instance tells its clients later names itself. */
	name: () => string;
	/** The devices instance whose tailnet finds the host and wakes the link; without, the record's stored addresses. */
	sharing?: SharingCore;
	/** Where `remote-hosts.json` is: the pinned record is read from it on every attempt and told the working address. */
	userData?: string;
	/** The link's transitions for the runtime log (`remote-link`): `down`, each `attempt`, `up`, and a `gate-probe` the
	 * host's gate still refused. No addresses or keys. */
	log?: (event: LinkLogEvent, details: Record<string, unknown>) => void;
	/** The link's ping and dead timers (tests shorten them). */
	liveness?: Liveness;
	/**
	 * The session paths this computer's tabs on the host hold, asked by the core as the link comes up (`remote.ask`
	 * `held`) so it reads which of them the host deleted meanwhile (`sessions.deleted`, told as `sessionsDeleted`).
	 */
	held?: () => readonly string[];
}

/** The core's answer to one of main's requests (`remote.client.answer`). */
interface ClientAnswer {
	client: number;
	call: number;
	answer: { result: unknown } | { error: { code: string; message: string; holder?: unknown } };
}

/** What the core tells of a client (`remote.client.state`). */
interface ClientTold {
	client: number;
	state: LinkState;
	error: string | null;
	hello: HostHello | null;
	host: PairedHost;
	link: number | null;
	/** While online, what the host told of itself (`devices/host_view.rs`); null when it told none. */
	remoteOpened: RemoteOpenedTab[] | null;
	webUrl: string | null;
}

/**
 * A host's notice the core checked (`remote.client.notice`, `devices/notices.rs`): its model-wait counts, a change of its
 * session links, its models.yml, its project list or schedules (as sent: main checks them), its omp updater state, its
 * session list change (as sent: `HostSessionList.hostChanged`), a tab's browser relay or port tunnel frame, its bots or
 * its item feed, sessions it deleted (pushed, or read as the link came up), an Autopilot run's notice, a managed item's
 * check it asks this computer (answered `host.item.verdict`), its bot's post in this computer's group, or a change of its
 * session summaries that applies on the copy main holds.
 */
export type HostNotice =
	| { kind: "modelWait"; data: { counts: Record<string, number> } }
	| { kind: "sessionLinks"; data: null }
	| { kind: "models"; data: null }
	| { kind: "projects"; data: unknown }
	| { kind: "sessionsDeleted"; data: { paths: string[]; backend?: unknown } }
	| { kind: "autopilot"; data: AutopilotNoticeEvent }
	| { kind: "bots"; data: SharedBotsDelta }
	| { kind: "itemsV2"; data: null }
	| { kind: "itemCheck"; data: { request: string; tab: string; check: PeerItemCheck } }
	| { kind: "botsRoom"; data: BotsRoomPost }
	| { kind: "sessionsChanged"; data: unknown }
	| { kind: "ompUpdate"; data: OmpUpdateState }
	| { kind: "schedules"; data: unknown }
	| { kind: "previewRelay"; data: PreviewRelayEvent }
	| { kind: "portTunnel"; data: PortTunnelEvent }
	| { kind: "summaries"; data: SummaryDelta | VersionedSummaries };

const clients = new Map<number, RemoteClient>();
let routed = false;
/** Main's requests, numbered across clients and cores, so an answer from a core that ended finds none. */
let nextCall = 0;

function route(): void {
	if (routed) return;
	routed = true;
	const process = core();
	process.on("remote.client.state", data => clients.get((data as ClientTold).client)?.told(data as ClientTold));
	process.on("remote.client.answer", data =>
		clients.get((data as ClientAnswer).client)?.answered(data as ClientAnswer),
	);
	process.on("remote.client.notice", data => {
		const { client, ...notice } = data as HostNotice & { client: number };
		clients.get(client)?.noticed(notice as HostNotice);
	});
	process.on("remote.client.log", data => {
		const { client, event, details } = data as {
			client: number;
			event: LinkLogEvent;
			details: Record<string, unknown>;
		};
		clients.get(client)?.logged(event, details);
	});
	onCoreAsk("held", ask => clients.get(ask.client as number)?.held() ?? [], []);
	// A core that ends takes every client's loop with it: each opens again in the next one, under a new number.
	process.on(CORE_EXITED, () => {
		const lost = [...clients.values()];
		clients.clear();
		for (const client of lost) client.lost();
	});
}

/** One known host's link: the core keeps it up; this side carries its requests and events. */
export class RemoteClient {
	readonly deviceId: string;
	readonly #opts: RemoteClientOptions;
	readonly #emitter = new EventEmitter();
	#id: Promise<number>;
	/** Bumped each time the loop is opened again, so an attempt a later one superseded gives up. */
	#opens = 0;
	#host: PairedHost;
	#state: LinkState = "offline";
	#hello: HostHello | null = null;
	#error: string | null = null;
	#remoteOpened: RemoteOpenedTab[] | null = null;
	#webUrl: string | null = null;
	#link: Link | null = null;
	#closed = false;
	/** `connect` was called: the core is reconnecting this link. */
	#running = false;
	/** The core generation `#id` numbers this client in. */
	#generation: number | undefined;
	/** Requests the core has not answered, by call. */
	readonly #pending = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();

	constructor(opts: RemoteClientOptions) {
		this.#opts = opts;
		this.#host = { ...opts.host, addresses: [...opts.host.addresses] };
		this.deviceId = opts.host.deviceId;
		route();
		this.#id = this.#begin();
	}

	get state(): LinkState {
		return this.#state;
	}

	/** The last hello from the host; kept while offline. */
	get hello(): HostHello | null {
		return this.#hello;
	}

	/** Why the last attempt failed (`unreachable`, a refusal code, `key_mismatch`, `protocol`); null once online. */
	get error(): string | null {
		return this.#error;
	}

	/** The tabs the host's sessions opened on paired devices (one this computer holds marked `here`); null offline. */
	get remoteOpened(): RemoteOpenedTab[] | null {
		return this.#state === "online" ? this.#remoteOpened : null;
	}

	/** The host's Mobile web address; null offline, while it serves no phones, or from an older host. */
	get webUrl(): string | null {
		return this.#state === "online" ? this.#webUrl : null;
	}

	get host(): PairedHost {
		return { ...this.#host, addresses: [...this.#host.addresses] };
	}

	/** The client's number in the core that runs now (the device's tabs there ride its link). */
	coreId(): Promise<number> {
		return this.#id;
	}

	#push(method: string, params: object = {}): void {
		void this.#id.then(
			client => core().push(method, { client, ...params }),
			() => undefined,
		);
	}

	/** Start (or keep) the link; while waiting out a backoff, retry now. */
	connect(): void {
		this.#running = true;
		this.#push("remote.client.connect");
		this.#attemptingNow();
	}

	/**
	 * The network or the computer may have changed under the link: offline or waiting out a backoff, the core starts
	 * over from a 1 s backoff and tries now; online, it pings and drops the link if nothing answers within
	 * `WAKE_CHECK_MS`; on `peer` it ends a dial stuck on the host's restart (`client.rs`).
	 */
	wake(trigger: WakeTrigger): void {
		this.#push("remote.client.wake", { trigger });
		this.#attemptingNow();
	}

	/**
	 * An offline link the core is reconnecting tries now on `connect` and `wake` (`retry_now`): told here at once, as
	 * the loop told it when it ran in main, so a caller that waits for the next `offline` waits for this attempt's.
	 */
	#attemptingNow(): void {
		if (this.#running && !this.#closed && this.#state === "offline") this.#setState("connecting");
	}

	/** Stop reconnecting and drop the link; pending requests reject `remote_offline`. */
	close(): void {
		this.#push("remote.client.close");
		this.#closed = true;
		this.#setState("offline");
		this.#dropLink(`${this.#host.name} went offline`);
		// The core's answers would find this client gone.
		this.#rejectPending(`${this.#host.name} went offline`);
		void this.#id.then(
			client => {
				if (clients.get(client) === this) clients.delete(client);
			},
			() => undefined,
		);
	}

	/**
	 * The core ended and took this client's loop with it (the numbers it held start over in the next core): offline now,
	 * and the loop is opened again there, started again when it ran.
	 */
	lost(): void {
		if (this.#closed) return;
		this.#dropLink(`${this.#host.name} went offline`);
		this.#setState("offline");
		// The core that would have answered them ended.
		this.#rejectPending(`${this.#host.name} went offline`);
		this.#id = this.#begin();
	}

	/** Opens the loop in the core that runs, or the next one, until it is; the latest call is the one that counts. */
	#begin(): Promise<number> {
		const opened = this.#openAgain(++this.#opens);
		opened.catch(() => undefined);
		return opened;
	}

	async #openAgain(token: number): Promise<number> {
		// The devices instance this client belongs to opens again in its own listener of the same exit; by the next turn
		// `opened()` waits for that one.
		await Promise.resolve();
		const wanted = () => !this.#closed && token === this.#opens;
		const opened = await openAgain(() => this.#openInCore(), wanted);
		if (!opened) throw new RemoteError("remote_offline", `${this.#host.name} went offline`);
		if (!wanted()) {
			if (core().generation === opened.generation) core().push("remote.client.close", { client: opened.client });
			throw new RemoteError("remote_offline", `${this.#host.name} went offline`);
		}
		clients.set(opened.client, this);
		this.#generation = opened.generation;
		if (this.#running) {
			core().push("remote.client.connect", { client: opened.client });
			this.#attemptingNow();
		}
		return opened.client;
	}

	async #openInCore(): Promise<{ client: number; generation: number }> {
		const opts = this.#opts;
		const devices = await opts.sharing?.opened();
		const { result, generation } = await core().call<{ client: number }>("remote.client.open", {
			identity: opts.identity.deviceId,
			host: this.#host,
			appVersion: opts.appVersion,
			name: opts.name(),
			capabilities: HELLO_CAPABILITIES,
			...(devices !== undefined ? { devices } : {}),
			...(opts.userData ? { userData: opts.userData } : {}),
			...(opts.liveness ? { liveness: opts.liveness } : {}),
		});
		return { client: result.client, generation };
	}

	/** Rejects RemoteError `remote_offline` unless online, `timeout` after `timeoutMs` (the core's deadline). */
	async request<T>(method: string, params: unknown, timeoutMs = DEFAULT_REQUEST_TIMEOUT_MS): Promise<T> {
		const offline = () => new RemoteError("remote_offline", `${this.#host.name} is offline`);
		if (!this.#link || this.#state !== "online") throw offline();
		const opens = this.#opens;
		const client = await this.#id.catch(() => null);
		// A core that ended meanwhile took the link with it (`lost`).
		const generation = this.#generation;
		if (client === null || this.#closed || opens !== this.#opens || core().generation !== generation) throw offline();
		const call = ++nextCall;
		return new Promise<T>((resolve, reject) => {
			this.#pending.set(call, { resolve: resolve as (value: unknown) => void, reject });
			// Only to the core that numbers this client so: another one's client of that number is another host's.
			core().push("remote.client.send", { client, call, method, params, timeoutMs }, undefined, generation);
		});
	}

	/**
	 * One of the core's checked reads on this client's link (`remote.client.<method>`, `devices/host_call.rs`): what
	 * the core answered, or its refusal as `RemoteError` with the code and message it gave (`remote_offline` while the
	 * link is down or the client gone with its core).
	 */
	async call<T>(method: string, params: object = {}): Promise<T> {
		const offline = () => new RemoteError("remote_offline", `${this.#host.name} is offline`);
		const client = await this.#id.catch(() => null);
		const generation = this.#generation;
		if (client === null || this.#closed || core().generation !== generation) throw offline();
		try {
			const { result } = await core().call<T>(
				method,
				{ client, ...params },
				{ generation, timeoutMs: DEFAULT_REQUEST_TIMEOUT_MS + CORE_CALL_SLACK_MS },
			);
			return result;
		} catch (error) {
			if (error instanceof CoreError && error.code !== "core_exited")
				throw new RemoteError(error.code, error.message);
			throw offline();
		}
	}

	/** The core answered request `call`. */
	answered({ call, answer }: ClientAnswer): void {
		const pending = this.#pending.get(call);
		if (!pending) return;
		this.#pending.delete(call);
		if ("error" in answer) {
			const { code, message } = answer.error;
			pending.reject(new RemoteError(code, message, false, tabHolderOf(answer.error) ?? undefined));
		} else pending.resolve(answer.result);
	}

	#rejectPending(message: string): void {
		const pending = [...this.#pending.values()];
		this.#pending.clear();
		for (const { reject } of pending) reject(new RemoteError("remote_offline", message));
	}

	on(event: "state", fn: (state: LinkState) => void): void;
	/** While online, the host told a change of `remoteOpened` or `webUrl`. */
	on(event: "view", fn: () => void): void;
	/** A notice of the host's the core checked. */
	on(event: "notice", fn: (notice: HostNotice) => void): void;
	on(
		event: "state" | "view" | "notice",
		fn: ((state: LinkState) => void) | (() => void) | ((notice: HostNotice) => void),
	): void {
		this.#emitter.on(event, fn);
	}

	off(event: "state", fn: (state: LinkState) => void): void {
		this.#emitter.off(event, fn);
	}

	/** A transition the core told. */
	told(told: ClientTold): void {
		if (this.#closed) return;
		this.#host = { ...told.host, addresses: [...told.host.addresses] };
		this.#hello = told.hello;
		this.#error = told.error;
		// Told again with every other change of the client: compared, so a host rename is no view change.
		const viewed =
			(told.webUrl ?? null) !== this.#webUrl ||
			JSON.stringify(told.remoteOpened ?? null) !== JSON.stringify(this.#remoteOpened);
		this.#remoteOpened = told.remoteOpened ?? null;
		this.#webUrl = told.webUrl ?? null;
		if (told.state === "online" && told.link !== null && this.#link?.id !== told.link) {
			const link = new Link(told.link);
			this.#link = link;
			link.onClose(() => {
				if (this.#link === link) this.#dropLink(`${this.#host.name} went offline`);
			});
		}
		if (told.state !== "online") this.#dropLink(`${this.#host.name} went offline`);
		const moved = told.state !== this.#state;
		this.#setState(told.state);
		if (viewed && !moved && told.state === "online") this.#emitter.emit("view");
	}

	/** A notice of the host's the core checked, in its place among the link's events. */
	noticed(notice: HostNotice): void {
		if (!this.#closed) this.#emitter.emit("notice", notice);
	}

	/** The session paths this computer's tabs on the host hold (`remote.ask` `held`); none while closed. */
	held(): readonly string[] {
		return this.#closed ? [] : (this.#opts.held?.() ?? []);
	}

	/** A transition the core logged for this link. */
	logged(event: LinkLogEvent, details: Record<string, unknown>): void {
		this.#opts.log?.(event, details);
	}

	/** The link is over: what is pending on it the core rejects itself. */
	#dropLink(_message: string): void {
		this.#link = null;
	}

	#setState(state: LinkState): void {
		if (this.#state === state) return;
		this.#state = state;
		this.#emitter.emit("state", state);
	}
}
