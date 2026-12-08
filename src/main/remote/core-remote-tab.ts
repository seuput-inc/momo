/**
 * Main's client of a device's tab whose omp runs on a paired host. The tab itself is the core's
 * (`native/momo/crates/remote/src/remote/devices/tabs.rs` over `tab.rs`' `RemoteTab`; docs/rust-node-removal.md
 * "Design: the remote link moves into the core", R-D): the core sends its `tab.*` requests on the host's link, matches
 * their answers, routes the host's `tab.event` frames to it, keeps its link state (bring-up, re-attach, the omp it
 * shows, the close fences, the replies queued for a link that is down, the closes deferred per host), keeps what this
 * device read of the tab's transcripts and pictures, stands in for the host's sign-in callback, and feeds the pool's
 * rules and page sends itself (`pool::feed_remote`). Main's pool feeds nothing for it (`coreFed`).
 *
 * What stays here is what main's own code reads of a tab: this client mirrors the tab's state from each message the
 * core sends after the pool read it (`remote.tab.out`), re-emits its events under `RemoteSidecar`'s names for main's
 * listeners (`ipc.ts`, the summaries, autopilot, the host-tool executor, bridge health), and sends main's calls to the
 * core. Nothing about the link or the tab's rules is decided here.
 *
 * A core that ends takes the tab with it: this client opens it again in the next core, on the host's client there,
 * and starts it again on its session when it was running.
 */
import { EventEmitter } from "node:events";
import { codedError, IPC_ERROR_CODES } from "../../shared/ipc-error-codes";
import type { HostCloseTurn, IpcAgentBackendId, IpcScheduledRetry } from "../../shared/ipc-types";
import type { WorkerRoute } from "../../shared/orchestration";
import { MAX_RPC_COMMAND_TIMEOUT_MS } from "../../shared/rpc-client";
import type { RpcCommand, RpcResponse, SidecarStatus, SidecarStatusPayload } from "../../shared/rpc-types";
import type { BridgeConnectResult } from "../bridge-health";
import { CORE_EXITED, core } from "../core/process";
import type { RpcClient } from "../rpc-client";
import { pooledByCore } from "../sidecar";
import type { SidecarLike } from "../sidecar-types";
import type { TabBridgeArg } from "./app-protocol";
import { type RemoteClient, RemoteError } from "./client";
import { createLinkEventDecoder } from "./link-events";

const OFFLINE_TEXT = "The device running this tab is offline";

/** A step of a tab's bring-up for the runtime log: which step a tab that has not come up yet waits on. */
export type RemoteTabLogStep = "open" | "start" | "ready" | "unanswered" | "failed";

/** The words the tab shows that this computer's language picks; read again at each start. */
export interface RemoteTabWords {
	offline: string;
	unanswered: string;
	signInFailure?: { title: string; message: string };
}

/** Where this device keeps what it read of a host's tabs (`remote-transcripts`, `remote-image-blobs`). */
export interface RemoteTabBytes {
	transcripts: string;
	transcriptsLimit: number;
	blobs: string;
	blobsLimit: number;
}

export interface CoreRemoteTabOptions {
	/** The host's client: its number in the core names the link the tab rides. */
	client: RemoteClient;
	rtab: string;
	cwd: string;
	kind: "agent" | "chat";
	fresh: boolean;
	backend?: IpcAgentBackendId;
	resumeHandle?: unknown;
	sessionTitle?: { text: string; source: string };
	workerRoute?: WorkerRoute;
	/** The pool instance (hub id) and the tab id the core's tab feeds. */
	pool: () => { instance: number; tab: string };
	/** `FORWARDED_TAB_EVENTS`: event name → the `IPC_EVENTS` key a shown tab forwards it on. */
	forward: Record<string, string>;
	words: () => RemoteTabWords;
	bytes?: RemoteTabBytes;
	/** Stand in for the host's sign-in callback (`port`: a test's own); absent, no stand-in. */
	signIn?: { port?: number };
	/** Read at dispose: an approved quit leaves interrupted work running on the host. */
	keepOnHost?: () => boolean;
	log?: (step: RemoteTabLogStep, details: Record<string, string | number | boolean>) => void;
	onDispose?: () => void;
}

/** What the core tells of the tab with each message. */
interface TabState {
	status: SidecarStatus;
	payload: SidecarStatusPayload;
	cwd: string;
	processAlive: boolean;
	offline: boolean;
	shared: boolean;
	fromLink: boolean;
	backend: IpcAgentBackendId | null;
	resume: string | null;
	takesCommands: boolean;
}

interface TabOut {
	tab: number;
	name: string;
	arg: unknown;
	state: TabState | null;
}

type Failure = { error: { code: string; message: string; holder?: unknown } };
type Answer<T> = { result: T } | Failure;

/** Every client of this main, by the core's generation and the tab's number there. */
const clients = new Map<string, CoreRemoteTab>();
let routed = false;

function route(): void {
	if (routed) return;
	routed = true;
	const process = core();
	process.on("remote.tab.out", (data, _bin, generation) => {
		const out = data as TabOut;
		clients.get(`${generation}:${out.tab}`)?.told(out);
	});
	process.on("remote.tab.log", (data, _bin, generation) => {
		const { tab, step, details } = data as {
			tab: number;
			step: RemoteTabLogStep;
			details: Record<string, string | number | boolean>;
		};
		clients.get(`${generation}:${tab}`)?.logged(step, details);
	});
	process.on(CORE_EXITED, () => {
		const lost = [...clients.values()];
		clients.clear();
		for (const client of lost) client.lost();
	});
}

/** The error the tab threw: a link that is down reads as this side's `remote_offline`, else the host's own. */
function failure(error: Failure["error"]): Error {
	if (error.code === "remote_offline") return codedError("remote_offline", OFFLINE_TEXT);
	const holder = error.holder as ConstructorParameters<typeof RemoteError>[3];
	return new RemoteError(error.code, error.message, false, holder);
}

function unwrap<T>(answer: Answer<T>): T {
	if ("error" in answer) throw failure(answer.error);
	return answer.result;
}

/** The host's serialized bridge result, with a stand-in that answers the capabilities probe. */
function bridgeResult(arg: TabBridgeArg): BridgeConnectResult {
	if (!arg.connected) return arg;
	const capabilities = { ompVersion: arg.ompVersion, unavailable: arg.unavailable };
	return {
		connected: true,
		ompVersion: arg.ompVersion,
		bridge: {
			request: async <T>(method: string): Promise<T> => {
				if (method !== "capabilities") throw new Error(`Bridge method ${method} is not available remotely`);
				return capabilities as T;
			},
		},
	};
}

export class CoreRemoteTab extends EventEmitter implements SidecarLike {
	/** The pool feeds nothing for this tab: the core's tab feeds it. */
	readonly coreFed = true;
	readonly #options: CoreRemoteTabOptions;
	#client: RemoteClient;
	/** The tab's number in the core and that core's generation, once it was opened there. */
	#opened: Promise<{ tab: number; generation: number } | null>;
	#cwd: string;
	#status: SidecarStatus = "asleep";
	#payload: SidecarStatusPayload;
	#processAlive = false;
	#shared = false;
	#fromLink = true;
	#offline: boolean | null = null;
	#backend: IpcAgentBackendId | undefined;
	#resume: string | null = null;
	#takesCommands = false;
	/** start()/restart() was called: a core that comes back starts the tab again. */
	#wanted = false;
	#disposed = false;
	/** Rebuilds the reduced `message_update`s of main's copy; a new core starts its copy whole. */
	#rebuild = createLinkEventDecoder();
	restoredBotId?: string;

	readonly #rpc: Pick<RpcClient, "command"> = {
		command: (command, timeoutMs) => this.#command(command, timeoutMs),
	};

	constructor(options: CoreRemoteTabOptions) {
		super();
		route();
		this.#options = options;
		this.#client = options.client;
		this.#cwd = options.cwd;
		this.#payload = { status: "asleep", cwd: options.cwd };
		this.#backend = options.backend;
		this.#opened = this.#open();
	}

	async #open(): Promise<{ tab: number; generation: number } | null> {
		const options = this.#options;
		const client = await this.#client.coreId();
		if (this.#disposed) return null;
		const pool = options.pool();
		const { result, generation } = await core().call<{ tab: number }>("remote.tab.open", {
			client,
			rtab: options.rtab,
			cwd: this.#cwd,
			kind: options.kind,
			fresh: options.fresh,
			...(options.backend ? { backend: options.backend } : {}),
			...(options.backend && options.backend.kind !== "omp" && options.resumeHandle !== undefined
				? { resumeHandle: options.resumeHandle }
				: {}),
			...(options.sessionTitle ? { sessionTitle: options.sessionTitle } : {}),
			...(options.workerRoute ? { workerRoute: options.workerRoute } : {}),
			pool: pool.instance,
			tab: pool.tab,
			forward: options.forward,
			knownCodes: IPC_ERROR_CODES,
			maxCommandTimeoutMs: MAX_RPC_COMMAND_TIMEOUT_MS,
			words: options.words(),
			...(options.bytes ? { bytes: options.bytes } : {}),
			...(options.signIn ? { signIn: options.signIn } : {}),
		});
		const opened = { tab: result.tab, generation };
		clients.set(`${generation}:${result.tab}`, this);
		if (this.#disposed) {
			this.#push("remote.tab.dispose", { keepOnHost: this.#options.keepOnHost?.() === true }, opened);
			return null;
		}
		return opened;
	}

	/** A call of the tab in the core, after it was opened there. */
	async #call<T>(method: string, params: object = {}): Promise<T> {
		const opened = await this.#opened;
		if (!opened) throw codedError("sidecar_not_connected", "The host tab is closed");
		// No deadline of main's own: the core's tab answers by its link's (a request's timeout, the link's end).
		const { result } = await core().call<T>(
			method,
			{ tab: opened.tab, ...params },
			{ generation: opened.generation, timeoutMs: Number.POSITIVE_INFINITY },
		);
		return result;
	}

	#push(method: string, params: object = {}, opened?: { tab: number; generation: number }): void {
		const send = (to: { tab: number; generation: number } | null) => {
			if (to) core().push(method, { tab: to.tab, ...params }, undefined, to.generation);
		};
		if (opened) send(opened);
		else void this.#opened.then(send, () => undefined);
	}

	get device(): string {
		return this.#client.deviceId;
	}

	get backend(): IpcAgentBackendId | undefined {
		return this.#backend;
	}

	get offline(): boolean {
		return this.#offline ?? this.#client.state !== "online";
	}

	get status(): SidecarStatus {
		return this.#status;
	}

	get statusFromLink(): boolean {
		return this.#fromLink;
	}

	get statusPayload(): SidecarStatusPayload {
		return this.#payload;
	}

	get resumePath(): string | null {
		return this.#resume;
	}

	get cwd(): string {
		return this.#cwd;
	}

	get kind(): "agent" | "chat" {
		return this.#options.kind;
	}

	get rpcClient(): Pick<RpcClient, "command"> | null {
		return this.#takesCommands ? this.#rpc : null;
	}

	get processAlive(): boolean {
		return this.#processAlive;
	}

	get shared(): boolean {
		return this.#shared;
	}

	start(): void {
		if (this.#disposed) return;
		this.#wanted = true;
		this.#starting();
		void this.#call("remote.tab.start", { words: this.#options.words() }).catch(() => undefined);
	}

	restart(cwd?: string, resumeSessionPath?: string): void {
		if (this.#disposed) return;
		if (cwd) this.#cwd = cwd;
		this.#wanted = true;
		this.#starting();
		void this.#call("remote.tab.restart", {
			words: this.#options.words(),
			...(cwd ? { cwd } : {}),
			...(resumeSessionPath ? { sessionPath: resumeSessionPath } : {}),
		}).catch(() => undefined);
	}

	/** What the core's tab reads at once on a start (its own status follows from the core). */
	#starting(): void {
		this.#status = "starting";
		this.#payload = { status: "starting", cwd: this.#cwd };
		this.#takesCommands = true;
		this.#fromLink = true;
	}

	adoptCwd(cwd: string): boolean {
		if (cwd === this.#cwd) return false;
		this.#cwd = cwd;
		void this.#call("remote.tab.adoptCwd", { cwd }).catch(() => undefined);
		return true;
	}

	/**
	 * A user's answer settles once the host took it and rejects `remote_offline` (or the host's refusal) when it
	 * cannot, so its card stays open; replies to the host's own calls wait in the core for the next link.
	 */
	sendSideChannel(frame: object): Promise<void> | undefined {
		if (this.#disposed) return;
		const sent = this.#call<Answer<string>>("remote.tab.side", { frame }).then(answer => {
			unwrap(answer);
		});
		// A caller that does not wait for it (a reply to the host's own call) never leaves it unhandled.
		sent.catch(() => undefined);
		return sent;
	}

	async cancelHostWait(): Promise<void> {
		unwrap(await this.#call<Answer<null>>("remote.tab.cancelWait"));
	}

	async continueHostCut(): Promise<void> {
		unwrap(await this.#call<Answer<null>>("remote.tab.continueCut"));
	}

	async dismissHostCut(): Promise<void> {
		unwrap(await this.#call<Answer<null>>("remote.tab.dismissCut"));
	}

	syncImageGeneration(): void {
		this.#push("remote.tab.syncImageGeneration");
	}

	setShown(_viewer: string, shown: boolean): void {
		this.#push("remote.tab.shown", { shown });
	}

	/** The host's own settings apply to the omp it runs; this machine's are not sent. */
	syncReplyLanguage(): void {}
	syncDefaultBrowser(): void {}
	syncUserProfile(): void {}
	syncNextPrompt(): void {}
	syncAutoTitle(): void {}
	syncJudgeAssist(): void {}
	/** The control tools run in the app that owns the omp; a host's tab gets them from the host. */
	syncHostTools(): void {}
	syncAccountRotation(): void {}

	async closeHostTurn(expectedTurn: HostCloseTurn | null): Promise<boolean> {
		if (this.#disposed) return false;
		return this.#call<boolean>("remote.tab.closeHostTurn", { expected: expectedTurn }).catch(() => false);
	}

	async closeHostIfIdle(): Promise<boolean> {
		if (this.#disposed) return false;
		return this.#call<boolean>("remote.tab.closeIfIdle").catch(() => false);
	}

	/** The core's tab tells the host (or defers the close for its link) unless an approved quit keeps it there. */
	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#wanted = false;
		this.#push("remote.tab.dispose", { keepOnHost: this.#options.keepOnHost?.() === true });
		this.removeAllListeners();
		this.#options.onDispose?.();
	}

	/** The host's link was made again (Connect pressed for a host already paired): the tab goes on over the new one. */
	relink(client: RemoteClient): void {
		if (this.#disposed) return;
		this.#client = client;
		void client.coreId().then(
			id => this.#push("remote.tab.relink", { client: id }),
			() => undefined,
		);
	}

	/** Main decided the host's session of this tab is gone (a bot's row its owner removed): the tab ends as the host's
	 * own delete ends it. */
	sessionGone(): void {
		this.#push("remote.tab.inject", { name: "sessionDeleted", arg: this.#resume });
	}

	/** A message the core sent of this tab, after the pool read it. */
	told(out: TabOut): void {
		if (this.#disposed) return;
		if (out.state) this.#mirror(out.state);
		const arg = out.arg;
		switch (out.name) {
			case "status": {
				const { payload, turn } = arg as { payload: SidecarStatusPayload; turn?: HostCloseTurn | null };
				this.emit("status", payload, turn);
				return;
			}
			case "events": {
				// Main's copy reduces each `message_update` after its message's first (`pool::main_copy`), as a lane's
				// does: rebuilt whole here, as `SidecarManager` rebuilds its lane's.
				const events = this.#rebuild.events(arg as never) as unknown as object[];
				pooledByCore.add(events);
				this.emit("events", events, events);
				return;
			}
			case "bridge":
				this.emit("bridge", bridgeResult(arg as TabBridgeArg));
				return;
			case "scheduledRetry":
				this.emit("scheduledRetry", arg === null ? undefined : (arg as IpcScheduledRetry));
				return;
			case "cutOff":
				this.emit("cutOff", arg ?? undefined);
				return;
			case "folderGone":
			case "shared":
			case "viewEnded":
				this.emit(out.name);
				return;
			case "event":
				return;
			default:
				this.emit(out.name, arg);
		}
	}

	logged(step: RemoteTabLogStep, details: Record<string, string | number | boolean>): void {
		this.#options.log?.(step, details);
	}

	#mirror(state: TabState): void {
		this.#status = state.status;
		this.#payload = state.payload;
		this.#cwd = state.cwd;
		this.#processAlive = state.processAlive;
		this.#offline = state.offline;
		this.#shared = state.shared;
		this.#fromLink = state.fromLink;
		this.#backend = state.backend ?? this.#backend;
		this.#resume = state.resume;
		this.#takesCommands = state.takesCommands;
	}

	/**
	 * The core ended and took the tab with it: it is opened again in the next core (on the host's client there) and,
	 * if it ran, started again on its session. Until then it reads as a host out of reach.
	 */
	lost(): void {
		if (this.#disposed) return;
		this.#offline = true;
		this.#processAlive = false;
		this.#rebuild = createLinkEventDecoder();
		this.#opened = this.#open();
		if (this.#wanted) {
			const resume = this.#resume ?? undefined;
			// A tab the new core never started takes this as its first start, on that session.
			void this.#call("remote.tab.restart", {
				words: this.#options.words(),
				...(resume ? { sessionPath: resume } : {}),
			}).catch(() => undefined);
		}
	}

	async #command(command: RpcCommand, wanted?: number): Promise<RpcResponse> {
		const deadline =
			wanted === undefined ? {} : Number.isFinite(wanted) ? { timeoutMs: wanted } : { noDeadline: true };
		const answer = await this.#call<Answer<RpcResponse>>("remote.tab.command", { command, ...deadline });
		return unwrap(answer);
	}
}
